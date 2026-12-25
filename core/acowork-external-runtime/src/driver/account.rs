//! Vendor login probe (Profile `account.login_detect`).

use crate::driver::resolve::{expand_hints, expand_template, resolve_command};
use crate::error::{ExtRuntimeError, Result};
use crate::profile::manifest::AccountMode;
use crate::profile::EngineProfile;
use tokio::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginState {
    /// No vendor login required.
    NotRequired,
    /// `login_detect` succeeded (exit 0).
    LoggedIn,
    /// `login_detect` failed or missing argv.
    NeedsLogin,
    /// Detect argv present but command binary missing.
    DetectUnavailable,
}

/// Run Profile `account.login_detect` when `mode = vendor_login`.
pub async fn check_vendor_login(profile: &EngineProfile) -> Result<LoginState> {
    if profile.manifest.account.mode != AccountMode::VendorLogin {
        return Ok(LoginState::NotRequired);
    }
    let argv = &profile.manifest.account.login_detect;
    if argv.is_empty() {
        // Declared vendor_login but no probe — treat as needs login so UI can show the card.
        return Ok(LoginState::NeedsLogin);
    }
    let hints = expand_hints(&profile.manifest.launch.install_path_hints);
    let bin = match resolve_command(&argv[0], &hints) {
        Some(p) => p,
        None => return Ok(LoginState::DetectUnavailable),
    };
    let args: Vec<String> = argv[1..].iter().map(|a| expand_template(a)).collect();
    let status = Command::new(&bin)
        .args(&args)
        .status()
        .await
        .map_err(|e| {
            ExtRuntimeError::DriverNotReady(format!(
                "login_detect `{}` for profile `{}`: {e}",
                bin.display(),
                profile.manifest.id
            ))
        })?;
    if status.success() {
        Ok(LoginState::LoggedIn)
    } else {
        Ok(LoginState::NeedsLogin)
    }
}
