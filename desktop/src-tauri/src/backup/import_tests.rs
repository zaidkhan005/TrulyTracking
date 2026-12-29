use super::*;
use crate::backup::csv::{
    encode_course_shelf, encode_daily_receipts, encode_intervals, encode_site_rules, DAILY_FILE,
    INTERVALS_FILE, RULES_FILE, SHELF_FILE,
};
use crate::backup::{export_bundle, parse_bundle, BackupBundle};
use crate::model::{Category, RuleType, Source};
use std::path::Path;
use tempfile::tempdir;

const T0: i64 = 1_768_017_600_000; // 2026-01-10T04:00:00Z
const MIN: i64 = 60_000;

fn fixture_files() -> BTreeMap<String, Vec<u8>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shared/schemas/fixtures/valid");
    crate::backup::csv::CANONICAL_FILES
        .iter()
        .map(|name| (name.to_string(), std::fs::read(dir.join(name)).unwrap()))
        .collect()
}

fn opts_smart(now: i64) -> ImportOptions {
    ImportOptions {
        mode: ImportMode::SmartMerge,
        snapshot_dir: None,
        now_utc_ms: now,
        tz_offset_seconds: Some(0),
    }
}

fn opts_replace(now: i64, dir: &Path) -> ImportOptions {
    ImportOptions {
        mode: ImportMode::FullReplace,
        snapshot_dir: Some(dir.to_path_buf()),
        now_utc_ms: now,
        tz_offset_seconds: Some(0),
    }
}

fn interval(
    device: &str,
    start: i64,
    end: i64,
    category: Category,
    app: &str,
    title: Option<&str>,
    source: Source,
) -> RawInterval {
    RawInterval::new(
        device,
        start,
        end,
        category,
        app,
        title.map(str::to_string),
        source,
    )
}

fn rule(key: &str, label: RuleLabel, cap: i64, updated_utc: i64) -> SiteRule {
    SiteRule {
        rule_key: key.into(),
        rule_type: RuleType::Domain,
        label,
        soft_cap_min_per_hr: cap,
        locked: false,
        updated_utc,
    }
}

fn shelf(id: &str, title: &str, position: i64, updated_utc: i64) -> CourseItem {
    CourseItem {
        playlist_or_video_id: id.into(),
        title: title.into(),
        url: format!("https://www.youtube-nocookie.com/embed/{id}"),
        playlist_items_json: None,
        last_position_sec: position,
        verified_watch_min: 1.0,
        completed: false,
        updated_utc,
    }
}

#[test]
fn smart_import_of_shared_fixtures_reconciles_and_preserves_energy_tags() {
    let dir = tempdir().unwrap();
    let db = Db::open(dir.path().join("focus.db")).unwrap();
    let files = fixture_files();
    let report = import_csv_files(&db, &files, &opts_smart(50_000)).unwrap();
    assert_eq!(report.files_imported, 4);
    assert_eq!(report.intervals_inserted, 6);
    assert_eq!(report.receipts_inserted, 2);
    assert_eq!(report.recomputed_dates, vec!["2026-01-10", "2026-01-11"]);
    assert!(report.snapshot_path.is_none());

    let day10 = db.get_daily_summary("2026-01-10").unwrap().unwrap();
    assert_eq!(day10.gross_desk_min, 85.0);
    assert_eq!(day10.away_breaks_min, 5.0);
    assert_eq!(day10.phone_leakage_min, 5.0);
    assert_eq!(day10.site_leakage_min, 0.0);
    assert_eq!(day10.true_net_focus_min, 75.0);
    assert_eq!(day10.focus_density_pct, 88.24);
    assert_eq!(day10.longest_flow_min, 45.0);
    assert_eq!(day10.energy_tag.as_deref(), Some("Steady"));
    assert_eq!(day10.reconciled_utc, 50_000);

    let day11 = db.get_daily_summary("2026-01-11").unwrap().unwrap();
    assert_eq!(day11.gross_desk_min, 70.0);
    assert_eq!(day11.site_leakage_min, 10.0);
    assert_eq!(day11.true_net_focus_min, 60.0);
    assert_eq!(day11.focus_density_pct, 85.71);
    assert_eq!(day11.energy_tag.as_deref(), Some("Tired"));

    // Rules from the fixture merged with the two permanent locked seeds.
    let rules = db.list_site_rules().unwrap();
    assert_eq!(rules.len(), 4);
    for key in ["youtube.com", "youtu.be"] {
        let locked = db.get_site_rule(key).unwrap().unwrap();
        assert_eq!(locked.label, RuleLabel::Distraction);
        assert!(locked.locked);
    }
    assert_eq!(
        db.get_site_rule("docs.google.com").unwrap().unwrap().label,
        RuleLabel::Study
    );
    assert_eq!(
        db.get_site_rule("chatgpt.com")
            .unwrap()
            .unwrap()
            .soft_cap_min_per_hr,
        15
    );
    assert_eq!(db.list_course_shelf().unwrap().len(), 2);

    // Exporting again yields four valid canonical CSVs that round-trip.
    let exported = export_bundle(&db).unwrap();
    assert_eq!(exported.len(), 4);
    let reparsed = parse_bundle(&exported).unwrap();
    assert_eq!(reparsed.file_count(), 4);
    assert_eq!(reparsed.intervals.unwrap().len(), 6);
    assert_eq!(reparsed.daily_receipts.unwrap().len(), 2);
}

