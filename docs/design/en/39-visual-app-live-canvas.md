# Design Doc 39: Live projection for visual hosted apps (cross-host · multi-Desktop · Gateway authority)

**Version**: 1.1 (2026-12-21; WordCraft / DeckCraft / GridCraft share the same contract, not only vector/design apps)
**Status**: Draft (not yet implemented)
**Depends on**: [Design doc 34](./34-hosted-application-framework.md) · [ADR-116](../../adr/en/ADR-116-hosted-application-framework.md) · [Design doc 35](./35-hosted-app-dual-canvas.md) · [ADR-121](../../adr/en/ADR-121-hosted-app-dual-canvas.md) · [Design doc 24](./24-cloud-relay-remote-access.md)
**Chinese source of truth**: [设计文档 39](../zh/39-visual-app-live-canvas.md)

> The Chinese document is the source of truth. This English counterpart is kept in the same commit by convention.
>
> On top of doc 35 / ADR-121 (“artifact = workspace file”), this document adds the contract for **strongest real-time feel while an Agent edits**. Doc 35’s “MCP must not attach the preview / follow only after save” is treated as **design debt** and is corrected here. Process hosting, reverse proxy, tickets, and catalog remain as in doc 34.
>
> “Canvas” in the Chinese title means **the document open inside a visual hosted app** (design file, vector art, word doc, deck, sheet, …)—not a platform whiteboard.

---

## 1. Positioning

When a user opens a Bot workspace file claimed by a **visual hosted app** in a Desktop preview, and the Agent edits that file through the app MCP, **every frontend that has that path open should see changes nearly in real time**—aligned with native Craft “attach to the open window: every tool call paints,” not “wait for `save_file` then full reload.”

Same DocSession + LiveHub contract for all of these (no second protocol per product kind):

| App | Typical artifacts | Desktop must follow when the Agent… |
|---|---|---|
| **VectorCraft** | `.vectorcraft` / svg, … | draws paths, edits shapes |
| **FigCraft** | `.figcraft` | builds UI, edits layers |
| **WordCraft** | `.docx`, … | edits body, styles, structure |
| **DeckCraft** | `.pptx` / `.deckcraft`, … | edits slides, layout |
| **GridCraft** | `.xlsx`, … | edits cells, sheet structure |
| Other `ui.canvas.kind = visual` (e.g. PdfCraft / LightCraft) | their `extensions` | follow the same contract |

| Decision | Value |
|----------|------|
| Target experience | **Strongest real-time**: successful MCP write → subscribed clients update ASAP (prefer incremental; full snapshot allowed as fallback) |
| Where the capability lives | **Third-party visual apps** (table above); platform does **not** ship a generic whiteboard / tldraw |
| Process location | App process on the **Gateway host** (`*-acowork`); Desktop does **not** run that engine |
| Desktop role | **Arrange**: open/close preview iframe, feed initial bytes, theme/locale; reach live via Gateway proxy |
| Topology | **Cross-host is the normal case** (Desktop ≠ Gateway); same machine is a special case |
| Multi-client | **One backend** + **many Desktops / windows** may open the same file; all are projections, not many MCP authorities |
| Disk | Workspace file remains the persistence authority; the live session is a runtime projection; save on a defined policy |

**Out of scope (non-goals / not in phase 1):**

- Platform-wide canvas; live WASM inside the chat transcript (windowed-row rule still holds)
- Human↔human multi-end CRDT co-edit (phase 1 is **Agent edits, humans watch**; human local edit vs fan-out is §7)
- Attaching MCP to **one** iframe as the sole engine (drops other clients)
- Desktop ↔ app `127.0.0.1` control / `--attach` as the primary path
- Mobile in phase 1 (contract reserved; implementation may follow)
- `kind = library` apps (DOC / PM): artifacts live in the app library, not this workspace-path contract (separate track)

---

## 2. Relationship to doc 35 / ADR-121

