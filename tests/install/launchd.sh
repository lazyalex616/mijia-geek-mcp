#!/usr/bin/env bash
# Only on a disposable hosted Mac. Keep the service disconnected and loopback-only.
set -euo pipefail
[[ "$(uname -s)" == Darwin && "${GITHUB_ACTIONS:-}" == true &&
   "${RUNNER_ENVIRONMENT:-}" == github-hosted &&
   "${GITHUB_REPOSITORY:-}" == lazyalex616/mijia-geek-mcp &&
   "${GITHUB_REF:-}" == refs/heads/refactor/remove-web ]] || exit 1
unset GATEWAY_URL MIJIA_LIVE_GATEWAY MIJIA_TRUSTED_HUB_DID
dir=$(mktemp -d "$RUNNER_TEMP/mijia launch.XXXXXXXX")
name="mijia-check-$GITHUB_RUN_ID-$GITHUB_RUN_ATTEMPT"
label="com.oh-my-sage.$name"
plist="$HOME/Library/LaunchAgents/$label.plist"
job="gui/$(id -u)/$label"
exe="$dir/mijia-geek-mcp"
cp target/unpacked/mijia-geek-mcp "$exe"
[[ ! -e "$plist" && ! -L "$plist" ]]
launchctl print "gui/$(id -u)" >/dev/null
export MCP_AUTH_TOKEN
MCP_AUTH_TOKEN=$(openssl rand -hex 24)
args=(--native "$exe" --name "$name" --port 43892)
cleanup() {
  if [[ -e "$plist" ]]; then bash deploy/install-local.sh "${args[@]}" --uninstall; fi
  rm -f "$exe" "$dir/output"
  rmdir "$dir"
}
trap cleanup EXIT
bash deploy/install-local.sh "${args[@]}" > "$dir/output"
if grep -Fq "$MCP_AUTH_TOKEN" "$dir/output"; then exit 1; fi
rm "$dir/output"
plutil -lint "$plist"
[[ "$(stat -f %Lp "$plist")" == 600 ]]
[[ "$(/usr/libexec/PlistBuddy -c 'Print :RunAtLoad' "$plist")" == true ]]
[[ "$(/usr/libexec/PlistBuddy -c 'Print :ProgramArguments:0' "$plist")" == "$exe" ]]
launchctl print "$job" | grep 'state = running' >/dev/null
OH_MY_SAGE_TOKEN="$MCP_AUTH_TOKEN" OH_MY_SAGE_URL=http://127.0.0.1:43892/mcp \
  "$exe" rules call mijia_status | grep -F '"connected":false'
bash deploy/install-local.sh "${args[@]}" --uninstall
[[ ! -e "$plist" ]]
if launchctl print "$job" >/dev/null 2>&1; then exit 1; fi
echo "PASS launchd RunAtLoad, packaged path, redaction, status and uninstall"
