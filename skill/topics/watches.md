# watches: a row that keeps itself current: a CI run, a pull request, a unit, a file, a process, a port, a log or a disk, checked by the daemon on a timer

A watched row is one row whose state margin's daemon asks a *source* for, again and again, until
the thing finishes. You add it with one command and spend no more tokens on it: no polling by a
session, no row rewritten each turn. This is the one thing margin schedules itself.

```sh
margin watch add plan ci gh-run SteveUlin/margin 16234567890 --in now   # one row, checked every minute
```

## When a watched row is the right tool

Two mechanisms keep a board working, and both run in margin's daemon:

- **A watch** (this topic) keeps state current: the daemon asks a source on a timer and writes
  the answer into one row. One thing to follow (a run, a pull request, a unit, a file, a
  command's exit status) is one watch. A set that changes (a review queue, a tracker) is one
  watch too: its source writes the set's rows as their owner and reports a summary row, which
  greys by itself when the source stops (`margin example reviews`). A session or {{user}} adds a
  watch in one line.
- **A handler** (`margin help handlers`) runs when something happened: {{user}} pressed a key on
  a row, or a script emitted an event. It has no timer. Use it to do something, such as retry a
  job or open a link.

Underneath, as plumbing: an owner (`margin owner add`, `margin apply --as`) is how a source or
another program writes a set of rows, and `margin emit` is how a script makes an event
(`margin help integrate`). Numbers that change often go in a dataset (`margin help dashboards`).

## The row

```sh
margin watch add BOARD ID SOURCE [ARGS…] [--every LEN] [--until STATES] [--for LEN] [--keep LEN]
                 [--in PARENT] [--after ID] [--text TEXT] [--quiet]
margin watch ls [BOARD] [--json]        # state, source, last check, next check, failures in a row
margin watch rm BOARD ID [--keep-row]   # stop it; the row goes too unless --keep-row
margin watch pause|resume BOARD ID      # resume also restarts one that failed or ran out
margin watch logs BOARD ID              # a line per check, and the source's stderr
```

`add` registers the watch (`<project>/watches.json`), writes the row at once (`checking…`) and
makes sure the daemon runs. The board must exist: only `margin new` creates one.

- **`--every LEN`**: the gap between checks; the default is the source's, and never below its
  floor (a smaller value is raised, and stderr says so).
- **`--until STATES`**: also finish when the state is one of these, a comma list. `settled` means
  any state but `running` and `waiting`. A source that reports itself done always finishes.
- **`--for LEN`**: stop asking after this long; the default is `1d`, `never` keeps going.
  **Why a default:** a row nobody removed must not poll forever.
- **`--keep LEN`**: a finished row clears itself this long after it finished (`expires_after`).
- **`--in PARENT`, `--after ID`**: where the row goes, as `margin add` takes them.
- **`--text TEXT`** wins over the source's own text; with neither, the row says `SOURCE ARGS`.
- **`--quiet`** turns off the toasts below.

**The row's kind follows its parent.** Under a `table` it is a `tr`, anywhere else a `row`.

- **A `row`** takes `glyph` from the state (`running` is `spin`, `ok` is `done`, `fail` is
  `fail`, `waiting` is `you`, `idle` is `idle`), `text`, `aside` from `result`, and `since`,
  `detail`, `target`, `tag` and `who` when the source gives them.
- **A `tr`** fills each column whose key is a key of the source's output (a column named `state`
  of kind `state` gets the glyph name, of any other kind the word). `target` and `detail` are
  the row's. A table for it has the columns `state` (kind `state`), `text`, `result` and `since`
  (kind `age`); an extra output key fills a column of that name.

