# Compares the Rust and the Electron app: startup time, memory and CPU.
#   measure.ps1 -Rust <exe> -RustData <dir> -Electron <exe> -ElectronData <dir> -Label <name> [-Starts 10] [-Rounds 3] [-Out file.jsonl]
# The data folders must already hold the same routers (mv-bench setup / electron-attach.mjs).
# Both apps run on a hidden desktop. Starts alternate; CPU and memory are measured with both apps
# running side by side, so other load on the PC affects them equally.
param([string]$Rust, [string]$RustData, [string]$Electron, [string]$ElectronData, [string]$Label, [int]$Starts = 10, [int]$Rounds = 3, [int]$Warmup = 30, [int]$Window = 60, [string]$Out)
$ErrorActionPreference = "Stop"
. "$PSScriptRoot\hidden.ps1"
$apps = @(@{ name = "rust"; exe = $Rust; data = $RustData }, @{ name = "electron"; exe = $Electron; data = $ElectronData })

function Clear-Logs($a) { $l = Join-Path $a.data "logs"; if (Test-Path $l) { Remove-Item -Recurse -Force $l } }
# Routers (of two) whose session log grew: proof that the app really was connected.
function Count-Live($a) { @(Get-ChildItem (Join-Path $a.data "logs") -Directory -ErrorAction SilentlyContinue | Where-Object { (Get-ChildItem $_.FullName -Filter *.jsonl -File | Measure-Object Length -Sum).Sum -gt 1000 }).Count }
function Write-Result($o) { $l = $o | ConvertTo-Json -Compress; $l; if ($Out) { [IO.File]::AppendAllText($Out, $l + "`n") } }

for ($i = 0; $i -lt $Starts; $i++) {
  $row = [ordered]@{ label = $Label; kind = "start"; round = $i }
  foreach ($a in $(if ($i % 2) { $apps[1], $apps[0] } else { $apps })) {
    $env:MIKROVIEWER_USER_DATA = $a.data; $id = 0
    $row[$a.name] = [math]::Round([Hidden]::TimeToWindow($a.exe, "", [ref]$id), 1)
    Start-Sleep -Milliseconds 1500; Stop-Tree $id; Start-Sleep -Milliseconds 700
  }
  Write-Result $row
}

$hz = [Hidden]::CyclesPerSecond()
for ($r = 0; $r -lt $Rounds; $r++) {
  foreach ($a in $apps) { Clear-Logs $a; $env:MIKROVIEWER_USER_DATA = $a.data; $a.id = [Hidden]::Start($a.exe, "") }
  Start-Sleep -Seconds $Warmup
  foreach ($a in $apps) { $a.tree = @(Get-Tree $a.id); $a.ws = @(); $a.pws = @(); $a.commit = @() }
  $sw = [Diagnostics.Stopwatch]::StartNew()
  foreach ($a in $apps) { $a.t0 = $sw.Elapsed.TotalSeconds; $a.c0 = @{}; foreach ($p in $a.tree) { $a.c0[[int]$p.ProcessId] = [Hidden]::Cycles($p.ProcessId) } }
  for ($s = 0; $s -lt $Window; $s += 10) {
    Start-Sleep -Seconds 10
    $perf = @{}; Get-CimInstance Win32_PerfRawData_PerfProc_Process -Property IDProcess, WorkingSetPrivate, WorkingSet, PrivateBytes | ForEach-Object { $perf[[int]$_.IDProcess] = $_ }
    foreach ($a in $apps) {
      $w = 0.0; $pw = 0.0; $c = 0.0
      foreach ($p in $a.tree) { $x = $perf[[int]$p.ProcessId]; if ($x) { $w += $x.WorkingSet; $pw += $x.WorkingSetPrivate; $c += $x.PrivateBytes } }
      $a.ws += $w; $a.pws += $pw; $a.commit += $c
    }
  }
  foreach ($a in $apps) {
    $cycles = 0.0; foreach ($p in $a.tree) { $cycles += [double][Hidden]::Cycles($p.ProcessId) - [double]$a.c0[[int]$p.ProcessId] }
    $secs = $sw.Elapsed.TotalSeconds - $a.t0
    $avg = { param($v) [math]::Round(($v | Measure-Object -Average).Average / 1MB, 1) }
    $now = @(Get-Tree $a.id)
    Write-Result ([ordered]@{ label = $Label; kind = "run"; round = $r; app = $a.name; cpuPctOfOneCore = [math]::Round($cycles / $hz / $secs * 100, 2)
      privateWorkingSetMB = (& $avg $a.pws); workingSetMB = (& $avg $a.ws); commitMB = (& $avg $a.commit)
      processes = $a.tree.Count; processesAtEnd = $now.Count; liveRouters = (Count-Live $a) })
  }
  foreach ($a in $apps) { Stop-Tree $a.id }
  Start-Sleep 2
}