#[test]
fn smart_import_is_idempotent() {
    let dir = tempdir().unwrap();
    let db = Db::open(dir.path().join("focus.db")).unwrap();
    let files = fixture_files();
    import_csv_files(&db, &files, &opts_smart(100)).unwrap();
    let before_intervals = db.list_raw_intervals().unwrap();
    let before_rules = db.list_site_rules().unwrap();
    let before_shelf = db.list_course_shelf().unwrap();
    let before_summaries: Vec<_> = db
        .list_daily_summaries()
        .unwrap()
        .into_iter()
        .map(|mut row| {
            row.reconciled_utc = 0;
            row
        })
        .collect();

    let second = import_csv_files(&db, &files, &opts_smart(200)).unwrap();
    assert_eq!(second.intervals_inserted, 0);
    assert_eq!(second.intervals_skipped, 6);
    assert_eq!(second.intervals_coalesced, 0);
    assert_eq!(second.receipts_inserted, 0);
    assert_eq!(second.receipts_kept, 2);
    assert_eq!(db.list_raw_intervals().unwrap(), before_intervals);
    assert_eq!(db.list_site_rules().unwrap(), before_rules);
    assert_eq!(db.list_course_shelf().unwrap(), before_shelf);
    let after_summaries: Vec<_> = db
        .list_daily_summaries()
        .unwrap()
        .into_iter()
        .map(|mut row| {
            row.reconciled_utc = 0;
            row
        })
        .collect();
    assert_eq!(after_summaries, before_summaries);
}

#[test]
fn validation_failure_never_touches_sqlite_or_creates_snapshot() {
    let dir = tempdir().unwrap();
    let db = Db::open(dir.path().join("focus.db")).unwrap();
    db.classify_subject("existing.example", RuleType::Domain, RuleLabel::Study, 0, 1)
        .unwrap();
    let mut bad = parse_bundle(&fixture_files()).unwrap();
    bad.intervals.as_mut().unwrap()[0].end_utc = bad.intervals.as_ref().unwrap()[0].start_utc;

    let snapshot_dir = dir.path().join("snapshots");
    let error = import_bundle(&db, &bad, &opts_replace(500, &snapshot_dir)).unwrap_err();
    assert!(matches!(error, BackupError::Validation(1, _)), "{error:?}");
    assert_eq!(db.list_raw_intervals().unwrap().len(), 0);
    assert_eq!(db.list_site_rules().unwrap().len(), 3);
    assert!(!snapshot_dir.exists());

    // Malformed CSV text also fails before any write.
    let mut files = fixture_files();
    let bytes = files.get_mut(RULES_FILE).unwrap();
    let text = std::str::from_utf8(&bytes[3..])
        .unwrap()
        .replace("Study", "Nap");
    *bytes = [b"\xEF\xBB\xBF".as_slice(), text.as_bytes()].concat();
    assert!(import_csv_files(&db, &files, &opts_smart(600)).is_err());
    assert_eq!(db.list_raw_intervals().unwrap().len(), 0);
}

