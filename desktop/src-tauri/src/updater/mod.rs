//! Focus-aware desktop updater.
//!
//! Updates come from GitHub Releases (`latest.json` plus signed artifacts).
//! The install order is fixed and enforced by [`prepare_update`] and
//! [`finish_pending_update`]:
//!
//! 1. Write a pre-update CSV backup to `Documents/FocusLedger Backups/YYYY-MM-DD/`.
//! 2. Download the artifact and verify its Tauri/minisign `.sig` against the
//!    embedded permanent public key. Nothing unverified is ever written.
//! 3. Stage the verified artifact and write a pending marker.
//! 4. Swap the binary in place, relaunch, then run forward-only SQLite
//!    migrations (and an integrity check) on the first start after the update.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::backup::store::write_local_backup;
use crate::backup::BackupError;
use crate::db::{Db, DbError};

/// Default manifest location in the project's GitHub Releases.
pub const RELEASES_LATEST_URL: &str =
    "https://github.com/zaidkhan005/TrulyTracking/releases/latest/download/latest.json";

/// File name of the pending-update marker inside the staging directory.
pub const PENDING_MARKER: &str = "pending-update.json";

/// Public key baked into release builds from the CI secret
/// `FOCUSLEDGER_UPDATER_PUBLIC_KEY` (a Tauri signer public key).
pub fn embedded_public_key() -> &'static str {
    option_env!("FOCUSLEDGER_UPDATER_PUBLIC_KEY").unwrap_or("")
}

#[derive(Debug, Error)]
pub enum UpdaterError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("backup error: {0}")]
    Backup(#[from] BackupError),
    #[error("database error: {0}")]
    Db(#[from] DbError),
    #[error("update check failed: {0}")]
    Http(String),
    #[error("update manifest is invalid: {0}")]
    Manifest(String),
    #[error("no update target '{0}' in the manifest")]
    NoUpdateTarget(String),
    #[error("updater public key is not configured in this build")]
    MissingPublicKey,
    #[error("updater public key is invalid: {0}")]
    InvalidPublicKey(String),
    #[error("update signature is invalid")]
    InvalidSignature,
    #[error("update URL is not HTTPS (or loopback for tests): {0}")]
    InsecureUrl(String),
    #[error("no staged update artifact exists at {0}")]
    MissingArtifact(String),
}

// ----------------------------------------------------------------------
// Version and target selection
// ----------------------------------------------------------------------

/// Minimal semantic version: `MAJOR.MINOR.PATCH[-PRERELEASE][+BUILD]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

pub fn parse_version(text: &str) -> Option<Version> {
    let trimmed = text.trim();
    let trimmed = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, prerelease) = match without_build.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, Some(pre.to_string())),
        Some((core, _)) => (core, None),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(Version {
        major,
        minor,
        patch,
        prerelease,
    })
}

/// True when `candidate` is a newer version than `current`. A release version
/// is newer than a prerelease with the same numbers. Unparseable versions are
/// never treated as newer.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let (Some(candidate), Some(current)) = (parse_version(candidate), parse_version(current))
    else {
        return false;
    };
    use std::cmp::Ordering;
    let numeric = (candidate.major, candidate.minor, candidate.patch).cmp(&(
        current.major,
        current.minor,
        current.patch,
    ));
    match numeric {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => match (&candidate.prerelease, &current.prerelease) {
            (None, Some(_)) => true,
            (Some(_), None) => false,
            (Some(new), Some(old)) => new > old,
            (None, None) => false,
        },
    }
}

/// Map an OS and CPU architecture to the Tauri platform key used in
/// `latest.json`.
pub fn target_key(os: &str, arch: &str) -> Option<String> {
    let os_key = match os.to_ascii_lowercase().as_str() {
        "macos" | "darwin" | "mac" => "darwin",
        "windows" | "win32" | "win" => "windows",
        "linux" => "linux",
        _ => return None,
    };
    let arch_key = match arch.to_ascii_lowercase().as_str() {
        "aarch64" | "arm64" => "aarch64",
        "x86_64" | "amd64" | "x64" => "x86_64",
        "i686" | "x86" => "i686",
        "arm" | "armv7" => "armv7",
        _ => return None,
    };
    Some(format!("{os_key}-{arch_key}"))
}

