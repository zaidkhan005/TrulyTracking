//! FocusLedger core CLI. The GUI daemon launches the same library later; this
//! binary keeps Milestone 1 data operations testable without a window server.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use chrono::NaiveDate;
use focusledger::backup::{
    export_bundle_to_dir, import_csv_files, read_backup_dir, ImportMode, ImportOptions,
};
use focusledger::db::Db;
use focusledger::reconciler::{reconcile_local_day, reconcile_range};
use focusledger::VERSION;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn usage() -> ! {
    eprintln!(
        "FocusLedger {VERSION} core\n\
         \n\
         USAGE:\n\
           focusledger status <db_path>\n\
           focusledger init <db_path>\n\
           focusledger export <db_path> <output_dir>\n\
           focusledger import <db_path> <backup_dir> [--replace]\n\
           focusledger reconcile <db_path> <YYYY-MM-DD> [--cutoff <0-23>]\n\
           focusledger reconcile-range <db_path> <YYYY-MM-DD> <days>\n\
           focusledger serve <db_path> [--port <1-65535>] [--host <addr>]\n"
    );
    std::process::exit(2);
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    match args[0].as_str() {
        "init" => {
            let db = Db::open(&args[1])?;
            println!(
                "{}",
                serde_json::json!({
                    "status": "ok",
                    "schema_version": db.schema_version()?,
                    "journal_mode": db.journal_mode()?,
                })
            );
        }
        "status" => {
            let db = Db::open(&args[1])?;
            println!(
                "{}",
                serde_json::json!({
                    "version": VERSION,
                    "schema_version": db.schema_version()?,
                    "journal_mode": db.journal_mode()?,
                    "intervals": db.list_raw_intervals()?.len(),
                    "daily_summaries": db.list_daily_summaries()?.len(),
                    "site_rules": db.list_site_rules()?.len(),
                    "course_items": db.list_course_shelf()?.len(),
                })
            );
        }
        "export" => {
            let db = Db::open(&args[1])?;
            let paths = export_bundle_to_dir(&db, &args[2])?;
            println!(
                "{}",
                serde_json::json!({
                    "status": "ok",
                    "files": paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                })
            );
        }
        "import" => {
            let db = Db::open(&args[1])?;
            let files = read_backup_dir(&args[2])?;
            let replace = args.iter().any(|arg| arg == "--replace");
            let options = if replace {
                let snapshot_dir = PathBuf::from(&args[1])
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .join("backups");
                ImportOptions {
                    mode: ImportMode::FullReplace,
                    snapshot_dir: Some(snapshot_dir),
                    now_utc_ms: now_ms(),
                    tz_offset_seconds: None,
                }
            } else {
                ImportOptions::smart_merge(now_ms())
            };
            let report = import_csv_files(&db, &files, &options)?;
            println!(
                "{}",
                serde_json::json!({
                    "status": "ok",
                    "mode": report.mode_name(),
                    "files_imported": report.files_imported,
                    "snapshot_path": report.snapshot_path.map(|p| p.display().to_string()),
                    "intervals_inserted": report.intervals_inserted,
                    "intervals_updated": report.intervals_updated,
                    "intervals_skipped": report.intervals_skipped,
                    "intervals_coalesced": report.intervals_coalesced,
                    "rules_inserted": report.rules_inserted,
                    "rules_updated": report.rules_updated,
                    "rules_skipped": report.rules_skipped,
                    "shelf_inserted": report.shelf_inserted,
                    "shelf_updated": report.shelf_updated,
                    "shelf_skipped": report.shelf_skipped,
                    "receipts_inserted": report.receipts_inserted,
                    "receipts_kept": report.receipts_kept,
                    "summaries_written": report.summaries_written,
                    "recomputed_dates": report.recomputed_dates,
                })
            );
        }
        "reconcile" => {
            let db = Db::open(&args[1])?;
            let date = NaiveDate::parse_from_str(&args[2], "%Y-%m-%d")?;
            let mut cutoff = db.cutoff_hour()?;
            if let Some(pos) = args.iter().position(|arg| arg == "--cutoff") {
                cutoff = args.get(pos + 1).ok_or("--cutoff needs a value")?.parse()?;
            }
            let summary = if cutoff == db.cutoff_hour()? {
                reconcile_local_day(&db, date)?
            } else {
                focusledger::reconciler::reconcile_and_store(
                    &db,
                    date,
                    cutoff,
                    focusledger::reconciler::local_offset_seconds(date, cutoff),
                )?
            };
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        "reconcile-range" => {
            let db = Db::open(&args[1])?;
            let start = NaiveDate::parse_from_str(&args[2], "%Y-%m-%d")?;
            let days: u32 = args[3].parse()?;
            let cutoff = db.cutoff_hour()?;
            let summaries = reconcile_range(
                &db,
                start,
                days,
                cutoff,
                focusledger::reconciler::local_offset_seconds(start, cutoff),
            )?;
            println!("{}", serde_json::to_string_pretty(&summaries)?);
        }
        "serve" => {
            if args.len() < 2 {
                usage();
            }
            let mut port: u16 = focusledger::server::DEFAULT_PORT;
            if let Some(pos) = args.iter().position(|arg| arg == "--port") {
                port = args.get(pos + 1).ok_or("--port needs a value")?.parse()?;
            }
            let mut host: std::net::IpAddr = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
            if let Some(pos) = args.iter().position(|arg| arg == "--host") {
                host = args.get(pos + 1).ok_or("--host needs a value")?.parse()?;
            }
            let state = focusledger::server::AppState::new(&args[1])?;
            let addr = std::net::SocketAddr::new(host, port);
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            runtime.block_on(focusledger::server::serve(state, addr))?;
        }
        "--version" | "-V" => println!("focusledger {VERSION}"),
        _ => usage(),
    }
    Ok(())
}

fn main() -> ExitCode {
    #[cfg(feature = "desktop-shell")]
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let is_cli = args.first().is_some_and(|arg| {
            matches!(
                arg.as_str(),
                "init"
                    | "status"
                    | "export"
                    | "import"
                    | "reconcile"
                    | "reconcile-range"
                    | "serve"
                    | "--version"
                    | "-V"
                    | "--help"
                    | "-h"
            )
        });
        if !is_cli {
            let headless = args.iter().any(|arg| arg == "--headless");
            return match focusledger::shell::run(headless) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("error: {error}");
                    ExitCode::FAILURE
                }
            };
        }
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            let mut source = error.source();
            while let Some(cause) = source {
                eprintln!("  caused by: {cause}");
                source = cause.source();
            }
            ExitCode::FAILURE
        }
    }
}

#[allow(dead_code)]
fn _assert_import_exports_reachable() {
    let _ = BTreeMap::<String, Vec<u8>>::new();
}
