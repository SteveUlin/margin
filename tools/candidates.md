# Candidates from another margin user, surveyed 2026-12-16

Seven requests from a second margin user, read against the code on 2026-12-16 (a survey: nothing
here is built). Why this file: a direction that lives only in a chat is one the next session
cannot find. Each item says what exists (read, with the symbol), the direction to build, and the
alternative. Delete an item when its change lands; the change's description then holds the
record.

**A design fork never waits for sulin.** His words, 2026-12-16, about the items below that a
session had parked as needing his decision: "i shouldn't need to ack them to be built though, if
left with no feedback the agent should pick a direction and report the choice". So a session
chooses, builds, and reports one line: what it chose, what the alternative was, why. Only a real
blocker stops work: something that cannot be undone, something that faces outward (a push), or
something outside what he asked for. A question on the gallery page stays a notice with its
default applied, never a gate.

On items 1, 2, 4 and 5 he also said, after a one-line summary of each (he had not read the text
below): "ok i liked all the suggestions for 1245".

Build order by value for cost: 3, 5, 6, 4, 7, 1, 2.

## 1. Name colours and badges consistent across panes, with no collisions

- Today: `Theme::badge` (vellum `widgets.rs`) hashes the lowercased name and picks one of 12
  glyphs and one of 12 colours independently; `who_names` in the config overrides. Panes agree,
  because the hash is stable and the config shared. Two names can collide: 144 pairs, and the
  test asks only for 11 distinct of 12 names.
- Direction (approved by sulin 2026-12-16): a registry file per project in the store that gives
  each new name the first free glyph and colour pair, in order of first sight. Size M.
- Alternative: keep the hash (stable without a file, collisions possible).
- Risk: a badge then depends on arrival order, and two panes race on the file (lock it).

## 2. Styles for sections and layouts

- Today (`doc.rs` `SCHEMA`): `section` has `border`, `tone`, `folded`, `count`, `prose`; `tabs`
  holds sections; `rule` exists; `text.style` is note, dim or warn. No side-by-side columns, no
  grid, no section variants.
- Direction (approved by sulin 2026-12-16): section variants (card, quiet, emphasis) first, size
  S to M; then a two-column layout block as its own piece of work, size L (focus, scroll and the
  narrow fallback all change). Each with gallery pictures.
- The survey named no order between the two; variants first is a session's choice, because they
  are small and a columns block builds on them.

## 3. Remove the diagram width cap

- Today: no code caps a diagram. The cap is the house-style line "At most 64 cells wide" in
  `skill/topics/diagrams.md`, held by `help.rs`
  `the_diagram_examples_obey_the_house_style`. It is there so a diagram fits a split pane.
- Direction: reword to "fit the pane you write for" and relax the test's `w <= 64`. Size S.
- Alternative, the larger fix: a code block that scrolls sideways. Size M. Build it if wide
  diagrams wrapping in narrow panes turns out to hurt.

## 4. Interact with Zellij, such as a tab name from the session's status

- Today: `zj.rs` shells out to `zellij action` (list panes and tabs, open and close panes,
  `rename_tab`). `rename_tab` is used only by `claude/attention.rs`, which prefixes a waiting
  mark to the tab's name and restores it.
- Direction (approved by sulin 2026-12-16): a `margin tab-name <text>` command that composes
  with the attention mark; the text is the caller's. Size S to M.
- Alternative: a hook that sets the name from the session's status. It can call the command
  later, which is why the command comes first.
- Risk: it fights a name typed by hand and the mark's saved original name.

## 5. "apply: stdin is the owner's state"

- Today: `margin apply B --as OWNER` upserts ops and components inside the owner's prefix
  (`Store::apply_as`); rows absent from stdin stay.
- Direction (approved by sulin 2026-12-16): stdin is the owner's complete state, so the owner's
  rows that are not in stdin are removed; behind a flag, because an owner that prints partial
  updates would lose rows. Size S to M.
- Other readings: a change to the help's wording only; a whole document under `--as`.

## 6. A block's action set validated as a whole

- Today: `doc::parse_actions` checks each `actions` list alone (key shape, reserved keys,
  duplicates in the list); `check_under` calls it per block and `put_locked` for the document's
  list. Nothing checks across lists: a table's actions against its rows' own, a block's against
  the document's, one name on different keys in different blocks.
- Direction: one pass in `put_locked` over the effective set of each focusable block, which
  warns and does not refuse. Size S to M.
- Alternative: refuse. Not chosen first, because boards that are valid today would stop loading.

## 7. Images through Zellij, and the kitty id

- Today: margin's image block calls `kitty_place` and `kitty_delete` itself (`app.rs`
  `sync_images`) with `Image::id`, the content's hash, as the kitty id. Plots go through
  `image::Layer`, which keeps an id per key, replaces in place and moves with a short placement.
- Likely fault under Zellij (inferred, not reproduced): one picture in two slots or at two sizes
  shares or churns an id, and a delete by id removes both.
- Direction: reproduce with `tools/shot --zellij`, then move the image block onto `Layer` through
  `run::Frame::pictures`. Size M.
