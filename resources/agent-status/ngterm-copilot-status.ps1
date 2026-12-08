# GitHub Copilot CLI status adapter installed by ngterm's Help ▸ Install Agent Status Hooks command (Windows).
#
# The Windows form of ngterm-copilot-status.sh, for Windows PowerShell 5.1 and PowerShell 7; that script's header
# holds the reasoning. In short: Copilot parses a hook's stdout as JSON, so this prints nothing and the status
# wrapper's output never reaches it. A subagent's hooks carry its top-level agentId: its tool posts active only while
# the row is idle, and its stop and end post nothing. A `copilot -p` run ends with reason "complete" right after its
# agentStop, so that end keeps the completed status. The owner walk (agent-owner.ps1) keeps a worker Copilot silent.
# As a hook it always exits 0.

$action = ''
if ($args.Count -gt 0) { $action = [string] $args[0] }

# drained on every action, so Copilot never writes into a closed pipe
$payload = ''
if ([Console]::IsInputRedirected) {
  try {
    $reader = New-Object System.IO.StreamReader([Console]::OpenStandardInput(), (New-Object System.Text.UTF8Encoding $false))
    $read = $reader.ReadToEndAsync()
    if ($read.Wait(2000)) { $payload = $read.Result }
  } catch { }
}

if (-not $env:NGTERM_SESSION_ID) { exit 0 }

$statusWrapper = $env:NGTERM_STATUS_WRAPPER
if (-not $statusWrapper) { $statusWrapper = Join-Path $PSScriptRoot 'ngterm-agent-status.ps1' }

. (Join-Path $PSScriptRoot 'agent-owner.ps1')

if (Test-Worker) { exit 0 }

# A top-level string or number field of the payload, empty when absent or unparseable.
function Get-Field([string] $name) {
  try { $value = ($payload | ConvertFrom-Json -ErrorAction Stop).$name } catch { return '' }
  if ($value -is [string] -or $value -is [int] -or $value -is [long] -or $value -is [double] -or $value -is [decimal]) {
    return [string] $value
  }
  return ''
}

$subagent = (Get-Field 'agentId') -ne ''

switch -CaseSensitive ($action) {
  'work' {
    $state = @('active', '--blink')
    if ($subagent) { $state = @('active', '--blink', '--if-idle') }
  }
  'ask' { $state = @('blocked') }
  'stop' {
    if ($subagent) { exit 0 }
    $state = @('completed', '--auto-reset')
  }
  'end' {
    if ($subagent) { exit 0 }
    if ((Get-Field 'reason') -ceq 'complete') { exit 0 }
    $state = @('idle')
  }
  default { exit 0 }
}

try { & $statusWrapper @state *> $null } catch { }
exit 0
