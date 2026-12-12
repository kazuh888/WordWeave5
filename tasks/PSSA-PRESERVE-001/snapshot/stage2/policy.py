"""WordWeave candidate: multiset equality and strict disjoint rule ownership."""
from collections import Counter
import json
from pathlib import Path, PureWindowsPath

HELP = "PSProvideCommentHelp"
RESERVED = "PSReservedCmdletChar"
SPLIT = ("Base", "Help", "Reserved")
RULES = frozenset(Path(__file__).with_name("rules.txt").read_text(encoding="utf8").splitlines())
SELECTED = {"Base": RULES - {HELP, RESERVED}, "Help": {HELP}, "Reserved": {RESERVED}, "Full": RULES}
AUX = {"System.Management.Automation." + name + "Record" for name in ("Information", "Verbose", "Debug")}


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def unique(pairs):
    out = {}
    for key, value in pairs:
        require(key not in out, "duplicate key")
        out[key] = value
    return out


def invalid_number(value):
    raise ValueError("invalid number")


def decode(text):
    return json.loads(text, object_pairs_hook=unique, parse_constant=invalid_number)


def multiset(rows):
    return Counter(json.dumps(row, ensure_ascii=False, sort_keys=True, allow_nan=False) for row in rows)


def bounded(text):
    return isinstance(text, str) and len(text.encode("utf-16-le")) <= 16384


def shared(row):
    return row["severity"] == "ParseError" or row["rule"] == "TypeNotFound"


def validate_row(row, path, mode):
    require(type(row) is dict and mode in SELECTED and set(row) == {
        "stream", "rule", "severity", "start", "end", "extentText", "suppressed",
        "suppressionId", "corrections", "message", "scriptPath"
    } and row["stream"] == "Diagnostic", "diagnostic shape")
    require(bounded(path) and PureWindowsPath(path).is_absolute(), "target path")
    require(row.get("scriptPath") == path and row.get("suppressed") is False, "wrong path or suppression")
    require("suppressionId" in row and (row["suppressionId"] is None or bounded(row["suppressionId"]))
            and all(bounded(row.get(key)) for key in ("rule", "message", "severity", "extentText"))
            and row["message"].strip() and not row["message"].startswith("<Unavailable:")
            and row["rule"].strip() and not row["rule"].startswith("<Unavailable:"), "missing diagnostic field")
    for key in ("start", "end"):
        point = row.get(key)
        require(isinstance(point, list) and len(point) == 3 and all(type(x) is int for x in point)
                and min(point[:2]) >= 1 and point[2] >= 0, "invalid extent")
    require(row["start"][:2] <= row["end"][:2] and row["start"][2] <= row["end"][2], "reversed extent")
    require(isinstance(row.get("corrections"), list) and all(bounded(x) for x in row["corrections"]),
            "invalid corrections")
    require(len(row["corrections"]) <= 256, "correction count")
    for text in row["corrections"]:
        value = decode(text)
        require(type(value) is dict and len(value) > 0, "missing correction")
    rule, level = row["rule"], row["severity"]
    if level == "ParseError":
        require(rule not in RULES and rule not in {"TypeNotFound", "RULE_ERROR"}, "parse/rule collision")
    elif rule == "TypeNotFound":
        require(level == "Information", "unexpected type diagnostic severity")
    else:
        require(rule in SELECTED[mode] and level in {"Information", "Warning", "Error"}, "foreign rule or severity")


def check_pass(raw, path, mode):
    require(mode in SELECTED and raw.get("mode") == mode and raw.get("target") == path, "wrong pass")
    require(raw.get("returned") is True and raw.get("parser") == [] and raw.get("limits") == []
            and raw.get("errorVariable") == [] and "caught" in raw and raw["caught"] is None
            and "fault" in raw and raw["fault"] is None, "partial, parser, engine or capture failure")
    records = raw.get("streams")
    require(isinstance(records, list) and len(records) <= 256, "bad record count")
    rows = []
    for row in records:
        if isinstance(row, dict) and row.get("stream") in AUX:
            require(bounded(row.get("text")), "invalid auxiliary")
            continue
        validate_row(row, path, mode)
        rows.append(row)
    return rows


def merge(path, passes):
    require(isinstance(passes, dict) and PureWindowsPath(path).is_absolute()
            and list(passes) == list(SPLIT), "missing/reordered pass or path")
    require(all(type(rows) is list for rows in passes.values())
            and sum(map(len, passes.values())) <= 256, "aggregate limit")
    merged = []
    for mode, rows in passes.items():
        require(isinstance(rows, list) and len(rows) <= 256, "invalid rows")
        repeated = []
        for row in rows:
            validate_row(row, path, mode)
            if shared(row):
                repeated.append(row)
            if mode == "Base" or not shared(row):
                merged.append(row)
        if mode == "Base":
            reference = multiset(repeated)
        else:
            require(multiset(repeated) == reference, "shared diagnostics changed")
    return merged
