"""Local Windows job supervision for one process tree. No breakaway or persistent limits."""
import _winapi
import ctypes as c
from ctypes import wintypes as w
from contextlib import ExitStack
import msvcrt
import os
import subprocess as sp
import time

K = c.WinDLL("kernel32", use_last_error=True)
SIZE = c.c_size_t
U64 = c.c_ulonglong
LIMIT = 512 * 1024**2
FLAGS = 0x2000 | 0x200  # KILL_ON_JOB_CLOSE | JOB_MEMORY


class Basic(c.Structure):
    _fields_ = [("processTime", U64), ("jobTime", U64), ("flags", w.DWORD),
                ("minimum", SIZE), ("maximum", SIZE), ("activeLimit", w.DWORD),
                ("affinity", SIZE), ("priority", w.DWORD), ("scheduling", w.DWORD)]


class Limits(c.Structure):
    _fields_ = [("basic", Basic), ("io", U64 * 6), ("processLimit", SIZE),
                ("jobLimit", SIZE), ("processPeak", SIZE), ("jobPeak", SIZE)]


class Members(c.Structure):
    _fields_ = [("assigned", w.DWORD), ("listed", w.DWORD), ("pids", SIZE * 64)]


class Accounting(c.Structure):
    _fields_ = [("times", U64 * 4), ("faults", w.DWORD), ("total", w.DWORD),
                ("active", w.DWORD), ("terminated", w.DWORD)]


def api(name, result, *args):
    fn = getattr(K, name)
    fn.argtypes, fn.restype = args, result
    return fn


H, D, B, P = w.HANDLE, w.DWORD, w.BOOL, c.c_void_p
create = api("CreateJobObjectW", H, P, w.LPCWSTR)
configure = api("SetInformationJobObject", B, H, c.c_int, P, D)
query = api("QueryInformationJobObject", B, H, c.c_int, P, D, P)
assign = api("AssignProcessToJobObject", B, H, H)
member = api("IsProcessInJob", B, H, H, P)
resume = api("ResumeThread", D, H)
stop = api("TerminateJobObject", B, H, w.UINT)
peek = api("PeekNamedPipe", B, H, P, D, P, P, P)
qpc = api("QueryPerformanceCounter", B, P)
qpf = api("QueryPerformanceFrequency", B, P)


def ok(value):
    if not value:
        raise c.WinError(c.get_last_error())
    return value


def clock(fn=qpc):
    value = U64()
    ok(fn(c.byref(value)))
    return value.value


HZ = clock(qpf)


def info(handle, kind, cls):
    result = cls()
    ok(query(handle, kind, c.byref(result), c.sizeof(result), None))
    return result


def drain(fd, buf, capacity):
    """Read available bytes, return True only after the writer has closed."""
    pending = D()
    if not peek(msvcrt.get_osfhandle(fd), None, 0, None, c.byref(pending), None):
        if c.get_last_error() in (109, 233):
            return True
        raise c.WinError(c.get_last_error())
    if pending.value:
        data = os.read(fd, min(pending.value, capacity - len(buf) + 1))
        buf.extend(data)
    return False


