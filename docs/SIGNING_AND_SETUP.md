# Signing, Updates, and Setup

FocusLedger is $0 forever: no paid servers, no store fees, no subscriptions.
Releases come from GitHub Releases built by GitHub Actions. Signing keys are
permanent: losing one means future updates cannot install in place, so back
them up in a password manager and store them only as GitHub Secrets.

## One-time Android signing setup

Run these commands on a trusted offline machine (never in CI, never commit the
output):

```bash
keytool -genkeypair -v -keystore focusledger-release.jks -alias focusledger \
  -keyalg RSA -keysize 4096 -validity 10000
base64 -w0 focusledger-release.jks > focusledger-release.jks.b64
keytool -list -v -keystore focusledger-release.jks -alias focusledger | grep SHA256
```

Add these repository secrets under **Settings → Secrets and variables → Actions**:

| Secret | Value |
| --- | --- |
| `ANDROID_KEYSTORE_BASE64` | contents of `focusledger-release.jks.b64` |
| `ANDROID_KEYSTORE_PASSWORD` | keystore password |
| `ANDROID_KEY_ALIAS` | `focusledger` |
| `ANDROID_KEY_PASSWORD` | key password |
| `ANDROID_CERT_SHA256` | SHA-256 fingerprint printed by `keytool`, hex without colons |

`release-android.yml` checks both the keystore certificate and the built APK
certificate against `ANDROID_CERT_SHA256` **before** publishing. A mismatch
stops the workflow. The registered fingerprint is what lets the Android
`PackageInstaller` install one-tap in-place updates without uninstalling.

## One-time desktop signing setup

The Tauri v2 shell lives behind the optional `desktop-shell` Cargo feature
(`cargo check --manifest-path desktop/src-tauri/Cargo.toml --features desktop-shell`;
build the frontend in `desktop/` first so `desktop/dist` exists). Generate the
permanent keys once on a trusted offline machine (never in CI, never commit
the output):

```bash
# Tauri updater keypair (keep the private key offline and in a secret)
npx @tauri-apps/cli signer generate -w ~/.tauri/focusledger.key
cat ~/.tauri/focusledger.key.pub   # plain-text public key for FOCUSLEDGER_UPDATER_PUBLIC_KEY

# Self-signed code-signing certificate for macOS (Keychain Access → Certificate
# Assistant, or openssl), exported as a password-protected .p12, then base64:
base64 -w0 focusledger-macos.p12 > focusledger-macos.p12.b64
openssl pkcs12 -in focusledger-macos.p12 -clcerts -nokeys -passin pass:... \
  | openssl x509 -noout -fingerprint -sha256   # value for MACOS_CERT_SHA256
```

Desktop repository secrets:

| Secret | Value |
| --- | --- |
| `TAURI_SIGNING_PRIVATE_KEY` | text content of `~/.tauri/focusledger.key` |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | password chosen when generating the key |
| `FOCUSLEDGER_UPDATER_PUBLIC_KEY` | text content of `~/.tauri/focusledger.key.pub`; compiled into the app via `option_env!` |
| `MACOS_CERTIFICATE_P12_BASE64` | base64 contents of the `.p12` |
| `MACOS_CERTIFICATE_PASSWORD` | `.p12` password |
| `MACOS_CERT_SHA256` | SHA-256 fingerprint of that certificate (hex, colons optional) |
| `FOCUSLEDGER_GOOGLE_CLIENT_ID` | optional; enables the in-app Drive card |

`release-desktop.yml` runs on `v*` tags (or manual dispatch) for
`darwin-aarch64`, `darwin-x86_64`, and `windows-x86_64`. Bump the shared app
version (`desktop/src-tauri/Cargo.toml` and `tauri.conf.json`) and tag the same
number (for example `v0.2.0`) so the published `latest.json` version is higher
than the installed build. On macOS it verifies
the `.p12` fingerprint against `MACOS_CERT_SHA256` and the built app's
`Authority` against the certificate CN before signing; any mismatch fails the
job. Each job stages the raw `focusledger[.exe]`, signs it with
`tauri signer sign`, uploads it with the `.sig`, and the `publish` job merges
the platform entries into `latest.json` and attaches everything to the GitHub
Release. `FOCUSLEDGER_MACOS_SIGNING_IDENTITY` is baked in so the updater can
re-sign the `.app` bundle after swapping the binary.

The updater (feature `desktop-shell`) runs in this order: check
`releases/latest/download/latest.json` → download and verify the `.sig` with
the embedded public key → run a pre-update CSV backup → stage and swap in
place → relaunch → run forward-only SQLite migrations and an integrity check.
On first start after an update the binary is ad-hoc re-signed on macOS if the
permanent identity is unavailable on that machine. Without
`FOCUSLEDGER_UPDATER_PUBLIC_KEY` embedded, the updater refuses to install and
the tray item says so.

## Publishing the first tagged release, step by step

A `v*` tag starts two workflows: `Release Desktop` and `Release Android`.
Both read their secrets from the repository. Do the steps below in order.

### Step 1: Make the keys on an offline machine

