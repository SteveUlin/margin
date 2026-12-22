# margin

A Rust workspace: `crates/vellum` is the terminal UI toolkit, `crates/margin` the pane and CLI
built on it. `README.md` says what it does; the reference ships in the binary (`margin help`);
`crates/vellum/README.md` maps vellum's modules.
`skill/topics/build.md` is the short way in for code that builds on either: read it first.

- **Use `jj`, never `git`.** Why: the repo is a Jujutsu repo; git commands fight its working-copy
  commit.
- **Tools come from the flake** (`flake.nix`, loaded by direnv). luna has no global cargo,
  python or sway: run things as `direnv exec . <cmd>` or `nix develop -c <cmd>`, and add a
  missing tool to the dev shell, not to the machine.
- **Run cargo and nix builds under a memory cap**, for example
  `systemd-run --user --wait --pipe -q -p MemoryMax=6G -d nix develop -c cargo build -p vellum --example sheet`.
  Why: a Claude session's unit is killed at 4 GB, and a build inside it takes the session down.
  `tools/check` and `tools/shot` cap themselves.
- **`tools/check` is the gate: run it before calling any change done** (see "The gate" below).
  Why: it is the one command whose result means the same thing to every session and to sulin,
  so "done" stops depending on which checks a session remembered.
- **vellum's sources never say the word "Claude", in code, comments or tests.** Why: vellum is
  a toolkit that knows nothing about its consumer, and `consumer::tests::no_core_file_names_the_adapter`
  (in crates/margin) scans vellum's sources and margin's core files and fails on the word. From
  vellum, point at "the crate docs" (`crates/vellum/src/lib.rs`), not at this file.
- **A comment says how its finding is known (ran, read, inferred, with a version or date), never
  which document said so.** Why: `docs/` was deleted on purpose (the reference ships in
  `margin help`), and a dozen comments went on citing a `research.md` nobody could open. The old
  notes are in history: `jj file show -r 'osxqrryxrlwp-' docs/research.md`.

## The width margin is read at

**sulin's pane is 200 columns and more. Design, judge and picture margin there (220), and spend
nothing on narrow panes: they need only not to panic** (`every_board_draws_at_every_width`). Why: a
round of work in December 2026 took 46 columns for his width, from this file and the goldens, and
wrapped code, stacked everything and approved it picture by picture; his words were "if you are
wrapping code, then the view is too narrow, this is not my usecase and do not optimize for it".

- **A line of code is one row, never wrapped.** Work whose longest line needs more than the column
  beside the words takes the whole pane (`scene.rs`, `Spread`).
- **Prose keeps a measure** (`components::MEASURE`, 92 cells). Why: a line 200 cells long is lost on
  the way back to its start.
- **Width is for putting things that belong together side by side**: what he reads and answers left,
  the work it is about right; a change's reason beside its code; a trail's words beside their delta.
  An empty right half and a stretched column are both failures.
- vellum's components still draw at three widths, the too narrow one included: a cell of a table is
  narrow in any pane.

## Changing vellum: the spec comes first

