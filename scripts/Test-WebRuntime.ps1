[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$taskRuntime = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\web\runtime'))
$taskTests = @(Get-ChildItem -LiteralPath $taskRuntime -Filter '*.test.mjs' -File | Sort-Object Name | ForEach-Object FullName)
& node --test @taskTests
if ($LASTEXITCODE -ne 0) { throw 'Menilla browser runtime contract failed.' }
& node (Join-Path $PSScriptRoot 'Test-WebWorkers.mjs')
if ($LASTEXITCODE -ne 0) { throw 'Menilla Worker backpressure/cancellation contract failed.' }
