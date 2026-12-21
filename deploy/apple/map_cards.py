#!/usr/bin/env python3
"""Prepare an offline, reviewable Apple Home configuration from saved device cards."""
import argparse
from collections import Counter
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import sys


spec = importlib.util.spec_from_file_location("local_hap", Path(__file__).with_name("bridge.py"))
hap = importlib.util.module_from_spec(spec)
spec.loader.exec_module(hap)
check = hap.check

UNITS = {"illuminance": ("lux", "lx"), "temperature": ("celsius", "°C"), "humidity": ("percentage", "%")}
NUMERIC = {"int8", "int16", "int32", "uint8", "uint16", "uint32", "float"}
DISPLAY = {"bathLight": "照明", "bathHeating": "暖风", "bathBlower": "吹风", "bathVentilation": "换气",
           "speakerMute": "静音", "petQuiet": "免打扰", "temperature": "温度", "humidity": "湿度",
           "illuminance": "照度", "occupancy": "有人", "motion": "移动", "contact": "门窗"}
# Only explicit, unambiguous enumerations establish the active direction.
LABELS = {
    "occupancy": ({"has one", "有人"}, {"no one", "无人"}),
    "motion": ({"motion detected", "有移动"}, {"no motion", "无移动"}),
    "contact": ({"open", "opened", "打开"}, {"closed", "关闭"}),
}


def address(prop):
    pair = prop["port"]
    check(isinstance(pair, list) and len(pair) == 2
          and all(type(v) is int and 1 <= v < 1_000_000_000 for v in pair))
    return f"{pair[0]}/{pair[1]}"


def binary_mapping(kind, prop):
    options = prop.get("values")
    if not isinstance(options, list) or len(options) != 2:
        return None
    values = {}
    for element in options:
        label = element.get("description")
        if not hap.text(label) or type(element.get("value")) not in (bool, int):
            return None
        for key, valid in zip(("active", "inactive"), LABELS[kind]):
            if label.casefold() in valid:
                values[key] = element["value"]
    if (len(values) != 2 or type(values["active"]) is not type(values["inactive"])
            or values["active"] == values["inactive"]):
        return None
    return values


def candidate(card, prop):
    if prop.get("readable") is not True or not hap.text(prop.get("service")):
        return None
    for kind, (_, _, _, expected) in hap.PORTS.items():
        if not expected or prop.get("name") != expected:
            continue
        if not hap.category_matches(kind, card["model"], card["category"]):
            continue
        extra = {}
        if kind in UNITS:
            if prop.get("type") not in NUMERIC or prop.get("unit") not in UNITS[kind]:
                continue
        elif kind in LABELS:
            extra = binary_mapping(kind, prop)
            if not extra:
                continue
        elif prop.get("type") != "bool" or prop["service"] not in hap.services(kind):
            continue
        if card["model"] == hap.BATH and kind not in hap.SPECIAL:
            continue
        port = address(prop)
        name = f"{card['device'][:30]} {DISPLAY.get(kind, kind)} {port}"
        row = dict(name=name, did=card["did"], model=card["model"], kind=kind, port=port,
                   service=prop["service"], **extra)
        if kind == "light":
            # Do not attach the same dimmer to two power controls.
            powers = [p for p in card["properties"] if p.get("service") == "light"
                      and p.get("name") == "on" and p["port"][0] == prop["port"][0]]
            if len(powers) != 1:
                continue
            for field, (key, model_name, units) in hap.LIGHT_FIELDS.items():
                matches = [p for p in card["properties"] if p.get("name") == model_name
                           and p.get("service") == "light" and p.get("readable") is True
                           and p["port"][0] == prop["port"][0]]
                if len(matches) != 1:
                    continue
                channel, = matches
                limits = channel.get("range")
                if (channel.get("unit") not in units or channel.get("type") not in NUMERIC - {"float"}
                        or not isinstance(limits, dict) or not limits.keys() >= {"min", "max", "step"}):
                    continue
                try:
                    hap.bounds(field, limits)
                except ValueError:
                    continue
                row[key] = {k: limits[k] for k in ("min", "max", "step")}
                row[key]["port"] = address(channel)
        return row
    return None


