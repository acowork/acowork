//! Shared CLI path / template expansion for drivers.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub fn dirs_home() -> String {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".into())
}

pub fn expand_template(s: &str) -> String {
    let mut out = s.replace("{home}", &dirs_home());
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        out = out.replace("{localappdata}", &local);
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        out = out.replace("{appdata}", &appdata);
    }
    out
}

pub fn expand_hints(hints: &[String]) -> Vec<String> {
    hints.iter().map(|h| expand_template(h)).collect()
}

pub fn resolve_command(command: &str, hints: &[String]) -> Option<PathBuf> {
    let p = Path::new(command);
    if p.is_absolute() && p.exists() {
        return Some(p.to_path_buf());
    }

    let mut dirs: Vec<PathBuf> = hints.iter().map(PathBuf::from).collect();
    if let Ok(extra) = std::env::var("DSH_CLI_DIR") {
        dirs.push(PathBuf::from(extra));
    }
    #[cfg(windows)]
    {
        dirs.extend(windows_dsh_desktop_cli_dirs().iter().cloned());
    }

    for dir in &dirs {
        if let Some(found) = command_in_dir(command, dir) {
            return Some(found);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if let Some(found) = command_in_dir(command, &dir) {
                return Some(found);
            }
        }
    }
    None
}

fn command_in_dir(command: &str, dir: &Path) -> Option<PathBuf> {
    let candidate = dir.join(command);
    if candidate.exists() {
        return Some(candidate);
    }
    #[cfg(windows)]
    {
        for ext in [".exe", ".cmd", ".bat"] {
            let with_ext = dir.join(format!("{command}{ext}"));
            if with_ext.exists() {
                return Some(with_ext);
            }
        }
    }
    None
}

/// DeepSeek Harness Desktop ships `resources/runtime/cli/bin/dsh.cmd`.
/// It can add that dir to PATH, but many installs leave PATH unchanged.
#[cfg(windows)]
fn windows_dsh_desktop_cli_dirs() -> &'static [PathBuf] {
    static DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    DIRS.get_or_init(|| {
        let mut out = Vec::new();
        let script = r#"
$ErrorActionPreference = 'SilentlyContinue'
$paths = @(
  'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*',
  'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*',
  'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*'
)
Get-ItemProperty $paths |
  Where-Object { $_.DisplayName -eq 'DeepSeek Harness' -and $_.InstallLocation } |
  ForEach-Object { $_.InstallLocation.TrimEnd('\') + '\resources\runtime\cli\bin' } |
  Select-Object -Unique
"#;
        let Ok(output) = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .output()
        else {
            return out;
        };
        if !output.status.success() {
            return out;
        }
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let p = PathBuf::from(line);
            if p.is_dir() {
                out.push(p);
            }
        }
        out
    })
}

/// Parse a leading `x.y` or `x.y.z` from version command output.
pub fn parse_semver_prefix(text: &str) -> Option<(u64, u64, u64)> {
    let mut digits = String::new();
    let mut started = false;
    for ch in text.chars() {
        if ch.is_ascii_digit() || (started && ch == '.') {
            digits.push(ch);
            started = true;
        } else if started {
            break;
        }
    }
    let mut parts = digits.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().unwrap_or(0);
    let patch = parts.next().unwrap_or("0").parse().unwrap_or(0);
    Some((major, minor, patch))
}

pub fn is_version_below(installed: &str, minimum: &str) -> bool {
    match (parse_semver_prefix(installed), parse_semver_prefix(minimum)) {
        (Some(a), Some(b)) => a < b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_version_from_noisy_stdout() {
        assert_eq!(
            parse_semver_prefix("hermes-agent 0.23.1 (build foo)"),
            Some((0, 23, 1))
        );
        assert_eq!(parse_semver_prefix("v1.2"), Some((1, 2, 0)));
        assert_eq!(parse_semver_prefix("0.3.0-rc.2"), Some((0, 3, 0)));
    }

    #[test]
    fn compare_versions() {
        assert!(is_version_below("0.22.0", "0.23.0"));
        assert!(!is_version_below("0.23.0", "0.23.0"));
        assert!(!is_version_below("1.0.0", "0.23.0"));
    }

    #[test]
    fn command_in_dir_finds_cmd_on_windows() {
        let tmp = tempfile::tempdir().unwrap();
        let cmd = tmp.path().join("dsh.cmd");
        std::fs::write(&cmd, "@echo off\r\n").unwrap();
        let found = command_in_dir("dsh", tmp.path()).expect("dsh.cmd");
        assert_eq!(found, cmd);
    }
}
