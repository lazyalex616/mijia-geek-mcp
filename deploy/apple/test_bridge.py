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
mapper_spec = importlib.util.spec_from_file_location("map_cards", Path(__file__).with_name("map_cards.py"))
mapper = importlib.util.module_from_spec(mapper_spec)
mapper_spec.loader.exec_module(mapper)


def config():
    rows = []
    # Preserve the original ten accessory IDs and their pinned identities.
    for i, kind in enumerate(("temperature", "humidity", "occupancy", "contact", "motion",
                              "switch", "light", "outlet", "vrf", "scene")):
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
        self.lamp = {1: True, 2: 48, 3: 4000}

    def rpc(self, tool, args):
        if tool == "status":
            return {"connected": True, "responsive": True, "hubKey": "0" * 64}
        if tool == "get_properties" and args["device"] == "demo6":
            i = int(args["properties"][0].split("/")[1])
            name, unit, limits = {1: ("on", None, None), 2: ("brightness", "percentage", [1, 100, 1]),
                                  3: ("color-temperature", "kelvin", [2700, 6500, 100])}[i]
            prop = {"siid": 2, "piid": i, "did": "demo6", "serviceName": "light", "name": name,
                    "value": self.lamp[i], "source": "hub", "transport": "native_mips", "unit": unit}
            if limits:
                prop["range"] = dict(zip(("min", "max", "step"), limits))
                if self.error == "drift":
                    prop["range"]["max"] += 1
            return {"complete": True, "devices": [{"did": "demo6", "model": "example.light.one",
                    "category": "light", "online": True, "properties": [prop]}]}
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
        if tool == "control":
            request, = args["items"]
            i = int(request["property"].split("/")[1])
            item = dict(request, did=request["device"][4:], siid=2, piid=i, transport="native_mips",
                        status="verified" if args["execute"] else "preview")
            if self.error == "misdirected":
                item["piid"] += 1
            if self.error == "wrong_value":
                item["value"] = True
        if not args["execute"]:
            return {"complete": self.error != "preview", "execute": False, "localOnly": True,
                    "transport": "native_mips", "items": [item] if tool == "control" else []}
        self.sent.append(args)
        if self.error == "timeout":
            raise TimeoutError()
        report = {"complete": True, "execute": True, "localOnly": True}
        if tool == "climate":
            change = dict(args["steps"][0], status="verified")
            if self.error != "vrf-mismatch":
                self.temperature = change["value"]
            return dict(report, changes=[change])
        if item["did"] == "demo6" and self.error != "stale":
            self.lamp[i] = item["value"]
        item.update(actual=item["value"] if self.error != "mismatch" else False,
                    readbackTransport="native_mips")
        return dict(report, transport="native_mips", items=[item])

    def lamp_binding(self, brightness=True, color=True):
        row = self.config["bindings"][6]
        row.update(brightness=dict(port="2/2", min=1, max=100, step=1, write=brightness),
                   colorTemperature=dict(port="2/3", min=2700, max=6500, step=100, write=color))
        self.local = hap.Local(self.config, self.folder, self.rpc)
        return row

    def test_hap_light_channels_and_independent_permissions(self):
        row = self.lamp_binding(brightness=False)
        async def exercise():
            driver = hap.make(self.local, self.folder)
            lamp = driver.accessory.accessories[14]
            lamp.update(self.local.read(row))
            self.assertEqual(lamp.values, {"On": True, "Brightness": 48, "ColorTemperature": 250})
            for field in ("Brightness", "On"):
                char = lamp.service.get_characteristic(field)
                self.assertNotIn("pw", char.properties["Permissions"])
                with self.assertRaises(ValueError):
                    await char.delegate.on_set(True, None)
            temp = lamp.service.get_characteristic("ColorTemperature")
            self.assertIn("pw", temp.properties["Permissions"])
            self.assertEqual((temp.properties["minValue"], temp.properties["maxValue"]), (154, 370))
            await temp.delegate.on_set(300, None)
            self.assertEqual(await temp.delegate.on_get(None), 303)
            self.assertEqual(self.sent, [{"items": [{"device": "did:demo6", "property": "2/3", "value": 3300}],
                                          "execute": True}])
        asyncio.run(exercise())

    def test_lamp_strict_levels_and_receipts(self):
        row = self.lamp_binding(color=False)
        row["write"] = True
        for field, value in (("Brightness", 0), ("Brightness", True), ("ColorTemperature", 200), ("Hue", 30)):
            with self.assertRaises(ValueError):
                self.local.write(row, field, value)
        self.lamp[1] = False
        with self.assertRaises(ValueError):
            self.local.write(row, "Brightness", 80)
        self.lamp[1] = True
        for error in ("drift", "wrong_value", "misdirected"):
            self.error = error
            with self.assertRaises(ValueError):
                self.local.write(row, "Brightness", 1)
        self.assertEqual(self.sent, [])
        self.error = None
        self.local.write(row, "Brightness", 88)
        self.local.write(row, "Brightness", 88)
        self.assertEqual(self.lamp[2], 88)
        self.assertEqual(len(self.sent), 1)
        self.error = "stale"
        with self.assertRaises(ValueError):
            self.local.write(row, "Brightness", 70)
        self.assertTrue(self.local.pending.exists())
        with self.assertRaises(ValueError):
            self.local.write(row, "Brightness", 70)
        self.assertEqual(len(self.sent), 2)

    def test_lamp_mapping_and_pin(self):
        row = self.lamp_binding()
        hap.pin(self.folder, self.local.hub, self.local.rows)
        row["colorTemperature"]["write"] = False
        hap.pin(self.folder, self.local.hub, self.local.rows)
        temp = row["colorTemperature"]
        for v, k in ((154, 6500), (250, 4000), (370, 2700)):
            self.assertEqual(hap.lamp_target("ColorTemperature", temp, v), k)
        for v in (153, 371, True, 250.5):
            with self.assertRaises(ValueError):
                hap.lamp_target("ColorTemperature", temp, v)
        for port in ("2/1", "2/2", "3/3"):
            temp["port"] = port
            with self.assertRaises(ValueError):
                hap.bind([row])
        temp["port"] = "2/4"
        with self.assertRaises(ValueError):
            hap.pin(self.folder, self.local.hub, self.local.rows)

    def test_real_hap_offline(self):
        self.lamp_binding()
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