#[test]
fn smart_merge_newest_updated_wins_and_preserves_local_enrichment() {
    let dir = tempdir().unwrap();
    let db = Db::open(dir.path().join("focus.db")).unwrap();

    // Seed local state at t = 1000.
    db.upsert_site_rule(&rule("docs.google.com", RuleLabel::Utility, 0, 1000))
        .unwrap();
    db.upsert_site_rule(&rule("old.example", RuleLabel::Study, 0, 1000))
        .unwrap();
    let mut local_course = shelf("vid1", "Local title", 10, 1000);
    local_course.playlist_items_json = Some("[\"vid1\",\"vid2\"]".into());
    db.upsert_course_item(&local_course).unwrap();

    let incoming = BackupBundle {
        daily_receipts: None,
        intervals: None,
        // docs wins (2000 > 1000); old.example loses (500 < 1000); new inserts.
        site_rules: Some(vec![
            rule("docs.google.com", RuleLabel::Study, 0, 2000),
            rule("old.example", RuleLabel::Distraction, 0, 500),
            rule("new.example", RuleLabel::Utility, 25, 1500),
        ]),
        // vid1 wins (2000 > 1000); vid2 inserts.
        course_shelf: Some(vec![
            shelf("vid1", "Newer title", 120, 2000),
            shelf("vid2", "Second video", 0, 900),
        ]),
    };
    let report = import_bundle(&db, &incoming, &opts_smart(3000)).unwrap();
    assert_eq!(report.rules_inserted, 1);
    assert_eq!(report.rules_updated, 1);
    assert_eq!(report.rules_skipped, 1);
    assert_eq!(report.shelf_inserted, 1);
    assert_eq!(report.shelf_updated, 1);

    assert_eq!(
        db.get_site_rule("docs.google.com").unwrap().unwrap().label,
        RuleLabel::Study
    );
    assert_eq!(
        db.get_site_rule("old.example").unwrap().unwrap().label,
        RuleLabel::Study
    );
    assert_eq!(
        db.get_site_rule("new.example")
            .unwrap()
            .unwrap()
            .soft_cap_min_per_hr,
        25
    );

    let vid1 = db
        .list_course_shelf()
        .unwrap()
        .into_iter()
        .find(|item| item.playlist_or_video_id == "vid1")
        .unwrap();
    assert_eq!(vid1.title, "Newer title");
    assert_eq!(vid1.last_position_sec, 120);
    // CSV cannot carry playlist JSON; local enrichment survives a newer CSV row.
    assert_eq!(
        vid1.playlist_items_json.as_deref(),
        Some("[\"vid1\",\"vid2\"]")
    );

    // An older course row is ignored, including its position.
    let older = BackupBundle {
        daily_receipts: None,
        intervals: None,
        site_rules: None,
        course_shelf: Some(vec![shelf("vid1", "Stale title", 0, 1500)]),
    };
    let report = import_bundle(&db, &older, &opts_smart(4000)).unwrap();
    assert_eq!(report.shelf_updated, 0);
    assert_eq!(report.shelf_skipped, 1);
    let vid1_again = db
        .list_course_shelf()
        .unwrap()
        .into_iter()
        .find(|item| item.playlist_or_video_id == "vid1")
        .unwrap();
    assert_eq!(vid1_again.title, "Newer title");
    assert_eq!(vid1_again.last_position_sec, 120);
}

