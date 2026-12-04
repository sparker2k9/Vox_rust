# Generates a vanilla reference world for Milestone 3:
#   - classic superflat (bedrock, 2 dirt, grass), fixed seed
#   - clean stop via RCON so region files are fully written
#   - copies the world folder into the repo's git-ignored reference/ dir
#
# Usage: powershell -File generate_reference_world.ps1 [-SandboxDir ...] [-Seed 12345]
param(
    [string]$SandboxDir = "$env:TEMP\horizon-vanilla",
    [string]$Seed = "12345",
    [string]$LevelName = "reference",
    [int]$Port = 25566,
    [int]$RconPort = 25575
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot '..\..\scripts\common.ps1')
$repo = Get-RepoRoot
$referenceDir = Join-Path $repo "reference"
$worldDir = Join-Path $SandboxDir $LevelName

# Fresh world every run.
if (Test-Path $worldDir) { Remove-Item -Recurse -Force $worldDir }
if (Test-Path (Join-Path $referenceDir "world")) { Remove-Item -Recurse -Force (Join-Path $referenceDir "world") }
# Clear stale logs so the startup poll cannot match a previous run's
# "Done (" line.
Remove-Item (Join-Path $SandboxDir "logs\latest.log") -Force -ErrorAction SilentlyContinue

Set-Content -Path (Join-Path $SandboxDir "server.properties") -Value @"
online-mode=false
server-port=$Port
gamemode=creative
level-name=$LevelName
level-type=minecraft\:flat
level-seed=$Seed
generator-settings={"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:dirt","height":2},{"block":"minecraft:grass_block","height":1}],"biome":"minecraft:plains"}
generate-structures=false
view-distance=3
simulation-distance=3
network-compression-threshold=256
spawn-protection=0
max-players=5
motd=Horizon reference world
enable-status=true
white-list=false
enable-rcon=true
rcon.port=$RconPort
rcon.password=horizon-ref
"@ -Encoding ASCII

