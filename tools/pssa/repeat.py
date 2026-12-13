"""Prepare, review, run once, or replay a bound WordWeave static inspection."""

import argparse
import ctypes
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import time

try:
    import bindings
    import phase
    import render
except PermissionError:
    raise SystemExit(4)

TOOLS = Path(__file__).absolute().parent
PRESERVED = TOOLS.parents[1] / "tasks" / "PSSA-PRESERVE-001"
INVENTORY = "9EC82496ADA1C9F1AF52EDA739FED07964F576FAFA116ADF99D0A470BE6F1335"
ORIGINAL_PROGRAMS = ("repeat.py", "bindings.py", "render.py", "supervise.py")
LEGACY_PROGRAMS = (*ORIGINAL_PROGRAMS, "management.py")
PROGRAMS = (*LEGACY_PROGRAMS, "phase.py")
LEGACY_IDS = frozenset((
    "full-a full-b split-a split-b correction-01 correction-02 formal formal-r1 formal-r2 "
    "limited next profile profile-only serial-a serial-b serial-full-a serial-full-b serial-real"
).split())
TIMING_INPUTS = (
    ("CollectorCopy", 43826, "0C8870451286024F8580E5C89B47DC0EC7257F130873CE8FE106A44782A18278"),
    ("AssertionsCopy", 13163, "AFA82E807179DF852ECCB05D5A8C8F3919B9B1C4C9D981CFA0CD6F368FE824F4"),
)
CONTRACT = "PV2-serial-v1"
LIMITS = (256, 2097152, 65536)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest().upper()


def encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False,
                      allow_nan=False).encode("utf8")


def plain(path, directory=False):
    require(path.is_absolute() and str(path) == os.path.abspath(path), "noncanonical path")
    for part in (*reversed(path.parents), path):
        info = part.lstat()
        require(not info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT, "reparse point")
        is_directory = directory or part != path
        require((stat.S_ISDIR if is_directory else stat.S_ISREG)(info.st_mode), "wrong file type")
    return info


def read(path):
    info = plain(path)
    require(0 < info.st_size <= 2**22 and info.st_nlink == 1, "file size or link")
    data = path.read_bytes()
    require(len(data) == info.st_size, "short read")
    return data


def store(path, data):
    plain(path.parent, True)
    with path.open("xb") as stream:
        require(stream.write(data) == len(data), "short write")
        stream.flush()
        os.fsync(stream.fileno())
    require(read(path) == data, "readback failed")


def names(folder, expected):
    plain(folder, True)
    require({p.name for p in folder.iterdir()} == set(expected), "unexpected directory contents")


def counter():
    tick = ctypes.c_longlong()
    if not ctypes.windll.kernel32.QueryPerformanceCounter(ctypes.byref(tick)):
        raise ctypes.WinError()
    return tick.value


def parse(argv):
    cli = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    cli.add_argument("action", choices=("prepare", "review", "run", "audit", "timing"))
    for name in ("baseline", "id", "until", "sha256"):
        cli.add_argument("--" + name, required=name != "sha256")
    arg = cli.parse_args(argv)
    require(len(argv) == (7 if arg.action == "prepare" else 9), "one value per option required")
    if arg.action == "prepare":
        require(arg.sha256 is None, "prepare creates the digest")
    else:
        require(re.fullmatch("[0-9A-F]{64}", arg.sha256 or ""), "manifest SHA256")
    require(re.fullmatch("[a-z0-9]+(?:-[a-z0-9]+)*", arg.id) and len(arg.id) <= 124
            and not os.path.isreserved(arg.id) and arg.id not in LEGACY_IDS, "invalid or reused id")
    require(re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}[+-][0-9]{2}:[0-9]{2}",
                         arg.until), "ISO seconds and offset required")
    stop = datetime.fromisoformat(arg.until)
    require(stop.isoformat() == arg.until, "noncanonical deadline")
    arg.epoch = stop.timestamp()
    if arg.action not in ("audit", "timing"):
        require(time.time() < arg.epoch, "expired deadline")
    require(arg.baseline == str(Path.cwd() / "tasks" / "PSSA-PIPELINE-V2-001"), "original baseline required")
    return arg


