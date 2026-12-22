# build: write code that writes to margin, extends it, or draws with vellum: which piece, the smallest one that works, the traps

You are writing a program, not keeping a pane. (To use a pane in a chat, the skill is enough:
`margin claude skill`.)

## The model in six sentences

A **board** is a document of typed blocks, each with an `id`; a **project** holds boards and one
append-only **event log**. Programs write *state*: "these are the rows now"; margin compares by id,
animates what changed and writes nothing when nothing did. The pane only reads and draws: it runs
no code of yours. What a person does there is an **event** with a `seq`, and your code answers events.
The **daemon** runs commands for you: a *source* on a timer, a *handler* for an event. Every row
says how long it stays true, so a program that dies leaves grey rows, not lies.

## Which piece

| you want | build | read next |
|---|---|---|
| one fact kept current | a **source**: a command that prints one state | `watches`, "Write a source" |
| a whole set of rows kept current | a source that runs `margin apply --replace` as an **owner** | `integrate`, "A fetcher on a timer" |
| a key on a row that does something | an `actions` entry and a **handler** | `handlers` |
| rows from a program with its own loop | an **owner**: `margin apply B --as NAME` | `integrate`, "Own rows on a board" |
| numbers that change every few seconds | a **dataset** and a `plot` bound to it | `dashboards`, "Numbers that change often" |
| a tool that reads what was decided | `margin events --cursor`, `margin wait`, `--json` | `contract` |
| a shape no block draws | a **kind**: one Rust type, your own margin binary | `kinds` |
| a terminal program of your own | **vellum**, without margin | "Draw with vellum" below |

Start at the top of the table and stop at the first row that fits. **Why:** each row down is more
code to own, and the first four need no Rust and no process that stays up. `margin schema` lists the
blocks; `margin example services` prints a whole board with its script.

## The smallest board that keeps itself

Copy, run, then change the script. Work in a store of its own until it does what you want.

```sh
export MARGIN_HOME=$(mktemp -d) MARGIN_PROJECT=try        # your own store: nobody's boards are touched
cat > load.sh <<'EOF'
#!/bin/sh
# load.sh LIMIT: the machine's load. One JSON object: state, text, result.
load=$(cut -d' ' -f1 /proc/loadavg) || exit 11            # 11: cannot tell now, ask again
state=ok; awk "BEGIN{exit !($load > $1)}" && state=fail
printf '{"state":"%s","text":"load","result":"%s of %s"}\n' "$state" "$load" "$1"
EOF
chmod +x load.sh
margin new box --title "This machine" --purpose "Is it safe to start a build?" </dev/null
margin source add load --every 30s -- ./load.sh           # the kind of watcher
margin watch add box load load 8 --for never              # one row of it: LIMIT is 8
margin source run load 8                                  # what one run prints and what it becomes
sleep 2; margin render box                                # the board as text, 200 columns wide
```

A set of rows is the same source with one step more: it writes the rows as their **owner**, then
prints the object for its own row, the summary. When the checks stop, all of it greys.

```sh
cat > disks.sh <<'EOF'
#!/bin/sh
# every disk as a row, the fullest first; then the summary's own state
rows=$(df --output=target,pcent -x tmpfs -x devtmpfs -x efivarfs | jq -Rn '
  [inputs | select(startswith("/")) | capture("(?<at>.*?) +(?<pct>[0-9]+)%") | .pct |= tonumber] | sort_by(-.pct)
  | map({type: "row", id: ("disk-" + (.at | gsub("[^a-z0-9]+"; "-") | .[:50])), parent: "disks", text: .at, aside: "\(.pct)%",
         glyph: (if .pct > 90 then "fail" else "done" end), as_of: "now", stale_after: "15m"})') || exit 11
[ -z "$MARGIN_BOARD" ] || printf '%s' "$rows" | "$MARGIN_BIN" apply "$MARGIN_BOARD" --as df --replace >/dev/null || exit 1
printf '%s' "$rows" | jq -c '{state: (if any(.glyph == "fail") then "fail" else "ok" end), text: "disks", result: "fullest \(.[0].aside)"}'
EOF
chmod +x disks.sh
margin add box - section disks title=Disks                # the layout is yours, its rows are the source's
margin owner add df --board box --owns disk
margin source add disks --every 5m -- ./disks.sh
margin watch add box space disks --for never
sleep 2; margin render box
```

