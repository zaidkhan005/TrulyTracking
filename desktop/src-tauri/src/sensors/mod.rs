//! Extension-free OS-level window and URL readers.
//!
//! macOS uses the Accessibility API (`AXUIElement`) and has an AppleScript
//! helper only for closing a rescued YouTube tab. Windows uses UI Automation.
//! Linux is a development fallback. A universal title fallback covers unknown
//! browsers that expose no standard address-bar element.

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

#[derive(Debug, Error)]
pub enum SensorError {
    #[error("sensor helper failed: {0}")]
    Helper(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("no frontmost window is available")]
    NoActiveWindow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowObservation {
    pub observed_utc_ms: i64,
    pub app_name: String,
    pub app_id: String,
    pub window_title: String,
    pub url: Option<String>,
    pub browser: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Browser {
    Safari,
    Chrome,
    Edge,
    Opera,
    Firefox,
    Brave,
    Arc,
    Vivaldi,
    Zen,
    Unknown,
}

impl Browser {
    pub fn as_str(self) -> &'static str {
        match self {
            Browser::Safari => "Safari",
            Browser::Chrome => "Google Chrome",
            Browser::Edge => "Microsoft Edge",
            Browser::Opera => "Opera",
            Browser::Firefox => "Firefox",
            Browser::Brave => "Brave Browser",
            Browser::Arc => "Arc",
            Browser::Vivaldi => "Vivaldi",
            Browser::Zen => "Zen",
            Browser::Unknown => "Browser",
        }
    }

    /// Recognize browsers from app names, bundle IDs, and executable names.
    pub fn detect(name_or_id: &str) -> Option<Browser> {
        let value = name_or_id.to_lowercase();
        let table = [
            ("safari", Browser::Safari),
            ("com.apple.safari", Browser::Safari),
            ("google chrome", Browser::Chrome),
            ("google-chrome", Browser::Chrome),
            ("chrome.exe", Browser::Chrome),
            ("com.google.chrome", Browser::Chrome),
            ("chromium", Browser::Chrome),
            ("microsoft edge", Browser::Edge),
            ("msedge", Browser::Edge),
            ("microsoft-edge", Browser::Edge),
            ("com.microsoft.edgemac", Browser::Edge),
            ("opera", Browser::Opera),
            ("com.operasoftware.opera", Browser::Opera),
            ("firefox", Browser::Firefox),
            ("com.mozilla.firefox", Browser::Firefox),
            ("brave", Browser::Brave),
            ("com.brave.browser", Browser::Brave),
            ("arc", Browser::Arc),
            ("company.thebrowser.browser", Browser::Arc),
            ("vivaldi", Browser::Vivaldi),
            ("com.vivaldi.vivaldi", Browser::Vivaldi),
            ("zen", Browser::Zen),
            ("com.zen-browser.zen", Browser::Zen),
            ("app.zen-browser.zen", Browser::Zen),
        ];
        table
            .into_iter()
            .find(|(needle, _)| value.contains(needle))
            .map(|(_, browser)| browser)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MediaRef {
    Video { id: String },
    Playlist { id: String },
}

/// Detect a YouTube watch, playlist, or Shorts URL. YouTube is always a
/// distraction; the rescue pill uses this to move study media into the Clean
/// Player without any YouTube API key.
pub fn youtube_media_ref(url: &str) -> Option<MediaRef> {
    // Preserve case in video/playlist IDs; only the host is case-insensitive.
    let trimmed = url.trim();
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let host_raw = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_lowercase();
    let host = host_raw.strip_prefix("www.").unwrap_or(&host_raw);
    if !matches!(
        host,
        "youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtu.be" | "youtube-nocookie.com"
    ) {
        return None;
    }
    // Drop the host, keeping the original case of the path and query.
    let path_and_query = without_scheme
        .split_once('/')
        .map(|(_, rest)| rest)
        .unwrap_or("");
    let (path, query) = path_and_query
        .split_once('?')
        .map(|(p, q)| (p, q.split('#').next().unwrap_or(q)))
        .unwrap_or((path_and_query, ""));
    let path = path.split('#').next().unwrap_or(path);
    let lower_path = path.to_lowercase();
    let query_value = |key: &str| -> Option<String> {
        query.split('&').find_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            if k.eq_ignore_ascii_case(key) && !v.is_empty() {
                Some(v.to_string())
            } else {
                None
            }
        })
    };
    if host == "youtu.be" {
        let id = path.trim_matches('/').split('/').next().unwrap_or("");
        if is_video_id(id) {
            return Some(MediaRef::Video { id: id.to_string() });
        }
        return None;
    }
    if lower_path.contains("playlist") {
        if let Some(list) = query_value("list") {
            return Some(MediaRef::Playlist { id: list });
        }
    }
    if lower_path.contains("watch") {
        if let Some(video) = query_value("v") {
            if is_video_id(&video) {
                return Some(MediaRef::Video { id: video });
            }
        }
        if let Some(list) = query_value("list") {
            return Some(MediaRef::Playlist { id: list });
        }
    }
    // `path` no longer has a leading slash (the host split consumes it).
    if let Some((segment, rest)) = path.trim_start_matches('/').split_once('/') {
        if segment.eq_ignore_ascii_case("shorts") {
            let id = rest.split('/').next().unwrap_or("");
            if is_video_id(id) {
                return Some(MediaRef::Video { id: id.to_string() });
            }
        }
    }
    None
}

fn is_video_id(value: &str) -> bool {
    value.len() == 11
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Ensure an address-bar reading is a complete URL and never a search query.
pub fn normalize_observed_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return None;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let lower = with_scheme.to_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        // Reject strings with no host dot and not localhost/ip.
        let host = lower
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or("")
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("");
        let host_without_port = host.split(':').next().unwrap_or(host);
        if host.contains('.') || host_without_port == "localhost" || host.starts_with('[') {
            return Some(with_scheme);
        }
    }
    if lower.starts_with("file://") || lower.starts_with("chrome://") || lower.starts_with("about:")
    {
        return Some(with_scheme);
    }
    None
}

