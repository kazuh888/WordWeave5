"""Pure, checked relocation of the fixed PSSA runtime sources."""

from datetime import datetime
from pathlib import Path
import re

import management


_SOURCES = {
    "stage3-next/gate.py": "runtime/gate.py",
    "stage3-next/job.py": "runtime/job.py",
    "stage3-next/policy.py": "runtime/policy.py",
    "stage3-next/rules.txt": "runtime/rules.txt",
    "stage3-next/Add.ps1": "stage3-next/Add.ps1",
    "stage3-next/Denial.ps1": "stage3-next/Denial.ps1",
    "stage3-next/Seal.ps1": "stage3-next/Seal.ps1",
    "stage3-next/seed.txt": "stage3-next/seed.txt",
    "stage3-serial/serial.py": "runtime/serial.py",
    "stage3-serial/derive_job.py": "runtime/derive_job.py",
    "stage3-serial/job_serial.py": "runtime/job_serial.py",
    "stage3-formal-r2/scan.py": "runtime/scan.py",
    "stage3-formal-r2/report.py": "runtime/report.py",
    "stage3-formal-r2/record.py": "runtime/record.py",
    "stage3-formal-r2/Invoke-Serial.ps1": "runtime/Invoke-Serial.ps1",
}
SOURCES = tuple(_SOURCES)
_OLD_UNTIL = '2026-12-13T04:34:44+09:00'


def _replace_once(data: bytes, old: bytes, new: bytes, name: str) -> bytes:
    if data.count(old) != 1:
        raise ValueError(f"{name}: expected exactly one replacement span")
    return data.replace(old, new, 1)


def _propagate_exit_five(data: bytes, name: str) -> bytes:
    denied = (
        b"                code = _winapi.GetExitCodeProcess(process)\n"
        b"                if code == 4:\n"
        b'                    raise PermissionError("child reported access denial")\n'
    )
    if data.count(denied) != 2:
        raise ValueError(f"{name}: expected two child exit checks")
    data = data.replace(denied, denied + b"                if code == 5:\n                    raise SystemExit(5)\n")
    cleanup = (
        b"            if not process or finished or (isinstance(exc, PermissionError) and enrolled):\n"
        b"                return\n"
        b"            if enrolled:\n"
    )
    return _replace_once(
        data, cleanup,
        cleanup.removesuffix(b"            if enrolled:\n")
        + b"            if enrolled and isinstance(exc, SystemExit) and exc.code == 5:\n"
        b"                return\n"
        b"            if enrolled:\n",
        f"{name} exit cleanup",
    )


def render(files: dict[str, bytes], baseline: Path, key: str, until: str) -> dict[str, bytes]:
    """Return relocated bytes keyed by paths relative to a fresh run folder.

    ``files`` contains restored original bytes under the frozen source relative
    names. This function never reads or writes the filesystem.
    """
    if set(files) != set(_SOURCES) or any(type(blob) is not bytes for blob in files.values()):
        raise ValueError("unexpected source set or non-byte source")
    if not isinstance(baseline, Path) or not baseline.is_absolute():
        raise ValueError("baseline must be an absolute path")
    if type(key) is not str or re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", key) is None:
        raise ValueError("invalid run id")
    if len("PV2-" + key) > 128:
        raise ValueError("run id too long")
    if type(until) is not str or re.fullmatch(
        r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?[+-]\d{2}:\d{2}", until
    ) is None:
        raise ValueError("until requires an ISO datetime with offset")
    try:
        parsed = datetime.fromisoformat(until)
    except ValueError as exc:
        raise ValueError("invalid until") from exc
    if parsed.utcoffset() is None:
        raise ValueError("until requires an offset")

    out = {_SOURCES[name]: blob for name, blob in files.items()}
    next_root = str(baseline / "stage3-next")
    serial_root = str(baseline / "stage3-serial")

    gate = out["runtime/gate.py"]
    gate = _replace_once(gate, b"ROOT = Path(__file__).resolve().parent",
                         f"ROOT = Path({next_root!r})".encode("utf8"), "gate ROOT")
    gate = _replace_once(gate,
                         f'STOP_AT = datetime.fromisoformat("{_OLD_UNTIL}").timestamp()'.encode(),
                         f"STOP_AT = datetime.fromisoformat({until!r}).timestamp()".encode(),
                         "gate STOP_AT")
    out["runtime/gate.py"] = gate

    for name in ("runtime/serial.py", "runtime/derive_job.py"):
        out[name] = _replace_once(out[name], b"HERE = Path(__file__).absolute().parent",
                                  f"HERE = Path({serial_root!r})".encode("utf8"),
                                  f"{name} HERE")
    out["runtime/serial.py"] = _replace_once(
        out["runtime/serial.py"], b"    sys.path.insert(0, str(ORIGIN))\n", b"",
        "serial old import path")

    out["runtime/scan.py"] = _replace_once(
        out["runtime/scan.py"], b"stopAt=g.STOP_AT)",
        f'stopAt=g.datetime.fromisoformat("{_OLD_UNTIL}").timestamp())'.encode(),
        "scan old manifest deadline")

    out["runtime/record.py"] = _replace_once(
        out["runtime/record.py"],
        b'SHA = "B4D615EAF72BCB716D244A1FD4DCABA9E79CB585F0B1EB6567EA40065ABA339E"',
        b'require(len(sys.argv) > 1 and g.valid_hash(sys.argv[-1]), "manifest SHA256")\n'
        b'SHA = sys.argv[-1]', "record CLI SHA")

    for name in ("runtime/job.py", "runtime/job_serial.py"):
        out[name] = _propagate_exit_five(out[name], name)

    ps = "runtime/Invoke-Serial.ps1"
    out[ps] = _replace_once(out[ps], b"$Name -ceq 'formal-r2'",
                            f"$Name -ceq '{key}'".encode(), "PowerShell name")
    out[ps] = _replace_once(out[ps], b"$Config['runId'] -ceq 'PV2-formal-r2'",
                            f"$Config['runId'] -ceq 'PV2-{key}'".encode(),
                            "PowerShell run id")
    out[ps] = management.instrument(out[ps])
    return out
