"""Exercise the paired VRF path with a synthetic parent and no HA or network."""
import asyncio
import importlib.util
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import patch


FILE = (Path(__file__).resolve().parents[2] / "deploy/home_assistant/custom_components"
        / "mijia_geek_reader/vrf.py")
spec = importlib.util.spec_from_file_location("test_vrf_adapter", FILE)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

HOST = "10.0.0.42"
PARENT = "123"
STUDY, DEN = "proxy.123.1", "proxy.123.2"
STATE = {"2/1": False, "2/2": 0, "2/3": 0, "2/4": 26, "3/2": 2, "4/2": 23}
COMMAND = {"op": "control", "did": STUDY, "siid": 2, "piid": 4, "value": 26}


def config():
    return {"parent": PARENT, "host": HOST, "units": [
        {"did": STUDY, "name": "Study AC", "roomName": "Study"},
        {"did": DEN, "name": "Den AC", "roomName": "Den"},
    ]}


class Local:
    def __init__(self):
        self.host = HOST
        self.miio = SimpleNamespace(device_id=int(PARENT))
        self.calls = []
        self.respond = lambda rows: rows

    async def async_send(self, method, params, tries=None):
        self.calls.append((method, [dict(p) for p in params], tries))
        reply = []
        for p in params:
            address = {k: p[k] for k in ("did", "siid", "piid")}
            row = {**address, "code": 0}
            if method == "get_properties":
                row["value"] = STATE[f'{p["siid"]}/{p["piid"]}']
            reply.append(row)
        return self.respond(reply)


