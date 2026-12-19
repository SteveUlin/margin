//! margin-burndown: a whole margin (every command, the daemon, the pane) that also knows one
//! block kind of its own, `burndown`: the work left at the end of each day of a sprint, drawn
//! against the line that reaches zero on its last day. It is the example `margin help kinds`
//! teaches from, and all of it is this file: the kind, `main`, and the kind's tests.
//!
//! ```sh
//! margin-burndown new sprint <<< '{"blocks": []}'
//! margin-burndown add sprint - burndown bd values='[40,38,35,33]' total=40 days=10 label=sprint
//! margin-burndown view sprint
//! ```
//!
//! The drawing is four rows. The first is words: the label at the left, and at the right what is
//! left, the day, and how far the newest day is off the line (`12 left of 40 · day 6/10 · 3
//! behind`). Under it a chart three rows tall spans the plan's days: a column for each cell, as
//! tall as the work left on that day (read off the straight line between two days), green on or
//! under the line and orange above it, with the line itself dotted in grey. Stale, the block is
//! its first row alone.

use margin::vellum::color::Rgb;
use margin::vellum::pen::Pen;
use margin::vellum::plot::{column_glyph, fmt_num};
use margin::vellum::style::Style;
use margin::vellum::text::{truncate, width};
use margin::{kind, Block, Ctx, Drawn, Kind, KindSchema, Ty};

fn main() {
    margin::run_with(&[&BURNDOWN])
}

static BURNDOWN: Burndown = Burndown;

/// The kind: a line of words over a chart (the module's doc says what each shows).
struct Burndown;

/// The chart's rows under the line of words. Three: 24 heights a column, enough that a day's
/// change of a few percent shows, and the whole block stays four rows.
const CHART_ROWS: u16 = 3;

impl Kind for Burndown {
    fn schema(&self) -> KindSchema {
        kind("burndown")
            .about("work left each day against the line to zero: a line of words over a chart")
            .field("values", Ty::Nums, "work left at the end of each day, day 0 (the start) first")
            .field("total", Ty::Num, "the work at the start, 0 or more (default: the first value)")
            .field("days", Ty::Num, "the days to finish it in, at least 1 (default: the days in values)")
            .field("label", Ty::Text, "text at the left: what is burning down")
            .target()
            .actions()
    }

    fn check(&self, b: &Block) -> Result<(), String> {
        if let Some(t) = b.num("total").filter(|t| *t < 0.0) {
            return Err(format!("total is the work at the start, 0 or more; got {t}"));
        }
        if let Some(d) = b.num("days").filter(|d| *d < 1.0) {
            return Err(format!("days is at least 1; got {d}"));
        }
        Ok(())
    }

    fn rows(&self, _b: &Block, cx: &Ctx) -> u16 {
        if cx.cut {
            1
        } else {
            1 + CHART_ROWS
        }
    }

    fn draw(&self, pen: &mut Pen, b: &Block, cx: &Ctx) -> Drawn {
        let (a, p) = (cx.area, cx.p);
        let style = |t: Tone| {
            let c: Rgb = match t {
                Tone::Label | Tone::Text => p.fg,
                Tone::Dim => p.grey1,
                Tone::Ahead => p.green,
                Tone::Behind => p.orange,
                Tone::Line => p.grey0,
            };
            if t == Tone::Label {
                Style::fg(c).bold()
            } else {
                Style::fg(c)
            }
        };
        let burn = Burn::of(b);
        let mut x = a.x;
        for (s, t) in burn.head(b.s("label"), a.w) {
            x = pen.put(x, a.y, &s, style(t));
        }
        if a.h > 1 {
            let mut buf = [0u8; 4];
            for (r, row) in burn.chart(a.w, a.h - 1).iter().enumerate() {
                for (c, &(ch, t)) in row.iter().enumerate() {
                    if ch != ' ' {
                        pen.put(a.x + c as u16, a.y + 1 + r as u16, ch.encode_utf8(&mut buf), style(t));
                    }
                }
            }
        }
        Drawn::default()
    }

    fn one_line_when_stale(&self) -> bool {
        true
    }
}

