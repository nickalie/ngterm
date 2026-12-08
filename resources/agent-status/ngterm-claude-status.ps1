# Claude Code status adapter installed by ngterm's Help ▸ Install Agent Status Hooks command (Windows).
#
# The Windows form of ngterm-claude-status.sh, for Windows PowerShell 5.1 and PowerShell 7: Claude Code runs a hook's
# command in Git Bash, or in PowerShell without Git Bash, and the installer's command starts this script through
# powershell.exe, which both run. Its header holds the reasoning; in short:
#
# A worker agent spawned from inside a session inherits the spawner's NGTERM_* environment, so its own hooks would
# repaint the SPAWNER's row. The hook is a descendant of the agent that fired it, so exactly one agent between here and
# the pane means "I am the pane's agent"; a second one means another agent spawned mine, so stay silent. A consecutive
# run of one name counts once. The walk reads the process table (Win32_Process: each process's parent, image name and
# command line) where the POSIX form asks `ps`; an image name is matched without its `.exe` and in any case, as
# Windows names it. A parent id that names a process started after its child is a reused id: the chain is severed.
#
# It fails OPEN (reports) whenever the chain is unreadable or severed: a missed guard is the behavior without this
# adapter, while a false silence is a bug with no symptom. The argv reaches the shared wrapper unchanged except for two
# payload rewrites. Each call reads stdin, where Claude Code writes the payload as JSON, and parses it with
# ConvertFrom-Json. A missing or unreadable payload keeps the argv as it is.
#
# - A subagent's `active` (the payload has an `agent_id`) gets `--if-idle`, so it does not repaint a `blocked` row.
# - A Stop whose `background_tasks` lists a `running` subagent, workflow or shell task posts `active --blink` instead
#   of `completed`, so the row keeps pulsing until a Stop with nothing in flight, or the SessionEnd hook the installer
#   adds. NGTERM_CLAUDE_IGNORE_SHELLS=1 leaves shell tasks out, as in the POSIX form.
#
# ngterm's chat view (an ngterm extension, as in the POSIX form): `UserPromptSubmit` and `PermissionRequest` also
# report to the pane's agent record, piping the payload to `ngtermctl agent hook claude <event>` ahead of the status.
# Only an `active` or `blocked` call of the interactive CLI (CLAUDE_CODE_ENTRYPOINT `cli`) reports, by the payload's
# `hook_event_name`; a subagent's prompt (`agent_id`) is left out, its permission prompt is not. The payload is read
# and handed on as UTF-8 whatever the console's code page, so a path or a prompt arrives as the agent wrote it.
#
# ngtermctl resolution: $env:NGTERMCTL, else the path the installer bakes in ($NgtermctlBaked), else `ngtermctl` on
# PATH.

# A background job of Claude Code's daemon (CLAUDE_JOB_DIR is set: Claude Code moves a conversation there on
# /background or on a Left arrow at its empty prompt) has the daemon's NGTERM_*, which name the pane the daemon was
# started in: a session long gone, or another one's. `ngtermctl agent rerun` finds the pane that holds this
# conversation from the payload and runs this hook again as that pane; with none it runs nothing, silently.
if ($env:CLAUDE_JOB_DIR -and -not $env:NGTERM_AGENT_LOCATED) {
  $rerunStatus = 0
  try {
    $rerunCtl = $env:NGTERMCTL
    if (-not $rerunCtl) { $rerunCtl = Get-Variable -Name NgtermctlBaked -ValueOnly -ErrorAction SilentlyContinue }
    if (-not $rerunCtl) { $rerunCtl = 'ngtermctl' }
    $rerun = @('agent', 'rerun', 'claude')
    if ($env:NGTERM_SOCKET) { $rerun += @('--socket', $env:NGTERM_SOCKET) }
    $rerun += @('--', (Get-Process -Id $PID).Path, '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass',
      '-File', $PSCommandPath) + @($args)
    if ([Console]::IsInputRedirected) {
      $rerunInput = [System.IO.StreamReader]::new([Console]::OpenStandardInput(), [System.Text.UTF8Encoding]::new($false))
      $OutputEncoding = [System.Text.UTF8Encoding]::new($false)
      $rerunInput.ReadToEnd() | & $rerunCtl @rerun
      $rerunStatus = $LASTEXITCODE
    }
  } catch { }
  exit $rerunStatus
}

