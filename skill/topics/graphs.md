# graphs: links between rows drawn as lanes (`after`); a map of parts with what uses what (the `graph` block); {{user}}'s steps (`owner`); steps that rest on claims (`rests_on`)

**A row can name the rows it follows.** `"after": "id"` or `"after": ["id", "id"]` on a row names
other rows of the same list, and the pane draws each link as a lane beside the rows. What a link
means is yours: a step that waits on a step, a pull request stacked on its base, a ticket linked
to a ticket, a job and the jobs it waits on. It is one mechanism, drawn in two places: the todos
of a section, and the rows of a table.

How lanes read:

- Rows stay in the order written. Each row has a node; a line joins a row to every row it names,
  whether that row is above or below.
- One row followed by several is a fork; one row that follows several is a merge. A line that
  passes a row it does not belong to runs straight through, in its own lane.
- A row with no link has a node and no line. A new chain starts in another lane than the one a
  chain has just ended in, so two chains never read as one.
- An id that names no row of the list is ignored: rows come and go, and the write is not refused.
- The glyphs are box-drawing characters; the config key `graph_glyphs: "flog"` draws them with
  Flog symbols, in a font that has them.

Todos of one section: each step keeps its status mark (an open or done one with a link is a node, ○
or ●), and a line takes the colors of the two
steps it joins.

```json
{"type": "section", "id": "work", "title": "Work", "children": [
  {"type": "todo", "id": "t1", "text": "Split the retry path", "status": "done"},
  {"type": "todo", "id": "t2", "text": "Cap the backoff", "after": "t1"},
  {"type": "todo", "id": "t3", "text": "Metrics for the cap", "after": ["t1", "t2"]}]}
```

Rows of one table: add a column of kind `graph`; lanes are dim, and a row with no link has a
hollow node (`margin help dashboards`, "A graph column").

```json
{"type": "table", "id": "pr", "columns": [{"key": "g", "kind": "graph"}, {"key": "title"}], "children": [
  {"type": "tr", "id": "pr-14", "after": "pr-13", "cells": {"title": "Cap the backoff"}},
  {"type": "tr", "id": "pr-13", "cells": {"title": "Split the retry path"}}]}
```

Two fields on a todo say more than a link does:

**Some steps belong to {{user}}.** A step only they can do (a decision, trying something on a
phone, asking someone) gets `"owner": "you"`; they can also claim a step with `o` in the pane, or
hand one back. Their steps show in their own color, your prompt line lists them, and their circle
finishes them: the one place they set done. When one is next in your plan, don't do it and don't
route around it: say "your step: t4", work on what doesn't depend on it, and pick up when
"{{user}} finished their step t4" arrives.

A rule (`bullet`) takes `rests_on` too, and there it may name a question already answered and removed
(`margin add plan rules bullet r1 "…" rests_on=Q1`): nothing is drawn, `margin why plan r1` reads it.

**A step can name the claims it rests on**: `"rests_on": ["A1"]` (on the
command line `rests_on=A1` or `rests_on=A1,Q2`, as `after=t1,t2`). The pane tags the step with the
claim's id; when {{user}} strikes A1, every open step resting on it turns red, and the strike
reaches you with those steps listed. Re-plan them before doing them. State the assumption as a
claim and link it whenever a step only makes sense if the claim holds.

## A graph block

**For a map of parts, use a `graph` block, not lanes**: a code base's crates, modules and files,
and which uses which. Lanes cannot draw a link upward or a cycle, and a big map becomes lines
nobody can trace. A graph block draws no edges: it is a tree of what holds what, and each row
names the parts it uses and the parts that use it.

```json
{"type": "graph", "id": "mods", "children": [
  {"type": "node", "id": "vellum", "text": "vellum", "folded": true, "children": [
    {"type": "node", "id": "color", "text": "color", "note": "RGB, blends, the palette's math"},
    {"type": "node", "id": "style", "text": "style", "note": "fg, bg, attributes", "uses": ["color"]}]},
  {"type": "node", "id": "margin", "text": "margin", "children": [
    {"type": "node", "id": "components", "text": "components", "note": "draws blocks", "uses": ["scene", "style"]},
    {"type": "node", "id": "scene", "text": "scene", "note": "lays out the pane", "uses": ["components"]}]}]}
```

