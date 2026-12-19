<#
.SYNOPSIS
  将 mijia-geek（原 oh-my-sage）MCP Server 安装为本机常驻服务（Windows，HTTP 模式，仅监听 127.0.0.1）。

.DESCRIPTION
  Native development builds require -NativePath and a separate, empty service slot.
  -Inspect shows the target without writing files or registering a task.
  -Token defaults to $env:MCP_AUTH_TOKEN so the token never has to appear on the command line.
  A failed fresh install removes the task and configuration file it created.
  注册一个当前用户登录时启动的计划任务，后台无窗口运行（无需管理员权限）：
    node <安装目录>/dist/mcp/mcp/cli.js --http
  安装目录是 npm 全局安装的 oh-my-sage-mcp 包，或者自己构建的仓库目录。
  进程退出后一分钟内自动重新拉起。网关登录一次后，客户端重启无需重新输入登录码。
  配置（GATEWAY_URL、MCP_AUTH_TOKEN 等）写入 %LOCALAPPDATA%\oh-my-sage\<TaskName>.env，
  由 node --env-file 读取（需要 Node.js 20.6+）。

.EXAMPLE
  npm install -g oh-my-sage-mcp
  powershell -ExecutionPolicy Bypass -File "$(npm root -g)/oh-my-sage-mcp/deploy/install-local.ps1" -GatewayUrl "http://<网关 IP>"
.EXAMPLE
  npm run build:mcp
  powershell -ExecutionPolicy Bypass -File deploy/install-local.ps1 -GatewayUrl "http://<网关 IP>"
  $env:MCP_AUTH_TOKEN = '<访问密码>'   # -Token 默认取这个环境变量，避免把密码写在命令行参数里
  powershell -ExecutionPolicy Bypass -File deploy/install-local.ps1 -GatewayUrl "http://<网关 IP>" -Port 3791
  powershell -ExecutionPolicy Bypass -File deploy/install-local.ps1 -Uninstall
#>
[CmdletBinding()]
param(
  [string]$GatewayUrl = $env:GATEWAY_URL,
  [string]$Token = $env:MCP_AUTH_TOKEN,
  [ValidateRange(1, 65535)][int]$Port = 3790,
  [ValidatePattern('^[A-Za-z0-9][A-Za-z0-9_.-]{0,75}$')][string]$TaskName = 'oh-my-sage-mcp',
  [ValidateNotNullOrEmpty()][string]$NativePath,
  [switch]$Inspect,
  [switch]$Uninstall
)

