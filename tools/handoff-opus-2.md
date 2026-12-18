# Handoff 2: three designed features for the building coordinator, written 2026-12-17

Why this file: `tools/handoff-opus.md` held three items back as "needs Fable design first":
`stale_after`, a real graph block, and the two-column block. sulin, 2026-12-17: "ok so let's get
that opus coordianator working on the fabel vellum plan". This file is that design. A planning
session read the code and decided; you build; a review session reads the result next week
against the checklists here. **These three features are the whole scope.** Tick "Status" at the
bottom as you go.

Written against main-line tip `vsytznsvwmkz` ("Say the pen migration is done, and why flatten's
walk keeps ten arguments"). This file is its child. Claims are marked *read* (the planner read
the named symbol on 2026-12-17), *ran*, or *inferred* (reasoned, not checked: confirm first).
Where a drawing below and a numbered rule disagree, the rule wins; say so in your report.

## How to run

`tools/handoff-opus.md`, sections "How to run", "Usage guards", "Done means", "Final report" and
"Traps earlier stretches fell into", apply unchanged except:

- **Build on `vsytznsvwmkz`.** Never rewrite it or anything beneath it; never move `main`; never
  push. In the final report's ancestor check use `vsytznsvwmkz` in place of `sqopmvpurlrs`.
- **The week's limit is 80%** (sulin, 2026-12-17: "We can use up to 80% of total all model
  limits"). Start no new step past 76. It read 60 at 13:05 PST and 62 at about 14:00 PST
  (*ran*: `jq '.limits' ~/hearth/data/hub/usage.json`). The week resets 2026-12-18 19:00 PST.
- **Do not delete `tools/handoff-opus.md` or this file**; the review has not happened yet.
- Next free question id in `tools/gallery_questions.toml` is Q9 (*read*: Q8 is the last).

### Order, and what may run side by side

1. **A. `stale_after`** (medium). Closest to sulin's words; smallest; C and B reuse its marks.
2. **C. the `graph` block** (medium to large). A new module plus one drawing arm.
3. **B. the `columns` block** (large). Last and alone.

