//! Validation-first importer with two explicit modes:
//!
//! - **Smart Merge** (default): deterministic key deduplication, newest
//!   `updated_utc` wins for rules and the course shelf, interval-union merge
//!   (adjacent/overlapping identical intervals coalesce), and all touched
//!   study days are re-reconciled with the interval-union algorithm.
//! - **Full Replace**: restores the provided tables verbatim after writing an
//!   automatic SQLite rollback snapshot. Locked YouTube rules stay locked.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use chrono::NaiveDate;
use rusqlite::params;

use crate::backup::BackupError;
use crate::db::Db;
use crate::model::{CourseItem, DailySummary, RawInterval, RuleLabel, SiteRule};
use crate::reconciler::{local_offset_seconds, logical_day_bounds, reconcile_intervals};
use crate::rulebook::{normalize_rule_key, protected_rule};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    SmartMerge,
    FullReplace,
}

#[derive(Debug, Clone)]
pub struct ImportOptions {
    pub mode: ImportMode,
    /// Required for Full Replace. The pre-import SQLite snapshot is written here.
    pub snapshot_dir: Option<PathBuf>,
    pub now_utc_ms: i64,
    /// Fixed local timezone offset for deterministic tests. `None` uses the
    /// machine's local timezone at the 4 AM boundary.
    pub tz_offset_seconds: Option<i32>,
}

impl ImportOptions {
    pub fn smart_merge(now_utc_ms: i64) -> Self {
        Self {
            mode: ImportMode::SmartMerge,
            snapshot_dir: None,
            now_utc_ms,
            tz_offset_seconds: None,
        }
    }

    pub fn full_replace(now_utc_ms: i64, snapshot_dir: impl Into<PathBuf>) -> Self {
        Self {
            mode: ImportMode::FullReplace,
            snapshot_dir: Some(snapshot_dir.into()),
            now_utc_ms,
            tz_offset_seconds: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub mode: Option<ImportMode>,
    pub files_imported: usize,
    pub snapshot_path: Option<PathBuf>,
    pub intervals_inserted: usize,
    pub intervals_updated: usize,
    pub intervals_skipped: usize,
    pub intervals_coalesced: usize,
    pub rules_inserted: usize,
    pub rules_updated: usize,
    pub rules_skipped: usize,
    pub shelf_inserted: usize,
    pub shelf_updated: usize,
    pub shelf_skipped: usize,
    pub receipts_inserted: usize,
    pub receipts_kept: usize,
    pub summaries_written: usize,
    pub recomputed_dates: Vec<String>,
}

impl ImportReport {
    pub fn mode_name(&self) -> &'static str {
        match self.mode {
            Some(ImportMode::SmartMerge) => "smart_merge",
            Some(ImportMode::FullReplace) => "full_replace",
            None => "none",
        }
    }
}

/// Validate every row in memory, then import atomically. No SQLite write can
/// happen for a bundle with any invalid row.
pub fn import_bundle(
    db: &Db,
    bundle: &crate::backup::BackupBundle,
    options: &ImportOptions,
) -> Result<ImportReport, BackupError> {
    validate_bundle(bundle)?;
    if bundle.is_empty() {
        return Err(BackupError::EmptyBundle);
    }
    if options.mode == ImportMode::FullReplace && options.snapshot_dir.is_none() {
        return Err(BackupError::SnapshotRequired);
    }

    let cutoff = db.cutoff_hour()?;
    let existing_intervals = db.list_raw_intervals()?;
    let existing_rules = db.list_site_rules()?;
    let existing_shelf = db.list_course_shelf()?;
    let existing_summaries = db.list_daily_summaries()?;
    let offsets = db.clock_offsets()?;
    let glances = db.list_phone_glances()?;

    let mut report = ImportReport {
        mode: Some(options.mode),
        files_imported: bundle.file_count(),
        ..ImportReport::default()
    };

    // ------------------------------------------------------------------
    // 1. Merge raw intervals in memory.
    // ------------------------------------------------------------------
    let incoming_daily: BTreeMap<String, DailySummary> = bundle
        .daily_receipts
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|row| (row.study_date.clone(), row))
        .collect();

