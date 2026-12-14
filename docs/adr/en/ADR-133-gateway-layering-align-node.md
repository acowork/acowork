# ADR-133: Gateway Strict Layering Aligned with acowork-node / runtime

**Status**: Accepted (2026-12-14)
**Date**: 2026-12-14
**Decider**: Nicholas
**Prerequisites**:
- [ADR-132](./ADR-132-runtime-layering-align-node.md) (Runtime isomorphic layering)
- acowork-node four-layer landing and `run_node_layer_redline`
- [ADR-009](./ADR-009-gateway-workspace-isolation.md) (Gateway process/fs boundary — **orthogonal**; this ADR does not change its semantics)

---

## 1. Decision summary

**One line**: `acowork-gateway` adopts the **same names and rules** as `acowork-node` / `acowork-runtime`; HTTP / MQTT / CLI adapters go **only through `service`**, never straight into domain / stores / `GatewayState` fields.

Target tree:

```text
core/acowork-gateway/src/
  adapter/          # http · mqtt · cli · handlers · relay
  service/          # trait + DTO + Error
  middleware/
    domain/         # intent · lifecycle · app · vault · …
    common/         # util · rate · caches · stores
  model/            # config · error · pure types
  startup/          # former gateway/ composition root (crate-root `gateway` re-export may remain transitional)
```

Dependencies point inward only: `adapter → service ← domain → common → model`.

---

## 2. Relationship to ADR-132

| ADR-132 | This ADR |
|---------|----------|
| Runtime layering | **Same shape** on Gateway |
| §6 “no Gateway” | **This ADR authorizes** the Gateway migration |
| `run_runtime_layer_redline` | Add `run_gateway_layer_redline` |

ADR-009 fs and auth-scope red lines **remain independently enforced**; the layer red line does not replace them.

---

## 3. Layer responsibilities

### 3.1 `adapter/`

Protocol translation: HTTP / MQTT / CLI / relay edges. May construct domain impls at composition and inject `Arc<dyn Trait>`. **Must not** embed business rules or call `intent` / `lifecycle` / `vault` domain internals directly (end state); transitional red-line allows shrink only.

### 3.2 `service/`

One module per capability: trait + cross-boundary DTOs + Error. No axum, no MQTT frame types, no raw filesystem (unless a DTO already carries a judged path).

### 3.3 `middleware/domain/`

Implements service traits. No protocol types.

### 3.4 `middleware/common/`

Business-agnostic mechanisms and Gateway-owned stores/caches. Depends only on `model` (end state).

### 3.5 `model/`

Pure data and invariants (including former `config` / `error`).

### 3.6 `startup/`

Process phases and DI (former `gateway/`). Shrinks to wiring once dispatch lives in services.

---

## 4. Red lines

`run_gateway_layer_redline` in `dev/ci.sh` (in `run_all_redlines`), isomorphic to node/runtime; transitional allows only shrink.

---

## 5. Migration phases

| Phase | Content |
|-------|---------|
| S0 | This ADR + empty skeleton + red line on new dirs + debt list |
| S1 | `http`/`mqtt`/`cli`/`handlers`/`relay`→`adapter`; crate-root re-exports |
| S2 | Land services; clear adapter bypasses (done when adapters stop bypassing) |
| S3 | Business modules→`middleware/domain`; util/stores→`common`; config/error→`model`; `gateway`→`startup` |
| S4 | Drop transitional re-exports (after external API review); tighten red lines; update module-design / AGENTS |

Each phase may merge alone; **structure only — no business or wire-protocol semantics changes**.

---

## 6. Out of scope

- No Desktop changes; no new crate; no CQRS.
- No MQTT/HTTP wire-protocol semantics changes.
- No relaxation of ADR-009 fs isolation.
- Refactor PRs do not fix business smells (record in [gateway-layering-debt.md](../../plan/zh/gateway-layering-debt.md)).

---

## 7. Verification

- `./dev/ci.sh redlines` includes the gateway layer red line and passes.
- Existing gateway / runtime e2e that import `acowork_gateway::http` / `::mqtt` still compile during the transitional re-export window.
- `cargo clippy -p acowork-gateway --all-targets -- -D warnings` and existing tests pass.
