"""PEX controls using public sources and synthetic process boundaries."""

import ast
from collections import Counter
from contextlib import ExitStack, nullcontext
from hashlib import sha256
from io import BytesIO
from itertools import chain, count
import json
import os
from pathlib import Path
import subprocess
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import patch

CHECKOUT = Path(__file__).resolve().parents[2]
SNAPSHOT = CHECKOUT / "tasks" / "PSSA-PRESERVE-001" / "snapshot"
TOOLS = CHECKOUT / "tools" / "pssa"
sys.path.insert(0, str(TOOLS))

RUNTIME = "runtime/Invoke-Serial.ps1"
FORMAL = "stage3-formal-r2/Invoke-Serial.ps1"
ROUTE = "stage3-formal-r2/official.py"
JOBS = {"runtime/job.py": "stage3-next/job.py",
        "runtime/job_serial.py": "stage3-serial/job_serial.py"}
PROGRAMS = {"bindings.py", "management.py", "render.py", "repeat.py", "supervise.py"}
UNTIL = "2026-12-13T17:21:47+09:00"
FIXTURE_ROOT = CHECKOUT / "target" / "synthetic-pex"
HOME = FIXTURE_ROOT / "synthetic-powershell"
HOST = HOME / "pwsh.exe"
MANAGEMENT = "Microsoft.PowerShell.Management"
MODULE_PATH_SHA = "EB98F46BB759150B1E83DBBBE2B8474CBDE5FA4EEF740B1E259D398D2616CB5B"
MANIFEST = HOME / "Modules" / MANAGEMENT / (MANAGEMENT + ".psd1")
DLL = HOME / "Microsoft.PowerShell.Commands.Management.dll"
PINS = {
    str(MANIFEST): {"length": 16052, "sha256": "E824426633C295ED111B69702F1D91B76294F2802DBD1D5409F8F7EB1C9322A9"},
    str(DLL): {"length": 1124120, "sha256": "31A8FEAE2ED0C94F75C7973B7EA57A29F56C1FFA6300FFF82564C81EB71AB115"},
}


def read(path):
    try:
        return path.read_bytes()
    except PermissionError:
        os._exit(4)


def sources():
    import render

    return {name: read(SNAPSHOT / name).replace(b"@@PWSH_WIN@@", str(HOME).encode())
            for name in (*render.SOURCES, ROUTE)}


def generated():
    import render

    inputs = sources()
    del inputs[ROUTE]
    return render.render(inputs, FIXTURE_ROOT / "old-baseline", "synthetic-pex-a", UNTIL)


def function(source, name, namespace):
    node, = (item for item in ast.parse(source).body
             if isinstance(item, ast.FunctionDef) and item.name == name)
    exec(compile(ast.Module(body=[node], type_ignores=[]), f"<synthetic {name}>", "exec"), namespace)
    return namespace[name]


def protect_test_scope(event, args):
    if event in {"subprocess.Popen", "_winapi.CreateProcess", "os.system", "os.startfile",
                 "os.startfile/2", "os.exec", "os.posix_spawn", "os.spawn"}:
        raise AssertionError(f"unexpected process launch ({event})")
    if event == "open":
        _path, _mode, flags = args
        if flags & (os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC | os.O_APPEND):
            raise AssertionError("fixture must not write files")
    if event in {"os.mkdir", "os.remove", "os.rmdir", "os.rename", "os.link", "os.symlink", "os.chmod"}:
        raise AssertionError(f"unexpected filesystem mutation ({event})")


class StopOnRealDenial(unittest.TextTestResult):
    def addError(self, test, err):
        stop_on_real_denial(err[1])
        super().addError(test, err)

    def addSubTest(self, test, subtest, err):
        if err is not None:
            stop_on_real_denial(err[1])
        super().addSubTest(test, subtest, err)


def stop_on_real_denial(error):
    if isinstance(error, PermissionError):
        os._exit(4)
    if isinstance(error, SystemExit) and error.code in (4, 5):
        os._exit(error.code)


