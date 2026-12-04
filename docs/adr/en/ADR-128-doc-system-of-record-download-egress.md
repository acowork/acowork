# ADR-128: DOC Is the System of Record; Local Disk Only via Download Egress (DingTalk-Style)

**Status**: Accepted (2026-12-04; user ruling: "documents still save only to DOC by default; getting a DOC document onto the machine goes through a Download button; DOC can control download permission. That is higher security — DingTalk online docs use the same strategy")
**Date**: 2026-12-04
**Decision maker**: Nicholas

**Related**:
- [ADR-070](./ADR-070-doc-standalone-process-and-tree-storage.md) (acowork-doc as a standalone process and directory tree)
- [ADR-116](./ADR-116-hosted-application-framework.md) (hosted apps: iframe + postMessage bridge)
- [ADR-121](./ADR-121-hosted-app-dual-canvas.md) (left-nav user canvas vs agent workspace file)
- [ADR-122](./ADR-122-chunked-resumable-upload.md) (chunked upload; the transport for Save back into DOC)
- [ADR-118](./ADR-118-desktop-in-app-browser-child-webview.md) (leaving the app for an external URL goes through `openExternal` / `shell.open`, never an iframe popup on its own)

> The Chinese document is the source of truth; this translation is maintained in the same commit.

---

## 1. Decision summary

### 1.1 One sentence

**While editing, the authoritative copy lives only in DOC; a file on the local disk is a Download artifact, not a default sync folder.** Save / Save As write the DOC library tree; reaching the machine requires an explicit download (or equivalent "export to this PC") entry, and that entry's authorization is owned by DOC — the same shape as DingTalk online documents.

### 1.2 Decision table

| # | Decision | Conclusion |
|---|---|---|
| D1 | Authoritative sink | Hosted apps (Craft and peers) and the DOC editor's **Save / Save As** MUST write DOC (`我的文档` or another in-library folder the user picks). MUST NOT make "any local folder" the default save target |
| D2 | Local egress | Bytes land on the local filesystem only through DOC's **download / export** capability (an explicit user action). Save MUST NOT be a silent write-to-disk bypass |
| D3 | Permission | Who may download, and whether download is allowed at all, is decided by the **DOC permission model** (library / document / role). Desktop and the iframe MUST NOT write the machine without that grant |
| D4 | Path issuance | Even after a download, the **local path is issued and recorded by the host** (Desktop cooperating with DOC). A hosted iframe MUST NOT post an arbitrary `file://` or absolute local path and expect the host to open it |
| D5 | Open / reveal | After a successful download, "open with the system app" or "show in Explorer" MUST use the path the host just wrote, via `shell.open` / system reveal. MUST NOT widen the bridge to a general `file:` opener |
| D6 | Workspace files | Agent workspace artifacts (ADR-121 `visual`) remain workspace files; **once uploaded into DOC**, this ADR applies. The workspace itself is not this ADR's "online document library" |

### 1.3 Invariants (red lines)

1. **Online document ≠ local file.** Editing a DOC document keeps authority in DOC; a local copy may be stale, deleted, or diverge.
2. **Save does not mint an unaudited local copy.** The ordinary save path MUST NOT bypass DOC versioning / permission / audit.
3. **The iframe is not a filesystem client.** The bridge carries bytes and DOC bindings (or a download-authorization ticket) — never a general "user picked `C:\…`" write API for wasm.
4. **Download is a controlled egress.** No download permission → no local write; with permission, each egress is auditable.

### 1.4 Explicitly out of scope

- Turning Desktop into a transparent sync disk for the DOC library (edit a local file and write back).
- Opening a general `file://` / arbitrary local-path `openUrl` on the hosted bridge.
- Requiring Craft apps to implement local Save As themselves; local landing is a platform / DOC duty.
- Redesigning the DOC ACL table in this ADR (reuse / evolve existing doc permissions; this ADR only nails "download is the egress").

---

## 2. Background (facts)

- **Save today**: the left-nav hosted canvas's `saveFile` crosses the bridge into Desktop, then [`docAppSave.ts`](../../../apps/acowork-desktop/src/lib/docAppSave.ts) writes DOC (default `我的文档`; Save As picks an in-library folder). The product contract is already "save into the library", not a local path.
- **Local demand**: Desktop runs on the user's machine, so "keep a copy here" is reasonable; but if Save wrote arbitrary local folders, DOC could not gate, audit, or keep a single authority across clients.
- **Precedent**: DingTalk and similar online docs — edit against a server-side authority; reaching the PC is download; download can be denied and audited.
- **Bridge lesson**: Craft `window.open` / `file://` inside a Tauri iframe is unreliable and unsafe; external https already goes through host `openExternal`. Local files follow the same rule: only the host opens a path it issued.

---

## 3. Decision detail

### 3.1 Two paths

| Path | User action | Where bytes go | Permission |
|---|---|---|---|
| Edit save | In-app Save / Save As | A DOC library entry (create / overwrite / rename inside the library) | DOC write |
| Egress to the PC | DOC "Download" or equivalent export | A host-chosen local file (downloads folder or a save dialog) | DOC **download** |

Hosted-app Save As MUST NOT be read as "save as on this PC". If copy would confuse, Desktop / DOC MUST label the egress "Download to this PC" (or equivalent).

### 3.2 Opening after download

Allowed (recommended) after one successful download:

1. The host remembers the local path it just wrote;
2. It offers "Open" / "Show in folder" — only for that path.

Forbidden:

- The iframe sending `file:///C:/...` for the host to open blindly;
- Asking the host to invent a local path from a library `docId` alone, without a download.

### 3.3 Boundary with hosted apps / presenter

- **Missing-font Download, Help links**: these open a **publisher https page**, not DOC egress; they use existing `openUrl` → `openExternal` and are orthogonal to this ADR.
- **DeckCraft same-origin presenter popup**: not document egress; a separate host presenter surface — not solved here with `file:` or a Save bypass.
- **Agent workspace files**: edit and preview follow ADR-121; **after admission into the DOC library**, save and download follow this ADR.

---

## 4. Consequences

### 4.1 Positive

- Permission and audit converge on DOC; one authoritative copy across clients.
- Attack surface shrinks: wasm / iframe cannot name arbitrary local paths.
- Product story is clear for users and compliance ("like DingTalk").

### 4.2 Cost

- No "Ctrl+S straight to the Desktop folder"; a local file costs an explicit download (acceptable security tax).
- Opening a local file after export needs the host to remember the path; Craft-native `file://` behaviour is not replicated in the hosted shell.
- DOC needs a usable download-permission switch soon (if incomplete, this ADR still forbids Desktop from opening a bypass first).

### 4.3 Landing order (guidance, not an implementation checklist)

1. Keep / freeze Save → DOC (already true).
2. DOC download API + permission bit + Desktop write + optional Reveal.
3. If a hosted app exposes "export", wire it to the same download egress — no new bridge channel that writes the disk.

---

## 5. References

- User ruling (2026-12-04): DOC is the default save; local disk only via download; DOC controls download permission; DingTalk online docs as the model.
- Anchors: [`docAppSave.ts`](../../../apps/acowork-desktop/src/lib/docAppSave.ts), ADR-070, ADR-116 bridge messages, ADR-122 upload channel.
