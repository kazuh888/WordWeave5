#Requires -Version 7.6.11
#Requires -PSEdition Core
[CmdletBinding()]
param()

Set-StrictMode -Version 3.0
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$script:caseClock = $null
$script:report = $null
$script:stage = 'Launch'
$script:writeStarted = $false
$script:denialHelperLoaded = $false
$script:accessDenied = $false
$script:denialInspectionFailure = $null
$script:utf8 = [Text.UTF8Encoding]::new($false, $true)

function Assert-Probe([bool]$Condition, [string]$Id) {
    if (-not $Condition) { throw [InvalidOperationException]::new($Id) }
}

function Test-CaseDeadline {
    if ($script:caseClock.Elapsed.TotalMilliseconds -ge 5000) {
        throw [TimeoutException]::new('CaseDeadline')
    }
}

function Inspect-ProbeFailure([Management.Automation.ErrorRecord]$Failure) {
    if ($script:denialHelperLoaded) {
        Stop-OnAccessDenial $Failure
        return
    }
    # The frozen denial helper cannot inspect an error loading its own file.
    if ($Failure.CategoryInfo.Category -eq [Management.Automation.ErrorCategory]::PermissionDenied) { exit 4 }
    for ($e = $Failure.Exception; $null -ne $e; $e = $e.InnerException) {
        if ($e -is [UnauthorizedAccessException] -or $e -is [Security.SecurityException] -or
            $e.HResult -eq -2147024891 -or
            ($e -is [ComponentModel.Win32Exception] -and $e.NativeErrorCode -eq 5)) { exit 4 }
    }
}

function Get-FailureEvidence([Management.Automation.ErrorRecord]$Failure, [string]$Stage) {
    return [ordered]@{
        stage = $Stage
        type = $Failure.Exception.GetType().FullName
        fqid = $Failure.FullyQualifiedErrorId
        message = $Failure.Exception.Message
        position = $(if ($null -ne $Failure.InvocationInfo) { $Failure.InvocationInfo.PositionMessage })
    }
}

function Convert-ProbeText([byte[]]$Bytes) {
    Assert-Probe ($Bytes.Length -gt 0 -and -not ($Bytes.Length -ge 3 -and
        $Bytes[0] -eq 239 -and $Bytes[1] -eq 187 -and $Bytes[2] -eq 191)) 'FixedInputBOMOrEmpty'
    return $script:utf8.GetString($Bytes)
}

function Read-ProbeJson([string]$Name) {
    Test-CaseDeadline
    $bytes = [IO.File]::ReadAllBytes((Join-Path $PSScriptRoot $Name))
    return ConvertFrom-Json -InputObject (Convert-ProbeText $bytes) -AsHashtable
}

function Import-ProbeTypes {
    Assert-Probe (@(Get-Module -Name PSScriptAnalyzer).Count -eq 0) 'ModulePreloaded'
    $manifest = '@@MODULE_WIN@@\PSScriptAnalyzer.psd1'
    $null = Import-Module -Name $manifest -RequiredVersion 1.25.0 -ErrorAction Stop
    $module = @(Get-Module -Name PSScriptAnalyzer)
    $modulePath = Join-Path (Split-Path $manifest -Parent) 'PSScriptAnalyzer.psm1'
    Assert-Probe ($module.Count -eq 1 -and $module[0].Version.ToString() -ceq '1.25.0' -and
        $module[0].Path -ceq $modulePath) 'ModuleMismatch'
    $dll = Join-Path $module[0].ModuleBase 'PSv7/Microsoft.Windows.PowerShell.ScriptAnalyzer.dll'
    $assembly = [Microsoft.Windows.PowerShell.ScriptAnalyzer.ScriptAnalyzer].Assembly
    $fileVersion = [Diagnostics.FileVersionInfo]::GetVersionInfo($dll).FileVersion
    Assert-Probe ($assembly.Location -ceq $dll -and $fileVersion -ceq '1.25.0') 'EngineDllMismatch'
    return [ordered]@{
        path = $module[0].Path; version = $module[0].Version.ToString()
        engineDll = $assembly.Location; fileVersion = $fileVersion
        assemblyVersion = $assembly.GetName().Version.ToString()
    }
}

