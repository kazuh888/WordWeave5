#Requires -Version 7.6.11
#Requires -PSEdition Core
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory)][string]$Manifest,
    [Parameter(Mandatory)][string]$Digest,
    [Parameter(Mandatory)][string]$CaseId,
    [Parameter(Mandatory)][ValidateSet('Base', 'Help', 'Reserved', 'Full')][string]$Mode,
    [Parameter(Mandatory)][long]$InputTick,
    [Parameter(Mandatory)][long]$BatchTick,
    [Parameter(Mandatory)][ValidateRange(0, 256)][int]$RecordLimit,
    [Parameter(Mandatory)][ValidateRange(0, 2097152)][int]$RawLimit,
    [Parameter(Mandatory)][ValidateRange(65536, 65536)][int]$FailureLimit
)

Set-StrictMode -Version 3.0
$ErrorActionPreference = 'Stop'
$VerbosePreference = 'SilentlyContinue'
$DebugPreference = 'SilentlyContinue'
$ProgressPreference = 'SilentlyContinue'

$script:utf8 = [Text.UTF8Encoding]::new($false, $true)
$script:frequency = [Diagnostics.Stopwatch]::Frequency
$script:intervals = [ordered]@{}
$script:intervals.entry = [Diagnostics.Stopwatch]::GetTimestamp()
$script:denialLoaded = $false
$script:accessDenied = $false
$script:denialInspectionFailure = $null
$script:evProjectionCache = [Collections.Generic.Dictionary[object,object]]::new(
    [Collections.Generic.ReferenceEqualityComparer]::Instance)

function Assert-Analysis([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw [InvalidOperationException]::new($Message) }
}

function Assert-AnalysisTime([int]$InputSeconds = 9) {
    $tick = [Diagnostics.Stopwatch]::GetTimestamp()
    if ($BatchTick -lt 0 -or $InputTick -lt $BatchTick -or $tick -lt $InputTick -or
        $tick - $InputTick -ge $InputSeconds * $script:frequency -or
        $tick - $BatchTick -ge 30 * $script:frequency) {
        throw [TimeoutException]::new('Analysis deadline reached')
    }
}

function Stop-AnalysisOnDenial([object]$Failure) {
    if ($script:denialLoaded) {
        Stop-OnAccessDenial $Failure
        return
    }
    # Bootstrap errors can occur before the frozen helper is safe to load.
    if ($Failure -is [Management.Automation.ErrorRecord]) {
        if ($Failure.CategoryInfo.Category -eq [Management.Automation.ErrorCategory]::PermissionDenied) {
            $script:accessDenied = $true
            exit 4
        }
        $Failure = $Failure.Exception
    }
    while ($Failure -is [Exception]) {
        if ($Failure -is [UnauthorizedAccessException] -or $Failure -is [Security.SecurityException] -or
            $Failure.HResult -eq -2147024891 -or
            ($Failure -is [ComponentModel.Win32Exception] -and $Failure.NativeErrorCode -eq 5)) {
            $script:accessDenied = $true
            exit 4
        }
        $Failure = $Failure.InnerException
    }
}

function Assert-PlainAnalysisPath(
    [string]$Path, [bool]$Directory, [Collections.Generic.HashSet[string]]$CheckedDirectories
) {
    Assert-Analysis ([IO.Path]::IsPathFullyQualified($Path) -and $Path -ceq [IO.Path]::GetFullPath($Path)) 'Noncanonical path'
    $attributes = [IO.File]::GetAttributes($Path)
    Assert-Analysis (-not ($attributes -band [IO.FileAttributes]::ReparsePoint) -and
        [bool]($attributes -band [IO.FileAttributes]::Directory) -eq $Directory) 'Bound path type or reparse point'
    $parent = [IO.Directory]::GetParent($Path)
    while ($null -ne $parent -and $CheckedDirectories.Add($parent.FullName)) {
        $attributes = [IO.File]::GetAttributes($parent.FullName)
        Assert-Analysis (-not ($attributes -band [IO.FileAttributes]::ReparsePoint)) 'Bound path ancestor reparse point'
        $parent = $parent.Parent
    }
}

function Assert-AnalysisFile(
    [string]$Path, [Collections.IDictionary]$Pin, [Collections.Generic.HashSet[string]]$CheckedDirectories
) {
    Assert-AnalysisTime
    Assert-PlainAnalysisPath $Path $false $CheckedDirectories
    Assert-Analysis ($Pin['length'] -is [long] -and $Pin['length'] -ge 0 -and
        $Pin['sha256'] -is [string] -and $Pin['sha256'] -cmatch '^[0-9A-F]{64}$') 'Invalid file pin'
    $file = [IO.File]::Open($Path, 'Open', 'Read', 'Read')
    try {
        Assert-Analysis ($file.Length -eq $Pin['length'] -and
            [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($file)) -ceq $Pin['sha256']) 'Bound file drift'
    }
    finally { $file.Dispose() }
}

