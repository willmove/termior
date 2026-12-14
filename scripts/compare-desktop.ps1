# Run in an interactive desktop session, without other foreground workloads.
# pwsh -File scripts/compare-desktop.ps1 -Baseline path/to/previous/termior.exe
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Baseline,
    [string]$Candidate = "target/release/termior.exe",
    [string]$Harness = "target/release/nfr-run.exe",
    [ValidateRange(1, 25)][int]$Pairs = 3,
    [ValidateRange(1, 1000)][int]$EchoSamples = 200
)
$ErrorActionPreference = 'Stop'
$runner = (Resolve-Path -LiteralPath $Harness).Path
$versions = [ordered]@{
    baseline = (Resolve-Path -LiteralPath $Baseline).Path
    candidate = (Resolve-Path -LiteralPath $Candidate).Path
}
$report = Join-Path $PSScriptRoot ("../target/desktop-comparison-" + [guid]::NewGuid().ToString('N'))
$report = (New-Item -ItemType Directory -Path $report).FullName
$metrics = 'cold_start_ms', 'rss_mib', 'fps', 'frame_p99_ms', 'echo_p99_ms'
$rows = @()
Write-Host "Saving per-run measurements in $report"
for ($pair = 1; $pair -le $Pairs; $pair++) {
    # Reverse the order on alternate pairs to reduce cold-cache and thermal bias.
    $order = @($versions.Keys)
    if ($pair % 2 -eq 0) { [array]::Reverse($order) }
    foreach ($name in $order) {
        $logPath = Join-Path $report "$pair-$name.log"
        $binary = $versions[$name]
        $timeout = 25 + [int][math]::Ceiling($EchoSamples * 0.1)
        $output = & $runner --binary $binary --runs 1 --dwell-secs $timeout --echo-samples $EchoSamples 2> $logPath
        if ($LASTEXITCODE -ne 0) { throw "Harness failed. See $logPath" }
        $row = $output | ConvertFrom-Json
        $log = Get-Content -Raw -LiteralPath $logPath
        if ($row.window_active -ne $true -or $log -notmatch "samples=$EchoSamples\b") {
            throw "Incomplete or background run. See $logPath"
        }
        foreach ($metric in $metrics) {
            if ($null -eq $row.$metric) { throw "Missing $metric in $logPath" }
        }
        $row | Add-Member -NotePropertyMembers @{version = $name; pair = $pair}
        $rows += $row
        $row | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$report/$pair-$name.json"
        Write-Host "$pair $name  first frame $($row.cold_start_ms) ms  echo p99 $($row.echo_p99_ms) ms"
    }
}
foreach ($name in $versions.Keys) {
    $group = @($rows | Where-Object { $_.version -eq $name })
    $summary = [ordered]@{ version = $name; bytes = (Get-Item -LiteralPath $versions[$name]).Length }
    foreach ($metric in $metrics) {
        $sorted = @($group | ForEach-Object { $_.$metric } | Sort-Object)
        $lo = [int][Math]::Floor(($sorted.Count - 1) / 2)
        $hi = [int][Math]::Floor($sorted.Count / 2)
        $summary[$metric] = [math]::Round(($sorted[$lo] + $sorted[$hi]) / 2, 3)
    }
    [pscustomobject]$summary
}
