package app.pcphonic.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.Density
import androidx.test.ext.junit.runners.AndroidJUnit4
import app.pcphonic.PairState
import app.pcphonic.R
import app.pcphonic.SavedComputer
import app.pcphonic.ui.components.ComponentTags
import app.pcphonic.ui.components.LocalReducedMotion
import app.pcphonic.ui.components.MicLook
import app.pcphonic.ui.components.MicScale
import com.github.takahirom.roborazzi.captureRoboImage
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import uniffi.pcphonic_mobile.Diagnostic
import uniffi.pcphonic_mobile.EngineState

/**
 * The main screen for every row of the spec §6.3 table, in Spanish on a 360 × 760 dp phone, at
 * the normal font size and at 200 % (Review Focus 1: long titles and two-line sentences wrap
 * beside the mic button, never under it). Recorded with `:app:recordRoborazziDebug`.
 */
@RunWith(AndroidJUnit4::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], qualifiers = "es-w360dp-h760dp-xhdpi")
class MainScreenTest {

    @get:Rule
    val compose = createComposeRule()

    private val saved = SavedComputer("ab".repeat(32), "id", "Sobremesa de casa", 1, emptyList(), listOf(1), 1L, false)

    private fun inputs(
        notice: Notice? = null,
        pairing: PairState? = null,
        session: Session = Session.On,
        engine: EngineState = EngineState.STREAMING,
        diagnostic: Diagnostic? = null,
        computer: SavedComputer? = saved,
        pc: PcStateView? = null,
        firstSessionDone: Boolean = true,
        localMuted: Boolean = false,
        blocked: Boolean = false,
    ) = Inputs(
        notice, pairing, session, engine, diagnostic, computer, pc, null, firstSessionDone,
        nowMs = 0, showNumbers = false, localMuted = localMuted, permissionBlocked = blocked,
    )

    private fun pc(position: Position, chosen: Boolean = false, problems: List<Int> = emptyList(), muted: Boolean = false) =
        PcStateView(1, 0, muted, position, chosen, false, 4, problems, synced = true)

