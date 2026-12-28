// Native Android Capacitor 7 LAN UDP peer discovery (MulticastLock + UDP broadcast) & Wake-on-LAN plugin.

export const IWR_LAN_PLUGIN_KT = `package com.iwremote.app

import android.content.Context
import android.net.wifi.WifiManager
import com.getcapacitor.JSArray
import com.getcapacitor.JSObject
import com.getcapacitor.Plugin
import com.getcapacitor.PluginCall
import com.getcapacitor.PluginMethod
import com.getcapacitor.annotation.CapacitorPlugin
import org.json.JSONObject
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetAddress
import java.net.NetworkInterface
import java.net.SocketTimeoutException
import java.util.concurrent.Executors

@CapacitorPlugin(name = "IwrLan")
class IwrLanPlugin : Plugin() {

    private val lanExecutor = Executors.newCachedThreadPool { runnable ->
        Thread(runnable, "iwr-lan-udp").apply { isDaemon = true }
    }

    override fun handleOnDestroy() {
        lanExecutor.shutdown()
        super.handleOnDestroy()
    }

    @PluginMethod
    fun probe(call: PluginCall) {
        val candidates = mutableListOf<String>()
        call.getArray("candidates")?.let { arr ->
            for (i in 0 until arr.length()) {
                arr.optString(i, "").takeIf { it.isNotEmpty() }?.let { candidates.add(it) }
            }
        }
        val appCtx = context?.applicationContext
        lanExecutor.execute {
            val wifiMgr = appCtx?.getSystemService(Context.WIFI_SERVICE) as? WifiManager
            val multicastLock = wifiMgr?.createMulticastLock("IwrLanDiscovery")?.apply {
                setReferenceCounted(false)
                try { acquire() } catch (_: SecurityException) {}
            }
            try {
                call.resolve(JSObject().put("peers", runProbe(candidates)))
            } finally {
                try { if (multicastLock?.isHeld == true) multicastLock.release() } catch (_: RuntimeException) {}
            }
        }
    }

    @PluginMethod
    fun sendWakeOnLan(call: PluginCall) {
        val rawMac = call.getString("mac").orEmpty()
        val macBytes = parseMacBytes(rawMac)
        val canonicalMac = normalizeMac(rawMac)
        if (macBytes == null || canonicalMac == null) {
            call.resolve(JSObject().put("ok", false).put("error", "invalid_mac"))
            return
        }
        val broadcastAddr = call.getString("broadcastAddr")
        val requestedPort = call.getInt("port")
        lanExecutor.execute {
            val packet = ByteArray(MAGIC_PACKET_BYTES)
            for (i in 0 until 6) packet[i] = 0xFF.toByte()
            for (rep in 0 until 16) System.arraycopy(macBytes, 0, packet, 6 + rep * 6, 6)

            val primaryPort = requestedPort?.takeIf { it in 1..65535 } ?: DEFAULT_WOL_PORT
            val ports = if (primaryPort == FALLBACK_WOL_PORT) listOf(FALLBACK_WOL_PORT) else listOf(primaryPort, FALLBACK_WOL_PORT)
            val targets = linkedSetOf<String>().apply {
                broadcastAddr?.let { resolveWolTargetIp(it) }?.let { add(it) }
                add(GLOBAL_BROADCAST_ADDR)
                addAll(collectInterfaceBroadcasts())
            }
            var sentCount = 0
            try {
                DatagramSocket().use { sock ->
                    sock.broadcast = true
                    for (ip in targets) {
                        val addr = try { InetAddress.getByName(ip) } catch (_: Exception) { null } ?: continue
                        for (dstPort in ports) {
                            try {
                                sock.send(DatagramPacket(packet, packet.size, addr, dstPort))
                                sentCount += 1
                            } catch (_: Exception) {}
                        }
                    }
                }
            } catch (_: Exception) {}

            if (sentCount > 0) {
                call.resolve(JSObject().put("ok", true).put("mac", canonicalMac).put("packetsSent", sentCount))
            } else {
                call.resolve(JSObject().put("ok", false).put("error", "send_failed"))
            }
        }
    }

    private fun runProbe(candidates: List<String>): JSArray {
        val targets = linkedSetOf(MULTICAST_ADDR, GLOBAL_BROADCAST_ADDR).apply {
            addAll(collectInterfaceBroadcasts())
            for (c in candidates) extractIpv4Host(c)?.let { add(it) }
        }
        val payloads = listOf(DISCOVER_V1_PAYLOAD.toByteArray(), DISCOVER_V3_JSON.toByteArray())
        val peersByFp = linkedMapOf<String, JSObject>()
        val sendersByFp = mutableMapOf<String, MutableSet<String>>()
        try {
            DatagramSocket().use { sock ->
                sock.broadcast = true
                sock.reuseAddress = true
                for (targetIp in targets) {
                    val dst = try { InetAddress.getByName(targetIp) } catch (_: Exception) { null } ?: continue
                    for (p in payloads) try { sock.send(DatagramPacket(p, p.size, dst, DISCOVERY_PORT)) } catch (_: Exception) {}
                }
                val deadline = System.currentTimeMillis() + LISTEN_WINDOW_MS
                val rxBuf = ByteArray(4096)
                while (true) {
                    val remaining = (deadline - System.currentTimeMillis()).toInt()
                    if (remaining <= 0) break
                    sock.soTimeout = remaining
                    val pkt = DatagramPacket(rxBuf, rxBuf.size)
                    try { sock.receive(pkt) } catch (_: SocketTimeoutException) { break } catch (_: Exception) { break }
                    parseBeaconPacket(String(pkt.data, pkt.offset, pkt.length, Charsets.UTF_8), pkt.address?.hostAddress.orEmpty(), peersByFp, sendersByFp)
                }
            }
        } catch (_: Exception) {}
        return JSArray().apply { for (peer in peersByFp.values) put(peer) }
    }

    private fun privateSubnet(addr: String): String? {
        val host = extractIpv4Host(addr) ?: return null
        val octets = host.split('.').map { it.toInt() }
        return if (octets[0] == 10 || (octets[0] == 192 && octets[1] == 168) ||
            (octets[0] == 172 && octets[1] in 16..31)) host.substringBeforeLast('.') else null
    }

    private fun beaconHost(raw: String, port: Int): String? {
        val text = raw.trim().lowercase()
        val value = if (text.count { it == ':' } > 1 && !text.startsWith("[")) "[" + text + "]" else text
        val uri = try { java.net.URI("http://" + value) } catch (_: Exception) { return null }
        val host = uri.host ?: return null
        if (uri.userInfo != null || uri.path.isNotEmpty() || uri.query != null || uri.fragment != null ||
            host == "localhost" || host == "[::1]" || host.startsWith("127.")) return null
        val resolvedPort = if (uri.port == -1) port else uri.port
        return if (resolvedPort in 1..65535) host + ":" + resolvedPort else null
    }

    private fun parseBeaconPacket(text: String, senderIp: String, peersByFp: MutableMap<String, JSObject>,
                                  sendersByFp: MutableMap<String, MutableSet<String>>) {
        val obj = try { JSONObject(text) } catch (_: Exception) { return }
        val msgType = obj.optString("t", "iwr-beacon")
        if (msgType.isNotEmpty() && msgType != "iwr-beacon") return
        val fp = obj.optString("fingerprint", "").trim().lowercase()
        val name = obj.optString("name", "").trim()
        if (fp.length < 16 || name.isEmpty()) return
        val port = obj.optInt("port", DEFAULT_DIRECT_PORT).let { if (it in 1..65535) it else DEFAULT_DIRECT_PORT }
        val hostAddrs = linkedSetOf<String>()
        obj.optJSONArray("addrs")?.let { arr ->
            for (i in 0 until arr.length()) {
                val raw = arr.opt(i) as? String ?: continue
                beaconHost(raw, port)?.let { hostAddrs.add(it) }
            }
        }
        val senders = sendersByFp.getOrPut(fp) { linkedSetOf() }
        if (extractIpv4Host(senderIp) != null) senders.add(senderIp + ":" + port)
        val subnets = hostAddrs.mapNotNull { privateSubnet(it) }.toSet()
        val addrsJs = JSArray().apply {
            for (a in hostAddrs) if (a in senders) put(a)
            for (a in hostAddrs) if (a !in senders) put(a)
            for (a in senders) {
                if (a !in hostAddrs && !(hostAddrs.isNotEmpty() && a.startsWith("127.")) && privateSubnet(a) !in subnets) put(a)
            }
        }
        if (addrsJs.length() == 0) return
        val mac = normalizeMac(obj.optString("mac", "")) ?: peersByFp[fp]?.optString("mac", "")?.takeIf { it.isNotEmpty() }
        peersByFp[fp] = JSObject()
            .put("fingerprint", fp)
            .put("name", name)
            .put("platform", obj.optString("platform", "macos").ifEmpty { "macos" })
            .put("port", port)
            .put("addrs", addrsJs)
            .put("hostAddrs", JSArray().apply { for (a in hostAddrs) put(a) })
            .put("senders", JSArray().apply { for (a in senders) put(a) })
            .put("lastSeen", System.currentTimeMillis())
            .apply { if (mac != null) put("mac", mac) }
    }

    companion object {
        private const val DISCOVERY_PORT = 21119
        private const val DEFAULT_DIRECT_PORT = 21120
        private const val DEFAULT_WOL_PORT = 9
        private const val FALLBACK_WOL_PORT = 7
        private const val MAGIC_PACKET_BYTES = 102
        private const val LISTEN_WINDOW_MS = 650L
        private const val MULTICAST_ADDR = "239.255.77.88"
        private const val GLOBAL_BROADCAST_ADDR = "255.255.255.255"
        private const val DISCOVER_V1_PAYLOAD = "IWR_DISCOVER_V1"
        private const val DISCOVER_V3_JSON = "{\\"t\\":\\"iwr-discover\\",\\"proto\\":3}"

        private fun collectInterfaceBroadcasts(): List<String> {
            val out = mutableListOf<String>()
            val ifaces = try { NetworkInterface.getNetworkInterfaces() } catch (_: Exception) { null } ?: return out
            while (ifaces.hasMoreElements()) {
                val iface = ifaces.nextElement() ?: continue
                if (try { !iface.isUp || iface.isLoopback } catch (_: Exception) { true }) continue
                for (ia in iface.interfaceAddresses) {
                    val host = (ia.broadcast as? Inet4Address)?.hostAddress
                    if (!host.isNullOrEmpty() && !out.contains(host)) out.add(host)
                }
            }
            return out
        }

        private fun extractIpv4Host(raw: String): String? {
            val trimmed = raw.trim()
            if (trimmed.isEmpty() || trimmed.startsWith("[")) return null
            val host = trimmed.substringBefore(':')
            val parts = host.split('.')
            return if (parts.size == 4 && parts.all { it.toIntOrNull() in 0..255 }) host else null
        }

        private fun resolveWolTargetIp(raw: String): String? {
            val host = extractIpv4Host(raw) ?: return null
            val o = host.split('.').map { it.toInt() }
            if (o[0] == 0 || (o[0] and 0xF0) == 0xE0) return null
            if (o[0] == 127 || o[3] == 255) return host
            val rfc1918 = (o[0] == 192 && o[1] == 168) || o[0] == 10 || (o[0] == 172 && o[1] in 16..31)
            return if (rfc1918) "\${o[0]}.\${o[1]}.\${o[2]}.255" else host
        }

        private fun parseMacBytes(raw: String): ByteArray? {
            val clean = raw.trim().replace(":", "").replace("-", "")
            if (clean.length != 12) return null
            val bytes = ByteArray(6) { i ->
                (clean.substring(i * 2, i * 2 + 2).toIntOrNull(16) ?: return null).toByte()
            }
            return if (bytes.all { it == 0.toByte() } || bytes.all { it == 0xFF.toByte() }) null else bytes
        }

        private fun normalizeMac(raw: String): String? =
            parseMacBytes(raw)?.joinToString(":") { "%02X".format(it.toInt() and 0xFF) }
    }
}
`;
