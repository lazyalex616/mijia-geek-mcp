"""Read through Xiaomi Home's already-connected local gateway.

The route checks follow Xiaomi Home v0.5.0. The integration's generic device
client may read cloud data first. Only the pinned MipsLocalClient is used here.
The reader does not own a connection, account, certificate or subscription.
"""

from __future__ import annotations

import asyncio
import math
import time
from collections.abc import Callable
from typing import Any
from weakref import WeakValueDictionary

Key = tuple[str, int, int]
Binding = tuple[Any, str, Any]


def _flag(value: Any) -> bool:
    return value is True or type(value) is int and value == 1


def _scalar(value: Any) -> bool:
    if type(value) is bool:
        return True
    if isinstance(value, str):
        return len(value.encode("utf-8")) <= 4096
    if isinstance(value, float):
        return math.isfinite(value)
    return type(value) is int and -(1 << 63) <= value < (1 << 64)


def _did(value: Any) -> bool:
    return (isinstance(value, str) and 0 < len(value) <= 256
            and value.strip() == value and value.isprintable())


def _key(item: Any) -> Key:
    if not isinstance(item, dict) or set(item) != {"did", "siid", "piid"}:
        raise ValueError("expected a property address")
    did, siid, piid = item.get("did"), item.get("siid"), item.get("piid")
    if (not _did(did)
            or not all(type(n) is int and 0 < n <= 0xFFFFFFFF for n in (siid, piid))):
        raise ValueError("invalid property address")
    return did, siid, piid


def _device(binding: Binding, did: str) -> dict | None:
    client, group, _ = binding
    registry = getattr(client, "_device_list_gateway", None)
    if not _did(did) or not isinstance(registry, dict):
        return None
    info = registry.get(did)
    if (isinstance(info, dict) and info.get("group_id") == group
            and info.get("did", did) == did):
        return info
    return None


