# ngterm's shell integration for PowerShell 7 (pwsh) and Windows PowerShell 5.1, which Ghostty does not integrate:
# what Ghostty's own integrations (src/shell-integration at LIBGHOSTTY_VT_REV, build/pins.env) do for zsh, bash and
# fish. scripts/stage.sh stages it in ngterm's own resources, as share/ngterm/shell-integration/pwsh/ngterm.ps1.
#
# A live pane's PowerShell loads it from `-NoExit -Command`, after its profiles, as a script block
# (crates/ngterm-core/src/live/shell_integration.rs), so it wraps the profile's prompt instead of replacing it:
#
# - OSC 133 marks: A where the prompt starts (ahead of what the profile's prompt writes to the host), B where its
#   input starts, C when a command line is accepted (through PSReadLine, when it is loaded), with the signature of this
#   shell and a time, and signed as a prompt ahead of D and A, D with the last command's status before the next prompt;
#   a prompt a Ctrl+C stopped (PowerShell takes one late, on a thread of its own, and shows its bare PS> in place of
#   a prompt whose pipeline it stopped before the end) is drawn again with its marks before PSReadLine reads, with
#   the text the wrapped prompt last returned to the shell (PowerShell's own before that, or for text that is only
#   white space), so a prompt whose text shows the status shows the last prompt's form, and the D mark the status of
#   the command before it, once PowerShell's Ctrl+C thread ended, as it flushes the console's input after the stop;
#   a prompt that did not run the one of this script (the user replaced it, a wrapper did not get to it or did not
#   call it) stays as it is, and gets its marks there: D, then P in place of A, as P does not move the cursor, and B;
#   not in a remote session, whose prompt the shell shows;
# - OSC 7 with the working directory, in Ghostty's kitty-shell-cwd form; a Windows path is written with `/` after a
#   leading one (`/C:/Users/me`), any other path as it is; control characters are left out of the host and the path,
#   as Ghostty's integrations do (#14859), so a directory's name cannot end the report and start a sequence of its own;
# - with `title` in GHOSTTY_SHELL_FEATURES: the directory as the title at the prompt, the command line while it runs;
# - with `cursor` there: a blinking bar cursor at the prompt (a steady one with `cursor:steady`), the default shape
#   back while a command runs;
# - in an ngterm pane, a `codex` function that gives each Codex TUI its own process (see it, at the end).
#
# Loading it twice changes nothing. It uses only language syntax, .NET calls and module-qualified cmdlets, so it runs
# under Windows PowerShell 5.1 as well and no alias or function of the user's takes it over. A profile's
# `Set-StrictMode` applies to it and to its wrappers, so what may be unset (a variable, a function) is looked up,
# never read, and the user's strict mode is left as it is.

if (Microsoft.PowerShell.Utility\Get-Variable -Name __NgtermIntegration -Scope Global -ErrorAction Ignore) { return }