def restore(baseline):
    manifest = baseline / "stage3" / "formal-r2" / "manifest.json"
    raw = read(manifest)
    require(digest(raw) == bindings.BASE_SHA, "unapproved baseline")
    cfg = json.loads(raw)
    require(cfg["cwd"] == str(Path.cwd()) and sys.executable in cfg["pins"], "baseline environment")
    for path in (Path(sys.executable), Path(cfg["host"])):
        require(digest(read(path)) == cfg["pins"][str(path)]["sha256"], "host drift")

    ledger = PRESERVED / "inventory.json"
    raw = read(ledger)
    require(digest(raw) == INVENTORY, "invalid inventory")
    entries = {entry["path"]: entry for entry in json.loads(raw)["files"]}
    tokens = {b"@@PWSH_WIN@@": str(Path(cfg["host"]).parent).encode(),
              b"@@PYTHON_WIN@@": str(Path(sys.executable).parent).encode()}
    sources, pins = {}, [manifest, ledger]
    for key in (*render.SOURCES, bindings.TEMPLATE):
        path = PRESERVED / "snapshot" / key
        row = entries[key]
        data = read(path)
        require(row["public"] == dict(bytes=len(data), sha256=digest(data)), "public snapshot drift")
        for name, count in row["tokens"].items():
            token = name.encode()
            require(token in tokens and data.count(token) == count, "unapproved placeholder")
            data = data.replace(token, tokens[token])
        require(b"@@" not in data and row["source"] == dict(bytes=len(data), sha256=digest(data)),
                "source restoration failed")
        pins.append(path)
        sources[key] = data
    return sources, pins


def generate(arg, root):
    baseline = Path(arg.baseline)
    sources, pins = restore(baseline)
    programs = {TOOLS / name: read(TOOLS / name) for name in PROGRAMS}
    original = sources.pop(bindings.TEMPLATE)
    files = render.render(sources, baseline, arg.id, arg.until)
    script = "runtime/Invoke-Serial.ps1"
    files[script] = phase.instrument(files[script], baseline.parent.parent, arg.id)
    files["runtime/supervise.py"] = programs[TOOLS / "supervise.py"]
    files["runtime/phase.py"] = programs[TOOLS / "phase.py"]
    extra = [*pins, *programs, *(root / name for name in sorted(files)),
             root / "runtime/reference.py", root / "runtime/official.py", root / "request.json"]
    files.update(bindings.generate(original, baseline, arg.id, extra))
    official = "runtime/official.py"
    files[official] = phase.instrument_official(files[official])
    request = dict(baseline=str(baseline), id=arg.id, until=arg.until, root=str(root),
                   checkout=str(TOOLS.parents[1]), inventory=INVENTORY, reference=bindings.BASE_SHA,
                   programs={p.name: digest(data) for p, data in programs.items()},
                   generated={name: digest(data) for name, data in files.items()})
    files["request.json"] = encode(request)
    return files


def reserve(root, files):
    plain(root.parent.parent, True)
    root.parent.mkdir(exist_ok=True)
    plain(root.parent, True)
    root.mkdir()
    plain(root, True)
    for name in ("runtime", "stage3-next", "stage3"):
        (root / name).mkdir()
    for name, data in files.items():
        store(root / name, data)


def check(root, files, arg):
    audit = arg.action == "audit"
    expected = {"request.json", "stage3-next", "runtime", "stage3"}
    if audit:
        expected.update(("claim.json", "finish.json", "saved.json", "observed.json"))
    names(root, expected)
    for folder in ("runtime", "stage3-next"):
        allowed = {Path(k).name for k in files if Path(k).parent == Path(folder)}
        if audit and folder == "runtime":
            allowed.add("terminal.json")
        names(root / folder, allowed)
    for name, data in files.items():
        require(read(root / name) == data, "changed request or runtime")
    stage = root / "stage3"
    if arg.action == "prepare":
        names(stage, set())
        return
    names(stage, {arg.id})
    area = stage / arg.id
    if not audit:
        names(area, {"manifest.json"})
    require(digest(read(area / "manifest.json")) == arg.sha256, "manifest digest mismatch")


