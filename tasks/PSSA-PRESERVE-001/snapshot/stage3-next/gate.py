"""One-shot WordWeave static check. Synthetic Full is confined to its own manifest."""
from collections import Counter
from datetime import datetime
from pathlib import Path, PureWindowsPath
import hashlib
import json
import math
import os
import re
import stat
import sys
import time

try:
    import job
    import policy
    from policy import require, SPLIT, HELP, RESERVED
except PermissionError:
    raise SystemExit(4)

ROOT = Path(__file__).resolve().parent
APP = ROOT.parents[2]
PY = Path(r"@@PYTHON_WIN@@\python.exe")
HOST = Path(r"@@PWSH_WIN@@\pwsh.exe")
TICK = job.clock
HZ = job.HZ
LIMITS = (256, 2**21, 2**16)
FLAGS = ("moduleReady", "invokeStarted", "invokeReturned", "captureComplete",
         "postBindingsMatched", "savedWithinDeadline")
COUNTS = ("ordinary", "engineOccurrences", "engineGroups", "unknown", "signal", "auxiliary")
RULES_HASH = "08F29CA0A17245536635AC4DA60CCE2F2BE7A4E8562C5C52BCDB8CDE1A2D79A9"
COMPLETE = b"PSSA_COMPLETE count=0\n"
STOP_AT = datetime.fromisoformat("2026-12-13T04:34:44+09:00").timestamp()


def ms(start, end=None):
    return ((TICK() if end is None else end) - start) * 1000 / HZ


def deadline(work_ms, saved_ms, batch_ms):
    for value, limit in zip((work_ms, saved_ms, batch_ms), (9000, 10000, 30000)):
        require(type(value) in (float, int) and math.isfinite(value) and 0 <= value < limit, "deadline")


def completion(stdout, exitcode, accepted, elapsed_ms):
    deadline(0, 0, elapsed_ms)
    require(type(exitcode) is int and exitcode == 0 and accepted is True and stdout == COMPLETE,
            "no unique timely completion")


def encode(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(",", ":"), sort_keys=True,
                      allow_nan=False).encode("utf8")


def exact(actual, expected, name):
    # Python equality alone aliases booleans to integers.
    require(encode(actual) == encode(expected), name)


def keys(obj, names):
    require(type(obj) is dict and set(obj) == set(names.split()), "object keys: " + names)


def valid_hash(s):
    return type(s) is str and re.fullmatch("[A-F0-9]{64}", s) is not None


def positive(x):
    return type(x) is int and x > 0


def parameters(path, mode):
    result = dict(Path=path, ErrorAction="Stop", ErrorVariable="+engineRecords")
    if mode == "Base":
        result["ExcludeRule"] = [HELP, RESERVED]
    if mode in ("Help", "Reserved"):
        result["IncludeRule"] = HELP if mode == "Help" else RESERVED
    return result


def strings(obj):
    if isinstance(obj, str):
        require(policy.bounded(obj), "UTF-16 scalar limit")
    elif isinstance(obj, list):
        for value in obj:
            strings(value)
    elif isinstance(obj, dict):
        for key, value in obj.items():
            strings(key)
            strings(value)


