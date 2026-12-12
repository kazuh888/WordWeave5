"""Derive the serial comparison child from the frozen single-pass analyzer."""

import hashlib
from pathlib import Path
import sys
from textwrap import indent


ROOT = Path(__file__).absolute().parent
BASE = ROOT.parent / "stage3-next" / "Invoke-Analysis.ps1"
BASE_SHA = "B51DDAA5BA7D7411D917034409968532A383A587436D6B631531FE3C79B71014"
OUTPUT = ROOT / "Invoke-Serial.ps1"


HELPERS = r'''
function Assert-SerialSelection([Collections.IDictionary]$Config, [string]$Name) {
    $cases = switch -CaseSensitive ($Name) {
        'serial-a' { 'a' }
        'serial-b' { 'b' }
        'serial-real' { 'CollectorCopy', 'AssertionsCopy' }
        'serial-full-a' { 'a' }
        'serial-full-b' { 'b' }
        default { throw [InvalidOperationException]::new('Unbound serial experiment') }
    }
    Assert-Analysis ($Config['runId'] -ceq ('PV2-' + $Name) -and $script:CaseId -cin $cases) 'Unbound serial input'
    $modes = @(if ($Name.StartsWith('serial-full-', [StringComparison]::Ordinal)) { 'Full' } else { 'Base', 'Help', 'Reserved' })
    Assert-Analysis ($script:Mode -ceq $modes[0] -and $Config['modes'].Count -eq $modes.Count) 'Unbound serial modes'
    for ($index = 0; $index -lt $modes.Count; $index++) {
        Assert-Analysis ($Config['modes'][$index] -is [string] -and $Config['modes'][$index] -ceq $modes[$index]) 'Unbound serial mode order'
    }
}

function Read-SerialPermit([IO.Stream]$InputStream, [string]$Expected) {
    $line = [Text.StringBuilder]::new()
    for ($index = 0; $index -lt 128; $index++) {
        $octet = $InputStream.ReadByte()
        if ($octet -eq 10) {
            Assert-Analysis ([string]::Equals($line.ToString(), $Expected, [StringComparison]::Ordinal)) 'Serial permit mismatch'
            return
        }
        Assert-Analysis ($octet -ge 33 -and $octet -le 126) 'Serial permit EOF or invalid ASCII byte'
        $null = $line.Append([char]$octet)
    }
    throw [InvalidOperationException]::new('Serial permit too long')
}

function Get-SerialContinuation(
    [IO.Stream]$InputStream, [Collections.IDictionary]$Receipt, [string]$NextMode, [int]$RecordLimit, [int]$RawLimit
) {
    Assert-AnalysisTime
    Assert-Analysis ($Receipt['pid'] -eq $PID -and $Receipt['resultSha256'] -is [string] -and
        $Receipt['resultSha256'] -cmatch '^[0-9A-F]{64}$' -and
        (($Receipt['mode'] -ceq 'Base' -and $NextMode -ceq 'Help') -or
         ($Receipt['mode'] -ceq 'Help' -and $NextMode -ceq 'Reserved'))) 'Unbound serial continuation'
    $length = $Receipt['rawLength']
    Assert-Analysis (($length -is [int] -or $length -is [long]) -and $length -gt 0 -and $length -le $RawLimit -and
        $Receipt['counts'] -is [Collections.IDictionary]) 'Invalid serial use of raw budget'
    $recordCount = [long]0
    foreach ($kind in 'ordinary', 'engineOccurrences', 'unknown', 'signal', 'auxiliary') {
        $count = $Receipt['counts'][$kind]
        Assert-Analysis (($count -is [int] -or $count -is [long]) -and $count -ge 0 -and $count -le $RecordLimit) 'Invalid serial occurrence count'
        $recordCount += $count
    }
    $recordsLeft = $RecordLimit - $recordCount
    $rawLeft = $RawLimit - $length
    Assert-Analysis ($recordsLeft -gt 0 -and $rawLeft -gt 0) 'Serial continuation budget exhausted'
    $expected = [string]::Format([Globalization.CultureInfo]::InvariantCulture,
        'NEXT|{0}|{1}|{2}|{3}|{4}|65536', $PID, $NextMode, $Receipt['resultSha256'], $recordsLeft, $rawLeft)
    Read-SerialPermit -InputStream $InputStream -Expected $expected
    Assert-AnalysisTime
    return @{ recordLimit = [int]$recordsLeft; rawLimit = [int]$rawLeft }
}
'''

