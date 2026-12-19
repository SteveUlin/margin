#!/usr/bin/env bash
# The source of the `reviews` example: the pull requests waiting on review. They are a set that
# changes, so ONE watched row (`sync`) names this source, and each check does two things:
#   1. writes the table's rows as their owner, the whole set at once:
#        "$MARGIN_BIN" apply "$MARGIN_BOARD" --as reviews --replace
#      stdin is the owner's whole state, so a pull request that left the set leaves the table,
#      a known id updates in place and a new one appears; an empty set is `[]`
#   2. prints the protocol object for its own row (margin help watches): "review queue · 5 open"
# So the set stays current with no crontab line and no model, and when the checks stop (the
# daemon is down, the data cannot be read) the summary row greys by itself, and so do the rows:
# each carries as_of and stale_after.
#
#   margin example reviews | margin new reviews                # the board it writes (a source never creates one)
#   ./reviews.source.sh reviews.data.json                       # by hand: its row's object, and on stderr the rows
#   margin owner add reviews --board reviews --owns pr          # the ids pr and pr-... are this script's to write
#   margin source add reviews --every 5m -- ./reviews.source.sh reviews.data.json
#   margin watch add reviews sync reviews --after waiting --for never
#
# Every id it writes sits under the owner's prefix (pr-<number>), in the table `queue` of the
# board's layout. Run by hand (no $MARGIN_BOARD) it writes nothing and prints the rows on stderr.
# A failure exits non-zero before anything is written: the board keeps its last rows, and after
# 5 broken checks the summary row says the watch failed, with the last line of stderr.
#
# For real data, replace the file with a command, for example:
#   gh pr list --search 'review-requested:@me' --json number,title,author,url,createdAt
set -euo pipefail
data=${1:-reviews.data.json}
[ -r "$data" ] || { echo "reviews source: cannot read $data" >&2; exit 1; }

rows=$(jq -c '
  # how the source names a CI run -> the four words a run strip takes (null: no run in that slot)
  def outcome: if . == null then null
    elif . == "success" then "ok" elif . == "failure" then "fail"
    elif . == "skipped" then "skip" else "running" end;
  [ sort_by(.created_at) | reverse | .[] | {
      type: "tr", id: "pr-\(.number)", parent: "queue",
      as_of: "now", stale_after: "15m",   # margin stamps the write time; three missed checks grey it
      target: .url,                       # enter or a click on its › opens it
      detail: (.body // ""),              # the detail panel (d) shows it
      after: [.base // empty | "pr-\(.)"],  # stacked on another pull request: the id of that row (one not listed is ignored)
      cells: {
        pr: "#\(.number)",
        by: .author,
        title: .title,
        ci: [.ci[]? | outcome],
        age: .created_at                  # a time, not "2h": the pane ticks the age itself
      }
  } ]' "$data")

if [ -n "${MARGIN_BOARD:-}" ]; then
  printf '%s\n' "$rows" | "$MARGIN_BIN" apply "$MARGIN_BOARD" --as reviews --replace >/dev/null
else
  printf '%s\n' "$rows" >&2     # by hand: what it would write, on stderr
fi
jq -c '{state: "ok", text: "review queue", result: "\(length) open"}' <<<"$rows"
