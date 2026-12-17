//! The `meter` block: what is used of a budget, drawn by vellum's meter. Meters that follow one
//! another share their columns, so a stack of them lines up. The amount is the block's `used`,
//! the sum of its `segments`, or the newest record of the dataset it is bound to; the rate
//! behind "full in 40m" is its `rate`, or the slope of its `history` or of that dataset.

use crate::components::{Ctx, Drawn};
use crate::doc::Block;
use crate::theme;
use crate::timeline::time_of;
use serde_json::Value;
use vellum::color::{Palette, Rgb};
use vellum::grid::Grid;
use vellum::layout::Rect;
use vellum::meter::{layout, rate_from, Meter, MeterStyle, Segment};
use vellum::style::Style;
use vellum::text::wrap;

/// Seconds of samples behind a rate read from `history` or a dataset: the newest quarter hour.
const RATE_WINDOW: f64 = 900.0;
/// How many of a dataset's newest records a meter reads for its amount and its rate.
pub const RECORDS: usize = 240;

/// What the schema cannot say about a meter, checked on every write.
pub fn check(b: &Block) -> Result<(), String> {
    if b.kind != "meter" {
        return Ok(());
    }
    let id = &b.id;
    for f in ["reset", "now"] {
        if let Some(v) = b.f.get(f).filter(|v| !v.is_null() && time_of(Some(v)).is_none()) {
            return Err(format!("{id}: {f} must be a time (RFC 3339 such as 2026-12-15T10:02:00Z, or unix seconds), got {v}"));
        }
    }
    if let Some(v) = b.f.get("segments").filter(|v| !v.is_null()) {
        let list = v.as_array().ok_or_else(|| format!("{id}: segments must be a list of {{label, value, color}}, got {v}"))?;
        for s in list {
            let o = s.as_object().ok_or_else(|| format!("{id}: a segment must be an object {{label, value, color}}, got {s}"))?;
            if let Some(f) = o.keys().find(|f| !["label", "value", "color"].contains(&f.as_str())) {
                return Err(format!(
                    "{id}: a segment has an unknown field {f:?}{}; its fields: label value color",
                    crate::doc::did_you_mean(f, ["label", "value", "color"])
                ));
            }
            if !o.get("label").map(|l| l.is_string()).unwrap_or(false) || !o.get("value").map(|n| n.is_number()).unwrap_or(false) {
                return Err(format!("{id}: a segment needs a label (text) and a value (a number), got {s}"));
            }
            if let Some(c) = o.get("color").filter(|c| !c.is_null()) {
                if c.as_str().and_then(|c| theme::color(&vellum::color::EVERFOREST, c)).is_none() {
                    return Err(format!("{id}: segment color {c}: a palette name (blue purple aqua orange yellow green red grey) or #rrggbb"));
                }
            }
        }
    }
    if let Some(v) = b.f.get("history").filter(|v| !v.is_null()) {
        let ok = v
            .as_array()
            .map(|a| a.iter().all(|s| s.as_array().map(|p| p.len() == 2 && time_of(p.first()).is_some() && p[1].is_number()).unwrap_or(false)))
            .unwrap_or(false);
        if !ok {
            return Err(format!("{id}: history must be a list of [time, amount] pairs (time: RFC 3339 or unix seconds), got {v}"));
        }
    }
    Ok(())
}

/// A meter block read into numbers, as of `wall`.
struct Model {
    label: String,
    used: f64,
    limit: f64,
    unit: String,
    thresholds: Vec<f64>,
    rate: Option<f64>,
    resets_in: Option<f64>,
    segments: Vec<(String, f64, Option<Rgb>)>,
    /// Why a bound dataset gave nothing.
    note: Option<String>,
}

