package com.focusledger.app.usage

import android.app.AppOpsManager
import android.app.usage.UsageEvents
import android.app.usage.UsageStatsManager
import android.content.Context
import android.os.Process
import com.focusledger.app.data.IntervalRow
import com.focusledger.app.data.LedgerStore

/**
 * Real Android UsageStatsManager reader. `queryEvents()` gives event-level
 * foreground/background transitions, so no polling is needed for backfill.
 * Usage Access is a special app-op granted in system Settings; without it
 * every method returns empty and the sentinel refuses to run.
 */
class UsageStatsCollector(private val context: Context) {
    private val usm = context.getSystemService(Context.USAGE_STATS_SERVICE) as UsageStatsManager
    private val own = context.packageName

    fun hasAccess(): Boolean {
        val appOps = context.getSystemService(Context.APP_OPS_SERVICE) as AppOpsManager
        val mode = appOps.unsafeCheckOpNoThrow(AppOpsManager.OPSTR_GET_USAGE_STATS, Process.myUid(), own)
        return mode == AppOpsManager.MODE_ALLOWED
    }

    private fun ignored(pkg: String?): Boolean {
        if (pkg.isNullOrBlank() || pkg == own) return true
        return pkg in SYSTEM_PACKAGES || pkg.contains("launcher", ignoreCase = true) || pkg.startsWith("com.android.providers") || pkg.startsWith("com.google.android.inputmethod") || pkg.startsWith("com.android.inputmethod")
    }

    /** Last foreground app, or null when the phone is locked/home. */
    fun currentForeground(nowMs: Long = System.currentTimeMillis()): String? {
        if (!hasAccess()) return null
        var latestPackage: String? = null
        var latestTs = 0L
        val events = usm.queryEvents(nowMs - 60_000L, nowMs)
        val event = UsageEvents.Event()
        while (events.hasNextEvent()) {
            events.getNextEvent(event)
            if (event.eventType == UsageEvents.Event.ACTIVITY_RESUMED || event.eventType == UsageEvents.Event.MOVE_TO_FOREGROUND) {
                if (event.timeStamp >= latestTs) {
                    latestTs = event.timeStamp
                    latestPackage = event.packageName
                }
            }
        }
        return latestPackage?.takeIf { !ignored(it) }
    }

    data class Block(val packageName: String, val startUtc: Long, val endUtc: Long)

    /** Foreground intervals from raw events; events are resumable/ pausable per package. */
    fun blocksBetween(startMs: Long, endMs: Long): List<Block> {
        if (!hasAccess() || endMs <= startMs) return emptyList()
        val open = HashMap<String, Long>()
        val blocks = ArrayList<Block>()
        val events = usm.queryEvents(startMs, endMs)
        val event = UsageEvents.Event()
        while (events.hasNextEvent()) {
            events.getNextEvent(event)
            val pkg = event.packageName ?: continue
            when (event.eventType) {
                UsageEvents.Event.ACTIVITY_RESUMED, UsageEvents.Event.MOVE_TO_FOREGROUND -> open[pkg] = event.timeStamp
                UsageEvents.Event.ACTIVITY_PAUSED, UsageEvents.Event.MOVE_TO_BACKGROUND, UsageEvents.Event.ACTIVITY_STOPPED -> {
                    val begin = open.remove(pkg)
                    if (begin != null && event.timeStamp > begin && !ignored(pkg)) {
                        blocks.add(Block(pkg, begin, event.timeStamp))
                    }
                }
            }
        }
        // A still-open foreground app at the end of the window counts up to the end.
        open.forEach { (pkg, begin) ->
            if (!ignored(pkg) && endMs > begin) blocks.add(Block(pkg, begin, endMs))
        }
        return blocks.sortedBy { it.startUtc }
    }

    /**
     * WorkManager backfill: distracting foreground apps become phone-side
     * `usagestats_backfill` intervals. One interval per app block; adjacent
     * blocks are merged by [LedgerStore.appendOrExtend].
     */
    fun backfill(store: LedgerStore, sinceMs: Long, nowMs: Long): Int {
        val start = maxOf(sinceMs, nowMs - 24 * 3600_000L)
        if (nowMs - start < 60_000L) return 0
        var inserted = 0
        for (block in blocksBetween(start, nowMs - 1_000L)) {
            if (!isDistracting(block.packageName)) continue
            if (block.endUtc - block.startUtc < 1_000L) continue
            store.appendOrExtend(
                IntervalRow(
                    intervalId = "${store.deviceId}:${block.startUtc}:usagestats_backfill",
                    startUtc = block.startUtc,
                    endUtc = block.endUtc,
                    category = "distraction",
                    appOrDomain = block.packageName,
                    source = "usagestats_backfill",
                )
            )
            inserted++
        }
        return inserted
    }

    fun isDistracting(pkg: String): Boolean =
        DISTRACTING_PACKAGES.any { pkg == it || pkg.startsWith("$it.") || pkg.startsWith(it) && it.length >= 12 }

    companion object {
        private val SYSTEM_PACKAGES = setOf("com.android.systemui", "android", "com.android.settings", "com.android.permissioncontroller", "com.google.android.permissioncontroller")
        val DISTRACTING_PACKAGES = setOf(
            "com.instagram.android", "com.zhiliaoapp.musically", "com.ss.android.ugc.trill", "com.google.android.youtube",
            "com.twitter.android", "com.reddit.frontpage", "com.snapchat.android", "com.facebook.katana", "com.facebook.orca",
            "com.netflix.mediaclient", "tv.twitch.android.app", "com.pinterest", "com.linkedin.android", "com.tiktok.lite"
        )
    }
}
