//! The `timeline` block and its `span` children: who ran when, a lane a name, drawn by vellum's
//! timeline. The block holds the options and draws the whole chart; each span is a block of its
//! own with no rows, so the focus walks the spans, a span's actions and `target` fire like any
//! row's (the event carries the span's id and a snapshot of it), and `margin set` changes one
//! span without rewriting the others.

use crate::components::{Ctx, Drawn};
use crate::doc::Block;
use crate::select::short;
use crate::util::{local_hm, parse_rfc3339};
use serde_json::Value;
use vellum::grid::Grid;
use vellum::layout::Rect;
use vellum::style::Style;
use vellum::text::{truncate, width, wrap};
use vellum::timeline::{dur_short, Lane, Span, Status, Timeline, TimelineStyle, Window, STATUSES};

/// The most lanes a timeline draws when its `rows` does not say: the rest are counted.
const ROWS: u16 = 12;
/// Rows of a focused span's detail under the chart.
const DETAIL_ROWS: usize = 4;

/// A time as board fields write it: RFC 3339 text, or unix seconds.
pub fn time_of(v: Option<&Value>) -> Option<f64> {
    let v = v?;
    v.as_f64().filter(|t| t.is_finite()).or_else(|| v.as_str().and_then(parse_rfc3339))
}

/// A `window` as seconds: `45s`, `30m`, `2h`, `1d`, or several in a row (`1h30m`). `fit` and
/// nothing are no window: the chart holds every span.
pub fn window_secs(text: &str) -> Result<Option<f64>, String> {
    let t = text.trim();
    if t.is_empty() || t == "fit" {
        return Ok(None);
    }
    let bad = || format!("window {text:?}: a length of time such as 90s, 30m, 2h, 1d or 1h30m, or fit");
    let (mut total, mut digits) = (0.0, String::new());
    for c in t.chars() {
        if c.is_ascii_digit() || c == '.' {
            digits.push(c);
            continue;
        }
        let unit = match c {
            's' => 1.0,
            'm' => 60.0,
            'h' => 3600.0,
            'd' => 86400.0,
            _ => return Err(bad()),
        };
        total += digits.parse::<f64>().map_err(|_| bad())? * unit;
        digits.clear();
    }
    if !digits.is_empty() || total <= 0.0 || !total.is_finite() {
        return Err(bad());
    }
    Ok(Some(total))
}

/// A span's status: what it says, else running while it has no end and ok once it has one.
fn status_of(span: &Block) -> Status {
    Status::parse(span.s("status")).unwrap_or(if time_of(span.f.get("end")).is_some() { Status::Ok } else { Status::Running })
}

/// What the schema cannot say about a timeline, a span and where each may sit, checked on
/// every write.
pub fn check(b: &Block, parent: Option<&Block>) -> Result<(), String> {
    let id = &b.id;
    let time = |f: &str| match b.f.get(f).filter(|v| !v.is_null()) {
        Some(v) if time_of(Some(v)).is_none() => {
            Err(format!("{id}: {f} must be a time (RFC 3339 such as 2026-12-15T10:02:00Z, or unix seconds), got {v}"))
        }
        _ => Ok(()),
    };
    match (b.kind.as_str(), parent.map(|p| p.kind.as_str())) {
        ("span", Some("timeline")) => {
            if b.f.get("start").filter(|v| !v.is_null()).is_none() {
                return Err(format!("{id}: a span needs a start (RFC 3339 or unix seconds): start=$(date -u +%FT%TZ)"));
            }
            time("start")?;
            time("end")
        }
        ("span", _) => Err(format!("{id}: a span belongs inside a timeline (add it with the timeline as its parent)")),
        (other, Some("timeline")) => Err(format!("{id}: a timeline holds only spans, not a {other}")),
        ("timeline", _) => {
            window_secs(b.s("window")).map_err(|e| format!("{id}: {e}"))?;
            if let Some(n) = b.f.get("rows").filter(|v| !v.is_null()) {
                if n.as_u64().filter(|n| (1..=200).contains(n)).is_none() {
                    return Err(format!("{id}: rows must be a number of lanes, 1 to 200, got {n}"));
                }
            }
            time("now")
        }
        _ => Ok(()),
    }
}

/// The chart's lanes: the names `lanes` lists, in that order, then every other lane in the
/// order its first span appears. Each with its spans as (block, start, end, status).
fn lanes_of(b: &Block) -> Vec<(String, Vec<&Block>)> {
    let mut out: Vec<(String, Vec<&Block>)> = b.strs("lanes").into_iter().map(|l| (l, Vec::new())).collect();
    for s in b.children.iter().filter(|c| c.kind == "span") {
        let lane = s.s("lane");
        match out.iter_mut().find(|(l, _)| l == lane) {
            Some(l) => l.1.push(s),
            None => out.push((lane.to_string(), vec![s])),
        }
    }
    out
}

/// A span has no rows of its own: its timeline draws it. It is a block so that it takes the
/// focus and carries its own actions.
pub fn draw_span() -> Drawn {
    Drawn::default()
}

