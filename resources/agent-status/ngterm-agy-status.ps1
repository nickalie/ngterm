# Antigravity CLI (agy) status adapter installed by ngterm's Help ▸ Install Agent Status Hooks command (Windows).
#
# The Windows form of ngterm-agy-status.sh, for Windows PowerShell 5.1 and PowerShell 7; that script's header holds
# the reasoning. In short: agy parses every hook's stdout as one JSON object and requires a decision from PreToolUse
# and Stop, so the reply is written first and the status wrapper's output never reaches agy. A Stop whose payload has
# `"fullyIdle": false` posts active, since agy runs a follow-up turn when its background work ends;
# NGTERM_AGY_IGNORE_BACKGROUND=1 completes the turn anyway. The owner walk (agent-owner.ps1) keeps a worker agy
# silent. As a hook it always exits 0.

$action = ''
if ($args.Count -gt 0) { $action = [string] $args[0] }
$reply = switch -CaseSensitive ($action) {
  'ask' { '{"decision":"allow"}' }
  'stop' { '{"decision":"stop"}' }
  default { '{}' }
}
[Console]::Out.Write($reply + "`n")
[Console]::Out.Flush()

# drained on every action, so agy never writes into a closed pipe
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

switch -CaseSensitive ($action) {
  'invocation' { $state = @('active', '--blink') }
  'ask' { $state = @('blocked') }
  'stop' {
    # a quote inside a JSON string is escaped, so the pattern cannot match text the user typed
    if ($payload -match '"fullyIdle"\s*:\s*false' -and $env:NGTERM_AGY_IGNORE_BACKGROUND -cne '1') {
      $state = @('active', '--blink')
    } else {
      $state = @('completed', '--auto-reset')
    }
  }
  default { exit 0 }
}

# a subagent's hooks run in the root's process with no parent field; an empty lastUserInput is the one sign of a child
if ($state[0] -eq 'active' -and $payload -match '"lastUserInput"\s*:\s*""') { $state += '--if-idle' }

try { & $statusWrapper @state *> $null } catch { }
exit 0
