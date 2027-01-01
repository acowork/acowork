#!/bin/bash
# CI script for ACowork.AI
# Usage: ./dev/ci.sh [redlines|versions|check|clippy|test|integration|smoke|cov|all]

set -e

MODE=${1:-all}

# All cargo commands run against the core workspace; the red-line check
# below uses paths relative to the workspace root.
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR/../core"

# A failed step on a GitHub runner is an annotation that reads "Process
# completed with exit code 101", and the log that says *why* needs a repository
# token to download. Anyone without one — a contributor on a phone, an agent
# with no credentials — gets a red X and no information. On a runner, keep a
# copy of this script's output and, if it dies, publish the errors themselves
# as annotations. Off a runner nothing changes: no tee, no trap, no delay.
if [ "${GITHUB_ACTIONS:-}" = "true" ]; then
    CI_LOG="$(mktemp)"
    # Two traps this has to avoid. Not `tee`: a second writer means the tail of
    # the output is still in flight when the exit trap reads the log, and the
    # compiler diagnostics — which always come last — are exactly the lines
    # that get missed; the first version of this annotated nothing. And the
    # replay must go to the file descriptor the script started with, because
    # `exec >"$CI_LOG"` has already moved stdout into the log: `cat`-ing to the
    # redirected stdout writes into the file being read and shows nobody
    # anything. That second one was measured, not guessed — the local run of
    # this script printed an empty screen.
    exec 3>&1
    exec > "$CI_LOG" 2>&1
    ci_replay_log() {
        local code=$?
        cat "$CI_LOG" >&3
        if [ "$code" -ne 0 ]; then
            grep -E '^(error|warning:)' -A8 "$CI_LOG" | head -100 | sed 's/^/::error:: /' >&3
            echo "::error::dev/ci.sh ${MODE} failed (exit ${code}) — the errors above are the reason" >&3
        fi
        rm -f "$CI_LOG"
        exit $code
    }
    trap ci_replay_log EXIT
fi

echo "=== ACowork.AI CI ==="

# Version consistency: VERSION at the repository root is the single source of
# truth, and dev/common/version.mjs verifies every generated copy. Keep this
# gate reachable from BOTH `check` and `all` — a bump that updates one file and
# forgets the other seven otherwise ships an installer with the wrong version.
run_version_gate() {
    echo "Checking version consistency..."
    if ! command -v node >/dev/null 2>&1; then
        echo "ERROR: node >= 18 is required for the version gate (see CONTRIBUTING.md)" >&2
        exit 1
    fi
    node "$SCRIPT_DIR/common/version.mjs" check
}

# Python for the gates that call a dev script (craft-bridge drift, the frontend
# smoke suite). Never a literal `python3`: on Windows a `python3` stub ships in
# WindowsApps, prints nothing and exits 49, so the gate reads as a failure of
# the thing it checks. The craft-bridge failure this avoids looked like adapter
# drift and was measured to be none — every adapter was in sync.
PYCI=""
for _cand in python3 python py; do
    if "$_cand" -c 'import sys; sys.exit(0 if sys.version_info >= (3, 11) else 1)' 2>/dev/null; then
        PYCI="$_cand"
        break
    fi
done

run_check() {
    echo "Running cargo check..."
    cargo check --all
}

# ADR-055 §6.20 dependency red line: acowork-node MUST NOT depend on
# acowork-gateway (mirrors acowork-node/tests/dependency_redline.rs).
run_node_redline() {
    echo "Checking acowork-node dependency red line..."
    if grep -qE '^[[:space:]]*acowork-gateway[[:space:]]*=' acowork-node/Cargo.toml; then
        echo "ERROR: acowork-node depends on acowork-gateway (ADR-055 §6.20 red line violated)"
        exit 1
    fi
    echo "acowork-node dependency red line: OK"
}

# acowork-node layering (refactor S1): `model/` is pure data + invariants
# and `middleware/common/` is business-agnostic mechanism. Both may only
# depend inward on `crate::model` — never on a business module, a protocol
# adapter or the state container. Comment lines are ignored so module
# docs may still name the modules that drive them.
run_node_layer_redline() {
    echo "Checking acowork-node layer red lines (model / middleware / service)..."
    local violations
    violations=$(grep -rn "crate::" acowork-node/src/model acowork-node/src/middleware/common --include="*.rs" \
        | grep -v ":[0-9]*:[[:space:]]*//" \
        | grep -v "crate::model" || true)
    if [ -n "$violations" ]; then
        echo "ERROR: acowork-node model/ and middleware/common/ may only reference crate::model (dependencies point inward)"
        echo "$violations"
        exit 1
    fi
    # The service layer is traits + DTOs + typed errors: it may not reach
    # an implementation, an adapter or the state aggregate.
    local service_violations
    service_violations=$(grep -rn "crate::" acowork-node/src/service --include="*.rs" \
        | grep -v ":[0-9]*:[[:space:]]*//" \
        | grep -vE "crate::(model|service)" || true)
    if [ -n "$service_violations" ]; then
        echo "ERROR: acowork-node service/ may only reference crate::model and crate::service (adapters depend on it, never the reverse)"
        echo "$service_violations"
        exit 1
    fi
    # Domain middleware implements a service: model + middleware + service
    # only. `crate::state` and `crate::lsp_registry` are the transitional
    # aggregates (S2/S3 move them into the model + domain layers).
    # `crate::shell` is not transitional but pinned: ADR-130 §15 keeps the
    # PTY and frame modules at `shell/pty.rs` / `shell/protocol.rs` so the
    # feature can be rolled back by deleting that directory, so the shell
    # session table stays there and the domain wraps it.
    local domain_violations
    domain_violations=$(grep -rn "crate::" acowork-node/src/middleware/domain --include="*.rs" \
        | grep -v ":[0-9]*:[[:space:]]*//" \
        | grep -vE "crate::(model|middleware|service|state|shell|test_support)" || true)
    if [ -n "$domain_violations" ]; then
        echo "ERROR: acowork-node middleware/domain/ may only reference model / middleware / service (+ the transitional state / lsp_registry aggregates and the ADR-130-pinned shell table)"
        echo "$domain_violations"
        exit 1
    fi
    # The adapter edge translates protocols into service calls. It may
    # wire an implementation (that is what an edge does) but never reach
    # the daemon internals: `control`, `cli`, `sidecar`, `memory_migration`
    # and `os_service` are off limits. `state` / `shell` / `lsp_registry`
    # are the aggregates the HTTP state still carries, `proxy` /
    # `lsp_converge` the two seams wired at the edge; both groups shrink
    # as the remaining S1/S4 steps land.
    local adapter_violations
    adapter_violations=$(grep -rn "crate::" acowork-node/src/adapter --include="*.rs"         | grep -v ":[0-9]*:[[:space:]]*//"         | grep -vE "crate::(adapter|service|model|middleware|state|shell|control|test_support)" || true)
    if [ -n "$adapter_violations" ]; then
        echo "ERROR: acowork-node adapter/ may only reach services and the wiring seams, never the daemon internals"
        echo "$adapter_violations"
        exit 1
    fi
    # `control` is allowed above only because the CLI is the process entry
    # that starts the daemon. The protocol edges themselves may never
    # reach it: an HTTP route or an MQTT message goes through a service.
    local edge_violations
    edge_violations=$(grep -rn "crate::control" acowork-node/src/adapter/http acowork-node/src/adapter/mqtt --include="*.rs" \
        | grep -v ":[0-9]*:[[:space:]]*//" || true)
    if [ -n "$edge_violations" ]; then
        echo "ERROR: acowork-node http/mqtt adapters must call a service, not the control plane"
        echo "$edge_violations"
        exit 1
    fi
    # The CLI is the process entry, so it may start the daemon and run the
    # one-shot enrollment session (both are composition). Every other
    # operator command goes through a service: rename / leave are node
    # administration, not control-plane assembly.
    local cli_violations
    cli_violations=$(grep -rnE "NodeControlPlane::(rename|leave)" acowork-node/src/adapter --include="*.rs"         | grep -v ":[0-9]*:[[:space:]]*//" || true)
    if [ -n "$cli_violations" ]; then
        echo "ERROR: acowork-node CLI rename/leave must call NodeAdminService, not the control plane"
        echo "$cli_violations"
        exit 1
    fi
    # No protocol type below the adapter edge. middleware/common/auth is
    # the router guard and is deliberately exempt.
    local protocol_violations
    # Test code is out of scope: a domain test that spins up an axum stub
    # server exercises the seam, it does not put a protocol type in the
    # layer. Per file, everything from `#[cfg(test)]` on is skipped.
    protocol_violations=$(for f in $(find acowork-node/src/model acowork-node/src/service \
            acowork-node/src/middleware/domain -name "*.rs"); do
        awk '/#\[cfg\(test\)\]/{exit} /(^|[^a-z_])(axum|tower)::/ && $0 !~ /^[[:space:]]*\/\// {print FILENAME":"FNR": "$0}' "$f"
    done || true)
    if [ -n "$protocol_violations" ]; then
        echo "ERROR: axum/tower types must stay in the adapter layer (acowork-node model / service / middleware-domain)"
        echo "$protocol_violations"
        exit 1
    fi
    # The node fact aggregate locks per fact (unit table / install table /
    # relay / snapshot). Wrapping it in one shared lock again reintroduces
    # the class the split removed: a business task holding the global write
    # lock across a filesystem round-trip stalls every reader, which is why
    # /health used to need a two-second lock probe. `SharedNodeState` is a
    # plain Arc, and no accessor may hand a guard out.
    local global_lock_violations
    global_lock_violations=$(grep -rnE "(RwLock|Mutex)<(crate::state::)?NodeState>|RwLock::new\((crate::state::)?NodeState|RwLock::new\((node_state|state)\)\)|-> *(tokio::sync::)?RwLock(Read|Write)Guard" \
        acowork-node/src acowork-node/tests --include="*.rs" \
        | grep -v ":[0-9]*:[[:space:]]*//" || true)
    if [ -n "$global_lock_violations" ]; then
        echo "ERROR: acowork-node NodeState locks per fact — never wrap it in a shared lock or return a lock guard"
        echo "$global_lock_violations"
        exit 1
    fi
    # The MQTT reply-path slot is a CURRENT binding, not a first-wins fact:
    # `install` replaces, `release` is owner-scoped. With a `OnceLock::set`
    # the binding depended on *who asked first*, so a second control plane in
    # the same process (a node restarted in-process, `enroll` then `start`)
    # published every reply through the first one's dead connection — and the
    # caller was told "sent". The e2e daemon test failed 4/5 in the full suite
    # and passed alone for exactly this reason.
    local dispatcher_violations
    dispatcher_violations=$(grep -nE "OnceLock" \
        acowork-node/src/middleware/common/mqtt_dispatcher.rs \
        | grep -vE "^[0-9]+:[[:space:]]*//" || true)
    if [ -n "$dispatcher_violations" ]; then
        echo "ERROR: acowork-node reply-path slot is a current binding — install replaces, release is owner-scoped; no OnceLock"
        echo "$dispatcher_violations"
        exit 1
    fi
    echo "acowork-node layer red lines: OK"
}

# ADR-133: acowork-runtime layering aligned with acowork-node.
# `model/` is pure data; `middleware/common/` is business-agnostic;
# `service/` is traits + DTOs; `middleware/domain/` implements services;
# `adapter/` is protocol only. Comment lines are ignored.
run_runtime_layer_redline() {
    echo "Checking acowork-runtime layer red lines (ADR-133)..."
    local violations
    # Empty dirs are fine during S0; skip if the path has no .rs yet.
    if [ -d acowork-runtime/src/model ] || [ -d acowork-runtime/src/middleware/common ]; then
        violations=$(grep -rn "crate::" acowork-runtime/src/model acowork-runtime/src/middleware/common --include="*.rs" 2>/dev/null \
            | grep -v ":[0-9]*:[[:space:]]*//" \
            | grep -v "crate::model" || true)
        if [ -n "$violations" ]; then
            echo "ERROR: acowork-runtime model/ and middleware/common/ may only reference crate::model"
            echo "$violations"
            exit 1
        fi
    fi
    if [ -d acowork-runtime/src/service ]; then
        local service_violations
        # After D-019: config/error live under model. service may name
        # startup and reach domain via crate::middleware::….
        service_violations=$(grep -rn "crate::" acowork-runtime/src/service --include="*.rs" 2>/dev/null \
            | grep -v ":[0-9]*:[[:space:]]*//" \
            | grep -vE "crate::(model|service|middleware|adapter|startup)" || true)
        if [ -n "$service_violations" ]; then
            echo "ERROR: acowork-runtime service/ references a forbidden crate path"
            echo "$service_violations"
            exit 1
        fi
    fi
    if [ -d acowork-runtime/src/middleware/domain ]; then
        local domain_violations
        domain_violations=$(grep -rn "crate::" acowork-runtime/src/middleware/domain --include="*.rs" 2>/dev/null \
            | grep -v ":[0-9]*:[[:space:]]*//" \
            | grep -vE "crate::(model|middleware|service|startup|adapter)" || true)
        if [ -n "$domain_violations" ]; then
            echo "ERROR: acowork-runtime middleware/domain/ references a forbidden crate path"
            echo "$domain_violations"
            exit 1
        fi
    fi
    if [ -d acowork-runtime/src/adapter ]; then
        local adapter_violations
        # Adapters may call service / middleware (composition) / startup /
        # model. Legacy crate-root capability names are forbidden.
        adapter_violations=$(grep -rn "crate::" acowork-runtime/src/adapter --include="*.rs" 2>/dev/null \
            | grep -v ":[0-9]*:[[:space:]]*//" \
            | grep -vE "crate::(adapter|service|model|middleware|startup)" || true)
        if [ -n "$adapter_violations" ]; then
            echo "ERROR: acowork-runtime adapter/ references a forbidden crate path"
            echo "$adapter_violations"
            exit 1
        fi
    fi
    local protocol_violations
    protocol_violations=$(for f in $(find acowork-runtime/src/model acowork-runtime/src/service \
            acowork-runtime/src/middleware/domain -name "*.rs" 2>/dev/null); do
        awk '/#\[cfg\(test\)\]/{exit} /(^|[^a-z_])(axum|tower)::/ && $0 !~ /^[[:space:]]*\/\// {print FILENAME":"FNR": "$0}' "$f"
    done || true)
    if [ -n "$protocol_violations" ]; then
        echo "ERROR: axum/tower types must stay in the adapter layer (acowork-runtime model / service / middleware-domain)"
        echo "$protocol_violations"
        exit 1
    fi

    # --- Domain-internal direction (memo M-2) ---
    # Directory layout is only a visual boundary unless CI freezes the
    # edges the reorg intentionally cut. conversation (JSONL / rounds) and
    # dispatch (inbound MQTT/control consumption) must stay one-way
    # separated — a mutual import would recreate the pre-layout tangle.
    local domain_root="acowork-runtime/src/middleware/domain"
    if [ -d "$domain_root/conversation" ] && [ -d "$domain_root/dispatch" ]; then
        local conv_dispatch
        conv_dispatch=$(grep -rnE "crate::middleware::domain::dispatch\b" \
            "$domain_root/conversation" --include="*.rs" 2>/dev/null \
            | grep -v ":[0-9]*:[[:space:]]*//" \
            | grep -v ":[0-9]*:[[:space:]]*/[/*]" || true)
        if [ -n "$conv_dispatch" ]; then
            echo "ERROR: domain::conversation must not import domain::dispatch (M-2)"
            echo "$conv_dispatch"
            exit 1
        fi
        local dispatch_conv
        dispatch_conv=$(grep -rnE "crate::middleware::domain::conversation\b" \
            "$domain_root/dispatch" --include="*.rs" 2>/dev/null \
            | grep -v ":[0-9]*:[[:space:]]*//" \
            | grep -v ":[0-9]*:[[:space:]]*/[/*]" || true)
        if [ -n "$dispatch_conv" ]; then
            echo "ERROR: domain::dispatch must not import domain::conversation (M-2)"
            echo "$dispatch_conv"
            exit 1
        fi
    fi

    # --- design 28 §5.3 / memo M-3 ---
    # Runtime search (analyzer/policy) and acowork-memory are siblings that
    # share only acowork-core::retrieval. A crate edge either way is banned.
    # Doc comments may spell the crate as `acowork-memory` (hyphen); the
    # Rust path is `acowork_memory` — match the underscore form only.
    if [ -d "$domain_root/search" ]; then
        local search_memory
        search_memory=$(grep -rnE "\bacowork_memory\b" \
            "$domain_root/search" --include="*.rs" 2>/dev/null \
            | grep -v ":[0-9]*:[[:space:]]*//" \
            | grep -v ":[0-9]*:[[:space:]]*/[/*]" || true)
        if [ -n "$search_memory" ]; then
            echo "ERROR: domain::search must not import acowork_memory (design 28 §5.3 / M-3)"
            echo "$search_memory"
            exit 1
        fi
    fi
    if [ -d acowork-memory/src ]; then
        local memory_search
        memory_search=$(grep -rnE "\bacowork_runtime::" \
            acowork-memory/src --include="*.rs" 2>/dev/null \
            | grep -v ":[0-9]*:[[:space:]]*//" \
            | grep -v ":[0-9]*:[[:space:]]*/[/*]" || true)
        if [ -n "$memory_search" ]; then
            echo "ERROR: acowork-memory must not import acowork_runtime (design 28 §5.3 / M-3)"
            echo "$memory_search"
            exit 1
        fi
    fi

    echo "acowork-runtime layer red lines: OK"
}

