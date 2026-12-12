# Independent checks for the new C01-C06 slots. Definitions only; no I/O.
function Assert-SuiteValue {
    param([bool]$Ok, [string]$Id, [string]$Item)
    if (-not $Ok) { throw [InvalidOperationException]::new("$Id suite check: $Item") }
}

function Test-SuiteKeys {
    param([object]$Value, [string[]]$Names)
    if ($Value -isnot [Collections.IDictionary] -or $Value.Count -ne $Names.Count) { return $false }
    foreach ($name in $Names) {
        if (@($Value.Keys | Where-Object { $_ -is [string] -and $_ -ceq $name }).Count -ne 1) { return $false }
    }
    return $true
}

function Test-SuiteSame {
    param([AllowNull()][object]$Actual, [AllowNull()][object]$Expected)
    if ($null -eq $Actual -or $null -eq $Expected) { return $null -eq $Actual -and $null -eq $Expected }
    if ($Expected -is [Collections.IDictionary]) {
        if ($Actual -isnot [Collections.IDictionary] -or $Actual.Count -ne $Expected.Count) { return $false }
        foreach ($key in $Expected.Keys) {
            if (@($Actual.Keys | Where-Object { $_ -is [string] -and $_ -ceq $key }).Count -ne 1 -or
                -not (Test-SuiteSame $Actual[$key] $Expected[$key])) { return $false }
        }
        return $true
    }
    if ($Expected -is [array]) {
        if ($Actual -isnot [array] -or $Actual.Count -ne $Expected.Count) { return $false }
        for ($i = 0; $i -lt $Expected.Count; $i++) {
            if (-not (Test-SuiteSame $Actual[$i] $Expected[$i])) { return $false }
        }
        return $true
    }
    if ($Expected -is [long] -and $Actual -is [int]) { return [long]$Actual -eq $Expected }
    if ($Actual -is [long] -and $Expected -is [int]) { return $Actual -eq [long]$Expected }
    if ($Actual.GetType() -ne $Expected.GetType()) { return $false }
    if ($Expected -is [string]) { return $Actual -ceq $Expected }
    return [object]::Equals($Actual, $Expected)
}

function Test-SuiteDiagnostic {
    param([hashtable]$Fixture, [hashtable]$Result)
    if ($Result.rawRecords.Count -ne 1 -or $Fixture.state.recordRefs.Count -ne 1) { return $false }
    $raw = $Result.rawRecords[0]
    $fields = $raw.fields
    if (-not (Test-SuiteKeys $raw @('seq','origin','type','kind','fields')) -or
        -not (Test-SuiteKeys $fields @('RuleName','Severity','Message','ScriptPath',
            'StartLine','StartColumn','EndLine','EndColumn'))) { return $false }
    $diagnosticType = 'Microsoft.Windows.PowerShell.ScriptAnalyzer.Generic.DiagnosticRecord' -as [type]
    return ($null -ne $diagnosticType -and $diagnosticType.IsInstanceOfType($Fixture.diagnostic) -and
        $raw.seq -is [int] -and $raw.seq -eq 1 -and $raw.origin -ceq 'Pipeline' -and
        $raw.kind -ceq 'Diagnostic' -and $raw.type -ceq $Fixture.diagnostic.GetType().FullName -and
        [object]::ReferenceEquals($Fixture.state.recordRefs[0], $Fixture.diagnostic) -and
        $fields.RuleName -is [string] -and $fields.RuleName -ceq 'CAP.Memory.Rule' -and
        $fields.Severity -is [string] -and $fields.Severity -ceq $Fixture.diagnostic.Severity.ToString() -and
        $fields.Message -is [string] -and $fields.Message -ceq 'memory diagnostic' -and
        $fields.ScriptPath -is [string] -and $fields.ScriptPath -ceq 'memory-fixture.ps1' -and
        $fields.StartLine -is [int] -and $fields.StartLine -eq 1 -and
        $fields.StartColumn -is [int] -and $fields.StartColumn -eq 1 -and
        $fields.EndLine -is [int] -and $fields.EndLine -eq 1 -and
        $fields.EndColumn -is [int] -and $fields.EndColumn -eq 2)
}

