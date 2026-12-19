package app.pcphonic

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import android.util.Log
import androidx.annotation.RequiresApi
import java.net.Inet6Address
import java.net.InetAddress
import java.util.ArrayDeque
import java.util.concurrent.Executors

/**
 * Looks for the paired computer on the local network with mDNS (spec §5.2): the computer
 * advertises `_pcphonic._udp` with instance `pcphonic-<pc_id>` and TXT `id=<pc_id>`. Only an
 * instance whose `id` equals [pcId] is passed on, as `ip:port` / `[ip]:port` text, to [onFound]
 * (the engine's `add_candidates`); the QUIC handshake then checks it really is that computer.
 *
 * Browsing runs only while the engine searches ([start] / [stop]): it costs battery and traffic.
 * Nothing found here is logged.
 */
class PcBrowser(ctx: Context, private val pcId: String, private val onFound: (List<String>) -> Unit) {

    private val nsd = ctx.getSystemService(NsdManager::class.java)
    private val lock = Any()
    private var listener: NsdManager.DiscoveryListener? = null

    /** API 29–33 resolve one service at a time: the rest wait here. */
    private val pending = ArrayDeque<NsdServiceInfo>()
    private var resolving = false

    /**
     * API 34+: the callback of the instance being resolved (only one name passes the filter, so at
     * most one), unregistered once it reported or on [stop]. A re-found instance meanwhile is
     * ignored, so the engine is not told the same thing again and again.
     */
    private val infoCallbacks = ArrayList<NsdManager.ServiceInfoCallback>()
    private val executor by lazy { Executors.newSingleThreadExecutor { r -> Thread(r, "pcphonic-mdns") } }

    val running: Boolean
        get() = synchronized(lock) { listener != null }

    fun start() = synchronized(lock) { startLocked() }

    private fun startLocked() {
        if (listener != null) return
        val l = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(serviceType: String) = Unit
            override fun onDiscoveryStopped(serviceType: String) = Unit
            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {
                Log.w(TAG, "mDNS browse failed: $errorCode")
                synchronized(lock) { if (listener === this) listener = null }
            }
            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) = Unit
            override fun onServiceLost(service: NsdServiceInfo) = Unit
            override fun onServiceFound(service: NsdServiceInfo) {
                // Cheap filter by instance name first; the TXT `id` is checked after resolving.
                if (service.serviceName != "$INSTANCE_PREFIX$pcId") return
                resolve(service)
            }
        }
        listener = l
        try {
            nsd.discoverServices(SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, l)
        } catch (e: RuntimeException) {
            Log.w(TAG, "mDNS browse unavailable: ${e.javaClass.simpleName}")
            listener = null
        }
    }

    fun stop() = synchronized(lock) { stopLocked() }

    private fun stopLocked() {
        val l = listener ?: return
        listener = null
        try {
            nsd.stopServiceDiscovery(l)
        } catch (e: RuntimeException) {
            // Already stopped.
        }
        pending.clear()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            for (cb in infoCallbacks) unregister(cb)
        }
        infoCallbacks.clear()
    }

    private fun resolve(service: NsdServiceInfo) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            resolveWithCallback(service)
        } else {
            synchronized(lock) {
                if (listener == null) return
                // Already queued or being resolved: the same (only) instance.
                if (resolving || pending.isNotEmpty()) return
                pending.add(service)
                if (!resolving) resolveNextLegacy()
            }
        }
    }

    @RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
    private fun resolveWithCallback(service: NsdServiceInfo) {
        val cb = object : NsdManager.ServiceInfoCallback {
            override fun onServiceInfoCallbackRegistrationFailed(errorCode: Int) {
                synchronized(lock) { infoCallbacks.remove(this) }
            }
            override fun onServiceUpdated(info: NsdServiceInfo) {
                if (report(info, info.hostAddresses)) {
                    synchronized(lock) { infoCallbacks.remove(this) }
                    unregister(this)
                }
            }
            override fun onServiceLost() = Unit
            override fun onServiceInfoCallbackUnregistered() = Unit
        }
        synchronized(lock) {
            if (listener == null) return
            if (infoCallbacks.isNotEmpty()) return
            infoCallbacks.add(cb)
        }
        try {
            nsd.registerServiceInfoCallback(service, executor, cb)
        } catch (e: RuntimeException) {
            synchronized(lock) { infoCallbacks.remove(cb) }
        }
    }

    @RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
    private fun unregister(cb: NsdManager.ServiceInfoCallback) {
        try {
            nsd.unregisterServiceInfoCallback(cb)
        } catch (e: RuntimeException) {
            // Already unregistered.
        }
    }

    /** API 29–33: `resolveService` (one at a time). Called with [lock] held. */
    @Suppress("DEPRECATION") // The only resolver before API 34.
    private fun resolveNextLegacy() {
        val next = pending.poll() ?: run {
            resolving = false
            return
        }
        resolving = true
        val done = {
            synchronized(lock) {
                resolving = false
                if (listener != null) resolveNextLegacy()
            }
        }
        try {
            nsd.resolveService(
                next,
                object : NsdManager.ResolveListener {
                    override fun onResolveFailed(serviceInfo: NsdServiceInfo, errorCode: Int) = done()
                    override fun onServiceResolved(info: NsdServiceInfo) {
                        report(info, listOfNotNull(info.host))
                        done()
                    }
                },
            )
        } catch (e: RuntimeException) {
            resolving = false
        }
    }

    /** Passes the instance's addresses on if it is our computer; true if it did. */
    private fun report(info: NsdServiceInfo, hosts: List<InetAddress>): Boolean {
        val id = info.attributes["id"]?.toString(Charsets.US_ASCII)
        if (id != pcId || info.port !in 1..65535 || !running) return false
        val addrs = hosts.mapNotNull { a ->
            val text = a.hostAddress?.substringBefore('%') ?: return@mapNotNull null
            if (a is Inet6Address) {
                // Link-local needs a scope the engine does not take.
                if (a.isLinkLocalAddress) null else "[$text]:${info.port}"
            } else {
                "$text:${info.port}"
            }
        }
        if (addrs.isEmpty()) return false
        onFound(addrs)
        return true
    }

    private companion object {
        const val TAG = "pcphonic"
        const val SERVICE_TYPE = "_pcphonic._udp"
        const val INSTANCE_PREFIX = "pcphonic-"
    }
}
