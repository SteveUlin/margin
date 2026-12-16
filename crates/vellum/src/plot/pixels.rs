//! Pixel marks: a plot's body as a picture, for a terminal that shows images
//! ([`Marks::Pixels`]). The plot is laid out in cells as ever and its labels stay text, which
//! the terminal draws sharper than any picture of text and which can be selected; the marks go
//! into a [`Picture`] of exactly the body's cells, drawn by [`crate::raster`], and those cells
//! stay blank on the ground. The run loop shows the picture (`run::Frame::pictures`), through
//! [`crate::image::Layer`].
//!
//! What differs from cells, and why:
//!
//! - **The y scale is fitted to the rows.** A label is text, so it sits on a row; a picture
//!   could draw its tick anywhere, and a tick half a row off its label reads as a wrong
//!   number. So the scale is chosen with the rows ([`fit_rows`]): each row stands for a round
//!   amount, every labelled value lies on the centre line of a row, and its grid line is drawn
//!   exactly there. The price is height: over random ranges the data fills 85% of the picture
//!   on average and 45% at worst (ran: `every_label_of_a_fitted_scale_lies_on_the_centre_of_a_row`),
//!   where cells waste at most one fine step; and a fixed bound is where values are cut, not
//!   where the picture ends.
//! - **No spine and no rule.** Grid lines at the labelled values do the spine's work, so its
//!   column stays blank, and the x labels sit directly under the picture with tick marks at
//!   the picture's bottom edge: the row the `└──┬──` rule took goes to the body.
//! - **x is exact too, to half a cell.** A point sits at its true pixel; its label is centred
//!   on it as nearly as whole cells allow.
//! - [`Marks::Blocks`]' rule that a line plot shows one series does not apply: pixels need no
//!   font.
//!
//! When a picture cannot be made (a cell size of zero, a body of more than
//! [`crate::raster::MAX_PIXELS`]) the plot draws braille cells instead and returns no picture.

use super::*;
use crate::raster::{Raster, MAX_PIXELS};

/// How far past the centre of the outermost rows a value may sit, in rows. Half a row is the
/// picture's edge, where a line would lose half its width.
const EDGE: f64 = 0.45;

/// How solid the area under a filled line is: the grid lines and a second series show through.
const FILL: f32 = 0.22;

/// A y scale fitted to `rows` rows of text.
struct Rows {
    /// `lo` and `hi` are the values at the picture's bottom and top edge; each tick lies on the
    /// centre line of a row.
    scale: Scale,
    /// The ends the plot's bounds fix; a value past one rides it.
    cut: (f64, f64),
    rows: u16,
}

impl Rows {
    /// Fit `data`, the `extra` values that must show and the ends `b` fixes. `on_line`: a value
    /// to put on a row's centre line when a fit nearly as tight allows it (a threshold, whose
    /// label then sits beside its line).
    fn new(data: Option<(f64, f64)>, b: Bounds, extra: &[Option<f64>], on_line: Option<f64>, rows: u16) -> Rows {
        let (lo, hi) = extent(data, b, extra);
        let cut = (fixed(b.min).unwrap_or(f64::NEG_INFINITY), fixed(b.max).unwrap_or(f64::INFINITY));
        let scale = match fit_rows(lo, hi, rows, on_line.filter(|t| t.is_finite())) {
            Some(fit) => {
                let top = fit.bottom + (rows as f64 - 1.0) * fit.per;
                let ticks = ticks_in(fit.bottom, top, fit.step);
                let labels = tick_labels(&ticks, fit.step);
                Scale { lo: fit.bottom - fit.per / 2.0, hi: top + fit.per / 2.0, ticks, labels }
            }
            // no round fit (a range too wild for the arithmetic): the plain range, unlabelled
            None => Scale { lo, hi, ticks: Vec::new(), labels: Vec::new() },
        };
        Rows { scale, cut, rows }
    }

    /// The row `v` falls in, counted from the top.
    fn row_of(&self, v: f64) -> usize {
        (((1.0 - self.scale.frac(v)) * self.rows as f64).floor() as usize).min(self.rows.saturating_sub(1) as usize)
    }

    /// Where `v` sits in a picture `h` pixels high.
    fn y(&self, v: f64, h: f32) -> f32 {
        ((1.0 - self.scale.frac(v.max(self.cut.0).min(self.cut.1))) * h as f64) as f32
    }

    /// Whether a value is inside the fixed ends and the picture.
    fn holds(&self, v: f64) -> bool {
        v >= self.cut.0.max(self.scale.lo) && v <= self.cut.1.min(self.scale.hi)
    }
}

/// A scale on rows: each row stands for `per`, the bottom row's centre for `bottom`, and the
/// labels are `step` apart, a whole number of rows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RowFit {
    per: f64,
    bottom: f64,
    step: f64,
}

