"""Failure evidence, missing artifact, denial propagation and comparison binding."""
from unittest.mock import patch
from pathlib import Path
import gate as g

folder = g.ROOT / "split-b" / "run-01"
slot = "b-Help"
raw = g.encode(dict(records=[dict(seq=1, kind="Diagnostic", origin="Pipeline"),
                             dict(seq=2, kind="Engine", origin="ErrorVariable")]))
receipt = dict(caseId="b", mode="Help", pid=100, flags={"captureComplete": False},
               primaryError={"message": "first"}, secondaryErrors=[{"message": "save"}],
               missing=["result not saved"], rawLength=len(raw), rawSha256=g.digest(raw))
proc = dict(pid=100, exit=2, reason=None, eof=[True, True], active=0,
            stdout=(g.encode(receipt) + b"\n").hex())
with patch.object(g, "load_file", side_effect=[g.encode(proc), raw, FileNotFoundError()]) as reads:
    proof = g.failure_evidence(folder, slot)
    assert [x.args[0].name for x in reads.call_args_list] == [slot + ".process.json", "raw.json", "result.json"]
    assert proof["primary"] == receipt["primaryError"] and proof["secondary"] == receipt["secondaryErrors"]
    assert proof["missing"] == ["result not saved", "result: FileNotFoundError"]
    assert proof["firstAbnormalSeq"] == 2 and proof["occurrences"] == 2
    assert proof["caseId"] == "b" and proof["mode"] == "Help" and proof["exit"] == 2
    assert proof["artifacts"]["raw"] == g.ref(folder / slot / "raw.json", raw)
print("F08 failure evidence PASS")
with patch.object(g, "load_file", side_effect=[g.encode(proc), PermissionError()]) as reads:
    try:
        g.failure_evidence(folder, slot)
        raise AssertionError("did not stop")
    except PermissionError:
        assert reads.call_count == 2
print("F09 mock immediate stop PASS")
prior = dict(runId="PV2-split-b", inputs=[dict(id="b")], matched=True, pins={}, rows=[])
cfg = dict(inputs=prior["inputs"], modes=["Full"], pins={})
sha = g.digest(g.encode(prior))
with patch.object(g, "load_file", side_effect=[g.encode(prior), g.encode(dict(prior, rows=[1]))]):
    assert g.previous_split(cfg, sha) == prior
    try:
        g.previous_split(cfg, sha)
        raise AssertionError("accepted changed rows")
    except ValueError as err:
        assert "split receipt changed" in str(err)
print("F10 changed Split receipt rejected PASS")
