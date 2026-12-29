//! Tauri v2 desktop shell: tray-first main window, borderless non-focus-stealing
//! overlay windows, local Axum server, desktop tracking daemon, permission
//! watchdog, and the focus-aware updater.
//!
//! Built only with `--features desktop-shell` (release bundles and the
//! macOS/Windows CI check). The CLI build without the feature stays headless.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use chrono::NaiveDate;
use rand::RngCore;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

use crate::backup::store::write_local_backup;
use crate::daemon::{
    category_for_class, class_for_rule, overlay_request_for_event, subject_for_observation,
    DeskAnchorTracker, DeskObservation, OverlayRequest,
};
use crate::db::Db;
use crate::model::RawInterval;
use crate::onboarding::default_backup_root;
use crate::permissions::{check_permissions, watchdog_event};
use crate::policy::PolicyEngine;
use crate::reconciler::{local_offset_seconds, reconcile_local_day, study_date_for_utc};
use crate::rulebook::{find_matching_rule, normalize_domain};
use crate::sensors;
use crate::server::{self, AppState};
use crate::updater;

static OVERLAY_SEQUENCE: AtomicU64 = AtomicU64::new(1);

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn local_study_date(utc_ms: i64, cutoff_hour: u32) -> NaiveDate {
    let guess = chrono::DateTime::from_timestamp_millis(utc_ms)
        .map(|dt| dt.date_naive())
        .unwrap_or_else(|| {
            chrono::DateTime::from_timestamp(0, 0)
                .expect("epoch")
                .date_naive()
        });
    let offset = local_offset_seconds(guess, cutoff_hour);
    study_date_for_utc(utc_ms, cutoff_hour, offset)
}

