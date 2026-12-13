"""Read-only CLI controls over a newly constructed synthetic supervision tree."""

from contextlib import ExitStack, redirect_stderr, redirect_stdout
from datetime import datetime
from hashlib import sha256
from io import BytesIO, TextIOWrapper
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

from test_phase import LABELS, ROOT, TOOLS, candidate, new_root, packed, stop_on_denial

INPUTS = (("CollectorCopy", 43826, "0C8870451286024F8580E5C89B47DC0EC7257F130873CE8FE106A44782A18278"),
          ("AssertionsCopy", 13163, "AFA82E807179DF852ECCB05D5A8C8F3919B9B1C4C9D981CFA0CD6F368FE824F4"))
MODES = ("Base", "Help", "Reserved")
SECRET = "SYNTHETIC-DIAGNOSTIC-DO-NOT-PRINT"


def encode(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(",", ":"), sort_keys=True).encode()


def digest(data):
    return sha256(data).hexdigest().upper()


def pin(data):
    return dict(length=len(data), sha256=digest(data))


def ref(path):
    return dict(path=str(path), **pin(path.read_bytes()))


def save(path, doc):
    path.write_bytes(encode(doc))


def change(path, **fields):
    doc = json.loads(path.read_bytes())
    doc.update(fields)
    save(path, doc)


def process(argv, pid, start, end, code, **extra):
    return dict(argv=argv, pid=pid, start=start, end=end, exit=code, enrolled=True,
                active=0, eof=[True, True], flags=8704, limit=512*1024**2, peak=100000,
                peakActive=1, processes=1, terminated=0, reason=None, descendant=None,
                stdout="", stderr="", **extra)


