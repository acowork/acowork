//! Desktop region screenshot + annotate overlay (design doc 38).
//!
//! Capture all monitors via `xcap`, open a transparent always-on-top overlay
//! webview (`label = "screenshot"`), let the frontend select/annotate, then
//! on confirm write the same PNG to the system clipboard and emit
//! `desktop://screenshot-ready` to the main webview for
//! `attachImageToChatComposer`.

use arboard::{Clipboard, ImageData};
use base64::Engine as _;
use serde::Serialize;
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder,
};

#[cfg(target_os = "windows")]
mod capture_windows;
mod permission;

const OVERLAY_LABEL: &str = "screenshot";
const MAIN_LABEL: &str = "main";
const READY_EVENT: &str = "desktop://screenshot-ready";
/// Overlay listens for this after a capture finishes (or is refreshed).
const FRAME_READY_EVENT: &str = "screenshot://frame-ready";
/// Fired when a new shot begins so a warm overlay resets to "Capturing…".
const CAPTURING_EVENT: &str = "screenshot://capturing";
// Default matches design doc 38 / WeChat-adjacent muscle memory. Avoid Alt+A
// (WeChat). Hide path focuses `main` before dismissing the skip_taskbar
// overlay so bare Alt does not bounce foreground to another app.
const DEFAULT_ACCELERATOR: &str = "Alt+S";

/// One captured monitor frame living on disk for the overlay to `<img>` via
/// `convertFileSrc`. Coordinates are **logical** CSS pixels relative to the
/// virtual-desktop origin stored in [`FrameSession`].
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorFrame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub scale_factor: f64,
    /// Absolute filesystem path to a BMP capture (overlay loads via fetch→blob
    /// so the canvas is not tainted).
    pub path: String,
}

/// Virtual-desktop frame metadata returned by [`screenshot_get_frame`].
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FramePayload {
    pub origin_x: f64,
    pub origin_y: f64,
    pub width: f64,
    pub height: f64,
    pub monitors: Vec<MonitorFrame>,
    /// App highlight / accent color (synced from settings). Selection chrome
    /// uses this instead of a hard-coded white.
    pub accent_color: String,
}

struct FrameSession {
    origin_x: f64,
    origin_y: f64,
    width: f64,
    height: f64,
    monitors: Vec<MonitorFrame>,
    /// Temp PNG paths from the capture step (deleted on cancel/confirm).
    capture_paths: Vec<PathBuf>,
}

static SESSION: Mutex<Option<FrameSession>> = Mutex::new(None);
static SHOT_COUNTER: AtomicU64 = AtomicU64::new(0);
/// True while the overlay is on the user's screen (between show and park).
static OVERLAY_IN_VIEW: AtomicBool = AtomicBool::new(false);
/// Off-screen parking spot for the warm overlay — the classic Win32
/// "restored but invisible" coordinate, far outside any virtual desktop.
const PARK_POS: i32 = -32_000;
/// Last accent hex pushed from the main webview (`settingsStore`). Default
/// matches `DEFAULT_ACCENT_COLOR` in the frontend.
static ACCENT_COLOR: Mutex<String> = Mutex::new(String::new());

const DEFAULT_ACCENT_COLOR: &str = "#3b82f6";

