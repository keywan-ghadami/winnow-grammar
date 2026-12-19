#!/bin/sh
# Every `grammar! { }` of the crate's tests, ui tests, benches and examples,
# expanded by the port and by the macro, compared as tokens; and the verdicts
# of `check` compared line by line.
#
#     nikaia/compare.sh [NIKAIA]     (NIKAIA: the compiler, default `nikaia`)
#
# The macro's side is its generator run inside rustc (`oracle/inrustc`), as
# `grammar!` runs: what it turns into text (the condition of a guard in its
# message) is printed there as rustc prints it, which no program outside
# rustc does. `oracle diff` reads both sides as tokens and compares them.
#
# Writes nikaia/target/compare/{expand,check}.log; prints the counts and
# every block that differs.
nk=${1:-nikaia}
here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
oracle="$here/oracle/target/release/oracle"
out="$here/target/compare"
macro="$out/macro"
rm -rf "$macro"
mkdir -p "$macro"
: > "$out/expand.log"
: > "$out/check.log"
: > "$out/list.txt"
for f in "$root"/tests/*.rs "$root"/tests/ui/*.rs "$root"/benches/*.rs "$root"/benches/shared/*.rs "$root"/examples/*.rs; do
	grep -q 'grammar!' "$f" && echo "$f" >> "$out/list.txt"
done
# `nikaia run` regenerates the package's contracts, proofs and lock; they are
# put back as they were when this script ends, whatever their state was.
gen="nikaia.contracts nikaia.derived nikaia.lock nikaia.proofs"
saved="$out/saved"
rm -rf "$saved"
mkdir -p "$saved"
for g in $gen; do cp -p "$here/$g" "$saved/$g"; done
restore() { for g in $gen; do cp -p "$saved/$g" "$here/$g"; done; }
trap restore EXIT
(cd "$here/oracle" && cargo build -q --release) || exit 1
touch "$here/oracle/inrustc/run/src/main.rs"
(cd "$here/oracle/inrustc" && ORACLE_LIST="$out/list.txt" ORACLE_OUT="$macro" cargo build -q -p oracle-inrustc-run) || exit 1
cd "$here"
n=0
while read -r f; do
	"$nk" run -- expand "$f" > "$out/ours.txt" 2> "$out/ours-err.txt"
	"$oracle" diff "$macro/$n.txt" "$out/ours.txt" | sed "s|^#|$f #|" >> "$out/expand.log" 2>&1
	"$nk" run -- check "$f" > "$out/ours-check.txt" 2> "$out/ours-err.txt"
	if cmp -s "$out/ours-check.txt" "$macro/$n.check.txt"; then
		echo "$f: same" >> "$out/check.log"
	else
		echo "$f: differs" >> "$out/check.log"
		diff "$macro/$n.check.txt" "$out/ours-check.txt" | head -6 >> "$out/check.log"
	fi
	n=$((n + 1))
done < "$out/list.txt"
echo "expand: $(grep -c ': same' "$out/expand.log") same, $(grep -c ': differs' "$out/expand.log") differ"
echo "check: $(grep -c ': same' "$out/check.log") files same, $(grep -c ': differs' "$out/check.log") differ"
grep -A2 ': differs' "$out/expand.log" | head -40
grep -A6 ': differs' "$out/check.log" | head -40
