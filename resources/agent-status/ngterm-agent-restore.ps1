# ngterm-agent-restore — keep a pane's restore pin on the Claude Code conversation or the Pi session it is in (Windows).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File ngterm-agent-restore.ps1 claude start   # Claude Code SessionStart
#   powershell -NoProfile -ExecutionPolicy Bypass -File ngterm-agent-restore.ps1 claude prompt  # Claude Code UserPromptSubmit
#   powershell -NoProfile -ExecutionPolicy Bypass -File ngterm-agent-restore.ps1 claude end     # Claude Code SessionEnd
#   powershell -NoProfile -ExecutionPolicy Bypass -File ngterm-agent-restore.ps1 pi start|prompt|end   # Pi
#
# The Windows form of ngterm-agent-restore.sh, for Windows PowerShell 5.1 and PowerShell 7; that script's header
# holds what it pins, what it skips and why. One difference: Windows PowerShell 5.1 has no `||`, so a PowerShell pane's
# pin is
#
#   claude --resume <session_id> <options>; if (-not $?) { claude <options> }
#
# which both PowerShells take: `$?` is false after a native command that exits non-zero. A Git Bash or Command Prompt
# pane ($env:NGTERM_SHELL) gets the POSIX form. Pi's is
# `pi --session "<session file>" <flags>`, which Git Bash and Command Prompt take too: Pi starts a new session itself
# when the file is gone. A path with a character that double quotes expand or end at in one of the three goes into
# single quotes, which Command Prompt does not know. A path that those do not hold either is pinned by the session's
# UUID, which Pi does not find when the session got no message.
#
# ngterm's chat view: each start and each end also pipe the payload to `ngtermctl agent hook claude SessionStart|SessionEnd`
# (Pi's also UserPromptSubmit) under the same guards, as the POSIX form does. The payload is read and handed on as
# UTF-8 whatever the console's code page, so a path arrives as the agent wrote it.
#
# As a hook it must never disturb the agent: no output, always exit 0, and outside ngterm (NGTERM_SESSION_ID unset)
# it does nothing. The payload is matched with a regular expression, as the POSIX form does with bash's.
#
# ngtermctl resolution: $env:NGTERMCTL, else the path the installer bakes in ($NgtermctlBaked), else `ngtermctl` on
# PATH.

trap { exit 0 }

# A background job of Claude Code's daemon (CLAUDE_JOB_DIR is set: Claude Code moves a conversation there on
# /background or on a Left arrow at its empty prompt) has the daemon's NGTERM_*, which name the pane the daemon was
# started in: a session long gone, or another one's. `ngtermctl agent rerun` finds the pane that holds this
# conversation from the payload and runs this hook again as that pane; with none it runs nothing, silently. A prompt has
# nothing to do there: a job goes on with a conversation that is not new.
if ($env:CLAUDE_JOB_DIR -and $args.Count -gt 1 -and $args[1] -ceq 'prompt') { exit 0 }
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

$agent = if ($args.Count -gt 0) { $args[0] } else { '' }
$hookEvent = if ($args.Count -gt 1) { $args[1] } else { '' }

$payload = ''
if ([Console]::IsInputRedirected) {
  try {
    $reader = New-Object System.IO.StreamReader([Console]::OpenStandardInput(), (New-Object System.Text.UTF8Encoding $false))
    $read = $reader.ReadToEndAsync()
    if ($read.Wait(5000)) { $payload = $read.Result }
  } catch { }
}

# A top-level string field of the payload. The key must not follow a backslash: a key quoted inside a string value is
# escaped (\"session_id\"), so the match cannot come from a message or a path. Claude Code writes the ids first.
function Get-StringField([string] $name) {
  $pattern = '(^|[^\\])"' + [regex]::Escape($name) + '"\s*:\s*"([^"\\]*)"'
  if ($payload -cmatch $pattern) { return $Matches[2] }
  return $null
}

function Get-SessionId {
  $id = Get-StringField 'session_id'
  if ($id -and $id -cmatch '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$') {
    return $id
  }
  return $null
}

function Get-Ngtermctl {
  if ($env:NGTERMCTL) { return $env:NGTERMCTL }
  $baked = Get-Variable -Name NgtermctlBaked -ValueOnly -ErrorAction SilentlyContinue
  if ($baked) { return $baked }
  return 'ngtermctl'
}

# A native program gets the quotes of an argument only escaped, which Windows PowerShell 5.1 leaves to its caller.
function Protect-Quotes([string] $program, [string[]] $words) {
  $passing = Get-Variable -Name PSNativeCommandArgumentPassing -ValueOnly -ErrorAction SilentlyContinue
  $native = (Get-Command $program -ErrorAction SilentlyContinue).CommandType -eq 'Application'
  if (-not $native -or ($passing -and $passing -ne 'Legacy')) { return $words }
  # the backslashes before a quote or at the end of a quoted word count double
  return $words -replace '(\\*)"', '$1$1\"' -replace '^(.*\s.*?)(\\+)$', '$1$2$2'
}

