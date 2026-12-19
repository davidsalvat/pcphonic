package app.pcphonic

import android.app.NotificationChannel
import android.app.NotificationManager
import androidx.compose.ui.graphics.toArgb
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import app.pcphonic.ui.Tokens
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import uniffi.pcphonic_mobile.EngineState

@RunWith(AndroidJUnit4::class)
@Config(sdk = [36], qualifiers = "es")
class MicServiceNotificationTest {

    private val context = ApplicationProvider.getApplicationContext<android.content.Context>()

    private fun labels(state: EngineState?, muted: Boolean): List<String> {
        context.getSystemService(NotificationManager::class.java)
            .createNotificationChannel(NotificationChannel("test", "test", NotificationManager.IMPORTANCE_LOW))
        val n = connectionNotification(context, "test", notificationContent(state, muted))
        assertEquals("accent colour", Tokens.Accent.toArgb(), n.color)
        assertEquals(R.drawable.ic_notification, n.smallIcon.resId)
        return n.actions.orEmpty().map { it.title.toString() }
    }

    @Test
    fun notification_live_has_mute_and_stop() {
        assertEquals(listOf("Silenciar", "Parar"), labels(EngineState.STREAMING, muted = false))
        assertEquals(R.string.notif_title, notificationContent(EngineState.STREAMING, false).text)
    }

    @Test
    fun notification_muted_has_unmute_and_stop() {
        assertEquals(listOf("Volver a hablar", "Parar"), labels(EngineState.STREAMING, muted = true))
        assertEquals(R.string.notif_muted, notificationContent(EngineState.STREAMING, true).text)
    }

    @Test
    fun notification_searching_has_stop_only() {
        for (state in listOf(null, EngineState.SEARCHING, EngineState.STOPPED, EngineState.CONNECTING, EngineState.PC_AWAY)) {
            // A mute without a computer to hear it means nothing: only "Parar".
            assertEquals("$state", listOf("Parar"), labels(state, muted = true))
        }
        assertEquals(R.string.searching, notificationContent(EngineState.SEARCHING, false).text)
        assertEquals(R.string.searching, notificationContent(null, false).text)
    }

    @Test
    fun mute_actions_are_broadcasts_to_this_app_only() {
        val on = MicService.muteIntent(context, on = true)
        val off = MicService.muteIntent(context, on = false)
        assertEquals(context.packageName, on.`package`)
        assertEquals(context.packageName, off.`package`)
        assertTrue(on.action != off.action)
    }

    @Test
    fun every_notification_opens_the_app_the_same_way() {
        context.getSystemService(NotificationManager::class.java)
            .createNotificationChannel(NotificationChannel("test", "test", NotificationManager.IMPORTANCE_LOW))
        ensureReminderChannel(context)
        val open = openAppIntent(context)
        assertTrue(open.isActivity)
        assertEquals(open, connectionNotification(context, "test", notificationContent(null, false)).contentIntent)
        assertEquals(open, reminderNotification(context).contentIntent)
    }

    @Test
    fun session_started_by_tap_starts_unmuted() {
        MuteState.set(true)
        MuteState.sessionStarted()
        assertFalse(MuteState.muted.value)
    }
}