function Get-ProbeC16Binding([Collections.IDictionary]$Evidence) {
    $freeze = Read-ProbeJson 'freeze.json'
    $spans = Read-ProbeJson 'spans.json'
    $paths = @($freeze.Keys | Where-Object { [IO.Path]::GetFileName($_) -ieq 'capture-binding.json' })
    Assert-Probe ($paths.Count -eq 1 -and $paths[0] -ceq $spans.sources.Binding) 'C16BindingPathMismatch'
    $Evidence.path = $paths[0]
    $bytes = [IO.File]::ReadAllBytes($Evidence.path)
    $Evidence.sha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
    Assert-Probe ($Evidence.sha256 -ceq $freeze[$Evidence.path] -and
        $Evidence.sha256 -ceq $spans.hashes.Binding) 'C16BindingHashMismatch'
    $document = ConvertFrom-Json -InputObject (Convert-ProbeText $bytes) -AsHashtable
    $binding = $document.c16
    Assert-Probe ($binding -is [hashtable] -and $binding.status -ceq 'Bound') 'C16BindingNotBound'
    foreach ($role in 'collector', 'caller') {
        $item = $binding[$role]
        $Evidence[$role] = [ordered]@{ path = $item.path; sha256 = $item.sourceSha256 }
        Assert-Probe ([IO.Path]::IsPathFullyQualified($item.path)) 'C16EndpointNotAbsolute'
        $pinnedPath = [IO.Path]::GetFullPath($item.path)
        Assert-Probe ($item.status -ceq 'Bound' -and $pinnedPath -cin $freeze.Keys -and
            $freeze[$pinnedPath] -ceq $item.sourceSha256) 'C16EndpointNotFrozen'
    }
    return $binding
}

function Inspect-CapturedErrors([hashtable]$Fixture, [object[]]$Results, [hashtable]$Before) {
    foreach ($entry in @($Before.inputError, $Before.secondError, $Before.saveError,
        $Fixture.memory.error, $Fixture.memory.secondError, $Fixture.memory.saveError, $Fixture.state.primaryError)) {
        Stop-OnAccessDenial $entry
    }
    foreach ($entry in $Fixture.state.recordRefs) {
        if ($entry -is [Management.Automation.ErrorRecord] -or $entry -is [Exception]) {
            Stop-OnAccessDenial $entry
        }
    }
    foreach ($entry in $Fixture.state.secondaryErrors) { Stop-OnAccessDenial $entry }
    foreach ($result in $Results) {
        Stop-OnAccessDenial $result
        if ($result -is [Collections.IDictionary]) {
            Stop-OnAccessDenial $result['primaryError']
            foreach ($entry in $result['secondaryErrors']) { Stop-OnAccessDenial $entry }
        }
    }
}

function Get-ProbeErrorEvidence([object]$Record, [object]$InputRecord) {
    if ($Record -isnot [Management.Automation.ErrorRecord]) { return $null }
    $exception = $Record.Exception
    return [ordered]@{
        type = $exception.GetType().FullName; fqid = $Record.FullyQualifiedErrorId
        sameRecord = [object]::ReferenceEquals($Record, $InputRecord)
        sameException = $null -ne $InputRecord -and [object]::ReferenceEquals($exception, $InputRecord.Exception)
    }
}

function Get-ProbeLinkEvidence([hashtable]$Link, [hashtable]$State) {
    $from = $Link.fromSeq
    $to = $Link.toSeq
    $backed = $null
    if ($from -ge 1 -and $to -ge 1 -and $from -le $State.recordRefs.Count -and $to -le $State.recordRefs.Count) {
        $a = $State.recordRefs[$from - 1]
        $b = $State.recordRefs[$to - 1]
        if ($a -is [Management.Automation.ErrorRecord] -and $b -is [Management.Automation.ErrorRecord]) {
            $backed = switch -CaseSensitive ($Link.relation) {
                'SameRecord' { [object]::ReferenceEquals($a, $b) }
                'SameException' { [object]::ReferenceEquals($a.Exception, $b.Exception) }
                'StopWrapperRecord' {
                    ($a.Exception -is [Management.Automation.ActionPreferenceStopException] -and
                        [object]::ReferenceEquals($a.Exception.ErrorRecord, $b)) -or
                    ($b.Exception -is [Management.Automation.ActionPreferenceStopException] -and
                        [object]::ReferenceEquals($b.Exception.ErrorRecord, $a))
                }
            }
        }
    }
    return [ordered]@{ fromSeq = $from; toSeq = $to; relation = $Link.relation; backedByReferences = $backed }
}