function Assert-SuiteInitialSaves {
    param([hashtable]$Fixture, [hashtable]$Result, [string]$Id)
    $state = $Fixture.state
    $memory = $Fixture.memory
    Assert-SuiteValue ($memory.calls.Count -eq 2 -and $memory.files.Count -eq 2 -and
        $state.artifacts.Count -eq 2 -and $Result.artifacts.Count -eq 2 -and
        $null -eq $memory.partial -and $Result.flags.savedWithinDeadline -is [bool] -and
        $Result.flags.savedWithinDeadline) $Id 'two completed saves'
    $docs = @{}
    $artifacts = @{}
    for ($i = 0; $i -lt 2; $i++) {
        $kind = @('Raw','Result')[$i]
        $path = [IO.Path]::Combine($state.outputRoot, $kind.ToLowerInvariant() + '.json')
        $call = $memory.calls[$i]
        $artifact = $Result.artifacts[$i]
        Assert-SuiteValue ((Test-SuiteKeys $call @('path','bytes','tick')) -and
            (Test-SuiteKeys $artifact @('kind','path','sha256','length','status')) -and
            $call.path -ceq $path -and $call.bytes -is [byte[]] -and
            $memory.files.ContainsKey($path) -and $memory.files[$path] -is [byte[]] -and
            $artifact.kind -ceq $kind -and $artifact.path -ceq $path -and
            $artifact.status -ceq 'Saved' -and $artifact.length -is [long] -and
            $artifact.sha256 -is [string] -and
            [object]::ReferenceEquals($state.artifacts[$i], $artifact)) $Id "$kind save shape/order"
        $bytes = $memory.files[$path]
        $hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
        Assert-SuiteValue ([Convert]::ToBase64String($bytes) -ceq [Convert]::ToBase64String($call.bytes) -and
            $artifact.length -eq $bytes.LongLength -and $artifact.sha256 -ceq $hash) $Id "$kind bytes/hash"
        $docs[$kind] = ConvertFrom-Json -InputObject ([Text.UTF8Encoding]::new($false,$true).GetString($bytes)) -AsHashtable
        $artifacts[$kind] = $artifact
    }
    $raw = $docs.Raw
    $saved = $docs.Result
    Assert-SuiteValue ((Test-SuiteKeys $raw @('schemaVersion','targetPath','records','links','overflow','truncation','missing')) -and
        $raw.schemaVersion -is [long] -and $raw.schemaVersion -eq 1 -and
        $raw.targetPath -ceq $state.targetPath -and
        (Test-SuiteSame $raw.records $Result.rawRecords) -and
        (Test-SuiteSame $raw.links $Result.links) -and
        (Test-SuiteSame $raw.overflow $Result.overflow) -and
        (Test-SuiteSame $raw.truncation $Result.truncation) -and
        (Test-SuiteSame $raw.missing $Result.missing)) $Id 'raw saved content'
    Assert-SuiteValue ((Test-SuiteKeys $saved @('schemaVersion','targetPath','gateCandidate','flags','counts',
        'rawFile','links','primaryError','secondaryErrors','missing')) -and
        $saved.schemaVersion -is [long] -and $saved.schemaVersion -eq 1 -and
        $saved.targetPath -ceq $state.targetPath -and $saved.gateCandidate -is [bool] -and
        $saved.gateCandidate -eq ($Id -ceq 'C01') -and
        (Test-SuiteKeys $saved.rawFile @('path','sha256','length')) -and
        $saved.rawFile.path -ceq $artifacts.Raw.path -and
        $saved.rawFile.sha256 -ceq $artifacts.Raw.sha256 -and
        $saved.rawFile.length -is [long] -and
        $saved.rawFile.length -eq $artifacts.Raw.length -and
        (Test-SuiteSame $saved.counts $Result.counts) -and
        (Test-SuiteSame $saved.links $Result.links) -and
        $null -eq $saved.primaryError -and $saved.secondaryErrors -is [array] -and
        $saved.secondaryErrors.Count -eq 0 -and
        (Test-SuiteSame $saved.missing $Result.missing)) $Id 'result saved content/receipt'
    $priorFlags = $Result.flags.Clone()
    $priorFlags.savedWithinDeadline = $false
    Assert-SuiteValue (Test-SuiteSame $saved.flags $priorFlags) $Id 'saved versus final flags'
}

