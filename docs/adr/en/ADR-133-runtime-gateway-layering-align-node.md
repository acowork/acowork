# ADR-133: Runtime / Gateway Strict Layering Aligned with acowork-node

**Status**: Accepted (2026-12-14; merged with former ADR-132 on 2026-12-16)
**Date**: 2026-12-14
**Decider**: Nicholas
**Prerequisites**:
- [ADR-040](./ADR-040-runtime-adapter-use-case-layer.md) (Runtime Adapter / UseCase trait layer — this ADR **absorbs its intent and supersedes the naming and directories**)
- [ADR-009](./ADR-009-gateway-workspace-isolation.md) (Gateway process/fs boundary — **orthogonal**; this ADR does not change its semantics)
- acowork-node four-layer landing (`adapter` / `service` / `middleware/{domain,common}` / `model`) and `run_node_layer_redline`

> **Merge note**: former ADR-132 (Runtime, 2026-12-12) and former ADR-133 (Gateway, 2026-12-14) were the same layering rule landing on two crates; number **132 is retired** and its body merged here.
> Chinese doc is source of truth; this English counterpart updates in the same commit.

---

## 1. Summary

**One line**: `acowork-runtime` and `acowork-gateway` adopt the **same names and dependency rules** as `acowork-node`; external edges (CLI / HTTP / MQTT / relay) reach business **only through `service`**, never by calling lower modules, domain internals, or `GatewayState` fields from an adapter.

Target tree:

```text
core/acowork-runtime/src/            core/acowork-gateway/src/
  adapter/    # cli · http · mqtt      adapter/    # http · mqtt · cli · handlers · relay
  service/    # trait + DTO + Error    service/    # trait + DTO + Error
  middleware/                          middleware/
    domain/   # per-capability impls     domain/   # intent · lifecycle · app · vault · …
    common/   # business-agnostic       common/   # util · rate · caches · stores
  model/      # pure data + invariants  model/      # config · error · pure types
  startup/    # transitional root       startup/    # former gateway/ composition root
```

Dependencies point inward only: `adapter → service ← domain → common → model`.

---

## 2. Relation to existing ADRs

| Existing ADR | This ADR |
|--------------|----------|
| ADR-040 `usecases/` trait layer | Renamed to **`service/`**, matching node |
| ADR-040 "adapters depend on traits, not lower modules" | **Kept and enforced** (`run_runtime_layer_redline`) |
| ADR-040 `SessionControlService` shelved | **Must ship**; HTTP lifecycle via SessionControl; chat enqueue via SessionAction; MQTT Intent via InboundDispatch (split tracks, not one shared trait) |
| ADR-040 Phase 3 clippy lint (planned) | Landed as **ci.sh grep red lines** (same as node) |
| ADR-009 fs / auth-scope red lines | **Remain independently enforced**; the layer red line does not replace them |

ADR-040's "UseCase" concept merges into this layer's `service`. **Do not add new `usecases/` paths.** Existing docs that say usecase mean service.

---

## 3. Layer duties

### 3.1 `adapter/`

Protocol translation only: turn HTTP / MQTT / CLI (Gateway also `handlers` / `relay`) requests into `service` calls and typed errors into protocol responses. May construct domain impls at composition and inject `Arc<dyn Trait>`. **Must not** embed business rules or call domain internals from handlers (runtime: `agent` / `conversation` / `package`; gateway: `intent` / `lifecycle` / `vault`; end state); transitional red-line allows shrink only.

### 3.2 `service/`

One module per capability: trait + boundary DTOs + Error. Depends only on `model` / peer `service`. No axum, no MQTT frame types, no filesystem (unless a DTO already carries a judged path).

### 3.3 `middleware/domain/`

Implements service traits; reads/writes model; calls `middleware/common`. No protocol types.

### 3.4 `middleware/common/`

Business-agnostic mechanisms (path guard, transport helpers, Gateway-owned store / cache adapters). Depends only on `model` (end state).

### 3.5 `model/`

Pure data and invariants (including former `config` / `error`). Must not import other crate-internal modules (no I/O, no protocol).

### 3.6 `startup/` (transitional)

Process phasing and DI (Gateway's former `gateway/`). Shrinks to wiring as dispatch moves into services; red-line allow-lists tighten over phases.

---

## 4. Red lines

Both functions are isomorphic and registered in `run_all_redlines`; transitional allows **shrink only**.

`run_runtime_layer_redline` (`dev/ci.sh`):

| Layer | Allowed `crate::` |
|-------|-------------------|
| `model/` + `middleware/common/` | `model` only |
| `service/` | `model`, `service`, `middleware`, `adapter`, `startup` (transitional; `config`/`error` live under `model`, root paths no longer allowed) |
| `middleware/domain/` | `model`, `middleware`, `service`, `startup`, `adapter` (transitional) |
| `adapter/` | `adapter`, `service`, `model`, `middleware`, `startup` |
| Non-adapter layers above | No `axum::` / `tower::` (exempt after `#[cfg(test)]`) |

`run_gateway_layer_redline` (`dev/ci.sh`): isomorphic to node / runtime; transitional allows (legacy crate-root names + startup aggregates) shrink only — see [gateway-layering-debt.md](../../plan/zh/gateway-layering-debt.md) G-001.

---

## 5. Migration phases

Runtime:

| Phase | Work |
|-------|------|
| S0 | This ADR + empty skeleton + red line on new dirs |
| S1 | `http/mqtt/cli`→`adapter`; `usecases`→`service` + impls→`domain` |
| S2 | Missing services (SessionControl first); clear adapter bypasses; MQTT catalog via service |
| S3 | Move top-level business modules into domain; extract common; pure types into model; tighten red lines |
| S4 | Drop transitional re-exports; standalone via service; update AGENTS / module-design |

Gateway:

| Phase | Content |
|-------|---------|
| S0 | This ADR + empty skeleton + red line on new dirs + debt list |
| S1 | `http`/`mqtt`/`cli`/`handlers`/`relay`→`adapter`; crate-root re-exports |
| S2 | Land services; clear adapter bypasses (done when adapters stop bypassing) |
| S3 | Business modules→`middleware/domain`; util/stores→`common`; config/error→`model`; `gateway`→`startup` |
| S4 | Drop transitional re-exports (after external API review); tighten red lines; update module-design / AGENTS |

Each phase is independently mergeable; red lines only tighten; **structure only — no business or wire-protocol semantics changes**.

---

## 6. Out of scope

- No Desktop changes; no new crate; no CQRS.
- No MQTT / HTTP wire-protocol semantics changes.
- No relaxation of ADR-009 fs isolation.
- S2 completes when adapters stop bypassing services; S3 finishes physical moves.
- Refactor PRs do not fix business smells (runtime: [runtime-layering-debt.md](../../plan/zh/runtime-layering-debt.md); gateway: [gateway-layering-debt.md](../../plan/zh/gateway-layering-debt.md)).

---

## 7. Verification

- `./dev/ci.sh redlines` includes both the runtime and gateway layer red lines and passes.
- Runtime: `SessionControlService` / `SessionActionService` / `InboundDispatchService` have production impls; HTTP lifecycle, chat enqueue, and MQTT Intent are wired on separate tracks; S3/S4 path debt closed (`config`/`error` under `model/`; standalone CLI via `StandaloneChatService`).
- Gateway: existing gateway / runtime e2e that import `acowork_gateway::http` / `::mqtt` still compile during the transitional re-export window.
- `cargo clippy -p acowork-runtime --all-targets -- -D warnings` and `cargo clippy -p acowork-gateway --all-targets -- -D warnings` plus existing tests pass.
