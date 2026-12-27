# 40-external-runtime-protocol — Third-party agent glue (EGP + ARP-min)

> **Status**: Wave 0–2 closed · Wave 3.0–3.2b/c done (ship gate + P1 Beta + install/login UX); W3.3: **opencode** verified, others wait login/CLI · **Chinese source of truth**: [设计文档 40](../zh/40-external-runtime-protocol.md) · Ship plan: [external-runtime-ship-plan.md](../../plan/zh/external-runtime-ship-plan.md)  

> **Builtin track**: [design 30](../../zh/30-runtime-protocol-and-pluggable-engine.md) (REQ-01~04 apply **only** to `acowork-runtime`).

## Dual track

| | Builtin | External |
|---|---|---|
| Binary | `acowork-runtime` | `acowork-external-runtime` |
| Engine contract | EIP / full ARP | EGP = Transport Driver + Engine Profile |
| Credentials | Host LLM proxy; zero engine keys | Vendor login allowed |
| Desktop | No `engine_kind` interaction forks | Controlled `ui_profile` + capabilities degrade |

## EGP (config-first)

- **New vendor with an existing transport** → add/edit Profile under `engines/<id>/` (no rebuild).
- **New wire protocol** → new Driver in `acowork-external-runtime` (rebuild).
- Frozen transports (v0): `acp`, `codex_app_server`, `claude_stream_json`, `pi_rpc`.
- Registered `ui.profile` ids: `external_standard` | `external_vendor_auth` | `external_provider_approval`.

## ARP-min (external → platform)

T0 bootstrap: retained `status` / `meta` / `http_endpoint` + LWT.  
`AgentMeta` carries `track=external`, `engine_kind`, `ui_profile`, `capabilities_json`.

HTTP (v0): `/health`, `/profiles`, `/turn`, `/vendor-cli/{ensure,repair-path,login}`.  
Gateway proxies those under `/api/agents/{id}/…`. CLI ops run on the **Runtime host Node** (not Desktop); Desktop chooses local launch vs remote copy/guide by comparing `node_id`.

## Runtime Binding (instance-level; bot ≠ engine)

Bot packages own **role** identity. Which binary runs them is an **instance** preference:

| Layer | Content |
|---|---|
| `.bot` | Role / prompts / skills; `package_kind` / package `engines/` = **default** only |
| `RuntimeBinding` | `{ track: builtin\|external, profile_id?: string }` at `{work_dir}/config/runtime_binding.json` |
| Profiles | Platform catalog `acowork-external-runtime/engines/*` |

Rules: builtin and external are equal targets; binding is process-wide (not per-session); **cold switch only** (409 when any turn in flight); external still supports multi-session concurrent turns.

API: `GET/PUT /api/agents/{id}/runtime-binding` (Gateway orchestrates stop→write→start; Node owns the file + busy probe). Plan: [runtime-binding.md](../../plan/zh/runtime-binding.md).

## Node spawn

Effective binding (instance file → package default) → `acowork-runtime` or `acowork-external-runtime serve --profile <id>`.

## Desktop

Registry in `externalUi.ts`: gate model/reasoning pickers; show vendor login card for `external_vendor_auth`. Prefer MQTT meta; fall back to `/profiles`. Setup → Runtime picker for cold binding changes (busy copy when turns in flight).

## Phasing

- **v0**: schema + four live transports + Node binding spawn + Desktop degrade/picker + MQTT T0. Exit: fake conformance; second ACP id by Profile only.
- **v1**: per-engine validation cards (`detect` → turn → tools → cancel → caps honesty → login UX). Order: fake → dsh/hermes → codex → claude → …

CLI: `list-profiles` | `validate` | `detect` | `run-turn` | `serve` | `serve-fake-*`.

## Change log

| Ver | Notes |
|---|---|
| v0.1 | Dual track, EGP, ARP-min, Orca coverage matrix (see Chinese doc) |
| v0.2 | MQTT meta track/engine_kind; Desktop ui_profile; `detect` CLI |
| v0.3 | Live validation cards; four transports; **RuntimeBinding** (instance cold switch) |
