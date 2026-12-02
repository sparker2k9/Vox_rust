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
$repo = Split-Path -Parent $PSScriptRoot  # tests/tools -> repo root
$exe = Join-Path $repo "target\release"

if (-not (Test-Path (Join-Path $exe "mc-capture.exe"))) {
    throw "mc-capture.exe missing; run: cargo build --release -p mc-capture -p horizon-tests"
}
if (-not (Test-Path (Join-Path $exe "capture-bot.exe"))) {
    throw "capture-bot.exe missing; run: cargo build --release -p horizon-tests --bin capture-bot"
}

# 1. Vanilla server (script blocks until stopped; run it as a job).
$prep = Join-Path $repo "tests\tools\start_vanilla_sandbox.ps1"
if ($AcceptEula) {
    powershell -NoProfile -ExecutionPolicy Bypass -File $prep -AcceptEula -SandboxDir $SandboxDir -Port $VanillaPort -NoStart
} else {
    powershell -NoProfile -ExecutionPolicy Bypass -File $prep -SandboxDir $SandboxDir -Port $VanillaPort -NoStart
}
$serverJob = Start-Job -ScriptBlock {
    param($dir, $port)
    Set-Location $dir
    java -jar server.jar --nogui 2>&1 | Out-String
} -ArgumentList $SandboxDir, $VanillaPort
try {
    # Wait for the vanilla server to finish starting.
    $deadline = (Get-Date).AddSeconds(120)
    do {
        Start-Sleep -Milliseconds 500
        $log = Receive-Job $serverJob -Keep -ErrorAction SilentlyContinue
        $ready = ($log -join "`n") -match "Done \("
    } until ($ready -or (Get-Date) -gt $deadline)
    if (-not $ready) { throw "vanilla server did not report Done within 120s" }
    Write-Host "[run_capture] vanilla server ready on port $VanillaPort"

    # 2. Proxy.
    $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $capture = Join-Path $repo "captures\capture-$stamp.jsonl"
    $proxy = Start-Process -FilePath (Join-Path $exe "mc-capture.exe") `
        -ArgumentList "proxy", "--listen", "127.0.0.1:$ProxyPort", "--server", "127.0.0.1:$VanillaPort", "--out", $capture, "--label", $Label `
        -PassThru -NoNewWindow -RedirectStandardError (Join-Path $repo "captures\proxy-$stamp.log")
    Start-Sleep -Seconds 1

    # 3. Bot through the proxy.
    Write-Host "[run_capture] running capture bot for $BotSeconds s ..."
    & (Join-Path $exe "capture-bot.exe") --server "127.0.0.1:$ProxyPort" --name HorizonBot --duration-secs $BotSeconds
} finally {
    if ($proxy -and -not $proxy.HasExited) { Stop-Process -Id $proxy.Id -Force -ErrorAction SilentlyContinue }
    Stop-Job $serverJob -ErrorAction SilentlyContinue
    Remove-Job $serverJob -Force -ErrorAction SilentlyContinue
}

# 4. Extract the runtime cache.
$cache = Join-Path $repo "cache\vanilla"
Write-Host "[run_capture] extracting cache to $cache"
& (Join-Path $exe "mc-capture.exe") extract $capture --out $cache
Write-Host "[run_capture] done: capture=$capture cache=$cache"
