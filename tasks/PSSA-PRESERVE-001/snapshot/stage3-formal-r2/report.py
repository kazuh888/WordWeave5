"""Record the last stdout packet and native exit without rewriting its evidence."""
import sys
try:
    import official as f
    from official import g, require
except PermissionError:
    sys.exit(4)


def execute(sha):
    require(g.valid_hash(sha), "external manifest digest")
    start = g.TICK()
    f.require_files(f.AREA, {"manifest.json"})
    require(g.digest(g.load_file(f.MANIFEST)) == sha, "manifest changed")
    proc = g.measured(f.launch_command(sha), start+30*g.HZ)
    if proc["exit"] == 4:
        raise PermissionError("launch refused")
    record = dict(process=proc, start=start)
    ref = g.store_new(f.AREA / "launch.json", record)
    if proc["exit"] or proc["reason"] or proc["stderr"]:
        print("launch status", proc["exit"], proc["reason"], proc["active"], proc["eof"],
              "stderr bytes", len(proc["stderr"])//2)
        return 2
    terminal = f.review_run(sha, record)
    now = g.TICK()
    g.check_time(start)
    f.emit(dict(contract=f.CONTRACT, runId=f.ID, accepted=True, matched=True, count=0, manifest=sha,
                batch=terminal["batch"], frequency=g.HZ, afterReadback=now,
                elapsedMs=g.ms(terminal["batch"], now), launch=ref, witness=terminal["witness"],
                verified=terminal["verified"], final=terminal["final"]))
    return 0


if __name__ == "__main__":
    try:
        require(len(sys.argv) == 2, "external SHA256 required")
        sys.exit(execute(sys.argv[1]))
    except PermissionError:
        sys.exit(4)
