"""Authenticated local requests with disjoint pairing keys, lifetime and replay checks."""
import json
import math
import os
import time
from collections import deque

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives.ciphers.aead import AESGCM


class Pairing:
    def __init__(self, request_key, reply_key, control_key=None):
        a, b = bytes.fromhex(request_key), bytes.fromhex(reply_key)
        if any(len(k) != 32 or not any(k) for k in (a, b)) or a == b:
            raise ValueError("Invalid pairing")
        self.control = None
        if control_key is not None:
            key = bytes.fromhex(control_key)
            if len(key) != 32 or not any(key) or key in (a, b):
                raise ValueError("Invalid control pairing")
            self.control = AESGCM(key)
        # Wait out the packet lifetime on a cold start with an empty replay set.
        self.control_ready = time.monotonic() + 61
        self.request = AESGCM(a)
        self.reply = AESGCM(b)
        self.recent = {}

    def open(self, packet):
        if not 28 <= len(packet) <= 32796:
            raise ValueError("Size")
        nonce = packet[:12]
        control = False
        try:
            raw = self.request.decrypt(nonce, packet[12:], b"mijia-reader-v1")
        except InvalidTag:
            if self.control is None or time.monotonic() < self.control_ready:
                raise
            raw = self.control.decrypt(nonce, packet[12:], b"mijia-control-v1")
            control = True
        data = json.loads(raw)
        if not isinstance(data, dict) or (data.get("op") == "control") != control:
            raise ValueError("Invalid operation for this key")
        now = int(time.time() * 1000)
        if type(data) is not dict or type(data.get("time")) is not int or abs(data["time"] - now) > 30000:
            raise ValueError("Expired")
        self.recent = {n: t for n, t in self.recent.items() if now <= t}
        if nonce in self.recent or len(self.recent) >= 1024:
            raise ValueError("Replay or busy")
        self.recent[nonce] = now + 61000
        return nonce, data

    def seal(self, request_nonce, data):
        raw = json.dumps(data, allow_nan=False, separators=(",", ":"), ensure_ascii=False).encode()
        if len(raw) > 2000000:
            raise ValueError("Size")
        nonce = os.urandom(12)
        return nonce + self.reply.encrypt(nonce, raw, request_nonce)


class Events:
    """Observe routed local notifications without replacing existing HA handlers."""

    def __init__(self, source):
        self.source = source
        self.owner = None
        self.registered = {}
        self.queue = deque(maxlen=2048)
        self.serial = 0
        self.epoch = os.urandom(8).hex()

    def remove(self, did):
        client, handler = self.registered.pop(did)
        sub = client._sub_tree.get(topic=f"{did}/p/#")
        if getattr(sub, "handler", None) is handler:
            client.unsub_prop(did=did)

    def close(self):
        for did in list(self.registered):
            try:
                self.remove(did)
            except Exception:
                continue
        self.owner = None

    def refresh(self):
        binding = self.source.binding()
        if binding != self.owner:
            self.close()
            self.owner = binding
            self.queue.clear()
            self.epoch = os.urandom(8).hex()
        if not binding:
            return
        client, group, _ = binding
        active = {str(k) for k, v in client._sub_source_list.items() if v == group}
        for did in list(self.registered):
            sub = client._sub_tree.get(topic=f"{did}/p/#")
            if did not in active or getattr(sub, "handler", None) is not self.registered[did][1]:
                self.remove(did)
        for did in active:
            if did in self.registered or client._sub_tree.get(topic=f"{did}/p/#"):
                continue
            if not did or len(did) > 256 or any(c in did for c in "/+#"):
                continue

            def handler(message, _ctx, device=did):
                # A route can change while the local integration reconnects.
                try:
                    if (self.owner != binding or client._sub_source_list.get(device) != group
                            or not binding[2].mips_state or message.get("did") != device):
                        return
                    siid, piid = message["siid"], message["piid"]
                    if any(type(n) is not int or n < 1 for n in (siid, piid)):
                        return
                    value = message["value"]
                    if not isinstance(value, (int, float, bool, str)):
                        return
                    if isinstance(value, float) and not math.isfinite(value):
                        return
                    if isinstance(value, str) and (len(value) > 128 or "://" in value):
                        return
                    self.serial += 1
                    self.queue.append((self.serial, {
                        "source": "hub_event", "observedAt": int(time.time() * 1000),
                        "did": device, "siid": siid, "piid": piid, "value": value,
                    }))
                except Exception:
                    return
            try:
                if client.sub_prop(did=did, handler=handler):
                    self.registered[did] = (client, handler)
            except Exception:
                continue

    def page(self, cursor):
        self.refresh()
        epoch, _, seq = cursor.partition(".")
        start = int(seq) if epoch == self.epoch and seq.isdecimal() else 0
        batch = [(i, v) for i, v in self.queue if i > start][:512]
        last = batch[-1][0] if batch else self.serial
        return {"items": [v for _, v in batch], "cursor": f"{self.epoch}.{last}",
                "subscriptions": len(self.registered),
                "gap": bool(cursor and (epoch != self.epoch or (batch and batch[0][0] > start + 1)))}
