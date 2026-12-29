package com.focusledger.app.data

import android.content.Context
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.TimeUnit
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * HMAC-signed transport to the paired desktop over local Wi-Fi (QR host names
 * plus mDNS discovery) or Tailscale. Every signed request uses X-Focus-Token,
 * millisecond timestamp and HMAC-SHA256("{timestamp}.{rawBody}"). No plaintext
 * personal data ever goes to a third-party server.
 */
class ApiClient(private val store: LedgerStore, private val context: Context? = null) {
    private val http = OkHttpClient.Builder()
        .connectTimeout(1200, TimeUnit.MILLISECONDS)
        .readTimeout(6000, TimeUnit.MILLISECONDS)
        .writeTimeout(6000, TimeUnit.MILLISECONDS)
        .build()

    class ApiException(message: String, val code: Int = 0) : Exception(message)

    private fun hmacHex(token: String, message: String): String {
        val mac = Mac.getInstance("HmacSHA256")
        mac.init(SecretKeySpec(token.toByteArray(Charsets.UTF_8), "HmacSHA256"))
        return mac.doFinal(message.toByteArray(Charsets.UTF_8)).joinToString("") { "%02x".format(it) }
    }

    /**
     * Try every reachable base URL: the QR host names first, then the desktop
     * found over mDNS when the QR hosts do not answer. A 401 stops immediately
     * because retrying another address cannot fix a rejected token.
     */
    private fun <T> withDesktop(block: (String) -> T): T {
        var lastError: Exception? = null
        fun attemptAll(candidates: List<String>): T? {
            for (raw in candidates) {
                val base = raw.trim().trimEnd('/')
                if (base.isEmpty()) continue
                try {
                    return block(base)
                } catch (e: ApiException) {
                    if (e.code == 401) throw e
                    lastError = e
                } catch (e: Exception) {
                    lastError = e
                }
            }
            return null
        }

        val known = store.candidateBases()
        attemptAll(known)?.let { return it }
        val expectedId = store.pairedQr()?.optString("device_id")?.takeIf { it.isNotBlank() }
        val discovered = context?.let { NsdDiscovery.pairedBases(it, expectedId) }.orEmpty()
        val knownNormalized = known.map { it.trim().trimEnd('/') }.toSet()
        attemptAll(discovered.filter { it.trim().trimEnd('/') !in knownNormalized })?.let { return it }
        throw lastError ?: ApiException("No paired desktop reachable (offline)")
    }

    /** Confirm the scanned QR with the desktop. The pairing token comes only from the QR. */
    fun confirmPairing(qr: JSONObject, deviceName: String): JSONObject {
        val token = qr.getString("token")
        val body = JSONObject()
            .put("device_id", store.deviceId)
            .put("device_name", deviceName)
            .put("device_token", token)
            .put("clock_offset_ms", 0)
            .toString()
        store.savePairing(qr)
        return try {
            withDesktop { base ->
                val request = Request.Builder()
                    .url("$base/api/v1/pair/confirm")
                    .header("X-Focus-Token", token)
                    .post(body.toRequestBody(JSON))
                    .build()
                http.newCall(request).execute().use { response ->
                    val text = response.body?.string().orEmpty()
                    if (!response.isSuccessful) {
                        val error = runCatching { JSONObject(text).optString("error") }.getOrDefault(text)
                        throw ApiException("${response.code} $error", response.code)
                    }
                    JSONObject(text)
                }
            }
        } catch (e: ApiException) {
            if (e.code == 401) throw e
            throw ApiException("Could not reach the desktop. Keep both devices on the same Wi-Fi and generate a fresh QR code. ${e.message}")
        } catch (e: Exception) {
            throw ApiException("Could not reach the desktop. Keep both devices on the same Wi-Fi and generate a fresh QR code. ${e.message}")
        }
    }