fn app_data_dir(app: &AppHandle) -> PathBuf {
    app.path()
        .app_data_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn desktop_device_id(db: &Db) -> String {
    if let Ok(Some(id)) = db.get_setting("desktop_device_id") {
        if !id.trim().is_empty() {
            return id;
        }
    }
    let mut bytes = [0u8; 6];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let id = format!("desktop-{}", hex::encode(bytes));
    let _ = db.set_setting("desktop_device_id", &id);
    id
}

/// Write desktop anchors and re-reconcile every touched logical day.
fn persist_intervals(state: &AppState, intervals: &[RawInterval]) {
    if intervals.is_empty() {
        return;
    }
    let Ok(db) = state.db() else {
        return;
    };
    let cutoff = db.cutoff_hour().unwrap_or(4);
    let mut dates = std::collections::BTreeSet::new();
    for interval in intervals {
        if db.upsert_raw_interval(interval).is_ok() {
            dates.insert(local_study_date(interval.start_utc, cutoff));
        }
    }
    for date in dates {
        let _ = reconcile_local_day(&db, date);
    }
}

/// Desktop tracking loop: permission watchdog + foreground observation +
/// anchor intervals + policy events. With the `camera` feature the idle-gated
/// camera presence engine runs in the same loop; it opens the camera only when
/// input is recent and the 30-second scheduler is due.
fn spawn_daemon(state: AppState, app: AppHandle) {
    let spawned = std::thread::Builder::new()
        .name("focusledger-daemon".to_string())
        .spawn(move || {
            let mut previous = check_permissions();
            let _ = app.emit("permissions-changed", &previous);
            let mut policy = PolicyEngine::new();
            let mut tracker: Option<DeskAnchorTracker> = None;
            let mut last_permission_check = now_ms();
            #[cfg(feature = "camera")]
            let mut presence = match crate::vision::camera::CameraPresenceEngine::new(
                crate::vision::VisionConfig::default(),
                crate::vision::camera::CameraConfig::from_env(),
            ) {
                Ok(engine) => {
                    if !engine.detector_loaded() {
                        eprintln!(
                            "camera presence: no ONNX model at FOCUSLEDGER_ONNX_MODEL; using micro-motion only"
                        );
                    }
                    Some(engine)
                }
                Err(error) => {
                    eprintln!("camera presence disabled: {error}");
                    None
                }
            };
            #[cfg(feature = "camera")]
            let mut camera_away_since: Option<i64> = None;
            loop {
                std::thread::sleep(Duration::from_millis(1_000));
                let now = now_ms();

                // Watchdog: poll grants every 5 seconds and on every tick compare
                // with the last known state. A revocation pauses tracking and
                // re-locks the UI through the `permissions-changed` event.
                if now - last_permission_check >= 5_000 {
                    last_permission_check = now;
                    let report = check_permissions();
                    let change = watchdog_event(&previous, &report);
                    let grants_changed = !change.revoked.is_empty() || !change.restored.is_empty();
                    if grants_changed {
                        if change.tracking_paused {
                            policy.set_study_active(false);
                            state.set_study_active(false);
                            state.pause_players("permission_revoked");
                        }
                        if let Some(active) = tracker.as_mut() {
                            if let Some(done) = active.close(now) {
                                persist_intervals(&state, &[done]);
                            }
                        }
                        let _ = app.emit("permissions-changed", &report);
                    }
                    previous = report;
                }

                if !previous.tracking_allowed {
                    if let Some(active) = tracker.as_mut() {
                        if let Some(done) = active.close(now) {
                            persist_intervals(&state, &[done]);
                        }
                    }
                    continue;
                }

                // Camera presence: gated off unless keyboard or mouse input
                // happened within the last 45 seconds. Away breaks and returns
                // are logged as live_camera intervals and pause/resume the
                // Clean Player.
                #[cfg(feature = "camera")]
                if let Some(engine) = presence.as_mut() {
                    let input_active = sensors::seconds_since_last_input()
                        .saturating_mul(1_000)
                        < crate::vision::INPUT_IDLE_MS as u64;
                    for event in engine.tick(now, input_active) {
                        match event {
                            crate::vision::PresenceEvent::AwayStarted { at_ms } => {
                                camera_away_since = Some(at_ms);
                                if let Some(active) = tracker.as_mut() {
                                    if let Some(done) = active.close(at_ms) {
                                        persist_intervals(&state, &[done]);
                                    }
                                }
                                policy.set_study_active(false);
                                state.set_study_active(false);
                                state.pause_players("camera_away");
                            }
                            crate::vision::PresenceEvent::Returned { at_ms } => {
                                if let Some(started) = camera_away_since.take() {
                                    if started < at_ms {
                                        if let Ok(db) = state.db() {
                                            let interval = RawInterval::new(
                                                desktop_device_id(&db),
                                                started,
                                                at_ms,
                                                crate::model::Category::AwayBreak,
                                                "",
                                                None,
                                                crate::model::Source::LiveCamera,
                                            );
                                            persist_intervals(&state, &[interval]);
                                        }
                                    }
                                }
                                state.resume_players();
                            }
                            crate::vision::PresenceEvent::CameraOff => {}
                        }
                    }
                }

                let observation = match sensors::read_active_window() {
                    Ok(observation) => observation,
                    Err(_) => {
                        // No readable window: flush/close through the gap timer.
                        if let Some(active) = tracker.as_mut() {
                            let to_write = active.tick(now);
                            persist_intervals(&state, &to_write);
                        }
                        continue;
                    }
                };
                let subject = subject_for_observation(&observation);
                if subject.trim().is_empty() {
                    continue;
                }
                let rules = state
                    .db()
                    .and_then(|db| db.list_site_rules())
                    .unwrap_or_default();
                let matched = find_matching_rule(&subject, &rules);
                let label = matched.map(|rule| rule.label);
                let rule_key = matched
                    .map(|rule| rule.rule_key.clone())
                    .unwrap_or_else(|| normalize_domain(&subject));
                let class = class_for_rule(label);

                let events = policy.observe(now, &rule_key, &subject, class);
                let study_active = policy.study_active();
                if study_active != state.study_active_hint() {
                    state.set_study_active(study_active);
                }

                match category_for_class(class) {
                    Some(category) => {
                        if tracker.is_none() {
                            if let Ok(db) = state.db() {
                                tracker = Some(DeskAnchorTracker::new(desktop_device_id(&db)));
                            }
                        }
                        if let Some(active) = tracker.as_mut() {
                            let to_write = active.observe(DeskObservation {
                                now_utc_ms: now,
                                category,
                                subject: &subject,
                                window_title: Some(observation.window_title.as_str()),
                            });
                            persist_intervals(&state, &to_write);
                        }
                    }
                    None => {
                        // Ignored subject (FocusLedger itself, system UI).
                        policy.set_study_active(false);
                        state.set_study_active(false);
                        if let Some(active) = tracker.as_mut() {
                            if let Some(done) = active.close(now) {
                                persist_intervals(&state, &[done]);
                            }
                        }
                    }
                }

                for event in &events {
                    let request = overlay_request_for_event(event, Some(&observation));
                    show_overlay(&app, &request);
                }
            }
        });
    if let Err(error) = spawned {
        eprintln!("could not start tracking daemon: {error}");
    }
}

fn overlay_slot() -> &'static Mutex<Option<String>> {
    static SLOT: std::sync::OnceLock<Mutex<Option<String>>> = std::sync::OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// Show one overlay pill at a time in the top-right corner of the primary
/// monitor. The window is borderless, transparent, always on top and does not
/// take keyboard focus.
fn show_overlay(app: &AppHandle, request: &OverlayRequest) {
    if let Ok(mut slot) = overlay_slot().lock() {
        if let Some(label) = slot.take() {
            if let Some(existing) = app.get_webview_window(&label) {
                let _ = existing.close();
            }
        }
        let sequence = OVERLAY_SEQUENCE.fetch_add(1, Ordering::SeqCst);
        let label = format!("overlay-{sequence}");
        let url = WebviewUrl::App(format!("index.html?{}", request.query_string()).into());
        let mut builder = WebviewWindowBuilder::new(app, &label, url)
            .title("FocusLedger")
            .inner_size(400.0, 236.0)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .focused(false)
            .visible(true);
        if let Ok(Some(monitor)) = app.primary_monitor() {
            let scale = monitor.scale_factor();
            let width = monitor.size().width as f64 / scale;
            builder = builder.position((width - 416.0).max(8.0), 24.0);
        }
        match builder.build() {
            Ok(_) => *slot = Some(label),
            Err(error) => eprintln!("overlay window failed: {error}"),
        }
    }
}

fn focus_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn run_backup(app: &AppHandle) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let db_path = app_data_dir(app).join(crate::DB_FILE_NAME);
    let db = Db::open(&db_path)?;
    let now = now_ms();
    let date = local_study_date(now, db.cutoff_hour()?);
    let folder = write_local_backup(&db, &default_backup_root(), date)?;
    Ok(folder)
}

