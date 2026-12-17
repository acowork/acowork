#!/usr/bin/env bash
# sign_staged_binaries.sh - Developer-ID sign the `bin/*` resources before the
# macOS bundler copies them into ACowork.app.
#
# Why this exists: Tauri signs the .app and its own binaries, but NOT the
# files we stage as `bundle.resources` (`bin/*` -> Contents/Resources). Apple's
# notary then rejects every one of them:
#   "The binary is not signed with a valid Developer ID certificate."
#   "The signature does not include a secure timestamp."
#   "The executable does not have the hardened runtime enabled."
# Ten files: nine sidecars (gateway / runtime / embed / pm / node / doc / user /
# memory / lsp-relay) plus libonnxruntime.dylib.
#
# Wired as `build.beforeBundleCommand` from package_desktop_macos.sh: that hook
# runs after build.rs stages the binaries into src-tauri/bin and before the
# bundler copies them, which is the only window where signing sticks. The
# signature lives in the Mach-O file, so the copy carries it into the bundle.
#
# Tauri imports APPLE_CERTIFICATE into its own keychain only after the bundle
# exists, so at hook time codesign answers "no identity found". The certificate
# is imported here too, into a throwaway keychain — the same sequence
# tauri-bundler does, for the same reason.
set -euo pipefail

[ "$(uname -s)" = "Darwin" ] || exit 0

if [ -z "${APPLE_SIGNING_IDENTITY:-}" ] || [ -z "${APPLE_CERTIFICATE:-}" ]; then
    echo "sign_staged_binaries: no signing identity/certificate — leaving bin/ unsigned"
    exit 0
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="$SCRIPT_DIR/../../../apps/acowork-desktop/src-tauri/bin"

KEYCHAIN_PATH="${RUNNER_TEMP:-/tmp}/acowork-hook.keychain-db"
KEYCHAIN_PASSWORD="$(openssl rand -base64 24)"
P12_PATH="$(mktemp "${RUNNER_TEMP:-/tmp}/acowork-cert.XXXXXX.p12")"

printf '%s' "$APPLE_CERTIFICATE" | tr -d '\n\r' | base64 -D -o "$P12_PATH"
security delete-keychain "$KEYCHAIN_PATH" 2>/dev/null || true
security create-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN_PATH"
security set-keychain-settings -lut 21600 "$KEYCHAIN_PATH"
security unlock-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN_PATH"
security import "$P12_PATH" -k "$KEYCHAIN_PATH" -P "$APPLE_CERTIFICATE_PASSWORD" -A
security set-key-partition-list -S apple-tool:,apple:,codesign: -s \
    -k "$KEYCHAIN_PASSWORD" "$KEYCHAIN_PATH" >/dev/null
security list-keychains -d user -s "$KEYCHAIN_PATH" \
    $(security list-keychains -d user | tr -d '"')
rm -f "$P12_PATH"

signed=0
for f in "$BIN_DIR"/*; do
    [ -f "$f" ] || continue
    # Only Mach-O: bin/ also holds lsp_servers.json and friends.
    file -b "$f" | grep -q "Mach-O" || continue
    codesign --force --options runtime --timestamp \
        --sign "$APPLE_SIGNING_IDENTITY" "$f"
    codesign --verify --strict "$f"
    signed=$((signed + 1))
done

echo "sign_staged_binaries: signed $signed binaries in $BIN_DIR"
[ "$signed" -gt 0 ] || { echo "ERROR: nothing to sign — build.rs did not stage bin/" >&2; exit 1; }
