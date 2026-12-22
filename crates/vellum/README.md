# vellum

vellum is the terminal UI toolkit `margin` draws with: a cell grid that writes only what
changed, text measured in terminal cells, and components (rules, badges, tables, plots, frames)
that draw into the grid from one theme. It depends on no TUI framework and knows nothing about
its consumer. An app implements `run::App`: it draws a frame into a `Grid` when the loop asks,
and the loop writes what `grid::diff` says changed since the frame on screen, as one
synchronized update, then sleeps until a key, a resize, a watched file or the time the app
named.

The smallest app and its test, and the traps, are in `margin help build`
(`skill/topics/build.md`, "Draw with vellum").

## Module map

Bottom up; each file's `//!` header says more.

| Module | What it does |
|---|---|
| `term` | A terminal on any tty (the process's own, or a pty in a test): raw mode, alternate screen, size, SIGWINCH, one `poll` over its input and extra fds; restores the terminal on drop and on panic. |
| `input` | Bytes to events: keys (legacy and kitty protocol), SGR mouse, paste, focus, terminal replies. |
| `select` | Selecting what a grid shows: a range of cells and its text, what a double or triple click takes (word, span, field, line), the highlight, and click counting. `term::clipboard` and `run::Screen::copy` put the text on the clipboard (OSC 52). |
| `run` | The run loop: the `App` trait, `run` on a `Terminal`, and `Loop`, the same turns with the terminal and the clock in the caller's hands. |
| `style`, `color` | A cell's style and its minimal SGR transition; 24-bit colours, blending, the palettes. |
| `text` | `clean` (the one normalisation on the way into a grid: NFC, soft hyphens dropped, a tab made one space), grapheme clusters, cell widths as Ghostty counts them, wrap and truncate. Every width comes from here. |
| `grid` | The cell grid: `put`, `fill`, `tint`, `blit`, and `diff`, the only code that writes escape sequences. Also the test tools: `to_styled_text`, `assert_lines`, and the `diff` oracle. |
| `layout` | `Rect`, insets, and splits by fixed, percentage and fill constraints. |
| `anim` | Tweens, closed-form springs and a wake clock; time is an argument, never read. |
| `retained` | Per-id state that survives a rewrite of the document: reconcile, insert and remove animations. |
| `pen` | `Pen`: a grid, a clip and a ground as the one thing a component writes through (`g.pen(ground, clip)`). |
| `parts` | Drawing primitives: pill, tag, token, help line, progress bar, sparkline, rule, frame, section (a titled box that folds to its two borders), status bar. Each takes a `Pen`; a pill names its colours in `Pill { fill, ink }`, a gradient in `Ramp { from, to }`. |
| `widgets` | Dashboard pieces from one `Theme`: labelled rule, name badges, run strips, table (layout that squeezes the widest column first, header, cells for text, paths, diffs, pills and bars, and a row as a card for a narrow pane). |
| `plot` | Sparklines, heat strips, bar, column and line charts, histograms, scatter: on braille or blocks, or with the marks as a picture. |
| `raster` | An RGBA canvas for those pictures: anti-aliased strokes, discs, rectangles and filled areas. |
| `timeline` | Who ran when: lanes of spans on one time axis, to the eighth of a cell, with a now line and a shape for each status. |
| `strip` | Who did what, in which order: lanes of acts and states on shared columns, a numbered list where the words do not fit. An order, not a clock (`timeline` has the clock). |
| `trail` | Stops on one line in an order somebody chose, with branches that end or come back: the rail of every row, from the shape of the tree. |
| `meter` | Budget meters: used of a limit as a slim bar with threshold zones, a projection, segments, and shared columns for a stack. |
| `image` | PNG loading, kitty graphics placement, the layer that keeps a frame's pictures on the terminal, and the halfblock fallback with the tag that names it. |
| `keymap` | Vim-style key sequences with counts and a timeout, generic over the app's actions. `keys` parses a binding (`gg`, `<C-d>`, `<F5>`, `<S-Tab>`); a `<Name>` that names no key is a `KeyError` naming the binding and the name. |
| `edit` | The text editing model: a buffer that stays NFC and on grapheme boundaries, a cursor, a selection, a kill buffer, the readline key table, and a soft wrap that maps offsets to rows and columns. |
| `controls` | Form controls, each a pure state machine (`handle(event, now)`) and a drawing: text field, text area, toggle, slider, choice with "other…", and a form with a focus order and validation. In a text area `Enter` starts a line and `Alt-Enter` submits (`EnterKey` swaps the two); in a form `Tab` and `Shift-Tab` move the focus both ways and `Enter` moves on, submitting on the button. `Shift-Enter` is whatever the terminal sends: one whose config maps it to `ESC CR` has made it an Alt-Enter, which `input`'s spec `enter_and_its_combinations_as_terminals_send_them` pins. |

## What every component guarantees

It stays inside its clip, owns its ground, has an exact width, never panics on any input, takes
`now` as an argument, has snapshots at wide, natural and too-narrow sizes, and has its entries
in the gallery (`examples/gallery.rs`: a public component without one fails a test). The crate docs
(`src/lib.rs`) state each rule; the repo's `CLAUDE.md` says why each exists, which tool checks
which claim, and what "done" means for a change here.

## The run loop

`run::run(&mut term, parser, &mut app, clock)` drives an `App` until it ends; the module docs
(`src/run.rs`) hold a whole small app. An app is four answers:

| The loop asks | The app answers |
|---|---|
| `frame(now, &screen)` | the `Grid` for `now` at `screen.size()`, plus bytes to send after the cells (image placements) |
| `next(now, &mut screen)` | `Next::Sleep(wake)`: nothing to draw until something happens or the wake's time; or `Next::End(result)` |
| `input(event, now, &mut screen)` | nothing: it takes the key, click, paste or focus change; a frame follows |
| `watch()` and `woke(fd, now, &mut screen)` | the fds to wake for, and for one that is readable, how soon its news needs a frame: `Redraw::Now`, `By(time)` or `No` |

The rules, and why each holds:

- **Time is an argument.** Only `run` reads the clock; the app is handed `now`. Why: a turn at
  a given time with given input is the same turn every time, so a test needs no terminal and
  never sleeps.
- **A timer is a frame, not an event.** The app names a time in `Next::Sleep` and gets a
  `frame` call at it. Why: what moves with time is drawn from `now` already, so the frame is
  the only place a tick is needed, and a settled app that names no time costs no CPU.
- **The loop owns what is on screen.** It keeps the last grid, writes the difference, and
  redraws whole after a resize or `screen.repaint()`. The app sends anything else (an image to
  take down, mouse reporting on or off) through `screen.send` and `screen.mouse`, never to the
  terminal. Why: `grid::diff` is only right when its idea of the screen is, and one owner keeps
  it so.
- **`Redraw::By` and `No` are how a burst of file changes stays cheap.** A watched fd whose
  news can wait does not get a frame per change; a key always gets one at once. Why: a dataset
  appended to ten times a second would otherwise redraw the pane ten times a second.
- **The terminal is the caller's.** The caller enters it, may probe it before the loop (and
  hands over the `Parser` that read the replies, so a sequence cut in half there ends in the
  loop), and restores it by dropping it. Why: what happens before the first frame and after
  the last differs per app; the loop is the part that does not.