fn accent_color_now() -> String {
    ACCENT_COLOR
        .lock()
        .ok()
        .map(|g| {
            let s = g.trim();
            if s.is_empty() {
                DEFAULT_ACCENT_COLOR.to_string()
            } else {
                s.to_string()
            }
        })
        .unwrap_or_else(|| DEFAULT_ACCENT_COLOR.to_string())
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn temp_shot_path(kind: &str, ext: &str) -> PathBuf {
    let name = format!(
        "acowork-shot-{}-{}-{}-{:04}.{}",
        kind,
        std::process::id(),
        now_ms(),
        SHOT_COUNTER.fetch_add(1, Ordering::Relaxed) & 0xFFFF,
        ext
    );
    std::env::temp_dir().join(name)
}

fn clear_session_files(session: &FrameSession) {
    for path in &session.capture_paths {
        let _ = std::fs::remove_file(path);
    }
}

fn take_session() -> Option<FrameSession> {
    SESSION.lock().ok().and_then(|mut g| g.take())
}

fn store_session(session: FrameSession) {
    if let Ok(mut g) = SESSION.lock() {
        if let Some(prev) = g.take() {
            clear_session_files(&prev);
        }
        *g = Some(session);
    }
}

/// Grab one monitor's pixels. Windows uses GDI BitBlt (fast); elsewhere xcap.
fn capture_monitor_rgba(
    idx: usize,
    monitor: &xcap::Monitor,
    px: i32,
    py: i32,
    pw: i32,
    ph: i32,
) -> Result<image::RgbaImage, String> {
    #[cfg(target_os = "windows")]
    {
        match capture_windows::capture_rect_bgra(px, py, pw, ph) {
            Ok(img) => return Ok(img),
            Err(e) => {
                tracing::warn!("GDI capture failed for monitor[{idx}] ({e}); falling back to xcap");
            }
        }
    }
    let _ = (px, py, pw, ph);
    monitor
        .capture_image()
        .map_err(|e| format!("Failed to capture monitor[{idx}]: {e}"))
}

/// Write RGBA as an uncompressed BMP. JPEG encode was ~2s in debug builds;
/// BMP is essentially a header + memcpy and keeps the overlay snappy.
fn write_capture_bmp(rgba: image::RgbaImage) -> Result<PathBuf, String> {
    let path = temp_shot_path("cap", "bmp");
    rgba.save_with_format(&path, image::ImageFormat::Bmp)
        .map_err(|e| format!("BMP write failed: {e}"))?;
    Ok(path)
}

/// Capture every monitor and compute the logical virtual-desktop bounds.
fn capture_all_monitors() -> Result<FrameSession, String> {
    let t0 = std::time::Instant::now();
    let monitors = xcap::Monitor::all().map_err(|e| format!("Failed to enumerate monitors: {e}"))?;
    if monitors.is_empty() {
        return Err("No monitors available for screenshot".into());
    }

    let mut frames: Vec<MonitorFrame> = Vec::with_capacity(monitors.len());
    let mut capture_paths: Vec<PathBuf> = Vec::with_capacity(monitors.len());

    // Logical bounding box (for the overlay coordinate system).
    let mut log_min_x = f64::INFINITY;
    let mut log_min_y = f64::INFINITY;
    let mut log_max_x = f64::NEG_INFINITY;
    let mut log_max_y = f64::NEG_INFINITY;

    for (idx, monitor) in monitors.iter().enumerate() {
        let scale = monitor.scale_factor().unwrap_or(1.0) as f64;
        let scale = if scale <= 0.0 { 1.0 } else { scale };

        let px = monitor.x().map_err(|e| format!("monitor[{idx}].x: {e}"))?;
        let py = monitor.y().map_err(|e| format!("monitor[{idx}].y: {e}"))?;
        let pw = monitor
            .width()
            .map_err(|e| format!("monitor[{idx}].width: {e}"))? as i32;
        let ph = monitor
            .height()
            .map_err(|e| format!("monitor[{idx}].height: {e}"))? as i32;

        let lx = px as f64 / scale;
        let ly = py as f64 / scale;
        let lw = pw as f64 / scale;
        let lh = ph as f64 / scale;
        log_min_x = log_min_x.min(lx);
        log_min_y = log_min_y.min(ly);
        log_max_x = log_max_x.max(lx + lw);
        log_max_y = log_max_y.max(ly + lh);

        let t_cap = std::time::Instant::now();
        let rgba = capture_monitor_rgba(idx, monitor, px, py, pw, ph)?;
        let cap_ms = t_cap.elapsed().as_millis();
        let t_enc = std::time::Instant::now();
        let path = write_capture_bmp(rgba)?;
        tracing::info!(
            monitor = idx,
            cap_ms,
            write_ms = t_enc.elapsed().as_millis(),
            "screenshot capture monitor done"
        );

        frames.push(MonitorFrame {
            // Absolute logical coords for now; rewritten relative to origin below.
            x: lx,
            y: ly,
            width: lw,
            height: lh,
            scale_factor: scale,
            path: path.to_string_lossy().into_owned(),
        });
        capture_paths.push(path);
    }

    let origin_x = log_min_x;
    let origin_y = log_min_y;
    let width = (log_max_x - log_min_x).max(1.0);
    let height = (log_max_y - log_min_y).max(1.0);

    for frame in &mut frames {
        frame.x -= origin_x;
        frame.y -= origin_y;
    }

    tracing::info!(
        total_ms = t0.elapsed().as_millis(),
        monitors = frames.len(),
        "screenshot capture_all_monitors done"
    );

    Ok(FrameSession {
        origin_x,
        origin_y,
        width,
        height,
        monitors: frames,
        capture_paths,
    })
}

/// Physical union of all monitors — used to size/position the overlay window.
fn virtual_desktop_physical_bounds() -> Result<(i32, i32, u32, u32), String> {
    let monitors = xcap::Monitor::all().map_err(|e| format!("Failed to enumerate monitors: {e}"))?;
    if monitors.is_empty() {
        return Err("No monitors available".into());
    }
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for (idx, monitor) in monitors.iter().enumerate() {
        let px = monitor.x().map_err(|e| format!("monitor[{idx}].x: {e}"))?;
        let py = monitor.y().map_err(|e| format!("monitor[{idx}].y: {e}"))?;
        let pw = monitor
            .width()
            .map_err(|e| format!("monitor[{idx}].width: {e}"))? as i32;
        let ph = monitor
            .height()
            .map_err(|e| format!("monitor[{idx}].height: {e}"))? as i32;
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px.saturating_add(pw));
        max_y = max_y.max(py.saturating_add(ph));
    }
    let w = (max_x - min_x).max(1) as u32;
    let h = (max_y - min_y).max(1) as u32;
    Ok((min_x, min_y, w, h))
}

