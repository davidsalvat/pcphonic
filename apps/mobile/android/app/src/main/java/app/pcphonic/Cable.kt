package app.pcphonic

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import app.pcphonic.ui.Fix

/**
 * The system screens a problem page's [fix] opens (spec §10), best first: brands hide or rename
 * some of them, so each list ends on the settings home, which exists on every phone. Empty for
 * [Fix.CableGuide], which the page shows itself. Nothing here asks for a permission: the battery
 * fix opens the app's own settings page, where the user chooses "Sin restricciones".
 */
fun fixIntents(fix: Fix, packageName: String): List<Intent> = when (fix) {
    Fix.OpenWifi -> listOf(Intent(Settings.Panel.ACTION_WIFI), Intent(Settings.ACTION_WIFI_SETTINGS))
    // The tethering screen has no public action constant: tried first, then the wireless settings.
    Fix.OpenTether -> listOf(Intent("android.settings.TETHER_SETTINGS"), Intent(Settings.ACTION_WIRELESS_SETTINGS))
    Fix.OpenVpn -> listOf(Intent(Settings.ACTION_VPN_SETTINGS), Intent(Settings.ACTION_WIRELESS_SETTINGS))
    Fix.OpenBattery -> listOf(
        Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", packageName, null)),
        Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS),
    )
    Fix.CableGuide -> return emptyList()
} + Intent(Settings.ACTION_SETTINGS)

/** Opens the first screen of [fixIntents] that this phone has. */
fun openFix(ctx: Context, fix: Fix) {
    for (intent in fixIntents(fix, ctx.packageName)) {
        try {
            // A new task only from outside an activity (an activity keeps Back to the app).
            if (ctx !is Activity) intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            ctx.startActivity(intent)
            return
        } catch (e: ActivityNotFoundException) {
            // Next one.
        } catch (e: SecurityException) {
            // Some brands protect the tethering screen: next one.
        }
    }
}

/** Opens the screen where the user turns on "USB tethering" (spec §6.5). */
fun openTetherSettings(ctx: Context) = openFix(ctx, Fix.OpenTether)
