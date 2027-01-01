# Install beside run.cmd, outside the checkout. Run at user logon with gh authenticated.
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot
$repo = 'fabien-joubert/newlin-backup'
$env:PATH = "C:\Program Files\Git\bin;$env:PATH"
$env:ACTIONS_RUNNER_HOOK_JOB_STARTED = Join-Path $PSScriptRoot 'guard.ps1'
if (!(Test-Path -LiteralPath $env:ACTIONS_RUNNER_HOOK_JOB_STARTED)) { throw 'Missing job guard' }
$listener = Start-Process -FilePath "$PSScriptRoot\run.cmd" -WindowStyle Hidden -PassThru
$last = ''
while (!$listener.HasExited) {
    $response = gh api "repos/$repo/actions/runners?name=newlin-pc"
    $value = '0'
    if ($LASTEXITCODE -eq 0 -and (($response | ConvertFrom-Json).runners | Where-Object {
        $_.name -eq 'newlin-pc' -and $_.status -eq 'online' -and !$_.busy
    })) {
        $value = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds().ToString()
    }
    if ($value -ne $last) {
        gh variable set NEWLIN_WINDOWS_IDLE_AT --repo $repo --env newlin-runner --body $value
        if ($LASTEXITCODE -eq 0) { $last = $value }
    }
    Start-Sleep -Seconds 25
}