impl RowFit {
    /// The fit with a label every `every` rows and `step` between labels, when it holds
    /// `lo..=hi` and shows two labels.
    fn with(step: f64, every: u32, lo: f64, hi: f64, rows: f64) -> Option<RowFit> {
        let (k, per) = (every as f64, step / every as f64);
        // the bottom row's centre is `j` rows' worth: low enough to hold `lo`, and high enough
        // that the top row holds `hi`
        let (j_min, j_max) = ((hi / per - (rows - 1.0) - EDGE - 1e-9).ceil(), (lo / per + EDGE + 1e-9).floor());
        if !(per > 0.0) || !(j_min <= j_max) || !j_min.is_finite() || !j_max.is_finite() {
            return None;
        }
        // a label on the bottom row when that fits (a zero baseline gets its 0), else as low
        // as the data allows
        let labelled = (j_max / k).floor() * k;
        let bottom = if labelled >= j_min { labelled } else { j_max } * per;
        let top = bottom + (rows - 1.0) * per;
        let labels = (top / step + 1e-9).floor() - (bottom / step - 1e-9).ceil() + 1.0;
        (labels >= rows.min(2.0)).then_some(RowFit { per, bottom, step })
    }
}

/// The tightest scale for `lo..=hi` on `rows` rows whose labels are 1, 2, 2.5 or 5 times a
/// power of ten apart and a whole number of rows apart: two to five rows, as cells label about
/// every other row, and every row when there are four or fewer. Among fits up to 1.75 times as
/// loose as the tightest, one that puts `on_line` on a row's centre wins: a threshold's label
/// level with its line is worth that much height (10..48 with a threshold of 30 on seven rows
/// is 1.6 times looser).
fn fit_rows(lo: f64, hi: f64, rows: u16, on_line: Option<f64>) -> Option<RowFit> {
    let n = rows as f64;
    let least = (hi - lo) / (n - 1.0 + 2.0 * EDGE);
    if rows == 0 || !(least > 0.0) || !least.is_finite() {
        return None;
    }
    let every = if rows <= 4 { 1 } else { 2 }..=(rows as u32 - 1).clamp(1, 5);
    let decade = least.log10().floor() as i32;
    let mut fits: Vec<RowFit> = Vec::new();
    for e in decade - 1..=decade + 2 {
        for m in [1.0, 2.0, 2.5, 5.0] {
            fits.extend(every.clone().filter_map(|k| RowFit::with(m * 10f64.powi(e), k, lo, hi, n)));
        }
    }
    fits.sort_by(|a, b| a.per.total_cmp(&b.per).then(a.step.total_cmp(&b.step)));
    let tightest = *fits.first()?;
    let on_a_line = |f: &&RowFit| on_line.is_some_and(|t| (t / f.per - (t / f.per).round()).abs() < 1e-6);
    fits.iter().take_while(|f| f.per <= tightest.per * 1.75).find(on_a_line).copied().or(Some(tightest))
}

/// A plot body as pixels: a raster over the body's cells, and the few shapes plots draw.
struct Body {
    rect: Rect,
    clip: Rect,
    cell: CellPx,
    raster: Raster,
    /// The width of a thin line: one pixel on an ordinary screen, more where cells are larger.
    hair: f32,
    /// How far in from the left and right edges the first and last point sit.
    pad: f32,
    ground: Rgb,
}

impl Body {
    /// A blank body over `rect` on the pen's ground. `None` when there is nothing to draw on
    /// (no cells, a cell of no size) or too much: the caller then draws cells.
    fn new(pen: &Pen, rect: Rect, cell: CellPx) -> Option<Body> {
        let (w, h) = (rect.w as usize * cell.w as usize, rect.h as usize * cell.h as usize);
        if w == 0 || h == 0 || w.saturating_mul(h) > MAX_PIXELS {
            return None;
        }
        let hair = (cell.h as f32 / 24.0).round().max(1.0);
        Some(Body {
            rect,
            clip: pen.clip,
            cell,
            raster: Raster::new(w as u32, h as u32, pen.ground),
            hair,
            pad: cell.w as f32 / 2.0,
            ground: pen.ground,
        })
    }

    fn w(&self) -> f32 {
        self.raster.width() as f32
    }

    fn h(&self) -> f32 {
        self.raster.height() as f32
    }

    /// The width of a series' line: about a braille dot's.
    fn line(&self) -> f32 {
        (self.cell.h as f32 / 14.0).max(1.5)
    }

    /// A thin horizontal line centred on `y`, on whole pixels so it stays sharp.
    fn rule(&mut self, y: f32, color: Rgb) {
        let top = (y - self.hair / 2.0).round();
        self.raster.fill_rect(0.0, top, self.w(), top + self.hair, color, 1.0);
    }

    /// The same in dashes, one a cell: a threshold.
    fn dashes(&mut self, y: f32, color: Rgb) {
        let (top, cw) = ((y - self.hair / 2.0).round(), self.cell.w as f32);
        for col in 0..self.rect.w {
            let x = col as f32 * cw + (cw * 0.2).round();
            self.raster.fill_rect(x, top, x + (cw * 0.6).round(), top + self.hair, color, 1.0);
        }
    }