def validate_pass(spec, mode, raw, result, receipt, limits):
    require(mode in policy.SELECTED and len(limits) == 3 and
            all(positive(x) and x <= cap for x, cap in zip(limits, LIMITS)), "limits")
    path = spec["path"]
    require(positive(spec["pid"]) and valid_hash(spec["sha256"]) and
            PureWindowsPath(path).is_absolute(), "source")
    keys(raw, "schemaVersion targetPath context records links overflow truncation missing")
    keys(result, "schemaVersion targetPath context gateCandidate flags counts rawFile links primaryError secondaryErrors missing")
    keys(receipt, "schemaVersion runId caseId mode pid flags counts resultSha256 resultLength rawSha256 rawLength afterSaveTick captureStatus gateStatus missing primaryError secondaryErrors")
    for data in (raw, result, receipt):
        strings(data)
        exact(data["schemaVersion"], 2, "contract")
        exact(data["missing"], [], "missing evidence")
    ids = dict(runId=spec["runId"], caseId=spec["id"], mode=mode, pid=spec["pid"])
    ctx = dict(**ids, sha256=spec["sha256"], parameters=parameters(path, mode), parser=[],
               version="7.6.11", edition="Core", modulePath=spec["modulePath"], moduleVersion="1.25.0",
               r2="NotApplicable", recordLimit=limits[0], rawLimit=limits[1], failureLimit=limits[2])
    for obj in (raw, result):
        exact(obj["context"], ctx, "pass binding")
        require(obj["targetPath"] == path and obj["links"] == [], "target or links")
    for key, value in ids.items():
        exact(receipt[key], value, key)
    require(raw["overflow"] is False and raw["truncation"] is False
            and type(raw["records"]) is list and len(raw["records"]) <= limits[0], "occurrence overflow")
    for doc in (receipt, result):
        require(doc["primaryError"] is None and doc["secondaryErrors"] == [], "engine error")
    file = result["rawFile"]
    keys(file, "path sha256 length")
    require(type(file["path"]) is str and PureWindowsPath(file["path"]).is_absolute()
            and PureWindowsPath(file["path"]).name == "raw.json", "raw path")
    require(positive(receipt["afterSaveTick"]) and positive(receipt["rawLength"])
            and receipt["rawLength"] <= limits[1] and positive(receipt["resultLength"])
            and receipt["resultLength"] <= LIMITS[1] + limits[2]
            and valid_hash(receipt["rawSha256"]) and valid_hash(receipt["resultSha256"])
            and file["sha256"] == receipt["rawSha256"] and positive(file["length"])
            and file["length"] == receipt["rawLength"], "receipt binding")
    streams = []
    for seq, record in enumerate(raw["records"], 1):
        require(type(record) is dict and record.get("origin") == "Pipeline"
                and positive(record.get("seq")) and record["seq"] == seq, "route or sequence")
        if record.get("kind") == "Auxiliary":
            keys(record, "seq origin type kind fields")
            keys(record["fields"], "text")
            require(record["type"] in policy.AUX and policy.bounded(record["fields"]["text"]), "auxiliary")
            streams.append(dict(stream=record["type"], **record["fields"]))
            continue
        keys(record, "seq origin type kind fields diagnostic")
        require(record["kind"] == "Diagnostic" and
                record["type"] == "Microsoft.Windows.PowerShell.ScriptAnalyzer.Generic.DiagnosticRecord", "record type")
        row = record["diagnostic"]
        policy.validate_row(row, path, mode)
        require(not policy.shared(row), "syntax diagnostic without parser error")
        expected = dict(RuleName=row["rule"], Severity=row["severity"], Message=row["message"],
                        ScriptPath=path, StartLine=row["start"][0], StartColumn=row["start"][1],
                        EndLine=row["end"][0], EndColumn=row["end"][1])
        exact(record["fields"], expected, "projected fields")
        streams.append(row)
    # The checks above prove all records are pipeline diagnostics or auxiliary,
    # no EV/catch, no missing links, faults, limits or parser findings.
    exact(receipt["flags"], dict.fromkeys(FLAGS, True), "final flags")
    exact(result["flags"], dict(receipt["flags"], savedWithinDeadline=False), "candidate flags")
    check = dict(mode=mode, target=path, parser=raw["context"]["parser"],
                 returned=receipt["flags"]["invokeReturned"], streams=streams,
                 errorVariable=[], caught=result["primaryError"], fault=None, limits=raw["missing"])
    rows = policy.check_pass(check, path, mode)
    counts = dict.fromkeys(COUNTS, 0)
    counts.update(ordinary=len(rows), auxiliary=len(streams) - len(rows))
    exact(receipt["counts"], counts, "counts")
    exact(result["counts"], counts, "stored counts")
    require(result["gateCandidate"] is (not rows) and receipt["captureStatus"] == "Complete"
            and receipt["gateStatus"] == ("FAIL" if rows else "PASS"), "gate status")
    return rows


