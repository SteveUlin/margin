//! Budget meters: how much of a limit is used, where the soft thresholds sit, and when it runs
//! out. One line a meter, and a stack of them shares its columns.
//!
//! ```text
//! tokens  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━   412k / 1M tok  41%  full in 40m · resets in 1h20
//! cost    ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━     $4.20 / $20  21%  resets in 6d
//! ```
//!
//! - **The bar** is a slim line, filled to the half cell on a quiet track. From each soft
//!   threshold on, the track is tinted with the colour the fill takes there, so the zones
//!   ahead show before the fill reaches them. The fill takes the next colour of
//!   [`MeterStyle::steps`] at each threshold it has passed, and [`MeterStyle::over`] at the
//!   limit; under the first threshold it is quiet. The number beside it says the same
//!   without colour.
//! - **The projection** needs a rate (units a second; [`rate_from`] takes it from samples) or a
//!   time to the reset: `full in 40m` at that rate, `resets in 1h20`, both when it would fill
//!   before the reset, `over by 12k` past the limit.
//! - **Segments** split one bar by contributor, in the order given, each in its own colour,
//!   with a legend line under the bar. The thresholds then colour the percentage, not the bar.
//! - **Columns are shared.** [`layout`] measures a group and every meter of it draws with the
//!   same [`Cols`], so labels, bars and numbers line up. As the width shrinks the projection
//!   moves under the bar, then the amounts go, and with no room for a bar a meter is its name
//!   and its percentage: `tokens 41%`. A meter with no limit has no percentage: it keeps its
//!   amount there (`tokens 412k`), and the name is cut before the number is.
//!
//! Nothing here reads a clock: the caller says how long until the reset. It follows the
//! conventions in the crate docs: it fills its rectangle with the ground first, draws nothing
//! outside its clip, and takes anything as input.
//!
//! ```
//! use vellum::meter::{draw_group, Meter, MeterStyle};
//! use vellum::Grid;
//!
//! let tokens = Meter { thresholds: &[800e3], rate: Some(245.0), ..Meter::new("tokens", 412e3, 1e6, "tok") };
//! let mut g = Grid::new(72, 1);
//! let area = g.area();
//! draw_group(&mut g, area, &[tokens], &MeterStyle::default(), vellum::color::EVERFOREST.bg0, area);
//! assert!(g.to_text().trim_end().ends_with("412k / 1M tok  41%  full in 40m"));
//! ```

use crate::color::{Palette, Rgb, EVERFOREST};
use crate::grid::Grid;
use crate::layout::Rect;
use crate::pen::Pen;
use crate::style::Style;
use crate::text::{truncate, width};
use crate::timeline::dur_short;
use crate::widgets::WHO_EXTRA_COLORS;

/// The widest meter drawn, in cells; a wider rectangle is drawn at this width.
pub const MAX_WIDTH: u16 = 1024;
/// The narrowest bar: with fewer cells for it a meter is its name and its percentage.
pub const BAR_MIN: u16 = 8;
/// The widest bar: past it the numbers stay beside the bar and the rest of the row is empty.
pub const BAR_MAX: u16 = 40;
/// The widest label, in cells; a longer one is cut with `…`.
pub const LABEL_MAX: u16 = 16;

/// One contributor's share of a segmented meter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment<'a> {
    pub label: &'a str,
    pub value: f64,
    /// Its colour; None takes the next of [`MeterStyle::series`].
    pub color: Option<Rgb>,
}

/// One budget: what is used of what limit. Build one with [`Meter::new`] and set what differs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Meter<'a> {
    pub label: &'a str,
    pub used: f64,
    /// The budget. Not finite or not above zero: the meter shows the amount alone, with no bar
    /// (or, with segments, a bar of their shares of the whole).
    pub limit: f64,
    /// After the amounts (`tok`, `GB`); a currency sign goes before each (`$`, `€`, `£`).
    pub unit: &'a str,
    /// Soft thresholds, in the unit of `used`, in any order.
    pub thresholds: &'a [f64],
    /// Units used a second, lately.
    pub rate: Option<f64>,
    /// Seconds until the budget resets.
    pub resets_in: Option<f64>,
    /// The bar split by contributor; empty for one fill.
    pub segments: &'a [Segment<'a>],
}

/// Everything the meters read to decide how they look.
#[derive(Clone, Debug, PartialEq)]
pub struct MeterStyle {
    /// The unfilled part of the bar.
    pub track: Rgb,
    /// The fill by thresholds passed: none, one, two…; the last one repeats.
    pub steps: Vec<Rgb>,
    /// The fill at or past the limit.
    pub over: Rgb,
    /// How far the track fades a zone's colour, 0 to 1: from each threshold on, the unfilled
    /// track is tinted with the step the fill takes there, so the zones ahead show.
    pub zone: f32,
    /// The bar's cell and its left half. The defaults are the middle third of a cell (sextants,
    /// which a terminal must draw itself to join); `━` and `╸` are the fallback in any font.
    pub bar: char,
    pub bar_half: char,
    pub label: Rgb,
    /// The amounts.
    pub value: Rgb,
    /// The projection, the legend's amounts.
    pub dim: Rgb,
    /// How far the fill of a meter under its first threshold fades into the track, 0 to 1: a
    /// budget with room to spare is quiet, and the bar gains its full colour as it tightens.
    pub calm: f32,
    /// Segment colours, cycled. No green, yellow, orange or red: those are the steps'.
    pub series: Vec<Rgb>,
    /// The legend's mark before each contributor.
    pub legend_glyph: char,
}

impl MeterStyle {
    /// The default look on palette `p`.
    pub fn new(p: &Palette) -> MeterStyle {
        MeterStyle {
            track: p.bg2,
            steps: vec![p.green, p.yellow, p.orange],
            over: p.red,
            zone: 0.72,
            bar: '\u{1FB0B}',
            bar_half: '\u{1FB03}',
            label: p.fg,
            value: p.grey2,
            dim: p.grey1,
            calm: 0.4,
            series: vec![p.blue, p.purple, WHO_EXTRA_COLORS[0], WHO_EXTRA_COLORS[5], WHO_EXTRA_COLORS[2]]
                .into_iter()
                .map(|c| c.mix(p.bg0, 0.15))
                .collect(),
            legend_glyph: '■',
        }
    }

    fn series_color(&self, i: usize) -> Rgb {
        match self.series.len() {
            0 => self.value,
            n => self.series[i % n],
        }
    }
}

impl Default for MeterStyle {
    fn default() -> Self {
        MeterStyle::new(&EVERFOREST)
    }
}

