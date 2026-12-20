"""Offline contracts only. Do not open a real adapter, private file or radio."""
import argparse
import asyncio
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace as Obj
import unittest
from unittest.mock import patch

source = Path(__file__).with_name("receiver.py")
spec = importlib.util.spec_from_file_location("receiver", source)
ble = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ble)
address = "02:00:00:00:00:01"
device = dict(device="example", address=address, model="MJWSD05MMC")
inventory = ble.inventory({"sensors": [device]})
sample = dict(device="example", property="temperature", value=24, observedAt=350000)


class ReceiverTests(unittest.TestCase):
    def test_offline_binary_without_network_or_driver(self):
        p = subprocess.run([sys.executable, "-IB", str(source), "--self-test"], capture_output=True, timeout=8)
        self.assertEqual(p.returncode, 0)
        self.assertFalse(json.loads(p.stdout)["hardware"])
        self.assertTrue(json.loads(p.stdout)["complete"])
        self.assertNotIn(b"02:00", p.stdout)

    def test_reject_bad_ids_duplicate_labels_and_keys(self):
        with self.assertRaises(ValueError):
            ble.parse(b'{"device":"a","device":"b"}')
        for item in [device, dict(device, device="other"), dict(device, model="unsupported"),
                     dict(device, address="02:00:00:00:00:02")]:
            with self.assertRaises(ValueError):
                ble.inventory({"sensors": [device, item]})
        for mapping in [{"example": "bad"}, {}, {"extra": "00" * 16}]:
            with self.assertRaises(ValueError):
                ble.keys(mapping, inventory)

    def test_fresh_fields_only(self):
        for row in [dict(sample, device="unexpected"), dict(sample, observedAt=1),
                    dict(sample, observedAt=350001), dict(sample, value=True),
                    dict(sample, value=float("inf")), dict(sample, value=-100),
                    dict(sample, property="unknown"), dict(sample, extra="metadata")]:
            with self.assertRaises(ValueError):
                ble.normalize(inventory, [row], "stdin", 350000)
        report = ble.normalize(inventory, [sample, dict(sample, property="humidity")], "stdin", 350000)
        self.assertTrue(report["complete"])
        self.assertFalse(report["hardware"])
        self.assertNotIn(address, json.dumps(report))
        self.assertFalse(ble.normalize(inventory, [], "listen", 350000)["complete"])

    def test_motion_and_contact_exact_booleans(self):
        for model, prop in [("MCCGQ02HL", "contact"), ("RTCGQ02LM", "motion")]:
            inv = ble.inventory({"sensors": [dict(device, model=model)]})
            row = dict(sample, property=prop, value=False)
            self.assertTrue(ble.normalize(inv, [row], "stdin", 350000)["complete"])
            with self.assertRaises(ValueError):
                ble.normalize(inv, [dict(row, value=1)], "stdin", 350000)

    def test_passive_interface_is_allowlisted_and_never_pairs(self):
        state = {}
        class Scanner:
            def __init__(self, **kw):
                state.update(kw)

            async def __aenter__(self):
                for peer in ["02:00:00:00:00:02", address, address]:
                    state["detection_callback"](Obj(address=peer), Obj(service_data={ble.FE95: b"test"}, rssi=-50))

            async def __aexit__(self, *args):
                return False

        class Parser:
            def __init__(self, bindkey):
                state["count"] = state.get("count", 0) + 1

            def supported(self, packet):
                return packet.address == address

            def update(self, packet):
                self.bindkey_verified = state["verified"]
                self.decryption_failed = False
                return Obj(devices={None: Obj(model="MJWSD05MMC")},
                           entity_values={1: Obj(name="Temperature", native_value=21.2)},
                           binary_entity_values={})
        with patch.dict(sys.modules, {"bleak": Obj(BleakScanner=Scanner),
                                    "home_assistant_bluetooth": Obj(BluetoothServiceInfo=Obj),
                                    "xiaomi_ble": Obj(XiaomiBluetoothDeviceData=Parser)}), patch.object(sys, "platform", "linux"):
            for ok in [True, False]:
                state.update(count=0, verified=ok)
                rows = asyncio.run(ble.listen(inventory, {"example": bytes(16)}, 0))
                self.assertEqual(bool(rows), ok)
                self.assertEqual(state["count"], 1)
                self.assertEqual(state["scanning_mode"], "passive")

    @unittest.skipUnless(os.name == "posix", "Unix private file policy")
    def test_private_file_and_stdin(self):
        with tempfile.TemporaryDirectory() as temp:
            p = Path(temp).resolve() / "policy.json"
            p.write_text(json.dumps({"sensors": [device]}), encoding="utf-8")
            p.chmod(0o644)
            with self.assertRaises(ValueError):
                ble.private(p)
            p.chmod(0o600)
            self.assertEqual(ble.private(p), {"sensors": [device]})
            alias = p.with_name("link")
            alias.symlink_to(p)
            with self.assertRaises(ValueError):
                ble.private(alias)
            args = argparse.Namespace(policy=p, keys=p, self_test=False, stdin=True)
            with self.assertRaises(ValueError):
                ble.run(args)


