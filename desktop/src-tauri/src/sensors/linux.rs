//! Linux development fallback. Linux is not a shipped tracking target; this
//! reader lets the daemon run for UI work on a developer machine.

use super::{now_utc_ms, parse_window_title, Browser, SensorError, WindowObservation};

fn run(command: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(command)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub fn read_active_window() -> Result<WindowObservation, SensorError> {
    // Try xdotool on X11 (and XWayland).
    let window_id = run("xdotool", &["getactivewindow"]).ok_or(SensorError::NoActiveWindow)?;
    let title = run("xdotool", &["getwindowname", &window_id]).unwrap_or_default();
    let pid = run("xdotool", &["getwindowpid", &window_id]);
    let (app_name, app_id) = match pid {
        Some(pid) => {
            let comm = std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| format!("pid-{pid}"));
            let exe = std::fs::read_link(format!("/proc/{pid}/exe"))
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| comm.clone());
            (comm, exe)
        }
        None => ("Unknown".to_string(), "unknown".to_string()),
    };
    let browser = Browser::detect(&app_name).or_else(|| Browser::detect(&app_id));
    let (clean_title, url) = parse_window_title(&title, browser);
    Ok(WindowObservation {
        observed_utc_ms: now_utc_ms(),
        app_name,
        app_id,
        window_title: if clean_title.is_empty() {
            title
        } else {
            clean_title
        },
        url,
        browser: browser.map(|b| b.as_str().to_string()),
        source: "linux_dev".into(),
    })
}

pub fn seconds_since_last_input() -> u64 {
    // xprintidle is optional on minimal installs.
    run("xprintidle", &[])
        .and_then(|out| out.parse::<u64>().ok())
        .map(|ms| ms / 1000)
        .unwrap_or(0)
}