    /** Renders [view] at font scale 1 and 2 and records both; checks the text never reaches the mic. */
    private fun rows(name: String, view: MainView) {
        var fontScale by mutableFloatStateOf(1f)
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(
                LocalReducedMotion provides true,
                LocalDensity provides Density(density.density, fontScale),
            ) {
                PcphonicTheme {
                    MainScreen(view, level = { 0.3f }, menu = null, callbacks = MainCallbacks())
                }
            }
        }
        for (scale in listOf(1f, 2f)) {
            fontScale = scale
            compose.waitForIdle()
            if (view.micVisible) assertTitleClearOfMic(name, scale)
            val suffix = if (scale == 1f) "" else "_font200"
            compose.onRoot().captureRoboImage("src/test/screenshots/main_$name$suffix.png")
        }
    }

    private fun assertTitleClearOfMic(name: String, scale: Float) {
        val mic = compose.onNodeWithTag(ComponentTags.MIC_BUTTON).getUnclippedBoundsInRoot()
        val title = compose.onNodeWithTag(MainTags.TITLE_BLOCK).getUnclippedBoundsInRoot()
        assertTrue("$name at ${scale}x: the title block reaches under the mic button", title.right <= mic.left)
    }

    @Test fun row01_permission_reason() =
        rows("row01_permission_reason", viewOf(inputs(notice = Notice.MicReason, session = Session.Off, engine = EngineState.STOPPED)))

    @Test fun row02_permission_refused() =
        rows("row02_permission_refused", viewOf(inputs(notice = Notice.MicDenied, session = Session.Off, engine = EngineState.STOPPED, blocked = true)))

    @Test fun row03_first_run() = rows("row03_first_run", viewOf(inputs(computer = null, session = Session.Off)))

    @Test fun row04_link_arrived() =
        rows("row04_link_arrived", viewOf(inputs(computer = null, session = Session.Off, pairing = PairState.ConfirmLink)))

    @Test fun row05_connecting() =
        rows("row05_connecting", viewOf(inputs(computer = null, session = Session.Off, pairing = PairState.Connecting)))

    @Test fun row06_pairing_failed() =
        rows("row06_pairing_failed", viewOf(inputs(computer = null, session = Session.Off, pairing = PairState.Ended(R.string.code_expired))))

    private val unreachable = PairState.Ended(R.string.diagnostics_different_networks_message, diagnostic = Diagnostic.DIFFERENT_NETWORKS)

    @Test fun row06_pairing_unreachable() =
        rows("row06_pairing_unreachable", viewOf(inputs(computer = null, session = Session.Off, pairing = unreachable)))

    @Test
    fun row06_unreachable_links_to_its_problem_page() {
        val actions = mutableListOf<ActionKind>()
        compose.setContent {
            PcphonicTheme {
                MainScreen(viewOf(inputs(computer = null, session = Session.Off, pairing = unreachable)), { 0f }, null, MainCallbacks(onAction = { actions += it }))
            }
        }
        compose.onNodeWithTag(ComponentTags.TITLE_LINK).performClick()
        compose.onNodeWithTag(ComponentTags.TITLE_MAIN).performClick()
        assertEquals(listOf(ActionKind.SeeWhatHappens, ActionKind.Scan), actions)
    }

    @Test fun row07_forgotten() = rows("row07_forgotten", viewOf(inputs(computer = saved.copy(forgotten = true), session = Session.Off)))

    @Test fun row08_idle_first_time() =
        rows("row08_idle_first_time", viewOf(inputs(session = Session.Off, engine = EngineState.STOPPED, firstSessionDone = false)))

    @Test fun row09_searching() = rows("row09_searching", viewOf(inputs(engine = EngineState.SEARCHING)))

    @Test fun row09_searching_diagnostic() =
        rows("row09_searching_diagnostic", viewOf(inputs(engine = EngineState.SEARCHING, diagnostic = Diagnostic.DIFFERENT_NETWORKS)))

    @Test fun row10_pc_away() = rows("row10_pc_away", viewOf(inputs(engine = EngineState.PC_AWAY)))

    @Test fun row11_problem() =
        rows("row11_problem", viewOf(inputs(pc = pc(Position.Hand, problems = listOf(ProblemIds.VOICE_QUIET)))))

    @Test fun row12_chosen_by_hand() = rows("row12_chosen_by_hand", viewOf(inputs(pc = pc(Position.Table, chosen = true))))

    @Test fun row13_connected() = rows("row13_connected", viewOf(inputs()))

    /** "Mostrar números" before the PC's numbers exist: only the phone's own delay. */
    @Test fun row13_local_numbers() =
        rows("row13_local_numbers", viewOf(inputs()).copy(numbers = Numbers(9_000, null, null, null)))

    @Test
    fun only_the_numbers_that_exist_are_shown() {
        numbers(Numbers(9_000, null, null, null))
        compose.onNodeWithText("Retraso").assertExists()
        compose.onNodeWithText("9 ms").assertExists()
        for (absent in listOf("Pérdidas", "Variación", "Desfase del reloj", "—")) compose.onNodeWithText(absent).assertDoesNotExist()
    }

    @Test
    fun the_pc_numbers_appear_when_it_sends_them() {
        numbers(Numbers(9_000, 5, 2_000, 3))
        for (label in listOf("Retraso", "Pérdidas", "Variación", "Desfase del reloj")) compose.onNodeWithText(label).assertExists()
    }

    private fun numbers(n: Numbers) = compose.setContent {
        CompositionLocalProvider(LocalReducedMotion provides true) {
            PcphonicTheme { MainScreen(viewOf(inputs()).copy(numbers = n), { 0f }, null, MainCallbacks()) }
        }
    }

    @Test fun row13_pocket_muted() = rows("row13_pocket_muted", viewOf(inputs(pc = pc(Position.Pocket, muted = true))))

    @Test fun row13_local_mute() = rows("row13_local_mute", viewOf(inputs(localMuted = true)))

    @Test fun row14_busy() = rows("row14_busy", viewOf(inputs(session = Session.Off, engine = EngineState.BUSY)))

    @Test
    fun tap_while_waiting_does_nothing() {
        val taps = mutableListOf<MicTap>()
        compose.setContent {
            PcphonicTheme {
                MainScreen(viewOf(inputs(engine = EngineState.SEARCHING)), { 0f }, null, MainCallbacks(onMic = { taps += it }))
            }
        }
        compose.onNodeWithTag(ComponentTags.MIC_BUTTON).performClick()
        assertEquals(emptyList<MicTap>(), taps)
    }

    @Test
    fun voice_level_redraws_only_the_mic() {
        var level by mutableFloatStateOf(0f)
        compose.setContent {
            CompositionLocalProvider(LocalReducedMotion provides false) {
                PcphonicTheme { MainScreen(viewOf(inputs()), { level }, null, MainCallbacks()) }
            }
        }
        compose.waitForIdle()
        val before = MainScreenProbe.compositions
        val scales = mutableSetOf<Float>()
        for (step in 1..5) {
            level = step / 5f
            compose.waitForIdle()
            scales += compose.onNodeWithTag(ComponentTags.MIC_BUTTON).fetchSemanticsNode().config[MicScale]
        }
        // The button follows the voice, the rest of the screen is not composed again (15 times a second).
        assertEquals("distinct mic scales", 5, scales.size)
        assertEquals("main screen compositions while only the level changed", before, MainScreenProbe.compositions)
    }

    @Test
    fun mic_tap_is_start_mute_or_unmute() {
        assertEquals(MicTap.Start, micTap(MicLook.Idle))
        assertEquals(MicTap.Mute, micTap(MicLook.Live))
        assertEquals(MicTap.Unmute, micTap(MicLook.Muted))
        assertEquals(MicTap.None, micTap(MicLook.Waiting))
        assertEquals(MicTap.None, micTap(MicLook.Restarting))
    }

    @Test
    fun voice_level_follows_loudness_not_amplitude() {
        assertEquals(0f, perceivedLevel(0f))
        assertEquals(1f, perceivedLevel(1f))
        // A peak at a tenth of full scale (-20 dB) is clearly visible, not a tenth of the glow.
        assertTrue(perceivedLevel(0.1f) > 0.5f)
        assertTrue(perceivedLevel(0.01f) < perceivedLevel(0.1f))
        assertEquals(0f, perceivedLevel(-1f))
        assertEquals(1f, perceivedLevel(3f))
    }
}
