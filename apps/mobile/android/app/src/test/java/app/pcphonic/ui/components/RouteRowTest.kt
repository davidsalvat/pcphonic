package app.pcphonic.ui.components

import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import app.pcphonic.R
import app.pcphonic.ui.PcphonicTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config

@RunWith(AndroidJUnit4::class)
@Config(sdk = [36])
class RouteRowTest {

    @get:Rule
    val compose = createComposeRule()

    private fun string(id: Int): String = ApplicationProvider.getApplicationContext<android.content.Context>().getString(id)

    @Test
    fun route_row_has_no_text_nodes() {
        compose.setContent { PcphonicTheme { RouteRow(route = Route.Wifi, bars = 3, onRoute = {}, onSettings = {}) } }
        compose.onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsProperties.Text), useUnmergedTree = true)
            .assertCountEquals(0)
    }

    @Test
    fun route_and_settings_are_labelled_and_tappable() {
        var routes = 0
        var settings = 0
        compose.setContent {
            PcphonicTheme { RouteRow(route = Route.Cable, bars = 1, onRoute = { routes++ }, onSettings = { settings++ }) }
        }
        compose.onNodeWithContentDescription(string(R.string.route_menu)).performClick()
        compose.onNodeWithContentDescription(string(R.string.settings)).performClick()
        assertEquals(1, routes)
        assertEquals(1, settings)
    }

    @Test
    fun no_route_shows_settings_only() {
        compose.setContent { PcphonicTheme { RouteRow(route = null, bars = 0, onRoute = {}, onSettings = {}) } }
        compose.onAllNodesWithContentDescription(string(R.string.route_menu)).assertCountEquals(0)
        compose.onAllNodesWithContentDescription(string(R.string.settings)).assertCountEquals(1)
    }

    @Test
    fun bar_colours_follow_the_desktop() {
        assertEquals(listOf(BarTone.Off, BarTone.Off, BarTone.Off, BarTone.Off), barTones(0))
        assertEquals(listOf(BarTone.Bad, BarTone.Off, BarTone.Off, BarTone.Off), barTones(1))
        assertEquals(listOf(BarTone.Warn, BarTone.Warn, BarTone.Off, BarTone.Off), barTones(2))
        assertEquals(listOf(BarTone.Ok, BarTone.Ok, BarTone.Ok, BarTone.Off), barTones(3))
        assertEquals(List(4) { BarTone.Ok }, barTones(9))
    }
}