$ErrorActionPreference = 'Stop'
$envFile = Join-Path $env:LOCALAPPDATA "oh-my-sage\$TaskName.env"
$repo = Split-Path -Parent $PSScriptRoot
$native = $PSBoundParameters.ContainsKey('NativePath')
$entry = if ($native) { $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($NativePath) } else { Join-Path $repo 'dist\mcp\mcp\cli.js' }
$legacyDescription = 'oh-my-sage MCP Server (HTTP, 127.0.0.1)'
$nativeDescription = 'mijia-geek-mcp native (HTTP, 127.0.0.1)'
$description = if ($native) { $nativeDescription } else { $legacyDescription }
# npm 0.1.0-0.1.6 注册的任务指向 index.js，仍属于本脚本管理；重新安装时改写为 cli.js
$ownedEntries = if ($native) { @($entry) } else { @('cli.js', 'index.js') | ForEach-Object { Join-Path $repo "dist\mcp\mcp\$_" } }
if ($native -and ([IO.Path]::GetFileName($entry) -ne 'mijia-geek-mcp.exe' -or $entry -match '["\r\n]')) { throw 'Expected a path to mijia-geek-mcp.exe' }
if ($GatewayUrl -match '[\r\n]' -or $Token -match '[\r\n]') { throw 'Multiline configuration is invalid.' }
if ($Inspect) {
  # 计划任务只继承用户/系统级环境变量，不继承当前 shell 里临时设置的 OH_MY_SAGE_STATE_DIR
  $statePath = Join-Path $env:LOCALAPPDATA 'oh-my-sage'
  Write-Host "Program: $entry`nTask: $TaskName`nEndpoint: http://127.0.0.1:$Port/mcp`nConfig: $envFile`nState: $statePath (service default)"
  Write-Host 'OH_MY_SAGE_STATE_DIR set only in this shell is not passed to the service.'
  Write-Host 'A service switch requires a new gateway login. Inspection does not change the current service.'
  return
}
$registered = Get-ScheduledTask -TaskName $TaskName -TaskPath '\' -ErrorAction SilentlyContinue
$registeredEntry = $null
$conhost = Join-Path $env:SystemRoot 'System32\conhost.exe'
$nativeArgs = '"{0}" --env-file "{1}" --http' -f $entry, $envFile
$legacyArgs = '"[^"]+\\node\.exe" --env-file="' + [regex]::Escape($envFile) + '" "'
if ($registered) {
  $actionArgs = [string]$registered.Actions[0].Arguments
  $registeredEntry = $ownedEntries | Where-Object {
    if ($native) { $actionArgs -eq "--headless $nativeArgs" }
    else { $actionArgs -match ('^--headless ' + $legacyArgs + [regex]::Escape($_) + '" --http\z') }
  } | Select-Object -First 1
  if ($registered.Description -ne $description -or $registered.Actions.Count -ne 1 -or $registered.Actions[0].Execute -ne $conhost -or -not $registeredEntry) {
    throw 'A different service owns this task name. No changes made.'
  }
  if ($native -and -not $Uninstall) { throw 'A service is already registered. Use an explicit cutover.' }
} elseif ($Uninstall) {
  Write-Host 'No matching managed task. No files removed.'
  return
}
if (-not $Uninstall) {
  # native 安装不能与任何其他受管服务并存；legacy 安装不能与 native 服务并存
  $others = @(Get-ScheduledTask -TaskPath '\' -ErrorAction SilentlyContinue | Where-Object {
      $_.TaskName -ne $TaskName -and ($_.Description -eq $nativeDescription -or
        ($native -and ($_.Description -eq $legacyDescription -or $_.TaskName -eq 'oh-my-sage-mcp')))
    })
  if ($others) { throw "Another managed service exists ($($others.TaskName -join ', ')). Use an explicit cutover. No changes made." }
  if ($native -and (Test-Path -LiteralPath $envFile)) { throw 'Existing service configuration found. No changes made.' }
  if (-not $registered -and (Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue)) { throw 'The endpoint is already in use. No changes made.' }
}

# 结束服务进程（停止任务不会结束 conhost 启动的子进程，按配置文件和程序路径识别）
function Stop-ServiceProcess([string]$Program) {
  $filter = if ($native) { "Name='mijia-geek-mcp.exe'" } else { "Name='node.exe'" }
  Get-CimInstance Win32_Process -Filter $filter |
    Where-Object {
      if ($native) {
        $_.CommandLine -eq $nativeArgs -and (!$_.ExecutablePath -or $_.ExecutablePath -eq $Program)
      } else {
        $_.CommandLine -match ('^' + $legacyArgs + [regex]::Escape($Program) + '" --http\z')
      }
    } |
    ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
}

function Stop-Server {
  if (-not $registered) { return }
  Stop-ScheduledTask -InputObject $registered
  Stop-ServiceProcess $registeredEntry
}

# ==================== 卸载 ====================
if ($Uninstall) {
  Stop-Server
  Unregister-ScheduledTask -InputObject $registered -Confirm:$false
  Write-Host "已删除计划任务 $TaskName"
  Remove-Item -LiteralPath $envFile -ErrorAction SilentlyContinue
  return
}

# ==================== 前置检查 ====================
if (-not (Test-Path -LiteralPath $entry -PathType Leaf)) { throw "Missing executable or script: $entry" }
if ($native) {
  $launch = "--headless $nativeArgs"
} else {
  $node = (Get-Command node -ErrorAction Stop).Source
  $nodeVersion = [version]((& $node -v).TrimStart('v'))
  if ($nodeVersion -lt [version]'20.6.0') { throw "需要 Node.js 20.6 或更高版本（当前 $nodeVersion）" }
  $launch = "--headless `"$node`" --env-file=`"$envFile`" `"$entry`" --http"
  if (-not $GatewayUrl) { Write-Warning '未设置 -GatewayUrl：首次调用 mijia_auth 时需要传 gateway_url' }
}

