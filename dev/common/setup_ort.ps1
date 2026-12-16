#!/usr/bin/env pwsh
# setup_ort.ps1 - Download and configure ONNX Runtime for Windows (DirectML)
#
# Installs a DirectML-capable ORT into .ort/ so embed can use DX12 GPU
# acceleration on NVIDIA / AMD / Intel without a CUDA toolkit.
#
# Usage:
#   .\dev\common\setup_ort.ps1                       # Auto-detect and install
#   .\dev\common\setup_ort.ps1 -Version "1.22.1"     # Specific NuGet version
#   .\dev\common\setup_ort.ps1 -Reinstall            # Force re-download
#   .\dev\common\setup_ort.ps1 -NoMirror             # Reserved (NuGet CDN)
#
# After running, env vars are set for the current session. To build:
#   .\dev\common\build_core.ps1
#   cargo build -p acowork-embed --features directml

param(
    [string] $Version = "",
    [switch] $Reinstall,
    [switch] $NoMirror
)

$ErrorActionPreference = "Stop"
$WorkspaceRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)

Write-Host "============================================" -ForegroundColor Cyan
Write-Host "  ONNX Runtime Setup for ACowork.AI (Win)" -ForegroundColor Cyan
Write-Host "  DirectML-enabled (CPU + DX12 GPU)" -ForegroundColor Cyan
Write-Host "============================================" -ForegroundColor Cyan
Write-Host ""

# Microsoft.ML.OnnxRuntime.DirectML on NuGet — includes DirectMLExecutionProvider.
# (The plain GitHub onnxruntime-win-x64-*.zip is CPU-only and will never select DirectML.)
$OrtVersion = if ([string]::IsNullOrEmpty($Version)) { "1.22.1" } else { $Version }
$OrtLibName = "onnxruntime.dll"
$OrtLibStatic = "onnxruntime.lib"
# NuGet DirectML builds expose this symbol; plain GitHub CPU zips do not.
$OrtMarker = "AppendExecutionProvider_DML"

$OrtInstallDir = Join-Path $WorkspaceRoot ".ort"
$OrtArchiveName = "onnxruntime-win-x64-directml-$OrtVersion"
$OrtExtractedDir = Join-Path $OrtInstallDir $OrtArchiveName
$OrtLibDir = Join-Path $OrtExtractedDir "lib"
$NugetId = "microsoft.ml.onnxruntime.directml"
$NugetUrl = "https://api.nuget.org/v3-flatcontainer/$NugetId/$OrtVersion/$NugetId.$OrtVersion.nupkg"