- **`--for never`** on a standing board. **Why:** a watch stops asking after a day unless told otherwise.
- `margin source run disks` shows the summary only: it names no board, so nothing is written. Look at
  the board, and at `margin watch ls box` when a row does not come.
- What needs somebody goes first: sort by urgency in the script, since the pane draws the order it gets.

Done trying: `margin watch rm box load`, `margin watch rm box space`; the daemon leaves once nothing is watched.

## Conventions, and what each one protects

- **Print the whole state, never a change to it.** No memory in the script, no deletes to forget.
- **An id names the thing, not its place**: `pr-412`, not `row-3`. A click, a note and an animation
  follow the id; one that moves to another row takes them along to the wrong one. At most 64
  characters, so a path needs its last parts only.
- **Ids start with the owner's prefix** (`--owns disk` allows `disk` and `disk-…`). Two writers can
  then never overwrite each other; margin refuses it.
- **Write times, not ages**: `"since": "2026-12-01T10:00:00Z"`. The pane counts; an age in text
  rewrites the board every run.
- **Say how long it stays true**: `"as_of": "now", "stale_after": "10m"`, about three missed runs.
- **A command answers an event, never a click.** Delivery is at least once, so running twice on one
  `seq` must be safe.
- **What a person decided is theirs.** Read it (`margin show B --json`, `.state.decisions`); don't
  write over the block to change it.
- **Ask for attention once.** A state that needs somebody is a row that stands there (`fail`,
  `waiting`). No repeated toasts, no reminders.
- **Write for a wide pane that is read at a glance.** The pane is 200 columns and more: a line of code is
  one row, and prose keeps a measure of 92 cells however wide the pane is. The first words of `text` carry the
  meaning; `aside` and `result` are a few words. `margin render B` before you call it done.

## Draw with vellum

vellum is the toolkit margin draws with, and knows nothing about margin. You draw a whole frame from
your state each time; it writes only the cells that changed. Two dependencies on the same repository
always match: `vellum = { git = "https://github.com/SteveUlin/margin" }` for a program of its own,
`margin::vellum` (never `vellum` as well) inside a kind.

```rust
use vellum::color::EVERFOREST;
use vellum::input::{Event, Key, Parser};
use vellum::parts;
use vellum::run::{self, App, Frame, Next, Screen};
use vellum::term::{Modes, Terminal};
use vellum::text::truncate;
use vellum::{Grid, Rect, Style};

/// A pure function of its arguments: the state, where, and `now` when it moves.
fn draw_job(pen: &mut vellum::pen::Pen, r: Rect, name: &str, done: f32) {
    let p = &EVERFOREST;
    pen.fill(r); // own every cell of the rectangle, blanks too
    let right = format!("{:>3.0}%", done * 100.0);
    let x = r.right().saturating_sub(5);
    let name = truncate(name, x.saturating_sub(r.x + 1) as usize); // measured in cells, cut with …
    pen.put(r.x, r.y, &name, Style::fg(p.fg));
    pen.put(x, r.y, &right, Style::fg(if done >= 1.0 { p.green } else { p.yellow }));
}

struct Jobs {
    done: f32,
    quit: bool,
}

impl App for Jobs {
    type End = ();
    fn frame(&mut self, _now: f64, screen: &Screen) -> Frame {
        let size = screen.size();
        let mut g = Grid::new(size.cols, size.rows);
        let area = g.area();
        let pen = &mut g.pen(EVERFOREST.bg0, area);
        pen.fill(area);
        draw_job(pen, Rect::new(1, 1, size.cols.saturating_sub(2), 1), "build release", self.done);
        parts::help_line(pen, 1, size.rows.saturating_sub(1), &[("space", "work"), ("q", "quit")], &EVERFOREST);
        g.into()
    }
    fn next(&mut self, _now: f64, _screen: &mut Screen) -> Next<()> {
        // nothing moves by itself: sleep until a key, at no cost
        if self.quit { Next::End(()) } else { Next::Sleep(Default::default()) }
    }
    fn input(&mut self, event: Event, _now: f64, _screen: &mut Screen) {
        match event {
            Event::Key(Key::Char(' '), _) => self.done = (self.done + 0.1).min(1.0),
            Event::Key(Key::Char('q'), _) => self.quit = true,
            _ => {}
        }
    }
}

fn main() -> std::io::Result<()> {
    let mut term = Terminal::enter(Modes::default())?;
    let clock = std::time::Instant::now();
    run::run(&mut term, Parser::new(), &mut Jobs { done: 0.0, quit: false }, || clock.elapsed().as_secs_f64())?;
    Ok(())
}

#[test]
fn a_job_at_three_widths() {
    let row = |w: u16| {
        let mut g = Grid::new(w, 1);
        let r = g.area();
        draw_job(&mut g.pen(EVERFOREST.bg0, r), r, "build release", 0.4);
        g.to_text()
    };
    vellum::grid::assert_lines(&row(30), &["build release             40%"]);
    vellum::grid::assert_lines(&row(14), &["build r…  40%"]);
    vellum::grid::assert_lines(&row(4), &[" 40%"]);
}
```