def observe(root, arg, output, end):
    """Bind a successful supervisor exit to the exact packet reproduced by audit."""
    claim = json.loads(read(root / "claim.json"))
    start = claim["start"]
    require(type(start) is int and start > 0 and
            encode(claim) == encode(dict(start=start, manifest=arg.sha256, runId="PV2-" + arg.id)),
            "invalid claim")
    manifest = read(root / "stage3" / arg.id / "manifest.json")
    require(digest(manifest) == arg.sha256, "manifest changed during supervision")
    hz = json.loads(manifest)["frequency"]
    packet = json.loads(output)
    seal = read(root / "saved.json")
    saved = json.loads(seal)["afterSave"]
    require(type(saved) is int and type(end) is int and type(hz) is int and hz > 0 and
            start <= saved <= end < start + 30 * hz, "supervisor exit deadline")
    expected = dict(runId=claim["runId"], manifest=arg.sha256, accepted=True, afterSave=saved,
                    elapsedMs=(saved-start)*1000/hz, terminal=packet["terminal"],
                    evidence=dict(path=str(root / "saved.json"), length=len(seal), sha256=digest(seal)))
    require(output == encode(expected) + b"\n", "unexpected supervisor receipt")
    return encode(dict(claim=digest(encode(claim)), exit=0, end=end, receipt=digest(output)))


def dispatch(root, arg, command):
    if arg.action in ("prepare", "review"):
        return subprocess.run(command, check=False).returncode
    result = subprocess.run(command, check=False, capture_output=True)
    if result.returncode in (4, 5):
        return result.returncode
    if result.returncode or result.stderr:
        sys.stderr.buffer.write(result.stderr or result.stdout)
        return result.returncode or 2
    path = root / "observed.json"
    if arg.action == "run":
        end = counter()
        require(time.time() < arg.epoch, "deadline after supervisor exit")
        store(path, observe(root, arg, result.stdout, end))
    else:
        raw = read(path)
        require(raw == observe(root, arg, result.stdout, json.loads(raw)["end"]), "observer drift")
    sys.stdout.buffer.write(result.stdout)
    return 0


def _file_ref(path, data):
    return dict(path=str(path), length=len(data), sha256=digest(data))


def _positive(tick):
    return type(tick) is int and tick > 0


def _json(data):
    def object_from(pairs):
        obj = dict(pairs)
        require(len(obj) == len(pairs), "duplicate JSON key")
        return obj

    def invalid_constant(_):
        raise ValueError("invalid JSON constant")

    doc = json.loads(data.decode("utf8"), object_pairs_hook=object_from, parse_constant=invalid_constant)
    require(type(doc) is dict, "expected JSON object")
    return doc


def _optional_doc(path):
    try:
        data = read(path)
    except FileNotFoundError:
        return None, None
    return _json(data), _file_ref(path, data)


def _analysis_argv(root, manifest, host, sha, case, start, batch):
    return [host, "-NoLogo", "-NoProfile", "-NonInteractive", "-File",
            str(root / "runtime" / "Invoke-Serial.ps1"), "-Manifest", str(manifest),
            "-Digest", sha, "-CaseId", case, "-Mode", "Base", "-InputTick", str(start), "-BatchTick",
            str(batch), "-RecordLimit", str(LIMITS[0]), "-RawLimit", str(LIMITS[1]), "-FailureLimit", str(LIMITS[2])]


def _hash(value):
    return type(value) is str and re.fullmatch("[0-9A-F]{64}", value) is not None


