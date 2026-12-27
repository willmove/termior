#Requires -Version 7.4
# Windows foreground comparison with an isolated profile per process.
# Pass -Baseline to compare real releases on either adapter. Without a
# baseline WARP compares legacy depth with the candidate's automatic mode.
[CmdletBinding()]
param(
    [string]$Candidate = "target/release/termior.exe",
    [string]$Baseline,
    [ValidateSet('WARP','Native')][string]$Adapter = 'WARP',
    [ValidateRange(1,25)][int]$Pairs = 3,
    [ValidateRange(1,1000)][int]$EchoSamples = 120,
    [ValidateSet('auto','incremental','incremental-depth','full')][string]$CandidateMode = 'auto',
    [switch]$TraceFrames,
    # The same executable, comparing the former one-shot input policy
    # with one additional fast paint for split cursor-hide responses.
    [switch]$CompareEcho,
    # Short launch smoke, reporting main-to-draw phases only.
    [switch]$StartupOnly,
    # For unattended diagnostics, keep non-visible runs in a separate report.
    [switch]$AllowBackground
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw "This probe needs a Windows desktop." }
if (!('TermiorRenderFocus' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class TermiorRenderFocus {
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    // PROCESS_MEMORY_COUNTERS_EX2. Older systems may only fill EX.
    [StructLayout(LayoutKind.Sequential)]
    struct Memory {
        public uint Size, Faults;
        public UIntPtr PeakWs, Ws, PeakPaged, Paged, PeakNonPaged, NonPaged,
                       PageFile, PeakPageFile, Private, PrivateWorkingSet;
        public ulong SharedCommit;
    }
    [DllImport("kernel32.dll")]
    static extern bool K32GetProcessMemoryInfo(IntPtr process, ref Memory info, uint size);
    public static double? PrivateResident(IntPtr handle) {
        var m = new Memory { Size = (uint)Marshal.SizeOf<Memory>() };
        if (!K32GetProcessMemoryInfo(handle, ref m, m.Size) || m.PrivateWorkingSet == UIntPtr.Zero) return null;
        return m.PrivateWorkingSet.ToUInt64() / 1048576.0;
    }
    [DllImport("kernel32.dll")]
    static extern bool QueryProcessCycleTime(IntPtr handle, out ulong cycles);
    public static ulong Cycles(IntPtr handle) {
        if (!QueryProcessCycleTime(handle, out var cycles)) throw new InvalidOperationException("QueryProcessCycleTime");
        return cycles;
    }
    public static bool IsForeground(int id) {
        uint pid;
        return GetWindowThreadProcessId(GetForegroundWindow(), out pid) != 0 && pid == id;
    }
}
'@
}
$candidateExe = (Resolve-Path -LiteralPath $Candidate).Path
if ($CandidateMode -ne 'auto' -and (!$Baseline -or $Adapter -ne 'Native')) {
    throw "Use -CandidateMode in a Native comparison with -Baseline."
}
if ($StartupOnly -and ($CompareEcho -or !$Baseline)) {
    throw "Use -StartupOnly with -Baseline and -Candidate."
}
if ($CompareEcho) {
    if ($Baseline) { throw "Use only -Candidate for -CompareEcho." }
    $binaries = [ordered]@{ firstOnly = $candidateExe; candidate = $candidateExe }
} elseif ($Adapter -eq 'WARP' -and !$Baseline) {
    $binaries = [ordered]@{ depth = $candidateExe; incremental = $candidateExe }
} else {
    if (!$Baseline) { throw "Native needs -Baseline pointing to a previous release." }
    $binaries = [ordered]@{ baseline = (Resolve-Path -LiteralPath $Baseline).Path; candidate = $candidateExe }
}
$folder = Join-Path $PSScriptRoot ("../target/render-" + $Adapter + "-" + [guid]::NewGuid().ToString("N"))
$folder = (New-Item -ItemType Directory -Path $folder).FullName
Write-Host "Renderer reports in $folder"

function Get-RenderMedian([double[]]$Values) {
    $sorted = @($Values | Sort-Object)
    $last = $sorted.Count - 1
    if ($last -lt 0) { throw "Missing renderer samples" }
    [Math]::Round(($sorted[[Math]::Floor($last / 2)] + $sorted[[Math]::Ceiling($last / 2)]) / 2, 3)
}

function Measure-RenderWindow($Mode, $Pair) {
    $dir = (New-Item -ItemType Directory -Path "$folder/$Pair-$Mode").FullName
    $app = [Diagnostics.Process]::new()
    $info = $app.StartInfo
    $info.FileName = $binaries[$Mode]
    $info.WorkingDirectory = $dir
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    foreach ($key in @($info.Environment.Keys)) {
        if ($key -like 'TERMIOR_NFR_*' -or $key -like 'TERMIOR_D3D11_*') {
            $null = $info.Environment.Remove($key)
        }
    }
    $info.Environment['TERMIOR_DATA_DIR'] = $dir
    $info.Environment['TERMIOR_WORKSPACE'] = $dir
    $info.Environment['TERMIOR_NFR_MEASURE'] = '1'
    $info.Environment['TERMIOR_NFR_ECHO_SAMPLES'] = "$EchoSamples"
    if ($Mode -eq 'firstOnly') { $info.Environment['TERMIOR_NFR_ECHO_FIRST_PACKET'] = '1' }
    $info.Environment['RUST_LOG'] = $TraceFrames ? 'gpui_renderer_d3d11=trace' : 'gpui_renderer_d3d11=info'
    if ($Adapter -eq 'WARP') {
        $info.Environment['TERMIOR_D3D11_WARP'] = '1'
        # Exercise adapter detection on the candidate, including DXGI flags.
        if ($Mode -eq 'depth') { $info.Environment['TERMIOR_D3D11_MODE'] = $Mode }
    }

    if ($Mode -eq 'candidate' -and $CandidateMode -ne 'auto') {
        $info.Environment['TERMIOR_D3D11_MODE'] = $CandidateMode
    }
    if ($StartupOnly) {
        $null = $info.Environment.Remove('TERMIOR_NFR_ECHO_SAMPLES')
        $info.Environment['TERMIOR_SMOKE_TEST'] = '1'
    }
    $firstFrame = $null
    $launch = [Diagnostics.Stopwatch]::StartNew()
    $null = $app.Start()
    try {
        $stderr = $app.StandardError.ReadToEndAsync()
        if ($StartupOnly) {
            $stdout = $app.StandardOutput.ReadToEndAsync()
            if (!$app.WaitForExit(20000)) { throw "Launch timeout in $dir" }
            $raw = $stdout.GetAwaiter().GetResult()
            $err = $stderr.GetAwaiter().GetResult()
            $raw, $err | Set-Content -LiteralPath "$dir/probe.log"
            if ($app.ExitCode -or $raw -notmatch 'TERMIOR_SMOKE_OK' -or
                ($Adapter -eq 'WARP' -and $err -notmatch 'Using WARP for D3D11')) {
                throw "Incomplete launch smoke in $dir/probe.log"
            }
            $row = [ordered]@{pair = $Pair; mode = $Mode}
            foreach ($phase in 'event_loop','before_window','window_created','window_ready','first_draw_callback') {
                if ($raw -notmatch "TERMIOR_NFR_PHASE $phase=([0-9.]+)") { throw "Missing $phase in $dir" }
                $row[$phase] = [double]$Matches[1]
            }
            return [pscustomobject]$row
        }
        $startup = [Collections.Generic.List[string]]::new()
        do {
            $line = $app.StandardOutput.ReadLineAsync().WaitAsync([TimeSpan]::FromSeconds(20)).GetAwaiter().GetResult()
            if ($null -eq $line) {
                throw "App exited during warm-up. $($stderr.GetAwaiter().GetResult())"
            }
            if ($line -eq 'TERMIOR_NFR_FIRST_FRAME') { $firstFrame = [Math]::Round($launch.Elapsed.TotalMilliseconds, 2) }
            $startup.Add($line)
        } until ($line -match 'TERMIOR_NFR_WARMUP_MS=')
        $samples = [Collections.Generic.List[object]]::new()
        # The app forces redraw for five seconds after warm-up. Measure
        # a four-second interval before process teardown starts.
        $app.Refresh()
        $cpu = $app.TotalProcessorTime.TotalMilliseconds
        $foreground = [TermiorRenderFocus]::IsForeground($app.Id)
        $clock = [Diagnostics.Stopwatch]::StartNew()
        while ($clock.ElapsedMilliseconds -lt 4000) {
            if ($app.WaitForExit(100)) { throw "Early exit during sampling in $dir" }
            if (![TermiorRenderFocus]::IsForeground($app.Id)) { $foreground = $false }
            $app.Refresh()
            $samples.Add([pscustomobject]@{
                elapsed_ms = $clock.Elapsed.TotalMilliseconds
                cpu_ms = $app.TotalProcessorTime.TotalMilliseconds - $cpu
                working_mib = $app.WorkingSet64 / 1MB
                private_mib = $app.PrivateMemorySize64 / 1MB
                private_ws_mib = [TermiorRenderFocus]::PrivateResident($app.Handle)
            })
        }
        # Read up to the synchronization point just before the echo
        # probe starts, then account for CPU over a fixed number of keys.
        $report = [Collections.Generic.List[string]]::new()
        do {
            $line = $app.StandardOutput.ReadLineAsync().WaitAsync([TimeSpan]::FromSeconds(20)).GetAwaiter().GetResult()
            if ($null -eq $line) { throw "No frame report in $dir" }
            $report.Add($line)
        } until ($line -match 'TERMIOR_NFR_WINDOW_ACTIVE=')
        $app.Refresh()
        # Win32 process times can have coarse granularity for short jobs.
        # Keep an independent cycle count, without converting it to time.
        $cycleStart = [TermiorRenderFocus]::Cycles($app.Handle)
        $echoStart = $app.TotalProcessorTime.TotalMilliseconds
        # The app reports its own focus state only up to the end of the
        # forced-redraw interval. Also sample during the separate PTY probe.
        if (![TermiorRenderFocus]::IsForeground($app.Id)) { $foreground = $false }
        $limit = [Diagnostics.Stopwatch]::StartNew()
        do {
            $read = $app.StandardOutput.ReadLineAsync()
            while (!$read.Wait(50)) {
                if ($limit.ElapsedMilliseconds -gt (20000 + 100 * $EchoSamples)) { throw "Timed out in $dir" }
                if (![TermiorRenderFocus]::IsForeground($app.Id)) { $foreground = $false }
            }
            $line = $read.GetAwaiter().GetResult()
            if ($null -eq $line) { break }
            $report.Add($line)
        } until ($line -match 'TERMIOR_NFR_ECHO_')
        $echoCpu = $app.TotalProcessorTime.TotalMilliseconds - $echoStart
        $echoCycles = [TermiorRenderFocus]::Cycles($app.Handle) - $cycleStart
        $output = $app.StandardOutput.ReadToEndAsync()
        if (!$app.WaitForExit(20000)) { throw "Timed out closing $dir" }
        $last = $samples[-1]
        $out = ($report -join [Environment]::NewLine) + [Environment]::NewLine + $output.GetAwaiter().GetResult()
        $err = $stderr.GetAwaiter().GetResult()
        ($startup.ToArray() + @($out, $err)) | Set-Content -LiteralPath "$dir/probe.log"
        $samples | Export-Csv -LiteralPath "$dir/samples.csv"
        if ($app.ExitCode -or (!$foreground -and !$AllowBackground) -or $out -notmatch 'TERMIOR_NFR_WINDOW_ACTIVE=1') {
            throw "Application failed or lost focus. See $dir"
        }
        if (!$foreground) { Write-Warning "Background measurement only. See $dir" }
        if ($Adapter -eq 'WARP' -and ($err -notmatch 'Using WARP for D3D11' -or $err -match 'Present1 failed' -or
            ($Mode -in 'candidate','incremental','firstOnly' -and $err -notmatch 'D3D11 Incremental, 2 swap buffers') -or
            ($Mode -eq 'depth' -and $err -notmatch 'D3D11 Legacy, 3 swap buffers'))) {
            throw "Unexpected renderer. See $dir/probe.log"
        }
        if ($out -notmatch 'TERMIOR_NFR_ECHO_P99_MS=([0-9.]+) samples=([0-9]+)' -or [int]$Matches[2] -ne $EchoSamples) {
            throw "Incomplete echo sample count in $dir/probe.log"
        }
        $echoP99 = [double]$Matches[1]
        $metrics = @{}
        foreach ($match in [regex]::Matches($out, '\b(\w+_p\d+_ms|io_samples|cell_samples|present_samples)=([0-9.]+)')) {
            $metrics[$match.Groups[1].Value] = [double]$match.Groups[2].Value
        }
        foreach ($match in [regex]::Matches(($startup -join "`n"), 'NFR_PHASE (\w+)=([0-9.]+)')) {
            $metrics[$match.Groups[1].Value] = [double]$match.Groups[2].Value
        }
        if ($CompareEcho -and ($metrics.present_samples -ne $EchoSamples -or $metrics.cell_samples -ne $EchoSamples)) {
            throw "Cannot compare submissions, incomplete cell or Present samples in $dir/probe.log"
        }
        if ($TraceFrames) {
            $hits = [regex]::Matches($err, 'D3D11 frame (Full|Region|Unchanged)') |
                Group-Object { $_.Groups[1].Value } | ForEach-Object { "$($_.Name)=$($_.Count)" }
            Write-Host "$Mode $($hits -join ' ')"
            if ($Mode -eq 'incremental' -and $err -notmatch 'D3D11 frame Region') {
                Write-Warning "No partial frame was observed. Check $dir/probe.log"
            }
        }
        if ($out -notmatch 'TERMIOR_NFR_FPS=([0-9.]+)') { throw "Missing FPS" }
        $fps = [double]$Matches[1]
        if ($out -notmatch 'TERMIOR_NFR_FRAME_P99_MS=([0-9.]+)') { throw "Missing frame times" }
        [pscustomobject]@{
            pair = $Pair
            mode = $Mode
            foreground = $foreground
            fps = $fps
            first_frame_ms = $firstFrame
            event_loop_ms = $metrics.event_loop
            draw_callback_ms = $metrics.first_draw_callback
            echo_p99_ms = $echoP99
            echo_p50_ms = $metrics.echo_p50_ms
            echo_p95_ms = $metrics.echo_p95_ms
            edit_p50_ms = $metrics.edit_p50_ms
            edit_p99_ms = $metrics.edit_p99_ms
            cell_samples = $metrics.cell_samples
            cell_p99_ms = $metrics.cell_p99_ms
            present_samples = $metrics.present_samples
            present_p50_ms = $metrics.present_p50_ms
            present_p95_ms = $metrics.present_p95_ms
            present_p99_ms = $metrics.present_p99_ms
            io_samples = $metrics.io_samples
            writer_p99_ms = $metrics.writer_p99_ms
            pty_p99_ms = $metrics.pty_p99_ms
            dispatch_p99_ms = $metrics.dispatch_p99_ms
            parse_p99_ms = $metrics.parse_p99_ms
            grid_p99_ms = $metrics.grid_p99_ms
            frame_wait_p99_ms = $metrics.frame_wait_p99_ms
            echo_mcycles_per_key = [Math]::Round($echoCycles / 1e6 / $EchoSamples, 3)
            echo_cpu_ms_per_key = [Math]::Round($echoCpu / $EchoSamples, 3)
            p99_ms = [double]$Matches[1]
            working_mib = Get-RenderMedian $samples.working_mib
            private_mib = Get-RenderMedian $samples.private_mib
            private_ws_mib = if ($null -ne $last.private_ws_mib) { Get-RenderMedian $samples.private_ws_mib }
            cpu_ms_per_second = [Math]::Round(1000 * $last.cpu_ms / $last.elapsed_ms, 2)
        }
    } finally {
        if (!$app.HasExited) { $app.Kill() }
        $app.Dispose()
    }
}

$rows = @()
foreach ($pair in 1..$Pairs) {
    $order = @($binaries.Keys)
    if ($pair % 2 -eq 0) { [array]::Reverse($order) }
    foreach ($mode in $order) {
        $row = Measure-RenderWindow $mode $pair
        if (!$StartupOnly -and $rows.Count -and $row.foreground -ne $rows[0].foreground) {
            throw "Foreground state changed across runs. Keep these measurements separate."
        }
        $rows += $row
        $rows | ConvertTo-Json | Set-Content -LiteralPath "$folder/runs.json"
        if ($StartupOnly) {
            Write-Host "$pair $mode draw callback at $($row.first_draw_callback) ms"
            continue
        }
        Write-Host "$pair $mode $($row.fps) fps $($row.working_mib) MiB $($row.cpu_ms_per_second) CPU ms/s"
    }
}
foreach ($mode in $binaries.Keys) {
    $group = @($rows | Where-Object mode -eq $mode)
    $summary = [ordered]@{ mode = $mode }
    if (!$StartupOnly) { $summary.foreground = $group[0].foreground }
    foreach ($metric in $group[0].PSObject.Properties.Name) {
        if ($metric -in 'pair','mode','foreground') { continue }
        $values = @($group | ForEach-Object { $_.$metric } | Where-Object { $null -ne $_ })
        if ($values.Count -eq $group.Count) { $summary[$metric] = Get-RenderMedian $values }
    }
    [pscustomobject]$summary
}