What it holds you to, each with its reason: stay inside the pen's clip (the next cell is a
neighbour's); fill your rectangle first (an unpainted blank shows what was there before); measure with
`text::width`, never `len()` (one wide character shifts the row); draw less instead of panicking on a
zero width or a NaN (a panic takes the terminal with it); take `now`, never read a clock (a
frame at a given time is then the same frame, so a test can hold it).

When it narrows, drop the ornament first (a bar, a rule), then cut the name, and keep the state or the
number to the last: that is what somebody glances for. The palette is `vellum::color::EVERFOREST`: `fg` for what is
read, `grey1` for what is beside it, `bg0` the ground, `red` `yellow` `green` `purple` for state;
`cargo doc -p vellum --open` has the rest.

How it should look, if it is to sit beside margin: one ground, one ink, and colour only for state
(green done, yellow running, red failed, **purple is the reader's own**: what waits on them or what
they chose). Weight before colour, a quiet word before a filled pill, whole words before a glyph
that must be learned. Nothing moves unless something is running.

## Check it with your eyes

Tests hold the text; only a picture shows a wrong glyph, a grey you cannot read, a row that shouts.

1. **As text**: `margin render B` (200 columns and 40 rows, unless `--width` and `--height` say more). For a kind, `margin::lines`; for vellum,
   `Grid::to_text`, and `to_styled_text` when the colour is the point.
2. **At a fixed time**: `margin render B --now 2026-12-01T10:07:00Z`, or `MARGIN_NOW` for writes too. Ages
   and timers then draw the same every run.
3. **As a picture**, in a checkout of the repository: `tools/shot -o out.png --size 220x50 --scale 2 --
   margin view B` runs the real terminal off screen, with the environment you give it (`MARGIN_HOME`,
   `MARGIN_MOTION=off`); `--do type:j --do click:10,5` plays keys and clicks first. Open the picture and look at it.
4. **The empty, the broken and the late**: no rows, a source that exits 1, a row past its
   `stale_after`. Those are the boards people meet on a bad day.

## Traps

- **Your shell's directory picks the project.** Cron, a service or another directory gets another one:
  pass `--project NAME`, or set `MARGIN_PROJECT`.
- **`new` creates, everything else refuses a missing board.** Create it once, outside the loop.
- **`--replace` with an empty stdin is refused**, since a crashed script prints nothing too. No rows
  left: print `[]`.
- **A relative script path is resolved where `source add` or `handler add` ran**, and so is PATH.
- **A board holds no logic.** No computed fields, no conditions: compute in the script, write the result.
- **Don't scrape `margin render` or the store's files.** `--json` output is the promise
  (`margin help contract`); the drawing changes whenever it can be better.
- **In margin's own checkout**, `cargo test` and `cargo run` refuse the real store on purpose: give a
  test its own `MARGIN_HOME`. The repository's `CLAUDE.md` has the rules for changing margin itself.
