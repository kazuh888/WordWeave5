"""Exercise the production sharing mode and reader at two live receipt boundaries."""

from hashlib import sha256
from pathlib import Path
import os
from queue import Queue, Empty
import subprocess
from threading import Thread

from test_phase import HERE, new_root, packed, stop_on_denial


def live_writer(argv, script):
    import repeat
    import phase

    if len(argv) != 2:
        raise ValueError("expected independently pinned pwsh path and SHA256")
    executable, digest = Path(argv[0]), argv[1]
    if (not executable.is_absolute() or executable.name.lower() != "pwsh.exe" or
            sha256(repeat.read(executable)).hexdigest().upper() != digest):
        raise ValueError("wrong writer test host")
    def exercise(tmp):
        try:
            source = Path(tmp) / "fixture.ps1"
            stream = Path(tmp) / "CollectorCopy.phase.bin"
            source.write_bytes(script)
            cmd = [str(executable), "-NoLogo", "-NoProfile", "-NonInteractive", "-File",
                   str(HERE / "test_phase.ps1"), "-PartialWriter", str(stream), "-SourceFile", str(source)]
            p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            notifications = Queue()

            def read_lines():
                for line in p.stdout:
                    notifications.put(line.rstrip())
                code = p.wait()
                if code in (4, 5):
                    os._exit(code)
                notifications.put(None)

            Thread(target=read_lines, daemon=True).start()
            try:
                for n, command in ((24, b"next\n"), (36, b"stop\n")):
                    try:
                        line = notifications.get(timeout=20)
                    except Empty as exc:
                        raise AssertionError("synthetic writer notification timed out") from exc
                    if line != str(n).encode():
                        raise AssertionError(f"expected writer notification for {n} points")
                    expected = packed(range(1001, 1001+n))
                    if phase.read_series(stream, repeat.plain) != expected:
                        raise AssertionError(f"live {n}-point prefix differs")
                    p.stdin.write(command)
                    p.stdin.flush()
                code = p.wait(timeout=10)
                if code in (4, 5):
                    os._exit(code)
                if code != 2 or p.stderr.read() or phase.read_series(stream, repeat.plain) != expected:
                    raise AssertionError("post-interruption snapshot or exit differs")
            except BaseException as exc:
                stop_on_denial(exc)
                if p.poll() in (4, 5):
                    os._exit(p.returncode)
                p.stdin.close()
                try:
                    code = p.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    p.kill()
                    code = p.wait()
                if code in (4, 5):
                    os._exit(code)
                raise
            finally:
                p.stdin.close()
                p.stdout.close()
                p.stderr.close()
        except BaseException as exc:
            stop_on_denial(exc)
            raise
    exercise(new_root("live"))
    print("Live Base/Help prefixes preserved across synthetic interruption")