function Assert-UtilityDirectory([string]$ExpectedUtility) {
    $sibling = [IO.Path]::Combine([IO.Path]::GetDirectoryName($ExpectedUtility), 'Microsoft.PowerShell.Commands.Utility.dll')
    try { $null = [IO.File]::GetAttributes($sibling) }
    catch [IO.FileNotFoundException] { return }
    throw [InvalidOperationException]::new('Unexpected nested Utility library')
}
function Assert-JsonIdentity([string]$ExpectedUtility, [string]$ExpectedAssembly) {
    $script:utilityTrusted = $false
    Assert-UtilityDirectory $ExpectedUtility
    $found = @(Get-Module -Name Microsoft.PowerShell.Utility)
    Assert-Analysis ($found.Count -eq 1 -and $found[0].Path -ieq $ExpectedUtility -and
        $found[0].Guid -eq [guid]'1DA87E53-152B-403E-98DC-74D7B4D63D59' -and
        $found[0].Version -eq [version]'7.0.0.0') 'Utility identity'
    foreach ($cmdlet in 'ConvertFrom-Json', 'ConvertTo-Json') {
        $pattern = '[C]' + $cmdlet.Substring(1)
        $hits = @(Get-Command -Name $pattern -ListImported -All -CommandType Alias,Function,Filter,Cmdlet -ErrorAction Stop)
        Assert-Analysis ($hits.Count -eq 1) 'JSON command identity'
        $resolved = $hits[0]
        Assert-Analysis ($resolved -is [Management.Automation.CmdletInfo] -and
            $resolved.Module.Path -ieq $ExpectedUtility -and
            $resolved.ImplementingType.Assembly.Location -ieq $ExpectedAssembly) 'JSON command identity'
    }
    $script:utilityTrusted = $true
}

function Assert-AnalysisBindings(
    [Collections.IDictionary]$Config, [Collections.IDictionary]$InputBinding, [string]$OutputRoot
) {
    Assert-Analysis ([Globalization.CultureInfo]::CurrentCulture.Name -ceq 'ja-JP' -and
        [Globalization.CultureInfo]::CurrentUICulture.Name -ceq 'ja-JP') 'Analysis culture mismatch'
    foreach ($pair in @(@($utilityPath, $utilityPin), @($utilityDll, $utilityDllPin))) {
        $filePin = $Config['pins'][$pair[0]]
        Assert-Analysis ($null -ne $filePin -and $filePin['length'] -eq $pair[1]['length'] -and
            $filePin['sha256'] -ceq $pair[1]['sha256']) 'Utility pin mismatch'
    }
    Assert-JsonIdentity $utilityPath $utilityDll
    $expectedModulePathHash = $Config['modulePathHash']
    Assert-Analysis ($expectedModulePathHash -is [string] -and $expectedModulePathHash -cmatch '^[0-9A-F]{64}$' -and
        $null -ne $env:PSModulePath) 'Missing or invalid PSModulePath binding'
    $modulePathBytes = $script:utf8.GetBytes($env:PSModulePath)
    Assert-Analysis ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($modulePathBytes)) -ceq
        $expectedModulePathHash) 'PSModulePath binding drift'
    $checkedDirectories = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    Assert-PlainAnalysisPath $Config['root'] $true $checkedDirectories
    Assert-PlainAnalysisPath $Config['cwd'] $true $checkedDirectories
    Assert-PlainAnalysisPath $OutputRoot $true $checkedDirectories
    Assert-PlainAnalysisPath $Manifest $false $checkedDirectories
    Assert-Analysis ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([IO.File]::ReadAllBytes($Manifest))) -ceq
        $Digest) 'Manifest drift'
    foreach ($pin in $Config['pins'].GetEnumerator()) {
        # This cache is local to this invocation. Every file is opened and hashed.
        $instant = [Diagnostics.Stopwatch]::GetTimestamp()
        if ($BatchTick -lt 0 -or $InputTick -lt $BatchTick -or $instant -lt $InputTick -or
            $instant - $InputTick -ge 9 * $script:frequency -or
            $instant - $BatchTick -ge 30 * $script:frequency) {
            throw [TimeoutException]::new('Analysis deadline reached')
        }
        $filePath = $pin.Key
        $identity = $pin.Value
        if ($identity -isnot [Collections.IDictionary] -or $identity['length'] -isnot [long] -or
            $identity['length'] -lt 0 -or $identity['sha256'] -isnot [string] -or
            $identity['sha256'] -cnotmatch '^[0-9A-F]{64}$' -or
            -not [IO.Path]::IsPathFullyQualified($filePath) -or
            $filePath -cne [IO.Path]::GetFullPath($filePath)) {
            throw [InvalidOperationException]::new('Invalid binding')
        }
        $mask = [IO.FileAttributes]::ReparsePoint -bor [IO.FileAttributes]::Directory
        if ([IO.File]::GetAttributes($filePath) -band $mask) {
            throw [InvalidOperationException]::new('File type mismatch')
        }
        $directory = [IO.Path]::GetDirectoryName($filePath)
        while ($directory -and $checkedDirectories.Add($directory)) {
            $attrs = [IO.File]::GetAttributes($directory)
            if (($attrs -band $mask) -ne [IO.FileAttributes]::Directory) {
                throw [InvalidOperationException]::new('Ancestor mismatch')
            }
            $directory = [IO.Path]::GetDirectoryName($directory)
        }
        $stream = [IO.File]::Open($filePath, 'Open', 'Read', 'Read')
        try {
            if ($stream.Length -ne $identity['length'] -or
                [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($stream)) -cne $identity['sha256']) {
                throw [InvalidOperationException]::new('Bound file drift')
            }
        }
        finally { $stream.Dispose() }
    }
    Assert-AnalysisFile $InputBinding['path'] $InputBinding $checkedDirectories
    Assert-Analysis ($Config['settingsAbsent'] -is [array] -and $Config['settingsAbsent'].Count -gt 0) 'Missing settings search bindings'
    foreach ($settingsPath in $Config['settingsAbsent']) {
        Assert-AnalysisTime
        Assert-Analysis ($settingsPath -is [string] -and [IO.Path]::IsPathFullyQualified($settingsPath) -and
            $settingsPath -ceq [IO.Path]::GetFullPath($settingsPath) -and
            [IO.Path]::GetFileName($settingsPath) -ceq 'PSScriptAnalyzerSettings.psd1') 'Invalid settings search path'
        try { $null = [IO.File]::GetAttributes($settingsPath) }
        catch [IO.FileNotFoundException] { continue }
        throw [InvalidOperationException]::new('Unexpected analyzer settings entry')
    }
}