pub fn current_target() -> Option<String> {
    target_key(std::env::consts::OS, std::env::consts::ARCH)
}

// ----------------------------------------------------------------------
// Manifest and signature verification
// ----------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct PlatformTarget {
    pub signature: String,
    pub url: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub pub_date: Option<String>,
    #[serde(default)]
    pub platforms: BTreeMap<String, PlatformTarget>,
}

/// A newer release that applies to this machine.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateOffer {
    pub version: String,
    pub notes: Option<String>,
    pub pub_date: Option<String>,
    pub target: String,
    pub url: String,
    pub signature: String,
}

/// Verify a Tauri updater signature (base64-encoded minisign signature over
/// the artifact) with a Tauri signer public key (base64-encoded public key).
pub fn verify_signature(
    public_key_base64: &str,
    signature_base64: &str,
    data: &[u8],
) -> Result<(), UpdaterError> {
    let public_key = decode_public_key(public_key_base64)?;
    let signature_text = decode_signature_text(signature_base64)?;
    let signature = minisign_verify::Signature::decode(&signature_text)
        .map_err(|_| UpdaterError::InvalidSignature)?;
    public_key
        .verify(data, &signature, true)
        .map_err(|_| UpdaterError::InvalidSignature)
}

fn decode_public_key(public_key_base64: &str) -> Result<minisign_verify::PublicKey, UpdaterError> {
    let trimmed = public_key_base64.trim();
    if trimmed.is_empty() {
        return Err(UpdaterError::MissingPublicKey);
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .map_err(|error| UpdaterError::InvalidPublicKey(error.to_string()))?;
    let text = String::from_utf8(decoded)
        .map_err(|error| UpdaterError::InvalidPublicKey(error.to_string()))?;
    let text = text.trim();
    // Accept both the exported pubkey file (with comment line) and raw key box.
    let key_text = if text.starts_with("untrusted comment:") {
        text.to_string()
    } else {
        format!("untrusted comment: minisign public key\n{text}")
    };
    minisign_verify::PublicKey::decode(&key_text)
        .map_err(|error| UpdaterError::InvalidPublicKey(error.to_string()))
}

fn decode_signature_text(signature_base64: &str) -> Result<String, UpdaterError> {
    let trimmed = signature_base64.trim();
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .map_err(|_| UpdaterError::InvalidSignature)?;
    String::from_utf8(decoded).map_err(|_| UpdaterError::InvalidSignature)
}

/// Only HTTPS URLs (or loopback HTTP, used by local tests) may serve updates.
pub fn is_allowed_update_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("https://") {
        return true;
    }
    let Some(rest) = lower.strip_prefix("http://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    let host = host.split(':').next().unwrap_or(host);
    host == "127.0.0.1" || host == "localhost" || host == "[::1]"
}

fn http_client() -> Result<reqwest::Client, UpdaterError> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .user_agent(format!("FocusLedger/{} updater", crate::VERSION))
        .build()
        .map_err(|error| UpdaterError::Http(error.to_string()))
}

/// Check the configured endpoint for a newer version using the built-in
/// 60-second-timeout HTTP client.
pub async fn check(
    config: &UpdateConfig,
    current_version: &str,
) -> Result<Option<UpdateOffer>, UpdaterError> {
    let client = http_client()?;
    check_for_update(&client, &config.endpoint, current_version, &config.target).await
}

/// Fetch the manifest and return an offer only when it is newer than
/// `current_version`, has an entry for `target`, and its URL is allowed.
pub async fn check_for_update(
    client: &reqwest::Client,
    endpoint: &str,
    current_version: &str,
    target: &str,
) -> Result<Option<UpdateOffer>, UpdaterError> {
    if !is_allowed_update_url(endpoint) {
        return Err(UpdaterError::InsecureUrl(endpoint.to_string()));
    }
    let response = client
        .get(endpoint)
        .send()
        .await
        .map_err(|error| UpdaterError::Http(error.to_string()))?;
    if !response.status().is_success() {
        return Err(UpdaterError::Http(format!(
            "manifest request returned HTTP {}",
            response.status().as_u16()
        )));
    }
    let manifest: UpdateManifest = response
        .json()
        .await
        .map_err(|error| UpdaterError::Manifest(error.to_string()))?;
    if !is_newer(&manifest.version, current_version) {
        return Ok(None);
    }
    let Some(platform) = manifest.platforms.get(target) else {
        return Err(UpdaterError::NoUpdateTarget(target.to_string()));
    };
    if platform.signature.trim().is_empty() {
        return Err(UpdaterError::Manifest(
            "platform signature is empty".to_string(),
        ));
    }
    if !is_allowed_update_url(&platform.url) {
        return Err(UpdaterError::InsecureUrl(platform.url.clone()));
    }
    Ok(Some(UpdateOffer {
        version: manifest.version,
        notes: manifest.notes,
        pub_date: manifest.pub_date,
        target: target.to_string(),
        url: platform.url.clone(),
        signature: platform.signature.clone(),
    }))
}

