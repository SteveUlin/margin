//! gallery: every public component of vellum, each at three widths (wide, natural, too narrow)
//! and in its notable states, at one fixed time. `tools/gallery` shoots these pages in the real
//! terminal, cuts one picture per stage and builds the page a reviewer scrolls; this file is the
//! list of what is shown and the one place a callsite is written.
//!
//!     cargo run -p vellum --example gallery             # n and p turn the page, q quits
//!     cargo run -p vellum --example gallery -- --zellij # only the entries shot under Zellij too
//!     cargo run -p vellum --example gallery -- --manifest   # what tools/gallery reads (JSON)
//!     cargo run -p vellum --example gallery -- --list
//!     cargo run -p vellum --example gallery -- --at 0.6 # the same pages 0.6 s later (motion)
//!
//! How to read a stage. Each one is a component drawn through a clip, with one cell of mat
//! around it:
//! - the component is given the ground `GROUND`; the mat is darker, so the cells a component
//!   painted stand out from the ones it left alone;
//! - a magenta cell is a cell the component owns and did not paint (the "owns its ground" rule
//!   of the crate docs, broken); a painted cell in the mat is a write outside the clip. Both are
//!   counted in the manifest, so the page can say so without anyone looking;
//! - "too narrow" is a clip narrower than the component: what gives way there is the decision
//!   a picture is for.
//!
//! Adding a component: write its entries in `entries()`. The test
//! `every_public_component_has_an_entry` reads `src/` and fails on a public function that takes
//! a `&mut Grid` or a `&mut Pen`, or returns pieces, and has neither an entry nor a line in
//! `NOT_SHOWN` saying why.

use std::fmt::Write as _;
use std::sync::OnceLock;
use std::time::Instant;
use vellum::anim::Motion;
use vellum::color::{gradient, Palette, Rgb, EVERFOREST, LIPGLOSS_STATUS};
use vellum::controls::{self, Choice, Control, ControlTheme, Field, Focus, Form, Opts, Slider, TextArea, TextField, Toggle};
use vellum::grid::{Cell, Grid};
use vellum::image::{self, kitty_probe, Image, Picture, Reported, Shown};
use vellum::input::{Event, Key, Parser};
use vellum::layout::Rect;
use vellum::meter::{self, Meter, MeterStyle, Segment};
use vellum::mute::{self, Mute};
use vellum::parts::{self, Boxed, Corners, Pill, Ramp, Ring, Section, StatusBar};
use vellum::plot::{
    self, Bar, BarChart, Blocks, Bounds, Braille, ColumnChart, Heatmap, Histogram, LinePlot, Marker, Marks, PlotStyle, Render, Scatter, Series,
    Sparkline, XAxis,
};
use vellum::run::{self, App, Frame, Next, Screen};
use vellum::select::{self, Look, Selection};
use vellum::strip::{self, Inks, Lane as StripLane, Look as StripLook, Step};
use vellum::style::Style;
use vellum::term::{Modes, Terminal};
use vellum::timeline::{Lane, Span, Status, Timeline, TimelineStyle, Window};
use vellum::widgets::{self, Align, BarCell, Column, Outcome, Piece, PillCell, Slot, Theme, WhoOverride};

const P: &Palette = &EVERFOREST;
/// The ground every component is handed.
const GROUND: Rgb = EVERFOREST.bg0;
/// What is behind the stages: darker than `GROUND`, so an unpainted cell shows.
const MAT: Rgb = EVERFOREST.bg_dim;
/// A cell a component owns and left unpainted. Loud on purpose, and in no palette.
const BARE: Rgb = Rgb(214, 51, 170);
/// The one time everything is drawn at, with motion on: a flowing ring is caught mid-lap.
const NOW: f64 = 3.25;
const MOTION: Motion = Motion { on: true, slow: 1.0 };
/// Seconds after `NOW` this run draws at: `--at SECONDS`, 0 unless given. Every golden is the
/// frame at 0. `tools/gallery` shoots the pages again at later times to find the pictures that
/// move and to make their animations; a component still takes its time as an argument.
static AT: OnceLock<f64> = OnceLock::new();

fn shift() -> f64 {
    *AT.get().unwrap_or(&0.0)
}

/// The time the entries draw at: `NOW`, plus `--at`.
fn now() -> f64 {
    NOW + shift()
}

/// The timeline's clock, moved by `--at` as `now` is.
fn t_now() -> f64 {
    T_NOW + shift()
}

/// A token's flash: a click's acknowledgement fading over a second, then 0.6 s at rest, and
/// again. 0.6 at `NOW`, the frame the golden holds.
fn flash() -> f32 {
    (1.0 - (shift() + 0.4).rem_euclid(1.6)).max(0.0) as f32
}
/// The terminal grid a page is laid out for; `tools/gallery` shoots at this size.
const PAGE: (u16, u16) = (140, 64);
/// A cell's pixel size when no terminal says: Ghostty's with the font the harness pins.
const NOMINAL_CELL: (u16, u16) = (10, 26);
/// The terminal the manifest and the tests draw for: it shows images, at the nominal cell.
const NOMINAL: Reported = Reported { graphics: true, cell: NOMINAL_CELL };
const WIDTHS: [&str; 3] = ["wide", "natural", "too-narrow"];

/// Public functions the scan finds that have no entry, each with the reason.
const NOT_SHOWN: &[(&str, &str)] =
    &[("parts::section_row", "one row of a section's box: parts::section is drawn from it, row by row, and shows every row it draws")];

// ---------------------------------------------------------------------------------------------
// the stage

/// One picture: a clip with a cell of mat around it, and what the component did there.
#[derive(Clone)]
struct Stage {
    g: Grid,
    clip: Rect,
    /// The clip's origin and size, so a callsite reads `s.x, s.y, s.w`.
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    /// The terminal's cell in pixels (an image is fitted to its slot's pixel size).
    cell: (u16, u16),
    /// The marks a plot draws with where the terminal shows images: pixels at this terminal's
    /// cell size, and braille where it said no to graphics.
    pixels: Marks,
    /// The rectangle the component claims; `None` for one that draws over a caller's ground.
    own: Option<Rect>,
    /// Kitty placements: the slot and the escape sequence that fills it.
    kitty: Vec<(Rect, String)>,
    /// The pictures components drew in place of cells (a plot's marks in pixels), in this
    /// stage's coordinates.
    pictures: Vec<Picture>,
    /// The styled snapshot of the clip, before the mat was painted.
    text: String,
    /// Owned cells left unpainted, and cells painted outside the clip.
    bare: usize,
    spill: usize,
    notes: Vec<String>,
}

impl Stage {
    fn new(w: u16, h: u16, cell: (u16, u16)) -> Stage {
        let clip = Rect::new(1, 1, w, h);
        Stage {
            g: Grid::new(w + 2, h + 2),
            clip,
            x: 1,
            y: 1,
            w,
            h,
            cell,
            pixels: Render::Auto.on(Reported { graphics: true, cell }).marks,
            own: None,
            kitty: Vec::new(),
            pictures: Vec::new(),
            text: String::new(),
            bare: 0,
            spill: 0,
            notes: Vec::new(),
        }
    }

    /// The component drew a run on its row and returned the x after it.
    fn owns_row_to(&mut self, end: u16) {
        self.own = Some(Rect::new(self.x, self.y, end.saturating_sub(self.x), 1));
    }

    fn owns(&mut self, r: Rect) {
        self.own = Some(r);
    }

    /// Paint the clip with the ground, as the caller of a component that draws over one does.
    fn ground(&mut self) {
        self.g.fill(self.clip, Style::default().on(GROUND));
    }

    /// Lay pieces from the clip's origin. `exact` pieces were asked for the clip's width and
    /// own all of it; the others own what they are wide.
    fn put_pieces(&mut self, row: u16, ps: &[Piece], exact: bool) {
        let got = widgets::pieces_width(ps);
        widgets::put_pieces(&mut self.g.pen(GROUND, self.clip), self.x, self.y + row, ps);
        let w = if exact { self.w } else { got.min(u16::MAX as usize) as u16 };
        let owned = Rect::new(self.x, self.y + row, w, 1);
        self.own = Some(match self.own {
            Some(r) if row > 0 => Rect::new(r.x, r.y, r.w.max(w), row + 1),
            _ => owned,
        });
        if exact && got != self.w as usize {
            self.notes.push(format!("row {row} is {got} cells wide, {} were asked for", self.w));
        }
    }

    fn put_text(&mut self, t: &str) {
        let end = self.g.put_clipped(self.x, self.y, t, Style::fg(P.fg).on(GROUND), self.clip);
        self.owns_row_to(end);
    }

    /// The same three rows twice, for the second three to be muted (`mute::region`): bold title and body
    /// text with a dim note, a swatch of every accent and grey, and a pill beside a tag. Each
    /// row ends in a word saying which half it is in.
    fn palette_rows(&mut self) {
        self.ground();
        let c = self.clip;
        for half in 0..2u16 {
            let y = self.y + 3 * half;
            let mut pen = self.g.pen(GROUND, c);
            let x = pen.put(self.x, y, "✓", Style::fg(P.green).bold());
            let x = pen.put(x + 1, y, "Ship the cut", Style::fg(P.fg).bold());
            let x = pen.put(x + 1, y, "after review", Style::fg(P.fg));
            pen.put(x + 1, y, "· 2h", Style::fg(P.grey1));
            let mut x = self.x;
            for col in [P.red, P.orange, P.yellow, P.green, P.aqua, P.blue, P.purple, P.grey0, P.grey1, P.grey2, P.fg] {
                x = pen.put(x, y + 1, "██", Style::fg(col)) + 1;
            }
            let x = parts::pill(&mut pen, self.x, y + 2, "merged", Pill { fill: P.purple, ink: P.bg0 });
            let x = parts::tag(&mut pen, x + 1, y + 2, "3 open", P.aqua);
            let x = parts::pill(&mut pen, x + 1, y + 2, "failed", Pill { fill: P.red, ink: P.bg0 });
            pen.put(x + 1, y + 2, if half == 0 { "normal" } else { "muted" }, Style::fg(P.grey1).italic());
        }
    }

    /// Three rows of prose for a selection to lie over: plain ink, a code span in aqua, dim
    /// grey, a filled badge, and a wide glyph at the range's end.
    fn prose(&mut self) {
        let (ink, c) = (Style::fg(P.fg).on(GROUND), self.clip);
        let x = self.g.put_clipped(self.x, self.y, "Run ", ink, c);
        let x = self.g.put_clipped(x, self.y, "cargo test -p vellum", Style::fg(P.aqua).on(GROUND), c);
        self.g.put_clipped(x, self.y, " before a change.", ink, c);
        let x = self.g.put_clipped(self.x, self.y + 1, "src/select.rs:42 ", ink, c);
        let x = self.g.put_clipped(x, self.y + 1, "3 days ago ", Style::fg(P.grey0).on(GROUND).dim(), c);
        self.g.put_clipped(x, self.y + 1, " failed ", Style::fg(P.bg0).on(P.red).bold(), c);
        self.g.put_clipped(self.x, self.y + 2, "漢字 and the rest of it", ink, c);
    }

    /// Four table rows on alternating grounds, the second focused: the grounds a selection in
    /// a table crosses.
    fn stripes(&mut self) {
        let th = th();
        for (i, (id, what, age)) in [
            ("#412", "fix the flaky test", "2 h"),
            ("#409", "bump the toolchain", "1 d"),
            ("#398", "drop the old cache", "3 d"),
            ("#377", "docs", "9 d"),
        ]
        .iter()
        .enumerate()
        {
            let y = self.y + i as u16;
            let ground = if i == 1 {
                P.bg2
            } else if i % 2 == 1 {
                th.zebra_ground
            } else {
                GROUND
            };
            self.g.fill(Rect::new(self.x, y, self.w, 1).intersect(self.clip), Style::default().on(ground));
            let x = self.g.put_clipped(self.x + 1, y, id, Style::fg(P.blue).on(ground), self.clip);
            let x = self.g.put_clipped(x + 2, y, &format!("{what:<20}"), Style::fg(P.fg).on(ground), self.clip);
            self.g.put_clipped(x + 2, y, age, Style::fg(P.grey1).on(ground), self.clip);
        }
    }

    /// A run strip from the clip's origin: what `symbol_guard` is drawn after.
    fn strip(&mut self) {
        let ps = widgets::run_pieces(&th(), &RUNS[..8], 8);
        widgets::put_pieces(&mut self.g.pen(GROUND, self.clip), self.x, self.y, &ps);
    }

    /// The rows of a table under a header `rows_used` rows high: what the header heads. Each
    /// row is on `widgets::table_row_ground` for the table's width, `selected` on the selection's.
    fn table_rows(&mut self, cols: &[Column], th: &Theme, selected: Option<usize>, rows_used: u16) {
        let slots = widgets::table_layout(cols, self.w);
        for (i, row) in TABLE.iter().enumerate() {
            let y = self.y + rows_used + i as u16;
            let ground = widgets::table_row_ground(th, i, selected == Some(i), GROUND);
            self.g.fill(Rect::new(self.x, y, widgets::table_width(&slots), 1).intersect(self.clip), Style::default().on(ground));
            for s in &slots {
                let ps = match s.col {
                    0 => widgets::id_pieces(th, row.0),
                    1 => vec![(row.1.to_string(), Style::fg(P.fg))],
                    2 => widgets::who_pieces(th, row.2),
                    _ => widgets::run_pieces(th, row.3, s.w),
                };
                widgets::table_cell(&mut self.g.pen(ground, self.clip), self.x, y, *s, cols[s.col].align, ps);
            }
        }
    }

    /// Four rows of a status table: a name, a soft status pill and a bar with its share,
    /// striped, the second row selected. What a pill and a bar are seen beside.
    fn status_rows(&mut self) {
        let th = th();
        let slots = widgets::table_layout(&status_cols(), self.w);
        let rows = [
            ("checkout", "merged", P.purple, 1.0f32),
            ("search", "open", P.green, 0.45),
            ("auth", "failing", P.red, 0.1),
            ("thumbnails", "draft", P.grey1, 0.0),
        ];
        for (i, (name, status, color, frac)) in rows.iter().enumerate() {
            let y = self.y + i as u16;
            let ground = widgets::table_row_ground(&th, i, i == 1, GROUND);
            self.g.fill(Rect::new(self.x, y, widgets::table_width(&slots), 1).intersect(self.clip), Style::default().on(ground));
            for s in &slots {
                match s.col {
                    0 => {
                        widgets::table_cell(&mut self.g.pen(ground, self.clip), self.x, y, *s, Align::Left, vec![(name.to_string(), Style::fg(P.fg))])
                    }
                    1 => widgets::table_pill(&mut self.g.pen(ground, self.clip), self.x, y, *s, Align::Left, &soft_pill(status, *color, ground)),
                    _ => widgets::table_bar(&mut self.g.pen(ground, self.clip), self.x, y, *s, &bar_cell(*frac, &format!("{:.0}%", frac * 100.0))),
                }
            }
        }
    }

