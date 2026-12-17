# Handoff: the task list for the building coordinator, written 2026-12-17

Why this file: sulin, 2026-12-17 about 09:50 PST: "ima run out of fable before quota for the
week, we should get a fable agent to lay out a list of tasks we can hand off to an opus
coordinator. Then We will have fable agent review the impl next week". A planning session read
the code and wrote this; you build it; a review session reads your result next week against the
checklists at the end. Delete this file in the last change of a later stretch, once the review
is done; until then keep it, and tick what you finished in "Status" at the bottom.

Written against main-line tip `sqopmvpurlrs` (commit `f7bd4897f174`, "gallery: approve 3 board
pictures an independent reviewer read"). This file is change `vplrwqll`, its child. Every claim
below is marked *read* (the planner read the named symbol), *ran* (ran it on 2026-12-17) or
*inferred* (reasoned, not checked: confirm before relying on it).

## How to run

You are a coordinator: you delegate building and reviewing to subagents, keep your own context
for decisions, and write one final report. Nothing here waits for sulin's answer.

1. **Read `CLAUDE.md` first, whole.** Its rules win over this file where they conflict; note
   any conflict in your report. It is stale in four places (task 5 lists them).
2. **`jj`, never `git`.** Commit descriptions: an imperative short summary with no
   conventional-commit prefix, a body saying what changed and why and which pictures a reviewer
   approved, and the last line `Co-Authored-By: Claude <model name> <noreply@anthropic.com>`
   with your own model's name.
3. **Never push, never move the `main` bookmark.** `jj git push` is denied by sulin's settings;
   do not attempt it or any substitute. He pushes himself.
4. **Never rewrite `sqopmvpurlrs` or anything beneath it** (no rebase, squash or edit of it or
   its ancestors). Build on top.
5. **A refused permission blocks that one action and is never routed around**: not by another
   tool, a script, a wrapper, copying files by hand, or a subagent. Do the rest, and put the
   exact command and the refusal's text in the report.
6. **At most three subagents at once**, builders and reviewers together.
7. **Each builder works in its own jj workspace**: `jj workspace add ../margin-<name>` from the
   tip; when its change is on the main line, `jj workspace forget margin-<name>` and delete
   the directory. The workspaces `default` (`../margin`), `margin-input`, `margin-pixelplots`,
   `margin-runloop` and `margin-timeline` belong to earlier work: never modify or forget them.
8. **Subagents start with no context.** Brief each one completely (paste the task's section
   from this file, the rules it needs from this list, and the path of `CLAUDE.md`). Ask for a
   short report with claims marked ran / read / inferred. Read reports, not transcripts.
9. **The spec comes first** (`CLAUDE.md`, "Definition of done"): the failing test is written
   and seen to fail before the code that passes it.
10. **Pictures: the author never approves its own.** A builder reads its pictures and fixes
    what it sees; then a reviewer subagent that did not write the change reads them against
    `tools/gallery_notes.txt` and runs `tools/gallery --bless NAME...` (or, for the sheet,
    plots and monitor goldens, the `tools/shot ... --compare GOLDEN --bless` line from
    `CLAUDE.md`). Do not tell the reviewer why the pictures are right. sulin does not approve
    pictures (his words, 2026-12-17: "why do i need to approve pictures?").
11. **One gallery run at a time on the machine.** A run holds `/tmp/margin-gallery.lock`; a
    second waits. Wait; never bypass the lock. Schedule builders so that they do not all
    reach their gallery run together.
12. **The gate after every landed change:** `tools/check --shots` passes on the main line, or
    the change is fixed or backed out before the next one lands. A change that can move a
    picture also runs `tools/check --gallery`.
13. **The no-ack rule** (sulin, 2026-12-16): "i shouldn't need to ack them to be built though,
    if left with no feedback the agent should pick a direction and report the choice". A design
    fork is chosen, built and reported in one line (what, the alternative, why). Each task
    below already names the choice to make at the forks the planner could foresee: take it
    unless the code proves it wrong, and say so if you depart. A real fork of taste also
    becomes a question in `tools/gallery_questions.toml` with your default marked `applied`
    (open now: Q3 and Q7; the page shows at most 8). Only a real blocker stops work: something
    irreversible, something outward-facing, a refused permission, or work outside this list.
14. **Do not:** touch the installed margin binary; do anything on the machine "gus"; touch
    `~/.config/claude-term/`; edit anything under `~/hearth` except what
    `tools/gallery --publish ~/hearth/design/lab/vellum` writes; change Claude settings or
    permissions; restart any luna service. A 3D print may be running on luna: run heavy
    builds under `nice`.
15. **User-visible changes need their line in the docs** in the same change, because a second
    person uses margin and sees behaviour move: the block's entry in `doc.rs` `SCHEMA` (which
    `margin schema` and `margin help` print), the matching `skill/topics/*.md`, and
    `README.md` where it describes the thing.

### Usage guards

Read `jq '.limits' ~/hearth/data/hub/usage.json` before each new wave of subagents.

- **The week.** sulin, 2026-12-17 about 09:55 PST: "We can use up to 80% of total all model
  limits". Stop for good when `seven_day.used_pct` reaches 80. Start no new item past 76, so
  that what is in flight can finish and the wrap-up (gates, reviewer approvals, republish,
  report) fits under 80. It read 54 at 09:40 PST on 2026-12-17; the week resets 2026-12-18
  19:00 PST.
- **The five-hour window.** Pause when `five_hour.used_pct` passes about 75, with a precise
  resume point in your report. Do not sleep-wait for a reset.
- **A stale or unreadable usage file** (`feed.stale` true, or no file) is a reason to wrap up.

### Done means

- Every landed change is complete: code, tests, docs, pictures. No half-built feature on the
  main line. An item that proves bigger is cut to a complete smaller piece (each task says
  where to cut) or left unstarted with one paragraph in `tools/candidates.md` on what was
  learned.
- `tools/check --shots` and `tools/check --gallery` both pass at the tip; paste both tails.
- Every new or changed picture is approved by a non-author reviewer, or listed with its reason.
- The lab page is republished (`tools/gallery --publish ~/hearth/design/lab/vellum`) and
  <https://luna.taildf80fc.ts.net:8444/lab/vellum/> answers HTTP 200.
- No workspace of yours remains (`jj workspace list` shows the six that were there).
- Reserve budget for all of this.

### Final report (under 350 words; it is relayed to sulin's phone)

1. Why you stopped, with the usage figures you read.
2. What landed, one plain line per change about what a user sees, by task number; each fork
   you decided, one line.
