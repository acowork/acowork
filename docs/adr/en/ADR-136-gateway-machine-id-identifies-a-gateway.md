# ADR-136: A Gateway Is Identified by Its Machine Id (`gw_id`), Not by Link Mode + Address

**Status**: Accepted (2026-12-24)
**Date**: 2026-12-24
**Decider**: 大鱼
**Amends**:
- [ADR-115](./ADR-115-desktop-single-server-address-model.md) §"explicit relay entry" — the relay-mode knob is deleted (`relayActive` / `setRelayGateway` / the settings connection-kind radio + separate relay field); the mode is derived from the address alone
- ADR-055's implementation detail "a Node's identity is filed under the Gateway address": the bucket key becomes `gw:{gw_id}`

**Depends on**: ADR-055 (Node topology), ADR-114 (account system decoupled from network topology), ADR-115 (single address model), ADR-134 (reverse tunnel)

---

## 1. Problem

One Gateway, reached at different addresses, is treated as **two** Gateways by Desktop and Node:

```
identity bucket key = link mode + gateway address (host:mqtt_port)
```

Measured on this machine (`~/.acowork/acowork-node/identity.json` — one Gateway, three buckets, three `node_id`s):

| bucket key | node_id |
|---|---|
| `127.0.0.1:19875` | `4103782e-…` |
| `192.168.3.67:19875` | `25445c85-…` |
| `293471cd-….relay.acowork.cn:19875` | `182aec8f-…` |

So after switching this machine from relay to direct (same LAN): the Gateway keys nodes by `node_id`, saw a brand-new node with no bots, and showed the original one offline.
Clicking `switch gateway server` back to the relay address minted a third node. A second defect amplified it:
`settingsStore.switchGateway()` hard-codes `commitGatewayUrl(url, false, false)`, so returning to a relay device domain always wrote the mode as direct.

The root cause is one design flaw, not two bugs: **a Gateway already has an identity (`gw_id`), yet link mode + address was used as that identity.**

## 2. Decision

**One Gateway = one `gw_id` = one identity.** The address and the path to it (direct / LAN / relay) are only **how you reach it** and take no part in identity.

| Decision point | Conclusion | Why |
|---|---|---|
| Where the id comes from | Reuse the relay's `gw_id` (`relay_identity.json`, UUID v4) and **mint it unconditionally at boot**; no second `gateway_id` | Two ids for one thing drift apart |
| Publication | `GET /api/status` gains `gw_id` (public path, readable before login); `/api/relay/status`'s `gw_id` is unchanged | The front end and launchers need it before connecting |
| Bucket key | `acowork_core::addr::gateway_bucket_key(id, addr)` → `gw:{gw_id}`; falls back to `host:port` only when there is no id (older Gateway) | The loopback / LAN / relay addresses of one Gateway land in one bucket |
| Who passes the id | Both the Gateway spawning a Node (`startup/node_manager.rs`) and Desktop spawning one (`commands/gateway.rs::create_local_node`) pass `--gw-id` (`ACOWORK_NODE_GATEWAY_ID`) | The launcher already knows which Gateway it is talking to |
| Node dedup / probe | Desktop compares `node_id` only, never a gateway key; `set_gateway_config` decides "did the Gateway change?" by `gw_id` | Same node_id at another address is still us |
| Legacy data | On the first run with an id, the legacy bucket of the **currently dialled address** is adopted into `gw:{id}` (keeping `node_id` / `node_token` / installed bots) | Upgrade must not lose a node or its bots |
| Mode knob | **Deleted**: `relayActive`, `STORAGE_KEY_RELAY_ACTIVE`, `setRelayGateway`, the settings connection-kind radio and the separate relay field | The user types one address |
| Mode derivation | `deriveGatewayMode(url)`: loopback → `local`, `https` → `relay`, anything else → `remote` | `relay_mqtt_wss_url` already accepts `https` only — the scheme is the only honest signal |

## 3. Landing points

| Layer | File | Change |
|---|---|---|
| model (innermost) | `core/acowork-core/src/addr.rs` | `GW_ID_KEY_PREFIX` / `normalize_gateway_id` / `gateway_bucket_key` |
| model (Gateway) | `acowork-gateway/src/model/gateway_identity.rs` | The identity itself: `machine_gw_id()` (`OnceLock`, minted unconditionally), `identity_path()`, `RelayIdentity`; `adapter/relay/identity.rs` is a re-export shim |
| Gateway | `adapter/http/routes.rs` | `SystemStatusResponse.gw_id` |
| Node | `acowork-node/src/model/identity.rs`, `middleware/common/store/identity.rs` | `NodeIdentity.gateway_id`, `bucket_key()`, `load_or_create(…, gateway_id)` + legacy adoption, `load_for_or_only`; `load_for` falls back from an address to the single `gw:{id}` bucket carrying that `gateway_addr` (id-less launchers: manual CLI, supervisor unit) |
| Node | `adapter/cli.rs` | `--gw-id` / `ACOWORK_NODE_GATEWAY_ID`, `NodeConfig.gw_id`, `identity_key()` |
| Desktop (Tauri) | `commands/gateway.rs`, `state.rs`, `gateway_client.rs` | `identity_keys()` / `current_identity_keys()`, `connected_gateway_id`, `set_gateway_config` switching on `gw_id` |
| Desktop (front end) | `stores/settingsStore.ts`, `lib/gatewayUrl.ts`, `components/settings/SettingsPage.tsx` | `relayActive`, the connection-kind radio and the relay field removed; the Gateway ID row stays |

## 4. Rejected alternatives

| Alternative | Why rejected |
|---|---|
| Mint a `gateway_id` alongside `gw_id` | Two identities for one machine — a third bug about which one wins |
| Try direct and relay simultaneously and take whichever connects | Relay MQTT needs the account access token (`gateway_auth.current_access_token()`), so it is not a mechanical probe; and `mqtt_transport` already reads only the scheme, so the transports no longer differ |
| Keep `relayActive` and just fix the one line in `switchGateway` | The symptom goes away, the address stays part of identity — a LAN address change still mints a new node |

## 5. Known ceiling (`ponytail:`)

Adoption only claims the legacy bucket of the currently dialled address; the other historical address buckets of the same Gateway (the two left in the table above) are **not** cleaned up automatically,
so the Gateway keeps their offline node rows until the user deletes them. Upgrade path: on boot the Node fetches the Gateway's node list and merges the bucket whose `node_id` the Gateway knows with the most installed bots.

## 6. Rollback

Make `gateway_bucket_key` always return the address key and the old behaviour is back; `gateway_id` is `serde(default)`, so existing files keep parsing.
