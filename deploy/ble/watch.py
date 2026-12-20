#!/usr/bin/env python3
"""Optional Linux passive BLE monitor. No stdin, active scan or account access."""
import argparse
import asyncio
import contextlib
import hashlib
import importlib.util
import json
import logging
import os
from pathlib import Path
import re
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time
from urllib.parse import urlsplit

_spec = importlib.util.spec_from_file_location("receiver", Path(__file__).with_name("receiver.py"))
radio = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(radio)

DAY = 86400000
WINDOW = 10000
KEY = r"[a-zA-Z0-9_-]{1,48}"


def millis():
    return time.time_ns() // 1000000


def check(value):
    if not value:
        raise ValueError("invalid BLE configuration or frame")


def integer(n, lo, hi):
    check(type(n) is int and lo <= n <= hi)
    return n


def policy(raw, devices):
    check(type(raw) is dict and not set(raw) - {
        "retentionDays", "quietSeconds", "maxSamples", "rules", "hubKey", "allowActions"})
    integer(raw.get("retentionDays", 30), 1, 365)
    integer(raw.get("quietSeconds", 3600), 60, 604800)
    integer(raw.get("maxSamples", 200000), 1000, 1000000)
    check(type(raw.get("allowActions", False)) is bool)
    if raw.get("allowActions"):
        check(re.fullmatch("[0-9a-f]{64}", raw.get("hubKey", "")))
    ids = set()
    rules = raw.get("rules", [])
    check(type(rules) is list and len(rules) <= 64)
    for rule in rules:
        check(type(rule) is dict and not set(rule) - {
            "id", "device", "property", "operator", "threshold", "cooldown", "scene", "sha256"})
        name, alias, prop = rule["id"], rule["device"], rule["property"]
        check(re.fullmatch(KEY, name) and name not in ids)
        ids.add(name)
        check(alias in devices and rule["operator"] in ("gt", "lt", "eq"))
        integer(rule["cooldown"], 30, 86400)
        value = rule["threshold"]
        radio.normalize(devices, [{"device": alias, "property": prop, "observedAt": 1, "value": value}], "listen", 1)
        check(type(value) is not bool or rule["operator"] == "eq")
        if "scene" in rule or "sha256" in rule:
            check(Path(rule["scene"]).is_absolute() and re.fullmatch("[a-f0-9]{64}", rule["sha256"]))
    return raw


def allowed_scene(path, digest):
    # Pin reviewed bytes. Only explicit light setpoints are supported here.
    # The scene is reserialized to a temporary private file before dispatch.
    config = radio.private(path, expected_sha256=digest)
    check(type(config) is dict and set(config) == {"steps"} and len(config["steps"]) == 1)
    step = config["steps"][0]
    check(type(step) is dict and set(step) == {"devices"})
    check(type(step["devices"]) is list and len(step["devices"]) == 1)
    item = step["devices"][0]
    check(type(item) is dict and set(item) == {"device", "property", "value"})
    check(re.fullmatch("did:[a-zA-Z0-9_.:-]{1,90}", item["device"]))
    prop, value = item["property"], item["value"]
    if prop == "light/on":
        check(type(value) is bool)
    elif prop == "light/brightness":
        integer(value, 1, 100)
    elif prop == "light/color-temperature":
        integer(value, 1700, 6500)
    else:
        raise ValueError()
    return config


def state_file(directory):
    check(directory.is_absolute() and directory.resolve(strict=True) == directory)
    m = directory.stat()
    check(stat.S_ISDIR(m.st_mode) and m.st_uid == os.geteuid() and not m.st_mode & 0o077)
    db = directory / "monitor.sqlite3"
    for suffix in ("", "-journal", "-wal", "-shm"):
        path = db.with_name(db.name + suffix)
        check(not path.is_symlink())
        if path.exists():
            st = path.stat()
            check(stat.S_ISREG(st.st_mode) and st.st_nlink == 1 and st.st_uid == os.geteuid()
                  and not st.st_mode & 0o077)
    return db