function Assert-AnalysisLaunch([Collections.IDictionary]$Config) {
    Assert-Analysis ($PSVersionTable.PSVersion.ToString() -ceq '7.6.11' -and
        $PSVersionTable.PSEdition -ceq 'Core' -and [Environment]::ProcessPath -ceq $Config['host'] -and
        (Get-Location).Path -ceq $Config['cwd']) 'Execution environment mismatch'
    $actual = [Environment]::GetCommandLineArgs()
    $expected = @(
        '-NoLogo', '-NoProfile', '-NonInteractive', '-File', $PSCommandPath,
        '-Manifest', $Manifest, '-Digest', $Digest, '-CaseId', $CaseId, '-Mode', $Mode,
        '-InputTick', $InputTick.ToString([Globalization.CultureInfo]::InvariantCulture),
        '-BatchTick', $BatchTick.ToString([Globalization.CultureInfo]::InvariantCulture),
        '-RecordLimit', $RecordLimit.ToString([Globalization.CultureInfo]::InvariantCulture),
        '-RawLimit', $RawLimit.ToString([Globalization.CultureInfo]::InvariantCulture),
        '-FailureLimit', $FailureLimit.ToString([Globalization.CultureInfo]::InvariantCulture)
    )
    Assert-Analysis ($actual.Count -eq $expected.Count + 1) 'Unexpected launch argument count'
    for ($i = 0; $i -lt $expected.Count; $i++) {
        Assert-Analysis ($actual[$i + 1] -ceq $expected[$i]) 'Unexpected launch argument'
    }
}

function Test-AnalysisBudget([int]$RecordCount, [int]$RecordLimit, [long]$RawBytes, [int]$RawLimit) {
    return $RecordCount -ge 0 -and $RecordCount -le $RecordLimit -and $RawBytes -ge 0 -and $RawBytes -le $RawLimit
}

function Get-AnalysisRawLength([hashtable]$State) {
    $raw = @{
        schemaVersion = 2; context = $State.context; targetPath = $State.targetPath
        records = $State.records.ToArray(); links = $State.links.ToArray()
        overflow = $State.overflow; truncation = $State.truncation; missing = $State.missing.ToArray()
    }
    $json = ConvertTo-Json -InputObject $raw -Depth 12 -Compress -WarningAction Stop 3>$null
    return [Text.UTF8Encoding]::new($false, $true).GetByteCount($json)
}

function Read-AnalysisText([AllowNull()][object]$Value) {
    if ($null -eq $Value) { return $null }
    $text = [string]$Value
    Assert-Analysis ($text.Length -le 8192) 'Diagnostic scalar exceeds 8192 UTF-16 units'
    $null = $script:utf8.GetByteCount($text)
    return $text
}

