"""Offline checks. No live network, credentials, or camera identities."""
import hashlib
import hmac
import json
import os
from pathlib import Path
import stat
import sys
import unittest
from unittest.mock import MagicMock, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import forward as app

# Synthetic fixtures only.
CERT = b"synthetic DER bytes"
KEY = bytes(range(32))
CONFIG = {
    "source": app.SOURCE,
    "sink": "http://10.0.0.1:3790/internal/camera-traffic",
    "fingerprint": hashlib.sha256(CERT).hexdigest(),
    "key": KEY.hex(),
    "cameras": [{"did": str(100 + n), "ip": f"10.0.0.{n+2}",
                 "mac": f"02:00:00:00:00:0{n}"} for n in range(1, 4)],
}
ENV = "export IKUAI_URL='https://10.0.0.2/'\nIKUAI_TOKEN=fixture-only\n"
ROW = dict(ip_addr="10.0.0.3", mac="02-00-00-00-00-01", total_up=123, upload=0,
           hostname="must-not-leave")
EXPECTED = {"101": {"totalUp": 123, "upload": 0}}


class ForwardTests(unittest.TestCase):
    def setUp(self):
        self.bound, self.pin, self.sink, self.key = app.config(json.dumps(CONFIG))

    def test_formats_and_errors(self):
        for reply in ({"data": [ROW]}, {"data": {"data": [ROW]}},
                      {"code": 0, "results": {"data": [ROW]}}):
            self.assertEqual(app.extract(reply, self.bound), EXPECTED)
        for bad in ({"code": 1, "results": {"data": [ROW]}},
                    {"code": False, "data": [ROW]}, {"data": [ROW] * 201}):
            with self.assertRaises(ValueError):
                app.extract(bad, self.bound)

    def test_missing_or_conflicting_devices_are_not_reported_as_zero(self):
        for adj in (dict(ip_addr="10.0.0.7"), dict(mac="02:00:00:00:00:02"), dict(mac=None)):
            other = dict(ROW, **adj)
            self.assertEqual(app.extract({"data": [other]}, self.bound), {})
            self.assertEqual(app.extract({"data": [ROW, other]}, self.bound), {})
        self.assertEqual(app.extract({"data": [ROW, ROW]}, self.bound), {})
        self.assertEqual(app.extract({"data": [dict(ROW, ip_addr="10.0.0.5",
                                                  mac="020000000003"), ROW]}, self.bound),
                         dict(EXPECTED, **{"103": EXPECTED["101"]}))

    def test_counter_bounds(self):
        for v in (None, True, False, -1, 0.0, "1.0", "+4", 2**64, "1" * 40):
            self.assertEqual(app.extract({"data": [dict(ROW, upload=v)]}, self.bound), {})
        self.assertEqual(app.counter(str(2**64 - 1)), 2**64 - 1)

    def test_fixed_endpoints_and_literal_input(self):
        self.assertEqual(app.env(ENV), ("10.0.0.2", 443, "fixture-only"))
        for url in ("https://example.com", "http://10.0.0.2", "https://10.0.0.2/ex",
                    "https://127.0.0.1", "https://10.0.0.2:0", "https://0.0.0.0"):
            with self.assertRaises(ValueError):
                app.env(ENV.replace("https://10.0.0.2/", url))
        for bad in ({"source": "/etc/other"}, {"key": "a" * 65}, {"fingerprint": "?"},
                    {"sink": CONFIG["sink"] + "?x=1"}, {"sink": CONFIG["sink"].replace("3790", "80")},
                    {"cameras": CONFIG["cameras"][:1] * 2}):
            with self.assertRaises(ValueError):
                app.config(json.dumps({**CONFIG, **bad}))
        with self.assertRaises(ValueError):
            app.env(ENV + "IKUAI_TOKEN=duplicate")

    def test_private_input_guard(self):
        # Fake POSIX metadata on all hosts. No actual file is opened.
        with patch.object(os, "open", return_value=2), \
             patch.object(os, "O_CLOEXEC", 0, create=True), \
             patch.object(os, "O_NOFOLLOW", 0, create=True), \
             patch.object(os, "O_NONBLOCK", 0, create=True), \
             patch.object(os, "geteuid", return_value=7, create=True), \
             patch.object(os, "fdopen", return_value=MagicMock()), \
             patch.object(os, "fstat") as info:
            for owner, mode in ((8, stat.S_IFREG | 0o600), (7, stat.S_IFREG | 0o640),
                                (0, stat.S_IFREG | 0o604), (7, stat.S_IFIFO | 0o600)):
                info.return_value = MagicMock(st_uid=owner, st_mode=mode, st_size=20)
                with self.assertRaises(ValueError):
                    app.private_text(os.path.abspath("sample"))

    @patch.object(app.http.client, "HTTPSConnection")
    def test_pin_precedes_authorization(self, connect):
        conn = connect.return_value
        conn.sock.getpeercert.return_value = b"wrong"
        with self.assertRaises(ValueError):
            app.fetch(app.env(ENV), self.pin, object())
        conn.request.assert_not_called()
        conn.close.assert_called_once()
        conn.sock.getpeercert.return_value = CERT
        response = conn.getresponse.return_value.__enter__.return_value
        response.status = 307
        with self.assertRaises(ValueError):
            app.fetch(app.env(ENV), self.pin, object())
        conn.request.assert_called_once()
        self.assertEqual(conn.request.call_args.args[:2], ("GET", app.CLIENTS))
        self.assertEqual(conn.auto_open, 0)

    @patch.object(app.http.client, "HTTPConnection")
    def test_exact_wire_hmac_no_raw_data_or_redirect(self, connect):
        conn = connect.return_value
        response = conn.getresponse.return_value.__enter__.return_value
        response.status = 204
        self.assertTrue(app.submit(self.sink, self.key, 345, EXPECTED))
        op, url, data, headers = conn.request.call_args.args
        self.assertEqual((op, url), ("POST", app.SINK))
        self.assertEqual(json.loads(data), {"sampleMs": 345, "cameras": EXPECTED})
        self.assertNotIn(b"must-not-leave", data)
        self.assertEqual(headers["X-Camera-Signature"],
                         hmac.new(KEY, data, hashlib.sha256).hexdigest())
        self.assertNotIn("Authorization", headers)
        response.status = 302
        self.assertFalse(app.submit(self.sink, self.key, 345, EXPECTED))
        self.assertEqual(conn.request.call_count, 2)

    @patch.object(app, "private_text", side_effect=lambda p: ENV if p == app.SOURCE else json.dumps(CONFIG))
    @patch.object(app, "fetch")
    @patch.object(app, "submit")
    def test_unavailable_partial_and_stale_reads(self, submit, fetch, _):
        fetch.return_value = {"code": 0, "results": {"data": [ROW]}}
        with patch.object(app.time, "monotonic", side_effect=[1.0, 2.9]):
            self.assertEqual(app.cycle("test", object())[0], 1)
        submit.assert_not_called()
        fetch.return_value = {"data": []}
        self.assertEqual(app.cycle("test", object())[0], 1)
        submit.assert_not_called()
        fetch.return_value = {"code": 0, "results": {"data": [ROW]}}
        submit.return_value = True
        self.assertEqual(app.cycle("test", object()), (0, "accepted 1/3"))
        self.assertEqual(submit.call_args.args[-1], EXPECTED)
        fetch.side_effect = RuntimeError("fixture-only")
        self.assertEqual(app.cycle("test", object()), (1, "source unavailable"))


if __name__ == "__main__":
    unittest.main()