Write-Host "[refworld] starting vanilla server (generating '$LevelName', seed $Seed) ..."
# Resolve the REAL java.exe: the PATH `java` may be the Oracle javapath
# shim, which spawns the actual JVM as a child process — tracking the
# shim's PID breaks Kill()/HasExited and leaves orphan servers behind.
$javaExe = (Get-Command java -ErrorAction Stop).Source
if ($javaExe -like "*javapath*") {
    $real = Get-ChildItem "C:\Program Files\Java" -Recurse -Filter "java.exe" -ErrorAction SilentlyContinue |
        Sort-Object FullName -Descending |
        Select-Object -First 1 -ExpandProperty FullName
    if ($real) { $javaExe = $real }
}
Write-Host "[refworld] using java: $javaExe"
# Up to three starts: if something from a previous aborted run races us
# (e.g. a stale RCON stop), restart cleanly and try again.
$maxAttempts = 3
$stoppedCleanly = $false
for ($attempt = 1; $attempt -le $maxAttempts -and -not $stoppedCleanly; $attempt++) {
    Remove-Item (Join-Path $SandboxDir "logs\latest.log") -Force -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 3
    $server = Start-Process -FilePath $javaExe -ArgumentList "-jar", "server.jar", "--nogui" `
        -WorkingDirectory $SandboxDir -PassThru -WindowStyle Hidden
    try {
        # Poll logs/latest.log for the startup marker (the server writes it
        # continuously, independent of console pipes).
        $logFile = Join-Path $SandboxDir "logs\latest.log"
        $deadline = [DateTime]::Now.AddSeconds(180)
        $done = $false
        while ([DateTime]::Now -lt $deadline) {
            if ($server.HasExited) {
                # Typical causes: port still held by a killed instance.
                Write-Host "[refworld] server exited during startup; retrying ..."
                break
            }
            if (Test-Path $logFile) {
                # Read the whole file: -Tail on a file another process is
                # actively writing can return a partial/empty window and
                # miss the "Done (" line.
                $log = Get-Content $logFile -Raw -ErrorAction SilentlyContinue
                if ($log -match "Done \(") { $done = $true; break }
            }
            Start-Sleep -Milliseconds 500
        }
        if (-not $done) { Write-Host "[refworld] server did not report Done in time; retrying ..."; continue }
        Write-Host "[refworld] server started (attempt $attempt); letting the spawn area settle ..."
        Start-Sleep -Seconds 10
        if ($server.HasExited) {
            Write-Host "[refworld] server was stopped by something else; retrying ..."
            continue
        }

        # Clean stop via RCON (saves all chunks, writes the final level.dat).
        function Send-Rcon([string]$payload) {
            $client = New-Object System.Net.Sockets.TcpClient("127.0.0.1", $RconPort)
            $stream = $client.GetStream()
            function Send-Packet([int]$reqId, [int]$type, [string]$text) {
                # One combined write: the vanilla RCON decoder treats a
                # lone 4-byte length segment as a protocol error.
                $body = New-Object System.Collections.Generic.List[byte]
                $body.AddRange([BitConverter]::GetBytes([int]$reqId))
                $body.AddRange([BitConverter]::GetBytes([int]$type))
                $body.AddRange([System.Text.Encoding]::ASCII.GetBytes($text))
                $body.Add(0); $body.Add(0)
                $packet = New-Object System.Collections.Generic.List[byte]
                $packet.AddRange([BitConverter]::GetBytes([int]$body.Count))
                $packet.AddRange($body)
                $stream.Write($packet.ToArray(), 0, $packet.Count)
                $stream.Flush()
            }
            # Login (retry: the RCON listener may briefly close early
            # connections while the server finishes booting).
            $authed = $false
            for ($try = 0; $try -lt 5 -and -not $authed; $try++) {
                try {
                    Send-Packet 1 3 "horizon-ref"
                    $lenBuf = New-Object byte[] 4
                    $got = 0
                    while ($got -lt 4) { $got += $stream.Read($lenBuf, $got, 4 - $got) }
                    $bodyBuf = New-Object byte[] ([BitConverter]::ToInt32($lenBuf, 0))
                    $got = 0
                    while ($got -lt $bodyBuf.Length) { $got += $stream.Read($bodyBuf, $got, $bodyBuf.Length - $got) }
                    $authed = ([BitConverter]::ToInt32($bodyBuf, 0) -eq 1)
                } catch {
                    $stream.Close()
                    Start-Sleep -Seconds 2
                    $client = New-Object System.Net.Sockets.TcpClient("127.0.0.1", $RconPort)
                    $stream = $client.GetStream()
                    $stream.ReadTimeout = 5000
                }
            }
        if (-not $authed) { throw "RCON authentication failed" }
        # 26.3 does not persist spawn chunks until something loads them:
        # force a 7x7 chunk area around the origin, then save.
        Send-Packet 2 2 "forceload add -48 -48 47 47"
        Start-Sleep -Milliseconds 500
        Send-Packet 2 2 "forceload add -48 -48 47 47"
        Start-Sleep -Seconds 3
        Send-Packet 2 2 "save-all"
        Start-Sleep -Seconds 3
        Send-Packet 2 2 "stop"
            Start-Sleep -Milliseconds 500
            $client.Close()
        }
        Send-Rcon "stop"
        Write-Host "[refworld] stop sent; waiting for exit ..."
        if (-not $server.WaitForExit(60000)) { throw "server did not exit after RCON stop" }
        Write-Host "[refworld] server stopped cleanly"
        $stoppedCleanly = $true
    } finally {
        if ($server -and -not $server.HasExited) {
            $server.Kill()
            # Kill() is asynchronous: wait until the process (and its
            # session.lock) is really gone before the next attempt.
            $server.WaitForExit(10000) | Out-Null
            Start-Sleep -Seconds 3
        }
    }
}
if (-not $stoppedCleanly) { throw "could not generate the reference world in $maxAttempts attempts" }

# 26.3 uses a dimensions/ layout; older worlds put region/ at the root.
$regionDir = Join-Path $worldDir "region"
if (-not (Test-Path $regionDir)) {
    $regionDir = Join-Path $worldDir "dimensions\minecraft\overworld\region"
}
if (-not (Test-Path $regionDir)) {
    throw "no region folder was generated under $worldDir (looked in 'region' and 'dimensions\minecraft\overworld\region')"
}

# Copy into the repo (git-ignored).
New-Item -ItemType Directory -Force -Path $referenceDir | Out-Null
Copy-Item $worldDir (Join-Path $referenceDir "world") -Recurse -Force
Write-Host "[refworld] reference world copied to $(Join-Path $referenceDir 'world')"
Get-ChildItem $regionDir | Select-Object Name, Length
