<#
.SYNOPSIS
    Supervise the approved V2 synthetic series in order, once.
.DESCRIPTION
    Validate the frozen inputs and execute only the new synthetic probe.
    The caller must retain the final receipt and process exit.
.PARAMETER FreezeSha256
    Pre-reviewed SHA256 of the fixed manifest.
.EXAMPLE
    ./Invoke-Series.ps1 -FreezeSha256 $approvedDigest
.NOTES
    Requires : PowerShell 7.6.11 Core (ps7), Windows.
    Exit 0 for complete observation, 2 for failure, 4 for access refusal.
#>
#Requires -Version 7.6
[CmdletBinding()]
param([Parameter(Mandatory)][ValidatePattern('^[0-9A-F]{64}$')][string]$FreezeSha256)
Set-StrictMode -Version 3.0
$ErrorActionPreference = 'Stop'

# Before the manifest has been checked, no helper may be loaded from disk.
# This also handles exceptions raised by teardown itself, even after an earlier refusal.
function Get-SupervisorFailureCode {
    param([Management.Automation.ErrorRecord]$Failure)
    if ($Failure.CategoryInfo.Category -eq [Management.Automation.ErrorCategory]::PermissionDenied) { return 4 }
    $exception = $Failure.Exception
    while ($null -ne $exception) {
        if ($exception -is [UnauthorizedAccessException] -or $exception -is [Security.SecurityException] -or
            $exception.HResult -eq -2147024891 -or
            ($exception -is [ComponentModel.Win32Exception] -and $exception.NativeErrorCode -eq 5)) {
            return 4
        }
        $exception = $exception.InnerException
    }
    return 2
}

function Save-CmdletEvidence {
    param([string]$Name, [AllowEmptyCollection()][byte[]]$Bytes)
    $file = [IO.File]::Open((Join-Path $out $Name), 'CreateNew', 'Write', 'None')
    try {
        $file.Write($Bytes, 0, $Bytes.Length)
        $file.Flush($true)
    }
    finally { $file.Dispose() }
}

function Assert-CmdletFiles {
    foreach ($pin in $pins.GetEnumerator()) {
        if ([IO.File]::GetAttributes($pin.Key) -band [IO.FileAttributes]::ReparsePoint) { throw 'ReparseFile' }
        if ((Get-FileHash -LiteralPath $pin.Key -Algorithm SHA256).Hash -cne $pin.Value) { throw 'BindingDrift' }
    }
}

function Assert-SeriesTime {
    param([double]$TotalMs, [double]$CaseMs = 0)
    if ([DateTimeOffset]::UtcNow -ge $stopAt) { throw 'TaskDeadline' }
    if ($CaseMs -ge 5000) { throw 'CaseDeadline' }
    if ($TotalMs -ge 30000) { throw 'SeriesDeadline' }
}

