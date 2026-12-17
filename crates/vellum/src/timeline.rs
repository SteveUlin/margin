//! A timeline: lanes of spans on one time axis, who ran when. One row a lane, a bar a span, drawn
//! in eighths of a cell so that a span far shorter than a cell is still a mark in the right
//! place.
//!
//! ```text
//!              -30m        -20m        -10m       now
//! lead         ▐██ plan the split █████████████████▏ 42m
//! researcher      ▐█ survey ██▌ ▐█ read plot.rs ███▏ 9m
//! builder                  ▐█ build █✗    ░░░░░░░░░▏ 3m
//! ```
//!
//! - **Time is the caller's.** A span's `start` and `end` and the timeline's `now` are seconds
//!   on one clock of the caller's choosing (epoch seconds, seconds since a run began). Nothing
//!   here reads a clock: the same `now` draws the same frame.
//! - **The window** is the last so many seconds up to `now`, a fixed range, or whatever holds
//!   every span ([`Window`]). While `now` is inside it the ticks are ages (`-10m`, `now`) and a
//!   thin line marks `now`; a window that ended before `now` is a finished run, and its ticks
//!   count from its start (`0m`, `10m`); on a track too short for a tick inside the run they
//!   are its two ends, `0` and how long it ran (`40m`).
//! - **A status is a colour and a shape** ([`Status`], [`Look`]): a finished span is a solid
//!   bar, a failed one ends in `✗`, a waiting one is a shade, a cancelled one a thin line, and a
//!   running one reaches the `now` line with its elapsed time after it.
//! - **A label** sits inside its bar when it fits, beside it when the bar is too short, and is
//!   cut or left out when neither has room (the caller shows the selected span in full).
//! - **Too narrow** for a track, each lane is one line: its state's mark, its name, its elapsed
//!   time or how its last span ended. **Too many lanes** for the rows it has, the ones with a
//!   span still going (and the selected one) keep their rows and the last row counts the rest.
//!
//! It follows the conventions in the crate docs: it fills its rectangle with the ground first,
//! draws nothing outside its clip, and takes anything as input.
//!
//! ```
//! use vellum::timeline::{Lane, Span, Status, Timeline, TimelineStyle, Window};
//! use vellum::Grid;
//!
//! let lanes = [Lane {
//!     label: "lead",
//!     spans: vec![
//!         Span { label: "plan", start: 0.0, end: Some(600.0), status: Status::Ok },
//!         Span { label: "review", start: 900.0, end: None, status: Status::Running },
//!     ],
//! }];
//! let tl = Timeline { window: Window::Last(1800.0), ..Timeline::new(&lanes, 1800.0) };
//! let mut g = Grid::new(60, tl.rows(60));
//! let area = g.area();
//! let drawn = tl.draw(&mut g, area, &TimelineStyle::default(), vellum::color::EVERFOREST.bg0, area);
//! assert_eq!(drawn.rows, 2); // the axis, then one lane
//! assert!(g.to_text().contains("15m"), "the running span's elapsed time");
//! ```

use crate::anim::{ambient, Motion};
use crate::color::{Palette, Rgb, EVERFOREST};
use crate::grid::Grid;
use crate::layout::Rect;
use crate::pen::Pen;
use crate::style::Style;
use crate::text::{truncate, width};

/// Left-filled eighth blocks: index `n` fills `n` eighths of a cell from the left.
const EIGHTHS: [char; 9] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];

/// The widest timeline drawn, in cells; a wider rectangle is drawn at this width.
pub const MAX_WIDTH: u16 = 1024;
/// The narrowest track: with fewer cells for it the lanes become one-line summaries.
pub const TRACK_MIN: u16 = 12;
/// The widest lane label, in cells; a longer one is cut with `…`.
pub const LABEL_MAX: u16 = 16;
/// The shortest bar, in eighths of a cell: a span of no length is still this wide.
const SPAN_MIN: i64 = 2;
/// Seconds one breath of a running span's leading edge takes.
const BREATH: f32 = 2.4;
/// Cells of a running bar's leading edge that breathe.
const HEAD: usize = 3;

/// What a span is doing, or how it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Running,
    Ok,
    Failed,
    Waiting,
    Cancelled,
}

/// The status names [`Status::parse`] accepts.
pub const STATUSES: [&str; 5] = ["running", "ok", "failed", "waiting", "cancelled"];

impl Status {
    pub fn parse(s: &str) -> Option<Status> {
        Some(match s {
            "running" => Status::Running,
            "ok" => Status::Ok,
            "failed" => Status::Failed,
            "waiting" => Status::Waiting,
            "cancelled" => Status::Cancelled,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Status::Running => "running",
            Status::Ok => "ok",
            Status::Failed => "failed",
            Status::Waiting => "waiting",
            Status::Cancelled => "cancelled",
        }
    }

    /// Still going: a span in this status with no `end` grows with `now`.
    pub fn live(self) -> bool {
        matches!(self, Status::Running | Status::Waiting)
    }
}

/// One stretch of time in a lane. `end: None` is a span that has not ended: it is drawn up to
/// `now`. A `start` that is not finite leaves the span out.
#[derive(Clone, Debug, PartialEq)]
pub struct Span<'a> {
    pub label: &'a str,
    pub start: f64,
    pub end: Option<f64>,
    pub status: Status,
}

/// One row of the timeline: a name and its spans (in any order).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Lane<'a> {
    pub label: &'a str,
    pub spans: Vec<Span<'a>>,
}

/// Which stretch of time the track shows.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Window {
    /// From the earliest start to the latest end, or to `now` while a span is still going.
    #[default]
    Fit,
    /// The last so many seconds, ending at `now`.
    Last(f64),
    /// From the first time to the second.
    Range(f64, f64),
}

/// How one status draws.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub color: Rgb,
    /// The status as one cell: a lane's mark in the too-narrow form and, for a status that is
    /// not `solid`, the glyph its bar is made of.
    pub glyph: char,
    /// A filled bar with eighth-cell ends; otherwise the bar is `glyph` repeated, cell by cell.
    pub solid: bool,
    /// What a solid bar's whole cells repeat where no text covers them: a space for a plain
    /// band, a stroke for a hatched one.
    pub fill: char,
    /// How far a solid bar's band fades into the ground, 0 to 1. The band is quiet and its
    /// text carries the colour; the selected bar, and one too short to hold text, are the
    /// colour itself.
    pub fade: f32,
}

/// Everything the timeline reads to decide how it looks.
#[derive(Clone, Debug, PartialEq)]
pub struct TimelineStyle {
    pub running: Look,
    pub ok: Look,
    pub failed: Look,
    pub waiting: Look,
    pub cancelled: Look,
    /// Lane names.
    pub label: Rgb,
    /// The selected span's lane name, and text beside a bar.
    pub text: Rgb,
    /// Tick labels and the count of lanes not shown.
    pub axis: Rgb,
    /// The `now` line.
    pub now: Rgb,
    /// Text inside a bar.
    pub ink: Rgb,
    /// The mark a failed bar ends in.
    pub failed_mark: char,
    /// How much further every second lane's bands fade, 0 to 1. Bands of stacked lanes touch;
    /// the step in shade keeps one lane's bar from reading as part of the next lane's.
    pub zebra: f32,
}

impl TimelineStyle {
    /// The default look on palette `p`. Waiting takes the palette's purple, which margin spends
    /// on "this needs you"; running its yellow, as a running step does.
    pub fn new(p: &Palette) -> TimelineStyle {
        TimelineStyle {
            running: Look { color: p.yellow, glyph: '▶', solid: true, fill: ' ', fade: 0.55 },
            ok: Look { color: p.green, glyph: '■', solid: true, fill: ' ', fade: 0.72 },
            failed: Look { color: p.red, glyph: '✗', solid: true, fill: ' ', fade: 0.62 },
            waiting: Look { color: p.purple, glyph: '╱', solid: true, fill: '╱', fade: 0.7 },
            cancelled: Look { color: p.grey0, glyph: '─', solid: false, fill: ' ', fade: 0.0 },
            label: p.grey2,
            text: p.fg,
            axis: p.grey0,
            now: p.grey1,
            ink: p.bg_dim,
            failed_mark: '✗',
            zebra: 0.08,
        }
    }

    pub fn look(&self, s: Status) -> &Look {
        match s {
            Status::Running => &self.running,
            Status::Ok => &self.ok,
            Status::Failed => &self.failed,
            Status::Waiting => &self.waiting,
            Status::Cancelled => &self.cancelled,
        }
    }
}

impl Default for TimelineStyle {
    fn default() -> Self {
        TimelineStyle::new(&EVERFOREST)
    }
}

/// The timeline and its options. Build one with [`Timeline::new`] and set what differs:
/// `Timeline { window: Window::Last(1800.0), ..Timeline::new(&lanes, now) }`.
#[derive(Clone, Debug)]
pub struct Timeline<'a> {
    pub lanes: &'a [Lane<'a>],
    pub window: Window,
    /// The moment drawn as now, on the spans' clock.
    pub now: f64,
    /// Whether a running span's leading edge breathes; off, it rests.
    pub motion: Motion,
    /// The most lanes drawn (0: all of them); the rest are counted on a last row.
    pub max_lanes: u16,
    /// The selected span, as (lane, span) indices: drawn at full colour with its label bold.
    pub selected: Option<(usize, usize)>,
}

/// Where a span can be clicked: its bar's cells, or the label beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub lane: usize,
    pub span: usize,
    pub x: u16,
    pub y: u16,
    pub w: u16,
}

/// What [`Timeline::draw`] did.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Layout {
    /// Rows used, from the rectangle's top.
    pub rows: u16,
    pub hits: Vec<Hit>,
    /// The row each drawn lane is on: (lane index, y).
    pub lanes: Vec<(usize, u16)>,
    /// The too-narrow form was drawn: one line a lane, no track.
    pub summary: bool,
    /// A running span's edge is breathing: draw again within a frame or two.
    pub animates: bool,
    /// Seconds after which the picture differs with no new data (a bar grew an eighth, an
    /// elapsed time changed). None: it holds until the data changes.
    pub period: Option<f64>,
}

