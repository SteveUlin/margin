//! plots: the plot fixture. Six plots on one page, drawn with the marks the first argument asks
//! for, so a render of it in the real terminal (tools/shot) shows the same plots as pixels and
//! as cells, and what the image layer does when they scroll and change.
//!
//!     cargo run -p vellum --example plots                 # auto: pixels where the terminal shows images
//!     cargo run -p vellum --example plots -- cells        # or: pixels
//!     tools/shot -o plots.png --size 100x36 -- plots pixels
//!     cargo run --release -p vellum --example plots -- --measure 90x8   # what each kind of marks costs
//!
//! Keys: `q` quits. `j` and `k` scroll the page a row: a picture half under the header is cut
//! there, and moving costs a placement, no pixels. `n` steps the data: every picture changes in
//! place. `m` switches between pixels and cells.
//!
//! How to read a render: line 1 says which marks were chosen and why. In pixels, every y label
//! must sit level with a grid line, every x label under its tick, the columns over their names,
//! and no edge of a picture may show against the ground around it.

use std::time::Instant;
use vellum::color::{Rgb, EVERFOREST};
use vellum::grid::{diff, repaints, Grid};
use vellum::image::{kitty_probe, Layer, Picture, Placed, Reported};
use vellum::input::{Event, Key, Parser};
use vellum::layout::Rect;
use vellum::plot::{Bar, Bounds, CellPx, Choice, ColumnChart, Histogram, LinePlot, Marker, Marks, PlotStyle, Render, Scatter, Series, XAxis};
use vellum::run::{self, App, Frame, Next, Screen};
use vellum::style::Style;
use vellum::term::{Modes, Terminal};

const GROUND: Rgb = EVERFOREST.bg0;
/// Rows of the page; the screen shows a window of it under a two-row header.
const PAGE_ROWS: u16 = 33;

/// A value in 0..1 that depends only on `n`: the fixture's data never changes between runs.
fn noise(n: u64) -> f64 {
    let z = n.wrapping_add(0x9e37_79b9_7f4a_7c15).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    ((z ^ (z >> 29)).wrapping_mul(0x94d0_49bb_1331_11eb) >> 11) as f64 / (1u64 << 53) as f64
}

/// The data behind the six plots at one `step`; stepping shifts the series a point along.
struct Data {
    p99: Vec<f64>,
    p50: Vec<f64>,
    queue: Vec<f64>,
    points: Vec<(f64, f64)>,
    runs: Vec<f64>,
    samples: Vec<f64>,
}

impl Data {
    fn at(step: usize) -> Data {
        let wave = |i: usize, period: f64| (i as f64 * std::f64::consts::TAU / period).sin();
        let latency = |i: usize| 16.0 + 6.0 * wave(i, 37.0) + 5.0 * noise(i as u64) + if i % 29 == 17 { 22.0 } else { 0.0 };
        let (from, n) = (step, 96);
        Data {
            p99: (from..from + n).map(|i| if i % 53 == 40 { f64::NAN } else { latency(i) }).collect(),
            p50: (from..from + n).map(|i| 7.0 + 2.5 * wave(i, 37.0) + 2.0 * noise(i as u64 + 1000)).collect(),
            queue: (from..from + n).map(|i| (40.0 + 35.0 * wave(i, 61.0) + 12.0 * noise(i as u64 + 2000)).max(0.0)).collect(),
            points: (from..from + 140)
                .map(|i| {
                    let x = 100.0 * noise(i as u64 + 3000);
                    (x, 0.02 * x * x + 60.0 * noise(i as u64 + 4000))
                })
                .collect(),
            runs: (from..from + 7).map(|i| (4.0 + 14.0 * noise(i as u64 + 5000)).round()).collect(),
            samples: (from..from + 400)
                .map(|i| 50.0 + 60.0 * (noise(i as u64 + 6000) + noise(i as u64 + 7000) + noise(i as u64 + 8000) - 1.5))
                .collect(),
        }
    }
}

