#!/usr/bin/env bash
# The source of the `tracker` example: a JSON file of work items -> the rows of the sections
# `now`, `next` and `waiting`. The items are a set that changes, so ONE watched row (`sync`)
# names this source, and each check does two things:
#   1. writes every item's row as their owner, the whole set at once:
#        "$MARGIN_BIN" apply "$MARGIN_BOARD" --as tracker --replace
#      an item that left leaves the board, one that moved lane moves section (its `parent`)
#   2. prints the protocol object for its own row (margin help watches): "7 items: 3 now ..."
# So the board stays current with no crontab line and no model; when the checks stop, the
# summary row and the items (each with as_of and stale_after) grey by themselves.
#
#   margin example tracker | margin new tracker                # the board it writes (a source never creates one)
#   ./tracker.source.sh tracker.data.json                       # by hand: its row's object, and on stderr the rows
#   margin owner add tracker --board tracker --owns wk          # the ids wk and wk-... are this script's to write
#   margin source add tracker --every 5m -- ./tracker.source.sh tracker.data.json
#   margin watch add tracker sync tracker --after waiting --for never
#
# The sections are the board's layout, and so is the `rules` section after them: the owner
# writes only `wk-...`, and Claude and the person own every other id on the same board.
# Now and Next are todos (one `doing` at most reads best); the item's key leads the text in
# **bold** and its owner follows as a badge, @[name]. Waiting is rows: `tag` is the key, `who` the
# person the item waits on, `aside` why, `since` when the wait began (the pane keeps the age
# current). A row's `text` is plain: **bold** and @[name] markup is for todo, text and bullet.
#
# What the person does to a todo in the pane (marks it next, skips it) is stored apart from the
# document, by id; a rewrite with the same id keeps it.
set -euo pipefail
data=${1:-tracker.data.json}
[ -r "$data" ] || { echo "tracker source: cannot read $data" >&2; exit 1; }

rows=$(jq -c '
  def slug: gsub("[^A-Za-z0-9_-]"; "-");
  def lane($l): .items[] | select(.lane == $l);
  # margin stamps the write time on as_of; three missed checks (5m apart) grey the row
  def fresh: {as_of: "now", stale_after: "15m"};
  def step($in): {type: "todo", id: "wk-\(.key | slug)", parent: $in,
                  text: "**\(.key)** \(.title) @[\(.owner)]",
                  status: .status, note: (.note // "")} + fresh;
  def wait: {type: "row", id: "wk-\(.key | slug)", parent: "waiting",
             tag: .key, who: .waiting_on, text: .title, aside: .why,
             since: .since, detail: (.detail // ""), target: .url} + fresh;

  [ (lane("now") | step("now")), (lane("next") | step("next")), (lane("waiting") | wait) ]
' "$data")

if [ -n "${MARGIN_BOARD:-}" ]; then
  printf '%s\n' "$rows" | "$MARGIN_BIN" apply "$MARGIN_BOARD" --as tracker --replace >/dev/null
else
  printf '%s\n' "$rows" >&2     # by hand: what it would write, on stderr
fi
jq -c '{state: "ok", text: "work items",
        result: "\(length) items: \(map(select(.parent == "now")) | length) now, \(map(select(.parent == "next")) | length) next, \(map(select(.parent == "waiting")) | length) waiting"}' <<<"$rows"
