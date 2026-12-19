package app.pcphonic.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import app.pcphonic.SavedComputer
import app.pcphonic.ui.components.LocalReducedMotion
import com.github.takahirom.roborazzi.captureRoboImage
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * Ajustes (spec §9) in Spanish on a 360 × 760 dp phone. The PC-owned rows are drawn from a fake
 * [PcStateView] until the sync lands (the app passes null for now). Screenshots recorded with
 * `:app:recordRoborazziDebug`.
 */
@RunWith(AndroidJUnit4::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], qualifiers = "es-w360dp-h760dp-xhdpi")
class SettingsPageTest {

    @get:Rule
    val compose = createComposeRule()

    private val home = SavedComputer("ab".repeat(32), "id", "Sobremesa de casa", 1, emptyList(), listOf(1), 2L, false)
    private val office = SavedComputer("cd".repeat(32), "id2", "Portátil del trabajo", 1, emptyList(), listOf(1), 1L, false)

    private fun pc(position: Position = Position.Table, chosen: Boolean = true, synced: Boolean = true) =
        PcStateView(1, 0, false, position, chosen, denoise = true, bars = 4, problems = emptyList(), synced = synced)

    private class Recorder : SettingsActions {
        val forgotten = mutableListOf<SavedComputer>()
        val wishes = mutableListOf<Wish>()
        var numbers: Boolean? = null
        var developer = 0
        var another = 0
        var back = 0
        override fun forget(pc: SavedComputer) { forgotten += pc }
        override fun connectAnother() { another++ }
        override fun setShowNumbers(on: Boolean) { numbers = on }
        override fun wish(w: Wish) { wishes += w }
        override fun openDeveloper() { developer++ }
        override fun back() { back++ }
    }

    private fun show(state: SettingsState, on: SettingsActions = Recorder()) {
        compose.setContent {
            CompositionLocalProvider(LocalReducedMotion provides true) {
                PcphonicTheme { SettingsPage(state, on) }
            }
        }
    }

    private fun state(pc: PcStateView? = null, connected: Boolean = pc != null, showNumbers: Boolean = false) =
        SettingsState(listOf(home, office), pc, showNumbers, connected, "0.1.0")

    /** Not on the page: checked at the end of the list, so the rows above the foot are composed. */
    private fun gone(text: String) {
        compose.onNode(hasScrollAction()).performScrollToNode(hasTestTag(SettingsTags.FOOT))
        compose.onNodeWithText(text).assertDoesNotExist()
    }

    /** Scrolls to "Opciones para expertos" (below the fold with a synced PC) and unfolds it. */
    private fun openExperts() {
        compose.onNode(hasScrollAction()).performScrollToNode(hasText("Opciones para expertos"))
        compose.onNodeWithText("Opciones para expertos").performClick()
    }

    @Test
    fun pc_owned_rows_hidden_without_pc_state() {
        show(state(pc = null, connected = true))
        openExperts()
        gone("Dónde está el móvil".uppercase())
        gone("Quitar ruidos de fondo")
        gone("Comparar")
        compose.onNodeWithText("Mostrar números").assertIsDisplayed()
    }

    @Test
    fun pc_owned_rows_hidden_for_a_pc_without_sync() {
        show(state(pc = pc(synced = false)))
        openExperts()
        gone("Dónde está el móvil".uppercase())
        gone("Quitar ruidos de fondo")
        gone("Comparar")
    }

    @Test
    fun pc_owned_rows_shown_with_a_synced_pc_and_send_wishes() {
        val on = Recorder()
        show(state(pc = pc()), on)
        compose.onNodeWithText("Dónde está el móvil".uppercase()).assertExists()
        compose.onNodeWithText("Automático").performClick()
        compose.onNodeWithText("En la oreja").performClick()
        compose.onNodeWithText("Quitar ruidos de fondo").performClick()
        openExperts()
        compose.onNode(hasScrollAction()).performScrollToNode(hasText("Comparar"))
        assertEquals(
            listOf(Wish.Position(null), Wish.Position(Position.Ear), Wish.Denoise(false)),
            on.wishes,
        )
    }

