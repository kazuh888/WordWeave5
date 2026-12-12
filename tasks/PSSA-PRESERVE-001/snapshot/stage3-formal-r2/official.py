"""Formal PV2 gate for the approved pair. One invocation of launch per reservation."""
import sys
import time
from pathlib import Path

HERE = Path(__file__).absolute().parent
SERIAL = HERE.parent / "stage3-serial"
AREA = HERE.parent / "stage3" / "formal-r2"
PREVIOUS = AREA.parent / "serial-real" / "manifest.json"
PREVIOUS_SHA = "3A3624F2CB0D5261823B3BC58DD06E20BBB215113F336339DBE754F65D95FC69"
SOURCE_SHA = "DB077C8440D1455C648B2747B646503B7213E4FCCC2673132CA27CAB0E1CE706"
MANIFEST = AREA / "manifest.json"
RUN = AREA / "run-01"
KEY, ID, CONTRACT = "formal-r2", "PV2-formal-r2", "PV2-serial-v1"
INPUTS = ["CollectorCopy", "AssertionsCopy"]
LOCAL = ("official.py report.py derive.py Invoke-Serial.ps1 plan.md scan.py derive_scan.py test_scan.py "
         "tests.md test_formal.py test_chain.py launch.md").split()
try:
    sys.path.insert(0, str(SERIAL))
    import serial as source
    import scan
    from serial import g, job_serial, require, receipt, permission, read, file_ref, planned
except PermissionError:
    sys.exit(4)


def command(key, sha, case, start, batch):
    require(key == KEY and case in INPUTS + ["id"], "child selection")
    args = g.command(MANIFEST, sha, case, "Base", start, batch, g.LIMITS)
    require(args[5] == str(g.ROOT / "Invoke-Analysis.ps1"), "analyzer command")
    args[5] = str(HERE / "Invoke-Serial.ps1")
    return args


def unchanged(cache, path, left, right):
    data = scan.load(cache, path)
    require(data.count(left) == 1 and data.count(right) == 1, "ambiguous source")
    return data.split(left, 1)[1].split(right, 1)[0]


def binding():
    seen, cache = set(), set()
    g.plain(AREA, True, cache=cache)
    cfg = scan.bound("serial-real", PREVIOUS_SHA, seen, cache)
    require(len(seen) == 90, "84 files and six separate inputs required")
    pins = cfg["pins"]
    require(len(pins) == 84 and pins[str(SERIAL / "serial.py")]["sha256"] == SOURCE_SHA,
            "serial candidate identity")
    for path in (PREVIOUS, *(HERE / p for p in LOCAL)):
        require(str(path) not in pins, "pin collision")
        pins[str(path)] = g.pin(path, seen, cache)
    src = unchanged(cache, SERIAL / "serial.py", b"\ndef collect(", b"\ndef planned(")
    dst = unchanged(cache, HERE / "official.py", b"\ndef collect(", b"\ndef check_terminal(")
    require(src.strip() == dst.strip(), "pass supervision changed")
    require([item["id"] for item in cfg["inputs"]] == INPUTS and
            cfg["modes"] == list(g.SPLIT) and cfg["schemaVersion"] == 2, "formal selection")
    cfg.update(runId=ID, root=str(AREA), contract=CONTRACT, authority="Formal fixed pair / independent Post required",
               argv=command(KEY, "SHA256", "id", "inputQPC", "batchQPC"))
    return cfg


def bound(key, sha):
    require(key == KEY and g.valid_hash(sha), "formal identity")
    raw = g.load_file(MANIFEST)
    require(g.digest(raw) == sha and raw == g.encode(binding()), "formal binding drift")
    return g.decode(raw)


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


def check_terminal(stdout, exitcode, accepted, elapsed_ms):
    require(type(stdout) is bytes and type(exitcode) is int and accepted is True, "terminal types")
    g.completion(stdout, exitcode, accepted, elapsed_ms)


def check_times(batch, before_save, verified_saved, final_saved, verified_exit, observed, frequency):
    ticks = [batch, before_save, verified_saved, final_saved, verified_exit, observed]
    require(g.positive(frequency) and frequency == g.HZ and all(g.positive(t) for t in ticks)
            and ticks == sorted(ticks) and observed - batch < 30*frequency, "terminal clock")