**The row belongs to its watch.** `margin set` on it is refused with "belongs to watch … (`margin
watch rm BOARD ID`)", as a handler's row is. Ids `run-1` and `run-12` do not collide.

### How a row shows what it is

- **Live**: each check writes `as_of` (the check's time) and `stale_after` (three intervals,
  at least interval plus timeout). A check that changes nothing changes only `as_of`, which
  the change test ignores: no change bar, no unseen mark.
- **Stale**: nothing to build. When the daemon is down, the source keeps failing or the watch is
  paused or ran out, no write arrives and the row greys with its age (`◷ 12m`) by itself.
- **Done** (exit 10, `done: true`, or a state named by `--until`): the final state is written
  with `as_of` and no `stale_after`, because a finished run stays true. The watch is removed
  and the row becomes ordinary content: whoever keeps the board can edit or `margin rm` it.
- **Cannot check yet** (it broke before it ever answered): the result says why at once, `cannot
  check (1 of 5): <reason>`, with the neutral mark.
- **Failed** (the source broke 5 times in a row): the row keeps the text, `target` and `since`
  the source last gave, and is `fail` with `watch failed: <reason>` as its result; the watch
  stays registered, not polled, until `resume` or `rm`.
- **Ended by hand**: `watch rm`. `margin rm <board> --yes` leaves the watch failing on a missing
  board: it gives up as `failed`, with no row.

## Built-in sources

They run inside the binary as a child process, so they take the same timeout and process group
as any source, and they only read. Each checks its parameters by shape (a unit name,
`owner/repo`, digits, an absolute path).

| name | parameters | what one check does | done when |
|---|---|---|---|
| `unit` | `UNIT [user\|system]` | `systemctl [--user] show` | never (`--until settled` for a oneshot) |
| `file` | `/abs/path` | `stat`: exists, size, mtime as `since` | never |
| `gh-run` | `OWNER/REPO RUN_ID` | `gh run view --json`, one API call | the run completed |
| `gh-pr` | `OWNER/REPO NUMBER` | `gh pr view --json … statusCheckRollup`, one call | merged or closed |
| `port` | `[HOST:]PORT` | a TCP connect (3 s): `listening` is `ok`, `closed` and no answer are `idle` | never (`--until ok`: when a server is up) |
| `pid` | `PID` | reads `/proc/PID`: its command line, `running`, `since` its start | it exits (`idle`, `exited`: margin cannot see its exit status) |
| `tail` | `/abs/path [DONE_TEXT [FAIL_TEXT]]` | the log's last line as `result`, its last 20 lines as `detail`; `idle` with no texts to look for | one of the last 20 lines holds DONE_TEXT (`ok`) or FAIL_TEXT (`fail`, wins) |
| `df` | `/abs/mount [PCT]` | `statvfs`: `73% used · 27 GB free`, `fail` at PCT (90) | never |
| `has` | `PATH TEXT` | whether the file, or any file under the directory, holds TEXT exactly: `“TEXT” at decode.rs:41`, or `fail` | never |
| `lacks` | `PATH TEXT` | the other way round: `fail` once TEXT is there, with the place | never |

Defaults: `unit` every 15 s (floor 5 s), `file` 10 s (2 s), `gh-run` and `gh-pr` 1 m (floor 30 s),
`port` and `pid` 10 s (2 s), `tail` 5 s (1 s), `df` 5 m (10 s),
`has` and `lacks` 30 s (2 s). Those two pass over hidden entries, links, `target`, `node_modules`,
`dist`, `build` and `__pycache__`, and give no answer (never a wrong one) for a path that is not
there, a file over 8 MB or more than 20,000 files.

```sh
margin watch add plan build pid 41233 --text "release build"        # a background job, until it exits
margin watch add plan tests tail /tmp/test.log "test result: ok" FAILED --every 2s
margin watch add plan web port 5173 --until ok                      # the dev server is up
```
The `gh` sources need `gh` installed and logged in; without it the row fails as `watch failed:
gh: not logged in`, and a network error or a rate limit is not counted as a failure.

## An assumption that tests itself

A `claim` takes a `check`: a source and its parameters, as a watch does. The daemon asks it on a
timer and the claim says whether it holds.

```sh
margin add plan now claim A1 "The consumer is idempotent" check='has consumer.yaml "idempotent: true"'
margin add plan now claim A2 "Nothing in src dedups by hand" check='lacks src "dedup("'
margin add plan now claim A3 "The database is up" check='port 5432'
margin add plan now todo t1 "Retry on a timeout" rests_on=A1,A2
```

- `ok` holds (a green tick in place of the bulb). `fail` and `idle` are broken: a red cross, what
  was found under it, and every open step resting on it turns red. Anything else, or no answer, is
  `cannot check`, and says why.
- Broken takes two answers in a row, three seconds apart, so a file caught half written breaks
  nothing. Holding again takes one. An answer that stays the same is asked for less often, up to
  every five minutes; a tick more than twenty minutes old (the daemon is down) is not shown.
- You hear of it once, at your next tool call or prompt: `assumption plan.A2 … is broken: “dedup("
  at decode.rs:41; resting on it: t1`. No toast, and it wakes nobody. The events are `broke` and
  `held`.
- It names a source, never a command; an unknown one is refused as you write it. For a command of
  your own, {{user}} registers it once (`margin source add NAME --check -- cmd`). A relative path
  counts from the directory you write it in. Ending: `margin set plan A1 check=`, or remove the claim.

## Write a source

A *source* is a kind of watcher: a name and a command. One run answers for one row, and the
watcher links nothing of margin.

- **Started** by argv exec, no shell: the registered command, then the row's parameters as
  further arguments (`$1`, `$2`). stdin is empty. The directory and `PATH` are those of the
  shell that registered it.
- **Environment** adds `MARGIN_SOURCE`, `MARGIN_BOARD`, `MARGIN_WATCH` (the row's id),
  `MARGIN_STATE` (the state it reported last, empty the first time), `MARGIN_PROJECT`,
  `MARGIN_HOME` and `MARGIN_BIN`.
- **stdout**, at most 64 KB. If it starts with `{`, one flat JSON object: `state` (`running`,
  `ok`, `fail`, `waiting`, `idle`), `text` (what the row is), `result` (a few words: where it
  stands), and optionally `detail`, `target`, `since` (RFC 3339) and `done` (`true`: finished,
  as exit 10), plus any other keys, which fill table columns of the same key. Anything else is
  plain text, and its first line is the `result`.
- **Exit status**: `0` this is the state now, ask again later. `10` this is the final state:
  stop. `11` cannot tell right now (offline, rate limited): nothing is applied, it is asked
  again with backoff, and it never counts as a failure. Any other exit, or a timeout, means the
  source is broken: nothing is applied, it backs off, and the fifth in a row fails the watch.
- **A check** (`--check`) is any command with no protocol: exit 0 is `ok`, another exit is
  `fail`. `result` is its first stdout line, else its last stderr line, else `exit N`.

Ten lines of shell:

```sh
#!/bin/sh
# disk.sh MOUNT: how full a mount is
pct=$(df --output=pcent "$1" | tail -1 | tr -dc 0-9) || exit 11
state=ok; [ "$pct" -ge 90 ] && state=fail
printf '{"state":"%s","text":"disk %s","result":"%s%%"}\n' "$state" "$1" "$pct"
```

```sh
margin source add disk --every 5m --about "MOUNT: how full a mount is" -- ~/bin/disk.sh
margin source add tests --check --every 10m -- cargo test -q     # a check
margin source run disk /                                         # once, in the foreground: what a row would get
margin watch add plan disk-root disk /                           # then a row uses it by name
margin source ls                                                 # built-in and registered, with their parameters
```

`margin source add NAME [--every 30s] [--min-every 5s] [--timeout 20s] [--check] [--about TEXT]
-- CMD…`, `source ls [--json]`, `source rm NAME`, `source run NAME [ARGS…]`. `add` refuses a name
that exists or a built-in's. Sources are per machine (`<home>/sources.json`), not per project: a
watcher kind is a tool, registered once. Try a new one with `source run` before a row uses it.

## Scheduling and cost

One scheduler thread in the daemon sleeps until the next due time: no tick, no model, no pane.
A check is a child process and one file write.

- **Interval**: the gap from the end of one check to the start of the next, times a jitter of
  0.9 to 1.1 drawn from the board, the id and the check's number, so rows do not move in step.
- **First check** at once. After a daemon start, a watch whose time passed is due within 10 s
  or its interval, whichever is less, spread so a restart is not a burst.
- **Backoff**: after a failure or an exit 11 the gap is the interval times 2 to the number of
  failures in a row, at most 16 intervals and at most an hour. A success resets it.
- **Give-up**: 5 broken runs in a row. Exit 11 does not count.
- **Caps**: 4 checks at once per daemon and 2 per source; a check over the cap waits its turn.
- **Timeout**: the source's, 20 s unless set; the whole process group gets TERM, then KILL.
- **Lifetime**: `--for`, 1 d unless set. The watch then becomes `expired` and its row greys.
- **GitHub arithmetic**: `gh-run` and `gh-pr` make one call a check, so one row at the 1 m
  default is 60 calls an hour, and ten rows are 600 of the 5000 an hour GitHub allows. The floor
  of 30 s caps one row at 120 an hour; keep `--every` at a minute or more for a long run.

## Trust

A watched row makes margin run something on a timer, and a session may add the row. So:

- **A row names a source and gives parameters; it never gives a command.** The daemon runs only
  the command stored for a registered source or a built-in, and an unknown source is refused at
  `watch add`. `margin source add` is an act like `handler add`: run it only when {{user}} asked.
- **Parameters are arguments, never a shell string.** `watch add` refuses one that starts with
  `-`, holds a control character or is over 256 bytes, and more than 8 of them.
- **A token is never a parameter.** Parameters are stored in `watches.json` and shown by `watch
  ls`; a source reads its credential from a file or an environment variable it knows. Output text
  has control characters removed and is cut (`text` 200, `result` 80, `detail` 2000 characters).

## Notification

A watch appends an event, by `watch:<id>`, about the board and the row, when its state changes
and when it ends. What each one's `value` holds:

- **`watch.changed`**: the state the source reported moved between two checks. `source`,
  `args`, `from` and `to` (the two states), `text` (the row's) and `result` (the new one). The
  first answer after `checking…` appends none: there was no state before it.
- **`watch.done`**: it finished (exit 10, `done: true`, or a state named by `--until`). The same
  keys, `to` the final state; `from` is empty when it finished on its first answer.
- **`watch.failed`**: it gave up after 5 broken runs. The same keys, `to` is `fail` and `result`
  `watch failed: <reason>`, plus `error`, the reason alone.
- **`watch.expired`**: its `--for` ran out. `source`, `args`, `state` and `result` (the last the
  source reported) and `for` (the lifetime, in seconds); no `text`.

Beside the events:

- The row changes with a change bar, and a `fail` puts the `✗` on the board's tab.
- A toast shows on the board when a watch finishes, turns `fail` or recovers.
  `--quiet` turns it off.
- A handler does anything else with no model, such as a push to a phone:

```sh
margin handler add watch-push --on 'watch.done' --on 'watch.failed' -- ./push.sh
```

```sh
#!/bin/sh
# push.sh: one event per line on stdin; send "text: result" to a notifier
while read -r ev; do
  msg=$(printf '%s' "$ev" | jq -r '"\(.value.text): \(.value.result)"')
  curl -s -d "$msg" "$NTFY_URL" >/dev/null
done
```

## Sleeping on a watch

To learn when a watch ends without polling it, sleep on its event. `margin wait` blocks until a
matching event is in the log, prints it as one `margin events --json` line and exits; it holds
no lock, so the daemon and the pane go on as usual.

```sh
seq=$(margin watch add plan ci gh-run SteveUlin/margin 16234567890 --in now --json | jq .seq)
margin wait watch.done watch.failed watch.expired --board plan --id ci --since "$seq" --timeout 30m
```

- **Run the `wait` as a background command** (in Claude Code, `run_in_background`): the session
  is re-invoked when it exits and spends nothing while it sleeps.
- **Exit 0**: the line on stdout is the event. `.kind` says how the watch ended, and `.value.to`
  and `.value.result` what it ended with.
- **Exit 124**: the timeout passed and the watch still runs. Decide whether to wait again (the
  same line, the same `--since`) or to leave the row to show the outcome.
- **`--since SEQ`** takes the events after SEQ. `watch add --json` reports as `seq` the log's
  last seq before the watch was registered, so an end that lands before the `wait` starts is
  still found. Without `--since`, only events appended after the `wait` starts count.
- `--timeout` is 1h unless set, `never` waits for ever. Exit 3: no such board; 130: stopped by
  a signal. `margin wait --help` has the rest.

## When the pane, the daemon or the machine stops

- **The pane closed**: the watch goes on. margin has no record of which panes show a board, and
  the point of a CI watcher is the news while nobody looks; the lifetime and the give-up bound
  the cost instead.
- **The daemon stopped** (SIGTERM, a kill, a rebuild): a check in flight is stopped with its
  process group and the watch stays `live`. Registrations are files in the store; the next
  daemon resumes each from its status file. Until then the rows grey with their age.
- **A reboot**: the daemon comes back as for handlers, at the first margin command that appends
  an event (a live watch counts as a reason to start it) or at login with `margin daemon
  install` (`margin help lifecycle`). The daemon stays up while a watch is live and exits when
  no handler and no live watch is left.
