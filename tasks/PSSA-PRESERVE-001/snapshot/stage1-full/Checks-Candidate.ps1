# Read-only independent checks for the bounded C07 ErrorVariable adaptation.
# Do not read CmdletInvocationException.ErrorRecord here: the candidate already
# captured its one allowed public-property read in state.evWrappers.
function Test-CandidateRefLink {
    param([object]$Link, [object]$State, [int]$EvSeq, [int]$CatchSeq)
    if ($Link -isnot [Collections.IDictionary] -or $Link.Count -ne 3 -or
        -not $Link.Contains('fromSeq') -or -not $Link.Contains('toSeq') -or
        -not $Link.Contains('relation') -or $Link.fromSeq -isnot [int] -or
        $Link.toSeq -isnot [int] -or $Link.relation -isnot [string] -or
        -not (($Link.fromSeq -eq $EvSeq -and $Link.toSeq -eq $CatchSeq) -or
            ($Link.fromSeq -eq $CatchSeq -and $Link.toSeq -eq $EvSeq)) -or
        $Link.fromSeq -le 0 -or $Link.toSeq -le 0 -or
        $Link.fromSeq -gt $State.recordRefs.Count -or
        $Link.toSeq -gt $State.recordRefs.Count) { return $false }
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

function Inspect-SyntheticWrapper {
    param([Parameter(Mandatory)][hashtable]$Fixture,
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Results)
    $view = @{ case = $null; sidecarCreated = $null; seq = $null; origin = $null
        kind = $null; wrapperType = $null; rawType = $null; projectionType = $null
        sameProjectionRecordRef = $null; sameProjectionCatchRecord = $null
        sameProjectionCatchException = $null; sameProjectionARecord = $null
        sameProjectionAException = $null; sameCatchARecord = $null
        sameCatchAException = $null; linkCount = $null; linksBacked = $null }
    if ($Fixture.row -is [hashtable] -and $Fixture.row.id -is [string]) { $view.case = $Fixture.row.id }
    if ($Fixture.state -isnot [hashtable]) { return $view }
    $state = $Fixture.state
    $view.sidecarCreated = [bool]$state.ContainsKey('evWrappers')
    if ($Results.Count -ne 1 -or $Results[0] -isnot [hashtable]) { return $view }
    $result = $Results[0]
    if ($null -ne $result.links) { $view.linkCount = [int]$result.links.Count }
    if (-not $view.sidecarCreated -or $state.evWrappers -isnot [hashtable] -or
        $state.evWrappers.Count -ne 1) { return $view }
    $seq = @($state.evWrappers.Keys)[0]
    if ($seq -isnot [int] -or $seq -le 0 -or $seq -gt $state.recordRefs.Count -or
        $seq -gt $result.rawRecords.Count) { return $view }
    $entry = $state.evWrappers[$seq]
    if ($entry -isnot [hashtable]) { return $view }
    $view.seq = $seq
    $raw = $result.rawRecords[$seq - 1]
    if ($raw -is [Collections.IDictionary]) {
        if ($raw.origin -is [string]) { $view.origin = $raw.origin }
        if ($raw.kind -is [string]) { $view.kind = $raw.kind }
        if ($raw.type -is [string]) { $view.rawType = $raw.type }
    }
    $wrapper = $entry.wrapper
    $projection = $entry.projection
    if ($null -ne $wrapper) { $view.wrapperType = $wrapper.GetType().FullName }
    if ($null -ne $projection) { $view.projectionType = $projection.GetType().FullName }
    $view.sameProjectionRecordRef = [object]::ReferenceEquals($projection, $state.recordRefs[$seq - 1])
    if ($Fixture.memory -is [hashtable]) {
        $view.sameProjectionARecord = [object]::ReferenceEquals($projection, $Fixture.memory.error)
        if ($projection -is [Management.Automation.ErrorRecord] -and
            $Fixture.memory.error -is [Management.Automation.ErrorRecord]) {
            $view.sameProjectionAException = [object]::ReferenceEquals($projection.Exception, $Fixture.memory.error.Exception)
        }
    }
    $catch = @($result.rawRecords | Where-Object { $_.origin -is [string] -and $_.origin -ceq 'Catch' })
    if ($catch.Count -ne 1 -or $catch[0].seq -isnot [int] -or
        $catch[0].seq -le 0 -or $catch[0].seq -gt $state.recordRefs.Count) { return $view }
    $catchSeq = $catch[0].seq
    $catchRecord = $state.recordRefs[$catchSeq - 1]
    $view.sameProjectionCatchRecord = [object]::ReferenceEquals($projection, $catchRecord)
    if ($projection -is [Management.Automation.ErrorRecord] -and
        $catchRecord -is [Management.Automation.ErrorRecord]) {
        $view.sameProjectionCatchException = [object]::ReferenceEquals($projection.Exception, $catchRecord.Exception)
    }
    if ($Fixture.memory -is [hashtable]) {
        $view.sameCatchARecord = [object]::ReferenceEquals($catchRecord, $Fixture.memory.error)
        if ($catchRecord -is [Management.Automation.ErrorRecord] -and
            $Fixture.memory.error -is [Management.Automation.ErrorRecord]) {
            $view.sameCatchAException = [object]::ReferenceEquals($catchRecord.Exception, $Fixture.memory.error.Exception)
        }
    }
    $valid = $false
    foreach ($link in $result.links) {
        if (Test-CandidateRefLink $link $state $seq $catchSeq) { $valid = $true }
    }
    $view.linksBacked = $valid
    return $view
}

function Test-CandidateExactKeys {
    param([object]$Value, [string[]]$Names)
    if ($Value -isnot [Collections.IDictionary] -or $Value.Count -ne $Names.Count) { return $false }
    foreach ($name in $Names) {
        if (@($Value.Keys | Where-Object { $_ -is [string] -and $_ -ceq $name }).Count -ne 1) {
            return $false
        }
    }
    return $true
}

function Test-CandidateSavedValue {
    param([AllowNull()][object]$Saved, [AllowNull()][object]$Live)
    if ($null -eq $Saved -or $null -eq $Live) { return $null -eq $Saved -and $null -eq $Live }
    if ($Live -is [Collections.IDictionary]) {
        if ($Saved -isnot [Collections.IDictionary] -or $Saved.Count -ne $Live.Count) { return $false }
        foreach ($key in $Live.Keys) {
            if (@($Saved.Keys | Where-Object { $_ -is [string] -and $_ -ceq $key }).Count -ne 1 -or
                -not (Test-CandidateSavedValue $Saved[$key] $Live[$key])) { return $false }
        }
        return $true
    }
    if ($Live -is [array]) {
        if ($Saved -isnot [array] -or $Saved.Count -ne $Live.Count) { return $false }
        for ($i = 0; $i -lt $Live.Count; $i++) {
            if (-not (Test-CandidateSavedValue $Saved[$i] $Live[$i])) { return $false }
        }
        return $true
    }
    if (($Saved -is [long] -and $Live -is [int]) -or
        ($Saved -is [int] -and $Live -is [long])) { return [long]$Saved -eq [long]$Live }
    if ($Saved.GetType() -ne $Live.GetType()) { return $false }
    if ($Live -is [string]) { return $Saved -ceq $Live }
    return [object]::Equals($Saved, $Live)
}

function Assert-CandidateSavedC07 {
    param([hashtable]$Fixture, [hashtable]$Result, [object]$Projection)
    $state = $Fixture.state
    $memory = $Fixture.memory
    if ($memory.calls.Count -ne 2 -or $memory.files.Count -ne 2 -or
        $null -ne $memory.partial -or $Result.artifacts.Count -ne 2 -or
        $state.artifacts.Count -ne 2 -or
        $Result.flags.savedWithinDeadline -isnot [bool] -or
        -not $Result.flags.savedWithinDeadline -or
        -not [object]::ReferenceEquals($Result.primaryError, $Projection)) {
        throw [InvalidOperationException]::new('C07 candidate check: raw/result saves or primary reference')
    }
    $docs = @{}
    $artifacts = @{}
    for ($i = 0; $i -lt 2; $i++) {
        $kind = @('Raw', 'Result')[$i]
        $name = $kind.ToLowerInvariant() + '.json'
        $path = [IO.Path]::Combine($state.outputRoot, $name)
        $call = $memory.calls[$i]
        $artifact = $Result.artifacts[$i]
        if (-not (Test-CandidateExactKeys $call @('path', 'bytes', 'tick')) -or
            -not (Test-CandidateExactKeys $artifact @('kind', 'path', 'sha256', 'length', 'status')) -or
            $call.path -cne $path -or $call.bytes -isnot [byte[]] -or
            -not $memory.files.ContainsKey($path) -or $memory.files[$path] -isnot [byte[]] -or
            $artifact.kind -cne $kind -or $artifact.path -cne $path -or
            $artifact.status -cne 'Saved' -or $artifact.length -isnot [long] -or
            $artifact.sha256 -isnot [string] -or
            -not [object]::ReferenceEquals($state.artifacts[$i], $artifact)) {
            throw [InvalidOperationException]::new("C07 candidate check: $kind save shape/order")
        }
        $bytes = $memory.files[$path]
        $hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
        if ([Convert]::ToBase64String($bytes) -cne [Convert]::ToBase64String($call.bytes) -or
            $artifact.length -ne $bytes.LongLength -or $artifact.sha256 -cne $hash) {
            throw [InvalidOperationException]::new("C07 candidate check: $kind saved bytes/hash/length")
        }
        $decoder = [Text.UTF8Encoding]::new($false, $true)
        $docs[$kind] = ConvertFrom-Json -InputObject ($decoder.GetString($bytes)) -AsHashtable
        $artifacts[$kind] = $artifact
    }
    $raw = $docs.Raw
    $savedResult = $docs.Result
    if (-not (Test-CandidateExactKeys $raw @('schemaVersion', 'targetPath', 'records', 'links',
        'overflow', 'truncation', 'missing')) -or
        $raw.schemaVersion -isnot [long] -or $raw.schemaVersion -ne 1 -or
        $raw.targetPath -cne $state.targetPath -or $raw.records -isnot [array] -or
        $raw.records.Count -ne 3 -or
        -not (Test-CandidateSavedValue $raw.records $Result.rawRecords) -or
        -not (Test-CandidateSavedValue $raw.links $Result.links) -or
        -not (Test-CandidateSavedValue $raw.overflow $Result.overflow) -or
        -not (Test-CandidateSavedValue $raw.truncation $Result.truncation) -or
        -not (Test-CandidateSavedValue $raw.missing $Result.missing)) {
        throw [InvalidOperationException]::new('C07 candidate check: raw saved schema/records/links')
    }
    $ev = $raw.records[1]
    if (-not (Test-CandidateExactKeys $ev @('seq', 'origin', 'type', 'kind', 'fields')) -or
        $ev.seq -isnot [long] -or $ev.seq -ne 2 -or
        $ev.origin -cne 'ErrorVariable' -or $ev.kind -cne 'Engine' -or
        $ev.type -cne $Fixture.state.evWrappers[2].wrapper.GetType().FullName -or
        -not (Test-CandidateExactKeys $ev.fields @('exceptionType', 'hResult',
            'fullyQualifiedErrorId', 'category', 'message', 'exceptionStack',
            'scriptStack', 'position', 'innerType', 'innerHResult')) -or
        -not (Test-CandidateSavedValue $ev.fields $Result.rawRecords[1].fields)) {
        throw [InvalidOperationException]::new('C07 candidate check: saved EV type/10 projected fields')
    }
    if (-not (Test-CandidateExactKeys $savedResult @('schemaVersion', 'targetPath',
        'gateCandidate', 'flags', 'counts', 'rawFile', 'links', 'primaryError',
        'secondaryErrors', 'missing')) -or
        $savedResult.schemaVersion -isnot [long] -or $savedResult.schemaVersion -ne 1 -or
        $savedResult.targetPath -cne $state.targetPath -or
        $savedResult.gateCandidate -isnot [bool] -or $savedResult.gateCandidate -or
        -not (Test-CandidateExactKeys $savedResult.rawFile @('path', 'sha256', 'length')) -or
        $savedResult.rawFile.path -cne $artifacts.Raw.path -or
        $savedResult.rawFile.sha256 -cne $artifacts.Raw.sha256 -or
        $savedResult.rawFile.length -isnot [long] -or
        $savedResult.rawFile.length -ne $artifacts.Raw.length -or
        -not (Test-CandidateSavedValue $savedResult.counts $Result.counts) -or
        -not (Test-CandidateSavedValue $savedResult.links $Result.links) -or
        -not (Test-CandidateSavedValue $savedResult.primaryError $Result.rawRecords[1].fields) -or
        -not (Test-CandidateSavedValue $savedResult.missing $Result.missing)) {
        throw [InvalidOperationException]::new('C07 candidate check: result saved schema/raw receipt/content')
    }
    $savedFlags = $Result.flags.Clone()
    $savedFlags.savedWithinDeadline = $false
    if (-not (Test-CandidateSavedValue $savedResult.flags $savedFlags) -or
        $savedResult.secondaryErrors -isnot [array] -or
        $savedResult.secondaryErrors.Count -ne $Result.secondaryErrors.Count) {
        throw [InvalidOperationException]::new('C07 candidate check: saved flags/secondary count')
    }
    for ($i = 0; $i -lt $Result.secondaryErrors.Count; $i++) {
        $found = $false
        for ($j = 0; $j -lt $state.recordRefs.Count; $j++) {
            if ([object]::ReferenceEquals($Result.secondaryErrors[$i], $state.recordRefs[$j]) -and
                (Test-CandidateSavedValue $savedResult.secondaryErrors[$i] $Result.rawRecords[$j].fields)) {
                $found = $true
                break
            }
        }
        if (-not $found) {
            throw [InvalidOperationException]::new('C07 candidate check: saved secondary error projection')
        }
    }
}

function Assert-SyntheticWrapper {
    param([Parameter(Mandatory)][hashtable]$Fixture,
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Results)
    $id = if ($Fixture.row -is [hashtable] -and $Fixture.row.id -is [string]) {
        $Fixture.row.id
    } else { '<missing-case>' }
    if ($Results.Count -ne 1 -or $Results[0] -isnot [hashtable] -or
        $Fixture.state -isnot [hashtable] -or $Fixture.memory -isnot [hashtable]) {
        throw [InvalidOperationException]::new("$id candidate check: fixture/result shape")
    }
    $result = $Results[0]
    $state = $Fixture.state
    $memory = $Fixture.memory
    if ($id -cne 'C07') {
        if ($state.ContainsKey('evWrappers')) {
            throw [InvalidOperationException]::new("$id candidate check: non-target sidecar created")
        }
        if ($id -ceq 'C08' -and ($state.recordRefs.Count -ne 2 -or
            -not [object]::ReferenceEquals($state.recordRefs[0], $memory.error) -or
            -not [object]::ReferenceEquals($state.recordRefs[1], $memory.secondError) -or
            $result.links.Count -ne 0)) {
            throw [InvalidOperationException]::new('C08 candidate check: distinct errors changed')
        }
        if ($id -ceq 'C11' -and ($result.rawRecords.Count -ne 1 -or
            $result.rawRecords[0].kind -cne 'Unknown' -or
            $state.recordRefs.Count -ne 1 -or
            $state.recordRefs[0].GetType().FullName -cne $result.rawRecords[0].type)) {
            throw [InvalidOperationException]::new('C11 candidate check: Unknown route changed')
        }
        return
    }
    if (-not $state.ContainsKey('evWrappers') -or $state.evWrappers -isnot [hashtable] -or
        $state.evWrappers.Count -ne 1 -or -not $state.evWrappers.ContainsKey([int]2) -or
        $state.evWrappers[2] -isnot [hashtable]) {
        throw [InvalidOperationException]::new('C07 candidate check: EV sidecar/seq')
    }
    $entry = $state.evWrappers[2]
    $wrapper = $entry.wrapper
    $projection = $entry.projection
    if ($wrapper -isnot [Management.Automation.CmdletInvocationException] -or
        $wrapper.GetType() -ne [Management.Automation.CmdletInvocationException] -or
        $projection -isnot [Management.Automation.ErrorRecord] -or
        $state.recordRefs.Count -ne 3 -or $result.rawRecords.Count -ne 3 -or
        -not [object]::ReferenceEquals($state.recordRefs[1], $projection)) {
        throw [InvalidOperationException]::new('C07 candidate check: exact wrapper and captured projection')
    }
    $first = $result.rawRecords[0]
    $ev = $result.rawRecords[1]
    $catch = $result.rawRecords[2]
    $catchRecord = $state.recordRefs[2]
    if ($first.seq -isnot [int] -or $first.seq -ne 1 -or $first.origin -cne 'Pipeline' -or
        $first.kind -cne 'Diagnostic' -or -not [object]::ReferenceEquals($state.recordRefs[0], $Fixture.diagnostic) -or
        $ev.seq -isnot [int] -or $ev.seq -ne 2 -or $ev.origin -cne 'ErrorVariable' -or
        $ev.kind -cne 'Engine' -or $ev.type -cne $wrapper.GetType().FullName -or
        $ev.fields -isnot [Collections.IDictionary] -or
        $ev.fields.exceptionType -cne $projection.Exception.GetType().FullName -or
        $ev.fields.fullyQualifiedErrorId -cne $projection.FullyQualifiedErrorId -or
        $catch.seq -isnot [int] -or $catch.seq -ne 3 -or $catch.origin -cne 'Catch' -or
        $catch.kind -cne 'Engine' -or $catchRecord -isnot [Management.Automation.ErrorRecord] -or
        $catch.type -cne $catchRecord.GetType().FullName -or
        $result.counts.engineOccurrences -isnot [int] -or $result.counts.engineOccurrences -lt 2 -or
        $result.counts.unknown -isnot [int] -or $result.counts.unknown -ne 0 -or
        $result.counts.engineGroups -isnot [int] -or $result.counts.engineGroups -ne 1) {
        throw [InvalidOperationException]::new('C07 candidate check: raw order/type/projection fields')
    }
    $linked = $false
    foreach ($link in $result.links) {
        if (Test-CandidateRefLink $link $state 2 3) { $linked = $true }
        else { throw [InvalidOperationException]::new('C07 candidate check: unbacked link') }
    }
    if (-not $linked -or $result.gateStatus -cne 'FAIL' -or $result.captureStatus -cne 'Incomplete' -or
        $memory.events.Count -ne 2 -or $memory.events[0] -cne 'Diagnostic' -or
        $memory.events[1] -cne 'Throw' -or
        -not [object]::ReferenceEquals($catchRecord.Exception, $memory.error.Exception)) {
        throw [InvalidOperationException]::new('C07 candidate check: link/events/A exception')
    }
    Assert-CandidateSavedC07 -Fixture $Fixture -Result $result -Projection $projection
}
