#!/usr/bin/env python3
"""Pair per-station ZTE AP counters with TCP bytes received on this NAS.

Only the owner-authorized web session reads LAN statistics. No device
control, access takeover, media access, inbound listener or raw logs.
"""
from collections import deque
import hashlib
import hmac
import http.client
import http.cookiejar
import ipaddress
import json
import os
from pathlib import Path
import re
import signal
import stat
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from xml.etree import ElementTree as ET

# -I omits the script directory. Install both modules in a root-owned directory.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from nas_bytes import NasBytes

PATH = "/internal/camera-wifi"
PERIOD = 3.0
POLL = 0.5
PRIVATE = tuple(ipaddress.IPv4Network(net) for net in
                ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"))


def unique(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError
    return result


def address(value):
    if not isinstance(value, str):
        raise ValueError
    ip = ipaddress.IPv4Address(value)
    if str(ip) != value or not any(ip in net for net in PRIVATE):
        raise ValueError
    return value


def mac(value):
    if isinstance(value, str) and re.fullmatch(
            r"[a-fA-F0-9]{12}|[a-fA-F0-9]{2}([:-])[a-fA-F0-9]{2}(?:\1[a-fA-F0-9]{2}){4}", value):
        return value.replace(":", "").replace("-", "").lower()
    return None


def config(raw):
    cfg = json.loads(raw, object_pairs_hook=unique)
    if not isinstance(cfg, dict) or set(cfg) != {"router", "password", "key", "cameras"}:
        raise ValueError
    host = cfg["router"]
    if not isinstance(host, str) or not re.fullmatch(r"(?:http://)?[0-9.]+/?", host):
        raise ValueError
    host = address(host.removeprefix("http://").removesuffix("/"))
    password, key, devices = cfg["password"], cfg["key"], cfg["cameras"]
    if (not isinstance(password, str) or not 1 <= len(password) <= 1024
            or not isinstance(key, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", key)
            or not isinstance(devices, list) or not 1 <= len(devices) <= 3):
        raise ValueError
    bound = {}
    for device in devices:
        if not isinstance(device, dict) or set(device) != {"did", "ip", "mac"}:
            raise ValueError
        did, ip, hw = device["did"], address(device["ip"]), mac(device["mac"])
        if (not isinstance(did, str) or not re.fullmatch("[1-9][0-9]{0,19}", did)
                or int(did) >= 2**64 or did in bound or not hw or host == ip
                or any(ip == i or hw == m for i, m in bound.values())):
            raise ValueError
        bound[did] = (ip, hw)
    return host, password, bytes.fromhex(key), bound


def load(path):
    if not os.path.isabs(path):
        raise ValueError
    flags = os.O_RDONLY | os.O_CLOEXEC | os.O_NONBLOCK | os.O_NOFOLLOW
    with os.fdopen(os.open(path, flags), "rb") as f:
        meta = os.fstat(f.fileno())
        mode = stat.S_IMODE(meta.st_mode)
        private = meta.st_uid in (0, os.geteuid()) and mode in (0o400, 0o600)
        # LoadCredential may use root ownership plus a per-service ACL.
        directory = os.environ.get("CREDENTIALS_DIRECTORY", "")
        managed = (directory == "/run/credentials/mijia-wifi-meter.service"
                   and path == os.path.join(directory, "meter.json")
                   and meta.st_uid == meta.st_gid == 0 and mode == 0o440)
        if not stat.S_ISREG(meta.st_mode) or not (private or managed) or meta.st_size > 4096:
            raise ValueError
        raw = f.read(4097)
    if len(raw) > 4096:
        raise ValueError
    return config(raw)


class LocalOnly(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


class Router:
    """Use the SR7410's normal web login and a single in-memory cookie jar."""
    def __init__(self, host):
        self.base = "http://" + address(host) + "/"
        self.jar = http.cookiejar.CookieJar()
        self.http = urllib.request.build_opener(
            urllib.request.ProxyHandler({}), LocalOnly(),
            urllib.request.HTTPCookieProcessor(self.jar))
        self.session = None

    def request(self, kind=None, page=None, post=None):
        params = {"_type": kind, "_tag": page}
        if not post:
            params["_"] = time.time_ns() // 1_000_000
        url = self.base + ("?" + urllib.parse.urlencode(params) if kind else "")
        data = urllib.parse.urlencode(post).encode() if post else None
        req = urllib.request.Request(url, data=data, headers={
            "User-Agent": "Mozilla/5.0", "Accept": "*/*", "Referer": self.base})
        with self.http.open(req, timeout=2) as response:
            buf = response.read(1_048_577)
            if response.status != 200 or len(buf) > 1_048_576:
                raise ValueError
            # The authenticated landing page rotates the logout token.
            token = response.headers.get("x_xsrf_token")
            if self.session and token:
                self.session = token
            return buf.decode("utf-8")

    def login(self, password):
        self.request()
        if not {"_TESTCOOKIESUPPORT", "SID"}.issubset({c.name for c in self.jar}):
            raise ValueError
        init = json.loads(self.request("hiddenScene", "initial_info_json"))["data"]
        challenge = json.loads(self.request("loginsceneData", "login_token_json"))
        if not init["user"] or not challenge["logintoken"] or not challenge["_sessionToken"]:
            raise ValueError
        digest = hashlib.sha256((password + challenge["logintoken"]).encode()).hexdigest()
        result = json.loads(self.request("loginData", "login_entry", {
            "Username": init["user"], "Password": digest, "action": "login",
            "Frm_Logintoken": "", "captchaCode": "", "_sessionTOKEN": challenge["_sessionToken"]}))
        # Do not evict an administrator or act on a setup/password prompt.
        if (result.get("loginErrType") or result.get("preempt_sessid")
                or not result.get("login_need_refresh")
                or not result.get("sess_token")):
            raise PermissionError
        self.session = result["sess_token"]
        self.request()

    def logout(self):
        if self.session:
            try:
                result = json.loads(self.request("loginData", "logout_entry", {
                    "IF_LogOff": "1", "_sessionTOKEN": self.session}))
                if result.get("need_refresh") is not True:
                    raise ValueError("logout")
            finally:
                self.session = None
                self.jar.clear()

    def cameras(self, bound):
        raw = self.request("vueData", "localnet_lan_info_lua")
        if raw.lstrip().lower().startswith(("<!doctype html", "<html")):
            raise PermissionError
        return extract(raw, bound)


def extract(raw, bound):
    if "<!DOCTYPE" in raw or "<!ENTITY" in raw:
        raise ValueError
    root = ET.fromstring(raw)
    instances = root.findall("OBJ_LAN_INFO_ID/Instance")
    if not instances:
        raise PermissionError
    rows = []
    for entry in instances:
        names, values = entry.findall("ParaName"), entry.findall("ParaValue")
        if len(names) != len(values):
            raise ValueError
        fields = unique([(a.text, b.text) for a, b in zip(names, values)])
        if fields.get("Active") == "1":
            rows.append((fields.get("IPAddress"), mac(fields.get("MACAddress")),
                         fields.get("BytesSend") or ""))
    result = {}
    for did, (ip, hw) in bound.items():
        matches = [r for r in rows if r[0] == ip or r[1] == hw]
        if len(matches) == 1 and matches[0][:2] == (ip, hw):
            value = matches[0][2]
            if re.fullmatch(r"[0-9]{1,20}", value) and int(value) < 2**64:
                result[did] = int(value)
    return result


class Reader:
    def __init__(self, host, password):
        self.host, self.password = host, password
        self.router = None
        self.retry_at = 0.0
        self.delay = 60.0

    def close(self):
        if self.router:
            try:
                self.router.logout()
            except Exception:
                pass
            self.router = None

    def pause(self):
        self.router = None
        self.retry_at = time.monotonic() + self.delay
        self.delay = min(1800, self.delay * 2)

    def read(self, bound):
        if time.monotonic() < self.retry_at:
            return {}
        if not self.router:
            try:
                router = Router(self.host)
                router.login(self.password)
                self.router = router
            except Exception:
                self.pause()
                return {}
        start = time.monotonic()
        try:
            rows = self.router.cameras(bound)
        except (PermissionError, ET.ParseError):
            self.pause()
            return {}
        except urllib.error.HTTPError as e:
            if e.code in (301, 302, 303, 307, 308, 401, 403):
                self.pause()
            return {}
        except Exception:
            # A timeout or malformed sample must not cause a fresh login.
            return {}
        if time.monotonic() - start > 2.5:
            return {}
        self.delay = 60.0
        return rows


class Sampler:
    """Only the worker touches NasBytes. Publish complete snapshots atomically."""
    def __init__(self, bound):
        self.meter = NasBytes([ip for ip, _ in bound.values()])
        self.lock = threading.Lock()
        self.samples = deque(maxlen=8)
        self.ready = threading.Event()

    def run(self, stop):
        while not stop.is_set():
            start = time.monotonic()
            try:
                self.meter.poll()
                rows = self.meter.snapshot()
            except Exception:
                rows = {}
            with self.lock:
                if not rows:
                    self.samples.clear()
                else:
                    self.samples.append((time.monotonic(), rows))
                if self.samples and self.samples[-1][0] - self.samples[0][0] >= 1.5:
                    self.ready.set()
            stop.wait(max(0, POLL - (time.monotonic() - start)))

    def snapshot(self):
        with self.lock:
            # The station table lags local TCP by about 1–2 s. Align
            # bursts to the AP before comparing interval byte totals.
            now = time.monotonic()
            if self.samples and 0 <= now - self.samples[-1][0] <= 1.0:
                at, rows = min(self.samples, key=lambda item: abs(now - item[0] - 1.5))
                if 1.0 <= now - at <= 2.0:
                    return {ip: value for ip, value in rows.items() if all(
                        ip in later and later[ip] >= value for t, later in self.samples if t >= at)}
        return {}


def submit(key, stamp, samples):
    raw = json.dumps({"sampleMs": stamp, "cameras": samples}, separators=(",", ":")).encode()
    headers = {"Content-Type": "application/json", "Connection": "close",
               "X-Camera-Signature": hmac.digest(key, raw, "sha256").hex()}
    # HTTPConnection sets Host: 127.0.0.1:3790. Never follow redirects.
    conn = http.client.HTTPConnection("127.0.0.1", 3790, timeout=1)
    try:
        conn.request("POST", PATH, raw, headers)
        with conn.getresponse() as response:
            return response.status == 204
    finally:
        conn.close()


def cycle(reader, bound, key, sampler):
    rows = reader.read(bound)
    stamp = time.time_ns() // 1_000_000
    nas = sampler.snapshot()
    # Here upload carries a counter, not a rate. WAN comes independently.
    paired = {did: {"totalUp": rows[did], "upload": nas[ip]}
              for did, (ip, _) in bound.items()
              if did in rows and ip in nas and type(nas[ip]) is int and 0 <= nas[ip] < 2**64}
    if not paired:
        return 0
    try:
        return len(paired) if submit(key, stamp, paired) else 0
    except Exception:
        return 0


def main(args):
    once = "--once" in args
    if once:
        args.remove("--once")
    if args[:1] == ["--config"]:
        args = args[1:]
    try:
        if len(args) != 1:
            raise ValueError
        host, password, key, bound = load(args[0])
    except Exception:
        print("configuration unavailable", file=sys.stderr)
        return 2
    reader, sampler = Reader(host, password), Sampler(bound)
    stop = threading.Event()
    signal.signal(signal.SIGTERM, lambda *_: stop.set())
    worker = threading.Thread(target=sampler.run, args=(stop,), daemon=True)
    worker.start()
    try:
        sampler.ready.wait(3.5)
        previous = None
        while not stop.is_set():
            start = time.monotonic()
            count = cycle(reader, bound, key, sampler)
            if once or count != previous:
                print(f"accepted {count} of {len(bound)} camera counters", flush=True)
            previous = count
            if once:
                return 0 if count == len(bound) else 1
            stop.wait(max(0, PERIOD - (time.monotonic() - start)))
    finally:
        stop.set()
        worker.join(timeout=1)
        reader.close()
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except KeyboardInterrupt:
        sys.exit(0)
    except Exception:
        print("meter unavailable", file=sys.stderr)
        sys.exit(1)
