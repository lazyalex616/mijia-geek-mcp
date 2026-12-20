"""Offline Wi-Fi meter contracts; no router, processes or network IO."""

from contextlib import redirect_stderr
import hashlib
import hmac
import io
import json
import os
from pathlib import Path
import stat
import sys
import unittest
from unittest.mock import MagicMock, Mock, call, patch
from xml.etree import ElementTree as ET

sys.path.insert(0, str(Path(__file__).resolve().parent))
import wifi

KEY = bytes(range(32))
HOST = "10.0.0.1"
CONFIG = {
    "router": HOST,
    "key": KEY.hex(),
    "password": "test-only",
    "cameras": [{"did": str(100 + n), "ip": "10.0.0." + str(n),
                 "mac": f"02:03:04:05:06:{n:02d}"} for n in (2, 3, 4)],
}
BOUND = {d["did"]: (d["ip"], d["mac"].replace(":", "")) for d in CONFIG["cameras"]}


def row(n, **fields):
    data = {"Active": "1", "IPAddress": f"10.0.0.{n}", "MACAddress": f"02-03-04-05-06-{n:02d}",
            "BytesSend": str(n * 12), "BytesReceived": "1000", **fields}
    pairs = "".join(f"<ParaName>{k}</ParaName><ParaValue>{v}</ParaValue>"
                    for k, v in data.items())
    return "<Instance>" + pairs + "</Instance>"


def page(*rows):
    return "<data><OBJ_LAN_INFO_ID>" + "".join(rows) + "</OBJ_LAN_INFO_ID></data>"


def login_mock(result):
    router = wifi.Router(HOST)
    router.jar = [Mock(), Mock()]
    router.jar[0].name, router.jar[1].name = "SID", "_TESTCOOKIESUPPORT"
    router.request = Mock(side_effect=[
        "", '{"data":{"user":"owner"}}',
        '{"logintoken":"nonce","_sessionToken":"challenge"}',
        json.dumps(result), "", page(row(2)), '{"need_refresh":true}'])
    return router


