"""Synthetic input only. Never call a configured sender during tests."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

script = Path(__file__).with_name("health.py").absolute()
spec = importlib.util.spec_from_file_location("health_fixture", script)
health = importlib.util.module_from_spec(spec)
spec.loader.exec_module(health)
DAY = 1700000000 // 86400 * 86400 + 3600  # 09:00 at UTC+8
NIGHT = DAY + 14 * 3600


def sample(now, codes=(), left=300000):
    return json.dumps({"at": now * 1000, "issues": list(codes), "nativeHub": {"remainingSeconds": left},
                       "vrf": [{"name": "DO_NOT_SHARE", "deviceKey": "DO_NOT_SHARE"}]}).encode()


class Notifications(unittest.TestCase):
    def setUp(self):
        self.state = health.empty()
        self.runner = patch.object(health.subprocess, "run").start()
        self.addCleanup(patch.stopall)
        self.runner.return_value = subprocess.CompletedProcess([], 0, b"200 pushed\n")

    def step(self, now, *codes, left=300000):
        return health.tick(self.state, sample(now, codes, left), now, Path("/synthetic"))

    def test_renewal_milestones_are_explicit(self):
        for level, expected in (("upcoming", {"cert_week"}), ("due", {"cert_week", "cert_due"}), (None, set())):
            data = json.loads(sample(DAY))
            data["nativeHub"]["certificateWarning"] = level
            self.assertEqual(health.issues(json.dumps(data).encode(), DAY), (expected, False))

    def test_aggregate_debounce_and_recovery(self):
        bad = ("hub_offline", "device_offline", "automation")
        self.assertEqual(self.step(DAY, *bad), "quiet")
        self.assertEqual(self.step(DAY + 300, *bad), "quiet")
        self.assertEqual(self.step(DAY + 600, *bad), "pushed")
        self.assertEqual(self.step(DAY + 1200, *bad), "quiet")
        self.assertEqual(self.step(DAY + 1500), "quiet")
        self.assertEqual(self.step(DAY + 1800), "pushed")
        self.assertEqual(self.state["reported"], [])
        self.assertEqual(self.runner.call_count, 2)

    def test_duplicate_and_missing_samples_break_streak(self):
        for offset in [0, 0, 300, 1600, 1900]:
            self.assertEqual(self.step(DAY + offset, "vrf_fault"), "quiet")
        self.assertEqual(self.step(DAY + 2200, "vrf_fault"), "pushed")

    def test_quiet_hours_wait_and_drop_resolved_fault(self):
        for offset in [0, 300, 600]:
            self.assertEqual(self.step(NIGHT + offset, "cooling_weak"), "quiet")
        morning = NIGHT + 9 * 3600
        for offset in [-900, -600, -300]:
            self.assertEqual(self.step(morning + offset, "temperature_stale"), "quiet")
        self.assertEqual(self.step(morning, "temperature_stale"), "pushed")
        self.assertEqual(self.state["reported"], ["temperature_stale"])
        self.runner.assert_called_once()

    def test_certificate_urgent_once_even_after_early_warning(self):
        for offset in [0, 300, 600]:
            self.step(DAY + offset, "certificate")
        self.assertEqual(self.step(NIGHT, "certificate", left=86400), "pushed")
        self.assertEqual(self.step(NIGHT + 300, "certificate", left=0), "quiet")
        self.assertEqual(self.runner.call_count, 2)
        self.assertEqual(self.state["reported"], ["certificate"])

    def test_input_failure_is_not_evidence_of_recovery(self):
        self.step(DAY, "certificate", left=600)
        for i, raw in enumerate([b"", b"{", sample(DAY), b"[]"], 1):
            result = health.tick(self.state, raw, DAY + i * 300, Path("/synthetic"))
            if i == 3:
                self.assertEqual(result, "pushed")
        self.assertEqual(self.state["reported"], ["certificate", "unreadable"])
        for raw in [b"\xff", b"x" * (health.MAX_BYTES + 1), b'{"issues":{}}']:
            self.assertEqual(health.issues(raw, DAY), ({"unreadable"}, False))

    def test_never_forward_untrusted_text_and_respect_hub_mute(self):
        self.runner.return_value = subprocess.CompletedProcess([], 0, b"200 muted\n")
        for i in range(3):
            observed = self.step(DAY + i * 300, "DO_NOT_SHARE")
        self.assertEqual(observed, "muted")
        self.assertNotIn("DO_NOT_SHARE", str(self.runner.call_args))
        self.assertNotIn("DO_NOT_SHARE", str(self.state))
        self.assertEqual(self.step(DAY + 1800, "DO_NOT_SHARE"), "quiet")
        self.runner.assert_called_once()

    def test_failed_sender_no_retry_in_same_process(self):
        self.runner.return_value = subprocess.CompletedProcess([], 0, b"200 failed")
        self.assertEqual(self.step(DAY, "certificate", left=1), "failed")
        self.assertEqual(self.state["reported"], [])
        self.runner.assert_called_once()
        self.runner.return_value = subprocess.CompletedProcess([], 0, b"200 pushed")
        self.assertEqual(self.step(DAY + 300, "certificate", left=0), "pushed")

    def test_test_message_and_preview_leave_state_untouched(self):
        argv = ["health.py", "--test", "--sender", str(script.with_name("fixture-sender"))]
        with patch.object(sys, "argv", argv), patch("builtins.print"):
            self.assertEqual(health.main(), 0)
        self.runner.assert_called_once()
        with patch.object(sys, "argv", argv+["--dry-run"]), patch("builtins.print"):
            self.assertEqual(health.main(), 0)
        self.runner.assert_called_once()

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux private directory contract")
    def test_disk_state_and_private_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).absolute()
            state = root / "state"
            now = int(time.time())
            report = sample(now, left=1)
            self.assertEqual(health.process(state, None, report, True), "would-notify")
            self.assertFalse(state.exists())
            self.assertEqual(health.process(state, None, report, False), "pushed")
            self.assertEqual(health.process(state, None, report, False), "quiet")
            self.assertEqual(os.stat(state).st_mode & 0o777, 0o700)
            path = state / health.STATE
            self.assertEqual(os.stat(path).st_mode & 0o777, 0o600)
            self.assertNotIn("DO_NOT_SHARE", path.read_text())
            path.chmod(0o644)
            with self.assertRaises(ValueError):
                health.process(state, None, report, False)
            path.unlink()
            path.symlink_to(root / "absent")
            with self.assertRaises(OSError):
                health.process(state, None, report, False)
            self.assertFalse((root / "absent").exists())
            self.runner.assert_called_once()


if __name__ == "__main__":
    unittest.main()