# built in a scope of its own, so no variable but this one is left behind
$global:__NgtermIntegration = & {
    $features = @("$env:GHOSTTY_SHELL_FEATURES".Split(','))
    $cursor = $null
    if ($features -like 'cursor*') {
        $cursor = if ($features -contains 'cursor:steady') { 6 } else { 5 }
    }
    $prompt = Microsoft.PowerShell.Management\Get-Item -LiteralPath Function:\prompt -ErrorAction Ignore
    $readLine = Microsoft.PowerShell.Management\Get-Item -LiteralPath Function:\PSConsoleHostReadLine `
        -ErrorAction Ignore
    # the console host, its field that holds the thread a Ctrl+C runs on and the lock it starts that thread under,
    # $null under another host
    $consoleHost = $null
    $breakField = $null
    $hostLock = $null
    foreach ($assembly in [System.AppDomain]::CurrentDomain.GetAssemblies()) {
        if ($assembly.GetName().Name -ne 'Microsoft.PowerShell.ConsoleHost') { continue }
        $type = $assembly.GetType('Microsoft.PowerShell.ConsoleHost')
        if (-not $type) { continue }
        $instance = $type.GetProperty('SingletonInstance', [System.Reflection.BindingFlags]'NonPublic, Static')
        if ($instance) { $consoleHost = $instance.GetValue($null) }
        $lockField = $type.GetField('hostGlobalLock', [System.Reflection.BindingFlags]'NonPublic, Instance')
        if ($consoleHost -and $lockField) { $hostLock = $lockField.GetValue($consoleHost) }
        foreach ($name in '_breakHandlerThread', 'breakHandlerThread') {
            if (-not $breakField) {
                $breakField = $type.GetField($name, [System.Reflection.BindingFlags]'NonPublic, Instance')
            }
        }
    }
    # without the lock, the field can hold a thread that is not started yet, which Join() refuses
    if (-not $hostLock) { $breakField = $null }
    $runningPipeline = [System.Management.Automation.Runspaces.Runspace].GetMethod('GetCurrentlyRunningPipeline',
        [System.Reflection.BindingFlags]'NonPublic, Instance')
    @{
        # the prompt and the line reader this script wraps
        Prompt   = if ($prompt) { $prompt.ScriptBlock } else { $null }
        ReadLine = if ($readLine) { $readLine.ScriptBlock } else { $null }
        # the active line reader that runs the one of this script: that one, or a function of the user's that wraps it;
        # $null without one to wrap
        Reader   = $null
        ActiveReader = {
            $reader = Microsoft.PowerShell.Management\Get-Item -LiteralPath Function:\PSConsoleHostReadLine `
                -ErrorAction Ignore
            if ($reader) { $reader.ScriptBlock }
        }
        # whether a C mark waits for its D
        Running  = $false
        # whether the prompt of this script started for the due prompt, and whether it has not ended since
        Started  = $false
        Pending  = $false
        # whether the wrapped line reader runs, which can run the prompt too (InvokePrompt: Ctrl+L, a transient prompt)
        Reading  = $false
        # the pipeline that runs the due prompt, $null before the prompt of this script started in it
        Run      = $null
        RunningPipeline = $runningPipeline
        # the prompt of this script
        Own      = $null
        ActivePrompt = {
            $active = Microsoft.PowerShell.Management\Get-Item -LiteralPath Function:\prompt -ErrorAction Ignore
            if ($active) { $active.ScriptBlock }
        }
        # whether a Ctrl+C stopped the due prompt: PowerShell drops its text up to the end of the pipeline, thus also
        # after the prompt returned it. If this script's did not start, only its own place as the prompt proves a stop:
        # a prompt of the user's can also leave it out
        Stopped  = {
            $state = $global:__NgtermIntegration
            if (-not $state.Started) { return [object]::ReferenceEquals((& $state.ActivePrompt), $state.Own) }
            if (-not $state.Run) { return $state.Pending }
            "$($state.Run.PipelineStateInfo.State)" -eq 'Stopped'
        }
        # the status the due prompt read, $null before it read it
        Status   = $null
        # the text the wrapped prompt last returned when the shell ran it, which a redraw shows: running it again could
        # hang where a Ctrl+C no longer stops it, so a status the stopped prompt read shows only in the D mark
        Text     = $null
        ConsoleHost = $consoleHost
        BreakField = $breakField
        HostLock = $hostLock
        # when the last line ended, as a FILETIME, 0 before the first one
        Ended    = [long]0
        # the C mark of a line of this shell. Its signature tells ngterm that no shell in a program sent it (own_report
        # in crates/ngterm-core/src/live/shell_integration.rs). Its time, a FILETIME, is the latest one that is before
        # the start of each program of the line. Windows can tell the start of a process 16 ms too early, so a line that
        # was in the input already waits until it is that much later than the programs of the line before
        Start = {
            $state = $global:__NgtermIntegration
            $state.Running = $true
            $now = [System.DateTime]::UtcNow.ToFileTimeUtc()
            if ($now - $state.Ended -lt 160000) {
                [System.Threading.Thread]::Sleep(16)
                $now = [System.DateTime]::UtcNow.ToFileTimeUtc()
            }
            $since = [System.Math]::Max($state.Ended, $now - 160000)
            "$([char]27)]133;C;cmdline_url=ngterm:line=$since$([char]7)"
        }
        # waits for the thread a Ctrl+C runs on to end: once it stopped a prompt it flushes Windows' console input,
        # so keys typed at a redraw before that are lost; PowerShell itself waits so only after a command
        AwaitBreak = {
            $state = $global:__NgtermIntegration
            if ($state.BreakField) {
                # under the lock, as PowerShell's own join reads the field: the field is set before the thread starts
                [System.Threading.Monitor]::Enter($state.HostLock)
                try { $thread = $state.BreakField.GetValue($state.ConsoleHost) }
                finally { [System.Threading.Monitor]::Exit($state.HostLock) }
                if ($thread) { $thread.Join() }
            }
        }
        # whether the codex function's program failed, which its caller's $? cannot show
        CodexFailed = $false
        Title    = $features -contains 'title'
        Cursor   = $cursor
        # the host name the terminal compares with its own: Windows' computer name, gethostname elsewhere
        HostName = if ($env:OS -eq 'Windows_NT') { $env:COMPUTERNAME } else { [System.Net.Dns]::GetHostName() }
        # no command has set the exit code yet in a fresh shell
        ExitCode = {
            Microsoft.PowerShell.Utility\Get-Variable -Name LASTEXITCODE -Scope Global -ValueOnly -ErrorAction Ignore
        }
        # PowerShell's own prompt, for no wrapped prompt, no text of its yet, or text that is only white space
        DefaultText = {
            $location = $ExecutionContext.SessionState.Path.CurrentLocation
            "PS $($location -replace '\p{Cc}', '')$('>' * ($NestedPromptLevel + 1)) "
        }
        # writes what comes before the prompt's text: the last command's D mark, the directory, the title, the cursor
        # and the mark $start (A), ahead of what the wrapped prompt writes to the host itself (Write-Host)
        Begin = {
            param($succeeded, $exitCode, $start)
            $state = $global:__NgtermIntegration
            $esc = [char]27
            $bel = [char]7
            # signed too, on a mark that takes a text: none of the shell's programs has the foreground now. Only the line
            # reader of this script signs the next start, and an import of PSReadLine replaces it
            $marks = if ($state.Reader -and [object]::ReferenceEquals((& $state.ActiveReader), $state.Reader)) {
                "$esc]133;C;cmdline_url=ngterm:prompt$bel"
            } else { '' }
            if ($state.Running) {
                $state.Ended = [System.DateTime]::UtcNow.ToFileTimeUtc()
                # a status the stopped prompt did not read yet is left out, not taken for a success
                $marks += if ($null -eq $succeeded) { "$esc]133;D$bel" }
                elseif ($succeeded) { "$esc]133;D;0$bel" }
                elseif ($exitCode -is [int] -and $exitCode -ne 0) { "$esc]133;D;$exitCode$bel" }
                else { "$esc]133;D;1$bel" }
            }
            $location = $ExecutionContext.SessionState.Path.CurrentLocation
            if ($location.Provider.Name -eq 'FileSystem') {
                $marks += & $state.CwdReport $state.HostName $location.ProviderPath
            }
            if ($state.Title) {
                $title = $location.Path
                if ($HOME -and $title.StartsWith($HOME, [System.StringComparison]::OrdinalIgnoreCase) -and
                    ($title.Length -eq $HOME.Length -or '\/'.Contains($title[$HOME.Length]))) {
                    $title = '~' + $title.Substring($HOME.Length)
                }
                $marks += "$esc]2;$($title -replace '\p{Cc}', '')$bel"
            }
            if ($state.Cursor) { $marks += "$esc[$($state.Cursor) q" }
            [System.Console]::Write("$marks$esc]133;$start$bel")
            # only once its D mark is out, so a redraw after a stop before it still writes the mark
            $state.Running = $false
        }
        # the OSC 7 report of the file system path $path on the host $hostName, without their control characters
        # (C0, DEL and C1): a raw ESC or BEL in a directory's name would end the report early, and what follows would
        # reach the terminal as a sequence of its own, an OSC 52 clipboard write say. Text is written as it is, a
        # backslash in a Unix name included; only a Windows path turns its separators into `/`, after a leading one.
        CwdReport = {
            param([string] $hostName, [string] $path)
            $path = $path -replace '\p{Cc}', ''
            if ($env:OS -eq 'Windows_NT') {
                $path = $path.Replace('\', '/')
                if (-not $path.StartsWith('/')) { $path = "/$path" }
            }
            "$([char]27)]7;kitty-shell-cwd://$($hostName -replace '\p{Cc}', '')$path$([char]7)"
        }
    }
}

