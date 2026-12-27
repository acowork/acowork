//! Vendor login probe (Profile `account.login_detect`).

use crate::driver::resolve::{expand_hints, expand_template, resolve_command};
use crate::error::{ExtRuntimeError, Result};
use crate::profile::manifest::AccountMode;
use crate::profile::EngineProfile;
use std::path::PathBuf;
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
///
/// Special first argv `@exists` checks that a templated path exists
/// (portable credential-file probe without a vendor CLI subcommand).
pub async fn check_vendor_login(profile: &EngineProfile) -> Result<LoginState> {
    if profile.manifest.account.mode != AccountMode::VendorLogin {
        return Ok(LoginState::NotRequired);
    }
    let argv = &profile.manifest.account.login_detect;
    if argv.is_empty() {
        // No explicit probe: fall back to model.config_files existence checks
        // (e.g. grok auth.json). Empty detect must not sticky-NeedsLogin forever.
        return Ok(probe_config_files(profile));
    }
    if argv[0] == "@exists" {
        let Some(raw) = argv.get(1) else {
            return Ok(LoginState::NeedsLogin);
        };
        let path = PathBuf::from(expand_template(raw));
        return Ok(if path.is_file() {
            LoginState::LoggedIn
        } else {
            LoginState::NeedsLogin
        });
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

/// When `login_detect` is empty: any listed config file → LoggedIn; listed but
/// all missing → NeedsLogin; no config_files → DetectUnavailable (no sticky card).
/// Also probes `{home_env}/auth.json` etc. when the vendor home was relocated
/// (e.g. `GROK_HOME=D:\acowork-vendor-cli\grok`).
fn probe_config_files(profile: &EngineProfile) -> LoginState {
    let files = &profile.manifest.model.config_files;
    let mut any_probe = !files.is_empty();
    for raw in files {
        let path = PathBuf::from(expand_template(raw));
        if path.is_file() {
            return LoginState::LoggedIn;
        }
    }
    if let Some(ref key) = profile.manifest.account.home_env {
        if let Ok(dir) = std::env::var(key) {
            any_probe = true;
            let home = PathBuf::from(dir);
            for name in ["auth.json", ".credentials.yaml", ".credentials.json"] {
                if home.join(name).is_file() {
                    return LoginState::LoggedIn;
                }
            }
        }
    }
    if any_probe {
        LoginState::NeedsLogin
    } else {
        LoginState::DetectUnavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::manifest::EngineManifest;
    use crate::profile::projection_cfg::ProjectionConfig;
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn profile_with_detect(argv: Vec<String>) -> EngineProfile {
        let toml = r#"
schema_version = 1
id = "t"
display_name = "T"
transport = "acp"
[launch]
command = "t"
[account]
mode = "vendor_login"
"#;
        let mut manifest: EngineManifest = toml::from_str(toml).expect("manifest");
        manifest.account.login_detect = argv;
        EngineProfile {
            root: PathBuf::from("."),
            manifest,
            projection: ProjectionConfig::default(),
        }
    }

    #[tokio::test]
    async fn exists_probe_logged_in_when_file_present() {
        let mut f = NamedTempFile::new().unwrap();
        writeln!(f, "ok").unwrap();
        let path = f.path().to_string_lossy().to_string();
        let p = profile_with_detect(vec!["@exists".into(), path]);
        assert_eq!(
            check_vendor_login(&p).await.unwrap(),
            LoginState::LoggedIn
        );
    }

    #[tokio::test]
    async fn exists_probe_needs_login_when_missing() {
        let p = profile_with_detect(vec![
            "@exists".into(),
            "/no/such/acowork-login-probe-file".into(),
        ]);
        assert_eq!(
            check_vendor_login(&p).await.unwrap(),
            LoginState::NeedsLogin
        );
    }

    #[tokio::test]
    async fn empty_detect_falls_back_to_config_files() {
        let mut f = NamedTempFile::new().unwrap();
        writeln!(f, "ok").unwrap();
        let path = f.path().to_string_lossy().to_string();
        let mut p = profile_with_detect(vec![]);
        p.manifest.model.config_files = vec![path];
        assert_eq!(
            check_vendor_login(&p).await.unwrap(),
            LoginState::LoggedIn
        );
    }

    #[tokio::test]
    async fn empty_detect_without_config_is_unavailable() {
        let p = profile_with_detect(vec![]);
        assert_eq!(
            check_vendor_login(&p).await.unwrap(),
            LoginState::DetectUnavailable
        );
    }
}
