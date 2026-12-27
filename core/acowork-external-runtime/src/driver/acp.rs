//! ACP transport driver (stdio JSON-RPC NDJSON).

use crate::driver::acp_stdio::open_acp_stdio;
use crate::driver::fake_acp::{is_fake_acp_profile, FakeAcpDriver};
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

pub struct AcpDriver {
    fake: FakeAcpDriver,
}

impl AcpDriver {
    pub fn new() -> Self {
        Self {
            fake: FakeAcpDriver,
        }
    }

    pub fn shared() -> SharedDriver {
        Arc::new(Self::new())
    }
}

impl Default for AcpDriver {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl TransportDriver for AcpDriver {
    fn id(&self) -> TransportKind {
        TransportKind::Acp
    }

    async fn detect(&self, profile: &EngineProfile) -> Result<InstallState> {
        if is_fake_acp_profile(profile) {
            return self.fake.detect(profile).await;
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
        if is_fake_acp_profile(profile) {
            return self.fake.acquire(profile, req).await;
        }

        let hints = expand_hints(&profile.manifest.launch.install_path_hints);
        let bin = resolve_command(&profile.manifest.launch.command, &hints).ok_or_else(|| {
            ExtRuntimeError::DriverNotReady(format!(
                "command `{}` not found for profile `{}`",
                profile.manifest.launch.command, profile.manifest.id
            ))
        })?;

        let args = expand_args(&profile.manifest.launch.args, req);
        // Windows ERROR_DIRECTORY (267) if cwd does not exist.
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
        // Host workspace RO/RW → DSH sandbox (ACP has no session/set_mode yet).
        // Scrub first so a parent shell cannot leak a stale mode, then set
        // explicitly from the Host access the user toggled in the UI.
        cmd.env(
            "DSH_PERMISSION_MODE",
            dsh_permission_mode(req.full_access, &req.workspace_access),
        );
        // Windows: ambient TMP/TEMP may point at a SYSTEM-owned root (e.g.
        // `E:\tmp`) that workspace-write cannot ACL-repair. Pin the child to
        // a user-owned temp outside the workspace so sandbox prep succeeds.
        if let Some(temp) = safe_user_temp_dir() {
            cmd.env("TMP", &temp);
            cmd.env("TEMP", &temp);
            cmd.env("TMPDIR", &temp);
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

        let stdin = child.stdin.take().ok_or_else(|| {
            ExtRuntimeError::Session("child stdin missing after spawn".into())
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            ExtRuntimeError::Session("child stdout missing after spawn".into())
        })?;

        Ok(ProcessHandle::AcpStdio(Box::new(AcpStdioParts {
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
            ProcessHandle::Fake {
                resume_session_id,
                mcp_server_count,
            } => {
                self.fake
                    .open(ProcessHandle::Fake {
                        resume_session_id,
                        mcp_server_count,
                    })
                    .await
            }
            ProcessHandle::AcpStdio(parts) => open_acp_stdio(*parts).await,
            other => Err(ExtRuntimeError::Session(format!(
                "AcpDriver cannot open handle {}",
                other.describe()
            ))),
        }
    }
}

fn expand_args(args: &[String], req: &SessionRequest) -> Vec<String> {
    args.iter()
        .map(|a| {
            a.replace("{workspace}", &req.workspace.to_string_lossy())
                .replace(
                    "{full_access}",
                    if req.full_access { "true" } else { "false" },
                )
                .replace("{model}", req.model.as_deref().unwrap_or(""))
        })
        .collect()
}

/// Map Host workspace access (+ optional full_access) onto DSH's three modes.
///
/// Host RW means "write inside this workspace", which is DSH `workspace-write`.
/// Host "完全权限" / YOLO is `danger-full-access` and is *not* implied by RW —
/// ACP cannot change mode mid-session, so Full Access must be an explicit Host
/// signal (`full_access`), not inferred from the workspace toggle.
fn dsh_permission_mode(full_access: bool, workspace_access: &str) -> &'static str {
    if full_access {
        return "danger-full-access";
    }
    match workspace_access {
        "read-only" => "read-only",
        _ => "workspace-write",
    }
}

/// User-owned temp for DSH Windows ACL sandbox (must stay outside workspaces).
fn safe_user_temp_dir() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE").map(|u| {
                std::path::PathBuf::from(u)
                    .join("AppData")
                    .join("Local")
            })
        })?;
    let dir = base.join("Temp").join("acowork-dsh");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

#[cfg(test)]
mod permission_mode_tests {
    use super::dsh_permission_mode;

    #[test]
    fn host_rw_is_workspace_write_not_full_access() {
        assert_eq!(dsh_permission_mode(false, "read-write"), "workspace-write");
        assert_eq!(dsh_permission_mode(false, "read-only"), "read-only");
        assert_eq!(dsh_permission_mode(true, "read-write"), "danger-full-access");
    }
}
