# Local operation in 0.7

## Startup and failure isolation

The listener starts the native client, certificate timer, property consumer and optional VRF observer independently of automatic Geek Edition login. The native roster contains only model metadata and labels from the last verified hub. It lives in native-roster.json in the same private state volume. A successful Geek discovery must populate it first. Refreshes check the original identity and generation before publishing. The offline directory drops unknown, absent or mismatched devices, gets availability from current MIPS and uses only cached versioned model definitions. Rule writes cannot reach this directory. Enrolled native VRF reads and writes use their own parent, child list, grants and serialization. A paused automatic login or foreign hub blocks these paths.

Use `mijia offline DEVICE PROPERTY` to exercise the standby directory through the existing process. It does not test a power failure, kill the active session or isolate the host from the internet. `mijia status` continues to describe Geek Edition. A previously provisioned certificate must still be valid. Do not start another client with the same virtual identity.

## Issuers

The existing [paired provider](native-mips-discovery.md) continues to work. Check `mijia cert doctor` for renewalProvider, certificateExpiresAt, renewalWindowAt and renewalError. Times are Unix seconds. lastRenewalAt covers the current process. Local validation runs on startup and every six hours. No issuance is attempted until the last 72 hours. A renewed identity must validate before publication. Verify the connection, both subscription counts and a fresh reading after reload.

The optional direct provider requires a separately approved mainland Xiaomi application with explicit permission to sign central gateway requests. An ordinary login or a device-control scope alone does not establish this permission. No third-party application identity, secret, callback or grant is bundled. This path is tested with synthetic responses only. See [application access](https://iot.mi.com/new/doc/accesses/direct-access/other-platform-access/application-access) and [token rotation](https://dev.mi.com/xiaomihyperos/documentation/detail?pId=1516).

Keep the current issuer file in a private rollback directory. Only after approval, provision two files inside the existing private identity directory. Use host-local protected file input, mode 0600. Never pass secrets through CLI arguments or MCP.

* issuer.json has backend set to direct, hub_did, client_id, business_id, redirect_uri and certificate_url. Use the registered HTTPS callback, explicitly granted HTTPS endpoint, numeric client ID as a string and assigned business ID.
* oauth.json has matching client_id, client_secret, access_token, refresh_token and expires_at in Unix seconds from the application's approved initial OAuth flow. A refresh consumes its token once. A pending or lost refresh needs a new authorization. Do not restore an already spent refresh token.

Never copy HA account files. Switching providers is explicit. To roll back, restore the original paired issuer file and verify the next local check. The active leaf is retained if a new one fails verification. The cloud issuer and initial account consent are separate from local device traffic.

## Local history and diagnostics

With history enabled, numeric and boolean VRF samples share the bounded private SQLite store. VRF keys are bound to both the verified hub and child. An unchanged property receives at most one checkpoint per 30 minutes. The background observer normally checks every two minutes and skips a recent full observation. History does not infer power across gaps over 35 minutes. A room remaining at least two degrees above the cooling target without a one degree drop for an observed hour is a diagnostic hint. It does not establish equipment failure. Devices already offline at the first health check do not trigger a new outage. Event and property subscriptions have independent receipt counts and bounded queues.

Preserve the state volume, all camera and network settings and identity mounts. Add an optional read-only directory containing the [automation policy](automation.md). To revert, stop the new process, restore the earlier image and Compose files, and start one instance. Disable any new alert job before reverting to a version without health reports. No old rules, secrets or databases need removal.
