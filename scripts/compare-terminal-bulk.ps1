# Frontmost window benchmark. PulseHz adds Windows repaint requests without changing the display.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Baseline,
    [string]$Candidate = "target/release/termior.exe",
    [ValidateRange(1, 25)][int]$Pairs = 3,
    [ValidateSet(1, 2, 4)][int]$Panes = 1,
    [ValidateRange(0, 360)][int]$PulseHz = 0
)
$ErrorActionPreference = "Stop"
$versions = [ordered]@{
    baseline = (Resolve-Path -LiteralPath $Baseline).Path
    candidate = (Resolve-Path -LiteralPath $Candidate).Path
}
if ($PulseHz -and !$IsWindows) { throw "The repaint stress test requires Windows." }
if ($PulseHz -and !('TermiorPaintLoad' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;
public static class TermiorPaintLoad {
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint id);
    [DllImport("user32.dll")] static extern bool InvalidateRect(IntPtr window, IntPtr area, bool erase);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode)] static extern IntPtr CreateWaitableTimerExW(IntPtr attributes, string name, uint flags, uint access);
    [DllImport("kernel32.dll")] static extern bool SetWaitableTimer(IntPtr timer, ref long due, int period, IntPtr callback, IntPtr argument, bool resume);
    [DllImport("kernel32.dll")] static extern uint WaitForSingleObject(IntPtr handle, uint timeout);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);

    // Request paints on our own test window only. No mouse/keyboard input,
    // monitor changes or synchronous paint calls. Skip missed ticks.
    public static int Run(Process app, int hz) {
        IntPtr timer = CreateWaitableTimerExW(IntPtr.Zero, null, 2, 0x100002);
        if (timer == IntPtr.Zero) throw new InvalidOperationException("High resolution timer unavailable");
        int requests = 0;
        try {
            Stopwatch time = Stopwatch.StartNew();
            while (!app.HasExited && time.Elapsed.TotalSeconds < 35) {
                IntPtr window = app.MainWindowHandle;
                if (window == IntPtr.Zero) app.Refresh();
                uint pid;
                if (window != IntPtr.Zero && GetWindowThreadProcessId(window, out pid) != 0 &&
                    pid == app.Id && InvalidateRect(window, IntPtr.Zero, false)) requests++;
                double now = time.Elapsed.TotalSeconds;
                long due = -Math.Max(1L, (long)(((Math.Floor(now * hz) + 1) / hz - now) * 1e7));
                if (!SetWaitableTimer(timer, ref due, 0, IntPtr.Zero, IntPtr.Zero, false) ||
                    WaitForSingleObject(timer, 1500) != 0) throw new TimeoutException("Repaint scheduler");
            }
        } finally { CloseHandle(timer); }
        return requests;
    }
}
'@
}
$metrics = @('seconds','mib_s','fps','p99_ms','max_ms')
if ($Panes -gt 1) {
    $metrics += 'skew_ms','lead_mib','worst_gap_ms','worst_p99_ms'
}
$expectedBytes = $Panes * 50MB
$folder = Join-Path $PSScriptRoot ("../target/bulk-" + $PulseHz + "-p" + $Panes + "-" + [guid]::NewGuid().ToString("N"))
$folder = (New-Item -ItemType Directory -Path $folder).FullName
Write-Host "Measurements in $folder"
$rows = @()
foreach ($pair in 1..$Pairs) {
    $order = @($versions.Keys)
    if ($pair % 2 -eq 0) { [array]::Reverse($order) }
    foreach ($name in $order) {
        $dir = (New-Item -ItemType Directory -Path "$folder/$pair-$name").FullName
        $app = [System.Diagnostics.Process]::new()
        $info = $app.StartInfo
        $info.FileName = $versions[$name]
        $info.UseShellExecute = $false
        $info.WorkingDirectory = $dir
        $info.RedirectStandardOutput = $true
        $info.RedirectStandardError = $true
        $info.Environment['TERMIOR_NFR_MEASURE'] = '1'
        $info.Environment['TERMIOR_NFR_BULK'] = '1'
        $info.Environment['TERMIOR_NFR_PANES'] = [string]$Panes
        $info.Environment['TERMIOR_DATA_DIR'] = $dir
        $info.Environment['TERMIOR_WORKSPACE'] = $dir
        $info.Environment['RUST_LOG'] = 'warn'
        $null = $app.Start()
        try {
            $stdout = $app.StandardOutput.ReadToEndAsync()
            $stderr = $app.StandardError.ReadToEndAsync()
            $sent = if ($PulseHz) { [TermiorPaintLoad]::Run($app, $PulseHz) } else { 0 }
            if (!$app.WaitForExit(35000)) { throw "Timed out in $dir" }
            $out = $stdout.GetAwaiter().GetResult()
            $err = $stderr.GetAwaiter().GetResult()
            $out, $err | Set-Content "$dir/report.log"
            if ($app.ExitCode -or ($PulseHz -and !$sent)) { throw "Exit $($app.ExitCode), requests $sent in $dir" }
        } finally {
            if (!$app.HasExited) { $app.Kill() }
            $app.Dispose()
        }
        # Older probes may also see a final shutdown paint. Use the first
        # completed frame, which includes the last byte of the log.
        $line = $out -split "\r?\n" | Where-Object { $_ -like 'TERMIOR_NFR_BULK *' } | Select-Object -First 1
        if (!$line -or $line -notmatch 'active=true' -or $line -notmatch "\bbytes=$expectedBytes\b") {
            throw "Missing bytes or focus lost in $dir"
        }
        $row = [ordered]@{ pair = $pair; version = $name; panes = $Panes; pulse_hz = $PulseHz; requests = $sent }
        if ($Panes -gt 1) {
            $reports = @($out -split "\r?\n" | Where-Object { $_ -like 'TERMIOR_NFR_PANE *' })
            if ($reports.Count -ne $Panes -or $line -notmatch "\bpanes=$Panes\b") { throw "Missing pane report in $dir" }
            for ($index = 0; $index -lt $Panes; $index++) {
                if ($reports[$index] -notmatch "\bid=$index bytes=52428800\b") { throw "Incomplete pane $index in $dir" }
            }
            $row.pane_reports = $reports
        }
        foreach ($key in ($metrics + 'frames')) {
            if ($line -notmatch "\b$key=([0-9.]+)") { throw "Missing $key in $dir" }
            $row[$key] = [double]::Parse($Matches[1], [cultureinfo]::InvariantCulture)
        }
        $rows += [pscustomobject]$row
        $rows | ConvertTo-Json -Depth 4 | Set-Content "$folder/runs.json"
        Write-Host "$pair $name $line"
    }
}
foreach ($name in $versions.Keys) {
    $summary = [ordered]@{ version = $name; panes = $Panes; pulse_hz = $PulseHz }
    foreach ($key in $metrics) {
        $sorted = @($rows | Where-Object version -eq $name | ForEach-Object { $_.$key } | Sort-Object)
        $summary[$key] = ($sorted[[math]::Floor(($Pairs-1)/2)] + $sorted[[math]::Floor($Pairs/2)]) / 2
    }
    [pscustomobject]$summary
}