# ==================== 写入配置 ====================
$fresh = -not $registered
$createdEnvFile = -not (Test-Path -LiteralPath $envFile)
$lines = @('MCP_HTTP_HOST=127.0.0.1', "MCP_HTTP_PORT=$Port")
if ($GatewayUrl) { $lines += "GATEWAY_URL=$GatewayUrl" }
if ($Token) { $lines += "MCP_AUTH_TOKEN=$Token" }
$url = "http://127.0.0.1:$Port"
$createdTask = $false
try {
  New-Item -ItemType Directory -Force -Path (Split-Path $envFile) | Out-Null
  # 必须无 BOM，否则第一行变量名会带上 U+FEFF
  [IO.File]::WriteAllText($envFile, ($lines -join "`n") + "`n", [Text.UTF8Encoding]::new($false))

  # ==================== 注册计划任务 ====================
  # conhost --headless：后台运行，不弹出控制台窗口，无需管理员权限。
  # 每分钟重复触发 + IgnoreNew 充当看门狗：进程在运行时忽略，退出后一分钟内重新拉起。
  $workDir = if ($native) { Split-Path -Parent $entry } else { $repo }
  $action = New-ScheduledTaskAction -Execute $conhost -WorkingDirectory $workDir -Argument $launch
  $user = [Security.Principal.WindowsIdentity]::GetCurrent().Name
  $triggers = @(
    New-ScheduledTaskTrigger -AtLogOn -User $user
    New-ScheduledTaskTrigger -Once -At (Get-Date) -RepetitionInterval (New-TimeSpan -Minutes 1)
  )
  $principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
  $settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew `
    -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable

  Stop-Server
  Register-ScheduledTask -TaskName $TaskName -TaskPath '\' -Action $action -Trigger $triggers -Principal $principal `
    -Settings $settings -Description $description -Force:([bool]$registered) | Out-Null
  $createdTask = $fresh
  $task = Get-ScheduledTask -TaskName $TaskName -TaskPath '\' -ErrorAction Stop
  if ($task.Actions[0].Execute -ne $conhost -or $task.Actions[0].Arguments -cne $launch) { throw 'Scheduled task action did not match the selected executable.' }
  Start-ScheduledTask -InputObject $task

  # ==================== 健康检查 ====================
  $ok = $false
  foreach ($i in 1..20) {
    Start-Sleep -Milliseconds 500
    try {
      $health = Invoke-RestMethod "$url/healthz" -TimeoutSec 2 -MaximumRedirection 0 -ErrorAction Stop
      if ($health.ok -is [bool] -and $health.ok -and $health.connected -is [bool]) {
        $ok = $true
        break
      }
    } catch { }
  }
  if (-not $ok) {
    $hint = if ($fresh) { '' } else { "请在任务计划程序里查看任务 $TaskName 的上次运行结果。" }
    throw "服务未在 $url/healthz 响应。$hint"
  }
} catch {
  if ($fresh) {
    # 新装失败：只撤销本次创建的任务、进程和配置文件，不留下注册了却起不来的服务
    $created = if ($createdTask) { Get-ScheduledTask -TaskName $TaskName -TaskPath '\' -ErrorAction SilentlyContinue }
    if ($created -and ($created.Description -ne $description -or $created.Actions.Count -ne 1 -or
        $created.Actions[0].Execute -ne $conhost -or $created.Actions[0].Arguments -cne $launch)) {
      Write-Warning 'Task changed after registration. Leaving the current task, process and configuration untouched.'
      throw
    }
    if ($created) {
      Stop-ScheduledTask -InputObject $created -ErrorAction SilentlyContinue
      Unregister-ScheduledTask -InputObject $created -Confirm:$false -ErrorAction SilentlyContinue
      Stop-ServiceProcess $entry
    }
    if ($createdEnvFile) { Remove-Item -LiteralPath $envFile -ErrorAction SilentlyContinue }
    Write-Warning "安装失败，已撤销本次新建的计划任务 $TaskName 和配置文件。"
  }
  throw
}
Write-Host "已启动：$url/mcp（计划任务 $TaskName，登录时自动运行）"

# ==================== 客户端配置 ====================
$headers = if ($Token) { ', "headers": { "Authorization": "Bearer <access-token>" }' } else { '' }
$openCodeHeaders = if ($Token) { ', "headers": { "Authorization": "Bearer {env:OH_MY_SAGE_TOKEN}" }' } else { '' }
if ($Token) { Write-Host 'Replace <access-token> in the generic example. OpenCode 2 reads OH_MY_SAGE_TOKEN from the client environment.' }
Write-Host @"

客户端配置（Streamable HTTP，通用 mcpServers 写法）：
{
  "mcpServers": {
    "mijia-geek": {
      "url": "$url/mcp"$headers
    }
  }
}

示例：OpenCode 2（opencode.json）：
{
  "mcp": {
    "servers": {
      "mijia-geek": {
        "type": "remote",
        "url": "$url/mcp",
        "oauth": false,
        "codemode": true$openCodeHeaders
      }
    }
  }
}
"@
