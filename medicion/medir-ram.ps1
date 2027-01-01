# Mide FortuneBrowser.exe y su árbol de procesos WebView2/sing-box.
# Ejemplo: powershell -ExecutionPolicy Bypass -File .\medir-ram.ps1 -Escenario "WhatsApp con chat" -Muestras 20 -Intervalo 3
param(
  [string]$Escenario = "sin nombre",
  [int]$Muestras = 12,
  [int]$Intervalo = 3,
  [int]$EsperaInicial = 10
)
$ErrorActionPreference = 'Stop'
if ($Muestras -lt 1 -or $Intervalo -lt 1) { throw 'Muestras e Intervalo deben ser mayores que cero.' }
Start-Sleep -Seconds $EsperaInicial
$out = Join-Path $PSScriptRoot 'resultados.csv'
$rows = New-Object System.Collections.Generic.List[object]

for ($sample = 1; $sample -le $Muestras; $sample++) {
  $all = @(Get-CimInstance Win32_Process)
  $roots = @($all | Where-Object { $_.Name -ieq 'FortuneBrowser.exe' } | ForEach-Object { [int]$_.ProcessId })
  if (-not $roots) { Write-Host 'Fortune Browser no esta abierto.'; exit 1 }

  $ids = [System.Collections.Generic.HashSet[int]]::new()
  foreach ($id in $roots) { [void]$ids.Add($id) }
  $changed = $true
  while ($changed) {
    $changed = $false
    foreach ($proc in $all) {
      if ($ids.Contains([int]$proc.ParentProcessId) -and $ids.Add([int]$proc.ProcessId)) { $changed = $true }
    }
  }
  $perf = @(Get-CimInstance Win32_PerfFormattedData_PerfProc_Process | Where-Object { $ids.Contains([int]$_.IDProcess) })
  $private = [double](($perf | Measure-Object -Property WorkingSetPrivate -Sum).Sum)
  $bytes = [double](($perf | Measure-Object -Property PrivateBytes -Sum).Sum)
  $cpu = [double](($perf | Measure-Object -Property PercentProcessorTime -Sum).Sum)
  $rootPerf = @($perf | Where-Object { $roots -contains [int]$_.IDProcess })
  $row = [pscustomobject]@{
    Fecha = Get-Date -Format 'yyyy-MM-ddTHH:mm:ss'
    Escenario = $Escenario
    Muestra = $sample
    Procesos = $perf.Count
    PrincipalMB = [math]::Round((($rootPerf | Measure-Object -Property WorkingSetPrivate -Sum).Sum) / 1MB, 1)
    AuxiliaresMB = [math]::Round(($private - (($rootPerf | Measure-Object -Property WorkingSetPrivate -Sum).Sum)) / 1MB, 1)
    TotalWorkingSetPrivadoMB = [math]::Round($private / 1MB, 1)
    TotalPrivateBytesMB = [math]::Round($bytes / 1MB, 1)
    CPUPercentSuma = [math]::Round($cpu, 1)
    SingBox = [bool]($perf | Where-Object { $_.Name -match 'sing-box' })
  }
  $rows.Add($row)
  $row | Export-Csv -Append -NoTypeInformation -Encoding UTF8 -Path $out
  Write-Host ("{0}/{1}  RAM privada: {2} MB  Commit privado: {3} MB  Procesos: {4}  CPU suma: {5}%" -f $sample,$Muestras,$row.TotalWorkingSetPrivadoMB,$row.TotalPrivateBytesMB,$row.Procesos,$row.CPUPercentSuma)
  if ($sample -lt $Muestras) { Start-Sleep -Seconds $Intervalo }
}
$values = @($rows | ForEach-Object { [double]$_.TotalWorkingSetPrivadoMB } | Sort-Object)
$avg = ($values | Measure-Object -Average).Average
$mid = [int][math]::Floor($values.Count / 2)
$median = if ($values.Count % 2) { $values[$mid] } else { ($values[$mid - 1] + $values[$mid]) / 2 }
$max = ($values | Measure-Object -Maximum).Maximum
$p95Index = [math]::Min($values.Count-1,[math]::Ceiling($values.Count*0.95)-1)
Write-Host ''
Write-Host ("Resumen {0}: media {1:N1} MB · mediana {2:N1} MB · máximo {3:N1} MB · p95 {4:N1} MB" -f $Escenario,$avg,$median,$max,$values[$p95Index])
Write-Host "CSV: $out"
