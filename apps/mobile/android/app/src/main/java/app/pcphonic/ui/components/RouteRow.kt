package app.pcphonic.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import app.pcphonic.R
import app.pcphonic.ui.Tokens

/** How the phone reaches the computer now. */
enum class Route { Wifi, Cable }

/** The number of bars the row draws. */
private const val BAR_COUNT = 4

/** The colour of one bar: lit bars take the colour of the whole reading (desktop RouteMenu). */
internal enum class BarTone(val colour: Color) {
    Off(Tokens.Line),
    Bad(Tokens.Bad),
    Warn(Tokens.Warn),
    Ok(Tokens.Ok),
}

/** The tones of the four bars for [bars] lit (clamped to 0..4). */
internal fun barTones(bars: Int): List<BarTone> {
    val lit = bars.coerceIn(0, BAR_COUNT)
    val tone = when {
        lit >= 3 -> BarTone.Ok
        lit == 2 -> BarTone.Warn
        else -> BarTone.Bad
    }
    return List(BAR_COUNT) { i -> if (i < lit) tone else BarTone.Off }
}

/**
 * Top right of the main screen: the route icon and four bars, a hairline, the settings icon.
 * No words (the accessibility labels say what each control does). [route] `null` shows the
 * settings control alone (no session).
 */
@Composable
fun RouteRow(
    route: Route?,
    bars: Int,
    onRoute: () -> Unit,
    onSettings: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val routeLabel = stringResource(R.string.route_menu)
    val settingsLabel = stringResource(R.string.settings)
    Row(modifier, verticalAlignment = Alignment.CenterVertically) {
        if (route != null) {
            Row(
                Modifier
                    .heightIn(min = Tokens.TapTarget)
                    .clickable(role = Role.Button, onClick = onRoute)
                    .semantics { contentDescription = routeLabel }
                    .padding(horizontal = Tokens.Space * 2),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(Tokens.Space * 2),
            ) {
                Icon(
                    painterResource(if (route == Route.Wifi) R.drawable.ic_wifi else R.drawable.ic_cable),
                    contentDescription = null,
                    tint = Tokens.Text2,
                    modifier = Modifier.size(Tokens.RouteIcon),
                )
                Bars(bars)
            }
            VerticalHairline(Tokens.RouteIcon)
        }
        Box(
            Modifier
                .size(Tokens.TapTarget)
                .clickable(role = Role.Button, onClick = onSettings)
                .semantics { contentDescription = settingsLabel },
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                painterResource(R.drawable.ic_settings),
                contentDescription = null,
                tint = Tokens.Text2,
                modifier = Modifier.size(Tokens.SettingsIcon),
            )
        }
    }
}

/** Four bars of 5/8/11/14 dp, the first [bars] lit. */
@Composable
private fun Bars(bars: Int) {
    Row(verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(Tokens.RouteBarGap)) {
        barTones(bars).forEachIndexed { i, tone ->
            Box(
                Modifier
                    .width(Tokens.RouteBarWidth)
                    .height(Tokens.RouteBarLow + Tokens.RouteBarStep * i)
                    .clip(RoundedCornerShape(Tokens.Hairline))
                    .background(tone.colour),
            )
        }
    }
}