SOURCE_HASH = "F1E9130E17582CBD9C3DF0811926A81C3C2ABF930CBC9763905F81A00210C6CE"
CONTROL = ()
FIXED = ("job.py gate.py policy.py rules.txt Add.ps1 Denial.ps1 Seal.ps1 seed.txt "
         "Invoke-Analysis.ps1 sources.json design.md tests.md launch.md derive.py clock_controls.py plan.md Test-Utility.ps1 "
         "spec.md utility-guarded.txt utility-comparison.json comparison.md").split()


def digest(data):
    return hashlib.sha256(data).hexdigest().upper()


def check_time(batch, started=None):
    require(time.time() < STOP_AT and TICK() < batch + 30 * HZ, "collection deadline")
    if started is not None:
        require(TICK() < started + 9 * HZ, "input deadline")


def plain(path, directory=False, cache=None):
    require(path.is_absolute() and str(path) == os.path.abspath(path), "canonical path")
    for component in (*reversed(path.parents), path):
        if cache is not None and component in cache and component != path:
            continue
        info = component.lstat()
        require(not info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT, "reparse point")
        if component != path or directory:
            require(stat.S_ISDIR(info.st_mode), "directory")
            if cache is not None:
                cache.add(component)
        else:
            require(stat.S_ISREG(info.st_mode), "file")
    return info


def load_file(path, maximum=2**22):
    info = plain(path)
    require(0 < info.st_size <= maximum, "file size")
    data = path.read_bytes()
    require(len(data) == info.st_size, "read drift")
    return data


def decode(data):
    return policy.decode(data.decode("utf8", errors="strict"))


def ref(path, data):
    return dict(path=str(path), sha256=digest(data), length=len(data))


def store_new(path, obj):
    plain(path.parent, True)
    data = encode(obj)
    with path.open("xb") as handle:
        require(handle.write(data) == len(data), "short write")
        handle.flush()
        os.fsync(handle.fileno())
    require(load_file(path, 2**25) == data, "write verification")
    return ref(path, data)


def pin(path, seen, cache):
    info = plain(path, cache=cache)
    identity = info.st_dev, info.st_ino
    require(info.st_ino and identity not in seen, "aliased binding")
    seen.add(identity)
    with path.open("rb") as stream:
        sha = hashlib.file_digest(stream, "sha256").hexdigest().upper()
    return dict(sha256=sha, length=info.st_size)


def check_settings(inputs):
    locations = set()
    for path in [APP, *(Path(item["path"]).parent for item in inputs)]:
        for parent in (path, *path.parents):
            candidate = parent / "PSScriptAnalyzerSettings.psd1"
            try:
                candidate.lstat()
            except FileNotFoundError:
                locations.add(str(candidate))
            else:
                raise ValueError("unexpected settings")
    return sorted(locations)


def command(manifest, sha, case, mode, start, batch, remaining):
    return [str(HOST), "-NoLogo", "-NoProfile", "-NonInteractive", "-File",
            str(ROOT / "Invoke-Analysis.ps1"), "-Manifest", str(manifest), "-Digest", sha,
            "-CaseId", case, "-Mode", mode, "-InputTick", str(start), "-BatchTick", str(batch),
            "-RecordLimit", str(remaining[0]), "-RawLimit", str(remaining[1]),
            "-FailureLimit", str(remaining[2])]


def read_bound_input(path, seen, cache):
    st = plain(path, cache=cache)
    identity = st.st_dev, st.st_ino
    require(st.st_ino and identity not in seen and 0 < st.st_size <= 2**22, "input identity")
    seen.add(identity)
    data = path.read_bytes()
    require(len(data) == st.st_size, "input length drift")
    return data