#[test]
fn interval_union_merge_coalesces_adjacent_and_overlapping_identical_intervals() {
    let dir = tempdir().unwrap();
    let db = Db::open(dir.path().join("focus.db")).unwrap();
    db.upsert_site_rule(&rule("docs.google.com", RuleLabel::Study, 0, 1))
        .unwrap();
    // Local: 04:00-04:20 and 04:25-04:40 (gap).
    db.upsert_raw_interval(&interval(
        "desk",
        T0,
        T0 + 20 * MIN,
        Category::Study,
        "docs.google.com",
        Some("Ch1"),
        Source::LiveDesktop,
    ))
    .unwrap();
    db.upsert_raw_interval(&interval(
        "desk",
        T0 + 25 * MIN,
        T0 + 40 * MIN,
        Category::Study,
        "docs.google.com",
        Some("Ch1"),
        Source::LiveDesktop,
    ))
    .unwrap();

    // Incoming fills 04:20-04:25 (adjacent to both) and overlaps 04:35-04:55.
    let incoming = BackupBundle {
        daily_receipts: None,
        intervals: Some(vec![
            interval(
                "desk",
                T0 + 20 * MIN,
                T0 + 25 * MIN,
                Category::Study,
                "docs.google.com",
                Some("Ch1"),
                Source::LiveDesktop,
            ),
            interval(
                "desk",
                T0 + 35 * MIN,
                T0 + 55 * MIN,
                Category::Study,
                "docs.google.com",
                Some("Ch1"),
                Source::LiveDesktop,
            ),
        ]),
        site_rules: None,
        course_shelf: None,
    };
    let report = import_bundle(&db, &incoming, &opts_smart(9000)).unwrap();
    assert_eq!(report.intervals_inserted, 2);
    // Four raw rows collapse into one 04:00-04:55 interval.
    assert_eq!(report.intervals_coalesced, 3);
    let raws = db.list_raw_intervals().unwrap();
    assert_eq!(raws.len(), 1);
    assert_eq!(raws[0].start_utc, T0);
    assert_eq!(raws[0].end_utc, T0 + 55 * MIN);
    assert_eq!(raws[0].interval_id, format!("desk:{T0}:live_desktop"));

    // Different window title is a different logical activity and never merges.
    let other_title = BackupBundle {
        daily_receipts: None,
        intervals: Some(vec![
            interval(
                "desk",
                T0 + 55 * MIN,
                T0 + 60 * MIN,
                Category::Study,
                "docs.google.com",
                Some("Ch2"),
                Source::LiveDesktop,
            ),
            interval(
                "desk",
                T0 + 60 * MIN,
                T0 + 65 * MIN,
                Category::Study,
                "docs.google.com",
                Some("Ch2"),
                Source::LiveDesktop,
            ),
        ]),
        site_rules: None,
        course_shelf: None,
    };
    let report = import_bundle(&db, &other_title, &opts_smart(10_000)).unwrap();
    assert_eq!(report.intervals_coalesced, 1);
    let raws = db.list_raw_intervals().unwrap();
    assert_eq!(raws.len(), 2);
    let summary = db.get_daily_summary("2026-01-10").unwrap().unwrap();
    assert_eq!(summary.gross_desk_min, 65.0);
    assert_eq!(summary.true_net_focus_min, 65.0);
    assert_eq!(summary.longest_flow_min, 65.0);
}

#[test]
fn smart_merge_is_order_independent_for_conflicting_and_equal_timestamps() {
    let bundle_a = BackupBundle {
        daily_receipts: None,
        intervals: Some(vec![RawInterval {
            interval_id: format!("desk:{T0}:live_desktop"),
            device_id: "desk".into(),
            start_utc: T0,
            end_utc: T0 + 30 * MIN,
            category: Category::Study,
            app_or_domain: "docs.google.com".into(),
            window_title: None,
            source: Source::LiveDesktop,
        }]),
        site_rules: Some(vec![rule("tie.example", RuleLabel::Study, 0, 777)]),
        course_shelf: Some(vec![shelf("tie", "Alpha", 1, 555)]),
    };
    let bundle_b = BackupBundle {
        daily_receipts: None,
        intervals: Some(vec![RawInterval {
            interval_id: format!("desk:{T0}:live_desktop"),
            device_id: "desk".into(),
            start_utc: T0,
            end_utc: T0 + 45 * MIN,
            category: Category::Study,
            app_or_domain: "docs.google.com".into(),
            window_title: None,
            source: Source::LiveDesktop,
        }]),
        site_rules: Some(vec![rule("tie.example", RuleLabel::Distraction, 0, 777)]),
        course_shelf: Some(vec![shelf("tie", "Zulu", 9, 555)]),
    };

    let dir_a = tempdir().unwrap();
    let db_a = Db::open(dir_a.path().join("focus.db")).unwrap();
    import_bundle(&db_a, &bundle_a, &opts_smart(100)).unwrap();
    import_bundle(&db_a, &bundle_b, &opts_smart(200)).unwrap();

    let dir_b = tempdir().unwrap();
    let db_b = Db::open(dir_b.path().join("focus.db")).unwrap();
    import_bundle(&db_b, &bundle_b, &opts_smart(100)).unwrap();
    import_bundle(&db_b, &bundle_a, &opts_smart(200)).unwrap();

    assert_eq!(
        db_a.list_raw_intervals().unwrap(),
        db_b.list_raw_intervals().unwrap()
    );
    assert_eq!(
        db_a.list_site_rules().unwrap(),
        db_b.list_site_rules().unwrap()
    );
    assert_eq!(
        db_a.list_course_shelf().unwrap(),
        db_b.list_course_shelf().unwrap()
    );
    // Canonical larger payload wins: 45 minutes, Distraction label, "Zulu" title.
    assert_eq!(db_a.list_raw_intervals().unwrap()[0].end_utc, T0 + 45 * MIN);
    let tie = db_a.get_site_rule("tie.example").unwrap().unwrap();
    assert_eq!(tie.label, RuleLabel::Distraction);
    let shelf_tie = db_a
        .list_course_shelf()
        .unwrap()
        .into_iter()
        .find(|i| i.playlist_or_video_id == "tie")
        .unwrap();
    assert_eq!(shelf_tie.title, "Zulu");
}