/// Download an artifact and verify its signature before writing it to disk.
pub async fn download_verified(
    client: &reqwest::Client,
    offer: &UpdateOffer,
    public_key_base64: &str,
    staging_dir: &Path,
) -> Result<PathBuf, UpdaterError> {
    if !is_allowed_update_url(&offer.url) {
        return Err(UpdaterError::InsecureUrl(offer.url.clone()));
    }
    let response = client
        .get(&offer.url)
        .send()
        .await
        .map_err(|error| UpdaterError::Http(error.to_string()))?;
    if !response.status().is_success() {
        return Err(UpdaterError::Http(format!(
            "artifact request returned HTTP {}",
            response.status().as_u16()
        )));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| UpdaterError::Http(error.to_string()))?;
    verify_signature(public_key_base64, &offer.signature, &bytes)?;
    std::fs::create_dir_all(staging_dir)?;
    let file_name = offer
        .url
        .split('/')
        .next_back()
        .filter(|name| !name.is_empty() && !name.contains('?'))
        .map(str::to_string);
    let file_name = file_name
        .map(|name| sanitize_file_name(&name))
        .unwrap_or_else(|| format!("focusledger-update-{}", offer.version.replace('.', "_")));
    let final_path = staging_dir.join(&file_name);
    let temp_path = staging_dir.join(format!(".{file_name}.download"));
    std::fs::write(&temp_path, &bytes)?;
    std::fs::rename(&temp_path, &final_path)?;
    Ok(final_path)
}

fn sanitize_file_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

// ----------------------------------------------------------------------
// Prepare, pending marker, finish
// ----------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct UpdateConfig {
    pub endpoint: String,
    pub public_key: String,
    pub target: String,
    pub backup_root: PathBuf,
    pub staging_dir: PathBuf,
}

/// Result of a completed prepare step. Only produced after the backup exists
/// and the signature verified.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreparedUpdate {
    pub version: String,
    pub target: String,
    pub backup_dir: PathBuf,
    pub staged_path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingUpdate {
    pub version: String,
    pub target: String,
    pub staged_path: PathBuf,
    pub backup_dir: PathBuf,
    pub created_utc_ms: i64,
}

pub fn pending_marker_path(staging_dir: &Path) -> PathBuf {
    staging_dir.join(PENDING_MARKER)
}

