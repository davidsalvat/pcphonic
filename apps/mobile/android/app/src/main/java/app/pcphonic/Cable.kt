package app.pcphonic

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.provider.Settings

/**
 * Opens the screen where the user turns on "USB tethering" (spec §6). The tethering screen has no
 * public action constant, so this tries it first and falls back to the wireless settings, then to
 * the settings home: one of them exists on every brand.
 */
fun openTetherSettings(ctx: Context) {
    val actions = listOf(
        "android.settings.TETHER_SETTINGS",
        Settings.ACTION_WIRELESS_SETTINGS,
        Settings.ACTION_SETTINGS,
    )
    for (action in actions) {
        try {
            ctx.startActivity(Intent(action).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            return
        } catch (e: ActivityNotFoundException) {
            // Next one.
        } catch (e: SecurityException) {
            // Some brands protect the tethering screen: next one.
        }
    }
}
