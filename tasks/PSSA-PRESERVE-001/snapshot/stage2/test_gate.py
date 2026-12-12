"""Independent in-memory contract controls for the stage 2 candidate."""

from collections import Counter
from copy import deepcopy
import json
import unittest

import gate
import policy


PATH_A = r"C:\isolated\a\Probe.psm1"
PATH_B = r"C:\isolated\b\Probe.psm1"
HELP = "PSProvideCommentHelp"
RESERVED = "PSReservedCmdletChar"
WRITE = "PSAvoidUsingWriteHost"
MODES = ("Base", "Help", "Reserved")
FLAGS = ("moduleReady", "invokeStarted", "invokeReturned", "captureComplete",
         "postBindingsMatched", "savedWithinDeadline")
COUNT_KEYS = ("ordinary", "engineOccurrences", "engineGroups", "unknown",
              "signal", "auxiliary")
LIMITS = (256, 2 * 1024 * 1024, 64 * 1024)


def row(path=PATH_A, rule=WRITE, severity="Warning", line=4, message="diagnostic",
        corrections=None):
    return dict(stream="Diagnostic", rule=rule, severity=severity, scriptPath=path,
                start=[line, 5, line * 20], end=[line, 22, line * 20 + 17],
                extentText="Write-Host 'test'", message=message,
                suppressionId=None, suppressed=False,
                corrections=[] if corrections is None else list(corrections))


def bag(rows):
    return Counter(json.dumps(item, ensure_ascii=False, sort_keys=True, allow_nan=False)
                   for item in rows)


def params(path, mode):
    value = {"Path": path, "ErrorAction": "Stop", "ErrorVariable": "+engineRecords"}
    if mode == "Base":
        value["ExcludeRule"] = [HELP, RESERVED]
    elif mode == "Help":
        value["IncludeRule"] = HELP
    elif mode == "Reserved":
        value["IncludeRule"] = RESERVED
    return value


def context(spec, mode):
    return dict(runId=spec["runId"], caseId=spec["id"], mode=mode,
                pid=spec["pid"], sha256=spec["sha256"],
                parameters=params(spec["path"], mode), parser=[], version="7.6.11",
                edition="Core", modulePath=spec["modulePath"],
                moduleVersion="1.25.0", r2="NotApplicable",
                recordLimit=LIMITS[0], rawLimit=LIMITS[1], failureLimit=LIMITS[2])


def make_pass(path=PATH_A, mode="Base", diagnostics=()):
    spec = dict(id="a" if path == PATH_A else "b", path=path, sha256="A" * 64,
                runId="synthetic-run", pid=1234,
                modulePath=r"C:\isolated\PSScriptAnalyzer.psm1")
    ctx = context(spec, mode)
    records = []
    for index, diagnostic in enumerate(diagnostics, 1):
        fields = dict(RuleName=diagnostic["rule"], Severity=diagnostic["severity"],
                      Message=diagnostic["message"], ScriptPath=diagnostic["scriptPath"],
                      StartLine=diagnostic["start"][0], StartColumn=diagnostic["start"][1],
                      EndLine=diagnostic["end"][0], EndColumn=diagnostic["end"][1])
        records.append(dict(seq=index, origin="Pipeline",
                            type="Microsoft.Windows.PowerShell.ScriptAnalyzer.Generic.DiagnosticRecord",
                            kind="Diagnostic", fields=fields, diagnostic=deepcopy(diagnostic)))
    counts = dict.fromkeys(COUNT_KEYS, 0)
    counts["ordinary"] = len(diagnostics)
    flags = dict.fromkeys(FLAGS, True)
    raw_path = r"C:\isolated\out\raw.json"
    raw_hash = "B" * 64
    result_hash = "C" * 64
    raw_length = 512
    result_length = 400
    raw = dict(schemaVersion=2, targetPath=path, context=deepcopy(ctx),
               records=records, links=[], overflow=False, truncation=False, missing=[])
    result_flags = dict(flags, savedWithinDeadline=False)
    result = dict(schemaVersion=2, targetPath=path, context=deepcopy(ctx),
                  gateCandidate=not diagnostics, flags=result_flags, counts=deepcopy(counts),
                  rawFile=dict(path=raw_path, sha256=raw_hash, length=raw_length),
                  links=[], primaryError=None, secondaryErrors=[], missing=[])
    receipt = dict(schemaVersion=2, runId=spec["runId"], caseId=spec["id"],
                   mode=mode, pid=spec["pid"], flags=flags, counts=deepcopy(counts),
                   resultSha256=result_hash, resultLength=result_length,
                   rawSha256=raw_hash, rawLength=raw_length, afterSaveTick=1000,
                   captureStatus="Complete", gateStatus="FAIL" if diagnostics else "PASS",
                   missing=[], primaryError=None, secondaryErrors=[])
    return spec, raw, result, receipt