**Intent.** A session changes vellum without sulin looking at the result. That only works when
every claim about a component is a test a session can run, written before the code. Why before:
a test written after describes what the code does, not what it should do (2026-12-15: the first
snapshot of `widgets::rule` pinned the unpainted blanks beside its label as the intended
behaviour, with a comment explaining why they were the caller's).

### What every component guarantees

A component is anything that draws into a `Grid` or returns pieces for a caller to draw. The
contract is stated in the crate docs (`crates/vellum/src/lib.rs`, "Conventions every component
follows") and, for plots, in `plot.rs` ("Conventions every plot follows"); change those and
this list together. Each rule, and why it exists:

- **It stays inside its clip.** It takes a `clip: Rect`, or a `Pen` that holds one (`pen.rs`:
  the grid, the clip and the ground as one argument), and changes no cell outside it. Why:
  components draw into scrolled and clipped regions of one shared grid, so a cell written
  outside the clip lands on a neighbour (the foot, the row above).
- **It owns its ground.** Every cell of its rectangle is on the ground it was given, blanks
  included: fill first, then draw. Why: rows differ in ground (a zebra stripe, a focus tint)
  and `grid::diff` emits only changed cells, so an unpainted blank shows whatever was there
  before, in the wrong colour.
  One exception: a mark a component draws over its own mark may use that mark's colour as the
  cell's ground (2026-12-16: a threshold line across a full column cell of a column chart is
  drawn in the threshold colour on the column's colour, and `assert_owns_rect` in `plot.rs`
  allows exactly those cells). Why: a cell holds one glyph in two colours, so on the given
  ground the line would cut a notch of ground out of the column, or the column would hide the
  line; the cell is still the component's own and written whole, which is all the rule protects.
- **Its width is exact.** A drawing component leaves each row it owns exactly its rectangle's
  width; a pieces component returns exactly the width asked for, measured with `text::width`,
  never `len()` or `chars().count()`. Why: the caller places the next thing at `x + width`, so
  one cell off shifts the rest of the row.
- **It never panics, on any input.** Empty, zero-sized, off the grid, `u16::MAX`, NaN, wide and
  zero-width glyphs, an image with no pixels: it draws less. Coordinates add with
  `saturating_add`. Why: boards are written by scripts and models and sizes come from the
  terminal; a panic takes the pane down in the middle of someone's session.
- **It takes `now` (and `Motion`) as arguments and never reads a clock.** Why: a frame at a given
  time is then the same frame every time, so a snapshot and a shot are stable and no test
  sleeps.
- **It has snapshots at three sizes: wide, natural and too narrow.** Why: the narrow case is
  where truncation and dropped parts are decided, and it is the one nobody looks at by hand.
- **A component that draws a picture (`plot` with `Marks::Pixels`) leaves the cells under it
  blank on its ground, returns the picture, and sends nothing itself.** The app returns the
  frame's pictures in `run::Frame::pictures`, and the run loop keeps them on the terminal
  through its `image::Layer`, as it keeps the cells. Why: a terminal draws a picture over its
  cells, so cells that never change there mean `diff` never writes under it (no terminal's
  rule for text over an image comes into play), and blank cells on a known ground are how the
  loop sees that a later layer wrote on the picture (`Placed::uncovered`) and makes it give
  way. Whether pictures are used at all is `plot::Render`'s decision from what the terminal
  reported, with the reason; never from a guess.

### Which tool checks which claim

Use the cheapest tool that can see the claim. Why several: each one believes something the
next does not. A snapshot believes vellum's own width table and cannot see a font; the oracle
believes its model terminal; `run::Loop` believes the input bytes the test wrote are the ones
a terminal sends; a pty believes the kernel but has no emulator on it; only a shot sees
Ghostty and Zellij. The run loop's rules and the recipe for testing an app on it are in
`crates/vellum/README.md` ("The run loop", "Testing an app, and the terminal").

| The claim | The tool | How |
|---|---|---|
| What a component draws: text, colour, attributes, ground | `Grid::to_styled_text` with `grid::assert_lines` | Name the colours (`&[("ground", p.bg0), …]`) so the legend reads as the spec. Model: `rule_runs_the_width_with_its_label_inset` in `widgets.rs`. `to_text` alone cannot tell a wrong ground. |
| The guarantees above, for any input | a seeded fuzz in the module's tests | Models: `fuzz_no_input_panics_and_widths_are_exact` (`plot.rs`), `fuzz_rule_stays_in_its_clip_and_owns_its_ground` (`widgets.rs`). Print the case number so a failure reproduces. |
| Anything that changes what a `Grid` can hold or what `grid::diff` emits | the oracle, `grid::oracle` in `grid.rs` | `assert_diff_reaches(prev, next)` feeds the bytes to a model terminal (`Vt`) and requires it to show `next`. A new `Grid` method that writes cells joins `scribble`, so the 4000 random frames use it; a new escape sequence must be taught to `Vt` first, which panics on any it does not know. |
| What an app does over a session: a key, a click, a paste, a resize, a timer, a watched file | `run::Loop`, the run loop with the terminal and the clock in the test's hands | Feed it `Polled` values and a `now`; snapshot `screen().shown()`, and give `take_output()` to the oracle's `Vt`. Model: `Stage` and `a_click_reaches_the_app_with_its_cell_and_the_frame_under_it` in `run.rs`. No test sleeps: time is the argument. |
| What the terminal is sent on entering, on leaving and on a panic, and what `poll` reports | a pty, `term::pty::Pty` | A real `Terminal` on the pty's slave; `Vt::modes()` reads the modes back. Models: `dropping_puts_the_terminal_back_as_it_was` in `term.rs`, `a_session_on_a_pty_from_entering_to_leaving` in `run.rs`. `Pty` holds a lock, because a resize signals the whole process. |
| What only a real terminal shows: fonts and fallback faces, glyph size, a width the terminal counts differently, images, Zellij | `tools/shot`, with `--compare` and `--bless` goldens | "Seeing what vellum draws" below. `sheet --widths` measures the terminal's cell counts against vellum's. |
| Whether a component looks right: its look at three widths and in each state, as a reviewer approved it | the gallery, `tools/gallery` | "The gallery" below. An entry in `crates/vellum/examples/gallery.rs`; a reviewer subagent that did not write the change reads the pictures and blesses. No test can hold this claim: it takes an eye, and not the author's. |

### Definition of done

1. **Write the spec and watch it fail** for the reason you expect: a styled snapshot, a fuzz
   property, an oracle case or a shot, per the table. A bug gets the test that would have
   caught it.
2. **Make it pass** with the smallest change that does.
3. **`tools/check` passes.** If the change can alter what is drawn, `tools/check --shots
   --gallery`. A new public component gets its gallery entries in the same change (the test
   `every_public_component_has_an_entry` fails without them).
4. **A golden that moved is a decision, not a failure.** Read the diff image
   (`target/check-shots/*.diff.png`), `--bless` only a change you meant, and say in the change's
   description which golden moved and why. That is for the sheet's two goldens. A gallery
   picture is a reviewer's to bless, never its author's: hand the changed pictures to a
   reviewer subagent, and say in the description which pictures it approved ("The gallery"
   below).
5. **A taste call is yours to make, and visible.** Width tables, glyph choices, key names, what
   gives way first: decide, apply your default, write its spec as an ordinary test, and add a
   question to `tools/gallery_questions.toml` with the default marked `applied` (its header has
   the format). Why decide: sulin, 2026-12-16: "Please use your tpm judgement here", and a
   question that blocks work costs him more than one he can answer whenever he opens the page.
   Why the question: a default nobody listed looks like a decision in the history, and he
   would have to find it to disagree with it. Keep the list short: ask only where two
   reasonable people would choose differently and the choice shows; a defect is a fix, not a
   question. An `#[ignore = "open question: …"]` spec with a doc comment that starts `OPEN`
   remains for one case only, code that cannot proceed on any default; `tools/check` counts
   those, and `cargo test -p vellum -- --ignored` runs them.
6. **One jj change per concern**, described in the imperative with what changed and why. A
   mechanical change (a reformat, a rename) is a change of its own with nothing else in it, so
   it can be dropped alone. Never push.

### Not held to the conventions yet (2026-12-15)

Work a session can pick up without asking; each starts with step 1 above.

- `parts::status_bar`'s order of giving way (`status_layout`: the dim text, the text to eight
  cells, the nuggets from the first, the rest of the text, the key) is specified and fuzzed
  since 2026-12-16; sulin answered Q3 in `tools/gallery_questions.toml` on 2026-12-18: the
  title survives and the nuggets give way first. margin's own bottom line left it on 2026-12-21
  (`scene.rs`, `draw_foot`): it says the step under way and how many blocks wait, and names
  neither the program nor the mouse, because the brightest cells of the pane said nothing about
  the work. Its order of giving way is Q3's.
