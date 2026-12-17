//! monitor: the timeline and the budget meters on sample data at a fixed time, one screen
//! with every size on it: 96 cells across the top, then 46, 28 and 18 side by side (the
//! narrowest shows what each becomes with no room for a chart or a bar).
//!
//!     cargo run -p vellum --example monitor               # prints and exits
//!     tools/shot -o monitor.png --size 100x48 -- monitor --hold   # --hold: stay up until stdin closes
//!
//! It reads no clock and no terminal size: `NOW` is the moment the sample is drawn at, so a
//! render of it in the real terminal is the same every run. `tools/check --shots` compares it
//! with `tests/shot/monitor.png` and `monitor-zellij.png`.

use vellum::anim::Motion;
use vellum::color::EVERFOREST;
use vellum::layout::Rect;
use vellum::meter::{draw_group, group_rows, Meter, MeterStyle, Segment};
use vellum::style::Style;
use vellum::timeline::{Lane, Span, Status, Timeline, TimelineStyle, Window};
use vellum::Grid;

/// The sample's "now", in seconds since its run began: 47 minutes in.
const NOW: f64 = 47.0 * 60.0;

fn span(label: &'static str, start_min: f64, end_min: Option<f64>, status: Status) -> Span<'static> {
    Span { label, start: start_min * 60.0, end: end_min.map(|m| m * 60.0), status }
}

fn lanes() -> Vec<Lane<'static>> {
    use Status::*;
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

/// One column of the screen: a caption, the timeline, the meters. Returns the rows it took.
fn column(g: &mut Grid, x: u16, y: u16, w: u16, max_lanes: u16, selected: Option<(usize, usize)>) -> u16 {
    let p = &EVERFOREST;
    let clip = g.area();
    let lanes = lanes();
    g.put(x, y, &format!("{w} cells"), Style::fg(p.grey0).on(p.bg0));
    let tl = Timeline { window: Window::Last(45.0 * 60.0), motion: Motion::off(), max_lanes, selected, ..Timeline::new(&lanes, NOW) };
    let mut rows = 2;
    tl.draw(&mut g.pen(p.bg0, clip), Rect::new(x, y + rows, w, tl.rows(w)), &TimelineStyle::new(p));
    rows += tl.rows(w) + 1;
    let segments = [
        Segment { label: "lead", value: 212e3, color: None },
        Segment { label: "researcher", value: 141e3, color: None },
        Segment { label: "builder", value: 96e3, color: None },
        Segment { label: "tester", value: 58e3, color: None },
    ];
    let meters = [
        Meter {
            thresholds: &[750e3, 900e3],
            rate: Some(180.0),
            resets_in: Some(4800.0),
            segments: &segments,
            ..Meter::new("tokens", 507e3, 1e6, "tok")
        },
        Meter { thresholds: &[160e3], ..Meter::new("context", 91e3, 200e3, "tok") },
        Meter { thresholds: &[15.0], rate: Some(0.004), ..Meter::new("cost", 16.4, 20.0, "$") },
        Meter { thresholds: &[40.0], resets_in: Some(6.0 * 86400.0), ..Meter::new("weekly", 52.5, 50.0, "h") },
    ];
    let h = group_rows(&meters, w);
    draw_group(&mut g.pen(p.bg0, clip), Rect::new(x, y + rows, w, h), &meters, &MeterStyle::new(p));
    rows + h
}

fn main() {
    let hold = std::env::args().any(|a| a == "--hold");
    let p = &EVERFOREST;
    let mut g = Grid::new(100, 60);
    g.fill(g.area(), Style::default().on(p.bg0));
    let top = column(&mut g, 2, 1, 96, 12, Some((1, 1)));
    let y = top + 3;
    let below = [column(&mut g, 2, y, 46, 12, None), column(&mut g, 50, y, 28, 3, None), column(&mut g, 80, y, 18, 12, None)];
    let rows = y + below.into_iter().max().unwrap_or(0) + 1;
    let mut out = Grid::new(100, rows);
    let area = out.area();
    out.blit(&g, 0, rows, 0, 0, area);
    print!("{}", out.to_ansi());
    if hold {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
    }
}
