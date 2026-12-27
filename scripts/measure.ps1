param(
    [string]$Exe = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\release\ghoghnoos.exe'),
    [ValidateRange(5,3600)][int]$Seconds = 30,
    [string]$Csv = (Join-Path (Split-Path -Parent $PSScriptRoot) 'performance.csv')
)
$ErrorActionPreference = 'Stop'
if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) { throw "Executable not found: $Exe" }
if (Get-Process ghoghnoos -ErrorAction SilentlyContinue) { throw 'Close existing Ghoghnoos instances first.' }
$exePath = (Resolve-Path -LiteralPath $Exe).Path
$process = Start-Process -FilePath $exePath -PassThru
$clock = [Diagnostics.Stopwatch]::StartNew()
$previousTime = 0.0
$previousCpu = 0.0
$rows = @()
Write-Host 'Use the app normally during the measurement. It will remain open afterward.'
for ($i = 0; $i -lt $Seconds; $i++) {
    Start-Sleep -Seconds 1
    $process.Refresh()
    if ($process.HasExited) { break }
    $now = $clock.Elapsed.TotalSeconds
    $cpu = $process.TotalProcessorTime.TotalSeconds
    $interval = $now - $previousTime
    $percent = if ($interval -gt 0) { 100 * ($cpu - $previousCpu) / $interval / [Environment]::ProcessorCount } else { 0 }
    $rows += [PSCustomObject]@{
        elapsed_s = [Math]::Round($now, 2)
        cpu_percent_total = [Math]::Round($percent, 2)
        working_set_mib = [Math]::Round($process.WorkingSet64 / 1MB, 2)
        private_mib = [Math]::Round($process.PrivateMemorySize64 / 1MB, 2)
        threads = $process.Threads.Count
    }
    $previousTime = $now
    $previousCpu = $cpu
}
if ($rows.Count -eq 0) { throw 'No samples collected; the application may have exited early.' }
$rows | Export-Csv -LiteralPath $Csv -NoTypeInformation -Encoding UTF8
$rows | Measure-Object -Property working_set_mib,private_mib,cpu_percent_total -Average -Maximum | Format-Table Property,Average,Maximum
Write-Host "Saved: $Csv"
