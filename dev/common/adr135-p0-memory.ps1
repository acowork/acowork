# ADR-135 P0 / D13 R7 — memory calibration helper (sample A: idle Runtime RSS).
#
# Measures WorkingSet64 of a running acowork-runtime process. Does not start or
# stop the Runtime (AGENTS.md: do not kill gateway/runtime while testing).
#
# Usage (from repo root):
#   pwsh -File dev/common/adr135-p0-memory.ps1
#   pwsh -File dev/common/adr135-p0-memory.ps1 -ProcessName acowork-runtime
#
# Sample B (scan + load_package Δ only) is the ignored Rust test:
#   cd core
#   cargo test -p acowork-runtime p0_scan_rss_calibration -- --ignored --nocapture
#
# Full SubagentHost ΔRSS (true sample B/C) needs the slim host path (P2).

param(
    [string]$ProcessName = "acowork-runtime"
)

$ErrorActionPreference = "Stop"

$procs = @(Get-Process -Name $ProcessName -ErrorAction SilentlyContinue)
if ($procs.Count -eq 0) {
    Write-Host "No process named '$ProcessName' is running."
    Write-Host "Start a Runtime (or Desktop which spawns one), then re-run this script."
    Write-Host ""
    Write-Host "Also available: scan-only calibration (no host build):"
    Write-Host "  cd core; cargo test -p acowork-runtime p0_scan_rss_calibration -- --ignored --nocapture"
    exit 1
}

Write-Host "ADR-135 P0 sample A — idle/live process WorkingSet"
Write-Host ("ProcessName={0} count={1}" -f $ProcessName, $procs.Count)
foreach ($p in $procs) {
    $ws = [int64]$p.WorkingSet64
    $pm = [int64]$p.PagedMemorySize64
    Write-Host ("  pid={0} WorkingSet64={1:N0} bytes ({2:N1} MiB) PagedMemorySize64={3:N0}" -f `
        $p.Id, $ws, ($ws / 1MB), $pm)
}

Write-Host ""
Write-Host "Record the quietest stable reading as sample A in ADR-135 §2.2 R7 notes."
Write-Host "Sample B/C (live SubagentHost) are deferred until the slim host construct path exists."
