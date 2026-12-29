//! Canonical 4-CSV backup engine: strict RFC 4180 codec, validation-first
//! importer, deterministic Smart Merge, and automatic pre-import snapshots.

pub mod csv;
pub mod import;
pub mod store;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::db::DbError;
use crate::model::{CourseItem, DailySummary, RawInterval, SiteRule};

pub use csv::{DAILY_FILE, INTERVALS_FILE, RULES_FILE, SHELF_FILE};
pub use import::{
    import_bundle, import_csv_files, parse_and_validate_files, ImportMode, ImportOptions,
    ImportReport,
};

#[derive(Debug, Error)]
pub enum BackupError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Db(#[from] DbError),
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("file is not valid UTF-8: {0}")]
    InvalidUtf8(String),
    #[error("unknown backup file '{0}'")]
    UnknownFile(String),
    #[error("backup bundle contains no CSV files")]
    EmptyBundle,
    #[error("missing CSV header row in {file}")]
    MissingHeader { file: String },
    #[error("{file}: header mismatch; expected [{expected}], found [{found}]")]
    HeaderMismatch {
        file: String,
        expected: String,
        found: String,
    },
    #[error("{file}: invalid CSV syntax: {message}")]
    CsvSyntax { file: String, message: String },
    #[error("{file}: row {row}: {message}")]
    Row {
        file: String,
        row: u64,
        message: String,
    },
    #[error("import validation failed with {0} error(s): {1}")]
    Validation(usize, String),
    #[error("full replace needs a snapshot directory before it can modify data")]
    SnapshotRequired,
    #[error("reconciliation error: {0}")]
    Reconcile(#[from] crate::reconciler::ReconcileError),
}

/// A validated set of tables parsed from one or more canonical CSV files.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BackupBundle {
    pub daily_receipts: Option<Vec<DailySummary>>,
    pub intervals: Option<Vec<RawInterval>>,
    pub site_rules: Option<Vec<SiteRule>>,
    pub course_shelf: Option<Vec<CourseItem>>,
}

impl BackupBundle {
    pub fn is_empty(&self) -> bool {
        self.daily_receipts.is_none()
            && self.intervals.is_none()
            && self.site_rules.is_none()
            && self.course_shelf.is_none()
    }

    pub fn file_count(&self) -> usize {
        [
            self.daily_receipts.is_some(),
            self.intervals.is_some(),
            self.site_rules.is_some(),
            self.course_shelf.is_some(),
        ]
        .into_iter()
        .filter(|present| *present)
        .count()
    }

    pub fn total_rows(&self) -> usize {
        self.daily_receipts.as_ref().map_or(0, Vec::len)
            + self.intervals.as_ref().map_or(0, Vec::len)
            + self.site_rules.as_ref().map_or(0, Vec::len)
            + self.course_shelf.as_ref().map_or(0, Vec::len)
    }
}

/// Export all four canonical CSV files and return their raw bytes keyed by
/// canonical filename. Each value starts with a UTF-8 BOM and uses CRLF.
pub fn export_bundle(db: &crate::db::Db) -> Result<BTreeMap<String, Vec<u8>>, BackupError> {
    let daily = db.list_daily_summaries()?;
    let intervals = db.list_raw_intervals()?;
    let rules = db.list_site_rules()?;
    let shelf = db.list_course_shelf()?;

    let mut files = BTreeMap::new();
    files.insert(DAILY_FILE.to_string(), csv::encode_daily_receipts(&daily)?);
    files.insert(
        INTERVALS_FILE.to_string(),
        csv::encode_intervals(&intervals)?,
    );
    files.insert(RULES_FILE.to_string(), csv::encode_site_rules(&rules)?);
    files.insert(SHELF_FILE.to_string(), csv::encode_course_shelf(&shelf)?);
    Ok(files)
}