function Add-ProbeEvidence(
    [Collections.IDictionary]$Evidence, [hashtable]$Fixture, [object[]]$Results, [hashtable]$Before
) {
    $state = $Fixture.state
    $memory = $Fixture.memory
    $Evidence.stateFlags = $state.flags.Clone()
    $Evidence.stateCounts = $state.counts.Clone()
    $Evidence.stateRawCount = $state.records.Count
    $Evidence.stateMissing = $state.missing.ToArray()
    $Evidence.stateOverflow = $state.overflow
    $Evidence.recordRefCount = $state.recordRefs.Count
    $Evidence.captureBroken = $state.captureBroken
    $Evidence.finalized = $state.finalized
    $Evidence.saveCalls = $memory.calls.Count
    $Evidence.saveOrder = @($memory.calls | ForEach-Object { [IO.Path]::GetFileName($_.path) })
    $Evidence.tick = $memory.tick

    $result = $null
    $records = $state.records
    $links = $state.links
    $primary = $state.primaryError
    $secondary = $state.secondaryErrors
    $Evidence.detailSource = 'State'
    if ($null -ne $Results) {
        $Evidence.resultCount = $Results.Count
        if ($Results.Count -eq 1 -and $Results[0] -is [Collections.IDictionary]) {
            $result = $Results[0]
            $Evidence.detailSource = 'Result'
            $Evidence.captureStatus = $result['captureStatus']
            $Evidence.gateStatus = $result['gateStatus']
            $Evidence.flags = $result['flags'].Clone()
            $Evidence.counts = $result['counts'].Clone()
            $Evidence.rawCount = $result['rawRecords'].Count
            $Evidence.missing = $result['missing']
            $Evidence.overflow = $result['overflow']
            $records = $result['rawRecords']
            $links = $result['links']
            $primary = $result['primaryError']
            $secondary = $result['secondaryErrors']
        }
    }
    $Evidence.primary = Get-ProbeErrorEvidence $primary $Before.inputError
    $Evidence.linkCount = $links.Count
    $id = $Fixture.row.id
    if ($id -cin 'C07', 'C08', 'C09', 'C11', 'C12', 'C17', 'C20') {
        # The prefix is sufficient for the projection and overflow cases.
        $limit = if ($id -ceq 'C17') { 1 } else { 12 }
        $Evidence.recordPrefix = @(for ($i = 0; $i -lt [Math]::Min($records.Count, $limit); $i++) {
            $entry = $records[$i]
            $reference = $state.recordRefs[$i]
            [ordered]@{
                seq = $entry.seq; origin = $entry.origin; kind = $entry.kind; type = $entry.type
                fields = $(if ($entry.kind -ceq 'Diagnostic') { $entry.fields.Clone() })
                sameDiagnostic = [object]::ReferenceEquals($reference, $Before.diagnostic)
                inputError = Get-ProbeErrorEvidence $reference $Before.inputError
            }
        })
    }
    switch -CaseSensitive ($id) {
        'C07' {
            $Evidence.events = $memory.events.ToArray()
            $Evidence.errorVariableCount = @($records | Where-Object { $_.origin -ceq 'ErrorVariable' }).Count
            $Evidence.catchCount = @($records | Where-Object { $_.origin -ceq 'Catch' }).Count
            $Evidence.links = @($links | ForEach-Object { Get-ProbeLinkEvidence $_ $state })
        }
        'C08' {
            $Evidence.secondaries = @($secondary | ForEach-Object { Get-ProbeErrorEvidence $_ $Before.secondError })
            if ($state.recordRefs.Count -eq 2) {
                $a = $state.recordRefs[0]
                $b = $state.recordRefs[1]
                $Evidence.retainedSameRecord = [object]::ReferenceEquals($a, $b)
                if ($a -is [Management.Automation.ErrorRecord] -and $b -is [Management.Automation.ErrorRecord]) {
                    $Evidence.retainedSameMessage = $a.Exception.Message -ceq $b.Exception.Message
                }
            }
        }
        'C12' {
            $Evidence.brokenRefPositions = @(for ($i = 0; $i -lt $state.recordRefs.Count; $i++) {
                if ([object]::ReferenceEquals($state.recordRefs[$i], $Before.brokenRecord)) { $i + 1 }
            })
        }
        'C13' {
            $Evidence.saveError = Get-ProbeErrorEvidence $Before.saveError $Before.saveError
            $Evidence.secondaries = @($secondary | ForEach-Object { Get-ProbeErrorEvidence $_ $Before.saveError })
            $Evidence.memoryFileCount = $memory.files.Count
            $Evidence.partialLength = if ($null -ne $memory.partial) { $memory.partial.Length }
            if ($memory.calls.Count -gt 0) {
                $actualBytes = $memory.files[$memory.calls[0].path]
                $Evidence.firstSavePath = $memory.calls[0].path
                if ($null -ne $actualBytes -and $null -ne $memory.partial) {
                    $Evidence.partialMatchesFile = [Convert]::ToBase64String($actualBytes) -ceq
                        [Convert]::ToBase64String($memory.partial)
                }
            }
            $Evidence.artifacts = @($state.artifacts | ForEach-Object { $_.Clone() })
        }
        'C16' {
            $Evidence.followupBefore = $Before.followup
            $Evidence.followup = $memory.followup
            $Evidence.ledger = $null
            if ($memory.ContainsKey('c16Ledger')) {
                $ledger = $memory.c16Ledger
                $Evidence.ledger = [ordered]@{
                    collectorCalls = $ledger.CollectorCalls; assertionsCalls = $ledger.AssertionsCalls
                    exits = @($ledger.exits | ForEach-Object { $_.Clone() })
                    captureResultSame = $null -ne $result -and [object]::ReferenceEquals($ledger.captureResult, $result)
                }
            }
        }
        'C19' {
            $Evidence.saveTicks = @($memory.calls | ForEach-Object { $_.tick })
            $Evidence.savedGateCandidate = $null
            foreach ($call in $memory.calls) {
                if ([IO.Path]::GetFileName($call.path) -ceq 'result.json' -and $memory.files.ContainsKey($call.path)) {
                    $saved = ConvertFrom-Json -InputObject (Convert-ProbeText $memory.files[$call.path]) -AsHashtable
                    $Evidence.savedGateCandidate = $saved['gateCandidate']
                }
            }
        }
    }
}

