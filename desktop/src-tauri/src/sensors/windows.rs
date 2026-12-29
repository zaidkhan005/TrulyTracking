//! Windows UI Automation window/URL reader (`windows-rs`).
//!
//! Finds the focused browser's address-bar edit control across Edge, Chrome,
//! Firefox, Opera, Brave, Vivaldi, and Arc, including InPrivate windows. The
//! address bar reading is ignored while that edit control has keyboard focus,
//! which avoids half-typed URLs. Missing schemes are completed with `https://`.

use windows::core::PWSTR;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationValuePattern,
    TreeScope_Descendants, UIA_ControlTypePropertyId, UIA_EditControlTypeId, UIA_ValuePatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VK_MEDIA_PLAY_PAUSE, VK_MENU, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
};

use super::{
    normalize_observed_url, now_utc_ms, parse_window_title, Browser, SensorError, WindowObservation,
};

pub fn is_address_bar_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("address")
        || lower.contains("omnibox")
        || lower.contains("search or enter")
        || lower.contains("enter web address")
        || lower.contains("search with google")
        || lower.contains("enter url")
}

struct ForegroundInfo {
    hwnd: windows::Win32::Foundation::HWND,
    pid: u32,
    title: String,
    exe_name: String,
    exe_path: String,
}

fn foreground_info() -> Result<ForegroundInfo, SensorError> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return Err(SensorError::NoActiveWindow);
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let mut title_buffer = [0u16; 1024];
        let title_len = GetWindowTextW(hwnd, &mut title_buffer);
        let title = if title_len > 0 {
            String::from_utf16_lossy(&title_buffer[..title_len as usize])
        } else {
            String::new()
        };
        let (exe_name, exe_path) = if pid != 0 {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
                .map_err(|e| SensorError::Helper(format!("OpenProcess: {e}")))?;
            let mut path_buffer = [0u16; 2048];
            let mut length = path_buffer.len() as u32;
            let result = QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_FORMAT(0),
                PWSTR(path_buffer.as_mut_ptr()),
                &mut length,
            );
            let _ = CloseHandle(handle);
            if result.is_ok() && length > 0 {
                let path = String::from_utf16_lossy(&path_buffer[..length as usize]);
                let name = std::path::Path::new(&path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("unknown.exe")
                    .to_string();
                (name, path)
            } else {
                (format!("pid-{pid}"), String::new())
            }
        } else {
            ("unknown.exe".into(), String::new())
        };
        Ok(ForegroundInfo {
            hwnd,
            pid,
            title,
            exe_name,
            exe_path,
        })
    }
}

fn focused_address_value(
    automation: &IUIAutomation,
    hwnd: windows::Win32::Foundation::HWND,
) -> Option<String> {
    unsafe {
        let root: IUIAutomationElement = automation.ElementFromHandle(hwnd).ok()?;
        let condition = automation
            .CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_EditControlTypeId.0),
            )
            .ok()?;
        let edits = root.FindAll(TreeScope_Descendants, &condition).ok()?;
        let count = edits.Length().ok()?;
        for index in 0..count {
            let Ok(element) = edits.GetElement(index) else {
                continue;
            };
            let name = element
                .CurrentName()
                .map(|value| value.to_string())
                .unwrap_or_default();
            if !is_address_bar_name(&name) {
                continue;
            }
            // While the address bar is being edited the value is half-typed.
            let has_focus = element
                .CurrentHasKeyboardFocus()
                .map(|value| value.as_bool())
                .unwrap_or(false);
            if has_focus {
                continue;
            }
            let Ok(pattern) =
                element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            else {
                continue;
            };
            let Ok(value) = pattern.CurrentValue() else {
                continue;
            };
            let value = value.to_string();
            // Chromium and Firefox leave the edit empty when the omnibox shows
            // only placeholder text.
            if let Some(url) = normalize_observed_url(&value) {
                return Some(url);
            }
        }
    }
    None
}

fn is_browser_process(exe_name: &str) -> bool {
    let lower = exe_name.to_lowercase();
    [
        "chrome.exe",
        "msedge.exe",
        "firefox.exe",
        "opera.exe",
        "brave.exe",
        "vivaldi.exe",
        "arc.exe",
        "zen.exe",
        "chromium.exe",
        "launcher.exe", // Opera's current executable name
    ]
    .iter()
    .any(|needle| lower == *needle || lower.contains(needle.trim_end_matches(".exe")))
}

pub fn read_active_window() -> Result<WindowObservation, SensorError> {
    let info = foreground_info()?;
    let browser = Browser::detect(&info.exe_name);
    let mut url = None;
    if browser.is_some() || is_browser_process(&info.exe_name) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if let Ok(automation) =
                CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            {
                url = focused_address_value(&automation, info.hwnd);
            }
        }
    }
    let detected_browser = browser.or_else(|| Browser::detect(&info.title));
    let (clean_title, title_url) = parse_window_title(&info.title, detected_browser);
    if url.is_none() {
        url = title_url;
    }
    let app_name = detected_browser
        .map(|b| b.as_str().to_string())
        .unwrap_or_else(|| info.exe_name.clone());
    Ok(WindowObservation {
        observed_utc_ms: now_utc_ms(),
        app_name,
        app_id: if info.pid != 0 {
            format!("pid:{}:{}", info.pid, info.exe_name)
        } else {
            info.exe_path
        },
        window_title: if clean_title.is_empty() {
            info.title
        } else {
            clean_title
        },
        url,
        browser: detected_browser.map(|b| b.as_str().to_string()),
        source: "windows_uia".into(),
    })
}

/// Media-pause the original tab and switch away. This is the Windows half of
/// the YouTube rescue hand-off to the local Clean Player.
pub fn pause_media_and_switch(_browser: Option<Browser>) -> Result<bool, SensorError> {
    unsafe {
        // Media Play/Pause key.
        keybd_event(VK_MEDIA_PLAY_PAUSE.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
        keybd_event(VK_MEDIA_PLAY_PAUSE.0 as u8, 0, KEYEVENTF_KEYUP, 0);
        // Alt+Tab to the previous window (normally the FocusLedger Clean Player).
        keybd_event(VK_MENU.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
        keybd_event(VK_TAB.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
        keybd_event(VK_TAB.0 as u8, 0, KEYEVENTF_KEYUP, 0);
        keybd_event(VK_MENU.0 as u8, 0, KEYEVENTF_KEYUP, 0);
    }
    Ok(true)
}

/// Seconds since the last keyboard or mouse input anywhere in the session.
pub fn seconds_since_last_input() -> u64 {
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    unsafe {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if GetLastInputInfo(&mut info).as_bool() {
            let now = GetTickCount();
            let elapsed_ms = now.wrapping_sub(info.dwTime);
            u64::from(elapsed_ms / 1000)
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_address_bar_names_for_all_major_browsers() {
        for name in [
            "Address and search bar",
            "Search or enter address",
            "Search with Google or enter address",
            "Enter URL",
            "Omnibox",
        ] {
            assert!(is_address_bar_name(name), "{name}");
        }
        assert!(!is_address_bar_name("Search the web"));
    }

    #[test]
    fn recognizes_required_browser_processes() {
        for exe in [
            "chrome.exe",
            "msedge.exe",
            "firefox.exe",
            "opera.exe",
            "brave.exe",
            "vivaldi.exe",
            "arc.exe",
            "zen.exe",
        ] {
            assert!(is_browser_process(exe), "{exe}");
        }
        assert!(!is_browser_process("notepad.exe"));
        assert!(!is_browser_process("code.exe"));
    }
}
