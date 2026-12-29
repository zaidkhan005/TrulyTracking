package com.focusledger.app.data

import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper
import org.json.JSONObject
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.UUID

data class IntervalRow(
    val intervalId: String,
    val startUtc: Long,
    val endUtc: Long,
    val category: String,
    val appOrDomain: String,
    val windowTitle: String = "",
    val source: String = "live_phone",
)

data class GlanceRow(val glanceId: String, val utcTs: Long)

/**
 * Local-only phone ledger: intervals, zero-deduction glances, pairing and
 * settings. Pairing tokens are stored in app-private SharedPreferences so no
 * other app can read them (allowBackup=false).
 */
class LedgerStore(context: Context) : SQLiteOpenHelper(context.applicationContext, "focusledger.db", null, 1) {
    private val prefs = context.applicationContext.getSharedPreferences("focusledger", Context.MODE_PRIVATE)

    override fun onCreate(db: SQLiteDatabase) {
        db.execSQL(
            """CREATE TABLE intervals(
                _id INTEGER PRIMARY KEY AUTOINCREMENT,
                interval_id TEXT NOT NULL UNIQUE,
                start_utc INTEGER NOT NULL,
                end_utc INTEGER NOT NULL,
                category TEXT NOT NULL,
                app_or_domain TEXT NOT NULL,
                window_title TEXT NOT NULL DEFAULT '',
                source TEXT NOT NULL,
                synced INTEGER NOT NULL DEFAULT 0
            )""".trimIndent()
        )
        db.execSQL("CREATE INDEX idx_intervals_range ON intervals(start_utc, end_utc)")
        db.execSQL(
            """CREATE TABLE glances(
                glance_id TEXT PRIMARY KEY,
                utc_ts INTEGER NOT NULL,
                synced INTEGER NOT NULL DEFAULT 0
            )""".trimIndent()
        )
    }

    override fun onUpgrade(db: SQLiteDatabase, oldVersion: Int, newVersion: Int) {
        // v1 is the first release; future versions add forward-only migrations here.
    }

    val deviceId: String
        get() = prefs.getString("device_id", null) ?: "pixel-${UUID.randomUUID().toString().take(8)}".also {
            prefs.edit().putString("device_id", it).apply()
        }

    var onboarded: Boolean
        get() = prefs.getBoolean("onboarded", false)
        set(value) = prefs.edit().putBoolean("onboarded", value).apply()

    var autoBackupEnabled: Boolean
        get() = prefs.getBoolean("auto_backup_enabled", true)
        set(value) = prefs.edit().putBoolean("auto_backup_enabled", value).apply()

    var backupTreeUri: String?
        get() = prefs.getString("backup_tree_uri", null)
        set(value) = prefs.edit().putString("backup_tree_uri", value).apply()

    var lastBackfillMs: Long
        get() = prefs.getLong("last_backfill_ms", 0L)
        set(value) = prefs.edit().putLong("last_backfill_ms", value).apply()

    var studyActive: Boolean
        get() = prefs.getBoolean("study_active", false) && System.currentTimeMillis() < prefs.getLong("study_active_until", 0L)
        set(value) = prefs.edit().putBoolean("study_active", value).apply()

    var graceSec: Int
        get() = prefs.getInt("grace_sec", 15)
        set(value) = prefs.edit().putInt("grace_sec", value).apply()

    var clockOffsetMs: Long
        get() = prefs.getLong("clock_offset_ms", 0L)
        set(value) = prefs.edit().putLong("clock_offset_ms", value).apply()

    fun markStudyActive(active: Boolean, graceSec: Int, serverUtc: Long, serverOffset: Long) {
        clockOffsetMs = serverOffset
        this.graceSec = graceSec.coerceIn(5, 60)
        prefs.edit()
            .putBoolean("study_active", active)
            .putLong("study_active_until", serverUtc + 45_000L)
            .apply()
    }

    fun savePairing(qr: JSONObject) {
        prefs.edit()
            .putString("pair_qr", qr.toString())
            .putString("pair_token", qr.getString("token"))
            .apply()
    }

    val pairToken: String? get() = prefs.getString("pair_token", null)
    fun pairedQr(): JSONObject? = prefs.getString("pair_qr", null)?.let { runCatching { JSONObject(it) }.getOrNull() }
    fun isPaired(): Boolean = pairToken != null && pairedQr() != null

    /** Candidate base URLs in order: local Wi-Fi/mDNS first, then Tailscale. */
    fun candidateBases(): List<String> {
        val qr = pairedQr() ?: return emptyList()
        val port = qr.optInt("port", 4321)
        val hosts = listOfNotNull(qr.optString("mdns_host").takeIf { it.isNotBlank() }, qr.optString("tailscale_ip").takeIf { it.isNotBlank() })
        return hosts.map { "http://$it:$port" }
    }

    fun addInterval(row: IntervalRow) {
        val values = ContentValues().apply {
            put("interval_id", row.intervalId)
            put("start_utc", row.startUtc)
            put("end_utc", row.endUtc)
            put("category", row.category)
            put("app_or_domain", row.appOrDomain)
            put("window_title", row.windowTitle)
            put("source", row.source)
        }
        writableDatabase.insertWithOnConflict("intervals", null, values, SQLiteDatabase.CONFLICT_REPLACE)
    }

