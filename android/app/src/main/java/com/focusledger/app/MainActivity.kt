package com.focusledger.app

import android.Manifest
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.work.WorkManager
import com.focusledger.app.backup.BackupManager
import com.focusledger.app.data.ApiClient
import com.focusledger.app.data.LedgerStore
import com.focusledger.app.service.SentinelService
import com.focusledger.app.service.WorkerSchedule
import com.focusledger.app.usage.UsageStatsCollector
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject

private val Bg = Color(0xFF0B0D10)
private val Panel = Color(0xFF13161C)
private val Line = Color(0xFF1F242E)
private val Focus = Color(0xFF10B981)
private val Coral = Color(0xFFF97316)
private val Muted = Color(0xFF8B95A5)
private val Ink = Color(0xFFE5E7EB)

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent { MaterialTheme(colorScheme = darkColorScheme(primary = Focus, background = Bg, surface = Panel)) { FocusLedgerApp() } }
    }
}

@Composable
private fun FocusLedgerApp() {
    val context = LocalContext.current
    val store = remember { LedgerStore(context) }
    var onboarded by remember { mutableStateOf(store.onboarded) }
    var permissionsTick by remember { mutableStateOf(0) }
    val lifecycleOwner = LocalLifecycleOwner.current
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event -> if (event == Lifecycle.Event.ON_RESUME) permissionsTick++ }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }
    LaunchedEffect(onboarded) {
        if (onboarded) {
            WorkerSchedule.ensureScheduled(context)
            if (UsageStatsCollector(context).hasAccess()) SentinelService.start(context)
        }
    }
    Surface(color = Bg, modifier = Modifier.fillMaxSize()) {
        when {
            !onboarded -> OnboardingScreen(store) { onboarded = true }
            else -> {
                val usage = remember(permissionsTick) { UsageStatsCollector(context).hasAccess() }
                val overlay = remember(permissionsTick) { Settings.canDrawOverlays(context) }
                val notifications = remember(permissionsTick) { notificationGranted(context) }
                val battery = remember(permissionsTick) { batteryExempt(context) }
                if (usage && overlay && notifications && battery) {
                    DashboardScreen(store)
                } else {
                    GateScreen(store, usage, overlay, notifications, battery, onRecheck = { permissionsTick++ })
                }
            }
        }
    }
}

private fun notificationGranted(context: Context): Boolean =
    if (Build.VERSION.SDK_INT >= 33) context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == android.content.pm.PackageManager.PERMISSION_GRANTED
    else true

private fun batteryExempt(context: Context): Boolean {
    val pm = context.getSystemService(Context.POWER_SERVICE) as android.os.PowerManager
    return pm.isIgnoringBatteryOptimizations(context.packageName)
}

@Composable
private fun OnboardingScreen(store: LedgerStore, onDone: () -> Unit) {
    val context = LocalContext.current
    var returning by remember { mutableStateOf<Boolean?>(null) }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri: Uri? ->
        if (uri != null) {
            runCatching {
                context.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            }
            store.backupTreeUri = uri.toString()
            returning = false
        }
    }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(24.dp), verticalArrangement = Arrangement.Center) {
        Text("FocusLedger", color = Focus, fontWeight = FontWeight.Bold, fontSize = 28.sp)
        Spacer(Modifier.height(16.dp))
        if (returning == null) {
            Text("Have you used FocusLedger before?", color = Ink, fontSize = 22.sp, fontWeight = FontWeight.Bold)
            Spacer(Modifier.height(10.dp))
            Text("If yes, choose the folder that holds your FocusLedger CSV backups. We look only inside that folder and only at focusledger_*.csv files.", color = Muted, fontSize = 14.sp)
            Spacer(Modifier.height(20.dp))
            Button(onClick = { picker.launch(null) }, modifier = Modifier.fillMaxWidth(), colors = ButtonDefaults.buttonColors(containerColor = Focus, contentColor = Color(0xFF04130D))) { Text("Yes, I've used it before") }
            Spacer(Modifier.height(10.dp))
            OutlinedButton(onClick = {
                store.onboarded = true
                onDone()
            }, modifier = Modifier.fillMaxWidth()) { Text("No, I'm new") }
        } else {
            Text("Backup folder selected", color = Ink, fontSize = 20.sp, fontWeight = FontWeight.Bold)
            Spacer(Modifier.height(8.dp))
            Text("FocusLedger will use it for daily CSV backups and for restoring your ledger. You can restore from it right after pairing your desktop.", color = Muted)
            Spacer(Modifier.height(18.dp))
            Button(onClick = {
                store.onboarded = true
                onDone()
            }, modifier = Modifier.fillMaxWidth(), colors = ButtonDefaults.buttonColors(containerColor = Focus, contentColor = Color(0xFF04130D))) { Text("Continue") }
        }
        Spacer(Modifier.height(20.dp))
        Text("Privacy pledge: nothing leaves this device except CSV backups you choose, or HMAC-signed sync to your own paired desktop over local Wi-Fi or Tailscale. No account. No ads. No telemetry.", color = Muted, fontSize = 12.sp)
    }
}