function Invoke-Restore([string[]] $restoreArgs) {
  $ngtermctl = Get-Ngtermctl
  $restoreArgs = Protect-Quotes $ngtermctl $restoreArgs
  $cli = @('session', 'restore') + $restoreArgs + @('--target', $env:NGTERM_SESSION_ID)
  if ($env:NGTERM_PANE_ID) { $cli += @('--pane-id', $env:NGTERM_PANE_ID) }
  if ($env:NGTERM_SOCKET) { $cli += @('--socket', $env:NGTERM_SOCKET) }
  $script:restored = $false
  try {
    $null | & $ngtermctl @cli *> $null
    $script:restored = $LASTEXITCODE -eq 0
  } catch { }
}

# The user ended the pane's agent. An ngterm from before `--ended` gets the clear it knows.
function Invoke-Ended {
  Invoke-Restore @('--ended', $agent)
  if (-not $script:restored) { Invoke-Restore @('--clear') }
}

# Pipes the payload to `ngtermctl agent hook <agent> <event>`, the pane addressed as the status hooks address it.
function Send-AgentHook([string] $agentEvent) {
  $ngtermctl = Get-Ngtermctl
  $cli = @('agent', 'hook', $agent, $agentEvent, '--target', $env:NGTERM_SESSION_ID)
  if ($env:NGTERM_PANE) { $cli += @('--pane', $env:NGTERM_PANE) }
  if ($env:NGTERM_PANE_ID) { $cli += @('--pane-id', $env:NGTERM_PANE_ID) }
  if ($env:NGTERM_SOCKET) { $cli += @('--socket', $env:NGTERM_SOCKET) }
  try {
    # a `New-Object` encoding is wrapped, which Windows PowerShell 5.1 does not take for a native command's input
    $OutputEncoding = [System.Text.UTF8Encoding]::new($false)
    $payload | & $ngtermctl @cli *> $null
  } catch { }
}

# The line that resumes conversation $id, else starts a new Claude Code, both with $options (each after a space), for the
# shell that will run it. With options, the line of a background job attaches to the job between the two.
function Get-ClaudeLine([string] $id, [string] $options) {
  $shell = ($env:NGTERM_SHELL -split '[/\\]')[-1]
  $job = if ($options) { ("$env:CLAUDE_JOB_DIR" -split '[/\\]')[-1] }
  $commands = @("claude --resume $id$options")
  if ($job -cmatch '^[0-9A-Za-z_][0-9A-Za-z_-]{0,15}$') { $commands += "claude attach $job" }
  if ($shell -and $shell -notmatch '^(pwsh|powershell)') { return ($commands + "claude$options") -join ' || ' }
  return ($commands -join '; if (-not $?) { ') + "; if (-not `$?) { claude$options" + (' }' * $commands.Count)
}

# What the pin of conversation $id was made with: `new` until its first prompt, the permission mode and the model.
function Get-StateFile([string] $id) {
  return Join-Path ([System.IO.Path]::GetTempPath()) "ngterm-claude-pin-$id"
}

function Read-State([string] $file) {
  $lines = @(try { [System.IO.File]::ReadAllLines($file) } catch { })
  return @{ new = "$($lines[0])"; mode = "$($lines[1])"; model = "$($lines[2])" }
}

function Write-State([string] $file, $state) {
  try { [System.IO.File]::WriteAllLines($file, [string[]] @($state.new, $state.mode, $state.model)) } catch { }
}

# What a /clear or a /resume hands to the next conversation of the same process.
function Get-HandoverFile {
  $pane = if ($env:NGTERM_PANE_ID) { $env:NGTERM_PANE_ID } else { "$($env:NGTERM_SESSION_ID)-$($env:NGTERM_PANE)" }
  return Get-StateFile $pane
}