function Test-SuiteInitial {
    param([Parameter(Mandatory)][hashtable]$Fixture,
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Results,
        [Parameter(Mandatory)][hashtable]$Expectations,
        [Parameter(Mandatory)][hashtable]$Original)
    $row = $Fixture.row
    $id = if ($row -is [hashtable] -and $row.id -is [string]) { $row.id } else { '<missing-case>' }
    Assert-SuiteValue ($id -cin @('C01','C02','C03','C04','C05') -and
        $row.expect -is [hashtable] -and $Results.Count -eq 1 -and
        $Results[0] -is [hashtable] -and $Fixture.state -is [hashtable] -and
        $Fixture.memory -is [hashtable]) $id 'initial fixture/result'
    $result = $Results[0]
    $expectedKeys = @('captureStatus','gateStatus','ordinary','engineOccurrences','engineGroups',
        'unknown','signal','auxiliary','rawCount') + $(if ($id -ceq 'C01') { @('allFlags','saveCalls') } else { @('diagnosticPreserved') })
    Assert-SuiteValue ((Test-SuiteKeys $row.expect $expectedKeys) -and
        $Original.id -ceq $id -and $Original.status -ceq 'PASS' -and
        $Original.checkedKeys -is [array] -and $Original.checkedKeys.Count -eq $expectedKeys.Count -and
        $Original.gateStatus -ceq $result.gateStatus -and
        $Original.captureStatus -ceq $result.captureStatus -and
        $Original.counts -is [hashtable] -and $Original.flags -is [hashtable]) $id 'original Test PASS/keys'
    foreach ($key in $expectedKeys) {
        Assert-SuiteValue (@($Original.checkedKeys | Where-Object { $_ -is [string] -and $_ -ceq $key }).Count -eq 1) $id "original checked $key"
    }
    foreach ($key in $Expectations.countKeys) {
        Assert-SuiteValue ($result.counts[$key] -is [int] -and $Original.counts[$key] -is [int] -and
            $result.counts[$key] -eq $Original.counts[$key]) $id "count $key"
    }
    foreach ($key in $Expectations.flagKeys) {
        Assert-SuiteValue ($result.flags[$key] -is [bool] -and $Original.flags[$key] -is [bool] -and
            $result.flags[$key] -eq $Original.flags[$key]) $id "flag $key"
    }
    Assert-SuiteValue ($result.primaryError -eq $null -and $result.secondaryErrors.Count -eq 0 -and
        $result.missing.Count -eq 0 -and $result.links.Count -eq 0 -and
        $result.overflow -eq $false -and $result.truncation -eq $false -and
        $Fixture.state.finalized -eq $true) $id 'normal state'
    $actual = @{}
    foreach ($key in $expectedKeys) {
        $value = switch -CaseSensitive ($key) {
            'captureStatus' { $result.captureStatus }
            'gateStatus' { $result.gateStatus }
            { $_ -cin $Expectations.countKeys } { $result.counts[$key] }
            'rawCount' { [int]$result.rawRecords.Count }
            'allFlags' { [bool](@($result.flags.Values | Where-Object { $_ -isnot [bool] -or -not $_ }).Count -eq 0) }
            'saveCalls' { [int]$Fixture.memory.calls.Count }
            'diagnosticPreserved' { [bool](Test-SuiteDiagnostic $Fixture $result) }
        }
        Assert-SuiteValue ($null -ne $value) $id "$key missing"
        if ($key -cin $Expectations.countKeys -or $key -cin @('rawCount','saveCalls')) {
            Assert-SuiteValue ($value -is [int] -and $row.expect[$key] -is [long]) $id "$key integer type"
        }
        Assert-SuiteValue (Test-SuiteSame $value $row.expect[$key]) $id "$key expected"
        $actual[$key] = $value
    }
    if ($id -ceq 'C01') {
        Assert-SuiteValue ($Fixture.state.recordRefs.Count -eq 0 -and $result.rawRecords.Count -eq 0) $id 'empty raw'
    } else {
        $severity = @{'C02'='Error';'C03'='Warning';'C04'='Information';'C05'='ParseError'}[$id]
        Assert-SuiteValue ($Fixture.diagnostic.Severity.ToString() -ceq $severity -and
            $result.rawRecords[0].fields.Severity -ceq $severity) $id 'severity'
    }
    Assert-SuiteInitialSaves $Fixture $result $id
    return @{ status = 'PASS'; actual = $actual }
}