/// Units a second over the newest `window` seconds of `(time, used)` samples, in any order:
/// the rise from the oldest sample in the window to the newest, over the time between them.
/// None with fewer than two samples there, no time between them, or a total that fell (a
/// reset happened inside the window: there is no one rate to speak of).
pub fn rate_from(samples: &[(f64, f64)], window: f64) -> Option<f64> {
    let ok = |s: &&(f64, f64)| s.0.is_finite() && s.1.is_finite();
    let newest = samples.iter().filter(ok).max_by(|a, b| a.0.total_cmp(&b.0))?;
    let from = if window.is_finite() && window > 0.0 { newest.0 - window } else { f64::NEG_INFINITY };
    let oldest = samples.iter().filter(ok).filter(|s| s.0 >= from).min_by(|a, b| a.0.total_cmp(&b.0))?;
    let (dt, du) = (newest.0 - oldest.0, newest.1 - oldest.1);
    (dt > 0.0 && du >= 0.0).then(|| du / dt)
}

/// An amount in few cells: three significant digits, `k`/`M`/`G`/`T` from ten thousand up.
fn amount(v: f64) -> String {
    if !v.is_finite() {
        return "–".into();
    }
    let a = v.abs();
    let (div, suffix) = if a >= 1e15 {
        return format!("{v:.1e}");
    } else if a >= 1e12 {
        (1e12, "T")
    } else if a >= 1e9 {
        (1e9, "G")
    } else if a >= 1e6 {
        (1e6, "M")
    } else if a >= 1e4 {
        (1e3, "k")
    } else {
        (1.0, "")
    };
    let x = v / div;
    let dec = match x.abs() {
        m if m >= 100.0 => 0,
        m if m >= 10.0 => 1,
        _ => 2,
    };
    let mut s = format!("{x:.dec$}");
    if s.contains('.') {
        let keep = s.trim_end_matches('0').trim_end_matches('.').len();
        s.truncate(keep);
    }
    if s == "-0" {
        s = "0".into();
    }
    s.push_str(suffix);
    s
}

/// Does this unit go before the number?
fn leads(unit: &str) -> bool {
    matches!(unit, "$" | "€" | "£" | "¥")
}

/// An amount with its unit: `$4.20`, `412k`. A trailing unit is written once, by the caller.
fn money(v: f64, unit: &str) -> String {
    if leads(unit) {
        // money keeps its cents below ten thousand
        if v.is_finite() && v.abs() < 1e4 && v.fract() != 0.0 {
            return format!("{unit}{v:.2}");
        }
        return format!("{unit}{}", amount(v));
    }
    amount(v)
}