function ConvertTo-AnalysisDiagnostic([object]$Record) {
    $extent = $Record.Extent
    Assert-Analysis ($null -ne $extent -and $Record.IsSuppressed -is [bool]) 'Diagnostic extent or suppression type'
    $corrections = [Collections.Generic.List[string]]::new()
    foreach ($correction in $Record.SuggestedCorrections) {
        Assert-Analysis ($corrections.Count -lt 256) 'Too many corrections in diagnostic'
        $correctionJson = ConvertTo-Json -InputObject $correction -Compress -Depth 8 -WarningAction Stop 3>$null
        $corrections.Add((Read-AnalysisText $correctionJson))
    }
    return [ordered]@{
        stream = 'Diagnostic'
        rule = Read-AnalysisText $Record.RuleName; severity = Read-AnalysisText $Record.Severity
        start = @($extent.StartLineNumber, $extent.StartColumnNumber, $extent.StartOffset)
        end = @($extent.EndLineNumber, $extent.EndColumnNumber, $extent.EndOffset)
        extentText = Read-AnalysisText $extent.Text; suppressed = $Record.IsSuppressed
        suppressionId = Read-AnalysisText $Record.RuleSuppressionID; corrections = $corrections.ToArray()
        message = Read-AnalysisText $Record.Message; scriptPath = Read-AnalysisText $Record.ScriptPath
    }
}

function Add-AnalysisFailure(
    [hashtable]$State, [Management.Automation.ErrorRecord]$Failure, [string]$Reason
) {
    Stop-AnalysisOnDenial $Failure
    if ($null -eq $State.primaryError) {
        $State.primaryError = $Failure
    }
    elseif (-not [object]::ReferenceEquals($State.primaryError, $Failure)) {
        $held = $false
        foreach ($entry in $State.secondaryErrors) {
            if ([object]::ReferenceEquals($entry, $Failure)) { $held = $true; break }
        }
        if (-not $held) { $State.secondaryErrors.Add($Failure) }
    }
    if ($Reason -and -not $State.missing.Contains($Reason)) { $State.missing.Add($Reason) }
}

function Receive-AnalysisRecord([hashtable]$State, [string]$Origin, [AllowNull()][object]$Record) {
    if ($State.captureBroken) {
        Stop-AnalysisOnDenial $Record
        if ($Record -is [Management.Automation.ErrorRecord]) { Add-AnalysisFailure $State $Record '' }
        return
    }

    $priorCount = $State.records.Count
    $priorLinkCount = $State.links.Count
    $priorReferenceCount = $State.recordRefs.Count
    $priorCounts = $State.counts.Clone()
    $priorBytes = $State.rawBytes
    try {
        if ($Origin -cne 'ErrorVariable') { Stop-AnalysisOnDenial $Record }
        Assert-AnalysisTime
        if (-not (Test-AnalysisBudget ($priorCount + 1) $State.recordLimit $priorBytes $State.rawLimit)) {
            $State.overflow = $true
            throw [InvalidOperationException]::new('Analysis occurrence or raw budget exhausted')
        }

        Add-PssaCaptureRecord -State $State -Origin $Origin -Record $Record
        Stop-AnalysisOnDenial $Record
        Assert-Analysis ($State.records.Count -eq $priorCount + 1) 'Missing capture snapshot'
        $snapshot = $State.records[$priorCount]
        if ($snapshot.kind -ceq 'Diagnostic') { $snapshot.diagnostic = ConvertTo-AnalysisDiagnostic $Record }
        $actualBytes = Get-AnalysisRawLength $State
        if (-not (Test-AnalysisBudget $State.records.Count $State.recordLimit $actualBytes $State.rawLimit)) {
            $State.overflow = $true
            throw [InvalidOperationException]::new('Analysis raw UTF-8 budget exhausted')
        }
        $State.rawBytes = $actualBytes
    }
    catch {
        $failure = $_
        Stop-AnalysisOnDenial $failure
        Stop-AnalysisOnDenial $Record
        # An enriched snapshot is provisional until its full UTF-8 size has been checked.
        if ($State.records.Count -gt $priorCount) {
            $State.records.RemoveAt($priorCount)
            $State.links.RemoveRange($priorLinkCount, $State.links.Count - $priorLinkCount)
            foreach ($key in $priorCounts.Keys) { $State.counts[$key] = $priorCounts[$key] }
        }
        $State.rawBytes = $priorBytes
        if ($State.recordRefs.Count -eq $priorReferenceCount -and $priorReferenceCount -lt $State.recordLimit) {
            $State.recordRefs.Add($Record)
        }
        $State.captureBroken = $true
        $State.flags.captureComplete = $false
        if ($Record -is [Management.Automation.ErrorRecord]) { Add-AnalysisFailure $State $Record '' }
        Add-AnalysisFailure $State $failure "Capture incomplete at next seq=$($priorCount + 1); origin=$Origin"
        throw
    }
}

