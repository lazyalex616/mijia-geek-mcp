#!/usr/bin/env python3
"""Scheduled, local-only maintenance for a trusted Docker service."""
import argparse
import contextlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import stat
import subprocess
import tempfile
import time

CLI = "/usr/local/bin/mijia-geek-mcp"
ROOT = "/var/lib/mijia-geek-mcp"
WORK = ROOT + "/jobs"
ARCHIVE = ROOT + "/rule-archive"
DOCKER = "/usr/bin/docker"
SENDER = "/usr/local/bin/homelab-notify"
BOOT = r'''
set -eu
umask 077
test "$(id -u)" = 1000
test "$OH_MY_SAGE_STATE_DIR" = /var/lib/mijia-geek-mcp
export OH_MY_SAGE_URL="http://127.0.0.1:$MCP_HTTP_PORT/mcp"
export OH_MY_SAGE_TOKEN="$MCP_AUTH_TOKEN"
export MIJIA_CHANGE_REASON=maintenance
exec /usr/local/bin/mijia-geek-mcp "$@"
'''


def atomic(path, v):
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, delete=False) as f:
        json.dump(v, f)
        f.flush()
        os.fsync(f.fileno())
    os.replace(f.name, path)


def read(path):
    if not path.exists():
        return {}
    meta = path.lstat()
    if not stat.S_ISREG(meta.st_mode) or meta.st_size > 65536 or meta.st_mode & 0o077:
        raise ValueError()
    return json.loads(path.read_bytes())


def private(path):
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_mode & 0o077 or info.st_uid != os.getuid():
        raise ValueError()


def database(path):
    f = path / "history.sqlite3"
    if not stat.S_ISREG(f.lstat().st_mode):
        raise ValueError()
    with contextlib.closing(sqlite3.connect(f.as_uri() + "?mode=ro", uri=True, timeout=5)) as db:
        db.execute("PRAGMA trusted_schema=OFF")
        db.execute("PRAGMA query_only=ON")
        if db.execute("pragma quick_check(1)").fetchone() != ("ok",):
            raise ValueError()
        db.execute("select seq from samples limit 1")
        db.execute("select seq from activity limit 1")
    return True


def run(argv, seconds=50):
    r = subprocess.run(argv, capture_output=True, timeout=seconds, check=True)
    if len(r.stdout) > 32 << 20:
        raise ValueError()
    return r.stdout


def local(cli, name, *args):
    return json.loads(cli(name, *args))


def runner(container, volume):
    if not re.fullmatch("[a-zA-Z0-9_.-]+", container) or not volume.is_absolute():
        raise ValueError()
    meta = json.loads(run([DOCKER, "inspect", "-f", "{{json .Mounts}}", container]))
    matches = [m for m in meta if m["Destination"] == ROOT and m["RW"]]
    if len(matches) != 1 or str(volume) != matches[0]["Source"]:
        raise ValueError()

    def cli(*args):
        return run([DOCKER, "exec", container, "sh", "-ec", BOOT, "maintenance", *args], 100)
    return cli


def refresh(cli, path, now, state):
    rows = local(cli, "bridge", "status", "--json")["bindings"]
    eligible = [v for v in rows if v["kind"] != "event" and v["ready"] is True]
    if not eligible or now < state.get("next", 0) or state.get("unconfirmed"):
        return
    # One read request per interval. An ambiguous dispatch stays blocked.
    i = state.get("rotation", 0) % len(eligible)
    row = eligible[i]
    if not re.fullmatch(r"[\w -]{1,128}", row["name"]) or row["name"].startswith("-"):
        raise ValueError()
    state.update(unconfirmed=True, next=now + 3600)
    atomic(path, state)
    r = local(cli, "bridge", "refresh", row["name"], "--execute", "--json")
    items = r["items"]
    if (r.get("complete") is not True or len(items) != 1 or items[0].get("op") != "refresh"
            or items[0].get("status") != "sampled" or items[0].get("name") != row["name"]):
        raise ValueError()
    state.update(unconfirmed=False, rotation=i + 1, lastSuccess=now)
    atomic(path, state)


def tick(args):
    from fcntl import LOCK_EX, LOCK_NB, flock
    os.umask(0o077)
    private(args.state)
    fd = os.open(args.state / "scheduler.lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "w"):
        flock(fd, LOCK_EX | LOCK_NB)
        cli = runner(args.container, args.volume)
        now = int(time.time())
        day = str((now + 28800) // 86400)
        probe = args.state / "probe.json"
        state = read(probe)
        info = {"at": now, "availableMiB": shutil.disk_usage(args.volume).free >> 20}
        info["lowSpace"] = info["availableMiB"] < 512
        info["expiring"] = len(local(cli, "access", "list", "--expiring", "7")["clients"])
        if args.dry_run:
            info["archiveHealthy"] = database(args.volume)
            validated = local(cli, "rules", "verify", ARCHIVE)
            info["verify"] = validated["complete"]
            info["damaged"] = validated["damaged"]
            return info
        if info["lowSpace"]:
            atomic(args.state / "last.json", info)
            return info
        try:
            if read(args.state / "daily.json").get("day") != day:
                info["archiveHealthy"] = database(args.volume)
                local(cli, "rules", "archive", ARCHIVE)
                v = local(cli, "rules", "verify", ARCHIVE)
                if v.get("complete") is not True or v.get("damaged") != 0:
                    raise ValueError()
                dest = WORK + "/check-" + day + ".json"
                if not (args.volume / "jobs" / Path(dest).name).exists():
                    local(cli, "rules", "checkup", "--days", "1", "--out", dest)
                atomic(args.state / "daily.json", {"day": day})
            info["archiveHealthy"] = True
            jobs = local(cli, "rules", "observe", "tick", WORK)
            info["observationErrors"] = len(jobs["failed"])
            info["observed"] = len(jobs["jobs"])
            notices = jobs["notices"]
            if notices and args.notify:
                # One fixed, private summary. No device or rule names in a message.
                body = f"共 {len(notices)} 个任务结束，存在差异 {sum(v['changed'] is True for v in notices)} 个，详情请通过本地助手复核。"
                run([SENDER, "-s", "mijia-health", "-c", "HomeLab", "-i", "fnos-ok",
                     "米家自动化观察结束", body], 25)
            if args.sample:
                info["meterChannels"] = local(cli, "energy", "sample")["recognized"]
            if args.refresh:
                refresh(cli, probe, now, state)
            info["readPending"] = bool(state.get("unconfirmed"))
            info["ok"] = not info["observationErrors"] and not info["readPending"]
        except Exception:
            info["ok"] = False
            info["readPending"] = bool(state.get("unconfirmed"))
            raise
        finally:
            atomic(args.state / "last.json", info)
        return info


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--container", required=True)
    parser.add_argument("--volume", type=Path, required=True)
    parser.add_argument("--state", type=Path, required=True)
    for mode in ("dry-run", "sample", "refresh", "notify"):
        parser.add_argument("--" + mode, action="store_true")
    try:
        print(json.dumps(tick(parser.parse_args())))
    except Exception as e:
        print(json.dumps({"ok": False, "error": type(e).__name__}))
        raise SystemExit(1) from None
