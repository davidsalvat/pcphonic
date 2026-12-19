package app.pcphonic

import android.Manifest
import android.app.Notification
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.annotation.StringRes
import androidx.compose.ui.graphics.toArgb
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import app.pcphonic.ui.Tokens
import uniffi.pcphonic_mobile.EngineState

/** A button of the connection notification (spec §8). */
enum class NotifAction(@param:StringRes val label: Int) {
    /** "Silenciar". */
    Mute(R.string.window_mute),

    /** "Volver a hablar". */
    Unmute(R.string.window_unmute),

    /** "Parar". */
    Stop(R.string.notif_stop),
}

/** What the connection notification says and offers. */
data class NotifContent(@param:StringRes val text: Int, val actions: List<NotifAction>)

/**
 * Pure: the notification for the engine's [state] (null: still starting) and the phone-side
 * [muted] (spec §8). Outside the app there is no drawing, so here the words say the state. [micOff]:
 * the microphone was turned off after a long mute (spec §6.6); [openApp]: the phone refused to
 * restart it from here, so the app (opened by tapping) has to.
 */
fun notificationContent(
    state: EngineState?,
    muted: Boolean,
    micOff: Boolean = false,
    openApp: Boolean = false,
): NotifContent = when (state) {
    EngineState.STREAMING ->
        if (micOff && openApp) {
            NotifContent(R.string.notif_open_app, listOf(NotifAction.Stop))
        } else if (micOff) {
            NotifContent(R.string.notif_mic_off, listOf(NotifAction.Unmute, NotifAction.Stop))
        } else if (muted) {
            NotifContent(R.string.notif_muted, listOf(NotifAction.Unmute, NotifAction.Stop))
        } else {
            NotifContent(R.string.notif_title, listOf(NotifAction.Mute, NotifAction.Stop))
        }
    EngineState.CONNECTING -> NotifContent(R.string.connecting, listOf(NotifAction.Stop))
    EngineState.PC_AWAY -> NotifContent(R.string.pc_away, listOf(NotifAction.Stop))
    // Starting, searching, or a state the service is about to end on: the search is what shows.
    else -> NotifContent(R.string.searching, listOf(NotifAction.Stop))
}

/**
 * The ongoing notification of [MicService] on [channel]: [content]'s text, its actions, the
 * accent colour and the one-colour logo. Tapping it opens the app. "Silenciar" / "Volver a
 * hablar" are broadcasts to the running service (not service starts, which would count as new
 * start requests and could keep a stopping service alive); "Parar" is the service's stop.
 */
fun connectionNotification(context: Context, channel: String, content: NotifContent): Notification {
    val builder = NotificationCompat.Builder(context, channel)
        .setSmallIcon(R.drawable.ic_notification)
        .setColor(Tokens.Accent.toArgb())
        .setContentTitle(context.getString(content.text))
        .setContentIntent(openAppIntent(context))
        .setOngoing(true)
        .setOnlyAlertOnce(true)
        .setCategory(NotificationCompat.CATEGORY_SERVICE)
        .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
    for (action in content.actions) {
        builder.addAction(0, context.getString(action.label), actionIntent(context, action))
    }
    return builder.build()
}

private fun actionIntent(context: Context, action: NotifAction): PendingIntent = when (action) {
    NotifAction.Stop -> PendingIntent.getService(
        context,
        1,
        Intent(context, MicService::class.java).setAction(MicService.ACTION_STOP),
        PendingIntent.FLAG_IMMUTABLE,
    )
    NotifAction.Mute, NotifAction.Unmute -> PendingIntent.getBroadcast(
        context,
        if (action == NotifAction.Mute) 2 else 3,
        MicService.muteIntent(context, on = action == NotifAction.Mute),
        PendingIntent.FLAG_IMMUTABLE,
    )
}

/** Tapping a notification of this app: opens it, reusing the screen already open. */
fun openAppIntent(context: Context): PendingIntent = PendingIntent.getActivity(
    context,
    0,
    Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
    PendingIntent.FLAG_IMMUTABLE,
)

/** Whether a notification posted now can show: the permission (Android 13+) and the app's switch. */
fun notificationsAllowed(context: Context): Boolean {
    val permitted = Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
        ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) ==
        PackageManager.PERMISSION_GRANTED
    return permitted && NotificationManagerCompat.from(context).areNotificationsEnabled()
}
