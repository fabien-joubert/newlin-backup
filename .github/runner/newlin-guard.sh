#!/bin/bash
set -eu
repo=fabien-joubert/newlin-backup
[[ "$GITHUB_REPOSITORY" == "$repo" ]]
[[ "$GITHUB_REF" == refs/heads/main ]]
[[ "$GITHUB_WORKFLOW_REF" == "$repo/.github/workflows/ci.yml@refs/heads/main" ]]
[[ "$GITHUB_EVENT_NAME" == push || "$GITHUB_EVENT_NAME" == workflow_dispatch ]]