function Invoke-AnalysisCapture([hashtable]$State, [hashtable]$InvokeParameters) {
    $engineRecords = @()
    $caughtRecord = $null
    $State.flags.invokeStarted = $true
    $script:intervals.invoke = [Diagnostics.Stopwatch]::GetTimestamp()
    try {
        Invoke-ScriptAnalyzer @InvokeParameters *>&1 | ForEach-Object {
            Receive-AnalysisRecord -State $State -Origin Pipeline -Record $_
        }
        $State.flags.invokeReturned = $true
    }
    catch {
        $caughtRecord = $_
        Stop-AnalysisOnDenial $caughtRecord
    }
    finally {
        if (-not $script:accessDenied) {
            foreach ($record in $engineRecords) {
                try { Receive-AnalysisRecord -State $State -Origin ErrorVariable -Record $record }
                catch { Add-AnalysisFailure $State $_ 'ErrorVariable recovery incomplete' }
            }
            if ($null -ne $caughtRecord) {
                try { Receive-AnalysisRecord -State $State -Origin Catch -Record $caughtRecord }
                catch { Add-AnalysisFailure $State $_ 'Catch recovery incomplete' }
            }
        }
    }
    if ($null -ne $script:denialInspectionFailure) {
        $State.missing.Add('Denial inspection incomplete')
        $State.captureBroken = $true
    }
    $State.flags.captureComplete = -not ($State.captureBroken -or $State.overflow -or $State.truncation)
}

function Test-AnalysisAcquisition([hashtable]$State) {
    $flags = $State.flags
    return $flags.moduleReady -and $flags.invokeStarted -and $flags.invokeReturned -and
        $flags.captureComplete -and $flags.postBindingsMatched -and
        -not ($State.overflow -or $State.truncation -or $State.captureBroken) -and
        $State.counts.engineOccurrences -eq 0 -and $State.counts.unknown -eq 0 -and $State.counts.signal -eq 0 -and
        $null -eq $State.primaryError -and $State.secondaryErrors.Count -eq 0 -and $State.missing.Count -eq 0
}

function ConvertTo-AnalysisError([Management.Automation.ErrorRecord]$Failure, [int]$TextLimit) {
    if ($null -eq $Failure) { return $null }
    $exception = $Failure.Exception
    $inner = $exception.InnerException
    $projection = [ordered]@{
        exceptionType = $exception.GetType().FullName; hResult = $exception.HResult
        fullyQualifiedErrorId = $Failure.FullyQualifiedErrorId; category = $Failure.CategoryInfo.ToString()
        message = $exception.Message; exceptionStack = $exception.StackTrace; scriptStack = $Failure.ScriptStackTrace
        position = $(if ($null -ne $Failure.InvocationInfo) { $Failure.InvocationInfo.PositionMessage })
        innerType = $(if ($null -ne $inner) { $inner.GetType().FullName })
        innerHResult = $(if ($null -ne $inner) { $inner.HResult })
    }
    foreach ($key in @($projection.Keys)) {
        $value = $projection[$key]
        if ($value -is [string] -and $value.Length -gt $TextLimit) {
            $length = $TextLimit
            if ($length -gt 0 -and [char]::IsHighSurrogate($value[$length - 1])) { $length-- }
            $projection[$key] = $value.Substring(0, $length)
        }
    }
    return $projection
}

function Get-AnalysisFailureEvidence(
    [Management.Automation.ErrorRecord]$Primary, [object[]]$Secondary, [string[]]$Missing, [int]$Limit
) {
    $summary = @{
        primaryError = ConvertTo-AnalysisError $Primary 8192
        secondaryErrors = @(foreach ($item in $Secondary) { ConvertTo-AnalysisError $item 8192 })
        missing = $Missing
    }
    $size = {
        param([hashtable]$Summary)
        $text = ConvertTo-Json -InputObject $Summary -Depth 12 -Compress -WarningAction Stop 3>$null
        return $script:utf8.GetByteCount($text)
    }
    if ((& $size $summary) -le $Limit) {
        return $summary
    }

    $summary.primaryError = ConvertTo-AnalysisError $Primary 256
    $summary.secondaryErrors = @()
    $summary.missing = @('Failure evidence exceeds budget')
    if ((& $size $summary) -gt $Limit) {
        $summary.primaryError = $null
    }
    foreach ($reason in $Missing) {
        $candidate = $summary.Clone()
        $candidate.missing += $reason
        if ((& $size $candidate) -gt $Limit) { break }
        $summary = $candidate
    }
    foreach ($item in $Secondary) {
        $candidate = $summary.Clone()
        $candidate.secondaryErrors += ConvertTo-AnalysisError $item 256
        if ((& $size $candidate) -gt $Limit) { break }
        $summary = $candidate
    }
    Assert-Analysis ((& $size $summary) -le $Limit) 'Reduced failure evidence exceeds budget'
    return $summary
}

function New-AnalysisParameters([string]$Target, [string]$Pass) {
    $arguments = @{ Path = $Target; ErrorAction = 'Stop'; ErrorVariable = '+engineRecords' }
    switch -CaseSensitive ($Pass) {
        'Base' { $arguments.ExcludeRule = @('PSProvideCommentHelp', 'PSReservedCmdletChar') }
        'Help' { $arguments.IncludeRule = 'PSProvideCommentHelp' }
        'Reserved' { $arguments.IncludeRule = 'PSReservedCmdletChar' }
    }
    return $arguments
}