SCHEMA = """
CREATE TABLE IF NOT EXISTS seen(packet TEXT PRIMARY KEY, stamp INTEGER);
CREATE INDEX IF NOT EXISTS packet_times ON seen(stamp);
CREATE TABLE IF NOT EXISTS samples(device TEXT, attribute TEXT, value TEXT, stamp INTEGER, rssi INTEGER);
CREATE INDEX IF NOT EXISTS sample_times ON samples(stamp);
CREATE TABLE IF NOT EXISTS heard(device TEXT PRIMARY KEY, first INTEGER, last INTEGER, rssi INTEGER, quiet INTEGER);
CREATE TABLE IF NOT EXISTS signals(name TEXT PRIMARY KEY, high INTEGER, observed INTEGER, fired INTEGER);
CREATE TABLE IF NOT EXISTS events(stamp INTEGER, kind TEXT, subject TEXT);
CREATE TABLE IF NOT EXISTS binding(singleton INTEGER PRIMARY KEY CHECK (singleton = 1), digest TEXT);
CREATE TABLE IF NOT EXISTS pending(name TEXT PRIMARY KEY, stamp INTEGER);
"""


class Monitor:
    def __init__(self, db, devices, config, now):
        self.db = db
        self.devices = devices
        self.primed = set()
        self.cfg = policy(config, devices)
        self.quiet = self.cfg.get("quietSeconds", 3600) * 1000
        self.db.execute("PRAGMA synchronous=FULL")
        self.db.executescript(SCHEMA)
        bound = hashlib.sha256(json.dumps([devices, config], sort_keys=True).encode()).hexdigest()
        with db:
            db.execute("INSERT OR IGNORE INTO binding VALUES(1,?)", (bound,))
            check(db.execute("SELECT digest FROM binding").fetchone()[0] == bound)
            for label in devices:
                db.execute("INSERT OR IGNORE INTO heard VALUES(?,?,NULL,NULL,0)", (label, now))

    def notice(self, now, kind, alias):
        self.db.execute("INSERT INTO events VALUES(?,?,?)", (now, kind, alias))

    def tick(self, now):
        limit = self.cfg.get("maxSamples", 200000)
        since = now - self.cfg.get("retentionDays", 30) * DAY
        with self.db as db:
            for label, in db.execute("SELECT device FROM heard WHERE quiet=0 AND coalesce(last,first)<=?",
                                     (now - self.quiet,)).fetchall():
                db.execute("UPDATE heard SET quiet=1 WHERE device=?", (label,))
                self.notice(now, "no_recent_frames", label)
            for table, n in (("events", 4096), ("samples", limit)):
                db.execute(f"DELETE FROM {table} WHERE stamp<?", (since,))
                db.execute(f"DELETE FROM {table} WHERE rowid <= (SELECT rowid FROM {table} "
                           "ORDER BY rowid DESC LIMIT 1 OFFSET ?)", (n,))
            db.execute("DELETE FROM seen WHERE stamp<?", (now - DAY,))
            db.execute("DELETE FROM seen WHERE rowid <= (SELECT rowid FROM seen "
                       "ORDER BY rowid DESC LIMIT 1 OFFSET 250000)")

    def threshold(self, row, now, execute):
        triggers = []
        for rule in self.cfg.get("rules", []):
            if (row["device"], row["property"]) != (rule["device"], rule["property"]):
                continue
            ident, value, level = rule["id"], row["value"], rule["threshold"]
            high = {"gt": value > level, "lt": value < level, "eq": value == level}[rule["operator"]]
            prev = self.db.execute("SELECT high,observed,fired FROM signals WHERE name=?", (ident,)).fetchone()
            fired = prev[2] if prev else None
            # First observation and first frame after stream loss are baselines.
            if (high and prev and ident in self.primed and not prev[0] and 0 < now - prev[1] < self.quiet
                    and (fired is None or now - fired >= rule["cooldown"] * 1000)):
                fired = now
                self.notice(now, "threshold", ident)
                if execute and self.cfg.get("allowActions") and "scene" in rule:
                    if self.db.execute("INSERT OR IGNORE INTO pending VALUES(?,?)", (ident, now)).rowcount:
                        triggers.append(rule)
                    else:
                        self.notice(now, "unresolved_no_retry", ident)
            self.primed.add(ident)
            self.db.execute("INSERT OR REPLACE INTO signals VALUES(?,?,?,?)", (ident, int(high), now, fired))
        return triggers

    def radio_frame(self, label, payload, rssi, at, key, execute):
        model, address = self.devices[label]
        check(len(payload) in range(1, 256) and 0 <= millis() - at <= WINDOW)
        integer(rssi, -127, 20)
        fingerprint = hashlib.sha256(address.encode() + payload).hexdigest()
        if self.db.execute("SELECT 1 FROM seen WHERE packet=?", (fingerprint,)).fetchone():
            return []
        # The only input for a trigger is a freshly decoded authenticated packet.
        rows = radio.decode(label, model, address, key, payload, rssi, at)
        if not rows:
            return []
        items = radio.normalize({label: (model, address)}, rows, "listen", at)["items"]
        if not all(r["observedAt"] == at for r in items):
            return []
        with self.db as db:
            last, quiet = db.execute("SELECT last,quiet FROM heard WHERE device=?", (label,)).fetchone()
            if last is not None and at < last:
                return []
            db.execute("INSERT INTO seen VALUES(?,?)", (fingerprint, at))
            if quiet:
                self.notice(at, "frames_resumed", label)
            db.execute("UPDATE heard SET last=?,rssi=?,quiet=0 WHERE device=?", (at, rssi, label))
            triggers = []
            for item in items:
                db.execute("INSERT INTO samples VALUES(?,?,?,?,?)", (
                    label, item["property"], json.dumps(item["value"], allow_nan=False), at, rssi))
                triggers.extend(self.threshold(item, at, execute))
        return triggers

    def finish(self, rule, at, ok):
        with self.db as db:
            if ok:
                db.execute("DELETE FROM pending WHERE name=? AND stamp=?", (rule["id"], at))
            self.notice(at, "verified" if ok else "unconfirmed_no_retry", rule["id"])


