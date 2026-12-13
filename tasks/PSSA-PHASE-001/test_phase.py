"""Independent PPH controls; synthesize records and keep the frozen test oracles."""

import ast
from datetime import datetime, timedelta, timezone
from hashlib import sha256
import json
import os
from pathlib import Path
import struct
import sys
from types import ModuleType, SimpleNamespace
from uuid import uuid4
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
TOOLS = ROOT / "tools" / "pssa"
TASKS = ROOT / "tasks"
sys.path[:0] = [str(TOOLS), str(HERE)]
EXPLICIT = TASKS / "PSSA-EXPLICIT-001" / "test_explicit.py"
REPEAT = TASKS / "PSSA-REPEAT-001" / "test_repeat.py"
CHAIN = TASKS / "PSSA-PRESERVE-001" / "snapshot" / "stage3-formal-r2" / "test_chain.py"
PINS = {
    EXPLICIT: "394A2B4287D31C8EE5FD9AF1D9111B8AB8BF0B99EC28526BBA40788BD4539077",
    REPEAT: "2C60956E1B9E431E65EC6E86C255BA33CD8A47C95CFE871D798F7AC93B01A3C5",
    CHAIN: "21AB5FA066065424225651305D8043EE3E3D07D22EB0910C75245A273C66FE74",
}
BASE = ("entry entryWritten manifestOk utilityStart utilityEnd jsonStart jsonEnd mgmtStart "
        "importStart importEnd mgmtDone pre preDone parser module pssaStart pssaEnd loaded "
        "invoke returned post postDone seal afterSave").split()
LATER = "entry pre preDone parser module loaded invoke returned post postDone seal afterSave".split()
LABELS = [mode + "." + name for mode, names in (("Base", BASE), ("Help", LATER),
                                                ("Reserved", LATER)) for name in names]


def new_root(kind, folder=None):
    path = (folder or ROOT / "target") / ("pph-" + kind + "-" + uuid4().hex)
    path.mkdir()
    return path


def checked(path):
    blob = path.read_bytes()
    if sha256(blob).hexdigest().upper() != PINS[path]:
        raise AssertionError(f"frozen test changed: {path.name}")
    return blob.decode("utf8").replace("\r\n", "\n")


def once(source, old, new):
    if source.count(old) != 1:
        raise AssertionError(f"ambiguous fixture boundary: {old!r}")
    return source.replace(old, new)


def module(path, source, name, **extra):
    mod = ModuleType(name)
    mod.__file__ = str(path)
    mod.__dict__.update(extra)
    if name == "__main__":
        sys.modules[name] = mod
    exec(compile(source, str(path), "exec"), mod.__dict__)
    return mod


def pex():
    return module(EXPLICIT, checked(EXPLICIT), "frozen_pex")


def candidate(key="synthetic-pph", baseline=None):
    import repeat

    legacy = pex()
    baseline = baseline or ROOT / "tasks" / "PSSA-PIPELINE-V2-001"
    future = (datetime.now(timezone.utc) + timedelta(minutes=10)).isoformat(timespec="seconds")
    arg = SimpleNamespace(id=key, until=future, baseline=str(baseline))
    area = baseline.parents[1] / "target" / "pssa-runs" / key
    sources = legacy.sources()
    # The old manifest, inventory and every restored source get separate pins.
    pins = [baseline / "old-manifest", baseline / "inventory",
            *(baseline / "snapshot" / name for name in sources)]
    with patch.object(repeat, "restore", return_value=(sources, pins)):
        return repeat.generate(arg, area)


def packed(ticks):
    return b"".join(struct.pack("<Bq", idx, tick) for idx, tick in enumerate(ticks, 1))


def add_chain_bytes(virtual, proof, run):
    """Construct independently from the serial receipt; no production encoder."""
    mode = proof["mode"]
    names = BASE if mode == "Base" else LATER
    first = {"Base": 1, "Help": 25, "Reserved": 37}[mode]
    path = run / (proof["caseId"] + ".phase.bin")
    existing = virtual.get(path, b"")
    assert len(existing) == (first - 1) * 9
    previous = proof["ticks"]["entry"]
    for idx, name in enumerate(names, first):
        previous = (proof["afterSaveTick"] if name == "afterSave" else
                    proof["ticks"].get(name, previous))
        existing += struct.pack("<Bq", idx, previous)
    virtual[path] = existing