/// What a cell of the drawing says; `draw` gives each its colour from the palette.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tone {
    Label,
    Text,
    Dim,
    /// A day on or under the line, and "ahead".
    Ahead,
    /// A day above the line, and "behind".
    Behind,
    /// The line to zero.
    Line,
}

/// A row of the drawing: text runs and their tones.
type Runs = Vec<(String, Tone)>;

/// A burndown's numbers, read once from the block, with what the drawing asks of them. Every
/// question has an answer for any input: no values, NaN among them (`Block::nums` never gives
/// one, a caller of `new` may), negative work (read as none left), huge numbers.
struct Burn {
    values: Vec<f64>,
    total: f64,
    days: f64,
}

impl Burn {
    fn of(b: &Block) -> Burn {
        Burn::new(b.nums("values"), b.num("total"), b.num("days"))
    }

    fn new(values: Vec<f64>, total: Option<f64>, days: Option<f64>) -> Burn {
        let first = values.iter().copied().find(|v| v.is_finite()).map(|v| v.max(0.0));
        let total = total.filter(|t| t.is_finite() && *t >= 0.0).or(first).unwrap_or(0.0);
        let drawn = values.len().saturating_sub(1) as f64;
        let days = days.filter(|d| d.is_finite() && *d >= 1.0).unwrap_or(drawn.max(1.0));
        Burn { values, total, days }
    }

    /// The day of the newest value; 0 is the start.
    fn day(&self) -> usize {
        self.values.len().saturating_sub(1)
    }

    /// The work the line to zero leaves at day `d`.
    fn ideal(&self, d: f64) -> f64 {
        (self.total * (1.0 - d / self.days)).max(0.0)
    }

    /// The newest day with a number, and the work left on it.
    fn last(&self) -> Option<(usize, f64)> {
        self.values.iter().enumerate().rev().find(|(_, v)| v.is_finite()).map(|(i, v)| (i, v.max(0.0)))
    }

    /// How far above the line the newest day is: more than 0 is behind.
    fn gap(&self) -> Option<f64> {
        self.last().map(|(i, v)| v - self.ideal(i as f64))
    }

    /// The chart's top: the work at the start, or the most left on any day if that is more.
    fn top(&self) -> f64 {
        self.values.iter().copied().filter(|v| v.is_finite()).fold(self.total, f64::max)
    }

    /// Off the line by less than this is on it: half a unit, or less for a small total.
    fn slack(&self) -> f64 {
        (self.top() / 80.0).min(0.5)
    }

    /// The days the chart spans: the plan's, or the days drawn when they ran past it.
    fn span(&self) -> f64 {
        self.days.max(self.day() as f64)
    }

    /// The work left at day `d`, read off the straight line between the two days around it;
    /// None past the newest day, and over the half of a gap next to a missing day.
    fn at(&self, d: f64) -> Option<f64> {
        if self.values.is_empty() || !(0.0..=self.day() as f64).contains(&d) {
            return None;
        }
        let i = (d.floor() as usize).min(self.day());
        let t = d - i as f64;
        let a = self.values[i];
        let b = self.values.get(i + 1).copied().unwrap_or(f64::NAN);
        match (a.is_finite(), b.is_finite()) {
            (true, true) => Some(a.max(0.0) * (1.0 - t) + b.max(0.0) * t),
            (true, false) if t < 0.5 => Some(a.max(0.0)),
            (false, true) if t >= 0.5 => Some(b.max(0.0)),
            _ => None,
        }
    }

