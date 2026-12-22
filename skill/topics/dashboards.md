# dashboards: a standing board (tables, run strips, tabs, badges) kept current by watches, with keys on its rows

A dashboard is a board that stays up and shows the state of something outside the chat: pull
requests to review, services, a work tracker. It differs from a plan pane in who writes it: you
design it once, and scripts keep it current with no AI involved. Two mechanisms do that, both
run by margin's daemon: a **watch** keeps the state current (it runs a *source* on a timer; the
source answers for one row, and may also write a whole set of rows as their owner), and a
**handler** runs when {{user}} presses a key on a row, or a script emits an event. Nothing outside
margin has to schedule anything (`margin help watches`, `margin help handlers`).

## The model

- **One board = one dashboard = one tab.** A board is a named document (`reviews`); a pane
  shows one, or several as tabs along its title line.
- **A document is a tree of blocks**, each `{"type": …, "id": …, fields…, "children": […]}`. Ids are
  yours to choose (letters, digits, `-`, `_`) and unique in the board.
- **Ids are identity.** A write that carries a block with a known id updates that block where it
  stands; an unknown id is a new block; rewriting a parent without a child removes the child. So
  derive ids from the data (`pr-4812`, `svc-ingest-worker`), never from a position.
- **The script rewrites its blocks; the pane reconciles by id.** It prints whole blocks; a
  row whose id persists changes in place and keeps the focus, and an unchanged run writes nothing.
- **Whoever keeps rows current owns them.** A source that writes a set is registered as the
  owner of an id prefix (`margin owner add … --owns pr`: the ids `pr` and `pr-…`), a handler
  takes one with `--owns`, and a watch owns its one row. Only that writer writes them; every
  other id in the same board is yours. Lay the board out so that the machine-kept parts sit
  under one prefix.
- **The pane runs nothing.** A key on a row appends an event (`<board>.<action>`; enter on a row
  with a `target` appends `<board>.open`), and the handler registered for that name does the
  work. So a board can offer "retry", "cancel", "open" without the pane knowing how.
- **What {{user}} does is stored apart from the document**, by id: the fold of a section, the tab
  on show, the focus, a step marked next. A rewrite with the same ids keeps all of it.
- **Boards, watches, handlers and events belong to a project**: `$MARGIN_PROJECT`, else the
  repository root above the working directory, else the directory. A board made in one
  directory is invisible from another, and a command run from a script elsewhere lands in
  whatever project its directory maps to. For standing boards pick one name and pass it
  everywhere: `--project boards` on every command (or export `MARGIN_PROJECT=boards`); a source
  is told its project in `$MARGIN_PROJECT`.

## Recipe

`margin example` lists complete boards (`reviews`, `services`, `tracker`), each with the
source that keeps it current and sample data. Start from the nearest one; `margin example <name>`
prints the steps.

**(a) Design it.** Decide, before writing JSON:

- What changes goes first. No title block, no Goal section: orientation is the one `purpose` line.
- Which component per fact (reference below): many items with the same fields → `table`; a few
  items with a sentence each → `row`s; recent outcomes → a `runs` strip or a `runs` column; two
  views of the same data ("Failing" / "All") → `tabs`; a break with a label → `rule`.
- The ids: the rows a source writes sit under one prefix (`pr-4812`, `wk-OPS-212`), inside
  containers that are the layout's own (the table `queue`, the sections `now`, `next`); a watched
  row's id is that row's (`svc-ingest-worker`).
- What {{user}} should be able to do to a row, as `actions` (below): each is a key, a name and a
  handler somebody registers.
- Text someone wrote (a description, a note) goes where text wraps: `text`, `bullet`, a row's
  `detail`. Data from outside (a title, a branch name) goes in a table cell or a row's `text`,
  which are cut with `…` at the edge and shown in full when the row has the focus.
- Color only to tell one kind of thing from another on the same screen: who (badges), outcome
  (run squares, state glyphs), phase (a `tone`). If two things have the same color they should be
  the same kind of thing. Never color for decoration.
- A symbol is followed by a space (`✗ failed`, never `✗failed`) in any text you write.

**(b) Create it**: `margin new` with a whole document on stdin. This fixes the layout and the
parts you own. `new` is the only command that creates a board, and it refuses one that exists.

```sh
margin new reviews <<'EOF'
{"title": "Reviews", "purpose": "Pull requests waiting on my review",
 "hints": ["enter  open the pull request", "d  its description"],
 "blocks": [
  {"type": "rule", "id": "waiting", "text": "Waiting on you"},
  {"type": "table", "id": "queue", "empty": "nothing to review",
   "columns": [{"key": "pr", "title": "PR", "kind": "id"}, {"key": "title", "title": "Title"}]}]}
EOF
margin render reviews                             # one frame as text: check it without a pane
margin render plan --section done                 # a `tabs` block's other section (default: its first)
margin render reviews --focus pr-4812 --focused   # the focus on a block (in a hidden section: it comes on show)
margin render reviews --now 2026-12-01T10:02:05Z  # at a fixed time: the same output every run (margin help config, "The clock")
margin show reviews                               # the tree: type, id, text
```

- Envelope keys: `title`, `purpose`, `hints`, `kind`, `actions`, `blocks`, nothing else (`margin schema
  document` describes each). It prints `reviews rev 1`.
- From here on every write is an update, and an update never creates: `margin apply`, `add`,
  `set`, a watch and the rest fail on a name with no board (`no board "reveiws" …:
  create it with margin new reveiws (did you mean "reviews"?)`). To redo the layout, replace the
  document with `margin apply reviews < doc.json` (a whole document replaces), or start over: `margin rm reviews --yes`, then `new`.
- A schema error names the block and the field and writes nothing; `margin schema <type>` lists
  a type's fields.
- The containers are the layout's and start empty: the `table` above has no rows, and its
  source fills it. A source that writes into sections names each row's section as its `parent`
  (`margin example tracker`), so the sections keep the places `new` gave them.
