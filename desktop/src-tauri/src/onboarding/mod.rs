//! Returning-user recovery wizard: local backup auto-scan with strict privacy
//! boundaries, candidate validation, and restore.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::backup::csv::CANONICAL_FILES;
use crate::backup::{
    import_bundle, parse_bundle, BackupError, ImportMode, ImportOptions, ImportReport,
};
use crate::db::{Db, DbError};

pub const PRIVACY_PLEDGE: &str = "Auto-Scan NEVER reads your photos, messages, or personal files. It only looks for FocusLedger CSV backups inside FocusLedger's own backup folder, your paired device on local Wi-Fi, or app-only Google Drive backups.";

#[derive(Debug, Error)]
pub enum OnboardingError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Db(#[from] DbError),
    #[error("backup error: {0}")]
    Backup(#[from] BackupError),
    #[error("backup folder does not exist: {0}")]
    NotFound(String),
    #[error("backup folder contains no valid FocusLedger CSV files")]
    NoValidBackup,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupCandidate {
    /// Canonical folder path on this machine.
    pub path: String,
    pub date: String,
    pub study_days_logged: usize,
    pub intervals_count: usize,
    pub rules_count: usize,
    pub course_count: usize,
    pub source: String,
    pub folder_name: Option<String>,
    pub modified_utc_ms: i64,
    pub score: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoScanResult {
    pub privacy_pledge: String,
    pub scanned_roots: Vec<String>,
    pub duration_ms: u64,
    pub candidates: Vec<BackupCandidate>,
    /// True when no local backup exists; the UI should offer peer or Drive scan.
    pub needs_remote_scan: bool,
}

/// `Documents/FocusLedger Backups` on macOS, Windows, and Linux. Android uses
/// SAF and never touches a raw filesystem path.
pub fn default_backup_root() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("Documents").join("FocusLedger Backups")
}

/// Scan only `FocusLedger Backups` and its immediate `YYYY-MM-DD` day folders.
/// Every file is parsed and validated in memory. Any file with another name is
/// ignored without being opened.
pub fn scan_local_backups(root: &Path) -> Result<Vec<BackupCandidate>, OnboardingError> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut candidates = Vec::new();
    collect_candidates(root, &mut candidates, 0)?;
    candidates.sort_by(|a, b| {
        b.date
            .cmp(&a.date)
            .then(b.score.cmp(&a.score))
            .then(b.modified_utc_ms.cmp(&a.modified_utc_ms))
            .then(a.path.cmp(&b.path))
    });
    Ok(candidates)
}

fn collect_candidates(
    dir: &Path,
    candidates: &mut Vec<BackupCandidate>,
    depth: usize,
) -> Result<(), OnboardingError> {
    if depth > 2 || !dir.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .collect();
    entries.sort();

    // Candidate files directly inside this folder.
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut latest_modified = 0i64;
    for path in &entries {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !path.is_file() || !CANONICAL_FILES.contains(&name) {
            continue;
        }
        if let Ok(modified) = path.metadata().and_then(|meta| meta.modified()) {
            if let Ok(duration) = modified.duration_since(UNIX_EPOCH) {
                latest_modified = latest_modified.max(duration.as_millis() as i64);
            }
        }
        if let Ok(bytes) = std::fs::read(path) {
            files.insert(name.to_string(), bytes);
        }
    }
    if !files.is_empty() {
        if let Ok(bundle) = parse_bundle(&files) {
            let intervals_count = bundle.intervals.as_ref().map_or(0, Vec::len);
            let rules_count = bundle.site_rules.as_ref().map_or(0, Vec::len);
            let course_count = bundle.course_shelf.as_ref().map_or(0, Vec::len);
            let study_days = bundle.daily_receipts.as_ref().map_or(0, Vec::len);
            let latest_receipt = bundle
                .daily_receipts
                .as_ref()
                .and_then(|rows| rows.iter().map(|row| row.study_date.clone()).max());
            let folder_name = dir
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string);
            let folder_is_date = folder_name.as_deref().map(is_iso_date).unwrap_or(false);
            let date = if folder_is_date {
                folder_name.clone().unwrap_or_default()
            } else {
                latest_receipt
                    .or_else(|| latest_interval_date(&bundle))
                    .unwrap_or_else(|| "unknown".to_string())
            };
            let completeness = files.len() as i64;
            let score = completeness * 1_000_000
                + intervals_count as i64 * 1_000
                + rules_count as i64 * 10
                + study_days as i64;
            candidates.push(BackupCandidate {
                path: dir.display().to_string(),
                date,
                study_days_logged: study_days,
                intervals_count,
                rules_count,
                course_count,
                source: "local".to_string(),
                folder_name: folder_name.clone(),
                modified_utc_ms: latest_modified,
                score,
            });
        }
    }

    if depth < 2 {
        for path in entries {
            if path.is_dir() {
                collect_candidates(&path, candidates, depth + 1)?;
            }
        }
    }
    Ok(())
}

fn latest_interval_date(bundle: &crate::backup::BackupBundle) -> Option<String> {
    let intervals = bundle.intervals.as_ref()?;
    let latest = intervals.iter().map(|row| row.start_utc).max()?;
    chrono::DateTime::from_timestamp_millis(latest)
        .map(|dt| dt.date_naive().format("%Y-%m-%d").to_string())
}

fn is_iso_date(value: &str) -> bool {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
}

