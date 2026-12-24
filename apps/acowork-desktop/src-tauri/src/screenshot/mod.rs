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
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, WebviewUrl, WebviewWindowBuilder,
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
/// Logical (CSS) units: [`park_overlay`] moves it with `LogicalPosition`.
const PARK_POS: f64 = -32_000.0;
/// Whether a *warm* overlay is kept alive off-screen between shots.
///
/// Windows-only, and it is a WebView2 workaround, not a design: `hide()` drops
/// the painted surface, so the next `show()` repaints a transparent window and
/// flashes a hole through the desktop (see [`park_overlay`]). Everywhere else
/// an ordered-front window parked at a negative coordinate is **not** hidden —
/// AppKit re-places off-screen windows onto a display when the arrangement
/// changes, which is how a precreated "Capturing…" box ended up on a user's
/// screen with no session to close it. So: no warm window off Windows, and the
/// overlay is created on the first shot instead.
const WARM_OVERLAY: bool = cfg!(target_os = "windows");
/// xcap reports monitor geometry in its own unit per platform: physical pixels
/// on Windows/Linux, **logical points** on macOS (`CGDisplayBounds`). Dividing
/// the macOS value by the scale factor — as the pixel platforms need — shrank
/// a 2x Retina overlay to a quarter of the desktop (the "small dim box" bug).
const MONITOR_GEOMETRY_IS_LOGICAL: bool = cfg!(target_os = "macos");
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
        // Raw xcap geometry stays in xcap's own unit for the capture call
        // (Windows BitBlt wants physical pixels); the logical rect is what the
        // overlay and the frontend consume.
        let geo = monitor_geometry(monitor, idx)?;
        let (px, py, pw, ph) = geo.raw;
        let scale = geo.scale_factor;

        let lx = geo.logical.x;
        let ly = geo.logical.y;
        let lw = geo.logical.width;
        let lh = geo.logical.height;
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

/// A rect in **logical** (CSS) pixels — the coordinate space the overlay
/// webview and [`FramePayload`] use. Every conversion out of xcap's
/// platform-dependent unit happens in [`monitor_logical_rect`], and the window
/// is moved/sized with `Logical*` types, so the two never disagree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogicalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl LogicalRect {
    /// Is a window top-left corner inside this rect?
    fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.width && py < self.y + self.height
    }
}

/// Convert one xcap monitor rect into logical pixels.
///
/// `geometry_is_logical` is a parameter rather than a `cfg!` read inside, so
/// both platform behaviours stay unit-testable on either host.
fn monitor_logical_rect(
    raw: (i32, i32, i32, i32),
    scale_factor: f64,
    geometry_is_logical: bool,
) -> LogicalRect {
    let (raw_x, raw_y, raw_w, raw_h) = raw;
    let scale = if scale_factor <= 0.0 { 1.0 } else { scale_factor };
    let divisor = if geometry_is_logical { 1.0 } else { scale };
    LogicalRect {
        x: raw_x as f64 / divisor,
        y: raw_y as f64 / divisor,
        width: raw_w as f64 / divisor,
        height: raw_h as f64 / divisor,
    }
}

/// One monitor, read out of xcap exactly once: the raw rect (in xcap's own
/// unit, what the Windows BitBlt path needs) plus its logical rect and scale.
struct MonitorGeometry {
    raw: (i32, i32, i32, i32),
    logical: LogicalRect,
    scale_factor: f64,
}

fn monitor_geometry(monitor: &xcap::Monitor, idx: usize) -> Result<MonitorGeometry, String> {
    let raw_scale = monitor.scale_factor().unwrap_or(1.0) as f64;
    let scale_factor = if raw_scale > 0.0 { raw_scale } else { 1.0 };
    let raw = (
        monitor.x().map_err(|e| format!("monitor[{idx}].x: {e}"))?,
        monitor.y().map_err(|e| format!("monitor[{idx}].y: {e}"))?,
        monitor
            .width()
            .map_err(|e| format!("monitor[{idx}].width: {e}"))? as i32,
        monitor
            .height()
            .map_err(|e| format!("monitor[{idx}].height: {e}"))? as i32,
    );
    Ok(MonitorGeometry {
        logical: monitor_logical_rect(raw, scale_factor, MONITOR_GEOMETRY_IS_LOGICAL),
        raw,
        scale_factor,
    })
}