$state = $null
$sealed = $null
$setupFailure = $null
$script:utilityTrusted = $false
$phase = 'Manifest'
$runId = $null
try {
    [Console]::OutputEncoding = $script:utf8
    Assert-AnalysisTime
    Assert-Analysis ($Digest -cmatch '^[0-9A-F]{64}$' -and $CaseId -cmatch '^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$' -and
        $Mode -cin 'Base', 'Help', 'Reserved', 'Full') 'Unbound analysis arguments'
    $checkedDirectories = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    Assert-PlainAnalysisPath $Manifest $false $checkedDirectories
    $manifestBytes = [IO.File]::ReadAllBytes($Manifest)
    Assert-Analysis ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($manifestBytes)) -ceq $Digest) 'Manifest SHA256 mismatch'
    # Use the same inbox cmdlets at the first JSON call, without a module search.
    $utilityPath = '@@PWSH_WIN@@\Modules\Microsoft.PowerShell.Utility\Microsoft.PowerShell.Utility.psd1'
    $utilityDll = '@@PWSH_WIN@@\Microsoft.PowerShell.Commands.Utility.dll'
    $utilityPin = @{ length = 16826L; sha256 = 'A775FABB09C7716FC17FA3980656DD7B025F37D1C8D851B0C4BD3B4D3AE7FCB0' }
    $utilityDllPin = @{ length = 1656616L; sha256 = 'C2B4FA714A5E0579A5EDDFEFFF5F3200ED686405A745319248925601DCF8DA20' }
    Assert-AnalysisFile $utilityPath $utilityPin $checkedDirectories
    Assert-AnalysisFile $utilityDll $utilityDllPin $checkedDirectories
    Assert-UtilityDirectory $utilityPath
    $null = Import-Module -Name $utilityPath -RequiredVersion 7.0.0.0 -ErrorAction Stop -WarningAction Stop
    Assert-JsonIdentity $utilityPath $utilityDll
    $config = ConvertFrom-Json -InputObject ($script:utf8.GetString($manifestBytes)) -AsHashtable
    Assert-Analysis ($config -is [Collections.IDictionary] -and $config['schemaVersion'] -eq 2 -and
        $config['runId'] -is [string] -and $config['runId'].Length -gt 0 -and $config['runId'].Length -le 128 -and
        $config['pins'] -is [Collections.IDictionary] -and $config['inputs'] -is [array] -and
        $config['modes'] -is [array] -and $Mode -cin $config['modes']) 'Manifest shape or mode'
    $runId = $config['runId']
    $root = $config['root']
    Assert-Analysis ($root -is [string] -and [IO.Path]::IsPathFullyQualified($root) -and
        $Manifest -ceq [IO.Path]::Combine($root, 'manifest.json')) 'Manifest outside execution root'
    $taskRoot = [IO.Directory]::GetParent($PSScriptRoot).FullName
    $experimentParent = [IO.Directory]::GetParent($root).FullName
    Assert-Analysis ($experimentParent -cin @([IO.Path]::Combine($taskRoot, 'stage2'), [IO.Path]::Combine($taskRoot, 'stage3'))) 'Unbound execution root'
    Assert-AnalysisLaunch $config

    $inputs = @($config['inputs'] | Where-Object { $_['id'] -ceq $CaseId })
    Assert-Analysis ($inputs.Count -eq 1 -and $inputs[0] -is [Collections.IDictionary] -and
        $inputs[0]['path'] -is [string]) 'No unique input binding'
    $inputBinding = $inputs[0]
    $targetPath = $inputBinding['path']
    $outputRoot = [IO.Path]::Combine($root, 'run-01', "$CaseId-$Mode")
    $moduleManifest = $config['module']
    Assert-Analysis ($moduleManifest -is [string] -and [IO.Path]::GetFileName($moduleManifest) -ceq 'PSScriptAnalyzer.psd1') 'Invalid analyzer manifest path'
    $moduleDirectory = [IO.Path]::GetDirectoryName($moduleManifest)
    $moduleScript = [IO.Path]::Combine($moduleDirectory, 'PSScriptAnalyzer.psm1')
    $engineDll = [IO.Path]::Combine($moduleDirectory, 'PSv7', 'Microsoft.Windows.PowerShell.ScriptAnalyzer.dll')
    $denialPath = [IO.Path]::Combine($PSScriptRoot, 'Denial.ps1')
    $addPath = [IO.Path]::Combine($PSScriptRoot, 'Add.ps1')
    $sealPath = [IO.Path]::Combine($PSScriptRoot, 'Seal.ps1')
    $seedPath = [IO.Path]::Combine($PSScriptRoot, 'seed.txt')
    $requiredPins = @(
        $PSCommandPath, [Environment]::ProcessPath, [Management.Automation.ErrorRecord].Assembly.Location,
        $moduleManifest, $moduleScript, $engineDll, $denialPath, $addPath, $sealPath, $seedPath
    )
    foreach ($path in $requiredPins) {
        Assert-Analysis ($path -cin $config['pins'].Keys) 'Missing required file pin'
    }
    Assert-Analysis ($targetPath -cnotin $requiredPins) 'Input overlaps executable dependency'

    $phase = 'PreBindings'
    Assert-AnalysisBindings $config $inputBinding $outputRoot
    . $denialPath
    $script:denialLoaded = $true
    . $addPath
    . $sealPath
    foreach ($binding in @(@('Stop-OnAccessDenial', $denialPath), @('Add-PssaCaptureRecord', $addPath),
        @('Complete-PssaCapture', $sealPath))) {
        $command = Get-Command -Name $binding[0] -CommandType Function
        Assert-Analysis ($command.ScriptBlock.File -ceq $binding[1]) 'Candidate function source mismatch'
    }
    $seedSource = $script:utf8.GetString([IO.File]::ReadAllBytes($seedPath))
    $frequency = $script:frequency
    $inputStartTick = $InputTick
    $collectionStartTick = $BatchTick
    $now = { [Diagnostics.Stopwatch]::GetTimestamp() }
    . ([scriptblock]::Create($seedSource))
    Assert-Analysis ($state -is [hashtable]) 'Capture state unavailable'
    $invokeParameters = New-AnalysisParameters $targetPath $Mode
    $state.recordLimit = $RecordLimit
    $state.rawLimit = $RawLimit
    $state.failureLimit = $FailureLimit
    $state.context = [ordered]@{
        runId = $runId; caseId = $CaseId; mode = $Mode; pid = $PID; sha256 = $inputBinding['sha256']
        parameters = $invokeParameters.Clone(); parser = @(); version = $PSVersionTable.PSVersion.ToString()
        edition = $PSVersionTable.PSEdition; modulePath = $null; moduleVersion = $null
        r2 = 'NotApplicable'; recordLimit = $RecordLimit; rawLimit = $RawLimit; failureLimit = $FailureLimit
    }

    $phase = 'Parser'
    $script:intervals.parser = [Diagnostics.Stopwatch]::GetTimestamp()
    Assert-AnalysisTime
    $parseTokens = $null
    $parseErrors = $null
    $null = [Management.Automation.Language.Parser]::ParseFile($targetPath, [ref]$parseTokens, [ref]$parseErrors)
    Assert-Analysis ($null -ne $parseErrors) 'Parser output unavailable'
    $state.context.parser = @($parseErrors | ForEach-Object { Read-AnalysisText $_.ErrorId })
    Assert-Analysis ($state.context.parser.Count -eq 0) 'Parser rejected input before analysis'

    $phase = 'Module'
    $script:intervals.module = [Diagnostics.Stopwatch]::GetTimestamp()
    Assert-AnalysisTime
    Assert-Analysis (@(Get-Module -Name PSScriptAnalyzer).Count -eq 0) 'Analyzer already loaded'
    $null = Import-Module -Name $moduleManifest -RequiredVersion 1.25.0 -ErrorAction Stop -WarningAction Stop 3>$null
    $loaded = @(Get-Module -Name PSScriptAnalyzer)
    Assert-Analysis ($loaded.Count -eq 1 -and $loaded[0].Path -ceq $moduleScript -and
        $loaded[0].Version.ToString() -ceq '1.25.0') 'Loaded analyzer mismatch'
    $diagnosticType = [Microsoft.Windows.PowerShell.ScriptAnalyzer.Generic.DiagnosticRecord]
    $analyzer = Get-Command -Name Invoke-ScriptAnalyzer
    Assert-Analysis ($diagnosticType.Assembly.Location -ceq $engineDll -and
        [Diagnostics.FileVersionInfo]::GetVersionInfo($engineDll).FileVersion -ceq '1.25.0' -and
        $analyzer -is [Management.Automation.CmdletInfo] -and
        $analyzer.ImplementingType.Assembly.Location -ceq $engineDll) 'Analyzer command or engine mismatch'
    $state.context.modulePath = $loaded[0].Path
    $state.context.moduleVersion = $loaded[0].Version.ToString()
    $state.flags.moduleReady = $true
    $script:intervals.loaded = [Diagnostics.Stopwatch]::GetTimestamp()
    Assert-AnalysisFile $targetPath $inputBinding $checkedDirectories

    $phase = 'Capture'
    $state.rawBytes = Get-AnalysisRawLength $state
    if (-not (Test-AnalysisBudget 0 $state.recordLimit $state.rawBytes $state.rawLimit)) {
        $state.overflow = $true
        throw [InvalidOperationException]::new('Raw envelope cannot fit remaining budget')
    }
    Assert-AnalysisTime
    Invoke-AnalysisCapture $state $invokeParameters

    $phase = 'PostBindings'
    $script:intervals.post = [Diagnostics.Stopwatch]::GetTimestamp()
    Assert-AnalysisBindings $config $inputBinding $outputRoot
    Assert-AnalysisTime
    $state.flags.postBindingsMatched = $true
}
catch {
    $setupFailure = $_
    Stop-AnalysisOnDenial $setupFailure
    if (-not $script:utilityTrusted) {
        # No JSON cmdlet is safe to resolve here. The supervisor retains both pipes.
        $reason = $setupFailure.Exception.GetType().FullName
        $observed = if ($null -ne $state) { $state.records.Count } else { 0 }
        [Console]::Error.WriteLine("Utility unavailable phase=$phase case=$CaseId mode=$Mode records=$observed type=$reason")
        exit 2
    }
    if ($null -ne $state -and $state.ContainsKey('context')) {
        Add-AnalysisFailure $state $setupFailure "Analysis incomplete at $phase"
    }
}

