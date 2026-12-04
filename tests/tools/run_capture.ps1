# End-to-end capture pipeline (Milestone 2 tooling):
#   1. prepare + start the vanilla 26.3 sandbox server (offline mode)
#   2. start the mc-capture proxy
#   3. run the headless capture bot through the proxy
#   4. stop both, extract the runtime cache into cache/vanilla/
#
# The cache is derived from your own vanilla install and stays in the
# git-ignored cache/ directory.
#
# Usage:
#   powershell -File run_capture.ps1 -AcceptEula [-Label "vanilla login-to-spawn"]
param(
    [switch]$AcceptEula,
    [string]$Label = "vanilla-26.3-protocol-777 login-to-spawn",
    [string]$SandboxDir = "$env:TEMP\horizon-vanilla",
    [int]$VanillaPort = 25566,
    [int]$ProxyPort = 25567,
    [int]$BotSeconds = 25
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot '..\..\scripts\common.ps1')
$repo = Get-RepoRoot
$exe = Join-Path $repo "target\release"

Assert-FileExists (Join-Path $exe "mc-capture.exe") "run: cargo build --release -p mc-capture -p horizon-tests"
Assert-FileExists (Join-Path $exe "capture-bot.exe") "run: cargo build --release -p horizon-tests --bin capture-bot"

# 1. Vanilla server (prepare the sandbox, then run it with output to a log
#    file we can poll — piping through Out-String would buffer everything
#    until the process exits and the readiness poll would never fire).
$prep = Join-Path $repo "tests\tools\start_vanilla_sandbox.ps1"
if ($AcceptEula) {
    powershell -NoProfile -ExecutionPolicy Bypass -File $prep -AcceptEula -SandboxDir $SandboxDir -Port $VanillaPort -NoStart
} else {
    powershell -NoProfile -ExecutionPolicy Bypass -File $prep -SandboxDir $SandboxDir -Port $VanillaPort -NoStart
}

# Resolve the REAL java.exe: the PATH `java` may be a shim that spawns the
# JVM as a child, which breaks HasExited/Stop-Process tracking.
$javaExe = (Get-Command java -ErrorAction Stop).Source
if ($javaExe -like "*javapath*") {
    $real = Get-ChildItem "C:\Program Files\Java" -Recurse -Filter "java.exe" -ErrorAction SilentlyContinue |
        Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
    if ($real) { $javaExe = $real }
}

$serverLog = Join-Path $SandboxDir "logs\capture-server.log"
$serverErr = Join-Path $SandboxDir "logs\capture-server.err.log"
Remove-Item $serverLog, $serverErr -Force -ErrorAction SilentlyContinue
$server = Start-Process -FilePath $javaExe -ArgumentList "-jar", "server.jar", "--nogui" `
    -WorkingDirectory $SandboxDir -PassThru -WindowStyle Hidden `
    -RedirectStandardOutput $serverLog -RedirectStandardError $serverErr
$proxy = $null
try {
    # Wait for the vanilla server to finish starting (poll the log file).
    $deadline = (Get-Date).AddSeconds(180)
    $ready = $false
    do {
        Start-Sleep -Milliseconds 500
        if ($server.HasExited) {
            $tail = if (Test-Path $serverLog) { (Get-Content $serverLog -Tail 20 -ErrorAction SilentlyContinue) -join "`n" } else { "" }
            $err = if (Test-Path $serverErr) { (Get-Content $serverErr -Tail 20 -ErrorAction SilentlyContinue) -join "`n" } else { "" }
            throw "vanilla server exited during startup (exit $($server.ExitCode)).`n$tail`n$err"
        }
        if (Test-Path $serverLog) {
            $log = Get-Content $serverLog -Raw -ErrorAction SilentlyContinue
            $ready = ($log -match "Done \(")
        }
    } until ($ready -or (Get-Date) -gt $deadline)
    if (-not $ready) { throw "vanilla server did not report Done within 180s (log: $serverLog)" }
    Write-Host "[run_capture] vanilla server ready on port $VanillaPort"

    # 2. Proxy.
    $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $capture = Join-Path $repo "captures\capture-$stamp.jsonl"
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $capture) | Out-Null
    $proxy = Start-Process -FilePath (Join-Path $exe "mc-capture.exe") `
        -ArgumentList "proxy", "--listen", "127.0.0.1:$ProxyPort", "--server", "127.0.0.1:$VanillaPort", "--out", ('"' + $capture + '"'), "--label", ('"' + $Label + '"') `
        -PassThru -NoNewWindow -RedirectStandardError (Join-Path $repo "captures\proxy-$stamp.log")
    Start-Sleep -Seconds 1

    # 3. Bot through the proxy.
    Write-Host "[run_capture] running capture bot for $BotSeconds s ..."
    & (Join-Path $exe "capture-bot.exe") --server "127.0.0.1:$ProxyPort" --name HorizonBot --duration-secs $BotSeconds
} finally {
    if ($proxy -and -not $proxy.HasExited) { Stop-Process -Id $proxy.Id -Force -ErrorAction SilentlyContinue }
    if ($server -and -not $server.HasExited) {
        Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
        $server.WaitForExit(10000) | Out-Null
    }
}

# 4. Extract the runtime cache.
$cache = Join-Path $repo "cache\vanilla"
Write-Host "[run_capture] extracting cache to $cache"
& (Join-Path $exe "mc-capture.exe") extract $capture --out $cache
Write-Host "[run_capture] done: capture=$capture cache=$cache"