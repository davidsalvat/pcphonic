package app.pcphonic.ui

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import app.pcphonic.R
import app.pcphonic.ui.components.MainButton
import app.pcphonic.ui.components.PlainPage
import app.pcphonic.ui.components.TextLink

/** What a problem page's button or link does (spec §10). */
enum class Fix {
    /** "Abrir wifi": the system's wifi panel. */
    OpenWifi,

    /** "Conectar con cable": shows the cable guidance on the page (spec §6.5); opens nothing. */
    CableGuide,

    /** "Abrir ajustes" under the cable guidance: the USB tethering settings. */
    OpenTether,

    /** "Abrir ajustes": the VPN settings. */
    OpenVpn,

    /** "Abrir ajustes": the app's own settings, where its battery use is unrestricted. */
    OpenBattery,
}

/**
 * One problem page: the sentence ([title]), one or two lines of explanation ([help]), the line
 * drawing and the fix: [main] as the orange button (none where how you hold the phone is the fix)
 * and at most one [link]. [mainLabel] is the problem's own wording of [main] in the catalog
 * (`diagnostics.<id>.fix`), where it has one.
 */
data class ProblemContent(
    @StringRes val title: Int,
    @StringRes val help: Int,
    @DrawableRes val drawing: Int,
    val main: Fix?,
    val link: Fix? = null,
    @StringRes val mainLabel: Int? = null,
)

/** The page of problem [id], or null when its fix is not on the phone (it has no page). */
fun problemContentOf(id: Int): ProblemContent? = when (id) {
    ProblemIds.PHONE_NO_WIFI -> ProblemContent(
        R.string.diagnostics_phone_no_wifi_message, R.string.diagnostics_phone_no_wifi_help,
        R.drawable.problem_no_wifi, Fix.OpenWifi,
    )
    ProblemIds.DIFFERENT_NETWORKS -> ProblemContent(
        R.string.diagnostics_different_networks_message, R.string.diagnostics_different_networks_help,
        R.drawable.problem_networks, Fix.CableGuide, Fix.OpenWifi, R.string.diagnostics_different_networks_fix,
    )
    ProblemIds.ROUTER_ISOLATION -> ProblemContent(
        R.string.diagnostics_router_isolation_message, R.string.diagnostics_router_isolation_help,
        R.drawable.problem_router, Fix.CableGuide, Fix.OpenWifi, R.string.diagnostics_router_isolation_fix,
    )
    ProblemIds.UNSTABLE_WIFI -> ProblemContent(
        R.string.diagnostics_unstable_wifi_message, R.string.diagnostics_unstable_wifi_help,
        R.drawable.problem_unstable_wifi, Fix.CableGuide, Fix.OpenWifi, R.string.diagnostics_unstable_wifi_fix,
    )
    ProblemIds.CHARGE_ONLY_CABLE -> ProblemContent(
        R.string.diagnostics_charge_only_cable_line, R.string.diagnostics_charge_only_cable_help,
        // The fix is another cable: nothing to open.
        R.drawable.problem_cable, main = null,
    )
    ProblemIds.VPN_ACTIVE -> ProblemContent(
        R.string.diagnostics_vpn_active_message, R.string.diagnostics_vpn_active_help,
        R.drawable.problem_vpn, Fix.OpenVpn,
    )
    ProblemIds.BATTERY_KILLED -> ProblemContent(
        R.string.diagnostics_battery_killed_line, R.string.diagnostics_battery_killed_help,
        R.drawable.problem_battery, Fix.OpenBattery,
    )
    ProblemIds.VOICE_QUIET -> ProblemContent(
        R.string.diagnostics_voice_quiet_line, R.string.diagnostics_voice_quiet_help,
        R.drawable.problem_voice_quiet, main = null,
    )
    ProblemIds.VOICE_CLIPPING -> ProblemContent(
        R.string.diagnostics_voice_clipping_line, R.string.diagnostics_voice_clipping_help,
        R.drawable.problem_voice_clipping, main = null,
    )
    else -> null
}.takeIf { id in ProblemIds.PHONE_FIXABLE }

/** Where "Ver qué pasa" goes for problem [id]: its page, or nowhere for the PC's problems. */
fun problemPageOf(id: Int): Page? = if (problemContentOf(id) != null) Page.Problem(id) else null

/** The words on a [fix]'s button or link. */
@StringRes
fun fixLabel(fix: Fix): Int = when (fix) {
    Fix.OpenWifi -> R.string.diagnostics_phone_no_wifi_fix
    Fix.CableGuide -> R.string.diagnostics_different_networks_fix
    Fix.OpenTether -> R.string.cable_open_settings
    Fix.OpenVpn -> R.string.diagnostics_vpn_active_fix
    Fix.OpenBattery -> R.string.diagnostics_battery_killed_fix
}

/**
 * "Ver qué pasa" for problem [id] (spec §10): a plain page with the sentence large, the
 * explanation in `text-2`, the drawing, then the fix. "Conectar con cable" turns, in place, into
 * the cable guidance and its "Abrir ajustes". [onFix] gets every fix that leaves the app.
 */
@Composable
fun ProblemPage(id: Int, onFix: (Fix) -> Unit, onBack: () -> Unit) {
    val content = problemContentOf(id)
    if (content == null) {
        // Not reachable (no page for it): the way back is all there is.
        PlainPage(stringResource(R.string.look_at_pc), onBack, titleStyle = PcType.Problem) {}
        return
    }
    var guide by rememberSaveable(id) { mutableStateOf(false) }
    val main = if (guide && content.main == Fix.CableGuide) Fix.OpenTether else content.main
    PlainPage(stringResource(content.title), onBack, titleStyle = PcType.Problem) {
        item(key = "help") {
            Text(stringResource(content.help), style = PcType.Body, color = Tokens.Text2)
        }
        item(key = "drawing") {
            Image(
                painterResource(content.drawing),
                contentDescription = null,
                contentScale = ContentScale.FillWidth,
                alignment = Alignment.Center,
                modifier = Modifier.fillMaxWidth().padding(vertical = Tokens.Space * 10),
            )
        }
        item(key = "fix") {
            Column(verticalArrangement = Arrangement.spacedBy(Tokens.Space * 4)) {
                if (main == Fix.OpenTether) {
                    Text(stringResource(R.string.cable_hint), style = PcType.Body, color = Tokens.Text)
                }
                if (main != null) {
                    val label = if (main == content.main) content.mainLabel ?: fixLabel(main) else fixLabel(main)
                    MainButton(stringResource(label), onClick = {
                        if (main == Fix.CableGuide) guide = true else onFix(main)
                    })
                }
                content.link?.let { link -> TextLink(stringResource(fixLabel(link)), onClick = { onFix(link) }) }
            }
        }
    }
}