def packet_for(sha, verified_ref, final_ref, batch, after):
    return dict(runId=ID, contract=CONTRACT, accepted=True, matched=True, count=0,
                manifest=sha, verified=verified_ref, final=final_ref, batch=batch,
                frequency=g.HZ, afterFinal=after)


def check_packet(packet, sha, verified_ref, final_ref, batch, verified_saved, verified_exit):
    require(type(packet) is dict and g.valid_hash(sha) and g.positive(verified_exit)
            and g.positive(verified_saved) and g.positive(batch) and g.positive(packet.get("afterFinal")),
            "packet identity")
    for doc in (verified_ref, final_ref):
        require(type(doc) is dict and set(doc) == {"path", "length", "sha256"}
                and type(doc["path"]) is str and doc["path"] and g.positive(doc["length"])
                and g.valid_hash(doc["sha256"]), "artifact reference")
    after = packet["afterFinal"]
    check_times(batch, batch, verified_saved, after, verified_exit, verified_exit, g.HZ)
    g.exact(packet, packet_for(sha, verified_ref, final_ref, batch, after), "verification packet")


def worker_args(mode, sha, batch):
    return [str(g.PY), "-B", "-E", "-S", str(HERE / "official.py"), mode, sha, str(batch)]


def require_files(folder, expected):
    g.plain(folder, True)
    require({p.name for p in folder.iterdir()} == set(expected), "unexpected files in " + folder.name)


def reserved(sha, batch):
    return dict(runId=ID, contract=CONTRACT, batch=batch, manifest=sha, frequency=g.HZ,
                child=worker_args("child", sha, batch), verify=worker_args("verify", sha, batch))


def input_summary(cfg, item, sha, batch):
    started = g.TICK()
    g.check_time(batch, started)
    doc = collect(KEY, sha, cfg, item, batch, started)
    bound(KEY, sha)
    finish = g.TICK()
    g.deadline(g.ms(started, finish), 0, g.ms(batch, finish))
    doc["workEnd"] = finish
    ref = g.store_new(RUN / (item["id"] + ".json"), doc)
    saved = g.TICK()
    g.deadline(g.ms(started, finish), g.ms(started, saved), g.ms(batch, saved))
    return dict(file=ref, saved=saved), doc["diagnostics"]


def recompute(cfg, sha, batch, records, lower, upper):
    require(len(records) == 2, "incomplete input set")
    ordered = planned(cfg)
    require(len(set(ordered)) == len(ordered) == 6, "incomplete plan")
    files = set(ordered)
    identities, links, processes = set(), [], []
    previous = lower
    for item, record in zip(cfg["inputs"], records, strict=True):
        path = RUN / (item["id"] + ".json")
        log = RUN / (item["id"] + ".process.json")
        files.update((path.name, log.name))
        report, journal = read(path), read(log)
        proc = journal["process"]
        started, end, saved = report["start"], report["workEnd"], record["saved"]
        require(all(g.positive(v) for v in (started, end, saved, proc["start"], proc["end"])) and
                previous <= started <= proc["start"] < proc["end"] <= end <= saved <= upper, "input timeline")
        require(proc["pid"] not in identities, "ambiguous process")
        identities.add(proc["pid"])
        g.deadline(g.ms(started, end), g.ms(started, saved), g.ms(batch, saved))
        replay = collect(KEY, sha, cfg, item, batch, started, journal)
        g.exact(report, dict(replay, workEnd=end), "input summary")
        require(len(replay["receipts"]) == 3 and len(proc["sent"]) == 2 and replay["diagnostics"] == 0
                and replay["rows"] == [] and replay["sources"] == [], "diagnostic or missing permit")
        links.append(dict(file=file_ref(path), saved=saved))
        processes.append(file_ref(log))
        previous = saved
    g.exact(records, links, "input references")
    return dict(schemaVersion=2, contract=CONTRACT, runId=ID, manifest=sha, start=batch,
                inputs=links, count=0, planned=ordered, reserved=ordered, processes=processes,
                missing=[], notRun=[], firstFailure=None, failureEvidence=None, complete=True,
                accepted=True), files


