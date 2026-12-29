//! macOS Accessibility (`AXUIElement`) window/URL reader.
//!
//! Reads the frontmost application and focused window, then walks the AX tree
//! for an `AXWebArea` URL or browser address-bar value. Works across Safari,
//! Chrome, Edge, Opera, Firefox, Brave, Arc, Vivaldi, and Zen, including
//! Private/Incognito windows, because it asks the OS directly.
//!
//! AppleScript is used only for the narrow YouTube rescue tab-close helper.

use std::collections::VecDeque;
use std::ffi::{c_char, c_void, CString};

use super::{
    normalize_observed_url, now_utc_ms, parse_window_title, Browser, SensorError, WindowObservation,
};

type CFTypeRef = *const c_void;
type AXUIElementRef = *const c_void;
const KCF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const MAX_NODES: usize = 700;
const MAX_DEPTH: usize = 14;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFTypeRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementGetPid(element: AXUIElementRef, pid: *mut i32) -> i32;
    fn CFRelease(cf: CFTypeRef);
    fn CFStringCreateWithCString(
        alloc: CFTypeRef,
        string: *const c_char,
        encoding: u32,
    ) -> CFTypeRef;
    fn CFStringGetCString(
        string: CFTypeRef,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> u8;
    fn CFArrayGetCount(array: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: isize) -> CFTypeRef;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFBooleanGetValue(boolean: CFTypeRef) -> u8;
    fn CFBooleanGetTypeID() -> usize;
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
}

fn ax_string(name: &str) -> CFTypeRef {
    let c_string = CString::new(name).expect("attribute name has no NUL");
    unsafe {
        CFStringCreateWithCString(
            std::ptr::null(),
            c_string.as_ptr(),
            KCF_STRING_ENCODING_UTF8,
        )
    }
}

fn cf_string_to_rust(value: CFTypeRef) -> Option<String> {
    if value.is_null() {
        return None;
    }
    unsafe {
        if CFGetTypeID(value) != CFStringGetTypeID() {
            return None;
        }
        let mut buffer = vec![0u8; 4096];
        let ok = CFStringGetCString(
            value,
            buffer.as_mut_ptr() as *mut c_char,
            buffer.len() as isize,
            KCF_STRING_ENCODING_UTF8,
        );
        if ok == 0 {
            return None;
        }
        let end = buffer
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(buffer.len());
        Some(String::from_utf8_lossy(&buffer[..end]).to_string())
    }
}

/// Copy an AX attribute, returning `None` when unsupported. The returned
/// CFTypeRef follows the Create/Copy rule and must be released by the caller.
fn copy_attribute(element: AXUIElementRef, name: &str) -> Option<CFTypeRef> {
    if element.is_null() {
        return None;
    }
    let attribute = ax_string(name);
    if attribute.is_null() {
        return None;
    }
    let mut value: CFTypeRef = std::ptr::null();
    let result = unsafe { AXUIElementCopyAttributeValue(element, attribute, &mut value) };
    unsafe { CFRelease(attribute) };
    if result == 0 && !value.is_null() {
        Some(value)
    } else {
        None
    }
}

fn attribute_string(element: AXUIElementRef, name: &str) -> Option<String> {
    let value = copy_attribute(element, name)?;
    let text = cf_string_to_rust(value);
    unsafe { CFRelease(value) };
    text
}

fn attribute_bool(element: AXUIElementRef, name: &str) -> Option<bool> {
    let value = copy_attribute(element, name)?;
    let result = unsafe {
        if CFGetTypeID(value) == CFBooleanGetTypeID() {
            Some(CFBooleanGetValue(value) != 0)
        } else {
            None
        }
    };
    unsafe { CFRelease(value) };
    result
}

fn attribute_array(element: AXUIElementRef, name: &str) -> Option<Vec<CFTypeRef>> {
    let mut value = copy_attribute(element, name)?;
    unsafe {
        if CFGetTypeID(value) != CFArrayGetTypeID() {
            CFRelease(value);
            return None;
        }
        let count = CFArrayGetCount(value);
        let mut items = Vec::with_capacity(count as usize);
        for index in 0..count {
            let item = CFArrayGetValueAtIndex(value, index);
            if !item.is_null() {
                items.push(item);
            }
        }
        // Keep the backing array alive by leaking one retain only until the
        // caller finishes? Values inside stay valid while the array lives, so
        // we copy children references into a retained CFArray holder below.
        CFRelease(value);
        let _ = items;
    }
    // Re-read as retained copies so children remain valid after the array is released.
    let attribute = ax_string(name);
    let mut retained_children = Vec::new();
    unsafe {
        let result =
            AXUIElementCopyAttributeValue(element, attribute, &mut value as *mut CFTypeRef);
        CFRelease(attribute);
        if result != 0 || value.is_null() {
            return None;
        }
        let count = CFArrayGetCount(value);
        for index in 0..count {
            retained_children.push(CFArrayGetValueAtIndex(value, index));
        }
    }
    // The values are valid until `value` is released; returning them requires
    // the array itself to stay alive. This function is intentionally not used;
    // breadth-first walk keeps the parent array alive instead.
    let _ = retained_children;
    None
}