/// Focus-aware update: pre-update CSV backup, `.sig` verification against the
/// embedded key, in-place swap, relaunch, and migrations on first start.
/// Returns the installed version, or `None` when already current.
fn install_update(app: &AppHandle) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let public_key = updater::embedded_public_key().to_string();
    if public_key.is_empty() {
        return Err("this build has no embedded updater public key".into());
    }
    let target = updater::current_target().ok_or("unsupported platform target")?;
    let app_data = app_data_dir(app);
    let db_path = app_data.join(crate::DB_FILE_NAME);
    let config = updater::UpdateConfig {
        endpoint: updater::RELEASES_LATEST_URL.to_string(),
        public_key,
        target,
        backup_root: default_backup_root(),
        staging_dir: app_data.join("updates"),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let installed = runtime.block_on(async {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .user_agent(format!("FocusLedger/{} updater", crate::VERSION))
            .build()?;
        let Some(offer) =
            updater::check_for_update(&client, &config.endpoint, crate::VERSION, &config.target)
                .await?
        else {
            return Ok::<Option<String>, Box<dyn std::error::Error>>(None);
        };
        let now = now_ms();
        let prepared = {
            let db = Db::open(&db_path)?;
            let date = local_study_date(now, db.cutoff_hour()?);
            updater::prepare_update(&db, &client, &config, &offer, date, now).await?
        };
        let exe = std::env::current_exe()?;
        updater::swap_binary(&exe, &prepared.staged_path, &prepared.version)?;
        updater::relaunch(&exe, false)?;
        Ok(Some(prepared.version.clone()))
    })?;
    if installed.is_some() {
        app.exit(0);
    }
    Ok(installed)
}

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open FocusLedger", true, None::<&str>)?;
    let backup = MenuItem::with_id(app, "backup", "Back up CSV now", true, None::<&str>)?;
    let update = MenuItem::with_id(app, "update", "Install update", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "Quit FocusLedger", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &backup, &update, &separator, &quit])?;
    let mut builder = TrayIconBuilder::with_id("focusledger-tray")
        .tooltip("FocusLedger — local honesty ledger")
        .menu(&menu)
        .on_menu_event(|app, event| {
            if event.id() == "open" {
                focus_main(app);
            } else if event.id() == "backup" {
                let app = app.clone();
                std::thread::spawn(move || match run_backup(&app) {
                    Ok(folder) => {
                        let _ = app.emit("backup-status", folder.display().to_string());
                    }
                    Err(error) => {
                        let _ = app.emit("backup-status", format!("Backup failed: {error}"));
                    }
                });
            } else if event.id() == "update" {
                let app = app.clone();
                std::thread::spawn(move || match install_update(&app) {
                    Ok(Some(version)) => {
                        let _ =
                            app.emit("update-status", format!("Installed {version}. Restarting…"));
                    }
                    Ok(None) => {
                        let _ = app.emit("update-status", "FocusLedger is up to date.");
                    }
                    Err(error) => {
                        let _ = app.emit("update-status", format!("Update failed: {error}"));
                    }
                });
            } else if event.id() == "quit" {
                let app = app.clone();
                std::thread::spawn(move || {
                    app.exit(0);
                });
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

fn spawn_local_server(state: AppState) {
    let spawned = std::thread::Builder::new()
        .name("focusledger-server".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    eprintln!("local server runtime failed: {error}");
                    return;
                }
            };
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], server::DEFAULT_PORT));
            if let Err(error) = runtime.block_on(server::serve(state, addr)) {
                eprintln!("local server stopped: {error}");
            }
        });
    if let Err(error) = spawned {
        eprintln!("could not start local server: {error}");
    }
}

