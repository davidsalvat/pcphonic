package app.pcphonic.ui

import android.content.Context
import android.content.Intent
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import app.pcphonic.R
import app.pcphonic.fixIntents
import app.pcphonic.openFix
import app.pcphonic.ui.components.ComponentTags
import app.pcphonic.ui.components.LocalReducedMotion
import com.github.takahirom.roborazzi.captureRoboImage
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * "Ver qué pasa" (spec §10) in Spanish on a 360 × 760 dp phone: one page per problem whose fix is
 * on the phone, none for the PC's. Screenshots recorded with `:app:recordRoborazziDebug`.
 */
@RunWith(AndroidJUnit4::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], qualifiers = "es-w360dp-h760dp-xhdpi")
class ProblemPageTest {

    @get:Rule
    val compose = createComposeRule()

    private val ctx: Context = ApplicationProvider.getApplicationContext()

    private val fixes = mutableListOf<Fix>()
    private var backs = 0

    private fun show(id: Int) {
        compose.setContent {
            CompositionLocalProvider(LocalReducedMotion provides true) {
                PcphonicTheme { ProblemPage(id, onFix = { fixes += it }, onBack = { backs++ }) }
            }
        }
    }

    @Test
    fun problem_page_per_phone_fixable_id() {
        var shown by mutableIntStateOf(ProblemIds.PHONE_FIXABLE.first())
        compose.setContent {
            CompositionLocalProvider(LocalReducedMotion provides true) {
                // A fresh page per id, as navigation gives.
                key(shown) { PcphonicTheme { ProblemPage(shown, onFix = {}, onBack = {}) } }
            }
        }
        for (id in ProblemIds.PHONE_FIXABLE.sorted()) {
            shown = id
            compose.waitForIdle()
            val content = assertNotNull_(problemContentOf(id), id)
            compose.onNodeWithText(ctx.getString(content.title)).assertIsDisplayed()
            compose.onNodeWithText(ctx.getString(content.help)).assertIsDisplayed()
            // One or two lines of explanation (spec §10), at 360 dp and the normal font size.
            val layouts = mutableListOf<TextLayoutResult>()
            compose.onNodeWithText(ctx.getString(content.help)).fetchSemanticsNode()
                .config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts)
            assertTrue("problem $id: help takes ${layouts.single().lineCount} lines", layouts.single().lineCount <= 2)
            val main = content.main
            if (main == null) {
                // The voice problems: how you hold the phone is the fix, no button.
                compose.onNodeWithTag(ComponentTags.TITLE_MAIN).assertDoesNotExist()
            } else {
                compose.onNodeWithText(ctx.getString(content.mainLabel ?: fixLabel(main))).assertIsDisplayed()
            }
            content.link?.let { compose.onNodeWithText(ctx.getString(fixLabel(it))).assertIsDisplayed() }
            compose.onNodeWithText(ctx.getString(R.string.settings_back)).assertIsDisplayed()
            compose.onRoot().captureRoboImage("src/test/screenshots/problem_${"%02d".format(id)}.png")
        }
    }

    private fun assertNotNull_(c: ProblemContent?, id: Int): ProblemContent {
        assertNotNull("no page for problem $id", c)
        return c!!
    }

    @Test
    fun pc_fixable_problem_has_no_page() {
        for (id in 1..16) {
            if (id in ProblemIds.PHONE_FIXABLE) {
                assertEquals(Page.Problem(id), problemPageOf(id))
            } else {
                assertNull("problem $id has a page", problemPageOf(id))
                assertNull(problemContentOf(id))
            }
        }
        // Nor does a saved page come back as one (an older build, or a tampered state).
        assertEquals(Page.Main, PageSaver.restore("problem:${ProblemIds.FIREWALL_BLOCKING}"))
        assertEquals(Page.Problem(ProblemIds.VPN_ACTIVE), PageSaver.restore("problem:${ProblemIds.VPN_ACTIVE}"))
        // And the main screen offers no "Ver qué pasa" for them.
        val v = viewOf(
            Inputs(
                notice = null, pairing = null, session = Session.On,
                engine = uniffi.pcphonic_mobile.EngineState.STREAMING, diagnostic = null,
                computer = app.pcphonic.SavedComputer("ab".repeat(32), "id", "PC", 1, emptyList(), listOf(1), 1L, false),
                pc = PcStateView(1, 0, false, Position.Hand, false, true, 4, listOf(ProblemIds.FIREWALL_BLOCKING), true),
                pendingMute = null, firstSessionDone = true, nowMs = 0, showNumbers = false,
            ),
        )
        assertNull(v.problem)
        assertEquals(R.string.look_at_pc, v.line)
    }

    @Test
    fun no_wifi_opens_the_wifi() {
        show(ProblemIds.PHONE_NO_WIFI)
        compose.onNodeWithText("Abrir wifi").performClick()
        assertEquals(listOf(Fix.OpenWifi), fixes)
    }

    @Test
    fun wifi_problems_show_the_cable_guidance_then_open_the_tethering() {
        for (id in listOf(ProblemIds.DIFFERENT_NETWORKS, ProblemIds.ROUTER_ISOLATION, ProblemIds.UNSTABLE_WIFI)) {
            assertEquals(Fix.CableGuide, problemContentOf(id)?.main)
            assertEquals(Fix.OpenWifi, problemContentOf(id)?.link)
        }
        show(ProblemIds.UNSTABLE_WIFI)
        compose.onNodeWithText(ctx.getString(R.string.cable_hint)).assertDoesNotExist()
        compose.onNodeWithText("Conectar con cable").performClick()
        // The guidance is shown in place; nothing leaves the app yet.
        assertEquals(emptyList<Fix>(), fixes)
        compose.onNodeWithText(ctx.getString(R.string.cable_hint)).assertIsDisplayed()
        compose.onNodeWithText("Abrir ajustes").performClick()
        compose.onNodeWithText("Abrir wifi").performClick()
        assertEquals(listOf(Fix.OpenTether, Fix.OpenWifi), fixes)
    }

    @Test
    fun charge_only_cable_has_no_button() {
        // The fix is another cable: no tethering guidance, nothing to open.
        show(ProblemIds.CHARGE_ONLY_CABLE)
        compose.onNodeWithText(ctx.getString(R.string.cable_hint)).assertDoesNotExist()
        compose.onNodeWithTag(ComponentTags.TITLE_MAIN).assertDoesNotExist()
        compose.onNodeWithTag(ComponentTags.TITLE_LINK).assertDoesNotExist()
    }

    @Test
    fun fixes_open_in_the_apps_task_from_an_activity() {
        val activity = Robolectric.buildActivity(ComponentActivity::class.java).setup().get()
        openFix(activity, Fix.OpenVpn)
        val fromActivity = shadowOf(activity).nextStartedActivity
        assertEquals(Settings.ACTION_VPN_SETTINGS, fromActivity.action)
        assertEquals(0, fromActivity.flags and Intent.FLAG_ACTIVITY_NEW_TASK)
        // From elsewhere (no activity) a new task is required.
        openFix(ctx, Fix.OpenVpn)
        val fromApp = shadowOf(ctx as android.app.Application).nextStartedActivity
        assertEquals(Intent.FLAG_ACTIVITY_NEW_TASK, fromApp.flags and Intent.FLAG_ACTIVITY_NEW_TASK)
    }

    @Test
    fun vpn_opens_its_settings() {
        show(ProblemIds.VPN_ACTIVE)
        compose.onNodeWithText("Abrir ajustes").performClick()
        assertEquals(listOf(Fix.OpenVpn), fixes)
    }

    @Test
    fun battery_opens_the_apps_settings() {
        show(ProblemIds.BATTERY_KILLED)
        compose.onNodeWithText("Abrir ajustes").performClick()
        assertEquals(listOf(Fix.OpenBattery), fixes)
    }

    @Test
    fun back_goes_back() {
        show(ProblemIds.VOICE_QUIET)
        compose.onNodeWithText("Volver").performClick()
        assertEquals(1, backs)
    }

    @Test
    fun each_fix_opens_the_right_screen() {
        val pkg = ctx.packageName
        assertEquals(Settings.Panel.ACTION_WIFI, fixIntents(Fix.OpenWifi, pkg).first().action)
        assertEquals(Settings.ACTION_WIFI_SETTINGS, fixIntents(Fix.OpenWifi, pkg)[1].action)
        assertEquals("android.settings.TETHER_SETTINGS", fixIntents(Fix.OpenTether, pkg).first().action)
        assertEquals(Settings.ACTION_VPN_SETTINGS, fixIntents(Fix.OpenVpn, pkg).first().action)
        val battery = fixIntents(Fix.OpenBattery, pkg)
        assertEquals(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, battery.first().action)
        assertEquals("package:$pkg", battery.first().dataString)
        assertEquals(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS, battery[1].action)
        // Every list ends on the settings home, which exists on every brand.
        for (f in Fix.entries.filter { it != Fix.CableGuide }) {
            assertEquals(Settings.ACTION_SETTINGS, fixIntents(f, pkg).last().action)
        }
        // The cable guidance is shown on the page itself: no screen to open.
        assertEquals(emptyList<Any>(), fixIntents(Fix.CableGuide, pkg))
    }
}