- A `graph` holds only `node` blocks, and a `node` lives only in a graph or another node. Node
  fields: `text` (its name, default the id), `note` (dim: what it is), `uses` (ids of nodes of the
  same graph; an id that names none is ignored, as `after` does), `folded`, `tone`, `target`,
  `detail`, `actions`. The graph takes `empty` and `actions`.
- **Each row names its neighbours** in two columns: `→ uses` and `← used by`, cut with a count of the
  rest (`+3`) where they are many. The longest `← used by` is the part everything leans on, the one
  riskiest to change. In a pane under about 100 cells the two columns are counts, `→n` and `←n`.
- **A folded node stands for everything inside it**: its two columns are the parts outside it that
  its members use, or that use a member, and its name is followed by how many it holds. A tree
  that starts folded still says what leans on what.
- **The focused node names in full what its row cuts**: `→ uses …` and `← used by …` under it, in document
  order, three rows at most each; the rows those parts sit in are marked `→`, `←`, or `↔` for
  both, at their left, or the folded row that holds them.
- **A cycle** (two parts that use each other, or one that uses itself) marks its rows `↻`, and
  the focused one says who it is in the cycle with.
- Notes share one column; when the pane is too narrow to give them 12 cells, none is drawn. At most 500 rows are drawn; a last row says how many more there are.
- A node with children folds like a section: a click on its mark, enter, or the fold keys.

**A map says what uses what, a trail says why.** Keep one trail a question on the same board
(`margin walk start --in parts`): the focused part then lists the trails it is on (`● How does it start?`;
a click goes to its stop, and so does enter on a part that has nothing else to open). `margin walk <part> --map parts` drafts one from the
part's links (`margin help walks`).

## From real data

**A dependency tool already knows the graph: import it rather than write the nodes.** `margin
graph import` reads `cargo metadata` or DOT on stdin and writes the graph block's nodes in one
write, checked as `margin apply` is:

```sh
cargo metadata --format-version 1 | margin graph import plan deps --from cargo
cargo metadata --format-version 1 | margin graph import plan deps --from cargo --external direct
bazel query 'deps(//app)' --output graph | margin graph import plan deps --from dot --in arch
```

- The graph `deps` is created (top level, or under `--in`), or its nodes are replaced: its own
  `empty` and `actions` and its place stay. An id that is another kind of block is refused.
- Node ids are `deps-<name>` (letters, digits, `-` and `_` kept, anything else one `-`; a clash
  takes `-2`). The same input makes the same board: run it again from a script and nothing
  changes, not even the revision.
- **cargo**: a node per workspace crate, its version as the note; `uses` its normal and build
  dependencies (`--dev` adds dev ones). By default the workspace's own crates only, since a
  few hundred registry crates bury its shape; `--external direct` adds the crates they name,
  `--external all` everything they lead to, inside one folded node `deps-external`.
- **dot**: a node per DOT node, its `label` as text (else its id); `a -> b` (or `a -- b`) is
  "a uses b". Chains, `{a b} -> c`, subgraphs and clusters (their nodes and edges are read; the
  grouping is not), quoted and HTML ids, and comments are taken. Every other attribute, default
  statements (`node [shape=box]`) and ports (`a:p` is `a`) are read and ignored.
- stderr says what it made and what it left out: `plan/deps: 12 nodes, 14 edges (ignored: 9
  attributes, 1 subgraph)`, or `41 external crates not shown`. Input that is not cargo metadata
  or DOT is refused with what was missing or the line; nothing is written.
- More than 500 nodes is refused, since a graph lays out 500 rows and a cut would draw a graph
  that is not the input: narrow it with `--external`, or filter the DOT first.