A and C may run in two workspaces at once: they share `doc.rs` (different lines of `SCHEMA` and
`COMMON_FIELDS`), `components.rs` (A: a dim pass and the section header's note; C: a new arm)
and `scene.rs` (A: `frame`'s start and the composite's note; C: the block clone beside `_graph`).
Whichever lands second rebases; expect small conflicts in `scene.rs`. **B never runs beside
another builder**: it restructures the draw loop and the composite in `Scene::frame`, which A
and C both add lines to. Gallery runs queue as before.

If the budget runs short: A whole, then C to its cut line, then B to its cut line. A half-built
B must not land; leave it unstarted with a paragraph in `tools/candidates.md`.

### What the three are for (the test of spirit)

sulin's usage patterns (2026-12-16): "one PR review …; a table of PR statuses; a status page
for the person managing the AI that aggressively clear[s] stale data; search results as a
table; graphs of how code is laid out." His panes are often 44 columns wide. He reads boards
while managing agents: state first, and stale data is worse than no data. Every decision below
was made for a 44-column pane first and widened afterwards.

---

## A. `stale_after`: a block that says how long it stays true

### The design, decided

**In the reader's terms.** Fresh: drawn as today. **Stale: still there, visibly not to be
trusted, and smaller.** Expired: gone, counted (`expires`, built). Stale is the state between.

**What the author writes.** Three fields every kind takes (`COMMON_FIELDS`, beside `expires`):

| field | type | meaning |
|---|---|---|
| `as_of` | text | when what the block says was last known true: an RFC 3339 time, or the word `now`, which margin replaces with the write's time before it stores the block |
| `stale_after` | text | a length (`90s`, `10m`, `2h`, `1d`: `util::parse_duration`), more than 0: the block is stale once the clock passes `as_of` + this |
| `expires_after` | text | a length: the block expires (exactly as `expires` does) once the clock passes `as_of` + this. A block with both `expires` and `expires_after` goes at the earlier |

```json
{"type": "section", "id": "tables", "title": "tables", "children": [
  {"type": "row", "id": "t-now", "glyph": "spin", "text": "Rewriting the width solver",
   "as_of": "now", "stale_after": "10m"},
  {"type": "status", "id": "t-ci", "text": "specs", "state": "pass", "result": "5 of 5",
   "as_of": "2026-12-01T09:20:00Z", "stale_after": "30m"},
  {"type": "row", "id": "t-old", "glyph": "fail", "text": "tools/check --shots failed on a 1 px row",
   "aside": "exit 3", "as_of": "2026-12-01T09:55:00Z", "stale_after": "5m", "expires_after": "30m"}]}
```

**Rules.**

1. *Inheritance.* Each of the three fields resolves, separately, to the nearest value on the
   block or a block around it (section, table, timeline, tabs, graph, node, columns). So one
   `"as_of": "now", "stale_after": "10m"` on a section covers its rows, and a row may set its own.
2. *Stale* = `as_of` and `stale_after` both resolve and `wall > as_of + stale_after`. `wall` is
   `scene::Input::wall`, the pinned clock (`--now`, `MARGIN_NOW`) when one is handed in.
3. *A `stale_after` or `expires_after` that resolves no `as_of` is refused at write*, with
   `<id>: stale_after needs as_of, the time this was last known true, on the block or one
   around it: an RFC 3339 time, or "now" for the moment of this write`. An `as_of` alone is
   accepted and does nothing.
4. *`now` is stamped where blocks reach disk*, never in the pane: no stored file holds the word.
5. *A stored `as_of` the pane cannot read* (a file edited by hand) makes its `stale_after`
   stale at once, with the note `◷ no as_of`. Unknown age is old age.
6. *A writer that never updates `as_of`*: the block goes stale on time, and that is the
   feature. To say "checked again, still true", write `as_of` again (`margin set <id> as_of now`).
7. *`Block::hash` leaves `as_of` out*, so a refresh that only moves `as_of` raises no change bar.

**What stale looks like** (never colour alone: a glyph, an age, and a changed shape):

1. *Every stale block, any kind:* all its ink becomes `p.grey1` and every ground that is not
   `p.bg0` becomes `p.bg0` blended 50% toward it (a red cross and a green tick both go grey: a
   stale failure must not alarm and a stale pass must not reassure). It is drawn with motion
   off and no tick (a spinning glyph says "alive"). It is one line where its kind can be (the
   cut form, as an unfocused row is); with the focus it draws in full as any block does, still
   grey. Its buttons still work.
2. *The note:* `◷ <age>` (`components::age_short` of `wall - as_of`: `47m`, `3h`), `p.grey1`
   italic, at the right end of the block's first content row (below `Drawn::lead`), its last
   cell at the row's width minus 2: where `◷ stale · why` sits today. The block is drawn
   `width(note) + 1` cells narrower so the note covers nothing.
3. *A section with stale children, itself fresh:* its header's note gains `◷ 2 stale` in
   `p.grey1`, before `+N expired`. When the header is short of room the section's own note is
   cut first, then `+N expired`, and `◷ N stale` last.
4. *A stale section* (its own clock says so, or it has children and every one is stale):
   **folded by default**, header grey, the note `◷ stale · <age>` in place of its note or
   summary (age: the youngest `as_of` inside). The reader's own fold choice (`View::folds`)
   wins as it does today, and a fresh write opens it again by default. This is how a dead
   agent's section gets out of the way: one row (two for a card).
5. *The board:* a status-bar nugget `◷ N stale` (N = stale blocks that are not containers, on
   the tab on show), grey, absent at 0.
6. *A stale plot draws its marks in cells*, as a block with any right-edge note does today
   (*read*: `scene.rs`, where `cx.plots = Default::default()` is set for `stale_data`).

**Over time.** The pane wakes at the next moment a block turns stale (as it does for the next
expiry), and while a stale block is on screen at the pace its age text changes
(`components::age_tick`).

**The reader sees** (item grid columns; a 44-column pane has an item grid 42 wide, *read*:
`ix = 1`, `iw = lw - 2`). Board written at 10:00, drawn at 10:07; `gallery` is a section with
`"as_of": "2026-12-01T07:02:00Z", "stale_after": "1h"`.

44 columns:

```text
0         1         2         3         4
012345678901234567890123456789012345678901
▌▾ tables 3                     ◷ 2 stale 
 ◐  Rewriting the width solver            
 ✓  specs           5 of 5          ◷ 47m 
 ✗  tools/check --shots f…   exit 3 ◷ 12m 
                                          
 ▸ gallery                   ◷ stale · 3h 
```

Row 3 and row 4 are grey throughout, glyphs included; row 2 keeps its colours and its spinner.
`◷ 47m` occupies columns 36 to 40; the stale rows' own content ends by column 35.

80 columns (item grid 78): the same six rows; nothing is cut; each note ends at column 76.

```text
 ✗  tools/check --shots failed on a 1 px row                     exit 3 ◷ 12m 
```

120 columns (item grid 118): as 80, each note ending at column 116. Staleness changes no
layout rule with width; only the room for text grows.

### Why this design

sulin: "a status page … that aggressively clear[s] stale data". `expires` clears; this is the
step before it, for facts whose writer may have died: old news dims and shrinks at once, a
section of nothing but old news folds itself to a row, and `expires_after` lets a writer with
no clock of its own say "and gone after an hour" in the same breath. The reader never has to
work out whether a green tick is from now or from this morning.

Forks, one line each:
- The writer supplies `as_of` (or `now`); the alternative, margin recording when each block
  last changed, refreshes facts a writer merely re-sent unchecked, which is the wrong direction
  to fail in.
- A missing `as_of` is refused; the alternative, defaulting to the write time, hides the same
  accident.
- Stale rows stay, dim and short; the alternative, hiding them behind a count, makes stale and
  expired one state. The all-stale fold is where it does collapse.
- No reordering of stale rows below fresh ones: order carries meaning (sorted tables, lanes).

### Where it lives

- `doc.rs`: `COMMON_FIELDS` (the three fields); `check_field` (the forms: where `expires` is
  checked now); `Block::hash`; `expires_at`, `unexpired`, `next_expiry` (they must learn
  `expires_after`, which needs the inherited `as_of`: `walk` hands a parent, not the chain, so
  carry it down their own recursion); new `pub fn staleness(d: &Doc, wall: f64) -> Staleness`
  (`at: HashMap<id, Option<f64>>` the `as_of` of each stale block, `None` for rule 5;
  `sections: HashSet<id>` the stale sections; `next: Option<f64>`); new `Doc::check_freshness`
  for rule 3, called at the end of `Doc::apply` and in `Store::put_locked` after the
  `check_block` pass (`check_under` sees one parent only, *read*, so it cannot hold rule 3).
- `store.rs`: the `now` stamp, in the two functions that write a board's blocks to disk,
  `Store::save_doc_locked` and `Store::write_owned` (*read*: their signatures and callers;
  *inferred*: that every write path ends in one of them; the test in step 2 proves it).
  The time is `Store::stamp()`.
- `scene.rs`: `Scene::frame` computes `staleness` on the pruned board beside `unexpired`, and
  wakes for `next` where it wakes for `next_expiry`; the draw loop narrows and dims a stale
  item after `components::draw`; the composite's right-edge note (where `self.stale` and
  `self.stale_data` are read, *read*) takes the block's own note first; the nuggets handed to
  `parts::status_bar` (where `N open` is pushed, *read*); and the default fold. The expression
  `view.folds.get(id)…unwrap_or_else(|| … components::default_folded(state, b))` occurs in
  `flatten` (twice), in `frame` (`is_folded`) and in `app.rs` `toggle_fold` (*read*): route all
  four through one `Scene` method that also consults the stale sections, or a toggle will
  disagree with what is drawn.
- `components.rs`: a `fn dim(g: &mut Grid, p: &Palette)` over `Grid::get_mut` (no new vellum
  method, so the oracle is untouched); `section_head` and the plain header arm print
  `◷ N stale` where `expired_note` prints (the count arrives as `_stale`, as `_expired` does).
