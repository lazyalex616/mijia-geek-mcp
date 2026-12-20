"""Count inbound TCP payload bytes for the configured cameras only.

One collector calls poll() every 0.5–1 s. A snapshot is cumulative within a
continuous sampling epoch; an omitted camera must never be read as zero.
No process names, payloads, elevated access or persistent storage are needed.
"""

import ipaddress
import re
import subprocess
import time

_PRIVATE = tuple(ipaddress.IPv4Network(n) for n in
                 ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"))
_MAX_GAP = 2.0
_TIMEOUT = 0.45
# A conservative upper bound on a *new* flow, not a cap on observed deltas.
_MAX_BIRTH_RATE = 64 * 1024 * 1024
_HEADER = re.compile(
    r"^[ \t]*(?:tcp[ \t]+)?(?:([A-Z][A-Z0-9-]*)[ \t]+)?"
    r"[0-9]+[ \t]+[0-9]+[ \t]+(\S+)[ \t]+(\S+)", re.M)
_COOKIE = re.compile(r"(?<!\S)sk:([0-9a-fA-F]{1,16})(?=\s|$)")
_COUNT = re.compile(r"(?<!\S)bytes_received:([0-9]{1,20})(?=\s|$)")


def _endpoint(raw):
    host, _, port = raw.rpartition(":")
    if not re.fullmatch(r"[0-9]{1,5}", port) or not 0 < int(port) <= 65535:
        raise ValueError("invalid socket port")
    ip = ipaddress.ip_address(host.removeprefix("[").removesuffix("]"))
    if isinstance(ip, ipaddress.IPv6Address):
        ip = ip.ipv4_mapped or ip
    return str(ip), int(port)


def _parse(text, ips):
    # With 'state established' ss normally omits the state column. A record
    # starts at the queue columns, not at a match on the TCP detail line.
    headers = list(_HEADER.finditer(text))
    if text.strip() and (not headers or text[:headers[0].start()].strip()):
        raise ValueError("unexpected socket table")
    rows = {ip: {} for ip in ips}
    for i, header in enumerate(headers):
        state, local, remote = header.groups()
        if state not in (None, "ESTAB", "ESTABLISHED"):
            continue
        ip, port = _endpoint(remote)
        if ip not in rows:
            continue
        stop = headers[i + 1].start() if i + 1 < len(headers) else len(text)
        info = text[header.end():stop]
        cookies = _COOKIE.findall(info)
        counts = _COUNT.findall(info)
        if len(cookies) > 1 or len(cookies) != info.count("sk:"):
            del rows[ip]
            continue
        if (not counts and "bytes_received:" not in info and "rtt:" in info
                and "data_segs_in:" not in info):
            # Linux elides zero-valued counters before the first payload.
            counts = ["0"]
        elif len(counts) != 1 or info.count("bytes_received:") != 1:
            del rows[ip]
            continue
        cookie = int(cookies[0], 16) if cookies else 0
        key = (_endpoint(local), port, cookie)
        count = int(counts[0])
        if count >= 2**64 or key in rows[ip]:
            del rows[ip]
            continue
        rows[ip][key] = count
    return rows


class NasBytes:
    def __init__(self, ips: list[str]):
        if not isinstance(ips, list) or not 1 <= len(ips) <= 3:
            raise ValueError("expected one to three private camera addresses")
        for ip in ips:
            if not isinstance(ip, str) or not any(ipaddress.IPv4Address(ip) in n for n in _PRIVATE):
                raise ValueError("invalid camera address")
        if len(set(ips)) != len(ips):
            raise ValueError("duplicate camera address")
        self._ips = tuple(ips)
        self._cmd = ("/usr/bin/ss", "-nHtie", "state", "established",
                     "( " + " or ".join("dst " + ip for ip in self._ips) + " )")
        self._clear()

    def _clear(self):
        self._at = None
        self._previous = {}
        self._totals = {}

    def poll(self) -> bool:
        start = time.monotonic()
        try:
            result = subprocess.run(
                self._cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL, env={"LC_ALL": "C"}, encoding="ascii",
                check=True, timeout=_TIMEOUT)
            rows = _parse(result.stdout, self._ips)
            now = time.monotonic()
            if not 0 <= now - start <= _TIMEOUT:
                raise TimeoutError
        except (OSError, ValueError, subprocess.SubprocessError):
            self._clear()
            return False

        elapsed = now - self._at if self._at is not None else None
        if elapsed is not None and not 0 < elapsed <= _MAX_GAP:
            self._clear()
        totals = {}
        for ip, current in rows.items():
            previous = self._previous.get(ip)
            if previous is None:
                continue
            total = self._totals.get(ip, 0)
            for key, value in current.items():
                if key in previous:
                    if value < previous[key]:
                        # Same lifetime with a lower count: rebase the camera.
                        break
                    total += value - previous[key]
                elif key[2]:
                    # A fresh kernel socket cookie after a complete, recent
                    # enumeration means this socket was born inside the gap.
                    # SMB may already have sent a large initial burst.
                    if value > _MAX_BIRTH_RATE * elapsed:
                        break
                    total += value
                # Without a cookie the first count is only a baseline.
            else:
                totals[ip] = total
        self._at, self._previous, self._totals = now, rows, totals
        return len(rows) == len(self._ips)

    def snapshot(self) -> dict[str, int]:
        if self._at is None or not 0 <= time.monotonic() - self._at <= _MAX_GAP:
            return {}
        return self._totals.copy()
