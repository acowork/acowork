# 40-external-runtime-protocol — Third-party agent glue (EGP + ARP-min)

> **Status**: Draft · **Chinese source of truth**: [设计文档 40](../zh/40-external-runtime-protocol.md)  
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

HTTP (v0): `/health`, `/profiles`, `/turn`. Gateway proxies `GET /api/agents/{id}/profiles`.

## Node spawn

`package_kind = "external"` in package `manifest.toml`, or an `engines/` directory → spawn `acowork-external-runtime serve`.

## Desktop

Registry in `externalUi.ts`: gate model/reasoning pickers; show vendor login card for `external_vendor_auth`. Prefer MQTT meta; fall back to `/profiles`.

## Phasing

- **v0**: schema + drivers (ACP real / others stub) + Node + Desktop degrade + MQTT T0. Exit: fake ACP conformance; second ACP id by Profile only.
- **v1**: per-engine validation cards (`detect` → turn → tools → cancel → caps honesty → login UX). Order: fake → dsh/hermes → codex → claude → …

CLI: `list-profiles` | `validate` | `detect` | `run-turn` | `serve` | `serve-fake-acp`.

## Change log

| Ver | Notes |
|---|---|
| v0.1 | Dual track, EGP, ARP-min, Orca coverage matrix (see Chinese doc) |
| v0.2 | MQTT meta track/engine_kind; Desktop ui_profile; `detect` CLI |
| v0.3 | Live validation cards (`live_vendor_turn` + Hermes ACP open verified) |
