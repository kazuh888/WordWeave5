"""Isolated comparison only. No production completion token or adoption decision."""
import sys
import time
from pathlib import Path

HERE = Path(__file__).absolute().parent
ORIGIN = HERE.parent / "stage3-next"
STAGE = HERE.parent / "stage3"
PREV = STAGE / "next" / "manifest.json"
PREV_SHA = "3A36F7864CAD6C5D2954F0D8101CCA61F061D00B68C87B190C6909929AAC4415"
FIXTURES = {"a": "CB5F0BF7475A8A344A08559043E75BD022FC1D89504E64289DFE91852E4DC63C",
            "b": "78B2249969AD675F55633F0A11CBAD4E160331A8E8000E9CCB251ED903C4EE5E"}
SETS = ("serial-a", "serial-full-a", "serial-b", "serial-full-b", "serial-real")
LOCAL = ("serial.py derive_job.py job_serial.py derive_ps.py Invoke-Serial.ps1 "
         "test_serial.py preflight.py plan.md spec.md design.md tests.md preflight.md launch.md").split()
try:
    sys.path.insert(0, str(ORIGIN))
    import gate as g
    from policy import require
    import job_serial
    import derive_job
except PermissionError:
    sys.exit(4)


def manifest(key):
    require(key in SETS, "wrong comparison")
    return STAGE / key / "manifest.json"


def command(key, sha, case, start, batch):
    first = "Full" if key.startswith("serial-full-") else "Base"
    args = g.command(manifest(key), sha, case, first, start, batch, g.LIMITS)
    require(args[5] == str(ORIGIN / "Invoke-Analysis.ps1"), "child shape")
    args[5] = str(HERE / "Invoke-Serial.ps1")
    return args


def binding(key):
    folder = manifest(key).parent
    g.plain(folder, True)
    cfg = g.verify_binding(PREV, PREV_SHA)
    pins = cfg["pins"]
    seen, cache = set(), set()
    for path in pins:
        st = g.plain(Path(path), cache=cache)
        seen.add((st.st_dev, st.st_ino))
    for path in (PREV, *(HERE / p for p in LOCAL)):
        require(str(path) not in pins, "pin collision")
        pins[str(path)] = g.pin(path, seen, cache)
    require(g.load_file(HERE / "job_serial.py") == derive_job.derive(), "job derivative")
    fixtures = {}
    for name, digest in FIXTURES.items():
        path = HERE.parent / "stage2" / ("split-" + name) / "manifest.json"
        data = g.load_file(path)
        require(g.digest(data) == digest, "fixture manifest")
        src = g.decode(data)
        g.exact({p: pins[p] for p in src["pins"]}, src["pins"], "fixture dependencies")
        if str(path) not in pins:
            pins[str(path)] = g.pin(path, seen, cache)
        item, = src["inputs"]
        p = Path(item["path"])
        g.exact(item, dict(id=name, **g.ref(p, g.read_bound_input(p, seen, cache))), "fixture drift")
        g.exact(src["settingsAbsent"], g.check_settings([item]), "fixture settings")
        fixtures[name] = item
    inputs = cfg["inputs"] if key == "serial-real" else [fixtures[key[-1]]]
    modes = ["Full"] if key.startswith("serial-full-") else list(g.SPLIT)
    cfg.update(root=str(folder), runId="PV2-" + key, modes=modes, inputs=inputs,
               settingsAbsent=g.check_settings(inputs), authority="Serial comparison only, never formal acceptance",
               argv=command(key, "SHA256", "id", "inputQPC", "batchQPC"))
    return cfg


def bound(key, sha):
    data = g.load_file(manifest(key))
    require(g.digest(data) == sha and g.encode(binding(key)) == data, "comparison manifest drift")
    return g.decode(data)


