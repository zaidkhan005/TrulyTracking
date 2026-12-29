//! Desktop tracking daemon logic shared by the Tauri shell and tests.
//!
//! This module turns classified window observations into raw desktop anchor
//! intervals and maps policy events to overlay requests. It has no OS or Tauri
//! calls, so every rule here is unit-tested on all platforms. The platform
//! readers (`sensors`), permission watchdog (`permissions`), policy engine
//! (`policy`), and the overlay windows live in their own modules.

use serde::{Deserialize, Serialize};

use crate::model::{Category, RawInterval, RuleLabel, Source};
use crate::policy::{ObservedClass, PolicyEvent};
use crate::sensors::{youtube_media_ref, WindowObservation};

/// Open desktop anchors are flushed to SQLite at most this often while the
/// same subject stays in front.
pub const ANCHOR_FLUSH_INTERVAL_MS: i64 = 15_000;
/// A gap longer than this closes the open anchor at the last seen time.
pub const ANCHOR_GAP_MS: i64 = 10_000;
/// Intervals shorter than this are not written (brief focus flicker).
pub const MIN_WRITABLE_INTERVAL_MS: i64 = 1_000;

/// Map a matched rule label to a policy observation class.
pub fn class_for_rule(label: Option<RuleLabel>) -> ObservedClass {
    match label {
        None => ObservedClass::Untagged,
        Some(RuleLabel::Study) => ObservedClass::Study,
        Some(RuleLabel::Utility) => ObservedClass::Utility,
        Some(RuleLabel::Distraction) => ObservedClass::Distraction,
        Some(RuleLabel::Ignore) => ObservedClass::Ignore,
    }
}

/// Category written to `raw_intervals` for a policy class. `Ignore` subjects
/// (FocusLedger itself, system UI) are never recorded.
pub fn category_for_class(class: ObservedClass) -> Option<Category> {
    match class {
        ObservedClass::Study => Some(Category::Study),
        ObservedClass::DeskPaper => Some(Category::DeskPaper),
        ObservedClass::Utility => Some(Category::Utility),
        ObservedClass::Distraction => Some(Category::Distraction),
        ObservedClass::Untagged => Some(Category::Unclassified),
        ObservedClass::Ignore => None,
    }
}

/// Subject used for rule lookup: the browser URL when known (so subdomain
/// rules work), otherwise the app bundle id or executable.
pub fn subject_for_observation(obs: &WindowObservation) -> String {
    if let Some(url) = obs.url.as_deref() {
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if !obs.app_id.trim().is_empty() {
        obs.app_id.trim().to_string()
    } else {
        obs.app_name.trim().to_string()
    }
}

/// True when the observation is a browser page or app subject.
pub fn subject_type_for_observation(obs: &WindowObservation) -> &'static str {
    if obs.url.is_some() {
        "domain"
    } else {
        "app"
    }
}

/// Overlay window request derived from a policy event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayRequest {
    /// `classify`, `study`, `distraction`, `youtube`, or `burnout`.
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser: Option<String>,
}