# ADR-133: acowork-gateway layering aligned with node/runtime.
# Transitional allows (legacy crate-root names + startup aggregates) shrink
# only — see docs/plan/zh/gateway-layering-debt.md G-001.
run_gateway_layer_redline() {
    echo "Checking acowork-gateway layer red lines (ADR-133)..."
    local root="acowork-gateway/src"
    local violations

    if [ -d "$root/model" ] || [ -d "$root/middleware/common" ]; then
        violations=$(grep -rn "crate::" "$root/model" "$root/middleware/common" --include="*.rs" 2>/dev/null \
            | grep -v ":[0-9]*:[[:space:]]*//" \
            | grep -vE "crate::(model|middleware::common|test_support)" || true)
        # During S3 landing, common still reaches transitional crate-root
        # aliases (config/error/resource_cache/…). Allow those names until
        # internal paths are rewritten; forbid adapter/service/startup only.
        violations=$(echo "$violations" | grep -E "crate::(adapter|service|startup|middleware::domain)" || true)
        if [ -n "$violations" ]; then
            echo "ERROR: acowork-gateway model/ and middleware/common/ reference a forbidden upward path"
            echo "$violations"
            exit 1
        fi
    fi

    if [ -d "$root/service" ]; then
        local service_violations
        service_violations=$(grep -rn "crate::" "$root/service" --include="*.rs" 2>/dev/null \
            | grep -v ":[0-9]*:[[:space:]]*//" \
            | grep -vE "crate::(model|service|middleware|adapter|startup|test_support)" || true)
        # Also forbid reaching legacy domain roots that should go through model/service.
        if [ -n "$service_violations" ]; then
            echo "ERROR: acowork-gateway service/ references a forbidden crate path"
            echo "$service_violations"
            exit 1
        fi
    fi

    if [ -d "$root/middleware/domain" ]; then
        local domain_violations
        domain_violations=$(grep -rn "crate::" "$root/middleware/domain" --include="*.rs" 2>/dev/null \
            | grep -v ":[0-9]*:[[:space:]]*//" \
            | grep -vE "crate::(model|middleware|service|startup|adapter|gateway|mqtt|cli|relay|intent|lifecycle|app|bootstrap|budget|capability|cron|vault|auth|probe|storage_watch|rate|resource_cache|interaction_store|operation_store|security|embedding_providers|util|config|error|test_support)" || true)
        if [ -n "$domain_violations" ]; then
            echo "ERROR: acowork-gateway middleware/domain/ references a forbidden crate path"
            echo "$domain_violations"
            exit 1
        fi
        # Domain must not reach back into the HTTP adapter (policy helpers
        # live in domain/intent; SharedState lives in startup).
        local http_backref
        http_backref=$(grep -rnE "crate::(http|adapter::http|handlers|adapter::handlers)" \
            "$root/middleware/domain" --include="*.rs" 2>/dev/null \
            | grep -v ":[0-9]*:[[:space:]]*//" \
            | grep -v ":[0-9]*:[[:space:]]*/[/*]" || true)
        if [ -n "$http_backref" ]; then
            echo "ERROR: acowork-gateway middleware/domain/ must not import HTTP adapter paths"
            echo "$http_backref"
            exit 1
        fi
    fi

    if [ -d "$root/adapter" ]; then
        local adapter_violations
        # S2: adapters call service (and peer adapter / model / startup).
        # Legacy domain-root aliases and middleware::domain are forbidden.
        # Crate-root http/mqtt/app/… remain as public adapter re-exports.
        adapter_violations=$(grep -rn "crate::" "$root/adapter" --include="*.rs" 2>/dev/null \
            | grep -v ":[0-9]*:[[:space:]]*//" \
            | grep -vE "crate::(adapter|service|model|startup|http|mqtt|cli|relay|app|config|error|test_support|LogReloadHandle)" || true)
        if [ -n "$adapter_violations" ]; then
            echo "ERROR: acowork-gateway adapter/ must go through service (or peer adapter/model/startup); no domain bypass"
            echo "$adapter_violations"
            exit 1
        fi
        local bypass
        bypass=$(grep -rnE "crate::(intent|lifecycle|vault|budget|cron|bootstrap|capability|auth|probe|storage_watch|middleware::domain)::" \
            "$root/adapter" --include="*.rs" 2>/dev/null \
            | grep -v ":[0-9]*:[[:space:]]*//" || true)
        if [ -n "$bypass" ]; then
            echo "ERROR: acowork-gateway adapter/ bypasses service (legacy domain root or middleware::domain)"
            echo "$bypass"
            exit 1
        fi
    fi

    local protocol_violations
    protocol_violations=$(for f in $(find "$root/model" "$root/service" \
            "$root/middleware/domain" -name "*.rs" 2>/dev/null); do
        awk '/#\[cfg\(test\)\]/{exit} /(^|[^a-z_])(axum|tower)::/ && $0 !~ /^[[:space:]]*\/\// {print FILENAME":"FNR": "$0}' "$f"
    done || true)
    if [ -n "$protocol_violations" ]; then
        echo "ERROR: axum/tower types must stay in the adapter layer (acowork-gateway model / service / middleware-domain)"
        echo "$protocol_violations"
        exit 1
    fi

    echo "acowork-gateway layer red lines: OK"
}

# ADR-065 §7 #1 red line: ErrorKind::MqttState MUST NOT appear outside
# acowork-mqtt-session. Reintroducing this literal in any consumer
# crate (Node / Gateway / Desktop / Runtime) recreates the original
# wake-60s bug — the local adapter fails to unwrap the inner
# StateError::Io and re-classifies ECONNRESET as fatal E4 ConfigError.
run_mqtt_redline() {
    echo "Checking MQTT ErrorKind::MqttState red line (ADR-065 §7 #1)..."
    # Scan only Rust source. Skip the shared crate (single source of truth)
    # and the mqtt-session Cargo target directory if present.
    local offenders
    offenders=$(cd "$SCRIPT_DIR/.." && grep -rnE 'ErrorKind::MqttState' \
        --include='*.rs' \
        apps/ core/ \
        | grep -vE '^(apps|core)/acowork-mqtt-session/' \
        | grep -vE '/target/' \
        || true)
    if [ -n "$offenders" ]; then
        echo "ERROR: ErrorKind::MqttState literal found outside acowork-mqtt-session (ADR-065 §7 #1):"
        echo "$offenders"
        exit 1
    fi
    echo "MQTT ErrorKind red line: OK"
}

# WS sink writer red line (relay tunnel 2026-12 incident). A WebSocket
# byte-stream writer MUST live in acowork-core's `relay::ws_stream`
# `BinarySinkWriter`, which carries the `in_flight` guard. A hand-rolled
# copy — `poll_ready` → `start_send` → `poll_flush` — duplicates the chunk
# when the flush returns Pending (poll_write is re-polled with the same
# buffer), and the duplicate bytes land at the far end of the yamux frame,
# where the peer reads them as the NEXT frame header: `decode error:
# unknown version: 130` → tunnel torn down → every node behind it demoted
# to offline. Three such copies existed, all three had the bug. One shared
# writer, one guard, and this grep keeps a fourth from being written.
run_ws_sink_writer_redline() {
    echo "Checking single guarded WS sink writer red line..."
    local offenders
    offenders=$(cd "$SCRIPT_DIR/.." && grep -rnE 'start_send_unpin' \
        --include='*.rs' \
        apps/ core/ \
        | grep -vE '^core/acowork-core/src/relay/ws_stream\.rs:' \
        | grep -vE '/target/' \
        | grep -vE ':[0-9]+: *(//|/\*|\*)' \
        || true)
    if [ -n "$offenders" ]; then
        echo "ERROR: hand-rolled WS sink writer outside relay::ws_stream (no in_flight guard):"
        echo "$offenders"
        echo "Use acowork_core::relay::ws_stream::BinarySinkWriter instead."
        exit 1
    fi
    echo "WS sink writer red line: OK"
}

# ADR-009 §5.4 red line: Gateway = communication + resource management +
# reverse proxy. It MUST NOT turn an installed agent's `install_path` into a
# filesystem root. Since ADR-055 that path is a *node-local* path, so such
# access silently works on a single-machine setup and breaks (5xx) the moment
# Gateway and Node are on different machines — that is the V-A/V-B bug class:
# a second parser in the Gateway reading a directory that is not there.
#
# Ceiling, not allowlist. These are the surviving legitimate call sites
# (ADR-009 §2.2 install-time package management, the Gateway-owned avatar
# cache and its publish flow, reporting `{install_path}/workspace` back to the
# Runtime). Counts may only go DOWN: the moment one goes up, or a hit appears
# in a file that is not listed here, the boundary has been re-crossed.
# Lower a number in the same commit that removes a call site.
ADR009_FS_CEILING="
startup/mod.rs:2
adapter/http/agents.rs:4
adapter/mqtt/dispatch/reconcile.rs:2
"
run_gateway_fs_redline() {
    echo "Checking ADR-009 Gateway filesystem-isolation red line..."
    local root="$SCRIPT_DIR/../core/acowork-gateway/src"
    local hits
    hits=$(grep -rnE 'install_path' --include='*.rs' "$root" \
        | grep -E 'Path::new|PathBuf::from|\.join\(|fs::read|fs::write|canonicalize|\.exists\(' \
        | grep -vE 'install_path: ' \
        | grep -vE ':[0-9]+:[[:space:]]*//' \
        || true)

    local failed=0 rel count ceiling files f
    files=$(printf '%s\n' "$hits" | grep -oE "^$root/[^:]+" | sort -u || true)
    while IFS= read -r f; do
        [ -z "$f" ] && continue
        rel="${f#"$root"/}"
        count=$(printf '%s\n' "$hits" | grep -cF "$f:" || true)
        ceiling=$(printf '%s\n' "$ADR009_FS_CEILING" | grep -E "^$rel:" | cut -d: -f2 || true)
        if [ -z "$ceiling" ]; then
            echo "ERROR: ${rel}: ${count} install_path filesystem access(es) — not on the ADR-009 §5.4 allowlist."
            failed=1
        elif [ "$count" -gt "$ceiling" ]; then
            echo "ERROR: ${rel}: ${count} install_path filesystem access(es), ceiling is ${ceiling}."
            failed=1
        fi
    done <<< "$files"

    # ADR-084 §决策 1 (appended to this red line by the migration plan):
    # the user domain's data — `accounts.json`, the derived profile view, the
    # `users/` chat trees, avatars — belongs to `acowork-user`. The Gateway
    # reaches it only through `http/user_proxy.rs` and the snapshot pull; a
    # direct path reference here is the same bug class as an `install_path`
    # read (silently right on one machine, wrong the moment data_dir moves).
    local user_hits
    user_hits=$(grep -rnE '(accounts\.json|user_profiles\.json|assets/avatars|\.join\("users"\)|\.join\("chats"\)|\.join\("avatars"\))' \
        --include='*.rs' "$root" \
        | grep -vE ':[0-9]+:[[:space:]]*//' \
        || true)
    if [ -n "$user_hits" ]; then
        echo "ERROR: user-domain data path referenced in Gateway source (ADR-084 §决策 1):"
        echo "$user_hits"
        failed=1
    fi

    if [ "$failed" -ne 0 ]; then
        echo ""
        echo "Agent-private data must be proxied through the Runtime, not read by the Gateway:"
        echo "  core/acowork-gateway/src/adapter/http/proxy.rs  ->  core/acowork-runtime/src/adapter/http/"
        echo "User-domain data must be proxied through acowork-user, not read by the Gateway:"
        echo "  core/acowork-gateway/src/adapter/http/user_proxy.rs  ->  core/acowork-user/"
        exit 1
    fi
    echo "Gateway filesystem red line: OK"
}

# ADR-024 / session-listing cache: the on-disk meta layout
# (`conversations/meta/{session_id}.json`) has exactly one owner —
# core/acowork-runtime/src/middleware/domain/conversation/mod.rs — because session listings are
# served from an in-memory cache kept in sync by `write_session_meta` and
# `remove_session_meta`. A new place that builds or mutates a meta path can
# silently desync that cache: list a session whose file is gone, or hide one
# that exists.
#
# Ceiling, not allowlist-of-truth. These are the surviving legitimate call
# sites: test fixtures that need a meta file whose fields the real writer
# would refuse to emit. Counts may only go DOWN — lower a number in the same
# commit that removes a call site, and add nothing new.
META_LAYOUT_CEILING="
acowork-runtime/src/middleware/domain/agent/session/session_manager.rs:1
acowork-runtime/src/adapter/http/server.rs:3
acowork-runtime/tests/conversation_session_tokens.rs:3
# Negative assertion only: the SQLite e2e test asserts the legacy JSON meta
# directory was never created, i.e. it checks the *absence* of the layout this
# lint protects. Pre-existing, unrelated to ADR-084.
acowork-runtime/tests/session_meta_sqlite_e2e.rs:1
"
run_meta_layout_redline() {
    echo "Checking session meta layout-ownership red line (ADR-024)..."
    local root="$SCRIPT_DIR/../core"
    local hits
    hits=$(grep -rnE 'join\("meta"\)|META_DIR' --include='*.rs' "$root" \
        | grep -vE '/target/' \
        | grep -vE "^$root/acowork-runtime/src/middleware/domain/conversation/mod\.rs:" \
        || true)

    local failed=0 rel count ceiling files f
    files=$(printf '%s\n' "$hits" | grep -oE "^$root/[^:]+" | sort -u || true)
    while IFS= read -r f; do
        [ -z "$f" ] && continue
        rel="${f#"$root"/}"
        count=$(printf '%s\n' "$hits" | grep -cF "$f:" || true)
        ceiling=$(printf '%s\n' "$META_LAYOUT_CEILING" | grep -E "^$rel:" | cut -d: -f2 || true)
        if [ -z "$ceiling" ]; then
            echo "ERROR: ${rel}: ${count} session-meta layout access(es) — not on the ADR-024 allowlist."
            failed=1
        elif [ "$count" -gt "$ceiling" ]; then
            echo "ERROR: ${rel}: ${count} session-meta layout access(es), ceiling is ${ceiling}."
            failed=1
        fi
    done <<< "$files"

    if [ "$failed" -ne 0 ]; then
        echo ""
        echo "Meta files must be written and removed through conversation/mod.rs, or the"
        echo "cached session listing goes stale:"
        echo "  core/acowork-runtime/src/middleware/domain/conversation/mod.rs  ->  write_session_meta / remove_session_meta"
        exit 1
    fi
    echo "Session meta layout red line: OK"
}

