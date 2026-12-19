# Run with pwsh -NoProfile -File tests/install/windows.ps1 in a disposable process.
# No scheduler, CIM, networking, executable launch or real service files.
[CmdletBinding()]
param([string]$Scratch = (Join-Path (Get-Location) 'work'))
$ErrorActionPreference = 'Stop'
function Assert-Fixture($Condition, [string]$Label) {
  if (-not $Condition) { throw "Installer fixture failed - $Label" }
}
$source = Join-Path $PSScriptRoot '..\..\deploy\install-local.ps1'
$root = [IO.Directory]::CreateDirectory((Join-Path $Scratch ("mock windows " + [guid]::NewGuid()))).FullName
$env:LOCALAPPDATA = Join-Path $root 'local app data'
$env:OH_MY_SAGE_STATE_DIR = Join-Path $root 'unused state'
$env:GATEWAY_URL = ''
$env:MCP_AUTH_TOKEN = 'fixture-only&not-output'
$env:PSModulePath = ''
$installer = Join-Path $root 'deploy\install-local.ps1'
$program = Join-Path $root 'app with spaces\mijia-geek-mcp.exe'
$otherProgram = Join-Path $root 'another app\mijia-geek-mcp.exe'
$config = Join-Path $env:LOCALAPPDATA 'oh-my-sage\test-service.env'
$taskName = 'test-service'
$launch = '--headless "{0}" --env-file "{1}" --http' -f $program, $config
$events = [Collections.Generic.List[string]]::new()
$fixture = @{ Task = $null; Other = $null; Health = $true; Busy = $false; Fail = $false; Replace = $false }
function Get-ScheduledTask {
  param($TaskName, $TaskPath, $ErrorAction)
  Assert-Fixture ($TaskPath -eq '\') 'unexpected task folder'
  $events.Add('query')
  if ($fixture.Task -and (!$TaskName -or $TaskName -eq $fixture.Task.TaskName)) { $fixture.Task }
  if ($fixture.Other -and !$TaskName) { $fixture.Other }
}
function Get-NetTCPConnection { param($LocalPort,$State,$ErrorAction)
  $events.Add('port')
  if ($fixture.Busy) { 'busy' }
}
function New-ScheduledTaskAction { param($Execute,$WorkingDirectory,$Argument)
  [pscustomobject]@{ Execute=$Execute; WorkingDirectory=$WorkingDirectory; Arguments=$Argument }
}
function New-ScheduledTaskTrigger { param([switch]$AtLogOn,$User,[switch]$Once,$At,$RepetitionInterval)
  [pscustomobject]@{ Logon=[bool]$AtLogOn; Interval=$RepetitionInterval }
}
function New-ScheduledTaskPrincipal { param($UserId,$LogonType,$RunLevel)
  [pscustomobject]@{ User=$UserId; Level=$RunLevel; Logon=$LogonType }
}
function New-ScheduledTaskSettingsSet {
  param($ExecutionTimeLimit,$MultipleInstances,[switch]$AllowStartIfOnBatteries,[switch]$DontStopIfGoingOnBatteries,[switch]$StartWhenAvailable)
  [pscustomobject]@{ Limit=$ExecutionTimeLimit; Policy=$MultipleInstances }
}
function Register-ScheduledTask { param($TaskName,$TaskPath,$Action,$Trigger,$Principal,$Settings,$Description,[switch]$Force)
  $events.Add('register')
  if ($fixture.Fail) { throw 'synthetic registration failure' }
  $fixture.Task = [pscustomobject]@{ TaskName=$TaskName; TaskPath=$TaskPath; Actions=@($Action); Triggers=$Trigger; Description=$Description; Principal=$Principal; Settings=$Settings; Force=[bool]$Force; State='Ready' }
}
function Start-ScheduledTask { param($InputObject)
  $events.Add('start')
  $InputObject.State = 'Running'
  if ($fixture.Replace) { $fixture.Task.Actions[0].Arguments = 'different'; throw 'synthetic replacement' }
}
function Stop-ScheduledTask { param($InputObject,$ErrorAction)
  $events.Add('stop-task')
}
function Unregister-ScheduledTask { param($InputObject,[switch]$Confirm,$ErrorAction)
  $events.Add('unregister')
  $fixture.Task = $null
}
function Get-CimInstance { param($ClassName,$Filter)
  $events.Add('scan')
  $cmd = if ($fixture.Task) { $fixture.Task.Actions[0].Arguments.Substring('--headless '.Length) } else { $launch.Substring('--headless '.Length) }
  [pscustomobject]@{ ProcessId=111; CommandLine=$cmd; ExecutablePath=$program }
  [pscustomobject]@{ ProcessId=222; CommandLine=($cmd+' --different'); ExecutablePath=$program }
  [pscustomobject]@{ ProcessId=333; CommandLine=($cmd.Replace($program, $otherProgram).Replace($config, 'another.env')); ExecutablePath=$otherProgram }
}
function Stop-Process { param($Id,[switch]$Force,$ErrorAction)
  $events.Add("stop-$Id")
}
function Start-Sleep { param($Milliseconds) }
function Invoke-RestMethod { param($Uri,$TimeoutSec,$MaximumRedirection)
  Assert-Fixture ($Uri -eq 'http://127.0.0.1:3791/healthz') 'health URL'
  $events.Add('health')
  [pscustomobject]@{ok=$fixture.Health; connected=$false}
}
function node { throw 'unexpected node invocation' }

function Invoke-Case {
  param([hashtable]$Options = @{}, [string]$ExpectedFailure, [switch]$Legacy)
  $events.Clear()
  $params = @{ TaskName=$taskName; NativePath=$program; Port=3791 }
  if ($Legacy) { $params.Remove('NativePath') }
  foreach ($key in $Options.Keys) { $params[$key] = $Options[$key] }
  $output = @()
  $failure = ''
  try { & $installer @params *>&1 | ForEach-Object { $output += [string]$_ } }
  catch { $failure = $_.Exception.Message }
  $text = ($output -join [Environment]::NewLine)
  Assert-Fixture (!(($text+$failure).Contains($env:MCP_AUTH_TOKEN))) 'token disclosure'
  if ($ExpectedFailure) {
    Assert-Fixture ($failure -match $ExpectedFailure) "expected $ExpectedFailure, got '$failure'"
  } else { Assert-Fixture (!$failure) $failure }
  $text
}
function Assert-NoChange {
  Assert-Fixture (!($events -match '^(register|start|stop-|unregister|scan|health)')) 'unexpected service mutation'
}

try {
  # Stub the identity lookup as well to avoid resolving any real account.
  $code = [IO.File]::ReadAllText($source)
  $identity = '[Security.Principal.WindowsIdentity]::GetCurrent().Name'
  Assert-Fixture ($code.Contains($identity)) 'identity lookup changed'
  $code = $code.Replace($identity, "'fixture-user'")
  $mocks = 'Get-ScheduledTask','Get-NetTCPConnection','New-ScheduledTaskAction','New-ScheduledTaskTrigger',
    'New-ScheduledTaskPrincipal','New-ScheduledTaskSettingsSet','Register-ScheduledTask','Start-ScheduledTask',
    'Stop-ScheduledTask','Unregister-ScheduledTask','Get-CimInstance','Stop-Process','Invoke-RestMethod','Start-Sleep','node'
  foreach ($name in $mocks) {
    Assert-Fixture ((Get-Command $name).CommandType -eq 'Function') "unmocked $name"
  }
  $safe = $mocks + @('Join-Path','Split-Path','Write-Host','Write-Warning','Where-Object','Select-Object',
    'ForEach-Object','Test-Path','Get-Command','Stop-Server','Stop-ServiceProcess','New-Item','Remove-Item',
    'Out-Null','Get-Date','New-TimeSpan')
  $ast = [Management.Automation.Language.Parser]::ParseInput($code, [ref]$null, [ref]$null)
  foreach ($cmd in $ast.FindAll({param($n) $n -is [Management.Automation.Language.CommandAst]}, $true)) {
    Assert-Fixture (($cmd.GetCommandName() -in $safe) -or $cmd.Extent.Text -eq '& $node -v') "unreviewed command $($cmd.Extent.Text)"
  }
  [void][IO.Directory]::CreateDirectory((Split-Path $installer))
  [void][IO.Directory]::CreateDirectory((Split-Path $program))
  [IO.File]::WriteAllText($installer, $code, [Text.UTF8Encoding]::new($true))
  [IO.File]::WriteAllText($program, 'inert test file')
  Write-Output 'PASS isolated command inventory'
  $output = Invoke-Case @{Inspect=$true}
  Assert-Fixture ($output.Contains($program) -and $events.Count -eq 0 -and !(Test-Path -LiteralPath $config)) 'read-only inspection'
  $fixture.Busy = $true
  Invoke-Case @{} 'already in use' | Out-Null
  Assert-NoChange
  $fixture.Busy = $false
  $fixture.Other = @{TaskName='other'; Description='oh-my-sage MCP Server (HTTP, 127.0.0.1)'}
  Invoke-Case @{} 'Another managed service' | Out-Null
  Assert-NoChange
  $fixture.Other = $null
  $output = Invoke-Case
  $installed = $fixture.Task
  $action = $installed.Actions[0]
  Assert-Fixture (!$installed.Force -and $action.Execute -eq (Join-Path $env:SystemRoot 'System32\conhost.exe') -and $action.Arguments -ceq $launch) 'headless action'
  Assert-Fixture ($action.WorkingDirectory -eq (Split-Path $program) -and $installed.Settings.Policy -eq 'IgnoreNew') 'working directory and watchdog'
  Assert-Fixture ($installed.Principal.Level -eq 'Limited' -and $installed.Principal.Logon -eq 'Interactive' -and $installed.Triggers[0].Logon -and $installed.Triggers[1].Interval.TotalMinutes -eq 1) 'limited login and interval'
  Assert-Fixture ($output.Contains('"mijia-geek"') -and $output.Contains('Bearer <access-token>')) 'redacted examples'
  $stored = [IO.File]::ReadAllText($config)
  Assert-Fixture ($stored.Contains("MCP_AUTH_TOKEN=$env:MCP_AUTH_TOKEN") -and $stored.Contains('MCP_HTTP_HOST=127.0.0.1') -and $stored.Contains('MCP_HTTP_PORT=3791')) 'environment file'
  Write-Output 'PASS inspection, occupied port, other service, quiet launch and redaction'
  Invoke-Case @{} 'already registered' | Out-Null
  Assert-NoChange
  Invoke-Case @{Uninstall=$true;NativePath=$otherProgram} 'different service' | Out-Null
  Assert-NoChange
  $action.Arguments = $launch + ' --different'
  Invoke-Case @{Uninstall=$true} 'different service' | Out-Null
  Assert-NoChange
  $action.Arguments = $launch
  Invoke-Case @{Uninstall=$true} | Out-Null
  Assert-Fixture (($events -contains 'stop-111') -and !($events -contains 'stop-222') -and !($events -contains 'stop-333')) 'stop only the exact service process'
  Assert-Fixture (!$fixture.Task -and !(Test-Path -LiteralPath $config)) 'scoped uninstall'
  Write-Output 'PASS matching task and process identity, scoped uninstall'
  [IO.File]::WriteAllText($config, 'previous')
  Invoke-Case @{} 'Existing service configuration' | Out-Null
  Invoke-Case @{Uninstall=$true} | Out-Null
  Assert-Fixture ([IO.File]::ReadAllText($config) -eq 'previous') 'unowned file retained'
  Remove-Item -LiteralPath $config
  $fixture.Fail = $true
  Invoke-Case @{} 'synthetic registration failure' | Out-Null
  Assert-Fixture (!($events -contains 'scan') -and !(Test-Path -LiteralPath $config)) 'failure before task creation'
  $fixture.Fail = $false
  $fixture.Health = $false
  Invoke-Case @{} 'healthz' | Out-Null
  Assert-Fixture (!$fixture.Task -and !(Test-Path -LiteralPath $config) -and ($events -contains 'unregister')) 'failed health rollback'
  $fixture.Replace = $true
  Invoke-Case @{} 'synthetic replacement' | Out-Null
  Assert-Fixture ($fixture.Task -and !($events -contains 'unregister') -and !($events -contains 'scan')) 'replacement task retained'
  Write-Output 'PASS unowned file, registration failure, failed health and replacement rollback'
  foreach ($scriptName in 'cli.js', 'index.js') {
    $scriptPath = Join-Path $root "dist\mcp\mcp\$scriptName"
    $legacy = '--headless "C:\Program Files\nodejs\node.exe" --env-file="{0}" "{1}" --http' -f $config, $scriptPath
    $fixture.Task = [pscustomobject]@{
      TaskName=$taskName; Description='oh-my-sage MCP Server (HTTP, 127.0.0.1)'
      Actions=@([pscustomobject]@{Execute=(Join-Path $env:SystemRoot 'System32\conhost.exe'); Arguments=($legacy+' --other')})
    }
    Invoke-Case @{Uninstall=$true} 'different service' -Legacy | Out-Null
    Assert-NoChange
    $fixture.Task.Actions[0].Arguments = $legacy
    Invoke-Case @{Uninstall=$true} -Legacy | Out-Null
    Assert-Fixture (!$fixture.Task -and ($events -contains 'stop-111') -and !($events -contains 'stop-222') -and !($events -contains 'stop-333')) "legacy $scriptName identity"
  }
  Write-Output 'PASS legacy cli.js and index.js task identities'
} finally {
  # Scratch is created exclusively by this process and never contains an executed program.
  $expectedRoot = [IO.Path]::GetFullPath($Scratch).TrimEnd('\') + '\'
  if (!$root.StartsWith($expectedRoot, [StringComparison]::OrdinalIgnoreCase) -or (Split-Path -Leaf $root) -notmatch '^mock windows [0-9a-f-]{36}$') { throw 'Incorrect scratch path' }
  Remove-Item -LiteralPath $root -Recurse -Force
}