    /// A thin vertical line centred on `x` from `y0` down to `y1`.
    fn bar(&mut self, x: f32, y0: f32, y1: f32, color: Rgb) {
        let left = (x - self.hair / 2.0).round();
        self.raster.fill_rect(left, y0, left + self.hair, y1, color, 1.0);
    }

    /// A tick mark at the bottom edge, over a label on the row below.
    fn tick(&mut self, x: f32, color: Rgb) {
        self.bar(x, self.h() - (self.cell.h as f32 / 5.0).round(), self.h(), color);
    }

    /// A grid line through each row the gutter labels, where the label's value lies. The
    /// threshold's row is left to the threshold's own line.
    fn grid(&mut self, gut: &Gutter, st: &PlotStyle) {
        for (row, label) in gut.labels.iter().enumerate() {
            if !label.is_empty() && gut.thr_row != Some(row) {
                self.rule((row as f32 + 0.5) * self.cell.h as f32, st.axis);
            }
        }
    }

    /// One unbroken run of a series: a line through `points`, filled down (or up) to `fill`
    /// when that is given. A run of one point is a dot.
    fn run(&mut self, points: &[(f32, f32)], color: Rgb, fill: Option<f32>) {
        let line = self.line();
        match (points, fill) {
            ([], _) => return,
            ([p], Some(base)) => self.raster.fill_rect(p.0 - line / 2.0, p.1, p.0 + line / 2.0, base, color, FILL),
            (_, Some(base)) => self.raster.area(points, base, color, FILL),
            (_, None) => {}
        }
        match points {
            [p] => self.raster.disc(p.0, p.1, line, color, 1.0),
            _ => self.raster.stroke(points, line, color, 1.0),
        }
    }

    /// A column over cells `x0..x0 + bw` from `base` up to `top`, both on whole pixels; at
    /// least a hair high. `tight`: its neighbours touch it, so it gives up a hair between.
    fn column(&mut self, x0: usize, bw: usize, tight: bool, top: f32, base: f32, color: Rgb) {
        let (cw, base) = (self.cell.w as f32, base.round());
        let inset = if tight { (self.hair / 2.0).ceil() } else { 0.0 };
        let top = top.round().min(base - self.hair);
        self.raster.fill_rect(x0 as f32 * cw + inset, top, (x0 + bw) as f32 * cw - inset, base, color, 1.0);
    }

    /// The x of a point that sits `f` of the way along (0 to 1): the first and last half a
    /// cell in from the edges, so their marks are whole and a one-cell label centres under them.
    fn x(&self, f: f64) -> f32 {
        self.pad + f as f32 * (self.w() - 2.0 * self.pad)
    }

    /// Move the first and last point in by half of `label`, so a label that wide centres under
    /// either without leaving the row; never more than a quarter of the body.
    fn make_room(&mut self, label: &str) {
        self.pad = self.pad.max(width(label) as f32 / 2.0 * self.cell.w as f32).min(self.w() / 4.0);
    }

    fn picture(self) -> Picture {
        Picture { image: std::rc::Rc::new(self.raster.into_image()), rect: self.rect, clip: self.clip, ground: self.ground }
    }
}

/// Labels on row `y` under a picture, each centred on its pixel `x` as nearly as whole cells
/// allow and skipped when it would touch one already placed. Returns the `x` of those placed,
/// for their tick marks.
fn labels_under(pen: &mut Pen, body: &Body, y: i64, labels: &[(f32, Cow<str>)], st: &PlotStyle) -> Vec<f32> {
    let cols = body.rect.w as i64;
    let mut row = LabelRow::new(cols);
    let mut placed = Vec::new();
    for (x, label) in labels {
        let label = truncate(label, cols as usize);
        let lw = width(&label) as i64;
        let start = (x / body.cell.w as f32 - lw as f32 / 2.0).round() as i64;
        if let Some(start) = row.place(start, lw, 0) {
            pen.text(body.rect.x as i64 + start, y, &label, Style::fg(st.label));
            placed.push(*x);
        }
    }
    placed
}

