#Requires -Version 7.4
# Verifies NFR-03 idle zero-redraw: after settle, WorkspaceView::render must not
# run during the probe window (no cx.notify / repeating animations).
#
# Keep the window visible. Hidden windows can skip all frame presentations
# and report zero even with a two-second redraw loop.
# pwsh -File scripts/idle-redraw-smoke.ps1 -Seconds 10
# pwsh -File scripts/idle-redraw-smoke.ps1 -Binary target/release/termior.exe

param(
    [ValidateRange(1, 86400)]
    [int]$Seconds = 10,
    [string]$Binary
)

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if (-not $Binary) {
    Push-Location $root
    try {
        & cargo build --locked -p termior --quiet
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    } finally {
        Pop-Location
    }
    $Binary = Join-Path $root "target/debug/termior.exe"
}
$exe = (Resolve-Path -LiteralPath $Binary).Path
$run = Join-Path $root ("target/idle-redraw-" + [guid]::NewGuid().ToString("N"))
$workspace = (New-Item -ItemType Directory -Path (Join-Path $run "workspace") -Force).FullName
$data = (New-Item -ItemType Directory -Path (Join-Path $run "data")).FullName
$stderrFile = Join-Path $run "stderr.log"
$stdoutFile = Join-Path $run "stdout.log"

$timeoutMs = [Math]::Max(($Seconds + 20) * 1000, 60000)
Write-Host "Running $exe (timeout ${timeoutMs}ms)..."
$proc = Start-Process -FilePath $exe `
    -WorkingDirectory $workspace `
    -PassThru `
    -RedirectStandardOutput $stdoutFile `
    -RedirectStandardError $stderrFile `
    -Environment @{
        TERMIOR_WORKSPACE = $workspace
        TERMIOR_DATA_DIR = $data
        TERMIOR_IDLE_REDRAW_PROBE = "$Seconds"
        RUST_LOG = "error"
    }
$finished = $proc.WaitForExit($timeoutMs)
if (-not $finished) {
    Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
    Write-Error "idle-redraw smoke timed out"
}

$stdout = Get-Content $stdoutFile -Raw -ErrorAction SilentlyContinue
$stderr = Get-Content $stderrFile -Raw -ErrorAction SilentlyContinue

Write-Host "----- stdout -----"
Write-Host $stdout
Write-Host "----- stderr -----"
Write-Host $stderr

if ($proc.ExitCode -ne 0) { throw "idle-redraw smoke failed with exit code $($proc.ExitCode)" }
if ([string]::IsNullOrWhiteSpace($stdout) -or $stdout -notmatch "TERMIOR_IDLE_REDRAW_FRAMES=(\d+)") {
    Write-Error "missing TERMIOR_IDLE_REDRAW_FRAMES in stdout"
}
$frames = [int]$Matches[1]
if ($frames -ne 0) {
    Write-Error "idle redraw frames expected 0, got $frames (NFR-03)"
}

Write-Host "idle-redraw smoke passed (0 frames in ${Seconds}s)"
exit 0
