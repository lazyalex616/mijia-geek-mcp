#!/usr/bin/env python3
"""Run once per local health sample. This helper never opens a network socket.

Only verified offline counts, metering fault codes and bridge drift counts can
raise their respective alarms. Missing evidence never clears an active alarm.
"""
import argparse
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import time


# Only these short codes are ever persisted. No strings from a report are
# copied into the notification, the process arguments or the log.
LABELS = {
    "unreadable": "无法读取健康检查",
    "certificate": "中枢证书续签异常",
    "cert_week": "中枢证书七天内到期，请检查续签条件",
    "cert_due": "中枢证书已进入最后三天的续签期",
    "quality": "设备通信质量或运行异常",
    "hub_offline": "中枢连接异常",
    "subscriptions": "设备订阅异常",
    "vrf_unavailable": "空调读数不可用",
    "vrf_fault": "空调故障信号",
    "temperature_stale": "温度数据过期",
    "cooling_weak": "制冷效果需核对",
    "device_offline": "设备持续离线",
    "meter_fault": "可拔插计量设备报告故障码",
    "bridge_drift": "极客版桥接配置与已验证绑定不一致",
    "low_battery": "设备电量低于 20%",
    "chatter": "设备连续快速开关，请检查重复触发和相反动作",
    "archive": "历史记录异常",
    "storage_space": "历史卷可用空间不足",
    "maintenance": "后台观察或备份检查异常",
    "grants_due": "本地客户端授权即将到期",
    "automation": "本地自动化异常",
    "other": "其他检查异常",
}
MAX_BYTES = 256 * 1024
STATE = "health.json"
TEST = ("米家通知测试", "已提交一条健康检查测试通知，未执行设备操作。", "fnos-ok")


def count(value):
    # In particular, neither JSON booleans nor user-provided text are counts.
    return type(value) is int and 0 <= value <= 100000


def evidence(report, codes):
    """Extract bounded counts. Positive evidence can survive incomplete coverage."""
    # A generic issue code cannot distinguish removable devices, incomplete
    # probes or a stale bridge. Require the detailed local evidence below.
    verified = {"device_offline", "meter_fault", "bridge_drift"}
    codes.difference_update(verified)
    unknown = verified | {"chatter"}
    notes = {}
    drift = report.get("bridgeProblems")
    if count(drift):
        if drift:
            codes.add("bridge_drift")
            notes["bridge_drift"] = f"检测到 {drift} 处桥接绑定异常"
        elif report.get("geekConnected") is not False and "hub_offline" not in codes:
            unknown.discard("bridge_drift")

    meters = report.get("metering")
    if isinstance(meters, list) and meters:
        faults = 0
        all_clear = True
        for row in meters:
            if not isinstance(row, dict):
                all_clear = False
                continue
            status, fault = row.get("status"), row.get("fault")
            if status == "fault" and type(fault) is int and 0 < fault <= 0xffffffff:
                faults += 1
            # Zero watts or an unplugged device alone cannot clear a fault.
            if (status not in ("loaded", "off", "no_measured_load")
                    or type(fault) is not int or fault != 0):
                all_clear = False
        if faults:
            codes.add("meter_fault")
            notes["meter_fault"] = f"检测到 {faults} 台计量设备报告故障码"
        elif all_clear and "hub_offline" not in codes:
            unknown.discard("meter_fault")
    activity = report.get("activity")
    if isinstance(activity, dict) and count(activity.get("rapidSwitches")):
        if activity["rapidSwitches"]:
            codes.add("chatter")
        if (activity.get("complete") is True and report.get("geekConnected") is True
                and "hub_offline" not in codes):
            unknown.discard("chatter")
    battery = report.get("battery")
    unknown.add("low_battery")
    if isinstance(battery, dict) and battery.get("belowPercent") == 20:
        expected, observed, low = (battery.get(k) for k in ("expected", "observed", "low"))
        if all(map(count, (expected, observed, low))) and low <= observed <= expected:
            if low:
                codes.add("low_battery")
                notes["low_battery"] = f"检测到 {low} 台低电量设备"
            if (expected == observed and observed > 0 and battery.get("complete") is True
                    and "hub_offline" not in codes):
                unknown.discard("low_battery")

    offline = report.get("offline")
    if isinstance(offline, dict):
        n = offline.get("count")
        if count(n):
            if n:
                codes.add("device_offline")
                affected = offline.get("affectedEnabledRules")
                text = f"检测到 {n} 台设备离线"
                if count(affected) and (affected or offline.get("rulesComplete") is True):
                    prefix = "" if offline.get("rulesComplete") is True else "至少"
                    text += f"，涉及{prefix} {affected} 条已启用规则"
                notes["device_offline"] = text
            if (offline.get("complete") is True and "hub_offline" not in codes
                    and report.get("geekConnected") is True):
                unknown.discard("device_offline")
                if not n and any(count(offline.get(k)) and offline[k] for k in ("hubOnly", "removable")):
                    notes["offline_excluded"] = "按当前分类，部分设备不再计入离线故障"
    if "hub_offline" in codes or report.get("thermometers", []) is None:
        unknown.add("temperature_stale")
    if "vrf_unavailable" in codes or not report.get("vrf"):
        unknown.update(("vrf_fault", "cooling_weak"))
    return unknown - codes, notes


