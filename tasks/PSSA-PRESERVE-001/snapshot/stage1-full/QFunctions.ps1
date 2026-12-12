function Test-Deadline {
    if ($null -ne $script:caseClock -and $script:caseClock.Elapsed.TotalMilliseconds -ge 5000) {
        throw [TimeoutException]::new('CaseDeadline')
    }
}
function Assert-CapturedNoAccessDenial([hashtable]$Fixture, [object[]]$Results, [hashtable]$Witness) {
    # CAP can catch a producer error and return it as a retained reference.
    $state = $Fixture.state
    foreach ($value in @($Witness.contextError, $Witness.inputRecord, $Witness.sentRecord,
        $state.primaryError, $Fixture.memory.error)) {
        if ($null -ne $value) { Stop-OnAccessDenial $value }
    }
    foreach ($value in $state.recordRefs) { if ($null -ne $value) { Stop-OnAccessDenial $value } }
    foreach ($value in $state.secondaryErrors) { if ($null -ne $value) { Stop-OnAccessDenial $value } }
    if ($null -ne $Results) {
        foreach ($result in $Results) {
            if ($null -eq $result) { continue }
            if ($null -ne $result.primaryError) { Stop-OnAccessDenial $result.primaryError }
            foreach ($value in $result.secondaryErrors) { if ($null -ne $value) { Stop-OnAccessDenial $value } }
        }
    }
    Assert-Probe ($null -eq $script:denialInspectionFailure) 'DenialInspectionIncomplete'
}
function Read-FixedText([string]$Name) {
    Test-Deadline
    $bytes = [IO.File]::ReadAllBytes((Join-Path $PSScriptRoot $Name))
    Assert-Probe ($bytes.Length -gt 0 -and -not ($bytes.Length -ge 3 -and
        $bytes[0] -eq 239 -and $bytes[1] -eq 187 -and $bytes[2] -eq 191)) 'FixedInputBOMOrEmpty'
    return ([Text.UTF8Encoding]::new($false, $true)).GetString($bytes)
}
function Get-ActualPrefix([hashtable]$Fixture, [object[]]$Results, [hashtable]$Witness) {
    $state = $Fixture.state
    $result = if ($null -ne $Results -and $Results.Count -gt 0) { $Results[0] } else { $null }
    $observed = [ordered]@{
        fixtureCalls = $script:fixtureCalls; checksCalls = $script:checksCalls
        testCallsConfirmed = $script:testCalls
        outerCalls = $Witness.outerCalls; innerCalls = $Witness.innerCalls
        writeCalls = $Witness.writeCalls; outerReturned = $Witness.outerReturned
        innerReturned = $Witness.innerReturned
        rawCount = $state.records.Count; referenceCount = $state.recordRefs.Count
        linkCount = $state.links.Count; counts = $state.counts.Clone(); flags = $state.flags.Clone()
        finalized = $state.finalized; memorySaveCalls = $Fixture.memory.calls.Count
        memoryFileCount = $Fixture.memory.files.Count; resultCount = $(if ($null -eq $Results) { 0 } else { $Results.Count })
        gateStatus = $(if ($null -eq $result) { $null } else { $result.gateStatus })
        captureStatus = $(if ($null -eq $result) { $null } else { $result.captureStatus })
        origins = @($state.records | ForEach-Object { $_.origin })
        sentPrimarySame = $(if ($null -eq $state.primaryError -or $null -eq $Witness.sentRecord) { $null } else {
            [object]::ReferenceEquals($state.primaryError, $Witness.sentRecord) })
        inputPrimarySame = $(if ($null -eq $state.primaryError -or $null -eq $Witness.inputRecord) { $null } else {
            [object]::ReferenceEquals($state.primaryError, $Witness.inputRecord) })
        sentOccurrencesSame = $(if ($state.recordRefs.Count -lt 2 -or $null -eq $Witness.sentRecord) { $null } else {
            [object]::ReferenceEquals($state.recordRefs[0], $Witness.sentRecord) -and
            [object]::ReferenceEquals($state.recordRefs[1], $Witness.sentRecord) })
        fixedActual = $null; fixedMatches = $null; fixedMismatches = $null
    }
    if ($null -ne $result) {
        $actual = [ordered]@{
            gateStatus = $result.gateStatus; ordinary = $result.counts.ordinary
            engineOccurrences = $result.counts.engineOccurrences; engineGroups = $result.counts.engineGroups
            unknown = $result.counts.unknown; signal = $result.counts.signal; auxiliary = $result.counts.auxiliary
            rawCount = $result.rawRecords.Count
            origins = @($result.rawRecords | ForEach-Object { $_.origin })
            sameErrorReference = ($state.recordRefs.Count -eq 2 -and
                [object]::ReferenceEquals($state.recordRefs[0], $state.recordRefs[1]))
            primaryIdentity = [object]::ReferenceEquals($result.primaryError, $Fixture.memory.error)
        }
        $misses = [Collections.Generic.List[string]]::new()
        $matched = 0
        foreach ($key in $Fixture.row.expect.Keys) {
            $isMatch = if ($key -ceq 'origins') {
                ($actual[$key] -join ',') -ceq ($Fixture.row.expect[$key] -join ',')
            } elseif ($Fixture.row.expect[$key] -is [string]) {
                $actual[$key] -ceq $Fixture.row.expect[$key]
            } else { $actual[$key] -eq $Fixture.row.expect[$key] }
            if ($isMatch) { $matched++ } else { $misses.Add($key) }
        }
        $observed.fixedActual = $actual
        $observed.fixedMatches = $matched
        $observed.fixedMismatches = $misses.ToArray()
    }
    return $observed
}
function Invoke-FixturePhase([string]$Phase) {
    Test-Deadline
    $row = $null
    $fixture = $null
    $results = $null
    $witness = @{
        outerCalls = 0; innerCalls = 0; writeCalls = 0
        outerReturned = $false; innerReturned = $false
        contextError = $null; inputRecord = $null; sentRecord = $null
        innerBefore = $null; innerAfter = $null; beforeSnapshot = $null; afterSnapshot = $null
    }
    $script:report.reached = 'ReadExpectations'
    $expectations = ConvertFrom-Json -InputObject (Read-FixedText 'expectations.json') -AsHashtable
    $rows = @($expectations.cases | Where-Object { $_.id -ceq 'C06' })
    Assert-Probe ($rows.Count -eq 1) 'C06RowCount'
    $caseRow = $rows[0]
    $seed = [scriptblock]::Create((Read-FixedText 'seed.txt'))
    $script:report.reached = 'CreateOriginalFixture'
    $original = New-CapFixture -Row $caseRow -Seed $seed
    $inputA = $original.memory.error
    $sent = if ($Phase -ceq 'Direct') { $inputA } else {
        [Management.Automation.ErrorRecord]::new($inputA, $null)
    }
    $fixture = @{
        state = $original.state; memory = $original.memory; context = $original.context
        save = $original.save; diagnostic = $original.diagnostic; row = $original.row
        producer = $null
    }
    $script:phaseWitness = $witness
    $script:phaseSent = $sent
    $script:phaseMode = $Phase
    $script:phaseInner = {
        [CmdletBinding()]
        param([Management.Automation.ErrorRecord]$InputRecord,
            [Management.Automation.ErrorRecord]$Record, [hashtable]$Witness)
        $Witness.innerCalls++
        $Witness.inputRecord = $InputRecord
        $Witness.sentRecord = $Record
        $Witness.innerBefore = $Record
        $Witness.beforeSnapshot = Get-FixtureErrorSnapshot -Record $Record
        $Witness.writeCalls++
        $PSCmdlet.WriteError($Record)
        $Witness.innerAfter = $Record
        $Witness.afterSnapshot = Get-FixtureErrorSnapshot -Record $Record
        $Witness.innerReturned = $true
    }
    $fixture.producer = {
        [CmdletBinding()]
        param([hashtable]$Context)
        $script:phaseWitness.outerCalls++
        $script:phaseWitness.contextError = $Context.error
        $toSend = if ($script:phaseMode -ceq 'Direct') { $Context.error } else { $script:phaseSent }
        & $script:phaseInner -InputRecord $Context.error -Record $toSend `
            -Witness $script:phaseWitness -ErrorAction Continue
        $script:phaseWitness.outerReturned = $true
    }
    $row = [ordered]@{
        name = $Phase; status = 'Partial'; reached = 'Baseline'; observation = $null
        checks = $null; failure = $null; prefixFailure = $null
    }
    $script:active = $row
    $script:report.cases.Add($row)
    $script:report.reached = 'Baseline'
    $baseline = New-FixtureCheckBaseline -Phase $Phase -OriginalFixture $original -Fixture $fixture `
        -Expectations $expectations -InputA $inputA -SentRecord $sent
    Test-Deadline
    $script:report.reached = 'InvokeCapFixture'
    $script:fixtureCalls++
    Assert-Probe ($script:fixtureCalls -le 2) 'FixtureCallLimit'
    try {
        $results = @(Invoke-CapFixture -Fixture $fixture)
    } catch {
        Stop-OnAccessDenial $_
        $row.failure = [ordered]@{ type = $_.Exception.GetType().FullName; message = $_.Exception.Message
            fqid = $_.FullyQualifiedErrorId }
        throw
    } finally {
        if (-not $script:accessDenied -and $null -ne $fixture) {
            try {
                Assert-CapturedNoAccessDenial -Fixture $fixture -Results $results -Witness $witness
                $row.observation = Get-ActualPrefix -Fixture $fixture -Results $results -Witness $witness
            } catch {
                Stop-OnAccessDenial $_
                $row.prefixFailure = [ordered]@{ type = $_.Exception.GetType().FullName; message = $_.Exception.Message }
            }
        }
    }
    Assert-Probe ($null -eq $row.prefixFailure) 'CapturedObservationUnavailable'
    Test-Deadline
    $script:report.reached = 'IndependentChecksAndTest'
    $row.reached = 'IndependentChecksAndTest'
    Assert-Probe ($script:checksCalls -lt 2 -and $script:testCalls -lt 2) 'CheckCallLimit'
    $script:checksCalls++
    $row.checks = Assert-FixtureObservation -Baseline $baseline -Results $results -Witness $witness
    Assert-Probe ($null -eq $script:denialInspectionFailure) 'DenialInspectionIncomplete'
    $script:testCalls++
    $row.observation = Get-ActualPrefix -Fixture $fixture -Results $results -Witness $witness
    $row.status = 'Complete'
    $row.reached = 'Complete'
    $script:report.remaining = @($script:report.remaining | Where-Object { $_ -cne $Phase })
    $script:report.reached = 'Complete'
    $script:active = $null
    Test-Deadline
}
