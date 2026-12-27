//! Shared CLI path / template expansion for drivers.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub fn dirs_home() -> String {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".into())
}

/// Host-owned vendor CLI install root (one-click ensure target).
///
/// Precedence: `ACOWORK_VENDOR_CLI_DIR` → `D:\acowork-vendor-cli` when `D:\`
/// exists → `{home}/acowork-vendor-cli`.
pub fn vendor_cli_root() -> PathBuf {
    if let Ok(p) = std::env::var("ACOWORK_VENDOR_CLI_DIR") {
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    #[cfg(windows)]
    {
        if Path::new(r"D:\").exists() {
            return PathBuf::from(r"D:\acowork-vendor-cli");
        }
    }
    PathBuf::from(dirs_home()).join("acowork-vendor-cli")
}

fn vendor_cli_search_dirs() -> Vec<PathBuf> {
    let root = vendor_cli_root();
    vec![
        root.join("bin"),
        root.join("grok").join("bin"),
        // Windows cursor-agent lab zip extracts here (`cursor-agent.cmd`).
        root.join("cursor-agent").join("dist-package"),
        root,
    ]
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
    dirs.extend(vendor_cli_search_dirs());
    if let Ok(extra) = std::env::var("DSH_CLI_DIR") {
        dirs.push(PathBuf::from(extra));
    }
    #[cfg(windows)]
    {
        dirs.extend(windows_dsh_desktop_cli_dirs().iter().cloned());
        // Common non-Program-Files Desktop install root (user chose D:).
        let d_harness = PathBuf::from(r"D:\DeepSeek Harness\resources\runtime\cli\bin");
        if d_harness.is_dir() {
            dirs.push(d_harness);
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let cursor_agent = PathBuf::from(local).join("cursor-agent");
            if cursor_agent.is_dir() {
                dirs.push(cursor_agent);
            }
        }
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

/// True when `dir` appears on the process PATH, or (Windows) on the persisted
/// User/Machine PATH. Stale process env after a User-PATH edit must not keep
/// reporting “PATH incomplete” forever — when the registry already has `dir`,
/// heal this process PATH so child CLIs resolve too.
pub fn parent_on_path(dir: &Path) -> bool {
    if process_path_has(dir) {
        return true;
    }
    #[cfg(windows)]
    {
        if persisted_path_has(dir) {
            let abs_s = {
                let abs = normalize_dir(dir);
                abs.to_string_lossy().to_string()
            };
            prepend_process_path(&abs_s);
            return true;
        }
    }
    false
}

fn process_path_has(dir: &Path) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let target = normalize_dir(dir);
    std::env::split_paths(&path).any(|d| normalize_dir(&d) == target)
}

/// Windows: User + Machine PATH from the registry (not this process’s snapshot).
#[cfg(windows)]
fn persisted_path_has(dir: &Path) -> bool {
    let target = normalize_dir(dir);
    let target_s = target.to_string_lossy().to_string();
    let script = format!(
        r#"
$ErrorActionPreference = 'SilentlyContinue'
$dir = '{target}'
function Test-PathEntry([string]$raw) {{
  if (-not $raw) {{ return $false }}
  foreach ($p in ($raw -split ';')) {{
    if (-not $p) {{ continue }}
    $trim = $p.TrimEnd('\')
    if ([string]::Equals($trim, $dir.TrimEnd('\'), [StringComparison]::OrdinalIgnoreCase)) {{
      return $true
    }}
    try {{
      $canon = (Resolve-Path -LiteralPath $p -ErrorAction Stop).Path.TrimEnd('\')
      if ([string]::Equals($canon, $dir.TrimEnd('\'), [StringComparison]::OrdinalIgnoreCase)) {{
        return $true
      }}
    }} catch {{}}
  }}
  return $false
}}
$user = [Environment]::GetEnvironmentVariable('Path', 'User')
$machine = [Environment]::GetEnvironmentVariable('Path', 'Machine')
if ((Test-PathEntry $user) -or (Test-PathEntry $machine)) {{ '1' }} else {{ '0' }}
"#,
        target = target_s.replace('\'', "''")
    );
    let Ok(output) = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    String::from_utf8_lossy(&output.stdout).trim() == "1"
}

fn normalize_dir(p: &Path) -> PathBuf {
    let canon = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    #[cfg(windows)]
    {
        // Strip `\\?\` prefix so PATH string compares match.
        let s = canon.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    canon
}

/// Append `dir` to the *User* PATH when missing, and to this process PATH.
pub fn add_dir_to_user_path(dir: &Path) -> std::result::Result<(), String> {
    if !dir.is_dir() {
        return Err(format!("not a directory: {}", dir.display()));
    }
    let abs = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    #[cfg(windows)]
    {
        let abs_s = {
            let s = abs.to_string_lossy().to_string();
            s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
        };
        // Write User PATH only when the registry entry is missing (process PATH
        // may already have been healed from a prior persisted hit).
        if !persisted_path_has(&abs) {
            let script = format!(
                r#"
$ErrorActionPreference = 'Stop'
$dir = '{}'
$user = [Environment]::GetEnvironmentVariable('Path', 'User')
if (-not $user) {{ $user = '' }}
$parts = $user -split ';' | Where-Object {{ $_ -and $_.Trim() -ne '' }}
$hit = $false
foreach ($p in $parts) {{
  if ([string]::Equals($p.TrimEnd('\'), $dir.TrimEnd('\'), [StringComparison]::OrdinalIgnoreCase)) {{
    $hit = $true; break
  }}
}}
if (-not $hit) {{
  $new = if ($user.Trim() -eq '') {{ $dir }} else {{ $user.TrimEnd(';') + ';' + $dir }}
  [Environment]::SetEnvironmentVariable('Path', $new, 'User')
}}
"#,
                abs_s.replace('\'', "''")
            );
            let output = std::process::Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .output()
                .map_err(|e| format!("PATH repair powershell: {e}"))?;
            if !output.status.success() {
                return Err(format!(
                    "PATH repair failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
        }
        prepend_process_path(&abs_s);
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let abs_s = abs.display().to_string();
        if !parent_on_path(&abs) {
            // Persist for interactive shells: append once to ~/.acowork/vendor-cli-path.sh
            // and source snippet in ~/.profile when missing.
            let home = dirs_home();
            let marker_dir = PathBuf::from(&home).join(".acowork");
            let _ = std::fs::create_dir_all(&marker_dir);
            let marker = marker_dir.join("vendor-cli-path.sh");
            let export_line = format!("export PATH=\"{abs_s}:$PATH\"\n");
            let existing = std::fs::read_to_string(&marker).unwrap_or_default();
            if !existing.contains(&abs_s) {
                std::fs::write(&marker, format!("{existing}{export_line}"))
                    .map_err(|e| format!("write {}: {e}", marker.display()))?;
            }
        }
        prepend_process_path(&abs_s);
        Ok(())
    }
}

fn prepend_process_path(dir: &str) {
    let mut paths = Vec::new();
    paths.push(PathBuf::from(dir));
    if let Some(existing) = std::env::var_os("PATH") {
        for p in std::env::split_paths(&existing) {
            if normalize_dir(&p) != normalize_dir(Path::new(dir)) {
                paths.push(p);
            }
        }
    }
    if let Ok(joined) = std::env::join_paths(paths) {
        // Safety: PATH is process-local metadata for child CLI resolve; not secret.
        // SAFETY: single-threaded update of this process PATH after User PATH repair.
        unsafe { std::env::set_var("PATH", joined) };
    }
}

fn command_in_dir(command: &str, dir: &Path) -> Option<PathBuf> {
    // Windows: prefer PATHEXT-style shims. npm global installs drop an
    // extensionless `claude`/`codex` script next to `claude.cmd` — CreateProcess
    // cannot run that script (Win32 error 193).
    // Only accept *files* — a vendor install root like `…/grok/` must not count
    // as the `grok` binary.
    #[cfg(windows)]
    {
        for ext in [".exe", ".cmd", ".bat"] {
            let with_ext = dir.join(format!("{command}{ext}"));
            if with_ext.is_file() {
                return Some(with_ext);
            }
        }
        let candidate = dir.join(command);
        if candidate.is_file() {
            return Some(candidate);
        }
        None
    }
    #[cfg(not(windows))]
    {
        let candidate = dir.join(command);
        if candidate.is_file() {
            Some(candidate)
        } else {
            None
        }
    }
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

    #[test]
    #[cfg(windows)]
    fn command_in_dir_prefers_cmd_over_extensionless_npm_shim() {
        let tmp = tempfile::tempdir().unwrap();
        let shim = tmp.path().join("claude");
        let cmd = tmp.path().join("claude.cmd");
        std::fs::write(&shim, "#!/usr/bin/env node\n").unwrap();
        std::fs::write(&cmd, "@echo off\r\n").unwrap();
        let found = command_in_dir("claude", tmp.path()).expect("claude.cmd");
        assert_eq!(found, cmd);
    }

    #[test]
    fn command_in_dir_ignores_directory_named_like_command() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("grok")).unwrap();
        assert!(command_in_dir("grok", tmp.path()).is_none());
    }

    #[test]
    fn vendor_cli_root_respects_env() {
        let tmp = tempfile::tempdir().unwrap();
        // SAFETY: test-scoped env override for vendor_cli_root().
        unsafe {
            std::env::set_var("ACOWORK_VENDOR_CLI_DIR", tmp.path());
        }
        assert_eq!(vendor_cli_root(), tmp.path());
        unsafe {
            std::env::remove_var("ACOWORK_VENDOR_CLI_DIR");
        }
    }
}