def extend_chain(raw):
    source = checked(CHAIN)
    if raw.decode("utf8").replace("\r\n", "\n") != source:
        raise AssertionError("unexpected orchestration fixture")
    source = once(source, 'CFG = dict(root=', 'CFG = dict(frequency=g.HZ, root=')
    anchor = '    with (patch.object(g, "load_file", load),'
    source = once(source, anchor, '    import phase\n'
                  '    with (patch.object(phase, "read_series", lambda path, _plain: load(path, 433)),\n'
                  '          patch.object(g, "load_file", load),')
    anchor = '            if case == "digest" and len(calls) == 1:'
    return once(source, anchor, '            add_chain_bytes(virtual, proof, f.RUN)\n' + anchor)


def legacy(which):
    sys.argv.pop(1)
    if which == "--legacy-explicit":
        source = checked(EXPLICIT)
        source = once(source, '"render.py", "repeat.py", "supervise.py"}',
                      '"render.py", "repeat.py", "supervise.py", "phase.py"}')
        source = once(source, "self.assertEqual(len(program_sha), 5)",
                      "self.assertEqual(len(program_sha), 6)")
        module(EXPLICIT, source, "__main__")
    else:
        source = checked(REPEAT)
        anchor = "                    control = ModuleType("
        source = once(source, anchor, '                    if script.name == "test_chain.py":\n'
                      '                        source = extend_chain(source)\n' + anchor)
        anchor = "                    control.__file__ ="
        source = once(source, anchor, "                    control.add_chain_bytes = add_chain_bytes\n" + anchor)
        module(REPEAT, source, "__main__", extend_chain=extend_chain, add_chain_bytes=add_chain_bytes)


class DecodeTests(unittest.TestCase):
    def test_missing_partial_complete_and_equal_ticks(self):
        from phase import decode
        ticks = (2000,) * 48
        for n in range(49):
            with self.subTest(n=n):
                expected = "missing" if n == 0 else "complete" if n == 48 else "partial"
                self.assertEqual(decode(packed(ticks[:n]), 2000, 1800, 1000),
                                 (expected, ticks[:n]))
        self.assertEqual(decode(None, 2000, 1800, 1000), ("missing", ()))

    def test_one_bad_record_discards_that_record_and_all_later_records(self):
        from phase import decode
        ticks = (2000, 2100, 2200)
        prefix = packed(ticks)
        for wrong in [struct.pack("<Bq", i, 2300) for i in (0, 2, 3, 5, 49, 255)] + [
                struct.pack("<Bq", 4, 2199), struct.pack("<Bq", 4, 11000)]:
            with self.subTest(wrong=wrong):
                self.assertEqual(decode(prefix + wrong + struct.pack("<Bq", 5, 2500),
                                        2000, 1800, 1000), ("corrupt", ticks))
        for n in range(1, 9):
            self.assertEqual(decode(prefix + bytes(n), 2000, 1800, 1000), ("corrupt", ticks))
        all_ticks = (2000,) * 48
        self.assertEqual(decode(packed(all_ticks) + b"x", 2000, 1800, 1000), ("corrupt", all_ticks))

    def test_origin_or_clock_cannot_be_guessed(self):
        from phase import decode
        for start, batch, hz in ((0, 1, 1), (1, 2, 1), (1, 0, 1), (1, 1, 0),
                                 (True, 1, 1), (1, 1, False), (1, 1, 0.5)):
            with self.subTest(clock=(start, batch, hz)):
                self.assertEqual(decode(packed([2]), start, batch, hz), ("corrupt", ()))
        for start, batch, edge in ((1000, 1000, 10000), (29000, 1000, 31000)):
            for tick, valid in ((start-1, False), (start, True), (edge-1, True), (edge, False)):
                self.assertEqual(decode(packed([tick]), start, batch, 1000),
                                 ("partial", (tick,)) if valid else ("corrupt", ()))