service_spec = importlib.util.spec_from_file_location("monitor", source.with_name("watch.py"))
watch = importlib.util.module_from_spec(service_spec)
service_spec.loader.exec_module(watch)


class MonitorTests(unittest.TestCase):
    def setUp(self):
        self.now = 150000
        self.cfg = {"retentionDays": 2, "quietSeconds": 60, "maxSamples": 1000,
                    "rules": [{"id":"humid","device":"example","property":"humidity",
                               "operator":"gt","threshold":65,"cooldown":30}]}
        self.db = watch.sqlite3.connect(":memory:")
        self.addCleanup(self.db.close)

    def frame(self, packet, value, delay=1000, execute=True):
        self.now += delay
        rows = [] if value is None else [dict(sample, property="humidity", value=value,
                                                    observedAt=self.now)]
        with patch.object(watch.radio, "decode", return_value=rows), patch.object(watch, "millis", return_value=self.now):
            return self.service.radio_frame("example", packet, -51, self.now, bytes(16), execute)

    def monitor(self, controls=False):
        if controls:
            self.cfg.update(allowActions=True, hubKey="a"*64)
            path = Path.cwd().resolve() / "example.json"
            self.cfg["rules"][0].update(scene=str(path), sha256="0"*64)
        self.service = watch.Monitor(self.db, inventory, self.cfg, self.now)

    def test_radio_authentication_dedup_rssi_and_quiet_are_independent(self):
        self.monitor()
        self.assertFalse(self.frame(b"invalid", None))
        self.assertIsNone(watch.report(self.db, 5)["sensors"][0]["lastSeen"])
        self.frame(b"first", 41)
        first = self.now
        self.frame(b"first", 41)
        self.assertEqual(watch.report(self.db, 5)["sensors"][0]["lastSeen"], first)
        self.now += 61000
        self.service.tick(self.now)
        self.service.tick(self.now)
        self.assertEqual(len(watch.report(self.db, 5)["events"]), 1)
        self.assertFalse(self.frame(b"second", 66))
        report = watch.report(self.db, 8)
        self.assertEqual([e["kind"] for e in report["events"]], ["frames_resumed", "no_recent_frames"])
        self.assertEqual(len(report["samples"]), 2)
        self.assertEqual(report["sensors"][0]["rssi"], -51)
        self.assertNotIn(address, json.dumps(report))
        self.service.tick(self.now + 2 * watch.DAY + 1)
        self.assertEqual(watch.report(self.db, 8)["samples"], [])

    def test_detector_cooldown_and_no_commands_without_matching_policy(self):
        self.monitor()
        for i, level in enumerate([50, 70, 71, 60, 85]):
            self.assertFalse(self.frame(bytes([i]), level))
        self.assertEqual(len(watch.report(self.db, 10)["events"]), 1)
        self.assertFalse(self.frame(b"return", 60))
        self.assertFalse(self.frame(b"high", 84, delay=31000))
        self.assertEqual(len(watch.report(self.db, 10)["events"]), 2)
        with self.assertRaises(ValueError):
            watch.policy(dict(self.cfg, allowActions=True), inventory)

    def test_pending_marker_persists_after_timeout_or_restart(self):
        self.monitor(True)
        self.assertFalse(self.frame(b"first", 50))
        self.assertFalse(self.frame(b"pre", 80, execute=False))
        self.assertFalse(self.frame(b"low", 40))
        commands = self.frame(b"high", 80, delay=31000)
        self.assertEqual(len(commands), 1)
        self.service.finish(commands[0], self.now, False)
        self.monitor(True)
        self.assertFalse(self.frame(b"low2", 45))
        self.assertFalse(self.frame(b"high2", 88, delay=31000))
        report = watch.report(self.db, 8)
        self.assertEqual(report["unconfirmed"], ["humid"])
        self.assertEqual(report["events"][0]["kind"], "unresolved_no_retry")
        with self.assertRaises(ValueError):
            watch.Monitor(self.db, inventory, dict(self.cfg, quietSeconds=90), self.now)

    def test_predecoded_input_is_never_accepted(self):
        for arg in ("--stdin", "--self-test"):
            p = subprocess.run([sys.executable, "-IB", str(source.with_name("watch.py")), "--monitor",
                                "--execute", "--state", str(Path.cwd()), arg], capture_output=True)
            self.assertNotEqual(p.returncode, 0)
        self.monitor(True)
        with patch.object(watch, "millis", return_value=self.now + 12000):
            with self.assertRaises(ValueError):
                self.service.radio_frame("example", b"old", -55, self.now, bytes(16), True)

    def test_only_pinned_one_step_lighting_and_verified_result(self):
        self.monitor(True)
        rule = self.cfg["rules"][0]
        item = {"device":"did:fixture","property":"light/on","value":True}
        plan = {"steps":[{"devices":[item]}]}
        with patch.object(watch.radio, "private", return_value=plan):
            for field, bad in [("device", "Room"), ("property", "switch/on"), ("value", 1)]:
                original = item[field]
                item[field] = bad
                with self.assertRaises(ValueError):
                    watch.allowed_scene(Path(rule["scene"]), rule["sha256"])
                item[field] = original
        with tempfile.TemporaryDirectory() as d:
            args = Obj(cli="fixture", state=Path(d), execute=True, config="config", keys="keys", policy="inventory")
            def private(path, **kwargs):
                return {"config":self.cfg,"keys":{"example":"00"*16},"inventory":{"sensors":[device]}}.get(path, plan)
            status = {"hubKey":self.cfg["hubKey"],"responsive":True}
            ok = {"complete":True,"localOnly":True,"execute":True,"receipts":[{"complete":True}]}
            with patch.object(watch.radio, "private", side_effect=private), patch.object(watch, "millis", return_value=self.now):
                for values, result in [([status,ok], True),([dict(status, hubKey="b"*64)],False),
                                       ([status,dict(ok,complete=False)],False),([status,TimeoutError()],False)]:
                    with patch.object(watch, "cli_json", side_effect=values) as mocked:
                        self.assertEqual(watch.dispatch(args, self.service, rule, self.now, {"example":bytes(16)}), result)
                        self.assertEqual(len(values), mocked.call_count)

    @unittest.skipUnless(os.name == "posix", "Unix private files")
    def test_approved_bytes_and_status_do_not_need_a_real_adapter(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d).resolve()
            p = root / "scene.json"
            p.write_bytes(b'{"steps":[{"devices":[{"device":"did:lamp","property":"light/on","value":true}]}]}')
            p.chmod(0o600)
            digest = watch.hashlib.sha256(p.read_bytes()).hexdigest()
            self.assertIn("steps", watch.allowed_scene(p,digest))
            p.write_bytes(p.read_bytes()+b" ")
            with self.assertRaises(ValueError):
                watch.allowed_scene(p,digest)
            db = watch.state_file(root)
            with watch.contextlib.closing(watch.sqlite3.connect(db)) as conn:
                watch.Monitor(conn, inventory, self.cfg, self.now)
            db.chmod(0o600)
            status = watch.run(Obj(state=root, status=True, execute=False, cli=None, config=None,
                                   keys=None, policy=None, limit=25))
            self.assertEqual(status["sensors"][0]["device"], "example")

if __name__ == "__main__":
    unittest.main()