/// How long something took or has run, in at most four cells: `45s`, `12m`, `1h04`, `3d`.
pub fn dur_short(secs: f64) -> String {
    if !secs.is_finite() {
        return "–".into();
    }
    let s = secs.clamp(0.0, 1e12) as u64;
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h{:02}", s / 3600, s / 60 % 60),
        _ => format!("{}d", s / 86400),
    }
}

/// A tick's distance from the axis' origin as its label, as fine as the step between ticks:
/// `90s` or `1m30` by seconds, `45m` or `1h30` by minutes, `2h` or `1d6h` by hours, `3d` by days.
fn tick_text(secs: f64, step: f64) -> String {
    let s = secs.clamp(0.0, 1e12).round() as u64;
    let (d, h, m, sec) = (s / 86400, s / 3600 % 24, s / 60 % 60, s % 60);
    if step >= 86400.0 {
        format!("{d}d")
    } else if step >= 3600.0 {
        match d {
            0 => format!("{h}h"),
            _ => format!("{d}d{h}h"),
        }
    } else if step >= 60.0 {
        match s / 3600 {
            0 => format!("{m}m"),
            hours => format!("{hours}h{m:02}"),
        }
    } else {
        match s / 60 {
            0 => format!("{sec}s"),
            mins => format!("{mins}m{sec:02}"),
        }
    }
}

/// The step between ticks: the smallest round one that leaves at most `max` ticks in `range`.
fn tick_step(range: f64, max: usize) -> f64 {
    const STEPS: [f64; 22] = [
        1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0, 7200.0, 10800.0, 21600.0, 43200.0, 86400.0, 172800.0,
        604800.0, 2592000.0, 31536000.0,
    ];
    let max = max.max(1) as f64;
    for s in STEPS {
        if range / s <= max {
            return s;
        }
    }
    // past years: double until it fits
    let mut s = STEPS[STEPS.len() - 1];
    while range / s > max && s < 1e15 {
        s *= 2.0;
    }
    s
}

/// One track cell, before colour.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tc {
    Empty,
    /// Wholly one span's.
    Full(usize),
    /// The span fills the left `n` eighths; the rest is ground.
    Left(usize, u8),
    /// The left `n` eighths are ground; the span fills the rest.
    Right(usize, u8),
    /// One span's `n` eighths, then another's.
    Split(usize, u8, usize),
    /// A cell of a bar made of its status' glyph.
    Glyph(usize),
    /// A failed span too short for a bar: the failure mark alone.
    Mark(usize),
}

impl Tc {
    fn owner(self) -> Option<usize> {
        match self {
            Tc::Empty => None,
            Tc::Full(i) | Tc::Left(i, _) | Tc::Right(i, _) | Tc::Glyph(i) | Tc::Mark(i) => Some(i),
            Tc::Split(a, n, b) => Some(if n >= 4 { a } else { b }),
        }
    }
}

/// The columns and rows a timeline takes at one width, shared by `rows` and `draw`.
struct Plan {
    w: u16,
    t0: f64,
    t1: f64,
    summary: bool,
    /// Lanes drawn, in order.
    shown: Vec<usize>,
    hidden: usize,
    hidden_live: usize,
    label_w: u16,
    track_x: u16,
    track_w: u16,
    /// `now` is the window's right edge: the column after the track holds its line.
    now_col: bool,
    rows: u16,
}

