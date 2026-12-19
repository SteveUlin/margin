# Design: block kinds from outside, `margin wait`, graph import (2026-12-19)

One note for the stretch sulin approved ("3 is good, 6 and 7 too"): A a block kind you can add
without forking, B `margin wait` and the two-mechanism teaching, C graphs from real data and
column weights, D `--version` and a consumer change list. Context: a personal project, Linux
only, used mostly at work from a GitHub checkout. No portability work, no release ceremony.

What was read before deciding (2026-12-19, at `smssknpp`): `components.rs` `draw_kind` is one
`match` on `b.kind` with 31 arms and an "unknown component" fallback; every arm returns a
`Drawn` holding a `Grid` it sized itself. `doc.rs` `SCHEMA` is a `const` table of `doc::Kind`
rows with `&'static` fields. `store.rs` `put_locked` checks every block of the whole document on
every write (`check_block`), so today one block of a kind the binary does not know makes the
board unwritable by that binary. `scene.rs` names kinds in two lists a leaf kind cares about
(`focusable` in `Scene::flatten`, `one_line` for stale rows in `Scene::frame`) and many that
only containers care about. margin has no `lib.rs`; `main.rs` declares the modules. Exit code 3
is taken ("the thing named is not there", `exit_code`). A watch is one row. Datasets reach a
drawer through a thread-local snapshot (`data::current`) that the app fills from
`data::wants(doc)`, which knows the bound kinds by name.

## A. A block kind you can add

### What a builder writes

```rust
// examples/burndown/src/main.rs, a crate of its own: margin and vellum are path (or git) deps
use margin::{kind, Block, Ctx, Drawn, Kind, KindSchema, Ty};
use margin::vellum::{pen::Pen, style::Style};

struct Burndown;
impl Kind for Burndown {
    fn schema(&self) -> KindSchema {
        kind("burndown")
            .about("work left against a straight line to zero")
            .field("values", Ty::Nums, "work left at each day so far, oldest first")
            .field("total", Ty::Num, "work at the start (default: the first value)")
            .field("days", Ty::Num, "length of the sprint in days (default: the values given)")
            .field("label", Ty::Text, "text at the left")
            .target()
            .actions()
    }
    fn rows(&self, _b: &Block, cx: &Ctx) -> u16 { if cx.cut { 1 } else { 4 } }
    fn draw(&self, pen: &mut Pen, b: &Block, cx: &Ctx) -> Drawn { /* draw inside cx.area */ Drawn::default() }
}
fn main() { margin::run_with(&[&Burndown]) }
```

The binary is a whole margin (every command, the daemon, the pane) that also knows `burndown`:
`margin-burndown add plan - burndown bd values='[40,36,30]' total=40`, `margin-burndown schema
burndown`, and its pane draws the block. Installed as `margin` on PATH it replaces the stock one.

### The trait (`crates/margin/src/kinds.rs`, re-exported from `lib.rs`)

```rust
pub trait Kind: Sync {
    /// The kind's row of the schema. Called once, at registration.
    fn schema(&self) -> KindSchema;
    /// Checks the field types cannot say (a range, two fields that exclude each other). The
    /// message starts with what is wrong; margin prefixes the block's id.
    fn check(&self, _b: &Block) -> Result<(), String> { Ok(()) }
    /// Rows the block needs at `cx.area.w` cells. margin clamps it to 1..=200.
    fn rows(&self, _b: &Block, _cx: &Ctx) -> u16 { 1 }
    /// Draw into `cx.area` through `pen` (clipped to it, on the row's ground, already filled).
    fn draw(&self, pen: &mut Pen, b: &Block, cx: &Ctx) -> Drawn;
    /// Whether `j`/`k` and a click stop on the block. Default: it has a `target` or `actions`.
    fn focusable(&self, b: &Block) -> bool { b.opt("target").is_some() || b.f.contains_key("actions") }
    /// Whether a stale block of this kind is cut to its first row (margin sets `cx.cut` and
    /// keeps row 0). Default false: a stale block is greyed whole.
    fn one_line_when_stale(&self) -> bool { false }
}

pub struct Ctx<'a> {
    pub area: Rect,          // where to draw: x past the indent, y 0, w the content width, h = rows()
    pub p: &'a Palette,
    pub now: f64,            // the frame's time; never read a clock
    pub wall: f64,           // wall time in unix seconds (ages, deadlines)
    pub m: Motion,
    pub focused: bool,
    pub cut: bool,           // drawn as one line (stale, without the focus)
    pub(crate) inner: &'a components::Ctx<'a>,   // built-ins reach the document and state; a builder cannot
}

#[derive(Default)]
pub struct Drawn { pub tick: Option<f64> }   // ask for frames at this period (a spinner, a countdown)
```

