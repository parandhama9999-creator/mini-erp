# Installs the last release, updates it with a new installer, starts the window and uninstalls again.
# The data must survive every step. Only for a throwaway PC, such as a GitHub build machine:
# a silent install closes any open Mini ERP, so this refuses to run where Mini ERP is in use.
param(
    [Parameter(Mandatory)][string]$Last,
    [Parameter(Mandatory)][string]$New,
    [Parameter(Mandatory)][string]$Version
)
$ErrorActionPreference = 'Stop'
$app = "$env:LOCALAPPDATA\Mini ERP"
$data = "$env:APPDATA\com.minierp.desktop"
if ((Test-Path $app) -or (Test-Path $data)) { throw 'Mini ERP is already used on this PC.' }

function Invoke-Silent([string]$File) {
    $p = Start-Process $File -ArgumentList '/S' -Wait -PassThru
    if ($p.ExitCode) { throw "$File ended with code $($p.ExitCode)" }
}

# The data file is made by the first request from the screens or just before it,
# so its appearance shows that the program starts on a clean PC.
function Start-Once {
    $p = Start-Process "$app\erp-app.exe" -PassThru
    for ($i = 0; $i -lt 120 -and -not $p.HasExited -and -not (Test-Path "$data\erp.db"); $i++) { Start-Sleep -Milliseconds 500 }
    Start-Sleep -Seconds 3
    if ($p.HasExited) { throw "The program closed with code $($p.ExitCode)" }
    if (-not (Test-Path "$data\erp.db")) { throw 'The screens did not load' }
    Stop-Process -Id $p.Id
    $p.WaitForExit()
}

function Get-DataState { (Get-ChildItem $data -Recurse -File | Get-FileHash | ForEach-Object { "$($_.Hash) $($_.Path)" }) -join "`n" }

Invoke-Silent $Last
Start-Once
$before = Get-DataState
"installed and started: $((Get-Item "$app\erp-app.exe").VersionInfo.ProductVersion)"

Invoke-Silent $New
$now = (Get-Item "$app\erp-app.exe").VersionInfo.ProductVersion
if ($now -ne $Version) { throw "Version $now is installed, not $Version" }
if ((Get-DataState) -ne $before) { throw 'The update changed the data' }
"updated to $now, data unchanged"

Remove-Item $data -Recurse -Force
Start-Once
$before = Get-DataState
'started with no data yet'

Invoke-Silent "$app\uninstall.exe"
if (Test-Path "$app\erp-app.exe") { throw 'The program is still there after uninstalling' }
if ((Get-DataState) -ne $before) { throw 'Uninstalling changed the data' }
'uninstalled, data unchanged'
