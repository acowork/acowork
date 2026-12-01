# Design Doc 35: Dual canvas for hosted apps (user surface / workspace file / preview)

**Version**: 1.2 (2026-11-21; formats are routed by `ui.canvas.extensions`, plus save-back and the page host mode)
**Status**: Accepted, implemented (FigCraft / WordCraft / GridCraft / DeckCraft / PdfCraft / VectorCraft / LightCraft)
**Authoritative decision**: [ADR-121](../../adr/en/ADR-121-hosted-app-dual-canvas.md)
**Depends on**: [ADR-116](../../adr/en/ADR-116-hosted-application-framework.md) · [Design doc 34](./34-hosted-application-framework.md)

> The Chinese document is the source of truth. This English counterpart is kept in the same commit by convention.
>
> This is the **artifact contract** on top of ADR-116. Process, reverse proxy, tickets and catalog remain as in doc 34.

---

## 1. Positioning

Same as a bot **generating an image**:

1. Create a file in that bot's workspace;
2. Edit, save, preview, edit again on that file;
3. When done, leave it in the workspace, upload to DOC, or send it to another bot / the user.

**Always start from a file.** Not from "the in-memory canvas bound to this chat".

Three surfaces may be absent; they MUST NOT treat the UI the user is editing as the bot's file:

| Surface | Who uses it | Source of truth | Entry |
|---|---|---|---|
| **User canvas** | the signed-in user | the document the user opened in the app | left nav → `AppFrame` → `/api/apps/{id}/ui/` |
| **Bot artifact** | a bot | **a file in that bot's workspace** | Runtime MCP → app `open_file` / `save_file` / edit tools |
| **Preview** | the user watching the bot | read-only open of that workspace path | chat file card → editor-pane viewer (images: `ImageViewer`; `.figcraft`: app iframe) |

`library` (DOC / PM): the artifact key lives in the app's own store; opening the resource shows it — a "file" that does not sit in the bot workspace. `visual` (FigCraft and design files that need a dedicated viewer): the artifact key is a workspace path.

Platform chat is **not co-edit by default**.

---

## 2. Architecture

```
Agent workspace (on the Node)          App process (one per app_id)
┌──────────────────────────┐           ┌──────────────────────────────┐
│  ridgeline.figcraft      │◄─ open/ ─►│ Headless / engine: that file │
│  cover.png               │   save    │ editor cache, not authority  │
└────────────┬─────────────┘           │ POST /mcp carries path       │
             │                         └──────────────────────────────┘
             │ existing workspace file API
             ▼
Desktop chat card → editor pane previews that path
  png  → ImageViewer
  figcraft → AppFrame /ui/?file=… (read-only projection)
Left-nav AppFrame = the user's own document; MCP does not attach
```

One app process MAY have several workspace files open (cached by path). Isolation is the **bot workspace directory**.

---

## 3. `app.toml` additions

Keep every section from doc 34. Add:

```toml
[ui.canvas]
# library = artifact in the app's own store (DOC / PM).
# visual  = artifact is an agent workspace file; preview uses this app's iframe.
# none    = no dedicated viewer (Monaco / ImageViewer already handle it).
kind = "visual"

preview_path = "/?file={workspace_file}"

# Workspace extensions this app owns (no leading dot). Desktop uses the
# list to pick the preview iframe. Declaring docx / xlsx / pptx / pdf
# takes those over from the built-in viewers when the app is enabled.
extensions = ["figcraft"]
```

`kind` is the **preview channel**, not "whether there is a file". Images are `none` (ImageViewer exists); a `visual` app that declared the extension uses its iframe; a DOC document is `library`.

---

## 4. Bot artifact = workspace file

### 4.1 Primary key

```
file_id = (instance_id, workspace_id, relative_path)
```

Chat, preview and MCP `path` all cite it. `conversation_id` MUST NOT be the primary key.

### 4.2 Lifecycle (same as generating an image)

| Step | What happens |
|---|---|
| Create | Bot writes a new file in the workspace (FigCraft: `save_file` / `file.save` to a workspace path; or `export` then `file_write` bytes). An empty file still counts |
| Edit | MCP `open_file` that path (if not open) → edit tools → `save_file`. Disk is authority |
| Preview | User opens the card; the viewer reads workspace file bytes |
| Edit again | MCP on the same path; preview re-reads or takes a snapshot |
| Handoff | File is already in the workspace: copy, open in left-nav FigCraft, import to `doc`, send the path |

An in-process open document is a cache of that path. After restart, `open_file` again. Unsaved edits MAY be lost; the app SHOULD save after any tool that should show up in preview.

### 4.3 Paths and roots

The caller is `X-MCP-Actor`. The Runtime supplies the **workspace root bound to that actor's current session** (recommended header `X-MCP-Workspace-Root`, an absolute path on the Node; or the adapter resolves it via a platform API).

