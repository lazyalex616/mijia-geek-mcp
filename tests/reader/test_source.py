"""Offline HA boundary tests. No HA installation, network, or credentials."""
import asyncio
import importlib.util
import unittest
from collections import Counter
from pathlib import Path
from types import SimpleNamespace

FILE = (Path(__file__).resolve().parents[2] / "deploy/home_assistant/custom_components"
        / "mijia_geek_reader/source.py")
spec = importlib.util.spec_from_file_location("test_local_source", FILE)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
Source = module.Source

HOST = "192.0.2.7"
GROUP = "demo"
HUB = "42"


def key(did="lamp", piid=1):
    return {"did": did, "siid": 2, "piid": piid}


class Mdns:
    def __init__(self):
        self.entry = {"addresses": [HOST], "did": int(HUB), "group_id": GROUP}

    def get_services(self, group_id):
        return {group_id: self.entry}


class Local:
    _host = HOST
    _did = "NOT_THE_HUB"
    group_id = GROUP
    mips_state = True

    def __init__(self):
        self.calls = []
        self.running = Counter()
        self.peak = 0
        self.overlap = False
        self.cancelled = False
        self.started = asyncio.Event()
        self.pause = None
        self.slow = None
        self.values = {1: True, 2: False, 3: 0, 4: "", 5: None, 6: "value"}

    async def get_prop_async(self, *, did, siid, piid, timeout_ms):
        self.calls.append((did, siid, piid, timeout_ms))
        self.running[did] += 1
        self.overlap |= self.running[did] > 1
        self.peak = max(self.peak, sum(self.running.values()))
        self.started.set()
        try:
            if self.pause and (self.slow is None or did == self.slow):
                await self.pause.wait()
            await asyncio.sleep(0)
            value = self.values[piid]
            if isinstance(value, Exception):
                raise value
            return value
        except asyncio.CancelledError:
            self.cancelled = True
            raise
        finally:
            self.running[did] -= 1


def route(did):
    return {"did": did, "group_id": GROUP, "online": True,
            "specv2_access": True, "push_available": True}


class Client:
    def __init__(self):
        self.hub = Local()
        self._mips_local = {GROUP: self.hub}
        self._mips_service = Mdns()
        self._device_list_gateway = {k: route(k) for k in ("lamp", "sensor")}
        self._device_list_gateway.update({
            "events": {**route("events"), "specv2_access": False},
            "offline": {**route("offline"), "online": False},
            "foreign": {**route("foreign"), "group_id": "unrelated"},
        })
        self.forbidden = []

    def unsafe(self, *args, **kwargs):
        self.forbidden.append("forbidden")
        raise AssertionError("Do not use account routing, subscriptions or actions.")

    get_prop_async = set_prop_async = action_async = sub_prop = unsub_prop = unsafe


class ControlTest(unittest.IsolatedAsyncioTestCase):
    async def test_offline_allowlist_and_pinned_transport(self):
        from unittest.mock import AsyncMock
        client = Client()
        hass = SimpleNamespace(data={"xiaomi_home": {"miot_clients": {"one": client}}})
        source = Source(hass, HOST, HUB, lambda *_: None)
        send = client.hub.set_prop_async = AsyncMock(return_value={"code": 1, **key()})
        act = client.hub.action_async = AsyncMock(return_value={"code": 0})
        command = {"op": "control", **key(), "value": True}
        action = {"did": "lamp", "siid": 2, "aiid": 4}
        self.assertEqual(await source.control(command), {"status": "rejected"})
        source.enable_controls([key(), action, key("foreign"), key("offline")])
        for update in [{"did": "sensor"}, {"did": "offline"}, {"did": "foreign"},
                       {"piid": True}, {"value": None}, {"in": []}, {"value": {"bad": 1}}]:
            self.assertEqual((await source.control({**command, **update}))["status"], "rejected")
        send.assert_not_called()
        self.assertEqual((await source.control(command))["status"], "accepted")
        self.assertEqual((await source.control({"op": "control", **action, "in": []}))["status"],
                         "accepted")
        act.assert_awaited_once()
        send.return_value = {"code": 0, **key("different")}
        self.assertEqual((await source.control(command))["status"], "uncertain")
        send.side_effect = TimeoutError()
        self.assertEqual((await source.control(command))["status"], "uncertain")
        self.assertEqual(send.await_count, 3)
        self.assertEqual(client.forbidden, [])


