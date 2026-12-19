#!/usr/bin/env bash
# Loaded only by a child shell with an empty tool search path.
set -eu
[[ "$HOME" == "$MOCK_ROOT"/home && "$PATH" == "$MOCK_ROOT"/empty ]] || exit 90
readonly PATH HOME MOCK_ROOT MOCK_TARGET
record() { printf '%s\n' "$*" >> "$MOCK_ROOT/events"; }
uname() { printf '%s\n' "$MOCK_OS"; }
id() { [[ "$1" == -u ]] || exit 91; echo 1234; }
sleep() { :; }
node() { exit 92; }
ss() {
  echo 'State Recv-Q Send-Q Local Address:Port Peer Address:Port'
  if [[ "$MOCK_CASE" == busy ]]; then echo 'LISTEN 0 0 127.0.0.1:3791 0.0.0.0:*'; fi
}
lsof() { [[ "$MOCK_CASE" == busy ]]; }
curl() {
  [[ "$*" == "--noproxy * --max-time 2 -fsS http://127.0.0.1:3791/healthz" ]] || exit 93
  record 'health'
  if [[ "$MOCK_CASE" == unhealthy ]]; then echo '{"ok":false,"connected":false}'
  else echo '{"ok":true,"connected":false}'; fi
}
systemctl() {
  [[ "$1" == --user ]] || exit 94
  case "$2" in
    cat) [[ "$MOCK_CASE" == loaded ]] ;;
    is-active) [[ "$MOCK_CASE" != inactive ]] ;;
    disable) record "systemctl $*"; [[ "$MOCK_CASE" != stop-failed ]] ;;
    enable|start|restart|daemon-reload) record "systemctl $*" ;;
    *) exit 95 ;;
  esac
}
running=0
launchctl() {
  case "$1" in
    print)
      if [[ "$MOCK_CASE" == loaded || "$MOCK_CASE" == stop-failed || "$running" == 1 ]]; then
        echo 'state = running'
      else return 1; fi ;;
    bootout) record "launchctl $*"; [[ "$MOCK_CASE" != stop-failed ]] || return 1; running=0 ;;
    bootstrap) record "launchctl $*"; if [[ "$MOCK_CASE" != inactive ]]; then running=1; fi ;;
    *) exit 96 ;;
  esac
}
# Local read-only utilities are the only ordinary commands in this shell.
awk() { /usr/bin/awk "$@"; }
cat() { /usr/bin/cat "$@"; }
dirname() { /usr/bin/dirname "$@"; }
grep() { /usr/bin/grep "$@"; }
sed() { /usr/bin/sed "$@"; }
seq() { /usr/bin/seq "$@"; }
# File mutations are restricted to one test home. chmod is simulated on Git Bash.
mkdir() {
  [[ "$1" == -p ]] || exit 97
  shift
  for directory in "$@"; do
    [[ "$directory" == "$HOME"/* && "$directory" != */../* ]] || exit 97
  done
  /usr/bin/mkdir -p "$@"
}
chmod() { [[ "$*" == "600 $MOCK_TARGET" ]] || exit 98; record 'chmod 600'; }
rm() { [[ "$*" == "-f $MOCK_TARGET" ]] || exit 99; /usr/bin/rm -f "$MOCK_TARGET"; }
for name in systemctl launchctl curl ss lsof id uname sleep node mkdir chmod rm; do
  [[ "$(type -t "$name")" == function ]] || exit 100
done
record 'mocks ready'
