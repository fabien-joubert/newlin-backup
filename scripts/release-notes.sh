#!/bin/sh
# Read data only from the package verified by CI. Never run packaged code.
set -eu
[ "$#" -eq 1 ] || { echo 'Expected a steady-backup-X.Y.Z.crate file' >&2; exit 1; }
file=$1
name=${file##*/}
version=$(printf '%s\n' "$name" | sed -nE 's/^steady-backup-([0-9]+\.[0-9]+\.[0-9]+)\.crate$/\1/p')
[ -n "$version" ] && [ "$name" = "steady-backup-$version.crate" ] || exit 1
package=steady-backup-$version
manifest=$(tar -xOzf "$file" "$package/Cargo.toml.orig")
lib=$(tar -xOzf "$file" "$package/src/lib.rs")
changes=$(tar -xOzf "$file" "$package/CHANGELOG.md")
actual=$(printf '%s\n' "$manifest" | awk '/^\[package\]/{pkg=1; next} /^\[/{pkg=0} pkg && /^version = /{gsub(/"/, "", $3); print $3}')
[ "$actual" = "$version" ] || { echo 'Package version mismatch' >&2; exit 1; }
format=$(printf '%s\n' "$lib" | sed -nE 's/^pub const FORMAT: u16 = ([0-9]+);$/\1/p')
case "$format" in ''|*[!0-9]*) echo 'Missing or ambiguous storage format' >&2; exit 1;; esac
section=$(printf '%s\n' "$changes" | awk -v heading="## $version" '
    /^## / {active=($0 == heading); if (active) count++; next}
    active {print; if (NF) text=1}
    END {if (count != 1 || !text) exit 1}
') || { echo 'Expected one nonempty change log entry for this package' >&2; exit 1; }
printf '## steady-backup %s\n\n' "$version"
printf '**Storage format %s is experimental.**\n' "$format"
printf '%s\n\n' "$section"
printf 'Use Git tag `v%s` with Cargo. The MPL-2.0 source package is also available at `ghcr.io/fabien-joubert/steady-backup:%s`.\n' "$version" "$version"
