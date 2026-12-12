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
function Invoke-PssaCapturePipeline {
    <#
    .SYNOPSIS
        Stream the producer before collecting ErrorVariable and caught observations.
    .DESCRIPTION
        Keep ErrorVariable in this caller scope and preserve Stop on the actual producer boundary.
    .PARAMETER State
        Private mutable capture state.
    .PARAMETER Producer
        Advanced scriptblock with exactly one Context argument.
    .PARAMETER Context
        Producer's bound context.
    .EXAMPLE
        Invoke-PssaCapturePipeline -State $state -Producer $producer -Context $context
    .NOTES
        Target: ps7. No closure or separate execution scope wraps the pipeline.
    #>
    [CmdletBinding()]
    param([Parameter(Mandatory)][hashtable]$State,
        [Parameter(Mandatory)][scriptblock]$Producer,
        [Parameter(Mandatory)][hashtable]$Context)

    $engineRaw = @()
    $caught = $null
    try {
        $State.flags.invokeStarted = $true
        & $producer -Context $context -ErrorAction Stop -ErrorVariable +engineRaw *>&1 |
            ForEach-Object { $null = Add-PssaCaptureRecord -State $State -Origin Pipeline -Record $_ }
        $State.flags.invokeReturned = $true
    }
    catch { $caught = $_ }
    finally {
        try {
            foreach ($entry in $engineRaw) {
                $null = Add-PssaCaptureRecord -State $State -Origin ErrorVariable -Record $entry
            }
            if ($null -ne $caught) { $null = Add-PssaCaptureRecord -State $State -Origin Catch -Record $caught }
        }
        catch {
            $State.captureBroken = $true
            $State.missing.Add('ErrorVariable/catch recovery incomplete')
            if ($null -eq $State.primaryError) { $State.primaryError = $_ }
            else { $State.secondaryErrors.Add($_) }
        }
        if (-not $State.captureBroken -and -not $State.overflow -and -not $State.truncation) {
            $State.flags.captureComplete = $true
        }
    }
}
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
        if ($summarySize -le 64KB) { return $summary }

        # This independent reserve covers only failure evidence, not the raw records or reference links.
        $State.truncation = $true
        $notice = 'Failure summary exceeds 65536 UTF-8 bytes; scalar prefixes capped at 256 UTF-16 units; ' +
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
            if ([Text.Encoding]::UTF8.GetByteCount(($summary | ConvertTo-Json -Depth 12 -Compress)) -gt 64KB) {
                $summary.secondaryErrors = $boundedSecondary.ToArray()
                break
            }
            $boundedSecondary.Add($boundedProjection)
        }
        foreach ($item in $Missing) {
            $prefix = if ($item.Length -gt 256) { $item.Substring(0, 256) } else { $item }
            $summary.missing = @($boundedMissing.ToArray()) + @($prefix)
            if ([Text.Encoding]::UTF8.GetByteCount(($summary | ConvertTo-Json -Depth 12 -Compress)) -gt 64KB) {
                $summary.missing = $boundedMissing.ToArray()
                break
            }
            $boundedMissing.Add($prefix)
        }
        if ([Text.Encoding]::UTF8.GetByteCount(($summary | ConvertTo-Json -Depth 12 -Compress)) -gt 64KB) {
            # Even the reduced primary is optional on disk; the original in-memory reference is retained.
            $summary = @{ primaryError = $null; secondaryErrors = @(); missing = @($notice) }
        }
        return $summary
    }
    $saved = $false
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
                schemaVersion = 1; targetPath = $State.targetPath; records = $State.records.ToArray()
                links = $State.links.ToArray(); overflow = $State.overflow; truncation = $State.truncation
                missing = $rawFailure.missing
            }
            $rawBytes = [Text.Encoding]::UTF8.GetBytes(($raw | ConvertTo-Json -Depth 12 -Compress))
            if ($rawBytes.LongLength -gt (2MB + 64KB)) {
                throw [InvalidOperationException]::new('CAP raw plus failure reserve exceeded')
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
                        schemaVersion = 1; targetPath = $State.targetPath; gateCandidate = $candidate
                        flags = $Flags.Clone(); counts = $State.counts.Clone(); rawFile = $rawFile
                        links = $State.links.ToArray(); primaryError = $failure.primaryError
                        secondaryErrors = $failure.secondaryErrors; missing = $failure.missing
                    }
                    $bytes = [Text.Encoding]::UTF8.GetBytes(($document | ConvertTo-Json -Depth 12 -Compress))
                    if ($bytes.LongLength -gt (2MB + 64KB)) {
                        throw [InvalidOperationException]::new('CAP result plus failure reserve exceeded')
                    }
                }
                $artifact = @{ kind = $kind; path = $path; sha256 = $null; length = $null; status = 'Incomplete' }
                $State.artifacts.Add($artifact)
                if (-not (& $within ([long](& $Now)))) {
                    $State.missing.Add("Deadline reached during $kind summary/serialization; save not started")
                    break
                }
                $receipt = & $Save $path $bytes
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
        # The first observed engine error stays primary even when a partial CreateNew write fails.
        if ($null -eq $State.primaryError) { $State.primaryError = $_ }
        else { $State.secondaryErrors.Add($_) }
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
function Assert-CapCondition {
    param([bool]$Condition, [string]$Message, [string]$Category = 'BehaviorMismatch')
    if (-not $Condition) { throw ($Category + ': ' + $Message) }
}
function Get-CapHash {
    param([byte[]]$Bytes)
    return [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($Bytes))
}
function Test-CapKeys {
    param([object]$Value, [object[]]$Keys, [string]$Label)
    Assert-CapCondition ($Value -is [Collections.IDictionary]) ($Label + ' dictionary')
    Assert-CapCondition ((@($Value.Keys | Sort-Object) -join ',') -ceq
        (@($Keys | Sort-Object) -join ',')) ($Label + ' exact keys')
}
function New-CapError {
    param([string]$Message = 'memory engine error', [string]$Id = 'CAP.Memory.Engine')
    return [Management.Automation.ErrorRecord]::new([InvalidOperationException]::new($Message), $Id,
        [Management.Automation.ErrorCategory]::InvalidOperation, $null)
}
function New-CapDiagnostic {
    param([string]$Severity = 'Warning')
    $tokens = $null
    $errors = $null
    $ast = [Management.Automation.Language.Parser]::ParseInput('1', [ref]$tokens, [ref]$errors)
    $severityType = 'Microsoft.Windows.PowerShell.ScriptAnalyzer.Generic.DiagnosticSeverity' -as [type]
    $recordType = 'Microsoft.Windows.PowerShell.ScriptAnalyzer.Generic.DiagnosticRecord' -as [type]
    Assert-CapCondition ($null -ne $recordType -and $null -ne $severityType) 'real PSSA types loaded' 'AdapterFailure'
    $level = [Enum]::Parse($severityType, $Severity, $false)
    $diagnostic = [Activator]::CreateInstance($recordType,
        [object[]]@('memory diagnostic', $ast.Extent, 'CAP.Memory.Rule', $level, 'memory-fixture.ps1', $null, $null))
    Assert-CapCondition ($recordType.IsInstanceOfType($diagnostic)) 'actual DiagnosticRecord fixture' 'AdapterFailure'
    return $diagnostic
}
function New-CapFixture {
    param([hashtable]$Row, [scriptblock]$Seed)
    $memory = @{
        tick = [long]0; calls = [Collections.Generic.List[hashtable]]::new()
        files = @{}; partial = $null; error = (New-CapError); secondError = (New-CapError)
        saveError = (New-CapError 'memory partial save error' 'CAP.Memory.Save')
        events = [Collections.Generic.List[string]]::new()
        followup = $(if ($Row.id -ceq 'C16') { 'PendingBinding' } else { 'NotRun' })
    }
    $now = { return [long]$memory.tick }.GetNewClosure()
    $frequency = [long]1000
    $inputStartTick = [long]0
    $CollectionStartTick = [long]0
    $targetPath = 'memory-fixture.ps1'
    $OutputRoot = [IO.Path]::Combine($PSScriptRoot, 'out', 'memory-' + $Row.id)
    $state = $null
    . $Seed
    Assert-CapCondition ($state -is [hashtable]) 'original state seed returned state' 'AdapterFailure'
    Assert-CapCondition ([object]::ReferenceEquals($state.now, $now)) 'original seed bound memory clock' 'AdapterFailure'
    foreach ($key in @('moduleReady', 'invokeStarted', 'invokeReturned', 'captureComplete',
        'postBindingsMatched', 'savedWithinDeadline')) {
        Assert-CapCondition ($state.flags[$key] -is [bool] -and -not $state.flags[$key]) `
            ('initial false flag ' + $key) 'AdapterFailure'
    }
    foreach ($key in @('ordinary', 'engineOccurrences', 'engineGroups', 'unknown', 'signal', 'auxiliary')) {
        Assert-CapCondition ($state.counts[$key] -is [int] -and $state.counts[$key] -eq 0) `
            ('initial zero count ' + $key) 'AdapterFailure'
    }
    $diagnostic = New-CapDiagnostic $(if ($Row.ContainsKey('severity')) { $Row.severity } else { 'Warning' })
    $context = @{ targetPath = $targetPath; diagnostic = $diagnostic; error = $memory.error
        secondError = $memory.secondError; events = $memory.events; fixture = $Row.fixture }
    $producer = {
        [CmdletBinding()]
        param([hashtable]$Context)
        switch -CaseSensitive ($Context.fixture) {
            'Diagnostic' { $PSCmdlet.WriteObject($Context.diagnostic, $false) }
            'DiagnosticThenThrow' {
                $Context.events.Add('Diagnostic')
                $PSCmdlet.WriteObject($Context.diagnostic, $false)
                $Context.events.Add('Throw')
                $PSCmdlet.ThrowTerminatingError($Context.error)
            }
            'Nonterminating' { Write-Error -ErrorRecord $Context.error -ErrorAction Continue }
            'DistinctErrorsSameText' {
                $PSCmdlet.WriteObject($Context.error, $false)
                $PSCmdlet.WriteObject($Context.secondError, $false)
            }
            'Unknown' { $PSCmdlet.WriteObject(([pscustomobject]@{ marker = 'unknown' }), $false) }
            'ProjectionFailure' {
                $PSCmdlet.WriteObject($Context.diagnostic, $false)
                $PSCmdlet.WriteObject($Context.brokenRecord, $false)
            }
            'EngineThenPartialSave' { $PSCmdlet.WriteObject($Context.error, $false) }
            'RecordCountOverflow' {
                foreach ($number in 1..257) { $PSCmdlet.WriteObject($Context.diagnostic, $false) }
            }
            'VerboseThenWarning' {
                $PSCmdlet.WriteObject(([Management.Automation.VerboseRecord]::new('memory verbose')), $false)
                $PSCmdlet.WriteObject(([Management.Automation.WarningRecord]::new('memory warning')), $false)
            }
        }
    }
    if ($Row.fixture -ceq 'ProjectionFailure') {
        $brokenRecord = [pscustomobject]@{ marker = 'throwing ToString' }
        $brokenRecord | Add-Member -MemberType ScriptProperty -Name Value -Value { throw 'CAP.Memory.Getter' }
        $brokenRecord | Add-Member -MemberType ScriptMethod -Name ToString -Force -Value { return [string]$this.Value }
        $context.brokenRecord = $brokenRecord
    }
    $save = {
        param([string]$AbsolutePath, [byte[]]$Bytes)
        if (-not [IO.Path]::IsPathFullyQualified($AbsolutePath) -or
            [IO.Path]::GetDirectoryName($AbsolutePath) -cne $OutputRoot -or
            [IO.Path]::GetFileName($AbsolutePath) -cnotin @('raw.json', 'result.json') -or
            $memory.files.ContainsKey($AbsolutePath)) { throw 'AdapterFailure: memory save boundary/CreateNew' }
        $copy = [byte[]]$Bytes.Clone()
        $memory.calls.Add(@{ path = $AbsolutePath; bytes = $copy; tick = $memory.tick })
        if ($Row.fixture -ceq 'EngineThenPartialSave') {
            $memory.partial = [byte[]]$copy[0..([Math]::Min(15, $copy.Length - 1))]
            $memory.files[$AbsolutePath] = $memory.partial
            throw $memory.saveError
        }
        $memory.files[$AbsolutePath] = $copy
        if ($Row.fixture -ceq 'SaveReturnsAtDeadline' -and [IO.Path]::GetFileName($AbsolutePath) -ceq 'result.json') {
            $memory.tick = [long]10000
        }
        return @{ path = $AbsolutePath; sha256 = ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($copy))); length = [long]$copy.Length }
    }.GetNewClosure()
    return @{ state = $state; memory = $memory; context = $context; producer = $producer
        save = $save; diagnostic = $diagnostic; row = $Row }
}
function Invoke-CapFixture {
    param([hashtable]$Fixture)
    $state = $Fixture.state
    $row = $Fixture.row
    # Only the driver-owned import/binding flags are set here. Pipeline flags remain exclusively original code.
    if ($row.fixture -ceq 'ImportFailure') {
        $null = Add-PssaCaptureRecord -State $state -Origin Import -Record $Fixture.memory.error
    }
    elseif ($row.fixture -ceq 'PreBindingMismatch') {
        $state.missing.Add('PS/module/path/hash binding mismatch (memory)')
    }
    else {
        $state.flags.moduleReady = $true
        if ($row.fixture -cne 'NoNormalReturn') {
            $pipelineOutput = @(Invoke-PssaCapturePipeline -State $state -Producer $Fixture.producer -Context $Fixture.context)
            Assert-CapCondition ($pipelineOutput.Count -eq 0) 'pipeline output0'
        }
        $state.flags.postBindingsMatched = $row.fixture -cne 'PostBindingDrift'
    }
    if ($row.fixture -ceq 'InputDeadlineEqual') { $Fixture.memory.tick = [long]10000 }
    if ($row.fixture -ceq 'CollectionDeadlineEqual') {
        $state.inputStartTick = [long]29000
        $Fixture.memory.tick = [long]30000
    }
    if ($row.fixture -ceq 'SaveReturnsAtDeadline') { $Fixture.memory.tick = [long]8000 }
    if ($row.id -ceq 'C16') { return @(Invoke-CapC16Adapter -Fixture $Fixture) }
    return @(Complete-PssaCapture -State $state -Flags $state.flags -Now $state.now -Save $Fixture.save)
}
function Test-CapResult {
    param([hashtable]$Fixture, [object[]]$Results, [hashtable]$Expectations)
    $row = $Fixture.row
    $expect = $row.expect
    $state = $Fixture.state
    $memory = $Fixture.memory
    Assert-CapCondition ($Results.Count -eq 1) ($row.id + ': single unfiltered result')
    $result = $Results[0]
    Test-CapKeys $result $Expectations.resultKeys 'result'
    Test-CapKeys $result.flags $Expectations.flagKeys 'flags'
    Test-CapKeys $result.counts $Expectations.countKeys 'counts'
    Assert-CapCondition (-not [object]::ReferenceEquals($result.flags, $state.flags) -and
        -not [object]::ReferenceEquals($result.counts, $state.counts)) 'result flags/counts snapshots'
    foreach ($flag in $Expectations.flagKeys) {
        Assert-CapCondition ($result.flags[$flag] -is [bool]) ('bool flag ' + $flag)
    }
    foreach ($count in $Expectations.countKeys) {
        Assert-CapCondition ($result.counts[$count] -is [int] -and $result.counts[$count] -ge 0) ('int32 count ' + $count)
    }
    $checked = [Collections.Generic.List[string]]::new()
    foreach ($key in $expect.Keys) {
        $value = $expect[$key]
        $ok = switch -CaseSensitive ($key) {
            'captureStatus' { $result.captureStatus -ceq $value }
            'gateStatus' { $result.gateStatus -ceq $value }
            'allFlags' { @($result.flags.Values | Where-Object { $_ -ne $true }).Count -eq 0 }
            { $_ -cin $Expectations.countKeys } { $result.counts[$key] -eq $value }
            { $_ -cin $Expectations.flagKeys } { $result.flags[$key] -eq $value }
            'engineOccurrencesMin' { $result.counts.engineOccurrences -ge $value }
            'rawCount' { $result.rawRecords.Count -eq $value }
            'rawCountMin' { $result.rawRecords.Count -ge $value }
            'origins' { ($result.rawRecords.origin -join ',') -ceq ($value -join ',') }
            'kinds' { ($result.rawRecords.kind -join ',') -ceq ($value -join ',') }
            'errorVariableMin' { @($result.rawRecords | Where-Object origin -CEQ ErrorVariable).Count -ge $value }
            'catchCount' { @($result.rawRecords | Where-Object origin -CEQ Catch).Count -eq $value }
            'originRequired' { @($result.rawRecords | Where-Object origin -CEQ $value).Count -ge 1 }
            'linksCount' { $result.links.Count -eq $value }
            'sameErrorReference' {
                $state.recordRefs.Count -eq 2 -and [object]::ReferenceEquals($state.recordRefs[0], $state.recordRefs[1])
            }
            'distinctErrorReferences' {
                $state.recordRefs.Count -eq 2 -and -not [object]::ReferenceEquals($state.recordRefs[0], $state.recordRefs[1])
            }
            'primaryIdentity' { [object]::ReferenceEquals($result.primaryError, $memory.error) }
            'secondaryIdentity' {
                @($result.secondaryErrors | Where-Object { [object]::ReferenceEquals($_, $memory.secondError) }).Count -ge 1
            }
            'saveErrorSecondary' {
                @($result.secondaryErrors | Where-Object { [object]::ReferenceEquals($_, $memory.saveError) }).Count -ge 1
            }
            'diagnosticPreserved' {
                $records = @($result.rawRecords | Where-Object kind -CEQ Diagnostic)
                $records.Count -eq 1 -and $records[0].fields.Message -ceq 'memory diagnostic' -and
                $records[0].fields.Severity -ceq $Fixture.diagnostic.Severity.ToString() -and
                $records[0].fields.RuleName -ceq 'CAP.Memory.Rule' -and
                $records[0].fields.ScriptPath -ceq 'memory-fixture.ps1' -and
                $records[0].fields.StartLine -eq 1 -and $records[0].fields.StartColumn -eq 1 -and
                $records[0].fields.EndLine -eq 1 -and $records[0].fields.EndColumn -eq 2 -and
                [object]::ReferenceEquals($state.recordRefs[$records[0].seq - 1], $Fixture.diagnostic)
            }
            'engineReferenceLinked' { $result.links.Count -ge 1 -and $result.counts.engineGroups -eq 1 }
            'missingMin' { $result.missing.Count -ge $value }
            'prefixPreserved' {
                $result.rawRecords.Count -ge 1 -and $result.rawRecords[0].kind -ceq 'Diagnostic' -and
                [object]::ReferenceEquals($state.recordRefs[0], $Fixture.diagnostic)
            }
            'failedRecordReference' {
                @($state.recordRefs | Where-Object { [object]::ReferenceEquals($_, $Fixture.context.brokenRecord) }).Count -ge 1
            }
            'partialPreserved' {
                $null -ne $memory.partial -and $memory.partial.Length -gt 0 -and $memory.files.Count -eq 1 -and
                [Convert]::ToBase64String($memory.files[$memory.calls[0].path]) -ceq [Convert]::ToBase64String($memory.partial)
            }
            'saveCalls' { $memory.calls.Count -eq $value }
            'clockTick' { $memory.tick -eq $value }
            'followup' { $memory.followup -ceq $value }
            'overflow' { $result.overflow -eq $value }
            'diskCandidateNotAcceptance' {
                $diskResults = @($memory.calls | Where-Object { [IO.Path]::GetFileName($_.path) -ceq 'result.json' })
                $diskResults.Count -eq 1 -and
                ([Text.Encoding]::UTF8.GetString($diskResults[0].bytes) | ConvertFrom-Json -AsHashtable).gateCandidate -eq $true -and
                $result.gateStatus -ceq 'FAIL' -and -not $result.flags.savedWithinDeadline
            }
            default { throw ('AdapterFailure: unconnected expectation key ' + $key) }
        }
        Assert-CapCondition ($ok -is [bool] -and $ok) ($row.id + ': expected ' + $key)
        $checked.Add($key)
    }
    Assert-CapCondition ($checked.Count -eq $expect.Count) ($row.id + ': every expectation connected')
    $sequence = 0
    foreach ($record in $result.rawRecords) {
        Test-CapKeys $record $Expectations.recordKeys 'raw record'
        $sequence++
        Assert-CapCondition ($record.seq -is [int] -and $record.seq -eq $sequence) 'raw consecutive sequence'
        Assert-CapCondition ($record.origin -cin @('Pipeline', 'ErrorVariable', 'Catch', 'Import', 'Capture', 'Save')) 'raw origin'
        Assert-CapCondition (-not [string]::IsNullOrEmpty($record.type)) 'real raw type name'
        $fields = switch -CaseSensitive ($record.kind) {
            'Diagnostic' { $Expectations.diagnosticFieldKeys }
            'Engine' { $Expectations.errorFieldKeys }
            'Auxiliary' { @('text') }
            'Signal' { @('text') }
            'Unknown' { @('text') }
            default { throw 'BehaviorMismatch: unknown raw kind' }
        }
        Test-CapKeys $record.fields $fields 'typed scalar fields'
    }
    foreach ($link in $result.links) {
        Test-CapKeys $link @('fromSeq', 'toSeq', 'relation') 'reference link'
        Assert-CapCondition ($link.relation -cin @('SameRecord', 'SameException', 'StopWrapperRecord')) 'reference relation'
        Assert-CapCondition ($link.fromSeq -ge 1 -and $link.toSeq -ge 1 -and
            $link.fromSeq -le $state.recordRefs.Count -and $link.toSeq -le $state.recordRefs.Count -and
            $link.fromSeq -ne $link.toSeq) 'link endpoints'
        $a = $state.recordRefs[$link.fromSeq - 1]
        $b = $state.recordRefs[$link.toSeq - 1]
        $valid = switch -CaseSensitive ($link.relation) {
            'SameRecord' { [object]::ReferenceEquals($a, $b) }
            'SameException' { [object]::ReferenceEquals($a.Exception, $b.Exception) }
            'StopWrapperRecord' {
                ($a.Exception -is [Management.Automation.ActionPreferenceStopException] -and
                    [object]::ReferenceEquals($a.Exception.ErrorRecord, $b)) -or
                ($b.Exception -is [Management.Automation.ActionPreferenceStopException] -and
                    [object]::ReferenceEquals($b.Exception.ErrorRecord, $a))
            }
        }
        Assert-CapCondition $valid 'link backed by actual references'
    }
    foreach ($artifact in $result.artifacts) {
        Test-CapKeys $artifact $Expectations.artifactKeys 'artifact'
        Assert-CapCondition ($artifact.kind -cin @('Raw', 'Result') -and
            $artifact.status -cin @('Saved', 'Incomplete')) 'artifact enums'
        if ($artifact.status -ceq 'Saved') {
            Assert-CapCondition ($memory.files.ContainsKey($artifact.path)) 'saved artifact exists in memory'
            $bytes = $memory.files[$artifact.path]
            Assert-CapCondition ($artifact.sha256 -ceq (Get-CapHash $bytes) -and $artifact.length -eq $bytes.Length) 'artifact bytes/hash'
            $document = [Text.Encoding]::UTF8.GetString($bytes) | ConvertFrom-Json -AsHashtable
            $keys = if ($artifact.kind -ceq 'Raw') { $Expectations.rawFileKeys } else { $Expectations.resultFileKeys }
            Test-CapKeys $document $keys 'saved document'
            Assert-CapCondition ($document.schemaVersion -eq 1 -and $document.targetPath -ceq $state.targetPath) 'saved schema/target'
            if ($artifact.kind -ceq 'Raw') {
                Assert-CapCondition ($bytes.Length -le 2MB) 'raw finite bytes'
            }
        }
    }
    if ($row.id -ceq 'C07') {
        Assert-CapCondition (($memory.events -join ',') -ceq 'Diagnostic,Throw') 'C07 actual producer ordering'
    }
    Assert-CapCondition $state.finalized 'Complete finalized once'
    return @{ id = $row.id; status = 'PASS'; checkedKeys = $checked.ToArray(); gateStatus = $result.gateStatus
        captureStatus = $result.captureStatus; counts = $result.counts; flags = $result.flags }
}
