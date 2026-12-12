# Internal validation for the single-use ps7 experiment. No I/O or process creation.
Set-StrictMode -Version 3.0

function Assert-CmdletVector {
    param([object]$Actual, [string[]]$Expected)
    if ($Actual -isnot [array] -or $Actual.Length -ne $Expected.Length) { throw 'ArgvLength' }
    for ($i = 0; $i -lt $Expected.Length; $i++) {
        if ($Actual[$i] -isnot [string] -or -not [string]::Equals($Actual[$i], $Expected[$i], 'Ordinal')) {
            throw 'ArgvElement'
        }
    }
}

function Assert-CmdletLaunch {
    param([Diagnostics.ProcessStartInfo]$Info, [string[]]$Expected)
    if ($Info.Arguments.Length -ne 0 -or $Info.UseShellExecute -or -not $Info.CreateNoWindow -or
        -not $Info.RedirectStandardInput -or -not $Info.RedirectStandardOutput -or -not $Info.RedirectStandardError) {
        throw 'LaunchContract'
    }
    Assert-CmdletVector -Actual @($Info.ArgumentList) -Expected $Expected
}

function Assert-CmdletTime {
    param([double]$TotalMs, [double]$CaseMs = 0)
    if ($TotalMs -ge 15000 -or $CaseMs -ge 5000) { throw 'Timeout' }
}

function Assert-CmdletResult {
    param([string]$Line, [string]$Mode, [int]$ChildId, [string[]]$Expected)
    if ([Text.Encoding]::UTF8.GetByteCount($Line) -ge 30720) { throw 'ResultLimit' }
    $obj = ConvertFrom-Json -InputObject $Line -AsHashtable -Depth 32
    if ($obj -isnot [Collections.IDictionary] -or $obj.case -isnot [string] -or
        $obj.case -cne $Mode -or $obj.pid -isnot [long] -or $obj.pid -ne $ChildId -or
        $obj.observation -isnot [string] -or $obj.observation -cne 'Complete' -or
        $obj.expectation -isnot [string] -or $obj.expectation -cne 'Matched') {
        throw 'InvalidResult'
    }
    Assert-CmdletVector -Actual $obj.argv -Expected $Expected
}

function Test-CmdletDenial {
    param([Management.Automation.ErrorRecord]$Failure)
    if ($Failure.CategoryInfo.Category -eq [Management.Automation.ErrorCategory]::PermissionDenied) { return $true }
    $e = $Failure.Exception
    while ($null -ne $e) {
        if ($e -is [UnauthorizedAccessException] -or $e -is [Security.SecurityException] -or
            $e.HResult -eq -2147024891 -or ($e -is [ComponentModel.Win32Exception] -and $e.NativeErrorCode -eq 5)) {
            return $true
        }
        $e = $e.InnerException
    }
    return $false
}