def card(did, category, model, service, props):
    return {"readOnly": True, "online": True, "device": "Fixture", "did": did, "category": category,
            "model": model, "properties": [dict(port=[2, i], name=name, service=service, type="bool",
             readable=True, authorized=True) for i, name in enumerate(props, 1)]}


class Mapping(unittest.TestCase):
    def setUp(self):
        self.bath = card("bath", "bath-heater", hap.BATH, "ptc-bath-heater",
                         ["heating", "ventilation", "blow", "on"])
        self.bath["properties"][-1].update(service="light", port=[3, 1])
        self.fan = card("fan", "fan", "demo.fan.one", "fan", ["on"])
        self.lamp = card("lamp", "lamp", "demo.light.one", "light", ["on", "brightness", "color-temperature"])
        self.lamp["properties"][1].update(type="uint8", unit="percentage", range=dict(min=1, max=100, step=1))
        self.lamp["properties"][2].update(type="uint16", unit="kelvin", range=dict(min=2700, max=6500, step=100))
        self.occupancy = card("occupied", "occupancy-sensor", "demo.occupancy.one", "occupancy-sensor", ["occupancy-status"])
        self.occupancy["properties"][0].update(type="uint8", values=[
            {"description": "No One", "value": 9}, {"description": "Has One", "value": 4}])
        self.cfg = {"hubKey": "0" * 64, "bindings": []}

    def test_stable_read_only_ids_and_unchanged_existing_config(self):
        old = config()
        cards = [self.fan, self.bath, self.lamp, self.occupancy]
        merged, report = mapper.plan(old, cards)
        self.assertEqual(merged, mapper.plan(old, reversed(cards))[0])
        self.assertEqual(merged, mapper.plan(merged, cards)[0])
        self.assertEqual(report["added"], 7)
        self.assertEqual(merged["bindings"][:10], old["bindings"])
        extra = merged["bindings"][10:]
        self.assertTrue(all(not r.get("write") for r in extra))
        self.assertTrue(all(r["aid"] != 7 for r in extra))
        lamp, = [r for r in extra if r["kind"] == "light"]
        self.assertEqual(lamp["colorTemperature"]["port"], "2/3")
        self.assertFalse(hap.writable(lamp, "Brightness"))
        occupancy, = [r for r in extra if r["kind"] == "occupancy"]
        self.assertEqual((occupancy["active"], occupancy["inactive"]), (4, 9))
        different, _ = mapper.plan(old, cards, {r["aid"] for r in extra})
        self.assertFalse({r["aid"] for r in different["bindings"]} & {r["aid"] for r in extra})
        stream = io.StringIO()
        with redirect_stdout(stream):
            asyncio.run(hap.self_test(merged))
        self.assertEqual(json.loads(stream.getvalue())["channels"], 17)

    def test_numeric_sensors_and_model_bound_controls(self):
        light = card("lx", "motion-sensor", "demo.motion.one", "motion-sensor", ["illumination"])
        light["properties"][0].update(type="float", unit="lux")
        heater = card("warm", "heater", "demo.heater.one", "heater", ["on"])
        speaker = card("sound", "speaker", "xiaomi.wifispeaker.oh2p", "speaker", ["mute"])
        pet = card("water", "pet-drinking-fountain", "xiaomi.pet_waterer.70m2", "no-disturb", ["no-disturb"])
        ignored = card("camera", "camera", "example.camera.one", "indicator-light", ["on"])
        merged, _ = mapper.plan(self.cfg, [light, heater, speaker, pet, ignored])
        channels = {r["kind"]: r for r in merged["bindings"]}
        self.assertEqual(set(channels), {"illuminance", "heater", "speakerMute", "petQuiet"})
        for key in ("illuminance", "heater"):
            with self.assertRaises(ValueError):
                hap.bind([dict(channels[key], write=True)])
        with self.assertRaises(ValueError):
            hap.bind([dict(channels["speakerMute"], model="unknown")])
        stream = io.StringIO()
        with redirect_stdout(stream):
            asyncio.run(hap.self_test(merged))
        self.assertEqual(json.loads(stream.getvalue())["channels"], 4)

    def test_never_infer_flags_ports_or_authority(self):
        self.occupancy["properties"][0]["values"] = []
        self.lamp["properties"][1]["unit"] = "lux"
        self.lamp["properties"][2]["port"] = [4, 4]
        self.fan["online"] = False
        self.bath["model"] = "unsupported.model"
        merged, _ = mapper.plan(self.cfg, [self.lamp, self.occupancy, self.fan, self.bath])
        lamp, = merged["bindings"]
        self.assertNotIn("brightness", lamp)
        self.assertNotIn("colorTemperature", lamp)
        self.assertEqual(lamp["kind"], "light")
        wrong = dict(self.lamp, hubKey="1" * 64)
        with self.assertRaises(ValueError):
            mapper.plan(self.cfg, [wrong])
        self.lamp["properties"][2]["port"] = [2, 1]
        with self.assertRaises(ValueError):
            mapper.plan(self.cfg, [self.lamp])

    def test_private_output_and_legacy_explicit_did(self):
        with tempfile.TemporaryDirectory() as path:
            root = Path(path)
            base, source, output = [root / k for k in ("base", "test", "next")]
            legacy = deepcopy(self.bath)
            did = legacy.pop("did")
            for f, value in [(base, self.cfg), (source, dict(did=did, card=legacy))]:
                f.write_text(json.dumps(value), encoding="utf8")
                f.chmod(0o600)
            report = mapper.propose(base, [source], None)
            self.assertFalse(output.exists())
            self.assertEqual(report["added"], 4)
            self.assertTrue(mapper.propose(base, [source], output)["saved"])
            self.assertEqual(len(hap.load_private(output)["bindings"]), 4)
            with self.assertRaises(FileExistsError):
                mapper.propose(base, [source], output)
            self.assertEqual(hap.load_private(base), self.cfg)
            candidate = hap.load_private(output)
            hap.pin(root, self.cfg["hubKey"], hap.bind(candidate["bindings"]))
            candidate["bindings"][0]["port"] = "99/99"
            candidate["state"] = str(root)
            base.write_text(json.dumps(candidate), encoding="utf8")
            with self.assertRaises(ValueError):
                mapper.propose(base, [source], None)

    def test_bath_heating_never_starts_or_runs_in_a_scene(self):
        cfg, _ = mapper.plan(self.cfg, [self.bath])
        heater, = [r for r in cfg["bindings"] if r["kind"] == "bathHeating"]
        heater["write"] = True
        state = [True]
        commands = []
        def rpc(tool, args):
            if tool == "status":
                return dict(connected=True, responsive=True, hubKey=cfg["hubKey"])
            if tool == "get_properties":
                prop = dict(siid=2, piid=1, did="bath", serviceName="ptc-bath-heater", name="heating",
                            source="hub", transport="native_mips", value=state[0])
                return dict(complete=True, devices=[dict(did="bath", model=hap.BATH, online=True,
                            category="bath-heater", properties=[prop])])
            self.assertEqual(tool, "control")
            cmd, = args["items"]
            self.assertIs(cmd["value"], False)
            commands.append(args["execute"])
            if args["execute"]:
                state[0] = False
            item = dict(cmd, did="bath", siid=2, piid=1, status="verified" if args["execute"] else "preview",
                        actual=state[0], transport="native_mips", readbackTransport="native_mips")
            return dict(complete=True, execute=args["execute"], localOnly=True, transport="native_mips", items=[item])
        with tempfile.TemporaryDirectory() as path:
            local = hap.Local(cfg, Path(path), rpc)
            self.assertEqual(local.read(heater), {"On": True})
            local.write(heater, "On", False)
            self.assertEqual(local.read(heater), {"On": False})
            with self.assertRaises(ValueError):
                local.write(heater, "On", True)
            self.assertEqual(commands, [False, True])
        with self.assertRaises(ValueError):
            hap.bind([heater, {"kind":"scene", "name":"scene", "aid":2 if heater["aid"]!=2 else 3,
                               "targets":[{"aid":heater["aid"],"value":True}], "write":True}])
        with self.assertRaises(ValueError):
            hap.bind([dict(heater, model="other.model")])


if __name__ == "__main__":
    unittest.main()
