"""Read-only integration checks for the outer identity set. No analyzer launch."""
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
import stat
import sys
import official as f

g = f.g


def check():
    original = g.pin
    observed = []

    def track(path, seen, cache):
        result = original(path, seen, cache)
        observed.append(seen)
        return result

    with patch.object(g, "pin", track):
        cfg = f.binding()
    assert len(cfg["pins"]) == len(observed) == 97
    assert all(item is observed[0] for item in observed)
    paths = list(map(Path, cfg["pins"]))
    for src in (g.decode((g.ROOT / "sources.json").read_bytes())["limited"], cfg["inputs"],
                *(g.decode((f.HERE.parent / "stage2" / ("split-" + key) /
                            "manifest.json").read_bytes())["inputs"] for key in "ab")):
        paths.extend(Path(v["path"]) for v in src)
    actual = {(info.st_dev, info.st_ino) for info in map(Path.lstat, paths)}
    assert len(paths) == len(actual) == 103 and actual == observed[0]
    print("all 97 pins and six inputs distinct, one 103-identity set")
    first = Path(cfg["inputs"][0]["path"]).lstat()
    lstat = Path.lstat
    for target, reason in ((f.HERE / "official.py", "aliased binding"),
                           (f.HERE, "reparse point")):
        hits = []

        def simulate(path, *args, **kwargs):
            info = lstat(path, *args, **kwargs)
            if path != target:
                return info
            hits.append(path)
            if reason == "aliased binding":
                return SimpleNamespace(st_dev=first.st_dev, st_ino=first.st_ino,
                                       st_file_attributes=info.st_file_attributes, st_mode=info.st_mode)
            return SimpleNamespace(st_file_attributes=info.st_file_attributes | stat.FILE_ATTRIBUTE_REPARSE_POINT)

        with patch.object(Path, "lstat", simulate):
            try:
                f.binding()
            except ValueError as exc:
                if str(exc) != reason or hits != [target]:
                    raise
            else:
                raise ValueError("identity error was accepted")
        print("rejected", reason)

    changed = []

    def wrong_length(path, seen, cache):
        value = original(path, seen, cache)
        if not changed:
            changed.append(path)
            return dict(value, length=value["length"] + 1)
        return value

    with patch.object(g, "pin", wrong_length):
        try:
            f.binding()
        except ValueError as exc:
            if str(exc) != "prior and runtime drift" or len(changed) != 1:
                raise
        else:
            raise ValueError("incorrect length accepted")
    print("rejected length drift")


if __name__ == "__main__":
    try:
        check()
    except PermissionError:
        sys.exit(4)