def _timing_binding(root, area, arg):
    require(root == Path.cwd() / "target" / "pssa-runs" / arg.id, "unexpected reservation")
    manifest_path = area / "manifest.json"
    data = read(manifest_path)
    require(digest(data) == arg.sha256, "manifest SHA256")
    manifest = _json(data)
    host = manifest["host"]
    require(type(host) is str and Path(host).is_absolute() and Path(host).name == "pwsh.exe",
            "host binding")
    require(type(manifest["schemaVersion"]) is int and manifest["schemaVersion"] == 2 and
            manifest["contract"] == CONTRACT and manifest["runId"] == "PV2-" + arg.id and
            manifest["root"] == str(area) and manifest["cwd"] == str(Path.cwd()) and
            type(manifest["stopAt"]) in (int, float) and manifest["stopAt"] == arg.epoch and
            _positive(manifest["frequency"]) and manifest["modes"] == list(phase.MODES) and
            encode(manifest["limits"]) == encode(LIMITS) and
            manifest["argv"] == _analysis_argv(root, manifest_path, host, "SHA256", "id", "inputQPC", "batchQPC"),
            "manifest identity")
    require(type(manifest["inputs"]) is list and len(manifest["inputs"]) == len(TIMING_INPUTS), "input set")
    for item, (case, length, sha) in zip(manifest["inputs"], TIMING_INPUTS, strict=True):
        require(type(item) is dict and item["id"] == case and type(item["length"]) is int and
                item["length"] == length and item["sha256"] == sha, "input identity")
    path = root / "request.json"
    request_data = read(path)
    request = _json(request_data)
    pins = manifest["pins"]
    require(type(pins) is dict and encode(pins[str(path)]) == encode(dict(length=len(request_data),
            sha256=digest(request_data))), "request pin")
    fixed = dict(baseline=arg.baseline, id=arg.id, until=arg.until, root=str(root),
                 inventory=INVENTORY, reference=bindings.BASE_SHA)
    require(set(request) == set(fixed) | {"checkout", "programs", "generated"} and
            all(request[key] == value for key, value in fixed.items()), "request identity")
    checkout = Path(request["checkout"])
    require(checkout.is_absolute() and str(checkout) == os.path.abspath(checkout), "request checkout")
    programs, generated = request["programs"], request["generated"]
    require(type(programs) is dict and type(generated) is dict, "request files")
    script = checkout / "tools" / "pssa" / "phase.py"
    runtime = root / "runtime" / "phase.py"
    pinned_paths = {Path(name) for name in pins}
    management_pins = {checkout / "tools" / "pssa" / "management.py",
                       *(Path(host).parent / name for name in bindings.management.PINS)}
    legacy_layout = ((set(programs) == set(LEGACY_PROGRAMS) and len(pins) == 141) or
                     (set(programs) == set(ORIGINAL_PROGRAMS) and len(pins) == 138 and
                      pinned_paths.isdisjoint(management_pins)))
    legacy = (legacy_layout and "runtime/phase.py" not in generated and
              pinned_paths.isdisjoint((script, runtime)))
    require(legacy or (set(programs) == set(PROGRAMS) and len(pins) == 143 and
                       programs["phase.py"] == generated.get("runtime/phase.py")), "phase capability pin")
    expected = set(render._SOURCES.values()) | {"runtime/official.py", "runtime/reference.py", "runtime/supervise.py"}
    if not legacy:
        expected.add("runtime/phase.py")
    require(set(generated) == expected, "request generated file set")
    file_pins = [(checkout / "tools" / "pssa" / name, sha) for name, sha in programs.items()]
    file_pins.extend((root / name, sha) for name, sha in generated.items())
    for path, sha in file_pins:
        info = pins[str(path)]
        require(_hash(sha) and info["sha256"] == sha and _positive(info["length"]), "request file pin")
    return manifest, legacy


def _stop_timing(proc):
    code = proc["exit"]
    if type(code) is int and code == 4:
        raise PermissionError("recorded denial")
    if type(code) is int and code == 5:
        raise SystemExit(5)


def _reaped(proc, argv, lower, upper=None):
    _stop_timing(proc)
    start, end = proc["start"], proc["end"]
    require(type(proc["exit"]) is int and 0 <= proc["exit"] < 2**32 and proc["exit"] != 259 and
            proc["argv"] == argv and _positive(proc["pid"]) and proc["enrolled"] is True and
            type(proc["active"]) is int and proc["active"] == 0 and encode(proc["eof"]) == b"[true,true]" and
            type(proc["flags"]) is int and proc["flags"] == 8704 and
            type(proc["limit"]) is int and proc["limit"] == 512 * 1024**2 and
            _positive(proc["peak"]) and proc["peak"] <= proc["limit"] and
            proc["reason"] in (None, "deadline", "cancel", "output", "stderr", "protocol") and
            _positive(start) and _positive(end) and lower <= start < end and (upper is None or end <= upper),
            "unproved process recovery")
    return start, end