class PolicyControls(unittest.TestCase):
    def test_fixed_partition_is_disjoint_and_complete(self):
        rules = policy.RULES
        self.assertEqual(len(rules), 51)
        self.assertIn(HELP, rules)
        self.assertIn(RESERVED, rules)
        base = policy.SELECTED["Base"]
        help_rules = policy.SELECTED["Help"]
        reserved_rules = policy.SELECTED["Reserved"]
        self.assertEqual((len(base), len(help_rules), len(reserved_rules)), (49, 1, 1))
        self.assertFalse(base & help_rules or base & reserved_rules or help_rules & reserved_rules)
        self.assertEqual(base | help_rules | reserved_rules, rules)

    def test_full_diagnostic_multiset_preserves_duplicates_and_all_fields(self):
        first = row(PATH_B, line=4)
        second = row(PATH_B, line=5)
        help_row = row(PATH_B, HELP, "Information", line=1,
                       corrections=['{"Text":"comment help"}'])
        reserved = row(PATH_B, RESERVED, line=7)
        passes = {"Base": [first, second], "Help": [help_row], "Reserved": [reserved]}
        before = deepcopy(passes)
        merged = policy.merge(PATH_B, passes)
        self.assertEqual(bag(merged), bag([first, second, help_row, reserved]))
        self.assertEqual(bag(merged), bag([reserved, first, help_row, second]))
        self.assertEqual(passes, before)
        duplicated = {"Base": [first, deepcopy(first)], "Help": [], "Reserved": []}
        self.assertEqual(bag(policy.merge(PATH_B, duplicated)), bag(duplicated["Base"]))

    def test_only_complete_shared_syntax_multiset_can_be_collapsed(self):
        parse = row(rule="DuplicateKeyInHashLiteral", severity="ParseError")
        missing_type = row(rule="TypeNotFound", severity="Information")
        passes = {mode: [deepcopy(parse), deepcopy(missing_type)] for mode in MODES}
        self.assertEqual(bag(policy.merge(PATH_A, passes)), bag([parse, missing_type]))
        changed = deepcopy(passes)
        changed["Reserved"][0]["start"][2] += 1
        with self.assertRaises(ValueError):
            policy.merge(PATH_A, changed)
        changed = deepcopy(passes)
        changed["Help"].append(deepcopy(missing_type))
        with self.assertRaises(ValueError):
            policy.merge(PATH_A, changed)

    def test_wrong_rule_mode_path_and_incomplete_diagnostic_are_rejected(self):
        for mode, bad in (("Base", row(rule=HELP, severity="Information")),
                          ("Help", row()), ("Reserved", row(rule=HELP, severity="Information"))):
            with self.subTest(mode=mode), self.assertRaises(ValueError):
                policy.validate_row(bad, PATH_A, mode)
        for mutation in (lambda item: item.pop("message"),
                         lambda item: item.update(scriptPath=PATH_B),
                         lambda item: item.update(suppressed=True),
                         lambda item: item.update(start=[4, 5, True]),
                         lambda item: item.update(corrections=[object()])):
            bad = row()
            mutation(bad)
            with self.subTest(row=repr(bad)), self.assertRaises(ValueError):
                policy.validate_row(bad, PATH_A, "Base")

    def test_diagnostic_exact_shape_extent_utf16_and_correction_syntax(self):
        mutations = (
            lambda item: item.update(extra="invented"),
            lambda item: item.update(start=[4, 5, 100], end=[4, 22, 99]),
            lambda item: item.update(extentText="\ud800"),
            lambda item: item.update(message="x" * 8193),
            lambda item: item.update(corrections=["{"]),
            lambda item: item.update(corrections=["{}", 7]),
            lambda item: item.update(suppressionId=3),
        )
        for change in mutations:
            bad = row()
            change(bad)
            with self.subTest(change=change), self.assertRaises(ValueError):
                policy.validate_row(bad, PATH_A, "Base")

    def test_full_field_change_and_correction_order_change_are_not_equal(self):
        first = row(corrections=['{"Text":"first"}', '{"Text":"second"}'])
        changed = deepcopy(first)
        changed["corrections"].reverse()
        self.assertNotEqual(policy.multiset([first]), policy.multiset([changed]))
        for key, value in (("message", "changed"), ("extentText", "different"),
                           ("suppressionId", "different"), ("end", [4, 23, 98])):
            changed = deepcopy(first)
            changed[key] = value
            with self.subTest(key=key):
                self.assertNotEqual(policy.multiset([first]), policy.multiset([changed]))


