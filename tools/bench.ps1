<#
Measures how long Glint takes from launch to a picture on screen, the way other viewers publish it:
the file is opened N times, the first (cold) run is dropped, and the median of the rest is reported.

    powershell -ExecutionPolicy Bypass -File bench.ps1 -Image C:\Photos\IMG_0001.jpg
    powershell -ExecutionPolicy Bypass -File bench.ps1 -Image C:\Photos\IMG_0001.jpg -Exe C:\Tools\glint.exe -Runs 21

Columns: window_ms  = the window exists and its first frame is being drawn
         preview_ms = a first (embedded preview) picture has been presented
         picture_ms = the full picture has been presented
         decode_ms  = time the decoder itself needed
All times count from the creation of the process, so loading the exe is included.
#>
param(
    [Parameter(Mandatory = $true)][string]$Image,
    [string]$Exe = (Join-Path $PSScriptRoot "glint.exe"),
    [int]$Runs = 21
)
if (-not (Test-Path $Exe)) { $Exe = Join-Path (Get-Location) "glint.exe" }
if (-not (Test-Path $Exe)) { Write-Error "glint.exe not found. Pass -Exe <path>."; exit 1 }
if (-not (Test-Path $Image)) { Write-Error "Image not found: $Image"; exit 1 }

$csv = Join-Path $env:TEMP ("glint-bench-{0}.csv" -f [guid]::NewGuid().ToString("N"))
$env:GLINT_BENCH = $csv
try {
    for ($i = 1; $i -le $Runs; $i++) {
        Start-Process -FilePath $Exe -ArgumentList ('"{0}"' -f $Image) -Wait
        Write-Progress -Activity "Benchmarking Glint" -Status "$i / $Runs" -PercentComplete (100 * $i / $Runs)
    }
} finally {
    Remove-Item Env:GLINT_BENCH -ErrorAction SilentlyContinue
}
if (-not (Test-Path $csv)) { Write-Error "No results were written. Did the picture open?"; exit 1 }

$rows = @(Import-Csv $csv)
Remove-Item $csv
if ($rows.Count -lt 2) { Write-Error "Not enough runs completed."; exit 1 }
$warm = $rows | Select-Object -Skip 1      # the first run pays for a cold file cache
function Median($values) {
    $sorted = @($values | ForEach-Object { [double]$_ } | Sort-Object)
    if ($sorted.Count -eq 0) { return [double]::NaN }
    $mid = [int][math]::Floor($sorted.Count / 2)
    if ($sorted.Count % 2) { $sorted[$mid] } else { ($sorted[$mid - 1] + $sorted[$mid]) / 2 }
}
$first = $rows[0]
"{0}  ({1} x {2}), {3} warm runs" -f $first.file, $first.width, $first.height, $warm.Count
"  window on screen : {0,7:N1} ms (median)" -f (Median ($warm | ForEach-Object window_ms))
"  first preview    : {0,7:N1} ms" -f (Median ($warm | ForEach-Object preview_ms))
"  full picture     : {0,7:N1} ms   <- launch-to-photo" -f (Median ($warm | ForEach-Object picture_ms))
"  decode alone     : {0,7:N1} ms" -f (Median ($warm | ForEach-Object decode_ms))
"  cold first run   : {0,7:N1} ms to the full picture" -f [double]$first.picture_ms
