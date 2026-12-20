"""Offline eligibility and HAP loopback rehearsal. No HomeKit advertisement."""
import asyncio
import importlib.util
import io
import json
import tempfile
import unittest
from contextlib import redirect_stdout
from copy import deepcopy
from pathlib import Path

spec = importlib.util.spec_from_file_location("local_hap", Path(__file__).with_name("bridge.py"))
hap = importlib.util.module_from_spec(spec)
spec.loader.exec_module(hap)


def config():
    rows = []
    for i, kind in enumerate(hap.PORTS):
        aid = i + 8
        d = {"kind": kind, "name": kind + " demo", "aid": aid}
        if kind == "scene":
            d.update(targets=[{"aid": 13, "value": True}], write=True)
        elif kind == "vrf":
            d.update(unit="demo", deviceKey="1" * 32, write=True)
        else:
            d.update(did="demo" + str(i), model=f"example.{kind}.one", port="2/1")
            if kind in hap.FLAGS:
                d.update(active=1, inactive=0)
        if kind == "switch":
            d["write"] = True
        rows.append(d)
    return {"hubKey": "0" * 64, "bindings": rows}


class Cases(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.config = config()
        self.local = hap.Local(self.config, self.folder, self.rpc)
        self.sent = []
        self.error = None
        self.temperature = 24

    def rpc(self, tool, args):
        if tool == "status":
            return {"connected": True, "responsive": True, "hubKey": "0" * 64}
        if tool == "get_properties":
            return {"complete": True, "devices": [{
                "model": "example.switch.one", "online": True, "did": "demo5",
                "category": "outlet" if self.error == "outlet" else "switch",
                "properties": [{"siid": 2, "piid": 1, "did": "demo5", "serviceName": "switch", "name": "on",
                                "source": "hub", "transport": "native_mips", "cached": self.error == "cached",
                                "value": False}]}]}
        if tool == "climate" and "steps" not in args:
            return {"transport": "native_miio", "complete": True, "devices": [{
                "name": "demo", "deviceKey": "1" * 32, "transport": "native_miio", "online": True,
                "power": True, "mode": 0, "roomTemperature": 25, "temperature": self.temperature}]}
        if not args["execute"]:
            return {"complete": self.error != "preview", "execute": False, "localOnly": True}
        self.sent.append(args)
        if self.error == "timeout":
            raise TimeoutError()
        report = {"complete": True, "execute": True, "localOnly": True}
        if tool == "climate":
            change = dict(args["steps"][0], status="verified")
            if self.error != "vrf-mismatch":
                self.temperature = change["value"]
            return dict(report, changes=[change])
        return dict(report, items=[{"actual": self.error != "mismatch", "status": "verified", "did": "demo5",
                                    "readbackTransport": "native_mips", "siid": 2, "piid": 1}])

    def test_real_hap_offline(self):
        stream = io.StringIO()
        with redirect_stdout(stream):
            asyncio.run(hap.self_test(self.config))
        self.assertEqual(json.loads(stream.getvalue()), {
            "paired": False, "calls": 0, "channels": 10, "broadcast": False})

    def test_read_only_metadata(self):
        async def exercise():
            driver = hap.make(self.local, self.folder)
            light = driver.accessory.accessories[14]
            self.assertNotIn("pw", light.service.get_characteristic("On").properties["Permissions"])
            switch = driver.accessory.accessories[13]
            self.assertIn("pw", switch.service.get_characteristic("On").properties["Permissions"])
            self.assertFalse(switch.available)
            switch.update(self.local.read(switch.row))
            self.assertTrue(switch.available)
            char = switch.service.get_characteristic("On")
            await char.delegate.on_set(True, None)
            self.assertEqual(len(self.sent), 1)
            self.assertTrue(await char.delegate.on_get(None))
        asyncio.run(exercise())

    def test_duplicate_unknown_or_moved(self):
        for patch in ({"kind": "other"}, {"aid": 1}, {"unknown": "setting"}, {"write": 1}):
            rows = deepcopy(self.config["bindings"])
            rows[0].update(patch)
            with self.assertRaises(ValueError):
                hap.bind(rows)
        hap.pin(self.folder, self.local.hub, self.local.rows)
        moved = deepcopy(self.local.rows)
        moved[13]["port"] = "3/1"
        with self.assertRaises(ValueError):
            hap.pin(self.folder, self.local.hub, moved)

    def test_refuse_before_send(self):
        for reason in ("cached", "outlet", "preview"):
            self.error = reason
            with self.assertRaises(ValueError):
                self.local.write(self.local.rows[13], "On", True)
        with self.assertRaises(ValueError):
            self.local.write(self.local.rows[14], "On", True)
        self.assertEqual(self.sent, [])

    def test_lost_ack_survives_restart(self):
        self.error = "timeout"
        with self.assertRaises(TimeoutError):
            self.local.write(self.local.rows[13], "On", True)
        restarted = hap.Local(self.config, self.folder, self.rpc)
        self.error = None
        with self.assertRaises(ValueError):
            restarted.write(self.local.rows[13], "On", True)
        self.assertEqual(len(self.sent), 1)

    def test_scene_and_mismatch(self):
        self.local.write(self.local.rows[17], "On", True)
        self.assertEqual(self.sent[0]["items"][0]["device"], "did:demo5")
        self.error = "mismatch"
        with self.assertRaises(ValueError):
            self.local.write(self.local.rows[17], "On", True)
        self.assertTrue(self.local.pending.exists())

    def test_climate_is_pinned_and_read_back(self):
        vrf = self.local.rows[16]
        self.local.write(vrf, "TargetTemperature", 26)
        self.assertEqual(self.sent[0]["steps"][0]["before"], 24)
        self.assertEqual(self.sent[0]["steps"][0]["deviceKey"], "1" * 32)
        self.assertEqual(self.local.read(vrf)["TargetTemperature"], 26)
        self.error = "vrf-mismatch"
        with self.assertRaises(ValueError):
            self.local.write(vrf, "TargetTemperature", 28)
        self.assertTrue(self.local.pending.exists())


if __name__ == "__main__":
    unittest.main()