class SyntheticJob:
    """Execute only the generated run definition, with fake APIs and no file I/O."""

    def __init__(self, *, exitcode, cancel, unreaped=False, pipe_open=False, pipe_error=False):
        self.exitcode = exitcode
        self.cancel = cancel
        self.unreaped = unreaped
        self.pipe_open = pipe_open
        self.pipe_error = pipe_error
        self.events = []
        self.status_observed = False
        self.stopped = False
        self.ticks = chain((1, 2, 3, 4, 9, 10, 11, 12, 13), count(14))
        self.pipes = iter(((201, 202), (203, 204)))
        self.limit = 512 * 1024**2
        self.flags = 0x2000 | 0x200

    def event(self, name, result=None):
        self.events.append(name)
        if self.status_observed and self.exitcode in (4, 5):
            raise AssertionError(f"post-exit operation: {name}")
        return result

    def exit_status(self, _process):
        self.event("exit")
        self.status_observed = True
        return self.exitcode

    def stop(self, *_):
        self.event("stop")
        self.stopped = True
        return True

    def wait(self, _process, timeout):
        self.event(f"wait:{timeout}")
        if timeout == 1000 and self.unreaped:
            self.unreaped = False
            return 1
        return int(self.cancel and not self.stopped)

    def info(self, _job, kind, _cls):
        if kind == 9:
            return self.event("limits", SimpleNamespace(jobLimit=self.limit,
                              basic=SimpleNamespace(flags=self.flags), jobPeak=12))
        active = int("resume" not in self.events or (self.cancel and not self.stopped))
        return self.event("accounting", SimpleNamespace(active=active, total=1, terminated=1))

    def drain(self, _fd, _buffer, _capacity):
        self.event("drain")
        if self.pipe_error:
            raise OSError("synthetic pipe read failed")
        return not self.pipe_open

    def run(self, source):
        def configure(_job, kind, limits, _size):
            return self.event("configure", kind == 9 and limits._obj.jobLimit == self.limit
                              and limits._obj.basic.flags == self.flags)

        def ok(value):
            if not value:
                raise OSError("synthetic API returned false")
            return value

        def member(_process, _job, owned):
            owned._obj.value = True
            return True

        fake_os = SimpleNamespace(pipe=lambda: self.event("pipe", next(self.pipes)),
                                  close=lambda fd: self.events.append(f"close:{fd}"),
                                  devnull="synthetic-null",
                                  set_handle_inheritable=lambda *_: self.event("inherit"))
        fake_winapi = SimpleNamespace(
            CloseHandle=lambda fd: self.events.append(f"close:{fd}"),
            CreateProcess=lambda *_: self.event("create-process", (102, 103, 1000, 0)),
            WaitForSingleObject=self.wait, GetExitCodeProcess=self.exit_status,
            TerminateProcess=lambda *_: self.event("terminate-process"),
        )
        run = function(source, "run", dict(
            ExitStack=ExitStack, os=fake_os, _winapi=fake_winapi,
            create=lambda *_: self.event("create-job", 101), ok=ok,
            info=self.info, Limits=lambda: SimpleNamespace(basic=SimpleNamespace()),
            FLAGS=self.flags, LIMIT=self.limit, HZ=100,
            c=SimpleNamespace(byref=lambda value: SimpleNamespace(_obj=value), sizeof=lambda _: 1),
            configure=configure, assign=lambda *_: self.event("assign", True),
            member=member, B=lambda: SimpleNamespace(value=False), Accounting=object(), Members=object(),
            msvcrt=SimpleNamespace(get_osfhandle=lambda fd: fd),
            sp=SimpleNamespace(STARTUPINFO=lambda **kw: kw, STARTF_USESTDHANDLES=1,
                               STARTF_USESHOWWINDOW=2, SW_HIDE=0, CREATE_NO_WINDOW=4,
                               list2cmdline=lambda argv: " ".join(argv)),
            open=lambda *_: nullcontext(SimpleNamespace(fileno=lambda: 200)),
            clock=lambda: self.event("clock", next(self.ticks)),
            resume=lambda *_: self.event("resume", 1), stop=self.stop,
            time=SimpleNamespace(sleep=lambda _: self.event("sleep")),
            drain=self.drain,
        ))
        return run(["synthetic-child"], FIXTURE_ROOT, 30, cancel_at=9 if self.cancel else None)