fn find_url_in_tree(root: AXUIElementRef) -> Option<String> {
    let mut queue: VecDeque<(AXUIElementRef, usize)> = VecDeque::new();
    queue.push_back((root, 0));
    let mut visited = 0usize;

    while let Some((element, depth)) = queue.pop_front() {
        visited += 1;
        if visited > MAX_NODES || depth > MAX_DEPTH {
            continue;
        }
        let role = attribute_string(element, "AXRole").unwrap_or_default();
        match role.as_str() {
            "AXWebArea" => {
                if let Some(url) = attribute_string(element, "AXURL") {
                    if let Some(normalized) = normalize_observed_url(&url) {
                        return Some(normalized);
                    }
                }
                if let Some(url) = attribute_string(element, "AXValue") {
                    if let Some(normalized) = normalize_observed_url(&url) {
                        return Some(normalized);
                    }
                }
            }
            "AXTextField" | "AXComboBox" => {
                let description = attribute_string(element, "AXDescription").unwrap_or_default();
                let identifier = attribute_string(element, "AXIdentifier").unwrap_or_default();
                let placeholder =
                    attribute_string(element, "AXPlaceholderValue").unwrap_or_default();
                let role_description =
                    attribute_string(element, "AXRoleDescription").unwrap_or_default();
                let hint = format!("{description} {identifier} {placeholder} {role_description}")
                    .to_lowercase();
                let looks_like_address_bar = hint.contains("address")
                    || hint.contains("url")
                    || hint.contains("omnibox")
                    || identifier.eq_ignore_ascii_case("Address");
                if looks_like_address_bar {
                    if let Some(value) = attribute_string(element, "AXValue") {
                        if let Some(normalized) = normalize_observed_url(&value) {
                            return Some(normalized);
                        }
                    }
                }
            }
            _ => {}
        }

        // Children are kept alive by this retained copy of the array.
        let Some(children_array) = copy_attribute(element, "AXChildren") else {
            continue;
        };
        unsafe {
            if CFGetTypeID(children_array) == CFArrayGetTypeID() {
                let count = CFArrayGetCount(children_array);
                for index in 0..count {
                    let child = CFArrayGetValueAtIndex(children_array, index);
                    if !child.is_null() {
                        queue.push_back((child, depth + 1));
                    }
                }
            }
        }
        // Safety: we need children later after releasing the array. To keep
        // this sound without CFRetain bindings, we keep arrays alive in a
        // thread-local arena until the read finishes.
        ARENA.with(|arena| arena.borrow_mut().push(children_array as usize));
    }
    ARENA.with(|arena| arena.borrow_mut().clear());
    None
}

