"""Independent S2 controls: five local mock children, zero PSSA calls."""

from copy import deepcopy
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "stage3-next"))

import gate
import policy
import job_serial


PATH = r"C:\isolated\serial\Probe.psm1"
MODULE = r"C:\isolated\PSScriptAnalyzer.psm1"
SHA = "A" * 64
LIMITS = (256, 2**21, 2**16)
MODES = ("Base", "Help", "Reserved")


class SyntheticDenial(PermissionError):
    """Only this type is an intentional refusal in the transport controls."""


def diagnostic():
    return dict(stream="Diagnostic", rule="PSAvoidUsingWriteHost",
                severity="Warning", start=[4, 1, 40], end=[4, 12, 51],
                extentText="Write-Host x", suppressed=False, suppressionId=None,
                corrections=[], message="Avoid Write-Host", scriptPath=PATH)


def documents(mode, rows=()):
    spec = dict(id="fixture", path=PATH, sha256=SHA, runId="PV2-serial-memory",
                pid=1234, modulePath=MODULE)
    ctx = dict(runId=spec["runId"], caseId=spec["id"], mode=mode,
               pid=spec["pid"], sha256=spec["sha256"],
               parameters=gate.parameters(PATH, mode), parser=[], version="7.6.11",
               edition="Core", modulePath=MODULE, moduleVersion="1.25.0",
               r2="NotApplicable", recordLimit=LIMITS[0], rawLimit=LIMITS[1],
               failureLimit=LIMITS[2])
    records = []
    for seq, row in enumerate(rows, 1):
        records.append(dict(seq=seq, origin="Pipeline",
                            type="Microsoft.Windows.PowerShell.ScriptAnalyzer.Generic.DiagnosticRecord",
                            kind="Diagnostic",
                            fields=dict(RuleName=row["rule"], Severity=row["severity"],
                                        Message=row["message"], ScriptPath=PATH,
                                        StartLine=row["start"][0], StartColumn=row["start"][1],
                                        EndLine=row["end"][0], EndColumn=row["end"][1]),
                            diagnostic=deepcopy(row)))
    counts = dict.fromkeys(gate.COUNTS, 0)
    counts["ordinary"] = len(rows)
    flags = dict.fromkeys(gate.FLAGS, True)
    raw = dict(schemaVersion=2, targetPath=PATH, context=deepcopy(ctx),
               records=records, links=[], overflow=False, truncation=False, missing=[])
    result = dict(schemaVersion=2, targetPath=PATH, context=deepcopy(ctx),
                  gateCandidate=not rows, flags=dict(flags, savedWithinDeadline=False),
                  counts=deepcopy(counts), rawFile=dict(path=r"C:\isolated\serial\raw.json",
                                                     sha256="B" * 64, length=512),
                  links=[], primaryError=None, secondaryErrors=[], missing=[])
    receipt = dict(schemaVersion=2, runId=spec["runId"], caseId=spec["id"],
                   mode=mode, pid=spec["pid"], flags=flags, counts=deepcopy(counts),
                   resultSha256="C" * 64, resultLength=400,
                   rawSha256="B" * 64, rawLength=512, afterSaveTick=1000,
                   captureStatus="Complete", gateStatus="FAIL" if rows else "PASS",
                   missing=[], primaryError=None, secondaryErrors=[])
    return spec, raw, result, receipt


