#!/bin/sh
# The crate's tests, benches and examples, each `grammar! { }` in them
# replaced by the Rust Nikaia's port generates for it, built and run: the
# proof beside the oracle's token comparison that the port writes what the
# macro writes.
#
#     nikaia/transplant.sh [NIKAIA]     (NIKAIA: the compiler, default `nikaia`)
#
# A copy of the crate's committed tree goes to nikaia/target/transplant;
# `cargo test` runs there, its output in nikaia/target/transplant/test.log.
# `tests/ui` stays as it is: those files check the macro's refusals, which
# the oracle compares (`check`).
set -e
nk=${1:-nikaia}
here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
out="$here/target/transplant"
rm -rf "$out"
mkdir -p "$out"
(cd "$root" && git archive HEAD) | tar -x -C "$out" --exclude=nikaia
for f in "$out"/tests/*.rs "$out"/benches/*.rs "$out"/benches/shared/*.rs "$out"/examples/*.rs; do
	(cd "$here" && "$nk" run -- transplant "$f") > "$f.new"
	mv "$f.new" "$f"
done
cd "$out"
cargo test --no-fail-fast --features rayon > test.log 2>&1 || true
grep -E "^test result:|FAILED|^error" test.log | sort | uniq -c