/// The plots drawn: the page's cells, and the picture of each plot that drew one.
struct Page {
    grid: Grid,
    pictures: Vec<(&'static str, Picture)>,
}

/// Draw the six plots, two columns of three, each under a one-line title.
fn page(w: u16, style: &PlotStyle, data: &Data) -> Page {
    let mut g = Grid::new(w, PAGE_ROWS);
    let all = g.area();
    g.fill(all, Style::default().on(GROUND));
    let col_w = (w.saturating_sub(6)) / 2;
    let (left, right) = (2, 4 + col_w);
    let mut pictures = Vec::new();
    let slot = |g: &mut Grid, x: u16, y: u16, h: u16, title: &str| {
        g.put_clipped(x, y, title, Style::fg(EVERFOREST.grey2).on(GROUND), all);
        Rect::new(x, y + 1, col_w, h)
    };

    let r = slot(&mut g, left, 0, 8, "line: a gap, a threshold, the ends of x");
    let p99 = [Series::new("p99", &data.p99)];
    pictures.extend(LinePlot::new(&p99).threshold(30.0).x(XAxis::Ends("-24h", "now")).draw(&mut g.pen(GROUND, all), r, style).map(|p| ("line", p)));

    let r = slot(&mut g, left, 10, 11, "two series: a legend, x by index");
    let both = [Series::new("p99 ms", &data.p99), Series::new("p50 ms", &data.p50)];
    pictures.extend(LinePlot::new(&both).x(XAxis::Index).draw(&mut g.pen(GROUND, all), r, style).map(|p| ("two", p)));

    let r = slot(&mut g, left, 23, 9, "area: filled to zero, a fixed range");
    let queue = [Series::new("queue", &data.queue)];
    pictures.extend(LinePlot::new(&queue).fill(true).y(Bounds::new(0.0, 100.0)).draw(&mut g.pen(GROUND, all), r, style).map(|p| ("area", p)));

    let r = slot(&mut g, right, 0, 11, "scatter");
    pictures.extend(Scatter::new(&data.points).draw(&mut g.pen(GROUND, all), r, style).map(|p| ("scatter", p)));

    let r = slot(&mut g, right, 13, 8, "columns: names under, a threshold");
    let days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let bars: Vec<Bar> = days.iter().zip(&data.runs).map(|(d, v)| Bar::new(d, *v)).collect();
    pictures.extend(ColumnChart::new(&bars).threshold(14.0).draw(&mut g.pen(GROUND, all), r, style).map(|p| ("columns", p)));

    let r = slot(&mut g, right, 23, 9, "histogram: the median marked");
    pictures.extend(Histogram::new(&data.samples).marker(Marker::Median).draw(&mut g.pen(GROUND, all), r, style).map(|p| ("hist", p)));

    Page { grid: g, pictures }
}

/// The fixture on vellum's run loop: what the terminal reported, the marks in use, the data's
/// step and how far the page is scrolled. A frame per key or resize and no wake of its own, so
/// an idle fixture uses no CPU, which is the settle signal tools/shot waits for.
struct Fixture {
    heard: Reported,
    choice: Choice,
    step: usize,
    scroll: i32,
    quit: bool,
}

impl App for Fixture {
    type End = ();

    /// The header, the window of the page under it, and each picture where the window puts
    /// it. Keeping the pictures on the terminal is the loop's.
    fn frame(&mut self, _now: f64, screen: &Screen) -> Frame {
        let sz = screen.size();
        let style = PlotStyle::default().marks(self.choice.marks);
        let page = page(sz.cols, &style, &Data::at(self.step));
        let mut grid = Grid::new(sz.cols, sz.rows);
        grid.fill(grid.area(), Style::default().on(GROUND));
        grid.put(1, 0, &format!("plots  {}", self.choice), Style::fg(EVERFOREST.fg).on(GROUND));
        let keys = format!("step {}  scroll {}  q quit  j/k scroll  n step  m marks", self.step, self.scroll);
        grid.put(1, 1, &keys, Style::fg(EVERFOREST.grey1).on(GROUND));
        let window = Rect::new(0, 3, sz.cols, sz.rows.saturating_sub(3));
        let dy = window.y as i32 - self.scroll;
        grid.blit(&page.grid, 0, page.grid.h, 0, dy, window);
        let pictures = page.pictures.into_iter().map(|(key, picture)| picture.shown_through(key, 0, dy, window)).collect();
        Frame { grid, after: String::new(), pictures }
    }

    fn next(&mut self, _now: f64, _screen: &mut Screen) -> Next<()> {
        if self.quit {
            Next::End(())
        } else {
            Next::Sleep(Default::default())
        }
    }

    fn input(&mut self, event: Event, _now: f64, _screen: &mut Screen) {
        match event {
            Event::Key(Key::Char('q'), _) => self.quit = true,
            Event::Key(Key::Char('c'), m) if m.ctrl => self.quit = true,
            Event::Key(Key::Char('j'), _) => self.scroll += 1,
            Event::Key(Key::Char('k'), _) => self.scroll -= 1,
            Event::Key(Key::Char('n'), _) => self.step += 1,
            Event::Key(Key::Char('m'), _) => {
                let other = if matches!(self.choice.marks, Marks::Pixels(_)) { Render::Cells } else { Render::Pixels };
                self.choice = other.on(self.heard);
            }
            _ => {}
        }
    }
}

/// Ask the terminal what it can show: its cell size, then the kitty graphics query and DA1.
fn probe(term: &mut Terminal, parser: &mut Parser, clock: &Instant) -> Reported {
    let _ = term.write(&format!("\x1b[16t{}", kitty_probe()));
    let mut heard = Reported::default();
    let start = Instant::now();
    while start.elapsed().as_millis() < 700 {
        let Ok(polled) = term.poll(&[], 100) else { break };
        if parser.feed(&polled.input, clock.elapsed().as_secs_f64()).iter().any(|ev| heard.hear(ev)) {
            break;
        }
    }
    heard
}

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--measure") {
        return measure(args.get(1).map(String::as_str).unwrap_or("90x8"));
    }
    let asked = args.first().map_or(Some(Render::Auto), |a| Render::parse(a));
    let Some(asked) = asked else {
        eprintln!("plots: the marks are auto, pixels or cells, not {:?}", args[0]);
        std::process::exit(2);
    };
    let mut term = Terminal::enter(Modes { kitty_keys: true, ..Default::default() })?;
    let mut parser = Parser::new();
    let clock = Instant::now();
    let heard = probe(&mut term, &mut parser, &clock);
    let mut fixture = Fixture { heard, choice: asked.on(heard), step: 0, scroll: 0, quit: false };
    run::run(&mut term, parser, &mut fixture, || clock.elapsed().as_secs_f64())?;
    Ok(())
}

