#Requires -Version 7.6.11
#Requires -PSEdition Core
Set-StrictMode -Version 3.0
$ErrorActionPreference = 'Stop'

$source = Join-Path $PSScriptRoot 'Invoke-Analysis.ps1'
$tokens = $null
$parseErrors = $null
$ast = [Management.Automation.Language.Parser]::ParseFile($source, [ref]$tokens, [ref]$parseErrors)
if ($parseErrors.Count -ne 0) { throw 'B00 Invoke-Analysis parse failed' }
$needed = @('Assert-Analysis', 'Assert-AnalysisTime', 'Stop-AnalysisOnDenial',
    'Add-AnalysisFailure', 'Test-AnalysisBudget', 'Get-AnalysisRawLength',
    'Read-AnalysisText', 'ConvertTo-AnalysisDiagnostic', 'Receive-AnalysisRecord')
$definitions = @($ast.EndBlock.Statements | Where-Object {
    $_ -is [Management.Automation.Language.FunctionDefinitionAst] -and $_.Name -cin $needed
})
foreach ($name in $needed) {
    if (@($definitions | Where-Object { $_.Name -ceq $name }).Count -ne 1) {
        throw "B00 missing or duplicate function: $name"
    }
}
# Only function definitions are evaluated. Invoke-Analysis top-level remains untouched.
. ([scriptblock]::Create(($definitions.Extent.Text -join [Environment]::NewLine)))
. (Join-Path $PSScriptRoot 'Denial.ps1')
. (Join-Path $PSScriptRoot 'Add.ps1')

$manifest = '@@MODULE_WIN@@\PSScriptAnalyzer.psd1'
$null = Import-Module -Name $manifest -RequiredVersion 1.25.0 -ErrorAction Stop
if ($null -eq ('Microsoft.Windows.PowerShell.ScriptAnalyzer.Generic.DiagnosticRecord' -as [type])) {
    throw 'B00 fixed PSSA type unavailable'
}
$script:utf8 = [Text.UTF8Encoding]::new($false, $true)
$script:frequency = [Diagnostics.Stopwatch]::Frequency
$script:denialLoaded = $true
$script:accessDenied = $false
$script:denialInspectionFailure = $null
$script:evProjectionCache = [Collections.Generic.Dictionary[object,object]]::new(
    [Collections.Generic.ReferenceEqualityComparer]::Instance)

function Assert-Budget([bool]$Condition, [string]$Id, [string]$Detail) {
    if (-not $Condition) { throw "$Id $Detail" }
}

function New-BudgetState([string]$Id, [int]$RecordLimit = 256) {
    $targetPath = Join-Path ([IO.Path]::GetTempPath()) 'budget-input.psm1'
    $OutputRoot = Join-Path ([IO.Path]::GetTempPath()) 'budget-output-unused'
    $frequency = [Diagnostics.Stopwatch]::Frequency
    $inputStartTick = [Diagnostics.Stopwatch]::GetTimestamp()
    $CollectionStartTick = $inputStartTick
    $script:InputTick = $inputStartTick
    $script:BatchTick = $inputStartTick
    $now = { [Diagnostics.Stopwatch]::GetTimestamp() }
    $state = $null
    $seedSource = $script:utf8.GetString([IO.File]::ReadAllBytes((Join-Path $PSScriptRoot 'seed.txt')))
    . ([scriptblock]::Create($seedSource))
    Assert-Budget ($state -is [hashtable]) 'B00' 'seed did not initialize state'
    $state.recordLimit = $RecordLimit
    $state.rawLimit = [int]2097152
    $state.failureLimit = [int]65536
    $state.context = @{
        runId = 'budget-memory'; caseId = $Id; mode = 'Base'; pid = [int]$PID
        sha256 = ('A' * 64); parameters = @{}; parser = @()
        version = $PSVersionTable.PSVersion.ToString(); edition = $PSVersionTable.PSEdition
        modulePath = $targetPath; moduleVersion = '1.25.0'; r2 = 'NotApplicable'
        recordLimit = $RecordLimit; rawLimit = $state.rawLimit; failureLimit = $state.failureLimit
    }
    $state.rawBytes = [long](Get-AnalysisRawLength $state)
    return $state
}

