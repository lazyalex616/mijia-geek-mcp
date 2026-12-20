# Network policy, issuer diagnostics and local VRF reads

These settings apply to the Rust gateway process. Existing installation opt-ins
for automatic login, devices, certificates and cameras are still required.
No setting here grants a device or account permission.

## Egress policy

Use one immutable policy per server process. The default preserves existing routes.
An unset or empty flag uses its default. Explicit values must be `0` or `1`.
Restart the server to apply a new policy, after securing a private rollback copy.

| Setting | Default | When disabled |
| --- | --- | --- |
| `MIJIA_ALLOW_LOGIN` | 1 | Block account-assisted Geek Edition login. A separate local manual login is still possible. |
| `MIJIA_ALLOW_MODELS` | 1 | Block public model downloads. Previously cached versioned definitions remain available. |
| `MIJIA_ALLOW_CERT` | 1 | Block direct signing, refresh and paired requests that would ask HA to contact the issuer. |
| `MIJIA_ALLOW_CAMERA` | 1 | Block the camera adapter's cloud calls, including its own login, authorization, visits and preset access. |
| `MIJIA_STRICT_LOCAL` | 0 | When enabled, override all four allowances. Restrict the Geek WebSocket endpoint to a private or loopback IP literal. |

Strict mode can interrupt account login, camera features, model discovery and certificate
renewal. A missing or expired local identity prevents MIPS use. The independent VRF route
does not need a current MIPS leaf. A hostname is not a private IP literal. Do not
enable strict mode on a live installation without a plan for authorization and renewal.
The Rust policy is not a firewall for separate tools, the device firmware, HA, a stream
relay, notification sender or other host processes.

`mijia network audit` shows per-purpose allowed flags, attempted and blocked requests
and timestamps in Unix seconds. A request is counted when admitted by the application,
including explicit authorization redirects. Counts do not prove delivery, issuer
acceptance, bytes transferred or Internet access by another process. A paired issuance
is counted as a cloud-dependent operation even if the local HA request fails before
reaching Xiaomi. No URLs, device names, account values or tokens enter the counters.
All counters reset on process restart.

## Certificate lifecycle

`mijia cert status` reports the in-process observer. `mijia cert doctor` additionally
revalidates the local identity and configured issuer. For a paired HA issuer it sends
only a bounded, encrypted `renew_status` request with the previously pinned public CSR
to the paired LAN address. It never sends a signing request. This remains available
under strict mode. A mismatch between the paired eligibility date and NAS leaf is
reported explicitly. For a direct issuer the check is offline only.

A prepared grant, a verified local registration or an aligned window does not prove
that the provider will issue a certificate. Verify the real renewal in its window.
On activation of a new certificate, check the bound connection, property and event
subscription acknowledgements, `postRenewalVerified` and a fresh device read. The
status flag verifies the active client and subscription receipts. It does not imply
that a particular device has sent an event.

The server checks locally on startup and every six hours, waking at the renewal
window if earlier. Warnings are upcoming (seven days), due (72 hours), critical
(24 hours) and expired. Only the last 72 hours and expired state allow signing.
During that window a temporarily unavailable issuer is rechecked after an hour,
or after 30 minutes on the direct path in the last day. A recovered local gateway
can advance a failed check after 15 minutes. No Internet reachability probes are
sent. Authorization failures require review. Repeating a consumed refresh token
is never allowed.

The private identity directory holds at most 16 recent renewal receipts in
`renewal-history.json`. Receipts have no effect on certificate acceptance.
The most recent success is restored for the same hub, public identity and exact
leaf only. Protect this file as part of the identity directory. Never restore a
spent OAuth refresh token from a backup.

## Preparing independent authorization

1. Obtain app-specific Xiaomi permission to sign requests for the central gateway.
   A normal Xiaomi account, public device-control scope or another application's
   login does not establish this permission.
2. On the NAS, with the same private identity directory and trusted hub environment,
   run `mijia-geek-mcp enroll direct-guide`. It reports only readiness and field
   names. It cannot display a grant, switch the active provider or make requests.
3. Only with independent approval, provision `issuer.direct.json` and `oauth.json`
   privately with the fields documented in [0.7](native-07.md) and repeat the
   guide. Do not pass credentials through the shell, logs, MCP or Git.
4. Keep the paired issuer active until the direct grant is approved. An operator
   can then explicitly replace `issuer.json` with the validated candidate using
   the normal protected file process. Retain the old pairing for rollback.
   Confirm the next scheduled check and actual renewal. The adapter never changes
   provider on an error. Publishing an old pairing after rollback requires
   verifying its eligibility date and exact public CSR again.

## VRF counters

When native VRF is configured, the audit includes aggregate `vrf` counters.
An exact concurrent read may join an in-progress read. New reads never use
completed results. The adapter drops the shared entry before a write. A failed
read can retry once within the original batch deadline, using a fresh UDP socket
after a transport failure. Other children get their initial reads before a retry.
Invalid replies, partial properties and control operations are not replayed.
The write preflight, single dispatch and independent readback remain separate.