- The pane's bottom line reads `<board> <project>` (the step that is `doing`, on a board that has
  one): the second field is the project
  the board belongs to (`--project`), not a directory.

**(c) Write the source**: a program that answers one question, what is the state now, prints
one JSON object (`{"state": "ok", "text": "review queue", "result": "5 open"}`) and exits 0
(`margin help watches` has the whole contract). Two shapes, by what the rows are:

- **Fixed things** (services, hosts, queues): one watch a row, the row's parameter naming the
  thing. The source prints that thing's object; under a table each of its keys fills the column
  of the same key (`state`, `text`, `owner`, `runs`, `since`), and `detail` and `target` are the
  row's. `margin example services --script` is one.
- **A set that changes** (pull requests, work items): one watched summary row. Each check
  writes the set's rows as their owner, the whole set at once, with `as_of` and `stale_after` on
  every row, and then prints the summary row's object:

```sh
rows=$(fetch_and_shape)        # a JSON array of rows: {"type": "tr", "id": "pr-4812", "parent": "queue", "as_of": "now", "stale_after": "15m", ...}
printf '%s\n' "$rows" | "$MARGIN_BIN" apply "$MARGIN_BOARD" --as reviews --replace >/dev/null
jq -c '{state: "ok", text: "review queue", result: "\(length) open"}' <<<"$rows"
```

  `--replace` makes stdin the owner's whole state: a row that left the set leaves the board, and
  no rows is `[]`. `margin example reviews --script` and `tracker --script` are complete; run one
  by hand (`./reviews.source.sh reviews.data.json`) to see what a check prints.

**(d) Register it and watch.** Register from the directory the script's relative paths start at.
The board must exist by now: a watch, like every write, never creates one.

```sh
margin owner add reviews --board reviews --owns pr        # a set: its rows are the source's to write
margin source add reviews --every 5m -- ./reviews.source.sh reviews.data.json
margin watch add reviews sync reviews --after waiting --for never
margin watch ls                                           # each check: `checked 3s ago · ok 5 open`
margin handler add open --on '*.open' -- margin handle open     # enter on a row opens its target
```

- For fixed things, a line a thing: `margin watch add services svc-api svc api --in svc --for
  never`. No owner: each row belongs to its watch.
- `--for never` keeps a board's rows for good (a watch's default lifetime is a day). The daemon
  runs the checks with no pane open and no model; when they stop (the daemon is down, the source
  keeps failing) the rows grey with their age by themselves.
- A program that already runs on its own (a CI job, a service of yours) can write its rows
  itself, as an owner, with no watch: `margin help integrate`.
- Values that change more often than the layout (a rate, a queue length) go in a dataset, with
  no script at all: "Numbers that change often" below.

