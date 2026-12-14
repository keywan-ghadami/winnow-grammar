#!/bin/sh
# Every `grammar! { }` of the crate's tests, ui tests, benches and examples,
# expanded by the port and by the macro (the oracle), compared as tokens; and
# the verdicts of `check` compared line by line.
#
#     nikaia/compare.sh [NIKAIA]     (NIKAIA: the compiler, default `nikaia`)
#
# Writes nikaia/target/compare/{expand,check}.log; prints the counts and
# every block that differs.
nk=${1:-nikaia}
here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
oracle="$here/oracle/target/release/oracle"
out="$here/target/compare"
mkdir -p "$out"
: > "$out/expand.log"
: > "$out/check.log"
cd "$here"
for f in "$root"/tests/*.rs "$root"/tests/ui/*.rs "$root"/benches/*.rs "$root"/benches/shared/*.rs "$root"/examples/*.rs; do
	grep -q 'grammar!' "$f" || continue
	"$nk" run -- expand "$f" > "$out/ours.txt" 2> "$out/ours-err.txt"
	"$oracle" compare "$f" "$out/ours.txt" >> "$out/expand.log" 2>&1
	"$nk" run -- check "$f" > "$out/ours-check.txt" 2> "$out/ours-err.txt"
	"$oracle" check "$f" > "$out/theirs-check.txt" 2>&1
	if cmp -s "$out/ours-check.txt" "$out/theirs-check.txt"; then
		echo "$f: same" >> "$out/check.log"
	else
		echo "$f: differs" >> "$out/check.log"
		diff "$out/theirs-check.txt" "$out/ours-check.txt" | head -6 >> "$out/check.log"
	fi
done
git -C "$here" checkout -- nikaia.contracts nikaia.derived nikaia.lock nikaia.proofs 2>/dev/null
echo "expand: $(grep -c ': same' "$out/expand.log") same, $(grep -c ': differs' "$out/expand.log") differ"
echo "check: $(grep -c ': same' "$out/check.log") files same, $(grep -c ': differs' "$out/check.log") differ"
grep ': differs' "$out/expand.log" | head -40
grep -A6 ': differs' "$out/check.log" | head -40
