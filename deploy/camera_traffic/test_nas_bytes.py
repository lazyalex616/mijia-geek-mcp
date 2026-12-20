"""Synthetic camera-side TCP sample tests; never spawn ss or dial a peer."""

import importlib.util
from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("nas_bytes", Path(__file__).with_name("nas_bytes.py"))
meter = importlib.util.module_from_spec(spec)
spec.loader.exec_module(meter)

A, B = "10.4.5.6", "10.4.5.7"


def row(count, *, remote=A, port=41000, local=445, cookie="f0", state=""):
    sk = " sk:" + cookie if cookie else ""
    value = "bytes_received:" + str(count) if count is not None else ""
    return (f"{state} 0 0 10.4.5.1:{local} {remote}:{port} ino:12{sk}\n"
            f"\t cubic rtt:0.9/0.2 bytes_acked:123456 {value} lastrcv:5\n")


class TestNasBytes(unittest.TestCase):
    def setUp(self):
        self.t = 30.0
        self.nas = meter.NasBytes([A, B])
        clock = patch.object(meter.time, "monotonic", side_effect=lambda: self.t)
        run = patch.object(meter.subprocess, "run")
        clock.start()
        self.ss = run.start()
        self.addCleanup(clock.stop)
        self.addCleanup(run.stop)

    def read(self, text, seconds=0.5, ok=True):
        self.t += seconds
        self.ss.return_value.stdout = text
        self.assertIs(self.nas.poll(), ok)
        return self.nas.snapshot()

    def test_address_allowlist_and_scoped_command(self):
        for bad in ([], [A, A], [None], ["8.8.8.8"], ["127.0.0.1"], ["169.254.1.2"],
                    ["::1"], ["10.4.5.6/20"], [A + " or src 127.0.0.1"], [A, B, A, B]):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                meter.NasBytes(bad)
        self.assertEqual(self.read(row(100)), {})
        args, opts = self.ss.call_args
        self.assertEqual(args[0], ("/usr/bin/ss", "-nHtie", "state", "established",
                                   "( dst 10.4.5.6 or dst 10.4.5.7 )"))
        self.assertFalse(opts.get("shell", False))
        self.assertLess(opts["timeout"], 0.5)
        self.assertTrue(opts["check"])

    def test_receipts_sum_all_matching_flows_only(self):
        def sample(n):
            return (row(2**34 + n)
                    + row(200 + 2*n, local=41000, port=3000, cookie="21", state="ESTAB")
                    + row(100 + n, local=41001, port=3000, cookie="22")
                    + row(300 + n, remote=B, cookie="23")
                    + row(400 + n, remote="10.4.5.60", cookie="24")
                    + row(700 + n, state="TIME-WAIT", cookie="25"))
        self.assertEqual(self.read(sample(0)), {})
        self.assertEqual(self.read(sample(5)), {A: 20, B: 5})
        self.assertEqual(self.read(sample(13)), {A: 52, B: 13})
        self.nas.snapshot().clear()
        self.assertEqual(self.nas.snapshot(), {A: 52, B: 13})

    def test_short_lived_smb_burst_and_port_reuse(self):
        self.assertEqual(self.read(row(8000000)), {})
        self.assertEqual(self.read(row(8000200)), {A: 200, B: 0})
        self.assertEqual(self.read(row(8000300) + row(500000, port=42000, cookie="ab")),
                         {A: 500300, B: 0})
        self.assertEqual(self.read(row(900, cookie="ad")), {A: 501200, B: 0})
        self.assertEqual(self.read(""), {A: 501200, B: 0})
        self.assertEqual(self.read(row(600, port=44000, cookie="ef")), {A: 501800, B: 0})

    def test_without_cookie_baseline_only_and_wrapped_ipv4(self):
        def bare(n):
            return row(n, cookie=None, remote=f"[::ffff:{A}]")
        self.read("")
        self.assertEqual(self.read(bare(8000000)), {A: 0, B: 0})
        self.assertEqual(self.read(bare(8000100)), {A: 100, B: 0})
        self.assertEqual(self.read(row(50, cookie=None, port=52000)), {A: 100, B: 0})

    def test_same_cookie_reset_does_not_subtract_or_recount(self):
        self.read(row(1000))
        self.assertEqual(self.read(row(1300)), {A: 300, B: 0})
        self.assertEqual(self.read(row(40)), {B: 0})
        self.assertEqual(self.read(row(73)), {A: 33, B: 0})

    def test_discontinuity_rebases_and_stale_data_expires(self):
        self.read(row(100))
        self.assertEqual(self.read(row(200)), {A: 100, B: 0})
        self.t += 5
        self.assertEqual(self.nas.snapshot(), {})
        self.assertEqual(self.read(row(5000000, cookie="ee")), {})
        self.assertEqual(self.read(row(5000007, cookie="ee")), {A: 7, B: 0})
        self.assertEqual(self.read(row(5000200), seconds=-2), {})
        self.assertEqual(self.read(row(2**35, cookie="ae")), {B: 0})

    def test_errors_never_emit_zero_or_bridge_the_gap(self):
        self.read(row(60))
        for failure in (FileNotFoundError(), subprocess.TimeoutExpired("ss", .4),
                        subprocess.CalledProcessError(1, "ss")):
            self.ss.side_effect = failure
            self.assertFalse(self.nas.poll())
            self.assertEqual(self.nas.snapshot(), {})
            self.ss.side_effect = None
            self.assertEqual(self.read(row(5000)), {})
            self.assertEqual(self.read(row(5005)), {A: 5, B: 0})
        self.assertEqual(self.read("invalid output", ok=False), {})
        self.assertEqual(self.read(row(10000)), {})

    def test_invalid_or_duplicate_counter_isolated_per_camera(self):
        for broken in (row(-1), row(2**64), row("bad"), row(30) + row(30),
                       row(1, cookie="junk"), row("2 bytes_received:3"),
                       row(None).replace("rtt:0.9/0.2", "data_segs_in:4")):
            self.read(row(5, remote=B))
            self.assertEqual(self.read(broken + row(20, remote=B), ok=False), {B: 15})
            self.nas = meter.NasBytes([A, B])
        self.read(row(None))
        self.assertEqual(self.read(row(50)), {A: 50, B: 0})


if __name__ == "__main__":
    unittest.main()