- Done: the pen migration (2026-12-17). `Pen::on(ground)` lends the same grid on another
  ground; every vellum drawer (the widgets, the plots, the timeline, the meters) takes a pen in
  place of `(grid, ground, clip)`; margin's `components.rs`, `detail.rs` (since 2026-12-18), `diffblock.rs`, `tabs.rs` and
  `scene.rs` each hold one pen for their grid and write through it, and a run with a narrower
  clip writes through a pen lent from it (`pen.g.pen(pen.ground, clip)`).
- Done: the two ignored specs `controls.rs` had for what Enter does in a text area and in a
  form's field are ordinary tests of the answered Q1 and Q2 (for example
  `enter_in_a_forms_field_moves_to_the_next_and_only_the_button_sends`); no `#[ignore]` is left
  in `controls.rs`.

## The gate: `tools/check`

```sh
tools/check            # fmt, clippy, tests: about 20 s with a warm target dir (ran)
tools/check --shots    # the same, then the sheet and the monitor example against tests/shot's goldens
tools/check --gallery  # the same, then every component's picture against the one a reviewer approved
```

It enters the dev shell and a 6 GB memory scope by itself, runs every step even after one
fails, prints one line for a step that passed and the step's output for one that failed, and
exits 0 only when all passed.

- **fmt**: `cargo fmt --all --check`, to the style in `rustfmt.toml` (150 columns, one-line
  calls). Why that style: it is the one the code was already written in; rustfmt's defaults
  would have rewritten about 3900 lines of vellum, this one 460. Fix with `cargo fmt --all`.
