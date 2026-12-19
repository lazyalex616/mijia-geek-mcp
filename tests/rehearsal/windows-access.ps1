#Requires -Version 5.1
# Run from a local workspace containing work/. Only synthetic stdio data is used.
using namespace System.Security.AccessControl
using namespace System.Security.Principal
using namespace System.IO

$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Windows filesystem required' }
$binary = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '../../target/release/mijia-geek-mcp.exe')).FullName
$work = Get-Item -LiteralPath (Join-Path (Get-Location) 'work')
if (!$work.PSIsContainer -or $work.FullName -notmatch '^[A-Za-z]:\\' -or
    ($work.Attributes -band [FileAttributes]::ReparsePoint) -or
    [DriveInfo]::new($work.Root.FullName).DriveType -ne [DriveType]::Fixed) {
    throw 'Expected an existing local work directory'
}
$root = Join-Path $work.FullName ('mijia-acl-' + [Guid]::NewGuid().ToString('N'))
$principal = [WindowsIdentity]::GetCurrent().User
$inherit = [InheritanceFlags]::ContainerInherit -bor [InheritanceFlags]::ObjectInherit
$private = [DirectorySecurity]::new()
$private.SetAccessRuleProtection($true, $false)
$private.AddAccessRule([FileSystemAccessRule]::new(
    $principal, [FileSystemRights]::FullControl, $inherit, [PropagationFlags]::None, [AccessControlType]::Allow
))

function Assert-PrivateAccess([string]$Path, [bool]$Parent = $false) {
    $entry = Get-Item -LiteralPath $Path -Force
    if ($entry.Attributes -band [FileAttributes]::ReparsePoint) { throw 'Unexpected reparse point' }
    # Compare SIDs directly. Never resolve account names or print ACLs.
    if ($PSVersionTable.PSEdition -eq 'Desktop') {
        $acl = $entry.GetAccessControl([AccessControlSections]::Access)
    } else {
        $acl = [FileSystemAclExtensions]::GetAccessControl($entry, [AccessControlSections]::Access)
    }
    $rules = $acl.GetAccessRules($true, $true, [SecurityIdentifier])
    if ($acl.AreAccessRulesProtected -ne $Parent -or $rules.Count -ne 1) {
        throw 'Expected a single private ACL entry with correct inheritance'
    }
    $rule = $rules[0]
    if ($rule.IdentityReference.Value -ne $principal.Value -or
        $rule.AccessControlType -ne [AccessControlType]::Allow -or
        $rule.FileSystemRights -ne [FileSystemRights]::FullControl -or
        $rule.IsInherited -eq $Parent -or
        ($entry.PSIsContainer -and $rule.InheritanceFlags -ne $inherit)) {
        throw 'Incorrect principal, rights or inheritance on synthetic state'
    }
}

function Invoke-Frame([Diagnostics.Process]$Child, [int]$Id, [string]$Method, [hashtable]$Params) {
    $message = @{jsonrpc = '2.0'; id = $Id; method = $Method; params = $Params}
    $Child.StandardInput.WriteLine((ConvertTo-Json -InputObject $message -Depth 12 -Compress))
    $Child.StandardInput.Flush()
    $read = $Child.StandardOutput.ReadLineAsync()
    if (!$read.Wait(15000) -or !$read.Result) { throw "Missing response for $Method" }
    $reply = $read.Result | ConvertFrom-Json
    if ($reply.id -ne $Id -or $reply.jsonrpc -ne '2.0' -or $null -eq $reply.result) {
        throw "Invalid MCP response for $Method"
    }
    return $reply.result
}

function Invoke-OfflineTool([Diagnostics.Process]$Child, [int]$Id,
    [ValidateSet('mijia_status', 'mijia_graph_draft_begin', 'mijia_graph_draft_append', 'mijia_graph_draft_status')]
    [string]$Name, [hashtable]$Values, [switch]$ExpectMissing) {
    $result = Invoke-Frame $Child $Id 'tools/call' @{name = $Name; arguments = $Values}
    if ($ExpectMissing) {
        if (!$result.isError) { throw 'An isolated state directory exposed a foreign draft' }
        return
    }
    if ($result.isError -or !$result.structuredContent) { throw "Offline call failed for $Name" }
    return $result.structuredContent
}

