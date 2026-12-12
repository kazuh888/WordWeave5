# Independent oracle for the approved two-phase investigation. Definitions only.
function Assert-FixtureCondition {
    param([bool]$Condition, [string]$Label)
    if (-not $Condition) { throw ('FixtureCheckMismatch: ' + $Label) }
}

function Assert-FixtureKeys {
    param([object]$Value, [string[]]$Keys, [string]$Label)
    Assert-FixtureCondition ($Value -is [Collections.IDictionary]) ($Label + ': dictionary required')
    Assert-FixtureCondition ((@($Value.Keys | Sort-Object) -join ',') -ceq
        (@($Keys | Sort-Object) -join ',')) ($Label + ': exact keys')
}

function Assert-FixtureValue {
    param([AllowNull()][object]$Actual, [AllowNull()][object]$Expected, [string]$Label)
    if ($null -eq $Expected) {
        Assert-FixtureCondition ($null -eq $Actual) $Label
    }
    elseif ($Expected -is [Collections.IDictionary]) {
        Assert-FixtureKeys $Actual @($Expected.Keys) $Label
        foreach ($key in $Expected.Keys) { Assert-FixtureValue $Actual[$key] $Expected[$key] ($Label + '.' + $key) }
    }
    elseif ($Expected -is [array]) {
        Assert-FixtureCondition ($Actual -is [array] -and $Actual.Count -eq $Expected.Count) ($Label + ': array')
        for ($i = 0; $i -lt $Expected.Count; $i++) { Assert-FixtureValue $Actual[$i] $Expected[$i] ($Label + '[' + $i + ']') }
    }
    elseif ($Expected -is [bool]) {
        Assert-FixtureCondition ($Actual -is [bool] -and $Actual -eq $Expected) $Label
    }
    elseif ($Expected -is [string]) {
        Assert-FixtureCondition ($Actual -is [string] -and $Actual -ceq $Expected) $Label
    }
    else {
        Assert-FixtureCondition (($Actual -is [int] -or $Actual -is [long]) -and $Actual -eq $Expected) $Label
    }
}

function Get-FixtureErrorSnapshot {
    param([Parameter(Mandatory)][Management.Automation.ErrorRecord]$Record)
    Stop-OnAccessDenial $Record
    $exception = $Record.Exception
    Assert-FixtureCondition ($null -ne $exception) 'error exception available'
    $inner = $exception.InnerException
    return [ordered]@{
        exceptionType = $exception.GetType().FullName
        hResult = $exception.HResult
        fullyQualifiedErrorId = $Record.FullyQualifiedErrorId
        category = $Record.CategoryInfo.ToString()
        message = $exception.Message
        exceptionStack = $exception.StackTrace
        scriptStack = $Record.ScriptStackTrace
        position = $(if ($null -eq $Record.InvocationInfo) { $null } else { $Record.InvocationInfo.PositionMessage })
        innerType = $(if ($null -eq $inner) { $null } else { $inner.GetType().FullName })
        innerHResult = $(if ($null -eq $inner) { $null } else { $inner.HResult })
    }
}

function Assert-FixtureSnapshot {
    param([object]$Snapshot, [string]$Label)
    $keys = @('exceptionType', 'hResult', 'fullyQualifiedErrorId', 'category', 'message',
        'exceptionStack', 'scriptStack', 'position', 'innerType', 'innerHResult')
    Assert-FixtureKeys $Snapshot $keys $Label
    foreach ($key in @('exceptionType', 'fullyQualifiedErrorId', 'category', 'message')) {
        Assert-FixtureCondition ($Snapshot[$key] -is [string]) ($Label + ': string ' + $key)
    }
    Assert-FixtureCondition ($Snapshot.hResult -is [int] -or $Snapshot.hResult -is [long]) ($Label + ': hResult')
    foreach ($key in @('exceptionStack', 'scriptStack', 'position', 'innerType')) {
        Assert-FixtureCondition ($null -eq $Snapshot[$key] -or $Snapshot[$key] -is [string]) ($Label + ': nullable string ' + $key)
    }
    Assert-FixtureCondition ($null -eq $Snapshot.innerHResult -or $Snapshot.innerHResult -is [int] -or
        $Snapshot.innerHResult -is [long]) ($Label + ': nullable innerHResult')
    Assert-FixtureCondition (($null -eq $Snapshot.innerType) -eq ($null -eq $Snapshot.innerHResult)) ($Label + ': inner pair')
}

