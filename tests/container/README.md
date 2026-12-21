# Offline container recovery checks

Run the normal hosted workflow or use a disposable Ubuntu snapshot following
the checks in `rehearsal.py`. The script requires Python 3.11+ with SQLite
serialization support and a local Linux Docker daemon. It accepts immutable
image IDs in local mode. It never accepts a volume or existing container
name. All test containers use a read-only root, UID 1000, private synthetic
state and no external network.

The standard run retains the two clean replacement checks. Additional checks
cover the following cases.

1. Copy synthetic draft and pending records into a different labeled volume.
   Compare their bytes and permissions, append a fresh draft through MCP,
   kill the verified container with SIGKILL, start it and check both drafts
   and the pending record. The normal cleanup still requires a clean SIGTERM.
2. Place a broken SQLite image on the disconnected test volume. Verify its
   bytes survive restart. Restore a known good fixture to another fresh volume
   and verify its checksum, SQLite integrity and sample after restart. Python
   checks a read-only in-memory copy. An offline server has no authenticated
   gateway to query telemetry. Application-level failure handling is covered
   separately by the Rust archive tests.
3. Use a sealed one-graph backup with missing detached revisions. Require a
   failed offline `rules verify`, preview `rules repair`, apply its exact plan,
   compare the quarantined original and verify the rebuilt archive.
4. Limit a separate container's private shared-memory filesystem to 1 MiB.
   Check IPC isolation, memory filesystem type and size before writing a
   bounded 2 MiB filler. Confirm ENOSPC, reject a draft change, check that
   its previous bytes survived, release the filler and verify a successful
   edit. The persistent volume must be unaffected.

SIGKILL measures loss of the service process. Real power loss during a drive
flush, storage controller failure and live household automation require
separate evidence.

## Optional long run

From the snapshot's private `src` directory, use the matching local Linux
architecture and the full image ID. Replace the hours with 72 for three days.

```sh
python3 -I tests/container/rehearsal.py --local-isolated --arch amd64 \
  --image-id "$IMAGE_ID" --soak-hours 24
```

Only local isolated runs can enable this option. It samples Docker health,
process identity and RSS, runs a disconnected MCP status check, creates and
discards a synthetic draft, and checks pending bytes every five minutes.
Results include elapsed target hours, sample count and peak sampled RSS.
Samples cannot prove the absence of short outages or transient memory spikes.
The regular hosted run never waits 24 or 72 hours.