if (-not $env:NGTERM_SESSION_ID) { exit 0 }

$statusWrapper = $env:NGTERM_STATUS_WRAPPER
if (-not $statusWrapper) { $statusWrapper = Join-Path $PSScriptRoot 'ngterm-agent-status.ps1' }

. (Join-Path $PSScriptRoot 'agent-owner.ps1')

if (Test-Worker) { exit 0 }

# The hook payload on stdin as UTF-8, or '' when none arrives within `$milliseconds`.
function Read-Payload([int] $milliseconds) {
  try {
    $reader = New-Object System.IO.StreamReader([Console]::OpenStandardInput(), (New-Object System.Text.UTF8Encoding $false))
    $read = $reader.ReadToEndAsync()
    if ($read.Wait($milliseconds)) { return $read.Result }
  } catch { }
  return ''
}

# Pipes `$payload` to `ngtermctl agent hook claude <event>`, the pane addressed as the status wrapper addresses it.
function Send-AgentHook([string] $hookEvent, [string] $payload) {
  $ngtermctl = 'ngtermctl'
  if ($env:NGTERMCTL) {
    $ngtermctl = $env:NGTERMCTL
  } elseif ((Get-Variable -Name NgtermctlBaked -ValueOnly -ErrorAction SilentlyContinue)) {
    $ngtermctl = $NgtermctlBaked
  }
  $cli = @('agent', 'hook', 'claude', $hookEvent, '--target', $env:NGTERM_SESSION_ID)
  if ($env:NGTERM_PANE) { $cli += @('--pane', $env:NGTERM_PANE) }
  if ($env:NGTERM_PANE_ID) { $cli += @('--pane-id', $env:NGTERM_PANE_ID) }
  if ($env:NGTERM_SOCKET) { $cli += @('--socket', $env:NGTERM_SOCKET) }
  try {
    # a `New-Object` encoding is wrapped, which Windows PowerShell 5.1 does not take for a native command's input
    $OutputEncoding = [System.Text.UTF8Encoding]::new($false)
    $payload | & $ngtermctl @cli *> $null
  } catch { }
}

$payload = ''
if ([Console]::IsInputRedirected) { $payload = Read-Payload 2000 }
$data = $null
try { $data = ConvertFrom-Json -InputObject $payload -ErrorAction Stop } catch { }

if ($args.Count -gt 0 -and ($args[0] -ceq 'active' -or $args[0] -ceq 'blocked') -and
  $env:CLAUDE_CODE_ENTRYPOINT -ceq 'cli' -and
  @('UserPromptSubmit', 'PermissionRequest') -ccontains $data.hook_event_name) {
  if ($data.hook_event_name -ceq 'PermissionRequest' -or -not $data.agent_id) {
    Send-AgentHook $data.hook_event_name $payload
  }
}

if ($data.agent_id) {
  if ($args.Count -gt 0 -and $args[0] -ceq 'active') { $args = @($args) + @('--if-idle') }
} elseif ($args.Count -gt 0 -and $args[0] -ceq 'completed' -and $data.hook_event_name -ceq 'Stop') {
  foreach ($task in $data.background_tasks) {
    $kinds = if ($env:NGTERM_CLAUDE_IGNORE_SHELLS -ceq '1') { @('subagent', 'workflow') } else { @('subagent', 'workflow', 'shell') }
    if ($task.status -ceq 'running' -and $kinds -ccontains $task.type) {
      $args = @('active', '--blink')
      break
    }
  }
}

try { & $statusWrapper @args *> $null } catch { }
exit 0
