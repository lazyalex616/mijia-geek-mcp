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


if __name__ == "__main__":
    unittest.main()