/// Universal title fallback for browsers without a readable URL element.
/// Returns `(clean_page_title, optional_url_from_title)`.
pub fn parse_window_title(title: &str, browser: Option<Browser>) -> (String, Option<String>) {
    const SUFFIXES: [&str; 15] = [
        " - Google Chrome",
        " - Microsoft Edge",
        " - Mozilla Firefox",
        " - Firefox",
        " - Brave",
        " - Brave Browser",
        " - Opera",
        " - Vivaldi",
        " - Arc",
        " - Zen",
        " - Zen Browser",
        " — Mozilla Firefox",
        " - Chromium",
        " - Private Browsing",
        " - InPrivate",
    ];
    let mut page = title.trim().to_string();
    for suffix in SUFFIXES {
        if let Some(stripped) = page.strip_suffix(suffix) {
            page = stripped.trim().to_string();
            break;
        }
    }
    if let Some(suffix) = browser.map(Browser::as_str) {
        let browser_suffix = format!(" - {suffix}");
        if let Some(stripped) = page.strip_suffix(&browser_suffix) {
            page = stripped.trim().to_string();
        }
    }
    let url = normalize_observed_url(&page);
    (page, url)
}

pub fn now_utc_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Read the frontmost window using the native reader for this platform.
pub fn read_active_window() -> Result<WindowObservation, SensorError> {
    #[cfg(target_os = "macos")]
    {
        macos::read_active_window()
    }
    #[cfg(target_os = "windows")]
    {
        windows::read_active_window()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        linux::read_active_window()
    }
}

/// Close a rescued YouTube tab (macOS AppleScript helper; media pause + window
/// switch on Windows). Returns true when a close/pause action was issued.
pub fn close_or_pause_youtube_tab(browser: Option<Browser>) -> Result<bool, SensorError> {
    #[cfg(target_os = "macos")]
    {
        macos::close_youtube_tab(browser)
    }
    #[cfg(target_os = "windows")]
    {
        windows::pause_media_and_switch(browser)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = browser;
        Ok(false)
    }
}