function global:prompt {
    # first, before any statement replaces it
    $succeeded = $?
    $state = $global:__NgtermIntegration
    $run = if ($state.RunningPipeline) {
        $state.RunningPipeline.Invoke([System.Management.Automation.Runspaces.Runspace]::DefaultRunspace, $null)
    }
    # a redraw shows the prompt that the shell runs: not one that the line reader runs, and not one in a command line,
    # whose pipeline has the text of that line, and Out-Default after it
    $due = -not $state.Reading -and
        (-not $run -or ($run.Commands.Count -eq 1 -and $run.Commands[0].CommandText -eq 'prompt'))
    if ($due) {
        $state.Run = $run
        $state.Pending = $true
        $state.Started = $true
    }
    $state.Status = $succeeded -and -not $state.CodexFailed
    $state.CodexFailed = $false
    $exitCode = & $state.ExitCode
    & $state.Begin $state.Status $exitCode 'A'
    # the wrapped prompt sees the command's status: its exit code, and $? false through an ignored error
    if ($null -ne $exitCode) { $global:LASTEXITCODE = $exitCode }
    if (-not $state.Status) { Microsoft.PowerShell.Utility\Write-Error -Message 'failed' -ErrorAction Ignore }
    $text = if ($state.Prompt) {
        try {
            -join @(& $state.Prompt)
        } catch {
            # a prompt that fails is not drawn again: the shell's PS> and the line reader stay as they were. A stop
            # never gets here: PowerShell sends it past every catch of a script.
            if ($due) { $state.Pending = $false }
            throw
        }
    } else {
        & $state.DefaultText
    }
    if ($null -ne $exitCode) { $global:LASTEXITCODE = $exitCode }
    if ($state.Prompt -and $due) { $state.Text = $text }
    if ($due) { $state.Pending = $false }
    "$text$([char]27)]133;B$([char]7)"
}