3. The new tip (jj change id and commit id), both gate results, and the two push commands
   with that tip: `jj bookmark move main --to <tip>` then `jj git push --bookmark main`
   (runnable from `~/margin` or `~/margin-gallery`). Say whether `sqopmvpurlrs` is an ancestor
   of the tip (it must be: `jj log -r 'sqopmvpurlrs & ::<tip>'` prints it).
4. Pictures: approved count; unapproved ones with reasons.
5. Anything a permission check refused: the exact command and the refusal's text.
6. What is left, in order, and anything sulin should look at before pushing.

## Traps earlier stretches fell into

- **`SYMBOL_SPACE` shrinks a symbol; it does not enlarge it.** (`widgets.rs`, the constant and
  `symbol_guard`; *read*.) Ghostty draws a Nerd Font icon at full two-cell size when a plain
  blank follows it and holds it to one cell when a no-break space follows. An earlier handoff
  said the opposite. To make a mark read larger, give it a real blank after it.
- **A builder's attempt to bless its own goldens was refused by the session's permission
  check**, and the coordinator rightly did not work around it. Blessing is a reviewer's act.
  If a non-author reviewer's bless is refused too, stop that item and report (rule 5).
- **`cargo run -p margin` refuses the real store.** `.cargo/config.toml` sets
  `MARGIN_TEST_GUARD=1` for everything cargo starts. Tests and shots use a private
  `MARGIN_HOME`; running a dev build on the real store on purpose needs
  `MARGIN_TEST_GUARD=off`, and nothing in this list needs that.
- **Shift-Enter on luna's Ghostty is Alt-Enter.** The config binds
  `shift+enter=text:\x1b\r` (`controls.rs`, `EnterKey` docs; `README.md`), so in a shot
  `--do key:shift+enter` submits a text area. Do not "fix" that.
- **A shot needs the `MARGIN_HOME` its board was made in**, and `MARGIN_MOTION=off` for a
  still. `tools/shot` gives a command without one a private store.
- **vellum's sources never say the consumer's name** (`CLAUDE.md`, third rule; the test
  `consumer::tests::no_core_file_names_the_adapter` fails on it).
- **No `python3` on PATH outside the dev shell.** Run scripts as `nix develop -c ...` or
  through `tools/*`, which enter the shell themselves.
- **Board pictures are whole panes at a pinned clock** (`tools/gallery.py`, `board_entries`,
  `shoot_board`): fixtures in `tests/shot/boards/*.json`, written at `BOARD_T0`, drawn at
  `BOARD_T1` with `margin view`, 104 cells (wide) and 46 (narrow). The first block has the
  focus, so it draws "in full" (`components::in_full`): wrapped, not cut.
- **A golden that moves must be named in the change's description** with why.

## The tasks, in order

Sizes: small is under about 80 changed lines, medium a few hundred with new tests, large more
than one module's behaviour. Tasks 2a to 2d and 6 are independent of each other and of task 3,
so they can run side by side (three at a time); the gallery runs must still queue.

### 1. Land the timeline fix `zuxvrkrm` (small; the code is done)

**Goal.** The change "Draw a short span that shares its cell with the end or the start of a
bar" joins the main line with its two monitor goldens approved by a reviewer who did not write
it.

**State (ran 2026-12-17).** The planner rebased `zuxvrkrm` onto `sqopmvpurlrs` and resolved its
one conflict (two new tests added at the same place in `crates/vellum/src/timeline.rs`; both
kept). It is now commit `37c5a4f86f66`, a sibling of this file's change, off the main line.
With it applied, `tools/check --shots` ran: fmt, clippy, 814 tests, the sheet and the plots
all pass; `shot-monitor` and `shot-monitor-zellij` differ from their goldens by 351 px each,
in the researcher lane's row (cells col 32 to 68, row 21 bare and 22 under Zellij). That is the
intended change: the 24-second "notes" span after "read plot.rs" now shows.

**Steps.**
1. `jj rebase -r zuxvrkrm -A vplrwqll` (after this file's change; if other changes have
   landed, after the tip). No conflict is expected: it touches `timeline.rs` and
   `tools/gallery_notes.txt` only.
2. Build and shoot: `nice tools/check --shots`. Expect exactly the two monitor failures.
3. Start a reviewer subagent that did not write the change. Give it
   `target/check-shots/monitor.png`, `monitor.diff.png`, `monitor-zj.png`,
   `monitor-zj.diff.png`, the goldens `tests/shot/monitor.png` and `monitor-zellij.png`, and
   this sentence only: "the monitor example draws a timeline and meters at a fixed time at
   four widths; say whether every difference from the golden is a span that was missing and
   is now drawn, and nothing else moved". If it agrees, it blesses with the documented lines:
   ```sh
   tools/shot -o /tmp/monitor.png --size 100x36 --compare tests/shot/monitor.png --bless -- monitor --hold
   tools/shot -o /tmp/monitor-zj.png --size 104x42 --zellij --compare tests/shot/monitor-zellij.png --bless -- monitor --hold
   ```
4. `jj squash` the two goldens into `zuxvrkrm`; replace the description's last paragraph
   ("Shot goldens that move with it and are not blessed here...") with which goldens moved and
   that a reviewer approved them. Run `tools/check --shots`: all pass.