The adapter MUST:

- set FigCraft (and peers) automation read/write roots to that root (or a declared subdirectory);
- refuse paths outside it;
- resolve relative tool paths against it.

If the root is missing, write tools fail with a clear error. MUST NOT write into the app process's own `data_dir` as a fallback.

### 4.4 MCP HTTP

As in doc 34: `POST /mcp`. `open_file` / `save_file` / `create_node` act on the **opened workspace file**. One process MAY keep several documents open by path (FigCraft already has a `document` parameter).

### 4.5 Library apps

DOC / PM MUST NOT be rewritten as "write workspace then upload". Their artifacts are library records. Chat "open this document" is already the preview. Workspace-file rules apply to **visual file types** and ordinary attachments.

---

## 5. User canvas

- Entry, ticket, sandbox: doc 34.
- The user opening the bot's `.figcraft` from the workspace tree into left-nav FigCraft is user behaviour.
- MUST NOT register the user iframe as an MCP Backend.

---

## 6. Preview

### 6.1 Transcript card

Same as image attachments: workspace-relative path, optional thumbnail, "Open". No iframe in the card.

### 6.2 Editor pane

Opening uses the existing "open workspace file" slot:

| Extension | Viewer |
|---|---|
| png / jpg / … with no app claiming them | `ImageViewer` (existing) |
| png / jpg / heic / raw / psd … (`lightcraft` enabled) | `AppFrame` on LightCraft |
| svg / svgz / ai / eps / dxf / cdr / emf … (`vectorcraft` enabled) | `AppFrame` on VectorCraft |
| docx / doc / odt / rtf / tex (`wordcraft` enabled) | `AppFrame` on WordCraft |
| xlsx / xls / xlsm / ods / csv / tsv / scjson (`gridcraft` enabled) | `AppFrame` on GridCraft |
| pptx / ppt / potx / ppsx / `deckcraft` (`deckcraft` enabled) | `AppFrame` on DeckCraft |
| pdf (`pdfcraft` enabled) | `AppFrame` on PdfCraft |
| `figcraft` (and extensions declared `kind = visual`) | `AppFrame` on that app's `preview_path`, file bytes handed to the app |

The pick is data-driven: `pickVisualApp(apps, fileName)` matches the file's
extension against the **enabled** apps' `ui.canvas.extensions` and takes the
lowest `nav_order`. An extension no installed app claims keeps its built-in
viewer (`ImageViewer`, the Office wrappers, `Monaco`) — installing an app is
what takes a format over, and uninstalling it gives the format back. Nothing
is hard-coded per extension in the Desktop.

`.figcraft` is added to `isWorkspacePreviewable`. Closing preview does not affect MCP.

### 6.3 Following edits

After `save_file`, the preview re-fetches bytes. The iframe MUST NOT be the only open engine copy.

### 6.4 Save back to the workspace file

A preview is not read-only: the user edits in the iframe and presses the app's
own Save. The bytes have to land on the workspace file, or the tab loses them.

The app's host contract decides how it hands them over — every Craft web shell
has one (page mode on `data-host="page"`): it emits a `<app>:save` message with
`{ name, bytes, saveAs, id? }` instead of downloading. The injected adapter
script forwards it to the Desktop:

```json
{ "channel": "acowork", "type": "saveFile", "name": "report.docx",
  "bytes": "<Uint8Array>", "saveAs": false, "id": "…" }
```

`AppFrame` writes it through `PUT /api/agents/{id}/workspaces/file` and answers
`{ "type": "saved" | "saveFailed", "id": "…", "error": "…" }`, which the adapter
turns back into the app's `<app>:saved` / `<app>:failed` message.

Two rules:

1. The write body carries `contentBase64`, not `content`. The text field would
   corrupt a `.docx`; the Runtime decodes the base64 and writes the bytes
   verbatim (and refuses an undecodable payload instead of truncating the file).
2. A save whose name or extension differs from the opened file (Save As,
   Export to PDF) is refused with a message — silently writing those bytes into
   the opened `.docx` would destroy it. Creating the sibling file is a
   follow-up; until then the app's own download path still works for copies.

Neither side is trusted blindly: the name comes from the app, the path from the
tab, and the Desktop only writes the path it opened.

### 6.5 Why not in the bubble

`VirtualRowList` unmounts rows. Images already use "card + open"; `.figcraft` does too.

---

## 7. Theme and locale

`AppFrame` `postMessage`s on load / `ready`, when the light/dark class changes, and when **`<html lang>` changes**. The adapter injects the listener; each app keeps its own light/dark command, so the adapter only carries the mapping:

