param([string]$Program = "bambu/bambu-studio.exe", [string]$Cube = ".github/ports/cube.3mf")
if (-not (Test-Path $Cube)) { throw "no cube at $Cube" }
$ErrorActionPreference = "Continue"
Remove-Item -Recurse -Force out -ErrorAction SilentlyContinue
$out = (New-Item -ItemType Directory out).FullName
$cube = (Resolve-Path $Cube).Path
$program = (Resolve-Path $Program).Path
$clock = [Diagnostics.Stopwatch]::StartNew()
$run = Start-Process $program -ArgumentList "--debug", "2", "--outputdir", $out, "--slice", "1", "--export-3mf", "sliced.gcode.3mf", $cube -PassThru -RedirectStandardOutput log.txt -RedirectStandardError errors.txt
$null = $run.Handle
if (-not $run.WaitForExit(120000)) { "still running after 120 s"; $run.Kill() }
"exit 0x{0:X8} after {1:n1} s" -f $run.ExitCode, $clock.Elapsed.TotalSeconds
Get-Content log.txt, errors.txt -Tail 6
Get-ChildItem out | Format-Table Name, Length
if (Test-Path out/result.json) { (Get-Content out/result.json -Raw).Substring(0, 300) }
if (-not (Test-Path out/plate_1.gcode)) { exit 1 }
