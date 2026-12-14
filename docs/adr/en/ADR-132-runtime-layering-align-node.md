# ADR-132: Runtime Strict Layering Aligned with acowork-node

**Status**: Accepted (2026-12-12)
**Date**: 2026-12-12
**Decider**: Nicholas
**Prerequisites**:
- [ADR-040](./ADR-040-runtime-adapter-use-case-layer.md) (Runtime Adapter / UseCase trait layer — this ADR **absorbs its intent and supersedes the naming and directories**)
- acowork-node four-layer landing (`adapter` / `service` / `middleware/{domain,common}` / `model`) and `run_node_layer_redline`

> Chinese doc is source of truth; this English counterpart updates in the same commit.

---

## 1. Summary

**One line**: `acowork-runtime` adopts the **same names and dependency rules** as `acowork-node`; external edges reach business only through `service`, never by calling lower modules from CLI/HTTP/MQTT adapters.

Target tree:

```text
core/acowork-runtime/src/
  adapter/          # cli · http · mqtt
  service/          # trait + DTO + Error (former usecases abstractions)
  middleware/
    domain/         # per-capability atomic implementations
    common/         # business-agnostic shared mechanisms
  model/            # pure data + invariants
  startup/          # transitional composition root (like node's state/control)
```

Dependencies point inward only: `adapter → service ← domain → common → model`.

---

## 2. Relation to ADR-040

| ADR-040 | This ADR |
|---------|----------|
| `usecases/` trait layer | Renamed to **`service/`**, matching node |
| Adapters depend on traits, not lower modules | **Kept and enforced** (`run_runtime_layer_redline`) |
| `SessionControlService` shelved | **Must ship**; HTTP lifecycle via SessionControl; chat enqueue via SessionAction; MQTT Intent via InboundDispatch (split tracks, not one shared trait) |
| Phase 3 clippy lint (planned) | Landed as **ci.sh grep red lines** (same as node) |

ADR-040's "UseCase" concept merges into this layer's `service`. **Do not add new `usecases/` paths.** Existing docs that say usecase mean service.

---

## 3. Layer duties

### 3.1 `adapter/`

Protocol translation only. May construct domain impls at composition and inject `Arc<dyn Trait>`. Must not embed business rules or call domain internals from handlers.

### 3.2 `service/`

One module per capability: trait + boundary DTOs + Error. Depends only on `model` / peer `service`. No axum, MQTT, or filesystem.

### 3.3 `middleware/domain/`

Implements service traits; reads/writes model; calls `middleware/common`. No protocol types.

### 3.4 `middleware/common/`

Business-agnostic mechanisms. Depends only on `model`.

### 3.5 `model/`

Pure data and invariants. Must not import other crate-internal modules.

### 3.6 `startup/` (transitional)

Process phasing and DI. Shrinks to wiring as dispatch moves into services; red-line allow-lists tighten over phases.

---

## 4. Red lines

`run_runtime_layer_redline` in `dev/ci.sh` (in `run_all_redlines`) mirrors node:

| Layer | Allowed `crate::` |
|-------|-------------------|
| `model/` + `middleware/common/` | `model` only |
| `service/` | `model`, `service`, `middleware`, `adapter`, `startup` (transitional; `config`/`error` live under `model`, root paths no longer allowed) |
| `middleware/domain/` | `model`, `middleware`, `service`, `startup`, `adapter` (transitional) |
| `adapter/` | `adapter`, `service`, `model`, `middleware`, `startup` |
| Non-adapter layers above | No `axum::` / `tower::` (exempt after `#[cfg(test)]`) |

---

## 5. Migration phases (summary)

| Phase | Work |
|-------|------|
| S0 | This ADR + empty skeleton + red line on new dirs |
| S1 | `http/mqtt/cli`→`adapter`; `usecases`→`service` + impls→`domain` |
| S2 | Missing services (SessionControl first); clear adapter bypasses; MQTT catalog via service |
| S3 | Move top-level business modules into domain; extract common; pure types into model |
| S4 | Drop transitional re-exports; standalone via service; update AGENTS / module-design |

Each phase is independently mergeable; red lines only tighten.

---

## 6. Out of scope

- No Desktop changes. Gateway layering is [ADR-133](./ADR-133-gateway-layering-align-node.md) (this ADR’s original “no Gateway” is superseded there).
- No new crate, no CQRS.
- No MQTT/HTTP wire-protocol changes.
- S2 completes when adapters stop bypassing services; S3 finishes physical moves.

---

## 7. Verification

- `./dev/ci.sh redlines` includes the runtime layer red line and passes.
- `SessionControlService` / `SessionActionService` / `InboundDispatchService` have production impls; HTTP lifecycle, chat enqueue, and MQTT Intent are wired on separate tracks.
- S3/S4 path debt closed: `config`/`error` under `model/`; standalone CLI via `StandaloneChatService`.
- `cargo clippy -p acowork-runtime --all-targets -- -D warnings` and existing runtime tests pass.