- **clippy**: `cargo clippy --workspace --all-targets -- -D warnings`. An `allow` carries its
  reason beside it. `too_many_arguments` is on for the crate since 2026-12-15 (sulin: a part
  with 8 or 9 arguments takes a `Pen` and names its colours in a struct, `parts::Pill`,
  `parts::Ramp`); the allows that waited on the pen migration went with it, and each one left
  says its reason beside it.
- **test**: `cargo test --workspace`, doctests included. Why the whole workspace: a vellum change
  can break what margin draws, and margin's tests are where that shows.
- **questions**: `tools/gallery --questions`, no shots. It fails on a mistake in
  `tools/gallery_questions.toml` or a stored option picture that is missing. Why in the default
  run: the gallery page is the only place sulin answers from, so a question the file lost is
  one he never sees.
- **gallery** (with `--gallery`): `tools/gallery --check`, 48 shots and 667 pictures in about
  62 s (ran 2026-12-17, six shots side by side on luna's 16 cores). It fails on a picture
  that differs from its golden and on a golden no entry draws any more; a picture nobody
  approved yet only counts in the summary line. Why opt-in: it doubles the gate's run (35 s without it, ran),
  and only a change to what a component draws can move a picture. Why new pictures pass: until a
  reviewer has read a picture nothing is approved, and a gate that starts red is a gate people skip. The
  default run still holds the gallery to the code: its tests (in `cargo test`) fail on a public
  component with no entry and on an entry that panics or does not fit its page.
- **Both crates are gated**: fmt and clippy cover `crates/margin` as well as vellum since
  2026-12-17, when margin was formatted and made clippy-clean.

## The gallery: sessions decide looks, sulin answers questions

**Intent.** Whether a pill, a table at 18 columns or a status bar with no room looks right
takes an eye on a picture; no spec can hold it. The gallery turns every public component into
pictures, and each approved picture into the golden the gate holds later changes to. Until
2026-12-16 sulin approved every picture. He ended that: "Do you really need my input on
these, or now that you have vision into how these look can you decide yourself?", "I really
don't have the time to look at all 400 ish items already there and adding more is going to
exacerbate the issue. Please use your tpm judgement here.", and "If you need some input on
defaults or what I like, I would rather give feedback on the vellum lab site." So:

- **Sessions decide looks.** A session reads its own pictures, fixes what is wrong, and makes
  the taste calls.
- **A reviewer that did not write the change blesses.** Why the separation survives: a golden
  blessed by the session that changed the component records what the code does, not what is
  wanted, the failure the spec-first rule exists to prevent. A fresh subagent has no stake in
  the code and sees only the picture and the note saying what it is for.
- **sulin sees questions, not pictures.** A real fork of taste goes to the top of the page as a
  short question with the session's default already applied. He answers in chat by id and
  option ("Q3 b") when he likes; nothing waits on him.

**The loop.**

```sh
tools/gallery --no-motion            # shoot everything, compare, write target/gallery/index.html (45 s, ran)
tools/gallery --list look --sheets   # what no reviewer has approved: one image a component and state
tools/gallery --bless 'parts.pill--default*'   # the reviewer's verdict: a picture, a glob, parts::pill, or all
tools/gallery --publish ~/hearth/design/lab/vellum   # a full run with motion, copied to station
tools/check --gallery                # the gate: an approved picture that changed fails
```

1. **Change a component, then `tools/gallery`.** It builds the `gallery` example, shoots its
   pages in the real Ghostty through `tools/shot` (and a subset under the real Zellij), cuts
   one PNG a picture into `target/gallery/shots/`, and writes the page. One run at a time on
   the machine: a run holds a lock on `/tmp/margin-gallery.lock` and a second waits, saying
   so. Why: each run starts six headless compositors, and sessions in sibling workspaces
   starve each other's shots into timeouts. Wrapping a run in `flock /tmp/margin-gallery.lock`
   (the habit before 2026-12-16) still works and is no longer needed.
2. **Read your pictures yourself first** (`target/gallery/shots/<name>.png`, or a whole page of
   them in `target/gallery/pages/`), and fix what you see. Why: a reviewer handed an unpainted
   cell or clipped text the author could have seen spends its run on the author's miss.
3. **Hand the pictures to a reviewer subagent that did not write the change.** Give it the
   list (`tools/gallery --list look` names the new and changed pictures, one a line;
   `--list look --sheets` names one image for each component and state, its widths stacked
   from the widest down, in `target/gallery/sheets/`), `tools/gallery_notes.txt` for what each
   picture must show, and the diff images for changed ones (`target/gallery/diff/`). Do not
   give it your reasoning about why the pictures are right: a reviewer told the answer
   confirms it. It returns three lists: right (it blesses these with
   `tools/gallery --bless NAME...`, which copies the last run's pictures to
   `tests/shot/gallery/` without shooting again, so what is blessed is what it read), defects
   (you fix them and run again), and forks of taste (step 4).
4. **A fork of taste becomes a question for sulin, with your default applied.** Add it to
   `tools/gallery_questions.toml`; the file's header has the format and the steps, including
   `tools/gallery --keep Q7.b NAME...` for the picture of an option the code does not do. The
   page shows the first 8 open questions above everything else, each option as a picture with
   the applied one marked. When sulin answers ("Q3 b"), record it there (`status`, `answer`,
   `answered`, his words), make the code do it if it differs, and republish:
   `tools/gallery --page --publish DIR` rewrites the page from the last run without shooting.
5. **Commit the goldens with the change that moved them**, and say in the description which
   pictures the reviewer approved.
6. **Publish when a question was added or answered, or when sulin asks to see something.**
   `--publish ~/hearth/design/lab/vellum` copies the page and its pictures into the design
   lab's directory, which station already serves as static files, so the page is at
   <https://luna.taildf80fc.ts.net:8444/lab/vellum/> with no restart (ran: 200 over the
   tailnet; `labMounts` in `~/hearth/design/server/lab.ts` is the mount). A link to one
   picture is that address plus `#<name>`, and to a question plus `#Q3`. The copy is ignored
   by the hearth repo (its `.gitignore`), and each picture's address carries a hash of its
   bytes, because station lets a browser keep an image for a day and he must never read
   yesterday's picture as today's. Without `--publish` the page is only
   `target/gallery/index.html`.

