package app.pcphonic

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.test.ext.junit.runners.AndroidJUnit4
import app.pcphonic.ui.PcphonicTheme
import app.pcphonic.ui.SettingsActions
import app.pcphonic.ui.SettingsPage
import app.pcphonic.ui.SettingsState
import app.pcphonic.ui.SettingsTags
import app.pcphonic.ui.Wish
import app.pcphonic.ui.components.LocalReducedMotion
import com.github.takahirom.roborazzi.captureRoboImage
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import uniffi.pcphonic_mobile.DevCongestion
import uniffi.pcphonic_mobile.DevTransport
import uniffi.pcphonic_mobile.EngineState
import uniffi.pcphonic_mobile.EngineStats
import uniffi.pcphonic_mobile.InputPreset

/** The developer page (spec §11): debug builds only, reached by a long press on the version. */
@RunWith(AndroidJUnit4::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], qualifiers = "es-w360dp-h760dp-xhdpi")
class DeveloperPageTest {

    @get:Rule
    val compose = createComposeRule()

    @Test
    fun long_press_version_opens_developer_in_debug() {
        assertTrue(DEVELOPER_PAGE)
        var opened = 0
        val on = object : SettingsActions {
            override fun forget(pc: SavedComputer) = Unit
            override fun connectAnother() = Unit
            override fun setShowNumbers(on: Boolean) = Unit
            override fun wish(w: Wish) = Unit
            override fun openDeveloper() { opened++ }
            override fun back() = Unit
        }
        compose.setContent {
            PcphonicTheme { SettingsPage(SettingsState(emptyList(), null, false, false, "0.1.0"), on) }
        }
        // A plain tap does nothing: only the long press opens it.
        compose.onNodeWithTag(SettingsTags.FOOT).performClick()
        assertEquals(0, opened)
        compose.onNodeWithTag(SettingsTags.FOOT).performTouchInput { longClick() }
        assertEquals(1, opened)
    }

    @Test
    fun event_stats_show_sent_and_unsent_events() {
        assertEquals(listOf("42", "3"), devEventStatsArgs(stats(eventDatagrams = 42uL, eventsUnsent = 3uL)).toList())
    }

    @Test
    fun choices_are_applied() {
        var choices = DevChoices(InputPreset.UNPROCESSED, DevTransport.QUIC, DevCongestion.FLOOR)
        compose.setContent {
            PcphonicTheme {
                DeveloperContent(choices, null, onChoices = { choices = it }, onBack = {})
            }
        }
        compose.onNodeWithText("VoiceCommunication", substring = true).performClick()
        assertEquals(InputPreset.VOICE_COMMUNICATION, choices.preset)
    }

    @Test
    fun screenshot_developer() {
        compose.setContent {
            CompositionLocalProvider(LocalReducedMotion provides true) {
                PcphonicTheme {
                    DeveloperContent(
                        DevChoices(InputPreset.UNPROCESSED, DevTransport.QUIC, DevCongestion.FLOOR),
                        stats(eventDatagrams = 412uL, eventsUnsent = 0uL),
                        onChoices = {},
                        onBack = {},
                    )
                }
            }
        }
        compose.onRoot().captureRoboImage("src/test/screenshots/developer.png")
    }

    private fun stats(eventDatagrams: ULong, eventsUnsent: ULong) = EngineStats(
        EngineState.STREAMING, 182_340uL, 0uL, true, 96u, 0uL, emptyList(), 0u, null, 3_812uL, false,
        eventDatagrams = eventDatagrams, eventsUnsent = eventsUnsent,
    )
}
