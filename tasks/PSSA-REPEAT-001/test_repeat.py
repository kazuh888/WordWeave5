"""Independent U2b controls. The analyzer and its supervisors never launch."""

from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from hashlib import sha256
import importlib
import json
import os
from pathlib import Path
from shutil import copytree
import stat
from subprocess import CompletedProcess
import sys
from types import ModuleType, SimpleNamespace
import unittest
from unittest.mock import patch
from uuid import uuid4


CHECKOUT = Path(__file__).resolve().parents[2]
CWD = Path.cwd()
BASELINE = CWD / "tasks" / "PSSA-PIPELINE-V2-001"
BASELINE_MANIFEST = BASELINE / "stage3" / "formal-r2" / "manifest.json"
BASELINE_SHA = "B4D615EAF72BCB716D244A1FD4DCABA9E79CB585F0B1EB6567EA40065ABA339E"
PRESERVATION = CHECKOUT / "tasks" / "PSSA-PRESERVE-001"
OUTPUT = CWD / "target" / "pssa-runs"
FIXED_INPUTS = [
    ("CollectorCopy", 43826, "0C8870451286024F8580E5C89B47DC0EC7257F130873CE8FE106A44782A18278"),
    ("AssertionsCopy", 13163, "AFA82E807179DF852ECCB05D5A8C8F3919B9B1C4C9D981CFA0CD6F368FE824F4"),
]
TEST_ROOTS = set()
SYNTHETIC_REFUSAL = False


def stop_on_denial(error):
    if isinstance(error, PermissionError) or (
        isinstance(error, SystemExit) and error.code == 4
    ):
        os._exit(4)


def forbidden_spawn(*args, **kwargs):
    raise AssertionError("a test attempted to start a real process")


def audit_guard(event, args):
    file_events = {"open", "os.listdir", "os.scandir", "os.mkdir", "os.remove",
                   "os.rmdir", "os.rename", "os.link", "os.symlink", "os.chmod"}
    if SYNTHETIC_REFUSAL and event in file_events:
        raise AssertionError("additional file operation after synthetic refusal")
    if event in {"subprocess.Popen", "_winapi.CreateProcess", "os.system",
                 "os.startfile", "os.startfile/2", "os.exec", "os.spawn",
                 "os.posix_spawn"}:
        forbidden_spawn()
    if event == "exec":
        source = Path(args[0].co_filename)
        if source.is_absolute() and source.is_relative_to(BASELINE):
            raise AssertionError("a test attempted to execute historical code")

    targets = ()
    if event == "open":
        path, _, flags = args
        writing = os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC | os.O_APPEND
        if flags & writing and not isinstance(path, int):
            targets = (path,)
    elif event in {"os.mkdir", "os.remove", "os.rmdir", "os.chmod"}:
        targets = args[:1]
    elif event in {"os.rename", "os.link", "os.symlink"}:
        targets = args[:2]
    for target in targets:
        path = Path(os.path.abspath(os.fsdecode(target)))
        if event == "os.mkdir" and path == OUTPUT:
            continue
        if not any(path.is_relative_to(root) for root in TEST_ROOTS):
            raise AssertionError("file mutation outside isolated test roots")


class StopOnDenialResult(unittest.TextTestResult):
    def addError(self, test, err):
        stop_on_denial(err[1])
        super().addError(test, err)

    def addSubTest(self, test, subtest, err):
        if err is not None:
            stop_on_denial(err[1])
        super().addSubTest(test, subtest, err)


def digest(data):
    return sha256(data).hexdigest().upper()


def write_json(path, value):
    path.write_bytes(encode(value))


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"),
                      sort_keys=True, allow_nan=False).encode("utf-8")


def file_ref(path):
    data = path.read_bytes()
    return dict(path=str(path), sha256=digest(data), length=len(data))


def future_until():
    return (datetime.now(timezone.utc) + timedelta(minutes=5)).isoformat(timespec="seconds")


def tree(folder):
    def fail(error):
        raise error

    result = {}
    if folder.exists():
        for parent, dirs, files in os.walk(folder, onerror=fail):
            for name in dirs + files:
                path = Path(parent, name)
                result[path.relative_to(folder)] = path.read_bytes() if name in files else None
    return result