impl<'a> Meter<'a> {
    /// A meter with no thresholds, no projection and one fill.
    pub fn new(label: &'a str, used: f64, limit: f64, unit: &'a str) -> Meter<'a> {
        Meter { label, used, limit, unit, thresholds: &[], rate: None, resets_in: None, segments: &[] }
    }

    fn has_limit(&self) -> bool {
        self.limit.is_finite() && self.limit > 0.0
    }

    /// The share of the limit used, unclamped; None without a limit or an amount.
    pub fn frac(&self) -> Option<f64> {
        (self.has_limit() && self.used.is_finite()).then(|| self.used / self.limit)
    }

    /// At or past the limit.
    pub fn over(&self) -> bool {
        self.frac().map(|f| f >= 1.0).unwrap_or(false)
    }

    /// How many soft thresholds the amount has reached.
    pub fn level(&self) -> usize {
        self.thresholds.iter().filter(|t| t.is_finite() && self.used >= **t).count()
    }

    /// The colour of the state `ahead` steps on: a step by thresholds passed, or the over colour.
    fn step_color(&self, st: &MeterStyle, ahead: usize) -> Rgb {
        if self.over() {
            return st.over;
        }
        match st.steps.len() {
            0 => st.value,
            n => st.steps[(self.level() + ahead).min(n - 1)],
        }
    }

    fn state_color(&self, st: &MeterStyle) -> Rgb {
        self.step_color(st, 0)
    }

    /// The bar's fill: the state's colour, faded while no threshold is reached.
    fn fill_color(&self, st: &MeterStyle) -> Rgb {
        let c = self.state_color(st);
        if self.level() == 0 && !self.over() {
            c.mix(st.track, st.calm.clamp(0.0, 1.0))
        } else {
            c
        }
    }

    /// `412k / 1M tok`, `$4.20 / $20`, or the amount alone without a limit.
    fn value_text(&self) -> String {
        let tail = if self.unit.is_empty() || leads(self.unit) { String::new() } else { format!(" {}", self.unit) };
        if self.has_limit() {
            format!("{} / {}{tail}", money(self.used, self.unit), money(self.limit, self.unit))
        } else {
            format!("{}{tail}", money(self.used, self.unit))
        }
    }

    /// The one number a meter keeps when its group drops the amounts: its percentage, or with
    /// no limit to take a share of, the amount itself, without its unit.
    fn number_text(&self) -> String {
        match self.pct_text() {
            pct if pct.is_empty() => money(self.used, self.unit),
            pct => pct,
        }
    }

    /// That number's colour: the state's, or the amounts' grey where there is no limit and no
    /// threshold is reached (an amount in the first step's green would claim a share is fine).
    fn number_color(&self, st: &MeterStyle) -> Rgb {
        if self.has_limit() || self.level() > 0 {
            self.state_color(st)
        } else {
            st.value
        }
    }

    fn pct_text(&self) -> String {
        match self.frac() {
            Some(f) => format!("{}%", (f * 100.0).round().clamp(0.0, 999.0) as u32),
            None => String::new(),
        }
    }

    /// Seconds until the limit at the current rate; None when it is not being approached.
    fn full_in(&self) -> Option<f64> {
        let rate = self.rate.filter(|r| r.is_finite() && *r > 0.0)?;
        let left = self.limit - self.used;
        (self.has_limit() && self.used.is_finite() && left > 0.0).then(|| left / rate)
    }

    /// The projection as (text, urgent) pieces: `full in 40m` (urgent when it comes before the
    /// reset), `resets in 1h20`, `over by 12k`. Empty with nothing to project from.
    pub fn projection(&self) -> Vec<(String, bool)> {
        let reset = self.resets_in.filter(|r| r.is_finite() && *r >= 0.0);
        let resets = reset.map(|r| (format!("resets in {}", dur_short(r)), false));
        let mut out = Vec::new();
        if self.over() {
            let unit = if self.unit.is_empty() || leads(self.unit) { String::new() } else { format!(" {}", self.unit) };
            out.push((format!("over by {}{unit}", money(self.used - self.limit, self.unit)), true));
        } else if let Some(t) = self.full_in() {
            match reset {
                // it resets first: the limit is not in reach
                Some(r) if r <= t => {}
                Some(_) => out.push((format!("full in {}", dur_short(t)), true)),
                None => out.push((format!("full in {}", dur_short(t)), false)),
            }
        }
        out.extend(resets);
        out
    }

    fn projection_width(&self) -> u16 {
        let p = self.projection();
        (p.iter().map(|(t, _)| width(t)).sum::<usize>() + 3 * p.len().saturating_sub(1)).min(u16::MAX as usize) as u16
    }

    /// Its projection goes on a row under the bar: the group has no room for one beside the
    /// numbers, and at least this one's first part fits the row.
    fn tail_under(&self, cols: &Cols) -> bool {
        cols.tail_below && self.projection().first().is_some_and(|(t, _)| width(t) <= cols.tail as usize)
    }

    /// The rows this meter takes in a group laid out as `cols`.
    pub fn rows(&self, cols: &Cols) -> u16 {
        if cols.narrow {
            return 1;
        }
        1 + (!self.segments.is_empty()) as u16 + self.tail_under(cols) as u16
    }

    /// Draw into `r`, on `ground`, inside `clip`, in the columns of its group. Returns the rows
    /// used (at most `r.h`).
    pub fn draw(&self, g: &mut Grid, r: Rect, cols: &Cols, st: &MeterStyle, ground: Rgb, clip: Rect) -> u16 {
        let r = Rect::new(r.x, r.y, r.w.min(MAX_WIDTH), r.h);
        let clip = clip.intersect(r);
        g.fill(clip, Style::default().on(ground));
        if r.is_empty() {
            return 0;
        }
        let on = |c: Rgb| Style::fg(c).on(ground);
        let state = self.number_color(st);
        // where the group has dropped the amounts, a meter with no limit shows its amount in
        // the percentages' column: it is the only number it has
        let pct = if cols.value == 0 { self.number_text() } else { self.pct_text() };
        if cols.narrow {
            // the name and the number. The name gives way first; a row narrower than the
            // number cuts it with its mark, never to the digits of another number
            let num = truncate(&pct, r.w as usize);
            let nw = width(&num);
            let name = truncate(self.label, (r.w as usize).saturating_sub(nw + 1));
            g.put_clipped(r.x, r.y, &name, on(st.label), clip);
            g.put_clipped(r.right().saturating_sub(nw as u16), r.y, &num, on(state).bold_if(self.over()), clip);
            return 1;
        }
        g.put_clipped(r.x, r.y, &truncate(self.label, cols.label as usize), on(st.label), clip);
        let bx = r.x.saturating_add(cols.label).saturating_add((cols.label > 0) as u16);
        self.bar(&mut g.pen(ground, clip), bx, r.y, cols.bar, st);
        let mut x = bx.saturating_add(cols.bar).saturating_add(2);
        if cols.value > 0 {
            // amounts right-aligned in their column, so the slashes of a stack need not line up
            // but the percentages do
            let v = self.value_text();
            g.put_clipped(x.saturating_add(cols.value.saturating_sub(width(&v) as u16)), r.y, &v, on(st.value), clip);
            x = x.saturating_add(cols.value).saturating_add(2);
        }
        g.put_clipped(x.saturating_add(cols.pct.saturating_sub(width(&pct) as u16)), r.y, &pct, on(state).bold_if(self.over()), clip);
        x = x.saturating_add(cols.pct).saturating_add(2);
        // the parts of the projection that fit in `room` cells, the nearest event first
        let tail = |g: &mut Grid, mut x: u16, y: u16, room: u16| {
            let end = x.saturating_add(room) as usize;
            for (i, (text, urgent)) in self.projection().iter().enumerate() {
                if x as usize + width(text) + if i > 0 { 3 } else { 0 } > end {
                    break;
                }
                if i > 0 {
                    x = g.put_clipped(x, y, " · ", on(st.dim), clip);
                }
                // a limit that comes before the reset is a warning: the next step's colour
                let c = if *urgent {
                    self.step_color(st, 1)
                } else if text.starts_with("full") {
                    st.value
                } else {
                    st.dim
                };
                x = g.put_clipped(x, y, text, on(c), clip);
            }
        };
        let mut rows = 1u16;
        if !cols.tail_below && cols.tail > 0 {
            tail(g, x, r.y, cols.tail);
        }
        if !self.segments.is_empty() && rows < r.h {
            self.legend(&mut g.pen(ground, clip), bx, r.y.saturating_add(rows), r.right().saturating_sub(bx), st);
            rows += 1;
        }
        if self.tail_under(cols) && rows < r.h {
            tail(g, bx, r.y.saturating_add(rows), cols.tail);
            rows += 1;
        }
        rows
    }

    /// The bar: `w` cells of a slim line, filled to the half cell, the track tinted from each
    /// threshold on.
    fn bar(&self, pen: &mut Pen, x: u16, y: u16, w: u16, st: &MeterStyle) {
        let (g, ground, clip) = (&mut *pen.g, pen.ground, pen.clip);
        let cells = w as usize;
        // without a limit there is nothing to fill toward: a segmented bar is then the shares
        // of the whole, and a plain one is not drawn
        let parts: f64 = self.segments.iter().map(|s| s.value).filter(|v| v.is_finite() && *v > 0.0).sum();
        let (limit, used) = match (self.has_limit(), parts > 0.0 && parts.is_finite()) {
            (true, _) => (self.limit, self.used),
            (false, true) => (parts, parts),
            (false, false) => return,
        };
        let share = |v: f64| -> f64 {
            match v.is_finite() {
                true => (v / limit).clamp(0.0, 1.0),
                false => 0.0,
            }
        };
        // the fill in half cells; any amount above nothing shows
        let halves = ((share(used) * (cells * 2) as f64).round() as usize).max((share(used) > 0.0) as usize);
        // the cell each threshold starts at: the track from there on is that step's zone
        let mut zones: Vec<usize> = self
            .thresholds
            .iter()
            .filter(|t| t.is_finite() && **t > 0.0 && self.has_limit() && **t < self.limit)
            .map(|t| ((share(*t) * cells as f64).round() as usize).min(cells.saturating_sub(1)))
            .collect();
        zones.sort_unstable();
        let track = |c: usize| -> Rgb {
            let k = zones.iter().filter(|z| **z <= c).count();
            match (k, st.steps.len()) {
                (0, _) | (_, 0) => st.track,
                (k, n) => st.steps[k.min(n - 1)].mix(st.track, st.zone.clamp(0.0, 1.0)),
            }
        };
        // a segmented fill takes the colour of the contributor under the middle of each cell
        let fill = |c: usize, half: bool| -> Rgb {
            if self.segments.is_empty() || self.over() {
                return self.fill_color(st);
            }
            let at = (c as f64 + if half { 0.25 } else { 0.5 }) / cells as f64 * limit;
            let (mut sum, mut last) = (0.0, None);
            for (i, s) in self.segments.iter().enumerate().filter(|(_, s)| s.value.is_finite() && s.value > 0.0) {
                sum += s.value;
                last = Some(s.color.unwrap_or_else(|| st.series_color(i)));
                if at < sum {
                    break;
                }
            }
            last.unwrap_or_else(|| self.fill_color(st))
        };
        let mut buf = [0u8; 4];
        let glyph = |c: char, fallback: char| if width(c.encode_utf8(&mut [0u8; 4])) == 1 { c } else { fallback };
        let (whole, half) = (glyph(st.bar, '━'), glyph(st.bar_half, '╸'));
        for c in 0..cells {
            let (ch, color) = if c * 2 + 2 <= halves {
                (whole, fill(c, false))
            } else if c * 2 + 1 == halves {
                (half, fill(c, true))
            } else {
                (whole, track(c))
            };
            g.put_clipped(x.saturating_add(c as u16), y, ch.encode_utf8(&mut buf), Style::fg(color).on(ground), clip);
        }
    }

    /// The legend under a segmented bar: a mark, a name and an amount each, as many as fit,
    /// then a count of the rest. Where not even the first fits with its amount, names alone.
    fn legend(&self, pen: &mut Pen, x: u16, y: u16, w: u16, st: &MeterStyle) {
        let (g, ground, clip) = (&mut *pen.g, pen.ground, pen.clip);
        let mut buf = [0u8; 4];
        let mark = if width(st.legend_glyph.encode_utf8(&mut buf)) == 1 { st.legend_glyph } else { '■' };
        let entries: Vec<(usize, &Segment)> = self.segments.iter().enumerate().filter(|(_, s)| s.value.is_finite() && s.value > 0.0).collect();
        let end = x.saturating_add(w) as usize;
        // the cells an entry takes, and the count of the others after it when it is not the last
        let need = |s: &Segment, amounts: bool| 2 + width(s.label) + if amounts { 1 + width(&money(s.value, self.unit)) } else { 0 };
        let after = |rest: usize| if rest > 0 { 2 + format!("+{rest}").len() } else { 0 };
        let Some((_, first)) = entries.first() else { return };
        let amounts = x as usize + need(first, true) + after(entries.len() - 1) <= end;
        let mut cx = x;
        for (k, (i, s)) in entries.iter().enumerate() {
            let rest = entries.len() - k - 1;
            if cx as usize + need(s, amounts) + after(rest) > end {
                let more = format!("+{}", rest + 1);
                if cx as usize + more.len() <= end {
                    g.put_clipped(cx, y, &more, Style::fg(st.dim).on(ground), clip);
                }
                return;
            }
            // (a no-break space after the mark: a terminal may enlarge a symbol into a blank)
            g.put_clipped(cx, y, mark.encode_utf8(&mut buf), Style::fg(s.color.unwrap_or_else(|| st.series_color(*i))).on(ground), clip);
            g.put_clipped(cx.saturating_add(1), y, "\u{a0}", Style::default().on(ground), clip);
            cx = g.put_clipped(cx.saturating_add(2), y, s.label, Style::fg(st.value).on(ground), clip);
            if amounts {
                cx = g.put_clipped(cx.saturating_add(1), y, &money(s.value, self.unit), Style::fg(st.dim).on(ground), clip);
            }
            cx = cx.saturating_add(2);
        }
    }
}