# The options that the pin repeats, for the shell of the pane; nothing from an ngtermctl that does not know the command.
function Get-AgentOptions($state) {
  $ngtermctl = Get-Ngtermctl
  $cli = @('agent', 'options', 'claude')
  if ($state.mode) { $cli += @('--permission-mode', $state.mode) }
  if ($state.model) { $cli += @('--model', $state.model) }
  $encoding = $null
  try {
    $encoding = [Console]::OutputEncoding
    [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
  } catch { }
  try {
    $options = $null | & $ngtermctl @cli 2> $null
    if ($LASTEXITCODE -eq 0) { return "$options" }
  } catch { } finally {
    if ($encoding) { try { [Console]::OutputEncoding = $encoding } catch { } }
  }
  return ''
}

# Pins conversation $id; $condition is one for `session restore`.
function Set-ClaudePin([string] $id, $state, [string[]] $condition) {
  $options = Get-AgentOptions $state
  if ($options) {
    Invoke-Restore (@(Get-ClaudeLine $id " $options") + $condition)
    if ($script:restored) { return }
  }
  Invoke-Restore (@(Get-ClaudeLine $id '') + $condition)
}

function Invoke-ClaudeHook {
  if ($env:CLAUDE_CODE_ENTRYPOINT -cne 'cli') { return }
  if (Get-StringField 'agent_id') { return }
  switch -CaseSensitive ($hookEvent) {
    'start' {
      Send-AgentHook 'SessionStart'
      $id = Get-SessionId
      if (-not $id) { return }
      $file = Get-StateFile $id
      $source = Get-StringField 'source'
      $handover = Get-HandoverFile
      $from = switch -CaseSensitive ($source) { 'compact' { $file } 'startup' { '' } default { $handover } }
      $state = Read-State $from
      # a /resume, whose conversation can be in plan mode now
      if ($source -ceq 'resume' -and $state.mode -cne 'plan' -and (Test-Path -LiteralPath $handover)) {
        $state.mode = 'default'
      }
      Remove-Item -LiteralPath $handover -Force -ErrorAction SilentlyContinue
      $mode = Get-StringField 'permission_mode'
      if ($mode) { $state.mode = $mode }
      $model = Get-StringField 'model'
      if ($model -and @('clear', 'compact') -ccontains $source) { $state.model = $model }
      $state.new = if ($source -ceq 'startup') { 'new' } else { '' }
      Write-State $file $state
      $condition = @(if ($state.new) { '--if-pin'; $id })
      Set-ClaudePin $id $state $condition
    }
    'prompt' {
      $id = Get-SessionId
      if (-not $id) { return }
      $file = Get-StateFile $id
      if (-not (Test-Path -LiteralPath $file)) { return }
      $state = Read-State $file
      $mode = Get-StringField 'permission_mode'
      if (-not $mode) { $mode = $state.mode }
      if (-not $state.new -and $mode -ceq $state.mode) { return }
      $state.new = ''
      $state.mode = $mode
      Write-State $file $state
      Set-ClaudePin $id $state @()
    }
    'end' {
      Send-AgentHook 'SessionEnd'
      $id = Get-SessionId
      $reason = Get-StringField 'reason'
      $handover = Get-HandoverFile
      Remove-Item -LiteralPath $handover -Force -ErrorAction SilentlyContinue
      if ($id) {
        $file = Get-StateFile $id
        if (@('clear', 'resume') -ccontains $reason -and (Test-Path -LiteralPath $file)) {
          Write-State $handover (Read-State $file)
        }
        Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue
      }
      if ($reason -ceq 'prompt_input_exit' -or $reason -ceq 'logout') { Invoke-Ended }
    }
  }
}

# Pins the pane to the Pi session of the payload. A `$new` one leaves the pin of another session.
function Set-PiPin($session, [bool] $new) {
  $file = $session.transcript_path
  # escapes, as Windows PowerShell 5.1 misreads such a character in a file with no byte order mark
  $name = if ($file -and $file -notmatch '[$`%!"\u201c-\u201e]|\\\\') { '"' + $file + '"' }
  elseif ($file -and $file -notmatch "['\u2018-\u201b]") { "'$file'" }
  else { Get-SessionId }
  if (-not $name) { return }
  $condition = @(if ($new) { '--if-pin'; $name })
  if ($null -ne $session.flags) {
    $flags = if ($session.flags) { " $($session.flags)" } else { '' }
    Invoke-Restore (@("pi --session $name$flags") + $condition)
    if ($script:restored) { return }
  }
  Invoke-Restore (@('--clear') + $condition)
}

function Invoke-PiHook {
  . (Join-Path $PSScriptRoot 'agent-owner.ps1')
  if (Test-Worker) { return }
  # A Windows path is escaped in the JSON, so the field is decoded, not matched
  $session = $payload | ConvertFrom-Json
  $new = $session.source -ceq 'startup'
  switch -CaseSensitive ($hookEvent) {
    'start' {
      Send-AgentHook 'SessionStart'
      Set-PiPin $session $new
    }
    'prompt' {
      Send-AgentHook 'UserPromptSubmit'
      if ($new) { Set-PiPin $session $false }
    }
    'end' {
      Send-AgentHook 'SessionEnd'
      if ((Get-StringField 'reason') -ceq 'quit') { Invoke-Ended }
    }
  }
}

try {
  switch -CaseSensitive ($agent) {
    'claude' { Invoke-ClaudeHook *> $null }
    'pi' { Invoke-PiHook *> $null }
  }
} catch { }
exit 0
