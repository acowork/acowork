//! Local host platform identity for frontend compatibility checks.

use acowork_core::app::current_platform_token;

/// Return the same platform token used by Gateway app-package validation.
#[tauri::command]
pub fn get_current_platform_token() -> String {
    current_platform_token()
}
