# Launch an isolated GPUI desktop, exercise the main window and child
# settings window, and export the platform-rendered scenes as PNG files.
# Run with PowerShell 7 from a Visual Studio Developer shell.
param([switch]$SkipBuild, [switch]$LongLine, [ValidateRange(0,1000000)][int]$Cycles=0, [string]$Binary = 'target/debug/termior.exe')
$ErrorActionPreference = "Stop"
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
Push-Location -LiteralPath $root
try {
    if (-not $SkipBuild) {
        cargo build --locked -p termior --features visual-smoke
        if ($LASTEXITCODE -ne 0) { throw 'Could not build Termior with visual-smoke' }
    }
    $name = 'visual-' + [guid]::NewGuid().ToString('N').Substring(0, 8)
    $out = (New-Item -ItemType Directory -Path (Join-Path $root "target/$name")).FullName
    $profileDir = (New-Item -ItemType Directory -Path (Join-Path $out 'profile')).FullName
    $project = (New-Item -ItemType Directory -Path (Join-Path $out 'project')).FullName
    New-Item -ItemType Directory -Path (Join-Path $project 'src') | Out-Null
    @{language='zh-CN'; appearance='dark'; automatic_updates=$false} |
        ConvertTo-Json | Set-Content -LiteralPath (Join-Path $profileDir 'Termior-settings.json') -Encoding utf8NoBOM
    $line = "pub fn value() -> usize { 123456789 } // payload" + [Environment]::NewLine
    if ($LongLine) { $line = "x" * 65536 + [Environment]::NewLine }
    [IO.File]::WriteAllText((Join-Path $project 'demo.rs'), $line * [math]::Ceiling(5MB / $line.Length))
    Set-Content -LiteralPath (Join-Path $project 'README.md') -Value '# 示例项目' -Encoding utf8NoBOM
    Copy-Item -LiteralPath (Join-Path $root 'assets/icons/png/256x256.png') -Destination (Join-Path $project 'sample.png')
    git -C $project init -q -b main
    if ($LASTEXITCODE -ne 0) { throw 'Could not create temporary repository' }
    $stdout = Join-Path $out 'stdout.log'
    $stderr = Join-Path $out 'stderr.log'
    $start = [Diagnostics.ProcessStartInfo]::new((Resolve-Path -LiteralPath $Binary).Path)
    $start.WorkingDirectory = $project
    $start.UseShellExecute = $false
    $start.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    foreach ($key in @($start.Environment.Keys)) {
        if ($key -like 'TERMIOR_*') { $null = $start.Environment.Remove($key) }
    }
    $start.Environment['TERMIOR_VISUAL_CYCLES'] = [string]$Cycles
    $start.Environment['TERMIOR_WORKSPACE'] = $project
    $start.Environment['TERMIOR_VISUAL_SMOKE'] = $out
    $start.Environment['TERMIOR_DATA_DIR'] = $profileDir
    $process = [Diagnostics.Process]::Start($start)
    $outputTask = $process.StandardOutput.ReadToEndAsync()
    $errorTask = $process.StandardError.ReadToEndAsync()
    $timeout = if ($LongLine) { 480000 } else { 150000 }
    $timeout += 100 * $Cycles
    if (-not $process.WaitForExit($timeout)) {
        $process.Kill($true)
        throw "Termior did not finish within $timeout ms. See $out"
    }
    $outputTask.Result | Set-Content -LiteralPath $stdout
    $errorTask.Result | Set-Content -LiteralPath $stderr
    $outputTask.Result
    if ($process.ExitCode -ne 0 -or $outputTask.Result -notmatch 'DRAW_P95_MS=[\d.]+ rev=(\d+)\.\.(\d+)') {
        throw "Native window or benchmark failed. See $stderr"
    }
    if (([int]$Matches[2] - [int]$Matches[1]) -ne 1000) { throw 'Editor lost input' }
    if ($outputTask.Result -notmatch "TERMIOR_TAB_CYCLES=$Cycles\b") { throw 'Tab cycle check failed' }
    if ($outputTask.Result -notmatch 'TERMIOR_LAYOUT_REOPEN_OK') { throw "Layout restore failed. See $stderr" }
    foreach ($page in 'start','split','narrow','edited','palette','image','settings','terminal','models','about') {
        if ((Get-Item -LiteralPath (Join-Path $out "$page.png")).Length -lt 1024) {
            throw "Invalid capture for $page"
        }
    }
    Write-Output "TERMIOR_VISUAL_SMOKE_OK $out"
} finally {
    Pop-Location
}
