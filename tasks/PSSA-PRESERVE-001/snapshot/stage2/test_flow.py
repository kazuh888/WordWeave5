"""Independent, memory-only controls for the stage 2 collection flow."""

from io import BytesIO
from itertools import count
from pathlib import Path
from types import SimpleNamespace
from unittest import TestCase, main
from unittest.mock import patch

import gate


SHA = "A" * 64
MODES = ["Base", "Help", "Reserved"]
ROOT = Path("C:/isolated/flow")
MANIFEST = ROOT / "manifest.json"
ITEMS = [dict(id="x", path="C:/isolated/x.psm1"),
         dict(id="y", path="C:/isolated/y.psm1")]


def config():
    return dict(root=str(ROOT), runId="memory-flow", modes=list(MODES),
                inputs=[dict(item) for item in ITEMS])


def attempts():
    return [dict(start=101 + index * 5, end=103 + index * 5, mode=mode)
            for index, mode in enumerate(MODES)]


class FlowControls(TestCase):
    def replay(self, pass_handler):
        cfg = config()
        item = cfg["inputs"][0]
        traces = attempts()
        run = ROOT / "run-01"
        process_files = {run / ("x-" + mode + ".process.json"): gate.encode(proc)
                         for mode, proc in zip(MODES, traces)}
        with patch.object(gate, "load_file", side_effect=lambda path: process_files[path]), \
             patch.object(gate, "pass_files", side_effect=pass_handler) as passes, \
             patch.object(gate.policy, "merge", side_effect=lambda path, rows:
                          rows["Base"] + rows["Help"] + rows["Reserved"]):
            result = gate.summarize(cfg, item, 100, 90, SHA, traces)
        return result, passes.call_args_list

    def test_f01_all_three_phases_and_exact_cumulative_remaining(self):
        expected = [(256, 2**21, 2**16),
                    (255, 2**21 - 100, 2**16),
                    (254, 2**21 - 300, 2**16)]
        consumed = [(1, 100), (1, 200), (0, 0)]
        seen = []

        def one_pass(cfg, item, mode, proc, tick, batch, remaining, sha):
            index = len(seen)
            self.assertEqual(mode, MODES[index])
            self.assertEqual(remaining, expected[index])
            self.assertEqual((tick, batch, sha), (100, 90, SHA))
            seen.append(mode)
            records, raw_bytes = consumed[index]
            rows = [dict(source=mode)] if records else []
            origins = [dict(id="x", mode=mode, seq=1)] if records else []
            later = (remaining[0] - records, remaining[1] - raw_bytes, remaining[2])
            return rows, origins, later, dict(mode=mode)

        result, calls = self.replay(one_pass)
        self.assertEqual(seen, MODES)
        self.assertEqual(len(calls), 3)
        self.assertEqual(result["diagnostics"], 2)
        self.assertEqual(result["remaining"], expected[-1])
        self.assertEqual((result["occurrences"], result["rawBytes"]), (2, 300))
        self.assertEqual([entry["mode"] for entry in result["sources"]], MODES[:2])
        self.assertEqual([entry["mode"] for entry in result["receipts"]], MODES)

    def test_f02_execution_missing_or_save_failure_stops_later_phases(self):
        for reason in ("execution abnormal", "missing capture", "save failed"):
            with self.subTest(reason=reason):
                seen = []

                def one_pass(cfg, item, mode, proc, tick, batch, remaining, sha):
                    seen.append(mode)
                    if mode == "Help":
                        raise ValueError(reason)
                    return [], [], (255, 2**21 - 100, 2**16), dict(mode=mode)

                with self.assertRaisesRegex(ValueError, reason):
                    self.replay(one_pass)
                self.assertEqual(seen, ["Base", "Help"])

    def collection(self, handler):
        cfg = config()
        names = set()
        saved = []
        output = BytesIO()
        clock = count(100, 10)
        run = MANIFEST.parent / "run-01"

        def summarize(cfg_arg, item, started, batch, sha):
            return handler(item, names)

        def store(path, document):
            names.add(path.name)
            saved.append((path.name, document))
            return dict(path=str(path), sha256="B" * 64, length=1)

        def entries(path):
            self.assertEqual(path, run)
            return [path / name for name in names]

        with patch.object(gate, "verify_binding", return_value=cfg), \
             patch.object(gate, "check_time"), \
             patch.object(gate, "load_file", side_effect=FileNotFoundError), \
             patch.object(gate, "TICK", side_effect=lambda: next(clock)), \
             patch.object(gate, "summarize", side_effect=summarize) as summaries, \
             patch.object(gate, "store_new", side_effect=store), \
             patch.object(gate, "plain"), \
             patch.object(Path, "mkdir"), \
             patch.object(Path, "iterdir", new=entries), \
             patch.object(gate.sys, "stdout", SimpleNamespace(buffer=output)):
            try:
                code = gate.run_collection(MANIFEST, SHA, 90)
                failure = None
            except Exception as problem:
                code = None
                failure = problem
        return code, failure, saved, output.getvalue(), summaries.call_args_list

    @staticmethod
    def reserve(names, case, modes=MODES):
        for mode in modes:
            names.add(case + "-" + mode)
            names.add(case + "-" + mode + ".process.json")

    @staticmethod
    def input_result(case, diagnostics):
        return dict(id=case, diagnostics=diagnostics)

    def test_f03_diagnostic_finishes_input_then_marks_next_not_run(self):
        def handler(item, names):
            self.assertEqual(item["id"], "x")
            self.reserve(names, "x")
            return self.input_result("x", 1)

        code, failure, saved, output, calls = self.collection(handler)
        self.assertIsNone(failure)
        self.assertEqual(code, 2)
        self.assertEqual(len(calls), 1)
        self.assertEqual(output, b"")
        self.assertEqual([name for name, _ in saved], ["x.json", "collection.json"])
        doc = saved[-1][1]
        self.assertEqual(doc["processes"], ["x-" + mode for mode in MODES])
        self.assertEqual(doc["notRun"], ["y-" + mode for mode in MODES])
        self.assertFalse(doc["complete"])
        self.assertFalse(doc["accepted"])
        self.assertEqual(doc["count"], 1)

    def test_f04_abnormal_missing_or_save_failure_stops_without_input_save(self):
        for reason in ("execution abnormal", "missing capture", "save failed"):
            with self.subTest(reason=reason):
                def handler(item, names):
                    self.assertEqual(item["id"], "x")
                    self.reserve(names, "x", ["Base"])
                    raise ValueError(reason)

                code, failure, saved, output, calls = self.collection(handler)
                self.assertIsNone(failure)
                self.assertEqual(code, 2)
                self.assertEqual(len(calls), 1)
                self.assertEqual(output, b"")
                self.assertEqual([name for name, _ in saved], ["collection.json"])
                doc = saved[0][1]
                self.assertEqual(doc["firstFailure"],
                                 dict(type="ValueError", message=reason))
                self.assertEqual(doc["processes"], ["x-Base"])
                self.assertEqual(doc["notRun"],
                                 ["x-Help", "x-Reserved"] +
                                 ["y-" + mode for mode in MODES])
                self.assertFalse(doc["accepted"])

    def test_f05_permission_denial_rethrows_without_any_save(self):
        def handler(item, names):
            raise PermissionError("denied")

        code, failure, saved, output, calls = self.collection(handler)
        self.assertIsNone(code)
        self.assertIsInstance(failure, PermissionError)
        self.assertEqual(str(failure), "denied")
        self.assertEqual(len(calls), 1)
        self.assertEqual(saved, [])
        self.assertEqual(output, b"")

    def test_f06_child_save_timestamp_outside_actual_process_is_rejected_early(self):
        cfg = dict(root=str(ROOT))
        item = dict(id="x")
        proc = dict(start=100, end=200)
        for saved_tick in (99, 201):
            with self.subTest(afterSaveTick=saved_tick), \
                 patch.object(gate, "command", return_value=["synthetic argv"]), \
                 patch.object(gate, "receipt_of", return_value=gate.encode(
                     dict(afterSaveTick=saved_tick)) + b"\n"), \
                 patch.object(gate, "load_file") as loaded, \
                 patch.object(Path, "iterdir") as files:
                with self.assertRaisesRegex(ValueError, "child save timestamp"):
                    gate.pass_files(cfg, item, "Base", proc, 90, 80, gate.LIMITS, SHA)
                loaded.assert_not_called()
                files.assert_not_called()

    def test_f07_completion_line_only_after_every_clean_input(self):
        def handler(item, names):
            self.reserve(names, item["id"])
            return self.input_result(item["id"], 0)

        code, failure, saved, output, calls = self.collection(handler)
        self.assertIsNone(failure)
        self.assertEqual(code, 0)
        self.assertEqual(len(calls), 2)
        self.assertEqual(output, gate.COMPLETE)
        self.assertEqual([name for name, _ in saved],
                         ["x.json", "y.json", "collection.json"])
        doc = saved[-1][1]
        self.assertTrue(doc["complete"])
        self.assertTrue(doc["accepted"])
        self.assertEqual(doc["notRun"], [])


if __name__ == "__main__":
    main()
