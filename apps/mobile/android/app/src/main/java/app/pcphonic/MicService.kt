package app.pcphonic

import app.pcphonic.ui.isTerminal
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.media.AudioManager
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.util.Log
import androidx.annotation.VisibleForTesting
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

    private val screenReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            // Searching quietly with the screen off: the user is back, try again now.
            if (intent.action == Intent.ACTION_SCREEN_ON && Engine.phase == Engine.Phase.Running) Engine.screenOn()
        }
    }

    /** "Silenciar" / "Volver a hablar", from the notification or the mic button. */
    private val muteReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            when (intent.action) {
                ACTION_MUTE -> setMuteFromNotification(true)
                ACTION_UNMUTE -> setMuteFromNotification(false)
                ACTION_MIC_OFF -> reminder.onOff()
                ACTION_KEEP_MIC -> reminder.onKeep()
            }
        }
    }

    /** The long-mute question and turning the microphone off (spec §6.6). */
    @VisibleForTesting
    internal val reminder = MuteReminder(
        clock = SystemClock::elapsedRealtime,
        post = { r -> main.post { showReminder(r) } },
        turnOff = ::turnMicOff,
    )

    /** A restart of the microphone is running (main thread only). */
    private var restartInFlight = false

    /** The phone refused to restart the microphone from here: the notification asks to open the app (main thread). */
    private var openAppToTalk = false

    /** The engine state the notification shows (main thread only). */
    private var notifState: EngineState? = null

    /** What the notification shows now (main thread only), to post it again only when it changes. */
    private var shownNotif: NotifContent? = null

    override fun onCreate() {
        super.onCreate()
        running = true
        activeReminder = reminder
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
        ContextCompat.registerReceiver(
            this,
            muteReceiver,
            IntentFilter().apply {
                addAction(ACTION_MUTE)
                addAction(ACTION_UNMUTE)
                addAction(ACTION_MIC_OFF)
                addAction(ACTION_KEEP_MIC)
            },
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
            endReminder()
            Engine.stop { main.post { releaseAndStopSelf(startId) } }
            return START_NOT_STICKY
        }
        outcome = null
        cableDataWarning = false
        // A Start that won against a stop on its own finds this service alive: nothing of the last
        // session's reminder (question, microphone off, restart) carries over.
        endReminder()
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
                Engine.StartInput(IdentityStore.load(app), pc, interfaces, unprocessed)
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
        unregisterReceiver(muteReceiver)
        endReminder()
        releaseWifiLock()
        activeReminder = null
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

        // The long-mute question counts only while the voice could flow; its clock stands still otherwise.
        reminder.tick(flowing = s.state == EngineState.STREAMING)

        if (s.cable && !cableSeen) {
            cableSeen = true
            cableDataWarning = true
        }

        // USB tethering does not change the default network: look at the interfaces every 2 s.
        if (++ticks % NET_POLL_TICKS == 0) netWatcher?.poll()

        // The notification follows the state (searching, live, muted).
        main.post { refreshNotification(s.state) }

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

    /** The notification of a session that is starting: "Buscando tu ordenador…" with "Parar". Main thread. */
    private fun buildNotification(): Notification {
        ensureChannel()
        notifState = null
        val content = notificationContent(null, MuteState.muted.value)
        shownNotif = content
        return connectionNotification(this, CHANNEL_ID, content)
    }

    /**
     * Shows the notification for [state] and the current mute, if that changed. Main thread. Only
     * while the engine runs: a refresh posted just before a stop never brings back a notification
     * the stop removed.
     */
    private fun refreshNotification(state: EngineState?) {
        notifState = state
        if (stoppingOnItsOwn || Engine.phase != Engine.Phase.Running) return
        val content = notificationContent(state, MuteState.muted.value, reminder.micOff, openAppToTalk)
        if (content == shownNotif) return
        shownNotif = content
        // Same id as the foreground notification: replaces it. Silently dropped if notifications are off.
        getSystemService(NotificationManager::class.java)
            .notify(NOTIFICATION_ID, connectionNotification(this, CHANNEL_ID, content))
    }

    /**
     * "Silenciar" / "Volver a hablar" from the notification or the mic button: the one phone-side
     * mute ([MuteState]) applied to the engine (a short fade, no click). Main thread.
     */
    fun setMuteFromNotification(on: Boolean) {
        when {
            on -> {
                // Also during a restart: the restart's unmute then sees it and does not apply.
                MuteState.set(true)
                Engine.setMuted(true)
                reminder.onMuted()
            }
            // A restart is already bringing the microphone back; it unmutes when it is done.
            restartInFlight -> MuteState.set(false)
            // Decided in the reminder's lock, against its 30 s timeout: off means restart.
            reminder.onUnmuted() -> restartMic()
            else -> {
                MuteState.set(false)
                MuteState.setRestarting(false)
                Engine.setMuted(false)
            }
        }
        refreshNotification(notifState)
    }

    /**
     * Unmuting with the microphone off (spec §6.6 step 4): restart it, then unmute once its first
     * frame is out; the button shows the waiting arc meanwhile (set before the unmute, so it never
     * flashes live). If the phone refuses to restart it, it stays off and muted and the notification
     * asks to open the app, whose button tries again with the app in front. Main thread.
     */
    private fun restartMic() {
        MuteState.setRestarting(true)
        MuteState.set(false)
        openAppToTalk = false
        restartInFlight = true
        Engine.captureOnAndUnmute(stillUnmute = { !MuteState.muted.value }) { ok ->
            main.post {
                restartInFlight = false
                if (ok) {
                    reminder.onMicBack()
                    // Whatever the user chose last while it restarted.
                    val muted = MuteState.muted.value
                    Engine.setMuted(muted)
                    if (muted) reminder.onMuted()
                } else {
                    MuteState.set(true)
                    openAppToTalk = true
                }
                MuteState.setRestarting(false)
                refreshNotification(notifState)
            }
        }
    }

    /**
     * "Apagar", or no answer to the question: the capture stops, the session stays. Called inside
     * the reminder's lock, from any thread; it only queues work.
     */
    private fun turnMicOff() {
        Engine.captureOff()
        main.post { refreshNotification(notifState) }
    }

    /** Shows or removes the long-mute question, with a sound or a vibration (spec §6.6). Main thread. */
    private fun showReminder(r: Reminder) {
        val manager = NotificationManagerCompat.from(this)
        if (r == Reminder.Gone) {
            manager.cancel(REMINDER_NOTIFICATION_ID)
            return
        }
        if (stoppingOnItsOwn || Engine.phase != Engine.Phase.Running) return
        // Without notifications nobody can answer; no answer turns the microphone off in 30 s.
        if (!notificationsAllowed(this)) return
        ensureReminderChannel(this)
        try {
            manager.notify(REMINDER_NOTIFICATION_ID, reminderNotification(this))
        } catch (e: SecurityException) {
            return
        }
        // The channel sounds on normal and vibrates on vibrate; on silent the system does nothing,
        // so the vibration the spec asks for is ours.
        val ringer = getSystemService(AudioManager::class.java)?.ringerMode ?: AudioManager.RINGER_MODE_NORMAL
        if (ringer == AudioManager.RINGER_MODE_SILENT && alertFor(ringer, dndBlocksReminder()) == Alert.Vibrate) {
            vibrateOnce()
        }
    }

    /** Do Not Disturb is on and the reminder's channel is not allowed through. */
    private fun dndBlocksReminder(): Boolean {
        val nm = getSystemService(NotificationManager::class.java)
        val filter = nm.currentInterruptionFilter
        val dnd = filter != NotificationManager.INTERRUPTION_FILTER_ALL &&
            filter != NotificationManager.INTERRUPTION_FILTER_UNKNOWN
        return dnd && nm.getNotificationChannel(REMINDER_CHANNEL_ID)?.canBypassDnd() != true
    }

    private fun vibrateOnce() {
        val vibrator = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            getSystemService(VibratorManager::class.java)?.defaultVibrator
        } else {
            @Suppress("DEPRECATION")
            getSystemService(Vibrator::class.java)
        }
        vibrator?.vibrate(VibrationEffect.createOneShot(REMINDER_VIBRATION_MS, VibrationEffect.DEFAULT_AMPLITUDE))
    }

    /** The session ends: no question left behind, the microphone counts as on for the next one. */
    private fun endReminder() {
        reminder.onMicBack()
        NotificationManagerCompat.from(this).cancel(REMINDER_NOTIFICATION_ID)
        MuteState.setRestarting(false)
        openAppToTalk = false
    }

    /** After 30 minutes without the computer: a normal notification (tap opens the app). */
    private fun notifySearchStopped() {
        if (!notificationsAllowed(this)) return
        val manager = NotificationManagerCompat.from(this)
        ensureChannel()
        val notification = NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(getString(R.string.search_stopped_notif))
            .setContentIntent(openAppIntent(this))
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
        private const val REMINDER_VIBRATION_MS = 300L

        /** The running service's reminder, read by [setMuted] for what the button shows (main thread). */
        @Volatile
        private var activeReminder: MuteReminder? = null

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
        internal const val ACTION_STOP = "app.pcphonic.STOP"
        private const val ACTION_MUTE = "app.pcphonic.MUTE"
        private const val ACTION_UNMUTE = "app.pcphonic.UNMUTE"
        private const val ACTION_MIC_OFF = "app.pcphonic.MIC_OFF"
        private const val ACTION_KEEP_MIC = "app.pcphonic.KEEP_MIC"

        /** The broadcast that mutes ([on]) or unmutes the running session; delivered to this app only. */
        fun muteIntent(context: Context, on: Boolean): Intent =
            Intent(if (on) ACTION_MUTE else ACTION_UNMUTE).setPackage(context.packageName)

        /** The long-mute question's answer: "Dejarlo encendido" ([keep]) or "Apagar"; delivered to this app only. */
        fun reminderIntent(context: Context, keep: Boolean): Intent =
            Intent(if (keep) ACTION_KEEP_MIC else ACTION_MIC_OFF).setPackage(context.packageName)

        /** The mic button's mute: the same path as the notification's actions. */
        fun setMuted(context: Context, on: Boolean) {
            // At once for the screen; the service applies it to the engine and the notification. An
            // unmute of a microphone that is off shows the waiting arc first, never a live flash (the
            // service decides; this only picks what the button shows meanwhile).
            if (!on && activeReminder?.micOff == true) MuteState.setRestarting(true)
            MuteState.set(on)
            context.sendBroadcast(muteIntent(context, on))
        }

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