- **SIGTERM and SIGHUP end `run` with `Ok(None)`**, after the frame in progress. Why: an app
  that forgot to ask `term::terminated()` would hold the terminal in raw mode until killed.

## Testing an app, and the terminal

Two halves, each with a model in the tests of its file:

- **What the app does over a session: `run::Loop`.** It is `run` without the terminal and the
  clock. Build one with a size, call `frame(&mut app, now)`, then hand it what a terminal
  would have delivered as a `term::Polled` (input bytes, a new size, a readable fd) with
  `woke(&mut app, polled, now)`; when that returns true, call `frame` again. Read the result
  two ways: `screen().shown()` is the grid on screen, for `Grid::to_styled_text` and
  `assert_lines`; `take_output()` is the bytes a terminal would have been sent. `Stage` in
  `run.rs` feeds those bytes to the model terminal (`grid::oracle::Vt`) after every turn and
  requires it to show the grid. Why this and not a pty for everything: time. The Esc key is
  decided 30 ms after its byte, a held redraw by a deadline; with `now` in the test's hand both
  are exact, and nothing waits.
- **What a terminal is sent and reports: a pty.** `term::pty::Pty` (tests only) opens one;
  `pty.enter(modes)` is a real `Terminal` on its slave, `type_in` and `written` are the
  emulator's side, `resize` changes the window. Use it for entering and leaving (the sequences,
  raw mode, the modes as `Vt::modes()` reads them back), a panic, a hang-up, and `run` end to
  end with the input typed ahead. Why it holds a lock: SIGWINCH is the process's, so a test
  that resizes would repaint the terminal of a test running beside it.
- **A new escape sequence is taught to `Vt` first.** It panics on any it does not know. Why:
  the model terminal is what says the bytes mean what the code thinks; a sequence it skipped
  would be a claim nobody checked.

## Plots as pictures

A line drawn in braille has 2x4 dots a cell; the same line as a picture has the screen's own
pixels (10x27 a cell on luna's Ghostty), anti-aliased. So a plot can draw its marks (lines,
points, columns, filled areas, grid lines) as one picture and keep its labels, legend and
title as terminal text, which stays crisp, selectable and themed with everything else:

```rust
let marks = Render::Auto.on(reported).marks;           // pixels | cells, and `why`, from what the terminal said
let st = PlotStyle::new(&palette).marks(marks);
// in `App::frame`:
let picture = LinePlot::new(&series).draw(&mut grid.pen(ground, clip), rect, &st);   // Some(..) in pixels
Frame { grid, after: String::new(), pictures: picture.into_iter().map(|p| p.shown("latency")).collect() }
```

