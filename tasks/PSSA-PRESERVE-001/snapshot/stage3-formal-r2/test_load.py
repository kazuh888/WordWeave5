"""Test the directory cache with read-only files, observing each leaf operation."""
from pathlib import Path
from unittest.mock import patch
from types import SimpleNamespace
import stat
import sys
import official as f
from official import scan, require


def main():
    path = f.HERE / "official.py"
    other = f.HERE / "report.py"
    expected = {p: p.read_bytes() for p in (path, other)}
    lstat, read = Path.lstat, Path.read_bytes
    seen, reads = [], []
    cache = set()

    def observe(p):
        seen.append(p)
        return lstat(p)

    def watch(p):
        reads.append(p)
        return read(p)

    with patch.object(Path, "lstat", observe), patch.object(Path, "read_bytes", watch):
        for name in (path, other, path):
            require(scan.load(cache, name) == expected[name], "bytes")
        require(all(seen.count(parent) == 1 for parent in path.parents)
                and seen.count(path) == 2 and seen.count(other) == 1
                and reads == [path, other, path], "leaf, ancestors or reads")
        print("three leaf visits, three reads, one ancestor traversal")
        require(scan.load(set(), path) == expected[path] and reads[-1] == path
                and all(seen.count(parent) == 2 for parent in path.parents), "fresh scan")
        print("fresh ancestors")

    for reason, mode in (("reparse point", "link"), ("file size", "empty"),
                         ("file size", "limit"), ("read drift", "short")):
        def alter(p):
            if p != path or mode not in ("link", "empty"):
                return lstat(p)
            return SimpleNamespace(st_mode=stat.S_IFREG, st_size=0,
                                   st_file_attributes=stat.FILE_ATTRIBUTE_REPARSE_POINT if mode=="link" else 0)

        def changed(p):
            return read(p)[:-1] if mode == "short" else read(p)

        with patch.object(Path, "lstat", alter), patch.object(Path, "read_bytes", changed):
            try:
                scan.load(cache, path, len(expected[path]) - int(mode == "limit"))
            except ValueError as err:
                if str(err) != reason:
                    raise
            else:
                raise ValueError("accepted invalid file")
        print("rejected", mode)


if __name__ == "__main__":
    try:
        main()
    except PermissionError:
        sys.exit(4)
