package app.pcphonic

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.media.AudioManager
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.TimeUnit
import uniffi.pcphonic_mobile.EngineState

/**
 * Foreground service (type `microphone`) that owns the engine, so the voice keeps going with the
 * screen off. Start: notification, low-latency Wifi lock, then the Rust engine with the stored
 * identity, the most recent computer and the phone's interfaces. Stop (button or the
 * notification's action): engine, Wifi lock, service.
 *
 * While it runs, four times per second: saves the computer's refreshed addresses, keeps the Wifi
 * lock only while there is someone to talk to (released while the computer is away), browses
 * mDNS only while searching, notices the cable (one warning about mobile data), and keeps the
 * phone sensors on only while the voice is streaming. When the engine stops searching on its own
 * (the computer forgot this phone, versions do not match, 30 minutes without finding it, or the
 * microphone broke) the service ends and the screen says why; after the 30 minutes a normal
 * notification says so too.
 *
 * Started only from [MainActivity] once the microphone permission is granted.
 */
class MicService : Service() {

    private val main = Handler(Looper.getMainLooper())
    private var wifiLock: WifiManager.WifiLock? = null
    private var watcher: ScheduledExecutorService? = null
    @Volatile
    private var netWatcher: NetWatcher? = null

    /**
     * Proximity and movement for the computer's automatic voice profile: on only while the voice is
     * streaming (battery), off before the engine stops so a handling span always gets its end.
     */
    @Volatile
    private var sensors: PhoneSensors? = null

    /** mDNS browsing for this session's computer (watcher thread only). */
    private var browser: PcBrowser? = null

    /** This session's computer (null with the developer's legacy transport and nothing paired). */
    @Volatile
    private var pcFp: ByteArray? = null
    private var savedPort = 0
    private var savedAddrs: List<String> = emptyList()
    private var cableSeen = false
    private var ticks = 0

    /** The latest start request; stopping with an older id is ignored (a newer Start won). */
    @Volatile
    private var latestStartId = 0

    @Volatile
    private var stoppingOnItsOwn = false

    /**
     * The screen's physical size in tenths of a millimetre (portrait: width, height; 0 when
     * unknown), read once from the display metrics, so the computer can draw this phone.
     */
    private val screenSize: Pair<UShort, UShort> by lazy {
        val dm = resources.displayMetrics
        fun tenths(px: Int, dpi: Float): Int = if (dpi > 0f) (px / dpi * 254f).toInt() else 0
        val a = tenths(dm.widthPixels, dm.xdpi)
        val b = tenths(dm.heightPixels, dm.ydpi)
        fun u16(v: Int): UShort = v.coerceIn(0, 0xFFFF).toUShort()
        u16(minOf(a, b)) to u16(maxOf(a, b))
    }