function Test-OrtDllHasDirectMl([string] $DllPath) {
    if (-not (Test-Path $DllPath)) { return $false }
    # Binary contains the EP name when DirectML was compiled into ORT.
    cmd /c "findstr /M /C:$OrtMarker `"$DllPath`" >NUL 2>&1"
    return ($LASTEXITCODE -eq 0)
}

Write-Host "  ORT Version : $OrtVersion (NuGet DirectML)" -ForegroundColor Cyan
Write-Host "  Install Dir : $OrtExtractedDir" -ForegroundColor Cyan
Write-Host "  Source      : $NugetUrl" -ForegroundColor Cyan
Write-Host ""

# Warn about legacy CPU-only installs that silently force CPU EP.
$legacy = Get-ChildItem -Path $OrtInstallDir -Directory -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -like "onnxruntime-win-x64-*" -and $_.Name -notlike "*directml*" }
foreach ($dir in $legacy) {
    $legacyDll = Join-Path $dir.FullName "lib\$OrtLibName"
    if ((Test-Path $legacyDll) -and -not (Test-OrtDllHasDirectMl $legacyDll)) {
        Write-Host "  Legacy CPU-only ORT: $($dir.Name) (will be ignored by build_core)" -ForegroundColor Yellow
    }
}

$OrtDllPath = Join-Path $OrtLibDir $OrtLibName
$alreadyOk = (Test-Path $OrtDllPath) -and (Test-OrtDllHasDirectMl $OrtDllPath) -and -not $Reinstall

if ($alreadyOk) {
    Write-Host "  DirectML ORT $OrtVersion already installed." -ForegroundColor Green
    Write-Host "  Use -Reinstall to force re-download." -ForegroundColor Gray
} else {
    Write-Host "[1/4] Downloading Microsoft.ML.OnnxRuntime.DirectML $OrtVersion..." -ForegroundColor Yellow
    $tempNupkg = Join-Path $env:TEMP "$OrtArchiveName.nupkg"
    try {
        $progressPreference = "SilentlyContinue"
        Invoke-WebRequest -Uri $NugetUrl -OutFile $tempNupkg -UseBasicParsing -TimeoutSec 120
        $progressPreference = "Continue"
    } catch {
        Write-Host "  Download failed: $($_.Exception.Message)" -ForegroundColor Red
        Write-Host "  URL: $NugetUrl" -ForegroundColor Red
        exit 1
    }
    $fileSize = (Get-Item $tempNupkg).Length
    if ($fileSize -lt 1MB) {
        Write-Host "  Download too small ($fileSize bytes)." -ForegroundColor Red
        exit 1
    }
    Write-Host "  Download OK ($([Math]::Round($fileSize / 1MB, 1)) MB)" -ForegroundColor Green
    Write-Host ""

    Write-Host "[2/4] Extracting win-x64 native libs..." -ForegroundColor Yellow
    if (-not (Test-Path $OrtInstallDir)) {
        New-Item -ItemType Directory -Path $OrtInstallDir -Force | Out-Null
    }
    if (Test-Path $OrtExtractedDir) {
        Remove-Item -Recurse -Force $OrtExtractedDir
    }
    $stage = Join-Path $env:TEMP "$OrtArchiveName-stage"
    if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
    New-Item -ItemType Directory -Path $stage -Force | Out-Null
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::ExtractToDirectory($tempNupkg, $stage)
    Remove-Item -Path $tempNupkg -Force -ErrorAction SilentlyContinue

    $native = Join-Path $stage "runtimes\win-x64\native"
    if (-not (Test-Path (Join-Path $native $OrtLibName))) {
        Write-Host "  win-x64 onnxruntime.dll not found inside nupkg." -ForegroundColor Red
        exit 1
    }
    New-Item -ItemType Directory -Path $OrtLibDir -Force | Out-Null
    Copy-Item -Path (Join-Path $native "*") -Destination $OrtLibDir -Force
    Remove-Item -Recurse -Force $stage
    Write-Host "  Extracted to: $OrtLibDir" -ForegroundColor Green
    Write-Host ""

    Write-Host "[3/4] Verifying DirectML EP..." -ForegroundColor Yellow
    if (-not (Test-Path $OrtDllPath)) {
        Write-Host "  Missing $OrtLibName" -ForegroundColor Red
        exit 1
    }
    if (-not (Test-OrtDllHasDirectMl $OrtDllPath)) {
        Write-Host "  $OrtLibName does not contain $OrtMarker" -ForegroundColor Red
        exit 1
    }
    Write-Host "  DLL: $OrtLibName ($([Math]::Round((Get-Item $OrtDllPath).Length / 1MB, 1)) MB)" -ForegroundColor Green
    if (Test-Path (Join-Path $OrtLibDir $OrtLibStatic)) {
        Write-Host "  Lib: $OrtLibStatic" -ForegroundColor Green
    }
    Write-Host "  DirectML EP: present" -ForegroundColor Green
    Write-Host ""

    Write-Host "[4/4] Cleaning cached ORT downloads..." -ForegroundColor Yellow
    $ortCache = Join-Path $env:USERPROFILE ".cache\ort.pyke.io"
    if (Test-Path $ortCache) {
        Remove-Item -Recurse -Force $ortCache
        Write-Host "  Removed $ortCache" -ForegroundColor Green
    } else {
        Write-Host "  No pyke cache to clean." -ForegroundColor Gray
    }
    Write-Host ""
}

# ── Set environment variables ───────────────────────────────────────────────
$env:ORT_LIB_LOCATION = $OrtLibDir
$env:ORT_DYLIB_PATH = $OrtDllPath
$env:ORT_PREFER_DYNAMIC_LINK = "1"

Write-Host "============================================" -ForegroundColor Cyan
Write-Host "  Setup Complete" -ForegroundColor Cyan
Write-Host "============================================" -ForegroundColor Cyan
Write-Host ""
Write-Host "  ORT Version : $OrtVersion (DirectML)" -ForegroundColor White
Write-Host "  Install Dir : $OrtExtractedDir" -ForegroundColor White
Write-Host "  Library     : $OrtLibDir" -ForegroundColor White
Write-Host ""
Write-Host "Next steps:" -ForegroundColor Yellow
Write-Host "  .\dev\common\build_core.ps1" -ForegroundColor Cyan
Write-Host "  # or: cargo build -p acowork-embed --features directml" -ForegroundColor Gray
Write-Host ""