**The page is ordered by what it asks of its reader.** "For sulin" first (the open questions,
or one line saying there are none; answered ones in a closed "decided" list), one line on the
run, the pictures that changed since they were approved, then every picture as reference in
closed sections. Why: the old page opened on 495 pictures awaiting his approval, which read
as 495 things to do.

**A picture has three states.** `new`: no golden yet. `matches`: equal to its golden pixel for
pixel (the render is software and repeats exactly, a plot's picture and the Zellij pages included; ran).
`changed`: it differs, and the page shows the diff image (`target/gallery/diff/`) and the
approved picture beside it, under "changed since approved". Only `changed` fails `tools/check --gallery`.

**A picture that moves gets an animation under its still.** A spinner, a token's flash, a
flowing or pulsing ring and a timeline's running span cannot be judged from one frame (sulin,
2026-12-16: "for things like flash and other animations, I need animated images"). The run
shoots every page again 0.15 s later (`gallery --at`), and the pages where a picture changed
14 more times, then joins each moving picture's 16 frames into `target/gallery/motion/` (25
pictures and 105 more shots, 184 s; ran 2026-12-16). The golden stays the still at `now`.
`tools/gallery --no-motion` skips it, and so does `--check` without `--publish`. An entry
that should move draws from `now()`, `t_now()` or `flash()` in `gallery.rs`, never from the
constants, or it is a still at every frame.