class PurePassControls(unittest.TestCase):
    def validate(self, mode, rows=()):
        values = documents(mode, rows)
        return gate.validate_pass(values[0], mode, *values[1:], LIMITS)

    def test_p01_duplicate_normal_rows_keep_both_occurrences(self):
        same = diagnostic()
        base = self.validate("Base", (same, deepcopy(same)))
        help_rows = self.validate("Help")
        reserved = self.validate("Reserved")
        self.assertEqual(len(base), 2)
        self.assertEqual(policy.multiset(base)[next(iter(policy.multiset(base)))], 2)
        merged = policy.merge(PATH, dict(Base=base, Help=help_rows, Reserved=reserved))
        self.assertEqual(len(merged), 2)
        self.assertEqual(policy.multiset(merged), policy.multiset(base))

    def test_p02_prior_origin_or_sequence_cannot_enter_next_phase(self):
        for change in (lambda raw: raw["records"][0].update(origin="ErrorVariable"),
                       lambda raw: raw["records"][0].update(seq=2)):
            with self.subTest(change=change.__code__.co_firstlineno):
                spec, raw, result, receipt = documents("Base", (diagnostic(),))
                original = deepcopy((spec, raw, result, receipt))
                change(raw)
                altered = deepcopy((spec, raw, result, receipt))
                with self.assertRaises(ValueError):
                    gate.validate_pass(spec, "Base", raw, result, receipt, LIMITS)
                self.assertEqual((spec, raw, result, receipt), altered)
                self.assertNotEqual((spec, raw, result, receipt), original)

    def test_p03_rule_from_base_cannot_be_attributed_to_help(self):
        spec, raw, result, receipt = documents("Help", (diagnostic(),))
        before = deepcopy((spec, raw, result, receipt))
        with self.assertRaises(ValueError):
            gate.validate_pass(spec, "Help", raw, result, receipt, LIMITS)
        self.assertEqual((spec, raw, result, receipt), before)

    def test_p04_error_variable_catch_or_primary_error_cannot_pass(self):
        raw = dict(mode="Base", target=PATH, returned=True, parser=[], limits=[],
                   streams=[], errorVariable=[], caught=None, fault=None)
        for key, value in (("errorVariable", ["prior EV"]), ("caught", "prior catch")):
            with self.subTest(key=key):
                altered = deepcopy(raw)
                altered[key] = value
                before = deepcopy(altered)
                with self.assertRaises(ValueError):
                    policy.check_pass(altered, PATH, "Base")
                self.assertEqual(altered, before)
        spec, raw_doc, result, receipt = documents("Base")
        result["primaryError"] = dict(message="prior exception")
        before = deepcopy((raw_doc, result, receipt))
        with self.assertRaises(ValueError):
            gate.validate_pass(spec, "Base", raw_doc, result, receipt, LIMITS)
        self.assertEqual((raw_doc, result, receipt), before)

    def test_p05_cross_phase_reference_link_cannot_pass(self):
        spec, raw, result, receipt = documents("Base", (diagnostic(),))
        link = dict(fromSeq=1, toSeq=1, relation="SameException")
        raw["links"] = [deepcopy(link)]
        result["links"] = [deepcopy(link)]
        before = deepcopy((raw, result, receipt))
        with self.assertRaises(ValueError):
            gate.validate_pass(spec, "Base", raw, result, receipt, LIMITS)
        self.assertEqual((raw, result, receipt), before)