`KindSchema` is an owned builder (`kind(name)`, `.about`, `.field(name, Ty, note)`, `.target()`,
`.actions()`, the last two adding the standard fields with their standard notes). Registration
turns it into a leaked `&'static doc::Kind`, once per process, so every existing reader of a
schema row keeps its type. `Ty` and `Block` are `doc`'s, public as they are.

**Decisions, each with its reason.**

- **`rows` then `draw(pen)`, not "return your own grid".** margin sizes the grid, fills the
  ground and clips the pen, so "stays in its clip" and "owns its ground" hold for a builder's
  kind without the builder knowing the rules. Cost: a kind whose height comes from a layout
  computes it twice. Built-ins that size themselves stay in the `match` until they are worth
  moving.
- **One trait for built-ins and builders, with a crate-private door.** `Ctx::inner` is
  `pub(crate)`: a migrated built-in (`progress` counts a section's todos) reads the document
  through it; a builder's crate cannot name it. So the public surface stays seven fields and the
  proof ("three built-ins go through the trait") is the same code path a builder's kind takes.
- **A builder's kind is a leaf.** No children, never inside a `table` or a `graph` (those hold
  only `tr` and `node`); anywhere else a `text` may be, a `columns` cell included. Containers
  are where `scene.rs` reaches in (folding, tabs, table order, boxes); they stay in the `match`.
- **Interaction is what every row already has: `target` (Enter opens) and `actions` (a key
  appends `<board>.<name>`, a handler does the work).** A kind opts in with `.target()` /
  `.actions()`. No custom keys, no click targets inside the block, no decisions of its own in
  this stretch. Selection and the detail panel are generic (cells; the block's fields) and need
  nothing from the kind.
- **The registry is process-global and set once**, by `run_with` before any command runs
  (`kinds::register`, a `OnceLock`). A second call, a name that is not `[a-z][a-z0-9-]*`, a
  built-in's name, a duplicate, or a field named `type`, `id`, `children`, a common field
  (`expires`, `as_of`, …) or starting with `_` is a startup error: one line on stderr, exit 2.
  margin's own unit tests never register (they run in one process, and a test that counts kinds
  would flake); registry tests live in `crates/margin/tests/` and in the example crate, each a
  process of its own.
- **The daemon and handlers are the same binary** (`current_exe`, `MARGIN_BIN`), so they know the
  kinds their starter knows. The docs say: use one binary, install yours as `margin`.

### A board with a kind this binary does not know

A board written by `margin-burndown`, read or written by the stock `margin`:

- **Drawn**: one row, `⚠ burndown bd · a kind this margin was not built with`, in the warning
  colour, focusable, so the detail panel shows its fields. Never hidden, never a panic.
- **Carried**: a write that leaves the block as it is stored (same id, same kind, equal fields
  and children) passes. `put_locked` compares against the stored document it already holds
  under the lock. So `set` on a neighbour, `move`, `rm`, an owner's `apply --replace`, a watch's
  write and a whole-document `apply` that includes the block unchanged all work.
- **Refused**: creating a block of an unknown kind, or changing one (`set`, an upsert with
  other fields): `bd: this margin does not know the kind "burndown", so it cannot check a change
  to it; use the binary that registered it (the block is kept as it is)`. Exit 1. A typo in
  `add` keeps today's "unknown component type … did you mean" message.
