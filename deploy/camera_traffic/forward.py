#!/usr/bin/env python3
"""Read only iKuai camera counters and send a signed LAN sample every three seconds."""

import hashlib
import hmac
import http.client
import json
import os
import re
import signal
import ssl
import stat
import sys
import time

SOURCE = "/etc/ikuai-cnip.env"
CLIENTS = "/api/v4.0/monitoring/clients-online?page=1&limit=200"
SINK = "/internal/camera-traffic"
PERIOD = 3.0
DEADLINE = 2.6
MAX_BYTES = 1024 * 1024


def private_text(path):
    if not os.path.isabs(path):
        raise ValueError
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
    with os.fdopen(fd, "rb") as f:
        s = os.fstat(fd)
        if (not stat.S_ISREG(s.st_mode) or s.st_uid not in (0, os.geteuid())
                or s.st_mode & 0o077 or s.st_size > 16384):
            raise ValueError
        raw = f.read(16385)
        if not raw or len(raw) > 16384:
            raise ValueError
        return raw.decode("utf-8")


def unique(pairs):
    result = {}
    for name, value in pairs:
        if name in result:
            raise ValueError
        result[name] = value
    return result


def env(text):
    # Parse only literal values. Never execute a shell or evaluate substitutions.
    fields = {}
    for line in text.splitlines():
        match = re.fullmatch(r"\s*(?:export\s+)?(IKUAI_URL|IKUAI_TOKEN)\s*=\s*(.*?)\s*", line)
        if match:
            name, value = match.groups()
            if name in fields:
                raise ValueError
            if len(value) >= 2 and value[0] in "'\"" and value[-1] == value[0]:
                value = value[1:-1]
            fields[name] = value
    url, token = fields["IKUAI_URL"], fields["IKUAI_TOKEN"]
    addr = re.fullmatch(r"https://([0-9.]+)(?::([0-9]{1,5}))?/?", url)
    if not addr or not re.fullmatch(r"[!-~]{1,4096}", token):
        raise ValueError
    port = int(addr[2] or 443)
    if not 1 <= port <= 65535:
        raise ValueError
    return ipv4(addr[1]), port, token


def ipv4(value):
    if not re.fullmatch(r"(?:[0-9]{1,3}\.){3}[0-9]{1,3}", value):
        raise ValueError
    octets = list(map(int, value.split(".")))
    a, b = octets[:2]
    if (max(octets) > 255 or ".".join(map(str, octets)) != value
            or not (a == 10 or a == 172 and 16 <= b <= 31 or a == 192 and b == 168)):
        raise ValueError
    return value


def mac(value):
    if not isinstance(value, str):
        return None
    if re.fullmatch(r"[0-9a-fA-F]{12}|[0-9a-fA-F]{2}([:-])[0-9a-fA-F]{2}(?:\1[0-9a-fA-F]{2}){4}", value):
        return value.replace(":", "").replace("-", "").lower()
    return None


def hex32(value):
    if not re.fullmatch(r"[a-fA-F0-9]{64}", value):
        raise ValueError
    return bytes.fromhex(value)


def config(text):
    cfg = json.loads(text, object_pairs_hook=unique)
    if set(cfg) != {"source", "fingerprint", "sink", "key", "cameras"} or cfg["source"] != SOURCE:
        raise ValueError
    sink = re.fullmatch(r"http://([0-9.]+):3790" + SINK, cfg["sink"])
    cams = cfg["cameras"]
    if not sink or not isinstance(cams, list) or not 1 <= len(cams) <= 3:
        raise ValueError
    bound = {}
    for item in cams:
        if set(item) != {"did", "ip", "mac"}:
            raise ValueError
        did, ip, addr = item["did"], ipv4(item["ip"]), mac(item["mac"])
        if (not re.fullmatch(r"[1-9][0-9]{0,19}", did) or not addr or did in bound
                or any(ip == x or addr == y for x, y in bound.values())):
            raise ValueError
        bound[did] = (ip, addr)
    return bound, hex32(cfg["fingerprint"]), ipv4(sink[1]), hex32(cfg["key"])


def counter(v):
    if isinstance(v, str) and re.fullmatch(r"[0-9]{1,20}", v):
        v = int(v)
    if type(v) is int and 0 <= v < 2**64:
        return v
    return None


