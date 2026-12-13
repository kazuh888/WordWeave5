"""Run the actual generated controller/reviewer over synthetic job observations."""

import importlib
from itertools import count
from pathlib import Path
import struct
import unittest
from unittest.mock import patch

from test_phase import (CHAIN, REPEAT, add_chain_bytes, candidate, checked, extend_chain, new_root,
                        module, once, stop_on_denial)


class ReplayTests(unittest.TestCase):
    def setUp(self):
        root = new_root("runtime")
        outputs = candidate(baseline=root / "tasks" / "PSSA-PIPELINE-V2-001")
        self.runtime = root / "runtime"
        self.runtime.mkdir()
        for name, data in outputs.items():
            if Path(name).parent == Path("runtime"):
                (root / name).write_bytes(data)
        self.old = module(REPEAT, checked(REPEAT), "repeat_fixture")

    def chain(self, raw, **extras):
        with self.old.module_directory(self.runtime, [str(self.runtime / "official.py"), "A" * 64]):
            f = importlib.import_module("official")
            self.assertEqual(Path(f.__file__), self.runtime / "official.py")
            with (patch("subprocess.Popen", side_effect=AssertionError("unexpected process")),
                  patch.object(f.g, "TICK", side_effect=count(10*f.g.HZ, 100))):
                try:
                    ctrl = module(CHAIN, raw, "phase_chain", add_chain_bytes=add_chain_bytes, **extras)
                    ctrl.trial("ok")
                except BaseException as exc:
                    stop_on_denial(exc)
                    raise

    def test_success_binds_every_prefix_and_replay_refuses_monotone_edits(self):
        def checks(f, virtual):
            before = virtual.copy()
            for name in f.INPUTS:
                path = f.RUN / (name + ".phase.bin")
                meta = f.RUN / (name + ".phase.json")
                proc = f.read(f.RUN / (name + ".process.json"))
                original = virtual[path]
                self.assertEqual(len(original), 432)
                self.assertEqual([event["phase"] for event in proc["events"]], [
                    {"metadata": f.g.ref(meta, virtual[meta]), "prefix": f.g.ref(path, original[:limit])}
                    for limit in (216, 324, 432)])
                # These IDs have no legacy receipt tick. Change only elapsed ticks
                # inside a stage, keeping identity, length and ordering valid.
                for ids in ((2,), (2, 3, 4, 5, 6, 7)):
                    forged = bytearray(original)
                    for idx in ids:
                        off = (idx-1)*9+1
                        value, = struct.unpack_from("<q", forged, off)
                        struct.pack_into("<q", forged, off, value+1)
                    import phase
                    d = f.read(meta)
                    self.assertEqual(phase.decode(bytes(forged), d["start"], d["batch"], d["frequency"])[0],
                                     "complete")
                    virtual[path] = bytes(forged)
                    snapshot = virtual.copy()
                    with self.assertRaises(ValueError):
                        f.review_run("A"*64, f.read(f.AREA / "launch.json"))
                    self.assertEqual(virtual, snapshot)
                    virtual[path] = original
            self.assertEqual(virtual, before)

        source = extend_chain(CHAIN.read_bytes())
        # Spread legacy tick observations so alternatives can remain monotone.
        anchor = '            ids = dict(runId='
        source = once(source, anchor, '            ticks = {k: g.TICK() for k in ticks}\n' + anchor)
        # Ensure the changed interval remains monotone without touching a
        # legacy-observed tick (ID8+ follows the altered interior values).
        source = once(source, "            add_chain_bytes(virtual, proof, f.RUN)",
                      "            add_chain_bytes(virtual, proof, f.RUN)\n"
                      "            if mode == 'Base':\n"
                      "                p = f.RUN / (name + '.phase.bin')\n"
                      "                buff = bytearray(virtual[p])\n"
                      "                for i in range(2, 14):\n"
                      "                    pack_into('<q', buff, (i-1)*9+1, ticks['entry'] + i*2)\n"
                      "                virtual[p] = bytes(buff)")
        anchor = '                f.review_run(SHA, f.read(f.AREA / "launch.json"))'
        source = once(source, anchor, anchor + "\n                checks(f, virtual)")
        self.chain(source, checks=checks, pack_into=struct.pack_into)

    def test_missing_short_or_replaced_live_prefix_never_permits_next_pass(self):
        for at in ("Base", "Help", "Reserved"):
            for fault in ("missing", "short", "corrupt", "changed-entry"):
                with self.subTest(mode=at, fault=fault):
                    def damage(f, virtual, name, mode):
                        if mode != at:
                            return
                        path = f.RUN / (name + ".phase.bin")
                        if fault == "missing":
                            del virtual[path]
                        elif fault == "short":
                            virtual[path] = virtual[path][:-9]
                        elif fault == "corrupt":
                            virtual[path] = b"\x00" + virtual[path][1:]
                        else:
                            b = bytearray(virtual[path])
                            offset = 9 * {"Base": 0, "Help": 24, "Reserved": 36}[mode] + 1
                            struct.pack_into("<q", b, offset, struct.unpack_from("<q", b, offset)[0]-1)
                            virtual[path] = bytes(b)

                    source = extend_chain(CHAIN.read_bytes())
                    insertion = "            add_chain_bytes(virtual, proof, f.RUN)"
                    source = once(source, insertion, insertion + "\n            damage(f, virtual, name, mode)")
                    # Capture the observed call/permit boundary even when the original
                    # success fixture correctly rejects running to completion.
                    source = once(source, "    virtual = ", "    record(calls, sent)\n    virtual = ")
                    observed = []
                    with self.assertRaises((ValueError, FileNotFoundError)):
                        self.chain(source, damage=damage, record=lambda c, s: observed.extend([c, s]))
                    n = ("Base", "Help", "Reserved").index(at)
                    self.assertEqual(observed[0], [("CollectorCopy", m) for m in ("Base", "Help", "Reserved")[:n+1]])
                    self.assertEqual(len(observed[1]), n)
