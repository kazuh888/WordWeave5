"""Share checked ancestors across file loads within one frozen scan."""

import ast
import hashlib
from pathlib import Path
import sys


ROOT = Path(__file__).absolute().parent
SOURCE = ROOT.parent / "stage3-formal-r1" / "scan.py"
GATE = ROOT.parent / "stage3-next" / "gate.py"
OUTPUT = ROOT / "scan.py"
SOURCE_SHA = "F496FD00CFB7C110F120BBE598C391B919294859F6AF22369B77379A0E700EBA"
GATE_SHA = "38C192000462995A97BCFE31234A4E837C98FCBFAAA7B948412212AE4404FD28"


def digest(data):
    return hashlib.sha256(data).hexdigest().upper()


def read_fixed(path, sha):
    data = path.read_bytes()
    if digest(data) != sha:
        raise ValueError(f"Frozen source drift: {path.name}")
    return data


def derive_loader(gate):
    code = gate.decode("utf-8", errors="strict")
    definitions = [node for node in ast.parse(code).body
                   if isinstance(node, ast.FunctionDef) and node.name == "load_file"]
    if len(definitions) != 1 or definitions[0].decorator_list:
        raise ValueError("Expected one plain load_file function")
    original = ast.get_source_segment(code, definitions[0])
    changes = (
        ("def load_file(path, maximum=2**22):", "def load(cache, path, maximum=2**22):", 1),
        ("    info = plain(path)", "    info = g.plain(path, cache=cache)", 1),
        ("    require(", "    g.require(", 2),
    )
    derived = original
    for old, new, count in changes:
        if derived.count(old) != count:
            raise ValueError(f"Unexpected original loader span: {old!r}")
        derived = derived.replace(old, new)
    reverse = derived
    for old, new, _ in reversed(changes):
        reverse = reverse.replace(new, old)
    if reverse != original:
        raise ValueError("Loader derivation is not reversible")
    return derived.encode("utf-8")


def derive(source, gate):
    original_call = b"g.load_file("
    derived_call = b"load(cache, "
    calls = [node for node in ast.walk(ast.parse(source))
             if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute)
             and isinstance(node.func.value, ast.Name) and node.func.value.id == "g"
             and node.func.attr == "load_file"]
    if len(calls) != 8 or source.count(original_call) != len(calls) or derived_call in source:
        raise ValueError("Unexpected frozen scan load sites")
    changed = source.replace(original_call, derived_call)
    anchor = b"def _next_binding("
    if changed.count(anchor) != 1:
        raise ValueError("Unexpected scan insertion boundary")
    offset = changed.index(anchor)
    insertion = derive_loader(gate) + b"\n\n\n"
    candidate = changed[:offset] + insertion + changed[offset:]
    reverse = (candidate[:offset] + candidate[offset + len(insertion):]).replace(derived_call, original_call)
    if reverse != source:
        raise ValueError("Scan derivation is not reversible")
    ast.parse(candidate, filename=str(OUTPUT))
    return candidate


def main():
    if sys.version_info[:2] != (3, 14) or sys.argv[1:] not in (["make"], ["check"]):
        raise ValueError("Use Python 3.14 with make or check")
    candidate = derive(read_fixed(SOURCE, SOURCE_SHA), read_fixed(GATE, GATE_SHA))
    if sys.argv[1:] == ["make"]:
        with OUTPUT.open("xb") as stream:
            if stream.write(candidate) != len(candidate):
                raise OSError("Short derived scan write")
    if OUTPUT.read_bytes() != candidate:
        raise ValueError("Derived scan drift")
    print(OUTPUT.name, digest(candidate))


if __name__ == "__main__":
    try:
        main()
    except PermissionError:
        sys.exit(4)
