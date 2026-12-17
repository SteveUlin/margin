#!/usr/bin/env bash
# The looks of a table that says where things stand (prstatus-table.json): fourteen pull requests
# with a status pill, a bar of reviews done, a totals row and more rows than the pane has, so
# the header holds at the top and the totals at the bottom; under it a small budget table that
# opens sorted, with a pill and a bar in single cells and computed totals.
#
#   tests/shot/patterns/prstatus.sh [OUTDIR]   (default: this directory; needs a built margin: cargo build -p margin)
#
# `prstatus-120` and `prstatus-44` are the board as it opens (at 44 the rows are cards);
# `prstatus-120-scrolled` is the long table with the focus nine rows down in a short pane: its
# header on the pane's first rows, its totals on the last; `prstatus-120-sorted` after `s` on a
# row, twice: sorted by the second column, the arrow in its title; `prstatus-44-table` the table
# with `"cards": false`, where the optional columns go and the pills are dots; `-zellij` the
# 120 and 44 looks in a Zellij pane.
#
# These are looks, not goldens: the pane's title bar shows the board's age. Read them after
# changing how a table's header, totals, sort, pills or bars are drawn. With an OUTDIR each
# shot comes with its text (.txt); the committed looks are pictures only.
set -euo pipefail
here=$(cd "$(dirname "$(readlink -f "$0")")" && pwd)
repo=$(dirname "$(dirname "$(dirname "$here")")")
# one dev shell for all the shots (MARGIN_SHOT_PATH is a variable only it sets)
if [ -z "${MARGIN_SHOT_PATH:-}" ]; then
  exec nix develop "$repo" --command "$0" "$@"
fi
out=${1:-$here}
mkdir -p "$out"
out=$(readlink -f "$out")
text=()
[ "$out" != "$here" ] || text=(--no-text)
work=$(mktemp -d "${TMPDIR:-/tmp}/margin-prstatus.XXXXXX")
trap 'rm -rf "$work"' EXIT
export MARGIN_MOTION=off TZ=UTC MARGIN_PROJECT=demo
margin=$repo/target/debug/margin

# a fresh store per shot: the pane remembers its focus and its sort
shoot() { # NAME SIZE [shot args...]
  local name=$1 size=$2
  shift 2
  export MARGIN_HOME=$work/$name/home
  mkdir -p "$work/$name/proj"
  (cd "$work/$name/proj" && "$margin" new status < "$here/prstatus-table.json" >/dev/null)
  case $name in
    *-table*) (cd "$work/$name/proj" && "$margin" set status prs cards=false >/dev/null) ;;
  esac
  "$repo/tools/shot" -o "$out/$name.png" "${text[@]}" --size "$size" --cwd "$work/$name/proj" "$@" -- margin view status >/dev/null
}

row=(--do key:j --do key:j)
# nine rows down: the focus pulls the long table up under the pane's head
down=(--do key:j --do key:j --do key:j --do key:j --do key:j --do key:j --do key:j --do key:j --do key:j)
pids=()
shoot prstatus-120 120x34 & pids+=($!)
shoot prstatus-120-scrolled 120x18 "${down[@]}" & pids+=($!)
shoot prstatus-120-sorted 120x34 "${row[@]}" --do key:s --do key:s & pids+=($!)
shoot prstatus-44 44x40 & pids+=($!)
shoot prstatus-44-table 44x34 "${row[@]}" & pids+=($!)
shoot prstatus-120-zellij 122x36 --zellij "${row[@]}" & pids+=($!)
shoot prstatus-44-zellij 46x36 --zellij & pids+=($!)
fail=0
for p in "${pids[@]}"; do wait "$p" || fail=1; done
[ "$fail" = 0 ] || { echo "prstatus.sh: a shot failed" >&2; exit 1; }
echo "prstatus.sh: wrote prstatus-*.png in $out"
