function Add-PssaCaptureRecord {
    <#
    .SYNOPSIS
        Retain one typed observation and reference-only links, without pipeline output.
    .DESCRIPTION
        Projection and limits fail closed while retaining the existing prefix and original references.
    .PARAMETER State
        Private mutable capture state.
    .PARAMETER Origin
        Observation route, not a claim of engine occurrence order.
    .PARAMETER Record
        Original observed object, including null.
    .EXAMPLE
        Add-PssaCaptureRecord -State $state -Origin Pipeline -Record $record
    .NOTES
        Target: ps7. No filesystem or analyzer calls.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][hashtable]$State,
        [Parameter(Mandatory)][ValidateSet('Pipeline', 'ErrorVariable', 'Catch', 'Import', 'Capture', 'Save')]
        [string]$Origin,
        [Parameter(Mandatory)][AllowNull()][object]$Record
    )

    if ($State.captureBroken -or $State.overflow -or $State.truncation) { return }
    $typeName = if ($null -eq $Record) { 'null' } else { $Record.GetType().FullName }

    if ($Origin -ceq 'ErrorVariable' -and
        $Record -is [Management.Automation.CmdletInvocationException] -and
        $Record.GetType() -eq [Management.Automation.CmdletInvocationException] -and
        $State.records.Count -lt 256) {
        $evWrapper = $Record
        $evSeq = [int]($State.records.Count + 1)
        $evCacheRegistered = $false
        try {
            if ($evWrapper.HResult -eq -2147024891) { Stop-OnAccessDenial $evWrapper }
            if (-not $State.ContainsKey('evWrappers')) { $State.evWrappers = @{} }
            if ($State.evWrappers.ContainsKey($evSeq)) {
                throw [InvalidOperationException]::new('CAP duplicate ErrorVariable sequence')
            }
            $evEntry = @{ wrapper = $evWrapper; projection = $null }
            $State.evWrappers.Add($evSeq, $evEntry)
            $script:evProjectionCache.Add($evWrapper, $evEntry)
            $evCacheRegistered = $true
            # Read the CLR property once. The denial inspection reuses this same entry.
            $evRecordProperty = [Management.Automation.CmdletInvocationException].GetProperty(
                'ErrorRecord', [Reflection.BindingFlags]'Instance, Public')
            $evProjection = $evRecordProperty.GetValue($evWrapper)
            if ($evProjection -is [Management.Automation.ErrorRecord]) { $evEntry.projection = $evProjection }
            Stop-OnAccessDenial $evWrapper
            if ($null -ne $evEntry.projection) { Stop-OnAccessDenial $evEntry.projection }
            if ($null -ne $script:denialInspectionFailure) {
                throw [InvalidOperationException]::new('CAP ErrorVariable denial inspection incomplete')
            }
            if ($null -eq $evEntry.projection) {
                throw [InvalidOperationException]::new('CAP ErrorVariable wrapper did not expose an ErrorRecord')
            }
            $Record = $evEntry.projection
        }
        catch {
            $evFailure = $_
            Stop-OnAccessDenial $evFailure
            if ($evCacheRegistered) { Stop-OnAccessDenial $evWrapper }
            $State.captureBroken = $true
            $State.flags.captureComplete = $false
            $State.missing.Add("ErrorVariable ErrorRecord projection failed at seq=$evSeq, type=$typeName")
            if ($null -eq $State.primaryError) { $State.primaryError = $evFailure }
            else { $State.secondaryErrors.Add($evFailure) }
            throw
        }
    }

    if ($Record -is [Management.Automation.ErrorRecord]) {
        if ($null -eq $State.primaryError) { $State.primaryError = $Record }
        elseif (-not [object]::ReferenceEquals($State.primaryError, $Record)) {
            $alreadyHeld = $false
            foreach ($held in $State.secondaryErrors) {
                if ([object]::ReferenceEquals($held, $Record)) { $alreadyHeld = $true }
            }
            if (-not $alreadyHeld) { $State.secondaryErrors.Add($Record) }
        }
    }
    if ($State.records.Count -ge 256) {
        $State.overflow = $true
        $State.captureBroken = $true
        $State.missing.Add("Occurrence limit: next type=$typeName; remaining observations unavailable")
        throw [InvalidOperationException]::new('CAP occurrence limit reached')
    }

    # Failed projection references remain available even though there is no invented raw snapshot.
    $State.recordRefs.Add($Record)
    try {
        $tick = [long](& $State.now)
        if ($State.frequency -le 0 -or $tick -lt $State.inputStartTick -or
            $tick -lt $State.collectionStartTick -or
            (($tick - $State.inputStartTick) / [double]$State.frequency) -ge 9 -or
            (($tick - $State.collectionStartTick) / [double]$State.frequency) -ge 30) {
            throw [TimeoutException]::new('CAP work or collection deadline reached while receiving a record')
        }
        $fields = @{}
        $kind = 'Unknown'
        $read = {
            param([object]$Value, [string]$Name)
            if ($null -eq $Value) { return $null }
            $property = $Value.PSObject.Properties[$Name]
            if ($null -eq $property) { return $null }
            return $property.Value
        }
        if ($Record -is [Management.Automation.ErrorRecord]) {
            $kind = 'Engine'
            $exception = $Record.Exception
            $inner = $exception.InnerException
            $fields = @{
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
        else {
            $diagnosticType = 'Microsoft.Windows.PowerShell.ScriptAnalyzer.Generic.DiagnosticRecord' -as [type]
            if ($null -eq $diagnosticType) { throw [TypeLoadException]::new('CAP PSSA DiagnosticRecord type unavailable') }
            if ($null -ne $Record -and $diagnosticType.IsInstanceOfType($Record)) {
                $kind = 'Diagnostic'
                foreach ($name in @('RuleName', 'Severity', 'Message', 'ScriptPath')) {
                    $value = & $read $Record $name
                    $fields[$name] = if ($null -eq $value) { $null } else { [string]$value }
                }
                $extent = & $read $Record 'Extent'
                foreach ($pair in @(@('StartLine', 'StartLineNumber'), @('StartColumn', 'StartColumnNumber'),
                    @('EndLine', 'EndLineNumber'), @('EndColumn', 'EndColumnNumber'))) {
                    $fields[$pair[0]] = & $read $extent $pair[1]
                }
            }
            else {
                if ($Record -is [Management.Automation.VerboseRecord] -or
                    $Record -is [Management.Automation.DebugRecord] -or
                    $Record -is [Management.Automation.InformationRecord]) { $kind = 'Auxiliary' }
                elseif ($Record -is [Management.Automation.WarningRecord]) { $kind = 'Signal' }
                $fields.text = if ($null -eq $Record) { $null } else { $Record.ToString() }
            }
        }
        foreach ($value in $fields.Values) {
            if ($value -is [string] -and $value.Length -gt 8192) {
                $State.truncation = $true
                throw [InvalidOperationException]::new('CAP scalar string exceeds 8192 UTF-16 units')
            }
        }

        $seq = [int]($State.records.Count + 1)
        $newLinks = [Collections.Generic.List[hashtable]]::new()
        if ($kind -ceq 'Engine') {
            foreach ($previous in $State.records) {
                if ($previous.kind -cne 'Engine') { continue }
                $old = $State.recordRefs[$previous.seq - 1]
                $relation = $null
                if ([object]::ReferenceEquals($old, $Record)) { $relation = 'SameRecord' }
                elseif ([object]::ReferenceEquals($old.Exception, $Record.Exception)) { $relation = 'SameException' }
                elseif (($Record.Exception -is [Management.Automation.ActionPreferenceStopException] -and
                        [object]::ReferenceEquals($Record.Exception.ErrorRecord, $old)) -or
                    ($old.Exception -is [Management.Automation.ActionPreferenceStopException] -and
                        [object]::ReferenceEquals($old.Exception.ErrorRecord, $Record))) { $relation = 'StopWrapperRecord' }
                if ($null -ne $relation) {
                    $newLinks.Add(@{ fromSeq = $seq; toSeq = [int]$previous.seq; relation = $relation })
                }
            }
        }
        $snapshot = @{ seq = $seq; origin = $Origin; type = $typeName; kind = $kind; fields = $fields }
        $proposed = @{
            schemaVersion = 1; targetPath = $State.targetPath
            records = @($State.records.ToArray()) + @($snapshot)
            links = @($State.links.ToArray()) + @($newLinks.ToArray())
            overflow = $false; truncation = $false; missing = @()
        }
        $size = [Text.Encoding]::UTF8.GetByteCount(($proposed | ConvertTo-Json -Depth 12 -Compress))
        if ($size -gt 2MB) {
            $State.overflow = $true
            throw [InvalidOperationException]::new('CAP raw snapshot exceeds 2 MiB')
        }
        $State.records.Add($snapshot)
        foreach ($link in $newLinks) { $State.links.Add($link) }
        $State.rawBytes = [long]$size
        switch -CaseSensitive ($kind) {
            'Diagnostic' { $State.counts.ordinary++ }
            'Engine' { $State.counts.engineOccurrences++ }
            'Unknown' { $State.counts.unknown++ }
            'Signal' { $State.counts.signal++ }
            'Auxiliary' { $State.counts.auxiliary++ }
        }
        # Count connected reference groups; transitive links may join previously separate groups.
        $parents = @{}
        foreach ($entry in $State.records) {
            if ($entry.kind -ceq 'Engine') { $parents[$entry.seq] = $entry.seq }
        }
        foreach ($link in $State.links) {
            $left = $link.fromSeq
            $right = $link.toSeq
            while ($parents[$left] -ne $left) { $left = $parents[$left] }
            while ($parents[$right] -ne $right) { $right = $parents[$right] }
            if ($left -ne $right) { $parents[$left] = $right }
        }
        $groups = 0
        foreach ($key in $parents.Keys) { if ($parents[$key] -eq $key) { $groups++ } }
        $State.counts.engineGroups = [int]$groups
    }
    catch {
        $State.captureBroken = $true
        $State.flags.captureComplete = $false
        $State.missing.Add("Projection/limit/deadline failure at next seq=$($State.records.Count + 1), type=$typeName")
        if ($null -eq $State.primaryError) { $State.primaryError = $_ }
        else { $State.secondaryErrors.Add($_) }
        throw
    }
}
