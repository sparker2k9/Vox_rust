<#
.SYNOPSIS
    Shared helpers for the repository's PowerShell scripts.

.DESCRIPTION
    Dot-source this file from every script under scripts/ and tests/tools/:

        . (Join-Path $PSScriptRoot 'common.ps1')                       # scripts/
        . (Join-Path $PSScriptRoot '..\..\scripts\common.ps1')         # tests/tools/

    It resolves the repository root once, so no script has to hand-count
    Split-Path levels (the bug that made run_capture.ps1 look in tests/ for
    target\release\mc-capture.exe).

    Get-RepoRoot uses `git rev-parse --show-toplevel` when the current
    directory is inside a repository that contains Cargo.toml, and otherwise
    walks up from this script's own folder to the first directory that
    contains Cargo.toml. That makes every script work no matter which
    directory it is launched from.
#>

function Get-RepoRoot {
    # Prefer git, but only accept a top-level that is actually this repo.
    $git = Get-Command git -ErrorAction SilentlyContinue
    if ($git) {
        # git writes "not a git repository" to stderr; under
        # $ErrorActionPreference='Stop' (set by some callers) that becomes a
        # terminating NativeCommandError, so capture it with Continue locally.
        $prev = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try {
            $top = @(& $git.Source rev-parse --show-toplevel 2>$null | Select-Object -First 1)
        }
        finally {
            $ErrorActionPreference = $prev
        }
        if ($LASTEXITCODE -eq 0 -and $top.Count -gt 0 -and $top[0]) {
            $candidate = $top[0]
            if (Test-Path -LiteralPath (Join-Path $candidate 'Cargo.toml')) {
                return (Resolve-Path -LiteralPath $candidate).Path
            }
        }
    }
    # Fallback: walk up from this script's directory to the folder with Cargo.toml.
    $dir = $PSScriptRoot
    while ($dir) {
        if (Test-Path -LiteralPath (Join-Path $dir 'Cargo.toml')) {
            return (Resolve-Path -LiteralPath $dir).Path
        }
        $parent = [System.IO.Path]::GetDirectoryName($dir)
        if (-not $parent -or $parent -eq $dir) { break }
        $dir = $parent
    }
    throw "cannot locate the repository root: no Cargo.toml found at or above '$PSScriptRoot'. Run this from the repo folder (the one that contains Cargo.toml)."
}

<#
.SYNOPSIS
    Fails with a clear message when a required executable is missing.
.DESCRIPTION
    Prints the full path that was checked and lists the .exe files that do
    exist in the same folder, so "missing exe" errors are actionable.
#>
function Assert-FileExists {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [string]$Hint
    )
    if (Test-Path -LiteralPath $Path) { return }
    $folder = Split-Path -LiteralPath $Path -Parent
    Write-Host ''
    Write-Host "missing required file: $Path" -ForegroundColor Red
    if ($Hint) { Write-Host "  $Hint" -ForegroundColor Yellow }
    if (Test-Path -LiteralPath $folder) {
        $exes = @(Get-ChildItem -LiteralPath $folder -Filter *.exe -ErrorAction SilentlyContinue |
            Select-Object -ExpandProperty Name)
        if ($exes.Count -gt 0) {
            Write-Host "  .exe files present in $folder :" -ForegroundColor Yellow
            foreach ($e in ($exes | Sort-Object)) { Write-Host "    $e" }
        }
        else {
            Write-Host "  no .exe files present in $folder" -ForegroundColor Yellow
        }
    }
    else {
        Write-Host "  folder does not exist: $folder" -ForegroundColor Yellow
    }
    Write-Host ''
    throw "required file not found: $Path"
}

<#
.SYNOPSIS
    Loads the MSVC build environment (link.exe, LIB, INCLUDE) into the
    current process using vcvars64.bat, so scripts work from a normal
    PowerShell window instead of a Visual Studio developer shell.

.DESCRIPTION
    Locates Visual Studio with vswhere, runs vcvars64.bat in cmd, captures
    the resulting environment, and imports it. Returns $true on success.
#>
function Import-VsDevShell {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path $vswhere)) { return $false }
    $install = (& $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null | Select-Object -First 1)
    if (-not $install) { return $false }
    $vcvars = Join-Path $install 'VC\Auxiliary\Build\vcvars64.bat'
    if (-not (Test-Path $vcvars)) { return $false }
    # `set` after vcvars prints the full environment; import every variable.
    $lines = & cmd /c "`"$vcvars`" >nul 2>&1 && set"
    foreach ($line in $lines) {
        if ($line -match '^([^=]+)=(.*)$') {
            Set-Item -Path "Env:$($matches[1])" -Value $matches[2]
        }
    }
    return $true
}