function Invoke-PrivateSession([string]$State, [string]$DraftId, [switch]$Separate) {
    $info = [Diagnostics.ProcessStartInfo]::new()
    $info.FileName = $binary
    $info.WorkingDirectory = $root
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    $info.EnvironmentVariables.Clear()
    $info.EnvironmentVariables['SystemRoot'] = $env:SystemRoot
    $info.EnvironmentVariables['WINDIR'] = $env:SystemRoot
    foreach ($key in 'TEMP','TMP','HOME','USERPROFILE','LOCALAPPDATA','APPDATA') {
        $info.EnvironmentVariables[$key] = $root
    }
    $info.EnvironmentVariables['OH_MY_SAGE_STATE_DIR'] = $State
    $info.EnvironmentVariables['MCP_TRANSPORT'] = 'stdio'
    $info.EnvironmentVariables['NO_PROXY'] = '*'
    $child = [Diagnostics.Process]::Start($info)
    try {
        $errors = $child.StandardError.ReadToEndAsync()
        $hello = Invoke-Frame $child 1 'initialize' @{
            protocolVersion = '2025-06-18'; capabilities = @{}
            clientInfo = @{name = 'acl-fixture'; version = '1'}
        }
        if ($hello.serverInfo.name -ne 'mijia-geek' -or $hello.protocolVersion -ne '2025-06-18') {
            throw 'Wrong server identity or protocol'
        }
        $child.StandardInput.WriteLine('{"jsonrpc":"2.0","method":"notifications/initialized"}')
        $status = Invoke-OfflineTool $child 2 'mijia_status' @{}
        if ($status.connected -ne $false) { throw 'Expected an offline process' }
        if (!$DraftId) {
            $draft = Invoke-OfflineTool $child 3 'mijia_graph_draft_begin' @{name = 'Synthetic ACL'}
            $DraftId = [Guid]::Parse($draft.draftId).ToString()
            Assert-PrivateAccess $State
            Assert-PrivateAccess (Join-Path $State 'graph-drafts.json.lock')
            Assert-PrivateAccess (Join-Path $State 'graph-drafts.json')
            $card = @{id = 'start'; type = 'onLoad'; cfg = @{}; props = @{}; inputs = @{}; outputs = @{output = @()}}
            $append = Invoke-OfflineTool $child 4 'mijia_graph_draft_append' @{draftId = $DraftId; nodes = @($card)}
            if ($append.appended -ne 1) { throw 'Synthetic append failed' }
        }
        $saved = Invoke-OfflineTool $child 5 'mijia_graph_draft_status' @{draftId = $DraftId} -ExpectMissing:$Separate
        $child.StandardInput.Close()
        if (!$child.WaitForExit(10000) -or $child.ExitCode -ne 0 -or !$errors.Wait(3000)) {
            throw 'Unexpected stdio shutdown'
        }
        Assert-PrivateAccess $State
        Assert-PrivateAccess (Join-Path $State 'graph-drafts.json.lock')
        $document = Join-Path $State 'graph-drafts.json'
        if ($Separate) {
            if (Test-Path -LiteralPath $document) { throw 'Lookup created a foreign document' }
        } else {
            Assert-PrivateAccess $document
            if ($saved.draftId -ne $DraftId -or $saved.status -ne 'building' -or
                $saved.nodeCount -ne 1 -or $saved.nodeIds[0] -ne 'start') {
                throw 'Expected the original draft with one synthetic node'
            }
        }
        return $DraftId
    } finally {
        if (!$child.HasExited) {
            $child.Kill()
            [void]$child.WaitForExit(5000)
        }
        $child.Dispose()
    }
}

if (Test-Path -LiteralPath $root) { throw 'Temporary path collision' }
if ($PSVersionTable.PSEdition -eq 'Desktop') {
    [void][Directory]::CreateDirectory($root, $private)
} else {
    [FileSystemAclExtensions]::Create([DirectoryInfo]::new($root), $private)
}
$primary = Join-Path $root 'main'
$other = Join-Path $root 'separate'
try {
    Assert-PrivateAccess $root $true
    $id = Invoke-PrivateSession $primary ''
    [void](Invoke-PrivateSession $other $id -Separate)
    [void](Invoke-PrivateSession $primary $id)
} finally {
    # No recursive deletion. Leave any unexpected entry in place and fail.
    if ((Get-Item -LiteralPath $root -Force).Attributes -band [FileAttributes]::ReparsePoint) {
        throw 'Refusing cleanup of a redirected directory'
    }
    foreach ($state in $primary, $other) {
        if (![Directory]::Exists($state)) { continue }
        if ((Get-Item -LiteralPath $state -Force).Attributes -band [FileAttributes]::ReparsePoint) {
            throw 'Refusing cleanup of a redirected state directory'
        }
        foreach ($name in 'graph-drafts.json', 'graph-drafts.json.lock') {
            [File]::Delete((Join-Path $state $name))
        }
        [Directory]::Delete($state)
    }
    [Directory]::Delete($root)
}
'Windows ACL pass: one current-user ACE inherited by state, draft and lock, preserved across replacement and restart. Isolated lookup rejected. Temporary files removed.'
