"""Generate and verify phase evidence for the fixed pair of serial analyses."""

import os
from pathlib import Path
import re
from struct import Struct


_RECORD = Struct("<Bq")
MODES = ("Base", "Help", "Reserved")
PASS_ENDS = (24, 36, 48)
_LATER = ("entry", "pre", "preDone", "parser", "module", "loaded", "invoke",
          "returned", "post", "postDone", "seal", "afterSave")
_BASE = ("entry", "entryWritten", "manifestOk", "utilityStart", "utilityEnd", "jsonStart",
         "jsonEnd", "mgmtStart", "importStart", "importEnd", "mgmtDone", *_LATER[1:5],
         "pssaStart", "pssaEnd", *_LATER[5:])
LABELS = tuple(f"{mode}.{name}" for mode, names in zip(MODES, (_BASE, _LATER, _LATER))
               for name in names)
_PROOF_TICKS = ("entry", "parser", "module", "loaded", "invoke", "post", "seal")
_SIZE = len(LABELS) * _RECORD.size

_PHASE_WRITER = rb"""$script:phaseStream = $null
$script:phaseMode = $null
$script:phaseCount = 0
$script:phaseTick = 0L
$script:phaseFault = $false
$script:phaseIds = [Collections.Generic.List[byte]]::new()
# Keep the existing local IDs at their call sites. Slots 17-24 are the new Base-only points.
$script:basePhaseIds = [byte[]]@(1, 8, 9, 10, 11, 12, 13, 14, 15, 18, 19, 20, 21, 22, 23, 24,
    2, 3, 4, 5, 6, 7, 16, 17)

function Write-AnalysisPhase([byte]$LocalId, [long]$Tick) {
    try {
        Assert-Analysis (-not $script:phaseFault -and $LocalId -ge 1 -and $LocalId -le 24 -and
            ($script:phaseMode -ceq 'Base' -or ($LocalId -le 16 -and ($LocalId -eq 1 -or $LocalId -ge 6)))) 'Invalid analysis phase ID'
        $globalId = switch -CaseSensitive ($script:phaseMode) {
            'Base' { $script:basePhaseIds[$LocalId - 1] }
            'Help' { if ($LocalId -eq 1) { 25 } else { $LocalId + 20 } }
            'Reserved' { if ($LocalId -eq 1) { 37 } else { $LocalId + 32 } }
            default { throw [InvalidOperationException]::new('Invalid timing mode') }
        }
        $cutoff = [Math]::Min($InputTick + 9 * $script:frequency, $BatchTick + 30 * $script:frequency)
        Assert-Analysis ($script:phaseCount -lt 48 -and $globalId -eq $script:phaseCount + 1 -and
            $BatchTick -gt 0 -and $InputTick -ge $BatchTick -and $script:frequency -gt 0 -and
            $Tick -ge $InputTick -and $Tick -lt $cutoff -and
            $Tick -ge $script:phaseTick) 'Invalid analysis phase order or clock'
        $record = [byte[]]::new(9)
        $record[0] = [byte]$globalId
        $tickBytes = [BitConverter]::GetBytes($Tick)
        if (-not [BitConverter]::IsLittleEndian) { [Array]::Reverse($tickBytes) }
        [Array]::Copy($tickBytes, 0, $record, 1, 8)
        $script:phaseStream.Write($record, 0, 9)
        $script:phaseStream.Flush()
        $script:phaseIds.Add([byte]$globalId)
        $script:phaseCount += 1
        $script:phaseTick = $Tick
    }
    catch {
        $script:phaseFault = $true
        throw
    }
}

function Assert-AnalysisPhaseComplete([string]$Mode) {
    try {
        $expected = switch -CaseSensitive ($Mode) {
            'Base' { 24 }
            'Help' { 36 }
            'Reserved' { 48 }
            default { throw [InvalidOperationException]::new('Invalid receipt timing mode') }
        }
        Assert-Analysis (-not $script:phaseFault -and $Mode -ceq $script:phaseMode -and
            $script:phaseCount -eq $expected -and $script:phaseIds.Count -eq $expected -and
            $script:phaseStream.Length -eq 9 * $expected) 'Incomplete analysis phase record'
        for ($i = 0; $i -lt $expected; $i++) {
            Assert-Analysis ($script:phaseIds[$i] -eq $i + 1) 'Analysis phase ID missing before receipt'
        }
    }
    catch {
        $script:phaseFault = $true
        throw
    }
}

"""


