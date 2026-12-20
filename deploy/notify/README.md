# Optional NAS health notifications

Run `health.py` on the Linux host with Python 3.9+ and the host's existing
`homelab-notify` sender. The Rust service and image do not need Python or
any notification credentials. The script reads one `mijia health report --json`
report from standard input and exits. It never controls a device.

## Installation example

Use a dedicated private directory, a trusted script path and the same OS
user for every invocation. Configure the local CLI profile separately. Test
with a synthetic report first.

```sh
install -d -m 700 /var/lib/mijia-alerts
install -m 755 deploy/notify/health.py /usr/local/sbin/mijia-health.py
printf '{"at":%s000,"issues":[],"nativeHub":{"remainingSeconds":80000}}\n' "$(date +%s)" |
  python3 -I /usr/local/sbin/mijia-health.py --state-dir /var/lib/mijia-alerts --dry-run
```

Use the following pipeline once every five minutes with the host's scheduler.
Set an explicit `PATH` or supply absolute paths. Keep the pipe intact on
failure so a failed CLI command still supplies an empty input sample. Send
only stdout to the helper. A supervisor should log the exit status of each
command without dumping the raw report.

```sh
timeout 45s mijia health report --json |
  python3 -I /usr/local/sbin/mijia-health.py --state-dir /var/lib/mijia-alerts
```

Alternatively, keep `health.py` and `check.sh` together and schedule `bash /absolute/path/check.sh /absolute/path/mijia --state-dir /var/lib/mijia-alerts`. It feeds an empty CLI result to the helper on failure and reports both exit codes.

- `--sender /absolute/path` defaults to `/usr/local/bin/homelab-notify`.
  The helper uses the sender's configured site, source `mijia-health`,
  category `HomeLab` and icons `fnos-fail` / `fnos-ok`.
- `--dry-run` does not send or persist changes. `--test` alone sends one
  real, clearly labeled test through the local sender, without reading the
  report or changing alarm state. Use that mode only for an authorized test.
- `pushed` and `muted` are hub decisions. Neither proves phone delivery.
  Verify the sender labels and decision in the notification hub log.
  `failed` or `state-error` exits nonzero. Check the local client and state
  permissions before retrying. A failed request is never retried in the same
  invocation.

## Policy

The helper aggregates **issue categories**. It persists counters and
announcement state in a locked, private directory. Reports, readings, rooms,
account details and device IDs are excluded from stored and sent text.

Ordinary issues must appear in three consecutive samples. Recovery requires
two clear samples. A sample less than three minutes after the last processed
one is ignored and a gap over twelve minutes breaks the streak. A missing,
malformed, oversized or stale report counts as an unavailable health check.
Missing reports cannot clear previously reported device incidents.

The detailed report reads local battery percentages and checks the Geek
device list and enabled rules, excluding backups. A fresh value below 20%
counts as low. Missing values, failed probes, an empty battery selection
or incomplete coverage cannot clear this alert. Confirmed offline devices
count towards the offline category even after a service restart. The
notification can include the number of affected enabled rules, counting
each rule once across offline devices. A missing rule scan leaves that
impact unknown. An unavailable device list cannot clear a previous offline
alert. Counters track categories across samples, not individual devices.

Ordinary changes are grouped into one notification, at most once in fifteen
minutes. They are suppressed between 23:00 and 08:00 Asia/Shanghai. A
transient incident that cleared overnight is dropped. A certificate with at
most 24 hours left gets one immediate escalation even during quiet hours.
Central sender mutes still apply.

A local scheduler cannot detect its own failure or report a powered-off NAS.
Use an independent host monitor for that coverage.

## Offline verification

```sh
python3 -I -B deploy/notify/test_health.py -v
```

The test suite replaces the sender with a mock. The Linux-only filesystem
case uses a temporary directory. No live endpoints, phone or devices are
involved.
