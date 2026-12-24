# Design Doc 38: Desktop Region Screenshot & Annotation (WeChat-like Alt+A)

**Version**: 1.1 (2026-12-13; dual entry: hotkey + composer `+` menu)
**Status**: Draft (not yet implemented)
**Prerequisites**: [Design Doc 14 · Desktop App](./14-desktop-app.md) · [ADR-046 Unified Attachment Entries](../../adr/en/ADR-046-unified-attachment-entries.md)
**Chinese source of truth**: [Design Doc 38](../zh/38-desktop-screenshot-capture.md)

> Chinese is the source of truth; this English counterpart is maintained in the same commit by convention.
>
> This doc constrains only the **Desktop App** capture / annotate / handoff path.
> Gateway, Runtime, and the attachment upload protocol are **unchanged**; the
> finished image reuses the existing chat attachment pipeline.

---

## 1. Scope (decided)

The user starts the same capture overlay via a **global hotkey** or the chat
composer **`+` menu → Screenshot**, frames a screen region, annotates inside it
(rectangle / arrow / text), then on confirm **both**:

1. Attach the composed PNG to the **current chat composer** pending tray;
2. Write the same PNG to the **system clipboard** (Ctrl+V elsewhere).

| Decision | Value |
|----------|-------|
| Platforms | **All three**: Windows / macOS / Linux (Desktop Tauri targets) |
| Annotation | **Yes**: rectangle, arrow, text (color / stroke; undo) |
| Handoff | **Composer + clipboard** (same pixels) |
| Entry points | **Dual**: ① global hotkey; ② composer `+` menu “Screenshot” |
| Default hotkey | Windows / Linux: `Alt+S`; macOS: `⌥S` (configurable; shown beside the menu row; avoids WeChat `Alt+A`) |
| Product boundary | Desktop only; Mobile / headless Runtime **out of scope** |

**Non-goals:**

- Mosaic, freehand pen, filled shapes, stickers (possible P2)
- Screen recording / GIF
- Auto-send after capture (must stop in the composer)
- Shelling out to Snipping Tool / third-party grabbers
- Any new Gateway / Runtime API

---

## 2. What already exists

| Capability | Where | Reuse |
|------------|-------|-------|
| Ctrl+V image into chat | [`pasteDetect.ts`](../../../apps/acowork-desktop/src/components/chat/pasteDetect.ts) | Unchanged; clipboard write still helps other apps |
| Attach image to live composer | [`chatComposerBridge.ts`](../../../apps/acowork-desktop/src/lib/chatComposerBridge.ts) `attachImageToChatComposer` | **Primary** handoff into chat |
| Blob → temp file | Tauri `save_clipboard_blob` | Exec upload path may still use it; Chat uses `File` |
| Transparent window experience | `tauri.conf.json` `transparent` | Overlay reuses transparency |
| Region crop UX reference | [`imageCrop.ts`](../../../apps/acowork-desktop/src/components/editor/imageCrop.ts) | Interaction reference only — **not** screen capture |

**Gaps this design adds:** global hotkey, `ComposerPlusMenu` “Screenshot” row,
multi-monitor grab, transparent region overlay, annotation compose, write PNG to
clipboard, overlay window lifecycle.

---

## 3. User flow

```
Entry A: user presses global hotkey (default Alt+S / ⌥S)
Entry B: chat composer `+` → Screenshot (closes menu, starts capture immediately)
        │
        ▼  (both converge on the same Rust API: screenshot_start)
Rust: capture all monitors → virtual-desktop coordinate space
        │
        ▼
Show Screenshot Overlay (always-on-top, borderless, multi-monitor)
        │
        ├─ Esc / right-click → cancel; no clipboard write, no composer attach
        │
        ▼
Rubber-band region (handles to tweak) → release enters annotate mode
        │
        ├─ Tools: rect / arrow / text; color; stroke; undo
        ├─ Esc → back to region mode (clear annotations) or second Esc cancels
        │
        ▼
Confirm (Enter / toolbar Done / double-click)
        │
        ▼
Compose PNG (region bitmap ⊕ rasterized vectors)
        │
        ├─► Write system clipboard (image/png)
        └─► File("screenshot-{ts}.png") → attachImageToChatComposer
                │
                ▼
        Close overlay; mounted composer shows attachment chip
        (no composer: clipboard only + optional toast “Copied to clipboard”)
```

