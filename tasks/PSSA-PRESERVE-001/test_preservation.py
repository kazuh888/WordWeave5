"""PPS-S01/S02/S10: independent checks of the selected public preservation copy.

Run with Python 3.14 -B -E -S. No original analyzer or PowerShell is executed.
"""

from __future__ import annotations

import hashlib
import importlib.util
import contextlib
import io
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch


HERE = Path(__file__).resolve().parent
VERIFY_PATH = HERE / "verify.py"


def load_verify():
    spec = importlib.util.spec_from_file_location("preservation_verify", VERIFY_PATH)
    if spec is None or spec.loader is None:
        raise RuntimeError("verify.py could not be loaded")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def file_digests(root: Path) -> dict[str, str]:
    return {
        path.relative_to(root).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
        for path in root.rglob("*")
        if path.is_file()
    }


class PreservationVerificationTests(unittest.TestCase):
    """Use a disposable copy; never edit the historical source or selected copy."""

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="pssa-preservation-test-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name) / "preserved"
        self.root.mkdir()
        shutil.copy2(HERE / "inventory.json", self.root / "inventory.json")
        shutil.copy2(HERE / "evidence.json", self.root / "evidence.json")
        shutil.copytree(HERE / "snapshot", self.root / "snapshot")
        self.module = load_verify()
        self.verify = self.module.verify

    def inventory(self):
        return json.loads((self.root / "inventory.json").read_text(encoding="utf-8"))

    def write_inventory(self, value):
        (self.root / "inventory.json").write_text(
            json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )

    def repin_disposable_inventory(self):
        """Only this imported module sees the altered test inventory pin."""
        self.module.INVENTORY_SHA = hashlib.sha256(
            (self.root / "inventory.json").read_bytes()
        ).hexdigest().upper()

    def assert_rejected_without_snapshot_change(self, message, errors=ValueError):
        before = file_digests(self.root / "snapshot")
        with self.assertRaisesRegex(errors, message):
            self.verify(self.root, originals=False)
        self.assertEqual(before, file_digests(self.root / "snapshot"))

    def test_selected_81_files_verify_without_writing_them(self):
        manifest = self.inventory()
        self.assertEqual(1, manifest["schemaVersion"])
        self.assertEqual("tasks/PSSA-PIPELINE-V2-001", manifest["sourceBase"])
        self.assertEqual(81, len(manifest["files"]))
        before = file_digests(self.root)
        self.verify(self.root, originals=False)
        self.assertEqual(before, file_digests(self.root))

    def test_changed_public_bytes_are_rejected(self):
        entry = self.inventory()["files"][0]
        path = self.root / "snapshot" / entry["path"]
        path.write_bytes(path.read_bytes() + b"changed")
        self.assert_rejected_without_snapshot_change("length or SHA256 mismatch: public")

    def test_missing_public_file_is_rejected(self):
        entry = self.inventory()["files"][0]
        (self.root / "snapshot" / entry["path"]).unlink()
        self.assert_rejected_without_snapshot_change("snapshot path mismatch", ValueError)

    def test_unlisted_public_file_is_rejected(self):
        (self.root / "snapshot" / "unlisted.txt").write_bytes(b"not selected")
        self.assert_rejected_without_snapshot_change("snapshot path mismatch")

    def test_unlisted_empty_directory_is_rejected(self):
        (self.root / "snapshot" / "unlisted-empty").mkdir()
        self.assert_rejected_without_snapshot_change("snapshot directory mismatch")

    def test_duplicate_json_object_key_is_rejected(self):
        inventory_path = self.root / "inventory.json"
        text = inventory_path.read_text(encoding="utf-8")
        self.assertIn('"schemaVersion": 1,', text)
        inventory_path.write_text(
            text.replace('"schemaVersion": 1,', '"schemaVersion": 1,\n  "schemaVersion": 1,', 1),
            encoding="utf-8",
        )
        self.assert_rejected_without_snapshot_change("duplicate JSON key")

    def test_duplicate_inventory_path_is_rejected(self):
        manifest = self.inventory()
        manifest["files"][1]["path"] = manifest["files"][0]["path"]
        self.write_inventory(manifest)
        self.assert_rejected_without_snapshot_change("duplicate inventory path")

    def test_parent_traversal_and_absolute_paths_are_rejected(self):
        for unsafe_path in ("../outside.txt", "C:/outside.txt", "/outside.txt"):
            with self.subTest(path=unsafe_path):
                manifest = self.inventory()
                manifest["files"][0]["path"] = unsafe_path
                self.write_inventory(manifest)
                self.assert_rejected_without_snapshot_change("unsafe relative path")

    def test_non_posix_separator_is_rejected(self):
        manifest = self.inventory()
        manifest["files"][0]["path"] = "stage1-full\\Add.ps1"
        self.write_inventory(manifest)
        self.assert_rejected_without_snapshot_change("unsafe relative path")

    def test_mismatched_public_hash_and_length_are_rejected(self):
        original = json.loads((HERE / "inventory.json").read_text(encoding="utf-8"))
        for field, bad_value in (("sha256", "0" * 64), ("bytes", 0)):
            with self.subTest(field=field):
                manifest = json.loads(json.dumps(original))
                entry = next(item for item in manifest["files"] if item["tokens"])
                entry["public"][field] = bad_value
                self.write_inventory(manifest)
                self.repin_disposable_inventory()
                self.assert_rejected_without_snapshot_change("length or SHA256 mismatch: public")

    def test_incorrect_placeholder_count_is_rejected(self):
        manifest = self.inventory()
        entry = next(item for item in manifest["files"] if item["tokens"])
        token = next(iter(entry["tokens"]))
        entry["tokens"][token] += 1
        self.write_inventory(manifest)
        self.repin_disposable_inventory()
        self.assert_rejected_without_snapshot_change("placeholder occurrence mismatch")

    def test_inventory_pin_rejects_a_well_formed_unreviewed_change(self):
        manifest = self.inventory()
        manifest["files"][0]["purpose"] += " changed"
        self.write_inventory(manifest)
        self.assert_rejected_without_snapshot_change("inventory does not match the reviewed snapshot")

    def test_cli_rejects_changed_historical_evidence(self):
        evidence = self.root / "evidence.json"
        evidence.write_bytes(evidence.read_bytes() + b"\n")
        before = file_digests(self.root)
        output = io.StringIO()
        with patch.object(sys, "argv", ["verify.py", str(self.root)]), contextlib.redirect_stdout(output):
            self.assertEqual(1, self.module.main())
        self.assertIn("historical evidence index changed", output.getvalue())
        self.assertEqual(before, file_digests(self.root))

    def test_missing_provenance_and_unknown_schema_are_rejected(self):
        original = json.loads((HERE / "inventory.json").read_text(encoding="utf-8"))
        for change in ("source", "acceptance", "schema"):
            with self.subTest(change=change):
                manifest = json.loads(json.dumps(original))
                if change == "schema":
                    manifest["schemaVersion"] = 2
                else:
                    manifest["files"][0].pop(change)
                self.write_inventory(manifest)
                expected = "unsupported inventory schemaVersion" if change == "schema" else "invalid inventory file entry"
                self.assert_rejected_without_snapshot_change(expected)


if __name__ == "__main__":
    unittest.main()
