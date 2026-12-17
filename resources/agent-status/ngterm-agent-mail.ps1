# ngterm-agent-mail — hand the pane's mail to the Claude Code or the Pi that runs in it (Windows).
#
#   powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File ngterm-agent-mail.ps1 claude          # PostToolUse
#   powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File ngterm-agent-mail.ps1 claude --wait   # SessionStart, Stop (asyncRewake)
#   powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File ngterm-agent-mail.ps1 pi --wait --agent-pid PID
#   powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File ngterm-agent-mail.ps1 pi --ack ID...
#
# The Pi extension starts the pi forms. They read no payload, and ngtermctl writes the JSON line of the mail as UTF-8.
# A pi waiter stops when the process that --agent-pid names ends, because this adapter stays between Pi and the CLI.
#
# The Windows form of ngterm-agent-mail.sh, for Windows PowerShell 5.1 and PowerShell 7; its header holds what the
# hooks do. The payload is read and handed on as UTF-8 whatever the console's code page, `ngtermctl agent mail` writes
# the hook's answer straight to the streams Claude Code reads, and the exit status is the CLI's: 2 when --wait took
# mail (the CLI has turned the pane's status back to active by then). Unlike the POSIX form it cannot hand its process
# over to ngtermctl, and Windows does not re-parent, so a waiter here does not notice its agent exiting: it ends with
# its claim (the next agent's waiter), its pane, its app or the hook's timeout. Outside ngterm it does nothing and
# exits 0.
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

if (-not $env:NGTERM_SESSION_ID -or -not $env:NGTERM_PANE_ID) { exit 0 }

$ngtermctl = 'ngtermctl'
if ($env:NGTERMCTL) {
  $ngtermctl = $env:NGTERMCTL
} elseif ((Get-Variable -Name NgtermctlBaked -ValueOnly -ErrorAction SilentlyContinue)) {
  $ngtermctl = $NgtermctlBaked
}

if ($args.Count -gt 0 -and $args[0] -eq 'pi') {
  $piStatus = 1
  # the console of the pane keeps this code page after the adapter, so the adapter sets the old one again
  $piEncoding = $null
  try {
    $piEncoding = [Console]::OutputEncoding
    [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
  } catch { }
  try {
    $piCli = @('agent', 'mail') + @($args)
    if ($env:NGTERM_SOCKET) { $piCli += @('--socket', $env:NGTERM_SOCKET) }
    & $ngtermctl @piCli
    $piStatus = $LASTEXITCODE
  } catch { } finally {
    if ($piEncoding) { try { [Console]::OutputEncoding = $piEncoding } catch { } }
  }
  exit $piStatus
}

$payload = ''
if ([Console]::IsInputRedirected) {
  try {
    $stdin = [System.IO.StreamReader]::new([Console]::OpenStandardInput(), [System.Text.UTF8Encoding]::new($false))
    $payload = $stdin.ReadToEnd()
  } catch { }
}
if (-not $payload) { exit 0 }

$cli = @('agent', 'mail') + @($args)
if ($env:NGTERM_SOCKET) { $cli += @('--socket', $env:NGTERM_SOCKET) }

$status = 1
try {
  # a `New-Object` encoding is wrapped, which Windows PowerShell 5.1 does not take for a native command's input
  $OutputEncoding = [System.Text.UTF8Encoding]::new($false)
  $payload | & $ngtermctl @cli
  $status = $LASTEXITCODE
} catch { }
exit $status