function Assert-SyntheticReceipt {
    param([Collections.IDictionary]$Report, [Collections.IDictionary]$ExpectedRow)
    if ($Report.culture -cne 'ja-JP' -or $Report.uiCulture -cne 'ja-JP' -or
        $null -ne $Report.failure -or $Report.evidence -isnot [Collections.IDictionary] -or
        $Report.original.status -cne 'PASS' -or $Report.original.id -cne $ExpectedRow.id -or
        $Report.original.gateStatus -cne $ExpectedRow.expect.gateStatus -or $Report.checks.status -cne 'PASS') { throw 'Incomplete observation' }
    foreach ($key in 'fixtureCalls','testCalls','checksCalls') {
        if ($Report[$key] -isnot [long] -or $Report[$key] -ne 1) { throw "Call count $key" }
    }
    $ev = $Report.evidence
    $test = $Report.original
    foreach ($name in 'captureStatus','gateStatus') {
        if ($ev[$name] -isnot [string] -or -not [object]::Equals($ev[$name],$test[$name])) { throw "Receipt status $name" }
    }
    foreach ($group in 'flags','counts') {
        $names = if ($group -ceq 'flags') { $truth.flagKeys } else { $truth.countKeys }
        if ($ev[$group] -isnot [Collections.IDictionary] -or $test[$group] -isnot [Collections.IDictionary] -or
            $ev[$group].Count -ne $names.Count -or $test[$group].Count -ne $names.Count) { throw "Missing $group" }
        foreach ($name in $names) {
            $value = $ev[$group][$name]
            if (($group -ceq 'flags' -and $value -isnot [bool]) -or
                ($group -ceq 'counts' -and ($value -isnot [long] -or $value -lt 0)) -or
                -not [object]::Equals($test[$group][$name],$value)) { throw "Receipt mismatch $name" }
        }
    }
    foreach ($name in 'resultCount','rawCount','recordRefCount','saveCalls','tick','linkCount') {
        if ($ev[$name] -isnot [long] -or $ev[$name] -lt 0) { throw "Missing measure $name" }
    }
    if ($ev.resultCount -ne 1 -or $ev.detailSource -cne 'Result' -or $ev.missing -isnot [array] -or
        $ev.stateMissing -isnot [array] -or $ev.saveOrder -isnot [array] -or $ev.saveOrder.Count -ne $ev.saveCalls -or
        $ev.overflow -isnot [bool] -or $ev.captureBroken -isnot [bool] -or
        $ev.finalized -isnot [bool] -or -not $ev.finalized) { throw 'Incomplete measures' }
    $module = $Report.module
    if ($module.version -cne '1.25.0' -or $module.fileVersion -cne '1.25.0' -or $module.assemblyVersion -cne '1.25.0.0' -or
        -not $pins.Contains($module.path) -or -not $pins.Contains($module.engineDll) -or
        [IO.Path]::GetFileName($module.path) -cne 'PSScriptAnalyzer.psm1' -or
        [IO.Path]::GetFileName($module.engineDll) -cne 'Microsoft.Windows.PowerShell.ScriptAnalyzer.dll') { throw 'Module mismatch' }
    if ($ExpectedRow.id -ceq 'C07') {
        $w = $ev.wrapper
        if ($w -isnot [Collections.IDictionary] -or $w.Count -ne 17 -or $w.case -cne 'C07' -or
            $w.seq -isnot [long] -or $w.seq -ne 2 -or $w.kind -cne 'Engine' -or $w.origin -cne 'ErrorVariable' -or
            $w.wrapperType -cne 'System.Management.Automation.CmdletInvocationException' -or
            $w.rawType -cne $w.wrapperType -or $w.projectionType -cne 'System.Management.Automation.ErrorRecord' -or
            $w.linkCount -isnot [long] -or $w.linkCount -ne $ev.linkCount -or $w.linkCount -lt 1) { throw 'C07 wrapper' }
        foreach ($key in 'sidecarCreated','sameProjectionRecordRef','sameCatchAException','linksBacked') {
            if (-not [object]::Equals($w[$key],$true)) { throw "C07 missing reference $key" }
        }
        foreach ($key in 'sameProjectionCatchRecord','sameProjectionCatchException','sameProjectionARecord','sameProjectionAException','sameCatchARecord') {
            if ($w[$key] -isnot [bool]) { throw "C07 missing observation $key" }
        }
    }
    if ($ExpectedRow.id -ceq 'C12') {
        $g = $ev.getter
        if ($g -isnot [Collections.IDictionary] -or $g.Count -ne 18 -or $g.case -cne 'C12' -or
            $ev.brokenRefPositions -isnot [array] -or $ev.brokenRefPositions.Count -ne 1 -or
            $ev.brokenRefPositions[0] -ne 2 -or $ev.rawCount -ne 1 -or $ev.recordRefCount -ne 2 -or
            -not $ev.captureBroken -or $ev.flags.captureComplete -or $ev.counts.unknown -ne 0 -or
            $ev.missing.Count -lt 1 -or $g.exceptionTypes -isnot [array] -or $g.exceptionMessages -isnot [array] -or
            $g.exceptionTypes.Count -notin 1..16 -or $g.exceptionMessages.Count -ne $g.exceptionTypes.Count -or
            $g.primaryType -isnot [string] -or $g.primaryType -cne $g.exceptionTypes[0]) { throw 'C12 getter shape' }
        foreach ($key in 'sameBroken','sameGetterScript','prefixRefSame','brokenRefAt2','captureBroken','primarySame',
            'exactGetterCause','causeChainComplete','stateCaptureComplete','resultCaptureComplete') {
            if (-not [object]::Equals($g[$key], ($key -cnotin 'stateCaptureComplete','resultCaptureComplete'))) { throw "C12 getter $key" }
        }
        foreach ($key in 'rawCount','stateRawCount','recordRefCount','missingCount') {
            $targetCount = switch ($key) {
                'recordRefCount' { 2 }
                'missingCount' { $ev.missing.Count }
                default { 1 }
            }
            if ($g[$key] -isnot [long] -or $g[$key] -ne $targetCount) { throw "C12 getter count $key" }
        }
        $foundCause = $false
        for ($index = 0; $index -lt $g.exceptionTypes.Count; $index++) {
            if ($g.exceptionTypes[$index] -ceq 'System.Management.Automation.RuntimeException' -and
                $g.exceptionMessages[$index] -ceq 'CAP.Memory.Getter') { $foundCause = $true }
        }
        if (-not $foundCause) { throw 'C12 getter cause' }
    }
    if ($ExpectedRow.id -ceq 'C13') {
        $sv = $ev.saveTransport
        $controls = $ev.saveControls
        if ($sv -isnot [Collections.IDictionary] -or $sv.Count -ne 12 -or $sv.case -cne 'C13' -or
            $sv.eventCount -isnot [long] -or $sv.eventCount -ne 1 -or
            $sv.secondaryCount -isnot [long] -or $sv.secondaryCount -ne 2 -or
            $sv.wrapperType -cne 'System.Management.Automation.CmdletInvocationException' -or
            $sv.projectionType -cne 'System.Management.Automation.ErrorRecord' -or
            $sv.caughtType -cne 'System.Management.Automation.ErrorRecord' -or
            $ev.secondaries.Count -ne 2 -or $ev.memoryFileCount -ne 1 -or $ev.partialLength -ne 16 -or
            -not [object]::Equals($ev.partialMatchesFile,$true) -or
            -not [object]::Equals($ev.primary.sameRecord,$true) -or
            -not [object]::Equals($ev.secondaries[0].sameRecord,$true) -or
            -not [object]::Equals($ev.secondaries[1].sameRecord,$false) -or
            -not [object]::Equals($ev.secondaries[1].sameException,$true) -or
            $controls -isnot [array] -or $controls.Count -ne 5) { throw 'C13 save receipt' }
        foreach ($key in 'primarySameA','projectionSameS','caughtSameS','caughtSameExceptionS','projectionAt0','caughtAt1') {
            if (-not [object]::Equals($sv[$key], ($key -cne 'caughtSameS'))) { throw "C13 identity $key" }
        }
        $controlIds = @('MissingEvents','WrapperType','ProjectionIdentity','SecondaryOrder','PartialBytes')
        for ($i = 0; $i -lt 5; $i++) {
            $expectedError = 'C13 save: ' + $controlIds[$i]
            $control = $controls[$i]
            if ($control -isnot [Collections.IDictionary] -or $control.Count -ne 3 -or
                $control.id -cne $controlIds[$i] -or $control.expected -cne $expectedError -or
                $control.actual -cne $expectedError) { throw 'C13 negative control' }
        }
    }
    if ($ExpectedRow.id -ceq 'C16') {
        $ledger = $ev.ledger
        if ($ev.followupBefore -cne 'PendingBinding' -or $ev.followup -cne 'NotRun' -or $ev.tick -ne 30000 -or
            $ev.saveCalls -ne 0 -or $ledger.collectorCalls -isnot [long] -or $ledger.collectorCalls -ne 1 -or
            $ledger.assertionsCalls -isnot [long] -or $ledger.assertionsCalls -ne 0 -or
            $ledger.captureResultSame -isnot [bool] -or -not $ledger.captureResultSame -or
            $ledger.exits -isnot [array] -or $ledger.exits.Count -ne 2 -or
            $ledger.exits[0].stage -cne 'Collector' -or $ledger.exits[1].stage -cne 'Caller') { throw 'C16 ledger' }
        foreach ($exitRow in $ledger.exits) {
            if ($exitRow.code -isnot [long] -or $exitRow.code -ne 2) { throw 'C16 exit' }
        }
        foreach ($part in $ev.binding,$ev.binding.collector,$ev.binding.caller) {
            $path = [IO.Path]::GetFullPath($part.path)
            if (-not $pins.Contains($path) -or $pins[$path] -cne $part.sha256) { throw 'C16 identity' }
        }
        if ([IO.Path]::GetFileName($ev.binding.path) -cne 'capture-binding.json' -or
            [IO.Path]::GetFileName($ev.binding.collector.path) -cne 'Invoke-PssaCapture.ps1' -or
            [IO.Path]::GetFileName($ev.binding.caller.path) -cne 'CAP-V-receipt.json') { throw 'C16 sources' }
    }
    $expected = $ExpectedRow.expect
    $actual = $Report.checks.actual
    Assert-CmdletVector -Actual $Report.original.checkedKeys -Expected @($expected.Keys)
    if ($actual -isnot [Collections.IDictionary] -or $actual.Count -ne $expected.Count) { throw 'Check count' }
    foreach ($key in $expected.Keys) {
        if ($key -cnotin $actual.Keys) { throw "Missing $key" }
        $want = $expected[$key]
        $got = $actual[$key]
        if ($key -cin 'engineOccurrencesMin','rawCountMin','errorVariableMin','missingMin') {
            if ($got -isnot [long] -or $got -lt $want) { throw "Minimum $key" }
        }
        elseif ($want -is [array]) { Assert-CmdletVector -Actual $got -Expected $want }
        elseif (-not [object]::Equals($got, $want)) { throw "Value $key" }
    }
    foreach ($key in $expected.Keys) {
        $value = $actual[$key]
        if ($key -cin $truth.countKeys -and $value -ne $ev.counts[$key]) { throw "Disputed count $key" }
        if ($key -cin $truth.flagKeys -and $value -ne $ev.flags[$key]) { throw "Disputed flag $key" }
        switch ($key) {
            'clockTick' { if ($ev.tick -ne $value) { throw 'Disputed tick' } }
            'rawCountMin' { if ($ev.rawCount -ne $value) { throw 'Disputed raw' } }
            'linksCount' { if ($ev.linkCount -ne $value) { throw 'Disputed links' } }
            'engineOccurrencesMin' { if ($ev.counts.engineOccurrences -ne $value) { throw 'Disputed occurrences' } }
            'missingMin' { if ($ev.missing.Count -ne $value) { throw 'Disputed missing' } }
            { $_ -cin 'gateStatus','captureStatus','rawCount','overflow','saveCalls' } {
                if (-not [object]::Equals($ev[$key], $value)) { throw "Disputed $key" }
            }
        }
    }
}

