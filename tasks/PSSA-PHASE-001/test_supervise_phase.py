"""R2 controls for retained recovery evidence at the outer deadline and old requests."""

from contextlib import redirect_stderr, redirect_stdout
from copy import deepcopy
import importlib.util
from io import StringIO
import json
import os
from pathlib import Path
import sys
from types import ModuleType, SimpleNamespace
import unittest
from unittest.mock import patch

try:
    from test_phase import ROOT, TOOLS, StopOnDenial, stop_on_denial
    from test_phase_timing import Evidence, digest, encode, pin, save
except PermissionError:
    os._exit(4)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def equal(left, right, message):
    require(encode(left) == encode(right), message)


class Supervision:
    """Use real run(), claimed(), verify() with in-memory storage and a simulated child."""
    def __init__(self, *, after=None, code=0, audit_error=None, write_fault=None):
        self.root = ROOT / "target" / "synthetic-pph-r2-memory"
        runtime = self.root / "runtime"
        self.start, self.hz = 1000, 100
        self.limit = self.start + 30*self.hz
        self.after = self.limit-1 if after is None else after
        self.now = self.start
        self.write_fault = write_fault
        self.audit_error = audit_error
        self.events = []
        self.emitted = []
        self.claim = self.root / "claim.json"
        self.finish = self.root / "finish.json"
        self.saved = self.root / "saved.json"
        self.terminal = runtime / "terminal.json"
        self.packet = dict(synthetic="validated record packet")
        self.arg_sha = "A"*64
        self.run_id = "PV2-synthetic-supervise"
        args = [sys.executable, "-B", "-E", "-S", str(runtime / "record.py"), "record", self.arg_sha]
        self.process = dict(argv=args, pid=41, start=self.start+1, end=self.start+10, exit=code,
                            reason=None, active=0, enrolled=True, eof=[True, True], flags=8704,
                            limit=512*1024**2, peak=12345, stdout=(encode(self.packet)+b"\n").hex(),
                            stderr="")
        self.files = {
            self.claim: encode(dict(start=self.start, runId=self.run_id, manifest=self.arg_sha)),
            self.terminal: encode(dict(start=self.start+2, process=dict(end=self.start+9))),
        }
        g = SimpleNamespace(PY=Path(sys.executable), HZ=self.hz, check_time=self.check_time,
                            measured=self.measured, TICK=self.tick, store_new=self.store,
                            positive=lambda n: type(n) is int and n > 0, exact=equal,
                            keys=lambda obj, names: equal(sorted(obj), sorted(names.split()), "keys"),
                            ms=lambda lo,hi: 1000*(hi-lo)/self.hz)
        official = ModuleType("official")
        official.g, official.require, official.file_ref, official.read = g, require, self.file_ref, self.read
        record = ModuleType("record")
        record.f = SimpleNamespace(HERE=runtime, ID=self.run_id, packet_from=self.packet_from, emit=self.emit)
        record.SHA, record.LOG, record.audit = self.arg_sha, self.terminal, self.audit
        source = TOOLS / "supervise.py"
        spec = importlib.util.spec_from_file_location("pph_synthetic_supervisor", source)
        self.supervisor = importlib.util.module_from_spec(spec)
        with patch.dict(sys.modules, {"record":record, "official":official}):
            spec.loader.exec_module(self.supervisor)

    def file_ref(self, path):
        self.events.append(("ref", path))
        return dict(path=str(path), **pin(self.files[path]))

    def read(self, path):
        self.events.append(("read", path))
        return json.loads(self.files[path])

    def store(self, path, obj):
        self.events.append(("write", path))
        require(path not in self.files, "unexpected rewrite")
        if path.name == self.write_fault:
            self.files[path] = b"partial"
            raise OSError("synthetic storage interruption")
        self.files[path] = encode(obj)
        return dict(path=str(path), **pin(self.files[path]))

    def check_time(self, start):
        self.events.append(("check_time", self.now))
        require(self.now < start+30*self.hz, "synthetic deadline")

    def measured(self, args, until):
        equal(args, self.process["argv"], "child argv")
        equal(until, self.limit, "original cutoff")
        self.now = self.process["end"]
        self.events.append(("child", self.process["exit"]))
        return deepcopy(self.process)

    def audit(self):
        self.events.append(("audit", None))
        if self.audit_error is not None:
            raise self.audit_error
        # The check immediately before sampling can pass independently of
        # whether the next QPC sample crosses the existing cutoff.
        self.now = self.limit-1
        return deepcopy(self.packet)

    def tick(self):
        self.now = self.after
        self.events.append(("tick", self.now))
        return self.now

    def packet_from(self, proc, argv, start, end):
        self.events.append(("packet", None))
        equal(proc["argv"], argv, "bound argv")
        require(start <= proc["start"] <= proc["end"] < end, "child clock")
        return json.loads(bytes.fromhex(proc["stdout"]))

    def emit(self, payload):
        self.events.append(("emit", None))
        self.emitted.append(payload)

    def writes(self):
        return [path for kind, path in self.events if kind == "write"]

    def failed_run(self):
        try:
            status = self.supervisor.run()
        except (ValueError, TimeoutError):
            return
        require(status == 2, "expected non-success")


