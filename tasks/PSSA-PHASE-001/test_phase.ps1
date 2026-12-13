[CmdletBinding()]
param([string]$PartialWriter, [string]$SourceFile)

Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'

function Require([bool]$Condition, [string]$Reason) {
    if (-not $Condition) { throw [InvalidOperationException]::new($Reason) }
}
function Stop-RealDenial($ErrorValue) {
    if ($ErrorValue -is [Management.Automation.ErrorRecord]) {
        if ($ErrorValue.CategoryInfo.Category -eq 'PermissionDenied') { exit 4 }
        $ErrorValue = $ErrorValue.Exception
    }
    while ($ErrorValue -is [Exception]) {
        if ($ErrorValue -is [UnauthorizedAccessException] -or
            $ErrorValue -is [Security.SecurityException] -or $ErrorValue.HResult -eq -2147024891 -or
            ($ErrorValue -is [ComponentModel.Win32Exception] -and $ErrorValue.NativeErrorCode -eq 5)) { exit 4 }
        $ErrorValue = $ErrorValue.InnerException
    }
}
function Definition([string]$Name) {
    $found = @($script:tree.FindAll({
        param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $Name
    }, $true))
    Require ($found.Count -eq 1) "one definition of $Name"
    $found[0]
}
function Reject([scriptblock]$Action) {
    try { & $Action }
    catch { Stop-RealDenial $_; return }
    throw 'Expected synthetic operation to fail'
}

class TestPhaseStream : IO.MemoryStream {
    [int] $Writes = 0
    [int] $Flushes = 0
    [string] $Fault = ''
    [void] Write([byte[]]$buffer, [int]$offset, [int]$length) {
        $this.Writes += 1
        if ($this.Fault -ceq 'write') { throw [IO.IOException]::new('Synthetic write failure') }
        if ($length -ne 9) { throw 'Wrong record length' }
        ([IO.MemoryStream]$this).Write($buffer, $offset, $length)
    }
    [void] Flush() {
        $this.Flushes += 1
        if ($this.Fault -ceq 'flush') { throw [IO.IOException]::new('Synthetic flush failure') }
        ([IO.MemoryStream]$this).Flush()
    }
}
function Reset-Writer([IO.Stream]$Stream) {
    $script:phaseStream = $Stream
    $script:phaseMode = 'Base'
    $script:phaseCount = 0
    $script:phaseTick = 0L
    $script:phaseFault = $false
    $script:phaseIds = [Collections.Generic.List[byte]]::new()
}
$baseOrder = @(1,17,18,19,20,21,22,2,3,4,5,6,7,8,9,23,24,10,11,12,13,14,15,16)
$passOrder = @(1) + @(6..16)
function Write-Pass([string]$Mode, [int[]]$Order) {
    $script:phaseMode = $Mode
    foreach ($local in $Order) {
        Write-AnalysisPhase $local (1001L + $script:phaseCount)
    }
}
function Test-MemoryWriter {
    foreach ($CaseId in 'CollectorCopy', 'AssertionsCopy') {
        $stream = [TestPhaseStream]::new()
        Reset-Writer $stream
        foreach ($mode in 'Base', 'Help', 'Reserved') {
            $order = if ($mode -ceq 'Base') { $baseOrder } else { $passOrder }
            Write-Pass $mode $order
            Assert-AnalysisPhaseComplete $mode
            Require ($stream.Length -eq 9 * $script:phaseCount -and
                $stream.Flushes -eq $script:phaseCount -and $stream.Writes -eq $script:phaseCount) 'write and flush per point'
        }
        $bytes = $stream.ToArray()
        Require ($bytes.Length -eq 432) '48 records'
        foreach ($id in 1..48) {
            $offset = ($id - 1) * 9
            Require ($bytes[$offset] -eq $id -and [BitConverter]::ToInt64($bytes,$offset+1) -eq 1000L+$id) 'ID/tick mapping'
        }
        $stream.Dispose()
    }
    foreach ($bad in 'write', 'flush', 'skip', 'deadline', 'backwards') {
        $stream = [TestPhaseStream]::new()
        Reset-Writer $stream
        Write-AnalysisPhase 1 1001
        switch ($bad) {
            'skip' { Reject { Write-AnalysisPhase 18 1002 } }
            'deadline' { Reject { Write-AnalysisPhase 17 10000 } }
            'backwards' { Reject { Write-AnalysisPhase 17 1000 } }
            default { $stream.Fault = $bad; Reject { Write-AnalysisPhase 17 1002 } }
        }
        Require ($script:phaseFault -and $script:phaseCount -eq 1) "fault is sticky: $bad"
        $writes = $stream.Writes
        $stream.Fault = ''
        Reject { Write-AnalysisPhase 17 1003 }
        Reject { Assert-AnalysisPhaseComplete Base }
        Require ($script:phaseCount -eq 1 -and $stream.Writes -eq $writes) 'no retry, receipt or later point'
        $stream.Dispose()
    }
}
function Test-Capture {
    # Exercise the actual pipeline wrapper with just the external cmdlet replaced.
    $node = Definition 'Invoke-AnalysisCapture'
    $returnedMarks = @($node.FindAll({param($n)
        $n -is [Management.Automation.Language.CommandAst] -and
        $n.Extent.Text -match '^Write-AnalysisPhase\s+12\s'},$true))
    $recovery = @($node.FindAll({param($n)
        $n -is [Management.Automation.Language.ForEachStatementAst] -and
        $n.Condition.Extent.Text -ceq '$engineRecords'},$true))
    Require ($returnedMarks.Count -eq 1 -and $recovery.Count -eq 1 -and
        $returnedMarks[0].Extent.EndOffset -lt $recovery[0].Extent.StartOffset) 'flush normal return before diagnostic recovery'
    $allowed = @('Invoke-ScriptAnalyzer','ForEach-Object','Write-AnalysisPhase','Receive-AnalysisRecord',
                 'Stop-AnalysisOnDenial','Add-AnalysisFailure')
    foreach ($cmd in $node.FindAll({param($n) $n -is [Management.Automation.Language.CommandAst]},$true)) {
        Require ($cmd.GetCommandName() -cin $allowed) 'unexpected capture command'
    }
    . ([scriptblock]::Create($node.Extent.Text))
    function Stop-AnalysisOnDenial($e) { Stop-RealDenial $e }
    function Receive-AnalysisRecord { param($State,$Origin,$Record) }
    function Invoke-ScriptAnalyzer {
        if ($script:pipelineFails) { throw 'Synthetic analysis interruption' }
        'synthetic ordinary diagnostic'
    }
    function Write-AnalysisPhase([byte]$LocalId,[long]$Tick) { $marks.Add($LocalId) }
    foreach ($mode in 'Base','Help','Reserved') {
        foreach ($fail in $false,$true) {
            $script:pipelineFails = $fail
            $script:phaseMode = $mode
            $script:phaseFault = $false
            $script:accessDenied = $false
            $script:denialInspectionFailure = $null
            $script:intervals = @{}
            $marks = [Collections.Generic.List[int]]::new()
            $state = @{flags=@{invokeReturned=$false};captureBroken=$false;overflow=$false;truncation=$false}
            Invoke-AnalysisCapture $state @{}
            $expect = if ($fail) { '11' } else { '11,12' }
            Require (($marks -join ',') -ceq $expect -and $state.flags.invokeReturned -eq (-not $fail)) "normal return in $mode"
        }
    }
}

