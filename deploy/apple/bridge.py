#!/usr/bin/env python3
"""Optional, separately paired local HomeKit bridge. No account API or HA."""
import argparse
import asyncio
import hashlib
import ipaddress
import json
import logging
import os
import re
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from pyhap.accessory import Accessory, Bridge
from pyhap.delegates import CharacteristicDelegate
from pyhap.accessory_driver import AccessoryDriver

# HAP service, characteristic, approved category, exact model property
PORTS = {
    "temperature": ("TemperatureSensor", "CurrentTemperature", "temperature-humidity-sensor", "temperature"),
    "humidity": ("HumiditySensor", "CurrentRelativeHumidity", "temperature-humidity-sensor", "relative-humidity"),
    "occupancy": ("OccupancySensor", "OccupancyDetected", "occupancy-sensor", "occupancy-status"),
    "contact": ("ContactSensor", "ContactSensorState", "magnet-sensor", "contact-state"),
    "motion": ("MotionSensor", "MotionDetected", "motion-sensor", "motion-state"),
    "switch": ("Switch", "On", "switch", "on"),
    "light": ("Lightbulb", "On", "light", "on"),
    "outlet": ("Outlet", "On", "outlet", "on"),
    "vrf": ("Thermostat", None, None, None),
    "scene": ("Switch", "On", None, None),
}
OUTPUTS = {"switch", "light", "outlet"}
FLAGS = {"contact", "motion", "occupancy"}


def check(truth):
    if not truth:
        raise ValueError("Invalid binding or unavailable local data")


def text(v):
    return isinstance(v, str) and v.isprintable() and 0 < len(v) <= 128 and v.strip() == v


def load_private(path):
    info = path.lstat()
    check(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_size <= 65536)
    if os.name == "posix":
        check(info.st_mode & 0o077 == 0)
    return json.loads(path.read_bytes())


def private_dir(p):
    check(p.is_absolute() and stat.S_ISDIR(p.lstat().st_mode))
    if os.name == "posix":
        check(p.lstat().st_mode & 0o077 == 0)


def bind(rows):
    check(isinstance(rows, list) and 1 <= len(rows) <= 64)
    by_id, channels = {}, set()
    for row in rows:
        kind = row["kind"]
        aid = row["aid"]
        check(type(aid) is int and 2 <= aid <= 65535 and aid != 7 and aid not in by_id)
        check(text(row["name"]) and kind in PORTS and type(row.get("write", False)) is bool)
        fields = {"kind", "aid", "name", "write"}
        check(not row.get("write") or kind in OUTPUTS | {"vrf", "scene"})
        if kind == "vrf":
            fields |= {"unit", "deviceKey"}
            check(text(row["unit"]) and re.fullmatch("[a-f0-9]{32}", row["deviceKey"]))
            channel = ("vrf", row["deviceKey"])
        elif kind == "scene":
            fields.add("targets")
            check(isinstance(row["targets"], list) and 1 <= len(row["targets"]) <= 12)
            channel = ("scene", aid)
        else:
            fields |= {"did", "port", "model"}
            check(re.fullmatch(r"[0-9A-Za-z_.:-]{1,128}", row["did"]) and text(row["model"]))
            check(re.fullmatch(r"[1-9][0-9]{0,8}/[1-9][0-9]{0,8}", row["port"]))
            channel = (row["did"], row["port"])
            if kind in FLAGS:
                fields |= {"active", "inactive"}
                check(type(row["active"]) in (bool, int) and type(row["active"]) is type(row["inactive"]))
                check(row["active"] != row["inactive"])
        check(not row.keys() - fields and channel not in channels)
        channels.add(channel)
        by_id[aid] = row
    for r in by_id.values():
        if r["kind"] == "scene":
            seen = set()
            for x in r["targets"]:
                check(x.keys() == {"aid", "value"} and type(x["value"]) is bool and type(x["aid"]) is int)
                check(x["aid"] not in seen)
                target = by_id[x["aid"]]
                check(target["kind"] in OUTPUTS and target.get("write") is True)
                seen.add(x["aid"])
    return by_id