`locale` is the interface's active language, read from `<html lang>` — and that attribute has **one writer**, the i18n module (once at startup from the detected language, then on every `languageChanged`). It used to be only the hard-coded `lang="zh-CN"` in `index.html`, which nobody rewrote: switching the interface to English still told every hosted app `zh-CN`. The host also sends a standalone message for an adapter that listens for locale alone:

```json
{ "channel": "acowork", "type": "locale", "locale": "zh-CN" }
```

**A postMessage only reaches an app that is already running.** A wasm app fixes its language before the first frame: VectorCraft's web shell reads `?lang=` off the entry URL first and only then falls back to the browser's `navigator.languages`, and `i18n::set_system_locales` keeps the first answer it gets (`crates/ui-egui/src/i18n.rs`). So the interface language must also travel in the **entry URL**:

```
/ui/?control=1&lang=zh-CN&v=<installed_version>#ticket=<ticket>
```

`lang` carries the same value as `locale` (`<html lang>`). It is read once per entry and a language change **never reloads the iframe** (a reload drops the document the app has open); switching at runtime stays on the `locale` message above.

What each app actually consumes today — from its source, not from the contract as imagined:

| App | Language at first frame | Runtime `locale` | Result |
|---|---|---|---|
| VectorCraft | `?lang=` (implemented upstream) | no host mode | follows the shell; an explicit language picked in the app's own Preferences still wins |
| Fig / Word / Grid / Deck / PdfCraft | none (the web shell only reads `?author` `?chrome` `?host` `?file` `?control`) | the adapter maps theme commands only | always the built-in default (English); following the shell needs the app to read `?lang=` or map `locale` to its own language switch |

| App | Command |
|---|---|
| FigCraft | `view.themeLight` / `view.themeDark` |
| WordCraft | `ui.theme` `{ value: "light" \| "dark" }` |
| GridCraft | `view.darkMode` `{ on: bool }` |
| DeckCraft | `view.dark` `{ on: bool }` |
| PdfCraft | `view.theme.light` / `view.theme.dark` |
| LightCraft | `view.theme` `{ theme: "paper" \| "charcoal" }` |
| VectorCraft | none — the drawing's own colours are the subject, the chrome has no light theme |

Do not use `system` inside the iframe (that follows the OS, not the ACowork shell). Do not patch upstream `index.html`; injection happens when the adapter serves `/ui/`.

### 7.1 Host mode: page, not parent

The ACowork iframe sandbox **includes** `allow-same-origin`, but its origin is the **Gateway** (`http://127.0.0.1:19876`), never the Desktop window's — so to the app the parent is still a stranger. Every Craft web shell refuses its `?host=parent` transport in that case. The adapter therefore opts the page into the shell's **page** transport instead:

- the injected script sets `data-host="page"` on the app's canvas **before** the wasm app starts (it reads the attribute once, at startup) — a `MutationObserver` on `documentElement` catches the canvas during parse;
- the app's host messages then travel as DOM `CustomEvent`s on that canvas (`<app>:ready`, `<app>:open`, `<app>:save`, `<app>:failed`), which need no origin at all;
- the adapter script bridges those events to the `{channel:"acowork"}` `postMessage` contract above.

VectorCraft has no host mode; its `window.vectorcraft` page API is used instead (`openFile(name, bytes)` for the open, the saved-file list for the save).

### 7.2 When the app cannot raise its own file dialog: hand it to the host (`openRequest`)

The same symptom has two causes, and an adapter has to catch both:

- **FigCraft (egui clicks itself).** The Craft web shells open a file through `<input type="file">.click()` called from egui's next animation frame. Chromium (WebView2) is lenient and shows the dialog; **WebKit honours that call only while the window still holds its current user activation**, so on macOS File ▸ Open does nothing — no dialog, no error, no log. It is not an iframe or `sandbox` effect: the same page in a top-level Safari tab fails identically. (Measured on macOS 26, an un-activated `click()` *does* still reach `runOpenPanel` — so the sentence above is "cannot be relied on", not "always dropped"; do not use it as a reverse guarantee.)
- **The six Craft apps (rfd).** rfd's wasm backend reads `navigator.userActivation.isActive` in `show()` and, without activation, **never calls `input.click()` at all**: it appends its `#rfd-overlay` card — a bare `<input type=file>` plus Ok/Cancel — and waits. A patch on `HTMLInputElement.prototype.click` therefore never fires in these six: there is no click to hijack. What they show on macOS is not "no dialog" but "a dialog that belongs to nothing in this product".

The fix is the same host-raised dialog, because a native dialog needs no user activation. The contract is ADR-116 §3.4; the adapter rules are four:

