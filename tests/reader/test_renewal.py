"""No real accounts, files, credentials, certificate endpoints or LAN access."""
import hashlib
import importlib.util
from pathlib import Path
from types import SimpleNamespace as Obj
import unittest
from unittest.mock import AsyncMock, patch

SRC = Path(__file__).resolve().parents[2] / "deploy/home_assistant/custom_components/mijia_geek_reader"
spec = importlib.util.spec_from_file_location("local_renewal", SRC / "renewal.py")
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class TestRenewal(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.req = {"op": "renew", "time": 1, "csr": "fixture-csr"}
        self.http = Obj(get_central_cert_async=AsyncMock(return_value="fixture-pem"))
        self.client = Obj(miot_http=self.http)
        self.binding = (self.client, "fixture", object())
        self.source = Obj(binding=lambda: self.binding)
        self.clock = 1800000000
        self.conf = dict(csr_sha256=hashlib.sha256(self.req["csr"].encode()).hexdigest(),
                         expires_at=self.clock+module.MARGIN)
        self.issuer = module.Renewal(self.conf, self.source)

    async def test_early_and_status_never_issue(self):
        with patch.object(module.time, "time", return_value=self.clock-1):
            self.assertEqual(await self.issuer.handle(self.req), {"error":"not_due"})
            result = await self.issuer.handle({**self.req, "op": "renew_status"})
            self.assertTrue(result["bound"])
            self.assertFalse(result["due"])
        self.http.get_central_cert_async.assert_not_awaited()

    async def test_mismatch_and_extra_properties_cannot_issue(self):
        for kw in [{"csr":"another"}, {"op":"control"}, {"url":"unused"}, {"csr":None}]:
            self.assertEqual((await self.issuer.handle({**self.req, **kw}))["error"],
                             "unauthorized_request")
        self.binding = None
        self.assertEqual((await self.issuer.handle(self.req))["error"], "no_bound_integration")
        self.http.get_central_cert_async.assert_not_awaited()

    async def test_valid_due_csr_and_cached_reply(self):
        fake = Obj(not_valid_after_utc=Obj(timestamp=lambda: self.clock+20*86400))
        with patch.object(module.time, "time", return_value=self.clock), \
                patch.object(module.x509, "load_pem_x509_certificate", return_value=fake):
            for _ in range(2):
                self.assertEqual(await self.issuer.handle(self.req), {"cert_pem": "fixture-pem"})
            self.assertFalse((await self.issuer.handle({**self.req,"op":"renew_status"}))["due"])
        self.http.get_central_cert_async.assert_awaited_once_with(self.req["csr"])

    async def test_issuer_error_is_bounded(self):
        self.http.get_central_cert_async.side_effect = ValueError("not exposed")
        with patch.object(module.time, "time", return_value=self.clock):
            self.assertEqual(await self.issuer.handle(self.req), {"error":"issuer_unavailable"})
            self.assertEqual(await self.issuer.handle(self.req), {"error":"backoff"})
        self.http.get_central_cert_async.assert_awaited_once()