PASS_HEADER = r'''function Invoke-SerialPass {
    param([string]$Mode, [int]$RecordLimit, [int]$RawLimit, [bool]$FirstPass, [long]$EntryTick)

    $script:intervals = [ordered]@{ entry = $EntryTick }
    $script:denialLoaded = $false
    $script:accessDenied = $false
    $script:denialInspectionFailure = $null
    $script:evProjectionCache = [Collections.Generic.Dictionary[object,object]]::new(
        [Collections.Generic.ReferenceEqualityComparer]::Instance)
'''

DRIVER = r'''
try {
    Assert-Analysis (($Mode -cin 'Base', 'Full') -and $RecordLimit -eq 256 -and $RawLimit -eq 2097152 -and
        $FailureLimit -eq 65536) 'Unbound serial launch budget or mode'
    $passMode = $Mode
    $remainingRecords = $RecordLimit
    $remainingRaw = $RawLimit
    $firstPass = $true
    $entry = $serialEntryTick
    $pipe = $null
    while ($true) {
        Assert-AnalysisTime
        $passArgs = @{
            Mode = $passMode; RecordLimit = $remainingRecords; RawLimit = $remainingRaw
            FirstPass = $firstPass; EntryTick = $entry
        }
        $returned = @(Invoke-SerialPass @passArgs)
        $script:denialLoaded = $false
        Assert-Analysis ($returned.Count -eq 1 -and $returned[0] -is [Collections.IDictionary] -and
            $returned[0]['mode'] -ceq $passMode) 'Unexpected pass output'
        if ($passMode -cin 'Full', 'Reserved') { exit 0 }

        $nextMode = if ($passMode -ceq 'Base') { 'Help' } else { 'Reserved' }
        if ($null -eq $pipe) { $pipe = [Console]::OpenStandardInput() }
        $permitArgs = @{
            InputStream = $pipe; Receipt = $returned[0]; NextMode = $nextMode
            RecordLimit = $remainingRecords; RawLimit = $remainingRaw
        }
        $remaining = Get-SerialContinuation @permitArgs
        $remainingRecords = $remaining.recordLimit
        $remainingRaw = $remaining.rawLimit
        $passMode = $nextMode
        $firstPass = $false
        $entry = [Diagnostics.Stopwatch]::GetTimestamp()
    }
}
catch {
    $script:denialLoaded = $false
    Stop-AnalysisOnDenial $_
    [Console]::Error.WriteLine('Serial comparison stopped: ' + $_.Exception.Message)
    exit 2
}
'''

BASE_STATE = r'''$script:intervals = [ordered]@{}
$script:intervals.entry = [Diagnostics.Stopwatch]::GetTimestamp()
$script:denialLoaded = $false
$script:accessDenied = $false
$script:denialInspectionFailure = $null
$script:evProjectionCache = [Collections.Generic.Dictionary[object,object]]::new(
    [Collections.Generic.ReferenceEqualityComparer]::Instance)'''

SHARED_STATE = r'''$serialEntryTick = [Diagnostics.Stopwatch]::GetTimestamp()
$script:serialUtility = $null
$script:serialAnalyzer = $null
$script:denialLoaded = $false
$script:accessDenied = $false'''


def digest(data):
    return hashlib.sha256(data).hexdigest().upper()


def replace_once(text, old, new):
    if text.count(old) != 1:
        raise ValueError(f"Ambiguous derivation anchor: {old!r}")
    return text.replace(old, new)


