# Optional local event forwarding

Use this separate Python 3.10+ process only on the host running the authenticated local HTTP service. The normal server starts no forwarding processes. Enable [the local API and a dedicated scoped events grant](../../docs/access.md) first. Run `python -IB test_forward.py` from this directory for synthetic offline tests.

## Configure

Use private absolute paths and a dedicated service user. On Unix use directory mode 0700 and file mode 0600. The receiver is the only allowed destination, specified by one canonical private IPv4 address and one explicit port from 1024 to 65535. Use 127.0.0.1 whenever possible. RFC 1918 addresses are accepted on a trusted private segment. Delivery uses plain HTTP. The signature authenticates the payload but does not encrypt it. The source is always 127.0.0.1 and the bearer is used only for its GET. No DNS names, arbitrary URL paths, query credentials, redirects or HTTP proxies are supported.

```json
{
  "sourcePort": 3790,
  "receiver": "127.0.0.1",
  "receiverPort": 8090,
  "tokenFile": "/private/agents/relay.key",
  "signingKeyFile": "/private/relay/signing.key",
  "state": "/private/relay/state",
  "filters": {"property": "2/1"}
}
```

Use one independently generated 32-byte random signing key written as 64 lowercase hexadecimal characters in the private signing key file. Provision the same signing key on the receiver. Do not reuse an API credential. Optional filters follow the SSE API and only narrow the grant. Keep one state directory per configuration. A changed destination, filter, client name or path requires separate state.

## Run

`python -IB forward.py /private/relay/config.json` validates only. Add `--serve` for actual forwarding. The relay resumes the SSE connection after a network interruption using the last consumed opaque cursor and a bounded reconnect delay. It reloads the token on each new connection. Rejected credentials stop the relay. Revoke an unwanted grant on the issuer and stop the process.

The receiver must accept POSTs to `/mijia/events`. Check the HMAC-SHA256 lowercase hexadecimal signature in `X-Mijia-Signature` over the ASCII `X-Mijia-Time` Unix seconds, a literal dot, then the exact body bytes. Verify timestamps within a short window, compare signatures in constant time and deduplicate the body’s `id` before accepting. Return a 2xx response only after durable receipt.

The JSON body carries a batch id, gap flag and pseudonymous event items. It excludes names, room names, raw device IDs, readings, event arguments, credentials and the source cursor. Keep these private notifications informational. A gap requires independent verification of current state.

The relay records a pending checkpoint before each POST. A lost response, rejection or interrupted delivery stops further forwarding without a retry. To reconcile, compare the receiver's durable batch ID with the first 32 lowercase hex characters of SHA-256 over the ASCII cursor in the private checkpoint. After confirming delivery, an operator can set only `pending` to false while stopped. For an unresolved delivery retain the checkpoint for investigation and start a fresh state directory only when a known gap is acceptable. Never replay device commands from this feed.