class Evidence:
    def __init__(self, *, old=False):
        self.root = new_root("timing", ROOT / "target" / "pssa-runs")
        self.key = self.root.name
        self.id = "PV2-" + self.key
        self.area = self.root / "stage3" / self.key
        self.run = self.area / "run-01"
        self.run.mkdir(parents=True)
        self.rt = self.root / "runtime"
        self.rt.mkdir()
        self.man = self.area / "manifest.json"
        self.baseline = ROOT / "tasks" / "PSSA-PIPELINE-V2-001"
        self.host = str(self.root / "synthetic-host" / "pwsh.exe")
        self.batch, self.start, self.hz = 100000, 101000, 1000
        self.until = "2026-01-01T00:00:00+09:00"
        files = candidate(self.key)
        req = json.loads(files.pop("request.json"))
        req.update(until=self.until)
        if old:
            req["programs"].pop("phase.py")
            req["generated"].pop("runtime/phase.py")
            files.pop("runtime/phase.py")
        save(self.root / "request.json", req)
        self.inputs = [dict(id=name, length=n, sha256=h, path=str(self.root / (name+".ps1")))
                       for name, n, h in INPUTS]
        self.manifest = dict(schemaVersion=2, contract="PV2-serial-v1", frequency=self.hz,
                             cwd=str(ROOT), runId=self.id, root=str(self.area), host=self.host,
                             stopAt=datetime.fromisoformat(self.until).timestamp(),
                             inputs=self.inputs, modes=list(MODES), limits=[256, 2097152, 65536],
                             argv=self.child("id", "SHA256", "inputQPC", "batchQPC"),
                             pins={str(self.root / "request.json"): pin((self.root / "request.json").read_bytes()),
                                   **{str(self.root / n): pin(b) for n, b in files.items()},
                                   **{str(TOOLS / n): pin((TOOLS / n).read_bytes()) for n in req["programs"]},
                                   sys.executable: {"length": 100, "sha256": "F"*64}})
        pins = self.manifest["pins"]
        for idx in range((141 if old else 143) - len(pins)):
            pins[str(self.root / f"synthetic-dependency-{idx}")] = pin(f"pin-{idx}".encode())
        save(self.man, self.manifest)
        self.sha = digest(self.man.read_bytes())
        self.claim = self.root / "claim.json"
        self.finish = self.root / "finish.json"
        self.journal = self.run / "CollectorCopy.process.json"
        self.origin = self.run / "CollectorCopy.phase.json"
        self.binary = self.run / "CollectorCopy.phase.bin"
        if old:
            return
        save(self.claim, dict(start=99000, runId=self.id, manifest=self.sha))
        self.frame = process(self.py("record.py", "record"), 11, 99010, 111000, 2)
        save(self.finish, dict(afterReadback=None, claim=ref(self.claim), process=self.frame))
        save(self.rt / "terminal.json", dict(start=99015,
             process=process(self.py("report.py"), 12, 99020, 110950, 2)))
        save(self.area / "launch.json", dict(start=99030,
             process=process(self.py("official.py", "launch"), 13, 99040, 110920, 1)))
        save(self.area / "reserved.json", dict(batch=self.batch, frequency=self.hz,
             runId=self.id, manifest=self.sha, contract="PV2-serial-v1",
             child=self.py("official.py", "child", batch=True),
             verify=self.py("official.py", "verify", batch=True)))
        save(self.area / "witness.json", process(self.py("official.py", "verify", batch=True),
                                                 14, 100010, 110800, 1))
        save(self.area / "outer.json", process(self.py("official.py", "child", batch=True),
                                               15, 100020, 110700, 2))
        self.proc = process(self.child("CollectorCopy", self.sha, self.start, self.batch),
                            16, 101100, 110000, 2, protocolError=None, sent=[])
        self.proc["reason"] = "deadline"
        self.proc["stderr"] = SECRET.encode().hex()
        save(self.journal, dict(events=[], process=self.proc))
        self.slots = [i["id"]+"-"+m for i in self.inputs for m in MODES]
        (self.run / self.slots[0]).mkdir()
        save(self.run / "collection.json", dict(schemaVersion=2, contract="PV2-serial-v1",
             runId=self.id, manifest=self.sha, start=self.batch, count=0, inputs=[],
             planned=self.slots, reserved=self.slots[:1], processes=[ref(self.journal)],
             missing=[self.slots[0]+"/"+s for s in ("raw.json", "result.json")],
             notRun=self.slots[1:], accepted=False, complete=False,
             firstFailure=dict(type="ValueError", message=SECRET), failureEvidence={self.slots[0]: {}}))
        save(self.origin, dict(version=1, runId=self.id, manifest=self.sha, caseId="CollectorCopy",
                               inputSha256=INPUTS[0][2], inputLength=INPUTS[0][1],
                               start=self.start, batch=self.batch, frequency=self.hz))
        self.ticks = list(range(101200, 101216))
        self.binary.write_bytes(packed(self.ticks))

    def py(self, script, *action, batch=False):
        return [sys.executable, "-B", "-E", "-S", str(self.rt/script), *action, self.sha,
                *([str(self.batch)] if batch else [])]

    def child(self, case, sha, start, batch):
        return [self.host, "-NoLogo", "-NoProfile", "-NonInteractive", "-File", str(self.rt/"Invoke-Serial.ps1"),
                "-Manifest", str(self.man), "-Digest", sha, "-CaseId", case, "-Mode", "Base",
                "-InputTick", str(start), "-BatchTick", str(batch), "-RecordLimit", "256",
                "-RawLimit", "2097152", "-FailureLimit", "65536"]

    def update_process(self, **fields):
        self.proc.update(fields)
        save(self.journal, dict(process=self.proc, events=[]))
        change(self.run / "collection.json", processes=[ref(self.journal)])

    def continuation(self, stages, *, fault=None, second=False):
        """Independent pipe receipts and actual sent strings for each transition."""
        stops = (24, 36, 48)
        last = stops[stages-1]
        case, size, input_sha = INPUTS[int(second)]
        start = self.start + (2000 if second else 0)
        pid = 17 if second else 16
        journal, origin, binary = [self.run / (case+suffix) for suffix in
                                   (".process.json", ".phase.json", ".phase.bin")]
        save(origin, dict(version=1, runId=self.id, manifest=self.sha, caseId=case,
                          inputSha256=input_sha, inputLength=size, start=start,
                          batch=self.batch, frequency=self.hz))
        ticks = [start+200+n*20 for n in range(last + int(stages != 3))]
        data = packed(ticks)
        binary.write_bytes(data)
        receipts, events, sent = [], [], []
        budget = 2097152
        for stage, count in enumerate(stops[:stages]):
            mode = MODES[stage]
            raw, result = b"{}", b'{"synthetic":true}'
            slot = self.run / (case+"-"+mode)
            slot.mkdir(exist_ok=True)
            (slot / "raw.json").write_bytes(raw)
            (slot / "result.json").write_bytes(result)
            if stage < 2:
                (self.run / (case+"-"+MODES[stage+1])).mkdir(exist_ok=True)
            budget -= len(raw)
            offsets = ("entry", "parser", "module", "loaded", "invoke", "post", "seal")
            proof = dict(schemaVersion=2, runId=self.id, caseId=case, mode=mode, pid=pid,
                         resultSha256=digest(result), resultLength=len(result),
                         rawLength=len(raw), rawSha256=digest(raw), afterSaveTick=ticks[count-1],
                         ticks={k:ticks[LABELS.index(mode+"."+k)] for k in offsets},
                         flags=dict.fromkeys(("moduleReady","invokeStarted","invokeReturned","captureComplete",
                                              "postBindingsMatched","savedWithinDeadline"), True),
                         counts=dict.fromkeys(("ordinary","engineOccurrences","engineGroups","unknown",
                                               "signal","auxiliary"), 0),
                         captureStatus="Complete", gateStatus="PASS", primaryError=None, secondaryErrors=[], missing=[])
            permit = None
            if stage < 2:
                permit = f"NEXT|{pid}|{MODES[stage+1]}|{digest(result)}|256|{budget}|65536\n"
                sent.append(permit)
            receipts.append(encode(proof)+b"\r\n")
            events.append(dict(mode=mode, received=ticks[count-1]+2, ready=ticks[count-1]+4, proposed=permit,
                               phase={"metadata":ref(origin),
                                      "prefix":dict(path=str(binary), **pin(data[:count*9]))}))
        if fault == "proposed-only":
            sent.pop()
        if fault == "different-send":
            sent[-1] = sent[-1].replace("|256|", "|255|")
        proc = dict(self.proc, pid=pid, start=start+100, argv=self.child(case,self.sha,start,self.batch),
                    sent=sent, stdout=b"".join(receipts).hex())
        if stages == 3:
            proc.update(end=ticks[-1]+10, exit=0, reason=None, stderr="")
        save(journal, dict(events=events, process=proc))
        total = 3*int(second)+min(stages+1,3)
        logs = [ref(self.run/(name+".process.json")) for name, _, _ in INPUTS[:1+int(second)]]
        change(self.run / "collection.json", processes=logs, reserved=self.slots[:total],
               notRun=self.slots[total:])

    def success(self):
        self.continuation(3)
        self.continuation(3, second=True)
        # Saved telemetry for each enclosing process after normal exit.
        for path in (self.area/"outer.json", self.area/"witness.json"):
            change(path, exit=0)
        for path in (self.area/"launch.json", self.rt/"terminal.json", self.finish):
            doc = json.loads(path.read_bytes())
            doc["process"]["exit"] = 0
            if path == self.finish:
                doc["afterReadback"] = doc["process"]["end"] + 1
            save(path,doc)
        change(self.run/"collection.json", complete=True, accepted=True, notRun=[], missing=[],
               firstFailure=None, failureEvidence=None)
        save(self.root/"saved.json", dict(finish=ref(self.finish), afterSave=111002))
        save(self.root/"observed.json", dict(claim=digest(self.claim.read_bytes()),
                                             end=111003, exit=0, receipt="A"*64))

    def invoke(self, *, no_phase=False, synthetic_exit=None):
        import repeat
        reads = []
        before = self.snapshot()
        op = Path.open
        stdout, stderr = BytesIO(), BytesIO()
        def guarded(path, mode="r", *args, **kwargs):
            if any(c in mode for c in "wa+x"):
                raise AssertionError("reader attempted mutation")
            if no_phase and ".phase." in path.name:
                raise AssertionError("opened phase evidence before recovery gate")
            reads.append(path)
            return op(path, mode, *args, **kwargs)
        with ExitStack() as stack:
            for name in ("generate", "restore", "store", "dispatch", "observe", "counter"):
                stack.enter_context(patch.object(repeat, name, side_effect=AssertionError(name)))
            stack.enter_context(patch("subprocess.Popen", side_effect=AssertionError("process")))
            stack.enter_context(patch.object(Path, "open", guarded))
            out = TextIOWrapper(stdout, encoding="utf8", write_through=True)
            err = TextIOWrapper(stderr, encoding="utf8", write_through=True)
            with redirect_stdout(out), redirect_stderr(err):
                try:
                    code = repeat.main(["timing","--baseline",str(self.baseline),"--id",self.key,
                                        "--until",self.until,"--sha256",self.sha])
                except SystemExit as exc:
                    if exc.code != synthetic_exit:
                        stop_on_denial(exc)
                    code = exc.code
                except PermissionError as exc:
                    # Only an explicit, instrumented synthetic status may produce 4.
                    if synthetic_exit != 4 or self.finish not in reads or exc.errno is not None:
                        stop_on_denial(exc)
                    code = 4
            output = stdout.getvalue()
            errors = stderr.getvalue()
            out.detach()
            err.detach()
        if code in (4,5) and code != synthetic_exit:
            import os
            os._exit(code)
        if self.snapshot() != before:
            raise AssertionError("read-only evidence changed")
        if any(marker in output + errors for marker in (SECRET.encode(), str(self.root).encode(),
                                                       self.inputs[0]["path"].encode())):
            raise AssertionError("timing disclosed sensitive content")
        return code, json.loads(output) if output else None, reads

    def snapshot(self):
        return {p.relative_to(self.root): p.read_bytes() if p.is_file() else None for p in self.root.rglob("*")}


