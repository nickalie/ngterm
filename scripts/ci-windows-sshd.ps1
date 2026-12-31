# Starts the OpenSSH server of a CI runner on 127.0.0.1 with a new key, and prints the ssh command line to it, its words
# separated by "|", as the tests of a viewer of a Windows origin read it (NGTERM_TEST_SSH, crates/ngterm-term/tests).
# It replaces the machine's administrators_authorized_keys: run it on a throwaway machine only.
$ErrorActionPreference = 'Stop'
# a warning, as of a service that starts slowly, would become part of the line that this prints
$WarningPreference = 'SilentlyContinue'
if (-not $env:CI) { throw 'this script changes the OpenSSH server of the machine: it runs on a CI runner only' }
if (-not (Get-Service sshd -ErrorAction SilentlyContinue)) {
    Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0 | Out-Null
}
Set-Service sshd -StartupType Manual
Start-Service sshd
$directory = Join-Path $env:RUNNER_TEMP ([guid]::NewGuid())
New-Item -ItemType Directory $directory | Out-Null
$key = Join-Path $directory 'key'
ssh-keygen -q -t ed25519 -N '' -f $key | Out-Null
if (-not (Test-Path "$key.pub")) { throw 'ssh-keygen made no key' }
# ssh refuses a private key that others can read
icacls.exe $key /inheritance:r /grant:r "${env:USERNAME}:F" | Out-Null
$authorized = Join-Path $env:ProgramData 'ssh\administrators_authorized_keys'
Copy-Item "$key.pub" $authorized
icacls.exe $authorized /inheritance:r /grant '*S-1-5-32-544:F' /grant '*S-1-5-18:F' | Out-Null
$ssh = Join-Path $env:SystemRoot 'System32\OpenSSH\ssh.exe'
$options = @('-i', $key, '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=NUL', '-o', 'LogLevel=ERROR',
    '-o', 'BatchMode=yes', "$env:USERNAME@127.0.0.1")
& $ssh @options 'ver' | Out-Null
if ($LASTEXITCODE -ne 0) { throw "no login on 127.0.0.1: $LASTEXITCODE" }
(@($ssh, '-tt') + $options) -join '|'
