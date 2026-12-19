"""Synthetic Linux ss and HTTP tests. No subprocess or network access."""
import hashlib
import hmac
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import unittest
from unittest.mock import MagicMock, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import relay

KEY = bytes(range(32))
CONFIG = {
    "key": KEY.hex(),
    "sink": "http://10.0.0.1:3790/internal/camera-relay",
    "cameras": [{"did": str(n + 100), "port": 17620 + n} for n in range(1, 4)],
}
PORTS = {17621: "101", 17622: "102", 17623: "103"}


def row(port, peer, count):
    return (f"ESTAB  0  0  127.0.0.1:{port}  127.0.0.1:{peer}\n"
            f"\t cubic wscale:7,7 rtt:0.123/0.1 bytes_acked:{count} bytes_received:824\n")


class RelayTests(unittest.TestCase):
    def test_two_streams_and_reconnects(self):
        counters = relay.Counters(PORTS)

        def check(a, b, c, d=0, e=0, f=0):
            points = counters.sample(a + b + c)
            self.assertEqual(points, {k: {"totalUp": v, "upload": 0}
                                      for k, v in zip(PORTS.values(), (d, e, f))})

        check(row(17621, 34001, 30), row(17621, 34002, 32), row(17622, 34001, 40))
        check(row(17621, 34002, 50), row(17621, 34001, 32), row(17622, 34001, 43), 20, 3)
        check(row(17621, 34001, 1), row(17622, 34001, 50), row(17623, 35111, 100000), 20, 10)
        check(row(17621, 34001, 4), row(17621, 34004, 80000), row(17623, 35111, 100007), 23, 10, 7)
        check("", "", "", 23, 10, 7)
        self.assertEqual(counters.previous, {})
        check(row(17621, 34001, 900000), "", "", 23, 10, 7)
        check(row(17621, 34001, 900111), "", "", 134, 10, 7)

    def test_filter_only_loopback_and_configured_ports(self):
        a = row(17621, 31001, 782)
        other = a.replace("127.0.0.1:31001", "10.0.0.2:31001")
        text = (a + other + row(17622, 31003, 5).replace("ESTAB", "CLOSE-WAIT")
                + row(17623, 31004, 728).replace("127.0.0.1:17623", "10.0.0.2:17623")
                + row(17777, 31005, 4))
        self.assertEqual(relay.sockets(text, PORTS), {(17621, "127.0.0.1:31001"): 782})
        self.assertEqual(relay.sockets(a.replace("\n\t", " "), PORTS),
                         {(17621, "127.0.0.1:31001"): 782})
        self.assertEqual(relay.sockets(a.replace("bytes_acked:782", ""), PORTS), {})

    def test_ambiguous_and_malformed_results(self):
        a = row(17621, 31001, 42)
        for text in (a + a, "not a snapshot", a.replace("acked:42", "acked:-1"),
                     row(17621, 31001, 2**64), a.replace("bytes_acked:42", "bytes_sent:1")):
            with self.assertRaises(ValueError):
                relay.sockets(text, PORTS)

    def test_reject_ambiguous_bindings_nonprivate_urls(self):
        self.assertEqual(relay.config(json.dumps(CONFIG)), ("10.0.0.1", KEY, PORTS))
        for bad in ({"sink": CONFIG["sink"].replace("10.0.0.1", "127.0.0.1")},
                    {"sink": CONFIG["sink"].replace("10.0.0.1", "203.0.113.1")},
                    {"sink": CONFIG["sink"] + "?debug"},
                    {"key": "a" * 63}, {"token": "forbidden"},
                    {"cameras": [{"did": "01", "port": 17621}]},
                    {"cameras": [{"did": "1", "port": 17624}]},
                    {"cameras": CONFIG["cameras"][:1] * 2},
                    {"cameras": [{"did": "1", "port": 17621}, {"did": "1", "port": 17622}]}):
            with self.assertRaises(ValueError):
                relay.config(json.dumps({**CONFIG, **bad}))

    def test_root_group_permissions_and_private_files(self):
        f = MagicMock()
        f.__enter__.return_value.read.return_value = json.dumps(CONFIG).encode()
        with patch.object(os, "open", return_value=123), patch.object(os, "fdopen", return_value=f), \
             patch.object(os, "O_CLOEXEC", 0, create=True), patch.object(os, "O_NOFOLLOW", 0, create=True), \
             patch.object(os, "O_NONBLOCK", 0, create=True), patch.object(os, "geteuid", return_value=2, create=True), \
             patch.object(os, "getegid", return_value=8, create=True), patch.object(os, "getgroups", return_value=[9], create=True), \
             patch.object(os, "fstat") as info:
            for uid, gid, mode, ok in [(0, 8, 0o640, True), (0, 9, 0o640, True),
                                       (2, 2, 0o600, True), (0, 11, 0o640, False),
                                       (2, 8, 0o640, False), (0, 8, 0o644, False)]:
                info.return_value = MagicMock(st_mode=stat.S_IFREG | mode, st_uid=uid, st_gid=gid, st_size=200)
                if ok:
                    self.assertEqual(relay.load(os.path.abspath("fixture"))[2], PORTS)
                else:
                    with self.assertRaises(ValueError):
                        relay.load(os.path.abspath("fixture"))

    @patch.object(relay.http.client, "HTTPConnection")
    def test_hmac_covers_body_and_refuses_redirect(self, connection):
        reply = connection.return_value.getresponse.return_value.__enter__.return_value
        reply.status = 204
        samples = relay.Counters(PORTS).sample("")
        self.assertTrue(relay.submit("10.0.0.1", KEY, 123, samples))
        method, path, raw, headers = connection.return_value.request.call_args.args
        self.assertEqual((method, path), ("POST", "/internal/camera-relay"))
        self.assertEqual(json.loads(raw), {"sampleMs": 123, "cameras": samples})
        self.assertEqual(headers["X-Camera-Signature"], hmac.new(KEY, raw, hashlib.sha256).hexdigest())
        reply.status = 302
        self.assertFalse(relay.submit("10.0.0.1", KEY, 123, samples))
        self.assertEqual(connection.return_value.request.call_count, 2)

    @patch.object(relay, "submit", return_value=True)
    @patch.object(subprocess, "run")
    def test_command_timeout_and_stale_sample(self, run, submit):
        counters = relay.Counters(PORTS)
        run.return_value.stdout = row(17622, 35000, 1)
        self.assertTrue(relay.cycle("10.0.0.1", KEY, counters)[0])
        self.assertEqual(run.call_args.args[0][0], "/usr/bin/ss")
        self.assertFalse(run.call_args.kwargs.get("shell", False))
        self.assertEqual(run.call_args.kwargs["timeout"], 1)
        with patch.object(relay.time, "monotonic", side_effect=[0, 1.8]):
            self.assertFalse(relay.cycle("10.0.0.1", KEY, counters)[0])
        run.side_effect = subprocess.TimeoutExpired("ss", 1)
        self.assertFalse(relay.cycle("10.0.0.1", KEY, counters)[0])
        self.assertEqual(counters.previous, {})
        self.assertEqual(submit.call_count, 1)


if __name__ == "__main__":
    unittest.main()
