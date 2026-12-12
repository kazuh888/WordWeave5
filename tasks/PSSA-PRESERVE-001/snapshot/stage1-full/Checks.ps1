# Independent, read-only checks over the original fixture and its single result.
# Keep this function usable for later rows: only the caller selects C07-C20 today.
function Assert-SyntheticCheck {
    param([bool]$Condition, [string]$CaseId, [string]$Item)
    if (-not $Condition) { throw [InvalidOperationException]::new("$CaseId independent check: $Item") }
}

function Test-SyntheticSameValue {
    param([AllowNull()][object]$Actual, [AllowNull()][object]$Expected)
    if ($null -eq $Actual -or $null -eq $Expected) { return $null -eq $Actual -and $null -eq $Expected }
    if ($Expected -is [array]) {
        if ($Actual -isnot [array] -or $Actual.Count -ne $Expected.Count) { return $false }
        for ($i = 0; $i -lt $Expected.Count; $i++) {
            if (-not (Test-SyntheticSameValue $Actual[$i] $Expected[$i])) { return $false }
        }
        return $true
    }
    # ConvertFrom-Json -AsHashtable represents JSON integers as Int64. The
    # capture's count fields are deliberately Int32, while ticks are Int64.
    if ($Expected -is [long] -and $Actual -is [int]) { return [long]$Actual -eq $Expected }
    if ($Actual.GetType() -ne $Expected.GetType()) { return $false }
    if ($Expected -is [string]) { return $Actual -ceq $Expected }
    return [object]::Equals($Actual, $Expected)
}

function Test-SyntheticLink {
    param([object]$Link, [object]$State)
    if ($Link -isnot [Collections.IDictionary] -or $Link.Count -ne 3 -or
        -not $Link.Contains('fromSeq') -or -not $Link.Contains('toSeq') -or -not $Link.Contains('relation') -or
        $Link.fromSeq -isnot [int] -or $Link.toSeq -isnot [int] -or $Link.relation -isnot [string] -or
        $Link.fromSeq -le 0 -or $Link.toSeq -le 0 -or $Link.fromSeq -eq $Link.toSeq -or
        $Link.fromSeq -gt $State.recordRefs.Count -or $Link.toSeq -gt $State.recordRefs.Count) { return $false }
    $left = $State.recordRefs[$Link.fromSeq - 1]
    $right = $State.recordRefs[$Link.toSeq - 1]
    if ($left -isnot [Management.Automation.ErrorRecord] -or
        $right -isnot [Management.Automation.ErrorRecord]) { return $false }
    switch -CaseSensitive ($Link.relation) {
        'SameRecord' { return [object]::ReferenceEquals($left, $right) }
        'SameException' { return [object]::ReferenceEquals($left.Exception, $right.Exception) }
        'StopWrapperRecord' {
            return (($left.Exception -is [Management.Automation.ActionPreferenceStopException] -and
                [object]::ReferenceEquals($left.Exception.ErrorRecord, $right)) -or
                ($right.Exception -is [Management.Automation.ActionPreferenceStopException] -and
                [object]::ReferenceEquals($right.Exception.ErrorRecord, $left)))
        }
        default { return $false }
    }
}

function Test-SyntheticDiagnostic {
    param([hashtable]$Fixture, [object]$Result)
    $records = @($Result.rawRecords | Where-Object { $_.kind -is [string] -and $_.kind -ceq 'Diagnostic' })
    if ($records.Count -ne 1) { return $false }
    $record = $records[0]
    if ($record.seq -isnot [int] -or $record.seq -le 0 -or
        $record.seq -gt $Fixture.state.recordRefs.Count -or
        -not [object]::ReferenceEquals($Fixture.state.recordRefs[$record.seq - 1], $Fixture.diagnostic) -or
        $record.fields -isnot [Collections.IDictionary]) { return $false }
    $fields = $record.fields
    return ($fields.Count -eq 8 -and $fields.Message -is [string] -and $fields.Message -ceq 'memory diagnostic' -and
        $fields.Severity -is [string] -and $fields.Severity -ceq $Fixture.diagnostic.Severity.ToString() -and
        $fields.RuleName -is [string] -and $fields.RuleName -ceq 'CAP.Memory.Rule' -and
        $fields.ScriptPath -is [string] -and $fields.ScriptPath -ceq 'memory-fixture.ps1' -and
        $fields.StartLine -is [int] -and $fields.StartLine -eq 1 -and
        $fields.StartColumn -is [int] -and $fields.StartColumn -eq 1 -and
        $fields.EndLine -is [int] -and $fields.EndLine -eq 1 -and
        $fields.EndColumn -is [int] -and $fields.EndColumn -eq 2)
}