1. Updater keypair: `npx @tauri-apps/cli signer generate -w ~/.tauri/focusledger.key`.
   Keep `focusledger.key` and its password safe forever: every future update
   must be signed with this same key.
2. macOS certificate: make a code-signing certificate in Keychain Access
   (Certificate Assistant → Create a Certificate → Code Signing), then export
   it as `focusledger-macos.p12` with a password. Get its SHA-256 fingerprint:
   `openssl pkcs12 -in focusledger-macos.p12 -clcerts -nokeys -passin pass:PASSWORD | openssl x509 -noout -fingerprint -sha256`.
   Base64 of the file: `base64 -w0 focusledger-macos.p12 > focusledger-macos.p12.b64`
   (on macOS use `base64 -i focusledger-macos.p12 -o focusledger-macos.p12.b64`).
3. Android keystore: run the `keytool` commands in "One-time Android signing
   setup" above.

### Step 2: Add the secrets in GitHub

1. Open `https://github.com/zaidkhan005/TrulyTracking`.
2. Click **Settings** → **Secrets and variables** → **Actions**.
3. Click **New repository secret** for each row below. Type the exact name,
   paste the value, click **Add secret**.

| Secret name | Value to paste |
| --- | --- |
| `TAURI_SIGNING_PRIVATE_KEY` | all text in `~/.tauri/focusledger.key` (including the BEGIN/END lines) |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | the password you set for the updater key |
| `FOCUSLEDGER_UPDATER_PUBLIC_KEY` | all text in `~/.tauri/focusledger.key.pub` (one line) |
| `MACOS_CERTIFICATE_P12_BASE64` | contents of `focusledger-macos.p12.b64` (one long line) |
| `MACOS_CERTIFICATE_PASSWORD` | password of the `.p12` file |
| `MACOS_CERT_SHA256` | SHA-256 fingerprint from step 1 (colons are fine) |
| `ANDROID_KEYSTORE_BASE64` | contents of `focusledger-release.jks.b64` |
| `ANDROID_KEYSTORE_PASSWORD` | keystore password |
| `ANDROID_KEY_ALIAS` | `focusledger` |
| `ANDROID_KEY_PASSWORD` | key password |
| `ANDROID_CERT_SHA256` | SHA-256 fingerprint printed by `keytool -list -v` (hex without colons) |
| `FOCUSLEDGER_GOOGLE_CLIENT_ID` | optional; needed only for the in-app Drive card |

If the Android secrets are missing, `Release Android` fails on the tag, but
`Release Desktop` still publishes.

### Step 3: Check the secrets before you tag

Pick one of these two checks:

- In GitHub: **Actions** → **Release preflight (secret presence check)** →
  **Run workflow** → **Run workflow**. Wait for the run. A green run means
  every secret is set and not empty. A red run lists the missing names.
- Or on your machine with the GitHub CLI (`gh auth login` once):

```bash
scripts/check-release-secrets.sh zaidkhan005/TrulyTracking
```

Do not push the tag until one of these checks passes.

### Step 4: Push the tag

Tag the commit you want to release (usually the latest `main`):

```bash
git fetch origin
git checkout main
git reset --hard origin/main
git tag -a v0.1.0 -m "FocusLedger v0.1.0"
git push origin v0.1.0
```

Use a version higher than the one in `desktop/src-tauri/Cargo.toml` and
`tauri.conf.json` if the app is already installed. For later releases bump
both files, commit, then tag `v0.1.1`, `v0.2.0`, and so on.

### Step 5: Watch the release

1. Open **Actions** → **Release Desktop**. Three build jobs run
   (`darwin-aarch64`, `darwin-x86_64`, `windows-x86_64`), then `publish`.
2. Open the **Releases** page. The new release has
   `focusledger-darwin-aarch64`, `focusledger-darwin-x86_64`,
   `focusledger-windows-x86_64.exe`, their `.sig` files, and `latest.json`.
   These are the raw binaries the updater uses; there is no `.dmg` or `.exe`
   installer yet.
3. If a job fails, open it and read the failing step. Send that log to fix it.
4. Installed apps find the new version through
   `releases/latest/download/latest.json` and verify it with the embedded
   updater public key.

## Camera presence feature

The presence engine is compiled only with the `camera` Cargo feature. `ci.yml`
checks it in the `camera` job (Linux tests) and in the `desktop-shell` job
(`cargo check --features "desktop-shell,camera"` on macOS and Windows).
That macOS/Windows check passed (CI run 52461771345), so release builds in
`release-desktop.yml` now use `--features desktop-shell,camera`. If the check
ever fails again, set the release build back to `--features desktop-shell`.
The Tauri shell needs `desktop-shell` on the command line because the feature
is not a default.

Runtime knobs (environment of the desktop process):

| Variable | Meaning |
| --- | --- |
| `FOCUSLEDGER_CAMERA_INDEX` | Camera index, default `0` |
| `FOCUSLEDGER_ONNX_MODEL` | Path to a YOLOv8-style ONNX detector; without it the engine uses micro-motion only |

