"""Make one reviewable pipe adaptation of the frozen Job runner."""
from pathlib import Path
import hashlib

HERE = Path(__file__).absolute().parent


def derive():
    src = (HERE.parent / "stage3-next" / "job.py").read_bytes()
    if hashlib.sha256(src).hexdigest().upper() != "F5056205A16CACAC8316DC2F9E0551770CF53035DD3FBC79E73FD45B2BF27C07":
        raise ValueError("supervisor source")
    s = src.decode("utf8")
    differences = [
        ("cap=65535):", "cap=65535, receive=None):"),
        ("""            null = writers.enter_context(open(os.devnull, "rb"))
            std = [msvcrt.get_osfhandle(null.fileno())]""", """            if receive is None:
                null = writers.enter_context(open(os.devnull, "rb"))
                std = [msvcrt.get_osfhandle(null.fileno())]
            else:
                incoming, outgoing = os.pipe()
                writers.callback(os.close, incoming)
                scope.callback(os.close, outgoing)
                std = [msvcrt.get_osfhandle(incoming)]
                delivered = 0"""),
        ("        verified_descendant = None", "        verified_descendant = None\n        protocol_error = None\n        sent = []"),
        ("            if reason is not None:", r'''            if receive is not None and reason is None:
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
            if reason is not None:'''),
        ("                    processes=stats.total, terminated=stats.terminated,",
         "                    processes=stats.total, terminated=stats.terminated, protocolError=protocol_error, sent=sent,"),
    ]
    for old, new in differences:
        if s.count(old) != 1:
            raise ValueError("ambiguous edit: " + old)
        s = s.replace(old, new)
    return s.encode("utf8")


if __name__ == "__main__":
    try:
        blob = derive()
        with (HERE / "job_serial.py").open("xb") as out:
            if out.write(blob) != len(blob):
                raise ValueError("partial write")
    except PermissionError:
        raise SystemExit(4)
