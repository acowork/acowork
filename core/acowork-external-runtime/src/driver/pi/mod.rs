//! Pi RPC transport (`pi_rpc`).

mod map;
mod session;

pub use map::map_pi_record;
pub use session::open_pi_session;

use crate::driver::pi::session::open_pi_session as open_session;
use crate::driver::resolve::{
    expand_hints, expand_template, is_version_below, resolve_command,
};
use crate::driver::traits::{
    AcpStdioParts, InstallState, ProcessHandle, SessionRequest, SharedDriver, TransportDriver,
    VendorSession,
};
use crate::error::{ExtRuntimeError, Result};
use crate::profile::manifest::TransportKind;
use crate::profile::EngineProfile;
use async_trait::async_trait;
use std::process::Stdio;
use std::sync::Arc;
use tokio::process::Command;

/// Sentinel launch.command for in-process / stdio fake Pi (tests).
pub const FAKE_PI_COMMAND: &str = "__acowork_fake_pi__";

pub fn is_fake_pi_profile(profile: &EngineProfile) -> bool {
    profile.manifest.launch.command == FAKE_PI_COMMAND
}

pub struct PiRpcDriver;

impl PiRpcDriver {
    pub fn new() -> Self {
        Self
    }

    pub fn shared() -> SharedDriver {
        Arc::new(Self::new())
    }
}

impl Default for PiRpcDriver {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl TransportDriver for PiRpcDriver {
    fn id(&self) -> TransportKind {
        TransportKind::PiRpc
    }

    async fn detect(&self, profile: &EngineProfile) -> Result<InstallState> {
        if is_fake_pi_profile(profile) {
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
        // Orca requires fullAccess for structured Pi chat; refuse otherwise.
        if !req.full_access {
            return Err(ExtRuntimeError::DriverNotReady(format!(
                "profile `{}` (pi_rpc) requires full_access for structured turns",
                profile.manifest.id
            )));
        }

        let hints = expand_hints(&profile.manifest.launch.install_path_hints);
        let bin = if is_fake_pi_profile(profile) {
            std::env::current_exe().map_err(|e| {
                ExtRuntimeError::DriverNotReady(format!("current_exe for fake pi: {e}"))
            })?
        } else {
            resolve_command(&profile.manifest.launch.command, &hints).ok_or_else(|| {
                ExtRuntimeError::DriverNotReady(format!(
                    "command `{}` not found for profile `{}`",
                    profile.manifest.launch.command, profile.manifest.id
                ))
            })?
        };

        let args: Vec<String> = if is_fake_pi_profile(profile) {
            vec!["serve-fake-pi".into()]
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

        Ok(ProcessHandle::PiRpc(Box::new(AcpStdioParts {
            profile_id: profile.manifest.id.clone(),
            child,
            stdin,
            stdout,
            cwd: req.workspace.clone(),
            resume_session_id: req.resume_session_id.clone(),
            host_session_id: req.host_session_id.clone(),
            mcp_servers: req.mcp_servers.clone(),
        })))
    }

    async fn open(&self, handle: ProcessHandle) -> Result<Box<dyn VendorSession>> {
        match handle {
            ProcessHandle::PiRpc(parts) => open_session(*parts).await,
            other => Err(ExtRuntimeError::Session(format!(
                "PiRpcDriver cannot open handle {}",
                other.describe()
            ))),
        }
    }
}