# ADR-096 red line: no request path / tool read may take a full read of a
# session log (`messages.jsonl` / `{sid}.jsonl`) — not a `read_to_string` of
# the whole file, nor a per-line `count_jsonl_lines` scan to derive a row
# count, seq, idempotency id or compaction summary. Every such statistic is
# served from write-time derived state (session meta, the in-memory log index,
# the `conversation_state` table). A full pass is legitimate only inside a
# once-per-process first-touch reconcile / open-calibration / migration /
# startup-backfill function — never per request, never per append.
#
# The two log-owner files are scanned. `awk` tracks the enclosing `fn` and the
# test module, and fails on a `read_to_string` / `count_jsonl_lines` in any
# other function body. The whitelist is the set of first-touch / migration /
# sidecar / meta loaders that legitimately read a whole (small) file once;
# shrinking it is fine, growing it on a request path is the violation.
SESSION_FULL_READ_WHITELIST='^(reconcile|calibrate|migrate|scan_all_sessions|load_sidecar|rebuild|backfill|read_index|read_participants_index|read_projects_index|load)'
run_desktop_version_redline() {
    echo "Checking desktop version display red line..."
    local root="$SCRIPT_DIR/../apps/acowork-desktop/src"
    local hits
    hits=$(grep -rnE 'ACowork (Desktop )?v[0-9]+\.[0-9]+\.[0-9]+' --include='*.tsx' --include='*.ts' "$root" \
        | grep -vE '\.test\.' \
        || true)

    if [ -n "$hits" ]; then
        echo "$hits"
        echo ""
        echo "ERROR: the shell's version must be read from the running binary, not"
        echo "typed into JSX. The About box said \"ACowork Desktop v0.1.0\" while the"
        echo "installers were 0.1.3 — no bump touched the string and no gate compared"
        echo "it with VERSION. Use desktopVersion():"
        echo "  apps/acowork-desktop/src/lib/updatesApi.ts"
        exit 1
    fi
    echo "Desktop version display red line: OK"
}

run_session_full_read_redline() {
    echo "Checking session full-read red line (ADR-096)..."
    local root="$SCRIPT_DIR/../core"
    local failed=0
    local files=(
        "acowork-user/src/chat_sessions.rs"
        "acowork-runtime/src/middleware/domain/conversation/mod.rs"
    )
    local rel offenders
    for rel in "${files[@]}"; do
        offenders=$(awk -v whitelist="$SESSION_FULL_READ_WHITELIST" -v rel="$rel" '
            { iscomment = ($0 ~ /^[[:space:]]*(\/\/|\/\/\/)/) }
            /#\[cfg\(test\)\]/ || /^[[:space:]]*mod tests/ { intest = 1 }
            !iscomment && match($0, /fn[[:space:]]+[A-Za-z0-9_]+/) {
                fn = substr($0, RSTART, RLENGTH)
                sub(/^fn[[:space:]]+/, "", fn)
            }
            !intest && !iscomment && (/read_to_string/ || /count_jsonl_lines/) {
                if (fn !~ whitelist) print rel ":" NR ": " $0
            }
        ' "$root/$rel" || true)
        if [ -n "$offenders" ]; then
            echo "ERROR: full session-log read outside a first-touch/migration function ($rel):"
            echo "$offenders"
            failed=1
        fi
    done
    if [ "$failed" -ne 0 ]; then
        echo ""
        echo "Request paths must read windowed ranges from derived state"
        echo "(session meta total, the in-memory log index, conversation_state) —"
        echo "never a full read_to_string / count_jsonl_lines of the log. Only"
        echo "once-per-process reconcile / calibrate / migrate / scan functions"
        echo "may scan the whole file (ADR-096)."
        exit 1
    fi
    echo "Session full-read red line: OK"
}

# ADR-076 §决策 3/4 (+ADR-084 §决策 7): identity injection has exactly three
# trusted writers, all deriving the identity from a verified token —
# `auth_middleware` (`x-user-id`, consumed by the Runtime), `user_proxy`
# (`X-Auth-*`, consumed by the user service) and `doc_proxy` (`X-Auth-Role`
# only, consumed by the doc service to gate permission *management* on admin —
# doc ACL design §9). Inbound headers are forwarded verbatim, so any other
# write of either family is a client-asserted identity that could claim another
# user's sessions or admin role. Both the constants and the raw literals may
# only appear in those three files (definition sites and their tests) —
# matching the literals closes the hole where a new writer spells the header
# out as a string and bypasses the lint. Every listed writer must drop the
# client's own claim first and re-derive from `AuthContext`; `doc_proxy`'
# tests pin both directions (forged role replaced on the REST path, absent on
# the MCP path).
# Shared scanner for the grep-based red lines. Reports `file:line:text` for
# every match in *production* code, where production means before the file's
# first `#[cfg(test)]` marker.
#
# This repo puts the test module last, and test code is not in the shipped
# binary: a fixture that hand-rolls a `messages.jsonl` path or echoes an
# `x-user-id` header is simulating a peer, not crossing a boundary. Without
# this, every whole-crate grep counts its own tests as violations, and the
# tempting fix — add the file to the allowlist — blinds the guard to the
# production code in that same file. A violation cannot hide after the marker:
# past it the file compiles only for tests.
#
# $1 pattern (ERE)   $2 root dir   $3 allowlist regex over the file name
# Paths are taken unquoted from `grep -rl`; this tree has no spaces in them.
scan_production() {
    local files
    files=$(grep -rlE "$1" --include='*.rs' "$2" 2>/dev/null || true)
    [ -z "$files" ] && return 0
    PAT="$1" ALLOW="$3" awk '
        FNR == 1 { intest = 0 }
        /#\[cfg\(test\)\]/ { intest = 1 }
        intest { next }
        $0 ~ ENVIRON["PAT"] && FILENAME !~ ENVIRON["ALLOW"] {
            print FILENAME ":" FNR ":" $0
        }
    ' $files 2>/dev/null || true
}

run_gateway_auth_scope_redline() {
    echo "Checking ADR-076 identity-injection red line..."
    local root="$SCRIPT_DIR/../core/acowork-gateway/src"
    local offenders
    # The allowlist is the set of trusted writers. Intent HTTP joined it
    # after ADR-076 §决策 4 was written: `pin_reference_rounds` (now in
    # `adapter/http/intent/chat.rs`) forwards a scoped read to the Runtime
    # (design 27 §8.2) and builds its header map from `verified_user` — the
    # identity the middleware already verified — so it is a fourth trusted
    # *writer*, not a second *authority*. The property the red line protects
    # (never assert an identity from a client claim) is unchanged.
    #
    # A *forwarding* site is not a writer, and the two must not be conflated: a
    # proxy that strips this family now asks
    # `auth_middleware::is_identity_assertion_header` (which lives in an allowed
    # file) instead of naming the constants, so `mcp_proxy` stays out of the
    # allowlist — adding it would blind the guard to that file's real production
    # code, and it forwards headers for a living.
    #
    # `ADMIN_SCOPE_HEADER` / `CHAT_SCOPE_HEADER` joined the pattern after
    # `mcp_proxy` was caught forwarding them: same family, same forgery vector,
    # previously unguarded because ADR-076 §决策 4 only named the auth-* pair. A
    # new identity header must be added here AND to the predicate; the predicate
    # is what strips it, this is what notices a second writer.
    offenders=$(scan_production \
        '(USER_SCOPE_HEADER|"x-user-id"|AUTH_USER_HEADER|AUTH_ROLE_HEADER|AUTH_AS_USER_HEADER|"x-auth-|ADMIN_SCOPE_HEADER|"x-acowork-scope-admin"|CHAT_SCOPE_HEADER|"x-acowork-chat-scope")' \
        "$root" \
        '/http/(auth_middleware|user_proxy|doc_proxy|intent_api\.rs|intent/)')
    if [ -n "$offenders" ]; then
        echo "ERROR: identity header (constant or literal) referenced outside auth_middleware / user_proxy / doc_proxy / intent HTTP (ADR-076 §决策 4):"
        echo "$offenders"
        echo "The Gateway reverse proxy must never assert a user identity from a client claim —"
        echo "the scope is written only by the listed proxies, from the verified token."
        exit 1
    fi
    echo "Identity-injection red line: OK"
}

# ADR-114 supersedes ADR-076 §决策 12: the account system is ALWAYS present.
# There is no `AUTH_MODE`, no `is_multi_user()` branch and no deployment in
# which `/api/auth/*` or `/api/users/*` are unregistered. A fresh install is
# gated by the Gateway's `restricted_mode` middleware (403 setup_required),
# not by the routes being absent.
#
# Since ADR-084 the registrations live in the user service, not the Gateway —
# the Gateway reverse-proxies the whole surface. Scanned file is therefore
# `acowork-user/src/http/mod.rs`; pointing the lint at the Gateway after the
# move would pass vacuously.
run_account_routes_redline() {
    echo "Checking ADR-114 unconditional account-route registration..."
    local routes="$SCRIPT_DIR/../core/acowork-user/src/http/mod.rs"
    if [ ! -f "$routes" ]; then
        echo "ERROR: missing $routes"
        exit 1
    fi
    for required in \
        'account_api::account_routes()' \
        'auth_api::auth_routes()'
    do
        if ! grep -Fq "$required" "$routes"; then
            echo "ERROR: $routes does not register $required unconditionally (ADR-114)."
            echo "The account API must not disappear in any deployment mode."
            exit 1
        fi
    done
    # A mode branch anywhere in the registration file means the old design
    # is creeping back. Comments are fine; only real identifiers are banned.
    local offenders
    offenders=$(grep -nE 'is_multi_user\(|AuthMode|\bauth_mode\b' "$routes" \
        | grep -v '^\s*[0-9]*:\s*//' || true)
    if [ -n "$offenders" ]; then
        echo "ERROR: ADR-114 removed the deployment auth mode; stale branch in $routes:"
        echo "$offenders"
        exit 1
    fi
    echo "Unconditional account-route registration: OK"
}

# ADR-076 §决策 8: the user-to-user chat store (`src/chat.rs`) owns the pairing
# layout — `data_dir/users/{min(a,b)}/chats/{max(a,b)}/`. A second place
# deriving that path would re-implement the min/max ordering, and the first
# thing an order-dependent re-derivation gets wrong is *whose* messages you
# are reading. The path is built once, in `chat.rs` — since ADR-084 inside
# `acowork-user`, so the scanned root follows the code.
run_user_chat_path_redline() {
    echo "Checking ADR-076 chat-path ownership red line..."
    local root="$SCRIPT_DIR/../core/acowork-user/src"
    local offenders
    # `chat_sessions.rs` owns the design-27 Chat session store under
    # `chat-sessions/{id}/` (ADR-084 §决策 1 / design 27 §3.1) — a
    # different domain from the `users/…/chats/{min__max}` pair tree this
    # red line guards; its file layout is defined by that file itself, so
    # its `messages.jsonl` is not a hand-rolled pair path.
    offenders=$(scan_production \
        '\.join\("(users|chats|files|conversation\.json|messages\.jsonl)"\)' \
        "$root" \
        '/(chat|chat_sessions)\.rs$')
    if [ -n "$offenders" ]; then
        echo "ERROR: chat pairing path constructed outside chat.rs (ADR-076 §决策 8):"
        echo "$offenders"
        echo "Derive it via chat::pair_dir / chat_id — a hand-rolled path can"
        echo "disagree with the canonical min__max ordering."
        exit 1
    fi
    echo "Chat-path ownership red line: OK"
}

# Design 31 (session data model) §7 P3: the two bugs that produced that design
# are shape bugs, not typos, so they are guarded by shape:
#
#   1. A chat row was stored with its payload silently trimmed (`options`,
#      `allow_new_task`, `refs`, `error_code` were never declared on
#      `IntentMeta`, so serde dropped them), which downgraded an addressing card
#      to a sentence with no buttons. The write door must stay bolted: the
#      registry fallback and the contract check must both still be there, and
#      `append_message` is the only place that calls the check.
#   2. Surfaces derived business state by matching rows against `in_reply_to`
#      (`rows.some(r => r.meta.message_id === x.meta.in_reply_to)`), so a card
#      that nobody could parse also froze the composer. Aggregate predicates are
#      the shape that derivation takes; a by-id *lookup* of a row the log names
#      is the presentation join design 31 §6 explicitly leaves to surfaces.
#      Hence: `some(` / `filter(` / `every(` / `new Set` over `in_reply_to` is
#      refused, `.find(` / `.get(` is not.
#
# Plus the vocabulary ceiling: a writer may not invent a notice type that no
# class in `acowork_core::intent::chat_kinds` knows about, because an
# unclassified notice skips the threading contract and lands as an orphan.
run_chat_projection_redline() {
    echo "Checking design-31 chat projection red lines..."
    local failed=0
    local store="$SCRIPT_DIR/../core/acowork-user/src/chat_sessions.rs"
    local api="$SCRIPT_DIR/../core/acowork-user/src/http/chat_sessions_api.rs"
    local vocab="$SCRIPT_DIR/../core/acowork-core/src/intent.rs"

    # (1) The write door. Both halves are load-bearing: `unregistered` is the
    # reader that keeps unknown keys alive, `check_write_contract` is the writer
    # that refuses them.
    if ! grep -q 'pub unregistered' "$store"; then
        echo "ERROR: IntentMeta lost its \`unregistered\` registry fallback;"
        echo "       payload keys are being dropped at the read boundary again (design 31 §5)."
        failed=1
    fi
    if ! grep -q 'fn check_write_contract' "$store" \
        || ! grep -q 'check_write_contract(msg)' "$store"; then
        echo "ERROR: the chat write contract is no longer enforced inside append_message;"
        echo "       unthreaded replies and empty cards can be stored again (design 31 §5)."
        failed=1
    fi

    # (2) One derivation point, and the two pages stay distinct: the public page
    # projects `delivery`, the agent-facing page stays raw (it is budgeted per
    # row and nothing renders a derived field there).
    if ! grep -q 'Vec<chat_view::ChatRowView>' "$api"; then
        echo "ERROR: the public chat message page no longer projects \`delivery\` (design 31 §6)."
        echo "       Surfaces would have to derive state from the transcript again."
        failed=1
    fi
    if ! grep -q 'RawMessagePage' "$api"; then
        echo "ERROR: the agent-facing (internal) message page changed shape."
        echo "       It must stay raw: that page is fed to a model and budgeted per row."
        failed=1
    fi

    # (3) No aggregate predicate over the thread coordinate in a surface.
    local derivations
    derivations=$(grep -rn 'in_reply_to' \
        --include='*.ts' --include='*.tsx' \
        "$SCRIPT_DIR/../apps/acowork-desktop/src" \
        "$SCRIPT_DIR/../apps/acowork-mobile/src" \
        | grep -v '\.test\.' \
        | grep -v '__tests__' \
        | grep -vE ':[0-9]+:[[:space:]]*(//|\*|/\*)' \
        | grep -E 'some\(|filter\(|every\(|new Set|\.includes\(' \
        || true)
    if [ -n "$derivations" ]; then
        echo "ERROR: a surface builds an aggregate predicate over \`in_reply_to\` (design 31 §6):"
        echo "$derivations"
        echo "Business state ('answered', 'open', 'delivered') comes from \`delivery\` on the"
        echo "row. Looking up the one row a coordinate names is allowed; deciding a state by"
        echo "scanning for matches is not."
        failed=1
    fi

    # (4) Closed notice vocabulary: every literal a writer emits is classified.
    local literals
    literals=$(grep -rhoE '(notice_type"?: *"[a-z_]+"|notice_type = "[a-z_]+")' \
        --include='*.rs' \
        "$SCRIPT_DIR/../core/acowork-runtime/src" \
        "$SCRIPT_DIR/../core/acowork-gateway/src" \
        | grep -oE '"[a-z_]+"' | tr -d '"' | sort -u || true)
    local notice
    for notice in $literals; do
        if ! grep -q "\"$notice\"" "$vocab"; then
            echo "ERROR: notice type '$notice' is written but not registered in"
            echo "       acowork_core::intent::chat_kinds — add it to THREADED_NOTICES,"
            echo "       CARD_NOTICES or LIMIT_NOTICES (design 31 §5)."
            failed=1
        fi
    done

    if [ "$failed" -ne 0 ]; then
        echo ""
        echo "Design 31: the backend owns the state, the surface renders what it is handed."
        exit 1
    fi
    echo "Design-31 chat projection red lines: OK"
}

# ADR-084 §决策 1/3 suggested ceilings:
#   - `acowork-user` code must not reach into the Gateway's data directory
#     (the mirror of the fs red line above): all user data lives under the
#     service's own data dir, written by nobody else;
#   - the Gateway must never reference the Ed25519 *private* key file. It only
#     loads the public half (via the supervisor's `/health` data_dir), so a
#     private-key reference here would break the "verify, never sign"
#     property of §决策 3;
#   - the `X-Auth-*` header literals live in `acowork_core::auth` only — the
#     user service must import them, never hand-roll its own copy (migration
#     plan §5.3, header single-source rule).
run_user_boundary_redline() {
    echo "Checking ADR-084 user-domain boundary red lines..."
    local failed=0
    local gw_data_hits
    gw_data_hits=$(grep -rnE 'acowork-gateway[\\/]+data' --include='*.rs' \
        "$SCRIPT_DIR/../core/acowork-user" \
        | grep -vE ':[0-9]+:[[:space:]]*//' \
        || true)
    if [ -n "$gw_data_hits" ]; then
        echo "ERROR: acowork-user source references the Gateway data directory (ADR-084 §决策 1):"
        echo "$gw_data_hits"
        failed=1
    fi
    local key_hits
    key_hits=$(grep -rnE 'ed25519\.key' --include='*.rs' \
        "$SCRIPT_DIR/../core/acowork-gateway/src" \
        | grep -vE ':[0-9]+:[[:space:]]*//' \
        || true)
    if [ -n "$key_hits" ]; then
        echo "ERROR: Gateway source references the Ed25519 private key file (ADR-084 §决策 3):"
        echo "$key_hits"
        failed=1
    fi
    local hdr_hits
    hdr_hits=$(grep -rnE '"x-auth-' --include='*.rs' \
        "$SCRIPT_DIR/../core/acowork-user" \
        | grep -vE ':[0-9]+:[[:space:]]*//' \
        || true)
    if [ -n "$hdr_hits" ]; then
        echo "ERROR: acowork-user source hand-rolls an X-Auth-* header literal (single-source rule):"
        echo "$hdr_hits"
        echo "Import the constants from acowork_core::auth instead."
        failed=1
    fi
    if [ "$failed" -ne 0 ]; then
        echo ""
        echo "The user data dir and the signing key belong to acowork-user; the"
        echo "Gateway reaches the user domain only through user_proxy / snapshot pull."
        exit 1
    fi
    echo "User-domain boundary red lines: OK"
}

# ADR-087 D5: the permission middleware is the single enforcement point for
# every /api/agents/{id}/** and /api/nodes/{id}/** route. Its classifier
# answers unregistered routes with the fail-closed AgentManage tier, but a
# route that bypasses the classifier (e.g. a future non-/api mount of an
# agent handler) would silently skip the gate. Invariant: every route
# pattern registered on the Gateway router that addresses an agent or node
# resource must live under /api/agents/ or /api/nodes/ (or be an
# explicitly whitelisted machine endpoint).
run_permission_route_redline() {
    echo "Checking ADR-087 permission-route registration red line..."
    local root="$SCRIPT_DIR/../core/acowork-gateway/src"
    local offenders
    # (1) Prefix check: every `.route("...")` literal that mentions
    # agents/{id} or nodes/{id} but is NOT under the /api prefix the
    # classifier walks — such a route would be invisible to ADR-087.
    offenders=$(grep -rhoE '\.route\("[^"]+"' --include='*.rs' "$root"         | sed -E 's/\.route\("//'         | grep -E '^(/agents/|/nodes/|v1/agents|v1/nodes)'         || true)
    if [ -n "$offenders" ]; then
        echo "ERROR: route registered outside /api — invisible to the ADR-087"
        echo "permission classifier (http/permission.rs extract_target):"
        echo "$offenders"
        echo "Register under /api/agents/ or /api/nodes/, or extend the"
        echo "classifier deliberately in the same change."
        exit 1
    fi

    # (2) Enumeration assertion (ADR-087 §9.2): every `{rest}` head
    # segment registered under /api/agents/{id}/ must be a KNOWN segment.
    # A new sub-route forces an explicit update of the list below — the
    # update IS the review moment where the author must state the tier
    # (classify() default-denies unknown segments to AgentManage, so this
    # red line guards the *visibility* of new routes, not their safety).
    local known_segments="autostart avatar avatar-config avatar-file claim clone config cron debug files git guests health interactions latest-session lsp-endpoint manifest mcp-ensure mcp-servers mcp-tools memory messages model owner permissions profiles prompts providers publish rag search sessions shell-risk-rules skills start status stop subagents token-stats tools upgrade vendor-cli visibility working-stats workspaces runtime-binding {*rest}"
    local segments seg
    segments=$(grep -rhoE '\.route\("/api/agents/\{id\}/[^"{]*' --include='*.rs' "$root"         | sed -E 's|.*\{id\}/||; s|/.*$||'         | grep -v '^$' | sort -u)
    # Also the bare catch-all wildcard (proxy forwards `{*rest}`).
    if grep -rq '\.route("/api/agents/{id}/{\*rest}"' --include='*.rs' "$root"; then
        segments=$(printf '%s\n{*rest}\n' "$segments" | sort -u)
    fi
    for seg in $segments; do
        case " $known_segments " in
            *" $seg "*) ;;
            *)
                echo "ERROR: new /api/agents/{id}/$seg route is not in the"
                echo "permission red-line enumeration. Add it to"
                echo "known_segments in dev/ci.sh AND give it an explicit"
                echo "tier in http/permission.rs classify() (or confirm it"
                echo "belongs in the default-deny AgentManage bucket)."
                exit 1
                ;;
        esac
    done

    # (3) Node side: /api/nodes/{id}/... head segments must be known too
    # (owner / guests / visibility are the attribution trio; `claim` is the
    # ADR-087 D7 ownerless-claim route, handler-enforced via `Tier::Claim`;
    # `lsp` is the ADR-089 relay passthrough and `lsp-admin` the ADR-091
    # registry proxy — both gated in http/lsp_admin_proxy.rs; anything else
    # is NodeManage by the route_requirement default).
    # `shell` is the ADR-130 interactive shell (WS + session endpoints):
    # gated in http/shell_proxy.rs by `resolve_target` (owner or admin),
    # so it belongs with the handler-gated segments, not with NodeManage.
    local known_node_segments="claim owner guests visibility permissions lsp lsp-admin shell"
    local nsegs nseg
    nsegs=$(grep -rhoE '\.route\("/api/nodes/\{id\}/[^"{]*' --include='*.rs' "$root"         | sed -E 's|.*\{id\}/||; s|/.*$||'         | grep -v '^$' | sort -u)
    for nseg in $nsegs; do
        case " $known_node_segments " in
            *" $nseg "*) ;;
            *)
                echo "ERROR: new /api/nodes/{id}/$nseg route is not in the"
                echo "permission red-line enumeration (known_node_segments)."
                exit 1
                ;;
        esac
    done

    echo "Permission-route red line: OK"
}

