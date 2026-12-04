# ADR-127: A Hosted App's Client-Side UI — Installation Splits into a Host-Side Service and a Client-Side UI, and `disable` Becomes the User's

**Status**: Accepted (2026-12-03; user ruling: "the app is local, the file is remote — not both remote"; "installation has two parts: the backend service and the frontend UI"; "MCP has its own switch, so installed does not mean MCP is on — which makes the only difference between `disable` and `uninstall` whether the installed files are still there; letting `disable` affect only the frontend keeps users from interfering with each other, and if you really want to turn it off, `uninstall`". 2026-12-04 amendments: "cache key is the version, not `AppDto.fingerprint` (that is the signing-certificate fingerprint)"; "install is already split front/back — uninstall must split the same way"; "frontend and backend use the same complete `.app`; each side only uses what it needs — UI on the client, non-UI on the host — no second artifact")
**Date**: 2026-12-03
**Decision maker**: Nicholas

**Related**:
- [ADR-116](./ADR-116-hosted-application-framework.md) (hosted application framework: process / reverse proxy / catalog / iframe shell)
- [ADR-121](./ADR-121-hosted-app-dual-canvas.md) (dual canvas: user surface vs agent workspace file)
- [ADR-115](./ADR-115-desktop-single-server-address-model.md) (Desktop has one server address; `local` / `remote` is an inference)
- [ADR-123](./ADR-123-gateway-unified-cache-management.md) (cache / data split; the governance shape for a client cache)
- [ADR-069](./ADR-069-mcp-tool-level-optin.md) (MCP tool-level opt-in), [ADR-055](./ADR-055-remote-runtime-node-topology.md) (the Node service hosts Agent Runtimes only)

> The Chinese document is the source of truth; this translation is maintained in the same commit.

---

## 1. Decision summary

### 1.1 One sentence

**A hosted app installs in two halves and uninstalls in two halves: the host-side service (process + MCP, shared by the whole host, `install` / `uninstall`) and the client-side UI (the `ui/` tree taken from the same complete `.app`, cached per machine per version, `ui_install` / `ui_uninstall`, which the user may disable).** `disable` drops from a host-level switch to a local user switch; to actually stop the service, `uninstall` it.

### 1.2 Decision table

| # | Decision | Conclusion |
|---|---|---|
| D1 | Install / uninstall responsibility | Symmetric front/back split, see §3.1. `install` = install the service on the host and land the process; `ui_install` = cache that app's UI **on this machine**; `uninstall` = remove the host service; `ui_uninstall` = clear this machine's UI cache. The four are independent and may complete separately; a host uninstall MUST NOT cascade-clear other machines' UI caches |
| D2 | Cache key | `{app_data}/acowork/app-ui/{app_id}/{installed_version}/`. The key is the host's current `AppDto.installed_version` (falling back to `version`). MUST NOT use `AppDto.fingerprint` — that is the signing-certificate fingerprint and does not change when the same signer ships a new version |
| D3 | Content source | Frontend and backend use **the same complete `.app` artifact** (a local file or the app gallery — the same source either way). No "backend package / frontend package" split: both sides receive the full artifact; the host uses only the non-UI half (`bin/`, the `[process]` / `[mcp]` sections of `app.toml`, app data); the client uses only the `ui/` subtree |
| D4 | Install state | Desktop derives four states, §3.2. State MUST NOT be reported back to the Gateway: client state belongs to the client, otherwise a shared host would have to store frontend state for every user on every machine |
| D5 | `disable` | Moves to the client: a locally persisted `hidden`, affecting only one's own nav and iframe — never other users, never MCP |
| D6 | Host-side switches | Only `install` / `uninstall` and `mcp.auto_inject` remain. The `AppRegistry` `disabled` set loses its UI semantics; if "stop the process but keep the files" is ever needed, it becomes a separate host-level `stop`, not a reuse of `disable` |
| D7 | Delivery path | The Gateway serves the `ui` channel as cacheable, compressible static bytes (`Cache-Control: public, max-age=31536000, immutable` + brotli + streamed). Content-hashed filenames already satisfy the `immutable` precondition |
| D8 | Cache governance | The client bundle cache is a **cache class** artifact (deleting it only means re-downloading); `ui_uninstall` and the ADR-123 clear-cache entry are the same class of action. Governance follows ADR-123: visible and clearable on the Desktop side, never self-reported by the Gateway |

### 1.3 Invariants (red lines)