class ExitControls(unittest.TestCase):
    def test_each_job_exit_observation_stops_before_followup(self):
        files = generated()
        for name in JOBS:
            for stopped_path in (False, True):
                for code in (4, 5):
                    with self.subTest(job=name, stopped_path=stopped_path, code=code):
                        job = SyntheticJob(exitcode=code, cancel=stopped_path)
                        with self.assertRaises(PermissionError if code == 4 else SystemExit) as caught:
                            job.run(files[name])
                        if code == 4:
                            self.assertEqual(str(caught.exception), "child reported access denial")
                        else:
                            self.assertEqual(caught.exception.code, 5)
                        marker = job.events.index("exit")
                        self.assertEqual(job.events[:marker].count("stop"), int(stopped_path))
                        self.assertEqual(job.events[:marker].count("wait:1000"), int(stopped_path))
                        self.assertCountEqual(job.events[marker + 1:],
                                              ["close:101", "close:102", "close:103", "close:201", "close:203"])

    def test_cancellation_requires_reap_and_pipe_eof(self):
        files = generated()
        for name in JOBS:
            with self.subTest(job=name):
                normal = SyntheticJob(exitcode=0, cancel=False).run(files[name])
                self.assertEqual((normal["exit"], normal["reason"], normal["active"]), (0, None, 0))
                cancelled = SyntheticJob(exitcode=2, cancel=True).run(files[name])
                self.assertEqual((cancelled["reason"], cancelled["active"], cancelled["eof"]),
                                 ("cancel", 0, [True, True]))
                with self.assertRaisesRegex(RuntimeError, "reap"):
                    SyntheticJob(exitcode=2, cancel=True, unreaped=True).run(files[name])
                with self.assertRaisesRegex(RuntimeError, "pipe not reaped"):
                    SyntheticJob(exitcode=2, cancel=True, pipe_open=True).run(files[name])
                broken_pipe = SyntheticJob(exitcode=0, cancel=False, pipe_error=True)
                with self.assertRaisesRegex(OSError, "synthetic pipe read failed"):
                    broken_pipe.run(files[name])
                self.assertEqual(broken_pipe.events.count("stop"), 1)
                self.assertEqual(broken_pipe.events.count("wait:1000"), 1)

    def test_cli_preserves_synthetic_4_and_5_without_any_followup(self):
        import repeat

        def forbidden(*_args, **_kwargs):
            raise AssertionError("post-exit clock, filesystem or observation")

        for action in ("prepare", "review", "run", "audit"):
            for code in (4, 5):
                with self.subTest(action=action, code=code), ExitStack() as scope:
                    command = ["synthetic-child", action]
                    packet = subprocess.CompletedProcess(command, code, b"unexpected output", b"unexpected error")
                    spawn = scope.enter_context(patch.object(repeat.subprocess, "run", return_value=packet))
                    for name in ("counter", "store", "read", "observe"):
                        scope.enter_context(patch.object(repeat, name, side_effect=forbidden))
                    scope.enter_context(patch.object(repeat, "time", SimpleNamespace(time=forbidden)))
                    stdout, stderr = BytesIO(), BytesIO()
                    scope.enter_context(patch.object(repeat, "sys", SimpleNamespace(
                        stdout=SimpleNamespace(buffer=stdout), stderr=SimpleNamespace(buffer=stderr))))
                    self.assertEqual(repeat.dispatch(FIXTURE_ROOT, SimpleNamespace(action=action), command), code)
                    self.assertEqual(spawn.call_count, 1)
                    self.assertEqual((stdout.getvalue(), stderr.getvalue()), (b"", b""))


