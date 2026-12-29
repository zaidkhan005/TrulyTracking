package com.focusledger.app.data

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * LAN discovery of the paired FocusLedger desktop over mDNS (DNS-SD).
 *
 * The desktop advertises `_focusledger._tcp.local.` with a `device_id` TXT
 * record that matches the `device_id` in the pairing QR code. When the QR host
 * names stop answering (for example after a DHCP lease change), the phone
 * browses for that service and resolves the desktop's current address. Results
 * are cached briefly so the sentinel does not start a browse on every ping.
 * mDNS traffic stays on the local link; Tailscale needs no discovery.
 */
object NsdDiscovery {
    const val SERVICE_TYPE = "_focusledger._tcp."
    private const val RESOLVE_TIMEOUT_MS = 1200L
    private const val CACHE_TTL_MS = 60_000L

    private data class CacheEntry(val deviceId: String, val atMs: Long, val bases: List<String>)

    @Volatile
    private var cached: CacheEntry? = null

    /**
     * Merge known base URLs (from the pairing QR) with discovered ones. Keeps
     * QR order first, trims trailing slashes, and removes duplicates.
     */
    fun mergeBases(known: List<String>, discovered: List<String>): List<String> {
        val out = LinkedHashSet<String>()
        (known + discovered).forEach { base ->
            val normalized = base.trim().trimEnd('/')
            if (normalized.isNotEmpty()) out.add(normalized)
        }
        return out.toList()
    }

    /** Base URLs discovered for the paired desktop, cached for [CACHE_TTL_MS]. */
    fun pairedBases(context: Context, expectedDeviceId: String?): List<String> {
        val key = expectedDeviceId ?: ""
        val now = System.currentTimeMillis()
        cached?.let { entry ->
            if (entry.deviceId == key && now - entry.atMs < CACHE_TTL_MS) return entry.bases
        }
        val bases = resolve(context.applicationContext, expectedDeviceId)
        cached = CacheEntry(key, now, bases)
        return bases
    }

    /** Drop the cache, for example after a pairing or an auth failure. */
    fun clearCache() {
        cached = null
    }

    @Suppress("DEPRECATION")
    private fun resolve(context: Context, expectedDeviceId: String?): List<String> {
        val nsd = context.getSystemService(Context.NSD_SERVICE) as? NsdManager ?: return emptyList()
        val results = LinkedHashSet<String>()
        val done = CountDownLatch(1)
        val discovery = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(regType: String) = Unit

            override fun onServiceFound(service: NsdServiceInfo) {
                runCatching {
                    nsd.resolveService(
                        service,
                        object : NsdManager.ResolveListener {
                            override fun onResolveFailed(serviceInfo: NsdServiceInfo, errorCode: Int) = Unit

                            override fun onServiceResolved(info: NsdServiceInfo) {
                                val attributes = runCatching { info.attributes }.getOrNull() ?: emptyMap()
                                val deviceId = attributes["device_id"]?.let { String(it, Charsets.UTF_8) }
                                if (expectedDeviceId != null && deviceId != null && deviceId != expectedDeviceId) return
                                val host = info.host?.hostAddress ?: return
                                results.add("http://$host:${info.port}")
                                done.countDown()
                            }
                        },
                    )
                }
            }

            override fun onServiceLost(service: NsdServiceInfo) = Unit
            override fun onDiscoveryStopped(serviceType: String) = Unit
            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {
                done.countDown()
            }

            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) = Unit
        }
        return try {
            nsd.discoverServices(SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, discovery)
            done.await(RESOLVE_TIMEOUT_MS, TimeUnit.MILLISECONDS)
            results.toList()
        } catch (_: Exception) {
            emptyList()
        } finally {
            runCatching { nsd.stopServiceDiscovery(discovery) }
        }
    }
}