    /// The first row, exactly `w` cells: the label at the left, the words at the right. The words
    /// give way first, longest form to shortest, so that at least the first 8 cells of the label
    /// stay (3 for the shortest form, the number left, which matters more than the rest of the label);
    /// the label is cut with an ellipsis in what is left.
    fn head(&self, label: &str, w: u16) -> Runs {
        let w = w as usize;
        let n = fmt_num;
        let sep = || (" · ".to_string(), Tone::Dim);
        let gap = self.gap().map(|g| {
            if g.abs() < self.slack() {
                ("on the line".to_string(), Tone::Ahead)
            } else if g > 0.0 {
                (format!("{} behind", n(g)), Tone::Behind)
            } else {
                (format!("{} ahead", n(-g)), Tone::Ahead)
            }
        });
        let forms: Vec<Runs> = match (self.last(), gap) {
            (Some((_, v)), Some(gap)) => {
                let left_of = (format!("{} left of {}", n(v), n(self.total)), Tone::Text);
                let day = (format!("day {}/{}", self.day(), n(self.days)), Tone::Dim);
                let left = (format!("{} left", n(v)), Tone::Text);
                vec![
                    vec![left_of.clone(), sep(), day, sep(), gap.clone()],
                    vec![left_of, sep(), gap.clone()],
                    vec![left.clone(), sep(), gap],
                    vec![left],
                ]
            }
            _ if self.total > 0.0 => {
                let todo = (format!("{} to do", n(self.total)), Tone::Text);
                let days = if self.days == 1.0 { "1 day".to_string() } else { format!("{} days", n(self.days)) };
                vec![vec![todo.clone(), sep(), (days, Tone::Dim)], vec![todo]]
            }
            _ => vec![vec![("no values".to_string(), Tone::Dim)]],
        };
        let runs_w = |r: &Runs| r.iter().map(|(s, _)| width(s)).sum::<usize>();
        let keep = |cells: usize| if label.is_empty() { 0 } else { 2 + width(label).min(cells) };
        let last = forms.last().cloned().filter(|f| runs_w(f) + keep(3) <= w);
        let words = forms.into_iter().find(|f| runs_w(f) + keep(8) <= w).or(last).unwrap_or_default();
        let ww = runs_w(&words);
        let room = w.saturating_sub(ww + if ww > 0 && !label.is_empty() { 2 } else { 0 });
        let label = truncate(label, room).into_owned();
        let pad = w.saturating_sub(width(&label) + ww);
        let mut out = vec![(label, Tone::Label), (" ".repeat(pad), Tone::Text)];
        out.extend(words);
        out
    }

    /// The chart, `h` rows of exactly `w` cells, top row first. A column a cell, its day spread
    /// evenly from the start (the first cell) to the span's end (the last); two dots of the line
    /// a cell, each at its own day, where no column covers them.
    fn chart(&self, w: u16, h: u16) -> Vec<Vec<(char, Tone)>> {
        let (w, h) = (w as usize, h as usize);
        let mut rows = vec![vec![(' ', Tone::Line); w]; h];
        let top = self.top();
        if w == 0 || h == 0 || !(top.is_finite() && top > 0.0) {
            return rows;
        }
        let span = self.span();
        let day_of = |x: usize, n: usize| if n > 1 { x as f64 / (n - 1) as f64 * span } else { 0.0 };
        let levels = (h * 8) as f64;
        for c in 0..w {
            let d = day_of(c, w);
            let Some(v) = self.at(d) else { continue };
            let e = ((v / top) * levels).round().clamp(0.0, levels) as usize;
            let e = if v > 0.0 { e.max(1) } else { e };
            let tone = if v - self.ideal(d) >= self.slack() { Tone::Behind } else { Tone::Ahead };
            for (r, row) in rows.iter_mut().enumerate() {
                let g = column_glyph(e, h - 1 - r);
                if g != ' ' {
                    row[c] = (g, tone);
                }
            }
        }
        let dots = h * 4;
        for (c, k) in (0..w).flat_map(|c| [(c, 0), (c, 1)]) {
            let d = day_of(2 * c + k, 2 * w);
            let y = ((self.ideal(d) / top) * (dots - 1) as f64).round().clamp(0.0, (dots - 1) as f64) as usize;
            let (r, sub) = (h - 1 - y / 4, 3 - y % 4);
            let (ch, t) = rows[r][c];
            if t != Tone::Line {
                continue; // a column is drawn there
            }
            let bit = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]][k][sub];
            let had = if ch == ' ' { 0 } else { ch as u32 - 0x2800 };
            rows[r][c] = (char::from_u32(0x2800 + (had | bit)).unwrap_or(' '), Tone::Line);
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use margin::lines;

    const SPRINT: &str = r#"{"values": [40, 38, 35, 33, 30, 28, 27], "total": 40, "days": 10, "label": "sprint"}"#;

    fn show(json: &str, w: u16) -> Vec<String> {
        lines(&BURNDOWN, json, w).unwrap()
    }

    fn cells(s: &str) -> usize {
        width(s)
    }