| Doc 35 / ADR-121 | This doc |
|---|---|
| Artifact key = `(instance, workspace, rel_path)` | **Kept** |
| MCP edits the workspace file; preview opens that path | **Kept**; live is a runtime projection on that path |
| “MCP must not attach the user’s left-nav iframe by default” | **Narrowed**: must not register an **unrelated user document** as the Agent backend; **must** allow (and expect) live subscribe for the path the Agent is editing (docs / decks / sheets included) |
| “Follow after save / preview is not an engine copy” | **No longer the default UX**: with subscribers, MCP mutates a **Gateway-side DocSession**, then fan-out; with none, Session + disk policy is enough |
| Chat cards must not embed a live iframe | **Kept**; the live surface stays in the editor pane / app-nav preview (same for Word / Deck / Grid as for design apps) |
| Gateway has zero app business logic | **Kept**: Gateway only proxies `/mcp`, `/ui/*`, and the **new live channel**; it does not interpret canvas semantics |

If ADR-121’s text conflicts with this document, implementation and acceptance win; land an ADR revision with this work.

---

## 3. Architecture

### 3.1 Overview

```
[ Desktop A ]                    [ Desktop B ]              [ Gateway host ]
 preview iframe                    preview iframe             {app}-acowork
 (WASM projection)                 (WASM projection)         (vector/word/deck/grid/fig…)
      │                                 │                    ┌──────────────────────────┐
      │  WSS via Gateway proxy          │                    │ DocSession(path) authority│
      └────────────┬────────────────────┘                    │ LiveHub: path → subs[]    │
                   │                                         │ POST /mcp → Session only  │
                   ▼                                         └────────────┬─────────────┘
         /api/apps/{id}/live/...  ◄──────── fan-out control/patch/snap ───┘
                   ▲
                   │
            Bot → Runtime → Gateway proxy POST /api/apps/{id}/mcp
```

### 3.2 Authority and projection

| Layer | Role |
|---|---|
| **DocSession** | One per `(canonical workspace_root, rel_path)` (or equivalent); MCP writes only here |
| **LiveHub** | All WebSocket (or equivalent) subscribers for that path; **fan-out** after a successful write |
| **iframe WASM** | Projection: apply patch/snapshot locally; **not** the sole MCP backend |
| **Workspace file** | Persistence: `save_file` on policy; crash recovery and no-subscriber authority still rely on disk |

### 3.3 Why not attach a single iframe

When many Desktops / windows open the same path:

- Attach client A → only A is live; B/C lag or conflict.
- Correct model: **one DocSession on the backend**, N frontends are subscribers.

With zero subscribers: MCP still hits DocSession (same as Headless); the Agent keeps working; the first preview connects, takes a snapshot, then receives increments.

---

## 4. Channels and protocol sketch

### 4.1 Paths (via Gateway proxy)

As in doc 34, the app process exposes routes that Gateway mounts under `/api/apps/{app_id}/`:

| App process | Gateway | Use |
|---|---|---|
| `POST /mcp` | `POST /api/apps/{id}/mcp` | Existing MCP (streamable-http) |
| `GET /ui/*` | `GET /api/apps/{id}/ui/*` | Static UI + bridge |
| **`GET`/`WS` live** (exact name at implementation, e.g. `/live`) | **`/api/apps/{id}/live`** | Subscribe / fan-out; **must** share UI reachability (including cross-host relay) |

Live **must not** require Desktop to dial the app’s private port on the Gateway host.

### 4.2 Subscribe

Once the preview is open with `?control=1` (or the app’s equivalent), and the document identity is known:

1. Open a connection to `/api/apps/{id}/live` (auth per doc 34: app session ticket / existing shell credentials).
2. Send `subscribe` with at least workspace coordinates (alignable with MCP’s workspace root) + `rel_path` (and `revision` if needed).
3. Server replies with `snapshot` (or equivalent full align), then pushes `patch` / control batches.
4. Close tab / switch file: `unsubscribe` or disconnect; LiveHub drops the subscriber.

Multiple windows on one Desktop for the same path = multiple subscriptions; each receives fan-out.

### 4.3 Fan-out payload (real-time priority)

