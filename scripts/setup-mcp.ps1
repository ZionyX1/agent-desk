<#
  setup-mcp.ps1 - enable AgentDesk's local MCP server and register it in Claude Code.

  Usage:
    powershell -ExecutionPolicy Bypass -File scripts\setup-mcp.ps1            # create token (once) + register
    powershell -ExecutionPolicy Bypass -File scripts\setup-mcp.ps1 -Rotate    # new token
    powershell -ExecutionPolicy Bypass -File scripts\setup-mcp.ps1 -Remove    # unregister + delete token

  How it stays safe:
  - The token lives in the user environment variable AGENTDESK_MCP_TOKEN. Claude Code is registered
    with the header "Authorization: Bearer ${AGENTDESK_MCP_TOKEN}" (expanded by Claude Code), so the
    token is never written into ~/.claude.json.
  - AgentDesk reads the variable at startup and removes it from its own environment, so the agents
    it spawns get 401 even though they load the same user-scope MCP config.
  - Agents still run as your Windows user, so this stops accidental use, not a hostile process.

  After running: open a NEW terminal, restart AgentDesk, then restart Claude Code.
#>
param(
  [switch]$Rotate,
  [switch]$Remove,
  [int]$Port = 47821,
  [ValidateSet('user', 'local', 'project')][string]$Scope = 'user'
)
$ErrorActionPreference = 'Stop'
$name = 'AGENTDESK_MCP_TOKEN'

if (-not (Get-Command claude -ErrorAction SilentlyContinue)) { throw 'Claude Code (claude) is not on PATH.' }

# Ignore "not found" when the server was never registered.
cmd /c "claude mcp remove agentdesk --scope $Scope >nul 2>&1"

if ($Remove) {
  [Environment]::SetEnvironmentVariable($name, $null, 'User')
  [Environment]::SetEnvironmentVariable('AGENTDESK_MCP_PORT', $null, 'User')
  Write-Host 'AgentDesk MCP removed from Claude Code and the token deleted. Restart AgentDesk.'
  exit 0
}

$token = [Environment]::GetEnvironmentVariable($name, 'User')
if ($Rotate -or -not $token -or $token.Length -lt 32) {
  $bytes = New-Object byte[] 32
  $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
  $rng.GetBytes($bytes); $rng.Dispose()
  $token = -join ($bytes | ForEach-Object { $_.ToString('x2') })
  [Environment]::SetEnvironmentVariable($name, $token, 'User')
  Write-Host "New token saved to user env var $name."
}
if ($Port -ne 47821) { [Environment]::SetEnvironmentVariable('AGENTDESK_MCP_PORT', "$Port", 'User') }
else { [Environment]::SetEnvironmentVariable('AGENTDESK_MCP_PORT', $null, 'User') }

# Single quotes: ${AGENTDESK_MCP_TOKEN} must reach Claude Code unexpanded.
claude mcp add --transport http --scope $Scope agentdesk "http://127.0.0.1:$Port/mcp" --header 'Authorization: Bearer ${AGENTDESK_MCP_TOKEN}'
if ($LASTEXITCODE -ne 0) { throw 'claude mcp add failed' }

Write-Host ''
Write-Host "Registered 'agentdesk' (scope $Scope) -> http://127.0.0.1:$Port/mcp"
Write-Host 'Next: open a NEW terminal, restart AgentDesk, then start Claude Code and run /mcp.'
