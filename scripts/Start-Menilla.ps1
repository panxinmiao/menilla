[CmdletBinding()]
param(
    [ValidateSet('Myth')][string]$Backend = 'Myth',
    [string]$Data = '',
    [string]$Map = 'Azeroth',
    [string]$At = '',
    [string]$Eye = '',
    [string]$Look = '0,-28.64789',
    [ValidateRange(0,1439)][int]$Minute = 720,
    [ValidateRange(0,2)][int]$Radius = 0,
    [string]$Weather = '',
    [switch]$HideUi,
    [switch]$UiProbe,
    [switch]$Fullscreen,
    [switch]$NoVsync,
    [ValidatePattern('^\d+x\d+$')][string]$Size = '1440x900',
    [ValidateRange(0,600)][double]$Check = 0,
    [switch]$Silent
)
$ErrorActionPreference = 'Stop'
$menillaRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$workspaceRoot = $menillaRoot
$menillaPackage = 'menilla-worldview'
$menillaExe = Join-Path $workspaceRoot "target\release\$menillaPackage.exe"
if (-not (Test-Path -LiteralPath $menillaExe -PathType Leaf)) { throw "Run scripts/Build-Menilla.ps1 -Backend $Backend first." }
if (-not $Data) { $Data = $env:WOW_DATA }
if (-not $Data -or -not (Test-Path -LiteralPath $Data)) { throw 'Pass -Data with your read-only WoW Data directory or MPQ.' }
$menillaDataPath = [IO.Path]::GetFullPath($Data)
$menillaCheckSeconds = $Check.ToString([Globalization.CultureInfo]::InvariantCulture)
$menillaArguments = @()
$menillaArguments = @('--data', ('"' + $menillaDataPath + '"'), '--map', $Map, '--size', $Size)
if ($At) { $menillaArguments += @('--at', $At) }
if ($Eye) { $menillaArguments += @('--eye', $Eye, '--look', $Look) }
$menillaArguments += @('--minute', "$Minute", '--radius', "$Radius")
if ($Weather) { $menillaArguments += @('--weather', ('"' + $Weather + '"')) }
if ($HideUi) { $menillaArguments += '--hide-ui' }
if ($UiProbe) { $menillaArguments += '--ui-probe' }
if ($Fullscreen) { $menillaArguments += '--fullscreen' }
if ($NoVsync) { $menillaArguments += '--no-vsync' }
if ($Silent) { $menillaArguments += '--silent' }
if ($Check -gt 0) { $menillaArguments += @('--check', $menillaCheckSeconds) }
$menillaLogs = Join-Path $menillaRoot 'out\runs'
New-Item -ItemType Directory -Force -Path $menillaLogs | Out-Null
$menillaStamp = "$Backend-$(Get-Date -Format 'yyyyMMdd-HHmmss-fff')"
# An interactive viewer: its window is the requested work surface.
$menillaStartParameters = @{
    FilePath = $menillaExe
    WorkingDirectory = $workspaceRoot
    WindowStyle = 'Normal'
    PassThru = $true
    RedirectStandardOutput = Join-Path $menillaLogs "$menillaStamp.stdout.log"
    RedirectStandardError = Join-Path $menillaLogs "$menillaStamp.stderr.log"
}
if ($menillaArguments.Count) { $menillaStartParameters.ArgumentList = $menillaArguments }
$menillaProcess = Start-Process @menillaStartParameters
Write-Output "$Backend viewer PID: $($menillaProcess.Id)"