Model convention: one float32 input `[1, 3, 640, 640]` (RGB, 0..1,
letterboxed with gray 114 padding) and one output shaped `[1, 4 + classes, N]`
or `[1, N, 4 + classes]`, where class `0` means person/torso/head-shoulders.
Preprocessing, output decoding, non-maximum suppression, and torso
confidence are pure Rust in `desktop/src-tauri/src/vision/detect.rs` and unit
tested. Camera frames are opened only when input happened in the last 45
seconds and the 30-second scheduler is due; frames stay in RAM and are never
written to disk. `desktop/src-tauri/Info.plist` carries the macOS camera and
Apple Events usage strings.

Build checks:

```bash
cargo test --manifest-path desktop/src-tauri/Cargo.toml --features camera --lib vision::
cargo check --manifest-path desktop/src-tauri/Cargo.toml --features "desktop-shell,camera"
```

On Linux the v4l2 backend needs libclang and Linux video headers
(`sudo apt-get install libclang-dev linux-libc-dev`). `ort` downloads the
prebuilt ONNX Runtime binaries at build time.

## Google Drive (optional, drive.file only)

Drive backup uses the non-sensitive `drive.file` scope, so FocusLedger can see
only files it creates under `/FocusLedger Backups/`. Create a free Google Cloud
project, enable the Google Drive API, create a **Desktop app** OAuth client,
and place the client id in the desktop build configuration
(`FOCUSLEDGER_GOOGLE_CLIENT_ID`). There is no client secret in a public
desktop app; OAuth uses PKCE. Wi-Fi only. Local CSV export and paired desktop
sync work without Drive.

The UI Drive card shows **Not configured** until `FOCUSLEDGER_GOOGLE_CLIENT_ID`
is set at build time or in the environment of the local server. The OAuth
loopback redirect is `http://127.0.0.1:<port>/api/v1/drive/callback`; the
owner-only token file `drive-token.json` lives beside the SQLite database.

## Running locally

```bash
# Rust core checks and tests
cargo fmt --manifest-path desktop/src-tauri/Cargo.toml --check
cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path desktop/src-tauri/Cargo.toml

# Frontend
cd desktop && npm ci && npm run build

# Local server with the built UI (development preview only; binds loopback)
FOCUSLEDGER_DEV_BYPASS_PERMISSIONS=1 \
  cargo run --manifest-path desktop/src-tauri/Cargo.toml -- serve ./focus.db
# open http://127.0.0.1:4321

# Tauri shell type-check (Linux needs libwebkit2gtk-4.1-dev, libgtk-3-dev,
# libayatana-appindicator3-dev, libsoup-3.0-dev and their -dev dependencies)
cargo check --manifest-path desktop/src-tauri/Cargo.toml --features desktop-shell
```

The Linux permission bypass works only in debug builds and only when
`FOCUSLEDGER_DEV_BYPASS_PERMISSIONS=1` is set. Linux is a development preview
target; shipped tracking targets are macOS, Windows, and Android.

Optional `yt-dlp` on PATH (or `FOCUSLEDGER_YTDLP=/path/to/yt-dlp`) enables the
Clean Player fallback for videos whose owners disabled embedding. Without it,
embeddable videos still play and non-embeddable ones show a clear message.

## Android companion

```bash
cd android
gradle testDebugUnitTest
gradle assembleDebug
```

Requires Java 17 and the Android SDK (platform 35). On first launch the app
asks whether you used FocusLedger before, then shows the non-dismissible
permission gate (Usage Access, overlay, notifications, battery exemption).
Pair with the desktop via **Pair phone → Pair an Android device** and scan the
QR code on the same Wi-Fi (or install free Tailscale on both devices).

## Pairing and local network discovery

`GET /api/v1/pair/new` builds the QR code from the desktop's stable
`desktop_device_id` (stored in SQLite `app_settings`), the actual listen port,
the `.local` host name, and the Tailscale IPv4 address when the `tailscale`
CLI is installed. While the server runs, the desktop advertises
`_focusledger._tcp.local.` over mDNS with TXT records `device_id`, `name`,
`protocol=1`, and `version`. `GET /api/v1/discover` lists other FocusLedger
instances seen on the LAN during a short browse and reports this desktop's own
service name.

The Android app tries the QR host names first. If none answer, it browses
`_focusledger._tcp.` with `NsdManager`, keeps the service whose `device_id`
matches the scanned QR, and retries against the resolved `http://<ip>:<port>`
(cached for 60 seconds). A `401` is never retried on another address. mDNS is
link-local only; Tailscale sync needs no discovery.

## Cost and privacy rules to keep

- No paid servers, databases, AI APIs, store listings, or ads.
- No browser extensions. Desktop URL tracking uses native OS APIs
  (macOS Accessibility, Windows UI Automation) across installed browsers,
  profiles, and private windows.
- Backups and exports are pure CSV: RFC 4180, UTF-8 BOM, ISO-8601 UTC, and
  reversible apostrophe escaping for fields starting with `=`, `+`, `-`, `@`.
- Backups live in `Documents/FocusLedger Backups/YYYY-MM-DD/` (Android uses the
  SAF folder picker, never All Files Access).
- YouTube rules (`youtube.com`, `youtu.be`) stay locked to Distraction at the
  database, CSV parser, and import layers.
