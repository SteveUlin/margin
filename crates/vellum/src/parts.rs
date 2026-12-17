//! vellum's parts: drawing primitives that know nothing about the app that draws with them. Each
//! takes a [`Pen`] (the grid, the clip and the ground, as one argument), a place and its state,
//! draws, and returns where it ended. The look leans toward Charm's: rounded borders, pill
//! labels, gradient focus, a quiet help line, the Lip Gloss status bar.
//!
//! Colours come by name. The ground is the pen's, so no call passes a foreground and a ground
//! side by side; a part with two colours of its own takes them as a struct ([`Pill`],
//! [`Ramp`]), so the callsite says which is which: `Pill { fill: p.purple, ink: p.bg0 }`.
//!
//! A part is cut at its clip, never squeezed: it does not shorten its text to fit. The caller
//! fits the text (`text::truncate`), and the part returns the x where it would have ended.
//! The one part that fits text is [`section`]: a title set into a border has the box's width
//! for its room, so the box cuts it (to the box, never to the clip).

use crate::anim::{ambient, Motion, Wake};
use crate::color::{cyclic, Palette, Rgb, StatusColors};
use crate::grid::Grid;
use crate::layout::Rect;
use crate::pen::Pen;
use crate::style::{Style, Underline};
use crate::text::width;
use std::ops::Range;

/// Nerd Font powerline round caps (JetBrainsMono Nerd Font Mono draws them one cell wide).
pub const CAP_L: &str = "\u{e0b6}";
pub const CAP_R: &str = "\u{e0b4}";
/// Bubble Tea's MiniDot spinner.
pub const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// The spinner at rest (motion off): a half-filled disc, the Nerd Font glyph of the family the
/// solid state marks beside it come from (a checked disc, a crossed one) and their size, that
/// still says "under way". Why not a frame of [`SPIN`]: a frozen braille frame is a few small
/// dots high in the cell and reads as dirt beside those marks; and the geometric `◐` draws at
/// half their size (a reviewer and a zoomed shot, 2026-12-16). One cell in the terminal (ran
/// `sheet --widths F042`, 2026-12-16). Like the caps above it is a private-use glyph: a
/// reader with no Nerd Font needs a stand-in (`◐`).
pub const SPIN_STILL: &str = "\u{f042}";
const EIGHTHS: [&str; 8] = [" ", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];

/// A pill's two colours: `fill` is its body (the caps are drawn in it, on the pen's ground),
/// `ink` its text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pill {
    pub fill: Rgb,
    pub ink: Rgb,
}

/// The two ends of a colour ramp: `from` at the start (a bar's left end, a sparkline's lowest
/// value), `to` at the end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ramp {
    pub from: Rgb,
    pub to: Rgb,
}

impl Ramp {
    /// The colour `t` of the way along, 0 to 1.
    pub fn at(&self, t: f32) -> Rgb {
        self.from.mix(self.to, t)
    }
}

/// The offsets `k` in `0..len` whose cell `start + k` lies in `lo..hi`: the part of a run that a
/// clip can show. A part loops over these, so a run `u16::MAX` long costs what is visible, and
/// `start + k` cannot overflow.
fn visible(start: u16, len: u16, lo: u16, hi: u16) -> Range<u16> {
    let from = lo.saturating_sub(start).min(len);
    from..hi.saturating_sub(start).min(len).max(from)
}

/// A rounded label: half-circle caps around a coloured run. Returns the x after the right cap.
pub fn pill(pen: &mut Pen, x: u16, y: u16, text: &str, look: Pill) -> u16 {
    pen.put(x, y, CAP_L, Style::fg(look.fill));
    let e = run(pen, x.saturating_add(1), y, text, Style::fg(look.ink).on(look.fill).bold());
    pen.put(e, y, CAP_R, Style::fg(look.fill));
    e.saturating_add(1)
}

/// Text in `st`, its own ground included, over cells filled with that style first: a wide
/// glyph the clip's left edge cuts in half is not drawn, and its other half must still be the
/// run's, not whatever was there.
fn run(pen: &mut Pen, x: u16, y: u16, text: &str, st: Style) -> u16 {
    let cells = Rect::new(x, y, width(text).min(u16::MAX as usize) as u16, 1);
    pen.g.fill(cells.intersect(pen.clip), st);
    pen.put_own(x, y, text, st)
}

/// A soft pill in one colour: `ink` text on a body of `ink` faded into the ground (counts, kinds,
/// warrants).
pub fn tag(pen: &mut Pen, x: u16, y: u16, text: &str, ink: Rgb) -> u16 {
    let fill = ink.mix(pen.ground, 0.78);
    pill(pen, x, y, text, Pill { fill, ink })
}

/// The share of a token's flash, from full down, that is the block; under it the text is alone.
const FLASH_BLOCK: f32 = 0.5;
/// How much of the purple the block keeps at its dimmest, 0 to 1. Its dark text is 4.59:1 on
/// it over the darkest ground and more over the others (ran 2026-12-16, the palette's six
/// grounds); a dimmer block would take the text under 4.5:1.
const FLASH_DIM: f32 = 0.8;

/// A selection token: aqua with a dotted underline. `flash` in 0..1 is the acknowledgement
/// that a double-click reached the app, fading out as it falls: at 1 an inverse purple block,
/// which dims a little down to [`FLASH_BLOCK`] and then lets go; under that the text alone, on
/// the ground, cooling from purple back to aqua. Why two parts and not one blend: text and
/// ground fading toward each other cross where they are the same colour, and no ink reads at
/// 4.5:1 on a block halfway between this ground and the purple.
pub fn token(pen: &mut Pen, x: u16, y: u16, tok: &str, p: &Palette, flash: f32) -> u16 {
    if flash > 0.01 {
        let flash = flash.min(1.0);
        if flash >= FLASH_BLOCK {
            let held = (flash - FLASH_BLOCK) / (1.0 - FLASH_BLOCK);
            let block = pen.ground.mix(p.purple, FLASH_DIM + (1.0 - FLASH_DIM) * held);
            return run(pen, x, y, tok, Style::fg(p.bg_dim).on(block).bold());
        }
        let ink = p.aqua.mix(p.purple, flash / FLASH_BLOCK);
        return run(pen, x, y, tok, Style::fg(ink).on(pen.ground).bold().underline(Underline::Dotted, Some(ink.mix(p.bg0, 0.3))));
    }
    run(pen, x, y, tok, Style::fg(p.aqua).on(pen.ground).underline(Underline::Dotted, Some(p.aqua.mix(p.bg0, 0.3))))
}

/// Bubble Tea's help line: bold key, grey description, a dim bullet between pairs. Every cell
/// from `x` to the x it returns is the line's, on the ground, the blank after a key included.
pub fn help_line(pen: &mut Pen, x: u16, y: u16, keys: &[(&str, &str)], p: &Palette) -> u16 {
    let mut x = x;
    for (i, (k, d)) in keys.iter().enumerate() {
        if i > 0 {
            x = pen.put(x, y, " • ", Style::fg(p.bg4));
        }
        x = run(pen, x, y, k, Style::fg(p.grey2).on(pen.ground).bold());
        x = pen.put(x, y, " ", Style::fg(p.grey0));
        x = run(pen, x, y, d, Style::fg(p.grey0).on(pen.ground));
    }
    x
}

/// Gradient progress bar, `w` cells from `x`, with an eighth-block leading edge. The pen's
/// ground is the track: the unfilled cells are blanks on it. So hand it a pen on the track's
/// colour (`g.pen(p.bg2, clip)`), not on the ground around the bar: on that ground an empty
/// bar is no bar at all.
pub fn progress_bar(pen: &mut Pen, x: u16, y: u16, w: u16, frac: f32, fill: Ramp) {
    let full = frac.clamp(0.0, 1.0) * w as f32;
    for k in visible(x, w, pen.clip.x, pen.clip.right()) {
        let col = fill.at(k as f32 / (w.max(2) - 1) as f32);
        let kf = k as f32;
        if kf + 1.0 <= full {
            pen.put(x + k, y, "█", Style::fg(col));
        } else if kf < full {
            let e = ((full - kf) * 8.0) as usize;
            pen.put(x + k, y, EIGHTHS[e.min(7)], Style::fg(col));
        } else {
            pen.put(x + k, y, " ", Style::default());
        }
    }
}

/// The one-cell "working" mark as text: a frame of [`SPIN`] ten times a second, and with
/// motion off [`SPIN_STILL`], a still mark of its own.
pub fn spinner(now: f64, m: Motion) -> &'static str {
    if !m.on {
        return SPIN_STILL;
    }
    SPIN[((now * 10.0) as usize) % SPIN.len()]
}

pub fn clock_text(secs: i64) -> String {
    let s = secs.unsigned_abs();
    let sign = if secs < 0 { "-" } else { "" };
    if s >= 3600 {
        format!("{sign}{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{sign}{:02}:{:02}", s / 60, s % 60)
    }
}

/// Eight-level sparkline, one cell a value; height and colour both carry the value (`ramp.from`
/// the lowest, `ramp.to` the highest). A flat series sits at mid height. A value that is no
/// number (NaN, an infinity) is a gap: a blank on the ground, as a missing sample is in
/// `plot::Sparkline`, and the scale is the other values'. Returns the x after the last value.
pub fn sparkline(pen: &mut Pen, x: u16, y: u16, vals: &[f32], ramp: Ramp) -> u16 {
    const CH: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
    let known = || vals.iter().copied().filter(|v| v.is_finite());
    let lo = known().fold(f32::MAX, f32::min);
    let hi = known().fold(f32::MIN, f32::max);
    let n = vals.len().min(u16::MAX as usize) as u16;
    for k in visible(x, n, pen.clip.x, pen.clip.right()) {
        let v = vals[k as usize];
        if !v.is_finite() {
            pen.put(x + k, y, " ", Style::default());
            continue;
        }
        // the halves keep a span wider than f32 (MIN to MAX) from overflowing to infinity
        let t = if hi > lo { (v / 2.0 - lo / 2.0) / (hi / 2.0 - lo / 2.0) } else { 0.5 };
        pen.put(x + k, y, CH[((t * 7.0).round() as usize).min(7)], Style::fg(ramp.at(t)));
    }
    x.saturating_add(n)
}