| Priority | Shape | Notes |
|---|---|---|
| P0 goal | **Incremental**: control-method batches / engine ops applied via `window.<app>.request`-class APIs | Strongest feel, less flicker |
| P1 fallback | **Full document** bytes + client reload / `openFile` | Fast to ship, multi-end consistent; may flash |
| Optional | `screenshot` / `.preview.png` for chat-card thumbs | Does not replace canvas live |

Phase 1 may ship P1 for multi-end consistency, but must leave a P0 seam; the product goal remains P0.

### 4.4 MCP and Session

- Write `tools/call`: run on the DocSession (reuse upstream Headless/`Backend`), then fan-out on success.
- Read tools: read the Session (Session wins over disk until save policy runs).
- `open_file` / `save_file`: open or create Session; `save_file` writes Session back to the workspace (still confined by `X-MCP-Workspace-Root`).
- No Session and no file: fail per existing tool semantics; never fall into the process data_dir.

### 4.5 Desktop “arrangement”

- Opening a visual preview (auto or manual) should establish a live subscription (on failure: static `openFile` bytes + a visible non-live hint).
- When the Agent starts writing a path: prefer auto-open / focus that preview (reuse or strengthen doc 35 auto-open) so subscribers appear early.
- Desktop does **not** interpret canvas ops; it only keeps the iframe and Gateway live reachable.

---

## 5. Identity, isolation, security

1. **Path confinement**: subscribe and MCP stay inside the calling Agent’s workspace root (same as today’s acowork adapters).
2. **Who may subscribe**: signed-in user with preview rights for that Agent/workspace; ticket bound to `app_id` (doc 34 cross-app replay rules).
3. **Fan-out scope**: only connections subscribed to the **same path key**; never push A’s doc to B’s subscription.
4. **Cross-host**: live shares the UI entry and TLS/relay assumptions; no new “Desktop bypass to app port.”
5. **Agent presence (optional)**: push name/color/last-touched layers to subscribers (native open-window parity); optional in phase 1.

---

## 6. App scope and rollout

The contract is the **same** for every `ui.canvas.kind = visual` app that uses workspace paths. Roll out per repo; do not invent a second “docs-only live” protocol.

| App | Suggested order | Notes |
|---|---|---|
| **VectorCraft** (`vectorcraft-acowork`) | M1 spike | DocSession + LiveHub + MCP→Session + Desktop subscribe; full-doc fan-out OK at first |
| **WordCraft** | Right after M1 or in parallel | When the Agent edits docx, open Desktop previews follow **nearly in real time**; proves docs share the drawing-app contract |
| **DeckCraft** / **GridCraft** | Same shape | Slides / sheets; acceptance mirrors WordCraft |
| **FigCraft** | Same shape | Design files; may share a pattern library with VectorCraft |
| PdfCraft / LightCraft, … | Follow | Still keyed by `extensions` |

### 6.1 Where the code lands

| Place | Change | Do not change |
|---|---|---|
| **Third-party `apps/*-acowork` (main work)** | DocSession, LiveHub, MCP→Session, `/live`, injected UI bridge (subscribe / apply fan-out via `window.<app>`) | — |
| **ACowork Gateway** | Generic WS/live **proxy** per `app_id` | No canvas/document semantics |
| **ACowork Desktop** | Arrange: open preview, keep `?control`, connect live, degrade UX on failure | No engine, no fan-out business logic |
| **Native Craft desktop / open-window attach** | **Default: leave alone** | Native `--attach` / Launcher agents channel stays as-is |
| **Upstream `crates/engine`, `crates/mcp`, web `index.html`** | **Prefer no edits**; for P0 increments, allow a **minimal** control-API hook called out in the PR | Do not fork the whole engine for ACowork |

In one line: **hosted live = acowork adapter process + bridge + thin platform proxy/arrange**—not porting native Craft open-window MCP into ACowork.

Prefer glue in each repo’s `apps/*-acowork`. Avoid editing upstream when possible; if incremental ops need a web control hook, allow it in the adapter bridge / minimal upstream and call it out in the PR.