def binding(folder):
    require(sys.version_info[:3] == (3, 14, 3) and sys.executable == str(PY)
            and sys.flags.dont_write_bytecode and sys.flags.ignore_environment and sys.flags.no_site
            and str(Path.cwd()) == str(APP) and job.HZ > 0, "controller runtime")
    require(folder in [ROOT / key for key in CONTROL] + [ROOT.parent / "stage3" / "next"],
            "unapproved experiment")
    plain(folder, True)
    src = load_file(ROOT / "sources.json")
    require(digest(src) == SOURCE_HASH, "source identity")
    deps = decode(src)
    local = [ROOT / file for file in FIXED]
    previous = ROOT.parent / "stage3" / "limited" / "manifest.json"
    blob = load_file(previous)
    require(digest(blob) == "ACD60F5E2FE6AA036D844E0987732B9538DB198C1065CB8CFF3861DA7185E73A",
            "failed-run identity")
    prior = decode(blob)
    exact(prior["inputs"], deps["limited"], "original input identities")
    approved = ROOT.parent / "stage3" / "correction-02" / "manifest.json"
    reference = load_file(approved)
    require(digest(reference) == "F9163D144E2CA46551471EF648B3565991DFA449DFF78A617591F04A4D548460",
            "approved inputs changed")
    utility = HOST.parent / "Modules" / "Microsoft.PowerShell.Utility" / "Microsoft.PowerShell.Utility.psd1"
    try:
        (utility.parent / "Microsoft.PowerShell.Commands.Utility.dll").lstat()
    except FileNotFoundError:
        pass
    else:
        raise ValueError("unbound nested utility")
    paths = [*map(Path, prior["pins"]), previous, *local, approved, utility]
    seen, cache = set(), set()
    pins = {str(p): pin(p, seen, cache) for p in paths}
    exact({k: pins[k] for k in prior["pins"]}, prior["pins"], "prior and runtime drift")
    require(pins[deps["binding"]]["sha256"] == deps["bindingSha256"] and
            pins[str(ROOT.parent / "stage1-full" / "freeze.json")]["sha256"] == deps["stage1"],
            "prior binding drift")
    rules = load_file(ROOT / "rules.txt")
    require(digest(rules) == RULES_HASH and len(rules.decode().splitlines()) == len(policy.RULES) == 51
            and [len(policy.SELECTED[k]) for k in SPLIT] == [49, 1, 1]
            and set.union(*(set(policy.SELECTED[k]) for k in SPLIT)) == policy.RULES, "partition")
    key = folder.name
    modes = list(SPLIT)
    inputs = []
    for original in deps["limited"]:
        path = Path(original["path"])
        expected = read_bound_input(path, seen, cache)
        exact(dict(id=original["id"], **ref(path, expected)), original, "original drift")
        new = ROOT.parent / "stage3-r1" / "inputs" / path.name
        actual = read_bound_input(new, seen, cache)
        item = dict(id=original["id"] + "Copy", **ref(new, actual))
        if item["id"] == "CollectorCopy":
            lines = expected.splitlines(keepends=True)
            require(lines[276] == b"    [CmdletBinding()]\n", "annotation position")
            lines.insert(277, b"    [OutputType([hashtable])]\n")
            expected = b"".join(lines)
        require(actual == expected, "unapproved copy change")
        inputs.append(item)
    exact([item["id"] for item in inputs], ["CollectorCopy", "AssertionsCopy"], "copy order")
    exact(check_settings(deps["limited"]), prior["settingsAbsent"], "prior settings drift")
    exact(pins[str(utility)], dict(length=16826,
          sha256="A775FABB09C7716FC17FA3980656DD7B025F37D1C8D851B0C4BD3B4D3AE7FCB0"), "utility")
    exact(inputs, decode(reference)["inputs"], "approved input pair")
    return dict(schemaVersion=2, runId="PV2-" + key, root=str(folder), cwd=str(APP),
                host=str(HOST), module=deps["module"], pins=pins, inputs=inputs, modes=modes,
                modulePathHash="EB98F46BB759150B1E83DBBBE2B8474CBDE5FA4EEF740B1E259D398D2616CB5B",
                settingsAbsent=check_settings(inputs), effective="Default", rules=sorted(policy.RULES),
                limits=LIMITS, frequency=HZ, deadlinesMs=[9000, 10000, 30000],
                argv=command(folder / "manifest.json", "SHA256", "id", "pass", "inputQPC",
                             "batchQPC", ["remainingOccurrences", "remainingRaw", "remainingFailure"]),
                authority="PV2-S03..S10/independent Pre required", stopAt=STOP_AT)


def verify_binding(path, sha):
    require(path.name == "manifest.json" and valid_hash(sha), "manifest name")
    data = load_file(path)
    require(digest(data) == sha, "manifest hash")
    config = binding(path.parent)
    require(encode(config) == data, "manifest pre/post mismatch")
    return config