    /// Wide, at the width its words need, and too narrow for them: the words give way from the
    /// day to the bare number, the label keeps its first cells, and the chart fills the area.
    #[test]
    fn lines_at_three_widths() {
        assert_eq!(
            show(SPRINT, 60),
            vec![
                " sprint                27 left of 40 · day 6/10 · 11 behind",
                " ███▇▇▇▇▆▆▆▅▅▅▅▄▄▄▄▄▃▃▃▂▂▂▂▁▁▁▁▁▁",
                " ███████████████████████████████████⣀⣀⣀⣀⡀",
                " ███████████████████████████████████    ⠈⠉⠉⠉⠉⠑⠒⠒⠒⠒⠒⠤⠤⠤⠤⠤⣀⣀⣀"
            ]
        );
        assert_eq!(
            show(SPRINT, 30),
            vec![" sprint   27 left · 11 behind", " ██▇▇▆▅▅▄▄▃▃▂▁▁▁", " █████████████████⣀⣀", " █████████████████  ⠉⠉⠑⠒⠒⠤⠤⢄⣀"]
        );
        assert_eq!(show(SPRINT, 14), vec![" sp…  27 left", " █▇▅▄▃▁▁", " ███████⣀", " ███████ ⠉⠒⠤⣀"]);
    }