$hasState = $null -ne $state -and $state.ContainsKey('context')
$script:intervals.seal = [Diagnostics.Stopwatch]::GetTimestamp()
if ($hasState) {
    if (-not (Test-AnalysisAcquisition $state)) { $state.context.r2 = 'Unobservable' }
    $saveDeadline = [Math]::Min($InputTick + 10 * $script:frequency, $BatchTick + 30 * $script:frequency)
    $saveRoot = $state.outputRoot
    $save = {
        [CmdletBinding()]
        param([string]$AbsolutePath, [byte[]]$Bytes)
        if (-not [IO.Path]::IsPathFullyQualified($AbsolutePath) -or
            [IO.Path]::GetDirectoryName($AbsolutePath) -cne $saveRoot -or
            [IO.Path]::GetFileName($AbsolutePath) -cnotin 'raw.json', 'result.json') {
            throw [InvalidOperationException]::new('Save path outside bound slot')
        }
        if ([Diagnostics.Stopwatch]::GetTimestamp() -ge $saveDeadline) {
            throw [TimeoutException]::new('Deadline before file creation')
        }
        $file = [IO.File]::Open($AbsolutePath, 'CreateNew', 'Write', 'None')
        try {
            $file.Write($Bytes, 0, $Bytes.Length)
            $file.Flush($true)
        }
        finally { $file.Dispose() }
        return @{
            path = $AbsolutePath; length = $Bytes.LongLength
            sha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($Bytes))
        }
    }.GetNewClosure()
    try {
        $sealed = Complete-PssaCapture -State $state -Flags $state.flags -Now $state.now -Save $save
    }
    catch { Add-AnalysisFailure $state $_ 'Capture finalization failed' }
}
$afterSaveTick = [Diagnostics.Stopwatch]::GetTimestamp()