- Existing owner and dataset staleness (`owner.rs` `overdue`, `Scene::stale`, `stale_data`) is
  **not changed**: it answers "is the writer alive", this answers "is this fact old". Where
  both mark one block, the block's own note is the one drawn.

### Build order

Each step is one jj change with its failing test first, and `tools/check` after it.

1. **Schema and time.** Tests in `doc.rs`:
   `as_of_stale_after_and_expires_after_are_fields_every_kind_takes` (forms accepted and
   refused: `now`, a time, `10m`, `0`, `soon`); `staleness_follows_the_nearest_as_of_and_length`
   (a row inherits a section's pair, overrides one half, a table's `tr` inherits);
   `a_length_with_no_as_of_around_it_is_refused` (through `Doc::apply` for add, set, replace and
   for removing a section's `as_of` that a child relied on, and through a whole-document put);
   `a_block_expires_after_its_as_of_plus_expires_after` (and the earlier of the two wins;
   `next_expiry` sees it); `a_hash_ignores_as_of`. Docs: the three lines in `COMMON_FIELDS`.
2. **The stamp.** Test in `store.rs`: `now_is_stamped_on_every_write_path`: with the store's
   clock handed in, write `"as_of": "now"` through `put`, `patch` (an add and a `set`),
   `apply_as` and `handler_commit`; each stored block reads the handed time and no file under
   the store holds `"now"` as an `as_of`.
3. **The look.** Tests in `scene.rs`, beside `an_expired_block_is_not_drawn_and_its_section_counts_it`:
   `a_stale_block_is_grey_one_line_and_says_its_age` (styled snapshot: every cell of the row
   in grey1, the note's text and place, nothing under the note, a fresh sibling untouched);
   `a_stale_spinner_does_not_ask_for_frames`; `a_section_counts_its_stale_rows_before_its_expired`;
   `a_section_of_only_stale_rows_folds_until_he_opens_it` (and reopens by default after a fresh
   write; and `toggle_fold` on it opens it in one press); `the_pane_wakes_when_a_block_turns_stale`;
   `a_focused_stale_row_draws_in_full_and_stays_grey`; `the_status_bar_counts_stale_blocks`;
   `an_unreadable_as_of_is_stale_at_once`. Add `stale_after` rows to `every_kind_at_every_width`.
4. **Fixture and pictures.** `tests/shot/boards/stale.json`: the board drawn above plus one
   fresh section, a stale table row and a stale card section; its line under `[margin::board]`
   in `tools/gallery_notes.txt`. Two new pictures (`margin.board--stale--wide|narrow`). A
   correct one: fresh and stale rows are told apart at arm's length without reading; no stale
   row keeps a colour; each note stands clear of the text; the dead section is one row; the
   narrow picture keeps every note on its row.
5. **Docs.** `skill/topics/dashboards.md` (after the `expires` paragraph: the three fields, the
   recipe `"as_of": "now", "stale_after": "10m", "expires_after": "1h"`, and "write `now` only
   on what you just checked"); `README.md` where it describes `expires`.
6. **Question Q9**, default applied: "A stale row: dim and one line (applied), or hidden behind
   a count like an expired one?"

### Edge cases

- Narrowest (a 20-cell pane): the note still draws; the block's text gives way to it.
- No `as_of` anywhere and no lengths: nothing changes for any existing board (test: the
  existing goldens do not move; `tools/check --gallery` reports 0 changed).
- A stale block inside a folded section: not drawn, still counted in the header's `◷ N stale`.
- Overlong text, wide glyphs: the cut form handles them as for any unfocused row; the note's
  width is measured with `text::width`.
- Selection and copy: the note and the grey text copy as text; nothing special.
- A block both stale and past `expires` / `expires_after`: expired wins (it is pruned first).
- A stale table: every `tr` carries its own note; the header row carries the table's.
- A stale question, todo or diff: grey, still answerable; its decision is recorded as today.
- A stale block inside a `columns` cell or a `graph` node: the same marks, inside its track.
- A clock handed in (`--now`): staleness follows it, so a shot repeats.

### Acceptance, size, cut line

All tests above pass; `tools/check --shots --gallery` passes with 2 new pictures approved by a
non-author reviewer and 0 changed. **Medium.** Cut first: the status-bar nugget (look rule 5);
then `expires_after` with its tests. What remains is complete. Never cut rule 3, the stamp, or
the all-stale fold.

### Review checklist

- Write `"stale_after": "10m"` with no `as_of`: refused, with the sentence that teaches `now`?
- After every write path, does any stored file hold `"as_of": "now"`? (The step-2 test must
  cover handlers, not only `put`.)
- Re-apply a whole board whose rows carry old explicit `as_of` values: do they stay old?
- A stale failed row: is anything on it still red? A stale spinner: still?
- Fold state: press the fold key on an auto-folded section once. Does it open?
- Do owner-stale rows (`--expect-every`) look exactly as before?
- Spirit: open `stale--narrow`. In two seconds, which rows would you act on?

---

## C. The `graph` block: parts, what holds what, what uses what

### The design, decided

**What "graphs of how code is laid out" is, as a block:** a containment tree (crate, module,
file) with each part's dependency counts beside it, and the focused part's dependencies named
and marked. No edges are routed. *Why not lanes or boxes and arrows:* the existing lanes
(`graph.rs`, `after`) at 44 columns spend 16 cells on 8 lanes for 11 modules and cannot be
traced (*read*: `tests/shot/patterns/code-graph-44.png`), drop every upward link, and cannot
show a cycle (*read*: `graph::layout`, "an edge can only run downward"). General node-and-edge
layout in cells is out of scope, here and for the reviewer.

**What the author writes.** Two kinds, as `table` has `tr`: `graph`, whose children are `node`
blocks; a `node`'s children are the nodes it contains.

`graph` fields: `empty` (text shown with no nodes), `actions`.
`node` fields: `text` (its name), `note` (dim: what it is), `uses` (list of node ids in the same
graph; an id that names none is ignored, as `after` does), `folded` (starts folded), `tone`,
`target`, `detail`, `actions`.

```json
{"type": "graph", "id": "mods", "children": [
  {"type": "node", "id": "vellum", "text": "vellum", "folded": true, "children": [
    {"type": "node", "id": "color", "text": "color", "note": "RGB, blends, the palette's math"},
    {"type": "node", "id": "style", "text": "style", "note": "fg, bg, attributes", "uses": ["color"]},
    {"type": "node", "id": "grid", "text": "grid", "note": "cells, diff, the oracle",
     "uses": ["color", "layout", "style", "text"]}]},
  {"type": "node", "id": "margin", "text": "margin", "children": [
    {"type": "node", "id": "components", "text": "components", "note": "draws blocks",
     "uses": ["scene", "pen", "widgets", "parts"]},
    {"type": "node", "id": "scene", "text": "scene", "note": "lays out the pane",
     "uses": ["components", "grid", "pen"]}]}]}
```

The fixture uses the whole set (its counts are what the drawings show):
vellum: color, text, layout (no uses); style→color; grid→color, layout, style, text;
widgets→color, grid, layout, style, text; pen→grid, widgets; anim→color; parts→anim, pen;
timeline→anim, pen; meter→pen, timeline, widgets. margin: components→scene, pen, widgets,
parts; scene→components, grid, pen; app→scene, store; store (no uses).

**Rules.**

1. *Items.* The `graph` block is one unfocusable item: the legend row. Every drawn `node` is
   an item and takes the focus (as a `tr` does). A node with children folds as a section does:
   the same keys, a click on its mark, `View::folds`, `folded` as the default.
2. *A row stands for a set.* A leaf, or a parent whose children show, stands for itself. A
   folded parent stands for itself and everything inside it. Counts and marks are computed on
   sets: a row's **uses** count is the distinct nodes outside its set that members of its set
   use; its **used by** count is the distinct nodes outside its set that use a member.
3. *Row geometry*, `x` from the row's left, `W` its width, `L` its level (0 for the graph's
   own children), `ind = components::indent(depth)` of the graph block:
   - `x = ind`: the relation mark (rule 6), then one blank.
   - `x = ind + 2 + 2k` for each ancestor at level `k` in `1..L`: `│` if that ancestor has a
     later sibling, else blank; each followed by a blank.
   - `x = ind + 2 + 2L`: a parent's fold mark (the icons a section header uses, `icon::DOWN`
     open and `icon::RIGHT` folded); a leaf's `├`, or `└` when it is its parent's last child,
     or `·` at level 0. Then one blank.
   - `x = ind + 4 + 2L`: the name; bold for a parent; `p.fg`, or the node's `tone`. A folded
     parent's name is followed by one blank and the number of nodes inside it in `p.grey1`.
   - The note, `p.grey1`, in one column for the whole graph: 2 cells past the longest drawn
     name's end, at most `W / 2`. Cut with `…`. If that column leaves the note fewer than 12
     cells, no row of the graph draws a note.
   - The counts, right-aligned, the last cell blank: `→n` then a blank then `←n`, each in a
     field of 1 + the digits of the graph's largest such count; a count of 0 leaves its field
     blank. When any node of the graph is in a cycle, a 2-cell slot before them: `⟳` (yellow)
     on the rows whose set holds a node in a cycle, blank on the others. `→n` is `p.blue`,
     `←n` is `p.orange`. One blank at least before the counts.
   - Level deeper than 8 indents as 8.
4. *The legend row:* `→ uses  ← used by` in `p.grey1`, right-aligned with the counts. Not drawn
   when `W < 34`, nor when no node has a `uses`.
5. *The focused node* (pane focused, as `components::in_full`) draws in full: its name and
   note wrapped in their columns, then a row `→ uses a, b, c` and a row `← used by d, e`,
   starting at the name's column, the names in document order, each list wrapped to at most 3
   rows and ended `… +N` when longer; a row is left out when its list is empty. On these rows
   and the wrapped ones the guides of rule 3 continue, and the node's own column holds `│` when
   it has a later sibling or shown children. In a cycle, a third row `⟳ in a cycle with x, y`.
6. *Relation marks, on the other rows, while a node has the focus:* `→` (blue) on a row whose
   set holds a node the focus uses; `←` (orange) on a row whose set holds a node that uses the
   focus; `↔` (yellow) when both. A related node hidden in a fold marks the nearest shown
   ancestor. Read along the row: focus `→` this one; focus `←` this one.
7. *Limits.* At most 500 nodes of a graph are laid out, in document order; past that one last
   dim row `… N more nodes not drawn (fold or split the graph)`. Their edges still count.
8. *Pictures.* None. The block is cells on every terminal: its labels are text that must
   select, copy and match the pane's font, and nothing here needs a curve. The picture layer
   stays unused by this block.
9. *Verify three glyphs before use* (`sheet --widths 27F3 2194 25F7`, and a shot): `⟳`, `↔` and
   the existing `◷`. One that Ghostty's pinned fonts lack draws as `�` (the first handoff's
   traps). Fallbacks: `↻` for `⟳`, `⇄` for `↔`.

