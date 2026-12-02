# Prepares and starts the vanilla 26.3 server in a scratch sandbox OUTSIDE
# the repo, for differential packet captures (Milestone 2 tooling).
#
# - Sandbox: %TEMP%\horizon-vanilla (configurable)
# - Offline mode (online-mode=false), void superflat world, spare port.
# - Downloads the official vanilla 26.3 server jar from Mojang's official
#   version manifest (sha1-verified) if not already present. The jar is
#   never copied into the repository.
# - Requires the user's approval of the Mojang EULA for the sandbox:
#   pass -AcceptEula to set eula=true (only inside the sandbox).
#
# Usage:
#   powershell -File start_vanilla_sandbox.ps1 -AcceptEula [-SandboxDir path] [-Port 25566]
#   powershell -File start_vanilla_sandbox.ps1 -AcceptEula -NoStart   # prepare only
param(
    [switch]$AcceptEula,
    [string]$SandboxDir = "$env:TEMP\horizon-vanilla",
    [int]$Port = 25566,
    [switch]$NoStart
)

$ErrorActionPreference = "Stop"
$MinecraftDir = "$env:APPDATA\.minecraft"
$VersionId = "26.3"
$VersionJsonUrl = "https://piston-meta.mojang.com/v1/packages/754b6bcf687e94523b96959bb4b55345144b4c70/26.3.json"
$ServerSha1 = "33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c"

function Assert-Sha1([string]$Path, [string]$Expected) {
    $actual = (Get-FileHash -Path $Path -Algorithm SHA1).Hash.ToLower()
    if ($actual -ne $Expected) {
        throw "sha1 mismatch for ${Path}: got $actual, expected $Expected"
    }
}

# 1. The vanilla version folder must exist in the user's install (json +
#    client jar), as the project's startup verification also requires.
$versionDir = Join-Path $MinecraftDir "versions\$VersionId"
if (-not (Test-Path "$versionDir\$VersionId.json") -or -not (Test-Path "$versionDir\$VersionId.jar")) {
    New-Item -ItemType Directory -Force -Path $versionDir | Out-Null
    Write-Host "Fetching official vanilla $VersionId json + client jar into $versionDir ..."
    Invoke-WebRequest -Uri $VersionJsonUrl -OutFile "$versionDir\$VersionId.json" -TimeoutSec 120
    $meta = Get-Content "$versionDir\$VersionId.json" -Raw | ConvertFrom-Json
    Invoke-WebRequest -Uri $meta.downloads.client.url -OutFile "$versionDir\$VersionId.jar" -TimeoutSec 600
    Assert-Sha1 "$versionDir\$VersionId.jar" $meta.downloads.client.sha1
}
$meta = Get-Content "$versionDir\$VersionId.json" -Raw | ConvertFrom-Json

# 2. Sandbox with the official server jar.
New-Item -ItemType Directory -Force -Path $SandboxDir | Out-Null
$serverJar = Join-Path $SandboxDir "server.jar"
if (-not (Test-Path $serverJar)) {
    Write-Host "Fetching official vanilla $VersionId server jar into $SandboxDir ..."
    Invoke-WebRequest -Uri $meta.downloads.server.url -OutFile $serverJar -TimeoutSec 600
    Assert-Sha1 $serverJar $meta.downloads.server.sha1
}

# 3. EULA (sandbox only, on explicit approval).
if ($AcceptEula) {
    Set-Content -Path (Join-Path $SandboxDir "eula.txt") `
        -Value "# Accepted by the user for the Horizon capture sandbox.`neula=true" -Encoding ASCII
    Write-Host "EULA accepted for sandbox $SandboxDir only."
} elseif (-not (Test-Path (Join-Path $SandboxDir "eula.txt"))) {
    Write-Warning "EULA not accepted: pass -AcceptEula or the server will exit immediately."
}

# 4. server.properties: offline mode, void superflat, spare port.
Set-Content -Path (Join-Path $SandboxDir "server.properties") -Value @"
online-mode=false
server-port=$Port
gamemode=creative
level-name=voidworld
level-type=minecraft\:superflat
generator-settings={"layers":[],"biome":"minecraft:the_void"}
generate-structures=false
view-distance=5
simulation-distance=5
network-compression-threshold=256
spawn-protection=0
max-players=5
motd=Horizon capture sandbox
enable-status=true
white-list=false
"@ -Encoding ASCII

# 5. Verify java availability up front and report clearly.
$java = (Get-Command java -ErrorAction SilentlyContinue).Source
if (-not $java) {
    throw "java not found on PATH; JDK 25+ is required to run the vanilla 26.3 server jar."
}
$javaVersionLine = (& $java -version 2>&1 | Select-Object -First 1)
Write-Host "Using java: $java ($javaVersionLine)"

if ($NoStart) {
    Write-Host "Sandbox prepared at $SandboxDir (server not started)."
    exit 0
}

Write-Host "Starting vanilla server on port $Port ..."
Push-Location $SandboxDir
try {
    & $java -jar $serverJar --nogui
} finally {
    Pop-Location
}
