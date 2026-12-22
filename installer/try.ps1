# Tries Leto's installer on the PC that runs this, which it changes: for the
# pipeline, whose runner is an administrator and gone after. Never on a PC
# that is used.
#
#   try.ps1 -Setup <leto-setup.exe> -Step install     installs it, then again
#                                                     over a Leto that runs
#   try.ps1 -Setup <leto-setup.exe> -Step uninstall   takes it away
param(
  [Parameter(Mandatory)] [string] $Setup,
  [Parameter(Mandatory)] [ValidateSet("install", "uninstall")] [string] $Step
)
$ErrorActionPreference = "Stop"

$folder = "$env:ProgramFiles\Leto"
$data = "$env:ProgramData\Leto"

function Show-Logs {
  foreach ($log in @("$folder\install.log") + @(Get-ChildItem "$data\logs" -ErrorAction Ignore | ForEach-Object FullName)) {
    if (Test-Path $log) {
      Write-Host "--- $log"
      Get-Content $log | Write-Host
    }
  }
}

function Assert([bool] $Holds, [string] $What) {
  if (-not $Holds) {
    Show-Logs
    throw "Not so: $What"
  }
  Write-Host "ok: $What"
}

# Runs a program to its end, which may not take over five minutes.
function Invoke-Patiently([string] $Program, [string] $Arguments) {
  $started = Get-Date
  $process = Start-Process $Program -ArgumentList $Arguments -PassThru
  $null = $process.Handle
  if (-not $process.WaitForExit(300000)) {
    Get-Process | Sort-Object StartTime -ErrorAction Ignore | Select-Object -Last 15 | Out-Host
    Show-Logs
    throw "$Program $Arguments does not end"
  }
  Write-Host "$Program $Arguments ended with $($process.ExitCode) in $([int]((Get-Date) - $started).TotalSeconds) s"
  return $process.ExitCode
}

function Assert-Installed {
  foreach ($file in "leto.exe", "leto-cli.exe", "uninstall.exe", "LICENSE.txt", "dist\web\index.html") {
    Assert (Test-Path "$folder\$file") "$file is in $folder"
  }
  $service = Get-CimInstance Win32_Service -Filter "Name='Leto'"
  Assert ($null -ne $service) "the service is set up"
  Assert ($service.State -eq "Running") "the service runs"
  Assert ($service.StartMode -eq "Auto") "the service starts with Windows"
  Assert ($service.PathName -like "*$folder\leto.exe*--service*") "the service runs $folder\leto.exe"
  Assert (Test-Path "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Leto.lnk") "Leto is in the Start menu"
  Assert (Test-Path "HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Leto") "Windows lists Leto"
  Assert (Test-Path "$env:SystemRoot\System32\drivers\ViGEmBus.sys") "the driver of gamepads is there"
  $screens = @(Get-PnpDevice -Class Display | Where-Object { $_.HardwareID -contains "root\sudomaker\sudovda" })
  Assert ($screens.Count -eq 1) "the driver of virtual screens is there, once"
  Assert ($screens[0].Status -eq "OK") "the driver of virtual screens works"
}

$Setup = (Resolve-Path $Setup).Path
if ($Step -eq "install") {
  Assert ((Invoke-Patiently $Setup "/S") -eq 0) "it installs"
  Assert-Installed
  $owner = Get-Content "$data\owner"
  Assert ($owner -like "S-1-5-*") "the service has an owner"
  $screenLine = Select-String -Path "$folder\install.log" -Pattern "Virtual screen \(0\)" -Quiet
  Assert $screenLine "the driver of virtual screens was taken"

  # Leto runs from there when its update comes, and its service too.
  $running = Start-Process "$folder\leto-cli.exe" -ArgumentList "bridge" -PassThru -WindowStyle Hidden
  $before = (Get-CimInstance Win32_Service -Filter "Name='Leto'").ProcessId
  Remove-Item "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Leto.lnk"
  # Run from where Leto puts the installers it fetches.
  New-Item -ItemType Directory "$folder\update" -Force | Out-Null
  Copy-Item $Setup "$folder\update\leto-setup.exe"
  Assert ((Invoke-Patiently "$folder\update\leto-setup.exe" "/S /OPEN") -eq 0) "it updates"
  Assert $running.HasExited "the Leto that ran was ended"
  Assert-Installed
  Assert ((Get-CimInstance Win32_Service -Filter "Name='Leto'").ProcessId -ne $before) "the service started again"
  Assert ((Get-Content "$data\owner") -eq $owner) "the service keeps its owner"
  # A runner may show no desktop to open it on: said, not held to it.
  Select-String -Path "$folder\install.log" -Pattern "Opening Leto" | Write-Host
  Get-CimInstance Win32_Process -Filter "Name='leto.exe'" |
    ForEach-Object { "$($_.ProcessId) $($_.CommandLine) $((Invoke-CimMethod -InputObject $_ -MethodName GetOwner).User)" } | Write-Host

  # What was turned off stays off.
  Assert ((Invoke-Patiently "$folder\leto.exe" "--uninstall-service") -eq 0) "the service goes on its own"
  Assert (Test-Path "$folder\leto.exe") "Leto stays without its service"
  Assert ((Invoke-Patiently $Setup "/S") -eq 0) "it updates without the service"
  Assert ($null -eq (Get-Service Leto -ErrorAction Ignore)) "the service is not set up again"
  Show-Logs
} else {
  # With its folder named, the uninstaller runs from where it is, and can be
  # waited for.
  Assert ((Invoke-Patiently "$folder\leto.exe" "--install-service --signed-in") -eq 0) "the service is set up again"
  Copy-Item "$folder\uninstall.exe" "$env:TEMP\leto-uninstall.exe"
  Assert ((Invoke-Patiently "$env:TEMP\leto-uninstall.exe" "/S _?=$folder") -eq 0) "it goes away"
  Assert ($null -eq (Get-Service Leto -ErrorAction Ignore)) "the service is gone"
  Assert (-not (Test-Path $folder)) "$folder is gone"
  Assert (-not (Test-Path "HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Leto")) "Windows lists Leto no more"
  Assert (-not (Test-Path "HKLM:\Software\Leto")) "nothing is left in the registry"
}