function Assert-ProbeKeys([object]$Actual, [string[]]$Expected) {
    Assert-Probe ($Actual -is [array] -and $Actual.Count -eq $Expected.Count) 'FixedKeyCount'
    foreach ($key in $Expected) { Assert-Probe ($key -cin $Actual) ('MissingFixedKey: ' + $key) }
}

function Invoke-ProbeCase([hashtable]$Expectations, [scriptblock]$Seed) {
    $script:stage = 'Fixture'
    $id = $script:report.case
    $rows = @($Expectations.cases | Where-Object { $_.id -ceq $id })
    Assert-Probe ($rows.Count -eq 1) 'FixedRowCount'
    $row = $rows[0]
    $fixture = New-CapFixture -Row $row -Seed $Seed
    $before = @{
        inputError = $fixture.memory.error; secondError = $fixture.memory.secondError
        saveError = $fixture.memory.saveError; diagnostic = $fixture.diagnostic
        brokenRecord = $fixture.context['brokenRecord']; followup = $fixture.memory.followup
    }
    $evidence = [ordered]@{
        resultCount = $null; captureStatus = $null; gateStatus = $null
        flags = $null; counts = $null; rawCount = $null; missing = $null; overflow = $null
        inspectionFailure = $null
    }
    $script:report.evidence = $evidence
    if ($id -ceq 'C12') {
        $before.getterScript = $fixture.context.brokenRecord.PSObject.Properties['Value'].GetterScript
    }
    if ($id -ceq 'C16') {
        $script:stage = 'C16Binding'
        $evidence.binding = [ordered]@{ path = $null; sha256 = $null; collector = $null; caller = $null }
        $evidence.followupBefore = $before.followup
        $evidence.followup = $fixture.memory.followup
        $evidence.ledger = $null
        $fixture.c16Binding = Get-ProbeC16Binding $evidence.binding
    }

    Test-CaseDeadline
    $script:stage = 'InvokeCapFixture'
    $script:report.fixtureCalls++
    $results = $null
    $invokeFailure = $null
    try { $results = @(Invoke-CapFixture -Fixture $fixture) }
    catch {
        Stop-OnAccessDenial $_
        $invokeFailure = $_
    }

    $script:stage = 'DenialInspection'
    Inspect-CapturedErrors $fixture $results $before
    $script:stage = 'Evidence'
    try {
        Add-ProbeEvidence $evidence $fixture $results $before
        $evidence.wrapper = Inspect-SyntheticWrapper -Fixture $fixture -Results $results
        if ($id -ceq 'C13') {
            $evidence.saveTransport = Inspect-SyntheticSave -Fixture $fixture -Results $results -Before $before
        }
        if ($id -ceq 'C12') {
            $evidence.getter = Inspect-SyntheticGetter -Fixture $fixture -Results $results -Before $before
        }
    }
    catch {
        Stop-OnAccessDenial $_
        $evidence.inspectionFailure = Get-FailureEvidence $_ $script:stage
    }
    if ($null -ne $invokeFailure) {
        $script:report.failure = Get-FailureEvidence $invokeFailure 'InvokeCapFixture'
        throw $invokeFailure
    }
    $script:stage = 'DenialInspection'
    Assert-Probe ($null -eq $script:denialInspectionFailure) 'DenialInspectionIncomplete'

    Test-CaseDeadline
    $script:stage = 'TestCapResult'
    $script:report.testCalls++
    $original = @(Test-CapResult -Fixture $fixture -Results $results -Expectations $Expectations)
    Assert-Probe ($original.Count -eq 1 -and $original[0] -is [hashtable]) 'OriginalResultShape'
    Assert-Probe ($original[0].status -ceq 'PASS' -and $original[0].id -ceq $id -and
        $original[0].gateStatus -ceq $row.expect.gateStatus) 'OriginalResultStatus'
    Assert-Probe ($original[0].flags -is [hashtable] -and $original[0].counts -is [hashtable] -and
        $original[0].captureStatus -is [string]) 'OriginalResultEvidence'
    Assert-ProbeKeys $original[0].checkedKeys @($row.expect.Keys)
    $script:report.original = $original[0]
    Assert-Probe ($null -eq $evidence.inspectionFailure) 'EvidenceInspectionIncomplete'

    Test-CaseDeadline
    $script:stage = 'TestSyntheticCase'
    $script:report.checksCalls++
    if ($id -cin 'C01','C02','C03','C04','C05') {
        $checks = @(Test-SuiteInitial -Fixture $fixture -Results $results -Expectations $Expectations -Original $original[0])
    } else {
        $checks = @(Test-SyntheticCase -Fixture $fixture -Results $results -Expectations $Expectations -Original $original[0])
    }
    Assert-Probe ($checks.Count -eq 1 -and $checks[0] -is [hashtable] -and
        $checks[0].status -ceq 'PASS' -and $checks[0].actual -is [Collections.IDictionary]) 'IndependentCheckResult'
    Assert-ProbeKeys @($checks[0].actual.Keys) @($row.expect.Keys)
    $script:report.checks = $checks[0]
    $script:stage = 'WrapperChecks'
    Assert-Probe ([object]::ReferenceEquals($before.inputError, $fixture.memory.error)) 'ChangedInputAnchor'
    $wrapperOutput = @(Assert-SyntheticWrapper -Fixture $fixture -Results $results)
    Assert-Probe ($wrapperOutput.Count -eq 0) 'WrapperCheckOutput'
    $script:stage = 'SaveTransportChecks'
    $saveOutput = @(Assert-SyntheticSave -Fixture $fixture -Results $results -Before $before)
    Assert-Probe ($saveOutput.Count -eq 0) 'SaveCheckOutput'
    if ($id -ceq 'C13') {
        $script:stage = 'SaveMutationChecks'
        $evidence.saveControls = @(Test-SyntheticSaveControls -Fixture $fixture -Results $results -Before $before)
        Assert-Probe ($evidence.saveControls.Count -eq 5) 'SaveControlCount'
    }
    if ($id -ceq 'C12') {
        $script:stage = 'GetterChecks'
        $getterOutput = @(Assert-SyntheticGetter -Fixture $fixture -Results $results -Before $before)
        Assert-Probe ($getterOutput.Count -eq 0) 'GetterCheckOutput'
    }
}

