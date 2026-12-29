//! Canonical data types shared by SQLite, the reconciler, sync, and CSV backup.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Raw interval categories. The strings are stored verbatim in SQLite and CSV.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Study,
    Utility,
    Distraction,
    AwayBreak,
    PhoneLeakage,
    SplitAttention,
    SensorOffline,
    DeskPaper,
    Unclassified,
}

impl Category {
    pub const ALL: [Category; 9] = [
        Category::Study,
        Category::Utility,
        Category::Distraction,
        Category::AwayBreak,
        Category::PhoneLeakage,
        Category::SplitAttention,
        Category::SensorOffline,
        Category::DeskPaper,
        Category::Unclassified,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Category::Study => "study",
            Category::Utility => "utility",
            Category::Distraction => "distraction",
            Category::AwayBreak => "away_break",
            Category::PhoneLeakage => "phone_leakage",
            Category::SplitAttention => "split_attention",
            Category::SensorOffline => "sensor_offline",
            Category::DeskPaper => "desk_paper",
            Category::Unclassified => "unclassified",
        }
    }
}

impl fmt::Display for Category {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Category {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Category::ALL
            .into_iter()
            .find(|category| category.as_str() == value)
            .ok_or_else(|| format!("unknown category '{value}'"))
    }
}

/// Where a raw interval came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    LiveDesktop,
    LiveCamera,
    LivePhone,
    UsagestatsBackfill,
    Amnesty,
}

