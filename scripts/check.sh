#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo fmt --all -- --check
for features in '' s3; do
  cargo clippy --locked --all-targets --features "$features" -- -D warnings
  cargo test --locked --release --features "$features" -- --test-threads=2
done
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --features s3