class MeterTests(unittest.TestCase):
    def test_configuration_is_private_and_exact(self):
        expected = HOST, CONFIG["password"], KEY, BOUND
        for addr in (HOST, "http://" + HOST + "/"):
            self.assertEqual(wifi.config(json.dumps({**CONFIG, "router": addr})), expected)
        first = CONFIG["cameras"][0]
        for bad in ({"router": "127.0.0.1"}, {"router": "http://evil.invalid"},
                    {"router": "http://10.0.0.1/status"}, {"router": "10.1.2.3:80"},
                    {"router": "203.0.113.7"}, {"key": "a" * 63}, {"password": ""},
                    {"cameras": []}, {"cameras": [first, first]},
                    {"sink": "http://example.invalid/"}):
            with self.assertRaises(ValueError):
                wifi.config(json.dumps({**CONFIG, **bad}))
        for bad in ({"ip": HOST}, {"ip": "1.2.3.4"}, {"mac": "no"},
                    {"did": "01"}, {"did": str(2**64)}, {"did": 123}):
            with self.assertRaises(ValueError):
                wifi.config(json.dumps({**CONFIG, "cameras": [{**first, **bad}]}))
        with self.assertRaises(ValueError):
            wifi.config('{"key":"one", "key":"two"}')

    def test_load_rejects_an_exposed_file(self):
        with patch.object(os, "open", return_value=123), patch.object(os, "fdopen") as f, \
                patch.object(os, "O_CLOEXEC", 0, create=True), patch.object(os, "O_NOFOLLOW", 0, create=True), \
                patch.object(os, "O_NONBLOCK", 0, create=True), patch.object(os, "geteuid", return_value=10, create=True), \
                patch.object(os, "fstat") as meta:
            f.return_value.__enter__.return_value.read.return_value = json.dumps(CONFIG).encode()
            path = str(Path.cwd() / "test.json")
            for owner, mode, valid in ((0, 0o600, True), (10, 0o400, True), (7, 0o600, False),
                                       (0, 0o644, False), (0, 0o440, False)):
                meta.return_value = Mock(st_uid=owner, st_gid=0, st_mode=stat.S_IFREG | mode, st_size=1000)
                if valid:
                    self.assertEqual(wifi.load(path)[3], BOUND)
                else:
                    with self.assertRaises(ValueError):
                        wifi.load(path)

    def test_ap_direction_mismatch_and_duplicate_station(self):
        self.assertEqual(wifi.extract(page(row(4), row(3), row(2)), BOUND),
                         {"102": 24, "103": 36, "104": 48})
        for r in (row(2, Active=0), row(2, BytesSend=-1), row(2, BytesSend=2**64),
                  row(2, BytesSend=""), row(2, IPAddress="10.0.0.9"),
                  row(2, MACAddress="02:03:04:05:06:99"), row(2) + row(2)):
            self.assertEqual(wifi.extract(page(row(3), r), BOUND), {"103": 36})
        self.assertEqual(wifi.extract(page(row(2, BytesSend=0)), BOUND), {"102": 0})
        with self.assertRaises(PermissionError):
            wifi.extract("<data/>", BOUND)
        with self.assertRaises(ValueError):
            wifi.extract("<!DOCTYPE data><data/>", BOUND)

    def test_normal_login_read_and_logout_only(self):
        router = login_mock({"login_need_refresh": 1, "sess_token": "current"})
        router.login(CONFIG["password"])
        login = router.request.call_args_list[3].args
        self.assertEqual(login[:2], ("loginData", "login_entry"))
        self.assertEqual(login[2]["Password"], hashlib.sha256(b"test-onlynonce").hexdigest())
        self.assertEqual(login[2]["action"], "login")
        self.assertEqual(router.cameras(BOUND), {"102": 24})
        router.logout()
        self.assertIsNone(router.session)
        self.assertEqual([e.args[1] for e in router.request.call_args_list if e.args],
                         ["initial_info_json", "login_token_json", "login_entry",
                          "localnet_lan_info_lua", "logout_entry"])

    def test_existing_administrator_is_never_displaced(self):
        for response in ({"loginErrType":"e_exceed_max_user_preempt",
                          "login_need_refresh": True, "sess_token": "transient"},
                         {"preempt_sessid": "busy"}, {"login_need_refresh": 1},
                         {"preempt_sessid": "busy", "login_need_refresh": 1, "sess_token": "current"}):
            router = login_mock(response)
            with self.assertRaises(PermissionError):
                router.login("local")
            router.logout()
            self.assertEqual(len(router.request.call_args_list), 4)
        self.assertIsNone(wifi.LocalOnly().redirect_request(None))

    def test_logout_uses_changed_session_header_and_requires_confirmation(self):
        router = wifi.Router(HOST)
        router.session = "previous"
        router.http = MagicMock()
        response = router.http.open.return_value.__enter__.return_value
        response.status = 200
        response.headers = {"x_xsrf_token": "new"}
        response.read.return_value = b'{"need_refresh":false}'
        router.request()
        with self.assertRaises(ValueError):
            router.logout()
        self.assertIn(b"_sessionTOKEN=new", router.http.open.call_args.args[0].data)
        self.assertIsNone(router.session)

    def test_session_reuse_and_backoff(self):
        with patch.object(wifi, "Router") as rt, patch.object(wifi.time, "monotonic") as clock:
            clock.return_value = 1
            reader = wifi.Reader(HOST, "test")
            instance = rt.return_value
            instance.login.side_effect = [PermissionError, PermissionError, None, None]
            self.assertEqual(reader.read(BOUND), {})
            clock.return_value = 60
            self.assertEqual(reader.read(BOUND), {})
            self.assertEqual(instance.login.call_count, 1)
            clock.return_value = 61
            self.assertEqual(reader.read(BOUND), {})
            clock.return_value = 180
            self.assertEqual(reader.read(BOUND), {})
            self.assertEqual(instance.login.call_count, 2)
            clock.return_value = 181
            instance.cameras.side_effect = [{"102": 3}, TimeoutError, {"102": 4}, ET.ParseError()]
            self.assertEqual(reader.read(BOUND), {"102": 3})
            self.assertEqual(reader.read(BOUND), {})
            self.assertEqual(reader.read(BOUND), {"102": 4})
            self.assertEqual(reader.read(BOUND), {})
            self.assertEqual(reader.read(BOUND), {})
            self.assertEqual(instance.login.call_count, 3)

    def test_poll_period_and_stale_snapshot(self):
        stop = MagicMock()
        stop.is_set.side_effect = [False, False, True]
        with patch.object(wifi, "NasBytes") as meter, patch.object(wifi.time, "monotonic") as clock:
            clock.return_value = 5
            sampler = wifi.Sampler(BOUND)
            meter.return_value.snapshot.side_effect = [{}, {"10.0.0.2": 67}]
            sampler.run(stop)
            self.assertEqual(meter.return_value.poll.call_count, 2)
            self.assertEqual(stop.wait.call_args_list, [call(0.5), call(0.5)])
            self.assertEqual(sampler.snapshot(), {})
            sampler.samples.append((6.5, {"10.0.0.2": 120}))
            clock.return_value = 6.5
            self.assertEqual(sampler.snapshot(), {"10.0.0.2": 67})
            sampler.samples.append((6.6, {}))
            clock.return_value = 6.6
            self.assertEqual(sampler.snapshot(), {})
            clock.return_value = 8.0
            self.assertEqual(sampler.snapshot(), {})

    def test_only_fresh_pairs_sent_to_loopback(self):
        reader, sampler = Mock(), Mock()
        reader.read.return_value = {"102": 324, "104": 789}
        sampler.snapshot.return_value = {"10.0.0.2": 125, "10.0.0.3": 20}
        with patch.object(wifi.http.client, "HTTPConnection") as conn:
            connection = conn.return_value
            response = connection.getresponse.return_value.__enter__.return_value
            response.status = 204
            self.assertEqual(wifi.cycle(reader, BOUND, KEY, sampler), 1)
            conn.assert_called_once_with("127.0.0.1", 3790, timeout=1)
            method, path, raw, headers = connection.request.call_args.args
            self.assertEqual((method, path), ("POST", "/internal/camera-wifi"))
            self.assertEqual(headers["X-Camera-Signature"], hmac.digest(KEY, raw, "sha256").hex())
            self.assertEqual(json.loads(raw)["cameras"], {"102": {"totalUp": 324, "upload": 125}})
            response.status = 403
            self.assertEqual(wifi.cycle(reader, BOUND, KEY, sampler), 0)
            sampler.snapshot.return_value = {}
            self.assertEqual(wifi.cycle(reader, BOUND, KEY, sampler), 0)
            self.assertEqual(conn.call_count, 2)
            self.assertEqual(connection.close.call_count, 2)

    def test_no_raw_diagnostics(self):
        out = io.StringIO()
        with patch.object(wifi, "load", side_effect=ValueError("sensitive")), redirect_stderr(out):
            self.assertEqual(wifi.main(["--once", "invalid"]), 2)
        self.assertEqual(out.getvalue().strip(), "configuration unavailable")


if __name__ == "__main__":
    unittest.main()
