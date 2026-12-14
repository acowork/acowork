//! Settings/config commands
//
// Config and log management are now handled directly by the frontend
// via fetch() to the Gateway HTTP API (getGatewayUrl()). This ensures
// correct behavior in both local and remote Gateway scenarios.
//
// The one exception is machine-local UI state that has no business living in
// the Gateway (it describes THIS installation, not the deployment) and no
// business living in the webview's localStorage either — WebView2's data
// directory is not removed by the uninstaller, so a flag kept there survived
// a reinstall and the first-run wizard never came back. A marker file next to
// the executable is removed exactly when the installation is.

use std::path::PathBuf;

/// Marker that the first-run wizard has been completed on this installation.
const ONBOARDING_MARKER: &str = "onboarding.completed";

/// The marker's path — the executable's own directory (the install dir in a
/// packaged build, `target/debug` under `tauri dev`).
fn onboarding_marker_path() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe
        .parent()
        .ok_or_else(|| "executable has no directory".to_string())?;
    Ok(dir.join(ONBOARDING_MARKER))
}

/// Has the first-run wizard been completed for this install?
///
/// An unreadable path answers `false` — showing the wizard once too often is
/// harmless, silently skipping it is not.
#[tauri::command]
pub fn onboarding_completed() -> bool {
    onboarding_marker_path().is_ok_and(|p| p.exists())
}

/// Record (or clear) wizard completion for this install.
///
/// A failure is returned to the caller, which falls back to its own storage:
/// a per-machine install (`Program Files`) is not writable by the user, and
/// that must not turn into a wizard on every launch.
#[tauri::command]
pub fn set_onboarding_completed(completed: bool) -> Result<(), String> {
    let path = onboarding_marker_path()?;
    if completed {
        std::fs::write(&path, b"1").map_err(|e| format!("{}: {e}", path.display()))
    } else {
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
}

#[cfg(test)]
mod tests {
    /// The marker is a *file beside the executable*: the path must come from
    /// `current_exe`, because that is exactly what makes the uninstaller clear
    /// it while `~/.acowork` survives.
    #[test]
    fn marker_lives_next_to_the_executable() {
        let marker = super::onboarding_marker_path().expect("path");
        let exe = std::env::current_exe().expect("exe");
        assert_eq!(marker.parent(), exe.parent());
        assert_eq!(marker.file_name().unwrap(), super::ONBOARDING_MARKER);
    }
}
