//! macOS screen-recording (TCC) permission gate — design doc 38 §5.5.
//!
//! macOS answers the screen-recording request exactly **once per app** and then
//! records a decision: after that first prompt has been answered — or merely
//! dismissed — no API asks again and every capture quietly returns nothing
//! usable. `xcap` cannot tell "not allowed" from "nothing on screen", so the
//! gate has to sit in front of the capture:
//!
//! - granted → capture as usual.
//! - never asked in this process → hand it to the OS (`CGRequestScreenCaptureAccess`,
//!   which is also what puts ACowork into System Settings → Screen Recording)
//!   and show **nothing of ours** while that prompt is up. This is the whole
//!   point of the module: an overlay window or an error toast of ours appearing
//!   next to the system prompt took its key focus, macOS counted the dismissal
//!   as a refusal, and the app was never asked again — the "始终报错、再也不弹权限"
//!   bug.
//! - asked and still blocked → guide the user ourselves
//!   (`desktop://screenshot-permission` → `ScreenPermissionDialog`), because
//!   from here on the OS will stay silent for the life of the install.

#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};

/// Main-webview event: "screenshot is blocked by macOS; walk the user through
/// the permission". Fired at most once per blocked attempt.
#[cfg(target_os = "macos")]
pub const PERMISSION_EVENT: &str = "desktop://screenshot-permission";

/// System Settings → Privacy & Security → Screen Recording. Apple's
/// `x-apple.systempreferences:` deep link; the pane id is stable since 10.15.
#[cfg(target_os = "macos")]
const SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/// True once this process has handed the one-shot request to the OS.
#[cfg(target_os = "macos")]
static ASKED: AtomicBool = AtomicBool::new(false);

/// What to do about the current state. Pure, so the decision is testable off
/// macOS (the FFI around it is not).
#[derive(Debug, PartialEq, Eq)]
#[cfg(any(target_os = "macos", test))]
enum Gate {
    Proceed,
    AskSystem,
    Guide,
}

#[cfg(any(target_os = "macos", test))]
fn decide(granted: bool, asked: bool) -> Gate {
    match (granted, asked) {
        (true, _) => Gate::Proceed,
        (false, false) => Gate::AskSystem,
        (false, true) => Gate::Guide,
    }
}

#[cfg(target_os = "macos")]
mod platform {
    // Declared here instead of pulling `objc2-core-graphics` in as a direct
    // dependency: these two functions are the entire surface needed, and
    // `#[link]` costs one attribute.
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        /// Current state, never prompts, never mutates TCC.
        fn CGPreflightScreenCaptureAccess() -> bool;
        /// Registers the app in the Screen Recording list and shows the OS
        /// prompt if (and only if) TCC has no decision for this app yet.
        fn CGRequestScreenCaptureAccess() -> bool;
    }

    pub fn granted() -> bool {
        unsafe { CGPreflightScreenCaptureAccess() }
    }

    pub fn request() -> bool {
        unsafe { CGRequestScreenCaptureAccess() }
    }
}

/// `false` means: do not capture, do not build a window, do not toast.
#[cfg(target_os = "macos")]
pub fn ensure(app: &tauri::AppHandle) -> bool {
    use tauri::{Emitter, Manager};

    let granted = platform::granted();
    let asked = ASKED.swap(true, Ordering::SeqCst);
    match decide(granted, asked) {
        Gate::Proceed => true,
        // Allowed (sometimes synchronously) → shoot this same press. Not
        // allowed → stay silent: the system prompt is on screen and owns the
        // focus, our next press asks again and lands in `Guide`.
        Gate::AskSystem => platform::request() && platform::granted(),
        Gate::Guide => {
            tracing::info!("screenshot blocked: screen recording permission missing");
            super::focus_main(app);
            if let Some(main) = app.get_webview_window(super::MAIN_LABEL) {
                let _ = main.emit(PERMISSION_EVENT, ());
            }
            false
        }
    }
}

/// Re-read the live state (the guidance dialog's "我已打开" button).
#[cfg(target_os = "macos")]
pub fn granted() -> bool {
    platform::granted()
}

/// Open System Settings on the Screen Recording pane.
#[cfg(target_os = "macos")]
pub fn open_settings() -> Result<(), String> {
    // `open` goes through the OS handler for the scheme, so the deep link is
    // resolved by macOS itself rather than by us guessing a pane path.
    let status = std::process::Command::new("open")
        .arg(SETTINGS_URL)
        .status()
        .map_err(|e| format!("Failed to launch System Settings: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("System Settings exited with {status}"))
    }
}

#[cfg(test)]
mod tests {
    use super::{decide, Gate};

    #[test]
    fn the_os_prompt_is_asked_once_per_process_then_we_guide() {
        assert_eq!(decide(true, false), Gate::Proceed);
        assert_eq!(decide(true, true), Gate::Proceed);
        assert_eq!(decide(false, false), Gate::AskSystem);
        assert_eq!(decide(false, true), Gate::Guide);
    }
}