class SourceTest(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.client = Client()
        self.clients = {"one": self.client}
        self.hass = SimpleNamespace(data={"xiaomi_home": {"miot_clients": self.clients}})
        self.hub = self.client.hub
        self.lookups = []
        self.stored = {"value": 37, "observedAt": 9000, "ignored": "do not return"}

        def entity(did, siid, piid):
            self.lookups.append((did, siid, piid))
            return 2 if siid is None else self.stored
        self.source = Source(self.hass, HOST, HUB, entity)

    def tearDown(self):
        self.assertFalse(self.client.forbidden)

    async def read(self, items, allow=False):
        return (await self.source.read(items, allow))["items"]

    async def test_routes_require_correct_pinned_gateway_and_group(self):
        self.assertEqual(self.source.binding(), (self.client, GROUP, self.hub))
        result = self.source.routes()
        self.assertTrue(result["connected"])
        rows = {row["did"]: row for row in result["devices"]}
        self.assertEqual(set(rows), {"lamp", "sensor", "events", "offline"})
        self.assertTrue(rows["lamp"]["hubRead"])
        self.assertFalse(rows["events"]["hubRead"])
        self.assertTrue(rows["events"]["hubPush"])
        self.assertFalse(rows["offline"]["hubPush"])
        self.assertEqual(rows["events"]["haProperties"], 2)
        self.assertFalse(self.hub.calls)
        self.hub.mips_state = False
        self.assertFalse(self.source.routes()["connected"])
        self.assertIsNone(self.source.binding())
        self.assertFalse(any(item["hubRead"] for item in self.source.routes()["devices"]))

    async def test_ambiguity_and_wrong_physical_identity_fail_closed(self):
        async def refused():
            self.assertIsNone(self.source.binding())
            self.assertFalse(self.source.routes()["connected"])
            response = await self.read([key()], True)
            self.assertEqual(response, [{**key(), "error": "no_local_route"}])
            self.assertFalse(self.lookups)
            self.assertFalse(self.hub.calls)

        self.clients["two"] = Client()
        await refused()
        self.assertFalse(self.clients.pop("two").hub.calls)
        self.hub._host = "192.0.2.8"
        await refused()
        self.hub._host = HOST
        self.client._mips_service.entry["did"] = "43"
        await refused()
        self.client._mips_service.entry["did"] = HUB
        self.client._mips_service.entry["addresses"] = ["192.0.2.9"]
        await refused()
        self.client._mips_service = None
        await refused()
        self.clients.clear()
        await refused()

    async def test_order_per_address_dedup_and_zero_values(self):
        requested = [key(piid=n) for n in (4, 3, 2, 1, 3)]
        rows = await self.read(requested, True)
        self.assertEqual(rows, [{**k, "source": "hub", "value": self.hub.values[k["piid"]]}
                                for k in requested])
        self.assertIs(rows[2]["value"], False)
        self.assertEqual(len(self.hub.calls), 4)
        self.assertTrue(all(0 < x[3] <= 2500 for x in self.hub.calls))
        self.assertFalse(self.lookups)
        self.assertFalse(self.hub.overlap)

    async def test_strict_local_partial_failures_and_no_error_data_leaks(self):
        self.hub.values.update({7: TimeoutError(), 8: ValueError("untrusted message"),
                                9: {}, 10: float("nan"), 11: "x" * 4097})
        items = [key("offline"), key("foreign"), key("events"), key("absent")]
        items.extend(key(piid=n) for n in (5, 7, 8, 9, 10, 11))
        rows = await self.read([*items, key()])
        self.assertEqual([r["error"] for r in rows[:-1]], [
            "device_offline", "no_local_route", "not_readable", "no_local_route",
            "no_value", "timeout", "no_value", "no_value", "no_value", "no_value",
        ])
        self.assertEqual(rows[-1]["source"], "hub")
        self.assertFalse(self.lookups)
        self.assertTrue(all(x[0] == "lamp" for x in self.hub.calls))
        self.assertNotIn("untrusted", str(rows))

    async def test_cache_is_opt_in_and_requires_real_timestamp_and_membership(self):
        items = [key("events"), key("offline"), key("foreign"), key("lamp", 5)]
        rows = await self.read(items, True)
        for i in (0, 1, 3):
            self.assertEqual(rows[i], {**items[i], "source": "ha_cache",
                                       "value": 37, "observedAt": 9000})
        self.assertEqual(rows[2]["error"], "no_local_route")
        self.assertEqual(len(self.lookups), 3)
        self.stored = {"observedAt": 0, "value": 42}
        self.assertIn("error", (await self.read([key("events")], True))[0])
        self.stored = {"value": 42}
        self.assertIn("error", (await self.read([key("events")], True))[0])

    async def test_malformed_request_is_rejected_before_any_call(self):
        for items, mode in [([], False), ([key()] * 33, False), ([key()], "false"),
                            ([key(" ")], False), ([key(), key(piid=False)], False),
                            ([key(), key(piid=-1)], False), ([None], False)]:
            with self.assertRaises(ValueError):
                await self.source.read(items, mode)
        self.assertFalse(self.hub.calls)
        self.assertFalse(self.lookups)

    async def test_route_replacement_drops_late_read(self):
        self.hub.pause = asyncio.Event()
        call = asyncio.create_task(self.read([key()], True))
        await self.hub.started.wait()
        self.client._mips_local[GROUP] = Local()
        self.hub.pause.set()
        self.assertEqual((await call)[0]["error"], "no_local_route")
        self.assertFalse(self.lookups)
        self.assertEqual((await self.read([key()]))[0]["source"], "hub")

    async def test_one_outstanding_per_device_and_bounded_global_fanout(self):
        names = [f"lamp-{i}" for i in range(12)]
        self.client._device_list_gateway.update({did: route(did) for did in names})
        calls = [self.read([key(did, n) for did in names]) for n in (1, 2, 3)]
        batches = await asyncio.gather(*calls)
        self.assertTrue(all(r.get("source") == "hub" for rows in batches for r in rows))
        self.assertFalse(self.hub.overlap)
        self.assertGreater(self.hub.peak, 1)
        self.assertLessEqual(self.hub.peak, 4)

    async def test_budget_keeps_finished_values_and_expires_waiters(self):
        self.source.BUDGET = 0.4
        self.source.GRACE = 0.08
        self.client._device_list_gateway["slow"] = route("slow")
        self.hub.pause = asyncio.Event()
        self.hub.slow = "slow"
        rows = await asyncio.wait_for(self.read([key("slow"), key("slow", 2), key()]), 3)
        self.assertIn(rows[0]["error"], ("timeout", "budget_exhausted"))
        self.assertEqual(rows[1]["error"], "budget_exhausted")
        self.assertIs(rows[2]["value"], True)

    async def test_registry_key_conflicts_and_invalid_identifiers_do_not_route(self):
        registry = self.client._device_list_gateway
        registry["lamp"]["did"] = "wrong"
        registry[12] = route(12)
        registry[""] = route("")
        registry["sensor"]["group_id"] = "other"
        registry["wrong_flag"] = {**route("wrong_flag"), "specv2_access": "false"}
        registry["invalid"] = None
        self.assertEqual({d["did"] for d in self.source.routes()["devices"]},
                         {"events", "offline", "wrong_flag"})
        rows = await self.read([key("lamp"), key("12"), key("sensor"), key("invalid")], True)
        self.assertTrue(all(r.get("error") == "no_local_route" for r in rows))
        self.assertEqual((await self.read([key("wrong_flag")]))[0]["error"], "not_readable")
        self.assertFalse(self.hub.calls)
        for item in [key(12), key(True), key(None), key("bad\n"), {**key(), "value": 1}]:
            with self.assertRaises(ValueError):
                await self.read([item])
        for field in ("siid", "piid"):
            for value in (1.0, "2", True, 0, -1, 2**32, None, [], {}):
                with self.assertRaises(ValueError):
                    await self.read([{**key(), field: value}])
        self.assertFalse(self.hub.calls)

    async def test_late_reply_is_not_a_fresh_sample(self):
        self.source.CALL_TIMEOUT = 0.01
        self.hub.pause = asyncio.Event()
        task = asyncio.create_task(self.read([key()]))
        await self.hub.started.wait()
        await asyncio.sleep(0.04)
        self.hub.pause.set()
        self.assertEqual(await task, [{**key(), "error": "timeout"}])
        self.assertFalse(self.hub.cancelled)

    async def test_revoked_route_drops_inflight_value(self):
        self.hub.pause = asyncio.Event()
        task = asyncio.create_task(self.read([key()]))
        await self.hub.started.wait()
        self.client._device_list_gateway["lamp"]["specv2_access"] = False
        self.hub.pause.set()
        self.assertEqual(await task, [{**key(), "error": "not_readable"}])
        self.assertFalse(self.lookups)

    async def test_busy_returns_errors_without_extra_dispatch(self):
        self.hub.pause = asyncio.Event()
        tasks = [asyncio.create_task(self.read([key()])) for _ in range(3)]
        await self.hub.started.wait()
        try:
            self.assertEqual(await self.read([key("sensor")], True),
                             [{**key("sensor"), "error": "busy"}])
            self.assertFalse(self.lookups)
            self.assertEqual(len(self.hub.calls), 1)
        finally:
            self.hub.pause.set()
            await asyncio.gather(*tasks)

    async def test_cancellation_keeps_only_inflight_reads_and_preserves_lock(self):
        self.hub.pause = asyncio.Event()
        batch = asyncio.create_task(self.read([key(), key(piid=2)]))
        await self.hub.started.wait()
        batch.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await batch
        another = asyncio.create_task(self.read([key()]))
        self.hub.pause.set()
        self.assertEqual((await another)[0]["value"], True)
        self.assertFalse(self.hub.cancelled)
        self.assertFalse(self.hub.overlap)
        self.assertTrue(all(x[2] == 1 for x in self.hub.calls))


if __name__ == "__main__":
    unittest.main()
