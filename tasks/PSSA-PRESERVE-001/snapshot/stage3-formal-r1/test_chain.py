"""Check orchestration in memory only. Never dispatch a real executable."""
from contextlib import redirect_stdout
from io import BytesIO, TextIOWrapper
from pathlib import Path
from unittest.mock import patch

import official as f
import report
from official import g, require

SHA = "A" * 64
CFG = dict(root=str(f.AREA), runId=f.ID, modes=list(g.SPLIT), module=r"C:\mock\Module.psd1",
           inputs=[dict(id=name, path="C:\\mock\\" + name + ".ps1", sha256="B"*64, length=123)
                   for name in f.INPUTS])


def trial(case):
    calls, sent = [], []
    virtual = {f.MANIFEST: b"synthetic"}
    pid = 100

    def put(path, obj):
        require(path not in virtual and path.is_relative_to(f.AREA), "unexpected write")
        data = g.encode(obj)
        virtual[path] = data
        return g.ref(path, data)

    def load(path, maximum=2**22):
        if path not in virtual:
            raise FileNotFoundError(path)
        value = virtual[path]
        require(0 < len(value) <= maximum, "length")
        return value

    def mkdir(path):
        require(path not in virtual and path.is_relative_to(f.AREA), "directory")
        virtual[path] = None

    def frame(args):
        nonlocal pid
        pid += 1
        return dict(pid=pid, argv=args, exit=0, active=0, reason=None, protocolError=None,
                    stderr=b"", stdout=b"", eof=[True, True], start=g.TICK(), enrolled=True,
                    flags=8704, limit=512 * 1024**2, peak=1024, sent=[])

    def fake_job(args, cwd, cutoff, *, cap, receive):
        proc = frame(args)
        name = args[11]
        item = next(x for x in CFG["inputs"] if x["id"] == name)
        records, budget, fail = g.LIMITS
        for mode in CFG["modes"]:
            calls.append((name, mode))
            slot = f.RUN / (name + "-" + mode)
            ticks = dict.fromkeys(("entry", "parser", "module", "loaded", "invoke", "post", "seal"), g.TICK())
            ids = dict(runId=f.ID, caseId=name, mode=mode, pid=proc["pid"])
            ctx = dict(**ids, sha256=item["sha256"], parameters=g.parameters(item["path"], mode),
                       parser=[], version="7.6.11", edition="Core", modulePath=r"C:\mock\Module.psm1",
                       moduleVersion="1.25.0", r2="NotApplicable", recordLimit=records,
                       rawLimit=budget, failureLimit=fail)
            common = dict(schemaVersion=2, context=ctx, targetPath=item["path"], links=[], missing=[])
            raw = put(slot / "raw.json", dict(common, records=[], overflow=False, truncation=False))
            flags = dict.fromkeys(g.FLAGS, True)
            counts = dict.fromkeys(g.COUNTS, 0)
            result = put(slot / "result.json", dict(common, gateCandidate=True, counts=counts, rawFile=raw,
                         primaryError=None, secondaryErrors=[], flags=dict(flags, savedWithinDeadline=False)))
            proof = dict(**ids, schemaVersion=2, flags=flags, counts=counts, resultSha256=result["sha256"],
                         resultLength=result["length"], rawLength=raw["length"], rawSha256=raw["sha256"],
                         ticks=ticks, afterSaveTick=g.TICK(), captureStatus="Complete", gateStatus="PASS",
                         primaryError=None, secondaryErrors=[], missing=[])
            if case == "digest" and len(calls) == 1:
                proof["rawSha256"] = "D"*64
            line = g.encode(proof) + b"\r\n"
            proc["stdout"] += line
            try:
                ack = receive(proc["pid"], proc["start"], line)
            except ValueError as exc:
                if case != "digest" or str(exc) != "digest":
                    raise
                proc.update(reason="protocol", protocolError="ValueError: digest", exit=2)
                break
            if ack is not None:
                proc["sent"].append(ack.decode("ascii"))
                sent.append(ack)
            budget -= raw["length"]
        if case == "exit" and len(calls) == 3:
            proc["exit"] = 2
        proc["end"] = g.TICK()
        return proc

    def fake_measured(args, cutoff):
        proc = frame(args)
        action = args[5]
        with TextIOWrapper(BytesIO(), encoding="utf8") as out, redirect_stdout(out):
            if action == "launch":
                f.launch(SHA)
            elif action == "verify":
                f.verify(SHA, int(args[-1]))
            elif action == "child":
                proc["exit"] = f.controller(SHA, int(args[-1]))
            else:
                raise ValueError("unexpected worker")
            content = out.buffer.getvalue()
            if case == "duplicate" and action == "child":
                content += content
            if case == "clock" and action == "verify":
                packet = g.decode(content)
                packet["afterFinal"] = packet["batch"] - 1
                content = g.encode(packet) + b"\n"
            if case == "stale" and action == "launch":
                packet = g.decode(content)
                packet["witness"]["length"] += 1
                content = g.encode(packet) + b"\n"
        proc.update(end=g.TICK(), stdout=content.hex(), stderr="")
        return proc

    def fake_bound(key, sha):
        require(key == f.KEY and sha == SHA, "test identity")
        return CFG

    actual_digest = g.digest
    def digest(blob):
        return SHA if blob == b"synthetic" else actual_digest(blob)

    with (patch.object(g, "load_file", load), patch.object(g, "plain", lambda *a: None),
          patch.object(g, "store_new", put), patch.object(g, "digest", digest),
          patch.object(Path, "mkdir", mkdir),
          patch.object(Path, "iterdir", lambda folder: iter(p for p in virtual if p.parent == folder)),
          patch.object(f, "bound", fake_bound), patch.object(g, "measured", fake_measured),
          patch.object(f.job_serial, "run", fake_job)):
        with TextIOWrapper(BytesIO(), encoding="utf8") as out, redirect_stdout(out):
            try:
                status = report.execute(SHA)
            except ValueError as exc:
                want = {"digest": "process exit or telemetry", "exit": "process exit or telemetry",
                        "duplicate": "no unique timely completion", "clock": "terminal clock", "stale": "launch packet"}
                require(case in want and str(exc) == want[case], "wrong rejection: " + str(exc))
                require(not out.buffer.getvalue(), "unexpected completion")
                if case in ("digest", "exit"):
                    fail = f.read(f.RUN / "collection.json")
                    require(not fail["accepted"] and not fail["complete"] and
                            len(fail["notRun"]) == (5 if case == "digest" else 3), "not-run status")
            else:
                require(case == "ok" and status == 0, "missing rejection")
                require(g.decode(out.buffer.getvalue())["accepted"] is True, "no report")
                f.review_run(SHA, f.read(f.AREA / "launch.json"))
        expected = {"digest": (1, 0), "exit": (3, 2)}.get(case, (6, 4))
        require((len(calls), len(sent)) == expected, "downstream execution")
        print(case, len(calls), len(sent))


if __name__ == "__main__":
    for name in ("ok", "digest", "exit", "duplicate", "clock", "stale"):
        trial(name)
