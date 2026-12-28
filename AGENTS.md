# AGENTS.md — ACowork

## Overview

ACowork is a decentralized, high-security, scalable AI Agent runtime platform. Each Agent is a declarative `.bot` package (config + prompts + skills, no binary), loaded by a universal Runtime binary and managed by a Gateway.

> **Contributing?** This file is the architecture and conventions reference. The
> contribution contract — build, test, red-line gates, commit format, review process —
> lives in [`CONTRIBUTING.md`](CONTRIBUTING.md). Security reports:
> [`SECURITY.md`](SECURITY.md). Community expectations:
> [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md).

## Build & Test

**CI is GitHub Actions** (`.github/workflows/ci.yml`, on `github.com/acowork/ACowork` — the
Gitee remote is a mirror, GitHub is the review home). Every job calls `dev/ci.sh`, so the
script is the contract and the workflow is only a scheduler: `redlines` (every
architecture grep — the list is `run_all_redlines`),
`core` (check + clippy + test + integration + strict embed), `packages` (shipped `.bot`
freshness + hub mirror interop), `web` (desktop + mobile `npm run test` and `build`).

**Releases** are separate: an annotated `v*` tag triggers
`.github/workflows/release.yml` (three-platform Tauri bundles → draft GitHub
Release). [`RELEASING.md`](RELEASING.md) is the release contract; `VERSION` is
the single source of truth, kept in sync by `dev/common/version.mjs` and gated
by `dev/ci.sh check`.

```bash
cd core
cargo build --release          # all workspace members
cargo clippy --all-targets -- -D warnings
cargo test                     # unit + integration tests
# ./dev/ci.sh redlines         # architecture red lines only — seconds, no compile
# ./dev/ci.sh all              # redlines + check + clippy + test + integration + smoke
```

> `dev/ci.sh check` runs **every** red line — `run_all_redlines` is the list, and
> no count is stated here on purpose: a number in the docs cannot be verified by
> reading the docs, and it had already drifted by four when it was last audited.
> The lines used to be unevenly reachable (`run_node_redline` and
> `run_mqtt_redline` ran only under `all` — the mode nobody runs for a small
> change). If you add a red line, add it to `run_all_redlines`, never to a single
> mode.

### Which checks to run

Run the checks the changed layer can actually break — the CI job list above is
not a per-commit checklist.

| Changed | Run |
|---|---|
| `apps/acowork-desktop/**` | `npx tsc --noEmit` + `npm run test` (full vitest) |
| `apps/acowork-mobile/**` | `npm run typecheck` + `npm run test` |
| `core/**` | `cargo clippy --all-targets -- -D warnings` + `cargo test` for the touched crate |
| `bots/**` | rebuild the `.bot` package (`dev/common/build-agent.sh`) |
| docs only | nothing |

- The desktop suite scans source files for class strings, so a changed shared
  token can break a test in another folder — run the full vitest, not a subset.
- A CSS or class change cannot break Rust; a Rust change needs no vitest.

### Verifying a change

- Verify it yourself: read the diff, run the covering check, look at the
  result. Do NOT ask the user to confirm something you can check.
- Do NOT build a measurement harness (probe page, throwaway script) to settle a
  question that reading the code or one focused check answers.
- In review, check the regressions YOUR change introduces.

### Desktop App (Tauri v2)

Needs the core binaries (gateway / runtime / embed / doc / lsp-relay / node / pm / user / memory) — `core:build:debug|release` produces them.

```bash
# Release — beforeBuildCommand auto-runs core:build:release + npm build + tauri bundle
cd apps/acowork-desktop && npm run tauri build

# Dev — build core debug once, then HMR + Tauri window
cd apps/acowork-desktop
npm run core:build:debug
npm run tauri dev
```

### Mobile App (Tauri v2)

Same core binaries as Desktop. Mobile has no local Gateway process (v1).

```bash
cd apps/acowork-mobile
npm run dev          # browser dev (Vite :19877 — use desktop devtools for touch)
npm run tauri:dev    # native shell
```