/// Focus the main window so Windows does not hand foreground to a foreign app
/// when a `skip_taskbar` overlay is hidden.
fn focus_main(app: &AppHandle) {
    if let Some(main) = app.get_webview_window(MAIN_LABEL) {
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
    }
}

/// Park the overlay OFF-SCREEN instead of hiding it.
///
/// `hide()` drops the window's painted surface; the next `show()` repaints from
/// scratch over a *transparent* window, and during those frames the overlay is
/// a hole straight through to whatever is behind the (also transparent) main
/// window. That is the "desktop app vanishes, the app behind shows up, then it
/// comes back" bug — it only hit some runs because it depends on how far the
/// repaint got before the frozen frame landed. A window moved off-screen stays
/// "visible" to DWM/Chromium, keeps painting, and returns with its last frame
/// intact; the next frame replaces it a moment later.
///
/// Focus goes to `main` *before* the move: the overlay is `skip_taskbar`, so
/// sliding it away while it holds foreground lets Windows hand foreground to
/// another process (feels like Alt+Tab away and back).
fn park_overlay(app: &AppHandle) {
    let Some(win) = app.get_webview_window(OVERLAY_LABEL) else {
        return;
    };
    // Only a window the user was looking at owns the foreground.
    if OVERLAY_IN_VIEW.swap(false, Ordering::SeqCst) {
        focus_main(app);
    }
    // Unconditional: parking must be idempotent. The builder's `position` is
    // clamped onto a monitor, so a freshly built window is NOT off-screen just
    // because it was asked to be — it sat on screen as a dim "Capturing…" box
    // that nothing ever moved.
    //
    // Sized to the virtual desktop *here*, never on show: bringing the overlay
    // back has to be a pure move, because a resize forces a repaint and
    // re-exposes the transparent window for a frame.
    if let Ok((_, _, pw, ph)) = virtual_desktop_physical_bounds() {
        let _ = win.set_size(PhysicalSize::new(pw, ph));
    }
    let _ = win.set_position(PhysicalPosition::new(PARK_POS, PARK_POS));
    if let Ok(p) = win.outer_position() {
        tracing::debug!(x = p.x, y = p.y, "screenshot overlay parked");
    }
}

