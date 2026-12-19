#!/usr/bin/env bash
# 将 mijia-geek（原 oh-my-sage）MCP Server 安装为本机常驻服务（HTTP 模式，仅监听 127.0.0.1）
#   macOS: launchd LaunchAgent（登录时启动，退出后自动重启）
#   Linux: systemd --user 服务（Restart=on-failure）
#
# 用法（npm install -g oh-my-sage-mcp 后运行包里的这个脚本，或在仓库根目录先 npm run build:mcp）：
#   bash "$(npm root -g)/oh-my-sage-mcp/deploy/install-local.sh" [-g http://<网关 IP>] [-p 端口] [-n 服务名]
#   从环境变量 MCP_AUTH_TOKEN 读取访问密码，避免在命令行中填写。
#   --native /absolute/path/to/mijia-geek-mcp [--inspect] | -u, --uninstall
set -euo pipefail

GATEWAY_URL="${GATEWAY_URL:-}"
PORT=3790
TOKEN="${MCP_AUTH_TOKEN:-}"
NAME="oh-my-sage-mcp"
UNINSTALL=0
NATIVE=""
INSPECT=0

while [ $# -gt 0 ]; do
  case "$1" in
    -g|--gateway) GATEWAY_URL="$2"; shift 2 ;;
    -p|--port) PORT="$2"; shift 2 ;;
    -t|--token) TOKEN="$2"; shift 2 ;;
    -n|--name) NAME="$2"; shift 2 ;;
    --native) NATIVE="${2:?missing native path}"; shift 2 ;;
    --inspect) INSPECT=1; shift ;;
    -u|--uninstall) UNINSTALL=1; shift ;;
    -h|--help) sed -n '2,8p' "$0"; exit 0 ;;
    *) echo "未知参数: $1" >&2; exit 1 ;;
  esac
done

