"""Build separate historical and current bindings from the verified formal source."""

from pathlib import Path

import management

BASE_SHA = "B4D615EAF72BCB716D244A1FD4DCABA9E79CB585F0B1EB6567EA40065ABA339E"
TEMPLATE = "stage3-formal-r2/official.py"


def once(text: str, before: str, after: str) -> str:
    if text.count(before) != 1:
        raise ValueError("ambiguous source boundary")
    return text.replace(before, after, 1)


def split(text: str, boundary: str) -> tuple[str, str]:
    if text.count(boundary) != 1:
        raise ValueError("ambiguous function boundary")
    first, rest = text.split(boundary)
    return first, boundary + rest


def generate(source: bytes, baseline: Path, key: str, extra: list[Path]) -> dict[str, bytes]:
    """Keep each historical path as data only. Never import from the baseline."""
    common = once(source.decode("utf8"), "    sys.path.insert(0, str(SERIAL))\n", "")
    old, _ = split(common, "\ndef collect(")
    old = once(old, "HERE = Path(__file__).absolute().parent",
               f"HERE = Path({str(baseline / 'stage3-formal-r2')!r})")
    old = once(old, "def binding():\n    seen, cache = set(), set()", "def binding(seen, cache):")
    old = once(old, "def bound(key, sha):", "def bound(key, sha, seen, cache):")
    old = once(old, "raw == g.encode(binding())", "raw == g.encode(binding(seen, cache))")

    # Reuse the selection, controller, receipts, replay, and outer process checks verbatim.
    imports, _ = split(common, "\nHERE = ")
    _, driver = split(common, "\ntry:\n")
    command, _ = split(driver, "\ndef unchanged(")
    _, checks = split(common, "\ndef bound(key, sha):")
    paths = tuple(map(str, extra))
    current = imports + f'''
HERE = Path(__file__).absolute().parent
KEY = {key!r}
ID, CONTRACT = "PV2-" + KEY, "PV2-serial-v1"
INPUTS = ["CollectorCopy", "AssertionsCopy"]
AREA = HERE.parent / "stage3" / KEY
MANIFEST = AREA / "manifest.json"
RUN = AREA / "run-01"
ADDITIONAL = {paths!r}
MANAGEMENT = {management.PINS!r}
''' + once(command, "    import scan\n", "    import reference\n") + f'''
def binding():
    seen, cache = set(), set()
    g.plain(AREA, True, cache=cache)
    cfg = reference.bound(reference.KEY, "{BASE_SHA}", seen, cache)
    pins = cfg["pins"]
    require(len(seen) == 103 and len(pins) == 97, "original dependencies and inputs")
    for name in ADDITIONAL:
        require(name not in pins, "overlapping dependencies")
        pins[name] = g.pin(Path(name), seen, cache)
    require(cfg["modulePathHash"] == {management.MODULE_PATH_HASH!r}, "Management module search binding")
    for relative, expected in MANAGEMENT.items():
        path = g.HOST.parent / relative
        name = str(path)
        require(name not in pins, "overlapping Management dependency")
        pins[name] = g.pin(path, seen, cache)
        require(pins[name] == expected, "Management dependency drift")
    sibling = (g.HOST.parent / {management.MANIFEST!r}).with_name({management.ASSEMBLY!r})
    try:
        sibling.lstat()
    except FileNotFoundError:
        pass
    else:
        raise ValueError("unexpected Management DLL beside manifest")
    require(len(pins) == 141, "current dependencies")
    cfg.update(runId=ID, root=str(AREA), stopAt=g.STOP_AT,
               argv=command(KEY, "SHA256", "id", "inputQPC", "batchQPC"))
    return cfg

''' + checks
    return {"runtime/reference.py": old.encode(), "runtime/official.py": current.encode()}