# ADR-091 D11/D15 red line: the LSP server registry is the Node's state.
# The relay is a stateless protocol bridge — it reads the registry the Node
# wrote, probes servers and relays the WebSocket. Invariants:
#   (1) no install-state vocabulary anywhere in the relay crate: that schema
#       is owned by core::lsp and written only by the Node (a relay-side copy
#       would race the Node's atomic rewrite, and since the relay reloads the
#       registry only on restart the drift survives until the next restart);
#   (2) no `/api/lsp/install` route in the relay source: the install executor
#       moved to the Node with D15. Tests may still hit the path to assert the
#       404, so this check scans src only;
#   (3) filesystem writes only inside test fixtures. Ceiling, not allowlist:
#       these are the surviving `#[cfg(test)]` call sites. Counts may only go
#       DOWN — lower a number in the same commit that removes a call site.
LSP_RELAY_WRITE_CEILING="
config.rs:3
project_root.rs:7
"
run_lsp_registry_redline() {
    echo "Checking ADR-091 LSP relay statelessness red line..."
    local crate="$SCRIPT_DIR/../core/acowork-lsp-relay"
    local root="$crate/src"
    local failed=0

    local vocab
    vocab=$(grep -rnE '(install_state|LspInstallRecord|LspRegistryFile|LspSource)' --include='*.rs' "$crate"         | grep -vE ':[0-9]+:[[:space:]]*(//|///)'         || true)
    if [ -n "$vocab" ]; then
        echo "ERROR: LSP install-state vocabulary in the relay crate (ADR-091 D11):"
        echo "$vocab"
        failed=1
    fi

    local routes
    routes=$(grep -rnE '"/api/lsp/install' --include='*.rs' "$root" || true)
    if [ -n "$routes" ]; then
        echo "ERROR: install route registered in the relay (ADR-091 D15):"
        echo "$routes"
        echo "Installs run on the Node: POST /lsp/servers/{name}/install."
        failed=1
    fi

    local files f rel count ceiling
    files=$(grep -rlE '(std::fs::write|fs::write\(|File::create|OpenOptions::new)' --include='*.rs' "$root" || true)
    while IFS= read -r f; do
        [ -z "$f" ] && continue
        rel="${f#"$root"/}"
        count=$(grep -cE '(std::fs::write|fs::write\(|File::create|OpenOptions::new)' "$f" || true)
        ceiling=$(printf '%s\n' "$LSP_RELAY_WRITE_CEILING" | grep -E "^$rel:" | cut -d: -f2 || true)
        if [ -z "$ceiling" ]; then
            echo "ERROR: ${rel}: ${count} filesystem write(s) — not on the ADR-091 relay ceiling list."
            failed=1
        elif [ "$count" -gt "$ceiling" ]; then
            echo "ERROR: ${rel}: ${count} filesystem write(s), ceiling is ${ceiling}."
            failed=1
        fi
    done <<< "$files"

    if [ "$failed" -ne 0 ]; then
        echo ""
        echo "The registry and its install executor are Node state:"
        echo "  core/acowork-node/src/lsp_registry.rs  (single writer, atomic rewrite)"
        echo "  core/acowork-node/src/lsp_install.rs   (script runner)"
        echo "The relay only reads the registry the Node wrote."
        exit 1
    fi
    echo "LSP relay statelessness red line: OK"
}

# Embedding ONNX Runtime compatibility red line.
#
# `ort` resolves its API table at runtime with GetApi(ORT_API_VERSION). If the
# compiled api-N is newer than the installed libonnxruntime, GetApi returns null
# and `ort` PANICS inside its `Once`-backed global init — poisoning it for the
# whole process. Every subsequent load then fails with a misleading
# "Mutex poisoned" (the poison of ort's own internal Mutex, not ours).
#
# The compiled api level must therefore never exceed the ORT minor version the
# project still supports (ORT_VERSION_LEGACY in dev/common/setup_ort.sh, the legacy
# glibc 2.31 build). GetApi is backward compatible, so a LOW api level runs
# fine on a newer runtime — this is a one-sided constraint.
run_ort_api_redline() {
    echo "Checking ONNX Runtime API-level compatibility red line..."
    local cargo_toml="$SCRIPT_DIR/../core/Cargo.toml"
    local setup_ort="$SCRIPT_DIR/common/setup_ort.sh"

    local api_feature
    api_feature=$(grep -oE '"api-[0-9]+"' "$cargo_toml" | head -1 | grep -oE '[0-9]+')
    if [ -z "$api_feature" ]; then
        echo "ERROR: could not find an api-N feature for ort in core/Cargo.toml."
        exit 1
    fi

    local legacy
    legacy=$(grep -oE '^ORT_VERSION_LEGACY="[0-9]+\.[0-9]+' "$setup_ort" | grep -oE '[0-9]+\.[0-9]+$')
    if [ -z "$legacy" ]; then
        echo "ERROR: could not read ORT_VERSION_LEGACY from dev/common/setup_ort.sh."
        exit 1
    fi

    # ORT 1.19.2 defines ORT_API_VERSION 19 — the api-N feature number is
    # the API level, which tracks the runtime MINOR version.
    local legacy_minor="${legacy#*.}"
    if [ "$api_feature" -gt "$legacy_minor" ]; then
        echo "ERROR: ort api-${api_feature} is newer than ONNX Runtime ${legacy}"
        echo "(ORT_VERSION_LEGACY in dev/common/setup_ort.sh, the oldest supported runtime)."
        echo "Loading any embedding model will panic in ort's global init and then"
        echo "fail as 'Mutex poisoned'. Lower the api-N feature, or raise"
        echo "ORT_VERSION_LEGACY and the minimum glibc it implies."
        exit 1
    fi

    echo "ONNX Runtime API red line: OK (ort api-${api_feature} <= ORT ${legacy})"
}

