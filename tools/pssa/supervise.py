"""Run only from a verified reservation. Supervise the final receipt and its clock."""

import sys
try:
    import record as r
    from official import g, require, file_ref, read
except PermissionError:
    raise SystemExit(4)

ROOT = r.f.HERE.parent
CLAIM = ROOT / "claim.json"
FINISH = ROOT / "finish.json"
SAVED = ROOT / "saved.json"


def arguments():
    return [str(g.PY), "-B", "-E", "-S", str(r.f.HERE / "record.py"), "record", r.SHA]


def claimed():
    doc = read(CLAIM)
    start = doc["start"]
    require(g.positive(start), "start tick")
    g.exact(doc, dict(start=start, runId=r.f.ID, manifest=r.SHA), "claim identity")
    return start, file_ref(CLAIM)


def verify(start, ref, evidence):
    end = start + 30 * g.HZ
    finish = read(FINISH)
    g.keys(finish, "claim process afterReadback")
    g.exact(finish["claim"], ref, "claim reference")
    proc = finish["process"]
    require(type(proc["exit"]) is int and g.positive(proc["pid"]) and
            type(proc["active"]) is int and g.positive(proc["start"]) and g.positive(proc["end"]),
            "invalid record status")
    g.exact(proc["eof"], [True, True], "record pipes")
    packet = r.f.packet_from(proc, arguments(), start, end)
    g.exact(packet, evidence, "record exit packet")
    terminal = read(r.LOG)
    observed = finish["afterReadback"]
    seal = read(SAVED)
    saved = seal["afterSave"]
    g.exact(seal, dict(finish=file_ref(FINISH), afterSave=saved), "saved receipt")
    require(g.positive(observed) and g.positive(saved) and
            proc["start"] <= terminal["start"] <= terminal["process"]["end"] <=
            proc["end"] <= observed <= saved < end, "terminal order or deadline")
    return dict(runId=r.f.ID, manifest=r.SHA, accepted=True, afterSave=saved,
                elapsedMs=g.ms(start, saved), evidence=file_ref(SAVED), terminal=packet)


def audit():
    start, ref = claimed()
    return verify(start, ref, r.audit())


def run():
    start, ref = claimed()
    g.check_time(start)
    proc = g.measured(arguments(), start + 30 * g.HZ)
    if proc["exit"] == 4:
        raise PermissionError("record denied")
    if proc["exit"] or proc["reason"] or proc["stderr"]:
        g.store_new(FINISH, dict(claim=ref, process=proc, afterReadback=None))
        print("record failed", proc["exit"], proc["reason"], proc["active"], proc["eof"])
        return 2
    evidence = r.audit()
    g.check_time(start)
    saved = g.store_new(FINISH, dict(claim=ref, process=proc, afterReadback=g.TICK()))
    g.store_new(SAVED, dict(finish=saved, afterSave=g.TICK()))
    result = verify(start, ref, evidence)
    g.check_time(start)
    r.f.emit(result)
    return 0


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["run", r.SHA]:
            sys.exit(run())
        elif sys.argv[1:] == ["audit", r.SHA]:
            r.f.emit(audit())
        else:
            raise ValueError("unknown supervisor operation")
    except PermissionError:
        sys.exit(4)
