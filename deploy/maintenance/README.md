# Optional local scheduler

Run tick.py with Python 3.10+ on the Linux Docker host from a trusted timer. Keep the script and scheduler state private. The selected container must have its own CLI, a loopback HTTP endpoint and a protected state volume. The runner checks the exact volume source against the mounted path. Create a jobs directory at the root of the existing state volume with mode 0700 as its service owner. Use --container NAME --volume ABSOLUTE_DOCKER_VOLUME_MOUNTPOINT --state PRIVATE_HOST_DIRECTORY. Scheduler state and container storage are separate. Run --dry-run first. On the host the maintenance account must be authorized to run Docker and read the history file.

A normal invocation performs a daily SQLite quick check, daily rule archive and deep verification, private rule checkup, observation ticks and a seven-day client grant expiry check. It stops nonessential tasks below 512 MiB free. The checkup files contain private references. Retain and review them locally. Use rules prune separately for reviewed rule archive cleanup.

- --sample reads meter properties through the existing native hub.
- --refresh explicitly enables one authorized read request per hour across confirmed non-event bindings. It changes dedicated private Geek request variables and never sends a device command. Check and reconcile pending reads before retiring a blocked probe.json in the host state directory. No automatic reset, replay or alternate dispatch.
- --notify sends a fixed summary via the existing local sender only when a user-created observation task ends. No raw device information is sent. Delivery is best effort, with no resend after ambiguity.
- Pass --scheduled to the health notifier using the same protected host state directory to monitor the last.json heartbeat. Allow 17.5 minutes between successful runs. A paused timer cannot report its own failure.

Run one scheduler per installation at five-minute intervals. The timer must call the normal health notifier independently if maintenance fails. Use a private directory in the container for rules observe create, list, result and stop. A continuous observation initiated on a local workstation remains there unless the job is explicitly created on the NAS.
