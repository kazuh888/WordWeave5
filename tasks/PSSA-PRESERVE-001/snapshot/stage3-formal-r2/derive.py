"""Reproduce the formal-r2 delta on the frozen first correction."""
import hashlib
import sys
from pathlib import Path

HERE = Path(__file__).absolute().parent
OLD = HERE.parent / "stage3-formal-r1"
SOURCE = {
    "official.py": "76933AD9EBDBE349CB4AD09E559CF2616672F01B755080E57BB0650FE6599716",
    "report.py": "BF6CC4CE27BCD50EE7824EFC2970727E547BAD5C46B93D68310541983D0AF48A",
    "record.py": "DC577E86DCF9F61CE63D549F4BFAB76789A4C05041C83E7A4F44D21B0CD9AB26",
    "Invoke-Serial.ps1": "8477B5682D3423DFC5A241F3AA468823E15DFB6BE23688F926E0131C88E62142",
    "test_formal.py": "1EE51E3835DC36FF88C2BD712CB864F7AAE22BE8DC138D93B988EA764156CF24",
    "test_chain.py": "21AB5FA066065424225651305D8043EE3E3D07D22EB0910C75245A273C66FE74",
    "test_scan.py": "EA08B3298AB9175FF69A4A2CEA36DD0A4FF773F035EA9E84DE03E3D3FD8CF979",
    "test_identity.py": "6DD2BA8B5B0A60C5D776808FCF1E20F0EAAC5D30008FAF507FE334A7F5B79285",
}
PREVIOUS = "2B84514BD801AB20381A292C5D00F6504978144997C1CC95086F112298506CCE"
CHANGES = {
    'official.py': [
        ('/ "stage3" / "formal-r1"', '/ "stage3" / "formal-r2"'),
        ('"formal-r1", "PV2-formal-r1",', '"formal-r2", "PV2-formal-r2",'),
        ('def unchanged(path, left, right):', 'def unchanged(cache, path, left, right):'),
        ('    data = g.load_file(path)\n', '    data = scan.load(cache, path)\n'),
        ('src = unchanged(SERIAL', 'src = unchanged(cache, SERIAL'),
        ('dst = unchanged(HERE', 'dst = unchanged(cache, HERE'),
        ('    g.plain(AREA, True)\n    seen, cache = set(), set()',
         '    seen, cache = set(), set()\n    g.plain(AREA, True, cache=cache)'),
    ],
    'Invoke-Serial.ps1': [("-ceq 'formal-r1'", "-ceq 'formal-r2'"),
                          ("-ceq 'PV2-formal-r1'", "-ceq 'PV2-formal-r2'")],
    'test_formal.py': [('runId="PV2-formal-r1"', 'runId="PV2-formal-r2"')],
    'test_scan.py': [
        ('original_pin = g.load_file, g.pin', 'original_pin = scan.load, g.pin'),
        ('def load(path, *args, **kwargs):', 'def load(cache, path, *args, **kwargs):'),
        ('return original_load(path, *args, **kwargs)', 'return original_load(cache, path, *args, **kwargs)'),
        ('patch.object(g, "load_file", side_effect=load)', 'patch.object(scan, "load", side_effect=load)'),
        ('patch.object(g, "load_file", side_effect=FileNotFoundError',
         'patch.object(scan, "load", side_effect=FileNotFoundError'),
    ],
}


def digest(blob):
    return hashlib.sha256(blob).hexdigest().upper()


def derive(name, sha=None):
    original = (OLD / name).read_bytes()
    if digest(original) != SOURCE[name]:
        raise ValueError("source drift: " + name)
    result = original
    edits = CHANGES.get(name, [])
    if name == "record.py":
        pinned = HERE.parent / "stage3" / "formal-r2" / "manifest.json"
        if digest(pinned.read_bytes()) != sha or sha == PREVIOUS:
            raise ValueError("observer needs new manifest")
        edits = [(PREVIOUS, sha)]
    for before, after in edits:
        key = before.encode()
        if result.count(key) != 1:
            raise ValueError("missing or ambiguous delta: " + name)
        result = result.replace(key, after.encode())
    return result


def main(action, sha=None):
    if action not in ("make", "check"):
        raise ValueError("use make/check, optionally with observer digest")
    for name in SOURCE:
        if (name == "record.py") != (sha is not None):
            continue
        data = derive(name, sha)
        path = HERE / name
        if action == "make":
            with path.open("xb") as out:
                if out.write(data) != len(data):
                    raise OSError("short write")
        if path.read_bytes() != data:
            raise ValueError("candidate drift")
        if name.endswith(".py"):
            compile(data, str(path), "exec")
        print(name, digest(data))


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except PermissionError:
        sys.exit(4)
