#Requires -Version 7.6.11
#Requires -PSEdition Core
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'Gate.ps1')
. (Join-Path $PSScriptRoot 'Wire.ps1')
$clock = [Diagnostics.Stopwatch]::StartNew()
$x = '試験' + ('x' * 30713)
$good = ConvertTo-SuiteFrame $x
$parts = $good.Split(' ')
$other = if ($parts[2].StartsWith('A')) { 'B' } else { 'A' }
$rules = [ordered]@{
    Newline = @({ ConvertFrom-SuiteFrame (ConvertTo-SuiteFrame "x`ny") }, 'FrameNewline')
    Restore = @({ if ((ConvertFrom-SuiteFrame $good) -cne $x) { throw 'Restore' } }, '')
    EncodingLimit = @({ ConvertTo-SuiteFrame ($x + 'x') }, 'UncompressedLimit')
    DecodingLimit = @({ ConvertFrom-SuiteFrame ($good.Replace('G1 30719 ', 'G1 30720 ')) }, 'UncompressedLimit')
    TooShort = @({ ConvertFrom-SuiteFrame ($good.Replace('G1 30719 ', 'G1 30718 ')) }, 'FrameOverflow')
    WrongDigest = @({ ConvertFrom-SuiteFrame ($good.Replace($parts[2], ($other+$parts[2].Substring(1)))) }, 'FrameDigest')
    InvalidLine = @({ ConvertFrom-SuiteFrame ($good + ' ') }, 'FrameShape')
    Padding = @({ ConvertFrom-SuiteFrame ($good.Replace('G1 30719 ', 'G1 030719 ')) }, 'FrameShape')
    Trailing = @({
        $extra = [Convert]::ToBase64String([byte[]]([Convert]::FromBase64String($parts[3]) + @(0)))
        ConvertFrom-SuiteFrame ($good.Replace($parts[3],$extra))
    }, 'NonCanonicalFrame')
}
foreach ($test in $rules.GetEnumerator()) {
    $actual = ''
    try { $null = & $test.Value[0] }
    catch { if (Test-CmdletDenial $_) { exit 4 }; $actual = $_.Exception.Message }
    if ($actual -cne $test.Value[1] -or $clock.ElapsedMilliseconds -ge 5000) { throw "Wire $($test.Key) $actual" }
    "PASS $($test.Key)"
}
