package com.focusledger.app.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.graphics.PixelFormat
import android.os.IBinder
import android.provider.Settings
import android.view.Gravity
import android.view.WindowManager
import android.widget.TextView
import com.focusledger.app.MainActivity
import com.focusledger.app.R
import com.focusledger.app.data.ApiClient
import com.focusledger.app.data.LedgerStore
import com.focusledger.app.usage.UsageStatsCollector
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

/**
 * Event-driven foreground sentinel. While the desktop reports an active study
 * block, it polls the foreground app, logs phone leakage with a 15-second
 * grace strip, counts zero-deduction glances, and syncs batches. If Usage
 * Access or the overlay grant is revoked it stops deducting immediately.
 */
class SentinelService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private lateinit var store: LedgerStore
    private lateinit var collector: UsageStatsCollector
    private var overlay: TextView? = null
    private var leakStart: Long? = null
    private var leakPackage: String? = null
    private var lastForeground: String? = null
    private var lastPing = 0L
    private var lastSync = 0L
    private lateinit var windowManager: WindowManager

    override fun onCreate() {
        super.onCreate()
        store = LedgerStore(this)
        collector = UsageStatsCollector(this)
        windowManager = getSystemService(Context.WINDOW_SERVICE) as WindowManager
        createChannel()
        startForeground(NOTIFICATION_ID, notification("Armed. Waiting for the next study block."))
        scope.launch { loop() }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int = START_STICKY

    override fun onDestroy() {
        finishLeak()
        removeOverlay()
        scope.cancel()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private suspend fun loop() {
        while (scope.isActive) {
            try {
                tick()
            } catch (_: Exception) {
                // Offline or revoked permission: never crash, re-check next tick.
            }
            delay(1_500)
        }
    }

    private fun tick() {
        if (!collector.hasAccess()) {
            // Watchdog: without live Usage Access we must not claim to track.
            finishLeak()
            removeOverlay()
            store.studyActive = false
            updateNotification("Paused: Usage Access was revoked. Open FocusLedger to re-enable.")
            return
        }
        val now = System.currentTimeMillis()
        val foreground = collector.currentForeground(now)
        if (store.isPaired() && now - lastPing > 8_000) {
            lastPing = now
            try {
                val ping = ApiClient(store, applicationContext).ping(foreground)
                store.markStudyActive(ping.optBoolean("study_active", false), ping.optInt("grace_sec", 15), ping.optLong("server_utc", now), ping.optLong("clock_offset_ms", 0))
            } catch (_: Exception) {
                if (now - lastPing > 35_000) store.studyActive = false
            }
        }
        val active = store.studyActive && store.isPaired()
        if (!active) {
            finishLeak()
            removeOverlay()
            updateNotification("Armed. Waiting for the next study block.")
            return
        }
        if (foreground != null && foreground != lastForeground) {
            lastForeground = foreground
            if (Settings.canDrawOverlays(this) && foreground != leakPackage) {
                store.addGlance(now)
                showGrace(foreground)
            }
        }
        val distracting = foreground != null && collector.isDistracting(foreground)
        if (distracting && foreground != null) {
            if (leakStart == null || leakPackage != foreground) {
                finishLeak()
                leakStart = now
                leakPackage = foreground
            }
            val start = leakStart ?: now
            val elapsed = now - start
            if (elapsed >= store.graceSec * 1000L) {
                store.appendOrExtend(
                    com.focusledger.app.data.IntervalRow(
                        intervalId = "${store.deviceId}:$start:live_phone",
                        startUtc = start,
                        endUtc = now,
                        category = "phone_leakage",
                        appOrDomain = foreground,
                        source = "live_phone",
                    )
                )
                removeOverlay()
                updateNotification("Phone leakage recorded · return to your desk or put the phone down.")
            }
        } else {
            finishLeak()
            removeOverlay()
            updateNotification("Study active · phone sentinel watching.")
        }
        if (now - lastSync > 20_000) {
            lastSync = now
            syncPending()
        }
    }

    private fun finishLeak() {
        val start = leakStart
        val pkg = leakPackage
        val end = System.currentTimeMillis()
        if (start != null && pkg != null && end - start >= store.graceSec * 1000L) {
            store.appendOrExtend(
                com.focusledger.app.data.IntervalRow(
                    intervalId = "${store.deviceId}:$start:live_phone",
                    startUtc = start,
                    endUtc = end,
                    category = "phone_leakage",
                    appOrDomain = pkg,
                    source = "live_phone",
                )
            )
        }
        leakStart = null
        leakPackage = null
    }

    private fun syncPending() {
        if (!store.isPaired()) return
        val intervals = store.pendingIntervals()
        val glances = store.pendingGlances()
        if (intervals.isEmpty() && glances.isEmpty()) return
        try {
            ApiClient(store, applicationContext).syncBatch(intervals, glances)
            store.markIntervalsSynced(intervals.map { it.intervalId })
            store.markGlancesSynced(glances.map { it.glanceId })
        } catch (_: Exception) {
            // Keep rows pending; retry on the next cycle.
        }
    }

    private fun showGrace(pkg: String) {
        if (!Settings.canDrawOverlays(this)) return
        removeOverlay()
        val view = TextView(this).apply {
            text = "FocusLedger · phone pickup paused 15s grace\nReturn to study or this becomes leakage."
            setTextColor(Color.WHITE)
            textSize = 13f
            setBackgroundColor(Color.parseColor("#E60B0D10"))
            setPadding(36, 24, 36, 24)
            setOnClickListener { finishLeak(); removeOverlay() }
        }
        val params = WindowManager.LayoutParams(
            WindowManager.LayoutParams.MATCH_PARENT,
            WindowManager.LayoutParams.WRAP_CONTENT,
            if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.O) WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY else WindowManager.LayoutParams.TYPE_PHONE,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL,
            PixelFormat.TRANSLUCENT
        ).apply { gravity = Gravity.BOTTOM }
        windowManager.addView(view, params)
        overlay = view
    }

    private fun removeOverlay() {
        overlay?.let { runCatching { windowManager.removeView(it) } }
        overlay = null
    }

    private fun createChannel() {
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(NotificationChannel(CHANNEL_ID, "FocusLedger sentinel", NotificationManager.IMPORTANCE_LOW))
    }

    private fun notification(text: String): Notification {
        val intent = Intent(this, MainActivity::class.java)
        val pending = PendingIntent.getActivity(this, 0, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        return Notification.Builder(this, CHANNEL_ID)
            .setContentTitle("FocusLedger")
            .setContentText(text)
            .setSmallIcon(R.drawable.ic_launcher)
            .setContentIntent(pending)
            .setOngoing(true)
            .build()
    }

    private fun updateNotification(text: String) {
        getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, notification(text))
    }

    companion object {
        private const val CHANNEL_ID = "focusledger_sentinel"
        private const val NOTIFICATION_ID = 4321
        fun start(context: Context) {
            val intent = Intent(context, SentinelService::class.java)
            runCatching { context.startForegroundService(intent) }
        }
    }
}

class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val store = LedgerStore(context)
        if (store.onboarded && UsageStatsCollector(context).hasAccess()) {
            SentinelService.start(context)
        }
    }
}
