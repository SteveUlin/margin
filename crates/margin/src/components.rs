//! margin's artifact components, drawn with vellum parts. Each draws one block into its own grid
//! (width = content width + 2: column 0 holds the focus caret, cards use the extra columns for their
//! ring) and returns it at its natural height. The scene animates heights and positions; components
//! only draw the state they're given.

use crate::doc::{Block, Doc};
use crate::select::short;
use crate::store::{Decision, State};
use crate::theme;
use crate::util::{local_hm, parse_rfc3339};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use vellum::anim::Motion;
use vellum::color::{Palette, Rgb};
use vellum::grid::Grid;
use vellum::image::Image;
use vellum::layout::Rect;
use vellum::parts::{self, Ring};
use vellum::pen::Pen;
use vellum::style::Style;
use vellum::text::{truncate, width, wrap, wrap_runs};
use vellum::widgets::{self, Align, Outcome, Piece, Slot, Sort, SortKey, Theme};

/// The text column after a row's leading icon: the icon, then two cells. Nerd-font icons draw
/// wider than their one cell, so a single space reads as touching.
pub(crate) const TX: u16 = 3;

/// The pane's icons: Nerd Font glyphs (private-use codepoints), each with the ordinary character
/// that stands in for it where no Nerd Font can be assumed (`margin render` without `--ansi`,
/// through [`plain_text`]). One table, so an icon can't be added without its stand-in.
macro_rules! icons {
    ($($(#[$doc:meta])* $name:ident = $glyph:literal => $plain:literal),* $(,)?) => {
        pub mod icon {
            $($(#[$doc])* pub const $name: &str = $glyph;)*
            /// Every icon above with its plain-text stand-in (one cell wide, no private-use codepoint).
            pub const PLAIN: &[(&str, &str)] = &[$(($glyph, $plain)),*];
        }
    };
}

icons! {
    DONE = "\u{f058}" => "✓",
    TODO = "\u{f10c}" => "○",
    BLOCKED = "\u{f057}" => "✗",
    CHECK = "\u{f00c}" => "✓",
    INFO = "\u{f05a}" => "ℹ",
    CLOCK = "\u{f017}" => "◷",
    QUESTION = "\u{f059}" => "?",
    BULB = "\u{f0eb}" => "✦",
    ROBOT = "\u{f06a9}" => "◈",
    USER = "\u{f007}" => "☺",
    HOURGLASS = "\u{f252}" => "⧗",
    RIGHT = "\u{f054}" => "▸",
    DOWN = "\u{f078}" => "▼",
    IMAGE = "\u{f03e}" => "▣",
    LINK = "\u{f0c1}" => "↗",
    SEND = "\u{f1d8}" => "➤",
    PLAN = "\u{f0ae}" => "≡",
    DIFF = "\u{f440}" => "±",
    RADIO_ON = "\u{f192}" => "◉",
    WARN = "\u{f071}" => "⚠",
    BELL = "\u{f0f3}" => "!",
    LOCK = "\u{f023}" => "⊠",
    COMMIT = "\u{f417}" => "◇",
    DOT = "\u{f192}" => "◉",
    FILE = "\u{f15b}" => "▤",
    STOP = "\u{f28d}" => "□",
    PAUSE = "\u{f04c}" => "‖",
    MOON = "\u{f186}" => "☾",
    TERM = "\u{f120}" => "❯",
    SKIP = "\u{f05e}" => "⊘",
    /// A blocked step waits, it has not failed: the circle family's pause, never the cross a
    /// failed check is drawn with.
    WAITS = "\u{f28b}" => "‖",
    /// The next step, in the circle family the other step statuses are drawn in.
    NEXT = "\u{f0a9}" => "→",
}

/// The shapes outside the icon set that are Nerd Font glyphs too: a pill's round caps (the tab
/// on show reads `[ Mine ]`), the live strip's slanted ends and the spinner at rest.
const PLAIN_SHAPES: &[(&str, &str)] =
    &[(parts::CAP_L, "["), (parts::CAP_R, "]"), (crate::scene::STRIP_CAP_L, "◢"), (crate::scene::STRIP_CAP_R, "◣"), (parts::SPIN_STILL, "◐")];

/// A frame's text for a reader with no Nerd Font (`margin render` without `--ansi`): each
/// private-use glyph becomes its stand-in, one cell for one cell, so columns keep their places.
/// Without this a `state` cell of `done` or `fail` printed as a blank (or a box), and the column
/// read as broken. A private-use codepoint with no stand-in (an author's own glyph) becomes `·`.
pub fn plain_text(text: &str) -> String {
    let private = |c: char| matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0x10FFFD);
    text.chars()
        .map(|c| {
            if !private(c) {
                return c;
            }
            let mut b = [0u8; 4];
            let s: &str = c.encode_utf8(&mut b);
            icon::PLAIN.iter().chain(PLAIN_SHAPES).find(|(g, _)| *g == s).and_then(|(_, plain)| plain.chars().next()).unwrap_or('·')
        })
        .collect()
}

/// Compact age for rows: "now", "12s", "4m", "2h", "3d".
pub fn age_short(secs: f64) -> String {
    let s = secs.max(0.0) as i64;
    match s {
        0..=2 => "now".into(),
        3..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

/// How often an age label needs a redraw: every second under a minute, else every 30 s.
pub fn age_tick(secs: f64) -> f64 {
    if secs < 60.0 {
        1.0
    } else {
        30.0
    }
}

/// A stale block's look (doc.rs `staleness`): every ink grey, and every ground that is not
/// the pane's own blended halfway back toward it and stripped of its hue (the pane ground's
/// tint at the blend's lightness), so a red cross, a green tick and a red pill all go grey (a
/// stale failure must not alarm, a stale pass must not reassure). A glyph inked in a ground
/// colour is part of that ground, not ink (a pill's round caps, vellum `parts::pill`), so it
/// takes the same grey as the ground beside it: the review of the stale pictures saw grey1
/// caps around a dark middle. Over the cells as drawn, so it holds for any kind, and asks
/// nothing new of vellum's grid.
pub fn dim(g: &mut Grid, p: &Palette) {
    let a = g.area();
    let ground = p.bg0.to_oklab();
    let quiet = |c: Rgb| {
        let l = p.bg0.mix(c, 0.5).to_oklab().l;
        Rgb::from_oklab(vellum::color::Oklab { l, ..ground })
    };
    let mut grounds = std::collections::HashSet::new();
    for y in 0..a.h {
        for x in 0..a.w {
            if let Some(bg) = g.get(x, y).and_then(|c| c.style.bg).filter(|b| *b != p.bg0) {
                grounds.insert(bg);
            }
        }
    }
    for y in 0..a.h {
        for x in 0..a.w {
            if let Some(c) = g.get_mut(x, y) {
                c.style.fg = Some(match c.style.fg {
                    Some(fg) if grounds.contains(&fg) => quiet(fg),
                    _ => p.grey1,
                });
                if c.style.ul_color.is_some() {
                    c.style.ul_color = Some(p.grey1);
                }
                if let Some(bg) = c.style.bg.filter(|b| *b != p.bg0) {
                    c.style.bg = Some(quiet(bg));
                }
            }
        }
    }
}

/// How far a muted block recedes (doc.rs `muted`): done, needs less attention. Its colours
/// keep their hue, 30% of the way toward the pane's ground, and text never drops under
/// 3:1 (vellum `mute::Mute::DONE`; read in the gallery's `muted` boards).
pub const MUTE: vellum::mute::Mute = vellum::mute::Mute::DONE;

/// A muted block's look: the vellum pass over the cells as drawn, on the pane's ground, so it
/// holds for any kind (a registered kind and a carried unknown one included). Stale is the
/// other look (`dim`): a block that is both is drawn stale, never muted on top.
pub fn mute(g: &mut Grid, p: &Palette) {
    let a = g.area();
    vellum::mute::region(g, a, p.bg0, MUTE);
}

/// `◷ N stale` for a section some of whose blocks are stale (`_stale`, set by the scene from
/// doc.rs `staleness`), else "".
fn stale_note(b: &Block) -> String {
    match b.num("_stale").unwrap_or(0.0) as usize {
        0 => String::new(),
        n => format!("◷ {n} stale"),
    }
}

/// The note of a stale section (`_stale_section`, its age, set by the scene), in place of its
/// note or summary: `◷ stale · 3h`.
fn stale_section_note(b: &Block) -> Option<String> {
    b.opt("_stale_section").map(|age| format!("◷ stale · {age}"))
}

/// How long a step took or has run: "45s", "12m", "1h04", "3d". Unlike an age it never reads
/// "now": a duration that short is still a number.
pub fn took_short(secs: f64) -> String {
    let s = secs.max(0.0) as i64;
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h{:02}", s / 3600, s / 60 % 60),
        _ => format!("{}d", s / 86400),
    }
}

/// A step's duration in seconds, from the stamps the store keeps beside its status (state.json
/// `<id>#time`: `started` on the first doing, `done` on done; `Store::patch`): running, the time
/// since it started; done, start to finish, where sulin's own done mark is the finish when he
/// made it. None for any other status and for a step without stamps (one older than the
/// stamps, or never set to doing).
pub fn step_secs(state: &State, b: &Block, st: &str, wall: f64) -> Option<f64> {
    let t = &state.decisions.get(&crate::store::step_time_key(&b.id))?.value;
    let start = t["started"].as_str().and_then(parse_rfc3339)?;
    let end = match st {
        "doing" => wall,
        "done" => state
            .decisions
            .get(&b.id)
            .filter(|d| d.kind == "status" && crate::who::is_human(&d.by))
            .and_then(|d| parse_rfc3339(&d.at))
            .or_else(|| t["done"].as_str().and_then(parse_rfc3339))?,
        _ => return None,
    };
    Some((end - start).max(0.0))
}

pub(crate) fn tone(p: &Palette, name: &str, dflt: Rgb) -> Rgb {
    match name {
        "green" | "ok" => p.green,
        "yellow" | "warn" => p.yellow,
        "red" | "bad" => p.red,
        "orange" | "changed" => p.orange,
        "blue" | "claude" => p.blue, // stored-name: a tone documents carry (doc.rs TONES)
        "aqua" => p.aqua,
        "purple" | "you" => p.purple,
        "grey" | "dim" => p.grey1,
        "fg" => p.fg,
        _ => dflt,
    }
}

/// Everything a component may read while drawing.
pub struct Ctx<'a> {
    pub doc: &'a Doc,
    pub state: &'a State,
    pub p: &'a Palette,
    pub now: f64,
    pub wall: f64,
    pub m: Motion,
    /// Highest event seq any consumer session has been handed.
    pub delivered: u64,
    /// A consumer's session keeps this board (`consumer::Presence`). Without one nothing on it
    /// names a consumer: a decision is "sent", with no promise about who reads it.
    pub linked: bool,
    /// What becomes of an answer nobody has been handed yet, in the consumer's words, and whether it
    /// is stuck (`consumer::Presence::route`, `stuck`). Empty: `sent()` has its own.
    pub route: &'a str,
    pub stuck: bool,
    /// The consumer's display name; empty when nobody keeps the board.
    pub consumer: &'a str,
    /// Flash intensity per id (selection acknowledgement).
    pub flash: &'a HashMap<String, f32>,
    /// Animated progress values per progress id.
    pub progress: &'a HashMap<String, f32>,
    pub kitty: bool,
    pub cell: (u16, u16),
    pub images: &'a HashMap<String, Option<Image>>,
    pub focused: Option<&'a str>,
    /// Pulse start per question id (a card that needs sulin breathes when it appears).
    pub pulse: &'a HashMap<String, f64>,
    pub pulse_period: f32,
    pub pulse_breaths: f32,
    /// Mouse reporting is on: a click on a section header folds it, so the header needs no
    /// `mg:fold` token (that token is the double-click route when Zellij owns the mouse).
    pub mouse: bool,
    /// Draw graphs in Flog symbols (config graph_glyphs = "flog"), else box-drawing.
    pub flog: bool,
    /// The block is drawn cut to one line (a stale one without the focus, `Scene::frame`): a
    /// kind that wraps its text keeps the first line and ends it in `…` when anything was
    /// dropped, so a cut row reads apart from a short one, and drops the rows under its text.
    pub cut: bool,
    /// What sulin is typing into the cards that take text (entry.rs); `None` where nothing can
    /// be typed (a render, a test).
    pub entry: Option<&'a crate::entry::Entry>,
    /// What plots draw their series with (config `plots`, resolved on this terminal).
    pub plots: vellum::plot::Marks,
    /// The reader's sort of each table he sorted, by the table's id (`View::sorts`).
    pub sorts: &'a BTreeMap<String, String>,
}

/// No table sorted by the reader: what a render with no view draws from.
pub static NO_SORTS: BTreeMap<String, String> = BTreeMap::new();

/// What a drawn block wants beyond its cells.
#[derive(Default)]
pub struct Drawn {
    pub grid: Option<Grid>,
    /// A picture the block drew over some of its cells, which it left blank (a plot's body in
    /// pixels, an image block's PNG), in the block grid's coordinates.
    pub picture: Option<vellum::image::Picture>,
    /// The block keeps moving on its own (spinner, timer): ask for frames at this period.
    pub tick: Option<f64>,
    /// A question card's bar while it pulses (a `Ring` holds the breath): ask for frames while it breathes.
    pub ring: Option<Ring>,
    /// Clickable buttons: (x, y, width, token) relative to the block grid; a click inside one
    /// applies the token.
    pub buttons: Vec<(u16, u16, u16, String)>,
    /// Blank rows above the content (a section header's breathing room): the focus highlight
    /// starts below them.
    pub lead: u16,
}

/// Does this block draw in full? The focused row is never cut: whatever a row shortens with `…`
/// to stay one line (a table cell, a plain row's text, a log line) wraps instead while the row
/// has the focus, so every cut can be read by moving onto it. Moving off restores the one line.
pub fn in_full(cx: &Ctx, b: &Block) -> bool {
    cx.focused == Some(b.id.as_str())
}

/// Wrap `s` to `max` cells when `full`, else cut it to one line with `…`.
fn fit_lines(s: &str, max: usize, full: bool) -> Vec<String> {
    if full {
        wrap(s, max.max(1))
    } else {
        vec![truncate(s, max).into_owned()]
    }
}

pub fn decision<'a>(cx: &'a Ctx, id: &str) -> Option<&'a Decision> {
    cx.state.decisions.get(id)
}

pub fn todo_status(cx: &Ctx, b: &Block) -> String {
    status_of(cx.state, b)
}

/// What a click on a todo's circle (or space on it) sets: next, then skipped, then clear (the
/// step is the author's again). None on a running step (it has a stop pill) and on one the author
/// finished: done is the author's to set, never sulin's (2026-11-08).
pub fn todo_cycle(st: &str, mine: bool) -> Option<&'static str> {
    match st {
        "doing" if !mine => None,
        "done" if !mine => None,
        "next" => Some("skipped"),
        "skipped" if mine => Some("clear"),
        _ if mine => Some("clear"),
        _ => Some("next"),
    }
}

/// Is this step sulin's own (r2)? His claim (`o` in the pane: a `<id>#own` decision) wins over
/// The author's `owner` field, so he can take a step or hand it back.
pub fn yours(state: &State, b: &Block) -> bool {
    match state.decisions.get(&format!("{}#own", b.id)) {
        Some(d) => d.value == serde_json::json!(true),
        None => b.s("owner") == "you",
    }
}

/// What the circle (or space, or a bare token) does on this step. The author's steps cycle next →
/// skipped → back (done is the author's); sulin's own steps go open → done → open, the one place he
/// sets done, because the work is his.
pub fn cycle_for(state: &State, b: &Block) -> Option<&'static str> {
    let st = status_of(state, b);
    let mine = todo_mine(state, &b.id);
    if yours(state, b) {
        return Some(if st == "done" {
            if mine {
                "clear"
            } else {
                "todo"
            }
        } else {
            "done"
        });
    }
    todo_cycle(&st, mine)
}

/// A section's fold when sulin hasn't chosen one: the `folded` field, or folded because the work
/// in it is finished (every todo done or skipped, no open question). A finished thread keeps
/// its one header line, so the pane shows what's live without the author pruning it.
/// Whether a block that folds starts folded when the view says nothing: a section as
/// `default_folded` decides, a graph's node with children by its `folded` field.
pub fn starts_folded(state: &State, b: &Block) -> bool {
    match b.kind.as_str() {
        "section" => default_folded(state, b),
        "node" => !b.children.is_empty() && b.flag("folded"),
        _ => false,
    }
}

pub fn default_folded(state: &State, b: &Block) -> bool {
    if b.flag("folded") {
        return true;
    }
    let (mut todos, mut open) = (0, false);
    crate::doc::walk(&b.children, &mut |c, _, _| match c.kind.as_str() {
        "todo" => {
            todos += 1;
            if !matches!(status_of(state, c).as_str(), "done" | "skipped") {
                open = true;
            }
        }
        "question" if !state.decisions.contains_key(&c.id) && !c.flag("applied") => {
            open = true;
        }
        _ => {}
    });
    todos > 0 && !open
}

/// An id short enough to show on its row (`t1`, `nx4`, `A1`); a longer one is a slug made from
/// the text and only shows when sulin asks for ids (`i`).
pub fn short_id(id: &str) -> bool {
    id.chars().count() <= 8 && !id.contains('-')
}

/// A todo status's colour: its glyph, its graph node, and the lines between nodes.
pub fn status_color(p: &Palette, st: &str) -> Rgb {
    match st {
        "done" => p.green,
        "doing" => p.yellow,
        "blocked" => p.orange,
        "skipped" => p.grey1,
        "next" => p.purple,
        // open: the lighter grey, so a line fading to or from it stays visible
        _ => p.grey1,
    }
}

/// What a step rests on (`rests_on`), each with whether it fell: sulin struck it, or its own check
/// found it broken.
pub fn rests_on(state: &State, b: &Block) -> Vec<(String, bool)> {
    b.strs("rests_on")
        .into_iter()
        .map(|c| {
            let fell = struck(state, &c) || crate::checks::broke(state, &c);
            (c, fell)
        })
        .collect()
}

pub fn struck(state: &State, id: &str) -> bool {
    state.decisions.get(id).is_some_and(|d| d.kind == "strike")
}

/// A step is stale when a claim it rests on fell and the step isn't finished.
pub fn stale(state: &State, b: &Block) -> bool {
    !matches!(status_of(state, b).as_str(), "done" | "skipped") && rests_on(state, b).iter().any(|(_, s)| *s)
}

pub fn todo_mine(state: &State, id: &str) -> bool {
    state.decisions.get(id).map(|d| crate::who::is_human(&d.by)).unwrap_or(false)
}

pub fn status_of(state: &State, b: &Block) -> String {
    state.decisions.get(&b.id).filter(|d| d.kind == "status").and_then(|d| d.value.as_str().map(String::from)).unwrap_or_else(|| {
        if b.s("status").is_empty() {
            "todo".into()
        } else {
            b.s("status").to_string()
        }
    })
}

/// A question counts as resolved once a consumer has been handed sulin's pick, or once the author applied
/// the default (`applied: true`).
pub fn question_resolved(cx: &Ctx, b: &Block) -> bool {
    if b.flag("applied") {
        return true;
    }
    decision(cx, &b.id).map(|d| matches!(d.kind.as_str(), "pick" | "answer") && d.seq > 0 && d.seq <= cx.delivered).unwrap_or(false)
}

/// What became of an answer he gave, in plain words, and whether he has something to do about
/// it: handed over, waiting for the session's next step, or kept where nobody will read it. An
/// answer goes out as it is given: there is no second step, so none is ever named here.
pub(crate) fn fate(cx: &Ctx, d: Option<&Decision>) -> (String, bool) {
    let who = if cx.consumer.is_empty() { "the session" } else { cx.consumer };
    match d {
        Some(d) if d.seq > 0 && d.seq <= cx.delivered => (format!("{} {who} has it", icon::CHECK), false),
        // what its consumer knows of the way there, `route`
        _ if !cx.route.is_empty() => (format!("{} {}", if cx.stuck { icon::WARN } else { icon::HOURGLASS }, cx.route), cx.stuck),
        _ if cx.linked => (format!("{} {who} gets it at its next step", icon::HOURGLASS), false),
        _ => (format!("{} kept here: no session is linked to this pane", icon::WARN), true),
    }
}

/// How long an answered question says that its answer arrived (seconds): long enough to look
/// back and see it, then the row is a decision like any other.
const ARRIVED_FOR: f64 = 600.0;

/// `fate`, while an answer that arrived is news.
pub(crate) fn arrived(cx: &Ctx, d: Option<&Decision>) -> Option<String> {
    d.filter(|d| d.seq > 0 && d.seq <= cx.delivered)
        .filter(|d| parse_rfc3339(&d.at).is_some_and(|t| (0.0..ARRIVED_FOR).contains(&(cx.wall - t))))
        .map(|d| fate(cx, Some(d)).0)
}

/// `s` ending one cell before `w`, on the pen's ground; returns where it starts.
fn right(pen: &mut Pen, y: u16, s: &str, st: Style, w: u16) -> u16 {
    let x = w.saturating_sub(width(s) as u16 + 1);
    pen.put(x, y, s, st);
    x
}

fn fl(cx: &Ctx, id: &str) -> f32 {
    cx.flash.get(id).copied().unwrap_or(0.0)
}

/// A plot, drawn by vellum's plot module straight onto the pane's ground: each series in its own
/// color (its `color`, else the theme's series colors in order), so two lines can be told apart.
fn draw_plot(cx: &Ctx, b: &Block, w: u16, ind: u16) -> Drawn {
    use vellum::plot::{Bar, BarChart, ColumnChart, Heatmap, Histogram, LinePlot, Marker, PlotStyle, Series, Sparkline, XAxis};
    let p = cx.p;
    // a picture can't be tinted afterwards as cells are, so the focused plot is drawn on the
    // ground the scene's focus highlight gives its rows
    let g0 = if cx.focused == Some(b.id.as_str()) { p.bg1 } else { p.bg0 };
    let st = PlotStyle::new(p).marks(cx.plots);
    let kind = if b.s("kind").is_empty() { "line" } else { b.s("kind") };
    let pw = w.saturating_sub(ind + 1);
    // what the series entries say: label, values (null is a gap), color
    let listed: Vec<(String, Vec<f64>, Option<Rgb>)> =
        b.f.get("series")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .map(|s| {
                        let vals = s["values"].as_array().map(|v| v.iter().map(|x| x.as_f64().unwrap_or(f64::NAN)).collect()).unwrap_or_default();
                        (s["label"].as_str().unwrap_or("").to_string(), vals, s["color"].as_str().and_then(|c| theme::color(p, c)))
                    })
                    .collect()
            })
            .unwrap_or_default();
    // bound to a dataset: one series per field of `y`, from the newest records; `series` then
    // only renames and colors them, by position
    let mut ends = b.strs("x");
    let mut labels = b.strs("labels");
    let mut tick = None;
    let raw: Vec<(String, Vec<f64>, Option<Rgb>)> = match b.opt("data") {
        None => listed,
        Some(name) => {
            let snap = crate::data::current();
            let set = match snap.get(name) {
                Ok(s) => s,
                Err(why) => return note_line(cx, &why, w, ind),
            };
            let n = crate::data::plot_last(b, pw);
            let recs = &set.records[set.records.len().saturating_sub(n)..];
            if recs.is_empty() {
                return note_line(cx, &format!("dataset {name:?} has no records yet"), w, ind);
            }
            let xf = b.f.get("x").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
            let fields: Vec<String> = match b.f.get("y") {
                Some(serde_json::Value::String(f)) => vec![f.clone()],
                Some(serde_json::Value::Array(_)) => b.strs("y"),
                _ => crate::data::numeric_fields(recs, xf),
            };
            ends.clear();
            if let Some(xf) = xf {
                if matches!(kind, "bars" | "columns") {
                    labels = recs.iter().map(|r| r.get(xf).map(|v| cell_text(Some(v))).unwrap_or_default()).collect();
                } else if let (Some(t0), Some(t1)) = (crate::data::time_of(&recs[0], xf), crate::data::time_of(&recs[recs.len() - 1], xf)) {
                    // the ends as ages: the newest reads "now" while it is no older than the
                    // records are apart, so a provider that stopped shows in the label
                    let step = if recs.len() > 1 { (t1 - t0) / (recs.len() - 1) as f64 } else { 0.0 };
                    let age = |t: f64| match age_short((cx.wall - t).max(0.0)) {
                        s if s == "now" => s,
                        s => format!("-{s}"),
                    };
                    let newest = cx.wall - t1;
                    ends = vec![age(t0), if newest <= step.max(2.0) { "now".to_string() } else { age(t1) }];
                    tick = Some(age_tick((cx.wall - t1).max(0.0)).max(1.0));
                }
            }
            let over = |i: usize| listed.get(i);
            if fields.is_empty() {
                vec![(over(0).map(|s| s.0.clone()).unwrap_or_default(), crate::data::column(recs, None), over(0).and_then(|s| s.2))]
            } else {
                fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        (
                            over(i).map(|s| s.0.clone()).filter(|l| !l.is_empty()).unwrap_or_else(|| f.clone()),
                            crate::data::column(recs, Some(f)),
                            over(i).and_then(|s| s.2),
                        )
                    })
                    .collect()
            }
        }
    };
    let color_of = |i: usize| raw[i].2.unwrap_or_else(|| st.series_color(i));
    let rows = b.num("height").map(|h| h as u16).unwrap_or(8).clamp(2, 40);
    let h = match kind {
        "spark" | "heat" => raw.len().max(1) as u16,
        "bars" => raw.first().map(|s| s.1.len()).unwrap_or(1).max(1) as u16,
        _ => rows,
    };
    // a picture takes most of a millisecond to paint and the scene draws every block on every
    // frame, so a plot in pixels is kept until something it is drawn from changes (ran
    // 2026-12-15: 0.7 ms for 90x8 cells; cells take 0.06 ms and are not kept)
    let drawn_from = matches!(st.marks, vellum::plot::Marks::Pixels(_)).then(|| {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        (kind, w, ind, h, g0, b.flag("legend"), b.num("threshold").map(f64::to_bits), &ends, &labels, format!("{st:?}")).hash(&mut hash);
        for (label, values, color) in &raw {
            (label, color, values.len()).hash(&mut hash);
            values.iter().for_each(|v| v.to_bits().hash(&mut hash));
        }
        hash.finish()
    });
    let kept = drawn_from.and_then(|from| PLOTS.with_borrow(|kept| kept.get(&b.id).filter(|k| k.0 == from).map(|k| (k.1.clone(), k.2.clone()))));
    if let Some((grid, picture)) = kept {
        return Drawn { grid: Some(grid), tick, picture, ..Default::default() };
    }
    let mut g = Grid::new(w, h);
    let r = Rect::new(ind, 0, pw, h);
    let clip = g.area();
    let mut pen = Pen::new(&mut g, clip, g0, clip);
    let mut picture = None;
    match kind {
        "spark" => {
            // label, then the strip: one row a series
            let lw = raw.iter().map(|s| width(&s.0)).max().unwrap_or(0) as u16;
            for (i, s) in raw.iter().enumerate() {
                pen.put(ind, i as u16, &s.0, Style::fg(p.grey2));
                let x = ind + lw + if lw > 0 { 1 } else { 0 };
                Sparkline::new(&s.1).color(color_of(i)).draw(&mut pen, x, i as u16, pw.saturating_sub(lw + 1), &st);
            }
        }
        "heat" => {
            let rows: Vec<(&str, &[f64])> = raw.iter().map(|s| (s.0.as_str(), s.1.as_slice())).collect();
            Heatmap::new(&rows).draw(&mut pen, r, &st);
        }
        "bars" | "columns" => {
            let vals = raw.first().map(|s| s.1.clone()).unwrap_or_default();
            let names: Vec<String> = (0..vals.len()).map(|i| labels.get(i).cloned().unwrap_or_default()).collect();
            // a bar takes the series colors in turn, so categories can be told apart
            let bars: Vec<Bar> =
                vals.iter().enumerate().map(|(i, v)| Bar::new(&names[i], *v).color(raw[0].2.unwrap_or_else(|| st.series_color(i)))).collect();
            if kind == "bars" {
                BarChart::new(&bars).draw(&mut pen, r, &st);
            } else {
                picture = ColumnChart::new(&bars).draw(&mut pen, r, &st);
            }
        }
        "hist" => {
            let empty = Vec::new();
            let samples = raw.first().map(|s| &s.1).unwrap_or(&empty);
            picture = Histogram::new(samples).marker(Marker::Median).color(color_of_or(&raw, &st, 0)).draw(&mut pen, r, &st);
        }
        _ => {
            let series: Vec<Series> = raw.iter().enumerate().map(|(i, s)| Series::new(&s.0, &s.1).color(color_of(i))).collect();
            let mut lp = LinePlot::new(&series).fill(kind == "area").legend(b.flag("legend"));
            if ends.len() == 2 {
                lp = lp.x(XAxis::Ends(&ends[0], &ends[1]));
            }
            if let Some(t) = b.num("threshold") {
                lp = lp.threshold(t);
            }
            picture = lp.draw(&mut pen, r, &st);
        }
    }
    if let Some(from) = drawn_from {
        PLOTS.with_borrow_mut(|kept| {
            // one a block; blocks that left a long-lived pane's boards go when there are many
            if kept.len() >= 64 && !kept.contains_key(&b.id) {
                kept.clear();
            }
            kept.insert(b.id.clone(), (from, g.clone(), picture.clone()));
        });
    }
    Drawn { grid: Some(g), tick, picture, ..Default::default() }
}

thread_local! {
    /// The last plot drawn in pixels for each block id: a hash of everything it was drawn
    /// from, its cells and its picture (whose pixels a clone shares).
    static PLOTS: RefCell<HashMap<String, (u64, Grid, Option<vellum::image::Picture>)>> = RefCell::new(HashMap::new());
}

/// What a component bound to a dataset draws when there is nothing to draw from: one dim line
/// in its place (the dataset is not registered, cannot be read, or is empty). It wraps, and the
/// rest of the board draws as usual.
fn note_line(cx: &Ctx, text: &str, w: u16, ind: u16) -> Drawn {
    let (p, g0) = (cx.p, cx.p.bg0);
    let lines = wrap(text, w.saturating_sub(ind + 1).max(8) as usize);
    let mut g = Grid::new(w, lines.len().clamp(1, 6) as u16);
    let a = g.area();
    let mut pen = Pen::new(&mut g, a, g0, a);
    for (i, l) in lines.iter().take(6).enumerate() {
        pen.put(ind, i as u16, l, Style::fg(p.grey1));
    }
    Drawn { grid: Some(g), ..Default::default() }
}

fn color_of_or(raw: &[(String, Vec<f64>, Option<Rgb>)], st: &vellum::plot::PlotStyle, i: usize) -> Rgb {
    raw.get(i).and_then(|s| s.2).unwrap_or_else(|| st.series_color(i))
}

/// The width of the id column a block shares with its siblings of the same kinds: the widest id
/// among them, so `c9` and `c10` (or `dc1` and `dc12`) start their text in the same place.
/// `short_only`: count only ids short enough to be shown (steps hide long slugs).
fn id_column(cx: &Ctx, id: &str, kinds: &[&str], short_only: bool) -> u16 {
    let shown = |i: &str| !short_only || short_id(i);
    let own = if shown(id) { width(id) as u16 } else { 0 };
    // the list as a reader sees it: a `columns` block's cells are its parent's (`doc::cells_of`)
    let mut par = cx.doc.parent_of(id);
    while let Some(c) = par.filter(|c| c.kind == "columns") {
        par = cx.doc.parent_of(&c.id);
    }
    let siblings = crate::doc::cells_of(par.map(|p| p.children.as_slice()).unwrap_or(&cx.doc.blocks));
    siblings.iter().filter(|c| kinds.contains(&c.kind.as_str()) && shown(&c.id)).map(|c| width(&c.id) as u16).max().unwrap_or(0).max(own)
}

/// A list item that opens with its own number: `1. text`, `12) text`, or the same inside a bold
/// lead-in (`**1. Lead**: rest`). Returns the number as written (`1.`) and the text without it.
pub fn numbered(text: &str) -> Option<(String, String)> {
    let (bold, t) = match text.strip_prefix("**") {
        Some(t) => ("**", t),
        None => ("", text),
    };
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let mark = t[digits..].chars().next().filter(|c| *c == '.' || *c == ')')?;
    let rest = t[digits + 1..].strip_prefix(' ')?;
    if rest.trim().is_empty() {
        return None;
    }
    Some((format!("{}{mark}", &t[..digits]), format!("{bold}{rest}")))
}

/// Where a block at `depth` starts: two cells further in per level, so everything inside a
/// section sits under its title, not under its chevron (a header's title starts two cells
/// after its chevron). Capped so deep nesting keeps room for text.
pub fn indent(depth: usize) -> u16 {
    1 + 2 * depth.min(6) as u16
}

/// The first `rows` rows of `g`, `top` blank rows of `ground` above them: a grid cut to what
/// was drawn, or lowered under a gap.
fn reframe(g: &Grid, rows: u16, top: u16, ground: Rgb) -> Grid {
    let mut out = Grid::new(g.area().w, rows + top);
    let a = out.area();
    Pen::new(&mut out, a, ground, a);
    out.blit(g, 0, rows, 0, top as i32, a);
    out
}

/// An inline span of rich text.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Span {
    Plain,
    Bold,
    Code,
    /// A person's badge (`@[name]`): the text already holds glyph and name, this is its color.
    Who(Rgb),
    /// `*text*` or `_text_`.
    Italic,
    /// `***text***`, or bold inside italic and the reverse.
    BoldItalic,
    /// `~~text~~`.
    Strike,
    /// The label of `[label](url)`, or a bare URL: underlined. The URL is not drawn here; the
    /// block's `target` (or a `link` row) is what opens it.
    Link,
}

/// The body of an inline sparkline `~[…]`: two to sixty numbers split by commas or spaces (`-` or
/// `_` is a gap), then an optional `|color`. Returns the cells (eighth blocks, scaled to the
/// values' own range, joined by word joiners so the strip never wraps apart) and the color.
/// Anything else is not a sparkline and stays as typed.
fn inline_spark(body: &str) -> Option<(String, Rgb)> {
    let p = &vellum::color::EVERFOREST;
    if body.starts_with('@') {
        return inline_data(body);
    }
    let (nums, color) = match body.rsplit_once('|') {
        Some((n, c)) => (n, theme::color(p, c)?),
        None => (body, p.aqua),
    };
    let vals: Vec<f64> = nums
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|t| !t.is_empty())
        .map(|t| if t == "-" || t == "_" { Some(f64::NAN) } else { t.parse::<f64>().ok() })
        .collect::<Option<Vec<f64>>>()?;
    if vals.len() < 2 || vals.len() > 60 {
        return None;
    }
    Some((spark_cells(&vals)?, color))
}

/// Values as sparkline cells: eighth blocks scaled to the values' own range, a dot for a gap.
fn spark_cells(vals: &[f64]) -> Option<String> {
    let (lo, hi) = vellum::plot::finite_range(vals.iter().copied())?;
    let cells = vals.iter().map(|v| {
        if !v.is_finite() {
            '·'
        } else if hi > lo {
            vellum::plot::EIGHTHS_UP[1 + (((v - lo) / (hi - lo)) * 7.0).round() as usize]
        } else {
            vellum::plot::EIGHTHS_UP[4]
        }
    });
    Some(cells.collect())
}

/// `~[@name]`, `~[@name.field|color]`, `~[@name.field:24]`: the newest values of a dataset as a
/// sparkline in the line of text (data.rs `inline_ref`; 12 cells unless it says). Without a
/// field it reads bare numbers, else the first numeric field. A dataset that is not there, or
/// has no numbers yet, says so in dim words where the strip would be.
fn inline_data(body: &str) -> Option<(String, Rgb)> {
    let p = &vellum::color::EVERFOREST;
    let (name, field, n, color) = crate::data::inline_ref(body)?;
    let color = match color {
        Some(c) => theme::color(p, c)?,
        None => p.aqua,
    };
    let snap = crate::data::current();
    let set = match snap.get(name) {
        Ok(s) => s,
        Err(_) => return Some((format!("no dataset {name:?}"), p.grey1)),
    };
    let recs = &set.records[set.records.len().saturating_sub(n)..];
    let field = field.map(String::from).or_else(|| crate::data::numeric_fields(recs, None).into_iter().next());
    match spark_cells(&crate::data::column(recs, field.as_deref())) {
        Some(cells) => Some((cells, color)),
        None => Some(("·".into(), p.grey1)),
    }
}

/// A name `@[…]` may hold: short, on one line, and free of the other markers.
fn who_name(n: &str) -> bool {
    !n.is_empty() && n.trim() == n && n.chars().count() <= 48 && !n.contains(['[', '\n', '`', '*', '@'])
}

/// One piece of parsed inline markup: its text, how it draws, and a link's URL.
type Tok = (String, Span, Option<String>);

/// A character that is neither a letter, a digit nor a space.
fn punct(c: Option<char>) -> bool {
    c.map(|c| !c.is_alphanumeric() && !c.is_whitespace()).unwrap_or(false)
}

fn space(c: Option<char>) -> bool {
    c.map(|c| c.is_whitespace()).unwrap_or(true)
}

fn alnum(c: Option<char>) -> bool {
    c.map(|c| c.is_alphanumeric()).unwrap_or(false)
}

/// May a delimiter run of `len` between `prev` and `next` open a span? CommonMark's left-flanking
/// rule for a single `*` or `_`, and stricter than it inside a word: `snake_case`, `2*3*4` and
/// `a * b` never open. `**`, `***` and `~~` only need a non-space after them, as `**` always did.
fn opens(len: usize, prev: Option<char>, next: Option<char>) -> bool {
    if space(next) {
        return false;
    }
    len > 1 || ((!punct(next) || space(prev) || punct(prev)) && !alnum(prev))
}

/// The mirror of `opens` for the closing run.
fn closes(len: usize, prev: Option<char>, next: Option<char>) -> bool {
    if space(prev) {
        return false;
    }
    len > 1 || ((!punct(prev) || space(next) || punct(next)) && !alnum(next))
}

/// Where the run of `len` `d`s that closes a span starts in `body` (the text after the opening
/// run). Code spans are skipped, so a `**` inside backticks closes nothing; a single `*` never
/// closes on a `**`; a longer run gives its last `len` characters (`*a **b***`).
fn closer(body: &str, d: char, len: usize) -> Option<usize> {
    let mut i = 0;
    while i < body.len() {
        let c = body[i..].chars().next()?;
        if c == '\\' {
            i += 1 + body[i + 1..].chars().next().map(|n| n.len_utf8()).unwrap_or(0);
            continue;
        }
        if c == '`' {
            let n = body[i..].chars().take_while(|&x| x == '`').count();
            i += match body[i + n..].find(&"`".repeat(n)) {
                Some(e) => n + e + n,
                None => n,
            };
            continue;
        }
        if c != d {
            i += c.len_utf8();
            continue;
        }
        let run = body[i..].chars().take_while(|&x| x == d).count();
        let fits = run >= len && !(len == 1 && run == 2) && (d != '_' || run == 1) && i > 0;
        if fits && closes(len, body[..i].chars().next_back(), body[i + run..].chars().next()) {
            return Some(i + run - len);
        }
        i += run;
    }
    None
}

/// `[label](url)` at the start of `s`: the label (it may be empty: an image without alt text),
/// the URL and the bytes it took. The label may
/// hold brackets in pairs and the URL parentheses in pairs; a `"title"` after the URL is dropped.
pub(crate) fn link_at(s: &str) -> Option<(&str, &str, usize)> {
    let mut depth = 0;
    let mut end = None;
    for (i, c) in s.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(i);
                    break;
                }
            }
            '\n' => return None,
            _ => {}
        }
    }
    let end = end?;
    let after = s[end + 1..].strip_prefix('(')?;
    let mut depth = 1;
    let mut close = None;
    for (i, c) in after.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            '\n' => return None,
            _ => {}
        }
    }
    let close = close?;
    let inner = after[..close].trim();
    // the URL ends at the first space; what follows may only be a quoted title
    let (url, title) = inner.split_once(char::is_whitespace).unwrap_or((inner, ""));
    let title = title.trim();
    if !(title.is_empty() || (title.len() >= 2 && title.starts_with(['"', '\'']) && title.ends_with(['"', '\'']))) {
        return None;
    }
    let url = url.strip_prefix('<').and_then(|u| u.strip_suffix('>')).unwrap_or(url);
    let label = &s[1..end];
    (!url.is_empty()).then_some((label, url, end + 2 + close + 1))
}

/// A bare `http://` or `https://` URL at the start of `s`: it runs to the next space, less the
/// punctuation that ends a sentence and a `)` that closes a parenthesis opened before it.
fn url_at(s: &str) -> Option<&str> {
    let scheme = ["https://", "http://"].into_iter().find(|p| s.starts_with(p))?;
    let end = s.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`')).unwrap_or(s.len());
    let mut url = &s[..end];
    loop {
        let cut = url.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '*', '_', '~', ']']);
        let cut = if cut.ends_with(')') && cut.matches(')').count() > cut.matches('(').count() { &cut[..cut.len() - 1] } else { cut };
        if cut.len() == url.len() {
            break;
        }
        url = cut;
    }
    (url.len() > scheme.len()).then_some(url)
}

/// Parse `s` into pieces, appending to `out`.
fn inline_toks(s: &str, out: &mut Vec<Tok>) {
    fn flush(plain: &mut String, out: &mut Vec<Tok>) {
        if !plain.is_empty() {
            out.push((std::mem::take(plain), Span::Plain, None));
        }
    }
    let mut plain = String::new();
    let mut i = 0;
    while let Some(ch) = s[i..].chars().next() {
        let rest = &s[i..];
        let prev = s[..i].chars().next_back();
        // a backslash before a marker keeps the marker as text
        if ch == '\\' {
            if let Some(n) = rest[1..].chars().next().filter(|n| matches!(n, '*' | '_' | '~' | '`' | '[')) {
                plain.push(n);
                i += 1 + n.len_utf8();
                continue;
            }
        }
        if rest.starts_with("@[") && !alnum(prev) {
            if let Some(name) = rest[2..].find(']').map(|e| &rest[2..2 + e]).filter(|n| who_name(n)) {
                flush(&mut plain, out);
                MENTIONS.with(|m| {
                    if let Some(v) = m.borrow_mut().as_mut() {
                        v.push(name.to_string());
                    }
                });
                let m = theme::badge(&theme::current(), name);
                // no-break spaces: a badge wraps as one word, glyph and name together, and the
                // one after the glyph keeps every badge's symbol the same size (SYMBOL_SPACE)
                out.push((format!("{}{}{}", m.glyph, widgets::SYMBOL_SPACE, name.replace(' ', "\u{a0}")), Span::Who(m.color), None));
                i += 2 + name.len() + 1;
                continue;
            }
        }
        // `~[3 5 2 9]` (or `~[3,5,2,9|orange]`): a sparkline in the line of text, one cell a value
        if let Some(spark) = rest.strip_prefix("~[") {
            if let Some((cells, color, len)) = spark.find(']').and_then(|e| inline_spark(&spark[..e]).map(|(c, col)| (c, col, 2 + e + 1))) {
                flush(&mut plain, out);
                out.push((cells, Span::Who(color), None));
                i += len;
                continue;
            }
        }
        if ch == '`' {
            let n = rest.chars().take_while(|&c| c == '`').count();
            let body = &rest[n..];
            if let Some(end) = body.find(&"`".repeat(n)).filter(|&e| e > 0) {
                flush(&mut plain, out);
                let code = &body[..end];
                // a double-backtick span pads a backtick at its edge with one space
                let code = if n > 1 {
                    code.strip_prefix(' ').and_then(|c| c.strip_suffix(' ')).filter(|c| !c.trim().is_empty()).unwrap_or(code)
                } else {
                    code
                };
                out.push((code.to_string(), Span::Code, None));
                i += n + end + n;
                continue;
            }
            plain.push_str(&rest[..n]);
            i += n;
            continue;
        }
        if ch == '[' && !alnum(prev) && prev != Some('!') {
            if let Some((label, url, len)) = link_at(rest).filter(|(l, _, _)| !l.trim().is_empty()) {
                flush(&mut plain, out);
                let mut inner = Vec::new();
                inline_toks(label, &mut inner);
                out.push((inner.into_iter().map(|t| t.0).collect(), Span::Link, Some(url.to_string())));
                i += len;
                continue;
            }
        }
        if ch == '<' {
            if let Some(url) = rest[1..].find('>').map(|e| &rest[1..1 + e]).filter(|u| url_at(u).map(|x| x.len()) == Some(u.len())) {
                flush(&mut plain, out);
                out.push((url.to_string(), Span::Link, Some(url.to_string())));
                i += url.len() + 2;
                continue;
            }
        }
        if ch == 'h' && !alnum(prev) {
            if let Some(url) = url_at(rest) {
                flush(&mut plain, out);
                out.push((url.to_string(), Span::Link, Some(url.to_string())));
                i += url.len();
                continue;
            }
        }
        if matches!(ch, '*' | '_' | '~') {
            let run = rest.chars().take_while(|&c| c == ch).count();
            let kind = match (ch, run) {
                ('*', 1) | ('_', 1) => Some(Span::Italic),
                ('*', 2) => Some(Span::Bold),
                ('*', 3) => Some(Span::BoldItalic),
                ('~', 2) => Some(Span::Strike),
                _ => None,
            };
            let body = &rest[run..];
            let end = kind.filter(|_| opens(run, prev, body.chars().next())).and_then(|_| closer(body, ch, run));
            if let (Some(kind), Some(end)) = (kind, end) {
                flush(&mut plain, out);
                let mut inner = Vec::new();
                inline_toks(&body[..end], &mut inner);
                // what is inside takes the outer style; code, badges and links keep their own
                out.extend(inner.into_iter().map(|(t, sp, url)| {
                    let sp = match (kind, sp) {
                        (_, Span::Code | Span::Who(_) | Span::Link | Span::Strike) => sp,
                        (Span::Strike, _) => Span::Strike,
                        (Span::Bold, Span::Italic | Span::BoldItalic) | (Span::Italic, Span::Bold | Span::BoldItalic) => Span::BoldItalic,
                        _ => kind,
                    };
                    (t, sp, url)
                }));
                i += run + end + run;
                continue;
            }
            // a run that opens nothing is text, all of it: its second `*` is not tried again
            plain.push_str(&rest[..run]);
            i += run;
            continue;
        }
        plain.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut plain, out);
}

/// Inline markup, wherever a block takes it: `**bold**`, `*italic*` or `_italic_`, `~~struck~~`,
/// `` `code` ``, `[label](url)` and a bare `https://…` URL (a link span), `@[name]`, a person's
/// badge (the glyph and color every mention of that name gets; the theme decides them), and
/// `~[1 2 3]`, a sparkline. An unclosed or empty marker stays literal, and so does one that does
/// not hug its text (`2 * 3`, `snake_case`, `a ** b`), so ordinary asterisks, underscores and
/// backticks survive; so does an `@[` glued to the word before it (`user@[::1]` is an address,
/// not a mention). `\*` keeps a marker as text.
pub fn markup(s: &str) -> Vec<(String, Span)> {
    let mut toks = Vec::new();
    inline_toks(s, &mut toks);
    let mut out: Vec<(String, Span)> = Vec::new();
    for (t, sp, _) in toks {
        match out.last_mut() {
            Some((lt, lsp)) if *lsp == sp && !matches!(sp, Span::Who(_) | Span::Link | Span::Code) => lt.push_str(&t),
            _ => out.push((t, sp)),
        }
    }
    out
}

thread_local! {
    /// While `mentions` runs: the names of the `@[name]` mentions the parser meets.
    static MENTIONS: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

/// The names a text mentions (`@[name]`), in order, as `markup` reads them: the parser itself
/// reports each one, so a mention here is exactly a badge there.
pub fn mentions(s: &str) -> Vec<String> {
    MENTIONS.with(|m| *m.borrow_mut() = Some(Vec::new()));
    let mut toks = Vec::new();
    inline_toks(s, &mut toks);
    MENTIONS.with(|m| m.borrow_mut().take()).unwrap_or_default()
}

/// Is a table column's kind `who` (each cell a name drawn as its badge)?
pub fn is_who_column(c: &serde_json::Value) -> bool {
    col_kind(c) == ColKind::Who
}

/// A table row's cell in column `key` as the text it draws.
pub fn cell_text_of(row: &Block, key: &str) -> String {
    cell_text(cell_of(row, key))
}

/// The links in a text, in order: (label, URL). `margin doc` reads them to give a paragraph its
/// `target`, or one `link` row each.
pub fn links(s: &str) -> Vec<(String, String)> {
    let mut toks = Vec::new();
    inline_toks(s, &mut toks);
    let mut out: Vec<(String, String)> = Vec::new();
    for (t, _, url) in toks {
        if let Some(u) = url.filter(|u| !out.iter().any(|(_, o)| o == u)) {
            out.push((t, u));
        }
    }
    out
}

/// A text without its markers: what a line that draws no markup (a section's title, a table's
/// column title) shows.
pub fn unmarked(s: &str) -> String {
    markup(s).into_iter().map(|(t, _)| t).collect()
}

/// Draw one wrapped line of rich text; code takes aqua. `emph`: bold takes the theme's emphasis
/// color, so a lead-in reads first when scanning. A caller passes false when the line already
/// has a color that means something (a tone, a warning, a finished step's dim): there bold stays
/// in the line's own color, so the one emphasis color never overrides a meaning. Written through
/// the pen, on its ground.
// No caller can ask for a whole line in italic (the argument went 2026-12-21): a sentence or
// anything an author wrote as prose is drawn upright, because sulin's terminal font draws
// italic as a script, and a paragraph of it (a question's why, a `note` aside, a reply) was
// the least legible text on the board. Italic is left for a word or two: a span the author
// marked `*so*`, and the short refs after a step (`A1`).
// seven arguments: the line's place and its two looks (base color, emphasis) vary
// independently across its callers, and a struct for them would be built once per call
#[allow(clippy::too_many_arguments)]
pub(crate) fn rich(pen: &mut Pen, cx: &Ctx, x: u16, y: u16, line: &[(String, Span)], base: Rgb, emph: bool) -> u16 {
    rich_linked(pen, cx, x, y, line, base, emph, 0)
}

/// `rich`, with the line's link spans carrying the hyperlink `href` (a `Grid::link` number; 0:
/// none), so a terminal that knows OSC 8 opens the block's one URL from its label.
// eight arguments: `rich`'s seven and the link it carries
#[allow(clippy::too_many_arguments)]
fn rich_linked(pen: &mut Pen, cx: &Ctx, x: u16, y: u16, line: &[(String, Span)], base: Rgb, emph: bool, href: u16) -> u16 {
    let p = cx.p;
    let e = emph.then(|| theme::current().emphasis);
    let mut x = x;
    for (s, sp) in line {
        let mut st = span_style(p, *sp, base, e);
        if *sp == Span::Link {
            st.link = href;
        }
        x = pen.put(x, y, s, st);
    }
    x
}

/// A span's style, without a ground. Bold is `emph` when given, else the base color. A link is
/// underlined as a `link` row's label is.
pub(crate) fn span_style(p: &Palette, sp: Span, base: Rgb, emph: Option<Rgb>) -> Style {
    match sp {
        Span::Plain => Style::fg(base),
        Span::Bold => Style::fg(emph.unwrap_or(base)).bold(),
        Span::Code => Style::fg(p.aqua),
        Span::Who(c) => Style::fg(c),
        Span::Italic => Style::fg(base).italic(),
        Span::BoldItalic => Style::fg(emph.unwrap_or(base)).bold().italic(),
        Span::Strike => Style::fg(base).strike(),
        Span::Link => Style::fg(base).underline(vellum::style::Underline::Single, Some(p.bg4)),
    }
}

/// A text's markup wrapped to `room` cells.
pub(crate) fn wrap_markup(s: &str, room: usize) -> Vec<Vec<(String, Span)>> {
    wrap_runs(&markup(s), room.max(1))
}

/// Cut styled runs to `max` cells, ending in `…` when anything was dropped.
fn truncate_runs(runs: Vec<(String, Span)>, max: usize) -> Vec<(String, Span)> {
    let total: usize = runs.iter().map(|(s, _)| width(s)).sum();
    if total <= max {
        return runs;
    }
    let mut out = Vec::new();
    let mut left = max.saturating_sub(1);
    for (s, sp) in runs {
        let w = width(&s);
        if w <= left {
            left -= w;
            out.push((s, sp));
            continue;
        }
        let cut = truncate(&s, left + 1).trim_end_matches('…').to_string();
        out.push((cut, sp));
        break;
    }
    out.push(("…".into(), Span::Plain));
    out
}

/// A block's styled text wrapped to `room`, or, cut (`Ctx::cut`), its first line only, ending in
/// `…` when the text took more: the line is wrapped one cell narrower so the `…` fits.
fn text_lines(cx: &Ctx, runs: &[(String, Span)], room: usize) -> Vec<Vec<(String, Span)>> {
    let lines = wrap_runs(runs, room.max(1));
    if !cx.cut || lines.len() <= 1 {
        return lines;
    }
    if room < 2 {
        return vec![vec![("…".into(), Span::Plain)]];
    }
    let mut first = wrap_runs(runs, room - 1).swap_remove(0);
    first.push(("…".into(), Span::Plain));
    vec![first]
}

/// A block's parent and the sibling drawn just above it, when the doc holds it.
pub(crate) fn family<'a>(cx: &'a Ctx, b: &Block) -> (Option<&'a Block>, Option<&'a Block>) {
    let par = cx.doc.parent_of(&b.id);
    let siblings: &[Block] = par.map(|p| p.children.as_slice()).unwrap_or(cx.doc.blocks.as_slice());
    let prev = siblings.iter().position(|c| c.id == b.id).filter(|&i| i > 0).map(|i| &siblings[i - 1]);
    (par, prev)
}

/// The blank rows above a block inside a `prose` section (what `margin doc` writes), so a note
/// reads like a document: one between unlike blocks and between paragraphs, none between the
/// items of one list (a numbered list after a plain one is another list), between a paragraph and the `link` rows that open its links, or under the
/// section's header. None outside a prose section: there each component keeps its own rule.
pub(crate) fn prose_gap(par: Option<&Block>, prev: Option<&Block>, b: &Block) -> Option<u16> {
    par.filter(|p| p.kind == "section" && p.flag("prose"))?;
    let Some(prev) = prev else { return Some(0) };
    // one list: bullets of one flavor (plain, numbered, or a checklist)
    let flavor = |x: &Block| (numbered(x.s("text")).is_some(), x.opt("task").is_some());
    let tight = match (prev.kind.as_str(), b.kind.as_str()) {
        ("bullet", "bullet") => flavor(prev) == flavor(b),
        ("link", "link") | ("text" | "bullet", "link") => true,
        _ => false,
    };
    Some(!tight as u16)
}

/// A block's quote depth (`quote`), at most four bars.
fn quote_depth(b: &Block) -> u16 {
    b.num("quote").unwrap_or(0.0).clamp(0.0, 4.0) as u16
}

/// What a paragraph or bullet with a `target` adds while it has the focus: the URL itself, dim,
/// wrapped under the text from column `x` (and the `mg:open` token when the mouse is off), so
/// the address behind a label can always be read. Returns the rows it needs; `draw_target`
/// draws them.
fn target_rows(cx: &Ctx, b: &Block, x: u16, w: u16) -> Vec<String> {
    match b.opt("target").filter(|_| in_full(cx, b)) {
        Some(t) => {
            let tw = if cx.mouse { 0 } else { width(&short("open", &b.id, None)) + 2 };
            wrap(t, (w.saturating_sub(x + 1) as usize).saturating_sub(tw).max(8))
        }
        None => Vec::new(),
    }
}

/// Draw `target_rows` from row `y`, and return the block's buttons: with the mouse on, every row
/// from `top` down opens the target. The pen holds the block's whole grid.
fn draw_target(pen: &mut Pen, cx: &Ctx, b: &Block, x: u16, top: u16, y: u16, rows: &[String]) -> Vec<(u16, u16, u16, String)> {
    if b.opt("target").is_none() {
        return Vec::new();
    }
    let (p, w) = (cx.p, pen.clip.w);
    for (i, l) in rows.iter().enumerate() {
        pen.put(x, y + i as u16, l, Style::fg(p.grey1));
    }
    let t = short("open", &b.id, None);
    if cx.mouse {
        return (top..pen.clip.h).map(|r| (x, r, w.saturating_sub(x + 1), t.clone())).collect();
    }
    if !rows.is_empty() {
        parts::token(pen, w.saturating_sub(width(&t) as u16 + 1), y, &t, p, fl(cx, &b.id));
    }
    Vec::new()
}

/// The hyperlink number for a block's `target` when it is a web address (0: none).
fn href(pen: &mut Pen, b: &Block) -> u16 {
    b.opt("target").filter(|t| t.starts_with("http")).map(|t| pen.g.link(t)).unwrap_or(0)
}

/// Draw one block. `w` is the grid width (content + 2), `depth` its nesting, `first` whether it's
/// the first top-level item (sections leave a blank row above themselves otherwise).
pub fn draw(cx: &Ctx, b: &Block, w: u16, depth: usize, first: bool) -> Drawn {
    let measured = w.min(measure(b));
    let mut d = draw_kind(cx, b, measured, depth, first);
    if measured < w {
        if let Some(src) = d.grid.take() {
            let mut g = Grid::new(w, src.h);
            let a = g.area();
            Pen::new(&mut g, a, cx.p.bg0, a).g.blit(&src, 0, src.h, 0, 0, a);
            d.grid = Some(g);
        }
    }
    if let (Some(pr), Some(g)) = (crate::select::open_proposal(b, cx.state), d.grid.as_ref()) {
        let (g2, btns) = proposal_strip(cx, &b.id, pr, g, w, if depth > 0 { 3 } else { 1 });
        d.grid = Some(g2);
        d.buttons.extend(btns);
    }
    if !first && d.lead == 0 && apart(cx, b) {
        lower(&mut d, cx.p.bg0);
    }
    d
}

/// The most cells a line of words runs: past this the eye loses its way back to the next line's
/// start.
pub(crate) const MEASURE: u16 = 92;

/// The cells a block is drawn in at most, however wide its column: what is read as words, and
/// what stands at a row's right end (a time, `stop`, a result), stays near the words it belongs
/// to. Code, tables, plots, maps and the kinds that fill their width have no such limit.
fn measure(b: &Block) -> u16 {
    /// A strip's label, up to 18 runs and their count, near each other.
    const RUNS_W: u16 = 60;
    match b.kind.as_str() {
        "runs" if b.f.get("values").and_then(|v| v.as_array()).is_some_and(|v| v.len() <= 18) => RUNS_W,
        "section" if !boxed(b) => MEASURE,
        "text" | "bullet" | "claim" | "question" | "todo" | "status" | "decided" | "link" | "progress" | "row" | "runs" => MEASURE,
        _ => u16::MAX,
    }
}

/// The cells a block of words is drawn in, given `w`.
pub(crate) fn words_w(b: &Block, w: u16) -> u16 {
    measure(b).min(w)
}

/// The cells a block's own row takes in `w`, where that is less than all of them: how far the
/// ground of a focused row runs, so it ends where the row does and not at the pane's far edge.
pub(crate) fn ground_w(b: &Block, depth: usize, w: u16) -> u16 {
    let own = match b.kind.as_str() {
        "stop" => crate::stops::words_end(depth),
        "tr" => table_drawn_w(&b.id).map_or(w, |t| t + 1),
        // (as wide as the longest names its map lists; one that shows counts fills its pane)
        "node" => {
            b.f.get("_map")
                .and_then(|v| serde_json::from_value::<crate::depmap::Map>(v.clone()).ok())
                .and_then(|m| {
                    let ind = indent(depth.saturating_sub(1 + m.row.level));
                    graph_names(&m.cols, w, ind).map(|[_, (x, room)]| x + 3 + (m.cols.used_w as u16).min(room.saturating_sub(2)))
                })
                .unwrap_or(w)
        }
        "code" => {
            let natural = b.s("text").replace('\t', "    ").lines().map(width).max().unwrap_or(0) + 2;
            let ind = indent(depth);
            ind + crate::diffblock::panel(natural, w.saturating_sub(ind + 1))
        }
        _ => measure(b),
    };
    own.min(w)
}

/// Is this block a thing to work through rather than a row to read past: an open question, a
/// diff? Each stands a row apart from its neighbours. Tight against each other, a question, a
/// claim and a diff read as one wall (sulin's boards, 2026-12-21).
fn stands_alone(cx: &Ctx, b: &Block) -> bool {
    (b.kind == "question" && !question_resolved(cx, b)) || b.kind == "diff"
}

/// Does a blank row belong above `b`: it or the sibling above it stands alone. A section keeps
/// its own row above its header, and a note's rows are `prose_gap`'s.
fn apart(cx: &Ctx, b: &Block) -> bool {
    let (par, prev) = family(cx, b);
    let Some(prev) = prev.filter(|_| b.kind != "section" && !par.is_some_and(|p| p.kind == "columns" || p.flag("prose"))) else {
        return false;
    };
    stands_alone(cx, b) || stands_alone(cx, prev)
}

/// A drawn block with a blank row above it.
fn lower(d: &mut Drawn, ground: Rgb) {
    let Some(g) = d.grid.as_ref() else { return };
    d.grid = Some(reframe(g, g.h, 1, ground));
    d.lead += 1;
    for b in &mut d.buttons {
        b.1 += 1;
    }
}

/// The author's proposal to change one of the person's decisions, under the block it targets: what and why
/// on one line, accept and decline on the next (buttons in mouse mode, tokens otherwise). Purple
/// is his colour: the decision is still his.
fn proposal_strip(cx: &Ctx, id: &str, pr: &serde_json::Value, g: &Grid, w: u16, ind: u16) -> (Grid, Vec<(u16, u16, u16, String)>) {
    let (p, g0) = (cx.p, cx.p.bg0);
    let h = g.area().h;
    let mut out = Grid::new(w, h + 2);
    let a = out.area();
    let mut pen = Pen::new(&mut out, a, g0, a);
    pen.g.blit(g, 0, h, 0, 0, a);
    let what = format!("{}{}", pr["verb"].as_str().unwrap_or("?"), pr["value"].as_str().map(|v| format!(" {v}")).unwrap_or_default());
    let x = pen.put(ind + 2, h, icon::ROBOT, Style::fg(p.purple).bold());
    // (two cells after the robot: the icon draws wider than its cell, as TX allows for on rows)
    let x = pen.put(x + 2, h, "proposes", Style::fg(p.grey1));
    let x = parts::tag(&mut pen, x + 1, h, &format!(" {what} "), p.purple);
    let why = pr["why"].as_str().unwrap_or("");
    if !why.is_empty() {
        let room = w.saturating_sub(x + 2) as usize;
        pen.put(x + 1, h, &truncate(why, room), Style::fg(p.grey2));
    }
    let mut buttons = Vec::new();
    let mut x = ind + 4;
    for (verb, label, c) in [("accept", " accept ", p.green), ("decline", " decline ", p.grey1)] {
        let t = short(verb, id, None);
        if cx.mouse {
            let e = parts::tag(&mut pen, x, h + 1, label, c);
            buttons.push((x, h + 1, e - x, t));
            x = e + 1;
        } else {
            x = parts::token(&mut pen, x, h + 1, &t, p, fl(cx, id)) + 2;
        }
    }
    (out, buttons)
}

/// The look of a bordered section's box (`boxed`): the border quiet like a card's, purple
/// while the section has the focus; the mark and the title coloured as an unbordered header's,
/// except an emphasis section's title, which takes its tone (yellow without one) as its ring does.
pub fn section_look<'a>(p: &Palette, b: &'a Block, depth: usize, open: bool, summary: &'a str, ring: &'a Ring) -> parts::Section<'a> {
    parts::Section {
        title: b.s("title"),
        summary,
        folded: !open,
        marks: Some((icon::DOWN, icon::RIGHT)),
        ring,
        corners: parts::Corners::Round,
        title_ink: if variant(b) == "emphasis" { emphasis_ink(p, b) } else { tone(p, b.s("tone"), if depth > 0 { p.blue } else { p.green }) },
        mark_ink: if open { p.purple } else { p.grey1 },
        summary_ink: note_ink(p, b),
    }
}

/// The ink of a section's note: its `note_tone`, grey without one, and grey for what stands in
/// the note's place when the section is stale (its age).
fn note_ink(p: &Palette, b: &Block) -> Rgb {
    if stale_section_note(b).is_some() {
        return p.grey1;
    }
    tone(p, b.s("note_tone"), p.grey1)
}

/// Does the section say how many blocks it holds while it is folded and has no `summary`? Yes,
/// unless its author wrote `count: false`. An open section never counts its own rows.
fn counted(b: &Block) -> bool {
    b.f.get("count").and_then(|v| v.as_bool()) != Some(false)
}

/// A section's look: `variant` when set, else "card" for `border: true`, else "" (the plain
/// header).
fn variant(b: &Block) -> &str {
    match b.s("variant") {
        "" if b.flag("border") => "card",
        v => v,
    }
}

/// Does the section draw as a box (its title in the top border, sides beside its children, a
/// bottom border)? `border: true`, or a card or emphasis variant; a variant wins over `border`.
/// The scene's box logic asks this, never the fields, so it cannot miss a look.
pub fn boxed(b: &Block) -> bool {
    matches!(variant(b), "card" | "emphasis")
}

/// An emphasis section's ink, for its resting ring and its title: its tone, yellow without one.
fn emphasis_ink(p: &Palette, b: &Block) -> Rgb {
    tone(p, b.s("tone"), p.yellow)
}

/// A bordered section's ring: purple with the focus, else a card's resting edge, or for an
/// emphasis section its tone, folded or open, so an important box stands out in a stack.
pub fn section_ring(p: &Palette, b: &Block, focused: bool) -> Ring {
    Ring::Plain(if focused {
        p.purple
    } else if variant(b) == "emphasis" {
        emphasis_ink(p, b)
    } else {
        p.bg3
    })
}

/// Where a bordered section's box sits in an item grid `w` wide, for a section at `depth`:
/// its first column and its width. A top-level box spans what a card spans.
pub fn section_box(w: u16, depth: usize) -> (u16, u16) {
    let x = indent(depth);
    (x, w.saturating_sub(x + 1))
}

/// The top border of a bordered section, one row: the fold mark, the title, and at the right
/// end the note while open; folded, the summary, else the note, else how many items are
/// inside. The sides beside its children and the bottom border are the scene's rows
/// (scene.rs), since each child is a row of its own in the list. Folded, this row is the whole
/// section: one rule with straight ends and nothing under it (until 2026-12-21 a bottom border
/// closed it into an empty box two rows tall).
fn section_head(cx: &Ctx, b: &Block, w: u16, depth: usize, open: bool) -> Drawn {
    let (p, g0) = (cx.p, cx.p.bg0);
    // a blank row above an open box that follows something drawn (the scene says so, `_gap`):
    // an open box reads apart from what is above it, and folded ones stack with nothing between
    let top = b.flag("_gap") as u16;
    let mut g = Grid::new(w, 1 + top);
    let a = g.area();
    let mut pen = Pen::new(&mut g, a, g0, a);
    let n = crate::doc::cells_of(&b.children).len();
    let mut right = if open {
        b.s("note").to_string()
    } else {
        match b.opt("summary").unwrap_or(b.s("note")) {
            "" if n > 0 && counted(b) => format!("{n} item{}", if n == 1 { "" } else { "s" }),
            t => t.to_string(),
        }
    };
    let (x, bw) = section_box(w, depth);
    // children that expired are counted after the note, where the border has room for both
    // (the border shows its right-hand words whole or not at all); recoloured below. Stale ones
    // are counted before them and kept the longest; a stale section says so in place of its note
    let gone = expired_note(b);
    let stale = stale_note(b);
    if let Some(s) = stale_section_note(b) {
        right = s;
    } else if !stale.is_empty() {
        let fits = |s: &str| width(s) + width(b.s("title")) + 12 <= bw as usize;
        let mut tail = stale.clone();
        if !gone.is_empty() && fits(&format!("{tail}  {gone}")) {
            tail = format!("{tail}  {gone}");
        }
        right = if !right.is_empty() && fits(&format!("{right}  {tail}")) { format!("{right}  {tail}") } else { tail };
    } else if !gone.is_empty() {
        let both = if right.is_empty() { gone.clone() } else { format!("{right}  {gone}") };
        if width(&both) + width(b.s("title")) + 12 <= bw as usize || right.is_empty() {
            right = both;
        }
    }
    // without mouse reporting, a double-clicked token is the only pointer route to a fold: it
    // stands at the right end of the border, after the note where both fit
    if n > 0 && !cx.mouse {
        let t = short("fold", &b.id, None);
        let both = format!("{right}  {t}");
        right = if !right.is_empty() && width(&both) + width(b.s("title")) + 12 <= bw as usize { both } else { t };
    }
    let ring = section_ring(p, b, cx.focused == Some(b.id.as_str()));
    parts::section_row(&mut pen, x, top, bw, &section_look(p, b, depth, open, &right, &ring), 0, 2, cx.now, cx.m);
    // folded, the rule runs straight out: a corner would turn down to a side that is not there
    if !open && bw >= 2 {
        for ex in [x, x + bw - 1] {
            pen.put(ex, top, "─", Style::fg(ring.color(0.0, cx.now, cx.m)));
        }
    }
    // the border draws its words in one ink: the count takes the quieter one, where it was drawn
    if !gone.is_empty() {
        let row: Vec<String> = (0..w).map(|cx| g.get(cx, top).map(|c| c.sym.as_str(&mut [0; 4]).to_string()).unwrap_or_default()).collect();
        let n = gone.chars().count();
        if let Some(at) = (0..row.len().saturating_sub(n - 1)).rev().find(|&i| row[i..i + n].concat() == gone) {
            for c in at..at + n {
                if let Some(cell) = g.get_mut(c as u16, top) {
                    cell.style.fg = Some(p.grey0);
                }
            }
        }
    }
    Drawn { grid: Some(g), lead: top, ..Default::default() }
}

/// "+N expired" for a section some of whose children expired (`_expired`, set by the scene from
/// doc.rs `unexpired`), else "".
fn expired_note(b: &Block) -> String {
    match b.num("_expired").unwrap_or(0.0) as usize {
        0 => String::new(),
        n => format!("+{n} expired"),
    }
}

/// The width of a status row's text column: the left half of the row, less its indent and
/// glyph, and never more than 24 cells. A timer's label uses the same column (`status_result_x`).
pub(crate) fn status_text_width(w: u16, ind: u16) -> usize {
    // past ~60 columns a half-row column put the result a screen away from its name (54 cells
    // over at 104): pairs across a blank half screen do not read as pairs
    (w / 2).min(24 + ind + TX).saturating_sub(ind + TX) as usize
}

/// Where a status row's result starts, given how wide its text came out: two cells after the
/// text column, or after the text where it runs wider. The status rows and the labelled timers
/// both place their value here, so a run of them shares one left edge.
pub(crate) fn status_result_x(w: u16, ind: u16, text_w: u16) -> u16 {
    (ind + TX + status_text_width(w, ind) as u16 + 2).max(ind + TX + text_w + 2)
}

/// A block of a kind behind the trait (kinds.rs): margin sizes it (`rows`, clamped to 1..=200),
/// fills the whole grid with the ground, and lends the kind a pen clipped to its area: from the
/// block's indent to one cell short of the grid's edge, as a text row's, `lead` blank rows down.
/// A `target` makes the area's rows its button with the mouse on, as a status row's; enter
/// opens it through the app's generic route (app.rs `Act::Activate`).
pub(crate) fn draw_trait(cx: &Ctx, k: &dyn crate::kinds::Kind, b: &Block, w: u16, depth: usize, lead: u16, edge: bool) -> Drawn {
    let ind = indent(depth);
    let mut kcx = crate::kinds::Ctx {
        area: Rect::new(ind, lead, w.saturating_sub(ind + 1), 0),
        p: cx.p,
        now: cx.now,
        wall: cx.wall,
        m: cx.m,
        focused: cx.focused == Some(b.id.as_str()),
        cut: cx.cut,
        inner: cx,
    };
    kcx.area.h = k.rows(b, &kcx).clamp(1, 200);
    let mut g = Grid::new(w, lead.saturating_add(kcx.area.h));
    let all = g.area();
    Pen::new(&mut g, all, cx.p.bg0, all);
    // (a built-in that drew to the grid's last cell before it moved behind the trait keeps doing so)
    let clip = if edge { Rect::new(kcx.area.x, kcx.area.y, w.saturating_sub(kcx.area.x), kcx.area.h) } else { kcx.area };
    let drawn = k.draw(&mut g.pen(cx.p.bg0, clip), b, &kcx);
    let a = kcx.area;
    let buttons = match b.opt("target") {
        Some(_) if cx.mouse => (a.y..a.y + a.h).map(|y| (a.x, y, a.w, short("open", &b.id, None))).collect(),
        _ => Vec::new(),
    };
    // a period a frame can keep up with, or none: a kind asking for 0 or NaN would spin the pane
    let tick = drawn.tick.filter(|t| t.is_finite() && *t > 0.0).map(|t| t.max(0.05));
    Drawn { grid: Some(g), tick, buttons, lead, ..Default::default() }
}

/// A context for drawing outside the pane (`kinds::lines`): `doc` and an empty state, the given
/// wall clock, `now` 0, no motion, no focus, no mouse, no images.
pub(crate) fn with_still_ctx<R>(doc: &Doc, wall: f64, cut: bool, f: impl FnOnce(&Ctx) -> R) -> R {
    let state = State::default();
    let (flash, progress, images, pulse) = (HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
    let cx = Ctx {
        doc,
        state: &state,
        p: &vellum::color::EVERFOREST,
        now: 0.0,
        wall,
        m: Motion { on: false, slow: 1.0 },
        delivered: 0,
        linked: false,
        route: "",
        stuck: false,
        consumer: "",
        flash: &flash,
        progress: &progress,
        kitty: false,
        cell: (10, 20),
        images: &images,
        focused: None,
        pulse: &pulse,
        pulse_period: 2.4,
        pulse_breaths: 0.0,
        mouse: false,
        flog: false,
        cut,
        entry: None,
        plots: Default::default(),
        sorts: &NO_SORTS,
    };
    f(&cx)
}

fn draw_kind(cx: &Ctx, b: &Block, w: u16, depth: usize, first: bool) -> Drawn {
    let g0 = cx.p.bg0;
    let ind: u16 = indent(depth);
    let p = cx.p;
    // the kinds behind the trait (kinds.rs): margin's own first, then a builder's
    if let Some(k) = crate::kinds::builtin(&b.kind) {
        return draw_trait(cx, k, b, w, depth, k.lead(cx, b, depth, first), k.reaches_edge());
    }
    if let Some(k) = crate::kinds::registered(&b.kind) {
        return draw_trait(cx, k, b, w, depth, 0, false);
    }
    match b.kind.as_str() {
        "section" => {
            let open = !b.flag("_folded");
            if boxed(b) {
                return section_head(cx, b, w, depth, open);
            }
            // a quiet section's header is lowered so a reader can skip it: grey, not bold, no
            // count, no breathing room above
            let quiet = variant(b) == "quiet";
            // breathing room above a top-level section, or an open nested one; a run of folded
            // nested sections stays tight so it reads as one list
            let top = if quiet || first || (depth > 0 && !open) { 0 } else { 1 };
            let mut g = Grid::new(w, 1 + top);
            let a = g.area();
            let mut pen = Pen::new(&mut g, a, g0, a);
            let y = top;
            let x0 = indent(depth);
            let (ch, chc) = if open && !quiet {
                (icon::DOWN, p.purple)
            } else if open {
                (icon::DOWN, p.grey1)
            } else {
                (icon::RIGHT, p.grey1)
            };
            let heavy = |s: Style| if quiet { s } else { s.bold() };
            pen.put(x0, y, ch, heavy(Style::fg(chc)));
            // headers carry colour so the eye finds them: green at the top level, blue nested
            let tc = if quiet { p.grey2 } else { tone(p, b.s("tone"), if depth > 0 { p.blue } else { p.green }) };
            // the row ends a cell short of the grid, as every row does (the scrollbar's column):
            // a title longer than that is cut with an ellipsis
            let last = w.saturating_sub(1);
            let title = truncate(b.s("title"), last.saturating_sub(x0 + 2) as usize);
            let mut x = pen.put(x0 + 2, y, &title, heavy(Style::fg(tc)));
            let n = crate::doc::cells_of(&b.children).len();
            // a stale section is one row of old news: its age says it, not how much is inside
            let stale_sec = stale_section_note(b);
            // the count stands for what a folded section hides, when no `summary` says it: an
            // open section's rows are under it, and a number the reader can see by looking is
            // noise ("Now 3", sulin's board, 2026-12-21). A quiet grey number, whole or nothing:
            // one the row has no room for is left out. Not a chip: a chip beside every header
            // read as a second title
            let count = format!("{n}");
            let hidden = !open && b.opt("summary").is_none();
            if n > 0 && hidden && counted(b) && !quiet && stale_sec.is_none() && x + 1 + width(&count) as u16 + 2 <= last {
                x = pen.put(x + 1, y, &count, Style::fg(p.grey1));
            }
            // without mouse reporting, a double-clicked token is the only pointer route to a fold
            let mut edge = w;
            if n > 0 && !cx.mouse {
                let t = short("fold", &b.id, None);
                let tw = width(&t) as u16;
                if w > x + tw + 4 {
                    edge = w.saturating_sub(tw + 1);
                    parts::token(&mut pen, edge, y, &t, p, fl(cx, &b.id));
                }
            }
            let note = match &stale_sec {
                Some(s) => s.clone(),
                None if open => b.s("note").to_string(),
                None => b.opt("summary").unwrap_or(b.s("note")).to_string(),
            };
            let (mut end, mut room) = (edge.saturating_sub(1).max(1), edge.saturating_sub(x + 3) as usize);
            // stale and expired children are counted after the note, the quietest things on the
            // row, `◷ N stale` before `+N expired`. Short of room the note is cut first, then the
            // expired count goes; the stale count goes last
            let (stale, gone) = (if stale_sec.is_some() { String::new() } else { stale_note(b) }, expired_note(b));
            let stale_fits = !stale.is_empty() && room >= width(&stale);
            let left = if stale_fits { room.saturating_sub(width(&stale) + 2) } else { room };
            if !gone.is_empty() && left >= width(&gone) {
                end = right(&mut pen, y, &gone, Style::fg(p.grey0), end).saturating_sub(1);
                room = room.saturating_sub(width(&gone) + 2);
            } else if !gone.is_empty() && !stale.is_empty() {
                // a count that went: the note, which gives way before it, goes too
                room = 0;
            }
            if stale_fits {
                end = right(&mut pen, y, &stale, Style::fg(p.grey1), end).saturating_sub(1);
                room = room.saturating_sub(width(&stale) + 2);
            } else if !stale.is_empty() {
                room = 0;
            }
            if !note.is_empty() && room > 4 {
                right(&mut pen, y, &truncate(&note, room), Style::fg(note_ink(p, b)), end);
            }
            Drawn { grid: Some(g), lead: top, ..Default::default() }
        }
        "text" => {
            let style = b.s("style");
            let base = match style {
                "dim" | "note" => p.grey1,
                "warn" => p.yellow,
                _ => p.fg,
            };
            let base = tone(p, b.s("tone"), base);
            // a quote: one bar a level at the left, the text past them
            let q = quote_depth(b);
            let (par, prev) = family(cx, b);
            // what follows a trail stands clear of its line
            let gap = prose_gap(par, prev, b).unwrap_or(prev.is_some_and(|c| c.kind == "stops") as u16);
            let x = ind + 2 * q;
            let lines = text_lines(cx, &markup(b.s("text")), w.saturating_sub(x + 1) as usize);
            let url = target_rows(cx, b, x, w);
            let mut g = Grid::new(w, gap + (lines.len() + url.len()) as u16);
            let a = g.area();
            let mut pen = Pen::new(&mut g, a, g0, a);
            let link = href(&mut pen, b);
            // the bars run through the blank row between two paragraphs of one quote
            let above = prev.filter(|pv| pv.kind == "text").map(quote_depth).unwrap_or(0).min(q);
            for y in 0..a.h {
                for k in 0..(if y < gap { above } else { q }) {
                    pen.put(ind + 2 * k, y, "▎", Style::fg(p.grey0));
                }
            }
            for (i, l) in lines.iter().enumerate() {
                rich_linked(&mut pen, cx, x, gap + i as u16, l, base, b.s("tone").is_empty() && style != "warn", link);
            }
            let buttons = draw_target(&mut pen, cx, b, x, gap, gap + lines.len() as u16, &url);
            Drawn { grid: Some(g), buttons, lead: gap, ..Default::default() }
        }
        "tail" => {
            // a block type margin no longer has (`margin tail`, removed 2026-11): a board made
            // before then still loads, and what is left of the block is its title, dim
            let title = fit_lines(b.s("title"), w.saturating_sub(ind + 1) as usize, in_full(cx, b));
            let mut g = Grid::new(w, title.len().max(1) as u16);
            let a = g.area();
            let mut pen = Pen::new(&mut g, a, g0, a);
            for (i, l) in title.iter().enumerate() {
                pen.put(ind, i as u16, l, Style::fg(p.grey1));
            }
            Drawn { grid: Some(g), ..Default::default() }
        }
        "code" => {
            // monospace lines on a raised ground with a gutter rule: a line of code is a row,
            // and one longer than the pane ends in `…`
            // a tab is an indent four cells wide here, so tab-indented code keeps its shape
            // (vellum's `put` would draw one blank cell for it: no tab stops in the toolkit)
            let src = b.s("text").replace('\t', "    ");
            let lines: Vec<&str> = src.lines().collect();
            // the language's colors, when the label names one (highlight.rs); parsed once per text
            let hl = crate::highlight::lines(b.s("language"), &src);
            // two code blocks in a row get a blank row between them, or they read as one block
            let (par, prev) = family(cx, b);
            let top = prose_gap(par, prev, b).unwrap_or(prev.map(|c| c.kind == "code").unwrap_or(false) as u16);
            let room = w.saturating_sub(ind + 4) as usize;
            let natural = lines.iter().map(|l| width(l)).max().unwrap_or(0) + 2;
            let pw = crate::diffblock::panel(natural, w.saturating_sub(ind + 1));
            let mut g = Grid::new(w, lines.len().max(1) as u16 + top);
            let a = g.area();
            let mut pen = Pen::new(&mut g, a, g0, a);
            for (n, whole) in lines.iter().enumerate() {
                let y = n as u16 + top;
                let l = &truncate(whole, room);
                pen.g.tint(Rect::new(ind, y, pw, 1), p.bg1);
                // the raised ground of the row just tinted
                let mut raised = pen.on(p.bg1);
                raised.put(ind, y, "▏", Style::fg(p.bg4));
                match hl.as_ref().and_then(|h| h.get(n)) {
                    None => {
                        raised.put(ind + 2, y, l, Style::fg(p.aqua));
                    }
                    Some(line) => {
                        // (the … of a cut stands where a character was and takes the dim of
                        // punctuation)
                        let roles = crate::highlight::per_char(line);
                        let whole: Vec<char> = whole.chars().collect();
                        let (mut x, mut run, mut run_role) = (ind + 2, String::new(), crate::highlight::Role::Plain);
                        for (k, c) in l.chars().enumerate() {
                            let r = match whole.get(k) {
                                Some(&o) if o == c => roles.get(k).copied().unwrap_or(crate::highlight::Role::Plain),
                                _ => crate::highlight::Role::Punct,
                            };
                            if r != run_role && !run.is_empty() {
                                x = raised.put(x, y, &run, Style::fg(crate::highlight::color(p, run_role)));
                                run.clear();
                            }
                            run_role = r;
                            run.push(c);
                        }
                        raised.put(x, y, &run, Style::fg(crate::highlight::color(p, run_role)));
                    }
                }
            }
            let lang = b.s("language");
            if !lang.is_empty() && !lines.is_empty() {
                let lw = width(lang) as u16;
                if width(lines[0]) as u16 + lw + 4 < pw {
                    pen.on(p.bg1).put(ind + pw - lw - 1, top, lang, Style::fg(p.grey0));
                }
            }
            Drawn { grid: Some(g), lead: top, ..Default::default() }
        }
        "bullet" => {
            // `_level` (bullets above this one) and `_gap` come from the scene's flatten
            let level = b.num("_level").unwrap_or(0.0) as u16;
            let (par, prev) = family(cx, b);
            let gap = prose_gap(par, prev, b).unwrap_or(b.flag("_gap") as u16);
            // a sub-bullet is a child, so its depth already puts it two cells in: under its
            // parent's text, as a section's content sits under its title
            let x = ind;
            // a counted item ("1. first", "2) second") wears its number where the bullet would
            // be: a bullet and a number together say the same thing twice
            let counted = numbered(b.s("text"));
            // a note's checklist item wears its box where the bullet would be
            let task = b.opt("task");
            let (glyph, text) = match (&counted, task) {
                (_, Some(t)) => (if t == "done" { "☑" } else { "☐" }, b.s("text")),
                (Some((n, rest)), _) => (n.as_str(), rest.as_str()),
                _ => (["•", "◦", "▪"][level as usize % 3], b.s("text")),
            };
            let tx = x + width(glyph) as u16 + 1;
            let (gc, tc) = if level == 0 { (p.green, p.fg) } else { (p.grey1, p.grey2) };
            let gc = if task == Some("open") { p.grey1 } else { gc };
            let gc = tone(p, b.s("tone"), gc);
            let tc = if b.s("tone").is_empty() { tc } else { gc };
            let lines = text_lines(cx, &markup(text), w.saturating_sub(tx + 1) as usize);
            let url = target_rows(cx, b, tx, w);
            let mut g = Grid::new(w, (lines.len() + url.len()) as u16 + gap);
            let a = g.area();
            let mut pen = Pen::new(&mut g, a, g0, a);
            let link = href(&mut pen, b);
            pen.put(x, gap, glyph, Style::fg(gc).bold());
            for (i, l) in lines.iter().enumerate() {
                rich_linked(&mut pen, cx, tx, gap + i as u16, l, tc, b.s("tone").is_empty(), link);
            }
            let buttons = draw_target(&mut pen, cx, b, tx, gap, gap + lines.len() as u16, &url);
            Drawn { grid: Some(g), buttons, lead: gap, ..Default::default() }
        }
        "todo" => {
            // a step's text wraps, in a dependency chain too: there the rows under the first carry
            // the lanes that pass through, so they stay joined. The grid starts tall and is cut
            // to the rows used
            const TODO_ROWS: u16 = 16;
            let mut g = Grid::new(w, TODO_ROWS);
            let a = g.area();
            let mut pen = Pen::new(&mut g, a, g0, a);
            let st = todo_status(cx, b);
            let mine = decision(cx, &b.id).map(|d| crate::who::is_human(&d.by)).unwrap_or(false);
            let mut tick = None;
            let (gl, col) = match st.as_str() {
                "done" => (icon::DONE.to_string(), p.green),
                "doing" => {
                    tick = Some(0.1);
                    (parts::spinner(cx.now, cx.m).to_string(), p.yellow)
                }
                "blocked" => (icon::WAITS.to_string(), p.orange),
                "skipped" => (icon::SKIP.to_string(), p.grey1),
                "next" => (icon::NEXT.to_string(), p.purple),
                _ => (icon::TODO.to_string(), status_color(p, "todo")),
            };
            // a step resting on a struck claim is stale: red, whatever its status says
            let is_stale = stale(cx.state, b);
            // sulin's own step: pink while open (his colour), with his mark after the text
            let own = yours(cx.state, b);
            let col = if is_stale {
                p.red
            } else if own && !matches!(st.as_str(), "done" | "skipped") {
                p.purple
            } else {
                col
            };
            let f = fl(cx, &b.id);
            // in a section with `after` edges the status glyph is the graph's node, with the lanes
            // drawn around it (graph.rs): one link in a section must not cost its other steps their
            // marks. An open or done step with a link is drawn as a node that joins its lines
            let lane = b.f.get("_graph").cloned();
            let gx0 = ind;
            // the lanes that leave this row downward: (column, color), drawn again as plain
            // verticals on every row the step takes under its first
            let mut through: Vec<(u16, Rgb)> = Vec::new();
            let ind = match &lane {
                Some(gv) => {
                    let colors: Vec<Option<Rgb>> =
                        gv["colors"].as_array().map(|a| a.iter().map(|c| c.as_str().map(Rgb::hex)).collect()).unwrap_or_default();
                    let row = crate::graph::Row {
                        edges: Vec::new(),
                        cells: gv["cells"].as_str().unwrap_or("").chars().collect(),
                        node: gv["node"].as_u64().unwrap_or(0) as usize,
                        up: gv["u"].as_bool().unwrap_or(false),
                        down: gv["d"].as_bool().unwrap_or(false),
                        left: gv["l"].as_bool().unwrap_or(false),
                        right: gv["r"].as_bool().unwrap_or(false),
                    };
                    let linked = row.up || row.down || row.left || row.right;
                    let joined = (linked && matches!(st.as_str(), "todo" | "done")).then(|| crate::graph::node_glyph(&row, st == "done"));
                    let node = joined.map(|c| crate::graph::glyph(c, cx.flog).to_string()).unwrap_or_else(|| gl.clone());
                    for (i, c) in row.cells.iter().enumerate() {
                        // a line takes its edge's colour (the scene blends the two steps')
                        let lc = colors.get(i).copied().flatten().unwrap_or(p.grey0);
                        let c = *c;
                        if c == crate::graph::NODE {
                            pen.put(gx0 + i as u16, 0, &node, Style::fg(col.mix(p.purple, f)).bold());
                        } else {
                            let mut buf = [0u8; 4];
                            pen.put(gx0 + i as u16, 0, crate::graph::glyph(c, cx.flog).encode_utf8(&mut buf), Style::fg(lc));
                        }
                        if crate::graph::continues_down(c) {
                            through.push((gx0 + i as u16, lc));
                        } else if c == crate::graph::NODE && row.down {
                            // the edge that starts at this step starts in its color
                            through.push((gx0 + i as u16, status_color(p, &st)));
                        }
                    }
                    // the text starts after the lanes; the node column is the clickable glyph
                    (gx0 + row.cells.len() as u16).saturating_sub(TX)
                }
                None => {
                    pen.put(ind, 0, &gl, Style::fg(col.mix(p.purple, f)).bold());
                    ind
                }
            };
            let node_x = lane.as_ref().map(|gv| gx0 + gv["node"].as_u64().unwrap_or(0) as u16).unwrap_or(gx0);
            // its id, dim, the way claims show theirs: what the author names in chat, sulin can see.
            // A long id (a slug made from the text) stays hidden; `i` shows every id
            // The ids of one section's steps share a column as wide as the widest of them, so
            // `c9` and `c10` start their text in the same place
            let idw = id_column(cx, &b.id, &["todo"], true);
            if short_id(&b.id) {
                pen.put(ind + TX, 0, &b.id, Style::fg(p.grey0));
            }
            let tx = if idw > 0 { ind + TX + idw + 1 } else { ind + TX };
            // sulin's controls. With the mouse on they are buttons on every open row, always in
            // reach (they act on release without a drag, so a stray press-and-drag hits nothing);
            // with the mouse off the one `mg:todo` token is the double-click route
            let tokv = |v: &str| short("todo", &b.id, Some(v));
            // done is the author's to set, never sulin's: a running step offers stop, and every
            // other open step cycles from its circle (todo_cycle)
            // stop is a word, drawn as `DOUBT` is: his objection, there when he wants it. As a red
            // pill it was the loudest thing on the row that says what is going well (2026-12-21)
            // Under 40 cells it goes: the words of the step need its column, and `S` stops anywhere
            let stop = cx.mouse && st == "doing" && !mine && w >= 40;
            let bw = width(STOP) as u16;
            let t = short("todo", &b.id, None);
            let tw = width(&t) as u16;
            let show_tok = !cx.mouse && st != "done" && w > tw + 24;
            // the control's cells at the right edge, margin included
            let ctl_w = if stop {
                bw + 1
            } else if show_tok {
                tw + 1
            } else {
                1
            };
            // how long it took (done) or has run (doing): dim, at the first line's right, left of
            // any control. The text wraps clear of it; a pane too narrow for both drops it
            let secs = step_secs(cx.state, b, &st, cx.wall);
            // (a step marked doing and done in the same second took no time worth a label)
            let took = secs.filter(|s| st == "doing" || *s >= 1.0).map(took_short).filter(|d| w >= tx + 1 + ctl_w + width(d) as u16 + 2 + 16);
            if let (Some(s), true, true) = (secs, st == "doing", took.is_some()) {
                // the spinner's 0.1 s frames repaint the clock while motion is on; with motion
                // off the scene drops those, so the clock asks for its own: 1 s, then 30 s
                if !cx.m.on {
                    tick = Some(age_tick(s));
                }
            }
            let took_w = took.as_ref().map(|d| width(d) as u16 + 1).unwrap_or(0);
            // the text's right limit: the control (a token keeps a cell more), then the duration
            let right_w = ctl_w + show_tok as u16 + took_w + (took_w > 0 && ctl_w == 1) as u16;
            let text_room = w.saturating_sub(tx + 1 + right_w) as usize;
            let lines = {
                let mut l = text_lines(cx, &markup(b.s("text")), text_room);
                l.truncate(TODO_ROWS as usize - 4);
                if l.is_empty() {
                    vec![vec![]]
                } else {
                    l
                }
            };
            let base = if matches!(st.as_str(), "done" | "skipped") { p.grey1 } else { p.fg };
            // everything after the text (marks, tags, the note) sits on its last line
            let ly = lines.len() as u16 - 1;
            let mut x = tx;
            for (i, runs) in lines.iter().enumerate() {
                let y = i as u16;
                x = if st == "doing" {
                    // the running step reads bold throughout
                    let mut x = tx;
                    for (s, sp) in runs {
                        let c = match sp {
                            Span::Code => p.aqua,
                            Span::Who(c) => *c,
                            _ => p.fg,
                        };
                        x = pen.put(x, y, s, Style::fg(c).bold());
                    }
                    x
                } else if st == "skipped" {
                    let mut x = tx;
                    for (s, _) in runs {
                        x = pen.put(x, y, s, Style::fg(p.grey1).strike());
                    }
                    x
                } else {
                    // a finished step stays dim throughout: its bold keeps the dim
                    rich(&mut pen, cx, tx, y, runs, base, st != "done")
                };
            }
            // an icon last on the row draws over the blank after it (two cells), so what follows
            // keeps a blank of its own past that
            let mut after_icon = false;
            if mine || own {
                x = pen.put(x + 1, ly, icon::USER, Style::fg(p.purple));
                after_icon = true;
            }
            // open questions whose default is taken when this step starts: `? Q1`, yellow, or
            // purple while sulin holds it
            let mut qs = Vec::new();
            crate::doc::walk(&cx.doc.blocks, &mut |q, _, _| {
                if q.kind == "question" && q.s("applies") == b.id && !question_resolved(cx, q) {
                    let held = decision(cx, &q.id).map(|d| d.kind == "hold").unwrap_or(false);
                    qs.push((q.id.clone(), held));
                }
            });
            for (q, held) in qs {
                let edge = w.saturating_sub(right_w);
                let t = format!("? {q}");
                if x + width(&t) as u16 + 4 > edge {
                    break;
                }
                x = parts::tag(&mut pen, x + 1, ly, &t, if held { p.purple } else { p.yellow });
                after_icon = false;
            }
            // the claims it rests on: a dim id while they stand, red and crossed once struck or broken
            let mut fallen: Vec<String> = Vec::new();
            for (c, struck) in rests_on(cx.state, b) {
                let edge = w.saturating_sub(right_w);
                let t = if struck { format!("✗ {c}") } else { c.clone() };
                if x + width(&t) as u16 + 4 > edge {
                    // why a step is red is never left out: with no room here it goes below
                    if struck {
                        fallen.push(t);
                        continue;
                    }
                    break;
                }
                // (a ref is a word or two, `A1`: the one place italic stays, see `rich_linked`)
                x = if struck { parts::tag(&mut pen, x + 1, ly, &t, p.red) } else { pen.put(x + 2, ly, &t, Style::fg(p.grey0).italic()) };
                after_icon = false;
            }
            let edge = w.saturating_sub(right_w);
            let aside = b.s("note");
            // the note is one step dimmer than the text it follows: a done step's text is
            // already grey1, so its note goes to grey0 or the two read as one sentence
            let note_ink = if matches!(st.as_str(), "done" | "skipped") { p.grey0 } else { p.grey1 };
            let mut used = ly + 1;
            // where the step's first line ends, when that is its only one
            let mut line_end = (ly == 0).then_some(x);
            let mut fx = tx;
            for t in fallen.iter().filter(|_| !cx.cut) {
                if fx > tx && fx + width(t) as u16 + 4 > edge {
                    (fx, used) = (tx, used + 1);
                }
                fx = parts::tag(&mut pen, fx, used, t, p.red) + 1;
            }
            used += (!fallen.is_empty() && !cx.cut) as u16;
            if !aside.is_empty() {
                // the note follows the text when it fits whole, set apart by a dim middle dot
                // (text, blank, dot, blank, note): the dimmer ink alone still read as one
                // sentence. Else it takes its own lines below, with no dot
                let x = x + after_icon as u16;
                let room = edge.saturating_sub(x + 3) as usize;
                if width(aside) <= room {
                    if room > 3 {
                        pen.put(x + 1, ly, "·", Style::fg(p.grey0));
                        line_end = line_end.map(|_| pen.put(x + 3, ly, &truncate(aside, room), Style::fg(note_ink)));
                        if line_end.is_none() {
                            pen.put(x + 3, ly, &truncate(aside, room), Style::fg(note_ink));
                        }
                    }
                } else if !cx.cut {
                    // (cut to one line, a note that does not fit beside the text is dropped
                    // with the rest: the text's `…` already says the row holds more)
                    for l in wrap(aside, w.saturating_sub(tx + 2) as usize).iter().take(3) {
                        pen.put(tx, used, l, Style::fg(note_ink));
                        used += 1;
                    }
                }
            }
            let mut buttons = Vec::new();
            // the circle is the control: next → skip → back to the author's. Two cells wide, since a
            // nerd-font icon draws over its neighbour
            if let Some(v) = cycle_for(cx.state, b).filter(|_| cx.mouse) {
                buttons.push((node_x, 0, 2, tokv(v)));
            }
            // how long it took and `stop` follow the step's words: at the far edge of a wide row
            // they stood fifty cells from the step they are about
            let ctl_x = w.saturating_sub(ctl_w + took_w + (ctl_w > 1) as u16 - 1);
            let shift = line_end.filter(|_| !show_tok).map_or(0, |e| ctl_x.saturating_sub(e + 3));
            if stop {
                let x0 = w.saturating_sub(bw + 1 + shift);
                pen.put(x0, 0, STOP, objection(p));
                buttons.push((x0, 0, bw, tokv("skipped")));
            } else if show_tok {
                parts::token(&mut pen, w.saturating_sub(tw + 1), 0, &t, p, f);
            }
            if let Some(d) = &took {
                let dc = if st == "doing" { p.grey1 } else { p.grey0 };
                pen.put(ctl_x - shift, 0, d, Style::fg(dc));
            }
            // under the first row of a step in a chain: only the lanes that pass through
            for y in 1..used {
                for (lx, lc) in &through {
                    let mut buf = [0u8; 4];
                    pen.put(*lx, y, crate::graph::glyph(crate::graph::V, cx.flog).encode_utf8(&mut buf), Style::fg(*lc));
                }
            }
            if used < a.h {
                g = reframe(&g, used, 0, g0);
            }
            Drawn { grid: Some(g), tick, buttons, ..Default::default() }
        }
        "status" => {
            let state = b.s("state");
            // focused: the command and its result wrap, each in its own column
            let full = in_full(cx, b);
            let mut cmd = fit_lines(b.s("text"), status_text_width(w, ind), full);
            let cmd_w = |cmd: &[String]| cmd.iter().map(|l| width(l)).max().unwrap_or(0) as u16;
            let mut rx = status_result_x(w, ind, cmd_w(&cmd));
            let rw = width(b.s("result"));
            // a status exists to show its result: under 4 cells of room the command gives its
            // cells to it first, keeping two of its own (a letter and the `…`)
            if (w.saturating_sub(rx + 1) as usize) < rw.min(4) {
                let tw = w.saturating_sub(ind + TX + 2 + 1 + rw.min(14) as u16).max(2);
                cmd = fit_lines(b.s("text"), tw as usize, full);
                rx = ind + TX + cmd_w(&cmd) + 2;
            }
            let res_cut = rw > 14;
            let tok_w = if cx.mouse || b.opt("target").is_none() { 0 } else { width(&short("open", &b.id, None)) as u16 + 2 };
            let res = if full && res_cut {
                wrap(b.s("result"), w.saturating_sub(rx + 1 + tok_w).max(1) as usize)
            } else {
                // cut to the room it has, so a cut result ends in `…` instead of at the edge
                vec![truncate(b.s("result"), 14.min(w.saturating_sub(rx + 1) as usize)).into_owned()]
            };
            let mut g = Grid::new(w, cmd.len().max(res.len()).max(1) as u16);
            let a = g.area();
            let mut pen = Pen::new(&mut g, a, g0, a);
            let mut tick = None;
            let (gl, col) = match state {
                "pass" => (icon::DONE.to_string(), p.green),
                "fail" => (icon::BLOCKED.to_string(), p.red),
                _ => {
                    tick = Some(0.1);
                    (parts::spinner(cx.now, cx.m).to_string(), p.yellow)
                }
            };
            pen.put(ind, 0, &gl, Style::fg(col).bold());
            for (i, l) in cmd.iter().enumerate() {
                pen.put(ind + TX, i as u16, l, Style::fg(p.fg));
            }
            let rcol = match state {
                "pass" => p.grey1,
                "fail" => p.red,
                _ => p.yellow,
            };
            let mut ex = rx;
            for (i, l) in res.iter().enumerate() {
                let e = pen.put(rx, i as u16, l, Style::fg(rcol).bold_if(state == "fail"));
                if i == 0 {
                    ex = e;
                }
            }
            let spark: Vec<f32> =
                b.f.get("spark")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect())
                    .unwrap_or_default();
            // a status with a target opens it: with the mouse on the row is the button, with it
            // off the `mg:open` token is the double-click route
            let open = b.opt("target").map(|_| short("open", &b.id, None));
            let buttons = open.iter().filter(|_| cx.mouse).map(|t| (ind, 0, w.saturating_sub(ind + 1), t.clone())).collect();
            let t = open.filter(|_| !cx.mouse);
            let tw = t.as_ref().map(|t| width(t) as u16 + 2).unwrap_or(0);
            if !spark.is_empty() {
                // two cells after the result, or at the result column when there is none
                let sx = if b.s("result").is_empty() { rx } else { ex + 2 };
                let sw = spark.len().min(w.saturating_sub(sx + 1 + tw) as usize);
                if sw >= 4 {
                    ex = parts::sparkline(&mut pen, sx, 0, &spark[spark.len() - sw..], parts::Ramp { from: p.aqua, to: p.yellow });
                }
            }
            if let Some(t) = t {
                if w > ex + tw {
                    parts::token(&mut pen, (w + 1).saturating_sub(tw), 0, &t, p, fl(cx, &b.id));
                }
            }
            Drawn { grid: Some(g), tick, buttons, ..Default::default() }
        }
        // a question he answers by typing (no options, or a form) is the entry card
        "question" if crate::entry::shape(b).is_some() => crate::entry::draw(cx, b, w),
        "question" => draw_question(cx, b, w),
        "claim" => draw_claim(cx, b, w, ind),
        "graph" => draw_graph(cx, b, w, ind),
        // a node's indent is its graph's: the level inside the graph is the row's own business
        "node" => {
            let level = b.f.get("_map").and_then(|m| m.pointer("/row/level")).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            draw_node(cx, b, w, indent(depth.saturating_sub(1 + level)))
        }
        "decided" => {
            let who = b.s("by");
            let g = decided_row(cx, ind, &b.id, b.s("text"), None, who == "you" || who == "sulin", b.opt("at"), None, w);
            Drawn { grid: Some(g), ..Default::default() }
        }
        "link" => {
            let target = b.s("target");
            // with the mouse on the row is the button (the label keeps the token's room); with it
            // off the `mg:open` token is the double-click route
            let t = short("open", &b.id, None);
            let tw = if cx.mouse { 0 } else { width(&t) as u16 + 2 };
            let room = w.saturating_sub(ind + TX + 2 + tw) as usize;
            let label = if b.s("text").is_empty() { target } else { b.s("text") };
            // focused: a label too long for the line wraps
            let lines = fit_lines(label, room, in_full(cx, b));
            // focused: the address behind a label, dim, under it
            let url = if in_full(cx, b) && label != target { wrap(target, room.max(8)) } else { Vec::new() };
            let (par, prev) = family(cx, b);
            let top = prose_gap(par, prev, b).unwrap_or(0);
            let rows = (lines.len() + url.len()) as u16;
            let mut g = Grid::new(w, (rows + top).max(1));
            let a = g.area();
            let mut pen = Pen::new(&mut g, a, g0, a);
            let mut st = Style::fg(p.fg);
            if target.starts_with("http") {
                st.link = pen.g.link(target);
                st.ul = vellum::style::Underline::Single;
                st.ul_color = Some(p.bg4);
            }
            pen.put(ind, top, icon::LINK, Style::fg(p.aqua));
            for (i, l) in lines.iter().enumerate() {
                pen.put(ind + TX, top + i as u16, l, st.with_fg(p.fg.mix(p.purple, fl(cx, &b.id))));
            }
            for (i, l) in url.iter().enumerate() {
                pen.put(ind + TX, top + (lines.len() + i) as u16, l, Style::fg(p.grey1));
            }
            let mut buttons = Vec::new();
            if cx.mouse {
                buttons.extend((top..top + rows).map(|r| (ind, r, w.saturating_sub(ind + 1), t.clone())));
            } else {
                parts::token(&mut pen, w.saturating_sub(width(&t) as u16 + 1), top, &t, p, fl(cx, &b.id));
            }
            Drawn { grid: Some(g), buttons, lead: top, ..Default::default() }
        }
        "feed" => draw_feed(cx, b, w, ind),
        "image" => draw_image(cx, b, w, ind),
        "row" => draw_row(cx, b, w, ind),
        "table" => draw_table(cx, b, w, depth),
        "tr" => draw_tr(cx, b, w),
        "runs" => draw_runs(cx, b, w, ind),
        "plot" => draw_plot(cx, b, w, ind),
        "timeline" => crate::timeline::draw(cx, b, w, ind),
        "span" => crate::timeline::draw_span(),
        "meter" => crate::meter::draw(cx, b, w, ind),
        "diff" => crate::diffblock::draw(cx, b, w, ind),
        // no row of its own: the scene lays out its cells (scene.rs, `Scene::flatten`); a caller
        // that asks anyway gets nothing to draw
        "columns" | "stops" => Drawn::default(),
        "stop" => crate::stops::draw(cx, b, w, depth),
        // a kind this binary does not know (another margin binary registered it, doc.rs
        // `check_kept` carries it): one row in the warning ink, as a `warn` text is, since the
        // board is fine and only this binary cannot draw it. Its fields are in the detail panel
        k => {
            let mut g = Grid::new(w, 1);
            let a = g.area();
            let mut pen = Pen::new(&mut g, a, g0, a);
            pen.put(ind, 0, icon::WARN, Style::fg(p.yellow).bold());
            let text = format!("{k} {} · a kind this margin was not built with", b.id);
            pen.put(ind + TX, 0, &truncate(&text, w.saturating_sub(ind + TX + 1) as usize), Style::fg(p.yellow));
            Drawn { grid: Some(g), ..Default::default() }
        }
    }
}

pub fn progress_counts(doc: &Doc, cx: &Ctx, b: &Block) -> (usize, usize) {
    let Some(of) = b.opt("of") else { return (0, 0) };
    let Some(sec) = doc.find(of) else { return (0, 0) };
    let mut done = 0;
    let mut total = 0;
    crate::doc::walk(&sec.children, &mut |c, _, _| {
        if c.kind == "todo" {
            total += 1;
            if todo_status(cx, c) == "done" {
                done += 1;
            }
        }
    });
    (done, total)
}

/// A settled decision: its text wrapped with markup, the answer after it (on its own line when
/// the last one has no room), and who decided, with the time, at the first line's right.
// eight arguments: it sizes and returns its own grid, so it takes the width where a part would
// take a pen, and its two callers (the decided arm, an answered question) give their own answer,
// author and time
#[allow(clippy::too_many_arguments)]
pub(crate) fn decided_row(
    cx: &Ctx,
    ind: u16,
    id: &str,
    text: &str,
    answer: Option<(&str, bool)>,
    by_you: bool,
    at: Option<&str>,
    news: Option<String>,
    w: u16,
) -> Grid {
    let p = cx.p;
    let g0 = p.bg0;
    let when = at.and_then(parse_rfc3339).map(local_hm).unwrap_or_default();
    // (the news of an answer that arrived gives way to the words in a narrow row)
    let news = news.filter(|n| width(n) as u16 + 40 < w);
    let rw = width(&when) as u16 + 3 + news.as_ref().map_or(0, |n| width(n) as u16 + 2);
    // decided rows and answered questions beside each other share one id column
    let tx = ind + TX + id_column(cx, id, &["decided", "question"], false) + 1;
    let room = w.saturating_sub(tx + 1 + rw) as usize;
    let lines = text_lines(cx, &markup(text), room);
    let last_w = lines.last().map(|l| l.iter().map(|(s, _)| width(s)).sum::<usize>()).unwrap_or(0);
    let ans_w = answer.map(|(a, _)| width(a) + 3).unwrap_or(0);
    let ans_below = ans_w > 0 && last_w + ans_w > room;
    let rows = lines.len().max(1) as u16;
    let mut grid = Grid::new(w, rows + ans_below as u16);
    let ga = grid.area();
    let mut pen = Pen::new(&mut grid, ga, g0, ga);
    let y = 0;
    pen.put(ind, y, icon::CHECK, Style::fg(p.green).bold());
    pen.put(ind + TX, y, id, Style::fg(p.green).bold());
    let mut x = tx;
    for (i, l) in lines.iter().enumerate() {
        x = rich(&mut pen, cx, tx, i as u16, l, p.fg, true);
    }
    if let Some((a, mine)) = answer {
        let (ax, ay) = if ans_below { (tx, rows) } else { (x + 1, rows - 1) };
        let x = pen.put(ax, ay, "→", Style::fg(p.grey1));
        pen.put(x + 1, ay, &truncate(a, w.saturating_sub(x + 2) as usize), Style::fg(if mine { p.purple } else { p.blue }).bold());
    }
    let (gl, gc) = if by_you { (icon::USER, p.purple) } else { (icon::ROBOT, p.blue) };
    if !when.is_empty() {
        // after the words where they are one line, else at the row's end
        let w = if rows == 1 && answer.is_none() { w.min(x + 3 + rw) } else { w };
        let tx = right(&mut pen, y, &when, Style::fg(p.grey0), w);
        pen.put(tx.saturating_sub(2), y, gl, Style::fg(gc));
        if let Some(n) = &news {
            pen.put(tx.saturating_sub(4 + width(n) as u16), y, n, Style::fg(p.green));
        }
    } else {
        // the mark ends where `right` text ends: Ghostty draws a Nerd Font icon two cells wide
        // when a blank follows, so one cell further in keeps the blank a stale row's age note
        // needs before it
        pen.put(w.saturating_sub(3), y, gl, Style::fg(gc));
    }
    grid
}

fn draw_question(cx: &Ctx, b: &Block, w: u16) -> Drawn {
    let p = cx.p;
    let opts = b.strs("options");
    let default = b.s("default").to_string();
    let dec = decision(cx, &b.id).filter(|d| d.kind == "pick");
    let picked = dec.and_then(|d| d.value.as_str()).map(String::from);
    if question_resolved(cx, b) {
        let ans = picked.clone().unwrap_or(default.clone());
        let by_you = picked.is_some();
        // your pick's time, or when the author took the default
        let at = dec.map(|d| d.at.as_str()).or_else(|| b.opt("applied_at"));
        let g = decided_row(cx, 1, &b.id, b.s("text"), Some((&ans, by_you)), by_you, at, arrived(cx, dec), w);
        return Drawn { grid: Some(g), ..Default::default() };
    }
    let head = card_head(b, w);
    let (x, lim) = (CARD_X + 2, w.saturating_sub(1));
    let avail = lim.saturating_sub(x) as usize;
    // "talk about this": sulin wants the question discussed in chat before he picks
    let talking = picked.is_none() && decision(cx, &b.id).map(|d| d.kind == "talk").unwrap_or(false);
    // the status line says what the answers do not: a default and when it is taken, your pick
    // and that it was sent, a hold, a talk. An unanswered question with no default has none
    let (lead, lead_name) = if default.is_empty() || picked.is_some() || talking {
        (String::new(), String::new())
    } else {
        (format!("{} default ", icon::HOURGLASS), default.clone())
    };
    // the default and when it applies share a row when they fit, else the second takes the next
    let lead_w = width(&lead) + width(&lead_name);
    // when the author goes ahead (r4): a step ("taken when t4 starts"), a time (a countdown), or prose;
    // held, the author stops there instead
    let held = decision(cx, &b.id).map(|d| d.kind == "hold").unwrap_or(false);
    let step = b.opt("applies").and_then(|a| cx.doc.find(a)).filter(|s| s.kind == "todo");
    let step_on = step.map(|s| matches!(status_of(cx.state, s).as_str(), "doing" | "done")).unwrap_or(false);
    let left = b.opt("takes_at").and_then(parse_rfc3339).map(|t| t - cx.wall);
    let mut tick = None;
    let (tail, tail_hot) = match (&picked, held) {
        (Some(_), _) => {
            let (said, warn) = fate(cx, dec);
            (Some(said), warn)
        }
        (None, true) => {
            let at = step.map(|s| format!("at {}", s.id)).or(left.map(|_| "at its time".to_string())).unwrap_or_else(|| "where it applies".into());
            (
                Some(if cx.consumer.is_empty() {
                    format!("{} you asked for a wait · it stops {at}", icon::USER)
                } else {
                    format!("{} you asked {} to wait · it stops {at}", icon::USER, cx.consumer)
                }),
                false,
            )
        }
        (None, false) if talking => {
            let (said, warn) = fate(cx, decision(cx, &b.id));
            (Some(said), warn)
        }
        (None, false) if default.is_empty() => (None, false),
        (None, false) => match (step, left, b.opt("applies")) {
            (Some(s), _, _) if step_on => (Some(format!("{} started: taking the default now", s.id)), true),
            (Some(s), _, _) => (Some(format!("taken when {} starts", s.id)), false),
            (None, Some(l), _) if l <= 0.0 => (Some("taking the default now".into()), true),
            (None, Some(l), _) => {
                tick = Some(if l < 120.0 { 1.0 } else { 30.0 });
                (Some(format!("taken in {}", age_short(l))), false)
            }
            (None, None, Some(ap)) => (Some(format!("applies {ap}")), false),
            _ => (None, false),
        },
    };
    let tail_split = lead_w > 0 && tail.as_ref().map(|t| lead_w + 1 + width(t) > avail).unwrap_or(false);
    let status = lead_w > 0 || tail.is_some();
    // the answers, one a row, each behind the key that gives it, the last of them "talk about
    // it first" (`t`; again takes it back): choices read down, and the whole row is the
    // button. Until 2026-12-21 they were radio marks run together on a row, and the talk was a
    // filled pill louder than any of them
    let suggest = b.s("suggest");
    const KEY_W: usize = 3;
    // the word beside the author's suggestion: a mark, never a selection
    const SUGGESTED: &str = "suggested";
    let mut answers: Vec<(String, Vec<String>, bool, String)> = opts
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let key = if i < 9 { (i + 1).to_string() } else { "·".into() };
            (key, wrap(o, avail.saturating_sub(KEY_W).max(1)), o == suggest, short("pick", &b.id, Some(o)))
        })
        .collect();
    if picked.is_none() && !held {
        answers.push(("t".into(), wrap("talk about it first", avail.saturating_sub(KEY_W).max(1)), false, short("talk", &b.id, None)));
    }
    // the word follows its answer's last row where it fits, else has the row under it
    let under = |lines: &[String]| KEY_W + lines.last().map_or(0, |l| width(l)) + 2 + width(SUGGESTED) > avail;
    let tall: usize = answers.iter().map(|(_, l, marked, _)| l.len().max(1) + (*marked && under(l)) as usize).sum();
    // with the mouse on, the answers themselves are the buttons and the tokens stay off the card
    let mut tok_rows: Vec<Vec<String>> = vec![];
    if !cx.mouse {
        let mut rw = 0;
        for t in opts.iter().map(|o| short("pick", &b.id, Some(o))) {
            if tok_rows.is_empty() || rw + width(&t) > avail {
                tok_rows.push(vec![]);
                rw = 0;
            }
            rw += width(&t) + 2;
            tok_rows.last_mut().unwrap().push(t);
        }
    }
    let h = (head.0.len() + head.1.len() + tall + tok_rows.len() + status as usize + tail_split as usize).max(1) as u16;
    let mut g = Grid::new(w, h);
    let a = g.area();
    let mut card = Pen::new(&mut g, a, p.bg1, a);
    let (ring, mut y) = draw_card(&mut card, cx, b, &head, cx.focused == Some(b.id.as_str()));
    let mut buttons = Vec::new();
    for (key, lines, marked, token) in &answers {
        let talk = key == "t";
        // what he chose is lit where it stands, and nothing says it again under it
        let chosen = if talk { talking } else { picked.is_some() && *token == short("pick", &b.id, picked.as_deref()) };
        // nothing is lit until sulin picks; then his answer stands and the others step back
        let ink = match (chosen, talk || picked.is_some() || talking) {
            (true, _) => p.fg,
            (_, true) => p.grey1,
            _ => p.fg,
        };
        let top = y;
        card.put(x, y, if chosen { icon::RADIO_ON } else { key }, Style::fg(if chosen { p.purple } else { p.aqua }).bold());
        let mut e = x;
        for l in lines {
            e = card.put(x + KEY_W as u16, y, l, Style::fg(ink).bold_if(chosen));
            y += 1;
        }
        if *marked {
            let (sx, sy) = if under(lines) { (x + KEY_W as u16, y) } else { (e + 2, y - 1) };
            card.put(sx, sy, SUGGESTED, Style::fg(p.blue));
            y = y.max(sy + 1);
        }
        if cx.mouse {
            buttons.extend((top..y).map(|r| (1, r, lim - 1, token.clone())));
        }
    }
    let f = fl(cx, &b.id);
    for row in &tok_rows {
        let mut tx = x;
        for t in row {
            // the flash lands on the token sulin picked
            let this = picked.as_deref().map(|pk| t.ends_with(&format!("={pk}"))).unwrap_or(false);
            tx = parts::token(&mut card, tx, y, t, p, if this { f } else { 0.0 }) + 2;
        }
        y += 1;
    }
    let e = if lead_w > 0 {
        let e = card.put(x, y, &truncate(&lead, avail), Style::fg(p.grey1));
        card.put(e, y, &truncate(&lead_name, lim.saturating_sub(e) as usize), Style::fg(p.grey2))
    } else {
        x
    };
    if let Some(t) = &tail {
        let (tx, ty) = match (tail_split, lead_w > 0) {
            (true, _) => (x, y + 1),
            (_, true) => (e + 1, y),
            _ => (x, y),
        };
        let col = if held {
            p.purple
        } else if tail_hot {
            p.yellow
        } else {
            p.grey1
        };
        card.put(tx, ty, &truncate(t, lim.saturating_sub(tx) as usize), Style::fg(col).bold_if(tail_hot && picked.is_none() && !talking));
    }
    Drawn { grid: Some(g), ring: Some(ring), buttons, tick, ..Default::default() }
}

/// Where a question card's mark stands. Its words start two cells on.
pub(crate) const CARD_X: u16 = 2;

/// Styled text as wrapped rows.
type Rows = Vec<Vec<(String, Span)>>;

/// A question card's words, wrapped to a card `w` wide: the question, then why it is asked.
pub(crate) fn card_head(b: &Block, w: u16) -> (Rows, Rows) {
    let avail = w.saturating_sub(CARD_X + 3) as usize;
    let why = if b.s("why").is_empty() { vec![] } else { wrap_markup(b.s("why"), avail) };
    (wrap_markup(b.s("text"), avail.saturating_sub(width(&b.id) + 1)), why)
}

/// The shape every question card has, answered with a pick or by typing: a block on the raised
/// ground behind a bar at its left edge, in the column and glyph of the bar a focused row gets
/// (scene.rs), then the question in bold and why it is asked in the text's own ink. `card` is a
/// pen on that ground, over the whole card. Returns the bar's ring, for its frames, and the row
/// after the words. Until 2026-12-21 the card was a ring around a block that did not touch it,
/// and the why was grey italic, the least legible text on the board.
pub(crate) fn draw_card(card: &mut Pen, cx: &Ctx, b: &Block, (text, why): &(Rows, Rows), focused: bool) -> (Ring, u16) {
    let p = cx.p;
    // the focus bar with the focus; at rest the question's own yellow, and while the card waits
    // a calm breath of it toward the ground and back. Never toward purple: that is the focus
    let ring = if focused {
        Ring::Plain(p.purple)
    } else if let Some(&since) = cx.pulse.get(&b.id) {
        Ring::Pulse { base: p.yellow, peak: card.ground.mix(p.yellow, 0.3), period: cx.pulse_period, since, breaths: cx.pulse_breaths }
    } else {
        Ring::Plain(p.yellow)
    };
    let whole = card.clip;
    card.fill(whole);
    for y in 0..whole.h {
        card.put(0, y, "▌", Style::fg(ring.color(0.0, cx.now, cx.m)));
    }
    card.put(CARD_X, 0, icon::QUESTION, Style::fg(p.yellow).bold());
    card.put(CARD_X + 2, 0, &b.id, Style::fg(p.yellow).bold());
    let mut y = 0;
    for l in text {
        let mut x = CARD_X + 3 + width(&b.id) as u16;
        for (s, sp) in l {
            x = card.put(x, y, s, span_style(p, *sp, p.fg, None).bold());
        }
        y += 1;
    }
    for l in why {
        rich(card, cx, CARD_X + 2, y, l, p.fg, true);
        y += 1;
    }
    (ring, y)
}

/// The legend of a graph's counts, right-aligned with them.
const GRAPH_LEGEND: &str = "→ uses  ← used by";

/// Where a graph's columns fall in a row `w` wide, the graph indented `ind`: the note column
/// (None: the room it leaves a note is under 12 cells, so no row draws one) and the counts'
/// first cell (None: `w` cannot hold the indent, 4 cells of a name and the counts). One answer
/// for every row of a graph, so the columns stay straight.
fn graph_cols(c: &crate::depmap::Cols, w: u16, ind: u16) -> (Option<u16>, Option<u16>) {
    let field = 1 + c.digits as u32;
    // the cycle slot, `→n`, a blank, `←n`, the blank last cell
    let rw = if c.cycles { 2 } else { 0 } + field + 1 + field + 1;
    let counts = (ind as u32 + 4 + 4 + 1 + rw <= w as u32).then(|| w - rw as u16);
    let edge = counts.unwrap_or(w) as u32;
    // two cells past the longest name's end, at most half the width; a blank before the counts
    let nx = (ind as u32 + c.name_end as u32 + 1).min(w as u32 / 2);
    let notes = (edge.saturating_sub(1 + nx) >= 12).then_some(nx as u16);
    (notes, counts)
}

/// Where a graph's rows name their neighbours, in a pane with room for it: the first cell and the
/// width of what a node uses, then of what uses it. None: the pane has room for the counts alone
/// (`graph_cols`). A count says that something leans on a part; the names say what breaks, and
/// at 220 cells there is room to read them down the whole map with nothing pressed.
fn graph_names(c: &crate::depmap::Cols, w: u16, ind: u16) -> Option<[(u16, u16); 2]> {
    const LIST_MIN: u16 = 24;
    const NOTE_MAX: usize = 56;
    let (notes, _) = graph_cols(c, w, ind);
    let at = notes? + (c.note_w.min(NOTE_MAX) + 3) as u16 + if c.cycles { 2 } else { 0 };
    let room = w.checked_sub(at + 4)?;
    if !c.any_uses || room < 3 * LIST_MIN {
        return None;
    }
    let uses = (c.uses_w as u16 + 2).clamp(LIST_MIN, room * 3 / 5);
    Some([(at, uses), (at + uses + 3, room - uses)])
}

/// Names after an arrow in one row of `room` cells; those that do not fit are counted.
fn names_cell(names: &[String], room: usize) -> (String, bool) {
    let all = names.join(", ");
    if width(&all) <= room {
        return (all, false);
    }
    let fits = |n: &usize| width(&names[..*n].join(", ")) + 2 + width(&format!("… +{}", names.len() - n)) <= room;
    let n = (1..names.len()).rev().find(fits).unwrap_or(0);
    if n == 0 {
        return (truncate(&all, room).into_owned(), true);
    }
    (format!("{}, … +{}", names[..n].join(", "), names.len() - n), true)
}

/// `label`, then `names` separated by commas, wrapped to `w` cells in at most three rows; the
/// names that do not fit end the third row as `… +N`. Later rows hang under the first name.
fn name_rows(label: &str, names: &[String], w: usize) -> Vec<String> {
    let w = w.max(1);
    let hang = if width(label) + 1 + 8 <= w { width(label) + 1 } else { 2.min(w - 1) };
    // each row: what leads it (the label, or the hang less the blank before a name) and its names
    let mut rows: Vec<(String, Vec<String>)> = vec![(label.to_string(), Vec::new())];
    let used = |r: &(String, Vec<String>)| width(&r.0) + r.1.iter().map(|n| 1 + width(n)).sum::<usize>();
    for (i, n) in names.iter().enumerate() {
        let piece = if i + 1 < names.len() { format!("{n},") } else { n.clone() };
        let last = rows.last().unwrap();
        if used(last) + 1 + width(&piece) > w && !last.1.is_empty() {
            rows.push((" ".repeat(hang.saturating_sub(1)), Vec::new()));
        }
        let r = rows.last_mut().unwrap();
        let room = w.saturating_sub(used(r) + 1).max(1);
        r.1.push(truncate(&piece, room).into_owned());
    }
    if rows.len() > 3 {
        rows.truncate(3);
        loop {
            let shown: usize = rows.iter().map(|r| r.1.len()).sum();
            let more = format!("… +{}", names.len() - shown);
            if used(&rows[2]) + 1 + width(&more) <= w || rows[2].1.is_empty() {
                rows[2].1.push(more);
                break;
            }
            rows[2].1.pop();
        }
    }
    rows.into_iter().map(|(lead, ns)| if ns.is_empty() { lead } else { format!("{lead} {}", ns.join(" ")) }).collect()
}

/// A graph block's own row: the legend over its counts, or its `empty` text with no nodes.
fn draw_graph(cx: &Ctx, b: &Block, w: u16, ind: u16) -> Drawn {
    let p = cx.p;
    let one = |s: &str, x: u16| {
        let mut g = Grid::new(w, 1);
        let a = g.area();
        let mut pen = Pen::new(&mut g, a, p.bg0, a);
        pen.put(x, 0, &truncate(s, w.saturating_sub(x.saturating_add(1)) as usize), Style::fg(p.grey1));
        Drawn { grid: Some(g), ..Default::default() }
    };
    if !b.children.iter().any(|c| c.kind == "node") {
        return b.opt("empty").map(|e| one(e, ind)).unwrap_or_default();
    }
    let cols: crate::depmap::Cols =
        b.f.get("_map").and_then(|m| m.get("cols")).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
    if let Some([(uses, _), (by, _)]) = graph_names(&cols, w, ind) {
        let mut g = Grid::new(w, 1);
        let a = g.area();
        let mut pen = Pen::new(&mut g, a, p.bg0, a);
        for (x, arrow, ink, label) in [(uses, "→", p.blue, "uses"), (by, "←", p.orange, "used by")] {
            pen.put(x, 0, arrow, Style::fg(ink));
            pen.put(x + 2, 0, label, Style::fg(p.grey1));
        }
        return Drawn { grid: Some(g), ..Default::default() };
    }
    if w < 34 || !cols.any_uses || graph_cols(&cols, w, ind).1.is_none() {
        return Drawn::default();
    }
    one(GRAPH_LEGEND, w - 1 - width(GRAPH_LEGEND) as u16)
}

/// One node of a graph: its row from `depmap::layout` (the scene's `_map`), and while it has
/// the focus in a focused pane, its name and note wrapped and the rows that name what it uses,
/// what uses it and the cycle it is in.
fn draw_node(cx: &Ctx, b: &Block, w: u16, ind: u16) -> Drawn {
    use crate::depmap::{Conn, Map, Rel, MAX_LEVEL};
    let p = cx.p;
    let new = |h: u16| Grid::new(w, h);
    let Some(m) = b.f.get("_map").and_then(|v| serde_json::from_value::<Map>(v.clone()).ok()) else {
        // drawn without its graph's layout (a removed node's ghost): its name alone
        let mut g = new(1);
        let a = g.area();
        let mut pen = Pen::new(&mut g, a, p.bg0, a);
        let x = ind.saturating_add(4);
        pen.put(x, 0, &truncate(b.opt("text").unwrap_or(&b.id), w.saturating_sub(x.saturating_add(1)) as usize), Style::fg(p.fg));
        return Drawn { grid: Some(g), ..Default::default() };
    };
    let (r, c) = (&m.row, &m.cols);
    let (notes, counts) = graph_cols(c, w, ind);
    // the neighbours by name where there is room, in the counts' place
    let near = graph_names(c, w, ind);
    let (uses, by) = (&r.uses_names, &r.used_by_names);
    let lists_near: Vec<(u16, &str, Rgb, String, bool)> = near.map_or_else(Vec::new, |[u, b]| {
        [(u, "→", p.blue, uses), (b, "←", p.orange, by)]
            .into_iter()
            .filter(|x| !x.3.is_empty())
            .map(|((x, room), arrow, ink, names)| {
                let (s, cut) = names_cell(names, room.saturating_sub(2) as usize);
                (x, arrow, ink, s, cut)
            })
            .collect()
    });
    let counts = counts.map(|x| near.map_or(x, |[u, _]| u.0.saturating_sub(if c.cycles { 2 } else { 0 })));
    let lv = r.level.min(MAX_LEVEL) as u16;
    let kx = ind.saturating_add(2 + 2 * lv);
    let nx = kx.saturating_add(2);
    let full = in_full(cx, b);
    let edge = counts.unwrap_or(w);
    let parent = matches!(r.conn, Conn::Open | Conn::Folded);
    let name_st = if parent { Style::fg(tone(p, b.s("tone"), p.fg)).bold() } else { Style::fg(tone(p, b.s("tone"), p.fg)) };
    // the name, and a folded parent's count after it: cut, the count keeps its place while
    // four cells of the name are left; in full, the name wraps and the count follows its end
    let lim = notes.unwrap_or(edge).saturating_sub(1).saturating_sub(nx) as usize;
    let count = (r.inside > 0).then(|| r.inside.to_string()).filter(|s| full || lim >= width(s) + 1 + 4);
    let cw = count.as_ref().map(|s| width(s) + 1).unwrap_or(0);
    let mut names = if full { wrap(&r.name, lim.max(1)) } else { vec![truncate(&r.name, lim.saturating_sub(cw).max(1)).into_owned()] };
    if names.is_empty() {
        names.push(String::new());
    }
    let count_y = match (&count, full) {
        (Some(_), true) if width(names.last().unwrap()) + cw > lim => names.len(),
        _ => names.len() - 1,
    };
    let head = names.len().max(count_y + 1);
    // a stale node's age (`_age`, set by the scene) leads its note: the graph's columns are
    // shared by its rows, so it cannot give up cells at the right end as a row does
    let note = match (b.opt("_age"), b.s("note")) {
        (Some(age), "") => age.to_string(),
        (Some(age), n) => format!("{age} · {n}"),
        (None, n) => n.to_string(),
    };
    let note_lines = match notes {
        Some(x) if !note.is_empty() => fit_lines(&note, edge.saturating_sub(x.saturating_add(1)) as usize, full),
        _ => Vec::new(),
    };
    let head = head.max(note_lines.len()).max(1);
    // the focused row's lists: (the arrow, its colour, the label after it, the rows)
    let mut lists: Vec<(&str, Rgb, &str, Vec<String>)> = Vec::new();
    if let Some(f) = r.focus.as_ref().filter(|_| full) {
        let lw = w.min(MEASURE).saturating_sub(nx.saturating_add(1)) as usize;
        // (named whole on the row itself, a list is not said again under it)
        let said = |arrow: &str| lists_near.iter().any(|l| l.1 == arrow && !l.4);
        if !f.uses.is_empty() && !said("→") {
            lists.push(("→", p.blue, "uses", name_rows("→ uses", &f.uses, lw)));
        }
        if !f.used_by.is_empty() && !said("←") {
            lists.push(("←", p.orange, "used by", name_rows("← used by", &f.used_by, lw)));
        }
        if f.self_use {
            lists.push(("↻", p.yellow, "uses itself", vec![truncate("↻ uses itself", lw.max(1)).into_owned()]));
        } else if !f.cycle.is_empty() {
            let label = if f.cycle_inside { "a cycle inside:" } else { "in a cycle with" };
            lists.push(("↻", p.yellow, label, name_rows(&format!("↻ {label}"), &f.cycle, lw)));
        }
    }
    // the trails it is on, each a button to its stop there
    let trails: Vec<(String, String)> = b.f.get("_trails").filter(|_| full).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
    let trails: Vec<(String, Vec<String>)> =
        trails.into_iter().map(|(id, t)| (id, wrap(&t, w.saturating_sub(nx.saturating_add(4)).max(1) as usize))).collect();
    let list_rows: usize = lists.iter().map(|l| l.3.len()).sum::<usize>() + trails.iter().map(|t| t.1.len()).sum::<usize>();
    let more = m.last && c.more > 0;
    let h = (head + list_rows + more as usize) as u16;
    let mut g = new(h);
    let a = g.area();
    let mut pen = Pen::new(&mut g, a, p.bg0, a);
    let line = Style::fg(p.grey0);
    for y in 0..(head + list_rows) as u16 {
        for k in r.guides.iter().enumerate().filter(|(_, on)| **on).map(|(k, _)| k) {
            pen.put(ind.saturating_add(2 + 2 * (k as u16 + 1)), y, "│", line);
        }
        // the node's own column runs on under it, to its next sibling or its children
        if y > 0 && lv >= 1 && (r.later || r.open) {
            pen.put(kx, y, "│", line);
        }
    }
    match r.mark {
        Some(Rel::Uses) => pen.put(ind, 0, "→", Style::fg(p.blue)),
        Some(Rel::UsedBy) => pen.put(ind, 0, "←", Style::fg(p.orange)),
        Some(Rel::Both) => pen.put(ind, 0, "↔", Style::fg(p.yellow)),
        None => 0,
    };
    let mut buttons = Vec::new();
    match r.conn {
        Conn::Open | Conn::Folded => {
            pen.put(kx, 0, if r.conn == Conn::Open { icon::DOWN } else { icon::RIGHT }, Style::fg(p.grey1).bold());
            // the fold mark folds, as a section's header does
            buttons.push((kx, 0, 2, format!("mg:nodefold/{}", b.id)));
        }
        Conn::Mid => _ = pen.put(kx, 0, "├", line),
        Conn::Last => _ = pen.put(kx, 0, "└", line),
        Conn::Dot => _ = pen.put(kx, 0, "·", line),
    }
    let mut end = nx;
    for (i, l) in names.iter().enumerate() {
        end = pen.put(nx, i as u16, l, name_st);
    }
    if let Some(s) = &count {
        let (x, y) = if count_y == names.len() { (nx, count_y as u16) } else { (end.saturating_add(1), count_y as u16) };
        pen.put(x, y, s, Style::fg(p.grey1));
    }
    if let Some(x) = notes {
        for (i, l) in note_lines.iter().enumerate() {
            pen.put(x, i as u16, l, Style::fg(p.grey1));
        }
    }
    for (x, arrow, ink, names, _) in &lists_near {
        pen.put(*x, 0, arrow, Style::fg(*ink));
        pen.put(x + 2, 0, names, Style::fg(p.fg));
    }
    if let Some(x0) = counts {
        let field = 1 + c.digits as u16;
        let mut x = x0;
        if c.cycles {
            if r.cycle {
                pen.put(x, 0, "↻", Style::fg(p.yellow));
            }
            x += 2;
        }
        for (n, arrow, col) in [(r.uses, "→", p.blue), (r.used_by, "←", p.orange)] {
            if n > 0 && near.is_none() {
                let s = format!("{arrow}{n}");
                pen.put(x.saturating_add(field.saturating_sub(width(&s) as u16)), 0, &s, Style::fg(col));
            }
            x += field + 1;
        }
    }
    let mut y = head as u16;
    for (arrow, col, label, rows) in &lists {
        for (i, l) in rows.iter().enumerate() {
            pen.put(nx, y, l, Style::fg(p.fg));
            if i == 0 {
                // the label's arrow in its colour, its words grey, the names in the text's ink
                pen.put(nx, y, arrow, Style::fg(*col));
                let room = w.saturating_sub(nx.saturating_add(3)) as usize;
                pen.put(nx.saturating_add(2), y, &truncate(label, room.min(width(l).saturating_sub(2))), Style::fg(p.grey1));
            }
            y += 1;
        }
    }
    for (stop, lines) in &trails {
        pen.put(nx, y, "●", Style::fg(p.aqua));
        for l in lines {
            let end = pen.put(nx + 2, y, l, Style::fg(p.aqua));
            buttons.push((nx, y, end.saturating_sub(nx), format!("mg:head/{stop}")));
            y += 1;
        }
    }
    if more {
        let s = format!("… {} more nodes not drawn (fold or split the graph)", c.more);
        pen.put(ind.saturating_add(2), y, &truncate(&s, w.saturating_sub(ind.saturating_add(3)) as usize), Style::fg(p.grey1));
    }
    Drawn { grid: Some(g), buttons, ..Default::default() }
}

/// The word that strikes a claim.
const DOUBT: &str = "wrong?";
/// The word that stops a running step.
const STOP: &str = "stop";

/// How his objections are written, the words that strike a claim or stop a step: quiet and
/// underlined, a link beside the text and never louder than it.
fn objection(p: &Palette) -> Style {
    Style::fg(p.grey1).underline(vellum::style::Underline::Single, Some(p.bg4))
}

fn draw_claim(cx: &Ctx, b: &Block, w: u16, ind: u16) -> Drawn {
    let p = cx.p;
    let g0 = p.bg0;
    let dec = decision(cx, &b.id).filter(|d| d.kind == "strike");
    let ack = b.opt("ack");
    let reason = dec.and_then(|d| d.reason.clone());
    let f = fl(cx, &b.id);
    let struck = dec.is_some();
    // what its own check found, unless sulin has already struck it: the glyph says holds or broken,
    // and only an answer that needs reading takes a line
    use crate::checks::Verdict;
    let found = crate::checks::verdict(cx.state, b, cx.wall).filter(|_| !struck);
    let said = found.and_then(|(v, said, seen)| match v {
        Verdict::Holds => None,
        Verdict::Broke => Some((format!("broken: {said}"), p.red)),
        Verdict::Unsure => Some((format!("cannot check: {said}"), p.yellow)),
        Verdict::Unchecked => {
            Some((seen.map(|t| format!("not checked for {}", age_short(cx.wall - t))).unwrap_or_else(|| "not checked yet".into()), p.grey1))
        }
    });
    // the control: with the mouse on, a strike pill that is always there, and the glyph itself
    // (bulb, or the ✕ once struck) toggles, so unstrike is a click on the ✕ with no pill; with
    // the mouse off, the `mg:strike` token, which toggles
    let t = short("strike", &b.id, None);
    let right_w = if cx.mouse { 1 } else { width(&t) as u16 + 2 };
    let (gl, gc) = match found {
        _ if struck => (icon::BLOCKED, p.red),
        Some((Verdict::Holds, ..)) => (icon::DONE, p.green),
        Some((Verdict::Broke, ..)) => (icon::BLOCKED, p.red),
        _ => (icon::BULB, p.yellow),
    };
    // the text wraps under itself, clear of the control on the right, with `**bold**` and `code`
    let x = ind + TX + id_column(cx, &b.id, &["claim"], false);
    let room = w.saturating_sub(x + 2 + right_w) as usize;
    let lines = text_lines(cx, &markup(b.s("text")), room.max(1));
    // what a claim asks of its reader, said beside it: an assumption is news only if it is
    // wrong. The word is the control's label and goes once it is struck, or its own check holds,
    // or the claim is old news on its one grey row
    let doubt = cx.mouse && !cx.cut && !struck && !matches!(found, Some((Verdict::Holds | Verdict::Broke, ..)));
    let last = lines.last().map_or(0, |l| l.iter().map(|(s, _)| width(s)).sum::<usize>());
    let below = doubt && last + 2 + width(DOUBT) > room;
    let rows = (lines.len() as u16).max(1) + below as u16;
    // what was found, the reason and the reply wrap in the text's column: each is a sentence whose
    // last word (a host, a line number) is as often the one that matters
    let under = w.saturating_sub(x + 2) as usize;
    let mut notes: Vec<(String, Style)> = Vec::new();
    if let Some((t, ink)) = &said {
        notes.extend(wrap(t, under).into_iter().map(|l| (l, Style::fg(*ink))));
    }
    if let Some(r) = &reason {
        notes.extend(wrap(&format!("you: “{r}”"), under).into_iter().map(|l| (l, Style::fg(p.purple))));
    }
    // the reply hangs after its name
    let name = if cx.consumer.is_empty() { "reply" } else { cx.consumer };
    let ax = x + 1 + TX + width(name) as u16;
    let replies = ack.map(|a| wrap(a, w.saturating_sub(ax + 2) as usize)).unwrap_or_default();
    let mut g = Grid::new(w, rows + (notes.len() + replies.len()) as u16);
    let a = g.area();
    let mut pen = Pen::new(&mut g, a, g0, a);

    pen.put(ind, 0, gl, Style::fg(gc).bold());
    pen.put(ind + TX, 0, &b.id, Style::fg(gc).bold());
    for (i, l) in lines.iter().enumerate() {
        if struck {
            let mut lx = x + 1;
            for (s, _) in l {
                lx = pen.put(lx, i as u16, s, Style::fg(p.grey1).strike());
            }
        } else {
            rich(&mut pen, cx, x + 1, i as u16, l, p.fg, true);
        }
    }
    if doubt {
        let dx = if below { x + 1 } else { x + 3 + last as u16 };
        pen.put(dx, rows - 1, DOUBT, objection(p));
    }
    let mut buttons = Vec::new();
    if cx.mouse {
        // the claim is its own button: a click anywhere on its text strikes it, and again unstrikes
        for r in 0..rows {
            buttons.push((ind, r, w.saturating_sub(ind + 1), t.clone()));
        }
    } else {
        parts::token(&mut pen, w.saturating_sub(width(&t) as u16 + 1), 0, &t, p, f);
    }
    let mut y = rows;
    for (l, ink) in &notes {
        pen.put(x + 1, y, l, *ink);
        y += 1;
    }
    // the answer to a struck claim: under the consumer's name, or a plain label with nobody linked
    for (i, l) in replies.iter().enumerate() {
        if i == 0 {
            pen.put(x + 1, y, icon::ROBOT, Style::fg(p.blue));
            pen.put(x + 1 + TX, y, name, Style::fg(p.aqua).bold());
        }
        pen.put(ax + 1, y + i as u16, l, Style::fg(p.grey2));
    }
    Drawn { grid: Some(g), buttons, ..Default::default() }
}

/// A row's state glyph by name (`spin done fail you perm idle ended commit wc file term`, or any
/// character), its color, and whether it spins. Rows and a table's `state` cells share it.
fn row_glyph(cx: &Ctx, name: &str) -> (String, Rgb, bool) {
    let p = cx.p;
    match name {
        "spin" => (parts::spinner(cx.now, cx.m).to_string(), p.yellow, true),
        "done" | "ok" => (icon::DONE.into(), p.green, false),
        "fail" => (icon::BLOCKED.into(), p.red, false),
        "you" | "bell" => (icon::BELL.into(), p.purple, false),
        "perm" | "lock" => (icon::LOCK.into(), p.orange, false),
        "idle" => (icon::MOON.into(), p.grey1, false),
        "ended" => (icon::STOP.into(), p.grey0, false),
        "commit" => (icon::COMMIT.into(), p.blue, false),
        "wc" => (icon::DOT.into(), p.aqua, false),
        "file" => (icon::FILE.into(), p.grey1, false),
        "term" => (icon::TERM.into(), p.grey1, false),
        "" => ("•".into(), p.grey1, false),
        g => (g.to_string(), p.grey1, false),
    }
}

/// Where the right-hand ends of a run of rows stand (an aside, an age): as near the words as the
/// longest row beside it lets them, so the eye does not cross a blank half pane from a name to
/// what is said of it. One column for all of them, never past `w`.
fn row_edge(cx: &Ctx, b: &Block, w: u16, ind: u16) -> u16 {
    // past this many rows, measuring each of them for each of them would show
    const MANY: usize = 100;
    if w < MEASURE {
        return w; // the far edge is near
    }
    let siblings: &[Block] = cx.doc.parent_of(&b.id).map(|p| p.children.as_slice()).unwrap_or(cx.doc.blocks.as_slice());
    let ends = |r: &&Block| r.kind == "row" && !(r.s("aside").is_empty() && r.s("meta").is_empty() && r.opt("since").is_none());
    if siblings.iter().filter(ends).take(MANY + 1).count() > MANY {
        return w;
    }
    // a tag's caps, a badge's mark, an age's widest ("23h59"), each with its blank
    let part = |s: &str, more: usize| if s.is_empty() { 0 } else { width(s) + more };
    let need = |r: &Block| {
        let end = if r.opt("since").is_some() { 8 } else { part(r.s("meta"), 3) };
        part(r.s("tag"), 3).min(18) + part(r.s("who"), 3).min(19) + width(r.s("text")) + 3 + part(r.s("aside"), 2) + end
    };
    let longest = siblings.iter().filter(ends).map(need).max().unwrap_or(0) as u16;
    (ind + TX).saturating_add(longest + 1).min(w)
}

/// One line of a ledger or monitor, written by a handler, an owner or by hand: a state glyph, an optional
/// tag pill, the text, a grey aside, and a right-aligned live age (`since`) or `meta`. `detail`
/// wraps under it, dim: `DETAIL_ROWS` rows at most, then cut (the detail panel has all of it).
/// The age ticks in the renderer, so a handler needn't rewrite a row just because time passed. A
/// row with a `target` opens it on click.
fn draw_row(cx: &Ctx, b: &Block, w: u16, ind: u16) -> Drawn {
    let edge = row_edge(cx, b, w, ind);
    /// Rows a row's detail takes before it is cut.
    const DETAIL_ROWS: usize = 3;
    let p = cx.p;
    let g0 = p.bg0;
    // focused: nothing on the row is cut. Its text wraps in its column, an aside that was cut
    // goes under the text in full, and the detail drops its cap
    let full = in_full(cx, b);
    let dw = w.saturating_sub(ind + TX + 1).max(1) as usize;
    let mut detail = b.opt("detail").map(|d| wrap(d.trim_end(), dw)).unwrap_or_default();
    if detail.len() > DETAIL_ROWS && !full {
        detail.truncate(DETAIL_ROWS);
        let last = detail.pop().unwrap_or_default();
        detail.push(format!("{}…", truncate(&last, dw.saturating_sub(1)).trim_end_matches('…')));
    }
    // a tall grid, cut to the rows used once the text is laid out
    let mut g = Grid::new(w, if full { 64 } else { 1 + detail.len() as u16 });
    let a = g.area();
    let mut pen = Pen::new(&mut g, a, g0, a);
    let (gl, dcol, spins) = row_glyph(cx, b.s("glyph"));
    let mut tick = spins.then_some(0.1);
    let gc = tone(p, b.s("tone"), dcol);
    pen.put(ind, 0, &gl, Style::fg(gc).bold());
    let mut x = ind + TX;
    if let Some(t) = b.opt("tag") {
        x = parts::tag(&mut pen, x, 0, &truncate(t, if full { (w / 2) as usize } else { 14 }), tone(p, b.s("tag_tone"), p.grey2)) + 1;
    }
    // whose row it is: the name's badge, before the text
    if let Some(n) = b.opt("who") {
        let ps = widgets::truncate_pieces(theme::who_pieces(&theme::current(), n), 18);
        x = widgets::put_pieces(&mut pen, x, 0, &ps) + 1;
    }
    // right edge: a live age, else meta
    let age = b.opt("since").and_then(parse_rfc3339).map(|t| cx.wall - t);
    let right_s = match age {
        Some(s) => {
            tick = Some(tick.map(|t: f64| t.min(age_tick(s))).unwrap_or(age_tick(s)));
            age_short(s)
        }
        None => b.s("meta").to_string(),
    };
    let rx = edge.saturating_sub(width(&right_s) as u16 + 1);
    if !right_s.is_empty() {
        let fresh = age.map(|s| s < 10.0).unwrap_or(false);
        pen.put(rx, 0, &right_s, Style::fg(if fresh { p.fg } else { p.grey1 }));
    }
    let aside = b.s("aside");
    // authored text like a bullet's or a table cell's: `**bold**`, `code` and @[name] render.
    // One line cut with `…`, or wrapped in its column when the row has the focus
    let runs = markup(b.s("text"));
    let text_w = runs.iter().map(|(s, _)| width(s)).sum::<usize>() as u16;
    // the aside takes a third of the row, or what the text and a blank after it leave when that
    // is more: a short text no longer cuts it. With nothing at the right edge it may also take
    // the two blanks kept before that edge, only where it would otherwise be cut
    let gap = if right_s.is_empty() { 0 } else { 2 };
    let left = rx.saturating_sub(x + text_w + 1);
    let aw = if aside.is_empty() { 0 } else { (width(aside) as u16).min((w / 3).max(left.saturating_sub(gap))) };
    let mut ax = rx.saturating_sub(aw + 2);
    if aw > w / 3 && ax < x + text_w + 1 {
        ax = (x + text_w + 1).min(rx.saturating_sub(aw));
    }
    // with no aside and nothing at the right edge the text runs to the blank a paragraph keeps
    // there: the aside's room cut a card's rows four cells short of its border
    let mut text_room = if aw == 0 && right_s.is_empty() { w.saturating_sub(x + 1) } else { ax.saturating_sub(x + 1) } as usize;
    let tcol = tone(p, b.s("text_tone"), p.fg);
    // focused, and the text does not fit beside the aside: the aside goes under the text, which
    // takes its room. Wrapping in what the aside left broke words four cells wide at 44 columns
    let under = full && aw > 0 && runs.iter().map(|(s, _)| width(s)).sum::<usize>() > text_room;
    if under {
        ax = rx;
        text_room = ax.saturating_sub(x + 1) as usize;
    }
    let mut text = if full { wrap_runs(&runs, text_room.max(4)) } else { vec![truncate_runs(runs, text_room.max(4))] };
    text.truncate(40);
    // a row with a tone of its own keeps it on its bold (as `rich` does for a toned bullet)
    let emph = (b.s("text_tone").is_empty() && b.s("tone").is_empty()).then(|| theme::current().emphasis);
    let mut tx = x;
    for (i, l) in text.iter().enumerate() {
        let mut e = x;
        for (s, sp) in l {
            e = pen.put(e, i as u16, s, span_style(p, *sp, tcol, emph).bold_if(b.flag("bold") || *sp == Span::Bold));
        }
        if i == 0 {
            tx = e;
        }
    }
    let acol = tone(p, b.s("aside_tone"), p.grey1);
    let aside_cut = under || width(aside) > aw as usize || ax <= tx;
    if aw > 0 && ax > tx && !(full && aside_cut) {
        pen.put(ax, 0, &truncate(aside, aw as usize), Style::fg(acol));
    }
    let mut y = text.len().max(1) as u16;
    if full && aside_cut && !aside.is_empty() {
        for l in wrap(aside, dw).iter().take(8) {
            pen.put(ind + TX, y, l, Style::fg(acol));
            y += 1;
        }
    }
    for l in detail.iter().take(a.h.saturating_sub(y) as usize) {
        pen.put(ind + TX, y, l, Style::fg(p.grey1));
        y += 1;
    }
    if y < a.h {
        g = reframe(&g, y, 0, g0);
    }
    let mut buttons = Vec::new();
    if cx.mouse && b.opt("target").is_some() {
        buttons.push((ind, 0, w.saturating_sub(ind + 1), short("open", &b.id, None)));
    }
    Drawn { grid: Some(g), tick, buttons, ..Default::default() }
}

/// The sooner of a pending redraw period and `t`.
fn sooner(tick: &mut Option<f64>, t: f64) {
    *tick = Some(tick.map_or(t, |x| x.min(t)));
}

/// How a table column's cells are read and drawn (doc.rs `COL_KINDS`).
#[derive(Clone, Copy, PartialEq, Debug)]
enum ColKind {
    Text,
    Num,
    Who,
    Id,
    Runs,
    Age,
    State,
    /// Lanes joining each row to the rows its `after` names (graph.rs); it reads no cell.
    Graph,
    /// A file path with an optional `:line`: `widgets::path_pieces`.
    Path,
    /// A change's size, lines added and removed: `widgets::diff_pieces`.
    Diff,
    /// A status word on a pill: `widgets::table_pill`.
    Pill,
    /// A share as a small bar and its number: `widgets::table_bar`.
    Bar,
}

/// What a column says about the pills and bars in it.
#[derive(Clone, Default)]
struct Dress {
    /// A pill column's `colors`: the color name of a word.
    colors: BTreeMap<String, String>,
    /// A bar column's `color`.
    color: Option<String>,
    /// The widest label of the column's bars: every bar's number is right-aligned in it.
    label_w: u16,
}

/// A cell that is a pill: its word and the color the cell names for it. A pill column's cell
/// is one as text; in a text or bar column, the object `{"pill": word, "color"?: name}`.
fn cell_pill(kind: ColKind, v: Option<&serde_json::Value>) -> Option<(String, Option<&str>)> {
    match v? {
        serde_json::Value::Object(o) => o.get("pill").map(|w| (cell_text(Some(w)), o.get("color").and_then(|c| c.as_str()))),
        v if kind == ColKind::Pill => Some((cell_text(Some(v)), None)),
        _ => None,
    }
    .filter(|(w, _)| !w.is_empty())
}

/// A share as a bar draws it: how full, and the number beside it. One number is the share
/// itself (`0.45`: `45%`); `[n, max]` is n of max (`3/10`).
fn bar_value(v: &serde_json::Value) -> Option<(f32, String)> {
    match v {
        serde_json::Value::Number(n) => n.as_f64().map(|f| (f as f32, format!("{:.0}%", f * 100.0))),
        serde_json::Value::Array(a) if a.len() == 2 => {
            let (n, max) = (a[0].as_f64()?, a[1].as_f64().filter(|m| *m > 0.0)?);
            Some(((n / max) as f32, format!("{}/{}", a[0], a[1])))
        }
        _ => None,
    }
}

/// A cell that is a bar: how full, its label and the color the cell names. A bar column's
/// cell is one as a number or `[n, max]`; in a text or pill column, the object
/// `{"bar": share, "color"?: name}`.
fn cell_bar(kind: ColKind, v: Option<&serde_json::Value>) -> Option<(f32, String, Option<&str>)> {
    match v? {
        serde_json::Value::Object(o) => o.get("bar").and_then(bar_value).map(|(f, l)| (f, l, o.get("color").and_then(|c| c.as_str()))),
        v if kind == ColKind::Bar => bar_value(v).map(|(f, l)| (f, l, None)),
        _ => None,
    }
}

/// The color of a status word nobody colored: the usual words of a build, a review and a
/// task. Any other word is grey: a pill that says nothing about good or bad.
fn word_color(p: &Palette, word: &str) -> Rgb {
    match word.trim().to_ascii_lowercase().as_str() {
        "ok" | "done" | "merged" | "approved" | "passing" | "passed" | "pass" | "success" | "ready" | "open" | "active" | "up" => p.green,
        "fail" | "failed" | "failing" | "error" | "blocked" | "rejected" | "down" | "changes" => p.red,
        "running" | "pending" | "review" | "waiting" | "queued" | "in progress" | "wip" => p.yellow,
        _ => p.grey1,
    }
}

/// A pill's color: the cell's own, else its column's for the word, else the word's usual one.
fn pill_color(p: &Palette, dress: &Dress, word: &str, own: Option<&str>) -> Rgb {
    own.or_else(|| dress.colors.get(word).map(String::as_str)).and_then(|c| theme::color(p, c)).unwrap_or_else(|| word_color(p, word))
}

/// A bar's color: the cell's own, else its column's, else blue (a share is neither good nor
/// bad until the board says so).
fn bar_color(p: &Palette, dress: &Dress, own: Option<&str>) -> Rgb {
    own.or(dress.color.as_deref()).and_then(|c| theme::color(p, c)).unwrap_or(p.blue)
}

/// How far a soft pill's body is from the status's color toward the row's ground: far enough
/// that a column of pills is not a column of blocks, near enough that the body still reads as
/// the color (read in the gallery's `widgets::table_pill` pictures, 2026-12-16).
const PILL_SOFT: f32 = 0.78;

/// A pill or a bar as plain pieces, for a card: a dot in the status's color and the word; the
/// bar's number. None for any other cell.
fn dressed_pieces(p: &Palette, kind: ColKind, dress: &Dress, v: Option<&serde_json::Value>) -> Option<Vec<Piece>> {
    if let Some((word, own)) = cell_pill(kind, v) {
        return Some(vec![("● ".to_string(), Style::fg(pill_color(p, dress, &word, own))), (word, Style::fg(p.fg))]);
    }
    cell_bar(kind, v).map(|(_, label, _)| vec![(label, Style::fg(p.fg))])
}

/// The most runs a strip column shows unless its `width` says otherwise, and the fewest it keeps
/// when a narrow pane squeezes it.
const RUNS_MAX: usize = 20;
const RUNS_MIN: usize = 5;
/// When does a table too wide for the pane turn into cards? True: as soon as an `optional`
/// column would be dropped, so a narrow pane never hides a column (a reviewer, 2026-12-16: at 44
/// columns the pull-request table kept id, title and age and lost its CI runs and its lines
/// changed, "the status a PR table exists for", while the cards showed everything). False: the
/// behaviour before that day, optional columns drop from the right and cards come only when
/// the columns the table must keep no longer fit at their minimums (`widgets::table_fits`).
/// A table says `"cards": false` to get the second for itself, `"cards": true` for cards at
/// any width. sulin chose true on 2026-12-16 ("Q5 i like A").
const CARDS_BEFORE_DROPPING: bool = true;

/// The narrowest a text column gets while an optional column is still showing: under this, the
/// optional columns go first. (With none left, text shrinks on, to vellum's `FLEX_FLOOR`.)
const TEXT_MIN: u16 = 20;
/// In a status table (one with a `state` column: a watched table), the narrowest its first text
/// column (the row's name) gets. It gives way before the others, since such a row is read by
/// its state and its result.
const NAME_MIN: u16 = 10;
/// In a status table, the narrowest a later text column (a result, a note) gets, so at 46 cells
/// the table stays one line a row instead of turning into two-line cards.
const RESULT_MIN: u16 = 12;
/// The narrowest a path column's minimum gets, whatever its file names: `…/a.rs:1`.
const PATH_MIN: u16 = 8;
/// The cells a table keeps at its right for the open mark `›`: a blank and the mark.
const MARK_W: u16 = 2;
/// The lines a column with `wrap: true` gives its text before cutting it.
const WRAP_LINES: u16 = 3;
/// An age column's width: "now", "59s", "23h", "999d".
const AGE_W: u16 = 4;
/// The most lanes a graph column shows; a wider graph draws the lanes that fit.
const GRAPH_LANES: usize = 8;

/// One table laid out for one pane width: where each visible column sits. Every row of the table
/// draws from the same one.
pub(crate) struct TableLayout {
    /// The table's left edge (its indent).
    ind: u16,
    keys: Vec<String>,
    kinds: Vec<ColKind>,
    cols: Vec<widgets::Column>,
    slots: Vec<Slot>,
    zebra: bool,
    /// Per column: the cells a `runs` column keeps after its strip for the failure count
    /// (`summary: true`), the blank between them included; 0 for every other column.
    sum_w: Vec<u16>,
    /// Per column: what its cells are padded to so they line up inside the column. A column of
    /// numbers: (the longest fraction of its JSON numbers, filled with zeros by `number_text`;
    /// the longest tail after an integer part), so the points line up
    /// (`widgets::number_padded`). A `diff` column: the widest added and removed counts.
    pad: Vec<(u16, u16)>,
    /// Some row has a target: every row keeps `MARK_W` cells after the last column (after a
    /// card's first line) for the open mark, and a stripe runs under them.
    mark: bool,
    /// Set when the rows draw as cards (`widgets::table_card`): the pane is too narrow for the
    /// columns, or the table asked.
    cards: Option<widgets::CardLayout>,
    /// With a graph column: each row's lanes, by row id. Empty when no row names another.
    graph: HashMap<String, crate::graph::Row>,
    /// Per column: its pills' and bars' colors and the width of its bars' labels.
    dress: Vec<Dress>,
    /// The column the rows are sorted by and the direction (`table_sort`).
    sort: Option<(usize, Sort)>,
    /// Per column: its cell in the totals row (`table_totals`). All `Total::None` in a table
    /// with no totals row.
    totals: Vec<Total>,
}

/// One cell of a table's totals row.
#[derive(Clone, Debug, PartialEq)]
enum Total {
    /// Nothing under this column.
    None,
    /// Text or a number, as the board gave it or as computed from the column.
    Text(String),
    /// A `diff` column's lines added and removed.
    Diff(u64, u64),
}

/// Does a table end in a totals row? It does when it has rows and a column asks for a total
/// or the table gives a cell in `totals`.
pub fn has_totals(t: &Block) -> bool {
    let asked = t.f.get("columns").and_then(|v| v.as_array()).is_some_and(|cs| cs.iter().any(|c| c["total"].is_string()));
    !t.children.is_empty() && (asked || t.f.get("totals").and_then(|v| v.as_object()).is_some_and(|o| !o.is_empty()))
}

/// A cell that reads as a number: what stands before the digits (`$`, `~`), the value, the
/// digits of its fraction, what follows (`%`, `ms`, ` GB`), and whether it groups thousands
/// with commas. None for an empty cell and for text that is no number.
fn quantity_parts(v: Option<&serde_json::Value>) -> Option<(String, f64, usize, String, bool)> {
    let text = cell_text(v);
    let t = text.trim();
    let (neg, body) = match t.strip_prefix(['-', '−']) {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let lead = body.len() - body.trim_start_matches(['$', '€', '£', '~', '<', '>', '#']).len();
    let (prefix, rest) = body.split_at(lead);
    let digits = rest.chars().take_while(|c| c.is_ascii_digit() || matches!(c, ',' | '.')).count();
    let (num, suffix) = rest.split_at(digits);
    if !num.starts_with(|c: char| c.is_ascii_digit()) || suffix.trim().chars().count() > 4 || suffix.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    let n: f64 = num.replace(',', "").parse().ok().filter(|n: &f64| n.is_finite())?;
    let frac = num.split_once('.').map_or(0, |(_, f)| f.len());
    Some((prefix.to_string(), if neg { -n } else { n }, frac, suffix.to_string(), num.contains(',')))
}

/// `n` printed with `frac` digits after the point, its thousands grouped with commas when
/// `grouped`.
fn number_printed(n: f64, frac: usize, grouped: bool) -> String {
    let s = format!("{:.*}", frac.min(12), n.abs());
    let (int, tail) = s.split_once('.').map_or((s.as_str(), None), |(i, f)| (i, Some(f)));
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if grouped && i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{}{out}{}", if n < 0.0 { "-" } else { "" }, tail.map(|f| format!(".{f}")).unwrap_or_default())
}

/// What a column of `kind` comes to under `func` (one of `doc::TOTAL_FNS`) over its rows' cells.
/// `count` counts the cells that hold something, in any column. The others read the cells
/// that are numbers (a cell of other text is passed over) and print the result as the column
/// prints its numbers: the longest fraction among them (an average: at least one digit), their
/// sign or currency mark and their unit, commas if they have them. Cells in different units
/// (`35m` and `2h`) have no sum: nothing is shown rather than a wrong number. A `diff` column
/// sums its two counts.
fn column_total(kind: ColKind, func: &str, cells: &[Option<&serde_json::Value>]) -> Total {
    let filled = |v: &Option<&serde_json::Value>| match v {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::String(s)) => !s.trim().is_empty(),
        Some(serde_json::Value::Array(a)) => !a.is_empty(),
        Some(_) => true,
    };
    if func == "count" {
        return Total::Text(cells.iter().filter(|v| filled(v)).count().to_string());
    }
    if kind == ColKind::Diff {
        let counts: Vec<(u64, u64)> = cells.iter().filter_map(|v| diff_counts(*v)).collect();
        return match func {
            "sum" if !counts.is_empty() => Total::Diff(counts.iter().map(|c| c.0).sum(), counts.iter().map(|c| c.1).sum()),
            _ => Total::None,
        };
    }
    if !matches!(kind, ColKind::Text | ColKind::Num) {
        return Total::None;
    }
    let parts: Vec<(String, f64, usize, String, bool)> = cells.iter().filter_map(|v| quantity_parts(*v)).collect();
    let Some((prefix, _, _, suffix, _)) = parts.first().cloned() else { return Total::None };
    if parts.iter().any(|p| p.0 != prefix || p.3 != suffix) {
        return Total::None;
    }
    let vals = parts.iter().map(|p| p.1);
    let n = match func {
        "sum" => vals.sum::<f64>(),
        "avg" => vals.sum::<f64>() / parts.len() as f64,
        "min" => vals.fold(f64::INFINITY, f64::min),
        "max" => vals.fold(f64::NEG_INFINITY, f64::max),
        _ => return Total::None,
    };
    let frac = parts.iter().map(|p| p.2).max().unwrap_or(0).max((func == "avg") as usize);
    let printed = number_printed(n, frac, parts.iter().any(|p| p.4));
    let (sign, digits) = printed.strip_prefix('-').map_or(("", printed.as_str()), |d| ("-", d));
    Total::Text(format!("{sign}{prefix}{digits}{suffix}"))
}

/// A table's totals row, a cell a column (`Total::None` where the row is blank): the cell the
/// table gives in `totals` under the column's key, else what the column's `total` function
/// comes to over the rows.
fn table_totals(t: &Block, keys: &[String], kinds: &[ColKind], specs: &[serde_json::Value]) -> Vec<Total> {
    let given = t.f.get("totals").and_then(|v| v.as_object());
    keys.iter()
        .zip(kinds)
        .zip(specs)
        .map(|((key, kind), spec)| match (given.and_then(|g| g.get(key)).filter(|v| !v.is_null()), spec["total"].as_str()) {
            (Some(v), _) if *kind == ColKind::Diff => diff_counts(Some(v)).map_or(Total::None, |(a, d)| Total::Diff(a, d)),
            (Some(v), _) => Some(cell_text(Some(v))).filter(|s| !s.is_empty()).map_or(Total::None, Total::Text),
            (None, Some(func)) if has_totals(t) => column_total(*kind, func, &t.children.iter().map(|r| cell_of(r, key)).collect::<Vec<_>>()),
            _ => Total::None,
        })
        .collect()
}

/// A runs cell's failure count as a `summary: true` column prints it: `1/6`, and whether the
/// newest run failed. None when nothing ran.
fn runs_count_text(v: Option<&serde_json::Value>) -> Option<(String, bool)> {
    widgets::run_count(&outcomes(v)).map(|(failed, ran, newest)| (format!("{failed}/{ran}"), newest))
}

/// A cell's value as text: strings as written, numbers and bools printed, anything else empty.
fn cell_text(v: Option<&serde_json::Value>) -> String {
    match v {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        Some(serde_json::Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// Is the cell a JSON number with a fraction (`0.5`, not `12` and not the text `"0.5"`)?
fn is_fraction(v: Option<&serde_json::Value>) -> bool {
    matches!(v, Some(serde_json::Value::Number(n)) if n.is_f64())
}

/// A cell of a column of numbers as text: a JSON number with a fraction gets zeros up to a
/// tail of `frac` cells, the longest of the JSON fractions in its column (`0.5` beside `0.97`
/// prints `0.50`). Why: JSON cannot carry a trailing zero, so the script that computed 0.50
/// sent 0.5, and the column's right edge was ragged. Whole numbers and text are as written.
fn number_text(v: Option<&serde_json::Value>, frac: u16) -> String {
    let text = cell_text(v);
    let own = widgets::number_tail(&text);
    // (a number printed with an exponent has no tail to fill)
    if !is_fraction(v) || own == 0 {
        return text;
    }
    format!("{text}{}", "0".repeat((frac as usize).saturating_sub(own)))
}

/// A `diff` cell's two counts, added and removed: a list of two numbers, or text holding a
/// `+N` and a `-N` in either order (`+128 -41`, `+128/-41`). A count that is not there is 0;
/// None for an empty cell.
fn diff_counts(v: Option<&serde_json::Value>) -> Option<(u64, u64)> {
    match v? {
        serde_json::Value::Array(a) if !a.is_empty() => Some((a[0].as_u64().unwrap_or(0), a.get(1).and_then(|n| n.as_u64()).unwrap_or(0))),
        serde_json::Value::String(s) if !s.trim().is_empty() => {
            let after = |sign: &[char]| -> u64 {
                s.char_indices()
                    .find(|(_, c)| sign.contains(c))
                    .map_or(0, |(i, c)| s[i + c.len_utf8()..].chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0))
            };
            Some((after(&['+']), after(&['-', '−'])))
        }
        _ => None,
    }
}

/// A run strip's values; a word that isn't an outcome (the schema refuses them) reads as no run.
fn outcomes(v: Option<&serde_json::Value>) -> Vec<Outcome> {
    v.and_then(|v| v.as_array()).map(|a| a.iter().map(|x| Outcome::parse(x.as_str()).unwrap_or(Outcome::None)).collect()).unwrap_or_default()
}

/// A time as `since` fields write it: RFC 3339 text, or unix seconds.
fn cell_time(v: Option<&serde_json::Value>) -> Option<f64> {
    let v = v?;
    v.as_f64().or_else(|| v.as_str().and_then(parse_rfc3339))
}

/// The cells a value wants in a column of `kind`, before any squeezing.
fn cell_natural(kind: ColKind, v: Option<&serde_json::Value>, th: &Theme) -> u16 {
    if let Some((word, _)) = cell_pill(kind, v) {
        return widgets::pill_cell_width(&word);
    }
    let w = match kind {
        ColKind::Text => markup(&cell_text(v)).iter().map(|(s, _)| width(s)).sum(),
        ColKind::Num | ColKind::Id | ColKind::Path => width(&cell_text(v)),
        ColKind::Who => widgets::pieces_width(&theme::who_pieces(th, &cell_text(v))),
        ColKind::Runs => widgets::runs_width(outcomes(v).len().min(RUNS_MAX), th.runs.gap) as usize,
        ColKind::Age => AGE_W as usize,
        // an icon and a blank: nerd-font icons draw wider than their cell
        ColKind::State => 2,
        // the lanes belong to the whole table: `table_layout_of` measures them, and a diff
        // column's two widths
        // a bar's width is its column's: `table_layout_of` adds the widest label to the bar
        ColKind::Graph | ColKind::Diff | ColKind::Pill | ColKind::Bar => 0,
    };
    w.min(u16::MAX as usize) as u16
}

/// Column `col`'s cell `v` as pieces for a slot `w` cells wide, by the column's kind, run-count
/// width and padding in `lay`. A live cell (an age, a spinner) asks for its redraw through `tick`.
fn cell_pieces(cx: &Ctx, th: &Theme, lay: &TableLayout, col: usize, v: Option<&serde_json::Value>, w: u16, tick: &mut Option<f64>) -> Vec<Piece> {
    let p = cx.p;
    let (kind, sum_w, pad) = (lay.kinds[col], lay.sum_w[col], lay.pad[col]);
    match kind {
        // a column of quantities written as text: padded like numbers, so the points line up
        ColKind::Text if pad.1 > 0 => vec![(widgets::number_padded(&number_text(v, pad.0), pad.1 as usize), Style::fg(p.fg))],
        ColKind::Text => markup(&cell_text(v)).into_iter().map(|(s, sp)| (s, span_style(p, sp, p.fg, Some(th.emphasis)))).collect(),
        ColKind::Num => vec![(widgets::number_padded(&number_text(v, pad.0), pad.1 as usize), Style::fg(p.fg))],
        ColKind::Diff => diff_counts(v).map(|(a, d)| widgets::diff_pieces(th, a, d, pad.0 as usize, pad.1 as usize)).unwrap_or_default(),
        ColKind::Who => theme::who_pieces(th, &cell_text(v)),
        ColKind::Id => widgets::id_pieces(th, &cell_text(v)),
        ColKind::Path => widgets::path_pieces(th, &cell_text(v), w as usize),
        ColKind::Runs => {
            let mut ps = widgets::run_pieces(th, &outcomes(v), w.saturating_sub(sum_w));
            // the count sits in its own slot after the strip, right-aligned, so the strips of
            // every row still end in one column
            if let Some((text, newest_failed)) = runs_count_text(v).filter(|_| sum_w > 0) {
                let pad = (sum_w as usize).saturating_sub(width(&text) + 1);
                // the cell after the newest run is not blank (widgets::SYMBOL_SPACE)
                ps.push((format!("{}{}", widgets::SYMBOL_SPACE, " ".repeat(pad)), Style::default()));
                ps.push((text, Style::fg(if newest_failed { p.red } else { p.grey1 })));
            }
            ps
        }
        ColKind::Age => match cell_time(v) {
            Some(t) => {
                let s = cx.wall - t;
                sooner(tick, age_tick(s));
                vec![(age_short(s), Style::fg(if s < 10.0 { p.fg } else { p.grey1 }))]
            }
            None => Vec::new(),
        },
        ColKind::State => match cell_text(v).as_str() {
            "" => Vec::new(),
            name => {
                let (gl, c, spins) = row_glyph(cx, name);
                if spins {
                    sooner(tick, 0.1);
                }
                vec![(gl, Style::fg(c).bold())]
            }
        },
        // drawn per row from the table's lanes: `graph_pieces`; a pill and a bar are drawn by
        // `draw_tr` on the row's ground (`widgets::table_pill`, `table_bar`)
        ColKind::Graph | ColKind::Pill | ColKind::Bar => Vec::new(),
    }
}

/// A graph column's cell for one row: its lanes and its node, cut to the `w` cells of the slot.
/// `below` is a line under the row's first (a focused row whose text wrapped): the lanes that
/// leave the row downward carry on as plain verticals. Lanes are dim, the node a step brighter:
/// filled on a row with a link, hollow on a row with none.
fn graph_pieces(cx: &Ctx, row: Option<&crate::graph::Row>, w: u16, below: bool) -> Vec<Piece> {
    use crate::graph::{continues_down, glyph, node_glyph, NODE, V};
    let p = cx.p;
    // a table where no row names another: every row is a lone node
    let lone = crate::graph::Row { cells: vec![NODE], ..Default::default() };
    let row = row.unwrap_or(&lone);
    let linked = row.up || row.down || row.left || row.right;
    row.cells
        .iter()
        .take(w as usize)
        .map(|&c| {
            let (ch, st) = match (c == NODE, below) {
                (true, false) => (node_glyph(row, linked), Style::fg(p.grey2)),
                (true, true) => (if row.down { V } else { ' ' }, Style::fg(p.grey1)),
                (false, false) => (c, Style::fg(p.grey1)),
                (false, true) => (if continues_down(c) { V } else { ' ' }, Style::fg(p.grey1)),
            };
            (glyph(ch, cx.flog).to_string(), st)
        })
        .collect()
}

/// Does a column hold only numbers and quantities? Every cell that is there must be a JSON
/// number, or text that reads as one: an optional sign or currency mark, digits (with `,` `.`
/// `:`), then an optional short unit (`%`, `ms`, ` GB`, `h`). At least one cell must be there.
fn quantities<'a>(cells: impl Iterator<Item = Option<&'a serde_json::Value>>) -> bool {
    let mut any = false;
    for c in cells {
        let s = match c {
            None | Some(serde_json::Value::Null) => continue,
            Some(serde_json::Value::Number(_)) => {
                any = true;
                continue;
            }
            Some(serde_json::Value::String(s)) if s.trim().is_empty() => continue,
            Some(serde_json::Value::String(s)) => s.trim(),
            Some(_) => return false,
        };
        let body = s.trim_start_matches(['+', '-', '−', '$', '€', '£', '~', '<', '>', '#']);
        let digits = body.chars().take_while(|c| c.is_ascii_digit() || matches!(c, ',' | '.' | ':')).count();
        let unit = body[digits..].trim_start();
        if !body.starts_with(|c: char| c.is_ascii_digit())
            || unit.chars().count() > 3
            || unit.chars().any(|c| c.is_ascii_digit() || c.is_whitespace())
        {
            return false;
        }
        any = true;
    }
    any
}

/// A row's cell in the column `key`.
fn cell_of<'a>(row: &'a Block, key: &str) -> Option<&'a serde_json::Value> {
    row.f.get("cells").and_then(|cs| cs.get(key))
}

/// A column's kind as its spec names it (text when it names none).
fn col_kind(c: &serde_json::Value) -> ColKind {
    match c["kind"].as_str().unwrap_or("text") {
        "num" => ColKind::Num,
        "who" => ColKind::Who,
        "id" => ColKind::Id,
        "runs" => ColKind::Runs,
        "age" => ColKind::Age,
        "state" => ColKind::State,
        "graph" => ColKind::Graph,
        "path" => ColKind::Path,
        "diff" => ColKind::Diff,
        "pill" => ColKind::Pill,
        "bar" => ColKind::Bar,
        _ => ColKind::Text,
    }
}

/// A sort as a table's `sort` field and the view write it: a column's key, then `asc` (the
/// default) or `desc`. None for text that names no key.
pub fn parse_sort(s: &str) -> Option<(&str, Sort)> {
    let s = s.trim();
    let (key, dir) = match s.rsplit_once(' ') {
        Some((k, "desc")) => (k.trim_end(), Sort::Desc),
        Some((k, "asc")) => (k.trim_end(), Sort::Asc),
        _ => (s, Sort::Asc),
    };
    (!key.is_empty()).then_some((key, dir))
}

/// `parse_sort`'s text for a key and a direction.
pub fn sort_text(key: &str, dir: Sort) -> String {
    format!("{key}{}", if dir == Sort::Desc { " desc" } else { "" })
}

/// The keys of the columns a table's rows can be sorted by, in the columns' order: every column
/// but a `graph`. None at all in a table that has a graph column: its lanes join neighbouring
/// rows, and another order would cross them.
pub fn sortable_columns(t: &Block) -> Vec<String> {
    let specs = t.f.get("columns").and_then(|v| v.as_array()).map(Vec::as_slice).unwrap_or_default();
    if specs.iter().any(|c| col_kind(c) == ColKind::Graph) {
        return Vec::new();
    }
    specs.iter().filter_map(|c| c["key"].as_str().filter(|k| !k.is_empty()).map(String::from)).collect()
}

/// The sort a table is drawn in: the reader's (`sorts`, by table id) while it names a column
/// the table still has, else the one the board declares (`sort`), else none: the rows in the
/// board's order.
pub fn table_sort(t: &Block, sorts: &BTreeMap<String, String>) -> Option<(String, Sort)> {
    let cols = sortable_columns(t);
    let pick = |s: Option<&str>| s.and_then(parse_sort).filter(|(k, _)| cols.iter().any(|c| c == k)).map(|(k, d)| (k.to_string(), d));
    pick(sorts.get(&t.id).map(String::as_str)).or_else(|| pick(t.opt("sort")))
}

/// What a cell sorts as in a column of `kind`: a JSON number as itself; an age by its time,
/// youngest first; a run strip by how many of its runs failed; a change by its lines; anything
/// else by its text as a reader sees it (`widgets::sort_key`: numbers and quantities as numbers).
fn cell_sort_key(kind: ColKind, v: Option<&serde_json::Value>) -> SortKey {
    if let Some((word, _)) = cell_pill(kind, v) {
        return widgets::sort_key(&word);
    }
    if let Some((frac, _, _)) = cell_bar(kind, v) {
        return SortKey::Num(frac as f64);
    }
    match (kind, v) {
        (_, Some(serde_json::Value::Number(n))) if kind != ColKind::Age => n.as_f64().map_or(SortKey::Empty, SortKey::Num),
        (ColKind::Age, v) => match cell_time(v) {
            Some(t) => SortKey::Num(-t),
            None => widgets::sort_key(&cell_text(v)),
        },
        (ColKind::Runs, v) => widgets::run_count(&outcomes(v)).map_or(SortKey::Empty, |(failed, _, _)| SortKey::Num(failed as f64)),
        (ColKind::Diff, v) => diff_counts(v).map_or(SortKey::Empty, |(a, d)| SortKey::Num(a as f64 + d as f64)),
        (ColKind::Text, v) => widgets::sort_key(&markup(&cell_text(v)).into_iter().map(|(s, _)| s).collect::<String>()),
        (_, v) => widgets::sort_key(&cell_text(v)),
    }
}

/// A table's rows in the order they are drawn: for each place, the index of the row among the
/// table's children. None while the table is in the board's own order (`table_sort`).
pub fn table_order(t: &Block, sorts: &BTreeMap<String, String>) -> Option<Vec<usize>> {
    let (key, dir) = table_sort(t, sorts)?;
    let spec = t.f.get("columns").and_then(|v| v.as_array())?.iter().find(|c| c["key"].as_str() == Some(key.as_str()))?;
    let kind = col_kind(spec);
    let keys: Vec<SortKey> = t.children.iter().map(|r| cell_sort_key(kind, cell_of(r, &key))).collect();
    Some(widgets::sort_rows(&keys, dir))
}

/// What the reader's sort of a table becomes (`View::sorts`; None: no entry, the board's own
/// order) after a click on the title of column `key`: ascending by it, on the next click
/// descending, on the third the board's own order again. Where the board's own order is this
/// column's (its `sort` field), the click that would change nothing is skipped.
pub fn sort_after_click(t: &Block, sorts: &BTreeMap<String, String>, key: &str) -> Option<String> {
    if !sortable_columns(t).iter().any(|c| c == key) {
        return sorts.get(&t.id).cloned();
    }
    let now = table_sort(t, sorts);
    let own = table_sort(t, &NO_SORTS);
    let steps = [Some((key.to_string(), Sort::Asc)), Some((key.to_string(), Sort::Desc)), None];
    let at = match (&now, sorts.contains_key(&t.id)) {
        (Some((k, Sort::Asc)), true) if k == key => 0,
        (Some((k, Sort::Desc)), true) if k == key => 1,
        _ => 2,
    };
    // the next step whose order differs from the one on show
    let next = (1..=3).map(|n| &steps[(at + n) % 3]).find(|st| (*st).clone().or_else(|| own.clone()) != now)?;
    next.as_ref().filter(|st| Some(*st) != own.as_ref()).map(|(k, d)| sort_text(k, *d))
}

/// The reader's sort after the key that steps the sort through the columns: ascending by the
/// first column, then by the next, and after the last the board's own order.
pub fn sort_after_step(t: &Block, sorts: &BTreeMap<String, String>) -> Option<String> {
    let cols = sortable_columns(t);
    let at = match table_sort(t, sorts).filter(|_| sorts.contains_key(&t.id)) {
        Some((k, _)) => cols.iter().position(|c| *c == k).map_or(0, |i| i + 1),
        None => 0,
    };
    cols.get(at).map(|k| sort_text(k, Sort::Asc))
}

/// The reader's sort after the key that turns the sort round: the column the table is sorted
/// by, the other way; in a table in the board's own order, its first column, largest first.
pub fn sort_flipped(t: &Block, sorts: &BTreeMap<String, String>) -> Option<String> {
    match table_sort(t, sorts) {
        Some((k, d)) => Some(sort_text(&k, if d == Sort::Asc { Sort::Desc } else { Sort::Asc })),
        None => sortable_columns(t).first().map(|k| sort_text(k, Sort::Desc)),
    }
}

/// Lay a table out for a grid `w` wide: read its columns, measure every row's cells once, and
/// let vellum place the columns. `sorts` is the reader's sort of each table: the column this
/// one is sorted by keeps room for its arrow.
fn table_layout_of(t: &Block, depth: usize, w: u16, th: &Theme, sorts: &BTreeMap<String, String>) -> TableLayout {
    LAYOUTS.with(|n| n.set(n.get() + 1));
    let ind: u16 = indent(depth);
    let specs = t.f.get("columns").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let (mut keys, mut kinds, mut cols, mut sum_w, mut pad) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut graph, mut graph_w) = (HashMap::new(), None::<u16>);
    let mut totals: Vec<Total> = Vec::new();
    let mut dress: Vec<Dress> = Vec::new();
    // a status table's rows are read by their state and result: its name column gives way first
    let status_table = specs.iter().any(|c| col_kind(c) == ColKind::State);
    let mut seen_text = false;
    for c in &specs {
        let key = c["key"].as_str().unwrap_or("").to_string();
        let kind = col_kind(c);
        if kind == ColKind::Graph && graph_w.is_none() {
            let nodes: Vec<(String, Vec<String>)> = t.children.iter().map(|r| (r.id.clone(), crate::doc::row_links(r))).collect();
            graph = crate::graph::layout_linked(&nodes);
            // two cells per lane; the last lane's connector is always blank, so it is not kept
            let lanes = graph.values().next().map_or(1, |r| r.cells.len() / 2);
            graph_w = Some((lanes.min(GRAPH_LANES) * 2 - 1) as u16);
        }
        // numbers, ages and strips read from the right: digits line up, the newest run lines up
        let align = match c["align"].as_str() {
            Some("left") => Align::Left,
            Some("right") => Align::Right,
            Some("center") => Align::Center,
            _ if matches!(kind, ColKind::Num | ColKind::Age | ColKind::Runs | ColKind::Diff) => Align::Right,
            _ if matches!(kind, ColKind::Pill | ColKind::Bar) => Align::Left,
            // a plain column whose every cell is a number or a quantity (12, 3.5%, 40ms, 1.2 GB)
            _ if kind == ColKind::Text && quantities(t.children.iter().map(|r| r.f.get("cells").and_then(|cs| cs.get(&key)))) => Align::Right,
            _ => Align::Left,
        };
        let mut natural = t.children.iter().map(|r| cell_natural(kind, cell_of(r, &key), th)).max().unwrap_or(0);
        // the column's bars are one length: each keeps room for the widest of their numbers
        let bars =
            t.children.iter().filter_map(|r| cell_bar(kind, cell_of(r, &key))).map(|(_, label, _)| width(&label).min(u16::MAX as usize) as u16);
        let label_w = bars.max();
        if let Some(lw) = label_w {
            natural = natural.max(widgets::bar_cell_width(lw));
        }
        dress.push(Dress {
            colors: c["colors"]
                .as_object()
                .map(|m| m.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string()))).collect())
                .unwrap_or_default(),
            color: c["color"].as_str().map(String::from),
            label_w: label_w.unwrap_or(0),
        });
        // what the column's cells are padded to: a right-aligned column of numbers lines up on
        // the point, a diff column on both of its counts
        let quantity = kind == ColKind::Num || (kind == ColKind::Text && quantities(t.children.iter().map(|r| cell_of(r, &key))));
        let col_pad = if kind == ColKind::Diff {
            let widest = |f: fn((u64, u64)) -> u64| {
                t.children.iter().filter_map(|r| diff_counts(cell_of(r, &key))).map(|c| widgets::diff_count_width(f(c)) as u16).max().unwrap_or(0)
            };
            let (a, d) = (widest(|c| c.0), widest(|c| c.1));
            natural = if a + d > 0 { a + 1 + d } else { 0 };
            (a, d)
        } else if quantity && align == Align::Right {
            let tail = |r: &Block| widgets::number_tail(&cell_text(cell_of(r, &key)));
            let longest = t.children.iter().map(tail).max().unwrap_or(0);
            // the longest fraction a JSON number of the column has: the others are filled to it
            let frac = t.children.iter().filter(|r| is_fraction(cell_of(r, &key))).map(tail).max().unwrap_or(0);
            // the widest cell once every tail is as long as the longest
            natural = t
                .children
                .iter()
                .map(|r| width(&cell_text(cell_of(r, &key))) + longest - tail(r).min(longest))
                .max()
                .unwrap_or(0)
                .min(u16::MAX as usize) as u16;
            (frac.min(u16::MAX as usize) as u16, longest.min(u16::MAX as usize) as u16)
        } else {
            (0, 0)
        };
        // the totals row is a row of the column too: its cell is measured with the others
        let total = table_totals(t, std::slice::from_ref(&key), &[kind], std::slice::from_ref(c)).pop().unwrap_or(Total::None);
        let col_pad = match &total {
            Total::Diff(a, d) => {
                let (aw, dw) = (col_pad.0.max(widgets::diff_count_width(*a) as u16), col_pad.1.max(widgets::diff_count_width(*d) as u16));
                natural = aw + 1 + dw;
                (aw, dw)
            }
            Total::Text(s) if quantity && align == Align::Right => {
                let tail = (widgets::number_tail(s).min(u16::MAX as usize) as u16).max(col_pad.1);
                natural = natural.max((width(&widgets::number_padded(s, tail as usize)).min(u16::MAX as usize)) as u16);
                (col_pad.0, tail)
            }
            Total::Text(s) => {
                natural = natural.max(markup(s).iter().map(|(s, _)| width(s)).sum::<usize>().min(u16::MAX as usize) as u16);
                col_pad
            }
            Total::None => col_pad,
        };
        totals.push(total);
        pad.push(col_pad);
        let fixed = c["width"].as_u64().map(|n| n.clamp(1, 500) as u16);
        // a runs column's failure count: as wide as the widest count of any row, plus a blank
        let count = if kind == ColKind::Runs && c["summary"].as_bool().unwrap_or(false) {
            t.children
                .iter()
                .filter_map(|r| runs_count_text(r.f.get("cells").and_then(|cs| cs.get(&key))))
                .map(|(s, _)| width(&s) as u16 + 1)
                .max()
                .unwrap_or(0)
        } else {
            0
        };
        let (natural, min, flex) = match (fixed, kind) {
            (Some(n), _) => (n, n, false),
            // a column of quantities written as text (2h, 12%) is as fixed as a number
            (None, ColKind::Text) if quantity => (natural, natural, false),
            (None, ColKind::Text) if !status_table => (natural, TEXT_MIN, true),
            // in a status table the first text column (the row's name) gives way to NAME_MIN, a
            // later one to RESULT_MIN (or its own width, when that is narrower)
            (None, ColKind::Text) => {
                let later = std::mem::replace(&mut seen_text, true);
                (natural, if later { RESULT_MIN.min(natural.max(1)) } else { NAME_MIN }, true)
            }
            // a path gives up its directories before any optional column goes: its minimum is
            // the longest file name and line, within reason
            (None, ColKind::Path) => {
                let name = |r: &Block| width(cell_text(r.f.get("cells").and_then(|cs| cs.get(&key))).rsplit('/').next().unwrap_or(""));
                (natural, (t.children.iter().map(name).max().unwrap_or(0) as u16).clamp(PATH_MIN, TEXT_MIN), true)
            }
            (None, ColKind::Runs) => (natural + count, widgets::runs_width(RUNS_MIN, th.runs.gap) + count, false),
            (None, ColKind::Graph) => (graph_w.unwrap_or(1), graph_w.unwrap_or(1), false),
            // squeezed, a pill is its word cut short, then one letter, and a bar its number
            (None, ColKind::Pill) => (natural, natural.min(1), false),
            (None, ColKind::Bar) => (natural, label_w.unwrap_or(0).min(natural), false),
            (None, _) => (natural, natural, false),
        };
        sum_w.push(count);
        cols.push(widgets::Column {
            title: c["title"].as_str().unwrap_or("").to_string(),
            align,
            natural,
            min,
            flex,
            optional: c["optional"].as_bool().unwrap_or(false),
            strip: kind == ColKind::Runs,
            label: matches!(kind, ColKind::Num | ColKind::Bar),
            lines: match &c["wrap"] {
                serde_json::Value::Bool(true) => WRAP_LINES,
                n => n.as_u64().map_or(1, |n| n.clamp(1, 40) as u16),
            },
            sort: None,
        });
        keys.push(key);
        kinds.push(kind);
    }
    let sort = table_sort(t, sorts).and_then(|(k, d)| keys.iter().position(|key| *key == k).map(|i| (i, d)));
    if let Some((i, d)) = sort {
        cols[i].sort = Some(d);
    }
    // a row with a target ends in its open mark: the table keeps a blank and a cell for it at
    // its right, so a table that fills the pane still shows it
    let mark = t.children.iter().any(|r| r.opt("target").is_some());
    let avail = w.saturating_sub(ind + 1).saturating_sub(if mark { MARK_W } else { 0 });
    let slots = widgets::table_layout(&cols, avail);
    let zebra = t.f.get("zebra").and_then(|z| z.as_bool()).unwrap_or(th.zebra);
    // cards when the table would have to hide a column (`CARDS_BEFORE_DROPPING`), or when the
    // columns it must keep cannot have their minimums, or when it asks. A graph's lanes need
    // their rows one line apart, so a table with one stays a table
    let hides = CARDS_BEFORE_DROPPING && slots.len() < cols.len();
    let as_cards = match t.f.get("cards").and_then(|c| c.as_bool()) {
        Some(asked) => asked,
        None => graph_w.is_none() && !t.children.is_empty() && (hides || !widgets::table_fits(&cols, avail)),
    };
    let cards = as_cards.then(|| widgets::card_layout(&cols, avail));
    TableLayout { ind, keys, kinds, cols, slots, zebra, sum_w, pad, cards, mark, graph, sort, totals, dress }
}

/// The layouts of every table in the doc being drawn, built once per doc revision, pane width
/// and theme, so a 200-row table is measured once per frame at most and each row only looks its
/// table up. `old` keeps the previous revision's rows: a row that was just removed still draws
/// (as a ghost, while it animates out) in the columns it had.
#[derive(Default)]
struct TableCache {
    /// (doc address, doc id, rev, grid width, theme generation, dataset generation, the
    /// reader's sorts)
    key: Option<(usize, String, u64, u16, u64, u64, BTreeMap<String, String>)>,
    tables: HashMap<String, Rc<TableLayout>>,
    /// row id → its table's layout and its place among the rows as they are drawn (sorted)
    rows: HashMap<String, (Rc<TableLayout>, usize)>,
    old_tables: HashMap<String, Rc<TableLayout>>,
    old_rows: HashMap<String, (Rc<TableLayout>, usize)>,
}

thread_local! {
    static TABLES: RefCell<TableCache> = RefCell::new(TableCache::default());
    /// Layouts computed on this thread (tests count them).
    static LAYOUTS: Cell<usize> = const { Cell::new(0) };
}

/// The slot of row `id`'s table that holds column `x` of the row's grid, as (first column,
/// width), from the layout the row was last drawn with: what a double click on a cell selects.
pub fn table_slot_at(id: &str, x: u16) -> Option<(u16, u16)> {
    TABLES.with(|c| {
        let c = c.borrow();
        let (lay, _) = c.rows.get(id)?;
        // a card's lines hold several cells each, with no slot of their own: the caller
        // falls back to the word under the pointer
        if lay.cards.is_some() {
            return None;
        }
        lay.slots.iter().map(|s| (lay.ind + s.x, s.w)).find(|&(sx, sw)| x >= sx && x < sx + sw)
    })
}

/// The cells table `id`, or the table of row `id`, draws across in the row's grid, from column 0
/// to its last column's end (the open mark's cells included), from the layout it was last drawn
/// with: where a note that belongs to the table goes after it. `None` when its rows draw as
/// cards, which take the whole width, or when it was not drawn.
pub fn table_drawn_w(id: &str) -> Option<u16> {
    TABLES.with(|c| {
        let c = c.borrow();
        let lay = c.tables.get(id).or_else(|| c.rows.get(id).map(|(l, _)| l))?;
        if lay.cards.is_some() {
            return None;
        }
        let end = lay.slots.iter().map(|s| s.x.saturating_add(s.w)).max()?;
        Some(lay.ind.saturating_add(end).saturating_add(if lay.mark { MARK_W } else { 0 }))
    })
}

/// Run `f` on the table cache, rebuilt first if the doc, the width or the theme changed.
fn with_tables<R>(cx: &Ctx, w: u16, f: impl FnOnce(&TableCache) -> R) -> R {
    // a table bound to a dataset gets new rows without a new revision (data.rs `expand`)
    let key = (cx.doc as *const Doc as usize, cx.doc.id.clone(), cx.doc.rev, w, theme::generation(), crate::data::current().gen, cx.sorts.clone());
    TABLES.with(|c| {
        let mut c = c.borrow_mut();
        if c.key.as_ref() != Some(&key) {
            // another revision (or another doc): what was laid out is now the past
            if c.key.as_ref().map(|k| (&k.1, k.2, k.5)) != Some((&key.1, key.2, key.5)) {
                c.old_tables = std::mem::take(&mut c.tables);
                c.old_rows = std::mem::take(&mut c.rows);
            }
            c.tables.clear();
            c.rows.clear();
            let th = theme::current();
            crate::doc::walk(&cx.doc.blocks, &mut |b, _, depth| {
                if b.kind == "table" {
                    let lay = Rc::new(table_layout_of(b, depth, w, &th, cx.sorts));
                    // a row's stripe goes by its place on screen, not in the board
                    match table_order(b, cx.sorts) {
                        Some(order) => {
                            order.iter().enumerate().for_each(|(place, &i)| drop(c.rows.insert(b.children[i].id.clone(), (lay.clone(), place))))
                        }
                        None => b.children.iter().enumerate().for_each(|(i, r)| drop(c.rows.insert(r.id.clone(), (lay.clone(), i)))),
                    }
                    c.tables.insert(b.id.clone(), lay);
                }
            });
            c.key = Some(key);
        }
        f(&c)
    })
}

/// A table's own two rows: the column titles, dim and bold, over a thin rule. Its rows are its
/// children (`tr`), each drawn by `draw_tr` in the columns laid out here.
fn draw_table(cx: &Ctx, b: &Block, w: u16, depth: usize) -> Drawn {
    let g0 = cx.p.bg0;
    let th = theme::current();
    if let Some(Err(why)) = b.opt("rows").map(|name| crate::data::current().get(name).map(|_| ())) {
        return note_line(cx, &why, w, indent(depth));
    }
    let lay = with_tables(cx, w, |c| c.tables.get(&b.id).or_else(|| c.old_tables.get(&b.id)).cloned())
        // a table that isn't in the doc (a ghost from before this pane opened) lays itself out
        .unwrap_or_else(|| Rc::new(table_layout_of(b, depth, w, &th, cx.sorts)));
    let empty = b.opt("empty").filter(|_| b.children.is_empty());
    let mut g = Grid::new(w, 2 + empty.is_some() as u16);
    let a = g.area();
    let mut pen = Pen::new(&mut g, a, g0, a);
    let used = match &lay.cards {
        // cards carry no column titles: the rule alone, as wide as the cards, and on it the
        // column the cards are sorted by, since no title is there to carry the arrow
        Some(c) => {
            let by = lay
                .sort
                .map(|(i, d)| format!("{} {}", if lay.cols[i].title.is_empty() { &lay.keys[i] } else { &lay.cols[i].title }, d.arrow()))
                .unwrap_or_default();
            widgets::rule(&mut pen, lay.ind, 0, c.w, &by, &th);
            1
        }
        None => widgets::table_header(&mut pen, lay.ind, 0, &lay.cols, &lay.slots, &th),
    };
    // a title is the button that sorts by its column
    let mut buttons = Vec::new();
    if cx.mouse && lay.cards.is_none() && used == 2 {
        let sortable = sortable_columns(b);
        buttons.extend(
            lay.slots
                .iter()
                .filter(|s| sortable.contains(&lay.keys[s.col]))
                .map(|s| (lay.ind + s.x, 0, s.w, format!("mg:sort/{}/{}", b.id, lay.keys[s.col]))),
        );
    }
    let mut rows = used;
    if let Some(e) = empty {
        pen.put(lay.ind, used, &truncate(e, w.saturating_sub(lay.ind + 1) as usize), Style::fg(cx.p.grey1));
        rows += 1;
    }
    if rows < a.h {
        g = reframe(&g, rows, 0, g0);
    }
    // in a note, a table stands a row clear of the paragraph above it
    let (par, prev) = family(cx, b);
    let top = prose_gap(par, prev, b).unwrap_or(0);
    if top > 0 {
        g = reframe(&g, rows, top, g0);
        buttons.iter_mut().for_each(|bt| bt.1 += top);
    }
    Drawn { grid: Some(g), lead: top, buttons, ..Default::default() }
}

/// A table's totals row, the item after its last row: a thin rule and the totals in bold, each
/// under its column (`widgets::table_footer`). No stripe, no focus, no sort: it is not a row.
/// Under cards it is the rule and one card of the totals, so a sum keeps the place and the
/// title its column's cells have in every card above. Nothing at all when no total came to
/// anything.
pub fn draw_table_foot(cx: &Ctx, t: &Block, w: u16, depth: usize) -> Drawn {
    let p = cx.p;
    let g0 = p.bg0;
    let th = theme::current();
    let lay = with_tables(cx, w, |c| c.tables.get(&t.id).or_else(|| c.old_tables.get(&t.id)).cloned())
        .unwrap_or_else(|| Rc::new(table_layout_of(t, depth, w, &th, cx.sorts)));
    if lay.totals.iter().all(|t| *t == Total::None) {
        return Drawn::default();
    }
    let cells: Vec<Vec<Piece>> = (0..lay.cols.len())
        .map(|i| match &lay.totals[i] {
            Total::None => Vec::new(),
            Total::Diff(a, d) => widgets::diff_pieces(&th, *a, *d, lay.pad[i].0 as usize, lay.pad[i].1 as usize),
            Total::Text(s) if lay.pad[i].1 > 0 || lay.kinds[i] == ColKind::Num => {
                vec![(widgets::number_padded(s, lay.pad[i].1 as usize), Style::fg(p.fg))]
            }
            Total::Text(s) if lay.kinds[i] == ColKind::Text => {
                markup(s).into_iter().map(|(s, sp)| (s, span_style(p, sp, p.fg, Some(th.emphasis)))).collect()
            }
            Total::Text(s) => vec![(s.clone(), Style::fg(p.fg))],
        })
        .collect();
    let Some(card) = &lay.cards else {
        let mut g = Grid::new(w, 2);
        let a = g.area();
        widgets::table_footer(&mut Pen::new(&mut g, a, g0, a), lay.ind, 0, &lay.cols, &lay.slots, &cells, &th);
        return Drawn { grid: Some(g), ..Default::default() };
    };
    let bold: Vec<Vec<Piece>> = cells.into_iter().map(|ps| ps.into_iter().map(|(s, st)| (s, st.bold())).collect()).collect();
    // a card line whose columns have no total is left out: the totals card is as short as
    // what it says (a blank line between its title and its sums, in a Zellij shot at 44
    // columns, 2026-12-16)
    let lines: Vec<Vec<Piece>> =
        widgets::table_card(&th, &lay.cols, card, &bold, true).into_iter().filter(|l| l.iter().any(|(s, _)| !s.trim().is_empty())).collect();
    let rows = lines.len().clamp(1, 40) as u16;
    let mut g = Grid::new(w, rows + 1);
    let a = g.area();
    let mut pen = Pen::new(&mut g, a, g0, a);
    widgets::rule(&mut pen, lay.ind, 0, card.w, "", &th);
    for (y, l) in lines.iter().enumerate().take(rows as usize) {
        widgets::put_pieces(&mut pen, lay.ind, y as u16 + 1, l);
    }
    Drawn { grid: Some(g), ..Default::default() }
}

/// One table row: each cell in its column's slot, cut with `…` (a table is the one place text
/// doesn't wrap, until the row has the focus: `in_full`). Alternate rows take the theme's stripe when the table is zebra. A row with a
/// `target` opens it on click.
fn draw_tr(cx: &Ctx, b: &Block, w: u16) -> Drawn {
    let p = cx.p;
    let g0 = p.bg0;
    let cells = b.f.get("cells");
    let Some((lay, idx)) = with_tables(cx, w, |c| c.rows.get(&b.id).or_else(|| c.old_rows.get(&b.id)).cloned()) else {
        // a row with no table to ask (it never had one in this pane): its cells, plainly
        let mut g = Grid::new(w, 1);
        let a = g.area();
        let line: Vec<String> =
            cells.and_then(|c| c.as_object()).map(|o| o.values().map(|v| cell_text(Some(v))).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
        Pen::new(&mut g, a, g0, a).put(3, 0, &truncate(&line.join("  "), w.saturating_sub(4) as usize), Style::fg(p.grey1));
        return Drawn { grid: Some(g), ..Default::default() };
    };
    let th = theme::current();
    // focused: a text cell too long for its column wraps inside it and the row grows; the other
    // columns stay on the first line
    let full = in_full(cx, b);
    let mut tick = None;
    if let Some(card) = &lay.cards {
        // every column's cell, whole; a path is cut by its own rule to the room it will have
        let cells: Vec<Vec<Piece>> = (0..lay.cols.len())
            .map(|i| {
                let room = match (lay.kinds[i], card.parts.get(i)) {
                    (ColKind::Path, _) if full => u16::MAX,
                    (ColKind::Path, Some(widgets::CardPart::Title)) => card.title_room,
                    (ColKind::Path, Some(widgets::CardPart::Body)) => card.body_room,
                    _ => lay.cols[i].natural,
                };
                let cell = cells.and_then(|c| c.get(&lay.keys[i]));
                dressed_pieces(p, lay.kinds[i], &lay.dress[i], cell).unwrap_or_else(|| cell_pieces(cx, &th, &lay, i, cell, room, &mut tick))
            })
            .collect();
        let lines = widgets::table_card(&th, &lay.cols, card, &cells, full);
        let rows = lines.len().clamp(1, 40) as u16;
        let mut g = Grid::new(w, rows);
        let a = g.area();
        let mut pen = Pen::new(&mut g, a, g0, a);
        // one stripe for the whole card
        let mut row = pen.on(if lay.zebra && idx % 2 == 1 { th.zebra_ground } else { g0 });
        row.fill(Rect::new(lay.ind, 0, card.w + if lay.mark { MARK_W } else { 0 }, rows));
        for (y, l) in lines.iter().enumerate().take(rows as usize) {
            widgets::put_pieces(&mut row, lay.ind, y as u16, l);
        }
        let mut buttons = Vec::new();
        if cx.mouse && b.opt("target").is_some() {
            // the open mark, at the right end of the card's first line
            let mx = lay.ind + card.w + 1;
            row.put(mx, 0, "›", Style::fg(p.grey1));
            buttons.push((mx - 1, 0, 3, format!("mg:openmark/{}", b.id)));
            buttons.extend((0..rows).map(|r| (lay.ind, r, w.saturating_sub(lay.ind + 1), short("open", &b.id, None))));
        }
        return Drawn { grid: Some(g), tick, buttons, ..Default::default() };
    }
    let mut lines: Vec<Vec<Vec<Piece>>> = lay
        .slots
        .iter()
        .map(|slot| {
            let kind = lay.kinds[slot.col];
            if kind == ColKind::Graph {
                return vec![graph_pieces(cx, lay.graph.get(&b.id), slot.w, false)];
            }
            let cell = cells.and_then(|c| c.get(&lay.keys[slot.col]));
            // a focused path is whole: every directory, wrapped in its column
            let room = if full && kind == ColKind::Path { u16::MAX } else { slot.w };
            let ps = cell_pieces(cx, &th, &lay, slot.col, cell, room, &mut tick);
            // only a cell whose slot is on the grid: text past the edge would grow the row unseen
            let seen = lay.ind as u32 + slot.x as u32 + slot.w as u32 <= w as u32;
            // the focused row shows all of its text; a column that wraps, the lines it allows
            let lines = if full { 40 } else { lay.cols[slot.col].lines.max(1) as usize };
            if lines > 1 && seen && matches!(kind, ColKind::Text | ColKind::Path) && widgets::pieces_width(&ps) > slot.w as usize {
                widgets::wrap_pieces(&ps, slot.w.max(1) as usize, lines)
            } else {
                vec![ps]
            }
        })
        .collect();
    let rows = lines.iter().map(|l| l.len()).max().unwrap_or(1).clamp(1, 40) as u16;
    // a row taller than one line: its lanes carry on down every line of it
    for (slot, cell) in lay.slots.iter().zip(lines.iter_mut()).filter(|(s, _)| lay.kinds[s.col] == ColKind::Graph) {
        cell.resize_with(rows as usize, || graph_pieces(cx, lay.graph.get(&b.id), slot.w, true));
    }
    let mut g = Grid::new(w, rows);
    let a = g.area();
    let mut pen = Pen::new(&mut g, a, g0, a);
    let ground = if lay.zebra && idx % 2 == 1 { th.zebra_ground } else { g0 };
    let mut row = pen.on(ground);
    if ground != g0 {
        row.fill(Rect::new(lay.ind, 0, widgets::table_width(&lay.slots) + if lay.mark { MARK_W } else { 0 }, rows));
    }
    for (slot, cell) in lay.slots.iter().zip(lines) {
        // a pill or a bar: drawn whole on the row's ground, on the row's first line
        let (kind, dress, value) = (lay.kinds[slot.col], &lay.dress[slot.col], cells.and_then(|c| c.get(&lay.keys[slot.col])));
        if let Some((word, own)) = cell_pill(kind, value) {
            let color = pill_color(p, dress, &word, own);
            let look = vellum::parts::Pill { fill: color.mix(ground, PILL_SOFT), ink: color };
            // a pill column too narrow for its widest pill is a column of bare words, every row
            let short = kind == ColKind::Pill && slot.w < lay.cols[slot.col].natural;
            widgets::table_pill(
                &mut row,
                lay.ind,
                0,
                *slot,
                lay.cols[slot.col].align,
                &widgets::PillCell { text: &word, mark: "", look, accent: color, short },
            );
            continue;
        }
        if let Some((frac, label, own)) = cell_bar(kind, value) {
            let color = bar_color(p, dress, own);
            let bar = widgets::BarCell {
                frac,
                label: &label,
                label_w: dress.label_w,
                fill: vellum::parts::Ramp { from: color, to: color },
                track: p.bg4,
                ink: p.fg,
            };
            widgets::table_bar(&mut row, lay.ind, 0, *slot, &bar);
            continue;
        }
        for (i, ps) in cell.into_iter().take(rows as usize).enumerate() {
            let (align, pw) = (lay.cols[slot.col].align, widgets::pieces_width(&ps).min(slot.w as usize) as u16);
            widgets::table_cell(&mut row, lay.ind, i as u16, *slot, align, ps);
            // the cell after a strip's last mark: not blank, so the newest run is drawn the
            // size of the others (widgets::SYMBOL_SPACE). After the cell, which owns its slot
            // and would blank a guard that falls inside it
            if lay.kinds[slot.col] == ColKind::Runs && pw > 0 {
                let end = lay.ind
                    + slot.x
                    + match align {
                        Align::Left => pw,
                        Align::Right => slot.w,
                        Align::Center => (slot.w - pw) / 2 + pw,
                    };
                widgets::symbol_guard(&mut row, end, i as u16);
            }
        }
    }
    let mut buttons = Vec::new();
    if cx.mouse && b.opt("target").is_some() {
        // the open mark: one click on it opens the row's target, since a double click on a row
        // selects and copies. It sits one cell after the table's last column, in the cells the
        // layout kept for it (`TableLayout::mark`), on the row's stripe; it comes first, so it
        // wins over the row's own button under it
        let mx = lay.ind + widgets::table_width(&lay.slots) + 1;
        if mx < w {
            row.put(mx, 0, "›", Style::fg(p.grey1));
            buttons.push((mx - 1, 0, 3, format!("mg:openmark/{}", b.id)));
        }
        buttons.extend((0..rows).map(|r| (lay.ind, r, w.saturating_sub(lay.ind + 1), short("open", &b.id, None))));
    }
    Drawn { grid: Some(g), tick, buttons, ..Default::default() }
}

/// A run strip on its own line: the label at the left, the strip against the right edge (so a
/// stack of strips lines up on the newest run), and, when asked, the failure count after it: dim,
/// red when the newest run failed.
fn draw_runs(cx: &Ctx, b: &Block, w: u16, ind: u16) -> Drawn {
    /// The summary's slot: "20/20 failed". Fixed, so strips above and below end in one column.
    const SUMMARY_W: u16 = 12;
    let p = cx.p;
    let g0 = p.bg0;
    let th = theme::current();
    let vals = match b.opt("data") {
        None => outcomes(b.f.get("values")),
        Some(name) => {
            let snap = crate::data::current();
            let set = match snap.get(name) {
                Ok(s) => s,
                Err(why) => return note_line(cx, &why, w, ind),
            };
            let n = b.num("last").filter(|n| *n >= 1.0).map(|n| n as usize).unwrap_or(w as usize);
            let field = b.opt("y").unwrap_or("outcome");
            set.records[set.records.len().saturating_sub(n)..]
                .iter()
                .map(|r| Outcome::parse(r.get(field).and_then(|v| v.as_str())).unwrap_or(Outcome::None))
                .collect()
        }
    };
    let edge = w.saturating_sub(1);
    let end = if b.flag("summary") { edge.saturating_sub(SUMMARY_W + 2) } else { edge };
    // the label keeps up to half the line; the strip takes the rest, newest runs first
    let label = truncate(b.s("label"), (end.saturating_sub(ind) / 2) as usize);
    let mut g = Grid::new(w, 1);
    let a = g.area();
    let mut pen = Pen::new(&mut g, a, g0, a);
    let lx = pen.put(ind, 0, &label, Style::fg(p.fg));
    let room = end.saturating_sub(lx + if label.is_empty() { 0 } else { 2 });
    let ps = widgets::run_pieces(&th, &vals, room);
    widgets::put_pieces(&mut pen, end.saturating_sub(widgets::pieces_width(&ps) as u16), 0, &ps);
    if !ps.is_empty() {
        // the cell after the newest run: not blank (widgets::SYMBOL_SPACE)
        widgets::symbol_guard(&mut pen, end, 0);
    }
    if let Some((text, newest_failed)) = widgets::run_summary(&vals).filter(|_| b.flag("summary")) {
        right(&mut pen, 0, &text, Style::fg(if newest_failed { p.red } else { p.grey1 }), w);
    }
    Drawn { grid: Some(g), ..Default::default() }
}

/// The health line of a block of kind `feed`, which stores written before the feed runner was
/// removed may still hold: what it is.
fn draw_feed(cx: &Ctx, b: &Block, w: u16, ind: u16) -> Drawn {
    let p = cx.p;
    let g0 = p.bg0;
    let mut g = Grid::new(w, 1);
    let a = g.area();
    let mut pen = Pen::new(&mut g, a, g0, a);
    let x = pen.put(ind + TX, 0, "feed", Style::fg(p.grey1));
    pen.put(x + 1, 0, &truncate(b.s("name"), 16), Style::fg(p.grey1));
    Drawn { grid: Some(g), ..Default::default() }
}

thread_local! {
    /// Each image fitted to the pixel size of a slot it was drawn in, by the source's content
    /// id and that size: a frame that draws the same slot again shares the pixels (the run
    /// loop's picture layer then sends nothing), and an edited PNG gets a fresh fit. Two blocks
    /// showing the same image share the fitted pixels too; on the terminal they are still two
    /// pictures, each under its block's id (`image::Layer`). Emptied when it passes `FITS`, so
    /// a pane resized many times does not keep every size it went through.
    static FITTED: RefCell<HashMap<(u32, u32, u32), Rc<Image>>> = RefCell::new(HashMap::new());
}

/// How many fitted images `FITTED` keeps before it starts again.
const FITS: usize = 32;

/// An image block: its alt line, then the PNG in a slot the pane's width (or `cols`) wide and at
/// most `rows` tall. On a terminal that shows kitty graphics the slot's cells stay blank on the
/// ground and the picture goes back with the block (`Drawn::picture`), for the run loop to keep
/// on the terminal under the block's id, cut where the view cuts it; elsewhere the slot is half
/// blocks with a tag saying so.
fn draw_image(cx: &Ctx, b: &Block, w: u16, ind: u16) -> Drawn {
    let p = cx.p;
    // a picture can't be tinted afterwards as cells are, so the focused image is drawn on the
    // ground the scene's focus highlight gives its rows (as a plot is)
    let g0 = if cx.kitty && cx.focused == Some(b.id.as_str()) { p.bg1 } else { p.bg0 };
    let img = cx.images.get(&b.id).and_then(|i| i.as_ref());
    let alt = if b.s("alt").is_empty() { b.s("path") } else { b.s("alt") };
    let Some(img) = img else {
        let mut g = Grid::new(w, 1);
        let a = g.area();
        let mut pen = Pen::new(&mut g, a, g0, a);
        pen.put(ind, 0, icon::WARN, Style::fg(p.red));
        pen.put(ind + TX, 0, &truncate(&format!("image missing: {}", b.s("path")), w.saturating_sub(ind + TX + 1) as usize), Style::fg(p.red));
        return Drawn { grid: Some(g), ..Default::default() };
    };
    let maxc = w.saturating_sub(ind + 1);
    let cols = b.num("cols").map(|c| (c as u16).min(maxc)).unwrap_or(maxc);
    let mut rows = img.rows_for(cols, cx.cell.0, cx.cell.1);
    let maxr = b.num("rows").map(|r| r as u16).unwrap_or(18);
    let cols = if rows > maxr {
        rows = maxr;
        // keep the aspect: narrow the slot to the rows we allow
        ((maxr as f32 * cx.cell.1 as f32 * img.w as f32 / img.h.max(1) as f32) / cx.cell.0 as f32).round().max(1.0) as u16
    } else {
        cols
    };
    let mut g = Grid::new(w, rows + 1);
    let a = g.area();
    let mut pen = Pen::new(&mut g, a, g0, a);
    pen.put(ind, 0, icon::IMAGE, Style::fg(p.blue));
    let x = pen.put(ind + TX, 0, &truncate(alt, w.saturating_sub(ind + 20) as usize), Style::fg(p.grey2));
    let slot = Rect::new(ind, 1, cols, rows);
    if !cx.kitty {
        vellum::image::halfblocks(pen.g, img, slot, g0, a);
        vellum::image::fallback_tag(&mut pen, x + 2, 0, p.grey1);
        return Drawn { grid: Some(g), ..Default::default() };
    }
    // sent at the slot's pixel size
    let (pw, ph) = (cols as u32 * cx.cell.0 as u32, rows as u32 * cx.cell.1 as u32);
    let image = FITTED.with(|f| {
        let mut f = f.borrow_mut();
        if f.len() >= FITS && !f.contains_key(&(img.id, pw, ph)) {
            f.clear();
        }
        f.entry((img.id, pw, ph)).or_insert_with(|| Rc::new(img.fit(pw, ph))).clone()
    });
    let picture = vellum::image::Picture { image, rect: slot, clip: a, ground: g0 };
    Drawn { grid: Some(g), picture: Some(picture), ..Default::default() }
}

pub trait ItalicIf {
    fn italic_if(self, b: bool) -> Self;
}
impl ItalicIf for Style {
    fn italic_if(self, b: bool) -> Style {
        if b {
            self.italic()
        } else {
            self
        }
    }
}

#[cfg(test)]
mod cycle_tests {
    use super::{default_folded, todo_cycle};
    use crate::doc::Block;
    use crate::store::State;

    #[test]
    fn finished_sections_fold_themselves() {
        let sec = |kids: serde_json::Value| -> Block {
            serde_json::from_value(serde_json::json!({"type": "section", "id": "s", "children": kids})).unwrap()
        };
        let st = State::default();
        let done = sec(serde_json::json!([{"type": "todo", "id": "a", "status": "done"}, {"type": "todo", "id": "b", "status": "skipped"}]));
        assert!(default_folded(&st, &done));
        let live = sec(serde_json::json!([{"type": "todo", "id": "a", "status": "done"}, {"type": "todo", "id": "b"}]));
        assert!(!default_folded(&st, &live));
        let asking =
            sec(serde_json::json!([{"type": "todo", "id": "a", "status": "done"}, {"type": "question", "id": "q", "text": "?", "options": ["x"]}]));
        assert!(!default_folded(&st, &asking), "an open question keeps it open");
        assert!(!default_folded(&st, &sec(serde_json::json!([{"type": "text", "id": "t", "text": "notes"}]))), "no todos: not a thread");
    }

    #[test]
    fn circle_cycles_next_skip_clear_and_never_done() {
        assert_eq!(todo_cycle("todo", false), Some("next"));
        assert_eq!(todo_cycle("next", true), Some("skipped"));
        assert_eq!(todo_cycle("skipped", true), Some("clear"));
        // The author's own next or skip still cycles from where it stands
        assert_eq!(todo_cycle("next", false), Some("skipped"));
        assert_eq!(todo_cycle("skipped", false), Some("next"));
        // running and finished steps are the author's: no circle action
        assert_eq!(todo_cycle("doing", false), None);
        assert_eq!(todo_cycle("done", false), None);
        // an old mark of his (done, say) clears
        assert_eq!(todo_cycle("done", true), Some("clear"));
        for st in ["todo", "next", "skipped", "doing", "done", "blocked"] {
            for mine in [false, true] {
                assert_ne!(todo_cycle(st, mine), Some("done"));
            }
        }
    }
}

#[cfg(test)]
mod id_column_tests {
    #[test]
    fn step_ids_of_one_section_share_a_column() {
        let d = super::dash_tests::doc(
            1,
            serde_json::json!([{"type": "section", "id": "s", "title": "S", "children": [
            {"type": "todo", "id": "c9", "text": "ninth"}, {"type": "todo", "id": "c10", "text": "tenth"}]}]),
        );
        let (text, _) = super::dash_tests::render_at(&d, 40, false, 0.0);
        let col = |text: &str, w: &str| text.lines().find(|l| l.contains(w)).map(|l| l[..l.find(w).unwrap()].chars().count()).unwrap();
        assert_eq!(col(&text, "ninth"), col(&text, "tenth"), "{text}");
        let d = super::dash_tests::doc(
            1,
            serde_json::json!([
            {"type": "decided", "id": "dc1", "text": "first", "by": "you"}, {"type": "decided", "id": "dc12", "text": "twelfth", "by": "you"},
            {"type": "claim", "id": "A1", "text": "alpha"}, {"type": "claim", "id": "A10", "text": "kappa"}]),
        );
        let (text, _) = super::dash_tests::render_at(&d, 40, false, 0.0);
        assert_eq!(col(&text, "first"), col(&text, "twelfth"), "decided rows: {text}");
        assert_eq!(col(&text, "alpha"), col(&text, "kappa"), "claims: {text}");
    }
}

#[cfg(test)]
mod spark_tests {
    use super::{markup, Span};

    #[test]
    fn a_sparkline_sits_in_a_line_of_text() {
        let m = markup("load ~[1 2 4 8] today");
        assert_eq!((m[0].0.as_str(), m[1].0.as_str(), m[2].0.as_str()), ("load ", "▁▂▄█", " today"));
        assert!(matches!(m[1].1, Span::Who(_)), "it carries its own color");
        assert_eq!(markup("~[3,3,3]")[0].0, "▄▄▄", "a flat series sits mid-height");
        assert_eq!(markup("~[1,-,8]")[0].0, "▁·█", "a gap is a dot");
        // not a sparkline: one value, words, an unknown color
        for t in ["~[5]", "~[a b]", "~[1 2|nocolor]", "~[1 2"] {
            assert_eq!(markup(t)[0].0, t, "{t} stays as typed");
        }
    }
}

#[cfg(test)]
mod numbered_tests {
    use super::numbered;

    #[test]
    fn a_counted_item_gives_up_its_number() {
        assert_eq!(numbered("1. first"), Some(("1.".into(), "first".into())));
        assert_eq!(numbered("12) twelfth"), Some(("12)".into(), "twelfth".into())));
        assert_eq!(numbered("**3. Lead**: rest"), Some(("3.".into(), "**Lead**: rest".into())));
        // a year, a version, a decimal and a bare number are text, not a count
        for t in ["2026. a year", "1.5 seconds", "3.x is old", "7.", "no number", "v1. no"] {
            assert_eq!(numbered(t), None, "{t}");
        }
    }
}

#[cfg(test)]
mod dash_tests {
    use super::*;
    use serde_json::json;
    use vellum::color::EVERFOREST;

    /// Draw every block of `doc` the way the scene stacks them (each at its depth, top to
    /// bottom), with the clock at `wall`. Returns the text and each block's `Drawn` by id.
    pub(super) fn render_at(doc: &Doc, w: u16, mouse: bool, wall: f64) -> (String, HashMap<String, Drawn>) {
        render_with(doc, w, mouse, wall, None)
    }

    /// `render_at` with the focus on the block `focused`: that block draws in full.
    pub(super) fn render_with(doc: &Doc, w: u16, mouse: bool, wall: f64, focused: Option<&str>) -> (String, HashMap<String, Drawn>) {
        let state = State::default();
        let (flash, progress, images, pulse) = (HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
        let cx = Ctx {
            doc,
            state: &state,
            p: &EVERFOREST,
            now: 0.0,
            wall,
            m: Motion { on: false, slow: 1.0 },
            delivered: 0,
            flash: &flash,
            progress: &progress,
            kitty: false,
            cell: (10, 20),
            plots: Default::default(),
            images: &images,
            focused,
            pulse: &pulse,
            pulse_period: 2.4,
            pulse_breaths: 0.0,
            mouse,
            flog: false,
            cut: false,
            entry: None,
            linked: true,
            route: "",
            stuck: false,
            consumer: "Otto",
            sorts: &NO_SORTS,
        };
        let (mut text, mut drawn, mut first) = (String::new(), HashMap::new(), true);
        crate::doc::walk(&doc.blocks, &mut |b, _, depth| {
            let d = draw(&cx, b, w, depth, first);
            first = false;
            for l in d.grid.as_ref().unwrap().to_text().lines() {
                text.push_str(l.trim_end());
                text.push('\n');
            }
            drawn.insert(b.id.clone(), d);
        });
        (text, drawn)
    }

    fn render(doc: &Doc, w: u16) -> String {
        render_at(doc, w, false, 0.0).0
    }

    /// An open section's header carries no count: its rows are right under it, and a number the
    /// reader can see by looking is noise ("Now 3", 2026-12-21). Folded, the header says what
    /// is hidden: its `summary`, else how many blocks.
    #[test]
    fn a_section_header_counts_its_blocks_only_while_folded() {
        let kids = json!([{"type": "text", "id": "a", "text": "x"}, {"type": "text", "id": "b", "text": "y"}]);
        let row = |extra: serde_json::Value, folded: bool| {
            let mut sec = json!({"type": "section", "id": "s", "title": "Now", "note": "today", "children": kids.clone()});
            sec.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let mut d = doc(1, json!([sec]));
            d.blocks[0].f.insert("_folded".into(), folded.into());
            let (_, drawn) = render_at(&d, 44, true, 0.0);
            let g = drawn["s"].grid.clone().unwrap();
            g.to_text().lines().nth(drawn["s"].lead as usize).unwrap().trim_end().to_string()
        };
        let (down, right) = (icon::DOWN, icon::RIGHT);
        let open = row(json!({}), false);
        assert!(open.starts_with(&format!(" {down} Now  ")) && open.ends_with("today"), "open: the title and the note, no count: {open:?}");
        let folded = row(json!({}), true);
        assert!(folded.starts_with(&format!(" {right} Now 2 ")), "folded: the count says what is hidden: {folded:?}");
        let said = row(json!({"summary": "both fine"}), true);
        assert!(said.starts_with(&format!(" {right} Now  ")) && said.ends_with("both fine"), "folded with a summary: the summary says it: {said:?}");
        let off = row(json!({"count": false}), true);
        assert!(off.starts_with(&format!(" {right} Now  ")), "count: false still drops it: {off:?}");
    }

    /// A plain section's header stays inside its row, the last cell left free as every row
    /// leaves it: a folded header's count that does not fit after the title is left out rather
    /// than cut at the edge, and a title longer than the row ends in an ellipsis. Seen on the
    /// `pr-review` pattern at 44 columns (2026-12-18), where "2  Budget is checked after the
    /// sleep" drew its count half under the scrollbar.
    #[test]
    fn a_section_header_keeps_its_count_whole_or_leaves_it_out() {
        let kids = json!([{"type": "text", "id": "a", "text": "x"}, {"type": "text", "id": "b", "text": "y"}]);
        let row = |title: &str, w: u16| {
            let mut d = doc(1, json!([{"type": "section", "id": "s", "title": title, "children": kids.clone()}]));
            d.blocks[0].f.insert("_folded".into(), true.into());
            let (_, drawn) = render_at(&d, w, true, 0.0);
            let g = drawn["s"].grid.clone().unwrap();
            let y = drawn["s"].lead;
            let syms: Vec<String> = (0..g.w).map(|x| g.get(x, y).unwrap().sym.as_str(&mut [0; 4]).to_string()).collect();
            let painted = (0..g.w).filter(|&x| syms[x as usize] != " " || g.get(x, y).unwrap().style.bg.is_some_and(|b| b != EVERFOREST.bg0)).max();
            (syms.concat(), painted, g.w)
        };
        // the title and its count fit: both drawn
        let (t, _, _) = row("Short title", 44);
        assert!(t.contains("Short title 2"), "{t:?}");
        // at every width round the title's: the count whole or gone, the last cell free
        for title in ["2  Budget is checked after the sleep", "1  Backoff overflows after 32 attempts"] {
            for w in 40..=46 {
                let (t, painted, w) = row(title, w);
                assert!(t.contains(title) || t.contains('…'), "the title whole or cut with an ellipsis: {t:?}");
                assert!(painted.is_some_and(|x| x < w - 1), "the last cell free at {w}: {t:?} {painted:?}");
            }
        }
        // a title longer than the row: cut with an ellipsis inside the row
        let long = "3  A finding title much longer than the forty four cells of a narrow pane";
        let (t, painted, w) = row(long, 44);
        assert!(t.trim_end().ends_with('…'), "cut with an ellipsis: {t:?}");
        assert!(painted.is_some_and(|x| x < w - 1), "inside the row: {t:?} {painted:?}");
    }

    pub(super) fn doc(rev: u64, blocks: serde_json::Value) -> Doc {
        let d: Doc = serde_json::from_value(json!({"id": "dash", "rev": rev, "blocks": blocks})).unwrap();
        d.blocks.iter().for_each(|b| crate::doc::check_block(b).unwrap());
        d
    }

    fn reviews(rev: u64, extra: serde_json::Value) -> Doc {
        let mut table = json!({"type": "table", "id": "prs", "columns": [
            {"key": "pr", "title": "PR", "kind": "id"},
            {"key": "by", "title": "Author", "kind": "who", "optional": true},
            {"key": "title", "title": "Title"},
            {"key": "ci", "title": "CI", "kind": "runs", "optional": true},
            {"key": "n", "title": "+/-", "kind": "num"}],
            "children": [
            {"type": "tr", "id": "pr1", "cells": {"pr": "#412", "by": "ada", "title": "Cache the **layout** per table", "ci": ["ok", "ok", "fail", "ok"], "n": 120}, "target": "https://example.com/412"},
            {"type": "tr", "id": "pr2", "cells": {"pr": "#7", "by": "grace", "title": "Fix it", "ci": ["ok", "running"], "n": 8}},
            {"type": "tr", "id": "pr3", "cells": {"pr": "#1024", "by": "ada", "title": "A much longer title that will need cutting somewhere", "n": 1500}}]});
        for (k, v) in extra.as_object().unwrap() {
            table[k] = v.clone();
        }
        doc(rev, json!([table]))
    }

    #[test]
    fn a_table_has_a_header_and_columns_at_their_natural_widths() {
        let d = reviews(1, json!({}));
        let text = render(&d, 100);
        let th = theme::current();
        let (ada, grace) = (th.badge("ada").glyph, th.badge("grace").glyph);
        let want = format!(
            " PR    Author  Title                                                  CI  +/-\n ────────────────────────────────────────────────────────────────────────────\n #412  {ada} ada   Cache the layout per table                           ▪▪✗▪  120\n #7    {grace} grace Fix it                                                 ▪▪    8\n #1024 {ada} ada   A much longer title that will need cutting somewhere      1500\n"
        );
        assert_eq!(
            text.replace('\u{a0}', " "),
            want,
            "fixed columns at the widest of title and cells; the strip and the number, and their titles, read from the right"
        );
        // a badge's symbol and a strip's last mark are followed by a no-break space, so the
        // terminal draws every one of them the same size
        assert!(text.contains(&format!("{ada}\u{a0}ada")) && text.contains("▪▪✗▪\u{a0} 120") && text.contains("▪▪\u{a0}   8"), "{text:?}");
        // the header is dim and bold; a name keeps one color wherever it appears; an id has its own
        let (_, dr) = render_at(&d, 100, false, 0.0);
        let head = dr["prs"].grid.as_ref().unwrap().get(1, 0).unwrap().style;
        assert_eq!((head.fg, head.bold), (Some(EVERFOREST.grey1), true));
        let fg = |id: &str, x: u16| dr[id].grid.as_ref().unwrap().get(x, 0).unwrap().style.fg;
        assert_eq!(fg("pr1", 7), Some(th.badge("ada").color));
        assert_eq!(fg("pr1", 7), fg("pr3", 9), "ada is ada in every row");
        assert_eq!(fg("pr1", 1), Some(th.id_color("#412")));
        assert!(dr["pr1"].grid.as_ref().unwrap().get(25, 0).unwrap().style.bold, "markup in a text cell: **layout**");
    }

    /// A table with a graph column and each row's id as its text; the drawn rows.
    fn stack(rows: &[(&str, serde_json::Value)], w: u16) -> Vec<String> {
        let children: Vec<serde_json::Value> =
            rows.iter().map(|(id, after)| json!({"type": "tr", "id": id, "after": after, "cells": {"t": id}})).collect();
        // a revision of its own per table: the layout cache goes by revision
        static REV: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(100);
        let d = doc(
            REV.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            json!([{"type": "table", "id": "st", "columns": [{"key": "g", "kind": "graph"}, {"key": "t"}], "children": children}]),
        );
        render(&d, w).lines().skip(1).map(String::from).collect()
    }

    #[test]
    fn a_graph_column_joins_each_row_to_the_rows_it_names() {
        // a linear stack, top first: each row names the row under it; a row with no link is hollow
        assert_eq!(stack(&[("c", json!("b")), ("b", json!(["a"])), ("a", json!(null)), ("x", json!(null))], 30), [" ● c", " ● b", " ● a", " ○ x"]);
        // a fork: two rows sit on b; an id that is not a row is ignored
        assert_eq!(
            stack(&[("d", json!("b")), ("c", json!("b")), ("b", json!(["a", "gone"])), ("a", json!([]))], 30),
            [" ●   d", " │ ● c", " ●─╯ b", " ●   a"]
        );
        // a merge: one row sits on two
        assert_eq!(stack(&[("m", json!(["x", "y"])), ("x", json!(null)), ("y", json!(null))], 30), [" ●─╮ m", " ● │ x", "   ● y"]);
        // the todo direction reads the same: a row names a row above it
        assert_eq!(stack(&[("a", json!(null)), ("b", json!("a")), ("c", json!("a"))], 30), [" ●─╮ a", " ● │ b", "   ● c"]);
        // no row names another: lone nodes, one cell wide
        assert_eq!(stack(&[("a", json!(null)), ("b", json!("gone"))], 30), [" ○ a", " ○ b"]);
        // the links are a row id or a list of them, and nothing else
        let bad = serde_json::from_value::<Block>(
            json!({"type": "table", "id": "t", "columns": [{"key": "g", "kind": "graph"}], "children": [{"type": "tr", "id": "r", "after": 3}]}),
        )
        .unwrap();
        assert!(crate::doc::check_block(&bad).unwrap_err().contains("row id"));
    }

    #[test]
    fn a_graph_column_keeps_to_eight_lanes() {
        // ten rows on one base: eight lanes show, and the text column still starts in one place
        let mut rows: Vec<(String, serde_json::Value)> = (0..10).map(|i| (format!("r{i}"), json!("base"))).collect();
        rows.push(("base".into(), json!(null)));
        let rows: Vec<(&str, serde_json::Value)> = rows.iter().map(|(id, a)| (id.as_str(), a.clone())).collect();
        let lines = stack(&rows, 60);
        assert!(lines.iter().all(|l| l.chars().nth(17).is_some_and(|c| c == 'r' || c == 'b')), "{lines:#?}");
    }

    /// A `path` column keeps the file name and the line at any width: the directories go from
    /// the left, and they go before an optional column does.
    #[test]
    fn a_path_column_keeps_the_file_name_and_line_when_it_is_cut() {
        let d = doc(
            1,
            json!([{"type": "table", "id": "hits", "columns": [
            {"key": "at", "title": "Where", "kind": "path"}, {"key": "code", "title": "Code"}, {"key": "note", "title": "Note", "optional": true}], "children": [
            {"type": "tr", "id": "h1", "cells": {"at": "crates/margin/src/util.rs:41", "code": "`SystemTime::now().duration_since(UNIX_EPOCH)`", "note": "the wall clock"}},
            {"type": "tr", "id": "h2", "cells": {"at": "tools/shot:88", "code": "`deadline = time.monotonic() + 10`", "note": "harness"}}]}]),
        );
        let wide = render(&d, 120);
        assert!(wide.contains("crates/margin/src/util.rs:41 "), "{wide}");
        let mid = render(&d, 60);
        assert!(
            mid.contains(" …/src/util.rs:41 ") && mid.contains("Note") && mid.contains("tools/shot:88"),
            "the directories go before the optional column:\n{mid}"
        );
        let narrow = render(&d, 36);
        assert!(narrow.contains("util.rs:41") && !narrow.contains("Note"), "{narrow}");
    }

    /// A column marked `wrap` shows its text over up to three lines in place; the others stay
    /// one line, and the focused row breaks a path after a `/`.
    #[test]
    fn a_wrap_column_takes_lines_and_a_focused_path_breaks_after_a_slash() {
        let d = doc(
            1,
            json!([{"type": "table", "id": "hits", "columns": [
            {"key": "at", "title": "Where", "kind": "path"}, {"key": "note", "title": "Note", "wrap": true}, {"key": "n", "title": "N", "kind": "num"}], "children": [
            {"type": "tr", "id": "h1", "cells": {"at": "crates/margin/src/util.rs:41", "n": 3,
                "note": "The wall clock every board age reads. Hand it in through the context and the gallery can hold a board as a golden, which it cannot today because the title shows an age."}},
            {"type": "tr", "id": "h2", "cells": {"at": "tools/shot:88", "note": "Harness.", "n": 12}}]}]),
        );
        let (text, dr) = render_at(&d, 60, false, 0.0);
        assert_eq!(dr["h1"].grid.as_ref().unwrap().h, 3, "three lines, then cut:\n{text}");
        assert_eq!(dr["h2"].grid.as_ref().unwrap().h, 1, "a short note is one line:\n{text}");
        assert!(text.lines().nth(4).unwrap().trim_end().ends_with('…'), "{text}");
        let stripe = |id: &str, y: u16| dr[id].grid.as_ref().unwrap().get(30, y).unwrap().style.bg;
        assert_eq!(
            (stripe("h1", 0), stripe("h1", 2), stripe("h2", 0)),
            (Some(EVERFOREST.bg0), Some(EVERFOREST.bg0), Some(EVERFOREST.bg1)),
            "a wrapped row is one stripe"
        );
        let (text, dr) = render_with(&d, 44, false, 0.0, Some("h1"));
        assert!(dr["h1"].grid.as_ref().unwrap().h > 3, "focused: all of it\n{text}");
        assert!(text.contains(" crates/margin/src/ ") || text.contains(" crates/margin/ "), "the path breaks after a slash:\n{text}");
        assert!(text.contains(" util.rs:41 ") || text.contains(" src/util.rs:41 "), "{text}");
    }

    /// A progress row counting a section's steps draws one thin segment a step, the done ones
    /// green and the rest faint, a blank between, then `2/8` and no percent; past 24 steps it
    /// is the bar with its percent. At any width it stays one row and never panics.
    #[test]
    fn counted_progress_is_a_segment_a_step_and_the_count() {
        let p = &EVERFOREST;
        let steps = |n: usize, done: usize| {
            let todos: Vec<serde_json::Value> = (0..n)
                .map(|i| json!({"type": "todo", "id": format!("t{i}"), "text": "x", "status": if i < done { "done" } else { "todo" }}))
                .collect();
            doc(
                1,
                json!([{"type": "section", "id": "s", "title": "Steps", "children": todos}, {"type": "progress", "id": "p", "of": "s", "label": "steps"}]),
            )
        };
        let (text, dr) = render_at(&steps(8, 2), 46, false, 0.0);
        let g = dr["p"].grid.as_ref().unwrap();
        let line: Vec<char> = g.to_text().lines().next().unwrap().chars().collect();
        let s: String = line.iter().collect();
        assert!(s.trim_end().ends_with("2/8") && !s.contains('%'), "{text}");
        let runs: Vec<(usize, usize)> = {
            let mut v = Vec::new();
            let mut x = 0;
            while x < line.len() {
                if line[x] == '━' {
                    let start = x;
                    while x < line.len() && line[x] == '━' {
                        x += 1;
                    }
                    v.push((start, x - start));
                } else {
                    x += 1;
                }
            }
            v
        };
        assert_eq!(runs.len(), 8, "a segment a step: {s:?}");
        assert!(runs.windows(2).all(|r| r[1].0 == r[0].0 + r[0].1 + 1 && r[1].1 == r[0].1), "equal segments a blank apart: {s:?}");
        let ink = |i: usize| g.get(runs[i].0 as u16, 0).unwrap().style.fg;
        assert_eq!((ink(0), ink(1), ink(2), ink(7)), (Some(p.green), Some(p.green), Some(p.bg3), Some(p.bg3)));
        let (text, dr) = render_at(&steps(30, 3), 46, false, 0.0);
        let l = dr["p"].grid.as_ref().unwrap().to_text();
        assert!(l.contains("3/30") && l.contains("10%") && !l.contains('━'), "past 24 steps, the bar:\n{text}");
        for w in 1..60 {
            let (_, dr) = render_at(&steps(8, 8), w, false, 0.0);
            assert_eq!(dr["p"].grid.as_ref().map_or(1, |g| g.h), 1, "width {w}");
        }
    }

    /// A folded section's count is a plain grey number one cell after its title, on the row's
    /// ground: no chip and no caps (a chip beside every header read as a second title).
    #[test]
    fn a_sections_count_is_a_plain_grey_number() {
        let d = doc(
            1,
            json!([{"type": "section", "id": "s", "title": "Steps", "children": [{"type": "todo", "id": "a", "text": "one"}, {"type": "todo", "id": "b", "text": "two"}]}]),
        );
        let mut d = d;
        d.blocks[0].f.insert("_folded".into(), true.into());
        let (_, dr) = render_at(&d, 44, false, 0.0);
        let g = dr["s"].grid.as_ref().unwrap();
        let line: Vec<char> = g.to_text().lines().next().unwrap().chars().collect();
        let x = line.iter().position(|c| *c == '2').expect("the count") as u16;
        assert_eq!(line[x as usize - 1], ' ', "{line:?}");
        assert_eq!(line[x as usize - 2], 's', "one cell after the title: {line:?}");
        assert!(!line.iter().any(|c| c.to_string() == vellum::parts::CAP_L || c.to_string() == vellum::parts::CAP_R), "{line:?}");
        let ground = g.get(0, 0).unwrap().style.bg;
        let st = g.get(x, 0).unwrap().style;
        assert_eq!((st.fg, st.bg), (Some(EVERFOREST.grey1), ground));
    }

    /// A row with a target shows its open mark at any width: the layout keeps its two cells, so
    /// a table that fills the pane cuts its text one cell sooner instead of losing the mark; a
    /// card ends its first line in it. The mark is on the row's stripe.
    #[test]
    fn the_open_mark_has_a_place_in_a_full_table_and_on_a_card() {
        let d = doc(
            1,
            json!([{"type": "table", "id": "t", "columns": [{"key": "pr", "title": "PR", "kind": "id"}, {"key": "title", "title": "Title"}, {"key": "note", "title": "Note"}], "children": [
            {"type": "tr", "id": "a", "target": "https://example.com/1", "cells": {"pr": "#1", "title": "A title long enough to fill any pane it is drawn in, and then some more", "note": "a note that is long as well, so both text columns want room"}},
            {"type": "tr", "id": "b", "target": "https://example.com/2", "cells": {"pr": "#2", "title": "Short", "note": "short"}}]}]),
        );
        for w in [100u16, 70, 50, 44, 40, 30] {
            let (text, dr) = render_at(&d, w, true, 0.0);
            for id in ["a", "b"] {
                let g = dr[id].grid.as_ref().unwrap();
                let first = g.to_text().lines().next().unwrap().trim_end().to_string();
                assert!(first.ends_with(" ›") && vellum::text::width(&first) < w as usize, "width {w}, row {id}: no open mark on {first:?}\n{text}");
                assert_eq!(dr[id].buttons[0].3, format!("mg:openmark/{id}"), "width {w}");
            }
            let g = dr["b"].grid.as_ref().unwrap();
            let mark = (0..g.w).rev().find(|&x| g.get(x, 0).unwrap().style.bg == Some(EVERFOREST.bg1)).unwrap();
            assert_eq!(g.to_text().lines().next().unwrap().chars().rev().find(|c| *c != ' '), Some('›'));
            assert!(mark >= 3, "width {w}: the stripe runs under the mark");
        }
        assert!(
            render_at(&d, 100, true, 0.0).0.contains("Title") && !render_at(&d, 44, true, 0.0).0.contains("Title"),
            "a table at 100, cards at 44"
        );
    }

    /// Numbers line up on the point, and a diff column on both of its counts. A JSON number with
    /// a fraction is printed to the longest fraction of the JSON numbers in its column (`0.5`
    /// under `0.97` is `0.50`): JSON cannot carry a trailing zero, so a script that computed
    /// 0.50 can only send 0.5, and the column's right edge came out ragged (a reviewer on the
    /// search board's scores, 2026-12-16). A whole number stays whole, and text (`3.5%`) is as
    /// written.
    #[test]
    fn numbers_line_up_on_the_point_and_diff_counts_in_two_columns() {
        let d = doc(
            1,
            json!([{"type": "table", "id": "t", "columns": [
            {"key": "n", "title": "Name"}, {"key": "s", "title": "Score", "kind": "num"}, {"key": "p", "title": "Share"}, {"key": "d", "title": "+/-", "kind": "diff"}], "children": [
            {"type": "tr", "id": "a", "cells": {"n": "one", "s": 0.97, "p": "12%", "d": [128, 41]}},
            {"type": "tr", "id": "b", "cells": {"n": "two", "s": 0.5, "p": "3.5%", "d": "+2 -5310"}},
            {"type": "tr", "id": "c", "cells": {"n": "three", "s": 12, "p": "100%", "d": [0, 0]}},
            {"type": "tr", "id": "e", "cells": {"n": "four"}}]}]),
        );
        let text = render(&d, 60);
        assert_eq!(
            text.lines().map(|l| l.trim_end()).collect::<Vec<_>>(),
            [
                " Name  Score  Share        +/-",
                " ─────────────────────────────",
                " one    0.97  12%   +128   -41",
                " two    0.50   3.5%   +2 -5310",
                " three 12    100%     +0    -0",
                " four",
            ],
            "{text}"
        );
    }

    /// A focused row grows only by the lines its own visible text wraps to. Found at 44
    /// columns: a 35-cell id pushed the text column past the pane's edge, and the focused row
    /// wrapped that unseen text into eleven blank rows.
    #[test]
    fn a_focused_row_beside_a_long_id_stays_a_few_lines() {
        let d = doc(
            1,
            json!([{"type": "table", "id": "t", "columns": [{"key": "g", "kind": "graph"}, {"key": "name", "title": "Module", "kind": "id"}, {"key": "what", "title": "Note"}], "children": [
            {"type": "tr", "id": "a", "cells": {"name": "store::registry::owner_prefix_index", "what": "a long name beside the lanes"}},
            {"type": "tr", "id": "b", "after": ["a"], "cells": {"name": "util", "what": "names itself and a row that is not here"}}]}]),
        );
        for w in [120, 60, 44, 30, 16, 8, 3] {
            let (text, dr) = render_with(&d, w, false, 0.0, Some("b"));
            let g = dr["b"].grid.as_ref().unwrap();
            let blank = g.to_text().lines().take(g.h as usize).filter(|l| l.trim().is_empty()).count()
                + (g.h as usize).saturating_sub(g.to_text().lines().count());
            assert_eq!(blank, 0, "width {w}: a focused row with blank lines:\n{text}");
            assert!(g.h <= 12, "width {w}: {} rows\n{text}", g.h);
        }
        let (text, dr) = render_with(&d, 44, false, 0.0, Some("b"));
        assert!(text.contains("Note") && dr["b"].grid.as_ref().unwrap().h <= 3, "at 44 the note is on screen and wraps to a line or two:\n{text}");
    }

    /// A table that would have to hide a column draws cards instead, which show every column
    /// (`CARDS_BEFORE_DROPPING`). `"cards": false` keeps the table and lets the optional columns
    /// go, rightmost first; `"cards": true` draws cards at any width.
    #[test]
    fn a_narrow_table_becomes_cards_before_it_hides_a_column() {
        let d = reviews(1, json!({}));
        // a grid 48 wide holds every column with the title at its 20 cells and the open mark's two
        let head = |d: &Doc, w| render(d, w).lines().next().unwrap().to_string();
        assert!(head(&d, 48).contains("Author") && head(&d, 48).contains("CI"), "{}", render(&d, 48));
        assert!(render(&d, 48).contains("A much longer title… "), "text is cut with an ellipsis, never wrapped:\n{}", render(&d, 48));
        // one fewer and CI would go: cards, with every column on them
        for w in [47, 42, 30] {
            let text = render(&d, w);
            assert!(!text.contains("Title") && text.contains("grace") && text.contains("▪▪✗▪") && text.contains("1500"), "width {w}:\n{text}");
            assert!(text.lines().count() > 5, "width {w}:\n{text}");
        }
        // asked not to: the table stays, and the optional columns go from the right
        let t = reviews(1, json!({"cards": false}));
        let text = render(&t, 47);
        assert!(head(&t, 47).contains("Author") && !head(&t, 47).contains("CI"), "the rightmost optional column goes first:\n{text}");
        assert!(text.contains("A much longer title tha… 1500"), "and the title takes the cells it freed:\n{text}");
        let text = render(&t, 42);
        assert!(
            !head(&t, 42).contains("Author") && !head(&t, 42).contains("CI") && head(&t, 42).contains("PR") && head(&t, 42).contains("+/-"),
            "{text}"
        );
        assert_eq!(text.lines().count(), 5, "one line per row");
        assert_eq!(render(&t, 30).lines().count(), 5, "and still a table where the kept columns are cut:\n{}", render(&t, 30));
        // asked for: cards at a width that holds the whole table
        let c = render(&reviews(1, json!({"cards": true})), 100);
        assert!(!c.contains("Title") && c.contains("grace") && c.contains("▪▪✗▪"), "cards carry no column titles: {c}");
        for w in 0..60 {
            render(&d, w);
            render(&t, w);
        }
    }

    /// A plot bound to a dataset draws the newest `last` records of the fields `y` names, one
    /// series a field, labeled by the field unless `series` renames it; bare numbers are one
    /// unnamed series; an `x` field labels the ends with ages.
    #[test]
    fn a_plot_bound_to_a_dataset_draws_the_last_n_of_the_named_fields() {
        let recs: Vec<serde_json::Value> = (0..10).map(|i| json!({"t": 1000 + i * 60, "rps": if i < 6 { 100 } else { [1, 8, 1, 8][i - 6] }, "errors": if i == 9 { 9 } else { 0 }, "host": "a"})).collect();
        crate::data::tests::install_sets(&[("requests", recs), ("bare", vec![json!(5), json!(1), json!(8), json!(1), json!(8)])]);
        let d = doc(
            1,
            json!([
            {"type": "plot", "id": "p", "kind": "spark", "data": "requests", "y": ["rps", "errors"], "last": 4},
            {"type": "plot", "id": "q", "kind": "spark", "data": "requests", "y": "rps", "last": 2, "series": [{"label": "req/s"}]},
            {"type": "plot", "id": "b", "kind": "spark", "data": "bare", "last": 4},
            {"type": "plot", "id": "all", "kind": "spark", "data": "requests", "last": 3},
            {"type": "plot", "id": "ln", "data": "requests", "y": ["rps"], "x": "t", "height": 4}]),
        );
        let (_, dr) = render_at(&d, 40, false, 1000.0 + 9.0 * 60.0 + 200.0);
        let text = |id: &str| dr[id].grid.as_ref().unwrap().to_text().lines().map(|l| l.trim_end().to_string()).collect::<Vec<_>>();
        // the last four: 1 8 1 8 (not the 100s before them), and errors 0 0 0 9
        let words = |id: &str| text(id).iter().map(|l| l.split_whitespace().map(String::from).collect::<Vec<_>>()).collect::<Vec<_>>();
        assert_eq!(words("p"), [["rps", "▁█▁█"], ["errors", "▁▁▁█"]]);
        assert_eq!(words("q"), [["req/s", "▁█"]], "the last two, under the label the series gives");
        assert_eq!(words("b"), [["▁█▁█"]], "bare numbers: one unnamed series");
        assert_eq!(text("all").len(), 3, "no y: every numeric field, the text one left out: {:?}", text("all"));
        let ln = text("ln").join("\n");
        assert!(
            ln.contains("-12m") && ln.contains("-3m") && !ln.contains("now"),
            "ages at the ends, and a provider that is minutes late is not `now`:\n{ln}"
        );
        assert!(dr["ln"].tick.is_some(), "the ages are redrawn as they change");
        let (_, dr) = render_at(&d, 40, false, 1000.0 + 9.0 * 60.0 + 5.0);
        assert!(dr["ln"].grid.as_ref().unwrap().to_text().contains("now"));
        // the default is the plot's width in cells: 6 cells wide, six records
        let d = doc(2, json!([{"type": "plot", "id": "w", "kind": "spark", "data": "requests", "y": "t"}]));
        let (t, _) = render_at(&d, 12, false, 0.0);
        assert_eq!(crate::data::plot_last(&d.blocks[0], 9), 9);
        let strip = t.split_whitespace().last().unwrap_or("");
        assert!(
            strip.starts_with('▁') && strip.ends_with('█') && strip.chars().count() <= 10,
            "the newest records, as many as the plot has cells: {t:?}"
        );
    }

    /// A component bound to a dataset that is not registered draws one dim line in its place,
    /// naming the command that registers it, and the rest of the board draws.
    #[test]
    fn a_missing_dataset_draws_a_hint_line_not_an_error() {
        crate::data::tests::install_sets(&[("empty", vec![])]);
        let d = doc(
            1,
            json!([
            {"type": "text", "id": "before", "text": "above"},
            {"type": "plot", "id": "p", "data": "requests", "y": ["rps"]},
            {"type": "table", "id": "t", "rows": "prs", "columns": [{"key": "title", "title": "Title"}]},
            {"type": "runs", "id": "r", "data": "nightly", "label": "nightly"},
            {"type": "plot", "id": "e", "data": "empty"},
            {"type": "text", "id": "after", "text": "below ~[@requests.rps] end"}]),
        );
        let lines: Vec<String> = render(&d, 70).lines().map(String::from).collect();
        assert_eq!(
            lines,
            [
                " above",
                " no dataset \"requests\" (margin data add requests)",
                " no dataset \"prs\" (margin data add prs)",
                " no dataset \"nightly\" (margin data add nightly)",
                " dataset \"empty\" has no records yet",
                " below no dataset \"requests\" end"
            ]
        );
        // a narrow pane wraps the line: nothing a person needs is cut
        let narrow = render(&doc(2, json!([{"type": "plot", "id": "p", "data": "requests"}])), 30);
        assert!(
            narrow.lines().count() >= 2
                && narrow.replace('\n', "").split_whitespace().collect::<Vec<_>>().join(" ").contains("(margin data add requests)"),
            "{narrow}"
        );
    }

    /// `~[@name]` in a line of text is the dataset's newest values as a sparkline: 12 cells unless
    /// it gives a width, a field when it names one, a color after `|`.
    #[test]
    fn an_inline_sparkline_reads_a_dataset() {
        let nums: Vec<serde_json::Value> = (0..30).map(|i| json!(i % 8)).collect();
        let recs: Vec<serde_json::Value> = (0..30).map(|i| json!({"host": "a", "ms": i % 8, "err": if i == 29 { 5 } else { 1 }})).collect();
        crate::data::tests::install_sets(&[("lat", nums), ("svc", recs)]);
        let cells = |s: &str| markup(s).into_iter().find(|(_, sp)| matches!(sp, Span::Who(_))).unwrap();
        let (c, sp) = cells("p50 ~[@lat] ms");
        assert_eq!((c.chars().count(), sp), (12, Span::Who(EVERFOREST.aqua)));
        assert_eq!(c, "▃▄▅▆▇█▁▂▃▄▅▆", "the newest twelve of 0..8 repeating: 18..30 mod 8");
        assert_eq!(cells("~[@lat:4]").0, "▁▃▆█", "four cells, scaled to their own range");
        assert_eq!(cells("~[@svc.err:3|red]"), ("▁▁█".to_string(), Span::Who(EVERFOREST.red)));
        assert_eq!(cells("~[@svc:2]").0.chars().count(), 2, "no field: the first numeric one");
        assert_eq!(cells("~[@nope]"), ("no dataset \"nope\"".to_string(), Span::Who(EVERFOREST.grey1)));
        // not a reference: left as typed
        assert_eq!(markup("~[@a b]"), vec![("~[@a b]".to_string(), Span::Plain)]);
    }

    /// A run strip bound to a dataset reads its outcomes from the records.
    #[test]
    fn a_run_strip_reads_its_outcomes_from_a_dataset() {
        let recs: Vec<serde_json::Value> = ["ok", "ok", "fail", "skip", "running"].iter().map(|o| json!({"outcome": o, "state": "fail"})).collect();
        crate::data::tests::install_sets(&[("nightly", recs)]);
        let inline =
            doc(1, json!([{"type": "runs", "id": "r", "label": "nightly", "values": ["ok", "ok", "fail", "skip", "running"], "summary": true}]));
        let bound = doc(2, json!([{"type": "runs", "id": "r", "label": "nightly", "data": "nightly", "y": "outcome", "summary": true}]));
        assert_eq!(render(&bound, 60), render(&inline, 60));
        assert!(render(&bound, 60).contains("1/5 failed"));
        let last2 = doc(3, json!([{"type": "runs", "id": "r", "data": "nightly", "y": "state", "last": 2, "summary": true}]));
        assert!(render(&last2, 60).contains("2/2 failed"), "{}", render(&last2, 60));
    }

    #[test]
    fn a_table_is_laid_out_once_however_many_rows_it_has() {
        let rows: Vec<serde_json::Value> =
            (0..200).map(|i| json!({"type": "tr", "id": format!("r{i}"), "cells": {"a": format!("row {i}"), "b": i}})).collect();
        let d = doc(
            1,
            json!([{"type": "table", "id": "big", "columns": [{"key": "a", "title": "A"}, {"key": "b", "title": "B", "kind": "num"}], "children": rows}]),
        );
        let before = LAYOUTS.with(|n| n.get());
        let text = render(&d, 60);
        assert_eq!(LAYOUTS.with(|n| n.get()) - before, 1, "201 blocks drawn, one layout");
        assert_eq!(text.lines().count(), 202);
        render(&d, 60);
        assert_eq!(LAYOUTS.with(|n| n.get()) - before, 1, "and the next frame of the same revision reuses it");
        render(&d, 50);
        assert_eq!(LAYOUTS.with(|n| n.get()) - before, 2, "a new width lays out again");
        // a row removed in the next revision still draws in its old columns (it is a ghost
        // while it animates out); one that never had a table draws its cells plainly
        let gone = d.blocks[0].children[199].clone();
        let mut d2 = d.clone();
        d2.rev = 2;
        d2.blocks[0].children.truncate(199);
        let (_, dr) = render_at(&Doc { blocks: vec![d2.blocks[0].clone(), gone], ..d2.clone() }, 50, false, 0.0);
        assert!(dr["r199"].grid.as_ref().unwrap().to_text().trim_end().ends_with("199"));
        let orphan: Block = serde_json::from_value(json!({"type": "tr", "id": "lost", "cells": {"a": "alone"}})).unwrap();
        let (text, _) = render_at(&Doc { blocks: vec![orphan], ..d2 }, 50, false, 0.0);
        assert_eq!(text.trim(), "alone");
    }

    #[test]
    fn zebra_is_on_by_default_and_off_when_the_table_or_the_config_says() {
        let stripes = |d: &Doc| -> Vec<bool> {
            let (_, dr) = render_at(d, 60, false, 0.0);
            ["pr1", "pr2", "pr3"].iter().map(|id| dr[*id].grid.as_ref().unwrap().get(8, 0).unwrap().style.bg == Some(EVERFOREST.bg1)).collect()
        };
        assert_eq!(stripes(&reviews(1, json!({}))), [false, true, false], "every second row takes the second ground unless the table says no");
        assert_eq!(stripes(&reviews(2, json!({"zebra": true}))), [false, true, false]);
        assert_eq!(stripes(&reviews(3, json!({"zebra": false}))), [false, false, false], "a table may turn its stripes off");
        let (_, dr) = render_at(&reviews(4, json!({})), 60, false, 0.0);
        let g = dr["pr2"].grid.as_ref().unwrap();
        assert_eq!(g.get(0, 0).unwrap().style.bg, Some(EVERFOREST.bg0), "the gutter (focus caret, change bar) stays clear");
        // every cell of a striped row from the table's left edge to its right is on the stripe:
        // the blank between two columns and a cell's padding included
        let line = (0..g.w).map(|x| if g.get(x, 0).unwrap().style.bg == Some(EVERFOREST.bg1) { '#' } else { '.' }).collect::<String>();
        let stripe = line.trim_matches('.');
        assert!(stripe.len() > 20 && !stripe.contains('.'), "a stripe with a hole in it: {line}");
        // the config turns the default off, and a table turns it on again
        let mut th = Theme::new(&EVERFOREST);
        th.zebra = false;
        theme::set(th);
        assert_eq!(stripes(&reviews(5, json!({}))), [false, false, false]);
        assert_eq!(stripes(&reviews(6, json!({"zebra": true}))), [false, true, false]);
        theme::set(Theme::new(&EVERFOREST));
    }

    #[test]
    fn rows_open_their_target_and_live_cells_ask_for_frames() {
        let d = doc(
            1,
            json!([{"type": "table", "id": "jobs", "columns": [
            {"key": "st", "kind": "state"}, {"key": "job", "title": "Job"}, {"key": "at", "title": "Age", "kind": "age"}],
            "empty": "nothing running", "children": [
            {"type": "tr", "id": "j1", "cells": {"st": "ok", "job": "backup", "at": "1970-01-01T00:00:00Z"}, "target": "https://example.com/j1", "detail": "kept, not drawn"},
            {"type": "tr", "id": "j2", "cells": {"st": "spin", "job": "sync by @[ada]", "at": 995}},
            {"type": "tr", "id": "j3", "cells": {"job": "idle"}}]}]),
        );
        let (text, dr) = render_at(&d, 40, true, 1000.0);
        let rows: Vec<&str> = text.lines().collect();
        assert!(rows[0].ends_with("Job            Age"), "{text}");
        assert!(rows[2].contains("backup         16m") && rows[3].ends_with("ada   5s"), "ages count from the clock, right-aligned:\n{text}");
        assert!(!text.contains("kept, not drawn") && !text.contains("nothing running"));
        assert!(rows[2].ends_with("backup         16m ›"), "a row with a target ends in its open mark:\n{text}");
        assert_eq!(
            dr["j1"].buttons.iter().map(|b| b.3.as_str()).collect::<Vec<_>>(),
            ["mg:openmark/j1", "mg:open/j1"],
            "the open mark, then the row as the button"
        );
        assert!(dr["j2"].buttons.is_empty(), "no target, nothing to open");
        assert_eq!(
            (dr["j1"].tick, dr["j2"].tick, dr["j3"].tick),
            (Some(30.0), Some(0.1), None),
            "an old age ticks slowly, a spinner fast, a still row not at all"
        );
        assert!(rows[3].contains(&format!("sync by {}\u{a0}ada", theme::current().badge("ada").glyph)), "a mention in a text cell: {text}");
        assert!(render_at(&d, 40, false, 1000.0).1["j1"].buttons.is_empty(), "without the mouse a row has no button");
        let none = doc(2, json!([{"type": "table", "id": "jobs", "columns": [{"key": "job", "title": "Job"}], "empty": "nothing running"}]));
        assert_eq!(render(&none, 40), " Job\n ───\n nothing running\n");
    }

    #[test]
    fn run_strips_draw_in_a_column_and_alone() {
        let hist: Vec<&str> = (0..30).map(|i| if i == 3 || i == 29 { "fail" } else { "ok" }).collect();
        let d = doc(
            1,
            json!([
            {"type": "runs", "id": "n1", "label": "nightly build", "values": ["ok", "fail", "skip", null, "running"], "summary": true},
            {"type": "runs", "id": "n2", "label": "backup", "values": hist, "summary": true},
            {"type": "runs", "id": "n3", "label": "quiet", "values": ["ok", "ok"]},
            {"type": "table", "id": "t", "columns": [{"key": "job", "title": "Job"}, {"key": "ci", "title": "Last runs", "kind": "runs"}, {"key": "w", "title": "W", "kind": "runs", "width": 3}], "children": [
                {"type": "tr", "id": "a", "cells": {"job": "long history", "ci": hist, "w": hist}},
                {"type": "tr", "id": "b", "cells": {"job": "short", "ci": ["fail", "ok"], "w": ["ok"]}}]}]),
        );
        let (text, dr) = render_at(&d, 60, false, 0.0);
        assert!(text.contains("▪✗▪·▪\u{a0}   1/4 failed"), "the cell after a strip is a no-break space: {text:?}");
        let text = text.replace('\u{a0}', " ");
        let rows: Vec<&str> = text.lines().collect();
        assert!(
            rows[0].starts_with(" nightly build") && rows[0].ends_with("▪✗▪·▪    1/4 failed"),
            "a cross where it failed, the count after:\n{text}"
        );
        assert!(rows[1].starts_with(" backup") && rows[1].ends_with("▪▪✗   2/30 failed"), "the newest that fit, the oldest dropped:\n{text}");
        assert_eq!(rows[0].chars().count(), rows[1].chars().count(), "the count's slot is fixed, so strips end in one column");
        assert_eq!(rows[1].matches(['▪', '✗']).count(), 30, "all thirty fit, a cell each: {}", rows[1]);
        assert!(rows[2].ends_with("▪▪") && !rows[2].contains("failed"), "no summary unless asked");
        let p = &EVERFOREST;
        let last = |id: &str| {
            let g = dr[id].grid.as_ref().unwrap();
            (0..g.area().w).rev().filter_map(|x| g.get(x, 0)).find(|c| c.style.fg.is_some() && c.style.fg != Some(p.fg)).map(|c| c.style.fg.unwrap())
        };
        assert_eq!(last("n1"), Some(p.grey1), "the count is dim");
        assert_eq!(last("n2"), Some(p.red), "and red when the newest run failed");
        // in a table: the column caps at the newest 20 runs, a width caps it further, and short
        // histories sit at the right so the newest run of every row shares a column
        let strip = format!("{}✗", "▪".repeat(19));
        assert!(rows[5].contains(&strip) && !rows[5].contains(&format!("▪{strip}")), "the newest 20 of 30:\n{text}");
        assert!(rows[5].ends_with("▪▪✗"), "three cells hold the three newest: {}", rows[5]);
        assert!(rows[6].ends_with("✗▪     ▪"), "two strips stand three cells apart: {}", rows[6]);
        assert_eq!(rows[5].chars().count(), rows[6].chars().count());
    }

    /// `summary: true` on a runs column: the failure count after each strip, in one slot (so the
    /// strips still end in one column), dim, red when the newest run failed, inside the column.
    #[test]
    fn a_runs_column_can_end_in_its_failure_count() {
        let fails: Vec<&str> = std::iter::repeat_n("ok", 11).chain(["fail"]).collect();
        // a revision per table: the layout cache goes by the doc's address and revision, and the
        // second doc may be allocated where the first was (it was, in the nix build's sandbox)
        let table = |summary: bool| {
            doc(
                1 + summary as u64,
                json!([
            {"type": "table", "id": "t", "columns": [{"key": "job", "title": "Job"}, {"key": "ci", "title": "Runs", "kind": "runs", "summary": summary}], "children": [
                {"type": "tr", "id": "a", "cells": {"job": "deploy", "ci": ["ok", "fail", "ok", null, "ok", "ok", "ok"]}},
                {"type": "tr", "id": "b", "cells": {"job": "backup", "ci": fails}},
                {"type": "tr", "id": "c", "cells": {"job": "idle", "ci": []}}]}]),
            )
        };
        let (text, drawn) = render_at(&table(true), 60, false, 0.0);
        let text = text.replace('\u{a0}', " ");
        let rows: Vec<&str> = text.lines().collect();
        assert!(rows[2].ends_with("▪✗▪·▪▪▪  1/6"), "empty slots don't count: {text}");
        assert!(rows[3].ends_with(&format!("{}✗ 1/12", "▪".repeat(11))), "{text}");
        assert_eq!(rows[2].chars().count(), rows[3].chars().count(), "the counts end in one column, and so do the strips");
        assert_eq!(rows[4].trim(), "idle", "no runs, no count: {text}");
        let p = &EVERFOREST;
        let last = |id: &str| {
            let g = drawn[id].grid.as_ref().unwrap();
            let line = g.to_text().lines().next().unwrap().to_string();
            g.get(line.chars().count() as u16 - 1, 0).unwrap().style.fg
        };
        assert_eq!((last("a"), last("b")), (Some(p.grey1), Some(p.red)), "dim; red when the newest run failed");
        // without it the column is exactly the strips
        let (plain, _) = render_at(&table(false), 60, false, 0.0);
        let plain = plain.replace('\u{a0}', " ");
        let prows: Vec<&str> = plain.lines().collect();
        assert!(prows[3].trim_end().ends_with(&format!("{}✗", "▪".repeat(11))), "{plain}");
        assert_eq!(rows[3].chars().count(), prows[3].trim_end().chars().count() + " 1/12".len(), "the count is part of the column's width");
        // it belongs to runs columns only, and is true or false
        let bad = |col: serde_json::Value| {
            let b: Block = serde_json::from_value(json!({"type": "table", "id": "t", "columns": [col]})).unwrap();
            crate::doc::check_block(&b).unwrap_err()
        };
        assert!(bad(json!({"key": "a", "summary": true})).contains("only a runs column"), "a text column");
        assert!(bad(json!({"key": "a", "kind": "runs", "summary": "yes"})).contains("true or false"));
    }

    /// A row's text is authored text: bold, code and @[name] render there as in a bullet or a
    /// table cell, cut on one line and wrapped when the row has the focus.
    #[test]
    fn a_rows_text_renders_its_markup() {
        let d = doc(
            1,
            json!([
            {"type": "row", "id": "r1", "text": "**ingest** worker `v2` for @[ada]", "aside": "exit 1"},
            {"type": "row", "id": "r2", "text": "a_b * c ** d", "bold": true},
            {"type": "row", "id": "r3", "text": "**long** text that will not fit on a single line of a narrow pane at all"}]),
        );
        let (text, dr) = render_at(&d, 60, false, 0.0);
        let text = text.replace('\u{a0}', " ");
        let rows: Vec<&str> = text.lines().collect();
        let badge = theme::current().badge("ada");
        assert!(
            rows[0].contains(&format!("ingest worker v2 for {} ada", badge.glyph))
                && !rows[0].contains('*')
                && !rows[0].contains('`')
                && rows[0].contains("exit 1"),
            "{text}"
        );
        assert!(rows[1].contains("a_b * c ** d"), "markers that open nothing stay as typed: {text}");
        let p = &EVERFOREST;
        let g = dr["r1"].grid.as_ref().unwrap();
        let col = |word: &str| rows[0][..rows[0].find(word).unwrap()].chars().count() as u16;
        let st = |word: &str| g.get(col(word), 0).unwrap().style;
        assert!(st("ingest").bold && !st("worker").bold, "bold is bold");
        assert_eq!((st("v2").fg, st("ada").fg, st("worker").fg), (Some(p.aqua), Some(badge.color), Some(p.fg)));
        assert!(dr["r2"].grid.as_ref().unwrap().get(col("ingest"), 0).unwrap().style.bold, "bold: true still bolds the whole text");
        let (narrow, _) = render_at(&d, 30, false, 0.0);
        let l3 = narrow.lines().find(|l| l.contains("long")).unwrap();
        assert!(l3.trim_end().ends_with('…') && !l3.contains('*'), "cut with the markup applied: {narrow}");
    }

    /// Plain-text frames carry no private-use codepoint: every icon has a one-cell stand-in, the
    /// state glyphs a reader looks for are a check and a cross, and the grid itself is untouched.
    #[test]
    fn plain_text_swaps_nerd_font_glyphs_for_ordinary_characters() {
        let private = |c: char| matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0x10FFFD);
        for (glyph, plain) in icon::PLAIN.iter().chain(PLAIN_SHAPES) {
            assert!(glyph.chars().count() == 1 && glyph.chars().all(private), "{glyph:?} is not a Nerd Font glyph");
            assert!(plain.chars().count() == 1 && !plain.chars().any(private) && width(plain) == 1, "{glyph:?} → {plain:?}: one ordinary cell");
            assert_eq!(plain_text(glyph), *plain);
        }
        assert_eq!(
            (plain_text(icon::DONE), plain_text(icon::BLOCKED), plain_text(icon::TODO), plain_text(icon::RIGHT)),
            ("✓".into(), "✗".into(), "○".into(), "▸".into())
        );
        assert_eq!(plain_text("a \u{e123} b ▪✗ ● é"), "a · b ▪✗ ● é", "an unknown private glyph is a dot; ordinary text passes");
        let d = doc(
            1,
            json!([
            {"type": "section", "id": "s", "title": "Checks", "children": [
                {"type": "todo", "id": "t1", "text": "step", "status": "done"},
                {"type": "row", "id": "r1", "glyph": "fail", "text": "ingest"},
                {"type": "row", "id": "r2", "glyph": "you", "text": "waits"},
                {"type": "status", "id": "s1", "text": "deploy", "state": "pass"},
                {"type": "claim", "id": "c1", "text": "assumed"},
                {"type": "link", "id": "l1", "text": "runbook", "target": "https://example.com"},
                {"type": "table", "id": "t", "columns": [{"key": "st", "kind": "state"}, {"key": "n"}], "children": [
                    {"type": "tr", "id": "x", "cells": {"st": "done", "n": "backup"}},
                    {"type": "tr", "id": "y", "cells": {"st": "fail", "n": "mailer"}}]}]}]),
        );
        let (raw, _) = render_at(&d, 60, false, 0.0);
        assert!(raw.chars().any(private), "the pane's own frame keeps its icons");
        let text = plain_text(&raw);
        assert!(!text.chars().any(private), "{text}");
        assert_eq!(
            text.lines().map(|l| l.chars().count()).collect::<Vec<_>>(),
            raw.lines().map(|l| l.chars().count()).collect::<Vec<_>>(),
            "one cell for one cell"
        );
        let line = |word: &str| text.lines().find(|l| l.contains(word)).unwrap_or_else(|| panic!("{word}: {text}")).to_string();
        assert!(line("backup").contains('✓') && line("mailer").contains('✗'), "a state column reads: {text}");
        assert!(line("ingest").contains('✗') && line("step").contains('✓') && line("waits").contains('!'), "{text}");
    }

    /// Every step status is drawn in one circle family, and only a failure is red: blocked is
    /// an orange pause-circle (it waits, it has not failed), next a purple arrow-circle, beside
    /// the green check, the open circle and the grey skip.
    #[test]
    fn step_statuses_are_one_circle_family_and_blocked_is_not_red() {
        let p = &EVERFOREST;
        let d = doc(
            1,
            json!([
            {"type": "todo", "id": "a", "text": "done one", "status": "done"},
            {"type": "todo", "id": "b", "text": "blocked one", "status": "blocked"},
            {"type": "todo", "id": "c", "text": "next one", "status": "next"},
            {"type": "todo", "id": "e", "text": "skipped one", "status": "skipped"},
            {"type": "todo", "id": "f", "text": "open one"}]),
        );
        let (text, dr) = render_at(&d, 46, false, 0.0);
        let mark = |id: &str| {
            let g = dr[id].grid.as_ref().unwrap();
            let l: Vec<char> = g.to_text().lines().next().unwrap().chars().collect();
            let x = l.iter().position(|c| *c != ' ').unwrap();
            (l[x].to_string(), g.get(x as u16, 0).unwrap().style.fg)
        };
        assert_eq!(mark("a"), (icon::DONE.to_string(), Some(p.green)), "{text}");
        assert_eq!(mark("b"), (icon::WAITS.to_string(), Some(p.orange)), "{text}");
        assert_eq!(mark("c"), (icon::NEXT.to_string(), Some(p.purple)), "{text}");
        assert_eq!(mark("e"), (icon::SKIP.to_string(), Some(p.grey1)), "{text}");
        assert_eq!(mark("f").0, icon::TODO.to_string(), "{text}");
        assert_eq!(status_color(p, "blocked"), p.orange);
    }

    /// A line item's state mark is followed by a plain blank, never a `widgets::SYMBOL_SPACE` or
    /// text: the blank is what lets a terminal draw the mark two cells wide, its large form
    /// (ran 2026-12-16 in Ghostty 1.4.1-dev, bare and under Zellij 0.46.1: the circle check is 17 px
    /// across 10 px cells before a blank and 10 px before a no-break space). Every mark of a
    /// list sits in one column and the text in another, wrapped lines included.
    #[test]
    fn a_state_mark_is_followed_by_a_blank_and_the_text_keeps_one_column() {
        let d = doc(
            1,
            json!([
            {"type": "section", "id": "s", "title": "Steps", "children": [
                {"type": "todo", "id": "t1", "text": "alpha step that is long enough to wrap onto a second line here", "status": "done"},
                {"type": "todo", "id": "t2", "text": "alpha blocked", "status": "blocked"},
                {"type": "todo", "id": "t3", "text": "alpha skipped", "status": "skipped"},
                {"type": "todo", "id": "t4", "text": "alpha next", "status": "next"},
                {"type": "todo", "id": "t5", "text": "alpha doing", "status": "doing"},
                {"type": "todo", "id": "t6", "text": "alpha open"},
                {"type": "status", "id": "s1", "text": "alpha pass", "state": "pass"},
                {"type": "status", "id": "s2", "text": "alpha fail", "state": "fail"},
                {"type": "claim", "id": "c1", "text": "alpha assumed"},
                {"type": "row", "id": "r1", "glyph": "done", "text": "alpha ok"},
                {"type": "row", "id": "r2", "glyph": "fail", "text": "alpha failed"},
                {"type": "table", "id": "t", "columns": [{"key": "st", "kind": "state"}, {"key": "n"}], "children": [
                    {"type": "tr", "id": "x", "cells": {"st": "done", "n": "alpha backup"}},
                    {"type": "tr", "id": "y", "cells": {"st": "fail", "n": "alpha mailer"}}]}]}]),
        );
        let marks = [icon::DONE, icon::BLOCKED, icon::WAITS, icon::SKIP, icon::NEXT, icon::TODO, icon::BULB];
        for w in [60u16, 30] {
            let (raw, _) = render_at(&d, w, false, 0.0);
            let mut seen = 0;
            let mut todo_cols = Vec::new();
            for l in raw.lines() {
                let cs: Vec<char> = l.chars().collect();
                let Some(i) = cs.iter().position(|c| marks.iter().any(|m| m.starts_with(*c))) else { continue };
                seen += 1;
                assert_eq!(cs.get(i + 1), Some(&' '), "width {w}: the cell after the mark is a plain blank: {l:?}");
                assert!(!l.contains(widgets::SYMBOL_SPACE), "width {w}: no no-break space on a line item: {l:?}");
                if let Some(id) = ["t1 ", "t2 ", "t3 ", "t4 ", "t6 "].iter().find_map(|id| l.find(id)) {
                    todo_cols.push((i, l[..id].chars().count()));
                }
            }
            assert_eq!(seen, 12, "width {w}: every line item drew its mark:\n{raw}");
            assert!(
                todo_cols.len() == 5 && todo_cols.iter().all(|c| *c == todo_cols[0]) && todo_cols[0].1 == todo_cols[0].0 + TX as usize,
                "width {w}: {todo_cols:?}\n{raw}"
            );
            // a wrapped step's second line starts under its first line's text
            let ls: Vec<&str> = raw.lines().collect();
            let first = ls.iter().position(|l| l.contains("t1 alpha")).unwrap();
            let col = ls[first][..ls[first].find("alpha").unwrap()].chars().count();
            let under: Vec<char> = ls[first + 1].chars().collect();
            assert!(under[..col].iter().all(|c| *c == ' ') && under[col] != ' ', "width {w}:\n{raw}");
        }
    }

    #[test]
    fn bold_takes_the_emphasis_color_unless_the_line_has_its_own() {
        let d = doc(
            1,
            json!([
            {"type": "bullet", "id": "b", "text": "**Goal** ship it"},
            {"type": "bullet", "id": "bt", "tone": "red", "text": "**Broken** build"},
            {"type": "text", "id": "w", "style": "warn", "text": "**Careful** here"},
            {"type": "text", "id": "n", "style": "dim", "text": "**Note** aside"},
            {"type": "todo", "id": "t1", "text": "**Open** step"},
            {"type": "todo", "id": "t2", "status": "done", "text": "**Done** step"},
            {"type": "todo", "id": "t3", "status": "skipped", "text": "**Skipped** step"}]),
        );
        let p = &EVERFOREST;
        // the default is the standard foreground; a configured color is what this test checks
        assert_eq!(theme::current().emphasis, p.fg);
        let mut th = (*theme::current()).clone();
        th.emphasis = p.orange;
        theme::set(th);
        let (_, dr) = render_at(&d, 50, false, 0.0);
        let em = p.orange;
        // the style of the first cell of `word` on the block's first row
        let at = |id: &str, word: &str| {
            let g = dr[id].grid.as_ref().unwrap();
            let line = g.to_text().lines().next().unwrap().to_string();
            let x = line[..line.find(word).unwrap()].chars().count() as u16;
            g.get(x, 0).unwrap().style
        };
        let look = |id: &str, word: &str| (at(id, word).fg.unwrap(), at(id, word).bold);
        assert_eq!((look("b", "Goal"), look("b", "ship")), ((em, true), (p.fg, false)), "the lead-in is colored, the rest is not");
        assert_eq!(look("bt", "Broken"), (p.red, true), "a tone keeps its color");
        assert_eq!(look("w", "Careful"), (p.yellow, true), "a warning stays the warning color");
        assert_eq!((look("n", "Note"), look("n", "aside")), ((em, true), (p.grey1, false)), "dim text still gets its lead-in");
        assert_eq!(look("t1", "Open"), (em, true));
        assert_eq!(look("t2", "Done"), (p.grey1, true), "a finished step stays dim");
        assert_eq!(at("t3", "Skipped").fg, Some(p.grey1));
    }

    #[test]
    fn a_rows_detail_wraps_under_it_and_two_strips_stand_apart() {
        let long = "first line of the detail\nsecond line, which is long enough that at forty columns it has to wrap onto further rows and then some more words to pass three rows";
        let d = doc(
            1,
            json!([
            {"type": "row", "id": "r1", "text": "deploy", "detail": long, "target": "https://example.com"},
            {"type": "table", "id": "t", "columns": [{"key": "a", "kind": "runs"}, {"key": "b", "kind": "runs"}], "children": [
                {"type": "tr", "id": "x", "cells": {"a": ["ok", "ok", "fail"], "b": ["ok", "skip", "ok"]}}]}]),
        );
        let (text, drawn) = render_at(&d, 40, true, 0.0);
        let rows: Vec<&str> = text.lines().collect();
        let at = rows.iter().position(|l| l.contains("deploy")).unwrap();
        assert!(
            rows[at + 1].contains("first line of the detail") && rows[at + 2].contains("second line, which is long"),
            "a newline is a line break: {text}"
        );
        assert!(rows[at + 3].trim_end().ends_with('…') && !rows[at + 4].contains("words"), "three rows, then cut: {text}");
        assert!(drawn["r1"].buttons.iter().any(|b| b.3 == "mg:open/r1"), "a row with a target is its button");
        assert!(text.replace('\u{a0}', " ").contains("▪▪✗   ▪▪▪"), "three blanks between two strips, none between marks: {text}");
    }

    #[test]
    fn a_rule_is_a_dim_line_with_its_label_inset() {
        let d = doc(
            1,
            json!([
            {"type": "rule", "id": "r0", "text": "Reviews"},
            {"type": "text", "id": "t", "text": "body"},
            {"type": "rule", "id": "r1"},
            {"type": "rule", "id": "r2", "text": "Services"}]),
        );
        let (text, dr) = render_at(&d, 30, false, 0.0);
        let rows: Vec<&str> = text.lines().collect();
        assert_eq!(rows[0], format!(" ── Reviews {}", "─".repeat(17)));
        assert_eq!(rows[2], format!(" {}", "─".repeat(28)), "no label: the whole width");
        assert_eq!(
            (rows[3], rows[4]),
            ("", format!(" ── Services {}", "─".repeat(16)).as_str()),
            "a labeled rule after content keeps a blank row above"
        );
        assert_eq!((dr["r0"].lead, dr["r1"].lead, dr["r2"].lead), (0, 0, 1));
        let g = dr["r0"].grid.as_ref().unwrap();
        assert_eq!((g.get(1, 0).unwrap().style.fg, g.get(4, 0).unwrap().style.fg), (Some(EVERFOREST.bg4), Some(EVERFOREST.grey1)));
    }

    #[test]
    fn at_names_become_badges_in_running_text_and_on_rows() {
        let th = theme::current();
        let ada = th.badge("ada");
        assert_eq!(
            markup("ask @[ada] about **it**"),
            vec![
                ("ask ".into(), Span::Plain),
                (format!("{}\u{a0}ada", ada.glyph), Span::Who(ada.color)),
                (" about ".into(), Span::Plain),
                ("it".into(), Span::Bold)
            ]
        );
        assert_eq!(markup("@[Ada]")[0].1, Span::Who(ada.color), "case doesn't change the badge");
        assert_eq!(
            markup("@[Ada Lovelace]")[0].0,
            format!("{}\u{a0}Ada\u{a0}Lovelace", th.badge("ada lovelace").glyph),
            "a full name stays one word"
        );
        // what must stay literal: an address, an email, an empty or unclosed marker, a list
        for s in ["mail root@[::1] now", "ada@example.com", "@[]", "@[ada", "a @ b [c]", "@[ a]", "see @[a\nb]"] {
            assert_eq!(markup(s), vec![(s.to_string(), Span::Plain)], "{s:?}");
        }
        let d = doc(
            1,
            json!([
            {"type": "bullet", "id": "b", "text": "review from @[ada] and @[grace] is still pending on this one"},
            {"type": "todo", "id": "t", "text": "ping @[ada]"},
            {"type": "row", "id": "r", "who": "grace", "text": "pushed 3 commits", "meta": "main"}]),
        );
        let (text, _) = render_at(&d, 34, false, 0.0);
        let (wide, dr) = render_at(&d, 60, false, 0.0);
        let grace = th.badge("grace");
        assert!(text.contains(&format!("{}\u{a0}ada", ada.glyph)) && text.contains(&format!("ping {}\u{a0}ada", ada.glyph)), "{text}");
        assert!(text.lines().count() >= 4, "the bullet wraps: {text}");
        assert!(
            !text.lines().any(|l| l.trim_end().ends_with(ada.glyph.as_str()) || l.trim_end().ends_with(grace.glyph.as_str())),
            "a glyph never parts from its name:\n{text}"
        );
        let row = wide.lines().last().unwrap();
        assert!(
            row.contains(&format!("{}\u{a0}grace pushed 3 commits", grace.glyph)) && row.ends_with("main"),
            "a no-break space after the symbol: {row}"
        );
        let g = dr["r"].grid.as_ref().unwrap();
        assert_eq!(g.get(1 + TX, 0).unwrap().style.fg, Some(grace.color), "glyph and name in the name's color");
        assert_eq!(g.get(1 + TX + 2, 0).unwrap().style.fg, Some(grace.color));
    }

    fn statuses(extra: serde_json::Value) -> Doc {
        let mut table = json!({"type": "table", "id": "t", "columns": [
            {"key": "pr", "title": "PR", "kind": "id"},
            {"key": "title", "title": "Title"},
            {"key": "st", "title": "Status", "kind": "pill", "colors": {"merged": "purple"}},
            {"key": "rev", "title": "Reviewed", "kind": "bar"}],
            "children": [
            {"type": "tr", "id": "a", "cells": {"pr": "#412", "title": "Cache the layout per table", "st": "approved", "rev": [2, 2]}},
            {"type": "tr", "id": "b", "cells": {"pr": "#7", "title": "Fix it", "st": "merged", "rev": [1, 3]}},
            {"type": "tr", "id": "c", "cells": {"pr": "#1024", "title": {"pill": "urgent", "color": "red"}, "st": {"pill": "odd", "color": "aqua"}, "rev": {"bar": [0, 12], "color": "orange"}}},
            {"type": "tr", "id": "d", "cells": {"pr": "#9", "title": "No status yet"}}]});
        for (k, v) in extra.as_object().unwrap() {
            table[k] = v.clone();
        }
        doc(1, json!([table]))
    }

    /// A pill column draws each status word on a soft pill, a bar column a bar and its number;
    /// the bars of a column are one length and their numbers end on one edge; a cell object
    /// puts a pill in a text column.
    #[test]
    fn pills_and_bars_draw_in_their_columns() {
        let (text, dr) = render_at(&statuses(json!({})), 80, false, 0.0);
        assert_eq!(
            text.lines().map(|l| l.trim_end()).collect::<Vec<_>>(),
            [
                " PR    Title                      Status     Reviewed",
                " ───────────────────────────────────────────────────────────",
                " #412  Cache the layout per table \u{e0b6}approved\u{e0b4} ━━━━━━━━━━  2/2",
                " #7    Fix it                     \u{e0b6}merged\u{e0b4}   ━━━╸━━━━━━  1/3",
                " #1024 \u{e0b6}urgent\u{e0b4}                   \u{e0b6}odd\u{e0b4}      ━━━━━━━━━━ 0/12",
                " #9    No status yet",
            ],
            "{text}"
        );
        let p = &EVERFOREST;
        let th = theme::current();
        let at = |id: &str, x: u16| dr[id].grid.as_ref().unwrap().get(x, 0).unwrap().style;
        // row b is the striped one: the pill's body is the status's color mixed into the
        // stripe, its text the color; the cells beside the pill and under the bar's number are
        // the stripe
        let st_x = 1 + 6 + 27;
        assert_eq!(at("b", st_x + 1).fg, Some(p.purple), "the column's color for merged");
        assert_eq!(at("b", st_x + 1).bg, Some(p.purple.mix(th.zebra_ground, PILL_SOFT)));
        assert_eq!(at("b", st_x + 9).bg, Some(th.zebra_ground), "the stripe beside the pill");
        assert_eq!(at("a", st_x + 1).fg, Some(p.green), "approved has a color of its own");
        assert_eq!(at("a", st_x + 1).bg, Some(p.green.mix(p.bg0, PILL_SOFT)));
        assert_eq!(at("c", st_x + 1).fg, Some(p.aqua), "the cell's own color wins");
        assert_eq!(at("c", 8).fg, Some(p.red), "a pill in a text column");
        let bar_x = st_x + 11;
        assert_eq!(at("b", bar_x).fg, Some(p.blue));
        assert_eq!((at("b", bar_x + 8).fg, at("b", bar_x + 8).bg), (Some(p.bg4), Some(th.zebra_ground)), "the rest of the line, on the stripe");
        assert_eq!(at("b", bar_x + 11).bg, Some(th.zebra_ground), "the stripe under the number");
    }

    /// Too narrow, with cards off: the bar goes before its number, then every pill of the
    /// column is its word without a body, cut to the column where it is longer (until
    /// 2026-12-17 a dot in the status's color alone, which said nothing without the color).
    /// As cards: the dot and the word, the bar's number.
    #[test]
    fn narrow_pills_shorten_to_their_words_and_bars_to_their_number() {
        let d = statuses(json!({"cards": false}));
        let (text, _) = render_at(&d, 44, false, 0.0);
        assert_eq!(
            text.lines().map(|l| l.trim_end()).collect::<Vec<_>>(),
            [
                " PR    Title                Status Reviewed",
                " ──────────────────────────────────────────",
                " #412  Cache the layout pe… appro…      2/2",
                " #7    Fix it               merged      1/3",
                " #1024 \u{e0b6}urgent\u{e0b4}             odd        0/12",
                " #9    No status yet",
            ],
            "{text}"
        );
        let (text, dr) = render_at(&statuses(json!({"cards": true})), 44, false, 0.0);
        assert!(text.contains("● approved") && text.contains("2/2") && text.contains("● urgent"), "{text}");
        let g = dr["b"].grid.as_ref().unwrap();
        let dot = (0..g.w).map(|x| (x, 1)).filter(|&(x, y)| g.get(x, y).is_some_and(|c| c.style.fg == Some(EVERFOREST.purple))).count();
        assert_eq!(dot, 2, "the card's dot (and the blank after it) is in the status's color, its word is not:\n{text}");
    }

    /// A pill sorts by its word and a bar by how full it is; both count in a totals row.
    #[test]
    fn pills_and_bars_sort_and_count() {
        let d = statuses(json!({}));
        let t = &d.blocks[0];
        let order = |s: &str| {
            table_order(t, &BTreeMap::from([("t".to_string(), s.to_string())]))
                .unwrap()
                .into_iter()
                .map(|i| t.children[i].id.as_str())
                .collect::<String>()
        };
        assert_eq!(order("st"), "abcd", "approved, merged, odd, then the empty cell");
        assert_eq!(order("rev desc"), "abcd");
        assert_eq!(order("rev"), "cbad", "the emptiest first, no bar last");
    }

    /// A block of a kind this binary does not know (another margin binary registered it) is one
    /// row in the warning ink: the glyph, then its kind and id, then what it is, on the row's
    /// ground to the grid's edge. Wide it ends early; at its natural width it fills the row but
    /// the last cell; too narrow it is cut with `…`, the row still exactly the grid's width.
    #[test]
    fn a_block_of_a_kind_this_margin_does_not_know_is_one_warning_row() {
        let p = &EVERFOREST;
        // not checked: no write path of this binary accepts the kind (doc.rs `check_under`)
        let d: Doc = serde_json::from_value(json!({"id": "dash", "blocks": [{"type": "burndown", "id": "bd", "values": [3, 2]}]})).unwrap();
        let text = "burndown bd · a kind this margin was not built with";
        let natural = 1 + TX + width(text) as u16 + 1;
        let names = [("ground", p.bg0), ("yellow", p.yellow)];
        let legend = ["a = - on ground", "b = yellow on ground bold", "c = yellow on ground"];
        for (w, shown) in
            [(natural + 14, text.to_string()), (natural, text.to_string()), (30, format!("{}…", text.chars().take(24).collect::<String>()))]
        {
            let (_, drawn) = render_at(&d, w, false, 0.0);
            let g = drawn["bd"].grid.as_ref().unwrap();
            assert_eq!((g.w, g.h), (w, 1));
            let n = width(&shown);
            let map = format!("abaa{}{}", "c".repeat(n), "a".repeat(w as usize - 4 - n));
            let first = format!(" {}  {shown}", icon::WARN);
            let mut want = vec![first.as_str(), "", map.as_str(), ""];
            want.extend(legend);
            vellum::grid::assert_lines(&g.to_styled_text(&names), &want);
        }
    }
}

/// Notes written by `margin doc`: the inline markup, and a document's blocks drawn together.
#[cfg(test)]
mod note_tests {
    use super::*;
    use serde_json::json;
    use vellum::color::EVERFOREST;

    /// Draw `doc` as the scene stacks it (each bullet told its level), `focus` drawn in full.
    fn frame(doc: &Doc, w: u16, focus: Option<&str>) -> (String, HashMap<String, Grid>) {
        let state = State::default();
        let (flash, progress, images, pulse) = (HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
        let cx = Ctx {
            doc,
            state: &state,
            p: &EVERFOREST,
            now: 0.0,
            wall: 0.0,
            m: Motion { on: false, slow: 1.0 },
            delivered: 0,
            flash: &flash,
            progress: &progress,
            kitty: false,
            cell: (10, 20),
            plots: Default::default(),
            images: &images,
            focused: focus,
            pulse: &pulse,
            pulse_period: 2.4,
            pulse_breaths: 0.0,
            mouse: true,
            flog: false,
            cut: false,
            entry: None,
            linked: true,
            route: "",
            stuck: false,
            consumer: "Otto",
            sorts: &crate::components::NO_SORTS,
        };
        let (mut text, mut grids) = (String::new(), HashMap::new());
        fn go(cx: &Ctx, bs: &[Block], depth: usize, level: usize, w: u16, text: &mut String, grids: &mut HashMap<String, Grid>) {
            for b in bs {
                let mut bb = b.clone();
                bb.f.insert("_level".into(), level.into());
                let g = draw(cx, &bb, w, depth, depth == 0).grid.unwrap();
                for l in g.to_text().lines() {
                    text.push_str(l.trim_end());
                    text.push('\n');
                }
                grids.insert(b.id.clone(), g);
                go(cx, &b.children, depth + 1, if b.kind == "bullet" { level + 1 } else { 0 }, w, text, grids);
            }
        }
        go(&cx, &doc.blocks, 0, 0, w, &mut text, &mut grids);
        (text, grids)
    }

    fn note(md: &str) -> Doc {
        let d: Doc = serde_json::from_value(json!({"id": "n", "rev": 1, "blocks": [crate::mdoc::to_section("body", Some("T"), md)]})).unwrap();
        d.blocks.iter().for_each(|b| crate::doc::check_block(b).unwrap());
        d
    }

    /// A focused row shows its text in full, wrapped in its column. Where the text does not fit
    /// beside the aside, the aside goes under it and the text takes the aside's room: the row of
    /// tests/shot/patterns/pr-review.json at 44 cells kept a third of the pane for the aside and
    /// wrapped its title four cells wide, breaking every word (ran 2026-12-16).
    #[test]
    fn a_focused_rows_text_takes_the_asides_room_before_it_breaks_words() {
        let row = json!({"type": "row", "id": "r", "glyph": "fail", "tag": "#482", "who": "priya", "text": "Cap retry backoff and add a retry budget",
            "aside": "+212 -38 · 6 files", "meta": "3h"});
        let d = dash_tests::doc(1, json!([row]));
        let (text, _) = frame(&d, 44, Some("r"));
        let text = text.replace('\u{a0}', " ");
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].contains("Cap retry backoff and") && lines[0].trim_end().ends_with("3h"), "the text takes the room up to the age:\n{text}");
        assert!(lines[1].trim() == "add a retry budget", "it wraps at words:\n{text}");
        assert!(lines.iter().any(|l| l.trim() == "+212 -38 · 6 files"), "the aside is under the text, in full:\n{text}");
        // with room for both on one line, the aside stays at the right of it
        let (wide, _) = frame(&d, 100, Some("r"));
        let wide = wide.replace('\u{a0}', " ");
        assert_eq!(wide.lines().count(), 1, "{wide}");
        assert!(wide.contains("retry budget") && wide.contains("+212 -38 · 6 files"), "{wide}");
    }

    /// A timer reads as the status rows above it: its label in the status text's column, its
    /// value in the status result's column, so labels and values each share one left edge.
    /// Seen on the first `mixed` board picture (2026-12-17): the value came first and the
    /// labels started wherever their values ended ("2:23:00  freeze lifts in", "47:00  soak
    /// running for").
    #[test]
    fn timers_line_up_their_labels_and_values_with_the_status_rows() {
        let p = &EVERFOREST;
        let d = dash_tests::doc(
            1,
            json!([
            {"type": "status", "id": "s", "text": "unit tests", "state": "pass", "result": "412 passed"},
            {"type": "timer", "id": "t1", "label": "freeze lifts in", "until": "1970-01-01T01:00:00Z"},
            {"type": "timer", "id": "t2", "label": "soak running for", "since": "1970-01-01T00:00:00Z"},
            {"type": "timer", "id": "t3", "since": "1970-01-01T00:00:00Z"}]),
        );
        let (text, grids) = frame(&d, 80, None);
        let at = |id: &str, what: &str| {
            let l = grids[id].to_text().lines().next().unwrap().to_string();
            l.find(what).map(|i| l[..i].chars().count()).unwrap_or_else(|| panic!("no {what:?} on {id}:\n{text}"))
        };
        let (tx, rx) = (at("s", "unit tests"), at("s", "412 passed"));
        assert_eq!((at("t1", "freeze lifts in"), at("t2", "soak running for")), (tx, tx), "the labels start at the status text:\n{text}");
        assert_eq!((at("t1", "1:00:00"), at("t2", "00:00")), (rx, rx), "the values start at the status result:\n{text}");
        assert_eq!(grids["t1"].get(tx as u16, 0).unwrap().style.fg, Some(p.grey2), "the label is grey2:\n{text}");
        // a timer with no label keeps the value beside its icon
        assert!(at("t3", "00:00") < tx + 2, "{text}");
    }

    /// A status's result sits beside its name at any width: the text column is half the row up
    /// to 24 cells and stops there, so at 104 "412 passed" starts 26 cells past the text's left
    /// edge (24 and the gap), not 54; at 46 the column is still half the row.
    #[test]
    fn a_status_result_sits_beside_its_name_at_wide_widths() {
        let d = dash_tests::doc(1, json!([{"type": "status", "id": "s", "text": "unit tests", "state": "pass", "result": "412 passed"}]));
        for w in [104u16, 46] {
            let (text, grids) = frame(&d, w, None);
            // half the block's grid, less its indent and glyph; 24 at most
            let want = ((grids["s"].w / 2).saturating_sub(indent(0) + TX) as usize).min(24);
            assert_eq!(want == 24, w == 104, "the cap binds at 104 and not at 46");
            let l = grids["s"].to_text().lines().next().unwrap().to_string();
            let col = |what: &str| l[..l.find(what).unwrap()].chars().count();
            assert_eq!(col("412 passed") - col("unit tests"), want + 2, "width {w}:\n{text}");
        }
        assert_eq!(status_text_width(200, 4), 24);
    }

    /// A status's sparkline follows its result two cells on, and with no result it starts at
    /// the result column itself. Seen on the first `mixed` board picture (2026-12-17): "soak
    /// test" has no result, and its sparkline stood two cells right of the others' results.
    #[test]
    fn a_sparkline_with_no_result_starts_at_the_result_column() {
        let spark = json!([3, 5, 4, 8, 6, 9, 7]);
        let d = dash_tests::doc(
            1,
            json!([
            {"type": "status", "id": "s", "text": "unit tests", "state": "pass", "result": "412 passed"},
            {"type": "status", "id": "bare", "text": "soak test", "state": "running", "spark": spark},
            {"type": "status", "id": "res", "text": "load test", "state": "running", "result": "p99 80ms", "spark": spark}]),
        );
        let (text, grids) = frame(&d, 80, None);
        let line = |id: &str| grids[id].to_text().lines().next().unwrap().chars().collect::<Vec<char>>();
        let first_bar = |id: &str| line(id).iter().position(|c| ('▁'..='█').contains(c)).unwrap_or_else(|| panic!("no sparkline on {id}:\n{text}"));
        let s: String = line("s").iter().collect();
        let rx = s[..s.find("412 passed").unwrap()].chars().count();
        assert_eq!(first_bar("bare"), rx, "no result: the sparkline starts at the result column:\n{text}");
        assert_eq!(first_bar("res"), rx + "p99 80ms".len() + 2, "with a result: two cells after it:\n{text}");
    }

    /// A status's result is cut to the room it has, ending in `…`, never clipped at the grid's
    /// edge: in a `columns` cell at 44 columns, stale, "exit 2" read "exit" (ran 2026-12-18).
    /// Under 4 cells of room the command gives its cells to the result first. The stale reserve
    /// only narrows the width the row is drawn at, so widths 12 to 20 cover it.
    #[test]
    fn a_status_result_is_whole_or_ends_in_an_ellipsis() {
        for text in ["soak", "a soak test with a long name"] {
            let d = dash_tests::doc(1, json!([{"type": "status", "id": "s", "text": text, "state": "fail", "result": "exit 2"}]));
            for w in 12..=20u16 {
                let (_, grids) = frame(&d, w, None);
                let line = grids["s"].to_text().lines().next().unwrap().replace('\u{a0}', " ");
                let line = line.trim_end();
                let cut = (1..6).any(|k| line.ends_with(&format!(" {}…", &"exit 2"[..k])));
                assert!(line.ends_with(" exit 2") || cut, "{text:?} at {w}: the result is whole or ends in …: {line:?}");
                if w >= 18 {
                    assert!(line.contains("exit 2"), "{text:?} at {w}: room for it whole: {line:?}");
                }
            }
        }
    }

    /// A row's aside takes what its text leaves, not a third of the row: the plan's `columns`
    /// cell "PRs" / "2 need you" in a 20-cell column (a 44-column pane, `min` 18) drew
    /// "PRs    2 nee…" with blanks to spare (ran 2026-12-18), and the fixture was reworded to
    /// hide it. A long text still keeps the old split: the aside gets a third.
    #[test]
    fn a_rows_aside_takes_what_a_short_text_leaves() {
        let d = dash_tests::doc(1, json!([{"type": "row", "id": "r", "glyph": "you", "text": "PRs", "aside": "2 need you"}]));
        for w in [20u16, 21, 30] {
            let (_, grids) = frame(&d, w, None);
            let line = grids["r"].to_text().lines().next().unwrap().replace('\u{a0}', " ");
            assert!(line.contains("PRs") && line.contains("2 need you"), "at {w}: text and aside whole: {line:?}");
            assert!(line.find("2 need you").unwrap() > line.find("PRs").unwrap() + 3, "at {w}: a blank between them: {line:?}");
        }
        let d = dash_tests::doc(
            1,
            json!([{"type": "row", "id": "r", "glyph": "you", "text": "a text long enough to want the whole row", "aside": "2 need you"}]),
        );
        let (_, grids) = frame(&d, 24, None);
        let line = grids["r"].to_text().lines().next().unwrap().replace('\u{a0}', " ");
        assert!(line.trim_end().ends_with("2 need …"), "a long text keeps the aside at a third: {line:?}");
    }

    /// A step's note is one step dimmer than the text it follows: on a done or skipped step,
    /// whose text is grey1, the note is grey0, so it does not run into the text; on an open
    /// step it stays grey1. Not italic. Both where the note fits on the text's row and where it
    /// wraps below. Seen in the plan board picture (2026-12-17): "…on a slow link  fails 3 in
    /// 20" read as one sentence.
    #[test]
    fn a_done_steps_note_is_dimmer_than_its_text() {
        let p = &EVERFOREST;
        let long = "a note far too long to sit beside the step text on its row, so it wraps below";
        for (status, note, text_ink, note_ink) in [
            ("done", "fails 3 in 20", p.grey1, p.grey0),
            ("skipped", "fails 3 in 20", p.grey1, p.grey0),
            ("", "fails 3 in 20", p.fg, p.grey1),
            ("done", long, p.grey1, p.grey0),
            ("", long, p.fg, p.grey1),
        ] {
            let mut step = json!({"type": "todo", "id": "s1", "text": "Reproduce the upload", "note": note});
            if !status.is_empty() {
                step["status"] = json!(status);
            }
            let d = dash_tests::doc(1, json!([step]));
            let (text, grids) = frame(&d, 60, None);
            let g = &grids["s1"];
            let styled = g.to_styled_text(&[("ground", p.bg0), ("fg", p.fg), ("grey0", p.grey0), ("grey1", p.grey1), ("grey2", p.grey2)]);
            let rows: Vec<Vec<char>> = g.to_text().lines().map(|l| l.chars().collect()).collect();
            let find = |s: &str| {
                let first: Vec<char> = s.chars().take(6).collect();
                rows.iter().enumerate().find_map(|(y, r)| r.windows(first.len()).position(|w| w == first.as_slice()).map(|x| (x as u16, y as u16)))
            };
            let (tx, ty) = find("Reproduce").unwrap_or_else(|| panic!("no text:\n{text}"));
            let (nx, ny) = find(note).unwrap_or_else(|| panic!("no note:\n{text}"));
            assert_eq!(ny > ty, note == long, "the long note wraps below, the short one stays on the row:\n{text}");
            let st = |x: u16, y: u16| g.get(x, y).unwrap().style;
            assert_eq!(st(tx, ty).fg, Some(text_ink), "status {status:?}: the text's ink\n{styled}");
            for k in 0..6 {
                assert_eq!(st(nx + k, ny).fg, Some(note_ink), "status {status:?}: the note's ink\n{styled}");
                assert!(!st(nx + k, ny).italic, "the note is not italic\n{styled}");
            }
        }
    }

    /// A note on its step's row is set apart by a mark: the text, one blank, a middle dot in
    /// grey0, one blank, the note, on every step, open or done. A note that wraps below its text
    /// gets no dot. Seen in the plan board picture (2026-12-17): with only the dimmer ink, the
    /// narrow picture still read "slow link  fails 3 in 20" as one sentence.
    #[test]
    fn a_note_on_its_steps_row_follows_a_middle_dot() {
        let p = &EVERFOREST;
        let long = "a note far too long to sit beside the step text on its row, so it wraps below";
        for (status, note, w) in
            [("done", "fails 3 in 20", 60), ("", "fails 3 in 20", 60), ("skipped", "fails 3 in 20", 60), ("done", long, 60), ("", long, 60)]
        {
            let mut step = json!({"type": "todo", "id": "s1", "text": "Reproduce the upload", "note": note});
            if !status.is_empty() {
                step["status"] = json!(status);
            }
            let d = dash_tests::doc(1, json!([step]));
            let (text, grids) = frame(&d, w, None);
            let g = &grids["s1"];
            let rows: Vec<String> = g.to_text().lines().map(|l| l.to_string()).collect();
            if note == long {
                assert!(rows.iter().all(|r| !r.contains('·')), "status {status:?}: a note below its text has no dot:\n{text}");
                continue;
            }
            let row = rows.iter().find(|r| r.contains("upload")).unwrap_or_else(|| panic!("no text:\n{text}"));
            assert!(row.contains("upload · fails 3 in 20"), "status {status:?}: text, blank, dot, blank, note:\n{text}");
            let dx = row.chars().position(|c| c == '·').unwrap() as u16;
            assert_eq!(g.get(dx, 0).unwrap().style.fg, Some(p.grey0), "status {status:?}: the dot is grey0:\n{text}");
        }
        // after sulin's mark, an icon that draws over the blank after it, the dot keeps a blank
        // of its own: icon, blank, blank, dot. Seen on s4 in the plan board picture
        let d = dash_tests::doc(
            1,
            json!([{"type": "todo", "id": "s4", "status": "blocked", "owner": "you", "text": "Ask ops", "note": "waiting on a reply"}]),
        );
        let (text, grids) = frame(&d, 60, None);
        let row: Vec<char> = grids["s4"].to_text().lines().next().unwrap().chars().collect();
        let ux = row.iter().position(|&c| c.to_string() == icon::USER).unwrap_or_else(|| panic!("no mark:\n{text}"));
        let rest: String = row[ux + 1..].iter().collect();
        assert!(rest.starts_with("  · waiting on a reply"), "the mark, two blanks, the dot:\n{text}");
        // narrow: the text and the dot's row stay inside the width, and a note that no longer fits
        // beside the text with its dot drops below, dotless
        for w in 20..60u16 {
            let d =
                dash_tests::doc(1, json!([{"type": "todo", "id": "s1", "status": "done", "text": "Reproduce the upload", "note": "fails 3 in 20"}]));
            let (text, grids) = frame(&d, w, None);
            let rows: Vec<String> = grids["s1"].to_text().lines().map(|l| l.to_string()).collect();
            for r in &rows {
                assert!(width(r) <= w as usize, "{w}: a row overflows:\n{text}");
                if r.contains('·') {
                    assert!(r.contains(" · fails 3 in 20"), "{w}: a dot without its note after it:\n{text}");
                }
            }
            let words = rows.join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(words.contains("fails 3 in 20"), "{w}: the note is lost:\n{text}");
        }
    }

    /// Item 6: italic, strike and link spans, alone and inside bold, drawn with the terminal's
    /// attributes; code keeps what it holds.
    #[test]
    fn a_code_block_is_colored_by_its_language() {
        let p = &EVERFOREST;
        let code = "// the cap\nstatic const int kCap = 5; const char* kName = \"a string long enough to be cut at the edge\";";
        let d = dash_tests::doc(
            1,
            json!([{"type": "code", "id": "c", "language": "cpp", "text": code}, {"type": "code", "id": "plain", "language": "output", "text": "static 5"}]),
        );
        let fg = |g: &Grid, x: u16, y: u16| g.get(x, y).unwrap().style.fg;
        let (text, grids) = frame(&d, 40, None);
        let g = &grids["c"];
        // x 3 is the first character: the comment is dim, a keyword and a number have their colors
        assert_eq!((fg(g, 3, 0), fg(g, 3, 1), fg(g, 20, 1), fg(g, 27, 1)), (Some(p.grey0), Some(p.orange), Some(p.fg), Some(p.purple)), "{text}");
        // the long line is cut with …, and the cut line still ends inside the pane
        let cut = text.lines().nth(1).unwrap();
        assert!(cut.ends_with('…') && cut.chars().count() <= 40, "{text}");
        // where it fits, the string has its color to its end
        let (full, grids) = frame(&d, 120, None);
        let row: Vec<char> = full.lines().nth(1).unwrap().chars().collect();
        let (from, to) = (row.iter().position(|&c| c == '"').unwrap(), row.iter().rposition(|&c| c == '"').unwrap());
        assert!((from..=to).all(|x| fg(&grids["c"], x as u16, 1) == Some(p.aqua)), "{full}");
        // a label that names no language draws as before: one color
        assert_eq!((fg(&grids["plain"], 3, 1), fg(&grids["plain"], 10, 1)), (Some(p.aqua), Some(p.aqua)));
    }

    /// The answer the author suggests says so at every width, in a word: the mark is the
    /// information. It follows its own answer, or takes the row under it where the answer fills
    /// its own. It was a robot glyph that had to be learned (until 2026-12-21), and at 46 cells
    /// it was missing (2026-12-17).
    #[test]
    fn a_suggested_answer_says_so_at_every_width() {
        for suggest in ["Wait for the soak", "Ship without the cache"] {
            let d = dash_tests::doc(
                1,
                json!([{"type": "question", "id": "q1", "text": "Ship 2.4 today or wait for the soak test?",
                "options": ["Ship today", "Wait for the soak", "Ship without the cache"], "suggest": suggest}]),
            );
            for w in 20..=104u16 {
                let (text, drawn) = dash_tests::render_at(&d, w, true, 0.0);
                let rows: Vec<&str> = text.lines().collect();
                let marked: Vec<_> = drawn["q1"].buttons.iter().filter(|b| rows[b.1 as usize].contains("suggested")).collect();
                assert_eq!(marked.len(), 1, "once at w={w}:\n{text}");
                assert_eq!(marked[0].3, short("pick", "q1", Some(suggest)), "on its own answer's button at w={w}:\n{text}");
            }
        }
    }

    /// A code block's language name is decoration at the right of its first row, and it gives
    /// way to the code: it is drawn only where the first line leaves it room, and a first line
    /// that reaches it is never cut short for it. Decided 2026-12-17 on the first board
    /// pictures, where the narrow blocks with a long first line carry no name: what the block
    /// is shows in its colours, and a cell of code is worth more than the name.
    #[test]
    fn a_code_blocks_language_name_gives_way_to_its_first_line() {
        let block =
            |first: &str| dash_tests::doc(1, json!([{"type": "code", "id": "c", "language": "python", "text": format!("{first}\n    return 1")}]));
        let first_row = |d: &Doc, w: u16| frame(d, w, None).0.lines().next().unwrap().to_string();
        let short = block("def f():");
        assert!(first_row(&short, 46).ends_with("python") && first_row(&short, 46).chars().count() == 44, "{}", first_row(&short, 46));
        let long = block("def backoff(n: int, cap: float = 60.0) -> float:");
        let row = first_row(&long, 46);
        assert!(!row.contains("python") && row.ends_with('…') && row.chars().count() == 44, "the code runs to the block's edge: {row}");
        assert!(first_row(&long, 104).ends_with("python"), "with room, the name is back");
        // the name never sits on the code: from where the two would meet, it is gone
        for w in 20..=80u16 {
            let row = first_row(&long, w);
            assert!(!row.contains("python") || row.contains("float:  "), "the name is against the code at w={w}: {row}");
        }
    }

    /// A link's underline (and its hyperlink) covers its label and nothing else: the blank after
    /// the label is plain text. Seen in the first board pictures (2026-12-17): "the run " was
    /// underlined through the blank before "for".
    #[test]
    fn a_links_underline_ends_with_its_label() {
        let d = dash_tests::doc(
            1,
            json!([{"type": "text", "id": "n1", "target": "https://ci.example/run/8812", "text": "See [the run](https://ci.example/run/8812) for its log, and **bold words** after."}]),
        );
        for w in [80u16, 10] {
            let (text, grids) = frame(&d, w, None);
            let g = &grids["n1"];
            let rows: Vec<Vec<char>> = g.to_text().lines().map(|l| l.chars().collect()).collect();
            let marked = |x: u16, y: u16| g.get(x, y).is_some_and(|c| c.style.ul != vellum::style::Underline::None || c.style.link != 0);
            let lined: String = (0..g.h)
                .flat_map(|y| (0..g.w).map(move |x| (x, y)))
                .filter(|&(x, y)| marked(x, y))
                .map(|(x, y)| rows[y as usize][x as usize])
                .collect();
            assert_eq!(
                lined,
                if w == 80 { "the run" } else { "therun" },
                "at w={w} (10: the label wraps between its words, and the row's end is not underlined):\n{text}"
            );
        }
    }

    /// The question card is one shape (2026-12-21): a block on the tinted ground with a bar at
    /// its left edge and no ring, no blank row inside it, and no row that says it waits: an
    /// open question does that. The why is upright and in the text's ink. The answers read
    /// down, each behind the key that gives it. The bar is the question's yellow at rest and
    /// the focus bar with the focus: the glyph and the purple the scene gives a focused row.
    #[test]
    fn a_question_card_is_one_tinted_block_behind_a_bar() {
        let p = &EVERFOREST;
        let d = dash_tests::doc(
            1,
            json!([{"type": "question", "id": "Q1", "text": "Cap the wait at 30 s or at 5 min?",
                "why": "The upload client gives up after 60 s, so a longer wait never gets its retry.",
                "options": ["30 s", "5 min", "No cap"], "suggest": "30 s"}]),
        );
        for (focus, bar) in [(None, p.yellow), (Some("Q1"), p.purple)] {
            let (text, drawn) = dash_tests::render_with(&d, 46, true, 0.0, focus);
            let g = drawn["Q1"].grid.as_ref().unwrap();
            vellum::grid::assert_lines(
                &text,
                &[
                    "▌ \u{f059} Q1 Cap the wait at 30 s or at 5 min?",
                    "▌   The upload client gives up after 60 s, so",
                    "▌   a longer wait never gets its retry.",
                    "▌   1  30 s  suggested",
                    "▌   2  5 min",
                    "▌   3  No cap",
                    "▌   t  talk about it first",
                ],
            );
            for y in 0..g.h {
                let c = g.get(0, y).unwrap();
                assert_eq!((c.sym.as_str(&mut [0; 4]), c.style.fg, c.style.bg), ("▌", Some(bar), Some(p.bg1)), "the bar on row {y}, focus {focus:?}");
                for x in 1..g.w {
                    assert_eq!(g.get(x, y).unwrap().style.bg, Some(p.bg1), "the card's ground at {x},{y}");
                }
            }
            for y in 1..3 {
                let st = g.get(4, y).unwrap().style;
                assert!(!st.italic && !st.bold && st.fg == Some(p.fg), "the why is upright, in the text's ink: {st:?}");
            }
        }
    }

    /// Every answer has its own row at every width, whole, and all of the row is its button:
    /// choices are compared down a column, and a click needs no aim. Run together on a row they
    /// were read as one sentence, and at 46 cells the third sat under the first like its
    /// sub-item (2026-12-21).
    #[test]
    fn an_answer_is_a_whole_row_and_the_row_is_its_button() {
        let options = ["Ship today", "Wait for the soak test to finish on both hosts", "Ship without the cache"];
        let d = dash_tests::doc(1, json!([{"type": "question", "id": "q1", "text": "Ship 2.4 today?", "options": options}]));
        for w in 20..=104u16 {
            let (text, drawn) = dash_tests::render_at(&d, w, true, 0.0);
            let rows: Vec<&str> = text.lines().collect();
            for (i, o) in options.iter().enumerate() {
                let token = short("pick", "q1", Some(o));
                let hits: Vec<_> = drawn["q1"].buttons.iter().filter(|b| b.3 == token).collect();
                let said: Vec<&str> = hits.iter().flat_map(|b| rows[b.1 as usize].trim_start_matches('▌').split_whitespace()).collect();
                assert_eq!(said.join(" "), format!("{} {o}", i + 1), "whole, behind its key, at w={w}:\n{text}");
                assert!(hits.iter().all(|b| b.0 == 1 && b.0 + b.2 >= w.min(MEASURE) - 1), "the button is the row at w={w}: {hits:?}");
            }
        }
    }

    /// The status line is there only when it says what the answers do not: a default (and when
    /// it is taken). An unanswered question without one has no such row.
    #[test]
    fn a_question_has_a_status_line_only_when_it_has_something_to_say() {
        let plain = json!({"type": "question", "id": "q1", "text": "Ship 2.4 today?", "options": ["Ship today", "Wait for the soak"]});
        let mut with_default = plain.clone();
        with_default["default"] = json!("Wait for the soak");
        with_default["applies"] = json!("at 14:30 if you don't pick");
        let rows = |q: &serde_json::Value| dash_tests::render_at(&dash_tests::doc(1, json!([q])), 104, true, 0.0).0;
        let t = rows(&plain);
        assert!(!t.contains(icon::HOURGLASS) && t.lines().count() == 4, "the title, two answers, the talk:\n{t}");
        let t = rows(&with_default);
        assert!(t.lines().count() == 5 && t.lines().nth(4).unwrap().contains("default Wait for the soak applies at 14:30"), "{t}");
    }

    /// Talking about it first is the last of the answers at every width, quieter than they are:
    /// it is what sulin does when none of them fits. Asked for, the same row takes it back.
    #[test]
    fn talking_first_is_the_last_answer_at_every_width() {
        let p = &EVERFOREST;
        let d = dash_tests::doc(
            1,
            json!([{"type": "question", "id": "q1", "text": "Ship 2.4 today or wait for the soak test?", "options": ["Ship today", "Wait"], "default": "Wait"}]),
        );
        for w in 20..=104u16 {
            let (text, drawn) = dash_tests::render_at(&d, w, true, 0.0);
            let drawn = &drawn["q1"];
            let row = |t: &str| drawn.buttons.iter().rfind(|b| b.3 == t).unwrap_or_else(|| panic!("no {t} at w={w}:\n{text}")).1;
            let talk = drawn.buttons.iter().find(|b| b.3 == "mg:talk/q1").unwrap().1;
            assert_eq!(talk, row("mg:pick/q1=Wait") + 1, "right under the last answer at w={w}:\n{text}");
            let ink = |y: u16| drawn.grid.as_ref().unwrap().get(7, y).unwrap().style.fg;
            assert_eq!((ink(talk), ink(talk - 1)), (Some(p.grey1), Some(p.fg)), "at w={w}:\n{text}");
        }
    }

    #[test]
    fn a_graph_column_carries_its_lanes_down_a_wrapped_row() {
        // the focused row wraps its text: the lanes that leave it downward carry on beside it
        let long = "a title long enough to wrap onto a second line of the row";
        let d = dash_tests::doc(
            1,
            json!([{"type": "table", "id": "st", "columns": [{"key": "g", "kind": "graph"}, {"key": "t"}], "children": [
            {"type": "tr", "id": "top", "after": ["base"], "cells": {"t": "top"}},
            {"type": "tr", "id": "mid", "after": ["base"], "cells": {"t": long}},
            {"type": "tr", "id": "base", "cells": {"t": "base"}}]}]),
        );
        let text = frame(&d, 40, Some("mid")).0;
        let rows: Vec<&str> = text.lines().skip(1).collect();
        assert!(rows.len() >= 4 && rows[1].starts_with(" │ ● a title") && rows[2].starts_with(" │ │ "), "{text}");
    }

    #[test]
    fn italic_strike_and_link_spans() {
        let m = |s: &str| markup(s).into_iter().collect::<Vec<_>>();
        let own = |v: &[(&str, Span)]| v.iter().map(|(t, sp)| (t.to_string(), *sp)).collect::<Vec<_>>();
        assert_eq!(
            m("*a* _b_ ~~c~~ ***d***"),
            own(&[
                ("a", Span::Italic),
                (" ", Span::Plain),
                ("b", Span::Italic),
                (" ", Span::Plain),
                ("c", Span::Strike),
                (" ", Span::Plain),
                ("d", Span::BoldItalic)
            ])
        );
        assert_eq!(
            m("**bold *both* `code`** and `a ** b * c`"),
            own(&[
                ("bold ", Span::Bold),
                ("both", Span::BoldItalic),
                (" ", Span::Bold),
                ("code", Span::Code),
                (" and ", Span::Plain),
                ("a ** b * c", Span::Code)
            ])
        );
        assert_eq!(
            m("[the `guide`](docs/g.md) at https://example.com/x."),
            own(&[("the guide", Span::Link), (" at ", Span::Plain), ("https://example.com/x", Span::Link), (".", Span::Plain)])
        );
        assert_eq!(
            links("[a](u1) <https://b.example> [a again](u1)"),
            [("a".to_string(), "u1".to_string()), ("https://b.example".to_string(), "https://b.example".to_string())]
        );
        let d =
            dash_tests::doc(1, json!([{"type": "text", "id": "t", "text": "*i* ~~s~~ [l](https://example.com)", "target": "https://example.com"}]));
        let (text, grids) = frame(&d, 40, None);
        assert_eq!(text, " i s l\n");
        let st = |x: u16| grids["t"].get(x, 0).unwrap().style;
        assert!(st(1).italic && st(3).strike && st(5).ul == vellum::style::Underline::Single && st(5).link != 0, "{:?}", (st(1), st(3), st(5)));
    }

    /// Item 6, the other way: a marker that does not hug its text is text, as before.
    #[test]
    fn markers_that_do_not_hug_text_stay_literal() {
        for s in [
            "a lone * here",
            "a lone _ here",
            "snake_case_words and _private",
            "2 * 3 * 4",
            "2*3*4",
            "a ** b ** c",
            "*.rs and *.md",
            "f(*args, **kwargs)",
            "__init__",
            "~approx~ and a ~ b",
            "5 * (a) * 6",
            "**",
            "****",
            "*",
            "an unclosed *star",
            "an unclosed **bold",
            "x_1 and y_2",
            r"\*not italic\*",
            "user@[::1]",
            "a[i](x)",
        ] {
            let got = markup(s);
            assert!(got.iter().all(|(_, sp)| *sp == Span::Plain), "{s:?} → {got:?}");
            assert_eq!(unmarked(s), s.replace('\\', ""), "{s:?}");
        }
        assert_eq!(
            markup("**bold** and **Note:**text"),
            vec![("bold".into(), Span::Bold), (" and ".into(), Span::Plain), ("Note:".into(), Span::Bold), ("text".into(), Span::Plain)]
        );
    }

    /// The sample note, end to end: every block of items 1 to 9 in one frame.
    #[test]
    fn the_sample_note_renders_as_a_document() {
        let md = "# Title\n\nA paragraph with **bold**, `code` and a [link](https://example.com).\n\n> a quote\n\n- one\n  - nested\n- two\n\n1. first\n2. second\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n---\n\n### Sub\n\ntext after\n\n- [ ] task open\n- [x] task done\n\n*italic* and ~~struck~~\n";
        let (text, _) = frame(&note(md), 44, None);
        let want = " ▼ T\n   A paragraph with bold, code and a link.\n\n   ▎ a quote\n\n   • one\n     ◦ nested\n   • two\n\n   1. first\n   2. second\n\n   a b\n   ───\n   1 2\n\n   ────────────────────────────────────────\n\n   ▼ Sub\n     text after\n\n     ☐ task open\n     ☑ task done\n\n     italic and struck\n";
        assert_eq!(plain_text(&text), want, "\n{}", plain_text(&text));
    }

    /// Items 3 and 10: what a row hides or cuts, the focus shows. A paragraph with a target
    /// shows its URL under the text; a link row shows the address behind its label;
    /// a line of code stays one row.
    #[test]
    fn the_focus_shows_a_target_and_cuts_no_row_in_two() {
        let d = note("See the [guide](https://example.com/a/long/path/guide.html) first.\n\n```\nlet answer = compute(the, whole, thing);\nok\n```\n\nBoth [a](https://a.example) and [b](https://b.example).\n");
        let ids: Vec<String> = d.blocks[0].children.iter().map(|b| b.id.clone()).collect();
        let lines = |focus: usize| frame(&d, 30, Some(&ids[focus])).0.lines().map(String::from).collect::<Vec<_>>();
        let rest = lines(4);
        assert_eq!(&rest[1..6], ["   See the guide first.", "", "   ▏ let answer = compute(t…", "   ▏ ok", ""], "{rest:#?}");
        assert_eq!(&lines(0)[1..5], ["   See the guide first.", "   https://example.com/a/long", "   /path/guide.html", ""]);
        assert_eq!(&lines(1)[3..6], &rest[3..6], "a line of code is a row, focused or not");
        let on_link = lines(3);
        assert!(on_link.iter().any(|l| l.trim() == "https://a.example") && !on_link.iter().any(|l| l.trim() == "https://b.example"), "{on_link:#?}");
        // the paragraph opens its one link; each of the other paragraph's two has a row
        assert_eq!(d.find(&ids[0]).unwrap().s("target"), "https://example.com/a/long/path/guide.html");
        assert_eq!((d.find(&ids[2]).unwrap().opt("target"), d.find(&ids[3]).unwrap().kind.as_str()), (None, "link"));
    }
}

#[cfg(test)]
mod sort_tests {
    use super::*;
    use serde_json::json;

    fn table(sort: Option<&str>) -> Block {
        let mut t = json!({"type": "table", "id": "t", "columns": [
            {"key": "name", "title": "Name"}, {"key": "age", "title": "Age", "kind": "age"}, {"key": "ci", "kind": "runs"}, {"key": "d", "kind": "diff"}, {"key": "took"}],
            "children": [
                {"type": "tr", "id": "a", "cells": {"name": "**Zed**", "age": 100, "ci": ["ok", "fail", "fail"], "d": [5, 5], "took": "2h"}},
                {"type": "tr", "id": "b", "cells": {"name": "apple", "age": 300, "ci": ["ok"], "d": "+1 -0", "took": "35m"}},
                {"type": "tr", "id": "c", "cells": {"name": "Mango", "age": 200, "ci": ["fail"], "d": [400, 0], "took": "1d"}},
                {"type": "tr", "id": "e", "cells": {}}]});
        if let Some(s) = sort {
            t["sort"] = json!(s);
        }
        serde_json::from_value(t).unwrap()
    }

    fn view(s: &str) -> BTreeMap<String, String> {
        BTreeMap::from([("t".to_string(), s.to_string())])
    }

    /// Each kind of column sorts by what its cells mean: text without its markup or case, an
    /// age by its time with the youngest first, a run strip by its failures, a change by its
    /// lines, a quantity in its unit. The row with nothing in the cell is last both ways.
    #[test]
    fn each_kind_of_column_sorts_by_what_its_cells_mean() {
        let t = table(None);
        let order = |s: &str| table_order(&t, &view(s)).unwrap().into_iter().map(|i| t.children[i].id.as_str()).collect::<Vec<_>>().join("");
        assert_eq!(table_order(&t, &NO_SORTS), None, "no sort: the board's order");
        assert_eq!((order("name"), order("name desc")), ("bcae".into(), "acbe".into()));
        assert_eq!((order("age"), order("age desc")), ("bcae".into(), "acbe".into()), "the youngest has the latest time");
        assert_eq!((order("ci"), order("ci desc")), ("bcae".into(), "acbe".into()));
        assert_eq!((order("d"), order("d desc")), ("bace".into(), "cabe".into()));
        assert_eq!((order("took"), order("took desc")), ("bace".into(), "cabe".into()));
        assert_eq!(table_order(&t, &view("gone desc")), None, "a sort by a column the table lost is no sort");
        // a table with a graph column keeps its rows as written
        let g: Block =
            serde_json::from_value(json!({"type": "table", "id": "t", "columns": [{"key": "g", "kind": "graph"}, {"key": "name"}], "children": []}))
                .unwrap();
        assert!(sortable_columns(&g).is_empty() && table_sort(&g, &view("name")).is_none());
    }

    /// A click on a title: ascending, then descending, then the board's own order. The key
    /// steps through the columns and ends in the board's own order; the other key turns the
    /// sort round. Where the board declares a sort, the click that would change nothing is
    /// skipped and the view holds no entry while the table is in the board's order.
    #[test]
    fn clicks_and_keys_step_the_sort() {
        let t = table(None);
        let click = |t: &Block, at: Option<&str>, key: &str| sort_after_click(t, &at.map(view).unwrap_or_default(), key);
        assert_eq!(click(&t, None, "took").as_deref(), Some("took"));
        assert_eq!(click(&t, Some("took"), "took").as_deref(), Some("took desc"));
        assert_eq!(click(&t, Some("took desc"), "took"), None);
        assert_eq!(click(&t, Some("took desc"), "name").as_deref(), Some("name"), "another column starts ascending");
        assert_eq!(click(&t, Some("took"), "nope").as_deref(), Some("took"), "no such column: as it was");
        // the board sorts by took, largest first: a click on took turns it, the next gives it back
        let own = table(Some("took desc"));
        assert_eq!(click(&own, None, "took").as_deref(), Some("took"));
        assert_eq!(click(&own, Some("took"), "took"), None, "descending is the board's own: no entry");
        assert_eq!(click(&own, None, "name").as_deref(), Some("name"));
        assert_eq!(click(&own, Some("name desc"), "name"), None);
        // s: name, age, ci, d, took, and back to the board's order
        let mut at: Option<String> = None;
        let mut seen = Vec::new();
        for _ in 0..6 {
            at = sort_after_step(&t, &at.as_deref().map(view).unwrap_or_default());
            seen.push(at.clone().unwrap_or_else(|| "-".into()));
        }
        assert_eq!(seen, ["name", "age", "ci", "d", "took", "-"]);
        // gs
        assert_eq!(sort_flipped(&t, &view("age")).as_deref(), Some("age desc"));
        assert_eq!(sort_flipped(&t, &view("age desc")).as_deref(), Some("age"));
        assert_eq!(sort_flipped(&t, &NO_SORTS).as_deref(), Some("name desc"));
        assert_eq!(sort_flipped(&own, &NO_SORTS).as_deref(), Some("took"));
        assert_eq!((parse_sort(" a b desc "), parse_sort("x asc"), parse_sort("  ")), (Some(("a b", Sort::Desc)), Some(("x", Sort::Asc)), None));
    }

    /// A table drawn as cards has no titles: the rule over the cards names the column they are
    /// sorted by. A table with titles offers each as a button, at the title's cells.
    #[test]
    fn cards_name_their_sort_on_the_rule_and_titles_are_buttons() {
        let d = dash_tests::doc(
            1,
            json!([{"type": "table", "id": "t", "cards": true, "sort": "n desc", "columns": [{"key": "name", "title": "Name"}, {"key": "n", "title": "Score", "kind": "num"}], "children": [
            {"type": "tr", "id": "a", "cells": {"name": "one", "n": 1}}, {"type": "tr", "id": "b", "cells": {"name": "two", "n": 2}}]}]),
        );
        let (text, _) = dash_tests::render_at(&d, 40, true, 0.0);
        assert!(text.lines().next().unwrap().starts_with(" ── Score ▼ ──"), "{text}");
        let d = dash_tests::doc(
            1,
            json!([{"type": "table", "id": "t", "sort": "n desc", "columns": [{"key": "name", "title": "Name"}, {"key": "n", "title": "Score", "kind": "num"}], "children": [
            {"type": "tr", "id": "a", "cells": {"name": "one", "n": 1}}, {"type": "tr", "id": "b", "cells": {"name": "two", "n": 2}}]}]),
        );
        let (text, dr) = dash_tests::render_at(&d, 40, true, 0.0);
        assert_eq!(text.lines().next().unwrap(), " Name Score ▼", "{text}");
        assert_eq!(dr["t"].buttons, [(1, 0, 4, "mg:sort/t/name".to_string()), (6, 0, 7, "mg:sort/t/n".to_string())]);
        let (_, dr) = dash_tests::render_at(&d, 40, false, 0.0);
        assert!(dr["t"].buttons.is_empty(), "no mouse: no buttons");
    }
}

#[cfg(test)]
mod total_tests {
    use super::*;
    use serde_json::json;

    /// What each function comes to over a column, printed as the column prints its numbers.
    #[test]
    fn a_column_s_total_is_printed_as_its_numbers_are() {
        let total = |kind: ColKind, func: &str, cells: serde_json::Value| {
            let cells = cells.as_array().unwrap().clone();
            match column_total(kind, func, &cells.iter().map(|c| Some(c).filter(|c| !c.is_null())).collect::<Vec<_>>()) {
                Total::Text(s) => s,
                Total::Diff(a, d) => format!("+{a} -{d}"),
                Total::None => "-".into(),
            }
        };
        let nums = json!([5, 120, null, 0.5]);
        assert_eq!(["sum", "count", "avg", "min", "max"].map(|f| total(ColKind::Num, f, nums.clone())), ["125.5", "3", "41.8", "0.5", "120.0"]);
        assert_eq!(total(ColKind::Num, "sum", json!([1, 2, 3])), "6", "whole numbers stay whole");
        assert_eq!(total(ColKind::Num, "avg", json!([1, 2])), "1.5");
        assert_eq!(total(ColKind::Num, "avg", json!([2, 4])), "3.0", "an average always shows a fraction");
        // the cells' own dress: a currency mark, a unit, commas, a sign
        assert_eq!(total(ColKind::Text, "sum", json!(["$1.50", "$20.25", ""])), "$21.75");
        assert_eq!(total(ColKind::Text, "sum", json!(["$1.50", "-$20.25"])), "-$18.75");
        assert_eq!(total(ColKind::Text, "avg", json!(["12%", "40%"])), "26.0%");
        assert_eq!(total(ColKind::Text, "sum", json!(["1,204", "9,000", "12"])), "10,216");
        assert_eq!(total(ColKind::Text, "max", json!(["1.2 GB", "0.75 GB"])), "1.20 GB");
        // text that is no number is passed over; nothing numeric, or mixed units: no total
        assert_eq!(total(ColKind::Text, "sum", json!(["12", "n/a", "3"])), "15");
        assert_eq!(total(ColKind::Text, "sum", json!(["n/a", "soon"])), "-");
        assert_eq!(total(ColKind::Text, "sum", json!(["35m", "2h"])), "-", "minutes and hours do not add as written");
        assert_eq!(total(ColKind::Text, "count", json!(["35m", "", null, "2h"])), "2");
        // a diff column sums both counts; a strip counts its rows and has nothing to sum
        assert_eq!(total(ColKind::Diff, "sum", json!([[128, 41], "+2 -2", null])), "+130 -43");
        assert_eq!(total(ColKind::Runs, "count", json!([["ok"], [], ["fail", "ok"]])), "2");
        assert_eq!(total(ColKind::Runs, "sum", json!([["ok"]])), "-");
        assert_eq!(number_printed(-1234567.891, 2, true), "-1,234,567.89");
    }
}

/// A section's `variant`: `card` is `border: true` by another name, `quiet` a header lowered so
/// a reader can skip what is under it, `emphasis` a card that wears its tone at rest.
#[cfg(test)]
mod variant_tests {
    use super::*;
    use serde_json::json;
    use vellum::color::EVERFOREST;
    use vellum::grid::assert_lines;

    /// A section with two rows, `extra` merged into it.
    fn sec(extra: serde_json::Value) -> Block {
        let mut v = json!({"type": "section", "id": "s", "title": "Logs", "note": "old", "children": [
            {"type": "row", "id": "r1", "text": "one"}, {"type": "row", "id": "r2", "text": "two"}]});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let b: Block = serde_json::from_value(v).unwrap();
        crate::doc::check_block(&b).unwrap();
        b
    }

    /// The section's own row(s) as the scene draws it: `_folded` and `_gap` set as the scene
    /// sets them, the focus on it or not, never the first item.
    fn head(b: &Block, w: u16, folded: bool, gap: bool, focused: bool) -> Grid {
        let mut b = b.clone();
        b.f.insert("_folded".into(), folded.into());
        b.f.insert("_gap".into(), gap.into());
        let doc: Doc = serde_json::from_value(json!({"id": "d", "rev": 1, "blocks": [b.clone()]})).unwrap();
        let state = State::default();
        let (flash, progress, images, pulse) = (HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
        let cx = Ctx {
            doc: &doc,
            state: &state,
            p: &EVERFOREST,
            now: 0.0,
            wall: 0.0,
            m: Motion { on: false, slow: 1.0 },
            delivered: 0,
            flash: &flash,
            progress: &progress,
            kitty: false,
            cell: (10, 20),
            plots: Default::default(),
            images: &images,
            focused: focused.then_some("s"),
            pulse: &pulse,
            pulse_period: 2.4,
            pulse_breaths: 0.0,
            mouse: true,
            flog: false,
            cut: false,
            entry: None,
            linked: true,
            route: "",
            stuck: false,
            consumer: "Otto",
            sorts: &NO_SORTS,
        };
        draw(&cx, &b, w, 0, false).grid.unwrap()
    }

    fn names(p: &Palette) -> Vec<(&'static str, Rgb)> {
        vec![
            ("ground", p.bg0),
            ("fg", p.fg),
            ("grey0", p.grey0),
            ("grey1", p.grey1),
            ("grey2", p.grey2),
            ("bg3", p.bg3),
            ("green", p.green),
            ("yellow", p.yellow),
            ("red", p.red),
            ("purple", p.purple),
        ]
    }

    /// `boxed` is the one answer to "does this section draw as a box": border, or a card or
    /// emphasis variant; a variant wins over `border`.
    #[test]
    fn boxed_is_border_or_a_card_or_emphasis_variant() {
        assert!(!boxed(&sec(json!({}))));
        assert!(boxed(&sec(json!({"border": true}))));
        assert!(boxed(&sec(json!({"variant": "card"}))));
        assert!(boxed(&sec(json!({"variant": "emphasis"}))));
        assert!(!boxed(&sec(json!({"variant": "quiet"}))));
        assert!(!boxed(&sec(json!({"variant": "quiet", "border": true}))), "the variant wins");
        assert!(boxed(&sec(json!({"variant": "card", "border": false}))), "the variant wins");
    }

    /// `variant: "card"` draws, cell for cell and style for style, what `border: true` draws:
    /// open and folded, with the focus and without, with the lead row and without.
    #[test]
    fn a_card_variant_draws_what_border_true_draws() {
        let p = &EVERFOREST;
        let (card, border) = (sec(json!({"variant": "card", "tone": "red"})), sec(json!({"border": true, "tone": "red"})));
        for folded in [false, true] {
            for gap in [false, true] {
                for focused in [false, true] {
                    let a = head(&card, 40, folded, gap, focused).to_styled_text(&names(p));
                    let b = head(&border, 40, folded, gap, focused).to_styled_text(&names(p));
                    assert_eq!(a, b, "folded {folded} gap {gap} focused {focused}");
                }
            }
        }
    }

    /// A quiet section's header is lowered: the fold mark grey1, the title grey2 and not bold,
    /// no count tag, no blank row above it even after something, the note as today. Its tone is
    /// ignored.
    #[test]
    fn a_quiet_header_is_grey_unbolded_untagged_and_tight() {
        let p = &EVERFOREST;
        let g = head(&sec(json!({"variant": "quiet", "tone": "red"})), 24, false, false, false);
        let down = icon::DOWN;
        assert_lines(
            &g.to_styled_text(&names(p)),
            &[
                &format!(" {down} Logs            old"),
                "",
                "abaccccaaaaaaaaaaaabbbaa",
                "",
                "a = - on ground",
                "b = grey1 on ground",
                "c = grey2 on ground",
            ],
        );
        // folded: the mark turns, the rest stays lowered
        let g = head(&sec(json!({"variant": "quiet", "summary": "all fine"})), 24, true, false, false);
        let t = g.to_styled_text(&names(p));
        assert_eq!(g.h, 1, "{t}");
        assert!(t.contains(&format!(" {} Logs", icon::RIGHT)) && t.contains("all fine") && t.contains("c = grey2 on ground\n"), "{t}");
    }

    /// A folded card or emphasis section is one row: its title set in a single rule in the
    /// section's ring colour, the rule's ends straight. It was the top border and a bottom
    /// border under it, an empty box two rows tall (2026-12-21); the bottom row is the scene's
    /// to leave out (scene.rs, `Kind::BoxEnd`).
    #[test]
    fn a_folded_box_is_one_rule_with_straight_ends() {
        let p = &EVERFOREST;
        let b = sec(json!({"variant": "emphasis", "tone": "red", "summary": "all fine"}));
        let g = head(&b, 30, true, false, false);
        let t = g.to_text();
        let row = t.lines().next().unwrap();
        assert_eq!(g.h, 1, "{t}");
        assert_eq!(row, format!(" ── {} Logs ────── all fine ──", icon::RIGHT), "{t}");
        assert!(!t.contains(['╭', '╮', '╰', '╯', '│']), "no corners, no sides:\n{t}");
        assert_eq!((g.get(1, 0).unwrap().style.fg, g.get(28, 0).unwrap().style.fg), (Some(p.red), Some(p.red)), "the ends in the ring's colour");
        // open, the top border keeps its corners: the scene draws the sides and the bottom
        let open = head(&b, 30, false, false, false).to_text();
        assert!(open.starts_with(" ╭─") && open.trim_end().ends_with('╮'), "{open}");
    }

    /// An emphasis section is a card whose resting ring and title take its tone (yellow when it
    /// has none); with the focus its ring is purple, as on every card; folded it keeps the
    /// toned ring.
    #[test]
    fn an_emphasis_rings_in_its_tone_at_rest_purple_focused_toned_folded() {
        let p = &EVERFOREST;
        // the ring's top-left corner and the title's first letter
        let inks = |b: &Block, folded: bool, focused: bool| {
            let g = head(b, 40, folded, false, focused);
            let t = g.to_text();
            let x = t.lines().next().unwrap().chars().position(|c| c == 'L').unwrap() as u16;
            (g.get(1, 0).unwrap().style.fg, g.get(x, 0).unwrap().style.fg)
        };
        let plain = sec(json!({"variant": "emphasis"}));
        let red = sec(json!({"variant": "emphasis", "tone": "red"}));
        assert_eq!(inks(&plain, false, false), (Some(p.yellow), Some(p.yellow)), "at rest, no tone: yellow");
        assert_eq!(inks(&red, false, false), (Some(p.red), Some(p.red)), "at rest: its tone");
        assert_eq!(inks(&red, false, true).0, Some(p.purple), "focused: purple");
        assert_eq!(inks(&red, true, false), (Some(p.red), Some(p.red)), "folded: still its tone");
        assert_eq!(inks(&plain, true, true).0, Some(p.purple), "folded and focused: purple");
        // a card at rest stays quiet, for contrast
        assert_eq!(inks(&sec(json!({"variant": "card"})), false, false).0, Some(p.bg3));
    }
}

/// The graph block: a tree of node rows with counts, drawn in cells (depmap.rs lays it out).
#[cfg(test)]
mod graph_tests {
    use super::*;
    use crate::depmap;
    use serde_json::json;
    use vellum::color::EVERFOREST;
    use vellum::grid::assert_lines;

    fn names(p: &Palette) -> Vec<(&'static str, Rgb)> {
        vec![("ground", p.bg0), ("fg", p.fg), ("grey0", p.grey0), ("grey1", p.grey1), ("blue", p.blue), ("orange", p.orange), ("yellow", p.yellow)]
    }

    /// The graph's own row and each drawn node's rows as the scene draws them at width `w`,
    /// stacked: each node carries its `_map` from `depmap::layout`, folded as `folds` says (else
    /// its `folded` field), `focus` focused in a focused pane. The graph sits at depth 0.
    fn stack(g: &Block, w: u16, folds: &[(&str, bool)], focus: Option<&str>) -> Grid {
        let fold = |b: &Block| folds.iter().find(|(id, _)| *id == b.id).map(|f| f.1).unwrap_or_else(|| b.flag("folded"));
        let l = depmap::layout(g, &fold, focus);
        let maps = l.maps(&g.id);
        let doc: Doc = serde_json::from_value(json!({"id": "d", "rev": 1, "blocks": [g.clone()]})).unwrap();
        let state = State::default();
        let (flash, progress, images, pulse) = (HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
        let cx = Ctx {
            doc: &doc,
            state: &state,
            p: &EVERFOREST,
            now: 0.0,
            wall: 0.0,
            m: Motion { on: false, slow: 1.0 },
            delivered: 0,
            flash: &flash,
            progress: &progress,
            kitty: false,
            cell: (10, 20),
            plots: Default::default(),
            images: &images,
            focused: focus,
            pulse: &pulse,
            pulse_period: 2.4,
            pulse_breaths: 0.0,
            mouse: true,
            flog: false,
            cut: false,
            entry: None,
            linked: true,
            route: "",
            stuck: false,
            consumer: "Otto",
            sorts: &NO_SORTS,
        };
        let with = |b: &Block| {
            let mut b = b.clone();
            if let Some(m) = maps.get(&b.id) {
                b.f.insert("_map".into(), m.clone());
            }
            b
        };
        let mut grids = vec![draw(&cx, &with(g), w, 0, false).grid];
        let mut nodes: HashMap<String, (&Block, usize)> = HashMap::new();
        crate::doc::walk(&g.children, &mut |b, _, d| {
            nodes.insert(b.id.clone(), (b, d));
        });
        for r in &l.rows {
            let (b, d) = nodes[&r.id];
            grids.push(draw(&cx, &with(b), w, d + 1, false).grid);
        }
        let h: u16 = grids.iter().map(|g| g.as_ref().map(|g| g.h).unwrap_or(0)).sum();
        let mut out = Grid::new(w, h);
        let a = out.area();
        let mut y = 0i32;
        for g in grids.iter().flatten() {
            assert_eq!(g.w, w, "a row is exactly the width it was given");
            out.blit(g, 0, g.h, 0, y, a);
            y += g.h as i32;
        }
        out
    }

    fn text(g: &Block, w: u16, folds: &[(&str, bool)], focus: Option<&str>) -> Vec<String> {
        stack(g, w, folds, focus).to_text().lines().map(|l| l.trim_end().to_string()).collect()
    }

    /// The column `s` starts at in `l`, in cells (every glyph here is one cell).
    fn at(l: &str, s: &str) -> Option<usize> {
        l.find(s).map(|b| l[..b].chars().count())
    }

    fn graph(nodes: serde_json::Value) -> Block {
        let b: Block = serde_json::from_value(json!({"type": "graph", "id": "g", "children": nodes})).unwrap();
        crate::doc::check_block(&b).unwrap();
        b
    }

    /// The 44-column picture of the plan (an item grid of 42): `vellum` folded and focused.
    /// Columns: the relation mark at 1, level-1 connectors at 5 and names at 7, the note column
    /// at 18, the cycle slot at 34, `→n` at 36-37, `←n` at 39-40, 41 blank.
    #[test]
    fn a_node_row_is_guides_name_note_and_counts() {
        let (right, down) = (icon::RIGHT, icon::DOWN);
        let g = depmap::fixture();
        let want = [
            "                        → uses  ← used by".to_string(),
            format!("   {right} vellum 11                         ←2"),
            "     ← used by components, scene".to_string(),
            format!("   {down} margin"),
            " ←   ├ components draws blocks    ↻ →4 ←1".to_string(),
            " ←   ├ scene      lays out the p… ↻ →3 ←2".to_string(),
            "     ├ app        the pane's loop   →2".to_string(),
            "     └ store      files and locks      ←1".to_string(),
        ];
        assert_eq!(text(&g, 42, &[], Some("vellum")), want);
        // one row in full colour: the mark, the branch, the name, the note, the cycle, the counts
        let p = &EVERFOREST;
        let full = stack(&g, 42, &[], Some("vellum"));
        let mut row = Grid::new(42, 1);
        let a = row.area();
        row.blit(&full, 4, 1, 0, 0, a);
        assert_lines(
            &row.to_styled_text(&names(p)),
            &[
                " ←   ├ components draws blocks    ↻ →4 ←1",
                "",
                "abaaacaddddddddddaeeeeeeeeeeeeaaaafaggabba",
                "",
                "a = - on ground",
                "b = orange on ground",
                "c = grey0 on ground",
                "d = fg on ground",
                "e = grey1 on ground",
                "f = yellow on ground",
                "g = blue on ground",
            ],
        );
        // a parent's name is bold, its count grey
        let vel = full.get(5, 1).unwrap().style;
        assert!(vel.bold && vel.fg == Some(p.fg), "{vel:?}");
        assert_eq!(full.get(12, 1).unwrap().style.fg, Some(p.grey1), "the folded parent's count");
        // a node's tone colours its name
        let toned = graph(json!([{"type": "node", "id": "a", "text": "alpha", "tone": "red", "uses": ["b"]}, {"type": "node", "id": "b"}]));
        assert_eq!(stack(&toned, 42, &[], None).get(5, 1).unwrap().style.fg, Some(p.red));
    }

    /// The focused node draws in full: its name and note wrapped in their columns, then what it
    /// uses and what uses it, by name, the guides running on beside them. The 80-column
    /// picture of the plan (an item grid of 78), `vellum` opened and `grid` focused.
    #[test]
    fn the_focused_node_names_what_it_uses_and_what_uses_it() {
        let down = icon::DOWN;
        let g = depmap::fixture();
        let got = text(&g, 78, &[("vellum", false)], Some("grid"));
        let want = [
            "                                                            → uses  ← used by".to_string(),
            format!("   {down} vellum"),
            " →   ├ color      RGB, blends, the palette's math                          ←4".to_string(),
            " →   ├ text       widths, graphemes, truncation                            ←2".to_string(),
            " →   ├ layout     Rect and splits                                          ←2".to_string(),
            " →   ├ style      fg, bg, attributes                                    →1 ←2".to_string(),
            "     ├ grid       cells, diff, the oracle                               →4 ←3".to_string(),
            "     │ → uses color, text, layout, style".to_string(),
            "     │ ← used by widgets, pen, scene".to_string(),
            " ←   ├ widgets    rule, table cells, pieces                             →5 ←3".to_string(),
            " ←   ├ pen        grid + clip + ground as one argument                  →2 ←5".to_string(),
            "     ├ anim       easing, spinners, flashes                             →1 ←2".to_string(),
            "     ├ parts      pill, ramp, status bar                                →2 ←1".to_string(),
            "     ├ timeline   lanes of spans on one time axis                       →2 ←1".to_string(),
            "     └ meter      budgets with soft thresholds                          →3".to_string(),
            format!("   {down} margin"),
            "     ├ components draws blocks                                        ↻ →4 ←1".to_string(),
            " ←   ├ scene      lays out the pane                                   ↻ →3 ←2".to_string(),
            "     ├ app        the pane's loop                                       →2".to_string(),
            "     └ store      files and locks                                          ←1".to_string(),
        ];
        assert_eq!(got, want);
        // in a cycle: a third row names it; the other end of the cycle is marked both ways
        let got = text(&g, 78, &[], Some("scene"));
        let at = got.iter().position(|l| l.contains("scene      lays")).unwrap();
        assert_eq!(
            &got[at + 1..at + 4],
            ["     │ → uses grid, pen, components", "     │ ← used by components, app", "     │ ↻ in a cycle with components"]
        );
        assert!(got.iter().any(|l| l.starts_with(" ↔   ├ components")), "{got:#?}");
        assert!(got.iter().any(|l| l.starts_with(" →   ├ vellum") || l.starts_with(" →") && l.contains("vellum")), "{got:#?}");
        // a long list wraps to three rows at most and ends with how many more
        let mut kids = vec![json!({"type": "node", "id": "hub", "uses": (0..30).map(|i| format!("module{i}")).collect::<Vec<_>>()})];
        kids.extend((0..30).map(|i| json!({"type": "node", "id": format!("module{i}")})));
        let got = text(&graph(json!(kids)), 42, &[], Some("hub"));
        assert!(got[2].starts_with("     → uses module0, module1,"), "{got:#?}");
        assert!(got[3].starts_with("            module"), "a wrapped list hangs under its first name: {got:#?}");
        assert!(got[4].ends_with(&format!("… +{}", 30 - got[2..5].join(" ").matches("module").count())), "{got:#?}");
        assert!(!got[5].contains("module") || got[5].contains("·"), "three rows at most: {got:#?}");
        // a node that uses itself
        let got = text(&graph(json!([{"type": "node", "id": "a", "uses": ["a"]}])), 42, &[], Some("a"));
        assert!(got.iter().any(|l| l.trim_start() == "↻ uses itself"), "{got:#?}");
        // a long name and note wrap in their columns while focused, and only then
        let long = graph(json!([
            {"type": "node", "id": "a", "text": "a rather long module name", "note": "a note that will not fit in its column at all", "uses": ["b"]},
            {"type": "node", "id": "b", "text": "b"}]));
        let cut = text(&long, 42, &[], None);
        let full = text(&long, 42, &[], Some("a"));
        assert_eq!(cut.len(), 3, "{cut:#?}");
        assert!(full.len() > 5 && full.iter().all(|l| !l.contains('…')), "{full:#?}");
    }

    /// The note column is one for the whole graph: two cells past the longest name, at most
    /// half the width. When that leaves a note fewer than 12 cells, no row draws a note, not
    /// even one short enough to fit.
    #[test]
    fn notes_go_for_the_whole_graph_when_too_narrow_for_one() {
        let (right, down) = (icon::RIGHT, icon::DOWN);
        let g = depmap::fixture();
        let want = [
            format!("   {right} vellum 11       ←2"),
            format!("   {down} margin"),
            "     ├ compone… ↻ →4 ←1".to_string(),
            "     ├ scene    ↻ →3 ←2".to_string(),
            "     ├ app        →2".to_string(),
            "     └ store         ←1".to_string(),
        ];
        assert_eq!(text(&g, 24, &[], None), want);
        // at 30 the column would leave 6 cells: no notes; at 42, 15: notes
        assert!(!text(&g, 30, &[], None).iter().any(|l| l.contains("draws") || l.contains("files")));
        assert!(text(&g, 42, &[], None).iter().any(|l| l.contains("files and locks")));
        // the column stops at half the width, and a name longer than that is cut before it
        let long = graph(json!([
            {"type": "node", "id": "a", "text": "a-module-with-a-very-long-name", "note": "first", "uses": ["b"]},
            {"type": "node", "id": "b", "note": "second"}]));
        let got = text(&long, 60, &[], None);
        assert_eq!(at(&got[1], "first"), Some(30), "{got:#?}");
        assert_eq!(at(&got[2], "second"), Some(30), "{got:#?}");
        assert!(got[1].contains("a-module-with-a-very-lo…"), "{got:#?}");
    }

    /// In a wide pane a node's row names what it uses and what uses it, each list in its own
    /// column under the legend's word, and the focus does not say them again.
    #[test]
    fn a_wide_map_names_the_neighbours_on_the_row() {
        let g = depmap::fixture();
        let got = text(&g, 200, &[], None);
        let col = |l: &str, s: &str| l.find(s).map(|b| l[..b].chars().count());
        let scene = got.iter().find(|l| l.contains("lays out the pane")).unwrap();
        assert_eq!(col(scene, "→ grid, pen, components"), col(&got[0], "→ uses"), "{got:#?}");
        assert_eq!(col(scene, "← components, app"), col(&got[0], "← used by"), "{got:#?}");
        let focused = text(&g, 200, &[], Some("app"));
        assert_eq!(focused.len(), got.len(), "nothing is said twice: {focused:#?}");
        // a list that does not fit says how many it left out
        assert_eq!(names_cell(&["alpha", "beta", "gamma"].map(String::from), 14), ("alpha, … +2".to_string(), true));
    }

    /// The legend ends where the counts end, whatever their width, and is not drawn under 34
    /// cells or when no node uses another.
    #[test]
    fn the_legend_row_lines_up_with_the_counts() {
        let g = depmap::fixture();
        for w in [42u16, 60, 78] {
            let got = text(&g, w, &[], None);
            let legend_end = got[0].chars().count();
            let counts_end = got.iter().skip(1).map(|l| l.chars().count()).max().unwrap();
            assert_eq!(legend_end, counts_end, "w {w}: {got:#?}");
            assert_eq!(legend_end, w as usize - 1, "the last cell is blank");
        }
        // two-digit counts: the fields widen, the legend still ends with them
        let mut kids = vec![json!({"type": "node", "id": "hub"})];
        kids.extend((0..12).map(|i| json!({"type": "node", "id": format!("m{i}"), "uses": ["hub"]})));
        let got = text(&graph(json!(kids)), 50, &[], None);
        assert!(got[1].ends_with("←12") && got[0].ends_with("← used by") && got[0].chars().count() == got[1].chars().count(), "{got:#?}");
        // under 34 cells, and with no uses at all: no legend row
        assert!(!text(&g, 33, &[], None)[0].contains("uses"));
        assert_eq!(stack(&g, 33, &[], None).h, 6);
        let flat = graph(json!([{"type": "node", "id": "a"}, {"type": "node", "id": "b"}]));
        assert!(!text(&flat, 60, &[], None).join("\n").contains("used by"));
        // an empty graph says its empty text, in grey
        let empty: Block = serde_json::from_value(json!({"type": "graph", "id": "g", "empty": "no modules yet"})).unwrap();
        assert_eq!(text(&empty, 42, &[], None), [" no modules yet"]);
    }

    /// A name too long for its room is cut with `…`; the counts stay in their columns, focused
    /// or not.
    #[test]
    fn a_long_name_is_cut_and_the_counts_keep_their_place() {
        let long = graph(json!([
            {"type": "node", "id": "x", "text": "the_longest_module_name_anyone_ever_wrote", "uses": ["y"]},
            {"type": "node", "id": "y", "text": "y", "uses": ["x"]}]));
        for w in [24u16, 42, 44] {
            for focus in [None, Some("x"), Some("y")] {
                let got = text(&long, w, &[], focus);
                let xr = got.iter().find(|l| l.contains("the_lon")).unwrap_or_else(|| panic!("w {w} focus {focus:?}: {got:#?}"));
                let yr = got.iter().find(|l| l.contains(" y ")).unwrap_or_else(|| panic!("w {w} focus {focus:?}: {got:#?}"));
                let col = |l: &str, s: &str| l.chars().collect::<Vec<_>>().windows(2).position(|p| p.iter().collect::<String>() == s);
                assert_eq!(col(xr, "→1"), col(yr, "→1"), "w {w} focus {focus:?}: {got:#?}");
                assert_eq!(col(xr, "→1"), Some(w as usize - 6), "w {w}: {got:#?}");
                if focus != Some("x") {
                    assert!(xr.contains('…'), "{got:#?}");
                }
            }
        }
        // too narrow for the indent, four cells of name and the counts: the counts go
        let got = text(&long, 16, &[], None);
        assert!(got.iter().all(|l| !l.contains('→')), "{got:#?}");
    }

    /// The conventions, for any input: each row is its width exactly, every cell is on the
    /// ground (nothing unpainted, nothing on another ground), nothing panics; wide and
    /// zero-width glyphs in names and notes.
    #[test]
    fn fuzz_graph_rows_stay_in_their_width_and_own_their_ground() {
        let p = &EVERFOREST;
        let words = ["名前", "e\u{301}x", "🙂ok", "a", "", "modules/with/a/long/path", "x\u{200b}y", "ü"];
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n.max(1)
        };
        for case in 0..300 {
            let n = rnd(14) as usize;
            let mut nodes: Vec<serde_json::Value> = Vec::new();
            for k in 0..n {
                let mut node = json!({"type": "node", "id": format!("n{k}"), "text": words[rnd(8) as usize], "note": words[rnd(8) as usize],
                    "uses": (0..rnd(4)).map(|_| format!("n{}", rnd(n as u64))).collect::<Vec<_>>(), "folded": rnd(4) == 0});
                // nest about half of them in the node before
                if rnd(2) == 0 {
                    if let Some(prev) = nodes.last_mut() {
                        let mut c = prev.clone();
                        let kids = c.as_object_mut().unwrap().entry("children").or_insert(json!([]));
                        kids.as_array_mut().unwrap().push(node.take());
                        *prev = c;
                        continue;
                    }
                }
                nodes.push(node);
            }
            let g = graph(json!(nodes));
            let w = rnd(130) as u16;
            let focus = format!("n{}", rnd(n as u64 + 1));
            let grid = stack(&g, w, &[], Some(&focus));
            assert_eq!(grid.w, w, "case {case}");
            for y in 0..grid.h {
                for x in 0..grid.w {
                    let c = grid.get(x, y).unwrap();
                    assert_eq!(c.style.bg, Some(p.bg0), "case {case} w {w} cell {x},{y} is off the ground:\n{}", grid.to_text());
                }
            }
        }
    }
}