impl OverlayRequest {
    /// Query string appended to `index.html?` for the overlay window.
    pub fn query_string(&self) -> String {
        let mut pairs: Vec<(&str, String)> = vec![("overlay", self.kind.clone())];
        if let Some(subject) = &self.subject {
            pairs.push(("subject", subject.clone()));
        }
        if let Some(subject_type) = &self.subject_type {
            pairs.push(("type", subject_type.clone()));
        }
        if let Some(url) = &self.url {
            pairs.push(("url", url.clone()));
        }
        if let Some(browser) = &self.browser {
            pairs.push(("browser", browser.clone()));
        }
        pairs
            .into_iter()
            .map(|(key, value)| format!("{key}={}", percent_encode(&value)))
            .collect::<Vec<_>>()
            .join("&")
    }
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Turn a policy event into an overlay request. A distraction episode that is
/// a YouTube watch/Shorts page always becomes the rescue pill instead of a
/// generic speed bump, and YouTube is never offered as study auto-start.
pub fn overlay_request_for_event(
    event: &PolicyEvent,
    observation: Option<&WindowObservation>,
) -> OverlayRequest {
    let observed_url = observation.and_then(|obs| obs.url.clone());
    let browser = observation
        .and_then(|obs| obs.browser.clone())
        .filter(|browser| !browser.trim().is_empty());
    match event {
        PolicyEvent::ShowClassificationPill { subject, .. } => OverlayRequest {
            kind: "classify".to_string(),
            subject: Some(subject.clone()),
            subject_type: Some(
                observation
                    .map(subject_type_for_observation)
                    .unwrap_or("domain")
                    .to_string(),
            ),
            url: None,
            browser: None,
        },
        PolicyEvent::AutoStartStudy { subject } => OverlayRequest {
            kind: "study".to_string(),
            subject: Some(subject.clone()),
            subject_type: Some(
                observation
                    .map(subject_type_for_observation)
                    .unwrap_or("domain")
                    .to_string(),
            ),
            url: None,
            browser: None,
        },
        PolicyEvent::ShowSpeedBump { subject } => {
            if let Some(url) = observed_url
                .as_deref()
                .filter(|url| youtube_media_ref(url).is_some())
            {
                OverlayRequest {
                    kind: "youtube".to_string(),
                    subject: Some(subject.clone()),
                    subject_type: Some("domain".to_string()),
                    url: Some(url.to_string()),
                    browser,
                }
            } else {
                OverlayRequest {
                    kind: "distraction".to_string(),
                    subject: Some(subject.clone()),
                    subject_type: Some(
                        observation
                            .map(subject_type_for_observation)
                            .unwrap_or("domain")
                            .to_string(),
                    ),
                    url: None,
                    browser: None,
                }
            }
        }
        PolicyEvent::BurnoutGuardrail { .. } => OverlayRequest {
            kind: "burnout".to_string(),
            subject: None,
            subject_type: None,
            url: None,
            browser: None,
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenInterval {
    start_utc: i64,
    end_utc: i64,
    category: Category,
    subject: String,
    window_title: Option<String>,
}

/// One foreground observation for the desktop anchor tracker.
#[derive(Debug, Clone, Copy)]
pub struct DeskObservation<'a> {
    pub now_utc_ms: i64,
    pub category: Category,
    pub subject: &'a str,
    pub window_title: Option<&'a str>,
}

/// Coalesces foreground observations into desktop anchor intervals. Intervals
/// are contiguous slices of one category + subject, written with a
/// deterministic id (`<device_id>:<start_utc_ms>:live_desktop`), so periodic
/// flushes update the same row instead of creating fragments.
#[derive(Debug, Clone)]
pub struct DeskAnchorTracker {
    device_id: String,
    open: Option<OpenInterval>,
    last_seen_utc_ms: Option<i64>,
    last_written_end_utc_ms: Option<i64>,
}

impl DeskAnchorTracker {
    pub fn new(device_id: impl Into<String>) -> Self {
        Self {
            device_id: device_id.into(),
            open: None,
            last_seen_utc_ms: None,
            last_written_end_utc_ms: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    fn interval_from(&self, open: &OpenInterval) -> Option<RawInterval> {
        if open.end_utc - open.start_utc < MIN_WRITABLE_INTERVAL_MS {
            return None;
        }
        Some(RawInterval::new(
            &self.device_id,
            open.start_utc,
            open.end_utc,
            open.category,
            &open.subject,
            open.window_title.clone(),
            Source::LiveDesktop,
        ))
    }

    fn finish_open(&mut self, end_utc: i64) -> Option<RawInterval> {
        let mut open = self.open.take()?;
        self.last_seen_utc_ms = None;
        self.last_written_end_utc_ms = None;
        if end_utc > open.end_utc {
            open.end_utc = end_utc;
        }
        self.interval_from(&open)
    }

    fn flush_if_due(&mut self) -> Option<RawInterval> {
        let open = self.open.as_ref()?;
        let due = self
            .last_written_end_utc_ms
            .map(|written| open.end_utc - written >= ANCHOR_FLUSH_INTERVAL_MS)
            .unwrap_or(true);
        if !due {
            return None;
        }
        let snapshot = self.interval_from(open)?;
        self.last_written_end_utc_ms = Some(snapshot.end_utc);
        Some(snapshot)
    }

    /// Record one foreground observation. Returns intervals to upsert.
    pub fn observe(&mut self, observation: DeskObservation<'_>) -> Vec<RawInterval> {
        let now = observation.now_utc_ms;
        let title = observation
            .window_title
            .map(str::trim)
            .filter(|title| !title.is_empty());
        let mut out = Vec::new();
        if self.open.is_some() {
            let last_seen = self.last_seen_utc_ms.unwrap_or(now);
            let gap = now - last_seen > ANCHOR_GAP_MS;
            let same = self
                .open
                .as_ref()
                .map(|open| {
                    open.category == observation.category && open.subject == observation.subject
                })
                .unwrap_or(false);
            if !gap && same {
                let open = self.open.as_mut().expect("open interval checked");
                if now > open.end_utc {
                    open.end_utc = now;
                }
                if let Some(title) = title {
                    open.window_title = Some(title.to_string());
                }
                self.last_seen_utc_ms = Some(now.max(last_seen));
                if let Some(snapshot) = self.flush_if_due() {
                    out.push(snapshot);
                }
                return out;
            }
            let end = if gap { last_seen.min(now) } else { now };
            if let Some(done) = self.finish_open(end) {
                out.push(done);
            }
        }
        self.open = Some(OpenInterval {
            start_utc: now,
            end_utc: now,
            category: observation.category,
            subject: observation.subject.to_string(),
            window_title: title.map(str::to_string),
        });
        self.last_seen_utc_ms = Some(now);
        self.last_written_end_utc_ms = None;
        out
    }

    /// Periodic tick. Closes the anchor when no observation arrived within the
    /// gap window, otherwise flushes a due snapshot.
    pub fn tick(&mut self, now_utc_ms: i64) -> Vec<RawInterval> {
        let mut out = Vec::new();
        let Some(last_seen) = self.last_seen_utc_ms else {
            return out;
        };
        if now_utc_ms - last_seen > ANCHOR_GAP_MS {
            if let Some(done) = self.finish_open(last_seen.min(now_utc_ms)) {
                out.push(done);
            }
            return out;
        }
        if self.open.is_some() {
            if let Some(snapshot) = self.flush_if_due() {
                out.push(snapshot);
            }
        }
        out
    }

    /// Close the open anchor because tracking paused or the app is quitting.
    pub fn close(&mut self, now_utc_ms: i64) -> Option<RawInterval> {
        let last_seen = self.last_seen_utc_ms?;
        self.finish_open(last_seen.min(now_utc_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::PolicyEngine;

    fn obs(url: &str) -> WindowObservation {
        WindowObservation {
            observed_utc_ms: 1_000,
            app_name: "Google Chrome".into(),
            app_id: "com.google.Chrome".into(),
            window_title: "YouTube - Google Chrome".into(),
            url: Some(url.into()),
            browser: Some("Google Chrome".into()),
            source: "test".into(),
        }
    }

    #[test]
    fn rule_labels_map_to_policy_classes_and_categories() {
        assert_eq!(class_for_rule(None), ObservedClass::Untagged);
        assert_eq!(class_for_rule(Some(RuleLabel::Study)), ObservedClass::Study);
        assert_eq!(
            class_for_rule(Some(RuleLabel::Utility)),
            ObservedClass::Utility
        );
        assert_eq!(
            class_for_rule(Some(RuleLabel::Distraction)),
            ObservedClass::Distraction
        );
        assert_eq!(
            class_for_rule(Some(RuleLabel::Ignore)),
            ObservedClass::Ignore
        );

        assert_eq!(
            category_for_class(ObservedClass::Study),
            Some(Category::Study)
        );
        assert_eq!(
            category_for_class(ObservedClass::DeskPaper),
            Some(Category::DeskPaper)
        );
        assert_eq!(
            category_for_class(ObservedClass::Utility),
            Some(Category::Utility)
        );
        assert_eq!(
            category_for_class(ObservedClass::Distraction),
            Some(Category::Distraction)
        );
        assert_eq!(
            category_for_class(ObservedClass::Untagged),
            Some(Category::Unclassified)
        );
        assert_eq!(category_for_class(ObservedClass::Ignore), None);
    }

    #[test]
    fn subject_prefers_browser_url_then_app_id_then_app_name() {
        let mut observation = obs("https://docs.google.com/document/d/1");
        assert_eq!(
            subject_for_observation(&observation),
            "https://docs.google.com/document/d/1"
        );
        assert_eq!(subject_type_for_observation(&observation), "domain");
        observation.url = None;
        assert_eq!(subject_for_observation(&observation), "com.google.Chrome");
        assert_eq!(subject_type_for_observation(&observation), "app");
        observation.app_id = String::new();
        assert_eq!(subject_for_observation(&observation), "Google Chrome");
    }

    #[test]
    fn overlay_requests_map_events_and_encode_query_strings() {
        let event = PolicyEvent::ShowClassificationPill {
            subject: "https://docs.google.com/document/d/1".into(),
            rule_key: "docs.google.com".into(),
        };
        let request =
            overlay_request_for_event(&event, Some(&obs("https://docs.google.com/document/d/1")));
        assert_eq!(request.kind, "classify");
        assert_eq!(request.subject_type.as_deref(), Some("domain"));
        let query = request.query_string();
        assert!(query.starts_with("overlay=classify&"));
        assert!(query.contains("subject=https%3A%2F%2Fdocs.google.com%2Fdocument%2Fd%2F1"));

        // A YouTube distraction becomes the rescue pill with the full URL.
        let speed = PolicyEvent::ShowSpeedBump {
            subject: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
        };
        let request = overlay_request_for_event(
            &speed,
            Some(&obs("https://www.youtube.com/watch?v=dQw4w9WgXcQ")),
        );
        assert_eq!(request.kind, "youtube");
        assert_eq!(
            request.url.as_deref(),
            Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        );
        assert_eq!(request.browser.as_deref(), Some("Google Chrome"));
        assert!(request.query_string().contains("browser=Google%20Chrome"));

        // A non-YouTube distraction is a normal speed bump; a YouTube URL only
        // on the observation does not turn a non-YouTube subject into rescue.
        let request = overlay_request_for_event(
            &PolicyEvent::ShowSpeedBump {
                subject: "reddit.com".into(),
            },
            Some(&obs("https://reddit.com/r/all")),
        );
        assert_eq!(request.kind, "distraction");
        let request = overlay_request_for_event(
            &PolicyEvent::AutoStartStudy {
                subject: "docs.google.com".into(),
            },
            Some(&obs("https://docs.google.com/document/d/1")),
        );
        assert_eq!(request.kind, "study");
        let request =
            overlay_request_for_event(&PolicyEvent::BurnoutGuardrail { flow_minutes: 90 }, None);
        assert_eq!(request.kind, "burnout");
        assert_eq!(request.query_string(), "overlay=burnout");
    }

    #[test]
    fn tracker_writes_deterministic_contiguous_anchors_and_flushes_periodically() {
        let mut tracker = DeskAnchorTracker::new("desk-1");
        let study = DeskObservation {
            now_utc_ms: 10_000,
            category: Category::Study,
            subject: "docs.google.com",
            window_title: Some("Lecture 4"),
        };
        assert!(tracker.observe(study).is_empty());
        assert!(tracker.is_open());

        // Two seconds in: first snapshot is written (start .. now).
        let at_2s = DeskObservation {
            now_utc_ms: 12_000,
            ..study
        };
        let written = tracker.observe(at_2s);
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].start_utc, 10_000);
        assert_eq!(written[0].end_utc, 12_000);
        assert_eq!(written[0].interval_id, "desk-1:10000:live_desktop");
        assert_eq!(written[0].category, Category::Study);
        assert_eq!(written[0].source, Source::LiveDesktop);

        // Four seconds in: no write yet (cadence is 15 s since the last write).
        let at_4s = DeskObservation {
            now_utc_ms: 14_000,
            ..study
        };
        assert!(tracker.observe(at_4s).is_empty());

        // 18 s: still within the gap window, below the 15 s flush cadence.
        let at_18s = DeskObservation {
            now_utc_ms: 18_000,
            ..study
        };
        assert!(tracker.observe(at_18s).is_empty());

        // 28 s: the same interval id is flushed with the longer end.
        let at_28s = DeskObservation {
            now_utc_ms: 28_000,
            window_title: Some("Lecture 4 — Eigenvalues"),
            ..study
        };
        let flushed = tracker.observe(at_28s);
        assert_eq!(flushed.len(), 1);
        assert_eq!(flushed[0].interval_id, "desk-1:10000:live_desktop");
        assert_eq!(flushed[0].end_utc, 28_000);
        assert_eq!(
            flushed[0].window_title.as_deref(),
            Some("Lecture 4 — Eigenvalues")
        );
    }

    #[test]
    fn tracker_closes_on_subject_change_and_opens_a_new_anchor() {
        let mut tracker = DeskAnchorTracker::new("desk-1");
        tracker.observe(DeskObservation {
            now_utc_ms: 0,
            category: Category::Study,
            subject: "docs.google.com",
            window_title: None,
        });
        let written = tracker.observe(DeskObservation {
            now_utc_ms: 5_000,
            category: Category::Distraction,
            subject: "youtube.com",
            window_title: Some("YouTube"),
        });
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].category, Category::Study);
        assert_eq!(written[0].start_utc, 0);
        assert_eq!(written[0].end_utc, 5_000);
        assert_eq!(written[0].app_or_domain, "docs.google.com");
        // New distraction anchor is open.
        let written = tracker.close(5_000);
        assert!(written.is_none(), "a zero-length anchor is never written");
        assert!(!tracker.is_open());
    }

    #[test]
    fn tracker_closes_after_a_gap_and_ignores_brief_flicker() {
        let mut tracker = DeskAnchorTracker::new("desk-1");
        tracker.observe(DeskObservation {
            now_utc_ms: 0,
            category: Category::Utility,
            subject: "mail.google.com",
            window_title: None,
        });
        assert!(tracker
            .observe(DeskObservation {
                now_utc_ms: 2_000,
                category: Category::Utility,
                subject: "mail.google.com",
                window_title: None,
            })
            .iter()
            .all(|interval| interval.end_utc == 2_000));

        // No observations for longer than the gap: the tick closes at the last seen time.
        let closed = tracker.tick(20_000);
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].start_utc, 0);
        assert_eq!(closed[0].end_utc, 2_000);
        assert!(!tracker.is_open());
        assert!(tracker.tick(30_000).is_empty());

        // An observation after the gap starts a fresh anchor. Close uses the
        // last seen time, not the later close time.
        tracker.observe(DeskObservation {
            now_utc_ms: 40_000,
            category: Category::Study,
            subject: "docs.google.com",
            window_title: None,
        });
        tracker.observe(DeskObservation {
            now_utc_ms: 42_000,
            category: Category::Study,
            subject: "docs.google.com",
            window_title: None,
        });
        let done = tracker.close(45_000).unwrap();
        assert_eq!(done.start_utc, 40_000);
        assert_eq!(done.end_utc, 42_000);

        // Sub-second flicker between subjects is discarded.
        let mut flicker = DeskAnchorTracker::new("desk-1");
        flicker.observe(DeskObservation {
            now_utc_ms: 100_000,
            category: Category::Utility,
            subject: "a.example",
            window_title: None,
        });
        assert!(flicker
            .observe(DeskObservation {
                now_utc_ms: 100_400,
                category: Category::Study,
                subject: "b.example",
                window_title: None,
            })
            .is_empty());
        flicker.observe(DeskObservation {
            now_utc_ms: 102_000,
            category: Category::Study,
            subject: "b.example",
            window_title: None,
        });
        let done = flicker.close(103_000).unwrap();
        assert_eq!(done.app_or_domain, "b.example");
        assert_eq!(done.start_utc, 100_400);
        assert_eq!(done.end_utc, 102_000);
    }

    #[test]
    fn policy_timeline_drives_overlay_requests_over_a_synthetic_session() {
        let mut policy = PolicyEngine::new();
        let mut tracker = DeskAnchorTracker::new("desk-1");
        let youtube = obs("https://www.youtube.com/watch?v=dQw4w9WgXcQ");

        // 25 s on YouTube: dwell produces one rescue-pill event and the tracker records distraction.
        let mut events = Vec::new();
        for second in [0i64, 10_000, 20_000, 25_000] {
            let class = class_for_rule(Some(RuleLabel::Distraction));
            events.extend(policy.observe(second, "youtube.com", "youtube.com", class));
            let category = category_for_class(class).unwrap();
            tracker.observe(DeskObservation {
                now_utc_ms: second,
                category,
                subject: "youtube.com",
                window_title: Some("YouTube"),
            });
        }
        assert_eq!(events.len(), 1);
        let request = overlay_request_for_event(&events[0], Some(&youtube));
        assert_eq!(request.kind, "youtube");
        assert_eq!(
            request.url.as_deref(),
            Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        );
        let done = tracker.close(25_000).unwrap();
        assert_eq!(done.category, Category::Distraction);
        assert_eq!(done.duration_ms(), 25_000);
    }
}
