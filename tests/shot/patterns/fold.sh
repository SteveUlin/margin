#!/usr/bin/env bash
# The looks of bordered sections that fold: the board of findings.json (a box a finding) in
# `margin view`, as it opens, with one finding folded and with all of them folded, at 100 and
# at 44 columns.
#
#   tests/shot/patterns/fold.sh [-o OUTDIR]
#       (default: into tests/shot/patterns; needs a built margin: cargo build -p margin)
#
# findings-fold-COLS-open.png   three open boxes: a blank row between two, sides beside every child
# findings-fold-COLS-one.png    the first folded with the keys (za: the focus starts on it): two rows, a closed loop with
#                               its title and its summary, purple because it has the focus
# findings-fold-COLS-all.png    all folded (zM): two rows a finding, nothing between
#
# Each shot comes with its text (.txt), which is enough to check rows and widths; read the PNG
# for the corners and the colours. These are looks, not goldens: the title bar shows the board's
# age. What the gate holds is the specs: vellum's `parts::section` snapshots and margin's
# `a_bordered_section_is_a_box_and_folds_to_its_two_borders` (scene.rs).
set -euo pipefail
here=$(cd "$(dirname "$(readlink -f "$0")")" && pwd)
repo=$(dirname "$(dirname "$(dirname "$here")")")
out=$here
if [ "${1:-}" = "-o" ]; then out=$(readlink -f "$2"); shift 2; fi
mkdir -p "$out"
work=$(mktemp -d "${TMPDIR:-/tmp}/margin-fold.XXXXXX")
trap 'rm -rf "$work"' EXIT
export MARGIN_MOTION=off TZ=UTC MARGIN_PROJECT=demo
margin=$repo/target/debug/margin

shoot() { # COLS
  local cols=$1 dir=$work/$1
  mkdir -p "$dir/proj"
  export MARGIN_HOME=$dir/home
  (cd "$dir/proj" && "$margin" new findings < "$here/findings.json" >/dev/null)
  "$repo/tools/shot" -o "$out/findings-fold-$cols-all.png" --size "${cols}x50" --cwd "$dir/proj" \
    --do wait:600 --do "shot:$out/findings-fold-$cols-open.png" \
    --do type:za --do wait:300 --do "shot:$out/findings-fold-$cols-one.png" \
    --do type:zM -- margin view findings >/dev/null
}

shoot 100 &
a=$!
shoot 44 &
b=$!
fail=0
wait "$a" || fail=1
wait "$b" || fail=1
echo "fold.sh: shot findings open, one folded and all folded at 100 and 44 columns into $out"
exit $fail
