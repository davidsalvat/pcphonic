package app.pcphonic

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.TimeUnit
import uniffi.pcphonic_mobile.EngineState

/**
 * Foreground service (type `microphone`) that owns the engine, so the voice keeps going with the
 * screen off. Start: notification, low-latency Wifi lock, then the Rust engine. Stop (button or
 * the notification's action): engine, Wifi lock, service. If the engine breaks on its own (the
 * microphone disappears), the service notices within half a second and ends the same way.
 *
 * Started only from [MainActivity] once the microphone permission is granted.
 */
class MicService : Service() {

    private val main = Handler(Looper.getMainLooper())
    private var wifiLock: WifiManager.WifiLock? = null
    private var watcher: ScheduledExecutorService? = null

    /** The latest start request; stopping with an older id is ignored (a newer Start won). */
    @Volatile
    private var latestStartId = 0

    @Volatile
    private var stoppingAfterFailure = false

    override fun onCreate() {
        super.onCreate()
        running = true
        watcher = Executors.newSingleThreadScheduledExecutor { r -> Thread(r, "pcphonic-watch") }.also {
            it.scheduleWithFixedDelay(::checkEngine, WATCH_MS, WATCH_MS, TimeUnit.MILLISECONDS)
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        latestStartId = startId
        if (intent?.action == ACTION_STOP) {
            Engine.stop { main.post { releaseAndStopSelf(startId) } }
            return START_NOT_STICKY
        }
        ServiceCompat.startForeground(
            this,
            NOTIFICATION_ID,
            buildNotification(),
            // The microphone type exists from Android 11; Android 10 needs no type for this service.
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE else 0,
        )
        acquireWifiLock()
        // Build.MODEL is shown on the computer's console; it is never logged here.
        Engine.start(Build.MODEL) { ok ->
            if (!ok) main.post { releaseAndStopSelf(startId) }
        }
        // Never restarted by the system on its own: the user starts it.
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        // Killed or stopped by the system: do not leave the microphone open.
        if (Engine.phase == Engine.Phase.Running || Engine.phase == Engine.Phase.Starting) {
            Engine.stop()
        }
        watcher?.shutdownNow()
        watcher = null
        releaseWifiLock()
        running = false
        super.onDestroy()
    }

    /** On the watcher thread: a broken engine releases the microphone, the Wifi lock and the service. */
    private fun checkEngine() {
        if (stoppingAfterFailure || Engine.phase != Engine.Phase.Running) return
        if (Engine.stats().state != EngineState.FAILED) return
        stoppingAfterFailure = true
        // The request current when the failure was seen: a Start tapped after this one wins.
        val startId = latestStartId
        Log.w(TAG, "engine failed; stopping the service")
        Engine.stop(failed = true) {
            main.post {
                stoppingAfterFailure = false
                releaseAndStopSelf(startId)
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

    private fun acquireWifiLock() {
        if (wifiLock?.isHeld == true) return
        val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        // Keeps the Wifi radio out of power save while the voice is flowing (API 29+).
        wifiLock = wifi.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "pcphonic:voice").apply {
            setReferenceCounted(false)
            acquire()
        }
    }

    private fun releaseWifiLock() {
        wifiLock?.let { if (it.isHeld) it.release() }
        wifiLock = null
    }

    private fun buildNotification(): Notification {
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(
                CHANNEL_ID,
                getString(R.string.notif_channel),
                NotificationManager.IMPORTANCE_LOW,
            ),
        )
        val open = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val stop = PendingIntent.getService(
            this,
            1,
            Intent(this, MicService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_IMMUTABLE,
        )
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(getString(R.string.notif_title))
            .setContentIntent(open)
            .addAction(0, getString(R.string.stop), stop)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .build()
    }

    companion object {
        private const val TAG = "pcphonic"
        private const val WATCH_MS = 500L

        /** Whether the service is alive (the screen keeps Stop available meanwhile). */
        @Volatile
        var running = false
            private set

        private const val CHANNEL_ID = "connection"
        private const val NOTIFICATION_ID = 1
        private const val ACTION_STOP = "app.pcphonic.STOP"

        fun start(context: Context) {
            ContextCompat.startForegroundService(context, Intent(context, MicService::class.java))
        }

        fun stop(context: Context) {
            // A plain startService: the service is already in the foreground.
            context.startService(Intent(context, MicService::class.java).setAction(ACTION_STOP))
        }
    }
}