function Write-ProbeReport {
    Test-CaseDeadline
    $json = ConvertTo-Json -InputObject $script:report -Depth 16 -Compress -WarningAction Stop 3>$null
    Assert-Probe ($script:utf8.GetByteCount($json) -lt 30720) 'OutputLimit'
    Test-CaseDeadline
    $frame = ConvertTo-SuiteFrame $json
    Test-CaseDeadline
    $script:writeStarted = $true
    [Console]::Out.WriteLine($frame)
    [Console]::Out.Flush()
}

try {
    [Console]::OutputEncoding = $script:utf8
    $repo = '@@ROOT_WIN@@'
    $exe = '@@PWSH_WIN@@\pwsh.exe'
    $root = Join-Path $repo 'tasks/PSSA-PIPELINE-V2-001/stage1-full'
    $culture = [Globalization.CultureInfo]::CurrentCulture.Name
    $uiCulture = [Globalization.CultureInfo]::CurrentUICulture.Name
    Assert-Probe ($PSVersionTable.PSVersion.ToString() -ceq '7.6.11' -and $PSVersionTable.PSEdition -ceq 'Core' -and
        [Environment]::ProcessPath -ceq $exe -and $PSScriptRoot -ceq $root -and
        (Get-Location).Path -ceq $repo -and $culture -ceq 'ja-JP' -and $uiCulture -ceq 'ja-JP') 'RuntimeMismatch'
    $actualArgv = [string[]]([Environment]::GetCommandLineArgs() | Select-Object -Skip 1)
    $expectedArgv = @('-NoLogo', '-NoProfile', '-NonInteractive', '-File', (Join-Path $root 'Probe.ps1'))
    Assert-Probe ($actualArgv.Count -eq $expectedArgv.Count) 'ArgvCountMismatch'
    for ($i = 0; $i -lt $expectedArgv.Count; $i++) {
        Assert-Probe ($actualArgv[$i] -ceq $expectedArgv[$i]) 'ArgvMismatch'
    }

    $types = $null
    $expectations = $null
    $seed = $null
    foreach ($number in 1..20) {
        $id = 'C{0:D2}' -f $number
        [Console]::Out.WriteLine('READY ' + $id)
        [Console]::Out.Flush()
        Assert-Probe ([Console]::In.ReadLine() -ceq ('GO ' + $id)) 'HandshakeMismatch'
        $script:caseClock = [Diagnostics.Stopwatch]::StartNew()
        $script:writeStarted = $false
        $script:report = [ordered]@{
            schema = 'PSSA.Synthetic.2'; case = $id; pid = $PID; argv = $actualArgv
            version = $PSVersionTable.PSVersion.ToString(); edition = $PSVersionTable.PSEdition
            culture = $culture; uiCulture = $uiCulture; module = $types
            observation = 'Partial'; expectation = 'MismatchOrUnavailable'
            original = $null; checks = $null; evidence = $null; failure = $null
            fixtureCalls = 0; testCalls = 0; checksCalls = 0
        }
        if ($id -ceq 'C01') {
            $script:stage = 'LoadBoundFunctions'
            . (Join-Path $PSScriptRoot 'Wire.ps1')
            . (Join-Path $PSScriptRoot 'BoundFunctions.ps1')
            $script:denialHelperLoaded = $true
            $script:stage = 'ImportTypes'
            $types = Import-ProbeTypes
            $script:report.module = $types
            Test-CaseDeadline
            $script:stage = 'LoadFixedInputs'
            . (Join-Path $PSScriptRoot 'Reference.ps1')
            $script:evProjectionCache = $null
            . (Join-Path $PSScriptRoot 'Denial.ps1')
            . (Join-Path $PSScriptRoot 'Add.ps1')
            . (Join-Path $PSScriptRoot 'Checks.ps1')
            . (Join-Path $PSScriptRoot 'Checks-Candidate.ps1')
            . (Join-Path $PSScriptRoot 'Fixture.ps1')
            . (Join-Path $PSScriptRoot 'Checks-Getter.ps1')
            . (Join-Path $PSScriptRoot 'Complete.ps1')
            . (Join-Path $PSScriptRoot 'Checks-Save.ps1')
            . (Join-Path $PSScriptRoot 'Save-Controls.ps1')
            . (Join-Path $PSScriptRoot 'QFunctions.ps1')
            . (Join-Path $PSScriptRoot 'QChecks.ps1')
            . (Join-Path $PSScriptRoot 'SuitePair.ps1')
            . (Join-Path $PSScriptRoot 'SuiteChecks.ps1')
            Assert-Probe ((Get-Command -Name Complete-PssaCapture -CommandType Function).ScriptBlock.File -ceq (Join-Path $PSScriptRoot 'Complete.ps1')) 'CompleteSourceMismatch'
            Assert-Probe ((Get-Command -Name New-CapFixture -CommandType Function).ScriptBlock.File -ceq (Join-Path $PSScriptRoot 'Fixture.ps1')) 'FixtureSourceMismatch'
            foreach ($pair in @(@('Add-PssaCaptureRecord','Add.ps1'),@('Stop-OnAccessDenial','Denial.ps1'),@('Test-CapResult','Reference.ps1'))) {
                Assert-Probe ((Get-Command -Name $pair[0] -CommandType Function).ScriptBlock.File -ceq (Join-Path $PSScriptRoot $pair[1])) 'CandidateSourceMismatch'
            }
            $expectations = Read-ProbeJson 'expectations.json'
            Assert-Probe ($expectations.schemaVersion -eq 1 -and $expectations.target.powershell -ceq '7.6.7') 'FixedSchema'
            $seed = [scriptblock]::Create((Convert-ProbeText ([IO.File]::ReadAllBytes((Join-Path $PSScriptRoot 'seed.txt')))))
        }
        Test-CaseDeadline
        $script:evProjectionCache = [Collections.Generic.Dictionary[object,object]]::new([Collections.Generic.ReferenceEqualityComparer]::Instance)
        if ($id -ceq 'C06') {
            $script:stage = 'DirectCopy'
            $phaseOutput = @(Invoke-SuitePair -Envelope $script:report)
            Assert-Probe ($phaseOutput.Count -eq 0) 'SuitePairOutput'
        } else {
            Invoke-ProbeCase $expectations $seed
        }
        $script:report.observation = 'Complete'
        $script:report.expectation = 'Matched'
        $script:stage = 'Serialize'
        Write-ProbeReport
        $script:report = $null
    }
}
catch {
    Inspect-ProbeFailure $_
    if ($null -eq $script:report -or $script:writeStarted -or $script:caseClock.Elapsed.TotalMilliseconds -ge 5000) { exit 2 }
    if ($null -eq $script:report.failure) {
        $script:report.failure = Get-FailureEvidence $_ $script:stage
    }
    $script:report.failure.denialInspectionFailure = $script:denialInspectionFailure
    $script:report.observation = 'Partial'
    $script:report.expectation = 'MismatchOrUnavailable'
    try { Write-ProbeReport }
    catch { Inspect-ProbeFailure $_ }
    exit 2
}
exit 0
