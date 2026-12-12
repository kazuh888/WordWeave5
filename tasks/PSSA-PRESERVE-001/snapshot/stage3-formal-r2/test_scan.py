"""Read-only equivalence and in-memory failure controls for the scan candidate."""

from pathlib import Path
from types import SimpleNamespace
from unittest import TestCase, main
from unittest.mock import patch
import stat
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "stage3-formal"))

import official
import scan


source = official.source
g = source.g
KEY = "serial-real"
SHA = official.PREVIOUS_SHA


def shape(value):
    if isinstance(value, dict):
        return (type(value), tuple((type(key), key, shape(item))
                                   for key, item in value.items()))
    if isinstance(value, list):
        return (type(value), tuple(shape(item) for item in value))
    return (type(value), value)


class ScanControls(TestCase):
    def candidate(self):
        seen, cache = set(), set()
        value = scan.bound(KEY, SHA, seen, cache)
        self.assertTrue(seen)
        self.assertTrue(cache)
        return value

    def test_s01_source_and_candidate_match_every_value_type_and_order(self):
        original = source.bound(KEY, SHA)
        seen, cache = set(), set()
        self.assertFalse(seen or cache)
        candidate = scan.bound(KEY, SHA, seen, cache)
        self.assertTrue(seen)
        self.assertTrue(cache)
        self.assertEqual(candidate, original)
        self.assertEqual(shape(candidate), shape(original))
        self.assertEqual(g.encode(candidate), g.encode(original))

    def test_s02_next_call_rereads_manifest_and_pin_with_fresh_sets(self):
        original_load, original_pin = scan.load, g.pin
        loaded, pinned, sets = [], [], []

        def load(cache, path, *args, **kwargs):
            loaded.append(path)
            return original_load(cache, path, *args, **kwargs)

        def pin(path, seen, cache):
            pinned.append(path)
            return original_pin(path, seen, cache)

        with patch.object(scan, "load", side_effect=load), \
             patch.object(g, "pin", side_effect=pin):
            for _ in range(2):
                seen, cache = set(), set()
                sets.append((seen, cache))
                scan.bound(KEY, SHA, seen, cache)
        self.assertIsNot(sets[0][0], sets[1][0])
        self.assertIsNot(sets[0][1], sets[1][1])
        self.assertEqual(loaded.count(source.manifest(KEY)), 2)
        self.assertEqual(pinned.count(source.PREV), 2)

    def test_n01_missing_manifest_stops_before_any_pin(self):
        with patch.object(scan, "load", side_effect=FileNotFoundError("missing manifest")) as loaded, \
             patch.object(g, "pin") as pinned:
            with self.assertRaisesRegex(FileNotFoundError, "missing manifest"):
                scan.bound(KEY, SHA, set(), set())
        self.assertEqual(loaded.call_count, 1)
        pinned.assert_not_called()

    def test_n02_reparse_point_is_rejected_without_changing_disk(self):
        original_lstat = Path.lstat
        manifest = source.manifest(KEY)

        def lstat(path, *args, **kwargs):
            if path == manifest:
                return SimpleNamespace(st_file_attributes=stat.FILE_ATTRIBUTE_REPARSE_POINT,
                                       st_mode=stat.S_IFREG)
            return original_lstat(path, *args, **kwargs)

        with patch.object(Path, "lstat", new=lstat):
            with self.assertRaisesRegex(ValueError, "reparse point"):
                scan.bound(KEY, SHA, set(), set())

    def test_n03_same_inode_under_distinct_paths_rejected_across_phases(self):
        original_pin, original_plain = g.pin, g.plain
        seen_ids = set()

        def pin(path, seen, cache):
            seen_ids.add(id(seen))
            if path == source.PREV:
                self.assertTrue(seen, "next binding did not share seen")
                device, inode = next(iter(seen))

                def alias_plain(candidate, directory=False, cache=None):
                    if candidate == path:
                        return SimpleNamespace(st_dev=device, st_ino=inode)
                    return original_plain(candidate, directory, cache)

                with patch.object(g, "plain", side_effect=alias_plain):
                    return original_pin(path, seen, cache)
            return original_pin(path, seen, cache)

        with patch.object(g, "pin", side_effect=pin):
            with self.assertRaisesRegex(ValueError, "aliased binding"):
                scan.bound(KEY, SHA, set(), set())
        self.assertEqual(len(seen_ids), 1)

    def test_n04_in_memory_pin_digest_drift_rejected(self):
        original_pin = g.pin
        changed = 0

        def pin(path, seen, cache):
            nonlocal changed
            value = original_pin(path, seen, cache)
            if changed == 0:
                changed = 1
                return dict(value, sha256="0" * 64)
            return value

        with patch.object(g, "pin", side_effect=pin):
            with self.assertRaisesRegex(ValueError, "prior and runtime drift"):
                scan.bound(KEY, SHA, set(), set())
        self.assertEqual(changed, 1)

    def test_n05_in_memory_settings_appearance_stops(self):
        with patch.object(g, "check_settings", side_effect=ValueError("unexpected settings")) as settings:
            with self.assertRaisesRegex(ValueError, "unexpected settings"):
                scan.bound(KEY, SHA, set(), set())
        self.assertEqual(settings.call_count, 1)


if __name__ == "__main__":
    main(failfast=True)
