"""External audit of report.py's single terminal receipt and native exit."""
import sys
try:
    import official as f
    from official import g, require
except PermissionError:
    sys.exit(4)

SHA = "B4D615EAF72BCB716D244A1FD4DCABA9E79CB585F0B1EB6567EA40065ABA339E"
LOG = f.HERE / "terminal.json"


def arguments():
    return [str(g.PY), "-B", "-E", "-S", str(f.HERE / "report.py"), SHA]


def validate(terminal, last, start, end, launch_ref):
    require(type(terminal) is dict and g.positive(terminal.get("afterReadback")), "external clock")
    tick = terminal["afterReadback"]
    require(all(g.positive(t) for t in (start, last["afterWitness"], end)) and
            start <= last["batch"] <= last["afterWitness"] <= tick <= end and
            end-start < 30*g.HZ, "late or reversed verification")
    g.exact(terminal, dict(contract=f.CONTRACT, runId=f.ID, accepted=True, matched=True,
                           count=0, manifest=SHA, batch=last["batch"], frequency=g.HZ,
                           afterReadback=tick, elapsedMs=g.ms(last["batch"], tick),
                           launch=launch_ref, witness=last["witness"], verified=last["verified"],
                           final=last["final"]), "external identity or references")


def audit():
    log = f.read(LOG)
    g.keys(log, "start process")
    proc = log["process"]
    start = log["start"]
    require(g.positive(start), "audit start")
    terminal = f.packet_from(proc, arguments(), start, start+30*g.HZ)
    launch = f.read(f.AREA / "launch.json")
    last = f.review_run(SHA, launch)
    validate(terminal, last, launch["start"], proc["end"], f.file_ref(f.AREA / "launch.json"))
    require(proc["start"] <= launch["start"] and launch["process"]["end"] <= terminal["afterReadback"],
            "report lifetime")
    return dict(reportExit=proc["exit"], reportMs=g.ms(launch["start"], terminal["afterReadback"]),
                externalMs=g.ms(start, proc["end"]), evidence=f.file_ref(LOG), receipt=terminal)


def record():
    require(not any(p.name.casefold() == LOG.name.casefold() for p in f.HERE.iterdir()), "audit used")
    f.require_files(f.AREA, {"manifest.json"})
    f.bound(f.KEY, SHA)
    start = g.TICK()
    proc = g.measured(arguments(), start+30*g.HZ)
    if proc["exit"] == 4:
        raise PermissionError("report denial")
    g.store_new(LOG, dict(start=start, process=proc))
    if proc["exit"] != 0 or proc["reason"] or proc["stderr"]:
        print("report status", proc["exit"], proc["reason"], proc["active"], proc["eof"],
              "stderr bytes", len(proc["stderr"])//2)
        return 2
    evidence = audit()
    g.check_time(start)
    f.emit(evidence)
    return 0


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["record", SHA]:
            sys.exit(record())
        elif sys.argv[1:] == ["audit", SHA]:
            f.emit(audit())
        else:
            raise ValueError("unexpected audit request")
    except PermissionError:
        sys.exit(4)