    /// No values yet: the work to do and the days, and the line alone in the chart.
    #[test]
    fn empty_values_draw_the_plan() {
        assert_eq!(
            show(r#"{"values": [], "total": 40, "days": 10, "label": "sprint"}"#, 40),
            vec![
                " sprint              40 to do · 10 days",
                " ⠉⠉⠒⠒⠒⠢⠤⠤⠤⣀⣀⣀",
                "             ⠉⠉⠉⠑⠒⠒⠒⠤⠤⠤⢄⣀⣀⣀",
                "                           ⠉⠉⠉⠒⠒⠒⠢⠤⠤⠤⣀⣀"
            ]
        );
        // no values and no total: nothing to draw a line of, and still a row of words
        assert_eq!(show(r#"{"label": "sprint"}"#, 40), vec![" sprint                       no values", "", "", ""]);
    }

    /// Huge and negative numbers come through JSON: no panic, no row wider than asked, negative
    /// work drawn as none left.
    #[test]
    fn huge_and_negative_values_through_json() {
        for json in [
            r#"{"values": [1e308, -5, 3e307, 1e308], "total": 1e308, "days": 1e308}"#,
            r#"{"values": [-40, -1e308, 0], "total": 0}"#,
            r#"{"values": [5e-324, 1e-300], "days": 1}"#,
            r#"{"values": [40, 30, 20, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], "total": 40, "days": 3}"#,
        ] {
            for w in 0..90 {
                for l in show(json, w) {
                    assert!(cells(&l) <= w as usize, "{json} at {w}: {l:?}");
                }
            }
        }
        assert_eq!(show(r#"{"values": [40, -3], "total": 40, "days": 2, "label": "s"}"#, 42)[0], " s      0 left of 40 · day 1/2 · 20 ahead");
    }

    /// NaN cannot come through JSON; `Burn` is where it would land: a missing day is a gap in the
    /// chart, the words read the newest day with a number, and every row is exactly as wide as
    /// asked.
    #[test]
    fn nan_is_a_gap() {
        let b = Burn::new(vec![40.0, f64::NAN, 30.0, f64::NAN], Some(40.0), Some(4.0));
        assert_eq!(b.at(1.0), None);
        assert_eq!(b.at(0.25), Some(40.0));
        assert_eq!(b.last(), Some((2, 30.0)));
        for w in 0..80u16 {
            let head: usize = b.head("burn", w).iter().map(|(s, _)| cells(s)).sum();
            assert_eq!(head, w as usize);
            for row in b.chart(w, 3) {
                assert_eq!(row.len(), w as usize);
            }
        }
        let all_nan = Burn::new(vec![f64::NAN; 5], Some(f64::NAN), Some(f64::NAN));
        assert_eq!((all_nan.total, all_nan.days, all_nan.last()), (0.0, 4.0, None));
        assert!(all_nan.chart(20, 3).iter().flatten().all(|c| c.0 == ' '));
    }

    /// Below the width the words need, the label is cut, then the words go; at 0, 1 and 2 cells
    /// nothing is wider than asked.
    #[test]
    fn a_too_narrow_area() {
        assert_eq!(show(SPRINT, 8), vec![" sprint", " █▅▂", " ████", " ████⠑⢄"]);
        for w in 0..4 {
            for l in show(SPRINT, w) {
                assert!(cells(&l) <= w as usize, "{w}: {l:?}");
            }
        }
    }

    /// Stale at `lines`' time, the block is its first row alone.
    #[test]
    fn stale_is_one_line() {
        let stale = r#"{"values": [40, 38, 35, 33, 30, 28, 27], "total": 40, "days": 10, "label": "sprint", "as_of": "2020-01-01T00:00:00Z", "stale_after": "1m"}"#;
        assert_eq!(show(stale, 60), vec![show(SPRINT, 60)[0].clone()]);
    }

    /// What a write would refuse, `lines` refuses: a total under 0, days under 1, a word for a
    /// number.
    #[test]
    fn a_wrong_block_is_refused() {
        let e = lines(&BURNDOWN, r#"{"total": -1}"#, 30).unwrap_err();
        assert_eq!(e, "x: total is the work at the start, 0 or more; got -1");
        let e = lines(&BURNDOWN, r#"{"days": 0.5}"#, 30).unwrap_err();
        assert_eq!(e, "x: days is at least 1; got 0.5");
        let e = lines(&BURNDOWN, r#"{"values": [1, "two"]}"#, 30).unwrap_err();
        assert!(e.contains("values must be"), "{e}");
    }

    /// A seeded fuzz: random lists (empty, negative, zero, huge, NaN and infinities for `Burn`),
    /// totals, days, labels and widths never panic, never draw a row wider than asked, and the
    /// helpers' rows are exactly as wide.
    #[test]
    fn fuzz_never_panics_and_never_overflows() {
        let mut s: u64 = 0x2545f4914f6cdd1d;
        let mut next = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let pick = |r: u64| -> f64 {
            match r % 10 {
                0 => 0.0,
                1 => -(((r >> 8) % 100) as f64),
                2 => 1e308,
                3 => ((r >> 8) % 1_000_000) as f64 / 7.0,
                _ => ((r >> 8) % 60) as f64,
            }
        };
        let labels = ["", "sprint", "a very long label for a burndown of the whole release", "日本語のラベル", "x"];
        for case in 0..400 {
            let n = (next() % 25) as usize;
            let values: Vec<f64> = (0..n).map(|_| pick(next())).collect();
            let total = if next() % 3 == 0 { None } else { Some(pick(next()).abs()) };
            let days = if next() % 3 == 0 { None } else { Some(1.0 + (next() % 40) as f64) };
            let label = labels[(next() % labels.len() as u64) as usize];
            let w = (next() % 120) as u16;
            let mut json = format!("{{\"values\": {values:?}, \"label\": {label:?}");
            if let Some(t) = total {
                json += &format!(", \"total\": {t:?}");
            }
            if let Some(d) = days {
                json += &format!(", \"days\": {d:?}");
            }
            json += "}";
            for l in lines(&BURNDOWN, &json, w).unwrap_or_else(|e| panic!("case {case}: {json}: {e}")) {
                assert!(cells(&l) <= w as usize, "case {case} at {w}: {json}: {l:?}");
            }
            // and the helpers, with what JSON cannot hold
            let mut odd = values.clone();
            for v in odd.iter_mut() {
                match next() % 6 {
                    0 => *v = f64::NAN,
                    1 => *v = f64::INFINITY,
                    2 => *v = f64::NEG_INFINITY,
                    _ => {}
                }
            }
            let b = Burn::new(odd, total.map(|t| if next() % 4 == 0 { f64::NAN } else { t }), days);
            let h = (next() % 6) as u16;
            assert_eq!(b.head(label, w).iter().map(|(s, _)| cells(s)).sum::<usize>(), w as usize, "case {case}");
            let chart = b.chart(w, h);
            assert_eq!(chart.len(), h as usize);
            assert!(chart.iter().all(|r| r.len() == w as usize), "case {case}");
        }
    }
}