#[test]
fn full_replace_restores_exact_tables_and_writes_a_sqlite_rollback_snapshot() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("focus.db");
    let db = Db::open(&db_path).unwrap();

    // Local-only data that Full Replace will remove.
    db.classify_subject(
        "local-only.example",
        RuleType::Domain,
        RuleLabel::Study,
        0,
        10,
    )
    .unwrap();
    db.upsert_course_item(&shelf("local_course", "Local course", 77, 10))
        .unwrap();
    db.upsert_raw_interval(&interval(
        "desk",
        T0,
        T0 + 60 * MIN,
        Category::Study,
        "local-only.example",
        Some("Local"),
        Source::LiveDesktop,
    ))
    .unwrap();
    let summary_dir = dir.path().join("pre-import");
    let files = fixture_files();

    let report = import_csv_files(&db, &files, &opts_replace(123_456, &summary_dir)).unwrap();
    let snapshot = report
        .snapshot_path
        .clone()
        .expect("full replace must snapshot");

    // Target state equals the backup.
    assert_eq!(db.list_raw_intervals().unwrap().len(), 6);
    assert!(db.get_site_rule("local-only.example").unwrap().is_none());
    assert_eq!(db.list_site_rules().unwrap().len(), 4);
    assert_eq!(db.list_course_shelf().unwrap().len(), 2);
    assert!(db
        .list_course_shelf()
        .unwrap()
        .iter()
        .all(|item| item.playlist_or_video_id != "local_course"));
    let day10 = db.get_daily_summary("2026-01-10").unwrap().unwrap();
    assert_eq!(day10.true_net_focus_min, 75.0);
    assert_eq!(day10.reconciled_utc, 123_456);
    assert!(db.get_site_rule("youtube.com").unwrap().unwrap().locked);

    // Snapshot is a real SQLite database holding the replaced local state.
    assert!(snapshot.exists());
    let snap = rusqlite::Connection::open(&snapshot).unwrap();
    let local_count: i64 = snap
        .query_row(
            "SELECT COUNT(*) FROM site_rules WHERE rule_key = 'local-only.example'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(local_count, 1);
    let local_interval_count: i64 = snap
        .query_row("SELECT COUNT(*) FROM raw_intervals", [], |row| row.get(0))
        .unwrap();
    assert_eq!(local_interval_count, 1);
    let integrity: String = snap
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
}