**The reader sees.** 44 columns (item grid 42), the fixture as it opens: `vellum` folded and
focused, so its set is all eleven vellum modules.

```text
0         1         2         3         4
012345678901234567890123456789012345678901
                        → uses  ← used by 
▌  ▸ vellum 11                         ←2 
▌    ← used by components, scene          
   ▾ margin                               
 ←   ├ components draws blocks    ⟳ →4 ←1 
 ←   ├ scene      lays out the p… ⟳ →3 ←2 
     ├ app        the pane's loop   →2    
     └ store      files and locks      ←1 
```

Exact claims: the cycle slot is column 34, `→n` columns 36 to 37, `←n` columns 39 to 40, column
41 blank; level-1 connectors at column 5 and names at column 7; the note column is 18;
`components` and `scene` carry `←` at column 1 because they use modules inside the folded
`vellum`; `vellum`'s `←2` counts those two.

80 columns (item grid 78), `vellum` opened and the focus moved to `grid` (a state reached with
keys; step 2's snapshot holds it, not a board picture):

```text
0         1         2         3         4         5         6         7
012345678901234567890123456789012345678901234567890123456789012345678901234567
                                                            → uses  ← used by 
   ▾ vellum                                                                   
 →   ├ color      RGB, blends, the palette's math                          ←4 
 →   ├ text       widths, graphemes, truncation                            ←2 
 →   ├ layout     Rect and splits                                          ←2 
 →   ├ style      fg, bg, attributes                                    →1 ←2 
▌    ├ grid       cells, diff, the oracle                               →4 ←3 
▌    │ → uses color, text, layout, style                                      
▌    │ ← used by widgets, pen, scene                                          
 ←   ├ widgets    rule, table cells, pieces                             →5 ←3 
 ←   ├ pen        grid + clip + ground as one argument                  →2 ←5 
     ├ anim       easing, spinners, flashes                             →1 ←2 
     ├ parts      pill, ramp, status bar                                →2 ←1 
     ├ timeline   lanes of spans on one time axis                       →2 ←1 
     └ meter      budgets with soft thresholds                          →3    
   ▾ margin                                                                   
     ├ components draws blocks                                        ⟳ →4 ←1 
 ←   ├ scene      lays out the pane                                   ⟳ →3 ←2 
     ├ app        the pane's loop                                       →2    
     └ store      files and locks                                          ←1 
```

120 columns (item grid 118): as 80 with the counts ending at column 116; the note column stays
at 18 and no note is cut. Width changes only the room for notes and for the focused lists.

### Why this design

The questions a person asks of a code map are "where does this live" and "what breaks if I
touch it". The tree answers the first at any width; `←n` answers the second at a glance (the
biggest number is the part everything leans on); the focus answers both by name, including for
parts folded away or scrolled off. It reads at 44 columns because nothing in it is an edge.
Cycles, which the lanes cannot draw, are a mark and a sentence.