/// Wake the overlay UI. Prefer `eval` over `emit` — Tauri event delivery to a
/// parked-then-shown secondary webview was racing and left the UI stuck on
/// "No active screenshot session".
fn notify_overlay(app: &AppHandle, event: &str) {
    if let Some(win) = app.get_webview_window(OVERLAY_LABEL) {
        let js = if event == CAPTURING_EVENT {
            "window.__acoworkScreenshot && window.__acoworkScreenshot.onCapturing();"
        } else if event == FRAME_READY_EVENT {
            "window.__acoworkScreenshot && window.__acoworkScreenshot.onFrameReady();"
        } else {
            return;
        };
        if let Err(e) = win.eval(js) {
            tracing::warn!("screenshot overlay eval({event}) failed: {e}");
            let _ = win.emit(event, ());
        }
    }
}

/// WebView2 profile dir for the overlay — MUST differ from the main window's
/// when `additional_browser_args` differ, otherwise Windows returns
/// `HRESULT(0x8007139F)` ("group or resource is not in the correct state")
/// and the overlay never opens (tauri#11144 / wry WebView2 env mismatch).
fn overlay_data_dir(app: &AppHandle) -> PathBuf {
    app.path()
        .app_local_data_dir()
        .map(|d| d.join("screenshot-webview"))
        .unwrap_or_else(|_| std::env::temp_dir().join("acowork-screenshot-webview"))
}

/// Same browser-args string as `tauri.conf.json` → `app.windows[0].additionalBrowserArgs`
/// so the overlay WebView2 environment is a consistent twin of main, living in
/// its own [`overlay_data_dir`]. They must stay byte-identical: a WebView2
/// environment with different args needs its own profile dir (see
/// [`overlay_data_dir`]).
///
/// `CalculateNativeWinOcclusion` is off on purpose, and [`park_overlay`]
/// depends on it: the warm overlay lives off-screen between shots, and with
/// occlusion detection on Chromium treats it as forever-covered and stops
/// painting, which brings the see-through hole back. Same switch Wails/OBS-class
/// embedders use; wry only exposes it as
/// `with_native_window_occlusion(false)`.
#[cfg(target_os = "windows")]
const OVERLAY_BROWSER_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion --disable-breakpad";

fn place_overlay(app: &AppHandle, px: i32, py: i32, pw: u32, ph: u32) {
    if let Some(win) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = win.set_position(PhysicalPosition::new(px, py));
        let _ = win.set_size(PhysicalSize::new(pw, ph));
        let _ = win.set_always_on_top(true);
    }
}

fn place_and_show_overlay(app: &AppHandle, px: i32, py: i32, pw: u32, ph: u32) {
    place_overlay(app, px, py, pw, ph);
    if let Some(win) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = win.show();
        let _ = win.set_focus();
        OVERLAY_IN_VIEW.store(true, Ordering::SeqCst);
    }
}

/// Create the overlay webview if missing (parked off-screen, still painting —
/// see [`park_overlay`]). When `show` is true, size it to the virtual desktop
/// and focus.
fn ensure_overlay(app: &AppHandle, show: bool) -> Result<(), String> {
    let (px, py, pw, ph) = virtual_desktop_physical_bounds()?;

    if app.get_webview_window(OVERLAY_LABEL).is_some() {
        if show {
            place_and_show_overlay(app, px, py, pw, ph);
        } else {
            park_overlay(app);
        }
        return Ok(());
    }

    let data_dir = overlay_data_dir(app);
    let _ = std::fs::create_dir_all(&data_dir);

    // Leading slash matches Vite / packaged multi-page entry
    // (`/screenshot.html`); bare `screenshot.html` 404s in some WebView2 builds.
    let url = WebviewUrl::App("/screenshot.html".into());
    // Builder position/size are logical; we always re-apply Physical* after
    // create so mixed-DPI virtual-desktop bounds stay exact.
    let builder = WebviewWindowBuilder::new(app, OVERLAY_LABEL, url)
        .title("Screenshot")
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .visible(false)
        .data_directory(data_dir);

    #[cfg(target_os = "windows")]
    let builder = builder
        .shadow(false)
        // Avoid the white flash on transparent Win32 windows.
        .no_redirection_bitmap(true)
        .additional_browser_args(OVERLAY_BROWSER_ARGS);

    let win = builder
        .build()
        .map_err(|e| format!("Failed to open screenshot overlay: {e}"))?;

    // Build hidden, park off-screen, *then* show: a shown window keeps a painted
    // surface (that is the whole point of parking), but it must never be shown
    // on a monitor first — the builder position gets clamped onto one.
    park_overlay(app);
    let _ = win.show();

    if show {
        place_and_show_overlay(app, px, py, pw, ph);
    }
    Ok(())
}

