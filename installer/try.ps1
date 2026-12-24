# Tries Leto's installer on the PC that runs this, which it changes: for the
# pipeline, whose runner is an administrator and gone after. Never on a PC
# that is used.
#
#   try.ps1 -Setup <leto-setup.exe> -Step install     installs it, then again
#                                                     over a Leto that runs
#   try.ps1 -Setup <leto-setup.exe> -Step update      has the installed Leto
#                                                     update itself, by its
#                                                     service and by hand
#   try.ps1 -Setup <leto-setup.exe> -Step uninstall   takes it away
param(
  [Parameter(Mandatory)] [string] $Setup,
  [Parameter(Mandatory)] [ValidateSet("install", "update", "uninstall")] [string] $Step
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

# Waits for the installer that Leto started, over an install whose log was
# taken away before: that log says "Done" at its end.
function Wait-ForUpdate([int] $Seconds) {
  $until = (Get-Date).AddSeconds($Seconds)
  while ((Get-Date) -lt $until) {
    # Not there until the installer runs, and maybe held while it does.
    $done = $false
    try { $done = (Get-Content "$folder\install.log") -contains "Done" } catch { }
    $runs = Get-Process | Where-Object { $_.Path -like "$folder\update\*" }
    if ($done -and -not $runs) { return $true }
    Start-Sleep 1
  }
  return $false
}

function Get-ServiceProcess {
  return (Get-CimInstance Win32_Service -Filter "Name='Leto'").ProcessId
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
} elseif ($Step -eq "update") {
  # A stand-in for GitHub, whose latest release is this same installer under
  # a version that never comes: Leto stays the one it was.
  $port = 28377
  $address = "http://127.0.0.1:$port"
  $name = "leto-99.0.0-windows-x86_64-setup.exe"
  $served = New-Item -ItemType Directory "$env:TEMP\leto-releases" -Force
  Copy-Item $Setup "$served\$name"
  @{
    tag_name = "v99.0.0"
    html_url = $address
    assets   = @(@{
        name                 = $name
        size                 = (Get-Item $Setup).Length
        state                = "uploaded"
        digest               = "sha256:" + (Get-FileHash $Setup -Algorithm SHA256).Hash.ToLower()
        browser_download_url = "$address/$name"
      })
  } | ConvertTo-Json -Depth 4 | Set-Content "$served\latest" -Encoding ascii
  $github = Start-Process python -ArgumentList "-m http.server $port --bind 127.0.0.1" -WorkingDirectory $served -PassThru -WindowStyle Hidden

  try {
    # Leto asks a few seconds after it starts, and then not for a long while:
    # the stand-in has to answer by then, and takes its time on a busy runner.
    $answers = $false
    $until = (Get-Date).AddSeconds(120)
    while (-not $answers -and (Get-Date) -lt $until) {
      try { $answers = (Invoke-WebRequest "$address/latest" -TimeoutSec 5).StatusCode -eq 200 } catch { Start-Sleep 1 }
    }
    Assert $answers "the stand-in for GitHub answers"
    Assert ((Invoke-Patiently "$folder\leto.exe" "--install-service --signed-in") -eq 0) "the service is set up again"
    # The host has the environment of the service, which has this one's.
    New-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Services\Leto" -Name Environment -PropertyType MultiString -Value @("LETO_UPDATES=$address") -Force | Out-Null
    Remove-Item "$folder\update" -Recurse -ErrorAction Ignore
    Remove-Item "$folder\install.log"
    Restart-Service Leto
    $before = Get-ServiceProcess

    # It waits until no device streamed for two minutes.
    Assert (Wait-ForUpdate 300) "the service updates Leto by itself"
    Assert-Installed
    $after = Get-ServiceProcess
    Assert ($after -ne $before) "the service started again after its own update"
    Assert ((Get-Content "$folder\update\tried") -eq "99.0.0") "the version it tried is kept"
    # The version did not come, and two minutes pass again.
    Start-Sleep 150
    Assert ((Get-ServiceProcess) -eq $after) "the same version is not installed over and over"

    # The person asks for it, without the service: Windows made this
    # program an administrator.
    Assert ((Invoke-Patiently "$folder\leto.exe" "--uninstall-service") -eq 0) "the service goes on its own"
    Remove-Item "$folder\update" -Recurse
    Remove-Item "$folder\install.log"
    $env:LETO_UPDATES = $address
    # The installer ends it on its way: what it ends with says nothing.
    $null = Invoke-Patiently "$folder\leto.exe" "--install-update"
    Assert (Wait-ForUpdate 120) "Leto updates itself as an administrator"
    Assert (Test-Path "$folder\leto.exe") "Leto is there after it"
    Assert (Test-Path "$folder\update\tried") "the update came from Leto"
    Assert ($null -eq (Get-Service Leto -ErrorAction Ignore)) "the service is not set up by an update"
    Select-String -Path "$folder\install.log" -Pattern "Opening Leto" | Write-Host
    Show-Logs
  } finally {
    Stop-Process $github -ErrorAction Ignore
    Remove-Item Env:\LETO_UPDATES -ErrorAction Ignore
  }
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