function Ordered([string]$Body,[string[]]$Terms) {
    $offset = 0
    foreach ($term in $Terms) {
        $next = $Body.IndexOf($term,$offset,[StringComparison]::Ordinal)
        Require ($next -ge $offset) "missing/out-of-order site: $term"
        $offset = $next + $term.Length
    }
}
function Test-PhaseSites {
    $pass = (Definition 'Invoke-SerialPass').Extent.Text
    Ordered $pass @('Manifest SHA256 mismatch','Write-AnalysisPhase 18 ',
        'Assert-AnalysisFile $utilityDll','Write-AnalysisPhase 19 ','Import-Module -Name $utilityPath',
        'Write-AnalysisPhase 20 ','Assert-JsonIdentity $utilityPath','Write-AnalysisPhase 21 ',
        '$config = ConvertFrom-Json','Write-AnalysisPhase 22 ','Manifest shape or mode',
        'Write-AnalysisPhase 2 ','Initialize-Management $config','Write-AnalysisPhase 5 ',
        'Write-AnalysisPhase 6 ','Assert-AnalysisBindings $config','Write-AnalysisPhase 7 ',
        'Write-AnalysisPhase 8 ','::ParseFile(','Parser rejected input','Write-AnalysisPhase 9 ',
        'Analyzer already loaded','Write-AnalysisPhase 23 ','Import-Module -Name $moduleManifest',
        'Write-AnalysisPhase 24 ','Analyzer command or engine mismatch','Write-AnalysisPhase 10 ',
        'Assert-AnalysisFile $targetPath','Invoke-AnalysisCapture $state','Write-AnalysisPhase 13 ',
        'Assert-AnalysisBindings $config','Write-AnalysisPhase 14 ','Assert-AnalysisTime',
        '$state.flags.postBindingsMatched = $true','Write-AnalysisPhase 15 ','Complete-PssaCapture -State',
        '$afterSaveTick =','Write-AnalysisPhase 16 ','Assert-AnalysisPhaseComplete','[Console]::Out.WriteLine')
    Ordered (Definition 'Initialize-Management').Extent.Text @('Write-AnalysisPhase 3 ',
        'Microsoft.PowerShell.Core\Import-Module @parameters','Write-AnalysisPhase 4 ','Get-LoadedManagement')
    Ordered $text @('$phasePath =',
        'Write-AnalysisPhase 1 $serialEntryTick','Write-AnalysisPhase 17 ',
        'Get-SerialContinuation @permitArgs','Write-AnalysisPhase 1 $entry')
    $markers = @($script:tree.FindAll({param($n)
        $n -is [Management.Automation.Language.CommandAst] -and $n.GetCommandName() -ceq 'Write-AnalysisPhase'
    },$true))
    Require ($markers.Count -eq 25) '24 local sites with two distinct entries'
    foreach ($id in 1..24) {
        $hits = @($markers | Where-Object { $_.CommandElements[1].Extent.Text -ceq [string]$id })
        Require ($hits.Count -eq $(if ($id -eq 1) { 2 } else { 1 })) "site multiplicity for $id"
        foreach ($site in $hits) {
            $ancestor = $site.Parent
            $guards = [Collections.Generic.List[string]]::new()
            while ($null -ne $ancestor) {
                Require ($ancestor -isnot [Management.Automation.Language.CatchClauseAst]) 'no fabricated catch point'
                if ($ancestor -is [Management.Automation.Language.IfStatementAst]) {
                    foreach ($clause in $ancestor.Clauses) {
                        if ($clause.Item2.Extent.StartOffset -le $site.Extent.StartOffset -and
                            $clause.Item2.Extent.EndOffset -ge $site.Extent.EndOffset) {
                            $guards.Add($clause.Item1.Extent.Text)
                        }
                    }
                }
                $ancestor = $ancestor.Parent
            }
            if ($id -in 2,5,18,19,20,21,22,23,24) {
                Require (($guards -join ' ') -cmatch '\$FirstPass') 'initialization sites only on first pass'
            }
            if ($id -eq 15) {
                Require (($guards -join ' ') -match 'setupFailure' -and
                    ($guards -join ' ') -match 'Test-AnalysisAcquisition') 'seal only after successful work'
            }
            if ($id -eq 16) {
                Require (($guards -join ' ') -cmatch '\$normal') 'afterSave only on normally saved path'
            }
        }
    }
}