class Source:
    """One instance per HA reader, shared across all incoming batches."""

    BUDGET = 12.0
    CALL_TIMEOUT = 2.5
    GRACE = 0.25

    def __init__(self, hass, hub_ip: str, hub_did: str,
                 entity_resolver: Callable[[str, int | None, int | None], Any]):
        self._hass = hass
        self._ip = str(hub_ip)
        self._hub = str(hub_did)
        self._entity = entity_resolver
        self._slots = asyncio.Semaphore(4)
        self._serial: WeakValueDictionary[str, asyncio.Lock] = WeakValueDictionary()
        self._batches: set[asyncio.Future] = set()
        self._allowed = frozenset()

    @staticmethod
    def _address(item):
        kind = "aiid" if "aiid" in item else "piid"
        if set(item) != {"did", "siid", kind}:
            raise ValueError("Ambiguous control address")
        did, siid, iid = _key({"did": item["did"], "siid": item["siid"], "piid": item[kind]})
        return did, siid, kind, iid

    def enable_controls(self, items):
        if not isinstance(items, list) or not 1 <= len(items) <= 1024:
            raise ValueError("Invalid control list")
        addresses = frozenset(self._address(i) for i in items)
        if len(items) != len(addresses):
            raise ValueError("Duplicate control address")
        self._allowed = addresses

    def permits(self, command):
        try:
            target = {k: v for k, v in command.items() if k not in ("op", "time", "value", "in")}
            return self._address(target) in self._allowed
        except (ValueError, KeyError, TypeError):
            return False

    async def control(self, command):
        """Only invoke the verified local MIPS instance. Never use generic routing."""
        denied, unknown = {"status": "rejected"}, {"status": "uncertain"}
        target = {k: v for k, v in command.items() if k not in ("op", "time", "value", "in")}
        try:
            address = self._address(target)
        except (ValueError, KeyError, TypeError):
            return denied
        if address not in self._allowed or command.get("op") != "control":
            return denied
        did, siid, kind, iid = address
        if kind == "piid":
            if "in" in command or not _scalar(command.get("value")):
                return denied
        else:
            params = command.get("in", [])
            if ("value" in command or type(params) is not list or len(params) > 8
                    or not all(_scalar(v) for v in params)):
                return denied
        sent = False
        guard = self._serial.setdefault(did, asyncio.Lock())
        try:
            async with asyncio.timeout(5), guard, self._slots:
                pinned = self.binding()
                info = _device(pinned, did) if pinned else None
                if (not info or not _flag(info.get("online"))
                        or not _flag(info.get("specv2_access"))):
                    return denied
                mips = pinned[2]
                sent = True
                if kind == "piid":
                    reply = await mips.set_prop_async(did=did, siid=siid, piid=iid,
                                                      value=command["value"], timeout_ms=4000)
                else:
                    reply = await mips.action_async(did=did, siid=siid, aiid=iid,
                                                    in_list=params, timeout_ms=4000)
                latest = self.binding()
                if (not latest or latest[0] is not pinned[0] or latest[1] != pinned[1]
                        or latest[2] is not mips or not _device(latest, did)
                        or not isinstance(reply, dict) or type(reply.get("code")) is not int
                        or any(reply.get(k, v) != v for k, v in target.items())):
                    return unknown
                code = reply["code"]
                if code in (0, 1):
                    return {"status": "accepted", "code": code}
                # A transport timeout can also arrive as a Xiaomi error dict.
                if reply.get("did") == did and reply.get("siid") == siid and reply.get(kind) == iid:
                    return {"status": "rejected", "code": code}
                return unknown
        except Exception:
            return unknown if sent else denied

    def _pinned(self) -> Binding | None:
        """Resolve from current HA state each time, including after reconnects."""
        if not self._ip or not self._hub.isascii() or not self._hub.isdecimal():
            return None
        try:
            clients = self._hass.data["xiaomi_home"]["miot_clients"]
            chosen = None
            for client in clients.values():
                for group, mips in getattr(client, "_mips_local", {}).items():
                    if getattr(mips, "_host", None) != self._ip:
                        continue
                    # _did is the virtual client ID. The physical DID belongs
                    # to the cached mDNS record for this exact gateway group.
                    record = client._mips_service.get_services(group_id=group).get(group)
                    if (chosen is not None or not isinstance(group, str) or not group
                            or not isinstance(record, dict)
                            or not isinstance(record.get("addresses"), (list, tuple))
                            or getattr(mips, "group_id", group) != group
                            or record.get("group_id", group) != group
                            or str(record.get("did")) != self._hub
                            or self._ip not in record.get("addresses", [])):
                        return None
                    chosen = client, group, mips
            return chosen
        except (AttributeError, KeyError, TypeError, RuntimeError, ValueError):
            return None

    def binding(self) -> Binding | None:
        """Return the unique, connected (client, group, mips) for event checks."""
        found = self._pinned()
        if found is not None and getattr(found[2], "mips_state", False) is True:
            return found
        return None

    def routes(self) -> dict:
        pinned = self._pinned()
        if pinned is None:
            return {"devices": [], "connected": False}
        client, _, mips = pinned
        connected = getattr(mips, "mips_state", False) is True
        devices = []
        registry = getattr(client, "_device_list_gateway", None)
        if not isinstance(registry, dict):
            return {"devices": [], "connected": False}
        for did in registry:
            info = _device(pinned, did)
            if info is None:
                continue
            online = connected and _flag(info.get("online"))
            try:
                count = self._entity(did, None, None)
            except Exception:
                count = 0
            devices.append({
                "did": did,
                "hubRead": online and _flag(info.get("specv2_access")),
                "hubPush": online and _flag(info.get("push_available")),
                "haProperties": count if type(count) is int and count > 0 else 0,
            })
        return {"devices": devices, "connected": connected}

    def _cache(self, key: Key, reason: str) -> dict:
        try:
            item = self._entity(*key)
            if isinstance(item, dict) and _scalar(item.get("value")):
                stamp = item.get("observedAt")
                if type(stamp) is int and 0 < stamp <= time.time_ns() // 1_000_000 + 5000:
                    return {"source": "ha_cache", "value": item["value"], "observedAt": stamp}
        except Exception:
            pass
        return {"error": "not_mapped" if reason == "no_local_route" else reason}

    async def _one(self, key: Key, allow_ha: bool, deadline: float,
                   abandoned: asyncio.Event) -> dict:
        did, siid, piid = key
        loop = asyncio.get_running_loop()
        guard = self._serial.setdefault(did, asyncio.Lock())
        try:
            # Acquire the device first so queued reads on one slow device do
            # not monopolise all slots. All sends share a batch deadline.
            async with asyncio.timeout_at(deadline), guard, self._slots:
                if abandoned.is_set():
                    return {"error": "budget_exhausted"}
                pinned = self._pinned()
                if pinned is None or (info := _device(pinned, did)) is None:
                    return {"error": "no_local_route"}
                mips = pinned[2]
                if getattr(mips, "mips_state", False) is not True:
                    reason = "no_local_route"
                elif not _flag(info.get("online")):
                    reason = "device_offline"
                elif not _flag(info.get("specv2_access")):
                    reason = "not_readable"
                else:
                    start = loop.time()
                    budget = min(self.CALL_TIMEOUT, deadline - start - self.GRACE)
                    if budget < 0.001:
                        return {"error": "budget_exhausted"}
                    timeout_ms = int(budget * 1000)
                    try:
                        # The official client returns None for a missing reply,
                        # including expiry of its own timer. Give that timer
                        # priority over the outer watchdog.
                        async with asyncio.timeout(budget + self.GRACE):
                            value = await mips.get_prop_async(
                                did=did, siid=siid, piid=piid, timeout_ms=timeout_ms)
                        expired = loop.time() - start >= timeout_ms / 1000
                        reason = "timeout" if expired else "no_value"
                        if expired:
                            value = None
                    except TimeoutError:
                        value, reason = None, "timeout"
                    except Exception:
                        value, reason = None, "no_value"
                    # A late answer cannot establish a route after HA has
                    # replaced or disconnected the original gateway.
                    if loop.time() >= deadline:
                        return {"error": "budget_exhausted"}
                    latest = self.binding()
                    if (latest is None or latest[0] is not pinned[0] or latest[2] is not mips
                            or latest[1] != pinned[1]):
                        return {"error": "no_local_route"}
                    current = _device(latest, did)
                    if current is None:
                        return {"error": "no_local_route"}
                    if not _flag(current.get("online")):
                        reason = "device_offline"
                    elif not _flag(current.get("specv2_access")):
                        reason = "not_readable"
                    elif _scalar(value):
                        return {"source": "hub", "value": value}
                return self._cache(key, reason) if allow_ha else {"error": reason}
        except TimeoutError:
            return {"error": "budget_exhausted"}
        except Exception:
            # Do not expose integration errors, request data or diagnostics.
            return {"error": "no_local_route"}

    async def read(self, items: list[dict], allow_ha: bool) -> dict:
        """Keep input order, including duplicates; dispatch each address once."""
        if not isinstance(items, list) or not 1 <= len(items) <= 32 or type(allow_ha) is not bool:
            raise ValueError("invalid property batch")
        keys = [_key(item) for item in items]
        distinct = dict.fromkeys(keys)
        if len(self._batches) >= 3:
            answers = dict.fromkeys(keys, {"error": "busy"})
        else:
            deadline = asyncio.get_running_loop().time() + self.BUDGET
            abandoned = asyncio.Event()
            tasks = {k: asyncio.create_task(self._one(k, allow_ha, deadline, abandoned))
                     for k in distinct}
            batch = asyncio.gather(*tasks.values(), return_exceptions=True)
            self._batches.add(batch)
            batch.add_done_callback(self._batches.discard)
            try:
                # A cancelled HTTP waiter must not cancel a pending future
                # inside the official client's shared MQTT reply handler.
                done, _ = await asyncio.wait(tasks.values(), timeout=self.BUDGET)
                answers = {}
                for k, task in tasks.items():
                    if task not in done:
                        answers[k] = {"error": "budget_exhausted"}
                    elif task.cancelled() or task.exception() is not None:
                        answers[k] = {"error": "no_value"}
                    else:
                        answers[k] = task.result()
            finally:
                abandoned.set()
        return {"items": [
            {"did": key[0], "siid": key[1], "piid": key[2], **answers[key]} for key in keys
        ]}
