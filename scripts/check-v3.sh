#!/bin/sh
# Cross the frozen release with the checkout in both directions. Each read
# also appends a snapshot, so give it a private disposable copy.
set -eu
cd "$(dirname "$0")/.."
base=ca5246c76d0ba52f13f8c73ee9067db9c251460f # v0.6.0
if ! git cat-file -e "$base^{commit}" 2>/dev/null; then
    echo "Missing v0.6.0 history. Fetch the v0.6.0 tag before running this check." >&2
    exit 1
fi
work=$(mktemp -d)
work=$(cd "$work" && pwd)
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/base"
git archive --output="$work/base.tar" "$base"
tar -xf "$work/base.tar" -C "$work/base"
run() (
    # Keep the reference binary isolated even with a shared Cargo target.
    if [ "$1" = "$work/base" ]; then
        export CARGO_TARGET_DIR="$work/base/target"
    fi
    cd "$1"
    cargo run --locked --release --example roundtrip -- "$2" "$3"
)
for direction in older-writes newer-writes; do
    echo "V3: $direction"
    if [ "$direction" = older-writes ]; then
        from="$work/base"
        to=.
    else
        from=.
        to="$work/base"
    fi
    run "$from" write "$work/$direction"
    run "$to" read "$work/$direction"
    run "$to" reader "$work/$direction"
done
