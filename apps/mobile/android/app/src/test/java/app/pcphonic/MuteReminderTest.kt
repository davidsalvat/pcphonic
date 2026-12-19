package app.pcphonic

import android.app.Notification
import android.app.NotificationManager
import android.media.AudioManager
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(AndroidJUnit4::class)
@Config(sdk = [36], qualifiers = "es")
class MuteReminderTest {

    private var now = 0L
    private val posted = mutableListOf<Reminder>()
    private var offs = 0
    private val reminder = MuteReminder({ now }, { posted += it }, { offs++ })

    @After
    fun reset() {
        MuteReminder.shortForTesting = false
    }

    private fun at(ms: Long) {
        now = ms
        reminder.tick()
    }

    @Test
    fun reminds_at_5_minutes_exactly() {
        assertEquals(300_000L, MuteReminder.REMIND_AFTER_MS)
        assertEquals(30_000L, MuteReminder.ANSWER_WINDOW_MS)
        now = 1_000
        reminder.onMuted()
        at(1_000 + 299_999)
        assertEquals(emptyList<Reminder>(), posted)
        at(1_000 + 300_000)
        assertEquals(listOf(Reminder.Ask), posted)
        // Asked once, not every tick.
        at(1_000 + 300_250)
        assertEquals(listOf(Reminder.Ask), posted)
        assertEquals(0, offs)
    }

    @Test
    fun keep_restarts_5_minutes() {
        reminder.onMuted()
        at(300_000)
        now = 310_000
        reminder.onKeep()
        assertEquals(listOf(Reminder.Ask, Reminder.Gone), posted)
        // No turning off for the old question, and the next one 5 minutes after "keep".
        at(400_000)
        assertEquals(0, offs)
        at(609_999)
        assertEquals(2, posted.size)
        at(610_000)
        assertEquals(Reminder.Ask, posted.last())
    }

    @Test
    fun no_answer_in_30s_turns_mic_off() {
        reminder.onMuted()
        at(300_000)
        at(329_999)
        assertEquals(0, offs)
        at(330_000)
        assertEquals(1, offs)
        assertEquals(listOf(Reminder.Ask, Reminder.Gone), posted)
        assertTrue(reminder.micOff)
        // Off once; nothing more while it stays off.
        at(1_000_000)
        assertEquals(1, offs)
        assertEquals(2, posted.size)
    }

    @Test
    fun off_action_turns_mic_off_at_once() {
        reminder.onMuted()
        at(300_000)
        now = 301_000
        reminder.onOff()
        assertEquals(1, offs)
        assertEquals(listOf(Reminder.Ask, Reminder.Gone), posted)
        reminder.onOff()
        assertEquals(1, offs)
    }

    @Test
    fun unmute_cancels_reminder() {
        reminder.onMuted()
        at(300_000)
        reminder.onUnmuted()
        assertEquals(listOf(Reminder.Ask, Reminder.Gone), posted)
        at(400_000)
        assertEquals(0, offs)
        assertFalse(reminder.micOff)
        // Unmuted before 5 minutes: nothing at all.
        reminder.onMuted()
        at(500_000)
        reminder.onUnmuted()
        at(900_000)
        assertEquals(2, posted.size)
        // An answer that arrives after the unmute does nothing.
        reminder.onOff()
        assertEquals(0, offs)
    }

    @Test
    fun muting_again_while_muted_does_not_restart_the_wait() {
        reminder.onMuted()
        now = 200_000
        reminder.onMuted()
        at(300_000)
        assertEquals(listOf(Reminder.Ask), posted)
    }

    @Test
    fun debug_interval_is_20_seconds() {
        MuteReminder.shortForTesting = true
        reminder.onMuted()
        at(19_999)
        assertTrue(posted.isEmpty())
        at(20_000)
        assertEquals(listOf(Reminder.Ask), posted)
    }

    @Test
    fun alert_follows_ringer_mode() {
        assertEquals(Alert.Sound, alertFor(AudioManager.RINGER_MODE_NORMAL, dndBlocks = false))
        assertEquals(Alert.Vibrate, alertFor(AudioManager.RINGER_MODE_VIBRATE, dndBlocks = false))
        // Spec 6.6: on silent too, a vibration.
        assertEquals(Alert.Vibrate, alertFor(AudioManager.RINGER_MODE_SILENT, dndBlocks = false))
        for (mode in listOf(AudioManager.RINGER_MODE_NORMAL, AudioManager.RINGER_MODE_VIBRATE, AudioManager.RINGER_MODE_SILENT)) {
            assertEquals(Alert.None, alertFor(mode, dndBlocks = true))
        }
    }

    @Test
    fun actions_have_public_visibility_and_no_auth() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        ensureReminderChannel(context)
        val channel = context.getSystemService(NotificationManager::class.java).getNotificationChannel(REMINDER_CHANNEL_ID)
        assertEquals(NotificationManager.IMPORTANCE_DEFAULT, channel.importance)
        assertEquals("Avisos de silencio", channel.name)

