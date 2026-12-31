#!/bin/sh
# Cross the frozen release with the checkout in both directions. Each read
# also appends a snapshot, so give it a private disposable copy.
set -eu
cd "$(dirname "$0")/.."
work=$(mktemp -d)
work=$(cd "$work" && pwd)
trap 'rm -rf -- "$work"' EXIT
# Append the exact commit of every supported release to this list.
releases="ca5246c76d0ba52f13f8c73ee9067db9c251460f" # v0.6.0
for base in $releases; do
    echo "Checking V3 release $base against $(git rev-parse HEAD)"
    if ! git cat-file -e "$base^{commit}" 2>/dev/null; then
        echo "Missing $base. Fetch the full release history before running this check." >&2
        exit 1
    fi
    root="$work/$base"
    mkdir -p "$root/base"
    git archive --output="$root/base.tar" "$base"
    tar -xf "$root/base.tar" -C "$root/base"
    cp examples/alternate.rs "$root/base/examples/"
    run() (
        # Keep the reference binary isolated even with a shared Cargo target.
        if [ "$1" = "$root/base" ]; then
            export CARGO_TARGET_DIR="$root/base/target"
        fi
        cd "$1"
        shift
        example=$1
        shift
        cargo run --locked --quiet --release --example "$example" -- "$@"
    )
    # Add a test driver only. The frozen production code stays byte-identical.
    cat scripts/navigation_s3.rs >> "$root/base/src/s3_tests.rs"
    (cd "$root/base" && CARGO_TARGET_DIR="$root/base/target" cargo test --locked --release --features s3 --lib --no-run --message-format=json > "$root/build.json")
    frozen=$(python3 -c 'import json,sys
binary, = [r["executable"] for r in map(json.loads, sys.stdin) if r.get("executable") and r["target"]["name"] == "steady_backup"]
print(binary)' < "$root/build.json")
    STEADY_FROZEN_S3="$frozen" \
        cargo test --release --locked --features s3 --lib s3::tests::frozen_s3_interop -- --ignored --exact
    for direction in older-writes newer-writes; do
        echo "V3: $direction"
        if [ "$direction" = older-writes ]; then
            from="$root/base"
            to=.
        else
            from=.
            to="$root/base"
        fi
        run "$from" roundtrip write "$root/$direction"
        run "$to" roundtrip read "$root/$direction"
        run "$to" roundtrip reader "$root/$direction"
        echo "V3: compare $direction"
        run . roundtrip compare "$root/$direction"
        for secret in key password; do
            for step in 0 1 2 3 4 5; do
                case "$step" in
                    0|2|4) side=$from ;;
                    *) side=$to ;;
                esac
                echo "$base $direction $secret step=$step writer/reader=$side"
                run "$side" alternate "$root/$direction-$secret" "$step" "$secret"
            done
            run . navigation_check "$root/$direction-$secret" "$secret" "$root/without-index-$direction-$secret"
        done
    done
done

# Exercise the read-only examples and the new sources in the distributable crate.
cargo build --locked --release --lib
release_dir="${CARGO_TARGET_DIR:-target}/release"
rustdoc --edition 2024 --test SALVAGE.md -L "dependency=$release_dir/deps" \
    --extern "steady_backup=$release_dir/libsteady_backup.rlib"
rustdoc --edition 2024 --test NAVIGATION.md -L "dependency=$release_dir/deps" \
    --extern "steady_backup=$release_dir/libsteady_backup.rlib"
rustdoc --edition 2024 --test DIFF.md -L "dependency=$release_dir/deps" \
    --extern "steady_backup=$release_dir/libsteady_backup.rlib"
rustdoc --edition 2024 --test INTEGRITY.md -L "dependency=$release_dir/deps" \
    --extern "steady_backup=$release_dir/libsteady_backup.rlib"
# Execute the two examples together, including the documented second backup.
# Use an isolated directory and binary content so a text conversion cannot pass.
guide="$work/guide"
mkdir -p "$guide/documents" "$guide/objects"
for action in backup restore; do
    sed -n '/^```rust,no_run$/,/^```$/ { /^```/d; s/^fn /pub fn /; p; }' \
        "scripts/manual/guide/$action.md" > "$guide/$action.rs"
done
sed 's/Repository::init(/Repository::open(/' "$guide/backup.rs" > "$guide/again.rs"
cat > "$guide/main.rs" <<'RS'
mod backup;
mod again;
mod restore;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let password = b"disposable test password";
    let path = "documents/example";
    let bytes = [0, 255, 13, 10, 128];
    std::fs::write(path, bytes)?;
    let first = backup::backup(password)?;
    std::fs::write(path, b"changed")?;
    let second = again::backup(password)?;
    assert_ne!(first, second);
    restore::restore(password, first)?;
    assert_eq!(std::fs::read("restored/example")?, bytes);
    assert_eq!(std::fs::read(path)?, b"changed");
    Ok(())
}
RS
rustc --edition 2024 "$guide/main.rs" -L "dependency=$release_dir/deps" \
    --extern "steady_backup=$release_dir/libsteady_backup.rlib" -o "$guide/roundtrip"
(cd "$guide" && ./roundtrip)
echo "Offline guide round trip passed"

cargo package --locked --list --allow-dirty > "$work/package-files"
if grep -F '/__pycache__/' "$work/package-files"; then
    echo "Generated Python bytecode in package" >&2
    exit 1
fi
for source in SALVAGE.md examples/alternate.rs src/salvage.rs tests/salvage.rs \
    NAVIGATION.md examples/navigation_check.rs scripts/navigation_s3.rs scripts/check-navigation-scale.sh src/browse/*.rs tests/navigation.rs \
    PUBLICATION-PROOF.md scripts/manual/publication-run.txt src/publication*.rs \
    AUDIT-PROOF.md scripts/manual/audit-run.txt INTEGRITY.md src/audit/*.rs src/parity/scrub.rs tests/integrity.rs \
    PROOFS.md scripts/check-entries.py scripts/manual/proof-run.txt src/assembly.rs src/assembly_tests.rs src/pack/*.rs \
    PARITY-PROOF.md scripts/manual/parity-run.txt src/parity/weights.rs src/parity/weights_tests.rs src/parity/erasure_tests.rs \
    DIFF.md src/diff/*.rs src/diff/bytes/*.rs tests/diff.rs \
    scripts/manual/reference.py scripts/manual/dependencies.json \
    scripts/manual/guide/*.md scripts/manual/figures/*.svg; do
    grep -Fx "$source" "$work/package-files" >/dev/null || {
        echo "Missing from package: $source" >&2
        exit 1
    }
done
