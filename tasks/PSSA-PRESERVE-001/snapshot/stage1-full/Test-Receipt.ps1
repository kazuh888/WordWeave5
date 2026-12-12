#Requires -Version 7.6.11
#Requires -PSEdition Core
# Local mutation tests of two definitions only. No collector or analyzer calls.
[CmdletBinding()]
param()
Set-StrictMode -Version 3.0
$ErrorActionPreference = 'Stop'
$tokens = $null
$errors = $null
$ast = [Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'Invoke-Series.ps1'), [ref]$tokens, [ref]$errors)
if ($errors.Count) { throw 'Supervisor parser' }
foreach ($name in 'Assert-SyntheticReceipt','Assert-SeriesTime') {
    $found = @($ast.FindAll({param($node)
        $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -ceq $name
    }, $true))
    if ($found.Count -ne 1) { throw 'Supervisor definition count' }
    . ([scriptblock]::Create($found[0].Extent.Text))
}
. (Join-Path $PSScriptRoot 'Gate.ps1')
$truth = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'expectations.json') -Raw | ConvertFrom-Json -AsHashtable
$expectedRow = $truth.cases[15]
if ($expectedRow.id -cne 'C16') { throw 'Case order' }
$stopAt = [DateTimeOffset]::Parse('2026-12-13T04:34:44+09:00')
$pins = @{}
foreach ($name in 'PSScriptAnalyzer.psm1','Microsoft.Windows.PowerShell.ScriptAnalyzer.dll','capture-binding.json','Invoke-PssaCapture.ps1','CAP-V-receipt.json') {
    $pins[(Join-Path $PSScriptRoot $name)] = 'fixture'
}
function New-BindingStub([string]$Name) {
    return @{path=Join-Path $PSScriptRoot $Name;sha256='fixture'}
}
$flags = @{}
foreach ($key in $truth.flagKeys) { $flags[$key] = $key -cne 'savedWithinDeadline' }
$counts = @{}
foreach ($key in $truth.countKeys) { $counts[$key] = 0 }
$sample = @{
    culture='ja-JP'; uiCulture='ja-JP'; failure=$null; fixtureCalls=1; testCalls=1; checksCalls=1
    module=@{version='1.25.0';fileVersion='1.25.0';assemblyVersion='1.25.0.0'
        path=Join-Path $PSScriptRoot 'PSScriptAnalyzer.psm1'
        engineDll=Join-Path $PSScriptRoot 'Microsoft.Windows.PowerShell.ScriptAnalyzer.dll'}
    original=@{id='C16';status='PASS';captureStatus='Complete';gateStatus='FAIL';flags=$flags;counts=$counts
        checkedKeys=@('gateStatus','saveCalls','savedWithinDeadline','clockTick','followup')}
    checks=@{status='PASS';actual=@{gateStatus='FAIL';saveCalls=0;savedWithinDeadline=$false;clockTick=30000;followup='NotRun'}}
    evidence=@{captureStatus='Complete';gateStatus='FAIL';flags=$flags;counts=$counts;resultCount=1;rawCount=0
        recordRefCount=0;saveCalls=0;tick=30000;linkCount=0;detailSource='Result';missing=@('limit')
        stateMissing=@('limit');saveOrder=@();overflow=$false;captureBroken=$false;finalized=$true
        binding=@{path=Join-Path $PSScriptRoot 'capture-binding.json';sha256='fixture'
            collector=New-BindingStub 'Invoke-PssaCapture.ps1';caller=New-BindingStub 'CAP-V-receipt.json'}
        followupBefore='PendingBinding';followup='NotRun'
        ledger=@{collectorCalls=1;assertionsCalls=0;captureResultSame=$true
            exits=@(@{stage='Collector';code=2},@{stage='Caller';code=2})}}
} | ConvertTo-Json -Compress -Depth 12
$controls = [ordered]@{
    Good = @({ }, '')
    Empty = @({ $r.evidence=@{} }, 'Receipt status captureStatus')
    WrongFlag = @({ $r.original.flags.moduleReady=$false }, 'Receipt mismatch moduleReady')
    LostLedger = @({ $r.evidence.ledger.collectorCalls=$null }, 'C16 ledger')
    NextStarted = @({ $r.evidence.ledger.assertionsCalls=[long]1 }, 'C16 ledger')
    ExitChanged = @({ $r.evidence.ledger.exits[1].code=[long]0 }, 'C16 exit')
    DifferentResult = @({ $r.evidence.ledger.captureResultSame=$false }, 'C16 ledger')
    TickChanged = @({ $r.evidence.tick=[long]29999 }, 'C16 ledger')
    CaseTime = @({ Assert-SeriesTime 5000 5000 }, 'CaseDeadline')
    TotalTime = @({ Assert-SeriesTime 30000 0 }, 'SeriesDeadline')
}
foreach ($pair in $controls.GetEnumerator()) {
    $r = $sample | ConvertFrom-Json -AsHashtable
    $actualError = ''
    try {
        & $pair.Value[0]
        Assert-SyntheticReceipt -Report $r -ExpectedRow $expectedRow
    } catch {
        if (Test-CmdletDenial $_) { exit 4 }
        $actualError = $_.Exception.Message
    }
    if ($actualError -cne $pair.Value[1]) { throw "Unexpected outcome $($pair.Key) $actualError" }
    "PASS $($pair.Key)"
}