    let mut raw_table_changed = false;
    let mut final_intervals = existing_intervals.clone();
    let mut recompute_dates: BTreeSet<NaiveDate> = BTreeSet::new();

    match options.mode {
        ImportMode::FullReplace => {
            if bundle.intervals.is_some() {
                raw_table_changed = true;
                final_intervals = bundle.intervals.clone().unwrap_or_default();
                report.intervals_inserted = final_intervals.len();
                // If no receipts were supplied, make sure summaries match the new intervals.
                if bundle.daily_receipts.is_none() {
                    for interval in &final_intervals {
                        recompute_dates.extend(aligned_study_dates(
                            interval,
                            &offsets,
                            cutoff,
                            options.tz_offset_seconds,
                        ));
                    }
                }
            }
        }
        ImportMode::SmartMerge => {
            if bundle.intervals.is_some() {
                raw_table_changed = true;
                let mut merged: BTreeMap<String, RawInterval> = existing_intervals
                    .iter()
                    .cloned()
                    .map(|row| (row.interval_id.clone(), row))
                    .collect();
                for incoming in bundle.intervals.clone().unwrap_or_default() {
                    match merged.get(&incoming.interval_id) {
                        None => {
                            merged.insert(incoming.interval_id.clone(), incoming);
                            report.intervals_inserted += 1;
                        }
                        Some(existing) if existing == &incoming => {
                            report.intervals_skipped += 1;
                        }
                        Some(existing) => {
                            // Identical deterministic key with differing content:
                            // pick the canonical larger row so import order never matters.
                            if canonical_interval_cmp(&incoming, existing) == Ordering::Greater {
                                merged.insert(incoming.interval_id.clone(), incoming);
                                report.intervals_updated += 1;
                            } else {
                                report.intervals_skipped += 1;
                            }
                        }
                    }
                }
                let (coalesced, coalesced_count) =
                    coalesce_intervals(merged.into_values().collect());
                report.intervals_coalesced = coalesced_count;
                final_intervals = coalesced;
                for interval in &final_intervals {
                    recompute_dates.extend(aligned_study_dates(
                        interval,
                        &offsets,
                        cutoff,
                        options.tz_offset_seconds,
                    ));
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // 2. Merge site rules. The YouTube quarantine is re-applied last.
    // ------------------------------------------------------------------
    let mut final_rules: BTreeMap<String, SiteRule> = existing_rules
        .iter()
        .cloned()
        .map(|rule| (rule.rule_key.clone(), rule))
        .collect();
    let mut rules_table_changed = false;
    if let Some(incoming_rules) = &bundle.site_rules {
        rules_table_changed = true;
        match options.mode {
            ImportMode::FullReplace => {
                final_rules.clear();
                for incoming in incoming_rules {
                    let rule = sanitize_incoming_rule(incoming);
                    final_rules.insert(rule.rule_key.clone(), rule);
                }
                report.rules_inserted = final_rules.len();
            }
            ImportMode::SmartMerge => {
                for incoming in incoming_rules {
                    let incoming = sanitize_incoming_rule(incoming);
                    match final_rules.get(&incoming.rule_key) {
                        None => {
                            final_rules.insert(incoming.rule_key.clone(), incoming);
                            report.rules_inserted += 1;
                        }
                        Some(existing) => {
                            // Locked rules can only be replaced by the same protected rule.
                            if existing.locked && !incoming.locked {
                                report.rules_skipped += 1;
                                continue;
                            }
                            match incoming.updated_utc.cmp(&existing.updated_utc) {
                                Ordering::Greater => {
                                    final_rules.insert(incoming.rule_key.clone(), incoming);
                                    report.rules_updated += 1;
                                }
                                Ordering::Less => report.rules_skipped += 1,
                                Ordering::Equal => {
                                    if canonical_rule_cmp(&incoming, existing) == Ordering::Greater
                                    {
                                        final_rules.insert(incoming.rule_key.clone(), incoming);
                                        report.rules_updated += 1;
                                    } else {
                                        report.rules_skipped += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    ensure_protected_rules(&mut final_rules, options.now_utc_ms);

    // ------------------------------------------------------------------
    // 3. Merge the course shelf.
    // ------------------------------------------------------------------
    let mut final_shelf: BTreeMap<String, CourseItem> = existing_shelf
        .iter()
        .cloned()
        .map(|item| (item.playlist_or_video_id.clone(), item))
        .collect();
    let mut shelf_table_changed = false;
    if let Some(incoming_shelf) = &bundle.course_shelf {
        shelf_table_changed = true;
        match options.mode {
            ImportMode::FullReplace => {
                final_shelf.clear();
                for incoming in incoming_shelf {
                    if let Some(existing) = final_shelf.get_mut(&incoming.playlist_or_video_id) {
                        if canonical_shelf_cmp(incoming, existing) == Ordering::Greater {
                            *existing = incoming.clone();
                        }
                    } else {
                        final_shelf.insert(incoming.playlist_or_video_id.clone(), incoming.clone());
                    }
                }
                report.shelf_inserted = final_shelf.len();
            }
            ImportMode::SmartMerge => {
                for incoming in incoming_shelf {
                    match final_shelf.get(&incoming.playlist_or_video_id) {
                        None => {
                            final_shelf
                                .insert(incoming.playlist_or_video_id.clone(), incoming.clone());
                            report.shelf_inserted += 1;
                        }
                        Some(existing) => {
                            let take_incoming =
                                match incoming.updated_utc.cmp(&existing.updated_utc) {
                                    Ordering::Greater => true,
                                    Ordering::Less => false,
                                    Ordering::Equal => {
                                        canonical_shelf_cmp(incoming, existing) == Ordering::Greater
                                    }
                                };
                            if take_incoming {
                                let mut replacement = incoming.clone();
                                // CSV has no playlist JSON column; preserve local enrichment.
                                if replacement.playlist_items_json.is_none() {
                                    replacement.playlist_items_json =
                                        existing.playlist_items_json.clone();
                                }
                                final_shelf
                                    .insert(replacement.playlist_or_video_id.clone(), replacement);
                                report.shelf_updated += 1;
                            } else {
                                report.shelf_skipped += 1;
                            }
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // 4. Build summaries in memory.
    // ------------------------------------------------------------------
    let rules_vec: Vec<SiteRule> = final_rules.values().cloned().collect();
    let mut final_summaries: BTreeMap<String, DailySummary> = existing_summaries
        .iter()
        .cloned()
        .map(|summary| (summary.study_date.clone(), summary))
        .collect();
    let mut summaries_table_changed = false;

    match options.mode {
        ImportMode::FullReplace => {
            if let Some(receipts) = &bundle.daily_receipts {
                summaries_table_changed = true;
                final_summaries.clear();
                for receipt in receipts {
                    let mut row = receipt.clone();
                    row.reconciled_utc = options.now_utc_ms;
                    final_summaries.insert(row.study_date.clone(), row);
                }
                report.receipts_inserted = final_summaries.len();
            }
            if !recompute_dates.is_empty() {
                summaries_table_changed = true;
                recompute_summaries(
                    &mut final_summaries,
                    &recompute_dates,
                    &final_intervals,
                    &rules_vec,
                    &offsets,
                    &glances,
                    db,
                    cutoff,
                    options,
                    &mut report,
                )?;
            }
        }
        ImportMode::SmartMerge => {
            // Receipts are inserted only for dates with no reconciled local summary.
            for receipt in bundle.daily_receipts.clone().unwrap_or_default() {
                if final_summaries.contains_key(&receipt.study_date) {
                    report.receipts_kept += 1;
                } else {
                    let mut row = receipt;
                    row.reconciled_utc = options.now_utc_ms;
                    final_summaries.insert(row.study_date.clone(), row);
                    report.receipts_inserted += 1;
                    summaries_table_changed = true;
                }
            }
            if !recompute_dates.is_empty() {
                summaries_table_changed = true;
                // Energy tags captured from imported receipts before re-reconciling.
                let receipt_tags: HashMap<String, String> = incoming_daily
                    .iter()
                    .filter_map(|(date, row)| {
                        row.energy_tag
                            .clone()
                            .filter(|tag| !tag.is_empty())
                            .map(|tag| (date.clone(), tag))
                    })
                    .collect();
                recompute_summaries_with_tags(
                    &mut final_summaries,
                    &recompute_dates,
                    &final_intervals,
                    &rules_vec,
                    &offsets,
                    &glances,
                    db,
                    cutoff,
                    options,
                    &receipt_tags,
                    &mut report,
                )?;
            }
        }
    }

    // ------------------------------------------------------------------
    // 5. Snapshot (Full Replace) and write everything atomically.
    // ------------------------------------------------------------------
    let snapshot_path = if options.mode == ImportMode::FullReplace {
        let dir = options.snapshot_dir.as_ref().expect("checked above");
        Some(write_pre_import_snapshot(db, dir, options.now_utc_ms)?)
    } else {
        None
    };
    report.snapshot_path = snapshot_path;

    let tx = db.conn().unchecked_transaction()?;

    if raw_table_changed {
        tx.execute("DELETE FROM raw_intervals", [])?;
        for interval in &final_intervals {
            tx.execute(
                "INSERT INTO raw_intervals
                    (interval_id, device_id, start_utc, end_utc, category, app_or_domain, window_title, source)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    interval.interval_id,
                    interval.device_id,
                    interval.start_utc,
                    interval.end_utc,
                    interval.category.as_str(),
                    interval.app_or_domain,
                    interval.window_title,
                    interval.source.as_str(),
                ],
            )?;
        }
    }

    if rules_table_changed {
        tx.execute("DELETE FROM site_rules", [])?;
        for rule in final_rules.values() {
            tx.execute(
                "INSERT INTO site_rules
                    (rule_key, type, label, soft_cap_min_per_hr, locked, updated_utc)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    rule.rule_key,
                    rule.rule_type.as_str(),
                    rule.label.as_str(),
                    rule.soft_cap_min_per_hr,
                    if rule.locked { 1 } else { 0 },
                    rule.updated_utc,
                ],
            )?;
        }
    }

    if shelf_table_changed {
        tx.execute("DELETE FROM course_shelf", [])?;
        for item in final_shelf.values() {
            tx.execute(
                "INSERT INTO course_shelf
                    (playlist_or_video_id, title, url, playlist_items_json, last_position_sec,
                     verified_watch_min, completed, updated_utc)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    item.playlist_or_video_id,
                    item.title,
                    item.url,
                    item.playlist_items_json,
                    item.last_position_sec,
                    item.verified_watch_min,
                    if item.completed { 1 } else { 0 },
                    item.updated_utc,
                ],
            )?;
        }
    }

    if summaries_table_changed {
        tx.execute("DELETE FROM daily_summaries", [])?;
        for summary in final_summaries.values() {
            tx.execute(
                "INSERT INTO daily_summaries
                    (study_date, gross_desk_min, away_breaks_min, phone_leakage_min, site_leakage_min,
                     sensor_offline_min, true_net_focus_min, focus_density_pct, longest_flow_min,
                     phone_glances, energy_tag, reconciled_utc)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    summary.study_date,
                    summary.gross_desk_min,
                    summary.away_breaks_min,
                    summary.phone_leakage_min,
                    summary.site_leakage_min,
                    summary.sensor_offline_min,
                    summary.true_net_focus_min,
                    summary.focus_density_pct,
                    summary.longest_flow_min,
                    summary.phone_glances,
                    summary.energy_tag,
                    summary.reconciled_utc,
                ],
            )?;
        }
    }

    tx.commit()?;
    report.summaries_written = if summaries_table_changed {
        final_summaries.len()
    } else {
        0
    };
    Ok(report)
}

/// Parse, validate, and import canonical CSV files from memory.
pub fn import_csv_files(
    db: &Db,
    files: &BTreeMap<String, Vec<u8>>,
    options: &ImportOptions,
) -> Result<ImportReport, BackupError> {
    let bundle = crate::backup::parse_bundle(files)?;
    import_bundle(db, &bundle, options)
}

fn validate_bundle(bundle: &crate::backup::BackupBundle) -> Result<(), BackupError> {
    let mut errors: Vec<String> = Vec::new();
    if let Some(receipts) = &bundle.daily_receipts {
        for (index, row) in receipts.iter().enumerate() {
            if let Err(error) = row.validate() {
                errors.push(format!("daily row {}: {error}", index + 1));
            }
        }
    }
    if let Some(intervals) = &bundle.intervals {
        for (index, row) in intervals.iter().enumerate() {
            if let Err(error) = row.validate() {
                errors.push(format!("interval row {}: {error}", index + 1));
            }
        }
    }
    if let Some(rules) = &bundle.site_rules {
        for (index, rule) in rules.iter().enumerate() {
            if let Err(error) = rule.validate() {
                errors.push(format!("rule row {}: {error}", index + 1));
            }
        }
    }
    if let Some(shelf) = &bundle.course_shelf {
        for (index, item) in shelf.iter().enumerate() {
            if let Err(error) = item.validate() {
                errors.push(format!("course row {}: {error}", index + 1));
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        let count = errors.len();
        Err(BackupError::Validation(count, errors.join("; ")))
    }
}

fn sanitize_incoming_rule(incoming: &SiteRule) -> SiteRule {
    let rule_key = normalize_rule_key(&incoming.rule_key, incoming.rule_type);
    if let Some(protected) = protected_rule(&rule_key, incoming.updated_utc) {
        return protected;
    }
    SiteRule {
        rule_key,
        ..incoming.clone()
    }
}

fn ensure_protected_rules(rules: &mut BTreeMap<String, SiteRule>, now_utc_ms: i64) {
    for key in crate::db::LOCKED_DISTRACTION_KEYS {
        let should_replace = match rules.get(key) {
            None => true,
            Some(existing) => !(existing.locked && existing.label == RuleLabel::Distraction),
        };
        if should_replace {
            if let Some(protected) = protected_rule(key, now_utc_ms) {
                rules.insert(key.to_string(), protected);
            }
        }
    }
}

fn canonical_interval_cmp(a: &RawInterval, b: &RawInterval) -> Ordering {
    (
        &a.device_id,
        a.start_utc,
        a.end_utc,
        a.category,
        &a.app_or_domain,
        &a.window_title,
        a.source,
        &a.interval_id,
    )
        .cmp(&(
            &b.device_id,
            b.start_utc,
            b.end_utc,
            b.category,
            &b.app_or_domain,
            &b.window_title,
            b.source,
            &b.interval_id,
        ))
}

fn canonical_rule_cmp(a: &SiteRule, b: &SiteRule) -> Ordering {
    (
        a.locked,
        a.label,
        a.rule_type,
        a.soft_cap_min_per_hr,
        &a.rule_key,
    )
        .cmp(&(
            b.locked,
            b.label,
            b.rule_type,
            b.soft_cap_min_per_hr,
            &b.rule_key,
        ))
}

fn canonical_shelf_cmp(a: &CourseItem, b: &CourseItem) -> Ordering {
    (
        &a.title,
        &a.url,
        a.last_position_sec,
        a.verified_watch_min.to_bits(),
        a.completed,
        a.updated_utc,
    )
        .cmp(&(
            &b.title,
            &b.url,
            b.last_position_sec,
            b.verified_watch_min.to_bits(),
            b.completed,
            b.updated_utc,
        ))
}

/// Union-merge intervals that describe the same device, category, app, source,
/// and title and overlap or touch. The deterministic ID is rebuilt from the
/// earliest start so it always matches `<device_id>:<start_utc_ms>:<source>`.
fn coalesce_intervals(mut rows: Vec<RawInterval>) -> (Vec<RawInterval>, usize) {
    rows.sort_by(|a, b| {
        (
            &a.device_id,
            a.category,
            &a.app_or_domain,
            a.source,
            &a.window_title,
            a.start_utc,
            a.end_utc,
            &a.interval_id,
        )
            .cmp(&(
                &b.device_id,
                b.category,
                &b.app_or_domain,
                b.source,
                &b.window_title,
                b.start_utc,
                b.end_utc,
                &b.interval_id,
            ))
    });

    let mut merged: Vec<RawInterval> = Vec::with_capacity(rows.len());
    let mut coalesced = 0usize;
    for row in rows {
        if let Some(last) = merged.last_mut() {
            let same_key = last.device_id == row.device_id
                && last.category == row.category
                && last.app_or_domain == row.app_or_domain
                && last.source == row.source
                && last.window_title == row.window_title;
            if same_key && row.start_utc <= last.end_utc {
                last.end_utc = last.end_utc.max(row.end_utc);
                last.interval_id =
                    crate::model::make_interval_id(&last.device_id, last.start_utc, last.source);
                coalesced += 1;
                continue;
            }
        }
        merged.push(row);
    }
    merged.sort_by(|a, b| {
        (a.start_utc, a.end_utc, &a.interval_id).cmp(&(b.start_utc, b.end_utc, &b.interval_id))
    });
    (merged, coalesced)
}

/// All logical study dates overlapped by an interval after clock alignment.
/// Candidate dates around both UTC endpoints cover every real timezone offset.
fn aligned_study_dates(
    interval: &RawInterval,
    offsets: &HashMap<String, i64>,
    cutoff_hour: u32,
    tz_override: Option<i32>,
) -> Vec<NaiveDate> {
    let offset = if interval.source.is_phone_side() {
        offsets.get(&interval.device_id).copied().unwrap_or(0)
    } else {
        0
    };
    let start = interval.start_utc.saturating_add(offset);
    let end = interval.end_utc.saturating_add(offset);
    if end <= start {
        return Vec::new();
    }
    let utc_date = |ms: i64| {
        chrono::DateTime::from_timestamp_millis(ms)
            .map(|dt| dt.date_naive())
            .unwrap_or_else(|| {
                chrono::DateTime::from_timestamp(0, 0)
                    .expect("epoch")
                    .date_naive()
            })
    };
    let first_utc_date = utc_date(start);
    let last_utc_date = utc_date(end - 1);
    let mut dates = Vec::new();
    let mut candidate = first_utc_date - chrono::Duration::days(1);
    let limit = last_utc_date + chrono::Duration::days(1);
    while candidate <= limit {
        let tz = tz_override.unwrap_or_else(|| local_offset_seconds(candidate, cutoff_hour));
        if let Ok((day_start, day_end)) = logical_day_bounds(candidate, cutoff_hour, tz) {
            if start < day_end && end > day_start {
                dates.push(candidate);
            }
        }
        candidate += chrono::Duration::days(1);
    }
    dates
}

#[allow(clippy::too_many_arguments)]
fn recompute_summaries(
    summaries: &mut BTreeMap<String, DailySummary>,
    dates: &BTreeSet<NaiveDate>,
    intervals: &[RawInterval],
    rules: &[SiteRule],
    offsets: &HashMap<String, i64>,
    glances: &[crate::model::PhoneGlance],
    db: &Db,
    cutoff: u32,
    options: &ImportOptions,
    report: &mut ImportReport,
) -> Result<(), BackupError> {
    recompute_summaries_with_tags(
        summaries,
        dates,
        intervals,
        rules,
        offsets,
        glances,
        db,
        cutoff,
        options,
        &HashMap::new(),
        report,
    )
}

#[allow(clippy::too_many_arguments)]
fn recompute_summaries_with_tags(
    summaries: &mut BTreeMap<String, DailySummary>,
    dates: &BTreeSet<NaiveDate>,
    intervals: &[RawInterval],
    rules: &[SiteRule],
    offsets: &HashMap<String, i64>,
    glances: &[crate::model::PhoneGlance],
    db: &Db,
    cutoff: u32,
    options: &ImportOptions,
    fallback_tags: &HashMap<String, String>,
    report: &mut ImportReport,
) -> Result<(), BackupError> {
    // Glance counts per logical date, aligned by each phone's clock offset.
    let mut glances_by_date: HashMap<NaiveDate, i64> = HashMap::new();
    for date in dates {
        let tz = options
            .tz_offset_seconds
            .unwrap_or_else(|| local_offset_seconds(*date, cutoff));
        let (day_start, day_end) = logical_day_bounds(*date, cutoff, tz)?;
        let mut count = 0i64;
        for glance in glances {
            let offset = offsets.get(&glance.device_id).copied().unwrap_or(0);
            let aligned = glance.utc_ts.saturating_add(offset);
            if aligned >= day_start && aligned < day_end {
                count += 1;
            }
        }
        glances_by_date.insert(*date, count);
    }

    for date in dates {
        let date_key = date.format("%Y-%m-%d").to_string();
        let tz = options
            .tz_offset_seconds
            .unwrap_or_else(|| local_offset_seconds(*date, cutoff));
        let amnesty_ms = db.amnesty_adjusted_millis(&date_key)?;
        let mut summary = reconcile_intervals(
            *date,
            cutoff,
            tz,
            intervals,
            rules,
            offsets,
            glances_by_date.get(date).copied().unwrap_or(0),
            amnesty_ms,
        )?;
        summary.reconciled_utc = options.now_utc_ms;

        let old_tag = summaries
            .get(&date_key)
            .and_then(|existing| existing.energy_tag.clone())
            .filter(|tag| !tag.is_empty());
        summary.energy_tag = old_tag
            .or_else(|| fallback_tags.get(&date_key).cloned())
            .filter(|tag| !tag.is_empty());
        summaries.insert(date_key.clone(), summary);
        report.recomputed_dates.push(date_key);
    }
    Ok(())
}

fn write_pre_import_snapshot(
    db: &Db,
    snapshot_dir: &PathBuf,
    now_utc_ms: i64,
) -> Result<PathBuf, BackupError> {
    std::fs::create_dir_all(snapshot_dir)?;
    let mut candidate = snapshot_dir.join(format!("focus.db.pre-import-{now_utc_ms}.bak"));
    let mut suffix = 1u32;
    while candidate.exists() {
        candidate = snapshot_dir.join(format!("focus.db.pre-import-{now_utc_ms}-{suffix}.bak"));
        suffix += 1;
    }
    Ok(db.snapshot_to(&candidate)?)
}

/// Convert a set of parsed canonical CSV files into a bundle, used by tests
/// and the CLI. Unknown files are rejected.
pub fn parse_and_validate_files(
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<crate::backup::BackupBundle, BackupError> {
    let bundle = crate::backup::parse_bundle(files)?;
    validate_bundle(&bundle)?;
    Ok(bundle)
}

/// HashSet helper retained for callers that only need to know whether a
/// single-file import carries every canonical file.
pub fn has_all_four_files(files: &BTreeMap<String, Vec<u8>>) -> bool {
    let set: HashSet<&str> = files.keys().map(String::as_str).collect();
    crate::backup::csv::CANONICAL_FILES
        .iter()
        .all(|name| set.contains(name))
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