function Get-FixtureFixedExpected {
    return [ordered]@{ gateStatus = 'FAIL'; ordinary = 0; engineOccurrences = 2; engineGroups = 1
        unknown = 0; signal = 0; auxiliary = 0; rawCount = 2; origins = @('Pipeline', 'ErrorVariable')
        sameErrorReference = $true; primaryIdentity = $true }
}

function Assert-FixtureExpected {
    param([hashtable]$Fixture, [hashtable]$Expectations)
    $fixed = Get-FixtureFixedExpected
    Assert-FixtureCondition ($Fixture.row.id -ceq 'C06' -and $Fixture.row.fixture -ceq 'Nonterminating') 'fixed C06 fixture'
    Assert-FixtureValue $Fixture.row.expect $fixed 'fixed C06 expectations'
    Assert-FixtureCondition ((@($Fixture.row.expect.Keys) -join ',') -ceq (@($fixed.Keys) -join ',')) 'fixed C06 expectation order'
    $rows = @($Expectations.cases | Where-Object { $_.id -ceq 'C06' })
    Assert-FixtureCondition ($rows.Count -eq 1 -and [object]::ReferenceEquals($rows[0], $Fixture.row)) 'independent C06 row binding'
}

function New-FixtureCheckBaseline {
    param([Parameter(Mandatory)][ValidateSet('Direct', 'Copy')][string]$Phase,
        [Parameter(Mandatory)][hashtable]$OriginalFixture, [Parameter(Mandatory)][hashtable]$Fixture,
        [Parameter(Mandatory)][hashtable]$Expectations,
        [Parameter(Mandatory)][Management.Automation.ErrorRecord]$InputA,
        [Parameter(Mandatory)][Management.Automation.ErrorRecord]$SentRecord)
    Stop-OnAccessDenial $InputA
    Stop-OnAccessDenial $SentRecord
    Assert-FixtureCondition ($PSVersionTable.PSVersion.ToString() -ceq '7.6.11' -and
        $PSVersionTable.PSEdition -ceq 'Core' -and
        [Globalization.CultureInfo]::CurrentUICulture.Name -ceq 'ja-JP') 'fixed PowerShell and UI culture'
    $resources = [Resources.ResourceManager]::new('System.Management.Automation.resources.DebuggerStrings',
        [Management.Automation.ErrorRecord].Assembly)
    $stackFormat = $resources.GetString('StackTraceFormat', [Globalization.CultureInfo]::CurrentUICulture)
    Assert-FixtureValue $stackFormat '{0}、{1}: 行 {2} で' 'fixed ja-JP stack format'
    Assert-FixtureExpected $Fixture $Expectations
    Assert-FixtureCondition (-not [object]::ReferenceEquals($OriginalFixture, $Fixture)) 'separate investigation fixture'
    Assert-FixtureKeys $Fixture @('state', 'memory', 'context', 'producer', 'save', 'diagnostic', 'row') 'fixture'
    $anchors = @{}
    foreach ($key in @('state', 'memory', 'context', 'save', 'diagnostic', 'row')) {
        Assert-FixtureCondition ([object]::ReferenceEquals($OriginalFixture[$key], $Fixture[$key])) ('original binding ' + $key)
        $anchors[$key] = $OriginalFixture[$key]
    }
    Assert-FixtureCondition ($Fixture.producer -is [scriptblock] -and
        -not [object]::ReferenceEquals($OriginalFixture.producer, $Fixture.producer)) 'new producer only'
    Assert-FixtureCondition ([object]::ReferenceEquals($InputA, $Fixture.memory.error) -and
        [object]::ReferenceEquals($InputA, $Fixture.context.error)) 'independent original A'
    Assert-FixtureCondition ([object]::ReferenceEquals($InputA, $SentRecord) -eq ($Phase -ceq 'Direct')) 'phase send identity'
    Assert-FixtureCondition ([object]::ReferenceEquals($InputA.Exception, $SentRecord.Exception)) 'shared original exception'
    $inputSnapshot = Get-FixtureErrorSnapshot $InputA
    $sentSnapshot = Get-FixtureErrorSnapshot $SentRecord
    Assert-FixtureSnapshot $inputSnapshot 'initial A'
    Assert-FixtureValue $sentSnapshot $inputSnapshot 'initial sent content equals A'
    $state = $Fixture.state
    foreach ($name in @('records', 'recordRefs', 'links', 'secondaryErrors', 'missing', 'artifacts')) {
        Assert-FixtureCondition ($state[$name].Count -eq 0) ('initial empty ' + $name)
    }
    foreach ($name in @('captureBroken', 'overflow', 'truncation', 'finalized')) { Assert-FixtureValue $state[$name] $false ('initial ' + $name) }
    Assert-FixtureCondition ($null -eq $state.primaryError -and $Fixture.memory.calls.Count -eq 0 -and
        $Fixture.memory.files.Count -eq 0 -and $null -eq $Fixture.memory.partial) 'initial primary and memory'
    foreach ($flag in $Expectations.flagKeys) { Assert-FixtureValue $state.flags[$flag] $false ('initial flag ' + $flag) }
    foreach ($count in $Expectations.countKeys) { Assert-FixtureValue $state.counts[$count] 0 ('initial count ' + $count) }
    return @{ phase = $Phase; original = $OriginalFixture; fixture = $Fixture; expectations = $Expectations
        anchors = $anchors; originalProducer = $OriginalFixture.producer; producer = $Fixture.producer
        inputA = $InputA; sent = $SentRecord; exception = $InputA.Exception; inputSnapshot = $inputSnapshot
        sentSnapshot = $sentSnapshot; expectationText = ($Expectations | ConvertTo-Json -Depth 20 -Compress)
        referencePath = [IO.Path]::Combine($PSScriptRoot, 'Reference.ps1'); stackFormat = $stackFormat }
}