def receipt(cfg, item, mode, pid, begin, until, line, remaining):
    require(line.count(b"\n") == 1 and line.endswith(b"\n") and
            b"\r" not in line.removesuffix(b"\r\n") and len(line) <= 131072, "receipt framing")
    proof = g.decode(line)
    times = g.intervals(dict(start=begin, end=until), proof)
    require(times[0] <= times[1] <= proof["afterSaveTick"] <= until, "pass clock")
    slot = Path(cfg["root"]) / "run-01" / (item["id"] + "-" + mode)
    g.plain(slot, True)
    require({p.name for p in slot.iterdir()} == {"raw.json", "result.json"}, "pass files")
    raw_path = slot / "raw.json"
    raw = g.load_file(raw_path, remaining[1])
    result = g.load_file(slot / "result.json", g.LIMITS[1] + g.LIMITS[2])
    for label, blob in (("result", result), ("raw", raw)):
        g.exact(proof[label + "Length"], len(blob), "length")
        g.exact(proof[label + "Sha256"], g.digest(blob), "digest")
    x, y = g.decode(raw), g.decode(result)
    g.exact(y["rawFile"], g.ref(raw_path, raw), "raw reference")
    spec = dict(item, runId=cfg["runId"], pid=pid, modulePath=str(Path(cfg["module"]).with_suffix(".psm1")))
    rows = g.validate_pass(spec, mode, x, y, {k: v for k, v in proof.items() if k != "ticks"}, remaining)
    g.expected_fixture(item["id"], mode, rows)
    origins = [dict(id=item["id"], mode=mode, seq=r["seq"]) for r in x["records"] if r["kind"] == "Diagnostic"]
    left = (remaining[0]-len(x["records"]), remaining[1]-len(raw), remaining[2])
    return proof, rows, origins, left


def permission(pid, next_mode, proof, left):
    require(all(g.positive(x) for x in left) and next_mode in ("Help", "Reserved"), "no permission")
    require(g.valid_hash(proof["resultSha256"]), "missing result")
    return "NEXT|{}|{}|{}|{}|{}|{}\n".format(pid, next_mode, proof["resultSha256"], *left).encode("ascii")


def collect(key, sha, cfg, item, batch, started, replay=None):
    modes = cfg["modes"]
    path = Path(cfg["root"]) / "run-01"
    saved = path / (item["id"] + ".process.json")
    args = command(key, sha, item["id"], started, batch)
    cutoff = min(started + 9*g.HZ, batch + 30*g.HZ)
    passes, receipts, origins, acks = {}, [], [], []
    remaining = g.LIMITS

    def receive(pid, launch, line):
        nonlocal remaining
        idx = len(receipts)
        require(idx < len(modes) and started <= launch < cutoff, "extra receipt or late launch")
        mode = modes[idx]
        before = launch if not idx else acks[-1]["ready"]
        until = g.TICK() if replay is None else replay["events"][idx]["received"]
        require(before <= until < cutoff, "late receipt")
        proof, rows, sources, left = receipt(cfg, item, mode, pid, before, until, line, remaining)
        if replay is None:
            bound(key, sha)
            g.check_time(batch, started)
        answer = None
        if idx + 1 < len(modes):
            next_mode = modes[idx+1]
            answer = permission(pid, next_mode, proof, left)
            if replay is None:
                create_slot(next_mode)
        ready = g.TICK() if replay is None else replay["events"][idx]["ready"]
        require(until <= ready < cutoff, "late verification")
        passes[mode] = rows
        origins.extend(sources)
        receipts.append(proof)
        acks.append(dict(mode=mode, received=until, ready=ready,
                         proposed=answer.decode("ascii") if answer is not None else None))
        remaining = left
        return answer

    def create_slot(mode):
        slot = path / (item["id"] + "-" + mode)
        slot.mkdir()
        g.plain(slot, True)

    if replay is None:
        bound(key, sha)
        create_slot(modes[0])
        g.check_time(batch, started)
        proc = job_serial.run(args, str(g.APP), cutoff, cap=131072, receive=receive)
        if proc["exit"] == 4:
            raise PermissionError("child denial")
        for k in ("stdout", "stderr"):
            proc[k] = proc[k].hex()
        g.store_new(saved, dict(process=proc, events=acks))
        g.check_time(batch, started)
    else:
        proc = replay["process"]
    payload = g.receipt_of(proc, args, started, cutoff)
    require(proc["protocolError"] is None and len(payload) <= 131072 and payload.endswith(b"\n")
            and payload.count(b"\n") == len(modes), "process response")
    lines = [s + b"\n" for s in payload.split(b"\n")[:-1]]
    if replay is not None:
        for line in lines:
            receive(proc["pid"], proc["start"], line)
    require(len(receipts) == len(modes) and list(passes) == modes and
            acks[-1]["ready"] <= proc["end"], "missing pass")
    g.exact([g.decode(line) for line in lines], receipts, "pipe receipts")
    g.exact(proc["sent"], [a["proposed"] for a in acks[:-1]], "actual permits")
    evidence = g.load_file(saved)
    require(g.encode(dict(process=proc, events=acks)) == evidence, "process evidence drift")
    rows = passes["Full"] if modes == ["Full"] else g.policy.merge(item["path"], passes)
    g.expected_fixture(item["id"], "Full", rows)
    require(len(origins) == len(rows), "one-to-one diagnostics")
    return dict(id=item["id"], runId=cfg["runId"], manifest=sha, start=started, batch=batch,
                process=g.ref(saved, evidence), pid=proc["pid"], receipts=receipts, sources=origins,
                rows=rows, remaining=list(remaining), occurrences=g.LIMITS[0]-remaining[0],
                rawBytes=g.LIMITS[1]-remaining[1], diagnostics=len(rows), postBindings=True)