// ---------------------------------------------------------------------------------------------
// frames (boxes)

#[derive(Clone, Debug)]
pub enum Ring {
    Plain(Rgb),
    /// A gradient that flows around the border, one lap per `period` seconds. Stops repeat
    /// cyclically, so the ring has no seam.
    Flow {
        stops: Vec<Rgb>,
        period: f32,
    },
    /// A breath between `base` and `peak`, `period` seconds per breath, for `breaths` breaths
    /// after `since`, then resting on `base`. Calm: a raised cosine, never a blink.
    Pulse {
        base: Rgb,
        peak: Rgb,
        period: f32,
        since: f64,
        breaths: f32,
    },
}

impl Ring {
    /// Colour at perimeter position `t` in [0,1).
    pub fn color(&self, t: f32, now: f64, m: Motion) -> Rgb {
        match self {
            Ring::Plain(c) => *c,
            Ring::Flow { stops, period } => cyclic(stops, t - ambient::phase(now, *period, m)),
            Ring::Pulse { base, peak, period, since, breaths } => {
                let el = (now - since) as f32;
                if !m.on || el < 0.0 || el > period * breaths * m.slow {
                    return *base;
                }
                base.mix(*peak, ambient::breath(now - since, *period, m))
            }
        }
    }

    /// Request the next frame if this ring is moving. Flow runs at a low rate: it moves about one
    /// cell per frame, so 12 fps reads smooth and costs little.
    pub fn wake(&self, now: f64, m: Motion, w: &mut Wake) {
        if !m.on {
            return;
        }
        match self {
            Ring::Plain(_) => {}
            Ring::Flow { .. } => w.fps(now, 12.0),
            Ring::Pulse { period, since, breaths, .. } => {
                if ((now - since) as f32) < period * breaths * m.slow {
                    w.fps(now, 20.0);
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Corners {
    Round,
    Light,
    Heavy,
    Double,
}

/// A one-row edge: the ring's colours run along a horizontal rule, left to right. For a panel that
/// gives its side columns to content and keeps only a top edge (title and meta set into it).
pub fn rule(pen: &mut Pen, x: u16, y: u16, w: u16, ring: &Ring, now: f64, m: Motion) {
    for k in visible(x, w, pen.clip.x, pen.clip.right()) {
        let c = ring.color(k as f32 / w.max(1) as f32, now, m);
        pen.put(x + k, y, "─", Style::fg(c));
    }
}

/// Draw a box border on the pen's ground; the inside stays as the caller left it. The ring
/// colour is sampled per cell along the perimeter, clockwise from the top-left corner, so a
/// Flow ring visibly travels around the panel. A rectangle under 2 by 2 has no border.
pub fn frame(pen: &mut Pen, r: Rect, ring: &Ring, corners: Corners, now: f64, m: Motion) {
    if r.w < 2 || r.h < 2 {
        return;
    }
    let (tl, tr, bl, br, hz, vt) = match corners {
        Corners::Round => ("╭", "╮", "╰", "╯", "─", "│"),
        Corners::Light => ("┌", "┐", "└", "┘", "─", "│"),
        Corners::Heavy => ("┏", "┓", "┗", "┛", "━", "┃"),
        Corners::Double => ("╔", "╗", "╚", "╝", "═", "║"),
    };
    let (w, h) = (r.w as u32, r.h as u32);
    let per = (2 * (w + h) - 4) as f32;
    // `i` is the cell's place on the perimeter: the top edge is 0..w, then the right side
    // down, the bottom edge leftward, the left side up
    let (cols, rows) = (visible(r.x, r.w, pen.clip.x, pen.clip.right()), visible(r.y, r.h, pen.clip.y, pen.clip.bottom()));
    let mut put = |x: u16, y: u16, s: &str, i: u32| {
        let c = ring.color(i as f32 / per, now, m);
        pen.put(x, y, s, Style::fg(c));
    };
    // a side whose column or row is past u16 is not on any grid
    let (right, bottom) = (r.x.checked_add(r.w - 1), r.y.checked_add(r.h - 1));
    for k in cols {
        let (k32, last) = (k as u32, k == r.w - 1);
        put(
            r.x + k,
            r.y,
            if k == 0 {
                tl
            } else if last {
                tr
            } else {
                hz
            },
            k32,
        );
        if let Some(by) = bottom {
            put(
                r.x + k,
                by,
                if k == 0 {
                    bl
                } else if last {
                    br
                } else {
                    hz
                },
                w + (h - 2) + (w - 1 - k32),
            );
        }
    }
    for k in rows.filter(|k| *k > 0 && *k < r.h - 1) {
        let k32 = k as u32;
        if let Some(rx) = right {
            put(rx, r.y + k, vt, w + k32 - 1);
        }
        put(r.x, r.y + k, vt, 2 * w + (h - 2) + (h - 2 - k32));
    }
}

// ---------------------------------------------------------------------------------------------
// sections (boxes that fold)

/// The fold marks a section draws when the caller has none of its own: open, then folded.
pub const FOLD_MARKS: (&str, &str) = ("▾", "▸");

/// A bordered section: a box whose top border carries a fold mark, a title and a summary, and
/// which folds to its two borders. The colours of the text set into the border are named here;
/// the border's own are the ring's.
#[derive(Clone, Debug)]
pub struct Section<'a> {
    /// Set into the top border after the mark, bold; empty for none.
    pub title: &'a str,
    /// Set into the top border at its right end (a count, one line of what is inside); empty
    /// for none.
    pub summary: &'a str,
    /// Folded: the top border and the bottom border under it, two rows and nothing between.
    pub folded: bool,
    /// The fold mark's glyph while open and while folded ([`FOLD_MARKS`]); `None` draws none.
    pub marks: Option<(&'a str, &'a str)>,
    pub ring: &'a Ring,
    pub corners: Corners,
    pub title_ink: Rgb,
    pub mark_ink: Rgb,
    pub summary_ink: Rgb,
}

/// Where a section drew, each rectangle as it would be with no clip.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Boxed {
    /// The rows the box took: two when folded, else the rectangle it was given.
    pub outer: Rect,
    /// Inside the border, for the caller's content; no rows when folded.
    pub inner: Rect,
    /// The top border, the row a click folds and unfolds.
    pub head: Rect,
    /// The fold mark's cells; empty when it was not drawn.
    pub mark: Rect,
}

/// What a section's top border carries, in the box's own columns: each part's first column
/// and its text, fitted to a box `w` cells wide.
struct Head<'a> {
    mark: Option<(u16, &'a str)>,
    title: Option<(u16, std::borrow::Cow<'a, str>)>,
    summary: Option<(u16, std::borrow::Cow<'a, str>)>,
}

/// Fit the mark, the title and the summary into the top border of a box `w` cells wide. The
/// corner and one border cell at each end are the border's (so the loop reads as closed), and
/// what is left gives way in this order: the summary goes, whole, as soon as the whole title
/// leaves it too little (it shows whole or not at all, open or folded: half a summary reads as
/// the name of something else); the title is cut and goes under two; then the mark goes.
fn section_head<'a>(w: u16, s: &Section<'a>) -> Head<'a> {
    use crate::text::truncate;
    let avail = w.saturating_sub(4) as usize;
    let glyph = s.marks.map(|(open, shut)| if s.folded { shut } else { open }).filter(|g| width(g) > 0 && width(g) + 2 <= avail);
    // the mark with a blank either side; the title's blank before it is the mark's after
    let lead = glyph.map(|g| width(g) + 2).unwrap_or(0);
    let before = lead.max(1);
    let room = avail.saturating_sub(before + 1);
    let tw = width(s.title);
    let title = match (tw, room) {
        (0, _) => None,
        (tw, room) if tw <= room => Some(std::borrow::Cow::Borrowed(s.title)),
        (_, room) if room >= 2 => Some(truncate(s.title, room)),
        _ => None,
    };
    let left = title.as_ref().map(|t| before + width(t) + 1).unwrap_or(lead);
    // a border cell between the title and the summary, and a blank either side of the summary
    let room = avail.saturating_sub(left + (left > 0) as usize + 2);
    let summary = match (width(s.summary), room) {
        (0, _) => None,
        (sw, room) if sw <= room => Some(std::borrow::Cow::Borrowed(s.summary)),
        _ => None,
    };
    Head {
        mark: glyph.map(|g| (3, g)),
        title: title.map(|t| (2 + before as u16, t)),
        summary: summary.map(|t| ((2 + avail - width(&t) - 1) as u16, t)),
    }
}

/// A bordered section in `r`: the box, with the fold mark, the title and the summary set into
/// its top border ([`Section`]). Open, the box is `r` and its inside stays as the caller left
/// it, to be drawn into at `inner`. Folded, it is two rows whatever `r`'s height: the top
/// border and the bottom border under it, a closed loop with the title kept, and the rows
/// below are not touched. A rectangle under 2 by 2 has no box, and the answer is empty.
///
/// The title is fitted to the box (never to the clip, which cuts): see `section_head` for
/// what gives way as the box narrows. Nothing here moves with time but the ring.
pub fn section(pen: &mut Pen, r: Rect, s: &Section, now: f64, m: Motion) -> Boxed {
    if r.w < 2 || r.h < 2 {
        return Boxed::default();
    }
    let h = if s.folded { 2 } else { r.h };
    for k in visible(r.y, h, pen.clip.y, pen.clip.bottom()) {
        section_row(pen, r.x, r.y + k, r.w, s, k as u32, h as u32, now, m);
    }
    let mark = section_head(r.w, s).mark.map(|(mx, g)| Rect::new(r.x.saturating_add(mx), r.y, width(g) as u16, 1)).unwrap_or_default();
    Boxed {
        outer: Rect::new(r.x, r.y, r.w, h),
        inner: Rect::new(r.x.saturating_add(1), r.y.saturating_add(1), r.w - 2, h - 2),
        head: Rect::new(r.x, r.y, r.w, 1),
        mark,
    }
}

/// Row `row` of a section's box `w` cells wide and `h` rows tall, drawn at (x, y): row 0 is the
/// top border with what it carries, row `h - 1` the bottom border, and a row between is the two
/// sides, with the cells inside left alone. For a caller whose box is not one rectangle on the
/// grid: a list that draws a row at a time and scrolls, where the box's rows are other rows'
/// neighbours. [`section`] is these rows in order. The ring is sampled as [`frame`] samples it.
// nine arguments: a place, the look, which row of how many, and the two every moving part takes
#[allow(clippy::too_many_arguments)]
pub fn section_row(pen: &mut Pen, x: u16, y: u16, w: u16, s: &Section, row: u32, h: u32, now: f64, m: Motion) {
    if w < 2 || h < 2 || row >= h {
        return;
    }
    let (tl, tr, bl, br, hz, vt) = match s.corners {
        Corners::Round => ("╭", "╮", "╰", "╯", "─", "│"),
        Corners::Light => ("┌", "┐", "└", "┘", "─", "│"),
        Corners::Heavy => ("┏", "┓", "┗", "┛", "━", "┃"),
        Corners::Double => ("╔", "╗", "╚", "╝", "═", "║"),
    };
    // a cell's place on the perimeter, clockwise from the top-left corner, as `frame` counts it
    let (wf, hf, rf) = (w as f64, h as f64, row as f64);
    let per = 2.0 * (wf + hf) - 4.0;
    let ink = |i: f64| Style::fg(s.ring.color((i / per) as f32, now, m));
    if row > 0 && row < h - 1 {
        pen.put(x, y, vt, ink(2.0 * wf + (hf - 2.0) + (hf - 2.0 - rf)));
        if let Some(rx) = x.checked_add(w - 1) {
            pen.put(rx, y, vt, ink(wf + rf - 1.0));
        }
        return;
    }
    let top = row == 0;
    for k in visible(x, w, pen.clip.x, pen.clip.right()) {
        let kf = k as f64;
        let glyph = match (k == 0, k == w - 1, top) {
            (true, _, true) => tl,
            (true, _, false) => bl,
            (_, true, true) => tr,
            (_, true, false) => br,
            _ => hz,
        };
        pen.put(x + k, y, glyph, ink(if top { kf } else { wf + (hf - 2.0) + (wf - 1.0 - kf) }));
    }
    if !top {
        return;
    }
    // what the border carries, each run with a blank either side
    let head = section_head(w, s);
    let mut set = |col: u16, text: &str, st: Style| {
        let Some(at) = x.checked_add(col) else { return };
        pen.put(at - 1, y, " ", Style::default());
        let end = pen.put(at, y, text, st);
        pen.put(end, y, " ", Style::default());
    };
    if let Some((col, glyph)) = head.mark {
        set(col, glyph, Style::fg(s.mark_ink));
    }
    if let Some((col, t)) = &head.title {
        set(*col, t, Style::fg(s.title_ink).bold());
    }
    if let Some((col, t)) = &head.summary {
        set(*col, t, Style::fg(s.summary_ink));
    }
}

// ---------------------------------------------------------------------------------------------
// status bar

/// The Lip Gloss layout example's status bar: a coloured key block on the left, the bar's own text
/// filling the middle, and coloured "nuggets" on the right, all on a #353533 band with one-cell
/// padding per segment. Square segments, no caps: that's the look.
pub struct StatusBar<'a> {
    pub key: &'a str,
    pub key_bg: Option<Rgb>,
    pub text: &'a str,
    pub dim_text: &'a str,
    /// (text, background); drawn right-aligned in order.
    pub nuggets: Vec<(String, Rgb)>,
}

/// The cells of the text a status bar keeps before it gives up a nugget: enough to tell two
/// boards apart.
pub const STATUS_TEXT_MIN: usize = 8;

/// What of a status bar fits a row `w` cells wide (`status_layout`).
#[derive(Debug, PartialEq)]
struct StatusLayout {
    /// The key block, padding included; empty for no key. Cut with `…` in a row narrower than it.
    key: String,
    text: String,
    dim: String,
    /// The first nugget kept: this one and those after it are drawn, whole.
    first: usize,
    /// The cells the kept nuggets take.
    right: usize,
}

/// A segment's cells: its text and a cell of padding each side.
fn segment(t: &str) -> usize {
    width(t).saturating_add(2)
}

/// Decide what a row `w` cells wide shows. Nothing overlaps and nothing but the dim text, the
/// text and (last) the key is ever cut: a nugget is whole or absent. What gives way, in order:
///
/// 1. the dim text: cut with `…`, gone with fewer than three cells for it, and gone for good
///    once a nugget has left (the room a nugget leaves is the text's);
/// 2. the text: cut with `…`, down to [`STATUS_TEXT_MIN`] cells (or its own width, if shorter);
/// 3. the nuggets, one at a time from the first: the last one sits at the bar's edge and is
///    the one a caller puts its most important state in, so it goes last;
/// 4. the rest of the text;
/// 5. the key, cut with `…` inside its padding.
///
/// Why this order: the key says whose bar it is and the text which board, and half a nugget
/// reads as another word, so a nugget leaves whole before the text shrinks to nothing.
fn status_layout(sb: &StatusBar, w: usize) -> StatusLayout {
    let key = if sb.key.is_empty() { String::new() } else { format!(" {} ", crate::text::truncate(sb.key, w.saturating_sub(2))) };
    let key_w = width(&key);
    // the text sits a cell from the key (or the bar's edge) and a cell from what follows
    let floor = width(sb.text).min(STATUS_TEXT_MIN);
    let middle = if floor == 0 { 0 } else { floor + 2 };
    let n = sb.nuggets.len();
    // right[i]: the cells of nuggets i.. ; the first i whose nuggets fit beside the key and the text's floor
    let mut right = vec![0usize; n + 1];
    for i in (0..n).rev() {
        right[i] = right[i + 1].saturating_add(segment(&sb.nuggets[i].0));
    }
    let first = (0..=n).find(|i| key_w.saturating_add(middle).saturating_add(right[*i]) <= w).unwrap_or(n);
    let avail = w.saturating_sub(key_w).saturating_sub(right[first]).saturating_sub(2);
    let text = crate::text::truncate(sb.text, avail).into_owned();
    let rest = avail.saturating_sub(width(&text).saturating_add(1));
    // once a nugget has gone the dim text stays gone: the room a nugget leaves is the text's
    let dim = if sb.dim_text.is_empty() || rest <= 2 || first > 0 { String::new() } else { crate::text::truncate(sb.dim_text, rest).into_owned() };
    StatusLayout { key, text, dim, first, right: right[first] }
}

/// Draw `sb` along the top row of `r`, and nowhere else. The bar brings its own ground
/// (`c.bar_bg`), so it takes a grid and a clip, not a pen. An empty key draws no key block. In a
/// row too narrow for all of it the parts give way in the order `status_layout` documents: the
/// dim text, the text down to [`STATUS_TEXT_MIN`] cells, the nuggets from the first, the rest
/// of the text, and last the key. Nothing overlaps and no nugget is cut.
pub fn status_bar(g: &mut Grid, r: Rect, sb: &StatusBar, c: &StatusColors, clip: Rect) {
    let y = r.y;
    let row = Rect::new(r.x, y, r.w, 1).intersect(clip);
    g.fill(row, Style::fg(c.bar_fg).on(c.bar_bg));
    let mut pen = g.pen(c.bar_bg, row);
    let l = status_layout(sb, r.w as usize);
    let mut x = pen.put_own(r.x, y, &l.key, Style::fg(c.key_fg).on(sb.key_bg.unwrap_or(c.key_bg)).bold());
    x = x.saturating_add(1); // Lip Gloss MarginRight(1)
    x = pen.put(x, y, &l.text, Style::fg(c.bar_fg));
    pen.put(x.saturating_add(1), y, &l.dim, Style::fg(c.bar_fg.mix(c.bar_bg, 0.45)));
    // `right` is at most the row's width, so it fits a u16
    let mut rx = r.right().saturating_sub(l.right.min(r.w as usize) as u16);
    for (t, bg) in &sb.nuggets[l.first..] {
        rx = pen.put_own(rx, y, &format!(" {t} "), Style::fg(c.nugget_fg).on(*bg));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::{EVERFOREST, LIPGLOSS_STATUS};
    use crate::grid::assert_lines;

    const GROUND: Rgb = Rgb(5, 5, 5);
    const INK: Rgb = Rgb(1, 1, 1);
    const FILL: Rgb = Rgb(9, 9, 9);
    /// A ramp whose thirds are whole numbers, so a legend reads #000000, #030303, #060606, #090909.
    const RAMP: Ramp = Ramp { from: Rgb(0, 0, 0), to: Rgb(9, 9, 9) };

    /// One row `w` cells wide as a styled snapshot, after `draw` wrote through a pen on
    /// `GROUND` whose clip starts at column 1 and is `clip_w` cells wide. The three sizes of
    /// a part are three clips: wider than the part, exactly it, and narrower.
    fn row(w: u16, clip_w: u16, names: &[(&str, Rgb)], draw: impl FnOnce(&mut Pen)) -> String {
        let mut g = Grid::new(w, 1);
        draw(&mut g.pen(GROUND, Rect::new(1, 0, clip_w, 1)));
        g.to_styled_text(names)
    }

    #[test]
    fn flow_ring_moves_and_motion_off_freezes_it() {
        let ring = Ring::Flow { stops: vec![Rgb(255, 0, 0), Rgb(0, 0, 255)], period: 4.0 };
        let m = Motion::default();
        assert_ne!(ring.color(0.0, 0.0, m), ring.color(0.0, 1.0, m));
        assert_eq!(ring.color(0.0, 0.0, Motion::off()), ring.color(0.0, 1.0, Motion::off()));
        let mut w = Wake::default();
        ring.wake(0.0, Motion::off(), &mut w);
        assert!(w.at.is_none());
    }

    #[test]
    fn pulse_rests_after_its_breaths() {
        let base = Rgb(10, 10, 10);
        let ring = Ring::Pulse { base, peak: Rgb(200, 200, 200), period: 2.0, since: 0.0, breaths: 2.0 };
        let m = Motion::default();
        assert_ne!(ring.color(0.0, 1.0, m), base);
        assert_eq!(ring.color(0.0, 4.5, m), base);
        let mut w = Wake::default();
        ring.wake(4.5, m, &mut w);
        assert!(w.at.is_none(), "a finished pulse costs no frames");
    }

    /// A pill: the caps carry the fill onto the ground, the text is the ink on the fill, bold.
    /// Wide and natural are the same four cells; a narrower clip cuts it from the right, right
    /// cap first, and it still returns the x where it would have ended.
    #[test]
    fn pill_at_three_widths() {
        let names = [("fill", FILL), ("ink", INK), ("ground", GROUND)];
        let look = Pill { fill: FILL, ink: INK };
        let whole = [" \u{e0b6}ok\u{e0b4}", "", ".abba...", "", "a = fill on ground", "b = ink on fill bold"];
        for clip_w in [7, 4] {
            let mut end = 0;
            assert_lines(&row(8, clip_w, &names, |pen| end = pill(pen, 1, 0, "ok", look)), &whole);
            assert_eq!(end, 5);
        }
        let mut end = 0;
        let cut = row(8, 3, &names, |pen| end = pill(pen, 1, 0, "ok", look));
        assert_lines(&cut, &[" \u{e0b6}ok", "", ".abb....", "", "a = fill on ground", "b = ink on fill bold"]);
        assert_eq!(end, 5, "the width it takes, not the width that fit");
        assert_lines(&row(8, 1, &names, |pen| _ = pill(pen, 1, 0, "ok", look)), &[" \u{e0b6}", "", ".a......", "", "a = fill on ground"]);
        // no text: the two caps, side by side
        assert_lines(&row(8, 7, &names, |pen| end = pill(pen, 1, 0, "", look)), &[" \u{e0b6}\u{e0b4}", "", ".aa.....", "", "a = fill on ground"]);
        assert_eq!(end, 3);
    }

    /// A tag is a pill in one colour: the ink on a body of the ink faded 78% into the ground.
    #[test]
    fn tag_at_three_widths() {
        let tint = INK.mix(GROUND, 0.78);
        let names = [("ink", INK), ("ground", GROUND), ("tint", tint)];
        let whole = [" \u{e0b6}3\u{e0b4}", "", ".aba....", "", "a = tint on ground", "b = ink on tint bold"];
        for clip_w in [7, 3] {
            let mut end = 0;
            assert_lines(&row(8, clip_w, &names, |pen| end = tag(pen, 1, 0, "3", INK)), &whole);
            assert_eq!(end, 4);
        }
        assert_lines(
            &row(8, 2, &names, |pen| _ = tag(pen, 1, 0, "3", INK)),
            &[" \u{e0b6}3", "", ".ab.....", "", "a = tint on ground", "b = ink on tint bold"],
        );
    }

    /// A token at rest is aqua with a dotted underline on the ground; a full flash is an
    /// inverse purple block. It is as wide as its text, and a narrow clip cuts it. The flash
    /// fades in two parts: the block dims a little under its dark text, then lets go, and the
    /// text cools from purple to aqua on the ground.
    #[test]
    fn token_at_three_widths_and_flashing() {
        let p = &EVERFOREST;
        let names = [
            ("aqua", p.aqua),
            ("ground", GROUND),
            ("faded", p.aqua.mix(p.bg0, 0.3)),
            ("purple", p.purple),
            ("ink", p.bg_dim),
            ("dimmed block", GROUND.mix(p.purple, 0.8)),
            ("half purple", p.aqua.mix(p.purple, 0.5)),
            ("faded half purple", p.aqua.mix(p.purple, 0.5).mix(p.bg0, 0.3)),
        ];
        let rest = "a = aqua on ground ul=dotted ul_color=faded";
        for clip_w in [7, 4] {
            let mut end = 0;
            assert_lines(&row(8, clip_w, &names, |pen| end = token(pen, 1, 0, "mg:x", p, 0.0)), &[" mg:x", "", ".aaaa...", "", rest]);
            assert_eq!(end, 5);
        }
        assert_lines(&row(8, 2, &names, |pen| _ = token(pen, 1, 0, "mg:x", p, 0.0)), &[" mg", "", ".aa.....", "", rest]);
        let at = |flash: f32| row(8, 7, &names, |pen| _ = token(pen, 1, 0, "mg:x", p, flash));
        assert_lines(&at(1.0), &[" mg:x", "", ".aaaa...", "", "a = ink on purple bold"]);
        // the block's last frame, then the first frame of the text alone
        assert_lines(&at(0.5), &[" mg:x", "", ".aaaa...", "", "a = ink on dimmed block bold"]);
        assert_lines(&at(0.25), &[" mg:x", "", ".aaaa...", "", "a = half purple on ground bold ul=dotted ul_color=faded half purple"]);
        // under one part in a hundred a flash is over, and a flash that is no number is none
        for none in [0.005, f32::NAN, -1.0] {
            assert_lines(&at(none), &[" mg:x", "", ".aaaa...", "", rest]);
        }
        assert_eq!(at(7.0), at(1.0), "past 1 it is the full flash");
    }

    /// The text stays readable through the whole flash (2026-12-16: text and ground each
    /// faded toward the other and crossed at about 1.1:1 near the middle). On the grounds a
    /// page is drawn on it never drops under 4.5:1, the ratio asked of body text; on the
    /// lighter grounds of a lit row, where the token at rest is under that already, it keeps
    /// the 3:1 asked of large text and marks.
    #[test]
    fn token_text_keeps_its_contrast_through_the_whole_flash() {
        use crate::select::contrast;
        let p = &EVERFOREST;
        for (ground, floor) in [(p.bg_dim, 4.5), (p.bg0, 4.5), (p.bg1, 4.5), (p.bg2, 3.0), (p.bg3, 3.0), (p.bg4, 3.0)] {
            let mut least = (f32::INFINITY, 0.0);
            for k in 0..=1000 {
                let flash = k as f32 / 1000.0;
                let mut g = Grid::new(4, 1);
                let area = g.area();
                token(&mut g.pen(ground, area), 0, 0, "mg:x", p, flash);
                let st = g.get(0, 0).unwrap().style;
                let c = contrast(st.fg.unwrap(), st.bg.unwrap());
                if c < least.0 {
                    least = (c, flash);
                }
            }
            assert!(least.0 >= floor, "on {}: {:.2}:1 at flash {}, under {floor}:1", ground.to_hex(), least.0, least.1);
        }
    }

    /// A help line: bold key, a blank, the description, a dim bullet between pairs, every cell
    /// of it on the ground (the blank after a key was the caller's before 2026-12-15, and
    /// showed whatever was under it). Too narrow, it is cut where the clip ends.
    #[test]
    fn help_line_at_three_widths() {
        let p = &EVERFOREST;
        let names = [("key", p.grey2), ("text", p.grey0), ("dot", p.bg4), ("ground", GROUND)];
        let keys = [("j/k", "move"), ("q", "quit")];
        let legend = ["a = key on ground bold", "b = text on ground", "c = dot on ground"];
        for clip_w in [19, 17] {
            let mut end = 0;
            let got = row(20, clip_w, &names, |pen| end = help_line(pen, 1, 0, &keys, p));
            assert_lines(&got, &[" j/k move • q quit", "", ".aaabbbbbcccabbbbb..", "", legend[0], legend[1], legend[2]]);
            assert_eq!(end, 18);
        }
        let mut end = 0;
        let cut = row(20, 9, &names, |pen| end = help_line(pen, 1, 0, &keys, p));
        assert_lines(&cut, &[" j/k move", "", ".aaabbbbbc..........", "", legend[0], legend[1], legend[2]]);
        assert_eq!(end, 18);
        assert_lines(&row(4, 3, &names, |pen| end = help_line(pen, 1, 0, &[], p)), &["", "", "...."]);
        assert_eq!(end, 1, "no keys: nothing drawn, nowhere gone");
    }

    /// A sparkline: one cell a value, lowest `▁` in the ramp's first colour, highest `█` in its
    /// last. A flat series sits at mid height, a NaN at the bottom; too narrow, the newest
    /// values are the ones cut (the caller passes the tail it wants).
    #[test]
    fn sparkline_at_three_widths() {
        let names = [("ground", GROUND)];
        let legend = ["a = #000000 on ground", "b = #030303 on ground", "c = #060606 on ground", "d = #090909 on ground"];
        for clip_w in [7, 4] {
            let mut end = 0;
            let got = row(8, clip_w, &names, |pen| end = sparkline(pen, 1, 0, &[0.0, 1.0, 2.0, 3.0], RAMP));
            assert_lines(&got, &[" ▁▃▆█", "", ".abcd...", "", legend[0], legend[1], legend[2], legend[3]]);
            assert_eq!(end, 5);
        }
        let mut end = 0;
        let cut = row(8, 2, &names, |pen| end = sparkline(pen, 1, 0, &[0.0, 1.0, 2.0, 3.0], RAMP));
        assert_lines(&cut, &[" ▁▃", "", ".ab.....", "", legend[0], legend[1]]);
        assert_eq!(end, 5);
        let text = |vals: &[f32]| row(8, 7, &names, |pen| _ = sparkline(pen, 1, 0, vals, RAMP)).lines().next().unwrap().to_string();
        assert_eq!(text(&[2.0, 2.0]), " ▅▅");
        assert_eq!(text(&[]), "");
    }

    /// A value that is no number is a gap, not a bar: a blank on the ground (it drew `▁` in
    /// black, the colour `Ramp::at` gives for NaN), and the others keep their own scale.
    #[test]
    fn sparkline_draws_a_gap_for_a_value_that_is_no_number() {
        let names = [("ground", GROUND)];
        let got = row(8, 7, &names, |pen| _ = sparkline(pen, 1, 0, &[1.0, f32::NAN, 3.0, f32::INFINITY, 1.5], RAMP));
        assert_lines(
            &got,
            &[" ▁ █ ▃", "", ".abcbd..", "", "a = #000000 on ground", "b = - on ground", "c = #090909 on ground", "d = #020202 on ground"],
        );
        let text = |vals: &[f32]| row(8, 7, &names, |pen| _ = sparkline(pen, 1, 0, vals, RAMP)).lines().next().unwrap().to_string();
        assert_eq!(text(&[f32::NAN, f32::NAN]), "", "nothing known: all gaps");
        assert_eq!(text(&[f32::MIN, f32::MAX]), " ▁█", "the widest span there is");
    }

    /// A progress bar: the gradient runs over the whole width, the leading edge is an eighth
    /// block, and an unfilled cell is a blank on the track (the pen's ground). A narrow clip
    /// cuts the bar; it does not rescale it.
    #[test]
    fn progress_bar_at_three_widths() {
        let names = [("track", GROUND)];
        let legend = ["a = #000000 on track", "b = #030303 on track", "c = #060606 on track", "d = - on track"];
        for clip_w in [7, 4] {
            let got = row(8, clip_w, &names, |pen| progress_bar(pen, 1, 0, 4, 0.5625, RAMP));
            assert_lines(&got, &[" ██▎", "", ".abcd...", "", legend[0], legend[1], legend[2], legend[3]]);
        }
        assert_lines(&row(8, 2, &names, |pen| progress_bar(pen, 1, 0, 4, 0.5625, RAMP)), &[" ██", "", ".ab.....", "", legend[0], legend[1]]);
        // empty, full, and a fraction that is no number: an empty track
        let text = |frac: f32| row(8, 7, &names, |pen| progress_bar(pen, 1, 0, 4, frac, RAMP)).lines().next().unwrap().to_string();
        assert_eq!((text(0.0), text(1.0), text(7.0), text(f32::NAN)), ("".into(), " ████".into(), " ████".into(), "".into()));
    }

    /// A rule: `w` cells of `─` in the ring's colour on the ground, cut by a narrow clip.
    #[test]
    fn rule_at_three_widths() {
        let names = [("ring", INK), ("ground", GROUND)];
        let (ring, m) = (Ring::Plain(INK), Motion::default());
        for clip_w in [7, 4] {
            assert_lines(&row(8, clip_w, &names, |pen| rule(pen, 1, 0, 4, &ring, 0.0, m)), &[" ────", "", ".aaaa...", "", "a = ring on ground"]);
        }
        assert_lines(&row(8, 2, &names, |pen| rule(pen, 1, 0, 4, &ring, 0.0, m)), &[" ──", "", ".aa.....", "", "a = ring on ground"]);
    }

    /// A frame: the border alone, on the ground; the inside stays as the caller left it. A
    /// clip cuts it, and a rectangle with no room for two corners draws nothing.
    #[test]
    fn frame_at_three_widths() {
        let names = [("ring", INK), ("ground", GROUND)];
        let (ring, m) = (Ring::Plain(INK), Motion::default());
        let draw = |gw: u16, r: Rect, clip: Rect| {
            let mut g = Grid::new(gw, 3);
            frame(&mut g.pen(GROUND, clip), r, &ring, Corners::Round, 0.0, m);
            g.to_styled_text(&names)
        };
        let whole = Rect::new(0, 0, 6, 3);
        assert_lines(&draw(6, whole, whole), &["╭────╮", "│    │", "╰────╯", "", "aaaaaa", "a....a", "aaaaaa", "", "a = ring on ground"]);
        assert_lines(
            &draw(8, whole, Rect::new(0, 0, 8, 3)),
            &["╭────╮", "│    │", "╰────╯", "", "aaaaaa..", "a....a..", "aaaaaa..", "", "a = ring on ground"],
        );
        assert_lines(&draw(6, whole, Rect::new(0, 0, 3, 2)), &["╭──", "│", "", "", "aaa...", "a.....", "......", "", "a = ring on ground"]);
        assert_lines(&draw(6, Rect::new(0, 0, 1, 3), whole), &["", "", "", "", "......", "......", "......"]);
        // the four corner styles
        let corners = |c: Corners| {
            let mut g = Grid::new(2, 2);
            let a = g.area();
            frame(&mut g.pen(GROUND, a), a, &ring, c, 0.0, m);
            g.to_text()
        };
        assert_eq!(
            (corners(Corners::Light), corners(Corners::Heavy), corners(Corners::Double)),
            ("┌┐\n└┘\n".into(), "┏┓\n┗┛\n".into(), "╔╗\n╚╝\n".into())
        );
    }

    /// A Flow ring's colours go round the border clockwise from the top-left corner: each
    /// cell's colour is the ring's at its place on the perimeter.
    #[test]
    fn frame_samples_the_ring_clockwise() {
        let ring = Ring::Flow { stops: vec![Rgb(255, 0, 0), Rgb(0, 0, 255)], period: 4.0 };
        let m = Motion::off();
        let mut g = Grid::new(4, 3);
        let a = g.area();
        frame(&mut g.pen(GROUND, a), a, &ring, Corners::Light, 0.0, m);
        // 4 by 3: ten cells, in order
        let clockwise = [(0, 0), (1, 0), (2, 0), (3, 0), (3, 1), (3, 2), (2, 2), (1, 2), (0, 2), (0, 1)];
        for (i, (x, y)) in clockwise.into_iter().enumerate() {
            assert_eq!(g.get(x, y).unwrap().style.fg, Some(ring.color(i as f32 / 10.0, 0.0, m)), "cell {i} at ({x},{y})");
        }
    }

    const MARK: Rgb = Rgb(3, 3, 3);
    const DIM: Rgb = Rgb(7, 7, 7);
    const SECTION_NAMES: [(&str, Rgb); 5] = [("ring", INK), ("title", FILL), ("mark", MARK), ("summary", DIM), ("ground", GROUND)];

    fn sec<'a>(title: &'a str, summary: &'a str, folded: bool) -> Section<'a> {
        const RING: Ring = Ring::Plain(INK);
        Section {
            title,
            summary,
            folded,
            marks: Some(FOLD_MARKS),
            ring: &RING,
            corners: Corners::Round,
            title_ink: FILL,
            mark_ink: MARK,
            summary_ink: DIM,
        }
    }

    /// A section drawn in `r` through `clip` on a grid `gw` by `gh`: the styled snapshot and
    /// what the section says it drew.
    fn boxed(gw: u16, gh: u16, r: Rect, clip: Rect, s: &Section) -> (String, Boxed) {
        let mut g = Grid::new(gw, gh);
        let b = section(&mut g.pen(GROUND, clip), r, s, 0.0, Motion::default());
        (g.to_styled_text(&SECTION_NAMES), b)
    }

    /// The top row alone, `w` cells wide, as text.
    fn head_row(w: u16, s: &Section) -> String {
        let mut g = Grid::new(w.max(1), 1);
        let a = g.area();
        section_row(&mut g.pen(GROUND, a), 0, 0, w, s, 0, if s.folded { 2 } else { 4 }, 0.0, Motion::default());
        g.to_text().trim_end().to_string()
    }

    /// An open section: the full box, its top border carrying the mark and the bold title, one
    /// border cell and a blank before them. The inside is the caller's: untouched. In a wider
    /// clip it is the same box; `inner` is where the content goes.
    #[test]
    fn section_open_is_the_full_box_with_its_title_in_the_top_border() {
        let r = Rect::new(0, 0, 24, 4);
        let whole = [
            "╭─ ▾ Finding ──────────╮",
            "│                      │",
            "│                      │",
            "╰──────────────────────╯",
            "",
            "aabcbdddddddbaaaaaaaaaaa",
            "a......................a",
            "a......................a",
            "aaaaaaaaaaaaaaaaaaaaaaaa",
            "",
            "a = ring on ground",
            "b = - on ground",
            "c = mark on ground",
            "d = title on ground bold",
        ];
        let (t, b) = boxed(24, 4, r, r, &sec("Finding", "", false));
        assert_lines(&t, &whole);
        assert_eq!(b, Boxed { outer: r, inner: Rect::new(1, 1, 22, 2), head: Rect::new(0, 0, 24, 1), mark: Rect::new(3, 0, 1, 1) });
        // wide: a clip and a grid larger than the box change nothing of it
        let (t, _) = boxed(30, 5, r, Rect::new(0, 0, 30, 5), &sec("Finding", "", false));
        assert!(t.starts_with("╭─ ▾ Finding ──────────╮\n│                      │\n│                      │\n╰──────────────────────╯\n\n"), "{t}");
        assert!(t.contains("\naabcbdddddddbaaaaaaaaaaa......\n") && t.contains("\naaaaaaaaaaaaaaaaaaaaaaaa......\n......"), "{t}");
    }

    /// Folded, it is two rows whatever room it was given: the top border with the folded mark
    /// and the title, and the bottom border directly under it, corners joined. The rows below
    /// stay the caller's, and `outer` says two rows were used.
    #[test]
    fn section_folded_is_two_rows_a_closed_loop_with_its_title() {
        let r = Rect::new(0, 0, 24, 4);
        let (t, b) = boxed(24, 4, r, r, &sec("Finding", "", true));
        assert_lines(
            &t,
            &[
                "╭─ ▸ Finding ──────────╮",
                "╰──────────────────────╯",
                "",
                "",
                "",
                "aabcbdddddddbaaaaaaaaaaa",
                "aaaaaaaaaaaaaaaaaaaaaaaa",
                "........................",
                "........................",
                "",
                "a = ring on ground",
                "b = - on ground",
                "c = mark on ground",
                "d = title on ground bold",
            ],
        );
        assert_eq!(b.outer, Rect::new(0, 0, 24, 2), "two rows exactly");
        assert_eq!((b.inner.h, b.head, b.mark), (0, Rect::new(0, 0, 24, 1), Rect::new(3, 0, 1, 1)));
    }

    /// The summary sits at the right end of the top border, a blank either side and one border
    /// cell before the corner, in its own colour; folded or open alike.
    #[test]
    fn section_summary_sits_at_the_right_of_the_top_border() {
        let r = Rect::new(0, 0, 26, 2);
        let (t, _) = boxed(26, 2, r, r, &sec("Finding", "3 items", true));
        assert_lines(
            &t,
            &[
                "╭─ ▸ Finding ── 3 items ─╮",
                "╰────────────────────────╯",
                "",
                "aabcbdddddddbaabeeeeeeebaa",
                "aaaaaaaaaaaaaaaaaaaaaaaaaa",
                "",
                "a = ring on ground",
                "b = - on ground",
                "c = mark on ground",
                "d = title on ground bold",
                "e = summary on ground",
            ],
        );
        assert_eq!(head_row(26, &sec("Finding", "3 items", false)), "╭─ ▾ Finding ── 3 items ─╮");
    }

    /// What the top border gives up as the box narrows, in order: the summary goes, whole (it
    /// shows whole or not at all, open or folded: one cut to `checkout.…` or `src/…` says
    /// nothing, and reads as the name of something else); then the title is cut; under two
    /// cells it goes; then the mark; a box two cells wide is its corners. One border cell stays beside
    /// each corner for as long as anything is set into the border, so the loop reads as closed.
    #[test]
    fn section_head_gives_way_summary_then_title_then_mark() {
        let s = sec("Finding", "3 items of note", true);
        let want = [
            (36, "╭─ ▸ Finding ──── 3 items of note ─╮"),
            (33, "╭─ ▸ Finding ─ 3 items of note ─╮"),
            (32, "╭─ ▸ Finding ──────────────────╮"),
            (26, "╭─ ▸ Finding ────────────╮"),
            (15, "╭─ ▸ Finding ─╮"),
            (14, "╭─ ▸ Findi… ─╮"),
            (10, "╭─ ▸ F… ─╮"),
            (9, "╭─ ▸ ───╮"),
            (8, "╭─ ▸ ──╮"),
            (7, "╭─ ▸ ─╮"),
            (6, "╭────╮"),
            (3, "╭─╮"),
            (2, "╭╮"),
        ];
        for (w, want) in want {
            assert_eq!(width(want), w as usize, "the spec's own row at {w} cells");
            assert_eq!(head_row(w, &s), want, "at {w} cells");
        }
        // open is the same rule
        assert_eq!(head_row(32, &sec("Finding", "3 items of note", false)), "╭─ ▾ Finding ──────────────────╮");
        assert_eq!(head_row(33, &sec("Finding", "3 items of note", false)), "╭─ ▾ Finding ─ 3 items of note ─╮");
        // too narrow for two corners, or for two rows: nothing, and it says so
        let (t, b) = boxed(4, 2, Rect::new(0, 0, 1, 2), Rect::new(0, 0, 4, 2), &s);
        assert_lines(&t, &["", "", "", "....", "...."]);
        assert_eq!(b, Boxed::default());
        let (t, b) = boxed(4, 2, Rect::new(0, 0, 4, 1), Rect::new(0, 0, 4, 2), &sec("x", "", false));
        assert_lines(&t, &["", "", "", "....", "...."]);
        assert_eq!(b, Boxed::default());
        let (_, b) = boxed(4, 2, Rect::new(0, 0, 0, 0), Rect::new(0, 0, 4, 2), &s);
        assert_eq!(b, Boxed::default());
    }

    /// With no title the mark stands alone; with no mark the title starts where the mark
    /// would; with neither the top border is a plain border, and a summary still sits at its
    /// right. A title of wide glyphs is cut on a glyph, never through one, and the border
    /// fills the cell the cut left over.
    #[test]
    fn section_without_a_title_or_a_mark_and_with_wide_glyphs() {
        assert_eq!(head_row(16, &sec("", "", true)), "╭─ ▸ ──────────╮");
        assert_eq!(head_row(16, &Section { marks: None, ..sec("Notes", "", false) }), "╭─ Notes ──────╮");
        assert_eq!(head_row(16, &Section { marks: None, ..sec("", "", false) }), "╭──────────────╮");
        assert_eq!(head_row(16, &Section { marks: None, ..sec("", "4 rows", true) }), "╭───── 4 rows ─╮");
        assert_eq!(head_row(24, &sec("日本語のタイトル", "", false)), "╭─ ▾ 日本語のタイトル ─╮");
        assert_eq!(head_row(16, &sec("日本語のタイトル", "", false)), "╭─ ▾ 日本語… ──╮");
        assert_eq!(head_row(15, &sec("日本語のタイトル", "", false)), "╭─ ▾ 日本語… ─╮");
        let long = "A title that is much longer than its box";
        assert_eq!(head_row(20, &sec(long, "never shown", true)), "╭─ ▸ A title tha… ─╮");
    }

    /// A clip narrower or shorter than the box cuts it; nothing is squeezed to fit the clip.
    #[test]
    fn section_is_cut_by_its_clip() {
        let r = Rect::new(0, 0, 24, 4);
        let (t, b) = boxed(24, 4, r, Rect::new(0, 0, 9, 2), &sec("Finding", "", false));
        assert_lines(
            &t,
            &[
                "╭─ ▾ Find",
                "│",
                "",
                "",
                "",
                "aabcbdddd...............",
                "a.......................",
                "........................",
                "........................",
                "",
                "a = ring on ground",
                "b = - on ground",
                "c = mark on ground",
                "d = title on ground bold",
            ],
        );
        assert_eq!(b.outer, r, "the rectangles are the box's, not the clip's");
    }

    /// `section_row` draws any one row of a box `h` rows tall, for a caller that draws the box
    /// a row at a time (a list whose rows scroll): row 0 the top, the last the bottom, the
    /// sides between. A Flow ring's colour is the one `frame` gives that cell.
    #[test]
    fn section_row_draws_one_row_of_the_box_and_samples_the_ring_as_frame_does() {
        let ring = Ring::Flow { stops: vec![Rgb(255, 0, 0), Rgb(0, 0, 255)], period: 4.0 };
        let m = Motion::off();
        let s = Section { marks: None, ring: &ring, ..sec("", "", false) };
        let (mut by_rows, mut framed) = (Grid::new(6, 4), Grid::new(6, 4));
        let a = framed.area();
        frame(&mut framed.pen(GROUND, a), a, &ring, Corners::Round, 0.0, m);
        for row in 0..4 {
            section_row(&mut by_rows.pen(GROUND, a), 0, row, 6, &s, row as u32, 4, 0.0, m);
        }
        assert_eq!(by_rows.to_text(), "╭────╮\n│    │\n│    │\n╰────╯\n");
        for y in 0..4 {
            for x in 0..6 {
                assert_eq!(by_rows.get(x, y), framed.get(x, y), "({x},{y})");
            }
        }
        // the four corner styles close the folded loop
        let folded = |c: Corners| {
            let mut g = Grid::new(3, 2);
            let a = g.area();
            section(&mut g.pen(GROUND, a), a, &Section { corners: c, marks: None, ..sec("", "", true) }, 0.0, m);
            g.to_text()
        };
        assert_eq!(
            (folded(Corners::Round), folded(Corners::Light), folded(Corners::Heavy), folded(Corners::Double)),
            ("╭─╮\n╰─╯\n".into(), "┌─┐\n└─┘\n".into(), "┏━┓\n┗━┛\n".into(), "╔═╗\n╚═╝\n".into())
        );
    }

    /// The conventions held against a section for any place, size, clip, title and summary: no
    /// panic; no cell outside the clip or outside the rows it says it took is changed; every
    /// cell of its border rows and side columns inside the clip is on the ground; the inside
    /// is untouched; folded, it took two rows.
    #[test]
    fn fuzz_section_stays_in_its_clip_owns_its_borders_and_never_panics() {
        const TEXTS: [&str; 8] =
            ["", "ok", "日本語", "a\u{301}\u{200d}", "👩\u{200d}💻 pair", "a long label that cannot fit", "\u{1F1EF}\u{1F1F5}\tx", "co\u{AD}op"];
        fn below(seed: &mut u64, n: u16) -> u16 {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((*seed >> 33) % n as u64) as u16
        }
        fn at(seed: &mut u64, max: u16) -> u16 {
            if below(seed, 9) == 0 {
                u16::MAX - below(seed, 4)
            } else {
                below(seed, max)
            }
        }
        let ring = Ring::Flow { stops: vec![INK, FILL], period: 3.0 };
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        let mut boxes = 0;
        for case in 0..6000 {
            let mut g = Grid::new(1 + below(&mut s, 30), 1 + below(&mut s, 6));
            let r = Rect::new(at(&mut s, 34), at(&mut s, 6), at(&mut s, 40), at(&mut s, 8));
            let clip = if below(&mut s, 2) == 0 { Rect::new(at(&mut s, 20), below(&mut s, 3), at(&mut s, 30), at(&mut s, 6)) } else { g.area() };
            let look = Section {
                title: TEXTS[below(&mut s, 8) as usize],
                summary: TEXTS[below(&mut s, 8) as usize],
                folded: below(&mut s, 2) == 0,
                marks: [None, Some(FOLD_MARKS), Some(("日", "\u{f054}"))][below(&mut s, 3) as usize],
                ring: &ring,
                corners: [Corners::Round, Corners::Light, Corners::Heavy, Corners::Double][below(&mut s, 4) as usize],
                title_ink: FILL,
                mark_ink: MARK,
                summary_ink: DIM,
            };
            let before = g.clone();
            let drawn = r.w >= 2 && r.h >= 2;
            let h = if look.folded { 2 } else { r.h };
            let b = if below(&mut s, 4) == 0 {
                // a caller that draws the box a row at a time
                let mut pen = g.pen(GROUND, clip);
                for k in 0..h.min(12) {
                    section_row(&mut pen, r.x, r.y.saturating_add(k), r.w, &look, k as u32, h as u32, case as f64, Motion::default());
                }
                Boxed {
                    outer: Rect::new(r.x, r.y, r.w, h),
                    inner: Rect::new(r.x.saturating_add(1), r.y.saturating_add(1), r.w.saturating_sub(2), h.saturating_sub(2)),
                    ..Boxed::default()
                }
            } else {
                let b = section(&mut g.pen(GROUND, clip), r, &look, case as f64, Motion::default());
                if drawn {
                    assert_eq!(b.outer, Rect::new(r.x, r.y, r.w, h), "case {case}: the rows it took");
                    assert_eq!((b.head, b.inner.w, b.inner.h), (Rect::new(r.x, r.y, r.w, 1), r.w - 2, h - 2), "case {case}");
                } else {
                    assert_eq!(b, Boxed::default(), "case {case}: no room, no box");
                }
                b
            };
            let confine = clip.intersect(b.outer);
            for cy in 0..g.h {
                for cx in 0..g.w {
                    let (now, was) = (g.get(cx, cy).unwrap(), before.get(cx, cy).unwrap());
                    let shown = || format!("case {case} ({cx},{cy}) r {r:?} clip {clip:?} {look:?}\n{}", g.to_styled_text(&[]));
                    if !confine.contains(cx, cy) || b.inner.contains(cx, cy) {
                        assert_eq!(now, was, "changed outside its clip or its border: {}", shown());
                    } else if drawn {
                        boxes += 1;
                        assert_eq!(now.style.bg, Some(GROUND), "a border cell not on its ground: {}", shown());
                    }
                }
            }
        }
        assert!(boxes > 5000, "the fuzz drew borders on the grid: {boxes} cells");
    }

    #[test]
    fn status_bar_layout() {
        let c = &LIPGLOSS_STATUS;
        let mut g = Grid::new(40, 1);
        let a = g.area();
        let sb = StatusBar {
            key: "MARGIN",
            key_bg: None,
            text: "plan",
            dim_text: "~/project",
            nuggets: vec![("rev 9".into(), c.nugget_a), ("1 event".into(), c.nugget_b)],
        };
        status_bar(&mut g, a, &sb, c, a);
        // key_fg and nugget_fg are one cream, #fffdf5; the dim text is bar_fg faded into the bar
        let names = [("bar_fg", c.bar_fg), ("bar_bg", c.bar_bg), ("key_bg", c.key_bg), ("nugget_a", c.nugget_a), ("nugget_b", c.nugget_b)];
        assert_lines(
            &g.to_styled_text(&names),
            &[
                " MARGIN  plan ~/project  rev 9  1 event",
                "",
                "aaaaaaaabbbbbbcccccccccbdddddddeeeeeeeee",
                "",
                "a = #fffdf5 on key_bg bold",
                "b = bar_fg on bar_bg",
                "c = #828579 on bar_bg",
                "d = #fffdf5 on nugget_a",
                "e = #fffdf5 on nugget_b",
            ],
        );
    }

    /// What gives way as the row narrows, in the order `status_layout` documents: the dim
    /// text, the text to its floor, the nuggets from the first, the rest of the text, the key.
    #[test]
    fn status_bar_gives_way_in_order_as_it_narrows() {
        let c = &LIPGLOSS_STATUS;
        let sb = StatusBar {
            key: "MARGIN",
            key_bg: None,
            text: "release-plan",
            dim_text: "~/project",
            nuggets: vec![("mouse".into(), c.nugget_a), ("rev 9".into(), c.nugget_a), ("1 event".into(), c.nugget_b)],
        };
        let at = |w: u16| {
            let mut g = Grid::new(w, 1);
            let a = g.area();
            status_bar(&mut g, a, &sb, c, a);
            g.to_text().trim_end_matches('\n').to_string()
        };
        assert_eq!(at(60), " MARGIN  release-plan ~/project       mouse  rev 9  1 event");
        assert_eq!(at(52), " MARGIN  release-plan ~/pro…  mouse  rev 9  1 event", "the dim text is cut");
        assert_eq!(at(48), " MARGIN  release-plan     mouse  rev 9  1 event", "then gone");
        assert_eq!(at(42), " MARGIN  release-…  mouse  rev 9  1 event", "the text is cut, to eight cells at least");
        assert_eq!(at(40), " MARGIN  release-plan    rev 9  1 event", "the first nugget goes, whole, and the text has its room again");
        assert_eq!(at(34), " MARGIN  release…  rev 9  1 event");
        assert_eq!(at(32), " MARGIN  release-plan   1 event", "the second");
        assert_eq!(at(28), " MARGIN  release-…  1 event");
        assert_eq!(at(26), " MARGIN  release-plan", "the last; the dim text does not come back");
        assert_eq!(at(16), " MARGIN  relea…", "the rest of the text");
        assert_eq!(at(10), " MARGIN", "the key alone");
        assert_eq!(at(6), " MAR…", "and the key is cut last, inside its padding");
        // the too-narrow bar as a styled snapshot: the key block, the text, and no nugget over either
        let mut g = Grid::new(18, 1);
        let a = g.area();
        status_bar(&mut g, a, &StatusBar { text: "plan", ..sb }, c, a);
        let names = [("bar_fg", c.bar_fg), ("bar_bg", c.bar_bg), ("key_bg", c.key_bg), ("nugget_a", c.nugget_a), ("nugget_b", c.nugget_b)];
        assert_lines(
            &g.to_styled_text(&names),
            &[" MARGIN  plan", "", "aaaaaaaabbbbbbbbbb", "", "a = #fffdf5 on key_bg bold", "b = bar_fg on bar_bg"],
        );
    }

    /// For any key, text, nuggets and width: the parts fit the row side by side, a nugget is
    /// whole or absent and the kept ones are the last ones, and a part gives way only after
    /// the ones before it in the order did.
    #[test]
    fn fuzz_status_layout_never_overlaps_and_gives_way_in_order() {
        const WORDS: [&str; 7] = ["", "x", "MARGIN", "plan", "a longer board name", "日本語の名前", "👩\u{200d}💻 pair"];
        let mut s = 0x1234_5678_9abc_def0u64;
        let mut below = |n: usize| {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((s >> 33) % n as u64) as usize
        };
        for case in 0..4000 {
            let nuggets: Vec<(String, Rgb)> = (0..below(4)).map(|_| (WORDS[1 + below(6)].to_string(), INK)).collect();
            let sb = StatusBar { key: WORDS[below(7)], key_bg: None, text: WORDS[below(7)], dim_text: WORDS[below(7)], nuggets };
            let w = below(70);
            let l = status_layout(&sb, w);
            let what =
                format!("case {case}: {w} cells, key {:?}, text {:?}, dim {:?}, nuggets {:?}\n{l:?}", sb.key, sb.text, sb.dim_text, sb.nuggets);
            let kept: usize = sb.nuggets[l.first..].iter().map(|(t, _)| segment(t)).sum();
            assert_eq!(l.right, kept, "{what}");
            let (key_w, text_w, dim_w) = (width(&l.key), width(&l.text), width(&l.dim));
            // side by side: the key, a cell, the text, a cell, the dim text, a cell, the nuggets
            let middle = if text_w + dim_w == 0 { 0 } else { 1 + text_w + if dim_w > 0 { 1 + dim_w } else { 0 } + 1 };
            if key_w + kept > 0 || middle > 0 {
                assert!(key_w.min(w) + middle + kept <= w.max(key_w.min(w)), "{what}\nthe parts overlap");
            }
            // the order: a part is cut or gone only when everything before it in the order is
            let (text_cut, dim_gone) = (l.text != sb.text, l.dim.is_empty());
            let floor = width(sb.text).min(STATUS_TEXT_MIN);
            if l.dim != sb.dim_text && !sb.dim_text.is_empty() && !dim_gone {
                assert!(!text_cut, "{what}\nthe dim text is cut while the text is too");
            }
            if text_cut {
                assert!(dim_gone, "{what}\nthe text is cut before the dim text went");
            }
            if l.first > 0 {
                assert!(dim_gone, "{what}\na nugget went before the dim text");
                // with the dropped nugget back, the text's floor would not fit
                let with = key_w + if floor == 0 { 0 } else { floor + 2 } + kept + segment(&sb.nuggets[l.first - 1].0);
                assert!(with > w, "{what}\na nugget went that had room");
            }
            // (a wide glyph cut by `…` can leave the text a cell short of the room it had)
            if (w.saturating_sub(key_w + kept + 2)) < floor {
                assert_eq!(l.first, sb.nuggets.len(), "{what}\nthe text has less than its floor while a nugget stays");
            }
            if !sb.key.is_empty() && l.key != format!(" {} ", sb.key) {
                assert!(text_w == 0 && l.first == sb.nuggets.len(), "{what}\nthe key is cut before the rest went");
            }
        }
    }

    /// A bar with no key has no key block: it drew two cells of the key's colour with nothing
    /// in them. The text starts after one cell of the bar's own ground.
    #[test]
    fn status_bar_without_a_key_has_no_key_block() {
        let c = &LIPGLOSS_STATUS;
        let mut g = Grid::new(24, 1);
        let a = g.area();
        let sb = StatusBar { key: "", key_bg: None, text: "plan", dim_text: "", nuggets: vec![("rev 9".into(), c.nugget_a)] };
        status_bar(&mut g, a, &sb, c, a);
        let names = [("bar_fg", c.bar_fg), ("bar_bg", c.bar_bg), ("key_bg", c.key_bg), ("nugget_a", c.nugget_a)];
        assert_lines(
            &g.to_styled_text(&names),
            &[" plan             rev 9", "", "aaaaaaaaaaaaaaaaabbbbbbb", "", "a = bar_fg on bar_bg", "b = #fffdf5 on nugget_a"],
        );
    }

    /// The spinner steps ten frames a second and wraps; with motion off, or at a time that is
    /// no time, it is its first frame.
    #[test]
    fn spinner_steps_with_time_and_rests_with_motion_off() {
        let m = Motion::default();
        assert_eq!((spinner(0.0, m), spinner(0.15, m), spinner(0.95, m), spinner(1.05, m)), (SPIN[0], SPIN[1], SPIN[9], SPIN[0]));
        assert_eq!((spinner(-3.0, m), spinner(f64::NAN, m)), (SPIN[0], SPIN[0]));
        // still, it is a mark of its own, as large as the marks beside it: one frozen frame of
        // the braille spinner is two or three small dots high in the cell, which read as dirt
        assert_eq!((spinner(0.55, Motion::off()), spinner(7.0, Motion::off())), (SPIN_STILL, SPIN_STILL));
        assert!(!SPIN.contains(&SPIN_STILL));
        for frame in SPIN.into_iter().chain([SPIN_STILL]) {
            assert_eq!(width(frame), 1, "{frame}: a spinner never moves the text after it");
        }
    }

    /// A clock reads mm:ss under an hour and h:mm:ss from one, with a sign for time overdue.
    #[test]
    fn clock_text_reads_as_a_clock() {
        let shown: Vec<String> = [0, 5, 65, 3599, 3600, 3725, 360_000, -5, -3725].into_iter().map(clock_text).collect();
        assert_eq!(shown, ["00:00", "00:05", "01:05", "59:59", "1:00:00", "1:02:05", "100:00:00", "-00:05", "-1:02:05"]);
        assert!(clock_text(i64::MIN).starts_with('-'), "the far end of i64 is a time too");
    }

    /// The conventions every component follows (the crate docs) held against every part, for
    /// any place, size, clip, text and number: no panic, no cell outside the clip changed, the
    /// cells a run owns on its ground, and the x a part returns the x its width puts it at.
    #[test]
    fn fuzz_parts_stay_in_their_clip_own_their_ground_and_never_panic() {
        const TEXTS: [&str; 8] =
            ["", "ok", "日本語", "a\u{301}\u{200d}", "👩\u{200d}💻 pair", "a long label that cannot fit", "\u{1F1EF}\u{1F1F5}\tx", "co\u{AD}op"];
        const NUMBERS: [f32; 7] = [0.0, 0.37, 1.0, -4.0, 1e30, f32::NAN, f32::INFINITY];
        // a linear congruential generator: a failing case reproduces from its number
        fn below(seed: &mut u64, n: u16) -> u16 {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((*seed >> 33) % n as u64) as u16
        }
        // a coordinate or a length: now and then one at the far end of u16
        fn at(seed: &mut u64, max: u16) -> u16 {
            if below(seed, 9) == 0 {
                u16::MAX - below(seed, 4)
            } else {
                below(seed, max)
            }
        }
        let end_of = |x: u16, cells: usize| (x as usize + cells).min(u16::MAX as usize) as u16;
        let (p, m) = (&EVERFOREST, Motion::default());
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        for case in 0..6000 {
            let mut g = Grid::new(1 + below(&mut s, 30), 1 + below(&mut s, 3));
            let (x, y, w) = (at(&mut s, 34), at(&mut s, 3), at(&mut s, 40));
            let clip =
                if below(&mut s, 2) == 0 { Rect::new(at(&mut s, 20), below(&mut s, 2), at(&mut s, 30), at(&mut s, 4).max(1)) } else { g.area() };
            let text = TEXTS[below(&mut s, 8) as usize];
            let number = NUMBERS[below(&mut s, 7) as usize];
            let vals: Vec<f32> = (0..below(&mut s, 12)).map(|_| NUMBERS[below(&mut s, 7) as usize]).collect();
            let before = g.clone();
            // what the part may change (its clip, and its own cells where it has a run of them),
            // and the cells it owns with the ground each must be on afterwards
            let confine;
            let mut owned: Vec<(Rect, Rgb)> = Vec::new();
            let run = |end: u16| Rect::new(x, y, end - x, 1);
            let which = below(&mut s, 9);
            if which == 8 {
                let sb =
                    StatusBar { key: text, key_bg: None, text, dim_text: text, nuggets: vec![(text.to_string(), FILL); below(&mut s, 3) as usize] };
                status_bar(&mut g, Rect::new(x, y, w, at(&mut s, 3)), &sb, &LIPGLOSS_STATUS, clip);
                confine = clip.intersect(Rect::new(x, y, w, 1));
            } else {
                let mut pen = g.pen(GROUND, clip);
                let tw = width(text);
                match which {
                    0 | 1 => {
                        let fill = if which == 0 { FILL } else { INK.mix(GROUND, 0.78) };
                        let end = if which == 0 { pill(&mut pen, x, y, text, Pill { fill, ink: INK }) } else { tag(&mut pen, x, y, text, INK) };
                        assert_eq!(end, end_of(x, tw + 2), "case {case}: a pill's end");
                        confine = clip.intersect(run(end));
                        if end - x == tw as u16 + 2 {
                            owned = vec![
                                (Rect::new(x, y, 1, 1), GROUND),
                                (Rect::new(x + 1, y, tw as u16, 1), fill),
                                (Rect::new(end - 1, y, 1, 1), GROUND),
                            ];
                        }
                    }
                    2 => {
                        let end = token(&mut pen, x, y, text, p, number);
                        assert_eq!(end, end_of(x, tw), "case {case}: token's end");
                        confine = clip.intersect(run(end));
                        // the block while the flash is in its upper part, else the ground
                        let held = (number.min(1.0) - FLASH_BLOCK) / (1.0 - FLASH_BLOCK);
                        let block = GROUND.mix(p.purple, FLASH_DIM + (1.0 - FLASH_DIM) * held);
                        owned = vec![(run(end), if number >= FLASH_BLOCK { block } else { GROUND })];
                    }
                    3 => {
                        let end = help_line(&mut pen, x, y, &[(text, "move"), ("q", text)], p);
                        assert_eq!(end, end_of(x, 2 * tw + 10), "case {case}: help_line's end");
                        confine = clip.intersect(run(end));
                        owned = vec![(run(end), GROUND)];
                    }
                    4 => {
                        progress_bar(&mut pen, x, y, w, number, RAMP);
                        confine = clip.intersect(Rect::new(x, y, w, 1));
                        owned = vec![(Rect::new(x, y, w, 1), GROUND)];
                    }
                    5 => {
                        let end = sparkline(&mut pen, x, y, &vals, RAMP);
                        assert_eq!(end, end_of(x, vals.len()), "case {case}: sparkline's end");
                        confine = clip.intersect(run(end));
                        owned = vec![(run(end), GROUND)];
                    }
                    6 => {
                        rule(&mut pen, x, y, w, &Ring::Plain(INK), number as f64, m);
                        confine = clip.intersect(Rect::new(x, y, w, 1));
                        owned = vec![(Rect::new(x, y, w, 1), GROUND)];
                    }
                    _ => {
                        let r = Rect::new(x, y, w, at(&mut s, 6));
                        frame(&mut pen, r, &Ring::Flow { stops: vec![INK, FILL], period: number }, Corners::Round, number as f64, m);
                        confine = clip.intersect(r);
                    }
                }
            }
            for cy in 0..g.h {
                for cx in 0..g.w {
                    let (now, was) = (g.get(cx, cy).unwrap(), before.get(cx, cy).unwrap());
                    if !confine.contains(cx, cy) {
                        assert_eq!(
                            now,
                            was,
                            "case {case}: part {which} changed ({cx},{cy}), outside its clip or its cells\n{}",
                            g.to_styled_text(&[])
                        );
                    } else if let Some((_, ground)) = owned.iter().find(|(r, _)| r.contains(cx, cy)) {
                        assert_eq!(
                            now.style.bg,
                            Some(*ground),
                            "case {case}: part {which}'s cell ({cx},{cy}) is not on its ground\n{}",
                            g.to_styled_text(&[])
                        );
                    }
                }
            }
        }
    }
}
