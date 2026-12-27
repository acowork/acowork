//! Vendor CLI install root + PATH repair (design 40 install UX).
//!
//! Default root: `D:\acowork-vendor-cli` when `D:\` exists, else
//! `{home}/acowork-vendor-cli`. Override with `ACOWORK_VENDOR_CLI_DIR`.
//! npm-global packages install with `--prefix` into that root so bins land
//! under `{root}` / `{root}/bin`. PATH repair only mutates the *User* PATH.

use crate::driver::resolve::{
    add_dir_to_user_path, expand_hints, parent_on_path, resolve_command, vendor_cli_root,
};
use crate::driver::traits::InstallState;
use crate::driver::DriverRegistry;
use crate::error::{ExtRuntimeError, Result};
use crate::profile::EngineProfile;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

#[derive(Debug, Clone, Serialize)]
pub struct InstallReport {
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    pub path_on_user_path: bool,
    pub can_repair_path: bool,
    pub can_install: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_root: Option<String>,
}

/// How the Host should help the user finish vendor login (design 40 G4).
///
/// Credentials still land in the vendor home on the **Runtime host** (the
/// Node that runs this process). Desktop decides local launch vs remote
/// copy-paste guide by comparing Agent `node_id` to the local node.
#[derive(Debug, Clone, Serialize)]
pub struct LoginGuide {
    /// `cli` | `env_key` | `manual`
    pub mode: String,
    /// True when this Runtime can spawn an interactive vendor login CLI.
    pub can_launch: bool,
    /// Display / copy text, e.g. `claude auth login`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_var: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LoginLaunchReport {
    pub launched: bool,
    pub guide: LoginGuide,
}

#[derive(Debug, Clone, Copy)]
enum Recipe {
    Npm { package: &'static str },
    GrokOfficial,
    CursorAgent,
}

fn recipe_for(profile_id: &str) -> Option<Recipe> {
    match profile_id {
        "claude" => Some(Recipe::Npm {
            package: "@anthropic-ai/claude-code",
        }),
        "codex" => Some(Recipe::Npm {
            package: "@openai/codex",
        }),
        "gemini" => Some(Recipe::Npm {
            package: "@google/gemini-cli",
        }),
        "opencode" => Some(Recipe::Npm {
            package: "opencode-ai",
        }),
        // OpenCode 2.x ships a separate bin (`opencode2`), not the 1.x `opencode` shim.
        "opencode2" => Some(Recipe::Npm {
            package: "@opencode-ai/cli",
        }),
        "grok" => Some(Recipe::GrokOfficial),
        "cursor" => Some(Recipe::CursorAgent),
        // DSH ships inside DeepSeek Harness Desktop — PATH repair only.
        _ => None,
    }
}

pub fn can_install(profile_id: &str) -> bool {
    recipe_for(profile_id).is_some()
}

/// Vendor login argv relative to `launch.command` (empty = no CLI login).
fn login_cli_args(profile_id: &str) -> Option<&'static [&'static str]> {
    match profile_id {
        "claude" => Some(&["auth", "login"]),
        "codex" => Some(&["login"]),
        "opencode" | "opencode2" => Some(&["auth", "login"]),
        _ => None,
    }
}

fn login_env_var(profile_id: &str) -> Option<&'static str> {
    match profile_id {
        "gemini" => Some("GEMINI_API_KEY"),
        _ => None,
    }
}

/// Env-key profiles: `Some(var)` when login is an API key rather than a CLI session.
pub fn login_env_required(profile_id: &str) -> Option<&'static str> {
    login_env_var(profile_id)
}

/// Build a login guide for Desktop (local launch vs remote copy/paste).
pub fn login_guide(profile: &EngineProfile) -> LoginGuide {
    let id = profile.manifest.id.as_str();
    let hints = expand_hints(&profile.manifest.launch.install_path_hints);
    let resolved = resolve_command(&profile.manifest.launch.command, &hints);

    if let Some(env_var) = login_env_var(id) {
        return LoginGuide {
            mode: "env_key".into(),
            can_launch: false,
            command: None,
            env_var: Some(env_var.into()),
            detail: Some(format!(
                "Set {env_var} on the Node that hosts this agent, then reopen the session"
            )),
        };
    }

    if let Some(args) = login_cli_args(id) {
        let cmd_name = &profile.manifest.launch.command;
        let display = if args.is_empty() {
            cmd_name.clone()
        } else {
            format!("{cmd_name} {}", args.join(" "))
        };
        let can_launch = resolved.is_some();
        return LoginGuide {
            mode: "cli".into(),
            can_launch,
            command: Some(display),
            env_var: None,
            detail: if can_launch {
                None
            } else {
                Some("CLI not found on this Node — install first".into())
            },
        };
    }

    LoginGuide {
        mode: "manual".into(),
        can_launch: false,
        command: None,
        env_var: None,
        detail: Some(
            "Sign in with this engine’s own app or CLI on the Node that hosts this agent"
                .into(),
        ),
    }
}

