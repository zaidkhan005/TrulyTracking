//! Deterministic interval-union reconciler.
//!
//! Raw intervals are never summed directly. They are clipped to the logical
//! study day (`04:00:00` to `03:59:59` local by default), aligned by device
//! clock offset, split at every boundary into atomic slices, and resolved by
//! strict priority:
//!
//! 1. `sensor_offline` (missing heartbeats / force-quit)
//! 2. `away_break` (camera away, intentional break, or phone call)
//! 3. `phone_leakage` / `distraction` / soft-whitelist overflow
//! 4. `split_attention`
//! 5. `true_net_focus` (`study`, `desk_paper`, Clean Player)
//!
//! Soft-whitelist utility time inside its per-clock-hour budget is neutral:
//! it counts as gross desk time but is neither focus nor leakage.

use std::collections::HashMap;

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, TimeZone, Timelike};
use thiserror::Error;

use crate::db::{Db, DbError};
use crate::model::{DailySummary, RawInterval, RuleLabel, SiteRule};
use crate::rulebook::find_matching_rule;

pub const MINUTE_MS: i64 = 60_000;
pub const HOUR_MS: i64 = 3_600_000;
pub const DEFAULT_CUTOFF_HOUR: u32 = 4;

#[derive(Debug, Error)]
pub enum ReconcileError {
    #[error("invalid cutoff hour {0}; expected 0..=23")]
    InvalidCutoff(u32),
    #[error("invalid UTC offset {0} seconds")]
    InvalidOffset(i32),
    #[error(transparent)]
    Db(#[from] DbError),
}

/// UTC bounds `[start_utc, end_utc)` of a logical study day.
///
/// `utc_offset_seconds` is the local timezone offset east of UTC
/// (for example, UTC+02:00 is `7200`).
pub fn logical_day_bounds(
    study_date: NaiveDate,
    cutoff_hour: u32,
    utc_offset_seconds: i32,
) -> Result<(i64, i64), ReconcileError> {
    if cutoff_hour > 23 {
        return Err(ReconcileError::InvalidCutoff(cutoff_hour));
    }
    if !(-18 * 3600..=18 * 3600).contains(&utc_offset_seconds) {
        return Err(ReconcileError::InvalidOffset(utc_offset_seconds));
    }
    let local_start = study_date
        .and_hms_opt(cutoff_hour, 0, 0)
        .expect("validated cutoff")
        .and_utc()
        .timestamp_millis();
    let start_utc = local_start - i64::from(utc_offset_seconds) * 1000;
    Ok((start_utc, start_utc + 24 * HOUR_MS))
}

/// The logical study date that contains an aligned UTC instant.
pub fn study_date_for_utc(utc_ms: i64, cutoff_hour: u32, utc_offset_seconds: i32) -> NaiveDate {
    let local = DateTimeLocal::from_utc_ms(utc_ms + i64::from(utc_offset_seconds) * 1000);
    let date = local.date;
    if local.hour < cutoff_hour {
        date - Duration::days(1)
    } else {
        date
    }
}

/// Minimal local-calendar view of epoch milliseconds. Keeping this arithmetic
/// explicit avoids DST ambiguity in the interval math.
struct DateTimeLocal {
    date: NaiveDate,
    hour: u32,
}

impl DateTimeLocal {
    fn from_utc_ms(local_ms: i64) -> Self {
        let dt = chrono::DateTime::from_timestamp_millis(local_ms)
            .unwrap_or_else(|| chrono::DateTime::from_timestamp(0, 0).expect("epoch"));
        Self {
            date: dt.date_naive(),
            hour: dt.hour(),
        }
    }
}

/// Local timezone offset at the start of the logical day. Four in the morning
/// is never a DST transition in practice, so this is stable for a whole day.
pub fn local_offset_seconds(study_date: NaiveDate, cutoff_hour: u32) -> i32 {
    let naive = study_date
        .and_hms_opt(cutoff_hour.min(23), 0, 0)
        .unwrap_or_else(|| {
            NaiveDate::from_ymd_opt(1970, 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
        });
    let utc_naive = naive - Duration::seconds(0);
    match Local.from_local_datetime(&utc_naive) {
        chrono::LocalResult::Single(dt) => dt.offset().local_minus_utc(),
        chrono::LocalResult::Ambiguous(earliest, _) => earliest.offset().local_minus_utc(),
        chrono::LocalResult::None => Local::now().offset().local_minus_utc(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TagKind {
    Offline,
    Away,
    PhoneLeak,
    SiteLeak,
    SplitAttention,
    Focus,
    Utility,
    Ignore,
}

impl TagKind {
    fn index(self) -> Option<usize> {
        match self {
            TagKind::Offline => Some(0),
            TagKind::Away => Some(1),
            TagKind::PhoneLeak => Some(2),
            TagKind::SiteLeak => Some(3),
            TagKind::SplitAttention => Some(4),
            TagKind::Focus => Some(5),
            TagKind::Utility => Some(6),
            TagKind::Ignore => None,
        }
    }
}

/// An aligned, clipped interval, possibly split by budget or by a clock hour.
#[derive(Debug, Clone)]
struct TaggedInterval {
    start: i64,
    end: i64,
    kind: TagKind,
    anchor: bool,
    raw: RawInterval,
    /// Set only for budgeted utility candidates before budget expansion.
    budget: Option<BudgetSpec>,
}

#[derive(Debug, Clone)]
struct BudgetSpec {
    key: String,
    cap_min_per_hr: i64,
}

enum Classification {
    Simple(TagKind),
    UtilityBudget(BudgetSpec),
}

fn classify(
    raw: &RawInterval,
    rules: &[SiteRule],
    clipped_start: i64,
    clipped_end: i64,
) -> TaggedInterval {
    use crate::model::Category::*;

    let matched = find_matching_rule(&raw.app_or_domain, rules);
    let rule_key = matched
        .map(|rule| rule.rule_key.clone())
        .unwrap_or_else(|| crate::rulebook::normalize_subject(&raw.app_or_domain));
    let label = matched.map(|rule| rule.label);
    let locked_distraction = matched
        .map(|rule| rule.locked && rule.label == RuleLabel::Distraction)
        .unwrap_or(false);

    let utility_budget = |cap_min: i64| {
        if cap_min > 0 {
            Classification::UtilityBudget(BudgetSpec {
                key: rule_key.clone(),
                cap_min_per_hr: cap_min,
            })
        } else {
            Classification::Simple(TagKind::Utility)
        }
    };

    let classification = match raw.category {
        // Operational categories are facts reported by sensors; rules do not override them.
        SensorOffline => Classification::Simple(TagKind::Offline),
        AwayBreak => Classification::Simple(TagKind::Away),
        PhoneLeakage => Classification::Simple(TagKind::PhoneLeak),
        SplitAttention => Classification::Simple(TagKind::SplitAttention),
        DeskPaper => Classification::Simple(TagKind::Focus),
        Distraction => Classification::Simple(TagKind::SiteLeak),
        Study => {
            if locked_distraction || label == Some(RuleLabel::Distraction) {
                Classification::Simple(TagKind::SiteLeak)
            } else {
                match label {
                    Some(RuleLabel::Ignore) => Classification::Simple(TagKind::Ignore),
                    Some(RuleLabel::Utility) => {
                        utility_budget(matched.map(|r| r.soft_cap_min_per_hr).unwrap_or(0))
                    }
                    _ => Classification::Simple(TagKind::Focus),
                }
            }
        }
        Utility => {
            if locked_distraction || label == Some(RuleLabel::Distraction) {
                Classification::Simple(TagKind::SiteLeak)
            } else {
                match label {
                    Some(RuleLabel::Ignore) => Classification::Simple(TagKind::Ignore),
                    Some(RuleLabel::Study) => Classification::Simple(TagKind::Focus),
                    _ => utility_budget(matched.map(|r| r.soft_cap_min_per_hr).unwrap_or(0)),
                }
            }
        }
        Unclassified => match label {
            Some(RuleLabel::Study) if !locked_distraction => Classification::Simple(TagKind::Focus),
            Some(RuleLabel::Utility) if !locked_distraction => {
                utility_budget(matched.map(|r| r.soft_cap_min_per_hr).unwrap_or(0))
            }
            Some(RuleLabel::Ignore) if !locked_distraction => {
                Classification::Simple(TagKind::Ignore)
            }
            // Untagged time never becomes focus or gross by accident.
            _ => Classification::Simple(TagKind::SiteLeak),
        },
    };

    let (kind, budget) = match classification {
        Classification::Simple(kind) => (kind, None),
        Classification::UtilityBudget(spec) => (TagKind::Utility, Some(spec)),
    };

    TaggedInterval {
        start: clipped_start,
        end: clipped_end,
        kind,
        anchor: raw.source.anchors_desk(),
        raw: raw.clone(),
        budget,
    }
}

/// Expand per-hour soft whitelists. Overlapping intervals for the same rule are
/// unioned first, so double-reporting the same minute never consumes budget twice.
fn apply_soft_whitelists(
    intervals: Vec<TaggedInterval>,
    utc_offset_seconds: i32,
) -> Vec<TaggedInterval> {
    let mut output = Vec::with_capacity(intervals.len());
    // key: (budget key, local clock-hour bucket)
    let mut buckets: HashMap<(String, i64), Vec<TaggedInterval>> = HashMap::new();

    for mut interval in intervals {
        let Some(spec) = interval.budget.take() else {
            output.push(interval);
            continue;
        };
        // Split the candidate at local clock-hour boundaries.
        let tz_ms = i64::from(utc_offset_seconds) * 1000;
        let mut cursor = interval.start;
        while cursor < interval.end {
            let local_cursor = cursor + tz_ms;
            let hour_index = local_cursor.div_euclid(HOUR_MS);
            let hour_end_utc = (hour_index + 1) * HOUR_MS - tz_ms;
            let piece_end = interval.end.min(hour_end_utc);
            let mut piece = interval.clone();
            piece.start = cursor;
            piece.end = piece_end;
            piece.budget = Some(spec.clone());
            buckets
                .entry((spec.key.clone(), hour_index))
                .or_default()
                .push(piece);
            cursor = piece_end;
        }
    }

    for ((_key, _hour), mut candidates) in buckets {
        candidates.sort_by(|a, b| {
            a.start
                .cmp(&b.start)
                .then(a.end.cmp(&b.end))
                .then(a.raw.interval_id.cmp(&b.raw.interval_id))
        });
        let cap_ms = candidates[0]
            .budget
            .as_ref()
            .map(|spec| spec.cap_min_per_hr.saturating_mul(MINUTE_MS))
            .unwrap_or(0);

        // Union coverage. Every candidate in a bucket has the same rule key and
        // hour, so one representative raw row plus OR-ed anchors is sufficient.
        let mut coverage: Vec<TaggedInterval> = Vec::new();
        for candidate in candidates {
            if let Some(last) = coverage.last_mut() {
                if candidate.start <= last.end {
                    last.end = last.end.max(candidate.end);
                    last.anchor |= candidate.anchor;
                    last.budget = None;
                    continue;
                }
            }
            let mut merged = candidate;
            merged.kind = TagKind::Utility;
            merged.budget = None;
            coverage.push(merged);
        }

        let mut consumed: i64 = 0;
        for segment in coverage {
            let length = segment.end - segment.start;
            let allowed = if cap_ms <= 0 {
                length
            } else {
                (length - consumed).clamp(0, length)
            };
            let allowed = if cap_ms <= 0 {
                allowed
            } else {
                allowed.min(cap_ms - consumed).max(0)
            };
            if allowed > 0 {
                let mut ok = segment.clone();
                ok.end = segment.start + allowed;
                ok.kind = TagKind::Utility;
                output.push(ok);
            }
            let overflow = length - allowed;
            if overflow > 0 {
                let mut over = segment;
                over.start += allowed;
                over.kind = TagKind::SiteLeak;
                output.push(over);
            }
            consumed = consumed.saturating_add(allowed);
        }
    }

    output
}

struct Event {
    t: i64,
    kind_index: usize,
    delta: i64,
    anchor_delta: i64,
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// Pure interval-union reconciliation. No database access; fully deterministic.
#[allow(clippy::too_many_arguments)]
pub fn reconcile_intervals(
    study_date: NaiveDate,
    cutoff_hour: u32,
    utc_offset_seconds: i32,
    raws: &[RawInterval],
    rules: &[SiteRule],
    clock_offsets: &HashMap<String, i64>,
    phone_glances: i64,
    amnesty_ms: i64,
) -> Result<DailySummary, ReconcileError> {
    let (day_start, day_end) = logical_day_bounds(study_date, cutoff_hour, utc_offset_seconds)?;

    let mut tagged = Vec::new();
    for raw in raws {
        // Align phone-side clocks (offset is added to phone timestamps).
        let offset = if raw.source.is_phone_side() {
            clock_offsets.get(&raw.device_id).copied().unwrap_or(0)
        } else {
            0
        };
        let start = raw.start_utc.saturating_add(offset);
        let end = raw.end_utc.saturating_add(offset);
        let clipped_start = start.max(day_start);
        let clipped_end = end.min(day_end);
        if clipped_end <= clipped_start {
            continue;
        }
        if raw.end_utc <= raw.start_utc {
            continue;
        }
        let item = classify(raw, rules, clipped_start, clipped_end);
        if item.kind != TagKind::Ignore || item.budget.is_some() {
            tagged.push(item);
        }
    }

    let tagged = apply_soft_whitelists(tagged, utc_offset_seconds);

    let mut events = Vec::with_capacity(tagged.len() * 2);
    for item in &tagged {
        let Some(kind_index) = item.kind.index() else {
            continue;
        };
        let anchor = if item.anchor { 1 } else { 0 };
        events.push(Event {
            t: item.start,
            kind_index,
            delta: 1,
            anchor_delta: anchor,
        });
        events.push(Event {
            t: item.end,
            kind_index,
            delta: -1,
            anchor_delta: -anchor,
        });
    }
    events.sort_by_key(|event| event.t);

    let mut counts = [0i64; 7];
    let mut anchors: i64 = 0;
    let mut gross_ms: i64 = 0;
    let mut away_ms: i64 = 0;
    let mut phone_leak_ms: i64 = 0;
    let mut site_leak_ms: i64 = 0;
    let mut offline_ms: i64 = 0;
    let mut true_ms: i64 = 0;
    let mut current_flow_ms: i64 = 0;
    let mut longest_flow_ms: i64 = 0;

    let mut index = 0usize;
    while index < events.len() {
        let cursor = events[index].t;
        while index < events.len() && events[index].t == cursor {
            let event = &events[index];
            counts[event.kind_index] += event.delta;
            anchors += event.anchor_delta;
            index += 1;
        }
        if index >= events.len() {
            break;
        }
        let next = events[index].t;
        let dt = next - cursor;
        if dt <= 0 {
            continue;
        }

        let anchored = anchors > 0;
        if counts[0] > 0 {
            // 1. Sensor offline beats everything, including a stale study interval.
            offline_ms += dt;
            current_flow_ms = 0;
        } else if counts[1] > 0 {
            // 2. Away break beats phone and study.
            if anchored {
                gross_ms += dt;
                away_ms += dt;
            }
            current_flow_ms = 0;
        } else if counts[2] > 0 {
            // 3a. Phone leakage beats desktop distraction and study.
            if anchored {
                gross_ms += dt;
                phone_leak_ms += dt;
            }
            current_flow_ms = 0;
        } else if counts[3] > 0 || counts[4] > 0 {
            // 3b/4. Distraction, soft-whitelist overflow, and split attention are
            // all non-focus leakage against the desk session.
            if anchored {
                gross_ms += dt;
                site_leak_ms += dt;
            }
            current_flow_ms = 0;
        } else if counts[5] > 0 {
            // 5. True net focus. Phone-only focus never creates desk time.
            if anchored {
                gross_ms += dt;
                true_ms += dt;
                current_flow_ms += dt;
                longest_flow_ms = longest_flow_ms.max(current_flow_ms);
            } else {
                current_flow_ms = 0;
            }
        } else if counts[6] > 0 {
            // In-budget utility: neutral. It occupies desk time but is not focus.
            if anchored {
                gross_ms += dt;
            }
            current_flow_ms = 0;
        } else if anchored {
            current_flow_ms = 0;
        }
    }

    // Amnesty restores focus minutes without creating a fake unbroken flow.
    if amnesty_ms > 0 {
        let restorable = (gross_ms - away_ms - true_ms).max(0);
        true_ms += amnesty_ms.min(restorable);
    }
    true_ms = true_ms.min(gross_ms);

    let mut summary = DailySummary::empty(study_date.format("%Y-%m-%d").to_string(), 0);
    summary.gross_desk_min = round2(gross_ms as f64 / MINUTE_MS as f64);
    summary.away_breaks_min = round2(away_ms as f64 / MINUTE_MS as f64);
    summary.phone_leakage_min = round2(phone_leak_ms as f64 / MINUTE_MS as f64);
    summary.site_leakage_min = round2(site_leak_ms as f64 / MINUTE_MS as f64);
    summary.sensor_offline_min = round2(offline_ms as f64 / MINUTE_MS as f64);
    summary.true_net_focus_min = round2(true_ms as f64 / MINUTE_MS as f64);
    summary.focus_density_pct = if gross_ms > 0 {
        round2((true_ms as f64 / gross_ms as f64) * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };
    summary.longest_flow_min = round2(longest_flow_ms as f64 / MINUTE_MS as f64);
    summary.phone_glances = phone_glances.max(0);
    Ok(summary)
}

fn now_utc_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// Reconcile one logical day from everything in the database and persist the
/// pre-aggregated summary. The user's Energy Tag is preserved on recompute.
pub fn reconcile_and_store(
    db: &Db,
    study_date: NaiveDate,
    cutoff_hour: u32,
    utc_offset_seconds: i32,
) -> Result<DailySummary, ReconcileError> {
    let (day_start, day_end) = logical_day_bounds(study_date, cutoff_hour, utc_offset_seconds)?;
    let raws = db.list_raw_intervals()?;
    let rules = db.list_site_rules()?;
    let offsets = db.clock_offsets()?;

    let mut glances: i64 = 0;
    for glance in db.list_phone_glances()? {
        let offset = offsets.get(&glance.device_id).copied().unwrap_or(0);
        let aligned = glance.utc_ts.saturating_add(offset);
        if aligned >= day_start && aligned < day_end {
            glances += 1;
        }
    }

    let date_key = study_date.format("%Y-%m-%d").to_string();
    let amnesty_ms = db.amnesty_adjusted_millis(&date_key)?;
    let mut summary = reconcile_intervals(
        study_date,
        cutoff_hour,
        utc_offset_seconds,
        &raws,
        &rules,
        &offsets,
        glances,
        amnesty_ms,
    )?;
    summary.reconciled_utc = now_utc_ms();
    summary.energy_tag = db
        .get_daily_summary(&date_key)?
        .and_then(|existing| existing.energy_tag);
    // An empty tag is stored as NULL for clean exports.
    if summary.energy_tag.as_deref() == Some("") {
        summary.energy_tag = None;
    }
    db.upsert_daily_summary(&summary)?;
    Ok(summary)
}

/// Reconcile one logical day using the machine's local timezone.
pub fn reconcile_local_day(db: &Db, study_date: NaiveDate) -> Result<DailySummary, ReconcileError> {
    let cutoff = db.cutoff_hour()?;
    let offset = local_offset_seconds(study_date, cutoff);
    reconcile_and_store(db, study_date, cutoff, offset)
}

/// Reconcile `days` consecutive logical days starting at `start_date`.
pub fn reconcile_range(
    db: &Db,
    start_date: NaiveDate,
    days: u32,
    cutoff_hour: u32,
    utc_offset_seconds: i32,
) -> Result<Vec<DailySummary>, ReconcileError> {
    let mut summaries = Vec::with_capacity(days as usize);
    for day in 0..days {
        let date = start_date + Duration::days(i64::from(day));
        summaries.push(reconcile_and_store(
            db,
            date,
            cutoff_hour,
            utc_offset_seconds,
        )?);
    }
    Ok(summaries)
}

/// All logical dates touched by an interval in the given timezone.
pub fn touched_study_dates(
    interval: &RawInterval,
    cutoff_hour: u32,
    utc_offset_seconds: i32,
) -> Vec<NaiveDate> {
    // Use the aligned bounds; the caller handles phone offsets separately when
    // it has them.
    let start_date = study_date_for_utc(interval.start_utc, cutoff_hour, utc_offset_seconds);
    let end_date = study_date_for_utc(
        (interval.end_utc - 1).max(interval.start_utc),
        cutoff_hour,
        utc_offset_seconds,
    );
    let mut dates = vec![start_date];
    if end_date != start_date {
        dates.push(end_date);
    }
    dates
}

/// Small public helper used by tests and the nightly engine.
pub fn logical_date_add(date: NaiveDate, days: i64) -> NaiveDate {
    date + Duration::days(days)
}

/// Convert a local date/hour to a UTC timestamp (helper for DST tests).
pub fn local_datetime_to_utc_ms(date: NaiveDate, hour: u32, utc_offset_seconds: i32) -> i64 {
    let local_ms = NaiveDateTime::new(
        date,
        chrono::NaiveTime::from_hms_opt(hour, 0, 0).expect("valid hour"),
    )
    .and_utc()
    .timestamp_millis();
    local_ms - i64::from(utc_offset_seconds) * 1000
}

/// Year helper to keep timeline code free of chrono trait imports elsewhere.
pub fn year_of(date: NaiveDate) -> i32 {
    date.year()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Category, RuleType, Source};

    const TZ: i32 = 0;
    const CUTOFF: u32 = 4;
    const MIN: i64 = 60_000;

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, day).unwrap()
    }

    fn raw(
        device: &str,
        start: i64,
        end: i64,
        category: Category,
        app: &str,
        source: Source,
    ) -> RawInterval {
        RawInterval::new(device, start, end, category, app, None, source)
    }

    fn study_interval(start: i64, minutes: i64) -> RawInterval {
        raw(
            "desk",
            start,
            start + minutes * MIN,
            Category::Study,
            "docs.google.com",
            Source::LiveDesktop,
        )
    }

    fn rule(key: &str, label: RuleLabel, cap: i64) -> SiteRule {
        SiteRule {
            rule_key: key.into(),
            rule_type: RuleType::Domain,
            label,
            soft_cap_min_per_hr: cap,
            locked: false,
            updated_utc: 1,
        }
    }

    fn run(day: NaiveDate, raws: &[RawInterval], rules: &[SiteRule]) -> DailySummary {
        reconcile_intervals(day, CUTOFF, TZ, raws, rules, &HashMap::new(), 0, 0).unwrap()
    }

    #[test]
    fn logical_day_starts_at_four_am_and_splits_crossing_interval() {
        let start = local_datetime_to_utc_ms(date(10), 3, TZ);
        let interval = study_interval(start, 120); // 03:00 -> 05:00
        let day9 = run(date(9), std::slice::from_ref(&interval), &[]);
        let day10 = run(date(10), std::slice::from_ref(&interval), &[]);
        assert_eq!(day9.gross_desk_min, 60.0);
        assert_eq!(day9.true_net_focus_min, 60.0);
        assert_eq!(day10.gross_desk_min, 60.0);
        assert_eq!(day10.true_net_focus_min, 60.0);
        assert_eq!(day9.longest_flow_min, 60.0);
        assert_eq!(day10.longest_flow_min, 60.0);

        // 03:59:59 is still the previous logical day; 04:00:00 is the new day.
        assert_eq!(
            study_date_for_utc(start + 60 * MIN - 1000, CUTOFF, TZ),
            date(9)
        );
        assert_eq!(study_date_for_utc(start + 60 * MIN, CUTOFF, TZ), date(10));
    }

    #[test]
    fn timezone_offset_converts_local_four_am_to_utc() {
        let tz = 2 * 3600; // UTC+02:00
        let (start, end) = logical_day_bounds(date(10), 4, tz).unwrap();
        // 04:00 local on Jan 10 is 02:00 UTC.
        assert_eq!(start, local_datetime_to_utc_ms(date(10), 2, 0));
        assert_eq!(end - start, 24 * HOUR_MS);
        assert_eq!(study_date_for_utc(start - 1, 4, tz), date(9));
        assert_eq!(study_date_for_utc(start, 4, tz), date(10));
    }

    #[test]
    fn strict_priority_offline_over_away_over_phone_over_distraction_over_focus() {
        let t = local_datetime_to_utc_ms(date(10), 10, TZ);
        let raws = vec![
            study_interval(t, 60),
            // focus 10:00-11:00
            raw(
                "desk",
                t + 10 * MIN,
                t + 20 * MIN,
                Category::Distraction,
                "reddit.com",
                Source::LiveDesktop,
            ),
            // site leakage 10:10-10:20
            raw(
                "pixel",
                t + 15 * MIN,
                t + 25 * MIN,
                Category::PhoneLeakage,
                "instagram",
                Source::LivePhone,
            ),
            // phone leakage beats distraction 10:15-10:25
            raw(
                "desk",
                t + 22 * MIN,
                t + 32 * MIN,
                Category::SplitAttention,
                "youtube.com",
                Source::LiveDesktop,
            ),
            // split attention 10:25-10:32 (overlap with phone 10:25 is phone)
            raw(
                "desk",
                t + 28 * MIN,
                t + 36 * MIN,
                Category::AwayBreak,
                "camera",
                Source::LiveCamera,
            ),
            // away break 10:28-10:36
            raw(
                "desk",
                t + 30 * MIN,
                t + 40 * MIN,
                Category::SensorOffline,
                "heartbeat",
                Source::LiveDesktop,
            ),
            // offline beats everything 10:30-10:40
        ];
        let summary = run(date(10), &raws, &[]);
        // Gross excludes offline only: 60 - 10 = 50.
        assert_eq!(summary.gross_desk_min, 50.0);
        // Away: 10:28-10:30 = 2. The 10:30-10:36 part is offline.
        assert_eq!(summary.away_breaks_min, 2.0);
        // Phone: 10:15-10:25 = 10.
        assert_eq!(summary.phone_leakage_min, 10.0);
        // Site: distraction 10:10-10:15 (5) + split attention 10:25-10:28 (3) = 8.
        assert_eq!(summary.site_leakage_min, 8.0);
        assert_eq!(summary.sensor_offline_min, 10.0);
        // True focus: 10:00-10:10 (10) + 10:40-11:00 (20) = 30.
        assert_eq!(summary.true_net_focus_min, 30.0);
        assert_eq!(summary.focus_density_pct, 60.0);
        assert_eq!(summary.longest_flow_min, 20.0);
    }

    #[test]
    fn away_and_phone_overlaps_never_double_subtract_the_same_minute() {
        let t = local_datetime_to_utc_ms(date(10), 9, TZ);
        let raws = vec![
            study_interval(t, 60),
            raw(
                "desk",
                t + 10 * MIN,
                t + 30 * MIN,
                Category::AwayBreak,
                "camera",
                Source::LiveCamera,
            ),
            raw(
                "pixel",
                t + 20 * MIN,
                t + 40 * MIN,
                Category::PhoneLeakage,
                "instagram",
                Source::LivePhone,
            ),
        ];
        let summary = run(date(10), &raws, &[]);
        assert_eq!(summary.gross_desk_min, 60.0);
        assert_eq!(summary.away_breaks_min, 20.0); // 10-30, wins 20-30
        assert_eq!(summary.phone_leakage_min, 10.0); // 30-40 only
        assert_eq!(summary.true_net_focus_min, 30.0); // 0-10 and 40-60
        assert_eq!(summary.focus_density_pct, 50.0);
        assert_eq!(summary.longest_flow_min, 20.0);
    }

    #[test]
    fn phone_clock_offset_aligns_backfill_onto_desktop_session() {
        let t = local_datetime_to_utc_ms(date(10), 10, TZ);
        let desk = study_interval(t, 60);
        // Phone clock is 10 minutes fast, so it reports 10:10-10:20 for a true 10:00-10:10 event.
        let phone = raw(
            "pixel",
            t + 10 * MIN,
            t + 20 * MIN,
            Category::PhoneLeakage,
            "instagram",
            Source::LivePhone,
        );
        let mut offsets = HashMap::new();
        let unaligned = reconcile_intervals(
            date(10),
            CUTOFF,
            TZ,
            &[desk.clone(), phone.clone()],
            &[],
            &offsets,
            0,
            0,
        )
        .unwrap();
        assert_eq!(unaligned.phone_leakage_min, 10.0); // overlaps 10:10-10:20 anyway

        // Shift the phone event to a time that only overlaps after alignment.
        let late_phone = raw(
            "pixel",
            t + 70 * MIN,
            t + 80 * MIN,
            Category::PhoneLeakage,
            "instagram",
            Source::LivePhone,
        );
        let before = reconcile_intervals(
            date(10),
            CUTOFF,
            TZ,
            &[desk.clone(), late_phone.clone()],
            &[],
            &offsets,
            0,
            0,
        )
        .unwrap();
        assert_eq!(before.phone_leakage_min, 0.0);
        assert_eq!(before.true_net_focus_min, 60.0);

        // Ten minutes fast means subtract 10 minutes to align: offset = -10m.
        offsets.insert("pixel".to_string(), -10 * MIN);
        let after = reconcile_intervals(
            date(10),
            CUTOFF,
            TZ,
            &[desk, late_phone],
            &[],
            &offsets,
            0,
            0,
        )
        .unwrap();
        // Aligned phone time is 11:00-11:10, after the 10:00-11:00 study block.
        assert_eq!(after.phone_leakage_min, 0.0);
        assert_eq!(after.true_net_focus_min, 60.0);
    }

    #[test]
    fn clock_offset_that_creates_full_overlap_is_applied() {
        let t = local_datetime_to_utc_ms(date(10), 10, TZ);
        let desk = study_interval(t, 60);
        let phone = raw(
            "pixel",
            t + 70 * MIN,
            t + 80 * MIN,
            Category::PhoneLeakage,
            "instagram",
            Source::LivePhone,
        );
        let mut offsets = HashMap::new();
        offsets.insert("pixel".to_string(), -15 * MIN);
        let aligned =
            reconcile_intervals(date(10), CUTOFF, TZ, &[desk, phone], &[], &offsets, 0, 0).unwrap();
        assert_eq!(aligned.phone_leakage_min, 5.0); // phone becomes 10:55-11:05
        assert_eq!(aligned.true_net_focus_min, 55.0);
        assert_eq!(aligned.gross_desk_min, 60.0);
    }

    #[test]
    fn soft_whitelist_caps_per_clock_hour_and_turns_overflow_into_leakage() {
        let start = local_datetime_to_utc_ms(date(10), 10, TZ) + 40 * MIN; // 10:40
        let raws = vec![raw(
            "desk",
            start,
            start + 50 * MIN, // 10:40-11:30
            Category::Utility,
            "chatgpt.com",
            Source::LiveDesktop,
        )];
        let rules = vec![rule("chatgpt.com", RuleLabel::Utility, 20)];
        let summary = run(date(10), &raws, &rules);
        assert_eq!(summary.gross_desk_min, 50.0);
        // 20 allowed in the 10:00 hour, 10 overflow, 20 allowed in the 11:00 hour.
        assert_eq!(summary.site_leakage_min, 10.0);
        assert_eq!(summary.true_net_focus_min, 0.0);
        assert_eq!(summary.away_breaks_min, 0.0);
        assert_eq!(summary.focus_density_pct, 0.0);
    }

    #[test]
    fn utility_without_a_cap_is_neutral_and_not_leakage() {
        let t = local_datetime_to_utc_ms(date(10), 10, TZ);
        let raws = vec![raw(
            "desk",
            t,
            t + 30 * MIN,
            Category::Utility,
            "calendar.google.com",
            Source::LiveDesktop,
        )];
        let summary = run(
            date(10),
            &raws,
            &[rule("calendar.google.com", RuleLabel::Utility, 0)],
        );
        assert_eq!(summary.gross_desk_min, 30.0);
        assert_eq!(summary.site_leakage_min, 0.0);
        assert_eq!(summary.true_net_focus_min, 0.0);
        assert_eq!(summary.focus_density_pct, 0.0);
    }

    #[test]
    fn youtube_locked_distraction_overrides_claimed_study_interval() {
        let t = local_datetime_to_utc_ms(date(10), 10, TZ);
        let raws = vec![raw(
            "desk",
            t,
            t + 30 * MIN,
            Category::Study,
            "https://www.youtube.com/watch?v=abc",
            Source::LiveDesktop,
        )];
        let rules = vec![rule("youtube.com", RuleLabel::Distraction, 0)];
        let summary = run(date(10), &raws, &rules);
        assert_eq!(summary.true_net_focus_min, 0.0);
        assert_eq!(summary.site_leakage_min, 30.0);
        assert_eq!(summary.gross_desk_min, 30.0);
    }

    #[test]
    fn sensor_offline_gap_reduces_gross_and_focus() {
        let t = local_datetime_to_utc_ms(date(10), 10, TZ);
        let raws = vec![
            study_interval(t, 60),
            raw(
                "desk",
                t + 20 * MIN,
                t + 35 * MIN,
                Category::SensorOffline,
                "heartbeat",
                Source::LiveDesktop,
            ),
        ];
        let summary = run(date(10), &raws, &[]);
        assert_eq!(summary.gross_desk_min, 45.0);
        assert_eq!(summary.sensor_offline_min, 15.0);
        assert_eq!(summary.true_net_focus_min, 45.0);
        assert_eq!(summary.focus_density_pct, 100.0);
        assert_eq!(summary.longest_flow_min, 25.0);
    }

    #[test]
    fn phone_only_interval_does_not_create_gross_desk_time() {
        let t = local_datetime_to_utc_ms(date(10), 22, TZ);
        let raws = vec![raw(
            "pixel",
            t,
            t + 30 * MIN,
            Category::PhoneLeakage,
            "instagram",
            Source::LivePhone,
        )];
        let summary = run(date(10), &raws, &[]);
        assert_eq!(summary.gross_desk_min, 0.0);
        assert_eq!(summary.phone_leakage_min, 0.0);
        assert_eq!(summary.focus_density_pct, 0.0);
    }

    #[test]
    fn longest_flow_uses_only_unbroken_focus() {
        let t = local_datetime_to_utc_ms(date(10), 8, TZ);
        let raws = vec![
            study_interval(t, 25),
            raw(
                "desk",
                t + 25 * MIN,
                t + 30 * MIN,
                Category::AwayBreak,
                "camera",
                Source::LiveCamera,
            ),
            study_interval(t + 30 * MIN, 40),
        ];
        let summary = run(date(10), &raws, &[]);
        assert_eq!(summary.true_net_focus_min, 65.0);
        assert_eq!(summary.longest_flow_min, 40.0);
    }

    #[test]
    fn amnesty_minutes_restore_focus_but_not_fake_flow() {
        let t = local_datetime_to_utc_ms(date(10), 8, TZ);
        let raws = vec![
            study_interval(t, 30),
            raw(
                "desk",
                t + 30 * MIN,
                t + 40 * MIN,
                Category::Distraction,
                "reddit.com",
                Source::LiveDesktop,
            ),
        ];
        let base =
            reconcile_intervals(date(10), CUTOFF, TZ, &raws, &[], &HashMap::new(), 0, 0).unwrap();
        assert_eq!(base.true_net_focus_min, 30.0);
        assert_eq!(base.site_leakage_min, 10.0);
        let adjusted = reconcile_intervals(
            date(10),
            CUTOFF,
            TZ,
            &raws,
            &[],
            &HashMap::new(),
            0,
            10 * MIN,
        )
        .unwrap();
        assert_eq!(adjusted.true_net_focus_min, 40.0);
        assert_eq!(adjusted.focus_density_pct, 100.0);
        assert_eq!(adjusted.longest_flow_min, 30.0);
        // Amnesty can never restore more than gross time.
        let capped = reconcile_intervals(
            date(10),
            CUTOFF,
            TZ,
            &raws,
            &[],
            &HashMap::new(),
            0,
            999 * MIN,
        )
        .unwrap();
        assert_eq!(capped.true_net_focus_min, 40.0);
    }

    #[test]
    fn db_reconciliation_persists_summary_and_preserves_energy_tag() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("focus.db")).unwrap();
        let t = local_datetime_to_utc_ms(date(10), 9, TZ);
        db.upsert_raw_interval(&study_interval(t, 45)).unwrap();
        db.add_phone_glance(&crate::model::PhoneGlance {
            glance_id: "pixel:1".into(),
            device_id: "unpaired".into(),
            utc_ts: t + 5 * MIN,
        })
        .unwrap();

        let summary = reconcile_and_store(&db, date(10), CUTOFF, TZ).unwrap();
        assert_eq!(summary.true_net_focus_min, 45.0);
        assert_eq!(summary.phone_glances, 1);

        let mut tagged = summary.clone();
        tagged.energy_tag = Some("Steady".into());
        db.upsert_daily_summary(&tagged).unwrap();

        // Add a second block and re-reconcile: tag survives, numbers update.
        db.upsert_raw_interval(&study_interval(t + 60 * MIN, 15))
            .unwrap();
        let updated = reconcile_and_store(&db, date(10), CUTOFF, TZ).unwrap();
        assert_eq!(updated.true_net_focus_min, 60.0);
        assert_eq!(updated.energy_tag.as_deref(), Some("Steady"));
    }

    #[test]
    fn midnight_and_cutoff_boundaries_are_handled_in_every_timezone() {
        for tz in [-8 * 3600, 0, 5 * 3600 + 1800, 13 * 3600] {
            let (start, _end) = logical_day_bounds(date(1), 0, tz).unwrap();
            assert_eq!(
                study_date_for_utc(start - 1, 0, tz),
                NaiveDate::from_ymd_opt(2025, 12, 31).unwrap()
            );
            assert_eq!(study_date_for_utc(start, 0, tz), date(1));
        }
        // Interval crossing New Year's midnight in UTC but not the 4 AM logical boundary.
        let t = local_datetime_to_utc_ms(NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(), 23, 0);
        let interval = study_interval(t, 120);
        let dec31 = run(
            NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
            std::slice::from_ref(&interval),
            &[],
        );
        let jan1 = run(date(1), &[interval], &[]);
        assert_eq!(dec31.true_net_focus_min, 120.0);
        assert_eq!(jan1.true_net_focus_min, 0.0);
    }

    #[test]
    fn rules_need_no_rule_for_study_and_ignore_is_excluded() {
        let t = local_datetime_to_utc_ms(date(10), 12, TZ);
        let raws = vec![
            raw(
                "desk",
                t,
                t + 30 * MIN,
                Category::Unclassified,
                "anki",
                Source::LiveDesktop,
            ),
            raw(
                "desk",
                t + 30 * MIN,
                t + 40 * MIN,
                Category::Study,
                "secret.local",
                Source::LiveDesktop,
            ),
        ];
        let rules = vec![
            sweep_rule("anki", RuleLabel::Study),
            sweep_rule("secret.local", RuleLabel::Ignore),
        ];
        let summary = run(date(10), &raws, &rules);
        assert_eq!(summary.true_net_focus_min, 30.0);
        assert_eq!(summary.gross_desk_min, 30.0); // ignored interval leaves no trace
    }

    fn sweep_rule(key: &str, label: RuleLabel) -> SiteRule {
        SiteRule {
            rule_key: key.into(),
            rule_type: RuleType::App,
            label,
            soft_cap_min_per_hr: 0,
            locked: false,
            updated_utc: 1,
        }
    }
}