class GateControls(unittest.TestCase):
    def test_clean_and_positive_passes_preserve_all_normal_rows(self):
        for mode in MODES:
            spec, raw, result, receipt = make_pass(mode=mode)
            self.assertEqual(gate.validate_pass(spec, mode, raw, result, receipt, LIMITS), [])
        positive = (("Base", [row(PATH_B, line=4), row(PATH_B, line=5)]),
                    ("Help", [row(PATH_B, HELP, "Information", corrections=['{"Text":"help"}'])]),
                    ("Reserved", [row(PATH_B, RESERVED)]))
        for mode, diagnostics in positive:
            spec, raw, result, receipt = make_pass(PATH_B, mode, diagnostics)
            before = deepcopy((spec, raw, result, receipt))
            self.assertEqual(bag(gate.validate_pass(spec, mode, raw, result, receipt, LIMITS)),
                             bag(diagnostics))
            self.assertEqual((spec, raw, result, receipt), before)

    def test_context_identity_and_exact_invocation_parameters_are_required(self):
        changes = (
            ("raw", "runId", "other"), ("result", "sha256", "D" * 64),
            ("raw", "pid", 777), ("result", "mode", "Reserved"),
            ("raw", "modulePath", r"C:\other\PSScriptAnalyzer.psm1"),
            ("result", "version", "7.6.7"), ("raw", "edition", "Desktop"),
            ("result", "r2", "Matched"), ("raw", "parser", [{"ErrorId": "bad"}]),
        )
        for document, key, value in changes:
            spec, raw, result, receipt = make_pass()
            {"raw": raw, "result": result}[document]["context"][key] = value
            with self.subTest(document=document, key=key), self.assertRaises(ValueError):
                gate.validate_pass(spec, "Base", raw, result, receipt, LIMITS)
        for change in (dict(ExcludeRule=[HELP]), dict(ErrorAction="Continue"),
                       dict(Severity="Warning"), dict(ErrorVariable="+other")):
            spec, raw, result, receipt = make_pass()
            result["context"]["parameters"].update(change)
            with self.subTest(change=change), self.assertRaises(ValueError):
                gate.validate_pass(spec, "Base", raw, result, receipt, LIMITS)

    def test_missing_field_wrong_type_and_wrong_diagnostic_route_fail(self):
        mutations = (
            lambda raw, result, receipt: raw["records"][0].pop("diagnostic"),
            lambda raw, result, receipt: raw["records"][0].update(origin="Catch"),
            lambda raw, result, receipt: raw["records"][0].update(kind="Unknown"),
            lambda raw, result, receipt: raw["records"][0]["diagnostic"].update(scriptPath=PATH_A),
            lambda raw, result, receipt: raw["records"][0]["diagnostic"].update(severity="Fatal"),
            lambda raw, result, receipt: raw["records"][0]["fields"].update(Message="different"),
            lambda raw, result, receipt: raw.update(missing=["unavailable"]),
            lambda raw, result, receipt: result.update(primaryError={"message": "failure"}),
            lambda raw, result, receipt: receipt.update(secondaryErrors=[{"message": "failure"}]),
        )
        for change in mutations:
            spec, raw, result, receipt = make_pass(PATH_B, "Base", [row(PATH_B)])
            change(raw, result, receipt)
            with self.subTest(change=change), self.assertRaises(ValueError):
                gate.validate_pass(spec, "Base", raw, result, receipt, LIMITS)

    def test_receipt_and_saved_candidate_cannot_self_certify(self):
        mutations = (
            lambda raw, result, receipt: result["rawFile"].update(sha256="D" * 64),
            lambda raw, result, receipt: receipt.update(rawLength=999),
            lambda raw, result, receipt: receipt.update(rawSha256="D" * 64),
            lambda raw, result, receipt: receipt.update(resultLength=0),
            lambda raw, result, receipt: receipt["flags"].update(savedWithinDeadline=False),
            lambda raw, result, receipt: result["flags"].update(savedWithinDeadline=True),
            lambda raw, result, receipt: receipt.update(gateStatus="FAIL"),
            lambda raw, result, receipt: result.update(gateCandidate=False),
            lambda raw, result, receipt: receipt.update(captureStatus="Incomplete"),
        )
        for change in mutations:
            spec, raw, result, receipt = make_pass()
            change(raw, result, receipt)
            with self.subTest(change=change), self.assertRaises(ValueError):
                gate.validate_pass(spec, "Base", raw, result, receipt, LIMITS)

    def test_exact_document_keys_counts_and_record_sequence_are_required(self):
        mutations = (
            lambda raw, result, receipt: raw.update(extra="unexpected"),
            lambda raw, result, receipt: result.pop("context"),
            lambda raw, result, receipt: receipt.pop("resultSha256"),
            lambda raw, result, receipt: raw["records"][0].update(seq=2),
            lambda raw, result, receipt: result["counts"].update(ordinary=0),
            lambda raw, result, receipt: receipt["counts"].update(ordinary=0),
            lambda raw, result, receipt: raw.update(overflow=True),
            lambda raw, result, receipt: raw.update(truncation=True),
            lambda raw, result, receipt: result.update(links=[{"fromSeq": 2, "toSeq": 1,
                                                                   "relation": "SameRecord"}]),
        )
        for change in mutations:
            spec, raw, result, receipt = make_pass(PATH_B, "Base", [row(PATH_B)])
            change(raw, result, receipt)
            with self.subTest(change=change), self.assertRaises(ValueError):
                gate.validate_pass(spec, "Base", raw, result, receipt, LIMITS)

    def test_input_budget_is_not_reset_per_pass(self):
        spec, raw, result, receipt = make_pass()
        for limits in ((0, LIMITS[1], LIMITS[2]), (256, 0, LIMITS[2]),
                       (256, LIMITS[1], 0)):
            with self.subTest(limits=limits), self.assertRaises(ValueError):
                gate.validate_pass(spec, "Base", raw, result, receipt, limits)
        spec, raw, result, receipt = make_pass(PATH_B, "Base", [row(PATH_B)])
        raw["context"]["recordLimit"] = 0
        with self.assertRaises(ValueError):
            gate.validate_pass(spec, "Base", raw, result, receipt, LIMITS)

    def test_budget_and_time_boundaries_fail_closed(self):
        for work, saved, batch in ((9000, 9999, 29999), (8999, 10000, 29999),
                                   (8999, 9999, 30000), (-1, 1, 1),
                                   (float("nan"), 1, 1)):
            with self.subTest(work=work, saved=saved, batch=batch), self.assertRaises(ValueError):
                gate.deadline(work, saved, batch)
        gate.deadline(8999, 9999, 29999)
        for stdout, exitcode, accepted, elapsed in (
            (b"", 0, True, 1000), (b"PSSA_COMPLETE count=0\n", 2, True, 1000),
            (b"PSSA_COMPLETE count=0\n", 0, False, 1000),
            (b"PSSA_COMPLETE count=0\n", 0, True, 30000),
            (b"PSSA_COMPLETE count=0\nPSSA_COMPLETE count=0\n", 0, True, 1000),
            (b"PSSA_COMPLETE count=1\n", 0, True, 1000),
        ):
            with self.subTest(stdout=stdout, elapsed=elapsed), self.assertRaises(ValueError):
                gate.completion(stdout, exitcode, accepted, elapsed)
        gate.completion(b"PSSA_COMPLETE count=0\n", 0, True, 29999)


if __name__ == "__main__":
    unittest.main()