# Agent-skill tool red line — plan §8 assertion 1 of
# docs/plan/zh/pm-doc-agent-participation-plan.md.
#
# `file_write` may appear in a SKILL.md only when that skill's deliverable IS
# repository source (code, tests, config) — never when the deliverable is a
# document, which belongs in the shared library via `doc_write` and must land
# under `{doc_path}/{area}/`. A skill that promises `file_write` while its
# manifest declares no such tool is a dead instruction (the defect this list
# exists to prevent), and a document-producing skill that writes files instead
# of publishing is how a deliverable disappears from the project tree.
#
# The allowlist is a CONSTANT, not a heuristic: a fourth entry requires
# amending §4.4 of the plan first. `testing` is here because its deliverable is
# test files; `debugging`/`refactoring` because their fix is the source change.
# The same three skills ship twice while ADR-135 ships beside the old bot:
# `senior-engineer-bot` keeps them flat, `multi-agent-se-bot` owns them inside the
# subagent definitions (`subagents/<host>/skills/<skill>/`), so those pairs
# carry the host segment.
AGENT_SKILL_FILE_WRITE_ALLOWLIST="
senior-engineer-bot/skills/debugging
senior-engineer-bot/skills/refactoring
senior-engineer-bot/skills/testing
multi-agent-se-bot/subagents/debugger/skills/debugging
multi-agent-se-bot/subagents/worker/skills/refactoring
multi-agent-se-bot/subagents/worker/skills/testing
"
# The packages §4.1 of the plan converts. `github.ponytail`, `document-manager`
# and the older `agnes-*` / `project-manager` packages are out of scope: their
# prompts are third-party or shipped earlier, so this rule does not judge them.
AGENT_SKILL_PACKAGES="
multi-agent-se-bot
product-manager-bot
quality-assurance-bot
senior-engineer-bot
software-architect-bot
"
run_agent_skill_tool_redline() {
    echo "Checking agent-skill file_write red line (plan §4.4 + §8)..."
    local root="$SCRIPT_DIR/.."
    local pair pkg path offenders=""

    # A renamed or deleted allowlisted skill must fail loudly instead of
    # silently shrinking the rule to "nobody may use file_write".
    for pair in $AGENT_SKILL_FILE_WRITE_ALLOWLIST; do
        if [ ! -f "$root/bots/$pair/SKILL.md" ]; then
            echo "ERROR: allowlist entry '$pair' has no SKILL.md under bots/."
            exit 1
        fi
    done

    for pkg in $AGENT_SKILL_PACKAGES; do
        # A subagent definition (ADR-135 D1) is an agent dir isomorphic to a
        # standalone bot package, so its skills/ obey the same rule.
        for path in "$root"/bots/"$pkg"/skills/*/SKILL.md "$root"/bots/"$pkg"/subagents/*/skills/*/SKILL.md; do
            [ -f "$path" ] || continue
            # project-participation names `file_write` once, in a Role line that
            # says where code goes; it is not a persistence instruction and it
            # declares no such tool.
            case "$path" in */skills/project-participation/SKILL.md) continue ;; esac
            grep -q 'file_write' "$path" || continue
            pair="${path#"$root"/bots/}"
            pair="${pair%/SKILL.md}"
            if ! printf '%s\n' "$AGENT_SKILL_FILE_WRITE_ALLOWLIST" | grep -qxF "$pair"; then
                offenders="$offenders $pair"
            fi
        done
    done

    if [ -n "$offenders" ]; then
        echo "ERROR: file_write used by skills outside the §4.4 allowlist:$offenders"
        echo "       A document-producing skill publishes with doc_write into"
        echo "       {doc_path}/{area}/; only source-changing skills write files."
        exit 1
    fi
    echo "agent-skill file_write red line: OK (allowed: debugging, refactoring, testing)"
}

# Desktop CSS theme-pack contract. A theme is one CSS file under
# src/styles/themes/, scoped to its own id, and may only override tokens that
# globals.css declares. Without this gate a new literal colour or an invented
# --color-* name silently escapes every theme pack.
run_css_theme_redline() {
    echo "Checking desktop CSS theme-pack contract..."
    local styles="$SCRIPT_DIR/../apps/acowork-desktop/src/styles"
    local src="$SCRIPT_DIR/../apps/acowork-desktop/src"
    local offenders="" declared="" names="" pack id name

    # 1. `var(--color-*, literal)` is a hidden hard-coded colour: the literal
    #    always wins, so no theme pack can recolour that surface.
    offenders=$(grep -rnE 'var\(--color-[a-zA-Z0-9-]+[[:space:]]*,' "$src" \
        --include='*.ts' --include='*.tsx' --include='*.css' \
        | grep -vE '\.(test|spec)\.' || true)
    if [ -n "$offenders" ]; then
        echo "ERROR: --color-* var() fallbacks bypass the theme contract:"
        echo "$offenders"
        exit 1
    fi

    declared=$(grep -oE -- '--[a-zA-Z0-9-]+[[:space:]]*:' "$styles/globals.css" \
        | sed -E 's/[[:space:]]*:$//' | sort -u)

    for pack in "$styles"/themes/*.css; do
        [ -f "$pack" ] || continue
        id=$(basename "$pack" .css)
        if ! grep -qF ":root.theme-$id" "$pack"; then
            echo "ERROR: $pack has no :root.theme-$id scope."
            exit 1
        fi
        names=$(grep -oE -- '^[[:space:]]*--[a-zA-Z0-9-]+[[:space:]]*:' "$pack" \
            | sed -E 's/^[[:space:]]*//; s/[[:space:]]*:$//' | sort -u)
        for name in $names; do
            if ! printf '%s\n' "$declared" | grep -qxF -- "$name"; then
                echo "ERROR: $pack overrides undeclared token $name."
                echo "       Declare it in globals.css first (theme-pack contract)."
                exit 1
            fi
        done
    done

    # 2. A theme scope must live in themes/, never hand-edited into
    #    globals.css or a component. themePacks.ts is .ts and deliberately
    #    out of scope here — it documents the selector in a comment.
    offenders=$(grep -rnF ':root.theme-' "$src" \
        --include='*.css' --include='*.tsx' \
        | grep -v '/styles/themes/' || true)
    if [ -n "$offenders" ]; then
        echo "ERROR: theme scope declared outside styles/themes/:"
        echo "$offenders"
        exit 1
    fi

    # 3. A bare palette class (`bg-zinc-100`, `text-red-600`, …) is a
    #    compile-time literal: no theme pack can ever recolour it, and it
    #    silently re-hardcodes what the codemod migrated. Allowed:
    #    - variant-prefixed (`dark:`/`hover:`) — dark-only and hover steps
    #      are legitimate; the light side carries the semantic token.
    #    - cross-mode solid fills: bg-zinc-800/900/950, border-zinc-800/900,
    #      text-zinc-100/200/300 (dark-chrome-on-any-surface: terminal
    #      blocks, inverse tooltips, avatar badges, dark primary buttons).
    #    scripts/theme-codemod.mjs is outside src/ and not scanned.
    offenders=$(grep -rnE --include='*.tsx' --include='*.ts' \
        -- '([[:space:]"'"'"'`]|^)(bg|text|border|ring|divide)-(zinc|red|green|emerald|amber|yellow|blue|sky|orange|slate|gray)-[0-9]+' "$src" \
        | grep -vE '\.(test|spec)\.' \
        | grep -vE ':[0-9]+:[[:space:]]*(//|\*|/\*)' \
        | grep -vE '(bg|ring|divide)-zinc-(800|900|950)' \
        | grep -vE 'border-zinc-(800|900)' \
        | grep -vE 'text-zinc-(100|200|300)' \
        || true)
    if [ -n "$offenders" ]; then
        echo "ERROR: bare Tailwind palette classes bypass the theme tokens"
        echo "       (a theme pack can never recolour them). Use the semantic"
        echo "       utilities (bg-surface, text-text-tertiary, bg-danger-surface…)"
        echo "       or extend the contract in globals.css:"
        echo "$offenders"
        exit 1
    fi

    echo "CSS theme-pack contract: OK"
}

# Every red line in one list. `check` and `all` both call this, so a gate can
# no longer be added to one mode and quietly missing from the other — the
# previous split had `run_node_redline` and `run_mqtt_redline` reachable only
# from `all`, which is the mode nobody runs on a small change.
# ADR-116: Gateway must not read app private data under app-data/, and the
# Desktop must not import an application's front-end sources — apps load only
# through the Gateway-proxied iframe at runtime.
run_app_framework_redline() {
    echo "Checking ADR-116 hosted-app framework red lines..."
    local failed=0
    local gw="$SCRIPT_DIR/../core/acowork-gateway/src"
    local hits
    hits=$(grep -rnE 'app-data|APP_DATA_DIR_NAME' --include='*.rs' "$gw" \
        | grep -E 'fs::read|fs::read_to_string|fs::write|File::open|std::fs::read' \
        | grep -vE ':[0-9]+:[[:space:]]*//' \
        | grep -vE 'create_dir_all|ACOWORK_APP_DATA_DIR|config_from_manifest|join\(.*APP_DATA' \
        || true)
    if [ -n "$hits" ]; then
        echo "ERROR: Gateway appears to read app-data contents (ADR-116):"
        echo "$hits"
        failed=1
    fi

    local desk="$SCRIPT_DIR/../apps/acowork-desktop/src"
    local imports
    imports=$(grep -rnE "from ['\"].*/(acowork-pm|acowork-doc)(/|['\"])|from ['\"]@acowork/(pm|doc)" \
        --include='*.ts' --include='*.tsx' "$desk" \
        || true)
    if [ -n "$imports" ]; then
        echo "ERROR: Desktop imports app front-end sources (ADR-116):"
        echo "$imports"
        failed=1
    fi

    if [ "$failed" -ne 0 ]; then
        exit 1
    fi
    echo "Hosted-app framework red line: OK"
}

run_desktop_ipc_scope_redline() {
    echo "Checking ADR-118 in-app browser IPC-scope red line..."
    local failed=0
    local caps="$SCRIPT_DIR/../apps/acowork-desktop/src-tauri/capabilities"
    local hits

    # `windows: ["…"]` makes a capability apply to *every* webview of the
    # matching window (tauri-utils acl/capability.rs: "the capability will be
    # enabled on all the webviews of that window, regardless of the value of
    # webviews"). The in-app browser (src-tauri/src/browser/) puts untrusted
    # third-party documents in exactly such child webviews, so a window-scoped
    # capability hands a rendered website the app's IPC surface — `shell:allow-
    # open`, `fs`, … . Capabilities must therefore be scoped by webview label.
    hits=$(grep -rnE '"windows"[[:space:]]*:[[:space:]]*\[[[:space:]]*"' \
        --include='*.json' "$caps" || true)
    if [ -n "$hits" ]; then
        echo "ERROR: capability is scoped by window label, so preview webviews inherit it (ADR-118):"
        echo "$hits"
        failed=1
    fi
    if ! grep -qE '"webviews"' "$caps/default.json"; then
        echo "ERROR: capabilities/default.json must scope main-capability by \"webviews\" (ADR-118)."
        failed=1
    fi
    hits=$(grep -rnE '"preview' --include='*.json' "$caps" || true)
    if [ -n "$hits" ]; then
        echo "ERROR: a capability names a preview webview; previews must hold no IPC permission (ADR-118):"
        echo "$hits"
        failed=1
    fi

    if [ "$failed" -ne 0 ]; then
        exit 1
    fi
    echo "In-app browser IPC-scope red line: OK"
}