function Receive-CmdletLine {
    param([string]$Line)
    $index = $state.completed
    if ($index -ge $modes.Count) { throw 'ExtraLine' }
    $mode = $modes[$index]
    if (-not $caseClock.IsRunning) {
        if ($Line -cne "READY $mode") { throw 'UnexpectedReady' }
        Assert-SeriesTime -TotalMs $total.Elapsed.TotalMilliseconds
        $caseClock.Restart()
        $state.inFlight = $mode
        $state.lineReceived = $false
        $state.sent++
        $child.StandardInput.WriteLine("GO $mode")
        $child.StandardInput.Flush()
        return
    }
    $state.lineReceived = $true
    $Line = ConvertFrom-SuiteFrame $Line
    Assert-CmdletResult -Line $Line -Mode $mode -ChildId $child.Id -Expected $vector
    $metadata = ConvertFrom-Json -InputObject $Line -AsHashtable -Depth 32
    if ($metadata.version -cne '7.6.11' -or $metadata.edition -cne 'Core' -or
        $metadata.schema -cne 'PSSA.Synthetic.2') {
        throw 'ProbeContract'
    }
    if ($mode -ceq 'C06') {
        $pairOutput = @(Assert-SuitePair -Report $metadata -ExpectedRow $rows[$index] -ElapsedMs $caseClock.Elapsed.TotalMilliseconds -Vector $vector -Pins $pins -Truth $truth)
        if ($pairOutput.Count -ne 0) { throw 'Pair validation output' }
    } else {
        Assert-SyntheticReceipt -Report $metadata -ExpectedRow $rows[$index]
    }
    $ms = $caseClock.Elapsed.TotalMilliseconds
    Assert-SeriesTime -TotalMs $total.Elapsed.TotalMilliseconds -CaseMs $ms
    $state.caseMs[$mode] = $ms
    $state.inFlight = $null
    $caseClock.Reset()
    $state.completed++
}