1. **MCP always lives in the native process, never in the wasm.** The wasm is only a UI: `/mcp`, `/health` and `/fonts` are all native routes.
2. **A hosted app's UI bundle MUST NOT depend on the origin it is served from.** This already holds: `openFile` / `saveFile` bytes travel over the postMessage bridge ([AppFrame.tsx:208](../../../apps/acowork-desktop/src/components/apps/AppFrame.tsx#L208)), and the host validates messages by `event.source`, not origin ([AppFrame.tsx:277](../../../apps/acowork-desktop/src/components/apps/AppFrame.tsx#L277)). A future hosted app that needs backend REST MUST go through a host proxy or an explicit base URL — never a bare same-origin relative path.
3. **The app process MUST stay on a loopback the Gateway can reach.** The proxy target is fixed at `127.0.0.1:{port}` ([registry.rs:34](../../../core/acowork-gateway/src/app/registry.rs#L34), [mcp_proxy.rs:62](../../../core/acowork-gateway/src/app/mcp_proxy.rs#L62)), and the Agent's MCP calls go that way.
4. **Desktop stays free of business logic.** The client only fetches bytes, stores bytes, and feeds the right version to the iframe.
5. **One artifact, each side takes what it needs.** Do not fork a second package for front vs back; the complete `.app` is the only distribution unit.

### 1.4 Explicitly out of scope

- Moving the app process onto the Desktop machine (MCP becomes unreachable at once; it would need app hosting in the Node service, per-node routing in the Gateway, and registration from behind NAT — a different track).
- Splitting the `.app` into "one for the backend, one for the frontend" (the user ruling is one complete package; MCP is not in the wasm, so there is no second backend half to ship).
- Forking any app's source to achieve localisation; the `.app` artifacts and the six repositories are unchanged.
- Keeping `disable` in the host-level registry.
- Using `AppDto.fingerprint` (certificate fingerprint) as the UI version key.

---

## 2. Background (facts)

- **Today**: the iframe's src points at the Gateway, `${getGatewayUrl()}/api/apps/{id}/ui/` ([AppFrame.tsx:147](../../../apps/acowork-desktop/src/components/apps/AppFrame.tsx#L147)), and the Gateway reverse-proxies it to the app process. With a remote Gateway the UI bundle crosses the network on every load.
- **Scale**: wordcraft's wasm is 162.7MB unpacked; gzip(6) 42.8MB (3.8×), brotli(5) 30.7MB (5.3×). No layer in the chain compresses today (neither the app's `ServeDir` nor the Gateway sets `Content-Encoding`), and the Gateway buffers the whole body ([proxy.rs:163](../../../core/acowork-gateway/src/app/proxy.rs#L163), `upstream.bytes()`).
- **No cache permission**: the `ui` channel sets no `Cache-Control`, while its filenames are content hashes (`wordcraft-web-16e814da5ace4a6c_bg.wasm`) — exactly the `immutable` case.
- **The data plane is already split**: document bytes already travel over the bridge, and the wasm makes no HTTP request at all (wordcraft-web has no `fetch` / `gloo_net`; even fonts arrive over the bridge). So "app local, file remote" already holds on today's data path; only the byte source is missing.
- **Install state is one-dimensional**: `AppDto` carries only `installed_version` / `installed_at` / `fingerprint` / `origin` ([api.rs:83](../../../core/acowork-gateway/src/app/api.rs#L83)), shared by the whole host; once `is_enabled` / `save_disabled` ([api.rs:268](../../../core/acowork-gateway/src/app/api.rs#L268)) turns it off, `resolve_app_port` returns `None` and the UI and MCP go down together.
- **`fingerprint` is not a content hash**: the install ledger's `fingerprint` is the signing-certificate fingerprint ([install.rs:470](../../../core/acowork-gateway/src/app/install.rs#L470) → `certificate_fingerprint`), used for `signer_mismatch` on upgrade; it does not change when the same signer ships a new version.
- **MCP already has its own gate**: the injected catalog filters on `is_enabled && m.mcp.auto_inject` ([app.rs:704](../../../core/acowork-core/src/app.rs#L704)) and is delivered over `acowork/global/mcps` ([global_resources_builders.rs:354](../../../core/acowork-gateway/src/mqtt/global_resources_builders.rs#L354)); an Agent may also add the server itself in the Tools panel. "Installed ≠ MCP on" already holds.

---

## 3. Decision detail

### 3.1 What each half owns (install and uninstall are symmetric)

| Dimension | Owner | Contents | Operations |
|---|---|---|---|
| Service | host (Gateway / Node) | the non-UI half of the complete `.app`: the `bin/` process, `/mcp`, `/health`, `/fonts`, the `[process]` `[mcp]` sections of `app.toml`, app data | `install` / `uninstall` |
| MCP availability | host (`mcp.auto_inject`) | whether `acowork/global/mcps` ships that server | toggle |
| UI | per machine / per user | the `ui/` static bytes from the same complete `.app` | `ui_install` / `ui_uninstall` / disable / clear cache |

Cross effects:

- A host `uninstall` removes only the service; UI caches on other machines may keep occupying disk until each does `ui_uninstall` or clear-cache (cache class, no data risk). When Desktop sees the host no longer has the app → derived `not_installed`; leftover local cache is not used for open.
- `ui_uninstall` clears only this machine's UI; the host service and MCP stay → derived `backend_only`.
- `disable` (local `hidden`) does not delete files — the only difference from `ui_uninstall` is whether the installed files are still there.

### 3.2 Derived states

| State | Condition | Desktop behaviour |
|---|---|---|
| `not_installed` | the host does not have the app | install button (host `install`); a leftover local UI cache must not open |
| `backend_only` | installed on the host, no local cache for the current `installed_version` | "install the interface" (`ui_install`; a partial-install hint) |
| `ready` | both halves present, not hidden | normal use |
| `ui_stale` | the cached version ≠ the Gateway's current `installed_version` | background `ui_install` of the new version; the old interface stays usable |

### 3.3 Transport and caching

- Both sides take the **complete `.app`** (gallery URL + package-level integrity check, or a local file pick); the host lands the non-UI runtime on the existing install path, and the client keeps / feeds the iframe only the `ui/` tree after extract.
- **The local `index.html` MUST be bridge-woven.** The packaged `ui/index.html` has **no** postMessage bridge — Craft adapters inject `dev/craft-bridge/hosted-bridge.js` only when serving `/ui/` live. After extract, client `ui_install` MUST weave that same template (fill `__APP__` with `app_id`); an unwoven cache entry MUST NOT be used as the iframe entry (fall back to the Gateway `ui` channel).
- `ui` channel responses: `Cache-Control: public, max-age=31536000, immutable` (`index.html` excepted, `no-cache`); `Content-Encoding: br` (falling back to per-request compression when precompression is unavailable); forwarded with `Body::from_stream` — full buffering is forbidden. That channel serves "not yet / mid `ui_install`" and rollback; once a client version cache hits, opening MUST NOT pull the bundle over the `ui` channel again.
- Derived-state version compare uses `AppDto.installed_version`; a local directory without the woven bridge counts as cache-not-ready (same as `backend_only`).

---

## 4. Consequences

**Upside**: opening a docx remotely transfers only document bytes; user A's `disable` / `ui_uninstall` affects neither user B nor the Agent; one `.app` needs no dual-package maintenance; the `/mcp` path and Agent tool availability are untouched.

**Cost**: the client downloads the complete `.app` but only uses `ui/` (bandwidth traded for a single artifact); the client gains a cache directory that needs governance (ADR-123 shape); `installed_version` no longer means "the user can open it", so every frontend check on that field must read the derived state instead; the UI semantics of `AppRegistry.disabled` must be removed (`save_disabled` is still needed for the host lifecycle).

**Rollback**: point the iframe's src back at the Gateway URL to restore the old behaviour; the client cache directory can be deleted wholesale with no data risk.

---

## 5. Rollout order

1. Gateway: cache headers + brotli + streaming on the `ui` channel (a standalone deliverable that fixes slow first loads on its own).
2. Desktop: the `ui` cache (download the complete `.app` / verify package integrity / keep only `ui/` / select by `installed_version`) and the iframe pointing at a local origin; add `ui_uninstall`.
3. Desktop: the four states of §3.2 and their UI; `disable` becomes the local `hidden`; install / uninstall verbs align with the two halves.
4. Gateway: remove the UI semantics of `disabled` so `resolve_app_port` is no longer driven by user intent.
5. Wire clear-cache / `ui_uninstall` into the ADR-123 shape.

---

## 6. Rejected alternatives

| Alternative | Why rejected |
|---|---|
| Install the whole app onto the Desktop machine (app and Desktop as one) | MCP lives in the native process and the proxy target is fixed at loopback, so a remote Gateway and its Agents lose it immediately; closing the gap means app hosting in the Node service, per-node routing and post-NAT registration — a different order of magnitude |
| Split the `.app` into a backend copy and a frontend copy | User ruling: one complete package, each side takes what it needs; MCP is not in the wasm, so there is no second backend half to ship |
| Add caching only, leave the install model alone | The first open still crosses the network with 100MB+ — which is exactly what the user waits for |
| Keep `disable` at the host level | One user's action then reaches other users and the Agent, while MCP already has its own switch — a host-level `disable` has no irreplaceable meaning |
| Let Desktop report frontend state back to the Gateway | On a shared host that means storing frontend state for every user on every machine — the same problem, relocated |
| Use `AppDto.fingerprint` as the UI cache key | It is a certificate fingerprint; same-signer upgrades never change it, so `ui_stale` never fires |
| Split install but leave uninstall one-dimensional | Contradicts the independent lifetimes of the two halves; either host `uninstall` cascade-clears every client's UI, or the client cannot remove the interface alone — both collapse back to a one-axis state |
