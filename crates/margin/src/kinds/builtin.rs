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
use serde_json::Value;
use vellum::color::Palette;
use vellum::parts;
use vellum::pen::Pen;
use vellum::strip::{self, Lane, Look, Step, COLS_MAX};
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

/// Who did what, in which order: lanes of steps on shared columns (vellum's `strip`).
pub(super) struct Strip;

/// The looks a step may name, in the order `margin schema strip` lists them.
const LOOKS: [(&str, Look); 4] = [("act", Look::Act), ("soft", Look::Soft), ("solid", Look::Solid), ("say", Look::Say)];

/// A strip block's lanes, drawn in `p`. `check` has refused what this would misread.
fn strip_lanes<'a>(b: &'a Block, p: &Palette) -> Vec<Lane<'a>> {
    let list = |v: &'a Value, k: &str| v[k].as_array().map(Vec::as_slice).unwrap_or_default();
    let lanes = b.f.get("lanes").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    lanes
        .iter()
        .map(|l| Lane {
            name: l["name"].as_str().unwrap_or(""),
            steps: list(l, "steps")
                .iter()
                .map(|s| {
                    let look = LOOKS.iter().find(|(n, _)| s["look"].as_str() == Some(n)).map_or(Look::Act, |(_, l)| *l);
                    let rest = match look {
                        Look::Act => p.blue,
                        Look::Soft => p.yellow,
                        Look::Solid => p.green,
                        Look::Say => p.fg,
                    };
                    let col = |k: &str| s[k].as_u64().map(|n| n.min(u16::MAX as u64) as u16);
                    let from = col("at").unwrap_or(0);
                    Step {
                        from,
                        to: col("to").unwrap_or(from.saturating_add(1)),
                        text: s["text"].as_str().unwrap_or(""),
                        look,
                        ink: components::tone(p, s["tone"].as_str().unwrap_or(""), rest),
                    }
                })
                .collect(),
        })
        .collect()
}

/// A strip's steps in order, for a text form: the number (steps of one moment share it), the lane
/// and the words.
pub(crate) fn strip_steps(b: &Block) -> Vec<(usize, String, String)> {
    let lanes = strip_lanes(b, &vellum::color::EVERFOREST);
    strip::in_order(&lanes).into_iter().map(|(n, lane, s)| (n, lane.to_string(), s.text.to_string())).collect()
}

impl Kind for Strip {
    fn schema(&self) -> KindSchema {
        KindSchema::row("strip")
    }
    fn check(&self, b: &Block) -> Result<(), String> {
        let lanes = b.f.get("lanes").and_then(Value::as_array).filter(|l| !l.is_empty()).ok_or("lanes must be a list of {name, steps}")?;
        for l in lanes {
            let name = l["name"].as_str().ok_or("each lane needs a name")?;
            let steps = l["steps"].as_array().ok_or_else(|| format!("lane {name:?}: steps must be a list of {{at, to?, text, look?, tone?}}"))?;
            let mut end = 0;
            for s in steps {
                let text = s["text"].as_str().unwrap_or("");
                let at = s["at"].as_u64().filter(|n| *n < COLS_MAX as u64);
                let at = at.ok_or_else(|| format!("lane {name:?}, step {text:?}: at must be a column from 0 to {}", COLS_MAX - 1))?;
                let to = if s["to"].is_null() { Some(at + 1) } else { s["to"].as_u64() };
                let to = to
                    .filter(|t| *t > at && *t <= COLS_MAX as u64)
                    .ok_or_else(|| format!("lane {name:?}, step {text:?}: to must be a column after at"))?;
                if at < end {
                    return Err(format!("lane {name:?}, step {text:?} starts at {at}, before the step in front of it ends ({end})"));
                }
                end = to;
                if let Some(t) = s["tone"].as_str().filter(|t| !crate::doc::TONES.contains(t)) {
                    return Err(format!("lane {name:?}, step {text:?}: tone {t:?} is none of {}", crate::doc::TONES.join(" ")));
                }
                if let Some(k) = s["look"].as_str().filter(|k| !LOOKS.iter().any(|(n, _)| n == k)) {
                    return Err(format!("lane {name:?}, step {text:?}: look {k:?} is none of act soft solid say"));
                }
            }
        }
        Ok(())
    }
    fn rows(&self, b: &Block, cx: &Ctx) -> u16 {
        strip::height(&strip_lanes(b, cx.p), cx.area.w)
    }
    fn draw(&self, pen: &mut Pen, b: &Block, cx: &Ctx) -> Drawn {
        let p = cx.p;
        strip::draw(pen, cx.area, &strip_lanes(b, p), &strip::Inks { name: p.grey2, text: p.fg, dark: p.bg0 });
        Drawn::default()
    }
    fn focusable(&self, _b: &Block) -> bool {
        false
    }
}

impl Builtin for Strip {}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(k: &dyn Kind, block: &str, w: u16) -> Result<Vec<String>, String> {
        crate::kinds::drawn(k, k.schema(), block, w)
    }

    const RACE: &str = r#"{"lanes": [
        {"name": "cli", "steps": [{"at": 0, "text": "add"}, {"at": 1, "text": "stop", "tone": "red"}, {"at": 2, "text": "finds nothing", "look": "say"}]},
        {"name": "daemon", "steps": [{"at": 0, "to": 2, "text": "starting", "look": "soft"}, {"at": 2, "text": "up", "look": "solid"}]}]}"#;

    /// A strip is a row a lane where its words fit and a numbered list where they do not.
    #[test]
    fn a_strip_block_draws_its_lanes_or_a_list() {
        let at = |w| lines(&Strip, RACE, w).unwrap();
        assert_eq!(at(46), [" cli    ▐add───▌ ▐stop───▌  finds nothing", " daemon  starting           up"]);
        assert_eq!(at(26), [" 1 cli    ▐ add", "   daemon █ starting", " 2 cli    ▐ stop", " 3 cli    ▐ finds nothing", "   daemon █ up"]);
        for w in 0..120 {
            lines(&Strip, RACE, w).unwrap();
        }
    }

    /// A write that would draw something other than it says is refused, and the message names the
    /// lane and the step.
    #[test]
    fn a_strip_refuses_steps_it_cannot_place() {
        let err = |lanes: &str| lines(&Strip, &format!(r#"{{"lanes": {lanes}}}"#), 60).unwrap_err();
        assert_eq!(err("[]"), "x: lanes must be a list of {name, steps}");
        assert_eq!(err(r#"[{"steps": []}]"#), "x: each lane needs a name");
        let step = |s: &str| err(&format!(r#"[{{"name": "a", "steps": [{s}]}}]"#));
        assert!(step(r#"{"text": "t"}"#).contains(r#"step "t": at must be a column"#));
        assert!(step(r#"{"at": 64, "text": "t"}"#).contains("from 0 to 63"));
        assert!(step(r#"{"at": 3, "to": 3, "text": "t"}"#).contains("to must be a column after at"));
        assert!(step(r#"{"at": 0, "to": 2, "text": "t"}, {"at": 1, "text": "u"}"#).contains(r#"step "u" starts at 1, before"#));
        assert!(step(r#"{"at": 0, "text": "t", "look": "loud"}"#).contains("act soft solid say"));
        assert!(step(r#"{"at": 0, "text": "t", "tone": "mauve"}"#).contains(r#"tone "mauve" is none of"#));
    }
}
