<#
.SYNOPSIS
    Fails when staged (or listed) files look like Mojang-derived game data.

.DESCRIPTION
    The repository must never contain anything derived from a Minecraft
    install or a live capture: jars, region files, level.dat, assets
    trees, or anything under the ignored cache/captures/reference/world
    folders. This script is the single source of truth for that rule; the
    git hook and CI both call it.

    With no arguments it checks the staged index (pre-commit use). Pass
    one or more paths to check those instead (CI use).

.EXAMPLE
    pwsh scripts/check-game-data.ps1
    pwsh scripts/check-game-data.ps1 crates/mc-core/src/lib.rs
#>
[CmdletBinding()]
param(
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$Paths
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'common.ps1')

function Test-IsGameData {
    param([string]$Path)

    $p = $Path -replace '\\', '/'

    # Explicit file types that are always game data.
    if ($p -match '\.jar$') { return $true }
    if ($p -match '\.mca$') { return $true }
    if ($p -match '\.mcc$') { return $true }
    if ($p -match '(^|/)level\.dat(_old)?$') { return $true }
    if ($p -match '(^|/)session\.lock$') { return $true }

    # Anything inside a Minecraft assets tree.
    if ($p -match '(^|/)assets/') { return $true }

    # PNGs are only allowed from our own allowlist of synthetic test assets
    # (the tolerance-based golden render). Any other .png is treated as a
    # texture that may have come from a Minecraft install.
    if ($p -match '\.png$') {
        $pngAllowlist = @('crates/mc-render/tests/golden/')
        foreach ($allowed in $pngAllowlist) {
            if ($p.StartsWith($allowed)) { return $false }
        }
        return $true
    }

    # Anything under a folder this repository generates and ignores.
    foreach ($ignored in @('cache/', 'captures/', 'reference/', 'world/', 'sandbox/', 'capture-output/')) {
        if ($p.StartsWith($ignored)) { return $true }
        if ($p -match "/$([regex]::Escape($ignored.TrimEnd('/')))/") { return $true }
    }

    return $false
}

function Get-FilesToCheck {
    if ($Paths -and $Paths.Count -gt 0) {
        return $Paths
    }

    # No paths given: inspect the staged index.
    $staged = & git diff --cached --name-only --diff-filter=ACMR 2>$null
    if ($LASTEXITCODE -ne 0) {
        throw "git diff --cached failed; are you in a git repository?"
    }
    return @($staged | Where-Object { $_ })
}

$files = @(Get-FilesToCheck)
$offenders = @($files | Where-Object { Test-IsGameData $_ })

if ($offenders.Count -gt 0) {
    Write-Host ''
    Write-Host 'Refusing to commit Mojang-derived game data:' -ForegroundColor Red
    foreach ($f in $offenders) {
        Write-Host "  $f" -ForegroundColor Red
    }
    Write-Host ''
    Write-Host 'This repository must not contain game data. Put generated files in' -ForegroundColor Yellow
    Write-Host 'cache/, captures/, reference/ or world/ (all git-ignored) and run' -ForegroundColor Yellow
    Write-Host 'scripts/setup.ps1 to recreate them on another machine.' -ForegroundColor Yellow
    Write-Host ''
    exit 1
}

Write-Host "check-game-data: OK ($($files.Count) file(s) checked, no game data)"
exit 0