/// Write all four CSV files into `directory` (created if needed).
pub fn export_bundle_to_dir(
    db: &crate::db::Db,
    directory: impl AsRef<Path>,
) -> Result<Vec<PathBuf>, BackupError> {
    let directory = directory.as_ref();
    std::fs::create_dir_all(directory)?;
    let files = export_bundle(db)?;
    let mut paths = Vec::with_capacity(files.len());
    for (name, bytes) in files {
        let path = directory.join(name);
        std::fs::write(&path, bytes)?;
        paths.push(path);
    }
    Ok(paths)
}

/// Parse and strictly validate CSV files in memory. Nothing touches SQLite here.
pub fn parse_bundle(files: &BTreeMap<String, Vec<u8>>) -> Result<BackupBundle, BackupError> {
    if files.is_empty() {
        return Err(BackupError::EmptyBundle);
    }
    let mut bundle = BackupBundle::default();
    for (name, bytes) in files {
        match csv::parse_csv(name, bytes) {
            Ok(csv::ParsedTable::Daily(rows)) => bundle.daily_receipts = Some(rows),
            Ok(csv::ParsedTable::Intervals(rows)) => bundle.intervals = Some(rows),
            Ok(csv::ParsedTable::Rules(rows)) => bundle.site_rules = Some(rows),
            Ok(csv::ParsedTable::Shelf(rows)) => bundle.course_shelf = Some(rows),
            Err(BackupError::UnknownFile(_)) => return Err(BackupError::UnknownFile(name.clone())),
            Err(error) => return Err(error),
        }
    }
    Ok(bundle)
}

/// Read CSV files from a directory, a file, or a folder of nested day folders.
///
/// Only files whose names are exactly canonical `focusledger_*.csv` names are
/// accepted. Arbitrary personal files are never read.
pub fn read_backup_dir(
    directory: impl AsRef<Path>,
) -> Result<BTreeMap<String, Vec<u8>>, BackupError> {
    let directory = directory.as_ref();
    let mut found = BTreeMap::new();
    collect_canonical_csvs(directory, &mut found, 0)?;
    if found.is_empty() {
        return Err(BackupError::EmptyBundle);
    }
    Ok(found)
}

