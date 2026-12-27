//! Codex app-server transport (`codex_app_server`).

mod map;
mod permissions;
mod session;

pub use map::map_codex_notification;
pub use session::open_codex_session;

use crate::driver::codex::permissions::permission_params;
use crate::driver::codex::session::open_codex_session as open_session;
use crate::driver::resolve::{
    expand_hints, expand_template, is_version_below, resolve_command,
};
use crate::driver::traits::{
    AcpStdioParts, CodexStdioParts, InstallState, ProcessHandle, SessionRequest, SharedDriver,
    TransportDriver, VendorSession,
};
use crate::error::{ExtRuntimeError, Result};
use crate::profile::manifest::TransportKind;
use crate::profile::EngineProfile;
use async_trait::async_trait;
use std::process::Stdio;
use std::sync::Arc;
use tokio::process::Command;

/// Sentinel launch.command for in-process / stdio fake Codex (tests).
pub const FAKE_CODEX_COMMAND: &str = "__acowork_fake_codex__";

pub fn is_fake_codex_profile(profile: &EngineProfile) -> bool {
    profile.manifest.launch.command == FAKE_CODEX_COMMAND
}

pub struct CodexAppServerDriver;

impl CodexAppServerDriver {
    pub fn new() -> Self {
        Self
    }

    pub fn shared() -> SharedDriver {
        Arc::new(Self::new())
    }
}

impl Default for CodexAppServerDriver {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl TransportDriver for CodexAppServerDriver {
    fn id(&self) -> TransportKind {
        TransportKind::CodexAppServer
    }

    async fn detect(&self, profile: &EngineProfile) -> Result<InstallState> {
        if is_fake_codex_profile(profile) {
            return Ok(InstallState::Found);
        }
        let hints = expand_hints(&profile.manifest.launch.install_path_hints);
        let Some(bin) = resolve_command(&profile.manifest.launch.command, &hints) else {
            return Ok(InstallState::Missing);
        };

        let version_args = &profile.manifest.launch.version_args;
        let minimum = profile.manifest.launch.minimum_version.as_deref();
        if let (true, Some(min)) = (!version_args.is_empty(), minimum) {
            let output = Command::new(&bin)
                .args(version_args.iter().map(|a| expand_template(a)))
                .output()
                .await
                .map_err(|e| {
                    ExtRuntimeError::DriverNotReady(format!(
                        "version probe `{}` for profile `{}`: {e}",
                        bin.display(),
                        profile.manifest.id
                    ))
                })?;
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            if is_version_below(&text, min) {
                let installed = text.lines().next().unwrap_or(&text).trim().to_string();
                return Ok(InstallState::BelowMinimum {
                    installed,
                    minimum: min.to_string(),
                });
            }
        }
        Ok(InstallState::Found)
    }

    async fn acquire(
        &self,
        profile: &EngineProfile,
        req: &SessionRequest,
    ) -> Result<ProcessHandle> {
        let hints = expand_hints(&profile.manifest.launch.install_path_hints);
        let bin = if is_fake_codex_profile(profile) {
            // Spawn this binary's `serve-fake-codex` via current_exe when tests
            // set launch.command to the sentinel — resolve to env override.
            std::env::current_exe().map_err(|e| {
                ExtRuntimeError::DriverNotReady(format!("current_exe for fake codex: {e}"))
            })?
        } else {
            resolve_command(&profile.manifest.launch.command, &hints).ok_or_else(|| {
                ExtRuntimeError::DriverNotReady(format!(
                    "command `{}` not found for profile `{}`",
                    profile.manifest.launch.command, profile.manifest.id
                ))
            })?
        };

        let args: Vec<String> = if is_fake_codex_profile(profile) {
            vec!["serve-fake-codex".into()]
        } else {
            profile
                .manifest
                .launch
                .args
                .iter()
                .map(|a| expand_template(a))
                .collect()
        };

        if !req.workspace.exists() {
            std::fs::create_dir_all(&req.workspace).map_err(|e| {
                ExtRuntimeError::Session(format!(
                    "create workspace `{}`: {e}",
                    req.workspace.display()
                ))
            })?;
        }

        let mut cmd = Command::new(&bin);
        cmd.args(&args)
            .current_dir(&req.workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true);

        for (k, v) in &profile.manifest.env.vars {
            cmd.env(k, expand_template(v));
        }
        for key in &profile.manifest.env.scrub_keys {
            cmd.env_remove(key);
        }
        if let Some(home_env) = &profile.manifest.account.home_env
            && let Some(default_home) = &profile.manifest.account.default_home
        {
            cmd.env(home_env, expand_template(default_home));
        }

        let mut child = cmd.spawn().map_err(|e| {
            ExtRuntimeError::Session(format!(
                "spawn `{}` for profile `{}`: {e}",
                bin.display(),
                profile.manifest.id
            ))
        })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| ExtRuntimeError::Session("child stdin missing after spawn".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ExtRuntimeError::Session("child stdout missing after spawn".into()))?;

        // Stash permission overlay on the handle via thread-local? Pass through
        // open() by storing on Parts — extend with optional meta. For now we
        // recompute from a side channel: encode in ProcessHandle by wrapping.
        Ok(ProcessHandle::CodexAppServer(Box::new(CodexStdioParts {
            inner: AcpStdioParts {
                profile_id: profile.manifest.id.clone(),
                child,
                stdin,
                stdout,
                cwd: req.workspace.clone(),
                resume_session_id: req.resume_session_id.clone(),
                host_session_id: req.host_session_id.clone(),
                mcp_servers: req.mcp_servers.clone(),
            },
            permission: permission_params(req),
        })))
    }

    async fn open(&self, handle: ProcessHandle) -> Result<Box<dyn VendorSession>> {
        match handle {
            ProcessHandle::CodexAppServer(parts) => {
                open_session(parts.inner, parts.permission).await
            }
            other => Err(ExtRuntimeError::Session(format!(
                "CodexAppServerDriver cannot open handle {}",
                other.describe()
            ))),
        }
    }
}

