"""Optional in-process relay for an existing, authorized Xiaomi Home local session."""
import asyncio
from ipaddress import IPv4Address
import json
import math
from pathlib import Path
import re
import time

from aiohttp import web
from homeassistant.components.http import HomeAssistantView
from homeassistant.const import EVENT_HOMEASSISTANT_STOP
from homeassistant.helpers import device_registry, entity_registry

from .channel import Events, Pairing
from .source import Source

DOMAIN = "mijia_geek_reader"


def _config(path):
    if path.is_symlink() or not path.is_file() or path.stat().st_mode & 0o077 or path.stat().st_size > 131072:
        raise ValueError("Pairing must be a private regular file")
    data = json.loads(path.read_bytes())
    if any(not IPv4Address(data[k]).is_private for k in ("client_ip", "hub_ip")):
        raise ValueError("Private peer and gateway addresses required")
    return data


class Entities:
    """Join official, enabled property entities by device tag AND exact SIID/PIID."""

    def __init__(self, hass):
        self.hass = hass
        self.updated = None
        self.index = {}

    def _index(self):
        now = time.monotonic()
        if self.updated and now - self.updated < 30:
            return
        ids = {}
        for dev in device_registry.async_get(self.hass).devices.values():
            if dev.disabled_by:
                continue
            # Third-party integrations can use identifiers with other arities.
            tags = [item[1] for item in dev.identifiers
                    if isinstance(item, (list, tuple)) and len(item) == 2
                    and item[0] == "xiaomi_home" and isinstance(item[1], str)]
            if len(tags) == 1:
                ids[dev.id] = tags[0]
        index = {}
        for ent in entity_registry.async_get(self.hass).entities.values():
            if ent.platform != "xiaomi_home" or ent.disabled_by or ent.device_id not in ids:
                continue
            tag = ids[ent.device_id]
            if not isinstance(ent.unique_id, str):
                continue
            suffix = re.search(r"_p_(\d+)_(\d+)$", ent.unique_id)
            if suffix and f"_{tag}_" in ent.unique_id:
                by_key = index.setdefault(tag, {})
                key = tuple(map(int, suffix.groups()))
                by_key[key] = None if key in by_key else ent.entity_id
        self.index, self.updated = index, now

    def __call__(self, did, siid, piid):
        self._index()
        tag = "cn_" + re.sub(r"[^a-z0-9]+", "_", did.lower()).strip("_")
        entries = self.index.get(tag, {})
        if siid is None:
            return sum(bool(v) for v in entries.values())
        entity = entries.get((siid, piid))
        state = self.hass.states.get(entity) if entity else None
        if state is None or state.state in ("unavailable", "unknown", ""):
            return None
        value = state.state
        domain = entity.split(".")[0]
        if domain in ("switch", "binary_sensor", "light") and value in ("on", "off"):
            value = value == "on"
        elif domain in ("sensor", "number"):
            try:
                value = float(value)
                if not math.isfinite(value):
                    return None
                if value.is_integer():
                    value = int(value)
            except ValueError:
                pass
        # The timestamp is the HA state's update time, not a fresh sensor poll.
        return {"value": value, "observedAt": int(state.last_updated.timestamp() * 1000)}


class ReaderView(HomeAssistantView):
    url = "/api/mijia_geek_reader/v1"
    name = "api:mijia_geek_reader:v1"
    # Paired requests use independent authenticated encryption. No HA bearer
    # credentials are exported to the NAS. Ignore proxy-supplied client headers.
    requires_auth = False

    def __init__(self, hass, cfg):
        self.address = cfg["client_ip"]
        self.channel = Pairing(cfg["request_key"], cfg["reply_key"], cfg.get("control_key"))
        self.source = Source(hass, cfg["hub_ip"], str(cfg["hub_did"]), Entities(hass))
        if cfg.get("control_key"):
            self.source.enable_controls(cfg["controls"])
        self.vrf = None
        if cfg.get("vrf"):
            from .vrf import Vrf

            def entries():
                # Resolve only already loaded instances, also after an HA reload.
                import sys
                module = sys.modules.get("custom_components.xiaomi_miot.core.hass_entry")
                return module.HassEntry.ALL.values() if module else ()

            self.vrf = Vrf(hass, cfg["vrf"], entries)
        self.renewal = None
        if cfg.get("renewal"):
            from .renewal import Renewal
            keys = cfg["renewal"]
            if ({bytes.fromhex(keys[k]) for k in ("request_key", "reply_key")}
                    & {bytes.fromhex(cfg[k]) for k in ("request_key", "reply_key", "control_key") if cfg.get(k)}):
                raise ValueError("Renewal keys must be independent")
            self.issuer = Pairing(keys["request_key"], keys["reply_key"])
            self.renewal = Renewal(keys, self.source)
        self.events = Events(self.source)
        self.slots = asyncio.Semaphore(6)

    async def post(self, request):
        peer = request.transport.get_extra_info("peername") if request.transport else None
        if not peer or peer[0] != self.address or request.headers.get("Content-Encoding"):
            return web.Response(status=403)
        if request.content_length is None or not 28 <= request.content_length <= 32796:
            return web.Response(status=400)
        if self.slots.locked():
            return web.Response(status=429)
        async with self.slots:
            try:
                packet = await asyncio.wait_for(request.read(), 4)
                channel = self.channel
                try:
                    nonce, command = channel.open(packet)
                except Exception:
                    if not self.renewal:
                        raise
                    channel = self.issuer
                    nonce, command = channel.open(packet)
            except Exception:
                return web.Response(status=403)
            try:
                op = command["op"]
                if channel is not self.channel:
                    result = await self.renewal.handle(command)
                elif op == "routes":
                    result = self.source.routes()
                    result["subscriptions"] = len(self.events.registered)
                elif op == "read":
                    result = await self.source.read(command["items"], command.get("allowHa") is True)
                elif op == "vrf_read" and self.vrf is not None:
                    result = await self.vrf.read(command.get("did"))
                elif op == "control":
                    if str(command.get("did", "")).startswith("proxy."):
                        result = {"status": "rejected"}
                        if self.vrf is not None and self.source.permits(command):
                            result = await self.vrf.control(command)
                    else:
                        result = await self.source.control(command)
                elif op == "events":
                    cursor = command.get("cursor", "")
                    if not isinstance(cursor, str) or len(cursor) > 100:
                        raise ValueError("cursor")
                    result = self.events.page(cursor)
                else:
                    return web.Response(status=400)
                return web.Response(body=channel.seal(nonce, result),
                                    content_type="application/octet-stream",
                                    headers={"Cache-Control": "no-store"})
            except Exception:
                return web.Response(status=503)


async def async_setup(hass, config):
    path = Path(hass.config.path(".mijia_geek_reader.json"))
    cfg = await hass.async_add_executor_job(_config, path)
    view = ReaderView(hass, cfg)
    hass.http.register_view(view)

    async def close(_):
        view.events.close()

    hass.bus.async_listen_once(EVENT_HOMEASSISTANT_STOP, close)
    return True