class SupervisorTests(unittest.TestCase):
    def assert_failed_finish(self, case):
        self.assertEqual(case.writes(), [case.finish])
        self.assertEqual(json.loads(case.files[case.finish]),
                         dict(claim=dict(path=str(case.claim), **pin(case.files[case.claim])),
                              process=case.process, afterReadback=None))
        self.assertNotIn(case.saved, case.files)
        self.assertEqual(case.emitted, [])

    def test_after_readback_at_or_past_cutoff_keeps_recovery_evidence(self):
        for after in (4000,4001):
            with self.subTest(after=after):
                case = Supervision(after=after)
                case.failed_run()
                self.assertIn(("tick",after), case.events)
                self.assert_failed_finish(case)

    def test_one_tick_before_cutoff_still_completes_and_preserves_the_packet(self):
        case = Supervision(after=3999)
        self.assertEqual(case.supervisor.run(), 0)
        self.assertEqual(case.writes(), [case.finish,case.saved])
        self.assertEqual(json.loads(case.files[case.finish])["afterReadback"],3999)
        self.assertEqual(json.loads(case.files[case.saved])["afterSave"],3999)
        self.assertEqual(len(case.emitted),1)
        self.assertEqual((case.emitted[0]["accepted"], case.emitted[0]["terminal"]), (True,case.packet))

    def test_reaped_process_survives_audit_failure(self):
        case = Supervision(audit_error=ValueError("synthetic audit failure"))
        case.failed_run()
        self.assert_failed_finish(case)

    def test_failed_finish_or_saved_write_is_never_retried(self):
        for after, fault, expected in ((3999,"finish.json",["finish.json"]),
                                       (4000,"finish.json",["finish.json"]),
                                       (3999,"saved.json",["finish.json","saved.json"])):
            with self.subTest(after=after, fault=fault):
                case = Supervision(after=after,write_fault=fault)
                with self.assertRaisesRegex(OSError, "synthetic storage interruption"):
                    case.supervisor.run()
                self.assertEqual([p.name for p in case.writes()], expected)
                self.assertEqual(case.files[case.root/fault], b"partial")
                self.assertEqual(case.emitted, [])

    def test_reported_denial_and_exit_five_have_no_followup(self):
        for at in ("child","audit"):
            for code in (4,5):
                with self.subTest(at=at, code=code):
                    error = PermissionError("synthetic audit denial") if code == 4 else SystemExit(5)
                    case = Supervision(code=code if at == "child" else 0,
                                       audit_error=error if at == "audit" else None)
                    before = case.files.copy()
                    out, err = StringIO(), StringIO()
                    with redirect_stdout(out), redirect_stderr(err):
                        try:
                            case.supervisor.run()
                        except PermissionError as exc:
                            if exc.errno is not None or code != 4:
                                stop_on_denial(exc)
                            if at == "audit":
                                self.assertIs(exc,error)
                        except SystemExit as exc:
                            if exc.code != 5 or code != 5:
                                stop_on_denial(exc)
                            if at == "audit":
                                self.assertIs(exc,error)
                        else:
                            self.fail("synthetic stop was suppressed")
                    self.assertEqual(case.events[-1], (at,code if at == "child" else None))
                    self.assertEqual((out.getvalue(),err.getvalue()),("",""))
                    self.assertEqual(case.files,before)
                    self.assertEqual(case.emitted,[])


def cap_fixture(programs, pin_count, *, missing=None):
    old = programs != 6
    evidence = Evidence(old=old)
    request = evidence.root/"request.json"
    req = json.loads(request.read_bytes())
    pins = evidence.manifest["pins"]
    if programs == 4:
        req["programs"].pop("management.py")
        del pins[str(TOOLS/"management.py")]
    if missing == "runtime":
        req["generated"].pop("runtime/phase.py")
        del pins[str(evidence.rt/"phase.py")]
    if missing == "program":
        del pins[str(TOOLS/"phase.py")]
    fillers = sorted(p for p in pins if Path(p).name.startswith("synthetic-dependency-"))
    while len(pins) > pin_count:
        del pins[fillers.pop()]
    while len(pins) < pin_count:
        pins[str(evidence.root/f"r2-inert-pin-{len(pins)}")] = pin(b"synthetic dependency")
    save(request,req)
    pins[str(request)] = pin(request.read_bytes())
    save(evidence.man,evidence.manifest)
    evidence.sha = digest(evidence.man.read_bytes())
    return evidence


class HistoricalTimingTests(unittest.TestCase):
    def test_two_historical_program_and_pin_sets_show_no_timing(self):
        for program_count, pin_count in ((4,138),(5,141)):
            with self.subTest(programs=program_count,pins=pin_count):
                case = cap_fixture(program_count,pin_count)
                code, result, _ = case.invoke(no_phase=True)
                self.assertEqual((code,result["inputs"],result["formalVerdict"],result["reason"]),
                                 (0,[],None,"時刻記録なし"))

    def test_mixed_historical_and_damaged_current_sets_are_rejected(self):
        for n,pins,missing in ((4,141,None),(5,138,None),(6,143,"program"),(6,143,"runtime")):
            with self.subTest(programs=n,pins=pins,missing=missing):
                case = cap_fixture(n,pins,missing=missing)
                code, result, _ = case.invoke(no_phase=True)
                self.assertEqual(code,2)
                self.assertEqual((result["inputs"],result["formalVerdict"]),([],None))
                self.assertNotEqual(result["reason"],"時刻記録なし")


if __name__ == "__main__":
    try:
        unittest.main(testRunner=unittest.TextTestRunner(verbosity=2, resultclass=StopOnDenial))
    except BaseException as exc:
        stop_on_denial(exc)
        raise