def failure(cfg, sha, batch, links, count, exc):
    order = planned(cfg)
    names = {p.name for p in RUN.iterdir()}
    slots = [n for n in order if n in names]
    missing, outputs = [], {}
    for slot in slots:
        outputs[slot] = {}
        for name in ("raw.json", "result.json"):
            path = RUN / slot / name
            try:
                outputs[slot][name] = file_ref(path)
            except PermissionError:
                raise
            except (FileNotFoundError, ValueError):
                missing.append(slot + "/" + name)
    logs = [file_ref(RUN / (n + ".process.json")) for n in INPUTS if n + ".process.json" in names]
    return dict(schemaVersion=2, contract=CONTRACT, runId=ID, manifest=sha, start=batch, count=count,
                inputs=links, planned=order, reserved=slots, processes=logs, missing=missing,
                notRun=[x for x in order if x not in slots], complete=False, accepted=False,
                firstFailure=dict(type=type(exc).__name__, message=str(exc)[:512]), failureEvidence=outputs)


def controller(sha, batch):
    g.check_time(batch)
    cfg = bound(KEY, sha)
    require_files(AREA, ["manifest.json", "reserved.json"])
    g.exact(read(AREA / "reserved.json"), reserved(sha, batch), "reservation")
    RUN.mkdir()
    g.plain(RUN, True)
    links, count = [], 0
    try:
        for item in cfg["inputs"]:
            entry, diagnostics = input_summary(cfg, item, sha, batch)
            links.append(entry)
            count += diagnostics
            require(not diagnostics, "diagnostics in " + item["id"])
        bound(KEY, sha)
        doc, files = recompute(cfg, sha, batch, links, batch, g.TICK())
        require_files(RUN, files)
        g.check_time(batch)
    except PermissionError:
        raise
    except Exception as exc:
        g.check_time(batch)
        g.store_new(RUN / "collection.json", failure(cfg, sha, batch, links, count, exc))
        return 2
    g.store_new(RUN / "collection.json", doc)
    g.exact(read(RUN / "collection.json"), doc, "saved collection")
    require_files(RUN, files | {"collection.json"})
    g.check_time(batch)
    sys.stdout.buffer.write(g.COMPLETE)
    sys.stdout.buffer.flush()
    return 0


def outer(sha, batch, mode, filename):
    g.check_time(batch)
    proc = g.measured(worker_args(mode, sha, batch), batch + 30*g.HZ)
    if proc["exit"] == 4:
        raise PermissionError("denied")
    g.store_new(AREA / filename, proc)
    g.check_time(batch)
    return proc


def review_inner(cfg, sha, batch, inner):
    payload = g.receipt_of(inner, worker_args("child", sha, batch), batch, batch + 30*g.HZ)
    proof = read(RUN / "collection.json")
    check_terminal(payload, inner["exit"], proof["accepted"], g.ms(batch, inner["end"]))
    expected, files = recompute(cfg, sha, batch, proof["inputs"], inner["start"], inner["end"])
    g.exact(proof, expected, "collection replay")
    require_files(RUN, files | {"collection.json"})
    g.exact(inner, read(AREA / "outer.json"), "worker evidence")
    g.exact(read(AREA / "reserved.json"), reserved(sha, batch), "reservation drift")
    return dict(schemaVersion=2, contract=CONTRACT, runId=ID, manifest=sha,
                collection=file_ref(RUN / "collection.json"), parent=file_ref(AREA / "outer.json"),
                accepted=True, matched=True, count=0, batch=batch, frequency=g.HZ,
                attempts=6, permits=4, caseIds=INPUTS)


def emit(value):
    sys.stdout.buffer.write(g.encode(value) + b"\n")
    sys.stdout.buffer.flush()


def verify(sha, batch):
    cfg = bound(KEY, sha)
    g.check_time(batch)
    inner = outer(sha, batch, "child", "outer.json")
    confirmed = review_inner(cfg, sha, batch, inner)
    bound(KEY, sha)
    g.check_time(batch)
    stamp = g.TICK()
    verified = g.store_new(AREA / "verified.json", dict(confirmed, beforeSave=stamp))
    saved = g.TICK()
    g.check_time(batch)
    final = g.store_new(AREA / "final.json", dict(confirmed, beforeSave=stamp, verified=verified,
                                                afterVerified=saved))
    after = g.TICK()
    check_times(batch, stamp, saved, after, after, after, g.HZ)
    g.check_time(batch)
    emit(packet_for(sha, verified, final, batch, after))


