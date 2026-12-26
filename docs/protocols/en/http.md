# HTTP Protocol

> Gateway exposes a REST API at `127.0.0.1:19876` (default). Built on Axum.
> For detailed route aggregation see source: [`core/acowork-gateway/src/http/routes.rs`](../../../core/acowork-gateway/src/http/routes.rs)
>
> **After ADR-033 + ADR-034**: Gateway is the **single entry point** for all HTTP requests; Runtime no longer directly serves clients.
> Data requests are **reverse-proxied** by Gateway to Runtime over localhost HTTP; event triggering, command push, and real-time streaming all go over [MQTT](./mqtt.md).

---

## Table of Contents

- [1. Basic Conventions](#1-basic-conventions)
- [2. Communication Flow](#2-communication-flow)
- [3. API Category Overview](#3-api-category-overview)
- [4. Gateway Native Endpoints (do not require Runtime online)](#4-gateway-native-endpoints-do-not-require-runtime-online)
  - [4.1 System & Health](#41-system--health)
  - [4.2 Bot Package Management](#42-agent-package-management)
  - [4.3 Bot Lifecycle Control](#43-agent-lifecycle-control)
  - [4.4 Avatar / Manifest Resources](#44-avatar--manifest-resources)
  - [4.5 LLM Providers & Models](#45-llm-providers--models)
  - [4.6 MCP Catalog](#46-mcp-catalog)
  - [4.7 Embedding Models](#47-embedding-models)
  - [4.8 Users & User-level Avatars](#48-users--user-level-avatars)
  - [4.9 Cron Scheduled Tasks](#49-cron-scheduled-tasks)
  - [4.10 Skills](#410-skills)
  - [4.11 Debug & Developer Tools](#411-debug--developer-tools)
  - [4.12 Remote File System Browsing](#412-remote-file-system-browsing)
  - [4.13 Global Resource Snapshot (Runtime active pull entry)](#413-global-resource-snapshot-runtime-active-pull-entry)
  - [4.17 Chat execution-block projection read (ADR-106 D5/D9/D10)](#417-chat-execution-block-projection-read-adr-106-d5d9d10)
- [5. Gateway → Runtime Reverse Proxy (requires Runtime online)](#5-gateway--runtime-reverse-proxy-requires-runtime-online)
  - [5.1 Bot Runtime Configuration](#51-agent-runtime-configuration)
  - [5.2 Session Read-Only Queries](#52-session-read-only-queries)
  - [5.3 Attachments](#53-attachments)
    - [5.3.1 `POST /sessions/{sid}/files`](#531-post-sessionssidfiles)
    - [5.3.2 `GET /files/{document_id}`](#532-get-filesdocument_id)
    - [5.3.3 `attached_items` in message entries](#533-attached_items-in-message-entries)
  - [5.4 Memory](#54-memory)
    - [5.4.1 Service-direct prefix `/api/memory/*` (ADR-101)](#541-service-direct-prefix-apimemoryadr-100)
  - [5.5 Workspace](#55-workspace)
  - [5.6 Session Control Plane (ADR-076 §Decision 4)](#56-session-control-plane-adr-076-decision-4)
    - [5.6.1 Lifecycle (first batch)](#561-lifecycle-first-batch)
    - [5.6.2 Session actions (second batch)](#562-session-actions-second-batch)
    - [5.6.3 Tool narrowing: per-session over per-bot](#563-tool-narrowing-per-session-over-per-agent)
  - [5.7 Round Projection Read (ADR-106 D4)](#57-round-projection-read-adr-106-d4)
- [6. Static File Service (direct streaming of raw bytes)](#6-static-file-service-direct-streaming-of-raw-bytes)
- [7. MQTT Responsibility Boundary (ADR-076 §Decision 4)](#7-mqtt-responsibility-boundary-adr-076-decision-4)
- [8. Common Error Codes](#8-common-error-codes)
- [9. Typical Request Examples](#9-typical-request-examples)
- [10. Notes](#10-notes)

---

## 1. Basic Conventions

- **Base URL**: `http://127.0.0.1:19876` (adjustable via `[http]` section in `gateway.toml`)
- **Content-Type**: `application/json; charset=utf-8`
- **Authentication**: when `[http].auth_enabled = true`, all `/api/*` requests must carry `Authorization: Bearer <token>`, token file located at `<data_dir>/http_token`.
- **Error format**: `{ "error": "..." }` + corresponding HTTP status code
- **List envelope (every list endpoint of `/api/pm` and `/api/doc`)**: returns
  `acowork_core::list_page::ListPage<T>`:
  `{ "items": [...], "total": N, "offset": 0, "limit": 50, "returned": 50, "has_more": true }`.
  Request side carries `limit` (default 50, capped at 200 — **there is no "omit it and get everything"**)
  + `offset` (default 0), and the filter / sort / group parameters: the task list takes `q`,
  `statuses` / `priorities` / `task_types` / `assignees` (comma-separated multi-select),
  `sort` + `order` (`asc|desc`), `group_by`; with `with_subtasks=true`, `limit`/`offset` count
  **column roots** and each root brings its whole subtree. The frontend renders, it does not filter.
  Full PM field set: [design 21 §5](../../design/zh/21-pm-project-management.md) (zh).
  (Old endpoints returned a bare array; they now return the envelope — a breaking change: read `items`.)
- **Streaming event channel (MQTT)**: chat event streaming no longer uses WebSocket; clients subscribe to MQTT topic `chat/stream/{session_id}` (Desktop App subscribes via its Tauri backend MQTT client).
- **Command / write channel (HTTP)**: user-initiated session control (create, open, close, delete, visibility, workspace, config, send message, stop, continue, approvals, Q&A, tool narrowing) goes over the authenticated HTTP API — Gateway token auth plus the reverse proxy's injected `x-user-id`, verified against session ownership by the Runtime. See [§5.6](#56-session-control-plane-adr-076-decision-4). (ADR-033/034 had moved these to MQTT; ADR-076 §Decision 4 moved them back, because an MQTT control message carries no identity.)
- **Global resource active pull (HTTP)**: Runtime, after mqtt client + available_cache are ready (phase_a), actively `GET /api/global-resources` and performs a **503 retry loop** (30s total budget) as a **fallback to avoid retained-delivery race** alongside MQTT retained push. Shares the same `AvailableResourceCache::update_from_mqtt` processing path; 503 semantics detailed in [§4.13](#413-global-resource-snapshot-runtime-active-pull-entry).

---

## 2. Communication Flow

```mermaid
sequenceDiagram
    autonumber
    participant C as Client (Desktop App / CLI)
    participant G as Gateway (Axum)
    participant B as rumqttd Broker
    participant RT as Agent Runtime (MQTT client + localhost HTTP)

    C->>G: HTTP request + Bearer Token
    G->>G: auth / path parsing

    alt Gateway native handling
        G-->>C: 200 + JSON (no Runtime dependency)
    else Gateway → Runtime reverse proxy
        G->>RT: HTTP reverse proxy → Runtime localhost HTTP (127.0.0.1:random)
        RT-->>G: JSON / bytes
        G-->>C: 200 + JSON (verbatim passthrough)
    else Static files (Gateway returns raw byte stream)
        G-->>C: 200 + raw bytes (HTML / images / videos)
    else User commands / streaming events (moved to MQTT)
        C->>B: PUB acowork/agents/{id}/sessions/control/{cmd}
        B-->>RT: control/{cmd}
        RT-->>B: PUB chunk / tool_call / done
        B-->>C: subscribed to chat/stream/{session_id} receives events
    end
```

**Architecture highlights**:

| Category | Handler | Runtime online required? |
|---|---|---|
| Gateway native | Gateway single‑point processing | **No** |
| Gateway → Runtime reverse proxy | Gateway passthrough to Runtime localhost HTTP | **Yes** (503 if offline) |
| Gateway → memory-service reverse proxy (ADR-101) | Gateway passthrough to `acowork-memory` `127.0.0.1:18084` | **No** (Runtime is not involved in the memory surface at all; the service is kept alive by the Gateway supervisor, 503 while it is not ready) |
| Static files | Gateway reads disk and returns byte stream | **No** (only file existence required) |
| MQTT commands / streaming | rumqttd Broker relay | Yes (Runtime responds via MQTT subscription) |
| Global resource active pull (`GET /api/global-resources`) | Gateway single‑point responds to Runtime active pull | **No** (see [§4.13](#413-global-resource-snapshot-runtime-active-pull-entry)) |

Gateway **does not persist business data**: Skill, Bot runtime config, Session state, etc. are stored in Runtime local files / SQLite; since ADR-101 memory belongs to a separate process, `acowork-memory` (one database per bot instance — Gateway only supervises its lifecycle and reverse-proxies it). Gateway pulls snapshots or passthrough requests via HTTP reverse proxy, while commands / writes go through MQTT control topics.

---

## 3. API Category Overview

| Category | Count | Handler | Runtime dependency |
|---|---|---|---|
| **A. Gateway native** | ~50 | Gateway local storage / Vault / process management | No |
| **B. Gateway → Runtime reverse proxy** | ~25 | Passthrough to Runtime localhost HTTP | **Yes** |
| **C. Static files** | 2 path patterns | Gateway directly `fs::read` streaming return | No |
| **D. MQTT commands / streaming** (HTTP endpoints removed) | — | rumqttd Broker | Yes |

Source mapping:

| Category | Gateway implementation modules |
|---|---|
| A | [`agents.rs`](../../../core/acowork-gateway/src/http/agents.rs), [`provider_api.rs`](../../../core/acowork-gateway/src/http/provider_api.rs), [`models_api.rs`](../../../core/acowork-gateway/src/http/models_api.rs), [`mcp_catalog_api.rs`](../../../core/acowork-gateway/src/http/mcp_catalog_api.rs), [`embedding_api.rs`](../../../core/acowork-gateway/src/http/embedding_api.rs), [`users_api.rs`](../../../core/acowork-gateway/src/http/users_api.rs), [`cron_api.rs`](../../../core/acowork-gateway/src/http/cron_api.rs), [`skills_api.rs`](../../../core/acowork-gateway/src/http/skills_api.rs), [`config_api.rs`](../../../core/acowork-gateway/src/http/config_api.rs), [`fs_browse.rs`](../../../core/acowork-gateway/src/http/fs_browse.rs), [`debug_mqtt.rs`](../../../core/acowork-gateway/src/http/debug_mqtt.rs), [`publish_api.rs`](../../../core/acowork-gateway/src/http/publish_api.rs), [`global_resources_api.rs`](../../../core/acowork-gateway/src/http/global_resources_api.rs), [`intent_api.rs`](../../../core/acowork-gateway/src/http/intent_api.rs), [`chat_blocks.rs`](../../../core/acowork-gateway/src/http/chat_blocks.rs) (no Runtime dependency on a cache hit; only misses go to the source — see §4.17) |
| B | [`proxy.rs`](../../../core/acowork-gateway/src/http/proxy.rs) (ADR-033 Phase 2 + ADR-034 Phase 3) |
| C | [`workspaces.rs`](../../../core/acowork-gateway/src/http/workspaces.rs) (static resource part only) |

---

## 4. Gateway Native Endpoints (do not require Runtime online)

Gateway handles these directly, without needing the Runtime subprocess online. Covers: system health, Bot package management, LLM Provider / Models global resources, MCP catalog, embedding models, user profiles, Cron, Skills, debug tools.

### 4.1 System & Health

| Method | Path | Purpose |
|---|---|---|
| GET | `/health` | Health check (no auth), includes IPC (MQTT) / CronStore / disk space |
| GET | `/api/status` | System status: version, running Bot count, memory usage; `account_state` (account-system first-boot state, ADR-114) + `user_service_reported` (whether the user service has published its `/health` snapshot yet: while it is `false`, `account_state` is the fail-CLOSED default `uninitialized`, which means "not probed yet" rather than "no administrator" — a client must wait instead of rendering the first-boot setup form) + `registration_open` (whether non-admins may create accounts, always `false` while the account system is off); `memory_service` (memory service availability, ADR-101); `platform_token` (the platform of the machine the Gateway sits on, e.g. `macos-aarch64`: a hosted app is downloaded, unpacked and spawned by the Gateway, so this is exactly the value the install gate's `platform_unsupported` compares against, and the Desktop's gallery badge is decided by it — ADR-116 §6); if `mqtt.auth_enabled` is enabled, additionally returns `mqtt_username` / `mqtt_password` (Desktop MQTT credential delivery, ADR-055 Phase 5a); `remote_origin` (whether this request landed on the remote-origin listener, i.e. arrived over the relay — a fact the Gateway observed about the connection, which the client uses to decide whether its local Node rides `/node-tunnel`, ADR-134). **Readable without authentication** |
| GET | `/api/config` | Read Gateway configuration |
| PUT | `/api/config` | Update log level, log rotation, idle_timeout, default provider/model, HF mirror, etc. |
| DELETE | `/api/logs` | Clear logs |
| GET | `/api/agents/{id}/lsp-endpoint` | LSP Relay endpoint (node-local, ADR-055 §6.7): resolves the relay base URL (`endpoint`/`ready` fields) for the hosting Node per bot, for Desktop / Runtime to connect directly |

### 4.2 Bot Package Management

Package-level CRUD and publishing. Packages are installed to `<packages_dir>`, and Gateway maintains a manifest in `installed_agents`.

> `<packages_dir>` defaults to `<node_home>/packages` (`ACOWORK_NODE_HOME` env → `$HOME/.acowork/acowork-node` → `./.acowork-node`), giving local and standalone Node services the same layout. File operations actually execute on the Node side; Gateway only exposes the HTTP API and maintains the manifest. See [ADR-055 §6.11 / §6.20](../adr/zh/ADR-055-remote-runtime-node-topology.md) and [runbook `single-machine-remote-topology.md`](../runbooks/single-machine-remote-topology.md).

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/agents` | List all installed Bots (including status, avatar, mqtt_online, etc.) |
| GET | `/api/agents/health` | Fleet-wide process liveness table (`{"running":[instance_id…]}`): the Gateway asks each node once (`GET /node/agents/health`, answered from the node's own process table) and merges the answers; the visibility filter is the same as `/api/agents`. Lets the Desktop re-check liveness in one call on MQTT `online=false` instead of probing `/api/agents/{id}/health` per agent (each of which is a Gateway→Node tunnel stream) |
| GET | `/api/agents/{id}` | Bot details (manifest, installed/connected/dev_mode, etc.) |
| DELETE | `/api/agents/{id}` | Uninstall Bot |
| POST | `/api/agents/install` | Install `.bot` package (multipart: `package` + **required** `node_id`; ADR-113) |
| POST | `/api/agents/{id}/clone` | Clone Bot (skeleton or full) |
| POST | `/api/agents/{id}/publish/prepare` | Prepare packaging (validation, cleanup) |
| POST | `/api/agents/{id}/publish/build` | Build `.bot` package |
| POST | `/api/agents/{id}/publish/export` | Export package to target path |
| POST | `/api/agents/{id}/publish/install-locally` | Install a build artifact; the JSON body's `node_id` is **required** (ADR-113 — "locally" describes where the artifact came from, not a default target on this machine) |
| GET | `/api/packages/{agent_id}/download` | Download `.bot` package (Node install pull path); when auth enabled, validates `X-ACowork-Node-Token` (ADR-055 Phase 5a): missing/mismatch → 401/403 |

> **ADR-113 contract**: `POST /api/agents/install`, `POST /api/agents/ensure` and `POST /api/agents/{id}/publish/install-locally` all require an explicit `node_id`. The Gateway **does not** infer a default from its own hostname, a launcher marker, or `local_node.json`; a missing/blank value → `400 missing required field: 'node_id'`. Callers select a usable node from `GET /api/nodes` (`online` + `control_ready !== false` + `can_manage !== false`); the final readiness gate remains the Gateway's `ensure_node_ready()` (structured `dependency_not_ready`). Having no usable node is a legitimate empty state, not a 409.

`GET /api/nodes` → `control_ready` is **tri-state**: `true` / `false` when a bootstrap readiness registry is wired, and the field is **omitted** when there is none (MQTT disabled / minimal server). Omission means "readiness unknown", matching a pre-ADR-113 Gateway, because `ensure_node_ready()` is fail-open in that configuration. Clients must not coerce an absent value to `false`.

### 4.3 Bot Lifecycle Control

Subprocess-level control: start / stop / restart-debug / model provider probing.
**Model/provider switching** is done via MQTT `sessions/control/model_switch`, not HTTP.

| Method | Path | Purpose |
|---|---|---|
| POST | `/api/agents/{id}/start` | Start Bot Runtime subprocess |
| POST | `/api/agents/{id}/stop` | Stop Bot |
| POST | `/api/agents/{id}/restart-debug` | Restart in debug mode (enables Debug channel) |
| GET | `/api/agents/{id}/model` | Currently used model / provider (Gateway derives from manifest) |

### 4.4 Avatar / Manifest Resources

Gateway caches avatar resources (readable even when Bot is stopped); synchronized via MQTT `AgentHello`.

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/agents/{id}/avatar` | Retrieve built‑in avatar image from Bot package |
| POST | `/api/agents/{id}/manifest/avatar` | Upload/update manifest avatar |
| POST | `/api/agents/{id}/manifest/file` | Upload manifest resource file |
| GET | `/api/agents/{id}/manifest/avatar-assets` | List manifest avatar resources |
| GET | `/api/agents/{id}/avatar-file` | Retrieve avatar resource file |
| DELETE | `/api/agents/{id}/avatar-file` | Delete avatar resource |
| GET | `/api/agents/{id}/avatar-config` | Retrieve avatar runtime config (Gateway cache) |
| PUT | `/api/agents/{id}/avatar-config` | Update avatar config (takes effect only when Bot is stopped) |

### 4.5 LLM Providers & Models

Global LLM resources. API keys are encrypted and stored in Gateway Vault; configuration (base_url / models / model_capabilities) stored in `provider_list.json`.

**Ownership (public / private)**: every provider row and every API key may carry an owning
account; no owner = public, visible to all accounts and managed by an administrator. **A new
row is private by default** and its owner is whoever created it — an administrator included:
sharing is an explicit choice, not a privilege of the role. Only an administrator may pass
`shared: true` to put a new row in the public space (a plain account passing it → 403; an
existing row keeps its owner, a rewrite can never hand one over). A plain account may only
define its own (private) providers and may attach its own key to a public provider (`POST`),
but cannot rewrite a public row (`PUT` / `DELETE` → 403). A new private row's key belongs to
the same owner as the row — otherwise the public key space leaks the private row's id. Provider
ids are globally unique — a collision returns 409 and the UI asks for another id.
`GET /api/providers` and `GET /api/models` filter by caller; the `owner_user_id` in the
response drives the Public / Mine cards in Settings. Private keys reach only that account's own
agents, through `acowork/agents/{instance_id}/providers` (see the MQTT protocol).

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/providers` | List Providers (API key masked) |
| POST | `/api/providers` | Add new Provider (key + config) |
| DELETE | `/api/providers/{provider}` | Delete Provider |
| PUT | `/api/providers/{provider}` | Update Provider (key / config) |
| GET | `/api/models` | Models from all Providers (including local ollama / lmstudio) |
| GET | `/api/models/{provider}` | Models from a single Provider |
| POST | `/api/models/discover` | Discover models from custom base URL (OpenAI-compatible) |

### 4.6 MCP Catalog

Global MCP server catalog (shared registry similar to Providers, including credentials).

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/mcp-catalog` | List all MCP catalog entries (env fields masked) |
| PUT | `/api/mcp-catalog` | Replace catalog entirely |
| POST | `/api/mcp-catalog` | Add one entry |
| DELETE | `/api/mcp-catalog/{name}` | Delete entry |
| POST | `/api/mcp-catalog/probe` | Health probe (probe new config) |
| POST | `/api/mcp-catalog/{name}/probe` | Health probe (probe existing entry) |

### 4.7 Embedding Models

Embedding sidecar managed by Gateway (ONNX Runtime).

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/embedding-models` | List available embedding models and status |
| POST | `/api/embedding-models/test` | Probe model connectivity |
| POST | `/api/embedding-models/{id}/download` | Trigger model download |
| POST | `/api/embedding-models/{id}/select` | Switch current model |
| GET | `/api/embedding-models/{id}/status` | Download / load status |
| DELETE | `/api/embedding-models/{id}` | Delete downloaded model |
| GET | `/api/embedding-models/migration-progress` | Overall progress of embedding dimension migration |
| POST | `/api/embedding-models/{id}/start-migration` | Start migration |

### 4.8 Users & User-level Avatars

Global user profiles (independent of Bots).

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/users` | List user profiles |
| POST | `/api/users` | Create user profile |
| PUT | `/api/users/{user_id}` | Update user profile |
| POST | `/api/users/{user_id}/activate` | Activate user |
| GET | `/api/user/avatar-config` | Avatar config for currently active user |
| PUT | `/api/user/avatar-config` | Update avatar config |
| GET | `/api/user/avatar-assets` | List available avatar assets |
| GET | `/api/user/avatar-file` | Retrieve avatar file |
| POST | `/api/user/avatar-file` | Upload avatar file |
| DELETE | `/api/user/avatar-file` | Delete avatar file |

### 4.9 Cron Scheduled Tasks

Cron is managed by Gateway itself (persisted in SQLite).

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/agents/{id}/cron` | List Bot's scheduled tasks |
| POST | `/api/agents/{id}/cron` | Register new scheduled task (schedule + action + params) |
| DELETE | `/api/agents/{id}/cron/{cron_id}` | Delete scheduled task |

### 4.10 Skills

Skills are read from the `skills/` directory of an installed package.

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/agents/{id}/skills` | List skills |
| GET | `/api/agents/{id}/skills/{name}` | Skill details (SKILL.md parsing) |
| GET | `/api/agents/{id}/skills/{name}/history` | Skill execution history |
| POST | `/api/agents/{id}/skills/import` | Import skill ZIP (multipart) |

### 4.11 Debug & Developer Tools

Only exposed on localhost; must not be exposed to the network.

| Method | Path | Purpose |
|---|---|---|
| POST | `/api/debug/mqtt/shutdown` | Request broker thread exit (manual debugging only) |
| POST | `/api/debug/mqtt/start` | Restart broker thread |

### 4.12 Remote File System Browsing

Used only when a remote Desktop connects to a remote Gateway (not needed for local Tauri scenarios).

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/fs/browse` | Remotely browse server file system (directory listing only, no content reading) |

### 4.13 Global Resource Snapshot (Runtime active pull entry)

> **Implementation**: [`core/acowork-gateway/src/http/global_resources_api.rs`](../../../core/acowork-gateway/src/http/global_resources_api.rs)
> **Builders**: [`core/acowork-gateway/src/mqtt/global_resources_builders.rs`](../../../core/acowork-gateway/src/mqtt/global_resources_builders.rs)
> (HTTP and MQTT retained share the same set of `build_available_*` functions, zero field‑mapping boilerplate)
> **Runtime consumption**: [`core/acowork-runtime/src/startup/global_resources_pull.rs`](../../../core/acowork-runtime/src/startup/global_resources_pull.rs)

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/global-resources` | One‑shot pull of the latest snapshot of 6 global resource topics; Runtime calls once during phase_a |

**Why this endpoint is needed (fix for Bug B)**

Bug B: after clearing `.acowork` and going through onboarding again, the first chat with the system bot reported "unexpected error", while subsequent chats worked. Root cause:

1. Gateway immediately published an empty `AvailableProviders` (`provider_count=0, api_key_lengths=[]`) right after vault unlock but before any provider was added.
2. system bot started ~150 ms later, subscribed to `acowork/global/providers`, received retained → cached empty snapshot.
3. Desktop took ~19s to complete onboarding and add a provider; Gateway republished the new snapshot with keys.
4. But rumqttd's retained delivery **only delivers new values to subscribers that have not seen the old value** — Runtime that already cached the empty snapshot would not receive the update, and the session's provider=empty became permanently fixed, requiring manual `model_switch` to recover.

**Fix**: Runtime, after mqtt client + available_cache are ready (phase_a), **actively** `GET /api/global-resources` once, decodes each topic's base64 bytes and feeds them directly to [`AvailableResourceCache::update_from_mqtt`](../../../core/acowork-runtime/src/mqtt/available_cache.rs) — **exactly the same processing path** as MQTT retained push. Version validation, stale retained rejection, and ADR-059 §5.3 generation switch logic are all reused; Gateway does not need to maintain a second update pipeline for HTTP.

**Why it does not require Runtime online**

Gateway itself is the authoritative owner of global resources (Vault + resource_cache + embed_process + BootstrapOrchestrator); this endpoint does not depend on Runtime being online. However, Gateway's own bootstrap phase (Vault unlocking / provider onboarding incomplete) means global resources are **not yet finalized** — in that case it returns `503 + Retry-After` (see error codes below), **not** `200 + empty data`: "resources not ready" and "zero resources" are two completely different semantics. An empty snapshot would cause Runtime to cache "nothing" as "there is nothing", and subsequent sessions would always start with an empty provider list. See also `GET /api/bootstrap` for the overall Gateway bootstrap state.

**Two‑channel protocol分工**

| Channel | Role | Notes |
|---|---|---|
| **MQTT retained** (`acowork/global/*`) | **primary** — real‑time incremental pushes | Connected Runtimes receive automatically; `Notify` triggers republish |
| **`GET /api/global-resources`** (this endpoint) | **active pull** — startup fallback against retained‑delivery race | Called once per startup; does not rely on retained push timing |

Both channels share the same `update_from_mqtt` processing path ([`AvailableResourceCache::update_from_mqtt`](../../../core/acowork-runtime/src/mqtt/available_cache.rs)), with zero special handling on the Runtime side.

**Response**

```json
{
  "instance_id": "instance-abc-123",
  "topics": {
    "acowork/global/providers":        "CgcKBXNrLXYx...",
    "acowork/global/mcps":             "CggKBmFkbWlu...",
    "acowork/global/embedding_models": "CggK...",
    "acowork/global/user_profile":     "CggK...",
    "acowork/global/bootstrap":        "CggK..."
  }
}
```

| Field | Type | Description |
|---|---|---|
| `instance_id` | `string` | ADR-059 §5.3 Gateway generation id, same source as `acowork/global/bootstrap` retained and `GET /api/bootstrap` |
| `topics` | `BTreeMap<string, string>` | sorted map (ensures deterministic response, easy diff testing); value is base64‑encoded `DataEnvelope` protobuf bytes, **semantically identical** to the MQTT retained topic payload of the same name |

`topics` covers 6 global resource topics:

| JSON key | MQTT topic | protobuf payload |
|---|---|---|
| `acowork/global/providers` | `acowork/global/providers` | `AvailableProviders` |
| `acowork/global/mcps` | `acowork/global/mcps` | `AvailableMcps` |
| `acowork/global/embedding_models` | `acowork/global/embedding_models` | `AvailableEmbeddingModels` |
| `acowork/global/user_profile` | `acowork/global/user_profile` | `AvailableUsers` (ADR-042) |
| `acowork/global/bootstrap` | `acowork/global/bootstrap` | `BootstrapState` (ADR-059) |

**Runtime consumption**

1. base64‑decode each `topics[k]` → bytes.
2. Call `cache.update_from_mqtt(topic, &bytes)` (the key `k` already includes the full topic name, so it goes through the same deserialization + version validation + generation switch logic as MQTT retained).
3. Compare `instance_id` with local `cache.bootstrap_instance_id()`:
   - Equal → no action.
   - Not equal → first clear all old snapshots (providers / mcps / embedding_models / lsps / user_profile / bootstrap), then apply new snapshots. `bootstrap_state`'s `update_from_mqtt` also triggers its own generation switch logic (double safeguard).

**Retry loop (Bug B fix v3)**

Runtime performs a retry loop on `503` ([`pull_global_resources_from_gateway`](../../../core/acowork-runtime/src/startup/global_resources_pull.rs)):

| Gateway phase | HTTP | `Retry-After` | Runtime behaviour |
|---|---|---|---|
| `Booting` / `Unspecified` | `503` | `2`s | sleep 2s and retry |
| `Failed` | `503` | `10`s | sleep 10s and retry |
| `ShuttingDown` | `503` | `-1` (sentinel) | **abort pull**, rely only on MQTT retained |
| `Ready` / `Degraded` | `200` | N/A | apply snapshot, loop ends |

Loop boundaries ([`global_resources_pull.rs`](../../../core/acowork-runtime/src/startup/global_resources_pull.rs)):

- Total budget `PULL_MAX_DURATION = 30s`: on timeout, abandon and Phase A does not block (still uses whatever MQTT retained delivered).
- **`503` never writes to cache** (never‑poison): existing snapshot (e.g., from MQTT retained just delivered) will not be overwritten by "not ready" data — this is a key correctness invariant.
- No hint / connection errors / 5xx (non‑503) → linear backoff (500ms initial, capped at 5s).
- 4xx (non‑503) / JSON parse failure → Fatal, abandon immediately (retry won't help).

**Why not expand the 6 protobuf structures as embedded JSON**

The types generated by prost do **not** have `serde::Serialize/Deserialize` derives by default. Expanding them as embedded JSON would require:

1. Adding `#[derive(serde::Serialize, Deserialize)]` to all messages in `mqtt_payload.proto`;
2. Resolving the subtle serde handling of `oneof payload { ... }` with `#[serde(flatten)]` / tagging;
3. Writing a bunch of conversion code like `AvailableProviders → ProviderEntry` on the Gateway side.

This is costly, error‑prone, and would make the two channels (HTTP/MQTT) wire formats **inconsistent**: future protobuf field additions would break the HTTP contract, and the Runtime would need two separate parsing paths.

Encoding protobuf bytes as base64 keeps the two channels **wire‑format identical**, with zero special handling on the Runtime side. Typical snapshot total < 5 KB, base64 overhead is negligible.

**Error codes**

| Status | Condition | `Retry-After` | Description |
|---|---|---|---|
| `200` | `BootstrapPhase::Ready` / `Degraded` | N/A | Full `GlobalResourcesView`; `topics` may be empty map (**zero resources is a valid state**) |
| `503` | `Booting` / `Unspecified` (orchestrator not attached) | `2`s | Resources not yet finalised, retry later |
| `503` | `Failed` | `10`s | Bootstrap failed, long backoff retry |
| `503` | `ShuttingDown` | `-1` (sentinel) | **Do not retry**, abandon pull |
| `401` | Bearer token missing or invalid | N/A | when `[http].auth_enabled = true` |

`503` body is uniformly `NotReadyView`: `{instance_id, phase, phase_detail, retry_after_seconds, error}` (`retry_after_seconds` same value as header, dual‑channel redundancy; client may use either).

Runtime consumption rule: `503` **does not update local cache**, backs off per `Retry-After`; `200` is always authoritative snapshot (empty `instance_id` / empty `topics` are treated as normal snapshots — empty resources are valid, not unready).

---

### 4.16 Internal service-to-service endpoints (acowork-pm / acowork-runtime → Gateway, Intent dispatch surface)

> **Implementation**: [`core/acowork-gateway/src/http/intent_api.rs`](../../../core/acowork-gateway/src/http/intent_api.rs).
> This section covers the endpoints acowork-pm calls (§4.16.1–§4.16.3) and the acceptance receipt acowork-runtime
> calls (§4.16.4); the rest of `/api/intents/*` is the Gateway↔Runtime / frontend chat surface whose contract is
> owned by Design 27 §4.5's field table and is not duplicated here. Auth is the internal-service boundary (node
> token, same as `/api/intents/project-group`): in §4.16.1–§4.16.3 PM acts as the project owner from its own
> domain data and the Gateway does not re-validate `owner`; the §4.16.4 reporter is verified per D4 attribution,
> and only the mailbox's recorded target may speak for a message.

#### 4.16.1 `POST /api/intents/task-dispatch`

Dispatches a PM task into its project group chat and wakes the target bot's execution session (Design 27 §5.4.2). Request body:

| Field | Required | Description |
|---|---|---|
| `project_id` / `task_id` | yes | Task coordinates; `conversation_id` is minted by the Gateway via the `task:{project}:{task}` constant helper |
| `target_agent` | yes | Target bot instance id (ADR-073 UUID) |
| `owner` | yes | Dispatching human (project owner) — the chat row's `from` |
| `title` | no | Task title (used when ensuring the group chat) |
| `message` | yes | **Human text** (title + description): goes to the group-chat row body and the envelope's `params.message` |
| `assignment_brief` | no | **High-trust envelope field** (the claim→work→submit playbook): enters only the Runtime execution session's system block, never any chat surface; bot-sourced params carrying this key are stripped by the Gateway at the edge (ADR-102) |
| `chat_session_id` | no | Project group chat; ensured idempotently when absent |
| `message_id` | no | **Caller-supplied dispatch generation identity.** The PM scanner persists one before the first attempt and replays it on every retry → the chat row dedupes on `meta.message_id` and the mailbox budget dedupes on the same id (one charge per generation). Absent → the Gateway mints one (one row per call, no retry idempotency) |

The envelope `kind` is always stamped `pm_task` (human input, keyed routing, Chat Router bypassed). The response is always 200 + JSON (a failed delivery is not an HTTP error — PM backs off and retries on it):

```json
{ "message_id": "…", "status": "delivered | failed",
  "conversation_id": "task:…", "chat_session_id": "…",
  "error_code": "target_not_installed | not_authorized | conversation_limit_exceeded | chat_log_unavailable | intent_rejected | …", "error": "…" }
```

`intent_rejected` is an **explicit refusal by the target Runtime** (§4.16.4): a successful MQTT publish only means the
broker took the bytes, while routing into an execution session can still fail (the incident: the target Runtime's
session-meta store lacked the `intent_key` column, answered `no such column`, and dropped the message). This endpoint
therefore **waits for the receipt, bounded** by `INTENT_ACCEPT` (5s, `acowork_core::timeout_config`): `accepted` →
`delivered`; `rejected` → `status=failed`, `error_code=intent_rejected`, `error` carrying the Runtime's verbatim text
(PM records it in `dispatch_error` and its existing backoff retry takes over); no receipt (a pre-receipt Runtime, or a
timeout) → the old publish-means-delivered semantics, no regression — noting that a pre-receipt Runtime eats the full 5s
by construction, so a mixed-version fleet pays it on every dispatch. Caller budget: the worst-case latency is the wake
bound `INTENT_DEFAULT` (30s) plus `INTENT_ACCEPT`, and the PM client gives `dispatch_task` its own 40s request timeout —
a shorter default would abort while the first publish is still completing server-side and make the same-id retry
re-deliver the Intent. This is the *only* caller that waits: the generic
`/api/intents` surface records the fact without blocking, so bot-to-bot delivery pays nothing for it.

#### 4.16.2 `POST /api/intents/task-close`

Ends the target bot's logical execution context for a task when it reaches a terminal state (Done / Rejected / Cancelled). Request body `{project_id, task_id, target_agent}` (any empty → 400; internal-service token required); the Gateway forwards the `conv:task:{project}:{task}` routing key to the target Runtime's `/intent-context/close`. Idempotent; an unreachable Runtime is reported, not retried (the next dispatch self-heals a dead mapping). Response `{ "status": "closed | skipped | failed", "key": "conv:task:…", "reason" | "error": … }` (`skipped` = the bot is not running, nothing to close).

#### 4.16.3 New PM task resource field (acowork-pm REST; source of truth: Design 27 §5.4.2)

`Task.dispatch_message_id: string | null` — the dispatch generation identity: persisted before the first attempt, reused across retries, cleared on state transitions (reopen / reassignment); passed through in the task JSON, read-only for clients.

#### 4.16.4 `POST /api/intents/{message_id}/accept` (Runtime → Gateway acceptance receipt)

> **Implementation**: [`core/acowork-gateway/src/http/intent_api.rs`](../../../core/acowork-gateway/src/http/intent_api.rs),
> [`core/acowork-gateway/src/intent/accept.rs`](../../../core/acowork-gateway/src/intent/accept.rs), Runtime side
> [`core/acowork-runtime/src/agent/intent_accept.rs`](../../../core/acowork-runtime/src/agent/intent_accept.rs).
> Semantics and rationale: Design 27 §5.7 "Receiver acceptance receipt".

A receiving Runtime reports the routing outcome of an **inbound request** (`kind != "response"` with a non-empty
`message_id`). Request body:

| Field | Required | Description |
|---|---|---|
| `sender` | yes | The reporting instance id. Verified per D4 (node-token attribution + online) and compared against the mailbox `to_instance` — **only the recorded target may accept or reject**; anything else is 403 |
| `accepted` | yes | `true` = handed to an execution session (queued counts); `false` = routing refused |
| `error` | no | The refusal reason, verbatim (ignored and cleared when `accepted=true`). It is the only description of the breakage the dispatcher receives, so it is never normalized |

Response `{ "message_id": "…", "status": "recorded", "accepted": true|false }`; unknown `message_id` → 404,
mailbox not initialised → 500. A receipt **writes a fact only**: it delivers nothing, and on success it immediately
wakes the dispatch waiting on that `message_id` (in-process oneshot, event-driven, no polling). The mailbox then
exposes `accepted` (`null` = no receipt, which is **not** a refusal), `accepted_at` and `accept_error` on
`GET /api/intents/{id}`; `delivered_at` is untouched (the two facts are allowed to disagree — that is the whole
point of the receipt). A receipt is a **per-attempt** verdict: re-dispatching the same `message_id` clears the
previous verdict, while `delivered_at` stays as historical fact.

---

### 4.17 Chat execution-block projection read (ADR-106 D5/D9/D10)

> **Implementation**: [`core/acowork-gateway/src/http/chat_blocks.rs`](../../../core/acowork-gateway/src/http/chat_blocks.rs).
> A Chat transcript holds *references* to rounds of execution sessions — `{agent_instance_id, agent_session_id, round_id}` — never copies of their content (ADR-106 D1/D2), so rendering one block necessarily needs a second read, and what is being read lives on whichever node hosts that execution session. The Gateway is the only process that can reach every Runtime, so the orchestration sits there: ① ask acowork-user for the projections this chat already caches → ② fetch only what missed, one batched request per execution session → ③ write the terminal ones back. **The first render fetches and persists to disk; every later render is a local disk read** — the only reason this cache exists (see [ADR-106](../../adr/en/ADR-106-chat-execution-reference-projection.md) D5).

| Method | Path | Purpose | Permission |
|---|---|---|---|
| GET | `/api/chat-blocks/{chat_id}?refs=` | Resolve block projections by reference (cache first, missing refs fetched and written back) | chat participant (identity from the token) |

`refs` is **required**: a comma-separated list of three-part `instance|session|r:round` refs. "Every block of this chat" has no bound and does not belong on a request path, and only the client knows which rows it is rendering. Limits: ≤ 200 refs per request (above that → 422); deduplicated keeping first-seen order; each segment restricted to `[A-Za-z0-9_.-]` (the `round` segment additionally admits `:` and `.`), **no segment may start with `.` or carry an inner `..`**, and `round` must start with `r:` and carry a body — D2 mints `r:{inbound_message_id}`, so a bare `r:` means a client truncated one. The shape check is not fastidiousness: these three segments go into a URL path, a query string and a SQL bind next. **This layer's predicate must be a subset of the downstream ones**: the minting predicate (Runtime `is_addressable`) and the cache-key predicate (acowork-user `rounds_cache::valid_id`) refuse `..` too, a cache read answers any single bad token with a 422 over the whole page, and this endpoint reads a non-2xx as "cache unreadable ⇒ every ref missed" — so a token waved through here but rejected there would permanently disable the cache for that page and make every render pay a full cross-host refetch. **The 422 is reserved for request-level errors** (nothing asked for, over the cap): a token that fails the shape check does **not** reject the request — it is answered in its own `blocks` entry as `status: not_found`, echoing the token verbatim (`detail: "malformed block ref"`). One broken transcript row must not make every other block around it unreadable, and silently dropping the token would let the surface invent a row for it.

Response (**in request order**, exactly one entry per ref):

```json
{ "chat_session_id": "…",
  "blocks": [ {
      "ref": "…|…|r:…", "agent_instance_id": "…", "agent_session_id": "…", "round_id": "r:…",
      "status": "ok", "source": "cache",
      "projection": { "round_id": "r:…", "user": { "body": "…", "attachments": [] },
                       "answer": { "body": "…" }, "card": null,
                       "terminal": true, "chat_session_id": "…" } } ] }
```

**Four states** (ADR-106 D9; a ref is **never silently dropped** — a dropped ref lets the surface invent a row for it):

| `status` | Meaning | How the surface renders it | Extra fields |
|---|---|---|---|
| `ok` | terminal projection | the full block | `source` = `cache` \| `runtime` |
| `pending` | round still running, from the **live projection** | in progress, re-read later | `source` is always `runtime` |
| `not_found` | no such round, the projection is bound to a *different* chat, the upstream transcript can no longer vouch for that coordinate, or the token was never a ref at all | explicit hole (retrying cannot yield content) | `detail` only when the token is malformed |
| `unreachable` | the hosting Runtime could not be consulted, or the round exists but its rows could not be read (a batch item carrying `error`, [§5.7](#57-round-projection-read-adr-106-d4)) | "temporarily unreachable" + retry affordance | `detail` |

Conventions:

- **`unreachable` ≠ in progress.** Rendering an outage as "still running" lets a node that has stopped rewrite what happened. The only durable test for "in progress" is a live projection reporting `terminal=false`; a cache can never hold `terminal=false` (see below).
- **Three permission walls**: ① whether the reference row is visible at all = chat participation, decided by acowork-user with the same hidden-404 rule as the transcript (non-participant → this endpoint answers 404, not 403, and does not fetch around the denial); ② the source fetch uses the same scope injection as the bot proxy (`x-user-id` plus the chat membership set derived server-side from the token — **never a chat scope from a request header**), and the Runtime still runs `authorize_read` ([§5.7](#57-round-projection-read-adr-106-d4)); ③ **the binding guard** — the Runtime stamps every projection with that execution session's own `chat_session_id` (read from the session meta on disk, unaffected by request headers), and the Gateway serves and caches only projections bound to *the* chat being read. Without the third wall, a member of both chats A and B could pour B's execution content into A's cache and have it survive as history.
- **Degrade, never outage**: an unreadable cache reads as "every ref missed"; an unreachable Runtime makes those blocks `unreachable` while the rest are served; one broken ref (a malformed token, a lost coordinate) spoils only its own slot; a failed write-back is a `warn` whose only cost is that the next render re-pays this fetch. A momentary read fault and a permanent hole stay in different boxes: a batch item's `found: false` **plus** `error` is an outage (`unreachable`, retryable), never `not_found` — rendering a disk hiccup as "this round never happened" leaves the surface with no reason to retry, and the cache has no invalidation path to rescue it. Only the chat relation itself may fail the request (user service not ready → 503; a malformed `chat_id` → 404, same discipline as the hidden 404).
- **Not routed through `/api/agents/*`**, so to the [ADR-087](../../adr/en/ADR-087-node-agent-owner-permissions.md) path classifier it is `Target::None` — the handler proves its own permission, like the `/lsp` proxies. It must be a new top-level prefix: `/api/chat-sessions/*` is already wildcard-forwarded by `user_proxy`, so reusing it would make this a passthrough request rather than an orchestrated one.

#### 4.17.1 Cache-side loopback endpoints (Gateway → acowork-user)

> **Implementation**: [`core/acowork-user/src/http/chat_sessions_api.rs`](../../../core/acowork-user/src/http/chat_sessions_api.rs) (routes) + [`core/acowork-user/src/rounds_cache.rs`](../../../core/acowork-user/src/rounds_cache.rs) (storage). Ownership rationale: the cache has to die with the chat directory, and only the side that owns the chat can be "free together with the chat". Storage is `{data_dir}/chat-sessions/{sid}/rounds.sqlite`, keyed by `(agent_instance_id, agent_session_id, round_id)`. Part of the `/internal/chat-sessions/*` system surface: loopback-only, the caller is the local Gateway, but every call names **which user it acts for** (`who`) and participation is checked like any other chat read (ADR-084 §decision 4b/7).

| Method | Path | Purpose |
|---|---|---|
| GET | `/internal/chat-sessions/{sid}/rounds?who=&refs=` | Read cached projections, returned in request order as `{"rounds": [ {agent_instance_id, agent_session_id, round_id, projection, terminal, fetched_at} ]}` |
| PUT | `/internal/chat-sessions/{sid}/rounds` | Store what was just fetched, body `{"who": "…", "rounds": [ {same as above, without fetched_at} ]}` → `{"stored": n}` |

Conventions:

- An empty `refs` is a legal no-op (asks for nothing); a malformed shape → 422; a non-participant → hidden 404; ≤ 200 rows per call.
- **`fetched_at` is stamped by the server clock**, so a caller cannot age a row. It is used **for eviction only** (≤ 4000 rows per chat, oldest dropped first) and is never a TTL — terminal rounds are immutable, which is what removes invalidation from this design.
- One projection payload ≤ 256 KiB; larger ones are **skipped, not stored**: a block is one round's user row plus its answer row, and anything that size is not a block. So `stored` may be smaller than what was submitted — that is not an error.
- **The cache layer enforces terminal-only itself**: the write entry point `warn`s and skips any `terminal=false` row rather than relying on the orchestrator to filter. The read side does not trust its own rows either — a non-terminal row, or one whose payload is not an object, is treated as a miss (for a disposable cache, the right answer to a lying row is "fetch again", never "believe the side table"). A corrupt `rounds.sqlite` is deleted and reopened: the worst case this cache can suffer is being empty.
- Before deleting a chat directory its SQLite handle MUST be released (on Windows SQLite files are not opened with `FILE_SHARE_DELETE`, so a live handle turns "a disposable side table" into "a chat that cannot be deleted"), and the cache read and write MUST happen **inside** the per-chat `session_lock` — the same lock `delete_session` takes — because `connect()` does `create_dir_all(parent)`, so an open landing outside the lock resurrects a chat that is mid-deletion and strands a live handle behind it. That is not only a stuck delete; it is a privacy leak.
- These two endpoints deliberately use **different** error semantics from the transcript surface: a cache that cannot be opened is a server fault (500), not a 422 — the Gateway's block endpoint reads "not 2xx and not 404" as "degrade to a full miss", so a 422 would file an outage silently as a miss — while 404 is reserved for "this is not your chat" (an unknown chat and a non-participant share the same hidden 404).

---

## 5. Gateway → Runtime Reverse Proxy (requires Runtime online)

> **Implementation**: `core/acowork-gateway/src/http/proxy.rs`
> **Protocol**: Gateway looks up the Runtime's random port from `RuntimeHttpRegistry` (populated by MQTT retained payload `acowork/agents/{id}/http_port`), then HTTP reverse‑proxies. If Runtime is not registered / has exited, Gateway returns **503**.
>
> **Runtime‑side** actual interfaces see [`core/acowork-runtime/src/http/server.rs`](../../../core/acowork-runtime/src/http/server.rs) for the 25‑route inventory (ADR-034 §11.2).
>
> **Node reverse‑proxy authentication (ADR-055 Phase 5a)**: when `mqtt.auth_enabled` is enabled, Gateway, on outbound reverse‑proxy, resolves the bot's hosting Node via `installed_agents.node_id` → node registry, and automatically injects `X-ACowork-Node-Token: <node_token>` header; Node inbound validates this header (an enrolled Node must match `identity.node_token`; mismatch → 403 + `X-Error-Origin: node`). When auth is disabled, no header is sent, behaviour identical to pre‑Phase 4.

Gateway does not parse the Runtime response body; all reads and writes are verbatim passthrough. This means Runtime is the **authoritative owner of workspace config / session state**, and Gateway acts purely as a reverse proxy. (Memory is not in that list: since ADR-101 it is private data of `acowork-memory`, see [§5.4](#54-memory).)

### 5.1 Bot Runtime Configuration

| Method | Path | Purpose | Runtime path |
|---|---|---|---|
| GET | `/api/agents/{id}/config` | Read merged Bot configuration | `/agents/{id}/config` |
| PUT | `/api/agents/{id}/config` | Update Bot config (max_output_tokens, temperature, prompt, avatar…) | `/agents/{id}/config` |
| GET | `/api/agents/{id}/tools` | Read enabled built‑in tools list | `/agents/{id}/tools` |
| GET | `/api/agents/{id}/builtin-tools` | Read builtin‑tools enabled list | `/agents/{id}/builtin-tools` |
| PUT | `/api/agents/{id}/builtin-tools` | Write builtin‑tools enabled list | `/agents/{id}/builtin-tools` |
| GET | `/api/agents/{id}/status` | Runtime‑perspective status (cumulative tokens, loop state, etc.) | `/agents/{id}/status` |
| GET | `/api/agents/{id}/mcp-servers` | Read Bot's MCP service config | `/agents/{id}/mcp-servers` |
| PUT | `/api/agents/{id}/mcp-servers` | Write MCP service config | `/agents/{id}/mcp-servers` |
| GET | `/api/agents/{id}/providers` | Read Runtime‑side Provider list (actual data after MQTT sync) | `/agents/{id}/providers` |

> **ADR-040 Win11-MCP-ToolsBugFix (2026-07)**: the above `mcp-servers` / `providers` were previously stubbed by Gateway returning 200 without persistence, causing user selections in the Tools Tab MCP server to be lost. They are now uniformly reverse‑proxied to Runtime endpoints `get_agent_mcp_servers` / `put_agent_mcp_servers` etc.

### 5.2 Session Read-Only Queries

> **Session write operations (create / activate / rename / delete / close / continue) have all moved to MQTT**
> `acowork/agents/{id}/sessions/control/{cmd}`, see [§7](#7-migrated-to-mqtt-http-endpoints-removed).
> Only **read‑only** reverse proxy remains here.

| Method | Path | Purpose | Runtime path |
|---|---|---|---|
| GET | `/api/agents/{id}/sessions` | Session list (Runtime perspective, token stats merged) | `/sessions` |
| GET | `/api/agents/{id}/sessions?active=true` | **Only currently-active sessions** (ADR-038 `Active` = resident in Runtime memory; the Desktop rebuilds its tab strip from this after a restart) | `/sessions?active=true` |
| GET | `/api/agents/{id}/sessions?chat_session_id=&surface=` | the same session list, **narrowed to the execution sessions this chat may address** (the second `@` level; rule and pagination order: [§5.8](#58-level-two--addressable-session-read-adr-106-d7)) | `/sessions?chat_session_id=&surface=` |
| GET | `/api/agents/{id}/latest-session` | Latest session (quick startup lookup) | `/sessions/latest` |
| GET | `/api/agents/{id}/conversations/latest` | Latest session messages (the only conversations endpoint retained per ADR-034) | `/sessions/latest` |
| GET | `/api/agents/{id}/sessions/{sid}` | Single session full state (meta + state merged) | `/sessions/{sid}` |
| GET | `/api/agents/{id}/sessions/{sid}/state` | **legacy alias**: forwards to `/sessions/{sid}` (kept for backward compatibility with old callers) | `/sessions/{sid}` |
| GET | `/api/agents/{id}/sessions/{sid}/messages` | Fetch message history (cursor pagination; `?groups=stub` selects the explore-stub projection, see §5.2.1) | `/sessions/{sid}/messages` |
| GET | `/api/agents/{id}/sessions/{sid}/messages/detail?start&end` | Lazy coordinate-range read of one explore run's raw rows (t-01412679, see §5.2.1) | `/sessions/{sid}/messages/detail` |
| GET | `/api/agents/{id}/sessions/{sid}/turns?offset&limit&groups` | Turn-based pagination (whole consecutive turns, see §5.2.2) | `/sessions/{sid}/turns` |

> **`?active=true` (ADR-038)**: returns only the sessions **resident in Runtime memory** right now — the `Active` lifecycle set, entered by `POST .../open` and left by `POST .../close`. It is therefore the authoritative record of "which sessions are currently open", which is why the Desktop does not persist its tab list: after a restart it issues this one query and projects the backend truth onto the tab strip (the frontend projects, it does not own the state). Like the caller-scope filter, this filter runs **before** pagination, so `total_count` / `total_pages` describe the "active and readable" subset and a client can never page into rows it may not see; the two filters intersect. Omitted or `active=false` = the ordinary full history list.

#### 5.2.1 explore-stub projection and lazy detail read (t-01412679)

`GET /sessions/{sid}/messages?groups=stub`: **the record is the unit of
pagination; the raw coordinate is its address.**

- `offset` / `limit` / `total` still count raw entries (JSONL lines), so an
  append never renumbers anything and `next_offset = offset + limit` holds at
  every hop.
- A page is a sequence of WHOLE RECORDS: if the requested window cuts into an
  explore run, the Runtime expands it outward to that run's edges (start back to
  the run's first row, end forward to its last) and **echoes the span it
  actually covered** — `limit` may therefore exceed the requested value. So
  `offset + limit` always lands on a record boundary and no record is ever
  split, which is what makes "one run shown as two chips" and "the count changes
  when you expand" impossible at the source instead of something every consumer
  has to stitch back together.
- `count` is the record count; it differs from `limit` (a span) by design.

**A page is the transcript, not the log.** Every projection (`groups=stub`, the
default raw read, and the lazy detail read) drops the rows the reader never
sees — internal runtime artifacts (`metadata.internal`, e.g. the output-budget
nudge and the `<tool_image>` feedback row `image_read` appends mid-run) and the
retired `metadata.rotation_handoff` notices. Two duties, both the server's: such a
row **cannot cut a run** (it is passable — counted in `raw_count`, never in
`steps`) and it **never reaches the wire** (in stub mode that drop happens after
the fold, which still needs the row to get the run's span and coordinate
contiguity right). A projection that ships such a row and leaves the client to
delete it has already cut the run at a boundary the reader cannot see, which
renders one run as two chips (the first stuck on "exploring…", because a chip only
reads "explored" when a non-explore block follows it).

Projection: a contiguous run of
`thought` / `tool_call` / `tool_result` rows collapses
into **one** `kind="explore_stub"` record with empty `content` and metadata
`{ "start": 1, "end": 4, "raw_count": 3, "steps": 2, "tools": ["bash"], "tools_truncated": false,
   "facts": [{ "doc": { "doc_id": "doc-abc", "path": "研发/纪要.md", "name": "纪要", "version": 2 } },
             { "produced": [{ "workspace_id": "ws-1", "rel_path": "out/report.md", "mime": "text/markdown", "bytes": 42, "created": true }] }] }`,
where `start` / `end` are the run's **data-index coordinates** (same dimension
as `offset`; `end` exclusive). `raw_count` is the segment's coordinate width
(`end - start`, i.e. raw rows); `steps` is how many entries it **renders** (one
per `thought`, one per tool invocation — a `tool_result` draws inside its
`tool_call` and adds none). The two answer different questions: `raw_count`
sizes and locates, `steps` is the "n steps" on the collapsed chip. Printing
`raw_count` there made a tool-heavy run read about twice its expanded size.
An invisible row inside the run's span (§5.2.1) widens `raw_count` but never
`steps`: the chip counts what the reader sees. The stub's `id` is the run's first row id, so the
frontend explore-block cache key (`block-${items[0].id}`) is the same value
across the stub / raw / live paths. The response carries `grouped: true`; the
default (`groups` omitted or not `stub`) returns stored rows verbatim with no
`grouped` field, so existing consumers see an unchanged shape.

Snapping is self-limiting for an oversized run: when the whole window falls
inside one run, the page IS that one record (one stub on the wire — small).

**Every row says which block it belongs to: `block_id` and `block_open` (the
server is the only author).** `block_id` is the id of the row that opened the
row's **record**: every `thought` / `tool_call` / `tool_result` of one explore
run reports that run's first row id — the same value the run's stub carries as
its `id` — and every other row reports its own id. `block_open` is always
present (absence means only "a Runtime that predates the field") and is `true`
only while **no closing row follows that record** (a run still growing): a
closing row anywhere in the window settles the record to `false`. A window that
does not reach the end of the log reports `false` throughout — the row that
closes the run may sit just past the edge, and assuming "open" from the last row
a window happens to hold is what left finished runs spinning as "exploring…".
Both values come from
`core/acowork-runtime/src/conversation.rs::RecordTracker`, which is the
`transcript_row` taxonomy applied in log order; the page projection and the MQTT
`record_complete` event share that one decision, so live rows carry the same
`block_id`.

**The one exception is the stub row itself: it carries neither field.** A stub's
`id` IS its run's `block_id` (folding names the stub with the run's first row id),
and folding only happens to a run a barrier already closed, so `block_open` is
always `false` — both are properties of the row's shape, not facts about a log
tail. The lazy-loading hot path (one stub per run) therefore stays byte-for-byte
what it was before block identity existed, and a surface loses nothing by reading
`block_id ?? id` and "a stub is settled".

Why it exists: one run reaches a surface along two paths (a page's stub or raw
rows, and the live `record_complete` stream), and only the page used to say
anything about runs. A client holding both had to rebuild block structure from
array positions, coordinate arithmetic and its own clock — and when the order or
the base was slightly off, a stub covered half a run, the leftover rows rendered
as a second block beside it, and the first block read as "exploring…" because
another explore block followed it (the reported "two consecutive explore blocks,
the running one on top"). Now the block structure has exactly one source: the
client groups by `block_id` and reads liveness from `block_open`, and infers
nothing.

**Exception: the page's trailing run is not collapsed.** When the window touches
the end of the log (`offset + limit >= total`), the last run on that page is
returned verbatim. Both reasons are correctness, not cosmetics:

1. A `tool_call` awaiting authorization is necessarily the log's last row, and
   the Desktop can only render Allow / Deny inside the explore block that owns
   that row (paired by `tool_call_id`). Folded into a stub, the block has no rows
   to pair against and the control disappears — the agent waits on a decision
   nobody can see.
2. An unfinished run keeps growing: a stub frozen over `[start, end)` plus the
   following live rows render as two blocks for one run, and the stub's fetch
   duplicates rows the live tail already shows.

Once a bubble follows the run it is no longer trailing and collapses on the next
read, so the cost is bounded to one run on the newest page.

`facts` (**optional**; the key is absent when nothing in the run produced
anything) is a verbatim forwarding of the metadata of the rows in this run that
carry **artifact facts** — one element per row, in log order. Which keys those
are is the registry `core/acowork-runtime/src/agent/artifact_facts.rs::FACT_KEYS`
(today: `produced` for file/image coordinates, `doc` for an online document).
The pairing keys `tool_name` / `tool_call_id` are not forwarded, and no
unregistered key is. **The transport does not interpret the content**: dedupe,
caps, the `created` filter and the rendered shape are all the client's decision
(ADR-119).

Why forward them at all: the turn-end deliverables row is client business logic
and these facts are its input. Folding the fact-carrying rows into a stub
without forwarding them makes one turn reconstruct as two different
conversations — the live turn keeps its deliverables row, the reloaded history
page has none. `facts` is **not persisted**: it is recomputed by
`collapse_explore_runs` on every window read, so the stored `tool_result`
metadata stays the single source of truth, an existing session gains the fact
the first time it is read, and nothing needs migrating. A Runtime that predates
the key sends no `facts` — that means "not known", never "nothing produced", and
a client should degrade to showing nothing.

`GET /sessions/{sid}/messages/detail?start=&end=`: reads the rows behind one
stub by its advertised coordinates. `tool_result` content is **not** truncated
to 5 lines here — expanding a block is exactly when the reader wants the full
row. Each row carries its true `data_index`; a corrupt line is an explicit
hole, not a coordinate shift. Rows the reader cannot see are filtered here too
(§5.2.1), so the span the stub advertises may cover coordinates this response
does not return. Validation: `end > start` and
`end - start ≤ 500`, else 400; authorization follows the same hidden-404 rule
as `/messages`.

Rationale: expanding an explore block is the rare event, so history pages ship
bubbles plus block metadata; a single request's disk reads stay bounded to the
window's byte spans plus the incremental tail scan, independent of session file
size.

#### 5.2.2 Turn projection and turn-based pagination (`/turns`)

`GET /sessions/{sid}/turns?offset=<turnOffset>&limit=<turnCount>&groups=stub|raw`.

**Why a separate endpoint.** `/messages` paginates over messages, but a *turn* is
a **span across** messages: a user message opens one, and it runs until the next
user message. When a surface navigates by turns (a rail of ticks on the right),
"how many messages fit on this screen" is a display policy that belongs to the
client, while "which messages does turn k cover" is an objective property of the
data and belongs to the server. If the client folds turns out of the message
window it happens to have loaded, every window boundary produces a broken turn —
which is exactly why "a fresh session shows only a few ticks, scroll a bit and
more appear". `/turns` has the server deliver **whole turns**; the client only
chooses `offset` / `limit`.

**Request parameters** (`offset` counts turns, not messages):

| Param | Default | Constraint | Meaning |
|---|---|---|---|
| `offset` | `0` | clamped to `[0, turn_total]` | First turn index (0 = oldest) |
| `limit` | `1` | `0..=50` (clamped) | Number of consecutive turns; `0` = **envelope only** (`turn_total` / `message_total`, no `rows`) |
| `groups` | `raw` | `stub` / `raw` | Row projection, identical semantics to `/messages` (§5.2.1) |
| `tail` | `false` | `true` / `false` | Anchor the same `limit` to the **end** (`/messages?tail=`, in turns); `offset` is ignored in this mode and the response echoes the one actually used |
| `rows` | `true` | `true` / `false` | `false` returns **spans only** (`rows: []`) plus the navigation key |
| `previews` | `false` | `true` / `false` | `true` adds each turn's `preview` (its human line plus the opening of the reply, already clipped to the wire budget); independent of `rows` |

**Response**:

```json
{
  "session_id": "…", "offset": 12, "limit": 1, "count": 1,
  "turn_total": 137, "message_total": 2064,
  "turns": [
    { "turn_index": 12, "turn_key": "msg-abc", "start": 340, "end": 352,
      "message_count": 12, "complete": true, "rows": [],
      "preview": { "user": "have a look at this error", "assistant": "that is a dependency conflict…" } }
  ]
}
```

- **There is exactly one boundary rule**: a row a PERSON sent (`role="user"`) that
  is not a Runtime injection. Injections mark themselves with
  `metadata.name = "system"` (shell-job completion notices, budget warnings), and
  hidden rows (`metadata.internal`) do not participate either; both belong to the
  turn of the human message above them and do **not** open one. Counting them
  invented a phantom mark between two real messages and shifted every position
  below it by one.
- `turn_key` is the `id` of the turn's **first visible row** (the user message
  that opened it). Clients key all navigation and position restoration on it and
  **never** on `turn_index` — indices shift when older pages are appended, ids do
  not. A turn whose messages were all deleted does not appear, so indices may have
  gaps; that is correct, not a bug.
- `start` / `end` are the half-open raw span `[start, end)`, the same coordinate
  system as the parameters of `/messages/detail`, so expanding an explore run
  inside a turn reuses §5.2.1 untouched — no second coordinate model.
  `end == message_total` means the turn sits at the log tail, i.e. it is not closed
  yet and will keep growing; a client must not cache such a turn as a stable
  anchor.
- `message_count` is `end - start`, the turn's **raw row count** (an explore run
  counts at its stored length, not collapsed). It exists so a client can judge how
  big a turn is **without holding its rows** (whether to ask for `groups=stub`);
  to judge "how many rows this page renders", use `rows.length` — under the stub
  projection that is the rendered count.
- `complete=false` means only that this turn's `rows` were cut to their opening
  slice by the transport ceiling (500 raw rows, the same value as `/messages`'s
  page-span ceiling) — it does **not** mean "the turn is still open". A normal turn
  is always `true`, and a client must not use it to drive chunking (see below).
- `rows` uses the **byte-identical** row shape of `/messages` (stored row +
  `display` + block identity), so a surface keeps one row model.
- `turn_total` is the **full** turn count (before pagination) and, like
  `message_total`, ignores `offset` / `limit`. Its only purpose is to let a rail
  know how many ticks exist without knowing anything about the content.
- With `rows=false` the `turn_key` is **still resolved** (from the turn's head —
  at most 64 rows are probed): a span with no key is not an address a client can
  navigate to. The rows themselves are omitted because the caller is already
  displaying that window — it wants the coordinates, not a second copy of the
  content.
- **"How many turns, and where do the last few sit" is one request**:
  `?tail=true&limit=3&rows=false`. That is a rail's opening request — probing for
  the count and then asking again for the index would be two round trips for an
  answer that composes.
- `preview` is present **exactly when `previews=true`**. Absence has one meaning,
  "you did not ask", so a client can tell a turn with no readable text (present,
  `user` empty) from one it has not fetched — and stops re-requesting the former
  on every window slide. It carries **`user` only**: the human message that opens
  the turn, which is also what the turn is addressed by, so the preview and the
  mark can never disagree. The reply is deliberately left out — "the last
  assistant row" is not where a turn ends once a notice or a tool row follows, and
  a wrong second line in a fixed-size bubble is worse than none. It costs no
  extra read: the head is already read (the `turn_key` probe) when `rows=false`,
  and with `rows=true` the preview comes straight from the rows in hand. The
  middle of a turn — which can hold a million tool rows — is never read.
- **`previews` and `rows` are two independent switches** because they answer two
  different questions: the window the rail displays needs rows, the thirty marks
  it hovers need thirty sentences. Fetching thirty turns' rows for thirty
  sentences would be pulling the transcript for a tooltip.

**Boundary semantics**: out-of-range `offset` / `limit` are **clamped**, not
rejected with 400 — same treatment as `/messages`, so a session that shrinks while
a client pages just converges; `offset >= turn_total` therefore returns an empty
`turns` with the real `turn_total`. Authorization follows the same hidden-404 rule
as `/messages`.

**Two things deliberately not done**:

1. **No page-size policy.** The server does not know the client's viewport
   height, row heights, or collapse state, and cannot invent numbers like
   "30 rows a page" — that is a display requirement. It answers exactly "give me
   n turns starting at k".
2. **No *display-level* truncation of a turn.** A message explosion inside one turn
   (a tool storm of hundreds of rows) is not solved by cutting the turn into
   pieces: a normal turn — which under `groups=stub` is nearly always the case —
   comes back whole, whichever turn the caller asked for. The single exception is
   a **transport guard**: under `groups=raw`, a turn wider than 500 raw rows
   returns only its first 500 with `complete=false`, because a response body must
   not be unbounded; continue with `/messages` offset paging from `start`. That
   threshold is a constant, not a "page size" — a caller neither reproduces nor
   chunks on it.

### 5.3 Attachments

Attachment blobs are stored on disk under Runtime `<work_dir>/files/<document_id>` (no extension); metadata is passed via MQTT PUB `acowork/agents/{id}/sessions/control/chat_message` `attached_items` field to Runtime for writing JSONL message entries (see [mqtt.md §Session write operations](./mqtt.md) and [ADR-046](../../adr/en/ADR-046-unified-attachment-entries.md)).

| Method | Path | Purpose | Runtime path |
|---|---|---|---|
| POST | `/api/agents/{id}/sessions/{sid}/files` | Upload file (multipart) | `/sessions/{sid}/files` |
| GET | `/api/agents/{id}/files/{doc_id}` | Read blob raw bytes | `/files/{document_id}` |

#### 5.3.1 `POST /sessions/{sid}/files`

Accepts `multipart/form-data`, fields:

| Field | Required | Description |
|---|---|---|
| `file` | ✅ | Binary file content; `name` field derived from part header `filename` |
| `format` | ⬜ | Lowercase extension (no dot, e.g. `pdf` / `png`); defaults to extension from `filename` |
| `width` | ⬜ | Image pixel width (only for images); client measures via `new Image()` |
| `height` | ⬜ | Image pixel height (only for images) |

Unknown fields are ignored (forward‑compatible with future client field extensions).

**Response** `200 OK`:

```json
{
  "documentId": "a1b2c3d4…_8f7e",
  "filename": "Q3-report.pdf",
  "format": "pdf",
  "sizeBytes": 482301,
  "width": null,
  "height": null
}
```

`documentId` is content hash + random suffix (legacy algorithm), used to locate the blob under `<work_dir>/files/`. The actual blob file on disk is `<documentId>.<safe_ext>` (see above).
**Same content uploaded twice returns the same `documentId`** (deduplication semantics — only one blob on disk, and message JSONL references point to the same ID).

Error codes:

- `400`: multipart parsing failure / missing `file` field
- `503`: AttachmentService not injected (startup or service unavailable)

#### 5.3.2 `GET /files/{document_id}`

Returns blob raw bytes. `Content-Type` derivation rule: client provides lowercase extension via query param `format` (if omitted, server takes from response header `X-Format`, **fallback to `application/octet-stream`**).

#### 5.3.3 `attached_items` in message entries

Runtime receives the **typed** attachment item array pushed from the frontend via MQTT `attached_items` field. The **wire shape** corresponds to Rust's [`AttachedItem`](../../../core/acowork-core/src/protocol.rs): serde tag `type` uses snake_case (`file_upload`, `attached_selection`, etc.), **variant fields use camelCase** (`documentId`, `sizeBytes`, `absPath`, `startLine`, `endLine`). Runtime maps it to JSONL‑persisted [`AttachmentMeta`](../../../core/acowork-runtime/src/conversation.rs) in `loop_persist.rs::write_attached_items` (variant fields converted back to snake_case: `document_id`, `size_bytes`, `abs_path`, `start_line`, `end_line`).

| wire `type` | wire fields (camelCase) | JSONL fields (snake_case) | Scenario |
|---|---|---|---|
| `file_upload` | `documentId`, `filename`, `format`, `sizeBytes` | `document_id`, `filename`, `format`, `size_bytes` | User‑uploaded document (PDF/DOCX/PPTX/XLSX), blob already stored |
| `image_upload` | same + optional `width` / `height` | same + optional `width` / `height` | User‑uploaded image (PNG/JPG), blob already stored |
| `attached_file` | `absPath`, `name` | `abs_path`, `name` | "Add to Chat" workspace file (**not copied**, reference by path) |
| `attached_selection` | `absPath`, `name`, `startLine`, `endLine` | `abs_path`, `name`, `start_line`, `end_line` | "Add to Chat" with line selection |
| `attached_folder` | `absPath`, `name` | `abs_path`, `name` | "Add to Chat" entire folder (**not copied**, LLM uses its own tools to traverse) |

> **Contract lock**:
> - Desktop side sender: `apps/acowork-desktop/src/lib/types.ts::toWireAttachedItems`
> - Rust fixture regression test: `core/acowork-core/tests/attached_items_wire.rs`
>   (reads `tests/fixtures/desktop_attached_items.json`, asserts deserialization success + camelCase field names per item)
> - Desktop fixture generator: `apps/acowork-desktop/scripts/dump-attached-wire.mts`
>   (any field name change must rerun this script and update the fixture)
>
> **Important**: camelCase is a hard constraint of the Rust deserializer. snake_case field names will **not** raise any error — runtime in `gateway_loop.rs:813-820` uses `serde_json::from_value::<AttachedItem>(...).ok()` and silently discards — the result is that users see "attachments disappeared" but no error in logs. This fixture test is to prevent such regressions from reaching production.

> The latter three (`attached_*`) are constructed directly by the frontend and do not need a prior HTTP upload; only the first two (`*_upload`) require calling `POST /sessions/{sid}/files` to obtain a `documentId`.

### 5.4 Memory

> **ADR-101: memory has been split out into a separate process, `acowork-memory`**
> (supervised by the Gateway, default `127.0.0.1:18084`, one database per instance at
> `{data_dir}/instances/{instance_id}/memory.db`). The panel paths
> `/api/agents/{id}/memory/*` and the response wire shape are **byte-identical**:
> `memory_proxy` (`core/acowork-gateway/src/http/memory_proxy.rs`) turns the id in the
> path into `?instance_id=` and reverse-proxies the service's `/memory/*`. Service not
> started / restarting → Gateway answers `503 + Retry-After: 2` directly. Gateway's
> `memory_api.rs` is still an **empty router** (ADR-033): registering its paths would
> conflict with the proxy routes, causing `Router::merge()` to panic at startup.

| Method | Path | Purpose | Service path |
|---|---|---|---|
| GET | `/api/agents/{id}/memory/nodes` | List nodes (pagination + filters: `type` / `keyword` / `time_range`) | `/memory/nodes` |
| GET | `/api/agents/{id}/memory/nodes/{nid}` | Read single node | `/memory/nodes/{nid}` |
| POST | `/api/agents/{id}/memory/nodes` | Create node | `/memory/nodes` |
| PUT | `/api/agents/{id}/memory/nodes/{nid}` | Update node | `/memory/nodes/{nid}` |
| DELETE | `/api/agents/{id}/memory/nodes/{nid}` | Delete node | `/memory/nodes/{nid}` |
| GET | `/api/agents/{id}/memory/stats` | Statistics: totals, storage bytes, distribution by type/status, embedding dimensions, etc. | `/memory/stats` |
| GET | `/api/agents/{id}/memory/graph` | Full graph pull (frontend graph view) | `/memory/graph` |
| POST | `/api/agents/{id}/memory/distill` | Trigger one EpisodicDistiller pass (the former `consolidate` endpoint was folded into this one) | `/memory/distill` |
| GET | `/api/agents/{id}/memory/consolidation/status` | Consolidation / forgetting pipeline status and scheduling config | `/memory/consolidation/status` |
| PUT | `/api/agents/{id}/memory/consolidation/status` | Write scheduling config back | `/memory/consolidation/status` |
| GET | `/api/agents/{id}/memory/search` | In-instance retrieval (global search uses the short path in §5.4.1) | `/memory/search` |
| POST | `/api/agents/{id}/memory/rebuild-embeddings` | Rebuild the vector index (`scope`: `all` / `repair`, 202 background) | `/memory/rebuild-embeddings` |
| GET | `/api/agents/{id}/memory/rebuild-progress` | Rebuild progress polling | `/memory/rebuild-progress` |

> The panel's "Rebuild Index" button does **not** call `rebuild-embeddings` directly: it
> goes through Gateway `POST /api/embedding-models/{id}/start-migration` (§4.7), which
> forwards to that instance's service endpoint and writes progress back into the
> `migration-progress` snapshot.
>
> This section is the **only non-Runtime backend** inside §5 (Gateway → Runtime reverse
> proxy): since ADR-101 storage and panel data for memory live on the service side, all
> other subsections are still Runtime reverse proxies.

RAG is not part of the memory surface and stays with the Runtime:

| Method | Path | Purpose | Runtime path |
|---|---|---|---|
| GET | `/api/agents/{id}/rag/status` | RAG configuration status (whether configured, provider name) | `/agents/{id}/rag/status` |
| POST | `/api/agents/{id}/rag/query` | Direct RAG query (bypasses LLM, for debugging/connectivity verification) | `/agents/{id}/rag/query` |

#### 5.4.1 Service-direct prefix `/api/memory/*` (ADR-101)

| Method | Path | Caller | Service path |
|---|---|---|---|
| GET | `/api/memory/search?instance_id={id}` | Desktop global search memory tab | `/memory/search` |
| POST | `/api/memory/mcp` | Bot Runtime (MCP tool calls) | `/mcp` |
| POST | `/api/memory/admin/bootstrap?instance_id={id}` | Bot Runtime first-start bootstrap (write entry D) | `/admin/bootstrap` |
| POST | `/api/memory/admin/import?instance_id={id}` | **Node only**: one-shot legacy-store handover (ADR-101 decision 10) | `/admin/import` |

Mapping and gating rules:

- `mcp` and `admin/*` are the service's own namespaces; every other short path lands on
  `/memory/{rest}`.
- Non-MCP calls **MUST** carry `instance_id` (missing → `400`); reads (`GET`/`HEAD`) are
  gated at `Op::Use`, writes at `Op::Manage` (a machine actor has no `AuthContext` →
  passes through, ADR-087).
- `X-MCP-Actor` is injected only after the Gateway has validated the install table;
  `X-ACowork-Node-Token` stops at the Gateway — it **never crosses the reverse proxy**.
- The `/admin/import` request body is raw SQLite bytes
  (`Content-Type: application/x-sqlite3`) capped at 64 MiB (equal to Gateway's
  `GLOBAL_BODY_LIMIT`); the response is
  `{imported_nodes, imported_vectors, imported_lexical_rows, imported_purge_log_rows, skipped_existing}`.
  A namespace that already holds memories is **not merged into** — only
  `skipped_existing: true` is returned.

### 5.5 Workspace

> **Workspace config is owned by Runtime** (`<work_dir>/config/agent_workspaces.json`).
> Gateway acts as a thin reverse proxy, concentrating `workspace_id` resolution and path‑traversal guards in Runtime (ADR-040). **Only static file serving (see §6) remains with Gateway direct return**, because HTML preview iframes need raw bytes — the Runtime JSON envelope cannot be used.

| Method | Path | Purpose | Runtime path |
|---|---|---|---|
| GET | `/api/agents/{id}/workspaces` | List workspaces | `/workspaces` |
| POST | `/api/agents/{id}/workspaces` | Add workspace directory | `/workspaces` |
| GET | `/api/agents/{id}/workspaces/tree` | Directory tree | `/workspaces/tree` |
| GET | `/api/agents/{id}/workspaces/find` | Find file by name | `/workspaces/find` |
| GET | `/api/agents/{id}/workspaces/search` | Content search (`include`, `max_results`, `case_sensitive`, `whole_word`, `match_file_names`) | `/workspaces/search` |
| PUT | `/api/agents/{id}/workspaces/{ws_id}` | Update workspace (alias, access, etc.) | `/workspaces/{ws_id}` |
| DELETE | `/api/agents/{id}/workspaces/{ws_id}` | Delete workspace | `/workspaces/{ws_id}` |
| PUT | `/api/agents/{id}/workspaces/{ws_id}/prompt-file` | Set injection prompt file | `/workspaces/{ws_id}/prompt-file` |
| GET | `/api/agents/{id}/workspaces/file` | Read file (with metadata) | `/workspaces/file` |
| POST | `/api/agents/{id}/workspaces/file` | Create file | `/workspaces/file` |
| PUT | `/api/agents/{id}/workspaces/file` | Write file (body `{content}` writes text; `{contentBase64}` writes binary bytes — the hosted-app preview save path, ADR-121) | `/workspaces/file` |
| DELETE | `/api/agents/{id}/workspaces/file` | Delete file | `/workspaces/file` |
| POST | `/api/agents/{id}/workspaces/dir` | Create directory | `/workspaces/dir` |
| DELETE | `/api/agents/{id}/workspaces/dir` | Delete directory | `/workspaces/dir` |
| POST | `/api/agents/{id}/workspaces/copy` | Copy file/directory | `/workspaces/copy` |
| POST | `/api/agents/{id}/workspaces/rename` | Atomic rename file/dir | `/workspaces/rename` |

### 5.6 Session Control Plane (ADR-076 §Decision 4)

⚠️ These are **HTTP control interfaces**. They share the session domain with
[§5.2](#52-session-read-only-queries) but are emphatically **not** part of the
read-only reverse proxy: the Gateway must authenticate and the Runtime must
verify ownership. ADR-076 §Decision 4 moved **every user-initiated session
operation** from MQTT back to HTTP in two batches — **5.6.1 lifecycle** (first)
and **5.6.2 session actions** (second), fourteen commands in total. The last two
rows of the §5.6.2 table (tool narrowing, ADR-109) are **new interfaces added
later** and are not part of that MQTT migration.
`open` is a **write** authorization as well: it activates the session into
Runtime memory, which is a lifecycle change, so only the owner / admin may call
it (see below).

#### 5.6.1 Lifecycle (first batch)

| Method | Path | Purpose | Runtime path | Permission |
|---|---|---|---|---|
| POST | `/api/agents/{id}/sessions` | Create a session (**owner = caller**) | `/sessions` | any signed-in user |
| POST | `/api/agents/{id}/sessions/{sid}/open` | Activate (ADR-038; Closed/NotFound → Active, idempotent) | `/sessions/{sid}/open` | owner / admin |
| POST | `/api/agents/{id}/sessions/{sid}/close` | Graceful close (triggers distillation, keeps the JSONL) | `/sessions/{sid}/close` | owner / admin |
| DELETE | `/api/agents/{id}/sessions/{sid}` | Delete the session and its files | `/sessions/{sid}` | owner / admin |
| PUT | `/api/agents/{id}/sessions/{sid}/visibility` | Share / unshare | `/sessions/{sid}/visibility` | owner / admin |
| PUT | `/api/agents/{id}/sessions/{sid}/workspace` | Switch workspace | `/sessions/{sid}/workspace` | owner / admin |
| PUT | `/api/agents/{id}/sessions/{sid}/config` | Switch model / reasoning depth / title | `/sessions/{sid}/config` | owner / admin |

> **`open` and `close` are both write-authorized**: `open` activates the session
> into Runtime memory, and `Active` / `Closed` are per-session **global** states
> (not per-connection). A non-owner of a public session therefore does **not**
> activate it — the frontend skips `POST .../open` entirely when
> `can_write === false`. Letting a viewer activate would create a permanently
> resident session that the viewer may not close and whose owner does not know
> who holds it: the lifecycle loses its accountable party, and the Runtime has
> **no** per-session GC (`evict_idle_sessions` has no caller; only bot-level
> auto-sleep), so reclaiming it would need observer reference counting.
>
> **Read-only presentation of a public session**: when a non-owner opens someone
> else's public session, `can_write: false` from `GET /sessions` drives the
> frontend to disable the composer and the model / workspace / visibility
> switches, and `openSession` / `closeTab` skip `POST .../open` /
> `POST .../close` (tab open/close stays local); history still loads through
> `GET .../messages` (read authorization) and the event stream through the
> wildcard MQTT subscription. Write operations (send, stop, …) are rejected by
> the Runtime as 404 (`is_writable_by`) even if the frontend is bypassed.
>
> **Re-sharing an ownerless session** is an admin-only call (`403`): who may
> "re-share" a session that has no owner is a strictly narrower question than
> who may change it.

| `visibility` | Non-owner may read | Non-owner may write |
|---|---|---|
| absent / `"public"` | ✅ | ❌ (404) |
| `"private"` | ❌ (404) | ❌ (404) |

**`can_write` field**: every item from `GET /api/agents/{id}/sessions` carries
`can_write: bool` (the result of `SessionMeta::is_writable_by(scope)`). It is the
**only** basis on which the frontend disables write controls — never infer it
from `visibility`: public means "others may read", while admin / local mode may
also write sessions they do not own. A missing field (older Runtime) reads as
`true`.

#### 5.6.2 Session actions (second batch)

The second batch moves the operations that "act on an already-open session" to
HTTP as well. They carry **no ownership decision** (they change session content,
not ownership), so nothing about authorization is gained by moving them — what
is gained is a **single division of labour**: user-initiated → HTTP;
backend-reported → MQTT events. Every user operation then necessarily carries an
identity, with no exceptions.

| Method | Path | Purpose | Runtime path | Permission |
|---|---|---|---|---|
| POST | `/api/agents/{id}/sessions/{sid}/messages` | Send a message (ex-mqtt `chat_message`) | `/sessions/{sid}/messages` | owner (write) |
| POST | `/api/agents/{id}/sessions/{sid}/stop` | Stop the current round (ex-mqtt `stop`) | `/sessions/{sid}/stop` | owner |
| POST | `/api/agents/{id}/sessions/{sid}/continue` | Resume after a pause (ex-mqtt `continue_execution`) | `/sessions/{sid}/continue` | owner |
| POST | `/api/agents/{id}/sessions/{sid}/approval` | Tool approval allow / deny (ex-mqtt `approval_decision`) | `/sessions/{sid}/approval` | owner |
| POST | `/api/agents/{id}/sessions/{sid}/answer` | Answer `ask_user_question` (ex-mqtt `question_answer`) | `/sessions/{sid}/answer` | owner |
| POST | `/api/agents/{id}/sessions/{sid}/cancel-tool` | Cancel one running tool (ex-mqtt `cancel_tool`, ADR-045) | `/sessions/{sid}/cancel-tool` | owner |
| POST | `/api/agents/{id}/sessions/{sid}/compress` | Context compression (ex-mqtt `compress_action`; `compact_context` was a duplicate command, removed too) | `/sessions/{sid}/compress` | owner |
| GET | `/api/agents/{id}/sessions/{sid}/tool-policy` | Read this session's tool narrowing (`null` = follow the bot layer; ADR-109, **not** an MQTT migration item) | `/sessions/{sid}/tool-policy` | read auth |
| PUT | `/api/agents/{id}/sessions/{sid}/tool-policy` | Write this session's tool narrowing (whole replacement; ADR-109, **not** an MQTT migration item) | `/sessions/{sid}/tool-policy` | write auth |

**Action request bodies** (fields map 1:1 onto the Runtime handlers; all
optional unless noted):

```json
// POST .../messages — equivalent to the former mqtt ChatMessage (`params_json`
// is a STRING; the Runtime parses attached_items / content_parts out of it).
// `chat_trigger_row_id` is optional (ADR-106 revision 2026-11-16): when the
// execution surface has mirrored its FIRST message into the bound Chat as an
// archive-only `user_message`, this is that row's id; the Runtime honors the
// claim only for the first round of a chat-bound session, and drops it —
// leaving the reference row unthreaded — otherwise.
{ "content": "...", "message_id": "...", "chat_trigger_row_id": "", "command": "", "params_json": "{}" }

// POST .../approval  /  .../answer  — the human-in-the-loop replies
{ "approved": true }
{ "answer": "..." }

// PUT .../config — the three write commands removed from MQTT (field names are
// the backend's SessionConfigDelta names, snake_case)
{ "model": "gpt-5", "provider": "openai" }   // ex-mqtt model_switch
{ "reasoning_effort": "high" }               // ex-mqtt reasoning_effort
{ "title": "New title" }                     // ex-mqtt update_session_title

// PUT .../workspace — switching workspace has its own endpoint; the /config
// branch only rewrites meta, so tools would keep working in the old directory.
{ "workspace_id": "ws-123" }

// PUT .../tool-policy — this session's tool narrowing, **whole replacement**
// (not incremental). All three groups are deny lists: they can only switch OFF
// something the agent layer exposes, never switch something back on. All-empty
// (or an explicit null) = follow the agent layer, and the meta column goes back
// to NULL. NOTE: `disabled_mcp_tools` is a **server → tool-name map** (Rust's
// BTreeMap), NOT a [{server, tool}] list; the Desktop converts it through
// fromWirePolicy / toWirePolicy (ADR-109 D1).
{ "tool_policy": {
    "disabled_builtin_tools": ["shell"],
    "disabled_mcp_servers": ["playwright"],
    "disabled_mcp_tools": { "playwright": ["screenshot"] }
} }
// back to inheriting: { "tool_policy": null }
```

**The MQTT side is gone entirely**: the fourteen commands above were published
on `sessions/control/{cmd}` (`create_session` / `open_session` / `close_session` /
`delete_session` / `model_switch` / `reasoning_effort` / `update_session_title` /
`workspace_switch` / `chat_message` / `stop` / `continue_execution` /
`approval_decision` / `question_answer` / `cancel_tool` / `compress_action`;
`compact_context` was a duplicate of `compress_action` and was removed with it).
Their proto fields were **removed** from `ControlCommand` (the field numbers were
then renumbered contiguously, see [mqtt.md](./mqtt.md) §4), and the matching
`ControlAction` / `InboundMessage` variants plus the Gateway / Tauri command-name
maps were deleted — so this is not "sent and rejected", it is **unexpressible**:
no broker client can silently rewrite someone else's session through them.
`ControlCommand` now holds only `Intent` (Gateway → Runtime) and
`ActiveHeartbeat` (liveness); neither is a user action.

#### 5.6.3 Tool narrowing: per-session over per-bot

Tool switches have two layers, and the direction is **one-way**: the bot layer
(`agent-tools.json` / `agent-mcp.json`, edited in the right-panel settings)
decides which builtin tools and which MCP servers / tools this bot has at all;
the session layer can only **take away from it**, never add back. The reason is
composability: if it could widen, sessions of one bot would each hold their own
tool set, and both the bot-level approval / risk rules and `agent-mcp.json`'s
connection lifecycle would stop applying (a tool a bot did not enable has no
wrapper in memory to begin with).

- **A new session inherits**: the `tool_policy` column is `NULL`, and it stays
  `NULL` until a switch is actually moved — "write only on change" is a property
  of the data model, not a convention. Values set per session affect **that
  session only**; the bot layer keeps describing what the *next* session starts
  from.
- **Three independent groups**: builtin tools, MCP servers, MCP tools (per
  server). Each has its own "follow the bot default" reset. Disabling a server
  wins over its tools, and the per-tool rows are kept so re-enabling the server
  restores the previous per-tool choices instead of wiping them.
- **Whole replacement** on write, so an optimistic retry cannot compound and
  there is exactly one writer (the UI) to lose a race against.
- Names are stored as given; an entry naming a tool the bot no longer exposes
  is inert (the layer only filters), which is why the endpoint validates nothing.

### 5.7 Round Projection Read (ADR-106 D4)

> **Implementation**: [`core/acowork-runtime/src/http/rounds.rs`](../../../core/acowork-runtime/src/http/rounds.rs) (routes and authorization) + [`core/acowork-runtime/src/rounds.rs`](../../../core/acowork-runtime/src/rounds.rs) (round side table and projection assembly).
> "What a round is" is defined by the **execution session**, never by the chat — that is why the projection lives in the Runtime (ADR-106 D1). The side table is `<work_dir>/conversations/{sid}.jsonl.rounds` (append-only, folded on read, rebuilt on first touch — by the **read path** as much as by the writer — with a crash-repair `interrupted` terminal), and each line stores nothing but ADR-050 data-index coordinates. The name is a suffix on the transcript's own name: inside that directory the `.jsonl` extension *is* session identity, so the side table must not claim it.

| Method | Runtime path | Purpose | Permission |
|---|---|---|---|
| GET | `/sessions/{sid}/rounds/{round_id}` | One round's projection | `authorize_read` (same scope as [§5.2](#52-session-read-only-queries)) |
| GET | `/sessions/{sid}/rounds?ids=a,b` | The same projections, one request, ≤ 64 round ids | same as above |
| GET | `/sessions/{sid}/rounds?latest=1` | **Pinning read**: the session's newest TERMINAL round coordinate (falling back to the newest running round when nothing has terminated, then to `latest: null` on an empty table); the Gateway calls it to resolve `round_id` when a human's message attaches `@session` references (ADR-106 revision 2026-11-04 · reference redrawing) | same as above |

Response shape (single; the batch wraps each item in `{"session_id": "…", "rounds": [ … ]}` and adds `found`):

```json
{ "round_id": "r:…", "found": true, "terminal": true, "status": "completed",
  "user":   { "body": "…", "ts": "…", "attachments": [ … ] },
  "answer": { "body": "…", "ts": "…" },
  "card": null, "chat_session_id": "…" }
```

`latest=1` is a **coordinate lookup, not a listing**: one round per request, shaped `{ "session_id": "…",
"latest": { "round_id": "r:…", "terminal": bool, "ts": "ISO-8601" } | null, "chat_session_id": "…" }`.
The newest *terminal* round wins because a terminal round is immutable, so the coordinate pinned into
`meta.refs` cannot rot under it; only when there is no terminal round at all does it answer the running
round (`terminal: false`, "progress as of then"), and an empty side table answers `latest: null` — an
explicit hole, not an empty list. Neither `ids` nor `latest` present → 400 (an unbounded "all rounds"
read has no place on a request path).

Error codes: `400` malformed round id on the single read / empty `ids` / more than 64 ids; `404` malformed session id, session does not exist or is not readable, no such round, or its recorded coordinates no longer resolve to it (single shape); `500` projection assembly failed (single shape; the batch records the failure on that item as `found: false` plus `error`). A malformed `round_id` inside a batch does **not** reject the request — it answers `found: false` in its own entry, because one bad ref must not turn the rest of the chunk into something unreadable. `found: false` and `found: false` + `error` are two different facts: the first is a permanent hole, the second says "the round exists but its rows could not be read", which [§4.17](#417-chat-execution-block-projection-read-adr-106-d5d9d10) maps to `unreachable`, not `not_found`.

Conventions:

- **Not routed through `/api/agents/*`.** These two are the source reads behind [§4.17](#417-chat-execution-block-projection-read-adr-106-d5d9d10): the Gateway hits the random port straight out of `RuntimeHttpRegistry` (MQTT retained `acowork/agents/{id}/http_port`) and injects `X-ACowork-Node-Token` per ADR-055 Phase 5a. They get no public prefix because rendering one block is two reads, and the frontend should not be the one sequencing them.
- **Reads disk, not in-memory state**: a `Closed` (non-resident) session projects exactly like a live one, so a chat block still renders hours after its run ended — and it needs **no** `POST …/open`, which is a write-authorized lifecycle activation (ADR-076 §decision 4).
- **Bounded** (ADR-096): one projection is exactly the two referenced rows plus a window of ≤ 32 rows after the user row (further truncated by the round's own answer position) — never a range scan of the transcript. A batch folds the side table once rather than re-reading that small file per id.
- **A hole does not lie**: `found: false` must stay distinguishable from "not asked" — a round that was asked about and did not come back becomes an explicit hole by the caller, not an absent key (an absent key lets a caller mistake "no such round" for "not asked").
- **404 is not an existence oracle** (ADR-076 §decision 4): the single shape shares one 404 across "no such session", "not readable by this scope" and "no such round".
- **A coordinate is trusted only while the row vouches for it**: the two rows a projection fetches must have the right role *and* their own `metadata.round_id` equal to the round asked for. A missing transcript, an out-of-range coordinate and a coordinate landing on another round's row are all an explicit hole — never the message that happens to sit at that position, because the downstream projection cache ([§4.17](#417-chat-execution-block-projection-read-adr-106-d5d9d10)) has **no invalidation path** and a wrong row served as content would be frozen permanently. Only a genuine read failure returns an error (`500`, or `error` on that batch item), so a caller can still tell a retryable outage apart from a permanent hole. **Rows inside the attachment window need the same vouching**: a window is a *range*, and a round with no `answer` coordinate (crash, interrupt) has nothing to close it, so an unchecked window would fold the next round's uploads into this block. On the writer's path an attachment row goes through the same funnel as the user row and already carries the stamp, so the check costs no real attachment.
- **`chat_session_id` is a binding, not an optional field**: the Runtime stamps it from the session meta on disk, unaffected by request headers. It is what the Gateway's binding guard checks before serving or storing anything (ADR-106 D10); without it, cross-chat poisoning would work.
- **`round_id` is minted deterministically**: `r:{inbound_message_id}`, a pure function — an MQTT redelivery and an HTTP retry map to the same round, which is also why the chat-side reference row is idempotent by construction; an id that is oversized (past 128 bytes) **or outside the addressable character set** (anything but `[A-Za-z0-9_:.-]`, a leading `.`, or an inner `..`) is hash-folded to `r:{digest}-{len}` — minting and addressing must test the same predicate or a round is born unreadable; the fold uses a **stable digest** (SHA-256, first 8 bytes), not a standard-library hasher whose algorithm is an implementation detail, because this string is persisted and becomes the reference row's idempotency key, so a toolchain upgrade must not change it; an empty `message_id` mints a UUID.
- **First-touch rebuild is capped**: a transcript above 20,000 entries is not rebuilt, and projections on it degrade to an explicit hole — the open path never pays for an unbounded read.

### 5.8 Level-Two `@` Addressable Session Read (ADR-106 D7)

> **Implementation**: the rule itself lives in
> [`core/acowork-runtime/src/agent/session/chat_candidates.rs`](../../../core/acowork-runtime/src/agent/session/chat_candidates.rs)
> (`ChatScopeRule::allows` → `is_visible`, the very function the router's candidate pass uses), the path
> that wires it into the listing is
> [`core/acowork-runtime/src/usecases/session_metadata_impl.rs`](../../../core/acowork-runtime/src/usecases/session_metadata_impl.rs)
> plus [`core/acowork-runtime/src/conversation.rs`](../../../core/acowork-runtime/src/conversation.rs)
> (`MetaFilter`, evaluated per row **before** the page slice), the query parameters are in
> [`core/acowork-runtime/src/http/server.rs`](../../../core/acowork-runtime/src/http/server.rs), and the
> Gateway side is still the transparent proxy in
> [`core/acowork-gateway/src/http/proxy.rs`](../../../core/acowork-gateway/src/http/proxy.rs).
> **There is no separate endpoint**: the second `@` level answers "which execution sessions may this
> person address inside this chat", which is the same question as "this bot's session list" asked with a
> scope — a second endpoint would only produce two answers that can drift apart.

| Method | Runtime path | Purpose | Permission |
|---|---|---|---|
| GET | `/sessions?chat_session_id=&surface=` (public prefix `/api/agents/{id}/sessions`) | narrow [§5.2](#52-session-read-only-queries)' listing to what this chat may address | chat participant (identity from the Gateway's injected scope headers) |

The response is §5.2's paging envelope: `{"sessions": [SessionSummary…], "total_count", "total_pages", "page", "size"}`.

Conventions:

- **The filter IS the permission**: the permission set is the router's own candidate rule (1:1 lists
  sessions bound to this chat plus sessions the human started by hand; a group lists only sessions *I*
  initiated; kinds never mix; a session a bot started carries an instance UUID as its `initiator`, which
  never equals a human account id, so bot↔bot runs never reach a human's list). Letting the picker
  recompute it would have a surface offer sessions the router would have refused.
- **The filter runs BEFORE pagination**: `total_count` / `total_pages` count only the rows this chat may
  address, so **the paging is the window** — the 20-row cap and the 7-day freshness test that lived on the
  old candidate endpoint are gone with it, and a human pages back as far as they want. Ordering stays
  most-recently-active first (the same order the session-history list uses).
- **The initiator is an identity, not a parameter**: the "I" of the visible set comes from the caller
  resolved out of `x-user-id`, never from the query string — otherwise anybody could name somebody else's
  visible set.
- **No existence oracle**: a caller who is not a participant of this chat gets the same 404 as a chat that
  does not exist (`SessionScope::sees_chat`, fail-closed). `SessionScope::Unfiltered` is **not a deployment mode** (ADR-114 keeps the
  account system always on): it means the caller supplied no chat-scope header — an internal or trusted
  caller, or the wildcard admin scope.
- **The Gateway does not interpret these two parameters**: forwarded verbatim like `page` / `size` /
  `active`. The permission lives on the node that owns the execution sessions, which the proxy can neither
  read nor should (ADR-009 §5).
- **A `Closed` session is still addressable**: non-residency is not "the human archived it" — the dispatcher
  reopens it, so the listing does not drop rows by residency. The only exclusions are sessions whose PM task
  already reached a terminal state: reviving a finished chain is not a legal continuation target.
- **The disk scans happen outside the lock** (design 29 §5): the bindings and meta walks complete before
  `SessionManager`'s global lock is taken, otherwise opening a picker once would queue `POST /sessions`
  behind a filesystem scan.
- An empty `chat_session_id` → 400; `surface` recognises only `group`, anything else (including absent) is
  `direct`. This is a read-only surface and opens no write entry on an execution session: delivering to a
  chosen session still goes through `POST /api/intents/mentions` (§4.5).

### 5.9 `@session` Reference Material: Pinning and Persistence (ADR-106 revision 2026-11-04 · reference redrawing)

> **Implementation**: [`core/acowork-gateway/src/http/intent_api.rs`](../../../core/acowork-gateway/src/http/intent_api.rs) (`validate_refs` / `pin_reference_rounds`); the pinning read is [`§5.7`](#57-round-projection-read-adr-106-d4)'s `rounds?latest=1`. **The full intent field table is owned by design 27 §4.5**; only the communication discipline is pinned here.

`POST /api/intents/mentions` (and the 1:1 `POST /api/intents/chat-message`) body gains an optional `refs`: a message quotes several execution-session rounds as **material**, not as a delivery target — the `@` picker no longer produces `target_sessions` (narrowly retired; only the addressing-card answer keeps it). Each array item:

| Field | Required | Notes |
|---|---|---|
| `agent_instance_id` | yes | Must be one of this message's delivery targets (material travels to the bot the human named, never to a bystander) |
| `session_id` | yes | The execution-session id as the picker's candidate list offered it; re-checked server-side against the Runtime charset (`[A-Za-z0-9_-]`, ≤ 128 bytes) |
| `round_id` | no | Only echoed back by an addressing-card re-delivery (its row was already pinned); absent = the Gateway pins it now. **An echo with a `round_id` may ride beside the card answer's `target_sessions`** — it is a fact of an already-written sentence, not a new delivery instruction |
| `terminal` | no | Echoed with `round_id`, marks whether the pinned round had reached terminal |

- **Pinning (before the row exists)**: for **every** ref (echo included), the Gateway first performs one scoped read through `rounds?latest=1` — this read is also the **authorization gate**: it runs the Runtime's `authorize_read` against the caller's user + chat scope, so a `session_id` that does not belong to this Chat / is not readable answers 404 here rather than letting a forged echo coordinate inject another session's material (ADR-106 revision · S-1). For a **fresh** ref (no `round_id`) this same read **also pins** the coordinate, resolving "the newest terminal round at that moment" (falling back to the newest running round), yielding the full quadruple `{agent_instance_id, session_id, round_id, terminal}`. For a pre-pinned echo (with `round_id`+`terminal`) the read **only proves readability and never rewrites the coordinate** — the client's coordinates are passed through verbatim and **never re-resolved** (a re-delivery is the same sentence, and re-guessing the round of an already-written utterance is exactly what this endpoint exists to prevent).
- **Persistence**: the pinned coordinate array is written to the `user_message` row's `meta["refs"]` (**coordinates only, never content**); `build_chat_params` gains a `chat_refs` key (each target carries only its own instance's refs).

Discipline (**the row is not written first**):

- more than 5 refs (`MAX_CHAT_REFS`) → 400; a ref naming a bot this message does not deliver to, a blank or path-shaped `session_id`, a blank `round_id`, a **fresh** ref whose bot both receives a `target_sessions` delivery and carries `refs`, or a duplicate `(bot, session)` → 400. **The delivery-vs-quote contradiction is judged only for a fresh ref**: a pre-pinned echo (with `round_id`, i.e. the card answer's re-delivery) may ride beside `target_sessions`, because it is a fact of an already-written sentence, not a new delivery instruction. `force_new_for` + `refs` is **not** a contradiction: "new task" plus "quote this round while you do it" is one coherent instruction (unlike an address, a reference never decides where the sentence goes).
- A pinning read that fails: **the row is not written**, the surface keeps the draft. A Runtime `404` (no such session / not readable) → `400`; Runtime / node unreachable and every other failure → `502`; an empty side table `latest: null` (no round to quote) → `400`.
- **A message carrying `refs` skips the level-3 continuation branch** (a reference is already explicit material, so the model is not left to guess the target).
- **Naming caveat**: `meta.refs` (chat material coordinates, this section), `context_refs` (the ADR-107 reference-part channel) and the chat-block `refs` (the `instance|session|r:round` triple of a D4 block projection read) are three different layers and must never be conflated in code or docs.

---

## 6. Static File Service (direct streaming of raw bytes)

> **Implementation**: `core/acowork-gateway/src/http/workspaces.rs::resolve_tree_path`
> **Reason to remain in Gateway**: HTML preview iframes require raw bytes (HTML / CSS / binary images) — the Runtime JSON envelope (base64 content + metadata) would break `<img>` / `<link>` / `<script>` tags. Path‑traversal guards (canonicalize + `..` checks) are performed locally by Gateway.

| Method | Path | Purpose |
|---|---|---|
| GET | `/workspace-files/{agent_id}/{workspace_id}/{*path}` | Direct link to any workspace file, resolves absolute path via `workspace_id` |
| GET | `/ws-files/{agent_id}/{*path}` | Direct link to Bot home (no workspace_id) |

> The two path names are historical and remain unchanged.

---

## 7. MQTT Responsibility Boundary (ADR-076 §Decision 4)

> **ADR-033 + ADR-034 once moved user interaction from HTTP to MQTT; ADR-076
> §Decision 4 moved all of it back to HTTP.** The conclusion, fixed:
>
> 1. **Everything a user triggers goes over HTTP** — Gateway token auth plus the
>    reverse proxy's injected `x-user-id`, with the Runtime verifying ownership.
>    Two batches: **lifecycle** (create / open / close / delete / visibility /
>    workspace / config) and **session actions** (messages / stop / continue /
>    approval / answer / cancel-tool / compress), see
>    [§5.6](#56-session-control-plane-adr-076-decision-4).
> 2. **MQTT carries only backend-reported events** — the frontend subscribes and
>    refreshes passively: `sessions/created` / `sessions/deleted`,
>    `sessions/{sid}/messages/#` (chunk / tool_call / done / …),
>    `sessions/{sid}/meta` / `config` (retained snapshots). `ControlCommand` holds
>    only `Intent` (Gateway → Runtime) and `ActiveHeartbeat` (liveness) —
>    **neither is a user action**.
> 3. **Why**: an MQTT control message carries no identity — the broker cannot
>    stamp one — so the Runtime can neither record nor check a session's owner.
>    Any client able to reach the broker could silently rewrite or delete another
>    account's session (the extreme case: `approval_decision{approved:true}` =
>    arbitrary command execution in someone else's workspace). The proto fields
>    were **removed**, not deprecated: the capability is unexpressible at the
>    type level — it cannot be sent, rather than being sent and rejected.

The table below keeps the ADR-033/034-era endpoint mapping, with the **third
column naming the ADR-076 §Decision 4 outcome**:

| Historical HTTP endpoint | MQTT channel it moved to | Current state (ADR-076 §Decision 4) |
|---|---|---|
| `POST /api/agents/{id}/message` | `PUB sessions/control/chat_message` | ⚠️ back to HTTP: `POST .../sessions/{sid}/messages`, see §5.6.2 |
| `GET /api/agents/{id}/stream` | `SUB sessions/{sid}/messages/#` | ✅ stays MQTT (the event plane was always backend-reported) |
| `POST /api/agents/{id}/continue` | `PUB sessions/control/continue_execution` | ⚠️ back to HTTP: `POST .../sessions/{sid}/continue` |
| `POST /api/agents/{id}/approval` | `PUB ... ApprovalDecision` | ⚠️ back to HTTP: `POST .../sessions/{sid}/approval` (**closes the forged-approval hole**) |
| `POST /api/agents/{id}/question` | `PUB ... QuestionAnswer` | ⚠️ back to HTTP: `POST .../sessions/{sid}/answer` |
| `POST .../sessions/{sid}/open` | `PUB sessions/control/open_session` | ⚠️ back to HTTP, see §5.6.1 |
| `PUT .../sessions/{sid}/title` | `PUB sessions/control/update_session_title` | ⚠️ back to HTTP: `PUT .../sessions/{sid}/config` (`{title}`) |
| `DELETE /api/agents/{id}/sessions/{sid}` | `PUB sessions/control/delete_session` | ⚠️ back to HTTP, see §5.6.1 |
| `POST .../sessions/{sid}/close` | `PUB sessions/control/close_session` | ⚠️ back to HTTP, see §5.6.1 |
| `POST /api/agents/{id}/model-switch` | `PUB sessions/control/model_switch` | ⚠️ back to HTTP: `PUT .../sessions/{sid}/config` (`{model, provider}`) |
| `PUT .../sessions/{sid}/reasoning-effort` | `PUB sessions/control/reasoning_effort` | ⚠️ back to HTTP: `PUT .../sessions/{sid}/config` (`{reasoning_effort}`) |
| `PUT .../sessions/{sid}/workspace` | `PUB sessions/control/workspace_switch` | ⚠️ back to HTTP (**not** through `/config`: that branch only rewrites meta), see §5.6.1 |
| (new) `POST /api/agents/{id}/sessions` | — | ⚠️ HTTP: create a session, owner = caller, see §5.6.1 |
| (new) `PUT .../sessions/{sid}/visibility` | — | ⚠️ HTTP: share / unshare, see §5.6.1 |
| (new) `POST .../sessions/{sid}/{stop,cancel-tool,compress}` | was `PUB sessions/control/{stop,cancel_tool,compress_action}` | ⚠️ HTTP, see §5.6.2 (`compact_context` was a duplicate and went with it) |

**The MQTT-side proto fields, `ControlAction` variants and command-name maps**
(Gateway `mqtt/client.rs`, Tauri `chat_mqtt.rs` / `mqtt_client.rs`) are **all
deleted**; the field numbers were then renumbered contiguously (no compatibility
need during development, see [mqtt.md](./mqtt.md) §4).

---

## 8. Common Error Codes

| Status | Scenario |
|---|---|
| 400 | Parameter validation failure, content too long, invalid id format |
| 401 | Bearer token missing or invalid |
| 404 | Bot / resource not found |
| 409 | State conflict: Bot not running, not installed |
| 500 | Gateway internal error |
| 502 / 503 | MQTT / reverse proxy channel unavailable, Runtime disconnected (**proxy‑endpoint specific**) |
| 504 | Gateway → Runtime request timeout |

---

## 9. Typical Request Examples

### 9.1 Install Bot (Gateway native)

```http
POST /api/agents/install HTTP/1.1
Authorization: Bearer <token>
Content-Type: multipart/form-data; boundary=----abc

------abc
Content-Disposition: form-data; name="package"; filename="hello.bot"
Content-Type: application/octet-stream

<binary>
------abc
Content-Disposition: form-data; name="node_id"

<target node_id chosen from GET /api/nodes — required by ADR-113>
------abc--
```

A missing `node_id` → `400`; an offline target or one whose control plane has not announced `NodeReady` is gated by `ensure_node_ready()` with a structured `dependency_not_ready`.

### 9.2 Start Bot and send message (MQTT)

```http
POST /api/agents/{id}/start HTTP/1.1
Authorization: Bearer <token>
```

```text
# Legacy HTTP POST /api/agents/{id}/message removed, use MQTT:
PUB acowork/agents/{id}/sessions/control/chat_message
{
  "session_id": "sess-active",
  "message_id": "msg-11111111",
  "content": "Hello",
  "params_json": "{\"document_ids\":[]}"
}
```

Response (on SUB side `chat/stream/{session_id}`):

```json
{ "message_id": "msg-11111111", "type": "chunk", "text": "..." }
{ "type": "done" }
```

### 9.3 Upload attachment + reference in message (HTTP → MQTT)

```http
POST /api/agents/com.acowork.senior-engineer/sessions/sess-active/files HTTP/1.1
Authorization: Bearer <token>
Content-Type: multipart/form-data; boundary=----abc

------abc
Content-Disposition: form-data; name="file"; filename="Q3-report.pdf"
Content-Type: application/pdf

<binary>
------abc
Content-Disposition: form-data; name="format"

pdf
------abc--
```

Response:

```json
{
  "documentId": "a1b2c3d4…_8f7e",
  "filename": "Q3-report.pdf",
  "format": "pdf",
  "sizeBytes": 482301
}
```

Then reference it via `params_json.attached_items` (the **5 types** see §5.3.3) when sending MQTT message:

```text
PUB acowork/agents/com.acowork.senior-engineer/sessions/control/chat_message
{
  "session_id": "sess-active",
  "message_id": "msg-22222222",
  "content": "Summarise this Q3 report",
  "params_json": "{\"attached_items\":[{\"type\":\"file_upload\",\"documentId\":\"a1b2c3d4…_8f7e\",\"filename\":\"Q3-report.pdf\",\"format\":\"pdf\",\"sizeBytes\":482301}]}"
}
```

> `attached_items` array wire field names are **camelCase** (`documentId`, `sizeBytes`, `absPath`, `startLine`, `endLine`), matching the Rust `AttachedItem` deserialiser. Full field details in [§5.3.3](#533-attached_items-in-message-entries).

### 9.4 Query Memory (reverse proxy → memory service)

```http
GET /api/agents/com.acowork.senior-engineer/memory/nodes?page=1&size=20&type=Episodic&time_range=7d HTTP/1.1
Authorization: Bearer <token>
```

`memory_proxy` handles this on the Gateway (ADR-101): the instance id in the path is the
sole coordinate — the proxy writes it as `?instance_id=` (a caller-supplied
`instance_id` is **dropped, never merged**, so nobody can address a namespace they were
not authorized for) → reverse-proxies
`http://127.0.0.1:{memory_port}/memory/nodes?...` (default `18084`) → verbatim returns.

When the service process does not exist (not started / restarting) the Gateway answers
`503` + `Retry-After: 2` without consulting any port — the same contract as
`/api/doc/*`, `/api/pm/*` and `/api/user/*`.

### 9.5 Query consolidation status (reverse proxy → memory service)

```http
GET /api/agents/com.acowork.senior-engineer/memory/consolidation/status HTTP/1.1
Authorization: Bearer <token>
```

Response (the Desktop "Memory distiller" / "Memory forgetting" cards render this envelope directly):

```json
{
  "idle_secs": 42,
  "bg_task_running": true,
  "distiller": {
    "enabled": true,
    "episode_backlog": 3,
    "secs_since_distill": 120,
    "interval_secs": 3600,
    "accumulation_threshold": 50,
    "idle_secs": 1800,
    "models": [{ "provider_id": "openai", "model_id": "gpt-4o-mini" }],
    "last_run": {
      "at": "2026-10-23T02:11:07+00:00",
      "episodes_scanned": 12,
      "total_promoted": 7,
      "facts_promoted": 4,
      "preferences_promoted": 1,
      "relations_promoted": 1,
      "procedures_promoted": 1,
      "autobio_promoted": 0,
      "episodes_marked_consolidated": 9,
      "error": null,
      "funnel": { "scanned": 12, "backlog_remaining": 0, "llm_calls": 3 }
    }
  },
  "forgetting": {
    "enabled": true,
    "half_life_days": 30,
    "dormant_threshold": 0.15,
    "archive_days": 180,
    "interval_secs": 86400
  }
}
```

`distiller.last_run` is `null` until the instance has distilled once; `distiller.models`
is the candidate chain the panel's model picker reads and writes (**additive** to the
Runtime response shape, which had no model field). `PUT` on the same path writes the
scheduling config back: body `{"distiller": {...}, "forgetting": {...}}`, omitted fields
keep their current values, unknown fields are rejected with `400`
(`deny_unknown_fields`).

### 9.5.1 Trigger memory distillation (reverse proxy → memory service)

```http
POST /api/agents/com.acowork.senior-engineer/memory/distill HTTP/1.1
Authorization: Bearer <token>
```

No request body (`?instance_id=` is injected by the proxy). Response:

```json
{
  "started": true,
  "episodes_scanned": 12,
  "facts_promoted": 4,
  "preferences_promoted": 1,
  "relations_promoted": 1,
  "procedures_promoted": 1,
  "autobio_promoted": 0,
  "episodes_marked_consolidated": 9,
  "funnel": {
    "scanned": 12, "backlog_remaining": 0, "llm_calls": 3, "llm_calls_failed": 0,
    "llm_calls_truncated": 1, "below_importance": 2, "candidates_recalled": 9,
    "projected": 8, "verdict_no_merge": 3, "verdict_merged": 4,
    "verdict_superseded": 1, "episodes_consolidated": 9, "episodes_deferred": 2,
    "errors": 0
  }
}
```

Field description:

| Field | Type | Description |
|-------|------|-------------|
| `started` | `bool` | Whether the pass completed (always `true`; failures leave via the status codes below) |
| `episodes_scanned` | `usize` | Pending episodes read in this pass |
| `facts_promoted` / `preferences_promoted` / `relations_promoted` / `procedures_promoted` / `autobio_promoted` | `usize` | Nodes newly written (including merged results) per memory type |
| `episodes_marked_consolidated` | `usize` | Episodes marked consolidated, so they leave the backlog |
| `funnel` | `object` | Funnel counters: where the rest of the 12 scanned episodes went |

Status codes: `200` run completed (an empty backlog is still a completed run) · `409` run
not possible (memory provider not initialized, embedding provider not initialized, or the
distiller is disabled) · `500` run failed · `503` `distiller_not_available` (the pipeline
produced no result at all).

> **ADR-101 change**: the Runtime's former `POST …/memory/consolidate`
> (`{force, retention_days}` → `{started, duration_ms, episodes_consolidated,
> knowledge_nodes_generated, message}`) no longer exists; manual triggers go through
> `distill` and run the same complete EpisodicDistiller pipeline as the background loop
> (LLM extraction and merge verdicts included). There is no "basic policy only" branch.

### 9.5.2 Legacy memory store handover (Node only → memory service)

ADR-101 decision 10: the `{workspace}/memory/private.sqlite` that every Bot workspace
held before ADR-101 is handed to the service **unilaterally by `acowork-node`** — Node
owns the node-local filesystem (ADR-055), and neither the Runtime nor the Gateway takes
part.

```http
POST /api/memory/admin/import?instance_id=21212121-2121-4121-8121-212121212121 HTTP/1.1
X-ACowork-Node-Token: <node token>
Content-Type: application/x-sqlite3
Content-Length: 1048576

<raw private.sqlite bytes (WAL already checkpointed)>
```

Response:

```json
{
  "imported_nodes": 2,
  "imported_vectors": 1,
  "imported_lexical_rows": 2,
  "imported_purge_log_rows": 0,
  "skipped_existing": false
}
```

Contract points:

- Exactly two trigger points: the background pass after Node starts, and
  `acowork-node migrate-memory`. Each migrated instance gets a
  `{workspace}/memory/.migrated` sentinel, which later passes skip.
- The body is **raw bytes** (no multipart), capped at 64 MiB =
  `acowork_core::workspace::STORE_IMPORT_MAX_BYTES`, deliberately equal to the Gateway's
  `GLOBAL_BODY_LIMIT`; a bigger store is refused by Node before uploading, with an
  operator instruction instead of streaming 64 MiB into a 413.
- `X-ACowork-Node-Token` stops at the Gateway and **never crosses the reverse proxy**;
  a machine actor carries no `AuthContext`, so the write-tier `Op::Manage` ACL passes it
  through (ADR-087).
- A namespace that **already has memories is not merged**: `skipped_existing: true`, zero
  rows written to all four tables, and Node then **deletes nothing** — the legacy file
  stays where it was and the handover can be retried.
- Only after a real import (`skipped_existing: false`) does Node DELETE the memory rows
  from the local legacy store; the file itself is kept for the Runtime (sessions /
  ConversationMessage still live in it, ADR-082).
- Not a SQLite file (magic mismatch) → `400`; missing `instance_id` → `400`; service not
  ready → `503` (Node retries with 6 rounds × 5s backoff).

### 9.6 Query RAG status (reverse proxy)

```http
GET /api/agents/{id}/rag/status HTTP/1.1
Authorization: Bearer <token>
```

Response (RAG configured):

```json
{
  "configured": true,
  "provider_name": "enterprise_knowledge",
  "agent_id": "com.example.sales"
}
```

Response (RAG not configured):

```json
{
  "configured": false,
  "provider_name": null,
  "agent_id": "com.example.sales"
}
```

### 9.7 Direct RAG query (reverse proxy)

Bypasses the LLM tool‑call path and directly queries the RAG service. Used for debugging RAG connectivity and query quality.

```http
POST /api/agents/{id}/rag/query HTTP/1.1
Authorization: Bearer <token>
Content-Type: application/json

{
  "query": "Product Q3 roadmap",
  "top_k": 5,
  "score_threshold": 0.7
}
```

Response:

```json
{
  "query": "Product Q3 roadmap",
  "results": [
    {
      "content": "Q3 roadmap includes three milestones...",
      "source_url": "https://wiki.corp.example.com/q3-roadmap",
      "chunk_id": "chunk-abc123",
      "score": 0.92,
      "source_label": "[RAG:enterprise_knowledge]"
    }
  ],
  "result_count": 1,
  "provider_name": "enterprise_knowledge"
}
```

Returns `503` if RAG is not configured; `400` for empty query.

### 9.8 Fetch message history (reverse proxy)

```http
GET /api/agents/{id}/sessions/sess-active/messages?cursor=...&limit=50 HTTP/1.1
Authorization: Bearer <token>
```

### 9.9 Static file direct link (iframe / img)

```html
<!-- Workspace arbitrary file, resolved by workspace_id -->
<img src="http://127.0.0.1:19876/workspace-files/com.acowork.senior-engineer/ws-1/assets/logo.svg">

<!-- Agent home direct link -->
<img src="http://127.0.0.1:19876/ws-files/com.acowork.senior-engineer/assets/avatar.png">
```

### 9.10 Pull global resource snapshot (Runtime startup active pull)

```http
GET /api/global-resources HTTP/1.1
Authorization: Bearer <token>
```

Response (example, structure shown, not actual length):

```json
{
  "instance_id": "instance-7f3a9b2e-1c4d-4e8f-9a5b-2d6f8e0c1234",
  "topics": {
    "acowork/global/providers":        "CgcKBXNrLXYxGgIIUg==",
    "acowork/global/mcps":             "CggKBmFkbWluGgIIUg==",
    "acowork/global/embedding_models": "CggK...",
    "acowork/global/user_profile":     "CggK...",
    "acowork/global/bootstrap":        "CggK..."
  }
}
```

Each `topics[k]` value is base64‑encoded `DataEnvelope` protobuf bytes, **semantically identical** to the MQTT retained topic payload of the same name. Runtime processing:

```rust
// pseudo‑code (actual in core/acowork-runtime/src/startup/global_resources_pull.rs)
for (topic, b64) in &body["topics"].as_object().unwrap() {
    let bytes = base64::decode(b64.as_str().unwrap()).unwrap();
    cache.update_from_mqtt(topic, &bytes);   // same entry as MQTT retained
}
if body["instance_id"] != cache.bootstrap_instance_id().unwrap_or("") {
    cache.providers = None;   // ADR-059 §5.3 generation switch
    cache.mcps = None;
    // ... apply new snapshots
}
```

---

## 10. Notes

1. **Gateway does not persist business data**: Skill, Bot runtime config, Session state, etc. are stored in Runtime local files / SQLite, and memory in the separate `acowork-memory` process's per-instance database (ADR-101); Gateway pulls snapshots or passthrough via HTTP reverse proxy.
2. **Proxy endpoints require the backend online**: if Runtime is not registered / has exited, returns 503; the MQTT channel `acowork/agents/{id}/http_port` is the **sole source** for Gateway to discover the Runtime port — **retained publish** is critical (after Gateway restart, broker replays the last port). The memory surface (§5.4 / §5.4.1) is the only exception: its backend is the `acowork-memory` process the Gateway supervisor starts itself (port read from the port-file, not from MQTT), so a down Runtime does not affect it.
3. **Most writes trigger hot pushes**: for example, after modifying Provider / MCP config, Gateway synchronises the latest available list to all connected Runtimes via MQTT **retained publish**; see [mqtt.md §Global resource availability broadcast](./mqtt.md).
4. **CORS**: always enabled as `CorsLayer::permissive()` (any origin, any method, any header; **without** `allow_credentials(true)` — `*` wildcard conflicts with `Access-Control-Allow-Credentials: true`, tower-http panics at build; also frontend `fetch` defaults to `credentials: 'same-origin'`, so this header is unnecessary). Dev mode Vite (`:5173`) and production Tauri custom protocol (`tauri://localhost` / `http(s)://tauri.localhost`) both cross‑origin access Gateway (`:19876`); any hardcoded allowlist would be broken when browsers resolve `localhost` to different IP literals. Local bind defaults to `127.0.0.1` — an attacker would already need access to the loopback to exploit permissive CORS, so it's zero‑risk on loopback. For remote deployments, CSRF protection relies on `Authorization: Bearer <token>` (`[http].auth_enabled = true`); Gateway does not send Set‑Cookie, and browsers by default do not send cookies with `credentials: 'same-origin'`.
5. **Static file service**: `/workspace-files` and `/ws-files` paths are served directly by the Axum router as file streams, for frontend `<img>` / video direct references (historical names remain unchanged).
6. **Session write operations have all moved to MQTT** (see §7): do not attempt HTTP `POST /message` / `/activate` / `/continue` etc. — these paths **do not exist** at the Gateway HTTP layer; calls will return 404.
7. **Runtime active pull of global resources on startup**: every Runtime startup, after phase_a (mqtt client + available_cache ready), actively `GET /api/global-resources` once. This is a **fallback against retained‑delivery race**, in addition to MQTT retained push, to fix Bug B (first chat after clearing `.acowork` gave "unexpected error"). The HTTP endpoint does not depend on Runtime being online and belongs to §4 Gateway native endpoints; Runtime consumption reuses the same `update_from_mqtt` entry as MQTT retained pushes, with version validation and ADR-059 §5.3 generation switch logic zero‑divergence. See [§4.13](#413-global-resource-snapshot-runtime-active-pull-entry).
