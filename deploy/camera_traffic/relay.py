#!/usr/bin/env python3
"""Signed, memory-only loopback counters for a dedicated Linux media relay."""

import hmac
import http.client
import ipaddress
import json
import os
import re
import signal
import stat
import subprocess
import sys
import time

PATH = "/internal/camera-relay"
SS = ("/usr/bin/ss", "-ntiH", "( sport >= :17621 and sport <= :17623 )")
PORTS = {17621, 17622, 17623}
PERIOD = 3.0
HEADER = re.compile(r"^\s*([A-Z0-9-]+)\s+\d+\s+\d+\s+(\S+)\s+(\S+)", re.M)
LOCAL = re.compile(r"127\.0\.0\.1:([0-9]{1,5})")


def unique(items):
    obj = dict(items)
    if len(obj) != len(items):
        raise ValueError
    return obj


def load(path):
    if not os.path.isabs(path):
        raise ValueError
    flags = os.O_RDONLY | os.O_CLOEXEC | os.O_NONBLOCK | os.O_NOFOLLOW
    with os.fdopen(os.open(path, flags), "rb") as f:
        s = os.fstat(f.fileno())
        mode = stat.S_IMODE(s.st_mode)
        uid = os.geteuid()
        if not stat.S_ISREG(s.st_mode) or s.st_size > 4096:
            raise ValueError
        private = s.st_uid in (0, uid) and mode in (0o400, 0o600)
        group = (s.st_uid == 0 and mode in (0o440, 0o640)
                 and (uid == 0 or s.st_gid in [os.getegid(), *os.getgroups()]))
        # systemd LoadCredential may grant the dynamic service UID read-only
        # access by ACL on a root:root 0440 file within its private mount.
        cred_dir = os.environ.get("CREDENTIALS_DIRECTORY", "")
        managed = (cred_dir == "/run/credentials/mijia-relay-meter.service"
                   and path == os.path.join(cred_dir, "meter.json")
                   and s.st_uid == s.st_gid == 0 and mode == 0o440)
        if not (private or group or managed):
            raise ValueError
        raw = f.read(4097)
    if len(raw) > 4096:
        raise ValueError
    return config(raw)


def config(raw):
    cfg = json.loads(raw, object_pairs_hook=unique)
    if set(cfg) != {"key", "sink", "cameras"} or not re.fullmatch(r"[0-9a-fA-F]{64}", cfg["key"]):
        raise ValueError
    dest = re.fullmatch(r"http://([0-9.]+):3790" + PATH, cfg["sink"])
    if not dest:
        raise ValueError
    addr = ipaddress.IPv4Address(dest[1])
    if not any(addr in ipaddress.IPv4Network(net)
               for net in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")):
        raise ValueError
    ports = {}
    if not isinstance(cfg["cameras"], list) or not 1 <= len(cfg["cameras"]) <= 3:
        raise ValueError
    for camera in cfg["cameras"]:
        if set(camera) != {"did", "port"}:
            raise ValueError
        did, port = camera["did"], camera["port"]
        if (type(port) is not int or port not in PORTS or port in ports
                or not re.fullmatch("[1-9][0-9]{0,19}", did)
                or int(did) >= 2**64 or did in ports.values()):
            raise ValueError
        ports[port] = did
    return str(addr), bytes.fromhex(cfg["key"]), ports


def sockets(text, ports):
    # ss may put TCP details on a continuation line. The next socket header
    # always ends the previous record, even if it belongs to another peer.
    headers = list(HEADER.finditer(text))
    if text.strip() and (not headers or text[:headers[0].start()].strip()):
        raise ValueError
    result = {}
    for i, header in enumerate(headers):
        state, src, dst = header.groups()
        local, peer = LOCAL.fullmatch(src), LOCAL.fullmatch(dst)
        if state != "ESTAB" or not local or not peer:
            continue
        port = int(local[1])
        if port not in ports or not 0 < int(peer[1]) <= 65535:
            continue
        end = headers[i + 1].start() if i + 1 < len(headers) else len(text)
        info = text[header.end():end]
        values = re.findall(r"(?:^|\s)bytes_acked:([0-9]{1,20})(?=\s|$)", info)
        if not values and "bytes_acked:" not in info and "bytes_sent:" not in info and "rtt:" in info:
            # Linux may omit zero-valued counters on a freshly accepted socket.
            continue
        if len(values) != 1 or int(values[0]) >= 2**64 or (port, dst) in result:
            raise ValueError
        result[port, dst] = int(values[0])
    return result


class Counters:
    def __init__(self, ports):
        self.ports = ports
        self.previous = {}
        self.total = dict.fromkeys(ports, 0)

    def sample(self, text):
        current = sockets(text, self.ports)
        # Never subtract the aggregate counters across socket lifetimes.
        # A new or reset socket has no trustworthy previous observation.
        for pair, value in current.items():
            self.total[pair[0]] += max(0, value - self.previous.get(pair, value))
        self.previous = current
        return {did: {"totalUp": self.total[p], "upload": 0} for p, did in self.ports.items()}


def submit(host, key, timestamp, samples):
    raw = json.dumps({"sampleMs": timestamp, "cameras": samples}, separators=(",", ":")).encode()
    headers = {"Content-Type": "application/json", "Connection": "close",
               "X-Camera-Signature": hmac.digest(key, raw, "sha256").hex()}
    conn = http.client.HTTPConnection(host, 3790, timeout=1)
    try:
        conn.request("POST", PATH, raw, headers)
        with conn.getresponse() as reply:
            return reply.status == 204
    finally:
        conn.close()


def cycle(host, key, counters):
    started = time.monotonic()
    stamp = time.time_ns() // 1_000_000
    try:
        result = subprocess.run(SS, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL, env={"LC_ALL": "C"},
                                check=True, timeout=1, encoding="ascii")
        samples = counters.sample(result.stdout)
        if time.monotonic() - started > 1.3:
            raise TimeoutError
    except Exception:
        counters.previous.clear()
        return False, "sample unavailable"
    try:
        if submit(host, key, stamp, samples):
            return True, f"accepted {len(samples)} cameras, {len(counters.previous)} active sockets"
    except Exception:
        pass
    return False, "sink unavailable"


def expired(*_):
    raise TimeoutError


def main(args):
    once = "--once" in args
    if once:
        args.remove("--once")
    if args[:1] == ["--config"]:
        args = args[1:]
    try:
        if len(args) != 1:
            raise ValueError
        host, key, ports = load(args[0])
    except Exception:
        if once:
            print("configuration unavailable", file=sys.stderr)
        return 2
    counters = Counters(ports)
    signal.signal(signal.SIGALRM, expired)
    while True:
        start = time.monotonic()
        try:
            signal.setitimer(signal.ITIMER_REAL, 2.6)
            ok, message = cycle(host, key, counters)
        except TimeoutError:
            ok, message = False, "sample expired"
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
        if once:
            print(message, file=sys.stdout if ok else sys.stderr)
            return 0 if ok else 1
        time.sleep(max(0, PERIOD - (time.monotonic() - start)))


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except KeyboardInterrupt:
        sys.exit(0)
    except Exception:
        sys.exit(1)