/// Spawn the vendor login CLI in a new console (Windows) / detached process.
/// Does not wait — OAuth may take minutes. Caller refreshes `login_detect`.
///
/// `launch` must be true to spawn an interactive console. Clients that only
/// need the copy/guide payload (remote Desktop, Manage API) omit it so a
/// headless/remote Node never pops a login UI.
pub async fn launch_login(
    profile: &EngineProfile,
    drivers: &DriverRegistry,
    launch: bool,
) -> Result<LoginLaunchReport> {
    let _ = drivers;
    let guide = login_guide(profile);
    if !launch || guide.mode != "cli" {
        return Ok(LoginLaunchReport {
            launched: false,
            guide,
        });
    }
    if !guide.can_launch {
        return Err(ExtRuntimeError::DriverNotReady(
            guide
                .detail
                .clone()
                .unwrap_or_else(|| "vendor login CLI not available".into()),
        ));
    }
    let args = login_cli_args(&profile.manifest.id).unwrap_or(&[]);
    let hints = expand_hints(&profile.manifest.launch.install_path_hints);
    let bin = resolve_command(&profile.manifest.launch.command, &hints).ok_or_else(|| {
        ExtRuntimeError::DriverNotReady(format!(
            "profile `{}`: CLI not found",
            profile.manifest.id
        ))
    })?;

    spawn_interactive_login(&bin, args)?;
    Ok(LoginLaunchReport {
        launched: true,
        guide: LoginGuide {
            detail: Some(
                "Login window opened on this Node — finish in the browser, then return here"
                    .into(),
            ),
            ..guide
        },
    })
}

fn spawn_interactive_login(bin: &Path, args: &[&str]) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NEW_CONSOLE: user sees the vendor CLI + browser OAuth on this host.
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        std::process::Command::new(bin)
            .args(args)
            .stdin(Stdio::null())
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
            .map_err(|e| {
                ExtRuntimeError::DriverNotReady(format!(
                    "spawn login `{}`: {e}",
                    bin.display()
                ))
            })?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        // Detached: many vendor logins open a browser without needing a TTY.
        std::process::Command::new(bin)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                ExtRuntimeError::DriverNotReady(format!(
                    "spawn login `{}`: {e}",
                    bin.display()
                ))
            })?;
        Ok(())
    }
}

fn state_label(state: &InstallState) -> String {
    match state {
        InstallState::Found => "found".into(),
        InstallState::Missing => "missing".into(),
        InstallState::BelowMinimum { .. } => "below_minimum".into(),
    }
}

fn state_detail(state: &InstallState) -> Option<String> {
    match state {
        InstallState::BelowMinimum { installed, minimum } => {
            Some(format!("installed {installed}, need >= {minimum}"))
        }
        _ => None,
    }
}

/// Probe install + PATH status for a Profile (does not mutate the machine).
pub async fn probe(
    profile: &EngineProfile,
    drivers: &DriverRegistry,
) -> Result<InstallReport> {
    let driver = drivers.get(profile.manifest.transport)?;
    let install = driver.detect(profile).await.unwrap_or(InstallState::Missing);
    let hints = expand_hints(&profile.manifest.launch.install_path_hints);
    let resolved = resolve_command(&profile.manifest.launch.command, &hints);
    let path_on_user_path = resolved
        .as_ref()
        .and_then(|p| p.parent().map(parent_on_path))
        .unwrap_or(false);
    let can_repair_path = resolved
        .as_ref()
        .and_then(|p| p.parent())
        .map(|dir| dir.is_dir() && !parent_on_path(dir))
        .unwrap_or(false);
    Ok(InstallReport {
        state: state_label(&install),
        resolved_path: resolved.map(|p| p.display().to_string()),
        path_on_user_path,
        can_repair_path,
        can_install: can_install(&profile.manifest.id),
        detail: state_detail(&install),
        install_root: Some(vendor_cli_root().display().to_string()),
    })
}

