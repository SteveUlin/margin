# Watched rows: a row that keeps itself current (design, 2026-12-19)

The ask (sulin): "a system where an ai can add rows to a table that get auto updated without
needing to spend tokens on every update. So like a ci watcher", and a way for someone to write a
new kind of watcher without touching margin's internals.

## What exists, and the gap

Read in the source at `pvqzpxzr`:

- **Handlers** (`handler.rs`): the daemon runs a registered command when an event arrives; its
  stdout is committed into rows it owns by id prefix (`Store::handler_commit`). No timer: cron
  or a systemd timer emits the refresh event.
- **Owners** (`owner.rs`): an outside program writes a prefix with `margin apply --as`;
  `--expect-every` marks its rows stale when it stops.
- **`as_of` / `stale_after` / `expires_after`** (`doc.rs` `Clock`): a block greys with its age
  once it is past its length, and `Block::hash` leaves `as_of` out, so a refresh that changes
  nothing marks nothing as changed.
- **The daemon** (`daemon.rs`): one per project under a `flock`, started on demand, a systemd
  unit on request, stops process groups cleanly, follows the pinned build.

That is about 80% of the ask. The gap, all of it in `crates/margin` (vellum does not change):

1. Nothing in margin owns a clock. A person edits a crontab once per fetcher.
2. A fetcher is registered by a person as a whole command line and owns a whole prefix. There is
   no unit an AI can add safely: "this one row, from that kind of watcher, with these
   parameters".
3. A handler's contract (events in, ops out) is more than a watcher needs. A watcher answers one
   question: what is the state of this thing now, and is it finished?

## Decisions

### 1. Where it lives: in margin's daemon

A third tool would need its own daemon, lock, start-on-demand, unit file, process-group
handling, logs, and a registered owner per row to write through `margin apply --as`: a second
copy of `daemon.rs` and `handler.rs` that the other user must also install and learn. The
daemon already has every one of those. So: the daemon gains one scheduler thread, and "margin
has no timer" becomes "handlers have no timer; watched rows are the one thing the daemon
schedules". vellum stays the elements, margin stays the store, the pane and the daemon; the pane
still runs nothing.

- **Who owns scheduling**: the project's daemon. It stays up while a watch is `live`, exits
  (as today) when no handler and no live watch is left.
- **No pane open**: it keeps polling. Why not pause: margin has no reliable record of which
  panes show a board (view events are log lines with no liveness), and the point of a CI
  watcher is the news while nobody looks. Cost is bounded instead by the end condition, the
  lifetime (`--for`, default 1 d), interval floors and give-up (4 below).
- **Restart**: registrations are files in the store. The next daemon resumes them: due times
  come from each watch's status file, spread so a restart is not a burst. After a reboot the
  daemon comes back as today: at the first margin command that appends an event (`daemon::wake`
  now also counts live watches), or at login with `margin daemon install`.
- **A third party's source** is an executable registered by name; it links nothing of margin.

### 2. The source contract (`margin help watches` states it)

A *source* is a kind of watcher: a name and a command. One run answers for one row.