def _recovery(root, area, arg, cfg):
    runtime, run = root / "runtime", area / "run-01"
    run_id, sha, hz = cfg["runId"], arg.sha256, cfg["frequency"]

    def worker(script, *args):
        return [sys.executable, "-B", "-E", "-S", str(runtime / script), *args]

    claim, ref = _optional_doc(root / "claim.json")
    require(claim is not None and _positive(claim.get("start")) and
            claim == dict(start=claim["start"], runId=run_id, manifest=sha), "claim identity")
    finish, _ = _optional_doc(root / "finish.json")
    require(finish is not None, "missing finish record")
    proc = finish["process"]
    _stop_timing(proc)
    require(set(finish) == {"claim", "process", "afterReadback"} and
            encode(finish["claim"]) == encode(ref), "finish claim")
    lower, upper = _reaped(proc, worker("record.py", "record", sha), claim["start"])
    after = finish["afterReadback"]
    require(after is None or (_positive(after) and upper <= after < claim["start"] + 30 * hz and
            proc["exit"] == 0 and proc["reason"] is None), "finish clock")
    pids = {proc["pid"]}
    stopped = proc["reason"] in ("deadline", "cancel")

    def nested(document, argv, before=None, wrapped=False):
        nonlocal lower, upper, stopped
        if document is None:
            require(stopped, "missing recovery record")
            return
        process = document["process"] if wrapped else document
        _stop_timing(process)
        if wrapped:
            require(set(document) == {"start", "process"} and _positive(document["start"]) and
                    lower <= document["start"], "nested measurement clock")
            before = document["start"]
        lower, upper = _reaped(process, argv, lower if before is None else max(lower, before), upper)
        require(process["pid"] not in pids, "ambiguous process")
        pids.add(process["pid"])
        stopped |= process["reason"] in ("deadline", "cancel")

    terminal, _ = _optional_doc(runtime / "terminal.json")
    nested(terminal, worker("report.py", sha), wrapped=True)
    launch, _ = _optional_doc(area / "launch.json")
    nested(launch, worker("official.py", "launch", sha), wrapped=True)
    reservation, _ = _optional_doc(area / "reserved.json")
    batch = None
    if reservation is not None:
        batch = reservation["batch"]
        require(_positive(batch) and lower <= batch < upper and
                encode(reservation) == encode(dict(runId=run_id, contract=CONTRACT, batch=batch,
                    manifest=sha, frequency=hz, child=worker("official.py", "child", sha, str(batch)),
                    verify=worker("official.py", "verify", sha, str(batch)))), "reservation identity")
    for name, mode in (("witness.json", "verify"), ("outer.json", "child")):
        document, _ = _optional_doc(area / name)
        if document is not None:
            _stop_timing(document)
            require(batch is not None, "no reservation for process")
        nested(document, worker("official.py", mode, sha, str(batch)), before=batch)

    journals, refs, slots, input_lowers = {}, [], {}, {}
    input_lower = lower
    for item in cfg["inputs"]:
        case = item["id"]
        input_lowers[case] = input_lower
        journal, link = _optional_doc(run / (case + ".process.json"))
        if journal is not None:
            process = journal["process"]
            _stop_timing(process)
            require(set(journal) == {"process", "events"} and type(journal["events"]) is list and
                    batch is not None, "input process identity")
            argv = process["argv"]
            require(type(argv) is list and len(argv) == 24 and type(argv[15]) is str and
                    re.fullmatch("[1-9][0-9]{0,18}", argv[15]), "input process start argument")
            start = int(argv[15])
            require(input_lower <= start and phase.valid_clock(start, batch, hz), "input launch order")
            _, input_lower = _reaped(process, _analysis_argv(root, area / "manifest.json", cfg["host"], sha,
                                                             case, start, batch), start, upper)
            require(process["pid"] not in pids, "ambiguous input process")
            pids.add(process["pid"])
            journals[case] = (start, journal)
            refs.append(link)
        for mode in phase.MODES:
            slot = case + "-" + mode
            try:
                plain(run / slot, True)
            except FileNotFoundError:
                slots[slot] = False
            else:
                slots[slot] = True
        require(journal is None or slots[case + "-Base"], "unreserved input process")
        require(journal is not None or not slots[case + "-Base"] or stopped, "unproved input recovery")

    collection, _ = _optional_doc(run / "collection.json")
    not_run = set()
    if collection is not None:
        reserved = [slot for slot, exists in slots.items() if exists]
        absent = [slot for slot, exists in slots.items() if not exists]
        require(batch is not None and encode(collection.get("schemaVersion")) == b"2" and
                collection["contract"] == CONTRACT and collection["runId"] == run_id and
                collection["manifest"] == sha and encode(collection["start"]) == encode(batch) and
                encode(collection["processes"]) == encode(refs) and collection["planned"] == list(slots) and
                collection["reserved"] == reserved and collection["notRun"] == absent, "collection identity")
        if collection["accepted"] is False and collection["complete"] is False:
            not_run.update(case for case, _, _ in TIMING_INPUTS
                           if all(case + "-" + mode in absent for mode in phase.MODES) and case not in journals)
    return input_lowers, upper, batch, journals, not_run, slots