From now on the ids `pr` and `pr-…` are read-only for you (the summary row `sync` is its watch's),
and a whole-document `margin apply` must carry them through unchanged, so change your own parts
by id instead: `margin set reviews note1 text="…"`, `margin add reviews - text note2 "…" --after
note1`, `margin rm reviews note2`.

**(e) Show it.** One pane holds several dashboards as tabs:

```sh
margin open reviews --tabs services,tracker   # a pane on reviews, the others as tabs beside it
margin tab reviews add services               # add a tab to the pane whose own board is reviews
margin tab reviews rm services | margin tab reviews show services | margin tab reviews
margin tab reviews add tracker --from <project>   # a board of another project (or <project>:tracker)
margin view reviews services tracker          # the renderer itself, for a plain terminal
```

- A tab from another project (same store, a name as `--project` takes it) is read and watched
  where it is. Keys and clicks on it write that project's state and event log, so its handlers
  and daemon act on them, not this project's. `margin tab reviews` lists it as `project:board`;
  `rm` / `show` take that, or the bare board name while only one tab has it. Its tab shows the
  project, dim, after the title. A board or project that is missing shows as a tab saying so,
  and fills in when it appears. Session links and the agents strip stay with the pane's own
  project.

- The live pane's status glyphs (a `state` cell, a row's `glyph`, a todo's circle) are Nerd Font
  icons: without one they show as boxes or blanks, and the board still works. `margin render`
  prints ordinary stand-ins (`✓ ✗ ○ ▸`, `[ Mine ]` for the tab on show) unless `--ansi`.
- `open` never moves the focus. Outside Zellij it prints the `margin view …` command for
  {{user}} to run in a terminal. Open a pane only when {{user}} asked for one.
- A tab that is not on screen carries marks: one for changes not yet seen, one when the board
  waits on {{user}} (an open `question`, a `todo` with `"owner": "you"`), and `✗` when something
  failed. The `✗` comes from a `row` with `"glyph": "fail"`, a table row whose `state` cell is
  `fail`, a `status` with `"state": "fail"` or a `todo` with status `blocked`.
- Keys in the pane: arrows or `gt` / `gT` switch tabs; `]t` / `[t` switch a `tabs` block's
  sections; `j` / `k` move the focus; enter on a row with a `target` appends `<board>.open` (the
  `open` handler above opens it); a key from the row's `actions` appends that action's event; `d`
  opens the detail panel (the focused row's `detail` and every field); `]c` / `[c` walk what changed; `zh` folds the
  pinned head; `za` folds a section; `?` lists the rest.

- To take a board down: `margin rm <board>` prints what would go (title, rev, the panes showing
  it) and removes nothing; `margin rm <board> --yes` moves it to the project's `.archive/`
  directory (nothing is deleted). Ask {{user}} first.

**(f) Keys on rows: `actions`.** A table (for each of its rows), a `tr`, a `row`, a `status`, a
`link` or the document itself declares what {{user}} can do there:

```json
{"type": "table", "id": "job", "actions": [{"key": "e", "name": "retry", "label": "retry the job"}],
 "columns": [{"key": "name", "title": "Job"}], "children": []}
```

- With such a row focused, `e` appends the event `<board>.retry` with the row's id and a snapshot
  of it (`cells`, `target`, `detail`); the hint row shows `e retry the job`, and the detail panel
  lists it. A click on either does the same. `margin act <board> <id> retry` is the key from a script.
- The handler registered `--on <board>.retry` does the work (`margin help handlers`, "Make a row
  do something"). With none, the row says `nothing handles <board>.retry`.
- `key` is one character. It may be a key the pane binds (`o`, `r`, `d`, `x`, `c` …): where
  the action is declared it wins and the hint row shows its label; on other blocks the pane's
  meaning holds. Only `j k g G q ? /` and the digits are refused at write. `label` defaults to
  `name`. A row's own action wins over its table's, and the
  table's over the document's. Document-level actions go in the envelope: `"actions": [{"key":
  "u", "name": "refresh"}]` beside `title`.
- The lists are also read together when the board is written, and what looks unmeant is a
  `warning:` line on stderr: the write still lands and the exit status is 0. Two cases. A key
  with one name in a block's own list and another in a list behind it (its table's, the
  document's): `the key 'e' runs "retry" on pr-1 (the block's own action), so the board's
  "refresh" on the same key cannot be run there`. And one name under different keys in different
  lists: `the action "retry" has different keys: 'e' on job, 'r' on pr-1; …`, which is the same
  event from two keys, and only the nearer key where both lists reach one block. A whole
  document is told all of its own; ops and components only what they brought in; an owner's
  `--as` write nothing. `margin doctor` lists them for every board, owners' rows included.
- `open` is never declared: every block with a `target` has it, on enter.

**(g) Purpose and hints** (in the envelope, or later; a whole-document write without them keeps them):

```sh
margin purpose reviews "Pull requests waiting on my review"   # one line, pinned at the top
margin hints reviews "enter  open the pull request" "merge queue freezes Fri 3pm"
```

- `purpose`: what the board is for, in one line. No text clears it.
- `hints`: reminders at the bottom while this tab is on screen, one argument each. `key  text`
  with two spaces draws the key as a key. Use them for what is specific to this board (what a
  column means, a key that matters here), not for margin's own keys. No arguments clears them.

## Components

Every block takes `type` and `id`, and `expires`, `as_of`, `stale_after`, `expires_after` and `muted`
(below). `margin schema` prints every field;
these are the ones a dashboard uses. `tone` values: `green ok yellow warn red bad orange changed blue claude aqua purple
you grey dim fg`.

**A block can carry its own lifetime: `expires`**, an RFC 3339 time, on any kind. Past it the
pane and `margin render` draw neither the block nor its children, and a section that lost
children says so after its note, `+2 expired` in grey (a section whose rows all expired still
draws its header with the count, so the reader sees something was there; a block with no
section around it is counted on the bottom line, `+1 expired`). The block stays in
the board: `margin set` it again or `margin rm` it. The pane redraws at the next expiry with no
key pressed. Use it on a status page whose rows are only true for a while (a deploy in
progress, an incident, a host's last check), so stale ones clear themselves:

```json
{"type": "row", "id": "web1", "text": "web1 deploying", "glyph": "spin", "expires": "2026-12-01T10:30:00Z"}
```

**A block can say how long it stays true: `as_of`, `stale_after`, `expires_after`**, on any
kind. `as_of` is when what the block says was last known true: an RFC 3339 time, or `now`,
which margin replaces with the time of the write before it stores the block. `stale_after` is a
length (`90s`, `10m`, `2h`, `1d`): once the clock passes `as_of` plus it, the block is stale,
still drawn but grey (a red cross and a green tick alike), still and on one line, with its age
at the right end (`◷ 47m`; a table row's two cells after the table); its section's header
counts it (`◷ 2 stale`, before `+N expired`), a section whose blocks are all stale folds
itself to one grey row (`◷ stale · 3h`), and the bottom line says `◷ N stale`.
`expires_after` is a length after `as_of` past which the block expires exactly as at
`expires` (with both, the earlier wins). Each of the three is taken from the nearest block
around it that sets it, so one pair on a section covers its rows. A length with no `as_of` on
the block or around it is refused. The recipe for a fact from a writer that may die:

```json
{"type": "section", "id": "agent-3", "title": "agent 3", "as_of": "now", "stale_after": "10m", "expires_after": "1h", "children": [
  {"type": "row", "id": "agent-3-step", "glyph": "spin", "text": "running the tests"}]}
```

Write `now` only on what you just checked: re-sending an old fact with `now` makes it look
fresh. To say "checked again, still true", write it again on the block you checked:
`margin set <id> as_of now`, the row (`agent-3-step`) when you refresh one row, the section
when you checked all of it. A section is as fresh as the freshest `as_of` in it: it stays open
and does not expire while any row in it is fresh, and folds once every row is stale.

**A block can be marked done and quieter: `muted`**, `true` on any kind (`margin mute <board>
<id>...`, `--off` to take it back; or `margin set <board> <id> muted true`). The block and
everything inside it are drawn muted: every colour a step toward the ground with its hue kept,
so a passed check is still green and a failure still red, only quieter, and still and readable.
Muted says "true, finished, needs less attention" (a step done long ago, a resolved incident, a
merged PR kept for the record); stale says "may no longer be true" and is grey on purpose, so a
stale failure does not alarm. A block that is both draws as stale. Muted is the OR down the
tree: `"muted": false` inside a muted section does not un-mute a row. It changes how the block
looks, not what the board counts: a muted question still needs an answer.

**columns**: two things side by side when they fit. Its children are the cells, in reading order,
filled left then right, row by row; each row of the grid is as tall as its taller cell, and the
next starts under it. Two fields: `min` (8 to 200, default 36), the narrowest a column may be, in
cells; and `weights` (two whole numbers 1 to 9, default `[1, 1]`), how the two columns split the
width, left then right. The pane pairs the cells only where each of its two columns gets at least
`min` (its share of the width less two blank cells between them) and there are two cells to pair; anywhere narrower the
block draws exactly as its children written in its place, so it never squeezes text into a
column too narrow to read. The recipe for a status page's top: short facts (a status, a timer, a meter, a one-line row) with
`"min": 18`, which halves the rows they take; lists and sections ("Running" beside "Waits on you")
keep the default. **You seldom need it**: a wide pane already stands what is read and answered left
and the changes, maps and tables beside it, and parts a board of sections in two. A board with a
`columns` or a `tabs` on it is laid out by you, all of it: write one only to pair what the pane would not. A cell is any block but a `table`, `tabs`,
`timeline`, `diff`, `question`, `graph` or another `columns` (each keeps a header, an entry or
a side-by-side form of its own; refused anywhere inside, a section's children included), and
may be a section or a card holding such blocks. The focus, a click, a fold, a stale or expired
cell work inside a column as anywhere; a drag or a triple click that starts in a column copies
that column only; a cell that expires is counted on the section around the block.

```json
{"type": "columns", "id": "glance", "min": 18, "children": [
  {"type": "status", "id": "ci", "text": "CI", "state": "pass", "result": "412 ok"},
  {"type": "status", "id": "dep", "text": "deploy", "state": "running", "result": "2/5"},
  {"type": "row", "id": "prs", "glyph": "you", "text": "PRs", "aside": "2 need you"},
  {"type": "timer", "id": "frz", "label": "freeze", "until": "2026-12-01T12:30:00Z"}]}
```

If a value is cut (`2 need…`) at the width the pane has, the cells are not short enough for that
`min`: raise it, or shorten what the cell says.

**Unequal columns**: `"weights": [2, 1]` gives the left column two thirds of the width, for a
list of rows beside a column of short facts; `[1, 3]` a narrow label column beside long text. The
left takes the whole part of its share and the right the rest, in the width equal columns use.
The narrower column must still reach `min`, so a weighted block stacks sooner. A block of `text`
cells alone (names beside their values) is at most 110 cells wide, so the two stay near each other. A click, the focus
and a drag follow the columns as drawn.

```json
{"type": "columns", "id": "top", "min": 18, "weights": [2, 1], "children": [
  {"type": "section", "id": "run", "title": "Running", "children": [
    {"type": "row", "id": "r1", "glyph": "spin", "text": "tables: rewriting the width solver"}]},
  {"type": "status", "id": "ci", "text": "CI", "state": "pass", "result": "412 ok"}]}
```

**rule**: a dim line, with an optional label at the left. A break between parts.

```json
{"type": "rule", "id": "waiting", "text": "Waiting on you"}
```

**strip**: who did what, in which order. A lane an actor; every lane stands on the same columns, so
an act sits over the state another lane was in. It says "stop ran while the daemon was still
starting" as a picture. An order, not a clock: a column is as wide as its words need. Too narrow
for the words side by side, it draws as a numbered list. `look` is `act` (default), `soft` (a
state), `solid` (the state it is about) or `say` (an outcome in words).

```json
{"type": "strip", "id": "race", "lanes": [
  {"name": "cli", "steps": [{"at": 0, "text": "add"}, {"at": 1, "text": "stop", "tone": "red"},
    {"at": 2, "text": "finds nothing", "look": "say", "tone": "red"}]},
  {"name": "daemon", "steps": [{"at": 0, "to": 2, "text": "starting", "look": "soft"},
    {"at": 2, "text": "up", "look": "solid"}]}]}
```

**graph** and **node**: a map of parts, such as a code base's crates and modules: a tree of
`node` blocks (a node's children are the parts it contains), each row with `→n`, how many parts
it uses (`uses`: ids of other nodes), and `←n`, how many use it. Focus a node and it names both;
the rows they sit in are marked. No edges are drawn. `margin help graphs`, "A graph block".

```json
{"type": "graph", "id": "mods", "children": [
  {"type": "node", "id": "grid", "text": "grid", "note": "cells, diff", "uses": ["style"]},
  {"type": "node", "id": "style", "text": "style", "note": "fg, bg, attributes"}]}
```

**table** and **tr**: a header and aligned columns; each row is a child block of type `tr` with
its own id.

```json
{"type": "table", "id": "pr", "empty": "nothing to review",
 "columns": [
   {"key": "pr", "title": "PR", "kind": "id"},
   {"key": "by", "title": "Author", "kind": "who"},
   {"key": "title", "title": "Title"},
   {"key": "ci", "title": "CI", "kind": "runs", "summary": true, "optional": true},
   {"key": "age", "title": "Age", "kind": "age"}],
 "children": [
   {"type": "tr", "id": "pr-4812", "target": "https://example.com/pulls/4812",
    "detail": "Longer text about the row, for the detail panel.",
    "cells": {"pr": "#4812", "by": "priya", "title": "Cap retry backoff at **5 min**",
              "ci": ["ok", "ok", "fail", "running"], "age": "2026-11-10T16:05:00Z"}}]}
```

- Table fields: `columns`, `empty` (text shown while it has no rows), `sort` and `totals` (below), `zebra` (`false` turns off
  the stripes on alternate rows; they are on by default, from the config). The focused row takes
  a ground a step past the stripe, so it reads on a striped row and on a plain one.
- **A long table keeps its header in view.** Once the titles scroll off the top of the pane they
  stay on its first rows, over the table's rows, until the table's last row passes; the pane's
  own pinned head stays above them. A table drawn as cards has no titles to hold.
- **The reader sorts.** In the pane a click on a column's title sorts the rows by that column:
  smallest first, on the next click largest first, on the third the board's own order again. On
  a row, `s` steps the sort through the columns (after the last: the board's order) and `gs`
  turns it round. The sorted column's title ends in `▲` or `▼`; cards name it on the rule above
  them. Numbers and quantities sort as numbers (`9` before `10`, `35m` before `2h`, `900K`
  before `1.2M`), text without case and with its numbers in order (`pr-9` before `pr-12`), an
  `age` youngest first, `runs` by failures, a `diff` by lines changed; an empty cell is last
  either way. The sort belongs to the pane: the board is not rewritten, the selected row stays
  selected wherever it lands, and the choice survives every update that keeps the column.
  `"sort": "age"` or `"sort": "score desc"` on the table is the order it opens in, and what the
  third click returns to. A table with a `graph` column keeps its rows as written.
- **A totals row.** A column with `"total": "sum"` (or `count`, `avg`, `min`, `max`) gets its
  cell in a last row under a thin rule, in bold, in the column's own alignment: the sum stands
  under the numbers it adds, printed as they are (the same fraction, `$`, `%` or unit, commas).
  `count` counts the cells that hold something and works on any column; the others read the
  numbers of a `text` or `num` column (text that is no number is passed over; cells in different
  units, `35m` and `2h`, have no total), and `sum` adds a `diff` column's two counts. The table's
  `"totals": {"title": "Total", "cost": "$21.75"}` gives cells you computed yourself, by column
  key; a given cell wins over a computed one. The row is no row: no stripe, no focus, it stays
  last however the rows are sorted, and while a long table scrolls it stays on the pane's last
  rows as the header stays on the first. Under cards it is one more card under a rule. A table
  with no rows has none.
- **Narrow panes: rows become cards.** When the pane is too narrow to show every column (text at
  20 cells), each row draws as a card of a few lines instead of a table that hides columns: the
  columns before the first text column lead the first line (a state mark, an id), that text
  column is the title, the short cells (author, age, runs, a number with its column title)
  share the second line, and every further long text column gets a line of its own. Nothing is
  dropped, optional columns included, and each card is one stripe. So put the column a row is
  known by first among the text columns. `"cards": true` draws cards at any width.
  `"cards": false` never does: the table stays one line a row, its `optional` columns drop
  from the right as the pane narrows, and then text is cut. A table with a `graph` column
  stays a table.
- A column is `{key, title?, kind?, align?, width?, optional?, summary?, wrap?, total?, colors?, color?}`. `align`: `left` `right`
  `center` (`num`, `age` and `runs` default to right). `width`: fix it at this many cells.
  `optional: true`: a column the table can do without; it drops first in a narrow pane, in a
  table that says `"cards": false` (otherwise the rows become cards first). `wrap: true`: wrap this
  column's text inside the column over up to 3 lines, then cut it (a number sets the lines); use
  it for the one column worth reading in place, a note or a snippet. Without it text is one line
  cut with `…`, and the focused row shows all of it either way (a path breaks after a `/`). `summary: true` (a `runs`
  column only): each strip ends with its failure count.
- One cell of a `text` column can be a pill or a bar by itself: `{"pill": "blocked", "color":
  "red"}` or `{"bar": 0.4}` in place of its text. Why a column kind is still the default: the
  column then knows its width and sorts by the word or the share.
- Row fields: `cells` (an object keyed by column key; a missing key is a blank cell), `target` (a
  URL or `mg:` token: enter or a click on the row's `›` appends `<board>.open` for the `open` handler), `detail`
  (shown in the detail panel), `after` (the rows it sits on, for a `graph` column), `actions`
  (keys on this row; on the table: on every row).

| kind | the cell holds | drawn as |
|---|---|---|
| `text` (default) | text | the text; `**bold**`, `` `code` `` and `@[name]` work |
| `num` | a number or text | right-aligned, and lined up on the decimal point with the column's other numbers (`12` sits under the `0` of `0.97`). A JSON number with a fraction is printed to the column's longest fraction (`0.5` beside `0.97` is `0.50`), since JSON cannot carry a trailing zero; write the cell as text to print it as it is. A plain column whose every cell is a quantity (`12%`, `40ms`, `1.2 GB`) does the same |
| `diff` | `[added, removed]`, or text such as `"+128 -41"` | the two counts, added in green and removed in red, each right-aligned so the column lines up on both; a zero is dim, and counts from 10 000 shorten (`+12k`) |
| `pill` | a status word, or `{"pill": word, "color": name}` | the word on a soft pill in the status's color. The usual words have one already (`ok` `done` `merged` `approved` `passing` green; `fail` `failed` `failing` `error` `blocked` red; `running` `pending` `review` `waiting` yellow; any other word grey); the column's `"colors": {"merged": "purple"}` sets or changes one, a cell's own `color` wins. In a column squeezed under its widest pill (a table with `"cards": false`) every pill is a dot in its color; a card shows the dot and the word |
| `bar` | a share from 0 to 1, or `[n, max]` | a small bar and the number after it: `0.45` draws `45%`, `[3, 10]` draws `3/10`. The bars of a column are one length and their numbers end on one edge. The column's `color` (default blue) or a cell's `{"bar": [3, 10], "color": "red"}` colors it. Squeezed, the bar goes and the number stays; a card shows the number |
| `who` | a name | the name's badge: a glyph and the name in that name's color |
| `id` | a PR number, a ticket key | the id in its own stable color |
| `runs` | a list of `"ok"` `"fail"` `"skip"` `"running"` or `null` | a run strip, newest at the right (at most the newest 20); with `"summary": true` on the column, then failed/ran such as `1/6` (dim; red when the newest run failed), inside the column's width |
| `age` | an RFC 3339 time, or unix seconds | a live age (`12s` `4m` `2h` `3d`) the pane keeps ticking |
| `state` | `spin` `done` `fail` `you` `perm` `idle` `ended` `commit` `wc` `file` `term`, or any one character | a status glyph in its color (`spin` animates) |
| `path` | a file path, with an optional `:line` or `:line:col` | the directories dim, the file name bright, the line in its own color. Cut, it loses directories from the left (`…/src/util.rs:41`), so the file name and line show at any width; the focused row shows it whole |
| `graph` | nothing: it reads each row's `after` | a node per row and lanes joining the rows that name each other |

**A graph column** shows how the rows of one table relate: a pull request stacked on its base, a
ticket linked to another, a job and the jobs it waits on. A row names the rows it follows with
`after`: one row id, or a list. It is the field todos use, drawn the same way (`margin help
graphs`). The rows stay in the order written, and a named row may be above or below.

```json
{"type": "table", "id": "pr",
 "columns": [{"key": "g", "kind": "graph"}, {"key": "pr", "title": "PR", "kind": "id"}, {"key": "title", "title": "Title"}],
 "children": [
   {"type": "tr", "id": "pr-16", "after": "pr-14", "cells": {"pr": "#16", "title": "Retry: jitter"}},
   {"type": "tr", "id": "pr-15", "after": "pr-13", "cells": {"pr": "#15", "title": "Metrics for the cap"}},
   {"type": "tr", "id": "pr-14", "after": "pr-13", "cells": {"pr": "#14", "title": "Cap the backoff"}},
   {"type": "tr", "id": "pr-13", "cells": {"pr": "#13", "title": "Split the retry path"}}]}
```

- The column is as wide as its lanes, eight at most; give it no title and no cells. A row with a
  link has a filled node, a row with none a hollow one. Lanes are dim.
- An id in `after` that is not a row of the table is ignored, so a handler can write a base that
  is not listed. `after` that is neither text nor a list of text is refused.
- In a table fed by a dataset (`rows`), a record's `after` field names other records by their
  `key` value.
- The glyphs follow the config's `graph_glyphs`, like the lanes between todos (`margin help graphs`).

- Width: every kind but `text` takes its natural width; `text` columns share the rest and are cut
  with `…`. Below 20 cells of text the rows become cards (with `"cards": false`, `optional`
  columns drop instead, rightmost first). The focused row
  shows its cut cells in full.
- Refused on write: a `tr` outside a table, any other block inside one, a cell whose key names
  no column, a `runs` value outside the five, an unknown `kind` or column field, a repeated key,
  `summary` on a column that is not `runs`.

**runs**: a run strip on its own line: the last n outcomes, oldest left, one square each, a cross
for a failure. `summary: true` ends it with a count such as `2/12 failed`.

```json
{"type": "runs", "id": "svc-fr-ingest", "label": "last 6 runs",
 "values": ["ok", "ok", "fail", "skip", null, "running"], "summary": true}
```

**timeline** and **span**: who ran when. A lane a name, a bar a span, all on one time axis with
a line at now. Each span is a child block of type `span`, so it has an id: a script ends one
with a `set`, {{user}} moves the focus onto it, and a key on it carries its id.

```json
{"type": "timeline", "id": "tl", "window": "45m",
 "actions": [{"key": "S", "name": "stop", "label": "stop the agent"}], "children": [
  {"type": "span", "id": "plan-1", "lane": "lead", "text": "plan", "start": "2026-12-15T18:03:00Z",
   "end": "2026-12-15T18:09:00Z"},
  {"type": "span", "id": "build-1", "lane": "builder", "text": "build", "start": "2026-12-15T18:10:00Z",
   "end": "2026-12-15T18:26:00Z", "status": "failed", "detail": "cargo test: 2 failed"},
  {"type": "span", "id": "build-2", "lane": "builder", "text": "permission",
   "start": "2026-12-15T18:44:00Z", "status": "waiting"},
  {"type": "span", "id": "review-1", "lane": "lead", "text": "review", "start": "2026-12-15T18:10:00Z"}]}
```

- `start` and `end` are times (RFC 3339 or unix seconds). A span without an `end` is still
  going: its bar grows to the now line and its lane ends with how long it has run. Write the
  times, never a duration: the pane ticks.
- `status`: `running` `ok` `failed` `waiting` `cancelled` (default: `running` without an end,
  `ok` with one). Each has a colour and a shape: a failed bar ends in a cross, a waiting one is
  hatched in the colour of what needs {{user}}, a cancelled one is a thin line.
- `window` is how much time the chart shows, ending now (`90s`, `30m`, `2h`, `1h30m`); without
  one it fits every span. The ticks count back from now (`-10m`).
- A label goes inside its bar when it fits, beside it when not. With the focus on a span, its
  label, status, duration, times and `detail` show in full under the chart.
- `lanes` orders the lanes (default: the order their first spans appear). `rows` caps the
  lanes drawn (default 12); lanes with a span still going keep their rows and a last row counts
  the rest. In a column too narrow for a chart each lane is one line: its state and its time.
- The timeline's `actions` apply to each span; `target` on a span makes enter open it. From the
  shell: `margin add <board> tl span build-3 "build" lane=builder start=$(date -u +%FT%TZ)`, later
  `margin set <board> build-3 status=ok end=$(date -u +%FT%TZ)`.
- `now` pins the moment the chart is drawn at (a record of a finished run).

**meter**: a budget: what is used of a limit, as a bar, with what is ahead. Meters that follow
one another share their columns.

```json
{"type": "meter", "id": "m-tok", "label": "tokens", "used": 1550000, "limit": 2000000, "unit": "tok",
 "thresholds": [1500000, 1800000], "rate": 31000, "reset": "2026-12-15T20:00:00Z"}
```

- `thresholds` are soft limits in the unit of `used`. The unfilled bar is tinted from each one
  on; the fill is quiet under the first, takes yellow then orange as it passes them, and red at
  the limit. The percentage takes the same colour.
- `rate` is units a minute: with it the meter says `full in 14m`. `reset` is a time: `resets in
  1h13`. With both, a limit the rate will not reach before the reset is not projected. `history`
  (a list of `[time, amount]`) gives the rate in place of `rate`.
- `segments` (`[{"label": "lead", "value": 412000}, …]`) split the bar by contributor, with a
  legend under it; `used` then defaults to their sum.
- `unit` follows the amounts (`tok`, `GB`); a currency sign leads them (`"unit": "$"`).
- Bound to a dataset (`"data": "tokens"`, with `y` the record field holding the amount, default
  `used`, and `x` its time, default `t`), the amount is the newest record and the rate is the
  slope of the records: a script appends a number and the board is not written.
- As the column narrows the projection moves under the bar, then the amounts go, and at last a
  meter is its name and its percentage.

**row**: one line about one thing, when a table is too rigid: a glyph, a tag, a badge, text, and
on the right an aside and a live age. `detail` wraps under the row (three lines until focused).

```json
{"type": "row", "id": "svc-f-ingest", "glyph": "fail", "tag": "OPS-190", "who": "ada",
 "text": "ingest-worker", "aside": "exit 1", "since": "2026-11-10T17:40:00Z",
 "detail": "connection refused (db:5432) after 3 retries", "target": "https://example.com/x"}
```

- `glyph`: the `state` names above. `since`: RFC 3339 or unix seconds, drawn as an age (write the
  time, never "2h ago": the pane ticks it, and the script's run writes only when something changed).
- `tag_tone`, `aside_tone`, `text_tone`, `tone` take a tone; `bold: true`; `meta` is dim text at
  the far right. A row's `text` takes inline markup like a text cell, and is cut at the edge
  (shown in full when the row has the focus).
- A row may hold children (rows under it).

**status**: a check or a job: `{"type": "status", "id": "s1", "text": "deploy", "state": "fail",
"result": "exit 2", "spark": [1, 3, 2], "target": "https://…"}`. `state`: `running` `pass` `fail`.

**link**: `{"type": "link", "id": "l1", "text": "runbook", "target": "https://…"}`. A target is a
URL, or `mg:open/<board>` to open another board.

**tabs**: views of one board. Its children are `section`s; their titles form a strip and one
section's content shows at a time (`]t` / `[t`, or a click). The first is the default. It takes
no fields of its own. Put counts in the titles.

```json
{"type": "tabs", "id": "svc", "children": [
  {"type": "section", "id": "svc-failing", "title": "Failing (2)", "children": []},
  {"type": "section", "id": "svc-all", "title": "All (5)", "children": []}]}
```

**section**: a titled group that folds: `title`, `note` (right of the title), `summary` (shown
while folded), `folded: true` (starts folded), `tone`. Children are any blocks. An open section shows no count
of its children: they are right under it. Folded, the header says what is hidden: `summary`,
else the count after the title (`count: false` drops it). So write a `summary` that says more
than a number does ("all passing", "2 blocking").

`border: true` draws the section as a box: the fold mark, the title and the note sit in the top
border, the children between its sides. Folded, the box is one row: a rule with the title kept
and nothing under it; its right end then shows `summary`, else `note`, else "3 items". Use it where each section is one thing to deal with and put away
(a finding of a review, a host of a status page): folded boxes stack with nothing between them,
an open one stands a row apart from what is drawn above it (except right under its parent's
title, or under a folded box). A click anywhere on the top border folds and unfolds;
`za` `zc` `zo` on the focused section, `zM` / `zR` for all.

```json
{"type": "section", "id": "f1", "border": true, "title": "Backoff overflows after 32 attempts",
 "note": "src/retry.rs:88", "summary": "blocking · src/retry.rs:88", "children": []}
```

`variant` picks a section's look in one field; it wins over `border` when both are set.

- `card`: the box above, the same as `border: true`.
- `quiet`: the plain header lowered: grey, not bold, no count even folded, no blank row above it, `tone`
  ignored. For what a reader may skip: a log, references, finished work.
- `emphasis`: a box whose border and title take the section's `tone` (yellow without one), at
  rest and folded (then a rule in that tone), so it is what the eye lands on first, even folded in a stack; purple with the
  focus, as every box. Keep it to the one or two groups that must be read first: a board of
  emphasis boxes has no emphasis.

```json
{"type": "section", "id": "risk", "variant": "emphasis", "tone": "red", "title": "Retry storm", "children": []}
```

```json
{"type": "section", "id": "log", "variant": "quiet", "title": "Run log", "children": []}
```

**text**, **bullet**: prose that wraps. `text` takes `style`: `note` `dim` `warn` (`note` draws
as `dim`: grey and upright). A `bullet` holds sub-bullets as children. Both take `tone`.
No sentence on the pane is italic: only a word or two is (a `*marked*` span, the refs after a
step), because {{user}}'s terminal font draws italic as a script. Set a sentence apart with
`style` or `tone`, not with `*…*`.

**code**: monospace lines kept as written: `text`, and `language` to color it (`cpp` `python`
`json` `jsonnet` `starlark` `rust` `sh` `toml` `yaml` `diff`, an extension, or a file name such
as `BUILD`; anything else draws plain). A line too long is cut and wraps while focused.

**todo**: a step: `text`, `note`, `status` (`todo` `doing` `done` `blocked` `skipped` `next`),
`owner` (`you`: a step that is {{user}}'s). Its id shows beside it when it is 8 characters or
fewer with no dash. **decided**: a settled decision: `text`, `by` (`claude` or `you`), `at`.
**question** (`margin ask … --suggest`) and **claim** work on a dashboard as in a plan. An open
question draws as one tinted block behind a bar: the question, its `why` in the text's own ink,
the answers (one row, or one a row when they do not fit), and a status line only when there is a
default, a pick, a hold or a talk to report.

**Inline markup** in `text`, `bullet`, `todo`, `claim`, a `row`'s `text` and text cells: `**bold**`, `` `code` ``,
and `@[name]`, which draws the name's badge (`"review from @[ada] is pending"`). A name gets the
same glyph and color everywhere it appears: a `who` column, a row's `who`, `@[name]`. No two
names of a project share a badge: when a board loads, the names it draws go into the project's
registry (`who.json` in the store), in the order they are first seen, and the first 144 names
each get a glyph and color pair of their own (the first twelve differ in both). A name past
those, or a config override, is drawn as `margin help config` says.

## Numbers that change often

A board holds layout and text someone wrote, which change rarely. Values that change more often
than the layout (a request rate, a latency, a queue length, the last runs of a job) go in a
**dataset**: named, kept in the project outside every document, and read by the pane when it
draws. Appending a number to a dataset redraws the plot bound to it and changes nothing about the
board: no new revision, no change bar, no unseen count. The pane runs nothing to get data;
whoever has the numbers writes them (`margin help integrate`, "Publish numbers for a board to draw").

```sh
margin data add latency --cap 2000 --expect-every 1m     # once: register it (a write to an unregistered name is an error)
margin data append latency '{"t":"2026-11-10T19:40:00Z","p50":41,"p95":180}'   # from anywhere, as often as you like
margin data add requests --file /var/log/app/requests.jsonl   # or: a JSON lines or CSV file a program already writes
margin data ls        margin data show latency --last 5        margin data put prs < prs.json
```

A record is a JSON object, or a bare number (a dataset of bare numbers is one unnamed series).
`--cap N` keeps the newest N records. `--expect-every 1m` marks what is bound to the dataset
`◷ stale` once it has not changed for that long. `--file` is read in place and never written.

A component binds to a dataset by name:

**plot**: lines, an area, bars, columns, a histogram, sparklines or heat strips (`kind`; default
`line`). Bound with `data`, it draws one series per field in `y`, from the newest `last` records
(default: as many as the plot is wide).

```json
{"type": "plot", "id": "latency", "data": "latency", "y": ["p50", "p95"], "x": "t", "last": 120,
 "height": 6, "legend": true, "threshold": 250}
```

- `y`: a field, or a list of fields. Each series is labeled with its field's name; `series`
  renames and colors them by position (`"series": [{"label": "median"}, {"color": "orange"}]`).
  Without `y`, bare numbers are one series, and records draw every numeric field.
- `x`: a field holding the record's time (RFC 3339 or epoch seconds). The ends of the axis then
  read as ages (`-5m`, `now`; the right end shows an age instead of `now` when the newest record
  is late).
- A plot may instead carry its values in the document (`"series": [{"label": "p50", "values":
  [41, 40, 44]}]`): right for numbers that are part of what was written, such as a benchmark result.
- Lines, areas, columns and histograms draw as a picture at the screen's own resolution where
  the terminal shows images (Ghostty, also under Zellij), with their labels still text, and in
  braille cells elsewhere. The config key `plots` (`auto`, `pixels`, `cells`) chooses; nothing
  in the document changes. A row showing a note at its right edge (stale data, `i` for ids)
  draws its plot in cells while the note is there, so the note stays readable.

**table** rows from a dataset: `rows` names it, `key` names the record field that identifies a
row (default `id`). Each record is a row: its fields are the cells by column key, its `target`
and `detail` fields are the row's, and its id is `<table id>-<key value>`, so the focus, the
table's `actions` and `open` follow the record (the event's snapshot carries it). Records sharing
a key are one row, the newest. The 200 newest records show.

```json
{"type": "table", "id": "queue", "rows": "queue", "key": "id", "empty": "nothing queued",
 "columns": [{"key": "id", "title": "Job", "kind": "id"}, {"key": "what", "title": "What"},
             {"key": "since", "title": "Queued", "kind": "age"}]}
```

**runs** from a dataset: `{"type": "runs", "id": "nightly", "label": "nightly", "data": "nightly",
"y": "outcome", "summary": true}` reads `ok` `fail` `skip` `running` from that field of the newest
records.

**Inline**: `~[@latency.p95]` in any text that takes markup is the newest values as a sparkline in
the line: 12 cells, or `~[@latency.p95:24]` for 24; `~[@latency.p95|orange]` colors it; `~[@name]`
reads bare numbers. (`~[3 5 2 9]` draws numbers written in the text itself.)

A dataset that is not registered draws one dim line where the component would be, naming the
command that registers it; the rest of the board draws as usual.

**A dataset, or rows written by a handler or an owner?**

- **A dataset** for values: many points of the same shape, where the newest ones matter and no
  single point has an identity. Cheap to write from a loop or a cron line, and a write never marks
  the board as changed.
- **Rows** (a watch's, an owner's, a handler's: `tr`, `row`, `status`) for state with
  identity that changes occasionally: this pull request, that service. A change there is news:
  the row gets a change bar and the tab its unseen count, which is what you want when a service
  goes red and not when a number ticks.
- A table bound to a dataset sits between: records with a key, replaced wholesale by whoever has
  them (`margin data put`), shown without marking the board. Use it for a list that churns
  (a queue); use owned rows when each change should be noticed.

## Theme

The look is set per machine under `dashboard` in `~/.config/margin/config.json` (or the file
`$MARGIN_CONFIG` names). Every key is optional; these are the defaults. A pane reads it at start.
Change it only when {{user}} asks: it restyles every board.

```json
{"dashboard": {
  "zebra": true, "zebra_color": "bg1",
  "rule_glyph": "─", "rule_color": "bg4",
  "emphasis": "fg",
  "who": {"glyphs": ["●", "■", "▲", "▼", "◆", "★", "♥", "♣", "♠", "✚", "◗", "▮"],
          "colors": ["orange", "yellow", "green", "aqua", "blue", "purple",
                     "#62b8f0", "#8f9df8", "#b88cf0", "#ee7fd0", "#c8dc50", "#b89a78"],
          "names": {"ada": {"glyph": "★", "color": "purple"}}},
  "runs": {"gap": false,
           "ok": {"glyph": "▪", "color": "green"}, "fail": {"glyph": "✗", "color": "red"},
           "skip": {"glyph": "▪", "color": "dim"}, "running": {"glyph": "▪", "color": "yellow"},
           "none": {"glyph": "·", "color": "bg4"}}}}
```

- `zebra`: stripe rows in tables that don't say (on unless this turns it off); `zebra_color`: the
  stripe's ground.
- `rule_glyph`, `rule_color`: the line of a `rule` and under a table's header.
- `emphasis`: the color of `**bold**` (default: the text color, so bold is only bold).
- `who.glyphs`, `who.colors`: the lists a name hashes into (ids hash into the colors too).
  `who.names.<name>`: a fixed `glyph`, `color` or both for one name, matched without case.
- `runs.gap`: a blank cell between squares. `runs.ok|fail|skip|running|none`: `glyph`, `color`.
- A color is `#rrggbb` or `red orange yellow green aqua blue purple grey dim fg bg1 bg2 bg4`. A
  glyph is one cell wide. A value that can't be used is skipped and the default stands. The
  default badge colors leave out red and grey: red means failure and grey inactive everywhere.