function Test-SyntheticCase {
    param(
        [Parameter(Mandatory)][hashtable]$Fixture,
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Results,
        [Parameter(Mandatory)][hashtable]$Expectations,
        [Parameter(Mandatory)][hashtable]$Original
    )
    $row = $Fixture.row
    $id = if ($null -ne $row -and $row.id -is [string]) { $row.id } else { '<missing-case>' }
    Assert-SyntheticCheck ($row -is [hashtable] -and $row.expect -is [hashtable]) $id 'row/expect shape'
    Assert-SyntheticCheck ($Results.Count -eq 1 -and $Results[0] -is [hashtable]) $id 'single unfiltered result'
    $result = $Results[0]
    $state = $Fixture.state
    $memory = $Fixture.memory
    Assert-SyntheticCheck ($state -is [hashtable] -and $memory -is [hashtable] -and
        $result.counts -is [hashtable] -and $result.flags -is [hashtable] -and
        $null -ne $result.rawRecords -and $null -ne $result.links -and
        $null -ne $result.missing -and $null -ne $result.secondaryErrors) $id 'source shape'
    Assert-SyntheticCheck ($Original.id -is [string] -and $Original.id -ceq $id -and
        $Original.status -is [string] -and $Original.status -ceq 'PASS' -and
        $Original.checkedKeys -is [array] -and $Original.checkedKeys.Count -eq $row.expect.Count -and
        $Original.gateStatus -is [string] -and $Original.gateStatus -ceq $result.gateStatus -and
        $Original.captureStatus -is [string] -and $Original.captureStatus -ceq $result.captureStatus -and
        $Original.counts -is [hashtable] -and $Original.flags -is [hashtable]) $id 'original Test PASS/post-expectation return'
    foreach ($key in $row.expect.Keys) {
        Assert-SyntheticCheck ($key -is [string] -and
            @($Original.checkedKeys | Where-Object { $_ -is [string] -and $_ -ceq $key }).Count -eq 1) $id "original.checkedKeys/$key"
    }
    foreach ($key in $Original.checkedKeys) {
        Assert-SyntheticCheck ($key -is [string] -and $row.expect.ContainsKey($key)) $id 'original.checkedKeys extra'
    }
    foreach ($name in $Expectations.countKeys) {
        Assert-SyntheticCheck ($result.counts.ContainsKey($name) -and $result.counts[$name] -is [int] -and
            $Original.counts.ContainsKey($name) -and $Original.counts[$name] -is [int] -and
            $Original.counts[$name] -eq $result.counts[$name]) $id "original.counts/$name"
    }
    foreach ($name in $Expectations.flagKeys) {
        Assert-SyntheticCheck ($result.flags.ContainsKey($name) -and $result.flags[$name] -is [bool] -and
            $Original.flags.ContainsKey($name) -and $Original.flags[$name] -is [bool] -and
            $Original.flags[$name] -eq $result.flags[$name]) $id "original.flags/$name"
    }
    switch -CaseSensitive ($id) {
        'C07' {
            Assert-SyntheticCheck ($result.rawRecords.Count -ge 3 -and
                $result.rawRecords[0].seq -is [int] -and $result.rawRecords[0].seq -eq 1 -and
                $result.rawRecords[0].origin -ceq 'Pipeline' -and
                $result.rawRecords[0].kind -ceq 'Diagnostic' -and
                (Test-SyntheticDiagnostic $Fixture $result) -and
                (@($memory.events) -join ',') -ceq 'Diagnostic,Throw') $id 'diagnostic prefix/events'
            foreach ($record in $result.rawRecords) {
                Assert-SyntheticCheck ($record.seq -is [int] -and $record.seq -ge 1 -and
                    $record.seq -le $state.recordRefs.Count -and $record.origin -is [string] -and
                    $record.kind -is [string] -and $record.type -is [string]) $id 'raw seq/origin/kind/type'
            }
            foreach ($link in $result.links) {
                Assert-SyntheticCheck (Test-SyntheticLink $link $state) $id 'engine link reference'
            }
        }
        'C08' {
            Assert-SyntheticCheck ($state.recordRefs.Count -eq 2 -and
                [object]::ReferenceEquals($state.recordRefs[0], $memory.error) -and
                [object]::ReferenceEquals($state.recordRefs[1], $memory.secondError) -and
                -not [object]::ReferenceEquals($memory.error, $memory.secondError) -and
                $result.rawRecords.Count -eq 2 -and $result.rawRecords[0].kind -ceq 'Engine' -and
                $result.rawRecords[1].kind -ceq 'Engine' -and $result.links.Count -eq 0) $id 'distinct input A/second references'
        }
        'C09' {
            Assert-SyntheticCheck ($result.rawRecords.Count -ge 1 -and
                $result.rawRecords[0].origin -ceq 'Import' -and
                $state.recordRefs.Count -ge 1 -and
                [object]::ReferenceEquals($state.recordRefs[0], $memory.error) -and
                $result.flags.invokeStarted -eq $false -and $result.flags.moduleReady -eq $false) $id 'Import before invocation'
        }
        'C10' {
            Assert-SyntheticCheck ($result.rawRecords.Count -eq 0 -and
                @($result.missing | Where-Object { $_ -is [string] -and
                    $_ -ceq 'PS/module/path/hash binding mismatch (memory)' }).Count -ge 1) $id 'pre-binding mismatch retained'
        }
        'C12' {
            Assert-SyntheticCheck ($state.captureBroken -is [bool] -and $state.captureBroken -and
                $result.rawRecords.Count -eq 1 -and $state.recordRefs.Count -ge 2 -and
                [object]::ReferenceEquals($state.recordRefs[0], $Fixture.diagnostic) -and
                [object]::ReferenceEquals($state.recordRefs[1], $Fixture.context.brokenRecord)) $id 'projection failure retained prefix and broken reference'
        }
        'C17' {
            Assert-SyntheticCheck ($result.rawRecords.Count -eq 256 -and
                $state.recordRefs.Count -eq 256 -and $result.overflow -is [bool] -and $result.overflow -and
                $state.captureBroken -is [bool] -and $state.captureBroken) $id '257th occurrence overflow'
            for ($i = 0; $i -lt 256; $i++) {
                Assert-SyntheticCheck ($result.rawRecords[$i].seq -is [int] -and
                    $result.rawRecords[$i].seq -eq ($i + 1) -and
                    $result.rawRecords[$i].kind -ceq 'Diagnostic' -and
                    [object]::ReferenceEquals($state.recordRefs[$i], $Fixture.diagnostic)) $id "prefix occurrence $($i + 1)"
            }
        }
        'C19' {
            Assert-SyntheticCheck ($memory.calls.Count -eq 2 -and
                $memory.tick -is [long] -and $memory.tick -eq 10000 -and
                $result.flags.savedWithinDeadline -eq $false) $id 'post-save deadline boundary'
        }
    }
    $actual = @{}
    foreach ($key in $row.expect.Keys) {
        $value = switch -CaseSensitive ($key) {
            'captureStatus' { $result.captureStatus }
            'gateStatus' { $result.gateStatus }
            { $_ -cin $Expectations.countKeys } { $result.counts[$key] }
            { $_ -cin $Expectations.flagKeys } { $result.flags[$key] }
            'engineOccurrencesMin' { $result.counts.engineOccurrences }
            'rawCount' { [int]$result.rawRecords.Count }
            'rawCountMin' { [int]$result.rawRecords.Count }
            'linksCount' { [int]$result.links.Count }
            'errorVariableMin' { [int]@($result.rawRecords | Where-Object { $_.origin -is [string] -and $_.origin -ceq 'ErrorVariable' }).Count }
            'catchCount' { [int]@($result.rawRecords | Where-Object { $_.origin -is [string] -and $_.origin -ceq 'Catch' }).Count }
            'missingMin' { [int]$result.missing.Count }
            'originRequired' {
                $found = @($result.rawRecords | Where-Object { $_.origin -is [string] -and $_.origin -ceq $row.expect.originRequired })
                if ($found.Count -gt 0) { [string]$found[0].origin } else { $null }
            }
            'kinds' { ,([string[]]@($result.rawRecords | ForEach-Object { $_.kind })) }
            'overflow' { $result.overflow }
            'primaryIdentity' { [object]::ReferenceEquals($result.primaryError, $memory.error) }
            'secondaryIdentity' { [bool](@($result.secondaryErrors | Where-Object { [object]::ReferenceEquals($_, $memory.secondError) }).Count -ge 1) }
            'saveErrorSecondary' { [bool](@($result.secondaryErrors | Where-Object { [object]::ReferenceEquals($_, $memory.saveError) }).Count -ge 1) }
            'distinctErrorReferences' { [bool]($state.recordRefs.Count -eq 2 -and -not [object]::ReferenceEquals($state.recordRefs[0], $state.recordRefs[1])) }
            'diagnosticPreserved' {
                [bool]((Test-SyntheticDiagnostic $Fixture $result) -and
                    (@($memory.events) -join ',') -ceq 'Diagnostic,Throw')
            }
            'engineReferenceLinked' {
                $valid = $result.links.Count -ge 1 -and $result.counts.engineGroups -eq 1
                foreach ($link in $result.links) { if (-not (Test-SyntheticLink $link $state)) { $valid = $false } }
                [bool]$valid
            }
            'prefixPreserved' {
                [bool]($result.rawRecords.Count -ge 1 -and $result.rawRecords[0].kind -ceq 'Diagnostic' -and
                    $state.recordRefs.Count -ge 1 -and [object]::ReferenceEquals($state.recordRefs[0], $Fixture.diagnostic))
            }
            'failedRecordReference' {
                [bool]($Fixture.context -is [hashtable] -and $Fixture.context.ContainsKey('brokenRecord') -and
                    @($state.recordRefs | Where-Object { [object]::ReferenceEquals($_, $Fixture.context.brokenRecord) }).Count -ge 1)
            }
            'partialPreserved' {
                $ok = $memory.partial -is [byte[]] -and $memory.partial.Length -gt 0 -and
                    $memory.calls.Count -eq 1 -and $memory.files.Count -eq 1
                if ($ok) {
                    $call = $memory.calls[0]
                    $ok = $call.bytes -is [byte[]] -and $memory.files.ContainsKey($call.path) -and
                        $memory.files[$call.path] -is [byte[]] -and
                        [Convert]::ToBase64String($memory.files[$call.path]) -ceq [Convert]::ToBase64String($memory.partial) -and
                        $memory.partial.Length -lt $call.bytes.Length
                }
                [bool]$ok
            }
            'saveCalls' { [int]$memory.calls.Count }
            'clockTick' { $memory.tick }
            'followup' {
                $ledger = $memory.c16Ledger
                Assert-SyntheticCheck ($Fixture.c16Binding -is [hashtable] -and
                    $Fixture.c16Binding.status -ceq 'Bound' -and
                    $Fixture.c16Binding.collector.status -ceq 'Bound' -and
                    $Fixture.c16Binding.caller.status -ceq 'Bound' -and
                    $ledger -is [hashtable] -and $ledger.CollectorCalls -is [int] -and
                    $ledger.CollectorCalls -eq 1 -and $ledger.AssertionsCalls -is [int] -and
                    $ledger.AssertionsCalls -eq 0 -and $ledger.exits.Count -eq 2 -and
                    $ledger.exits[0].stage -ceq 'Collector' -and $ledger.exits[0].code -is [int] -and
                    $ledger.exits[0].code -eq 2 -and $ledger.exits[1].stage -ceq 'Caller' -and
                    $ledger.exits[1].code -is [int] -and $ledger.exits[1].code -eq 2 -and
                    [object]::ReferenceEquals($ledger.captureResult, $result) -and
                    $memory.tick -eq 30000 -and $memory.calls.Count -eq 0) $id 'followup/C16 real binding and ledger'
                $memory.followup
            }
            'diskCandidateNotAcceptance' {
                $saved = @($memory.calls | Where-Object { [IO.Path]::GetFileName($_.path) -ceq 'result.json' })
                $ok = $saved.Count -eq 1 -and $saved[0].bytes -is [byte[]]
                if ($ok) {
                    $document = [Text.Encoding]::UTF8.GetString($saved[0].bytes) | ConvertFrom-Json -AsHashtable
                    $ok = $document.gateCandidate -is [bool] -and $document.gateCandidate -and
                        $result.gateStatus -ceq 'FAIL' -and $result.flags.savedWithinDeadline -is [bool] -and
                        -not $result.flags.savedWithinDeadline -and $memory.tick -eq 10000
                }
                [bool]$ok
            }
            default { throw [InvalidOperationException]::new("$id independent check: unsupported key $key") }
        }
        Assert-SyntheticCheck ($null -ne $value) $id "$key missing/null"
        if ($key -cin $Expectations.countKeys -or $key -in @('engineOccurrencesMin', 'rawCount',
            'rawCountMin', 'linksCount', 'errorVariableMin', 'catchCount', 'missingMin', 'saveCalls')) {
            Assert-SyntheticCheck ($value -is [int] -and $row.expect[$key] -is [long]) $id "$key Int32/JSON integer"
        }
        elseif ($key -ceq 'clockTick') {
            Assert-SyntheticCheck ($value -is [long] -and $row.expect[$key] -is [long]) $id 'clockTick Int64'
        }
        if ($key -in @('engineOccurrencesMin', 'rawCountMin', 'errorVariableMin', 'missingMin')) {
            Assert-SyntheticCheck ($value -is [int] -and $row.expect[$key] -is [long] -and
                $value -ge $row.expect[$key]) $id "$key lower bound"
        }
        else {
            Assert-SyntheticCheck (Test-SyntheticSameValue $value $row.expect[$key]) $id "$key expected value/type"
        }
        $actual[$key] = $value
    }
    Assert-SyntheticCheck ($actual.Count -eq $row.expect.Count) $id 'actual exact key count'
    return @{ status = 'PASS'; actual = $actual }
}