**Each entry says what it is for.** `tools/gallery_notes.txt` holds a line for each component
and each state, in plain words: what the picture shows and what would make it wrong. The page
prints them, a reviewer judges a picture against its line, and the run names an entry with no
line. A new entry gets its line in the same
change.

**The list is the code's.** `crates/vellum/examples/gallery.rs` holds one `entry!` line for
each component and state, and the callsite on the page is the text of the expression that
drew the picture (`stringify!`), so the two cannot drift. The test
`every_public_component_has_an_entry` walks `crates/vellum/src/` and fails on a public
function that takes a `&mut Grid` or a `&mut Pen`, or returns pieces, with neither an entry
nor a line in `NOT_SHOWN` saying why. A new component therefore arrives with its pictures:
write its entries at three widths (wide, natural, too narrow) and in each state a reader
would ask about (empty, overflow, focused, an error), run `tools/gallery`, and read them.

**How to read a picture.** A component is drawn through a clip on the ground it was given,
with one cell of darker mat around it. A magenta cell is one the component owns and did not
paint (the "owns its ground" rule, broken); paint in the mat is a write outside the clip. The
stage counts both, and the page lists them at the top, so those two rules are checked without
anyone looking. "Too narrow" is a clip narrower than the component: the picture is where what
gives way first gets seen and decided. Everything is drawn at `now = 3.25` with motion on; a
component that read a clock would make its golden fail on the next run, which is the point.

**What it does not show.** The harness's gaps below apply (luna's Ghostty, pinned fonts,
software rendering): goldens are valid for one Ghostty rev, one Zellij version, one config and
one scale (2). margin's board components are in it as whole boards:
`tools/gallery.py` `board_entries` shoots every fixture in `tests/shot/boards/` with `margin
view` at a pinned clock as `margin.board--<name>--wide`, 220 cells across: the width margin is
read at ("The width margin is read at" above). To add one,
write a JSON board there and its line under `[margin::board]` in `tools/gallery_notes.txt`.

## Seeing what vellum draws: `tools/shot`