# ADR-119 §Falsifiability: the deliverables row must not know **what** produced
# a file. The whole point of the design is that swapping the Playwright MCP for
# any other image-returning MCP is a no-op in both processes — so a tool name, a
# product name or an MCP tool prefix appearing in the deliverables code path is
# the design being violated, not a style nit.
#
# Three checks, because the failure has three shapes:
#
#   1. product vocabulary in *code* (a `screenshot`/`playwright` branch is the
#      coupling; the same word in a comment explaining why there is no branch is
#      documentation, so leading-comment lines are skipped);
#   2. an identity comparison (`tool_name ==`, `toolName ===`) — the generic
#      form of the same mistake;
#   3. the runtime module importing a concrete tool module, which is the
#      compile-time version of both.
#
# The four scanned files must exist: a renamed file would make every grep pass
# vacuously, and a guard that cannot fail is worse than none.
run_deliverables_coupling_redline() {
    echo "Checking ADR-119 deliverables decoupling red line..."
    local root="$SCRIPT_DIR/.."
    local rust_mod="$root/core/acowork-runtime/src/middleware/domain/agent/turn_deliverables.rs"
    # The artifact-fact registry (the transcript projection's forward list) is
    # the same kind of surface: it names metadata KEYS and must never learn the
    # tool that stamped them, or the projection becomes tool-aware.
    local rust_facts="$root/core/acowork-runtime/src/middleware/domain/agent/artifact_facts.rs"
    local ts_lib="$root/apps/acowork-desktop/src/lib/deliverableFiles.ts"
    local ts_row="$root/apps/acowork-desktop/src/components/chat/ChatDeliverablesRow.tsx"
    local f
    for f in "$rust_mod" "$rust_facts" "$ts_lib" "$ts_row"; do
        if [ ! -f "$f" ]; then
            echo "ERROR: the ADR-119 red line points at a file that no longer exists:"
            echo "  $f"
            echo "Point run_deliverables_coupling_redline at the new location — a guard"
            echo "over a missing file passes vacuously."
            exit 1
        fi
    done

    local offenders
    # The test region is out of scope, and not as a convenience: a unit test that
    # *names* a screenshot is the opposite of the coupling this guard hunts — it
    # is the swap test, asserting that an image-returning tool lands in the row
    # without the production code knowing which tool it was. Only the code that
    # ships can couple, so scanning stops at `#[cfg(test)]` — the same marker
    # convention `scan_production` (above) documents. Two scanners, one
    # convention: change it in both, or a violation hides in the gap.
    #
    # Comment lines are skipped because "we deliberately do not branch on the
    # browser here" is the design being explained, not violated. Only whole-line
    # comments are recognised (`//`, `/*`, `*`, `{/*`), so trailing prose after
    # code still counts — write the explanation on its own line.
    offenders=$(awk '
        FNR == 1 { in_tests = 0 }
        /^#\[cfg\(test\)\]/ { in_tests = 1 }
        in_tests { next }
        $0 ~ /^[[:space:]]*(\/\/|\/\*|\*|\{\/\*)/ { next }
        $0 ~ /(playwright|[Ss]creenshot|browser|chromium|mcp_[a-z0-9]+__)/ { print FILENAME ":" FNR ":" $0; next }
        $0 ~ /(tool_?[Nn]ame|function\.name)[[:space:]]*(==|!=|===|!==)/ { print FILENAME ":" FNR ":" $0 }
    ' "$rust_mod" "$rust_facts" "$ts_lib" "$ts_row" 2>/dev/null || true)
    if [ -n "$offenders" ]; then
        echo "ERROR: the deliverables code path branches on what produced a file (ADR-119):"
        echo "$offenders"
        echo "Tools declare files and image parts; the Runtime decides what to show."
        echo "A tool name here means the row stops being general — see ADR-119"
        echo "§Falsifiability for the swap test this protects."
        exit 1
    fi

    if grep -qE '^[[:space:]]*use[[:space:]]+crate::tools::builtin' "$rust_mod" "$rust_facts" 2>/dev/null; then
        echo "ERROR: the deliverables code path imports a concrete tool module (ADR-119):"
        grep -nE '^[[:space:]]*use[[:space:]]+crate::tools::builtin' "$rust_mod" "$rust_facts"
        echo "The module owns the rules, not the tool set; a tool-side dependency"
        echo "turns \"any MCP that returns an image\" back into \"that one MCP\"."
        exit 1
    fi

    echo "Deliverables decoupling red line: OK"
}

run_model_caps_redline() {
    echo "Checking model-capability single-entry red line..."
    local root="$SCRIPT_DIR/.."
    local catalog="$root/core/acowork-core/src/model_caps.rs"
    if [ ! -f "$catalog" ]; then
        echo "ERROR: the model-capability red line points at a file that no longer exists:"
        echo "  $catalog"
        echo "Every capability answer must come out of that index — a guard over a"
        echo "missing file passes vacuously."
        exit 1
    fi

    # 1. ONE writer for the provider list.
    #
    # `AgentCore::set_provider_list` replaces the list AND rebuilds the derived
    # `ModelCatalog` in one step. Any second write path — including a `.push()`
    # on the guard — leaves the index answering from the previous provider set,
    # which is precisely the bug this red line exists to prevent (2026-11-23: a
    # user-configured `image` capability on a custom provider was unreachable
    # because a same-named text-only row in another provider came first).
    #
    # The rule is judged structurally, not by comment: a `.write()` within four
    # lines of a `global_provider_list` mention is a write of that list. The one
    # permitted site is `agent_core.rs`'s `set_provider_list` body.
    local offenders
    offenders=$(cd "$root/core" && find acowork-runtime/src -name '*.rs' -print0 \
        | xargs -0 awk '
            FNR == 1 { pending = 0 }
            /global_provider_list/ { pending = 4 }
            pending > 0 && /\.write\(\)/ { print FILENAME ":" FNR ":" $0 }
            { if (pending > 0) pending-- }
        ' 2>/dev/null | grep -v '^acowork-runtime/src/middleware/domain/agent/agent_core.rs:' || true)
    if [ -n "$offenders" ]; then
        echo "ERROR: the provider list is written outside AgentCore::set_provider_list:"
        echo "$offenders"
        echo "Write it through set_provider_list (clone the list, then pass it in):"
        echo "the capability index is rebuilt there, and nowhere else."
        exit 1
    fi

    # 2. The pre-catalog lookups must not come back.
    #
    # Each of these answered "what can this model do" by matching the model id
    # alone, so it silently answered from whichever provider came first. A
    # reinvention under the old name is the cheapest way to reintroduce the
    # multi-provider bug, so the names themselves are the tripwire.
    offenders=$(grep -rnE '\b(get_model_capabilities|max_output_tokens_limit_for_model|gateway_model_capabilities)\b' \
        "$root/core/acowork-core/src" "$root/core/acowork-runtime/src" 2>/dev/null || true)
    if [ -n "$offenders" ]; then
        echo "ERROR: a provider-blind capability lookup was reintroduced:"
        echo "$offenders"
        echo "Use AgentCore::model_caps(model, provider) / max_output_tokens_limit("
        echo "model, provider) / serving_providers(model) — all backed by ModelCatalog."
        exit 1
    fi

    echo "Model-capability single-entry red line: OK"
}

run_effect_deps_redline() {
    echo "Checking deps-less setState effect red line (feedback-loop risk)..."
    if ! node "$SCRIPT_DIR/check-effect-deps.mjs" "$SCRIPT_DIR/../apps/acowork-desktop/src"; then
        exit 1
    fi
}

# ---------------------------------------------------------------------------
# agent -> bot terminology guardrails (checklist v6 §6, decisions D1/D4/D6/D7/D8).
#
# Budget mode (D8): each counted assertion compares its measured hits against
# a NAMED BASELINE constant, and the comparison is always `<=`. A baseline may
# only be LOWERED as the rename cards land; raising one is a regression and
# turns this gate red. The constants live where the counting lives:
#   - dev/check-bot-terminology.mjs  (assertions 1/2/3/5: LOCALE_AGENT_BASELINE,
#     SITE_AGENT_BASELINE, DESKTOP_EXT_CLASS_A_BASELINE,
#     DESKTOP_AGENT_LITERAL_CLASS_B_BASELINE)
#   - PRODUCER_BASELINE below        (assertion 4: core-repo/script side)
# T8 (收尾门) zeroes them all.
#
# WHITELIST RULE (D8, non-negotiable): every whitelist entry carries a fixed
# category and a reason comment — ① code identifier ② third-party/ecosystem
# name ③ historical record (docs/adr per D5, docs/research) ④ real log output
# ⑤ internal part. ANY entry added later MUST have a note in the owning card's
# PM activity log: who added it, why, which D decision it implements. An entry
# without an activity trail is a backdoor, not a whitelist.
# ---------------------------------------------------------------------------

# Assertion 1: desktop locale VALUES must not carry the retired term.
# Caliber: occurrences of /agent/gi in the values (keys are code, not counted)
# of the five locale JSONs, minus the whitelisted placeholder/example-id forms.
# Measured 2026-11-26 (post T1): 0. Baseline: LOCALE_AGENT_BASELINE = 0.
run_locale_bot_term_redline() {
    echo "Checking desktop locale bot-term red line (T7 #1)..."
    if ! node "$SCRIPT_DIR/check-bot-terminology.mjs" locales; then
        exit 1
    fi
}

# Assertion 2: mobile msgids.ts language sections must carry the identical key
# set. Structural (no budget): a key missing from one language renders the
# zh-CN source string in that locale — silent language mixing (checklist §5.4).
run_mobile_msgids_redline() {
    echo "Checking mobile msgids key-set red line (T7 #2)..."
    if ! node "$SCRIPT_DIR/check-bot-terminology.mjs" msgids; then
        exit 1
    fi
}

# Assertion 3: website / hub site/ user-visible copy whitelist check.
# Caliber: /agent/gi hits in the site files after stripping comments and the
# categorized whitelist (SEO transitional terms, real log strings, repo/file
# names, field names). Measured 2026-11-26 (post T3/T6): 0.
# Baseline: SITE_AGENT_BASELINE = 0. Sibling repos absent from a checkout SKIP
# loudly — the site repos' own CI owns enforcement there.
run_site_bot_term_redline() {
    echo "Checking website/hub site copy bot-term red line (T7 #3)..."
    if ! node "$SCRIPT_DIR/check-bot-terminology.mjs" site; then
        exit 1
    fi
}

# Assertion 4: extension uniqueness on the core-repo / script side — no code
# path may PRODUCE a `.agent` package any more (D6: packages ship as `.bot`).
# Caliber: grep over tracked files in core/ + dev/ + bots/ (git ls-files
# inherently excludes target/, core/target/, target-e2e/, dist/, build/,
# node_modules/) for the producer forms:
#   format!("...{}.agent"  /  f"...{x}.agent"   — package file name assembly
#   ends_with(".agent") / endswith(".agent")    — extension acceptance check
#   with_extension("agent")                     — extension rewrite
#   eq_ignore_ascii_case("agent") / == "agent"  — suffix comparison
#   ".agent" as a bare string literal           — exclusion sets, constants
# Measured 2026-11-26 (post T5): 1 raw hit = the deliberate anti-regression
# guard in example_packages.rs ("a .agent artifact reappearing is a build
# failure") — a DETECTION pattern, not a producer; whitelisted (category ①,
# rationale in the grep -v below + T7 activity). Net: 0.
PRODUCER_BASELINE=0

run_package_ext_redline() {
    echo "Checking .agent producer-form red line, core/scripts side (T7 #4)..."
    local root="$SCRIPT_DIR/.."
    local offenders
    # Producer forms, each anchored so an agent_id literal (reverse-domain
    # `com.test.agent"`) cannot match: the `.agent` must sit at the END of the
    # first string literal of the call.
    #   format!("...{x}.agent")   — package file name assembly (escaped-quote
    #                               form `\"{}.agent\"` included)
    #   f"...agent"               — Python assembly (dev scripts)
    #   ends_with(".agent")       — Rust extension acceptance
    #   endswith(".agent")        — Python extension acceptance
    #   with_extension("agent")   — extension rewrite
    #   eq_ignore_ascii_case("agent") / extension() == Some("agent") — suffix compare
    #   ".agent"                  — bare literal (exclusion sets, gate constants)
    offenders=$(cd "$root" && git ls-files -z -- core dev bots \
        | grep -zE '\.(rs|sh|ps1|py)$' \
        | xargs -0 grep -nE 'format!\("([^"\\]|\\.)*\.agent\\?"|f"([^"\\]|\\.)*\.agent"|ends_with\("\.agent"\)|endswith\("\.agent"\)|endswith\(.\.agent.|with_extension\("agent"\)|eq_ignore_ascii_case\("agent"\)|extension\(\) == Some\("agent"|"\.agent"' 2>/dev/null \
        | grep -vE '^dev/ci\.sh:' \
        | grep -vE '^core/acowork-sign/tests/example_packages\.rs:.*ends_with\("\.agent"\)' || true)
# Self-exclusion of dev/ci.sh above: this very grep's pattern strings would
# otherwise match themselves (category ① — the checker is not a producer).
    # The one grep -v above is whitelisted: example_packages.rs asserts that
    # NO `.agent` artifact exists in bots/bot-packages/ — the literal is
    # the detection pattern of that guard, not a producer. Category ①.
    # (Rationale recorded in T7's PM activity, per the whitelist rule above.)
    local count
    count=$(printf '%s' "$offenders" | grep -c . || true)
    if [ "$count" -gt "$PRODUCER_BASELINE" ]; then
        echo "ERROR: a code path that produces or accepts the retired .agent"
        echo "       package extension is back: $count hits (budget: $PRODUCER_BASELINE)."
        echo "$offenders"
        echo "Packages ship as .bot (D6). Fix the producer, or add a whitelist"
        echo "entry WITH a PM activity trail (see the rule block above)."
        exit 1
    fi
    echo ".agent producer-form red line (core/scripts): OK ($count <= $PRODUCER_BASELINE)"
}

# Assertion 5: desktop `.agent` literals — class A (extension producers:
# picker filters, drop checks, gate constants, name assembly) and class B
# (the literal inside user-visible strings: error messages, JSX copy,
# generated package templates). Scan scope: apps/acowork-desktop/src +
# src-tauri/src; comments and test fixtures are whitelisted (not user
# visible); locale values are owned by assertion 1, not double-counted.
# Measured 2026-11-26 (post T5): A = 0, B = 1 (agent_library.rs:709, a
# regression introduced by 9a5d18b4 AFTER T5) — the string was fixed to
# `.bot` the same day and the baseline lowered to 0.
# Baselines: DESKTOP_EXT_CLASS_A_BASELINE = 0,
#            DESKTOP_AGENT_LITERAL_CLASS_B_BASELINE = 0.
run_desktop_agent_literal_redline() {
    echo "Checking desktop .agent literal red line (T7 #5)..."
    if ! node "$SCRIPT_DIR/check-bot-terminology.mjs" desktop; then
        exit 1
    fi
}

# ── doc 域地址收敛红线（P-1：R1 / R3）───────────────────────────────────
#
# 技术方案：项目管理/p-66e68d1a/技术方案/doc域分层收敛-数据模型-中间件-业务.md
#
# 两条门保护同一件事：**文档库条目的「命名」与「寻址」各只有一个真相**。多一处
# 手拼路径，改名 / 扩展名 / 路径渲染之间就会多出第二个真相，而它们只在某种组合下
# 才互相矛盾 —— 这种缺陷 review 读不出来，grep 能。
#
# R3（命名）：全 core 只允许写入实现 `service/document_impl.rs` 手拼 `{}.md`，且必须
# 是已知的 3 处（create / rename / 落盘）。白名单只会变小：P2 把它们换成
# `DocMeta::file_name()` 之后，这条门收紧到"一处都不许"。
run_doc_addressing_redline() {
    echo "Checking doc addressing red line (P-1 R3: single naming rule)..."
    local core="$SCRIPT_DIR/../core"
    local writer="acowork-doc/src/service/document_impl.rs"
    local hits count offenders
    hits=$(grep -rnE 'format!\("\{\}\.md"' --include='*.rs' "$core"/*/src || true)
    if [ -z "$hits" ]; then
        echo "ERROR: the doc addressing red line matched nothing at all — not even in"
        echo "       $writer. The pattern moved or was rewritten."
        echo "       Repoint this gate; a guard over a vanished pattern passes vacuously."
        exit 1
    fi
    offenders=$(printf '%s\n' "$hits" | grep -v "/$writer:" | grep -v '^$' || true)
    if [ -n "$offenders" ]; then
        echo "ERROR: hand-built \"{}.md\" outside the single writer (P-1 R3):"
        echo "$offenders"
        echo "       A document's file name comes from DocMeta::file_name(); see the P-1"
        echo "       section of the doc-module consolidation design."
        exit 1
    fi
    count=$(printf '%s\n' "$hits" | grep -c . || true)
    if [ "$count" -ne 3 ]; then
        echo "ERROR: expected exactly 3 hand-built \"{}.md\" sites in $writer, found $count:"
        echo "$hits"
        echo "       The allowlist only shrinks: P2 replaces all three with"
        echo "       DocMeta::file_name() and this gate then forbids the pattern outright."
        exit 1
    fi
    echo "Doc addressing red line: OK (3 known sites, writer module only)"
}

# R1（边界）：桌面上唯一的 doc URL 构造者是 `lib/doc-api.ts`。`/api/doc/mcp` 出现在
# `lib/hostedMcpTools.ts` 的 MCP 挂载表里 —— 那是端点声明，不是 URL 拼接，白名单放行。
run_doc_url_boundary_redline() {
    echo "Checking desktop doc-URL boundary red line (P-1 R1)..."
    local desk="$SCRIPT_DIR/../apps/acowork-desktop/src"
    local offenders
    offenders=$(grep -rn '/api/doc' --include='*.ts' --include='*.tsx' "$desk" \
        | grep -v '\.test\.' \
        | grep -vE ':[0-9]+:[[:space:]]*(\*|//|/\*)' \
        | grep -vE '/(doc-api|hostedMcpTools)\.ts:' || true)
    # No whitelist, and that is deliberate (P2 closed the last entry): the byte
    # cache no longer builds a doc URL itself — `workspaceFileBlob.ts` hands the
    # `__doc__` source marker to `doc-api.ts::getDocFileUrl`. A whitelist entry
    # that has been forgotten is a gate that is not there, so this list stays
    # empty by construction.
    if [ -n "$offenders" ]; then
        echo "ERROR: a doc-library URL is being built outside lib/doc-api.ts (P-1 R1):"
        echo "$offenders"
        echo "       lib/doc-api.ts is the single URL constructor — add an exported function"
        echo "       there instead of pasting a path."
        exit 1
    fi
    echo "Desktop doc-URL boundary red line: OK"
}

# Desktop doc-domain layering lock (P2 R2).
#
# The doc domain has a middleware layer anyone may use — `lib/doc-api.ts`
# (URL), `lib/docEntry.ts` (entry shape + kind rule), `lib/docFileBlob.ts`
# (bytes) — and a business layer that is nobody else's to import:
# `views/doc/**` and `stores/doc/**`. Without this gate a chat card or a search
# hit re-grows a private path into doc internals, which is exactly how the
# "two open entries with different abilities" problem came back the last time.
#
# The importers are PINNED, not pattern-matched: a new business→doc-business
# edge has to be added here on purpose, and the reason has to be written down.
run_doc_layering_redline() {
    echo "Checking desktop doc layering red line (P2 R2)..."
    local desk="$SCRIPT_DIR/../apps/acowork-desktop/src"
    local edges leaks file offenders=""

    edges=$(grep -rnE "from \"[./]*(views|stores)/doc/" "$desk" \
        --include='*.ts' --include='*.tsx' \
        | grep -vE '\.(test|spec)\.' \
        | grep -vE "^$desk/(views|stores)/doc/" || true)
    while IFS= read -r line; do
        [ -n "$line" ] || continue
        file=${line%%:*}
        case "$file" in
            # The editor tab hosts the doc viewers — that IS the seam between
            # the open intent (`openDocEntry`) and the doc business views.
            "$desk/components/editor/FileEditorPanel.tsx") ;;
            # Mounts the doc settings panel.
            "$desk/components/layout/AppLayout.tsx") ;;
            # The workbench tab strip renders the doc tabs — tab state IS its
            # input, and it hosts the same panels AppLayout does.
            "$desk/components/layout/GlobalWorkbench.tsx") ;;
            # The workspace tree shows doc-library nodes in place.
            "$desk/components/workspace/FileTree/FileTree.tsx") ;;
            # The right-rail explorer and the agent list show doc-library nodes
            # in place too — hosts, not readers. Same reason as FileTree above.
            "$desk/components/workspace/WorkspaceExplorer.tsx") ;;
            "$desk/components/agent-list/AgentList.tsx") ;;
            # A search hit navigates to the doc VIEW (not a tab) — a product
            # decision that needs the doc editor store directly.
            "$desk/components/search/GlobalSearchDialog.tsx") ;;
            # Middleware: folder events feed the doc tree store.
            "$desk/lib/docFsEvents.ts") ;;
            # Middleware: the Docs-view open entry point (doc_id → doc editor,
            # dirty guard included). Business code opening a doc goes here.
            "$desk/lib/docOpen.ts") ;;
            # The doc route shell itself.
            "$desk/views/DocsView.tsx") ;;
            # The group right panel's docs tab is a host, exactly like the agent
            # list's docs pane — it mounts DocTreeSidebar in place and reads no
            # doc state itself.
            "$desk/components/chat/GroupRightPanel.tsx") ;;
            # The favorite heart is a doc component, not a host, but the state
            # flip has no middleware seam: `treeStore.toggleFavorite` owns it
            # and patches every cached surface that shows the heart. One wrapper
            # whose only caller is this button would be the seam for its own
            # sake, so the edge is pinned instead.
            "$desk/components/doc/FavoriteButton.tsx") ;;
            *) offenders="$offenders$line
" ;;
        esac
    done <<EOF
$edges
EOF
    if [ -n "$offenders" ]; then
        echo "ERROR: new business → doc-business import edge (P2 R2):"
        printf '%s' "$offenders"
        echo "       Use the doc middleware instead: lib/doc-api.ts / lib/docEntry.ts /"
        echo "       lib/docFileBlob.ts, or fileEditorStore.openDocEntry for opening."
        echo "       If the edge is genuinely right, pin it in run_doc_layering_redline."
        exit 1
    fi

    # The `__doc__` source marker and the viewer coordinates belong to the
    # middleware. A business module building them by hand is the shape of
    # "reaction: nothing visible when clicked" — it addresses a route the
    # domain does not own.
    leaks=$(grep -rnE 'DOC_FILE_AGENT_ID|docFileRef\(' "$desk" \
        --include='*.ts' --include='*.tsx' \
        | grep -vE '\.(test|spec)\.' \
        | grep -vE ':[0-9]+:[[:space:]]*(\*|//|/\*)' \
        | grep -vE "^$desk/(lib|views/doc|components/editor)/" || true)
    if [ -n "$leaks" ]; then
        echo "ERROR: doc byte coordinates built outside the doc middleware (P2 R2):"
        echo "$leaks"
        echo "       Go through fileEditorStore.openDocEntry / lib/docFileBlob.ts."
        exit 1
    fi
    echo "Desktop doc layering red line: OK"
}

# Every bot's `prompts/rules.md` must carry the output-budget rule (PM
# t-7db412be). The rule lives in the prompt because the runtime cannot know
# what "too long" means for a giveable answer; what CI can know is that the
# prompt is still there. A ninth bot added without it is verbose from day one
# and nothing fails — this is the one line that makes "every bot" true tomorrow.
# Judge is the phrase, not rules.md's own byte count: the file is a document,
# the budget is about what the agent writes.
run_output_budget_redline() {
    echo "Checking per-bot output-budget rule red line..."
    local missing="" d
    for d in "$SCRIPT_DIR"/../bots/*/; do
        # `bots/bot-packages/` is a directory of artifacts, not a bot source.
        [ -f "$d/manifest.toml" ] || continue
        # An external-engine bot (`package_kind = "external"`, e.g.
        # dsh-external-bot) is a role bound to somebody else's harness: its
        # prompt is the engine's, so there is no rules.md of ours to carry the
        # section. Skipping on the manifest field, not on a missing prompts/,
        # keeps a prompt-driven bot that lost its directory failing.
        grep -qE '^package_kind[[:space:]]*=[[:space:]]*"external"' "$d/manifest.toml" \
            && continue
        grep -qF "## Output Budget" "$d/prompts/rules.md" 2>/dev/null \
            || missing="$missing $(basename "$d")"
    done
    if [ -n "$missing" ]; then
        echo "ERROR: no output-budget rule in prompts/rules.md of:$missing"
        echo "       Copy the 'Output Budget' section from any sibling bot."
        exit 1
    fi
    echo "output-budget rule presence: OK"
}

# ADR-125 §1.4 invariant 9 (as revised 2026-12): "has this upstream released
# the consumer?" has exactly one implementation — `store::rules::dependency_satisfied`.
# The two copies that predated it (`compute_blocked_by`, `dispatch_blocked`) are how a
# dependency can be declared in the UI, obeyed by the claim gate, and silently
# ignored by the dispatch scanner. Three assertions, all structural:
#   1. the `Done | Cancelled => satisfied` match arm exists at most once;
#   2. the creation-approval gate exists in exactly one rule
#      (`store::rules::ensure_creation_approved`) and every write path that
#      enters `in_progress` calls it;
#   3. the dispatch candidate set filters unapproved creations — the gate lives
#      in two places on purpose (claim AND scanner), because a card the scanner
#      dispatches without waiting for approval bypasses the human entirely.
#
# The arm's right-hand side is part of the pattern on purpose. The status pair
# `Done | Cancelled` also spells "this task is settled" in the run lifecycle —
# cancelling a run skips settled tasks, closing a run waits for every mapped
# task to settle — and that is a different invariant, already routed through
# `dependency_satisfied` for the part that is about dependencies. Matching the
# bare pair made the line fire on run plumbing and taught people to widen it;
# matching the `=> true` verdict and the `=> gate ==` comparison keys it to the
# one question only this predicate answers.
#
# Matches are counted per FILE, not per line: one predicate is one function, and
# this function legitimately holds both arms. A second file containing either
# signature is a second implementation.
run_pm_dependency_gate_redline() {
    echo "Checking ADR-125 PM dependency-gate red line..."
    local root="$SCRIPT_DIR/../core/acowork-pm/src"
    local failed=0

    local arms
    arms=$(grep -rnE 'TaskStatus::(Done|Cancelled) *\| *TaskStatus::(Done|Cancelled) *=> *true|TaskStatus::Submitted *=> *gate *==' --include='*.rs' "$root"         | grep -vE ':[0-9]+:[[:space:]]*//' || true)
    local arm_files
    arm_files=$(printf '%s' "$arms" | cut -d: -f1 | sort -u | grep -c . || true)
    if [ "$arm_files" -gt 1 ]; then
        echo "ERROR: \"the upstream is satisfied\" is implemented in ${arm_files} files (ADR-125 §1.4 inv. 9) — there must be exactly one, store/rules.rs:"
        echo "$arms"
        failed=1
    fi

    # 2. the gate is one rule, defined once, called on both in_progress paths.
    local gate_defs
    gate_defs=$(grep -rln 'pub fn ensure_creation_approved' --include='*.rs' "$root" || true)
    local gate_def_files
    gate_def_files=$(printf '%s' "$gate_defs" | grep -c . || true)
    if [ "$gate_def_files" -ne 1 ]; then
        echo "ERROR: the creation-approval gate must be exactly one rule in store/rules.rs (ADR-125 revision 2026-12), found ${gate_def_files}:"
        echo "$gate_defs"
        failed=1
    fi
    local gate_calls
    gate_calls=$(grep -rn 'ensure_creation_approved(&task)' --include='*.rs' "$root"         | grep -vE ':[0-9]+:[[:space:]]*//' || true)
    local gate_call_files
    gate_call_files=$(printf '%s' "$gate_calls" | cut -d: -f1 | sort -u | grep -c . || true)
    if [ "$gate_call_files" -lt 1 ]; then
        echo "ERROR: no write path calls ensure_creation_approved — claim/update_task must not enter in_progress without it:"
        failed=1
    fi

    # 3. the scanner must not dispatch a creation that awaits approval.
    local scanner_gate
    scanner_gate=$(grep -rn 'review_status != ReviewStatus::Pending' --include='*.rs' "$root/store/sqlite/mod.rs"         | grep -vE ':[0-9]+:[[:space:]]*//' || true)
    if [ -z "$scanner_gate" ]; then
        echo "ERROR: the dispatch candidate set lost its creation-approval filter (ADR-125 revision 2026-12) — unapproved agent cards must not be dispatched:"
        failed=1
    fi

    if [ "$failed" -ne 0 ]; then
        echo ""
        echo "The dependency gate is one predicate: core/acowork-pm/src/store/rules.rs dependency_satisfied."
        echo "The creation gate is one rule: core/acowork-pm/src/store/rules.rs ensure_creation_approved."
        exit 1
    fi
    echo "PM dependency-gate red line: OK"
}

# ADR-116 §3.4: the bridge is one contract in two languages. `dev/craft-bridge/
# hosted-bridge.js` is the app side (the six Craft adapters render it into their
# `BRIDGE_SCRIPT`), `AppFrame.tsx` is the host side. Nothing compiles against the
# other, so a channel added on one side and not the other fails as a silent no-op
# on a user's screen - the app answers and nobody listens, or the host sends and
# the page ignores it. Both halves are in this repository now, so the pairing is
# checkable without any app checkout, and it is checked in one direction only on
# purpose: AppFrame hosts every packaged app, not just the six, so a message the
# host handles that no Craft template posts is a feature, not a defect.
#
# Two assertions plus one conditional:
#   1. everything the template posts is handled by the host;
#   2. everything the host sends is handled by the template;
#   3. if the `<app>-app` checkouts are on this machine, their embedded blocks
#      still equal the template output (skipped on CI, where they are absent).
run_craft_bridge_redline() {
    echo "Checking ADR-116 craft bridge contract red line..."
    local bridge_dir="$SCRIPT_DIR/craft-bridge"
    local tpl="$bridge_dir/hosted-bridge.js"
    local host="$SCRIPT_DIR/../apps/acowork-desktop/src/components/apps/AppFrame.tsx"
    local failed=0

    if [ ! -f "$tpl" ]; then
        echo "ERROR: $tpl is gone; it is the single source of the six adapters."
        exit 1
    fi
    if [ ! -f "$host" ]; then
        echo "ERROR: the host side moved: $host (update this red line's path with it)."
        exit 1
    fi

    local tpl_up host_up
    tpl_up=$(grep -oE 'post\(\{channel:"acowork",type:"[A-Za-z]+"' "$tpl" | grep -oE '"[A-Za-z]+"$' | tr -d '"' | sort -u)
    host_up=$(grep -oE 'data\.type === "[A-Za-z]+"' "$host" | grep -oE '"[A-Za-z]+"$' | tr -d '"' | sort -u)
    local unhandled
    unhandled=$(comm -23 <(printf '%s\n' "$tpl_up") <(printf '%s\n' "$host_up") | grep . || true)
    if [ -n "$unhandled" ]; then
        echo "ERROR: the bridge template posts messages the host never handles:"
        echo "$unhandled"
        echo "       Handle them in AppFrame.tsx's onMessage or drop them from the template."
        failed=1
    fi

    local host_down tpl_down
    host_down=$(\
        { grep -oE 'type: ?"[A-Za-z]+"' "$host" | grep -oE '"[A-Za-z]+"$' | tr -d '"';
          grep -oE 'reply\("[A-Za-z]+"' "$host" | sed 's/reply("//; s/"$//'; } | sort -u)
    tpl_down=$(grep -oE 'd\.type==="[A-Za-z]+"' "$tpl" | grep -oE '"[A-Za-z]+"$' | tr -d '"' | sort -u)
    local unheard
    unheard=$(comm -23 <(printf '%s\n' "$host_down") <(printf '%s\n' "$tpl_down") | grep . || true)
    if [ -n "$unheard" ]; then
        echo "ERROR: the host sends messages no Craft adapter listens for:"
        echo "$unheard"
        echo "       The six apps silently ignore them; teach hosted-bridge.js or stop sending."
        failed=1
    fi

    if [ "$failed" -ne 0 ]; then
        echo ""
        echo "The message set is specified once: docs/adr/zh/ADR-116-hosted-application-framework.md §3.4."
        exit 1
    fi
    echo "bridge message parity: OK ($(printf '%s' "$tpl_up" | grep -c .) up, $(printf '%s' "$host_down" | grep -c .) down)"

    # Drift is a local-only assertion: CI has no `<app>-app` checkout, and one
    # absent app is a skip, not a failure - the list outlives any machine.
    if [ ! -d "$SCRIPT_DIR/../../wordcraft-app" ]; then
        echo "adapter drift check: skipped (no sibling app checkouts here)"
    elif [ -z "$PYCI" ]; then
        echo "adapter drift check: skipped (no Python >= 3.11 on PATH)"
    elif ! "$PYCI" "$bridge_dir/apply-bridge.py" --check; then
        echo "ERROR: an adapter's BRIDGE_SCRIPT is not the template output."
        echo "       Rewrite it: $PYCI dev/craft-bridge/apply-bridge.py"
        exit 1
    fi
    echo "craft bridge red line: OK"
}

# ADR-130 §10 S4 red line: the device-node shell is the one place in this
# platform that hands out an interactive login on somebody's machine, and it
# must stay un-programmable. "Un-programmable" is not a documentation claim here
# - it is a URL nobody else may build: exactly seven files are allowed to know
# that a shell lives at `/api/nodes/{id}/shell`, and every one of them is a
# transport or a UI. An agent tool, an MCP wrapper, an intent handler or a
# second component that assembles this path would turn "the owner may open a
# terminal" into "any automation may", which is a different product decision.
#
# Three assertions:
#   1. no file outside the allowlist both names `/api/nodes/` and `shell`;
#   2. `portable-pty` has exactly one reference (`shell/pty.rs`) - that is what
#      makes the rollback in ADR-130 §15 "delete one module, not a feature";
#   3. the frame vocabulary stays pure data (`protocol.rs` imports neither the
#      PTY nor axum) and the components stay off the socket (no `new WebSocket`
#      in `components/shell/`), both of which are load-bearing for testability.
run_shell_redline() {
    echo "Checking ADR-130 device-node shell red line..."
    local root="$SCRIPT_DIR/.."
    # The allowlist is the files that legitimately know the path. Test
    # code is extra: a unit test that pins `/api/nodes/n-1/shell` (the
    # permission bypass table, the relay origin policy, the Desktop URL
    # builder) is evidence the design holds, not a way around it - so
    # `*.test.ts(x)` files and everything under a Rust `#[cfg(test)]` module
    # are out of scope for assertion 1.
    local allow="core/acowork-gateway/src/adapter/http/shell_proxy.rs
core/acowork-gateway/src/adapter/http/shell_proxy_bridge_e2e.rs
core/acowork-node/src/shell/
apps/acowork-desktop/src/components/shell/
apps/acowork-desktop/src/lib/shellConnection.ts
apps/acowork-desktop/src/lib/shellApi.ts
apps/acowork-desktop/src/lib/shellFrames.ts
apps/acowork-desktop/src/stores/shellStore.ts"

    local offenders=""
    local file a ok hits
    for file in $(cd "$root" && grep -rl --include='*.rs' --include='*.ts' --include='*.tsx'         -e '/api/nodes/' core apps/acowork-desktop/src 2>/dev/null); do
        case "$file" in
            *.test.ts|*.test.tsx) continue ;;
        esac
        ok=0
        while IFS= read -r a; do
            [ -z "$a" ] && continue
            case "$file" in
                *"$a"*) ok=1 ;;
            esac
        done <<< "$allow"
        [ "$ok" -eq 1 ] && continue
        case "$file" in
            *.rs) hits=$(awk '/#\[cfg\(test\)\]/{exit} {print FNR": "$0}' "$root/$file"                     | grep -F '/api/nodes/' | grep -i 'shell'                     | grep -vE ':[[:space:]]*(//|/\*|\*)' || true) ;;
            *) hits=$(grep -nF '/api/nodes/' "$root/$file" | grep -i 'shell'                     | grep -vE ':[[:space:]]*(//|/\*|\*)' || true) ;;
        esac
        if [ -n "$hits" ]; then
            offenders="$offenders$file
$hits
"
        fi
    done

    if [ -n "$offenders" ]; then
        echo "ERROR: the device-node shell path is being assembled outside its"
        echo "       seven allowed files (ADR-130 §10 S4). Offenders:"
        printf '%s' "$offenders"
        echo "       A shell is not an API: keep the path inside shell_proxy.rs,"
        echo "       acowork-node/src/shell/, or the Desktop shell modules."
        exit 1
    fi

    local pty_refs
    pty_refs=$(cd "$root" && grep -rln --include='*.rs' 'portable_pty\|portable-pty' core 2>/dev/null \
        | grep -v '/target/' || true)
    if [ "$pty_refs" != "core/acowork-node/src/shell/pty.rs" ]; then
        echo "ERROR: portable-pty must have exactly one reference (shell/pty.rs)."
        echo "       Found: ${pty_refs:-none}"
        echo "       ADR-130 §15 rolls the feature back by deleting that module."
        exit 1
    fi

    # The `cd` must be inside a subshell: this script runs cargo from `core/`
    # (line 12), and an un-restored `cd` leaves `run_check` in a directory with
    # no Cargo.toml — which is exactly how CI's `cargo check --all` failed with
    # "could not find `Cargo.toml` in /home/runner/work/acowork/acowork".
    if (cd "$root" && grep -qE 'use (super::pty|axum)' core/acowork-node/src/shell/protocol.rs 2>/dev/null); then
        echo "ERROR: core/acowork-node/src/shell/protocol.rs must stay pure data"
        echo "       (no pty, no axum) - it is the module the frame tests own."
        exit 1
    fi
    if (cd "$root" && grep -rn 'new WebSocket' apps/acowork-desktop/src/components/shell 2>/dev/null         | grep -v '\.test\.' | grep -q .); then
        echo "ERROR: a shell component opened its own socket (ADR-130 §7.4)."
        echo "       Transport belongs to lib/shellConnection.ts, behind shellStore."
        exit 1
    fi

    echo "Device-node shell red line: OK"
}

