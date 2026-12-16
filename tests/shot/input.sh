#!/usr/bin/env bash
# The looks of typed answers in the pane: the board of input.json in `margin view`, typed into
# through the real terminal (tools/shot's virtual keyboard), bare and under Zellij.
#
#   tests/shot/input.sh [OUTDIR]     (default: tests/shot; needs a built margin: cargo build -p margin)
#
# input-cursor.png   a line with CJK and an emoji, the cursor moved back onto the emoji: the
#                    block covers both of its cells
# input-typing.png   that draft kept, and a box of several rows with a wrapped second line
# input-form.png     a form filled in: a choice's "other" text, a slider, a toggle, text, a box
# input-sent.png     the form and the line sent: each card shows the answer
# input-zellij.png   the typing shot under Zellij
#
# These are looks, not goldens: the pane's title bar shows the board's age, so no two runs
# match pixel for pixel. Read them after changing entry.rs or vellum's controls. What the
# gate holds is the styled snapshots in vellum::controls and the tests in margin's entry.rs.
set -euo pipefail
here=$(cd "$(dirname "$(readlink -f "$0")")" && pwd)
repo=$(dirname "$(dirname "$here")")
out=$(readlink -f "${1:-$here}")
work=$(mktemp -d "${TMPDIR:-/tmp}/margin-input.XXXXXX")
trap 'rm -rf "$work"' EXIT
export MARGIN_MOTION=off
margin=$repo/target/debug/margin

# a fresh store per shot: each starts from the unanswered board
board() {
  export MARGIN_HOME=$work/$1/home
  mkdir -p "$work/$1/proj"
  (cd "$work/$1/proj" && "$margin" new input < "$here/input.json" >/dev/null)
}

typing=(--do key:Return --do "type:v2 日本語 👍 ok" --do key:Left --do key:Left --do key:Left --do key:Left)
more=(--do key:Escape --do key:j --do key:Return --do "type:first line" --do key:alt+Return
  --do "type:second 行 with emoji 🎉 and a long tail that has to wrap around the edge of the box")

board bare
"$repo/tools/shot" -o "$out/input-typing.png" --no-text --size 80x40 --cwd "$work/bare/proj" \
  "${typing[@]}" --do "shot:$out/input-cursor.png" "${more[@]}" -- margin view input

board form
"$repo/tools/shot" -o "$out/input-sent.png" --no-text --size 80x40 --cwd "$work/form/proj" \
  --do key:j --do key:j --do key:Return --do key:Down --do key:Down --do key:Down --do "type:canary 東京" \
  --do key:Tab --do key:Right --do key:Right --do key:Tab --do key:space --do key:Tab --do type:sulin \
  --do key:Tab --do "type:watch the 移行 🚀" --do "shot:$out/input-form.png" --do key:Tab --do key:Return \
  --do key:k --do key:k --do key:Return --do "type:v2 日本語 👍" --do key:Return -- margin view input

board zellij
"$repo/tools/shot" -o "$out/input-zellij.png" --no-text --size 84x44 --zellij --cwd "$work/zellij/proj" \
  "${typing[@]}" "${more[@]}" -- margin view input