- **`margin doctor`** names boards that hold kinds the binary does not know.

Rejected: accepting unknown kinds unchecked (a typo becomes a silent block); dropping or
rewriting them (loses a builder's data); a dynamic plugin (`dlopen`, a child process drawing
cells): a stable ABI or a wire format for `Pen` is a project of its own, and a Rust builder
with a path dependency needs neither. Rejected for now: `catch_unwind` around a builder's draw
(vellum's panic hook restores the terminal before unwinding would be caught; not verified, so
not built), dataset binding for a builder's kind (`data::wants` would need a hook; the next step).

### `lib.rs`

`main.rs` moves to `cli.rs` unchanged but for its module lines; `lib.rs` declares the modules
(all private) and the public surface:

```rust
pub use doc::{Block, Ty};
pub use kinds::{kind, lines, Ctx, Drawn, Kind, KindSchema};
pub use vellum;                                   // the vellum this margin was built with
pub fn run() -> ! { run_with(&[]) }
pub fn run_with(kinds: &[&'static dyn Kind]) -> !;   // registers, then runs the command line
```

`kinds::lines(kind: &dyn Kind, block_json: &str, width: u16) -> Result<Vec<String>, String>`
checks the block against the kind's schema and `check`, draws it unfocused at a fixed time and
returns the rows as text: a builder's unit test needs no store and no registry. `main.rs` becomes
`fn main() { margin::run() }`.

### Built-ins behind the trait

`progress`, `timer` and `rule`: one `impl Kind` each in `kinds.rs` (or a file beside it), their
arms deleted from `draw_kind`, their names deleted from the `focusable` and `one_line` lists in
`scene.rs` (asked through `kinds::get(name)` first, the lists second). Their schema rows stay in
`SCHEMA` and `schema()` returns that row: `margin schema` keeps its order and text. `rule` is the
hard one on purpose (a row of breathing room above it that depends on its neighbours, `lead`):
if `lead` cannot be said through `rows`/`draw` without a new trait member, add
`pub(crate)`-only plumbing or pick `decided` in its place and write down why. `draw_kind`
becomes: registry first, then the `match`, then the unknown row.

### What the next step needs (not built)

Dataset binding (`fn dataset(&self, b) -> Option<(&str, usize)>` feeding `data::wants`, and
`cx.records(name)`); click targets inside a block (`Drawn::buttons` with a token grammar a
builder may use); a kind's own keys; containers; moving every leaf's schema row into its impl.

### Tasks and acceptance

- **A1 (mechanical, first, alone).** `main.rs` → `cli.rs` + `lib.rs` + three-line `main.rs`.
  Accept: `tools/check` passes with no other diff; `margin` behaves the same (the e2e tests).
- **A2. Registry, trait, unknown kinds.** Tests first: `crates/margin/tests/kinds.rs` registers
  a test kind and (a) `schema` lists it after the built-ins, (b) a block of it passes the write
  check, a wrong field type and a failing `check` are refused with the id, (c) `render` draws it
  inside its area on its ground (a styled snapshot at wide, natural, too narrow), (d) each
  startup error above. In-crate tests for the unknown kind: carried on a neighbour's `set`, on
  `move`, on a whole-document apply; refused on create and on change with the message above;
  drawn as the warning row; a fuzz that any stored unknown block survives a round of random ops
  on its neighbours byte for byte.
- **A3. Three built-ins through the trait.** Accept: every existing snapshot and every gallery
  picture unchanged (`tools/check --shots --gallery`), the three arms gone.
- **A4. The example crate, pictures, docs.** `examples/burndown/` (workspace member, binary
  `margin-burndown`), its tests (`lines` snapshots at three widths, empty values, NaN, a too
  narrow area; a fuzz that it never panics), a board fixture shot by the gallery with that
  binary (`margin.kind--burndown--wide|narrow`) and the same board under the stock binary
  (`margin.kind--unknown--wide|narrow`), each with its line in `tools/gallery_notes.txt`;
  `skill/topics/kinds.md` ("add a block kind", registered in `help.rs`): the code above, the
  rules a kind must keep, how to test it, how to install the binary, what an unknown kind does.