def receipt_of(proc, argv, before, until, expected=0):
    require(proc["argv"] == argv and proc["exit"] == expected and proc["reason"] is None
            and proc["enrolled"] is True and proc["active"] == 0 and proc["limit"] == 512 * 1024**2
            and 0 < proc["peak"] <= proc["limit"] and proc["flags"] == 8704
            and proc["eof"] == [True, True] and before <= proc["start"] < proc["end"] < until
            and not proc["stderr"], "process exit or telemetry")
    return bytes.fromhex(proc["stdout"])


def measured(argv, cutoff):
    proc = job.run(argv, str(APP), cutoff, cap=131072)
    for name in ("stdout", "stderr"):
        proc[name] = proc[name].hex()
    return proc


def intervals(proc, receipt):
    names = ("entry", "parser", "module", "loaded", "invoke", "post", "seal")
    phase = receipt["ticks"]
    keys(phase, " ".join(names))
    ticks = [proc["start"], *(phase[k] for k in names), receipt["afterSaveTick"], proc["end"]]
    require(all(positive(t) for t in ticks) and ticks == sorted(ticks), "phase order")
    return ticks


def pass_files(cfg, item, mode, proc, tick, batch, remaining, sha):
    root = Path(cfg["root"])
    argv = command(root / "manifest.json", sha, item["id"], mode, tick, batch, remaining)
    data = receipt_of(proc, argv, tick, min(tick + HZ * 9, batch + HZ * 30))
    require(data.endswith(b"\n") and data.count(b"\n") == 1
            and b"\r" not in data.removesuffix(b"\r\n"), "child stdout")
    receipt = decode(data)
    require(proc["start"] <= receipt["afterSaveTick"] <= proc["end"], "child save timestamp")
    directory = root / "run-01" / (item["id"] + "-" + mode)
    require({p.name for p in directory.iterdir()} == {"raw.json", "result.json"}, "child file set")
    raw_path = directory / "raw.json"
    raw = load_file(raw_path, remaining[1])
    result = load_file(directory / "result.json", LIMITS[1] + remaining[2])
    for key, data in (("raw", raw), ("result", result)):
        exact(receipt[key + "Length"], len(data), key + " length")
        exact(receipt[key + "Sha256"], digest(data), key + " hash")
    raw_obj, result_obj = decode(raw), decode(result)
    exact(result_obj["rawFile"], ref(raw_path, raw), "raw receipt")
    spec = dict(item, runId=cfg["runId"], pid=proc["pid"],
                modulePath=str(Path(cfg["module"]).with_suffix(".psm1")))
    intervals(proc, receipt)
    original = {k: v for k, v in receipt.items() if k != "ticks"}
    rows = validate_pass(spec, mode, raw_obj, result_obj, original, remaining)
    origins = [dict(id=item["id"], mode=mode, seq=r["seq"]) for r in raw_obj["records"]
               if r["kind"] == "Diagnostic"]
    # Only error-free passes continue. The single shared failure reserve is untouched.
    later = (remaining[0] - len(raw_obj["records"]), remaining[1] - len(raw), remaining[2])
    return rows, origins, later, receipt



def expected_fixture(case, mode, rows):
    if case not in ("a", "b"):
        return
    want = []
    if case == "b":
        want = [("PSAvoidUsingWriteHost", "Warning", 4, 0),
                ("PSAvoidUsingWriteHost", "Warning", 5, 0),
                (HELP, "Information", 1, 1), (RESERVED, "Warning", 1, 0)]
    actual = [(r["rule"], r["severity"], r["start"][0], len(r["corrections"])) for r in rows]
    require(Counter(actual) == Counter(x for x in want if x[0] in policy.SELECTED[mode]),
            "unexpected control rows")