def report(db, n):
    sensors = [dict(device=d, lastSeen=t, rssi=r, quiet=bool(q),
                    reception="never_heard" if t is None else "quiet" if q else "heard")
               for d, t, r, q in
               db.execute("SELECT device,last,rssi,quiet FROM heard ORDER BY device")]
    events = [dict(observedAt=t, kind=k, subject=d) for t, k, d in
              db.execute("SELECT * FROM events ORDER BY rowid DESC LIMIT ?", (n,))]
    samples = [dict(device=d, property=p, value=json.loads(v), observedAt=t, rssi=r) for d, p, v, t, r in
               db.execute("SELECT * FROM samples ORDER BY rowid DESC LIMIT ?", (n,))]
    pending = [r[0] for r in db.execute("SELECT name FROM pending ORDER BY name")]
    return {"source": "local_ble", "generatedAt": millis(), "sensors": sensors, "samples": samples,
            "events": events, "unconfirmed": pending, "readOnly": True}


def cli_json(cli, *args):
    env = dict(os.environ, MIJIA_STRICT_LOCAL="1")
    p = subprocess.run([str(cli), *args, "--json"], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                       stderr=subprocess.DEVNULL, check=True, timeout=20, env=env)
    return radio.parse(p.stdout)


def dispatch(args, monitor, rule, at, secrets):
    try:
        check(args.execute and monitor.cfg.get("allowActions") is True)
        check(radio.private(args.config) == monitor.cfg)
        check(radio.inventory(radio.private(args.policy)) == monitor.devices)
        check(radio.keys(radio.private(args.keys), monitor.devices) == secrets)
        check(0 <= millis() - at <= WINDOW)
        scene = allowed_scene(Path(rule["scene"]), rule["sha256"])
        status = cli_json(args.cli, "status")
        check(status.get("responsive") is True and status.get("hubKey") == monitor.cfg["hubKey"])
        with tempfile.TemporaryDirectory(dir=args.state) as tmp:
            file = Path(tmp) / "reviewed.json"
            file.write_text(json.dumps(scene), encoding="utf8")
            check(0 <= millis() - at <= WINDOW)
            res = cli_json(args.cli, "scene", "run", str(file), "--execute")
        return (res.get("localOnly") is True and res.get("complete") is True
                and res.get("execute") is True and len(res.get("receipts", [])) == 1
                and res["receipts"][0].get("complete") is True)
    except (ValueError, OSError, TypeError, KeyError, subprocess.SubprocessError):
        return False