- **Started** by argv exec, no shell: the registered command, then the row's parameters as
  further arguments (`$1`, `$2`). stdin is empty. cwd and PATH are those of the shell that
  registered it. Environment adds `MARGIN_SOURCE`, `MARGIN_BOARD`, `MARGIN_WATCH` (the row's id),
  `MARGIN_STATE` (the state it reported last, empty the first time), `MARGIN_PROJECT`,
  `MARGIN_HOME`, `MARGIN_BIN`.
- **stdout**, at most 64 KB. If it starts with `{`: one JSON object, flat:
  `state` (`running` `ok` `fail` `waiting` `idle`), `text` (what the row is), `result` (a few
  words: where it stands), and optionally `detail`, `target`, `since` (RFC 3339), `done`
  (`true`: finished, same as exit 10), plus any other keys (they fill table columns of the same
  key). Otherwise: plain text, and its first line is `result`.
- **Exit status**: `0` this is the state now, ask again later. `10` this is the final state:
  stop. `11` cannot tell right now (offline, rate limited): nothing is applied, asked again
  with backoff, never counted as a failure. Anything else, or a timeout: the source is broken;
  nothing is applied, it backs off, and after 5 in a row the watch gives up (`failed`).
- **A check** (`margin source add NAME --check -- CMD`): any command, no protocol. Exit 0 is
  `ok`, another exit is `fail`; `result` is its first stdout line, else its last stderr line,
  else `exit N`. This is the command / exit-code watcher.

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
margin source ls                                                 # built-in and registered, with their parameters
```

`margin source add NAME [--every 30s] [--min-every 5s] [--timeout 20s] [--check] [--about TEXT] -- CMD…`,
`source ls [--json]`, `source rm NAME`, `source run NAME [ARGS…]`. Sources are per machine
(`<home>/sources.json`), not per project: a watcher kind is a tool, registered once.

**Built in** (in the binary; run as the child `margin source builtin NAME ARGS…`, so they take
the same path, timeout and process group as any source):

| name | parameters | what one run does | done when |
|---|---|---|---|
| `unit` | `UNIT [user\|system]` | `systemctl [--user] show` (read only) | never by itself (`--until settled` for a oneshot) |
| `file` | `/abs/path` | `stat`: exists, size, mtime as `since` | never |
| `gh-run` | `OWNER/REPO RUN_ID` | `gh run view --json` (one API call) | the run completed |
| `gh-pr` | `OWNER/REPO NUMBER` | `gh pr view --json … statusCheckRollup` (one call) | merged or closed |

Defaults: `unit` every 15 s (floor 5 s), `file` 10 s (2 s), `gh-*` 1 m (floor 30 s: ten rows
are 600 calls an hour of GitHub's 5000). Built-ins run with the daemon's PATH and check their
own parameters (a unit name, `owner/repo`, digits, an absolute path), and put `--` before them.

### 3. The row contract

```sh
margin watch add BOARD ID SOURCE [ARGS…] [--every LEN] [--until STATES] [--for LEN] [--keep LEN]
                 [--in PARENT] [--after ID] [--text TEXT] [--quiet]
margin watch add plan ci gh-run SteveUlin/margin 16234567890 --in now      # the one line an AI runs
margin watch ls [BOARD] [--json]        # state, source, last check, next check, failures in a row
margin watch rm BOARD ID [--keep-row]   # stop it; the row goes too unless --keep-row
margin watch pause|resume BOARD ID      # resume also restarts one that failed or ran out
margin watch logs BOARD ID
```

- `add` registers the watch (`<project>/watches.json`), writes the row at once (`checking…`),
  and makes sure the daemon runs. The board must exist (as everywhere: only `new` creates).
- **The row's kind follows its parent**: under a `table` it is a `tr`, anywhere else a `row`.
  - `row`: `glyph` from `state` (`running`→`spin`, `ok`→`done`, `fail`→`fail`, `waiting`→`you`,
    `idle`→`idle`), `text`, `aside` from `result`, and `since`, `detail`, `target`, `tag`, `who`.
  - `tr`: each column whose key is a key of the output gets that value (a `state` column of
    kind `state` gets the glyph name, of any other kind the word); `target` and `detail` are
    the row's. A table for it: columns `state` (kind `state`), `text`, `result`, `since`
    (kind `age`).
  - `--text` wins over the source's `text`; without either it is `SOURCE ARGS`.
- **Ownership**: the row belongs to its watch (`Claim { kind: "watch", feed: ID, owns: ID }`,
  its file `<board>/owned/watch.<ID>.json`), so a `margin set` on it is refused with
  "belongs to watch … (`margin watch rm BOARD ID`)", exactly as a handler's row is. Two ids
  collide only when one covers the other by `store::owns` (`run-1` and `run-12` do not).
- **Live / stale / done / failed**, with what exists:
  - *live*: every applied check writes `as_of` (the check's time) and `stale_after` (three
    intervals, at least interval + timeout). Unchanged content changes only `as_of`, which
    `Block::hash` ignores: no change bar, no unseen mark.
  - *stale*: nothing to build. If the daemon is down, the source keeps failing or the watch is
    paused or ran out, no write arrives and the row greys with its age (`◷ 12m`) by itself.
  - *done* (exit 10, `done: true`, or a state named by `--until`): the final state is written
    with `as_of` and no `stale_after` (a finished run stays true), with `expires_after` when
    `--keep LEN` is given (the pane then clears it by itself). The watch is removed from the
    registry and the row goes back to the board's layout as ordinary content, as `owner rm`
    does: whoever keeps the board can now edit or `margin rm` it.
  - *failed* (the source gave up): the row is rewritten as `fail` with `watch failed: <reason>`
    as its result; the watch stays registered as `failed`, not polled, until `resume` or `rm`.
- `--until STATES`: also finish when the state is one of these (comma list; `settled` = any
  state but `running` and `waiting`). A source's own done always finishes.
- `--for LEN` (default `1d`; `never`): stop asking after this long. The watch becomes `expired`
  and its row goes stale by itself. Why a default: a row nobody removed must not poll forever.
- **Removed**: `margin watch rm`, or by itself when done. `margin rm <board> --yes` leaves the
  watch failing on a missing board: it gives up as `failed` without a row.

### 4. Scheduling and cost

One scheduler thread in the daemon (`watched.rs`), sleeping in `poll(2)` until the next due
time, a registry change, a finished check or a stop: no tick.

- **Interval**: the gap from the end of one check to the start of the next, times a jitter of
  0.9 to 1.1 (from a hash of board, id and the check's number: repeatable, never in step with
  its neighbours). `--every`, else the source's default, never below the source's `min_every`
  (raised, and said so on stderr).
- **First check** at once. **After a daemon start**, a watch whose time has passed is due
  within `min(interval, 10 s)` at a point its hash picks, not all at the same moment.
- **Backoff**: after a failure or an exit 11, `interval × 2^n`, at most 16 intervals and at
  most an hour (never less than the interval). A success resets it.
- **Give-up**: 5 broken runs in a row (exit 11 does not count).
- **Caps**: 4 checks at once per daemon, 2 per source. A due check over the cap waits its turn.
- **Timeout**: the source's (default 20 s); the whole process group gets TERM, then KILL.
- **No model, no pane**: a check is a child process and one file write.

### 5. Trust

A watched row makes margin run something on a timer, and a model may add the row. The rule:

- **A row names a source and gives parameters; it never gives a command.** The daemon runs only
  the command stored for a registered source (`margin source add`, an act like `handler add`:
  the skill says never unasked) or a built-in. An unknown source is refused at `watch add`.
- **Parameters are arguments, never a shell string**, and are refused at `watch add` when one
  starts with `-`, holds a control character, is longer than 256 bytes, or there are more
  than 8. Built-ins check theirs by shape as well. Built-ins only read.
- **No secrets**: parameters are stored in `watches.json` and shown by `watch ls`, so a token is
  never a parameter; a source reads its credential from a file or the environment it knows, as
  a handler does. Output text has control characters removed and is cut (`text` 200, `result`
  80, `detail` 2000 characters) before it reaches a row or the log.
- Not solved: margin cannot tell a person's `source add` from a session's. It is the same
  standing as `handler add` today.

### 6. Notification, with what margin has

Every change of `state` appends an event, by `watch:<id>`, about the board and the row:
`watch.changed` (`{source, args, from, to, text, result}`), `watch.done` (the same with the
final state), `watch.failed`, `watch.expired`. So:

- the row changes, with a change bar, and a `fail` puts the `✗` on its tab (existing);
- a toast on the board when it finishes, turns `fail`, or recovers (`--quiet` turns it off);
- a handler `--on 'watch.*'` does anything else (a phone push through ntfy) with no model.

Left for later: `--wake`, handing the event to the session that keeps the board. The hooks
deliver only a person's decisions today (`hook.rs` `unread`), and widening that is a change to
the session contract that deserves its own design.

## Rejected

- **A third binary**: a second daemon to install, a second lifecycle; see 1.
- **A timer that only emits events** (`margin every 5m emit x.refresh`) feeding handlers: it
  removes cron but keeps "a person registers a command line per board", so an AI still cannot
  add one row safely, and per-row parameters, end conditions and give-up have nowhere to live.
- **A built-in `cmd` source taking the command from the row**: it is the hole rule 5 closes.
  A command becomes a source by registration (`--check`).
- **`--expect-every` on the row's owner file for staleness**: it marks through a section's
  header note; `as_of`/`stale_after` on the row itself is the newer, per-row mechanism and
  needs nothing new.
- **Keeping a finished watch registered**: it would need pruning; handing the row back uses the
  path `owner rm` already has.
- **Pausing while no pane shows the board**: see 1.

## Files and interfaces (fixed, so builders can work side by side)

- `crates/margin/src/builtins.rs` (builder B, self-contained):

  ```rust
  pub struct Builtin { pub name: &'static str, pub args: &'static str, pub about: &'static str,
                       pub every: f64, pub min_every: f64, pub timeout: f64 }
  pub const ALL: &[Builtin];
  pub fn get(name: &str) -> Option<&'static Builtin>;
  /// Refuse parameters of the wrong shape, in words a model can act on.
  pub fn check_args(name: &str, args: &[String]) -> Result<(), String>;
  /// One run: prints the protocol's JSON object on stdout, a reason on stderr; returns the exit status.
  pub fn run(name: &str, args: &[String]) -> i32;
  ```

  Each built-in is a pure function from its tool's output to the protocol object, with the
  tool call injected (`&dyn Fn(&str, &[&str]) -> Result<(i32, String, String), String>`), so
  its tests need no `systemctl`, no `gh` and no network.
- `crates/margin/src/source.rs` (builder A): `Source`, the registry in `<home>/sources.json`
  (built-ins appear in it as `["margin", "source", "builtin", NAME]`), `Output` and its parser
  (JSON / plain / check), `Outcome { Live(Output), Done(Output), Later, Broken(String) }`, the
  parameter rules, and `run_once` (spawn, timeout, process group: the pattern of
  `handler::Worker::spawn` and `exec`, shared where it can be).
- `crates/margin/src/watched.rs` (builder A): `Watch`, the registry in `<project>/watches.json`,
  status and log files in `<project>/watches/`, `block_for` (output → `row` or `tr`, pure), the
  schedule arithmetic as pure functions of `now` (interval, jitter, backoff, start spread),
  and the scheduler thread.
- `store.rs`: claims of kind `watch` wherever `handler` and `owner` claims are read; one commit
  under the lock (`watch_commit`: the row, the events).
- `daemon.rs`: start and stop the scheduler; stay up while a watch is live; `wake` counts them.
- `main.rs`: `margin source …`, `margin watch …`, their help.

## Tasks, each with the tests that accept it (tests first)

**B1. Built-ins** (`builtins.rs`, own change).
- `unit`: `ActiveState=active` → `ok`, `activating` → `running`, `failed` → `fail`, `inactive`
  → `idle`; `result` is `active (running)`-style; `since` from the state-change stamp; a unit
  systemd does not know → `idle`, `not found`. `gh-run`: in progress → `running` with
  `N/M jobs`; completed success → `ok`, exit 10; failure → `fail`, exit 10, the failed jobs in
  `detail`; `target` is the run's URL. `gh-pr`: checks pending → `running`, one failing →
  `fail` with names, all passing → `ok`; merged or closed → exit 10. `file`: exists (size,
  mtime) / missing → `idle`.
- `gh` not installed or not logged in → a broken run (exit 2) whose stderr says which; a
  network error or rate limit → exit 11.
- `check_args` refuses `-x`, `../x` as a repo, a relative path, a non-number run id, a wrong
  count, each with the usage line.

**A1. Sources** (`source.rs`, `margin source …`).
- Parser: JSON object, plain text, check mode; exit 0 / 10 / 11 / other / timeout map to the
  four outcomes; `done: true` is Done; control characters go, long strings are cut; 64 KB cap.
- Registry: `add` refuses a name that exists or a built-in's name; `rm` refuses a built-in;
  `ls` lists both kinds; a corrupt file is an error, not "no sources".
- `source run NAME ARGS` prints the outcome and the row fields; a 30 s sleep with
  `--timeout 1s` is Broken("timed out…") and leaves no process behind.
- Parameters starting with `-`, with a control character, over 256 bytes or more than 8 are
  refused.

**A2. Watches without the daemon** (`watched.rs` registry, `block_for`, store claims, CLI).
- `watch add` on a board that does not exist, an unknown source, a bad parameter, an id another
  claim covers: each refused, nothing written. `run-1` beside `run-12`: both accepted.
- After `add`: the row is on the board under `--in` (a `tr` in a table, a `row` elsewhere) and
  `margin set BOARD ID …` is refused naming the watch. `watch rm` removes row and registration;
  `--keep-row` leaves an ordinary row that `margin set` can change.
- `block_for`: the mappings of 3, for a row and for a table with and without a `state` column;
  an extra output key fills a column of that name; `--text` wins.
- Schedule functions: jitter stays in 0.9..1.1 and differs between two ids; backoff doubles to
  16 intervals and one hour; an interval under the floor is raised; the start spread is within
  `min(interval, 10 s)`.

**A3. The scheduler** (`watched.rs` thread, `daemon.rs`), with the clock where a test can hold
it for the arithmetic and real short intervals (floor lowered through a test-only source) for
the end-to-end ones in `crates/margin/tests/`.
- A watch on a script source that counts its runs: the row changes on its own at least twice,
  each write carries a newer `as_of`, a run that prints the same thing appends no event and
  leaves the block's hash unchanged.
- Exit 10: final row has no `stale_after`, the watch is gone from `watch ls`, the row is
  ordinary content (`margin set` works), one `watch.done` event; with `--keep 1h` the row has
  `expires_after`.
- `--until settled` ends on the first `ok`. `--for 2s` leaves the watch `expired` and appends
  `watch.expired`.
- Five broken runs: `failed`, the row says `watch failed: …`, one `watch.failed`; `resume`
  polls again. Exit 11 any number of times: still `live`, no failure counted.
- A state change appends exactly one `watch.changed` with `from` and `to`, and a toast unless
  `--quiet`.
- Six due watches of one source never run more than 2 at once; of three sources never more
  than 4.
- The daemon stays up with one live watch and no handler, exits after the last watch is done,
  and `margin emit` with a live watch and no daemon starts one. SIGTERM kills a running
  source's process group and leaves the watch `live`. A daemon restart resumes without running
  every watch in the same instant.
- `pause` stops the checks; `resume` restarts them.

**C1. Words and a picture** (cheaper model).
- `skill/topics/watches.md` (registered in `help.rs`), the source contract and the row contract
  above in the reference's voice; `handlers.md`, `dashboards.md`, `lifecycle.md`, `integrate.md`
  and the doc comments that say "margin has no timer" corrected; README ("What it does", and
  the change notes); `skill/SKILL.md` teaches the one line within its 150-line cap.
- `tests/shot/boards/watched.json` with its line in `tools/gallery_notes.txt`: a table of
  watched rows as the daemon writes them (live running, live ok, stale, done with a failure,
  `watch failed`), at the pinned clock; its two pictures approved by a reviewer that did not
  write it.

## Proof (the coordinator's, after the gate)

A private store, the daemon started by `watch add`, one row on the `file` or `unit` source and
one on `gh-run` against a public run: the row seen updating twice with no command in between,
finishing, and going stale after the daemon is stopped.