pub fn read_pending_update(staging_dir: &Path) -> Option<PendingUpdate> {
    let text = std::fs::read_to_string(pending_marker_path(staging_dir)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Ordered update preparation: CSV backup first, then download + signature
/// verification, then stage and write the pending marker. A failed signature
/// leaves the backup intact and no staged artifact or marker behind.
pub async fn prepare_update(
    db: &Db,
    client: &reqwest::Client,
    config: &UpdateConfig,
    offer: &UpdateOffer,
    backup_date: NaiveDate,
    now_utc_ms: i64,
) -> Result<PreparedUpdate, UpdaterError> {
    let backup_dir = write_local_backup(db, &config.backup_root, backup_date)?;
    let staged_path =
        download_verified(client, offer, &config.public_key, &config.staging_dir).await?;
    let pending = PendingUpdate {
        version: offer.version.clone(),
        target: offer.target.clone(),
        staged_path: staged_path.clone(),
        backup_dir: backup_dir.clone(),
        created_utc_ms: now_utc_ms,
    };
    std::fs::create_dir_all(&config.staging_dir)?;
    let marker_text = serde_json::to_string_pretty(&pending)
        .map_err(|error| UpdaterError::Manifest(error.to_string()))?;
    std::fs::write(pending_marker_path(&config.staging_dir), marker_text)?;
    Ok(PreparedUpdate {
        version: offer.version.clone(),
        target: offer.target.clone(),
        backup_dir,
        staged_path,
    })
}

/// Apply the staged binary in place. Returns the path of the kept old binary.
///
/// On macOS/Linux the running executable can be renamed and replaced with an
/// atomic rename in the same directory. On Windows a running `.exe` cannot be
/// replaced, so a deferred script waits for exit, swaps the file, and starts
/// the new binary.
#[cfg(unix)]
pub fn swap_binary(
    current_exe: &Path,
    staged: &Path,
    version: &str,
) -> Result<PathBuf, UpdaterError> {
    use std::os::unix::fs::PermissionsExt;
    if !staged.is_file() {
        return Err(UpdaterError::MissingArtifact(staged.display().to_string()));
    }
    let dir = current_exe.parent().ok_or_else(|| {
        UpdaterError::Io(std::io::Error::other("executable has no parent directory"))
    })?;
    let file_name = current_exe
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("focusledger");
    let incoming = dir.join(format!(".{file_name}.new-{version}"));
    let backup = dir.join(format!("{file_name}.old"));
    std::fs::copy(staged, &incoming)?;
    std::fs::set_permissions(&incoming, std::fs::Permissions::from_mode(0o755))?;
    if backup.exists() {
        std::fs::remove_file(&backup)?;
    }
    std::fs::rename(current_exe, &backup)?;
    if let Err(error) = std::fs::rename(&incoming, current_exe) {
        let _ = std::fs::rename(&backup, current_exe);
        let _ = std::fs::remove_file(&incoming);
        return Err(error.into());
    }
    #[cfg(target_os = "macos")]
    if let Some(bundle) = enclosing_app_bundle(current_exe) {
        // Replacing the bundle's main executable invalidates its code
        // signature, so re-sign the bundle before relaunch.
        resign_bundle(&bundle)?;
    }
    Ok(backup)
}

/// Walk up from the executable to the enclosing `.app` bundle, if any.
#[cfg(target_os = "macos")]
pub fn enclosing_app_bundle(executable: &Path) -> Option<PathBuf> {
    let mut cursor = executable.parent();
    while let Some(path) = cursor {
        if path.extension().and_then(|ext| ext.to_str()) == Some("app") {
            return Some(path.to_path_buf());
        }
        cursor = path.parent();
    }
    None
}

/// Re-sign an app bundle after the swap. Uses the permanent signing identity
/// baked in at build time when present, then falls back to an ad-hoc signature
/// so the replaced binary still launches on the local machine.
#[cfg(target_os = "macos")]
pub fn resign_bundle(bundle: &Path) -> Result<(), UpdaterError> {
    let permanent = option_env!("FOCUSLEDGER_MACOS_SIGNING_IDENTITY").filter(|v| !v.is_empty());
    let mut identities: Vec<&str> = Vec::new();
    if let Some(identity) = permanent {
        identities.push(identity);
    }
    identities.push("-");
    let mut last_status = None;
    for identity in identities {
        let status = std::process::Command::new("/usr/bin/codesign")
            .args(["--force", "--deep", "--sign", identity, "--timestamp=none"])
            .arg(bundle)
            .status()?;
        if status.success() {
            return Ok(());
        }
        last_status = Some(status);
    }
    Err(UpdaterError::Io(std::io::Error::other(format!(
        "codesign failed for {} ({:?})",
        bundle.display(),
        last_status
    ))))
}

#[cfg(windows)]
pub fn swap_binary(
    current_exe: &Path,
    staged: &Path,
    version: &str,
) -> Result<PathBuf, UpdaterError> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if !staged.is_file() {
        return Err(UpdaterError::MissingArtifact(staged.display().to_string()));
    }
    let dir = current_exe.parent().ok_or_else(|| {
        UpdaterError::Io(std::io::Error::other("executable has no parent directory"))
    })?;
    let backup = current_exe.with_extension("exe.old");
    let script = dir.join(format!("focusledger-apply-{version}.cmd"));
    let body = format!(
        "@echo off\r\n\
         ping 127.0.0.1 -n 3 >nul\r\n\
         move /Y \"{}\" \"{}\" >nul\r\n\
         move /Y \"{}\" \"{}\" >nul\r\n\
         start \"\" \"{}\"\r\n\
         del \"%~f0\"\r\n",
        current_exe.display(),
        backup.display(),
        staged.display(),
        current_exe.display(),
        current_exe.display()
    );
    std::fs::write(&script, body)?;
    std::process::Command::new("cmd")
        .args(["/C", &script.display().to_string()])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    Ok(backup)
}

/// Start the freshly swapped binary. The caller exits right after this.
pub fn relaunch(executable: &Path, headless: bool) -> std::io::Result<()> {
    let mut command = std::process::Command::new(executable);
    if headless {
        command.arg("--headless");
    }
    command.spawn().map(|_| ())
}

/// First start after an update: open the database (which applies forward-only
/// migrations), verify integrity, then clear the pending marker. Returns the
/// pending update that was completed, if any.
pub fn finish_pending_update(
    db_path: &Path,
    staging_dir: &Path,
) -> Result<Option<PendingUpdate>, UpdaterError> {
    let Some(pending) = read_pending_update(staging_dir) else {
        return Ok(None);
    };
    let db = Db::open(db_path)?;
    db.check_integrity()?;
    let marker = pending_marker_path(staging_dir);
    if marker.exists() {
        std::fs::remove_file(marker)?;
    }
    Ok(Some(pending))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::Router;
    use serde_json::json;
    use tempfile::tempdir;

    const TEST_PUBKEY: &str = include_str!("../../tests/fixtures/updater/test.key.pub");
    const TEST_PAYLOAD: &[u8] = include_bytes!("../../tests/fixtures/updater/payload.bin");
    const TEST_SIG: &str = include_str!("../../tests/fixtures/updater/payload.bin.sig");
    const TEST_VERSION: &str = "0.2.0";

    #[test]
    fn version_comparison_handles_releases_prereleases_and_junk() {
        assert!(is_newer("0.2.0", "0.1.0"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(is_newer("0.10.0", "0.9.0"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(is_newer("1.0.0", "1.0.0-rc.1"));
        assert!(!is_newer("1.0.0-rc.1", "1.0.0"));
        assert!(is_newer("1.0.0-rc.2", "1.0.0-rc.1"));
        assert!(!is_newer("not-a-version", "0.1.0"));
        assert!(!is_newer("0.2.0", "garbage"));
        assert_eq!(parse_version("v2.3.4+abc").unwrap().major, 2);
        assert!(parse_version("1.2").is_none());
        assert!(parse_version("1.2.3.4").is_none());
    }

    #[test]
    fn target_keys_cover_desktop_platforms() {
        assert_eq!(
            target_key("macos", "aarch64").as_deref(),
            Some("darwin-aarch64")
        );
        assert_eq!(
            target_key("macos", "x86_64").as_deref(),
            Some("darwin-x86_64")
        );
        assert_eq!(
            target_key("windows", "x86_64").as_deref(),
            Some("windows-x86_64")
        );
        assert_eq!(
            target_key("linux", "x86_64").as_deref(),
            Some("linux-x86_64")
        );
        assert_eq!(
            target_key("windows", "aarch64").as_deref(),
            Some("windows-aarch64")
        );
        assert!(target_key("solaris", "x86_64").is_none());
        assert!(target_key("linux", "mips").is_none());
        assert!(current_target().is_some());
    }

    #[test]
    fn real_tauri_signature_fixture_verifies_and_tampering_is_rejected() {
        // Fixture generated with `tauri signer generate` + `tauri signer sign`
        // using a throwaway test-only key (never used for releases).
        verify_signature(TEST_PUBKEY, TEST_SIG, TEST_PAYLOAD).unwrap();

        let mut tampered = TEST_PAYLOAD.to_vec();
        tampered[0] ^= 0x01;
        assert!(matches!(
            verify_signature(TEST_PUBKEY, TEST_SIG, &tampered),
            Err(UpdaterError::InvalidSignature)
        ));

        // A different payload of the same length must fail.
        let other = vec![b'x'; TEST_PAYLOAD.len()];
        assert!(matches!(
            verify_signature(TEST_PUBKEY, TEST_SIG, &other),
            Err(UpdaterError::InvalidSignature)
        ));

        // Garbage signatures and missing keys fail without panicking.
        assert!(matches!(
            verify_signature(TEST_PUBKEY, "bm90LWEtc2ln", TEST_PAYLOAD),
            Err(UpdaterError::InvalidSignature)
        ));
        assert!(matches!(
            verify_signature("", TEST_SIG, TEST_PAYLOAD),
            Err(UpdaterError::MissingPublicKey)
        ));
        assert!(matches!(
            verify_signature("!!!not-base64", TEST_SIG, TEST_PAYLOAD),
            Err(UpdaterError::InvalidPublicKey(_))
        ));
        // Base64 of a different valid key does not verify this signature.
        let other_key = base64::engine::general_purpose::STANDARD.encode(
            "untrusted comment: other\nRWQAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        );
        assert!(matches!(
            verify_signature(&other_key, TEST_SIG, TEST_PAYLOAD),
            Err(UpdaterError::InvalidPublicKey(_)) | Err(UpdaterError::InvalidSignature)
        ));
    }

    #[test]
    fn only_https_and_loopback_http_update_urls_are_allowed() {
        assert!(is_allowed_update_url(
            "https://github.com/x/y/releases/download/v1/a.bin"
        ));
        assert!(is_allowed_update_url("http://127.0.0.1:8080/latest.json"));
        assert!(is_allowed_update_url("http://localhost:9000/a.bin"));
        assert!(!is_allowed_update_url("http://github.com/a.bin"));
        assert!(!is_allowed_update_url("http://192.168.1.20/a.bin"));
        assert!(!is_allowed_update_url("ftp://example.com/a.bin"));
        assert!(!is_allowed_update_url("file:///etc/passwd"));
    }

    async fn updater_server(
        manifest_version: &str,
        artifact: Vec<u8>,
        signature: String,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let manifest = json!({
            "version": manifest_version,
            "notes": "Test release",
            "pub_date": "2026-12-28T00:00:00Z",
            "platforms": {
                "linux-x86_64": { "signature": signature, "url": format!("{base}/focusledger.bin") }
            }
        });
        let app = Router::new()
            .route(
                "/latest.json",
                get(move || {
                    let manifest = manifest.clone();
                    async move { axum::Json(manifest) }
                }),
            )
            .route(
                "/focusledger.bin",
                get(move || {
                    let artifact = artifact.clone();
                    async move { Bytes::from(artifact) }
                }),
            )
            .route("/missing.json", get(|| async { StatusCode::NOT_FOUND }));
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (base, handle)
    }

    fn seeded_db(dir: &Path) -> Db {
        let db = Db::open(dir.join("app").join("focus.db")).unwrap();
        let mut summary = crate::model::DailySummary::empty("2026-12-28", 1);
        summary.gross_desk_min = 30.0;
        summary.true_net_focus_min = 20.0;
        db.upsert_daily_summary(&summary).unwrap();
        db
    }

    #[tokio::test]
    async fn prepare_update_backs_up_then_stages_only_a_verified_artifact() {
        let (base, handle) = updater_server(
            TEST_VERSION,
            TEST_PAYLOAD.to_vec(),
            TEST_SIG.trim().to_string(),
        )
        .await;
        let client = http_client().unwrap();

        // Older/current version: no offer.
        let none = check_for_update(
            &client,
            &format!("{base}/latest.json"),
            "0.2.0",
            "linux-x86_64",
        )
        .await
        .unwrap();
        assert!(none.is_none());

        let offer = check_for_update(
            &client,
            &format!("{base}/latest.json"),
            "0.1.0",
            "linux-x86_64",
        )
        .await
        .unwrap()
        .expect("offer for newer version");
        assert_eq!(offer.version, TEST_VERSION);
        assert_eq!(offer.target, "linux-x86_64");
        assert_eq!(offer.notes.as_deref(), Some("Test release"));

        // Unknown target is reported, missing manifest is an HTTP error.
        assert!(matches!(
            check_for_update(
                &client,
                &format!("{base}/latest.json"),
                "0.1.0",
                "darwin-arm64"
            )
            .await,
            Err(UpdaterError::NoUpdateTarget(_))
        ));
        assert!(matches!(
            check_for_update(
                &client,
                &format!("{base}/missing.json"),
                "0.1.0",
                "linux-x86_64"
            )
            .await,
            Err(UpdaterError::Http(_))
        ));

        let dir = tempdir().unwrap();
        let db = seeded_db(dir.path());
        let config = UpdateConfig {
            endpoint: format!("{base}/latest.json"),
            public_key: TEST_PUBKEY.trim().to_string(),
            target: "linux-x86_64".to_string(),
            backup_root: dir.path().join("Documents").join("FocusLedger Backups"),
            staging_dir: dir.path().join("app").join("updates"),
        };
        let date = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        let prepared = prepare_update(&db, &client, &config, &offer, date, 1234)
            .await
            .unwrap();
        assert_eq!(prepared.version, TEST_VERSION);
        assert_eq!(prepared.backup_dir, config.backup_root.join("2026-12-28"));
        assert!(prepared
            .backup_dir
            .join("focusledger_daily_receipts.csv")
            .is_file());
        assert_eq!(std::fs::read(&prepared.staged_path).unwrap(), TEST_PAYLOAD);
        let pending = read_pending_update(&config.staging_dir).unwrap();
        assert_eq!(pending.version, TEST_VERSION);
        assert_eq!(pending.created_utc_ms, 1234);
        assert_eq!(pending.staged_path, prepared.staged_path);

        // First start after the swap runs migrations + integrity check and clears the marker.
        let finished = finish_pending_update(
            &dir.path().join("app").join("focus.db"),
            &config.staging_dir,
        )
        .unwrap()
        .expect("pending update finished");
        assert_eq!(finished.version, TEST_VERSION);
        assert!(read_pending_update(&config.staging_dir).is_none());
        assert!(finish_pending_update(
            &dir.path().join("app").join("focus.db"),
            &config.staging_dir
        )
        .unwrap()
        .is_none());
        handle.abort();
    }

    #[tokio::test]
    async fn tampered_artifact_fails_signature_but_backup_still_exists_and_nothing_stages() {
        let mut artifact = TEST_PAYLOAD.to_vec();
        artifact[2] = b'!';
        let (base, handle) =
            updater_server(TEST_VERSION, artifact, TEST_SIG.trim().to_string()).await;
        let client = http_client().unwrap();
        let offer = check_for_update(
            &client,
            &format!("{base}/latest.json"),
            "0.1.0",
            "linux-x86_64",
        )
        .await
        .unwrap()
        .unwrap();
        let dir = tempdir().unwrap();
        let db = seeded_db(dir.path());
        let config = UpdateConfig {
            endpoint: format!("{base}/latest.json"),
            public_key: TEST_PUBKEY.trim().to_string(),
            target: "linux-x86_64".to_string(),
            backup_root: dir.path().join("backups"),
            staging_dir: dir.path().join("updates"),
        };
        let result = prepare_update(
            &db,
            &client,
            &config,
            &offer,
            NaiveDate::from_ymd_opt(2026, 12, 28).unwrap(),
            99,
        )
        .await;
        assert!(matches!(result, Err(UpdaterError::InvalidSignature)));
        // The pre-update backup runs first and is kept.
        assert!(config.backup_root.join("2026-12-28").is_dir());
        // No staged artifact, no marker.
        assert!(!config.staging_dir.join("focusledger.bin").exists());
        assert!(read_pending_update(&config.staging_dir).is_none());
        handle.abort();
    }

    #[test]
    fn swap_binary_replaces_the_executable_and_keeps_the_old_one() {
        let dir = tempdir().unwrap();
        let current = dir.path().join("focusledger");
        let staged = dir.path().join("staged");
        std::fs::write(&current, b"old-binary").unwrap();
        std::fs::write(&staged, b"new-binary").unwrap();
        let backup = swap_binary(&current, &staged, "0.2.0").unwrap();
        assert_eq!(std::fs::read(&current).unwrap(), b"new-binary");
        assert_eq!(std::fs::read(&backup).unwrap(), b"old-binary");
        // Missing artifacts fail cleanly.
        assert!(matches!(
            swap_binary(&current, &dir.path().join("nope"), "0.2.0"),
            Err(UpdaterError::MissingArtifact(_))
        ));
        // Second swap replaces the kept backup in place.
        let staged2 = dir.path().join("staged2");
        std::fs::write(&staged2, b"newer-binary").unwrap();
        swap_binary(&current, &staged2, "0.3.0").unwrap();
        assert_eq!(std::fs::read(&current).unwrap(), b"newer-binary");
        assert_eq!(std::fs::read(&backup).unwrap(), b"new-binary");
    }
}
