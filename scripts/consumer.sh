#!/bin/sh
# A separate package with no access to the parent workspace.
set -eu
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'cd / && rm -rf -- "$work"' EXIT
mkdir -p "$work/lib" "$work/tests"
cp -R Cargo.toml Cargo.lock README.md PREVIEW.md PARITY.md GUARANTEES.md src "$work/lib"
cp -R tests/portability "$work/tests/"
cd "$work"
cat > Cargo.toml <<'TOML'
[package]
name = "standalone-reader"
edition = "2024"
version = "0.0.0"
[dependencies]
steady-backup = { path = "lib" }
[workspace]
exclude = ["lib"]
TOML
export STEADY_FIXTURE_V5=fixture
for test in exchange::write exchange::read compare; do
    cargo test --quiet --release --test portability -- --ignored --exact "$test"
done

export STEADY_FIXTURE_V5=journal
for step in 0 1 2 3 4 5; do
    STEADY_FIXTURE_STEP=$step cargo test --quiet --release --test portability -- --ignored --exact alternate::append_and_check
done
cargo test --quiet --release --test portability -- --ignored --exact navigation::check_indexes