function Get-ExpectedSnapshot([hashtable]$State, [object]$Record, [string]$Origin) {
    return @{
        seq = [int]($State.records.Count + 1); origin = $Origin
        type = $Record.GetType().FullName; kind = 'Auxiliary'
        fields = @{ text = $Record.ToString() }
    }
}

function Get-ExpectedRawLength([hashtable]$State, [hashtable]$Next) {
    $document = @{
        schemaVersion = 2; context = $State.context; targetPath = $State.targetPath
        records = @($State.records.ToArray()) + @($Next)
        links = $State.links.ToArray(); overflow = $false; truncation = $false
        missing = $State.missing.ToArray()
    }
    $json = ConvertTo-Json -InputObject $document -Depth 12 -Compress -WarningAction Stop 3>$null
    return [Text.UTF8Encoding]::new($false, $true).GetByteCount($json)
}

function Set-ExactRawLimit([hashtable]$State, [hashtable]$Next, [int]$UnderBy) {
    for ($attempt = 0; $attempt -lt 10; $attempt++) {
        $nextLimit = [int]((Get-ExpectedRawLength $State $Next) - $UnderBy)
        if ($State.rawLimit -eq $nextLimit) {
            $State.rawBytes = [long](Get-AnalysisRawLength $State)
            return
        }
        $State.rawLimit = $nextLimit
        $State.context.rawLimit = $nextLimit
    }
    throw 'B00 raw limit length did not converge'
}

function Invoke-BudgetFailure([hashtable]$State, [string]$Origin, [object]$Record, [string]$Id) {
    $failure = $null
    try { Receive-AnalysisRecord -State $State -Origin $Origin -Record $Record }
    catch { $failure = $_ }
    Assert-Budget ($null -ne $failure) $Id 'expected receive failure'
    Assert-Budget ($failure.Exception -is [InvalidOperationException]) $Id 'unexpected failure type'
    Assert-Budget ($State.captureBroken -and -not $State.flags.captureComplete -and
        $State.missing.Count -gt 0 -and $null -ne $State.primaryError) $Id 'failure evidence absent'
    return $failure
}

function Assert-Prefix([hashtable]$State, [object[]]$Expected, [string]$Id) {
    Assert-Budget ($State.records.Count -eq $Expected.Count) $Id 'snapshot prefix count'
    for ($i = 0; $i -lt $Expected.Count; $i++) {
        $entry = $State.records[$i]
        Assert-Budget ($entry.seq -eq $i + 1 -and $entry.origin -ceq $Expected[$i].origin -and
            $entry.kind -ceq $Expected[$i].kind -and $entry.type -ceq $Expected[$i].record.GetType().FullName) $Id 'snapshot prefix identity'
        Assert-Budget ([object]::ReferenceEquals($State.recordRefs[$i], $Expected[$i].record)) $Id 'raw reference changed'
    }
}

# Pure numeric boundaries remain independent of the capture route.
Assert-Budget (Test-AnalysisBudget 0 0 0 0) 'B00' 'zero boundary'
Assert-Budget (Test-AnalysisBudget 256 256 2097152 2097152) 'B00' 'maximum boundary'
Assert-Budget (-not (Test-AnalysisBudget 257 256 0 2097152)) 'B00' 'record overflow accepted'
Assert-Budget (-not (Test-AnalysisBudget 1 256 2097153 2097152)) 'B00' 'byte overflow accepted'
Assert-Budget (-not (Test-AnalysisBudget -1 256 0 2097152)) 'B00' 'negative count accepted'