_BAD_EVIDENCE = (ValueError, OSError, KeyError, TypeError, IndexError, AttributeError, OverflowError, RecursionError)


def _received_points(meta, meta_ref, bin_path, data, status, ticks, journal):
    if journal is None or not journal["events"]:
        edge = phase.PASS_ENDS[0]
        return ("corrupt", ticks[:edge]) if len(ticks) > edge else (status, ticks)
    proc, events = journal["process"], journal["events"]
    first, ready, remaining = 0, proc["start"], LIMITS
    try:
        payload = bytes.fromhex(proc["stdout"])
        require(payload.hex() == proc["stdout"] and len(payload) <= 131072 and len(events) <= len(phase.MODES),
                "phase receipt framing")
        lines = payload.split(b"\n")
    except _BAD_EVIDENCE:
        return "corrupt", ()
    cutoff = min(meta["start"] + 9 * meta["frequency"], meta["batch"] + 30 * meta["frequency"])
    for i, (mode, end) in enumerate(zip(phase.MODES, phase.PASS_ENDS, strict=True)):
        if i >= len(events):
            return ("corrupt", ticks[:end]) if len(ticks) > end else (status, ticks)
        event = events[i]
        try:
            require(len(ticks) >= end and i < len(lines) - 1 and b"\r" not in lines[i].removesuffix(b"\r"),
                    "incomplete phase receipt")
            proof = _json(lines[i])
            remaining = phase.receipt_budget(proof, meta, mode, proc["pid"], remaining)
            received, finished = event["received"], event["ready"]
            require(set(event) == {"mode", "phase", "proposed", "received", "ready"} and
                    event["mode"] == mode and _positive(received) and _positive(finished) and
                    ready <= ticks[first] <= ticks[end-1] <= received <= finished <= proc["end"] and
                    finished < cutoff and phase.matches_proof(ticks, proof, i) and
                    encode(event["phase"]) == encode(dict(metadata=meta_ref,
                        prefix=_file_ref(bin_path, data[:phase.prefix_length(i)]))), "phase receipt identity")
        except _BAD_EVIDENCE:
            return "corrupt", ticks[:first]
        if len(ticks) > end:
            try:
                require(all(x > 0 for x in remaining) and finished <= ticks[end], "late phase permit")
                next_mode = phase.MODES[i + 1]
                expected = "NEXT|{}|{}|{}|{}|{}|{}\n".format(proc["pid"], next_mode,
                                                             proof["resultSha256"], *remaining)
                require(type(proc["sent"]) is list and proc["sent"][i] == event["proposed"] == expected,
                        "unproved phase permit")
            except _BAD_EVIDENCE:
                return "corrupt", ticks[:end]
        first, ready = end, finished
    return status, ticks