### 3.1 `+` menu entry (equivalent to the hotkey)

Landing: existing [`ComposerPlusMenu.tsx`](../../../apps/acowork-desktop/src/components/chat/ComposerPlusMenu.tsx)
root level (level 1), sibling of “Attachments” — one click closes the menu and
`invoke("screenshot_start")` (or a thin `startScreenshot()` wrapper). **No**
submenu / drill-down panel.

| Item | Contract |
|------|----------|
| Copy | `chatPanel.plusScreenshot` (“Screenshot” / 中文「截屏」) |
| Icon | Capture-flavoured (e.g. `Crop` / `Aperture`); peer of `Paperclip` |
| Shortcut hint | Trailing current binding (e.g. `Alt+S`); refreshes when Settings change |
| Surfaces | **Every** composer that mounts `ComposerPlusMenu`: 1:1 Chat, group, Exec |
| Disabled | Same as Attachments: greyed when `inputDisabled` / read-only session |
| vs hotkey | **Same action**; the menu must not fork a second capture path |

The hotkey still works when no chat is open (clipboard-only handoff). The menu
row only appears when a composer is visible — expected difference, not a bug.

Composer target (same as today’s bridge):

- The **one mounted** composer on screen (1:1 / group / exec — tab strip shows one)
  receives `acowork:chat-composer-request`;
- If none is mounted: no error; clipboard side still succeeds (hotkey-only path).

---

## 4. Architecture

Everything lives in `apps/acowork-desktop`. Nothing crosses the Gateway.

```
┌──────────────────────────────────────────────────────────────────┐
│ Desktop (Tauri v2)                                               │
│                                                                  │
│  ┌─ Rust ─────────────────────────────────────────────────────┐  │
│  │ global-shortcut  →  screenshot::start()                    │  │
│  │                                                            │  │
│  │ capture/{windows,macos,linux}.rs                           │  │
│  │   · enumerate monitors · grab bitmaps · DPI-normalize      │  │
│  │                                                            │  │
│  │ overlay window (label: "screenshot")                       │  │
│  │   · transparent · always_on_top · virtual-desktop span     │  │
│  │                                                            │  │
│  │ clipboard_write_image(png_bytes)                           │  │
│  │   · alongside get_clipboard_file_paths / save_clipboard_blob│ │
│  └───────────────────────────┬────────────────────────────────┘  │
│                              │ IPC + events                      │
│  ┌─ WebView (Overlay) ───────▼────────────────────────────────┐  │
│  │ ScreenshotOverlayApp                                       │  │
│  │   RegionSelect → AnnotateCanvas → Confirm                  │  │
│  │   tools: rect / arrow / text; undo stack                   │  │
│  └───────────────────────────┬────────────────────────────────┘  │
│                              │ confirm → png bytes               │
│  ┌─ WebView (Main) ──────────▼────────────────────────────────┐  │
│  │ attachImageToChatComposer(File)                            │  │
│  │   → existing upload → attachment chip                      │  │
│  └────────────────────────────────────────────────────────────┘  │
└──────────────────────────────────────────────────────────────────┘
```

### 4.1 Window model