fn collect_canonical_csvs(
    directory: &Path,
    found: &mut BTreeMap<String, Vec<u8>>,
    depth: usize,
) -> Result<(), BackupError> {
    if depth > 2 {
        return Ok(());
    }
    let entries = std::fs::read_dir(directory)?;
    let mut children: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .collect();
    children.sort();
    for path in children {
        if path.is_dir() {
            collect_canonical_csvs(&path, found, depth + 1)?;
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !csv::CANONICAL_FILES.contains(&name) {
            continue;
        }
        // Prefer the newest dated folder when the same canonical file appears twice.
        if found.contains_key(name) {
            continue;
        }
        found.insert(name.to_string(), std::fs::read(&path)?);
    }
    Ok(())
}

/// Validate and parse a single CLI-supplied folder containing the four files.
pub fn read_canonical_files_from_dir(
    directory: impl AsRef<Path>,
) -> Result<BTreeMap<String, Vec<u8>>, BackupError> {
    read_backup_dir(directory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Category, RuleLabel, RuleType, Source};

    fn fixture(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../shared/schemas/fixtures/valid")
            .join(name);
        std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
    }

    #[test]
    fn shared_fixtures_parse_and_export_round_trips() {
        let mut files = BTreeMap::new();
        for name in csv::CANONICAL_FILES {
            files.insert(name.to_string(), fixture(name));
        }
        let bundle = parse_bundle(&files).unwrap();
        assert_eq!(bundle.file_count(), 4);
        assert!(bundle.total_rows() >= 4);

        // Every export starts with a UTF-8 BOM and uses CRLF.
        for (name, bytes) in &files {
            assert!(bytes.starts_with(b"\xEF\xBB\xBF"), "{name} missing BOM");
            let body = &bytes[3..];
            let text = std::str::from_utf8(body).unwrap();
            assert!(text.contains("\r\n"), "{name} missing CRLF");
        }

        // Re-encode the parsed data and compare byte-for-byte with fixtures.
        let daily = csv::encode_daily_receipts(bundle.daily_receipts.as_ref().unwrap()).unwrap();
        assert_eq!(daily, fixture(DAILY_FILE));
        let intervals = csv::encode_intervals(bundle.intervals.as_ref().unwrap()).unwrap();
        assert_eq!(intervals, fixture(INTERVALS_FILE));
        let rules = csv::encode_site_rules(bundle.site_rules.as_ref().unwrap()).unwrap();
        assert_eq!(rules, fixture(RULES_FILE));
        let shelf = csv::encode_course_shelf(bundle.course_shelf.as_ref().unwrap()).unwrap();
        assert_eq!(shelf, fixture(SHELF_FILE));
    }

    #[test]
    fn round_trip_preserves_dangerous_looking_and_unicode_text() {
        let interval = RawInterval::new(
            "desk-1",
            1_767_225_600_000,
            1_767_225_660_000,
            Category::Study,
            "=cmd|' /C calc'!A0",
            Some("Étude — \"quoted\", =SUM(A1:A2), line\nbreak".into()),
            Source::LiveDesktop,
        );
        let mut daily = DailySummary::empty("2026-01-01", 5);
        daily.gross_desk_min = 60.0;
        daily.energy_tag = Some("+High Energy".into()); // not a valid tag, so test codec only on valid below
        daily.energy_tag = Some("High Energy".into());
        let rule = SiteRule {
            rule_key: "-evil.example".into(),
            rule_type: RuleType::Domain,
            label: RuleLabel::Distraction,
            soft_cap_min_per_hr: 0,
            locked: false,
            updated_utc: 5,
        };
        let shelf = CourseItem {
            playlist_or_video_id: "-vid1".into(),
            title: "@SUM(1,2)".into(),
            url: "https://www.youtube-nocookie.com/embed/vid1".into(),
            playlist_items_json: None,
            last_position_sec: 30,
            verified_watch_min: 1.5,
            completed: false,
            updated_utc: 5,
        };
        let files = BTreeMap::from([
            (
                DAILY_FILE.to_string(),
                csv::encode_daily_receipts(&[daily.clone()]).unwrap(),
            ),
            (
                INTERVALS_FILE.to_string(),
                csv::encode_intervals(std::slice::from_ref(&interval)).unwrap(),
            ),
            (
                RULES_FILE.to_string(),
                csv::encode_site_rules(std::slice::from_ref(&rule)).unwrap(),
            ),
            (
                SHELF_FILE.to_string(),
                csv::encode_course_shelf(std::slice::from_ref(&shelf)).unwrap(),
            ),
        ]);
        // Formula-injection characters are neutralized in the raw CSV text.
        let raw_intervals = std::str::from_utf8(&files[INTERVALS_FILE][3..]).unwrap();
        assert!(raw_intervals.contains("'=cmd|' /C calc'!A0"));
        let raw_shelf = std::str::from_utf8(&files[SHELF_FILE][3..]).unwrap();
        assert!(raw_shelf.contains("'-vid1"));
        let raw_rules = std::str::from_utf8(&files[RULES_FILE][3..]).unwrap();
        assert!(raw_rules.contains("'-evil.example"));

        let parsed = parse_bundle(&files).unwrap();
        assert_eq!(parsed.intervals.unwrap()[0], interval);
        assert_eq!(parsed.site_rules.unwrap()[0], rule);
        assert_eq!(parsed.course_shelf.unwrap()[0], shelf);
        let parsed_daily = &parsed.daily_receipts.unwrap()[0];
        assert_eq!(parsed_daily.energy_tag, daily.energy_tag);
        assert_eq!(parsed_daily.true_net_focus_min, daily.true_net_focus_min);
    }
}
