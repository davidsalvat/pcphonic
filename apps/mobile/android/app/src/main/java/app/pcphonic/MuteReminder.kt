package app.pcphonic

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.media.AudioManager
import androidx.compose.ui.graphics.toArgb
import androidx.core.app.NotificationCompat
import app.pcphonic.ui.Tokens

/** What the reminder asks the notification to do. */
enum class Reminder {
    /** Show "Tu micrófono sigue silenciado. ¿Lo apagamos?" with "Apagar" / "Dejarlo encendido". */
    Ask,

    /** Remove that question (answered, unmuted, or the microphone turned off). */
    Gone,
}

/** How the reminder gets the user's attention. */
enum class Alert { Sound, Vibrate, None }

/**
 * Spec §6.6: a short sound, or a vibration if the phone is on silent or vibrate; nothing when Do
 * Not Disturb holds the reminder's channel back ([dndBlocks]).
 */
fun alertFor(ringerMode: Int, dndBlocks: Boolean): Alert = when {
    dndBlocks -> Alert.None
    ringerMode == AudioManager.RINGER_MODE_NORMAL -> Alert.Sound
    else -> Alert.Vibrate
}

/**
 * A long mute (spec §6.6): after [REMIND_AFTER_MS] muted, [post]s the question; "Dejarlo
 * encendido" ([onKeep]) starts the wait again; "Apagar" ([onOff]) or no answer within
 * [ANSWER_WINDOW_MS] removes the question and calls [turnOff] once. Unmuting ([onUnmuted]) ends
 * it all. Only time while the voice could flow counts. Pure timing on the injected [clock] (ms,
 * monotonic); [tick] is called a few times per second. Thread-safe: the service calls it from the
 * main and the watcher thread.
 */
class MuteReminder(
    private val clock: () -> Long,
    private val post: (Reminder) -> Unit,
    private val turnOff: () -> Unit,
) {
    private var mutedSince: Long? = null
    private var askedAt: Long? = null

    /** Since when the voice cannot flow (searching, the computer away); null while it can. */
    private var pausedAt: Long? = null

    /** The microphone was turned off by this reminder and is not back on yet. */
    @Volatile
    var micOff = false
        private set

    /** Muted (again): the wait starts now, unless it is already running. */
    @Synchronized
    fun onMuted() {
        if (mutedSince == null) mutedSince = clock()
    }

    /**
     * Unmuted from anywhere: no question, no turning off. Returns whether the microphone is off,
     * decided in the same lock as the 30 s timeout, so the caller and the reminder always agree:
     * true means the caller must restart it ([micOff] stays true until [onMicBack]).
     */
    @Synchronized
    fun onUnmuted(): Boolean {
        withdrawQuestion()
        if (micOff) return true
        mutedSince = null
        return false
    }

    /** The microphone is back on (restarted), or a new session starts: everything starts over. */
    @Synchronized
    fun onMicBack() {
        withdrawQuestion()
        mutedSince = null
        micOff = false
    }

    /** "Dejarlo encendido": the question goes, the 5 minutes start again. */
    @Synchronized
    fun onKeep() {
        if (mutedSince == null || micOff) return
        withdrawQuestion()
        mutedSince = clock()
    }

    /** "Apagar" (or no answer): the question goes and the microphone turns off, once. */
    @Synchronized
    fun onOff() {
        if (mutedSince == null || micOff) return
        withdrawQuestion()
        micOff = true
        turnOff()
    }

    /**
     * Called a few times per second. [flowing]: the voice could reach the computer now (streaming);
     * while it cannot, both waits (the 5 minutes and the 30 s answer) stand still.
     */
    @Synchronized
    fun tick(flowing: Boolean = true) {
        val now = clock()
        if (!flowing) {
            if (pausedAt == null) pausedAt = now
            return
        }
        pausedAt?.let { paused ->
            pausedAt = null
            // A wait that began during the pause counts from now; an older one skips the pause.
            mutedSince = mutedSince?.let { it + now - maxOf(paused, it) }
            askedAt = askedAt?.let { it + now - maxOf(paused, it) }
        }
        val since = mutedSince ?: return
        if (micOff) return
        val asked = askedAt
        if (asked == null) {
            if (now - since >= remindAfterMs()) {
                askedAt = now
                post(Reminder.Ask)
            }
        } else if (now - asked >= ANSWER_WINDOW_MS) {
            onOff()
        }
    }

    private fun withdrawQuestion() {
        if (askedAt != null) {
            askedAt = null
            post(Reminder.Gone)
        }
    }

    private fun remindAfterMs(): Long = if (shortForTesting) TEST_REMIND_AFTER_MS else REMIND_AFTER_MS

    companion object {
        const val REMIND_AFTER_MS = 300_000L
        const val ANSWER_WINDOW_MS = 30_000L

        /** The developer page's test interval (debug builds only). */
        const val TEST_REMIND_AFTER_MS = 20_000L

        /** Set from the developer page; never in a release build (it has no such page). */
        @Volatile
        var shortForTesting = false
    }
}

/** The reminder's own channel, next to the quiet connection channel. */
const val REMINDER_CHANNEL_ID = "mute_reminder"

/** Id of the reminder notification (the connection notification is 1, "search stopped" 2). */
const val REMINDER_NOTIFICATION_ID = 3

/**
 * "Avisos de silencio", default importance so it can sound (the ringer mode decides how; no
 * vibration of its own). Creating it again is harmless; the user's own changes to it are kept.
 */
fun ensureReminderChannel(context: Context) {
    context.getSystemService(NotificationManager::class.java).createNotificationChannel(
        NotificationChannel(
            REMINDER_CHANNEL_ID,
            context.getString(R.string.mute_reminder_channel),
            NotificationManager.IMPORTANCE_DEFAULT,
        ).apply {
            // Sound on normal; on vibrate the system turns the sound into a buzz. On silent the
            // system does nothing, so [MicService] vibrates once itself (spec 6.6, [alertFor]).
            enableVibration(false)
            lockscreenVisibility = Notification.VISIBILITY_PUBLIC
        },
    )
}

/**
 * The question. Public on the lock screen (its text has no personal data); both actions are
 * broadcasts to the running [MicService] that need no unlock (no activity is opened).
 */
fun reminderNotification(context: Context): Notification {
    fun action(label: Int, requestCode: Int, intent: Intent) = NotificationCompat.Action.Builder(
        0,
        context.getString(label),
        PendingIntent.getBroadcast(context, requestCode, intent, PendingIntent.FLAG_IMMUTABLE),
    ).setAuthenticationRequired(false).build()
    return NotificationCompat.Builder(context, REMINDER_CHANNEL_ID)
        .setSmallIcon(R.drawable.ic_notification)
        .setColor(Tokens.Accent.toArgb())
        .setContentTitle(context.getString(R.string.mute_reminder))
        .setContentIntent(openAppIntent(context))
        .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
        .setCategory(NotificationCompat.CATEGORY_REMINDER)
        .setPriority(NotificationCompat.PRIORITY_DEFAULT)
        // No auto-cancel: opening the app does not answer, so the question stays until an answer,
        // an unmute or the timeout withdraws it (the microphone never turns off unannounced).
        .addAction(action(R.string.mute_reminder_off, 4, MicService.reminderIntent(context, keep = false)))
        .addAction(action(R.string.mute_reminder_keep, 5, MicService.reminderIntent(context, keep = true)))
        // Swiping the question away counts as "Dejarlo encendido".
        .setDeleteIntent(
            PendingIntent.getBroadcast(context, 6, MicService.reminderIntent(context, keep = true), PendingIntent.FLAG_IMMUTABLE),
        )
        .build()
}