/// The columns a group of meters shares at one width.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Cols {
    pub label: u16,
    pub bar: u16,
    /// The amounts' column; 0 when they are dropped.
    pub value: u16,
    pub pct: u16,
    /// The projection's column: the widest one's width beside the numbers, the room from the
    /// bar's start to the edge when it goes under the bar; 0 when no meter has one.
    pub tail: u16,
    /// Each projection that fits goes on a row of its own under its bar.
    pub tail_below: bool,
    /// No room for a bar: each meter is its name and its percentage.
    pub narrow: bool,
}

/// Lay a group of meters out in `width` cells: the label column, the bar, the amounts, the
/// percentage, the projection. What does not fit goes in this order: the projection moves
/// under the bar, the amounts go (a meter with no limit keeps its amount, without the unit, in
/// the percentages' column), and last the bar.
pub fn layout(meters: &[Meter], width: u16) -> Cols {
    let w = width.min(MAX_WIDTH);
    let max = |f: &dyn Fn(&Meter) -> usize| meters.iter().map(f).max().unwrap_or(0).min(u16::MAX as usize) as u16;
    let label = max(&|m| crate::text::width(m.label)).min(LABEL_MAX).min((w / 3).max(4));
    let value = max(&|m| crate::text::width(&m.value_text()));
    let pct = max(&|m| crate::text::width(&m.pct_text()));
    // the number column once the amounts are dropped: a percentage, or the amount of a meter
    // with no limit
    let number = max(&|m| crate::text::width(&m.number_text()));
    let tail = max(&|m| m.projection_width() as usize);
    let lead = label + (label > 0) as u16;
    // what is left for the bar beside these columns, each two cells from its neighbour
    let room = |cols: &[u16]| -> u16 { w.saturating_sub(lead).saturating_sub(cols.iter().filter(|c| **c > 0).map(|c| c + 2).sum()) };
    let fits = |bar: u16| bar >= BAR_MIN;
    // under the bar a projection has the row from the bar's start on
    let under = if tail > 0 { w.saturating_sub(lead) } else { 0 };
    if fits(room(&[value, pct, tail])) {
        return Cols { label, bar: room(&[value, pct, tail]).min(BAR_MAX), value, pct, tail, tail_below: false, narrow: false };
    }
    if fits(room(&[value, pct])) {
        return Cols { label, bar: room(&[value, pct]).min(BAR_MAX), value, pct, tail: under, tail_below: under > 0, narrow: false };
    }
    if fits(room(&[number])) {
        return Cols { label, bar: room(&[number]).min(BAR_MAX), value: 0, pct: number, tail: under, tail_below: under > 0, narrow: false };
    }
    Cols { label, pct: number, narrow: true, ..Cols::default() }
}

/// The rows a group takes at `width`.
pub fn group_rows(meters: &[Meter], width: u16) -> u16 {
    let cols = layout(meters, width);
    meters.iter().map(|m| m.rows(&cols) as u32).sum::<u32>().min(u16::MAX as u32) as u16
}

