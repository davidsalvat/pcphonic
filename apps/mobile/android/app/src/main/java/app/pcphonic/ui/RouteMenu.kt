package app.pcphonic.ui

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import app.pcphonic.R
import app.pcphonic.ui.components.FoldedMenu
import app.pcphonic.ui.components.MenuChoice
import app.pcphonic.ui.components.Route

/**
 * What the route menu lists (spec §6.5): the computer's name, the [active] route, and the cable
 * when it is offered even if it is not up (today's `offerCable` cases).
 */
data class RouteMenuModel(val computerName: String?, val active: Route, val cableOffered: Boolean)

/** Pure: the routes the menu lists, the active one first. */
fun routesOf(model: RouteMenuModel): List<Route> = buildList {
    add(model.active)
    if (model.active != Route.Cable && model.cableOffered) add(Route.Cable)
}

/**
 * The folded menu opened from the route row: the computer's name in `text-2`, the routes with the
 * active one dotted, a hairline and "Desconectar". [onRoute] gets the tapped route.
 */
@Composable
fun RouteMenu(model: RouteMenuModel, onDismiss: () -> Unit, onRoute: (Route) -> Unit, onDisconnect: () -> Unit) {
    val choices = routesOf(model).map { route ->
        MenuChoice(
            label = stringResource(if (route == Route.Wifi) R.string.route_wifi else R.string.route_cable),
            icon = if (route == Route.Wifi) R.drawable.ic_wifi else R.drawable.ic_cable,
            active = route == model.active,
        ) { onRoute(route) }
    }
    FoldedMenu(
        expanded = true,
        onDismiss = onDismiss,
        header = model.computerName,
        choices = choices,
        footer = MenuChoice(stringResource(R.string.disconnect), onClick = onDisconnect),
    )
}
