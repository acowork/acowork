#!/usr/bin/env bash
# Self-check for the server bundle payload (install.sh + its packaging wiring).
# Run it after touching install.sh, the relay unit template, or
# release_assets.mjs: it asserts the invariants those three depend on, so a
# rename in one of them fails here instead of on an operator's box.
#
#   bash dev/deploy/server/selftest.sh
set -uo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
INSTALL=$ROOT/dev/deploy/server/install.sh
UNIT=$ROOT/dev/deploy/relay/acowork-relay.service
ASSETS=$ROOT/dev/common/release_assets.mjs
fails=0
check() { if eval "$2"; then printf '  ok   %s\n' "$1"; else printf '  FAIL %s\n' "$1"; fails=$((fails + 1)); fi; }

# 1. syntax
check "install.sh parses" 'bash -n "$INSTALL"'

# 2. the payload the release bundles: every SERVER_FILES path must exist
for f in dev/deploy/server/install.sh dev/deploy/relay/acowork-relay.service \
         docs/runbooks/relay-selfhost-cn-deploy.md \
         docs/runbooks/relay-ecs-cloudflare-deploy.md \
         docs/runbooks/relay-esa-dns-deploy.md; do
  check "exists: $f" '[ -f "$ROOT/$f" ]'
done

# 3. install.sh rewrites the unit with `sed s/relay.example.com/<domain>/g`;
#    every placeholder must go, or a real domain ends up next to a stale one.
check "sed clears every relay.example.com placeholder" \
  '[ -z "$(sed "s/relay\.example\.com/relay.test.example/g" "$UNIT" | grep -F "relay.example.com")" ]'
check "relay unit placeholder appears in ExecStart (>=4)" \
  '[ "$(sed -n "/^ExecStart/,/^$/p" "$UNIT" | grep -o "relay\.example\.com" | wc -l | tr -d " ")" -ge 4 ]'

# 4. packaging wiring: relay is required in the server bundle, and the payload
#    list names the installer we just checked
check "REQUIRED lists acowork-relay" 'grep -q "'"'"'acowork-relay'"'"'" "$ASSETS"'
check "SERVER_FILES lists install.sh" 'grep -q "dev/deploy/server/install.sh" "$ASSETS"'

# 5. install.sh asks for these three binaries; they must be in REQUIRED or the
#    bundle can ship without them and the installer dies at step 2.
for b in acowork-gateway acowork-node acowork-runtime; do
  check "$b is in REQUIRED" 'grep -q "'"'"'$b'"'"'" "$ASSETS"'
done

# 6. enrollment-token parsing against the real CLI output shape
token_out=$(printf 'Enrollment token created (one-time, TTL 120m):\ntok-abc123\n\nPass it to a node on first boot:\n  acowork-node start --token <token>\n')
parsed=$(printf '%s' "$token_out" | awk '/Enrollment token created/{getline; print; exit}')
check "token parse" '[ "$parsed" = "tok-abc123" ]'

# 7. relay diagnosis: SAN matching and key/cert pairing, for an RSA and an
#    ECDSA key (acme.sh defaults to ECC — `-modulus` would break there).
td=$(mktemp -d); trap 'rm -rf "$td"' EXIT
for kind in rsa ec; do
  case $kind in
    rsa) gen="openssl req -x509 -newkey rsa:2048" ;;
    ec)  gen="openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1" ;;
  esac
  $gen -nodes -keyout "$td/k-$kind.pem" -out "$td/c-$kind.pem" -days 1 \
    -subj "/CN=relay.example.com" \
    -addext "subjectAltName=DNS:relay.example.com,DNS:*.relay.example.com" 2>/dev/null
  san=$(openssl x509 -in "$td/c-$kind.pem" -noout -ext subjectAltName 2>/dev/null)
  check "SAN exact name ($kind)"      'printf "%s" "$san" | grep -qF "DNS:relay.example.com"'
  check "SAN wildcard name ($kind)"   'printf "%s" "$san" | grep -qF "DNS:*.relay.example.com"'
  cp_pub=$(openssl x509 -in "$td/c-$kind.pem" -noout -pubkey 2>/dev/null | openssl md5)
  k_pub=$(openssl pkey -in "$td/k-$kind.pem" -pubout 2>/dev/null | openssl md5)
  check "cert/key pair matches ($kind)" '[ "$cp_pub" = "$k_pub" ]'
  check "not expired ($kind)" 'openssl x509 -in "$td/c-$kind.pem" -noout -checkend 0 >/dev/null 2>&1'
done

# 8. a cert without the wildcard must NOT satisfy the diagnostic
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$td/nk.pem" -out "$td/nc.pem" -days 1 \
  -subj "/CN=relay.example.com" -addext "subjectAltName=DNS:relay.example.com" 2>/dev/null
nsan=$(openssl x509 -in "$td/nc.pem" -noout -ext subjectAltName 2>/dev/null)
check "wildcard-less cert is rejected" '! printf "%s" "$nsan" | grep -qF "DNS:*.relay.example.com"'

# 9. preflight gates. `command -v systemctl` passes on container images and on
#    WSL without systemd=true, and the install then half-applies (binaries in
#    /usr/local/bin, no units). curl is needed by every path, so it is checked
#    once in preflight, not per branch.
check "preflight requires systemd to be running, not merely installed" \
  'grep -q "/run/systemd/system" "$INSTALL"'
check "curl is checked once, in preflight" \
  '[ "$(grep -c "command -v curl" "$INSTALL")" -eq 1 ]'
# 10. the advertise host goes verbatim into the unit's ExecStart — a value with
#     whitespace or a systemd specifier (%) must be refused before it is written.
check "advertise host is charset-guarded" 'grep -q "advertise host 格式不对" "$INSTALL"'
adv_bad='my host%i'
case "$adv_bad" in ''|*[!A-Za-z0-9.:_-]*) adv_rejected=1 ;; *) adv_rejected=0 ;; esac
case "10.0.0.5" in ''|*[!A-Za-z0-9.:_-]*) adv_ok=0 ;; *) adv_ok=1 ;; esac
check "advertise host guard rejects 'my host%i' and accepts an IP" \
  '[ "$adv_rejected" = 1 ] && [ "$adv_ok" = 1 ]'

echo
if [ "$fails" -eq 0 ]; then echo "selftest: all checks passed"; else echo "selftest: $fails check(s) failed"; exit 1; fi
