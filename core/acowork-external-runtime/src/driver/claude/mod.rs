//! Claude Code stream-json transport (`claude_stream_json`).

mod flags;
mod session;
mod stream_map;

pub use flags::{build_launch_args, permission_mode};
pub use session::open_claude_session;
pub use stream_map::map_claude_frame;

use crate::driver::claude::session::open_claude_session as open_session;
use crate::driver::resolve::{
    expand_hints, expand_template, is_version_below, resolve_command,
};
use crate::driver::traits::{
    AcpStdioParts, ClaudeStdioParts, InstallState, ProcessHandle, SessionRequest, SharedDriver,
    TransportDriver, VendorSession,
};
use crate::error::{ExtRuntimeError, Result};
use crate::profile::manifest::TransportKind;
use crate::profile::EngineProfile;
use async_trait::async_trait;
use std::process::Stdio;
use std::sync::Arc;
use tokio::process::Command;

/// Sentinel launch.command for stdio fake Claude (tests).
pub const FAKE_CLAUDE_COMMAND: &str = "__acowork_fake_claude__";

pub fn is_fake_claude_profile(profile: &EngineProfile) -> bool {
    profile.manifest.launch.command == FAKE_CLAUDE_COMMAND
}

pub struct ClaudeStreamJsonDriver;

impl ClaudeStreamJsonDriver {
    pub fn new() -> Self {
        Self
    }

    pub fn shared() -> SharedDriver {
        Arc::new(Self::new())
    }
}

impl Default for ClaudeStreamJsonDriver {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl TransportDriver for ClaudeStreamJsonDriver {
    fn id(&self) -> TransportKind {
        TransportKind::ClaudeStreamJson
    }

    async fn detect(&self, profile: &EngineProfile) -> Result<InstallState> {
        if is_fake_claude_profile(profile) {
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
        let bin = if is_fake_claude_profile(profile) {
            std::env::current_exe().map_err(|e| {
                ExtRuntimeError::DriverNotReady(format!("current_exe for fake claude: {e}"))
            })?
        } else {
            resolve_command(&profile.manifest.launch.command, &hints).ok_or_else(|| {
                ExtRuntimeError::DriverNotReady(format!(
                    "command `{}` not found for profile `{}`",
                    profile.manifest.launch.command, profile.manifest.id
                ))
            })?
        };

        let mode = permission_mode(profile, req);
        // Auto-allow tools for launch modes that are not interactive ask.
        let auto_allow_tools = matches!(
            mode.as_str(),
            "bypassPermissions" | "acceptEdits" | "auto"
        ) || req.full_access;

        let args: Vec<String> = if is_fake_claude_profile(profile) {
            vec!["serve-fake-claude".into()]
        } else if profile.manifest.launch.args.is_empty() {
            build_launch_args(profile, req)
        } else {
            // Allow test profiles to pass explicit argv (e.g. serve-fake-claude).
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
        // Fake Claude: clap owns argv, so resume rides an env var instead of
        // `--resume` (real CLI still gets `--resume` via build_launch_args).
        let is_fake_stdio = is_fake_claude_profile(profile)
            || args.first().map(|a| a.as_str()) == Some("serve-fake-claude");
        if is_fake_stdio {
            if let Some(rid) = req
                .resume_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                cmd.env("ACOWORK_FAKE_CLAUDE_RESUME", rid);
            } else {
                cmd.env_remove("ACOWORK_FAKE_CLAUDE_RESUME");
            }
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

        Ok(ProcessHandle::ClaudeStreamJson(Box::new(ClaudeStdioParts {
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
            auto_allow_tools,
        })))
    }

    async fn open(&self, handle: ProcessHandle) -> Result<Box<dyn VendorSession>> {
        match handle {
            ProcessHandle::ClaudeStreamJson(parts) => {
                open_session(parts.inner, parts.auto_allow_tools).await
            }
            other => Err(ExtRuntimeError::Session(format!(
                "ClaudeStreamJsonDriver cannot open handle {}",
                other.describe()
            ))),
        }
    }
}