class TimingTests(unittest.TestCase):
    def test_second_input_without_journal_respects_the_previous_child_end(self):
        for reason in ("deadline","cancel"):
            e = Evidence()
            e.continuation(3)
            scanner = json.loads(e.journal.read_bytes())["process"]
            earliest = scanner["end"]
            # The controller was interrupted after reserving the next Base slot.
            # Its enclosing record Job was reaped with both pipes at EOF.
            e.frame.update(reason=reason, end=129000)
            change(e.finish, process=e.frame)
            (e.run/"collection.json").unlink()
            (e.run/"AssertionsCopy-Base").mkdir()
            case, length, sha = INPUTS[1]
            origin = e.run/(case+".phase.json")
            binary = e.run/(case+".phase.bin")
            for outcome, start, first_tick in (("valid",earliest,earliest+5),
                                                ("meta-overlap",earliest-1,earliest+5),
                                                ("point-overlap",earliest-4,earliest-1)):
                with self.subTest(stop=reason, outcome=outcome):
                    save(origin, dict(version=1, runId=e.id, manifest=e.sha, caseId=case,
                                      inputSha256=sha, inputLength=length, start=start,
                                      batch=e.batch, frequency=e.hz))
                    binary.write_bytes(packed([first_tick, first_tick+20]))
                    code, report, _ = e.invoke()
                    first, second = report["inputs"]
                    self.assertEqual((first["status"],first["count"]),("complete",48))
                    if outcome == "valid":
                        self.assertEqual((code,second["status"],second["count"],second["last"]),
                                         (0,"partial",2,"Base.entryWritten"))
                    else:
                        self.assertEqual((code,second["status"],second["points"],second["last"]),
                                         (2,"corrupt",[],None))

    def test_malformed_saved_receipt_cannot_authorize_a_later_entry(self):
        for n in (1,2):
            e = Evidence()
            e.continuation(n)
            journal = json.loads(e.journal.read_bytes())
            original = bytes.fromhex(journal["process"]["stdout"]).splitlines()
            edge = (24,36)[n-1]
            # One valid control per input phase establishes that its actual permit
            # and every other binding in this fixture are usable.
            code, result, _ = e.invoke()
            self.assertEqual((code,result["inputs"][0]["count"]), (0,edge+1))
            def remove(field):
                return lambda p: p.pop(field)
            variants = [(f"missing-{key}",remove(key)) for key in json.loads(original[n-1])]
            variants.extend([
                ("extra",lambda p:p.update(unbound=True)),
                ("extra-tick",lambda p:p["ticks"].update(extra=p["afterSaveTick"])),
                ("extra-count",lambda p:p["counts"].update(extra=0)),
                ("extra-flag",lambda p:p["flags"].update(extra=True)),
                ("raw-hash-type",lambda p:p.update(rawSha256=7)),
                ("raw-hash-shape",lambda p:p.update(rawSha256="g"*64)),
                ("result-hash",lambda p:p.update(resultSha256="!"*64)),
                ("result-length-bool",lambda p:p.update(resultLength=True)),
                ("result-length-zero",lambda p:p.update(resultLength=0)),
                ("result-length-negative",lambda p:p.update(resultLength=-1)),
                ("result-length-over",lambda p:p.update(resultLength=2097152+65536+1)),
                ("raw-length-bool",lambda p:p.update(rawLength=True)),
                ("raw-length-over",lambda p:p.update(rawLength=2097153)),
            ])
            for name, mutate in variants:
                with self.subTest(before=MODES[n], fault=name):
                    proof = json.loads(original[n-1])
                    mutate(proof)
                    lines = list(original)
                    lines[n-1] = encode(proof)
                    journal["process"]["stdout"] = (b"\r\n".join(lines)+b"\r\n").hex()
                    save(e.journal,journal)
                    change(e.run/"collection.json", processes=[ref(e.journal)])
                    code, report, _ = e.invoke()
                    row = report["inputs"][0]
                    self.assertEqual((code,row["status"],report["formalVerdict"]), (2,"corrupt",None))
                    self.assertLessEqual(row["count"],edge)
                    self.assertNotIn(LABELS[edge],[pt["label"] for pt in row["points"]])

    def test_two_complete_inputs_are_displayed_without_issuing_formal_success(self):
        e = Evidence()
        e.success()
        code, report, _ = e.invoke()
        self.assertEqual(code, 0)
        self.assertIsNone(report["formalVerdict"])
        self.assertEqual([r["caseId"] for r in report["inputs"]], [row[0] for row in INPUTS])
        for row in report["inputs"]:
            self.assertEqual((row["status"],row["count"],row["last"]), ("complete",48,LABELS[-1]))
            self.assertEqual([pt["label"] for pt in row["points"]], LABELS)
            self.assertEqual([pt["elapsedMs"] for pt in row["points"]], [200+i*20 for i in range(48)])
            self.assertEqual([pt["deltaMs"] for pt in row["points"]], [None]+[20]*47)

    def test_valid_permit_is_required_to_report_help_and_reserved_entry(self):
        for n in (1,2):
            for fault in (None,"proposed-only","different-send"):
                with self.subTest(stages=n, fault=fault):
                    e = Evidence()
                    e.continuation(n, fault=fault)
                    code, report, _ = e.invoke()
                    first = report["inputs"][0]
                    limit = (24,36)[n-1]
                    if fault is None:
                        self.assertEqual((code,first["status"],first["count"],first["last"]),
                                         (0,"partial",limit+1,LABELS[limit]))
                    else:
                        self.assertEqual(code, 2)
                        self.assertLessEqual(first["count"], limit)
                        self.assertNotIn(LABELS[limit], [p["label"] for p in first["points"]])

    def test_legacy_absence_and_partial_new_capability_are_distinguished(self):
        old = Evidence(old=True)
        status, report, _ = old.invoke(no_phase=True)
        self.assertEqual((status, report["inputs"], report["formalVerdict"]), (0, [], None))
        e = Evidence()
        req = json.loads((e.root / "request.json").read_bytes())
        req["programs"].pop("phase.py")
        save(e.root / "request.json", req)
        e.manifest["pins"][str(e.root/"request.json")] = pin((e.root/"request.json").read_bytes())
        save(e.man, e.manifest)
        e.sha = digest(e.man.read_bytes())
        self.assertEqual(e.invoke(no_phase=True)[0], 2)

    def test_reaped_timeout_reports_only_saved_prefix_and_later_input_status(self):
        e = Evidence()
        code, report, _ = e.invoke()
        self.assertEqual(code, 0)
        self.assertIsNone(report["formalVerdict"])
        first, second = report["inputs"]
        self.assertEqual((first["caseId"], first["status"], first["last"], first["count"]),
                         ("CollectorCopy", "partial", "Base.pssaStart", 16))
        self.assertEqual((second["caseId"], second["status"], second["last"], second["count"]),
                         ("AssertionsCopy", "notRun", None, 0))
        self.assertEqual(first["points"], [dict(id=i+1, label=LABELS[i],
                                                elapsedMs=t-e.start, deltaMs=1 if i else None)
                                           for i, t in enumerate(e.ticks)])
        (e.run / "collection.json").unlink()
        self.assertEqual(e.invoke()[1]["inputs"][1]["status"], "missing")

    def test_reaped_cancel_preserves_only_observations_and_never_retries(self):
        e = Evidence()
        e.update_process(reason="cancel")
        before = e.snapshot()
        code, report, _ = e.invoke()
        self.assertEqual((code,report["inputs"][0]["count"],report["formalVerdict"]), (0,16,None))
        self.assertEqual(e.snapshot(), before)

    def test_corrupt_metadata_does_not_claim_time_or_last_point(self):
        for values in (dict(caseId="AssertionsCopy"), dict(frequency=0), dict(start=123),
                       dict(inputSha256=INPUTS[1][2]), dict(manifest="D"*64)):
            with self.subTest(fields=values):
                e = Evidence()
                change(e.origin, **values)
                code, report, _ = e.invoke()
                self.assertEqual(code, 2)
                row = report["inputs"][0]
                self.assertEqual((row["status"], row["count"], row["last"], row["points"]), ("corrupt",0,None,[]))

    def test_unreceipted_observations_must_fit_actual_process_lifetime(self):
        for bad in ("before", "after"):
            with self.subTest(bound=bad):
                e = Evidence()
                # Keep both mutations inside the work window and monotone.
                e.update_process(end=105000)
                ticks = ([e.proc["start"]-1, *e.ticks[1:]] if bad == "before" else
                         [*e.ticks[:-1], e.proc["end"]+1])
                e.binary.write_bytes(packed(ticks))
                code, report, _ = e.invoke()
                self.assertEqual(code, 2)
                row = report["inputs"][0]
                self.assertEqual((row["status"], row["count"]), ("corrupt",0 if bad == "before" else 15))

    def test_recovery_unknown_never_opens_phase_files(self):
        for change_to in ({"active":1}, {"eof":[True,False]}, {"enrolled":False},
                          {"flags":0}, {"limit":1}, {"argv":["foreign"]}, {"end":98000}):
            with self.subTest(defect=change_to):
                e = Evidence()
                change(e.finish, process=e.frame | change_to)
                code, report, _ = e.invoke(no_phase=True)
                self.assertEqual(code, 2)
                self.assertEqual(report["inputs"], [])
        e = Evidence()
        e.finish.unlink()
        self.assertEqual(e.invoke(no_phase=True)[0], 2)
        e = Evidence()
        (e.rt / "terminal.json").unlink()
        self.assertEqual(e.invoke(no_phase=True)[0], 2)

    def test_synthetic_four_five_stop_at_first_observation_without_output(self):
        for filename in ("finish", "input"):
            for code in (4,5):
                with self.subTest(location=filename, code=code):
                    e = Evidence()
                    if filename == "finish":
                        change(e.finish, process=e.frame | {"exit":code})
                    else:
                        e.update_process(exit=code)
                    status, report, reads = e.invoke(no_phase=True, synthetic_exit=code)
                    self.assertEqual((status, report), (code, None))
                    self.assertEqual(reads[-1], e.finish if filename == "finish" else e.journal)

    def test_partial_record_and_missing_or_empty_are_distinct(self):
        e = Evidence()
        e.binary.write_bytes(packed(e.ticks) + b"\x11\xff")
        code, report, _ = e.invoke()
        self.assertEqual((code, report["inputs"][0]["status"], report["inputs"][0]["count"]), (2,"corrupt",16))
        for remove in (False, True):
            if remove:
                e.binary.unlink()
            else:
                e.binary.write_bytes(b"")
            code, report, _ = e.invoke()
            row = report["inputs"][0]
            self.assertEqual((code,row["status"],row["last"],row["points"]), (0,"missing",None,[]))
