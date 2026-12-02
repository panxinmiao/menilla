[CmdletBinding()]
param(
    [ValidateSet('Myth')][string]$Backend = 'Myth',
    [string]$BuildCache = '',
    [string]$CargoHome = '',
    [ValidateRange(1,16)][int]$Jobs = 4
)
$ErrorActionPreference = 'Stop'
$menillaRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$workspaceRoot = $menillaRoot
$menillaPackage = 'menilla-worldview'
if (-not $BuildCache) { $BuildCache = Join-Path $workspaceRoot 'target' }
$BuildCache = [IO.Path]::GetFullPath($BuildCache)
$menillaPreviousCargoHome = $env:CARGO_HOME
try {
    if ($CargoHome) { $env:CARGO_HOME = [IO.Path]::GetFullPath($CargoHome) }
    Push-Location $workspaceRoot
    try {
        cargo build --release --locked -j $Jobs -p $menillaPackage --bin $menillaPackage --target-dir $BuildCache
        if ($LASTEXITCODE -ne 0) { throw "$Backend viewer build failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
    $menillaBinary = Join-Path $BuildCache "release\$menillaPackage.exe"
    $menillaOutput = Join-Path $workspaceRoot 'target\release'
    New-Item -ItemType Directory -Force -Path $menillaOutput | Out-Null
    $menillaDestination = Join-Path $menillaOutput "$menillaPackage.exe"
    if ($menillaBinary -ne $menillaDestination) { Copy-Item -LiteralPath $menillaBinary -Destination $menillaDestination }
    Get-FileHash -LiteralPath $menillaDestination -Algorithm SHA256
} finally { $env:CARGO_HOME = $menillaPreviousCargoHome }
