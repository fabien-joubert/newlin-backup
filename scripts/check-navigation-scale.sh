#!/bin/sh
# A cargo filter matching zero tests still exits successfully.
set -eu
cd "$(dirname "$0")/.."
log=$(mktemp)
trap 'rm -f -- "$log"' EXIT
test_name=backup::scale::two_million_entries
unset STEADY_NAVIGATION_READ
if ! cargo test --release --locked --lib "$test_name" -- --ignored --exact --nocapture >"$log" 2>&1; then
    cat "$log"
    exit 1
fi
cat "$log"
grep -Fq "test $test_name ... ok" "$log"
grep -Fq "2000000 ordered entries and 300000 children" "$log"
grep -Fq "test result: ok. 1 passed" "$log"
grep -Fq "2000000 preview entries" "$log"
grep -Fq "2000000 restore entries" "$log"
grep -Fq "2000000 verified versions" "$log"
cargo test --release --locked --lib browse::sort::restore::tests::two_million_names -- --ignored --exact --nocapture >"$log" 2>&1 || { cat "$log"; exit 1; }
cat "$log"
grep -Fq "2000000 restore names, 0 subdirectories" "$log"
grep -Fq "2000000 restore names, 2000 subdirectories" "$log"