class JobTransportControls(unittest.TestCase):
    def run_child(self, source, receive):
        argv = [sys.executable, "-B", "-E", "-S", "-c", source]
        cutoff = job_serial.clock() + 9 * job_serial.HZ
        return job_serial.run(argv, str(HERE), cutoff, receive=receive, cap=131072)

    def assert_callsite_rejects(self, proc):
        """Apply the real gate exit check and the serial caller's terminal count rule."""
        self.assertEqual(proc["active"], 0)
        self.assertEqual(proc["eof"], [True, True])
        self.assertEqual(proc["stderr"], b"")
        encoded = dict(proc, stdout=proc["stdout"].hex(), stderr=proc["stderr"].hex())
        with self.assertRaises(ValueError):
            payload = gate.receipt_of(encoded, proc["argv"],
                                      proc["start"] - 1, proc["end"] + 1)
            policy.require(proc["protocolError"] is None and
                           payload.endswith(b"\n") and
                           payload.count(b"\n") == 3, "process response")
            policy.require(len(proc["sent"]) == 2, "actual permits")

    def test_j01_two_approvals_and_terminal_none(self):
        source = ("import sys\n"
                  "o=sys.stdout.buffer; i=sys.stdin.buffer\n"
                  "for frame,ack in ((b'one\\n',b'ACK1\\n'),(b'two\\n',b'ACK2\\n')):\n"
                  " o.write(frame); o.flush()\n"
                  " if i.readline()!=ack: sys.exit(7)\n"
                  "o.write(b'final\\n'); o.flush()\n")
        seen = []

        def receive(pid, start, line):
            seen.append((pid, start, line))
            self.assertEqual(line, (b"one\n", b"two\n", b"final\n")[len(seen) - 1])
            return (b"ACK1\n", b"ACK2\n", None)[len(seen) - 1]

        proc = self.run_child(source, receive)
        self.assertEqual(len(seen), 3)
        self.assertTrue(all(pid == proc["pid"] and start == proc["start"]
                            for pid, start, _ in seen))
        self.assertEqual(proc["stdout"], b"one\ntwo\nfinal\n")
        self.assertEqual(proc["stderr"], b"")
        self.assertEqual((proc["exit"], proc["reason"], proc["eof"], proc["active"]),
                         (0, None, [True, True], 0))
        self.assertTrue(proc["enrolled"])
        self.assertEqual((proc["limit"], proc["flags"]),
                         (job_serial.LIMIT, job_serial.FLAGS))

    def test_j02_permission_rejection_stops_without_ack(self):
        source = ("import sys\n"
                  "sys.stdout.buffer.write(b'first\\n'); sys.stdout.buffer.flush()\n"
                  "sys.stdin.buffer.readline()\n"
                  "sys.stdout.buffer.write(b'after\\n'); sys.stdout.buffer.flush()\n")
        seen = []

        def reject(pid, start, line):
            seen.append(line)
            raise SyntheticDenial("synthetic refusal")

        with self.assertRaisesRegex(SyntheticDenial, "synthetic refusal"):
            self.run_child(source, reject)
        self.assertEqual(seen, [b"first\n"])

    def test_j03_leading_unapproved_output_rejected(self):
        source = ("import sys\n"
                  "sys.stdout.buffer.write(b'NOISE\\n'); sys.stdout.buffer.flush()\n"
                  "sys.stdin.buffer.readline()\n")
        seen = []

        def reject(pid, start, line):
            seen.append(line)
            raise ValueError("unapproved first line")

        proc = self.run_child(source, reject)
        self.assertEqual(proc["reason"], "protocol")
        self.assertIn("unapproved first line", proc["protocolError"])
        self.assertEqual(proc["sent"], [])
        self.assert_callsite_rejects(proc)
        self.assertEqual(seen, [b"NOISE\n"])

    def test_j04_two_lines_before_ack_rejected(self):
        source = ("import sys\n"
                  "sys.stdout.buffer.write(b'first\\nsecond\\n'); sys.stdout.buffer.flush()\n"
                  "sys.stdin.buffer.readline()\n")
        seen = []

        def receive(pid, start, line):
            seen.append(line)
            return b"ACK1\n"

        proc = self.run_child(source, receive)
        self.assertEqual(proc["reason"], "protocol")
        self.assertIn("unexpected additional output", proc["protocolError"])
        self.assertEqual(proc["sent"], [])
        self.assert_callsite_rejects(proc)
        self.assertEqual(seen, [])

    def test_j05_eof_before_terminal_frame_rejected(self):
        source = ("import sys\n"
                  "sys.stdout.buffer.write(b'first\\n'); sys.stdout.buffer.flush()\n")
        seen = []

        def receive(pid, start, line):
            seen.append(line)
            return b"ACK1\n"

        proc = self.run_child(source, receive)
        self.assert_callsite_rejects(proc)
        self.assertLess(proc["stdout"].count(b"\n"), 3)
        self.assertEqual(seen, [b"first\n"])

    def test_j06_expired_before_launch_starts_no_child(self):
        argv = [sys.executable, "-B", "-E", "-S", "-c", "pass"]
        with self.assertRaises(TimeoutError):
            job_serial.run(argv, str(HERE), job_serial.clock() - 1,
                           receive=lambda pid, start, line: None, cap=131072)


if __name__ == "__main__":
    unittest.main(failfast=True)
