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
    import render
except PermissionError:
    raise SystemExit(4)

TOOLS = Path(__file__).absolute().parent
PRESERVED = TOOLS.parents[1] / "tasks" / "PSSA-PRESERVE-001"
INVENTORY = "9EC82496ADA1C9F1AF52EDA739FED07964F576FAFA116ADF99D0A470BE6F1335"
PROGRAMS = ("repeat.py", "bindings.py", "render.py", "supervise.py", "management.py")
LEGACY_IDS = frozenset((
    "full-a full-b split-a split-b correction-01 correction-02 formal formal-r1 formal-r2 "
    "limited next profile profile-only serial-a serial-b serial-full-a serial-full-b serial-real"
).split())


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
    cli.add_argument("action", choices=("prepare", "review", "run", "audit"))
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
    if arg.action != "audit":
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
    files["runtime/supervise.py"] = programs[TOOLS / "supervise.py"]
    extra = [*pins, *programs, *(root / name for name in sorted(files)),
             root / "runtime/reference.py", root / "runtime/official.py", root / "request.json"]
    files.update(bindings.generate(original, baseline, arg.id, extra))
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


def main(argv):
    require(sys.platform == "win32" and sys.version_info[:3] == (3, 14, 3)
            and sys.flags.dont_write_bytecode and sys.flags.ignore_environment and sys.flags.no_site,
            "requires pinned Python with -B -E -S")
    start = counter()
    arg = parse(argv)
    root = Path.cwd() / "target" / "pssa-runs" / arg.id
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