def instrument(source: bytes, cwd: Path, key: str) -> bytes:
    if type(source) is not bytes:
        raise ValueError("PowerShell source must be bytes")
    if not isinstance(cwd, Path) or not cwd.is_absolute():
        raise ValueError("fixed cwd must be absolute")
    if type(key) is not str or re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", key) is None or len(key) > 124:
        raise ValueError("invalid timing run id")
    key_literal = key.encode("ascii")
    if (source.count(b"$Name -ceq '" + key_literal + b"'") != 1 or
            source.count(b"$Config['runId'] -ceq 'PV2-" + key_literal + b"'") != 1):
        raise ValueError("source is not the bound explicit script")
    import_body = b"Microsoft.PowerShell.Core\\Import-Module @parameters"
    if source.count(import_body) != 1:
        raise ValueError("expected one explicit Management import")
    import_line = b"    $null = " + import_body + b"\n"
    cwd_literal = str(cwd).translate({ord(quote): quote * 2 for quote in "'‘’‚‛"}).encode("utf8")

    def once(old: bytes, new: bytes) -> None:
        nonlocal source
        if source.count(old) != 1:
            raise ValueError("ambiguous PowerShell instrumentation boundary")
        source = source.replace(old, new, 1)

    once(
        b"$script:accessDenied = $false\n\nfunction Assert-Analysis(",
        b"$script:accessDenied = $false\n" + _PHASE_WRITER + b"function Assert-Analysis(",
    )
    manifest_check = (
        b"        Assert-Analysis ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($manifestBytes))"
        b" -ceq $Digest) 'Manifest SHA256 mismatch'\n"
    )
    utility_import = (
        b"            $null = Import-Module -Name $utilityPath -RequiredVersion 7.0.0.0"
        b" -Scope Global -ErrorAction Stop -WarningAction Stop\n"
    )
    json_conversion = (
        b"        $config = ConvertFrom-Json -InputObject ($script:utf8.GetString($manifestBytes)) -AsHashtable\n"
    )
    pssa_import = (
        b"            $null = Import-Module -Name $moduleManifest -RequiredVersion 1.25.0"
        b" -Scope Global -ErrorAction Stop -WarningAction Stop 3>$null\n"
    )
    for statement in (manifest_check, utility_import, json_conversion, pssa_import):
        if source.count(statement.strip()) != 1:
            raise ValueError("expected one instance of each startup operation")

    once(
        manifest_check,
        manifest_check + b"        if ($FirstPass) { Write-AnalysisPhase 18 ([Diagnostics.Stopwatch]::GetTimestamp()) }\n",
    )
    first_pass = b"        if ($FirstPass) {\n"
    end_first_pass = b"        }\n"
    once(
        first_pass + utility_import + end_first_pass,
        first_pass
        + b"            Write-AnalysisPhase 19 ([Diagnostics.Stopwatch]::GetTimestamp())\n"
        + utility_import
        + b"            Write-AnalysisPhase 20 ([Diagnostics.Stopwatch]::GetTimestamp())\n"
        + end_first_pass,
    )
    once(
        json_conversion,
        b"        if ($FirstPass) { Write-AnalysisPhase 21 ([Diagnostics.Stopwatch]::GetTimestamp()) }\n"
        + json_conversion
        + b"        if ($FirstPass) { Write-AnalysisPhase 22 ([Diagnostics.Stopwatch]::GetTimestamp()) }\n",
    )
    check_analyzer = b"            Assert-Analysis (@(Get-Module -Name PSScriptAnalyzer).Count -eq 0) 'Analyzer already loaded'\n"
    once(
        first_pass + check_analyzer + pssa_import + end_first_pass,
        first_pass + check_analyzer
        + b"            Write-AnalysisPhase 23 ([Diagnostics.Stopwatch]::GetTimestamp())\n"
        + pssa_import
        + b"            Write-AnalysisPhase 24 ([Diagnostics.Stopwatch]::GetTimestamp())\n"
        + end_first_pass,
    )
    once(
        b"    $script:intervals.invoke = [Diagnostics.Stopwatch]::GetTimestamp()\n    try {",
        b"    $script:intervals.invoke = [Diagnostics.Stopwatch]::GetTimestamp()\n"
        b"    Write-AnalysisPhase 11 $script:intervals.invoke\n    try {",
    )
    returned = b"        $State.flags.invokeReturned = $true\n"
    if source.count(returned.strip()) != 1:
        raise ValueError("ambiguous analysis pipeline return")
    once(
        returned + b"    }\n    catch {",
        returned +
        b"        Write-AnalysisPhase 12 ([Diagnostics.Stopwatch]::GetTimestamp())\n"
        b"    }\n    catch {\n"
        b"        if ($script:phaseFault) { Stop-AnalysisOnDenial $_; throw }",
    )
    once(
        b"        $phase = 'PreBindings'\n        Assert-AnalysisBindings $config $inputBinding $outputRoot\n"
        b"        . $denialPath",
        b"        $phase = 'PreBindings'\n"
        b"        $preTick = [Diagnostics.Stopwatch]::GetTimestamp()\n"
        b"        Write-AnalysisPhase 6 $preTick\n"
        b"        Assert-AnalysisBindings $config $inputBinding $outputRoot\n"
        b"        $preDoneTick = [Diagnostics.Stopwatch]::GetTimestamp()\n"
        b"        Write-AnalysisPhase 7 $preDoneTick\n"
        b"        . $denialPath",
    )
    once(
        b"        Assert-SerialSelection $config ([IO.Path]::GetFileName($root))\n"
        b"        if ($FirstPass) {\n"
        b"            Initialize-Management $config\n",
        b"        Assert-SerialSelection $config ([IO.Path]::GetFileName($root))\n"
        b"        Assert-Analysis ($config['frequency'] -is [long] -and\n"
        b"            $config['frequency'] -eq $script:frequency) 'Timing frequency mismatch'\n"
        b"        if ($FirstPass) {\n"
        b"            Write-AnalysisPhase 2 ([Diagnostics.Stopwatch]::GetTimestamp())\n"
        b"            Initialize-Management $config\n"
        b"            Write-AnalysisPhase 5 ([Diagnostics.Stopwatch]::GetTimestamp())\n",
    )
    once(
        import_line,
        b"    Write-AnalysisPhase 3 ([Diagnostics.Stopwatch]::GetTimestamp())\n"
        + import_line
        + b"    Write-AnalysisPhase 4 ([Diagnostics.Stopwatch]::GetTimestamp())\n",
    )
    for label, number in ((b"parser", 8), (b"module", 9), (b"loaded", 10)):
        anchor = b"$script:intervals." + label + b" = [Diagnostics.Stopwatch]::GetTimestamp()"
        once(anchor + b"\n", anchor + b"\n        " +
             b"Write-AnalysisPhase " + str(number).encode("ascii") + b" $script:intervals." + label + b"\n")
    once(
        b"        $script:intervals.post = [Diagnostics.Stopwatch]::GetTimestamp()\n"
        b"        Assert-AnalysisBindings $config $inputBinding $outputRoot\n"
        b"        Assert-AnalysisTime\n        $state.flags.postBindingsMatched = $true",
        b"        $script:intervals.post = [Diagnostics.Stopwatch]::GetTimestamp()\n"
        b"        if ($state.flags.invokeReturned) { Write-AnalysisPhase 13 $script:intervals.post }\n"
        b"        Assert-AnalysisBindings $config $inputBinding $outputRoot\n"
        b"        if ($state.flags.invokeReturned) { Write-AnalysisPhase 14 ([Diagnostics.Stopwatch]::GetTimestamp()) }\n"
        b"        Assert-AnalysisTime\n        $state.flags.postBindingsMatched = $true",
    )
    once(
        b"    if ($hasState) {\n        if (-not (Test-AnalysisAcquisition $state))",
        b"    if ($hasState) {\n"
        b"        if ($null -eq $setupFailure -and (Test-AnalysisAcquisition $state)) {\n"
        b"            try { Write-AnalysisPhase 15 $script:intervals.seal }\n"
        b"            catch { Add-AnalysisFailure $state $_ 'Timing seal failed' }\n"
        b"        }\n"
        b"        if (-not (Test-AnalysisAcquisition $state))",
    )
    normal = (
        b"        $normal = $hasState -and $null -ne $sealed -and $sealed.captureStatus -ceq 'Complete' -and\n"
        b"            $state.flags.savedWithinDeadline -and $null -ne $rawArtifact -and $null -ne $resultArtifact -and\n"
        b"            (Test-AnalysisAcquisition $state)\n"
    )
    once(normal, b"")
    failure_evidence = b"        $primary = if ($hasState) { $state.primaryError } else { $setupFailure }\n"
    once(
        failure_evidence,
        normal + b"""        if ($normal) {
            try {
                Write-AnalysisPhase 16 $afterSaveTick
                Assert-AnalysisPhaseComplete $Mode
                if ($Mode -ceq 'Reserved') {
                    $ownedPhase = $script:phaseStream
                    $script:phaseStream = $null
                    $ownedPhase.Dispose()
                }
                Assert-AnalysisTime
            }
            catch {
                Stop-AnalysisOnDenial $_
                $script:phaseFault = $true
                $normal = $false
                Add-AnalysisFailure $state $_ 'Timing receipt failed'
            }
        }
""" + failure_evidence,
    )
    once(
        b"    Assert-Analysis (($Mode -cin 'Base', 'Full') -and $RecordLimit -eq 256",
        b"    Assert-Analysis ((" +
        b"$CaseId -cin 'CollectorCopy', 'AssertionsCopy') -and $Mode -ceq 'Base' -and $RecordLimit -eq 256",
    )
    once(
        b"        $FailureLimit -eq 65536) 'Unbound serial launch budget or mode'\n"
        b"    $passMode = $Mode",
        b"        $FailureLimit -eq 65536) 'Unbound serial launch budget or mode'\n"
        b"    Assert-AnalysisTime\n"
        b"    $expectedCwd = '" + cwd_literal + b"'\n"
        b"    Assert-Analysis ([String]::Equals([Environment]::CurrentDirectory, $expectedCwd,\n"
        b"        [StringComparison]::Ordinal)) 'Unbound timing cwd'\n"
        b"    $taskRoot = [IO.Path]::Combine($expectedCwd, 'target', 'pssa-runs', '" + key_literal + b"')\n"
        b"    $expectedRuntime = [IO.Path]::Combine($taskRoot, 'runtime')\n"
        b"    $area = [IO.Path]::Combine($taskRoot, 'stage3', '" + key_literal + b"')\n"
        b"    $phaseRoot = [IO.Path]::Combine($area, 'run-01')\n"
        b"    Assert-Analysis ([String]::Equals($PSScriptRoot, $expectedRuntime,\n"
        b"        [StringComparison]::Ordinal) -and $Manifest -ceq [IO.Path]::Combine($area, 'manifest.json') -and\n"
        b"        $Digest -cmatch '^[0-9A-F]{64}$') 'Unbound timing runtime or manifest'\n"
        b"    $phaseDirectories = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)\n"
        b"    Assert-PlainAnalysisPath $PSScriptRoot $true $phaseDirectories\n"
        b"    Assert-PlainAnalysisPath $Manifest $false $phaseDirectories\n"
        b"    Assert-PlainAnalysisPath $phaseRoot $true $phaseDirectories\n"
        b'    $phasePath = [IO.Path]::Combine($phaseRoot, "$CaseId.phase.bin")\n'
        b"    $script:phaseStream = [IO.FileStream]::new($phasePath, 'CreateNew', 'Write', 'Read', 1)\n"
        b"    $script:phaseMode = 'Base'\n"
        b"    Write-AnalysisPhase 1 $serialEntryTick\n"
        b"    Write-AnalysisPhase 17 ([Diagnostics.Stopwatch]::GetTimestamp())\n"
        b"    $passMode = $Mode",
    )
    once(
        b"        if ($passMode -cin 'Full', 'Reserved') { exit 0 }",
        b"        if ($passMode -ceq 'Reserved') { exit 0 }",
    )
    once(
        b"        $passMode = $nextMode\n"
        b"        $firstPass = $false\n"
        b"        $entry = [Diagnostics.Stopwatch]::GetTimestamp()\n",
        b"        $passMode = $nextMode\n"
        b"        $firstPass = $false\n"
        b"        $script:phaseMode = $passMode\n"
        b"        $entry = [Diagnostics.Stopwatch]::GetTimestamp()\n"
        b"        Write-AnalysisPhase 1 $entry\n",
    )
    once(
        b"    [Console]::Error.WriteLine('Serial comparison stopped: ' + $_.Exception.Message)\n    exit 2\n}",
        b"    [Console]::Error.WriteLine('Serial comparison stopped: ' + $_.Exception.Message)\n"
        b"    exit 2\n"
        b"}\n"
        b"finally {\n"
        b"    if (-not $script:accessDenied -and $null -ne $script:phaseStream) {\n"
        b"        $ownedPhase = $script:phaseStream\n"
        b"        $script:phaseStream = $null\n"
        b"        try { $ownedPhase.Dispose() }\n"
        b"        catch {\n"
        b"            if (-not $script:accessDenied) { Stop-AnalysisOnDenial $_; throw }\n"
        b"        }\n"
        b"    }\n"
        b"}",
    )
    return source


