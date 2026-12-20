# Post-1.0 research

Continued design comparison with mijia-control / MijiaPilot at bb5ec6e. These are candidate experiments. Shipping a local adapter is distinct from demonstrating that a particular household has compatible hardware.

| Trial | Current evidence and limit | Next acceptance check |
| --- | --- | --- |
| 1.0.x reliability | The journal is bounded. A local history row does not prove the hub received every event. A saved batch is a series of writes. | Rehearse disk-full, abrupt restarts, overlapping archives and an interrupted undo in disposable containers. Compare coverage, duplicates and recovery time. Preserve ambiguous writes until a fresh graph resolves them. |
| 1.1 scene and sensor interoperability | The reference scene service uses a cloud account. 1.0 accepts a limited exported action format. Its BLE scanner inspired a separate local receiver. | Build a redacted corpus of actual export variants and retain rejected conditions. Match room, home and units before conversion. Compare an authorized BLE sensor against the hub side by side for a day, tracking clock offsets and missed frames. |
| 1.2 energy and accessory validation | Reference energy polling can infer watts from device settings. A measured channel has different semantics. The optional accessory bridge needs independent pairing. | Compare one known-unit cumulative meter with short-interval watts and a reference reading over 24 hours. Measure missing intervals and check a counter reset. Pair one read-only accessory and test hub reconnects and stale-state recovery before enabling writes. |
| 1.3 independent recovery | Native MIPS and VRF commands run locally. A valid independent issuer is a separate dependency. A Geek card must still be provisioned and verified. | Test a staged certificate rollover with an approved issuer and rollback in an isolated instance. Rehearse expiry, WAN outage and recovery with a non-actuating Geek read. Do not retire the prior issuer until both paths are proven. |

Keep the per-home client boundary and the compact MCP catalog. Do not migrate cloud passwords, account-wide write endpoints, billing estimates based on nominal wattage or public camera relay defaults.