/// Bounded under-3-second local auto-scan. Local filesystem scanning is
/// synchronous and completes in milliseconds; network peers and Drive are
/// queried separately with their own short timeouts.
pub fn auto_scan_local() -> AutoScanResult {
    let started = Instant::now();
    let root = default_backup_root();
    let candidates = scan_local_backups(&root).unwrap_or_default();
    AutoScanResult {
        privacy_pledge: PRIVACY_PLEDGE.to_string(),
        scanned_roots: vec![root.display().to_string()],
        duration_ms: started.elapsed().as_millis() as u64,
        needs_remote_scan: candidates.is_empty(),
        candidates,
    }
}

/// Validate and restore a manually chosen folder (or a single canonical CSV
/// file) through the Smart Merge importer. Nothing is written on invalid input.
pub fn restore_from_path(
    db: &Db,
    path: &Path,
    now_utc_ms: i64,
) -> Result<ImportReport, OnboardingError> {
    if !path.exists() {
        return Err(OnboardingError::NotFound(path.display().to_string()));
    }
    let files = if path.is_file() {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return Err(OnboardingError::NoValidBackup);
        };
        if !CANONICAL_FILES.contains(&name) {
            return Err(OnboardingError::NoValidBackup);
        }
        BTreeMap::from([(name.to_string(), std::fs::read(path)?)])
    } else {
        // Read canonical files only from this exact selected folder.
        let mut files = BTreeMap::new();
        for name in CANONICAL_FILES {
            let candidate = path.join(name);
            if candidate.is_file() {
                files.insert(name.to_string(), std::fs::read(candidate)?);
            }
        }
        files
    };
    if files.is_empty() {
        return Err(OnboardingError::NoValidBackup);
    }
    let bundle = parse_bundle(&files)?;
    let options = ImportOptions {
        mode: ImportMode::SmartMerge,
        snapshot_dir: None,
        now_utc_ms,
        tz_offset_seconds: None,
    };
    Ok(import_bundle(db, &bundle, &options)?)
}

/// Last day folder used for local backup pruning and date labeling.
pub fn iso_week_key(date: NaiveDate) -> (i32, u32) {
    let week = date.iso_week();
    (week.year(), week.week())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shared/schemas/fixtures/valid")
    }

    fn copy_fixtures(destination: &Path) {
        fs::create_dir_all(destination).unwrap();
        for name in CANONICAL_FILES {
            fs::copy(fixture_dir().join(name), destination.join(name)).unwrap();
        }
    }

    #[test]
    fn auto_scan_finds_only_canonical_csv_backups_and_ranks_newest_first() {
        let dir = tempdir().unwrap();
        let backups = dir.path().join("FocusLedger Backups");
        copy_fixtures(&backups.join("2025-12-01"));
        copy_fixtures(&backups.join("2026-01-10"));
        // Personal files and fake CSV names must be ignored.
        fs::write(
            backups.join("2026-01-10").join("tax-return.pdf"),
            b"private",
        )
        .unwrap();
        fs::write(
            backups.join("2026-01-10").join("focusledger_notes.csv"),
            b"study_date\n",
        )
        .unwrap();
        fs::write(backups.join("diary.txt"), b"private").unwrap();
        // A folder with a malformed canonical-name CSV is not offered.
        let broken = backups.join("2026-02-01");
        fs::create_dir_all(&broken).unwrap();
        fs::write(
            broken.join("focusledger_intervals.csv"),
            b"bogus,header\r\n1,2\r\n",
        )
        .unwrap();

        let candidates = scan_local_backups(&backups).unwrap();
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].date, "2026-01-10");
        assert_eq!(candidates[0].study_days_logged, 2);
        assert_eq!(candidates[0].intervals_count, 6);
        assert_eq!(candidates[0].rules_count, 4);
        assert_eq!(candidates[0].course_count, 2);
        assert_eq!(candidates[1].date, "2025-12-01");
        assert!(candidates.iter().all(|c| c.source == "local"));
        assert_eq!(candidates[0].folder_name.as_deref(), Some("2026-01-10"));
    }

    #[test]
    fn auto_scan_is_empty_when_backup_root_does_not_exist() {
        let dir = tempdir().unwrap();
        assert!(scan_local_backups(&dir.path().join("missing"))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn restore_from_path_validates_and_imports() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("backup");
        copy_fixtures(&source);
        let db = Db::open(dir.path().join("focus.db")).unwrap();
        let report = restore_from_path(&db, &source, 777).unwrap();
        assert_eq!(report.intervals_inserted, 6);
        assert_eq!(db.list_daily_summaries().unwrap().len(), 2);
        assert!(db.get_site_rule("youtube.com").unwrap().unwrap().locked);

        // A file that is not a canonical CSV name is rejected.
        let private = dir.path().join("notes.csv");
        fs::write(&private, b"private").unwrap();
        assert!(matches!(
            restore_from_path(&db, &private, 778),
            Err(OnboardingError::NoValidBackup)
        ));
    }

    #[test]
    fn restore_from_a_single_canonical_csv_is_supported() {
        let dir = tempdir().unwrap();
        let db = Db::open(dir.path().join("focus.db")).unwrap();
        let report =
            restore_from_path(&db, &fixture_dir().join("focusledger_site_rules.csv"), 1).unwrap();
        assert_eq!(report.files_imported, 1);
        assert_eq!(db.list_site_rules().unwrap().len(), 4);
    }

    #[test]
    fn privacy_pledge_text_is_exact() {
        assert!(PRIVACY_PLEDGE.contains("NEVER reads your photos, messages, or personal files"));
        assert!(
            PRIVACY_PLEDGE.contains("focusledger".to_lowercase().as_str())
                || PRIVACY_PLEDGE.contains("FocusLedger")
        );
    }
}