# B01: three distinct real stream records arrive in order.
$b01 = New-BudgetState 'B01'
$b01Records = @(
    [Management.Automation.VerboseRecord]::new('memory verbose'),
    [Management.Automation.DebugRecord]::new('memory debug'),
    [Management.Automation.InformationRecord]::new('memory information', 'budget')
)
foreach ($record in $b01Records) { Receive-AnalysisRecord -State $b01 -Origin Pipeline -Record $record }
Assert-Prefix $b01 @(
    @{ record = $b01Records[0]; origin = 'Pipeline'; kind = 'Auxiliary' },
    @{ record = $b01Records[1]; origin = 'Pipeline'; kind = 'Auxiliary' },
    @{ record = $b01Records[2]; origin = 'Pipeline'; kind = 'Auxiliary' }
) 'B01'
for ($i = 0; $i -lt 3; $i++) {
    Assert-Budget ($b01.records[$i].fields.text -ceq $b01Records[$i].ToString()) 'B01' 'auxiliary text'
}
Assert-Budget ($b01.counts.auxiliary -eq 3 -and $b01.counts.ordinary -eq 0 -and
    $b01.counts.engineOccurrences -eq 0 -and $b01.counts.signal -eq 0 -and
    $b01.counts.unknown -eq 0 -and $b01.links.Count -eq 0 -and
    $b01.missing.Count -eq 0 -and -not $b01.captureBroken) 'B01' 'normal counts or status'
Assert-Budget ($b01.rawBytes -eq (Get-AnalysisRawLength $b01)) 'B01' 'raw length drift'

# B02: the third occurrence is rejected against the inherited remaining count.
$b02 = New-BudgetState 'B02' 2
$b02Records = @(
    [Management.Automation.VerboseRecord]::new('one'),
    [Management.Automation.DebugRecord]::new('two'),
    [Management.Automation.InformationRecord]::new('three', 'budget')
)
Receive-AnalysisRecord $b02 Pipeline $b02Records[0]
Receive-AnalysisRecord $b02 Pipeline $b02Records[1]
$b02Bytes = $b02.rawBytes
$null = Invoke-BudgetFailure $b02 Pipeline $b02Records[2] 'B02'
Assert-Prefix $b02 @(
    @{ record = $b02Records[0]; origin = 'Pipeline'; kind = 'Auxiliary' },
    @{ record = $b02Records[1]; origin = 'Pipeline'; kind = 'Auxiliary' }
) 'B02'
Assert-Budget ($b02.overflow -and $b02.rawBytes -eq $b02Bytes -and
    $b02.recordRefs.Count -eq 2 -and $b02.counts.auxiliary -eq 2 -and
    $b02.missing[0] -match 'next seq=3') 'B02' 'count boundary preservation'

# B03: independently serialized schema 2 bytes fit exactly.
$b03 = New-BudgetState 'B03'
$b03Record = [Management.Automation.VerboseRecord]::new('UTF-8 境界')
$b03Next = Get-ExpectedSnapshot $b03 $b03Record 'Pipeline'
Set-ExactRawLimit $b03 $b03Next 0
$b03Length = Get-ExpectedRawLength $b03 $b03Next
Assert-Budget ($b03Length -eq $b03.rawLimit -and $b03.rawBytes -le $b03.rawLimit) 'B03' 'fixture boundary'
Receive-AnalysisRecord $b03 Pipeline $b03Record
Assert-Prefix $b03 @(@{ record = $b03Record; origin = 'Pipeline'; kind = 'Auxiliary' }) 'B03'
Assert-Budget ($b03.rawBytes -eq $b03Length -and -not $b03.overflow -and
    $b03.missing.Count -eq 0) 'B03' 'exact bytes rejected'

