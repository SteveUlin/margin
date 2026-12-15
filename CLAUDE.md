# margin

A Rust workspace: `crates/vellum` is the terminal UI toolkit, `crates/margin` the pane and CLI
built on it. `README.md` says what it does; the reference ships in the binary (`margin help`).

- **Use `jj`, never `git`.** Why: the repo is a Jujutsu repo; git commands fight its working-copy
  commit.
- **Tools come from the flake** (`flake.nix`, loaded by direnv). luna has no global cargo,
  python or sway: run things as `direnv exec . <cmd>` or `nix develop -c <cmd>`, and add a
  missing tool to the dev shell, not to the machine.
- **Run cargo and nix builds under a memory cap**, for example
  `systemd-run --user --wait --pipe -q -p MemoryMax=6G -d nix develop -c cargo build -p vellum --example sheet`.
  Why: a Claude session's unit is killed at 4 GB, and a build inside it takes the session down.

## Seeing what vellum draws: `tools/shot`

**Intent.** A session cannot see a terminal, and what vellum writes is not what sulin sees:
Ghostty picks fallback fonts, sizes Nerd Font icons by what follows them, draws box and block
glyphs itself and decodes the image protocol, and Zellij re-renders all of it in between.
`tests/e2e/shot.py` paints an escape stream with a Python emulator and one font, so it shows
what vellum asked for. `tools/shot` shows the result: it runs the command in the real Ghostty
(the build pinned in `flake.nix`, sulin's `~/.config/ghostty/config`), optionally under the
real Zellij (the one on PATH, his `config.kdl`, the repo's `zellij/margin.kdl`), on a private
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
  `dclick:`, `scroll:COL,ROW,N`, `drag:`, `resize:COLSxROWS`, `wait:MS`, `shot:PATH`. Keys go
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
`MARGIN_MOTION` pass through).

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
cursor advance of each sample and prints it beside vellum's count.

`tests/shot/` holds the shots of 2026-12-15: `sheet.png` and `sheet-zellij.png` (goldens),
the text of `sheet --widths` bare and under Zellij, and `demo-zellij.png`, the demo board in
`margin view` under Zellij with its image unfolded (a look, not a golden: it shows a clock).
After changing vellum, compare:

```sh
tools/shot -o /tmp/sheet.png --size 100x38 --compare tests/shot/sheet.png -- sheet
tools/shot -o /tmp/sheet-zj.png --size 104x44 --zellij --compare tests/shot/sheet-zellij.png -- sheet
```

A difference is not a failure by itself: Read the diff image, decide whether the change is
the one you meant, and `--bless` when it is.

### What the harness does not show (known gaps)

- **It is luna's view of sulin's terminal.** Ghostty is the rev luna's system flake pinned on
  2026-12-15 (1.4.1-dev c390e71) and the config is luna's `~/.config/ghostty/config`. The
  Ghostty sulin types at runs on another machine; its version, config and fonts were not
  visible when this was built. Zellij is luna's (0.46.1), which is the one his sessions use.
- **Fallback fonts are pinned** to the config's family (VictorMono Nerd Font), Noto Color
  Emoji and Noto Sans CJK, plus Ghostty's built-ins. A codepoint with no face in those draws
  as `�` here (2026-12-15: ✘, ⬢, Thai, Devanagari, a few combining sequences), and may draw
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
- **Anything that shows a clock** ("2m ago") changes between runs; a golden needs a fixture
  without one.
