# vellum

vellum is the terminal UI toolkit `margin` draws with: a cell grid that writes only what
changed, text measured in terminal cells, and components (rules, badges, tables, plots, frames)
that draw into the grid from one theme. It depends on no TUI framework and knows nothing about
its consumer. An app draws a frame into a `Grid`, and `grid::diff` turns the previous frame
into the next with the fewest escape sequences, inside synchronized output.

## Module map

Bottom up; each file's `//!` header says more.

| Module | What it does |
|---|---|
| `term` | Raw mode, alternate screen, size, SIGWINCH, a poll loop over stdin and extra fds; restores the terminal on drop and on panic. |
| `input` | Bytes to events: keys (legacy and kitty protocol), SGR mouse, paste, focus, terminal replies. |
| `style`, `color` | A cell's style and its minimal SGR transition; 24-bit colours, blending, the palettes. |
| `text` | `clean` (the one normalisation on the way into a grid: NFC, soft hyphens dropped, a tab made one space), grapheme clusters, cell widths as Ghostty counts them, wrap and truncate. Every width comes from here. |
| `grid` | The cell grid: `put`, `fill`, `tint`, `blit`, and `diff`, the only code that writes escape sequences. Also the test tools: `to_styled_text`, `assert_lines`, and the `diff` oracle. |
| `layout` | `Rect`, insets, and splits by fixed, percentage and fill constraints. |
| `anim` | Tweens, closed-form springs and a wake clock; time is an argument, never read. |
| `retained` | Per-id state that survives a rewrite of the document: reconcile, insert and remove animations. |
| `pen` | `Pen`: a grid, a clip and a ground as the one thing a component writes through (`g.pen(ground, clip)`). |
| `parts` | Drawing primitives: pill, tag, token, help line, progress bar, sparkline, rule, frame, status bar. Each takes a `Pen`; a pill names its colours in `Pill { fill, ink }`, a gradient in `Ramp { from, to }`. |
| `widgets` | Dashboard pieces from one `Theme`: labelled rule, name badges, run strips, table. |
| `plot` | Sparklines, heat strips, bar, column and line charts, histograms, scatter, on braille or blocks. |
| `image` | PNG loading, kitty graphics placement, and the halfblock fallback. |
| `keymap` | Vim-style key sequences with counts and a timeout, generic over the app's actions. `keys` parses a binding (`gg`, `<C-d>`, `<F5>`, `<S-Tab>`); a `<Name>` that names no key is a `KeyError` naming the binding and the name. |

## What every component guarantees

It stays inside its clip, owns its ground, has an exact width, never panics on any input, takes
`now` as an argument, and has snapshots at wide, natural and too-narrow sizes. The crate docs
(`src/lib.rs`) state each rule; the repo's `CLAUDE.md` says why each exists, which tool checks
which claim, and what "done" means for a change here.

## Running it

All commands run from the repo root; the tools enter the flake's dev shell by themselves.

```sh
tools/check            # the gate: fmt and clippy on vellum, every test in the workspace
tools/check --shots    # the same, then the sheet against the golden shots in tests/shot/

# the glyph and image sheet: every symbol class vellum draws, in a real terminal
nix develop -c cargo run -p vellum --example sheet
nix develop -c cargo run -p vellum --example sheet -- --widths   # vellum's cell counts against the terminal's

# the sheet as a PNG, drawn by a headless Ghostty: for a session that cannot see a terminal
nix develop -c cargo build -p vellum --example sheet
tools/shot -o /tmp/sheet.png --size 100x38 -- sheet

cargo test -p vellum -- --ignored    # the open questions: specs that fail until someone decides
```

On a machine that kills a session at a memory limit, run cargo under a cap, as the repo's
`CLAUDE.md` shows; `tools/check` and `tools/shot` cap themselves.