impl LinePlot<'_> {
    /// The plot with its body as a picture: rows for the legend and the x labels as in cells
    /// (the x axis one row, not two), the y labels, and the series as lines over grid lines.
    /// `None`, with nothing drawn, when the body cannot be a picture.
    pub(super) fn draw_pixels(&self, pen: &mut Pen, r: Rect, st: &PlotStyle, cell: CellPx, range: (f64, f64), n: usize) -> Option<Picture> {
        let legend_h = (self.labeled() && r.h >= 5) as u16;
        let x_h = (self.x != XAxis::None && r.h - legend_h >= 3) as u16;
        let body_h = r.h - legend_h - x_h;
        let zero = (self.fill && range.0 >= 0.0).then_some(0.0);
        let rows = Rows::new(Some(range), self.y, &[self.threshold, zero], self.threshold, body_h);
        let thr = self.threshold.filter(|t| t.is_finite() && rows.holds(*t));
        let gut = Gutter::new(&rows.scale, body_h, &|v| rows.row_of(v), thr.map(|t| (rows.row_of(t), fmt_num(t))));
        let gw = gut.fit(self.y_labels, r.w);
        let mut body = Body::new(pen, Rect::new(r.x.saturating_add(gw), r.y, r.w - gw, body_h), cell)?;
        let h = body.h();

        body.grid(&gut, st);
        if let Some(t) = thr {
            body.dashes(rows.y(t, h), st.threshold);
        }
        let x = |body: &Body, i: usize| body.x(if n <= 1 { 0.0 } else { i as f64 / (n - 1) as f64 });
        let base = self.fill.then(|| if rows.holds(0.0) { rows.y(0.0, h) } else { h });
        let mut run: Vec<(f32, f32)> = Vec::new();
        for (si, s) in self.series.iter().enumerate() {
            // a value that is not finite ends a run; one more after the last ends the last
            for (i, v) in s.values.iter().copied().chain([f64::NAN]).enumerate() {
                if v.is_finite() {
                    run.push((x(&body, i), rows.y(v, h)));
                } else {
                    body.run(&run, self.color(si, st), base);
                    run.clear();
                }
            }
        }
        gut.draw(pen, r.x as i64, r.y as i64, gw, st, false);

        let under = r.y as i64 + body_h as i64;
        match self.x {
            _ if x_h == 0 => {}
            XAxis::Ends(a, b) => {
                labels_under(pen, &body, under, &[(0.0, Cow::Borrowed(a)), (body.w(), Cow::Borrowed(b))], st);
            }
            _ => {
                let labels: Vec<(f32, Cow<str>)> = self.x_ticks(n, body.rect.w).into_iter().map(|(i, label)| (x(&body, i), label)).collect();
                for x in labels_under(pen, &body, under, &labels, st) {
                    body.tick(x, st.axis);
                }
            }
        }
        if legend_h > 0 {
            self.draw_legend(pen, body.rect.x as i64, r.y as i64 + r.h as i64 - 1, st);
        }
        Some(body.picture())
    }
}

impl ColumnChart<'_> {
    /// The chart with its columns as a picture, cell for cell where the cells' columns are,
    /// their tops to the pixel. `top`: the largest value. `None`, with nothing drawn, when
    /// the body cannot be a picture.
    pub(super) fn draw_pixels(&self, pen: &mut Pen, r: Rect, st: &PlotStyle, cell: CellPx, top: f64) -> Option<Picture> {
        let x_h = self.label_row(r.h) as u16;
        let body_h = r.h - x_h;
        let rows = Rows::new(Some((0.0, top.max(0.0))), Bounds { min: Some(0.0), max: self.max }, &[self.threshold], None, body_h);
        let gut = Gutter::new(&rows.scale, body_h, &|v| rows.row_of(v), None);
        let gw = gut.fit(self.y_labels, r.w);
        let mut body = Body::new(pen, Rect::new(r.x.saturating_add(gw), r.y, r.w - gw, body_h), cell)?;
        let (h, body_w) = (body.h(), body.rect.w as usize);
        let (bw, gap, first) = self.columns(body_w);

        body.grid(&gut, st);
        for (k, b) in self.bars[first..].iter().enumerate().take_while(|(k, _)| k * (bw + gap) < body_w) {
            if b.value.is_finite() && b.value > 0.0 {
                body.column(k * (bw + gap), bw, gap == 0, rows.y(b.value, h), rows.y(0.0, h), self.color(first + k, st));
            }
        }
        if let Some(t) = self.threshold.filter(|t| t.is_finite() && *t > 0.0 && rows.holds(*t)) {
            body.dashes(rows.y(t, h), st.threshold);
        }
        gut.draw(pen, r.x as i64, r.y as i64, gw, st, false);
        if x_h > 0 {
            self.draw_labels(pen, body.rect.x as i64, r.y as i64 + body_h as i64, body_w, (bw, gap, first), st);
        }
        Some(body.picture())
    }
}