fn model(b: &Block, p: &Palette, wall: f64) -> Model {
    let now = time_of(b.f.get("now")).unwrap_or(wall);
    let segments: Vec<(String, f64, Option<Rgb>)> =
        b.f.get("segments")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .map(|s| {
                        (
                            s["label"].as_str().unwrap_or("").to_string(),
                            s["value"].as_f64().unwrap_or(f64::NAN),
                            s["color"].as_str().and_then(|c| theme::color(p, c)),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
    let mut samples: Vec<(f64, f64)> =
        b.f.get("history")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|s| Some((time_of(s.get(0))?, s.get(1)?.as_f64()?))).collect())
            .unwrap_or_default();
    let mut used = b.num("used");
    let mut note = None;
    if let Some(name) = b.opt("data") {
        let snap = crate::data::current();
        match snap.get(name) {
            Err(why) => note = Some(why),
            Ok(set) if set.records.is_empty() => note = Some(format!("dataset {name:?} has no records yet")),
            Ok(set) => {
                // a record is the amount itself, or an object holding it under `y`
                let field = b.opt("y").unwrap_or("used");
                let amount = |r: &Value| r.as_f64().or_else(|| r.get(field).and_then(|v| v.as_f64()));
                let time = b.opt("x").unwrap_or("t");
                used = set.records.iter().rev().find_map(amount).or(used);
                samples = set.records.iter().filter_map(|r| Some((crate::data::time_of(r, time)?, amount(r)?))).collect();
            }
        }
    }
    let sum: f64 = segments.iter().map(|s| s.1).filter(|v| v.is_finite() && *v > 0.0).sum();
    Model {
        label: b.s("label").to_string(),
        used: used.unwrap_or(if segments.is_empty() { f64::NAN } else { sum }),
        limit: b.num("limit").unwrap_or(f64::NAN),
        unit: b.s("unit").to_string(),
        thresholds: b.f.get("thresholds").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_f64()).collect()).unwrap_or_default(),
        // the block's rate is a minute's; vellum's is a second's
        rate: b.num("rate").map(|r| r / 60.0).or_else(|| rate_from(&samples, RATE_WINDOW)),
        resets_in: time_of(b.f.get("reset")).map(|t| t - now).filter(|s| *s >= 0.0),
        segments,
        note,
    }
}

/// The meters that share columns with `b`: the run of `meter` siblings around it.
fn group<'a>(cx: &'a Ctx, b: &'a Block) -> Vec<&'a Block> {
    let siblings: &[Block] = cx.doc.parent_of(&b.id).map(|p| p.children.as_slice()).unwrap_or(cx.doc.blocks.as_slice());
    let Some(at) = siblings.iter().position(|c| c.id == b.id) else { return vec![b] };
    let from = (0..at).rev().take_while(|i| siblings[*i].kind == "meter").last().unwrap_or(at);
    siblings[from..].iter().take_while(|c| c.kind == "meter").collect()
}

pub fn draw(cx: &Ctx, b: &Block, w: u16, ind: u16) -> Drawn {
    let (p, g0) = (cx.p, cx.p.bg0);
    let st = MeterStyle::new(p);
    let cw = w.saturating_sub(ind + 1);
    let blocks = group(cx, b);
    let models: Vec<Model> = blocks.iter().map(|m| model(m, p, cx.wall)).collect();
    let segments: Vec<Vec<Segment>> =
        models.iter().map(|m| m.segments.iter().map(|s| Segment { label: &s.0, value: s.1, color: s.2 }).collect()).collect();
    let meters: Vec<Meter> = models
        .iter()
        .zip(&segments)
        .map(|(m, segs)| Meter {
            label: &m.label,
            used: m.used,
            limit: m.limit,
            unit: &m.unit,
            thresholds: &m.thresholds,
            rate: m.rate,
            resets_in: m.resets_in,
            segments: segs,
        })
        .collect();
    let at = blocks.iter().position(|m| m.id == b.id).unwrap_or(0);
    let (Some(me), Some(mine)) = (meters.get(at), models.get(at)) else { return Drawn::default() };
    let cols = layout(&meters, cw);
    // a dataset that gave nothing says so under the meter, as a bound plot does in its place
    let note: Vec<String> = mine.note.as_deref().map(|n| wrap(n, cw.max(8) as usize)).unwrap_or_default().into_iter().take(3).collect();
    let rows = me.rows(&cols);
    let mut g = Grid::new(w, rows + note.len() as u16);
    let a = g.area();
    g.fill(a, Style::default().on(g0));
    me.draw(&mut g.pen(g0, a), Rect::new(ind, 0, cw, rows), &cols, &st);
    for (i, l) in note.iter().enumerate() {
        g.put(ind, rows + i as u16, l, Style::fg(p.grey1).on(g0).italic());
    }
    // the time to the reset counts down by itself
    let tick = mine.resets_in.map(|s| if s < 60.0 { 1.0 } else { 30.0 });
    Drawn { grid: Some(g), tick, ..Default::default() }
}