    private val screenReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            // Searching quietly with the screen off: the user is back, try again now.
            if (intent.action == Intent.ACTION_SCREEN_ON && Engine.phase == Engine.Phase.Running) Engine.screenOn()
        }
    }

    override fun onCreate() {
        super.onCreate()
        running = true
        sensors = PhoneSensors(this) { kind, value, timeUs -> Engine.sensorEvent(kind, value, timeUs) }
        // Delivered only while the engine runs; otherwise the next poll tries again.
        netWatcher = NetWatcher(this) { interfaces ->
            (Engine.phase == Engine.Phase.Running).also { if (it) Engine.networkChanged(interfaces) }
        }.also { it.start() }
        ContextCompat.registerReceiver(
            this,
            screenReceiver,
            IntentFilter(Intent.ACTION_SCREEN_ON),
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        watcher = Executors.newSingleThreadScheduledExecutor { r -> Thread(r, "pcphonic-watch") }.also {
            it.scheduleWithFixedDelay(::tick, WATCH_MS, WATCH_MS, TimeUnit.MILLISECONDS)
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        latestStartId = startId
        if (intent?.action == ACTION_STOP) {
            outcome = null
            sensors?.stop()
            Engine.stop { main.post { releaseAndStopSelf(startId) } }
            return START_NOT_STICKY
        }
        outcome = null
        cableDataWarning = false
        ServiceCompat.startForeground(
            this,
            NOTIFICATION_ID,
            buildNotification(),
            // The microphone type exists from Android 11; Android 10 needs no type for this service.
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE else 0,
        )
        acquireWifiLock()
        val app = applicationContext
        // Read on the engine thread (file and Keystore I/O), then shared with the watcher thread.
        Engine.start(
            input = {
                val saved = ComputerStore.mostRecent(app)?.takeUnless { it.forgotten }
                val pc = saved?.toTrustedPc()
                pcFp = pc?.fp
                val newBrowser = saved?.let { s -> PcBrowser(app, s.pcId) { addrs -> Engine.addCandidates(addrs) } }
                // The watcher thread owns the per-session fields.
                runOnWatcher {
                    browser?.stop()
                    browser = newBrowser
                    savedPort = saved?.port ?: 0
                    savedAddrs = saved?.addrs.orEmpty()
                    cableSeen = false
                }
                val interfaces = NetWatcher.interfaces()
                netWatcher?.seed(interfaces)
                val unprocessed = app.getSystemService(AudioManager::class.java)
                    ?.getProperty(AudioManager.PROPERTY_SUPPORT_AUDIO_SOURCE_UNPROCESSED)
                Engine.StartInput(IdentityStore.load(app), pc, interfaces, unprocessed, screenSize)
            },
        ) { error ->
            if (error == null) return@start
            // Engine thread: the file write stays off the main thread.
            when (error) {
                Engine.StartError.NeedsScan -> {
                    // No usable computer record: only a new scan fixes it.
                    pcFp?.let { ComputerStore.markForgotten(app, it) }
                    outcome = EngineState.FORGOTTEN
                }
                Engine.StartError.NoIdentity -> identityProblem = true
                Engine.StartError.IdentityDamaged -> {
                    // The computer still trusts this phone: not "forgotten". The unusable identity
                    // goes, so the next scan pairs a fresh one in a single step.
                    IdentityStore.delete(app)
                    identityProblem = true
                }
                Engine.StartError.Other -> Unit
            }
            main.post { releaseAndStopSelf(startId) }
        }
        // Never restarted by the system on its own: the user starts it.
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        // Killed or stopped by the system: do not leave the microphone open.
        // Sensors first (the end of a handling span goes out), and for good: a tick in flight cannot
        // turn them on again.
        sensors?.close()
        if (Engine.phase == Engine.Phase.Running || Engine.phase == Engine.Phase.Starting) {
            Engine.stop()
        }
        watcher?.let { w ->
            w.execute {
                browser?.stop()
                browser = null
            }
            w.shutdown()
        }
        watcher = null
        netWatcher?.stop()
        netWatcher = null
        unregisterReceiver(screenReceiver)
        releaseWifiLock()
        running = false
        super.onDestroy()
    }

    /** Runs [block] on the watcher thread, unless the service is already ending. */
    private fun runOnWatcher(block: () -> Unit) {
        try {
            watcher?.execute(block)
        } catch (e: java.util.concurrent.RejectedExecutionException) {
            // Shutting down.
        }
    }

    /** On the watcher thread, four times per second. */
    private fun tick() {
        if (stoppingOnItsOwn || Engine.phase != Engine.Phase.Running) {
            browser?.stop()
            sensors?.stop()
            return
        }
        val s = Engine.stats()

        // The computer told us its new addresses: keep them for the next time.
        val fp = pcFp
        val port = s.pcPort.toInt()
        if (fp != null && s.pcAddresses.isNotEmpty() && port != 0 &&
            (s.pcAddresses != savedAddrs || port != savedPort)
        ) {
            savedAddrs = s.pcAddresses
            savedPort = port
            ComputerStore.updateAddresses(this, fp, port, s.pcAddresses)
        }

        when (s.state) {
            EngineState.SEARCHING, EngineState.PC_AWAY -> browser?.start()
            else -> browser?.stop()
        }
        // Sensors only while the voice flows: nothing to tell the computer otherwise.
        if (s.state == EngineState.STREAMING) sensors?.start() else sensors?.stop()
        when (s.state) {
            // Nobody to talk to: let the Wifi radio sleep until the computer is back.
            EngineState.PC_AWAY -> main.post(::releaseWifiLock)
            EngineState.STREAMING -> main.post(::acquireWifiLock)
            else -> Unit
        }

        if (s.cable && !cableSeen) {
            cableSeen = true
            cableDataWarning = true
        }

        // USB tethering does not change the default network: look at the interfaces every 2 s.
        if (++ticks % NET_POLL_TICKS == 0) netWatcher?.poll()

        if (isTerminal(s.state)) stopOnItsOwn(s.state)
    }

    /** The engine stopped searching by itself: release everything and say why. Watcher thread. */
    private fun stopOnItsOwn(state: EngineState) {
        stoppingOnItsOwn = true
        browser?.stop()
        sensors?.stop()
        // The request current when this was seen: a Start tapped after it wins.
        val startId = latestStartId
        val failed = state == EngineState.FAILED
        if (failed) {
            Log.w(TAG, "engine failed; stopping the service")
        } else {
            outcome = state
        }
        if (state == EngineState.FORGOTTEN) pcFp?.let { ComputerStore.markForgotten(this, it) }
        Engine.stop(failed = failed) {
            main.post {
                stoppingOnItsOwn = false
                releaseAndStopSelf(startId)
                if (state == EngineState.GAVE_UP) notifySearchStopped()
            }
        }
    }

    /** Ends the service unless a newer start request arrived meanwhile (quick Stop, then Start). */
    private fun releaseAndStopSelf(startId: Int) {
        if (stopSelfResult(startId)) {
            releaseWifiLock()
            ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        }
    }

    /** Main thread only. */
    private fun acquireWifiLock() {
        if (wifiLock?.isHeld == true) return
        val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        // Keeps the Wifi radio out of power save while the voice is flowing (API 29+).
        wifiLock = wifi.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "pcphonic:voice").apply {
            setReferenceCounted(false)
            acquire()
        }
    }

    /** Main thread only. */
    private fun releaseWifiLock() {
        wifiLock?.let { if (it.isHeld) it.release() }
        wifiLock = null
    }

    private fun ensureChannel() {
        getSystemService(NotificationManager::class.java).createNotificationChannel(
            NotificationChannel(CHANNEL_ID, getString(R.string.notif_channel), NotificationManager.IMPORTANCE_LOW),
        )
    }

    private fun openAppIntent(): PendingIntent = PendingIntent.getActivity(
        this,
        0,
        Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
        PendingIntent.FLAG_IMMUTABLE,
    )

    private fun buildNotification(): Notification {
        ensureChannel()
        val stop = PendingIntent.getService(
            this,
            1,
            Intent(this, MicService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_IMMUTABLE,
        )
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(getString(R.string.notif_title))
            .setContentIntent(openAppIntent())
            .addAction(0, getString(R.string.stop), stop)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .build()
    }

    /** After 30 minutes without the computer: a normal notification (tap opens the app). */
    private fun notifySearchStopped() {
        val manager = NotificationManagerCompat.from(this)
        val allowed = Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) ==
            PackageManager.PERMISSION_GRANTED
        if (!allowed || !manager.areNotificationsEnabled()) return
        ensureChannel()
        val notification = NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(getString(R.string.search_stopped_notif))
            .setContentIntent(openAppIntent())
            .setAutoCancel(true)
            .setCategory(NotificationCompat.CATEGORY_STATUS)
            .build()
        try {
            manager.notify(SEARCH_STOPPED_ID, notification)
        } catch (e: SecurityException) {
            // Permission withdrawn meanwhile: the screen still says it.
        }
    }

    companion object {
        private const val TAG = "pcphonic"
        private const val WATCH_MS = 250L
        private const val NET_POLL_TICKS = 8

        /** Whether the service is alive (the screen keeps Stop available meanwhile). */
        @Volatile
        var running = false
            private set

        /**
         * Why the last session ended on its own (`Forgotten`, `Update*`, `GaveUp`), for the screen;
         * null after a normal stop or a new start.
         */
        @Volatile
        var outcome: EngineState? = null

        /** The session went over the USB cable: warn once that mobile data could be used. */
        @Volatile
        var cableDataWarning = false

        private const val CHANNEL_ID = "connection"
        private const val NOTIFICATION_ID = 1
        private const val SEARCH_STOPPED_ID = 2
        private const val ACTION_STOP = "app.pcphonic.STOP"

        /**
         * The last start found no readable identity on this phone (not the computer's fault): the
         * screen says so and offers a new scan.
         */
        @Volatile
        var identityProblem = false

        /** A fresh pairing or start: forget why the last session ended. */
        fun clearProblems() {
            outcome = null
            identityProblem = false
        }

        /**
         * Starts the service; call only from a user's tap with the screen in front. False if the
         * system refused (e.g. the app is in the background on Android 12+): never a crash.
         */
        fun start(context: Context): Boolean {
            clearProblems()
            NotificationManagerCompat.from(context).cancel(SEARCH_STOPPED_ID)
            return try {
                ContextCompat.startForegroundService(context, Intent(context, MicService::class.java))
                true
            } catch (e: IllegalStateException) {
                // Includes ForegroundServiceStartNotAllowedException (Android 12+).
                Log.w(TAG, "service start refused: ${e.javaClass.simpleName}")
                false
            } catch (e: SecurityException) {
                Log.w(TAG, "service start refused: ${e.javaClass.simpleName}")
                false
            }
        }

        fun stop(context: Context) {
            // A plain startService: the service is already in the foreground.
            context.startService(Intent(context, MicService::class.java).setAction(ACTION_STOP))
        }
    }
}
