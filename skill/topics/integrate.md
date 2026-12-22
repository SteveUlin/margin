# integrate: other programs and margin: events, owned rows, datasets, queries, and cron if you must

Two mechanisms keep a board working, and both run in margin's daemon: a **watch** keeps state
current (a source asked on a timer, `margin help watches`), and a **handler** runs when a key
was pressed or a script emitted an event (`margin help handlers`). This topic is the plumbing
under them, for a program that is neither: a tool that makes its own decisions stays its own
process, reads events with a named cursor and writes the rows it owns, and margin runs nothing
for it. Scheduling such a tool is its own business; the one recipe for cron or a systemd timer
is below.

Every command below takes `--project NAME` (and `--home DIR`). A board belongs to a project,
which margin derives from the working directory (the repository root's path as a slug), so a
command run from cron or another directory must name it: the pane's bottom line reads
`<board> <project>` while no step is `doing`, and `echo $MARGIN_PROJECT` or `margin ls` run beside the board agree.

## Queries (read-only, JSON)

```sh
margin ls --json                          # {"v":1,"artifacts":[{"id","rev","updated","title","kind"}]}
margin show BOARD --json                  # {"doc": the whole board (doc.rev: the layout's; doc.owned: each owner's rev), "state": {"decisions": {id: {kind, value, by, at}}}}
margin show BOARD ID --json               # {"v":1,"artifact","rev","block":{…},"decision":{…}|null}
margin events --json [--name GLOB] [--since N] [--cursor NAME --no-commit]   # one event per line
margin handler ls --json                  # handlers: state, cursor, events waiting, last run
margin owner ls --json                    # owners: last write, stale or not
margin data ls --json                     # datasets: path, size, last change, stale or not
margin data show NAME --last 5 --json     # {"v":1,"name","records":[…],…}: the newest records
margin daemon status --json
```

Exit codes: 0 done; 1 refused, invalid or failed; 3 not found (no such board, component,
handler, owner, dataset or project). The message is on stderr, and stdout stays empty on failure.

## Submit work or news from anywhere

```sh
margin emit deploy.finished '{"sha":"abc123","ok":true}' --project boards     # prints the event's seq
jq -c .summary report.json | margin emit ci.report - --board ci --project boards
```

The value is one JSON value (`-` reads it from stdin; text that is not JSON is an error). The
project must exist: a name the store does not have is exit 3, `no project "NAME" in <home>
(it has …)`, and nothing is logged, so a typo in `--project` loses no event (`--create` starts
a project from an emit). The event is logged with `via: "emit"`; a handler registered `--on 'deploy.*'` runs for it, a
follower sees it, and no Claude session is handed it as an instruction.

## A fetcher on a timer: a watch

A script that fetches a set of rows every few minutes is a source. It writes the rows as their
owner, and the watch's row is the summary that greys by itself when the fetch stops:

```sh
margin owner add reviews --board reviews --owns pr                 # once: the set's rows are the source's
margin source add reviews --every 5m -- ./reviews.source.sh        # it runs: "$MARGIN_BIN" apply "$MARGIN_BOARD" --as reviews --replace
margin watch add reviews sync reviews --for never                  # the summary row; the daemon runs it
```

`margin example reviews` is the whole of it, script included. The daemon passes the source
`MARGIN_BOARD` and `MARGIN_PROJECT`, so the script names neither.

## From cron or systemd, if you must

When a scheduler outside margin has to own the clock (the job runs elsewhere, or already
exists), the job writes its rows as an owner and marks them with how long they stay true:

```sh
margin owner add fetcher --board reviews --owns pr --project boards                   # once
crontab -e
#   */5 * * * *  cd ~/work && ./fetch.sh | /usr/local/bin/margin apply reviews --as fetcher --replace --project boards
```

- `fetch.sh` prints the rows with `"as_of": "now", "stale_after": "15m"` (margin stamps `now`
  with the write's time), so they grey with their age once the job stops writing.
- Cron has a short PATH: give margin's full path (`command -v margin`), and the project, since
  cron's directory maps to none of yours.
- A systemd user timer is the same line as a `Type=oneshot` service's `ExecStart=` (through `sh
  -c` for the pipe), with `OnUnitActiveSec=5min` and `Persistent=true`, which runs a missed tick
  once after the machine was off.
- On a file change instead of a clock: `watchexec -w prs.json -- sh -c './fetch.sh | margin
  apply reviews --as fetcher --replace --project boards'`.

## The shipped providers

Five scripts (bash + jq) come with margin, in `{{providers}}`. Each one's header has its
registration; none is on a schedule until you give it one.

```sh
# run once per event: a handler; a key on the board or a script emits the event
margin handler add jj-refresh    --on changes.refresh --board changes --owns jj -- {{providers}}/jj
margin handler add queue-refresh --on live.refresh    --board live    --owns q  -- env QUEUE_ONCE=1 {{providers}}/queue
margin handler add turns-refresh --on live.refresh    --board live    --owns tn -- env TURNS_ONCE=1 {{providers}}/turns
margin handler add timeline-refresh --on live.refresh --board live    --owns tl -- env TIMELINE_ONCE=1 {{providers}}/timeline
# a loop of its own: an outside owner, one write per line it prints (its rows say stale_after 5m)
margin owner add agents --board agents --owns ag
{{providers}}/agents | while read -r line; do margin apply agents --as agents <<<"$line"; done
```

`jj` is the current repository's recent changes, `queue`, `turns` and `timeline` read one
Claude Code session's transcript, `agents` watches every session on the machine. All five only
read. `timeline` draws the session's turns and its subagents as a timeline with the tokens they
used under it; a budget to hold those against is in no transcript, so it shows a limit only when
`TIMELINE_LIMIT` gives it one (its header lists what else comes from the environment).

## Publish numbers for a board to draw

Values that change often (a rate, a latency, a queue length) go in a dataset, not in the board: a
plot bound to it by name redraws when the dataset changes, and the board itself gets no new
revision (`margin help dashboards`, "Numbers that change often"). margin runs nothing to fetch
them: whoever has the number appends it.

```sh
margin data add queue-depth --cap 1440 --expect-every 2m --project boards      # once
crontab -e
#   * * * * *  /usr/local/bin/margin data append queue-depth "$(redis-cli llen jobs)" --project boards
```

- `margin data append NAME VALUE` takes a number or a JSON object (`'{"t":"…","p50":41}'`); `-`
  reads many from stdin, one per line. `margin data put NAME < records` replaces the content (a
  JSON array or JSON lines). Both refuse a name that is not registered (exit 3).
- `--cap 1440` keeps the newest 1440 records; `--expect-every 2m` shows what is bound to the
  dataset as stale when the cron job stops, and `margin data ls` says STALE.
- `--owner NAME` (a name from `margin owner add`) makes the dataset that owner's: only `margin
  data append … --as NAME` writes it.

A tool that already writes a JSON lines or CSV file registers that file and writes nothing more:

```sh
margin data add requests --file /var/log/app/requests.jsonl --expect-every 30s --project boards
```

margin reads the file where it is (only its end, however large it has grown) and never writes
it, so `put` and `append` on it are refused. CSV needs a header row and the `.csv` extension. A
relative path is resolved against the directory of this command and stored absolute.

`margin data show NAME --last 5 --json` and `margin data ls --json` are the queries.

## React to events in your own process

```sh
# at-most-once: the cursor moves as each event is printed
margin events --follow --cursor mytool --name 'reviews.*' --json --project boards |
  while read -r ev; do handle "$ev"; done

# at-least-once: read without moving the cursor, commit after the work
margin events --follow --cursor mytool --name 'reviews.*' --json --no-commit --project boards |
  while read -r ev; do
    handle "$ev" && margin events --cursor mytool --commit "$(jq .seq <<<"$ev")" --project boards
  done
```

- A cursor is a named position in the log (`mytool`); one used for the first time starts at the
  end, so the tool hears what happens from now on (`--since 0` replays what is kept).
- With `--no-commit` a restart replays what was not committed: the tool must be safe to see an
  event twice (dedupe on `seq`). Stopped and started again, it resumes at its cursor: nothing
  appended in between is lost.
- `--follow` ends with exit 0 on ctrl-c or a closed stdout. The log rotates at a few MB and keeps
  two older generations; `seq` goes on counting, so a cursor stays valid across a rotation.
- An action {{user}} takes on a row (`<board>.<name>`) arrives here like any event; the row then
  shows `→ sent` until its content changes, or for about 10 s after a cursor moves past the event.

Block until one question is answered (`margin help watches` has the same for a watch):

```sh
margin wait pick --board plan --id Q1 --timeout never | jq -c .value
```

## Own rows on a board

```sh
margin owner add queue --board runs --owns run                       # once; the board must exist
printf '%s\n' '{"type":"row","id":"run-7","text":"sim A","glyph":"spin","parent":"run","as_of":"now","stale_after":"10m"}' |
  margin apply runs --as queue                                        # as often as the tool likes
margin owner ls                                                       # each owner and when it last wrote
```

- The owner's ids (`run` and `run-…`) are written only by `--as queue`; any other write there is
  refused, as with a handler's rows, and `--as` with an unregistered name is refused.
- `--as` takes components and ops (the line grammar a handler prints, `margin help handlers`),
  all or nothing.
  A write that changes nothing makes no revision and still counts as a write.
- A write is an update: a row the tool does not print stays. A tool that prints everything it
  has each time adds `--replace`: `./list-runs | margin apply runs --as queue --replace`. stdin
  is then the owner's whole state, in the order printed, and the owner's rows that stdin leaves
  out are removed (a `set`, `rm` or `move` of a row not in this stdin is refused). Only the
  owner's own ids are ever removed: the layout, another owner's rows and unowned rows stay. An
  empty stdin is refused, because a tool that crashed prints nothing too; a tool with no rows
  left prints `[]`. Leave `--replace` off a tool that prints partial updates.
- One writer per file: the owner's rows are kept apart from the board's layout, so a write
  `--as queue` never moves the board's `rev`. Whoever edits the layout with `--base-rev N` (an
  AI assistant, usually) is refused only when the layout itself changed since N, however often
  the tool wrote in between. The owner's own revision is `doc.owned["owner:queue"].rev` in
  `margin show runs --json`.
- A row may sit under a container of the layout that is not the owner's: `"parent": "<its id>"`
  (a table the layout defines and the tool fills with `tr` rows, a section, a tab). The
  container must be there: a missing parent is refused with a message that names it.
- `margin owner rm queue` leaves its rows on the board as ordinary content.
- **Stale rows**: write `"as_of": "now"` and `"stale_after": "10m"` on the rows, or once on the
  container they fill (margin stamps `now` with the write's time, and a row inherits both from
  around it). Once the newest `as_of` is older than that, the rows grey with their age (`◷
  3h`); `"expires_after": "1h"` takes them off the board instead. margin runs and restarts
  nothing: the age of the last write is the one thing it knows about a program it does not run.
- The actions {{user}} takes on owned rows still work, and reach the tool as events.
- `margin example runs --tool` is a complete outside tool built from these pieces: a run queue
  that takes submissions as events, runs them one at a time, and owns its rows.

## Tell a phone (what the pane's push used to do)

margin sends no notifications. A handler or a follower does, with whatever service you use:

```sh
margin handler add notify --on 'handler.failed' --on 'deploy.finished' -- ./notify.sh
# notify.sh:  while read -r ev; do curl -s -d "$(jq -r '.kind + " " + (.value|tostring)' <<<"$ev")" "$NTFY_URL"; done
```

For "Claude is waiting on you", use Claude Code's own `Notification` hook: it fires when the
session needs attention, with no margin involved.