/// Draw a stack of meters in shared columns. Returns the rows used (at most `r.h`).
pub fn draw_group(g: &mut Grid, r: Rect, meters: &[Meter], st: &MeterStyle, ground: Rgb, clip: Rect) -> u16 {
    let clip = clip.intersect(r);
    g.fill(clip, Style::default().on(ground));
    let cols = layout(meters, r.w);
    let mut y = 0u16;
    for m in meters {
        if y >= r.h {
            break;
        }
        y += m.draw(g, Rect::new(r.x, r.y.saturating_add(y), r.w, r.h - y), &cols, st, ground, clip);
    }
    y
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::EVERFOREST as P;
    use crate::grid::assert_lines;

    fn st() -> MeterStyle {
        MeterStyle::new(&P)
    }

    const AGENTS: [Segment; 4] = [
        Segment { label: "lead", value: 212e3, color: None },
        Segment { label: "researcher", value: 141e3, color: None },
        Segment { label: "builder", value: 96e3, color: None },
        Segment { label: "tester", value: 58e3, color: None },
    ];

    /// A session's budgets: tokens split by agent with a rate and a reset, a context window, a
    /// cost past its soft threshold, and hours over their limit.
    fn meters() -> [Meter<'static>; 4] {
        [
            Meter {
                thresholds: &[750e3, 900e3],
                rate: Some(180.0),
                resets_in: Some(4800.0),
                segments: &AGENTS,
                ..Meter::new("tokens", 507e3, 1e6, "tok")
            },
            Meter { thresholds: &[160e3], ..Meter::new("context", 91e3, 200e3, "tok") },
            Meter { thresholds: &[15.0], rate: Some(0.004), ..Meter::new("cost", 16.4, 20.0, "$") },
            Meter { thresholds: &[40.0], resets_in: Some(6.0 * 86400.0), ..Meter::new("weekly", 52.5, 50.0, "h") },
        ]
    }

    fn draw(meters: &[Meter], w: u16) -> Grid {
        let mut g = Grid::new(w, group_rows(meters, w));
        let area = g.area();
        let rows = draw_group(&mut g, area, meters, &st(), P.bg0, area);
        assert_eq!(rows, g.h, "a group takes the rows it asks for");
        g
    }

    fn names() -> Vec<(&'static str, Rgb)> {
        let s = st();
        vec![
            ("ground", P.bg0),
            ("track", s.track),
            ("quiet green", s.steps[0].mix(s.track, s.calm)),
            ("yellow zone", s.steps[1].mix(s.track, s.zone)),
            ("orange zone", s.steps[2].mix(s.track, s.zone)),
            ("series 1", s.series[0]),
            ("series 2", s.series[1]),
            ("series 3", s.series[2]),
            ("series 4", s.series[3]),
            ("green", P.green),
            ("yellow", P.yellow),
            ("orange", P.orange),
            ("red", P.red),
            ("fg", P.fg),
            ("grey1", P.grey1),
            ("grey2", P.grey2),
        ]
    }

    /// Wide: one row a meter with the projection at its end (and a legend row under a segmented
    /// bar); labels, bars, amounts and percentages each share a column.
    #[test]
    fn wide_a_group_lines_up_its_bars_amounts_and_percentages() {
        let got = draw(&meters(), 86).to_styled_text(&names());
        assert_lines(
            &got,
            &[
                "tokens  🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋   507k / 1M tok   51%  full in 45m · resets in 1h20",
                "        ■\u{a0}lead 212k  ■\u{a0}researcher 141k  ■\u{a0}builder 96k  ■\u{a0}tester 58k",
                "context 🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋  91k / 200k tok   46%",
                "cost    🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬃🬋🬋🬋🬋    $16.40 / $20   82%  full in 15m",
                "weekly  🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋     52.5 / 50 h  105%  over by 2.5 h · resets in 6d",
                "",
                "aaaaaabbccccccdddeeefggggggghhhiiibbbjjjjjjjjjjjjjbbbkkkbblllllllllllmmmmmmmmmmmmmmmmm",
                "bbbbbbbbcbjjjjbmmmmbbdbjjjjjjjjjjbmmmmbbebjjjjjjjbmmmbbfbjjjjjjbmmmbbbbbbbbbbbbbbbbbbb",
                "aaaaaaabnnnnnnnnnnnnggggggggghhhhhbbjjjjjjjjjjjjjjbbbkkkbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "aaaabbbbllllllllllllllllllllllhhhhbbbbjjjjjjjjjjjjbbblllbbjjjjjjjjjjjbbbbbbbbbbbbbbbbb",
                "aaaaaabboooooooooooooooooooooooooobbbbbjjjjjjjjjjjbbppppbbooooooooooooommmmmmmmmmmmmmm",
                "",
                "a = fg on ground",
                "b = - on ground",
                "c = series 1 on ground",
                "d = series 2 on ground",
                "e = series 3 on ground",
                "f = series 4 on ground",
                "g = track on ground",
                "h = yellow zone on ground",
                "i = orange zone on ground",
                "j = grey2 on ground",
                "k = green on ground",
                "l = yellow on ground",
                "m = grey1 on ground",
                "n = quiet green on ground",
                "o = red on ground",
                "p = red on ground bold",
            ],
        );
    }

    /// A side pane's width: the projection has no room beside the numbers and goes under the bar.
    #[test]
    fn at_a_pane_width_the_projection_goes_under_the_bar() {
        let m = meters();
        let cols = layout(&m, 46);
        assert!(cols.tail_below && cols.value > 0 && !cols.narrow, "{cols:?}");
        let got = draw(&m, 46).to_styled_text(&names());
        assert_lines(
            &got,
            &[
                "tokens  🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋   507k / 1M tok   51%",
                "        ■\u{a0}lead 212k  ■\u{a0}researcher 141k  +2",
                "        full in 45m · resets in 1h20",
                "context 🬋🬋🬋🬋🬋🬋🬋🬃🬋🬋🬋🬋🬋🬋🬋🬋  91k / 200k tok   46%",
                "cost    🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋    $16.40 / $20   82%",
                "        full in 15m",
                "weekly  🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋     52.5 / 50 h  105%",
                "        over by 2.5 h · resets in 6d",
                "",
                "aaaaaabbcccdddefgggghhiibbbjjjjjjjjjjjjjbbbkkk",
                "bbbbbbbbcbjjjjbllllbbdbjjjjjjjjjjbllllbbllbbbb",
                "bbbbbbbbmmmmmmmmmmmlllllllllllllllllbbbbbbbbbb",
                "aaaaaaabnnnnnnnnggggghhhbbjjjjjjjjjjjjjjbbbkkk",
                "aaaabbbbmmmmmmmmmmmmmhhhbbbbjjjjjjjjjjjjbbbmmm",
                "bbbbbbbbjjjjjjjjjjjbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "aaaaaabboooooooooooooooobbbbbjjjjjjjjjjjbbpppp",
                "bbbbbbbbooooooooooooolllllllllllllllbbbbbbbbbb",
                "",
                "a = fg on ground",
                "b = - on ground",
                "c = series 1 on ground",
                "d = series 2 on ground",
                "e = series 3 on ground",
                "f = series 4 on ground",
                "g = track on ground",
                "h = yellow zone on ground",
                "i = orange zone on ground",
                "j = grey2 on ground",
                "k = green on ground",
                "l = grey1 on ground",
                "m = yellow on ground",
                "n = quiet green on ground",
                "o = red on ground",
                "p = red on ground bold",
            ],
        );
    }

    /// Narrower, the amounts go and the bar stays; with no room for a bar a meter is its name
    /// and its percentage, in the colour of its state.
    #[test]
    fn narrower_the_amounts_go_and_too_narrow_a_meter_is_its_name_and_percentage() {
        let m = meters();
        let cols = layout(&m, 28);
        assert!(cols.value == 0 && cols.bar >= BAR_MIN && !cols.narrow, "{cols:?}");
        assert!(
            m[0].tail_under(&cols) && m[2].tail_under(&cols) && m[3].tail_under(&cols),
            "what fits of a projection stays under its bar, the nearest event first"
        );
        let got = draw(&m, 28).to_text();
        let narrow = draw(&m, 16).to_styled_text(&names());
        assert_lines(
            &got,
            &[
                "tokens  🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋   51%",
                "        ■\u{a0}lead 212k  +3",
                "        full in 45m",
                "context 🬋🬋🬋🬋🬋🬋🬃🬋🬋🬋🬋🬋🬋🬋   46%",
                "cost    🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬃🬋🬋   82%",
                "        full in 15m",
                "weekly  🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋🬋  105%",
                "        over by 2.5 h",
            ],
        );
        assert!(layout(&m, 16).narrow);
        assert_lines(
            &narrow,
            &[
                "tokens       51%",
                "context      46%",
                "cost         82%",
                "weekly      105%",
                "",
                "aaaaaabbbbbbbccc",
                "aaaaaaabbbbbbccc",
                "aaaabbbbbbbbbddd",
                "aaaaaabbbbbbeeee",
                "",
                "a = fg on ground",
                "b = - on ground",
                "c = green on ground",
                "d = yellow on ground",
                "e = red on ground bold",
            ],
        );
    }

    /// A meter with no limit has one number, its amount, and it outlives the name's letters,
    /// the unit and the bar's room: where a group drops its amounts the amount stands in the
    /// percentages' column, and too narrow for a bar it is the name and the amount (2026-12-16:
    /// at 14 cells the gallery's picture was `tok…` and nothing else).
    #[test]
    fn a_meter_with_no_limit_keeps_its_amount_at_every_width() {
        let plain = Meter::new("tokens", 412e3, 0.0, "tok");
        assert_lines(
            &draw(&[plain], 14).to_styled_text(&names()),
            &["tokens    412k", "", "aaaaaabbbbcccc", "", "a = fg on ground", "b = - on ground", "c = grey2 on ground"],
        );
        let text = |m: &[Meter], w: u16| draw(m, w).to_text().lines().map(|l| l.trim_end().to_string()).collect::<Vec<_>>();
        // what gives way, in order: the unit, the name's letters, the name
        assert_eq!(text(&[plain], 25), ["tokens           412k tok"]);
        assert_eq!(text(&[plain], 24), ["tokens              412k"]);
        assert_eq!(text(&[plain], 15), ["tokens     412k"]);
        assert_eq!(text(&[plain], 11), ["tokens 412k"]);
        assert_eq!(text(&[plain], 10), ["toke… 412k"]);
        assert_eq!(text(&[plain], 6), ["… 412k"]);
        assert_eq!(text(&[plain], 4), ["412k"]);
        // narrower than the number: it is cut with its mark, never to another number
        assert_eq!(text(&[plain], 3), ["41…"]);
        // in a group that has dropped its amounts, it stands where the others' percentages do
        let context = Meter::new("context", 91e3, 200e3, "tok");
        let cols = layout(&[plain, context], 24);
        assert!(cols.value == 0 && !cols.narrow, "{cols:?}");
        assert_eq!(text(&[plain, context], 24), ["tokens              412k", "context 🬋🬋🬋🬋🬃🬋🬋🬋🬋🬋   46%"]);
        // and a threshold it has passed still colours it
        let warned = Meter { thresholds: &[400e3], ..plain };
        assert_eq!(draw(&[warned], 14).get(13, 0).unwrap().style.fg, Some(P.yellow));
    }

    /// The narrowest width at which `m` alone has a bar of `bar` cells.
    fn width_for(m: Meter, bar: u16) -> u16 {
        (1..200).find(|w| layout(&[m], *w).bar == bar).expect("a width with that bar")
    }

    /// `m` alone, drawn at the width that gives it a bar of 20 cells: the grid and the bar's column.
    fn alone(m: Meter) -> (Grid, u16) {
        let w = width_for(m, 20);
        let cols = layout(&[m], w);
        (draw(&[m], w), cols.label + (cols.label > 0) as u16)
    }

    /// The colours of a 20-cell bar, cell by cell.
    fn bar_colors(m: Meter) -> Vec<Rgb> {
        let (g, x0) = alone(m);
        (x0..x0 + 20).map(|x| g.get(x, 0).unwrap().style.fg.unwrap()).collect()
    }

    /// The glyphs of a 20-cell bar.
    fn bar_text(m: Meter) -> String {
        let (g, x0) = alone(m);
        g.to_text().lines().next().unwrap().chars().skip(x0 as usize).take(20).collect()
    }

    /// The fill is quiet under the first threshold and takes a step's colour at each one it
    /// reaches, and red at the limit; the unfilled track is tinted from each threshold on.
    #[test]
    fn the_fill_steps_its_colour_at_each_threshold_and_the_track_shows_the_zones_ahead() {
        let s = st();
        let at = |used: f64| Meter { thresholds: &[60.0, 80.0], ..Meter::new("m", used, 100.0, "") };
        let quiet = s.steps[0].mix(s.track, s.calm);
        let zones = (s.steps[1].mix(s.track, s.zone), s.steps[2].mix(s.track, s.zone));
        // 20 cells of bar: 5 cells a quarter
        let half = bar_colors(at(50.0));
        assert_eq!(&half[..10], vec![quiet; 10].as_slice(), "under the first threshold the fill is quiet");
        assert_eq!(
            (half[10], half[11], half[12], half[15], half[16], half[19]),
            (s.track, s.track, zones.0, zones.0, zones.1, zones.1),
            "the track from 60 and from 80 on"
        );
        let warm = bar_colors(at(70.0));
        assert_eq!((warm[0], warm[13], warm[14], warm[16]), (s.steps[1], s.steps[1], zones.0, zones.1), "past one threshold: the second step");
        let hot = bar_colors(at(90.0));
        assert_eq!((hot[0], hot[17], hot[18]), (s.steps[2], s.steps[2], zones.1));
        for used in [100.0, 250.0] {
            assert_eq!(bar_colors(at(used)), vec![s.over; 20], "at the limit and past it the whole bar is red ({used})");
        }
        // the percentage takes the same colour, and is bold once over
        let pct = |used: f64| {
            let (g, _) = alone(at(used));
            let x = (0..g.w).rev().find(|x| g.get(*x, 0).unwrap().sym.as_str(&mut [0u8; 4]) == "%").unwrap();
            let c = g.get(x, 0).unwrap().style;
            (c.fg.unwrap(), c.bold)
        };
        assert_eq!((pct(50.0), pct(70.0), pct(90.0), pct(120.0)), ((s.steps[0], false), (s.steps[1], false), (s.steps[2], false), (s.over, true)));
        assert_eq!((at(50.0).level(), at(60.0).level(), at(80.0).level(), at(120.0).over()), (0, 1, 2, true));
    }

    /// The fill ends on a half cell, and any amount above nothing shows.
    #[test]
    fn the_fill_ends_on_a_half_cell_and_a_trace_still_shows() {
        let s = st();
        let bar = |used: f64| bar_text(Meter::new("m", used, 100.0, ""));
        let (whole, half) = (s.bar.to_string(), s.bar_half.to_string());
        assert_eq!(bar(50.0), whole.repeat(20), "fill and track are the same glyph, in two colours");
        assert_eq!(bar(52.5), format!("{}{half}{}", whole.repeat(10), whole.repeat(9)), "10½ cells");
        assert_eq!(bar(0.01), format!("{half}{}", whole.repeat(19)), "a trace is half a cell");
        let colors = bar_colors(Meter::new("m", 0.0, 100.0, ""));
        assert_eq!(colors, vec![s.track; 20], "nothing used: all track");
        // glyphs a terminal would draw two cells wide fall back to the line
        let mut odd = st();
        (odd.bar, odd.bar_half) = ('汉', '🙂');
        let m = Meter::new("m", 52.5, 100.0, "");
        let mut g = Grid::new(width_for(m, 20), 1);
        let area = g.area();
        draw_group(&mut g, area, &[m], &odd, P.bg0, area);
        assert_eq!(g.to_text().chars().skip(2).take(20).collect::<String>(), format!("{}╸{}", "━".repeat(10), "━".repeat(9)));
    }

    /// What is ahead, from a rate and a time to the reset.
    #[test]
    fn the_projection_says_when_it_fills_and_when_it_resets() {
        let m = |used: f64, rate: Option<f64>, resets_in: Option<f64>| Meter { rate, resets_in, ..Meter::new("m", used, 1000.0, "tok") };
        let say = |m: Meter| m.projection().into_iter().map(|(t, urgent)| if urgent { format!("!{t}") } else { t }).collect::<Vec<_>>().join(" · ");
        // 400 left at 1/s is 400 s; rounded down to minutes
        assert_eq!(say(m(600.0, Some(1.0), None)), "full in 6m");
        assert_eq!(say(m(600.0, None, Some(4800.0))), "resets in 1h20");
        assert_eq!(say(m(600.0, Some(1.0), Some(4800.0))), "!full in 6m · resets in 1h20", "full before the reset is a warning");
        assert_eq!(say(m(600.0, Some(1.0), Some(300.0))), "resets in 5m", "it resets first: the limit is out of reach");
        assert_eq!(say(m(1250.0, Some(1.0), Some(300.0))), "!over by 250 tok · resets in 5m");
        assert_eq!(say(Meter { rate: Some(0.01), ..Meter::new("m", 21.5, 20.0, "$") }), "!over by $1.50");
        for (rate, reset) in [(None, None), (Some(0.0), None), (Some(-3.0), None), (Some(f64::NAN), Some(f64::NAN)), (None, Some(-1.0))] {
            assert_eq!(say(m(600.0, rate, reset)), "", "nothing to project from: {rate:?} {reset:?}");
        }
        assert_eq!(say(Meter { rate: Some(5.0), ..Meter::new("m", 600.0, 0.0, "tok") }), "", "no limit, nothing to fill");
    }

    /// Units a second from samples of the running total.
    #[test]
    fn a_rate_comes_from_the_newest_window_of_samples() {
        let s = [(0.0, 0.0), (60.0, 600.0), (120.0, 900.0), (180.0, 960.0)];
        assert_eq!(rate_from(&s, 60.0), Some(1.0), "the last minute: 60 in 60 s");
        assert_eq!(rate_from(&s, 120.0), Some(3.0));
        assert_eq!(rate_from(&s, f64::INFINITY), Some(960.0 / 180.0));
        assert_eq!(rate_from(&[(180.0, 960.0), (0.0, 0.0)], 0.0), Some(960.0 / 180.0), "any order; no window is all of them");
        assert_eq!(rate_from(&s[..1], 60.0), None, "one sample is no rate");
        assert_eq!(rate_from(&s, 30.0), None, "nor one sample in the window");
        assert_eq!(rate_from(&[(0.0, 900.0), (60.0, 10.0)], 600.0), None, "a total that fell was reset inside the window");
        assert_eq!(rate_from(&[(0.0, 5.0), (0.0, 9.0)], 600.0), None, "no time between them");
        assert_eq!(
            rate_from(&[(f64::NAN, 1.0), (0.0, 0.0), (10.0, f64::INFINITY), (20.0, 40.0)], 600.0),
            Some(2.0),
            "samples that are not numbers are skipped"
        );
        assert_eq!(rate_from(&[], 60.0), None);
    }

    #[test]
    fn amounts_are_short_and_money_keeps_its_cents() {
        let cases = [
            (0.0, "0"),
            (148.0, "148"),
            (9999.0, "9999"),
            (12_000.0, "12k"),
            (412_300.0, "412k"),
            (1_550_000.0, "1.55M"),
            (1e6, "1M"),
            (2.5e9, "2.5G"),
            (3e12, "3T"),
            (52.5, "52.5"),
            (-0.0001, "0"),
        ];
        for (v, want) in cases {
            assert_eq!(amount(v), want, "{v}");
        }
        assert_eq!(amount(f64::NAN), "–");
        assert_eq!(Meter::new("m", 412e3, 1e6, "tok").value_text(), "412k / 1M tok");
        assert_eq!(Meter::new("m", 61.4, 200.0, "$").value_text(), "$61.40 / $200");
        assert_eq!(Meter::new("m", 14_250.0, 20_000.0, "€").value_text(), "€14.2k / €20k");
        assert_eq!(Meter::new("m", 3.0, 0.0, "GB").value_text(), "3 GB", "no limit: the amount alone");
        assert_eq!(Meter::new("m", 3.0, 8.0, "").value_text(), "3 / 8");
        assert_eq!(
            (Meter::new("m", 3.0, 0.0, "").pct_text(), Meter::new("m", 31.4, 100.0, "").pct_text(), Meter::new("m", 1e9, 1.0, "").pct_text()),
            (String::new(), "31%".into(), "999%".into())
        );
    }

    /// A segmented bar: each contributor's cells in its colour, in order, and a legend under it
    /// that drops the amounts, then counts what does not fit.
    #[test]
    fn segments_split_the_bar_in_order_and_the_legend_counts_what_does_not_fit() {
        let s = st();
        let parts = [
            Segment { label: "a", value: 25.0, color: None },
            Segment { label: "b", value: 25.0, color: Some(P.aqua) },
            Segment { label: "none", value: 0.0, color: None },
            Segment { label: "c", value: 10.0, color: None },
        ];
        let m = Meter { segments: &parts, thresholds: &[50.0], ..Meter::new("m", 60.0, 100.0, "") };
        let over = Meter { segments: &parts, ..Meter::new("m", 150.0, 100.0, "") };
        let c = bar_colors(m);
        assert_eq!(
            (&c[..5], &c[5..10], &c[10..12]),
            (vec![s.series[0]; 5].as_slice(), vec![P.aqua; 5].as_slice(), vec![s.series[3]; 2].as_slice()),
            "a colour by its place in the list, or its own"
        );
        assert_eq!(c[12], s.steps[1].mix(s.track, s.zone), "the track past the fill is in the zone of the threshold at 50");
        let legend = alone(m).0.to_text().lines().nth(1).unwrap().replace('\u{a0}', " ").trim().to_string();
        assert_eq!(legend, "■ a 25  ■ b 25  ■ c 10", "a contributor of nothing has no entry");
        assert_eq!(bar_colors(over), vec![s.over; 20], "over the limit the bar is one warning");
        // without a limit the bar is the contributors' shares of their sum, and a plain meter has no bar
        let shares = Meter { segments: &parts, ..Meter::new("m", 60.0, 0.0, "") };
        let c = bar_colors(shares);
        assert_eq!(
            (c[0], c[7], c[8], c[16], c[17], c[19]),
            (s.series[0], s.series[0], P.aqua, P.aqua, s.series[3], s.series[3]),
            "25, 25 and 10 of 60 in 20 cells"
        );
        let plain = Meter::new("m", 60.0, 0.0, "tok");
        let w = width_for(plain, 20);
        assert_eq!(draw(&[plain], w).to_text().trim_end(), format!("m{}60 tok", " ".repeat(23)), "an amount alone");
        // the legend in fewer cells: fewer entries and a count, then names alone
        let narrow = |w: u16| {
            let mut g = Grid::new(w, 1);
            let area = g.area();
            m.legend(&mut g.pen(P.bg0, area), 0, 0, w, &s);
            g.to_text().replace('\u{a0}', " ").trim_end().to_string()
        };
        assert_eq!(
            (narrow(22), narrow(18), narrow(10), narrow(9), narrow(5), narrow(1)),
            ("■ a 25  ■ b 25  ■ c 10".into(), "■ a 25  ■ b 25  +1".into(), "■ a 25  +2".into(), "■ a  +2".into(), "+3".into(), String::new())
        );
    }

    /// The conventions every component follows, held against a group of meters for any amounts,
    /// labels, place, size and clip: no panic, nothing drawn outside the clip or the rectangle,
    /// every cell of its own on the ground it was given, and the rows drawn are the rows asked for.
    #[test]
    fn fuzz_no_input_panics_and_nothing_leaves_the_clip() {
        const LABELS: [&str; 7] = ["", "tokens", "日本語のラベル", "a\u{301}\u{200d}", "x", "a long label that cannot fit", "👩\u{200d}💻 pair"];
        const UNITS: [&str; 6] = ["", "tok", "$", "€", "時間", "a unit far too long to print"];
        const ODD: [f64; 9] = [0.0, -50.0, 1e18, -1e18, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1e-9, 1e300];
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
        fn num(seed: &mut u64) -> f64 {
            if below(seed, 5) == 0 {
                ODD[below(seed, 9) as usize]
            } else {
                below(seed, 200_000) as f64 / 7.0
            }
        }
        let ground = P.bg1;
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        for case in 0..3000 {
            let segments: Vec<Vec<Segment>> = (0..4)
                .map(|_| {
                    (0..below(&mut s, 6)).map(|_| Segment { label: LABELS[below(&mut s, 7) as usize], value: num(&mut s), color: None }).collect()
                })
                .collect();
            let thresholds: Vec<Vec<f64>> = (0..4).map(|_| (0..below(&mut s, 4)).map(|_| num(&mut s)).collect()).collect();
            let meters: Vec<Meter> = (0..below(&mut s, 5) as usize)
                .map(|i| Meter {
                    label: LABELS[below(&mut s, 7) as usize],
                    used: num(&mut s),
                    limit: num(&mut s),
                    unit: UNITS[below(&mut s, 6) as usize],
                    thresholds: &thresholds[i],
                    rate: (below(&mut s, 2) == 0).then(|| num(&mut s)),
                    resets_in: (below(&mut s, 2) == 0).then(|| num(&mut s)),
                    segments: if below(&mut s, 3) == 0 { &segments[i] } else { &[] },
                })
                .collect();
            let mut style = st();
            if case % 7 == 0 {
                // glyphs a config could set: wide, zero-width, a control character; and no colours
                (style.bar, style.bar_half, style.legend_glyph) = ('汉', '\u{301}', '\n');
                style.series.clear();
                style.steps.clear();
                (style.calm, style.zone) = (f32::NAN, 7.0);
            }
            let mut g = Grid::new(1 + below(&mut s, 90) as u16, 1 + below(&mut s, 10) as u16);
            let r = Rect::new(at(&mut s, 20), at(&mut s, 4), at(&mut s, 110), at(&mut s, 14));
            let clip = if below(&mut s, 3) == 0 { Rect::new(at(&mut s, 30), at(&mut s, 4), at(&mut s, 60), at(&mut s, 8)) } else { g.area() };
            let before = g.clone();
            let rows = draw_group(&mut g, r, &meters, &style, ground, clip);
            let own = r.intersect(clip);
            for cy in 0..g.h {
                for cx in 0..g.w {
                    let (now, was) = (g.get(cx, cy).unwrap(), before.get(cx, cy).unwrap());
                    if own.contains(cx, cy) {
                        assert_eq!(
                            now.style.bg,
                            Some(ground),
                            "case {case}: ({cx},{cy}) is the group's and not on its ground\n{}",
                            g.to_styled_text(&[])
                        );
                    } else {
                        assert_eq!(now, was, "case {case}: ({cx},{cy}) is outside the group's cells\n{}", g.to_styled_text(&[]));
                    }
                }
            }
            let want = group_rows(&meters, r.w);
            assert!(rows <= r.h && rows <= want, "case {case}: {rows} rows drawn, {want} asked for, {} given", r.h);
            if !r.is_empty() && r.h >= want {
                assert_eq!(rows, want, "case {case}: with room a group takes the rows it asks for");
            }
            let cols = layout(&meters, r.w);
            if !cols.narrow && !meters.is_empty() {
                let lead = cols.label + (cols.label > 0) as u16;
                let used = lead as u32
                    + cols.bar as u32
                    + [cols.value, cols.pct, if cols.tail_below { 0 } else { cols.tail }]
                        .iter()
                        .filter(|c| **c > 0)
                        .map(|c| *c as u32 + 2)
                        .sum::<u32>();
                assert!(cols.bar >= BAR_MIN && used <= r.w.min(MAX_WIDTH) as u32, "case {case}: {cols:?} takes {used} of {}", r.w);
            }
        }
    }
}