/// Add the resolved CLI's parent directory to the User PATH.
pub async fn repair_path(
    profile: &EngineProfile,
    drivers: &DriverRegistry,
) -> Result<InstallReport> {
    let mut report = probe(profile, drivers).await?;
    let Some(ref path) = report.resolved_path else {
        return Err(ExtRuntimeError::DriverNotReady(format!(
            "profile `{}`: CLI not found — install first",
            profile.manifest.id
        )));
    };
    let bin = PathBuf::from(path);
    let Some(dir) = bin.parent() else {
        return Err(ExtRuntimeError::DriverNotReady(
            "resolved CLI has no parent directory".into(),
        ));
    };
    add_dir_to_user_path(dir).map_err(ExtRuntimeError::DriverNotReady)?;
    report.path_on_user_path = true;
    report.can_repair_path = false;
    report.detail = Some(format!("added {} to User PATH", dir.display()));
    Ok(report)
}

/// Install (or reinstall) the Profile CLI into [`vendor_cli_root`], then probe.
pub async fn ensure(
    profile: &EngineProfile,
    drivers: &DriverRegistry,
) -> Result<InstallReport> {
    let recipe = recipe_for(&profile.manifest.id).ok_or_else(|| {
        ExtRuntimeError::DriverNotReady(format!(
            "profile `{}` has no scripted install recipe — install the vendor app/CLI manually",
            profile.manifest.id
        ))
    })?;
    let root = vendor_cli_root();
    std::fs::create_dir_all(&root).map_err(|e| {
        ExtRuntimeError::DriverNotReady(format!(
            "create install root {}: {e}",
            root.display()
        ))
    })?;
    match recipe {
        Recipe::Npm { package } => install_npm(package, &root).await?,
        Recipe::GrokOfficial => install_grok(&root).await?,
        Recipe::CursorAgent => install_cursor_agent(&root).await?,
    }
    // Prefer the new root on subsequent resolves in this process.
    let bin_dir = root.join("bin");
    if bin_dir.is_dir() {
        let _ = add_dir_to_user_path(&bin_dir);
    } else {
        let _ = add_dir_to_user_path(&root);
    }
    let mut report = probe(profile, drivers).await?;
    if report.state == "missing" {
        report.detail = Some(format!(
            "install finished under {} but `{}` still not resolved — check npm/output",
            root.display(),
            profile.manifest.launch.command
        ));
    } else if report.detail.is_none() {
        report.detail = Some(format!("installed under {}", root.display()));
    }
    Ok(report)
}