#[test]
fn full_replace_of_intervals_only_recomputes_missing_receipts() {
    let dir = tempdir().unwrap();
    let db = Db::open(dir.path().join("focus.db")).unwrap();
    let bundle = BackupBundle {
        daily_receipts: None,
        intervals: Some(vec![
            interval(
                "desk",
                T0,
                T0 + 30 * MIN,
                Category::Study,
                "docs.google.com",
                None,
                Source::LiveDesktop,
            ),
            interval(
                "desk",
                T0 + 30 * MIN,
                T0 + 40 * MIN,
                Category::DeskPaper,
                "desk-paper",
                None,
                Source::LiveDesktop,
            ),
        ]),
        site_rules: None,
        course_shelf: None,
    };
    let report = import_bundle(&db, &bundle, &opts_replace(42, &dir.path().join("snap"))).unwrap();
    assert_eq!(report.recomputed_dates, vec!["2026-01-10"]);
    let summary = db.get_daily_summary("2026-01-10").unwrap().unwrap();
    assert_eq!(summary.true_net_focus_min, 40.0);
    assert_eq!(summary.gross_desk_min, 40.0);
    // Site rules are untouched when the bundle does not include that file.
    assert_eq!(db.list_site_rules().unwrap().len(), 2);
}

#[test]
fn smart_merge_rules_file_cannot_unlock_youtube_even_when_newer() {
    let dir = tempdir().unwrap();
    let db = Db::open(dir.path().join("focus.db")).unwrap();
    let forged = BackupBundle {
        daily_receipts: None,
        intervals: None,
        site_rules: Some(vec![SiteRule {
            rule_key: "youtube.com".into(),
            rule_type: RuleType::Domain,
            label: RuleLabel::Study,
            soft_cap_min_per_hr: 0,
            locked: false,
            updated_utc: i64::MAX,
        }]),
        course_shelf: None,
    };
    import_bundle(&db, &forged, &opts_smart(1)).unwrap();
    let youtube = db.get_site_rule("youtube.com").unwrap().unwrap();
    assert_eq!(youtube.label, RuleLabel::Distraction);
    assert!(youtube.locked);
    // youtu.be was missing from the bundle and is re-seeded too.
    let short = db.get_site_rule("youtu.be").unwrap().unwrap();
    assert!(short.locked);
    assert_eq!(short.label, RuleLabel::Distraction);
}

#[test]
fn partial_single_csv_import_supports_manual_selection() {
    let dir = tempdir().unwrap();
    let db = Db::open(dir.path().join("focus.db")).unwrap();
    let mut files = BTreeMap::new();
    files.insert(
        RULES_FILE.to_string(),
        encode_site_rules(&[rule("manual.example", RuleLabel::Study, 0, 10)]).unwrap(),
    );
    let report = import_csv_files(&db, &files, &opts_smart(20)).unwrap();
    assert_eq!(report.files_imported, 1);
    assert_eq!(report.rules_inserted, 1);
    assert_eq!(db.list_raw_intervals().unwrap().len(), 0);
    assert_eq!(db.list_site_rules().unwrap().len(), 3);
}

#[test]
fn unknown_file_and_empty_bundle_are_rejected() {
    let db = Db::open_in_memory().unwrap();
    let mut files = BTreeMap::new();
    files.insert("notes.txt".to_string(), b"personal".to_vec());
    assert!(matches!(
        import_csv_files(&db, &files, &opts_smart(1)),
        Err(BackupError::UnknownFile(_))
    ));
    assert!(matches!(
        import_csv_files(&db, &BTreeMap::new(), &opts_smart(1)),
        Err(BackupError::EmptyBundle)
    ));
}

#[test]
fn encode_helpers_are_available_for_round_trip_tests() {
    // Keeps the encoder imports used and guards the symmetrical 4-CSV API.
    let files = fixture_files();
    let bundle = parse_bundle(&files).unwrap();
    assert!(!encode_daily_receipts(&bundle.daily_receipts.unwrap())
        .unwrap()
        .is_empty());
    assert!(!encode_intervals(&bundle.intervals.unwrap())
        .unwrap()
        .is_empty());
    assert!(!encode_site_rules(&bundle.site_rules.unwrap())
        .unwrap()
        .is_empty());
    assert!(!encode_course_shelf(&bundle.course_shelf.unwrap())
        .unwrap()
        .is_empty());
    assert_eq!(DAILY_FILE, "focusledger_daily_receipts.csv");
    assert_eq!(INTERVALS_FILE, "focusledger_intervals.csv");
    assert_eq!(SHELF_FILE, "focusledger_course_shelf.csv");
}