def run(argv, cwd, deadline, *, cancel_at=None, cancel_tree=False, cap=65535, receive=None):
    """Use QPC deadlines. A failure to prove reaping raises and bars further launches."""
    with ExitStack() as scope:
        job = ok(create(None, None))
        scope.callback(_winapi.CloseHandle, job)
        limits = Limits()
        limits.basic.flags, limits.jobLimit = FLAGS, LIMIT
        ok(configure(job, 9, c.byref(limits), c.sizeof(limits)))
        applied = info(job, 9, Limits)
        if applied.jobLimit != LIMIT or applied.basic.flags != FLAGS:
            raise RuntimeError("job policy mismatch")
        process = None
        enrolled = False
        finished = False

        def on_error(exc_type, exc, tb):
            if not process or finished or (isinstance(exc, PermissionError) and enrolled):
                return
            if enrolled:
                ok(stop(job, 2))
            else:
                _winapi.TerminateProcess(process, 2)
            if _winapi.WaitForSingleObject(process, 1000) != 0:
                raise RuntimeError("failed to reap on exception")
            if enrolled:
                cutoff = clock() + HZ
                while info(job, 1, Accounting).active and clock() < cutoff:
                    time.sleep(.002)
                if info(job, 1, Accounting).active:
                    raise RuntimeError("job not empty on exception")

        with ExitStack() as writers:
            if receive is None:
                null = writers.enter_context(open(os.devnull, "rb"))
                std = [msvcrt.get_osfhandle(null.fileno())]
            else:
                incoming, outgoing = os.pipe()
                writers.callback(os.close, incoming)
                scope.callback(os.close, outgoing)
                std = [msvcrt.get_osfhandle(incoming)]
                delivered = 0
            readers = []
            for _ in range(2):
                rd, wr = os.pipe()
                writers.callback(os.close, wr)
                scope.callback(os.close, rd)
                readers.append(rd)
                std.append(msvcrt.get_osfhandle(wr))
            for h in std:
                os.set_handle_inheritable(h, True)
            startup = sp.STARTUPINFO(dwFlags=sp.STARTF_USESTDHANDLES | sp.STARTF_USESHOWWINDOW,
                                     wShowWindow=sp.SW_HIDE, hStdInput=std[0],
                                     hStdOutput=std[1], hStdError=std[2],
                                     lpAttributeList={"handle_list": std})
            if clock() >= deadline:
                raise TimeoutError("launch expired")
            process, thread, pid, _ = _winapi.CreateProcess(
                argv[0], sp.list2cmdline(argv), None, None, True,
                sp.CREATE_NO_WINDOW | 4, None, str(cwd), startup)
            scope.callback(_winapi.CloseHandle, process)
            scope.callback(_winapi.CloseHandle, thread)
            scope.push(on_error)
        if clock() >= deadline or (cancel_at is not None and clock() >= cancel_at):
            raise TimeoutError("cancelled before assignment")
        ok(assign(job, process))
        enrolled = True
        owned = B()
        ok(member(process, job, c.byref(owned)))
        if not owned.value or info(job, 1, Accounting).active != 1:
            raise RuntimeError("job enrollment")
        start = clock()
        if start >= deadline or (cancel_at is not None and start >= cancel_at):
            raise TimeoutError("expired while suspended")
        previous = resume(thread)
        if previous == 0xFFFFFFFF:
            raise c.WinError(c.get_last_error())
        if previous != 1:
            raise RuntimeError("unexpected suspend count")
        buffers = (bytearray(), bytearray())
        eof = [False, False]
        peak_active, reason, code = 1, None, None
        verified_descendant = None
        protocol_error = None
        sent = []
        while True:
            if _winapi.WaitForSingleObject(process, 0) == 0:
                code = _winapi.GetExitCodeProcess(process)
                if code == 4:
                    raise PermissionError("child reported access denial")
            now = clock()
            stats = info(job, 1, Accounting)
            peak_active = max(peak_active, stats.active)
            for index, rd in enumerate(readers):
                if not eof[index] and len(buffers[index]) <= cap:
                    eof[index] = drain(rd, buffers[index], cap)
            if max(map(len, buffers)) > cap:
                reason = "output"
            elif now >= deadline:
                reason = "deadline"
            elif cancel_at is not None and now >= cancel_at:
                reason = "cancel"
            elif cancel_tree and stats.active >= 2 and buffers[0].endswith(b"\n"):
                announced = int(bytes(buffers[0]).strip())
                members = info(job, 3, Members)
                if (announced != pid and code is None and members.listed == members.assigned
                        and {pid, announced}.issubset(members.pids[:members.listed])):
                    verified_descendant = announced
                    reason = "cancel"
            # Direct exit can precede release of the rest of the job. Keep the
            # same absolute deadline until the job is empty and both pipes close.
            if receive is not None and reason is None:
                pending = bytes(buffers[0][delivered:])
                if buffers[1]:
                    reason = "stderr"
                elif b"\n" in pending:
                    try:
                        if pending.count(b"\n") != 1 or not pending.endswith(b"\n") or b"\r" in pending.removesuffix(b"\r\n"):
                            raise ValueError("unexpected additional output")
                        response = receive(pid, start, pending)
                        delivered += len(pending)
                        if response is not None:
                            if not isinstance(response, bytes) or not 0 < len(response) <= 256:
                                raise ValueError("invalid response")
                            if (code is not None or clock() >= deadline or eof[0] or eof[1]
                                    or (cancel_at is not None and clock() >= cancel_at)
                                    or _winapi.WaitForSingleObject(process, 0) == 0):
                                raise ValueError("child ended or deadline before approval")
                            if os.write(outgoing, response) != len(response):
                                raise ValueError("short acknowledgement")
                            sent.append(response.decode("ascii"))
                    except PermissionError:
                        raise
                    except Exception as exc:
                        protocol_error = type(exc).__name__ + ": " + str(exc)[:512]
                        reason = "protocol"
                if clock() >= deadline:
                    reason = "deadline"
            if reason is not None:
                ok(stop(job, 2))
                if _winapi.WaitForSingleObject(process, 1000) != 0:
                    raise RuntimeError("direct child not reaped")
                code = _winapi.GetExitCodeProcess(process)
                if code == 4:
                    raise PermissionError("child reported access denial")
                cutoff = clock() + HZ
                while clock() < cutoff:
                    stats = info(job, 1, Accounting)
                    for i, rd in enumerate(readers):
                        if not eof[i] and len(buffers[i]) <= cap:
                            eof[i] = drain(rd, buffers[i], cap)
                    if stats.active == 0 and (all(eof) or reason == "output"):
                        break
                    time.sleep(.002)
                if stats.active or (not all(eof) and reason != "output"):
                    raise RuntimeError("tree or pipe not reaped")
                break
            if code is not None and stats.active == 0 and all(eof):
                break
            time.sleep(.003)
        final = info(job, 9, Limits)
        finish = clock()
        if final.jobPeak > LIMIT or final.jobLimit != LIMIT or final.basic.flags != FLAGS:
            raise RuntimeError("job limit changed")
        finished = True
        return dict(argv=argv, pid=pid, exit=code, eof=eof, reason=reason,
                    start=start, end=finish, limit=final.jobLimit, peak=final.jobPeak,
                    flags=final.basic.flags, enrolled=True, active=stats.active,
                    descendant=verified_descendant, peakActive=peak_active,
                    processes=stats.total, terminated=stats.terminated, protocolError=protocol_error, sent=sent,
                    stdout=bytes(buffers[0]), stderr=bytes(buffers[1]))