async fn install_npm(package: &str, root: &Path) -> Result<()> {
    let status = Command::new("npm")
        .args([
            "install",
            "-g",
            "--prefix",
            &root.display().to_string(),
            package,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .status()
        .await
        .map_err(|e| {
            ExtRuntimeError::DriverNotReady(format!(
                "npm not runnable (needed for `{package}`): {e}"
            ))
        })?;
    if !status.success() {
        return Err(ExtRuntimeError::DriverNotReady(format!(
            "npm install -g --prefix {} {package} failed (exit {status})",
            root.display()
        )));
    }
    Ok(())
}

async fn install_grok(root: &Path) -> Result<()> {
    let grok_home = root.join("grok");
    std::fs::create_dir_all(&grok_home).map_err(|e| {
        ExtRuntimeError::DriverNotReady(format!("mkdir {}: {e}", grok_home.display()))
    })?;
    #[cfg(windows)]
    {
        // Official Windows installer (unified feed). GROK_HOME relocates the tree.
        // Note: https://grok.com/install.ps1 is dead/CF; use x.ai/cli.
        let script = format!(
            "$ErrorActionPreference='Stop'; $env:GROK_HOME='{}'; irm https://x.ai/cli/unified/install.ps1 | iex",
            grok_home.display().to_string().replace('\'', "''")
        );
        let output = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|e| ExtRuntimeError::DriverNotReady(format!("grok install.ps1: {e}")))?;
        if !output.status.success() {
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let hint = if combined.contains("Cloudflare")
                || combined.contains("Just a moment")
                || combined.contains("Enable JavaScript")
                || combined.contains("404")
            {
                "x.ai/cli/unified/install.ps1 blocked or unreachable — open https://x.ai/cli/unified/install.ps1 in a browser (set GROK_HOME first), then Add to PATH"
            } else {
                "grok install.ps1 failed"
            };
            return Err(ExtRuntimeError::DriverNotReady(format!(
                "{hint} (exit {})",
                output.status
            )));
        }
        // Link bin into vendor root/bin when present.
        let src_bin = grok_home.join("bin");
        if src_bin.is_dir() {
            let dest = root.join("bin");
            let _ = std::fs::create_dir_all(&dest);
            for entry in std::fs::read_dir(&src_bin).into_iter().flatten().flatten() {
                let name = entry.file_name();
                let _ = std::fs::copy(entry.path(), dest.join(&name));
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let status = Command::new("bash")
            .args([
                "-lc",
                &format!(
                    "export GROK_HOME='{}'; curl -fsSL https://x.ai/cli/unified/install.sh | bash",
                    grok_home.display()
                ),
            ])
            .stdin(Stdio::null())
            .status()
            .await
            .map_err(|e| ExtRuntimeError::DriverNotReady(format!("grok install.sh: {e}")))?;
        if !status.success() {
            return Err(ExtRuntimeError::DriverNotReady(format!(
                "grok install.sh failed (exit {status})"
            )));
        }
        Ok(())
    }
}

async fn install_cursor_agent(root: &Path) -> Result<()> {
    // `cursor.com/install?win=1` is a Unix bash script. Windows lab builds are
    // zip packages under downloads.cursor.com (not the bash installer).
    #[cfg(windows)]
    {
        // Pin a known-good lab build; bump when validating a newer agent CLI.
        const CURSOR_AGENT_LAB: &str = "2026.12.23-045d656";
        let url = format!(
            "https://downloads.cursor.com/lab/{CURSOR_AGENT_LAB}/windows/x64/agent-cli-package.zip"
        );
        let dest = root.join("cursor-agent");
        let zip = std::env::temp_dir().join(format!("cursor-agent-{CURSOR_AGENT_LAB}.zip"));
        let status = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!(
                    r#"
$ErrorActionPreference='Stop'
$dest='{}'
$zip='{}'
$url='{}'
New-Item -ItemType Directory -Force -Path $dest | Out-Null
Invoke-WebRequest -Uri $url -OutFile $zip -UseBasicParsing
if (Test-Path $dest) {{ Remove-Item $dest -Recurse -Force }}
New-Item -ItemType Directory -Force -Path $dest | Out-Null
Expand-Archive -Path $zip -DestinationPath $dest -Force
Remove-Item $zip -Force -ErrorAction SilentlyContinue
"#,
                    dest.display().to_string().replace('\'', "''"),
                    zip.display().to_string().replace('\'', "''"),
                    url.replace('\'', "''"),
                ),
            ])
            .stdin(Stdio::null())
            .status()
            .await
            .map_err(|e| {
                ExtRuntimeError::DriverNotReady(format!("cursor-agent zip install: {e}"))
            })?;
        if !status.success() {
            return Err(ExtRuntimeError::DriverNotReady(format!(
                "cursor-agent zip install failed (exit {status})"
            )));
        }
        let pkg = dest.join("dist-package");
        if pkg.is_dir() {
            let _ = add_dir_to_user_path(&pkg);
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let status = Command::new("bash")
            .args(["-lc", "curl -fsSL https://cursor.com/install | bash"])
            .stdin(Stdio::null())
            .status()
            .await
            .map_err(|e| {
                ExtRuntimeError::DriverNotReady(format!("cursor-agent install: {e}"))
            })?;
        if !status.success() {
            return Err(ExtRuntimeError::DriverNotReady(format!(
                "cursor-agent installer failed (exit {status})"
            )));
        }
        let _ = root;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipes_cover_scriptable_p1() {
        assert!(can_install("claude"));
        assert!(can_install("codex"));
        assert!(can_install("gemini"));
        assert!(can_install("opencode"));
        assert!(can_install("grok"));
        assert!(can_install("cursor"));
        assert!(!can_install("dsh"));
        assert!(!can_install("hermes"));
    }

    #[test]
    fn login_modes_match_vendor_auth_shape() {
        assert_eq!(login_cli_args("claude"), Some(&["auth", "login"][..]));
        assert_eq!(login_cli_args("codex"), Some(&["login"][..]));
        assert_eq!(login_env_var("gemini"), Some("GEMINI_API_KEY"));
        assert!(login_cli_args("dsh").is_none());
        assert!(login_env_var("claude").is_none());
    }
}
