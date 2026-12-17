---
worth: yes
where: resources/agent-status/ngterm-agent-mail.ps1:55
added: 2026-12-17
---
# The PowerShell pi waiter that Pi kills leaves the pane at code page 65001

The pi form of `ngterm-agent-mail.ps1` sets the console output encoding to UTF-8 and sets the old one again in a
`finally` block. At `session_shutdown`, Pi aborts the idle `--wait` waiter. On Windows this is TerminateProcess, so
the `finally` block does not run and the console of the pane stays at code page 65001. Legacy OEM programs in that
pane can then show incorrect characters.

Do not change the console code page: run `ngtermctl` through `System.Diagnostics.Process` with
`RedirectStandardOutput` and `StandardOutputEncoding = UTF8`, and copy the output to
`[Console]::OpenStandardOutput()`. Also, no test checks the UTF-8 setter or the restore: make the `pi-ctl.ps1` stub of
`the_powershell_mail_adapter_runs_the_pi_forms` record the code page, and run the adapter from a wrapper that sets
code page 437 and records the page after the adapter.
Found by the review of task 2103.
