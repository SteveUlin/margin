#!/usr/bin/env bash
# Selecting and copying in the pane, as the real Ghostty shows it and as the clipboard gets
# it: the board of select.json in `margin view`, at 100 and 44 columns, bare and under Zellij.
#
#   tests/shot/patterns/select.sh [OUTDIR]   (default: this directory; needs a built margin)
#
# select-<cols>[-zellij]-drag.png     a drag from the code span in the paragraph into the table:
#                                     the range is lit, the borders it crosses are not copied
# select-<cols>[-zellij]-dclick.png   a double click on a table cell: the cell's whole value is
#                                     lit, the row took the focus, and nothing opened
#
# Each shot also reads the private compositor's clipboard (`clip:`), and the script fails
# unless it holds the text the range covers: that is the whole path, margin's OSC 52 through
# Zellij (its copy_command `margin select`, as `margin session` sets it) and Ghostty. These
# are looks, not goldens: the title bar shows the board's age. Read them after changing how
# the pane selects (crates/margin/src/app.rs, crates/vellum/src/select.rs).
set -euo pipefail
here=$(cd "$(dirname "$(readlink -f "$0")")" && pwd)
repo=$(dirname "$(dirname "$(dirname "$here")")")
out=$(readlink -f "${1:-$here}")
work=$(mktemp -d "${TMPDIR:-/tmp}/margin-select.XXXXXX")
trap 'rm -rf "$work"' EXIT
export MARGIN_MOTION=off TZ=UTC MARGIN_PROJECT=demo
margin=$repo/target/debug/margin
fail=0

# shoot NAME SIZE EXPECT STEP [zellij]: a fresh store, the step, the picture and the clipboard
shoot() {
  local name=$1 size=$2 want=$3 step=$4 zj=${5:-}
  export MARGIN_HOME=$work/$name/home
  mkdir -p "$work/$name/proj"
  (cd "$work/$name/proj" && "$margin" new sel < "$here/select.json" >/dev/null)
  "$repo/tools/shot" -o "$out/$name.png" --no-text --size "$size" ${zj:+--zellij} --cwd "$work/$name/proj" \
    --do "$step" --do wait:300 --do "clip:$work/$name/clip" -- margin view sel
  if [[ "$(cat "$work/$name/clip")" == *"$want"* ]]; then
    echo "select.sh: $name copied: $(tr '\n' '|' < "$work/$name/clip")"
  else
    echo "select.sh: $name: the clipboard holds $(printf '%q' "$(cat "$work/$name/clip")"), wanted $(printf '%q' "$want")" >&2
    fail=1
  fi
}

# cells are 0-based over the whole terminal; under Zellij its tab bar takes the first row
shoot select-100-drag          100x22 'cargo test -p vellum' drag:42,4,31,10
shoot select-100-dclick        100x22 'bump the toolchain'   dclick:12,11
shoot select-44-drag           44x24  'cargo test -p vellum' drag:2,5,31,12
shoot select-44-dclick         44x24  'bump the toolchain'   dclick:12,13
shoot select-100-zellij-drag   100x24 'cargo test -p vellum' drag:42,5,31,11 zellij
shoot select-100-zellij-dclick 100x24 'bump the toolchain'   dclick:12,12 zellij
shoot select-44-zellij-drag    44x26  'cargo test -p vellum' drag:2,6,31,13 zellij
shoot select-44-zellij-dclick  44x26  'bump the toolchain'   dclick:12,14 zellij
echo "select.sh: wrote eight select-*.png in $out"
exit $fail
