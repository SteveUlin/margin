# Candidates from another margin user, surveyed 2026-12-16

Seven requests from a second margin user, read against the code on 2026-12-16 (a survey: nothing
still listed here is built). Why this file: a direction that lives only in a chat is one the next session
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

Build order by value for cost: 2. (Items 1, a badge registry per project, 3, the diagram width
cap, 4, `margin tab-name`, 5, `apply --as --replace`, 6, the action lists read together, and 7,
images through Zellij, landed 2026-12-17 and left this file; the numbers are the survey's and
stay.)

## 2. A two-column layout block

- Today (`doc.rs` `SCHEMA`): sections stack; `tabs` holds sections; no side-by-side columns and
  no grid. Section variants (card, quiet, emphasis), the first half of this item, landed
  2026-12-17 and left this file.
- Direction (approved by sulin 2026-12-16): a two-column layout block as its own piece of work,
  size L (focus, scroll and the narrow fallback all change), with gallery pictures. It awaits a
  design pass before anyone builds it: the scene's list is one row per item (`scene.rs` flatten
  and the `drawn` loop), so two children side by side need a composite item, and where that
  touches scrolling and selection is the open part. The handoff of 2026-12-17 (task 3c) holds
  the constraints a planner fixed: a `columns` kind of exactly two sections, each drawn at half
  width through `components::draw`, stacked below a width threshold (start at 80 cells), focus in
  document order.
