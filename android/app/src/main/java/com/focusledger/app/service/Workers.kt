package com.focusledger.app.service

import android.content.Context
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import com.focusledger.app.backup.BackupManager
import com.focusledger.app.data.ApiClient
import com.focusledger.app.data.LedgerStore
import com.focusledger.app.usage.UsageStatsCollector
import java.util.concurrent.TimeUnit

/** WorkManager UsageStats backfill: event-level queryEvents(), never a background polling loop. */
class BackfillWorker(context: Context, params: WorkerParameters) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        val store = LedgerStore(applicationContext)
        val collector = UsageStatsCollector(applicationContext)
        if (!collector.hasAccess()) return Result.success()
        val now = System.currentTimeMillis()
        collector.backfill(store, store.lastBackfillMs, now)
        store.lastBackfillMs = now
        if (store.isPaired()) {
            val intervals = store.pendingIntervals()
            val glances = store.pendingGlances()
            if (intervals.isNotEmpty() || glances.isNotEmpty()) {
                runCatching {
                    ApiClient(store, applicationContext).syncBatch(intervals, glances)
                    store.markIntervalsSynced(intervals.map { it.intervalId })
                    store.markGlancesSynced(glances.map { it.glanceId })
                }
            }
        }
        return Result.success()
    }
}

/** Pre-enabled backup worker: writes the uninstall-proof SAF folder and mirrors to the paired desktop. */
class DailyBackupWorker(context: Context, params: WorkerParameters) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        val store = LedgerStore(applicationContext)
        if (!store.autoBackupEnabled) return Result.success()
        return try {
            BackupManager(applicationContext).writeBackup(store)
            Result.success()
        } catch (_: Exception) {
            Result.retry()
        }
    }
}

object WorkerSchedule {
    fun ensureScheduled(context: Context) {
        val wm = WorkManager.getInstance(context)
        wm.enqueueUniquePeriodicWork(
            "focusledger-backfill",
            ExistingPeriodicWorkPolicy.KEEP,
            PeriodicWorkRequestBuilder<BackfillWorker>(15, TimeUnit.MINUTES).build()
        )
        wm.enqueueUniquePeriodicWork(
            "focusledger-backup",
            ExistingPeriodicWorkPolicy.KEEP,
            PeriodicWorkRequestBuilder<DailyBackupWorker>(24, TimeUnit.HOURS).build()
        )
    }

    fun backupNow(context: Context) {
        WorkManager.getInstance(context).enqueue(OneTimeWorkRequestBuilder<DailyBackupWorker>().build())
    }
}
