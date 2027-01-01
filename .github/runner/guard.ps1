$repo = 'fabien-joubert/newlin-backup'
if ($env:GITHUB_REPOSITORY -cne $repo -or
    $env:GITHUB_REF -cne 'refs/heads/main' -or
    $env:GITHUB_WORKFLOW_REF -cne "$repo/.github/workflows/ci.yml@refs/heads/main" -or
    $env:GITHUB_EVENT_NAME -cnotin @('push', 'workflow_dispatch')) {
    throw 'Only the Newlin main CI workflow may run here.'
}