function Assert-SuitePair {
    param([Parameter(Mandatory)][hashtable]$Report,
        [Parameter(Mandatory)][hashtable]$ExpectedRow,
        [Parameter(Mandatory)][double]$ElapsedMs,
        [Parameter(Mandatory)][string[]]$Vector,
        [Parameter(Mandatory)][hashtable]$Pins,
        [Parameter(Mandatory)][hashtable]$Truth)
    $id = 'C06'
    Assert-SuiteValue ((Test-SuiteKeys $Report @('schema','case','pid','argv','version','edition',
        'culture','uiCulture','module','observation','expectation','original','checks',
        'evidence','failure','fixtureCalls','testCalls','checksCalls','pair')) -and
        $Report.schema -ceq 'PSSA.Synthetic.2' -and $Report.case -ceq $id -and
        $Report.pid -is [long] -and $Report.pid -gt 0 -and
        $Report.version -ceq '7.6.11' -and $Report.edition -ceq 'Core' -and
        $Report.culture -ceq 'ja-JP' -and $Report.uiCulture -ceq 'ja-JP' -and
        $Report.observation -ceq 'Complete' -and $Report.expectation -ceq 'Matched' -and
        $null -eq $Report.failure -and $null -eq $Report.original -and
        $null -eq $Report.checks -and $null -eq $Report.evidence -and
        $Report.fixtureCalls -is [long] -and $Report.fixtureCalls -eq 2 -and
        $Report.testCalls -is [long] -and $Report.testCalls -eq 2 -and
        $Report.checksCalls -is [long] -and $Report.checksCalls -eq 2 -and
        $Report.pair -is [array] -and $Report.pair.Count -eq 2) $id 'outer envelope'
    Assert-SuiteValue ($Vector.Count -eq 5 -and $Report.argv -is [array] -and
        (Test-SuiteSame $Report.argv $Vector) -and
        [double]::IsFinite($ElapsedMs) -and $ElapsedMs -ge 0 -and $ElapsedMs -lt 5000) $id 'real argv/common elapsed'
    Assert-SuiteValue ((Test-SuiteKeys $Report.module @('path','version','engineDll','fileVersion','assemblyVersion')) -and
        $Report.module.version -ceq '1.25.0' -and
        $Report.module.fileVersion -ceq '1.25.0' -and
        $Report.module.assemblyVersion -ceq '1.25.0.0' -and
        $Pins.Contains($Report.module.path) -and $Pins.Contains($Report.module.engineDll) -and
        [IO.Path]::GetFileName($Report.module.path) -ceq 'PSScriptAnalyzer.psm1' -and
        [IO.Path]::GetFileName($Report.module.engineDll) -ceq 'Microsoft.Windows.PowerShell.ScriptAnalyzer.dll') $id 'shared pinned module'
    $fixed = [ordered]@{ gateStatus='FAIL'; ordinary=0; engineOccurrences=2; engineGroups=1
        unknown=0; signal=0; auxiliary=0; rawCount=2
        origins=@('Pipeline','ErrorVariable'); sameErrorReference=$true; primaryIdentity=$true }
    Assert-SuiteValue ($ExpectedRow.id -ceq 'C06' -and $ExpectedRow.fixture -ceq 'Nonterminating' -and
        (Test-SuiteKeys $ExpectedRow.expect @($fixed.Keys)) -and
        (@($ExpectedRow.expect.Keys) -join ',') -ceq (@($fixed.Keys) -join ',') -and
        $Truth.cases -is [array] -and
        @($Truth.cases | Where-Object { $_.id -ceq 'C06' }).Count -eq 1) $id 'fixed row/order'
    foreach ($key in $fixed.Keys) {
        Assert-SuiteValue (Test-SuiteSame $ExpectedRow.expect[$key] $fixed[$key]) $id "fixed $key"
    }
    Assert-SuiteValue ((Test-SuiteSame $Truth.errorFieldKeys @('exceptionType','hResult',
        'fullyQualifiedErrorId','category','message','exceptionStack','scriptStack',
        'position','innerType','innerHResult')) -and
        (Test-SuiteSame $Truth.flagKeys @('moduleReady','invokeStarted','invokeReturned',
            'captureComplete','postBindingsMatched','savedWithinDeadline')) -and
        (Test-SuiteSame $Truth.countKeys @('ordinary','engineOccurrences','engineGroups',
            'unknown','signal','auxiliary'))) $id 'fixed field keys'
    $binding = @{ probeArgv = $Vector; module = $Report.module; expected = $ExpectedRow.expect
        snapshotKeys = [string[]]$Truth.errorFieldKeys
        flagKeys = [string[]]$Truth.flagKeys; countKeys = [string[]]$Truth.countKeys }
    $direct = $Report.pair[0]
    $copy = $Report.pair[1]
    Assert-SuiteValue ($direct -is [Collections.IDictionary] -and $copy -is [Collections.IDictionary] -and
        $direct.case -ceq 'Direct' -and $copy.case -ceq 'Copy' -and
        $direct.pid -eq $Report.pid -and $copy.pid -eq $Report.pid -and
        (Test-SuiteSame $direct.argv $Report.argv) -and
        (Test-SuiteSame $copy.argv $Report.argv) -and
        (Test-SuiteSame $direct.module $Report.module) -and
        $null -eq $copy.module) $id 'Direct to Copy/pid/argv/module'
    $directMs = $direct.elapsedMsBeforeSerialization
    $copyMs = $copy.elapsedMsBeforeSerialization
    Assert-SuiteValue (($directMs -is [double] -or $directMs -is [long] -or $directMs -is [int]) -and
        ($copyMs -is [double] -or $copyMs -is [long] -or $copyMs -is [int]) -and
        [double]::IsFinite([double]$directMs) -and [double]::IsFinite([double]$copyMs) -and
        [double]$directMs -ge 0 -and [double]$directMs -le [double]$copyMs -and
        [double]$copyMs -le $ElapsedMs -and $ElapsedMs -lt 5000) $id 'phase times/common clock'
    $d = Test-V2QPhase $direct 'Direct' $binding ([int]$Report.pid) $ElapsedMs
    $c = Test-V2QPhase $copy 'Copy' $binding ([int]$Report.pid) $ElapsedMs
    Assert-SuiteValue ($d -is [hashtable] -and $c -is [hashtable] -and
        $d.before -is [Collections.IDictionary] -and $d.after -is [Collections.IDictionary] -and
        $c.before -is [Collections.IDictionary] -and $c.after -is [Collections.IDictionary]) $id 'phase Test-V2QPhase outputs'
    foreach ($key in $binding.snapshotKeys) {
        Assert-SuiteValue ((Test-V2QEqual $d.before[$key] $c.before[$key]) -and
            (Test-V2QEqual $d.after[$key] $c.after[$key])) $id "same before/after $key"
    }
}