def summarize(cfg, item, started, batch, sha, attempts=None):
    run = Path(cfg["root"]) / "run-01"
    replay = attempts is not None
    if replay:
        require(len(attempts) == len(cfg["modes"]), "unconfirmed passes")
    else:
        attempts = []
    passes, sources, proofs = {}, [], []
    remaining = LIMITS
    previous = started
    for index, mode in enumerate(cfg["modes"]):
        slot = run / (item["id"] + "-" + mode)
        require(all(value > 0 for value in remaining), "no allowance for next pass")
        if not replay:
            verify_binding(run.parent / "manifest.json", sha)
            check_time(batch, started)
            slot.mkdir()
            plain(slot, True)
            argv = command(run.parent / "manifest.json", sha, item["id"], mode, started, batch, remaining)
            check_time(batch, started)
            proc = measured(argv, min(started + 9 * HZ, batch + 30 * HZ))
            attempts.append(proc)
            store_new(slot.with_suffix(".process.json"), proc)
            verify_binding(run.parent / "manifest.json", sha)
            check_time(batch, started)
        proc = attempts[index]
        require(load_file(slot.with_suffix(".process.json")) == encode(proc)
                and proc["start"] >= previous, "process trace")
        previous = proc["end"]
        rows, origins, remaining, proof = pass_files(cfg, item, mode, proc, started, batch, remaining, sha)
        expected_fixture(item["id"], mode, rows)
        passes[mode] = rows
        sources.extend(origins)
        proofs.append(proof)
    rows = passes["Full"] if "Full" in passes else policy.merge(item["path"], passes)
    require(len(sources) == len(rows), "source mapping")
    expected_fixture(item["id"], "Full", rows)
    return dict(id=item["id"], runId=cfg["runId"], manifest=sha, start=started, batch=batch,
                processes=attempts, receipts=proofs, sources=sources, rows=rows, remaining=remaining,
                occurrences=LIMITS[0] - remaining[0], rawBytes=LIMITS[1] - remaining[1],
                diagnostics=len(rows), postBindings=True)


def label(cfg, count):
    if cfg["modes"] == ["Full"]:
        return ("PSSA_REFERENCE count=%d\n" % count).encode(), 0
    if count:
        return ("PSSA_DIAGNOSTICS count=%d\n" % count).encode(), 2
    return COMPLETE, 0


def planned(cfg):
    return [i["id"] + "-" + m for i in cfg["inputs"] for m in cfg["modes"]]


def failure_evidence(run, slot):
    case, mode = slot.rsplit("-", 1)
    evidence = dict(caseId=case, mode=mode, firstAbnormalSeq=None, artifacts={},
                    missing=[], primary=None, secondary=[], exit=None, flags=None)
    receipt = {}
    for name in ("process", "raw", "result"):
        path = run / (slot + ".process.json") if name == "process" else run / slot / (name + ".json")
        try:
            data = load_file(path)
            link = ref(path, data)
            evidence["artifacts"][name] = link
            obj = decode(data)
            if name == "process":
                evidence.update(exit=obj["exit"], reason=obj["reason"], eof=obj["eof"],
                                active=obj["active"], pid=obj["pid"])
                line = bytes.fromhex(obj["stdout"])
                require(line.endswith(b"\n") and line.count(b"\n") == 1, "child output")
                value = decode(line)
                require(value["caseId"] == case and value["mode"] == mode
                        and value["pid"] == obj["pid"], "receipt id")
                receipt = value
                evidence["flags"] = receipt["flags"]
                evidence["primary"] = receipt["primaryError"]
                evidence["secondary"] = receipt["secondaryErrors"]
                evidence["missing"].extend(receipt["missing"])
                continue
            if link["sha256"] != receipt.get(name + "Sha256") or link["length"] != receipt.get(name + "Length"):
                evidence["missing"].append(name + " unconfirmed")
            if name == "raw":
                evidence["occurrences"] = len(obj["records"])
                evidence["firstAbnormalSeq"] = next((r["seq"] for r in obj["records"]
                    if r["kind"] not in ("Diagnostic", "Auxiliary") or r["origin"] != "Pipeline"), None)
            elif not receipt:
                evidence["primary"] = obj["primaryError"]
                evidence["secondary"] = obj["secondaryErrors"]
                evidence["missing"].extend(obj["missing"])
        except PermissionError:
            raise
        except Exception as problem:
            evidence["missing"].append(name + ": " + type(problem).__name__)
    # A missing reference is not an empty successful capture. Preserve original
    # artifacts even when a corrupted receipt cannot be summarized safely.
    try:
        if len(encode(evidence)) <= LIMITS[2]:
            return evidence
    except (ValueError, TypeError):
        pass
    return dict(caseId=case, mode=mode, firstAbnormalSeq=evidence["firstAbnormalSeq"],
                artifacts=evidence["artifacts"], missing=["failure detail in linked artifacts"])


