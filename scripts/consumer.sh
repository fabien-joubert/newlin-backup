#!/bin/sh
# A separate package with no access to the parent workspace.
set -eu
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'cd / && rm -rf -- "$work"' EXIT
mkdir -p "$work/lib" "$work/src"
cp -R Cargo.toml Cargo.lock README.md PARITY.md GUARANTEES.md src "$work/lib"
cp examples/roundtrip.rs "$work/src/main.rs"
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
cargo run --quiet --release -- write fixture
cargo run --quiet --release -- read fixture
cargo run --quiet --release -- reader fixture
cargo run --quiet --release -- compare fixture