    /// Take the snapshot, count what the component left bare or spilled, and paint the mat.
    fn finish(&mut self) {
        self.text = self.snapshot();
        let own = self.own.map(|r| r.intersect(self.clip));
        for y in 0..self.g.h {
            for x in 0..self.g.w {
                let (inside, owned) = (self.clip.contains(x, y), own.is_some_and(|r| r.contains(x, y)));
                let Some(c) = self.g.get_mut(x, y) else { continue };
                let painted = c.style.bg.is_some();
                if !inside {
                    if *c != Cell::default() {
                        self.spill += 1;
                    } else {
                        c.style = Style::default().on(MAT);
                    }
                } else if !painted {
                    self.bare += owned as usize;
                    c.style = c.style.on(if owned { BARE } else { MAT });
                }
            }
        }
    }

    /// The clip's cells as `Grid::to_styled_text`, an unpainted cell a `.` in its map.
    fn snapshot(&self) -> String {
        let mut g = Grid::new(self.w, self.h);
        g.links = self.g.links.clone();
        let mut styles: Vec<Style> = Vec::new();
        for y in 0..self.h {
            for x in 0..self.w {
                if let (Some(src), Some(dst)) = (self.g.get(x + self.x, y + self.y), g.get_mut(x, y)) {
                    *dst = src.clone();
                    if src.style != Style::default() && !styles.contains(&src.style) {
                        styles.push(src.style);
                    }
                }
            }
        }
        // `to_styled_text` has 62 keys and panics past them: a gradient or an image has more
        if styles.len() > 62 {
            return format!("{}\n({} styles: more than a styled snapshot can key, so the text alone)\n", g.to_text(), styles.len());
        }
        g.to_styled_text(&names())
    }
}

/// The names a snapshot's legend uses: the palette's, with the ground first so it wins `bg0`.
fn names() -> Vec<(&'static str, Rgb)> {
    let s = &LIPGLOSS_STATUS;
    vec![
        ("ground", GROUND),
        ("bg_dim", P.bg_dim),
        ("bg1", P.bg1),
        ("bg2", P.bg2),
        ("bg3", P.bg3),
        ("bg4", P.bg4),
        ("fg", P.fg),
        ("grey0", P.grey0),
        ("grey1", P.grey1),
        ("grey2", P.grey2),
        ("red", P.red),
        ("orange", P.orange),
        ("yellow", P.yellow),
        ("green", P.green),
        ("aqua", P.aqua),
        ("blue", P.blue),
        ("purple", P.purple),
        ("bar_bg", s.bar_bg),
        ("bar_fg", s.bar_fg),
        ("key_bg", s.key_bg),
        ("nugget_a", s.nugget_a),
        ("nugget_b", s.nugget_b),
    ]
}

// ---------------------------------------------------------------------------------------------
// entries

enum Sizes {
    /// One row: natural is what the component measures, wide six cells more, too narrow half.
    Auto,
    /// The clip's (cols, rows) at wide, natural and too narrow.
    Fixed([(u16, u16); 3]),
}

struct Entry {
    /// The public item, as the scan spells it: `parts::pill`, `plot::LinePlot::draw`.
    name: &'static str,
    state: &'static str,
    /// The call that drew it, from the source of `draw` itself.
    call: &'static str,
    sizes: Sizes,
    /// Also shot under Zellij: a multiplexer re-renders images and wide glyphs its own way.
    zellij: bool,
    draw: fn(&mut Stage),
}

impl Entry {
    fn zellij(mut self) -> Entry {
        self.zellij = true;
        self
    }

    /// `parts.pill--wide-glyphs--too-narrow`: the picture's file name, without its extension.
    fn file(&self, size: usize) -> String {
        format!("{}--{}--{}", self.name.replace("::", "."), self.state, WIDTHS[size])
    }
}

/// An entry whose `call` is the text of the expression that draws it. The first word says what
/// the component returns and so what it owns:
/// `run` the x after a run on one row · `pieces` pieces as wide as they are · `exact` pieces of
/// the width asked for · `rows` rows of them · `rect` nothing, it fills its rectangle (the clip)
/// · `lines` rows of pieces, each as wide as its text · `picture` the same, and it may return its marks as a picture
/// · `over` nothing, it draws over a ground the caller painted · `owns(r)` nothing, it claims `r`
/// · `text` a string · `kitty` an escape sequence for the slot · `after_strip` and
/// `table(cols, theme, selected)` are `over` with the neighbours the component is seen beside;
/// `under_table(cols, theme)` is `over` with a table's header and rows above it, and
/// `status_rows` `over` with the rows of a status table around the first row's cell.
macro_rules! entry {
    ($kind:ident $(($($arg:expr),*))?, $name:literal, $state:literal, $sizes:expr, |$s:ident| $call:expr) => {
        Entry { name: $name, state: $state, call: stringify!($call), sizes: $sizes, zellij: false, draw: |$s: &mut Stage| entry!(@$kind $(($($arg),*))? $s, $call) }
    };
    (@run $s:ident, $call:expr) => {{
        let end: u16 = $call;
        $s.owns_row_to(end);
    }};
    (@pieces $s:ident, $call:expr) => {{
        let ps: Vec<Piece> = $call;
        $s.put_pieces(0, &ps, false);
    }};
    (@exact $s:ident, $call:expr) => {{
        let ps: Vec<Piece> = $call;
        $s.put_pieces(0, &ps, true);
    }};
    (@lines $s:ident, $call:expr) => {{
        // lines are as wide as their text: the caller paints the column under them
        $s.ground();
        let rows: Vec<Vec<Piece>> = $call;
        for (i, ps) in rows.iter().enumerate() {
            $s.put_pieces(i as u16, ps, false);
        }
    }};
    (@rows $s:ident, $call:expr) => {{
        let rows: Vec<Vec<Piece>> = $call;
        for (i, ps) in rows.iter().enumerate() {
            $s.put_pieces(i as u16, ps, true);
        }
    }};
    (@rect $s:ident, $call:expr) => {{
        let _ = $call;
        $s.owns($s.clip);
    }};
    (@picture $s:ident, $call:expr) => {{
        let drawn: Option<Picture> = $call;
        $s.pictures.extend(drawn);
        $s.owns($s.clip);
    }};
    (@over $s:ident, $call:expr) => {{
        $s.ground();
        let _ = $call;
    }};
    (@owns($r:expr) $s:ident, $call:expr) => {{
        let _ = $call;
        let r: Rect = $r;
        $s.owns(r);
    }};
    (@text $s:ident, $call:expr) => {{
        let t = $call.to_string();
        $s.put_text(&t);
    }};
    (@kitty $s:ident, $call:expr) => {{
        $s.ground();
        let esc: String = $call;
        $s.kitty.push(($s.clip, esc));
    }};
    (@after_strip $s:ident, $call:expr) => {{
        $s.ground();
        $s.strip();
        let _ = $call;
    }};
    (@under_table($cols:expr, $th:expr) $s:ident, $call:expr) => {{
        $s.ground();
        let slots = widgets::table_layout(&$cols, $s.w);
        let used = widgets::table_header(&mut $s.g.pen(GROUND, $s.clip), $s.x, $s.y, &$cols, &slots, &$th);
        $s.table_rows(&$cols, &$th, None, used);
        let _ = $call;
    }};
    (@status_rows $s:ident, $call:expr) => {{
        $s.ground();
        $s.status_rows();
        let _ = $call;
    }};
    (@table($cols:expr, $th:expr, $selected:expr) $s:ident, $call:expr) => {{
        $s.ground();
        let used: u16 = $call;
        $s.table_rows(&$cols, &$th, $selected, used);
    }};
}

use Sizes::{Auto, Fixed};

const LATENCY: [f64; 24] =
    [12.0, 13.0, 12.0, 14.0, 13.0, 15.0, 18.0, 22.0, 31.0, 44.0, 38.0, 27.0, 19.0, 16.0, 14.0, 13.0, 13.0, 12.0, 15.0, 21.0, 26.0, 20.0, 15.0, 13.0];
const ERRORS: [f64; 24] =
    [2.0, 2.0, 3.0, 2.0, 4.0, 6.0, 9.0, 14.0, 22.0, 25.0, 19.0, 12.0, 8.0, 6.0, 5.0, 4.0, 4.0, 3.0, 3.0, 5.0, 7.0, 6.0, 4.0, 3.0];
const GAPPY: [f64; 12] = [12.0, 13.0, f64::NAN, f64::NAN, 18.0, 22.0, 31.0, f64::NAN, 38.0, 27.0, 19.0, 16.0];
const FLAT: [f64; 8] = [5.0; 8];
const LEVELS: [f32; 12] = [1.0, 2.0, 4.0, 3.0, 6.0, 9.0, 7.0, 5.0, 8.0, 4.0, 2.0, 3.0];
const BARS: [Bar; 4] = [
    Bar { label: "checkout", value: 184.0, color: None },
    Bar { label: "search", value: 96.0, color: None },
    Bar { label: "auth", value: 41.0, color: None },
    Bar { label: "thumbnails", value: 12.0, color: None },
];
const HEAT: [(&str, &[f64]); 3] = [("mon", &LATENCY), ("tue", &ERRORS), ("wed", &GAPPY)];
const HOURS: [&str; 24] =
    ["00", "01", "02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12", "13", "14", "15", "16", "17", "18", "19", "20", "21", "22", "23"];
const RUNS: [Outcome; 12] = {
    use Outcome::{Fail, None, Ok, Running, Skip};
    [Ok, Ok, Fail, Ok, Skip, Ok, Ok, None, Ok, Fail, Ok, Running]
};
const KEYS: [(&str, &str); 4] = [("j/k", "move"), ("enter", "open"), ("space", "fold"), ("q", "quit")];
/// The table's rows: id, title, who, runs.
const TABLE: [(&str, &str, &str, &[Outcome]); 4] = [
    ("pr-1482", "Cut the retry storm in checkout", "ana", &[Outcome::Ok, Outcome::Ok, Outcome::Fail, Outcome::Ok, Outcome::Ok]),
    ("pr-1479", "日本語のタイトルも切れる", "jess", &[Outcome::Ok, Outcome::Skip, Outcome::Ok, Outcome::Ok, Outcome::Running]),
    ("pr-1466", "Bump png to 0.17", "bot", &[Outcome::Ok, Outcome::Ok, Outcome::Ok, Outcome::Ok, Outcome::Ok]),
    ("pr-1451", "Draft: pager rotation", "sulin", &[Outcome::None, Outcome::None, Outcome::Fail, Outcome::Fail, Outcome::Fail]),
];

fn th() -> Theme {
    Theme::new(P)
}

/// The theme of a table that turned its stripes off.
fn unstriped() -> Theme {
    Theme { zebra: false, ..th() }
}

/// The theme with a blank between a strip's marks.
fn gapped() -> Theme {
    let mut th = th();
    th.runs.gap = true;
    th
}

/// The theme with one name's badge overridden.
fn named() -> Theme {
    let mut th = th();
    th.who_names.insert("ana".into(), WhoOverride { glyph: Some("◆".into()), color: Some(P.red) });
    th
}

fn st() -> PlotStyle {
    PlotStyle::new(P)
}

/// The plot style for a font without braille.
fn blocks() -> PlotStyle {
    PlotStyle { marks: Marks::Blocks, ..st() }
}

/// The ring of a focused panel.
fn flow() -> Ring {
    Ring::Flow { stops: vec![P.purple, P.blue, P.aqua], period: 4.0 }
}

/// The ring of a card that asks for attention, half a second into its first breath.
fn pulse() -> Ring {
    Ring::Pulse { base: P.bg4, peak: P.yellow, period: 2.0, since: NOW - 0.5, breaths: 3.0 }
}

/// A section's border at rest and with the focus.
static REST: Ring = Ring::Plain(EVERFOREST.bg4);
static FOCUS: Ring = Ring::Plain(EVERFOREST.purple);

/// A bordered section as a board draws one: a green title, a purple mark while open and a grey
/// one folded, a grey summary.
fn sec(title: &'static str, summary: &'static str, folded: bool) -> Section<'static> {
    let mark_ink = if folded { P.grey1 } else { P.purple };
    Section {
        title,
        summary,
        folded,
        marks: Some(parts::FOLD_MARKS),
        ring: &REST,
        corners: Corners::Round,
        title_ink: P.green,
        mark_ink,
        summary_ink: P.grey1,
    }
}

/// What a caller puts inside an open section: two lines at `inner`, a blank cell in from the border.
fn body(b: Boxed, s: &mut Stage) {
    let inside = b.inner.intersect(s.clip);
    for (i, line) in ["The retry loop has no backoff.", "+ sleep(base << attempt)"].iter().enumerate() {
        s.g.put_clipped(
            b.inner.x + 1,
            b.inner.y + i as u16,
            line,
            Style::fg(if i == 0 { P.fg } else { P.green }).on(GROUND),
            inside.inset(0, 0, 1, 0),
        );
    }
}

/// Three findings folded, one under the other: `rows` of the clip's rows, two rows a box.
fn section_stack(s: &mut Stage, rows: u16) {
    for (i, (title, summary)) in
        [("Retry storm in checkout", "3 items"), ("Pager rotation skips Sunday", "1 item"), ("Thumbnails leak a handle", "5 items")]
            .into_iter()
            .enumerate()
    {
        let r = Rect::new(s.x, s.y + 2 * i as u16, s.w, 2);
        if r.bottom() <= s.y + rows {
            parts::section(
                &mut s.g.pen(GROUND, s.clip),
                r,
                &Section { ring: if i == 1 { &FOCUS } else { &REST }, ..sec(title, summary, true) },
                now(),
                MOTION,
            );
        }
    }
}

fn bar() -> StatusBar<'static> {
    let c = &LIPGLOSS_STATUS;
    StatusBar {
        key: "MARGIN",
        key_bg: None,
        text: "plan",
        dim_text: "~/project",
        nuggets: vec![("rev 9".into(), c.nugget_a), ("1 event".into(), c.nugget_b)],
    }
}

/// The columns of a review table: a fixed id, a flexible title, an optional owner and strip.
fn cols() -> Vec<Column> {
    vec![
        Column { title: "id".into(), natural: 7, min: 7, ..Default::default() },
        Column { title: "title".into(), natural: 31, min: 10, flex: true, ..Default::default() },
        Column { title: "who".into(), natural: 7, min: 7, optional: true, ..Default::default() },
        Column { title: "runs".into(), align: Align::Right, natural: 5, min: 3, optional: true, strip: true, ..Default::default() },
    ]
}