class VrfTest(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.hass = object()
        self.local = Local()
        self.forbidden = []

        async def unsafe(*args, **kwargs):
            self.forbidden.append("unverified route")
            raise AssertionError("Do not invoke the generic or cloud device client")

        self.parent = SimpleNamespace(did=PARENT, model="090615.gateway.ktvrf",
                                      local=self.local, async_set_properties=unsafe)
        self.child = SimpleNamespace(did=STUDY, model="090615.aircondition.ktf",
                                     local=self.local, async_set_properties=unsafe,
                                     info=SimpleNamespace(parent_id=PARENT, pid=18))
        # Deliberately use registry keys other than DIDs. Only the study has a
        # child object loaded. The den is independently pinned in the roster.
        self.entry = SimpleNamespace(hass=self.hass, devices={
            "parent-key": self.parent, "child-key": self.child
        }, get_cloud_device=unsafe, cloud=SimpleNamespace(async_set_props=unsafe))
        self.entries = [self.entry]
        self.vrf = module.Vrf(self.hass, config(), lambda: self.entries)

    def tearDown(self):
        self.assertFalse(self.forbidden)
        for method, params, tries in self.local.calls:
            self.assertIn(method, ("get_properties", "set_properties"))
            self.assertEqual(tries, 1)
            self.assertTrue(params)
            for item in params:
                self.assertIn(item["did"], (STUDY, DEN))

    async def test_roster_child_addresses_and_partial_registration(self):
        data = await self.vrf.read()
        self.assertEqual(data["route"], "vrf_lan")
        self.assertEqual(data["parent"], PARENT)
        self.assertEqual(len(data["devices"]), 2)
        by_id = {row["did"]: row for row in data["devices"]}
        for unit in config()["units"]:
            row = by_id[unit["did"]]
            self.assertEqual(row["name"], unit["name"])
            self.assertEqual(row["roomName"], unit["roomName"])
            self.assertEqual(row["model"], "090615.aircondition.ktf")
            self.assertEqual(row["values"], STATE)
            self.assertIs(row["values"]["2/1"], False)
        self.assertEqual([r["did"] for r in (await self.vrf.read(DEN))["devices"]], [DEN])
        self.assertTrue(all(method == "get_properties" for method, _, _ in self.local.calls))

    async def test_missing_or_conflicting_parent_fails_before_send(self):
        duplicate = SimpleNamespace(hass=self.hass, devices={
            "another": SimpleNamespace(did=PARENT, model=self.parent.model, local=Local())})
        for entries in ([], [self.entry, duplicate]):
            with self.subTest(count=len(entries)):
                self.entries = entries
                row, = (await self.vrf.read(STUDY))["devices"]
                self.assertEqual(row["error"], "no_local_route")
                self.assertEqual(row["values"], {})
                self.assertEqual((await self.vrf.control(COMMAND))["status"], "rejected")
        self.assertFalse(self.local.calls)
        self.assertFalse(duplicate.devices["another"].local.calls)

    async def test_wrong_host_identity_or_child_binding_fails_before_send(self):
        for obj, field, wrong in (
            (self.entry, "hass", object()), (self.local, "host", "10.0.0.99"),
            (self.local.miio, "device_id", 456), (self.parent, "model", "test.gateway.other"),
            (self.child, "model", "test.light.other"), (self.child, "local", Local()),
            (self.child.info, "parent_id", "456"), (self.child.info, "pid", 1),
        ):
            with self.subTest(field=field):
                original = getattr(obj, field)
                setattr(obj, field, wrong)
                try:
                    self.assertEqual((await self.vrf.control(COMMAND))["status"], "rejected")
                finally:
                    setattr(obj, field, original)
        self.assertFalse(self.local.calls)

    async def test_foreign_or_duplicate_config_is_invalid(self):
        for did in ("proxy.456.2", "proxy.1234.2", PARENT, STUDY):
            cfg = config()
            cfg["units"][1]["did"] = did
            with self.subTest(did=did), self.assertRaises(ValueError):
                module.Vrf(self.hass, cfg, lambda: self.entries)
        self.assertFalse(self.local.calls)

    async def test_partial_read_does_not_leak_failed_points_between_siblings(self):
        def incomplete(rows):
            for row in rows:
                if row["did"] == STUDY and row["siid"] == 2 and row["piid"] == 4:
                    row["code"] = -1
                    row["value"] = 99
            return rows

        self.local.respond = incomplete
        report = await self.vrf.read()
        values = {d["did"]: d["values"] for d in report["devices"]}
        self.assertEqual(values[DEN], STATE)
        self.assertNotIn("2/4", values[STUDY])
        self.assertEqual(values[STUDY]["4/2"], STATE["4/2"])

    async def test_cross_unit_reply_cannot_satisfy_a_read(self):
        self.local.respond = lambda rows: [{**r, "did": DEN} for r in rows]
        row, = (await self.vrf.read(STUDY))["devices"]
        self.assertFalse(row["values"])

    async def test_exact_property_writes_are_local_and_single_attempt(self):
        for siid, piid, value in [(2, 1, False), (2, 2, 0), (2, 4, 26), (3, 2, 3)]:
            with self.subTest(port=(siid, piid)):
                payload = {"did": STUDY, "siid": siid, "piid": piid, "value": value}
                self.local.calls.clear()
                receipt = await self.vrf.control({"op": "control", **payload})
                self.assertEqual(receipt["status"], "accepted")
                self.assertEqual(self.local.calls, [("set_properties", [payload], 1)])
        self.local.respond = lambda rows: [{**rows[0], "code": -1}]
        self.assertEqual((await self.vrf.control(COMMAND))["status"], "rejected")

    async def test_unknown_units_invalid_fields_and_ranges_never_dispatch(self):
        for change in (
            {"did": "proxy.123.99"}, {"did": "proxy.456.1"}, {"did": PARENT},
            {"op": "action"}, {"host": HOST}, {"aiid": 1}, {"value": float("nan")},
            {"piid": True, "value": True}, {"piid": 1, "value": 1},
            {"piid": 2, "value": True}, {"piid": 2, "value": 4},
            {"piid": 3, "value": 0}, {"value": 15}, {"value": 33},
            {"value": "26"}, {"value": 25.5}, {"value": None},
            {"siid": 4, "piid": 2}, {"siid": 3, "piid": 2, "value": 4},
            {"siid": 3, "piid": 2, "value": -1},
        ):
            with self.subTest(change=change):
                self.assertEqual((await self.vrf.control({**COMMAND, **change}))["status"],
                                 "rejected")
        self.assertFalse(self.local.calls)

    async def test_timeout_and_malformed_acknowledgments_do_not_replay(self):
        def timeout(_):
            raise TimeoutError()

        for respond in (
            timeout, lambda _: [], lambda _: None,
            lambda rows: [{**rows[0], "did": DEN}],
            lambda rows: [{**rows[0], "siid": 4}],
            lambda rows: [{**rows[0], "piid": 1}],
            lambda rows: [{**rows[0], "code": False}],
            lambda rows: rows + rows,
        ):
            with self.subTest(respond=respond):
                self.local.respond = respond
                self.local.calls.clear()
                receipt = await self.vrf.control(COMMAND)
                self.assertEqual(receipt["status"], "uncertain")
                self.assertEqual(len(self.local.calls), 1)

    async def test_untrusted_binding_config_and_unknown_lookup_never_dispatch(self):
        for host in ("127.0.0.1", "0.0.0.0", "169.254.1.1", "8.8.8.8", "example.invalid"):
            with self.subTest(host=host), self.assertRaises(ValueError):
                module.Vrf(self.hass, {**config(), "host": host}, lambda: self.entries)
        cfg = config()
        cfg["units"][1]["name"] = cfg["units"][0]["name"]
        with self.assertRaises(ValueError):
            module.Vrf(self.hass, cfg, lambda: self.entries)
        with self.assertRaises(ValueError):
            await self.vrf.read("proxy.123.99")
        self.assertFalse(self.local.calls)

    async def test_stale_transport_is_discarded_even_when_payload_matches(self):
        replacement = Local()

        def rebind(rows):
            self.parent.local = self.child.local = replacement
            return rows

        self.local.respond = rebind
        row, = (await self.vrf.read(STUDY))["devices"]
        self.assertFalse(row["values"])
        self.assertFalse(row["online"])
        self.parent.local = self.child.local = self.local
        self.assertEqual((await self.vrf.control(COMMAND))["status"], "uncertain")
        self.assertEqual([name for name, _, _ in self.local.calls],
                         ["get_properties", "set_properties"])
        self.assertFalse(replacement.calls)

    async def test_timed_out_child_does_not_hide_another_child(self):
        def timeout_one(rows):
            if rows[0]["did"] == STUDY:
                raise TimeoutError()
            return rows

        self.local.respond = timeout_one
        report = await self.vrf.read()
        rows = {r["did"]: r for r in report["devices"]}
        self.assertEqual(rows[STUDY]["values"], {})
        self.assertFalse(rows[STUDY]["online"])
        self.assertEqual(rows[DEN]["values"], STATE)
        self.assertEqual(len(self.local.calls), 2)

    async def test_duplicate_nonfinite_and_bad_reply_fields_are_not_measurements(self):
        def corrupt(rows):
            by_key = {(r["siid"], r["piid"]): r for r in rows}
            by_key[2, 2]["code"] = False
            by_key[2, 3].pop("value")
            by_key[4, 2]["value"] = float("nan")
            return list(reversed(rows)) + [{**by_key[2, 4], "value": 17}]

        self.local.respond = corrupt
        row, = (await self.vrf.read(STUDY))["devices"]
        self.assertEqual(row["values"], {"2/1": False, "3/2": 2})
        self.assertEqual(row["error"], "incomplete_properties")

    async def test_total_budget_preserves_completed_units_and_skips_pending_ones(self):
        cfg = config()
        third = "proxy.123.3"
        cfg["units"].append({"did": third, "name": "Loft AC", "roomName": "Loft"})
        vrf = module.Vrf(self.hass, cfg, lambda: self.entries)
        original = self.local.async_send
        attempted = []

        async def stalled(method, params, tries=None):
            did = params[0]["did"]
            attempted.append(did)
            if did == DEN:
                await asyncio.Event().wait()
            return await original(method, params, tries=tries)

        self.local.async_send = stalled
        # A zero-second asyncio timeout fires at the first suspension. The
        # synthetic study response is synchronous and the den suspends.
        with patch.object(module, "BUDGET", 0):
            report = await vrf.read()
        rows = {r["did"]: r for r in report["devices"]}
        self.assertEqual(attempted, [STUDY, DEN])
        self.assertEqual(rows[STUDY]["values"], STATE)
        for did in DEN, third:
            self.assertEqual(rows[did]["values"], {})
            self.assertEqual(rows[did]["error"], "budget_exhausted")
            self.assertFalse(rows[did]["online"])
