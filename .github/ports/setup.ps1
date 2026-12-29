# Installs 3dy as a person would, opens it, updates it and removes it: setup.ps1 INSTALLER FILE.3mf
param($setup, $file); $ErrorActionPreference = 'Stop'
$at = "$env:LOCALAPPDATA\Programs\3dy"; $gone = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\io.github.celso_alexandre.threedy'
function Check($what, $is) { if ($is) { "ok   $what" } else { throw "did not hold: $what" } }
function Setup($program) { (Start-Process $program '/S' -PassThru -Wait).ExitCode }
function Count { @(Get-Process 3dy -ErrorAction SilentlyContinue).Count }
function Look { Get-Process 3dy -ErrorAction SilentlyContinue | % { Write-Host "running: $($_.Id) '$($_.MainWindowTitle)' answers: $($_.Responding) cpu: $($_.CPU)" }
  Add-Type -AssemblyName System.Windows.Forms, System.Drawing; $size = [Windows.Forms.Screen]::PrimaryScreen.Bounds.Size; $picture = [Drawing.Bitmap]::new($size.Width, $size.Height)
  [Drawing.Graphics]::FromImage($picture).CopyFromScreen(0, 0, 0, 0, $size); $picture.Save((Join-Path (Split-Path (Resolve-Path $setup)) 'setup-failed.png')) }
function Until($what, $test) { $w = [Diagnostics.Stopwatch]::StartNew(); while (-not (& $test)) { if ($w.Elapsed.TotalSeconds -gt 60) { try { Look } catch { Write-Host "no picture: $_" }; throw "never happened: $what" }; Start-Sleep -Milliseconds 200 }; "ok   $what" }
Check 'it installs' ((Setup $setup) -eq 0)
Check 'it says its version' ((Get-Item "$at\3dy.exe").VersionInfo.ProductVersion -eq (Get-ItemProperty $gone).DisplayVersion)
Start-Process "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\3dy.lnk"
Until 'it opens a window, with its helper' { (Count) -eq 2 -and (Get-Process 3dy -ErrorAction SilentlyContinue | ? MainWindowTitle -eq '3dy') }
$second = Start-Process "$at\3dy.exe" "`"$(Resolve-Path $file)`"" -PassThru; Check 'a second start hands its file over and ends' ($second.WaitForExit(40000) -and (Count) -eq 2)
Check 'an update asks to close it first' ((Setup $setup) -eq 2)
Start-Sleep 3 # closed within 1.5 s of a second start, 3dy opens again so that its file is not lost
Get-Process 3dy | ? { $_.MainWindowHandle -ne 0 } | % { $_.CloseMainWindow() | Out-Null }; Until 'nothing is left running' { (Count) -eq 0 }
Check 'an update installs' ((Setup $setup) -eq 0)
Start-Process "$at\uninstall.exe" '/S' -Wait; Until 'the program is gone' { -not (Test-Path $at) }
Get-ChildItem "$env:LOCALAPPDATA\Packages" -Filter 'io.github.celso*' | % { "left: $($_.Name)" }
Check 'nothing is left in the system' (-not (Test-Path $gone) -and -not (Test-Path 'HKCU:\Software\Classes\3dy.3mf') -and -not (Get-ChildItem "$env:LOCALAPPDATA\Packages" -Filter 'io.github.celso*'))
Check 'the settings of the person stay' (Test-Path "$env:LOCALAPPDATA\3dy")