def valid_clock(start, batch, frequency):
    return all(type(tick) is int and tick > 0 for tick in (start, batch, frequency)) and batch <= start


def decode(data: bytes | None, start: int, batch: int, frequency: int) -> tuple[str, tuple[int, ...]]:
    """Decode only the prefix before the first malformed record."""
    if not valid_clock(start, batch, frequency) or (data is not None and type(data) is not bytes):
        return "corrupt", ()
    if not data:
        return "missing", ()
    cutoff = min(start + 9 * frequency, batch + 30 * frequency)
    ticks, previous = [], start
    for offset in range(0, len(data), _RECORD.size):
        if offset >= _SIZE or offset + _RECORD.size > len(data):
            return "corrupt", tuple(ticks)
        point, tick = _RECORD.unpack_from(data, offset)
        if point != len(ticks) + 1 or not previous <= tick < cutoff:
            return "corrupt", tuple(ticks)
        ticks.append(tick)
        previous = tick
    return ("complete" if len(ticks) == len(LABELS) else "partial"), tuple(ticks)


def read_series(path, plain):
    """Read a stable, non-aliased series, including while the child is waiting."""
    fields = ("st_dev", "st_ino", "st_mode", "st_size", "st_nlink", "st_mtime_ns")

    def identity(info):
        return tuple(getattr(info, name) for name in fields)

    before = plain(path)
    if before.st_nlink != 1 or not before.st_ino:
        raise ValueError("aliased phase series")
    expected = identity(before)
    with path.open("rb") as stream:
        if identity(os.fstat(stream.fileno())) != expected:
            raise ValueError("phase series changed before read")
        data = stream.read(_SIZE + 1)
        if identity(os.fstat(stream.fileno())) != expected:
            raise ValueError("phase series changed during read")
    if len(data) != min(before.st_size, _SIZE + 1) or identity(plain(path)) != expected:
        raise ValueError("phase series changed during read")
    return data