    /** Merge a contiguous override of the same category/app instead of fragmenting rows. */
    fun appendOrExtend(row: IntervalRow) {
        val db = writableDatabase
        db.rawQuery(
            "SELECT interval_id, start_utc, end_utc FROM intervals WHERE category=? AND app_or_domain=? AND source=? AND end_utc>=? AND start_utc<=? LIMIT 1",
            arrayOf(row.category, row.appOrDomain, row.source, row.startUtc.toString(), row.endUtc.toString())
        ).use { cursor ->
            if (cursor.moveToFirst()) {
                val id = cursor.getString(0)
                val start = minOf(cursor.getLong(1), row.startUtc)
                val end = maxOf(cursor.getLong(2), row.endUtc)
                addInterval(row.copy(intervalId = id, startUtc = start, endUtc = end))
                return
            }
        }
        addInterval(row)
    }

    fun pendingIntervals(limit: Int = 400): List<IntervalRow> {
        val list = ArrayList<IntervalRow>()
        readableDatabase.rawQuery(
            "SELECT interval_id,start_utc,end_utc,category,app_or_domain,window_title,source FROM intervals WHERE synced=0 ORDER BY start_utc LIMIT ?",
            arrayOf(limit.toString())
        ).use { c ->
            while (c.moveToNext()) {
                list.add(IntervalRow(c.getString(0), c.getLong(1), c.getLong(2), c.getString(3), c.getString(4), c.getString(5), c.getString(6)))
            }
        }
        return list
    }

    fun allIntervals(limit: Int = 5000): List<IntervalRow> {
        val list = ArrayList<IntervalRow>()
        readableDatabase.rawQuery(
            "SELECT interval_id,start_utc,end_utc,category,app_or_domain,window_title,source FROM intervals ORDER BY start_utc DESC LIMIT ?",
            arrayOf(limit.toString())
        ).use { c ->
            while (c.moveToNext()) {
                list.add(IntervalRow(c.getString(0), c.getLong(1), c.getLong(2), c.getString(3), c.getString(4), c.getString(5), c.getString(6)))
            }
        }
        return list
    }

    fun markIntervalsSynced(ids: List<String>) {
        if (ids.isEmpty()) return
        val db = writableDatabase
        db.beginTransaction()
        try {
            ids.forEach { db.execSQL("UPDATE intervals SET synced=1 WHERE interval_id=?", arrayOf(it)) }
            db.setTransactionSuccessful()
        } finally {
            db.endTransaction()
        }
    }

    fun addGlance(utcTs: Long): String {
        val id = "$deviceId:$utcTs:glance"
        writableDatabase.execSQL("INSERT OR IGNORE INTO glances(glance_id,utc_ts) VALUES(?,?)", arrayOf(id, utcTs))
        return id
    }

    fun pendingGlances(limit: Int = 500): List<GlanceRow> {
        val list = ArrayList<GlanceRow>()
        readableDatabase.rawQuery("SELECT glance_id,utc_ts FROM glances WHERE synced=0 ORDER BY utc_ts LIMIT ?", arrayOf(limit.toString())).use { c ->
            while (c.moveToNext()) list.add(GlanceRow(c.getString(0), c.getLong(1)))
        }
        return list
    }

    fun markGlancesSynced(ids: List<String>) {
        if (ids.isEmpty()) return
        val db = writableDatabase
        db.beginTransaction()
        try {
            ids.forEach { db.execSQL("UPDATE glances SET synced=1 WHERE glance_id=?", arrayOf(it)) }
            db.setTransactionSuccessful()
        } finally {
            db.endTransaction()
        }
    }

    companion object {
        private const val CUTOFF_HOUR = 4
        private val iso = SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'", Locale.US).apply { timeZone = java.util.TimeZone.getTimeZone("UTC") }
        fun isoUtc(ms: Long): String { synchronized(iso) { return iso.format(Date(ms)) } }
        fun logicalDate(nowMs: Long = System.currentTimeMillis()): String {
            val cal = java.util.Calendar.getInstance()
            cal.timeInMillis = nowMs
            if (cal.get(java.util.Calendar.HOUR_OF_DAY) < CUTOFF_HOUR) cal.add(java.util.Calendar.DAY_OF_MONTH, -1)
            return String.format(Locale.US, "%04d-%02d-%02d", cal.get(java.util.Calendar.YEAR), cal.get(java.util.Calendar.MONTH) + 1, cal.get(java.util.Calendar.DAY_OF_MONTH))
        }
        fun localDayBounds(date: String): Pair<Long, Long> {
            val parts = date.split("-").map { it.toInt() }
            val cal = java.util.Calendar.getInstance().apply {
                set(parts[0], parts[1] - 1, parts[2], CUTOFF_HOUR, 0, 0)
                set(java.util.Calendar.MILLISECOND, 0)
            }
            val start = cal.timeInMillis
            cal.add(java.util.Calendar.DAY_OF_MONTH, 1)
            return start to cal.timeInMillis
        }
    }
}