def extract(reply, bound):
    if not isinstance(reply, dict) or counter(reply.get("code", 0)) != 0:
        raise ValueError
    rows = reply["results"]["data"] if "results" in reply else reply["data"]
    if isinstance(rows, dict):
        rows = rows["data"]
    if not isinstance(rows, list) or len(rows) > 200:
        raise ValueError
    samples = {}
    for did, (ip, addr) in bound.items():
        candidates = [r for r in rows if isinstance(r, dict)
                      and (r.get("ip_addr") == ip or mac(r.get("mac")) == addr)]
        if len(candidates) != 1:
            continue
        row = candidates[0]
        if row.get("ip_addr") != ip or mac(row.get("mac")) != addr:
            continue
        total, rate = counter(row.get("total_up")), counter(row.get("upload"))
        if total is not None and rate is not None:
            samples[did] = {"totalUp": total, "upload": rate}
    return samples


def fetch(router, pin, context):
    host, port, token = router
    conn = http.client.HTTPSConnection(host, port, timeout=1.5, context=context)
    # Disable transparent reconnection. Only send the bearer on the pinned socket.
    conn.auto_open = 0
    try:
        conn.connect()
        der = conn.sock.getpeercert(binary_form=True)
        if not der or not hmac.compare_digest(hashlib.sha256(der).digest(), pin):
            raise ValueError
        conn.request("GET", CLIENTS, headers={"Authorization": "Bearer " + token,
                                             "Connection": "close", "Accept": "application/json"})
        with conn.getresponse() as r:
            if r.status != 200:
                raise ValueError
            body = r.read(MAX_BYTES + 1)
            if len(body) > MAX_BYTES:
                raise ValueError
            return json.loads(body, object_pairs_hook=unique)
    finally:
        conn.close()


def submit(host, key, timestamp, samples):
    raw = json.dumps({"sampleMs": timestamp, "cameras": samples}, separators=(",", ":")).encode()
    signature = hmac.digest(key, raw, "sha256").hex()
    conn = http.client.HTTPConnection(host, 3790, timeout=0.8)
    try:
        conn.request("POST", SINK, raw, {"Content-Type": "application/json",
                                         "X-Camera-Signature": signature, "Connection": "close"})
        with conn.getresponse() as r:
            return r.status == 204
    finally:
        conn.close()


def cycle(path, context):
    try:
        bound, pin, host, key = config(private_text(path))
        router = env(private_text(SOURCE))
    except Exception:
        return 2, "configuration unavailable"
    # Timestamp the start, never the end, of the read. Discard rather than queue.
    begin = time.monotonic()
    timestamp = time.time_ns() // 1_000_000
    try:
        samples = extract(fetch(router, pin, context), bound)
    except Exception:
        return 1, "source unavailable"
    if not samples or time.monotonic() - begin > 1.7:
        return 1, "no fresh counters"
    try:
        if submit(host, key, timestamp, samples):
            return 0, f"accepted {len(samples)}/{len(bound)}"
    except Exception:
        pass
    return 1, "sink unavailable"


def expired(*_):
    raise TimeoutError


def main(args):
    once = "--once" in args
    if once:
        args.remove("--once")
    if args[:1] == ["--config"]:
        args = args[1:]
    if len(args) != 1 or not os.path.isabs(args[0]):
        print("usage: forward.py [--config] /absolute/config.json [--once]", file=sys.stderr)
        return 2
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.check_hostname = False
    # The self-signed leaf is authenticated explicitly before any HTTP bytes.
    context.verify_mode = ssl.CERT_NONE
    signal.signal(signal.SIGALRM, expired)
    while True:
        start = time.monotonic()
        try:
            signal.setitimer(signal.ITIMER_REAL, DEADLINE)
            status, message = cycle(args[0], context)
        except TimeoutError:
            status, message = 1, "sample expired"
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
        if once:
            print(message, file=sys.stderr if status else sys.stdout)
            return status
        time.sleep(max(0, PERIOD - (time.monotonic() - start)))


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except KeyboardInterrupt:
        sys.exit(0)
    except Exception:
        sys.exit(1)