Forks: nodes as blocks with ids (chosen: focus, `set`, `rm`, `expires` and staleness work on a
node as on any block, and the schema checks them) versus a text notation such as a DOT subset
(a second parser, and no ids to reconcile; a `margin graph` command that converts one into
blocks can come later). Counts and focus (chosen) versus drawn edges (unreadable at 44). Kind
name `graph` (chosen: the word an author searches for) versus `tree`; the table column kind
`graph` keeps its meaning.

### Where it lives

- `doc.rs`: two `Kind` rows in `SCHEMA` (`graph`, `node`, both `children: true`); in
  `check_under`, beside the `tr`-in-`table` match: a `node` lives only in a `graph` or a
  `node`, a `graph` holds only `node`s, `uses` is a list of text (`Ty::List`).
- New `crates/margin/src/depmap.rs`, pure and clock-free, the model being `graph.rs`:
  `pub fn layout(graph: &Block, folded: &dyn Fn(&Block) -> bool, focus: Option<&str>) ->
  Layout` with, per drawn node id, its level, guides, connector, counts, cycle flag, relation
  mark, and for the focus its two name lists; plus the graph-wide name end, count digits and
  the overflow count. Cycles by strongly connected components (Tarjan; a self-`uses` counts).
- `scene.rs`: `flatten` already gives each child block an item (*read*: `go`); make `node`
  focusable and `graph` not, in the `focusable: !matches!(…)` list. In `frame`, where a todo
  gets `_graph` inserted into a clone (*read*), a `node` gets `_map` (its row from `Layout`),
  computed once per graph per frame, with the fold test `flatten` uses.
- `components.rs`: `draw_kind` arms `"graph"` (the legend row, or `empty`) and `"node"`.
- `app.rs`: `toggle_fold` acts on a `section` only (*read*: its `filter`); let it take a
  `node` with children. A click on a node's fold mark is a button, as a section header's is.
- `help.rs` / `skill/topics/graphs.md`: a section "A graph block". `skill/topics/diagrams.md`
  says "No component draws a diagram yet": still true of boxes and arrows; add one line
  pointing a code map at the graph block.

### Build order

1. **Schema.** Tests in `doc.rs`: `a_graph_holds_nodes_and_a_node_lives_only_in_one`;
   `uses_is_a_list_of_ids_and_a_missing_one_is_not_refused`.
2. **`depmap.rs`.** Tests, all on the fixture's data:
   `counts_are_distinct_nodes_outside_the_rows_set` (the numbers in the drawings: `pen` ←5,
   `widgets` →5, folded `vellum` ←2 and no →); `a_folded_parent_takes_its_hidden_nodes_marks`;
   `marks_read_from_the_focus` (`grid` focused: `→` on color, text, layout, style; `←` on
   widgets, pen, scene); `a_two_node_cycle_marks_both_and_a_self_use_marks_one`
   (`components` and `scene`; `↔` on the other when one is focused);
   `guides_follow_later_siblings`; `an_id_that_names_no_node_is_ignored`;
   `past_500_nodes_the_rest_are_counted_not_laid_out`; a seeded fuzz of random trees and
   `uses`, cycles included: no panic, every count equals a brute-force count.
3. **Drawing.** Tests in `components.rs` (styled snapshots at `W` = 42, 78 and 24):
   `a_node_row_is_guides_name_note_and_counts` (the exact columns claimed above);
   `the_focused_node_names_what_it_uses_and_what_uses_it`;
   `notes_go_for_the_whole_graph_when_too_narrow_for_one`; `the_legend_row_lines_up_with_the_counts`;
   `a_long_name_is_cut_and_the_counts_keep_their_place`; a fuzz for the conventions (stays in
   its width, owns its ground, wide and zero-width glyphs in names). In `scene.rs`:
   `a_node_folds_and_its_children_leave_the_list`; `the_focus_moves_node_to_node`. Add both
   kinds to `every_kind_at_every_width`.