/// The chart. Under it, while one of its spans has the focus, that span in full: its label,
/// how it stands, how long it ran and when, and its `detail`.
pub fn draw(cx: &Ctx, b: &Block, w: u16, ind: u16) -> Drawn {
    let (p, g0) = (cx.p, cx.p.bg0);
    let st = TimelineStyle::new(p);
    let now = time_of(b.f.get("now")).unwrap_or(cx.wall);
    let groups = lanes_of(b);
    let lanes: Vec<Lane> = groups
        .iter()
        .map(|(name, spans)| Lane {
            label: name,
            spans: spans
                .iter()
                .map(|s| Span {
                    label: s.s("text"),
                    start: time_of(s.f.get("start")).unwrap_or(f64::NAN),
                    end: time_of(s.f.get("end")),
                    status: status_of(s),
                })
                .collect(),
        })
        .collect();
    let picked =
        cx.focused.and_then(|f| groups.iter().enumerate().find_map(|(li, (_, spans))| spans.iter().position(|s| s.id == f).map(|si| (li, si))));
    let tl = Timeline {
        window: window_secs(b.s("window")).ok().flatten().map(Window::Last).unwrap_or(Window::Fit),
        // a pinned `now` is a picture of one moment: nothing in it moves
        motion: if b.f.contains_key("now") { vellum::anim::Motion::off() } else { cx.m },
        max_lanes: b.num("rows").map(|n| n.clamp(1.0, 200.0) as u16).unwrap_or(ROWS),
        selected: picked,
        ..Timeline::new(&lanes, now)
    };
    let cw = w.saturating_sub(ind + 1);
    let rows = tl.rows(cw);
    // the focused span in full, under the chart: its label and how it stands on one line when
    // they fit, then its detail
    let mut full: Vec<Vec<(String, Style)>> = Vec::new();
    if let Some((li, si)) = picked {
        let s = groups[li].1[si];
        let (start, end) = (time_of(s.f.get("start")), time_of(s.f.get("end")));
        let status = status_of(s);
        let mut facts = vec![status.name().to_string()];
        if let Some(t0) = start {
            facts.push(dur_short(end.unwrap_or(now) - t0));
            facts.push(format!("{}–{}", local_hm(t0), end.map(local_hm).unwrap_or_else(|| "now".into())));
        }
        let head = (if s.s("text").is_empty() { s.id.clone() } else { s.s("text").to_string() }, Style::fg(p.fg).on(g0).bold());
        let facts = (facts.join(" · "), Style::fg(st.look(status).color).on(g0));
        if width(&head.0) + 2 + width(&facts.0) <= cw as usize {
            full.push(vec![head, ("  ".into(), Style::default().on(g0)), facts]);
        } else {
            full.push(vec![(truncate(&head.0, cw as usize).into_owned(), head.1)]);
            full.push(vec![facts]);
        }
        for l in s.opt("detail").map(|d| wrap(d.trim_end(), cw.max(8) as usize)).unwrap_or_default().into_iter().take(DETAIL_ROWS) {
            full.push(vec![(l, Style::fg(p.grey1).on(g0).italic())]);
        }
    }
    let mut g = Grid::new(w, rows + full.len() as u16);
    let a = g.area();
    g.fill(a, Style::default().on(g0));
    let lay = tl.draw(&mut g.pen(g0, a), Rect::new(ind, 0, cw, rows), &st);
    // the focus caret, where the scene draws a row's: on the span's lane and on its lines
    let caret = Style::fg(p.purple).on(g0);
    if let Some((_, y)) = picked.and_then(|(li, _)| lay.lanes.iter().find(|(l, _)| *l == li)) {
        g.put(0, *y, "▌", caret);
    }
    for (i, line) in full.iter().enumerate() {
        let y = rows + i as u16;
        g.put(0, y, "▌", caret);
        let mut x = ind;
        for (text, style) in line {
            x = g.put_clipped(x, y, text, *style, Rect::new(ind, y, cw, 1));
        }
    }
    // a click on a bar or its label selects the span; a second opens its target
    let mut buttons = Vec::new();
    if cx.mouse {
        for h in &lay.hits {
            if let Some(s) = groups.get(h.lane).and_then(|l| l.1.get(h.span)) {
                buttons.push((h.x, h.y, h.w, short("open", &s.id, None)));
            }
        }
    }
    // a breathing edge asks for frames; a growing bar and its elapsed time for the clock
    let tick = if lay.animates { Some(0.125) } else { lay.period };
    Drawn { grid: Some(g), tick, buttons, ..Default::default() }
}

/// The statuses a span takes, for the schema.
pub const SPAN_STATUSES: &[&str] = &STATUSES;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_parse_as_lengths_of_time() {
        assert_eq!(window_secs("30m"), Ok(Some(1800.0)));
        assert_eq!(window_secs("1h30m"), Ok(Some(5400.0)));
        assert_eq!(window_secs("90s"), Ok(Some(90.0)));
        assert_eq!(window_secs("2d"), Ok(Some(172800.0)));
        assert_eq!(window_secs(""), Ok(None));
        assert_eq!(window_secs("fit"), Ok(None));
        for bad in ["30", "m", "30 minutes", "-5m", "0m", "1x"] {
            assert!(window_secs(bad).unwrap_err().contains("a length of time"), "{bad}");
        }
    }
}
