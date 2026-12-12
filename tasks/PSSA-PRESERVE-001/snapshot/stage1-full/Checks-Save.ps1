# Independent C13 partial-save checks. Never read wrapper.ErrorRecord again.
function Test-SyntheticSaveKeys {
    param([object]$Value, [string[]]$Names)
    if ($Value -isnot [Collections.IDictionary] -or $Value.Count -ne $Names.Count) { return $false }
    foreach ($name in $Names) {
        if (@($Value.Keys | Where-Object { $_ -is [string] -and $_ -ceq $name }).Count -ne 1) {
            return $false
        }
    }
    return $true
}

function Inspect-SyntheticSave {
    param([Parameter(Mandatory)][hashtable]$Fixture,
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Results,
        [Parameter(Mandatory)][hashtable]$Before)
    $view = @{ case = $null; eventCount = $null; wrapperType = $null
        projectionType = $null; caughtType = $null; secondaryCount = $null
        primarySameA = $null; projectionSameS = $null; caughtSameS = $null
        caughtSameExceptionS = $null; projectionAt0 = $null; caughtAt1 = $null }
    if ($Fixture.row -is [hashtable] -and $Fixture.row.id -is [string]) { $view.case = $Fixture.row.id }
    if ($Fixture.state -isnot [hashtable] -or $Results.Count -ne 1 -or
        $Results[0] -isnot [hashtable]) { return $view }
    $state = $Fixture.state
    $result = $Results[0]
    if ($state.ContainsKey('saveEvents') -and $null -ne $state.saveEvents) {
        $view.eventCount = [int]$state.saveEvents.Count
    }
    if ($null -ne $result.secondaryErrors) {
        $view.secondaryCount = [int]$result.secondaryErrors.Count
    }
    if ($Before.ContainsKey('inputError')) {
        $view.primarySameA = [object]::ReferenceEquals($result.primaryError, $Before.inputError)
    }
    if ($view.eventCount -ne 1 -or $state.saveEvents[0] -isnot [Collections.IDictionary]) { return $view }
    $event = $state.saveEvents[0]
    if ($null -ne $event.wrapper) { $view.wrapperType = $event.wrapper.GetType().FullName }
    if ($null -ne $event.projection) { $view.projectionType = $event.projection.GetType().FullName }
    if ($null -ne $event.caught) { $view.caughtType = $event.caught.GetType().FullName }
    if ($Before.ContainsKey('saveError')) {
        $view.projectionSameS = [object]::ReferenceEquals($event.projection, $Before.saveError)
        $view.caughtSameS = [object]::ReferenceEquals($event.caught, $Before.saveError)
        if ($event.caught -is [Management.Automation.ErrorRecord] -and
            $Before.saveError -is [Management.Automation.ErrorRecord]) {
            $view.caughtSameExceptionS = [object]::ReferenceEquals($event.caught.Exception, $Before.saveError.Exception)
        }
    }
    if ($result.secondaryErrors.Count -ge 1) {
        $view.projectionAt0 = [object]::ReferenceEquals($result.secondaryErrors[0], $event.projection)
    }
    if ($result.secondaryErrors.Count -ge 2) {
        $view.caughtAt1 = [object]::ReferenceEquals($result.secondaryErrors[1], $event.caught)
    }
    return $view
}