def paths(directory, case):
    return directory / (case + ".phase.json"), directory / (case + ".phase.bin")


def metadata(run_id, sha, item, start, batch, hz):
    return dict(version=1, runId=run_id, manifest=sha, caseId=item["id"], inputSha256=item["sha256"],
                inputLength=item["length"], start=start, batch=batch, frequency=hz)


def prefix_length(index):
    return PASS_ENDS[index] * _RECORD.size


def matches_proof(ticks, proof, index):
    first = 0 if index == 0 else PASS_ENDS[index - 1]
    expected = proof["ticks"]
    return (all(type(expected[name]) is int and ticks[LABELS.index(MODES[index] + "." + name, first)]
                == expected[name] for name in _PROOF_TICKS)
            and type(proof["afterSaveTick"]) is int and ticks[PASS_ENDS[index] - 1] == proof["afterSaveTick"])


def receipt_budget(proof, meta, mode, pid, prior):
    """Validate a saved normal pipe receipt and derive its remaining budgets."""
    keys = {"schemaVersion", "runId", "caseId", "mode", "pid", "flags", "counts", "resultSha256",
            "resultLength", "rawSha256", "rawLength", "afterSaveTick", "ticks", "captureStatus",
            "gateStatus", "missing", "primaryError", "secondaryErrors"}
    flags = ("moduleReady", "invokeStarted", "invokeReturned", "captureComplete",
             "postBindingsMatched", "savedWithinDeadline")
    counts = ("ordinary", "engineOccurrences", "engineGroups", "unknown", "signal", "auxiliary")
    if (type(proof) is not dict or set(proof) != keys or
            type(proof["schemaVersion"]) is not int or proof["schemaVersion"] != 2 or
            proof["runId"] != meta["runId"] or proof["caseId"] != meta["caseId"] or
            proof["mode"] != mode or type(proof["pid"]) is not int or proof["pid"] != pid or
            proof["captureStatus"] != "Complete" or proof["primaryError"] is not None or
            proof["secondaryErrors"] != [] or proof["missing"] != [] or
            type(proof["flags"]) is not dict or set(proof["flags"]) != set(flags) or
            not all(proof["flags"][name] is True for name in flags)):
        raise ValueError("invalid phase receipt")
    stamps = proof["ticks"]
    if type(stamps) is not dict or set(stamps) != set(_PROOF_TICKS):
        raise ValueError("invalid phase receipt tick keys")
    ticks = [*(stamps[name] for name in _PROOF_TICKS), proof["afterSaveTick"]]
    if any(type(tick) is not int or tick <= 0 for tick in ticks) or ticks != sorted(ticks):
        raise ValueError("invalid phase receipt tick order")
    for name, limit in (("raw", prior[1]), ("result", 2**21 + prior[2])):
        length, sha = proof[name + "Length"], proof[name + "Sha256"]
        if (type(length) is not int or not 0 < length <= limit or
                type(sha) is not str or not re.fullmatch("[A-F0-9]{64}", sha)):
            raise ValueError("invalid phase receipt file reference")
    recorded = proof["counts"]
    if (type(recorded) is not dict or set(recorded) != set(counts) or
            any(type(recorded[name]) is not int or recorded[name] < 0 for name in counts) or
            any(recorded[name] != 0 for name in ("engineOccurrences", "engineGroups", "unknown", "signal")) or
            proof["gateStatus"] != ("FAIL" if recorded["ordinary"] else "PASS") or
            recorded["ordinary"] + recorded["auxiliary"] > prior[0]):
        raise ValueError("invalid phase receipt budget")
    return prior[0] - recorded["ordinary"] - recorded["auxiliary"], prior[1] - proof["rawLength"], prior[2]


