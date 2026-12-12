# Pure V2 C06 evidence qualification. Definitions only; no I/O.
function Stop-V2Q {
    param([string]$Id, [string]$Status = 'Rejected')
    throw [InvalidOperationException]::new("$Id|$Status")
}
function Assert-V2Q {
    param([bool]$Condition, [string]$Id, [string]$Status = 'Rejected')
    if (-not $Condition) { Stop-V2Q $Id $Status }
}
function Test-V2QKeys {
    param($Value, [string[]]$Keys, [string]$Id)
    Assert-V2Q ($Value -is [Collections.IDictionary]) $Id 'Unavailable'
    $names = @($Value.Keys)
    Assert-V2Q ($names.Count -eq $Keys.Count) $Id 'Unavailable'
    foreach ($name in $names) {
        Assert-V2Q ($name -is [string] -and $name -cin $Keys) $Id 'Unavailable'
    }
}
function Test-V2QType {
    param($Value, [string]$Kind, [string]$Id)
    $valid = switch ($Kind) {
        'string' { $Value -is [string] }
        'bool' { $Value -is [bool] }
        'int' { $Value -is [int] -or $Value -is [long] }
        'number' { $Value -is [double] -or $Value -is [decimal] -or $Value -is [int] -or $Value -is [long] }
        'array' { $Value -is [array] }
        'dict' { $Value -is [Collections.IDictionary] }
    }
    Assert-V2Q $valid $Id 'Unavailable'
}
function Test-V2QFields {
    param($Value, [string]$Id, [string[]]$Strings = @(), [string[]]$Bools = @(),
        [string[]]$Ints = @(), [string[]]$Numbers = @(), [string[]]$Arrays = @(),
        [string[]]$Dicts = @(), [string[]]$Nullables = @())
    $keys = @($Strings) + @($Bools) + @($Ints) + @($Numbers) + @($Arrays) + @($Dicts) + @($Nullables)
    Test-V2QKeys $Value $keys $Id
    foreach ($key in $Strings) { Test-V2QType $Value[$key] string $Id }
    foreach ($key in $Bools) { Test-V2QType $Value[$key] bool $Id }
    foreach ($key in $Ints) { Test-V2QType $Value[$key] int $Id }
    foreach ($key in $Numbers) { Test-V2QType $Value[$key] number $Id }
    foreach ($key in $Arrays) { Test-V2QType $Value[$key] array $Id }
    foreach ($key in $Dicts) { Test-V2QType $Value[$key] dict $Id }
}
function Test-V2QEqual {
    param($Actual, $Expected)
    if ($null -eq $Expected) { return $null -eq $Actual }
    if ($Expected -is [array]) {
        if ($Actual -isnot [array] -or $Actual.Count -ne $Expected.Count) { return $false }
        for ($i = 0; $i -lt $Expected.Count; $i++) {
            if (-not (Test-V2QEqual $Actual[$i] $Expected[$i])) { return $false }
        }
        return $true
    }
    if ($Expected -is [bool]) { return $Actual -is [bool] -and $Actual -eq $Expected }
    if ($Expected -is [string]) { return $Actual -is [string] -and $Actual -ceq $Expected }
    return ($Actual -is [int] -or $Actual -is [long]) -and $Actual -eq $Expected
}
function Test-V2QFixedType {
    param($Value, $Template, [string]$Id)
    if ($Template -is [array]) {
        Test-V2QType $Value array $Id
        foreach ($item in $Value) { Test-V2QType $item string $Id }
    } elseif ($Template -is [bool]) { Test-V2QType $Value bool $Id }
    elseif ($Template -is [string]) { Test-V2QType $Value string $Id }
    else { Test-V2QType $Value int $Id }
}
function Test-V2QVector {
    param($Actual, $Expected, [string]$Id)
    Assert-V2Q ($Actual -is [array]) $Id 'Unavailable'
    Assert-V2Q ($Actual.Count -eq $Expected.Count) $Id
    for ($i = 0; $i -lt $Expected.Count; $i++) {
        Test-V2QType $Actual[$i] string $Id
        Assert-V2Q ($Actual[$i] -ceq $Expected[$i]) $Id
    }
}
function Test-V2QSet {
    param($Actual, $Expected, [string]$Id)
    Assert-V2Q ($Actual -is [array]) $Id 'Unavailable'
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($value in $Actual) {
        Test-V2QType $value string $Id
        Assert-V2Q ($seen.Add($value)) $Id
    }
    Assert-V2Q ($Actual.Count -eq $Expected.Count) $Id
    foreach ($value in $Expected) { Assert-V2Q ($value -cin $Actual) $Id }
}
function Test-V2QJsonElement {
    param([System.Text.Json.JsonElement]$Element, [string]$Id)
    if ($Element.ValueKind -eq [System.Text.Json.JsonValueKind]::Object) {
        $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
        foreach ($property in $Element.EnumerateObject()) {
            Assert-V2Q ($seen.Add($property.Name)) $Id 'Unavailable'
            Test-V2QJsonElement $property.Value $Id
        }
    } elseif ($Element.ValueKind -eq [System.Text.Json.JsonValueKind]::Array) {
        foreach ($item in $Element.EnumerateArray()) { Test-V2QJsonElement $item $Id }
    }
}
function ConvertFrom-V2QBytes {
    param([byte[]]$Bytes, [string]$Id)
    try {
        $string = [Text.UTF8Encoding]::new($false, $true).GetString($Bytes)
        $doc = [System.Text.Json.JsonDocument]::Parse($string)
        try {
            Assert-V2Q ($doc.RootElement.ValueKind -eq [System.Text.Json.JsonValueKind]::Object) $Id 'Unavailable'
            Test-V2QJsonElement $doc.RootElement $Id
        } finally { $doc.Dispose() }
        $value = ConvertFrom-Json -InputObject $string -AsHashtable -NoEnumerate -DateKind String -Depth 40
        Assert-V2Q ($value -is [Collections.IDictionary]) $Id 'Unavailable'
        return $value
    } catch {
        if ($_.Exception.Message -match '^([A-Za-z]+\.[A-Za-z]+)\|') { throw }
        Stop-V2Q $Id 'Unavailable'
    }
}
function Get-V2QHash([byte[]]$Bytes) {
    return [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($Bytes))
}
function Test-V2QSnapshot {
    param($Value, [string[]]$Keys)
    Test-V2QKeys $Value $Keys 'Snapshot.Shape'
    foreach ($key in @('exceptionType','fullyQualifiedErrorId','category','message')) { Test-V2QType $Value[$key] string 'Snapshot.Shape' }
    Test-V2QType $Value.hResult int 'Snapshot.Shape'
    foreach ($key in @('exceptionStack','scriptStack','position','innerType')) {
        if ($null -ne $Value[$key]) { Test-V2QType $Value[$key] string 'Snapshot.Shape' }
    }
    if ($null -ne $Value.innerHResult) { Test-V2QType $Value.innerHResult int 'Snapshot.Shape' }
    Assert-V2Q (($null -eq $Value.innerType) -eq ($null -eq $Value.innerHResult)) 'Snapshot.Shape' 'Unavailable'
}
function Test-V2QPhase {
    param($Report, [string]$Phase, $Binding, [int]$ChildId, [double]$CaseMs)
    $shape = "$Phase.Shape"; $completion = "$Phase.Completion"
    Test-V2QFields $Report $shape @('schema','case','observation','expectation','version','edition','reached','oldC06','r2','adoption') @() @('pid','fixtureCalls','checksCalls','testCallsConfirmed') @('elapsedMsBeforeSerialization') @('argv','cases','remaining') @() @('module','active','failure')
    $elapsed = [double]$Report.elapsedMsBeforeSerialization
    Assert-V2Q ([double]::IsFinite($elapsed) -and $elapsed -ge 0 -and $elapsed -lt 5000 -and
        $elapsed -le $CaseMs) 'Envelope.Time'
    Test-V2QVector $Report.argv $Binding.probeArgv 'Envelope.Binding'
    Assert-V2Q ($Report.schema -ceq 'PSSA.CmdletReferenceProbe.1' -and $Report.version -ceq '7.6.11' -and $Report.edition -ceq 'Core' -and $Report.pid -eq $ChildId) 'Envelope.Binding'
    if ($Phase -ceq 'Direct') {
        Test-V2QKeys $Report.module @('path','version','engineDll','fileVersion','assemblyVersion') $shape
        foreach ($key in @('path','version','engineDll','fileVersion','assemblyVersion')) {
            Test-V2QType $Report.module[$key] string $shape
            Assert-V2Q ($Report.module[$key] -ceq $Binding.module[$key]) 'Envelope.Binding'
        }
    } else { Assert-V2Q ($null -eq $Report.module) 'Envelope.Binding' }
    Test-V2QType $Report.cases array $shape
    Assert-V2Q ($Report.cases.Count -eq 1 -and $Report.remaining.Count -eq 0) $completion
    Test-V2QFields $Report.cases[0] $shape @('name','status','reached') @() @() @() @() @('observation','checks') @('failure','prefixFailure')
    $row = $Report.cases[0]
    Assert-V2Q ($Report.case -ceq $Phase -and $row.name -ceq $Phase -and
        $Report.observation -ceq 'Complete' -and $Report.expectation -ceq 'Matched' -and
        $Report.reached -ceq 'Complete' -and $null -eq $Report.active -and $null -eq $Report.failure -and
        $row.status -ceq 'Complete' -and $row.reached -ceq 'Complete' -and
        $null -eq $row.failure -and $null -eq $row.prefixFailure) $completion
    $calls = if ($Phase -ceq 'Direct') { 1 } else { 2 }
    Assert-V2Q ($Report.fixtureCalls -eq $calls -and $Report.checksCalls -eq $calls -and $Report.testCallsConfirmed -eq $calls) $completion
    Assert-V2Q ($Report.oldC06 -ceq 'FAIL; exit2; unchanged; not executed' -and
        $Report.r2 -ceq 'NewFixtureObservationOnly' -and $Report.adoption -ceq 'Deferred') "$Phase.Scope"

    $o = $row.observation; $c = $row.checks
    Test-V2QFields $o $shape @('gateStatus','captureStatus') @('outerReturned','innerReturned','finalized','sentPrimarySame','inputPrimarySame','sentOccurrencesSame') @('fixtureCalls','checksCalls','testCallsConfirmed','outerCalls','innerCalls','writeCalls','rawCount','referenceCount','linkCount','memorySaveCalls','memoryFileCount','resultCount','fixedMatches') @() @('origins','fixedMismatches') @('counts','flags','fixedActual')
    Test-V2QFields $c $shape @('phase','controlStatus','gateStatus','captureStatus','testStatus','testPostExpectationChecks','saveTimeLiveReference','r2ForThisFixture','scope','oldC06','formalAdoption') @('negativeControlDetected','inputReferenceMatched','sentReceivedRetainedReturnedReferenceMatched','exceptionReferenceMatched','capturedContentPreserved','savedContentMatched') @('testCalls','fixedMatches') @() @('independentChecks','fixedMismatches','sendChangedKeys') @('beforeSnapshot','afterSnapshot') @('testFailure')
    Assert-V2Q ($c.phase -ceq $Phase) $completion
    Assert-V2Q ($o.fixtureCalls -eq $calls -and $o.checksCalls -eq $calls -and $o.testCallsConfirmed -eq $calls -and
        $o.outerCalls -eq 1 -and $o.innerCalls -eq 1 -and $o.writeCalls -eq 1 -and
        $o.outerReturned -and $o.innerReturned -and $o.rawCount -eq 2 -and $o.referenceCount -eq 2 -and
        $o.linkCount -eq 1 -and $o.finalized -and $o.resultCount -eq 1 -and
        $o.captureStatus -ceq 'Complete' -and $o.gateStatus -ceq 'FAIL' -and
        $c.controlStatus -ceq 'Matched' -and $c.captureStatus -ceq 'Complete' -and $c.gateStatus -ceq 'FAIL') $completion
    Test-V2QKeys $o.counts $Binding.countKeys $shape
    foreach ($key in $Binding.countKeys) {
        Test-V2QType $o.counts[$key] int $shape
        $wanted = if ($key -ceq 'engineOccurrences') { 2 } elseif ($key -ceq 'engineGroups') { 1 } else { 0 }
        Assert-V2Q ($o.counts[$key] -eq $wanted) $completion
    }
    Test-V2QKeys $o.flags $Binding.flagKeys $shape
    foreach ($key in $Binding.flagKeys) {
        Test-V2QType $o.flags[$key] bool $shape
        Assert-V2Q $o.flags[$key] $completion
    }
    Test-V2QVector $o.origins @('Pipeline','ErrorVariable') $completion
    Test-V2QKeys $o.fixedActual @($Binding.expected.Keys) $shape
    $actual = $o.fixedActual
    $expected = $Binding.expected
    $keys = @($expected.Keys)
    Assert-V2Q ($keys.Count -eq 11 -and $c.independentChecks.Count -eq 11) "$Phase.Expectations"
    foreach ($key in $keys) {
        Test-V2QFixedType $actual[$key] $expected[$key] $shape
    }
    $miss = [Collections.Generic.List[string]]::new()
    for ($i = 0; $i -lt 11; $i++) {
        $key = $keys[$i]
        Test-V2QType $c.independentChecks[$i] dict $shape
        Test-V2QFields $c.independentChecks[$i] $shape @('key') @('matched') @() @() @() @() @('expected','actual')
        $line = $c.independentChecks[$i]
        Test-V2QFixedType $line.expected $expected[$key] $shape
        Test-V2QFixedType $line.actual $expected[$key] $shape
        $want = if ($Phase -ceq 'Copy' -and $key -ceq 'primaryIdentity') { $false } else { $expected[$key] }
        Assert-V2Q ($line.key -ceq $key -and (Test-V2QEqual $actual[$key] $want) -and
            (Test-V2QEqual $line.expected $expected[$key]) -and (Test-V2QEqual $line.actual $actual[$key])) "$Phase.Expectations"
        $match = Test-V2QEqual $actual[$key] $expected[$key]
        Assert-V2Q ($line.matched -eq $match) "$Phase.Expectations"
        if (-not $match) { $miss.Add($key) }
    }
    $matches = 11 - $miss.Count
    Test-V2QVector $o.fixedMismatches $miss.ToArray() "$Phase.Expectations"
    Test-V2QVector $c.fixedMismatches $miss.ToArray() "$Phase.Expectations"
    Assert-V2Q ($o.fixedMatches -eq $matches -and $c.fixedMatches -eq $matches -and
        $matches -eq $(if ($Phase -ceq 'Direct') { 11 } else { 10 })) "$Phase.Expectations"
    Assert-V2Q ($o.sentPrimarySame -and $o.sentOccurrencesSame -and
        $c.sentReceivedRetainedReturnedReferenceMatched -and $c.exceptionReferenceMatched) "$Phase.References"
    $isDirect = $Phase -ceq 'Direct'
    Assert-V2Q ($o.inputPrimarySame -eq $isDirect -and $c.inputReferenceMatched -eq $isDirect) "$Phase.References"
    Assert-V2Q ($c.testCalls -eq 1 -and $c.negativeControlDetected -eq (-not $isDirect) -and
        $c.testStatus -ceq $(if ($isDirect) { 'PASS' } else { 'FAIL' }) -and
        $c.testPostExpectationChecks -ceq $(if ($isDirect) { 'ReachedAndPassed' } else { 'NotReached' }) -and
        $c.r2ForThisFixture -ceq $(if ($isDirect) { 'Matched' } else { 'NotConformant' })) "$Phase.Test"
    if ($isDirect) { Assert-V2Q ($null -eq $c.testFailure) "$Phase.Test" }
    else {
        Test-V2QFields $c.testFailure $shape @('message','fqid','exceptionType','category') @() @('throwLine','testLine')
        $message = 'BehaviorMismatch: C06: expected primaryIdentity'
        Assert-V2Q ($c.testFailure.message -ceq $message -and
            $c.testFailure.fqid -cin @($message, ($message + ',Assert-CapCondition')) -and
            $c.testFailure.exceptionType -ceq 'System.Management.Automation.RuntimeException' -and
            $c.testFailure.category -ceq 'OperationStopped' -and
            $c.testFailure.throwLine -eq 440 -and $c.testFailure.testLine -eq 674) "$Phase.Test"
    }
    Assert-V2Q ($o.memorySaveCalls -eq 2 -and $o.memoryFileCount -eq 2 -and
        $c.capturedContentPreserved -and $c.savedContentMatched -and
        $c.saveTimeLiveReference -ceq 'Unobserved') "$Phase.Save"
    Assert-V2Q ($c.scope -ceq 'New synthetic fixture only' -and
        $c.oldC06 -ceq 'FAIL/exit2 unchanged' -and $c.formalAdoption -ceq 'OnHold') "$Phase.Scope"
    Test-V2QSnapshot $c.beforeSnapshot $Binding.snapshotKeys
    Test-V2QSnapshot $c.afterSnapshot $Binding.snapshotKeys
    $changes = [Collections.Generic.List[string]]::new()
    foreach ($key in $Binding.snapshotKeys) {
        if (-not (Test-V2QEqual $c.beforeSnapshot[$key] $c.afterSnapshot[$key])) { $changes.Add($key) }
    }
    Test-V2QSet $c.sendChangedKeys $changes.ToArray() 'Snapshot.Changes'
    return @{ before = $c.beforeSnapshot; after = $c.afterSnapshot }
}
function Test-V2Qualification {
    param([AllowNull()][Collections.IDictionary]$Evidence, [AllowNull()][Collections.IDictionary]$Binding)
    $result = @{ schema = 'PSSA.C06Qualification.2'; qualified = $false; status = 'Unavailable'
        violations = [string[]]@(); direct = 'Unavailable'; copy = 'Unavailable';
        scope = 'V2 C06 synthetic only'; oldC06 = 'FAIL/exit2 unchanged'; formalAdoption = 'OnHold' }
    $activePhase = $null
    try {
        Test-V2QFields $Binding 'Binding.Shape' @('freezeSha256','exe','cwd') @() @() @() @('probeArgv','snapshotKeys','flagKeys','countKeys') @('module','expected')
        Assert-V2Q ($Binding.freezeSha256 -cmatch '^[0-9A-F]{64}$' -and
            [IO.Path]::IsPathFullyQualified($Binding.exe) -and [IO.Path]::IsPathFullyQualified($Binding.cwd) -and
            $Binding.probeArgv.Count -eq 5) 'Binding.Shape' 'Unavailable'
        foreach ($entry in $Binding.probeArgv) { Test-V2QType $entry string 'Binding.Shape' }
        Assert-V2Q ($Binding.exe -ceq '@@PWSH_WIN@@\pwsh.exe' -and
            $Binding.cwd -ceq '@@ROOT_WIN@@' -and
            (@($Binding.probeArgv[0..3]) -join ',') -ceq '-NoLogo,-NoProfile,-NonInteractive,-File' -and
            $Binding.probeArgv[4] -ceq '@@ROOT_WIN@@\tasks\PSSA-QUALIFICATION-V2-001\Probe.ps1') 'Binding.Fixed'
        Test-V2QKeys $Binding.module @('path','version','engineDll','fileVersion','assemblyVersion') 'Binding.Shape'
        foreach ($key in @('path','version','engineDll','fileVersion','assemblyVersion')) { Test-V2QType $Binding.module[$key] string 'Binding.Shape' }
        $fixed = [ordered]@{ gateStatus='FAIL'; ordinary=0; engineOccurrences=2; engineGroups=1; unknown=0; signal=0; auxiliary=0; rawCount=2; origins=@('Pipeline','ErrorVariable'); sameErrorReference=$true; primaryIdentity=$true }
        Test-V2QKeys $Binding.expected @($fixed.Keys) 'Binding.Shape'
        Assert-V2Q ((@($Binding.expected.Keys) -join ',') -ceq (@($fixed.Keys) -join ',')) 'Binding.Fixed'
        foreach ($key in $fixed.Keys) { Assert-V2Q (Test-V2QEqual $Binding.expected[$key] $fixed[$key]) 'Binding.Fixed' }
        Test-V2QVector $Binding.snapshotKeys @('exceptionType','hResult','fullyQualifiedErrorId','category','message','exceptionStack','scriptStack','position','innerType','innerHResult') 'Binding.Fixed'
        Test-V2QVector $Binding.flagKeys @('moduleReady','invokeStarted','invokeReturned','captureComplete','postBindingsMatched','savedWithinDeadline') 'Binding.Fixed'
        Test-V2QVector $Binding.countKeys @('ordinary','engineOccurrences','engineGroups','unknown','signal','auxiliary') 'Binding.Fixed'
        Assert-V2Q ($Binding.module.version -ceq '1.25.0' -and $Binding.module.fileVersion -ceq '1.25.0' -and
            $Binding.module.path -ceq '@@MODULE_WIN@@\PSScriptAnalyzer.psm1' -and
            $Binding.module.engineDll -ceq '@@MODULE_WIN@@\PSv7\Microsoft.Windows.PowerShell.ScriptAnalyzer.dll') 'Binding.Fixed'
        Test-V2QFields $Evidence 'Envelope.Shape' @() @() @('supervisorExitCode') @() @() @() @('runBytes','stdoutBytes','stderrBytes','receiptBytes')
        foreach ($key in @('runBytes','stdoutBytes','stderrBytes','receiptBytes')) {
            Assert-V2Q ($Evidence[$key] -is [byte[]]) 'Envelope.Shape' 'Unavailable'
        }
        Assert-V2Q ($Evidence.runBytes.Length -lt 16384 -and $Evidence.stdoutBytes.Length -lt 65536 -and
            $Evidence.stderrBytes.Length -eq 0) 'Envelope.Size'
        $run = ConvertFrom-V2QBytes $Evidence.runBytes 'Envelope.Shape'
        $receipt = ConvertFrom-V2QBytes $Evidence.receiptBytes 'Receipt.Shape'
        Test-V2QFields $run 'Envelope.Shape' @('freeze','exe','cwd','arguments','startUtc','endUtc','stdoutSha256','stderrSha256') @('exitConfirmed','terminationRequested','eof','postBindings') @('sent','completed','remaining','pid','exitCode','stdoutBytes','stderrBytes') @('beforeSaveMs') @('argv') @('caseMs') @('stopReason')
        Test-V2QFields $receipt 'Receipt.Shape' @('runSha256') @('accepted') @() @('afterSaveMs') @() @() @('stopReason')
        Assert-V2Q ($run.freeze -ceq $Binding.freezeSha256 -and $run.exe -ceq $Binding.exe -and
            $run.cwd -ceq $Binding.cwd -and $run.arguments -ceq '' -and $run.pid -gt 0) 'Envelope.Binding'
        Test-V2QVector $run.argv $Binding.probeArgv 'Envelope.Binding'
        Assert-V2Q ($run.stdoutBytes -eq $Evidence.stdoutBytes.Length -and
            $run.stderrBytes -eq $Evidence.stderrBytes.Length -and
            $run.stdoutSha256 -ceq (Get-V2QHash $Evidence.stdoutBytes) -and
            $run.stderrSha256 -ceq (Get-V2QHash $Evidence.stderrBytes)) 'Envelope.Hash'
        Assert-V2Q ($receipt.runSha256 -ceq (Get-V2QHash $Evidence.runBytes)) 'Receipt.Hash'
        Assert-V2Q ($Evidence.supervisorExitCode -eq 0 -and $run.exitConfirmed -and $run.exitCode -eq 0 -and
            $run.eof -and $run.postBindings -and -not $run.terminationRequested -and
            $run.sent -eq 2 -and $run.completed -eq 2 -and $run.remaining -eq 0 -and $null -eq $run.stopReason) 'Envelope.Completion'
        Assert-V2Q ($receipt.accepted -and $null -eq $receipt.stopReason) 'Receipt.Completion'
        Test-V2QKeys $run.caseMs @('Direct','Copy') 'Envelope.Shape'
        foreach ($key in @('Direct','Copy')) {
            Test-V2QType $run.caseMs[$key] number 'Envelope.Shape'
            $number = [double]$run.caseMs[$key]
            Assert-V2Q ([double]::IsFinite($number) -and $number -ge 0 -and $number -lt 5000) 'Envelope.Time'
        }
        foreach ($value in @($run.beforeSaveMs,$receipt.afterSaveMs)) {
            $number = [double]$value
            Assert-V2Q ([double]::IsFinite($number) -and $number -ge 0 -and $number -lt 15000) 'Envelope.Time'
        }
        Assert-V2Q ($run.beforeSaveMs -le $receipt.afterSaveMs) 'Envelope.Time'
        $start = [DateTimeOffset]::MinValue; $end = [DateTimeOffset]::MinValue
        Assert-V2Q ($run.startUtc -cmatch '^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{7}Z$' -and
            $run.endUtc -cmatch '^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{7}Z$' -and
            [DateTimeOffset]::TryParse($run.startUtc,[Globalization.CultureInfo]::InvariantCulture,
                [Globalization.DateTimeStyles]::RoundtripKind,[ref]$start) -and
            [DateTimeOffset]::TryParse($run.endUtc,[Globalization.CultureInfo]::InvariantCulture,
                [Globalization.DateTimeStyles]::RoundtripKind,[ref]$end) -and
            $start.Offset -eq [TimeSpan]::Zero -and $end.Offset -eq [TimeSpan]::Zero -and
            $start -le $end -and ($end - $start).TotalMilliseconds -lt 15000 -and
            $end -lt [DateTimeOffset]::Parse('2026-12-12T17:41:56Z')) 'Envelope.Time'
        try { $stdout = [Text.UTF8Encoding]::new($false,$true).GetString($Evidence.stdoutBytes) }
        catch { Stop-V2Q 'Envelope.Shape' 'Unavailable' }
        Assert-V2Q ($stdout.EndsWith("`n") -and ($stdout -notmatch "`r(?!`n)")) 'Envelope.Lines'
        $lines = @($stdout -split "`n")
        Assert-V2Q ($lines.Count -eq 5 -and $lines[4] -ceq '') 'Envelope.Lines'
        for ($i=0; $i -lt 4; $i++) { if ($lines[$i].EndsWith("`r")) { $lines[$i] = $lines[$i].Substring(0,$lines[$i].Length-1) } }
        Assert-V2Q ($lines[0] -ceq 'READY Direct' -and $lines[2] -ceq 'READY Copy') 'Envelope.Lines'
        foreach ($i in @(1,3)) { Assert-V2Q ([Text.Encoding]::UTF8.GetByteCount($lines[$i]) -lt 30720) 'Envelope.Size' }
        $direct = ConvertFrom-V2QBytes ([Text.Encoding]::UTF8.GetBytes($lines[1])) 'Envelope.Shape'
        $copy = ConvertFrom-V2QBytes ([Text.Encoding]::UTF8.GetBytes($lines[3])) 'Envelope.Shape'
        $activePhase = 'Direct'
        $d = Test-V2QPhase $direct 'Direct' $Binding $run.pid ([double]$run.caseMs.Direct)
        $result.direct = 'Matched'
        $activePhase = 'Copy'
        $c = Test-V2QPhase $copy 'Copy' $Binding $run.pid ([double]$run.caseMs.Copy)
        $result.copy = 'Matched'
        $activePhase = $null
        foreach ($key in $Binding.snapshotKeys) {
            Assert-V2Q (Test-V2QEqual $d.before[$key] $c.before[$key]) 'Snapshot.Content'
            Assert-V2Q (Test-V2QEqual $d.after[$key] $c.after[$key]) 'Snapshot.Content'
        }
        $result.qualified = $true; $result.status = 'Qualified'
    } catch {
        if ($_.Exception.Message -match '^([A-Za-z]+\.[A-Za-z]+)\|(Rejected|Unavailable)$') {
            $result.violations = [string[]]@($Matches[1]); $result.status = $Matches[2]
        } else { throw }
        $result.qualified = $false
        if ($activePhase -ceq 'Direct') { $result.direct = $result.status }
        if ($activePhase -ceq 'Copy') { $result.copy = $result.status }
    }
    return $result
}
