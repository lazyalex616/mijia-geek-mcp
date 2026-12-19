"""Exercise the HA-independent queue and paired messages without real devices."""
from pathlib import Path
from types import SimpleNamespace as Object
import importlib.util
import json
import os
import unittest
import time
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.exceptions import InvalidTag

file = Path(__file__).resolve().parents[2] / "deploy/home_assistant/custom_components/mijia_geek_reader/channel.py"
spec = importlib.util.spec_from_file_location("reader_channel", file)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class ChannelTest(unittest.TestCase):
    def test_control_channel_is_distinct_and_replay_protected(self):
        a, b, c = (os.urandom(32) for _ in range(3))
        channel = module.Pairing(a.hex(), b.hex(), c.hex())
        with self.assertRaises(ValueError):
            module.Pairing(a.hex(), b.hex(), a.hex())

        def packet(key, op, aad):
            nonce = os.urandom(12)
            body = json.dumps({"op": op, "time": int(time.time()*1000)}).encode()
            return nonce + AESGCM(key).encrypt(nonce, body, aad)

        command = packet(c, "control", b"mijia-control-v1")
        with self.assertRaises(InvalidTag):
            channel.open(command)
        channel.control_ready = 0
        with self.assertRaises(ValueError):
            channel.open(packet(a, "control", b"mijia-reader-v1"))
        with self.assertRaises(ValueError):
            channel.open(packet(c, "read", b"mijia-control-v1"))
        self.assertEqual(channel.open(command)[1]["op"], "control")
        with self.assertRaises(ValueError):
            channel.open(command)

    def test_pairing_checks_age_and_duplicate_requests(self):
        a, b = os.urandom(32), os.urandom(32)
        channel = module.Pairing(a.hex(), b.hex())
        for offset in (-35000, 35000, 0):
            nonce = os.urandom(12)
            body = json.dumps({"op":"routes", "time":int(time.time()*1000)+offset}).encode()
            packet = nonce + AESGCM(a).encrypt(nonce, body, b"mijia-reader-v1")
            if offset:
                with self.assertRaises(ValueError):
                    channel.open(packet)
                continue
            self.assertEqual(channel.open(packet)[0], nonce)
            with self.assertRaises(ValueError):
                channel.open(packet)
            reply = channel.seal(nonce, {"devices":[]})
            self.assertEqual(json.loads(AESGCM(b).decrypt(reply[:12], reply[12:], nonce)), {"devices":[]})
            with self.assertRaises(InvalidTag):
                AESGCM(b).decrypt(reply[:12], reply[12:], os.urandom(12))

    def test_observer_respects_owners_cloud_routes_and_disconnect(self):
        callbacks = {}

        def subscribe(did, handler):
            callbacks[did + "/p/#"] = Object(handler=handler)
            return True

        client = Object(_sub_tree=Object(get=lambda topic:callbacks.get(topic)),
                        _sub_source_list={"lamp":"group","other":"group","remote":"cloud"},
                        sub_prop=subscribe, unsub_prop=lambda did:callbacks.pop(did+"/p/#"))
        existing = object()
        callbacks["other/p/#"] = existing
        owner = [client, "group", Object(mips_state=True)]
        events = module.Events(Object(binding=lambda:tuple(owner) if owner else None))
        first = events.page("")
        self.assertEqual(first["subscriptions"], 1)
        self.assertIs(callbacks["other/p/#"], existing)
        handler = callbacks["lamp/p/#"].handler
        frame = {"did":"lamp","siid":2,"piid":1,"value":False}
        handler(frame, None)
        second = events.page(first["cursor"])
        self.assertEqual(len(second["items"]), 1)
        self.assertIs(second["items"][0]["value"], False)
        self.assertFalse(events.page(second["cursor"])["items"])
        client._sub_source_list["lamp"] = "cloud"
        handler({**frame, "value":True},None)
        self.assertFalse(events.page(second["cursor"])["items"])
        self.assertNotIn("lamp/p/#", callbacks)
        owner.clear()
        self.assertFalse(events.page("")["items"])
        self.assertIs(callbacks["other/p/#"], existing)


if __name__ == "__main__":
    unittest.main()
