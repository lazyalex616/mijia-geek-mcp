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

    def test_broken_heartbeat_keeps_active_alerts_and_reports_maintenance(self):
        self.state["reported"] = ["grants_due", "storage_space"]
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "last.json"
            for i, data in enumerate((None, b"{", b"[]", b'{"at":false}', b'{"at":1}')):
                if data is not None:
                    path.write_bytes(data)
                now = DAY + i * 300
                raw = health.scheduled_report(sample(now), path, now)
                current, _, unknown, _ = health.sample(raw, now)
                self.assertIn("maintenance", current)
                self.assertTrue({"grants_due", "storage_space"} <= unknown)
                health.tick(self.state, raw, now, Path("/synthetic"))
            self.assertEqual(self.state["reported"], ["grants_due", "maintenance", "storage_space"])
            for i in (5, 6):
                now = DAY + i * 300
                path.write_text(json.dumps(dict(at=now, ok=True, lowSpace=False, expiring=0)))
                raw = health.scheduled_report(sample(now), path, now)
                health.tick(self.state, raw, now, Path("/synthetic"))
            self.assertEqual(self.state["reported"], [])

    def test_partial_heartbeat_checks_independent_evidence(self):
        for field, expected in ((dict(expiring=0, lowSpace=0), {"storage_space"}),
                                (dict(expiring=False, lowSpace=False), {"grants_due"})):
            raw = json.dumps(dict(json.loads(sample(DAY)), scheduler=dict(ok=True, **field))).encode()
            _, _, unknown, _ = health.sample(raw, DAY)
            self.assertEqual(unknown & {"grants_due", "storage_space", "maintenance"}, expected)

    def test_chatter_unknown_never_clears(self):
        body = json.loads(sample(DAY))
        body["activity"] = {"rapidSwitches": 1, "complete": False}
        self.assertIn("chatter", health.sample(json.dumps(body).encode(), DAY)[0])
        body["activity"]["rapidSwitches"] = 0
        self.assertIn("chatter", health.sample(json.dumps(body).encode(), DAY)[2])

    def test_renewal_milestones_are_explicit(self):
        for level, expected in (("upcoming", {"cert_week"}), ("due", {"cert_week", "cert_due"}), (None, set())):
            data = json.loads(sample(DAY))
            data["nativeHub"]["certificateWarning"] = level
            self.assertEqual(health.issues(json.dumps(data).encode(), DAY), (expected, False))

    def report(self, offset, battery=None, offline=None, connected=True, codes=()):
        now = DAY + offset
        report = json.loads(sample(now, codes))
        report.update(battery=battery, offline=offline, geekConnected=connected)
        return health.tick(self.state, json.dumps(report).encode(), now, Path("/synthetic"))

    def detailed(self, offset, **fields):
        now = DAY + offset
        body = json.loads(sample(now))
        body.update(geekConnected=True)
        body.update(fields)
        return health.tick(self.state, json.dumps(body).encode(), now, Path("/synthetic"))

    def test_meter_and_bridge_require_evidence_and_redact_everything_else(self):
        bad = dict(status="fault", fault=23, watts=0, did="DO_NOT_SHARE", name="DO_NOT_SHARE")
        for t in [0, 300, 600]:
            result = self.detailed(t, metering=[bad, {"status": "unavailable"}], bridgeProblems=2)
        self.assertEqual(result, "pushed")
        self.assertEqual(self.state["reported"], ["bridge_drift", "meter_fault"])
        self.assertIn("1 台计量设备", str(self.runner.call_args))
        self.assertIn("2 处桥接绑定异常", str(self.runner.call_args))
        self.assertNotIn("DO_NOT_SHARE", str(self.runner.call_args))
        self.assertNotIn("DO_NOT_SHARE", str(self.state))
        for t, meters in enumerate([None, [], [{"status":"unknown","fault":0}],
                                    [{"status":"off","fault":False}], [None],
                                    [{"status":"unavailable","fault":0}], [dict(bad, fault=None)]]):
            self.assertEqual(self.detailed(900 + t*300, metering=meters, bridgeProblems=None), "quiet")
        self.assertEqual(self.state["reported"], ["bridge_drift", "meter_fault"])
        ok = [dict(status=s, watts=0, fault=0) for s in ("off", "loaded", "no_measured_load")]
        self.assertEqual(self.detailed(3000, metering=ok, bridgeProblems=0), "quiet")
        self.assertEqual(self.detailed(3300, metering=ok, bridgeProblems=0), "pushed")
        self.assertEqual(self.state["reported"], [])

    def test_unverified_codes_and_malformed_counts_are_unknown(self):
        codes = {"bridge_drift", "meter_fault", "device_offline"}
        for value in (None, -1, False, "DO_NOT_SHARE", [], {}):
            report = json.loads(sample(DAY, codes))
            report.update(metering=[{"status":"fault","fault":value}], bridgeProblems=value,
                          offline={"count":value}, geekConnected=True)
            actual, _, unknown, _ = health.sample(json.dumps(report).encode(), DAY)
            self.assertFalse(actual & codes)
            self.assertTrue(codes <= unknown)

    def test_exclusions_clear_old_alerts_without_claiming_device_recovery(self):
        for key in ["hubOnly", "removable"]:
            self.state = health.empty()
            self.state["reported"] = ["device_offline"]
            report = {"count":0, "complete":True, key:1}
            for t in [0, 300]:
                result = self.report(t, offline=report, codes=("device_offline",))
            self.assertEqual(result, "pushed")
            self.assertEqual(self.state["reported"], [])
            self.assertIn("不再计入离线故障", str(self.runner.call_args))
            self.assertNotIn("恢复", str(self.runner.call_args))

    def test_partial_battery_data_warns_but_never_clears(self):
        partial = dict(expected=5, observed=3, low=1, belowPercent=20, complete=False)
        for offset in [0, 300, 600]:
            observed = self.report(offset, partial)
        self.assertEqual(observed, "pushed")
        self.assertIn("1 台低电量设备", str(self.runner.call_args))
        self.assertEqual(self.state["reported"], ["low_battery"])
        for idx, b in enumerate([None, {}, dict(partial, low=0),
                                 dict(partial, observed=False, low=0, complete=True),
                                 dict(partial, observed=0, expected=0, low=0, complete=True)]):
            self.assertEqual(self.report(900 + idx*300, b), "quiet")
        good = dict(partial, observed=5, low=0, complete=True)
        self.assertEqual(self.report(2400, good), "quiet")
        self.assertEqual(self.report(2700, good), "pushed")
        self.assertEqual(self.state["reported"], [])

    def test_offline_impact_and_unknown_are_redacted(self):
        lost = dict(count=2, complete=True, affectedEnabledRules=4, rulesComplete=True)
        for offset in [0, 300, 600]:
            result = self.report(offset, offline=lost)
        self.assertEqual(result, "pushed")
        self.assertIn("涉及 4 条已启用规则", str(self.runner.call_args))
        self.assertNotIn("DO_NOT_SHARE", str(self.runner.call_args))
        self.assertNotIn("DO_NOT_SHARE", str(self.state))
        ok = dict(lost, count=0, affectedEnabledRules=0)
        for offset in [900, 1200, 1500]:
            self.assertEqual(self.report(offset, offline=ok, connected=False), "quiet")
        self.assertEqual(self.report(1800, offline=ok), "quiet")
        self.assertEqual(self.report(2100, offline=dict(ok, complete=False)), "quiet")
        self.assertEqual(self.report(2400, offline=ok), "quiet")
        self.assertEqual(self.report(2700, offline=ok), "pushed")
        self.assertEqual(self.state["reported"], [])

    def test_bad_counts_are_not_forwarded(self):
        for offset in [0, 300, 600]:
            result = self.report(offset, offline=dict(count=1, affectedEnabledRules="DO_NOT_SHARE"))
        self.assertEqual(result, "pushed")
        self.assertNotIn("DO_NOT_SHARE", str(self.runner.call_args))
        self.assertNotIn("涉及", str(self.runner.call_args))

    def test_aggregate_debounce_and_recovery(self):
        bad = ("hub_offline", "subscriptions", "automation")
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