| Window | label | Role |
|--------|-------|------|
| Main | existing | Normal UI; receives bridge event after confirm |
| Screenshot Overlay | `screenshot` | On Windows: pre-created at startup and **parked off-screen** between shots (never `hide()`: hiding drops the painted surface, and the frames after the next `show()` are a transparent hole that lets the apps behind show through); parked back off-screen on confirm/cancel. **No pre-create elsewhere**: the overlay is created by the shot that needs it and `hide()`n on confirm/cancel — an off-screen window is not hidden on macOS, and AppKit re-places it onto a display when the arrangement changes (incident: an unclosable "Capturing…" box covering the user's screen) |

Constraints:

- Overlay has a **dedicated lightweight WebView entry** (e.g. `screenshot.html` /
  `#/screenshot`), not the full App shell.
- Single-flight: pressing the hotkey while the overlay is open **restarts**
  capture (fresh grab), so a stale frame cannot stick.
- Hotkey must work while the main window is minimized / tray-only (OS-global
  shortcut; must not depend on main-window focus).

### 4.2 Module layering

| Layer | Suggested path | Responsibility |
|-------|----------------|----------------|
| Rust platform | `src-tauri/src/screenshot/capture/{windows,macos,linux}.rs` | Multi-monitor grab, DPI |
| Rust orchestration | `src-tauri/src/screenshot/mod.rs` | Hotkey, open window, pass frame, close |
| Rust clipboard | extend `src-tauri/src/commands/clipboard.rs` | `write_clipboard_image` |
| Overlay UI | `src/screenshot/` (small React tree) | Region + annotate + toolbar |
| Compose | `src/screenshot/compose.ts` | Canvas rasterize → PNG Blob |
| Entry (menu) | `ComposerPlusMenu` root row + shared `startScreenshot()` | Same Rust `screenshot_start` as the hotkey |
| Handoff | main window listens for done event | `attachImageToChatComposer` + clipboard already written |
| Settings | Settings shortcuts page | Configurable hotkey; conflict UX; menu hint reads the same store |

---

## 5. Key design

### 5.1 Entry points: hotkey + `+` menu

Both entries must call the **same** `screenshot_start` (or frontend
`startScreenshot()` → that command). No forked grab / window logic.

**Global hotkey**

- Add `tauri-plugin-global-shortcut` (or equivalent OS registration) at Desktop startup.
- Defaults: `Alt+S` (Win/Linux), `Option+S` (macOS). Avoids WeChat's `Alt+A`.
- Configurable; persist in the existing Desktop store.
- Registration failure (in use): red hint in Settings + toast; remappable; must
  not block app startup; the **menu entry stays available** (hotkey failure does
  not disable the menu).
- Coexists with in-app `Alt+F` / `Alt+N`: the **OS-level** hotkey wins even when
  an input is focused (WeChat behaviour). Do not rely on frontend `keydown`.

**Composer `+` menu**

- Add a root “Screenshot” row (see §3.1); click → close menu → `startScreenshot()`.
- Expose it on every surface that renders `ComposerPlusMenu` (Chat / Group /
  Exec) — not Exec-only.
- `onPickScreenshot` mirrors existing `onPickAttachments`: parent owns the
  action; the menu only fires it.
- i18n: `chatPanel.plusScreenshot`; shortcut hint reads the settings store, never
  hard-codes `Alt+S`.

### 5.2 Multi-monitor grab & coordinates

Use a unified **logical-pixel** space (aligned with Tauri / CSS pixels):

1. Enumerate monitors (position, size, scale_factor) — **the unit is per platform**:
   macOS `CGDisplayBounds` is already in points, Windows / Linux report pixels.
   The conversion happens in exactly one place, `monitor_logical_rect`, gated by
   `MONITOR_GEOMETRY_IS_LOGICAL` (dividing again on a 2x display shrank the
   overlay to a quarter of the desktop);
2. Grab each monitor’s **physical-pixel** bitmap;
3. Overlay paints a virtual desktop: place each bitmap at its logical rect;
   hit-testing and the selection rect are always logical; the window itself is
   positioned with `LogicalPosition` / `LogicalSize` so the viewport and the
   frame payload share one logical size;
4. On export, crop from physical bitmaps and compose the PNG at physical
   resolution for the selected region (avoid soft exports).

Capture backends (swappable; interface stable):

| OS | Preferred API | Notes |
|----|---------------|-------|
| Windows | DXGI Desktop Duplication; GDI `BitBlt` fallback | Must test mixed DPI |
| macOS | `CGDisplayCreateImage` / ScreenCaptureKit | Screen Recording permission; first-run system prompt |
| Linux | X11: `XGetImage`; Wayland: `xdg-desktop-portal` Screenshot / region | If Wayland cannot grab an arbitrary region, degrade to the interactive portal picker or show a permission banner; **annotation still runs in-overlay** (if the portal returns a pre-cropped image, skip rubber-band and enter annotate directly) |

Wayland degradation must be visible in the UI (banner), never silent failure.

### 5.3 Overlay interaction

**Capturing state (no frame yet)**

- It must **always be closable**: the overlay is an always-on-top window across the whole desktop, and Escape only lands while the window holds keyboard focus — which it never gets without a session. Three exits therefore: click / right-click anywhere cancels; a shot Rust announced that never delivers a frame cancels itself on a deadline (10s); an idle warm window (Windows only) never arms the deadline.
- The deadline is armed by Rust’s "capturing" / "frame ready" announcements and cleared when the frame lands — never by merely entering the loading state.

**Region mode**

- On frame ready, **default selection = entire virtual desktop** with a full-screen frame (stroke / handles use the app highlight color `--color-accent` from settings; WeChat-style: seeing the frame means capture is armed). Toolbar appears immediately so Done can capture the full desktop without dragging.
- Rubber-banding a new region dismisses the full-screen default frame; a click / tiny drag restores it.
- Dim outside the selection; corner / edge handles; show width×height (logical px) only for non-default selections.
- Cross-monitor rectangles are allowed.
- The toolbar is **draggable**: press its empty surface and move it, clamped inside the viewport; a press on a button stays a click. It docks under the selection by default, and the user moves it aside when it covers the region to annotate (WeChat-style).

**Annotate mode**

| Tool | Behaviour |
|------|-----------|
| Rectangle | Stroke rect; no fill by default |
| Arrow | Start→end line + head; ignore tiny drags |
| Text | Click → inline edit (IME OK) → Enter/blur commits; Esc aborts current edit |
| Undo | Ctrl+Z / toolbar; stack depth ≥ 50 |
| Color / stroke | Preset palette + 2–3 stroke widths |

Annotations are a **vector list** over the region bitmap; confirm rasterizes once.

**Confirm / cancel**

| Action | Result |
|--------|--------|
| Enter / Done / double-click | Compose → clipboard + composer → close |
| Esc (annotate) | Clear annotations, back to region mode |
| Esc (region) / right-click | Full cancel |
| Overlay loses OS topmost | Keep trying always-on-top; next hotkey rebuilds if needed |

### 5.4 Compose & handoff

```
compose(selection_bitmap, annotations[]) → PNG bytes
  ├─ write_clipboard_image(bytes)          // Rust; before or parallel with bridge
  └─ new File([bytes], `screenshot-${ts}.png`, { type: "image/png" })
         → attachImageToChatComposer(file) // main window
```

Invariants:

1. **Same pixels** for clipboard and composer — no dual re-encode paths.
2. Filename `screenshot-{unix_ms}.png`, matching paste naming.
3. Chat upload size limits still apply (PRD / ADR-046 / 50 MiB pre-check). If the
   PNG is too large for upload: toast failure for the composer attach, **still
   write the clipboard**.
4. Gateway upload, thumbs, send `attachment_ids` — **zero changes**.

### 5.5 Permissions & privacy

| Platform | Permission |
|----------|------------|
| macOS | Screen Recording; Settings links to System Settings |
| Windows | Usually none; corporate DXGI blocks → GDI fallback |
| Linux | X11 usually fine; Wayland via portal, distro-dependent |

**macOS Screen Recording (one shot, so the app must carry the rest)** — the OS
shows the request exactly once. After that, allowed or dismissed, it never asks
again and capture fails silently (`xcap` cannot tell "not allowed" from "nothing
on screen"). `src-tauri/src/screenshot/permission.rs` therefore checks
`CGPreflightScreenCaptureAccess` **before any window is created**:

| State | Behaviour |
|-------|-----------|
| granted | capture as usual |
| never asked in this process | hand it to the OS (`CGRequestScreenCaptureAccess`, which also lists ACowork under Screen Recording) and show **nothing of ours**: an overlay or an error of ours next to that prompt takes its focus, macOS records a refusal, and it never asks again |
| asked and still denied | emit `desktop://screenshot-permission` → `ScreenPermissionDialog`: numbered steps, an "Open System Settings" deep link, and a live "I turned it on" recheck. The OS will not ask again — this dialog is the only way back |

Frames live only in-process / overlay memory; on cancel they are discarded and
never written to disk. Confirm writes clipboard + chat upload (explicit user
action). Debug logs must not dump bitmap pixels.

---

## 6. Tauri / engineering touchpoints

| Item | Change |
|------|--------|
| Cargo / npm | Add `tauri-plugin-global-shortcut` (+ JS bindings) |
| `capabilities/default.json` | Create overlay window, always-on-top, global-shortcut, write image clipboard |
| `tauri.conf.json` | `screenshot` window template (or runtime `WebviewWindow::new`) |
| Main bootstrap | `register_screenshot_hotkey()`; re-register on settings change |
| Frontend entry | Lightweight overlay bundle — do not pull the full app store graph |
| Settings UI | “Shortcuts → Screenshot”; conflict + macOS permission copy |

Suggested IPC (names flexible; semantics frozen):

| Command | Direction | Meaning |
|---------|-----------|---------|
| `screenshot_start` | hotkey → Rust | Grab + show overlay (hotkey calls Rust directly) |
| `screenshot_get_frame` | Overlay → Rust | Frame metadata + handle / path |
| `screenshot_confirm` | Overlay → Rust | Accept PNG bytes or temp path; Rust writes clipboard and emits to main |
| `screenshot_cancel` | Overlay → Rust | Close and drop frame |
| `write_clipboard_image` | any → Rust | Low-level PNG write; reusable |

Main-window event: `desktop://screenshot-ready`.
**Preferred payload:** after clipboard write, Rust drops PNG at
`%TEMP%/acowork-shot-*.png`; main window reads → `File` →
`attachImageToChatComposer`, then deletes the temp file. Avoid multi-MB base64
over IPC.

---

## 7. Delivery phases

| Phase | Scope | Acceptance |
|-------|-------|------------|
| **M1** | Win: hotkey + `+` → Screenshot + single/multi-monitor region + confirm → clipboard + composer (**no annotate**) | Both Alt+S and the menu close the loop; mixed-DPI dual monitor |
| **M2** | Annotate: rect / arrow / text + undo + color/stroke | Export includes marks; undo correct |
| **M3** | macOS + Linux capture & hotkey; permission copy; Wayland degrade | Three-platform smoke; remappable hotkey; menu hint follows |
| **M4** | Polish: handles, cross-monitor, failure toasts, conflicts, 4K/5K perf | No regression on main paste paths |

M1 is enough for internal dogfood; **“WeChat-like” externally means M2+M3**.

---

## 8. Test plan (summary)

| Class | Cases |
|-------|-------|
| Hotkey | Focused / unfocused / tray; remap; conflict failure UX; menu still starts capture after hotkey failure |
| `+` menu | Screenshot row on Chat / Group / Exec; click closes menu and opens overlay; disabled like Attachments; hint tracks remap |
| Capture | Single; dual side-by-side; mixed 100%/150% DPI; negative origin (primary right of secondary) |
| Region | Min size; full screen; cross-monitor; Esc leaves no new clipboard image from this session |
| Annotate | All three tools; CJK IME; undo to empty; empty region cannot confirm |
| Handoff | With composer: chip + clipboard paste into Paint; without: clipboard + toast |
| Limits | Oversize PNG: upload pre-check fails, clipboard still works |
| Regression | Existing Ctrl+V, drag-drop, paperclip upload unchanged |

Automate pure functions (coordinate math, compose bounds, hotkey parse); overlay
interaction = component tests + a manual multi-monitor checklist (CI has no real
multi-mon).

---

## 9. Alternatives rejected

| Option | Why not |
|--------|---------|
| Shell to OS snipping tool | No annotation; no direct composer handoff |
| Full-screen mask inside the main window | Broken when main is minimized / other virtual desktop; multi-mon hard |
| Annotate later in the main window | Extra step; breaks WeChat-like flow |
| Put capture in Gateway | Breaks Desktop boundary; remote nodes must not see the local screen |

---

## 10. Open questions

1. **Linux Wayland**: portal quality varies; does M3 officially accept “portal
   region only, no in-house rubber-band” on some distros?
2. **Default hotkey collisions**: how often is `Alt+A` taken on Windows; first-run
   probe + suggest `Ctrl+Shift+A`?
3. **HDR / color management**: DXGI color space — ship M1 as sRGB assumption,
   reopen if quality is bad.
4. **ADR**: if hotkey + overlay window model needs a long-term freeze, add
   `ADR-NNN-desktop-screenshot-overlay.md` before or with implementation; this
   design doc is enough to start coding.

---

## 11. Rollback

Desktop setting “Enable screenshot hotkey” (default on). Off → no registration,
no overlay. Code rollback removes `screenshot/` + the plugin; Gateway /
attachment protocol / existing paste paths stay intact.
