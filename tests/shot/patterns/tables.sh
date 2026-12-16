#!/usr/bin/env bash
# The looks of a table in the pane, on the two boards a heavy table user keeps: pull requests
# (pr-table.json: a status mark, an id, a title of any length, an author, an age, CI runs, the
# lines added and removed, an action on a row) and search hits with code (search-table.json: a
# path and line, a snippet, a note that can be long, a score).
#
#   tests/shot/patterns/tables.sh [OUTDIR]   (default: this directory; needs a built margin: cargo build -p margin)
#
# Each board at three widths, 120, 80 and 44 columns (the pane usually lives in a narrow side
# column, so 44 is the one that matters most), bare; with the focus moved onto the second row
# (`-focus`: the selection's tint over a stripe, and the row's text in full); and at 44 columns
# under Zellij. At 44 both boards draw cards, since a table there would hide a column:
# `pr-44-table` is the pull requests with `"cards": false`, the table that drops its optional
# columns instead (the other policy, `CARDS_BEFORE_DROPPING` in components.rs), and
# `search-44-cards` the search hits as cards in a taller pane. Ages are fixed text: margin
# reads the wall clock for an `age` cell.
#
# These are looks, not goldens: the pane's title bar shows the board's age. Read them after
# changing how a table is laid out or drawn (vellum's widgets::table_*, margin's draw_tr).
# With an OUTDIR each shot comes with its text (.txt); the committed looks are pictures only.
set -euo pipefail
here=$(cd "$(dirname "$(readlink -f "$0")")" && pwd)
repo=$(dirname "$(dirname "$(dirname "$here")")")
# one dev shell for all sixteen shots (MARGIN_SHOT_PATH is a variable only it sets): each
# tools/shot would otherwise enter it by itself, one after the other
if [ -z "${MARGIN_SHOT_PATH:-}" ]; then
  exec nix develop "$repo" --command "$0" "$@"
fi
out=${1:-$here}
mkdir -p "$out"
out=$(readlink -f "$out")
text=()
[ "$out" != "$here" ] || text=(--no-text)
work=$(mktemp -d "${TMPDIR:-/tmp}/margin-tables.XXXXXX")
trap 'rm -rf "$work"' EXIT
export MARGIN_MOTION=off TZ=UTC MARGIN_PROJECT=demo
margin=$repo/target/debug/margin

# a fresh store per shot: the pane remembers where the focus was
shoot() { # NAME BOARD SIZE [shot args...]
  local name=$1 board=$2 size=$3
  shift 3
  export MARGIN_HOME=$work/$name/home
  mkdir -p "$work/$name/proj"
  (cd "$work/$name/proj" && "$margin" new "$board" < "$here/$board-table.json" >/dev/null)
  # `-cards` and `-table` shots ask the table for the one or the other, whatever the width
  case $name in
    *-cards*) (cd "$work/$name/proj" && "$margin" set "$board" "$TABLE_ID" cards=true >/dev/null) ;;
    *-table*) (cd "$work/$name/proj" && "$margin" set "$board" "$TABLE_ID" cards=false >/dev/null) ;;
  esac
  "$repo/tools/shot" -o "$out/$name.png" "${text[@]}" --size "$size" --cwd "$work/$name/proj" "$@" -- margin view "$board" >/dev/null
}

focus=(--do key:j --do key:j --do key:j)
pids=()
for board in pr search; do
  for cols in 120 80 44; do
    shoot "$board-$cols" "$board" "${cols}x22" & pids+=($!)
    shoot "$board-$cols-focus" "$board" "${cols}x22" "${focus[@]}" & pids+=($!)
  done
  TABLE_ID=$([ "$board" = pr ] && echo prs || echo hits)
  if [ "$board" = pr ]; then
    shoot "$board-44-table" "$board" 44x22 "${focus[@]}" & pids+=($!)
  else
    shoot "$board-44-cards" "$board" 44x30 "${focus[@]}" & pids+=($!)
  fi
  shoot "$board-44-zellij" "$board" 46x24 --zellij "${focus[@]}" & pids+=($!)
done
fail=0
for p in "${pids[@]}"; do wait "$p" || fail=1; done
[ "$fail" = 0 ] || { echo "tables.sh: a shot failed" >&2; exit 1; }
echo "tables.sh: wrote pr-*.png and search-*.png in $out"
