package com.focusledger.app.backup

import android.content.Context
import android.net.Uri
import android.util.Base64
import androidx.documentfile.provider.DocumentFile
import com.focusledger.app.data.ApiClient
import com.focusledger.app.data.LedgerStore
import java.io.ByteArrayOutputStream
import java.nio.charset.StandardCharsets
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone

/**
 * Pure-CSV backup writer. The user picks a destination folder once with the
 * system folder picker (SAF); FocusLedger creates
 * `<picked>/FocusLedger Backups/YYYY-MM-DD/focusledger_*.csv`. This lives
 * outside the app sandbox, so backups survive uninstalling FocusLedger.
 */
class BackupManager(private val context: Context) {
    fun writeBackup(store: LedgerStore, treeUri: Uri? = store.backupTreeUri?.let(Uri::parse)): String {
        requireNotNull(treeUri) { "Choose a backup folder once with the system folder picker." }
        val tree = DocumentFile.fromTreeUri(context, treeUri) ?: throw IllegalStateException("The backup folder is no longer accessible. Pick it again.")
        if (!tree.canWrite()) throw IllegalStateException("The backup folder is read-only. Pick another folder.")
        val root = tree.findFile("FocusLedger Backups") ?: tree.createDirectory("FocusLedger Backups")
            ?: throw IllegalStateException("Could not create FocusLedger Backups.")
        val date = LedgerStore.logicalDate()
        val day = root.findFile(date) ?: root.createDirectory(date) ?: throw IllegalStateException("Could not create the day folder.")

        val files: Map<String, ByteArray> = try {
            // Prefer the desktop's canonical export (includes rules, shelf, receipts).
            val remote = ApiClient(store, context.applicationContext).exportFiles()
            if (remote.size >= 4) remote.mapValues { (_, b64) -> Base64.decode(b64, Base64.DEFAULT) } else localBundle(store)
        } catch (_: Exception) {
            localBundle(store)
        }
        files.forEach { (name, bytes) ->
            val file = day.findFile(name) ?: day.createFile("text/csv", name)
            if (file != null) {
                context.contentResolver.openOutputStream(file.uri, "wt")?.use { it.write(bytes) }
            }
        }
        val marker = day.findFile("latest.txt") ?: day.createFile("text/plain", "latest.txt")
        marker?.let { context.contentResolver.openOutputStream(it.uri, "wt")?.use { out -> out.write("FocusLedger backup\n".toByteArray()) } }
        return "FocusLedger Backups/$date"
    }

    /** Local-only fallback when the desktop is unreachable. Still four valid canonical CSVs. */
    fun localBundle(store: LedgerStore): Map<String, ByteArray> {
        val intervals = StringBuilder().append(INTERVAL_HEADERS).append("\r\n")
        for (row in store.allIntervals().sortedBy { it.startUtc }) {
            intervals.append(csvRow(row.intervalId, store.deviceId, LedgerStore.isoUtc(row.startUtc), LedgerStore.isoUtc(row.endUtc), row.category, row.appOrDomain, row.windowTitle, row.source)).append("\r\n")
        }
        val now = LedgerStore.isoUtc(System.currentTimeMillis())
        val rules = StringBuilder().append(RULE_HEADERS).append("\r\n")
            .append(csvRow("youtube.com", "domain", "Distraction", "0", now)).append("\r\n")
            .append(csvRow("youtu.be", "domain", "Distraction", "0", now)).append("\r\n")
        return mapOf(
            "focusledger_intervals.csv" to bom(intervals.toString()),
            "focusledger_site_rules.csv" to bom(rules.toString()),
            "focusledger_course_shelf.csv" to bom("$SHELF_HEADERS\r\n"),
            "focusledger_daily_receipts.csv" to bom("$RECEIPT_HEADERS\r\n"),
        )
    }

    private fun bom(text: String): ByteArray {
        val out = ByteArrayOutputStream()
        out.write(byteArrayOf(0xEF.toByte(), 0xBB.toByte(), 0xBF.toByte()))
        out.write(text.toByteArray(StandardCharsets.UTF_8))
        return out.toByteArray()
    }

    companion object {
        const val RECEIPT_HEADERS = "study_date,gross_desk_min,away_breaks_min,phone_leakage_min,true_net_focus_min,focus_density_pct,longest_flow_min,phone_glances,energy_tag"
        const val INTERVAL_HEADERS = "interval_id,device_id,start_utc,end_utc,category,app_or_domain,window_title,source"
        const val RULE_HEADERS = "rule_key,type,label,soft_cap_min_per_hr,updated_utc"
        const val SHELF_HEADERS = "playlist_or_video_id,title,url,last_position_sec,verified_watch_min,completed,updated_utc"

        /** RFC 4180 quoting + reversible spreadsheet formula escaping. */
        fun escapeField(raw: String, alwaysQuote: Boolean = false): String {
            var value = raw
            if (value.isNotEmpty() && (value[0] == '=' || value[0] == '+' || value[0] == '-' || value[0] == '@')) value = "'$value"
            val mustQuote = alwaysQuote || value.any { it == ',' || it == '"' || it == '\r' || it == '\n' }
            return if (mustQuote) "\"${value.replace("\"", "\"\"")}\"" else value
        }

        fun csvRow(vararg fields: String): String = fields.joinToString(",") { escapeField(it, true) }

        fun header(which: String): String = when (which) {
            "intervals" -> INTERVAL_HEADERS
            "rules" -> RULE_HEADERS
            "shelf" -> SHELF_HEADERS
            else -> RECEIPT_HEADERS
        }
    }
}
