package app.pcphonic

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.util.Log
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.NetworkInterface
import java.net.SocketException
import uniffi.pcphonic_mobile.InterfaceKind
import uniffi.pcphonic_mobile.NetInterface

/**
 * The phone's network interfaces, for the engine (spec §5.3, §6, §7.4): to find the computer on
 * them, to tell "same network" from "different networks", and to notice the USB cable.
 *
 * Changes come from the default-network callback (wifi joined or left) and from [poll] (USB
 * tethering does not change the app's default network, so the service polls every 2 s).
 * Names and addresses are passed to the engine only; never logged.
 */
class NetWatcher(ctx: Context, private val onChange: (List<NetInterface>) -> Boolean) {

    private val connectivity = ctx.getSystemService(ConnectivityManager::class.java)
    private var last: List<NetInterface>? = null

    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = poll()
        override fun onLost(network: Network) = poll()
        override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) = poll()
    }
    private var registered = false

    fun start() {
        if (registered) return
        try {
            connectivity.registerDefaultNetworkCallback(callback)
            registered = true
        } catch (e: RuntimeException) {
            // Too many callbacks for this app, or no permission: polling still covers it.
            Log.w(TAG, "network callback unavailable: ${e.javaClass.simpleName}")
        }
    }

    fun stop() {
        if (!registered) return
        registered = false
        try {
            connectivity.unregisterNetworkCallback(callback)
        } catch (e: IllegalArgumentException) {
            // Already gone.
        }
    }

    /** The engine was just started with [interfaces]: only later changes need reporting. */
    @Synchronized
    fun seed(interfaces: List<NetInterface>) {
        last = interfaces
    }

    /**
     * Lists the interfaces and reports them if they changed since the last delivered report.
     * [onChange] returns false when it could not deliver them (engine still starting): kept for the
     * next poll then, so no change is lost.
     */
    @Synchronized
    fun poll() {
        val now = interfaces()
        if (now == last) return
        if (onChange(now)) last = now
    }

    companion object {
        private const val TAG = "pcphonic"

        /** The phone's up, non-loopback interfaces with their usable addresses. */
        fun interfaces(): List<NetInterface> {
            val all = try {
                NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
            } catch (e: SocketException) {
                return emptyList()
            }
            val out = ArrayList<NetInterface>()
            for (nif in all) {
                val up = try {
                    nif.isUp && !nif.isLoopback
                } catch (e: SocketException) {
                    false
                }
                if (!up) continue
                val name = nif.name ?: continue
                for (ia in nif.interfaceAddresses) {
                    val addr = ia.address ?: continue
                    // Link-local IPv6 needs a scope the engine does not use; everything else is fine.
                    if (addr is Inet6Address && (addr.isLinkLocalAddress || addr.isLoopbackAddress)) continue
                    if (addr !is Inet4Address && addr !is Inet6Address) continue
                    val text = addr.hostAddress?.substringBefore('%') ?: continue
                    out += NetInterface(
                        name = name,
                        address = text,
                        prefixLen = ia.networkPrefixLength.toInt().coerceIn(0, 128).toUByte(),
                        kind = kindOf(name, addr is Inet4Address),
                    )
                }
            }
            return out.sortedWith(compareBy({ it.name }, { it.address }))
        }

        /** `wlan*` is wifi; `rndis*`, `ncm*`, `usb*` with IPv4 is USB tethering (spec §6). */
        fun kindOf(name: String, ipv4: Boolean): InterfaceKind = when {
            name.startsWith("wlan") -> InterfaceKind.WIFI
            ipv4 && (name.startsWith("rndis") || name.startsWith("ncm") || name.startsWith("usb")) ->
                InterfaceKind.TETHER
            else -> InterfaceKind.OTHER
        }
    }
}