1. **Read `caps` before changing behaviour.** After `hello` the host posts `{"type":"caps","features":["openRequest"]}`. When the feature is absent (an older Desktop) the browser's own click stays in charge — that path works on Windows, and hijacking it would only break a picker that functions.
2. **Always settle the app's pick, whatever the outcome.** When the host answers `{"type":"openCancelled","id":"host-1"}` (or the injection was not accepted), the injected script dispatches `cancel` on that input. Left pending, the app's own pick blocks every later Open. The host answers `openCancelled` immediately too, when a request arrives while its own dialog is already up — silence would make the app wait for its own timeout.
3. **Put the bytes back into the input that clicked; do not decide for the app what its dialog was for.** An app can have more than one file input: FigCraft's File ▸ Open and the colour panel's Choose image both go through the same `pick_open_contents`, differing only in `accept` and in the callback that awaits them — and beyond `accept` the host knows nothing. Writing the bytes into that input with a `DataTransfer` and dispatching `change` lets the engine's own reader hand the file to whichever callback is waiting for it; routing to a fixed entry (`window.figcraft.openFile`) turns "pick an image to fill" into "open a document". `input.files = dt.files` is verified accepted in both a real WKWebView and in Chromium (measured on wordcraft 0.18.4's `#rfd-input`: write → `change` → rfd removes its own card → `docInspect()` returns the whole document), and the input is engine-held and still attached when it is written (the engine removes it after `change`). A build that refuses the assignment gets an `openFailed` plus a `cancel` — a visible failure, never a silent one.
4. **Block both entrances, and only single-select ones.** The `click` patch covers FigCraft; the rfd path has to be watched at the card itself — when a MutationObserver sees a visible `#rfd-overlay`, it sets its `className` to `hidden` (rfd's own stylesheet defines that rule) and raises `openRequest` with the input's `accept`. A `multiple` input is always left alone: the host answers one file, so taking it over would quietly turn a multi-pick into a single one.

---

## 8. Handoff and co-edit

The file is already in the workspace. Handoff is that path: user copy / left-nav open / DOC import / send to another bot.

Co-edit: only after the app UI embeds chat. Platform chat never co-edits automatically.

---

## 9. Hosted adapter

| Responsibility | Adapter | Not here |
|---|---|---|
| ADR-116 CLI, `/health`, `/ui/`, `POST /mcp` | adapter | upstream desktop `main` |
| Actor → workspace root → automation roots | adapter | upstream |
| Open/save workspace files by path | adapter Backend + upstream `open_file`/`save_file` | anonymous Headless as authority |
| Feed workspace bytes into the preview iframe | adapter | upstream `index.html` |
| Theme injection | adapter response | upstream sources |

---

## 10. Platform-shell obligations

| # | Layer | Duty |
|---|---|---|
| P1 | Runtime | MCP requests carry `X-MCP-Actor` and the current workspace root (`X-MCP-Workspace-Root` or equivalent) |
| P2 | Gateway | Forward that header; workspace **bytes** still use the existing workspace file API |
| P3 | Desktop `AppFrame` | Re-push theme on class change |
| P4 | Desktop workspace / chat | `.figcraft` is previewable; chat card opens the editor pane |
| P5 | Desktop layout | Preview `AppFrame` MUST NOT overwrite left-nav `hostedAppId` |

---

## 11. New-app checklist

Doc 34 hosting rules, plus:

1. Choose `ui.canvas.kind` (preview channel, not "has a file")
2. `visual`: artifact in the bot workspace; MCP paths confined to that root; declare `extensions` + `preview_path`
3. `library`: write the app store; do not "unify" onto workspace files
4. MCP does not attach to the left-nav iframe
5. Preview is not a chat bubble
6. Glue stays in the adapter
7. Out-of-root paths error; no fall-through to "whatever is open"

FigCraft: left-nav WASM for the user; workspace `*.figcraft` + engine for the bot; editor-pane iframe to preview the file; do not change `crates/mcp`, `crates/engine`, or `apps/figcraft-web/index.html`.

---

## 12. Security

- Preview reads workspace files under existing workspace permissions.
- MCP paths stay inside `X-MCP-Actor`'s workspace root.
- Preview sandbox matches the user canvas.

---

## 13. Verification (when implementing)

1. After the bot creates `designs/a.figcraft`, the workspace tree shows it; left-nav FigCraft does **not** spontaneously show that document.
2. Close preview, MCP edit + `save_file`, disk updates; reopen preview shows the new content.
3. Paths outside the workspace are refused.
4. User B's bot writes its own workspace; user A's tree does not contain that file.
5. Scrolling chat does not unmount the editor-pane preview iframe.
6. ACowork light/dark: an open preview follows the shell.
7. Adapter diff against upstream `index.html` is empty.

---

## 14. Boundaries

- Final header name for the workspace root may match Runtime when implementing; the meaning does not change.
- In-app co-edit: out of this version.
- memory panel: still excluded.
- Mobile: Desktop first; "the artifact is a workspace file" still holds.
