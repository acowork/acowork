# ADR-134: A Reverse Tunnel for the External Node's Data Plane

**Status**: Accepted (2026-12-18; Proposed 2026-12-16; 2026-12-17 review revision + compliance boundary; 2026-12-18 settled first-connect trust / control protocol / mounting / CLI; 2026-12-22 Gateway HTTP callback bridge (0x03) + yamux capacity)
**Date**: 2026-12-16
**Decider**: admin (task `t-9f821074`)
**Prerequisites**:
- [ADR-055](./ADR-055-remote-runtime-node-topology.md) (remote Node topology — the Gateway → Node `:19900` reverse proxy is today's only data path)
- [ADR-088](./ADR-088-cloud-hub-application-layer-remote-access.md) / design 24 (the relay is a self-hosted BYO tier, protocol frozen at `proto=1`)
- [ADR-009](./ADR-009-gateway-workspace-isolation.md) (Gateway boundary; it MUST NOT read `install_path` directly)
- [ADR-034](./ADR-034-mqtt-http-boundary.md) (one semantic, one transport)
- [ADR-130](./ADR-130-device-node-remote-shell.md) (shell is explicitly allowed over the relay path)

## 1. Problem

The Gateway → Node reverse proxy (`Node :19900`: `/agents/{id}/*`, workspace file read/write, shell WS) runs in the
"Gateway dials the Node" direction, while an external Node only has outbound connectivity — so the proxy always fails:
an external device can be a client but not a node. The control plane is blocked too: the relay's remote listener
accepts only `user:{name}:desktop|mobile:{id}` on its strict MQTT auth (`broker.rs` `check_remote_connect_auth`); `node:*` is rejected.

## 2. Decision

**The data plane rides a reverse tunnel**: the Node dials outbound WS (WSS through the relay, TLS terminated at the relay
edge; plain `ws://` to the main listener when co-located / on the LAN) — **no new port**. It runs yamux over that tunnel;
stream direction is decided by the **first-byte stream tag** (§5.1): the Gateway opens streams for HTTP, the Node opens
streams for MQTT and for Gateway HTTP callbacks, and each side `copy_bidirectional`s the stream to its own endpoint
(HTTP → Node `127.0.0.1:19900`; MQTT → the Gateway's main broker; Gateway HTTP → the Gateway's main HTTP listener).
MQTT control traffic rides the same tunnel.

| Point | Decision | Rationale |
|---|---|---|
| Transport | Reverse tunnel (yamux over WS/WSS) | Reuses `acowork-core::relay::{driver,ws_stream}`; the relay is a pure byte pipe (`core/acowork-relay/src/entry.rs`) — **zero change** |
| Reverse proxy | Kept; still the main path | The tunnel is how the Gateway *reaches* the Node, not a replacement; covers the whole `:19900` surface |
| Auth | Ed25519 device key, challenge-response | `auth_enabled` defaults to false; MQTT is plaintext; relay mode A is plaintext → node_token is not enough |
| LSP | Disabled in tunnel mode (503) | Niche; its only cross-network consumer is Desktop `LspTab` |
| shell | Kept | ADR-130 §3.3 already allows the relay path; the 20s heartbeat exists |
| Routing | Decided **per node**, never by Gateway startup mode | The Gateway has no LAN/WAN switch |
| Topology | **No relay by default**: the Node dials WSS straight to the Gateway's public entry; **the Gateway behind NAT has only one option — the customer's self-hosted (BYO) in-country relay**, no other fallback | Running a public relay = providing tunnelling/interconnect access, a licensed telecom service |

## 3. Topology

```mermaid
flowchart LR
  D["Desktop"] -->|"HTTP / WS"| G["Gateway :19876 main listener"]
  G -->|"local: reqwest"| N1["Node :19900 (same host / LAN)"]
  G -->|"tunnel: yamux stream"| N2["Node (external)"]
  N2 -->|"loopback"| R2["Runtime"]
  R2 -->|"Gateway HTTP callbacks -> local HTTP bridge"| N2
  N2 -.->|"outbound WSS /node-tunnel"| RL["relay device domain"]
  RL -.->|"byte pipe -> :19877"| G
```

## 4. Routing contract (the Gateway decides alone; fixed at request start, never drifts)

| Order | Condition | `link_mode` |
|---|---|---|
| 1 | `NodeRegistry::is_local_node(node_id)` (this machine's anchor, `node_registry.rs`) | `local` |
| 2 | that node is online in the tunnel registry | `tunnel` |
| 3 | otherwise | `direct` |

**MUST NOT** treat "`http_endpoint` is loopback" as local: `advertise_host` defaults to `127.0.0.1`
(`acowork-node` `model/config.rs`), so an external node that never changed it is misclassified as local and the
Gateway calls `:19900` on its own machine (hitting the local node). `/api/nodes` gains `link_mode`; Desktop
`LspTab` filters out `tunnel` nodes. When the tunnel is unreachable and the node is neither local nor direct,
`/api/nodes` **MUST** give a readable reason (no relay / tunnel not established) and MUST NOT time out silently.

**How a peer reached the Gateway is the Gateway's fact**: `/api/status` returns `remote_origin` (`bool`) — true when
the request landed on the remote-origin listener, i.e. arrived over the relay. The client uses it to decide whether
its local Node rides the tunnel (§5.5); the Desktop's `gatewayMode` keys off the same answer, with the URL's shape
only as the fallback while the Gateway has not answered yet.

## 5. Contract and touch points

### 5.1 Control protocol (**new module; MUST NOT be stuffed into relay `ControlFrame`**)

- Lives in `acowork-core::node_tunnel` (sibling of `relay`). **Reuse only**
  `relay::{driver, ws_stream, PIPE_IDLE_TIMEOUT, TEARDOWN_GRACE, STREAM_TAG_HTTP, STREAM_TAG_MQTT, STREAM_TAG_GATEWAY_HTTP}`;
  **MUST NOT** reuse `relay::proto::ControlFrame` / `PROOF_PREFIX`.
- Stream 0 is the control stream (ndjson): `Hello{node_id,pubkey,proto_version,caps,credential?}` → `Challenge{nonce}` →
  `Proof{sig}` → `Ok|Rejected`; then `Ping`/`Pong` **MUST be < 60s** (`PIPE_IDLE_TIMEOUT`).
- Domain-separation prefix: `acowork-node-tunnel-proof:` (**not** `acowork-relay-proof:`), so a signature cannot
  be replayed across protocols.
- Data-stream direction is decided by the **first-byte stream tag**; there is no "only the Gateway opens streams"
  rule:
  - Stream 0 (no tag) is the control stream, **opened by the Node** → Gateway handshake + Ping.
  - `STREAM_TAG_HTTP 0x01`: **Gateway-opened** → the Node `copy_bidirectional`s it to `127.0.0.1:19900`. The tunnel is a
    byte pipe and HTTP/1.1 belongs to a hyper client (chunked / keep-alive / `HEAD` / `204` / `304` / trailers);
    the Gateway keeps a per-session keep-alive pool (one pooled connection = one yamux stream + one HTTP connection),
    so a request no longer pays the three round trips of stream open + TCP connect + HTTP handshake.
  - `STREAM_TAG_MQTT 0x02`: **Node-opened** → the Gateway bridges it to the main broker
    (`127.0.0.1:{mqtt_port}`, **not** the remote strict listener). The Node opens one stream per local MQTT TCP
    connection, including reconnects, so the Gateway never has to guess whether another stream is needed.
  - `STREAM_TAG_GATEWAY_HTTP 0x03`: **Node-opened** → the Gateway bridges it to the main HTTP listener
    (`127.0.0.1:{http_port}`, **outside `build_router`, through the normal bearer / permission auth**). A Runtime's
    Gateway HTTP callbacks (intent write-back, chat history, uploads, Gateway endpoints in the MCP catalog, …) dial the
    Gateway's host:port directly, which is unreachable across the network; in tunnel mode the Node provides a local
    loopback HTTP bridge and opens one `STREAM_TAG_GATEWAY_HTTP` stream per accepted local TCP connection, and the
    Runtime points `--gateway-http-base` at that bridge (§5.4). The bridge dials the main listener from `127.0.0.1`, so
    the outermost peer-IP allowlist treats these requests as loopback — they still go through bearer / permission auth;
    the gate is the tunnel handshake credential plus application auth, not the source IP.
  - Direction whitelist: the Gateway refuses a Node-opened `STREAM_TAG_HTTP`; the Node refuses a Gateway-opened
    `STREAM_TAG_MQTT` / `STREAM_TAG_GATEWAY_HTTP` (protocol error, closed immediately). Per-tunnel concurrent bridge
    caps: 64 MQTT, 128 Gateway HTTP (each long-poll / event-stream callback holds one), refused beyond the cap and
    counted in the stats (§5.5 observability). `0x03` requires the Gateway to upgrade before the Node: an older Gateway does not
    recognise the tag and refuses the stream as a protocol error.
- Tunnel lifecycle: at most one tunnel per node (newest wins, old closes immediately); "online" = a Pong within 60s;
  reconnect backs off exponentially (60s cap); `link_mode` and node-online share one source.

### 5.2 First-connect trust chain (settled)

An external Node **MAY enroll outbound-only**. Order is fixed:

1. Node generates and persists a device key (`identity.json` gains fields; the private key never leaves the machine).
2. Node dials `/node-tunnel` and sends `Hello{node_id,pubkey,…,credential}`; `credential` is the Node's current MQTT
   credential — its long-lived `node_token` once enrolled, or its one-time enrollment token on first boot (swapped to
   the `node_token` once the enroll reply lands).
3. Gateway **checks the credential first** (before writing any pin or sending `Challenge`):
   `node_token_matches(node_id, credential)` or `validate_token_for(credential, node_id) == Valid`; missing or
   mismatching → `Rejected` (`credential required` / `invalid credential`), **no pin written, no slot taken**.
   The check only validates an enrollment token, never consumes it (consumption is the enroll handshake's job).
   Once admitted: **if that `node_id` is already pinned → pubkey MUST match, else `Rejected`**; **if unpinned → TOFU-write
   the pin table** (same TOFU shape as design 24 for Gateway↔relay), then send `Challenge`.
4. Valid `Proof` → `Ok`; Gateway marks the node tunnel-online.
5. Node starts two loopback bridges: the MQTT bridge and the Gateway HTTP bridge (port persistence in §5.5). The MQTT
   client dials the local MQTT bridge; enroll rides `STREAM_TAG_MQTT` into the **main** broker (not the remote strict
   listener — `check_remote_connect_auth` needs no loosening). The Node then spawns Runtimes with
   `--gateway-host 127.0.0.1 --mqtt-port <mqtt_bridge_port> --gateway-http-base http://127.0.0.1:<http_bridge_port>`
   (§5.4), so their HTTP callbacks ride the local Gateway HTTP bridge and `STREAM_TAG_GATEWAY_HTTP` into the Gateway's
   main HTTP listener. On a first boot (no `node_token` yet) bootstrap SUBSCRIBEs `enroll_result` before PUBLISHing
   enroll and waits (bounded, 5s) for the reply before announcing NodeReady, so the Gateway does not route work to a
   node that has no credential to hand out yet (§5.5).
6. `NodeEnroll` gains optional `device_pubkey`; the pin table is the single source of truth: **already pinned →
   must match** (mismatch, or a missing pubkey, fails the enroll — stops a post-TOFU key swap); **not pinned → the
   presented `device_pubkey` is written into the pin table**, so a LAN enrollment pins the key before any tunnel
   Hello arrives. The check runs only for an **accepted** enroll and before the one-time token is consumed, so an
   unauthorized caller cannot squat a `node_id`'s pin and a rejected key does not burn the operator's token.

Already enrolled on the LAN, later switched to tunnel: Hello's pubkey MUST equal the enrolled pin; otherwise
Rejected until ops clear the pin / re-enroll.

P1 does **TOFU binding only**; key rotation (mirror relay `RotateKey` semantics under the node-tunnel prefix) is P2.

### 5.3 `/node-tunnel` mounting and auth (aligned with `/mqtt`)

- **One route, two mounts**: main listener `:19876` and remote listener `127.0.0.1:{relay.remote_http_port}`.
- **Mounted after `build_router`** (identical to `/mqtt` — see `server.rs` LAN MQTT bridge / `remote_listener.rs`):
  **outside** the HTTP bearer / permission / admin layers. Device auth completes only on the control-stream handshake
  (credential + Ed25519 challenge-response, §5.2).
- **No** user JWT, **no** `X-ACowork-Node-Token` (the remote surface already rejects that header). No other remote-listener
  path is opened to `node:*`.
- When the main listener's outermost peer-IP allowlist would be skipped because the route sits outside the layer stack,
  the handler re-checks the allowlist (same pattern as `lan_mqtt_bridge`).

### 5.4 CLI (settled)

| Flag | Meaning |
|---|---|
| `--gateway host:port` | **Unchanged**: MQTT broker address (LAN / direct). Still parsed by `split_gateway` (`adapter/cli.rs`). |
| `--gateway-tunnel <ws\|wss URL>` | **Sole tunnel opt-in**. When set: MQTT dials **only** the Node-local bridge; `--gateway`'s host:port is **not** used for dialling (may remain for display/logs, or be omitted with the tunnel URL host used as the display name). |
| `--gateway-http-base <http URL>` (Runtime) | **Gateway HTTP callback base** (env `ACOWORK_GATEWAY_HTTP_BASE`). **Both modes** now inject `http://127.0.0.1:<http_bridge_port>` from the Node (unconditional since §5.7; tunnel-only before that); when absent the Runtime derives `http://{--gateway-host}:{gateway_http_port}` exactly as before (byte-identical fallback). When set: every Gateway HTTP callback URL uses that base as its origin, and — **only for catalog entries the Gateway publishes as `gateway_hosted`** — the origin is rewritten to that base at connect time (path/query preserved, nothing written to disk). Third-party MCP URLs keep their own origin (§5.8). |

Do **not** overload `--gateway` with `wss://` — that would fork the existing `host:port` contract. In tunnel mode
`--gateway-http` does not participate in data-plane reachability (the Gateway hits `:19900` through the tunnel); a
Runtime's callback egress is pointed at the Node-local HTTP bridge via `--gateway-http-base`, and the Node's own Gateway
HTTP calls (memory migration, …) override `config.gateway_http` with that bridge address too.

### 5.5 Other touch points

- **Prerequisites (inside P1)**: `NodeIdentity` gains a persisted device-key field; `NodeEnroll` (`mqtt_payload.proto`)
  gains optional `device_pubkey`.
- **Change surface**: Gateway `proxy.rs` / `shell_proxy.rs` (tunnel over yamux) / `lsp_proxy.rs` (tunnel → 503; optional defence in depth:
  the Node tunnel endpoint also rejects `/lsp/*`, `/relay/*`). **The Node reverse-proxy router does not change**;
  Runtime changes in two places only: Gateway HTTP callback URLs go through
  `model::config::{gateway_http_origin, gateway_http_url}` (explicit `--gateway-http-base` first, fallback
  `http://{gateway_host or 127.0.0.1}:{defaults::gateway_http_port()}` byte-identical to the old formula);
  at connect time — never on the way to disk — `resolve_gateway_hosted_urls` rewrites the origin of catalog entries
  the Gateway declares `gateway_hosted` (only with an explicit base; path/query kept). Third-party MCP URLs are
  passed through byte-for-byte: their origin is the vendor's, not the Gateway's (§5.8). Desktop sees no breaking
  change: `link_mode` gains `unavailable` and
  `LspTab` filters both `tunnel` and `unavailable`.
- Config on both sides: `node_tunnel.enabled` (Gateway refuses the handshake / Node does not dial).
  Gateway defaults to **true** — relay mode works out of the box with no server config edit; the gate is the handshake
  credential plus the Ed25519 device-key challenge-response (§5.2), and `enabled = false` answers 503 on the route
  (the rollback switch for the whole feature). Node still dials only when `--gateway-tunnel` is set (which accepts
  `ws://` / `wss://` only — anything else is a startup error); when spawning the local Node the Desktop keys off
  **how the Gateway saw the request** (`/api/status.remote_origin`, §4): only a machine that reaches the Gateway
  **over the relay** gets `--gateway-tunnel wss|ws://<host>[:port]/node-tunnel` (`https→wss`, `http→ws`, explicit
  port kept); one that reaches it directly — loopback and LAN addresses alike — stays on the direct `--gateway`
  dial. **MUST NOT** guess from the URL's shape (loopback or not, `https` or not): a LAN address is non-loopback
  too, and a self-hosted LAN Gateway can be `https`, and both would be pushed onto the tunnel for nothing.
- **Handshake hardening**: the control stream, `Hello` and `Proof` each carry a 10s deadline; at most 512 tunnels
  are accepted concurrently and 512 handshakes may be in flight (503 beyond either); a `Hello` without a valid
  credential is `Rejected` — the route is outside the bearer gate, so an unauthenticated peer must neither hold a
  yamux driver and its tasks open by never sending a frame nor squat a `node_id`'s TOFU pin.
- **Session epochs**: `NodeTunnelRegistry` hands out a monotonic epoch per tunnel; `touch` / `remove_if_current`
  must match it, so a stale control loop cannot tear down a newer session.
- **HTTP over the tunnel**: request bodies stay fully buffered (callers hand us `&[u8]`), response bodies **stream**;
  `RESPONSE_HEADER_TIMEOUT` 30s, `CONNECT_TIMEOUT` 5s, 32 concurrent requests per node (the backpressure valve),
  idle connections dropped after 30s.
- **The pin table lives in the model layer** (`model/node_tunnel_pins.rs`): check + persist + in-memory publish
  happen under one lock, persist first, publish second.
- **Bridge port persistence and endpoint stability**: the Node persists the two loopback bridge ports (MQTT / Gateway
  HTTP) in `{home}/tunnel_bridge_ports.json` and prefers them on restart (falling back to an ephemeral port and
  rewriting the file only if taken; the file is replaced atomically via a same-directory temp file + rename so a torn
  write cannot fall back to ephemeral ports); the bridge listeners are bound once for the supervisor lifetime and do
  not change across tunnel reconnects. Running Runtimes and orphan Runtimes re-adopted by `--mqtt-port` after a Node
  restart (ADR-055 §6.19) therefore keep dialling the same endpoints. The Node's own `config.gateway_http` is
  also overridden with that local HTTP bridge address.
- **First-boot credential ordering**: bootstrap SUBSCRIBEs (including `acowork/nodes/{id}/enroll_result`) before it
  PUBLISHes enroll (with clean session the reverse order drops the reply); a tokenless first boot waits (bounded, 5s,
  with a watch generation counter so a previous session's stale reply cannot satisfy it) for `enroll_result` before
  announcing NodeReady; control-command handling prefers the live identity's `node_token` over the MQTT edge snapshot
  that may lag one enrollment behind.
- **Both sides share one yamux configuration** (`acowork-core::node_tunnel::tuning::yamux_config`): `max_num_streams`
  256 (real concurrency ceiling is 32 Gateway-opened in-flight HTTP + 8 pooled idle HTTP + 64 MQTT bridges + 128
  Gateway HTTP callback bridges + 1 control stream = 233; the caps share `tuning.rs` constants and a compile-time
  assert keeps the sum ≤ 256; still below yamux's 512 default), a 128 MiB connection receive window (yamux asserts
  `window ≥ 256 KiB × streams`; 256 × 256 KiB = 64 MiB; 128 MiB leaves autotuning room and makes the per-tunnel
  buffered-byte ceiling something an operator can multiply), and `split_send_size` 32 KiB (default 16 KiB — it can go
  no higher: with a single-task driver, one frame is the head-of-line delay every other stream pays).
- **Observability adds no HTTP route**: the Gateway has no `metrics` registry, and `/api/*` is bound by the ADR-087
  permission-route red line — touching the permission table for one debug route does not pay off. The surface is
  **atomic counters** (`adapter/node_tunnel/stats.rs`): every bump lands in the session *and* in the Gateway totals (a
  superseded session's numbers must not vanish), readable two ways — one structured log line with the counts when a
  session closes, and an in-process `NodeTunnelRegistry::totals()` snapshot left for a future exposure point.
  `CountersSnapshot` accounts per tag: `http_*`, `mqtt_bridges_{opened,refused}`,
  `gateway_http_bridges_{opened,refused}`, `inbound_streams_refused`.

### 5.6 One entry point for the data plane (P1 gap closed, 2026-12-23)

After ADR-134 landed, gaps were found in **both** directions. The symptoms differ, the root cause is the same:
**reachability between the Gateway and a node was decided per call site inside the adapter**, and in relay mode a node
advertises its private address, which the Gateway cannot dial. The fix is not a shared helper in the adapter — the
policy moves to the domain layer and the entry point to a service seam, per ADR-133.

**Gateway → Node**, in three layers:

- **Policy → domain** (`middleware/domain/mqtt_control/node_transport.rs`): `decide_plane(PlaneFacts)` takes facts
  only — `is_local` / `tunnel_open` / `online` / `advertised` — and answers `NodeDataPlane::{Tunnel, Direct{endpoint},
  Unavailable{reason}}`. URL shaping (`package_download_target` / `direct_package_download_url` / `dispatch_url_host`)
  plus `MAX_NODE_BODY`, `CONNECT_TIMEOUT`, `DEFAULT_CALL_TIMEOUT` live in the same module. The tunnel registry is an
  adapter fact injected by the caller; the policy itself never touches transport.
- **Entry point → service seam** (`service/node_transport.rs::NodeTransportService`, same shape as the existing
  `node_topology` / `runtime_endpoint` / `relay_tunnel` seams): `plane()` reads the registry once and returns the
  endpoint with the answer (call sites no longer look it up a second time); `tunnel_open()` serves proxies that only
  need to know whether this is a tunnel; `call(node_id, NodeRequest)` carries the buffered control-plane RPC — the
  seam attaches the node token (node HTTP is fail-closed on that header once enrolled, ADR-055 Phase 5a), forwards
  request headers minus hop-by-hop, bounds the whole call with the caller's timeout, applies one body cap on both
  paths, and turns a read failure into an error instead of a silent empty body; `package_download_url()` shapes the
  download URL handed to the node. Wiring happens in `adapter/http/server.rs`, after the tunnel registry exists.
- **Streaming is the explicit exception**: the agent proxy, the shell WS and the LSP WS pump their own bytes and only
  ask the seam for `plane()` / `tunnel_open()`. Pushing streams through a buffered API would be a break, not a
  unification — at that layer "one entry point" means one **decision**.
- **Call sites**: rename, fs/browse, the node storage report and cleanup (each keeps its 3 s budget) and lsp-admin
  (node response headers preserved; `/install` and `/uninstall` carry no total timeout) all go through `call()`; a
  node's 4xx/5xx is passed through by `ApiError::from_node_status` instead of being flattened into 503 with the
  validation message swallowed. Each of them dialled `http_endpoint` directly before and therefore failed in relay
  mode (`Failed to reach node '…'`). `adapter/node_tunnel/routing.rs` now only injects the tunnel fact and labels
  `link_mode` for `/api/nodes` — neither the decision nor the transport is re-implemented anywhere else.
- **Node → Gateway**: the package-download URL is built in exactly one place,
  `middleware/domain/mqtt_control/node_transport.rs::package_download_target()`. **With a live tunnel it is bridge-relative**
  (`/api/packages/{id}/download`); in direct mode it stays absolute (with the Gateway's real HTTP port, so a
  non-default `http.port` still works). On the node side,
  `middleware/common/package_download.rs` resolves a relative URL against the node's own Gateway HTTP base (tunnel
  mode: the local bridge `127.0.0.1:<bridge>`; direct mode: `http://{gateway_host}:{mqtt_port+1}`) and downloads with a
  pooled client under a timeout — a fresh `Client::new()` with no timeout lets a hung download hold the install gate
  open forever. The URL handed out
  before was the Gateway's advertise address — unreachable by a tunneled node when the Gateway sits behind NAT, so the
  install failed at the **download** step.
- **Known boundary**: CLI dispatch (`acowork-gateway install --node …`) is a separate process and cannot see the tunnel
  registry → it calls `direct_package_download_url()` explicitly and emits an absolute URL. Installing to a tunneled node goes through the HTTP API (the Desktop's
  install path), which knows the tunnel state.

### 5.7 Unconditional local bridge + swappable upstream (2026-12-24)

§5.4 used to confine the local bridge to tunnel mode (a direct Runtime got the real `--gateway host:port`). The cost showed
up on a **network change**: the Node's `--gateway` / `--gateway-tunnel` are frozen at spawn, so after moving from a LAN
Gateway to relay (same `gw_id`, so ADR-136 says this is not a Gateway switch and the Desktop leaves the Node alone) the old
process kept redialling the dead LAN address, and its Runtimes with it — the only way out was killing the process by hand.
Restarting the Node also restarts its Runtimes and interrupts in-flight tasks, so "kill whenever the URL changes" is not the
fix. The bridge is promoted from tunnel-only plumbing to the **sole data-plane entry point**:

- **The bridge is permanent and upstream-agnostic**: the MQTT and Gateway HTTP bridges are bound once per supervisor lifetime
  (ports from §5.5's `tunnel_bridge_ports.json`) and are bound in direct mode too. The Node's own MQTT client, the Runtimes it
  spawns (`--gateway-host 127.0.0.1 --mqtt-port <bridge> --gateway-http-base http://127.0.0.1:<http_bridge>`), their Gateway
  HTTP callbacks and the Node's own Gateway HTTP calls (`config.gateway_http` is always the bridge) only ever know the bridge
  endpoints — never the upstream.
- **The upstream is swappable state**: the supervisor holds `GatewayUpstream::{Direct{host,mqtt_port,http_port}, Tunnel{url}}`.
  Direct: each bridge accept dials `host:mqtt_port` (the HTTP bridge dials `host:http_port`) and copies both ways — **both
  ports travel with the upstream**, the bridge never guesses `mqtt + 1`, so a Gateway whose HTTP listener was moved with
  `--gateway-http` is still dialled correctly (the fact is pinned by `NodeConfig::gateway_http_port` and the `PATCH` body's
  `gateway_http_port`; the pairing is only the default). Tunnel: the same yamux session logic as before, with each accepted
  local connection opened as a `STREAM_TAG_*` stream. Neither listener is ever rebound for an upstream swap, so the ports
  never drift — which is exactly what makes §5.5's `--mqtt-port` orphan-Runtime re-adoption hold.
- **Swap = one HTTP call, no process change**: the Node gains `PATCH /node/gateway`
  (`{gateway, gateway_tunnel?, gateway_http_port?}`, behind the `middleware::common::auth::guard` node token, on the Node
  proxy port `:19900`) which writes the upstream into a watch and `force_reconnect()`s its own MQTT client;
  `validate_tunnel_url` thus moves down to `model/config.rs`, shared by the CLI and the route. **Every call is a new
  generation** (the watch carries a monotonic generation): asking again for the upstream the link is already on means "dial
  it again now", not a no-op — the caller may be reacting to a session stuck in backoff against a dead socket — and an
  `A → B → A` flap is recognised by generation rather than by value. The Desktop's `set_gateway_config`, on a same-`gw_id`
  address change (`is_gateway_switch` false), now calls this route instead of doing nothing (with `gateway_http_port` taken
  from the address it just reached), and only after a probe confirms `:19900` is this Gateway's Node; not running never
  blocks the config write.
- **An orphan Runtime's ownership is its `--node-id`, not its port**: the port a Runtime dials belongs to the Node's bridge
  and moves whenever the transport does (this section moves direct mode onto the bridges), so keying ownership on it would
  disown the Node's own children on that very upgrade. `RuntimeCandidate` therefore parses `--node-id` and `is_own_runtime`
  compares node ids first, falling back to the port only for a Runtime predating that flag (ADR-055 §6.19).
- **Runtimes are carried onto the new upstream by their own MQTT keepalive**: connections under the bridge break on the swap
  (the tunnel session is aborted, or the old direct TCP is already dead), and a Runtime reconnects to the same
  `127.0.0.1:<bridge>` — nothing needs restarting and in-flight tasks are unaffected. Recovery costs its keepalive interval,
  not forever.
- **Still open**: automatic (untriggered) failover — deciding the current upstream is dead and moving to the tunnel on its
  own — remains in §7 P2; this change is Desktop-triggered only.

### 5.8 Which URLs follow the bridge: decided in one place by `gateway_hosted` (2026-12-29)

§5.7 made the bridge unconditional, so `--gateway-http-base` is injected unconditionally — which retires the premise that
"a base means this hop is tunnelled". The catalog URL rewrite was built on exactly that premise, so it also rewrote
third-party MCPs (dashscope's TextGenerateImage / EnhancedSearch / WebFetch) to
`http://127.0.0.1:<http_bridge>/api/v1/mcps/<name>/mcp`, where they hit the Gateway's own `auth_middleware` and got 401
`malformed token`. The root cause is not a misplaced rewrite, it is the absence of a rule:

- **R1 Classification is an explicit field, never an inference**: `McpRef.gateway_hosted` (proto field 12) and
  `McpServerConfigDef.gateway_hosted` (serde, default false) mark "this MCP is installed on the Gateway and served by
  it" (pm / doc / memory / app …). **The Gateway stamps it on publish, the Runtime only reads it** — never inferred from
  the url's shape, the presence of a node token, or an empty base. Entries the Gateway builds from `resource_cache` are
  always `false`, and in the catalog edit API the field is server-owned: a client edit may not raise it from false to true.
- **R2 Only hosted entries get a new origin**: a `gateway_hosted` entry's origin is always the Gateway's (at connect time
  the current `gateway_http_base`, path/query kept); every other entry is a third party's, keeps its own url, and is
  passed through byte-for-byte.
- **R3 The rewrite happens at connect time; transient addresses never reach disk**: `resolve_gateway_hosted_urls` runs
  beside the existing `resolve_node_token_template` in `mcp_manager`'s single funnel and only touches the in-memory copy,
  so `agent_mcp.json` keeps the canonical url (`https://dashscope.aliyuncs.com/...`) and no `127.0.0.1:<bridge port>`
  is ever written out.
- **R4 Identity excludes the resolved origin**: an entry's identity is still its name plus the publisher's canonical url,
  so a changing bridge port never changes identity — hence `is_gateway_published`'s name+url anchor stays as it is and
  its existing anti-escalation guarantee is not weakened by this section.
- **R5 The new topology only changes how the Gateway is reached**: bridge / tunnel / direct swap the path to the Gateway;
  none of them changes who or where any MCP service itself is.

The shapes that violate R2/R3 (`rewrite_http_origin` on a persistence path, or applied to a non-`gateway_hosted` entry)
are held out by a redline in `dev/ci.sh`.

## 6. Rejected

| Option | Why rejected |
|---|---|
| HTTP-over-MQTT | ~90 handlers would need two paths; violates ADR-034 (one semantic, one transport); flow control, chunking and dedup rebuilt on pub/sub; the MQTT packet ceiling (10 MiB) and 1 MiB in-flight window stall large files |
| Port mapping / Tailscale | Exposes `:19900`; fallback only |
| WebRTC / QUIC P2P | Already a non-goal in design 24 §1.3 |
| Move everything to MQTT events and delete the proxy | Huge change, breaks existing contracts, and ADR-009 forbids the Gateway reading `install_path` |
| Reuse `relay::ControlFrame` for the Node handshake | Roles are reversed and the PROOF prefix would cross protocols; a new module costs less than the confusion |

## 7. Phases and rollback

- **P0 spike (no production change)**: reuse / extend the `relay_full_path_e2e` harness to prove byte transparency —
  64 MiB upload, 2 MiB chunks, shell WS idle for 5 minutes. Rollback = none needed.
- **P1**: device key + `--gateway-tunnel` + tunnel + per-node routing + `link_mode`; `node_tunnel.enabled` on both sides.
  **P1 ships both forms**: A direct and B BYO relay; **the platform hosts no relay**. Rollback = switch it off, behaviour equals today.
- **P1 acceptance**: one WAN-mode case (node outbound only, no inbound port) covering the `/agents` list, workspace file
  read/write and shell WS.
- **P2**: direct↔tunnel failover (the Desktop-triggered upstream swap has shipped, see §5.7; the automatic decision has not), `Body::from_stream` streaming, per-node metrics, device-key rotation.
- **P3**: per-stream-kind accounting (by tag, not just a "tunnel online" boolean), yamux tuning, fault injection + soak.
- **P3 acceptance** (`adapter/node_tunnel/wan_e2e.rs`): 50 requests share one pooled stream and reach the totals; a
  session torn down while a request is in flight fails that request fast (not at the 30s header timeout); a silently
  dead transport reaps its session on its own; a full table refuses the upgrade with 503 and counts `rejected`.
- Mixed versions are safe: an old Node has no tunnel → today's behaviour; an old Node dialling manually without `credential` is `Rejected` (`credential required`) by a new Gateway; a new Node meeting an old Gateway → handshake
  404 → backoff reconnect, harmless.

## 8. Risks and open questions

- **R1** The relay's per-connection rate limiting assumes short-lived clients (design 24 §5.5); a long-lived tunnel must
  be confirmed not to trip it (hit a BYO relay with a long-lived connection during P1 acceptance).
- **R2** One TCP, one yamux: a large file transfer blocks the same node's shell keystrokes (head-of-line), accepted for
  v1, measured in P2.
- **R3** Full buffering + 128 MiB connection window: WAN latency is visible.
- **OQ1** Whether to fall back to `direct` when the tunnel is down (decided in P2; P1 = no fallback, the request fails
  and `/api/nodes` states the reason).

## 9. Compliance boundary (mainland China)

| Form | Operated by | Verdict | Basis |
|---|---|---|---|
| A direct (**P1 main line**) | the Gateway's own public entry (registered domain + TLS 443) | **Compliant**: an ordinary client/server connection, no third-party relay, no tunnelling | — |
| B BYO relay | the customer's own in-country ECS (`acowork-relay` is already the BYO tier, never bundled into Desktop builds) | **Compliant** provided: in-country ECS + ICP registration + **self-use** (no access/interconnect service offered to others) | [`docs/runbooks/relay-selfhost-cn-deploy.md`](../../runbooks/relay-selfhost-cn-deploy.md) §0.1/§0.3: self-built self-use is not a telecom business and needs no value-added telecom licence; ICP registration is required |
| C platform-operated public relay | ACowork | **Not done**: offering tunnelling/interconnect access is a telecom business requiring a value-added telecom licence | product red line |
| D offshore relay | — | **Not done**: cross-border data + a domain that cannot be registered | data-export compliance |

Further red lines: standard TLS 443 + WebSocket only, no protocol obfuscation; the relay stays a pure byte pipe (no HTTP
parsing) and persists no content; connection metadata logs are retained ≥ 6 months per the Cybersecurity Law, owned by
whoever operates the relay (the customer).

**Form coverage matrix (settled)**: Gateway publicly reachable → A; **Gateway behind NAT → B only** (customer-built
in-country relay), no third fallback; neither available → an external Node is **not supported**, LAN nodes keep using
`direct`. In that case `/api/nodes` MUST give a readable reason (no relay / tunnel not established) and MUST NOT fail silently.