fn open_or_reuse_overlay(app: &AppHandle) -> Result<(), String> {
    ensure_overlay(app, true)
}

/// Write the composed PNG to the OS clipboard.
///
/// Decode happens off the UI thread. `arboard::set_image` runs on the UI
/// thread so Windows keeps the clipboard owner alive (a tokio worker would
/// exit and Windows would empty the board). arboard places both the
/// registered `PNG` format and `CF_DIBV5` — PNG-only was invisible to Paint /
/// many Win32 paste targets and to some WebView2 paste paths.
async fn write_clipboard_png(app: &AppHandle, png_bytes: Vec<u8>) -> Result<(), String> {
    let prepared = tokio::task::spawn_blocking(move || {
        let img = image::load_from_memory(&png_bytes)
            .map_err(|e| format!("Invalid PNG for clipboard: {e}"))?
            .into_rgba8();
        let (w, h) = img.dimensions();
        Ok::<_, String>((w, h, img.into_raw()))
    })
    .await
    .map_err(|e| format!("Clipboard prepare join: {e}"))??;

    let (tx, rx) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let (w, h, bytes) = prepared;
        let result = (|| {
            let mut clipboard =
                Clipboard::new().map_err(|e| format!("Failed to open clipboard: {e}"))?;
            clipboard
                .set_image(ImageData {
                    width: w as usize,
                    height: h as usize,
                    bytes: Cow::Owned(bytes),
                })
                .map_err(|e| format!("Failed to write image to clipboard: {e}"))?;
            Ok::<_, String>((w, h))
        })();
        let _ = tx.send(result);
    })
    .map_err(|e| format!("Failed to dispatch clipboard write: {e}"))?;

    match tokio::time::timeout(std::time::Duration::from_secs(3), rx).await {
        Ok(Ok(Ok((w, h)))) => {
            tracing::info!(w, h, "screenshot_confirm: clipboard image set");
            Ok(())
        }
        Ok(Ok(Err(e))) => Err(e),
        Ok(Err(_)) => Err("Clipboard write oneshot dropped".into()),
        Err(_) => Err("Clipboard write timed out".into()),
    }
}

/// Start (or restart) a screenshot session.
///
/// Capture happens while the overlay is **off-screen** (parked at
/// [`PARK_POS`], outside the virtual desktop, so BitBlt cannot see it).
/// Showing the overlay first baked our own "Capturing…" chrome into the frozen
/// frame (user saw the selection UI with Capturing printed on the desktop
/// image). WeChat-style: grab first, then open the annotate UI on a clean
/// freeze.
#[tauri::command]
pub async fn screenshot_start(app: AppHandle) -> Result<(), String> {
    // macOS screen recording: gate first, before any window of ours exists.
    // See `permission` — an overlay or an error toast next to the one-shot
    // system prompt is what made macOS record a refusal and stop asking.
    #[cfg(target_os = "macos")]
    if !permission::ensure(&app) {
        return Ok(());
    }
    // Must be off-screen before BitBlt or we capture ourselves.
    park_overlay(&app);
    // Reset the warm overlay to its neutral "Capturing…" screen now, while it
    // is still parked: it has the whole capture (~600ms) to repaint, so the
    // frame the user sees when it slides back in is never a stale screenshot
    // and never a blank transparent window.
    notify_overlay(&app, CAPTURING_EVENT);
    if let Some(prev) = take_session() {
        clear_session_files(&prev);
    }
    // Warm the webview without showing it.
    if let Err(e) = ensure_overlay(&app, false) {
        tracing::warn!("screenshot_start: ensure overlay failed: {e}");
    }

    tracing::info!("screenshot_start: begin capture");
    let session = tokio::task::spawn_blocking(capture_all_monitors)
        .await
        .map_err(|e| format!("Capture task failed: {e}"))?
        .map_err(|e| {
            tracing::warn!("screenshot_start: capture failed: {e}");
            e
        })?;

    tracing::info!(
        monitors = session.monitors.len(),
        width = session.width,
        height = session.height,
        "screenshot_start: capture ok, showing overlay"
    );
    store_session(session);
    open_or_reuse_overlay(&app).map_err(|e| {
        tracing::warn!("screenshot_start: overlay failed: {e}");
        e
    })?;
    notify_overlay(&app, FRAME_READY_EVENT);
    Ok(())
}