$global:__NgtermIntegration.Own = & $global:__NgtermIntegration.ActivePrompt

if ($global:__NgtermIntegration.ReadLine) {
    function global:PSConsoleHostReadLine {
        # first, as in the prompt: PowerShell keeps the command's status past the prompt
        $succeeded = $?
        $state = $global:__NgtermIntegration
        # it runs, so what replaced it wraps it
        $state.Reader = & $state.ActiveReader
        $esc = [char]27
        $bel = [char]7
        # in a remote session (Enter-PSSession) the shell shows the remote prompt, and the local one never runs
        $remote = $Host -is [System.Management.Automation.Host.IHostSupportsInteractiveSession] -and
            $Host.IsRunspacePushed
        if (-not $remote -and (& $state.Stopped)) {
            # a prompt that draws itself (Write-Host) and returns only a space shows PowerShell's own text instead
            $text = if ($state.Prompt -and "$($state.Text)".Trim()) { $state.Text } else { & $state.DefaultText }
            & $state.AwaitBreak
            # the bare prompt's line cleared first
            [System.Console]::Write("`r$esc[K")
            & $state.Begin $state.Status (& $state.ExitCode) 'A'
            [System.Console]::Write("$text$esc]133;B$bel")
        } elseif (-not $remote -and -not $state.Started) {
            & $state.AwaitBreak
            & $state.Begin ($succeeded -and -not $state.CodexFailed) (& $state.ExitCode) 'P'
            $state.CodexFailed = $false
            [System.Console]::Write("$esc]133;B$bel")
        }
        $state.Reading = $true
        try {
            $line = -join @(& $state.ReadLine)
        } finally {
            # the next prompt is due from here
            $state.Reading = $false
            $state.Started = $false
            $state.Pending = $false
            $state.Run = $null
            $state.Status = $null
        }
        $marks = ''
        if ($state.Cursor) { $marks += "$esc[0 q" }
        if ($line.Trim()) {
            if ($state.Title) { $marks += "$esc]2;$($line -replace '\p{Cc}', '')$bel" }
            $marks += & $state.Start
        }
        [System.Console]::Write($marks)
        $line
    }
    $global:__NgtermIntegration.Reader = & $global:__NgtermIntegration.ActiveReader
}

