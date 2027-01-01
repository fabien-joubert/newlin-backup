#!/bin/bash
set -eu
export PATH="$HOME/.cargo/bin:$PATH"
export ACTIONS_RUNNER_HOOK_JOB_STARTED=/usr/local/bin/newlin-guard.sh
test -x "$ACTIONS_RUNNER_HOOK_JOB_STARTED"
test "$(id -un)" = runner
test ! -e /mnt/c/Users
exec ./run.sh