function Assert-FixtureObservation {
    param([Parameter(Mandatory)][hashtable]$Baseline,
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Results,
        [Parameter(Mandatory)][hashtable]$Witness)
    $fixture = $Baseline.fixture
    $state = $Baseline.anchors.state
    $memory = $Baseline.anchors.memory
    $expectations = $Baseline.expectations
    $isDirect = $Baseline.phase -ceq 'Direct'
    Assert-FixtureExpected $fixture $expectations
    Assert-FixtureCondition (($expectations | ConvertTo-Json -Depth 20 -Compress) -ceq $Baseline.expectationText) 'expectations unchanged'
    foreach ($key in $Baseline.anchors.Keys) {
        Assert-FixtureCondition ([object]::ReferenceEquals($fixture[$key], $Baseline.anchors[$key]) -and
            [object]::ReferenceEquals($Baseline.original[$key], $Baseline.anchors[$key])) ('preserved binding ' + $key)
    }
    Assert-FixtureCondition ([object]::ReferenceEquals($Baseline.original.producer, $Baseline.originalProducer) -and
        [object]::ReferenceEquals($fixture.producer, $Baseline.producer)) 'producer bindings preserved'
    Assert-FixtureCondition ([object]::ReferenceEquals($memory.error, $Baseline.inputA) -and
        [object]::ReferenceEquals($fixture.context.error, $Baseline.inputA)) 'A was not replaced'

    # Invoke the unchanged test once. Only its exact, source-backed Copy rejection is expected.
    $testOutput = @()
    $testFailure = $null
    try { $testOutput = @(Test-CapResult -Fixture $fixture -Results $Results -Expectations $expectations) }
    catch {
        $failure = $_
        Stop-OnAccessDenial $failure
        $message = 'BehaviorMismatch: C06: expected primaryIdentity'
        $expectedFqid = $message
        $command = $failure.InvocationInfo.MyCommand
        if ($null -ne $command -and -not [string]::IsNullOrEmpty($command.Name)) {
            if ($command.Name -cne 'Assert-CapCondition' -or $command -isnot [Management.Automation.FunctionInfo]) { throw }
            $expectedFqid = $message + ',Assert-CapCondition'
        }
        $frames = @($failure.ScriptStackTrace -split '\r?\n')
        if ($isDirect -or $failure.Exception.GetType() -ne [Management.Automation.RuntimeException] -or
            $failure.Exception.Message -cne $message -or $failure.FullyQualifiedErrorId -cne $expectedFqid -or
            $failure.CategoryInfo.Category -ne [Management.Automation.ErrorCategory]::OperationStopped -or
            $failure.InvocationInfo.ScriptName -cne $Baseline.referencePath -or $failure.InvocationInfo.ScriptLineNumber -ne 440 -or
            $frames.Count -lt 2 -or
            [Globalization.CultureInfo]::CurrentUICulture.Name -cne 'ja-JP' -or
            $frames[0] -cne ('Assert-CapCondition、' + $Baseline.referencePath + ': 行 440 で') -or
            $frames[1] -cne ('Test-CapResult、' + $Baseline.referencePath + ': 行 674 で')) { throw }
        $testFailure = @{ message = $message; fqid = $failure.FullyQualifiedErrorId
            exceptionType = $failure.Exception.GetType().FullName; category = $failure.CategoryInfo.Category.ToString()
            throwLine = 440; testLine = 674 }
    }
    if ($isDirect) {
        Assert-FixtureCondition ($testOutput.Count -eq 1 -and $testOutput[0].status -ceq 'PASS') 'Direct unchanged Test PASS'
        Assert-FixtureValue $testOutput[0].checkedKeys @((Get-FixtureFixedExpected).Keys) 'Direct every Test key'
    }
    else { Assert-FixtureCondition ($null -ne $testFailure -and $testOutput.Count -eq 0) 'Copy exact Test rejection required' }

    Assert-FixtureCondition ($Results.Count -eq 1) 'one unfiltered result'
    $result = $Results[0]
    Assert-FixtureKeys $result $expectations.resultKeys 'result'
    Assert-FixtureKeys $Witness @('outerCalls', 'innerCalls', 'writeCalls', 'outerReturned', 'innerReturned',
        'contextError', 'inputRecord', 'sentRecord', 'innerBefore', 'innerAfter', 'beforeSnapshot', 'afterSnapshot') 'witness'
    foreach ($name in @('outerCalls', 'innerCalls', 'writeCalls')) {
        Assert-FixtureCondition ($Witness[$name] -is [int] -and $Witness[$name] -eq 1) ('exactly once ' + $name)
    }
    foreach ($name in @('outerReturned', 'innerReturned')) { Assert-FixtureValue $Witness[$name] $true $name }
    foreach ($name in @('contextError', 'inputRecord')) {
        Assert-FixtureCondition ([object]::ReferenceEquals($Witness[$name], $Baseline.inputA)) ('A witness ' + $name)
    }
    foreach ($name in @('sentRecord', 'innerBefore', 'innerAfter')) {
        Assert-FixtureCondition ([object]::ReferenceEquals($Witness[$name], $Baseline.sent)) ('sent witness ' + $name)
    }
    Assert-FixtureSnapshot $Witness.beforeSnapshot 'before snapshot'
    Assert-FixtureSnapshot $Witness.afterSnapshot 'after snapshot'
    Assert-FixtureValue $Witness.beforeSnapshot $Baseline.sentSnapshot 'baseline to send snapshot'
    $current = Get-FixtureErrorSnapshot $Baseline.sent
    Assert-FixtureSnapshot $current 'current sent snapshot'
    Assert-FixtureValue $current $Witness.afterSnapshot 'post-send content preserved'
    $changed = [Collections.Generic.List[string]]::new()
    foreach ($key in $Witness.beforeSnapshot.Keys) {
        if (-not [object]::Equals($Witness.beforeSnapshot[$key], $Witness.afterSnapshot[$key])) { $changed.Add($key) }
    }

    Assert-FixtureCondition ($state.recordRefs.Count -eq 2 -and $state.records.Count -eq 2 -and $result.rawRecords.Count -eq 2) 'two occurrences'
    foreach ($record in @($Baseline.inputA, $Baseline.sent, $state.recordRefs[0], $state.recordRefs[1], $state.primaryError, $result.primaryError)) {
        Assert-FixtureCondition ($record -is [Management.Automation.ErrorRecord] -and
            [object]::ReferenceEquals($record.Exception, $Baseline.exception)) 'original Exception reference'
    }
    foreach ($record in @($state.recordRefs[0], $state.recordRefs[1], $state.primaryError, $result.primaryError)) {
        Assert-FixtureCondition ([object]::ReferenceEquals($record, $Baseline.sent)) 'sent equals received retained returned'
    }
    $actual = [ordered]@{ gateStatus = $result.gateStatus; ordinary = $result.counts.ordinary
        engineOccurrences = $result.counts.engineOccurrences; engineGroups = $result.counts.engineGroups
        unknown = $result.counts.unknown; signal = $result.counts.signal; auxiliary = $result.counts.auxiliary
        rawCount = $result.rawRecords.Count; origins = @($result.rawRecords | ForEach-Object { $_.origin })
        sameErrorReference = [object]::ReferenceEquals($state.recordRefs[0], $state.recordRefs[1])
        primaryIdentity = [object]::ReferenceEquals($result.primaryError, $Baseline.inputA) }
    $fixed = Get-FixtureFixedExpected
    $comparisons = [Collections.Generic.List[hashtable]]::new()
    foreach ($key in $fixed.Keys) {
        $matched = $true
        if ($key -ceq 'primaryIdentity' -and -not $isDirect) {
            Assert-FixtureValue $actual[$key] $false 'Copy primaryIdentity must reject unchanged true'
            $matched = $false
        }
        else { Assert-FixtureValue $actual[$key] $fixed[$key] ('independent expectation ' + $key) }
        $comparisons.Add(@{ key = $key; expected = $fixed[$key]; actual = $actual[$key]; matched = $matched })
    }
    Assert-FixtureValue $result.captureStatus 'Complete' 'capture complete'
    foreach ($value in @($state.flags, $result.flags)) {
        Assert-FixtureKeys $value $expectations.flagKeys 'flags'
        foreach ($key in $expectations.flagKeys) { Assert-FixtureValue $value[$key] $true ('completed flag ' + $key) }
    }
    Assert-FixtureKeys $result.counts $expectations.countKeys 'counts'
    Assert-FixtureValue $state.counts $result.counts 'state and result counts'
    foreach ($key in $expectations.countKeys) { Assert-FixtureCondition ($result.counts[$key] -is [int]) ('int32 count ' + $key) }
    Assert-FixtureCondition (-not [object]::ReferenceEquals($state.flags, $result.flags) -and
        -not [object]::ReferenceEquals($state.counts, $result.counts)) 'flags counts are snapshots'
    foreach ($key in @('captureBroken', 'overflow', 'truncation')) { Assert-FixtureValue $state[$key] $false ('state ' + $key) }
    Assert-FixtureValue $state.finalized $true 'finalized'
    Assert-FixtureValue $result.overflow $false 'result overflow'
    Assert-FixtureValue $result.truncation $false 'result truncation'
    Assert-FixtureCondition ($state.missing.Count -eq 0 -and $result.missing.Count -eq 0 -and
        $state.secondaryErrors.Count -eq 0 -and $result.secondaryErrors.Count -eq 0) 'no missing or secondary'
    for ($i = 0; $i -lt 2; $i++) {
        $raw = $result.rawRecords[$i]
        Assert-FixtureKeys $raw $expectations.recordKeys 'raw record'
        Assert-FixtureCondition ($raw.seq -is [int] -and $raw.seq -eq ($i + 1)) 'consecutive raw sequence'
        Assert-FixtureValue $raw.kind 'Engine' 'raw kind'
        Assert-FixtureValue $raw.type $Baseline.sent.GetType().FullName 'raw type'
        Assert-FixtureSnapshot $raw.fields 'raw fields'
        Assert-FixtureValue $raw.fields $current 'captured content retained'
        Assert-FixtureValue $state.records[$i] $raw 'state and returned raw'
    }
    $links = @(@{ fromSeq = 2; toSeq = 1; relation = 'SameRecord' })
    Assert-FixtureValue $result.links $links 'reference link'
    Assert-FixtureValue $state.links.ToArray() $links 'state reference link'

    Assert-FixtureCondition ($memory.calls.Count -eq 2 -and $memory.files.Count -eq 2 -and
        $state.artifacts.Count -eq 2 -and $result.artifacts.Count -eq 2 -and $null -eq $memory.partial) 'two complete memory saves only'
    $documents = @{}
    for ($i = 0; $i -lt 2; $i++) {
        $kind = @('Raw', 'Result')[$i]
        $call = $memory.calls[$i]
        $artifact = $result.artifacts[$i]
        $path = [IO.Path]::Combine($state.outputRoot, $kind.ToLowerInvariant() + '.json')
        Assert-FixtureKeys $call @('path', 'bytes', 'tick') 'original memory call'
        Assert-FixtureKeys $artifact $expectations.artifactKeys 'artifact'
        Assert-FixtureValue $call.path $path 'save order and path'
        Assert-FixtureCondition ($call.bytes -is [byte[]] -and $memory.files.ContainsKey($path)) 'memory bytes exist'
        $bytes = $memory.files[$path]
        Assert-FixtureCondition ($bytes -is [byte[]]) 'saved byte array'
        Assert-FixtureValue ([Convert]::ToBase64String($bytes)) ([Convert]::ToBase64String($call.bytes)) 'memory file equals call bytes'
        Assert-FixtureValue $artifact.kind $kind 'artifact order'
        Assert-FixtureValue $artifact.path $path 'artifact path'
        Assert-FixtureValue $artifact.status 'Saved' 'artifact saved'
        Assert-FixtureValue $artifact.length $bytes.LongLength 'artifact byte length'
        Assert-FixtureValue $artifact.sha256 ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))) 'artifact byte hash'
        Assert-FixtureValue $state.artifacts[$i] $artifact 'state artifact'
        Assert-FixtureCondition ($call.tick -eq 0 -and $bytes.Length -gt 0 -and $bytes.Length -le 2MB) 'fixture clock and finite bytes'
        $document = [Text.Encoding]::UTF8.GetString($bytes) | ConvertFrom-Json -AsHashtable
        $keys = if ($i -eq 0) { $expectations.rawFileKeys } else { $expectations.resultFileKeys }
        Assert-FixtureKeys $document $keys 'saved document'
        Assert-FixtureValue $document.schemaVersion 1 'saved schema'
        Assert-FixtureValue $document.targetPath $state.targetPath 'saved target'
        Assert-FixtureValue $document.links $links 'saved links'
        Assert-FixtureCondition ($document.missing.Count -eq 0) 'saved missing empty'
        $documents[$kind] = $document
    }
    Assert-FixtureValue $documents.Raw.records $result.rawRecords 'saved raw content'
    Assert-FixtureValue $documents.Raw.overflow $false 'saved raw overflow'
    Assert-FixtureValue $documents.Raw.truncation $false 'saved raw truncation'
    Assert-FixtureSnapshot $documents.Result.primaryError 'saved primary fields'
    Assert-FixtureValue $documents.Result.primaryError $current 'saved primary content'
    Assert-FixtureValue $documents.Result.counts $result.counts 'saved counts'
    Assert-FixtureValue $documents.Result.gateCandidate $false 'diagnostic gate candidate'
    Assert-FixtureCondition ($documents.Result.secondaryErrors.Count -eq 0) 'saved secondary empty'
    $savedFlags = $result.flags.Clone()
    $savedFlags.savedWithinDeadline = $false
    Assert-FixtureValue $documents.Result.flags $savedFlags 'saved flags before final save completion'
    Assert-FixtureValue $documents.Result.rawFile @{ path = $result.artifacts[0].path
        sha256 = $result.artifacts[0].sha256; length = $result.artifacts[0].length } 'saved raw receipt'
    Assert-FixtureCondition ($memory.tick -eq 0) 'final memory clock'
    Assert-FixtureCondition (($expectations | ConvertTo-Json -Depth 20 -Compress) -ceq $Baseline.expectationText) 'expectations still unchanged'

    return @{ phase = $Baseline.phase; controlStatus = 'Matched'; gateStatus = $result.gateStatus
        captureStatus = $result.captureStatus; testStatus = $(if ($isDirect) { 'PASS' } else { 'FAIL' })
        testPostExpectationChecks = $(if ($isDirect) { 'ReachedAndPassed' } else { 'NotReached' })
        testFailure = $testFailure; testCalls = 1; independentChecks = $comparisons.ToArray()
        fixedMatches = $(if ($isDirect) { 11 } else { 10 }); fixedMismatches = @(if (-not $isDirect) { 'primaryIdentity' })
        negativeControlDetected = (-not $isDirect); inputReferenceMatched = $actual.primaryIdentity
        sentReceivedRetainedReturnedReferenceMatched = $true; exceptionReferenceMatched = $true
        capturedContentPreserved = $true; savedContentMatched = $true; saveTimeLiveReference = 'Unobserved'
        beforeSnapshot = $Witness.beforeSnapshot; afterSnapshot = $Witness.afterSnapshot; sendChangedKeys = $changed.ToArray()
        r2ForThisFixture = $(if ($isDirect) { 'Matched' } else { 'NotConformant' })
        scope = 'New synthetic fixture only'; oldC06 = 'FAIL/exit2 unchanged'; formalAdoption = 'OnHold' }
}
