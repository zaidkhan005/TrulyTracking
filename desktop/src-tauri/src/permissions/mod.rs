//! Hard, explain-first permission gate and runtime watchdog.
//!
//! Tracking is allowed only when every requirement for the current platform is
//! granted. Each requirement carries its "Why It's Needed" and privacy promise
//! so the UI can never fire a cold OS dialog.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PermissionError {
    #[error("permission {0:?} is not required on this platform")]
    NotRequired(PermissionId),
    #[error("failed to run permission helper: {0}")]
    Helper(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Macos,
    Windows,
    Linux,
    Android,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::Macos
        } else if cfg!(target_os = "windows") {
            Platform::Windows
        } else {
            Platform::Linux
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Platform::Macos => "macos",
            Platform::Windows => "windows",
            Platform::Linux => "linux",
            Platform::Android => "android",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionId {
    Accessibility,
    ScreenRecording,
    Camera,
    StartupNotifications,
    UsageAccess,
    DisplayOverOtherApps,
    UnrestrictedBattery,
    Notifications,
    InstallUnknownApps,
}

impl PermissionId {
    pub fn as_str(self) -> &'static str {
        match self {
            PermissionId::Accessibility => "accessibility",
            PermissionId::ScreenRecording => "screen_recording",
            PermissionId::Camera => "camera",
            PermissionId::StartupNotifications => "startup_notifications",
            PermissionId::UsageAccess => "usage_access",
            PermissionId::DisplayOverOtherApps => "display_over_other_apps",
            PermissionId::UnrestrictedBattery => "unrestricted_battery",
            PermissionId::Notifications => "notifications",
            PermissionId::InstallUnknownApps => "install_unknown_apps",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionRequirement {
    pub id: PermissionId,
    pub title: String,
    /// Shown on the card before any OS prompt.
    pub why_needed: String,
    /// Shown on the card before any OS prompt.
    pub privacy_promise: String,
    pub granted: bool,
    pub needs_relaunch: bool,
    pub action_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionReport {
    pub platform: Platform,
    pub requirements: Vec<PermissionRequirement>,
    pub all_granted: bool,
    pub tracking_allowed: bool,
    pub checked_utc_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchdogEvent {
    pub revoked: Vec<PermissionId>,
    pub restored: Vec<PermissionId>,
    pub tracking_paused: bool,
    pub gate_locked: bool,
}

struct Spec {
    id: PermissionId,
    title: &'static str,
    why: &'static str,
    privacy: &'static str,
    action: &'static str,
}

fn specs(platform: Platform) -> Vec<Spec> {
    match platform {
        Platform::Macos => vec![
            Spec {
                id: PermissionId::Accessibility,
                title: "Accessibility / Window Access",
                why: "Reads the active app, window title, and browser URL so study time is counted without browser extensions. This is also used to close a rescued YouTube tab.",
                privacy: "FocusLedger never captures keystrokes, passwords, form fields, or clipboard contents.",
                action: "Open Accessibility Settings",
            },
            Spec {
                id: PermissionId::ScreenRecording,
                title: "Screen Recording",
                why: "Lets macOS expose plain-text window and tab titles through Accessibility. This closes the gaps that other trackers label 'Unverified Browser Time'.",
                privacy: "FocusLedger never takes screenshots, records video, or stores pixels from this permission. It reads text attributes only.",
                action: "Grant Screen Recording",
            },
            Spec {
                id: PermissionId::Camera,
                title: "Camera Access",
                why: "Checks whether a person is at the desk during idle-gated study blocks, so away breaks are honest and automatic.",
                privacy: "The camera is OFF while you type or use the mouse. Frames stay in RAM, are never written to disk, and are dropped immediately after the torso check.",
                action: "Grant Camera Access",
            },
            Spec {
                id: PermissionId::StartupNotifications,
                title: "Run at Login & Notifications",
                why: "Starts the silent sensor at login and shows the small corner classification and break pills.",
                privacy: "The login agent runs only FocusLedger. Notifications contain no window titles, URLs, or personal text.",
                action: "Enable Login Agent",
            },
        ],
        Platform::Windows => vec![
            Spec {
                id: PermissionId::Accessibility,
                title: "Window Access",
                why: "Reads the active app, window title, and browser URL through Windows UI Automation, without any browser extension.",
                privacy: "FocusLedger never captures keystrokes, passwords, form fields, or clipboard contents.",
                action: "Verify Window Access",
            },
            Spec {
                id: PermissionId::Camera,
                title: "Camera Access",
                why: "Checks whether a person is at the desk during idle-gated study blocks, so away breaks are honest and automatic.",
                privacy: "The camera is OFF while you type or use the mouse. Frames stay in RAM, are never written to disk, and are dropped immediately after the torso check.",
                action: "Grant Camera Access",
            },
            Spec {
                id: PermissionId::StartupNotifications,
                title: "Run at Login & Notifications",
                why: "Starts the silent sensor at login and shows the small corner classification and break pills.",
                privacy: "The startup task runs only FocusLedger. Notifications contain no window titles, URLs, or personal text.",
                action: "Enable Startup & Notifications",
            },
        ],
        Platform::Android => vec![
            Spec {
                id: PermissionId::UsageAccess,
                title: "Usage Access",
                why: "Tracks the foreground app and backfills exact phone usage from Android's own UsageStats history.",
                privacy: "Usage events stay in the local FocusLedger database and sync only to your paired desktop or your own Drive backup folder.",
                action: "Open Usage Access",
            },
            Spec {
                id: PermissionId::DisplayOverOtherApps,
                title: "Display Over Other Apps",
                why: "Shows the slim top grace countdown and live deduction strip while you use other apps.",
                privacy: "The strip only shows time. It never reads or overlays the content of other apps.",
                action: "Allow Display Over Other Apps",
            },
            Spec {
                id: PermissionId::UnrestrictedBattery,
                title: "Unrestricted Battery + Autostart",
                why: "Keeps the event-driven sensor alive after reboot and prevents your phone maker from killing it.",
                privacy: "The sensor is event-driven and does not poll while the screen is off. It uses no location, microphone, or contacts.",
                action: "Disable Battery Restrictions",
            },
            Spec {
                id: PermissionId::Notifications,
                title: "Notifications",
                why: "Keeps exactly one minimized, silent 'Focus Sensor: Armed' row visible.",
                privacy: "No notification contains app names you used or any personal content.",
                action: "Allow Notifications",
            },
            Spec {
                id: PermissionId::InstallUnknownApps,
                title: "Install Unknown Apps",
                why: "Lets FocusLedger install its own signed GitHub update in place, without uninstalling or losing data.",
                privacy: "Only the permanent-key signed FocusLedger APK from the official GitHub release is accepted.",
                action: "Allow App Installs",
            },
        ],
        Platform::Linux => vec![Spec {
            id: PermissionId::Accessibility,
            title: "Development Permissions",
            why: "Linux is a development preview target. Shipped builds target macOS, Windows, and Android.",
            privacy: "Set FOCUSLEDGER_DEV_BYPASS_PERMISSIONS=1 only for local UI preview. No real OS tracking is enabled by that flag.",
            action: "Check Again",
        }],
    }
}

fn dev_bypass() -> bool {
    cfg!(debug_assertions)
        && std::env::var("FOCUSLEDGER_DEV_BYPASS_PERMISSIONS")
            .ok()
            .as_deref()
            == Some("1")
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn platform_specs(platform: Platform) -> Vec<PermissionId> {
    specs(platform).into_iter().map(|spec| spec.id).collect()
}

/// Build the report from observed grant state. This function is pure so the
/// gate and watchdog can be exhaustively tested without OS dialogs.
pub fn evaluate(platform: Platform, grants: &BTreeMap<PermissionId, bool>) -> PermissionReport {
    let requirements: Vec<PermissionRequirement> = specs(platform)
        .into_iter()
        .map(|spec| {
            let granted = grants.get(&spec.id).copied().unwrap_or(false);
            let needs_relaunch =
                cfg!(target_os = "macos") && spec.id == PermissionId::ScreenRecording && granted;
            PermissionRequirement {
                id: spec.id,
                title: spec.title.to_string(),
                why_needed: spec.why.to_string(),
                privacy_promise: spec.privacy.to_string(),
                granted,
                needs_relaunch,
                action_label: spec.action.to_string(),
            }
        })
        .collect();
    let all_granted = requirements.iter().all(|req| req.granted);
    PermissionReport {
        platform,
        requirements,
        all_granted,
        tracking_allowed: all_granted,
        checked_utc_ms: now_ms(),
    }
}

/// Live permission check. Polled when the app regains focus and after wake.
pub fn check_permissions() -> PermissionReport {
    let platform = Platform::current();
    let mut grants = BTreeMap::new();
    for id in platform_specs(platform) {
        let granted = if dev_bypass() {
            true
        } else {
            check_grant(platform, id)
        };
        grants.insert(id, granted);
    }
    evaluate(platform, &grants)
}

/// Compare two reports and report revocations. A revoked permission pauses
/// tracking and locks the UI back onto the gatekeeper.
pub fn watchdog_event(previous: &PermissionReport, next: &PermissionReport) -> WatchdogEvent {
    let before: BTreeMap<PermissionId, bool> = previous
        .requirements
        .iter()
        .map(|req| (req.id, req.granted))
        .collect();
    let after: BTreeMap<PermissionId, bool> = next
        .requirements
        .iter()
        .map(|req| (req.id, req.granted))
        .collect();
    let mut revoked = Vec::new();
    let mut restored = Vec::new();
    for (id, was) in &before {
        let now = after.get(id).copied().unwrap_or(false);
        if *was && !now {
            revoked.push(*id);
        } else if !*was && now {
            restored.push(*id);
        }
    }
    revoked.sort();
    restored.sort();
    WatchdogEvent {
        tracking_paused: !next.tracking_allowed,
        gate_locked: !next.all_granted,
        revoked,
        restored,
    }
}

/// Trigger the OS prompt or open the exact settings pane for a requirement.
pub fn request_permission(id: PermissionId) -> Result<(), PermissionError> {
    let platform = Platform::current();
    if !platform_specs(platform).contains(&id) {
        return Err(PermissionError::NotRequired(id));
    }
    if dev_bypass() {
        return Ok(());
    }
    request_grant(platform, id)
}

/// Relaunch the process after macOS Screen Recording is granted.
pub fn relaunch() -> Result<(), PermissionError> {
    let exe = std::env::current_exe().map_err(|e| PermissionError::Helper(e.to_string()))?;
    std::process::Command::new(exe)
        .args(std::env::args().skip(1))
        .spawn()
        .map_err(|e| PermissionError::Helper(e.to_string()))?;
    std::process::exit(0);
}

// ----------------------------------------------------------------------
// macOS implementation
// ----------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use std::path::PathBuf;

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }

    fn run_osascript(args: &[&str]) -> Result<String, PermissionError> {
        let output = std::process::Command::new("/usr/bin/osascript")
            .args(args)
            .output()?;
        if !output.status.success() {
            return Err(PermissionError::Helper(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    fn launch_agent_path() -> PathBuf {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join("Library")
            .join("LaunchAgents")
            .join("com.focusledger.desktop.plist")
    }

    fn launch_agent_installed() -> bool {
        std::fs::read_to_string(launch_agent_path())
            .map(|text| text.contains("<key>KeepAlive</key>") && text.contains("<true/>"))
            .unwrap_or(false)
    }

    fn camera_status() -> bool {
        let script = "ObjC.import('AVFoundation'); $.AVCaptureDevice.authorizationStatusForMediaType($.AVMediaTypeVideo);";
        run_osascript(&["-l", "JavaScript", "-e", script])
            .map(|out| out.trim() == "3")
            .unwrap_or(false)
    }

    pub fn check(id: PermissionId) -> bool {
        match id {
            PermissionId::Accessibility => unsafe { AXIsProcessTrusted() },
            PermissionId::ScreenRecording => unsafe { CGPreflightScreenCaptureAccess() },
            PermissionId::Camera => camera_status(),
            PermissionId::StartupNotifications => launch_agent_installed(),
            _ => false,
        }
    }

    fn install_launch_agent() -> Result<(), PermissionError> {
        let exe = std::env::current_exe()?;
        let exe = exe
            .display()
            .to_string()
            .replace('&', "&amp;")
            .replace('<', "&lt;");
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\"><dict>\n\
<key>Label</key><string>com.focusledger.desktop</string>\n\
<key>ProgramArguments</key><array><string>{exe}</string><string>--headless</string></array>\n\
<key>RunAtLoad</key><true/>\n\
<key>KeepAlive</key><true/>\n\
<key>ProcessType</key><string>Interactive</string>\n\
<key>LimitLoadToSessionType</key><string>Aqua</string>\n\
</dict></plist>\n"
        );
        let path = launch_agent_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, plist)?;
        let _ = std::process::Command::new("/bin/launchctl")
            .args(["load", "-w", &path.display().to_string()])
            .output();
        Ok(())
    }

    fn open_pane(uri: &str) -> Result<(), PermissionError> {
        std::process::Command::new("/usr/bin/open")
            .arg(uri)
            .spawn()?;
        Ok(())
    }

    pub fn request(id: PermissionId) -> Result<(), PermissionError> {
        match id {
            PermissionId::Accessibility => open_pane(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
            ),
            PermissionId::ScreenRecording => {
                unsafe {
                    let _ = CGRequestScreenCaptureAccess();
                }
                open_pane(
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
                )
            }
            PermissionId::Camera => {
                let script = "ObjC.import('AVFoundation'); $.AVCaptureDevice.requestAccessForMediaTypeCompletionHandler($.AVMediaTypeVideo, function(granted){});";
                let _ = run_osascript(&["-l", "JavaScript", "-e", script]);
                open_pane("x-apple.systempreferences:com.apple.preference.security?Privacy_Camera")
            }
            PermissionId::StartupNotifications => {
                install_launch_agent()?;
                open_pane("x-apple.systempreferences:com.apple.Notifications-Settings.extension")
            }
            _ => Err(PermissionError::NotRequired(id)),
        }
    }
}

// ----------------------------------------------------------------------
// Windows implementation
// ----------------------------------------------------------------------

#[cfg(target_os = "windows")]
mod windows {
    use super::*;
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn reg_query(key: &str, value: Option<&str>) -> Option<String> {
        let mut cmd = std::process::Command::new("reg");
        cmd.args(["query", key]);
        if let Some(value) = value {
            cmd.args(["/v", value]);
        }
        cmd.creation_flags(CREATE_NO_WINDOW);
        let output = cmd.output().ok()?;
        if !output.status.success() {
            return None;
        }
        Some(String::from_utf8_lossy(&output.stdout).to_string())
    }

    fn camera_allowed() -> bool {
        reg_query(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\webcam",
            Some("Value"),
        )
        .map(|out| out.to_lowercase().contains("allow"))
        .unwrap_or(false)
    }

    fn startup_installed() -> bool {
        reg_query(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            Some("FocusLedger"),
        )
        .is_some()
    }

    fn notifications_allowed() -> bool {
        reg_query(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\PushNotifications",
            Some("ToastEnabled"),
        )
        .map(|out| out.contains("0x1"))
        .unwrap_or(true)
    }

    pub fn check(id: PermissionId) -> bool {
        match id {
            PermissionId::Accessibility => true, // UI Automation needs no user grant on Windows.
            PermissionId::Camera => camera_allowed(),
            PermissionId::StartupNotifications => startup_installed() && notifications_allowed(),
            _ => false,
        }
    }

    fn open_uri(uri: &str) -> Result<(), PermissionError> {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", uri])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        Ok(())
    }

    fn install_startup() -> Result<(), PermissionError> {
        let exe = std::env::current_exe()?;
        let value = format!("\"{}\" --headless", exe.display());
        let status = std::process::Command::new("reg")
            .args([
                "add",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                "FocusLedger",
                "/t",
                "REG_SZ",
                "/d",
                &value,
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        if !status.status.success() {
            return Err(PermissionError::Helper(
                "could not register startup task".into(),
            ));
        }
        Ok(())
    }

    pub fn request(id: PermissionId) -> Result<(), PermissionError> {
        match id {
            PermissionId::Accessibility => Ok(()),
            PermissionId::Camera => open_uri("ms-settings:privacy-webcam"),
            PermissionId::StartupNotifications => {
                install_startup()?;
                open_uri("ms-settings:notifications")
            }
            _ => Err(PermissionError::NotRequired(id)),
        }
    }
}

// ----------------------------------------------------------------------
// Linux development fallback
// ----------------------------------------------------------------------

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod linux {
    use super::*;

    pub fn check(_id: PermissionId) -> bool {
        false
    }

    pub fn request(id: PermissionId) -> Result<(), PermissionError> {
        Err(PermissionError::NotRequired(id))
    }
}

fn check_grant(platform: Platform, id: PermissionId) -> bool {
    match platform {
        Platform::Macos => {
            #[cfg(target_os = "macos")]
            {
                macos::check(id)
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = id;
                false
            }
        }
        Platform::Windows => {
            #[cfg(target_os = "windows")]
            {
                windows::check(id)
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = id;
                false
            }
        }
        _ => {
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                linux::check(id)
            }
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            {
                let _ = id;
                false
            }
        }
    }
}

fn request_grant(platform: Platform, id: PermissionId) -> Result<(), PermissionError> {
    match platform {
        Platform::Macos => {
            #[cfg(target_os = "macos")]
            {
                macos::request(id)
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = id;
                Err(PermissionError::NotRequired(id))
            }
        }
        Platform::Windows => {
            #[cfg(target_os = "windows")]
            {
                windows::request(id)
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = id;
                Err(PermissionError::NotRequired(id))
            }
        }
        _ => {
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                linux::request(id)
            }
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            {
                let _ = id;
                Err(PermissionError::NotRequired(id))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_requires_four_grants_and_locks_until_all_are_given() {
        let ids = platform_specs(Platform::Macos);
        assert_eq!(
            ids,
            vec![
                PermissionId::Accessibility,
                PermissionId::ScreenRecording,
                PermissionId::Camera,
                PermissionId::StartupNotifications
            ]
        );
        let mut grants: BTreeMap<_, _> = ids.iter().map(|id| (*id, true)).collect();
        grants.insert(PermissionId::Camera, false);
        let report = evaluate(Platform::Macos, &grants);
        assert!(!report.all_granted);
        assert!(!report.tracking_allowed);
        let camera = report
            .requirements
            .iter()
            .find(|r| r.id == PermissionId::Camera)
            .unwrap();
        assert!(camera.why_needed.contains("desk"));
        assert!(camera.privacy_promise.contains("never written to disk"));

        grants.insert(PermissionId::Camera, true);
        let report = evaluate(Platform::Macos, &grants);
        assert!(report.all_granted && report.tracking_allowed);
        // Every card is explain-first.
        assert!(report
            .requirements
            .iter()
            .all(|r| !r.why_needed.is_empty() && !r.privacy_promise.is_empty()));
    }

    #[test]
    fn windows_does_not_require_macos_screen_recording() {
        let ids = platform_specs(Platform::Windows);
        assert!(!ids.contains(&PermissionId::ScreenRecording));
        assert!(ids.contains(&PermissionId::Accessibility));
        assert!(ids.contains(&PermissionId::Camera));
        assert!(ids.contains(&PermissionId::StartupNotifications));
    }

    #[test]
    fn android_requires_all_five_grants() {
        let ids = platform_specs(Platform::Android);
        assert_eq!(ids.len(), 5);
        for id in [
            PermissionId::UsageAccess,
            PermissionId::DisplayOverOtherApps,
            PermissionId::UnrestrictedBattery,
            PermissionId::Notifications,
            PermissionId::InstallUnknownApps,
        ] {
            assert!(ids.contains(&id));
        }
    }

    #[test]
    fn watchdog_pauses_tracking_and_locks_gate_when_a_grant_is_revoked() {
        let ids = platform_specs(Platform::Macos);
        let all: BTreeMap<_, _> = ids.iter().map(|id| (*id, true)).collect();
        let previous = evaluate(Platform::Macos, &all);
        let mut revoked = all.clone();
        revoked.insert(PermissionId::Accessibility, false);
        let next = evaluate(Platform::Macos, &revoked);
        let event = watchdog_event(&previous, &next);
        assert_eq!(event.revoked, vec![PermissionId::Accessibility]);
        assert!(event.tracking_paused);
        assert!(event.gate_locked);
        assert!(event.restored.is_empty());

        let restored = evaluate(Platform::Macos, &all);
        let event = watchdog_event(&next, &restored);
        assert!(event.revoked.is_empty());
        assert_eq!(event.restored, vec![PermissionId::Accessibility]);
        assert!(!event.tracking_paused);
        assert!(!event.gate_locked);
    }

    #[test]
    fn unknown_or_empty_grant_map_cannot_unlock_the_gate() {
        let report = evaluate(Platform::Macos, &BTreeMap::new());
        assert!(!report.tracking_allowed);
        assert_eq!(report.requirements.len(), 4);
        assert!(report.requirements.iter().all(|r| !r.granted));
    }

    #[test]
    fn request_rejects_permissions_not_required_on_current_platform() {
        let current = Platform::current();
        let not_required = platform_specs(current)
            .into_iter()
            .find(|id| !platform_specs(current).contains(id));
        // Every spec on the platform is required, so test a known foreign ID.
        let foreign = if current == Platform::Macos {
            PermissionId::UsageAccess
        } else if current == Platform::Windows {
            PermissionId::ScreenRecording
        } else {
            PermissionId::InstallUnknownApps
        };
        assert!(not_required.is_none());
        assert!(matches!(
            request_permission(foreign),
            Err(PermissionError::NotRequired(_))
        ));
    }
}