def _input_timing(run, item, arg, cfg, recovery):
    input_lowers, upper, batch, journals, not_run, slots = recovery
    case = item["id"]
    lower = input_lowers[case]
    hz = cfg["frequency"]
    if batch is None:
        return "missing", (), None
    meta_path, bin_path = phase.paths(run, case)
    meta, meta_ref = _optional_doc(meta_path)
    if meta is not None:
        start = meta["start"]
        require(phase.valid_clock(start, batch, hz) and lower <= start < upper and
                encode(meta) == encode(phase.metadata(cfg["runId"], arg.sha256, item, start, batch, hz)),
                "phase metadata identity")
    else:
        start = None
    journal = None
    if case in journals:
        bound_start, journal = journals[case]
        require(start is None or start == bound_start, "phase origin differs from launch")
        lower, upper = journal["process"]["start"], journal["process"]["end"]
    try:
        data = phase.read_series(bin_path, plain)
    except FileNotFoundError:
        return ("notRun" if case in not_run and meta is None else "missing"), (), None
    if not data:
        return "missing", (), None
    require(meta is not None and slots[case + "-Base"] and case not in not_run, "unbound phase series")
    status, ticks = phase.decode(data, start, batch, hz)
    for index, tick in enumerate(ticks):
        if not lower <= tick <= upper:
            status, ticks = "corrupt", ticks[:index]
            break
    status, ticks = _received_points(meta, meta_ref, bin_path, data, status, ticks, journal)
    return status, ticks, start


def _timing_row(case, status, ticks, start, hz):
    points = []
    previous = None
    for i, tick in enumerate(ticks):
        points.append(dict(id=i+1, label=phase.LABELS[i], elapsedMs=(tick-start)*1000/hz,
                           deltaMs=None if previous is None else (tick-previous)*1000/hz))
        previous = tick
    count, total = len(points), len(phase.LABELS)
    return dict(caseId=case, status=status, count=count, points=points,
                last=points[-1]["label"] if points else None,
                unobserved=dict(fromId=count+1, toId=total) if count < total else None,
                note="破損前の観測" if status == "corrupt" and count else None)


def timing(root: Path, arg) -> int:
    """Describe saved observations only after proving the run's tree was reaped."""
    def emit(rows, reason=None):
        doc = dict(formalVerdict=None, reason=reason, inputs=rows,
                   note="計測・保存費用を含む。最後の記録点から停止命令位置や原因は確定できない。正式判定は別途audit・独立Post。")
        sys.stdout.buffer.write(encode(doc) + b"\n")

    area = root / "stage3" / arg.id
    try:
        cfg, legacy = _timing_binding(root, area, arg)
        if legacy:
            emit([], "時刻記録なし")
            return 0
        recovery = _recovery(root, area, arg, cfg)
    except PermissionError:
        raise
    except _BAD_EVIDENCE:
        emit([], "回収不明")
        return 2
    results = []
    for item in cfg["inputs"]:
        try:
            status, ticks, start = _input_timing(area / "run-01", item, arg, cfg, recovery)
        except PermissionError:
            raise
        except _BAD_EVIDENCE:
            status, ticks, start = "corrupt", (), None
        results.append(_timing_row(item["id"], status, ticks, start, cfg["frequency"]))
    emit(results)
    return 2 if any(row["status"] == "corrupt" for row in results) else 0


def main(argv):
    require(sys.platform == "win32" and sys.version_info[:3] == (3, 14, 3)
            and sys.flags.dont_write_bytecode and sys.flags.ignore_environment and sys.flags.no_site,
            "requires pinned Python with -B -E -S")
    start = None if argv[:1] == ["timing"] else counter()
    arg = parse(argv)
    root = Path.cwd() / "target" / "pssa-runs" / arg.id
    if arg.action == "timing":
        return timing(root, arg)
    files = generate(arg, root)
    if arg.action == "prepare":
        reserve(root, files)
    check(root, files, arg)
    if arg.action == "run":
        require(time.time() + 31 < arg.epoch, "insufficient time")
        store(root / "claim.json", encode(dict(start=start, manifest=arg.sha256, runId="PV2-" + arg.id)))
    program = "official.py" if arg.action in ("prepare", "review") else "supervise.py"
    command = [sys.executable, "-B", "-E", "-S", str(root / "runtime" / program), arg.action]
    if arg.sha256:
        command.append(arg.sha256)
    return dispatch(root, arg, command)


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except PermissionError:
        sys.exit(4)
    except (ValueError, OSError) as exc:
        print(exc, file=sys.stderr)
        sys.exit(2)