def _read_metadata(g, path, expected):
    data = g.load_file(path)
    g.require(data == g.encode(expected), "phase metadata drift")
    return data


def read_prefix(g, meta_path, bin_path, expected, proof, index, replay, previous):
    meta_bytes = _read_metadata(g, meta_path, expected)
    data = read_series(bin_path, g.plain) if replay is None else replay
    length = prefix_length(index)
    g.require(len(data) == (length if replay is None else _SIZE), "phase prefix length")
    prefix = data[:length]
    status, ticks = decode(prefix, expected["start"], expected["batch"], expected["frequency"])
    g.require(status == ("complete" if index == 2 else "partial"), "phase prefix shape")
    g.require(prefix.startswith(previous) and matches_proof(ticks, proof, index), "phase receipt drift")
    return prefix, dict(metadata=g.ref(meta_path, meta_bytes), prefix=g.ref(bin_path, prefix))


def verify_final(g, meta_path, bin_path, expected, proc, events):
    meta_bytes = _read_metadata(g, meta_path, expected)
    data = read_series(bin_path, g.plain)
    status, ticks = decode(data, expected["start"], expected["batch"], expected["frequency"])
    g.require(status == "complete" and proc["start"] <= ticks[0] <= ticks[-1] <= proc["end"],
              "phase series or process window")
    meta_ref = g.ref(meta_path, meta_bytes)
    for index, event in enumerate(events):
        g.exact(event["phase"], dict(metadata=meta_ref, prefix=g.ref(bin_path, data[:prefix_length(index)])),
                "phase receipt references")


