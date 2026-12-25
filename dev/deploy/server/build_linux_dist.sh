#!/usr/bin/env bash
# build_linux_dist.sh - rebuild the Linux server bundle in dist/linux-x86_64/bin.
#
# The server side (Anolis 8 / CentOS 7 class, glibc 2.28) must NOT link glibc:
# every binary here is x86_64-unknown-linux-musl, statically linked (static-pie),
# so it runs on any x86_64 Linux regardless of the host's glibc.
#
# The release workflow's ubuntu-22.04 job builds the *desktop app* installer
# (glibc dynamic) and has nothing to do with this bundle — do not reuse its
# artifacts, and do not `cargo build` the default host target for the server.
# The `build-linux-musl` job runs this same script, then `release_assets.mjs
# core-musl`, to publish the bundle as acowork-core-linux-x86_64-musl.tar.gz.
#
# Run inside Linux or WSL2 (Windows: `wsl -d Ubuntu-22.04 -- bash ...`):
#   ./dev/deploy/server/build_linux_dist.sh
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
TRIPLE=x86_64-unknown-linux-musl
TARGET_DIR="${ACOWORK_MUSL_TARGET_DIR:-$HOME/relay-target}"
OUT="$ROOT/dist/linux-x86_64/bin"

BINS="acowork-relay acowork-node acowork-runtime acowork-gateway
      acowork-memory acowork-pm acowork-user acowork-doc acowork-lsp-relay
      acowork-sign acowork-verify acowork-keygen acowork-pack acowork-pack-app"

# No acowork-embed: it dlopens libonnxruntime.so (glibc) — see
# dist/linux-x86_64/deploy/README.md.
CARGO_TARGET_DIR="$TARGET_DIR" cargo build --release --target "$TRIPLE" \
    --manifest-path "$ROOT/core/Cargo.toml" \
    -p acowork-relay -p acowork-node -p acowork-runtime -p acowork-gateway \
    -p acowork-memory -p acowork-pm -p acowork-user -p acowork-doc \
    -p acowork-lsp-relay -p acowork-sign

mkdir -p "$OUT"
for b in $BINS; do
    src="$TARGET_DIR/$TRIPLE/release/$b"
    # The one guard that catches a wrong-target build: a host (glibc) build
    # lands in target/release and is dynamically linked.
    if ! file "$src" | grep -q 'static-pie'; then
        echo "FATAL: $b is not a static-pie musl binary: $(file "$src")" >&2
        exit 1
    fi
    install -m 0755 "$src" "$OUT/$b"
done

echo "OK: $OUT refreshed with $TRIPLE static binaries"