def packet_from(proc, args, start, until):
    payload = g.receipt_of(proc, args, start, until)
    require(payload.endswith(b"\n") and payload.count(b"\n") == 1 and len(payload) <= 131072, "packet framing")
    obj = g.decode(payload)
    require(g.encode(obj) + b"\n" == payload, "noncanonical packet")
    return obj


def verify_witness(cfg, sha, batch, verifier, observed):
    packet = packet_from(verifier, worker_args("verify", sha, batch), batch, batch + 30*g.HZ)
    inner = read(AREA / "outer.json")
    confirmed = review_inner(cfg, sha, batch, inner)
    record = read(AREA / "verified.json")
    stamp = record["beforeSave"]
    g.exact(record, dict(confirmed, beforeSave=stamp), "verified contract")
    final = read(AREA / "final.json")
    saved = final["afterVerified"]
    verified_ref = file_ref(AREA / "verified.json")
    g.exact(final, dict(record, verified=verified_ref, afterVerified=saved), "after-save proof")
    check_packet(packet, sha, verified_ref, file_ref(AREA / "final.json"), batch, saved, verifier["end"])
    check_times(batch, stamp, saved, packet["afterFinal"], verifier["end"], observed, g.HZ)
    require(verifier["start"] <= inner["start"] and inner["end"] <= stamp, "worker nesting")
    return packet


def launch(sha):
    batch = g.TICK()
    require(time.time()+31 < g.STOP_AT, "absolute stop")
    cfg = bound(KEY, sha)
    require_files(AREA, ["manifest.json"])
    g.store_new(AREA / "reserved.json", reserved(sha, batch))
    verifier = outer(sha, batch, "verify", "witness.json")
    packet = verify_witness(cfg, sha, batch, verifier, g.TICK())
    bound(KEY, sha)
    g.exact(read(AREA / "witness.json"), verifier, "witness readback")
    witness = file_ref(AREA / "witness.json")
    after = g.TICK()
    g.check_time(batch)
    emit(dict(packet, witness=witness, afterWitness=after))


def launch_command(sha):
    return [str(g.PY), "-B", "-E", "-S", str(HERE / "official.py"), "launch", sha]


def review_run(sha, launch_log):
    cfg = bound(KEY, sha)
    require_files(AREA, {"manifest.json", "reserved.json", "run-01", "outer.json", "verified.json",
                         "final.json", "witness.json", "launch.json"})
    batch = read(AREA / "reserved.json")["batch"]
    require(g.positive(batch), "batch")
    proc = launch_log["process"]
    g.exact(launch_log, read(AREA / "launch.json"), "launch readback")
    require(g.positive(launch_log["start"]) and launch_log["start"] <= proc["start"] <= batch,
            "launch order")
    terminal = packet_from(proc, launch_command(sha), launch_log["start"], launch_log["start"] + 30*g.HZ)
    after = terminal["afterWitness"]
    require(g.positive(after) and after <= proc["end"], "witness timing")
    verifier = read(AREA / "witness.json")
    packet = verify_witness(cfg, sha, batch, verifier, after)
    g.exact(terminal, dict(packet, afterWitness=after, witness=file_ref(AREA / "witness.json")), "launch packet")
    g.deadline(0, 0, g.ms(batch, proc["end"]))
    return terminal


def main(args):
    if args == ["prepare"]:
        AREA.mkdir()
        cfg = binding()
        print(len(cfg["pins"]), g.store_new(MANIFEST, cfg)["sha256"])
    elif len(args) == 2 and args[0] == "review":
        sha = args[1]
        cfg = bound(KEY, sha)
        if {p.name for p in AREA.iterdir()} == {"manifest.json"}:
            print(ID, "unused", len(cfg["pins"]))
        else:
            terminal = review_run(sha, read(AREA / "launch.json"))
            print(ID, "recomputed", terminal["witness"]["sha256"])
    elif len(args) == 2 and args[0] == "launch":
        launch(args[1])
    elif len(args) == 3 and args[0] == "verify":
        verify(args[1], int(args[2]))
    elif len(args) == 3 and args[0] == "child":
        return controller(args[1], int(args[2]))
    else:
        raise ValueError("unexpected arguments")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except PermissionError:
        sys.exit(4)