/// The columns of a table of pull requests drawn as cards: a mark and an id lead, the title, then
/// the short cells (an author, an age with its title, a run strip).
fn card_cols() -> Vec<Column> {
    vec![
        Column { natural: 2, min: 2, ..Default::default() },
        Column { title: "PR".into(), natural: 5, min: 5, ..Default::default() },
        Column { title: "Title".into(), natural: 44, min: 20, flex: true, ..Default::default() },
        Column { title: "Author".into(), natural: 6, min: 6, ..Default::default() },
        Column { title: "Age".into(), align: Align::Right, natural: 3, min: 3, label: true, ..Default::default() },
        Column { title: "CI".into(), align: Align::Right, natural: 5, min: 3, strip: true, ..Default::default() },
    ]
}

fn card_cells() -> Vec<Vec<Piece>> {
    let th = th();
    vec![
        vec![("●".into(), Style::fg(P.green))],
        widgets::id_pieces(&th, "#1479"),
        vec![("Move the layout cache behind a trait".into(), Style::fg(P.fg))],
        widgets::who_pieces(&th, "jess"),
        vec![("35m".into(), Style::fg(P.fg))],
        widgets::run_pieces(&th, TABLE[0].3, 5),
    ]
}

/// The columns of a table of search hits: a path, a snippet, a long note, a score.
fn hit_cols() -> Vec<Column> {
    vec![
        Column { title: "Where".into(), natural: 28, min: 12, flex: true, ..Default::default() },
        Column { title: "Code".into(), natural: 44, min: 20, flex: true, ..Default::default() },
        Column { title: "Note".into(), natural: 70, min: 20, flex: true, ..Default::default() },
        Column { title: "Score".into(), align: Align::Right, natural: 4, min: 4, label: true, ..Default::default() },
    ]
}

/// A hit's cells for a card `w` wide: the path is cut by its own rule to the title's room.
fn hit_cells(w: u16) -> Vec<Vec<Piece>> {
    let room = widgets::card_layout(&hit_cols(), w).title_room;
    vec![
        widgets::path_pieces(&th(), "crates/margin/src/util.rs:41", room as usize),
        vec![("SystemTime::now().duration_since(UNIX_EPOCH)".into(), Style::fg(P.green))],
        vec![("The wall clock every board age reads. Hand it in and a board can be a golden.".into(), Style::fg(P.fg))],
        vec![("0.97".into(), Style::fg(P.fg))],
    ]
}

/// The review table sorted by column `by` in direction `dir`: that title carries the arrow.
fn sorted(by: usize, dir: widgets::Sort) -> Vec<Column> {
    let mut c = cols();
    c[by].sort = Some(dir);
    c
}

/// The review table's totals: how many rows, what stands out, and the runs that failed.
fn totals() -> Vec<Vec<Piece>> {
    vec![vec![("4".into(), Style::fg(P.fg))], vec![("open, 1 failing".into(), Style::fg(P.fg))], Vec::new(), vec![("4/18".into(), Style::fg(P.red))]]
}

/// A status pill as a table draws it: the status's colour as text on a faint wash of it.
fn soft_pill(text: &str, color: Rgb, ground: Rgb) -> PillCell<'_> {
    PillCell { text, mark: "", look: Pill { fill: color.mix(ground, 0.78), ink: color }, accent: color, short: false }
}

/// A bar cell `frac` full with its label, in a column whose widest label is `100%`.
fn bar_cell(frac: f32, label: &str) -> BarCell<'_> {
    BarCell { frac, label, label_w: 4, fill: Ramp { from: P.blue, to: P.blue }, track: P.bg4, ink: P.fg }
}

/// The columns of the status table: a name, a status pill (down to one letter), a bar with its
/// share (down to the share alone).
fn status_cols() -> Vec<Column> {
    vec![
        Column { natural: 16, min: 6, flex: true, ..Default::default() },
        Column { natural: 9, min: 1, ..Default::default() },
        Column { natural: widgets::bar_cell_width(4), min: 4, ..Default::default() },
    ]
}

/// The same columns with no titles: the header is its rule alone.
fn untitled() -> Vec<Column> {
    cols().into_iter().map(|c| Column { title: String::new(), ..c }).collect()
}

/// Sixty samples around 40 with a long right tail, from a fixed generator.
fn samples() -> Vec<f64> {
    let mut x = 0x2545_f491u32;
    (0..60)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let (a, b) = ((x & 0xff) as f64 / 255.0, ((x >> 8) & 0xff) as f64 / 255.0);
            (30.0 + a * 20.0 + b * b * b * 60.0).round()
        })
        .collect()
}

/// Forty points along a rising line, with the same generator's scatter.
fn points() -> Vec<(f64, f64)> {
    samples().iter().take(40).enumerate().map(|(i, v)| (i as f64, i as f64 * 1.5 + v - 40.0)).collect()
}

/// A braille canvas with two periods of a sine and its axis.
fn sine(w: u16, h: u16) -> Braille {
    let mut b = Braille::new(w, h);
    let (dw, dh) = (b.dot_w(), b.dot_h());
    b.hline(dh / 2, 0, dw - 1, P.bg4);
    let mut prev: Option<(i32, i32)> = None;
    for dx in 0..dw {
        let t = dx as f32 / dw.max(1) as f32;
        let dy = ((1.0 - (t * std::f32::consts::TAU * 2.0).sin()) * 0.5 * (dh - 1) as f32).round() as i32;
        if let Some((px, py)) = prev {
            b.line(px, py, dx, dy, P.yellow);
        }
        prev = Some((dx, dy));
    }
    b
}

/// A column canvas that climbs from empty to full, an eighth at a step.
fn ramp(w: u16, h: u16) -> Blocks {
    let mut b = Blocks::new(w, h);
    for x in 0..w as i32 {
        b.set(x, (x + 1) * b.levels() / w.max(1) as i32, if x % 2 == 0 { P.aqua } else { P.blue });
    }
    b
}

/// The sheet's 240x160 test card: a hue sweep over a checkerboard, a white border, both
/// diagonals, and a transparent disc at the right.
/// How a control is drawn here: the default theme on the gallery's ground, with `focus`.
fn at(focus: Focus) -> Opts<'static> {
    static THEME: OnceLock<ControlTheme> = OnceLock::new();
    Opts { theme: THEME.get_or_init(|| ControlTheme::new(P)), ground: GROUND, focus }
}

/// A text field holding `text` with the cursor after it, told its width as an owner tells it
/// on layout: a text wider than the field is scrolled to its end.
fn field(text: &str, w: u16) -> TextField {
    let mut f = TextField::new().with_text(text);
    f.set_width(w);
    f
}

/// A field whose text is selected from byte `from` to the end.
fn selected(text: &str, from: usize, w: u16) -> TextField {
    let mut f = field(text, w);
    f.editor.set_cursor(from, false);
    f.editor.set_cursor(text.len(), true);
    f
}

/// A text area holding `text` with the cursor after it, told its size.
fn area(text: &str, w: u16, h: u16) -> TextArea {
    let mut a = TextArea::new().with_text(text);
    a.set_size(w, h);
    a
}

const SIZES: [&str; 3] = ["small", "medium", "large"];

/// A choice whose "other…" row is chosen and holds `text`, the keys going to its field.
fn other(text: &str, w: u16) -> Choice {
    let mut c = Choice::new(&SIZES).with_other("another size").with_value(text);
    c.choose(SIZES.len());
    c.set_width(w);
    c
}

/// A form of one control of each kind, the first one focused: name and size are required.
fn order(name: &str, size: &str, w: u16) -> Form {
    let fields = vec![
        Field::new("name", "name", Control::Text(TextField::new().with_placeholder("who is asking").with_text(name))).required(),
        Field::new("note", "note", Control::Area(TextArea::new().with_text("Ship it after the freeze.").with_rows(2))),
        Field::new("notify", "notify", Control::Toggle(Toggle::new(true))),
        Field::new("volume", "volume", Control::Slider(Slider::new(0.0, 10.0, 1.0, 7.0))),
        Field::new("size", "size", Control::Choice(Choice::new(&SIZES).with_other("another size").with_value(size))).required(),
    ];
    let mut f = Form::new(fields, "send");
    f.set_width(w);
    f
}

/// The form after a submit that was refused: both required fields blank and marked.
fn refused(w: u16) -> Form {
    let mut f = order("", "", w);
    f.validate();
    f
}

/// The form filled in, the focus on its submit button.
fn on_button(w: u16) -> Form {
    let mut f = order("ana", "medium", w);
    f.set_focus(f.fields.len());
    f
}

/// The timeline's "now", in seconds since its run began: 47 minutes in.
const T_NOW: f64 = 47.0 * 60.0;

fn span(label: &'static str, start_min: f64, end_min: Option<f64>, status: Status) -> Span<'static> {
    Span { label, start: start_min * 60.0, end: end_min.map(|m| m * 60.0), status }
}

/// Five agents 47 minutes into a run: spans running, done, failed, waiting and cancelled, one
/// too short for its label and one a fraction of a cell.
fn lanes() -> Vec<Lane<'static>> {
    use Status::{Cancelled, Failed, Ok, Running, Waiting};
    vec![
        Lane { label: "lead", spans: vec![span("plan the split", 0.0, Some(6.0), Ok), span("review", 6.4, None, Running)] },
        Lane {
            label: "researcher",
            spans: vec![
                span("survey", 6.5, Some(15.0), Ok),
                span("read plot.rs", 15.2, Some(31.0), Ok),
                span("notes", 31.2, Some(31.6), Ok),
                span("write-up", 38.0, None, Running),
            ],
        },
        Lane {
            label: "builder",
            spans: vec![span("scaffold", 7.0, Some(18.5), Ok), span("build", 18.6, Some(27.0), Failed), span("permission", 44.0, None, Waiting)],
        },
        Lane {
            label: "tester",
            spans: vec![
                span("fuzz", 20.0, Some(20.3), Failed),
                span("fuzz", 21.0, Some(34.0), Ok),
                span("shots", 34.5, Some(36.0), Cancelled),
                span("shots", 41.0, None, Running),
            ],
        },
        Lane { label: "docs", spans: vec![span("readme", 28.0, Some(33.0), Ok)] },
    ]
}

/// A run that is over: every span ended, the last one 40 minutes in.
fn finished() -> Vec<Lane<'static>> {
    use Status::{Failed, Ok};
    vec![
        Lane { label: "lead", spans: vec![span("plan", 0.0, Some(6.0), Ok), span("review", 30.0, Some(40.0), Ok)] },
        Lane { label: "builder", spans: vec![span("build", 6.5, Some(21.0), Failed), span("build", 22.0, Some(29.5), Ok)] },
    ]
}

/// Twelve lanes, four of them still going: more than the rows a stage gives them.
fn crowd() -> Vec<Lane<'static>> {
    const NAMES: [&str; 12] = ["lead", "scout-1", "scout-2", "scout-3", "builder", "tester", "docs", "lint", "bench", "fuzz", "shots", "release"];
    NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let start = 2.0 + 3.0 * i as f64;
            let live = i % 3 == 0;
            Lane { label: name, spans: vec![span("work", start, (!live).then_some(start + 9.0), if live { Status::Running } else { Status::Ok })] }
        })
        .collect()
}

fn ts() -> TimelineStyle {
    TimelineStyle::new(P)
}

fn ms() -> MeterStyle {
    MeterStyle::new(P)
}

const SHARES: [Segment; 4] = [
    Segment { label: "lead", value: 212e3, color: None },
    Segment { label: "researcher", value: 141e3, color: None },
    Segment { label: "builder", value: 96e3, color: None },
    Segment { label: "tester", value: 58e3, color: None },
];

const INKS: Inks = Inks { name: P.grey1, text: P.fg, dark: P.bg0 };

fn act(from: u16, to: u16, text: &str, look: StripLook, ink: Rgb) -> Step<'_> {
    Step { from, to, text, look, ink }
}

/// "stop" runs while the daemon is still starting.
fn race() -> Vec<StripLane<'static>> {
    vec![
        StripLane {
            name: "cli",
            steps: vec![
                act(0, 1, "add", StripLook::Act, P.blue),
                act(1, 2, "stop", StripLook::Act, P.red),
                act(2, 3, "finds nothing", StripLook::Say, P.red),
            ],
        },
        StripLane { name: "daemon", steps: vec![act(0, 2, "starting", StripLook::Soft, P.yellow), act(2, 3, "up", StripLook::Solid, P.green)] },
    ]
}

/// An act over two columns, a wait and a state with no words.
fn handover() -> Vec<StripLane<'static>> {
    vec![
        StripLane { name: "writer", steps: vec![act(0, 2, "lock", StripLook::Act, P.blue), act(2, 3, "release", StripLook::Act, P.blue)] },
        StripLane {
            name: "reader",
            steps: vec![act(1, 3, "waits", StripLook::Soft, P.orange), act(3, 4, "reads all of it", StripLook::Act, P.green)],
        },
        StripLane { name: "file", steps: vec![act(0, 2, "", StripLook::Soft, P.grey1), act(2, 4, "whole", StripLook::Solid, P.aqua)] },
    ]
}

/// Four budgets of one session, as a group that shares its columns: under its thresholds, past
/// one, near the limit with a rate, and over the limit.
fn budgets() -> [Meter<'static>; 4] {
    [
        Meter { thresholds: &[750e3, 900e3], rate: Some(245.0), resets_in: Some(4800.0), ..Meter::new("tokens", 507e3, 1e6, "tok") },
        Meter { thresholds: &[160e3], ..Meter::new("context", 171e3, 200e3, "tok") },
        Meter { thresholds: &[15.0], rate: Some(0.004), ..Meter::new("cost", 16.4, 20.0, "$") },
        Meter { thresholds: &[40.0], resets_in: Some(6.0 * 86400.0), ..Meter::new("weekly", 52.5, 50.0, "h") },
    ]
}

/// The slot of a fallback image under its tag: the tag on the clip's first row, where an app
/// draws it (on the row over the image), and the rows under it for the image. A clip of one
/// row has no room for both: the image takes it.
fn under_tag(s: &mut Stage) -> Rect {
    if s.h < 2 {
        return s.clip;
    }
    s.g.fill(Rect::new(s.x, s.y, s.w, 1), Style::default().on(GROUND));
    image::fallback_tag(&mut s.g.pen(GROUND, s.clip), s.x, s.y, P.grey1);
    Rect::new(s.x, s.y + 1, s.w, s.h - 1)
}

fn card() -> Image {
    let (w, h) = (240u32, 160u32);
    let stops = [P.red, P.yellow, P.green, P.blue, P.purple];
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let c = gradient(&stops, x as f32 / (w - 1) as f32);
            let k = if y >= h / 2 && ((x / 16) + (y / 16)) % 2 == 0 { 0.45 } else { 1.0 };
            let mut px = [(c.0 as f32 * k) as u8, (c.1 as f32 * k) as u8, (c.2 as f32 * k) as u8, 255];
            let (dx, dy) = (x as i32 - 190, y as i32 - 44);
            if dx * dx + dy * dy < 28 * 28 {
                px = [0, 0, 0, 0];
            }
            let diag = (x as i32 * h as i32 - y as i32 * w as i32).abs() < w as i32
                || ((w - 1 - x) as i32 * h as i32 - y as i32 * w as i32).abs() < w as i32;
            if diag || x < 3 || y < 3 || x >= w - 3 || y >= h - 3 {
                px = [255, 255, 255, 255];
            }
            rgba.extend_from_slice(&px);
        }
    }
    Image::from_rgba(w, h, rgba)
}