def planned(cfg):
    return [item["id"] + "-" + mode for item in cfg["inputs"] for mode in cfg["modes"]]


def file_ref(path):
    return g.ref(path, g.load_file(path, 2**25))


def read(path):
    return g.decode(g.load_file(path, 2**25))


def outer_argv(key, sha, batch):
    return [str(g.PY), "-B", "-E", "-S", str(HERE / "serial.py"), "child", key, sha, str(batch)]


def prior_summary(key):
    if key == SETS[0]:
        return None
    prior = SETS[SETS.index(key) - 1]
    folder = manifest(prior).parent
    evidence = read(folder / "comparison.json")
    require(evidence["key"] == prior and evidence["comparisonOnly"] is True, "prior comparison missing")
    for name, path in (("outer", folder / "outer.json"), ("collection", folder / "run-01" / "collection.json"),
                       ("manifest", manifest(prior))):
        g.exact(evidence[name], file_ref(path), "prior reference")
    return file_ref(folder / "comparison.json")


def comparison(key, cfg, reports):
    different = None
    if key.startswith("serial-full-"):
        pair = "serial-" + key[-1]
        split = manifest(pair).parent / "run-01"
        report = split / (key[-1] + ".json")
        proof = read(split / "collection.json")
        g.exact(proof["inputs"][0]["file"], file_ref(report), "prior input report")
        ref = read(report)
        require(ref["manifest"] == file_ref(manifest(pair))["sha256"] and
                ref["id"] == reports[0]["id"] and ref["runId"] == "PV2-" + pair, "prior input identity")
        require(g.policy.multiset(ref["rows"]) == g.policy.multiset(reports[0]["rows"]), "Full difference")
        different = file_ref(report)
    count = sum(len(rep["rows"]) for rep in reports)
    require(len(reports) == len(cfg["inputs"]) and count == (4 if key.endswith("-b") else 0), "unexpected diagnostics")
    return dict(diagnostics=count, diagnosticFree=count == 0, comparedTo=different)


def controller(key, sha, batch):
    folder = manifest(key).parent
    path = folder / "run-01"
    g.check_time(batch)
    cfg = bound(key, sha)
    g.exact(read(folder / "reserved.json"), dict(sha=sha, batch=batch, prior=prior_summary(key)), "reservation")
    require({p.name for p in folder.iterdir()} == {"manifest.json", "reserved.json"}, "used output")
    path.mkdir()
    g.plain(path, True)
    result = dict(runId=cfg["runId"], comparisonOnly=True, manifest=sha, batch=batch,
                  planned=planned(cfg), inputs=[], complete=False)
    reports = []
    try:
        for item in cfg["inputs"]:
            started = g.TICK()
            g.check_time(batch, started)
            summary = collect(key, sha, cfg, item, batch, started)
            bound(key, sha)
            finish = g.TICK()
            g.deadline(g.ms(started, finish), 0, g.ms(batch, finish))
            summary["workEnd"] = finish
            written = g.store_new(path / (item["id"] + ".json"), summary)
            end = g.TICK()
            g.deadline(g.ms(started, finish), g.ms(started, end), g.ms(batch, end))
            result["inputs"].append(dict(file=written, saved=end))
            reports.append(summary)
            require(key != "serial-real" or not summary["rows"], "real diagnostic")
        result.update(comparison(key, cfg, reports))
        g.check_time(batch)
        result["complete"] = True
    except PermissionError:
        raise
    except Exception as exc:
        result["failure"] = dict(type=type(exc).__name__, message=str(exc)[:512])
        result["observedSlots"] = sorted(p.name for p in path.iterdir() if p.name in planned(cfg))
        g.store_new(path / "collection.json", result)
        return 2
    written = g.store_new(path / "collection.json", result)
    g.check_time(batch)
    print(g.encode(dict(comparisonOnly=True, collection=written)).decode("utf8"))
    return 0


