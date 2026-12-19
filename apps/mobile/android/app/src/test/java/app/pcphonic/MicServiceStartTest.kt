package app.pcphonic

import android.content.Intent
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.After
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.annotation.Config

/** A new start request on a service that is still alive (spec §6.6: no reminder state carries over). */
@RunWith(AndroidJUnit4::class)
@Config(sdk = [36], qualifiers = "es")
class MicServiceStartTest {

    private val context = ApplicationProvider.getApplicationContext<android.content.Context>()

    @After
    fun reset() {
        MuteState.sessionStarted()
    }

    @Test
    fun a_new_start_forgets_the_last_sessions_reminder() {
        val controller = Robolectric.buildService(MicService::class.java).create()
        val service = controller.get()
        // The last session left the microphone off and a restart showing.
        service.reminder.onMuted()
        service.reminder.onOff()
        MuteState.setRestarting(true)
        assertTrue(service.reminder.micOff)

        // A Start that won against the service's own stop: the service lives on.
        controller.withIntent(Intent(context, MicService::class.java)).startCommand(0, 2)

        assertFalse("the microphone counts as on again", service.reminder.micOff)
        assertFalse(MuteState.restarting.value)
        controller.destroy()
    }
}
