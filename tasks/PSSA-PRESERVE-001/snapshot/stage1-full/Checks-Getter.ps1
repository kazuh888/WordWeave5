# C12-only checks. Never read the ScriptProperty Value or invoke ToString/getter.
function Get-SyntheticGetterCause {
    param([AllowNull()][object]$Primary)
    $view = @{ types = $null; messages = $null; exactGetterCause = $null; complete = $null }
    if ($Primary -isnot [Management.Automation.ErrorRecord] -or
        $Primary.Exception -isnot [Exception]) { return $view }
    $types = [Collections.Generic.List[string]]::new()
    $messages = [Collections.Generic.List[string]]::new()
    $seen = [Collections.Generic.List[Exception]]::new()
    $cause = $Primary.Exception
    $found = $false
    $complete = $true
    while ($null -ne $cause) {
        if ($seen.Count -ge 16) { $complete = $false; break }
        foreach ($prior in $seen) {
            if ([object]::ReferenceEquals($prior, $cause)) { $complete = $false; break }
        }
        if (-not $complete) { break }
        $seen.Add($cause)
        $types.Add($cause.GetType().FullName)
        $messages.Add($cause.Message)
        if ($cause -is [Management.Automation.RuntimeException] -and
            $cause.Message -ceq 'CAP.Memory.Getter') { $found = $true }
        $cause = $cause.InnerException
    }
    $view.types = [string[]]$types.ToArray()
    $view.messages = [string[]]$messages.ToArray()
    $view.exactGetterCause = $found
    $view.complete = $complete
    return $view
}

function Inspect-SyntheticGetter {
    param([Parameter(Mandatory)][hashtable]$Fixture,
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Results,
        [Parameter(Mandatory)][hashtable]$Before)
    $view = @{ case = $null; sameBroken = $null; sameGetterScript = $null
        rawCount = $null; stateRawCount = $null; recordRefCount = $null
        prefixRefSame = $null; brokenRefAt2 = $null; captureBroken = $null
        stateCaptureComplete = $null; resultCaptureComplete = $null
        missingCount = $null; primaryType = $null; primarySame = $null
        exceptionTypes = $null; exceptionMessages = $null
        exactGetterCause = $null; causeChainComplete = $null }
    if ($Fixture.row -is [hashtable] -and $Fixture.row.id -is [string]) { $view.case = $Fixture.row.id }
    if ($Fixture.context -is [hashtable] -and $Before.ContainsKey('brokenRecord')) {
        $view.sameBroken = [object]::ReferenceEquals($Fixture.context.brokenRecord, $Before.brokenRecord)
    }
    if ($Before.ContainsKey('getterScript') -and $Before.brokenRecord -is [psobject]) {
        $property = $Before.brokenRecord.PSObject.Properties['Value']
        if ($property -is [Management.Automation.PSScriptProperty]) {
            $view.sameGetterScript = [object]::ReferenceEquals($Before.getterScript, $property.GetterScript)
        }
    }
    if ($Fixture.state -isnot [hashtable]) { return $view }
    $state = $Fixture.state
    if ($null -ne $state.records) { $view.stateRawCount = [int]$state.records.Count }
    if ($null -ne $state.recordRefs) {
        $view.recordRefCount = [int]$state.recordRefs.Count
        if ($state.recordRefs.Count -ge 1) {
            $view.prefixRefSame = [object]::ReferenceEquals($state.recordRefs[0], $Fixture.diagnostic)
        }
        if ($state.recordRefs.Count -ge 2 -and $Before.ContainsKey('brokenRecord')) {
            $view.brokenRefAt2 = [object]::ReferenceEquals($state.recordRefs[1], $Before.brokenRecord)
        }
    }
    if ($state.captureBroken -is [bool]) { $view.captureBroken = $state.captureBroken }
    if ($state.flags -is [hashtable] -and $state.flags.captureComplete -is [bool]) {
        $view.stateCaptureComplete = $state.flags.captureComplete
    }
    if ($Results.Count -ne 1 -or $Results[0] -isnot [hashtable]) { return $view }
    $result = $Results[0]
    if ($null -ne $result.rawRecords) { $view.rawCount = [int]$result.rawRecords.Count }
    if ($null -ne $result.missing) { $view.missingCount = [int]$result.missing.Count }
    if ($result.flags -is [hashtable] -and $result.flags.captureComplete -is [bool]) {
        $view.resultCaptureComplete = $result.flags.captureComplete
    }
    if ($state.primaryError -is [Management.Automation.ErrorRecord] -and
        $state.primaryError.Exception -is [Exception]) {
        $view.primaryType = $state.primaryError.Exception.GetType().FullName
        $cause = Get-SyntheticGetterCause $state.primaryError
        $view.exceptionTypes = $cause.types
        $view.exceptionMessages = $cause.messages
        $view.exactGetterCause = $cause.exactGetterCause
        $view.causeChainComplete = $cause.complete
    }
    $view.primarySame = [object]::ReferenceEquals($state.primaryError, $result.primaryError)
    return $view
}