class GenerationControls(unittest.TestCase):
    def test_management_transform_rejects_missing_and_duplicate_insertion_sites(self):
        import management

        source = sources()[FORMAL]
        boundary = b"function Assert-AnalysisBindings("
        self.assertEqual(source.count(boundary), 1)
        self.assertIn(b"Initialize-Management", management.instrument(source))
        for changed in (source.replace(boundary, b"function BrokenBoundary("), source + boundary):
            with self.assertRaises(ValueError):
                management.instrument(changed)

    def test_management_insertion_preserves_legacy_ps_except_the_approved_spans(self):
        old = sources()[FORMAL].replace(b"'formal-r2'", b"'synthetic-pex-a'").replace(
            b"'PV2-formal-r2'", b"'PV2-synthetic-pex-a'")
        new = generated()[RUNTIME]
        helper_start = new.index(b"function Assert-NoExternalManagementCommands")
        helper_end = new.index(b"function Assert-AnalysisBindings(", helper_start)
        new = new[:helper_start] + new[helper_end:]
        for addition in (
            b"$script:serialManagement = $null\n",
            b"    Assert-ManagementIdentity $Config\n",
            b"        if ($FirstPass) {\n            Initialize-Management $config\n"
            b"        } else {\n            Assert-ManagementIdentity $config\n        }\n",
        ):
            self.assertEqual(new.count(addition), 1)
            new = new.replace(addition, b"", 1)
        self.assertEqual(new, old)

    def test_job_derivatives_only_add_immediate_exit_five(self):
        files = generated()
        for name, old in JOBS.items():
            with self.subTest(job=name):
                before, after = ast.parse(read(SNAPSHOT / old)), ast.parse(files[name])
                removed = Counter()
                for parent in ast.walk(after):
                    for _, value in ast.iter_fields(parent):
                        if not isinstance(value, list):
                            continue
                        for i, item in reversed(list(enumerate(value))):
                            if not isinstance(item, ast.If):
                                continue
                            test = ast.unparse(item.test)
                            body = [ast.unparse(line) for line in item.body]
                            if test == "code == 5" and body == ["raise SystemExit(5)"] and not item.orelse:
                                self.assertGreater(i, 0)
                                self.assertEqual(ast.unparse(value[i - 1].test), "code == 4")
                                removed["exit"] += 1
                                value.pop(i)
                            elif "isinstance(exc, SystemExit)" in test and not item.orelse:
                                self.assertEqual(body, ["return"])
                                self.assertIn("enrolled", test)
                                self.assertIn("exc.code == 5", test)
                                removed["unwind"] += 1
                                if isinstance(item.test, ast.BoolOp) and isinstance(item.test.op, ast.Or):
                                    item.test.values = [part for part in item.test.values
                                                        if "isinstance(exc, SystemExit)" not in ast.unparse(part)]
                                else:
                                    value.pop(i)
                self.assertEqual(removed, {"exit": 2, "unwind": 1})
                self.assertEqual(ast.dump(after), ast.dump(before))

    def test_candidate_program_fingerprints_are_shared_but_slot_requests_differ(self):
        import repeat

        self.assertEqual(set(repeat.PROGRAMS), PROGRAMS)
        data = {TOOLS / name: read(TOOLS / name) for name in PROGRAMS}
        program_sha = {path.name: sha256(blob).hexdigest().upper() for path, blob in data.items()}
        self.assertEqual(len(program_sha), 5)
        requests = []
        fingerprints = []
        for key in ("synthetic-pex-a", "synthetic-pex-b"):
            root = FIXTURE_ROOT / key
            arg = SimpleNamespace(baseline=str(FIXTURE_ROOT / "old-baseline"), id=key, until=UNTIL)
            with (patch.object(repeat, "restore", return_value=(sources(), [])),
                  patch.object(repeat, "read", side_effect=data.__getitem__)):
                output = repeat.generate(arg, root)
            request = json.loads(output.pop("request.json"))
            self.assertEqual(request["programs"], program_sha)
            self.assertEqual(request["generated"],
                             {name: sha256(blob).hexdigest().upper() for name, blob in output.items()})
            self.assertEqual((request["id"], request["root"], request["until"]), (key, str(root), UNTIL))
            requests.append(request)
            fingerprints.append(request["generated"][RUNTIME])
        self.assertNotEqual(requests[0]["generated"], requests[1]["generated"])
        self.assertNotEqual(*fingerprints)