def plan(config, cards, retired=()):
    """Keep existing grants and IDs intact. Every newly generated row defaults to read-only."""
    check(not config.keys() - {"hubKey", "bindings", "cli", "address", "port", "state"})
    check(re.fullmatch("[0-9a-f]{64}", config["hubKey"]))
    previous = config.get("bindings", [])
    check(isinstance(previous, list))
    reserved = {1, 7, *retired}
    reserved.update(hap.bind(previous) if previous else {})
    occupied = set()
    models = {}
    for old in previous:
        if "did" not in old:
            continue
        models[old["did"]] = old["model"]
        occupied.add((old["did"], old["port"]))
        for key, _, _ in hap.LIGHT_FIELDS.values():
            if key in old:
                occupied.add((old["did"], old[key]["port"]))
    seen, additions = set(), []
    for item in cards:
        # Older card exports have no DID. Require an explicit wrapper.
        if "card" in item:
            source = item["card"]
            check(item.keys() == {"did", "card"} and source.get("did", item["did"]) == item["did"])
            item = dict(source, did=item["did"])
        check(item["readOnly"] is True and item.get("truncated") is not True)
        check(item.get("hubKey", config["hubKey"]) == config["hubKey"])
        did = item["did"]
        check(re.fullmatch(r"[0-9A-Za-z_.:-]{1,128}", did) and did not in seen)
        check(all(hap.text(item[k]) for k in ("device", "category", "model")))
        check(models.get(did, item["model"]) == item["model"])
        seen.add(did)
        if item.get("online") is not True:
            continue
        props = item["properties"]
        check(isinstance(props, list) and len(props) <= 1024)
        check(len({address(p) for p in props}) == len(props))
        for prop in props:
            if (did, address(prop)) in occupied:
                continue
            row = candidate(item, prop)
            if row:
                additions.append(row)
    check(len(additions) + len(previous) <= 64)
    for row in sorted(additions, key=lambda r: (r["did"], r["port"])):
        identity = [config["hubKey"], row["did"], row["model"], row["port"], row["kind"]]
        seed = hashlib.sha256(json.dumps(identity).encode()).digest()
        aid = 2 + int.from_bytes(seed[:4], "big") % 65534
        check(len(reserved) < 65534)
        while aid in reserved:
            aid = 2 if aid == 65535 else aid + 1
        reserved.add(aid)
        row["aid"] = aid
    merged = previous + sorted(additions, key=lambda r: r["aid"])
    if merged:
        hap.bind(merged)
    return dict(config, bindings=merged), {"added": len(additions), "preserved": len(previous),
            "byKind": dict(Counter(row["kind"] for row in additions)), "newWrites": 0}


def propose(base, sources, output):
    config = hap.load_private(base)
    retired = set()
    if "state" in config:
        state = Path(config["state"])
        check(state.is_absolute())
        if state.exists() or state.is_symlink():
            hap.private_dir(state)
            path = state / "channels.json"
            if path.exists() or path.is_symlink():
                manifest = hap.load_private(path)
                check(manifest["hub"] == config["hubKey"])
                for row in config.get("bindings", []):
                    pinned = manifest["channels"].get(str(row["aid"]))
                    check(pinned is None or pinned == hap.channel_id(row))
                retired.update(int(k) for k in manifest["channels"])
    check(1 <= len(sources) <= 128)
    merged, summary = plan(config, (hap.load_private(p) for p in sources), retired)
    summary["saved"] = False
    if output is not None and summary["added"]:
        check(output.is_absolute())
        hap.private_dir(output.parent)
        data = json.dumps(merged, indent=2, ensure_ascii=False).encode("utf8")
        check(len(data) <= 65536)
        with open(output, "xb", opener=lambda path, flags: os.open(path, flags, 0o600)) as f:
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
        summary["saved"] = True
    return summary


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("cards", nargs="+", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    try:
        print(json.dumps(propose(args.base, args.cards, args.out)))
        return 0
    except Exception:
        print("Mapping refused. Check private files, identities, channel uniqueness and output path.",
              file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