impl<'a> Timeline<'a> {
    /// A timeline of `lanes` as of `now`, showing all of it, with motion on and no selection.
    pub fn new(lanes: &'a [Lane<'a>], now: f64) -> Timeline<'a> {
        Timeline { lanes, window: Window::Fit, now, motion: Motion::default(), max_lanes: 0, selected: None }
    }

    /// The rows it takes at `width` cells: the axis, a row a lane up to `max_lanes`, and a row
    /// that counts the rest.
    pub fn rows(&self, width: u16) -> u16 {
        self.plan(width, u16::MAX).rows
    }

    /// When a span ends for drawing: its `end`, or `now` while it has none.
    fn end_of(&self, s: &Span) -> f64 {
        let e = s.end.filter(|e| e.is_finite()).unwrap_or(self.now);
        if e < s.start {
            s.start
        } else {
            e
        }
    }

    /// The window's two ends, always finite and apart.
    fn span_of_time(&self) -> (f64, f64) {
        let now = if self.now.is_finite() { self.now } else { 0.0 };
        let fit = || {
            let (mut lo, mut hi, mut open) = (f64::INFINITY, f64::NEG_INFINITY, false);
            for s in self.lanes.iter().flat_map(|l| &l.spans).filter(|s| s.start.is_finite()) {
                lo = lo.min(s.start);
                hi = hi.max(self.end_of(s));
                open |= s.end.is_none();
            }
            if open {
                hi = hi.max(now);
            }
            (lo, hi)
        };
        let (t0, t1) = match self.window {
            Window::Last(n) if n.is_finite() && n > 0.0 => (now - n, now),
            Window::Range(a, b) if a.is_finite() && b.is_finite() && b > a => (a, b),
            _ => fit(),
        };
        if !t0.is_finite() || !t1.is_finite() {
            return (now - 60.0, now);
        }
        if t1 - t0 < 1.0 {
            // one instant: a minute around it, so the lone mark has somewhere to stand
            return (t1 - 60.0, t1);
        }
        (t0, t1)
    }

    /// The lane's span that is still going (the last one, if several), else none.
    fn live_span(&self, lane: &Lane) -> Option<usize> {
        lane.spans.iter().rposition(|s| s.end.is_none() && s.status.live() && s.start.is_finite())
    }

    /// What a lane is doing as one status: its live span's, else its last span to end.
    fn lane_state(&self, lane: &Lane) -> Option<usize> {
        self.live_span(lane).or_else(|| {
            let mut best: Option<(usize, f64)> = None;
            for (i, s) in lane.spans.iter().enumerate().filter(|(_, s)| s.start.is_finite()) {
                let e = self.end_of(s);
                if best.map(|b| e >= b.1).unwrap_or(true) {
                    best = Some((i, e));
                }
            }
            best.map(|b| b.0)
        })
    }

    /// The text after a live lane's bar: how long its span has been going.
    fn elapsed(&self, lane: &Lane) -> Option<String> {
        self.live_span(lane).map(|i| dur_short(self.now - lane.spans[i].start))
    }

    fn plan(&self, width: u16, height: u16) -> Plan {
        let w = width.min(MAX_WIDTH);
        let (t0, t1) = self.span_of_time();
        let n = self.lanes.len();
        let label_w = (self.lanes.iter().map(|l| width_of(l.label)).max().unwrap_or(0)).min(LABEL_MAX).min((w / 3).max(4));
        let gutter_w = self.lanes.iter().filter_map(|l| self.elapsed(l)).map(|t| width_of(&t) + 1).max().unwrap_or(0);
        let now_col = self.now.is_finite() && self.now >= t0 && (t1 - self.now).abs() < (t1 - t0) * 1e-9;
        let track_x = if label_w > 0 { label_w + 1 } else { 0 };
        let track_w = w.saturating_sub(track_x).saturating_sub(now_col as u16).saturating_sub(gutter_w);
        let summary = track_w < TRACK_MIN;
        let axis_rows = if summary || n == 0 { 0 } else { 1 };
        // the lanes that fit: all of them, or the cap less a row for the count of the rest
        let cap = if self.max_lanes > 0 { self.max_lanes as usize } else { n }.min(height.saturating_sub(axis_rows) as usize);
        let keep = if n > cap { cap.saturating_sub(1) } else { n };
        let mut order: Vec<usize> = (0..n).collect();
        let rank = |i: &usize| {
            let lane = &self.lanes[*i];
            if self.selected.map(|s| s.0 == *i).unwrap_or(false) {
                0
            } else {
                match self.live_span(lane).map(|k| lane.spans[k].status) {
                    Some(Status::Running) => 1,
                    Some(_) => 2,
                    None => 3,
                }
            }
        };
        order.sort_by_key(rank);
        let mut shown: Vec<usize> = order[..keep].to_vec();
        shown.sort_unstable();
        let hidden = n - keep;
        let hidden_live = order[keep..].iter().filter(|i| self.live_span(&self.lanes[**i]).is_some()).count();
        let rows = if n == 0 { 1 } else { axis_rows as usize + keep + (hidden > 0 && cap > 0) as usize };
        Plan { w, t0, t1, summary, shown, hidden, hidden_live, label_w, track_x, track_w, now_col, rows: rows.min(u16::MAX as usize) as u16 }
    }

    /// A time as eighths of a cell from the track's left edge, unclamped.
    fn eighth(&self, t: f64, p: &Plan) -> i64 {
        let f = (t - p.t0) / (p.t1 - p.t0) * (p.track_w as f64 * 8.0);
        if f.is_finite() {
            f.round().clamp(-1e12, 1e12) as i64
        } else {
            0
        }
    }

    /// One lane's track: which span each cell shows, and how much of the cell it takes.
    fn track(&self, lane: &Lane, p: &Plan, st: &TimelineStyle) -> Vec<Tc> {
        let cells = p.track_w as usize;
        let total = cells as i64 * 8;
        // each eighth's span, +1 (0: none). Later starts paint over earlier ones
        let mut occ = vec![0u32; cells * 8];
        let mut order: Vec<usize> = (0..lane.spans.len()).filter(|i| lane.spans[*i].start.is_finite()).collect();
        order.sort_by(|a, b| lane.spans[*a].start.total_cmp(&lane.spans[*b].start));
        for i in order {
            let s = &lane.spans[i];
            let end = self.end_of(s);
            if end < p.t0 || s.start > p.t1 || total == 0 {
                continue;
            }
            let (mut e0, mut e1) = (self.eighth(s.start, p).clamp(0, total), self.eighth(end, p).clamp(0, total));
            if st.look(s.status).solid {
                if e1 - e0 < SPAN_MIN {
                    e1 = (e0 + SPAN_MIN).min(total);
                    e0 = (e1 - SPAN_MIN).max(0);
                }
            } else {
                // a bar of glyphs has no sub-cell ends: whole cells, one at least
                let c0 = ((e0 + 4) / 8).min(cells as i64 - 1);
                let c1 = ((e1 + 4) / 8).clamp(c0 + 1, cells as i64);
                (e0, e1) = (c0 * 8, c1 * 8);
            }
            let (e0, e1) = (e0 as usize, e1 as usize);
            // a bar that starts where another stopped: an eighth of ground keeps them two bars
            if e0 > 0 && occ[e0 - 1] != 0 && occ[e0 - 1] != i as u32 + 1 {
                occ[e0 - 1] = 0;
            }
            for o in &mut occ[e0..e1] {
                *o = i as u32 + 1;
            }
        }
        let count = |i: u32| occ.iter().filter(|o| **o == i).count();
        let solid = |i: u32| st.look(lane.spans[i as usize - 1].status).solid;
        let mut out = Vec::with_capacity(cells);
        for c in 0..cells {
            let s = &occ[c * 8..c * 8 + 8];
            let (l, r) = (s[0], s[7]);
            let lead = s.iter().take_while(|o| **o == l).count();
            let trail = s.iter().rev().take_while(|o| **o == r).count();
            let inner = s.iter().copied().find(|o| *o != 0);
            // a span that lies wholly inside the cell beside the one at an edge: where it
            // starts, and which. A cell is one glyph in two colours, so it holds two spans and
            // no ground: the short one is drawn out to the edge it is nearer
            let squeezed = s.iter().copied().enumerate().find(|(_, o)| *o != 0 && *o != l && *o != r);
            // a bar that can share its cell so (not a failure: that is its mark, placed below)
            let band = |i: u32| i != 0 && solid(i) && lane.spans[i as usize - 1].status != Status::Failed;
            let shared = squeezed.filter(|(_, j)| band(*j) && (l == 0 || band(l)) && (r == 0 || band(r)));
            let tc = if lead == 8 {
                match l {
                    0 => Tc::Empty,
                    i if solid(i) => Tc::Full(i as usize - 1),
                    i => Tc::Glyph(i as usize - 1),
                }
            } else if l != 0 && l == r {
                // one span on both sides of a sliver of another: the span up to the sliver, then
                // the sliver, and the span carries on in the next cell
                if let Some((at, j)) = shared {
                    Tc::Split(l as usize - 1, at as u8, j as usize - 1)
                } else if solid(l) {
                    Tc::Full(l as usize - 1)
                } else {
                    Tc::Glyph(l as usize - 1)
                }
            } else if l != 0 && r != 0 {
                // one span stops and another starts in this cell. The larger share takes the
                // cell with ground in the rest, unless that would leave the other nowhere
                let (a, b) = (l as usize - 1, r as usize - 1);
                let (only_a, only_b) = (count(l) == lead, count(r) == trail);
                match (solid(l), solid(r)) {
                    (true, true) if only_a || only_b => Tc::Split(a, lead as u8, b),
                    (true, true) if lead >= trail => Tc::Left(a, lead as u8),
                    (true, true) => Tc::Right(b, 8 - trail as u8),
                    (true, false) if only_b => Tc::Glyph(b),
                    (true, false) => Tc::Left(a, lead as u8),
                    (false, true) if only_a => Tc::Glyph(a),
                    (false, true) => Tc::Right(b, 8 - trail as u8),
                    (false, false) => Tc::Glyph(if lead >= trail { a } else { b }),
                }
            } else if l != 0 {
                if let Some((at, j)) = shared {
                    // a bar ends in this cell and a short span follows inside it
                    Tc::Split(l as usize - 1, at as u8, j as usize - 1)
                } else if solid(l) {
                    Tc::Left(l as usize - 1, lead as u8)
                } else if lead >= 4 || count(l) == lead {
                    Tc::Glyph(l as usize - 1)
                } else {
                    Tc::Empty
                }
            } else if r != 0 {
                if let Some((_, j)) = shared {
                    // a short span inside this cell, then a bar starts
                    Tc::Split(j as usize - 1, 8 - trail as u8, r as usize - 1)
                } else if solid(r) {
                    Tc::Right(r as usize - 1, 8 - trail as u8)
                } else if trail >= 4 || count(r) == trail {
                    Tc::Glyph(r as usize - 1)
                } else {
                    Tc::Empty
                }
            } else {
                // a span wholly inside the cell: a block against the nearer side
                match inner {
                    None => Tc::Empty,
                    Some(i) if !solid(i) => Tc::Glyph(i as usize - 1),
                    Some(i) => {
                        let at = s.iter().position(|o| *o == i).unwrap_or(0);
                        let n = (s.iter().filter(|o| **o == i).count() as i64).max(SPAN_MIN) as u8;
                        if at + (n as usize) / 2 < 4 {
                            Tc::Left(i as usize - 1, n)
                        } else {
                            Tc::Right(i as usize - 1, 8 - n)
                        }
                    }
                }
            };
            out.push(tc);
        }
        // a failed span with no whole cell to carry its mark is the mark
        for (i, s) in lane.spans.iter().enumerate().filter(|(_, s)| s.status == Status::Failed) {
            let _ = s;
            let own: Vec<usize> = (0..cells).filter(|c| out[*c].owner() == Some(i)).collect();
            if !own.is_empty() && !own.iter().any(|c| out[*c] == Tc::Full(i)) {
                let last = own[own.len() - 1];
                if matches!(out[last], Tc::Left(..) | Tc::Right(..)) {
                    out[last] = Tc::Mark(i);
                }
            }
        }
        // and a failed span its neighbours left no cell (it shares one with the end of a bar or
        // the start of the next, or lies under a later span) is its mark all the same, since a
        // failure is what a reader looks for: in the cell it starts in when that is empty or
        // nothing free is beside it, else in the free cell on its side of the cell's owner.
        // Only a failure displaces a neighbour so: any other span that short may merge into
        // the bar beside it, or a lane of short spans would read as a row of equal bars
        let mut lost: Vec<usize> = (0..lane.spans.len())
            .filter(|i| {
                let s = &lane.spans[*i];
                s.status == Status::Failed && s.start.is_finite() && !(self.end_of(s) < p.t0 || s.start > p.t1)
            })
            .collect();
        lost.sort_by(|a, b| lane.spans[*a].start.total_cmp(&lane.spans[*b].start));
        for i in lost {
            if cells == 0 || out.iter().any(|c| c.owner() == Some(i)) {
                continue;
            }
            let at = (self.eighth(lane.spans[i].start, p).clamp(0, total - 1) / 8) as usize;
            let free = |c: Option<usize>| c.filter(|c| out.get(*c) == Some(&Tc::Empty));
            let (before, after) = (free(at.checked_sub(1)), free(Some(at + 1)));
            let place = match out[at].owner() {
                None => at,
                // two failures in one cell are one mark
                Some(o) if lane.spans[o].status == Status::Failed => continue,
                Some(o) if lane.spans[o].start >= lane.spans[i].start => before.or(after).unwrap_or(at),
                Some(_) => after.or(before).unwrap_or(at),
            };
            // the sliver it had in the cell it shared goes with it: one failure, one mark
            if place != at {
                out[at] = match out[at] {
                    Tc::Split(a, n, b) if a == i => Tc::Right(b, n),
                    Tc::Split(a, n, b) if b == i => Tc::Left(a, n),
                    other => other,
                };
            }
            out[place] = Tc::Mark(i);
        }
        out
    }

    /// Draw into `r`, on `ground`, inside `clip`. A rectangle shorter than [`Timeline::rows`]
    /// holds fewer lanes and counts the rest on its last row.
    pub fn draw(&self, g: &mut Grid, r: Rect, st: &TimelineStyle, ground: Rgb, clip: Rect) -> Layout {
        let r = Rect::new(r.x, r.y, r.w.min(MAX_WIDTH), r.h);
        let clip = clip.intersect(r);
        g.fill(clip, Style::default().on(ground));
        if r.is_empty() {
            return Layout::default();
        }
        let p = self.plan(r.w, r.h);
        let mut out = Layout { rows: p.rows.min(r.h), summary: p.summary, ..Layout::default() };
        let x_at = |off: u16| r.x.saturating_add(off);
        let dim = Style::fg(st.axis).on(ground);
        if self.lanes.is_empty() {
            g.put_clipped(r.x, r.y, &truncate("no spans yet", p.w as usize), dim.italic(), clip);
            return out;
        }
        let mut y = r.y;
        if !p.summary {
            self.axis(g, r, &p, st, ground, clip);
            y = y.saturating_add(1);
        }
        let breath = ambient::breath(self.now, BREATH, self.motion);
        let per_eighth = (p.t1 - p.t0) / (p.track_w.max(1) as f64 * 8.0);
        for (row, &li) in p.shown.iter().enumerate() {
            if y >= r.bottom() {
                break;
            }
            let lane = &self.lanes[li];
            out.lanes.push((li, y));
            let picked = self.selected.filter(|s| s.0 == li).map(|s| s.1);
            if p.summary {
                self.summary_row(&mut g.pen(ground, clip), Rect::new(r.x, y, r.w, 1), lane, picked.is_some(), &p, st);
                out.hits.extend(self.lane_state(lane).map(|si| Hit { lane: li, span: si, x: r.x, y, w: p.w }));
                if let Some(si) = self.live_span(lane) {
                    sooner(&mut out.period, if self.now - lane.spans[si].start < 60.0 { 1.0 } else { 30.0 });
                }
                y = y.saturating_add(1);
                continue;
            }
            let name = Style::fg(if picked.is_some() { st.text } else { st.label }).on(ground).bold_if(picked.is_some());
            g.put_clipped(r.x, y, &truncate(lane.label, p.label_w as usize), name, clip);
            let cells = self.track(lane, &p, st);
            // a span's colour in one of its cells: faded unless selected, and breathing toward
            // full colour over the last cells of a bar that is still running
            let last_cell = |i: usize| (0..cells.len()).rev().find(|c| cells[*c].owner() == Some(i));
            let heads: Vec<(usize, usize)> = lane
                .spans
                .iter()
                .enumerate()
                .filter(|(_, s)| s.status == Status::Running && s.end.is_none())
                .filter_map(|(i, _)| last_cell(i).map(|c| (i, c)))
                .collect();
            // a span with no whole cell is too small for a band: it keeps its full colour
            let whole: Vec<bool> = (0..lane.spans.len()).map(|i| cells.contains(&Tc::Full(i))).collect();
            let color = |i: usize, c: usize| -> Rgb {
                let look = st.look(lane.spans[i].status);
                if picked == Some(i) || !whole[i] || !look.solid {
                    return look.color;
                }
                // every second lane a shade quieter: bands of stacked lanes touch, and must not merge
                let fade = look.fade + if row % 2 == 1 { st.zebra } else { 0.0 };
                let base = look.color.mix(ground, fade.clamp(0.0, 1.0));
                match heads.iter().find(|h| h.0 == i) {
                    Some(&(_, head)) if head >= c && head - c < HEAD => base.mix(look.color, 0.5 * breath * (1.0 - (head - c) as f32 / HEAD as f32)),
                    _ => base,
                }
            };
            // text inside a band: the status colour, lifted toward the text colour; dark on a selected bar
            let ink = |i: usize| -> Rgb {
                if picked == Some(i) {
                    st.ink
                } else {
                    st.look(lane.spans[i].status).color.mix(st.text, 0.3)
                }
            };
            let tx = x_at(p.track_x);
            let mut buf = [0u8; 4];
            for (c, tc) in cells.iter().enumerate() {
                let x = tx.saturating_add(c as u16);
                let (ch, style) = match *tc {
                    Tc::Empty => continue,
                    Tc::Full(i) => (' ', Style::fg(ink(i)).on(color(i, c))),
                    Tc::Left(i, n) => (EIGHTHS[n.min(8) as usize], Style::fg(color(i, c)).on(ground)),
                    Tc::Right(i, n) => (EIGHTHS[n.min(8) as usize], Style::fg(ground).on(color(i, c))),
                    Tc::Split(a, n, b) => (EIGHTHS[n.min(8) as usize], Style::fg(color(a, c)).on(color(b, c))),
                    Tc::Glyph(i) => (one_cell(st.look(lane.spans[i].status).glyph, '·'), Style::fg(color(i, c)).on(ground)),
                    Tc::Mark(i) => (one_cell(st.failed_mark, 'x'), Style::fg(color(i, c)).on(ground).bold()),
                };
                g.put_clipped(x, y, ch.encode_utf8(&mut buf), style, clip);
            }
            // labels: inside the bar, else beside it, else cut, else none
            let mut taken: Vec<bool> = cells.iter().map(|c| *c != Tc::Empty).collect();
            // the cells of a band its text covers, with a cell each side: the hatch keeps off them
            let mut lettered = vec![false; cells.len()];
            let mut order: Vec<usize> = (0..lane.spans.len()).collect();
            order.sort_by(|a, b| lane.spans[*a].start.total_cmp(&lane.spans[*b].start));
            for i in order {
                let own: Vec<usize> = (0..cells.len()).filter(|c| cells[*c].owner() == Some(i)).collect();
                let (Some(&first), Some(&last)) = (own.first(), own.last()) else { continue };
                out.hits.push(Hit { lane: li, span: i, x: tx.saturating_add(first as u16), y, w: (last - first + 1) as u16 });
                let s = &lane.spans[i];
                let look = st.look(s.status);
                let bold = picked == Some(i);
                // the whole cells a label may cover: a failed bar keeps its last one for the mark
                let mut full: Vec<usize> =
                    own.iter().copied().skip_while(|c| cells[*c] != Tc::Full(i)).take_while(|c| cells[*c] == Tc::Full(i)).collect();
                if s.status == Status::Failed {
                    if let Some(c) = full.pop() {
                        let x = tx.saturating_add(c as u16);
                        g.put_clipped(x, y, one_cell(st.failed_mark, 'x').encode_utf8(&mut buf), Style::fg(ink(i)).on(color(i, c)).bold(), clip);
                    }
                }
                let lw = width(s.label);
                if lw == 0 {
                    continue;
                }
                let inside = full.len().saturating_sub(2);
                let free_right = (last + 1..cells.len()).take_while(|c| !taken[*c]).count();
                let free_left = (0..first).rev().take_while(|c| !taken[*c]).count();
                let beside = Style::fg(if bold { st.text } else { look.color.mix(st.label, 0.5) }).on(ground).bold_if(bold);
                let mut put_inside = |g: &mut Grid, text: &str| {
                    let mut c = full[1];
                    for (gr, gw) in crate::text::graphemes(text) {
                        g.put_clipped(tx.saturating_add(c as u16), y, gr, Style::fg(ink(i)).on(color(i, c)).bold_if(bold), clip);
                        c += gw;
                    }
                    for l in lettered.iter_mut().take(c + 1).skip(full[0]) {
                        *l = true;
                    }
                };
                let mut put_beside = |g: &mut Grid, taken: &mut Vec<bool>, at: usize, text: &str| {
                    let tw = width(text);
                    g.put_clipped(tx.saturating_add(at as u16), y, text, beside, clip);
                    // a cell of space each side is the label's too, so the next one keeps off
                    for t in taken.iter_mut().take((at + tw + 1).min(cells.len())).skip(at.saturating_sub(1)) {
                        *t = true;
                    }
                    out.hits.push(Hit { lane: li, span: i, x: tx.saturating_add(at as u16), y, w: tw as u16 });
                };
                if lw <= inside {
                    put_inside(g, s.label);
                } else if lw < free_right {
                    put_beside(g, &mut taken, last + 2, s.label);
                } else if lw < free_left {
                    put_beside(g, &mut taken, first - 1 - lw, s.label);
                } else if inside >= 4 {
                    put_inside(g, &truncate(s.label, inside));
                } else if free_right >= 5 {
                    put_beside(g, &mut taken, last + 2, &truncate(s.label, free_right - 1));
                }
            }
            for (c, tc) in cells.iter().enumerate().filter(|(c, _)| !lettered[*c]) {
                let Tc::Full(i) = *tc else { continue };
                let look = st.look(lane.spans[i].status);
                if look.fill != ' ' && !(lane.spans[i].status == Status::Failed && cells.get(c + 1) != Some(&Tc::Full(i))) {
                    let band = color(i, c);
                    let stroke = if picked == Some(i) { st.ink } else { look.color.mix(band, 0.35) };
                    g.put_clipped(tx.saturating_add(c as u16), y, one_cell(look.fill, ' ').encode_utf8(&mut buf), Style::fg(stroke).on(band), clip);
                }
            }
            // the now line: its own column at the window's edge, else over an empty cell
            let line = Style::fg(st.now).on(ground);
            if p.now_col {
                g.put_clipped(tx.saturating_add(p.track_w), y, "▏", line, clip);
            } else if let Some((c, right)) = self.now_cell(&p) {
                if cells.get(c) == Some(&Tc::Empty) && !taken[c] {
                    g.put_clipped(tx.saturating_add(c as u16), y, if right { "▕" } else { "▏" }, line, clip);
                }
            }
            if let Some(si) = self.live_span(lane) {
                let s = &lane.spans[si];
                let gx = tx.saturating_add(p.track_w).saturating_add(p.now_col as u16).saturating_add(1);
                g.put_clipped(gx, y, &dur_short(self.now - s.start), Style::fg(st.look(s.status).color).on(ground), clip);
                sooner(&mut out.period, if self.now - s.start < 60.0 { 1.0 } else { 30.0 });
                sooner(&mut out.period, per_eighth.max(1.0));
                out.animates |= self.motion.on && s.status == Status::Running;
            }
            y = y.saturating_add(1);
        }
        if p.hidden > 0 && y < r.bottom() {
            let lanes = if p.hidden == 1 { "lane" } else { "lanes" };
            let mut text = if p.shown.is_empty() { format!("{} {lanes}", p.hidden) } else { format!("+{} more", p.hidden) };
            if p.hidden_live > 0 {
                text.push_str(&format!(" · {} still going", p.hidden_live));
            }
            g.put_clipped(r.x, y, &truncate(&text, p.w as usize), dim, clip);
        }
        out
    }

    /// The cell `now` falls in when it is inside the track, and whether in its right half.
    fn now_cell(&self, p: &Plan) -> Option<(usize, bool)> {
        if !(self.now.is_finite() && self.now >= p.t0 && self.now <= p.t1) || p.track_w == 0 {
            return None;
        }
        let e = self.eighth(self.now, p).clamp(0, p.track_w as i64 * 8 - 1);
        Some(((e / 8) as usize, e % 8 >= 4))
    }

    /// The axis row: ages back from `now` while it is in the window, else time from the start.
    fn axis(&self, g: &mut Grid, r: Rect, p: &Plan, st: &TimelineStyle, ground: Rgb, clip: Rect) {
        let style = Style::fg(st.axis).on(ground);
        let tx = r.x.saturating_add(p.track_x);
        let cells = p.track_w as usize;
        let step = tick_step(p.t1 - p.t0, cells / 10);
        let ages = self.now.is_finite() && self.now >= p.t0 && self.now <= p.t1;
        let mut taken = vec![false; cells + 2];
        let mut place = |g: &mut Grid, at: usize, text: &str, style: Style| {
            let tw = width(text);
            if at + tw > cells + p.now_col as usize || (at.saturating_sub(1)..(at + tw + 1).min(taken.len())).any(|c| taken[c]) {
                return;
            }
            g.put_clipped(tx.saturating_add(at as u16), r.y, text, style, clip);
            for t in taken.iter_mut().skip(at).take(tw) {
                *t = true;
            }
        };
        let cell_of = |t: f64| (self.eighth(t, p).clamp(0, cells as i64 * 8) / 8) as usize;
        if ages {
            // "now" ends on the now line; the ages count back from it, the nearest first
            let end = if p.now_col { cells + 1 } else { (cell_of(self.now) + 1).min(cells) };
            place(g, end.saturating_sub(3), "now", Style::fg(st.now).on(ground));
            let mut k = 1.0;
            while self.now - k * step >= p.t0 && k < 4096.0 {
                place(g, cell_of(self.now - k * step), &format!("-{}", tick_text(k * step, step)), style);
                k += 1.0;
            }
        } else if step >= p.t1 - p.t0 {
            // no tick falls inside the run: its two ends, where it began and how long it ran.
            // The origin alone, in the unit of a step longer than the run, gave no scale
            let total = dur_short(p.t1 - p.t0);
            place(g, 0, "0", style);
            place(g, cells.saturating_sub(width(&total)), &total, style);
        } else {
            let mut k = 0.0;
            while p.t0 + k * step <= p.t1 && k < 4096.0 {
                place(g, cell_of(p.t0 + k * step), &tick_text(k * step, step), style);
                k += 1.0;
            }
        }
    }

    /// A lane as one line, for a width with no room for a track: its state's mark, its name,
    /// and how long its span has been going or how its last one ended.
    fn summary_row(&self, pen: &mut Pen, row: Rect, lane: &Lane, picked: bool, p: &Plan, st: &TimelineStyle) {
        let (g, ground, clip) = (&mut *pen.g, pen.ground, pen.clip);
        let (r, y) = (row, row.y);
        let Some(si) = self.lane_state(lane) else {
            g.put_clipped(r.x.saturating_add(2), y, &truncate(lane.label, p.w.saturating_sub(2) as usize), Style::fg(st.axis).on(ground), clip);
            return;
        };
        let s = &lane.spans[si];
        let look = st.look(s.status);
        let mut buf = [0u8; 4];
        g.put_clipped(r.x, y, one_cell(look.glyph, '·').encode_utf8(&mut buf), Style::fg(look.color).on(ground).bold(), clip);
        let state = if s.end.is_none() && s.status.live() { dur_short(self.now - s.start) } else { s.status.name().to_string() };
        // the state keeps its cells while the name has four of its own; narrower, the name alone
        let room = p.w.saturating_sub(2) as usize;
        let sw = width(&state);
        let shows = room >= sw + 1 + 4.min(width(lane.label));
        let name_w = if shows { room - sw - 1 } else { room };
        let name = Style::fg(if picked { st.text } else { st.label }).on(ground).bold_if(picked);
        g.put_clipped(r.x.saturating_add(2), y, &truncate(lane.label, name_w), name, clip);
        if shows {
            g.put_clipped(r.x.saturating_add(p.w).saturating_sub(sw as u16), y, &state, Style::fg(look.color).on(ground), clip);
        }
    }
}

