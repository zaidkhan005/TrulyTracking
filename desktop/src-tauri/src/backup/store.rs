//! Uninstall-proof local backup folder: `Documents/FocusLedger Backups/YYYY-MM-DD/`.
//! Writes the four canonical CSVs atomically and prunes to 7 daily + 4 weekly
//! folders. Nothing is ever stored inside the private app sandbox.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use chrono::{Datelike, NaiveDate};

use crate::backup::{export_bundle_to_dir, BackupError};
use crate::db::Db;

/// Write today's four CSV files outside the app sandbox, then prune old folders.
/// Returns the folder written.
pub fn write_local_backup(
    db: &Db,
    backup_root: &Path,
    backup_date: NaiveDate,
) -> Result<PathBuf, BackupError> {
    std::fs::create_dir_all(backup_root)?;
    let label = backup_date.format("%Y-%m-%d").to_string();
    let target = backup_root.join(&label);
    let temp = backup_root.join(format!(".tmp-{label}-{}", std::process::id()));
    if temp.exists() {
        std::fs::remove_dir_all(&temp)?;
    }
    export_bundle_to_dir(db, &temp)?;

    // Replace the day folder only after a complete new export exists.
    if target.exists() {
        let old = backup_root.join(format!(".old-{label}-{}", std::process::id()));
        if old.exists() {
            std::fs::remove_dir_all(&old)?;
        }
        std::fs::rename(&target, &old)?;
        match std::fs::rename(&temp, &target) {
            Ok(()) => {
                let _ = std::fs::remove_dir_all(&old);
            }
            Err(error) => {
                let _ = std::fs::rename(&old, &target);
                return Err(error.into());
            }
        }
    } else {
        std::fs::rename(&temp, &target)?;
    }
    prune_local_backups(backup_root)?;
    Ok(target)
}

/// Keep the newest 7 daily folders, plus one folder for each of up to 4 older
/// ISO weeks. Only `YYYY-MM-DD` directories are considered; temp folders and
/// unrelated files are ignored.
pub fn prune_local_backups(backup_root: &Path) -> Result<Vec<PathBuf>, BackupError> {
    if !backup_root.is_dir() {
        return Ok(Vec::new());
    }
    let mut dated: Vec<(NaiveDate, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(backup_root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if let Ok(date) = NaiveDate::parse_from_str(&name, "%Y-%m-%d") {
            dated.push((date, entry.path()));
        }
    }
    dated.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    let mut keep: BTreeSet<PathBuf> = dated.iter().take(7).map(|(_, p)| p.clone()).collect();
    let mut weeks: BTreeSet<(i32, u32)> = BTreeSet::new();
    for (date, path) in dated.iter().skip(7) {
        let week = date.iso_week();
        let key = (week.year(), week.week());
        if weeks.len() < 4 && weeks.insert(key) {
            keep.insert(path.clone());
        } else if weeks.len() < 4 {
            // Same ISO week as an already kept newer folder: skip it.
            continue;
        }
    }
    let mut removed = Vec::new();
    for (_, path) in dated {
        if !keep.contains(&path) {
            std::fs::remove_dir_all(&path)?;
            removed.push(path);
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use tempfile::tempdir;

    fn add_days(db: &Db, count: usize) {
        let base = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        for day in 0..count {
            let date = base + chrono::Duration::days(day as i64);
            let mut summary =
                crate::model::DailySummary::empty(date.format("%Y-%m-%d").to_string(), 1);
            summary.gross_desk_min = 60.0;
            summary.true_net_focus_min = 45.0;
            summary.focus_density_pct = 75.0;
            db.upsert_daily_summary(&summary).unwrap();
        }
    }

    fn dated_dirs(root: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|name| !name.starts_with('.'))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn local_backup_writes_four_csv_files_outside_sandbox_and_prunes() {
        let dir = tempdir().unwrap();
        let db = Db::open(dir.path().join("sandbox").join("focus.db")).unwrap();
        add_days(&db, 40);
        let root = dir.path().join("Documents").join("FocusLedger Backups");

        // 40 consecutive daily backups: newest 7 daily + 4 older weekly = 11 kept.
        let start = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let mut last_folder = PathBuf::new();
        for day in 0..40 {
            let date = start + chrono::Duration::days(day);
            last_folder = write_local_backup(&db, &root, date).unwrap();
        }
        let names = dated_dirs(&root);
        assert_eq!(names.len(), 11, "kept: {names:?}");
        assert!(names.contains(&"2026-02-09".to_string())); // newest day
        assert!(!names.contains(&"2026-01-01".to_string())); // too old, not a kept week
        assert!(last_folder.join("focusledger_daily_receipts.csv").is_file());
        assert!(last_folder.join("focusledger_intervals.csv").is_file());
        assert!(last_folder.join("focusledger_site_rules.csv").is_file());
        assert!(last_folder.join("focusledger_course_shelf.csv").is_file());
        // Backup lives outside the DB's sandbox directory.
        assert!(!last_folder.starts_with(dir.path().join("sandbox")));
        // Newest backup parses back cleanly.
        let parsed =
            crate::backup::parse_bundle(&crate::backup::read_backup_dir(&last_folder).unwrap())
                .unwrap();
        assert_eq!(parsed.daily_receipts.unwrap().len(), 40);
    }

    #[test]
    fn rewriting_same_day_folder_is_atomic_and_leaves_no_temp_dirs() {
        let dir = tempdir().unwrap();
        let db = Db::open(dir.path().join("focus.db")).unwrap();
        add_days(&db, 2);
        let root = dir.path().join("backups");
        let date = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        write_local_backup(&db, &root, date).unwrap();
        write_local_backup(&db, &root, date).unwrap();
        let names = dated_dirs(&root);
        assert_eq!(names, vec!["2026-03-01"]);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    }
}