$utf8 = [Text.UTF8Encoding]::new($false, $true)
$repo = '@@ROOT_WIN@@'
$homeDir = '@@PWSH_WIN@@'
$exe = Join-Path $homeDir 'pwsh.exe'
$task = Join-Path $repo 'tasks/PSSA-PIPELINE-V2-001/stage1-full'
$out = Join-Path $task 'run-01'
$manifest = Join-Path $task 'freeze.json'
$probe = Join-Path $task 'Probe.ps1'
$vector = [string[]]@('-NoLogo', '-NoProfile', '-NonInteractive', '-File', $probe)
$modes = @(1..20 | ForEach-Object { 'C{0:D2}' -f $_ })
$child = [Diagnostics.Process]::new()
$started = $false
$denied = $false
$owned = $false
$reason = $null
$total = [Diagnostics.Stopwatch]::new()
$caseClock = [Diagnostics.Stopwatch]::new()
$state = [ordered]@{
    freeze = $FreezeSha256
    sent = 0
    completed = 0
    caseMs = [ordered]@{}
    inFlight = $null
    lineReceived = $false
    failedAtMs = $null
    failedCaseMs = $null
    exitConfirmed = $false
    exitCode = $null
    terminationRequested = $false
    eof = $false
}
$stdout = [IO.MemoryStream]::new()
$stderr = [IO.MemoryStream]::new()