fn width_of(s: &str) -> u16 {
    width(s).min(u16::MAX as usize) as u16
}

/// `c` when it is one cell wide, else `or`: a glyph a config sets may be wide or zero-width.
fn one_cell(c: char, or: char) -> char {
    let mut b = [0u8; 4];
    if width(c.encode_utf8(&mut b)) == 1 {
        c
    } else {
        or
    }
}

/// The sooner of a pending period and `t`.
fn sooner(period: &mut Option<f64>, t: f64) {
    if t.is_finite() && t > 0.0 {
        *period = Some(period.map_or(t, |p| p.min(t)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::EVERFOREST as P;
    use crate::grid::assert_lines;

    /// The moment the sample is drawn at: 47 minutes after its first span began.
    const NOW: f64 = 2820.0;

    fn sp(label: &'static str, start: f64, end: Option<f64>, status: Status) -> Span<'static> {
        Span { label, start, end, status }
    }

    /// Three agents: one that has run since the start, one that failed and now waits, one with
    /// a blip of a failure, a cancelled run and a run still going.
    fn lanes() -> Vec<Lane<'static>> {
        use Status::*;
        vec![
            Lane { label: "lead", spans: vec![sp("plan", 0.0, Some(360.0), Ok), sp("review", 400.0, None, Running)] },
            Lane {
                label: "builder",
                spans: vec![
                    sp("scaffold", 420.0, Some(1100.0), Ok),
                    sp("build", 1110.0, Some(1600.0), Failed),
                    sp("permission", 2640.0, None, Waiting),
                ],
            },
            Lane {
                label: "tester",
                spans: vec![
                    sp("fuzz", 1200.0, Some(1215.0), Failed),
                    sp("fuzz", 1260.0, Some(2040.0), Ok),
                    sp("shots", 2070.0, Some(2160.0), Cancelled),
                    sp("shots", 2460.0, None, Running),
                ],
            },
        ]
    }

    fn st() -> TimelineStyle {
        TimelineStyle::new(&P)
    }

    /// Draw `tl` alone on a grid `w` wide and as tall as it asks for.
    fn draw(tl: &Timeline, w: u16) -> (Grid, Layout) {
        let mut g = Grid::new(w, tl.rows(w));
        let area = g.area();
        let lay = tl.draw(&mut g, area, &st(), P.bg0, area);
        (g, lay)
    }

    /// The colours a snapshot names: the palette's, and each status' band on both lane shades.
    fn names() -> Vec<(&'static str, Rgb)> {
        let s = st();
        let band = |l: &Look, zebra: f32| l.color.mix(P.bg0, (l.fade + zebra).clamp(0.0, 1.0));
        vec![
            ("ground", P.bg0),
            ("ok band", band(&s.ok, 0.0)),
            ("ok band (even lane)", band(&s.ok, s.zebra)),
            ("running band", band(&s.running, 0.0)),
            ("running band (even lane)", band(&s.running, s.zebra)),
            ("failed band", band(&s.failed, 0.0)),
            ("failed band (even lane)", band(&s.failed, s.zebra)),
            ("waiting band", band(&s.waiting, 0.0)),
            ("waiting band (even lane)", band(&s.waiting, s.zebra)),
            ("ok text", s.ok.color.mix(s.text, 0.3)),
            ("running text", s.running.color.mix(s.text, 0.3)),
            ("failed text", s.failed.color.mix(s.text, 0.3)),
            ("waiting text", s.waiting.color.mix(s.text, 0.3)),
            ("ok label", s.ok.color.mix(s.label, 0.5)),
            ("failed label", s.failed.color.mix(s.label, 0.5)),
            ("waiting label", s.waiting.color.mix(s.label, 0.5)),
            ("cancelled label", s.cancelled.color.mix(s.label, 0.5)),
            ("hatch", s.waiting.color.mix(band(&s.waiting, 0.0), 0.35)),
            ("hatch (even lane)", s.waiting.color.mix(band(&s.waiting, s.zebra), 0.35)),
            ("green", P.green),
            ("yellow", P.yellow),
            ("red", P.red),
            ("purple", P.purple),
            ("fg", P.fg),
            ("ink", P.bg_dim),
            ("grey0", P.grey0),
            ("grey1", P.grey1),
            ("grey2", P.grey2),
        ]
    }

    /// Wide: every bar has room for its label, the ticks count back from now, and the running
    /// bars reach the now line with their elapsed time after it.
    #[test]
    fn wide_every_span_is_a_labelled_band_under_ticks_that_count_back_from_now() {
        let lanes = lanes();
        let tl = Timeline { window: Window::Last(2700.0), motion: Motion::off(), ..Timeline::new(&lanes, NOW) };
        let (g, lay) = draw(&tl, 72);
        assert_eq!((lay.rows, lay.summary, lay.animates), (4, false, false));
        let got = g.to_styled_text(&names());
        assert_lines(
            &got,
            &[
                "              -40m         -30m         -20m         -10m        now",
                "lead         ▎▏ review                                             ▏ 40m",
                "builder       ▌ scaffold     ▍ build   ✗▍           permission ▏╱╱╱▏ 3m",
                "tester                    fuzz ✗▉ fuzz             ── shots▏ shots ▏ 6m",
                "",
                "aaaaaaaaaaaaaabbbbaaaaaaaaabbbbaaaaaaaaabbbbaaaaaaaaabbbbaaaaaaaacccaaaa",
                "ddddaaaaeeeeefghhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhcaiii",
                "dddddddaaaaaaajkkkkkkkkkkkkkklmmmmmmmmmnoaaaaaaaaaaappppppppppaqrrrcassa",
                "ddddddaaaaaaaaaaaaaaaaaaaattttauveeeeeeeeeeeeeeeeeabbawwwwwghhhhhhhcaiia",
                "",
                "a = - on ground",
                "b = grey0 on ground",
                "c = grey1 on ground",
                "d = grey2 on ground",
                "e = ok text on ok band",
                "f = ok band on ground",
                "g = ground on running band",
                "h = running text on running band",
                "i = yellow on ground",
                "j = ground on ok band (even lane)",
                "k = ok text on ok band (even lane)",
                "l = ok band (even lane) on ground",
                "m = failed text on failed band (even lane)",
                "n = failed text on failed band (even lane) bold",
                "o = failed band (even lane) on ground",
                "p = waiting label on ground",
                "q = ground on waiting band (even lane)",
                "r = hatch (even lane) on waiting band (even lane)",
                "s = purple on ground",
                "t = failed label on ground",
                "u = red on ground bold",
                "v = ground on ok band",
                "w = cancelled label on ground",
            ],
        );
    }

    /// The natural width of a side pane: labels that do not fit inside go beside their bar or
    /// are cut, a selected span is a solid bar with dark text and its lane's name is bold.
    #[test]
    fn at_a_pane_width_labels_are_cut_or_set_beside_and_the_selected_span_is_solid() {
        let lanes = lanes();
        let tl = Timeline { window: Window::Last(2700.0), motion: Motion::off(), selected: Some((1, 1)), ..Timeline::new(&lanes, NOW) };
        let (g, _) = draw(&tl, 44);
        let got = g.to_styled_text(&names());
        assert_lines(
            &got,
            &[
                "        -45m      -30m      -15m     now",
                "lead      ▊▎ review                    ▏ 40m",
                "builder    ▌ scaf… ▍    ✗ build     ▉╱╱▏ 3m",
                "tester         fuzz ✗▏ fuzz  ▉─   ▉    ▏ 6m",
                "",
                "aaaaaaaabbbbaaaaaabbbbaaaaaabbbbaaaaacccaaaa",
                "ddddaaaaeefghhhhhhhhhhhhhhhhhhhhhhhhhhhcaiii",
                "jjjjjjjaaaaklllllllmnnnnoajjjjjaaaaapqqcarra",
                "ddddddaaaaaaaaassssatueeeeeeefbaaaghhhhcaiia",
                "",
                "a = - on ground",
                "b = grey0 on ground",
                "c = grey1 on ground",
                "d = grey2 on ground",
                "e = ok text on ok band",
                "f = ok band on ground",
                "g = ground on running band",
                "h = running text on running band",
                "i = yellow on ground",
                "j = fg on ground bold",
                "k = ground on ok band (even lane)",
                "l = ok text on ok band (even lane)",
                "m = ground on red",
                "n = ink on red",
                "o = ink on red bold",
                "p = ground on waiting band (even lane)",
                "q = hatch (even lane) on waiting band (even lane)",
                "r = purple on ground",
                "s = failed label on ground",
                "t = red on ground bold",
                "u = ground on ok band",
            ],
        );
    }

    /// Too narrow for a track: a line a lane, with the state of its newest span as a glyph and
    /// in words, and how long a live one has run.
    #[test]
    fn too_narrow_for_a_track_each_lane_is_its_state_in_one_line() {
        let mut lanes = lanes();
        lanes.push(Lane { label: "docs", spans: vec![sp("readme", 1680.0, Some(1980.0), Status::Ok)] });
        lanes.push(Lane { label: "idle", spans: vec![] });
        let tl = Timeline { window: Window::Last(2700.0), motion: Motion::off(), selected: Some((2, 3)), ..Timeline::new(&lanes, NOW) };
        let (g, lay) = draw(&tl, 18);
        assert!(lay.summary);
        let got = g.to_styled_text(&names());
        assert_lines(
            &got,
            &[
                "▶ lead         40m",
                "╱ builder       3m",
                "▶ tester        6m",
                "■ docs          ok",
                "  idle",
                "",
                "abccccbbbbbbbbbddd",
                "ebcccccccbbbbbbbff",
                "abggggggbbbbbbbbdd",
                "hbccccbbbbbbbbbbii",
                "bbjjjjbbbbbbbbbbbb",
                "",
                "a = yellow on ground bold",
                "b = - on ground",
                "c = grey2 on ground",
                "d = yellow on ground",
                "e = purple on ground bold",
                "f = purple on ground",
                "g = fg on ground bold",
                "h = green on ground bold",
                "i = green on ground",
                "j = grey0 on ground",
            ],
        );
    }

    /// A span with no end runs to `now`: as `now` advances its bar keeps reaching the now line
    /// and the time after it counts up. Nothing reads a clock; `now` is the argument.
    #[test]
    fn a_running_span_reaches_now_and_counts_its_elapsed_time() {
        let lanes = vec![Lane { label: "a", spans: vec![sp("work", 0.0, None, Status::Running)] }];
        let text = |now: f64| draw(&Timeline { motion: Motion::off(), ..Timeline::new(&lanes, now) }, 40).0.to_text();
        // a finished run has no now line and no elapsed column: the ticks count from its start
        let done = vec![Lane { label: "a", spans: vec![sp("work", 0.0, Some(1800.0), Status::Ok)] }];
        let got = draw(&Timeline { window: Window::Range(0.0, 1800.0), motion: Motion::off(), ..Timeline::new(&done, 86400.0) }, 40).0.to_text();
        assert_lines(&text(90.0), &["  -1m30      -1m00      -30s      now", "a  work                             ▏ 1m"]);
        assert_lines(&text(3700.0), &["  -1h00           -30m          now", "a  work                           ▏ 1h01"]);
        assert_lines(&got, &["  0m          10m          20m", "a  work"]);
    }

    /// The window: the last so-many seconds before now, everything, or a fixed range. A span
    /// that ended before the window is not drawn; one that began before it starts at the edge.
    #[test]
    fn the_window_is_the_last_stretch_before_now_or_fits_every_span() {
        let lanes = lanes();
        let text = |window: Window| draw(&Timeline { window, motion: Motion::off(), ..Timeline::new(&lanes, NOW) }, 60).0.to_text();
        assert_lines(
            &text(Window::Last(600.0)),
            &[
                "        -10m                   -5m                   now",
                "lead     review                                        ▏ 40m",
                "builder                                 ▉ permission ╱╱▏ 3m",
                "tester                    ▊ shots                      ▏ 6m",
            ],
        );
        assert_lines(
            &text(Window::Fit),
            &[
                "          -45m           -30m           -15m         now",
                "lead     plan ▋ review                                 ▏ 40m",
                "builder         scaffold  ▌      ✗▋ build           ╱╱╱▏ 3m",
                "tester                 fuzz ✗ fuzz         ─ sho… sho… ▏ 6m",
            ],
        );
        // nonsense windows fall back to fitting everything
        for w in [Window::Last(0.0), Window::Last(f64::NAN), Window::Last(-5.0), Window::Range(9.0, 9.0), Window::Range(f64::INFINITY, 0.0)] {
            assert_eq!(text(w), text(Window::Fit), "{w:?}");
        }
    }

    /// Status reads without colour: a failed bar ends in a cross, a waiting one is hatched, a
    /// cancelled one is a thin line, and a span shorter than a cell still shows.
    #[test]
    fn each_status_has_a_shape_and_a_span_shorter_than_a_cell_still_shows() {
        let lanes = lanes();
        let (g, _) = draw(&Timeline { window: Window::Last(2700.0), motion: Motion::off(), ..Timeline::new(&lanes, NOW) }, 72);
        let text = g.to_text();
        let rows: Vec<&str> = text.lines().collect();
        assert!(rows[2].contains("build") && rows[2].contains('✗'), "a failed bar ends in its mark: {}", rows[2]);
        assert!(rows[2].contains('╱'), "a waiting bar is hatched: {}", rows[2]);
        assert!(rows[3].contains('─'), "a cancelled span is a thin line: {}", rows[3]);
        // the 15-second failure is under half a cell at this scale (a cell is 45 s)
        assert!(rows[3].matches('✗').count() == 1, "the blip of a failure is its mark: {}", rows[3]);
        // a one-second span in an hour still takes a quarter cell
        let blip = vec![Lane { label: "a", spans: vec![sp("", 1800.0, Some(1801.0), Status::Ok)] }];
        let (g, lay) = draw(&Timeline { window: Window::Range(0.0, 3600.0), motion: Motion::off(), ..Timeline::new(&blip, 3600.0) }, 40);
        assert_eq!(lay.hits.len(), 1, "it is drawn, and can be pointed at");
        assert!(g.to_text().lines().nth(1).unwrap().chars().any(|c| EIGHTHS[1..].contains(&c)), "{}", g.to_text());
    }

    /// A failure is what a reader scans a timeline for, so a failed span is never lost to its
    /// neighbours: one that shares its cell with the start of the next bar (and so owned no
    /// cell: the 2026-12-16 gallery picture at 44 cells showed no trace of it) is its mark in
    /// the free cell beside it, and with no free cell it takes the cell it falls in.
    #[test]
    fn a_failed_span_squeezed_out_of_its_cell_is_still_its_mark() {
        use Status::{Failed, Ok};
        // a finished run of 800 s on a 20-cell track: a cell is 40 s, an eighth 5 s
        let shot = |spans: Vec<Span<'static>>| {
            let lanes = vec![Lane { label: "t", spans }];
            let tl = Timeline { window: Window::Range(0.0, 800.0), motion: Motion::off(), ..Timeline::new(&lanes, 1e4) };
            let (g, lay) = draw(&tl, 22);
            (g.to_styled_text(&names()), lay)
        };
        // the 10 s failure and the first eighth of the next bar fall in the cell from 400 s
        let (got, lay) = shot(vec![sp("", 410.0, Some(420.0), Failed), sp("", 435.0, Some(700.0), Ok)]);
        assert_lines(
            &got,
            &[
                "  0m             10m",
                "t          ✗▉      ▌",
                "",
                "aabbaaaaaaaaaaaaabbbaa",
                "caaaaaaaaaadeffffffgaa",
                "",
                "a = - on ground",
                "b = grey0 on ground",
                "c = grey2 on ground",
                "d = red on ground bold",
                "e = ground on ok band",
                "f = ok text on ok band",
                "g = ok band on ground",
            ],
        );
        assert!(lay.hits.contains(&Hit { lane: 0, span: 0, x: 11, y: 1, w: 1 }), "the mark can be pointed at: {:?}", lay.hits);
        // between two bars, with no free cell beside it: it takes the cell, and each bar gives an eighth
        let (got, _) = shot(vec![sp("", 300.0, Some(410.0), Ok), sp("", 412.0, Some(418.0), Failed), sp("", 435.0, Some(700.0), Ok)]);
        assert_eq!(got.lines().nth(1).unwrap().trim_end(), "t        ▌  ✗      ▌", "{got}");
        // one that has a cell of its own is drawn as before: an eighth-block, no wider than it was
        let (got, _) = shot(vec![sp("", 410.0, Some(420.0), Failed), sp("", 520.0, Some(700.0), Ok)]);
        assert_eq!(got.lines().nth(1).unwrap().trim_end(), "t           ✗      ▌", "{got}");
    }

    /// A finished run on a track too short for a tick inside it names its two ends: `0` where
    /// it began and how long it ran where it ended. The one tick that fitted was the origin in
    /// the unit of a step longer than the run, a lone `0h` over a 40-minute run that said
    /// nothing about the track's scale (the gallery's `finished-run` picture at 20 cells,
    /// 2026-12-17).
    #[test]
    fn a_finished_run_too_narrow_for_ticks_names_its_start_and_its_length() {
        use Status::{Failed, Ok};
        let lanes = vec![
            Lane { label: "lead", spans: vec![sp("plan", 0.0, Some(360.0), Ok), sp("review", 1800.0, Some(2400.0), Ok)] },
            Lane { label: "builder", spans: vec![sp("build", 390.0, Some(1260.0), Failed), sp("build", 1320.0, Some(1770.0), Ok)] },
        ];
        let tl = Timeline { motion: Motion::off(), ..Timeline::new(&lanes, 2760.0) };
        let (g, lay) = draw(&tl, 20);
        assert!(!lay.summary, "13 cells of track: still a track");
        assert_lines(
            &g.to_styled_text(&names()),
            &[
                "       0         40m",
                "lead      plan  ▊",
                "build…   ▏  ✗▉▏ ▋",
                "",
                "aaaaaaabaaaaaaaaabbb",
                "ccccaaaddaeeeeaafddd",
                "ccccccaaaghhijklmaaa",
                "",
                "a = - on ground",
                "b = grey0 on ground",
                "c = grey2 on ground",
                "d = ok text on ok band",
                "e = ok label on ground",
                "f = ground on ok band",
                "g = ground on failed band (even lane)",
                "h = failed text on failed band (even lane)",
                "i = failed text on failed band (even lane) bold",
                "j = failed band (even lane) on ground",
                "k = ground on ok band (even lane)",
                "l = ok text on ok band (even lane)",
                "m = ok band (even lane) on ground",
            ],
        );
        // with room for a tick inside the run the ticks count from its start, as before
        let (g, _) = draw(&tl, 44);
        assert_eq!(g.to_text().lines().next().unwrap().trim(), "0m           15m           30m");
        // a run of exactly one step: the same two ends, not an origin alone
        let hour = vec![Lane { label: "lead", spans: vec![sp("", 0.0, Some(3600.0), Ok)] }];
        let (g, _) = draw(&Timeline { motion: Motion::off(), ..Timeline::new(&hour, 7200.0) }, 20);
        assert_eq!(g.to_text().lines().next().unwrap(), "     0          1h00");
    }

    /// A span shorter than a cell is never lost to the bar it shares its cell with. One that
    /// starts and ends inside the cell a bar ends in, or the cell the next bar starts in, or a
    /// cell of a longer span it overlaps, owned no eighth at either edge of the cell and was not
    /// drawn (the gallery's `max-lanes` picture at 44 cells, 2026-12-17: the researcher's
    /// 24-second `notes` right after `read plot.rs` left no trace). The cell is now the two of
    /// them: the bar's eighths up to where the short span starts, then the short span in its
    /// own colour at full strength, which a span with no whole cell always has.
    #[test]
    fn a_short_span_in_the_cell_a_bar_ends_or_starts_in_is_still_drawn() {
        use Status::Ok;
        // a finished run of 800 s on a 20-cell track: a cell is 40 s, an eighth 5 s
        let cells = |spans: Vec<Span<'static>>| {
            let lanes = vec![Lane { label: "t", spans }];
            let tl = Timeline { window: Window::Range(0.0, 800.0), motion: Motion::off(), ..Timeline::new(&lanes, 1e4) };
            let (g, _) = draw(&tl, 22);
            (g.to_styled_text(&names()), tl.track(&lanes[0], &tl.plan(22, 8), &st()))
        };
        // right after a bar that ends half way through the cell from 400 s
        let (got, track) = cells(vec![sp("", 300.0, Some(420.0), Ok), sp("", 425.0, Some(435.0), Ok)]);
        assert_eq!(track[10], Tc::Split(0, 5, 1));
        assert_lines(
            &got,
            &[
                "  0m             10m",
                "t        ▌  ▋",
                "",
                "aabbaaaaaaaaaaaaabbbaa",
                "caaaaaaaadeefaaaaaaaaa",
                "",
                "a = - on ground",
                "b = grey0 on ground",
                "c = grey2 on ground",
                "d = ground on ok band",
                "e = ok text on ok band",
                "f = ok band on green",
            ],
        );
        // right before a bar that starts half way through the cell
        let (got, track) = cells(vec![sp("", 405.0, Some(415.0), Ok), sp("", 420.0, Some(700.0), Ok)]);
        assert_eq!(track[10], Tc::Split(0, 4, 1), "{got}");
        assert_eq!(got.lines().nth(1).unwrap().trim_end(), "t           ▌      ▌", "{got}");
        // inside a longer span it overlaps: the long bar carries on in the next cell
        let (got, track) = cells(vec![sp("", 300.0, Some(700.0), Ok), sp("", 425.0, Some(435.0), Ok)]);
        assert_eq!((track[9], track[10], track[11]), (Tc::Full(0), Tc::Split(0, 5, 1), Tc::Full(0)), "{got}");
        // a failed one is its mark, as before: the mark is what a reader looks for
        let (got, track) = cells(vec![sp("", 300.0, Some(420.0), Ok), sp("", 425.0, Some(435.0), Status::Failed)]);
        assert_eq!((track[10], track[11]), (Tc::Left(0, 4), Tc::Mark(1)), "{got}");
    }

    /// For any lanes and window: every failed span that touches the window owns a cell of its
    /// lane's track, or stands within a cell of another failure's cell (two failures in one
    /// cell are one mark).
    #[test]
    fn fuzz_no_failed_span_in_the_window_is_lost() {
        fn below(seed: &mut u64, n: u32) -> u32 {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((*seed >> 33) % n as u64) as u32
        }
        const STATES: [Status; 5] = [Status::Running, Status::Ok, Status::Failed, Status::Waiting, Status::Cancelled];
        let mut s = 0x2545_f491_4f6c_dd1du64;
        for case in 0..4000 {
            let spans: Vec<Span> = (0..1 + below(&mut s, 8))
                .map(|_| {
                    let start = below(&mut s, 2000) as f64 / 2.0;
                    let len = if below(&mut s, 2) == 0 { below(&mut s, 12) as f64 / 2.0 } else { below(&mut s, 600) as f64 };
                    Span { label: "", start, end: (below(&mut s, 5) > 0).then_some(start + len), status: STATES[below(&mut s, 5) as usize] }
                })
                .collect();
            let lanes = vec![Lane { label: "lane", spans }];
            let window =
                if below(&mut s, 2) == 0 { Window::Fit } else { Window::Range(below(&mut s, 500) as f64, 600.0 + below(&mut s, 900) as f64) };
            let tl = Timeline { window, motion: Motion::off(), ..Timeline::new(&lanes, 1000.0 + below(&mut s, 600) as f64) };
            let p = tl.plan(20 + below(&mut s, 100) as u16, 8);
            if p.summary {
                continue;
            }
            let cells = tl.track(&lanes[0], &p, &st());
            let failed = |c: usize| cells[c].owner().is_some_and(|o| lanes[0].spans[o].status == Status::Failed);
            for (i, sp) in lanes[0].spans.iter().enumerate().filter(|(_, sp)| sp.status == Status::Failed) {
                if tl.end_of(sp) < p.t0 || sp.start > p.t1 {
                    continue;
                }
                let at = (tl.eighth(sp.start, &p).clamp(0, cells.len() as i64 * 8 - 1) / 8) as usize;
                let near = (at.saturating_sub(1)..(at + 2).min(cells.len())).any(failed);
                assert!(
                    cells.iter().any(|c| c.owner() == Some(i)) || near,
                    "case {case}: span {i} of {:?} is in no cell of {cells:?}",
                    lanes[0].spans
                );
            }
        }
    }

    /// More lanes than `max_lanes`, or than the rectangle has rows: the first ones are drawn
    /// and the last row counts the rest, and how many of those are still going.
    #[test]
    fn lanes_past_the_room_are_counted_on_the_last_row() {
        let lanes = lanes();
        let tl = Timeline { max_lanes: 2, motion: Motion::off(), ..Timeline::new(&lanes, NOW) };
        let (g, lay) = draw(&tl, 50);
        assert_eq!(lay.rows, 3, "the axis, and two rows of lanes: one lane and the count");
        assert_eq!(g.to_text().lines().last().unwrap(), "+2 more · 2 still going");
        assert_eq!(lay.lanes, vec![(0, 1)]);
        // a rectangle shorter than it asks for does the same
        let tl = Timeline { motion: Motion::off(), ..Timeline::new(&lanes, NOW) };
        let mut g = Grid::new(50, 3);
        let area = g.area();
        let lay = tl.draw(&mut g, area, &st(), P.bg0, area);
        assert_eq!((lay.rows, g.to_text().lines().last().unwrap()), (3, "+2 more · 2 still going"));
        // the selected lane is never among the hidden, and a lane still running goes before a
        // waiting one and a finished one
        let tl = Timeline { max_lanes: 2, selected: Some((1, 0)), motion: Motion::off(), ..Timeline::new(&lanes, NOW) };
        assert_eq!(draw(&tl, 50).1.lanes, vec![(1, 1)]);
        let mut four = lanes.clone();
        four.push(Lane { label: "docs", spans: vec![sp("readme", 1680.0, Some(1980.0), Status::Ok)] });
        let tl = Timeline { max_lanes: 3, motion: Motion::off(), ..Timeline::new(&four, NOW) };
        let (g, lay) = draw(&tl, 50);
        assert_eq!(lay.lanes, vec![(0, 1), (2, 2)], "the two that are running");
        assert_eq!(g.to_text().lines().last().unwrap(), "+2 more · 1 still going");
    }

    /// Every drawn span is a hit, its bar and a label set beside it each: cells on its lane's
    /// row that overlap no other span's, so a caller can tell which span a click fell on.
    #[test]
    fn every_drawn_span_reports_the_cells_a_pointer_finds_it_at() {
        let lanes = lanes();
        let (g, lay) = draw(&Timeline { window: Window::Last(2700.0), motion: Motion::off(), ..Timeline::new(&lanes, NOW) }, 72);
        let mut spans: Vec<(usize, usize)> = lay.hits.iter().map(|h| (h.lane, h.span)).collect();
        spans.dedup();
        assert_eq!(spans, vec![(0, 0), (0, 1), (1, 0), (1, 1), (1, 2), (2, 0), (2, 1), (2, 2), (2, 3)]);
        for a in &lay.hits {
            assert!(a.w >= 1 && a.x + a.w <= g.w && a.y == a.lane as u16 + 1, "{a:?}");
            for b in lay.hits.iter().filter(|b| b.lane == a.lane && b.span != a.span) {
                assert!(a.x + a.w <= b.x || b.x + b.w <= a.x, "{a:?} and {b:?} share a cell");
            }
        }
        // the label beside the waiting bar is the span's too
        let text = g.to_text();
        let col = text.lines().nth(2).unwrap().chars().position(|c| c == 'p').unwrap() as u16;
        assert!(lay.hits.iter().any(|h| (h.lane, h.span) == (1, 2) && h.x == col && h.w == 10), "{:?}", lay.hits);
    }

    /// Motion: with it on, the last cells of a running bar breathe, so two moments differ there
    /// and nowhere else; with it off the picture holds and asks for a frame only when a number
    /// or an edge would change.
    #[test]
    fn a_running_bars_head_breathes_only_with_motion_on() {
        let lanes = lanes();
        let at = |now: f64, motion: Motion| {
            // the window is pinned so that only the breath differs between two moments
            draw(&Timeline { window: Window::Range(0.0, 4000.0), motion, ..Timeline::new(&lanes, now) }, 72)
        };
        let (a, la) = at(NOW + 4.0, Motion::default());
        let (b, lb) = at(NOW + 4.0 + BREATH as f64 / 2.0, Motion::default());
        assert!(la.animates && lb.animates);
        assert_eq!(a.to_text(), b.to_text(), "the breath moves no glyph");
        let mut differing = Vec::new();
        for y in 0..a.h {
            for x in 0..a.w {
                if a.get(x, y) != b.get(x, y) {
                    differing.push((x, y));
                }
            }
        }
        assert!(!differing.is_empty(), "half a period apart the head has another shade");
        // lead (row 1) and tester (row 3) are running; the waiting bar on row 2 does not breathe
        assert!(differing.iter().all(|(_, y)| *y == 1 || *y == 3), "{differing:?}");
        assert!(differing.len() <= 2 * HEAD, "only the last cells of each running bar: {differing:?}");
        let (c, lc) = at(NOW + 4.0, Motion::off());
        let (d, _) = at(NOW + 4.0 + BREATH as f64 / 2.0, Motion::off());
        assert!(c.to_ansi() == d.to_ansi(), "with motion off nothing breathes");
        assert!(!lc.animates);
        assert!(lc.period.is_some_and(|p| p > 0.0), "a live span still asks for a later frame: {:?}", lc.period);
        // nothing live: the picture holds until the data changes
        let done = vec![Lane { label: "a", spans: vec![sp("x", 0.0, Some(60.0), Status::Ok)] }];
        let lay = draw(&Timeline { window: Window::Range(0.0, 60.0), ..Timeline::new(&done, 100.0) }, 40).1;
        assert_eq!((lay.animates, lay.period), (false, None));
    }

    #[test]
    fn durations_and_statuses_read_and_print_short() {
        let cases = [
            (0.0, "0s"),
            (59.9, "59s"),
            (60.0, "1m"),
            (3599.0, "59m"),
            (3600.0, "1h00"),
            (3840.0, "1h04"),
            (86399.0, "23h59"),
            (86400.0, "1d"),
            (-5.0, "0s"),
            (f64::NAN, "–"),
            (f64::INFINITY, "–"),
        ];
        for (secs, want) in cases {
            assert_eq!(dur_short(secs), want, "{secs}");
        }
        for name in STATUSES {
            assert_eq!(Status::parse(name).map(|s| s.name()), Some(name));
        }
        assert_eq!(Status::parse("done"), None);
        assert!(Status::Running.live() && Status::Waiting.live() && !Status::Ok.live() && !Status::Failed.live() && !Status::Cancelled.live());
    }

    /// The conventions every component follows, held against the timeline for any lanes, times,
    /// window, place, size and clip: no panic, nothing drawn outside the clip or its rectangle,
    /// every cell of its own inside the clip on a ground, and the rows it reports are the rows
    /// it asked for.
    #[test]
    fn fuzz_no_input_panics_and_nothing_leaves_the_clip() {
        const LABELS: [&str; 7] =
            ["", "plan", "日本語のラベル", "a\u{301}\u{200d}", "x", "a long label that cannot fit in a bar", "👩\u{200d}💻 pair"];
        const TIMES: [f64; 9] = [0.0, -50.0, 1e18, -1e18, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.001, 86400.0 * 400.0];
        const STATES: [Status; 5] = [Status::Running, Status::Ok, Status::Failed, Status::Waiting, Status::Cancelled];
        // a linear congruential generator: a failing case reproduces from its number
        fn below(seed: &mut u64, n: u32) -> u32 {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((*seed >> 33) % n as u64) as u32
        }
        // a coordinate or a length: now and then one at the far end of u16
        fn at(seed: &mut u64, max: u32) -> u16 {
            if below(seed, 9) == 0 {
                u16::MAX - below(seed, 4) as u16
            } else {
                below(seed, max) as u16
            }
        }
        fn time(seed: &mut u64) -> f64 {
            if below(seed, 6) == 0 {
                TIMES[below(seed, 9) as usize]
            } else {
                below(seed, 7200) as f64 / 2.0
            }
        }
        let ground = P.bg1;
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        for case in 0..3000 {
            let lanes: Vec<Lane> = (0..below(&mut s, 6))
                .map(|_| Lane {
                    label: LABELS[below(&mut s, 7) as usize],
                    spans: (0..below(&mut s, 7))
                        .map(|_| Span {
                            label: LABELS[below(&mut s, 7) as usize],
                            start: time(&mut s),
                            end: (below(&mut s, 3) > 0).then(|| time(&mut s)),
                            status: STATES[below(&mut s, 5) as usize],
                        })
                        .collect(),
                })
                .collect();
            let window = match below(&mut s, 4) {
                0 => Window::Fit,
                1 => Window::Last(time(&mut s)),
                _ => Window::Range(time(&mut s), time(&mut s)),
            };
            let selected = (below(&mut s, 3) == 0).then(|| (below(&mut s, 7) as usize, below(&mut s, 8) as usize));
            let motion = if below(&mut s, 2) == 0 { Motion::off() } else { Motion::default() };
            let tl = Timeline { lanes: &lanes, window, now: time(&mut s), motion, max_lanes: at(&mut s, 5), selected };
            let mut style = st();
            if case % 7 == 0 {
                // glyphs a config could set: wide, zero-width, a control character
                (style.running.glyph, style.waiting.fill, style.failed_mark, style.cancelled.glyph) = ('汉', '\u{301}', '\n', '🙂');
            }
            let mut g = Grid::new(1 + below(&mut s, 70) as u16, 1 + below(&mut s, 8) as u16);
            let r = Rect::new(at(&mut s, 20), at(&mut s, 4), at(&mut s, 90), at(&mut s, 10));
            let clip = if below(&mut s, 3) == 0 { Rect::new(at(&mut s, 30), at(&mut s, 4), at(&mut s, 60), at(&mut s, 8)) } else { g.area() };
            let before = g.clone();
            let lay = tl.draw(&mut g, r, &style, ground, clip);
            let drawn = Rect::new(r.x, r.y, r.w.min(MAX_WIDTH), r.h);
            let own = drawn.intersect(clip);
            for cy in 0..g.h {
                for cx in 0..g.w {
                    let (now, was) = (g.get(cx, cy).unwrap(), before.get(cx, cy).unwrap());
                    if own.contains(cx, cy) {
                        assert!(now.style.bg.is_some(), "case {case}: ({cx},{cy}) is the timeline's and has no ground\n{}", g.to_styled_text(&[]));
                    } else {
                        assert_eq!(now, was, "case {case}: ({cx},{cy}) is outside the timeline's cells\n{}", g.to_styled_text(&[]));
                    }
                }
            }
            assert!(lay.rows <= r.h, "case {case}: {} rows in a rectangle of {}", lay.rows, r.h);
            assert!(lay.rows <= tl.rows(r.w), "case {case}: it drew {} rows and asks for {}", lay.rows, tl.rows(r.w));
            if !r.is_empty() && r.h >= tl.rows(r.w) {
                assert_eq!(lay.rows, tl.rows(r.w), "case {case}: with room it takes the rows it asks for");
            }
            for h in &lay.hits {
                assert!(h.lane < lanes.len() && h.span < lanes[h.lane].spans.len(), "case {case}: {h:?} names no span");
                assert!(
                    h.w >= 1
                        && h.x >= drawn.x
                        && h.x as u32 + h.w as u32 <= drawn.x as u32 + drawn.w as u32
                        && h.y >= drawn.y
                        && h.y < drawn.bottom(),
                    "case {case}: {h:?} outside {drawn:?}"
                );
            }
            assert!(lay.period.is_none_or(|p| p > 0.0), "case {case}: a period of {:?}", lay.period);
        }
    }
}