try {
    $text = if ($SourceFile) { [IO.File]::ReadAllText($SourceFile) } else { [Console]::In.ReadToEnd() }
    $tokens = $null
    $errors = $null
    $script:tree = [Management.Automation.Language.Parser]::ParseInput($text,[ref]$tokens,[ref]$errors)
    Require ($errors.Count -eq 0) 'generated parse'
    foreach ($name in 'Assert-Analysis','Write-AnalysisPhase','Assert-AnalysisPhaseComplete') {
        . ([scriptblock]::Create((Definition $name).Extent.Text))
    }
    $mapping = @($script:tree.FindAll({param($n)
        $n -is [Management.Automation.Language.AssignmentStatementAst] -and
        $n.Left.Extent.Text -ceq '$script:basePhaseIds'
    },$true))
    Require ($mapping.Count -eq 1 -and $mapping[0].Right.Extent.Text -match '^\[byte\[\]\]@\([0-9,\s]+\)$') 'generated mapping'
    . ([scriptblock]::Create($mapping[0].Extent.Text))
    $InputTick = $BatchTick = 1000L
    $script:frequency = 1000L
    if ($PartialWriter) {
        $phasePath = $PartialWriter
        $open = @($script:tree.FindAll({param($n)
            $n -is [Management.Automation.Language.AssignmentStatementAst] -and
            $n.Left.Extent.Text -ceq '$script:phaseStream' -and $n.Right.Extent.Text -match '\[IO.File(Stream)?\]::'
        },$true))
        Require ($open.Count -eq 1 -and $open[0].Right.Extent.Text -match
            '^\[IO\.(File\]::Open|FileStream\]::new)\(\s*\$phasePath\s*,\s*''CreateNew''\s*,\s*''Write''\s*,\s*''Read''\s*(,\s*1\s*)?\)$') 'generated live sharing and CreateNew'
        . ([scriptblock]::Create($open[0].Extent.Text))
        Reset-Writer $script:phaseStream
        Write-Pass Base $baseOrder
        [Console]::WriteLine('24'); [Console]::Out.Flush()
        Require ([Console]::ReadLine() -ceq 'next') 'test continuation'
        Write-Pass Help $passOrder
        [Console]::WriteLine('36'); [Console]::Out.Flush()
        Require ([Console]::ReadLine() -ceq 'stop') 'test interruption'
        exit 2
    }
    Test-MemoryWriter
    Test-PhaseSites
    Test-Capture
    [Console]::WriteLine('PPH synthetic PowerShell writer and capture controls passed')
} catch {
    Stop-RealDenial $_
    throw
}