async def observe(args, devices, secrets, monitor):
    from bleak import BleakScanner
    labels = {address: label for label, (_, address) in devices.items()}
    packets = asyncio.Queue(maxsize=512)
    loop = asyncio.get_running_loop()

    def enqueue(frame):
        if not packets.full():
            packets.put_nowait(frame)

    def receive(peer, ad):
        label = labels.get(peer.address.upper())
        data = ad.service_data.get(radio.FE95)
        if label and data and len(data) <= 255:
            loop.call_soon_threadsafe(enqueue, (label, bytes(data), ad.rssi, millis()))

    def process(frame):
        label, data, rssi, at = frame
        try:
            triggers = monitor.radio_frame(label, data, rssi, at, secrets[label], args.execute)
        except (KeyError, ValueError, IndexError, TypeError, ArithmeticError):
            return
        for rule in triggers:
            monitor.finish(rule, at, dispatch(args, monitor, rule, at, secrets))

    async with BleakScanner(detection_callback=receive, scanning_mode="passive",
                            bluez={"or_patterns": [(0, 0x16, b"\x95\xfe")]}):
        deadline = 0
        while True:
            if loop.time() >= deadline:
                if (policy(radio.private(args.config), devices) != monitor.cfg
                        or radio.inventory(radio.private(args.policy)) != devices
                        or radio.keys(radio.private(args.keys), devices) != secrets):
                    raise ValueError()
                monitor.tick(millis())
                deadline = loop.time() + 30
            try:
                frame = await asyncio.wait_for(packets.get(), timeout=1)
            except TimeoutError:
                continue
            await asyncio.to_thread(process, frame)


def run(args):
    check(os.name == "posix" and (args.status or sys.platform == "linux"))
    path = state_file(args.state)
    if args.status:
        check(not any((args.execute, args.cli, args.config, args.keys, args.policy)))
        with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
            return report(db, integer(args.limit, 1, 500))
    import fcntl
    check(args.policy and args.config and args.keys)
    devices = radio.inventory(radio.private(args.policy))
    secrets = radio.keys(radio.private(args.keys), devices)
    cfg = policy(radio.private(args.config), devices)
    if args.execute:
        check(cfg.get("allowActions") and args.cli and args.cli.is_absolute())
        check(args.cli.is_file() and args.cli.resolve() == args.cli and args.cli.name in ("mijia", "mijia-geek-mcp"))
        st = args.cli.stat()
        check(st.st_uid in (0, os.geteuid()) and not st.st_mode & 0o022)
        url = urlsplit(os.environ["OH_MY_SAGE_URL"])
        check(url.scheme in ("http", "https") and url.hostname in ("127.0.0.1", "::1")
              and not url.username and not url.password and not url.query and not url.fragment and url.path == "/mcp")
    with contextlib.ExitStack() as stack:
        lock = os.open(args.state, os.O_DIRECTORY | os.O_RDONLY | os.O_NOFOLLOW)
        stack.callback(os.close, lock)
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if not path.exists():
            fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
            os.close(fd)
        state_file(args.state)
        db = stack.enter_context(contextlib.closing(sqlite3.connect(path, check_same_thread=False)))
        monitor = Monitor(db, devices, cfg, millis())
        asyncio.run(observe(args, devices, secrets, monitor))


def main():
    os.umask(0o077)
    logging.disable(logging.CRITICAL)
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--status", action="store_true")
    mode.add_argument("--monitor", action="store_true")
    parser.add_argument("--limit", type=int, default=25)
    parser.add_argument("--execute", action="store_true")
    for key in ("state", "policy", "keys", "config", "cli"):
        parser.add_argument("--" + key, type=Path, required=key == "state")
    args = parser.parse_args()
    try:
        with open(os.devnull, "w") as sink, contextlib.redirect_stderr(sink), contextlib.redirect_stdout(sink):
            data = run(args)
        print(json.dumps(data, ensure_ascii=True, allow_nan=False))
        return 0
    except KeyboardInterrupt:
        return 0
    except Exception:
        print('{"source":"local_ble","error":"invalid_configuration_or_receiver_unavailable"}', file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
