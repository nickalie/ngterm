# Sets up the guest of the suite's guest origin (agterm_conformance/guest_origin.py) on a Windows CI runner: an Ubuntu
# distribution in WSL 2 with an sshd, the harness and a staged Linux build. Exits 1 when the setup fails or is not ready
# within -Deadline seconds.
#
#   conformance\tools\setup-wsl-origin.ps1 -Stage target\linux-origin-stage.tar [-Deadline SECONDS]
#
# A wsl.exe call can hang so that no signal ends it, and a runner then waits for the step's process past the step's own
# timeout. So the setup runs in a process outside the step's tree, with no handle of the step's, and this script only
# watches its log. The job ends, and a job on a fresh runner tries again (cross-platform.yml, windows-origin).
#
# Run it on a CI runner or a throwaway VM only: it registers the distribution -Name.
param(
    [Parameter(Mandatory)] [string] $Stage,
    [string] $Name = 'ngterm-origin',
    [int] $Deadline = 300,
    [string] $Worker = ''
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$repo = (Resolve-Path "$PSScriptRoot\..\..").Path

$image = 'https://releases.ubuntu.com/24.04.5/ubuntu-24.04.5-wsl-amd64.wsl'
$imageSha256 = 'bb415d824822c4b878125729af451a5d18fb13d1cf5cbed9a7393ad64ac6039e'

if ($Worker) {
    $env:WSL_UTF8 = '1'
    $status = 1
    try {
        & {
            $file = "$Worker\ubuntu.wsl"
            Write-Output "$(Get-Date -Format T) download"
            curl.exe -fsSL --retry 3 --retry-all-errors --connect-timeout 20 -o $file $image
            if ((Get-FileHash $file -Algorithm SHA256).Hash -ne $imageSha256) { throw "$image has another sha256" }
            # else WSL opens its welcome window at the first install, on the desktop that the UI tests use
            $lxss = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Lxss'
            if (-not (Test-Path $lxss)) { New-Item $lxss -Force | Out-Null }
            Set-ItemProperty $lxss OOBEComplete 1 -Type DWord
            Write-Output "$(Get-Date -Format T) install"
            wsl.exe --install --from-file $file --name $Name --no-launch
            Remove-Item $file
            Write-Output "$(Get-Date -Format T) guest"
            wsl.exe -d $Name -u root --cd $repo -e bash conformance/tools/setup-wsl-origin-guest.sh $Stage.Replace('\', '/')
            Write-Output "$(Get-Date -Format T) ready"
        } *>> "$Worker\setup.log"
        $status = 0
    } catch {
        "$_" >> "$Worker\setup.log"
    } finally {
        Set-Content "$Worker\status.tmp" $status
        Move-Item "$Worker\status.tmp" "$Worker\status"
    }
    exit $status
}

$work = Join-Path ($env:RUNNER_TEMP ?? $env:TEMP) "wsl-origin-$PID"
New-Item -ItemType Directory $work | Out-Null
# the runner ends the processes that carry this variable, and waits for them
$tracked = $env:RUNNER_TRACKING_ID
$env:RUNNER_TRACKING_ID = ''
$words = @(
    '-NoProfile', '-File', "`"$PSCommandPath`"", '-Stage', "`"$Stage`"", '-Name', $Name, '-Worker', "`"$work`""
)
Start-Process pwsh -ArgumentList $words -WindowStyle Hidden -WorkingDirectory $repo
$env:RUNNER_TRACKING_ID = $tracked

$watch = [Diagnostics.Stopwatch]::StartNew()
while (-not (Test-Path "$work\status") -and $watch.Elapsed.TotalSeconds -lt $Deadline) { Start-Sleep -Milliseconds 500 }
if (Test-Path "$work\setup.log") { Get-Content "$work\setup.log" }
if (-not (Test-Path "$work\status")) {
    Write-Output "::warning::the WSL 2 guest was not ready in $Deadline s"
    exit 1
}
$status = [int](Get-Content "$work\status")
Write-Output "the WSL 2 guest: status $status after $([int]$watch.Elapsed.TotalSeconds) s"
exit $status
