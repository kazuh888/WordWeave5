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
        $brokenRecord | Add-Member -MemberType ScriptMethod -Name ToString -Force -Value { return [string]$this.PSObject.Properties['Value'].GetterScript.InvokeReturnAsIs() }
        $context.brokenRecord = $brokenRecord
    }
    $save = {
        [CmdletBinding()]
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
            $PSCmdlet.ThrowTerminatingError($memory.saveError)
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