- **The choice is explicit.** `Render` is the setting (`auto`, `pixels`, `cells`); `on` turns
  it into marks from a `Reported` (did the terminal answer the kitty graphics query, what
  cell size did it give) and returns the reason beside them. Nothing is guessed: without a
  reported cell size a picture cannot be sized, and the plot draws cells.
- **Labels sit on rows, so the scale is fitted to rows.** In pixels a labelled value lies
  exactly on the centre line of its label's row, where its grid line is drawn. The price is
  a looser scale: the data fills 0.85 of the picture's height on average and 0.45 at worst
  (ran, 4000 random ranges, 5 rows and up).
- **The cells under a picture are blank on the plot's ground**, so `diff` never writes
  there, and the loop can tell when another layer (a toast, a tint) wrote over them
  (`Placed::uncovered`): the picture then gives way to the largest rectangle still its own.
- **The run loop owns the pictures on screen, as it owns the cells.** A frame names its
  pictures (`Frame::pictures`, each a `Shown`: a key, and where the grid it was drawn into
  sits and shows through); the loop syncs them after the cells in the same update, sends
  them again after a whole redraw, and takes them down when it ends.
- **`Layer` is what it syncs with, at the least cost**: pixels go once per change,
  zlib-compressed, under an id that stays the same, so new pixels replace the old in place
  with no blank moment; a move or a cut by a scrolling window is a placement of about 50
  bytes; a picture that left is deleted. A model terminal in `image.rs` checks the bytes of
  3000 random frames.

Measured on luna (ran 2026-12-15, release build, `plots --measure 90x8` and `60x8`: a line
plot, two series of 240 points, medians of 200; draw is the plot into its grid and picture,
emit is `diff` plus `Layer::sync` with compression):

| size, marks | draw | emit | first frame | new data | moved a row |
|---|---|---|---|---|---|
| 90x8, cells (braille) | 57 µs | 23 µs | 2,634 B | 1,362 B | 2,326 B |
| 90x8, pixels at 10x27 px a cell (870x162 px) | 725 µs | 597 µs | 56,814 B | 55,755 B | 428 B |
| 90x8, pixels at 20x54 px a cell (1740x324 px) | 2,133 µs | 1,993 µs | 144,941 B | 144,258 B | 428 B |
| 60x8, cells (braille) | 42 µs | 15 µs | 1,917 B | 751 B | 1,744 B |
| 60x8, pixels at 10x27 px a cell (570x162 px) | 615 µs | 454 µs | 44,197 B | 43,468 B | 420 B |

A picture costs 40 to 60 times the bytes of cells each time its data changes, and a fifth
to a quarter when it only moves. That is fine for a plot that updates every few seconds and
wrong for one that animates every frame: use `cells` there. `BarChart`, `Heatmap` and
`Sparkline` are made of whole cells and draw the same in both.

Checked in Ghostty 1.4.1-dev bare and under Zellij 0.46.1 (ran: the goldens in
`tests/shot/`). Not run anywhere else: kitty itself, WezTerm, tmux. A terminal that does not
answer the graphics query gets cells from `auto`, by construction.

## Running it

All commands run from the repo root; the tools enter the flake's dev shell by themselves.

```sh
tools/check            # the gate: fmt and clippy on vellum, every test in the workspace
tools/check --shots    # the same, then the sheet, the plots fixture and the monitor example against the golden shots in tests/shot/
tools/check --gallery  # the same, then every component's picture against its approved golden

# the gallery: every public component at three widths and in its states, as pictures on one page
tools/gallery          # writes target/gallery/index.html; the repo's CLAUDE.md has the review loop
tools/gallery --publish DIR   # the same, then copies the page and its pictures to a directory a web server serves
nix develop -c cargo run -p vellum --example gallery   # the same stages in your own terminal

# the glyph and image sheet: every symbol class vellum draws, in a real terminal
nix develop -c cargo run -p vellum --example sheet
nix develop -c cargo run -p vellum --example sheet -- --widths   # vellum's cell counts against the terminal's

# the sheet as a PNG, drawn by a headless Ghostty: for a session that cannot see a terminal
nix develop -c cargo build -p vellum --example sheet
tools/shot -o /tmp/sheet.png --size 100x38 -- sheet

# the plots fixture: six plots in pixels or cells (m switches, n steps the data, j/k scroll)
nix develop -c cargo run -p vellum --example plots              # auto: what the terminal reported decides
nix develop -c cargo run -p vellum --example plots -- cells     # or pixels
nix develop -c cargo run --release -p vellum --example plots -- --measure 90x8   # the table above

cargo test -p vellum -- --ignored    # the open questions: specs that fail until someone decides
```

On a machine that kills a session at a memory limit, run cargo under a cap, as the repo's
`CLAUDE.md` shows; `tools/check` and `tools/shot` cap themselves.
