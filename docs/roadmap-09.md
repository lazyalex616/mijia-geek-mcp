# Local-first research after 0.9.0

Design review against mijia-control / MijiaPilot at bb5ec6e. These experiments are outside 0.9.0. No accounts, home data or implementation files are imported.

| Candidate | Prior art and constraint | First measurable trial |
| --- | --- | --- |
| 0.9.1 local scenes | app/api/scenes.py and app/services/scene_service.py use the account API for listing and execution. Existing CLI scenes are local command plans. | Compare an explicitly exported scene with available local property and action capabilities. Generate a dry run with missing actions listed. Require readback for local writes. Keep cloud calls off. |
| 0.9.2 sensor history | app/ble/scanner.py and app/ble/parser.py separate reception and parsing. The current opt-in receiver can validate frames offline. | Confirm hardware reception, an authorized device mapping and timestamps. Exercise duplicates, clock skew and stale inputs with captured, consented frames. Keep BLE samples separate from hub data. Decide on a receiver only after coverage is measured. |
| 0.9.3 client grants | app/api/auth_jwt.py is designed for a web application. One shared bearer cannot distinguish two users of the same token. | Separate local credentials with read, preview and write scopes. Test revocation, token rotation and denied raw tool calls before migrating existing clients. |
| 0.9.4 energy | app/services/energy_poller.py approximates watts from rated power and brightness. Dimming and compressor duty cycles are not a calibrated power meter. | Confirm an online meter with measured watts or cumulative kWh, unit and reset semantics. Compare integrated values with the meter, flag gaps and avoid extrapolating appliance bills. |
| 0.9.5 optional accessories | app/homekit/mapper.py and app/homekit/bridge.py suggest a separate process. Existing camera controls enforce viewer and return guards. | Expose a single read-only test sensor on an isolated bridge. Verify reconnects and stale-state handling. Keep video, pairing and motor controls outside the general client. |

Certificate independence remains a separate workstream. A new issuer must be authorized for the relevant hub identity. Test renewal and expiry in isolation before changing the deployed provider. Local device operation and certificate issuance have different dependencies. A cloud application approval cannot be replaced by code or a BLE receiver.
