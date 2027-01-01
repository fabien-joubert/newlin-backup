#!/bin/sh
# Read data only from the package verified by CI. Never run packaged code.
set -eu
[ "$#" -eq 1 ] || { echo 'Expected a newlin-X.Y.Z.crate file' >&2; exit 1; }
file=$1
name=${file##*/}
version=$(printf '%s\n' "$name" | sed -nE 's/^newlin-([0-9]+\.[0-9]+\.[0-9]+)\.crate$/\1/p')
[ -n "$version" ] && [ "$name" = "newlin-$version.crate" ] || exit 1
package=newlin-$version
manifest=$(tar -xOzf "$file" "$package/Cargo.toml.orig")
lib=$(tar -xOzf "$file" "$package/src/lib.rs")
changes=$(tar -xOzf "$file" "$package/CHANGELOG.adoc")
actual=$(printf '%s\n' "$manifest" | awk '/^\[package\]/{pkg=1; next} /^\[/{pkg=0} pkg && /^version = /{gsub(/"/, "", $3); print $3}')
[ "$actual" = "$version" ] || { echo 'Package version mismatch' >&2; exit 1; }
protocol=$(printf '%s\n' "$lib" | sed -nE 's/^pub const PROTOCOL: u16 = ([0-9]+);$/\1/p')
[ "$protocol" = 5 ] || { echo 'Expected protocol V5' >&2; exit 1; }
section=$(printf '%s\n' "$changes" | awk -v heading="== $version" '
    /^== / {active=($0 == heading); if (active) count++; next}
    /^\[\[/ {next}
    active && (NF || text) {print; text=1}
    END {if (count != 1 || !text) exit 1}
') || { echo 'Expected one nonempty change log entry for this package' >&2; exit 1; }
printf '## newlin %s\n\n' "$version"
printf '%s\n' "$section" | sed -E 's/^=== /### /; s@link:([^[]+)\[([^]]+)\]@[\2](\1)@g'
