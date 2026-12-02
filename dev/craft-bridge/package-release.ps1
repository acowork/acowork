# Build an unsigned ACowork .app for one craft fork (Windows x86_64).
# Uses a per-repo CARGO_TARGET_DIR so six apps do not thrash one shared target.
#
# NOTE: do not name the parameter `$App` — PowerShell variables are case-insensitive,
# so `$app = ...` would clobber the bound parameter mid-script.
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [string]$AppId,
    [switch]$SkipPack,
    [string]$CraftFontsDir = $(if ($env:CRAFT_FONTS_DIR) { $env:CRAFT_FONTS_DIR } else { "E:\projects\tranxon\craft-fonts" }),
    [string]$CraftI18nDir = $(if ($env:CRAFT_I18N_DIR) { $env:CRAFT_I18N_DIR } else { "E:\projects\tranxon\craft-i18n" }),
    [string]$ACoworkRoot = $(if ($env:ACOWORK_ROOT) { $env:ACOWORK_ROOT } else { (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path })
)

$ErrorActionPreference = "Stop"
$Here = $PSScriptRoot
$AppsJson = Get-Content (Join-Path $Here "apps.json") -Raw | ConvertFrom-Json
$cfg = $AppsJson.apps | Where-Object { $_.id -eq $AppId } | Select-Object -First 1
if (-not $cfg) { throw "unknown app '$AppId' (want: $($AppsJson.apps.id -join ', '))" }

$AppsRoot = if ($env:CRAFT_APPS_ROOT) { $env:CRAFT_APPS_ROOT } else { "E:\projects\tranxon" }
$root = Join-Path $AppsRoot $cfg.dir
if (-not (Test-Path $root)) { throw "missing $root" }

# Isolate incremental builds per app (critical on Cursor sandbox shared targets).
$env:CARGO_TARGET_DIR = Join-Path $root "target"
Write-Host "CARGO_TARGET_DIR=$($env:CARGO_TARGET_DIR)"
Write-Host "Packaging $($cfg.id) from $root"

# Hashtable splat — an array splat like @("-WithWebUi") binds the string to
# positional $OutDir instead of the [switch]$WithWebUi parameter.
$pkgArgs = @{ WithWebUi = $true }
if ($cfg.needsFonts) {
    if (-not (Test-Path $CraftFontsDir)) { throw "CRAFT_FONTS_DIR missing: $CraftFontsDir" }
    $pkgArgs["CraftFontsDir"] = $CraftFontsDir
}
if ($cfg.needsI18n) {
    if (-not (Test-Path $CraftI18nDir)) { throw "CRAFT_I18N_DIR missing: $CraftI18nDir" }
    $pkgArgs["CraftI18nDir"] = $CraftI18nDir
}

Push-Location $root
try {
    & .\packaging\acowork\package.ps1 @pkgArgs
    if ($LASTEXITCODE -ne 0) { throw "package.ps1 failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
}

$stage = Join-Path $root "dist\acowork\$($cfg.id)-windows-x86_64"
if (-not (Test-Path $stage)) {
    $stage = Get-ChildItem (Join-Path $root "dist\acowork") -Directory |
        Where-Object { $_.Name -like "$($cfg.id)*" -and $_.Name -notlike "*.app" } |
        Select-Object -First 1 -ExpandProperty FullName
}
if (-not $stage -or -not (Test-Path $stage)) { throw "staged app tree not found under dist/acowork" }

$wasm = Get-ChildItem $stage -Recurse -Filter "*_bg.wasm" | Select-Object -First 1
if (-not $wasm) { throw "no *_bg.wasm under $stage - web UI missing" }
$verLine = Select-String -Path (Join-Path $stage "app.toml") -Pattern '^version\s*=' | Select-Object -First 1
$ver = if ($verLine) { ($verLine.Line -split '=', 2)[1].Trim().Trim('"') } else { "0.0.0" }
Write-Host "staged $stage (wasm $([math]::Round($wasm.Length/1MB,1)) MB, version $ver)"

if ($SkipPack) {
    Write-Host "SkipPack: left unsigned tree at $stage"
    return
}

$outDir = Join-Path $root "dist\acowork"
$outApp = Join-Path $outDir "$($cfg.id)-$ver-windows-x86_64.app"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

$packCandidates = @(
    (Join-Path $ACoworkRoot "core\target\release\acowork-pack-app.exe"),
    (Join-Path $ACoworkRoot "core\target\debug\acowork-pack-app.exe")
)
$packBin = $packCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $packBin) {
    Write-Host "building acowork-pack-app..."
    Push-Location (Join-Path $ACoworkRoot "core")
    try {
        $env:CARGO_TARGET_DIR = Join-Path $ACoworkRoot "core\target"
        cargo build -p acowork-sign --bin acowork-pack-app --release
        if ($LASTEXITCODE -ne 0) { throw "acowork-pack-app build failed" }
    } finally {
        Pop-Location
    }
    $packBin = Join-Path $ACoworkRoot "core\target\release\acowork-pack-app.exe"
}
& $packBin --app-dir $stage --output $outApp
if ($LASTEXITCODE -ne 0) { throw "acowork-pack-app failed" }
Get-Item $outApp | Format-List FullName, Length, LastWriteTime
Write-Host "OK $($cfg.id) -> $outApp"
