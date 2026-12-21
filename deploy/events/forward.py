#!/usr/bin/env python3
"""Optional local event relay. Validate only unless --serve is explicitly given."""
import argparse
from contextlib import contextmanager
import hashlib
import hmac
import http.client
import ipaddress
import json
import os
from pathlib import Path
import re
import stat
import sys
import tempfile
import time
from urllib.parse import urlencode


ROUTE = "/api/v1/events/stream"
SINK = "/mijia/events"
LIMIT = 256 * 1024
PRIVATE = [ipaddress.ip_network(v) for v in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")]


class Halt(Exception):
    """Terminal configuration or delivery problem. Never replay a POST."""


def check(ok):
    if not ok:
        raise Halt()


def bounded_int(value, low=1, high=2**32 - 1):
    return type(value) is int and low <= value <= high


def code(value, length=32):
    return isinstance(value, str) and len(value) == length and re.fullmatch("[0-9a-f]+", value)


def read_file(path):
    check(path.is_absolute())
    info = path.lstat()
    check(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_size <= 8192)
    with path.open("rb") as f:
        opened = os.fstat(f.fileno())
        check(os.path.samestat(info, opened))
        if os.name == "posix":
            check(opened.st_uid == os.geteuid() and opened.st_mode & 0o077 == 0)
        raw = f.read(8193)
        check(len(raw) <= 8192)
        return raw


def credentials(cfg):
    token = read_file(Path(cfg["tokenFile"])).decode("ascii").rstrip("\r\n")
    check(re.fullmatch(r"mg1\.[a-z0-9_-]{1,48}\.[0-9a-f]{64}", token))
    key = read_file(Path(cfg["signingKeyFile"])).decode("ascii").rstrip("\r\n")
    check(code(key, 64) and not token.endswith(key))
    return token, bytes.fromhex(key)


def validate(cfg):
    check(isinstance(cfg, dict) and not cfg.keys() - {
        "sourcePort", "receiver", "receiverPort", "tokenFile", "signingKeyFile", "state", "filters"})
    check(all(bounded_int(cfg[k], 1024, 65535) for k in ("sourcePort", "receiverPort")))
    ip = ipaddress.IPv4Address(cfg["receiver"])
    check(str(ip) == cfg["receiver"] and
          (str(ip) == "127.0.0.1" or any(ip in net for net in PRIVATE)))
    check(not ip.is_loopback or cfg["receiverPort"] != cfg["sourcePort"])
    filters = cfg.get("filters", {})
    check(isinstance(filters, dict) and not filters.keys() - {"device", "room", "property"})
    for k, v in filters.items():
        if k == "property":
            check(re.fullmatch(r"[1-9][0-9]{0,9}/[1-9][0-9]{0,9}", v)
                  and all(bounded_int(int(part)) for part in v.split("/")))
        else:
            check(code(v, 16))
    state = Path(cfg["state"])
    info = state.lstat()
    check(state.is_absolute() and stat.S_ISDIR(info.st_mode))
    if os.name == "posix":
        check(info.st_uid == os.geteuid() and info.st_mode & 0o077 == 0)
    token, _ = credentials(cfg)
    return token.split(".")[1]


@contextmanager
def single(directory):
    lock = directory / "relay.lock"
    if lock.exists() or lock.is_symlink():
        read_file(lock)
    with lock.open("a+b") as f:
        if os.name == "posix":
            import fcntl
            fcntl.flock(f.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        else:
            import msvcrt
            f.seek(0)
            msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
        yield


def frames(stream):
    fields = {}
    size = 0
    while True:
        line = stream.readline(LIMIT + 1)
        if not line:
            return
        size += len(line)
        check(size <= LIMIT and line.endswith(b"\n"))
        line = line.rstrip(b"\r\n")
        if line.startswith(b":"):
            continue
        if not line:
            size = 0
            if fields:
                check(fields.keys() == {"id", "event", "data"} and fields["event"] == "changes")
                check(code(fields["id"]))
                yield fields["id"], json.loads(fields["data"])
                fields.clear()
            continue
        k, sep, v = line.decode("ascii").partition(":")
        check(sep and k in ("id", "event", "data") and k not in fields)
        fields[k] = v.lstrip(" ")


def sanitized(batch, cursor):
    check(code(cursor) and isinstance(batch, dict) and batch.keys() == {"gap", "items"})
    check(type(batch["gap"]) is bool and isinstance(batch["items"], list) and len(batch["items"]) <= 1024)
    for item in batch["items"]:
        check(isinstance(item, dict))
        field = "piid" if "piid" in item else "eiid"
        check(item.keys() == {"at", "device", "siid", field})
        check(code(item["device"], 16) and bounded_int(item["at"], 1, 253402300799999)
              and bounded_int(item["siid"]) and bounded_int(item[field]))
    return json.dumps({"id": hashlib.sha256(cursor.encode()).hexdigest()[:32],
                       "gap": batch["gap"], "items": batch["items"]}, separators=(",", ":")).encode()


def post(cfg, key, payload):
    # Literal IP, fixed method and path. No DNS names, proxy, redirects or retries.
    stamp = str(int(time.time()))
    signature = hmac.new(key, stamp.encode() + b"." + payload, hashlib.sha256).hexdigest()
    sink = http.client.HTTPConnection(cfg["receiver"], cfg["receiverPort"], timeout=8)
    try:
        sink.request("POST", SINK, body=payload, headers={
            "Content-Type": "application/json", "X-Mijia-Time": stamp, "X-Mijia-Signature": signature})
        check(200 <= sink.getresponse().status < 300)
    finally:
        sink.close()


def save(path, state):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as f:
        temp = Path(f.name)
        f.write(json.dumps(state, sort_keys=True).encode("ascii"))
        f.flush()
        os.fsync(f.fileno())
    os.replace(temp, path)
    if os.name == "posix":
        fd = os.open(path.parent, os.O_DIRECTORY | os.O_RDONLY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)


class Relay:
    def __init__(self, cfg):
        self.client = validate(cfg)
        self.cfg = cfg
        self.path = Path(cfg["state"]) / "checkpoint.json"
        self.scope = hashlib.sha256(json.dumps([cfg, self.client], sort_keys=True).encode()).hexdigest()
        self.cursor = None
        if self.path.exists() or self.path.is_symlink():
            recorded = json.loads(read_file(self.path))
            check(recorded["scope"] == self.scope and recorded["pending"] is False and code(recorded["cursor"]))
            self.cursor = recorded["cursor"]

    def deliver(self, cursor, batch):
        data = sanitized(batch, cursor)
        if cursor == self.cursor:
            return
        current = {"cursor": cursor, "scope": self.scope, "pending": False}
        # A crash, timeout, rejection or lost response leaves the pending
        # marker intact. Stop until the receiver is reconciled manually.
        try:
            if batch["items"] or batch["gap"]:
                token, key = credentials(self.cfg)
                check(token.split(".")[1] == self.client)
                save(self.path, dict(current, pending=True))
                post(self.cfg, key, data)
            save(self.path, current)
            self.cursor = cursor
        except Exception:
            raise Halt() from None

    def serve(self):
        query = urlencode(self.cfg.get("filters", {}))
        path = ROUTE + ("?" + query if query else "")
        delay = 1
        while True:
            token, _ = credentials(self.cfg)
            check(token.split(".")[1] == self.client)
            headers = {"Authorization": "Bearer " + token, "Accept": "text/event-stream"}
            if self.cursor:
                headers["Last-Event-ID"] = self.cursor
            source = http.client.HTTPConnection("127.0.0.1", self.cfg["sourcePort"], timeout=40)
            try:
                source.request("GET", path, headers=headers)
                response = source.getresponse()
                if response.status in (429, 502, 503, 504):
                    raise ConnectionError()
                check(response.status == 200 and response.getheader("Content-Type") == "text/event-stream")
                for cursor, batch in frames(response):
                    self.deliver(cursor, batch)
                    delay = 1
            except (OSError, http.client.HTTPException):
                pass
            finally:
                source.close()
            time.sleep(delay)
            delay = min(delay * 2, 60)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("config", type=Path)
    parser.add_argument("--serve", action="store_true")
    args = parser.parse_args()
    os.umask(0o077)
    try:
        cfg = json.loads(read_file(args.config))
        validate(cfg)
        if args.serve:
            with single(Path(cfg["state"])):
                Relay(cfg).serve()
        else:
            Relay(cfg)
            print("Validated. No connection or delivery attempted.")
        return 0
    except KeyboardInterrupt:
        return 0
    except Exception:
        print("Relay halted. Check configuration, authorization and pending delivery privately.", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
