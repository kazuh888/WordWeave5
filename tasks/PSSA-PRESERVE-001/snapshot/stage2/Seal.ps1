function Complete-PssaCapture {
    <#
    .SYNOPSIS
        Seal bounded snapshots once and decide after the final save clock observation.
    .DESCRIPTION
        Save raw then result through the supplied CreateNew sink, preserving partial files on failure.
    .PARAMETER State
        Private mutable capture state, finalized once.
    .PARAMETER Flags
        The exact state.flags reference.
    .PARAMETER Now
        The exact state.now monotonic clock reference.
    .PARAMETER Save
        CreateNew sink taking absolute path and bytes and returning path, hash and length.
    .EXAMPLE
        Complete-PssaCapture -State $state -Flags $state.flags -Now $state.now -Save $save
    .NOTES
        Target: ps7. The saved gateCandidate alone never proves acceptance.
    #>
    [CmdletBinding()]
    param([Parameter(Mandatory)][hashtable]$State,
        [Parameter(Mandatory)][hashtable]$Flags,
        [Parameter(Mandatory)][scriptblock]$Now,
        [Parameter(Mandatory)][scriptblock]$Save)

    if ($State.finalized) { throw [InvalidOperationException]::new('CAP already finalized') }
    $State.finalized = $true
    if (-not [object]::ReferenceEquals($Flags, $State.flags) -or
        -not [object]::ReferenceEquals($Now, $State.now)) {
        throw [InvalidOperationException]::new('CAP flags/clock binding mismatch')
    }
    $Flags.savedWithinDeadline = $false
    $within = {
        param([long]$Tick)
        return $State.frequency -gt 0 -and $Tick -ge $State.inputStartTick -and
            $Tick -ge $State.collectionStartTick -and
            (($Tick - $State.inputStartTick) / [double]$State.frequency) -lt 10 -and
            (($Tick - $State.collectionStartTick) / [double]$State.frequency) -lt 30
    }
    $projectError = {
        param([Management.Automation.ErrorRecord]$ErrorRecord)
        if ($null -eq $ErrorRecord) { return $null }
        $exception = $ErrorRecord.Exception
        $inner = $exception.InnerException
        $projection = @{
            exceptionType = $exception.GetType().FullName; hResult = $exception.HResult
            fullyQualifiedErrorId = $ErrorRecord.FullyQualifiedErrorId; category = $ErrorRecord.CategoryInfo.ToString()
            message = $exception.Message; exceptionStack = $exception.StackTrace; scriptStack = $ErrorRecord.ScriptStackTrace
            position = $(if ($null -eq $ErrorRecord.InvocationInfo) { $null } else { $ErrorRecord.InvocationInfo.PositionMessage })
            innerType = $(if ($null -eq $inner) { $null } else { $inner.GetType().FullName })
            innerHResult = $(if ($null -eq $inner) { $null } else { $inner.HResult })
        }
        foreach ($key in @($projection.Keys)) {
            if ($projection[$key] -is [string] -and $projection[$key].Length -gt 8192) {
                $State.truncation = $true
                $State.missing.Add('Error summary scalar truncated to 8192 UTF-16 units')
                $projection[$key] = $projection[$key].Substring(0, 8192)
            }
        }
        return $projection
    }
    $boundSummary = {
        param([object]$PrimaryProjection, [object[]]$SecondaryProjections, [string[]]$Missing)
        $summary = @{ primaryError = $PrimaryProjection; secondaryErrors = $SecondaryProjections; missing = $Missing }
        $summarySize = [Text.Encoding]::UTF8.GetByteCount(($summary | ConvertTo-Json -Depth 12 -Compress))
        if ($summarySize -le $State.failureLimit) { return $summary }

        # This independent reserve covers only failure evidence, not the raw records or reference links.
        $State.truncation = $true
        $notice = 'Failure summary exceeds remaining UTF-8 budget; scalar prefixes capped at 256 UTF-16 units; ' +
            "secondary prefix of $($SecondaryProjections.Count) records retained; full references remain in memory"
        $State.missing.Add($notice)
        $boundedMissing = [Collections.Generic.List[string]]::new()
        $boundedMissing.Add($notice)
        $boundedSecondary = [Collections.Generic.List[object]]::new()
        $boundedPrimary = $null
        if ($null -ne $PrimaryProjection) {
            $boundedPrimary = $PrimaryProjection.Clone()
            foreach ($key in @($boundedPrimary.Keys)) {
                if ($boundedPrimary[$key] -is [string] -and $boundedPrimary[$key].Length -gt 256) {
                    $boundedPrimary[$key] = $boundedPrimary[$key].Substring(0, 256)
                }
            }
        }
        $summary = @{ primaryError = $boundedPrimary; secondaryErrors = @(); missing = $boundedMissing.ToArray() }
        foreach ($projection in $SecondaryProjections) {
            $boundedProjection = $projection.Clone()
            foreach ($key in @($boundedProjection.Keys)) {
                if ($boundedProjection[$key] -is [string] -and $boundedProjection[$key].Length -gt 256) {
                    $boundedProjection[$key] = $boundedProjection[$key].Substring(0, 256)
                }
            }
            $summary.secondaryErrors = @($boundedSecondary.ToArray()) + @($boundedProjection)
            if ([Text.Encoding]::UTF8.GetByteCount(($summary | ConvertTo-Json -Depth 12 -Compress)) -gt $State.failureLimit) {
                $summary.secondaryErrors = $boundedSecondary.ToArray()
                break
            }
            $boundedSecondary.Add($boundedProjection)
        }
        foreach ($item in $Missing) {
            $prefix = if ($item.Length -gt 256) { $item.Substring(0, 256) } else { $item }
            $summary.missing = @($boundedMissing.ToArray()) + @($prefix)
            if ([Text.Encoding]::UTF8.GetByteCount(($summary | ConvertTo-Json -Depth 12 -Compress)) -gt $State.failureLimit) {
                $summary.missing = $boundedMissing.ToArray()
                break
            }
            $boundedMissing.Add($prefix)
        }
        if ([Text.Encoding]::UTF8.GetByteCount(($summary | ConvertTo-Json -Depth 12 -Compress)) -gt $State.failureLimit) {
            # Even the reduced primary is optional on disk; the original in-memory reference is retained.
            $summary = @{ primaryError = $null; secondaryErrors = @(); missing = @($notice) }
        }
        if ([Text.Encoding]::UTF8.GetByteCount(($summary | ConvertTo-Json -Depth 12 -Compress)) -gt $State.failureLimit) {
            throw [InvalidOperationException]::new('Bounded failure notice exceeds failure reserve')
        }
        return $summary
    }
    $saved = $false
    $pendingSave = $false
    try {
        $tick = [long](& $Now)
        if (-not (& $within $tick)) {
            $State.missing.Add('Input/collection deadline reached before saving; no new save')
        }
        else {
            if ((($tick - $State.inputStartTick) / [double]$State.frequency) -ge 9) {
                $State.missing.Add('Work reserve boundary reached before saving')
            }
            $rawFailure = & $boundSummary -PrimaryProjection $null -SecondaryProjections @() -Missing $State.missing.ToArray()
            $raw = @{
                schemaVersion = 2; context = $State.context; targetPath = $State.targetPath; records = $State.records.ToArray()
                links = $State.links.ToArray(); overflow = $State.overflow; truncation = $State.truncation
                missing = $rawFailure.missing
            }
            $rawBytes = [Text.Encoding]::UTF8.GetBytes(($raw | ConvertTo-Json -Depth 12 -Compress))
            if ($rawBytes.LongLength -gt $State.rawLimit -and $raw.missing.Count -gt 0) {
                # Keep the observed prefix in the raw allowance. The bounded
                # failure summary in result.json retains missing information.
                $raw.missing = @()
                $rawBytes = [Text.Encoding]::UTF8.GetBytes(($raw | ConvertTo-Json -Depth 12 -Compress))
            }
            if ($rawBytes.LongLength -gt $State.rawLimit) {
                throw [InvalidOperationException]::new('CAP raw budget exceeded')
            }
            $rawFile = $null
            foreach ($kind in @('Raw', 'Result')) {
                if (-not (& $within ([long](& $Now)))) {
                    $State.missing.Add("Deadline reached before $kind save; remaining save unavailable")
                    break
                }
                $path = [IO.Path]::Combine($State.outputRoot, $kind.ToLowerInvariant() + '.json')
                if ($kind -ceq 'Raw') { $bytes = $rawBytes }
                else {
                    $primary = & $projectError $State.primaryError
                    $secondary = [Collections.Generic.List[object]]::new()
                    foreach ($errorRecord in $State.secondaryErrors) { $secondary.Add((& $projectError $errorRecord)) }
                    $failure = & $boundSummary -PrimaryProjection $primary -SecondaryProjections $secondary.ToArray() -Missing $State.missing.ToArray()
                    $candidate = $Flags.moduleReady -and $Flags.invokeStarted -and $Flags.invokeReturned -and
                        $Flags.captureComplete -and $Flags.postBindingsMatched -and -not $State.captureBroken -and
                        -not $State.overflow -and -not $State.truncation -and $State.missing.Count -eq 0 -and
                        $State.counts.ordinary -eq 0 -and $State.counts.engineOccurrences -eq 0 -and
                        $State.counts.unknown -eq 0 -and $State.counts.signal -eq 0
                    $document = @{
                        schemaVersion = 2; context = $State.context; targetPath = $State.targetPath; gateCandidate = $candidate
                        flags = $Flags.Clone(); counts = $State.counts.Clone(); rawFile = $rawFile
                        links = $State.links.ToArray(); primaryError = $failure.primaryError
                        secondaryErrors = $failure.secondaryErrors; missing = $failure.missing
                    }
                    $bytes = [Text.Encoding]::UTF8.GetBytes(($document | ConvertTo-Json -Depth 12 -Compress))
                    if ($bytes.LongLength -gt (2MB + $State.failureLimit)) {
                        throw [InvalidOperationException]::new('CAP result plus failure reserve exceeded')
                    }
                }
                $artifact = @{ kind = $kind; path = $path; sha256 = $null; length = $null; status = 'Incomplete' }
                $State.artifacts.Add($artifact)
                if (-not (& $within ([long](& $Now)))) {
                    $State.missing.Add("Deadline reached during $kind summary/serialization; save not started")
                    break
                }
                $saveEv = @()
                $saveReturned = $false
                $pendingSave = $true
                $receipt = & $Save $path $bytes -ErrorAction Stop -ErrorVariable +saveEv
                $saveReturned = $true
                if ($saveEv.Count -ne 0) {
                    throw [InvalidOperationException]::new('CAP save returned with ErrorVariable observations')
                }
                $pendingSave = $false
                $hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([byte[]]$bytes))
                if ($receipt -isnot [hashtable] -or $receipt.path -cne $path -or
                    $receipt.sha256 -cne $hash -or $receipt.length -isnot [long] -or
                    $receipt.length -ne $bytes.LongLength) {
                    throw [InvalidOperationException]::new('CAP save receipt mismatch')
                }
                $artifact.sha256 = $receipt.sha256
                $artifact.length = $receipt.length
                $artifact.status = 'Saved'
                if ($kind -ceq 'Raw') {
                    $rawFile = @{ path = $receipt.path; sha256 = $receipt.sha256; length = $receipt.length }
                }
                if (-not (& $within ([long](& $Now)))) {
                    $State.missing.Add("Deadline reached after $kind save")
                    break
                }
                if ($kind -ceq 'Result') { $saved = $true }
            }
        }
        $Flags.savedWithinDeadline = $saved -and (& $within ([long](& $Now)))
    }
    catch {
        $finalizationError = $_
        if ($pendingSave) {
            $saveCaught = $finalizationError
            if ($saveReturned) { $saveCaught = $null }
            if ($null -ne $saveCaught -and
                $saveCaught.CategoryInfo.Category -eq [Management.Automation.ErrorCategory]::PermissionDenied) {
                Stop-OnAccessDenial $saveCaught
            }
            $saveIssue = $null
            $saveProjection = $null
            try {
                if (-not $State.ContainsKey('saveEvents')) {
                    $State.saveEvents = [Collections.Generic.List[hashtable]]::new()
                }
                foreach ($saveEntry in $saveEv) {
                    $saveEvent = @{ wrapper = $saveEntry; projection = $null; caught = $saveCaught }
                    $State.saveEvents.Add($saveEvent)
                }
                if ($saveReturned) {
                    $saveIssue = 'Save returned with ErrorVariable observations'
                }
                elseif ($saveEv.Count -ne 1) {
                    $saveIssue = "Save stop ErrorVariable expected one observation, got $($saveEv.Count)"
                }
                elseif ($saveEvent.wrapper -isnot [Management.Automation.CmdletInvocationException] -or
                    $saveEvent.wrapper.GetType() -ne [Management.Automation.CmdletInvocationException]) {
                    $saveIssue = 'Save stop ErrorVariable wrapper type was not CmdletInvocationException'
                }
                else {
                    $script:evProjectionCache.Add($saveEvent.wrapper, $saveEvent)
                    if ($saveEvent.wrapper.HResult -eq -2147024891) { Stop-OnAccessDenial $saveEvent.wrapper }
                    $saveProperty = [Management.Automation.CmdletInvocationException].GetProperty(
                        'ErrorRecord', [Reflection.BindingFlags]'Instance, Public')
                    $saveProjection = $saveProperty.GetValue($saveEvent.wrapper)
                    if ($saveProjection -isnot [Management.Automation.ErrorRecord]) {
                        $saveIssue = 'Save stop ErrorVariable wrapper did not expose an ErrorRecord'
                    }
                    else {
                        $saveEvent.projection = $saveProjection
                        if (-not [object]::ReferenceEquals($saveProjection.Exception, $saveCaught.Exception)) {
                            $saveIssue = 'Save stop projection and catch exception references differ'
                        }
                    }
                }
            }
            catch {
                Stop-OnAccessDenial $_
                $saveIssue = "Save stop ErrorVariable observation failed: $($_.Exception.Message)"
            }

            foreach ($saveEntry in $saveEv) { Stop-OnAccessDenial $saveEntry }
            Stop-OnAccessDenial $saveProjection
            Stop-OnAccessDenial $saveCaught
            if ($null -ne $saveIssue) { $State.missing.Add($saveIssue) }
            if ($null -ne $script:denialInspectionFailure) {
                $State.missing.Add('Save stop access-denial inspection was incomplete')
            }
            elseif ($null -eq $saveIssue) {
                $State.secondaryErrors.Add($saveProjection)
            }
        }
        # The first observed engine error stays primary even when a partial CreateNew write fails.
        if ($null -eq $State.primaryError) { $State.primaryError = $finalizationError }
        else { $State.secondaryErrors.Add($finalizationError) }
        $State.missing.Add('Capture finalization/save failed; partial files preserved and no retry')
        $Flags.savedWithinDeadline = $false
    }
    $complete = $Flags.moduleReady -and $Flags.invokeStarted -and $Flags.invokeReturned -and $Flags.captureComplete
    $pass = $complete -and $Flags.postBindingsMatched -and $Flags.savedWithinDeadline -and
        -not $State.captureBroken -and -not $State.overflow -and -not $State.truncation -and
        $State.missing.Count -eq 0 -and $State.counts.ordinary -eq 0 -and $State.counts.engineOccurrences -eq 0 -and
        $State.counts.unknown -eq 0 -and $State.counts.signal -eq 0 -and $null -eq $State.primaryError
    return @{
        captureStatus = $(if ($complete) { 'Complete' } else { 'Incomplete' })
        gateStatus = $(if ($pass) { 'PASS' } else { 'FAIL' })
        flags = $Flags.Clone(); counts = $State.counts.Clone(); rawRecords = [object[]]$State.records.ToArray()
        links = [object[]]$State.links.ToArray(); primaryError = $State.primaryError
        secondaryErrors = [Management.Automation.ErrorRecord[]]$State.secondaryErrors.ToArray()
        overflow = [bool]$State.overflow; truncation = [bool]$State.truncation
        missing = [string[]]$State.missing.ToArray(); artifacts = [object[]]$State.artifacts.ToArray()
    }
}