@contextmanager
def module_directory(directory, argv):
    """Give generated controls their own module names and explicit argv."""
    names = {path.stem for path in directory.glob("*.py")}
    previous = {name: sys.modules.pop(name) for name in names if name in sys.modules}
    with (patch.object(sys, "path", [str(directory), *sys.path]),
          patch.object(sys, "argv", argv)):
        try:
            yield
        except BaseException as error:
            stop_on_denial(error)
            raise
        finally:
            for name in names:
                sys.modules.pop(name, None)
            sys.modules.update(previous)


class RepeatControls(unittest.TestCase):
    def setUp(self):
        self.until = future_until()
        sys.path.insert(0, str(CHECKOUT / "tools" / "pssa"))
        self.addCleanup(sys.path.pop, 0)
        self.repeat = importlib.import_module("repeat")

    def new_id(self, length=None):
        random = "u2b-" + uuid4().hex
        key = random if length is None else random.ljust(length, "k")
        self.assertFalse((OUTPUT / key).exists())
        TEST_ROOTS.add(OUTPUT / key)
        return key

    def cli(self, action, key, *, until=None, sha=None, baseline=BASELINE,
            synthetic_refusal=False):
        args = [action, "--baseline", str(baseline), "--id", key,
                "--until", self.until if until is None else until]
        if sha is not None:
            args.extend(["--sha256", sha])
        try:
            if action in ("prepare", "review"):
                with patch.object(self.repeat.subprocess, "run",
                                  side_effect=self.read_only_dispatch):
                    code = self.repeat.main(args)
            else:
                code = self.repeat.main(args)
        except BaseException as error:
            if synthetic_refusal and SYNTHETIC_REFUSAL and (
                isinstance(error, PermissionError)
                or (isinstance(error, SystemExit) and error.code == 4)
            ):
                return 4
            stop_on_denial(error)
            raise
        if code == 4 and not (synthetic_refusal and SYNTHETIC_REFUSAL):
            os._exit(4)
        return code

    def read_only_dispatch(self, command, *, check, capture_output=False):
        executable, bytecode, environment, site, script, action, *args = command
        self.assertEqual((executable, bytecode, environment, site),
                         (sys.executable, "-B", "-E", "-S"))
        self.assertIs(check, False)
        self.assertIn(action, ("prepare", "review"))
        path = Path(script)
        self.assertIn(path.parent.parent, TEST_ROOTS)
        self.assertEqual((path.parent.name, path.name), ("runtime", "official.py"))
        with module_directory(path.parent, command[4:]):
            official = importlib.import_module("official")
            self.assertEqual(Path(official.__file__), path)
            return CompletedProcess(command, official.main([action, *args]))

    def rejects(self, call, *args, **kwargs):
        try:
            code = call(*args, **kwargs)
        except (ValueError, FileExistsError, FileNotFoundError, NotADirectoryError):
            return
        except SystemExit as error:
            stop_on_denial(error)
            code = error.code
        self.assertIs(type(code), int)
        self.assertNotEqual(code, 0)
        self.assertNotEqual(code, 4)

    def prepare(self, key=None):
        if key is None:
            key = self.new_id()
        self.assertEqual(self.cli("prepare", key), 0)
        manifest = OUTPUT / key / "stage3" / key / "manifest.json"
        return key, manifest, digest(manifest.read_bytes())

    def test_fresh_reservations_keep_fixed_inputs_pins_and_old_manifest(self):
        old_bytes = BASELINE_MANIFEST.read_bytes()
        self.assertEqual(digest(old_bytes), BASELINE_SHA)
        before = json.loads(old_bytes)
        self.assertEqual(len(before["pins"]), 97)
        first, a, sha_a = self.prepare()
        first_saved = tree(OUTPUT / first)
        second, b, sha_b = self.prepare()
        self.assertNotEqual(sha_a, sha_b)
        for key, path, sha in ((first, a, sha_a), (second, b, sha_b)):
            with self.subTest(key=key):
                manifest = json.loads(path.read_bytes())
                self.assertEqual(manifest["runId"], "PV2-" + key)
                self.assertEqual(Path(manifest["root"]), path.parent)
                self.assertEqual(Path(manifest["cwd"]), CWD)
                self.assertEqual(manifest["stopAt"], datetime.fromisoformat(self.until).timestamp())
                self.assertEqual([(item["id"], item["length"], item["sha256"])
                                  for item in manifest["inputs"]], FIXED_INPUTS)
                for field in ("schemaVersion", "contract", "inputs", "rules", "modes",
                              "limits", "deadlinesMs", "settingsAbsent", "module",
                              "modulePathHash", "host", "effective"):
                    self.assertEqual(manifest[field], before[field], field)
                self.assertGreater(len(manifest["pins"]), len(before["pins"]))
                self.assertEqual({pin: manifest["pins"][pin] for pin in before["pins"]},
                                 before["pins"])
                self.assertEqual(set(p.name for p in path.parent.iterdir()), {"manifest.json"})
                self.assertFalse((OUTPUT / key / "claim.json").exists())
                snapshot = tree(OUTPUT / key)
                self.assertEqual(self.cli("review", key, sha=sha), 0)
                self.assertEqual(tree(OUTPUT / key), snapshot)
        self.assertEqual(tree(OUTPUT / first), first_saved)
        self.assertEqual(BASELINE_MANIFEST.read_bytes(), old_bytes)

    def test_id_boundary_and_malicious_components_reject_before_reservation(self):
        key, _, _ = self.prepare(self.new_id(124))
        absent = self.new_id()
        for bad in ("", ".", "..", "NUL", "nul", "con", "aux", "prn", "com1", "lpt1",
                    "bad--id", "bad_id", key.upper(), absent + ".", absent + " ",
                    "x/" + absent, "x\\" + absent, "../" + absent, "..\\" + absent,
                    r"C:\outside", str(OUTPUT / absent), absent + "x" * 125):
            with self.subTest(value=bad):
                self.rejects(self.cli, "prepare", bad)
                self.assertFalse((OUTPUT / absent).exists())

    def test_relative_unresolved_and_public_snapshot_baselines_have_no_fallback(self):
        key = self.new_id()
        for path in (Path("tasks") / BASELINE.name, BASELINE / "does-not-exist",
                     PRESERVATION / "snapshot", BASELINE / ".." / BASELINE.name):
            with self.subTest(path=path):
                self.rejects(self.cli, "prepare", key, baseline=path)
                self.assertFalse((OUTPUT / key).exists())

    def test_other_checkout_keeps_original_input_and_settings_context(self):
        checkout = OUTPUT / self.new_id()
        tools = checkout / "tools" / "pssa"
        copytree(CHECKOUT / "tools" / "pssa", tools)
        copytree(PRESERVATION, checkout / "tasks" / PRESERVATION.name,
                 ignore=lambda folder, names: set(names) - {"inventory.json", "snapshot"}
                 if Path(folder) == PRESERVATION else set())
        old = json.loads(BASELINE_MANIFEST.read_bytes())
        with module_directory(tools, [str(tools / "repeat.py")]):
            alternate = importlib.import_module("repeat")
            with patch.object(self, "repeat", alternate):
                key, path, sha = self.prepare()
                self.assertEqual(self.cli("review", key, sha=sha), 0)
        manifest = json.loads(path.read_bytes())
        self.assertEqual(Path(manifest["cwd"]), CWD)
        self.assertEqual(manifest["inputs"], old["inputs"])
        self.assertEqual(manifest["settingsAbsent"], old["settingsAbsent"])
        self.assertIn(str(tools / "repeat.py"), manifest["pins"])
        self.assertNotIn(str(CHECKOUT / "tools" / "pssa" / "repeat.py"), manifest["pins"])

    def test_malformed_and_expired_deadlines_leave_no_reservation(self):
        key = self.new_id()
        for deadline in ("2026-12-12", "2099-01-01T01:02:03", "2099-01-01T01:02+00:00",
                         "2099-01-01T01:02:60+00:00", "2099-01-01T01:02:03+24:00",
                         "Infinity", "2000-01-01T00:00:00+00:00"):
            with self.subTest(until=deadline):
                self.rejects(self.cli, "prepare", key, until=deadline)
                self.assertFalse((OUTPUT / key).exists())

    def test_duplicate_prepare_preserves_ready_and_partial_directories(self):
        ready, _, _ = self.prepare()
        partial = self.new_id()
        partial_root = OUTPUT / partial
        partial_root.mkdir()
        (partial_root / "request.json").write_bytes(b"partial")
        for key in (ready, partial):
            with self.subTest(key=key):
                before = tree(OUTPUT / key)
                self.rejects(self.cli, "prepare", key)
                self.assertEqual(tree(OUTPUT / key), before)

    def test_historical_run_id_cannot_be_reserved(self):
        prior = BASELINE_MANIFEST.read_bytes()
        root = OUTPUT / "formal-r2"
        current = tree(root)
        self.rejects(self.cli, "prepare", "formal-r2")
        self.assertEqual(tree(root), current)
        self.assertEqual(BASELINE_MANIFEST.read_bytes(), prior)

    def test_prepare_save_failure_consumes_reservation_without_repair(self):
        key = self.new_id()
        root = OUTPUT / key
        target = root / "runtime" / "rules.txt"
        real_open = Path.open
        reached = []

        def fail(path, mode="r", *args, **kwargs):
            if path == target and "x" in mode:
                reached.append(path)
                raise FileExistsError("synthetic exclusive-save collision")
            return real_open(path, mode, *args, **kwargs)

        with patch.object(Path, "open", fail):
            self.rejects(self.cli, "prepare", key)
        self.assertEqual(reached, [target])
        before = tree(root)
        self.assertTrue(before, "a prepared partial directory must remain")
        self.assertNotIn(target.relative_to(root), before)
        self.rejects(self.cli, "prepare", key)
        self.assertEqual(tree(root), before)

    def test_prepare_loser_cannot_write_after_winner_reserves_id(self):
        key = self.new_id()
        root = OUTPUT / key
        mkdir = Path.mkdir
        interleaved = False

        def reserve(path, *args, **kwargs):
            nonlocal interleaved
            result = mkdir(path, *args, **kwargs)
            if path == root and not interleaved:
                interleaved = True
                self.assertEqual(tree(root), {})
                self.rejects(self.cli, "prepare", key)
                self.assertEqual(tree(root), {})
            return result

        with patch.object(Path, "mkdir", reserve):
            self.prepare(key)
        self.assertTrue(interleaved, "the overlap must occur after the exclusive mkdir")

    def test_mismatched_sha_or_deadline_cannot_review_or_spawn(self):
        key, _, sha = self.prepare()
        wrong = "A" * 64 if sha != "A" * 64 else "B" * 64
        later = (datetime.fromisoformat(self.until) + timedelta(seconds=1)).isoformat()
        root = OUTPUT / key
        before = tree(root)
        with patch.object(self.repeat.subprocess, "run", side_effect=forbidden_spawn) as spawn:
            for action in ("review", "run"):
                for kwargs in (dict(sha="invalid"), dict(sha=wrong),
                               dict(sha=sha, until=later)):
                    with self.subTest(action=action, **kwargs):
                        self.rejects(self.cli, action, key, **kwargs)
            spawn.assert_not_called()
        self.assertEqual(tree(root), before)

    def test_recomputed_sha_does_not_authorize_edited_manifest(self):
        key, manifest, _ = self.prepare()
        doc = json.loads(manifest.read_bytes())
        doc["runId"] = "PV2-formal-r2"
        write_json(manifest, doc)
        before = tree(OUTPUT / key)
        self.rejects(self.cli, "review", key, sha=digest(manifest.read_bytes()))
        self.assertEqual(tree(OUTPUT / key), before)

    def test_review_rejects_mutated_missing_and_additional_runtime_files(self):
        key, _, sha = self.prepare()
        root = OUTPUT / key
        rules = root / "runtime" / "rules.txt"
        self.assertEqual(self.cli("review", key, sha=sha), 0)
        original = rules.read_bytes()
        rules.write_bytes(bytes([original[0] ^ 1]) + original[1:])
        self.rejects(self.cli, "review", key, sha=sha)
        rules.unlink()
        self.rejects(self.cli, "review", key, sha=sha)
        rules.write_bytes(original)
        self.assertEqual(self.cli("review", key, sha=sha), 0)
        extra = root / "runtime" / "untracked-control.py"
        extra.write_bytes(b"raise AssertionError('unbound module')")
        before = tree(root)
        self.rejects(self.cli, "review", key, sha=sha)
        self.assertEqual(tree(root), before)

    def test_new_binding_rechecks_original_input_digest(self):
        key, _, sha = self.prepare()
        old = json.loads(BASELINE_MANIFEST.read_bytes())
        target = Path(old["inputs"][0]["path"])
        original_read = Path.read_bytes
        reads = []

        def changed(path):
            data = original_read(path)
            if path == target:
                reads.append(path)
                return bytes([data[0] ^ 1]) + data[1:]
            return data

        with patch.object(Path, "read_bytes", changed):
            self.rejects(self.cli, "review", key, sha=sha)
        self.assertTrue(reads, "the fixed input drift must be exercised")
        self.assertEqual(self.cli("review", key, sha=sha), 0)

    def test_new_binding_rechecks_settings_absence(self):
        key, manifest, sha = self.prepare()
        candidate = CWD / "PSScriptAnalyzerSettings.psd1"
        self.assertIn(str(candidate), json.loads(manifest.read_bytes())["settingsAbsent"])
        original = Path.lstat
        seen = []

        def settings_now_present(path, *args, **kwargs):
            if path == candidate:
                seen.append(path)
                return original(manifest)
            return original(path, *args, **kwargs)

        root = OUTPUT / key
        before = tree(root)
        with patch.object(Path, "lstat", settings_now_present):
            self.rejects(self.cli, "review", key, sha=sha)
            self.assertTrue(seen, "the original settings candidate must be inspected")
        self.assertEqual(tree(root), before)
        self.assertEqual(self.cli("review", key, sha=sha), 0)

    def test_reparse_and_fixed_input_alias_of_generated_file_rejected(self):
        key, _, sha = self.prepare()
        root = OUTPUT / key
        target = root / "runtime" / "official.py"
        original = Path.lstat
        old = json.loads(BASELINE_MANIFEST.read_bytes())
        original_input = original(Path(old["inputs"][0]["path"]))
        before = tree(root)

        for kind in ("reparse", "inode"):
            hit = []

            def changed(path, *args, **kwargs):
                info = original(path, *args, **kwargs)
                if path != target:
                    return info
                hit.append(path)
                fields = {name: getattr(info, name) for name in dir(info) if name.startswith("st_")}
                if kind == "reparse":
                    fields["st_file_attributes"] |= stat.FILE_ATTRIBUTE_REPARSE_POINT
                else:
                    fields.update(st_dev=original_input.st_dev, st_ino=original_input.st_ino)
                return SimpleNamespace(**fields)

            with self.subTest(kind=kind), patch.object(Path, "lstat", changed):
                self.rejects(self.cli, "review", key, sha=sha)
                self.assertTrue(hit, "the simulated file identity must be inspected")
        self.assertEqual(tree(root), before)

    def test_interrupted_run_claim_blocks_reentry_and_preserves_partial_evidence(self):
        key, _, sha = self.prepare()
        root = OUTPUT / key
        claim = root / "claim.json"
        partial = root / "runtime" / "terminal.json"
        invocations = []

        def cancel(argv, *, check, capture_output=False):
            invocations.append(argv)
            self.assertEqual(len(invocations), 1, "the losing invocation must not launch")
            self.assertIs(check, False)
            self.assertEqual(Path(argv[-3]), root / "runtime" / "supervise.py")
            self.assertEqual(argv[-2:], ["run", sha])
            proof = json.loads(claim.read_bytes())
            self.assertEqual(proof["runId"], "PV2-" + key)
            self.assertEqual(proof["manifest"], sha)
            self.assertGreater(proof["start"], 0)
            before = tree(root)
            self.rejects(self.cli, "run", key, sha=sha)
            self.assertEqual(tree(root), before)
            partial.write_bytes(b"synthetic interrupted terminal")
            raise KeyboardInterrupt

        with patch.object(self.repeat.subprocess, "run", side_effect=cancel) as start:
            try:
                self.rejects(self.cli, "run", key, sha=sha)
            except KeyboardInterrupt:
                pass
            self.assertEqual(start.call_count, 1)
        before = tree(root)
        with patch.object(self.repeat.subprocess, "run", side_effect=forbidden_spawn) as start:
            self.rejects(self.cli, "run", key, sha=sha)
            start.assert_not_called()
        self.assertEqual(tree(root), before)
        self.assertEqual(partial.read_bytes(), b"synthetic interrupted terminal")

    def test_synthetic_exit_four_stops_after_initial_child_dispatch(self):
        global SYNTHETIC_REFUSAL
        key, _, sha = self.prepare()
        root = OUTPUT / key
        observed = {}
        lstat, stat_file = Path.lstat, Path.stat

        def refuse(argv, *, check, capture_output=False):
            global SYNTHETIC_REFUSAL
            observed.update(tree(root))
            self.assertIn(Path("claim.json"), observed)
            SYNTHETIC_REFUSAL = True
            return CompletedProcess(argv, 4, stdout=b"", stderr=b"")

        def no_later_lstat(path, *args, **kwargs):
            self.assertFalse(SYNTHETIC_REFUSAL, "lstat after refusal")
            return lstat(path, *args, **kwargs)

        def no_later_stat(path, *args, **kwargs):
            self.assertFalse(SYNTHETIC_REFUSAL, "stat after refusal")
            return stat_file(path, *args, **kwargs)

        with (patch.object(self.repeat.subprocess, "run", side_effect=refuse) as start,
              patch.object(Path, "lstat", no_later_lstat),
              patch.object(Path, "stat", no_later_stat)):
            try:
                code = self.cli("run", key, sha=sha, synthetic_refusal=True)
            finally:
                SYNTHETIC_REFUSAL = False
            self.assertEqual(code, 4)
            self.assertEqual(start.call_count, 1)
        self.assertEqual(tree(root), observed)

    def test_supervisor_audit_requires_native_exit_and_post_save_tick(self):
        key, _, sha = self.prepare()
        root = OUTPUT / key
        runtime = root / "runtime"
        terminal = runtime / "terminal.json"
        claim, finish, saved = (root / (name + ".json") for name in ("claim", "finish", "saved"))
        with module_directory(runtime, [str(runtime / "supervise.py"), "audit", sha]):
            supervisor = importlib.import_module("supervise")
            hz = supervisor.g.HZ
            start = 10 * hz
            run_id = "PV2-" + key
            write_json(claim, dict(start=start, manifest=sha, runId=run_id))
            write_json(terminal, dict(start=start + 2, process=dict(end=start + 3)))
            inner = dict(reportExit=0, reportMs=1.0, externalMs=2.0,
                         evidence=file_ref(terminal),
                         receipt=dict(runId=run_id, manifest=sha, accepted=True))
            packet = encode(inner) + b"\n"
            argv = [sys.executable, "-B", "-E", "-S", str(runtime / "record.py"), "record", sha]
            child = dict(argv=argv, pid=101, exit=0, active=0, reason=None, protocolError=None,
                         stdout=packet.hex(), stderr="", eof=[True, True],
                         start=start + 1, end=start + 4, enrolled=True, flags=8704,
                         limit=512 * 1024**2, peak=1024, sent=[])
            claim_ref = file_ref(claim)

            def seal(process=child, finish_tick=start + 5, save_tick=start + 6,
                     claim_link=claim_ref):
                write_json(finish, dict(claim=claim_link, process=process,
                                        afterReadback=finish_tick))
                write_json(saved, dict(finish=file_ref(finish), afterSave=save_tick))

            with patch.object(supervisor.r, "audit", return_value=inner):
                seal()
                before = tree(root)
                accepted = supervisor.audit()
                self.assertIs(accepted["accepted"], True)
                self.assertEqual(accepted["runId"], run_id)
                self.assertEqual(accepted["manifest"], sha)
                self.assertEqual(accepted["afterSave"], start + 6)
                self.assertEqual(tree(root), before)

                for name, alteration in (
                    ("missing finish", lambda: finish.unlink()),
                    ("missing saved", lambda: saved.unlink()),
                    ("wrong claim", lambda: seal(claim_link=dict(claim_ref, path=str(root / "other.json")))),
                    ("no native exit", lambda: seal(process=dict(child, exit=2))),
                    ("EOF missing", lambda: seal(process=dict(child, eof=[True, False]))),
                    ("no child packet", lambda: seal(process=dict(child, stdout=""))),
                    ("saved before exit", lambda: seal(save_tick=start + 3)),
                    ("end at exactly 30s", lambda: seal(save_tick=start + 30 * hz)),
                ):
                    with self.subTest(case=name):
                        seal()
                        alteration()
                        before = tree(root)
                        self.rejects(supervisor.audit)
                        self.assertEqual(tree(root), before)

            seal()
            legacy = BASELINE / "stage3-formal-r2" / "terminal.json"
            old = legacy.read_bytes()
            terminal.write_bytes(old)
            before = tree(root)
            with self.assertRaisesRegex(ValueError, "process exit or telemetry"):
                supervisor.audit()
            self.assertEqual(tree(root), before)
            self.assertEqual(legacy.read_bytes(), old)

    def outer_run_fixture(self, key, sha, hz, elapsed_ticks):
        root = OUTPUT / key
        terminal = root / "runtime" / "terminal.json"
        finish, saved = (root / (name + ".json") for name in ("finish", "saved"))
        claim = root / "claim.json"
        start = 10 * hz
        packet = {}

        def supervisor(command, *, check, capture_output):
            self.assertIs(check, False)
            self.assertIs(capture_output, True)
            self.assertEqual(command[-2:], ["run", sha])
            write_json(terminal, {"synthetic": True})
            write_json(finish, {"claim": file_ref(claim)})
            write_json(saved, {"finish": file_ref(finish), "afterSave": start + 3})
            packet.update(runId="PV2-" + key, manifest=sha, accepted=True, afterSave=start + 3,
                          elapsedMs=3000 / hz, evidence=file_ref(saved), terminal={"synthetic": True})
            return CompletedProcess(command, 0, stdout=encode(packet) + b"\n", stderr=b"")

        with (patch.object(self.repeat.subprocess, "run", side_effect=supervisor) as spawn,
              patch.object(self.repeat, "counter", side_effect=[start, start + elapsed_ticks])):
            if elapsed_ticks < 30 * hz:
                self.assertEqual(self.cli("run", key, sha=sha), 0)
            else:
                self.rejects(self.cli, "run", key, sha=sha)
            spawn.assert_called_once()
        return packet

    def test_outer_exit_and_packet_are_bound_to_recomputed_audit(self):
        key, manifest, sha = self.prepare()
        root = OUTPUT / key
        observed = root / "observed.json"
        saved = root / "saved.json"
        hz = json.loads(manifest.read_bytes())["frequency"]
        packet = self.outer_run_fixture(key, sha, hz, elapsed_ticks=4)
        initial = observed.read_bytes()
        self.assertEqual(json.loads(initial), dict(
            claim=digest((root / "claim.json").read_bytes()), exit=0, end=10 * hz + 4,
            receipt=digest(encode(packet) + b"\n"),
        ))

        def audit_packet(command, *, check, capture_output):
            self.assertEqual(command[-2:], ["audit", sha])
            self.assertIs(check, False)
            self.assertIs(capture_output, True)
            return CompletedProcess(command, 0, stdout=encode(packet) + b"\n", stderr=b"")

        before = tree(root)
        with patch.object(self.repeat.subprocess, "run", side_effect=audit_packet) as replay:
            self.assertEqual(self.cli("audit", key, sha=sha), 0)
            replay.assert_called_once()
        self.assertEqual(tree(root), before)

        observed.unlink()
        with patch.object(self.repeat.subprocess, "run", side_effect=forbidden_spawn) as replay:
            self.rejects(self.cli, "audit", key, sha=sha)
            replay.assert_not_called()
        self.assertFalse(observed.exists())
        observed.write_bytes(initial)

        original_saved = saved.read_bytes()
        saved.write_bytes(original_saved + b"\n")
        before = tree(root)
        with patch.object(self.repeat.subprocess, "run", side_effect=audit_packet):
            self.rejects(self.cli, "audit", key, sha=sha)
        self.assertEqual(tree(root), before)
        saved.write_bytes(original_saved)

        packet["terminal"]["synthetic"] = False
        before = tree(root)
        with patch.object(self.repeat.subprocess, "run", side_effect=audit_packet):
            self.rejects(self.cli, "audit", key, sha=sha)
        self.assertEqual(tree(root), before)

    def test_outer_exit_exactly_at_collection_deadline_cannot_record_success(self):
        key, manifest, sha = self.prepare()
        hz = json.loads(manifest.read_bytes())["frequency"]
        self.outer_run_fixture(key, sha, hz, elapsed_ticks=30 * hz)
        self.assertTrue((OUTPUT / key / "saved.json").is_file())
        self.assertFalse((OUTPUT / key / "observed.json").exists())

    def test_ordinary_stops_before_second_input(self):
        key, _, sha = self.prepare()
        runtime = OUTPUT / key / "runtime"
        with module_directory(runtime, [str(runtime / "official.py"), sha]):
            official = importlib.import_module("official")
            batch = official.g.HZ
            ticks = iter(range(batch + 1, batch + 50))
            official.g.store_new(official.AREA / "reserved.json", official.reserved(sha, batch))
            collector = ["CollectorCopy-Base", "CollectorCopy-Help", "CollectorCopy-Reserved"]
            assertions = ["AssertionsCopy-Base", "AssertionsCopy-Help", "AssertionsCopy-Reserved"]
            calls = []
            row = dict(rule="PSAvoidUsingWriteHost", severity="Warning", message="synthetic")

            def collected(_key, _sha, _cfg, item, _batch, _started):
                calls.append(item["id"])
                self.assertEqual(item["id"], "CollectorCopy")
                for name in collector:
                    slot = official.RUN / name
                    slot.mkdir()
                    rows = [row] if name == "CollectorCopy-Base" else []
                    write_json(slot / "raw.json", {"rows": rows})
                    write_json(slot / "result.json", {"diagnostics": len(rows)})
                return dict(id=item["id"], diagnostics=1, rows=[row])

            with (patch.object(official, "collect", side_effect=collected),
                  patch.object(official.g, "TICK", side_effect=ticks)):
                self.assertEqual(official.controller(sha, batch), 2)

            self.assertEqual(calls, ["CollectorCopy"])
            summary = official.RUN / "CollectorCopy.json"
            saved = json.loads(summary.read_bytes())
            self.assertEqual(saved["diagnostics"], 1)
            self.assertEqual(saved["rows"], [row])
            collection = json.loads((official.RUN / "collection.json").read_bytes())
            self.assertIs(collection["accepted"], False)
            self.assertIs(collection["complete"], False)
            self.assertEqual(collection["count"], 1)
            self.assertEqual([link["file"] for link in collection["inputs"]], [file_ref(summary)])
            self.assertEqual(collection["reserved"], collector)
            self.assertEqual(collection["missing"], [])
            self.assertEqual(collection["notRun"], assertions)
            self.assertFalse((official.RUN / "AssertionsCopy.json").exists())

    def test_generated_analysis_controls_keep_prior_policy_and_stop_order(self):
        key, _, sha = self.prepare()
        runtime = OUTPUT / key / "runtime"
        snapshot = PRESERVATION / "snapshot"
        with module_directory(runtime, [str(runtime / "official.py"), sha]):
            official = importlib.import_module("official")
            self.assertEqual(Path(official.__file__).parent, runtime)
            self.assertEqual(official.ID, "PV2-" + key)
            for script, class_name in (
                (snapshot / "stage3-formal-r2" / "test_formal.py", "FormalTerminalControls"),
                (snapshot / "stage3-serial" / "test_serial.py", "PurePassControls"),
                (snapshot / "stage3-formal-r2" / "test_chain.py", None),
            ):
                with self.subTest(control=script.name):
                    source = script.read_bytes()
                    if script.name == "test_formal.py":
                        old = b'runId="PV2-formal-r2"'
                        self.assertEqual(source.count(old), 1)
                        source = source.replace(old, b"runId=official.ID")
                    control = ModuleType("repeat_control_" + script.stem)
                    control.__file__ = str(runtime / script.name)
                    exec(compile(source, str(script), "exec"), control.__dict__)
                    if class_name is None:
                        for case in ("ok", "digest", "exit", "duplicate", "clock", "stale"):
                            with self.subTest(case=case):
                                control.trial(case)
                    else:
                        controls = unittest.defaultTestLoader.loadTestsFromTestCase(
                            getattr(control, class_name))
                        for test in controls:
                            with self.subTest(legacy=test.id()):
                                test.debug()
            for i, limit in enumerate((9000, 10000, 30000)):
                values = [0, 0, 0]
                values[i] = limit - 0.001
                official.g.deadline(*values)
                values[i] = limit
                with self.subTest(limit=limit), self.assertRaises(ValueError):
                    official.g.deadline(*values)


if __name__ == "__main__":
    try:
        import _winapi

        sys.addaudithook(audit_guard)
        with patch.object(_winapi, "CreateProcess", side_effect=forbidden_spawn):
            unittest.main(failfast=True,
                          testRunner=unittest.TextTestRunner(resultclass=StopOnDenialResult))
    except BaseException as error:
        stop_on_denial(error)
        raise
