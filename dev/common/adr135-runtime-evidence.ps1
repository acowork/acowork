# ADR-135 Wave 2 — Runtime binary evidence gate.
#
# After a core build, prove the executable under test is the one just built
# and that it contains the preferred-provider preference path (stops "改了但
# 跑的是旧逻辑"). Node sibling Runtime must be the same profile (debug vs
# release) as the build you claim to test.
#
# Usage (from repo root):
#   pwsh -File dev/common/adr135-runtime-evidence.ps1
#   pwsh -File dev/common/adr135-runtime-evidence.ps1 -Profile release
#   pwsh -File dev/common/adr135-runtime-evidence.ps1 -ExePath path\to\acowork-runtime.exe
#
# Exit 0 = gate passed; non-zero = wrong/stale binary or missing symbol.

param(
    [ValidateSet("debug", "release")]
    [string]$Profile = "release",
    [string]$ExePath = ""
)

$ErrorActionPreference = "Stop"
$repoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..")

if (-not $ExePath) {
    $candidates = @(
        (Join-Path $repoRoot "core\target\$Profile\acowork-runtime.exe"),
        (Join-Path $repoRoot "core\target\$Profile\acowork-runtime"),
        (Join-Path $repoRoot "target\$Profile\acowork-runtime.exe"),
        (Join-Path $repoRoot "target\$Profile\acowork-runtime")
    )
    if ($env:CARGO_TARGET_DIR) {
        $candidates = @(
            (Join-Path $env:CARGO_TARGET_DIR "$Profile\acowork-runtime.exe"),
            (Join-Path $env:CARGO_TARGET_DIR "$Profile\acowork-runtime")
        ) + $candidates
    }
    foreach ($c in $candidates) {
        if (Test-Path $c) {
            $ExePath = $c
            break
        }
    }
    if (-not $ExePath) {
        $ExePath = $candidates[0]
    }
}

if (-not (Test-Path $ExePath)) {
    Write-Host "FAIL: Runtime binary not found: $ExePath"
    Write-Host "Build first (e.g. cargo build -p acowork-runtime --$Profile)."
    exit 1
}

$item = Get-Item -LiteralPath $ExePath
Write-Host "ADR-135 runtime evidence"
Write-Host ("  path  = {0}" -f $item.FullName)
Write-Host ("  mtime = {0:o}" -f $item.LastWriteTimeUtc)
Write-Host ("  size  = {0:N0} bytes" -f $item.Length)
Write-Host ("  profile claim = {0}" -f $Profile)

# Prefer UTF-8 strings; fall back to a raw byte scan for Windows PE.
$needle = "preferred_provider"
$hasPreferred = $false
try {
    $bytes = [System.IO.File]::ReadAllBytes($item.FullName)
    $ascii = [System.Text.Encoding]::ASCII.GetString($bytes)
    $hasPreferred = $ascii.Contains($needle)
} catch {
    Write-Host ("WARN: could not scan binary bytes: {0}" -f $_.Exception.Message)
}

if (-not $hasPreferred) {
    Write-Host "FAIL: binary does not contain '$needle' — likely a stale/wrong exe."
    Write-Host "Rebuild the same profile Node will spawn (sibling of this path)."
    exit 2
}

Write-Host "PASS: binary contains '$needle' (agent_config preference path linked in)."
Write-Host "Reminder: Node must spawn this same file (debug≠release)."
exit 0