/// Run the desktop app. `headless` starts in the tray without showing the main
/// window (login start).
pub fn run(headless: bool) -> Result<(), Box<dyn std::error::Error>> {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            focus_main(app);
        }))
        .setup(move |app| {
            let handle = app.handle().clone();
            let app_data = app_data_dir(&handle);
            std::fs::create_dir_all(&app_data).ok();
            let db_path = app_data.join(crate::DB_FILE_NAME);
            let staging = app_data.join("updates");

            // First start after an update: open the database (forward-only
            // migrations), verify integrity, then clear the pending marker.
            match updater::finish_pending_update(&db_path, &staging) {
                Ok(Some(done)) => eprintln!("FocusLedger finished update to {}", done.version),
                Ok(None) => {}
                Err(error) => eprintln!("post-update migration failed: {error}"),
            }

            let state = AppState::new(&db_path)?;
            spawn_local_server(state.clone());
            spawn_daemon(state, handle.clone());
            build_tray(app)?;

            let main_window =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                    .title("FocusLedger")
                    .inner_size(1280.0, 880.0)
                    .min_inner_size(980.0, 640.0)
                    .visible(!headless)
                    .build()?;
            let window_for_close = main_window.clone();
            main_window.on_window_event(move |event| {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    // Tray-first: closing the window hides it; the daemon keeps
                    // tracking until Quit.
                    api.prevent_close();
                    let _ = window_for_close.hide();
                }
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .map_err(|error| Box::new(error) as Box<dyn std::error::Error>)
}
