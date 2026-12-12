"""Read-only integrity check for the selected PSSA preservation snapshot.

This does not execute or import any preserved program. The private replacement
map is intentionally outside this public snapshot, so reversal is a separate
local check owned by the preservation operator.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import stat
from pathlib import Path, PurePosixPath


SOURCE_BASE = "tasks/PSSA-PIPELINE-V2-001"
EXPECTED_FILES = 81
INVENTORY_SHA = "9EC82496ADA1C9F1AF52EDA739FED07964F576FAFA116ADF99D0A470BE6F1335"
EVIDENCE_SHA = "D9309DC11ECE4E7E3724C6E0C3D9F2725B0B9EDE5B0E223B00DFB6F2515423E6"
SHA256 = re.compile(r"[0-9A-F]{64}\Z")
TOKEN = re.compile(rb"@@[A-Z0-9_]+@@")
KNOWN_TOKENS = {
    "@@MODULE_POSIX@@", "@@MODULE_WIN@@", "@@PWSH_POSIX@@",
    "@@PWSH_WIN@@", "@@PYTHON_WIN@@", "@@ROOT_JSON@@",
    "@@ROOT_POSIX@@", "@@ROOT_WIN@@",
}
# Independent anchors taken from the original fixed inputs and expectations.
# These prevent a replacement inventory and snapshot from redefining the pins.
SOURCE_ANCHORS = {
    "stage3-r1/inputs/Invoke-PssaCapture.ps1": (43826, "0C8870451286024F8580E5C89B47DC0EC7257F130873CE8FE106A44782A18278"),
    "stage3-r1/inputs/PreparationAssertions.psm1": (13163, "AFA82E807179DF852ECCB05D5A8C8F3919B9B1C4C9D981CFA0CD6F368FE824F4"),
    "stage1-full/expectations.json": (7568, "0E20118B8C11714B21DEDE0A1AEC66EAA928FAFF1D845B83DB04847EAB7062C0"),
    "stage3-formal-r2/test_formal.py": (4581, "942CAA91A8C1856CE2D9AF3954C1503715CD341BC48ADF0182880F1ACCF01131"),
    "stage3-serial/serial.py": (17023, "DB077C8440D1455C648B2747B646503B7213E4FCCC2673132CA27CAB0E1CE706"),
    "stage3-serial/test_serial.py": (11984, "63B3C0A71D4C9A07022449F88F75690C45887DF25D1A64FA84C3486B1EB3814D"),
}


def _fail(message: str) -> None:
    raise ValueError(message)


def _relative_path(value: object) -> PurePosixPath:
    if not isinstance(value, str) or not value or "\\" in value or ":" in value:
        _fail(f"unsafe relative path: {value!r}")
    if any(ord(c) < 32 or ord(c) == 127 for c in value):
        _fail(f"control character in path: {value!r}")
    path = PurePosixPath(value)
    if path.is_absolute() or any(part in ("", ".", "..") for part in value.split("/")):
        _fail(f"unsafe relative path: {value!r}")
    if (path.as_posix() != value or os.path.isreserved(value)
            or any(part.endswith((" ", ".")) for part in path.parts)):
        _fail(f"noncanonical relative path: {value!r}")
    return path


def _regular_file(path: Path) -> bytes:
    # Check every component before opening: a link must not redirect inspection
    # outside the selected tree, including a link at the root itself.
    info = _checked_stat(path)
    if not stat.S_ISREG(info.st_mode):
        _fail(f"missing or non-regular file: {path}")
    return path.read_bytes()


def _checked_stat(path: Path) -> os.stat_result:
    """Reject any symlink or Windows reparse point from volume root downward."""
    info = None
    for component in (*reversed(path.parents), path):
        info = component.lstat()  # Propagate access and other filesystem errors.
        if stat.S_ISLNK(info.st_mode) or (
            getattr(info, "st_file_attributes", 0)
            & getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0)
        ):
            _fail(f"link or reparse point is not allowed: {component}")
    assert info is not None
    return info


def _unique_object(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            _fail(f"duplicate JSON key: {key}")
        result[key] = value
    return result


def _digest(value: object, label: str) -> tuple[int, str]:
    if not isinstance(value, dict) or set(value) != {"bytes", "sha256"}:
        _fail(f"invalid {label} digest entry")
    size, sha = value["bytes"], value["sha256"]
    if type(size) is not int or size < 0 or not isinstance(sha, str) or not SHA256.fullmatch(sha):
        _fail(f"invalid {label} length or SHA256")
    return size, sha


def _check_bytes(data: bytes, expected: tuple[int, str], label: str) -> None:
    if len(data) != expected[0] or hashlib.sha256(data).hexdigest().upper() != expected[1]:
        _fail(f"length or SHA256 mismatch: {label}")


def _files_under(root: Path) -> tuple[set[str], set[str]]:
    if not stat.S_ISDIR(_checked_stat(root).st_mode):
        _fail(f"missing or linked snapshot directory: {root}")
    found: set[str] = set()
    directories: set[str] = set()
    def _onerror(error: OSError) -> None:
        raise error
    for parent, dirs, files in os.walk(root, topdown=True, followlinks=False, onerror=_onerror):
        base = Path(parent)
        if base != root:
            directories.add(base.relative_to(root).as_posix())
        for name in dirs:
            if not stat.S_ISDIR(_checked_stat(base / name).st_mode):
                _fail(f"non-directory snapshot entry: {base / name}")
        for name in files:
            item = base / name
            if not stat.S_ISREG(_checked_stat(item).st_mode):
                _fail(f"linked or non-regular snapshot entry: {item}")
            relative = item.relative_to(root).as_posix()
            _relative_path(relative)
            found.add(relative)
    return found, directories


def verify(directory: Path, originals: bool = False) -> None:
    """Validate the public snapshot, and optionally all same-repository originals.

    Raises ValueError on a contract failure and propagates filesystem errors.
    No file is written. ``directory`` is the directory containing inventory.json.
    """
    directory = Path(directory).absolute()
    inventory = _regular_file(directory / "inventory.json")
    try:
        document = json.loads(inventory, object_pairs_hook=_unique_object)
    except (UnicodeError, json.JSONDecodeError) as error:
        raise ValueError("invalid inventory JSON") from error
    if not isinstance(document, dict) or set(document) != {"schemaVersion", "sourceBase", "files"}:
        _fail("invalid inventory shape")
    if type(document["schemaVersion"]) is not int or document["schemaVersion"] != 1:
        _fail("unsupported inventory schemaVersion")
    if document["sourceBase"] != SOURCE_BASE:
        _fail("unexpected sourceBase")
    entries = document["files"]
    if not isinstance(entries, list) or len(entries) != EXPECTED_FILES:
        _fail(f"inventory must contain exactly {EXPECTED_FILES} files")

    declared: set[str] = set()
    parsed = []
    for entry in entries:
        if not isinstance(entry, dict) or set(entry) != {"path", "source", "public", "tokens", "purpose", "acceptance"}:
            _fail("invalid inventory file entry")
        path = _relative_path(entry["path"])
        name = path.as_posix()
        if name in declared:
            _fail(f"duplicate inventory path: {name}")
        declared.add(name)
        source = _digest(entry["source"], f"source {name}")
        public = _digest(entry["public"], f"public {name}")
        tokens = entry["tokens"]
        if not isinstance(tokens, dict):
            _fail(f"invalid tokens: {name}")
        for token, count in tokens.items():
            if token not in KNOWN_TOKENS or type(count) is not int or count <= 0:
                _fail(f"invalid token/count: {name}")
        if not isinstance(entry["purpose"], str) or not entry["purpose"].strip():
            _fail(f"missing purpose: {name}")
        if not isinstance(entry["acceptance"], str) or not entry["acceptance"].strip():
            _fail(f"missing acceptance: {name}")
        if not tokens and source != public:
            _fail(f"unchanged file has different source/public metadata: {name}")
        if name in SOURCE_ANCHORS and source != SOURCE_ANCHORS[name]:
            _fail(f"fixed source anchor mismatch: {name}")
        parsed.append((path, source, public, tokens))
    if not SOURCE_ANCHORS.keys() <= declared:
        _fail("fixed source anchors missing")

    if hashlib.sha256(inventory).hexdigest().upper() != INVENTORY_SHA:
        _fail("inventory does not match the reviewed snapshot")
    snapshot = directory / "snapshot"
    found, directories = _files_under(snapshot)
    if found != declared:
        _fail(f"snapshot path mismatch: missing={len(declared - found)}, extra={len(found - declared)}")
    expected_dirs = {"/".join(path.split("/")[:index]) for path in declared
                     for index in range(1, len(path.split("/")))}
    if directories != expected_dirs:
        _fail(f"snapshot directory mismatch: missing={len(expected_dirs - directories)}, extra={len(directories - expected_dirs)}")

    original_root = Path(__file__).absolute().parents[2] / SOURCE_BASE
    if originals:
        if not stat.S_ISDIR(_checked_stat(original_root).st_mode):
            _fail("original source directory is missing or linked")
    for path, source, public, tokens in parsed:
        name = path.as_posix()
        data = _regular_file(snapshot.joinpath(*path.parts))
        _check_bytes(data, public, f"public {name}")
        observed = {value.decode("ascii"): count for value, count in
                    ((token, data.count(token)) for token in set(TOKEN.findall(data))) if count}
        if observed != tokens:
            _fail(f"placeholder occurrence mismatch: {name}")
        if originals:
            original = _regular_file(original_root.joinpath(*path.parts))
            _check_bytes(original, source, f"source {name}")
            if not tokens and original != data:
                _fail(f"unchanged bytes differ from original: {name}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", nargs="?", type=Path, default=Path(__file__).absolute().parent)
    parser.add_argument("--originals", action="store_true", help="also check all original files in this repository")
    args = parser.parse_args()
    try:
        verify(args.directory, originals=args.originals)
        evidence = _regular_file(args.directory.absolute() / "evidence.json")
        if hashlib.sha256(evidence).hexdigest().upper() != EVIDENCE_SHA:
            _fail("historical evidence index changed")
    except PermissionError as error:
        print(f"access denied; stop immediately: {error}")
        return 4
    except (ValueError, OSError) as error:
        print(f"verification failed: {error}")
        return 1
    print(f"verified {EXPECTED_FILES} preserved files" + (" and originals" if args.originals else ""))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
