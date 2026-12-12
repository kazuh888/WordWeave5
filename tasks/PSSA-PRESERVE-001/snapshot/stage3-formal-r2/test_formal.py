"""Memory-only independent checks for the formal terminal evidence API."""

from copy import deepcopy
import math
import unittest

import official


COMPLETE = b"PSSA_COMPLETE count=0\n"
SHA = "A" * 64
VERIFIED = dict(path=r"C:\isolated\verified.json", sha256="B" * 64, length=100)
FINAL = dict(path=r"C:\isolated\final.json", sha256="C" * 64, length=200)


class FormalTerminalControls(unittest.TestCase):
    def test_f01_terminal_requires_exact_single_line_and_timely_success(self):
        official.check_terminal(COMPLETE, 0, True, 1.0)
        invalid = [
            (b"", 0, True, 1.0),
            (COMPLETE.rstrip(b"\n"), 0, True, 1.0),
            (COMPLETE + COMPLETE, 0, True, 1.0),
            (b"PSSA_COMPLETE count=1\n", 0, True, 1.0),
            (None, 0, True, 1.0),
            (COMPLETE, 1, True, 1.0),
            (COMPLETE, True, True, 1.0),
            (COMPLETE, 0, False, 1.0),
            (COMPLETE, 0, 1, 1.0),
            (COMPLETE, 0, True, 30000.0),
            (COMPLETE, 0, True, -1.0),
            (COMPLETE, 0, True, math.nan),
        ]
        self.assertEqual(len(invalid), 12)
        for index, args in enumerate(invalid, 1):
            with self.subTest(case=index), self.assertRaises(ValueError):
                official.check_terminal(*args)

    def test_f02_times_require_strict_integer_order_and_open_deadline(self):
        frequency = official.g.HZ
        self.assertIs(type(frequency), int)
        base = [frequency, frequency + 1, frequency + 2, frequency + 3,
                frequency + 4, frequency + 5, frequency]
        official.check_times(*base)
        invalid = []
        for index in range(7):
            changed = list(base)
            changed[index] = True
            invalid.append(changed)
        reversed_clock = list(base)
        reversed_clock[1] = base[0] - 1
        invalid.append(reversed_clock)
        wrong_frequency = list(base)
        wrong_frequency[6] = frequency + 1
        invalid.append(wrong_frequency)
        exact_deadline = list(base)
        exact_deadline[5] = base[0] + 30 * frequency
        invalid.append(exact_deadline)
        self.assertEqual(len(invalid), 10)
        for index, args in enumerate(invalid, 1):
            with self.subTest(case=index), self.assertRaises(ValueError):
                official.check_times(*args)

    def test_f03_packet_requires_exact_refs_contract_and_final_interval(self):
        frequency = official.g.HZ
        batch = frequency
        verified_saved, verified_exit = batch + 2, batch + 5
        packet = dict(runId="PV2-formal-r2", contract="PV2-serial-v1",
                      accepted=True, matched=True, count=0, manifest=SHA,
                      verified=deepcopy(VERIFIED), final=deepcopy(FINAL),
                      batch=batch, frequency=frequency, afterFinal=batch + 4)
        official.check_packet(packet, SHA, VERIFIED, FINAL,
                              batch, verified_saved, verified_exit)

        def changed(action):
            value = deepcopy(packet)
            action(value)
            return value

        invalid = [
            changed(lambda p: p.update(extra="unbound")),
            changed(lambda p: p.pop("final")),
            changed(lambda p: p.update(runId="PV2-serial-real")),
            changed(lambda p: p.update(contract="PV2-serial-v0")),
            changed(lambda p: p.update(accepted=1)),
            changed(lambda p: p.update(matched=1)),
            changed(lambda p: p.update(count=False)),
            changed(lambda p: p.update(manifest="D" * 64)),
            changed(lambda p: p["verified"].update(sha256="D" * 64)),
            changed(lambda p: p["final"].update(length=200.0)),
            changed(lambda p: p["verified"].update(extra="unbound")),
            changed(lambda p: p.update(afterFinal=verified_saved - 1)),
            changed(lambda p: p.update(afterFinal=verified_exit + 1)),
            changed(lambda p: p.update(afterFinal=float(packet["afterFinal"]))),
            changed(lambda p: p.update(frequency=float(frequency))),
            changed(lambda p: p.update(batch=float(batch))),
        ]
        self.assertEqual(len(invalid), 16)
        for index, value in enumerate(invalid, 1):
            before = deepcopy(value)
            with self.subTest(case=index), self.assertRaises(ValueError):
                official.check_packet(value, SHA, VERIFIED, FINAL,
                                      batch, verified_saved, verified_exit)
            self.assertEqual(value, before)


if __name__ == "__main__":
    unittest.main(failfast=True)