impl Source {
    pub const ALL: [Source; 5] = [
        Source::LiveDesktop,
        Source::LiveCamera,
        Source::LivePhone,
        Source::UsagestatsBackfill,
        Source::Amnesty,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Source::LiveDesktop => "live_desktop",
            Source::LiveCamera => "live_camera",
            Source::LivePhone => "live_phone",
            Source::UsagestatsBackfill => "usagestats_backfill",
            Source::Amnesty => "amnesty",
        }
    }

    /// Desktop-anchored sources define "desk time". Phone-only rows are overlays.
    pub fn anchors_desk(self) -> bool {
        matches!(
            self,
            Source::LiveDesktop | Source::LiveCamera | Source::Amnesty
        )
    }

    /// Phone-side sources whose clocks must be aligned with the desktop.
    pub fn is_phone_side(self) -> bool {
        matches!(self, Source::LivePhone | Source::UsagestatsBackfill)
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Source {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Source::ALL
            .into_iter()
            .find(|source| source.as_str() == value)
            .ok_or_else(|| format!("unknown source '{value}'"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RawInterval {
    pub interval_id: String,
    pub device_id: String,
    /// Epoch milliseconds, UTC.
    pub start_utc: i64,
    /// Epoch milliseconds, UTC. Always greater than `start_utc`.
    pub end_utc: i64,
    pub category: Category,
    pub app_or_domain: String,
    pub window_title: Option<String>,
    pub source: Source,
}

impl RawInterval {
    pub fn new(
        device_id: impl Into<String>,
        start_utc: i64,
        end_utc: i64,
        category: Category,
        app_or_domain: impl Into<String>,
        window_title: Option<String>,
        source: Source,
    ) -> Self {
        let device_id = device_id.into();
        let interval_id = make_interval_id(&device_id, start_utc, source);
        Self {
            interval_id,
            device_id,
            start_utc,
            end_utc,
            category,
            app_or_domain: app_or_domain.into(),
            window_title,
            source,
        }
    }

    pub fn duration_ms(&self) -> i64 {
        self.end_utc.saturating_sub(self.start_utc)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.device_id.trim().is_empty() {
            return Err("device_id must not be empty".into());
        }
        if self.end_utc <= self.start_utc {
            return Err("end_utc must be greater than start_utc".into());
        }
        if self.app_or_domain.trim().is_empty() {
            return Err("app_or_domain must not be empty".into());
        }
        let expected = make_interval_id(&self.device_id, self.start_utc, self.source);
        if self.interval_id != expected {
            return Err(format!(
                "interval_id must be deterministic '<device_id>:<start_utc_ms>:<source>' (expected '{expected}')"
            ));
        }
        Ok(())
    }
}

/// Deterministic interval identity required by the schema.
pub fn make_interval_id(device_id: &str, start_utc: i64, source: Source) -> String {
    format!("{device_id}:{start_utc}:{}", source.as_str())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleType {
    Domain,
    App,
}

impl RuleType {
    pub fn as_str(self) -> &'static str {
        match self {
            RuleType::Domain => "domain",
            RuleType::App => "app",
        }
    }
}

impl FromStr for RuleType {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "domain" => Ok(RuleType::Domain),
            "app" => Ok(RuleType::App),
            _ => Err(format!("unknown rule type '{value}'")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum RuleLabel {
    Study,
    Utility,
    Distraction,
    Ignore,
}

impl RuleLabel {
    pub const ALL: [RuleLabel; 4] = [
        RuleLabel::Study,
        RuleLabel::Utility,
        RuleLabel::Distraction,
        RuleLabel::Ignore,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            RuleLabel::Study => "Study",
            RuleLabel::Utility => "Utility",
            RuleLabel::Distraction => "Distraction",
            RuleLabel::Ignore => "Ignore",
        }
    }

    pub fn is_locked_distraction(self) -> bool {
        self == RuleLabel::Distraction
    }
}

impl FromStr for RuleLabel {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        RuleLabel::ALL
            .into_iter()
            .find(|label| label.as_str() == value)
            .ok_or_else(|| format!("unknown rule label '{value}'"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteRule {
    pub rule_key: String,
    pub rule_type: RuleType,
    pub label: RuleLabel,
    pub soft_cap_min_per_hr: i64,
    pub locked: bool,
    pub updated_utc: i64,
}

impl SiteRule {
    pub fn validate(&self) -> Result<(), String> {
        if self.rule_key.trim().is_empty() {
            return Err("rule_key must not be empty".into());
        }
        if self.rule_key != self.rule_key.to_lowercase() {
            return Err("rule_key must be lower-case and normalized".into());
        }
        if self.soft_cap_min_per_hr < 0 {
            return Err("soft_cap_min_per_hr must be >= 0".into());
        }
        if self.locked && self.label != RuleLabel::Distraction {
            return Err("locked rules must be Distraction".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CourseItem {
    pub playlist_or_video_id: String,
    pub title: String,
    pub url: String,
    pub playlist_items_json: Option<String>,
    pub last_position_sec: i64,
    pub verified_watch_min: f64,
    pub completed: bool,
    pub updated_utc: i64,
}

impl CourseItem {
    pub fn validate(&self) -> Result<(), String> {
        if self.playlist_or_video_id.trim().is_empty() {
            return Err("playlist_or_video_id must not be empty".into());
        }
        if self.url.trim().is_empty() {
            return Err("url must not be empty".into());
        }
        if self.last_position_sec < 0 {
            return Err("last_position_sec must be >= 0".into());
        }
        if !self.verified_watch_min.is_finite() || self.verified_watch_min < 0.0 {
            return Err("verified_watch_min must be a finite number >= 0".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailySummary {
    /// Logical study date, `YYYY-MM-DD`.
    pub study_date: String,
    pub gross_desk_min: f64,
    pub away_breaks_min: f64,
    pub phone_leakage_min: f64,
    pub site_leakage_min: f64,
    pub sensor_offline_min: f64,
    pub true_net_focus_min: f64,
    pub focus_density_pct: f64,
    pub longest_flow_min: f64,
    pub phone_glances: i64,
    pub energy_tag: Option<String>,
    pub reconciled_utc: i64,
}

impl DailySummary {
    pub fn empty(study_date: impl Into<String>, reconciled_utc: i64) -> Self {
        Self {
            study_date: study_date.into(),
            gross_desk_min: 0.0,
            away_breaks_min: 0.0,
            phone_leakage_min: 0.0,
            site_leakage_min: 0.0,
            sensor_offline_min: 0.0,
            true_net_focus_min: 0.0,
            focus_density_pct: 0.0,
            longest_flow_min: 0.0,
            phone_glances: 0,
            energy_tag: None,
            reconciled_utc,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        chrono::NaiveDate::parse_from_str(&self.study_date, "%Y-%m-%d")
            .map_err(|_| "study_date must be YYYY-MM-DD".to_string())?;
        for (name, value) in [
            ("gross_desk_min", self.gross_desk_min),
            ("away_breaks_min", self.away_breaks_min),
            ("phone_leakage_min", self.phone_leakage_min),
            ("site_leakage_min", self.site_leakage_min),
            ("sensor_offline_min", self.sensor_offline_min),
            ("true_net_focus_min", self.true_net_focus_min),
            ("longest_flow_min", self.longest_flow_min),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(format!("{name} must be a finite number >= 0"));
            }
        }
        if !self.focus_density_pct.is_finite() || !(0.0..=100.0).contains(&self.focus_density_pct) {
            return Err("focus_density_pct must be between 0 and 100".into());
        }
        if self.phone_glances < 0 {
            return Err("phone_glances must be >= 0".into());
        }
        if let Some(tag) = &self.energy_tag {
            if !tag.is_empty() && !ENERGY_TAGS.contains(&tag.as_str()) {
                return Err(format!("unknown energy_tag '{tag}'"));
            }
        }
        Ok(())
    }
}

pub const ENERGY_TAGS: [&str; 4] = ["High Energy", "Steady", "Tired", "Burned Out"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmnestyEntry {
    pub amnesty_id: String,
    pub study_date: String,
    pub adjusted_min_millis: i64,
    pub reason: String,
    pub created_utc: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDevice {
    pub device_id: String,
    pub device_name: String,
    pub mdns_host: Option<String>,
    pub tailscale_ip: Option<String>,
    pub port: u16,
    pub token: String,
    /// Added to phone timestamps to align them with this desktop's UTC clock.
    pub clock_offset_ms: i64,
    pub paired_utc: i64,
    pub last_seen_utc: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneGlance {
    pub glance_id: String,
    pub device_id: String,
    pub utc_ts: i64,
}