/// Logical union of all monitors — used to size/position the overlay window.
fn virtual_desktop_logical_bounds() -> Result<LogicalRect, String> {
    let monitors = xcap::Monitor::all().map_err(|e| format!("Failed to enumerate monitors: {e}"))?;
    if monitors.is_empty() {
        return Err("No monitors available".into());
    }
    union_of(
        monitors
            .iter()
            .enumerate()
            .map(|(idx, m)| monitor_geometry(m, idx).map(|g| g.logical)),
    )
}

/// Pure union — split out so the bounding-box arithmetic is unit-testable.
fn union_of(
    rects: impl Iterator<Item = Result<LogicalRect, String>>,
) -> Result<LogicalRect, String> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for rect in rects {
        let rect = rect?;
        min_x = min_x.min(rect.x);
        min_y = min_y.min(rect.y);
        max_x = max_x.max(rect.x + rect.width);
        max_y = max_y.max(rect.y + rect.height);
    }
    if !min_x.is_finite() || !min_y.is_finite() {
        return Err("No monitors available".into());
    }
    Ok(LogicalRect {
        x: min_x,
        y: min_y,
        width: (max_x - min_x).max(1.0),
        height: (max_y - min_y).max(1.0),
    })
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

/// Take the overlay off the user's screen. Idempotent, and safe to call when
/// no window exists yet.
///
/// Windows parks the *warm* window off-screen instead of hiding it: `hide()`
/// drops the painted surface, so the next `show()` repaints from scratch over a
/// *transparent* window, and during those frames the overlay is a hole straight
/// through to whatever is behind the (also transparent) main window. That is
/// the "desktop app vanishes, the app behind shows up, then it comes back" bug.
/// A window moved off-screen stays "visible" to DWM/Chromium, keeps painting,
/// and returns with its last frame intact.
///
/// Everywhere else there is no such trick and no such need: the window is
/// really hidden. Parking off-screen on macOS is not hiding — an ordered-front
/// window at a negative coordinate is still a window AppKit will happily put
/// back on a display the moment the screen arrangement changes.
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

    if !WARM_OVERLAY {
        if let Err(e) = win.hide() {
            tracing::warn!("screenshot overlay hide failed: {e}");
        }
        return;
    }

    // Unconditional: parking must be idempotent. The builder's `position` is
    // clamped onto a monitor, so a freshly built window is NOT off-screen just
    // because it was asked to be — it sat on screen as a dim "Capturing…" box
    // that nothing ever moved.
    //
    // Sized to the virtual desktop *here*, never on show: bringing the overlay
    // back has to be a pure move, because a resize forces a repaint and
    // re-exposes the transparent window for a frame.
    if let Ok(rect) = virtual_desktop_logical_bounds() {
        let _ = win.set_size(LogicalSize::new(rect.width, rect.height));
    }
    let _ = win.set_position(LogicalPosition::new(PARK_POS, PARK_POS));

    // Post-condition, not a hope: a park that did not take is the difference
    // between an invisible warm window and a blocking box on someone's screen.
    // `outer_position` is physical, the virtual desktop is logical — convert
    // with the window's own scale factor before comparing.
    match (win.outer_position(), win.scale_factor()) {
        (Ok(p), Ok(scale)) => {
            let scale = if scale > 0.0 { scale } else { 1.0 };
            let (px, py) = (p.x as f64 / scale, p.y as f64 / scale);
            let on_screen = virtual_desktop_logical_bounds()
                .map(|vd| vd.contains(px, py))
                .unwrap_or(false);
            if on_screen {
                tracing::warn!(
                    x = px,
                    y = py,
                    "screenshot overlay did not park off-screen; hiding it instead"
                );
                let _ = win.hide();
            } else {
                tracing::debug!(x = px, y = py, "screenshot overlay parked");
            }
        }
        (Err(e), _) | (_, Err(e)) => {
            tracing::warn!("screenshot overlay position readback failed ({e}); hiding it");
            let _ = win.hide();
        }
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

/// Cover the virtual desktop with the overlay. Logical units, so the window
/// and the frame payload the frontend draws agree on Retina/Mixed-DPI.
fn place_overlay(app: &AppHandle, rect: LogicalRect) {
    if let Some(win) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = win.set_position(LogicalPosition::new(rect.x, rect.y));
        let _ = win.set_size(LogicalSize::new(rect.width, rect.height));
        let _ = win.set_always_on_top(true);
    }
}