function Assert-SyntheticSave {
    param([Parameter(Mandatory)][hashtable]$Fixture,
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Results,
        [Parameter(Mandatory)][hashtable]$Before)
    $id = if ($Fixture.row -is [hashtable] -and $Fixture.row.id -is [string]) {
        $Fixture.row.id
    } else { '<missing-case>' }
    if ($Fixture.state -isnot [hashtable] -or $Results.Count -ne 1 -or
        $Results[0] -isnot [hashtable]) {
        throw [InvalidOperationException]::new("$id save: FixtureResult")
    }
    $state = $Fixture.state
    if ($id -cne 'C13') {
        if ($state.ContainsKey('saveEvents')) {
            throw [InvalidOperationException]::new("$id save: UnexpectedEvents")
        }
        return
    }
    $result = $Results[0]
    $memory = $Fixture.memory
    if ($memory -isnot [hashtable] -or
        -not $Before.ContainsKey('inputError') -or -not $Before.ContainsKey('saveError') -or
        $Before.inputError -isnot [Management.Automation.ErrorRecord] -or
        $Before.saveError -isnot [Management.Automation.ErrorRecord] -or
        -not [object]::ReferenceEquals($Before.inputError, $memory.error) -or
        -not [object]::ReferenceEquals($Before.saveError, $memory.saveError) -or
        [object]::ReferenceEquals($Before.inputError, $Before.saveError) -or
        [object]::ReferenceEquals($Before.inputError.Exception, $Before.saveError.Exception)) {
        throw [InvalidOperationException]::new('C13 save: BeforeAnchors')
    }
    if (-not $state.ContainsKey('saveEvents') -or
        $state.saveEvents -isnot [Collections.Generic.List[hashtable]] -or
        $state.saveEvents.Count -ne 1 -or
        -not (Test-SyntheticSaveKeys $state.saveEvents[0] @('wrapper', 'projection', 'caught'))) {
        throw [InvalidOperationException]::new('C13 save: MissingEvents')
    }
    $event = $state.saveEvents[0]
    if ($event.wrapper -isnot [Management.Automation.CmdletInvocationException] -or
        $event.wrapper.GetType() -ne [Management.Automation.CmdletInvocationException]) {
        throw [InvalidOperationException]::new('C13 save: WrapperType')
    }
    if ($event.projection -isnot [Management.Automation.ErrorRecord] -or
        -not [object]::ReferenceEquals($event.projection, $Before.saveError)) {
        throw [InvalidOperationException]::new('C13 save: ProjectionIdentity')
    }
    $cached = $null
    if ($null -eq $script:evProjectionCache -or
        -not $script:evProjectionCache.TryGetValue($event.wrapper, [ref]$cached) -or
        -not [object]::ReferenceEquals($cached, $event)) {
        throw [InvalidOperationException]::new('C13 save: CacheEntry')
    }
    if ($event.caught -isnot [Management.Automation.ErrorRecord] -or
        [object]::ReferenceEquals($event.caught, $Before.saveError) -or
        -not [object]::ReferenceEquals($event.caught.Exception, $Before.saveError.Exception) -or
        $event.caught.FullyQualifiedErrorId -cne 'CAP.Memory.Save' -or
        $event.projection.FullyQualifiedErrorId -cne 'CAP.Memory.Save') {
        throw [InvalidOperationException]::new('C13 save: CaughtRecord')
    }
    if ($state.secondaryErrors.Count -ne 2 -or $result.secondaryErrors.Count -ne 2 -or
        -not [object]::ReferenceEquals($state.secondaryErrors[0], $event.projection) -or
        -not [object]::ReferenceEquals($state.secondaryErrors[1], $event.caught) -or
        -not [object]::ReferenceEquals($result.secondaryErrors[0], $event.projection) -or
        -not [object]::ReferenceEquals($result.secondaryErrors[1], $event.caught)) {
        throw [InvalidOperationException]::new('C13 save: SecondaryOrder')
    }
    if ($state.recordRefs.Count -ne 1 -or $state.records.Count -ne 1 -or
        $result.rawRecords.Count -ne 1 -or
        -not [object]::ReferenceEquals($state.recordRefs[0], $Before.inputError) -or
        -not [object]::ReferenceEquals($state.primaryError, $Before.inputError) -or
        -not [object]::ReferenceEquals($result.primaryError, $Before.inputError) -or
        $result.rawRecords[0].seq -isnot [int] -or $result.rawRecords[0].seq -ne 1 -or
        $result.rawRecords[0].origin -cne 'Pipeline' -or
        $result.rawRecords[0].kind -cne 'Engine' -or
        $result.rawRecords[0].type -cne $Before.inputError.GetType().FullName -or
        $result.rawRecords[0].fields.fullyQualifiedErrorId -cne $Before.inputError.FullyQualifiedErrorId -or
        $result.captureStatus -cne 'Complete' -or $result.gateStatus -cne 'FAIL') {
        throw [InvalidOperationException]::new('C13 save: PrimaryAndRaw')
    }
    if ($memory.calls.Count -ne 1 -or $memory.files.Count -ne 1 -or
        $memory.calls[0].path -isnot [string] -or
        [IO.Path]::GetFileName($memory.calls[0].path) -cne 'raw.json' -or
        $memory.calls[0].bytes -isnot [byte[]] -or
        $memory.calls[0].bytes.Length -le 16 -or
        $memory.partial -isnot [byte[]] -or $memory.partial.Length -ne 16 -or
        -not $memory.files.ContainsKey($memory.calls[0].path) -or
        $memory.files[$memory.calls[0].path] -isnot [byte[]] -or
        $memory.files[$memory.calls[0].path].Length -ne 16) {
        throw [InvalidOperationException]::new('C13 save: PartialBytes')
    }
    $expected = [byte[]]$memory.calls[0].bytes[0..15]
    if ([Convert]::ToBase64String($memory.partial) -cne [Convert]::ToBase64String($expected) -or
        [Convert]::ToBase64String($memory.files[$memory.calls[0].path]) -cne
            [Convert]::ToBase64String($memory.partial)) {
        throw [InvalidOperationException]::new('C13 save: PartialBytes')
    }
    if ($result.artifacts.Count -ne 1 -or $state.artifacts.Count -ne 1 -or
        -not (Test-SyntheticSaveKeys $result.artifacts[0] @('kind', 'path', 'sha256', 'length', 'status')) -or
        $result.artifacts[0].kind -cne 'Raw' -or
        $result.artifacts[0].path -cne $memory.calls[0].path -or
        $result.artifacts[0].status -cne 'Incomplete' -or
        $null -ne $result.artifacts[0].sha256 -or
        $null -ne $result.artifacts[0].length -or
        -not [object]::ReferenceEquals($state.artifacts[0], $result.artifacts[0]) -or
        $result.flags.savedWithinDeadline -isnot [bool] -or
        $result.flags.savedWithinDeadline -or
        @($result.missing | Where-Object { $_ -is [string] -and
            $_ -ceq 'Capture finalization/save failed; partial files preserved and no retry' }).Count -ne 1) {
        throw [InvalidOperationException]::new('C13 save: IncompleteArtifact')
    }
}