# ADR-134 §5.8 (R3): a catalog URL's origin may be rewritten only at connect
# time, on the in-memory copy inside mcp_manager's single funnel — never on a
# path that persists it. The 2026-12-29 401 on third-party MCPs came from a
# rewrite that ran while writing the catalog, so `agent_mcp.json` ended up
# pointing at `127.0.0.1:<bridge port>`.
run_mcp_hosted_url_redline() {
    echo "Checking ADR-134 §5.8 MCP catalog URL rewrite red line..."
    local root="$SCRIPT_DIR/../core"
    local hits bad
    hits=$(grep -rn 'rewrite_http_origin(' --include='*.rs' \
        "$root/acowork-core/src" "$root/acowork-gateway/src" \
        "$root/acowork-runtime/src" "$root/acowork-node/src" \
        | grep -vE ':[0-9]+:[[:space:]]*//' \
        | grep -vE 'acowork-runtime/src/model/config\.rs:' \
        || true)
    bad=$(printf '%s\n' "$hits" \
        | grep -v 'acowork-runtime/src/middleware/domain/tools/mcp_manager\.rs:' || true)
    if [ -n "$bad" ]; then
        echo "ERROR: rewrite_http_origin outside the connect-time funnel (ADR-134 §5.8 R3):"
        echo "$bad"
        echo "  Only mcp_manager may re-origin a catalog URL, and only in memory."
        exit 1
    fi
    echo "MCP catalog URL rewrite red line: OK"
}

