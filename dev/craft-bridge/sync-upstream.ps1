# Sync one or all ACowork craft forks: pull origin/main, merge storytold upstream/main,
# keep a local web-speed fix (no Cargo web-release / opt-level=z) if still needed.
param(
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$Apps,
    [switch]$SkipUpstream,
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"
$Here = $PSScriptRoot
$AppsJson = Get-Content (Join-Path $Here "apps.json") -Raw | ConvertFrom-Json
$AppsRoot = if ($env:CRAFT_APPS_ROOT) { $env:CRAFT_APPS_ROOT } else {
    Resolve-Path (Join-Path $Here "..\..\$($AppsJson.appsRootDefault)")
}
if (-not (Test-Path $AppsRoot)) {
    # Sibling layout: ACowork/dev/craft-bridge -> ../../.. is wrong; apps live next to ACowork.
    $AppsRoot = Resolve-Path (Join-Path $Here "..\..\..")
}

function Ensure-NoWebRelease([string]$Root) {
    $cargo = Join-Path $Root "Cargo.toml"
    $indexes = Get-ChildItem -Path (Join-Path $Root "apps") -Recurse -Filter "index.html" -ErrorAction SilentlyContinue
    $dirty = $false
    if (Test-Path $cargo) {
        $text = Get-Content $cargo -Raw
        if ($text -match '(?ms)^\[profile\.web-release\][^\[]*') {
            $text = [regex]::Replace($text, '(?ms)\r?\n# [^\r\n]*web-release[^\r\n]*(\r?\n#[^\r\n]*)*\r?\n\[profile\.web-release\][^\[]*', "`n")
            $text = [regex]::Replace($text, '(?ms)\r?\n\[profile\.web-release\][^\[]*', "`n")
            Set-Content -Path $cargo -Value $text -NoNewline
            $dirty = $true
            Write-Host "  stripped [profile.web-release] from Cargo.toml"
        }
    }
    foreach ($idx in $indexes) {
        $html = Get-Content $idx.FullName -Raw
        if ($html -match 'data-cargo-profile="web-release"') {
            $html = $html -replace '\s*data-cargo-profile="web-release"', ''
            $html = $html -replace '\s*data-wasm-opt-params="[^"]*"', ''
            Set-Content -Path $idx.FullName -Value $html -NoNewline
            $dirty = $true
            Write-Host "  cleared web-release from $($idx.FullName.Substring($Root.Length + 1))"
        }
    }
    return $dirty
}

$selected = $AppsJson.apps
if ($Apps -and $Apps.Count -gt 0) {
    $selected = $AppsJson.apps | Where-Object { $Apps -contains $_.id }
    if (-not $selected) { throw "no matching apps in $($Apps -join ',')" }
}

foreach ($app in $selected) {
    $root = Join-Path $AppsRoot $app.dir
    Write-Host "`n==== $($app.id) ($root) ===="
    if (-not (Test-Path $root)) {
        Write-Warning "missing checkout, skip"
        continue
    }
    Push-Location $root
    try {
        git fetch origin
        $branch = (git rev-parse --abbrev-ref HEAD).Trim()
        if ($branch -ne "main") {
            Write-Host "  on $branch -> checkout main"
            if (-not $DryRun) {
                git checkout main 2>$null
                if ($LASTEXITCODE -ne 0) { git checkout -B main origin/main }
            }
        }
        if (-not $DryRun) {
            # Put local commits on top of latest origin/main.
            git pull --rebase origin main
            if ($LASTEXITCODE -ne 0) {
                Write-Warning "rebase failed; trying merge"
                git rebase --abort 2>$null
                git pull origin main --no-edit
            }
        } else {
            Write-Host "  dry-run: would pull --rebase origin main"
        }

        if (-not $SkipUpstream) {
            $hasUp = (git remote) -contains "upstream"
            if (-not $hasUp) {
                Write-Host "  add upstream $($app.upstream)"
                if (-not $DryRun) { git remote add upstream $app.upstream }
            }
            if (-not $DryRun) {
                git fetch upstream
                git merge upstream/main --no-edit
                if ($LASTEXITCODE -ne 0) {
                    throw "merge upstream/main conflicted in $($app.id) - resolve then re-run"
                }
            } else {
                Write-Host "  dry-run: would merge upstream/main"
            }
        }

        if (-not $DryRun) {
            $changed = Ensure-NoWebRelease $root
            if ($changed) {
                git add -A
                $pending = git status --porcelain
                if ($pending) {
                    git commit -m "fix(web): drop web-release size profile for release-speed wasm"
                }
            }
        }
        Write-Host "  HEAD=$(git rev-parse --short HEAD) version=$(Select-String -Path Cargo.toml -Pattern '^version' | Select-Object -First 1)"
    } finally {
        Pop-Location
    }
}