try {
    if ($PSScriptRoot -cne $task -or (Get-Location).Path -cne $repo -or
        [Environment]::ProcessPath -cne $exe -or $PSVersionTable.PSVersion.ToString() -cne '7.6.11' -or
        $PSVersionTable.PSEdition -cne 'Core') { throw 'HostMismatch' }
    $stopAt = [DateTimeOffset]::Parse('2026-12-13T04:34:44+09:00')
    if ([DateTimeOffset]::UtcNow.AddMinutes(2) -ge $stopAt) { throw 'Launch window closed' }
    $dir = [IO.DirectoryInfo]::new($task)
    while ($null -ne $dir) {
        if ([IO.File]::GetAttributes($dir.FullName) -band [IO.FileAttributes]::ReparsePoint) { throw 'ReparseDirectory' }
        $dir = $dir.Parent
    }
    $blob = [IO.File]::ReadAllBytes($manifest)
    if ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($blob)) -cne $FreezeSha256) { throw 'BadFreeze' }
    $pins = ConvertFrom-Json -InputObject ($utf8.GetString($blob)) -AsHashtable
    $pins.Add($manifest, $FreezeSha256)
    Assert-CmdletFiles
    . (Join-Path $task 'Gate.ps1')
    . (Join-Path $task 'Wire.ps1')
    . (Join-Path $task 'QGate.ps1')
    . (Join-Path $task 'SuiteChecks.ps1')
    $truth = Get-Content -LiteralPath (Join-Path $task 'expectations.json') -Raw -Encoding utf8 | ConvertFrom-Json -AsHashtable
    $rows = @($truth.cases)
    Assert-CmdletVector -Actual @($rows.id) -Expected $modes
    $casesBefore = Get-Content -LiteralPath (Join-Path $repo 'tasks/PSSA-QUALIFICATION-V2-001/qualification.json') -Raw -Encoding utf8 | ConvertFrom-Json -AsHashtable
    if ($casesBefore.qualification.status -cne 'Qualified' -or
        $casesBefore.qualification.direct -cne 'Matched' -or $casesBefore.qualification.copy -cne 'Matched') { throw 'C06 incomplete' }
    $info = $child.StartInfo
    $info.FileName = $exe
    $info.WorkingDirectory = $repo
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardInputEncoding = $utf8
    foreach ($element in $vector) { $info.ArgumentList.Add($element) }
    $null = New-Item -ItemType Directory -Path $out -ErrorAction Stop
    $owned = $true
    $state.exe = $info.FileName
    $state.cwd = $info.WorkingDirectory
    $state.argv = @($info.ArgumentList)
    $state.arguments = $info.Arguments
    $state.startUtc = [DateTime]::UtcNow.ToString('o')
    $total.Start()
    Assert-CmdletLaunch -Info $info -Expected $vector
    $started = $child.Start()
    if (-not $started) { throw 'NotStarted' }
    $state.pid = $child.Id
    $buf = [byte[]]::new(4096)
    $errBuf = [byte[]]::new(4096)
    $pipe = $child.StandardOutput.BaseStream
    $errPipe = $child.StandardError.BaseStream
    $read = $pipe.ReadAsync($buf, 0, $buf.Length)
    $errRead = $errPipe.ReadAsync($errBuf, 0, $errBuf.Length)
    $offset = 0
    while ($null -ne $read -or $null -ne $errRead -or -not $child.HasExited) {
        if ($child.HasExited -and $child.ExitCode -eq 4) { throw [UnauthorizedAccessException]::new() }
        Assert-SeriesTime -TotalMs $total.Elapsed.TotalMilliseconds -CaseMs $caseClock.Elapsed.TotalMilliseconds
        if ($null -ne $errRead -and $errRead.IsCompleted) {
            $n = $errRead.GetAwaiter().GetResult()
            $errRead = $null
            if ($n -gt 0) {
                $stderr.Write($errBuf, 0, $n)
                if ($utf8.GetString($errBuf, 0, $n) -match 'UnauthorizedAccess|Access (is )?denied|PermissionDenied|アクセス.*拒否') {
                    throw [UnauthorizedAccessException]::new()
                }
                throw 'UnexpectedStderr'
            }
        }
        if ($null -ne $read -and $read.IsCompleted) {
            $n = $read.GetAwaiter().GetResult()
            $read = $null
            if ($n -gt 0) {
                $room = 65536 - $stdout.Length
                $stdout.Write($buf, 0, [Math]::Min([int]$room, $n))
                if ($n -ge $room) { throw 'StdoutLimit' }
                $bytes = $stdout.GetBuffer()
                while ($offset -lt $stdout.Length) {
                    $endLine = [Array]::IndexOf($bytes, [byte]10, [int]$offset, [int]($stdout.Length - $offset))
                    if ($endLine -lt 0) { break }
                    $line = $utf8.GetString($bytes, $offset, ($endLine - $offset)).TrimEnd([char]13)
                    $offset = $endLine + 1
                    Receive-CmdletLine -Line $line
                }
                $read = $pipe.ReadAsync($buf, 0, $buf.Length)
            }
        }
        [Threading.Thread]::Sleep(2)
    }
    $state.eof = $true
    if ($offset -ne $stdout.Length -or $state.completed -ne $modes.Count -or $child.ExitCode -ne 0) { throw 'Incomplete' }
    Assert-CmdletFiles
    $state.postBindings = $true
}
catch {
    $denied = (Get-SupervisorFailureCode -Failure $_) -eq 4
    $reason = $_.Exception.Message
    if (-not $denied) {
        $state.failedAtMs = $total.Elapsed.TotalMilliseconds
        if ($caseClock.IsRunning) { $state.failedCaseMs = $caseClock.Elapsed.TotalMilliseconds }
    }
}
finally {
    try {
        if ($started) {
            if (-not $child.HasExited) {
                $state.terminationRequested = $true
                $child.Kill($true)
            }
            $state.exitConfirmed = $child.WaitForExit(1000)
            if ($state.exitConfirmed) {
                $state.exitCode = $child.ExitCode
                if ($child.ExitCode -eq 4) { $denied = $true }
            }
        }
        $child.Dispose()
    }
    catch {
        if ($denied -or (Get-SupervisorFailureCode -Failure $_) -eq 4) { exit 4 }
        [Console]::Error.WriteLine('Teardown failure. Exit state unverified.')
        exit 2
    }
}
if ($denied) { exit 4 }
if (-not $owned) {
    [Console]::Error.WriteLine($reason)
    exit 2
}
try {
    $state.stopReason = $reason
    $state.planned = $modes
    $state.remaining = $modes.Count - $state.sent
    $state.notRun = @($modes | Select-Object -Skip $state.sent)
    $state.sentUnconfirmed = @(if ($state.sent -gt $state.completed) { $modes[$state.completed] })
    $state.stdoutBytes = $stdout.Length
    $state.stderrBytes = $stderr.Length
    $state.stdoutSha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($stdout.ToArray()))
    $state.stderrSha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($stderr.ToArray()))
    $state.endUtc = [DateTime]::UtcNow.ToString('o')
    $state.beforeSaveMs = $total.Elapsed.TotalMilliseconds
    Save-CmdletEvidence -Name 'stdout.txt' -Bytes $stdout.ToArray()
    Save-CmdletEvidence -Name 'stderr.txt' -Bytes $stderr.ToArray()
    $summary = $utf8.GetBytes(($state | ConvertTo-Json -Depth 6 -Compress))
    if ($summary.Length -ge 16384) { throw 'SummaryLimit' }
    Save-CmdletEvidence -Name 'run.json' -Bytes $summary
    $after = $total.Elapsed.TotalMilliseconds
    if ($null -eq $reason -and [DateTimeOffset]::UtcNow -ge $stopAt) { $reason = 'TaskDeadlineAfterSave' }
    if ($null -eq $reason -and $after -ge 30000) { $reason = 'SeriesDeadlineAfterSave' }
    $accepted = $null -eq $reason -and $state.exitConfirmed -and $state.exitCode -eq 0 -and
        $state.completed -eq $modes.Count -and $state.sent -eq $modes.Count -and $state.eof -and $state.postBindings -and $after -lt 30000 -and [DateTimeOffset]::UtcNow -lt $stopAt
    $receipt = [ordered]@{
        accepted = $accepted
        afterSaveMs = $after
        runSha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($summary))
        stopReason = $reason
    }
    [Console]::Out.WriteLine(($receipt | ConvertTo-Json -Compress))
    if (-not $accepted) { exit 2 }
}
catch {
    if (Test-CmdletDenial -Failure $_) { exit 4 }
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 2
}
exit 0
