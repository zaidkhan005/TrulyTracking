#!/usr/bin/env bash
# Check that every GitHub Actions secret used by the release workflows exists
# in the repository before a `v*` tag is pushed.
#
# Usage: scripts/check-release-secrets.sh [owner/repo]
#
# Needs the GitHub CLI (`gh`, https://cli.github.com) logged in with read
# access to the repository. Only secret NAMES are checked; GitHub never shows
# secret values. To also catch empty or wrong values, run the
# "Release preflight (secret presence check)" workflow in the Actions tab.

set -euo pipefail

REPO="${1:-${GITHUB_REPOSITORY:-zaidkhan005/TrulyTracking}}"

# Needed by desktop and Android release workflows, which both start on `v*` tags.
REQUIRED=(
  TAURI_SIGNING_PRIVATE_KEY
  TAURI_SIGNING_PRIVATE_KEY_PASSWORD
  FOCUSLEDGER_UPDATER_PUBLIC_KEY
  MACOS_CERTIFICATE_P12_BASE64
  MACOS_CERTIFICATE_PASSWORD
  MACOS_CERT_SHA256
  ANDROID_KEYSTORE_BASE64
  ANDROID_KEYSTORE_PASSWORD
  ANDROID_KEY_ALIAS
  ANDROID_KEY_PASSWORD
  ANDROID_CERT_SHA256
)

# Optional: enables the in-app Google Drive card. Missing is fine.
OPTIONAL=(
  FOCUSLEDGER_GOOGLE_CLIENT_ID
)

if ! command -v gh >/dev/null 2>&1; then
  echo "ERROR: gh CLI not found. Install it from https://cli.github.com" >&2
  exit 2
fi

if ! existing="$(gh secret list --repo "$REPO" --json name --jq '.[].name' 2>/dev/null)"; then
  echo "ERROR: could not list secrets for $REPO. Run: gh auth login" >&2
  exit 2
fi

echo "Checking release secrets in $REPO"

missing=0
for name in "${REQUIRED[@]}"; do
  if printf '%s\n' "$existing" | grep -qx "$name"; then
    echo "  OK      $name"
  else
    echo "  MISSING $name"
    missing=$((missing + 1))
  fi
done

for name in "${OPTIONAL[@]}"; do
  if printf '%s\n' "$existing" | grep -qx "$name"; then
    echo "  OK      $name (optional)"
  else
    echo "  -       $name (optional, not set)"
  fi
done

if [ "$missing" -gt 0 ]; then
  echo "FAILED: $missing required secret(s) missing. Add them under Settings -> Secrets and variables -> Actions before pushing a v* tag."
  exit 1
fi

echo "PASS: all required release secrets exist."
echo "Next: run the \"Release preflight (secret presence check)\" workflow, then push the tag."
