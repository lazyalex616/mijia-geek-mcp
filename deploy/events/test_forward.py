"""Synthetic SSE and HTTP exchanges. No sockets, devices or real tokens."""
import hashlib
import hmac
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import MagicMock, patch

spec = importlib.util.spec_from_file_location("relay", Path(__file__).with_name("forward.py"))
relay = importlib.util.module_from_spec(spec)
spec.loader.exec_module(relay)


class Tests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.root.chmod(0o700)
        self.token = "mg1.example." + "a" * 64
        self.key = "b" * 64
        self.cfg = {"sourcePort": 3790, "receiver": "127.0.0.1", "receiverPort": 8090,
                    "tokenFile": str(self.root / "client"), "signingKeyFile": str(self.root / "signer"),
                    "state": str(self.root), "filters": {"property": "2/1"}}
        for field, value in [("tokenFile", self.token), ("signingKeyFile", self.key)]:
            p = Path(self.cfg[field])
            p.write_text(value, encoding="ascii")
            p.chmod(0o600)
        self.cursor = "c" * 32
        self.row = {"device": "1" * 16, "at": 1760000000000, "siid": 2, "piid": 1}
        self.batch = {"items": [self.row], "gap": False}
        self.stream = ("id: " + self.cursor + "\nevent: changes\ndata: " +
                       json.dumps(self.batch) + "\n\n").encode()
        p = patch.object(relay.http.client, "HTTPConnection")
        self.http = p.start()
        self.addCleanup(p.stop)

    def test_no_arbitrary_destination(self):
        for receiver in ("example.net", "https://127.0.0.1/", "127.1", "127.0.0.1:8080", "8.8.8.8",
                         "169.254.169.254", "0.0.0.0", "100.64.0.1", "::1", "224.0.0.1"):
            with self.assertRaises((relay.Halt, ValueError)):
                relay.validate(dict(self.cfg, receiver=receiver))
        for extras in [{"url": "http://example.invalid"}, {"filters": {"device": "fixture"}},
                       {"receiverPort": False}, {"receiverPort": 25}, {"sourcePort": 8090}]:
            with self.assertRaises(relay.Halt):
                relay.validate(dict(self.cfg, **extras))
        self.http.assert_not_called()

    def test_signed_delivery_does_not_include_source_token_or_cursor(self):
        self.http.return_value.getresponse.return_value.status = 204
        link = relay.Relay(self.cfg)
        cursor, batch = next(relay.frames(io.BytesIO(self.stream)))
        link.deliver(cursor, batch)
        link.deliver(cursor, batch)
        self.http.assert_called_once_with("127.0.0.1", 8090, timeout=8)
        call = self.http.return_value.request.call_args
        self.assertEqual(call.args, ("POST", "/mijia/events"))
        body, headers = call.kwargs["body"], call.kwargs["headers"]
        self.assertNotIn(self.token, str(call))
        self.assertNotIn(self.key, str(call))
        self.assertNotIn(self.cursor, str(call))
        digest = hmac.new(bytes.fromhex(self.key), headers["X-Mijia-Time"].encode() + b"." + body,
                          hashlib.sha256).hexdigest()
        self.assertEqual(headers["X-Mijia-Signature"], digest)
        self.assertEqual(json.loads(body)["items"], [self.row])
        self.assertEqual(relay.Relay(self.cfg).cursor, self.cursor)

    def test_drop_arbitrary_payload(self):
        link = relay.Relay(self.cfg)
        for field in ("arguments", "did", "name", "url", "value", "eiid"):
            with self.assertRaises(relay.Halt):
                link.deliver(self.cursor, {"items": [dict(self.row, **{field: "PRIVATE"})], "gap": False})
        for malformed in (b"id: malformed\n\n", self.stream.replace(b"data:", b"data: {}\ndata:"),
                          self.stream.replace(b"changes", b"arbitrary"), b"a" * (relay.LIMIT+1)):
            with self.assertRaises(relay.Halt):
                list(relay.frames(io.BytesIO(malformed)))
        self.http.assert_not_called()

    def test_lost_post_reply_never_becomes_a_reconnect(self):
        event = MagicMock()
        event.status = 200
        event.getheader.return_value = "text/event-stream"
        event.readline.side_effect = iter(self.stream.splitlines(keepends=True))
        first, receiver = MagicMock(), MagicMock()
        first.getresponse.return_value = event
        receiver.getresponse.side_effect = TimeoutError()
        self.http.side_effect = [first, receiver]
        with patch.object(relay.time, "sleep") as sleep, self.assertRaises(relay.Halt):
            relay.Relay(self.cfg).serve()
        sleep.assert_not_called()
        receiver.request.assert_called_once()
        self.assertEqual(self.http.call_count, 2)
        with self.assertRaises(relay.Halt):
            relay.Relay(self.cfg)

    def test_redirect_blocks_further_delivery(self):
        self.http.return_value.getresponse.return_value.status = 302
        with self.assertRaises(relay.Halt):
            relay.Relay(self.cfg).deliver(self.cursor, self.batch)
        with self.assertRaises(relay.Halt):
            relay.Relay(self.cfg)
        self.http.assert_called_once()
        self.assertTrue(json.loads((self.root / "checkpoint.json").read_bytes())["pending"])

    def test_only_reads_resume_and_reread_tokens(self):
        source = MagicMock()
        source.status = 200
        source.getheader.return_value = "text/event-stream"
        source.readline.side_effect = iter(self.stream.splitlines(keepends=True) + [b""])
        first, receiver, retry = MagicMock(), MagicMock(), MagicMock()
        first.getresponse.return_value = source
        receiver.getresponse.return_value.status = 204
        retry.getresponse.return_value.status = 403
        self.http.side_effect = [first, receiver, retry]
        def rotate(_):
            Path(self.cfg["tokenFile"]).write_text("mg1.example." + "d" * 64, encoding="ascii")
        with patch.object(relay.time, "sleep", side_effect=rotate), self.assertRaises(relay.Halt):
            relay.Relay(self.cfg).serve()
        self.assertEqual(retry.request.call_args.args, ("GET", relay.ROUTE + "?property=2%2F1"))
        headers = retry.request.call_args.kwargs["headers"]
        self.assertEqual(headers["Last-Event-ID"], self.cursor)
        self.assertNotEqual(headers["Authorization"], "Bearer " + self.token)
        receiver.request.assert_called_once()


if __name__ == "__main__":
    unittest.main()
