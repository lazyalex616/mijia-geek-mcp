#!/usr/bin/env bash
# Run with Git Bash --noprofile --norc. No launchd, systemd or network access.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)
mkdir -p work
scratch=$(cd work && pwd -P)
root=$(mktemp -d "$scratch/mijia-install.XXXXXXXX")
cleanup() {
  [[ "$root" == "$scratch"/mijia-install.???????? && -d "$root" && ! -L "$root" ]] || exit 101
  rm -rf -- "$root"
}
trap cleanup EXIT
home="$root/home"
mkdir -p "$root/empty" "$root/app & 50% cash" "$home" "$root/legacy app/deploy"
cp "$here/../../deploy/install-local.sh" "$root/legacy app/deploy/"
native="$root/app & 50% cash/mijia-geek-mcp"
printf '#!/bin/sh\nexit 103\n' > "$native"
chmod +x "$native"
[[ -x "$native" ]]
token='fixture-only&<test>'
label=com.oh-my-sage.test-service
events="$root/events"
output="$root/output"
fail() { echo "FAIL $platform - $*" >&2; exit 1; }
contains() { grep -Fq -- "$2" "$1" || fail "expected $2"; }
no_changes() {
  if grep -Eq '^(systemctl|launchctl|chmod|health)' "$events"; then fail 'unexpected service change'; fi
}
run_case() {
  local mode=$1 expected=$2 result=ok
  shift 2
  : > "$events"
  # No inherited credentials, shell profiles or real commands in the child PATH.
  /usr/bin/env -i PATH="$root/empty" HOME="$home" USER=fixture \
    MOCK_ROOT="$root" MOCK_OS="$platform" MOCK_CASE="$mode" MOCK_TARGET="$target" \
    BASH_ENV="$here/mock-tools.sh" MCP_AUTH_TOKEN="$token" \
    /usr/bin/bash --noprofile --norc "$root/legacy app/deploy/install-local.sh" \
    --name test-service --port 3791 "$@" > "$output" 2>&1 || result=error
  contains "$events" 'mocks ready'
  if grep -Fq 'fixture-only' "$output"; then fail 'token leaked'; fi
  [[ "$result" == "$expected" ]] || fail "case $mode expected $expected, got $result"
}
for platform in Linux Darwin; do
  if [[ "$platform" == Darwin ]]; then
    target="$home/Library/LaunchAgents/$label.plist"
    other="$home/Library/LaunchAgents/com.oh-my-sage.alternate.plist"
  else
    target="$home/.config/systemd/user/test-service.service"
    other="$home/.config/systemd/user/alternate.service"
  fi
  run_case inspect ok --native "$native" --inspect
  contains "$output" "Program: $native"
  contains "$output" 'Endpoint: http://127.0.0.1:3791/mcp'
  [[ ! -e "$target" ]] || fail 'inspection created a service file'
  no_changes
  run_case busy error --native "$native"
  contains "$output" 'already in use'
  no_changes
  run_case loaded error --native "$native"
  no_changes
  mkdir -p "$(dirname "$target")"
  echo '/previous/dist/mcp/mcp/cli.js' > "$other"
  run_case previous error --native "$native"
  contains "$output" 'Another managed service'
  no_changes
  rm -f "$other"
  echo "PASS $platform inspection, occupied port, loaded job and second service"
  run_case install ok --native "$native"
  contains "$events" 'chmod 600'
  contains "$events" 'health'
  contains "$output" 'Bearer <access-token>'
  contains "$output" '"mijia-geek"'
  if [[ "$platform" == Darwin ]]; then
    contains "$events" "launchctl bootstrap gui/1234 $target"
    contains "$target" "<key>Label</key><string>$label</string>"
    contains "$target" '<key>RunAtLoad</key><true/>'
    contains "$target" '<key>KeepAlive</key><true/>'
    contains "$target" '<key>MCP_HTTP_HOST</key><string>127.0.0.1</string>'
    contains "$target" 'app &amp; 50% cash/mijia-geek-mcp</string><string>--http</string>'
    contains "$target" 'fixture-only&amp;&lt;test&gt;'
  else
    contains "$events" 'systemctl --user start test-service.service'
    contains "$target" 'Restart=on-failure'
    contains "$target" 'Environment=MCP_HTTP_HOST=127.0.0.1'
    contains "$target" 'app & 50%% cash/mijia-geek-mcp" --http'
    contains "$target" "$token"
  fi
  cp "$target" "$root/original"
  run_case same error --native "$native"
  no_changes
  run_case path error --native "$root/other/mijia-geek-mcp" --uninstall
  no_changes
  cmp "$target" "$root/original"
  if [[ "$platform" == Darwin ]]; then
    sed 's|<string>--http</string>|<string>--other</string>|' "$root/original" > "$target"
  else
    sed 's/^ExecStart=/# ExecStart=/' "$root/original" > "$target"
  fi
  run_case altered error --native "$native" --uninstall
  no_changes
  cp "$root/original" "$target"
  run_case stop-failed error --native "$native" --uninstall
  contains "$output" 'Configuration retained'
  cmp "$target" "$root/original"
  run_case uninstall ok --native "$native" --uninstall
  [[ ! -e "$target" ]] || fail 'owned file was not removed'
  if [[ "$platform" == Darwin ]]; then
    contains "$events" "launchctl bootout gui/1234/$label"
  else
    contains "$events" 'systemctl --user disable --now test-service.service'
  fi
  run_case absent ok --native "$native" --uninstall
  no_changes
  echo "PASS $platform service arguments, redaction, ownership and uninstall"
  for fault in inactive unhealthy; do
    run_case "$fault" error --native "$native"
    contains "$events" 'health'
    [[ ! -e "$target" ]] || fail 'failed fresh install left its file'
  done
  run_case loaded error
  no_changes
  contains "$output" 'already'
  echo "PASS $platform inactive service and bad health rollback, existing job retained"
  for script in cli.js index.js; do
    old="$root/legacy app/dist/mcp/mcp/$script"
    if [[ "$platform" == Darwin ]]; then
      printf '  <key>Label</key><string>%s</string>\n  <array><string>/usr/bin/node</string><string>%s</string><string>--http</string></array>\n' "$label" "$old" > "$target"
    else
      printf 'Description=oh-my-sage MCP Server (HTTP, 127.0.0.1)\nExecStart="/usr/bin/node" "%s" --http\n' "$old" > "$target"
    fi
    cp "$target" "$root/legacy"
    sed 's|legacy app/dist|other app/dist|' "$root/legacy" > "$target"
    run_case foreign error --uninstall
    no_changes
    cp "$root/legacy" "$target"
    run_case legacy ok --uninstall
    [[ ! -e "$target" ]] || fail 'legacy file was not removed'
  done
  echo "PASS $platform legacy cli.js and index.js identities"
done
