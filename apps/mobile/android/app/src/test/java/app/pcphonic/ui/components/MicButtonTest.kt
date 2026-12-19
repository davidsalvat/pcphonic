package app.pcphonic.ui.components

import androidx.compose.ui.test.assertContentDescriptionEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import app.pcphonic.R
import app.pcphonic.ui.PcphonicTheme
import app.pcphonic.ui.Tokens
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config

@RunWith(AndroidJUnit4::class)
@Config(sdk = [36])
class MicButtonTest {

    @get:Rule
    val compose = createComposeRule()

    private fun string(id: Int): String = ApplicationProvider.getApplicationContext<android.content.Context>().getString(id)

    private fun show(look: MicLook, level: Float, onTap: () -> Unit = {}) {
        compose.setContent {
            PcphonicTheme { MicButton(look = look, level = level, onTap = onTap) }
        }
        compose.waitForIdle()
    }

    private fun <T> micProperty(key: androidx.compose.ui.semantics.SemanticsPropertyKey<T>): T =
        compose.onNodeWithTag(ComponentTags.MIC_BUTTON).fetchSemanticsNode().config[key]

    @Test
    fun mic_live_is_green_and_scales_at_most_5_percent() {
        show(MicLook.Live, level = 1f)
        assertEquals(Tokens.Ok, micProperty(MicFill))
        val loud = micProperty(MicScale)
        assertTrue("a loud voice grows the button, got $loud", loud > 1f)
        assertTrue("never more than 5 %, got $loud", loud <= 1.05f + 1e-4f)
    }

    @Test
    fun mic_level_above_one_is_clamped() {
        show(MicLook.Live, level = 3f)
        assertTrue(micProperty(MicScale) <= 1.05f + 1e-4f)
    }

    @Test
    fun mic_muted_shows_slash() {
        show(MicLook.Muted, level = 1f)
        assertEquals(Tokens.Line, micProperty(MicFill))
        assertEquals(1f, micProperty(MicScale))
        compose.onNodeWithTag(ComponentTags.MIC_SLASH, useUnmergedTree = true).assertExists()
        compose.onNodeWithTag(ComponentTags.MIC_BUTTON).assertContentDescriptionEquals(string(R.string.window_unmute))
    }

    @Test
    fun mic_live_and_idle_have_no_slash() {
        show(MicLook.Live, level = 0f)
        compose.onNodeWithTag(ComponentTags.MIC_SLASH, useUnmergedTree = true).assertDoesNotExist()
        compose.onNodeWithTag(ComponentTags.MIC_BUTTON).assertContentDescriptionEquals(string(R.string.window_mute))
    }

    @Test
    fun mic_idle_is_grey_and_says_start() {
        show(MicLook.Idle, level = 1f)
        assertEquals(Tokens.Line, micProperty(MicFill))
        compose.onNodeWithTag(ComponentTags.MIC_SLASH, useUnmergedTree = true).assertDoesNotExist()
        compose.onNodeWithTag(ComponentTags.MIC_BUTTON).assertContentDescriptionEquals(string(R.string.start_talking))
    }

    @Test
    fun mic_waiting_shows_the_arc() {
        show(MicLook.Waiting, level = 0f)
        compose.onNodeWithTag(ComponentTags.WAITING_ARC, useUnmergedTree = true).assertExists()
    }

    @Test
    fun mic_restarting_shows_the_arc_and_says_it_turns_on() {
        // Not "connecting": the session is there, only the microphone is coming back.
        show(MicLook.Restarting, level = 0f)
        compose.onNodeWithTag(ComponentTags.WAITING_ARC, useUnmergedTree = true).assertExists()
        assertEquals(Tokens.Line, micProperty(MicFill))
        compose.onNodeWithTag(ComponentTags.MIC_BUTTON).assertContentDescriptionEquals(string(R.string.mic_turning_on))
    }

    @Test
    fun mic_waiting_says_connecting() {
        show(MicLook.Waiting, level = 0f)
        compose.onNodeWithTag(ComponentTags.MIC_BUTTON).assertContentDescriptionEquals(string(R.string.connecting))
    }

    @Test
    fun mic_tap_calls_back() {
        var taps = 0
        show(MicLook.Muted, level = 0f) { taps++ }
        compose.onNodeWithTag(ComponentTags.MIC_BUTTON).performClick()
        assertEquals(1, taps)
    }
}