**Intent.** A session cannot see a terminal, and what vellum writes is not what sulin sees:
Ghostty picks fallback fonts, sizes Nerd Font icons by what follows them, draws box and block
glyphs itself and decodes the image protocol, and Zellij re-renders all of it in between.
`tests/e2e/shot.py` paints an escape stream with a Python emulator and one font, so it shows
what vellum asked for. `tools/shot` shows the result: it runs the command in the real Ghostty
(the build pinned in `flake.nix`, sulin's `~/.config/ghostty/config`), optionally under the
real Zellij (the one on PATH, the repo's own `tools/zellij/config.kdl` and never his personal config, the repo's `zellij/margin.kdl` layout), on a private
headless compositor, and hands back a PNG and Ghostty's own text of the screen. Use it to
check any change to how something looks before calling it done, without asking sulin to look.

**The loop.** Change the code, build, shoot, Read the PNG, compare with what the spec says,
repeat.

```sh
systemd-run --user --wait --pipe -q -p MemoryMax=6G -d nix develop -c cargo build -p vellum --example sheet
tools/shot -o /tmp/sheet.png --size 100x38 -- sheet                    # bare Ghostty
tools/shot -o /tmp/sheet-zj.png --size 104x44 --zellij -- sheet        # under Zellij

# a board, with input: a private store, no animation, the demo's sample board "plan"
export MARGIN_HOME=/tmp/mh MARGIN_MOTION=off
direnv exec . margin demo
tools/shot -o /tmp/plan.png --size 94x46 --zellij --do key:G --do click:10,40 --do key:G -- margin view plan
```

Then Read `/tmp/sheet.png` (and `/tmp/sheet.txt`, the text dump). `tools/shot --help` lists
every flag and step. The ones that matter:

- `--size COLSxROWS`, `--scale 2` (HiDPI: twice the pixels per cell).
- `--zellij`: same command inside a Zellij session; the bars take 2 rows of the grid.
- `--do STEP`, repeated, played in order: `key:ctrl+c`, `type:text`, `click:COL,ROW`,
  `dclick:`, `scroll:COL,ROW,N`, `drag:`, `resize:COLSxROWS`, `wait:MS`, `shot:PATH`, `clip:PATH`
  (the private compositor's clipboard, written to PATH: what an OSC 52 copy reached). Keys go
  through a virtual keyboard and the mouse through a virtual pointer, so Ghostty encodes them
  as it does sulin's. Cells are 0-based and count the whole terminal.
- `--crop COL,ROW,COLSxROWS[@ZOOM]`: an enlarged cell rectangle beside the PNG. A full shot is
  scaled down when you Read it; crop to judge a glyph.
- `--compare GOLDEN` (`--bless` to write it): exit 3 and a diff image when pixels differ. The
  render is software and repeats exactly (0 px differ across runs, ran 2026-12-15), so the
  default threshold is 0.
- `--keep`: keep the run directory (Ghostty's and sway's logs, the generated configs).

`target/debug` and `target/debug/examples` are on the command's PATH, so `sheet` and `margin`
resolve by name to the dev builds. The command gets your environment (`MARGIN_HOME`,
`MARGIN_MOTION` pass through). With no `MARGIN_HOME` set, the run gives the command, and the
`margin select` Zellij's `copy_command` starts, a private one inside its run directory. Why: a
shot must never write to the real store (2026-12-16: a probe under `--zellij` with none set
appended to `~/.local/state/margin/select.log`). A board the shot is to show therefore needs
the `MARGIN_HOME` it was made in.

**Timing.** One shot of the sheet takes 1.0 to 1.5 s, a `margin view` 3 to 4 s (ran); add
about 0.7 s when the launcher has to enter the dev shell itself. Shots are independent
(private sockets and directories per run) and safe to run in parallel.

**When it is settled.** The harness captures once two consecutive frames 200 ms apart are
identical and the command's processes used no CPU in between. Why both: a command that is
still starting shows the same blank pane twice. A screen that keeps moving fails after 10 s
with the last frame saved, so turn the motion off (`MARGIN_MOTION=off`) or shoot it on
purpose with `--no-settle --do wait:MS`.

**Failures** exit 1 with the stage named (compositor, Ghostty, grid size, the command's exit
status and its last screen text, settle, timeout). Everything the run started is killed on
every path; nothing touches the wall kiosk's compositor, which the harness cannot even see.

### The glyph and image sheet

`crates/vellum/examples/sheet.rs` draws every symbol class vellum and margin use: box
drawing, blocks, sextants, wedges, octants, braille, the Nerd Font icons margin names,
powerline caps, emoji, CJK, combining marks, styles and underlines, 24-bit colour, and one
image as a kitty placement beside its halfblock fallback. Each row ends in a `│` at the same
column, so a row whose `│` is out of line holds a glyph the terminal draws at another width
than vellum counted. `sheet --widths` measures that directly: it asks the terminal for the
cursor advance of each sample and prints it beside vellum's count. `sheet --widths 915+93F
1F1EF` measures the clusters you name (hex codepoints joined by `+`): do that before changing
`text::grapheme_width`, whose table is Ghostty's measured answers (sulin, 2026-12-15: widths
match the terminal), and add the case to its spec
`widths_of_flags_and_spacing_vowels_match_the_terminal`.

`tests/shot/` holds the shots of 2026-12-15: `sheet.png` and `sheet-zellij.png` (goldens),
`monitor.png` and `monitor-zellij.png` (goldens too: the `monitor` example, which draws the
timeline and the meters at a fixed time and at four widths),
the text of `sheet --widths` bare and under Zellij, and `demo-zellij.png`, the demo board in
`margin view` under Zellij with its image unfolded (a look, not a golden: it shows a clock).
`input-*.png` are looks too: typed answers in the pane (a line with CJK and an emoji under the
cursor, a box of several rows, a form, the cards once sent), which `tests/shot/input.sh`
reshoots from the board in `input.json`. Read them after changing the controls or `entry.rs`.
`agents.png` and `agents-zellij.png` are looks as well: the timeline and the budget meters in
the pane, which `tests/shot/agents.sh` reshoots from the board in `agents.json`. Read them
after changing margin's `timeline.rs` or `meter.rs`.
After changing vellum, compare:

```sh
tools/shot -o /tmp/sheet.png --size 100x38 --compare tests/shot/sheet.png -- sheet
tools/shot -o /tmp/sheet-zj.png --size 104x44 --zellij --compare tests/shot/sheet-zellij.png -- sheet
tools/shot -o /tmp/monitor.png --size 100x36 --compare tests/shot/monitor.png -- monitor --hold
tools/shot -o /tmp/monitor-zj.png --size 104x42 --zellij --compare tests/shot/monitor-zellij.png -- monitor --hold
```

A difference is not a failure by itself: Read the diff image, decide whether the change is
the one you meant, and `--bless` when it is.

`crates/vellum/examples/plots.rs` is the fixture for plots: six of them (a line with a gap
and a threshold, two series with a legend, a filled area on a fixed range, a scatter,
columns, a histogram), drawn with their marks as a picture (`plots pixels`) or as cells
(`plots cells`). Its goldens are `plots-pixels.png`, `plots-cells.png` and the two
`-zellij.png`, at 100x36 bare and 104x40 under Zellij; `tools/check --shots` compares all
four. What to look for in the pixel shots, since no cell test can see it: every label level
with its grid line, tick marks over their labels, no seam where one cell's pixels meet the
next, and the same again at `--scale 2`. `m` switches marks, `n` steps the data and `j`/`k`
scroll the page under its header, for checking by `--do key:…` that pictures are replaced,
cut and removed without leftovers.

### What the harness does not show (known gaps)

- **It is luna's view of sulin's terminal.** Ghostty is the rev luna's system flake pinned on
  2026-12-15 (1.4.1-dev c390e71) and the config is luna's `~/.config/ghostty/config`. The
  Ghostty sulin types at runs on another machine; its version, config and fonts were not
  visible when this was built. Zellij is luna's (0.46.1), which is the one his sessions use; its config is the repo's
  `tools/zellij/config.kdl` (pane frames off, everforest-dark, mouse mode), so his own config
  does not move a golden (since 2026-12-19).
- **Fallback fonts are pinned** to the config's family (VictorMono Nerd Font), Noto Color
  Emoji and Noto Sans CJK, plus Ghostty's built-ins. A codepoint with no face in those draws
  as `�` here (2026-12-15: ✘, Thai, Devanagari, a few combining sequences), and may draw
  on a desktop with more fonts. `--system-fonts` adds luna's; the summary line
  `fallback fonts:` names every face Ghostty had to go and find.
- **Software rendering** (llvmpipe). Glyph shapes and layout are Ghostty's own; only the GPU
  differs.
- **Goldens are valid for one Ghostty rev, one Zellij version, one config.** After any of
  them moves, look at the diff and bless again.
- **Under `--zellij`** the harness cannot see the command's exit status (Zellij holds the
  pane), and the command runs in the layout's one pane. To shoot `margin open` beside a
  shell, pass a script as the command.
- **Ghostty's own keybinds take some chords** before the app sees them (ctrl+shift+arrows,
  ctrl+shift+c/v/n/t and others: `ghostty +list-keybinds --default`), exactly as on sulin's
  screen.
- **The text dump is plain text** (Ghostty's `write_screen_file`): no colours or attributes,
  and no golden comparison for it yet.
- **Anything that shows a clock** ("2m ago") changes between runs unless the clock is pinned:
  margin reads `MARGIN_NOW` in place of the wall clock (`board_env` in `tools/gallery.py` sets
  it, with `TZ=UTC`), which is how the board pictures are goldens.
