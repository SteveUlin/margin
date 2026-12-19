#!/usr/bin/env bash
# The source of the `services` example: the state of ONE background service, for one watched
# row of the table `svc`. margin's daemon runs it for every row that names it, on that row's
# interval, with the row's parameter (the service's name) after the registered command. Nothing
# else keeps the board current: no crontab line, no handler, no model.
#
#   margin example services | margin new services             # the board: a latency plot and the table `svc`
#   ./services.source.sh services.data.json ingest-worker     # one check by hand: the object a row gets
#   margin source add svc --every 1m -- ./services.source.sh services.data.json
#   margin watch add services svc-ingest-worker svc ingest-worker --in svc --for never   # one line a service
#
# The contract (margin help watches): print one JSON object, {"state", "text", "result", ...},
# and exit 0: the state now, ask again later. (10 would say "finished": a service never is;
# 11 "cannot tell right now": nothing is written and it is asked again later; anything else is
# a broken check, and after 5 in a row the row says the watch failed.)
# Under a table the row is a `tr`: each key of the object fills the column of the same key
# (state, text, owner, runs, since), and detail and target are the row's own. Every check writes
# the row with as_of and stale_after, so a row nobody checks any more greys with its age.
#
# For real data, replace the file with a command (systemctl show, your job runner's API, ...)
# and map its words to margin's in the two `def`s below.
set -euo pipefail
data=${1:?usage: services.source.sh DATA NAME}
name=${2:?usage: services.source.sh DATA NAME}
[ -r "$data" ] || { echo "services source: cannot read $data" >&2; exit 1; }

jq -c --arg name "$name" '
  # the source names for a run -> ok fail skip running (null: no run in that slot)
  def outcome: if . == null then null
    elif . == "success" then "ok" elif . == "failure" then "fail"
    elif . == "skipped" then "skip" else "running" end;
  # the source names for a service state -> a watch state: running ok fail idle
  def state: if . == "failed" then "fail" elif . == "running" then "running"
    elif . == "ok" then "ok" else "idle" end;

  (map(select(.name == $name)) | first) // error("no service \($name) in the data")
  | {
      state: (.state | state),
      text: .name,
      result: (if .state == "failed" then "failed: \(.error | split(":")[0])" else .state end),
      detail: .error,                 # the detail panel (d) shows it
      target: .url,                   # enter or a click on its › opens it
      since: .last_run,               # the column `since` (kind age): the pane ticks the age
      owner: .owner,                  # the column `owner` (kind who): a badge
      runs: [.runs[] | outcome]       # the column `runs`: a run strip with a failure count
    }' "$data"
