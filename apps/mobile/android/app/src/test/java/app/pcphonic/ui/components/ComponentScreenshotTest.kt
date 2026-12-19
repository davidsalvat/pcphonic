package app.pcphonic.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onRoot
import androidx.test.ext.junit.runners.AndroidJUnit4
import app.pcphonic.R
import app.pcphonic.ui.PcphonicTheme
import app.pcphonic.ui.Tokens
import com.github.takahirom.roborazzi.captureRoboImage
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * Reference screenshots of every component state, in Spanish on a 360 × 760 dp phone. Recorded
 * with `:app:recordRoborazziDebug` into `src/test/screenshots`; `:app:verifyRoborazziDebug`
 * compares. Reduced motion is on so animated states are captured at rest.
 */
@RunWith(AndroidJUnit4::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], qualifiers = "es-w360dp-h760dp-xhdpi")
class ComponentScreenshotTest {

    @get:Rule
    val compose = createComposeRule()

    private fun shot(name: String, fullScreen: Boolean = false, content: @Composable () -> Unit) {
        compose.setContent {
            CompositionLocalProvider(LocalReducedMotion provides true) {
                PcphonicTheme {
                    val frame = if (fullScreen) Modifier.fillMaxSize() else Modifier.fillMaxWidth()
                    Box(frame.background(Tokens.Bg).grain().padding(if (fullScreen) Tokens.Space * 0 else Tokens.ScreenMargin)) {
                        content()
                    }
                }
            }
        }
        compose.onRoot().captureRoboImage("src/test/screenshots/$name.png")
    }

    // Mic button

    @Test fun mic_live_quiet() = shot("mic_live_quiet") { MicButton(MicLook.Live, level = 0f, onTap = {}) }

    @Test fun mic_live_loud() = shot("mic_live_loud") {
        CompositionLocalProvider(LocalReducedMotion provides false) { MicButton(MicLook.Live, level = 1f, onTap = {}) }
    }

    @Test fun mic_muted() = shot("mic_muted") { MicButton(MicLook.Muted, level = 0f, onTap = {}) }

    @Test fun mic_idle() = shot("mic_idle") { MicButton(MicLook.Idle, level = 0f, onTap = {}) }

    @Test fun mic_waiting() = shot("mic_waiting") { MicButton(MicLook.Waiting, level = 0f, onTap = {}) }

    // Route row

    @Test fun route_wifi_good() = shot("route_wifi_good") { RouteRow(Route.Wifi, bars = 3, onRoute = {}, onSettings = {}) }

    @Test fun route_wifi_none() = shot("route_wifi_none") { RouteRow(Route.Wifi, bars = 0, onRoute = {}, onSettings = {}) }

    @Test fun route_cable_weak() = shot("route_cable_weak") { RouteRow(Route.Cable, bars = 2, onRoute = {}, onSettings = {}) }

    @Test fun route_settings_only() = shot("route_settings_only") { RouteRow(null, bars = 0, onRoute = {}, onSettings = {}) }

    // Title block

    @Test fun title_position() = shot("title_position") {
        TitleBlock(stringResource(R.string.position_hand), line = null, action = null)
    }

    @Test fun title_problem() = shot("title_problem") {
        TitleBlock(
            stringResource(R.string.position_hand),
            line = "Tu voz puede cortarse.",
            action = TitleAction.Main("Ver qué pasa") {},
        )
    }

    @Test fun title_back_to_auto() = shot("title_back_to_auto") {
        TitleBlock(stringResource(R.string.position_pocket), line = null, action = TitleAction.Link("Volver a automático") {})
    }

    @Test fun title_line_and_main() = shot("title_line_and_main") {
        TitleBlock(null, stringResource(R.string.connect_hint), TitleAction.Main("Escanear el código") {})
    }

    @Test fun title_main_and_link() = shot("title_main_and_link") {
        TitleBlock(
            null,
            stringResource(R.string.confirm_link_title),
            TitleAction.MainAndLink(
                TitleAction.Main(stringResource(R.string.confirm_link_button)) {},
                TitleAction.Link(stringResource(R.string.cancel)) {},
            ),
        )
    }

    // The pieces together, as the main screen will place them (Task 6 wires the real one).

    @Test fun main_screen_composition() = shot("main_screen_composition", fullScreen = true) {
        Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing).padding(Tokens.ScreenMargin)) {
            RouteRow(Route.Wifi, bars = 4, onRoute = {}, onSettings = {}, modifier = Modifier.align(Alignment.TopEnd))
            TitleBlock(
                stringResource(R.string.position_hand),
                line = null,
                action = null,
                modifier = Modifier.align(Alignment.BottomStart),
            )
            MicButton(MicLook.Live, level = 0.4f, onTap = {}, modifier = Modifier.align(Alignment.BottomEnd))
        }
    }

    // Plain page and its controls

    @Test fun plain_page() = shot("plain_page", fullScreen = true) {
        PlainPage(title = "Ajustes", onBack = {}) {
            item { SectionLabel(stringResource(R.string.settings_where)) }
            item {
                Segmented(
                    options = listOf(
                        SegmentedOption("auto", stringResource(R.string.settings_auto)),
                        SegmentedOption("me", stringResource(R.string.settings_chooseYourself)),
                    ),
                    selected = "me",
                    onSelect = {},
                    modifier = Modifier.fillMaxWidth(),
                )
            }
            item { RadioRow(stringResource(R.string.position_hand), selected = false, onClick = {}) }
            item { RadioRow(stringResource(R.string.position_table), selected = true, onClick = {}) }
            item { SwitchRow(stringResource(R.string.settings_denoise), checked = true, onCheckedChange = {}) }
            item {
                SwitchRow(
                    stringResource(R.string.settings_showNumbers),
                    checked = false,
                    onCheckedChange = {},
                    note = stringResource(R.string.settings_compareNote),
                )
            }
            item { SectionLabel("Tus ordenadores") }
            item { PageRow(onClick = {}) { RowText("Sobremesa de casa") } }
        }
    }

    @Test fun folded_menu() = shot("folded_menu") {
        Box(Modifier.fillMaxWidth().padding(Tokens.Space * 4), contentAlignment = Alignment.TopEnd) {
            FoldedMenuPanel(
                header = "Sobremesa de casa",
                choices = listOf(
                    MenuChoice(stringResource(R.string.route_wifi), R.drawable.ic_wifi, active = true) {},
                    MenuChoice(stringResource(R.string.route_cable), R.drawable.ic_cable) {},
                ),
                footer = MenuChoice("Desconectar") {},
            )
        }
    }

    @Test fun switches() = shot("switches") {
        androidx.compose.foundation.layout.Row(horizontalArrangement = androidx.compose.foundation.layout.Arrangement.spacedBy(Tokens.Space * 4)) {
            PcSwitch(checked = true, onCheckedChange = {})
            PcSwitch(checked = false, onCheckedChange = {})
        }
    }
}