@Composable
private fun GateCard(title: String, granted: Boolean, why: String, privacy: String, actionLabel: String, onAction: () -> Unit) {
    Column(Modifier.fillMaxWidth().padding(vertical = 6.dp).background(Panel, RoundedCornerShape(16.dp)).padding(16.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(title, color = Ink, fontWeight = FontWeight.Bold, modifier = Modifier.weight(1f))
            Text(if (granted) "Granted" else "Needed", color = if (granted) Focus else Coral, fontSize = 12.sp, fontWeight = FontWeight.Bold)
        }
        Spacer(Modifier.height(8.dp))
        Text("WHY IT'S NEEDED", color = Focus, fontSize = 10.sp, fontWeight = FontWeight.Bold, letterSpacing = 1.sp)
        Text(why, color = Muted, fontSize = 13.sp)
        Spacer(Modifier.height(6.dp))
        Text("PRIVACY GUARANTEE", color = Focus, fontSize = 10.sp, fontWeight = FontWeight.Bold, letterSpacing = 1.sp)
        Text(privacy, color = Muted, fontSize = 13.sp)
        if (!granted) {
            Spacer(Modifier.height(10.dp))
            Button(onClick = onAction, modifier = Modifier.fillMaxWidth()) { Text(actionLabel) }
        }
    }
}