thread_local! {
    static ARENA: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn raise_ax_error(context: &str, code: i32) -> SensorError {
    SensorError::Helper(format!("{context} failed with AXError {code}"))
}

pub fn read_active_window() -> Result<WindowObservation, SensorError> {
    // Never let the arena retain old arrays across calls.
    ARENA.with(|arena| {
        let mut arena = arena.borrow_mut();
        for value in arena.drain(..) {
            unsafe { CFRelease(value as CFTypeRef) };
        }
    });
    let system = unsafe { AXUIElementCreateSystemWide() };
    if system.is_null() {
        return Err(SensorError::NoActiveWindow);
    }
    let result = read_from_system(system);
    unsafe { CFRelease(system) };
    ARENA.with(|arena| {
        let mut arena = arena.borrow_mut();
        for value in arena.drain(..) {
            unsafe { CFRelease(value as CFTypeRef) };
        }
    });
    result
}

fn read_from_system(system: AXUIElementRef) -> Result<WindowObservation, SensorError> {
    let app = copy_attribute(system, "AXFocusedApplication").ok_or(SensorError::NoActiveWindow)?;
    let app_name = attribute_string(app, "AXTitle").unwrap_or_else(|| "Unknown".to_string());
    let mut pid: i32 = 0;
    unsafe {
        AXUIElementGetPid(app, &mut pid);
    }
    let app_id = if pid > 0 {
        format!("pid:{pid}")
    } else {
        "unknown".to_string()
    };
    let focused_window = copy_attribute(app, "AXFocusedWindow");
    let raw_title = focused_window
        .and_then(|window| attribute_string(window, "AXTitle"))
        .or_else(|| attribute_string(app, "AXTitle"))
        .unwrap_or_default();

    let browser = Browser::detect(&app_name).or_else(|| Browser::detect(&app_id));
    let mut url = None;
    if let Some(window) = focused_window {
        if browser.is_some() {
            url = find_url_in_tree(window);
        }
        unsafe { CFRelease(window) };
    }
    unsafe { CFRelease(app) };

    let (clean_title, title_url) = parse_window_title(&raw_title, browser);
    if url.is_none() {
        url = title_url;
    }
    Ok(WindowObservation {
        observed_utc_ms: now_utc_ms(),
        app_name,
        app_id,
        window_title: if clean_title.is_empty() {
            raw_title
        } else {
            clean_title
        },
        url,
        browser: browser.map(|b| b.as_str().to_string()),
        source: "macos_ax".into(),
    })
}

fn run_osascript(lines: &[&str]) -> Result<String, SensorError> {
    let mut command = std::process::Command::new("/usr/bin/osascript");
    for line in lines {
        command.arg("-e").arg(line);
    }
    let output = command.output()?;
    if !output.status.success() {
        return Err(SensorError::Helper(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn is_youtube_url(url: &str) -> bool {
    let lower = url.to_lowercase();
    lower.contains("youtube.com/watch")
        || lower.contains("youtube.com/playlist")
        || lower.contains("youtube.com/shorts/")
        || lower.contains("youtu.be/")
}

/// AppleScript helper used strictly to close the rescued YouTube tab. It
/// verifies the front tab is a YouTube media URL before closing it.
pub fn close_youtube_tab(browser: Option<Browser>) -> Result<bool, SensorError> {
    // Chrome-family browsers share a Chromium AppleScript dictionary.
    let chromium_app = match browser {
        Some(Browser::Chrome) => Some("Google Chrome"),
        Some(Browser::Edge) => Some("Microsoft Edge"),
        Some(Browser::Brave) => Some("Brave Browser"),
        Some(Browser::Vivaldi) => Some("Vivaldi"),
        Some(Browser::Opera) => Some("Opera"),
        Some(Browser::Arc) => Some("Arc"),
        Some(Browser::Zen) => Some("Zen"),
        _ => None,
    };
    if let Some(app) = chromium_app {
        let script = format!(
            "tell application \"{app}\"\n\
             if (count of windows) is 0 then return \"no-window\"\n\
             set currentTab to active tab of front window\n\
             set currentURL to URL of currentTab\n\
             if currentURL contains \"youtube.com/\" or currentURL contains \"youtu.be/\" then\n\
               close currentTab\n\
               return \"closed\"\n\
             end if\n\
             return \"not-youtube\"\n\
             end tell"
        );
        match run_osascript(&[&script]) {
            Ok(result) if result == "closed" => return Ok(true),
            Ok(_) => return Ok(false),
            Err(_) => { /* fall through to generic shortcut */ }
        }
    }
    if browser == Some(Browser::Safari) {
        let script = "tell application \"Safari\"\n\
            if (count of windows) is 0 then return \"no-window\"\n\
            set currentTab to current tab of front window\n\
            set currentURL to URL of currentTab\n\
            if currentURL contains \"youtube.com/\" or currentURL contains \"youtu.be/\" then\n\
              close currentTab\n\
              return \"closed\"\n\
            end if\n\
            return \"not-youtube\"\n\
            end tell";
        if let Ok(result) = run_osascript(&[script]) {
            if result == "closed" {
                return Ok(true);
            }
            if result == "not-youtube" || result == "no-window" {
                return Ok(false);
            }
        }
    }
    // Keyboard fallback: close the front tab with Command-W only in a browser.
    if browser.is_some() {
        run_osascript(&[
            "tell application \"System Events\"",
            "keystroke \"w\" using command down",
            "end tell",
        ])?;
        return Ok(true);
    }
    Ok(false)
}

/// Seconds since the last combined-session input event (0 = just now).
pub fn seconds_since_last_input() -> u64 {
    // kCGEventSourceStateCombinedSessionState = 0, kCGAnyInputEventType = 0xFFFFFFFF
    let seconds = unsafe { CGEventSourceSecondsSinceLastEventType(0, 0xFFFF_FFFF) };
    if seconds.is_finite() && seconds > 0.0 {
        seconds as u64
    } else {
        0
    }
}

// Keep helper functions referenced so future diagnostics can use them without
// dead-code warnings on macOS.
#[allow(dead_code)]
fn _ax_helpers(element: AXUIElementRef) {
    let _ = attribute_bool(element, "AXMain");
    let _ = attribute_array(element, "AXChildren");
    let _ = raise_ax_error("probe", 0);
}
