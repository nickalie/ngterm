# The ancestor walk the Windows status adapters share (ngterm-claude-status.ps1, ngterm-agy-status.ps1,
# ngterm-copilot-status.ps1), dot-sourced by each: the Windows form of agent-owner.sh. A worker agent spawned from
# inside a session inherits the spawner's NGTERM_* environment, so its own hooks would repaint the SPAWNER's row. The
# hook is a descendant of the agent that fired it, so exactly one agent between here and the pane means "I am the
# pane's agent"; a second one means another agent spawned mine, so stay silent. Test-Worker reads the process table
# (Win32_Process) and fails OPEN: an unreadable or severed chain is not a worker.

# exact names, not a pattern: the union of the hook-driven agents and the shell integration's NGTERM_AGENT_RE
# default, as in the POSIX form; keep the lists in sync. An overridden NGTERM_AGENT_RE extends the set, matched
# against the same image name; an expression .NET cannot compile lands on "not an agent", keeping the walk fail-open.
$agentNames = @('claude', 'codex', 'agy', 'copilot', 'kimi', 'opencode', 'pi', 'omp', 'gemini', 'cursor-agent', 'aider', 'crush', 'goose')

function Test-Agent([string] $name) {
  if ($agentNames -contains $name) { return $true }
  if ($env:NGTERM_AGENT_RE) {
    try { if ($name -cmatch $env:NGTERM_AGENT_RE) { return $true } } catch { }
  }
  return $false
}

# The file name of a path or command-line token without a trailing `.exe`.
function Get-BaseName([string] $path) {
  $leaf = ($path -split '[\\/]')[-1]
  return ($leaf -replace '\.exe$', '')
}

# The argument after the program in a Windows command line (quoted or bare), or nothing.
function Get-HostedScript([string] $commandLine) {
  if ($commandLine -match '^\s*(?:"[^"]*"|\S+)\s+(?:"([^"]*)"|(\S+))') {
    if ($Matches[1]) { return $Matches[1] }
    return $Matches[2]
  }
  return ''
}

# Whether a second agent sits above this hook, between it and the pane: then it is a worker's.
function Test-Worker {
  try {
    $table = @{}
    $processes = Get-CimInstance -ClassName Win32_Process -Property ProcessId, ParentProcessId, Name, CommandLine, CreationDate -ErrorAction Stop
    foreach ($process in $processes) { $table[[int] $process.ProcessId] = $process }
  } catch {
    return $false
  }
  $child = $table[[int] $PID]
  if (-not $child) { return $false }
  $agents = 0
  $previous = ''
  for ($step = 0; $step -lt 8; $step++) {
    $parentId = [int] $child.ParentProcessId
    if ($parentId -le 4) { break } # the idle and system processes: the top
    $process = $table[$parentId]
    if (-not $process) { break }
    if ($process.CreationDate -and $child.CreationDate -and $process.CreationDate -gt $child.CreationDate) { break }
    $base = Get-BaseName $process.Name
    # node/bun-hosted CLIs present as `node ...\cli.js`, so test the script too
    if (@('node', 'bun', 'deno', 'python3', 'python') -contains $base) {
      $hosted = Get-BaseName (Get-HostedScript $process.CommandLine)
      if (Test-Agent $hosted) { $base = $hosted }
    }
    if (Test-Agent $base) {
      if ($base -ne $previous) { $agents++ }
      $previous = $base
    } else {
      $previous = ''
    }
    if ($agents -gt 1) { return $true } # a second agent above mine: I am a worker, not the pane's agent
    # the pane boundary: the app, a headless origin, or the session server that holds a live session's shell.
    # Whatever is above started the origin and is not in the pane.
    if (@('login', 'ngterm', 'ngterm-headless', 'ngterm-session') -contains $base) { break }
    $child = $process
  }
  return $false
}