/// Seconds since the last keyboard or mouse input. Used by the input-first
/// camera gate (keep the camera off below 45 seconds).
pub fn seconds_since_last_input() -> u64 {
    #[cfg(target_os = "macos")]
    {
        macos::seconds_since_last_input()
    }
    #[cfg(target_os = "windows")]
    {
        windows::seconds_since_last_input()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        linux::seconds_since_last_input()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_youtube_watch_playlist_and_shorts_but_not_other_hosts() {
        assert_eq!(
            youtube_media_ref("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42s"),
            Some(MediaRef::Video {
                id: "dQw4w9WgXcQ".into()
            })
        );
        assert_eq!(
            youtube_media_ref("https://m.youtube.com/playlist?list=PL123abc"),
            Some(MediaRef::Playlist {
                id: "PL123abc".into()
            })
        );
        assert_eq!(
            youtube_media_ref("https://youtu.be/dQw4w9WgXcQ?si=x"),
            Some(MediaRef::Video {
                id: "dQw4w9WgXcQ".into()
            })
        );
        assert_eq!(
            youtube_media_ref("https://www.youtube.com/shorts/abcdefghijk"),
            Some(MediaRef::Video {
                id: "abcdefghijk".into()
            })
        );
        assert!(youtube_media_ref("https://www.youtube.com/").is_none());
        assert!(youtube_media_ref("https://notyoutube.com/watch?v=dQw4w9WgXcQ").is_none());
        assert!(youtube_media_ref("https://example.com/watch?v=dQw4w9WgXcQ").is_none());
        assert!(youtube_media_ref("https://www.youtube.com/watch?v=short").is_none());
        // A search page is never a study video.
        assert!(youtube_media_ref("https://www.youtube.com/results?search_query=math").is_none());
    }

    #[test]
    fn normalizes_partial_addresses_and_rejects_searches() {
        assert_eq!(
            normalize_observed_url("docs.google.com/document/d/1"),
            Some("https://docs.google.com/document/d/1".into())
        );
        assert_eq!(
            normalize_observed_url("https://YouTube.com/watch?v=x"),
            Some("https://YouTube.com/watch?v=x".into()) // preserved case, host logic is case-insensitive
        );
        assert_eq!(
            normalize_observed_url("localhost:4321/study"),
            Some("https://localhost:4321/study".into())
        );
        assert!(normalize_observed_url("how to study").is_none());
        assert!(normalize_observed_url("chrome://settings").is_some());
        assert!(normalize_observed_url("").is_none());
    }

    #[test]
    fn browser_detection_covers_all_required_browsers_and_profiles() {
        for (name, expected) in [
            ("Safari", Browser::Safari),
            ("com.apple.Safari", Browser::Safari),
            ("Google Chrome", Browser::Chrome),
            ("chrome.exe", Browser::Chrome),
            ("msedge.exe", Browser::Edge),
            ("Microsoft Edge", Browser::Edge),
            ("opera.exe", Browser::Opera),
            ("Firefox", Browser::Firefox),
            ("brave.exe", Browser::Brave),
            ("Arc", Browser::Arc),
            ("vivaldi.exe", Browser::Vivaldi),
            ("Zen Browser", Browser::Zen),
        ] {
            assert_eq!(Browser::detect(name), Some(expected), "{name}");
        }
        assert_eq!(Browser::detect("Code"), None);
        assert_eq!(Browser::detect("Finder"), None);
    }

    #[test]
    fn title_fallback_strips_browser_suffix_and_extracts_clean_url() {
        let (title, url) = parse_window_title(
            "https://docs.google.com/document/d/1 - Google Chrome",
            Some(Browser::Chrome),
        );
        assert_eq!(title, "https://docs.google.com/document/d/1");
        assert_eq!(url.as_deref(), Some("https://docs.google.com/document/d/1"));
        let (title, url) = parse_window_title(
            "Lecture 4: Eigenvalues - Mozilla Firefox",
            Some(Browser::Firefox),
        );
        assert_eq!(title, "Lecture 4: Eigenvalues");
        assert!(url.is_none());
        let (_, url) =
            parse_window_title("docs.google.com/document/d/1 - Brave", Some(Browser::Brave));
        assert_eq!(url.as_deref(), Some("https://docs.google.com/document/d/1"));
    }
}