## B. `margin wait`, and two mechanisms

### `margin wait`

```
margin wait PATTERN... [--board B] [--id ID] [--since SEQ] [--timeout LEN|never]
margin wait watch.done watch.failed watch.expired --board plan --id ci --since 412 --timeout 30m
```

- Blocks until the log holds an event whose name matches any `PATTERN` (the glob of
  `events --name`), on board `B` if given, about row `ID` if given, with `seq > SEQ`. Prints that
  one event as the JSON line `events --json` prints, exits 0. The first match in log order wins.
- **Exit codes**: 0 matched; **124** timed out (nothing printed; the code `timeout(1)` uses; 3
  was proposed and is taken by "not there"); 130 interrupted; 3 when `--board` names no board (a
  typo must not wait for half an hour); 1 for a bad flag.
- **`--timeout`** defaults to `1h`; `never` waits for ever. Why a default: an agent's background
  command that never exits is a leak nobody sees.
- **Not missing an event.** Without `--since` it waits for events appended after it started.
  To close the gap between adding a watch and waiting, `margin watch add` says the log's seq as
  it was before the watch could append anything: `… (events after seq 412)` on its line and
  `"seq": 412` in `--json`; `margin events --seq` prints the log's last seq for every other
  case. `--since 412` then also finds an event that landed before `wait` started.
- **No lock held.** It arms `Store::watch_events()` before its first read, reads with
  `events_since`, and sleeps in the watch's `wait` with the time left; it writes nothing, moves
  no cursor, starts no daemon. A test holds the store's lock in another process while `wait`
  sleeps and wakes, and shows a writer is never blocked by a waiting `wait`.
- Accept (tests first, in `crates/margin/tests/`): returns on an event emitted after it started;
  returns at once for one already in the log past `--since`; ignores other boards, ids and
  names; several patterns; 124 after `--timeout 1s` with empty stdout; 3 on a missing board;
  end to end with a real watch on a script source that finishes: `watch add --json` → `wait
  --since` → the `watch.done` line.

The skill and `margin help watches` teach it as the way to sleep on a watch: run it in the
background, be re-invoked when it exits, read the one line.

### Two mechanisms

The docs teach two: a **watch** keeps the state of a thing current (a source asked on a timer);
a **handler** runs when a key was pressed. Owners, `apply --as --replace` and `margin emit` stay
as plumbing, documented in `integrate` and `contract`, no longer the first thing taught.

- **The three `margin example` dashboards run on sources, with no crontab line.** Each example
  is its board, one source script and the lines that register it. A board whose rows are a set
  that changes (a review queue, a tracker) uses one watched *feed row*: its source fetches the
  set, writes the rows as their owner (`$MARGIN_BIN apply BOARD --as OWNER --replace`), and
  reports the feed (`{"state":"ok","text":"review queue","result":"7 open"}`), so the feed's
  health is a row that goes stale by itself. A board whose rows are fixed things (services) uses
  one watch a row. The builder verifies a source may write the store while the daemon waits on
  it (no lock held across a check); if not, every example falls back to one watch a row and the
  note says so. The examples' tests keep holding each script to its sample output.
  Watches there are added with `--for never`.
- **`owner --expect-every` is no longer taught**: the topics and the shipped scripts' headers
  say `as_of` / `stale_after` on the rows. The flag keeps working, and stays in `owner --help`
  as one line. A dataset's `--expect-every` stays taught: a dataset has no `as_of`.
- **`margin image` and `margin demo live` are deleted** if the builder confirms what was read:
  neither is taught (a test in `help.rs` holds the topics to that), neither is used by the
  skill, the providers or the tests outside their own. The `image` *kind* stays (the demo board
  draws one, and a board may hold one); `margin demo` stays.

## C. Graphs from real data, and column weights

### `margin graph import`

