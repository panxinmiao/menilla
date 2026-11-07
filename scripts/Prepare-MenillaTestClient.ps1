[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Data,
    [Parameter(Mandatory = $true)][string]$Destination
)
$ErrorActionPreference = 'Stop'
$testData = (Resolve-Path -LiteralPath $Data).ProviderPath
if (-not (Test-Path -LiteralPath $testData -PathType Container)) { throw 'Data must be an existing directory.' }
$testInstall = Split-Path -Parent $testData
$testRoot = [IO.Path]::GetFullPath($Destination)
if ($testRoot.Equals($testInstall, [StringComparison]::OrdinalIgnoreCase) -or
    $testRoot.StartsWith($testInstall.TrimEnd([char]'\') + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'The test directory must be outside the original installation.'
}
function Assert-PhysicalAncestry([string]$Path) {
    $testAncestor = $Path
    while ($testAncestor) {
        if (Test-Path -LiteralPath $testAncestor) {
            $testItem = Get-Item -LiteralPath $testAncestor -Force
            if ($testItem.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw "Use physical source and destination paths; linked ancestor: $testAncestor"
            }
        }
        $testParent = [IO.Directory]::GetParent($testAncestor)
        $testAncestor = if ($testParent) { $testParent.FullName } else { $null }
    }
}
Assert-PhysicalAncestry $testData
Assert-PhysicalAncestry $testRoot
$testTemplate = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'test-client\notice.html'))
$testDocuments = [ordered]@{
    'eula.html' = '客户端确认流程测试'
    'tos.html' = '服务说明窗口测试'
    'scan.html' = '运行提示窗口测试'
    'contest.html' = '附加提示窗口测试'
}
$testUtf8 = New-Object Text.UTF8Encoding($false)
New-Item -ItemType Directory -Path $testRoot -Force | Out-Null
foreach ($testName in $testDocuments.Keys) {
    $testPath = Join-Path $testRoot $testName
    $testBody = $testTemplate.Replace('{{NOTICE_TITLE}}', $testDocuments[$testName])
    if (Test-Path -LiteralPath $testPath) {
        if ([IO.File]::ReadAllText($testPath) -ne $testBody) { throw "Preserve existing document: $testPath" }
    } else {
        [IO.File]::WriteAllText($testPath, $testBody, $testUtf8)
    }
}
$testLink = Join-Path $testRoot 'Data'
if (Test-Path -LiteralPath $testLink) {
    $testExisting = Get-Item -LiteralPath $testLink -Force
    if ($testExisting.LinkType -ne 'Junction' -or
        -not ([string]$testExisting.Target).Equals($testData, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Preserve existing Data entry: $testLink"
    }
} else {
    New-Item -ItemType Junction -Path $testLink -Target $testData | Out-Null
}
[pscustomobject]@{ TestClient = $testRoot; Data = $testLink; OriginalData = $testData; Documents = @($testDocuments.Keys) }
