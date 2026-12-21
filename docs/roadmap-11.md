# Local-first trials after 1.1

Design comparison with MijiaPilot at bb5ec6e. The following are research and acceptance criteria, not deployment claims.

| Milestone | Evidence from 1.1 | Next experiment |
| --- | --- | --- |
| 1.1.x | Presence, graph receipts and device changes use different clocks. Exact-port joins cannot prove the editor or actor. | Replay a consented week across a restart and dropped signal segment. Review candidate false positives against independent manual observations. |
| 1.2 | Meter channels and duty-cycle estimates are separate. The Apple bridge has an offline mapping step. | Pair one read-only sensor, verify reconnects and revoked access. Compare one measured watt channel against a known-unit counter for a day. Validate meter reset, standby and costs over a tariff boundary. |
| 1.3 | Native VRF has its own local route. Geek reads and authenticated MIPS sessions have different failure modes. | Exercise expired-certificate, disconnected issuer and WAN outage combinations using a disposable home. Verify fallback ages and no duplicate requests. Require approved independent certificate issuance before retiring the paired provider. |
| 1.4 | A locally reviewed baseline can support season-specific changes. | Compare season and weekday templates on held-out days, with separate counts for early shutoff, additional actions, time in manual hold and missing inputs. No automatic promotion based on a single score. |
| 1.5 | The local event interface exposes scoped metadata and reports cursor loss. | Trial a read-only MQTT or ESP32 relay, require per-source authorization and deduplicate concurrent receptions before comparing coverage. |

The reference app caches cloud scene IDs. It does not guarantee complete action exports. Expand import support only with redacted example payloads and tests for unsupported conditions. Keep device-specific keys local. A radio model code alone is not proof of ownership.