const BAR: [(u16, u16); 3] = [(40, 1), (20, 1), (6, 1)];
const LINE: [(u16, u16); 3] = [(56, 10), (36, 8), (14, 4)];
const BOX: [(u16, u16); 3] = [(32, 5), (16, 4), (3, 2)];
const SECTION: [(u16, u16); 3] = [(48, 4), (32, 4), (12, 4)];
const FOLDED: [(u16, u16); 3] = [(48, 2), (32, 2), (12, 2)];
const STATUS: [(u16, u16); 3] = [(64, 1), (40, 1), (18, 1)];
const STRIP: [(u16, u16); 3] = [(32, 1), (24, 1), (8, 1)];
const CHART: [(u16, u16); 3] = [(48, 8), (30, 7), (10, 4)];
const TABLE_AT: [(u16, u16); 3] = [(64, 6), (44, 6), (18, 6)];
/// A pill cell: wider than the pill, exactly the pill, and too narrow for it (the word alone, cut).
const PILL_AT: [(u16, u16); 3] = [(16, 1), (9, 1), (5, 1)];
/// A bar cell: wider than it wants, what it wants, and too narrow for a bar.
const CELL_BAR_AT: [(u16, u16); 3] = [(24, 1), (15, 1), (7, 1)];
const PICTURE: [(u16, u16); 3] = [(24, 6), (12, 3), (4, 1)];
const FIELD: [(u16, u16); 3] = [(32, 1), (20, 1), (8, 1)];
const AREA: [(u16, u16); 3] = [(32, 4), (20, 4), (9, 3)];
const TOGGLE: [(u16, u16); 3] = [(16, 1), (8, 1), (3, 1)];
const SLIDER: [(u16, u16); 3] = [(32, 1), (20, 1), (5, 1)];
const CHOICE: [(u16, u16); 3] = [(32, 4), (20, 4), (8, 4)];
const FORM: [(u16, u16); 3] = [(52, 13), (34, 13), (22, 22)];
const TIMELINE: [(u16, u16); 3] = [(64, 6), (44, 6), (20, 6)];
const METER: [(u16, u16); 3] = [(70, 2), (44, 2), (14, 2)];

