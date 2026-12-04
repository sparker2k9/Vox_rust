<#
.SYNOPSIS
    Runs cargo with the correct (MSVC) toolchain and build environment.

.DESCRIPTION
    A normal PowerShell window has two problems on this machine:
      1. a GNU Rust toolchain bin is earlier on PATH than the rustup shims,
         so `cargo`/`rustc` silently use the GNU host (wgpu binaries built
         with it crash at load);
      2. the MSVC linker (link.exe) and LIB/INCLUDE are only set by vcvars.

    This wrapper fixes both for the current process and then runs cargo,
    so you do not need a Visual Studio developer shell.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\dev.ps1 run --release -p mc-client
    powershell -ExecutionPolicy Bypass -File scripts\dev.ps1 test --workspace --release
#>
[CmdletBinding()]
param(
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$CargoArgs
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'common.ps1')
$repo = Get-RepoRoot

# 1. Make the rustup shims win, so the default (MSVC) toolchain is used.
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if ($env:PATH -notlike "$cargoBin*") {
    $env:PATH = $cargoBin + ';' + $env:PATH
}

# 2. Load the MSVC environment (link.exe, LIB, INCLUDE) if needed.
if (-not (Get-Command link.exe -ErrorAction SilentlyContinue) -or -not $env:LIB) {
    if (-not (Import-VsDevShell)) {
        Write-Warning 'could not load the MSVC build environment; run this from a Visual Studio developer shell.'
    }
}

# 3. Run cargo from the repo root, forwarding all arguments.
Push-Location $repo
try {
    & cargo @CargoArgs
    exit $LASTEXITCODE
}
finally {
    Pop-Location
}