def pin(directory, hub, bindings):
    """Never reuse a HomeKit accessory ID for another physical channel."""
    p = directory / "channels.json"
    manifest = {"hub": hub, "channels": {str(k): hashlib.sha256(json.dumps(
        {f: v for f, v in row.items() if f not in {"name", "write"}}, sort_keys=True
    ).encode()).hexdigest() for k, row in bindings.items()}}
    if p.exists():
        prior = load_private(p)
        check(prior["hub"] == hub and all(manifest["channels"].get(k, v) == v for k, v in prior["channels"].items()))
        manifest["channels"].update(prior["channels"])
    with tempfile.NamedTemporaryFile("w", dir=directory, delete=False) as f:
        json.dump(manifest, f)
    os.replace(f.name, p)


def cli(exe, tool, args):
    """Only structured arguments. Authentication stays inside the existing CLI."""
    r = subprocess.run([exe, "rules", "call", "mijia_" + tool,
                        json.dumps(args, separators=(",", ":"))], shell=False,
                       stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL, stdout=subprocess.PIPE,
                       timeout=35, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    check(r.returncode == 0 and len(r.stdout) <= 1048576)
    result = json.loads(r.stdout)
    check(result.get("truncated") is not True)
    return result


class Local:
    def __init__(self, cfg, directory, rpc):
        self.rows = bind(cfg["bindings"])
        self.hub = cfg["hubKey"]
        check(re.fullmatch("[0-9a-f]{64}", self.hub))
        self.rpc = rpc
        self.pending = directory / "pending.json"
        self.lock = asyncio.Lock()
        self.healthy = False

    def identity(self):
        v = self.rpc("status", {"verify": True})
        check(v["connected"] is True and v["responsive"] is True and v["hubKey"] == self.hub)

    def port(self, row):
        reply = self.rpc("get_properties", {"device": row["did"], "properties": [row["port"]],
                                            "maxAgeSeconds": 0, "allowHa": False})
        check(reply["complete"] is True)
        device, = reply["devices"]
        prop, = device["properties"]
        kind = row["kind"]
        _, _, category, expected = PORTS[kind]
        check(device["did"] == row["did"] == prop["did"] and device["model"] == row["model"])
        check(device["online"] is True and (device["category"] == category or
                                          kind == "light" and device["category"] == "ceiling-light"))
        check(prop["source"] == "hub" and prop["transport"] == "native_mips"
              and prop.get("stale") is not True and prop.get("cached") is not True and not prop.get("error"))
        check(f"{prop['siid']}/{prop['piid']}" == row["port"] and prop["name"] == expected)
        if kind in OUTPUTS:
            service = "light" if kind == "light" else "switch"
            check(prop["serviceName"] == service and type(prop["value"]) is bool)
        return prop["value"]

    def unit(self, row):
        report = self.rpc("climate", {"device": row["unit"]})
        check(report["transport"] == "native_miio" and report["complete"] is True)
        device, = report["devices"]
        check(device["transport"] == "native_miio" and device["online"] is True and not device.get("errors"))
        check(device["deviceKey"] == row["deviceKey"] and device["name"] == row["unit"])
        check(type(device["power"]) is bool and device["mode"] in (0, 1))
        check(16 <= device["temperature"] <= 32 and 0 <= device["roomTemperature"] <= 100)
        return device

    def read(self, row):
        kind = row["kind"]
        if kind == "scene":
            return {"On": False}
        if kind == "vrf":
            d = self.unit(row)
            state = (1 if d["mode"] == 1 else 2) if d["power"] else 0
            return {"CurrentHeatingCoolingState": state, "TargetHeatingCoolingState": state,
                    "CurrentTemperature": d["roomTemperature"], "TargetTemperature": d["temperature"]}
        actual = self.port(row)
        if kind in FLAGS:
            check(type(actual) is type(row["active"]) and actual in (row["active"], row["inactive"]))
            actual = actual == row["active"]
            if kind != "motion":
                actual = int(actual)
        elif kind in {"temperature", "humidity"}:
            check(type(actual) in (int, float) and (0 if kind == "humidity" else -50) <= actual <= 100)
        result = {PORTS[kind][1]: actual}
        if kind == "outlet":
            # This is availability of the relay, not a metered load.
            result["OutletInUse"] = actual
        return result

    def write(self, row, field, value, cancelled=None):
        check(row.get("write") is True and not self.pending.exists())
        self.identity()
        if row["kind"] == "vrf":
            before = self.unit(row)
            if field == "TargetTemperature":
                check(type(value) in (int, float) and 16 <= value <= 32 and int(value) == value)
                key, target = "temperature", int(value)
            else:
                check(field == "TargetHeatingCoolingState" and type(value) is int and value in (0, 1, 2))
                key, target = "power", False
                if value and before["power"]:
                    key, target = "mode", 1 if value == 1 else 0
                elif value:
                    # Never start then change the mode, or vice versa.
                    check(before["mode"] == (1 if value == 1 else 0))
                    target = True
            if before[key] == target:
                return
            tool = "climate"
            payload = {"steps": [{"device": row["unit"], "deviceKey": row["deviceKey"],
                                  "property": key, "value": target, "before": before[key]}]}
        else:
            check(type(value) is bool and field == "On")
            if row["kind"] == "scene":
                if not value:
                    return
                targets = [(self.rows[t["aid"]], t["value"]) for t in row["targets"]]
            else:
                check(row["kind"] in OUTPUTS)
                targets = [(row, value)]
            changed = [(r, v) for r, v in targets if self.port(r) != v]
            if not changed:
                return
            tool = "control"
            payload = {"items": [{"device": "did:" + r["did"], "property": r["port"], "value": v}
                                 for r, v in changed]}
        preview = self.rpc(tool, dict(payload, execute=False))
        check(preview["execute"] is False and preview["complete"] is True and preview["localOnly"] is True)
        check(cancelled is None or not cancelled.is_set())
        with self.pending.open("x", encoding="utf8") as f:
            json.dump({"aid": row["aid"], "field": field, "at": int(time.time())}, f)
            f.flush()
            os.fsync(f.fileno())
        check(cancelled is None or not cancelled.is_set())
        receipt = self.rpc(tool, dict(payload, execute=True))
        check(receipt["execute"] is True and receipt["complete"] is True and receipt["localOnly"] is True)
        if tool == "climate":
            change, = receipt["changes"]
            check(change["status"] in ("verified", "unchanged") and change["deviceKey"] == row["deviceKey"])
            check(change["property"] == key and change["value"] == target and self.unit(row)[key] == target)
        else:
            check(len(receipt["items"]) == len(changed))
            for (r, v), item in zip(changed, receipt["items"]):
                check(item["status"] == "verified" and item["actual"] is v and item["did"] == r["did"])
                check(f"{item['siid']}/{item['piid']}" == r["port"] and item["readbackTransport"] == "native_mips")
        self.pending.unlink()


class Callback(CharacteristicDelegate):
    def __init__(self, channel, char):
        self.channel = channel
        self.char = char

    async def on_get(self, context):
        check(self.channel.available)
        return self.channel.values[self.char.display_name]

    async def on_set(self, value, context):
        import threading
        acc = self.channel
        local = acc.driver.accessory.local
        check(acc.available and acc.row.get("write") is True and not local.lock.locked())
        field = self.char.display_name
        cancelled = threading.Event()
        async with local.lock:
            try:
                await asyncio.to_thread(local.write, acc.row, field, value, cancelled)
            except BaseException:
                cancelled.set()
                acc.last = 0
                raise
            if acc.row["kind"] == "scene":
                self.char.set_value(False)
            else:
                acc.values[field] = value
            acc.driver.accessory.wake.set()


class Channel(Accessory):
    def __init__(self, driver, row):
        self.row, self.values, self.last = row, {}, 0
        super().__init__(driver, row["name"], aid=row["aid"])
        self.service = self.add_preload_service(PORTS[row["kind"]][0])
        for char in self.service.characteristics:
            field = char.display_name
            if field == "TargetTemperature":
                char.override_properties({"minValue": 16, "maxValue": 32, "minStep": 1})
            if field == "TargetHeatingCoolingState":
                char.override_properties(valid_values={"Off": 0, "Heat": 1, "Cool": 2})
            if field == "TemperatureDisplayUnits":
                self.values[field] = 0
            if not row.get("write") or field not in {"On", "TargetTemperature", "TargetHeatingCoolingState"}:
                char.override_properties({"Permissions": ["pr", "ev"]})
            char.delegate = Callback(self, char)

    @property
    def available(self):
        return self.last != 0 and time.monotonic() - self.last < 120

    def update(self, values):
        for name, value in values.items():
            self.service.get_characteristic(name).set_value(value)
        self.values.update(values)
        self.last = time.monotonic()


class Home(Bridge):
    def __init__(self, driver, local, folder, offline=False):
        super().__init__(driver, "Mijia Local")
        self.local, self.folder, self.offline = local, folder, offline
        self.wake = asyncio.Event()
        self.poller = None
        for key in sorted(local.rows):
            self.add_accessory(Channel(driver, local.rows[key]))

    def setup_message(self):
        # The upstream implementation prints a pairing code on stdout.
        if self.offline:
            return
        target = self.folder / "pairing.txt"
        if target.exists():
            check(target.read_bytes() == self.driver.state.pincode)
            return
        with target.open("xb") as f:
            f.write(self.driver.state.pincode)

    async def refresh(self):
        try:
            await asyncio.to_thread(self.local.identity)
        except Exception:
            for acc in self.accessories.values():
                acc.last = 0
            return
        for acc in self.accessories.values():
            try:
                async with self.local.lock:
                    acc.update(await asyncio.to_thread(self.local.read, acc.row))
            except Exception:
                acc.last = 0

    async def run(self):
        if not self.offline:
            self.poller = asyncio.create_task(self.poll())

    async def poll(self):
        while True:
            self.wake.clear()
            await self.refresh()
            try:
                await asyncio.wait_for(self.wake.wait(), timeout=30)
            except TimeoutError:
                pass

    async def stop(self):
        if self.poller is not None:
            self.poller.cancel()
            await asyncio.gather(self.poller, return_exceptions=True)


def make(local, folder, address="127.0.0.1", port=0, offline=True):
    cached = folder / "pairing.txt"
    state = folder / "apple.state"
    for p in (cached, state):
        if p.exists() or p.is_symlink():
            info = p.lstat()
            check(stat.S_ISREG(info.st_mode) and info.st_nlink == 1)
    if not offline:
        ip = ipaddress.IPv4Address(address)
        check(any(ip in ipaddress.ip_network(block) for block in
                  ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")) and 1024 <= port <= 65535)
    else:
        check(address == "127.0.0.1" and port == 0)
    driver = AccessoryDriver(address=address, port=port, listen_address=address,
                             interface_choice=[address], advertise=not offline,
                             pincode=cached.read_bytes() if cached.exists() else None,
                             persist_file=str(state), loop=asyncio.get_running_loop())
    driver.add_accessory(Home(driver, local, folder, offline))
    return driver


async def self_test(cfg):
    def unavailable(*args):
        raise AssertionError("offline rehearsal cannot use CLI")
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        local = Local(cfg, folder, unavailable)
        pin(folder, local.hub, local.rows)
        driver = make(local, folder)
        check(not driver.advertise)
        await driver.async_start()
        try:
            check(not driver.state.paired and not (folder / "pairing.txt").exists())
            check(len(driver.accessory.accessories) == len(local.rows))
            print(json.dumps({"paired": False, "broadcast": False, "calls": 0, "channels": len(local.rows)}))
        finally:
            await driver.async_stop()


async def serve(cfg, folder):
    private_dir(folder)
    cli_path = Path(cfg["cli"])
    check(cli_path.is_absolute() and cli_path.is_file())
    local = Local(cfg, folder, lambda tool, args: cli(str(cli_path), tool, args))
    pin(folder, local.hub, local.rows)
    await asyncio.to_thread(local.identity)
    driver = make(local, folder, cfg["address"], cfg.get("port", 51828), offline=False)
    await driver.accessory.refresh()
    await driver.async_start()
    try:
        await asyncio.Event().wait()
    finally:
        await driver.async_stop()


def main():
    logging.disable(logging.CRITICAL)
    os.umask(0o077)
    p = argparse.ArgumentParser()
    p.add_argument("config", type=Path)
    p.add_argument("--serve", action="store_true", help="Explicitly start HAP and advertise on the configured interface")
    a = p.parse_args()
    try:
        cfg = load_private(a.config)
        check(not cfg.keys() - {"hubKey", "bindings", "cli", "address", "port", "state"})
        if a.serve:
            asyncio.run(serve(cfg, Path(cfg["state"])))
        else:
            asyncio.run(self_test(cfg))
        return 0
    except KeyboardInterrupt:
        return 0
    except Exception:
        print("Local HomeKit bridge unavailable. Check private configuration and service.", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