/// Everything the gallery shows, in the order of the page.
// One entry a line, however long: the list reads as a table, and rustfmt would set each call's
// arguments one under the other (700 lines for these).
#[rustfmt::skip]
fn entries() -> Vec<Entry> {
    vec![
        // parts
        entry!(run, "parts::pill", "default", Auto, |s| parts::pill(&mut s.g.pen(GROUND, s.clip), s.x, s.y, "merged", Pill { fill: P.purple, ink: P.bg0 })),
        entry!(run, "parts::pill", "empty", Auto, |s| parts::pill(&mut s.g.pen(GROUND, s.clip), s.x, s.y, "", Pill { fill: P.purple, ink: P.bg0 })),
        entry!(run, "parts::pill", "wide-glyphs", Auto, |s| parts::pill(&mut s.g.pen(GROUND, s.clip), s.x, s.y, "日本語 🚀 ok", Pill { fill: P.green, ink: P.bg0 })).zellij(),
        entry!(run, "parts::tag", "default", Auto, |s| parts::tag(&mut s.g.pen(GROUND, s.clip), s.x, s.y, "12 open", P.aqua)),
        entry!(run, "parts::tag", "warning", Auto, |s| parts::tag(&mut s.g.pen(GROUND, s.clip), s.x, s.y, "stale", P.yellow)),
        entry!(run, "parts::token", "default", Auto, |s| parts::token(&mut s.g.pen(GROUND, s.clip), s.x, s.y, "mg:fold:plan", P, 0.0)),
        entry!(run, "parts::token", "flash", Auto, |s| parts::token(&mut s.g.pen(GROUND, s.clip), s.x, s.y, "mg:fold:plan", P, flash())),
        entry!(run, "parts::help_line", "default", Auto, |s| parts::help_line(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &KEYS, P)),
        entry!(run, "parts::help_line", "empty", Auto, |s| parts::help_line(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &[], P)),
        entry!(rect, "parts::progress_bar", "empty", Fixed(BAR), |s| parts::progress_bar(&mut s.g.pen(P.bg2, s.clip), s.x, s.y, s.w, 0.0, Ramp { from: P.aqua, to: P.purple })),
        entry!(rect, "parts::progress_bar", "partial", Fixed(BAR), |s| parts::progress_bar(&mut s.g.pen(P.bg2, s.clip), s.x, s.y, s.w, 0.42, Ramp { from: P.aqua, to: P.purple })),
        entry!(rect, "parts::progress_bar", "full", Fixed(BAR), |s| parts::progress_bar(&mut s.g.pen(P.bg2, s.clip), s.x, s.y, s.w, 1.0, Ramp { from: P.aqua, to: P.purple })),
        entry!(text, "parts::spinner", "at-now", Auto, |s| parts::spinner(now(), MOTION)),
        entry!(text, "parts::spinner", "motion-off", Auto, |s| parts::spinner(now(), Motion::off())),
        entry!(text, "parts::clock_text", "minutes", Auto, |s| parts::clock_text(754)),
        entry!(text, "parts::clock_text", "hours", Auto, |s| parts::clock_text(3723)),
        entry!(text, "parts::clock_text", "negative", Auto, |s| parts::clock_text(-5)),
        entry!(run, "parts::sparkline", "default", Auto, |s| parts::sparkline(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &LEVELS, Ramp { from: P.blue, to: P.orange })),
        entry!(run, "parts::sparkline", "flat", Auto, |s| parts::sparkline(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &[3.0; 8], Ramp { from: P.blue, to: P.orange })),
        entry!(run, "parts::sparkline", "nan", Auto, |s| parts::sparkline(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &[1.0, f32::NAN, 4.0, 9.0, f32::NAN, 2.0], Ramp { from: P.blue, to: P.orange })),
        entry!(run, "parts::sparkline", "empty", Auto, |s| parts::sparkline(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &[], Ramp { from: P.blue, to: P.orange })),
        entry!(rect, "parts::rule", "plain", Fixed(BAR), |s| parts::rule(&mut s.g.pen(GROUND, s.clip), s.x, s.y, s.w, &Ring::Plain(P.bg4), now(), MOTION)),
        entry!(rect, "parts::rule", "flow", Fixed(BAR), |s| parts::rule(&mut s.g.pen(GROUND, s.clip), s.x, s.y, s.w, &flow(), now(), MOTION)),
        entry!(over, "parts::frame", "round", Fixed(BOX), |s| parts::frame(&mut s.g.pen(GROUND, s.clip), s.clip, &Ring::Plain(P.bg4), Corners::Round, now(), MOTION)),
        entry!(over, "parts::frame", "light", Fixed(BOX), |s| parts::frame(&mut s.g.pen(GROUND, s.clip), s.clip, &Ring::Plain(P.bg4), Corners::Light, now(), MOTION)),
        entry!(over, "parts::frame", "heavy", Fixed(BOX), |s| parts::frame(&mut s.g.pen(GROUND, s.clip), s.clip, &Ring::Plain(P.bg4), Corners::Heavy, now(), MOTION)),
        entry!(over, "parts::frame", "double", Fixed(BOX), |s| parts::frame(&mut s.g.pen(GROUND, s.clip), s.clip, &Ring::Plain(P.bg4), Corners::Double, now(), MOTION)),
        entry!(over, "parts::frame", "focused-flow", Fixed(BOX), |s| parts::frame(&mut s.g.pen(GROUND, s.clip), s.clip, &flow(), Corners::Round, now(), MOTION)),
        entry!(over, "parts::frame", "pulse", Fixed(BOX), |s| parts::frame(&mut s.g.pen(GROUND, s.clip), s.clip, &pulse(), Corners::Round, now(), MOTION)),
        entry!(over, "parts::frame", "cut-by-its-clip", Fixed([(30, 4), (24, 4), (9, 3)]), |s| parts::frame(&mut s.g.pen(GROUND, s.clip), Rect::new(s.x, s.y, 24, 4), &Ring::Plain(P.bg4), Corners::Round, now(), MOTION)),
        entry!(rect, "parts::status_bar", "default", Fixed(STATUS), |s| parts::status_bar(&mut s.g, s.clip, &bar(), &LIPGLOSS_STATUS, s.clip)),
        entry!(rect, "parts::status_bar", "no-nuggets", Fixed(STATUS), |s| parts::status_bar(&mut s.g, s.clip, &StatusBar { nuggets: Vec::new(), ..bar() }, &LIPGLOSS_STATUS, s.clip)),
        entry!(rect, "parts::status_bar", "overflow", Fixed(STATUS), |s| parts::status_bar(&mut s.g, s.clip, &StatusBar { text: "a board title that runs well past the room it has", dim_text: "~/src/some/deep/project/path", ..bar() }, &LIPGLOSS_STATUS, s.clip)),
        entry!(rect, "parts::status_bar", "error-key", Fixed(STATUS), |s| parts::status_bar(&mut s.g, s.clip, &StatusBar { key: "FAILED", key_bg: Some(P.red), ..bar() }, &LIPGLOSS_STATUS, s.clip)),
        entry!(rect, "parts::status_bar", "empty", Fixed(STATUS), |s| parts::status_bar(&mut s.g, s.clip, &StatusBar { key: "", key_bg: None, text: "", dim_text: "", nuggets: Vec::new() }, &LIPGLOSS_STATUS, s.clip)),
        // widgets
        entry!(rect, "widgets::rule", "labelled", Fixed([(48, 1), (24, 1), (7, 1)]), |s| widgets::rule(&mut s.g.pen(GROUND, s.clip), s.x, s.y, s.w, "Reviews", &th())),
        entry!(rect, "widgets::rule", "unlabelled", Fixed([(48, 1), (24, 1), (7, 1)]), |s| widgets::rule(&mut s.g.pen(GROUND, s.clip), s.x, s.y, s.w, "", &th())),
        entry!(rect, "widgets::rule", "overflow", Fixed([(48, 1), (24, 1), (7, 1)]), |s| widgets::rule(&mut s.g.pen(GROUND, s.clip), s.x, s.y, s.w, "Everything waiting on a second reviewer", &th())),
        entry!(pieces, "widgets::who_pieces", "default", Auto, |s| widgets::who_pieces(&th(), "jess")).zellij(),
        entry!(pieces, "widgets::who_pieces", "override", Auto, |s| widgets::who_pieces(&named(), "Ana")),
        entry!(pieces, "widgets::who_pieces", "empty", Auto, |s| widgets::who_pieces(&th(), "  ")),
        entry!(pieces, "widgets::id_pieces", "default", Auto, |s| widgets::id_pieces(&th(), "pr-1482")),
        entry!(pieces, "widgets::truncate_pieces", "two-pieces", Fixed([(30, 1), (22, 1), (9, 1)]), |s| widgets::truncate_pieces(vec![("checkout-service".into(), Style::fg(P.fg)), (" 184 ms".into(), Style::fg(P.grey1))], s.w as usize)),
        entry!(pieces, "widgets::truncate_pieces", "wide-glyphs", Fixed([(30, 1), (18, 1), (7, 1)]), |s| widgets::truncate_pieces(vec![("日本語のテキスト 🚀".into(), Style::fg(P.fg))], s.w as usize)).zellij(),
        entry!(run, "widgets::put_pieces", "default", Auto, |s| widgets::put_pieces(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &[("build ".into(), Style::fg(P.fg)), ("passed".into(), Style::fg(P.green).bold())])),
        entry!(pieces, "widgets::run_pieces", "mixed", Fixed([(16, 1), (12, 1), (5, 1)]), |s| widgets::run_pieces(&th(), &RUNS, s.w)).zellij(),
        entry!(pieces, "widgets::run_pieces", "gapped", Fixed([(27, 1), (23, 1), (9, 1)]), |s| widgets::run_pieces(&gapped(), &RUNS, s.w)),
        entry!(pieces, "widgets::run_pieces", "empty", Fixed([(16, 1), (12, 1), (5, 1)]), |s| widgets::run_pieces(&th(), &[], s.w)),
        entry!(after_strip, "widgets::symbol_guard", "after-a-strip", Fixed([(14, 1), (9, 1), (5, 1)]), |s| widgets::symbol_guard(&mut s.g.pen(GROUND, s.clip), s.x + 8, s.y)).zellij(),
        entry!(table(cols(), th(), None), "widgets::table_header", "with-rows", Fixed(TABLE_AT), |s| widgets::table_header(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &cols(), &widgets::table_layout(&cols(), s.w), &th())).zellij(),
        entry!(table(cols(), unstriped(), None), "widgets::table_header", "unstriped", Fixed(TABLE_AT), |s| widgets::table_header(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &cols(), &widgets::table_layout(&cols(), s.w), &th())),
        entry!(table(untitled(), th(), None), "widgets::table_header", "untitled", Fixed([(64, 5), (44, 5), (18, 5)]), |s| widgets::table_header(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &untitled(), &widgets::table_layout(&untitled(), s.w), &th())),
        entry!(owns(Rect::new(s.x, s.y, widgets::table_width(&widgets::table_layout(&cols(), s.w)), 2)), "widgets::table_header", "alone", Fixed([(64, 2), (44, 2), (18, 2)]), |s| widgets::table_header(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &cols(), &widgets::table_layout(&cols(), s.w), &th())),
        entry!(owns(Rect::new(s.x, s.y, s.w, 1)), "widgets::table_cell", "left", Fixed([(24, 1), (16, 1), (6, 1)]), |s| widgets::table_cell(&mut s.g.pen(GROUND, s.clip), s.x, s.y, Slot { col: 0, x: 0, w: s.w }, Align::Left, vec![("checkout-service".into(), Style::fg(P.fg))])),
        entry!(owns(Rect::new(s.x, s.y, s.w, 1)), "widgets::table_cell", "right", Fixed([(24, 1), (16, 1), (6, 1)]), |s| widgets::table_cell(&mut s.g.pen(GROUND, s.clip), s.x, s.y, Slot { col: 0, x: 0, w: s.w }, Align::Right, vec![("184 ms".into(), Style::fg(P.fg))])),
        entry!(owns(Rect::new(s.x, s.y, s.w, 1)), "widgets::table_cell", "center", Fixed([(24, 1), (16, 1), (6, 1)]), |s| widgets::table_cell(&mut s.g.pen(GROUND, s.clip), s.x, s.y, Slot { col: 0, x: 0, w: s.w }, Align::Center, vec![("ok".into(), Style::fg(P.green))])),
        // controls
        entry!(rect, "controls::text_field", "empty", Fixed(FIELD), |s| controls::text_field(&mut s.g, s.clip, &TextField::new(), &at(Focus::On), s.clip)),
        entry!(rect, "controls::text_field", "placeholder", Fixed(FIELD), |s| controls::text_field(&mut s.g, s.clip, &TextField::new().with_placeholder("who is asking"), &at(Focus::Off), s.clip)),
        entry!(rect, "controls::text_field", "focused", Fixed(FIELD), |s| controls::text_field(&mut s.g, s.clip, &field("Castro Valley", s.w), &at(Focus::On), s.clip)),
        entry!(rect, "controls::text_field", "resting", Fixed(FIELD), |s| controls::text_field(&mut s.g, s.clip, &field("Castro Valley", s.w), &at(Focus::Resting), s.clip)),
        entry!(rect, "controls::text_field", "unfocused", Fixed(FIELD), |s| controls::text_field(&mut s.g, s.clip, &field("Castro Valley", s.w), &at(Focus::Off), s.clip)),
        entry!(rect, "controls::text_field", "wide-glyphs", Fixed(FIELD), |s| controls::text_field(&mut s.g, s.clip, &field("東京 🙂 café naïve", s.w), &at(Focus::On), s.clip)).zellij(),
        entry!(rect, "controls::text_field", "scrolled", Fixed(FIELD), |s| controls::text_field(&mut s.g, s.clip, &field("a sentence longer than any of the three fields it is typed into", s.w), &at(Focus::On), s.clip)),
        entry!(rect, "controls::text_field", "selection", Fixed(FIELD), |s| controls::text_field(&mut s.g, s.clip, &selected("merge after the freeze", 6, s.w), &at(Focus::On), s.clip)),
        entry!(rect, "controls::text_area", "placeholder", Fixed(AREA), |s| controls::text_area(&mut s.g, s.clip, &TextArea::new().with_placeholder("what happened?"), &at(Focus::Off), s.clip)),
        entry!(rect, "controls::text_area", "focused", Fixed(AREA), |s| controls::text_area(&mut s.g, s.clip, &area("The retry storm began at 14:02.\nCheckout recovered by itself.", s.w, s.h), &at(Focus::On), s.clip)),
        entry!(rect, "controls::text_area", "wide-glyphs", Fixed(AREA), |s| controls::text_area(&mut s.g, s.clip, &area("日本語のテキストも折り返す 🙂 beside Latin words", s.w, s.h), &at(Focus::On), s.clip)).zellij(),
        entry!(rect, "controls::text_area", "scrolled", Fixed(AREA), |s| controls::text_area(&mut s.g, s.clip, &area("One.\nTwo.\nThree.\nFour.\nFive, the row the cursor is on, which wraps where the area ends.", s.w, s.h), &at(Focus::On), s.clip)),
        entry!(rect, "controls::toggle", "off", Fixed(TOGGLE), |s| controls::toggle(&mut s.g, s.clip, &Toggle::new(false), &at(Focus::Off), s.clip)),
        entry!(rect, "controls::toggle", "on", Fixed(TOGGLE), |s| controls::toggle(&mut s.g, s.clip, &Toggle::new(true), &at(Focus::Off), s.clip)),
        entry!(rect, "controls::toggle", "focused", Fixed(TOGGLE), |s| controls::toggle(&mut s.g, s.clip, &Toggle::new(true).with_labels("no", "yes"), &at(Focus::On), s.clip)),
        entry!(rect, "controls::slider", "default", Fixed(SLIDER), |s| controls::slider(&mut s.g, s.clip, &Slider::new(0.0, 100.0, 5.0, 40.0), &at(Focus::Off), s.clip)),
        entry!(rect, "controls::slider", "focused", Fixed(SLIDER), |s| controls::slider(&mut s.g, s.clip, &Slider::new(0.0, 100.0, 5.0, 40.0), &at(Focus::On), s.clip)),
        entry!(rect, "controls::slider", "at-min", Fixed(SLIDER), |s| controls::slider(&mut s.g, s.clip, &Slider::new(0.0, 100.0, 5.0, 0.0), &at(Focus::Off), s.clip)),
        entry!(rect, "controls::slider", "at-max", Fixed(SLIDER), |s| controls::slider(&mut s.g, s.clip, &Slider::new(0.0, 100.0, 5.0, 100.0), &at(Focus::Off), s.clip)),
        entry!(rect, "controls::slider", "decimals", Fixed(SLIDER), |s| controls::slider(&mut s.g, s.clip, &Slider::new(0.0, 1.0, 0.05, 0.35), &at(Focus::Off), s.clip)),
        entry!(rect, "controls::choice", "none-chosen", Fixed(CHOICE), |s| controls::choice(&mut s.g, s.clip, &Choice::new(&SIZES).with_other("another size"), &at(Focus::On), s.clip)),
        entry!(rect, "controls::choice", "chosen", Fixed(CHOICE), |s| controls::choice(&mut s.g, s.clip, &Choice::new(&SIZES).with_other("another size").with_value("medium"), &at(Focus::On), s.clip)),
        entry!(rect, "controls::choice", "unfocused", Fixed(CHOICE), |s| controls::choice(&mut s.g, s.clip, &Choice::new(&SIZES).with_other("another size").with_value("medium"), &at(Focus::Off), s.clip)),
        entry!(rect, "controls::choice", "other-typing", Fixed(CHOICE), |s| controls::choice(&mut s.g, s.clip, &other("extra large, tall", s.w), &at(Focus::On), s.clip)),
        entry!(owns(Rect::new(s.x, s.y, s.w, order("", "medium", s.w).height(s.w))), "controls::form", "focused", Fixed(FORM), |s| controls::form(&mut s.g, s.clip, &order("", "medium", s.w), &at(Focus::On), s.clip)),
        entry!(owns(Rect::new(s.x, s.y, s.w, refused(s.w).height(s.w))), "controls::form", "invalid", Fixed(FORM), |s| controls::form(&mut s.g, s.clip, &refused(s.w), &at(Focus::On), s.clip)),
        entry!(owns(Rect::new(s.x, s.y, s.w, on_button(s.w).height(s.w))), "controls::form", "on-submit", Fixed(FORM), |s| controls::form(&mut s.g, s.clip, &on_button(s.w), &at(Focus::On), s.clip)),
        entry!(owns(Rect::new(s.x, s.y, s.w, order("ana", "medium", s.w).height(s.w))), "controls::form", "unfocused", Fixed(FORM), |s| controls::form(&mut s.g, s.clip, &order("ana", "medium", s.w), &at(Focus::Off), s.clip)),
        // timeline
        entry!(rect, "timeline::Timeline::draw", "running-failed-waiting", Fixed(TIMELINE), |s| Timeline { window: Window::Last(45.0 * 60.0), ..Timeline::new(&lanes(), t_now()) }.draw(&mut s.g.pen(GROUND, s.clip), s.clip, &ts())).zellij(),
        entry!(rect, "timeline::Timeline::draw", "selected", Fixed(TIMELINE), |s| Timeline { window: Window::Last(45.0 * 60.0), selected: Some((2, 1)), ..Timeline::new(&lanes(), t_now()) }.draw(&mut s.g.pen(GROUND, s.clip), s.clip, &ts())),
        entry!(rect, "timeline::Timeline::draw", "at-rest", Fixed(TIMELINE), |s| Timeline { window: Window::Last(45.0 * 60.0), motion: Motion::off(), ..Timeline::new(&lanes(), t_now()) }.draw(&mut s.g.pen(GROUND, s.clip), s.clip, &ts())),
        entry!(rect, "timeline::Timeline::draw", "finished-run", Fixed([(64, 3), (44, 3), (20, 3)]), |s| Timeline { ..Timeline::new(&finished(), t_now()) }.draw(&mut s.g.pen(GROUND, s.clip), s.clip, &ts())),
        entry!(rect, "timeline::Timeline::draw", "many-lanes", Fixed([(64, 6), (44, 6), (20, 6)]), |s| Timeline { ..Timeline::new(&crowd(), t_now()) }.draw(&mut s.g.pen(GROUND, s.clip), s.clip, &ts())),
        entry!(rect, "timeline::Timeline::draw", "max-lanes", Fixed([(64, 5), (44, 5), (20, 5)]), |s| Timeline { max_lanes: 3, ..Timeline::new(&lanes(), t_now()) }.draw(&mut s.g.pen(GROUND, s.clip), s.clip, &ts())),
        entry!(rect, "timeline::Timeline::draw", "no-spans", Fixed([(64, 2), (44, 2), (20, 2)]), |s| Timeline { ..Timeline::new(&[], t_now()) }.draw(&mut s.g.pen(GROUND, s.clip), s.clip, &ts())),
        // meter
        entry!(rect, "meter::draw_group", "plain", Fixed([(70, 1), (44, 1), (14, 1)]), |s| meter::draw_group(&mut s.g.pen(GROUND, s.clip), s.clip, &[Meter::new("tokens", 412e3, 1e6, "tok")], &ms())),
        entry!(rect, "meter::draw_group", "thresholds-ahead", Fixed([(70, 1), (44, 1), (14, 1)]), |s| meter::draw_group(&mut s.g.pen(GROUND, s.clip), s.clip, &[Meter { thresholds: &[750e3, 900e3], ..Meter::new("tokens", 412e3, 1e6, "tok") }], &ms())),
        entry!(rect, "meter::draw_group", "one-threshold-crossed", Fixed([(70, 1), (44, 1), (14, 1)]), |s| meter::draw_group(&mut s.g.pen(GROUND, s.clip), s.clip, &[Meter { thresholds: &[750e3, 900e3], ..Meter::new("tokens", 820e3, 1e6, "tok") }], &ms())),
        entry!(rect, "meter::draw_group", "both-thresholds-crossed", Fixed([(70, 1), (44, 1), (14, 1)]), |s| meter::draw_group(&mut s.g.pen(GROUND, s.clip), s.clip, &[Meter { thresholds: &[750e3, 900e3], ..Meter::new("tokens", 960e3, 1e6, "tok") }], &ms())),
        entry!(rect, "meter::draw_group", "over-the-limit", Fixed([(70, 1), (44, 1), (14, 1)]), |s| meter::draw_group(&mut s.g.pen(GROUND, s.clip), s.clip, &[Meter { thresholds: &[750e3, 900e3], ..Meter::new("tokens", 1.08e6, 1e6, "tok") }], &ms())),
        entry!(rect, "meter::draw_group", "projection", Fixed(METER), |s| meter::draw_group(&mut s.g.pen(GROUND, s.clip), s.clip, &[Meter { rate: Some(245.0), resets_in: Some(4800.0), ..Meter::new("tokens", 412e3, 1e6, "tok") }], &ms())),
        entry!(rect, "meter::draw_group", "segmented", Fixed(METER), |s| meter::draw_group(&mut s.g.pen(GROUND, s.clip), s.clip, &[Meter { segments: &SHARES, thresholds: &[750e3], ..Meter::new("tokens", 507e3, 1e6, "tok") }], &ms())),
        entry!(rect, "meter::draw_group", "no-limit", Fixed([(70, 1), (44, 1), (14, 1)]), |s| meter::draw_group(&mut s.g.pen(GROUND, s.clip), s.clip, &[Meter::new("tokens", 412e3, 0.0, "tok")], &ms())),
        entry!(rect, "meter::draw_group", "group", Fixed([(72, 4), (44, 7), (14, 4)]), |s| meter::draw_group(&mut s.g.pen(GROUND, s.clip), s.clip, &budgets(), &ms())),
        entry!(rect, "meter::Meter::draw", "in-shared-columns", Fixed([(72, 1), (44, 2), (14, 1)]), |s| budgets()[2].draw(&mut s.g.pen(GROUND, s.clip), s.clip, &meter::layout(&budgets(), s.w), &ms())),
        // plot
        entry!(exact, "plot::Sparkline::pieces", "default", Fixed(STRIP), |s| Sparkline::new(&LATENCY).pieces(s.w, &st())),
        entry!(exact, "plot::Sparkline::pieces", "threshold", Fixed(STRIP), |s| Sparkline::new(&LATENCY).threshold(30.0).pieces(s.w, &st())),
        entry!(exact, "plot::Sparkline::pieces", "missing", Fixed([(20, 1), (12, 1), (5, 1)]), |s| Sparkline::new(&GAPPY).pieces(s.w, &st())),
        entry!(exact, "plot::Sparkline::pieces", "constant", Fixed([(14, 1), (8, 1), (3, 1)]), |s| Sparkline::new(&FLAT).pieces(s.w, &st())),
        entry!(exact, "plot::Sparkline::pieces", "empty", Fixed([(14, 1), (8, 1), (3, 1)]), |s| Sparkline::new(&[]).pieces(s.w, &st())),
        entry!(rect, "plot::Sparkline::draw", "default", Fixed(STRIP), |s| Sparkline::new(&LATENCY).draw(&mut s.g.pen(GROUND, s.clip), s.x, s.y, s.w, &st())),
        entry!(rect, "plot::LinePlot::draw", "one-series", Fixed(LINE), |s| LinePlot::new(&[Series::new("p99", &LATENCY)]).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(rect, "plot::LinePlot::draw", "two-series", Fixed(LINE), |s| LinePlot::new(&[ Series::new("p99", &LATENCY), Series::new("errors", &ERRORS) ]) .draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(rect, "plot::LinePlot::draw", "threshold", Fixed(LINE), |s| LinePlot::new(&[Series::new("p99", &LATENCY)]).threshold(30.0).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(rect, "plot::LinePlot::draw", "area", Fixed(LINE), |s| LinePlot::new(&[Series::new("p99", &LATENCY)]).fill(true).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(rect, "plot::LinePlot::draw", "x-ends", Fixed(LINE), |s| LinePlot::new(&[Series::new("p99", &LATENCY)]) .x(XAxis::Ends("-24h", "now")) .draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(rect, "plot::LinePlot::draw", "x-labels", Fixed(LINE), |s| LinePlot::new(&[Series::new("p99", &LATENCY)]) .x(XAxis::Labels(&HOURS)) .draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(rect, "plot::LinePlot::draw", "gaps", Fixed(LINE), |s| LinePlot::new(&[Series::new("p99", &GAPPY)]).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(rect, "plot::LinePlot::draw", "blocks", Fixed(LINE), |s| LinePlot::new(&[Series::new("p99", &LATENCY)]).threshold(30.0).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &blocks())),
        entry!(rect, "plot::LinePlot::draw", "no-data", Fixed(LINE), |s| LinePlot::new(&[]).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(picture, "plot::LinePlot::draw", "pixels", Fixed(LINE), |s| LinePlot::new(&[Series::new("p99", &LATENCY)]).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st().marks(s.pixels))),
        entry!(picture, "plot::LinePlot::draw", "pixels-two-series", Fixed(LINE), |s| LinePlot::new(&[Series::new("p99", &LATENCY), Series::new("errors", &ERRORS)]).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st().marks(s.pixels))).zellij(),
        entry!(picture, "plot::LinePlot::draw", "pixels-threshold", Fixed(LINE), |s| LinePlot::new(&[Series::new("p99", &LATENCY)]).threshold(30.0).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st().marks(s.pixels))),
        entry!(picture, "plot::LinePlot::draw", "pixels-area", Fixed(LINE), |s| LinePlot::new(&[Series::new("p99", &LATENCY)]).fill(true).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st().marks(s.pixels))),
        entry!(picture, "plot::LinePlot::draw", "pixels-gaps", Fixed(LINE), |s| LinePlot::new(&[Series::new("p99", &GAPPY)]).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st().marks(s.pixels))),
        entry!(exact, "plot::bar_pieces", "default", Fixed([(24, 1), (12, 1), (4, 1)]), |s| plot::bar_pieces(184.0, 240.0, s.w, P.blue)),
        entry!(exact, "plot::bar_pieces", "zero", Fixed([(24, 1), (12, 1), (4, 1)]), |s| plot::bar_pieces(0.0, 240.0, s.w, P.blue)),
        entry!(exact, "plot::bar_pieces", "over-its-max", Fixed([(24, 1), (12, 1), (4, 1)]), |s| plot::bar_pieces(400.0, 240.0, s.w, P.blue)),
        entry!(rows, "plot::BarChart::rows", "default", Fixed([(48, 4), (30, 4), (10, 4)]), |s| BarChart::new(&BARS).rows(s.w, &st())),
        entry!(rect, "plot::BarChart::draw", "default", Fixed([(48, 4), (30, 4), (10, 4)]), |s| BarChart::new(&BARS).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(rect, "plot::BarChart::draw", "threshold", Fixed([(48, 4), (30, 4), (10, 4)]), |s| BarChart::new(&BARS).threshold(150.0).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(rect, "plot::BarChart::draw", "no-values", Fixed([(48, 4), (30, 4), (10, 4)]), |s| BarChart::new(&BARS).values(false).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(rect, "plot::BarChart::draw", "empty", Fixed([(48, 4), (30, 4), (10, 4)]), |s| BarChart::new(&[]).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(rect, "plot::ColumnChart::draw", "default", Fixed(CHART), |s| ColumnChart::new(&BARS).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(rect, "plot::ColumnChart::draw", "threshold", Fixed(CHART), |s| ColumnChart::new(&BARS).threshold(150.0).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(picture, "plot::ColumnChart::draw", "pixels", Fixed(CHART), |s| ColumnChart::new(&BARS).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st().marks(s.pixels))),
        entry!(picture, "plot::ColumnChart::draw", "pixels-threshold", Fixed(CHART), |s| ColumnChart::new(&BARS).threshold(150.0).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st().marks(s.pixels))),
        entry!(rect, "plot::Histogram::draw", "default", Fixed(CHART), |s| Histogram::new(&samples()).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(rect, "plot::Histogram::draw", "median-marker", Fixed(CHART), |s| Histogram::new(&samples()).marker(Marker::Median).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(picture, "plot::Histogram::draw", "pixels", Fixed(CHART), |s| Histogram::new(&samples()).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st().marks(s.pixels))),
        entry!(picture, "plot::Histogram::draw", "pixels-median-marker", Fixed(CHART), |s| Histogram::new(&samples()).marker(Marker::Median).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st().marks(s.pixels))),
        entry!(rect, "plot::Scatter::draw", "default", Fixed(CHART), |s| Scatter::new(&points()).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(rect, "plot::Scatter::draw", "blocks", Fixed(CHART), |s| Scatter::new(&points()).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &blocks())),
        entry!(picture, "plot::Scatter::draw", "pixels", Fixed(CHART), |s| Scatter::new(&points()).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st().marks(s.pixels))),
        entry!(exact, "plot::heat_pieces", "default", Fixed(STRIP), |s| plot::heat_pieces(&LATENCY, s.w, Bounds::default(), &st())),
        entry!(exact, "plot::heat_pieces", "missing", Fixed([(20, 1), (12, 1), (5, 1)]), |s| plot::heat_pieces(&GAPPY, s.w, Bounds::default(), &st())),
        entry!(rect, "plot::Heatmap::draw", "default", Fixed([(40, 3), (28, 3), (9, 3)]), |s| Heatmap::new(&HEAT).draw(&mut s.g.pen(GROUND, s.clip), s.clip, &st())),
        entry!(exact, "plot::box_pieces", "default", Fixed([(32, 1), (20, 1), (5, 1)]), |s| plot::box_pieces(&samples(), s.w, Bounds::default(), &st())),
        entry!(exact, "plot::box_pieces", "empty", Fixed([(32, 1), (20, 1), (5, 1)]), |s| plot::box_pieces(&[], s.w, Bounds::default(), &st())),
        entry!(over, "plot::Braille::draw", "sine", Fixed([(40, 4), (24, 3), (8, 2)]), |s| sine(s.w, s.h).draw(&mut s.g.pen(GROUND, s.clip), s.x, s.y)).zellij(),
        entry!(over, "plot::Blocks::draw", "ramp", Fixed([(40, 3), (24, 3), (8, 2)]), |s| ramp(s.w, s.h).draw(&mut s.g.pen(GROUND, s.clip), s.x, s.y)).zellij(),
        // image
        entry!(rect, "image::halfblocks", "test-card", Fixed(PICTURE), |s| { let slot = under_tag(s); image::halfblocks(&mut s.g, &card(), slot, GROUND, s.clip) }).zellij(),
        entry!(rect, "image::halfblocks", "no-pixels", Fixed(PICTURE), |s| image::halfblocks(&mut s.g, &Image::from_rgba(0, 0, Vec::new()), s.clip, GROUND, s.clip)),
        entry!(owns(Rect::new(s.x, s.y, 24, 6)), "image::halfblocks", "cut-by-its-clip", Fixed([(28, 6), (24, 6), (10, 3)]), |s| image::halfblocks(&mut s.g, &card(), Rect::new(s.x, s.y, 24, 6), GROUND, s.clip)),
        entry!(kitty, "image::kitty_place", "test-card", Fixed(PICTURE), |s| image::kitty_place(&card().fit(s.w as u32 * s.cell.0 as u32, s.h as u32 * s.cell.1 as u32), s.w, s.h)).zellij(),
        entry!(run, "image::fallback_tag", "default", Fixed([(21, 1), (15, 1), (10, 1)]), |s| image::fallback_tag(&mut s.g.pen(GROUND, s.clip), s.x, s.y, P.grey1)),
        // parts::section comes last on purpose: an entry added in the middle moves every later
        // picture on its page, and a kitty placement is not pixel-identical at another row (ran
        // 2026-12-16: three blessed image.kitty_place pictures changed when it stood after frame)
        entry!(over, "parts::section", "open", Fixed(SECTION), |s| body(parts::section(&mut s.g.pen(GROUND, s.clip), s.clip, &sec("Retry storm in checkout", "", false), now(), MOTION), s)),
        entry!(over, "parts::section", "folded", Fixed(FOLDED), |s| parts::section(&mut s.g.pen(GROUND, s.clip), s.clip, &sec("Retry storm in checkout", "", true), now(), MOTION)),
        entry!(over, "parts::section", "folded-summary", Fixed(FOLDED), |s| parts::section(&mut s.g.pen(GROUND, s.clip), s.clip, &sec("Retry storm", "3 items", true), now(), MOTION)),
        entry!(over, "parts::section", "open-summary", Fixed(SECTION), |s| body(parts::section(&mut s.g.pen(GROUND, s.clip), s.clip, &sec("Retry storm", "checkout.rs", false), now(), MOTION), s)),
        entry!(over, "parts::section", "no-title", Fixed(SECTION), |s| body(parts::section(&mut s.g.pen(GROUND, s.clip), s.clip, &sec("", "", false), now(), MOTION), s)),
        entry!(over, "parts::section", "no-title-folded", Fixed(FOLDED), |s| parts::section(&mut s.g.pen(GROUND, s.clip), s.clip, &sec("", "2 lines", true), now(), MOTION)),
        entry!(over, "parts::section", "no-mark", Fixed(SECTION), |s| body(parts::section(&mut s.g.pen(GROUND, s.clip), s.clip, &Section { marks: None, ..sec("Retry storm", "", false) }, now(), MOTION), s)),
        entry!(over, "parts::section", "long-title", Fixed(FOLDED), |s| parts::section(&mut s.g.pen(GROUND, s.clip), s.clip, &sec("The retry loop in checkout has no backoff and takes the payment provider down with it", "3 items", true), now(), MOTION)),
        entry!(over, "parts::section", "wide-glyphs", Fixed(FOLDED), |s| parts::section(&mut s.g.pen(GROUND, s.clip), s.clip, &sec("日本語のタイトルも切れる 🎉", "3 件", true), now(), MOTION)),
        entry!(over, "parts::section", "focused", Fixed(SECTION), |s| body(parts::section(&mut s.g.pen(GROUND, s.clip), s.clip, &Section { ring: &FOCUS, ..sec("Retry storm in checkout", "", false) }, now(), MOTION), s)),
        entry!(over, "parts::section", "focused-folded", Fixed(FOLDED), |s| parts::section(&mut s.g.pen(GROUND, s.clip), s.clip, &Section { ring: &FOCUS, ..sec("Retry storm in checkout", "3 items", true) }, now(), MOTION)),
        entry!(over, "parts::section", "folded-in-a-taller-room", Fixed(SECTION), |s| parts::section(&mut s.g.pen(GROUND, s.clip), s.clip, &sec("Retry storm in checkout", "3 items", true), now(), MOTION)),
        entry!(over, "parts::section", "stacked-folded", Fixed([(48, 6), (32, 6), (12, 6)]), |s| section_stack(s, 6)),
        entry!(over, "select::highlight", "prose", Fixed([(48, 3), (40, 3), (14, 3)]), |s| { s.prose(); select::highlight(&mut s.g, &Selection::new((s.x + 4, s.y), (s.x + 1, s.y + 2)), s.clip, Look::of(P)) }),
        entry!(over, "select::highlight", "one-word", Fixed([(48, 3), (40, 3), (14, 3)]), |s| { s.prose(); let word = select::unit_at(&s.g, s.x + 6, s.y + 1, select::Unit::Word, s.clip).unwrap_or(Selection::new((s.x, s.y), (s.x, s.y))); select::highlight(&mut s.g, &word, s.clip, Look::of(P)) }),
        entry!(over, "select::highlight", "striped-rows", Fixed([(40, 4), (34, 4), (12, 4)]), |s| { s.stripes(); select::highlight(&mut s.g, &Selection::new((s.x + 7, s.y), (s.x + 16, s.y + 2)), s.clip, Look::of(P)) }),
        // tables: after everything else, so the pictures above keep their place on their pages
        entry!(pieces, "widgets::path_pieces", "with-line", Fixed([(34, 1), (22, 1), (9, 1)]), |s| widgets::path_pieces(&th(), "crates/margin/src/util.rs:41", s.w as usize)).zellij(),
        entry!(pieces, "widgets::path_pieces", "wide-glyphs", Fixed([(34, 1), (16, 1), (9, 1)]), |s| widgets::path_pieces(&th(), "notes/日本語/メモ.md:120:8", s.w as usize)),
        entry!(pieces, "widgets::path_pieces", "no-directory", Fixed([(34, 1), (12, 1), (5, 1)]), |s| widgets::path_pieces(&th(), "Cargo.toml", s.w as usize)),
        entry!(pieces, "widgets::diff_pieces", "both", Auto, |s| widgets::diff_pieces(&th(), 128, 41, 5, 5)),
        entry!(pieces, "widgets::diff_pieces", "nothing-removed", Auto, |s| widgets::diff_pieces(&th(), 67, 0, 5, 5)),
        entry!(pieces, "widgets::diff_pieces", "large", Auto, |s| widgets::diff_pieces(&th(), 12_345, 1_999_999, 5, 5)),
        entry!(lines, "widgets::wrap_pieces", "three-lines", Fixed([(48, 3), (30, 3), (12, 3)]), |s| widgets::wrap_pieces(&[("A handler's timeout. ".into(), Style::fg(P.fg).bold()), ("Not drawn, so it does not break a snapshot, but a test of it sleeps.".into(), Style::fg(P.fg))], s.w as usize, 3)),
        entry!(lines, "widgets::wrap_pieces", "path", Fixed([(40, 3), (20, 3), (9, 3)]), |s| widgets::wrap_pieces(&widgets::path_pieces(&th(), "crates/margin/src/components.rs:2147", usize::MAX), s.w as usize, 3)),
        entry!(lines, "widgets::wrap_pieces", "wide-glyphs", Fixed([(40, 2), (14, 2), (5, 2)]), |s| widgets::wrap_pieces(&[("日本語のタイトルも折り返す and Latin".into(), Style::fg(P.fg))], s.w as usize, 2)),
        entry!(table(cols(), th(), Some(1)), "widgets::table_header", "selected-on-a-stripe", Fixed(TABLE_AT), |s| widgets::table_header(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &cols(), &widgets::table_layout(&cols(), s.w), &th())),
        entry!(table(cols(), th(), Some(2)), "widgets::table_header", "selected-on-the-ground", Fixed(TABLE_AT), |s| widgets::table_header(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &cols(), &widgets::table_layout(&cols(), s.w), &th())),
        entry!(rows, "widgets::table_card", "review", Fixed([(76, 1), (36, 2), (16, 4)]), |s| widgets::table_card(&th(), &card_cols(), &widgets::card_layout(&card_cols(), s.w), &card_cells(), false)).zellij(),
        entry!(rows, "widgets::table_card", "focused", Fixed([(76, 1), (36, 3), (16, 7)]), |s| widgets::table_card(&th(), &card_cols(), &widgets::card_layout(&card_cols(), s.w), &card_cells(), true)),
        entry!(rows, "widgets::table_card", "search-hit", Fixed([(64, 3), (40, 3), (18, 3)]), |s| widgets::table_card(&th(), &hit_cols(), &widgets::card_layout(&hit_cols(), s.w), &hit_cells(s.w), false)),
        entry!(rows, "widgets::table_card", "empty-cells", Fixed([(76, 1), (36, 1), (16, 2)]), |s| widgets::table_card(&th(), &card_cols(), &widgets::card_layout(&card_cols(), s.w), &[Vec::new(), widgets::id_pieces(&th(), "#1466"), vec![("Bump png to 0.17".into(), Style::fg(P.fg))]], false)),
        // The table entries of 2026-12-16 (pills, bars, sort arrows, the totals row) sit after the picture, not beside
        // the other table entries: placed above it they moved it down its page, and its six goldens then differed by
        // 1 to 13 pixels (ran 2026-12-16).
        entry!(owns(Rect::new(s.x, s.y, s.w, 1)), "widgets::table_pill", "soft", Fixed(PILL_AT), |s| widgets::table_pill(&mut s.g.pen(GROUND, s.clip), s.x, s.y, Slot { col: 0, x: 0, w: s.w }, Align::Left, &soft_pill("failing", P.red, GROUND))),
        entry!(owns(Rect::new(s.x, s.y, s.w, 1)), "widgets::table_pill", "solid", Fixed(PILL_AT), |s| widgets::table_pill(&mut s.g.pen(GROUND, s.clip), s.x, s.y, Slot { col: 0, x: 0, w: s.w }, Align::Left, &PillCell { text: "merged", mark: "", look: Pill { fill: P.purple, ink: P.bg0 }, accent: P.purple, short: false })),
        entry!(owns(Rect::new(s.x, s.y, s.w, 1)), "widgets::table_pill", "right-with-a-mark", Fixed([(16, 1), (10, 1), (3, 1)]), |s| widgets::table_pill(&mut s.g.pen(GROUND, s.clip), s.x, s.y, Slot { col: 0, x: 0, w: s.w }, Align::Right, &PillCell { mark: "✓", ..soft_pill("approved", P.green, GROUND) })),
        entry!(owns(Rect::new(s.x, s.y, s.w, 1)), "widgets::table_pill", "one-cell", Fixed([(3, 1), (2, 1), (1, 1)]), |s| widgets::table_pill(&mut s.g.pen(GROUND, s.clip), s.x, s.y, Slot { col: 0, x: 0, w: s.w }, Align::Left, &soft_pill("failing", P.red, GROUND))),
        entry!(status_rows, "widgets::table_pill", "in-rows", Fixed([(46, 4), (30, 4), (14, 4)]), |s| widgets::table_pill(&mut s.g.pen(GROUND, s.clip), s.x, s.y, widgets::table_layout(&status_cols(), s.w)[1], Align::Left, &soft_pill("merged", P.purple, GROUND))).zellij(),
        entry!(owns(Rect::new(s.x, s.y, s.w, 1)), "widgets::table_bar", "partial", Fixed(CELL_BAR_AT), |s| widgets::table_bar(&mut s.g.pen(GROUND, s.clip), s.x, s.y, Slot { col: 0, x: 0, w: s.w }, &bar_cell(0.45, "45%"))),
        entry!(owns(Rect::new(s.x, s.y, s.w, 1)), "widgets::table_bar", "full", Fixed(CELL_BAR_AT), |s| widgets::table_bar(&mut s.g.pen(GROUND, s.clip), s.x, s.y, Slot { col: 0, x: 0, w: s.w }, &bar_cell(1.0, "100%"))),
        entry!(owns(Rect::new(s.x, s.y, s.w, 1)), "widgets::table_bar", "empty", Fixed(CELL_BAR_AT), |s| widgets::table_bar(&mut s.g.pen(GROUND, s.clip), s.x, s.y, Slot { col: 0, x: 0, w: s.w }, &bar_cell(0.0, "0%"))),
        entry!(owns(Rect::new(s.x, s.y, s.w, 1)), "widgets::table_bar", "a-count", Fixed(CELL_BAR_AT), |s| widgets::table_bar(&mut s.g.pen(GROUND, s.clip), s.x, s.y, Slot { col: 0, x: 0, w: s.w }, &BarCell { label_w: 5, ..bar_cell(0.3, "3/10") })),
        entry!(table(sorted(0, widgets::Sort::Desc), th(), None), "widgets::table_header", "sorted-descending", Fixed(TABLE_AT), |s| widgets::table_header(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &sorted(0, widgets::Sort::Desc), &widgets::table_layout(&sorted(0, widgets::Sort::Desc), s.w), &th())).zellij(),
        entry!(owns(Rect::new(s.x, s.y, widgets::table_width(&widgets::table_layout(&sorted(3, widgets::Sort::Asc), s.w)), 2)), "widgets::table_header", "sorted-ascending-alone", Fixed([(64, 2), (44, 2), (18, 2)]), |s| widgets::table_header(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &sorted(3, widgets::Sort::Asc), &widgets::table_layout(&sorted(3, widgets::Sort::Asc), s.w), &th())),
        entry!(under_table(cols(), th()), "widgets::table_footer", "under-rows", Fixed([(64, 8), (44, 8), (18, 8)]), |s| widgets::table_footer(&mut s.g.pen(GROUND, s.clip), s.x, s.y + 6, &cols(), &widgets::table_layout(&cols(), s.w), &totals(), &th())).zellij(),
        entry!(owns(Rect::new(s.x, s.y, widgets::table_width(&widgets::table_layout(&cols(), s.w)), 2)), "widgets::table_footer", "alone", Fixed([(64, 2), (44, 2), (18, 2)]), |s| widgets::table_footer(&mut s.g.pen(GROUND, s.clip), s.x, s.y, &cols(), &widgets::table_layout(&cols(), s.w), &totals(), &th())),
        // muting: a pass over drawn cells, shown on a strip of the palette, normal over muted
        entry!(rect, "mute::region", "palette", Fixed([(52, 6), (40, 6), (14, 6)]), |s| { s.palette_rows(); mute::region(&mut s.g, Rect::new(s.x, s.y + 3, s.w, 3), GROUND, Mute::DONE) }),
        // strip: last, for the same reason
        entry!(rect, "strip::draw", "an-act-in-a-state", Fixed([(64, 2), (40, 2), (24, 5)]), |s| strip::draw(&mut s.g.pen(GROUND, s.clip), s.clip, &race(), &INKS)),
        entry!(rect, "strip::draw", "three-lanes", Fixed([(58, 3), (44, 3), (26, 5)]), |s| strip::draw(&mut s.g.pen(GROUND, s.clip), s.clip, &handover(), &INKS)),
        entry!(rect, "strip::draw", "no-steps", Fixed([(40, 1), (20, 1), (6, 1)]), |s| strip::draw(&mut s.g.pen(GROUND, s.clip), s.clip, &[], &INKS)),
    ]
}

// ---------------------------------------------------------------------------------------------
// layout

/// The three clip sizes of an entry. An `Auto` entry is drawn once with room to spare to learn
/// its natural width.
fn sizes(e: &Entry, cell: (u16, u16)) -> [(u16, u16); 3] {
    match e.sizes {
        Fixed(s) => s,
        Auto => {
            let mut probe = Stage::new(200, 1, cell);
            (e.draw)(&mut probe);
            let natural = probe.own.map_or(0, |r| r.w).clamp(1, 100);
            [(natural + 6, 1), (natural, 1), (natural.div_ceil(2), 1)]
        }
    }
}

/// Every entry drawn at its three sizes.
fn stages(entries: &[Entry], term: Reported) -> Vec<[Stage; 3]> {
    entries
        .iter()
        .map(|e| {
            sizes(e, term.cell).map(|(w, h)| {
                let mut s = Stage::new(w, h, term.cell);
                s.pixels = Render::Auto.on(term).marks;
                (e.draw)(&mut s);
                s.finish();
                s
            })
        })
        .collect()
}

/// Where an entry sits: its page, its label's row, and each stage's top left.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Block {
    entry: usize,
    page: usize,
    y: u16,
    xs: [u16; 3],
}

/// Lay the entries out top to bottom on pages `rows` high: row 0 is the page's title, then for
/// each entry a label row and its three stages side by side. An entry never splits.
fn paginate(entries: &[Entry], stages: &[[Stage; 3]], only_zellij: bool, rows: u16) -> Vec<Block> {
    let (mut page, mut y) = (0usize, 2u16);
    let mut out = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        if only_zellij && !e.zellij {
            continue;
        }
        let tall = 1 + stages[i].iter().map(|s| s.g.h).max().unwrap_or(0);
        if y > 2 && y + tall > rows {
            page += 1;
            y = 2;
        }
        let mut x = 1u16;
        let xs = [0, 1, 2].map(|k| {
            let at = x;
            x += stages[i][k].g.w + 1;
            at
        });
        out.push(Block { entry: i, page, y, xs });
        y += tall;
    }
    out
}

/// What a page has beside its cells: the kitty placements (the cell each starts at and its
/// escape), and the pictures the components drew, each where its stage sits on the page.
#[derive(Default)]
struct Over {
    placements: Vec<(u16, u16, String)>,
    pictures: Vec<Shown>,
}

/// Draw one page.
fn draw_page(g: &mut Grid, page: usize, entries: &[Entry], stages: &[[Stage; 3]], blocks: &[Block], kitty: bool) -> Over {
    let dim = Style::fg(P.grey0).on(MAT);
    g.fill(g.area(), Style::default().on(MAT));
    let pages = blocks.last().map_or(1, |b| b.page + 1);
    g.put(1, 0, &format!("vellum gallery · page {}/{pages}", page + 1), Style::fg(P.grey2).on(MAT).bold());
    g.put(40, 0, &format!("now {} · n next · p previous · q quits", now()), dim);
    let mut over = Over::default();
    for b in blocks.iter().filter(|b| b.page == page) {
        let e = &entries[b.entry];
        let x = g.put(1, b.y, e.name, Style::fg(P.grey2).on(MAT));
        g.put(x, b.y, &format!(" · {}", e.state), dim);
        for (k, s) in stages[b.entry].iter().enumerate() {
            let (ox, oy) = (b.xs[k], b.y + 1);
            for y in 0..s.g.h {
                for x in 0..s.g.w {
                    if let (Some(src), Some(dst)) = (s.g.get(x, y), g.get_mut(ox + x, oy + y)) {
                        *dst = src.clone();
                    }
                }
            }
            for (slot, esc) in &s.kitty {
                if kitty {
                    over.placements.push((ox + slot.x, oy + slot.y, esc.clone()));
                } else {
                    g.put_clipped(
                        ox + slot.x,
                        oy + slot.y,
                        "no kitty graphics",
                        Style::fg(P.red).on(GROUND),
                        Rect::new(ox + slot.x, oy + slot.y, slot.w, slot.h),
                    );
                }
            }
            // a picture moves with its stage and is cut where the screen ends
            let window = Rect::new(ox, oy, s.g.w, s.g.h).intersect(g.area());
            for (n, picture) in s.pictures.iter().enumerate() {
                over.pictures.push(picture.clone().shown_through(format!("{}#{n}", e.file(k)), ox as i32, oy as i32, window));
            }
        }
    }
    over
}

// ---------------------------------------------------------------------------------------------
// the manifest

fn json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A callsite as a reader meets it: on one line, and without the stage's `s.` before the grid,
/// the clip and the place (`s.g.pen(GROUND, s.clip), s.x` reads `g.pen(GROUND, clip), x`).
fn callsite(call: &str) -> String {
    let flat = call.split_whitespace().collect::<Vec<_>>().join(" ");
    let (mut out, mut quoted, mut prev) = (String::new(), false, ' ');
    let cs: Vec<char> = flat.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c == '"' && prev != '\\' {
            quoted = !quoted;
        }
        let word_start = !(prev.is_alphanumeric() || prev == '_' || prev == '.');
        if !quoted && word_start && c == 's' && cs.get(i + 1) == Some(&'.') {
            i += 2;
            prev = '.';
            continue;
        }
        out.push(c);
        prev = c;
        i += 1;
    }
    // rustfmt breaks a long call over lines and leaves a comma before the closing bracket
    out.replace("( ", "(").replace(", )", ")").replace(" )", ")")
}

/// What `tools/gallery` reads: the page size, and for every picture its file name, the cells
/// to cut from which page, the snapshot, and what the stage counted.
fn manifest() -> String {
    let entries = entries();
    let stages = stages(&entries, NOMINAL);
    let all = paginate(&entries, &stages, false, PAGE.1);
    let zj = paginate(&entries, &stages, true, PAGE.1);
    let pages = |b: &[Block]| b.last().map_or(0, |b| b.page + 1);
    let mut out =
        format!("{{\"cols\":{},\"rows\":{},\"now\":{NOW},\"pages\":{},\"zellij_pages\":{},\"entries\":[\n", PAGE.0, PAGE.1, pages(&all), pages(&zj));
    for (i, e) in entries.iter().enumerate() {
        let at = |blocks: &[Block], k: usize| {
            blocks
                .iter()
                .find(|b| b.entry == i)
                .map(|b| format!("{{\"page\":{},\"col\":{},\"row\":{}}}", b.page, b.xs[k], b.y + 1))
                .unwrap_or("null".into())
        };
        let _ = write!(
            out,
            "{{\"name\":{},\"state\":{},\"call\":{},\"zellij\":{},\"pictures\":[",
            json(e.name),
            json(e.state),
            json(&callsite(e.call)),
            e.zellij
        );
        for (k, s) in stages[i].iter().enumerate() {
            let notes = s.notes.iter().map(|n| json(n)).collect::<Vec<_>>().join(",");
            let _ = write!(
                out,
                "{}{{\"width\":{},\"file\":{},\"clip\":[{},{}],\"cells\":[{},{}],\"at\":{},\"zellij_at\":{},\"bare\":{},\"spill\":{},\"notes\":[{notes}],\"text\":{}}}",
                if k > 0 { "," } else { "" },
                json(WIDTHS[k]),
                json(&e.file(k)),
                s.w,
                s.h,
                s.g.w,
                s.g.h,
                at(&all, k),
                at(&zj, k),
                s.bare,
                s.spill,
                json(&s.text)
            );
        }
        let _ = writeln!(out, "]}}{}", if i + 1 < entries.len() { "," } else { "" });
    }
    out.push_str("]}\n");
    out
}

// ---------------------------------------------------------------------------------------------
// the terminal

/// Ask the terminal what it can show: its cell size, then the kitty graphics query and DA1.
/// A terminal that names no cell size gets the nominal one, so the stages still have a size.
fn probe(term: &mut Terminal, parser: &mut Parser, clock: &Instant) -> Reported {
    let _ = term.write(&format!("\x1b[16t{}", kitty_probe()));
    let mut heard = Reported::default();
    let start = Instant::now();
    while start.elapsed().as_millis() < 700 {
        let Ok(polled) = term.poll(&[], 100) else { break };
        if parser.feed(&polled.input, clock.elapsed().as_secs_f64()).iter().any(|ev| heard.hear(ev)) {
            break;
        }
    }
    if heard.cell.0 == 0 || heard.cell.1 == 0 {
        let sz = term.size();
        let from_size = (sz.px_w / sz.cols.max(1), sz.px_h / sz.rows.max(1));
        heard.cell = if from_size.0 == 0 || from_size.1 == 0 { NOMINAL_CELL } else { from_size };
    }
    heard
}

/// The gallery on vellum's run loop: one page of stages at a time. A frame per key or resize
/// and no wake of its own, so an idle gallery uses no CPU, the settle signal tools/shot waits
/// for.
struct Viewer {
    entries: Vec<Entry>,
    stages: Vec<[Stage; 3]>,
    blocks: Vec<Block>,
    page: usize,
    kitty: bool,
    quit: bool,
}

impl Viewer {
    fn pages(&self) -> usize {
        self.blocks.last().map_or(1, |b| b.page + 1)
    }
}

impl App for Viewer {
    type End = ();

    fn frame(&mut self, _now: f64, screen: &Screen) -> Frame {
        let sz = screen.size();
        let mut grid = Grid::new(sz.cols, sz.rows);
        let over = draw_page(&mut grid, self.page, &self.entries, &self.stages, &self.blocks, self.kitty);
        // a frame drawn whole (the first, a turned page, a resize) lost every placement: take
        // down what the last page placed, then place this page's. The loop sends the pictures
        let mut after = String::new();
        if screen.shown().is_none() {
            after.push_str("\x1b_Ga=d,d=A,q=2\x1b\\");
            for (x, y, esc) in &over.placements {
                if *x < grid.w && *y < grid.h {
                    let _ = write!(after, "\x1b[{};{}H{esc}", y + 1, x + 1);
                }
            }
        }
        Frame { grid, after, pictures: over.pictures }
    }

    fn next(&mut self, _now: f64, _screen: &mut Screen) -> Next<()> {
        if self.quit {
            Next::End(())
        } else {
            Next::Sleep(Default::default())
        }
    }

    fn input(&mut self, event: Event, _now: f64, screen: &mut Screen) {
        match event {
            Event::Key(Key::Char('q'), _) => self.quit = true,
            Event::Key(Key::Char('c'), m) if m.ctrl => self.quit = true,
            Event::Key(Key::Char('n' | ' '), _) if self.page + 1 < self.pages() => {
                self.page += 1;
                screen.repaint();
            }
            Event::Key(Key::Char('p'), _) if self.page > 0 => {
                self.page -= 1;
                screen.repaint();
            }
            _ => {}
        }
    }
}

fn show(only_zellij: bool, first: usize) -> std::io::Result<()> {
    let mut term = Terminal::enter(Modes::default())?;
    let mut parser = Parser::new();
    let clock = Instant::now();
    let heard = probe(&mut term, &mut parser, &clock);
    let entries = entries();
    let stages = stages(&entries, heard);
    let blocks = paginate(&entries, &stages, only_zellij, PAGE.1);
    let mut viewer = Viewer { entries, stages, blocks, page: 0, kitty: heard.graphics, quit: false };
    viewer.page = first.min(viewer.pages() - 1);
    run::run(&mut term, parser, &mut viewer, || clock.elapsed().as_secs_f64())?;
    Ok(())
}

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    if has("--manifest") {
        print!("{}", manifest());
        return Ok(());
    }
    if has("--list") {
        for e in entries() {
            println!("{:<28} {:<18} {}", e.name, e.state, callsite(e.call));
        }
        for (name, why) in NOT_SHOWN {
            println!("{name:<28} not shown: {why}");
        }
        return Ok(());
    }
    if let Some(at) =
        args.iter().position(|a| a == "--at").and_then(|i| args.get(i + 1)).and_then(|n| n.parse::<f64>().ok()).filter(|n| n.is_finite())
    {
        let _ = AT.set(at);
    }
    let page = args.iter().position(|a| a == "--page").and_then(|i| args.get(i + 1)).and_then(|n| n.parse::<usize>().ok()).unwrap_or(1);
    show(has("--zellij"), page.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    /// Entries the scan cannot find, because they return text or an escape sequence and no
    /// pieces: held to exist in the source by `every_public_component_has_an_entry`.
    const BESIDE_THE_SCAN: &[&str] = &["parts::spinner", "parts::clock_text", "image::kitty_place"];

    /// `'a ` and `'g ` out of a signature, so `&'g mut Grid` reads `&mut Grid`.
    fn without_lifetimes(sig: &str) -> String {
        let cs: Vec<char> = sig.chars().collect();
        let (mut out, mut i) = (String::new(), 0);
        while i < cs.len() {
            if cs[i] == '\'' && cs.get(i + 1).is_some_and(|c| c.is_alphabetic() || *c == '_') {
                i += 1;
                while i < cs.len() && (cs[i].is_alphanumeric() || cs[i] == '_') {
                    i += 1;
                }
                if cs.get(i) == Some(&' ') {
                    i += 1;
                }
                continue;
            }
            out.push(cs[i]);
            i += 1;
        }
        out
    }

    /// The public functions of one source file that are components: each takes a `&mut Grid` or
    /// a `&mut Pen`, or returns pieces. `Grid`'s and `Pen`'s own methods are what a component
    /// draws with, not components. Reading stops at the file's test module.
    fn components_in(module: &str, src: &str) -> Vec<String> {
        let lines: Vec<&str> = src.lines().collect();
        let (mut out, mut owner): (Vec<String>, Option<String>) = (Vec::new(), None);
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i];
            if line.starts_with("#[cfg(test)]") {
                break;
            }
            if let Some(rest) = line.strip_prefix("impl") {
                // `impl<'a> Sparkline<'a> {`, `impl Default for PlotStyle {`: the type's name
                let rest = rest.trim_start_matches(|c| c != ' ').trim();
                let ty = rest.rsplit(" for ").next().unwrap_or(rest);
                owner = Some(ty.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect());
            } else if line.starts_with('}') {
                owner = None;
            }
            let indent = line.len() - line.trim_start().len();
            let method = indent == 4 && owner.is_some();
            if let Some(rest) = line.trim_start().strip_prefix("pub fn ").filter(|_| indent == 0 || method) {
                let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                // the signature runs to its body's brace, over as many lines as rustfmt gave it
                let mut sig = String::new();
                while i < lines.len() {
                    sig.push_str(lines[i].trim());
                    sig.push(' ');
                    if lines[i].contains('{') || lines[i].trim_end().ends_with(';') {
                        break;
                    }
                    i += 1;
                }
                let sig = without_lifetimes(sig.split('{').next().unwrap_or(""));
                let returns = sig.rsplit("->").next().filter(|_| sig.contains("->")).unwrap_or("");
                let draws = sig.contains("&mut Grid") || sig.contains("&mut Pen") || returns.contains("Vec<Piece>");
                let primitive = method && matches!(owner.as_deref(), Some("Grid" | "Pen"));
                if draws && !primitive {
                    out.push(match (&owner, method) {
                        (Some(ty), true) => format!("{module}::{ty}::{name}"),
                        _ => format!("{module}::{name}"),
                    });
                }
            }
            i += 1;
        }
        out
    }

    /// Every component in `src/`, by walking it: a new module is read without being named here.
    fn public_components() -> (BTreeSet<String>, String) {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let (mut found, mut all) = (BTreeSet::new(), String::new());
        let mut dirs = vec![src.clone()];
        while let Some(dir) = dirs.pop() {
            for f in std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().path()) {
                if f.is_dir() {
                    dirs.push(f);
                } else if f.extension().is_some_and(|e| e == "rs") {
                    let stem = f.file_stem().unwrap().to_string_lossy().into_owned();
                    // `src/plot/mod.rs` is the module `plot`
                    let module = if stem == "mod" { f.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned() } else { stem };
                    let text = std::fs::read_to_string(&f).unwrap();
                    found.extend(components_in(&module, &text));
                    let _ = writeln!(all, "// mod {module}\n{text}");
                }
            }
        }
        (found, all)
    }

    /// The gallery is derived from the code: a public component with no entry fails here, and
    /// so does a line of `NOT_SHOWN` or `BESIDE_THE_SCAN` that names nothing any more.
    #[test]
    fn every_public_component_has_an_entry() {
        let (found, source) = public_components();
        assert!(
            found.contains("parts::pill") && found.contains("plot::LinePlot::draw") && found.contains("widgets::who_pieces"),
            "the scan lost its footing: {found:?}"
        );
        assert!(
            !found.iter().any(|n| n.starts_with("grid::Grid::") || n.starts_with("pen::Pen::")),
            "the grid's and the pen's own methods are not components"
        );
        let shown: BTreeSet<String> = entries().iter().map(|e| e.name.to_string()).collect();
        let excused: BTreeSet<String> = NOT_SHOWN.iter().map(|(n, _)| n.to_string()).collect();
        let missing: Vec<&String> = found.iter().filter(|n| !shown.contains(*n) && !excused.contains(*n)).collect();
        assert!(
            missing.is_empty(),
            "public components with no gallery entry: {missing:?}\nadd entries for each in crates/vellum/examples/gallery.rs (`entries`), at three widths and in its notable states, \
             or a line in NOT_SHOWN with the reason; then `tools/gallery` and read the pictures"
        );
        let stale: Vec<&String> = excused.iter().filter(|n| !found.contains(*n)).collect();
        assert!(stale.is_empty(), "NOT_SHOWN names what the scan no longer finds: {stale:?}");
        for (name, why) in NOT_SHOWN {
            assert!(!why.is_empty() && !shown.contains(*name), "{name}: an excuse needs a reason, and an entry needs no excuse");
        }
        for name in &shown {
            if found.contains(name) {
                continue;
            }
            assert!(
                BESIDE_THE_SCAN.contains(&name.as_str()),
                "the entry {name} names no public component the scan finds; fix the name or list it in BESIDE_THE_SCAN"
            );
            let (module, f) = name.split_once("::").unwrap();
            let at = source.find(&format!("// mod {module}\n")).unwrap_or_else(|| panic!("{name}: no module {module}"));
            let body = &source[at..];
            let end = body[1..].find("// mod ").map_or(body.len(), |e| e + 1);
            assert!(body[..end].contains(&format!("\npub fn {f}(")), "{name}: no `pub fn {f}` in {module}");
        }
        for name in BESIDE_THE_SCAN {
            assert!(shown.contains(*name), "BESIDE_THE_SCAN names {name}, which has no entry");
        }
    }

    /// The scan itself, on a source that has each shape it must tell apart.
    #[test]
    fn the_scan_finds_drawing_functions_and_pieces_and_nothing_else() {
        let src = "\
pub fn pill(pen: &mut Pen, x: u16) -> u16 {
pub fn width(s: &str) -> usize {
pub fn who_pieces(th: &Theme, name: &str) -> Vec<Piece> {
fn private(g: &mut Grid) {
pub(crate) fn inner(g: &mut Grid) {
pub fn long(
    g: &mut Grid,
    x: u16,
) -> u16 {
impl<'a> BarChart<'a> {
    pub fn new(bars: &'a [Bar<'a>]) -> BarChart<'a> {
    pub fn rows(&self, width: u16) -> Vec<Vec<Piece>> {
    pub fn draw(&self, g: &mut Grid, r: Rect) -> u16 {
}
impl<'g> Pen<'g> {
    pub fn new(g: &'g mut Grid, r: Rect) -> Pen<'g> {
    pub fn pieces(&mut self, x: i64, ps: &[Piece]) {
}
impl Grid {
    pub fn pen(&mut self, ground: Rgb, clip: Rect) -> Pen<'_> {
}
#[cfg(test)]
mod tests {
pub fn helper(g: &mut Grid) {
";
        assert_eq!(components_in("m", src), ["m::pill", "m::who_pieces", "m::long", "m::BarChart::rows", "m::BarChart::draw"]);
    }

    /// Every entry draws at every size without a panic, a picture's name is unique and safe as
    /// a file name, a callsite is one line, and a row of three stages fits the page.
    #[test]
    fn every_entry_draws_and_fits_the_page() {
        let entries = entries();
        let stages = stages(&entries, NOMINAL);
        let mut files = BTreeSet::new();
        for (e, st) in entries.iter().zip(&stages) {
            assert!(
                !callsite(e.call).contains('\n') && callsite(e.call).contains(e.name.rsplit("::").next().unwrap()),
                "{}: its callsite is not its call: {}",
                e.name,
                callsite(e.call)
            );
            for k in 0..3 {
                let f = e.file(k);
                assert!(f.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)), "{f}: not a file name");
                assert!(files.insert(f.clone()), "{f}: two pictures with one name");
            }
            let wide: u16 = 1 + st.iter().map(|s| s.g.w + 1).sum::<u16>();
            let tall = 3 + st.iter().map(|s| s.g.h).max().unwrap();
            assert!(wide <= PAGE.0 && tall <= PAGE.1, "{} {}: {wide}x{tall} cells do not fit a {}x{} page", e.name, e.state, PAGE.0, PAGE.1);
            assert!(st[0].w >= st[1].w && st[1].w >= st[2].w, "{} {}: wide, natural, too narrow must not grow", e.name, e.state);
        }
        for only_zellij in [false, true] {
            let blocks = paginate(&entries, &stages, only_zellij, PAGE.1);
            assert_eq!(blocks.len(), entries.iter().filter(|e| e.zellij || !only_zellij).count());
            for b in &blocks {
                let bottom = b.y + 1 + stages[b.entry].iter().map(|s| s.g.h).max().unwrap();
                assert!(b.y >= 2 && bottom <= PAGE.1, "{:?} runs off its page", b);
            }
        }
    }

    /// The stage's own bookkeeping, on three components made for it: one that paints all it
    /// owns, one that leaves a cell bare, one that writes outside its clip.
    #[test]
    fn a_stage_counts_bare_cells_and_spills() {
        let mut clean = Stage::new(4, 1, NOMINAL_CELL);
        clean.g.fill(clean.clip, Style::default().on(GROUND));
        clean.owns(clean.clip);
        clean.finish();
        assert_eq!((clean.bare, clean.spill), (0, 0));
        assert_eq!(clean.g.get(0, 0).unwrap().style.bg, Some(MAT), "the mat is painted around the clip");

        let mut bare = Stage::new(4, 1, NOMINAL_CELL);
        bare.g.fill(Rect::new(1, 1, 3, 1), Style::default().on(GROUND));
        bare.owns(bare.clip);
        bare.finish();
        assert_eq!((bare.bare, bare.spill), (1, 0));
        assert_eq!(bare.g.get(4, 1).unwrap().style.bg, Some(BARE));
        assert!(bare.text.contains("aaa."), "the snapshot is taken before the mat is painted: {}", bare.text);

        let mut spill = Stage::new(4, 1, NOMINAL_CELL);
        spill.g.put(4, 1, "ab", Style::fg(P.fg).on(GROUND));
        spill.finish();
        assert_eq!((spill.bare, spill.spill), (0, 1));
    }

    #[test]
    fn a_callsite_loses_the_stage_and_keeps_its_strings() {
        assert_eq!(
            callsite("parts::pill(&mut s.g.pen(GROUND, s.clip), s.x, s.y, \"it's. s.x\", Pill { fill: P.purple, ink: P.bg0 })"),
            "parts::pill(&mut g.pen(GROUND, clip), x, y, \"it's. s.x\", Pill { fill: P.purple, ink: P.bg0 })"
        );
        assert_eq!(callsite("f(\n    &mut s.g,\n    samples.x,\n)"), "f(&mut g, samples.x)");
    }
}
