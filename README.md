# margin

margin is a live terminal pane and the CLI that feeds it. A *board* is a document of typed
components (plan steps, questions, tables, run strips, plots); anything with a shell writes one,
and `margin view` draws it and redraws as it changes. What you do in the pane (tick a step, pick
an answer, press a key on a row) is appended to an event log, and handlers you register are run
for the events they asked for. No AI is involved in any of that. One consumer of it is
[Claude Code](https://claude.com/claude-code): a session keeps its plan in the pane and your
clicks go back to it (see [With Claude Code](#with-claude-code)). `vellum`, the second crate in
this workspace, is the terminal UI toolkit margin draws with.

The pane is not a rendered markdown file. Each row is a typed component with a stable id; whoever
writes the board owns its content, you own the decisions, and every decision is one event that a
handler, a script following the log, or a session's hooks can act on.

## What it does

- **Boards.** `margin new` creates one, `margin add/set/rm/move` and `margin apply` change it,
  and every write is checked against a schema (`margin schema`). Plan steps, questions with
  options, claims you can strike and that can test themselves, sections, text, tables, run strips, name badges, plots,
  timelines, budget meters, code maps (a tree of parts with what each uses and is used by).
- **A pane that only reads.** `margin view` watches the store and redraws; tabs show several
  boards (`margin view plan reviews`, `margin tab`); a detail panel shows the focused row in
  full. It runs nothing and opens nothing by itself.
- **Events.** Each decision and each action's key is a line in the project's log. `margin events`
  reads it, from a seq or a named cursor, once or following; `margin emit` appends a named event
  from a script or CI.
- **Watches and handlers** keep a board current and make it act, both run by margin's daemon. A
  *watch* keeps state current: one command makes a row that the daemon keeps by asking a
  *source* (a unit, a file, a process, a port, a log, a disk, a GitHub run or pull request, or a
  script you register) on a timer, and that ends and notifies when the thing finishes, with no
  session in the loop:
  `margin watch add plan ci gh-run SteveUlin/margin 16234567890 --in now`. A source may also
  write a whole set of rows (a review queue), so one watch keeps a table current. `margin wait`
  sleeps until a watch's end is in the log. A *handler* is a command the daemon runs when an
  event is appended (`margin handler add`): a key you press on a row, or a script's `margin
  emit`. `margin help watches` has the row contract and how to write a source.
- **Owners and datasets** are the plumbing under them. An *owner* is a program margin does not
  run, registered as the writer of its rows (`margin owner add`, then `margin apply <board> --as
  <owner>`; with `--replace` stdin is everything the owner has, and its rows left out are
  removed). A *dataset* holds numbers that change often (`margin data add`, `margin data
  append`): a plot or a table bound to it by name reads it when the pane draws, so a live plot
  needs no write to the board.
  A block with `expires` (an RFC 3339 time) stops being drawn once it passes, and its section
  counts it (`+1 expired`; the pane's bottom line does for a block with no section around it), so a
  status page clears what is no longer true by itself. A block
  with `as_of` (when it was last known true, or `now`) and `stale_after` (a length) turns grey,
  one line and aged (`◷ 47m`) once that length has passed, and a section of nothing but stale
  blocks folds to one row; `expires_after` clears it a length after `as_of`. A writer that may
  die says `"as_of": "now", "stale_after": "10m", "expires_after": "1h"` on what it just checked,
  and refreshes the block it checked again; a section stays fresh while any row in it is.
  Whoever keeps rows current owns them; nobody else can overwrite them. `margin help integrate`
  has the plumbing, and the one recipe for a scheduler outside margin (cron, systemd).
- **Dashboards.** A pull-request queue, service health, a work tracker: `margin example` prints
  three complete ones (board, source script, sample data); `margin help dashboards` covers the pieces.
  A table stripes its rows, keeps its header in view while a long one scrolls, sorts by a column
  (a click on its title, or `s` on a row), takes a totals row, draws a status as a pill and a
  share as a small bar in a cell, and in a pane too narrow for its columns draws each row as a
  card. A `columns` block sets short facts or two sections side by side where each column gets
  at least its `min` cells, and draws them one after another anywhere narrower. A board without one
  is laid out by the pane: what you read and answer at the left, the changes, maps and tables beside it.
- **Trails.** `margin walk` explains something as stops on one line: why a change is so (what was
  wrong, the idea, the dead ends branching off it), how its parts connect (one concrete thing
  followed from part to part, each saying what it hands on), or how something works. A stop says
  what the part is for and shows the delta itself; changed parts wear a mark, parts only passed through are grey,
  and what leans on a part says what would break. `a` on a stop asks Claude for more about it. margin
  checks what each stop cites, keeps that out of sight, and marks only what to trust less: a
  guessed link, a reason rebuilt afterwards, code that has changed since. `margin walk --draft REV`
  starts one from a jj or git change, `margin walk PART --map BOARD` from a map
  (`margin help walks`). `margin trail add` keeps the reasons while the change is being made.
- **Shipped scripts** (`providers/`): a jj change ledger, a monitor of Claude Code sessions, a board
  of queued messages, a turn ledger, a timeline of one session's turns and subagents with the
  tokens they used. Each one's header gives the lines that register it: a handler for a refresh
  event, or an owner for the one that loops.
- **Why.** `margin why FILE:LINE` (or a board, or a block on it, even one long removed) says which
  step, pick and assumption led there, from what was recorded, and "no record" where there is none.
- Also: long-form notes (`margin doc`), and toasts.

## Install

```sh
git clone https://github.com/SteveUlin/margin && cd margin
cargo build --release                           # or: nix build
```

That is all the core needs: the binary is `target/release/margin`. `margin help setup` has the
rest: pinning a build, PATH, projects, the daemon, Claude Code.

Working on margin: `cargo test` never touches your real store. `.cargo/config.toml` sets
`MARGIN_TEST_GUARD` for everything cargo starts, and margin then refuses the real store
(`~/.local/state/margin`) with a message that names the fix; a test gives its own `MARGIN_HOME`
or `--home`. So `cargo run -p margin` on the real store needs `MARGIN_TEST_GUARD=off`. The
installed binary, and a dev build started by its path, never see the variable.

## Quick start

By hand, in any directory:

```sh
margin new plan --title "Fix the flake"     # create: the only command that makes a board
margin add plan - section steps title=Steps
margin add plan steps todo t1 "Reproduce the flaky test"
margin ask plan Q1 "Seed from the test name?" yes no --suggest yes
margin ask plan Q2 "What should the tag be called?"     # no options: the answer is typed into the card (enter opens it, enter sends)
margin open plan        # in Zellij: a split beside the tab you ran it from; elsewhere it prints the `margin view` command to run
margin set plan t1 status done
margin events           # what you did in the pane, and what became of the plan
```

Typing an answer: in a one-line answer `Enter` sends. In a box of several rows (`--lines N`)
`Enter` starts a line and `Alt-Enter` sends. In a form (`--fields`) `Tab` and `Shift-Tab` move
between the fields, and `Enter` moves to the next and sends on the button. `Shift-Enter` is
whatever your terminal sends for it: where the config maps it to Alt-Enter's bytes (ESC CR; in
Ghostty `keybind = shift+enter=text:\x1b\r`, as on the author's machine) it sends too,
elsewhere it starts a line. `Esc` leaves and keeps the draft.

A timeline of who ran when, and a budget meter under it:

```sh
margin new agents --title "Agents"
margin add agents - timeline tl window=30m
margin add agents tl span r1 "survey" lane=researcher start=$(date -u -d '-12 min' +%FT%TZ)
margin add agents tl span b1 "build" lane=builder start=$(date -u -d '-7 min' +%FT%TZ) status=waiting
margin set agents r1 status=ok end=$(date -u +%FT%TZ)       # a span without an end is still running
margin add agents - meter tok label=tokens used=412000 limit=1000000 unit=tok \
  thresholds='[800000]' rate=14700                          # rate: units a minute -> "full in 40m"
margin render agents --width 90                             # or: margin open agents
```

`margin schema timeline|span|meter` lists the fields; `margin help dashboards` has both under
"Components", and `tests/shot/agents.json` is a whole board of them (`margin new agents <
tests/shot/agents.json`).

A board shows ages and timers, so it draws differently every second. To get the same frame on
every run (a test, a picture), hand it the time: `margin render agents --now 2026-12-15T18:47:00Z`
(also on `margin view`), or `MARGIN_NOW=…` for every command, which stamps writes with that time
too. `margin help config`, "The clock", has the details. The boards in `tests/shot/boards/`
(a plan, a table, a diff, code, a mixed board) are drawn that way as pictures: `tools/gallery`
shoots each in `margin view` at 220 columns, and `tools/check --gallery` holds
every later change to the pictures a reviewer approved.

Creating and changing are different commands: `margin new` creates a board and refuses one
that exists; every other write refuses a name with no board (and suggests the nearest), so a
typo is an error, never a second board. `margin example services | margin new services` makes a
sample dashboard, `margin demo` writes a larger sample plan (it needs difftastic), and
`margin help` lists every command and reference topic.
`margin help dashboards` and `margin help handlers` cover standing boards.

## With Claude Code

Everything for Claude Code is one command group, `margin claude`, and one command sets a machine
up:

```sh
target/release/margin claude init --user-name "<you>"  # your name, the skill, the hooks
```

`init` writes your name to margin's config, installs the skill to `~/.claude/skills/margin/`
and merges the hooks into `~/.claude/settings.json` (it keeps a `.bak` and leaves other hooks
alone; `--dry-run` prints the changes first). Restart Claude Code afterwards, then say "start a
margin for this" in a session. `margin doctor`, run in the project, sends a test answer the whole
way from a pane to a session and names the link that is broken, with its fix.

- **The skill** teaches a session to keep a board: its plan as steps it ticks, questions with its
  suggestion marked and nothing chosen until you choose, assumptions you strike with a click.
  The session keeps working on whatever does not depend on your answer. `margin claude skill`
  prints it.
- **The hooks** (`margin claude hook <event>`) hand your decisions back as one line of context
  each: at the session's next prompt, after its next tool call, or by waking it when it is idle.
  They also tell the pane what the session is doing, and refuse its tool calls while you have
  pressed stop.
- **The pane** names Claude only on a board a session keeps (`margin claude link`): a live strip
  of what it is doing, its subagents, how many of your decisions it has not read yet. A board no
  session keeps shows none of it.

`margin claude --help` lists the group.

## Requirements

- **Linux.** margin uses inotify, `/proc` and `flock`; other systems are untested.
- **Rust** (stable) to build, or nix (`flake.nix` pins the toolchain and the tools below).
- **Claude Code** is optional: only `margin claude …` (the hooks and the skill) needs it.
- **Zellij 0.45 or newer is optional.** Inside Zellij, `margin open` places the pane beside the
  tab it is run from without moving focus, `margin session` makes a double-click on a token act, and
  `margin tab-name <text>` names the tab from a script (the waiting mark a pane puts on its tab stays). Without
  Zellij, run `margin view <board>` in any terminal; keys and mouse clicks work there.
- **A Nerd Font is recommended** for the state glyphs.
- Optional tools: `difft` (difftastic) for the demo; `bash`, `jq` and `jj` for
  the shipped scripts.

## Documentation

The reference ships in the binary, so it matches the build you run: `margin help` lists the
commands and topics, `margin help <topic>` prints one, and `margin <command> --help` gives a
command's flags.

Two texts are written for an AI, for two jobs. A session that keeps a pane reads the skill
(`margin claude skill`; `skill/SKILL.md`). One that writes a program for margin, a block kind of
its own or an app on vellum starts at `margin help build` (`skill/topics/build.md`).

## Status

A personal project, early (0.1), built for one person's daily use. Commands, the document schema
and the store's file layout change without notice, and nothing is published to crates.io. Issues
are welcome; expect slow replies.

## What changed on boards you already have

New fields and kinds are in `margin help dashboards`. This list is what moved on a board that
uses none of them, newest first.

**2026-12-21**

- **The pane is laid out for 200 columns and more.** What you read and answer (the plan, questions,
  assumptions) stands left, the changes, trails, maps and tables beside it; a board of sections alone
  parts in two. Prose keeps a measure of 92 cells. A board with `columns` or `tabs` is laid out as
  its author wrote it. `margin render` draws 200 columns unless `--width` says else (it was 62).
- A line of code is one row and never wraps, in a code block or a diff.
- A diff draws a small edit inside its line (what went struck through, what came beside it). Rewritten
  lines stand side by side, old left and new right, where they fit whole; a line that did not change is
  drawn once. New field `why`, and `margin diff --why`: what the change is for, beside the code.
- A trail's code stands beside its words, and a wide map names what a part uses and what uses it
  where it had two counts.
- What ends a row (an aside, an age, `stop`, who decided and when) stands near its words, not at the far edge.
- An answered card says what became of the answer: who has it, who gets it at its next step, or that no
  session is linked to the pane. A draft you left says it is not sent yet.
- A question is one tinted card: the why upright, one answer a row, `talk about it first` last. A
  click on the row picks it, a second click takes it back.
- The bottom line says the step under way and how many blocks wait on you; a click on that walks
  them. The `MARGIN` block, the mouse mark, "motion off" and "is current" are gone, and so is the
  step's copy in the top line. A section shows its count only while it is folded.
- The whole pane is drawn down to 28 columns (it was 40).
- The event log remembers. A decision is stored with the words it was about, a finished or removed
  step and an answered card stay in `margin events`, and neither is dropped when the log rotates.
  What was removed before this version is not brought back.
- A new question under an id used before starts open. `Q1` asked again showed the pick the first
  `Q1` was given, when no session had been handed that pick yet.
- A store file that no longer parses is said. `show`, `render`, `ls` and `margin doctor` name it, and
  the pane keeps what it last read under a warning; before, every finished step read as not done.
- A reference to nothing is said by the write that makes it (`after`, `rests_on`, a bar's `of`).
  `rests_on=A1,A2`, `after=t1,t2`, `--suggest 2`, `add plan - section now "Now"` and
  `set plan t1 status=done t2 status=doing` all work.
- A watch that cannot check says why from its first failure, and a followed log with no text to look
  for has a neutral mark, not a tick. `margin wait watch.finished` is refused: no watch writes it.
- One `after` in a section no longer turns every step's mark into a dot.
- **Assumptions can test themselves.** `margin add plan now claim A1 "The consumer is idempotent"
  check='has consumer.yaml "idempotent: true"'`: the daemon asks, the claim shows a green tick or a
  red cross with what it found, and the steps resting on it turn red. New sources `has PATH TEXT` and
  `lacks PATH TEXT`; any source works. A claim without a check is as it was.
- A daemon still running the build before this one runs no checks, and hands the new history events to
  a handler registered for every event (`--on '*'`). `margin pin` moves a running daemon to the new
  build; without a pin, stop it and the next command that needs one starts it.
- **`margin why` answers from the record.** `margin why src/queue.rs:41` names the step the line was
  written for, the question or assumption that step rested on and what was picked, and the change it
  came with; `margin why plan Q1` does it for a decision, a step or a panel, on the board or gone.
  `margin why plan` lists every pick and assumption, and the files written while no step was doing.
  Where nothing was recorded it says so. Lines are known from this version on, by a hash of each
  line the session writes (`edits.jsonl` in the store; never the code).
- New commands `margin walk` and `margin trail`: a change, or how something works, explained as a
  trail of stops (`margin help walks`); new kinds `stops` and `stop`. A story written as beats still
  compiles, and a walk already on a board stays as it was. New kind `strip`: who did what, in which order, as lanes on shared columns. A section
  takes `note_tone`, its note's color. A diff with `asks` false is there to be read: no buttons, and it
  does not count as waiting for you.

**2026-12-20**

- A quieter board. The title is bold text set into the top rule, not a filled pill, and the
  purpose under it has no pin. A section's count is a plain grey number. A blocked step is a
  pause-circle (orange, or pink as your own), no longer the red cross a failure uses; next is an
  arrow-circle. A progress row counting up to 24 steps draws a segment a step and `2/8`, no
  percent. A status row's result sits at most 24 cells from its name. A table with a `state`
  column (a watched table) stays one line a row at a third of a screen, its name cut first.
- New built-in watch sources: `port [HOST:]PORT`, `pid PID`, `tail /abs/log [DONE [FAIL]]`,
  `df /abs/mount [PCT]` (`margin help watches`). `margin doctor` names watches on a missing
  source, sources whose command is gone, a registered source a built-in now shadows (and `watch
  add` warns about it), and a daemon running a replaced build.
- `margin events --since` and `margin wait --since` take a seq, a length back (`10m`) or a time.
- `margin show BOARD [ID] --md` prints the board as Markdown, decisions merged in.

**2026-12-19, later the same day**

- Nothing on a board you already have changes.
- New commands: `margin wait PATTERN… [--board B] [--id ID] [--since SEQ] [--timeout 30m]` blocks
  until a matching event, prints it as one JSON line and exits 0 (124 on a timeout);
  `margin watch add --json` and `margin events --seq` give the seq to wait from.
  `margin graph import BOARD ID --from cargo|dot` fills a `graph` block from `cargo metadata` or
  DOT on stdin. `margin mute BOARD ID… [--off]` draws blocks quieter, hues kept (the common field
  `muted`, taken by everything inside). `margin --version` says the build's change and commit.
- New field: `weights` on `columns` (`[2, 1]`: unequal columns).
- Removed commands: `margin image` (the `image` kind stays: `margin add … image …`) and
  `margin demo live`.
- `margin example` dashboards run on sources and watches; none needs a crontab line. The topics
  teach a watch for state and a handler for a key; `owner --expect-every` still works and is no
  longer taught (`as_of` and `stale_after` on the rows say it).
- For builders: margin is a library too. A crate of your own adds a block kind by implementing
  `margin::Kind` and calling `margin::run_with(&[&MyKind])` (`margin help kinds`,
  `examples/burndown`). A margin built without a kind draws its blocks as a warning row, keeps
  them through every write, and refuses to create or change one.
- The shots and the gallery run Zellij under the repo's `tools/zellij/config.kdl`, not yours.

**2026-12-19**

- Nothing on a board you already have changes.
- New commands: `margin watch` (a row the daemon keeps current) and `margin source` (the kinds of
  watcher). A handler still has no timer; only a watched row is scheduled.
- The daemon now also stays up while a watch is live, not only while a handler is registered,
  and a command that appends an event starts it in either case.
- The reference is `margin help watches`.

**2026-12-18**

- A status's result that does not fit is cut with `…` (it was clipped at the edge, so `exit 2`
  read `exit`); with little room the command text gives way first.
- A row's `aside` takes what a short text leaves, not a fixed third of the row; a row with no
  aside runs its text to the edge, as a paragraph does.
- A decision's mark (who decided) with no time beside it sits one cell further in.
- In a `columns` block: a shown id (`i`) longer than its cell is cut with `…`, and a drag begun
  on a card's border or a blank in a column selects in that column only.
- An overdue owner's note sits on its section's header row, not on the blank row above it.
- A section's count pill is drawn whole or not at all, and a long section title ends in `…`.
- A number in a code block is one colour, its decimal point included.
- `margin handler add` and `handler resume` say when the daemon they started was not up in
  time; `margin doctor` says when `who.json` does not parse (badges then fall back to hashed
  colours).
- On stale blocks (`as_of` with `stale_after`): a section is as fresh as the freshest `as_of` in
  it, so refreshing a row keeps its section open and unexpired; a stale row cut to one line ends
  in `…`, and stale `text`, `bullet` and `claim` are cut too; a stale table row's age sits beside
  the table; a top-level block that expired is counted as `+N expired` in the status bar; under
  40 columns a stale step is not shown as the one in progress, and a `◷ N stale` line says how
  many are stale.

**2026-12-17**

- A labelled timer reads label, then value, in the status columns.
- A step's note follows a `·` and is one shade dimmer than its text.
- An open bordered section stands one row apart from the rows above it.
- Every badge colour changes once: names get their colours from a registry, `who.json` in the
  store, in the order they are first seen (it was a hash), and `margin render` writes that file.
- A focused code or diff line wraps between tokens, not inside them.
- An image scrolled part-way out shows its visible part, and there is no "loading" placeholder.
- `margin handler add` returns once the daemon is up, not as soon as it is started.

## License

MIT. See [LICENSE](LICENSE).