def derive(base):
    changes = [
        (BASE_STATE, SHARED_STATE),
        ("'-Mode', $Mode,", "'-Mode', $script:Mode,"),
        ("'-RecordLimit', $RecordLimit.ToString", "'-RecordLimit', $script:RecordLimit.ToString"),
        ("'-RawLimit', $RawLimit.ToString", "'-RawLimit', $script:RawLimit.ToString"),
        ("    $script:utilityTrusted = $true", r'''    if ($null -eq $script:serialUtility) {
        $script:serialUtility = $found[0]
    } else {
        Assert-Analysis ([object]::ReferenceEquals($found[0], $script:serialUtility)) 'Utility module was replaced'
    }
    $script:utilityTrusted = $true'''),
        (
            "    $null = Import-Module -Name $utilityPath -RequiredVersion 7.0.0.0 -ErrorAction Stop -WarningAction Stop",
            r'''    if ($FirstPass) {
        $null = Import-Module -Name $utilityPath -RequiredVersion 7.0.0.0 -Scope Global -ErrorAction Stop -WarningAction Stop
    }''',
        ),
        (
            "    Assert-Analysis ($experimentParent -cin @([IO.Path]::Combine($taskRoot, 'stage2'), [IO.Path]::Combine($taskRoot, 'stage3'))) 'Unbound execution root'",
            r'''    Assert-Analysis ($experimentParent -ceq [IO.Path]::Combine($taskRoot, 'stage3')) 'Unbound execution root'
    Assert-SerialSelection $config ([IO.Path]::GetFileName($root))''',
        ),
        (
            "    $denialPath = [IO.Path]::Combine($PSScriptRoot, 'Denial.ps1')\n"
            "    $addPath = [IO.Path]::Combine($PSScriptRoot, 'Add.ps1')\n"
            "    $sealPath = [IO.Path]::Combine($PSScriptRoot, 'Seal.ps1')\n"
            "    $seedPath = [IO.Path]::Combine($PSScriptRoot, 'seed.txt')",
            r'''    $dependencyRoot = [IO.Path]::Combine($taskRoot, 'stage3-next')
    $denialPath = [IO.Path]::Combine($dependencyRoot, 'Denial.ps1')
    $addPath = [IO.Path]::Combine($dependencyRoot, 'Add.ps1')
    $sealPath = [IO.Path]::Combine($dependencyRoot, 'Seal.ps1')
    $seedPath = [IO.Path]::Combine($dependencyRoot, 'seed.txt')''',
        ),
        (
            "    Assert-Analysis (@(Get-Module -Name PSScriptAnalyzer).Count -eq 0) 'Analyzer already loaded'\n"
            "    $null = Import-Module -Name $moduleManifest -RequiredVersion 1.25.0 -ErrorAction Stop -WarningAction Stop 3>$null",
            r'''    if ($FirstPass) {
        Assert-Analysis (@(Get-Module -Name PSScriptAnalyzer).Count -eq 0) 'Analyzer already loaded'
        $null = Import-Module -Name $moduleManifest -RequiredVersion 1.25.0 -Scope Global -ErrorAction Stop -WarningAction Stop 3>$null
    }''',
        ),
        (
            "    $analyzer = Get-Command -Name Invoke-ScriptAnalyzer",
            r'''    $analyzers = @(Get-Command -Name '[I]nvoke-ScriptAnalyzer' -ListImported -All -CommandType Alias,Function,Filter,Cmdlet -ErrorAction Stop)
    Assert-Analysis ($analyzers.Count -eq 1) 'Analyzer command unavailable or ambiguous'
    $analyzer = $analyzers[0]''',
        ),
        (
            "    $state.context.modulePath = $loaded[0].Path",
            r'''    if ($FirstPass) {
        $script:serialAnalyzer = $loaded[0]
    } else {
        Assert-Analysis ([object]::ReferenceEquals($loaded[0], $script:serialAnalyzer)) 'Analyzer module was replaced'
    }
    $state.context.modulePath = $loaded[0].Path''',
        ),
        ("    if ($normal) { exit 0 }", "    if ($normal) { return $receipt }"),
    ]
    changed = base
    for old, new in changes:
        changed = replace_once(changed, old, new)

    anchor = "\n$state = $null\n$sealed = $null\n"
    if changed.count(anchor) != 1 or not changed.endswith("\n"):
        raise ValueError("Unexpected single-pass body")
    prefix, tail = changed.split(anchor)
    body = anchor[1:] + tail
    wrapped = indent(body, "    ")
    if "".join(line[4:] if line.strip() else line for line in wrapped.splitlines(keepends=True)) != body:
        raise ValueError("Pass wrapping is not reversible")
    reverse = prefix + anchor + tail
    for old, new in reversed(changes):
        reverse = replace_once(reverse, new, old)
    if reverse != base:
        raise ValueError("Child derivation is not reversible")
    return prefix + HELPERS + "\n" + PASS_HEADER + wrapped + "}\n" + DRIVER


def main():
    if sys.version_info[:2] != (3, 14) or sys.argv[1:] not in (["make"], ["check"]):
        raise ValueError("Use Python 3.14 with make or check")
    source = BASE.read_bytes()
    if digest(source) != BASE_SHA:
        raise ValueError("Frozen single-pass analyzer drift")
    candidate = derive(source.decode("utf-8", errors="strict")).encode("utf-8", errors="strict")
    if sys.argv[1:] == ["make"]:
        with OUTPUT.open("xb") as stream:
            if stream.write(candidate) != len(candidate):
                raise OSError("Short derived script write")
    if OUTPUT.read_bytes() != candidate:
        raise ValueError("Derived script drift")
    print(OUTPUT.name, digest(candidate))


if __name__ == "__main__":
    try:
        main()
    except PermissionError:
        sys.exit(4)