```
cargo metadata --format-version 1 | margin graph import BOARD ID --from cargo [--external none|direct|all] [--dev] [--in PARENT]
dot_producer                      | margin graph import BOARD ID --from dot [--in PARENT]
```

- Creates the `graph` block `ID` (top level, or under `--in`), or replaces the nodes of one
  that exists, keeping the graph's own fields; an `ID` of another kind is refused. One write.
- Node ids are `ID-<slug>`, the slug made from the name by keeping `[A-Za-z0-9_-]` and turning
  every other run into `-`, cut to fit 64, a clash getting `-2`, `-3`. `text` is the name as
  given. Deterministic: the same input makes the same board, so a second import is no change.
- **cargo**: a node a workspace member (`note`: its version), `uses` from `resolve.nodes[].deps`
  (normal and build dependencies; `--dev` adds dev ones), or from `packages[].dependencies` by
  name when `resolve` is null (`--no-deps`). `--external none` (default) shows workspace crates
  only; `direct` adds the crates a member depends on directly, under one folded node
  `external`; `all` adds the transitive ones there too. Why the default: a workspace's own
  shape is the map people want, and 400 registry crates bury it.
- **dot**: `graph`/`digraph`/`strict`, node statements, edge statements with chains
  (`a -> b -> c`) and `--`, quoted ids with escapes, `label=`, `//`, `/* */` and `#` comments,
  `;` optional. An edge `a -> b` is "a uses b". Read and ignored, counted in the summary:
  every attribute but `label`, `node`/`edge`/`graph` defaults, ports (`a:p` is `a`), subgraph
  and cluster structure (their nodes and edges are read, the grouping is not), HTML labels (the
  node keeps its id as text). Input that is not DOT is an error with the line; nothing is
  written. The parser never panics (a seeded fuzz over random bytes and mutated valid inputs).
- More than 500 nodes is refused, saying how many and how to narrow (`--external`, or filter
  the DOT): `depmap` lays out 500 rows, and a cut made by input order would draw a graph that is
  not the one asked for.
- stderr summary: `plan/deps: 12 nodes, 14 edges (ignored: 9 attributes, 1 subgraph)`.
- Accept: fixtures in `crates/margin/tests/` (this repo's `cargo metadata`, cut down; a DOT file
  with every construct above); golden boards as JSON; idempotence; each refusal; the fuzz.

### Column weights

`columns` takes `weights`: a list of two whole numbers 1 to 9 (default `[1, 1]`). The two
columns split the width in that ratio; they sit side by side only where *each* is at least
`min` cells, as today, so `[2, 1]` stacks sooner than `[1, 1]`. A wrong shape is refused naming
the field. Accept: a unit spec of the split arithmetic (the widths sum to what equal columns
use; a remainder cell goes to the left), the stacking rule at the boundary width, and a fixture
board `tests/shot/boards/columns-weights.json` with its two pictures and its note.

Not in scope: drawn edges, a layered view.

## D. Housekeeping

- `margin --version` (and `margin version`): `margin 0.1.0 (smssknpp 95164da2)`, the jj change
  and commit the build's tree is at, from `build.rs`: `MARGIN_BUILD_REV` if set (a nix build),
  else `jj log` on `@` (on `@-` when `@` is empty; `+changes` after the ids when it is not),
  else `git rev-parse --short HEAD`, else `unknown`. A second line names the kinds a custom
  binary added: `kinds: burndown`. No test depends on the ids.
- README, "What changed on boards you already have": one dated entry for this stretch (new
  commands, removed commands, the `Kind` trait and what a stock binary does with a kind it does
  not know).

## Order

1. A1 and D's `--version` (one builder, two changes), alone: every later change edits `cli.rs`.
2. A2, B and C side by side, each in its own workspace on top of 1. A3 and A4 follow A2.
3. One linear stack; the gate with `--shots --gallery`; pictures blessed by a reviewer that
   wrote none of them; the proofs (a kind from outside the tree on a board, `wait` on a real
   `watch.done` and on a timeout, this repo's `cargo metadata` as a graph).