/// Overlay → Rust: current virtual-desktop frame metadata + image paths.
#[tauri::command]
pub fn screenshot_get_frame() -> Result<FramePayload, String> {
    let guard = SESSION
        .lock()
        .map_err(|_| "Screenshot session lock poisoned".to_string())?;
    let session = guard
        .as_ref()
        .ok_or_else(|| "No active screenshot session".to_string())?;
    Ok(FramePayload {
        origin_x: session.origin_x,
        origin_y: session.origin_y,
        width: session.width,
        height: session.height,
        monitors: session.monitors.clone(),
        accent_color: accent_color_now(),
    })
}

/// Main webview → Rust: keep the overlay selection chrome on the user's
/// highlight color. Best-effort; invalid / empty values fall back to default.
#[tauri::command]
pub fn screenshot_set_accent_color(color: String) -> Result<(), String> {
    let trimmed = color.trim();
    let next = if trimmed.is_empty() || !trimmed.starts_with('#') {
        DEFAULT_ACCENT_COLOR.to_string()
    } else {
        trimmed.to_string()
    };
    let mut guard = ACCENT_COLOR
        .lock()
        .map_err(|_| "Screenshot accent lock poisoned".to_string())?;
    *guard = next;
    Ok(())
}

/// Overlay → Rust: accept composed PNG (base64), write clipboard + temp file,
/// notify main, hide overlay (keep warm for next shot).
#[tauri::command]
pub async fn screenshot_confirm(app: AppHandle, png_base64: String) -> Result<(), String> {
    tracing::info!(
        bytes_b64 = png_base64.len(),
        "screenshot_confirm: begin"
    );
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode(png_base64.as_bytes())
        .map_err(|e| format!("Invalid base64 PNG: {e}"))?;

    if png_bytes.is_empty() {
        return Err("Empty PNG payload".into());
    }
    // Same 50 MiB ceiling as clipboard blob paste — a region shot larger than
    // that is not a deliberate chat attachment.
    const MAX_BYTES: usize = 50 * 1024 * 1024;
    if png_bytes.len() > MAX_BYTES {
        return Err(format!(
            "Screenshot PNG is {} bytes, exceeds {} byte cap",
            png_bytes.len(),
            MAX_BYTES
        ));
    }

    let done_path = temp_shot_path("done", "png");
    let partial = done_path.with_extension("png.partial");
    tokio::fs::write(&partial, &png_bytes)
        .await
        .map_err(|e| format!("Failed to write screenshot temp: {e}"))?;
    tokio::fs::rename(&partial, &done_path)
        .await
        .map_err(|e| format!("Failed to finalize screenshot temp: {e}"))?;

    let path_str = done_path.to_string_lossy().into_owned();

    // Composer handoff is the primary product path; clipboard is best-effort
    // so a clipboard lock (another app) cannot strand Done. UI-thread hop is
    // only OpenClipboard/SetClipboardData (see write_clipboard_png docs).
    if let Err(e) = write_clipboard_png(&app, png_bytes).await {
        tracing::warn!("screenshot_confirm: clipboard write failed: {e}");
    }

    if let Some(main) = app.get_webview_window(MAIN_LABEL) {
        if let Err(e) = main.emit(READY_EVENT, serde_json::json!({ "path": path_str.clone() })) {
            tracing::warn!("screenshot_confirm: emit to main failed: {e}");
            return Err(format!("Failed to hand off to chat: {e}"));
        }
    } else {
        tracing::warn!("screenshot_confirm: main webview missing; clipboard-only");
    }

    if let Some(session) = take_session() {
        clear_session_files(&session);
    }
    park_overlay(&app);
    tracing::info!(path = %path_str, "screenshot_confirm: done");
    Ok(())
}

/// Cancel the overlay session and discard capture temps.
#[tauri::command]
pub fn screenshot_cancel(app: AppHandle) -> Result<(), String> {
    if let Some(session) = take_session() {
        clear_session_files(&session);
    }
    park_overlay(&app);
    Ok(())
}