4. **Fixtures and pictures.** `tests/shot/boards/graph.json` (the fixture above: `vellum`
   folded and first, so the picture shows a folded set with marks on `margin`'s rows) and
   `tests/shot/boards/graph-flat.json` (one graph whose nodes are six vellum modules at level
   0, `grid` first, so the opening focus is a leaf with both lists and marks on its
   neighbours). Their lines in `tools/gallery_notes.txt`. Four new pictures. A correct one:
   the tree reads without the notes; counts form two straight columns; the focus's two lists
   name exactly the marked rows; `⟳` draws as a glyph, not `�`; at 46 cells nothing wraps
   except the focused node.
5. **Docs.** The two `SCHEMA` rows; `skill/topics/graphs.md`; `README.md` where kinds are
   listed. Rewrite the look `tests/shot/patterns/code-graph.json` as a graph block and reshoot
   it with `patterns.sh` (a look, not a golden); keep one small table with a `graph` column in
   it, since lanes remain the way to show stacked PRs.

### Edge cases

- Narrowest: `W < 34` no legend row; names cut with `…`; counts are the last thing to go, and
  go only when `W` cannot hold the indent, 4 cells of name and the counts.
- Empty graph: the `empty` text in grey, else nothing but the legend's absence.
- A node with no name: its id is drawn.
- A node past `expires`: gone with what it contains; `uses` naming it are ignored; counts fall.
- A stale node (feature A): grey with `◷ age`; its counts still draw.
- A graph inside a folded section: not drawn; inside a card: its rows sit between the sides.
- Selection: a double click copies a name; guides and marks are skipped as rules are
  (`vellum::select::is_rule`: extend the caller's skip to the mark column if they copy as text).
- The other user's boards: `after` lanes and the `graph` column kind are untouched (test: the
  `code` and `table` goldens do not move).
- `uses` naming a node of another graph: ignored. A node used twice by one node: counted once.

### Acceptance, size, cut line

The tests above; 4 new pictures approved; 0 changed. **Medium to large.** Cut first: the cycle
row of the focused node (keep the `⟳` mark); then the 500-node overflow row (lay out all and
say so); then `graph-flat.json`. Never cut rule 2 (sets): a tree that starts folded is useless
without it.

**Left for a later design pass:** edges drawn as lines (in pixels or cells) for small graphs;
a layered view; a `margin graph` command that reads `cargo metadata`, DOT or an import scan;
sorting nodes by count; edge kinds (calls, imports, owns).

### Review checklist

- Do the fixture's numbers match the lists in this file? Count `pen`'s users by hand.
- Fold `vellum`, focus `scene`: is `vellum` marked `→`? Unfold: do `grid` and `pen` take it?
- Is `depmap.rs` free of drawing and of the clock? Is the fuzz's brute force independent?
- At 46 cells, focus the longest-named node: do the counts move? (They must not.)
- Does anything in the block call the picture layer? (It must not.)
- Spirit: hand `graph--narrow` to someone and ask "which module is riskiest to change?".

---

## B. The `columns` block: two things side by side when they fit

### The design, decided

**What it is for at 44 columns:** pairing short facts (a check, a timer, a meter, a one-line
row) so a status page's top takes half the rows. **What it is for wide:** two sections side by
side ("Running" beside "Waits on you"). **What it never does:** squeeze content into a column
too narrow to read it. Below the author's stated width it is exactly a stack.

**What the author writes.** One kind, `columns`; its children are the cells, in reading order,
filled left then right, row by row. A cell is one child with everything it holds. One field:
`min` (number, 8 to 200, default 36): the narrowest a column may be, in cells.

```json
{"type": "columns", "id": "glance", "min": 18, "children": [
  {"type": "status", "id": "ci", "text": "CI", "state": "pass", "result": "412 ok"},
  {"type": "status", "id": "dep", "text": "deploy", "state": "running", "result": "2/5"},
  {"type": "row", "id": "prs", "glyph": "you", "text": "PRs", "aside": "2 need you"},
  {"type": "timer", "id": "frz", "label": "freeze", "until": "2026-12-01T12:30:00Z"}]},
{"type": "columns", "id": "work", "children": [
  {"type": "section", "id": "run", "title": "Running", "children": [
    {"type": "row", "id": "r1", "glyph": "spin", "text": "tables: rewriting the width solver"},
    {"type": "row", "id": "r2", "glyph": "spin", "text": "fold: shooting folded sections"}]},
  {"type": "section", "id": "wait", "title": "Waits on you", "children": [
    {"type": "row", "id": "w1", "glyph": "perm", "text": "tables wants to run tools/gallery"}]}]}
```

**Rules.**

1. *Side by side or stacked.* Let `W` be the width the block has (the pane's item grid, or the
   inside of the card it sits in) and `GAP = 2`. The left column is `wl = (W - GAP) / 2` cells
   from the block's left; the right column is `wr = W - GAP - wl` cells starting at
   `wl + GAP`. The block is side by side when `wl >= min` and it has at least 2 drawn cells;
   otherwise stacked.
2. *Stacked is absence.* A stacked `columns` block draws exactly what its children would draw
   written in its place: same rows, same focus order, same gaps. This is the narrow fallback
   and the reading order: left cell, right cell, next row.
3. *What a cell may be:* `text`, `bullet`, `todo`, `progress`, `timer`, `status`, `claim`,
   `decided`, `link`, `row`, `rule`, `runs`, `plot`, `meter`, `code`, `image`, or a `section`
   (any variant) holding those. Refused anywhere inside `columns`, with the kind named:
   `table`, `tabs`, `timeline`, `diff`, `question`, `graph`, `columns`. Why: each of those
   keeps a held header, a typed entry sized to the pane, or a side-by-side form of its own.
   A stored board that holds one anyway (edited by hand) draws that `columns` block stacked.
4. *Rows of the grid.* Cells `2r` and `2r + 1` are row `r`. Both start on the same line; the
   row is as tall as its taller cell; the next row starts under it. An odd last cell has the
   left column and nothing beside it.
5. *No rule between the columns:* two blank cells. Cards bring their own borders.
6. *The first line of a cell is its content.* A cell's first block is drawn as a first block
   is (no blank row of its own above it), so the two tops line up. A row of the grid that
   holds a section gets one blank row above the whole row, when a section in that place would
   have had one.
7. *Focus* moves in document order with the keys it has today: down the left cell, then to the
   top of the right cell, then the next row. No new keys. A click focuses the block under the
   pointer, in its column. The focus tint and its bar cover the focused block's column only.
   The focused block draws in full inside its column; the row grows and the other cell does not
   move.
8. *Selection* that starts in a column stays in it: a drag is clipped to that column's cells
   for the highlight and for the copied text, and a triple click takes the line within the
   column. A drag that starts outside any column behaves as today.
9. *Marks at an item's left edge* (the change bar, a note's glyph) for a right-column item are
   drawn in the gap cell just left of its column, not in the pane's gutter.