try {
    if ($hasState) {
        try { Assert-AnalysisTime }
        catch { Add-AnalysisFailure $state $_ 'Work deadline reached at final observation' }
    }
    $rawArtifact = $null
    $resultArtifact = $null
    if ($hasState) {
        foreach ($artifact in $state.artifacts) {
            if ($artifact.status -cne 'Saved') { continue }
            if ($artifact.kind -ceq 'Raw') { $rawArtifact = $artifact }
            elseif ($artifact.kind -ceq 'Result') { $resultArtifact = $artifact }
        }
    }
    $primary = if ($hasState) { $state.primaryError } else { $setupFailure }
    $secondary = @(if ($hasState) { $state.secondaryErrors.ToArray() })
    $missing = @(if ($hasState) { $state.missing.ToArray() } else { "Analysis incomplete at $phase" })
    $evidence = Get-AnalysisFailureEvidence $primary $secondary $missing $FailureLimit
    $receipt = [ordered]@{
        schemaVersion = 2; runId = $runId; caseId = $CaseId; mode = $Mode; pid = $PID
        flags = $(if ($hasState) { $state.flags.Clone() })
        counts = $(if ($hasState) { $state.counts.Clone() })
        resultSha256 = $(if ($null -ne $resultArtifact) { $resultArtifact.sha256 })
        resultLength = $(if ($null -ne $resultArtifact) { $resultArtifact.length })
        rawSha256 = $(if ($null -ne $rawArtifact) { $rawArtifact.sha256 })
        rawLength = $(if ($null -ne $rawArtifact) { $rawArtifact.length })
        afterSaveTick = $afterSaveTick
        ticks = $script:intervals
        captureStatus = $(if ($null -ne $sealed) { $sealed.captureStatus } else { 'Incomplete' })
        gateStatus = $(if ($null -ne $sealed) { $sealed.gateStatus } else { 'FAIL' })
        missing = $evidence.missing; primaryError = $evidence.primaryError; secondaryErrors = $evidence.secondaryErrors
    }
    $normal = $hasState -and $null -ne $sealed -and $sealed.captureStatus -ceq 'Complete' -and
        $state.flags.savedWithinDeadline -and $null -ne $rawArtifact -and $null -ne $resultArtifact -and
        (Test-AnalysisAcquisition $state)
    $line = ConvertTo-Json -InputObject $receipt -Depth 16 -Compress -WarningAction Stop 3>$null
    [Console]::Out.WriteLine($line)
    [Console]::Out.Flush()
    if ($normal) { exit 0 }
}
catch { Stop-AnalysisOnDenial $_ }
exit 2