# B04: one extra UTF-8 byte cannot replace the accepted prefix.
$b04 = New-BudgetState 'B04'
$b04First = [Management.Automation.VerboseRecord]::new('prefix')
$b04Second = [Management.Automation.DebugRecord]::new('next UTF-8 あ')
Receive-AnalysisRecord $b04 Pipeline $b04First
$b04Prefix = $b04.records[0]
$b04Next = Get-ExpectedSnapshot $b04 $b04Second 'Pipeline'
Set-ExactRawLimit $b04 $b04Next 1
$b04Bytes = $b04.rawBytes
$b04Length = Get-ExpectedRawLength $b04 $b04Next
Assert-Budget ($b04Length -eq $b04.rawLimit + 1 -and $b04Bytes -le $b04.rawLimit) 'B04' 'fixture boundary'
$null = Invoke-BudgetFailure $b04 Pipeline $b04Second 'B04'
Assert-Prefix $b04 @(@{ record = $b04First; origin = 'Pipeline'; kind = 'Auxiliary' }) 'B04'
Assert-Budget ([object]::ReferenceEquals($b04.records[0], $b04Prefix) -and
    [object]::ReferenceEquals($b04.recordRefs[1], $b04Second) -and
    $b04.recordRefs.Count -eq 2 -and $b04.rawBytes -eq $b04Bytes -and
    $b04.counts.auxiliary -eq 1 -and $b04.overflow -and
    $b04.missing[0] -match 'next seq=2') 'B04' 'byte boundary preservation'

# B05: UTF-16 scalar limit is inclusive; rejected projection keeps its reference.
$b05Good = New-BudgetState 'B05-good'
$b05Text = 'x' * 8192
$b05Record = [Management.Automation.VerboseRecord]::new($b05Text)
Receive-AnalysisRecord $b05Good Pipeline $b05Record
Assert-Budget ($b05Good.records.Count -eq 1 -and $b05Good.records[0].fields.text.Length -eq 8192 -and
    $b05Good.missing.Count -eq 0 -and -not $b05Good.truncation) 'B05' '8192 rejected'
$b05Bad = New-BudgetState 'B05-bad'
$b05RecordBad = [Management.Automation.VerboseRecord]::new(('x' * 8193))
$null = Invoke-BudgetFailure $b05Bad Pipeline $b05RecordBad 'B05'
Assert-Budget ($b05Bad.records.Count -eq 0 -and $b05Bad.recordRefs.Count -eq 1 -and
    [object]::ReferenceEquals($b05Bad.recordRefs[0], $b05RecordBad) -and
    $b05Bad.truncation -and $b05Bad.counts.auxiliary -eq 0 -and
    $b05Bad.missing[0] -match 'Projection/limit/deadline') 'B05' '8193 evidence lost'

# B06: ErrorVariable and Catch share the same remaining occurrence budget.
$b06 = New-BudgetState 'B06' 1
$b06First = [Management.Automation.ErrorRecord]::new(
    [InvalidOperationException]::new('first'), 'BudgetFirst',
    [Management.Automation.ErrorCategory]::InvalidOperation, $null)
$b06Second = [Management.Automation.ErrorRecord]::new(
    [InvalidOperationException]::new('second'), 'BudgetSecond',
    [Management.Automation.ErrorCategory]::InvalidOperation, $null)
Receive-AnalysisRecord $b06 ErrorVariable $b06First
$b06Bytes = $b06.rawBytes
$null = Invoke-BudgetFailure $b06 Catch $b06Second 'B06'
Assert-Prefix $b06 @(@{ record = $b06First; origin = 'ErrorVariable'; kind = 'Engine' }) 'B06'
Assert-Budget ($b06.overflow -and $b06.recordRefs.Count -eq 1 -and
    $b06.rawBytes -eq $b06Bytes -and $b06.counts.engineOccurrences -eq 1 -and
    [object]::ReferenceEquals($b06.primaryError, $b06First) -and
    [object]::ReferenceEquals($b06.secondaryErrors[0], $b06Second) -and
    $b06.missing[0] -match 'origin=Catch') 'B06' 'origin budget or first error changed'

@('B01','B02','B03','B04','B05','B06') | ForEach-Object { "$_ PASS" }