@Composable
private fun GateScreen(store: LedgerStore, usage: Boolean, overlay: Boolean, notifications: Boolean, battery: Boolean, onRecheck: () -> Unit) {
    val context = LocalContext.current
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri: Uri? ->
        if (uri != null) {
            runCatching { context.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION) }
            store.backupTreeUri = uri.toString()
        }
    }
    val notificationPerm = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { onRecheck() }
    var emergency by remember { mutableStateOf<String?>(null) }

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(20.dp)) {
        Text("Permissions & Privacy", color = Ink, fontSize = 24.sp, fontWeight = FontWeight.Bold)
        Text("Tracking stays off until every card is granted. Every card explains why it is needed before Android asks.", color = Muted, fontSize = 13.sp)
        Spacer(Modifier.height(12.dp))
        GateCard(
            "Usage Access", usage,
            "Read which app is in the foreground while a desktop study block is active. This powers phone-leakage detection and the WorkManager backfill.",
            "On-device only. Event-level queries stay in local SQLite and sync only to your own paired desktop. No keystrokes, no screen content, no messages.",
            "Open Usage Access settings"
        ) { context.startActivity(Intent(Settings.ACTION_USAGE_ACCESS_SETTINGS)); onRecheck() }
        GateCard(
            "Display over other apps", overlay,
            "Show a small 15-second grace strip at the bottom of the screen when you pick up your phone during an active study block.",
            "The strip is drawn by FocusLedger itself and cannot read what other apps show. If you revoke it, FocusLedger stops deducting immediately.",
            "Open overlay settings"
        ) { context.startActivity(Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:${context.packageName}"))); onRecheck() }
        GateCard(
            "Notifications", notifications,
            "Keep the always-visible study companion notification and allow the anti-burnout reminder.",
            "FocusLedger sends no marketing. Notifications are generated on this device only.",
            "Allow notifications"
        ) {
            if (Build.VERSION.SDK_INT >= 33) notificationPerm.launch(Manifest.permission.POST_NOTIFICATIONS) else onRecheck()
        }
        GateCard(
            "Ignore battery optimization", battery,
            "Keep the sentinel alive during a study block so a phone pickup is not missed when the screen turns off.",
            "No background network scanning. The sentinel only checks the foreground app while your desktop reports an active study block.",
            "Open battery settings"
        ) {
            runCatching { context.startActivity(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:${context.packageName}"))) }
            onRecheck()
        }
        Spacer(Modifier.height(8.dp))
        Text("OEM autostart: if your phone is Xiaomi, Huawei, Oppo, Vivo, or Samsung, also allow FocusLedger to start automatically after reboot or swiping the app away. The boot receiver is already registered.", color = Muted, fontSize = 12.sp)
        Spacer(Modifier.height(14.dp))
        OutlinedButton(onClick = { onRecheck() }, modifier = Modifier.fillMaxWidth()) { Text("Check Again") }
        Spacer(Modifier.height(8.dp))
        TextButton(onClick = {
            try {
                val uri = store.backupTreeUri?.let(Uri::parse) ?: run { picker.launch(null); return@TextButton }
                val manager = BackupManager(context)
                manager.writeBackup(store, uri)
                emergency = "Emergency CSV backup saved to FocusLedger Backups."
            } catch (e: Exception) {
                emergency = e.message ?: "Choose a backup folder first."
            }
        }, modifier = Modifier.fillMaxWidth()) { Text("Emergency CSV backup (works without permissions)", color = Focus) }
        emergency?.let { Text(it, color = Muted, fontSize = 12.sp) }
    }
}

@Composable
private fun DashboardScreen(store: LedgerStore) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var message by remember { mutableStateOf("Local ledger ready.") }
    var busy by remember { mutableStateOf(false) }
    var paired by remember { mutableStateOf(store.isPaired()) }
    var pending by remember { mutableStateOf(store.pendingIntervals().size) }

    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri: Uri? ->
        if (uri != null) {
            runCatching { context.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION) }
            store.backupTreeUri = uri.toString()
            message = "Backup folder saved. Backups survive uninstalling FocusLedger."
        }
    }
    val scanner = rememberLauncherForActivityResult(ScanContract()) { result ->
        val contents = result.contents
        if (contents != null) {
            scope.launch {
                busy = true
                message = "Pairing with desktop…"
                try {
                    val qr = JSONObject(contents)
                    val response = withContext(Dispatchers.IO) { ApiClient(store, context.applicationContext).confirmPairing(qr, "${Build.MANUFACTURER} ${Build.MODEL}".trim()) }
                    paired = true
                    message = "Paired as ${response.optString("device_id", store.deviceId)}. The token is stored privately on this phone."
                    WorkerSchedule.ensureScheduled(context)
                } catch (e: Exception) {
                    message = e.message ?: "Pairing failed. Generate a fresh QR code on the desktop."
                } finally { busy = false }
            }
        }
    }
    val qrOptions = remember {
        ScanOptions().setDesiredBarcodeFormats(ScanOptions.QR_CODE).setPrompt("Scan the QR code shown on your desktop").setBeepEnabled(false).setOrientationLocked(true).setBarcodeImageEnabled(false)
    }

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(20.dp)) {
        Text("FocusLedger", color = Focus, fontSize = 26.sp, fontWeight = FontWeight.Bold)
        Text("Android companion · local-first honesty ledger", color = Muted, fontSize = 12.sp)
        Spacer(Modifier.height(16.dp))
        Column(Modifier.fillMaxWidth().background(Panel, RoundedCornerShape(16.dp)).padding(16.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Desktop link", color = Ink, fontWeight = FontWeight.Bold, modifier = Modifier.weight(1f))
                Text(if (paired) "Paired" else "Not paired", color = if (paired) Focus else Coral, fontWeight = FontWeight.Bold, fontSize = 12.sp)
            }
            Spacer(Modifier.height(6.dp))
            Text(if (paired) "Signed requests go only to your paired desktop over local Wi-Fi or Tailscale." else "Pair once with a QR code from the desktop's Pair a phone dialog.", color = Muted, fontSize = 13.sp)
            Spacer(Modifier.height(10.dp))
            Button(onClick = { scanner.launch(qrOptions) }, enabled = !busy, modifier = Modifier.fillMaxWidth()) { Text(if (paired) "Pair a new desktop" else "Scan pairing QR code") }
        }
        Spacer(Modifier.height(10.dp))
        Column(Modifier.fillMaxWidth().background(Panel, RoundedCornerShape(16.dp)).padding(16.dp)) {
            Text("Ledger & backup", color = Ink, fontWeight = FontWeight.Bold)
            Spacer(Modifier.height(6.dp))
            Text("$pending phone intervals waiting to sync. Backups are pure CSV in Documents/FocusLedger Backups/YYYY-MM-DD via the system folder picker.", color = Muted, fontSize = 13.sp)
            Spacer(Modifier.height(10.dp))
            OutlinedButton(onClick = { picker.launch(null) }, modifier = Modifier.fillMaxWidth()) { Text("Choose backup folder") }
            Spacer(Modifier.height(8.dp))
            Button(onClick = {
                scope.launch {
                    busy = true
                    try {
                        val path = withContext(Dispatchers.IO) { BackupManager(context).writeBackup(store) }
                        message = "Backup written to $path. The folder is outside the app sandbox."
                    } catch (e: Exception) { message = e.message ?: "Backup failed." }
                    finally { busy = false }
                }
            }, enabled = !busy, modifier = Modifier.fillMaxWidth()) { Text("Back up CSV now") }
            Spacer(Modifier.height(8.dp))
            OutlinedButton(onClick = {
                scope.launch {
                    busy = true
                    try {
                        val result = withContext(Dispatchers.IO) {
                            val files = BackupManager(context).localBundle(store)
                            val encoded = files.mapValues { (_, bytes) -> android.util.Base64.encodeToString(bytes, android.util.Base64.NO_WRAP) }
                            ApiClient(store, context.applicationContext).pushBackup(encoded)
                        }
                        message = "Restored to desktop with Smart Merge (${result.optInt("summaries_written", 0)} summaries recalculated)."
                    } catch (e: Exception) { message = e.message ?: "Restore needs a paired desktop." }
                    finally { busy = false }
                }
            }, enabled = !busy && paired, modifier = Modifier.fillMaxWidth()) { Text("Restore this phone's CSV to desktop") }
        }
        Spacer(Modifier.height(10.dp))
        Column(Modifier.fillMaxWidth().background(Panel, RoundedCornerShape(16.dp)).padding(16.dp)) {
            Text("Phone sentinel", color = Ink, fontWeight = FontWeight.Bold)
            Spacer(Modifier.height(6.dp))
            val usage = remember { UsageStatsCollector(context).hasAccess() }
            Text("Usage Access: ${if (usage) "granted" else "revoked — tracking is paused"}. During an active desktop study block, distracting apps get a 15-second grace strip; only time beyond grace becomes phone leakage. Glances never deduct.", color = Muted, fontSize = 13.sp)
            Spacer(Modifier.height(10.dp))
            Button(onClick = {
                WorkerSchedule.backupNow(context)
                WorkerSchedule.ensureScheduled(context)
                if (UsageStatsCollector(context).hasAccess()) {
                    SentinelService.start(context)
                    message = "Sentinel and 15-minute backfill scheduled."
                } else {
                    message = "Usage Access is missing. Grant it in system settings before tracking."
                }
            }, modifier = Modifier.fillMaxWidth()) { Text("Start sentinel & schedule backfill") }
        }
        Spacer(Modifier.height(12.dp))
        Text(message, color = Ink, fontSize = 13.sp)
        Spacer(Modifier.height(6.dp))
        Text("pending batches refresh automatically", color = Color.Transparent, fontSize = 1.sp)
    }
    LaunchedEffect(Unit) {
        while (true) {
            pending = store.pendingIntervals().size
            delay(5_000)
            WorkManager.getInstance(context).getWorkInfosForUniqueWork("focusledger-backup")
        }
    }
}
