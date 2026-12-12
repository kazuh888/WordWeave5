"""One-shot benign Job controls. No analyzer imports."""
import json
from pathlib import Path
import subprocess
import sys
import time

from job import FLAGS, HZ, LIMIT, clock, run

PY = [sys.executable, "-B", "-S", "-E"]
HERE = Path(__file__).resolve()
WAIT = "import time;time.sleep(10)"


def check(status, reason, n, code):
    if (status["limit"] != LIMIT or status["flags"] != FLAGS or not status["enrolled"]
            or not 0 < status["peak"] <= LIMIT or status["active"] or not all(status["eof"])
            or status["reason"] != reason or status["exit"] != code or status["stderr"]
            or status["processes"] < n or status["peakActive"] < n):
        raise RuntimeError(str(status))
    return {k: v for k, v in status.items() if k not in ("argv", "stdout", "stderr")}


def tree():
    grandchild = "import os,time;print(os.getpid(),flush=True);time.sleep(10)"
    child = ("import subprocess,sys,time;subprocess.Popen(" + repr(PY + ["-c", grandchild])
             + ",stdin=subprocess.DEVNULL,stdout=sys.stdout,stderr=sys.stderr,"
             + "creationflags=subprocess.CREATE_NO_WINDOW);time.sleep(10)")
    s = run(PY + ["-c", child], HERE.parent, clock() + 5 * HZ, cancel_tree=True)
    if not s["descendant"] or int(s["stdout"].strip()) != s["descendant"]:
        raise RuntimeError("unconfirmed live grandchild")
    print(json.dumps(check(s, "cancel", 2, 2)))


def main():
    start = clock()
    a = run(PY + ["-c", "print(73)"], HERE.parent, clock() + 4 * HZ)
    out = {"normal": check(a, None, 1, 0)}
    if a["stdout"].splitlines() != [b"73"]:
        raise RuntimeError("transport")
    try:
        run(PY + ["-c", WAIT], HERE.parent, clock() + 4 * HZ, cancel_at=clock())
    except TimeoutError as exc:
        if str(exc) != "cancelled before assignment":
            raise
        out["before"] = str(exc)
    else:
        raise RuntimeError("resumed on cancellation")
    b = run(PY + [str(HERE), "tree"], HERE.parent, clock() + 8 * HZ)
    out["outer"] = check(b, None, 2, 0)
    out["inner"] = json.loads(b["stdout"])
    if out["outer"]["processes"] < 3:
        raise RuntimeError("incomplete descendant accounting")
    c = run(PY + ["-c", WAIT], HERE.parent, clock() + HZ)
    out["deadline"] = check(c, "deadline", 1, 2)
    out["elapsedMs"] = (clock() - start) * 1000 / HZ
    if out["elapsedMs"] >= 30000:
        raise TimeoutError("set timeout")
    print(json.dumps(out, separators=(",", ":")))


if __name__ == "__main__":
    try:
        tree() if sys.argv[1:] == ["tree"] else main()
    except PermissionError:
        sys.exit(4)