class BindingControls(unittest.TestCase):
    def test_fixed_management_pins_join_the_legacy_identity_scope(self):
        import bindings

        extras = [FIXTURE_ROOT / f"additional-{index}" for index in range(42)]
        source = bindings.generate(sources()[ROUTE], FIXTURE_ROOT, "synthetic-pex-a", extras)
        code = source["runtime/official.py"]
        names = {}
        for node in ast.parse(code).body:
            if isinstance(node, ast.Assign) and isinstance(node.targets[0], ast.Name):
                name = node.targets[0].id
                if name in ("MANAGEMENT", "ADDITIONAL"):
                    names[name] = ast.literal_eval(node.value)
        self.assertEqual(names["ADDITIONAL"], tuple(map(str, extras)))
        seen_by_reference = set()
        old_pins = {str(FIXTURE_ROOT / f"owned-{index}"): index for index in range(97)}
        other_pins = {str(path): {"synthetic": index} for index, path in enumerate(extras)}

        def require(condition, message):
            if not condition:
                raise ValueError(message)

        for fault in (None, "manifest-length", "assembly-hash", "alias", "missing-dll", "sibling",
                      "module-search"):
            with self.subTest(fault=fault):
                seen_by_reference.clear()
                pinned = []
                data = {name: pin.copy() for name, pin in (PINS | other_pins).items()}
                if fault == "manifest-length":
                    data[str(MANIFEST)]["length"] -= 1
                if fault == "assembly-hash":
                    data[str(DLL)]["sha256"] = "F" * 64
                if fault == "missing-dll":
                    del data[str(DLL)]

                def bound(_key, _sha, seen, _cache):
                    seen.update(range(103))
                    seen_by_reference.add(id(seen))
                    search = "0" * 64 if fault == "module-search" else MODULE_PATH_SHA
                    return {"pins": old_pins.copy(), "modulePathHash": search, "host": str(HOST)}

                def pin(path, seen, _cache):
                    self.assertIn(id(seen), seen_by_reference)
                    identity = 0 if fault == "alias" and path == DLL else path
                    require(identity not in seen, "synthetic physical alias")
                    seen.add(identity)
                    pinned.append(path)
                    if str(path) not in data:
                        raise FileNotFoundError("synthetic missing fixed file")
                    return data[str(path)]

                def lstat(path):
                    self.assertEqual(path, MANIFEST.with_name(DLL.name))
                    if fault == "sibling":
                        return object()
                    raise FileNotFoundError("synthetic absent sibling")

                bind = function(code, "binding", dict(
                    names, Path=Path, AREA=FIXTURE_ROOT, ID="PV2-synthetic-pex-a", KEY="synthetic-pex-a",
                    reference=SimpleNamespace(KEY="formal-r2", bound=bound),
                    g=SimpleNamespace(HOST=HOST, plain=lambda *_args, **_kwargs: None,
                                      pin=pin, STOP_AT=42), require=require, command=lambda *argv: argv,
                ))
                with patch.object(type(HOST), "lstat", lstat):
                    if fault is None:
                        current = bind()
                        self.assertEqual(current["pins"], old_pins | other_pins | PINS)
                        self.assertEqual(len(current["pins"]), 141)
                        self.assertCountEqual(pinned, [*extras, MANIFEST, DLL])
                    else:
                        with self.assertRaises(FileNotFoundError if fault == "missing-dll" else ValueError):
                            bind()


if __name__ == "__main__":
    try:
        sys.addaudithook(protect_test_scope)
        if sys.argv[1:] == ["--emit-ps"]:
            sys.stdout.buffer.write(generated()[RUNTIME])
        else:
            unittest.main(testRunner=unittest.TextTestRunner(resultclass=StopOnRealDenial))
    except BaseException as error:
        stop_on_real_denial(error)
        raise
