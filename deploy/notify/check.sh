#!/usr/bin/env bash
# Supply a trusted absolute path to the CLI. The invoking service owns its
# existing credentials and environment. Capture neither output nor tokens.
set -u -o pipefail
if [[ $# -lt 1 || $1 != /* ]]; then
    printf '%s\n' 'usage: check.sh /absolute/path/to/mijia [health.py options]' >&2
    exit 2
fi
cli=$1
shift
here=$(cd -- "$(dirname -- "$0")" && pwd -P) || exit 2
timeout 45s "$cli" health report --json 2>/dev/null |
    python3 -I "$here/health.py" "$@"
status=("${PIPESTATUS[@]}")
if (( status[0] || status[1] )); then
    printf 'health sample exited %s, notification helper exited %s\n' "${status[0]}" "${status[1]}" >&2
    exit 1
fi
