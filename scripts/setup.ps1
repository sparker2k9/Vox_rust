<#
.SYNOPSIS
    Recreates everything this repository does not commit.

.DESCRIPTION
    A fresh clone contains only source. Everything else is derived from a
    local Minecraft install or a live capture and is git-ignored:

      cache/data-generator/reports/   block/item registries (data generator)
      cache/vanilla/                  captured login-to-spawn exchange
      captures/                       raw captured packet logs
      reference/world/                vanilla reference world (region files)
      world/                          server runtime world output

    This script verifies the prerequisites, then regenerates each of those
    in order. It stops with a clear message at the first missing
    prerequisite rather than producing half a cache.

    The git hook (scripts/pre-commit, via core.hooksPath) is also installed
    so game data can never be committed by accident.

.PARAMETER SkipCapture
    Skip the live capture stage. WARNING: the server cannot start without
    cache/vanilla, so use this only for building and linting, not for
    running the server.

.PARAMETER SkipReference
    Skip the reference-world stage.

.PARAMETER AcceptEula
    Accept the Minecraft EULA (https://aka.ms/MinecraftEULA) for the
    capture sandbox only. Nothing is accepted silently.

.PARAMETER MinecraftDir
    Override the Minecraft install directory (default %APPDATA%\.minecraft).

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\setup.ps1 -AcceptEula
#>
[CmdletBinding()]
param(
    [switch]$SkipCapture,
    [switch]$SkipReference,
    [switch]$AcceptEula,
    [string]$MinecraftDir = (Join-Path $env:APPDATA '.minecraft'),
    [string]$VersionId = '26.3'
)

# Native tools (rustup, java, cargo) write progress to stderr; with
# ErrorActionPreference=Stop PowerShell 5.1 turns that into a terminating
# error. Keep going and check $LASTEXITCODE explicitly instead.
$ErrorActionPreference = 'Continue'

. (Join-Path $PSScriptRoot 'common.ps1')
$repo = Get-RepoRoot
$tools = Join-Path $repo 'tests\tools'
$dataGenDir = Join-Path $repo 'cache\data-generator'
$reportsDir = Join-Path $dataGenDir 'reports'
$vanillaCache = Join-Path $repo 'cache\vanilla'
$sandboxDir = Join-Path $env:TEMP 'horizon-vanilla'
$serverJar = Join-Path $sandboxDir 'server.jar'

function Write-Step([string]$Message) {
    Write-Host ''
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Fail([string]$Message) {
    Write-Host ''
    Write-Host "setup: $Message" -ForegroundColor Red
    Write-Host ''
    exit 1
}

function Require-Command([string]$Name, [string]$Hint) {
    if (-not (Get-Command $Name -ErrorAction SilentlyContinue)) {
        Fail "$Name not found on PATH. $Hint"
    }
}

# ---------------------------------------------------------------------------
# 1. Prerequisites.
# ---------------------------------------------------------------------------
Write-Step 'Checking prerequisites'

Require-Command 'git' 'Install Git for Windows: https://git-scm.com/download/win'
Require-Command 'cargo' 'Install Rust (stable): https://rustup.rs'
Require-Command 'rustup' 'Install Rust (stable): https://rustup.rs'

# Make the rustup shims win before anything else, so a GNU cargo/rustc that is
# earlier on PATH cannot shadow rustup (PATH is per-process, so this only
# affects this run and its children).
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if ($env:PATH -notlike "$cargoBin*") {
    Set-Item -Path Env:PATH -Value ($cargoBin + ';' + $env:PATH)
}

# 1a. The toolchain must be MSVC. GNU builds of wgpu binaries crash at load.
$rustcVersion = (& rustc -vV 2>&1 | Out-String)
if ($rustcVersion -notmatch 'host:\s*x86_64-pc-windows-msvc') {
    Fail "the MSVC toolchain is required, but rustc reports a different host:`n$rustcVersion`nFix: run 'rustup default stable-x86_64-pc-windows-msvc' and make sure %USERPROFILE%\.cargo\bin is first on PATH."
}
Write-Host "toolchain: MSVC ($((($rustcVersion -split "`n" | Where-Object { $_ -match '^host:' }) -join '').Trim()))"

# 1b. Warn if a non-rustup Rust shadows the rustup shims.
$shadowing = @(Get-Command cargo, rustc -All -ErrorAction SilentlyContinue |
    Where-Object { $_.Source -and -not $_.Source.StartsWith($cargoBin, [System.StringComparison]::OrdinalIgnoreCase) })
if ($shadowing.Count -gt 0) {
    Write-Warning 'a non-rustup Rust may be shadowing rustup (an entry outside your .cargo\bin is earlier on PATH):'
    foreach ($entry in $shadowing) { Write-Warning ("  {0}: {1}" -f $entry.Name, $entry.Source) }
    Write-Host 'Fix (any one):'
    Write-Host "  - move $cargoBin to the front of PATH"
    Write-Host '  - remove the other Rust entry from PATH'
    Write-Host '  - rustup toolchain uninstall stable-x86_64-pc-windows-gnu'
    Write-Host 'The rustup shims have been moved to the front of PATH for this run.'
}

# 1c. MSVC build tools + Windows SDK.
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vcTools = $null
if (Test-Path $vswhere) {
    $vcTools = (& $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null | Select-Object -First 1)
}
if ($vcTools) { Write-Host "MSVC build tools: $vcTools" }
else { Fail 'MSVC C++ build tools not found. Install them from https://visualstudio.microsoft.com/visual-cpp-build-tools/ and reopen the terminal.' }
$sdk = Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\Include' -Directory -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending | Select-Object -First 1
if ($sdk) { Write-Host "Windows SDK: $($sdk.FullName)" }
else { Fail 'Windows SDK not found under "C:\Program Files (x86)\Windows Kits\10". Install the Windows 10/11 SDK with the MSVC build tools.' }

# Load the MSVC build environment (link.exe, LIB, INCLUDE) from vcvars so a
# normal PowerShell window works without a Visual Studio developer shell.
if (-not (Get-Command link.exe -ErrorAction SilentlyContinue) -or -not $env:LIB) {
    if (Import-VsDevShell) {
        Write-Host 'MSVC build environment loaded (vcvars64).'
    }
    else {
        Write-Warning 'could not load the MSVC build environment; if the build cannot find link.exe/LIB, run this from a Visual Studio developer shell.'
    }
}

$installed = @(& rustup component list --installed 2>$null)
if ($installed -notmatch 'clippy') {
    Write-Host 'Installing clippy ...'
    & rustup component add clippy
    if ($LASTEXITCODE -ne 0) { Fail 'could not install clippy (rustup component add clippy).' }
}
if ($installed -notmatch 'rustfmt') {
    Write-Host 'Installing rustfmt ...'
    & rustup component add rustfmt
    if ($LASTEXITCODE -ne 0) { Fail 'could not install rustfmt (rustup component add rustfmt).' }
}

$java = Get-Command 'java' -ErrorAction SilentlyContinue
if (-not $java) {
    Fail 'java not found on PATH. JDK 25+ is required to run the vanilla 26.3 server and data generator.'
}
$javaLine = (& $java.Source -version 2>&1 | Select-Object -First 1)
Write-Host "java: $javaLine"

# The vanilla install: version json + client jar.
$versionDir = Join-Path $MinecraftDir "versions\$VersionId"
$versionJson = Join-Path $versionDir "$VersionId.json"
$clientJar = Join-Path $versionDir "$VersionId.jar"
if (-not (Test-Path $versionJson)) {
    Fail "vanilla $VersionId is not installed: missing $versionJson. Install Minecraft $VersionId from the official launcher first."
}
if (-not (Test-Path $clientJar)) {
    Fail "vanilla $VersionId is not installed: missing $clientJar. Install Minecraft $VersionId from the official launcher first."
}
Write-Host "vanilla install: $versionDir"

# The server jar is needed for the data generator and the reference world.
if (-not (Test-Path $serverJar)) {
    Write-Host "server jar missing; preparing the sandbox (downloads the official $VersionId server jar) ..."
    $prepArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $tools 'start_vanilla_sandbox.ps1'), '-NoStart', '-SandboxDir', $sandboxDir)
    if ($AcceptEula) { $prepArgs += '-AcceptEula' }
    & powershell @prepArgs
    if ($LASTEXITCODE -ne 0) { Fail 'could not prepare the vanilla sandbox (server jar download failed).' }
}
if (-not (Test-Path $serverJar)) {
    Fail "server jar still missing at $serverJar."
}

# ---------------------------------------------------------------------------
# 2. Data-generator reports (block/item registries).
# ---------------------------------------------------------------------------
Write-Step 'Generating block registry reports'
New-Item -ItemType Directory -Force -Path $dataGenDir | Out-Null
# The vanilla data generator appends its own "reports" folder to --output,
# so point it at cache/data-generator and expect cache/data-generator/reports.
Write-Host "Running the vanilla data generator into $dataGenDir ..."
& $java.Source '-DbundlerMainClass=net.minecraft.data.Main' -jar $serverJar '--all' "--output=$dataGenDir"
if ($LASTEXITCODE -ne 0) {
    Fail "the data generator failed (exit $LASTEXITCODE). It needs the official $VersionId server jar at $serverJar."
}
foreach ($required in @('blocks.json', 'registries.json')) {
    if (-not (Test-Path (Join-Path $reportsDir $required))) {
        Fail "the data generator did not produce $required in $reportsDir."
    }
}
Write-Host "reports ready: $reportsDir"

# ---------------------------------------------------------------------------
# 2b. Capture tools (mc-capture + capture-bot) must exist before the capture.
# ---------------------------------------------------------------------------
Write-Step 'Building the capture tools'
Push-Location $repo
try {
    & cargo build --release -p mc-capture -p horizon-tests
    if ($LASTEXITCODE -ne 0) {
        Fail 'could not build the capture tools (cargo build --release -p mc-capture -p horizon-tests).'
    }
} finally {
    Pop-Location
}
Write-Host "capture tools ready: $repo\target\release"

# ---------------------------------------------------------------------------
# 3. Captured login-to-spawn exchange (cache/vanilla).
# ---------------------------------------------------------------------------
if ($SkipCapture) {
    Write-Step 'Skipping the live capture stage (-SkipCapture)'
    Write-Host 'WARNING: the server cannot start without cache/vanilla. Use -SkipCapture only' -ForegroundColor Yellow
    Write-Host 'for building and linting, not for running the server.' -ForegroundColor Yellow
} else {
    Write-Step 'Capturing the vanilla login-to-spawn exchange'
    $captureArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $tools 'run_capture.ps1'), '-SandboxDir', $sandboxDir)
    if ($AcceptEula) { $captureArgs += '-AcceptEula' }
    & powershell @captureArgs
    if ($LASTEXITCODE -ne 0) {
        Fail "the capture stage failed. Review the EULA at https://aka.ms/MinecraftEULA and pass -AcceptEula to accept it for the sandbox, or re-run with -SkipCapture to continue without it."
    }
    if (-not (Test-Path $vanillaCache)) {
        Fail "the capture stage did not produce $vanillaCache."
    }
    Write-Host "capture cache ready: $vanillaCache"
}

# ---------------------------------------------------------------------------
# 4. Reference world (region files for the differential tests).
# ---------------------------------------------------------------------------
if ($SkipReference) {
    Write-Step 'Skipping the reference-world stage (-SkipReference)'
} else {
    Write-Step 'Generating the vanilla reference world'
    & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $tools 'generate_reference_world.ps1') -SandboxDir $sandboxDir
    if ($LASTEXITCODE -ne 0) {
        Fail 'the reference-world stage failed. Re-run with -SkipReference to continue without it.'
    }
    if (-not (Test-Path (Join-Path $repo 'reference\world'))) {
        Fail "the reference-world stage did not produce reference\world."
    }
    Write-Host 'reference world ready: reference\world'
}

# ---------------------------------------------------------------------------
# 5. Randomised test fixtures (deterministic, no game files needed).
# ---------------------------------------------------------------------------
Write-Step 'Generating deterministic test fixtures'
$fixtures = Join-Path $repo 'tests\fixtures\random_sequences.json'
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $fixtures) | Out-Null
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $tools 'gen_random_fixtures.ps1') -OutPath $fixtures
if ($LASTEXITCODE -ne 0) {
    Fail "could not generate the deterministic test fixtures ($fixtures)."
}

# ---------------------------------------------------------------------------
# 6. Install the tracked git hook.
# ---------------------------------------------------------------------------
Write-Step 'Installing the game-data pre-commit hook'
& git -C $repo config core.hooksPath scripts
if ($LASTEXITCODE -ne 0) { Fail 'could not set core.hooksPath=scripts.' }
Write-Host 'core.hooksPath = scripts (scripts/pre-commit blocks game data)'

# ---------------------------------------------------------------------------
# 7. Build and verify.
# ---------------------------------------------------------------------------
Write-Step 'Building and running the test suite'
Push-Location $repo
try {
    & cargo build --release
    if ($LASTEXITCODE -ne 0) { Fail 'cargo build --release failed.' }
    & cargo test --workspace
    if ($LASTEXITCODE -ne 0) { Fail 'cargo test --workspace failed.' }
} finally {
    Pop-Location
}

Write-Host ''
Write-Host 'setup: done.' -ForegroundColor Green
Write-Host "  reports:  $reportsDir"
Write-Host "  capture:  $vanillaCache"
Write-Host "  world:    $(Join-Path $repo 'reference\world')"
Write-Host ''
Write-Host 'Next: run the server and client (see docs/SETUP.md).' -ForegroundColor Green
Write-Host ''