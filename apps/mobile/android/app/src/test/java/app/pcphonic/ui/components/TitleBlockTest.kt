package app.pcphonic.ui.components

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import app.pcphonic.ui.PcphonicTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config

@RunWith(AndroidJUnit4::class)
@Config(sdk = [36])
class TitleBlockTest {

    @get:Rule
    val compose = createComposeRule()

    private val main = TitleAction.Main("Seguir") {}
    private val link = TitleAction.Link("Cancelar") {}

    @Test
    fun title_block_never_shows_two_actions() {
        var action by mutableStateOf<TitleAction?>(null)
        compose.setContent { PcphonicTheme { TitleBlock(title = "En la mano", line = "Una línea", action = action) } }

        for (a in listOf(null, main, link, TitleAction.MainAndLink(main, link))) {
            action = a
            compose.waitForIdle()
            val mains = compose.onAllNodesWithTag(ComponentTags.TITLE_MAIN).fetchSemanticsNodes().size
            val links = compose.onAllNodesWithTag(ComponentTags.TITLE_LINK).fetchSemanticsNodes().size
            assertTrue("at most one main action for $a, got $mains", mains <= 1)
            assertTrue("at most one link for $a, got $links", links <= 1)
            assertEquals("one action, or a main with its cancel link, for $a", expectedActions(a), mains + links)
        }
    }

    private fun expectedActions(a: TitleAction?): Int = when (a) {
        null -> 0
        is TitleAction.Main, is TitleAction.Link -> 1
        is TitleAction.MainAndLink -> 2
    }

    @Test
    fun title_block_is_a_polite_live_region() {
        val main = TitleAction.Main("Ver qué pasa") {}
        compose.setContent { PcphonicTheme { TitleBlock(title = "En la mano", line = "Tu voz puede cortarse.", action = main) } }
        val live = SemanticsMatcher.expectValue(SemanticsProperties.LiveRegion, LiveRegionMode.Polite)
        compose.onAllNodes(live).assertCountEquals(1)
        // The live region node itself carries the title and the line (merged), so the change
        // event TalkBack gets is for a node that says them; the action stays its own node.
        val texts = compose.onNode(live).fetchSemanticsNode().config.getOrElse(SemanticsProperties.Text) { emptyList() }
            .map { it.text }
        assertEquals(listOf("En la mano", "Tu voz puede cortarse."), texts)
        compose.onNodeWithText("Ver qué pasa").assertExists()
    }

    @Test
    fun title_block_actions_call_back() {
        var mains = 0
        var links = 0
        val both = TitleAction.MainAndLink(TitleAction.Main("Conectar") { mains++ }, TitleAction.Link("Cancelar") { links++ })
        compose.setContent { PcphonicTheme { TitleBlock(title = null, line = "¿Conectar?", action = both) } }
        compose.onNodeWithText("Conectar").performClick()
        compose.onNodeWithText("Cancelar").performClick()
        assertEquals(1, mains)
        assertEquals(1, links)
    }
}