fn place_and_show_overlay(app: &AppHandle, rect: LogicalRect) {
    place_overlay(app, rect);
    if let Some(win) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = win.show();
        let _ = win.set_focus();
        OVERLAY_IN_VIEW.store(true, Ordering::SeqCst);
        // Without keyboard focus the only exit from the overlay (Escape) never
        // arrives — worth a line, the last time it happened the box could not
        // be dismissed at all.
        if let Ok(false) = win.is_focused() {
            tracing::warn!("screenshot overlay shown without keyboard focus; Escape will not reach it");
        }
    }
}

/// Create the overlay webview if missing. On Windows the new window is parked
/// off-screen and kept painting (see [`park_overlay`]); elsewhere it stays
/// hidden until a shot actually needs it. When `show` is true, size it to the
/// virtual desktop and focus.
fn ensure_overlay(app: &AppHandle, show: bool) -> Result<(), String> {
    let rect = virtual_desktop_logical_bounds()?;

    if app.get_webview_window(OVERLAY_LABEL).is_some() {
        if show {
            place_and_show_overlay(app, rect);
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

    // Geometry while the window is still invisible. The builder's default
    // position is on-screen and its default size is not ours, and `set_*` is
    // queued while `show()` is synchronous on macOS — so a window shown before
    // its geometry lands flashes at the builder default for a frame. Placing
    // it here makes the later `show()` a pure visibility flip.
    place_overlay(app, rect);
    // Build hidden, park off-screen, *then* show: a shown window keeps a painted
    // surface (that is the whole point of parking), but it must never be shown
    // on a monitor first — the builder position gets clamped onto one. Off
    // Windows the window stays hidden: an off-screen "warm" window there is
    // just a box AppKit can put back on screen.
    park_overlay(app);
    if WARM_OVERLAY {
        let _ = win.show();
    }

    if show {
        place_and_show_overlay(app, rect);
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
    // and never a blank transparent window. A window created just below is not
    // mounted yet and gets the same reset from its own mount.
    notify_overlay(&app, CAPTURING_EVENT);
    if let Some(prev) = take_session() {
        clear_session_files(&prev);
    }
    // Create the webview without showing it (Windows already has it warm).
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
    // Warm the webview before the first shot — Windows only, where the
    // WebView2 create latency is the reason to keep a window alive at all.
    // Elsewhere the overlay is created by the shot that needs it: a precreated
    // window with no session is a box with nothing to close it.
    if !WARM_OVERLAY {
        return;
    }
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

#[cfg(test)]
mod tests {
    use super::{monitor_logical_rect, LogicalRect};

    /// The Retina regression: `CGDisplayBounds` already reports points, so a
    /// 1920x1080@2x display must stay 1920x1080 — the old code divided by the
    /// scale factor twice and put a 960x540 box in the corner of the desktop.
    #[test]
    fn macos_points_are_not_divided_by_the_scale_factor_again() {
        let rect = monitor_logical_rect((0, 0, 1920, 1080), 2.0, true);
        assert_eq!(
            rect,
            LogicalRect {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            }
        );
    }

    /// Windows/Linux report pixels, so those *do* need the scale factor.
    #[test]
    fn pixel_geometry_is_scaled_down_to_logical() {
        let rect = monitor_logical_rect((3840, 0, 3840, 2160), 2.0, false);
        assert_eq!(
            rect,
            LogicalRect {
                x: 1920.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            }
        );
    }

    /// A nonsense scale factor must not divide by zero or flip signs.
    #[test]
    fn non_positive_scale_factor_falls_back_to_one() {
        let rect = monitor_logical_rect((100, 200, 800, 600), 0.0, false);
        assert_eq!(
            rect,
            LogicalRect {
                x: 100.0,
                y: 200.0,
                width: 800.0,
                height: 600.0,
            }
        );
    }

    /// `contains` is the park post-condition: the off-screen parking spot must
    /// read as outside the virtual desktop on every monitor layout.
    #[test]
    fn park_position_is_outside_the_virtual_desktop() {
        let vd = LogicalRect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        assert!(!vd.contains(-32_000.0, -32_000.0));
        assert!(vd.contains(0.0, 0.0));
        assert!(vd.contains(1919.0, 1079.0));
        assert!(!vd.contains(1920.0, 1080.0));
    }
}