def instrument_official(source: bytes) -> bytes:
    """Extend only the generated formal controller with phase receipts."""
    source = source.decode("utf8")

    def once(old, new):
        nonlocal source
        if source.count(old) != 1:
            raise ValueError("ambiguous official phase boundary")
        source = source.replace(old, new, 1)

    once("    import reference\n", "    import reference\n    import phase\n")
    once('require(len(pins) == 141, "current dependencies")', 'require(len(pins) == 143, "current dependencies")')
    once(
        "    remaining = g.LIMITS\n\n    def receive(pid, launch, line):\n        nonlocal remaining\n",
        """    remaining = g.LIMITS
    meta_path, bin_path = phase.paths(path, item["id"])
    meta = phase.metadata(cfg["runId"], sha, item, started, batch, cfg["frequency"])
    require(meta["frequency"] == g.HZ, "phase frequency")
    previous_prefix, replay_data = b"", None
    if replay is not None:
        replay_data = phase.read_series(bin_path, g.plain)

    def receive(pid, launch, line):
        nonlocal remaining, previous_prefix
""",
    )
    once(
        "        proof, rows, sources, left = receipt(cfg, item, mode, pid, before, until, line, remaining)\n",
        """        proof, rows, sources, left = receipt(cfg, item, mode, pid, before, until, line, remaining)
        previous_prefix, phase_refs = phase.read_prefix(
            g, meta_path, bin_path, meta, proof, idx, replay_data, previous_prefix)
""",
    )
    once(
        '                         proposed=answer.decode("ascii") if answer is not None else None))\n',
        '                         proposed=answer.decode("ascii") if answer is not None else None, phase=phase_refs))\n',
    )
    once(
        "        bound(key, sha)\n        create_slot(modes[0])\n",
        "        bound(key, sha)\n        g.store_new(meta_path, meta)\n        create_slot(modes[0])\n",
    )
    once(
        "    evidence = g.load_file(saved)\n",
        "    phase.verify_final(g, meta_path, bin_path, meta, proc, acks)\n    evidence = g.load_file(saved)\n",
    )
    once(
        "        files.update((path.name, log.name))\n",
        "        files.update((path.name, log.name, *(p.name for p in phase.paths(RUN, item['id']))))\n",
    )
    return source.encode("utf8")