        val n = reminderNotification(context)
        assertEquals(Notification.VISIBILITY_PUBLIC, n.visibility)
        assertEquals("Tu micrófono sigue silenciado. ¿Lo apagamos?", n.extras.getString(Notification.EXTRA_TITLE))
        assertEquals(listOf("Apagar", "Dejarlo encendido"), n.actions.map { it.title.toString() })
        for (action in n.actions) {
            assertFalse("${action.title} needs no unlock", action.isAuthenticationRequired)
            // A broadcast to this app, not an activity: it works on the lock screen.
            val intent = shadowOf(action.actionIntent).savedIntent
            assertTrue(action.actionIntent.isBroadcast)
            assertEquals(context.packageName, intent.`package`)
        }
        assertTrue(n.actions[0].actionIntent != n.actions[1].actionIntent)
    }

    @Test
    fun mic_off_notification_has_unmute_and_stop() {
        val content = notificationContent(uniffi.pcphonic_mobile.EngineState.STREAMING, muted = true, micOff = true)
        assertEquals(R.string.notif_mic_off, content.text)
        assertEquals(listOf(NotifAction.Unmute, NotifAction.Stop), content.actions)
    }

    @Test
    fun unmute_after_the_timeout_restarts_the_mic() {
        reminder.onMuted()
        at(300_000)
        at(330_000)
        assertEquals(1, offs)
        // The unmute sees the microphone off, in the same lock that turned it off.
        assertTrue(reminder.onUnmuted())
        assertTrue("off until it is really back", reminder.micOff)
        at(2_000_000)
        assertEquals(1, offs)
        reminder.onMicBack()
        assertFalse(reminder.micOff)
        // A fresh mute starts a fresh wait.
        now = 3_000_000
        reminder.onMuted()
        at(3_300_000)
        assertEquals(Reminder.Ask, posted.last())
    }

    @Test
    fun unmute_before_the_timeout_wins_for_good() {
        reminder.onMuted()
        at(300_000)
        assertFalse(reminder.onUnmuted())
        at(330_000)
        assertEquals(0, offs)
        assertFalse(reminder.micOff)
    }

    @Test
    fun timeout_and_unmute_racing_always_agree() {
        // The watcher's tick and a main-thread unmute at the same moment: either the unmute saw the
        // microphone off (and restarts it), or the microphone was never turned off.
        repeat(300) {
            var t = 0L
            var turnedOff = 0
            val r = MuteReminder({ t }, {}, { turnedOff++ })
            r.onMuted()
            t = 300_000
            r.tick()
            t = 330_000
            val start = java.util.concurrent.CountDownLatch(1)
            val ticker = Thread {
                start.await()
                r.tick()
            }
            ticker.start()
            start.countDown()
            val sawOff = r.onUnmuted()
            ticker.join()
            assertEquals(if (sawOff) 1 else 0, turnedOff)
            assertEquals(sawOff, r.micOff)
        }
    }

    @Test
    fun swiping_the_question_away_keeps_the_mic() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        ensureReminderChannel(context)
        val delete = reminderNotification(context).deleteIntent
        val swipe = shadowOf(delete)
        assertTrue(delete.isBroadcast)
        assertEquals(MicService.reminderIntent(context, keep = true).action, swipe.savedIntent.action)
        assertEquals(context.packageName, swipe.savedIntent.`package`)
    }

    @Test
    fun time_without_the_voice_flowing_does_not_count() {
        reminder.onMuted()
        at(100_000)
        // The computer goes away for 15 minutes: the wait stands still.
        now = 100_000
        reminder.tick(flowing = false)
        now = 1_000_000
        reminder.tick(flowing = false)
        assertTrue(posted.isEmpty())
        // Back: 100 s counted before, 200 s more to go.
        at(1_000_000)
        at(1_199_999)
        assertTrue(posted.isEmpty())
        at(1_200_000)
        assertEquals(listOf(Reminder.Ask), posted)
    }

    @Test
    fun a_mute_while_the_voice_is_away_counts_from_its_return() {
        now = 0
        reminder.tick(flowing = false)
        now = 50_000
        reminder.onMuted()
        now = 500_000
        reminder.tick(flowing = false)
        at(600_000)
        at(899_999)
        assertTrue(posted.isEmpty())
        at(900_000)
        assertEquals(listOf(Reminder.Ask), posted)
    }

    @Test
    fun the_answer_window_also_waits_for_the_voice() {
        reminder.onMuted()
        at(300_000)
        at(310_000)
        // Away for a minute while the question shows: the 30 s do not run out meanwhile.
        now = 310_000
        reminder.tick(flowing = false)
        now = 370_000
        reminder.tick(flowing = false)
        assertEquals(0, offs)
        at(370_000)
        at(389_999)
        assertEquals(0, offs)
        at(390_000)
        assertEquals(1, offs)
    }

    @Test
    fun tapping_the_question_leaves_it_until_answered() {
        // Opening the app does not answer: the question stays, so the microphone never turns off
        // without it showing (the service withdraws it on an answer, an unmute or the timeout).
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        ensureReminderChannel(context)
        val n = reminderNotification(context)
        assertEquals(0, n.flags and Notification.FLAG_AUTO_CANCEL)
        assertTrue(n.contentIntent.isActivity)
    }

    @Test
    fun the_channel_does_not_vibrate_by_itself() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        ensureReminderChannel(context)
        val channel = context.getSystemService(NotificationManager::class.java).getNotificationChannel(REMINDER_CHANNEL_ID)
        // Sound on normal (the system turns it into a buzz on vibrate); the app vibrates on silent only.
        assertFalse(channel.shouldVibrate())
    }

    @Test
    fun refused_restart_asks_to_open_the_app() {
        val content = notificationContent(
            uniffi.pcphonic_mobile.EngineState.STREAMING, muted = true, micOff = true, openApp = true,
        )
        assertEquals(R.string.notif_open_app, content.text)
        assertEquals(listOf(NotifAction.Stop), content.actions)
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        assertEquals("Abre PCphonic para volver a hablar.", context.getString(R.string.notif_open_app))
    }
}