5. The gallery picture `timeline.Timeline.draw--max-lanes--natural` is `new` and belongs to
   this change: the same reviewer reads it in the next gallery run (task 2's) and blesses it.

**If the reviewer's bless is refused by a permission check:** stop. Move `zuxvrkrm` back off
the main line (`jj rebase -r zuxvrkrm -d sqopmvpurlrs`), and report the command and the
refusal's text. Try no other route.

**Acceptance.** `tools/check --shots` passes at the tip with `zuxvrkrm` an ancestor; the test
`a_short_span_in_the_cell_a_bar_ends_or_starts_in_is_still_drawn` and
`a_finished_run_too_narrow_for_ticks_names_its_start_and_its_length` both exist and pass.

### 2. The unapproved board pictures (four small changes, one concern each)

`tools/gallery --list new` (ran, from the last run's results) names eight:
`margin.board--plan--wide|narrow`, `--diff--wide|narrow`, `--mixed--wide|narrow`,
`--code--narrow`, and `timeline.Timeline.draw--max-lanes--natural` (task 1). The planner looked
at the four wide/narrow board pictures in `target/gallery/shots/` and confirms each defect
below (*read*, by eye). Fix the component, never the fixture. Each of 2a to 2d is one jj
change with its failing test first. After the four land, one gallery run, one reviewer for
all eight pictures; the reviewer's blessed goldens go in a change of their own described
"gallery: approve N board pictures an independent reviewer read" (the form the tip uses), or
squashed into the change that moved each.

Tests for a block's drawing: `components.rs` has test modules from line 3468 on with helpers
that draw one block to a `Grid`; the model to copy is
`a_code_block_is_colored_by_its_language_cut_or_wrapped`. Assert colours with
`Grid::to_styled_text` and `grid::assert_lines`, naming the colours.

**2a. plan: a done step's note has the same grey as its text.**
- Where (*read*): `components.rs`, `draw_kind`, arm `"todo"`. The text's ink is
  `base = if done or skipped { p.grey1 } else { p.fg }`; the note (`let aside = b.s("note")`)
  is always `Style::fg(p.grey1)`, on the text's last line or wrapped below. On a done or
  skipped step the two inks are equal, so "Reproduce the flaky upload on a slow link" runs
  into "fails 3 in 20" with only two blanks between.
- Decided: the note is one step dimmer than the text it follows. On a done or skipped step
  the note takes `p.grey0`; on every other step it stays `p.grey1`. Not italic (italics are
  the question's "why" and the tags). Why not brighten the done text instead: done steps are
  dim so that the open ones lead.
- Test first: a done todo with a note, drawn at 60 cells; `to_styled_text` shows the text in
  grey1 and the note in grey0; an open todo's note stays grey1. Also the wrapped-below path
  (a note too long for the row).
- Pictures that move: `margin.board--plan--wide` and `--narrow`. Correct: on s1 and s6 the
  note is visibly dimmer than the step text; s4's note ("waiting on a reply") unchanged.
- Check `scene.rs` test `a_long_step_wraps_and_its_note_drops_below` still passes.

**2b. diff: comment text on the strong tint reads at about 1.4:1, and the strong tint breaks
at every blank.**
- Where (*read*): `diffblock.rs`, `cells(src, roles, changed, ground, hl, cx)`. A character
  inside a changed span takes ground `hl` (the stronger tint), else `ground` (the line's
  tint). Its ink is `highlight::color(cx.p, role)`, and `Role::Comment` is `p.grey0`
  (`highlight.rs`), which is close to both tints. difftastic reports a changed run as one
  span per token and leaves the blanks between them out (see row `"r":5` in
  `tests/shot/boards/diff.json`: spans `[4,7] [8,12] [13,14] ...`), so the strong tint shows
  a notch of the weaker tint at each blank.
- Decided, two parts in one change:
  1. *Bridge the blanks.* Inside `cells`, a character that is whitespace and lies between two
     changed spans with only whitespace between them takes `hl` too. Leading and trailing
     whitespace of the line stays on `ground`. Why: a reader sees one changed run, as
     difftastic's own output shows it.
  2. *Lift the comment ink on a tint.* When the cell's ground is not the pane's ground
     (`cx.p.bg0`), a `Role::Comment` character takes `p.grey2` in place of `p.grey0`. Why
     grey2 and not fg: a comment must still read as dimmer than code on the same line. Add a
     small `fn contrast(a: Rgb, b: Rgb) -> f32` (WCAG relative luminance) in the test module
     and assert the comment ink is at least 3.0:1 on all four tints (removed, added, and the
     strong tint of each); if grey2 does not reach 3.0 on some tint, use `p.fg` blended half
     way to the ground for that case and say so in the description.
- Test first: (1) a row with spans `[4,7]` and `[8,12]` over `"    let secs = 1"`: cells 4
  to 11 all carry `hl`, cells 0 to 3 carry `ground`; (2) the contrast assertion above;
  (3) the existing `a_canned_difft_result_becomes_rows_and_draws_unified_then_side_by_side`
  asserts "the comment is dim" on an unchanged line (`p.grey0` on `p.bg0`): keep that true.
- Pictures that move: `margin.board--diff--wide|narrow`. Correct: on lines 3 the comment is
  readable at arm's length on both the red and the green side; on the right side's lines 4,
  5, 6 the bright green runs are continuous between changed tokens, with no dark notches;
  unchanged lines look as before.
- Leave alone: the focused wrap in `fit` (`cells.chunks(maxw)`) cuts mid-token like 2d; fix
  it here only if 2d's helper drops in cleanly, otherwise note it for later.

**2c. mixed: three defects in one board, three small changes (or one change if you prefer;
say which).**
- *Timers read value first, and their labels are ragged.* Where (*read*): `draw_kind`, arm
  `"timer"`: clock icon at `ind`, `parts::clock_text(secs)` after it, then the label two
  cells later in grey1, so "2:23:00  freeze lifts in" and "47:00  soak running for" start
  their labels at different columns and the label reads after the number it explains.
  Decided: a timer row lays out as the status row above it does (arm `"status"`): the icon
  at `ind`, the label at `ind + TX` in `p.grey2`, the value at the status row's result
  column, `rx = ind + TX + cmdw + 2` with `cmdw = (w / 2).saturating_sub(ind + TX)`; when
  the label is wider than `cmdw`, the value follows the label after two blanks (as status
  does with `cmd_w`). A timer with no label keeps today's layout (icon, value). Over-time
  keeps red and bold on the value. Share the column computation with `"status"` in one small
  function so the two cannot drift. Alternative not taken: right-aligning values at the
  pane's edge (it parts a label from its value by a screen's width at 104 cells).
  Test first: two timers with labels of different lengths at 80 cells: both values start at
  the same x, equal to a sibling status row's result x.
- *The Notes box has no blank row above it.* Where (*read*): `scene.rs` near line 1171 sets
  `_gap` on a bordered section only when it follows the end of an open box
  (`after_open_box`); `components.rs` `section_head` draws `top = _gap` blank rows. So a box
  that follows plain rows (the "d1" decided row) starts flush under them. Decided: an open
  bordered section gets the gap whenever anything is drawn above it in the list, except
  directly under its parent section's header row and except when the item above is a folded
  box (folded boxes stack tight, and an open one after a folded one already reads apart
  because the folded one ends in its own border: keep today's behaviour there, which the
  test `open_boxes_stand_a_row_apart_and_folded_ones_stack_tight` pins). The first item of
  the board gets none. Test first, in `scene.rs` beside that test: a todo row then an open
  bordered section: one blank row between; a folded bordered section after a row: none.
  Read `a_focused_header_leaves_the_gap_above_it_unlit` for how the gap interacts with the
  focus tint (`Drawn::lead`).
- *The sparkline sits two cells right of the result column.* Where (*read*): arm
  `"status"`: `ex` starts at `rx` and the sparkline is drawn at `ex + 2`, which is right
  when a result text precedes it and two cells off when `result` is empty ("soak test" in
  the fixture). Decided: with an empty result the sparkline starts at `rx`. Test first: a
  running status with `spark` and no `result`: the first sparkline cell is at `rx`; with a
  result, two cells after it (unchanged).
- Pictures that move: `margin.board--mixed--wide|narrow`. Correct: in "Now", "412 passed",
  the sparkline's left edge, "exit 2", "2:23:00" and "47:00" share one left edge, and the two
  timer labels share the status texts' left edge; one blank row above the Notes box's top
  border; nothing else moved. `tools/gallery_notes.txt` line for `mixed` describes the timers
  ("one counting down 2:23:00..."): reword it if the order of label and value it states
  changes. Also reshoot the looks that show timers or status rows, if any of
  `tests/shot/patterns/*.sh` do (they are looks, not goldens: regenerate and commit).

**2d. code--narrow: a focused code block wraps in the middle of a token.**
- Where (*read*): `components.rs`, arm `"code"`: `let cut = if full { hard_wrap(l, room) }
  else { vec![truncate(l, room)] }`; `hard_wrap` (same file, its only caller) breaks at the
  cell limit, giving "c / apped", "- / >", "unwr / ap_or" in the picture. Each drawn row
  carries `(text, line index, chars before it)` and the highlighter's roles are looked up by
  that character offset, so the rows of a line must be an exact partition of its characters:
  no character dropped, none added.
- Decided: replace `hard_wrap` with `code_wrap(s, max) -> Vec<String>` that breaks at the
  last boundary that fits: after a run of whitespace, or between a punctuation character and
  an identifier character (after `(`, `,`, `.`, `:`; before `-` of `->`), never inside a run
  of alphanumerics or `_`, and never between the two characters of `->`, `::`, `=>`, `==`.
  A token longer than the row falls back to the hard cut. Whitespace at a break stays at the
  end of the row before it (the partition rule). Continuation rows keep the dotted gutter
  `┊`. Not decided here, so do not add: a hanging indent for continuation rows (it would
  change the partition and the offsets; leave it).
- Test first: `code_wrap` unit cases: (`"pub fn backoff(n: u32, max: Duration) -> Duration {"`,
  38) breaks before `->`, not inside it; a 60-character identifier at 20 hard-cuts; the
  concatenation of the rows equals the input for a seeded fuzz of random ASCII and wide
  characters, and no row is wider than `max` (measure with `text::width`). Then the block
  test `the_focus_shows_a_target_and_wraps_code` and
  `a_code_block_is_colored_by_its_language_cut_or_wrapped` updated for the new breaks, with
  colours still right on the continuation rows.
- Pictures that move: `margin.board--code--narrow` (and `--wide` only if a line wrapped
  there; it is approved, so a move needs the reviewer). Correct: no row ends inside a word or
  inside `->`; every continuation row has the dotted gutter; colours continue across a break.

**Acceptance for task 2.** `tools/gallery --list new` prints nothing; `tools/check --gallery`
reports 0 changed and 0 new.

### 3. Candidates 7, 1, 2 from `tools/candidates.md`, in that order

Delete an item from `tools/candidates.md` in the change that lands it, as the file asks.

**3a. Candidate 7: the image block goes through the run loop's picture layer (medium).**
- Goal: a board's `image` block is kept on the terminal by `vellum::image::Layer`, as plots
  are, so that two image blocks never share or churn a kitty id, and an image scrolled half
  out of view shows its visible part.
- Where (*read*):
  - `components.rs` `draw_image`: with `cx.kitty` it pushes `(id, x, y, cols, rows)` into
    `Drawn::images` and leaves the cells blank; without kitty it draws `image::halfblocks`.
  - `scene.rs`: the `Frame` has `images: Vec<Placement>` and `pictures: Vec<Shown>`. Near
    line 1766 an image placement is added only when the whole image is inside the view;
    right below, a plot's `Drawn::picture` becomes
    `picture.shown_through(id, rx, sy, window)`, cut by the window.
  - `app.rs`: `ImgSync` (debounce: a placement that moved is deleted at once and sent again
    after `IMG_SETTLE` = 0.15 s), `sync_images` (sends `kitty_place` with `Image::id`, the
    content hash, or the id of the copy fitted to the slot, kept in `self.fitted`),
    `take_down`, the "loading image" placeholder, the test
    `moving_image_waits_then_sends_once`.
  - `vellum/src/image.rs`: `Picture { image: Rc<Image>, rect, clip, ground }`, `Shown`,
    `Placed`, `Layer::sync` (one id per key from 2^31 up, replaces pixels in place under the
    same id, moves with a placement alone, deletes what a frame no longer shows, re-sends
    after a repaint).
- The fault (*inferred* by the survey, not reproduced): the same file in two image blocks,
  or one block at two sizes during a reflow, shares or churns an id, and a delete by id
  removes both.
- Steps, in order:
  1. *Reproduce first.* A fixture board with the same PNG in two `image` blocks (use
     `assets/` or the demo's `graph.png`; see `demo.rs` line 107 for an image block), shot
     with `tools/shot --zellij` and bare, with `--do key:` steps that fold one block: does
     the other image vanish? Record what you saw in the change description either way. If
     it does not reproduce, the migration still goes ahead (the direction is decided: one
     mechanism for pictures), and the description says "not reproduced".
  2. *Spec:* a `run::Loop` test or an `app.rs` test beside `moving_image_waits_then_sends_once`:
     two image blocks with the same content; removing one block's placement emits a delete
     for one id and the other stays placed (parse the output with the oracle's `Vt`, which
     must already know the kitty sequences `Layer` sends, since plots use them).
  3. *Migrate:* `draw_image` returns a `Picture` in `Drawn::picture` (the image fitted to
     the slot's pixel size as `sync_images` fits it today: keep the per-slot cache, now
     holding `Rc<Image>`), `rect` the slot, `clip` the grid's area, `ground` `p.bg0`; it
     leaves the cells under it blank on the ground. The scene's existing `d.picture` path
     then places it, keyed by the block's id. Remove `Drawn::images`, `Frame::images`,
     `Placement`, `ImgSync`, `sync_images`' placement half, `take_down` and the `fitted`
     id lookups once nothing reads them.
  4. *Keep the debounce's purpose.* `ImgSync` exists because re-sending a bitmap on every
     frame of a scroll froze the pane under Zellij (its doc comment). `Layer::show` already
     sends pixels once per key and moves with a placement alone, so a scroll costs one
     short sequence per frame. Confirm under `tools/shot --zellij` with a scroll
     (`--do scroll:...`) that the pane stays responsive and the image ends in the right
     place; if moving placements under Zellij is slow or leaves trails, keep a settle delay
     by holding the picture out of `pictures` (drawing the placeholder) until its place has
     been still for `IMG_SETTLE`, and say so.
  5. The placeholder ("loading image" with a spinner) only made sense while a send was
     held back: drop it unless step 4 keeps the delay.
- Forks: key by block id (chosen: two blocks are two pictures even with equal bytes) versus
  by content hash (the bug's likely cause). Partial visibility: show the visible part
  (chosen: `Layer` supports a source rectangle, *read* in its doc comment) versus hiding
  until whole (today).
- Pictures: no gallery entry draws a board image today. Add a fixture board
  `tests/shot/boards/image.json` only if the picture is exact across runs under both hosts
  (the gallery notes say plots' pictures are); it needs its line under `[margin::board]` in
  `tools/gallery_notes.txt`. `tests/shot/demo-zellij.png` is a look that shows the demo's
  image: reshoot and commit it.
- Acceptance: the spec in step 2 passes; a `--zellij` shot of the two-image fixture after
  folding one block shows the other still drawn; `grep -n 'kitty_place\|kitty_delete'
  crates/margin/src` finds no caller left outside tests; gates pass.
- Cut line: if the scene cannot carry more than one picture per block or the fitted-image
  cache fights `Rc<Image>`, stop after steps 1 and 2 land as a failing-then-fixed id bug
  (give each block's placement its own id) and leave the migration as a note in
  `tools/candidates.md`.

**3b. Candidate 1: a per-project registry gives each name a unique badge (medium).**
- Goal: no two names in a project share a badge (glyph and colour), and every pane of the
  project shows the same badge for a name.
- Where (*read*): `vellum/src/widgets.rs` `Theme::badge(name)` hashes the lowercased name
  into one of `who_glyphs` (12) and one of `who_colors` (12) independently, then applies a
  `who_names` override half by half; `who_pieces(th, name)` builds a cell from it; the test
  `badges_are_stable_distinct_and_overridable` asks for 11 distinct of 12 names. margin
  calls it at `components.rs` in `inline_toks` (an `@[name]` mention), `draw_row` (a row's
  `who`), and `cell_natural`/`cell_pieces` for `ColKind::Who`; `theme.rs` `build(c, p)`
  makes the `Theme` from the config and `current()`/`set` hold it per thread. The store
  (`store.rs` header comment) is `$MARGIN_HOME/<project>/` with registries
  `handlers.json owners.json data.json`, every write under `Store::lock()` (flock on
  `.lock`), written to a temp file and renamed.
- Decided (sulin approved the registry on 2026-12-16; the mechanics are the planner's):
  1. *vellum:* `Theme` gains `who_assigned: HashMap<String, Mark>` (lowercased name to its
     badge). `badge()` order: start from the assigned mark when the name has one, else the
     hash; then apply the `who_names` override half by half, as today. Add
     `Theme::badge_for_slot(k: usize) -> Option<Mark>`: slot `k` is glyph `k % G` and colour
     `(k + k / G) % C` for `G` glyphs and `C` colours, `None` once `k >= G * C` (with 12 and
     12 the first 144 slots are 144 different pairs, and any 12 consecutive slots differ in
     both glyph and colour). vellum knows nothing of files.
  2. *margin:* a registry file `$MARGIN_HOME/<project>/who.json`: `{"names": ["ada",
     "grace", ...]}`, lowercased and trimmed, in order of first sight; a name's slot is its
     index. `store.rs` gets `who_register(&self, names: &[String]) -> Vec<String>`: under
     `Store::lock()`, read the file, append the names it lacks in the order given, write it
     (temp and rename) only if it grew, return the full list.
  3. *When names are registered:* when a pane or `margin render` loads or reloads a doc (the
     place in `scene.rs` that "load or reload images whose source changed", near line 705,
     marks the moment), collect the doc's names in document order with a new
     `who::names_in(doc) -> Vec<String>`: every `@[name]` and `@name` mention the markup
     parser finds in text fields (reuse `components::markup` / `inline_toks`; do not write a
     second parser), every cell of a table column whose kind is `who`, every row's `who`.
     Call `who_register`, then put `who_assigned` (name to `badge_for_slot(index)`) into the
     current theme. Drawing never writes a file.
  4. A name beyond slot 143, or one `names_in` missed, falls back to the hash: stable, and
     possibly colliding. A config override (`who_names`) still wins.
- Forks: registering at doc load by scanning (chosen: no file write during a frame, no
  redraw, deterministic order) versus recording misses during the draw and redrawing (finds
  every call site by construction, at the cost of a flicker and interior state in the
  theme). Registry per project (chosen, the approved direction) versus global.
- Tests first: (vellum) `badge_for_slot` gives 144 distinct pairs and `None` at 144; an
  assigned name returns its mark; an override still wins half by half; an unassigned name
  equals today's hash result (so vellum's own gallery pictures do not move). (margin) two
  stores' worth: `who_register` keeps first-sight order, is idempotent, and two threads
  registering different names both end up in the file (the lock); `names_in` finds a
  mention, a who cell and a row's who in document order; a completeness test: after
  registering `names_in(doc)` for each fixture in `tests/shot/boards/` and
  `tests/shot/patterns/*.json` and the demo, drawing the doc asks `badge()` for no name
  outside the registry (count fallbacks with a test-only counter in `theme.rs`, not in
  vellum).
- Pictures that move: every board picture with a badge: `margin.board--table--wide|narrow`
  (approved goldens: the reviewer must re-approve) and the looks made from
  `tests/shot/patterns/` `pr-review.json`, `prstatus-table.json`, `pr-table.json`,
  `select.json`, `status.json` (regenerate with the `.sh` beside them and commit). Correct:
  within one picture no two different names share both glyph and colour, and the first
  names in reading order carry slots 0, 1, 2. vellum's own pictures (`widgets::who_pieces`
  and tables in `gallery.rs`) must not move: if they do, the fallback changed, which is a
  bug.
- Docs: `skill/topics/config.md` (where `who` overrides are described), `README.md` if it
  describes badges, the store layout comment at the top of `store.rs`, and `margin doctor`
  if it lists the store's files (`doctor.rs`).
- Acceptance: the tests above; gates pass; `who.json` appears in a shot's private store and
  never in the real one during tests (the guard test `tests/guard.rs` still passes).
- Cut line: if wiring the registry into every place a theme is built proves large, land
  parts 1 and 2 plus registration in the pane only, and say `margin render` still hashes.

**3c. Candidate 2: section variants, then a two-column block (variants: small to medium;
columns: large, only if variants landed and budget remains).**
- Where (*read*): `doc.rs` `SCHEMA`, `Kind { name: "section", ... }` with fields `title`,
  `note`, `summary`, `folded`, `border`, `tone`, `count`, `prose`; `TONES` in the same
  file. Drawing: `components.rs` arm `"section"` (the plain header: fold mark, bold title in
  the tone or green, a count tag, the note at the right), `section_head` and `section_look`
  (the bordered header through `vellum::parts::section_row` and `parts::Section`),
  `section_ring` (purple with the focus, else `p.bg3`), `section_box`. The box's sides and
  bottom are the scene's rows (`scene.rs`, `box_place`, `Kind::BoxEnd`).
- Variants, decided: one new field on `section`, `("variant", Ty::Enum(&["card", "quiet",
  "emphasis"]), ...)`.
  - `card`: exactly today's `border: true`. `border` keeps working and means the same;
    `variant` wins when both are set. No drawing change.
  - `quiet`: the plain header, lowered: the title in `p.grey2` and not bold, the fold mark
    in `p.grey1`, no count tag, no blank row above it, the note as today. For groups a
    reader should be able to skip (logs, references, done work). `tone` is ignored.
  - `emphasis`: a card whose resting ring and title take the section's tone (default
    `p.yellow` when no tone is set) in place of `p.bg3` and green; with the focus the ring is
    purple as on every card. Folded, it keeps the toned ring, so an important folded box
    still stands out in a stack.
  Wherever the code asks `b.flag("border")` (grep it across `components.rs` and `scene.rs`;
  the scene's box logic and `_gap` use it), route through one new function, for example
  `components::boxed(b) -> bool` (border true, or variant card or emphasis), so the box
  logic cannot miss a variant.
- Tests first: schema accepts the three values and rejects a fourth (see the existing
  schema tests in `doc.rs` from line 1286); `variant: "card"` draws cell for cell what
  `border: true` draws; a quiet header's styled snapshot (grey2, not bold, no tag, no lead
  row); an emphasis box's ring colour at rest, focused and folded; `boxed()` used by the
  scene (an emphasis section gets its sides and bottom border: a `scene.rs` test beside
  `a_bordered_section_is_a_box_and_folds_to_its_two_borders`).
- Pictures: add one fixture board `tests/shot/boards/sections.json` with a plain section, a
  quiet one, a card, an emphasis one (open) and an emphasis one folded, each with two or
  three rows, and its line under `[margin::board]` in `tools/gallery_notes.txt` saying what
  each must look like. Two new pictures (wide, narrow) for the reviewer. Correct: the four
  looks are told apart at a glance without reading titles; quiet recedes; emphasis is the
  first thing the eye lands on; nothing is unpainted at 46 cells.
- Docs: the `SCHEMA` line, `skill/topics/dashboards.md` (it describes bordered sections
  near line 439), `README.md` if it lists section fields, and one example in
  `skill/examples/` if sections are shown there.
- Add a question to `tools/gallery_questions.toml` only if you had to choose between two
  looks for `emphasis` that reasonable people would split on; apply your default.
- Two-column block: **needs a design pass before building; do not start it in this
  stretch** unless everything above it and in "then, if budget remains" items A and C is
  done. If you do start, the constraints the planner can fix now: a new kind `columns` whose
  children are exactly two sections; each child draws at half width through the same
  `components::draw`; below a width threshold (decide; start at 80 cells) the children
  stack, which is the whole narrow fallback; focus moves through the left column's rows then
  the right's (document order), so no new navigation keys; the scene's list is one row per
  item today (`scene.rs` flatten and `drawn` loop), so two children side by side need a
  composite item kind, and that is the large part. Stop and write what you learned in
  `tools/candidates.md` if the composite item touches scrolling or selection in more than
  the draw loop.

### 4. margin's fmt and clippy debt (fmt: mechanical, large diff; clippy: medium)

- State (*ran* 2026-12-17): `cargo fmt -p margin --check` reports 814 hunks. `tools/check`
  runs fmt and clippy on vellum only and says why in its header comment; 61 clippy warnings
  on margin were counted on 2026-12-15 (*read*, not re-run).
- The conflict worry is moot (*ran*): the `margin-timeline` workspace sits on change
  `lqwkmsxp` ("Add providers/timeline..."), and `lqwkmsxp` is an ancestor of the tip
  (`jj log -r 'lqwkmsxp & ::sqopmvpurlrs'` prints it). Its working copy may still hold
  uncommitted files: do not look into or touch that workspace.
- **Do this last among the code tasks**, when no builder workspace is open: a reformat of
  every margin file conflicts with any unlanded margin change.
- Steps, three changes:
  1. `cargo fmt -p margin` alone, described as a mechanical reformat to `rustfmt.toml` with
     nothing else in it (`CLAUDE.md`: a mechanical change is a change of its own). Verify
     nothing but whitespace and line breaks moved: the tests pass and `tools/check
     --gallery` reports 0 changed.
  2. Clippy: `cargo clippy -p margin --all-targets -- -D warnings` clean. Fix what is a real
     improvement; an `allow` carries its reason beside it (the rule vellum follows). Do not
     restructure functions to satisfy `too_many_arguments` here: allow it per function with
     the reason "waits on the pen migration" (item C below).
  3. Widen the gate: in `tools/check`, the fmt and clippy steps cover the workspace (`cargo
     fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`), the fix
     hints and the header comment updated, and `CLAUDE.md`'s "Not gated" bullet replaced by
     one sentence saying both crates are gated since this date. That `CLAUDE.md` edit states
     a fact the change makes true, so it belongs in this change, not in task 5's.
- Acceptance: `tools/check` passes and its fmt and clippy lines now cover margin.
- Cut line: if clippy's fixes run past about 300 changed lines, land step 1, land the
  safe subset of step 2, leave the gate vellum-only, and report the count that remains.

### 5. Stale facts in `CLAUDE.md`, as one droppable change at the very end

One change, described "CLAUDE.md: correct stale facts about the gallery, the ignored specs
and clocks", touching nothing but these facts: no new rule, no changed rule. sulin may drop
it. If the edit is refused by a permission check, list the corrections in the report instead.
Check each against the tree at that moment (later tasks may move the numbers):

1. "The gate" section, gallery bullet: "21 shots and 495 pictures in about 40 s". The last
   run counted 655 pictures (647 match, 8 new, per the previous coordinator; re-read the
   summary line of your own final `tools/check --gallery` and write that number and date).
2. "What it does not show": "margin's board components are not in it ... They join when
   margin has a clock it can be handed." They are in it: `tools/gallery.py` `board_entries`
   shoots every fixture in `tests/shot/boards/` at a pinned clock as `margin.board--<name>--
   wide|narrow` (*read*). Say that, and how to add one (a JSON file there plus its line in
   `tools/gallery_notes.txt`).
3. "Not held to the conventions yet": "Two ignored specs in `controls.rs` predate the
   questions file". No `#[ignore]` remains in `controls.rs` (*ran*: `grep -rn '#\[ignore'
   crates` finds one open-question spec, in `vellum/src/plot/pixels.rs`, and a plain one in
   `margin/src/claude/agents.rs`); Q1 and Q2 are answered and the specs are ordinary tests
   (for example `enter_in_a_forms_field_moves_to_the_next_and_only_the_button_sends`).
   Remove the bullet or restate it as done.
4. "What the harness does not show", last bullet: "Anything that shows a clock ... a golden
   needs a fixture without one." Boards now draw at a pinned clock (the same mechanism as
   item 2), so a clock no longer blocks a golden; say which variable or flag pins it (read
   `board_env` in `tools/gallery.py`).
5. Also in "Seeing what vellum draws": `demo-zellij.png` is called "a look, not a golden: it
   shows a clock". Still a look; reword only if item 4 makes the reason false.

### 6. The flaky test in `crates/margin/tests/contract.rs` (small; one builder, bounded)

- The test: `a_view_event_reaches_only_a_handler_that_names_it_and_starts_no_daemon_otherwise`.
  It failed once and passed on rerun in two agents' gate runs; nobody recorded which
  assertion failed.
- What it does (*read*): `handler add approve --on reviews.approve --on '*.*'`, then
  `t.stop_daemon()`, three passive `emit`s, a 400 ms sleep, then `assert!(!t.daemon_running())`.
  Later the same pattern after `handler add more`.
- Leading hypothesis (*inferred*): `Tmp::stop_daemon` polls `margin daemon status --json`
  and returns as soon as `running` is not true. If `handler add` has spawned a daemon that
  has not yet taken its lock, the first poll already reads "not running", `stop_daemon`
  returns at once, the daemon finishes starting a moment later, and the assertion 400 ms on
  sees a running daemon that no passive event started. Its own comment covers "may not have
  written its pid yet" but not "has not taken the lock yet". Second hypothesis: a daemon
  killed by `stop_daemon` still holds `daemon.lock` when the `reviews.detail` emit tries to
  start a new one (`daemon::ensure`, `try_lock`), so no daemon comes up and
  `wait_for("the handler to answer")` times out after 15 s.
- Steps: (1) find which commands start the daemon (`daemon::ensure` callers in `main.rs` and
  `handler.rs`) and whether `handler add` is one; (2) reproduce: run the one test in a loop
  under load, for example 200 runs with `nice` while `stress`-like load runs (a parallel
  `cargo test -p vellum` loop is enough), capturing the failing assertion's message;
  (3) fix the cause. If the first hypothesis holds, the fix belongs in the test helper:
  `stop_daemon` must wait until no daemon is running *and none is starting*. Prefer a fact
  the binary can state over a sleep: for example have `daemon status --json` report
  `starting: true` while a spawn is in flight if `ensure` leaves a trace of one (a pid file
  written by the parent before the child takes the lock), or have the test read the spawn's
  outcome from `handler add`'s own output. If the binary has a real race (second
  hypothesis), fix `ensure` to wait for a dying daemon's lock for a bounded time, with a
  unit test in `daemon.rs`.
- Rules: do not mark it ignored; do not lengthen a sleep as the fix (it hides the race on a
  loaded machine and the gallery loads the machine). If the cause is not found in one
  builder's run, add nothing to the code and put what was learned (the failing assertion's
  text, the reproduction rate, what was ruled out) in the report and in a comment above the
  test, marked with the date and "ran".
- Acceptance: 200 consecutive passes under load, stated with the command used.

## Then, if budget remains (in order)

**A. `expires` on a block, for the status-page pattern (medium).** sulin's usage pattern: a
status page for the person managing the AI that "aggressively clear[s] stale data".
- What exists (*read*): staleness is known per owner and per dataset only: `owner.rs`
  (`expect_every`: "Past it, its rows show as stale") and `data.rs` (`Dataset::stale`,
  `next_stale`); the scene marks such rows through `Scene::stale` and `stale_data`
  (`scene.rs`, near lines 461 and 1738). No block carries its own lifetime.
- Decided: a field `expires` (RFC 3339 time, as `timer.until` is; parsed with the same
  `parse_rfc3339`) valid on every kind. Past it the pane does not draw the block or its
  children, in every pane and in `margin render`; the block stays in the store (the writer
  owns its data). A section some of whose children expired says so in its header note,
  "+2 expired" in `p.grey0`, after its own note; a section whose children all expired
  still draws its header with that note, so the reader sees that something was there. The
  pane wakes at the next expiry (model: `data.rs` `next_stale` and how the scene turns it
  into a `Wake`), so a row disappears on time without a keypress. Time comes from the
  context's wall clock (`Ctx::wall`), never from a clock read inside a component.
- Not in this item: `stale_after` (a lifetime relative to the block's last write). It needs
  a per-block write time, which the store does not keep (*inferred* from the store's header
  comment: one `rev` per layout, one file per owner). **Needs Fable design first.**
- Tests first: schema accepts `expires` on any kind and rejects a malformed time; a block
  with a past `expires` is absent from the scene's list and from `margin render`; a future
  one is present and the frame's wake is at or before its time; the section note counts;
  focus that sat on a block when it expired moves to the next drawn block (read how the
  scene handles a removed row: test `a_row_removed_inside_a_box_leaves_between_its_sides`).
- Pictures: one fixture board `tests/shot/boards/status.json`, or extend none: a pinned
  clock makes it exact. It shows a host list where one row expired a minute before
  `BOARD_T1` (absent, counted in the note) and one expires after (present).
- Docs: `SCHEMA` (a field common to all kinds: see how `id` or `target` are declared),
  `skill/topics/dashboards.md`, `README.md`.
- Cut line: without the "+N expired" note if the header's right side has no room logic to
  reuse; say so.

**B. A real graph block. Needs Fable design first; do not build.** What exists: `after`
edges drawn as lanes beside rows (`graph.rs`, `skill/topics/graphs.md`); `skill/topics/
diagrams.md` says "No component draws a diagram yet"; the look
`tests/shot/patterns/code-graph.json` shows the pattern sulin wants served ("graphs of how
code is laid out"). The open questions are the layout algorithm, edge routing in cells and
what gives way when narrow: taste-heavy and expensive to get wrong. Useful preparation you
may do if idle: a one-page note in `tools/candidates.md` on what `code-graph.json` asks of
the existing lanes and where they fall short, with shots. No code.

**C. The pen migration (large, mechanical, in pieces).** `CLAUDE.md`, "Not held to the
conventions yet", second bullet, is the specification (*read*): each component in margin's
`components.rs`, `scene.rs`, `diffblock.rs` and `tabs.rs` holds one `Pen` for its grid and
writes through `pen.put`; `widgets::rule`, `table_cell`, `table_header`, `put_pieces`,
`symbol_guard` and the plots' `draw` take the pen in place of `(grid, ground, clip)`; the
seven `too_many_arguments` allows then go; `Pen` gets a cheap `on(ground)` that lends the
same grid for rows with two grounds. Counted today (*ran*): `.on(...)` calls on a ground:
components.rs 77 lines, scene.rs 84, diffblock.rs 13, tabs.rs 15.
- Order: (1) `Pen::on(ground)` in vellum with its tests; (2) vellum's own functions take the
  pen, one function per change, gallery entries updated; (3) margin file by file, smallest
  first (`diffblock.rs`, `tabs.rs`, then `components.rs` arm by arm, then `scene.rs`).
- The acceptance is the strongest this list has: **no picture may move.** After each piece
  `tools/check --shots --gallery` reports 0 changed and 0 new, and no golden is blessed. A
  piece that moves a pixel is wrong; fix it or back it out. No reviewer is needed for a
  piece that moves nothing.
- Do it after task 4's reformat, never beside another margin builder (it touches every
  drawing line). Stop at any piece boundary; each piece is complete alone.

**D. Leftovers this file names in passing:** the focused diff's mid-token wrap
(`diffblock.rs` `fit`, see 2b); the `status_bar` give-way question Q3 stays open for sulin
and needs no work.

## For next week's review

Diff from `sqopmvpurlrs` (`jj diff --from sqopmvpurlrs --to <tip> --stat`, then per change).
For every task: the failing-first test exists and tests the behaviour, not the
implementation; the description names moved goldens and who approved them; docs gained their
line; `tools/check --shots --gallery` passes at the tip.

- **1, timeline.** Open `tests/shot/monitor.png` at the researcher lane: "notes" shows as a
  short full-colour mark after "read plot.rs", the bar before it gave up at most the eighth
  between them, and a failed short span is still its `✗`. Was the approval a reviewer's
  (the description says so) or the author's?
- **2a.** In `margin.board--plan--wide`, squint: does the note part from a done step's text
  without reading? Is an open step's note unchanged? Is the note still legible (grey0 on
  bg0) on the narrow picture?
- **2b.** Was the contrast measured in a test, or asserted in prose? Does the bridge stop at
  the changed run's ends (no tint on leading indent)? An unchanged line's comment still dim?
  Easy to miss: a changed span followed by a blank and then unchanged text must not tint the
  blank.
- **2c.** One left edge for results, sparkline and timer values in "Now", at both widths;
  the narrow picture is where a long label pushes the value: does it stay on the row? Is the
  column shared in code (one function) or copied? The gap above Notes: present after rows,
  absent under the parent header and between folded boxes, and the focus tint does not light
  the gap row.
- **2d.** `code_wrap` is a partition (the fuzz says so) and colours continue on continuation
  rows (a string or comment split across rows keeps its colour: easy to satisfy in the unit
  test and miss in the block). No break inside `->` or `::`. The unfocused block still cuts
  with `…`.
- **3a, images.** Was the fault reproduced before the fix, and does the description say what
  was seen? Under Zellij: two blocks with the same file, fold one, the other remains;
  scroll an image half out and back, no trail and no stale copy; switch tabs and return;
  resize the pane. Is `ImgSync` gone or justified? Does a transparent PNG show clean ground
  under it? Is the halfblock fallback (no kitty) untouched?
- **3b, badges.** Two panes on one project started together agree on a new name's badge
  (the lock test is real, with two writers). Drawing writes no file. vellum's pictures did
  not move. The completeness test covers every fixture. An override still wins. The 145th
  name does not panic. Spirit check: open the PR-status look and confirm no two people share
  a badge, which is the whole point.
- **3c, variants.** `card` is byte-for-byte `border: true`. Quiet recedes and emphasis leads
  in the `sections` pictures at both widths; emphasis folded still stands out; the focus
  ring is purple on all boxed variants. Every `flag("border")` goes through the one
  function (grep). If the columns block was started: it should not have been, unless A and
  C are done; check it is whole or absent.
- **4.** The reformat change contains only formatting (`jj diff -r <it> --stat` is large and
  `cargo test` plus 0 changed pictures back it). Each new `allow` has a reason. The gate's
  header comment and `CLAUDE.md` agree with what `tools/check` runs.
- **5.** Only facts changed; numbers match the final gallery summary; it is one change that
  drops cleanly (`jj abandon` of it leaves the tip building).
- **6.** The fix names the race and removes it; no longer sleep, no `#[ignore]`. Rerun the
  stated command and see 200 passes.
- **A, expires.** A row vanishes on time with no input (the wake), in a second pane too;
  nothing is deleted from the store; a component reads no clock; focus survives an expiry.
- **C, pen.** No golden changed in any piece (`jj diff --stat` on `tests/shot/` is empty
  across those changes); the `too_many_arguments` allows are gone or each still names what
  it waits on.

## Status (the building coordinator ticks these)

- [x] 1 timeline fix landed, goldens approved by a reviewer
- [x] 2a plan note  - [x] 2b diff tint  - [x] 2c mixed (timers, gap, sparkline)  - [x] 2d code wrap
- [x] 2 the eight pictures approved (plan and code--narrow after a reviewer's defects were fixed:
  a middle dot before a step's note, Q8; a token wider than a row cut where the row ends)
- [x] 3a images through the layer  - [x] 3b badge registry  - [x] 3c section variants (columns not started)
- [x] 4 fmt  - [x] 4 clippy  - [x] 4 gate widened
- [x] 5 CLAUDE.md facts (one droppable change)
- [x] 6 flaky contract test
- [x] A expires  - [x] D the focused diff wrap
- [ ] C pen migration (pieces: `Pen::on`; every vellum drawer; margin's diffblock.rs, tabs.rs,
  components.rs done; scene.rs left, 89 `.on(` calls)