def sample(raw, now):
    """Return issue codes, escalation flag, unknown categories and safe notes."""
    try:
        if not raw or len(raw) > MAX_BYTES:
            raise ValueError()
        report = json.loads(raw.decode("utf-8"))
        if not isinstance(report, dict):
            raise ValueError()
        codes = report["issues"]
        at = report["at"]
        if (type(at) is not int or abs(now - at // 1000) > 300
                or not isinstance(codes, list) or not all(isinstance(c, str) for c in codes)):
            raise ValueError()
        result = {c if c in LABELS and c != "unreadable" else "other" for c in codes}
        scheduler = report.get("scheduler")
        if isinstance(scheduler, dict):
            if scheduler.get("lowSpace") is True:
                result.add("storage_space")
            if scheduler.get("ok") is not True:
                result.add("maintenance")
            if count(scheduler.get("expiring")) and scheduler["expiring"]:
                result.add("grants_due")
        hub = report.get("nativeHub")
        remaining = hub.get("remainingSeconds") if isinstance(hub, dict) else None
        urgent = type(remaining) is int and 0 <= remaining <= 86400
        if isinstance(hub, dict) and hub.get("certificateWarning") in ("upcoming", "due", "critical", "expired"):
            result.add("cert_week")
            if hub.get("certificateWarning") != "upcoming":
                result.add("cert_due")
        if urgent:
            result.add("certificate")
        unknown, notes = evidence(report, result)
        if not isinstance(scheduler, dict):
            unknown.update({"storage_space", "maintenance", "grants_due"} - result)
        else:
            if type(scheduler.get("lowSpace")) is not bool:
                unknown.update({"storage_space"} - result)
            if not count(scheduler.get("expiring")):
                unknown.update({"grants_due"} - result)
        if type(remaining) is not int:
            unknown.update({"certificate", "cert_week", "cert_due"} - result)
        return result, urgent, unknown, notes
    except (KeyError, ValueError, RecursionError):
        return {"unreadable"}, False, set(), {}


def issues(raw, now):
    return sample(raw, now)[:2]


def empty():
    return {"version": 1, "at": 0, "lastPush": 0, "streaks": {}, "reported": [], "escalated": False}


def advance(state, current, urgent, now, unknown=(), notes=None):
    """Calculate one tick. Commit success only after the local sender accepts."""
    prior = set(state["reported"])
    elapsed = now - state["at"]
    if 0 <= elapsed < 180 and not (urgent and not state["escalated"]):
        return None
    streaks = state["streaks"]
    if elapsed < 0 or elapsed > 720:
        streaks.clear()
    state["at"] = now
    for code in LABELS:
        # No data cannot prove an existing alarm recovered.
        if code in unknown or ("unreadable" in current and code != "unreadable"):
            streaks.pop(code, None)
            continue
        previous = streaks.get(code, 0)
        if code in current:
            streaks[code] = min(3, max(0, previous) + 1)
        elif code in prior:
            streaks[code] = max(-2, min(0, previous) - 1)
        else:
            streaks.pop(code, None)

    if urgent and not state["escalated"]:
        return (("米家中枢证书到期提醒", "有效期剩余不超过一天，请检查授权和续签状态。", "fnos-fail"),
                prior | {"certificate"}, True)
    hour = (now // 3600 + 8) % 24
    if not 8 <= hour < 23 or 0 <= now - state["lastPush"] < 900:
        return None

    new = {code for code, n in streaks.items() if n >= 3} - prior
    recovered = {code for code in prior if streaks.get(code, 0) <= -2}
    if not new and not recovered:
        return None
    reported = (prior | new) - recovered
    body = []
    if new:
        shown = new - ({"cert_week"} if "cert_due" in new else set())
        body.append("、".join(LABELS[k] for k in LABELS if k in shown))
        if notes:
            body.extend(notes[k] for k in LABELS if k in shown and k in notes)
    excluded = "device_offline" in recovered and notes and "offline_excluded" in notes
    if recovered:
        body.append("已解除的告警 " + "、".join(LABELS[k] for k in LABELS if k in recovered))
        if excluded:
            body.append(notes["offline_excluded"])
    if reported:
        body.append(f"仍有 {len(reported)} 类告警，详见本地健康检查")
    title = "米家健康检查异常" if new else "米家健康检查恢复" if not reported else "米家部分告警解除"
    if excluded and not new and not reported:
        title = "米家离线告警解除" if recovered == {"device_offline"} else "米家健康告警解除"
    if new and new <= {"cert_week", "cert_due"} and not recovered:
        title = "米家中枢续签提醒"
    icon = "fnos-fail" if reported else "fnos-ok"
    return ((title, "。".join(body) + "。", icon), reported, state["escalated"] and "certificate" in reported)


def send(sender, notice):
    title, body, icon = notice
    try:
        result = subprocess.run(
            [str(sender), "-s", "mijia-health", "-c", "HomeLab", "-i", icon, title, body],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            timeout=25, check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        return "failed"
    if result.returncode == 0:
        if result.stdout.strip() == b"200 pushed":
            return "pushed"
        if result.stdout.strip() == b"200 muted":
            return "muted"
    return "failed"


def tick(state, raw, now, sender, dry_run=False):
    current, urgent, unknown, notes = sample(raw, now)
    action = advance(state, current, urgent, now, unknown, notes)
    if not action:
        return "quiet"
    if dry_run:
        return "would-notify"
    notice, reported, escalated = action
    result = send(sender, notice)
    if result in ("pushed", "muted"):
        state.update(reported=sorted(reported), escalated=escalated, lastPush=now)
    return result


def load_state(path):
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except FileNotFoundError:
        return empty()
    with os.fdopen(fd, "rb") as f:
        st = os.fstat(f.fileno())
        if (not stat.S_ISREG(st.st_mode) or st.st_uid != os.geteuid()
                or st.st_mode & 0o077 or st.st_nlink != 1 or st.st_size > 8192):
            raise ValueError()
        data = json.loads(f.read(8193))
    if (not isinstance(data, dict) or set(data) != set(empty()) or data["version"] != 1
            or not isinstance(data["reported"], list) or not set(data["reported"]) <= LABELS.keys()
            or not isinstance(data["streaks"], dict) or not data["streaks"].keys() <= LABELS.keys()
            or any(type(n) is not int or not -2 <= n <= 3 for n in data["streaks"].values())
            or type(data["escalated"]) is not bool
            or any(type(data[k]) is not int or data[k] < 0 for k in ("at", "lastPush"))):
        raise ValueError()
    return data


def persist(directory, data):
    with tempfile.NamedTemporaryFile(dir=directory, delete=False) as f:
        name = Path(f.name)
        try:
            f.write(json.dumps(data, sort_keys=True).encode("ascii"))
            f.flush()
            os.fsync(f.fileno())
            os.replace(name, directory / STATE)
        finally:
            name.unlink(missing_ok=True)


def process(directory, sender, raw, dry_run):
    import fcntl  # Linux deployment. Policy tests also run on Windows.

    if not dry_run:
        directory.mkdir(mode=0o700, exist_ok=True)
    elif not directory.exists():
        return tick(empty(), raw, int(time.time()), sender, True)
    lock = os.open(directory, os.O_DIRECTORY | os.O_NOFOLLOW | os.O_RDONLY)
    try:
        st = os.fstat(lock)
        if st.st_uid != os.geteuid() or st.st_mode & 0o077:
            raise ValueError()
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        data = load_state(directory / STATE)
        result = tick(data, raw, int(time.time()), sender, dry_run)
        if not dry_run:
            persist(directory, data)
            os.fsync(lock)
        return result
    finally:
        os.close(lock)


def scheduled_report(raw, checkpoint, now):
    """Only a current checkpoint can establish that a previous warning cleared."""
    try:
        service = json.loads(raw.decode("utf-8"))
        if not isinstance(service, dict):
            return raw
    except (ValueError, RecursionError):
        return raw
    service["scheduler"] = {"ok": False}
    try:
        if checkpoint.is_file() and not checkpoint.is_symlink() and checkpoint.stat().st_size <= 4096:
            ready = json.loads(checkpoint.read_bytes())
            if (isinstance(ready, dict) and type(ready.get("at")) is int
                    and 0 <= now - ready["at"] < 1050):
                service["scheduler"] = ready
    except (OSError, ValueError, RecursionError):
        pass
    return json.dumps(service, separators=(",", ":"), ensure_ascii=False).encode("utf-8", "backslashreplace")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--state-dir", type=Path)
    parser.add_argument("--sender", type=Path, default=Path("/usr/local/bin/homelab-notify"))
    parser.add_argument("--test", action="store_true", help="Send one synthetic notification only")
    parser.add_argument("--scheduled", action="store_true",help="Check local maintenance heartbeat")
    parser.add_argument("--dry-run", action="store_true", help="No state writes and no sender call")
    args = parser.parse_args()
    if not args.sender.is_absolute() or not args.test and (
            args.state_dir is None or not args.state_dir.is_absolute()):
        parser.error("provide an absolute state directory and sender path")
    try:
        if args.test:
            result = "would-notify" if args.dry_run else send(args.sender, TEST)
        else:
            raw = sys.stdin.buffer.read(MAX_BYTES + 1)
            if args.scheduled and len(raw) <= MAX_BYTES:
                raw = scheduled_report(raw, args.state_dir / "last.json", int(time.time()))
            result = process(args.state_dir, args.sender, raw, args.dry_run)
    except (OSError, ValueError, TypeError, RecursionError, ImportError):
        result = "state-error"
    print(result)
    return 1 if result in ("failed", "state-error") else 0


if __name__ == "__main__":
    sys.exit(main())