def run_collection(path, sha, batch):
    cfg = verify_binding(path, sha)
    run = path.parent / "run-01"
    check_time(batch)
    run.mkdir()
    plain(run, True)
    results = []
    count = 0
    fail = None
    try:
        for item in cfg["inputs"]:
            started = TICK()
            check_time(batch, started)
            result = summarize(cfg, item, started, batch, sha)
            verify_binding(path, sha)
            work = TICK()
            deadline(ms(started, work), 0, ms(batch))
            result["workEnd"] = work
            saved = store_new(run / (item["id"] + ".json"), result)
            finish = TICK()
            deadline(ms(started, work), ms(started, finish), ms(batch))
            results.append(dict(file=saved, id=item["id"], finish=finish))
            count += result["diagnostics"]
            if count:
                break
        verify_binding(path, sha)
    except PermissionError:
        raise
    except Exception as problem:
        fail = dict(type=type(problem).__name__, message=str(problem)[:1024])
    check_time(batch)
    order = planned(cfg)
    names = {entry.name for entry in run.iterdir()}
    slots = [x for x in order if x in names]
    observed = [x for x in slots if x + ".process.json" in names]
    missing = [x for x in slots if x not in observed]
    detail = failure_evidence(run, slots[-1]) if fail is not None and slots else None
    if detail is not None and detail["missing"] and slots[-1] not in missing:
        missing.append(slots[-1])
    complete = (fail is None and observed == order and len(results) == len(cfg["inputs"]))
    accepted = complete and count == 0 and cfg["modes"] == list(SPLIT)
    doc = dict(runId=cfg["runId"], manifest=sha, start=batch, inputs=results, count=count,
               planned=order, reserved=slots, processes=observed, missing=missing,
               notRun=order[len(slots):], firstFailure=fail, failureEvidence=detail,
               complete=complete, accepted=accepted)
    check_time(batch)
    store_new(run / "collection.json", doc)
    check_time(batch)
    if fail or not complete:
        return 2
    line, code = label(cfg, count)
    require((line == COMPLETE) == accepted, "inconsistent completion")
    sys.stdout.buffer.write(line)
    sys.stdout.buffer.flush()
    return code


def previous_split(cfg, split_sha):
    if cfg["modes"] != ["Full"]:
        require(split_sha is None, "unexpected reference")
        return None
    sibling = ROOT / ("split-" + cfg["inputs"][0]["id"])
    data = load_file(sibling / "verified.json")
    require(valid_hash(split_sha) and digest(data) == split_sha, "split receipt changed")
    prior = decode(data)
    require(prior["matched"] is True and prior["runId"] == "PV2-" + sibling.name
            and prior["pins"] == cfg["pins"] and prior["inputs"] == cfg["inputs"], "prior binding")
    return prior