def examine(key, sha, cfg, batch, proc):
    folder = manifest(key).parent
    path = folder / "run-01"
    out = g.receipt_of(proc, outer_argv(key, sha, batch), batch, batch + 30*g.HZ)
    require(out.endswith(b"\n") and out.count(b"\n") == 1, "controller lines")
    g.exact(g.decode(out), dict(comparisonOnly=True, collection=file_ref(path / "collection.json")), "controller receipt")
    data = read(path / "collection.json")
    require(len(data["inputs"]) == len(cfg["inputs"]), "input count")
    reports, records = [], []
    previous = proc["start"]
    files = {"collection.json", *planned(cfg)}
    for item, link in zip(cfg["inputs"], data["inputs"], strict=True):
        name = item["id"]
        p = path / (name + ".json")
        log = path / (name + ".process.json")
        files.update({p.name, log.name})
        event = read(log)
        summary = read(p)
        started, finish, saved = summary["start"], summary["workEnd"], link["saved"]
        require(all(g.positive(t) for t in (started, finish, saved)) and
                previous <= started <= event["process"]["start"] < event["process"]["end"] <=
                finish <= saved <= proc["end"], "input times")
        g.deadline(g.ms(started, finish), g.ms(started, saved), g.ms(batch, saved))
        replay = collect(key, sha, cfg, item, batch, started, event)
        g.exact(summary, dict(replay, workEnd=finish), "input recomputation")
        reports.append(summary)
        records.append(dict(file=file_ref(p), saved=saved))
        previous = saved
    require(files == {p.name for p in path.iterdir()}, "input folder extras")
    g.exact(data, dict(runId=cfg["runId"], comparisonOnly=True, manifest=sha, batch=batch,
                       planned=planned(cfg), inputs=records, complete=True,
                       **comparison(key, cfg, reports)), "collection mismatch")
    return dict(comparisonOnly=True, key=key, diagnostics=data["diagnostics"], batch=batch,
                outer=file_ref(folder / "outer.json"), manifest=file_ref(manifest(key)),
                collection=file_ref(path / "collection.json"), previous=prior_summary(key))


def launch(key, sha):
    batch = g.TICK()
    require(time.time() + 30 < g.STOP_AT, "absolute deadline")
    cfg = bound(key, sha)
    folder = manifest(key).parent
    require({p.name for p in folder.iterdir()} == {"manifest.json"}, "reservation consumed")
    prior = prior_summary(key)
    g.store_new(folder / "reserved.json", dict(sha=sha, batch=batch, prior=prior))
    g.check_time(batch)
    proc = g.measured(outer_argv(key, sha, batch), batch + 30*g.HZ)
    if proc["exit"] == 4:
        raise PermissionError("controller denial")
    g.store_new(folder / "outer.json", proc)
    print(key, "controller", proc["exit"], "reason", proc["reason"], "active", proc["active"],
          "eof", proc["eof"], "stderr bytes", len(proc["stderr"]) // 2)
    result = examine(key, sha, cfg, batch, proc)
    bound(key, sha)
    g.check_time(batch)
    evidence = g.store_new(folder / "comparison.json", result)
    elapsed = g.ms(batch)
    g.deadline(0, 0, elapsed)
    print("Comparison only", key, "diagnostics", result["diagnostics"], "ms", elapsed, evidence["sha256"])


def main(args):
    if args == ["prepare"]:
        for key in SETS:
            manifest(key).parent.mkdir()
            cfg = binding(key)
            print(key, len(cfg["pins"]), g.store_new(manifest(key), cfg)["sha256"])
    elif len(args) == 3 and args[0] == "review":
        key, sha = args[1:]
        cfg = bound(key, sha)
        folder = manifest(key).parent
        if (folder / "comparison.json").is_file():
            proc = read(folder / "outer.json")
            batch = read(folder / "reserved.json")["batch"]
            g.exact(examine(key, sha, cfg, batch, proc), read(folder / "comparison.json"), "external evidence")
            print(key, "recomputed")
        else:
            require({p.name for p in folder.iterdir()} == {"manifest.json"}, "not unused")
            print(key, "unused", len(cfg["pins"]))
    elif len(args) == 3 and args[0] == "launch":
        launch(*args[1:])
    elif len(args) == 4 and args[0] == "child":
        return controller(args[1], args[2], int(args[3]))
    else:
        raise ValueError("unknown arguments")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except PermissionError:
        sys.exit(4)
