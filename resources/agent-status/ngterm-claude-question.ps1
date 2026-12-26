# Claude Code AskUserQuestion adapter installed by ngterm's Help ▸ Install Agent Status Hooks command (Windows).
#
# The Windows form of ngterm-claude-question.sh, for Windows PowerShell 5.1 and PowerShell 7. It hands the hook payload
# to `ngtermctl agent-question`, whose stdout is the hook's decision; no output leaves the question to Claude. The
# payload is read and handed on as UTF-8 whatever the console's code page.
#
# ngtermctl resolution: $env:NGTERMCTL, else the path the installer bakes in ($NgtermctlBaked), else `ngtermctl` on
# PATH.

if (-not $env:NGTERM_SESSION_ID -or -not $env:NGTERM_PANE_ID) { exit 0 }

$ngtermctl = 'ngtermctl'
if ($env:NGTERMCTL) {
  $ngtermctl = $env:NGTERMCTL
} elseif ((Get-Variable -Name NgtermctlBaked -ValueOnly -ErrorAction SilentlyContinue)) {
  $ngtermctl = $NgtermctlBaked
}

try {
  # a question is held only for a paired phone, so without one the hook does no other work; ngtermctl knows which of
  # the two key files of Windows' sshd is this user's
  $phones = & $ngtermctl phone list
  if ($LASTEXITCODE -ne 0 -or -not $phones -or $phones -eq 'no phones') { exit 0 }

  . (Join-Path $PSScriptRoot 'agent-owner.ps1')
  if (Test-Worker) { exit 0 }

  if (-not [Console]::IsInputRedirected) { exit 0 }
  $stdin = [System.IO.StreamReader]::new([Console]::OpenStandardInput(), [System.Text.UTF8Encoding]::new($false))
  $payload = $stdin.ReadToEnd()
  if (-not $payload) { exit 0 }

  $cli = @('agent-question')
  if ($env:NGTERM_SOCKET) { $cli += @('--socket', $env:NGTERM_SOCKET) }
  # a `New-Object` encoding is wrapped, which Windows PowerShell 5.1 does not take for a native command's input
  $OutputEncoding = [System.Text.UTF8Encoding]::new($false)
  $payload | & $ngtermctl @cli
} catch { }
exit 0