if ! [[ "$PORT" =~ ^[0-9]{1,5}$ ]] || ((10#$PORT < 1 || 10#$PORT > 65535)); then
  echo '端口必须在 1-65535 范围内' >&2
  exit 1
fi
PORT=$((10#$PORT))
[[ "$NAME" =~ ^[A-Za-z0-9][A-Za-z0-9_.-]{0,75}$ ]] || { echo 'Invalid service name' >&2; exit 1; }
for value in "$GATEWAY_URL" "$TOKEN" "$NATIVE" "$HOME"; do
  [[ "$value" != *$'\r'* && "$value" != *$'\n'* ]] || { echo 'Invalid multiline configuration' >&2; exit 1; }
done

REPO="$(cd "$(dirname "$0")/.." && pwd)"
ENTRY="$REPO/dist/mcp/mcp/cli.js"
if [ -n "$NATIVE" ]; then
  [[ "$NATIVE" = /*/mijia-geek-mcp ]] || { echo 'Expected absolute native executable path' >&2; exit 1; }
  ENTRY="$NATIVE"
  REPO="$(dirname "$ENTRY")"
fi
OS="$(uname -s)"
LABEL="com.oh-my-sage.$NAME"
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
UNIT="$HOME/.config/systemd/user/$NAME.service"
xml() { printf '%s' "$1" | sed -e 's/\&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g'; }
unit_value() { printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/%/%%/g'; }
unit_arg() { unit_value "$1" | sed 's/\$/$$/g'; }
if [ "$INSPECT" = 1 ]; then
  printf 'Program: %s\nService: %s\nEndpoint: http://127.0.0.1:%s/mcp\n' "$ENTRY" "$NAME" "$PORT"
  # 服务进程不继承当前 shell 的 OH_MY_SAGE_STATE_DIR / XDG_STATE_HOME，unit 和 plist 也不设置它们
  printf 'State: %s (service default)\n' "$HOME/.local/state/oh-my-sage"
  echo 'OH_MY_SAGE_STATE_DIR or XDG_STATE_HOME set in this shell is not passed to the service.'
  echo 'A service switch requires a fresh gateway login. No service was changed.'
  exit 0
fi
TARGET="$UNIT"
if [ "$OS" = Darwin ]; then TARGET="$PLIST"; fi
if [ -L "$TARGET" ]; then echo 'Refusing symlinked service file' >&2; exit 1; fi
if [ -e "$TARGET" ]; then
  # 路径出现在注释、工作目录或环境变量中，不能证明是本脚本注册的服务。
  if [ "$OS" = Darwin ]; then
    grep -Fxq "  <key>Label</key><string>$LABEL</string>" "$TARGET" || { echo 'Service label differs; no changes made.' >&2; exit 1; }
    ACTUAL="$(grep -E '^[[:space:]]*<array>' "$TARGET" || true)"
  else
    ACTUAL="$(grep -E '^[[:space:]]*ExecStart[[:space:]]*=' "$TARGET" || true)"
  fi
  if [ -n "$NATIVE" ]; then
    if [ "$UNINSTALL" != 1 ]; then
      echo 'Existing installation requires an explicit cutover.' >&2; exit 1
    fi
    if [ "$OS" = Darwin ]; then
      EXPECTED="  <array><!-- mijia-geek-mcp native --><string>$(xml "$ENTRY")</string><string>--http</string></array>"
    else
      grep -Fxq 'Description=mijia-geek-mcp native (HTTP, 127.0.0.1)' "$TARGET" || { echo 'A different service owns this name.' >&2; exit 1; }
      EXPECTED="ExecStart=\"$(unit_arg "$ENTRY")\" --http"
    fi
    [ "$ACTUAL" = "$EXPECTED" ] || { echo 'Executable path or arguments differ; no changes made.' >&2; exit 1; }
  # npm 0.1.0-0.1.6 安装的服务指向 index.js，仍属于本脚本管理；重新安装时改写为 cli.js
  else
    OWNED=0
    for path in "$ENTRY" "$REPO/dist/mcp/mcp/index.js"; do
      if [ "$OS" = Darwin ]; then
        if [[ "$ACTUAL" == '  <array><string>/'*"/node</string><string>$(xml "$path")</string><string>--http</string></array>" ]]; then OWNED=1; fi
      elif grep -Fxq 'Description=oh-my-sage MCP Server (HTTP, 127.0.0.1)' "$TARGET" &&
           [[ "$ACTUAL" == 'ExecStart="/'*"/node\" \"$(unit_arg "$path")\" --http" ]]; then OWNED=1
      fi
    done
    [ "$OWNED" = 1 ] || { echo 'A different service owns this name.' >&2; exit 1; }
  fi
elif [ "$UNINSTALL" = 1 ]; then
  echo 'No matching managed service. No files removed.'; exit 0
else
  if [ "$OS" = Darwin ]; then
    if launchctl print "gui/$(id -u)/$LABEL" >/dev/null 2>&1; then echo 'Service is already loaded' >&2; exit 1; fi
  elif systemctl --user cat "$NAME.service" >/dev/null 2>&1; then echo 'Service already exists' >&2; exit 1; fi
fi

# 列出本脚本管理的其他服务（不含本次目标）。参数 native 只列 native 服务，any 列出全部
other_services() {
  local file
  if [ "$OS" = Darwin ]; then
    for file in "$HOME"/Library/LaunchAgents/com.oh-my-sage.*.plist; do
      if [ ! -e "$file" ] || [ "$file" = "$TARGET" ]; then continue; fi
      if [ "$1" = any ] || grep -Fq 'mijia-geek-mcp native' "$file"; then printf '%s\n' "$file"; fi
    done
  else
    for file in "$HOME"/.config/systemd/user/*.service; do
      if [ ! -e "$file" ] || [ "$file" = "$TARGET" ]; then continue; fi
      if grep -Fq 'mijia-geek-mcp native' "$file"; then
        printf '%s\n' "$file"
      elif [ "$1" = any ] && { grep -Fq '/dist/mcp/mcp/' "$file" || [ "${file##*/}" = oh-my-sage-mcp.service ]; }; then
        printf '%s\n' "$file"
      fi
    done
  fi
}

# 0 = 端口已被监听，1 = 空闲，2 = 没有 ss / lsof，无法判断
port_in_use() {
  local listeners
  if [ "$OS" != Darwin ] && command -v ss >/dev/null 2>&1 && listeners="$(ss -ltn 2>/dev/null)"; then
    printf '%s\n' "$listeners" | awk -v p=":$PORT" 'NR > 1 && length($4) > length(p) && substr($4, length($4) - length(p) + 1) == p { found = 1 } END { exit !found }'
    return
  fi
  if command -v lsof >/dev/null 2>&1; then
    lsof -nP -iTCP:"$PORT" -sTCP:LISTEN >/dev/null 2>&1
    return
  fi
  return 2
}

FRESH=0
if [ "$UNINSTALL" != 1 ]; then
  # native 安装不能与任何其他受管服务并存；legacy 安装不能与 native 服务并存
  if [ -n "$NATIVE" ]; then OTHERS="$(other_services any)"; else OTHERS="$(other_services native)"; fi
  if [ -n "$OTHERS" ]; then
    echo 'Another managed service exists; use an explicit cutover. No changes made:' >&2
    printf '%s\n' "$OTHERS" >&2
    exit 1
  fi
  if [ ! -e "$TARGET" ]; then
    FRESH=1
    PORT_STATE=0
    port_in_use || PORT_STATE=$?
    case "$PORT_STATE" in
      0) echo "Port $PORT is already in use. No changes made." >&2; exit 1 ;;
      2) echo 'Warning: neither ss nor lsof is available; skipped the port check.' >&2 ;;
    esac
  fi
fi

# ==================== 卸载 ====================
if [ "$UNINSTALL" = 1 ]; then
  if [ "$OS" = Darwin ]; then
    job="gui/$(id -u)/$LABEL"
    # 已卸载的任务允许清理文件。卸载失败或仍在退出时保留配置，以便重试。
    if ! launchctl bootout "$job" 2>/dev/null && launchctl print "$job" >/dev/null 2>&1; then
      echo 'Cannot unload launchd service. Configuration retained.' >&2
      exit 1
    fi
    for _ in $(seq 1 20); do
      launchctl print "$job" >/dev/null 2>&1 || break
      sleep 0.5
    done
    if launchctl print "$job" >/dev/null 2>&1; then
      echo 'Service is still loaded. Configuration retained.' >&2
      exit 1
    fi
    rm -f "$PLIST"
  else
    systemctl --user disable --now "$NAME.service" || {
      echo 'Cannot disable systemd service. Configuration retained.' >&2
      exit 1
    }
    rm -f "$UNIT"
    systemctl --user daemon-reload
  fi
  echo "已卸载 $NAME"
  exit 0
fi

# ==================== 前置检查 ====================
[ -f "$ENTRY" ] || { echo "Missing program: $ENTRY" >&2; exit 1; }
NODE=""
if [ -n "$NATIVE" ]; then
  [ -x "$ENTRY" ] || { echo 'Native program is not executable' >&2; exit 1; }
else
  NODE="$(command -v node)" || { echo "未找到 node" >&2; exit 1; }
  "$NODE" -e 'process.exit(Number(process.versions.node.split(".")[0]) >= 20 ? 0 : 1)' || { echo '需要 Node.js 20 或更高版本' >&2; exit 1; }
fi
umask 077
if [ -z "$NATIVE" ] && [ -z "$GATEWAY_URL" ]; then echo "提示：首次调用 mijia_auth 时需要传 gateway_url" >&2; fi

# 新装失败时只撤销本次创建的服务文件，不留下注册了却起不来的服务；重新安装失败时保留原服务
CREATED=0
REGISTERED=0
rollback_fresh_install() {
  local status=$?
  if [ "$status" != 0 ] && [ "$CREATED" = 1 ]; then
    if [ "$OS" = Darwin ]; then
      if [ "$REGISTERED" = 1 ]; then launchctl bootout "gui/$(id -u)/$LABEL" 2>/dev/null || true; fi
      rm -f "$PLIST"
    else
      if [ "$REGISTERED" = 1 ]; then systemctl --user disable --now "$NAME.service" 2>/dev/null || true; fi
      rm -f "$UNIT"
      systemctl --user daemon-reload 2>/dev/null || true
    fi
    echo "安装失败，已撤销本次新建的服务 $NAME" >&2
  fi
  exit "$status"
}
trap rollback_fresh_install EXIT

# ==================== 注册服务 ====================
if [ "$OS" = Darwin ]; then
  mkdir -p "$(dirname "$PLIST")" "$HOME/Library/Logs"
  PROGRAM="<string>$(xml "$ENTRY")</string>"
  if [ -n "$NODE" ]; then PROGRAM="<string>$(xml "$NODE")</string>$PROGRAM"; else PROGRAM="<!-- mijia-geek-mcp native -->$PROGRAM"; fi
  cat > "$PLIST" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$LABEL</string>
  <key>ProgramArguments</key>
  <array>$PROGRAM<string>--http</string></array>
  <key>WorkingDirectory</key><string>$(xml "$REPO")</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>MCP_HTTP_HOST</key><string>127.0.0.1</string>
    <key>MCP_HTTP_PORT</key><string>$PORT</string>
    <key>GATEWAY_URL</key><string>$(xml "$GATEWAY_URL")</string>
    <key>MCP_AUTH_TOKEN</key><string>$(xml "$TOKEN")</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardErrorPath</key><string>$(xml "$HOME")/Library/Logs/$NAME.log</string>
</dict>
</plist>
EOF
  CREATED=$FRESH
  chmod 600 "$PLIST"
  if [ "$FRESH" = 0 ]; then launchctl bootout "gui/$(id -u)/$LABEL" 2>/dev/null || true; fi
  # bootout 是异步的，旧服务尚未完全卸下时 bootstrap 会失败；最多等 10 秒
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    launchctl print "gui/$(id -u)/$LABEL" >/dev/null 2>&1 || break
    sleep 0.5
  done
  launchctl bootstrap "gui/$(id -u)" "$PLIST"
  REGISTERED=1
else
  mkdir -p "$(dirname "$UNIT")"
  PROGRAM="\"$(unit_arg "$ENTRY")\""
  DESCRIPTION='mijia-geek-mcp native'
  if [ -n "$NODE" ]; then PROGRAM="\"$(unit_arg "$NODE")\" $PROGRAM"; DESCRIPTION='oh-my-sage MCP Server'; fi
  cat > "$UNIT" <<EOF
[Unit]
Description=$DESCRIPTION (HTTP, 127.0.0.1)
After=network-online.target

[Service]
WorkingDirectory=$(unit_value "$REPO")
ExecStart=$PROGRAM --http
Environment=MCP_HTTP_HOST=127.0.0.1
Environment=MCP_HTTP_PORT=$PORT
Environment="GATEWAY_URL=$(unit_value "$GATEWAY_URL")"
Environment="MCP_AUTH_TOKEN=$(unit_value "$TOKEN")"
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
EOF
  CREATED=$FRESH
  chmod 600 "$UNIT"
  systemctl --user daemon-reload
  systemctl --user enable "$NAME.service"
  REGISTERED=1
  if [ -n "$NATIVE" ]; then systemctl --user start "$NAME.service"; else systemctl --user restart "$NAME.service"; fi
  echo "提示：如需未登录时也运行，执行 loginctl enable-linger $USER"
fi

# ==================== 健康检查 ====================
URL="http://127.0.0.1:$PORT"
OK=0
HEALTH_PATTERN='^\{("ok":true,"connected":(true|false)|"connected":(true|false),"ok":true)\}$'
for _ in $(seq 1 20); do
  sleep 0.5
  if HEALTH="$(curl --noproxy '*' --max-time 2 -fsS "$URL/healthz" 2>/dev/null)" &&
     [[ "${HEALTH//[[:space:]]/}" =~ $HEALTH_PATTERN ]]; then OK=1; break; fi
done
[ "$OK" = 1 ] || { echo "服务未在 $URL/healthz 响应，请查看日志" >&2; exit 1; }
# 确认应答的是刚启动的服务，而不是占用同一端口的其他进程
if [ "$OS" = Darwin ]; then
  JOB="$(launchctl print "gui/$(id -u)/$LABEL" 2>/dev/null || true)"
  [[ "$JOB" == *'state = running'* ]] || { echo "launchd 任务 $LABEL 未处于运行状态，请查看日志" >&2; exit 1; }
else
  systemctl --user is-active --quiet "$NAME.service" || { echo "systemd 服务 $NAME 未处于运行状态，请查看 journalctl --user -u $NAME" >&2; exit 1; }
fi
CREATED=0
echo "已启动：$URL/mcp"

# ==================== 客户端配置 ====================
HEADERS=""
OPENCODE_HEADERS=""
if [ -n "$TOKEN" ]; then
  HEADERS=', "headers": { "Authorization": "Bearer <access-token>" }'
  OPENCODE_HEADERS=', "headers": { "Authorization": "Bearer {env:OH_MY_SAGE_TOKEN}" }'
  echo 'Replace <access-token> in the generic example. OpenCode 2 reads OH_MY_SAGE_TOKEN from the client environment.'
fi
cat <<EOF

客户端配置（Streamable HTTP，通用 mcpServers 写法）：
{
  "mcpServers": {
    "mijia-geek": {
      "url": "$URL/mcp"$HEADERS
    }
  }
}

示例：OpenCode 2（opencode.json）：
{
  "mcp": {
    "servers": {
      "mijia-geek": {
        "type": "remote",
        "url": "$URL/mcp",
        "oauth": false,
        "codemode": true$OPENCODE_HEADERS
      }
    }
  }
}
EOF