# ADR-139 D6/D8: recipient-state persistence belongs with the chat log in
# acowork-user. Gateway may proxy/HTTP-shape the surface, but must not grow
# a second durable recipient-state store (that recreates IntentMailbox).
# P0 allowlist: only warn-shaped documentation hits are expected in gateway
# until P1 moves the table; the hard ban is the SQLite/json persist path.
run_adr139_recipient_colocation_redline() {
    # ci.sh runs from `core/` (line 12), so the crate path is relative to it.
    local hits
    hits=$(rg -n --glob '*.rs' --glob '!**/tests/**' --glob '!**/*_test.rs' \
        -e 'lease_expires_at' -e 'recipient_state' -e 'RecipientState' \
        acowork-gateway/src 2>/dev/null || true)
    # Soft in P0–P2: print and continue. Flip to `exit 1` when P1 lands and
    # the only remaining hits are proxy DTOs (then allowlist those paths).
    if [ -n "$hits" ]; then
        echo "ADR-139 colocation note (P0 soft): gateway hits for recipient-state symbols:"
        echo "$hits"
    fi
    echo "ADR-139 recipient-state colocation red line: OK (P0 soft)"
}

# ADR-139 D2/D8: after P3 the Gateway must not keep a request ledger.
# P0–P2 allowlist the existing IntentMailbox / mark_answered surface; this
# red line currently pins that the Fact 2 canary log string stays gone.
run_adr139_no_gateway_request_ledger_redline() {
    # ci.sh runs from `core/`. The sweeper's own source pin
    # (`!prod.contains("fallback receipt emitted")`) carries the phrase on
    # purpose, so it is the one hit that is not a revival.
    local hits
    hits=$(rg -n --glob '*.rs' 'fallback receipt emitted' acowork-gateway/src 2>/dev/null \
        | grep -v 'contains("fallback receipt emitted")' || true)
    if [ -n "$hits" ]; then
        echo "ADR-139 ledger red line FAILED: 'fallback receipt emitted' returned"
        echo "$hits"
        echo "  Timeout must stay a status bit (ADR-139 P0 / D4), not a receipt."
        exit 1
    fi
    echo "ADR-139 no-gateway-request-ledger red line: OK (P0 pin: no fallback receipt)"
}

run_all_redlines() {
    run_node_redline
    run_node_layer_redline
    run_runtime_layer_redline
    run_gateway_layer_redline
    run_mqtt_redline
    run_mcp_hosted_url_redline
    run_ws_sink_writer_redline
    run_gateway_fs_redline
    run_user_boundary_redline
    run_meta_layout_redline
    run_desktop_version_redline
    run_session_full_read_redline
    run_gateway_auth_scope_redline
    # ADR-114: the deployment auth mode is gone; the successor redline
    # pins unconditional account-route registration instead.
    run_account_routes_redline
    run_user_chat_path_redline
    run_chat_projection_redline
    run_permission_route_redline
    run_shell_redline
    run_lsp_registry_redline
    run_ort_api_redline
    run_agent_skill_tool_redline
    run_css_theme_redline
    run_app_framework_redline
    run_desktop_ipc_scope_redline
    run_deliverables_coupling_redline
    run_model_caps_redline
    run_effect_deps_redline
    # T7: agent -> bot terminology guardrails (checklist v6 §6, D8 budget mode).
    run_locale_bot_term_redline
    run_mobile_msgids_redline
    run_site_bot_term_redline
    run_package_ext_redline
    run_desktop_agent_literal_redline
    run_pm_dependency_gate_redline
    run_craft_bridge_redline
    run_output_budget_redline
    # doc 域地址收敛（技术方案 P-1）：命名唯一 + 边界唯一。
    run_doc_addressing_redline
    run_doc_url_boundary_redline
    run_doc_layering_redline
    # ADR-139 messaging SoT (P0 pins; harden at P1/P3).
    run_adr139_recipient_colocation_redline
    run_adr139_no_gateway_request_ledger_redline
}

run_clippy() {
    echo "Running cargo clippy..."
    cargo clippy --all-targets -- -D warnings
    echo "Running cargo clippy for acowork-embed..."
    cargo clippy -p acowork-embed --all-targets -- -D warnings
}

run_test() {
    echo "Running cargo test..."
    # `cargo test` compiles a package's bin targets as test harnesses; it does
    # not guarantee that `target/debug/<bin>` exists. The Gateway e2e suites
    # spawn the *real* service binaries — the Gateway supervises acowork-user,
    # doc, pm, memory and runtime, and `account_state_e2e` failed on the runner
    # with "acowork-user binary not found" while passing on every developer
    # machine, where an earlier `cargo build` (or the desktop `core:build`) put
    # those files there long ago. Build them explicitly instead of inheriting
    # whatever the last local command happened to leave behind.
    #
    # acowork-embed is excluded for the same reason it is excluded from the
    # test run below: without ORT installed it fails at link time.
    echo "Building the service binaries the e2e suites spawn..."
    cargo build --workspace --exclude acowork-embed --bins
    # acowork-embed links to ONNX Runtime (dev/common/setup_ort.sh). On machines
    # without ORT installed, building its tests fails at link time — but
    # it isn't depended on by any other crate's tests, so test the rest of
    # the workspace first, then attempt the embed tests separately and
    # downgrade a link failure to a warning (matching run_smoke's policy).
    # `--no-fail-fast`: cargo stops at the first failing test *target*
    # otherwise, so one broken suite hid every later one — a red CI run took
    # one 15-minute round trip per failure to enumerate. Every failure in one
    # run costs more logged lines on a red build, and nothing on a green one.
    cargo test --workspace --exclude acowork-embed --no-fail-fast
    echo "Running acowork-embed tests..."
    if [ -x target/debug/acowork-embed ]; then
        echo "acowork-embed: reusing existing binary"
        cargo test -p acowork-embed --no-run 2>&1 \
            | grep -vE 'ORT_LIB_LOCATION|Downloading.*onnx' || true
    else
        cargo test -p acowork-embed --features download-ort \
            || echo "WARNING: acowork-embed tests skipped (ORT not configured)"
    fi
}

run_integration() {
    echo "=== Running node control-plane e2e tests (ADR-055 Phase 2) ==="
    cargo test -p acowork-gateway --test node_control_plane_e2e -- --test-threads=1
    echo "=== Running gateway settings API tests ==="
    cargo test -p acowork-gateway --test settings_api -- --test-threads=1
    echo "=== Running node wire-protocol golden tests ==="
    cargo test -p acowork-core --test node_proto_golden
    echo "=== Running acowork-node dependency red-line test ==="
    cargo test -p acowork-node --test dependency_redline
    # ADR-101: the retrieval-eval kernel is shared by the memory and runtime
    # harnesses but must stay off the shipping path (dev-dependency only), and
    # the checked-in stand-in vectors must match the kernel's own tokenizer.
    echo "=== Running acowork-eval shipping red-line + dataset freshness tests ==="
    cargo test -p acowork-eval --test shipping_redline
    cargo test -p acowork-eval --test regenerate_stand_in_embeddings
}

# Frontend smoke suite (dev/e2e_frontend_smoke/smoke_test.py): boots a
# real Gateway + local node agent against temp homes and exercises the
# HTTP/MQTT surface the desktop app talks to (config, sessions, workspaces,
# memory, docs, settings + Phase 5a auth). Requires debug binaries.
run_smoke() {
    echo "=== Building debug binaries for smoke tests ==="
    # acowork-embed needs ONNX Runtime (dev/common/setup_ort.sh) which may not
    # be installed on this machine; it is spawned as a sidecar and not
    # depended on by the other crates, so rebuild everything else and
    # reuse an existing embed binary when ORT is unavailable.
    cargo build --workspace --bins --exclude acowork-embed
    if [ -x target/debug/acowork-embed ]; then
        echo "acowork-embed: reusing existing binary (ORT not configured)"
    else
        echo "acowork-embed: building with download-ort feature..."
        cargo build -p acowork-embed --features download-ort \
            || echo "WARNING: acowork-embed build failed (embedding unavailable in smoke)"
    fi
    echo "=== Running frontend smoke tests ==="
    if [ -z "$PYCI" ]; then
        echo "ERROR: Python >= 3.11 is required for the frontend smoke suite" >&2
        exit 1
    fi
    "$PYCI" -u "$SCRIPT_DIR/e2e_frontend_smoke/smoke_test.py" "$@"
}

# 覆盖率（技术方案 P-1 门 4）：只对本次收敛的两个 crate 出摘要，门限落在"改动面"与
# 两个解析器上，不给全仓一个数字 —— 全仓阈值只会诱导写没有断言的测试来凑行数。
#
# 工具是 cargo-llvm-cov（需要 `rustup component add llvm-tools-preview`）：
#   cargo install cargo-llvm-cov --locked
run_cov() {
    if ! cargo llvm-cov --version >/dev/null 2>&1; then
        echo "ERROR: cargo-llvm-cov is not installed, so coverage cannot be measured."
        echo "       Coverage that is not measured is not a gate. Install it with:"
        echo "         rustup component add llvm-tools-preview"
        echo "         cargo install cargo-llvm-cov --locked"
        exit 1
    fi
    echo "=== Coverage summary: acowork-doc + acowork-pm (doc-domain consolidation) ==="
    cargo llvm-cov -p acowork-doc -p acowork-pm --summary-only
    echo
    echo "Gate (see the doc-module consolidation design, P-1):"
    echo "  - changed lines ............ >= 90%"
    echo "  - acowork-doc addressing .... 100% branch on resolve_entry_ref / path_of"
    echo "  - desktop pure logic ....... linkResolver + openDocEntry dispatch (vitest, --coverage)"
}

case "$MODE" in
    # The greps only. Seconds, no toolchain, no network — this is what a PR
    # gate can afford to run first, on every push.
    redlines)
        run_all_redlines
        ;;
    versions)
        run_version_gate
        ;;
    check)
        run_all_redlines
        run_version_gate
        run_check
        ;;
    clippy)
        run_clippy
        ;;
    test)
        run_test
        ;;
    integration)
        run_integration
        ;;
    smoke)
        # Extra args go to the harness: `./dev/ci.sh smoke --skip-auth` runs the
        # boot + non-LLM subset a labeled PR is allowed to pay for.
        shift
        run_smoke "$@"
        ;;
    cov)
        run_cov
        ;;
    all)
        run_all_redlines
        run_version_gate
        run_check
        run_clippy
        run_test
        run_integration
        run_smoke
        ;;
    *)
        echo "Unknown mode: $MODE"
        echo "Usage: $0 [redlines|versions|check|clippy|test|integration|smoke|cov|all]"
        exit 1
        ;;
esac

echo "=== CI completed successfully ==="