10. *Depth.* `columns` adds no indent: its children draw at the depth it has.
11. *An expired or removed cell* leaves, and the cells after it move up one place (they are
    "the drawn children"). A `columns` block left with one cell draws it at full width. A
    child a `columns` block lost to `expires` is counted on the nearest section around the
    block (`+N expired`), since the block has no header of its own.
12. The `columns` block is not an item: it has no row, no focus, no height of its own.

**The reader sees.** 44 columns (item grid 42): `wl = 20`, right column at 22, `wr = 20`.
`glance` has `min` 18, so it is side by side; `work` has the default 36, so it is stacked.
What is drawn inside a cell is whatever `components::draw` gives at the cell's width; the
drawings fix the columns' geometry, not a row's inner layout.

```text
0         1         2         3         4
012345678901234567890123456789012345678901
▌✓  CI      412 ok     ◐  deploy   2/5    
 🔔 PRs  2 need you    ◷  freeze 2:23:00  
                                          
 ▾ Running 2                              
 ◐  tables: rewriting the width solver    
 ◐  fold: shooting folded sections        
                                          
 ▾ Waits on you 1                         
 🔒 tables wants to run tools/gallery     
```

The focus is on `ci`: the tint covers columns 0 to 19 of row 0 only.

80 columns (item grid 78): `wl = 38`, right column at 40, `wr = 38`. Both blocks side by side.

```text
0         1         2         3         4         5         6         7
012345678901234567890123456789012345678901234567890123456789012345678901234567
▌✓  CI              412 ok               ◐  deploy           2/5              
 🔔 PRs                    2 need you    ◷  freeze           2:23:00          
                                                                              
 ▾ Running 2                             ▾ Waits on you 1                     
 ◐  tables: rewriting the width sol…     🔒 tables wants to run tools/gallery 
 ◐  fold: shooting folded sections                                            
```

120 columns (item grid 118): `wl = 58`, right column at 60, `wr = 58`; as 80, nothing cut.

### Why this design

"A layout that only works wide is a feature the main use never sees." The one decision that
makes it work at 44 is that the author states how narrow the content still reads (`min`), and
the pane, which alone knows its width, decides. Short facts declare 18 and pair up in a
44-column pane; lists keep the default and stack there. Cells are real blocks in the scene's
list, so everything a block already does (focus, ticking, folding, expiry, staleness, change
bars, actions) works inside a column without a second implementation. The other user's request
("styles for sections and layouts") is the two-sections case.

Forks: `min` stated by the author (chosen) versus a fixed pane threshold of 80 (the first
handoff's starting point: it makes the block invisible at 44 for everyone) versus measuring
content (no block reports a natural width). Cells fill row by row (chosen: stack order and
reading order are the same thing) versus two fixed column containers (cannot pair four facts).
Equal halves (chosen) versus weights (later; nothing needs it yet). Blocks in the scene's list
(chosen) versus drawing a cell's subtree into one composite item (simpler, and loses the focus,
folds, expiry and actions inside it).

### Where it lives

- `doc.rs`: one `Kind` row (`columns`, `children: true`, field `min`); `check_under` refuses
  the kinds of rule 3 by walking the block's descendants when it meets a `columns`; an op that
  adds one of them under a section that sits inside `columns` passes `check_under` (it sees one
  parent, *read*), so the same test also runs at the end of `Doc::apply` over the ancestors of
  what the op touched (`Doc::parent_of`). `unexpired`'s `prune`: a `columns` parent hands its
  lost count to the section around it (rule 11).
- `scene.rs`, all in `Scene`:
  - `flatten`'s `go`: a `columns` block pushes no item and recurses at the same `depth`;
    record `cells: HashMap<item id, (columns id, cell index)>` for every item of each cell,
    the `~end-` rows of boxed sections and ghosts included (a ghost takes its predecessor's).
    `vis_walk` and `boxed_in` walk through it unchanged.
  - `box_place(chain, iw)` (*read*) starts from `(0, iw)`. A track is a start rectangle: the
    boxes outside the `columns` block (chain entries shallower than it) place the block; rule 1
    splits that; the boxes inside the cell continue from the track's `(x, w)`. Give `box_place`
    a start `(x, w)` and split the chain at the block's depth.
  - `frame`'s draw loop (*read*: one `y` that every item advances): a side-by-side row keeps a
    top and two ends. An item of the left cell is placed at the left end and advances it; one
    of the right cell likewise from the same top; the first item that belongs to neither sets
    `y` to the larger end. `item_pos` stays `(y, rows)`.
  - An item in a track is composed as an item in a box is (*read*: the `if boxed` branch builds
    a full-width row and blits the block at `ox`), with no sides to draw when it is in no box;
    its `insets` entry is the track's `(x, w)`, which the tint, the right-edge notes and the
    pictures already honour (*read*). The composite's `blit` gets a clip cut to the track, so
    a full-width row never paints over the other column.
  - `insets` becomes a field; `item_at` and `row_at` (*read*: by `y` only) choose, among the
    items covering `y`, the one whose inset holds `x`. `set_anchor_from_scroll` takes the left
    one of two at the same `y`.
  - New `pub fn track_at(&self, x, y) -> Option<Rect>` for selection.
- `app.rs`: `pick`, `pick_unit` and the drag's `vellum::select::highlight` call (*read*: all
  three use `text_clip(g)`) intersect that clip with `scene.track_at` of the drag's anchor.
  `review_release`'s `sel_rows` takes the same range of columns.
- `components.rs`: nothing draws a `columns` block; `draw_kind` returns an empty `Drawn` for
  it so a caller that asks is safe.