def examine(path, sha, cfg, batch, proc, argv, split_sha):
    run = path.parent / "run-01"
    data = load_file(run / "collection.json")
    collection = decode(data)
    require(collection["complete"] is True and len(collection["inputs"]) == len(cfg["inputs"]),
            "collection incomplete: " + str(collection.get("firstFailure")))
    previous = proc["start"]
    rows = []
    order = planned(cfg)
    expected_names = {"collection.json", *order, *(name + ".process.json" for name in order)}
    for item, saved in zip(cfg["inputs"], collection["inputs"]):
        name = item["id"] + ".json"
        expected_names.add(name)
        result_path = run / name
        result_bytes = load_file(result_path, 2**25)
        exact(saved, dict(file=ref(result_path, result_bytes), id=item["id"], finish=saved["finish"]),
              "input identity")
        result = decode(result_bytes)
        begin, work, finish = result["start"], result["workEnd"], saved["finish"]
        require(previous <= begin <= result["processes"][-1]["end"] <= work <= finish <= proc["end"],
                "input timing")
        deadline(ms(begin, work), ms(begin, finish), ms(batch))
        recomputed = summarize(cfg, item, begin, batch, sha, result["processes"])
        exact(result, dict(recomputed, workEnd=work), "input evidence")
        previous = finish
        rows.extend(result["rows"])
    require({p.name for p in run.iterdir()} == expected_names, "output set")
    accepted = not rows and cfg["modes"] == list(SPLIT)
    expected = dict(runId=cfg["runId"], manifest=sha, start=batch, inputs=collection["inputs"],
                    count=len(rows), planned=order, reserved=order, processes=order, missing=[],
                    notRun=[], firstFailure=None, failureEvidence=None, complete=True, accepted=accepted)
    exact(collection, expected, "collection evidence")
    line, status = label(cfg, len(rows))
    stdout = receipt_of(proc, argv, batch, batch + 30 * HZ, status)
    require(stdout == line, "unexpected final output")
    if accepted:
        completion(stdout, proc["exit"], accepted, ms(batch))
    prior = previous_split(cfg, split_sha)
    if prior is not None:
        require(policy.multiset(prior["rows"]) == policy.multiset(rows), "Full differs from Split")
    require(path.parent.name != "next" or accepted, "next-version diagnostic")
    return dict(collection=ref(run / "collection.json", data), accepted=accepted,
                rows=rows, inputs=cfg["inputs"], pins=cfg["pins"], matched=True)


LAUNCH = """import runpy,sys
try:
    sys.argv = sys.argv[1:]
    sys.path.insert(0, sys.argv.pop(0))
    runpy.run_path(sys.argv[0], run_name='__main__')
except PermissionError:
    sys.exit(4)
"""


def verify(path, sha, split_sha=None):
    batch = TICK()
    require(time.time() + 31 < STOP_AT, "absolute stop")
    cfg = verify_binding(path, sha)
    previous_split(cfg, split_sha)
    argv = [str(PY), "-B", "-E", "-S", "-c", LAUNCH, str(ROOT), str(ROOT / "gate.py"),
            "run", str(path), sha, str(batch)]
    # Exclusive reservation is outside the inner process. No relaunch on collision.
    store_new(path.parent / "reserved.json", dict(argv=argv, tick=batch, sha256=sha))
    check_time(batch)
    proc = measured(argv, batch + HZ * 30)
    if TICK() >= batch + 30 * HZ or time.time() >= STOP_AT:
        print(json.dumps({k: proc[k] for k in ("pid", "exit", "reason", "active", "eof",
                                              "start", "end", "peak")}), file=sys.stderr, flush=True)
        raise TimeoutError("collection deadline")
    store_new(path.parent / "outer.json", proc)
    evidence = examine(path, sha, cfg, batch, proc, argv, split_sha)
    verify_binding(path, sha)
    check_time(batch)
    stamp = store_new(path.parent / "verified.json", dict(evidence, manifest=sha,
                      runId=cfg["runId"], batch=batch, beforeSave=TICK(), splitSha256=split_sha, parent=ref(
                          path.parent / "outer.json", encode(proc))))
    elapsed = ms(batch)
    deadline(0, 0, elapsed)
    print(json.dumps(dict(runId=cfg["runId"], accepted=evidence["accepted"],
                          count=len(evidence["rows"]), verified=stamp["sha256"],
                          elapsedMs=elapsed, matched=True)), flush=True)


def main(args):
    if len(args) == 2 and args[0] == "freeze":
        folder = Path(args[1])
        require(folder in [ROOT / key for key in CONTROL] + [ROOT.parent / "stage3" / "next"],
                "unknown folder")
        plain(folder.parent, True)
        folder.mkdir()
        print(store_new(folder / "manifest.json", binding(folder))["sha256"], flush=True)
    elif len(args) in (3, 4) and args[0] == "verify":
        verify(Path(args[1]), *args[2:])
    elif len(args) == 4 and args[0] == "run":
        return run_collection(Path(args[1]), args[2], int(args[3]))
    else:
        raise ValueError("bad arguments")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except PermissionError:
        sys.exit(4)
