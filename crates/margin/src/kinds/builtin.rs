//! margin's own kinds that draw through the trait a builder's kind implements (kinds.rs): the
//! proof that the path a builder takes is the one margin's own rows take. Always present, and
//! looked up before the registry; never registered (`run_with` registers a builder's kinds only).
//!
//! Their schema rows stay in `doc::SCHEMA`, where `margin schema` keeps their order and text;
//! `schema()` hands that row back as a `KindSchema`, read by nothing at run time and by the test
//! that holds the two to one name. They read the pane's own context (`Ctx::inner`): `progress`
//! counts a section's todos in the document and eases toward the value the pane animates.

use super::{Builtin, Ctx, Drawn, Kind, KindSchema};
use crate::components::{self, icon, TX};
use crate::doc::Block;
use crate::util::parse_rfc3339;
use vellum::parts;
use vellum::pen::Pen;
use vellum::style::Style;
use vellum::text::{truncate, width};
use vellum::widgets;

/// The row's whole width as the pane gave it: the area runs from the indent to one cell short of
/// it (`components::draw_trait`). The built-ins lay out on it as their arms of `draw_kind` did.
fn grid_w(cx: &Ctx) -> u16 {
    cx.area.x + cx.area.w + 1
}

/// The most steps a counted progress row draws as segments, one a step.
const SEGMENTS_MAX: usize = 24;

/// A bar: a section's done todos (`of`), or a value from 0 to 1.
pub(super) struct Progress;

impl Kind for Progress {
    fn schema(&self) -> KindSchema {
        KindSchema::row("progress")
    }
    fn draw(&self, pen: &mut Pen, b: &Block, cx: &Ctx) -> Drawn {
        let (p, ind, w, y) = (cx.p, cx.area.x, grid_w(cx), cx.area.y);
        let (done, total) = components::progress_counts(cx.inner.doc, cx.inner, b);
        let target = if total > 0 { done as f32 / total as f32 } else { b.num("value").unwrap_or(0.0) as f32 };
        let v = cx.inner.progress.get(&b.id).copied().unwrap_or(target);
        let label = b.s("label");
        let mut x = ind;
        if !label.is_empty() {
            x = pen.put(x, y, label, Style::fg(p.grey1)) + 1;
        }
        let tail = if total > 0 { format!("{done}/{total}") } else { String::new() };
        // counted steps: one thin segment a step, done in green and the rest faint, and the count
        // beside them (with a percent too it said the same thing twice). Past SEGMENTS_MAX steps a
        // segment would be under a cell, and the bar below takes over
        if total > 0 && total <= SEGMENTS_MAX {
            let room = w.saturating_sub(x + width(&tail) as u16 + 3);
            let seg = ((room + 1) / total as u16).saturating_sub(1).clamp(1, 6);
            let mut sx = x;
            for i in 0..total {
                let c = if i < done { p.green } else { p.bg3 };
                sx = pen.put(sx, y, &"━".repeat(seg as usize), Style::fg(c)) + 1;
            }
            pen.put(sx + 1, y, &tail, Style::fg(if done >= total { p.green } else { p.fg }).bold());
            return Drawn::default();
        }
        let pct = format!("{:>3}%", (target * 100.0).round() as i32);
        let bw = w.saturating_sub(x + width(&tail) as u16 + width(&pct) as u16 + 5);
        parts::progress_bar(&mut pen.on(p.bg2), x, y, bw, v, parts::Ramp { from: p.green, to: p.aqua });
        let mut tx = x + bw + 2;
        if !tail.is_empty() {
            tx = pen.put(tx, y, &tail, Style::fg(p.fg).bold()) + 1;
        }
        let pc = if target >= 1.0 { p.green } else { p.grey1 };
        pen.put(tx, y, &pct, Style::fg(pc));
        Drawn::default()
    }
    fn focusable(&self, _b: &Block) -> bool {
        false
    }
    fn one_line_when_stale(&self) -> bool {
        true
    }
}

impl Builtin for Progress {}

/// Elapsed since, or left until: a clock that redraws every second.
pub(super) struct Timer;

impl Kind for Timer {
    fn schema(&self) -> KindSchema {
        KindSchema::row("timer")
    }
    fn draw(&self, pen: &mut Pen, b: &Block, cx: &Ctx) -> Drawn {
        let (p, ind, w, y) = (cx.p, cx.area.x, grid_w(cx), cx.area.y);
        let (secs, over) = if let Some(u) = b.opt("until").and_then(parse_rfc3339) {
            let left = (u - cx.wall).ceil() as i64;
            (left, left < 0)
        } else {
            let s = b.opt("since").and_then(parse_rfc3339).unwrap_or(cx.wall);
            ((cx.wall - s).floor() as i64, false)
        };
        let col = if over { p.red } else { p.grey2 };
        let value = parts::clock_text(secs);
        let x = pen.put(ind, y, icon::CLOCK, Style::fg(col));
        let label = b.s("label");
        // labelled, it lays out as a status row: the label in the status text's column, the
        // value in its result column, so a run of checks and timers shares two left edges
        let vx = if label.is_empty() {
            x + 1
        } else {
            // a label wider than the text column pushes the value along, as a long command
            // does; it is cut only where the value would otherwise leave the row
            let room = (w.saturating_sub(ind + TX + 2 + width(&value) as u16) as usize).max(components::status_text_width(w, ind));
            let label = truncate(label, room);
            pen.put(ind + TX, y, &label, Style::fg(p.grey2));
            components::status_result_x(w, ind, width(&label) as u16)
        };
        pen.put(vx, y, &value, Style::fg(col).bold_if(over));
        Drawn { tick: Some(1.0) }
    }
    fn focusable(&self, _b: &Block) -> bool {
        false
    }
    fn one_line_when_stale(&self) -> bool {
        true
    }
}

impl Builtin for Timer {
    /// Its value is placed after the label, which may push it past the area to the grid's last
    /// cell (and past the grid, cut there with no …), as its arm of `draw_kind` drew it (read and
    /// rendered: `margin render --width 46` of tests/shot/boards/columns.json). Kept so no
    /// picture moves here; cutting it inside the row is a change of its own.
    fn reaches_edge(&self) -> bool {
        true
    }
}

/// A horizontal line, a label inset at its left: a break between parts of a dashboard.
pub(super) struct Rule;

impl Kind for Rule {
    fn schema(&self) -> KindSchema {
        KindSchema::row("rule")
    }
    fn draw(&self, pen: &mut Pen, b: &Block, cx: &Ctx) -> Drawn {
        let a = cx.area;
        widgets::rule(pen, a.x, a.y, a.w, b.s("text"), &crate::theme::current());
        Drawn::default()
    }
    fn focusable(&self, _b: &Block) -> bool {
        false
    }
}

impl Builtin for Rule {
    /// A labeled rule is a heading: it keeps a blank row above itself, like a section, unless it
    /// leads its list or a prose section spaces it (`prose_gap`). Its neighbours decide, which a
    /// public `rows`/`draw` cannot see, so it is this crate-private member.
    fn lead(&self, cx: &crate::components::Ctx, b: &Block, depth: usize, first: bool) -> u16 {
        let (par, prev) = components::family(cx, b);
        components::prose_gap(par, prev, b).unwrap_or((depth == 0 && !first && !b.s("text").is_empty()) as u16)
    }
}