### Build order

Steps 1 to 3 land together as the first complete piece (leaf cells and plain or quiet
sections); steps 4 and 5 are each complete on top.

1. **Schema.** Tests in `doc.rs`: `columns_take_cells_and_a_least_width`;
   `a_table_anywhere_inside_columns_is_refused_on_every_write_path` (whole document, add into
   the block, add into a section inside it, move into it).
2. **Stacked is absence.** Test in `scene.rs`, written before any layout code:
   `too_narrow_columns_draw_as_their_children_in_place`: for each pane width from 20 to 75, the
   frame's styled text of the example board with every `min` removed equals that of the same
   board with each `columns` block replaced by its children (at the default `min` of 36
   nothing is side by side below an item grid of 74, a pane of 76). Make `flatten` skip the
   block. This alone is a correct, shippable `columns`.
3. **Side by side.** Tests in `scene.rs`:
   `two_cells_share_a_row_and_start_on_one_line` (item positions and the exact `x` of each
   column at item grids of 42, 78 and 118, for `min` 18);
   `the_row_is_as_tall_as_its_taller_cell_and_the_next_starts_under_it`;
   `the_focus_goes_down_the_left_cell_then_the_right`;
   `a_click_in_the_right_column_takes_the_right_block` (`row_at` with `x`);
   `the_focus_tint_stays_in_its_column` (styled snapshot: no tinted cell at or right of the gap);
   `a_focused_row_wraps_inside_its_column_and_the_other_cell_holds_still`;
   `a_right_column_change_bar_sits_in_the_gap`;
   `a_cell_that_expires_moves_the_rest_up_and_one_cell_takes_the_width`;
   `a_section_in_a_cell_folds_alone`; `a_stale_note_ends_inside_its_column` (if A has landed);
   `columns_inside_a_card_split_the_cards_inside`; a seeded fuzz over random boards with
   `columns` at widths 20 to 140: no panic, no cell written by two items, `total_h` equals the
   lowest end. Then the stage's own check: with a mat-coloured ground, no item paints a cell
   outside its track.
4. **Selection.** Tests in `app.rs`, beside the existing drag tests:
   `a_drag_begun_in_a_column_copies_that_column_only`;
   `a_triple_click_takes_the_line_within_the_column`.
5. **Cards as cells.** Boxed sections (`components::boxed`) in a cell: test
   `two_cards_side_by_side_each_close_on_four_sides`, and each folds to its two rows in its
   own column. Until this step lands, a `columns` block holding a boxed section draws stacked.
6. **Fixture, pictures, docs.** `tests/shot/boards/columns.json`: the example above, then the
   two sections again as cards. The narrow picture (46 cells: `wl` = 21) shows `glance` paired
   and the rest stacked; the wide one (104: `wl` = 50) shows all three side by side. Its line
   in `tools/gallery_notes.txt`. A correct picture: both columns' first lines level; two blank
   cells between them and nothing in them but a change bar; the cards' borders closed; the
   focus tint inside one column. Docs: the `SCHEMA` row, `skill/topics/dashboards.md` (the
   pairing recipe with `"min": 18`, and that lists should keep the default), `README.md`.
   Delete item 2 from `tools/candidates.md`.
7. **Question Q10**, default applied: "Two columns in a narrow pane: only when the author says
   the content is short, with `min` (applied), or always from 44 columns up?"

### Edge cases

- Narrowest: stacked (rule 2); a pane of 20 cells draws the children as today.
- Empty: no children, nothing drawn. One child: that child, full width.
- Overlong text and wide glyphs in a cell: the cell's own drawing cuts them at its width; a
  wide glyph never straddles the gap (the fuzz's "no cell written by two items").
- A `columns` block inside a folded section: not drawn; inside the section on show of `tabs`:
  drawn.
- A picture (a plot in pixels, an image) in a cell: placed and cut to its column, as one in a
  card is today.
- The pane's detail panel open beside the list: `W` is the list's width, so the block may
  stack while the panel is open and pair again when it closes.
- Scrolling: the list scrolls as one; a row of the grid scrolls as its taller cell.
- Removed blocks collapsing (ghosts) inside a cell: collapse in their column.
- The other user's boards: no existing kind changes; a board with no `columns` block must draw
  cell for cell as before (the gallery: 0 changed).

### Acceptance, size, cut line

The tests above; the new pictures approved; 0 changed; `tools/check --shots --gallery` passes.
**Large.** Cut first: step 5 (cards as cells; they stack, and the docs say so); then sections
as cells at all (a `columns` block holding any section draws stacked: what remains pairs leaf
facts, the 44-column use); then step 4's review-mode `sel_rows` change. Steps 1 and 2 alone are
also complete. Stop and write what was learned in `tools/candidates.md` if the track cannot be
expressed through `insets` and a start rectangle for `box_place`, and the draw loop needs a
second pass.

### Review checklist

- Step 2's test exists and ran before layout code did (the change order shows it).
- At an item grid of 42 with `min` 18: are the columns at 0 and 22, 20 cells each?
- Tick a todo in the right column with the keyboard and with a click.
- Drag across both columns: does the copy hold one column's text only?
- Fold the left section: does the right one stay where it is?
- A table inside a section inside `columns`, added by `margin add`: refused?
- Does any item's blit reach the other column (look for the clip, and the fuzz)?
- Spirit: at 44 columns, does `glance` save rows without a cut value? If a value is cut, the
  fixture's `min` is wrong or the default is.

---

## Status (the building coordinator ticks these)

- [x] A1 schema and time  - [x] A2 the stamp  - [x] A3 the look  - [x] A4 fixture and pictures
- [x] A5 docs  - [x] A6 question Q9
- [x] C1 schema  - [x] C2 depmap.rs  - [x] C3 drawing  - [x] C4 fixtures and pictures  - [x] C5 docs
- [x] B1 schema  - [x] B2 stacked is absence  - [x] B3 side by side  - [x] B4 selection
- [x] B5 cards as cells  - [x] B6 fixture, pictures, docs  - [x] B7 question Q10
