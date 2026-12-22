# kinds: a block kind of your own: one Rust type, a margin binary that knows it, tests with margin::lines

margin's block kinds (`status`, `row`, `table`, `plot`…) are built in. When none of them draws
what you need, add a kind of your own: one type in your own crate, and a binary that is a whole
margin (every command, the daemon, the pane) that also knows it. You do not fork margin, and
nothing is loaded at run time. The kind is checked, listed by `margin schema` and drawn like a
built-in one.

The example this page follows is in the repository: `examples/burndown`, a `burndown` kind (the
work left each day of a sprint against the line to zero).

## Add a block kind

```rust
// src/main.rs
use margin::vellum::{pen::Pen, style::Style};
use margin::{kind, Block, Ctx, Drawn, Kind, KindSchema, Ty};

struct Gauge;

impl Kind for Gauge {
    fn schema(&self) -> KindSchema {
        kind("gauge")
            .about("a value against a limit")
            .field("value", Ty::Num, "how much is used")
            .field("limit", Ty::Num, "how much there is; more than 0")
            .field("label", Ty::Text, "text at the left")
            .target()  // enter or a click opens it, as on a status row
            .actions() // keys that append events for a handler
    }
    fn check(&self, b: &Block) -> Result<(), String> {
        match b.num("limit") {
            Some(l) if l <= 0.0 => Err(format!("limit must be more than 0, got {l}")),
            _ => Ok(()),
        }
    }
    fn draw(&self, pen: &mut Pen, b: &Block, cx: &Ctx) -> Drawn {
        let a = cx.area;
        let tail = format!("{}/{}", b.num("value").unwrap_or(0.0), b.num("limit").unwrap_or(1.0));
        pen.put(a.x, a.y, b.s("label"), Style::fg(cx.p.fg));
        pen.put((a.x + a.w).saturating_sub(tail.len() as u16), a.y, &tail, Style::fg(cx.p.grey1));
        Drawn::default()
    }
}

static GAUGE: Gauge = Gauge;

fn main() {
    margin::run_with(&[&GAUGE])
}
```

```toml
# Cargo.toml
[package]
name = "margin-gauge"
edition = "2021"

[dependencies]
margin = { git = "https://github.com/SteveUlin/margin" }   # or { path = "../margin/crates/margin" }
```

Use vellum through `margin::vellum`, never as a dependency of its own: then the two always match.

```sh
cargo build --release
target/release/margin-gauge new disk <<< '{"blocks": []}'
target/release/margin-gauge add disk - gauge g value=3 limit=10 label=disk
target/release/margin-gauge schema gauge   # its fields, after the built-in kinds
target/release/margin-gauge view disk
```

What the trait asks, beyond `schema` and `draw`:

- **`check`**: what the field types cannot say (a range, two fields that exclude each other).
  Every write runs the field types, then `check`; the error starts with what is wrong, and margin
  puts the block's id in front of it.
- **`rows`**: how many rows the block needs at `cx.area.w` cells. Default 1, and margin keeps it
  between 1 and 200.
- **`focusable`**: whether `j`/`k` and a click stop on it. Default: it has a `target` or
  `actions`.
- **`one_line_when_stale`**: whether a stale block (`as_of` and `stale_after`) is cut to its first
  row (`cx.cut` is set when it is). Default: it stays whole, greyed.

`Ctx` holds what a kind may read while it draws: `area` (where to draw), `p` (the palette),
`now` and `wall` (the frame's time and the clock's), `m` (motion), `focused` and `cut`. A kind
is a leaf: it holds no children, and it stands where a `text` may (a section, a `columns` cell),
never in a `table` or a `graph`.

A kind's name is lowercase letters, digits and `-`, and none of margin's own. A binary whose
registration is wrong (a name taken, a kind twice, a field named `id`) stops before any command,
with one line on stderr and exit 2.

## The rules a kind keeps

The same rules as every component margin draws, for the same reasons:

- **Stay in the area.** The pen is clipped to `cx.area`, so a cell written outside it never shows.
  Lay out on `area.w` all the same: text cut by the clip is cut without an ellipsis.
- **An exact width, whatever the width.** Draw something sensible at every `area.w` from 0 up:
  the pane is 200 columns and more as a rule, so say what your kind does with the room (a line of code is
  a row; a drawing 200 cells wide is seldom better than one of 90), and a small pane must not break it.
- **Never panic.** A field may be missing, a list empty, a number huge, zero or negative. A panic
  takes the whole pane down, and every other block with it.
- **Never read a clock.** Use `cx.now` and `cx.wall`. Why: a frame at a given time is then the
  same frame every time, so a test can pin it and a picture can be compared.
- **Draw on the row's ground.** margin fills the area with it before `draw`, and `pen.put` writes
  on it: the focus and the stale grey show without the kind knowing either. Set only a style's
  ink (`Style::fg`), and take colours from `cx.p`, so a kind looks like the rows around it.
- **Ask for a tick only when something moves.** `Drawn { tick: Some(1.0) }` asks for a frame a
  second; the default asks for none, and a settled pane then costs nothing.

## Test it with `margin::lines`

`margin::lines(&KIND, block_json, width)` draws a block of the kind as the pane draws it, as text,
with no store, no registry and no terminal. The block is checked as a write would check it (field
types, `check`, `actions`), so a wrong block is an `Err` with the message a user would get. It is
drawn unfocused at a fixed time (2026-01-01T00:00:00Z), so a block whose `as_of` and `stale_after`
make it stale then is its stale form. The area runs from cell 1 to `width - 2`; each row ends at
its last character drawn.

```rust
#[test]
fn three_widths() {
    let b = r#"{"value": 3, "limit": 10, "label": "disk"}"#;  // type and id default to the kind's and "x"
    assert_eq!(margin::lines(&GAUGE, b, 30).unwrap(), vec![" disk                    3/10"]);
    for w in 0..120 {
        for l in margin::lines(&GAUGE, b, w).unwrap() {
            assert!(l.chars().count() <= w as usize);
        }
    }
}
```

Test the wide, the natural and the too narrow width; empty lists and huge or negative numbers
(through JSON); NaN by calling your own drawing helpers (JSON cannot hold one); and a seeded fuzz
over all of them. `examples/burndown/src/main.rs` has each, and `examples/burndown/tests/cli.rs`
runs the binary itself on a store of its own.

## Install it as `margin`

The daemon, handlers and watch sources run margin by the path it records for itself, and a pane
re-opens with the binary that started it. So use one binary for a store: yours, under the name
`margin`.

```sh
target/release/margin-gauge pin                     # copies this build to <home>/bin/margin
margin --version                                    # its second line: kinds: gauge
```

Pinning works as for margin itself (`margin help setup`): open panes and the daemon move to it.
A later `margin pin` from a stock build replaces it, and then the kind is unknown again.

## A board read by a margin without the kind

A stock binary, or one built with other kinds, keeps your blocks and never loses them:

- **Drawn** as one warning row: `⚠ gauge g · a kind this margin was not built with`. It takes the
  focus, so the detail panel shows its fields.
- **Carried**: a write that leaves the block as it is stored passes, so `set` on a neighbour,
  `move`, `rm` of another row and a whole-document write that includes it unchanged all work.
- **Refused**: creating a block of the kind, or changing one: `g: this margin does not know the
  kind "gauge", so it cannot check a change to it; use the binary that registered it`. A typo of a
  built-in kind still gets "did you mean".
- **`margin doctor`** names the boards that hold kinds this binary does not know.

## Not there yet

- **Datasets**: a kind cannot read a `margin data` dataset; its numbers come from its fields.
- **Click targets inside a block**: a click anywhere on it opens its `target`; there is no second
  button.
- **Keys of its own**: keys come from `actions` (an event for a handler), not from the kind.
- **Children**: a kind cannot hold other blocks (no containers).