impl Histogram<'_> {
    /// The histogram with its columns as a picture; the row under them is the cells'. `None`,
    /// with nothing drawn, when the body cannot be a picture.
    pub(super) fn draw_pixels(&self, pen: &mut Pen, r: Rect, st: &PlotStyle, cell: CellPx, finite: usize, color: Rgb) -> Option<Picture> {
        let x_h = (self.x_labels && r.h >= 3) as u16;
        let body_h = r.h - x_h;
        let plan = |top: f64| {
            let rows = Rows::new(Some((0.0, top)), Bounds::from(0.0), &[], None, body_h);
            let gut = Gutter::new(&rows.scale, body_h, &|v| rows.row_of(v), None);
            (rows, gut)
        };
        let (bins, bar_w, gw, (rows, gut)) = self.settle(finite, r.w, plan, |(_, gut)| gut.fit(self.y_labels, r.w));
        let mut body = Body::new(pen, Rect::new(r.x.saturating_add(gw), r.y, r.w - gw, body_h), cell)?;
        let (h, body_w) = (body.h(), body.rect.w as usize);

        body.grid(&gut, st);
        for (k, count) in bins.counts.iter().enumerate().take_while(|(k, _)| k * bar_w < body_w) {
            if *count > 0 {
                body.column(k * bar_w, bar_w, true, rows.y(*count as f64, h), rows.y(0.0, h), color);
            }
        }
        gut.draw(pen, r.x as i64, r.y as i64, gw, st, false);
        if x_h > 0 {
            let used = (bins.counts.len() * bar_w).min(body_w) as i64;
            self.draw_range(pen, body.rect.x as i64, r.y as i64 + body_h as i64, used, &bins, st);
        }
        Some(body.picture())
    }
}

