# Run once per runner at logon with gh authenticated only on Windows.
param([switch]$LinuxRunner)

$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot
$repo = 'fabien-joubert/newlin-backup'
if ($LinuxRunner) {
    $name = 'newlin-wsl'
    $variable = 'NEWLIN_LINUX_IDLE_AT'
    $listener = Start-Process -FilePath "$env:SystemRoot\System32\wsl.exe" -WindowStyle Hidden -PassThru `
        -ArgumentList '-d Newlin-CI -u runner --cd /home/runner/actions-runner --exec /usr/local/bin/newlin-start.sh'
} else {
    $name = 'newlin-pc'
    $variable = 'NEWLIN_WINDOWS_IDLE_AT'
    $env:PATH = "C:\Program Files\Git\bin;$env:PATH"
    $env:ACTIONS_RUNNER_HOOK_JOB_STARTED = Join-Path $PSScriptRoot 'guard.ps1'
    if (!(Test-Path -LiteralPath $env:ACTIONS_RUNNER_HOOK_JOB_STARTED)) { throw 'Missing job guard' }
    $listener = Start-Process -FilePath "$PSScriptRoot\run.cmd" -WindowStyle Hidden -PassThru
}
$last = ''
while (!$listener.HasExited) {
    $response = gh api "repos/$repo/actions/runners?name=$name"
    $value = '0'
    if ($LASTEXITCODE -eq 0 -and (($response | ConvertFrom-Json).runners | Where-Object {
        $_.name -eq $name -and $_.status -eq 'online' -and !$_.busy
    })) {
        $value = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds().ToString()
    }
    if ($value -ne $last) {
        gh variable set $variable --repo $repo --env newlin-runner --body $value
        if ($LASTEXITCODE -eq 0) { $last = $value }
    }
    Start-Sleep -Seconds 25
}
gh variable set $variable --repo $repo --env newlin-runner --body 0
