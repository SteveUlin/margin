#!/usr/bin/env bash
# The looks of the boards margin is a base for, one fixture a usage pattern: every *.json beside
# this script in `margin view`, at 100 and at 44 columns.
#
#   tests/shot/patterns/patterns.sh [-o OUTDIR] [NAME...]
#       (default: every fixture, into tests/shot/patterns; needs a built margin: cargo build -p margin)
#
# pr-review.json    one pull request: findings, each with what is wrong, a diff and the comment to post
# status.json       a status page for the person managing the AI: now, waits on you, next, worth knowing
# code-graph.json   which module uses which, as a graph block (a tree with counts), and stacked PRs as lanes
#
# For each fixture: NAME-100.png and NAME-44.png as the board opens, NAME-100-end.png and
# NAME-44-end.png with the focus moved to the last row (G), which is also how a focused row looks.
#
# These are looks, not goldens: the pane's title bar shows the board's age, so no two runs match
# pixel for pixel. A fixture cannot hold a time either, because a row's age is counted from the
# wall clock: a string "@-12m" in a fixture (s, m, h or d) becomes the RFC 3339 time that long
# before the run, so the ages read the same every run (12m) though the times differ.
set -euo pipefail
here=$(cd "$(dirname "$(readlink -f "$0")")" && pwd)
repo=$(dirname "$(dirname "$(dirname "$here")")")
out=$here
if [ "${1:-}" = "-o" ]; then out=$(readlink -f "$2"); shift 2; fi
mkdir -p "$out"
work=$(mktemp -d "${TMPDIR:-/tmp}/margin-patterns.XXXXXX")
trap 'rm -rf "$work"' EXIT
export MARGIN_MOTION=off TZ=UTC MARGIN_PROJECT=demo
margin=$repo/target/debug/margin
rows=50

names=("$@")
if [ ${#names[@]} -eq 0 ]; then
  for f in "$here"/*.json; do names+=("$(basename "$f" .json)"); done
fi

# "@-12m" -> the time 12 minutes before now
dated() {
  jq --argjson now "$(date +%s)" '
    def ago: capture("^@-(?<n>[0-9]+)(?<u>[smhd])$") | (.n | tonumber) * ({"s": 1, "m": 60, "h": 3600, "d": 86400}[.u]);
    walk(if type == "string" and test("^@-[0-9]+[smhd]$") then ($now - ago | todate) else . end)' "$1"
}

# a fresh store per shot: the pane remembers where the focus was
shoot() { # NAME COLS
  local name=$1 cols=$2 dir=$work/$1-$2
  mkdir -p "$dir/proj"
  export MARGIN_HOME=$dir/home
  dated "$here/$name.json" > "$dir/board.json"
  (cd "$dir/proj" && "$margin" new "$name" < "$dir/board.json" >/dev/null)
  "$repo/tools/shot" -o "$out/$name-$cols-end.png" --no-text --size "${cols}x$rows" --cwd "$dir/proj" \
    --do wait:600 --do "shot:$out/$name-$cols.png" --do key:G -- margin view "$name" >/dev/null
}

pids=()
for name in "${names[@]}"; do
  for cols in 100 44; do
    shoot "$name" "$cols" &
    pids+=($!)
  done
done
fail=0
for p in "${pids[@]}"; do wait "$p" || fail=1; done
echo "patterns.sh: shot ${names[*]} at 100 and 44 columns into $out"
exit $fail
