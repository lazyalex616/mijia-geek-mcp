"""Local-only climate bridge. Reuse the community integration's parent LAN client.

Never invoke an entity service or an account-level read/write method. Discovery
is a private, provisioned roster, not an API accepting hostnames or arbitrary RPC.
"""
import asyncio
from ipaddress import IPv4Address
import math
import re

BUDGET = 11.0
PARENT = "090615.gateway.ktvrf"
MODEL = "090615.aircondition.ktf"
PORTS = ((2, 1), (2, 2), (2, 3), (2, 4), (3, 2), (4, 2))


def _allowed(port, value):
    if port == (2, 1):
        return type(value) is bool
    if port in ((2, 2), (3, 2)):
        return type(value) is int and 0 <= value <= 3
    return (port == (2, 4) and type(value) in (int, float)
            and 16 <= value <= 32 and int(value) == value)


def _label(name):
    return (isinstance(name, str) and 1 <= len(name) <= 128
            and name.isprintable() and name.strip() == name)


class Vrf:
    def __init__(self, hass, cfg, entries):
        self._hass = hass
        self._entries = entries
        self._lock = asyncio.Lock()
        self.parent = cfg["parent"]
        self.host = cfg["host"]
        addr = IPv4Address(self.host)
        if (not re.fullmatch(r"[0-9]{1,20}", self.parent)
                or not addr.is_private or addr.is_loopback or addr.is_link_local
                or addr.is_unspecified or addr.is_multicast or addr.is_reserved
                or not isinstance(cfg["units"], list) or not 1 <= len(cfg["units"]) <= 16):
            raise ValueError("Invalid local VRF binding")
        self.units = {}
        names = set()
        for u in cfg["units"]:
            did, name, room = u["did"], u["name"], u["roomName"]
            if (not re.fullmatch(r"proxy\." + re.escape(self.parent) + r"\.[0-9]{1,20}", did)
                    or did in self.units or not _label(name) or not _label(room) or name in names):
                raise ValueError("Invalid or duplicate VRF unit")
            names.add(name)
            self.units[did] = {"did": did, "name": name, "roomName": room, "model": MODEL}

    def _local(self, did):
        if did not in self.units:
            return None
        chosen = None
        for entry in self._entries():
            if entry.hass is not self._hass:
                continue
            devices = list(entry.devices.values())
            parents = [d for d in devices if d.did == self.parent]
            if not parents:
                continue
            if chosen is not None or len(parents) != 1:
                return None
            parent = parents[0]
            local = getattr(parent, "local", None)
            if (parent.model != PARENT or not local or local.host != self.host):
                return None
            observed = getattr(getattr(local, "miio", None), "device_id", None)
            if observed is not None and str(observed) != self.parent:
                return None
            children = [d for d in devices if d.did == did]
            if len(children) > 1:
                return None
            if children:
                child = children[0]
                info = getattr(child, "info", None)
                child_local = getattr(child, "local", None)
                if (child.model != MODEL or (child_local is not None and child_local is not local)
                        or (info and (str(info.parent_id) != self.parent or info.pid != 18))):
                    return None
            chosen = local
        return chosen

    @staticmethod
    def _match(row, did, port):
        return (isinstance(row, dict) and row.get("did") == did
                and type(row.get("siid")) is int and type(row.get("piid")) is int
                and (row["siid"], row["piid"]) == port and type(row.get("code")) is int)

    async def _read(self, did):
        row = {**self.units[did], "values": {}, "online": False}
        try:
            async with asyncio.timeout(5), self._lock:
                local = self._local(did)
                if not local:
                    return {**row, "error": "no_local_route"}
                params = [{"did": did, "siid": s, "piid": p} for s, p in PORTS]
                reply = await local.async_send("get_properties", params, tries=1)
                if not isinstance(reply, list) or self._local(did) is not local:
                    return {**row, "error": "invalid_reply"}
                for s, p in PORTS:
                    matches = [x for x in reply if self._match(x, did, (s, p))]
                    if len(matches) != 1 or matches[0]["code"] != 0:
                        continue
                    value = matches[0].get("value")
                    if type(value) in (bool, int, float) and math.isfinite(value):
                        row["values"][f"{s}/{p}"] = value
                row["online"] = bool(row["values"])
                if len(row["values"]) != len(PORTS):
                    row["error"] = "incomplete_properties"
                return row
        except Exception:
            return {**row, "error": "local_read_failed"}

    async def read(self, did=None):
        if did is not None and did not in self.units:
            raise ValueError("Unbound VRF device")
        keys = [did] if did else list(self.units)
        rows = []
        try:
            async with asyncio.timeout(BUDGET):
                for key in keys:
                    rows.append(await self._read(key))
        except TimeoutError:
            rows.extend({**self.units[key], "online": False, "values": {},
                         "error": "budget_exhausted"} for key in keys[len(rows):])
        return {"route": "vrf_lan", "parent": self.parent, "devices": rows}

    async def control(self, command):
        denied, unknown = {"status": "rejected"}, {"status": "uncertain"}
        if (not isinstance(command, dict) or command.get("op") != "control"
                or set(command) - {"op", "time", "did", "siid", "piid", "value"}
                or not isinstance(command.get("did"), str) or command["did"] not in self.units):
            return denied
        did = command["did"]
        port = (command.get("siid"), command.get("piid"))
        value = command.get("value")
        if not all(type(i) is int for i in port) or not _allowed(port, value):
            return denied
        sent = False
        try:
            async with asyncio.timeout(5), self._lock:
                local = self._local(did)
                if not local:
                    return denied
                params = [{"did": did, "siid": port[0], "piid": port[1], "value": value}]
                sent = True
                reply = await local.async_send("set_properties", params, tries=1)
                if (not isinstance(reply, list) or len(reply) != 1
                        or self._local(did) is not local or not self._match(reply[0], did, port)):
                    return unknown
                code = reply[0]["code"]
                return {"status": "accepted" if code in (0, 1) else "rejected", "code": code}
        except Exception:
            return unknown if sent else denied