Gateway: add live reverse proxy (WebSocket upgrade), **generic per `app_id`**, no Craft-specific payload parsing; **do not** interpret canvas/document semantics.

---

## 7. Conflicts and human edits (phase-1 policy)

| Scenario | Phase-1 policy |
|---|---|
| Agent only writes; many watch | Normal fan-out (design / doc / deck / sheet alike) |
| Human edits locally in a preview while Agent writes | **Agent Session wins**: next fan-out overwrites unsaved local projection; or mark stale then force align. No OT |
| Two humans edit the same path | Non-goal; last explicit save / workspace file wins |
| Dirty preview vs disk | User Save still uses existing `saveFile` → workspace; confluence with Session is fixed at implementation (suggested: user Save updates disk and reloads Session, or Save commits to Session then disk) |

Human↔human co-edit needs a separate design (collab / CRDT) and must not block this doc.

---

## 8. Failure and degradation

| Case | Behavior |
|---|---|
| Live unreachable / auth fails | Preview may still `openFile` static bytes; MCP hits DocSession; no fan-out; UI shows non-live |
| Mid-subscribe disconnect | Auto-reconnect + snapshot align; may show stale until aligned |
| Partial fan-out failure | MCP tool result still succeeds; failed clients reconnect for snapshot |
| Process restart | Session lost; restore from workspace file; clients resubscribe for snapshot |
| No subscribers | MCP as usual; no fan-out; save on policy |

---

## 9. Acceptance

Run the checklist for **each** wired visual app (at least VectorCraft + WordCraft; Deck / Grid / Fig may copy):

1. **Cross-host**: Desktop and Gateway on different machines; with a preview of a file that app claims open, consecutive Agent write tools update the preview **nearly in real time without** a manual refresh (drawing: paths/nodes; docs: paragraphs/content; decks: slides/objects; sheets: cells).
2. **Multi-Desktop**: two Desktops (or two windows) open the same workspace path; one Agent edit updates **both**.
3. **No preview**: with all previews closed, MCP still succeeds; reopening preview shows persisted or Session-aligned state.
4. **Isolation**: subscribe(path A) never receives fan-out for path B; out-of-root paths are refused; a Word subscription never receives fan-out for a sibling xlsx.
5. **Proxy**: traffic shows live on `/api/apps/{id}/...`, not Desktop→app-port direct.

---

## 10. Suggested milestones

| Milestone | Content |
|---|---|
| M1 | **VectorCraft** spike: MCP write → autosave + LiveHub; **SSE** `/live` full-doc fan-out (P1; HTTP proxy, WS later); Gateway `/api/apps/{id}/live`; Desktop/bridge subscribe |
| M1b | **WordCraft** on the same contract (proves docs ≡ drawing apps); §9 acceptance |
| M2 | **DeckCraft** / **GridCraft** same shape; raise fan-out to **incremental** (P0) per app capability; reconnect + revision; stronger auto-open preview |
| M3 | **FigCraft** and remaining visual apps; optional presence; thumb vs live policy cleanup |
| M4 | Fold ADR-121 / doc 35 wording; separate track if product wants human confluence |

---

## 11. Default assumptions that are retired

Do not treat the following as defaults in implementation or review:

1. “Hosted visual = forever Headless; the frontend is only a post-save read-only projection.” (includes Word/Deck/Grid)
2. “Real-time = save_file more often.”
3. “Attach one iframe = the multi-client design.”
4. “Live requires Desktop and Gateway on the same machine.”
5. “Only drawing apps need live; document edits can wait for save.” — **No**; same contract.

---

## 12. Open questions (pin before coding)

1. Exact live URL and frame format (JSON lines vs binary; reuse control-protocol method names?).
2. DocSession key: only `canonical(workspace_root)+rel_path`, or also `actor/instance_id`?
3. Save cadence: every tool / debounce / end of turn / explicit `save_file` only.
4. When the user’s left-nav canvas opens the **same** Bot file, does it subscribe to the same LiveHub by default? (**Suggested: yes**, or “multi-open” is incomplete.)
5. Ship P0 incremental in phase 1, or M1 P1 first then raise?