impl Scatter<'_> {
    /// The scatter with its points as discs in a picture, over a grid line at each labelled
    /// value of either axis. `None`, with nothing drawn, when the body cannot be a picture.
    pub(super) fn draw_pixels(&self, pen: &mut Pen, r: Rect, st: &PlotStyle, cell: CellPx, xr: (f64, f64), yr: (f64, f64)) -> Option<Picture> {
        let x_h = (self.x_labels && r.h >= 3) as u16;
        let body_h = r.h - x_h;
        let rows = Rows::new(Some(yr), self.y, &[], None, body_h);
        let gut = Gutter::new(&rows.scale, body_h, &|v| rows.row_of(v), None);
        let gw = gut.fit(self.y_labels && r.h >= 2, r.w);
        let mut body = Body::new(pen, Rect::new(r.x.saturating_add(gw), r.y, r.w - gw, body_h), cell)?;
        let h = body.h();
        let x_ticks = (body.rect.w as usize / 10).clamp(2, 6);
        let xs = Scale::new(Some(xr), self.x, &[], x_ticks, x_ticks * 2);

        body.grid(&gut, st);
        if x_h > 0 {
            // the outermost labels sit under the ends of the range
            xs.labels.first().into_iter().chain(xs.labels.last()).for_each(|l| body.make_room(l));
            let labels: Vec<(f32, Cow<str>)> =
                xs.ticks.iter().zip(&xs.labels).map(|(v, l)| (body.x(xs.frac(*v)), Cow::Borrowed(l.as_str()))).collect();
            for x in labels_under(pen, &body, r.y as i64 + body_h as i64, &labels, st) {
                body.bar(x, 0.0, h, st.axis);
            }
        }
        let (color, radius) = (self.color.unwrap_or(st.series_color(0)), (cell.h as f32 / 11.0).max(1.5));
        let shown = |p: &&(f64, f64)| p.0.is_finite() && p.1.is_finite() && p.0 >= xs.lo && p.0 <= xs.hi && rows.holds(p.1);
        for p in self.points.iter().filter(shown) {
            body.raster.disc(body.x(xs.frac(p.0)), rows.y(p.1, h), radius, color, 0.9);
        }
        gut.draw(pen, r.x as i64, r.y as i64, gw, st, false);
        Some(body.picture())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::assert_lines;

    const BG: Rgb = EVERFOREST.bg0;
    const CELL: CellPx = CellPx { w: 10, h: 20 };
    const LAT: [f64; 16] = [12.0, 14.0, 13.0, 18.0, 25.0, 40.0, 38.0, 22.0, 15.0, 13.0, 12.0, 16.0, 30.0, 45.0, 28.0, 14.0];

    fn pixels() -> PlotStyle {
        PlotStyle::default().marks(Marks::Pixels(CELL))
    }

    /// The colors of a plot by the role they play, for a styled snapshot.
    fn roles(s: &PlotStyle) -> [(&'static str, Rgb); 5] {
        [("ground", BG), ("label", s.label), ("threshold", s.threshold), ("text", s.text), ("series", s.series[0])]
    }

    /// Where a picture holds `color`, a character a cell: `█` for a cell at least half that
    /// color, `▒` for a tenth, `·` for any, blank for none. A pixel counts when it is within a
    /// quarter of the way from `color` to the ground: mostly covered, and not another color.
    fn ink(p: &Picture, color: Rgb) -> Vec<String> {
        let near = |a: [u8; 4], b: Rgb| (a[0] as i32 - b.0 as i32).pow(2) + (a[1] as i32 - b.1 as i32).pow(2) + (a[2] as i32 - b.2 as i32).pow(2);
        let (cw, ch) = (CELL.w as u32, CELL.h as u32);
        let cell = |cx: u32, cy: u32| {
            let px = |x: u32, y: u32| {
                let i = ((cy * ch + y) * p.image.w + cx * cw + x) as usize * 4;
                [p.image.rgba[i], p.image.rgba[i + 1], p.image.rgba[i + 2], 255]
            };
            let n = (0..ch)
                .flat_map(|y| (0..cw).map(move |x| (x, y)))
                .filter(|(x, y)| near(px(*x, *y), color) * 16 < near([BG.0, BG.1, BG.2, 255], color))
                .count() as u32;
            match n * 10 / (cw * ch) {
                _ if n == 0 => ' ',
                0 => '·',
                1..=4 => '▒',
                _ => '█',
            }
        };
        (0..p.rect.h as u32).map(|cy| (0..p.rect.w as u32).map(|cx| cell(cx, cy)).collect::<String>().trim_end().to_string()).collect()
    }

    /// The color of the pixel at (x, y) of a picture.
    fn at(p: &Picture, x: u32, y: u32) -> Rgb {
        let i = (y * p.image.w + x) as usize * 4;
        Rgb(p.image.rgba[i], p.image.rgba[i + 1], p.image.rgba[i + 2])
    }

    #[test]
    fn every_label_of_a_fitted_scale_lies_on_the_centre_of_a_row() {
        let (mut worst, mut sum, mut count) = (1.0f64, 0.0f64, 0.0f64);
        let mut n = 0u64;
        let mut next = || {
            n += 1;
            let z = n.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            ((z ^ (z >> 31)).wrapping_mul(0xbf58_476d_1ce4_e5b9) >> 11) as f64 / (1u64 << 53) as f64
        };
        for case in 0..4000 {
            let rows = 1 + (next() * 24.0) as u16;
            let lo = (next() - 0.4) * 10f64.powf(next() * 8.0 - 3.0);
            let hi = lo + next() * 10f64.powf(next() * 8.0 - 3.0) + 1e-6;
            let r = Rows::new(Some((lo, hi)), Bounds::default(), &[], None, rows);
            let (h, per) = (rows as f32 * CELL.h as f32, (r.scale.hi - r.scale.lo) / rows as f64);
            assert!(r.scale.ticks.len() >= rows.min(2) as usize, "case {case}: {lo}..{hi} on {rows} rows has labels {:?}", r.scale.labels);
            for t in &r.scale.ticks {
                let centre = (r.row_of(*t) as f32 + 0.5) * CELL.h as f32;
                assert!(
                    (r.y(*t, h) - centre).abs() < 0.01,
                    "case {case}: {lo}..{hi} on {rows} rows puts {t} at {}, its row's centre is {centre}",
                    r.y(*t, h)
                );
            }
            // the data is inside the picture, clear of its edges
            let clear = (0.5 - EDGE) as f32 * CELL.h as f32 - 0.01;
            assert!(
                r.y(lo, h) <= h - clear && r.y(hi, h) >= clear,
                "case {case}: {lo}..{hi} on {rows} rows sits at {}..{} of {h}",
                r.y(hi, h),
                r.y(lo, h)
            );
            if rows >= 5 {
                let filled = (hi - lo) / (per * rows as f64);
                (worst, sum, count) = (worst.min(filled), sum + filled, count + 1.0);
            }
        }
        // the price of round rows, as the module's docs state it
        assert!(worst > 0.4 && sum / count > 0.7, "the data fills {} of the picture on average, {worst} at worst", sum / count);
    }

    #[test]
    fn a_threshold_takes_a_row_centre_when_a_fit_nearly_as_tight_has_one() {
        // 10..48 fits tightest at 6.67 a row, where 30 falls between rows; at 10 a row it is on one
        let r = Rows::new(Some((10.0, 48.0)), Bounds::default(), &[Some(30.0)], Some(30.0), 7);
        assert_eq!(r.scale.labels, ["0", "20", "40", "60"]);
        assert_eq!(r.y(30.0, 140.0), 70.0, "the centre of row 3 of 7");
        // a threshold no nearby fit can centre stays where its value is
        let r = Rows::new(Some((10.0, 48.0)), Bounds::default(), &[Some(31.7)], Some(31.7), 7);
        assert_eq!(r.scale.labels, ["25", "50"]);
    }

    #[test]
    fn a_fixed_range_is_where_values_are_cut_not_where_the_picture_ends() {
        let r = Rows::new(Some((0.0, 250.0)), Bounds::new(0.0, 100.0), &[], None, 8);
        assert_eq!(r.scale.labels, ["0", "50", "100"]);
        assert_eq!(r.y(250.0, 160.0), r.y(100.0, 160.0), "a value past the fixed end rides it");
        assert!(r.holds(100.0) && !r.holds(101.0) && !r.holds(-1.0));
        // bounds the wrong way round, and ones that are not numbers, draw something
        for b in [Bounds::new(5.0, -5.0), Bounds::new(f64::NAN, f64::INFINITY), Bounds::new(3.0, 3.0)] {
            let r = Rows::new(Some((0.0, 1.0)), b, &[], None, 4);
            assert!(r.y(0.5, 80.0).is_finite());
        }
    }

    /// OPEN: in pixels the scale is fitted to rows, so on a fixed range (0..100) the picture
    /// can show room past the bounds (the area plot in the plots fixture runs to 112 on its
    /// top edge) and the bounds are only where values are cut. The other way: the picture's
    /// top and bottom edges are the bounds exactly, and the labels leave the centre lines of
    /// their rows (text up to half a row off its grid line, or labels drawn in the picture).
    /// This spec states the other way and fails today.
    #[test]
    #[ignore = "open question: a fixed range ends the picture at its bounds, or the scale stays fitted to rows (today)"]
    fn a_fixed_range_fills_the_picture_from_edge_to_edge() {
        let r = Rows::new(Some((20.0, 80.0)), Bounds::new(0.0, 100.0), &[], None, 6);
        assert_eq!((r.y(100.0, 162.0), r.y(0.0, 162.0)), (0.0, 162.0));
    }

    #[test]
    fn a_line_plot_keeps_its_labels_as_text_and_leaves_its_body_to_the_picture() {
        let s = pixels();
        let mut g = Grid::new(40, 8);
        let a = g.area();
        let p = LinePlot::new(&[Series::new("p99", &LAT)]).threshold(30.0).x(XAxis::Ends("-24h", "now")).draw(&mut g, a, &s, BG, a).unwrap();
        // labels on their rows, the spine's column and the body blank, the x labels on one row
        assert_lines(
            &g.to_styled_text(&roles(&s)),
            &[
                "60",
                "",
                "40",
                "30",
                "20",
                "",
                " 0",
                "   -24h                              now",
                "",
                "aabbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "aabbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "ccbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "aabbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "babbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "bbbaaaabbbbbbbbbbbbbbbbbbbbbbbbbbbbbbaaa",
                "",
                "a = label on ground",
                "b = - on ground",
                "c = threshold on ground",
            ],
        );
        assert_eq!((p.rect, p.clip), (Rect::new(3, 0, 37, 7), a));
        assert_eq!((p.image.w, p.image.h), (370, 140));
        // a grid line through the centre of each labelled row, the threshold's dashes on its own
        for (row, color) in [(0, s.axis), (2, s.axis), (4, s.axis), (6, s.axis), (1, BG), (5, BG)] {
            assert_eq!(at(&p, 0, row * 20 + 10), color, "the left end of row {row}");
        }
        assert_eq!((at(&p, 5, 70), at(&p, 0, 70)), (s.threshold, BG), "a dash, and the space before it");
        // the line itself, a cell at a time
        assert_eq!(
            ink(&p, s.series[0]),
            [
                "",
                "",
                "           ·····              ····",
                "          ··   ··           ···  ··",
                "      ·····     ····      ···     ···",
                "·······            ········         ·",
                "",
            ]
        );
    }

    #[test]
    fn a_line_plot_at_three_sizes() {
        let s = pixels();
        let two = [Series::new("p99", &LAT), Series::new("p50", &LAT[4..])];
        let draw = |w: u16, h: u16| {
            let mut g = Grid::new(w, h);
            let a = g.area();
            let p = LinePlot::new(&two).x(XAxis::Index).draw(&mut g, a, &s, BG, a);
            (g.to_text().lines().map(str::to_string).collect::<Vec<_>>(), p.map(|p| p.rect))
        };
        // wide: every part, the body ten rows of the twelve, a label every five rows
        let (rows, body) = draw(60, 12);
        assert_eq!(rows[..10], ["", "", "40", "", "", "", "", "20", "", ""]);
        assert_eq!(rows[10], "   0                  5                 10                15");
        assert_eq!(rows[11], "   ● p99  ● p50");
        assert_eq!(body, Some(Rect::new(3, 0, 57, 10)));
        // natural: four rows have no room for the legend, and three rows of body label each row
        let (rows, body) = draw(30, 4);
        assert_eq!(rows, ["60", "40", "20", "   0        5       10      15"]);
        assert_eq!(body, Some(Rect::new(3, 0, 27, 3)));
        // too narrow for the y labels, too short for the x labels: the body is everything
        let (rows, body) = draw(6, 2);
        assert_eq!(rows, ["", ""]);
        assert_eq!(body, Some(Rect::new(0, 0, 6, 2)));
        // one row is a sparkline in cells, with pixel marks as without
        let (rows, body) = draw(8, 1);
        assert_eq!((rows[0].as_str(), body), ("▁▂▇▆▁▁█▄", None));
    }

    #[test]
    fn columns_stand_on_their_cells_over_their_names() {
        let s = pixels();
        let bars = [Bar::new("Mon", 3.0), Bar::new("Tue", 7.0), Bar::new("Wed", 12.0), Bar::new("Thu", 0.0), Bar::new("Fri", 15.0)];
        let mut g = Grid::new(24, 8);
        let a = g.area();
        let p = ColumnChart::new(&bars).threshold(10.0).draw(&mut g, a, &s, BG, a).unwrap();
        assert_eq!(g.to_text().lines().collect::<Vec<_>>(), ["", "15", "", "10", "", " 5", "", " 0", "   Mon Tue Wed Thu Fri"][1..]);
        assert_eq!(p.rect, Rect::new(3, 0, 21, 7));
        // each column over its name; the one over the threshold in the "over" color
        let cols = ink(&p, s.series[0]);
        assert_eq!(cols[2..], ["", "    ▒▒▒", "    ███", "███ ███", "███ ███"]);
        // 15 tops out on the centre of row 0, 12 a little into row 1; zero is the centre of row 6
        assert_eq!(
            ink(&p, s.over),
            [
                "                ███",
                "        ▒▒▒     ███",
                "        ███     ███",
                "        ███     ███",
                "        ███     ███",
                "        ███     ███",
                "        ███     ███"
            ]
        );
        // tops and the base on whole pixels: 15 on the centre of row 0, zero on the centre of row 6
        assert_eq!((at(&p, 165, 9), at(&p, 165, 10), at(&p, 165, 129), at(&p, 165, 131)), (BG, s.over, s.over, BG));
    }

    #[test]
    fn a_histogram_and_a_scatter_draw_pictures_with_their_cell_labels() {
        let s = pixels();
        let mut g = Grid::new(30, 6);
        let a = g.area();
        let p = Histogram::new(&LAT).bins(6).marker(Marker::Median).draw(&mut g, a, &s, BG, a).unwrap();
        assert_eq!(g.to_text().lines().last().unwrap(), "   12 ▲17                45");
        assert_eq!(ink(&p, s.series[0]), ["", "████", "████", "████▒▒▒▒▒▒▒▒        ▒▒▒▒", "▒██▒▒██▒▒██▒▒▒▒▒▒▒▒▒▒██▒"]);

        let pts = [(0.0, 0.0), (5.0, 10.0), (10.0, 20.0)];
        let mut g = Grid::new(30, 6);
        let p = Scatter::new(&pts).draw(&mut g, a, &s, BG, a).unwrap();
        // the end labels centre under the ends of the range, which move in a cell to let them
        assert_eq!(g.to_text().lines().collect::<Vec<_>>(), ["20", "", "10", "", " 0", "    0                       10"]);
        // each point where the grid lines of its two values cross: over the 0, mid-way, over the 10
        assert_eq!(ink(&p, s.series[0]), ["                         ··", "", "             ·", "", "··"]);
    }

    #[test]
    fn without_a_cell_size_or_with_too_many_pixels_the_plot_draws_cells() {
        let cells = |style: &PlotStyle, w: u16, h: u16| {
            let mut g = Grid::new(40, 8);
            let a = g.area();
            let p = LinePlot::new(&[Series::new("p99", &LAT)]).draw(&mut g, Rect::new(0, 0, w, h), style, BG, a);
            (g.cells, p.is_some())
        };
        let braille = cells(&PlotStyle::default(), 40, 8);
        assert!(!braille.1);
        for cell in [CellPx { w: 0, h: 20 }, CellPx { w: 10, h: 0 }] {
            assert_eq!(cells(&PlotStyle::default().marks(Marks::Pixels(cell)), 40, 8), braille, "{cell:?}");
        }
        // 2048x1024 cells of 10x20 px is 400 million pixels
        let huge = PlotStyle::default().marks(Marks::Pixels(CELL));
        assert_eq!(cells(&huge, u16::MAX, u16::MAX), cells(&PlotStyle::default(), u16::MAX, u16::MAX));
    }

    #[test]
    fn the_setting_resolves_from_what_the_terminal_reported_and_says_why() {
        let (silent, sized) = (Reported::default(), Reported { graphics: false, cell: (10, 27) });
        let shows = Reported { graphics: true, cell: (10, 27) };
        let px = Marks::Pixels(CellPx { w: 10, h: 27 });
        let table = [
            (Render::Auto, shows, px, "pixels (10x27 px cells): the terminal shows images"),
            (Render::Auto, sized, Marks::Braille, "cells: the terminal reported no kitty graphics"),
            (Render::Auto, silent, Marks::Braille, "cells: the terminal reported no cell size"),
            (Render::Auto, Reported { graphics: true, cell: (0, 0) }, Marks::Braille, "cells: the terminal reported no cell size"),
            (Render::Pixels, sized, px, "pixels (10x27 px cells): asked for"),
            (Render::Pixels, silent, Marks::Braille, "cells: the terminal reported no cell size"),
            (Render::Cells, shows, Marks::Braille, "cells: asked for"),
        ];
        for (setting, term, marks, says) in table {
            let choice = setting.on(term);
            assert_eq!((choice.marks, choice.to_string().as_str()), (marks, says), "{setting:?} on {term:?}");
        }
        assert_eq!(
            [Render::parse("auto"), Render::parse("pixels"), Render::parse("cells")],
            [Some(Render::Auto), Some(Render::Pixels), Some(Render::Cells)]
        );
        assert_eq!((Render::parse("Pixels"), Render::parse("")), (None, None));
    }
}