/// Overlay → Rust: did the user just flip the macOS switch? The guidance dialog
/// re-reads the live TCC state with this instead of guessing.
#[tauri::command]
pub fn screenshot_permission_granted() -> bool {
    #[cfg(target_os = "macos")]
    {
        permission::granted()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Open System Settings → Privacy & Security → Screen Recording (macOS only).
#[tauri::command]
pub fn screenshot_open_permission_settings() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        permission::open_settings()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("Only macOS needs a screen-recording permission".into())
    }
}

/// Best-effort delete of a temp path emitted via `desktop://screenshot-ready`.
/// Only paths under the OS temp dir whose filename starts with `acowork-shot-`
/// are accepted.
#[tauri::command]
pub fn screenshot_cleanup_temp(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    let file_name = p
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Invalid path".to_string())?;
    if !file_name.starts_with("acowork-shot-") {
        return Err("Refusing to delete non-screenshot temp path".into());
    }
    let temp = std::env::temp_dir();
    let canonical_temp = temp.canonicalize().unwrap_or(temp);
    let canonical = p
        .canonicalize()
        .map_err(|e| format!("Path not found: {e}"))?;
    if !canonical.starts_with(&canonical_temp) {
        return Err("Refusing to delete path outside temp dir".into());
    }
    let _ = std::fs::remove_file(&canonical);
    Ok(())
}

/// Register (or re-register) the global screenshot hotkey.
///
/// Default accelerator is `Alt+S` (`⌥S` on macOS via the plugin).
/// The plugin must already be installed with a handler that calls
/// [`screenshot_start`] on Pressed (see [`install_global_shortcut_plugin`]).
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn register_screenshot_hotkey(app: &AppHandle, accelerator: &str) -> Result<(), String> {
    use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};

    let accel = if accelerator.trim().is_empty() {
        DEFAULT_ACCELERATOR
    } else {
        accelerator.trim()
    };

    let shortcut: Shortcut = accel
        .parse()
        .map_err(|e| format!("Invalid screenshot hotkey '{accel}': {e}"))?;

    // Drop any previous registration first so a settings rebind does not fail
    // with "already registered".
    let _ = app.global_shortcut().unregister(shortcut.clone());
    app.global_shortcut()
        .register(shortcut)
        .map_err(|e| format!("Failed to register screenshot hotkey: {e}"))?;

    tracing::info!("Screenshot hotkey registered: {accel}");
    Ok(())
}

/// Install `tauri-plugin-global-shortcut` with a handler that starts a
/// screenshot session on any registered shortcut Pressed event. Currently
/// only `Alt+S` is registered — when settings add more shortcuts, match
/// on the shortcut identity here before calling start.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn install_global_shortcut_plugin(app: &AppHandle) -> Result<(), String> {
    use tauri_plugin_global_shortcut::ShortcutState;

    app.plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(|app, _shortcut, event| {
                if event.state != ShortcutState::Pressed {
                    return;
                }
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = screenshot_start(app).await {
                        tracing::warn!("screenshot hotkey failed: {e}");
                    }
                });
            })
            .build(),
    )
    .map_err(|e| format!("Failed to init global-shortcut plugin: {e}"))?;

    register_screenshot_hotkey(app, DEFAULT_ACCELERATOR)
}

/// Best-effort hotkey install + warm the overlay webview so the first shot
/// does not pay WebView2 create latency.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn init_screenshot_hotkey(app: &AppHandle) {
    if let Err(e) = install_global_shortcut_plugin(app) {
        tracing::warn!(
            "Screenshot hotkey not registered ({e}); menu entry remains available"
        );
    }
    // Pre-create parked off-screen — failures are non-fatal; the first shot
    // will create it then.
    if let Err(e) = ensure_overlay(app, false) {
        tracing::warn!("screenshot overlay precreate skipped: {e}");
    } else {
        tracing::info!("screenshot overlay precreated (parked off-screen)");
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn init_screenshot_hotkey(_app: &AppHandle) {}

/// True when `label` is the screenshot overlay — close must destroy, not hide.
pub fn is_overlay_label(label: &str) -> bool {
    label == OVERLAY_LABEL
}