Android: use `dev/android/build_mobile.ps1` (`-Install`, `-ReleaseApk`) — the script owns `tauri android init`, the launcher icons, the CAMERA permission and the signing config. Details: [apps/acowork-mobile/README.md](apps/acowork-mobile/README.md)

## Logs

`{HOME_DIR}` = current user home folder.

- Gateway: `{HOME_DIR}\.acowork\acowork-gateway\data\logs`
- Desktop: `{HOME_DIR}\.acowork\desktop-app\logs`
- Services: `user.log` / `memory.log` in the Gateway log dir; memory instances under `{HOME_DIR}\.acowork\acowork-memory\instances\{instance_id}`

Operator runbooks: [docs/runbooks/](docs/runbooks/)

## Project Structure

```
core/                  # Rust workspace — members are the source of truth: core/Cargo.toml [workspace]
  acowork-core/        # Shared types, errors, config, MQTT proto
  acowork-eval/        # Retrieval-eval kernel — dev-dependency only, never shipped
  acowork-embed/       # ONNX-Runtime embedding model runner
  acowork-gateway/     # HTTP API, embedded MQTT broker, reverse proxy, lifecycle, package mgr
  acowork-lsp-relay/   # LSP protocol relay (Node-spawned loopback sidecar)
  acowork-mcp/         # MCP (Model Context Protocol) wrapper
  acowork-memory/      # Memory service — lib + bin: MCP + panel REST (ADR-101)
  acowork-mqtt-session/# MQTT session / event multiplexing (Gateway <-> Runtime)
  acowork-pm/          # Project & task management service (REST API + MCP tools)
  acowork-node/        # Node Service — per-machine daemon hosting Runtime processes (ADR-055)
  acowork-doc/         # Online document library service (REST API + MCP tools)
  acowork-user/        # User domain service — accounts, credentials, roles, profiles (ADR-084)
  acowork-relay/       # Cloud thin relay — BYO self-hosted tier, not bundled into Desktop builds
  acowork-runtime/     # Agent runtime — ADR-133 layers: adapter / service / middleware / model
  acowork-sign/        # Package signing & verification
  acowork-sqlite/      # Runtime-side SQLite sidecars — session meta + conversation index (ADR-082)
  acowork-tool-sdk/    # WASM custom tool SDK (Wasmtime host)
  acowork-vault/       # Encrypted key/value store

apps/
  acowork-desktop/     # Tauri v2 desktop app (frontend + thin Rust backend, system tray)
  acowork-mobile/      # Tauri v2 mobile app (ADR-086) — IM-style chat + multi-session

docs/                  # Public architecture docs
  design/{zh,en}/      # Design docs
  module-design/{zh,en}/ # Rust crate specs
  adr/{zh,en}/         # Architecture decision records
  prd/{zh,en}/         # Platform + Desktop UI/UX PRD
  protocols/{zh,en}/   # HTTP + MQTT + RAG protocol reference
  runbooks/            # Operator runbooks

bots/                  # Bot package SOURCES (`<name>-bot/`) + shipped
                       # build artifacts (`bot-packages/*.bot`)
dev/                   # Build / package / CI scripts
```

Crate specs: [docs/module-design/](docs/module-design/) · Design: [docs/design/](docs/design/)

### Agent packages and the hub

`bots/<name>-bot/` (manifest + prompts + skills + assets) is the single
source of truth for the platform bots. `bots/bot-packages/<agent_id>.bot`
is a build artifact of it — rebuild with `dev/common/build-agent.sh` and commit
the rebuilt package in the same change; `acowork-sign`'s `example_packages` test
fails when the zip and the source tree disagree.

`ACoworkBotHub/bots/official/**` is a **generated mirror** of those sources,
never a second copy to edit. After landing an agent change here, publish it with:

```bash
dev/common/sync-hub-mirror.sh            # mirror current HEAD into a hub branch + PR
dev/common/sync-hub-mirror.sh --dry-run  # just show what the hub would republish
```

So an agent change is two commits in this order: source here (with a `version`
bump), generated mirror there. The hub's CI fails if its mirror does not match
the commit its `hub.json` claims — that is the hand-edit alarm, not a
"master moved" alarm.

## Architecture

```
Desktop App (Tauri v2) — separate process
  React/TS UI (no state persistence) · system tray · HTTP :19876 · MQTT :19875
        |
        v
Gateway (keep-alive process, Rust)
  HTTP API :19876 (Axum, localhost) · embedded MQTT broker :19875 (rumqttd)
  Reverse proxy -> Runtime localhost HTTP · package mgr · lifecycle mgr
  Memory service (acowork-memory, ADR-101): supervised process :18084
  LSP reverse proxies: /lsp (relay passthrough) + /lsp-admin (Node registry, ADR-091)
        |
        | MQTT pub/sub :19875
        v
Node Service (acowork-node, ADR-055) — per-machine daemon
  MQTT control plane (acowork/nodes/#) · process table (spawn/kill/reap Runtime)
  Local package mgr · identity/enrollment · reverse proxy :19900
        |
        | MQTT pub/sub :19875
        v
Agent Runtime (universal binary, Rust)
  MQTT client + localhost HTTP · system agent · user agents
  Zero memory business code (ADR-101): memory tools come from the injected memory MCP
```

Deployment topology (single-machine remote, accounts, relay): [docs/runbooks/](docs/runbooks/)

## Conventions

- Design docs zh + en; Rust code comments (`//`, `//!`, `///`) MUST be English
- **Two Linux server artifacts, two glibc floors — keep them apart.** `dist/linux-x86_64/` is the legacy-distro bundle (Anolis 8 / CentOS 7, glibc 2.28): `x86_64-unknown-linux-musl` static-pie, built only by `dev/deploy/server/build_linux_dist.sh` (it refuses anything that is not `static-pie`), and it ships no `acowork-embed` — ORT's prebuilt `libonnxruntime.so` needs glibc >= 2.31 and cannot be dlopened from a static binary. The release workflow's `acowork-core-linux-x86_64.tar.gz` is the *other* one: built on ubuntu-22.04 from the desktop sidecars through `dev/common/release_assets.mjs core`, glibc-dynamic (floor 2.35) and includes `acowork-embed` + `libonnxruntime.so`. So a plain host-target `cargo build` is correct for the tarball and wrong for `dist/` — never copy the tarball's binaries into it. The release workflow publishes the legacy bundle too, as `acowork-core-linux-x86_64-musl.tar.gz` (`build-linux-musl` job: the same script, then `release_assets.mjs core-musl`) — unsigned, because the in-app updater only ever fetches `acowork-core-<platform>.tar.gz` ([core/acowork-core/src/update/bundle.rs](core/acowork-core/src/update/bundle.rs) `bundle_asset`), so an operator installs it by hand. Details: [dist/linux-x86_64/deploy/README.md](dist/linux-x86_64/deploy/README.md).
- ADRs: the Chinese document is the source of truth, and every Chinese ADR has an English counterpart that must be updated in the same commit (rule and conventions: [docs/adr/en/README.md](docs/adr/en/README.md))
- Desktop App = presentation/interaction only — no business logic, no state persistence
- **Runtime / Gateway layering (ADR-133, aligned with acowork-node):** `adapter` (runtime: cli/http/mqtt · gateway: http/mqtt/cli/relay) → `service` (traits) ← `middleware/domain` → `middleware/common` → `model`, Gateway composition in `startup/` (crate-root `gateway` / `http` / … aliases are transitional). Adapters MUST NOT call domain internals for business work. Migration debt: [docs/plan/zh/runtime-layering-debt.md](docs/plan/zh/runtime-layering-debt.md) and [docs/plan/zh/gateway-layering-debt.md](docs/plan/zh/gateway-layering-debt.md). Enforced by `run_runtime_layer_redline` and `run_gateway_layer_redline` in `dev/ci.sh`.
- **Gateway boundary = communication + resource management + reverse proxy.** Agent-private data (skills, prompts, conversations, per-agent embedding, `{install_path}/assets`) is read and written **only through Runtime HTTP** (`core/acowork-gateway/src/adapter/http/proxy.rs`), never by direct filesystem access — `install_path` is node-local, so a Gateway-side `fs` read breaks across hosts. Enforced by `run_gateway_fs_redline` in `dev/ci.sh`; rationale and the frozen ceilings: ADR-009 §5.
- **Memory is the service's, not the Runtime's** (ADR-101). Panel data reaches the memory service only through `memory_proxy` (`core/acowork-gateway/src/adapter/http/memory_proxy.rs`); the Gateway MUST NOT open `instances/*/memory.db`. The one exception is the Node-side migration pass (node-local fs owner → the service's `/admin/import`).
- **Chat transcript rendering is windowed and memoized.** Surfaces render through `apps/acowork-desktop/src/components/common/VirtualRowList.tsx`; rows stay `React.memo` with stable prop identities; prepend anchoring stays at the scroll-container level. Never locate a transcript row by DOM selector (`[data-seq]`) — off-viewport rows are not in the DOM. Rationale: `docs/plan/zh/chat-transcript-render-perf-plan.md`.
- **Identity-preserving store updates.** A store write path whose new content equals what subscribers already hold must not produce a new object identity. Route keyed patches through `apps/acowork-desktop/src/lib/identityPatch.ts` (`mergeIfChanged` / `patchEntry`) instead of a blind `{ ...obj, ...patch }`. Rationale: `docs/plan/zh/chat-transcript-render-perf-plan.md`.
- **UI updates obey a frame budget.** 60 UI updates/s is the ceiling — animation or not, whatever the source (`pointermove`, `wheel`, `scroll`, rAF, timer, store write). Anything faster is work nobody can see. A high-frequency source is wound through `apps/acowork-desktop/src/lib/frameBudget.ts` (`createCoalesced`), never wired straight into `setState`; continuous gestures accumulate (`wheel` zoom) or take latest-wins (`pointermove`), and the DOM measurement belongs inside the flush. The render-health probe's 30/s threshold is the canary that this holds.
- **Boot is a dependency graph, not a script.** Only a real boot dependency may be awaited before the process is serving — for the Gateway that is the HTTP listener plus the state a first request needs (identity/auth material, MQTT broker, resource cache); for Desktop it is the spawn itself. Optional sidecars (`acowork-embed`), housekeeping (orphan / stale-process cleanup that does not gate the port), warm-ups and anything a request does not touch run in a background task — the readiness model already supports it (optional subsystems never block READY, ADR-059), and the last thing you want on the main line is an await that can wait on the network or a process that is not there. The cost is real and paid on every launch: `taskkill` is ~225 ms per call on Windows, and a connect to a *closed* loopback port is ~2 s (3 SYN retries). Budget: Gateway process start → `HTTP API listening` ≤ 1 s, read off the rolling log (first line → that line).
- **Git commit messages follow Conventional Commits, one line, English only:** `feat(<scope>): <summary>` / `fix(<scope>): <summary>` — the scope is the crate or app touched (`desktop`, `pm`, `runtime`, `gateway`, `node`, `memory`, `session`, `providers`, `ui`); types in use: `feat`, `fix`, `refactor`, `docs`, `test`, `chore`. A bug fix is `fix(...)`, **not** `bugfix(...)`. Subject in the imperative mood, ≤ 72 chars, no trailing period; the rationale goes in the body.

## Rules (Do NOT)

- Do NOT act before the user confirms your plan.
- Do NOT kill gateway or runtime process when testing — you are running inside it.
- Do NOT just read the code and guess to provide possible conclusions; you must confirm the root cause through logs and debugging before giving a definitive conclusion.
- Do NOT build end-to-end test executables into the default Cargo `target/` directory. Compile them with `CARGO_TARGET_DIR=target-e2e` (e.g. `CARGO_TARGET_DIR=target-e2e cargo test --test <e2e_test> --no-run`), so the test binaries never collide with the files locked by the running Gateway/Runtime processes.
- Do NOT wrap file paths in quotes — use Markdown links relative to the working directory: `[src/lib/foo.ts](src/lib/foo.ts)`.
- Do NOT run grep in the project root or `core/`, because `target/` and `core/target/` is too large.
- Do NOT run the full CI suite for a change confined to one layer — see "Which checks to run".