# Codex's TUI normally attaches to one background daemon shared by every pane, and the daemon starts hooks with the
# environment of the pane that started it, so every Codex's status lands on that pane. Run each TUI in its own process
# instead, which costs control of that session from the Codex apps. Calling the program by its path or a non-empty
# NGTERM_CODEX_KEEP_DAEMON keeps the daemon, and a codex function of the user's is left alone.
#
# Being a function costs what a function costs in PowerShell. A bare `--` is dropped before it sees it, so it needs
# quotes, and the caller's $? and && do not see the program fail, only $LASTEXITCODE and the prompt's D mark do.
if ($env:NGTERM_SESSION_ID -and
    -not (Microsoft.PowerShell.Management\Test-Path -LiteralPath Function:\codex)) {
    function global:codex {
        $codex = Microsoft.PowerShell.Core\Get-Command -Name codex -CommandType Application, ExternalScript `
            -ErrorAction Stop | Microsoft.PowerShell.Utility\Select-Object -First 1
        # PowerShell hands an unquoted a,b over as an array, which @args would split into two arguments
        $forwarded = @(foreach ($argument in $args) {
                if ($argument -is [array]) { $argument -join ',' } else { $argument }
            })
        # a TUI opens with no subcommand, or with `resume` or `fork`; a single lowercase word is taken for a
        # subcommand, so a one-word prompt stays on the daemon. The daemon's own subcommands keep it wherever they sit,
        # as a global option can come first and Codex refuses the flag on them.
        $first = if ($forwarded.Count) { [string]$forwarded[0] } else { '' }
        $own = -not $env:NGTERM_CODEX_KEEP_DAEMON -and
            ($first -ceq 'resume' -or $first -ceq 'fork' -or $first -cnotmatch '^[a-z][a-z-]*$')
        foreach ($argument in $forwarded) {
            # only a quoted one gets here
            if ($argument -ceq '--') { break }
            if ($argument -cin '--no-daemon', '--remote', 'agents', 'queue', 'remote-control', 'app-server' -or
                $argument -clike '--remote=*') {
                $own = $false
            }
        }
        # an older Codex lacks the flag
        if ($own) {
            $own = & $codex --help 2>$null |
                Microsoft.PowerShell.Utility\Select-String -Pattern '--no-daemon' -SimpleMatch -Quiet
        }
        if ($own) { $forwarded = @('--no-daemon') + $forwarded }
        # a function's pipeline input does not reach a program on its own
        if ($MyInvocation.ExpectingInput) { $input | & $codex @forwarded } else { & $codex @forwarded }
        $global:__NgtermIntegration.CodexFailed = $LASTEXITCODE -ne 0
    }
}