function Assert-SyntheticGetter {
    param([Parameter(Mandatory)][hashtable]$Fixture,
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Results,
        [Parameter(Mandatory)][hashtable]$Before)
    if ($Fixture.row -isnot [hashtable] -or $Fixture.row.id -cne 'C12' -or
        $Fixture.context -isnot [hashtable] -or $Fixture.state -isnot [hashtable] -or
        $Results.Count -ne 1 -or $Results[0] -isnot [hashtable]) {
        throw [InvalidOperationException]::new('C12 getter check: fixture/result/C12 shape')
    }
    $state = $Fixture.state
    $result = $Results[0]
    if (-not $Before.ContainsKey('brokenRecord') -or -not $Before.ContainsKey('getterScript') -or
        $Before.brokenRecord -isnot [psobject] -or $Before.getterScript -isnot [scriptblock] -or
        -not [object]::ReferenceEquals($Before.brokenRecord, $Fixture.context.brokenRecord)) {
        throw [InvalidOperationException]::new('C12 getter check: original broken record')
    }
    $property = $Before.brokenRecord.PSObject.Properties['Value']
    if ($property -isnot [Management.Automation.PSScriptProperty] -or
        -not [object]::ReferenceEquals($Before.getterScript, $property.GetterScript)) {
        throw [InvalidOperationException]::new('C12 getter check: original GetterScript binding')
    }
    if ($state.records.Count -ne 1 -or $result.rawRecords.Count -ne 1 -or
        $state.recordRefs.Count -ne 2 -or
        -not [object]::ReferenceEquals($state.recordRefs[0], $Fixture.diagnostic) -or
        -not [object]::ReferenceEquals($state.recordRefs[1], $Before.brokenRecord)) {
        throw [InvalidOperationException]::new('C12 getter check: diagnostic prefix and failed record reference')
    }
    $prefix = $result.rawRecords[0]
    if ($prefix.seq -isnot [int] -or $prefix.seq -ne 1 -or
        $prefix.origin -cne 'Pipeline' -or $prefix.kind -cne 'Diagnostic' -or
        $prefix.fields -isnot [Collections.IDictionary] -or $prefix.fields.Count -ne 8 -or
        $prefix.fields.Message -cne 'memory diagnostic' -or
        $prefix.fields.RuleName -cne 'CAP.Memory.Rule' -or
        $prefix.fields.ScriptPath -cne 'memory-fixture.ps1') {
        throw [InvalidOperationException]::new('C12 getter check: prefix diagnostic fields')
    }
    if ($state.captureBroken -isnot [bool] -or -not $state.captureBroken -or
        $state.flags.captureComplete -isnot [bool] -or $state.flags.captureComplete -or
        $result.flags.captureComplete -isnot [bool] -or $result.flags.captureComplete -or
        $result.captureStatus -cne 'Incomplete' -or $result.gateStatus -cne 'FAIL' -or
        $result.counts.ordinary -isnot [int] -or $result.counts.ordinary -ne 1 -or
        $result.counts.unknown -isnot [int] -or $result.counts.unknown -ne 0 -or
        $state.missing.Count -lt 1 -or $result.missing.Count -lt 1) {
        throw [InvalidOperationException]::new('C12 getter check: failure state/counts/missing')
    }
    $failureNotice = 'Projection/limit/deadline failure at next seq=2, type=System.Management.Automation.PSCustomObject'
    if (@($state.missing | Where-Object { $_ -is [string] -and $_ -ceq $failureNotice }).Count -ne 1 -or
        @($result.missing | Where-Object { $_ -is [string] -and $_ -ceq $failureNotice }).Count -ne 1) {
        throw [InvalidOperationException]::new('C12 getter check: next seq=2 projection notice')
    }
    if ($state.primaryError -isnot [Management.Automation.ErrorRecord] -or
        -not [object]::ReferenceEquals($state.primaryError, $result.primaryError)) {
        throw [InvalidOperationException]::new('C12 getter check: retained primary ErrorRecord reference')
    }
    $cause = Get-SyntheticGetterCause $state.primaryError
    if ($cause.complete -isnot [bool] -or -not $cause.complete -or
        $cause.exactGetterCause -isnot [bool] -or -not $cause.exactGetterCause) {
        throw [InvalidOperationException]::new('C12 getter check: exact CAP.Memory.Getter inner RuntimeException')
    }
}