/// `--measure COLSxROWS`: what one plot costs with each kind of marks, to stdout. A line plot
/// of two series over 240 points in a COLSxROWS rectangle, at 10x27 px cells (the test
/// terminal's) and at twice that; times are the median of 200 runs.
fn measure(size: &str) -> std::io::Result<()> {
    let (cols, rows) = size.split_once('x').and_then(|(c, r)| Some((c.parse::<u16>().ok()?, r.parse::<u16>().ok()?))).unwrap_or((90, 8));
    let series = |step: usize| -> (Vec<f64>, Vec<f64>) {
        let d = |k: u64| (0..240).map(|i| 20.0 + 10.0 * ((i + step) as f64 / 17.0).sin() + 8.0 * noise((i + step) as u64 + k)).collect();
        (d(0), d(9000))
    };
    let draw = |style: &PlotStyle, step: usize| {
        let (a, b) = series(step);
        let mut g = Grid::new(cols, rows);
        let area = g.area();
        let picture = LinePlot::new(&[Series::new("p99", &a), Series::new("p50", &b)]).x(XAxis::Index).draw(&mut g.pen(GROUND, area), area, style);
        (g, picture)
    };
    let median = |f: &mut dyn FnMut()| {
        let mut times: Vec<f64> = (0..200)
            .map(|_| {
                let t = Instant::now();
                f();
                t.elapsed().as_secs_f64() * 1e6
            })
            .collect();
        times.sort_by(f64::total_cmp);
        times[times.len() / 2]
    };
    println!("a line plot, two series of 240 points, {cols}x{rows} cells; microseconds are medians of 200");
    println!("{:<22} {:>9} {:>9} {:>11} {:>11} {:>9}", "marks", "draw us", "emit us", "first B", "new data B", "moved B");
    let styles = [
        ("cells (braille)", PlotStyle::default()),
        ("pixels, 10x27 px cells", PlotStyle::default().marks(Marks::Pixels(CellPx { w: 10, h: 27 }))),
        ("pixels, 20x54 px cells", PlotStyle::default().marks(Marks::Pixels(CellPx { w: 20, h: 54 }))),
    ];
    for (name, style) in &styles {
        let draw_us = median(&mut || {
            std::hint::black_box(draw(style, 0));
        });
        let (g0, p0) = draw(style, 0);
        let (g1, p1) = draw(style, 1);
        // the plot on a screen one row taller, `dy` rows down: room to move it
        let window = Rect::new(0, 0, cols, rows.saturating_add(1));
        let screen = |g: &Grid, dy: i32| {
            let mut s = Grid::new(window.w, window.h);
            s.fill(window, Style::default().on(GROUND));
            s.blit(g, 0, g.h, 0, dy, window);
            s
        };
        // what goes to the terminal: the cells that changed, then the picture
        let emit = |prev: Option<&Grid>, next: &Grid, p: &Option<Picture>, layer: &mut Layer, dy: i32| {
            let mut out = String::new();
            diff(prev, next, &mut out);
            let placed: Vec<Placed> = p.iter().map(|p| p.placed("plot").shifted(0, dy, window)).collect();
            layer.sync(&placed, repaints(prev, next), &mut out);
            out.len()
        };
        let (s0, s1, s1_moved) = (screen(&g0, 0), screen(&g1, 0), screen(&g1, 1));
        let emit_us = median(&mut || {
            std::hint::black_box(emit(None, &s0, &p0, &mut Layer::new(), 0));
        });
        let mut layer = Layer::new();
        let first = emit(None, &s0, &p0, &mut layer, 0);
        let new_data = emit(Some(&s0), &s1, &p1, &mut layer, 0);
        let moved = emit(Some(&s1), &s1_moved, &p1, &mut layer, 1);
        println!("{name:<22} {draw_us:>9.0} {emit_us:>9.0} {first:>11} {new_data:>11} {moved:>9}");
        if let Some(p) = &p0 {
            println!("{:<22} the picture is {}x{} px, {} bytes of RGBA", "", p.image.w, p.image.h, p.image.rgba.len());
        }
    }
    Ok(())
}