    @Test
    fun compare_hidden_when_not_connected() {
        show(state(pc = pc(), connected = false))
        openExperts()
        gone("Comparar")
    }

    @Test
    fun forget_asks_then_removes() {
        val on = Recorder()
        show(state(), on)
        compose.onNodeWithText("Sobremesa de casa").assertExists()
        // The first computer's "Quitar".
        compose.onAllNodesWithTextFirst("Quitar").performClick()
        compose.onNodeWithText("¿Quitar este ordenador?").assertIsDisplayed()
        assertEquals(emptyList<SavedComputer>(), on.forgotten)
        compose.onNodeWithText("No").performClick()
        compose.onNodeWithText("¿Quitar este ordenador?").assertDoesNotExist()
        compose.onAllNodesWithTextFirst("Quitar").performClick()
        compose.onNodeWithText("Sí").performClick()
        assertEquals(listOf(home), on.forgotten)
    }

    @Test
    fun experts_folded_by_default() {
        val on = Recorder()
        show(state(), on)
        gone("Mostrar números")
        openExperts()
        compose.onNodeWithText("Mostrar números").performClick()
        assertEquals(true, on.numbers)
    }

    /** TalkBack hears whether "Opciones para expertos" is folded: it offers expand, then collapse. */
    @Test
    fun experts_row_tells_if_it_is_folded() {
        show(state())
        val row = hasText("Opciones para expertos")
        compose.onNode(hasScrollAction()).performScrollToNode(row)
        compose.onNode(row).assert(SemanticsMatcher.keyIsDefined(SemanticsActions.Expand))
        compose.onNode(row).assert(SemanticsMatcher.keyNotDefined(SemanticsActions.Collapse))
        compose.onNode(row).performSemanticsAction(SemanticsActions.Expand)
        compose.onNodeWithText("Mostrar números").assertExists()
        compose.onNode(row).assert(SemanticsMatcher.keyIsDefined(SemanticsActions.Collapse))
        compose.onNode(row).assert(SemanticsMatcher.keyNotDefined(SemanticsActions.Expand))
        compose.onNode(row).performSemanticsAction(SemanticsActions.Collapse)
        gone("Mostrar números")
    }

    @Test
    fun connect_another_and_back() {
        val on = Recorder()
        show(state(), on)
        compose.onNodeWithText("Conectar otro ordenador").performClick()
        compose.onNodeWithText("Volver").performClick()
        assertEquals(1, on.another)
        assertEquals(1, on.back)
    }

    @Test
    fun foot_shows_the_version() {
        show(state())
        compose.onNodeWithText("0.1.0", substring = true).assertExists()
    }

    // ---- Screenshots ----

    @Test
    fun screenshot_connected() {
        show(state(pc = pc()))
        compose.onRoot().captureRoboImage("src/test/screenshots/settings_connected.png")
    }

    @Test
    fun screenshot_not_connected() {
        show(state())
        compose.onRoot().captureRoboImage("src/test/screenshots/settings_not_connected.png")
    }

    @Test
    fun screenshot_experts_unfolded() {
        show(SettingsState(listOf(home), null, showNumbers = true, connected = false, version = "0.1.0"))
        openExperts()
        compose.waitForIdle()
        compose.onRoot().captureRoboImage("src/test/screenshots/settings_experts_unfolded.png")
    }

    @Test
    fun screenshot_experts_unfolded_connected() {
        show(SettingsState(listOf(home), pc(chosen = false), showNumbers = true, connected = true, version = "0.1.0"))
        openExperts()
        compose.waitForIdle()
        compose.onRoot().captureRoboImage("src/test/screenshots/settings_experts_unfolded_connected.png")
    }

    private fun androidx.compose.ui.test.junit4.ComposeContentTestRule.onAllNodesWithTextFirst(text: String) =
        onAllNodes(androidx.compose.ui.test.hasText(text, substring = false))[0]
}
