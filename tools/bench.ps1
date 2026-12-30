<#
Measures how long Glint takes from launch to a picture on screen, the way other viewers publish it:
the file is opened N times, the first (cold) run is dropped, and the median of the rest is reported.

    powershell -ExecutionPolicy Bypass -File bench.ps1 -Image C:\Photos\IMG_0001.jpg
    powershell -ExecutionPolicy Bypass -File bench.ps1 -Image C:\Photos\IMG_0001.jpg -Exe C:\Tools\glint.exe -Runs 21
    powershell -ExecutionPolicy Bypass -File bench.ps1 -Image C:\Photos\IMG_0001.jpg -NoFirstFrame

All times count from the creation of the process, so loading the exe is included.

Glint draws the picture in a plain window first and starts its user interface behind it. "Photo on screen"
is the moment the desktop has shown that drawing. -NoFirstFrame switches the plain window off, so the
picture has to wait for the user interface, as it did up to version 0.6.

The first-frame window copies the layout of the last session, so run Glint once normally before measuring.
#>
param(
    [Parameter(Mandatory = $true)][string]$Image,
    [string]$Exe = (Join-Path $PSScriptRoot "glint.exe"),
    [int]$Runs = 21,
    [switch]$NoFirstFrame
)
if (-not (Test-Path $Exe)) { $Exe = Join-Path (Get-Location) "glint.exe" }
if (-not (Test-Path $Exe)) { Write-Error "glint.exe not found. Pass -Exe <path>."; exit 1 }
if (-not (Test-Path $Image)) { Write-Error "Image not found: $Image"; exit 1 }

$csv = Join-Path $env:TEMP ("glint-bench-{0}.csv" -f [guid]::NewGuid().ToString("N"))
$env:GLINT_BENCH = $csv
if ($NoFirstFrame) { $env:GLINT_NO_FIRST_FRAME = "1" }
try {
    for ($i = 1; $i -le $Runs; $i++) {
        Start-Process -FilePath $Exe -ArgumentList ('"{0}"' -f $Image) -Wait
        Write-Progress -Activity "Benchmarking Glint" -Status "$i / $Runs" -PercentComplete (100 * $i / $Runs)
    }
} finally {
    Remove-Item Env:GLINT_BENCH -ErrorAction SilentlyContinue
    Remove-Item Env:GLINT_NO_FIRST_FRAME -ErrorAction SilentlyContinue
}
if (-not (Test-Path $csv)) { Write-Error "No results were written. Did the picture open?"; exit 1 }

$rows = @(Import-Csv $csv)
Remove-Item $csv
if ($rows.Count -lt 2) { Write-Error "Not enough runs completed."; exit 1 }
$warm = @($rows | Select-Object -Skip 1)      # the first run pays for a cold file cache

# Median of one column over the warm runs; runs that did not reach that point are left out.
function Median($column) {
    $values = @($warm | ForEach-Object { $_.$column } | Where-Object { $_ -ne $null -and $_ -ne "" })
    $sorted = @($values | ForEach-Object { [double]$_ } | Sort-Object)
    if ($sorted.Count -eq 0) { return $null }
    $mid = [int][math]::Floor($sorted.Count / 2)
    if ($sorted.Count % 2) { $sorted[$mid] } else { ($sorted[$mid - 1] + $sorted[$mid]) / 2 }
}
function Line($label, $column, $note) {
    $value = Median $column
    if ($value -eq $null) { return }
    "  {0,-34}: {1,7:N1} ms{2}" -f $label, $value, $note
}

$first = $rows[0]
$mode = "first-frame window on"
if ($NoFirstFrame) { $mode = "first-frame window off" }
"{0}  ({1} x {2}), {3} warm runs, {4}" -f $first.file, $first.width, $first.height, $warm.Count, $mode
$early = Median "first_shown_ms"
if ($early -ne $null) {
    "  {0,-34}: {1,7:N1} ms   <- launch-to-photo" -f "photo on screen", $early
} else {
    "  {0,-34}: {1,7:N1} ms   <- launch-to-photo" -f "photo on screen", (Median "picture_ms")
}
"  where the time goes, counted from the start of the process:"
Line "  program loaded" "main_ms" ""
Line "  first-frame window up" "first_window_ms" ""
Line "  photo drawn in it" "first_photo_ms" ""
Line "  photo shown by the desktop" "first_shown_ms" ""
Line "  graphics ready" "graphics_ms" ""
Line "  app ready" "ready_ms" ""
Line "  first frame begins" "frame1_ms" ""
Line "  folder read" "listed_ms" ""
Line "  first frame on screen" "frame2_ms" ""
Line "  photo in the real window" "picture_ms" ""
Line "decode alone" "decode_ms" ""
$cold = $first.first_shown_ms
if ($cold -eq $null -or $cold -eq "") { $cold = $first.picture_ms }
"  {0,-34}: {1,7:N1} ms to the photo" -f "cold first run", [double]$cold
