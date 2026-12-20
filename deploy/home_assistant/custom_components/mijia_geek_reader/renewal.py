"""Optional issuer for a single pre-approved companion's public CSR.

The signing key never leaves the companion. The already authorized HA
integration performs issuance; the NAS cannot select an account, URL or CSR.
"""
import asyncio
import hashlib
import hmac
import re
import time

from cryptography import x509

MARGIN = 3 * 86400


class Renewal:
    def __init__(self, conf, source):
        self._digest = conf["csr_sha256"]
        self._earliest = conf["expires_at"] - MARGIN
        if (not re.fullmatch("[0-9a-f]{64}", self._digest)
                or type(self._earliest) is not int or self._earliest < 1):
            raise ValueError("Invalid renewal pin")
        self._source = source
        self._next_attempt = 0
        self._issued = None
        self._lock = asyncio.Lock()

    async def handle(self, cmd):
        if (set(cmd) != {"op", "csr", "time"}
                or cmd["op"] not in ("renew_status", "renew")
                or not isinstance(cmd["csr"], str) or len(cmd["csr"]) > 2048
                or not hmac.compare_digest(self._digest, hashlib.sha256(cmd["csr"].encode()).hexdigest())):
            return {"error": "unauthorized_request"}
        async with self._lock:
            binding = self._source.binding()
            if not binding:
                return {"error": "no_bound_integration"}
            now = int(time.time())
            if cmd["op"] == "renew_status":
                return {"bound": True, "eligibleAt": self._earliest, "due": now >= self._earliest}
            if now < self._earliest:
                # Re-deliver an already issued response after a lost receipt.
                return self._issued or {"error": "not_due"}
            if now < self._next_attempt:
                return {"error": "backoff"}
            self._next_attempt = now + 3600
            try:
                client = binding[0]
                async with asyncio.timeout(11):
                    pem = await client.miot_http.get_central_cert_async(cmd["csr"])
                leaf = x509.load_pem_x509_certificate(pem.encode())
                expires = int(leaf.not_valid_after_utc.timestamp())
                current = self._source.binding()
                if (expires <= self._earliest + MARGIN or not current
                        or current[0] is not client or current[1] != binding[1]):
                    return {"error": "invalid_issuance"}
                # The companion independently validates the chain, subject,
                # key binding, validity and monotonic expiry before installation.
                self._issued = {"cert_pem": pem}
                self._earliest = expires - MARGIN
                return self._issued
            except Exception:
                return {"error": "issuer_unavailable"}