class CandidateTests(unittest.TestCase):
    def test_actual_generation_binds_six_programs_and_runtime_phase(self):
        files = candidate()
        req = json.loads(files.pop("request.json"))
        names = {"bindings.py", "management.py", "render.py", "repeat.py", "supervise.py", "phase.py"}
        self.assertEqual(req["programs"], {name: sha256((TOOLS / name).read_bytes()).hexdigest().upper()
                                          for name in names})
        self.assertEqual(files["runtime/phase.py"], (TOOLS / "phase.py").read_bytes())
        self.assertEqual(req["generated"], {p: sha256(b).hexdigest().upper() for p, b in files.items()})
        self.assertIn(b"Write-AnalysisPhase", files["runtime/Invoke-Serial.ps1"])
        self.assertNotIn(b"Write-AnalysisPhase", pex().generated()["runtime/Invoke-Serial.ps1"])
        assigns = {node.targets[0].id: ast.literal_eval(node.value)
                   for node in ast.parse(files["runtime/official.py"]).body
                   if isinstance(node, ast.Assign) and isinstance(node.targets[0], ast.Name)
                   and node.targets[0].id == "ADDITIONAL"}
        self.assertEqual(len(assigns["ADDITIONAL"]), 44)
        self.assertEqual(len(set(assigns["ADDITIONAL"])), 44)
        for expected in (*[TOOLS / n for n in names],
                         ROOT / "target" / "pssa-runs" / "synthetic-pph" / "runtime" / "phase.py"):
            self.assertIn(str(expected), assigns["ADDITIONAL"])

    def test_candidate_binding_requires_143_unique_pins(self):
        original = checked(EXPLICIT)
        adapted = once(original, "range(42)", "range(44)")
        adapted = once(adapted, 'len(current["pins"]), 141', 'len(current["pins"]), 143')
        anchor = '        code = source["runtime/official.py"]'
        adapted = once(adapted, anchor, '        import phase\n'
                       '        code = phase.instrument_official(source["runtime/official.py"])')
        ctrl = module(EXPLICIT, adapted, "candidate_binding_control")
        ctrl.BindingControls("test_fixed_management_pins_join_the_legacy_identity_scope").debug()

    def test_missing_or_duplicate_instrumentation_boundary_is_rejected(self):
        from phase import instrument
        ps = pex().generated()["runtime/Invoke-Serial.ps1"]
        anchor = b"$State.flags.invokeReturned = $true"
        self.assertEqual(ps.count(anchor), 1)
        for broken in (ps.replace(anchor, b"# absent"), ps + b"\n" + anchor):
            with self.assertRaises(ValueError):
                instrument(broken, ROOT, "synthetic-pex-a")


def stop_on_denial(exc):
    if isinstance(exc, PermissionError) or isinstance(exc, SystemExit) and exc.code in (4, 5):
        os._exit(exc.code if isinstance(exc, SystemExit) else 4)


class StopOnDenial(unittest.TextTestResult):
    def addError(self, test, err):
        stop_on_denial(err[1])
        super().addError(test, err)

    def addSubTest(self, test, subtest, err):
        if err:
            stop_on_denial(err[1])
        super().addSubTest(test, subtest, err)


if __name__ == "__main__":
    try:
        if sys.argv[1:2] in (["--legacy-explicit"], ["--legacy-repeat"]):
            legacy(sys.argv[1])
        elif sys.argv[1:] == ["--emit-ps"]:
            sys.stdout.buffer.write(candidate()["runtime/Invoke-Serial.ps1"])
        elif sys.argv[1:2] == ["--live-writer"]:
            from test_phase_live import live_writer
            live_writer(sys.argv[2:], candidate()["runtime/Invoke-Serial.ps1"])
        else:
            from test_phase_timing import TimingTests
            from test_phase_replay import ReplayTests
            unittest.main(failfast=True, testRunner=unittest.TextTestRunner(resultclass=StopOnDenial,
                                                                              failfast=True, verbosity=2))
    except BaseException as exc:
        stop_on_denial(exc)
        raise