    private fun signedPost(path: String, body: JSONObject): JSONObject {
        val token = store.pairToken ?: throw ApiException("This phone is not paired yet.")
        val raw = body.toString()
        val ts = System.currentTimeMillis().toString()
        val signature = hmacHex(token, "$ts.$raw")
        return try {
            withDesktop { base ->
                val request = Request.Builder()
                    .url("$base$path")
                    .header("X-Focus-Token", token)
                    .header("X-Focus-Timestamp", ts)
                    .header("X-Focus-Signature", signature)
                    .post(raw.toRequestBody(JSON))
                    .build()
                http.newCall(request).execute().use { response ->
                    val text = response.body?.string().orEmpty()
                    if (response.isSuccessful) return@withDesktop JSONObject(text)
                    if (response.code == 401) {
                        val error = runCatching { JSONObject(text).optString("error") }.getOrDefault("Unauthorized")
                        throw ApiException(error, 401)
                    }
                    throw ApiException("$base returned ${response.code}: $text", response.code)
                }
            }
        } catch (e: ApiException) {
            if (e.code == 401) {
                NsdDiscovery.clearCache()
                throw e
            }
            throw ApiException("No paired desktop reachable (${e.message ?: "offline"})")
        }
    }

    fun ping(foregroundPackage: String?): JSONObject {
        val body = JSONObject()
            .put("device_id", store.deviceId)
            .put("unlocked_utc", System.currentTimeMillis())
            .put("foreground_package", foregroundPackage ?: JSONObject.NULL)
        return signedPost("/api/v1/phone/ping", body)
    }

    /** Push pending live phone intervals and zero-deduction glances. */
    fun syncBatch(intervals: List<IntervalRow>, glances: List<GlanceRow>): JSONObject {
        val rows = JSONArray()
        intervals.forEach { row ->
            rows.put(JSONObject()
                .put("interval_id", row.intervalId)
                .put("start_utc", row.startUtc)
                .put("end_utc", row.endUtc)
                .put("category", row.category)
                .put("app_or_domain", row.appOrDomain)
                .put("window_title", row.windowTitle)
                .put("source", row.source))
        }
        val gs = JSONArray()
        glances.forEach { gs.put(JSONObject().put("glance_id", it.glanceId).put("utc_ts", it.utcTs)) }
        val body = JSONObject()
            .put("protocol", 1)
            .put("device_id", store.deviceId)
            .put("batch_id", "${store.deviceId}-${System.currentTimeMillis()}")
            .put("intervals", rows)
            .put("glances", gs)
        return signedPost("/api/v1/sync/batch", body)
    }

    private fun signedGetEmpty(path: String): JSONObject {
        val token = store.pairToken ?: throw ApiException("This phone is not paired yet.")
        val ts = System.currentTimeMillis().toString()
        val signature = hmacHex(token, "$ts.")
        return try {
            withDesktop { base ->
                val request = Request.Builder()
                    .url("$base$path")
                    .header("X-Focus-Token", token)
                    .header("X-Focus-Timestamp", ts)
                    .header("X-Focus-Signature", signature)
                    .get()
                    .build()
                http.newCall(request).execute().use { response ->
                    val text = response.body?.string().orEmpty()
                    if (response.isSuccessful) return@withDesktop JSONObject(text)
                    throw ApiException("$base returned ${response.code}: $text", response.code)
                }
            }
        } catch (e: ApiException) {
            if (e.code == 401) {
                NsdDiscovery.clearCache()
                throw e
            }
            throw ApiException("Could not export from desktop (${e.message ?: "offline"})")
        }
    }

    /** Pull the four canonical CSVs from the desktop (phone mirror backup). */
    fun exportFiles(): Map<String, String> {
        val response = signedGetEmpty("/api/v1/sync/export")
        val files = response.optJSONObject("files") ?: JSONObject()
        val out = LinkedHashMap<String, String>()
        files.keys().forEach { key -> out[key] = files.getString(key) }
        return out
    }

    fun pushBackup(files: Map<String, String>): JSONObject {
        val encoded = JSONObject()
        files.forEach { (name, base64) -> encoded.put(name, base64) }
        return signedPost("/api/v1/sync/import", JSONObject().put("protocol", 1).put("files", encoded))
    }

    companion object {
        private val JSON = "application/json; charset=utf-8".toMediaType()
    }
}
