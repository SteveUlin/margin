#!/usr/bin/env bash
# The looks of the timeline and the budget meters in the pane: the board of agents.json in
# `margin view`, bare and under Zellij.
#
#   tests/shot/agents.sh [OUTDIR]     (default: tests/shot; needs a built margin: cargo build -p margin)
#
# agents.png          bare, with the focus moved onto the failed span: its bar is solid, its
#                     lane's name bold, and it shows in full under the chart
# agents-zellij.png   under Zellij, as the board opens
#
# These are looks, not goldens: the pane's title bar shows the board's age, so no two runs
# match pixel for pixel. Read them after changing how the pane draws a timeline or a meter
# (crates/margin/src/timeline.rs, meter.rs). What the gate holds is the monitor example's two
# goldens, vellum's styled snapshots, and crates/margin/tests/monitor.rs. The board pins its
# `now`, so the chart and the meters are the same every run; TZ is UTC for the span's times.
set -euo pipefail
here=$(cd "$(dirname "$(readlink -f "$0")")" && pwd)
repo=$(dirname "$(dirname "$here")")
out=$(readlink -f "${1:-$here}")
work=$(mktemp -d "${TMPDIR:-/tmp}/margin-agents.XXXXXX")
trap 'rm -rf "$work"' EXIT
export MARGIN_MOTION=off TZ=UTC MARGIN_PROJECT=demo
margin=$repo/target/debug/margin

# a fresh store per shot: the pane remembers where the focus was
board() {
  export MARGIN_HOME=$work/$1/home
  mkdir -p "$work/$1/proj"
  (cd "$work/$1/proj" && "$margin" new agents < "$here/agents.json" >/dev/null)
}

# seven steps down from the section's header: the seventh span written, the failed run
steps=(--do key:j --do key:j --do key:j --do key:j --do key:j --do key:j --do key:j)

board bare
"$repo/tools/shot" -o "$out/agents.png" --no-text --size 94x28 --cwd "$work/bare/proj" "${steps[@]}" -- margin view agents
board zellij
"$repo/tools/shot" -o "$out/agents-zellij.png" --no-text --size 100x32 --zellij --cwd "$work/zellij/proj" -- margin view agents
echo "agents.sh: wrote agents.png and agents-zellij.png in $out"
