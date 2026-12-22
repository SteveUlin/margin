//! The scene: turns (doc, state, view) into a frame, and keeps everything that animates between
//! frames. Shared by the live pane (`margin view`) and the headless renderer (`margin render`).
//!
//! Each frame: flatten the tree into items (sections folded per the pane's view), draw each item
//! into its own grid at natural height, animate that height (inserts ease open, removals and folds
//! collapse, a card that resolves shrinks on a spring), stack the items, offset any that moved by
//! their FLIP spring, scroll by the anchor id, and composite into the pane with the frame, gutter
//! change bars, help line and foot. Then ask the clock for the next frame only if something
//! still moves.

use crate::components::{self, icon, Ctx, ItalicIf};
use crate::config::Config;
use crate::doc::{walk, Block, Doc};
use crate::store::{State, View};
use crate::util::{ago, parse_rfc3339};
use std::collections::{HashMap, HashSet};
use vellum::anim::{Easing, Motion, Spring, SpringCfg, Tween, Wake};
use vellum::color::{Rgb, EVERFOREST};
use vellum::grid::Grid;
use vellum::image::{Image, Shown};
use vellum::layout::Rect;
use vellum::parts::{self, Ring};
use vellum::pen::Pen;
use vellum::retained::{Retained, Timings};
use vellum::style::Style;
use vellum::text::{truncate, width};

pub struct Input<'a> {
    pub doc: &'a Doc,
    pub state: &'a State,
    pub view: &'a View,
    pub delivered: u64,
    /// sulin's events the board's consumer hasn't been handed yet, for this artifact.
    pub unread: usize,
    pub now: f64,
    pub wall: f64,
    pub cfg: &'a Config,
    pub kitty: bool,
    pub cell: (u16, u16),
    pub focused_pane: bool,
    pub mouse: bool,
    pub project: &'a str,
    pub w: u16,
    pub h: u16,
    /// What the sessions keeping this board are doing, newest first (`consumer::Presence`).
    pub activity: &'a [crate::store::Activity],
}

pub struct Frame {
    pub grid: Grid,
    /// The pictures blocks drew over their own blank cells (plots in pixels, image blocks),
    /// each under its block's id, moving with its block and cut to the block's rows in view.
    /// The run loop keeps them on the terminal (`vellum::run::Frame::pictures`).
    pub pictures: Vec<Shown>,
    pub wake: Wake,
}

struct Ghost {
    block: Block,
    depth: usize,
    after: Option<String>,
}

#[derive(Clone)]
enum Kind {
    /// `level` counts bullet ancestors (sub-bullets indent by it); `gap` puts a blank row above a
    /// top-level bullet that has sub-bullets, so groups read apart.
    Block {
        depth: usize,
        folded: bool,
        level: usize,
        gap: bool,
    },
    /// The bottom border of a bordered section (its id), the row after its last child: with
    /// the section folded it is the row under the top border, and the two are a closed loop.
    BoxEnd(String),
    /// A table's totals row (the table's id, its depth), the row after its last `tr`.
    TableFoot(String, usize),
    Ghost(usize),
    OrphanHead(usize),
    /// The consumer's latest recap of the work, the pane's first row.
    Recap,
    /// The work overview's subagents (agents.rs): a header, a fan-out's progress line, a row each.
    AgentsHead,
    AgentGroup(usize),
    AgentRow(usize, usize),
    Orphan(String),
    /// The rows beside a side-by-side `columns` block's shorter cell, inside the boxes around
    /// the block: their sides only, so a card around the block stays closed.
    Pad,
}

/// Two blank cells between the columns of a `columns` block, and nothing in them (rule 5).
const COLUMNS_GAP: u16 = 2;

/// The narrowest list that is laid out in two columns (`Spread`): under it each would be too
/// narrow for what it holds, and the board is one column.
const SPREAD_MIN: u16 = 140;
/// The blank cells between those columns: more than between a `columns` block's, whose cells are
/// one thing side by side, where these are two.
const SPREAD_GAP: u16 = 4;
/// The words' column beside the work's: a readable measure, a third of the pane between these.
const RAIL: (u16, u16) = (64, 76);
/// The least the words give way to when a line of code needs the room.
const RAIL_LEAST: u16 = 52;
/// The blank cells between a stop's words and its code.
const STOP_GAP: u16 = 3;
/// The widest a board is drawn that has one thing on it to read.
const ALONE_W: u16 = 110;

/// How a whole board stands in a wide pane: what he reads and answers (the plan, the questions,
/// what was assumed) in a column at the left, the work it is about (changes, code, trails, maps,
/// tables, plots) beside it. A board that holds only one of the two takes two equal columns, in
/// the order it was written. Until 2026-12-21 a wide pane drew the board of a narrow one: a
/// column of short lines at the left, an empty half at the right, and the changes a screen below
/// the plan they were part of.
///
/// None where the board is one column: a pane under `SPREAD_MIN`; a board that lays itself out
/// (a `columns` or a `tabs` anywhere on it); changes, code and trails alone, which use the whole
/// width themselves.
#[derive(Debug, PartialEq)]
struct Spread {
    /// The widths of the two columns.
    split: (u16, u16),
    /// Every top-level block's place: 0 left, 1 right, 2 under both and as wide as the pane.
    side: HashMap<String, usize>,
}

impl Spread {
    fn of(doc: &Doc, iw: u16) -> Option<Spread> {
        if iw < SPREAD_MIN || doc.blocks.is_empty() {
            return None;
        }
        let (mut own, mut state) = (false, false);
        // each block: is it work (does it, or anything in it, need room to be read in), and the
        // cells its longest line of code takes
        let mut works: Vec<(bool, Option<usize>)> = Vec::new();
        for b in &doc.blocks {
            let (mut work, mut code) = (false, None);
            walk(std::slice::from_ref(b), &mut |x, _, depth| {
                let ind = components::indent(depth) as usize;
                let mut line = |w: usize| code = code.max(Some(ind + w));
                match x.kind.as_str() {
                    "columns" | "tabs" => own = true,
                    "diff" => line(crate::diffblock::natural(x) + 2),
                    "code" => line(x.s("text").lines().map(|l| width(&l.replace('\t', "    "))).max().unwrap_or(0) + 4),
                    "stops" => line(0),
                    "table" | "graph" | "timeline" | "plot" | "image" | "feed" => work = true,
                    "section" | "text" | "bullet" | "link" => {}
                    _ => state |= !work && code.is_none(),
                }
            });
            works.push((work || code.is_some(), code));
        }
        // nothing but prose beside the work: the prose introduces it, and stands above it
        if own || (!state && works.iter().any(|w| w.0)) {
            return None;
        }
        // a line of code is a row, and whole: work whose longest needs more than the words can
        // give way to stands under both columns, across the pane
        let most = iw - SPREAD_GAP - RAIL_LEAST;
        let mut under: Vec<bool> = works.iter().map(|w| w.1.is_some_and(|c| c > most as usize)).collect();
        let n = works.len();
        // what closes the board after such work (a rule, a last line) stays after it
        if let Some(last) = under.iter().rposition(|u| *u) {
            if doc.blocks[last + 1..].iter().all(|b| matches!(b.kind.as_str(), "rule" | "text" | "link")) {
                under[last + 1..].fill(true);
            }
        }
        let place =
            |side: &dyn Fn(usize) -> usize| doc.blocks.iter().enumerate().map(|(i, b)| (b.id.clone(), if under[i] { 2 } else { side(i) })).collect();
        let level = |i: &usize| !under[*i];
        let at_work = (0..n).filter(level).filter(|&i| works[i].0).count();
        let words = (0..n).filter(level).count() - at_work;
        if at_work > 0 && words > 0 {
            let code_w = (0..n).filter(level).filter_map(|i| works[i].1).max().unwrap_or(0) as u16;
            let rail = (iw / 3).clamp(RAIL.0, RAIL.1).min(iw - SPREAD_GAP - code_w);
            return Some(Spread { split: (rail, iw - SPREAD_GAP - rail), side: place(&|i| works[i].0 as usize) });
        }
        if words == 0 && works.iter().any(|w| w.1.is_some()) {
            return None;
        }
        // one kind of thing: two equal columns. The board parts between sections, never inside a
        // run of blocks that stand under no header of their own, where the taller of the two
        // columns is shortest
        let weigh = |b: &Block| {
            let mut n = 2;
            walk(&b.children, &mut |x, _, _| n += if x.kind == "question" { 6 } else { 1 });
            n
        };
        let weights: Vec<usize> = doc.blocks.iter().zip(&under).map(|(b, u)| if *u { 0 } else { weigh(b) }).collect();
        let total: usize = weights.iter().sum();
        let cuts = (1..n).filter(level).filter(|&i| doc.blocks[i].kind == "section");
        let cut = cuts.min_by_key(|&i| {
            let left: usize = weights[..i].iter().sum();
            left.max(total - left)
        });
        let Some(cut) = cut else {
            // nowhere to part it: words alone are not drawn across a whole pane
            return (at_work == 0).then(|| Spread { split: (ALONE_W, iw - SPREAD_GAP - ALONE_W), side: place(&|_| 0) });
        };
        let half = (iw - SPREAD_GAP) / 2;
        Some(Spread { split: (half, iw - SPREAD_GAP - half), side: place(&|i| (i >= cut) as usize) })
    }
}

/// The widths of a `columns` block's two columns in `inner` cells with `gap` between them, split
/// in the ratio `weights` (each 1 to 9, `doc::check_columns_block`); None when either would be
/// narrower than `min`, and the block stacks. The left column takes the whole part of its share
/// and the right the rest, so a remainder cell goes right: at `(1, 1)` this is the split equal
/// columns have always had, `(inner - gap) / 2` on the left.
fn column_widths(inner: u16, gap: u16, weights: (u16, u16), min: u16) -> Option<(u16, u16)> {
    let avail = inner.saturating_sub(gap);
    let (a, b) = (weights.0.max(1) as u32, weights.1.max(1) as u32);
    let wl = (avail as u32 * a / (a + b)) as u16;
    let wr = avail - wl;
    (wl >= min && wr >= min).then_some((wl, wr))
}

/// The part of the view (`clip`) an item paints: its own column where it stands beside another.
fn column_of(tracks: &HashMap<String, (u16, u16)>, id: &str, clip: Rect) -> Rect {
    match tracks.get(id) {
        Some(&(from, to)) => clip.intersect(Rect::new(clip.x + from, clip.y, to.saturating_sub(from), clip.h)),
        None => clip,
    }
}

/// Which cell of which `columns` block an item belongs to (`Scene::flatten`).
#[derive(Clone, Debug)]
struct CellOf {
    /// The `columns` block's id, its depth, its `min`, its `weights`, and how many cells it draws.
    col: String,
    depth: usize,
    min: u16,
    weights: (u16, u16),
    n: usize,
    /// The cell's place among them: row `idx / 2`, left when even.
    idx: usize,
    /// The item is the cell's own block (its first row), not one inside it.
    root: bool,
    /// The block may pair: nothing in it that rule 3 refuses (a board edited by hand may hold
    /// one; that block stacks).
    ok: bool,
    /// The left column's width and the blanks after it, where they are not the block's own to
    /// split (`Spread`; a stop of a trail beside its code). The right column has the rest.
    split: Option<(u16, u16)>,
    /// Its cells are paragraphs alone, names and values as a rule: read across, so kept together.
    words: bool,
}

#[derive(Clone)]
struct Item {
    id: String,
    kind: Kind,
    focusable: bool,
}

impl Item {
    fn depth(&self) -> usize {
        match &self.kind {
            Kind::Block { depth, .. } => *depth,
            _ => 0,
        }
    }
}

/// Where an item sits among the bordered sections around it (`chain`: outermost first, each
/// with its depth) in an item grid `iw` wide: the item's first column, its width (the innermost
/// box's inside less a blank cell each side), the depth that box's content starts at, and each
/// box's id with its first and last column.
fn box_place(chain: &[(String, usize)], iw: u16) -> (u16, u16, usize, Vec<(&str, u16, u16)>) {
    box_place_in(chain, 0, iw, 0)
}

/// `box_place` from a start rectangle: the boxes of `chain` nest inside columns `[ox, ox + cw)`,
/// whose content starts at depth `base`. A column of a `columns` block is such a start: the
/// boxes outside the block place it, the boxes inside its cell continue from the column.
fn box_place_in(chain: &[(String, usize)], ox: u16, cw: u16, base: usize) -> (u16, u16, usize, Vec<(&str, u16, u16)>) {
    let (mut ox, mut cw, mut base) = (ox, cw, base);
    let mut around = Vec::new();
    for (sid, sdepth) in chain {
        let (bx, bw) = components::section_box(cw, sdepth.saturating_sub(base));
        let (left, right) = (ox + bx, (ox + bx + bw).saturating_sub(1));
        around.push((sid.as_str(), left, right));
        (ox, base) = (left + 1, sdepth + 1);
        cw = right.saturating_sub(ox).max(4);
    }
    (ox, cw, base, around)
}

/// The live strip's end caps: Powerline's lower-right and lower-left triangles, so the band's
/// bottom corners slant in.
pub(crate) const STRIP_CAP_L: &str = "\u{e0ba}";
pub(crate) const STRIP_CAP_R: &str = "\u{e0b8}";

/// Seconds a change must go unseen before the header counts it: longer than the pane takes to
/// mark a change seen while it is on screen (1.5 s, plus a 1 s visibility poll).
const UNSEEN_TAG: f64 = 3.0;

/// The child of a `tabs` component on show: the one the view names, else the first.
pub fn subtab_active<'a>(b: &'a Block, view: &View) -> Option<&'a Block> {
    view.subtabs.get(&b.id).and_then(|id| b.children.iter().find(|c| c.id == *id)).or(b.children.first())
}

/// Put block `id` on show: every `tabs` component above it switches to the section that holds
/// it (the first section is the default, so it is never named). True when a tab changed. For a
/// focus that arrives from outside the visible list: `margin render --focus`, a view file, a
/// click on a line of the pinned head.
pub fn show_in_tabs(doc: &Doc, view: &mut View, id: &str) -> bool {
    let mut changed = false;
    let mut at = id.to_string();
    while let Some(p) = doc.parent_of(&at) {
        if p.kind == "tabs" && subtab_active(p, view).map(|c| c.id != at).unwrap_or(false) {
            if p.children.first().map(|c| c.id == at).unwrap_or(false) {
                view.subtabs.remove(&p.id);
            } else {
                view.subtabs.insert(p.id.clone(), at.clone());
            }
            changed = true;
        }
        at = p.id.clone();
    }
    changed
}

/// The foot's second field: the project the artifact belongs to, as `--project` takes it.
/// A long one (a directory's slug) keeps its end. It used to be drawn as a path, `~/<last
/// word>`, which for `--project jobs` named a directory `~/jobs` that doesn't exist.
fn project_label(project: &str) -> String {
    const MAX: usize = 24;
    let n = project.chars().count();
    if n <= MAX {
        return project.to_string();
    }
    format!("…{}", project.chars().skip(n - (MAX - 1)).collect::<String>())
}

/// What a tab of a `tabs` component is called: its section's title.
fn subtab_label(c: &Block) -> &str {
    [c.s("title"), c.s("text")].into_iter().find(|s| !s.trim().is_empty()).unwrap_or(&c.id)
}

/// The foot's word on a copy: green when it reached a clipboard or a command, red when it went
/// nowhere (`none`) or was too long for the terminal to take.
fn copied_note(how: &str, p: &vellum::color::Palette) -> (String, Rgb) {
    let (label, ink) = match how {
        "none" => ("not copied", p.red),
        "too long" => ("too long to copy", p.red),
        _ => ("copied", p.green),
    };
    (label.into(), ink)
}

/// Cells the foot keeps for its words before a note at its right end gives way.
const FOOT_TEXT_MIN: usize = 7;

/// The notes at the right end of the foot, in order, the last of them the last to give way:
/// whole or absent, two cells apart. Returns the first one kept and the cells they take.
fn foot_notes(widths: &[usize], text: usize, w: usize) -> (usize, usize) {
    let floor = text.min(FOOT_TEXT_MIN);
    let taken = |from: usize| widths[from..].iter().map(|n| n + 2).sum::<usize>();
    let first = (0..widths.len()).find(|&i| taken(i) + floor <= w).unwrap_or(widths.len());
    (first, taken(first))
}

/// Rows the artifact's reminders (`Doc::hints`) may take above the key hints.
const HINT_ROWS: usize = 4;

/// What a run of the reminders row is.
#[derive(Clone, Copy, PartialEq, Debug)]
enum HintRun {
    Key,
    Text,
    Sep,
}

/// The reminders as rows of runs `w` columns wide. Each reminder is `key  what it does` (two
/// spaces: the key draws as a key) or plain text. They follow each other on a row with a dot
/// between, a reminder that doesn't fit the rest of a row starts the next, and one longer than a
/// row wraps: authored text is never cut.
fn hint_flow(hints: &[String], w: usize) -> Vec<Vec<(String, HintRun)>> {
    let w = w.max(8);
    let mut rows: Vec<Vec<(String, HintRun)>> = Vec::new();
    let mut cur = 0usize;
    for h in hints {
        let h = h.trim();
        if h.is_empty() {
            continue;
        }
        let (key, text) = match h.find("  ") {
            Some(i) => (&h[..i], h[i..].trim_start()),
            None => ("", h),
        };
        let kw = if key.is_empty() { 0 } else { width(key) + 1 };
        let need = kw + width(text);
        if !rows.is_empty() && cur > 0 && cur + 3 + need <= w {
            rows.last_mut().unwrap().push((" • ".into(), HintRun::Sep));
            cur += 3;
        } else {
            rows.push(Vec::new());
            cur = 0;
        }
        if !key.is_empty() {
            rows.last_mut().unwrap().push((format!("{key} "), HintRun::Key));
        }
        if need <= w {
            rows.last_mut().unwrap().push((text.to_string(), HintRun::Text));
            cur += need;
            continue;
        }
        // longer than a row: wrapped, the rows after the first under its text
        for (i, line) in vellum::text::wrap(text, w.saturating_sub(kw).max(1)).into_iter().enumerate() {
            if i > 0 {
                rows.push(vec![(" ".repeat(kw), HintRun::Text)]);
            }
            cur = kw + width(line.trim_start());
            rows.last_mut().unwrap().push((line.trim_start().to_string(), HintRun::Text));
        }
    }
    rows
}

/// Rows the key hints may take under the reminders: the open help (`?`) at 44 columns needs five.
const HELP_ROWS: usize = 6;

/// A key as a reminder or a hint names it, for telling two that mean the same key: `enter`,
/// `Enter`, `return` and `⏎` are one, a word key reads the same in any case, and a single
/// character is itself (`A` is not `a`).
fn key_name(k: &str) -> String {
    let k = k.trim();
    match k.to_lowercase().as_str() {
        "enter" | "return" | "ret" | "⏎" | "↵" => "enter".into(),
        "space" | "spc" | "␣" => "space".into(),
        "escape" | "esc" => "esc".into(),
        low if k.chars().count() > 1 => low.to_string(),
        _ => k.to_string(),
    }
}

/// The key a reminder is for (`key  what it does`), as `key_name` has it; none for plain text.
fn hint_key(h: &str) -> Option<String> {
    let h = h.trim();
    h.find("  ").map(|i| key_name(&h[..i])).filter(|k| !k.is_empty())
}

/// Pairs of the given widths as rows `w` cells wide, three cells between two on a row: which
/// pairs each row holds. A pair is whole or absent: one that does not fit the rest of a row
/// starts the next, and when that would take more than `max` rows the pairs before the last
/// go, from the end (the last is the way to the rest, `? more`, or the way out, `esc done`).
/// A pair wider than a row has a row to itself.
fn pair_rows(widths: &[usize], w: usize, max: usize) -> Vec<Vec<usize>> {
    let mut keep: Vec<usize> = (0..widths.len()).collect();
    loop {
        let mut rows: Vec<Vec<usize>> = Vec::new();
        let mut cur = 0usize;
        for &i in &keep {
            match rows.last_mut() {
                Some(r) if cur + 3 + widths[i] <= w => {
                    r.push(i);
                    cur += 3 + widths[i];
                }
                _ => {
                    rows.push(vec![i]);
                    cur = widths[i];
                }
            }
        }
        if rows.len() <= max.max(1) || keep.len() <= 1 {
            return rows;
        }
        keep.remove(keep.len() - 2);
    }
}

/// One pair of the help rows: a key and what it does, and for a focused block's action the
/// token its button sends.
struct HelpPair {
    key: String,
    text: String,
    act: Option<String>,
}

impl HelpPair {
    fn width(&self) -> usize {
        width(&self.key) + 1 + width(&self.text)
    }
}

/// Rows one line of the pinned head may wrap to before it is cut.
const HEAD_WRAP: usize = 3;

/// Below this width the pane is a strip: the title bar and the head only, wrapped (glance mode).
/// 28: the narrowest at which a step, a question and a diff still read as themselves (looked at
/// on six boards, 2026-12-21). It was 40, and a pane of 30 was two lines over an empty screen.
const GLANCE_W: u16 = 28;

#[derive(Clone, Copy, PartialEq)]
enum HeadKind {
    Purpose,
    Running,
    Needs,
    /// The person's decisions have not reached the board's consumer: a warning, or (when
    /// nothing says why) a plain count.
    Undelivered,
    Waiting,
    /// Glance mode only, which has no foot: how many blocks are stale (`◷ N stale`).
    Stale,
}

/// One line of the pinned head: where the work stands, said without scrolling.
struct HeadLine {
    kind: HeadKind,
    text: String,
    /// Dim, at the right edge: the running step's "+2" and elapsed time.
    right: String,
    /// The block a click on the line goes to (empty: the line is the document's own).
    target: String,
    /// Needs: the ids listed after `text`, each its own click target.
    ids: Vec<String>,
}

/// The stale blocks that are not containers (a section, a table with rows), on the tab on show:
/// the foot's `◷ N stale`, and glance mode's head line of the same words.
fn stale_count(bs: &[Block], view: &View, at: &HashMap<String, Option<f64>>) -> usize {
    bs.iter()
        .map(|b| match b.kind.as_str() {
            "tabs" => subtab_active(b, view).map(|on| stale_count(&on.children, view, at)).unwrap_or(0),
            _ => usize::from(b.children.is_empty() && b.kind != "section" && at.contains_key(&b.id)) + stale_count(&b.children, view, at),
        })
        .sum()
}

/// The head's lines: what the pane is for (the document's `purpose`; a pane written before
/// there was one falls back to the first text in its section `goal` or `overview`), then two
/// derived from what the doc already holds so the author maintains nothing new: the step that is
/// `doing`, and what waits on sulin (open questions, diffs without a verdict, his own open
/// steps). A line with nothing to say is left out. A step that is stale (`stale`), or inside a
/// section that is, is not the step in progress: an old `doing` is not live work.
fn head_lines(inp: &Input, stale: &crate::doc::Staleness) -> Vec<HeadLine> {
    let plain = |t: &str| components::markup(t).into_iter().map(|(x, _)| x).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = Vec::new();
    if !inp.doc.purpose.trim().is_empty() {
        out.push(HeadLine { kind: HeadKind::Purpose, text: plain(&inp.doc.purpose), right: String::new(), target: String::new(), ids: Vec::new() });
    } else {
        let mut goal: Option<&Block> = None;
        walk(&inp.doc.blocks, &mut |b, _, _| {
            if goal.is_none() && b.kind == "section" && matches!(b.id.as_str(), "goal" | "overview") {
                walk(&b.children, &mut |c, _, _| {
                    if goal.is_none() && !c.s("text").trim().is_empty() {
                        goal = Some(c);
                    }
                });
            }
        });
        if let Some(b) = goal {
            out.push(HeadLine { kind: HeadKind::Purpose, text: plain(b.s("text")), right: String::new(), target: b.id.clone(), ids: Vec::new() });
        }
    }
    // the blocks that are stale, or inside a section that is (folded as stale, its rows unseen)
    fn mark<'a>(bs: &'a [Block], under: bool, st: &crate::doc::Staleness, out: &mut std::collections::HashSet<&'a str>) {
        for b in bs {
            let s = under || st.at.contains_key(&b.id) || st.sections.contains(&b.id);
            if s {
                out.insert(b.id.as_str());
            }
            mark(&b.children, s, st, out);
        }
    }
    let mut old = std::collections::HashSet::new();
    mark(&inp.doc.blocks, false, stale, &mut old);
    let mut doing: Vec<&Block> = Vec::new();
    let mut needs: Vec<String> = Vec::new();
    // the steps that no longer hold anything up: a step of the person's that waits on another
    // (`after`) needs them only once every step it waits on is among these
    let mut finished: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut steps: std::collections::HashSet<&str> = std::collections::HashSet::new();
    walk(&inp.doc.blocks, &mut |b, _, _| {
        if b.kind == "todo" {
            steps.insert(b.id.as_str());
            if matches!(components::status_of(inp.state, b).as_str(), "done" | "skipped") {
                finished.insert(b.id.as_str());
            }
        }
    });
    walk(&inp.doc.blocks, &mut |b, _, _| match b.kind.as_str() {
        "todo" => {
            let st = components::status_of(inp.state, b);
            if components::yours(inp.state, b) {
                // an `after` that names no step holds nothing up (the lanes ignore it too)
                let free = crate::doc::row_links(b).iter().all(|d| finished.contains(d.as_str()) || !steps.contains(d.as_str()));
                if !matches!(st.as_str(), "done" | "skipped") && free {
                    needs.push(b.id.clone());
                }
            } else if st == "doing" && !old.contains(b.id.as_str()) {
                doing.push(b);
            }
        }
        "question" if !components_resolved(inp, b) && !inp.state.decisions.contains_key(&b.id) => needs.push(b.id.clone()),
        "diff" if crate::diffblock::asks(b) && !inp.state.decisions.get(&b.id).map(|d| d.kind == "verdict").unwrap_or(false) => {
            needs.push(b.id.clone())
        }
        _ => {}
    });
    if let Some(b) = doing.first() {
        // elapsed: known when the status came as a decision (it carries its time), not when the
        // block was written already `doing`
        let since = inp.state.decisions.get(&b.id).filter(|d| d.kind == "status" && d.value == "doing").and_then(|d| parse_rfc3339(&d.at));
        let mut right = Vec::new();
        if doing.len() > 1 {
            right.push(format!("+{}", doing.len() - 1));
        }
        if let Some(t) = since {
            right.push(components::age_short(inp.wall - t));
        }
        out.push(HeadLine { kind: HeadKind::Running, text: plain(b.s("text")), right: right.join("  "), target: b.id.clone(), ids: Vec::new() });
    }
    if let Some(first) = needs.first().cloned() {
        let text = format!("{} need{} you: ", needs.len(), if needs.len() == 1 { "s" } else { "" });
        out.push(HeadLine { kind: HeadKind::Needs, text, right: String::new(), target: first, ids: needs });
    }
    out
}

pub struct Scene {
    pub retained: Retained,
    /// Blocks still carrying a change bar since sulin last looked (the header's "N new").
    unseen_n: usize,
    /// When the current run of unseen changes began, and whether the tag has latched on.
    unseen_t: Option<f64>,
    tag_on: bool,
    heights: HashMap<String, Spring>,
    /// Item width the height springs were last aimed at: a reflow from a resize snaps rather than
    /// animates, since only a change of content means something moved.
    heights_w: u16,
    progress: HashMap<String, Spring>,
    vis: HashMap<String, Tween<f32>>,
    visible_last: HashSet<String>,
    ghosts: Vec<Ghost>,
    prev: Option<Doc>,
    moved: HashSet<String>,
    rev: Option<u64>,
    pub pulse: HashMap<String, f64>,
    pub images: HashMap<String, Option<Image>>,
    image_src: HashMap<String, String>,
    /// Scroll anchor: (item id, rows into it). Keeps his place when content lands above.
    pub anchor: Option<(String, i32)>,
    pub scroll: i32,
    pub focus: Option<String>,
    pub focusable: Vec<String>,
    /// Every item in display order (search and section jumps walk it).
    pub order: Vec<String>,
    /// What the help row shows instead of keys: a search being typed (`/query`).
    pub prompt: Option<String>,
    /// What sulin is typing into the cards that take text, and which card has the keys.
    pub entry: crate::entry::Entry,
    /// A count or sequence half-typed (`5`, `z`), shown at the right of the help row.
    pub pending_keys: String,
    /// Review mode (row notes): the header says so, and a drag picks a quote instead of copying.
    pub review: bool,
    /// `i`: every row shows its id, dim at its right edge, so any row can be named.
    pub show_ids: bool,
    /// A consumer's live session keeps this board (`present` sets it, from `consumer::on_board`).
    /// Without one the pane names no consumer: no "<name> is current", no stop control.
    pub linked: bool,
    /// What becomes of an answer nobody has been handed (`consumer::Presence::route`), and whether
    /// it is stuck there.
    pub route: String,
    pub held_up: bool,
    /// The consumer's display name, as the pane writes it; empty when nobody keeps the board.
    pub consumer: String,
    /// The person's decisions the consumer has not been handed (`present` sets it); the head
    /// says so once they have waited `consumer::UNDELIVERED_SECS`.
    pub undelivered: Option<crate::consumer::Undelivered>,
    /// The board is kept by a session that has ended, and by none that is live: when
    /// it ended (local HH:MM), for one quiet line where the live strip was.
    pub ended: Option<String>,
    /// Overdue writers of this board (owner.rs): (the id prefix they own, why). Their rows get a
    /// quiet mark at the right edge, the first one with the reason.
    pub stale: Vec<(String, String)>,
    /// Blocks bound to an overdue dataset (data.rs), by id: (the dataset, why). The same quiet
    /// mark, the first block of each dataset with the reason.
    pub stale_data: HashMap<String, (String, String)>,
    /// The generation of the datasets the document on show was filled from (data.rs
    /// `Snapshot::gen`): a new one is a new set of rows in a bound table, with the revision
    /// unchanged. The app sets it before `set_doc` and `frame`.
    pub data_gen: u64,
    data_gen_seen: u64,
    /// The blocks the frame left out because their `expires` passed (doc.rs `unexpired`): a
    /// fingerprint of what is left, which changes with the revision unchanged, as `data_gen`
    /// does, and the children each block lost, by its id (its header's "+N expired").
    expired_key: u64,
    expired_seen: u64,
    expired: HashMap<String, usize>,
    /// The board's stale blocks this frame (doc.rs `staleness`, on the board as drawn): their grey
    /// look and age, the counts in their sections' headers and the foot, and the default
    /// fold of a stale section (`folded`).
    staleness: crate::doc::Staleness,
    /// The blocks drawn muted this frame (doc.rs `muted`: `muted: true` and everything inside).
    muted: HashSet<String>,
    /// Muted pictures, by the id of the picture they were muted from: a plot whose picture is
    /// kept from frame to frame keeps its muted one too, so its pixels are blended once.
    muted_pictures: HashMap<u32, std::rc::Rc<vellum::image::Image>>,
    /// What an action on a row came to, by block id: (the note, whether it is a warning). The
    /// app sets it after an action's key and clears it (app.rs `Sent`).
    pub sent: HashMap<String, (String, bool)>,
    /// The consumer's latest recap for this pane's sessions: (text, local time it was written).
    pub recap: Option<(String, String)>,
    /// The stop flag is up (sulin pressed stop; the consumer's sessions are held).
    pub stopped: bool,
    /// The workers on this board, grouped per fan-out (`consumer::Worker`), the heading over
    /// them, and whether sulin folded the section (None: open while any runs).
    pub agents: Vec<crate::consumer::Group>,
    pub agents_title: String,
    pub agents_folded: Option<bool>,
    /// The bordered sections each listed block sits in (and each box's own bottom row, under
    /// `~end-<id>`), outermost first, each with its depth: what `flatten` found this frame.
    boxes: HashMap<String, Vec<(String, usize)>>,
    /// Where each item inside a bordered section or a column of a `columns` block sits in the
    /// item grid this frame: its first column and its width. An item not listed spans the grid.
    insets: HashMap<String, (u16, u16)>,
    /// The columns an item of a side-by-side `columns` block may paint this frame, in the item
    /// grid: `[from, to)`, its column with the boxes around the block. Not listed: the whole row.
    tracks: HashMap<String, (u16, u16)>,
    /// Each side-by-side row of a `columns` block this frame: its first content row, the row under
    /// its taller cell, and its two columns as `tracks` gives them. A blank beside the shorter cell
    /// or a box's border is in a column too, though no block is drawn there (`track_at`).
    cell_rows: Vec<(i32, i32, [(u16, u16); 2])>,
    /// The cell of a `columns` block each listed block sits in (and a bordered section's bottom
    /// row inside one, under `~end-<id>`): what `flatten` found this frame.
    cells: HashMap<String, CellOf>,
    /// Finished subagents sulin opened again (a finished tracker collapses to its result).
    pub agents_open: HashSet<String>,
    /// Stops of a trail whose cited code has changed since (`stops::Cited`, asked by the caller).
    pub outdated: HashSet<String>,
    /// Toasts to draw, each with how much of its time is left (toast.rs; the app runs the clock).
    pub toasts: Vec<(crate::toast::Toast, f32)>,
    /// What plots draw their series with: the config's `plots` as it came to on this terminal
    /// (the app sets it once it has heard the terminal). Cells until then, and in tests.
    pub plots: vellum::plot::Marks,
    /// What became of a selection just copied (`select::plain`'s answer, or `too long`), while
    /// the foot says so; the app sets and clears it.
    pub copied: Option<&'static str>,
    /// The last frame asked for another because its help rows were not the ones it had room
    /// for (the focus moved while it was drawn): it asks once, not every frame.
    help_refit: bool,
    pub item_pos: HashMap<String, (i32, u16)>,
    /// Buttons on screen this frame: (x, y, width, token).
    pub hits: Vec<(u16, u16, u16, String)>,
    /// The table headers held at the top of the view this frame: (first screen row, rows, the
    /// table's id). Those rows are the table's, not the rows they cover (`item_at`).
    stuck: Vec<(u16, u16, String)>,
    /// Boxes drawn over the list this frame (toasts), each with its token. A click inside one is
    /// its own, whatever button lies underneath.
    overlays: Vec<(Rect, String)>,
    /// Screen row where the scrolled list starts (below the title bar), for mapping clicks.
    pub view_top: u16,
    pub view_h: u16,
    pub total_h: i32,
    pub help_open: bool,
    pub scroll_to_focus: bool,
    /// The kind of the focused item, for the help line and key handling.
    pub focus_kind: String,
    loaded_at: f64,
    /// Rows the pinned head takes this frame, its separator included (0: no head).
    pub head_h: u16,
    /// A frame has been drawn: from then on a view at the very top stays at the top.
    framed: bool,
    /// A block to bring to the top of the view on the next frame (a click on a head line): by
    /// then a fold the click opened has put it in the list.
    goto: Option<String>,
    /// What waits on him, in the board's order (this frame's), and the one the foot's count last
    /// went to.
    needs: Vec<String>,
    needs_at: Option<String>,
    /// The blocks changed since sulin last looked, kept after their bars fade so the changes
    /// tour (`]c`) still has them; the next batch of changes replaces them.
    changed: Vec<String>,
    /// Where the changes tour last stopped.
    tour_at: Option<String>,
    /// The pane's tabs (tabs.rs) and which one this scene is; fewer than two draws no bar. The
    /// app sets both before each frame.
    pub tabs: Vec<crate::tabs::TabInfo>,
    pub tab: usize,
    /// Columns the list has: the pane's, less the detail panel when it sits beside the list.
    list_w: u16,
    /// The `tabs` components' sections on show last frame: a switch swaps the content at once
    /// instead of folding one section shut while the other opens.
    subtabs_last: std::collections::BTreeMap<String, String>,
    /// The detail panel (detail.rs), when it is open: where it is, the block it shows, how far
    /// it is scrolled, and how far it can be.
    /// The row drawn in full last frame (the focused one, components::in_full). When it changes,
    /// the row that takes the focus keeps its place on screen while heights change around it.
    in_full_last: Option<String>,
    detail_rect: Option<Rect>,
    detail_of: Option<String>,
    pub detail_scroll: usize,
    detail_max: usize,
}

/// Is a pane hint's key (`d`, `zM/zR`, `]c/[c`) taken by an action of the focused block? Any
/// of its alternatives that starts with an action's key no longer reaches the pane there.
/// Keys written as words (`space`, `esc`) and ranges (`1-9`) are not characters an action takes.
fn shadowed(key: &str, taken: &[char]) -> bool {
    if taken.is_empty() || matches!(key, "space" | "esc" | "1-9" | "/") {
        return false;
    }
    key.split('/').filter_map(|k| k.chars().next()).any(|c| taken.contains(&c))
}

impl Scene {
    pub fn new(cfg: &Config) -> Scene {
        let _ = cfg;
        Scene {
            retained: Retained::new(Timings::default()),
            unseen_n: 0,
            unseen_t: None,
            tag_on: false,
            heights: HashMap::new(),
            heights_w: 0,
            progress: HashMap::new(),
            vis: HashMap::new(),
            visible_last: HashSet::new(),
            ghosts: Vec::new(),
            prev: None,
            moved: HashSet::new(),
            rev: None,
            pulse: HashMap::new(),
            images: HashMap::new(),
            plots: Default::default(),
            copied: None,
            help_refit: false,
            image_src: HashMap::new(),
            anchor: None,
            scroll: 0,
            focus: None,
            focusable: Vec::new(),
            order: Vec::new(),
            prompt: None,
            pending_keys: String::new(),
            review: false,
            show_ids: false,
            linked: false,
            route: String::new(),
            held_up: false,
            consumer: String::new(),
            undelivered: None,
            ended: None,
            stale: Vec::new(),
            stale_data: HashMap::new(),
            data_gen: 0,
            data_gen_seen: 0,
            expired_key: 0,
            expired_seen: 0,
            expired: HashMap::new(),
            staleness: Default::default(),
            muted: HashSet::new(),
            muted_pictures: HashMap::new(),
            sent: HashMap::new(),
            recap: None,
            stopped: false,
            agents: Vec::new(),
            agents_title: String::new(),
            agents_folded: None,
            boxes: HashMap::new(),
            insets: HashMap::new(),
            tracks: HashMap::new(),
            cell_rows: Vec::new(),
            cells: HashMap::new(),
            agents_open: HashSet::new(),
            outdated: HashSet::new(),
            toasts: Vec::new(),
            item_pos: HashMap::new(),
            view_top: 0,
            hits: Vec::new(),
            stuck: Vec::new(),
            overlays: Vec::new(),
            view_h: 0,
            total_h: 0,
            help_open: false,
            scroll_to_focus: false,
            focus_kind: String::new(),
            entry: Default::default(),
            loaded_at: 0.0,
            head_h: 0,
            framed: false,
            goto: None,
            needs: Vec::new(),
            needs_at: None,
            changed: Vec::new(),
            tour_at: None,
            tabs: Vec::new(),
            tab: 0,
            list_w: 0,
            subtabs_last: Default::default(),
            in_full_last: None,
            detail_rect: None,
            detail_of: None,
            detail_scroll: 0,
            detail_max: 0,
        }
    }

    /// Take a new revision of the document: reconcile by id and start the animations it implies.
    pub fn set_doc(&mut self, doc: &Doc, state: &State, now: f64, m: Motion) {
        if self.rev == Some(doc.rev)
            && self.data_gen_seen == self.data_gen
            && self.expired_seen == self.expired_key
            && self.prev.as_ref().map(|p| p.id == doc.id).unwrap_or(false)
        {
            return;
        }
        self.data_gen_seen = self.data_gen;
        self.expired_seen = self.expired_key;
        let first = self.rev.is_none();
        let mut list = Vec::new();
        // rows that come from a dataset: they reconcile by id like any row (one that appears
        // opens, one that goes collapses), and are never a change to the board
        let mut from_data: HashSet<String> = HashSet::new();
        walk(&doc.blocks, &mut |b, parent, _| {
            list.push((b.id.clone(), b.hash()));
            if parent.map(|p| p.kind == "table" && p.opt("rows").is_some()).unwrap_or(false) {
                from_data.insert(b.id.clone());
            }
        });
        // a batch that lands after the last one was seen and faded starts the tour's list anew
        if !self.retained.nodes.values().any(|n| n.change.is_some()) {
            self.changed.clear();
        }
        let r = self.retained.update(list, now, m, first);
        if !first {
            for id in r.inserted.iter().chain(r.changed.iter()).filter(|id| from_data.contains(*id)) {
                let n = self.retained.node(id);
                n.unseen = false;
                n.change = None;
            }
            for id in r.inserted.iter().chain(r.changed.iter()).filter(|id| !from_data.contains(*id)) {
                if !self.changed.contains(id) {
                    self.changed.push(id.clone());
                }
            }
            self.changed.retain(|id| !r.removed.contains(id));
        }
        // removed blocks keep drawing, collapsing, where they were
        if let Some(prev) = &self.prev {
            let mut order: Vec<(String, usize)> = Vec::new();
            walk(&prev.blocks, &mut |b, _, d| order.push((b.id.clone(), d)));
            for id in &r.removed {
                // only what was on screen collapses: a row hidden in a folded section has nothing
                // to animate, and its ghost had no place to draw but the top of the pane
                if !self.item_pos.get(id).map(|&(_, h)| h > 0).unwrap_or(false) {
                    continue;
                }
                let i = order.iter().position(|(x, _)| x == id).unwrap_or(0);
                // the nearest survivor above it that is in the list (not one inside a fold)
                let after = order[..i].iter().rev().map(|(x, _)| x.clone()).find(|x| doc.find(x).is_some() && self.item_pos.contains_key(x));
                if let Some(b) = prev.find(id) {
                    let mut b = b.clone();
                    b.children.clear();
                    self.ghosts.push(Ghost { block: b, depth: order[i].1, after });
                }
            }
        }
        // a removed id that came back is a block again, not a ghost
        self.ghosts.retain(|g| doc.find(&g.block.id).is_none());
        self.moved.extend(r.moved.iter().cloned());
        // a card that needs sulin breathes when it appears (and on first open)
        for id in r.inserted.iter().chain(if first { r.kept.iter() } else { [].iter() }) {
            if let Some(b) = doc.find(id) {
                if b.kind == "question" && !state.decisions.contains_key(id) {
                    self.pulse.insert(id.clone(), now);
                }
            }
        }
        // load or reload images whose source changed
        walk(&doc.blocks, &mut |b, _, _| {
            if b.kind == "image" {
                let src = b.s("path").to_string();
                if self.image_src.get(&b.id) != Some(&src) {
                    let img = Image::load_png(std::path::Path::new(&src)).ok();
                    self.images.insert(b.id.clone(), img);
                    self.image_src.insert(b.id.clone(), src);
                }
            }
        });
        if first {
            self.loaded_at = now;
        }
        self.rev = Some(doc.rev);
        self.prev = Some(doc.clone());
    }

    /// Restore the pane's own view (folds come from View directly; focus and anchor here).
    /// Take who is working on the board from the seam (`consumer::on_board`): the name the pane
    /// writes, the recap row, the workers' block. Returns their activity, which each frame's
    /// `Input` carries. Nobody (`Presence::default()`) clears all of it: the pane then draws no
    /// consumer's name, no live strip and no stop control.
    pub fn present(&mut self, who: crate::consumer::Presence) -> Vec<crate::store::Activity> {
        self.linked = who.linked;
        self.route = who.route;
        self.held_up = who.stuck;
        self.consumer = who.name;
        self.undelivered = who.undelivered;
        self.ended = who.ended;
        self.recap = who.recap;
        self.agents = who.workers;
        self.agents_title = who.workers_title;
        who.activity
    }

    pub fn restore(&mut self, v: &View) {
        self.focus = v.focus.clone();
        self.anchor = v.anchor.clone().map(|a| (a, v.anchor_off));
    }

    /// Is block `b` folded in this view? The reader's own choice (`View::folds`), else its
    /// default (`components::starts_folded`: a section's `folded` field or its work all
    /// finished, a node's `folded` field), or for a section, stale (`staleness`). The one answer the list, the box rows and the fold key read, so
    /// a toggle never disagrees with what is drawn.
    pub fn folded(&self, view: &View, state: &State, b: &Block) -> bool {
        Self::fold_of(view, state, &self.staleness.sections, b)
    }

    /// A stale block's note: `◷ <age>` of its `as_of` at `wall`, or `◷ no as_of` where it has
    /// none the pane can read. None for a block that is not stale, for a section, whose header
    /// says it instead, and for a graph and its nodes (see `stale_age`).
    fn stale_note(&self, b: &Block, wall: f64) -> Option<String> {
        if matches!(b.kind.as_str(), "section" | "graph" | "node") {
            return None;
        }
        self.stale_age(b, wall)
    }

    /// `◷ <age>` of a stale block, any kind; None for a fresh one. A node draws it in its note
    /// column (`components::draw_node`, from `_age`): a graph's counts are columns shared by
    /// all its rows, so neither the graph nor a node gives up cells at its right end.
    fn stale_age(&self, b: &Block, wall: f64) -> Option<String> {
        self.staleness.at.get(&b.id).map(|at| match at {
            Some(t) => format!("◷ {}", components::age_short(wall - t)),
            None => "◷ no as_of".to_string(),
        })
    }

    /// The cells block `b` gives up at its right end for a note: its own note's width and a
    /// blank. A table and its rows give up nothing: one stale row narrowed every row of its table
    /// (8 cells at 46, which turned a watched table into two-line cards), so a row's note is drawn
    /// over its own right end, its age column, instead.
    fn stale_reserve(&self, doc: &Doc, b: &Block, wall: f64) -> u16 {
        let of = |x: &Block| self.stale_note(x, wall).map(|n| width(&n) as u16 + 1).unwrap_or(0);
        let table = match b.kind.as_str() {
            "table" => Some(b),
            "tr" => doc.parent_of(&b.id).filter(|t| t.kind == "table"),
            _ => None,
        };
        match table {
            Some(_) => 0,
            None => of(b),
        }
    }

    /// How many stale blocks that are not containers a section holds, its tables' rows included
    /// and a section inside it not (that one's header counts its own): its `◷ N stale`.
    fn stale_count(&self, b: &Block) -> usize {
        fn go(bs: &[Block], at: &HashMap<String, Option<f64>>) -> usize {
            bs.iter()
                .filter(|c| !matches!(c.kind.as_str(), "section" | "tabs"))
                .map(|c| usize::from(c.children.is_empty() && at.contains_key(&c.id)) + go(&c.children, at))
                .sum()
        }
        go(&b.children, &self.staleness.at)
    }

    /// A stale section's age: from the time its own staleness counts from (`doc::Clock::own`, the
    /// freshest `as_of` in it) when its own clock made it stale, else from the youngest stale
    /// `as_of` in it; `no as_of` when none in it can be read.
    fn section_age(&self, b: &Block, wall: f64) -> String {
        self.section_stale_since(b).map(|t| components::age_short(wall - t)).unwrap_or_else(|| "no as_of".into())
    }

    /// The time a stale section's age counts from (`section_age`), None when none can be read.
    fn section_stale_since(&self, b: &Block) -> Option<f64> {
        let mut young: Option<f64> = self.staleness.at.get(&b.id).copied().flatten();
        if young.is_none() {
            walk(std::slice::from_ref(b), &mut |x, _, _| {
                if let Some(Some(t)) = self.staleness.at.get(&x.id) {
                    young = Some(young.map_or(*t, |y| y.max(*t)));
                }
            });
        }
        young
    }

    /// `folded`, for the walks that cannot borrow the scene.
    fn fold_of(view: &View, state: &State, stale: &HashSet<String>, b: &Block) -> bool {
        view.folds.get(&b.id).copied().unwrap_or_else(|| components::starts_folded(state, b) || (b.kind == "section" && stale.contains(&b.id)))
    }

    // the frame's inputs, passed straight through from its one caller; a struct for them would be built once and taken apart once
    #[allow(clippy::too_many_arguments)]
    fn flatten(&mut self, doc: &Doc, view: &View, state: &State, now: f64, m: Motion, first_frame: bool, delivered: u64, iw: u16) -> Vec<Item> {
        let t = self.retained.timings;
        // which blocks are logically visible (not inside a folded section)
        let mut logical: HashSet<String> = HashSet::new();
        // a recursive walk: all but the blocks and `hidden` pass unchanged down the tree, as in `go` below
        #[allow(clippy::too_many_arguments)]
        fn vis_walk(bs: &[Block], view: &View, state: &State, stale: &HashSet<String>, hidden: bool, out: &mut HashSet<String>) {
            for b in bs {
                if !hidden {
                    out.insert(b.id.clone());
                }
                // a tabs component: its strip stands for its sections' headers, and only the
                // section on show has its content in the list
                if b.kind == "tabs" {
                    if let Some(on) = subtab_active(b, view) {
                        vis_walk(&on.children, view, state, stale, hidden, out);
                    }
                    continue;
                }
                let folded = Scene::fold_of(view, state, stale, b);
                vis_walk(&b.children, view, state, stale, hidden || folded, out);
            }
        }
        vis_walk(&doc.blocks, view, state, &self.staleness.sections, false, &mut logical);
        // a graph lays out at most depmap::MAX_ROWS of its nodes: the rest leave the list, and
        // its last row counts them
        walk(&doc.blocks, &mut |b, _, _| {
            if b.kind == "graph" && logical.contains(&b.id) {
                let fold = |n: &Block| view.folds.get(&n.id).copied().unwrap_or_else(|| components::starts_folded(state, n));
                let l = crate::depmap::layout(b, &fold, None);
                if l.more > 0 {
                    let kept: HashSet<&str> = l.rows.iter().map(|r| r.id.as_str()).collect();
                    walk(&b.children, &mut |n, _, _| {
                        if !kept.contains(n.id.as_str()) {
                            logical.remove(&n.id);
                        }
                    });
                }
            }
        });
        // a tab of a tabs component was switched: the content swaps, nothing eases
        let switched = self.subtabs_last != view.subtabs;
        if switched {
            self.subtabs_last = view.subtabs.clone();
            self.vis.clear();
        }
        if !first_frame && !switched {
            for id in logical.difference(&self.visible_last) {
                // shown by an unfold (inserted blocks already reveal through the retained tree)
                if self.retained.get(id).map(|n| n.reveal.done(now, m)).unwrap_or(false) {
                    self.vis.insert(id.clone(), Tween::new(0.0, 1.0, now, t.open, Easing::EaseOut));
                }
            }
            for id in self.visible_last.difference(&logical) {
                if doc.find(id).is_some() {
                    let cur = self.vis.get(id).map(|v| v.value(now, m)).unwrap_or(1.0);
                    self.vis.insert(id.clone(), Tween::new(cur, 0.0, now, t.close, Easing::EaseIn));
                }
            }
        }
        self.visible_last = logical.clone();
        let mut items = Vec::new();
        let vis = &self.vis;
        // the bordered sections each item sits in, outermost first, each with its depth
        let mut boxes: HashMap<String, Vec<(String, usize)>> = HashMap::new();
        fn boxed_in(bs: &[Block], depth: usize, view: &View, chain: &mut Vec<(String, usize)>, out: &mut HashMap<String, Vec<(String, usize)>>) {
            for b in bs {
                if !chain.is_empty() {
                    out.insert(b.id.clone(), chain.clone());
                }
                if b.kind == "tabs" {
                    // the section on show has no header, so no box: its children are the strip's
                    if let Some(on) = subtab_active(b, view) {
                        boxed_in(&on.children, depth + 1, view, chain, out);
                    }
                    continue;
                }
                if matches!(b.kind.as_str(), "columns" | "stops") {
                    // adds no depth: its cells sit where it does
                    boxed_in(&b.children, depth, view, chain, out);
                    continue;
                }
                if b.kind == "table" && !chain.is_empty() {
                    out.insert(format!("~foot-{}", b.id), chain.clone());
                }
                let bordered = b.kind == "section" && components::boxed(b);
                if bordered {
                    chain.push((b.id.clone(), depth));
                    out.insert(format!("~end-{}", b.id), chain.clone());
                }
                boxed_in(&b.children, depth + 1, view, chain, out);
                if bordered {
                    chain.pop();
                }
            }
        }
        boxed_in(&doc.blocks, 0, view, &mut Vec::new(), &mut boxes);
        self.boxes = boxes;
        // the cell of a `columns` block each block sits in: every block of a cell, the cell's
        // own block first, at the depth the block has (it adds none)
        fn cells_in(bs: &[Block], depth: usize, view: &View, out: &mut HashMap<String, CellOf>) {
            for b in bs {
                if b.kind == "tabs" {
                    if let Some(on) = subtab_active(b, view) {
                        cells_in(&on.children, depth + 1, view, out);
                    }
                    continue;
                }
                if b.kind != "columns" {
                    cells_in(&b.children, depth + (b.kind != "stops") as usize, view, out);
                    continue;
                }
                // a board edited by hand may hold what rule 3 refuses: that block stacks
                let mut ok = true;
                walk(&b.children, &mut |x, _, _| ok &= !crate::doc::NOT_IN_COLUMNS.contains(&x.kind.as_str()));
                let min =
                    b.num("min").map(|m| m.clamp(crate::doc::COLUMNS_MIN.0, crate::doc::COLUMNS_MIN.1) as u16).unwrap_or(crate::doc::COLUMNS_MIN.2);
                let weights = crate::doc::columns_weights(b);
                let words = b.children.iter().all(|c| c.kind == "text");
                for (idx, c) in b.children.iter().enumerate() {
                    let cell = |root: bool| CellOf { col: b.id.clone(), depth, min, weights, n: b.children.len(), idx, root, ok, split: None, words };
                    walk(std::slice::from_ref(c), &mut |x, _, _| {
                        out.insert(x.id.clone(), cell(x.id == c.id));
                        if x.kind == "section" && components::boxed(x) {
                            out.insert(format!("~end-{}", x.id), cell(false));
                        }
                    });
                }
            }
        }
        let mut cells = HashMap::new();
        cells_in(&doc.blocks, 0, view, &mut cells);
        self.cells = cells;
        // a recursive walk: all but the blocks, depth and level pass unchanged down the tree,
        // and a struct for them would be built once and only ever read here
        #[allow(clippy::too_many_arguments)]
        fn go(
            bs: &[Block],
            depth: usize,
            level: usize,
            view: &View,
            state: &State,
            stale: &HashSet<String>,
            logical: &HashSet<String>,
            vis: &HashMap<String, Tween<f32>>,
            now: f64,
            m: Motion,
            out: &mut Vec<Item>,
        ) {
            for (i, b) in bs.iter().enumerate() {
                let shown = logical.contains(&b.id) || vis.get(&b.id).map(|v| !v.done(now, m)).unwrap_or(false);
                if !shown {
                    continue;
                }
                if matches!(b.kind.as_str(), "columns" | "stops") {
                    // no row of its own: its cells are listed in its place, at its depth (rule 2:
                    // stacked, it is exactly its children written there). A trail's stops likewise
                    go(&b.children, depth, level, view, state, stale, logical, vis, now, m, out);
                    continue;
                }
                if b.kind == "tabs" {
                    // the strip is the item; the section on show contributes its children only
                    out.push(Item { id: b.id.clone(), kind: Kind::Block { depth, folded: false, level: 0, gap: false }, focusable: true });
                    if let Some(on) = subtab_active(b, view) {
                        go(&on.children, depth + 1, 0, view, state, stale, logical, vis, now, m, out);
                    }
                    continue;
                }
                let folded = Scene::fold_of(view, state, stale, b);
                let bullet = b.kind == "bullet";
                out.push(Item {
                    id: b.id.clone(),
                    kind: Kind::Block { depth, folded, level, gap: bullet && level == 0 && i > 0 && !b.children.is_empty() },
                    // (a table's own item is its header: its rows, `tr`, take the focus; a timeline's item is its chart: its spans take it)
                    // (a graph's item is its legend: its nodes take the focus)
                    // (a paragraph or bullet with a `target` opens it; a code block takes the focus to be copied)
                    // (a kind behind the trait answers for itself: kinds.rs `Kind::focusable`)
                    focusable: crate::kinds::focusable(b).unwrap_or_else(|| {
                        !(matches!(b.kind.as_str(), "text" | "bullet" | "table" | "runs" | "timeline" | "meter" | "graph")
                            || b.kind == "diff" && b.flag("bare"))
                            || (matches!(b.kind.as_str(), "text" | "bullet") && b.opt("target").is_some())
                    }),
                });
                // a table's rows in the order the reader sorted them (or the board declares)
                match Some(b).filter(|b| b.kind == "table").and_then(|b| components::table_order(b, &view.sorts)) {
                    Some(order) => order
                        .iter()
                        .for_each(|&i| go(std::slice::from_ref(&b.children[i]), depth + 1, 0, view, state, stale, logical, vis, now, m, out)),
                    None => go(&b.children, depth + 1, if bullet { level + 1 } else { 0 }, view, state, stale, logical, vis, now, m, out),
                }
                if b.kind == "section" && components::boxed(b) {
                    out.push(Item { id: format!("~end-{}", b.id), kind: Kind::BoxEnd(b.id.clone()), focusable: false });
                }
                // a table's totals, under its last row while its rows show
                if b.kind == "table" && !folded && components::has_totals(b) {
                    out.push(Item { id: format!("~foot-{}", b.id), kind: Kind::TableFoot(b.id.clone(), depth), focusable: false });
                }
            }
        }
        go(&doc.blocks, 0, 0, view, state, &self.staleness.sections, &logical, vis, now, m, &mut items);
        // ghosts of removed blocks, after their old predecessor
        for (gi, gh) in self.ghosts.iter().enumerate() {
            // no predecessor: it was the first block. A predecessor that isn't listed (folded away
            // since) leaves the ghost nowhere to be, so it isn't drawn
            let mut at = match &gh.after {
                None => 0,
                Some(a) => match items.iter().position(|i| &i.id == a) {
                    Some(p) => p + 1,
                    None => continue,
                },
            };
            // the boxes the ghost was in: those of its predecessor, and the predecessor itself
            // when that is a bordered section, less any the ghost was not deep enough to be inside
            let mut chain: Vec<(String, usize)> = gh.after.as_ref().and_then(|a| self.boxes.get(a)).cloned().unwrap_or_default();
            if let Some(a) = gh.after.as_ref().filter(|a| doc.find(a).map(|b| b.kind == "section" && components::boxed(b)).unwrap_or(false)) {
                chain.extend(self.boxes.get(&format!("~end-{a}")).and_then(|c| c.last()).cloned());
            }
            chain.retain(|(_, sdepth)| *sdepth < gh.depth);
            // a ghost from after a box, whose predecessor is inside it, goes under the box's
            // bottom border, not above it
            let outside = |it: &Item| match &it.kind {
                Kind::BoxEnd(sid) => !chain.iter().any(|(c, _)| c == sid),
                _ => false,
            };
            while at < items.len() && outside(&items[at]) {
                at += 1;
            }
            if !chain.is_empty() {
                self.boxes.insert(gh.block.id.clone(), chain);
            }
            // a removed block collapses in the column of the block before it
            if let Some(c) = gh.after.as_ref().and_then(|a| self.cells.get(a)).filter(|c| c.depth <= gh.depth) {
                self.cells.insert(gh.block.id.clone(), CellOf { root: false, ..c.clone() });
            }
            // ghosts that share a predecessor (a section and its children) keep their old order
            while at < items.len() && matches!(items[at].kind, Kind::Ghost(j) if j < gi) {
                at += 1;
            }
            items.insert(at, Item { id: gh.block.id.clone(), kind: Kind::Ghost(gi), focusable: false });
        }
        // how many blocks still carry a change bar since sulin last looked, shown as a count in
        // the header (a divider row made the content jump). Latched: it appears only once a
        // change has gone unseen for UNSEEN_TAG seconds, so a change that lands while he is
        // watching (a handler every 5 s) never blinks it; then it stays until the bars have faded
        let bars = if view.seen_at.is_empty() {
            0
        } else {
            items
                .iter()
                .filter(|it| matches!(it.kind, Kind::Block { .. }) && self.retained.get(&it.id).map(|n| n.change.is_some()).unwrap_or(false))
                .count()
        };
        if self.retained.any_unseen() {
            let t0 = *self.unseen_t.get_or_insert(now);
            if now - t0 >= UNSEEN_TAG {
                self.tag_on = true;
            }
        } else {
            self.unseen_t = None;
        }
        if bars == 0 {
            self.tag_on = false;
        }
        self.unseen_n = if self.tag_on { bars } else { 0 };
        // decisions whose component its author removed stay visible until acknowledged
        let ids: HashSet<String> = doc.ids().into_iter().collect();
        // only sulin's: the author's own status on a row it removed is nothing he decided
        let orphans: Vec<String> = state
            .decisions
            .iter()
            .filter(|(k, d)| !ids.contains(*k) && !k.is_empty() && !k.contains('#') && crate::who::is_human(&d.by) && d.seq > delivered)
            .map(|(k, _)| k.clone())
            .collect();
        // the work overview's subagents, after the recap: a header, and unless folded a row each
        if !self.agents.is_empty() {
            let mut rows = vec![Item { id: "~agents".into(), kind: Kind::AgentsHead, focusable: false }];
            let running = self.agents.iter().any(|g| g.done() < g.agents.len());
            if !self.agents_folded.unwrap_or(!running) {
                for (gi, g) in self.agents.iter().enumerate() {
                    if g.agents.len() > 1 {
                        rows.push(Item { id: format!("~agent-g{gi}"), kind: Kind::AgentGroup(gi), focusable: false });
                    }
                    for (ai, a) in g.agents.iter().enumerate() {
                        rows.push(Item { id: format!("~agent-{}", a.id), kind: Kind::AgentRow(gi, ai), focusable: false });
                    }
                }
            }
            for (i, r) in rows.into_iter().enumerate() {
                items.insert(i, r);
            }
        }
        if self.recap.is_some() {
            items.insert(0, Item { id: "~recap".into(), kind: Kind::Recap, focusable: false });
        }
        if !orphans.is_empty() {
            items.push(Item { id: "~orphans".into(), kind: Kind::OrphanHead(orphans.len()), focusable: false });
            for o in orphans {
                items.push(Item { id: format!("~orphan-{o}"), kind: Kind::Orphan(o), focusable: false });
            }
        }
        match Spread::of(doc, iw) {
            Some(s) => self.spread_items(doc, items, s),
            None => {
                if iw >= SPREAD_MIN {
                    self.stops_beside(&doc.blocks, 0, iw);
                }
                items
            }
        }
    }

    /// A trail in a wide pane: each stop's words, and the code it is about on the same rows at
    /// their right, where all of it fits there. The words of every stop then follow one another
    /// down the left, which is the argument, and the code is beside the sentence that needs it.
    fn stops_beside(&mut self, bs: &[Block], depth: usize, iw: u16) {
        for b in bs {
            let flat = matches!(b.kind.as_str(), "columns" | "stops");
            if b.kind == "stop" {
                let left = crate::stops::words_end(depth);
                let held: Vec<&Block> = b.children.iter().filter(|c| c.kind != "stop").collect();
                let need = held.iter().map(|c| crate::stops::held_width(c)).max();
                let k = self.boxes.get(&b.id).map_or(0, |c| c.len());
                let room = iw.saturating_sub(left + STOP_GAP + 3 * k as u16) as usize;
                if need.is_some_and(|need| need <= room) {
                    let cell = |idx, root| CellOf {
                        col: format!("~stop-{}", b.id),
                        depth: depth + idx,
                        min: 0,
                        weights: (1, 1),
                        n: 2,
                        idx,
                        root,
                        ok: true,
                        split: Some((left, STOP_GAP)),
                        words: false,
                    };
                    self.cells.insert(b.id.clone(), cell(0, true));
                    for c in held {
                        walk(std::slice::from_ref(c), &mut |x, _, _| {
                            self.cells.insert(x.id.clone(), cell(1, x.id == c.id));
                        });
                    }
                }
            }
            self.stops_beside(&b.children, depth + !flat as usize, iw);
        }
    }

    /// A board's items in its two columns (`Spread`): the left column's, then the right's, each
    /// in the board's order, so the focus runs down one column and then the other.
    fn spread_items(&mut self, doc: &Doc, items: Vec<Item>, s: Spread) -> Vec<Item> {
        let mut root: HashMap<&str, usize> = HashMap::new();
        for b in &doc.blocks {
            let side = s.side.get(&b.id).copied().unwrap_or(0);
            walk(std::slice::from_ref(b), &mut |x, _, _| {
                root.insert(x.id.as_str(), side);
            });
        }
        let (mut cols, mut last): ([Vec<Item>; 3], usize) = Default::default();
        for it in items {
            let of = match &it.kind {
                Kind::BoxEnd(id) | Kind::TableFoot(id, _) => id.as_str(),
                // a block on its way out leaves from the column it was in
                Kind::Ghost(_) => "",
                _ => it.id.as_str(),
            };
            let side = match (&it.kind, root.get(of)) {
                (_, Some(&side)) => side,
                (Kind::Ghost(_), None) => last,
                // the recap, the workers, the decisions left over: words
                _ => 0,
            };
            last = side;
            cols[side].push(it);
        }
        let split = Some((s.split.0, SPREAD_GAP));
        for (idx, col) in cols.iter().enumerate().take(2) {
            for (i, it) in col.iter().enumerate() {
                let (root, col) = (i == 0, "~board".to_string());
                self.cells.insert(it.id.clone(), CellOf { col, depth: 0, min: 0, weights: (1, 1), n: 2, idx, root, ok: true, split, words: false });
            }
        }
        cols.into_iter().flatten().collect()
    }

    pub fn frame(&mut self, inp: &Input) -> Frame {
        // the board as it stands at the wall clock: a block past its `expires` is not drawn, and
        // goes as a removed block does (its row collapses, the focus moves on)
        let pruned = crate::doc::unexpired(inp.doc, inp.wall);
        self.expired_key = pruned.as_ref().map(|(d, _)| crate::util::fnv64(d.ids().join(" ").as_bytes())).unwrap_or(0);
        self.expired = pruned.as_ref().map(|(_, lost)| lost.clone()).unwrap_or_default();
        let inp = &Input { doc: pruned.as_ref().map(|(d, _)| d).unwrap_or(inp.doc), ..*inp };
        let m = inp.cfg.motion();
        let now = inp.now;
        let p = &EVERFOREST;
        let (w, h) = (inp.w.max(20), inp.h.max(8));
        let mut g = Grid::new(w, h);
        let a = g.area();
        // the pane's pen: everything below writes on its ground or lends another from it
        let mut pen = Pen::new(&mut g, a, p.bg0, a);
        let mut wake = Wake::default();
        // the next block to expire goes on time, with no key pressed
        if let Some(at) = crate::doc::next_expiry(&inp.doc.blocks, inp.wall) {
            wake.at(now + (at - inp.wall));
        }
        // what is stale on the board as drawn, and the next block to turn stale, on time: a
        // block is stale once the clock is past its moment, so the wake lands just after it
        self.staleness = crate::doc::staleness(inp.doc, inp.wall);
        self.muted = crate::doc::muted(inp.doc);
        if let Some(at) = self.staleness.next {
            wake.at(now + (at - inp.wall) + 0.001);
        }
        let first_frame = self.visible_last.is_empty() && self.item_pos.is_empty();
        self.set_doc(inp.doc, inp.state, now, m);

        // geometry
        let status_y = h - 1;
        let boxr = Rect::new(0, 0, w, h - 1);
        // no side or bottom border: a top rule carries the title, and the columns go to content
        let gx = 0u16; // gutter (change bars)
        let ix = 1u16; // item grid origin (caret column)
        let help_y = status_y.saturating_sub(1);
        // glance mode: a pane too narrow to read rows in is a strip of title bar and head
        let glance = inp.w < GLANCE_W;
        let mut head = head_lines(inp, &self.staleness);
        // the step in hand and what waits on him are the foot's to say, always and in one place;
        // the strip has no foot, so there they are the head's
        let (mut running, mut needs) = (None, None);
        if !glance {
            let mut take = |kind| head.iter().position(|l| l.kind == kind).map(|i| head.remove(i));
            running = take(HeadKind::Running);
            needs = take(HeadKind::Needs);
        }
        self.needs = needs.as_ref().map(|l| l.ids.clone()).unwrap_or_default();
        // glance mode has no foot: what is stale on the board closes the head, grey
        if glance {
            let n = stale_count(&inp.doc.blocks, inp.view, &self.staleness.at);
            if n > 0 {
                head.push(HeadLine {
                    kind: HeadKind::Stale,
                    text: format!("{n} stale"),
                    right: String::new(),
                    target: String::new(),
                    ids: Vec::new(),
                });
            }
        }
        // the artifact's reminders, above the key hints: wrapped to the width, but never more
        // than HINT_ROWS rows nor so many that the list is squeezed out. Glance mode and a short
        // pane have no room for them
        // the key hints under them, as far as they are known before the items are stacked (the
        // focus can still move): they say how many rows the help takes. Each key is said once:
        // a reminder for a key an action's button shows goes, and so does the pane's own hint
        // for a key the author described (a reviewer, 2026-12-16: `A approve • R rerun CI` stood
        // on two rows, and `enter open the review` again as `⏎ open`)
        let help_w = w.saturating_sub(4) as usize;
        let main_help = self.main_help(inp, glance);
        let planned = if main_help { self.help_pairs(inp, &[]) } else { Vec::new() };
        let shown: Vec<String> = planned.iter().filter(|x| x.act.is_some()).map(|x| key_name(&x.key)).collect();
        let reminders: Vec<String> = inp.doc.hints.iter().filter(|x| !hint_key(x).is_some_and(|k| shown.contains(&k))).cloned().collect();
        let described: Vec<String> = reminders.iter().filter_map(|x| hint_key(x)).collect();
        let mut hint_rows = if glance || h < 14 { Vec::new() } else { hint_flow(&reminders, help_w) };
        let hint_cap = HINT_ROWS.min((h as usize).saturating_sub(10) / 2).max(1);
        if hint_rows.len() > hint_cap {
            hint_rows.truncate(hint_cap);
            hint_rows.last_mut().unwrap().push((" …".into(), HintRun::Sep));
        }
        let hints_h = hint_rows.len() as u16;
        // the pane's hints for keys the reminders shown describe are the author's to word
        let described = if hints_h == 0 { Vec::new() } else { described };
        let help_cap = HELP_ROWS.min(((h as usize).saturating_sub(10) / 2).saturating_sub(hints_h as usize)).max(1);
        let planned: Vec<usize> = self.help_pairs(inp, &described).iter().map(HelpPair::width).collect();
        let help_h = if main_help { pair_rows(&planned, help_w, help_cap).len().max(1) as u16 } else { 1 };
        // the first of the help's rows; `help_y` is the last, the one every other strip takes
        let help_top = help_y.saturating_sub(help_h - 1);
        // the view without a head; the head's height is known only once the items are stacked
        // (it shows when they overflow), so until then last frame's stands in
        let vbot_full = if h >= 12 { help_top.saturating_sub(1 + hints_h) } else { boxr.bottom().saturating_sub(1) };
        // the first content row: under the title line and its spacer. A pane's tabs sit on the
        // title line itself, so a pane with tabs gives up no rows for them
        let top: u16 = 2;
        // the detail panel takes its place from the list: columns on the right of a wide pane,
        // rows at the bottom of a narrow one. The title bar, hints, keys and foot stay whole
        let panel = if inp.view.detail && !glance { crate::detail::place(w, h, top, vbot_full) } else { None };
        let panel_side = panel.map(|r| r.x > 0).unwrap_or(false);
        let lw = match panel {
            Some(r) if panel_side => r.x,
            _ => w,
        };
        let vbot_full = match panel {
            Some(r) if !panel_side => r.y,
            _ => vbot_full,
        };
        self.list_w = lw;
        let iw = lw.saturating_sub(2); // item grid width; content runs ix+1 .. lw-2
        if iw != self.heights_w {
            self.heights.clear();
            self.heights_w = iw;
        }
        let items = self.flatten(inp.doc, inp.view, inp.state, now, m, first_frame, inp.delivered, iw);
        self.view_top = top + self.head_h;
        self.view_h = vbot_full.saturating_sub(self.view_top);
        // what changed, for the title bar: how many blocks changed since he looked (latched in
        // flatten) and how long ago the doc last changed. The rev means nothing to him
        let age = parse_rfc3339(&inp.doc.updated).map(|u| inp.wall - u).unwrap_or(0.0);
        wake.every(now, age_pace(age));
        let (meta_new, meta_age) = match self.unseen_n {
            0 => (String::new(), ago(age)),
            n => (format!("{n} new"), components::age_short(age)),
        };
        let meta = if meta_new.is_empty() { format!(" {meta_age} ") } else { format!(" {meta_new} · {meta_age} ") };
        // where it doesn't fit (glance mode then says it under the head) the title takes its room
        let mut meta_fits = w > width(&meta) as u16 + 20;
        // tabs share the line with it: when they fit only without it, it goes before they
        // collapse
        let tabbed = self.tabs.len() > 1;
        if tabbed && meta_fits {
            let all = w.saturating_sub(4);
            if glance || !crate::tabs::fits(&self.tabs, all.saturating_sub(width(&meta) as u16 + 2)) {
                // collapsed, the chooser is followed by the tabs that have something to say:
                // they matter more than this tab's age, which goes whenever one does
                let says = self.tabs.iter().enumerate().any(|(i, t)| i != self.tab && (t.unseen > 0 || t.needs || t.failed));
                if (!glance && crate::tabs::fits(&self.tabs, all)) || says {
                    meta_fits = false;
                }
            }
        }

        // per-frame animated values handed to components
        let mut flash = HashMap::new();
        for (id, n) in &self.retained.nodes {
            if let Some(f) = &n.flash {
                flash.insert(id.clone(), f.value(now, m));
            }
        }
        let mut prog = HashMap::new();
        {
            let tmp_ctx_progress: Vec<(String, f32)> = {
                let empty = HashMap::new();
                let cx = self.ctx(inp, p, &empty, &empty);
                let mut v = Vec::new();
                walk(&inp.doc.blocks, &mut |b, _, _| {
                    if b.kind == "progress" {
                        let (d, t) = components::progress_counts(inp.doc, &cx, b);
                        let target = if t > 0 { d as f32 / t as f32 } else { b.num("value").unwrap_or(0.0) as f32 };
                        v.push((b.id.clone(), target));
                    }
                });
                v
            };
            for (id, target) in tmp_ctx_progress {
                let s = self.progress.entry(id.clone()).or_insert_with(|| Spring::new(target, SpringCfg::BOUNCY));
                s.set_target(target, now, m);
                if !s.settled(now, m) {
                    wake.fps(now, inp.cfg.fps);
                }
                prog.insert(id, s.value(now, m));
            }
        }

        // focus bookkeeping
        self.focusable = items.iter().filter(|i| i.focusable).map(|i| i.id.clone()).collect();
        self.order = items.iter().filter(|i| !i.id.starts_with('~')).map(|i| i.id.clone()).collect();
        if self.focus.as_ref().map(|f| !self.focusable.contains(f)).unwrap_or(true) {
            // the focused component disappeared: move to its nearest surviving neighbour
            let old = self.focus.take();
            let near = old.as_ref().and_then(|o| self.item_pos.get(o)).map(|&(y, _)| y);
            self.focus = match near {
                Some(y) => self.focusable.iter().min_by_key(|id| self.item_pos.get(*id).map(|&(iy, _)| (iy - y).abs()).unwrap_or(i32::MAX)).cloned(),
                None => self.focusable.first().cloned(),
            };
        }

        // the focused row draws in full (nothing on it is cut), so a move of the focus changes
        // two heights at once: the row left shrinks back to a line, the row entered grows. Both
        // snap, and the row entered keeps the screen row it had (`pin`), so the view doesn't
        // jump under the eye or the pointer
        let in_full = if inp.focused_pane { self.focus.clone() } else { None };
        let full_moved = in_full != self.in_full_last;
        let pin: Option<(String, i32)> =
            if full_moved { in_full.as_ref().and_then(|f| self.item_pos.get(f).map(|&(y, _)| (f.clone(), y - self.scroll))) } else { None };
        let full_was = std::mem::replace(&mut self.in_full_last, in_full.clone());
        // draw and stack the items
        // drafts of typed answers learn their width, and typing ends where its card lost the focus
        let boxes = &self.boxes;
        self.entry.fit_in(inp.doc, self.focus.as_deref(), inp.focused_pane, |id| box_place(boxes.get(id).map(|c| c.as_slice()).unwrap_or(&[]), iw).1);
        let mut drawn: Vec<(Item, components::Drawn, i32, u16)> = Vec::new();
        let mut y = 0i32;
        let mut new_pos = HashMap::new();
        // the first top-level block sits tight under the head, unless something of the pane's own
        // (the Agents block, a recap) is drawn above it: then it keeps its breathing room
        let mut first_top = matches!(items.first().map(|i| &i.kind), Some(Kind::Block { .. }) | None);
        // lanes, per section: its todos in order with the todos their `after` names (graph.rs)
        let mut graphs: HashMap<String, crate::graph::Row> = HashMap::new();
        walk(&inp.doc.blocks, &mut |b, _, _| {
            if b.kind == "section" {
                let nodes: Vec<(String, Vec<String>)> = crate::doc::cells_of(&b.children)
                    .into_iter()
                    .filter(|c| c.kind == "todo")
                    .map(|c| (c.id.clone(), crate::doc::row_links(c)))
                    .collect();
                graphs.extend(crate::graph::layout_linked(&nodes));
            }
        });
        // each graph block laid out once (depmap.rs): every drawn node's row, and the graph's
        // own columns, by id; the focus marks only while it draws in full
        let mut maps: HashMap<String, serde_json::Value> = HashMap::new();
        walk(&inp.doc.blocks, &mut |b, _, _| {
            if b.kind == "graph" {
                let fold = |n: &Block| inp.view.folds.get(&n.id).copied().unwrap_or_else(|| components::starts_folded(inp.state, n));
                maps.extend(crate::depmap::layout(b, &fold, in_full.as_deref()).maps(&b.id));
            }
        });
        // the trails: every stop's place on its line, and for what a stop holds (its rows, a box's
        // bottom, a table's totals) the stop it is in, with that stop's depth
        let places = crate::stops::places(inp.doc);
        let mut railed: HashMap<String, (&crate::stops::Place, usize)> = HashMap::new();
        fn rail_of<'a>(
            bs: &[Block],
            depth: usize,
            on: Option<(&'a crate::stops::Place, usize)>,
            places: &'a HashMap<String, crate::stops::Place>,
            out: &mut HashMap<String, (&'a crate::stops::Place, usize)>,
        ) {
            for b in bs {
                let flat = matches!(b.kind.as_str(), "columns" | "stops");
                let mine = places.get(&b.id).map(|p| (p, depth));
                if let (Some(r), None) = (on, mine) {
                    for id in [b.id.clone(), format!("~end-{}", b.id), format!("~foot-{}", b.id)] {
                        out.insert(id, r);
                    }
                }
                rail_of(&b.children, depth + !flat as usize, mine.or(on), places, out);
            }
        }
        if !places.is_empty() {
            rail_of(&inp.doc.blocks, 0, None, &places, &mut railed);
        }
        // where each item inside a bordered section sits in the item grid: its first column and
        // its width (the box's inside less a blank cell each side)
        let mut insets: HashMap<String, (u16, u16)> = HashMap::new();
        let mut prev_id = String::new();
        // what the item above was: none (this is the first), a folded box's bottom row, or
        // anything else drawn
        let mut prev_folded_end: Option<bool> = None;
        let stale_sections = self.staleness.sections.clone();
        let is_folded = |sid: &str| {
            inp.doc
                .find(sid)
                .map(|b| Scene::fold_of(inp.view, inp.state, &stale_sections, b))
                .unwrap_or_else(|| inp.view.folds.get(sid).copied().unwrap_or(false))
        };
        // a side-by-side row of a `columns` block being stacked: the block and the row, where
        // each column ends so far, the columns each side may paint, and the boxes around the
        // block with their first and last columns (the rows beside a shorter cell get their sides)
        struct Open {
            col: String,
            row: usize,
            top: i32,
            end: [i32; 2],
            spans: [(u16, u16); 2],
            // each side's last item so far is a folded box's bottom row
            folded: [bool; 2],
            outer: Vec<(String, u16, u16)>,
            // the row is a stop beside its code: the trail's line, drawn on beside a stop
            // shorter than its code
            rail: Option<(u16, vellum::trail::Rail)>,
        }
        let mut open: Option<Open> = None;
        let mut tracks: HashMap<String, (u16, u16)> = HashMap::new();
        let mut cell_rows = Vec::new();
        let focus_now = self.focus.clone();
        // what is drawn muted (doc.rs `muted`), but for a focused card: a card's focus is its
        // ring, which a muted card would quieten, so the card with the focus draws unmuted
        let muted_ids = self.muted.clone();
        let focus_card = focus_now.clone().filter(|f| {
            inp.focused_pane
                && inp
                    .doc
                    .find(f)
                    .is_some_and(|b| (b.kind == "question" && !components_resolved(inp, b)) || (b.kind == "section" && components::boxed(b)))
        });
        let mutes = |id: &str| muted_ids.contains(id) && focus_card.as_deref() != Some(id);
        // a muted box's sides beside a row: two cells, muted where they were drawn
        let mute_sides = |g: &mut Grid, around: &[(&str, u16, u16)], h: u16| {
            for (sid, left, right) in around {
                if mutes(sid) && !stale_sections.contains(*sid) {
                    for x in [*left, *right] {
                        vellum::mute::region(g, Rect::new(x, 0, 1, h), p.bg0, components::MUTE);
                    }
                }
            }
        };
        // a row of the grid ends under its taller cell; beside the shorter one, inside a card
        // around the block, a filler row each carries the card's sides down
        let close = |o: Open,
                     drawn: &mut Vec<(Item, components::Drawn, i32, u16)>,
                     tracks: &mut HashMap<String, (u16, u16)>,
                     rows: &mut Vec<(i32, i32, [(u16, u16); 2])>|
         -> i32 {
            let end = o.end[0].max(o.end[1]);
            rows.push((o.top, end, o.spans));
            for side in 0..2 {
                let short = (end - o.end[side]) as u16;
                let rail = o.rail.as_ref().filter(|_| side == 0);
                if short == 0 || (o.outer.is_empty() && rail.is_none()) {
                    continue;
                }
                let mut gg = Grid::new(iw, short);
                let a = gg.area();
                let mut pen = Pen::new(&mut gg, a, p.bg0, a);
                for (sid, left, right) in &o.outer {
                    if let Some(sb) = inp.doc.find(sid) {
                        let ring = components::section_ring(p, sb, inp.focused_pane && focus_now.as_deref() == Some(sid.as_str()));
                        let look = components::section_look(p, sb, 0, true, "", &ring);
                        for y in 0..short {
                            parts::section_row(&mut pen, *left, y, (right + 1).saturating_sub(*left), &look, 1, 3, now, m);
                        }
                    }
                }
                let outer: Vec<(&str, u16, u16)> = o.outer.iter().map(|(s, l, r)| (s.as_str(), *l, *r)).collect();
                mute_sides(pen.g, &outer, short);
                if let Some((x, rail)) = rail {
                    crate::stops::beside(pen.g, p, *x, rail);
                }
                let id = format!("~pad-{}-{}-{side}", o.col, o.row);
                tracks.insert(id.clone(), o.spans[side]);
                drawn.push((
                    Item { id, kind: Kind::Pad, focusable: false },
                    components::Drawn { grid: Some(gg), ..Default::default() },
                    o.end[side],
                    short,
                ));
            }
            end
        };
        for it in &items {
            // the cell of a `columns` block the item sits in, and whether that block is side by
            // side (rule 1): its two columns split the width the block has, which the boxes
            // outside it decide; the boxes inside the cell then nest inside the item's column
            let cell = self.cells.get(&it.id).cloned();
            let chain: &[(String, usize)] = self.boxes.get(&it.id).map(|c| c.as_slice()).unwrap_or(&[]);
            struct Track {
                k: usize,
                x: u16,
                w: u16,
                base: usize,
                side: usize,
                spans: [(u16, u16); 2],
                outer: Vec<(String, u16, u16)>,
            }
            let track = cell.as_ref().filter(|c| c.ok && c.n >= 2).and_then(|c| {
                let k = chain.iter().position(|(_, d)| *d >= c.depth).unwrap_or(chain.len());
                let (ox0, cw0, base0, around0) = box_place(&chain[..k], iw);
                let (wl, wr, gap) = match c.split {
                    Some((l, gap)) => (l, cw0.checked_sub(l + gap)?, gap),
                    // names beside their values: read across, so they stay near each other
                    None => column_widths(if c.words { cw0.min(ALONE_W) } else { cw0 }, COLUMNS_GAP, c.weights, c.min)
                        .map(|(l, r)| (l, r, COLUMNS_GAP))?,
                };
                let rx = ox0 + wl + gap;
                let side = c.idx % 2;
                let (x, w) = if side == 0 { (ox0, wl) } else { (rx, wr) };
                let outer = around0.iter().map(|(s, l, r)| (s.to_string(), *l, *r)).collect();
                // (the code at a stop's right starts at that column's own left edge)
                let base = if side == 1 && c.col.starts_with("~stop-") { c.depth } else { base0 };
                Some(Track { k, x, w, base, side, spans: [(0, ox0 + wl), (rx, iw)], outer })
            });
            // the boxes around this item: each one's id, first and last column; then the
            // item's own place inside the innermost, and the depth that box's content starts at
            let (ox, cw, base, mut around) = match &track {
                Some(t) => {
                    let (_, _, _, mut outer) = box_place(&chain[..t.k], iw);
                    let (ox, cw, base, inner) = box_place_in(&chain[t.k..], t.x, t.w, t.base);
                    outer.extend(inner);
                    (ox, cw, base, outer)
                }
                None => box_place(chain, iw),
            };
            let boxed = !around.is_empty() || track.is_some();
            // a box's own bottom row spans the box: it is not inside it
            let own_end = if matches!(it.kind, Kind::BoxEnd(_)) { around.pop() } else { None };
            let first_in_box = around.last().map(|(sid, _, _)| *sid == prev_id).unwrap_or(false);
            // the cell's own block, side by side, is drawn as a first block is: the two tops
            // line up, and the row takes the blank row above it a section there would have had
            // (rule 6)
            let cell_first = track.is_some() && cell.as_ref().is_some_and(|c| c.root);
            // an open box stands a row apart from whatever is drawn above it, except right
            // under its parent's header (the header leads into it), after a folded box (folded
            // boxes stack tight, and the folded one ends in its own border) and as the first
            // item of the board
            let under_parent = inp
                .doc
                .find(&prev_id)
                .map(|pb| pb.kind == "section" && crate::doc::cells_of(&pb.children).iter().any(|c| c.id == it.id))
                .unwrap_or(false);
            // under a row of cells, what was above is the cell that ends lowest (of two level,
            // folded only when both are): the cell listed last may be the shorter one
            let continues = |o: &Open| track.is_some() && cell.as_ref().is_some_and(|c| o.col == c.col && o.row == c.idx / 2);
            if let Some(o) = open.as_ref().filter(|o| !continues(o)) {
                let end = o.end[0].max(o.end[1]);
                prev_folded_end = Some((0..2).all(|s| o.end[s] < end || o.folded[s]));
            }
            let after_folded = prev_folded_end.replace(matches!(&it.kind, Kind::BoxEnd(sid) if is_folded(sid)));
            let open_gap = after_folded == Some(false) && !under_parent;
            let mut item_y = y;
            if let (Some(t), Some(c)) = (&track, &cell) {
                let row = c.idx / 2;
                if !open.as_ref().is_some_and(|o| o.col == c.col && o.row == row) {
                    if let Some(o) = open.take() {
                        y = close(o, &mut drawn, &mut tracks, &mut cell_rows);
                    }
                    let first = row == 0 && (first_top || first_in_box);
                    let roots = inp.doc.find(&c.col).map(|b| &b.children[(2 * row).min(b.children.len())..(2 * row + 2).min(b.children.len())]);
                    // a card there would stand a row apart (`open_gap`) unless folded, as folded
                    // cards stack tight; a plain header unless first, quiet, or a folded nested one
                    let gap = roots.unwrap_or(&[]).iter().any(|b| match b.kind.as_str() {
                        "section" if components::boxed(b) => {
                            open_gap && (!is_folded(&b.id) || !Scene::fold_of(inp.view, inp.state, &HashSet::new(), b))
                        }
                        "section" => !first && b.s("variant") != "quiet" && !(c.depth > t.base && is_folded(&b.id)),
                        _ => false,
                    });
                    y += gap as i32;
                    open = Some(Open {
                        col: c.col.clone(),
                        row,
                        top: y,
                        end: [y, y],
                        folded: [false; 2],
                        spans: t.spans,
                        outer: t.outer.clone(),
                        rail: None,
                    });
                }
                item_y = open.as_ref().map(|o| o.end[t.side]).unwrap_or(y);
            } else if let Some(o) = open.take() {
                y = close(o, &mut drawn, &mut tracks, &mut cell_rows);
                item_y = y;
            }
            if let Some(t) = &track {
                tracks.insert(it.id.clone(), t.spans[t.side]);
            }
            let box_gap = open_gap && !cell_first;
            prev_id.clone_from(&it.id);
            if boxed {
                insets.insert(it.id.clone(), (ox, cw));
            }
            let side_ring = |sid: &str| match inp.doc.find(sid) {
                Some(sb) => components::section_ring(p, sb, inp.focused_pane && self.focus.as_deref() == Some(sid)),
                None => Ring::Plain(p.bg3),
            };
            let mut cx = self.ctx(inp, p, &flash, &prog);
            // a row with a note at its right edge (drawn in the composite below) keeps its plot
            // in cells: a picture would have to give up its top row for the note to show
            if self.show_ids
                || self.sent.contains_key(&it.id)
                || self.stale_data.contains_key(&it.id)
                || self.staleness.at.contains_key(&it.id)
                || self.stale.iter().any(|(pre, _)| crate::store::owns(pre, &it.id))
            {
                cx.plots = Default::default();
            }
            // the rows that are no block's are as wide as the column they stand in
            let full_w = iw;
            let iw = if track.is_some() && it.id.starts_with('~') && !matches!(it.kind, Kind::BoxEnd(_)) { cw } else { iw };
            let d = match &it.kind {
                Kind::Block { depth, .. } if inp.doc.find(&it.id).map(|b| b.kind == "tabs").unwrap_or(false) => {
                    let d = self.draw_subtabs(inp, inp.doc.find(&it.id).unwrap(), iw, *depth, first_top);
                    if *depth == 0 {
                        first_top = false;
                    }
                    d
                }
                Kind::Block { depth, folded, level, gap } => {
                    let b = inp.doc.find(&it.id).unwrap();
                    let mut bb;
                    let b = if b.kind == "section" {
                        bb = b.clone();
                        bb.children.truncate(b.children.len());
                        bb.f.insert("_folded".into(), (*folded).into());
                        // a box folded only because it went stale keeps the gap it had open: going
                        // old must not pull it up against the row above
                        let stale_fold = *folded && !Scene::fold_of(inp.view, inp.state, &HashSet::new(), b);
                        bb.f.insert("_gap".into(), (box_gap && (!*folded || stale_fold) && components::boxed(b)).into());
                        if let Some(n) = self.expired.get(&b.id) {
                            bb.f.insert("_expired".into(), (*n).into());
                        }
                        let n = self.stale_count(b);
                        if n > 0 {
                            bb.f.insert("_stale".into(), n.into());
                        }
                        if self.staleness.sections.contains(&b.id) {
                            bb.f.insert("_stale_section".into(), self.section_age(b, inp.wall).into());
                        }
                        &bb
                    } else if b.kind == "bullet" {
                        bb = b.clone();
                        bb.f.insert("_level".into(), (*level).into());
                        bb.f.insert("_gap".into(), (*gap).into());
                        &bb
                    } else if let Some(m) = maps.get(&b.id).filter(|_| matches!(b.kind.as_str(), "graph" | "node")) {
                        // a graph's node: its row from the graph's layout
                        bb = b.clone();
                        bb.f.insert("_map".into(), m.clone());
                        // the focused part names the trails it is on
                        if self.focus.as_deref() == Some(b.id.as_str()) && !places.is_empty() {
                            let on: Vec<(&str, String)> = crate::stops::through(inp.doc, b).into_iter().map(|(s, l)| (s.id.as_str(), l)).collect();
                            bb.f.insert("_trails".into(), serde_json::json!(on));
                        }
                        if let Some(age) = self.stale_age(b, inp.wall).filter(|_| b.kind == "node") {
                            bb.f.insert("_age".into(), age.into());
                        }
                        &bb
                    } else if let Some(place) = places.get(&b.id) {
                        bb = b.clone();
                        bb.f.insert("_place".into(), place.json());
                        bb.f.insert("_outdated".into(), self.outdated.contains(&b.id).into());
                        &bb
                    } else if let Some(r) = graphs.get(&b.id) {
                        // a todo in a section with `after` edges: its lane cells and node links
                        bb = b.clone();
                        let cells: String = r.cells.iter().collect();
                        // each line cell's colour: its edge's two steps, one colour when they
                        // agree, else an OKLCH blend by how far along the edge the cell sits
                        // a stale step (resting on a struck claim) colours its lines red, like blocked
                        // sulin's own open step colours its lines pink (his colour), like next
                        let st_of = |id: &str| {
                            inp.doc
                                .find(id)
                                .map(|x| {
                                    let st = components::status_of(inp.state, x);
                                    if components::stale(inp.state, x) {
                                        "blocked".to_string()
                                    } else if components::yours(inp.state, x) && !matches!(st.as_str(), "done" | "skipped") {
                                        "next".to_string()
                                    } else {
                                        st
                                    }
                                })
                                .unwrap_or_default()
                        };
                        let colors: Vec<serde_json::Value> = r
                            .edges
                            .iter()
                            .map(|e| match e {
                                Some((from, to, t)) => {
                                    let (sf, st) = (st_of(from), st_of(to));
                                    let (a, z) = (components::status_color(p, &sf), components::status_color(p, &st));
                                    // grey (open) is a colour like any other: one colour when
                                    // the ends agree, else a blend held near each node and
                                    // turning through the middle (smoothstep)
                                    let c = if a == z { a } else { a.mix_lch(z, t * t * (3.0 - 2.0 * t)) };
                                    serde_json::json!(c.to_hex())
                                }
                                None => serde_json::Value::Null,
                            })
                            .collect();
                        bb.f.insert(
                            "_graph".into(),
                            serde_json::json!({"cells": cells, "colors": colors, "node": r.node, "u": r.up, "d": r.down, "l": r.left, "r": r.right}),
                        );
                        &bb
                    } else {
                        b
                    };
                    // stale: drawn still, narrower by its note (a table and its rows by the widest
                    // of theirs, so their columns stay in line), then widened back, cut to one
                    // line unless it has the focus, and greyed (`components::dim`)
                    let stale = self.staleness.at.contains_key(&b.id) || self.staleness.sections.contains(&b.id);
                    // the kinds that can be one line: drawn in their cut form (`Ctx::cut`: a
                    // wrapped text keeps its first line and ends in `…`), then cut to their first
                    // row below, which drops what the cut form does not (a row's detail)
                    let one_line = stale
                        && cx.focused != Some(b.id.as_str())
                        && crate::kinds::one_line_when_stale(&b.kind).unwrap_or(matches!(
                            b.kind.as_str(),
                            "row" | "status" | "todo" | "tr" | "link" | "decided" | "runs" | "text" | "bullet" | "claim"
                        ));
                    if stale {
                        cx.m = Motion { on: false, ..cx.m };
                        cx.cut = one_line;
                    }
                    // muted (done, less attention): still, as stale is, since motion is what
                    // draws the eye; drawn as it is, then quietened below
                    let muted = !stale && mutes(&b.id);
                    if muted {
                        cx.m = Motion { on: false, ..cx.m };
                    }
                    let reserve = self.stale_reserve(inp.doc, b, inp.wall);
                    let mut d =
                        components::draw(&cx, b, cw.saturating_sub(reserve), depth.saturating_sub(base), first_top || first_in_box || cell_first);
                    if reserve > 0 {
                        if let Some(src) = d.grid.take() {
                            let mut gg = Grid::new(cw, src.h);
                            let a = gg.area();
                            Pen::new(&mut gg, a, p.bg0, a).g.blit(&src, 0, src.h, 0, 0, a);
                            d.grid = Some(gg);
                        }
                    }
                    if stale {
                        if let Some(g) = d.grid.as_mut() {
                            if one_line && g.h > d.lead + 1 {
                                let mut gg = Grid::new(g.w, d.lead + 1);
                                let a = gg.area();
                                gg.blit(g, 0, d.lead + 1, 0, 0, a);
                                *g = gg;
                                d.buttons.retain(|bt| bt.1 <= d.lead);
                            }
                            components::dim(g, p);
                        }
                        d.tick = None;
                    }
                    if muted {
                        if let Some(g) = d.grid.as_mut() {
                            components::mute(g, p);
                        }
                        // a clock (a timer's seconds, an age) keeps its pace; frames do not
                        d.tick = d.tick.filter(|t| *t >= 1.0);
                    }
                    if *depth == 0 {
                        first_top = false;
                    }
                    d
                }
                // a folded box has no bottom border: its top border is one rule with straight
                // ends (components.rs `section_head`), and a second row under it drew an empty
                // box (until 2026-12-21). The item stays in the list with no rows, so what
                // follows a box still knows it came after one
                Kind::BoxEnd(sid) if is_folded(sid) => components::Drawn::default(),
                Kind::BoxEnd(sid) => {
                    // the bottom border of an open box
                    let mut gg = Grid::new(iw, 1);
                    let a = gg.area();
                    let mut pen = Pen::new(&mut gg, a, p.bg0, a);
                    if let (Some((_, left, right)), Some(b)) = (own_end, inp.doc.find(sid)) {
                        let ring = side_ring(sid);
                        let bw = (right + 1).saturating_sub(left);
                        parts::section_row(&mut pen, left, 0, bw, &components::section_look(p, b, 0, true, "", &ring), 1, 2, now, m);
                    }
                    // a stale card's bottom border is as grey as its top
                    if self.staleness.sections.contains(sid) {
                        components::dim(&mut gg, p);
                    }
                    components::Drawn { grid: Some(gg), ..Default::default() }
                }
                Kind::TableFoot(tid, depth) => match inp.doc.find(tid) {
                    Some(t) => components::draw_table_foot(&cx, t, cw, depth.saturating_sub(base)),
                    None => components::Drawn::default(),
                },
                Kind::Ghost(i) => {
                    let gh = &self.ghosts[*i];
                    components::draw(&cx, &gh.block, cw, gh.depth.saturating_sub(base), false)
                }
                Kind::Recap => {
                    // the recap the consumer wrote when he came back: grey, wrapped, with its time
                    let (text, when) = self.recap.clone().unwrap_or_default();
                    let lines = vellum::text::wrap(&text, iw.saturating_sub(4) as usize);
                    let mut gg = Grid::new(iw, lines.len() as u16 + 1);
                    let a = gg.area();
                    let mut pen = Pen::new(&mut gg, a, p.bg0, a);
                    pen.put(1, 0, "↺", Style::fg(p.blue).bold());
                    for (i, l) in lines.iter().enumerate() {
                        pen.put(3, i as u16, l, Style::fg(p.grey2).italic());
                    }
                    if !when.is_empty() {
                        let ww = width(&when) as u16;
                        let last = lines.last().map(|l| width(l) as u16 + 3).unwrap_or(3);
                        let y = if last + ww + 2 < iw { lines.len().saturating_sub(1) as u16 } else { lines.len() as u16 };
                        pen.put(iw.saturating_sub(ww + 1), y, &when, Style::fg(p.grey0));
                    }
                    components::Drawn { grid: Some(gg), ..Default::default() }
                }
                Kind::AgentsHead => {
                    // how many are at work, how many wait, how many are done: the three states
                    // the rows below tell apart
                    let (mut run, mut wait, mut done) = (0usize, 0usize, 0usize);
                    for ag in self.agents.iter().flat_map(|g| &g.agents) {
                        match ag.phase(inp.wall) {
                            crate::consumer::Phase::Done => done += 1,
                            crate::consumer::Phase::Waiting => wait += 1,
                            _ => run += 1,
                        }
                    }
                    let mut gg = Grid::new(iw, 2);
                    let a = gg.area();
                    let mut pen = Pen::new(&mut gg, a, p.bg0, a);
                    // a fold chevron like a section's: the block folds on a click, and by itself
                    // once nothing is running
                    let folded = self.agents_folded.unwrap_or(run + wait == 0);
                    let (ch, chc) = if folded { (icon::RIGHT, p.grey1) } else { (icon::DOWN, p.purple) };
                    pen.put(1, 1, ch, Style::fg(chc).bold());
                    pen.put(3, 1, icon::ROBOT, Style::fg(p.blue).bold());
                    let x = pen.put(
                        3 + components::TX,
                        1,
                        if self.agents_title.is_empty() { "Workers" } else { &self.agents_title },
                        Style::fg(p.green).bold(),
                    );
                    let counts: Vec<String> = [(run, "running"), (wait, "waiting"), (done, "done")]
                        .into_iter()
                        .filter(|(n, _)| *n > 0)
                        .map(|(n, l)| format!("{n} {l}"))
                        .collect();
                    pen.put(x + 2, 1, &counts.join(" · "), Style::fg(p.grey1));
                    components::Drawn { grid: Some(gg), buttons: vec![(0, 1, iw, "mg:agents".into())], ..Default::default() }
                }
                Kind::AgentGroup(gi) => {
                    let g = &self.agents[*gi];
                    let mut gg = Grid::new(iw, 1);
                    let a = gg.area();
                    let mut pen = Pen::new(&mut gg, a, p.bg0, a);
                    let label = format!("fan-out · {}/{} done", g.done(), g.agents.len());
                    let x = pen.put(3, 0, &label, Style::fg(p.grey2));
                    let bw = iw.saturating_sub(x + 4).min(20);
                    if bw > 4 {
                        parts::progress_bar(
                            &mut pen.on(p.bg2),
                            x + 2,
                            0,
                            bw,
                            g.done() as f32 / g.agents.len().max(1) as f32,
                            parts::Ramp { from: p.green, to: p.aqua },
                        );
                    }
                    components::Drawn { grid: Some(gg), ..Default::default() }
                }
                Kind::AgentRow(gi, ai) => {
                    // one worker in one line of aligned columns: glyph, who, phase, plan
                    // progress, elapsed. What it said along the way and its plan's step in hand
                    // show only when the row is opened (a click): the line says how far along it
                    // is, not what it is running
                    use crate::consumer::Phase;
                    let g = &self.agents[*gi];
                    let ag = &g.agents[*ai];
                    let ind: u16 = if g.agents.len() > 1 { 5 } else { 3 };
                    let cols = agent_cols(&self.agents, iw, inp.mouse);
                    // the phase is read from what the worker already carries (no file is touched):
                    // waiting begins with time passing, which no reload announces
                    let phase = ag.phase(inp.wall);
                    let wait = ag.waiting_for(inp.wall);
                    let open = self.agents_open.contains(&ag.id);
                    let tx = ind + components::TX;
                    let text_w = iw.saturating_sub(tx + 1).max(1) as usize;
                    let who = ag.name.clone();
                    let who_room = cols.phase_x.saturating_sub(tx + 2) as usize;
                    // opened: the lines under the row, each (node glyph, its color, text, text color)
                    let mut more: Vec<(Option<char>, Rgb, String, Rgb)> = Vec::new();
                    if open {
                        const SHOW: usize = 5;
                        /// Rows one of its notes may wrap to.
                        const NOTE_ROWS: usize = 3;
                        let capped = |t: &str| {
                            let mut rows = vellum::text::wrap(t, text_w);
                            if rows.len() > NOTE_ROWS {
                                rows.truncate(NOTE_ROWS);
                                let last = rows.pop().unwrap_or_default();
                                rows.push(format!("{}…", truncate(&last, text_w.saturating_sub(1)).trim_end_matches('…')));
                            }
                            rows
                        };
                        // what it was sent to do, when the row's name is its plan's or was cut
                        if who != ag.description || width(&who) > who_room {
                            more.extend(vellum::text::wrap(&ag.description, text_w).into_iter().map(|l| (None, p.bg0, l, p.grey2)));
                        }
                        // the step of its plan in hand
                        if let Some(pr) = ag.progress.as_ref().filter(|pr| !pr.current.is_empty() && !ag.finished) {
                            for (i, l) in vellum::text::wrap(&pr.current, text_w.saturating_sub(5).max(1)).into_iter().enumerate() {
                                more.push((None, p.bg0, format!("{}{l}", if i == 0 { "step " } else { "     " }), p.fg));
                            }
                        }
                        // its own words along the way (the high level), or one line of what kind
                        // of work it did; a finished agent's last note is its result
                        let mut chain: Vec<String> = if ag.notes.is_empty() {
                            vec![ag.summary.clone()].into_iter().filter(|x| !x.is_empty()).collect()
                        } else {
                            ag.notes.clone()
                        };
                        let result = if ag.finished && !ag.notes.is_empty() { chain.pop().unwrap_or_default() } else { String::new() };
                        let hidden = chain.len().saturating_sub(SHOW);
                        if hidden > 0 {
                            more.push((Some(crate::graph::V), p.grey1, format!("· {hidden} earlier"), p.grey1));
                        }
                        let n = chain.len() - hidden;
                        for (i, st) in chain[hidden..].iter().enumerate() {
                            let last = i + 1 == n;
                            let current = last && !ag.finished;
                            let r = crate::graph::Row { up: true, down: !last || !result.is_empty(), ..Default::default() };
                            for (k, l) in capped(st).into_iter().enumerate() {
                                let node = if k == 0 { Some(crate::graph::node_glyph(&r, !current)) } else { r.down.then_some(crate::graph::V) };
                                more.push((node, if current { p.yellow } else { p.blue }, l, if current { p.fg } else { p.grey2 }));
                            }
                        }
                        // only a finished agent has a result: wrapping an empty one still gave a
                        // row, a lone green node under a running agent's notes
                        for (k, l) in capped(&result).into_iter().enumerate().filter(|_| !result.is_empty()) {
                            let node =
                                (k == 0 && n > 0).then(|| crate::graph::node_glyph(&crate::graph::Row { up: true, ..Default::default() }, true));
                            more.push((node, p.green, l, p.fg));
                        }
                    }
                    let mut gg = Grid::new(iw, 1 + more.len() as u16);
                    let a = gg.area();
                    let mut pen = Pen::new(&mut gg, a, p.bg0, a);
                    // the glyph: a check once finished, a still pause while it waits, else the
                    // spinner, whose frames go through `tick` so the motion and on-screen filter
                    // below applies to it like any other row
                    let (gl, gc, spin) = match phase {
                        Phase::Done => (icon::DONE.to_string(), p.green, None),
                        Phase::Waiting => (icon::PAUSE.to_string(), p.grey1, None),
                        _ => (parts::spinner(now, m).to_string(), p.yellow, Some(0.1)),
                    };
                    pen.put(ind, 0, &gl, Style::fg(gc).bold());
                    // the clocks on the row (elapsed, how long it has waited) at the pace an age
                    // changes; a running agent is looked at every half minute at least, so the
                    // turn to waiting shows without a reload
                    if !ag.finished {
                        let ran = ag.started.map(|s| inp.wall - s).unwrap_or(0.0);
                        wake.every(now, age_pace(wait.unwrap_or(ran).min(ran)).min(if wait.is_some() { 60.0 } else { 30.0 }));
                    }
                    let right = ag.took(inp.wall);
                    let mut buttons = vec![(0u16, 0u16, iw, format!("mg:agent/{}", ag.id))];
                    // the time is right-aligned in a slot of fixed width, so the stop buttons of
                    // rows with "45s" and "1h04" sit in one column
                    const TIME_SLOT: u16 = 5;
                    let tw = width(&right) as u16;
                    pen.put(iw.saturating_sub(tw + 1), 0, &right, Style::fg(p.grey1));
                    let mut edge = iw.saturating_sub(tw.max(TIME_SLOT) + 1);
                    if !ag.finished && inp.mouse {
                        let bx = edge.saturating_sub(8);
                        let e = parts::tag(&mut pen, bx, 0, " stop ", p.red);
                        buttons.insert(0, (bx, 0, e - bx, format!("mg:stopagent/{}", ag.id)));
                        edge = bx;
                    }
                    // who: a label, cut to its column (opened, the row says it in full)
                    pen.put(tx, 0, &truncate(&who, who_room.min(edge.saturating_sub(tx + 1) as usize)), Style::fg(p.fg).bold());
                    // the phase word, in its phase's color: the kinds of work read apart down the
                    // column. Waiting is dim (nothing is happening) and says for how long
                    let (word, pc) = match phase {
                        Phase::Planning => (phase.label().to_string(), p.blue),
                        Phase::Coding => (phase.label().to_string(), p.yellow),
                        Phase::Testing => (phase.label().to_string(), p.aqua),
                        Phase::Reviewing => (phase.label().to_string(), p.orange),
                        Phase::Waiting => (format!("waiting {}", components::age_short(wait.unwrap_or(0.0))), p.grey1),
                        Phase::Done => (phase.label().to_string(), p.green),
                    };
                    // why it waits, when the worker says (`waiting 2m · retrying tests`): after
                    // the word on a row with no plan, after the plan's count on a row with one
                    // (the columns stay where they are), and only where the row has the room
                    let why = ag.waiting_why(inp.wall).map(|r| format!(" · {r}")).unwrap_or_default();
                    let plan = ag.progress.as_ref().filter(|_| cols.count_x + cols.count_w < edge);
                    let mut after_plan = "";
                    if cols.phase_x + (width(&word) as u16) < edge {
                        let x = pen.put(cols.phase_x, 0, &word, Style::fg(pc));
                        if plan.is_none() && !why.is_empty() && x + (width(&why) as u16) < edge {
                            pen.put(x, 0, &why, Style::fg(p.grey1));
                        } else {
                            after_plan = &why;
                        }
                    }
                    // the plan: a bar and done/total; an agent that keeps no plan shows neither
                    if let Some(pr) = plan {
                        let bar = pr.bar(AGENT_BAR_W as usize);
                        let full = bar.chars().filter(|c| *c == '▰').count();
                        let x = pen.put(cols.bar_x, 0, &"▰".repeat(full), Style::fg(if pr.done >= pr.total { p.green } else { p.grey2 }));
                        pen.put(x, 0, &"▱".repeat(AGENT_BAR_W as usize - full), Style::fg(p.bg4));
                        let x = pen.put(cols.count_x, 0, &format!("{}/{}", pr.done, pr.total), Style::fg(p.grey2));
                        if !after_plan.is_empty() && x + (width(after_plan) as u16) < edge {
                            pen.put(x, 0, after_plan, Style::fg(p.grey1));
                        }
                    }
                    for (i, (node, nc, text, tc)) in more.iter().enumerate() {
                        let y = 1 + i as u16;
                        if let Some(ch) = node {
                            let mut buf = [0u8; 4];
                            pen.put(ind, y, crate::graph::glyph(*ch, inp.cfg.graph_glyphs == "flog").encode_utf8(&mut buf), Style::fg(*nc).bold());
                        }
                        pen.put(tx, y, text, Style::fg(*tc));
                    }
                    components::Drawn { grid: Some(gg), buttons, tick: spin, ..Default::default() }
                }
                Kind::OrphanHead(n) => {
                    let mut gg = Grid::new(iw, 2);
                    let a = gg.area();
                    let mut pen = Pen::new(&mut gg, a, p.bg0, a);
                    let x = pen.put(1, 1, icon::WARN, Style::fg(p.yellow));
                    pen.put(x + 1, 1, &format!("Orphaned decisions ({n}): what you decided on was removed"), Style::fg(p.grey2).bold());
                    components::Drawn { grid: Some(gg), ..Default::default() }
                }
                Kind::Orphan(id) => {
                    let mut gg = Grid::new(iw, 1);
                    let a = gg.area();
                    let mut pen = Pen::new(&mut gg, a, p.bg0, a);
                    let d = &inp.state.decisions[id];
                    pen.put(3, 0, &format!("{id}  {} {}", d.kind, d.value), Style::fg(p.grey1));
                    components::Drawn { grid: Some(gg), ..Default::default() }
                }
                // (filler rows are made by `close`, never listed)
                Kind::Pad => components::Drawn::default(),
            };
            let iw = full_w;
            // the rows a block brings beside its own (a box's bottom border, a table's totals, a
            // block on its way out) are muted with it; a block's own rows were muted above
            let mut d = d;
            let muted_with = match &it.kind {
                Kind::BoxEnd(sid) => mutes(sid) && !self.staleness.sections.contains(sid),
                Kind::TableFoot(tid, _) => mutes(tid) && !self.staleness.at.contains_key(tid),
                // a tabs block draws its own way (`draw_subtabs`), past the branch that mutes blocks
                Kind::Block { .. } if inp.doc.find(&it.id).is_some_and(|b| b.kind == "tabs") => {
                    mutes(&it.id) && !self.staleness.at.contains_key(&it.id)
                }
                Kind::Ghost(i) => self.ghosts[*i].block.f.get("muted").and_then(|v| v.as_bool()).unwrap_or(false),
                _ => false,
            };
            if muted_with {
                if let Some(g) = d.grid.as_mut() {
                    components::mute(g, p);
                }
            }
            // a muted block's picture recedes with its cells: its pixels through the same
            // blend, on the picture's own ground (the focus tint's, when focused), kept while
            // the block keeps its picture
            if muted_with || (matches!(it.kind, Kind::Block { .. }) && mutes(&it.id) && !self.staleness.at.contains_key(&it.id)) {
                if let Some(pic) = d.picture.as_mut() {
                    let img = self
                        .muted_pictures
                        .entry(pic.image.id)
                        .or_insert_with(|| std::rc::Rc::new(vellum::mute::image(&pic.image, pic.ground, components::MUTE)))
                        .clone();
                    pic.image = img;
                }
            }
            // inside a bordered section: the block was drawn at the box's inner width; set it in
            // a row of the item grid's width, between the sides of every box around it
            if boxed {
                if let Some(src) = d.grid.take() {
                    let ends = own_end.is_some();
                    let mut gg = Grid::new(iw, src.h);
                    let a = gg.area();
                    let mut pen = Pen::new(&mut gg, a, p.bg0, a);
                    pen.g.blit(&src, 0, src.h, if ends { 0 } else { ox }, 0, a);
                    for (sid, left, right) in &around {
                        let (ring, bw) = (side_ring(sid), (right + 1).saturating_sub(*left));
                        if let Some(b) = inp.doc.find(sid) {
                            let look = components::section_look(p, b, 0, true, "", &ring);
                            for y in 0..src.h {
                                parts::section_row(&mut pen, *left, y, bw, &look, 1, 3, now, m);
                            }
                        }
                    }
                    mute_sides(pen.g, &around, src.h);
                    d.grid = Some(gg);
                    if !ends {
                        d.buttons.iter_mut().for_each(|bt| bt.0 += ox);
                    }
                }
            }
            // inside a stop of a trail: the trail's line runs on beside it
            // (not beside the code at a stop's right)
            let beside_stop = track.as_ref().is_some_and(|t| t.side == 1) && cell.as_ref().is_some_and(|c| c.col.starts_with("~stop-"));
            if let (Some((place, sdepth)), Some(g)) = (railed.get(&it.id).filter(|_| !beside_stop), d.grid.as_mut()) {
                let chain = self.boxes.get(&place.stop).map(|c| c.as_slice()).unwrap_or(&[]);
                let (ox, _, base, _) = match &track {
                    Some(t) => box_place_in(&chain[t.k.min(chain.len())..], t.x, t.w, t.base),
                    None => box_place(chain, iw),
                };
                let x = ox + components::indent(sdepth.saturating_sub(base)).saturating_sub(2 * place.level as u16);
                crate::stops::beside(g, p, x, &place.rail);
            }
            let nat = d.grid.as_ref().map(|g| g.h).unwrap_or(0);
            // animated height: a spring toward the natural height (a resolving card shrinks on it)
            let hs = self.heights.entry(it.id.clone()).or_insert_with(|| Spring::new(nat as f32, SpringCfg::GENTLE));
            if full_moved && (Some(&it.id) == in_full.as_ref() || Some(&it.id) == full_was.as_ref()) {
                *hs = Spring::new(nat as f32, SpringCfg::GENTLE);
            }
            hs.set_target(nat as f32, now, m);
            if !hs.settled(now, m) {
                wake.fps(now, inp.cfg.fps);
            }
            // a ghost draws only through its leaving node: once that is gone it has no height
            let gone = if matches!(it.kind, Kind::Ghost(_)) { 0.0 } else { 1.0 };
            // (a box's bottom row comes and goes with its section)
            // (and a table's totals row with its table)
            let shown_as = match &it.kind {
                Kind::BoxEnd(sid) => sid,
                Kind::TableFoot(tid, _) => tid,
                _ => &it.id,
            };
            let reveal = self.retained.get(shown_as).map(|n| n.reveal.value(now, m)).unwrap_or(gone)
                * self.vis.get(shown_as).map(|v| v.value(now, m)).unwrap_or(1.0);
            if self.vis.get(shown_as).map(|v| !v.done(now, m)).unwrap_or(false) {
                wake.fps(now, inp.cfg.fps);
            }
            let rows = ((hs.value(now, m).max(0.0) * reveal.clamp(0.0, 1.0)).round() as u16).min(nat.max(hs.value(now, m).ceil() as u16));
            let moved = self.moved.contains(&it.id);
            // a ghost's node is leaving; placing it would re-create it as present and the removed
            // block would never finish collapsing
            if !matches!(it.kind, Kind::Ghost(_)) {
                self.retained.place(&it.id, item_y, moved, now, m);
            }
            new_pos.insert(it.id.clone(), (item_y, rows));
            // sub-second ticks are spinner frames: none with motion off (the pane woke 10x/s for
            // a still glyph), and none for a block scrolled out of view. Clock ticks (>= 1 s) stay
            let on_screen = item_y + rows as i32 > self.scroll && item_y < self.scroll + self.view_h as i32;
            if let Some(t) = d.tick.filter(|&t| t >= 1.0 || (m.on && on_screen)) {
                wake.every(now, t);
            }
            // a stale block on screen, at the pace its age text changes; a section stale through
            // its rows alone has no `as_of` of its own there, and says the age `section_age` reads
            let since = match self.staleness.at.get(&it.id) {
                Some(t) => *t,
                None if self.staleness.sections.contains(&it.id) => inp.doc.find(&it.id).and_then(|b| self.section_stale_since(b)),
                None => None,
            };
            if let Some(t) = since.filter(|_| on_screen && matches!(it.kind, Kind::Block { .. })) {
                wake.every(now, components::age_tick(inp.wall - t));
            }
            if let Some(r) = &d.ring {
                r.wake(now, m, &mut wake);
            }
            let d_lead = d.lead;
            drawn.push((it.clone(), d, item_y, rows));
            match (&track, open.as_mut()) {
                (Some(t), Some(o)) => {
                    o.end[t.side] = item_y + rows as i32;
                    if let (Some(place), true) = (places.get(&it.id), o.col.starts_with("~stop-")) {
                        // the code starts on the row of the stop's title
                        o.end[1] = item_y + d_lead.min(rows) as i32;
                        let x = ox + components::indent(it.depth().saturating_sub(base)).saturating_sub(2 * place.level as u16);
                        o.rail = Some((x, place.rail.clone()));
                    }
                    o.folded[t.side] = matches!(&it.kind, Kind::BoxEnd(sid) if is_folded(sid));
                }
                _ => y = item_y + rows as i32,
            }
        }
        if let Some(o) = open.take() {
            y = close(o, &mut drawn, &mut tracks, &mut cell_rows);
        }
        self.insets = insets;
        self.tracks = tracks;
        self.cell_rows = cell_rows;
        self.moved.clear();
        self.vis.retain(|_, v| !v.done(now, m) || v.to > 0.5);
        self.item_pos = new_pos;
        self.total_h = y;

        // the pinned head: what the pane is for. The document's own purpose always shows, since
        // nothing in the list says it; one taken from the goal section only once that section can
        // scroll away. In glance mode the head is the content
        self.hits.clear();
        self.overlays.clear();
        let full_h = vbot_full.saturating_sub(top);
        // (a purpose line and its rule take two rows from the list: content that fits only
        // without them overflows with them)
        let own_purpose = head.first().map(|l| l.kind == HeadKind::Purpose && l.target.is_empty()).unwrap_or(false);
        if !glance && self.total_h <= full_h as i32 - if own_purpose { 2 } else { 0 } {
            head.retain(|l| l.kind == HeadKind::Purpose && l.target.is_empty());
        }
        // decisions that have not reached the consumer lead the head, folded or not; until
        // they have waited long enough to say so, the pane comes back when they will have
        if let Some(u) = &self.undelivered {
            match u.line(&self.consumer, inp.wall) {
                Some((text, warn)) => head.insert(
                    0,
                    HeadLine {
                        kind: if warn { HeadKind::Undelivered } else { HeadKind::Waiting },
                        text,
                        right: String::new(),
                        target: String::new(),
                        ids: Vec::new(),
                    },
                ),
                None if u.count > 0 && inp.wall <= u.due() => wake.at(now + (u.due() - inp.wall).max(0.0) + 0.1),
                None => {}
            }
        }
        let show_head = !head.is_empty() && full_h >= head.len() as u16 + 5;
        // the head's lines wrap (HEAD_WRAP rows each), but the list keeps at least 4 rows
        let head_max = (head.len() * if inp.view.head_folded { 1 } else { HEAD_WRAP }).min(full_h.saturating_sub(5) as usize) as u16;
        self.head_h = if glance {
            let mut rows = self.draw_head(&mut pen, &head, inp, top..vbot_full.max(top), true, &mut wake);
            // the title bar has no room for what changed at this width: it closes the strip
            let y = top + rows;
            if y < vbot_full && !meta_fits {
                let x = pen.put(2, y, icon::CLOCK, Style::fg(p.grey1));
                let mut x = x + 2;
                if !meta_new.is_empty() {
                    x = pen.put(x, y, &meta_new, Style::fg(p.orange)) + 1;
                    x = pen.put(x, y, "·", Style::fg(p.grey1)) + 1;
                }
                pen.g.pen(pen.ground, Rect::new(0, y, w.saturating_sub(1), 1)).put(x, y, &meta_age, Style::fg(p.grey1));
                rows += 1;
            }
            rows
        } else if show_head {
            let rows = self.draw_head(&mut pen, &head, inp, top..top + head_max, false, &mut wake);
            // a thin rule under it: the head is the pane's, the rows below scroll
            for x in 1..lw.saturating_sub(1) {
                pen.put(x, top + rows, "─", Style::fg(p.bg2));
            }
            // the rule folds the head (`zh`), and the purpose's own rows do: folded, the line's
            // `…` says there is more. A chevron on the rule read as a section with no name
            // (2026-12-21)
            self.hits.push((1, top + rows, lw.saturating_sub(2), "mg:headfold".into()));
            rows + 1
        } else {
            0
        };
        let vtop = top + self.head_h;
        let vbot = if glance { vtop.min(vbot_full) } else { vbot_full };
        self.view_top = vtop;
        self.view_h = vbot.saturating_sub(vtop);
        let clip = Rect::new(ix, vtop, iw, self.view_h);

        // scroll: hold the anchor's place, then keep the focus in view when keys moved it
        let max_scroll = (self.total_h - self.view_h as i32).max(0);
        // a view at the very top stays at the top: content inserted above the first row is the
        // news, and holding the old first row in place put it off screen. (Before the first
        // frame the scroll is 0 only because the restored anchor hasn't been applied yet.)
        let stick_top = self.framed && self.scroll == 0;
        if let Some((a, off)) = self.anchor.as_ref().filter(|_| !stick_top) {
            if let Some(&(ay, _)) = self.item_pos.get(a) {
                self.scroll = ay + off;
            }
        }
        // the focus moved: the row it moved to stays on the screen row it had
        if let Some((id, off)) = &pin {
            if let Some(&(py, _)) = self.item_pos.get(id) {
                self.scroll = py - off;
            }
        }
        // a head line was clicked: its block goes to the top of the view, focused if it can be
        if let Some(id) = self.goto.take() {
            if let Some(&(gy, _)) = self.item_pos.get(&id) {
                self.scroll = gy;
                if self.focusable.contains(&id) {
                    self.focus = Some(id);
                }
            }
        }
        self.framed = true;
        if self.scroll_to_focus {
            if let Some(&(fy, fh)) = self.focus.as_ref().and_then(|f| self.item_pos.get(f)) {
                // a row of a table whose header is held at the top of the view comes out from
                // under it: the header's rows are not the row's to be seen in
                let cover = self
                    .focus
                    .as_ref()
                    .and_then(|f| table_of(inp.doc, f))
                    .and_then(|t| drawn.iter().find(|x| x.0.id == t.id))
                    .map(|x| header_rows(&x.1, x.3))
                    .unwrap_or(0) as i32;
                // and from over a totals row held at the bottom
                let foot = self
                    .focus
                    .as_ref()
                    .and_then(|f| table_of(inp.doc, f))
                    .and_then(|t| drawn.iter().find(|x| matches!(&x.0.kind, Kind::TableFoot(tid, _) if *tid == t.id)))
                    .map(|x| x.3)
                    .unwrap_or(0) as i32;
                let foot = if self.view_h as i32 - cover - foot >= FOOT_ROOM { foot } else { 0 };
                if fy - cover < self.scroll {
                    self.scroll = fy - cover;
                } else if fy + fh as i32 + foot > self.scroll + self.view_h as i32 {
                    self.scroll = fy + fh as i32 + foot - self.view_h as i32;
                }
            }
            self.scroll_to_focus = false;
        }
        self.scroll = self.scroll.clamp(0, max_scroll);
        self.set_anchor_from_scroll();

        // composite
        let focus_on = inp.focused_pane;
        let mut pictures = Vec::new();
        let mut stale_said: HashSet<String> = HashSet::new();
        for (it, d, iy, rows) in &mut drawn {
            let Some(src) = &d.grid else { continue };
            let off = self.retained.get(&it.id).map(|n| n.offset.value(now, m)).unwrap_or(0.0).round() as i32;
            let sy = vtop as i32 + *iy + off - self.scroll;
            // an item of a side-by-side `columns` block paints its own column only: its row is the
            // item grid's width, and must not reach the other column (nor the two cells between)
            let cut = column_of(&self.tracks, &it.id, clip);
            let mark_x = if cut.x > ix { cut.x - 1 } else { gx };
            pen.g.blit(src, 0, *rows, ix, sy, cut);
            for (bx, by, bw, tok) in &d.buttons {
                let yy = sy + *by as i32;
                if *by < *rows && yy >= vtop as i32 && yy < vbot as i32 {
                    self.hits.push((ix + bx, yy as u16, *bw, tok.clone()));
                }
            }
            // inside a bordered section the row is the box's inside: the tint, the caret and the
            // notes at its right edge stay between the box's sides
            let (rx, rw) = self.insets.get(&it.id).map(|&(ox, cw)| (ix + ox, cw)).unwrap_or((ix, iw));
            let is_focus = focus_on && self.focus.as_deref() == Some(it.id.as_str());
            // a card's focus is its ring, and so is a bordered section's
            let is_card = inp
                .doc
                .find(&it.id)
                .map(|b| (b.kind == "question" && !components_resolved(inp, b)) || (b.kind == "section" && components::boxed(b)))
                .unwrap_or(false);
            if is_focus && !is_card {
                let kind = inp.doc.find(&it.id).map(|b| b.kind.as_str());
                let tint_w = inp.doc.find(&it.id).map_or(rw, |b| match maps.get(&b.id).filter(|_| b.kind == "node") {
                    Some(m) => {
                        let mut n = b.clone();
                        n.f.insert("_map".into(), m.clone());
                        components::ground_w(&n, it.depth(), rw)
                    }
                    None => components::ground_w(b, it.depth(), rw),
                });
                let fr = if matches!(kind, Some("diff")) { d.lead + 1 } else { *rows };
                // a table's rows are striped with the ground every other focus takes, so a
                // focused row takes the theme's selection ground: it reads on either stripe
                let fg0 = if matches!(kind, Some("tr")) { crate::theme::current().select_ground } else { p.bg1 };
                for r in d.lead.min(fr)..fr {
                    let yy = sy + r as i32;
                    if yy >= vtop as i32 && yy < vbot as i32 {
                        // the tint is the row's ground: a cell that brought its own (a pill's
                        // body, a code block) keeps it, or a pill's caps outlive its body. A
                        // table row's ground is the pane's or its stripe
                        let stripe = matches!(kind, Some("tr")).then(|| crate::theme::current().zebra_ground);
                        // a muted row's stripe is the stripe muted: still the row's ground
                        let stripe_m = stripe.map(|s| components::MUTE.ground(s, p.bg0));
                        for x in rx..rx.saturating_add(tint_w) {
                            if pen
                                .g
                                .get(x, yy as u16)
                                .map(|c| c.style.bg == Some(p.bg0) || (stripe.is_some() && (c.style.bg == stripe || c.style.bg == stripe_m)))
                                .unwrap_or(false)
                            {
                                pen.g.tint(Rect::new(x, yy as u16, 1, 1), fg0);
                            }
                        }
                        pen.on(fg0).put(rx, yy as u16, "▌", Style::fg(p.purple));
                    }
                }
            }
            // change bar in the gutter: full orange while unseen, fading once he's looked
            if let Some(c) = self.retained.get(&it.id).and_then(|n| n.change.as_ref()) {
                let k = c.value(now, m);
                if k > 0.02 {
                    let col = p.bg0.mix(p.orange, k);
                    for r in 0..*rows {
                        let yy = sy + r as i32;
                        if yy >= vtop as i32 && yy < vbot as i32 {
                            pen.put(mark_x, yy as u16, "▎", Style::fg(col));
                        }
                    }
                }
            }
            // a note at the row's right edge, over whatever sits there: what the person's action
            // on it came to, else that its writer is overdue
            // a stale block's age sits on its first content row, in the cells it gave up for it;
            // an overdue writer's note there too, not on the blank row a section keeps above it
            let own = inp.doc.find(&it.id).filter(|_| matches!(it.kind, Kind::Block { .. })).and_then(|b| self.stale_note(b, inp.wall));
            let ny = if !self.sent.contains_key(&it.id) { sy + d.lead as i32 } else { sy };
            if ny >= vtop as i32 && ny < vbot as i32 && !it.id.starts_with('~') {
                let sy = ny;
                let own_note = own.is_some() && !self.sent.contains_key(&it.id);
                let note = match self.sent.get(&it.id) {
                    Some((t, warn)) => Some((t.clone(), if *warn { p.yellow } else { p.aqua })),
                    // the block's own note before its writer's or its dataset's: it is the
                    // nearer fact, and the cells it gave up are its
                    None if own.is_some() => own.map(|t| (t, p.grey1)),
                    None => self
                        .stale
                        .iter()
                        .find(|(pre, _)| crate::store::owns(pre, &it.id))
                        .map(|(pre, why)| (pre.clone(), why))
                        // a dataset's name could be an owner's prefix too: keep the two apart
                        .or_else(|| self.stale_data.get(&it.id).map(|(set, why)| (format!("@{set}"), why)))
                        .map(|(group, why)| {
                            let first = stale_said.insert(group);
                            (if first { format!("◷ stale · {why}") } else { "◷ stale".to_string() }, p.grey1)
                        }),
                };
                if let Some((t, col)) = note {
                    // it stands where the row ends, not at the far edge of a pane the row does not fill
                    let block = inp.doc.find(&it.id);
                    let row_w = block.map_or(rw, |b| (components::words_w(b, rw) + self.stale_reserve(inp.doc, b, inp.wall)).min(rw));
                    let t = truncate(&t, row_w.saturating_sub(4) as usize).into_owned();
                    let x = (rx + row_w).saturating_sub(width(&t) as u16 + 1);
                    // a table's own age, and its rows', two cells after the table: at the pane's
                    // edge it sat a screen away from a narrow table, and the eye could not tie it
                    // to its row. The table gave up the note's cells, so it fits there whenever
                    // the table fills the row
                    let table = own_note && matches!(inp.doc.find(&it.id).map(|b| b.kind.as_str()), Some("table" | "tr"));
                    let x = match components::table_drawn_w(&it.id).filter(|_| table) {
                        Some(tw) => x.min(rx.saturating_add(tw).saturating_add(2)),
                        None => x,
                    };
                    pen.put(x.saturating_sub(1), sy as u16, " ", Style::default());
                    pen.put(x, sy as u16, &t, Style::fg(col).italic());
                }
            }
            // `i`: the row's id at its right edge, over whatever sits there
            if self.show_ids && sy >= vtop as i32 && sy < vbot as i32 && !it.id.starts_with('~') {
                // cut to the row as the notes above are: uncut, a long id ran left over the
                // row's start, and in a `columns` block over the other column
                let id = truncate(&it.id, rw.saturating_sub(4) as usize);
                let x = (rx + rw).saturating_sub(width(&id) as u16 + 1);
                pen.put(x.saturating_sub(1), sy as u16, " ", Style::default());
                pen.put(x, sy as u16, &id, Style::fg(p.grey1).italic());
            }
            // sulin's open notes on this row: the reaction's glyph in the gutter, over the bar
            if let Some((_, nd)) = crate::store::notes_on(inp.doc, inp.state, &it.id).first() {
                let yy = sy;
                if yy >= vtop as i32 && yy < vbot as i32 {
                    let gl = note_glyph(nd.value["r"].as_str().unwrap_or(""));
                    pen.put(mark_x, yy as u16, gl, Style::fg(p.purple).bold());
                }
            }
            if let Some(picture) = d.picture.take() {
                let (top, bottom) = (sy.max(vtop as i32), (sy + *rows as i32).min(vbot as i32));
                if top < bottom {
                    pictures.push(picture.shown_through(it.id.as_str(), rx as i32, sy, Rect::new(rx, top as u16, rw, (bottom - top) as u16)));
                }
            }
        }
        // a table's totals row that is below the view while rows of its table are in it: drawn
        // on the view's last rows, over the rows there, so the sums of a long table are in
        // sight with its rows. Not in a view too short to show `FOOT_ROOM` rows of the table
        // between a held header and it (ran in a 12-row pane, 2026-12-16: header and totals
        // left one line for the rows), nor before the table's first row has come into view
        // above it, nor for a table the view could show whole: a four-row table at the foot of
        // the pane showed one row over its held totals and read as a one-row table (a shot,
        // 2026-12-16), where a line of scrolling shows all of it
        self.stuck.clear();
        for (it, d, iy, rows) in &drawn {
            let (Some(src), Kind::TableFoot(tid, _)) = (&d.grid, &it.kind) else { continue };
            let screen_y = |id: &str, y: i32| {
                vtop as i32 + y + self.retained.get(id).map(|n| n.offset.value(now, m)).unwrap_or(0.0).round() as i32 - self.scroll
            };
            let Some((_, td, ty, trows)) = drawn.iter().find(|x| x.0.id == *tid) else { continue };
            let body = screen_y(tid, *ty) + *trows as i32;
            let at = vbot as i32 - *rows as i32;
            let whole = screen_y(&it.id, *iy) + *rows as i32 - (screen_y(tid, *ty) + td.lead as i32);
            if *rows == 0
                || screen_y(&it.id, *iy) <= at
                || body + 1 > at
                || whole <= vbot as i32 - vtop as i32
                || vtop as i32 + header_rows(td, *trows) as i32 + FOOT_ROOM > at
            {
                continue;
            }
            let col = column_of(&self.tracks, &it.id, clip);
            pen.g.blit(src, 0, *rows, ix, at, col);
            self.hits.retain(|h| !((h.1 as i32) >= at && h.1 < vbot && h.0 >= col.x && h.0 < col.right()));
            self.stuck.push((at as u16, *rows, it.id.clone()));
        }
        // a table whose header has scrolled above the view while its rows are still in it: the
        // header is drawn again on the view's first rows, over the rows there, and the table's
        // last rows push it out as they come up. The view starts under the pane's pinned head,
        // so the two never share a row
        for k in 0..drawn.len() {
            let (it, d, iy, rows) = &drawn[k];
            let (Some(src), Some(tb)) = (&d.grid, inp.doc.find(&it.id).filter(|b| b.kind == "table" && !b.children.is_empty())) else { continue };
            let hdr = header_rows(d, *rows);
            let screen_y = |id: &str, y: i32| {
                vtop as i32 + y + self.retained.get(id).map(|n| n.offset.value(now, m)).unwrap_or(0.0).round() as i32 - self.scroll
            };
            let own = screen_y(&it.id, *iy) + d.lead as i32;
            if hdr == 0 || own >= vtop as i32 {
                continue;
            }
            // the table ends under its last row (a row that is leaving included)
            let mut end = own + hdr as i32;
            for (jt, _, jy, jrows) in &drawn[k + 1..] {
                let row = match &jt.kind {
                    Kind::Ghost(gi) => self.ghosts.get(*gi).is_some_and(|gh| gh.block.kind == "tr"),
                    Kind::TableFoot(tid, _) => *tid == it.id,
                    _ => tb.children.iter().any(|c| c.id == jt.id),
                };
                if !row {
                    break;
                }
                end = screen_y(&jt.id, *jy) + *jrows as i32;
            }
            let at = (vtop as i32).min(end - hdr as i32);
            let (first, last) = (at.max(vtop as i32), (at + hdr as i32).min(vbot as i32));
            if first >= last {
                continue;
            }
            let col = column_of(&self.tracks, &it.id, clip);
            pen.g.blit(src, d.lead, hdr, ix, at, col);
            // what the header covers can no longer be pressed; the header's own buttons can
            self.hits.retain(|h| !((h.1 as i32) >= first && (h.1 as i32) < last && h.0 >= col.x && h.0 < col.right()));
            for (bx, by, bw, tok) in &d.buttons {
                let yy = at + *by as i32 - d.lead as i32;
                if *by >= d.lead && yy >= first && yy < last {
                    self.hits.push((ix + bx, yy as u16, *bw, tok.clone()));
                }
            }
            self.stuck.push((first as u16, (last - first) as u16, it.id.clone()));
        }
        self.retained.tick(now, m, &mut wake, inp.cfg.fps);
        // after the tick, which drops the nodes that finished collapsing: pruned before it, a
        // ghost outlived its node by a frame and drew again at full height
        self.ghosts.retain(|gh| self.retained.get(&gh.block.id).is_some());
        self.focus_kind = self.focus.as_ref().and_then(|f| inp.doc.find(f)).map(|b| b.kind.clone()).unwrap_or_default();

        // the detail panel: the focused block, drawn straight (it follows the focus without
        // easing: a panel that slid on every j would never be still)
        self.detail_rect = panel;
        if let Some(r) = panel {
            let body = crate::detail::body(r, panel_side);
            let (mut lines, open) = match self.focus.as_ref().and_then(|f| inp.doc.find(f)) {
                Some(b) => crate::detail::lines(b, inp.state, inp.wall, body.w as usize),
                None => (vec![vec![("no row has the focus (j / k)".to_string(), crate::detail::Run::Dim)]], None),
            };
            // the panel's buttons: the line that opens the target, then a line per action
            let fid = self.focus.clone().unwrap_or_default();
            let mut buttons: Vec<(usize, String)> = open.map(|i| (i, format!("mg:open/{fid}"))).into_iter().collect();
            let acts = inp.doc.actions_for(self.focus.as_deref());
            if !acts.is_empty() {
                if open.is_none() {
                    lines.push(Vec::new());
                }
                for (a, l) in acts.iter().zip(crate::detail::action_lines(&acts)) {
                    buttons.push((lines.len(), format!("mg:act/{fid}/{}", a.name)));
                    lines.push(l);
                }
            }
            if self.detail_of != self.focus {
                self.detail_of = self.focus.clone();
                self.detail_scroll = 0;
            }
            self.detail_max = lines.len().saturating_sub(body.h as usize);
            self.detail_scroll = self.detail_scroll.min(self.detail_max);
            let hits = crate::detail::draw(&mut pen, r, panel_side, &lines, self.detail_scroll, &buttons, p);
            if self.focus.is_some() {
                self.hits.extend(hits);
            }
        }

        // scrollbar in the last column (the right margin, free now that there's no border): a
        // faint track the height of the view and a thumb sized to the share of the doc in view,
        // so it reads as a scrollbar rather than a mark on whatever row it sits beside
        if self.total_h > self.view_h as i32 && self.view_h > 1 {
            let vh = self.view_h as f32;
            let thumb = ((vh * vh / self.total_h as f32).round() as u16).clamp(1, self.view_h);
            let frac = self.scroll as f32 / max_scroll.max(1) as f32;
            let ty = vtop + ((self.view_h - thumb) as f32 * frac).round() as u16;
            let sx = lw.saturating_sub(1);
            for y in vtop..vtop + self.view_h {
                let on = y >= ty && y < ty + thumb;
                pen.put(sx, y, if on { "┃" } else { "│" }, Style::fg(if on { p.grey0 } else { p.bg2 }));
            }
        }

        // frame: a gradient ring that flows around the panel while it has focus, resting otherwise
        let stops = vec![p.purple, p.aqua, p.green, p.aqua];
        let ring = match (inp.cfg.ring.as_str(), focus_on) {
            ("plain", _) => Ring::Plain(if focus_on { p.purple } else { p.bg3 }),
            (_, true) => Ring::Flow { stops, period: inp.cfg.ring_period },
            (_, false) => Ring::Flow { stops: stops.iter().map(|c| c.mix(p.bg3, 0.55)).collect(), period: inp.cfg.ring_period },
        };
        let ring_m = if focus_on && inp.cfg.ring == "flow" { m } else { Motion::off() };
        parts::rule(&mut pen, boxr.x, boxr.y, boxr.w, &ring, now, ring_m);
        ring.wake(now, ring_m, &mut wake);
        // title and meta set into the top edge
        let ic = inp.doc.icon.clone().unwrap_or_else(|| icon::PLAN.to_string());
        let mw = if meta_fits { width(&meta) as u16 } else { 0 };
        let tmax = if glance && !meta_fits { w.saturating_sub(4) } else { w.saturating_sub(mw + 10) } as usize;
        let tx = if tabbed {
            // the tabs stand where the title would: the tab on screen's label is the title, and
            // the others say where else to look. A strip (glance mode) gets the chooser
            let tw = w.saturating_sub(4 + if mw > 0 { mw + 2 } else { 0 });
            let (hits, end) = crate::tabs::draw(&mut pen.g.pen(pen.ground, Rect::new(2, 0, tw, 1)), &self.tabs, self.tab, focus_on, glance, p);
            self.hits.extend(hits.into_iter().map(|(x, bw, tok)| (x, 0, bw, tok)));
            end
        } else {
            // the title as bold text set into the rule, not a filled pill: the focus already shows
            // in the ring, and the pill outshouted a red failure on every board
            let tcol = if focus_on { p.fg } else { p.grey2 };
            let x = pen.put(2, 0, " ", Style::default());
            let x = pen.put(x, 0, &ic, Style::fg(if focus_on { p.purple } else { p.grey1 }));
            let x = pen.put(x, 0, " ", Style::default());
            let x = pen.put(x, 0, &truncate(&inp.doc.title, tmax.saturating_sub(4)), Style::fg(tcol).bold());
            pen.put(x, 0, " ", Style::default())
        };
        // since-you-looked badge beside the title: how many blocks carry a live change bar, readable
        // from across the tab. The count comes latched from flatten (unseen_n), so a handler writing
        // while sulin watches never blinks it
        // a session blocked on sulin (a prompt it cannot answer itself): said in the top edge, where it can't be
        // missed and moves nothing
        let mut tx = tx;
        if inp.activity.iter().find(|x| x.agent.is_empty()).map(|x| x.state == "waiting").unwrap_or(false) {
            let pill = format!(" {} waiting on you ", icon::HOURGLASS);
            if tx + width(&pill) as u16 + 2 < w.saturating_sub(mw + 2) {
                tx = parts::pill(&mut pen, tx + 1, 0, &pill, parts::Pill { fill: p.purple, ink: p.bg0 });
            }
        }
        // the stop flag, while it is up: a filled red pill. Stopping itself is a key (`S`), the
        // CLI, or esc in the chat; the bar holds no button for it (the line is the tabs')
        let room0 = w.saturating_sub(mw + 2);
        if self.stopped && self.linked {
            let pill = " ⏹ STOPPED ";
            if tx + width(pill) as u16 + 2 < room0 {
                tx = parts::pill(&mut pen, tx + 1, 0, pill, parts::Pill { fill: p.red, ink: p.bg0 });
            }
        }
        // row notes: review mode says it is on (`c` turns it on and off: a mode with nothing on
        // screen to say so is a trap), and how many notes wait to go (his draft)
        let draft =
            inp.state.decisions.iter().filter(|(k, v)| v.kind == "note" && v.seq > inp.delivered && crate::store::note_open(inp.doc, k, v)).count();
        let room = w.saturating_sub(mw + 2);
        if self.review {
            // the short form where the long one has no room: the marker itself must not go
            for pill in [" ✎ REVIEW ", " ✎ "] {
                if tx + width(pill) as u16 + 2 < room {
                    tx = parts::pill(&mut pen, tx + 1, 0, pill, parts::Pill { fill: p.purple, ink: p.bg0 });
                    break;
                }
            }
        }
        if draft > 0 {
            let t = format!(" {draft} note{} ", if draft == 1 { "" } else { "s" });
            if tx + width(&t) as u16 + 2 < room {
                parts::tag(&mut pen, tx + 1, 0, &t, p.purple);
            }
        }
        if meta_fits {
            // "3 new" in the change bars' orange, the age dim beside it
            let x = w.saturating_sub(mw + 2);
            pen.put(x, 0, &meta, Style::fg(p.grey1));
            if !meta_new.is_empty() {
                pen.put(x + 1, 0, &meta_new, Style::fg(p.orange));
            }
        }

        // the live strip: what the board's consumer is doing right now. It takes the help
        // line's row; the keys come back while sulin has the pane focused
        let live = live_activity(inp.activity, inp.wall);
        if h >= 12 && (!focus_on || self.help_open || glance) {
            if let Some((act, agents)) = &live {
                // a cell of padding inside each cap
                let r = Rect::new(3, help_y, w.saturating_sub(6), 1);
                // its own band: a faint blue (the author's colour) across the row, so what's happening
                // now reads apart from the content above (sulin, 2026-11-08)
                let band = p.blue.mix(p.bg0, 0.84);
                pen.on(band).fill(Rect::new(1, help_y, w.saturating_sub(2), 1));
                // its ends: Powerline's slanted-bottom caps in the band's colour (sulin picked them
                // from a row of options, 2026-11-08)
                pen.put(1, help_y, STRIP_CAP_L, Style::fg(band));
                pen.put(w.saturating_sub(2), help_y, STRIP_CAP_R, Style::fg(band));
                let mut strip = pen.g.pen(band, r);
                let age = (inp.wall - crate::util::parse_rfc3339(&act.since).unwrap_or(inp.wall)).max(0.0);
                let (gl, gc, text, tc) = match act.state.as_str() {
                    "running" => (parts::spinner(now, m).to_string(), p.yellow, act.text.clone(), p.fg),
                    "idle" => (icon::BELL.to_string(), p.purple, "your turn".to_string(), p.purple),
                    "waiting" => (icon::HOURGLASS.to_string(), p.purple, format!("waiting on you: {}", act.text), p.purple),
                    _ => (icon::BULB.to_string(), p.grey1, if act.text.is_empty() { "thinking".to_string() } else { act.text.clone() }, p.grey1),
                };
                let x = strip.put(3, help_y, &gl, Style::fg(gc).bold());
                // no tool pill: the strip says what's happening in words, not which tool (sulin,
                // 2026-11-08: "bash shouldn't have a pill in the bottom bar")
                let mut right = components::age_short(age);
                if *agents > 0 {
                    // the strip of glance mode has no room for the word
                    right = if glance {
                        format!("+{agents}  {right}")
                    } else {
                        format!("+{agents} agent{}  {right}", if *agents == 1 { "" } else { "s" })
                    };
                }
                let rw = vellum::text::width(&right) as u16;
                let room = (r.x + r.w).saturating_sub(x + 2 + rw + 2) as usize;
                strip.put(x + 1, help_y, &vellum::text::truncate(&text, room), Style::fg(tc).italic_if(act.state == "thinking"));
                strip.put((r.x + r.w).saturating_sub(rw), help_y, &right, Style::fg(p.grey1));
                // spinner frames while a tool runs, else the age's own pace
                wake.every(now, if act.state == "running" && m.on { 0.1 } else { age_pace(age) });
            }
        }
        // the session this board was linked to is over: one quiet line where its strip was
        let ended_show = self.ended.is_some() && live.is_none() && h >= 12 && !focus_on && !glance && self.prompt.is_none() && !self.review;
        if let (Some(at), true) = (&self.ended, ended_show) {
            pen.fill(Rect::new(1, help_y, w.saturating_sub(2), 1));
            pen.g.pen(pen.ground, Rect::new(2, help_y, w.saturating_sub(3), 1)).put(
                2,
                help_y,
                &format!("the session that kept this board ended at {at}"),
                Style::fg(p.grey0),
            );
        }
        // toasts: full-width boxes at the bottom of the view, the oldest lowest and newer ones
        // stacking above it, two at most (sulin, 2026-11-08: "take the entire width, always be on
        // the bottom, stack, borders", then "oldest at the bottom")
        {
            let mut shown: Vec<&(crate::toast::Toast, f32)> = self.toasts.iter().collect();
            shown.sort_by(|a, b| a.0.sent.cmp(&b.0.sent));
            let shown = &shown[shown.len().saturating_sub(2)..];
            let mut y = vbot;
            for (t, left) in shown.iter() {
                if y < vtop + 3 {
                    break;
                }
                y -= 3;
                let style = if t.countdown.is_empty() { inp.cfg.toast_countdown.as_str() } else { t.countdown.as_str() };
                let border = if t.border.is_empty() { inp.cfg.toast_border.as_str() } else { t.border.as_str() };
                // inset a cell from each side of the pane
                let area = Rect::new(2, y, lw.saturating_sub(4), 3);
                draw_toast(&mut pen.g.pen(pen.ground, area), p, t, *left, area, style, border);
                self.hits.push((2, y, lw.saturating_sub(4), format!("mg:toast/{}", t.id)));
                // the whole box, border and padding too: `hit_at` asks here first
                self.overlays.push((Rect::new(2, y, lw.saturating_sub(4), 3), format!("mg:toast/{}", t.id)));
            }
            if self.toasts.iter().any(|(t, l)| *l < 1.0 && t.level != "error") {
                wake.every(now, 0.2);
            }
        }
        // a search being typed takes the help row: `/query▏`
        if let Some(q) = self.prompt.as_deref().filter(|_| h >= 12) {
            pen.fill(Rect::new(1, help_y, w.saturating_sub(2), 1));
            let mut line = pen.g.pen(pen.ground, Rect::new(2, help_y, w.saturating_sub(3), 1));
            let x = line.put(2, help_y, "/", Style::fg(p.aqua).bold());
            let x = line.put(x, help_y, q, Style::fg(p.fg));
            line.put(x, help_y, "▏", Style::fg(p.aqua));
        }
        // a card being typed into has the keys: the help row shows the field's, since none of
        // the pane's own does anything until he leaves it
        let typing_keys = self.entry.keys().filter(|_| h >= 12 && self.prompt.is_none() && !glance);
        let plain =
            |keys: &[(&str, &str)]| keys.iter().map(|(k, d)| HelpPair { key: k.to_string(), text: d.to_string(), act: None }).collect::<Vec<_>>();
        if let Some(keys) = &typing_keys {
            self.draw_help(&mut pen, &plain(keys), help_y, 1, p);
        }
        // help line: only the keys that do something on the focused component (k9s, gitui)
        if h >= 12 && self.prompt.is_none() && typing_keys.is_none() && self.review && !glance {
            // review mode: the reactions, then how to leave
            let keys =
                [("drag", "quote"), ("click", "row"), ("+", "more"), ("-", "less"), ("=", "keep"), ("!", "disagree"), ("?", "why"), ("esc", "done")];
            self.draw_help(&mut pen, &plain(&keys), help_y, 1, p);
        }
        if h >= 12
            && self.prompt.is_none()
            && typing_keys.is_none()
            && !self.review
            && !glance
            && !ended_show
            && (live.is_none() || (focus_on && !self.help_open))
        {
            // this frame's pairs, in the rows the layout kept for the planned ones. They differ
            // when the focus moved or a panel opened while the frame was drawn: whole pairs
            // still, and one more frame to give them their rows
            let pairs = self.help_pairs(inp, &described);
            let want = pair_rows(&pairs.iter().map(HelpPair::width).collect::<Vec<_>>(), help_w, help_cap).len().max(1) as u16;
            self.draw_help(&mut pen, &pairs, help_top, help_h, p);
            let refit = want != help_h || !main_help;
            if refit && !self.help_refit {
                wake.at(now);
            }
            self.help_refit = refit;
        } else {
            self.help_refit = false;
        }
        // the reminders: the author's keys in aqua (the pane's own keys below are grey)
        for (i, row) in hint_rows.iter().enumerate() {
            let y = help_top - hints_h + i as u16;
            let mut line = pen.g.pen(pen.ground, Rect::new(2, y, w.saturating_sub(4), 1));
            let mut x = 2u16;
            for (s, k) in row {
                let st = match k {
                    HintRun::Key => Style::fg(p.aqua).bold(),
                    HintRun::Text => Style::fg(p.grey2),
                    HintRun::Sep => Style::fg(p.bg4),
                };
                x = line.put(x, y, s, st);
            }
        }
        // a half-typed count or sequence, vim's showcmd
        if !self.pending_keys.is_empty() && h >= 12 {
            let pw = width(&self.pending_keys) as u16;
            pen.put(w.saturating_sub(pw + 2), help_y, &self.pending_keys, Style::fg(p.yellow).bold());
        }

        if !glance {
            self.draw_foot(&mut pen, inp, status_y, running.as_ref(), needs.as_ref());
        }
        let _ = self.loaded_at;
        Frame { grid: g, pictures, wake }
    }

    /// The pane's last row: the step in hand, and at its right end what waits on him. What is
    /// read from across the desk, so it says the work, not the tool: until 2026-12-21 it led
    /// with a filled MARGIN, the board's id, "mouse" and "is current", and the two lines
    /// that matter stood in the head only while the board scrolled. With no step in hand it
    /// names the board and its project.
    fn draw_foot(&mut self, pen: &mut Pen, inp: &Input, y: u16, running: Option<&HeadLine>, needs: Option<&HeadLine>) {
        let p = &EVERFOREST;
        let w = pen.g.w;
        let mut pen = pen.on(p.bg1);
        pen.fill(Rect::new(0, y, w, 1));
        // the last to give way is last: a copy just made, then what waits on him
        let mut notes: Vec<(String, Style, &str)> = Vec::new();
        // the blocks that expired with no section around them to say so (doc.rs `unexpired`
        // counts them under the empty id): gone, but not silently
        if let Some(n) = self.expired.get("") {
            notes.push((format!("+{n} expired"), Style::fg(p.grey1), ""));
        }
        let stale = stale_count(&inp.doc.blocks, inp.view, &self.staleness.at);
        if stale > 0 {
            notes.push((format!("◷ {stale} stale"), Style::fg(p.grey1), ""));
        }
        // said only while there is something its reader has not read; that it is up to date is
        // what he takes for granted
        if self.linked && inp.unread > 0 {
            notes.push((format!("{} {} for {}", icon::SEND, inp.unread, self.consumer), Style::fg(p.grey1), ""));
        }
        if let Some(n) = needs.map(|l| l.ids.len()) {
            notes.push((format!("{} {n} need{} you", icon::BELL, if n == 1 { "s" } else { "" }), Style::fg(p.purple).bold(), "mg:needs"));
        }
        // what became of a copy, at the row's edge whatever was selected. Never beside the
        // selection: there it covered the cell after it (a reviewer, 2026-12-16)
        if let Some(how) = self.copied {
            let (t, ink) = copied_note(how, p);
            notes.push((t, Style::fg(ink), ""));
        }
        let text = running.map_or(inp.doc.id.as_str(), |l| l.text.as_str());
        let x0 = 2 + if running.is_some() { components::TX } else { 0 };
        let room = w.saturating_sub(x0 + 2) as usize;
        let widths: Vec<usize> = notes.iter().map(|n| width(&n.0)).collect();
        let (first, taken) = foot_notes(&widths, width(text), room);
        let mut x = w.saturating_sub(taken as u16);
        for (t, st, tok) in &notes[first..] {
            let e = pen.put(x, y, t, *st);
            if !tok.is_empty() {
                self.hits.push((x.saturating_sub(1), y, e + 2 - x, tok.to_string()));
            }
            x = e + 2;
        }
        let room = room - taken;
        let Some(l) = running else {
            let e = pen.put(x0, y, &truncate(text, room), Style::fg(p.grey2));
            let left = room.saturating_sub(width(text) + 1);
            if left > 3 {
                pen.put(e + 1, y, &truncate(&project_label(inp.project), left), Style::fg(p.grey0));
            }
            return;
        };
        // a still mark: the step's own row has the spinner, and one thing moves at a time
        pen.put(2, y, parts::SPIN_STILL, Style::fg(p.yellow));
        // how long it has run, and how many others do, where the words leave room
        let more = l.right.replace("  ", " · ");
        let more = if !more.is_empty() && width(text) + 2 + width(&more) <= room { more } else { String::new() };
        let e = pen.put(x0, y, &truncate(text, room), Style::fg(p.fg));
        pen.put(e + 2, y, &more, Style::fg(p.grey1));
        self.hits.push((1, y, e, format!("mg:head/{}", l.target)));
    }

    /// The next block that waits on him, after the one the foot last went to: its count is a
    /// button, and pressing it again walks them.
    pub fn next_need(&mut self) -> Option<String> {
        let at = self.needs_at.as_ref().and_then(|a| self.needs.iter().position(|n| n == a));
        let next = self.needs.get(at.map_or(0, |i| (i + 1) % self.needs.len()))?.clone();
        self.needs_at = Some(next.clone());
        Some(next)
    }

    /// Will the help rows show the pane's keys (and not a field's keys, the review's, a prompt,
    /// the consumer's live strip or the line saying its session ended)? Asked before the frame
    /// is laid out, from what does not change while it is drawn.
    fn main_help(&self, inp: &Input, glance: bool) -> bool {
        let live = live_activity(inp.activity, inp.wall).is_some();
        let ended = self.ended.is_some() && !live && !inp.focused_pane;
        inp.h >= 12
            && self.prompt.is_none()
            && self.entry.keys().is_none()
            && !self.review
            && !glance
            && !ended
            && (!live || (inp.focused_pane && !self.help_open))
    }

    /// The help rows' pairs: the focused block's actions first, each a button (`r retry`), then
    /// only the keys that do something on the focused component (k9s, gitui). A key of the
    /// pane's that an action takes is the action's here, and one in `described` (the keys the
    /// board's reminders describe, as `key_name` has them) is said there: the pane's hint goes.
    fn help_pairs(&self, inp: &Input, described: &[String]) -> Vec<HelpPair> {
        let focused = self.focus.as_ref().and_then(|f| inp.doc.find(f));
        // what moves the focus is learned once: it is in the full list, not on every board forever
        let mut keys: Vec<(&str, String)> = if self.help_open { vec![("j/k", "move".into())] } else { vec![] };
        let mut push = |k: &'static str, d: &str| keys.push((k, d.to_string()));
        match focused.map(|b| b.kind.as_str()).unwrap_or("") {
            "section" => push("za", "fold"),
            "todo" => push("space", "cycle"),
            // a question he types the answer to (no options, or a form) opens its field
            "question" if focused.and_then(crate::entry::shape).is_some() => push("⏎", "type"),
            "question" => push("1-9", "pick"),
            "claim" => push("x", "strike"),
            "diff" if focused.is_some_and(|b| b.f.get("asks") == Some(&serde_json::Value::Bool(false))) => {}
            "diff" => {
                push("a", "approve");
                push("r", "reject");
            }
            // a map's part that a trail passes: enter goes to its stop there
            "node"
                if focused.is_some_and(|b| b.opt("target").is_none() && b.children.is_empty() && !crate::stops::through(inp.doc, b).is_empty()) =>
            {
                push("⏎", "its trail")
            }
            "link" => push("⏎", "open"),
            // a status, a row, a table's row: whatever has a target opens it
            _ if focused.map(|b| b.opt("target").is_some()).unwrap_or(false) => push("⏎", "open"),
            _ => {}
        }
        // on a table's row, with the help open: the keys that sort the table and turn the sort
        // round. Not in the short row: a title's click is the way most sorts start, and the
        // row is the one place a narrow pane has for the board's own keys
        if self.help_open
            && focused.filter(|b| b.kind == "tr").and_then(|b| inp.doc.parent_of(&b.id)).is_some_and(|t| !components::sortable_columns(t).is_empty())
        {
            push("s/gs", "sort/reverse");
        }
        // inside a tabs component (or on its strip): the keys that switch its tabs
        let mut at = focused;
        while let Some(b) = at {
            if b.kind == "tabs" {
                push("]t/[t", "switch tab");
                break;
            }
            at = inp.doc.parent_of(&b.id);
        }
        // the panel's keys while it is open; closed, its key shows where there is detail
        let has_detail = focused.map(|b| b.opt("detail").is_some() || b.f.contains_key("cells")).unwrap_or(false);
        if self.detail_rect.is_some() {
            if self.detail_max > 0 {
                push("J/K", "scroll detail");
            }
            push("d", "close detail");
        } else if has_detail || self.help_open {
            push("d", "detail");
        }
        if self.tabs.len() > 1 && self.help_open {
            push("←/→", "tabs");
        }
        if self.help_open {
            for (k, d) in
                [("gg/G", "top/end"), ("zh", "fold head"), ("]]/[[", "sections"), ("]c/[c", "changes"), ("/", "find"), ("c", "review"), ("i", "ids")]
            {
                push(k, d);
            }
            if self.linked {
                push("S", &format!("stop {}", self.consumer));
            }
            push("zM/zR", "fold all");
            if inp.mouse {
                push("drag/2×click", "copy");
            }
            push("m", if inp.mouse { "mouse off" } else { "mouse on" });
            push("q", "quit");
        } else {
            // while changes wait unseen, the key that walks them
            if self.unseen_n > 0 {
                push("]c", "next change");
            }
            push("?", "more");
        }
        let fid = self.focus.clone().unwrap_or_default();
        let acts = inp.doc.actions_for(self.focus.as_deref());
        let taken: Vec<char> = acts.iter().map(|a| a.key).collect();
        keys.retain(|(k, _)| !shadowed(k, &taken) && !described.contains(&key_name(k)));
        let mut out: Vec<HelpPair> =
            acts.into_iter().map(|a| HelpPair { key: a.key.to_string(), text: a.label, act: Some(format!("mg:act/{fid}/{}", a.name)) }).collect();
        // a trail's stop: more about it, from whoever wrote it (not where `a` is an action's)
        if focused.is_some_and(|b| b.kind == "stop") && !taken.contains(&'a') {
            out.push(HelpPair { key: "a".into(), text: "tell me more".into(), act: Some(format!("mg:talk/{fid}")) });
        }
        out.extend(keys.into_iter().map(|(k, d)| HelpPair { key: k.to_string(), text: d, act: None }));
        out
    }

    /// Draw `pairs` in `rows` rows from `top`, across the pane: Bubble Tea's help line, wrapped.
    /// Whole pairs only (`pair_rows`): one that does not fit a row starts the next, and with no
    /// row left a pair goes rather than end in half a word. An action's pair is a button: its
    /// key in aqua, and its cells take the click.
    /// `pen` is the pane's, on its ground; each row writes through a pen lent from it, clipped
    /// to the row's text.
    fn draw_help(&mut self, pen: &mut Pen, pairs: &[HelpPair], top: u16, rows: u16, p: &vellum::color::Palette) {
        let w = pen.g.w;
        let room = w.saturating_sub(4);
        let widths: Vec<usize> = pairs.iter().map(HelpPair::width).collect();
        for (i, row) in pair_rows(&widths, room as usize, rows as usize).iter().enumerate() {
            let y = top.saturating_add(i as u16);
            pen.fill(Rect::new(1, y, w.saturating_sub(2), 1));
            let mut line = pen.g.pen(pen.ground, Rect::new(2, y, room, 1));
            let mut x = 2u16;
            for (n, &k) in row.iter().enumerate() {
                let pair = &pairs[k];
                if n > 0 {
                    x = line.put(x, y, " • ", Style::fg(p.bg4));
                }
                // a pair wider than the pane: its text is cut, with the mark that says so
                let text = truncate(&pair.text, (room as usize).saturating_sub(width(&pair.key) + 1));
                match &pair.act {
                    Some(token) => {
                        let x0 = x;
                        x = line.put(x, y, &pair.key, Style::fg(p.aqua).bold());
                        x = line.put(x.saturating_add(1), y, &text, Style::fg(p.grey2));
                        self.hits.push((x0, y, x.saturating_sub(x0), token.clone()));
                    }
                    None => x = parts::help_line(&mut line, x, y, &[(&pair.key, &text)], p),
                }
            }
        }
    }

    fn ctx<'a>(&'a self, inp: &'a Input, p: &'a vellum::color::Palette, flash: &'a HashMap<String, f32>, prog: &'a HashMap<String, f32>) -> Ctx<'a> {
        Ctx {
            linked: self.linked,
            route: &self.route,
            stuck: self.held_up,
            consumer: &self.consumer,
            doc: inp.doc,
            state: inp.state,
            p,
            now: inp.now,
            wall: inp.wall,
            m: inp.cfg.motion(),
            delivered: inp.delivered,
            flash,
            progress: prog,
            kitty: inp.kitty,
            cell: inp.cell,
            images: &self.images,
            focused: if inp.focused_pane { self.focus.as_deref() } else { None },
            pulse: &self.pulse,
            pulse_period: inp.cfg.pulse_period,
            pulse_breaths: inp.cfg.pulse_breaths,
            mouse: inp.mouse,
            flog: inp.cfg.graph_glyphs == "flog",
            cut: false,
            entry: Some(&self.entry),
            sorts: &inp.view.sorts,
            plots: self.plots,
        }
    }

    /// A `tabs` component's strip: its sections' titles on one row over a thin rule, so the
    /// strip reads as the header of what is under it. It speaks the pane's tab bar's language a
    /// step quieter: the section on show is a pill on the raised ground (the top bar's is a
    /// saturated fill), the others dim text in the cells a pill would take, one of them with the
    /// count of blocks in it that changed since he looked. Each is a button
    /// (`mg:subtab/<tabs id>/<section id>`) over its whole pill. Titles are labels: they shorten
    /// to fit.
    fn draw_subtabs(&self, inp: &Input, b: &Block, w: u16, depth: usize, first: bool) -> components::Drawn {
        let p = &EVERFOREST;
        let top: u16 = if first { 0 } else { 1 };
        let mut g = Grid::new(w, 2 + top);
        let a = g.area();
        let mut pen = Pen::new(&mut g, a, p.bg0, a);
        let x0: u16 = if depth > 0 { 3 } else { 1 };
        // the rule under the strip, the width of the block
        for x in x0..w.saturating_sub(1) {
            pen.put(x, top + 1, "─", Style::fg(p.bg2));
        }
        let on = subtab_active(b, inp.view).map(|c| c.id.as_str());
        let unseen = |c: &Block| {
            let mut n = 0;
            walk(std::slice::from_ref(c), &mut |x, _, _| n += self.retained.get(&x.id).map(|a| a.change.is_some()).unwrap_or(false) as usize);
            n
        };
        let tabs: Vec<(&Block, usize)> = b.children.iter().map(|c| (c, if Some(c.id.as_str()) == on { 0 } else { unseen(c) })).collect();
        let room = w.saturating_sub(x0 + 1) as usize;
        // a cap (or its blank) and a blank each side of the label
        let need = |cap: usize| {
            tabs.iter().map(|(c, n)| 4 + width(&truncate(subtab_label(c), cap)) + if *n > 0 { 2 + n.to_string().len() } else { 0 }).sum::<usize>()
        };
        let cap = [40usize, 24, 16, 10, 6].into_iter().find(|&c| need(c) <= room).unwrap_or(4);
        // the strip's titles stop a cell short of the block's edge
        let mut strip = pen.g.pen(pen.ground, Rect::new(x0, top, w.saturating_sub(x0 + 1), 1));
        let mut buttons = Vec::new();
        let mut x = x0;
        for (c, n) in &tabs {
            let active = Some(c.id.as_str()) == on;
            let xs = x;
            let label = truncate(subtab_label(c), cap);
            if active {
                x = parts::pill(&mut strip, x, top, &format!(" {label} "), parts::Pill { fill: p.bg2, ink: p.fg });
            } else {
                x = strip.put(x, top, &format!("  {label}"), Style::fg(p.grey1));
                if *n > 0 {
                    x = strip.put(x, top, &format!(" +{n}"), Style::fg(p.orange));
                }
                x = strip.put(x, top, "  ", Style::default());
            }
            if x > xs {
                buttons.push((xs, top, x - xs, format!("mg:subtab/{}/{}", b.id, c.id)));
            }
        }
        components::Drawn { grid: Some(g), buttons, lead: top, ..Default::default() }
    }

    /// Draw the head's lines from row `y0`, at most `max_rows` of them, and return the rows used.
    /// One row each, cut with an ellipsis; `wrap` (glance mode) wraps each to the width instead.
    /// Every row is a button to its block (`mg:head/<id>`), and each id on the needs line its own.
    /// `pen` is the pane's, on its ground; each row's text writes through a pen lent from it,
    /// clipped to end short of the row's right edge.
    fn draw_head(&mut self, pen: &mut Pen, lines: &[HeadLine], inp: &Input, rows: std::ops::Range<u16>, wrap: bool, wake: &mut Wake) -> u16 {
        let p = &EVERFOREST;
        let m = inp.cfg.motion();
        // the list's columns: the detail panel may hold the rest
        let w = if self.list_w > 0 { self.list_w.min(pen.g.w) } else { pen.g.w };
        let (gx, tx) = (2u16, 2 + components::TX);
        // text ends a cell short of the scrollbar's column, as rows do
        let edge = w.saturating_sub(2);
        let (y0, end) = (rows.start, rows.end);
        let mut y = y0;
        for l in lines {
            if y >= end {
                break;
            }
            // the purpose starts flush with the title, in the text's ink: it is what the rest is
            // read against, and in grey it was the faintest text on the board (2026-12-21)
            let tx = if l.kind == HeadKind::Purpose { gx } else { tx };
            let (glyph, gc, tc) = match l.kind {
                HeadKind::Purpose => (String::new(), p.green, p.fg),
                HeadKind::Running => (parts::spinner(inp.now, m).to_string(), p.yellow, p.fg),
                HeadKind::Needs => (icon::BELL.to_string(), p.purple, p.purple),
                HeadKind::Undelivered => (icon::WARN.to_string(), p.yellow, p.yellow),
                HeadKind::Waiting => (icon::HOURGLASS.to_string(), p.grey1, p.grey1),
                HeadKind::Stale => ("◷".to_string(), p.grey1, p.grey1),
            };
            if l.kind == HeadKind::Running {
                // spinner frames, or just the elapsed time's pace
                wake.every(inp.now, if m.on { 0.1 } else { 1.0 });
            }
            // a line that goes to no block is the document's own purpose: it folds the head
            let tok = match (l.kind, l.target.as_str()) {
                (HeadKind::Purpose, "") => "mg:headfold".to_string(),
                (_, "") => String::new(),
                (_, t) => format!("mg:head/{t}"),
            };
            let text = format!("{}{}", l.text, l.ids.join(", "));
            pen.put(gx, y, &glyph, Style::fg(gc).bold());
            if wrap {
                // three rows a line at most: a long goal must not push the other two off the strip
                const WRAP_MAX: usize = HEAD_WRAP;
                let tw = edge.saturating_sub(tx).max(1) as usize;
                let mut rows = vellum::text::wrap(&text, tw);
                if rows.len() > WRAP_MAX {
                    rows.truncate(WRAP_MAX);
                    let last = rows.pop().unwrap_or_default();
                    rows.push(format!("{}…", truncate(&last, tw.saturating_sub(1)).trim_end_matches('…')));
                }
                // the elapsed time ends the last row, which gives up text for it
                let right = l.right.replace("  ", " · ");
                let rw = width(&right);
                if rw > 0 && rw + 4 < tw {
                    let last = rows.pop().unwrap_or_default();
                    rows.push(truncate(&last, tw - rw - 3).into_owned());
                }
                let n = rows.len();
                for (i, row) in rows.iter().enumerate() {
                    if y >= end {
                        break;
                    }
                    if i + 1 == n && rw > 0 && rw + 4 < tw {
                        pen.put(edge.saturating_sub(rw as u16), y, &right, Style::fg(p.grey1));
                    }
                    pen.g.pen(pen.ground, Rect::new(tx, y, edge.saturating_sub(tx), 1)).put(tx, y, row, Style::fg(tc));
                    if !tok.is_empty() {
                        self.hits.push((1, y, w.saturating_sub(2), tok.clone()));
                    }
                    y += 1;
                }
                continue;
            }
            // authored text wraps, at every width (sulin, 2026-11-10: only what handlers pull in may
            // be cut): up to HEAD_WRAP rows a line. The elapsed time stays on the first row, and
            // the text wraps clear of it there
            let rw = width(&l.right) as u16;
            let full = edge.saturating_sub(tx).max(1) as usize;
            let first_w = full.saturating_sub(if rw > 0 { rw as usize + 2 } else { 0 }).max(1);
            let mut rows = if inp.view.head_folded { vec![truncate(&text, first_w).into_owned()] } else { vellum::text::wrap(&text, first_w) };
            if rw > 0 && rows.len() > 1 {
                // the rows after the first have the whole width
                let head = rows.remove(0);
                let rest = text.strip_prefix(head.as_str()).unwrap_or("").trim_start().to_string();
                rows = std::iter::once(head).chain(vellum::text::wrap(&rest, full)).collect();
            }
            if rows.len() > HEAD_WRAP {
                rows.truncate(HEAD_WRAP);
                let last = rows.pop().unwrap_or_default();
                rows.push(format!("{}…", truncate(&last, full.saturating_sub(1)).trim_end_matches('…')));
            }
            // each id is its own target, ahead of its row's: found in order in the wrapped rows
            let mut ids = l.ids.iter().peekable();
            for (i, row) in rows.iter().enumerate() {
                if y >= end {
                    break;
                }
                let row = if i == 0 { row.as_str() } else { row.trim_start() };
                pen.g.pen(pen.ground, Rect::new(tx, y, edge.saturating_sub(tx), 1)).put(tx, y, row, Style::fg(tc));
                if i == 0 && rw > 0 {
                    pen.put(edge.saturating_sub(rw), y, &l.right, Style::fg(p.grey1));
                }
                let mut from = if i == 0 { l.text.len().min(row.len()) } else { 0 };
                while let Some(id) = ids.peek() {
                    let Some(at) = row.get(from..).and_then(|r| r.find(id.as_str())) else { break };
                    let x = tx + width(&row[..from + at]) as u16;
                    self.hits.push((x, y, width(id) as u16, format!("mg:head/{id}")));
                    from += at + id.len();
                    ids.next();
                }
                if !tok.is_empty() {
                    self.hits.push((1, y, w.saturating_sub(2), tok.clone()));
                }
                y += 1;
            }
        }
        y - y0
    }

    /// Bring a block to the top of the view on the next frame (a click on a head line).
    pub fn goto(&mut self, id: &str) {
        self.goto = Some(id.to_string());
    }

    /// The changes tour (`]c`, `[c`): the next block, forward or back and wrapping, that changed
    /// since sulin last looked. Starts from where the tour last stopped, else the focus, else
    /// the top of the view. Blocks inside a folded section aren't in the list and are skipped.
    pub fn change_step(&mut self, forward: bool) -> Option<String> {
        let stops: Vec<usize> = self
            .order
            .iter()
            .enumerate()
            .filter(|(_, id)| self.changed.contains(id) || self.retained.get(id).map(|n| n.change.is_some()).unwrap_or(false))
            .map(|(i, _)| i)
            .collect();
        let pos = |id: &String| self.order.iter().position(|x| x == id);
        let toured = self.tour_at.as_ref().and_then(pos);
        let next = match toured.or_else(|| self.focus.as_ref().and_then(pos)).or_else(|| self.anchor.as_ref().and_then(|a| pos(&a.0))) {
            // a tour not begun starts on the first change at or after where he is
            Some(here) if forward => stops.iter().find(|&&i| i > here || (toured.is_none() && i == here)).or(stops.first()),
            Some(here) => stops.iter().rev().find(|&&i| i < here).or(stops.last()),
            None if forward => stops.first(),
            None => stops.last(),
        };
        let id = self.order[*next?].clone();
        self.tour_at = Some(id.clone());
        self.reveal(&id);
        Some(id)
    }

    fn set_anchor_from_scroll(&mut self) {
        // the topmost item whose span covers the scroll line
        // (of two side by side, the left one: a `columns` block's cells share their top)
        let mut best: Option<(&String, i32, u16)> = None;
        for (id, &(y, h)) in &self.item_pos {
            if id.starts_with('~') || h == 0 {
                continue;
            }
            let x = self.insets.get(id).map(|i| i.0).unwrap_or(0);
            if y <= self.scroll && self.scroll < y + h as i32 && best.map(|(_, by, bx)| y > by || (y == by && x < bx)).unwrap_or(true) {
                best = Some((id, y, x));
            }
        }
        self.anchor = best.map(|(id, y, _)| (id.clone(), self.scroll - y));
    }

    /// The token of the overlay (a toast) covering (x, y), if one does.
    pub fn overlay_at(&self, x: u16, y: u16) -> Option<&str> {
        self.overlays.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, t)| t.as_str())
    }

    /// The button token at (x, y), if a button is drawn there. An overlay wins over the buttons
    /// it covers: dismissing a toast must not press what he can't see under it.
    pub fn hit_at(&self, x: u16, y: u16) -> Option<&str> {
        if let Some(t) = self.overlay_at(x, y) {
            return Some(t);
        }
        self.hits.iter().find(|(hx, hy, hw, _)| *hy == y && x >= *hx && x < hx + hw).map(|(_, _, _, t)| t.as_str())
    }

    /// Is (x, y) in the detail panel (its rule included)?
    pub fn in_detail(&self, x: u16, y: u16) -> bool {
        self.detail_rect.map(|r| r.contains(x, y)).unwrap_or(false)
    }

    /// The block whose row is at (x, y): `item_at`, but never a row beside or behind the detail
    /// panel. What the pointer uses.
    pub fn row_at(&self, x: u16, y: u16) -> Option<&str> {
        if self.in_detail(x, y) || x >= self.list_w.max(1) {
            return None;
        }
        self.item_in(Some(x), y)
    }

    /// The column of a side-by-side `columns` block at (x, y), as screen cells: its columns
    /// (with the boxes around the block on its side) over the view's rows. None outside one. A
    /// selection that starts in one stays in it (app.rs, `sel_clip`). Asked by the row's place,
    /// not by the block under the pointer: a border or a blank beside the shorter cell is no
    /// block's, and is in a column still.
    pub fn track_at(&self, x: u16, y: u16) -> Option<Rect> {
        if self.in_detail(x, y) || x >= self.list_w.max(1) || y < self.view_top || y >= self.view_top + self.view_h {
            return None;
        }
        let cy = (y - self.view_top) as i32 + self.scroll;
        // the item grid starts one cell into the pane (the gutter), as in `item_in`
        let &(from, to) = self
            .cell_rows
            .iter()
            .filter(|(top, end, _)| *top <= cy && cy < *end)
            .flat_map(|(_, _, s)| s.iter())
            .find(|&&(from, to)| x > from && x <= to)?;
        Some(Rect::new(from + 1, self.view_top, to.saturating_sub(from), self.view_h))
    }

    /// Scroll the detail panel by `d` lines (`J` / `K`, the wheel over it).
    pub fn detail_scroll_by(&mut self, d: i32) {
        self.detail_scroll = (self.detail_scroll as i32 + d).clamp(0, self.detail_max as i32) as usize;
    }

    /// The block drawn at screen row `y`, if any (ghosts and the rule excluded). The pointer asks
    /// `row_at`, which knows the column too; the tests ask by row.
    #[cfg(test)]
    pub fn item_at(&self, y: u16) -> Option<&str> {
        self.item_in(None, y)
    }

    /// The block drawn at screen row `y` and, when `x` is given, in the column of a `columns`
    /// block that holds `x` (the two cells between the columns are no block's). Without `x`, of
    /// two blocks side by side the left one.
    fn item_in(&self, x: Option<u16>, y: u16) -> Option<&str> {
        // a row under a toast isn't the block he's pointing at
        if y < self.view_top || y >= self.view_top + self.view_h || self.overlays.iter().any(|(r, _)| y >= r.y && y < r.bottom()) {
            return None;
        }
        // (a held totals row is no block's row)
        if let Some((_, _, id)) = self.stuck.iter().rev().find(|(sy, rows, _)| y >= *sy && y < sy + rows) {
            return Some(id.as_str()).filter(|id| !id.starts_with('~'));
        }
        let cy = (y - self.view_top) as i32 + self.scroll;
        self.item_pos
            .iter()
            .filter(|(id, &(iy, h))| !id.starts_with('~') && h > 0 && iy <= cy && cy < iy + h as i32)
            // the item grid starts one cell into the pane (the gutter)
            .filter(|(id, _)| match (x, self.tracks.get(*id)) {
                (Some(x), Some(&(from, to))) => x > from && x <= to,
                _ => true,
            })
            .min_by_key(|(id, _)| self.insets.get(*id).map(|i| i.0).unwrap_or(0))
            .map(|(id, _)| id.as_str())
    }

    pub fn scroll_by(&mut self, d: i32) {
        self.scroll = (self.scroll + d).clamp(0, (self.total_h - self.view_h as i32).max(0));
        self.set_anchor_from_scroll();
    }

    pub fn move_focus(&mut self, d: i32) {
        if self.focusable.is_empty() {
            return;
        }
        let i = self.focus.as_ref().and_then(|f| self.focusable.iter().position(|x| x == f)).map(|i| i as i32).unwrap_or(-1);
        let n = (i + d).clamp(0, self.focusable.len() as i32 - 1) as usize;
        self.focus = Some(self.focusable[n].clone());
        self.scroll_to_focus = true;
    }

    /// Bring an item into view: focus it if it takes focus, else scroll it to the top.
    pub fn reveal(&mut self, id: &str) {
        if self.focusable.iter().any(|f| f == id) {
            self.focus = Some(id.to_string());
            self.scroll_to_focus = true;
        } else if let Some(&(y, _)) = self.item_pos.get(id) {
            self.scroll = y.clamp(0, (self.total_h - self.view_h as i32).max(0));
            self.set_anchor_from_scroll();
        }
    }

    /// The next item (forward or back, wrapping) whose text or title holds `q`, ignoring case,
    /// starting after the focused item or the top of the view.
    pub fn find(&self, doc: &Doc, q: &str, forward: bool) -> Option<String> {
        let q = q.to_lowercase();
        if q.is_empty() || self.order.is_empty() {
            return None;
        }
        let here = self.focus.as_ref().or(self.anchor.as_ref().map(|a| &a.0)).and_then(|f| self.order.iter().position(|x| x == f)).unwrap_or(0);
        let n = self.order.len();
        (1..=n)
            .map(|k| if forward { (here + k) % n } else { (here + n - k % n) % n })
            .map(|i| &self.order[i])
            .find(|id| doc.find(id).map(|b| format!("{} {}", b.s("text"), b.s("title")).to_lowercase().contains(&q)).unwrap_or(false))
            .cloned()
    }

    /// Move focus `n` section headers forward or back (`]]`, `[[`).
    pub fn section_step(&mut self, doc: &Doc, n: i32) {
        let secs: Vec<&String> = self.focusable.iter().filter(|id| doc.find(id).map(|b| b.kind == "section").unwrap_or(false)).collect();
        if secs.is_empty() {
            return;
        }
        let pos = |id: &str| self.order.iter().position(|x| x == id).unwrap_or(0) as i32;
        let here = self.focus.as_deref().map(pos).unwrap_or(-1);
        let target = if n > 0 {
            secs.iter().filter(|s| pos(s) > here).nth(n as usize - 1).or(secs.last())
        } else {
            secs.iter().rev().filter(|s| pos(s) < here).nth((-n) as usize - 1).or(secs.first())
        };
        if let Some(t) = target.map(|t| t.to_string()) {
            self.focus = Some(t);
            self.scroll_to_focus = true;
        }
    }

    pub fn flash(&mut self, id: &str, now: f64) {
        self.retained.flash(id, now);
        self.pulse.remove(id);
    }

    /// Blocks changed since this scene's artifact was last seen: a tab's badge while another tab
    /// is on screen (the app feeds a tab out of view through `set_doc`, never through `frame`).
    pub fn unseen_count(&self) -> usize {
        self.retained.nodes.values().filter(|n| n.unseen && !n.leaving).count()
    }
}

/// The table a row belongs to.
fn table_of<'a>(doc: &'a Doc, row: &str) -> Option<&'a Block> {
    doc.parent_of(row).filter(|t| t.kind == "table")
}

/// The rows of a table a view must have left, under a held header, for the table's totals row
/// to be held at its bottom.
const FOOT_ROOM: i32 = 4;

/// The rows of a drawn table's item that are its header and can be held at the top of the
/// view: the titles and the rule under them, without the blank rows above. 0 for a table with
/// no titles (cards, a table of unnamed columns): a rule alone says nothing worth holding.
fn header_rows(d: &components::Drawn, rows: u16) -> u16 {
    Some(rows.saturating_sub(d.lead)).filter(|h| *h >= 2).unwrap_or(0)
}

fn components_resolved(inp: &Input, b: &Block) -> bool {
    let empty = HashMap::new();
    let imgs = HashMap::new();
    let pulse = HashMap::new();
    let cx = Ctx {
        linked: true,
        route: "",
        stuck: false,
        consumer: "",
        sorts: &inp.view.sorts,
        doc: inp.doc,
        state: inp.state,
        p: &EVERFOREST,
        now: inp.now,
        wall: inp.wall,
        m: inp.cfg.motion(),
        delivered: inp.delivered,
        flash: &empty,
        progress: &empty,
        kitty: false,
        cell: inp.cell,
        images: &imgs,
        focused: None,
        pulse: &pulse,
        pulse_period: 1.0,
        pulse_breaths: 0.0,
        mouse: false,
        flog: false,
        cut: false,
        plots: Default::default(),
        entry: None,
    };
    components::question_resolved(&cx, b)
}

/// One toast as a box three rows tall filling `area`: a border in the level's colour (or none),
/// the glyph and text inside, the row it's about (if any) dim on the right, and its countdown
/// (`style`, one of `toast::COUNTDOWNS`; an error has none: it waits for a click). Every style
/// fades into the background over its last fifth; `pen` is clipped to `area`, so nothing it
/// draws runs past the box in a narrow pane.
fn draw_toast(pen: &mut Pen, p: &vellum::color::Palette, t: &crate::toast::Toast, left: f32, area: Rect, style: &str, border: &str) {
    let (x, y, w) = (area.x, area.y, area.w);
    if w < 8 {
        return;
    }
    let (gl, col) = match t.level.as_str() {
        "ok" => (icon::DONE, p.green),
        "warn" => (icon::WARN, p.yellow),
        "error" => (icon::BLOCKED, p.red),
        _ => (icon::INFO, p.blue),
    };
    // the fade: the last ~20% of its time (1.5 s of 8) eases everything toward the background;
    // every style fades at the very end, "fade" shows nothing else
    let fade = 1.0 - (left / 0.2).clamp(0.0, 1.0);
    let errorish = t.level == "error";
    let dim = |c: vellum::color::Rgb| c.mix(p.bg0, fade * 0.9);
    let (col, fg_main, fg_dim) = (dim(col), dim(p.fg), dim(p.grey1));
    // a ground tinted with the level's colour
    let ground = col.mix(p.bg0, 0.78).mix(p.bg0, fade);
    let inner = w.saturating_sub(2);
    let corners = match border {
        "light" => Some(parts::Corners::Light),
        "heavy" => Some(parts::Corners::Heavy),
        "double" => Some(parts::Corners::Double),
        "none" => None,
        _ => Some(parts::Corners::Round),
    };
    match corners {
        Some(c) => {
            pen.on(ground).fill(Rect::new(x + 1, y + 1, inner, 1));
            parts::frame(pen, area, &parts::Ring::Plain(col), c, 0.0, Motion::off());
        }
        // no frame: the tinted ground fills the whole box
        None => pen.on(ground).fill(area),
    }
    // the text and the countdown sit on the tinted ground; the edge countdown redraws the
    // bottom border, on the pane's
    let mut tp = pen.on(ground);
    // the countdown, by style; an error has none: it waits for a click
    let secs = (left.clamp(0.0, 1.0) as f64 * t.ttl).ceil() as u32;
    let mut right_w = 0u16;
    if !errorish {
        match style {
            "bar" => {
                // ▰ for the time left, ▱ for the time spent (sulin's pick of symbols)
                let n = 12usize;
                let on = ((left.clamp(0.0, 1.0) * n as f32).ceil() as usize).min(n);
                let s: String = (0..n).map(|i| if i < on { '▰' } else { '▱' }).collect();
                right_w = n as u16 + 1;
                tp.put(x + w.saturating_sub(right_w + 1), y + 1, &s, Style::fg(col));
            }
            "number" => {
                let s = format!("{secs}s");
                right_w = width(&s) as u16 + 1;
                tp.put(x + w.saturating_sub(right_w + 1), y + 1, &s, Style::fg(col).bold());
            }
            "dots" => {
                let n = 8usize;
                let on = ((left.clamp(0.0, 1.0) * n as f32).ceil() as usize).min(n);
                let s: String = (0..n).map(|i| if i < on { '●' } else { '○' }).collect();
                right_w = n as u16 + 1;
                tp.put(x + w.saturating_sub(right_w + 1), y + 1, &s, Style::fg(col));
            }
            "pie" => {
                // Nerd Font's circle slices, 8 steps from full to one slice
                let k = ((left.clamp(0.0, 1.0) * 8.0).ceil() as u32).clamp(1, 8);
                let gl = char::from_u32(0xF0A9E + k - 1).unwrap_or('●');
                let mut b = [0u8; 4];
                right_w = 2;
                tp.put(x + w.saturating_sub(right_w + 1), y + 1, gl.encode_utf8(&mut b), Style::fg(col).bold());
            }
            "edge" => {
                let lit = ((inner as f32) * left.clamp(0.0, 1.0)).round() as u16;
                for i in 0..inner {
                    tp.on(p.bg0).put(x + 1 + i, y + 2, "─", Style::fg(if i < lit { col } else { p.bg3 }));
                }
            }
            _ => {}
        }
    }
    let gx = tp.put(x + 2, y + 1, gl, Style::fg(col).bold());
    let about = if t.at.is_empty() { String::new() } else { format!("on {}", t.at) };
    let aw = width(&about) as u16 + if right_w > 0 { right_w + 1 } else { 0 };
    let room = inner.saturating_sub(aw + 6) as usize;
    // two cells after the glyph, as rows have (a nerd-font icon draws over its neighbour)
    tp.put(gx + 2, y + 1, &vellum::text::truncate(&t.text, room), Style::fg(fg_main).bold());
    if !about.is_empty() {
        tp.put(x + w.saturating_sub(aw + 2), y + 1, &about, Style::fg(fg_dim));
    }
}

/// A note's reaction as one gutter glyph.
pub fn note_glyph(r: &str) -> &'static str {
    match r {
        "more" => "+",
        "less" => "−",
        "keep" => "✓",
        "disagree" => "✗",
        "why" => "?",
        _ => "•",
    }
}

/// The activity the strip shows: the main session's latest, else a subagent's, plus how many
/// subagents are active. Activity older than its freshness window is a session that went away.
fn live_activity(acts: &[crate::store::Activity], wall: f64) -> Option<(crate::store::Activity, usize)> {
    let age = |a: &crate::store::Activity| wall - crate::util::parse_rfc3339(&a.since).unwrap_or(0.0);
    // a turn that ended stays "your turn" for an hour; a session silent mid-turn for 15 minutes is gone
    let fresh = |a: &&crate::store::Activity| a.state != "ended" && age(a) < if a.state == "idle" { 3600.0 } else { 900.0 };
    let agents = acts.iter().filter(|a| !a.agent.is_empty() && a.state != "idle" && age(a) < 300.0).count();
    let main = acts.iter().filter(|a| a.agent.is_empty()).find(fresh).or_else(|| acts.iter().find(|a| !a.agent.is_empty() && age(a) < 300.0))?;
    let agents = if main.agent.is_empty() { agents } else { agents.saturating_sub(1) };
    Some((main.clone(), agents))
}

/// The plan bar's cells on an agent's row.
const AGENT_BAR_W: u16 = 5;
/// The phase column: the longest phase word, `waiting 12m`.
const AGENT_PHASE_W: u16 = 11;

/// Where the columns of the agents' rows sit, shared by every row so they line up: the phase
/// word, the plan bar, and the plan's count with the widest count's width.
struct AgentCols {
    phase_x: u16,
    bar_x: u16,
    count_x: u16,
    count_w: u16,
}

/// The agents' columns for an item grid `iw` wide. The name column is as wide as the longest
/// name when the row has the room, and never under 12 cells.
fn agent_cols(groups: &[crate::consumer::Group], iw: u16, mouse: bool) -> AgentCols {
    let all = || groups.iter().flat_map(|g| &g.agents);
    let count_w = all().filter_map(|a| a.progress.as_ref()).map(|p| format!("{}/{}", p.done, p.total).len() as u16).max().unwrap_or(0);
    let plan_w = if count_w > 0 { AGENT_BAR_W + 1 + count_w + 2 } else { 0 };
    // a fan-out's rows sit two cells in; the columns are measured from there for every row
    let who_x = 5 + components::TX;
    let fixed = who_x + 2 + AGENT_PHASE_W + 1 + plan_w + if mouse { 9 } else { 0 } + 6;
    let widest = all().map(|a| width(&a.name) as u16).max().unwrap_or(0);
    let who_w = widest.min(iw.saturating_sub(fixed).max(12));
    let phase_x = who_x + who_w + 2;
    let bar_x = phase_x + AGENT_PHASE_W + 1;
    AgentCols { phase_x, bar_x, count_x: bar_x + AGENT_BAR_W + 1, count_w }
}

/// How often a printed age needs a frame: each second under a minute, each minute under an hour,
/// then hourly. An idle pane showing "3h ago" should sleep, not wake every 30 s to redraw it.
fn age_pace(age: f64) -> f64 {
    if age < 60.0 {
        1.0
    } else if age < 3600.0 {
        60.0
    } else {
        3600.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn frame_text(sc: &mut Scene, doc: &Doc, now: f64) -> String {
        frame_text_w(sc, doc, now, 60)
    }

    fn frame_text_w(sc: &mut Scene, doc: &Doc, now: f64, w: u16) -> String {
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let inp = Input {
            doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: false,
            project: "p",
            w,
            h: 16,
            activity: &[],
        };
        sc.frame(&inp).grid.to_text()
    }

    /// A plot in pixels (`Scene::plots`, which the app sets from what the terminal reported)
    /// hands the frame a picture under its block's id, over cells the block left blank on the
    /// picture's ground, so nothing of it is given up (`Placed::uncovered`). The focused plot
    /// draws on the focus highlight's ground. A row that carries a note keeps its cells.
    #[test]
    fn a_plot_in_pixels_hands_the_frame_a_picture_over_its_blank_cells() {
        use vellum::plot::{CellPx, Marks};
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "plot", "id": "p", "height": 6, "series": [{"label": "rps", "values": [1, 4, 2, 8, 5, 9, 3]}]}]}))
        .unwrap();
        let frame = |sc: &mut Scene, focused_pane: bool| {
            sc.frame(&Input {
                doc: &doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: 0.0,
                cfg: &cfg,
                kitty: true,
                cell: (10, 27),
                focused_pane,
                mouse: false,
                project: "p",
                w: 60,
                h: 16,
                activity: &[],
            })
        };
        let mut sc = Scene::new(&cfg);
        assert!(frame(&mut sc, false).pictures.is_empty(), "cells until the app says pixels");
        sc.plots = Marks::Pixels(CellPx { w: 10, h: 27 });
        for (focused, ground) in [(false, EVERFOREST.bg0), (true, EVERFOREST.bg1)] {
            sc.focus = focused.then(|| "p".to_string());
            let f = frame(&mut sc, focused);
            let [shown] = &f.pictures[..] else { panic!("one plot, one picture: {}", f.pictures.len()) };
            let (placed, image) = (shown.placed(), &shown.picture.image);
            assert_eq!((shown.key.as_str(), shown.picture.ground), ("p", ground), "focused: {focused}");
            assert_eq!((image.w, image.h), (placed.cols as u32 * 10, placed.rows as u32 * 27), "drawn for its cells");
            assert_eq!((placed.cols, placed.rows), (54, 6), "the body: every row, every column right of the labels");
            let kept = shown.uncovered(&f.grid).expect("its cells are blank");
            assert_eq!(kept.clip, Rect::new(placed.x as u16, placed.y as u16, placed.cols, placed.rows), "focused: {focused}\n{}", f.grid.to_text());
        }
        // a frame whose plot has nothing new is not painted again: the same pixels, shared
        let (a, b) = (frame(&mut sc, true), frame(&mut sc, true));
        assert!(std::rc::Rc::ptr_eq(&a.pictures[0].picture.image, &b.pictures[0].picture.image));
        sc.show_ids = true;
        let noted = frame(&mut sc, false);
        assert!(
            noted.pictures.is_empty() && noted.grid.to_text().chars().any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)),
            "a noted row draws braille"
        );
    }

    /// A proposal shows under its component with accept and decline until sulin answers that
    /// proposal; a newer one (another `at`) shows again.
    #[test]
    fn proposal_shows_until_answered() {
        let cfg = Config::default();
        let view = View::default();
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "question", "id": "Q1", "text": "cli or mcp?", "options": ["cli", "mcp"], "default": "cli",
             "proposal": {"verb": "pick", "value": "mcp", "why": "the agent needs it", "at": "2026-11-06T10:00:00Z"}}]}))
        .unwrap();
        let text = |state: &State| {
            let mut sc = Scene::new(&cfg);
            let inp = Input {
                doc: &doc,
                state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: false,
                project: "p",
                w: 70,
                h: 20,
                activity: &[],
            };
            sc.frame(&inp).grid.to_text()
        };
        let open = text(&State::default());
        assert!(open.contains("proposes") && open.contains("pick mcp") && open.contains("mg:accept/Q1") && open.contains("mg:decline/Q1"), "{open}");
        let mut st = State::default();
        let dec = |at: &str| crate::store::Decision {
            kind: "proposal".into(),
            value: json!({"at": at, "accepted": false}),
            by: crate::who::HUMAN.into(),
            at: at.into(),
            reason: None,
            via: None,
            seq: 1,
            under: None,
            hash: None,
        };
        st.decisions.insert("Q1#proposal".into(), dec("2026-11-06T10:00:00Z"));
        let done = text(&st);
        assert!(!done.contains("proposes") && !done.contains("Orphaned"), "{done}");
        st.decisions.insert("Q1#proposal".into(), dec("2026-11-06T09:00:00Z"));
        assert!(text(&st).contains("proposes"), "an answer to an older proposal leaves the new one open");
    }

    /// The title edge carries a count badge of blocks changed since sulin last looked, so a pane he
    /// isn't reading says how much moved (there is no in-list rule: a row of its own made the content jump).
    #[test]
    fn title_badge_counts_unseen_changes() {
        let cfg = Config::default();
        let state = State::default();
        let view = View { seen_at: "2026-11-06T10:00:00Z".into(), ..View::default() };
        let d1: Doc = serde_json::from_value(json!({"id": "a", "title": "plan", "rev": 1, "blocks": [
            {"type": "text", "id": "x", "text": "one"}, {"type": "text", "id": "y", "text": "two"}, {"type": "text", "id": "z", "text": "three"}]}))
        .unwrap();
        let mut d2 = d1.clone();
        d2.rev = 2;
        for (id, t) in [("x", "uno"), ("y", "dos")] {
            d2.apply(&crate::doc::Op::Set { id: id.into(), field: "text".into(), value: json!(t) }).unwrap();
        }
        let mut sc = Scene::new(&cfg);
        let mut top = |doc: &Doc, now: f64| {
            let inp = Input {
                doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: false,
                project: "p",
                w: 60,
                h: 16,
                activity: &[],
            };
            sc.frame(&inp).grid.to_text().lines().next().unwrap_or("").to_string()
        };
        assert!(!top(&d1, 0.0).contains(" new "));
        // a change seen within UNSEEN_TAG never shows the badge (a handler writing while he watches);
        // one that stays unseen does
        let t = top(&d2, 5.0);
        assert!(!t.contains(" new "), "{t}");
        let t = top(&d2, 5.0 + UNSEEN_TAG);
        assert!(t.contains(" 2 new "), "{t}");
    }

    /// A removed section and its child collapse and leave (a handler rewrites structure often, so a
    /// lingering ghost showed up as soon as handlers did), and while they collapse they keep their
    /// old order.
    #[test]
    fn removed_section_and_children_leave() {
        let with: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "section", "id": "jj", "title": "jj", "children": [
            {"type": "row", "id": "c1", "text": "commit one"},
            {"type": "section", "id": "wc", "title": "working copy", "children": [{"type": "row", "id": "f0", "text": "recs.ts"}]}]}]}))
        .unwrap();
        let mut without = with.clone();
        without.rev = 2;
        without.apply(&crate::doc::Op::Rm { id: "wc".into() }).unwrap();
        let mut sc = Scene::new(&Config::default());
        assert!(frame_text(&mut sc, &with, 0.0).contains("recs.ts"));
        let mid = frame_text(&mut sc, &without, 10.0);
        if let (Some(h), Some(f)) = (mid.find("working copy"), mid.find("recs.ts")) {
            assert!(h < f, "ghosts keep their order:\n{mid}");
        }
        for t in [10.05, 10.3, 11.0, 12.0] {
            frame_text(&mut sc, &without, t);
        }
        let end = frame_text(&mut sc, &without, 13.0);
        assert!(!end.contains("recs.ts") && !end.contains("working copy"), "{end}");
    }

    /// Once a removed block has collapsed it never draws again. The ghost used to outlive its
    /// leaving node by one frame and draw at full height, and with nothing animating that frame
    /// stayed up to 30 s; only the frame after the collapse shows it, so every frame is checked.
    #[test]
    fn a_collapsed_ghost_never_draws_again() {
        let with: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "row", "id": "keep", "text": "stays put"},
            {"type": "row", "id": "gone", "text": "lone row"},
            {"type": "section", "id": "wc", "title": "working copy", "children": [{"type": "row", "id": "f0", "text": "recs.ts"}]}]}))
        .unwrap();
        let mut without = with.clone();
        without.rev = 2;
        without.apply(&crate::doc::Op::Rm { id: "gone".into() }).unwrap();
        without.apply(&crate::doc::Op::Rm { id: "wc".into() }).unwrap();
        let clean = |t: f64, text: &str| {
            assert!(text.contains("stays put"), "t={t}:\n{text}");
            for gone in ["lone row", "working copy", "recs.ts"] {
                assert!(!text.contains(gone), "{gone:?} drawn at t={t}, after its collapse:\n{text}");
            }
        };
        // at the frame rate: the collapse (0.18 s) runs, then three seconds of frames
        let mut sc = Scene::new(&Config::default());
        assert!(frame_text(&mut sc, &with, 0.0).contains("lone row"));
        assert!(frame_text(&mut sc, &without, 10.0).contains("lone row"), "it collapses from where it was");
        for i in 1..=100 {
            let t = 10.0 + i as f64 / 30.0;
            let text = frame_text(&mut sc, &without, t);
            if t > 10.25 {
                clean(t, &text);
            }
        }
        // and when the pane slept through the collapse: the first frame after it, and the next
        let mut sc = Scene::new(&Config::default());
        frame_text(&mut sc, &with, 0.0);
        frame_text(&mut sc, &without, 10.0);
        for t in [11.0, 11.03, 11.5, 12.0, 41.0, 41.03] {
            clean(t, &frame_text(&mut sc, &without, t));
        }
    }

    /// A review board: an open bordered section holding a paragraph and a card, a folded one
    /// under it, and a paragraph after.
    fn findings() -> Doc {
        serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "text", "id": "intro", "text": "Two findings."},
            {"type": "section", "id": "f1", "title": "Retry storm", "border": true, "note": "checkout.rs", "children": [
                {"type": "text", "id": "f1a", "text": "The loop has no backoff."},
                {"type": "question", "id": "f1q", "text": "Post it?", "options": ["yes", "no"]}]},
            {"type": "section", "id": "f2", "title": "Pager skips Sunday", "border": true, "folded": true, "children": [
                {"type": "text", "id": "f2a", "text": "hidden words"}, {"type": "text", "id": "f2b", "text": "more of them"}]},
            {"type": "text", "id": "after", "text": "after the boxes"}]}))
        .unwrap()
    }

    /// A section with `border` is a box: open, its top border carries the mark, the title and
    /// the note, its sides run down beside its children (a blank cell in from each), and its
    /// bottom border closes it under the last child. Folded, it is exactly two rows: the top
    /// border with the title kept and what is inside counted at its right, and the bottom
    /// border directly under it. Boxes stack with no row between them.
    #[test]
    fn a_bordered_section_is_a_box_and_folds_to_its_two_borders() {
        let (cfg, state, doc) = (Config::default(), State::default(), findings());
        let text = |sc: &mut Scene, view: &View| {
            let inp = Input {
                doc: &doc,
                state: &state,
                view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: true,
                project: "p",
                w: 44,
                h: 30,
                activity: &[],
            };
            sc.frame(&inp).grid.to_text()
        };
        let mut sc = Scene::new(&cfg);
        let t = text(&mut sc, &View::default());
        let lines: Vec<&str> = t.lines().map(str::trim).collect();
        let at = |what: &str| lines.iter().position(|l| l.contains(what)).unwrap_or_else(|| panic!("no {what:?} in\n{t}"));
        let bottom = format!("╰{}╯", "─".repeat(38));
        // open: the 40 cells between the pane's margins
        let (head, end) = (at("Retry storm"), at("Pager skips Sunday") - 1);
        assert!(lines[head].starts_with(&format!("╭─ {} Retry storm ─", icon::DOWN)) && lines[head].ends_with("─ checkout.rs ─╮"), "{t}");
        assert_eq!(lines[end], bottom, "{t}");
        for l in &lines[head..=end] {
            assert_eq!(width(l), 40, "every row of the box is its width: {l:?}\n{t}");
        }
        for l in &lines[head + 1..end] {
            assert!(l.starts_with('│') && l.ends_with('│'), "a side each end: {l:?}\n{t}");
        }
        assert!(lines[head + 1].starts_with("│ The loop has no backoff."), "{t}");
        assert!(
            lines[head + 3].starts_with(&format!("│▌ {} f1q Post it?", icon::QUESTION)),
            "a question card inside: its bar where a focused row's is: {t}"
        );
        // folded: one row, a rule with straight ends: the title kept, the count at the right,
        // then the next block
        let f2 = at("Pager skips Sunday");
        assert!(lines[f2].starts_with(&format!("── {} Pager skips Sunday ─", icon::RIGHT)) && lines[f2].ends_with("─ 2 items ──"), "{t}");
        assert_eq!(width(lines[f2]), 40, "the rule is the box's width\n{t}");
        assert_eq!(lines[f2 + 1], "after the boxes", "{t}");
        assert!(!t.contains("hidden words"), "{t}");
        let (y, h) = sc.item_pos["f2"];
        assert_eq!((h, sc.item_pos["~end-f2"]), (1, (y + 1, 0)), "the folded section is one row: no bottom border");
        // folding the open one (the view's fold) gives the same one row
        let mut view = View::default();
        view.folds.insert("f1".into(), true);
        let t = text(&mut Scene::new(&cfg), &view);
        let lines: Vec<&str> = t.lines().map(str::trim).collect();
        let f1 = lines.iter().position(|l| l.contains("Retry storm")).unwrap();
        assert!(lines[f1].starts_with(&format!("── {} Retry storm ─", icon::RIGHT)), "{t}");
        assert!(lines[f1 + 1].contains("Pager skips Sunday") && !t.contains("no backoff") && !t.contains(&bottom), "{t}");
    }

    /// The scene asks `components::boxed`, so a section with `variant: "emphasis"` (and
    /// `card`) is a box like `border: true`: sides beside its children and a bottom border, in
    /// the section's tone at rest, and a blank row above it when it follows something open. A
    /// quiet section is no box, and sits tight under what is above it.
    #[test]
    fn an_emphasis_section_is_a_box_in_its_tone_and_a_quiet_one_is_not() {
        let (cfg, state, view) = (Config::default(), State::default(), View::default());
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "text", "id": "intro", "text": "Above."},
            {"type": "section", "id": "e", "title": "Hot", "variant": "emphasis", "tone": "red", "children": [
                {"type": "text", "id": "ea", "text": "first words"}, {"type": "text", "id": "eb", "text": "second words"}]},
            {"type": "text", "id": "mid", "text": "Between."},
            {"type": "section", "id": "q", "title": "Logs", "variant": "quiet", "children": [{"type": "text", "id": "qa", "text": "log words"}]}]}))
        .unwrap();
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: true,
            project: "p",
            w: 44,
            h: 30,
            activity: &[],
        };
        let mut sc = Scene::new(&cfg);
        let g = sc.frame(&inp).grid;
        let t = g.to_text();
        let lines: Vec<&str> = t.lines().collect();
        let at = |what: &str| lines.iter().position(|l| l.contains(what)).unwrap_or_else(|| panic!("no {what:?} in\n{t}"));
        let (head, end) = (at("Hot"), at("Between.") - 1);
        assert_eq!(lines[head - 1].trim(), "", "a blank row above the open box\n{t}");
        assert!(lines[head].trim().starts_with('╭'), "{t}");
        for l in &lines[head + 1..end] {
            assert!(l.trim().starts_with("│ ") && l.trim().ends_with(" │"), "sides beside its children: {l:?}\n{t}");
        }
        assert!(lines[end].trim().starts_with('╰') && lines[end].trim().ends_with('╯'), "a bottom border: {:?}\n{t}", lines[end]);
        // the sides and the bottom border wear the tone, as the top does
        let x = |y: usize, ch: char| lines[y].chars().position(|c| c == ch).unwrap() as u16;
        let p = &vellum::color::EVERFOREST;
        assert_eq!(g.get(x(head + 1, '│'), (head + 1) as u16).unwrap().style.fg, Some(p.red), "side\n{t}");
        assert_eq!(g.get(x(end, '╰'), end as u16).unwrap().style.fg, Some(p.red), "bottom\n{t}");
        // quiet: no box, no blank row between "Between." and its header
        let q = at("Logs");
        assert_eq!(q, at("Between.") + 1, "a quiet header sits tight\n{t}");
        assert!(!lines[q].contains('╭') && !lines[q + 1].contains('│'), "{t}");
    }

    /// Two open boxes one after the other have a blank row between them, so each reads as its
    /// own thing; as soon as either is folded they sit tight, and a list of folded findings is
    /// two rows a finding with nothing between.
    #[test]
    fn open_boxes_stand_a_row_apart_and_folded_ones_stack_tight() {
        let (cfg, state) = (Config::default(), State::default());
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "section", "id": "o1", "title": "One", "border": true, "children": [{"type": "text", "id": "o1a", "text": "first words"}]},
            {"type": "section", "id": "o2", "title": "Two", "border": true, "children": [{"type": "text", "id": "o2a", "text": "second words"}]},
            {"type": "section", "id": "o3", "title": "Three", "border": true, "count": false, "children": [{"type": "text", "id": "o3a", "text": "third words"}]}]}))
        .unwrap();
        let rows = |folded: &[&str]| {
            let mut view = View::default();
            for id in folded {
                view.folds.insert(id.to_string(), true);
            }
            let inp = Input {
                doc: &doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: true,
                project: "p",
                w: 44,
                h: 30,
                activity: &[],
            };
            let mut sc = Scene::new(&cfg);
            let t = sc.frame(&inp).grid.to_text();
            // each row of the list by its first glyph: a top border, a side, a bottom border, a blank
            t.lines().skip(2).map(|l| l.trim().chars().next().unwrap_or(' ')).take(11).collect::<String>()
        };
        assert_eq!(rows(&[]), "╭│╰ ╭│╰ ╭│╰", "all open: a row apart");
        assert_eq!(rows(&["o2"]), "╭│╰─╭│╰    ", "a folded one sits tight against both neighbours");
        assert_eq!(rows(&["o1", "o2", "o3"]), "───        ", "all folded: one rule each, nothing between");
    }

    /// An open box stands a row apart from whatever is drawn above it, not only from another
    /// open box: seen on the first `mixed` board picture (2026-12-17), where the Notes box
    /// started flush under the decided row before it. Directly under its parent's header, the
    /// board's first item and after a folded box it sits tight, and a folded box always does.
    #[test]
    fn an_open_box_stands_a_row_apart_from_the_row_above_it() {
        let (cfg, state) = (Config::default(), State::default());
        let boxed = |id: &str, folded: bool| json!({"type": "section", "id": id, "title": id, "border": true, "folded": folded, "count": false, "children": [{"type": "text", "id": format!("{id}a"), "text": "words"}]});
        let rows = |blocks: serde_json::Value| {
            let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": blocks})).unwrap();
            let view = View::default();
            let inp = Input {
                doc: &doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: true,
                project: "p",
                w: 44,
                h: 30,
                activity: &[],
            };
            let t = Scene::new(&cfg).frame(&inp).grid.to_text();
            // each row of the list by its first glyph: a top border, a side, a bottom border, a
            // blank, or a letter for a row of text
            let s: String = t.lines().skip(2).map(|l| l.trim().chars().next().unwrap_or(' ')).take(9).collect();
            (s, t)
        };
        // the first glyph of the row after the one holding `what`: ' ' for a blank row
        let next = |t: &str, what: &str| {
            let mut ls = t.lines().skip_while(|l| !l.contains(what));
            ls.next().unwrap_or_else(|| panic!("no {what:?}:\n{t}"));
            ls.next().map(|l| l.trim().chars().next().unwrap_or(' ')).unwrap_or(' ')
        };
        let todo = json!({"type": "todo", "id": "t", "text": "step"});
        let (_, t) = rows(json!([todo, boxed("b", false)]));
        assert_eq!(next(&t, "step"), ' ', "a row then an open box: one blank between\n{t}");
        assert!(t.lines().skip_while(|l| !l.contains("step")).nth(2).unwrap().trim().starts_with('╭'), "and only one\n{t}");
        let (_, t) = rows(json!([todo, boxed("b", true)]));
        assert_eq!(next(&t, "step"), '─', "a row then a folded box: none\n{t}");
        let (s, t) = rows(json!([boxed("b", false)]));
        assert!(s.starts_with("╭│╰"), "the board's first item: none\n{t}");
        let (_, t) = rows(json!([{"type": "section", "id": "p", "title": "Parent", "children": [boxed("b", false)]}]));
        assert_eq!(next(&t, "Parent"), '╭', "under its parent's header: none\n{t}");
        let (s, t) = rows(json!([boxed("f", true), boxed("b", false)]));
        assert!(s.starts_with("─╭│╰"), "after a folded box: none\n{t}");
    }

    /// `count: false` on a section takes its count away: the number after a folded unbordered
    /// title, and the "N items" a folded box shows when it has no summary and no note.
    #[test]
    fn a_section_with_count_false_shows_no_count() {
        let doc = |count: bool| -> Doc {
            serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
                {"type": "section", "id": "p", "title": "Plain", "folded": true, "count": count, "children": [{"type": "text", "id": "pa", "text": "words"}]},
                {"type": "section", "id": "b", "title": "Boxed", "border": true, "folded": true, "count": count, "children": [{"type": "text", "id": "ba", "text": "words"}]}]}))
            .unwrap()
        };
        let line = |t: &str, what: &str| t.lines().find(|l| l.contains(what)).unwrap().trim().to_string();
        let on = frame_text_w(&mut Scene::new(&Config::default()), &doc(true), 0.0, 44);
        assert!(line(&on, "Plain").contains('1') && line(&on, "Boxed").contains(" 1 item "), "{on}");
        let off = frame_text_w(&mut Scene::new(&Config::default()), &doc(false), 0.0, 44);
        assert!(!line(&off, "Plain").contains('1') && !line(&off, "Boxed").contains("item"), "{off}");
    }

    /// A row removed from inside a box collapses inside it: while its ghost is on screen every
    /// row between the box's borders still has both sides, and the box closes under it.
    #[test]
    fn a_row_removed_inside_a_box_leaves_between_its_sides() {
        let with: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "section", "id": "s", "title": "Box", "border": true, "children": [
                {"type": "row", "id": "r1", "text": "stays"}, {"type": "row", "id": "r2", "text": "leaves soon"}, {"type": "row", "id": "r3", "text": "last one"}]},
            {"type": "row", "id": "below", "text": "row below"}]})).unwrap();
        let mut without = with.clone();
        without.rev = 2;
        without.apply(&crate::doc::Op::Rm { id: "r2".into() }).unwrap();
        let mut last = without.clone();
        last.rev = 3;
        last.apply(&crate::doc::Op::Rm { id: "r3".into() }).unwrap();
        let mut sc = Scene::new(&Config::default());
        frame_text_w(&mut sc, &with, 0.0, 44);
        let mut ghosts = 0;
        for (doc, t0, gone) in [(&without, 10.0, "leaves soon"), (&last, 20.0, "last one")] {
            for i in 0..=30 {
                let t = frame_text_w(&mut sc, doc, t0 + i as f64 / 30.0, 44);
                let lines: Vec<&str> = t.lines().map(str::trim).collect();
                let (head, end) = (lines.iter().position(|l| l.starts_with('╭')).unwrap(), lines.iter().position(|l| l.starts_with('╰')).unwrap());
                for l in &lines[head + 1..end] {
                    assert!(
                        l.starts_with("│ ") && l.ends_with(" │") && width(l) == 40,
                        "a row of the box without its sides at {t0}+{i}/30: {l:?}\n{t}"
                    );
                }
                assert!(lines[end + 1].contains("row below"), "the box closes over its rows: {t}");
                let at = lines.iter().position(|l| l.contains(gone));
                assert!(at.map(|a| a > head && a < end).unwrap_or(true), "the ghost is inside the box: {t}");
                ghosts += at.is_some() as usize;
            }
        }
        assert!(ghosts > 0, "the removed rows were seen leaving");
    }

    /// The focus tints its row's ground and nothing else: a pill on the row keeps its body, so
    /// its caps (drawn in the body's colour) and its body stay one shape. (The tint replaced
    /// every ground on the row, the pill's body with it, and left the caps darker than the
    /// body: seen on a focused section's count, 2026-12-16. The count is plain text since
    /// 2026-12-19; a table row's pill cell holds the case now.)
    #[test]
    fn a_pill_on_the_focused_row_keeps_its_body_under_the_tint() {
        let (cfg, state, view) = (Config::default(), State::default(), View::default());
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "table", "id": "t", "columns": [{"key": "n", "title": "Name"}, {"key": "st", "title": "State", "kind": "pill"}], "children": [
                {"type": "tr", "id": "s", "cells": {"n": "Plain", "st": "open"}}]}]}))
        .unwrap();
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: true,
            mouse: true,
            project: "p",
            w: 44,
            h: 30,
            activity: &[],
        };
        let mut sc = Scene::new(&cfg);
        sc.focus = Some("s".into());
        let g = sc.frame(&inp).grid;
        let p = &EVERFOREST;
        let (y, line) = g.to_text().lines().enumerate().find(|(_, l)| l.contains("Plain")).map(|(y, l)| (y as u16, l.to_string())).unwrap();
        let cap = line.chars().position(|c| c.to_string() == parts::CAP_L).expect("the pill's left cap") as u16;
        let cap_r = line.chars().position(|c| c.to_string() == parts::CAP_R).expect("the pill's right cap") as u16;
        let at = |x: u16| g.get(x, y).unwrap().style;
        let tint = at(1).bg;
        assert!(tint.is_some() && tint != Some(p.bg0), "the row is tinted");
        assert_eq!((at(cap).bg, at(cap_r).bg), (tint, tint), "the caps sit on the tint");
        for x in cap + 1..cap_r {
            assert_eq!(at(x).bg, at(cap).fg, "the body is the caps' colour");
            assert_ne!(at(x).bg, tint, "and is not the tint");
        }
    }

    /// Where a click folds a bordered section: anywhere on its top border (the row is the
    /// section's, as an unbordered header is); folded, that rule is all there is of it. An open
    /// box's bottom border is not a button: it is far from the title, and a stray click there
    /// would hide what is being read.
    #[test]
    fn a_bordered_sections_top_border_is_its_row_and_its_bottom_is_no_button() {
        let (cfg, state, view, doc) = (Config::default(), State::default(), View::default(), findings());
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: true,
            mouse: true,
            project: "p",
            w: 44,
            h: 30,
            activity: &[],
        };
        let mut sc = Scene::new(&cfg);
        sc.frame(&inp);
        let row = |id: &str| (sc.view_top as i32 + sc.item_pos[id].0 - sc.scroll) as u16;
        for x in [2, 5, 20, 41] {
            assert_eq!(sc.row_at(x, row("f2")), Some("f2"), "the top border at {x}");
            assert_eq!(sc.item_pos["~end-f2"].1, 0, "a folded box has no bottom border");
            assert_eq!(sc.row_at(x, row("f1")), Some("f1"));
            assert_eq!(sc.hit_at(x, row("~end-f1")), None, "an open box's bottom border at {x}");
        }
        assert_eq!(sc.row_at(5, row("~end-f1")), None, "nor is it a row");
    }

    /// Rows removed inside a folded section were never on screen, so they leave without a ghost.
    /// (Each got one, placed at the top of the pane because its predecessor wasn't listed;
    /// finished sections fold themselves and handlers rewrite them.)
    #[test]
    fn rows_removed_inside_a_fold_are_never_drawn() {
        let with: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "row", "id": "top", "text": "first row"},
            {"type": "section", "id": "s", "title": "finished", "children": [
                {"type": "row", "id": "h1", "text": "hidden one"}, {"type": "row", "id": "h2", "text": "hidden two"}, {"type": "row", "id": "h3", "text": "hidden three"}]},
            {"type": "row", "id": "below", "text": "row below"}]})).unwrap();
        let mut without = with.clone();
        without.rev = 2;
        without.apply(&crate::doc::Op::Rm { id: "h1".into() }).unwrap();
        without.apply(&crate::doc::Op::Rm { id: "h2".into() }).unwrap();
        // the row under the fold goes too: its nearest listed neighbour is the section header
        let mut last = without.clone();
        last.rev = 3;
        last.apply(&crate::doc::Op::Rm { id: "below".into() }).unwrap();
        let cfg = Config::default();
        let state = State::default();
        let mut view = View::default();
        view.folds.insert("s".into(), true);
        let mut sc = Scene::new(&cfg);
        let mut text = |doc: &Doc, now: f64| {
            let inp = Input {
                doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: false,
                project: "p",
                w: 60,
                h: 16,
                activity: &[],
            };
            sc.frame(&inp).grid.to_text()
        };
        let t0 = text(&with, 0.0);
        assert!(t0.contains("finished") && !t0.contains("hidden"), "folded: {t0}");
        for i in 0..=60 {
            let t = 10.0 + i as f64 / 30.0;
            let f = text(&without, t);
            assert!(!f.contains("hidden"), "a row from inside the fold drawn at t={t}:\n{f}");
            assert!(f.find("first row") < f.find("finished"), "t={t}:\n{f}");
        }
        let f = text(&last, 20.0);
        let (sec, below) = (f.find("finished").unwrap(), f.find("row below").expect("it collapses in place"));
        assert!(sec < below, "the ghost sits under the folded section, not at the top:\n{f}");
        for t in [20.5, 20.53, 21.0] {
            let f = text(&last, t);
            assert!(!f.contains("row below") && !f.contains("hidden"), "t={t}:\n{f}");
        }
    }

    /// Wrapped text that reflows on a resize shows at its new height in the same frame: the
    /// height spring is for content changes, and animating a reflow read as the section sliding
    /// in while one-line sections snapped (2026-11-06).
    #[test]
    fn resize_reflow_snaps() {
        let doc: Doc =
            serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "section", "id": "o", "title": "Overview", "children": [
            {"type": "bullet", "id": "b1", "text": "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu"},
            {"type": "bullet", "id": "b2", "text": "LAST"}]}]}))
            .unwrap();
        let mut sc = Scene::new(&Config::default());
        frame_text_w(&mut sc, &doc, 0.0, 60);
        frame_text_w(&mut sc, &doc, 5.0, 60);
        // 40: the narrowest pane that still draws rows (under it is glance mode)
        let narrow = frame_text_w(&mut sc, &doc, 5.01, 40);
        assert!(narrow.contains("lambda") && narrow.contains("LAST"), "{narrow}");
    }

    /// Every component draws at any pane width without panicking (unsigned width math
    /// underflowed at 20-26 columns in debug builds). Three of them are stale (an
    /// `as_of` the pane cannot read): narrowed by their note, grey, one line.
    #[test]
    fn every_kind_at_every_width() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "section", "id": "s", "title": "All", "children": [
            {"type": "text", "id": "x", "text": "hello **bold** `code`"},
            {"type": "code", "id": "cd", "text": "fn main() {\n\tprintln!(\"a long line that will not fit\");\n}", "language": "rust"},
            {"type": "tail", "id": "tl", "title": "cargo test", "lines": 4},
            {"type": "bullet", "id": "b", "text": "a bullet that wraps", "children": [{"type": "bullet", "id": "b2", "text": "sub"}]},
            {"type": "todo", "id": "t", "text": "todo", "status": "doing", "note": "n"},
            {"type": "progress", "id": "p", "of": "s"},
            {"type": "timer", "id": "tm", "since": "2026-11-06T10:00:00Z", "label": "l"},
            {"type": "status", "id": "st", "text": "cargo test", "state": "pass", "result": "ok", "spark": [1, 2, 3, 4, 5], "target": "https://x", "as_of": "yesterday", "stale_after": "1m"},
            {"type": "question", "id": "q", "text": "which?", "options": ["a", "b"], "default": "a", "why": "why", "as_of": "yesterday", "stale_after": "1m"},
            {"type": "claim", "id": "c", "text": "claim"},
            {"type": "decided", "id": "d", "text": "dec", "by": "author"},
            {"type": "link", "id": "l", "text": "link", "target": "https://example.com"},
            {"type": "image", "id": "im", "path": "/nonexistent.png", "alt": "alt"},
            {"type": "row", "id": "r", "text": "row", "glyph": "spin", "tag": "t", "detail": "d", "as_of": "yesterday", "stale_after": "1m"},
            {"type": "graph", "id": "gr", "children": [{"type": "node", "id": "n1", "text": "n1", "note": "a note", "uses": ["n2"], "children": [
                {"type": "node", "id": "n2", "text": "名前 node", "uses": ["n1", "n2"]}]}, {"type": "node", "id": "n3", "folded": true, "children": [{"type": "node", "id": "n4"}]}]},
            {"type": "graph", "id": "gr2", "empty": "nothing mapped"}]}]}))
        .unwrap();
        let trail: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "section", "id": "s", "title": "All", "children": [
            {"type": "stops", "id": "tr", "children": [
                {"type": "stop", "id": "s1", "name": "daemon", "text": "does it 名前", "why": "one\ntwo **b**", "risk": "it breaks", "role": "changed", "children": [
                    {"type": "diff", "id": "s1d", "bare": true, "asks": false, "path": "a.rs", "text": "@@ -1 +1 @@\n-let a = 1;\n+let a = 2;"},
                    {"type": "table", "id": "s1t", "columns": [{"key": "c", "title": "c"}], "children": [{"type": "tr", "id": "s1r", "cells": {"c": "v"}}]},
                    {"type": "stop", "id": "s2", "role": "leans", "name": "pane", "guess": true, "takes": "a rev"},
                    {"type": "stop", "id": "s3", "role": "dead-end", "text": "tried", "rebuilt": true, "joins": true}]},
                {"type": "stop", "id": "s4", "takes": "a line of text", "name": "chat", "guess": true}]}]}]}))
        .unwrap();
        for w in 1..48 {
            let mut sc = Scene::new(&Config::default());
            frame_text_w(&mut sc, &doc, 0.0, w);
            frame_text_w(&mut Scene::new(&Config::default()), &trail, 0.0, w);
        }
    }

    /// With motion off a spinner is a still glyph: the frame asks for no wake-up.
    #[test]
    fn motion_off_spinner_sleeps() {
        let doc: Doc =
            serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "todo", "id": "t", "text": "x", "status": "doing"}]})).unwrap();
        let cfg = Config { motion: "off".into(), ..Config::default() };
        let (state, view) = (State::default(), View::default());
        let mut sc = Scene::new(&cfg);
        let inp = |now| Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: false,
            project: "p",
            w: 60,
            h: 16,
            activity: &[],
        };
        sc.frame(&inp(0.0));
        // slow clock ticks may remain (ages, fades); spinner frames (100 ms) must not
        for t in [5.0, 50.0] {
            let ms = sc.frame(&inp(t)).wake.timeout_ms(t);
            assert!(!(0..1000).contains(&ms), "woke in {ms} ms at t={t}");
        }
    }

    /// With the mouse on, each todo shows the buttons its owner allows as click targets, no
    /// hover needed.
    #[test]
    fn todo_controls_follow_who_owns_the_step() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "todo", "id": "o", "text": "open"},
            {"type": "todo", "id": "r", "text": "running", "status": "doing"},
            {"type": "todo", "id": "d", "text": "finished", "status": "done"}]}))
        .unwrap();
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let mut sc = Scene::new(&cfg);
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: true,
            project: "p",
            w: 60,
            h: 16,
            activity: &[],
        };
        let text = sc.frame(&inp).grid.to_text();
        let toks: Vec<&str> = sc.hits.iter().map(|h| h.3.as_str()).collect();
        // the open step's circle cycles to next; the running step has one stop; the finished
        // step has nothing: done is the author's to set, never sulin's
        assert_eq!(toks, ["mg:todo/o=next", "mg:todo/r=skipped", "mg:head/r"], "{text}");
        assert!(text.contains(" stop") && !text.contains(" done") && !text.contains(" skip"), "{text}");
        let (x, y, _, _) = sc.hits[0].clone();
        assert_eq!(sc.hit_at(x + 1, y), Some("mg:todo/o=next"));
    }

    #[test]
    fn a_long_claim_wraps_and_renders_its_bold() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "claim", "id": "c", "text": "**The lead** is bold and the rest of this claim runs well past one line of a narrow pane, ending in zebra"}
        ]})).unwrap();
        let text = frame_text_w(&mut Scene::new(&Config::default()), &doc, 0.0, 50);
        assert!(text.contains("zebra"), "the tail of the claim is on screen:\n{text}");
        assert!(text.contains("The lead") && !text.contains("**"), "bold markers are styling, not text:\n{text}");
    }

    #[test]
    fn a_question_lights_nothing_until_picked_and_its_answers_are_the_buttons() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "question", "id": "Q1", "text": "which?", "options": ["files", "sqlite"], "suggest": "files"}
        ]}))
        .unwrap();
        let (cfg, view, state) = (Config::default(), View::default(), State::default());
        let mut sc = Scene::new(&cfg);
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: true,
            project: "p",
            w: 60,
            h: 16,
            activity: &[],
        };
        let text = sc.frame(&inp).grid.to_text();
        let toks: Vec<&str> = sc.hits.iter().map(|h| h.3.as_str()).filter(|t| t.starts_with("mg:pick/")).collect();
        assert_eq!(toks, vec!["mg:pick/Q1=files", "mg:pick/Q1=sqlite"], "{text}");
        assert!(!text.contains("mg:pick"), "with the mouse on, no token is drawn:\n{text}");
        assert!(!text.contains(icon::RADIO_ON), "no answer is lit before a pick:\n{text}");
        let files = text.lines().find(|l| l.contains("files")).unwrap();
        assert!(
            files.contains("suggested") && !text.contains("default") && !text.contains("wait for me"),
            "the suggestion is said on its answer:\n{text}"
        );
        assert!(sc.hits.iter().any(|h| h.3 == "mg:talk/Q1") && text.contains("talk about it first"), "{text}");
    }

    #[test]
    fn a_focused_header_leaves_the_gap_above_it_unlit() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "section", "id": "s1", "title": "One", "children": [{"type": "text", "id": "x", "text": "body"}]},
            {"type": "section", "id": "s2", "title": "Two", "children": []}
        ]}))
        .unwrap();
        let (cfg, state) = (Config::default(), State::default());
        let view: View = serde_json::from_value(json!({"focus": "s2"})).unwrap();
        let mut sc = Scene::new(&cfg);
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: true,
            mouse: true,
            project: "p",
            w: 40,
            h: 16,
            activity: &[],
        };
        sc.frame(&inp);
        sc.focus = Some("s2".into());
        let text = sc.frame(&inp).grid.to_text();
        let lit: Vec<&str> = text.lines().filter(|l| l.contains('▌')).collect();
        assert_eq!(lit.len(), 1, "one lit row:\n{text}");
        assert!(lit[0].contains("Two"), "and it is the header, not the blank row above:\n{text}");
    }

    #[test]
    fn a_long_step_wraps_and_its_note_drops_below() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "todo", "id": "n1", "text": "**The lead** and then a step whose text runs well past one line of a narrow pane, ending in zebra", "note": "done when: the whole of this note can be read, down to quagga"},
            {"type": "todo", "id": "n2", "text": "short", "note": "aside"}
        ]})).unwrap();
        let text = frame_text_w(&mut Scene::new(&Config::default()), &doc, 0.0, 50);
        assert!(text.contains("zebra") && text.contains("quagga"), "nothing is cut:\n{text}");
        assert!(text.lines().any(|l| l.contains("short") && l.contains("aside")), "a short note stays on the row:\n{text}");
    }

    #[test]
    fn a_long_decided_row_wraps_and_renders_its_bold() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "decided", "id": "d1", "text": "**Who it is for**: one user on two machines, each under its own name, ending in zebra", "by": "you"}
        ]})).unwrap();
        let text = frame_text_w(&mut Scene::new(&Config::default()), &doc, 0.0, 50);
        assert!(text.contains("zebra") && !text.contains("**"), "{text}");
    }

    #[test]
    fn an_old_age_is_redrawn_at_the_pace_it_changes() {
        assert_eq!((age_pace(5.0), age_pace(600.0), age_pace(7200.0)), (1.0, 60.0, 3600.0));
    }

    #[test]
    fn struck_claim_unstrikes_from_its_glyph() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "claim", "id": "c", "text": "x"}]})).unwrap();
        let cfg = Config::default();
        let view = View::default();
        let open = State::default();
        let struck: State = serde_json::from_value(json!({"decisions": {"c": {"kind": "strike", "value": true, "by": "sulin", "at": ""}}})).unwrap();
        for (state, want) in [(&open, vec!["mg:strike/c"]), (&struck, vec!["mg:strike/c"])] {
            let mut sc = Scene::new(&cfg);
            let inp = Input {
                doc: &doc,
                state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: true,
                project: "p",
                w: 60,
                h: 16,
                activity: &[],
            };
            let text = sc.frame(&inp).grid.to_text();
            let toks: Vec<&str> = sc.hits.iter().map(|h| h.3.as_str()).collect();
            // the row is the one button either way: no strike pill, no unstrike pill
            assert_eq!(toks, want, "{text}");
            let row = text.lines().find(|l| l.contains(" c x")).unwrap();
            assert!(!row.contains("strike"), "{text}");
        }
    }

    #[test]
    fn diff_has_verdict_buttons() {
        let doc: Doc = serde_json::from_value(
            json!({"id": "a", "rev": 1, "blocks": [{"type": "diff", "id": "d1", "path": "x.rs", "adds": 1, "dels": 0, "rows": []}]}),
        )
        .unwrap();
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let mut sc = Scene::new(&cfg);
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: true,
            project: "p",
            w: 60,
            h: 16,
            activity: &[],
        };
        let text = sc.frame(&inp).grid.to_text();
        let toks: Vec<&str> = sc.hits.iter().map(|h| h.3.as_str()).collect();
        assert_eq!(toks, ["mg:approve/d1", "mg:reject/d1", "mg:ask/d1", "mg:needs"], "{text}");
        // once he has a verdict, the verdict pill is the undo
        let asked: State =
            serde_json::from_value(json!({"decisions": {"d1": {"kind": "verdict", "value": "asked", "by": "sulin", "at": ""}}})).unwrap();
        let mut sc = Scene::new(&cfg);
        let text = sc.frame(&Input { state: &asked, ..inp }).grid.to_text();
        let toks: Vec<&str> = sc.hits.iter().map(|h| h.3.as_str()).collect();
        assert_eq!(toks, ["mg:ask/d1=clear"], "{text}");
        // a verdict on the block's earlier content (`Store::state` sets it aside): the buttons
        // are back, and one dim line says there was one
        let earlier: State =
            serde_json::from_value(json!({"decisions": {"d1#earlier": {"kind": "verdict", "value": "approved", "by": "sulin", "at": ""}}})).unwrap();
        let mut sc = Scene::new(&cfg);
        let text = sc.frame(&Input { state: &earlier, ..inp }).grid.to_text();
        let toks: Vec<&str> = sc.hits.iter().map(|h| h.3.as_str()).collect();
        assert_eq!(toks, ["mg:approve/d1", "mg:reject/d1", "mg:ask/d1", "mg:needs"], "{text}");
        assert!(text.contains("you approved an earlier version"), "{text}");
    }

    /// A question card's status line stays inside the card at the pane widths where it once ran
    /// into the card's edge (56-62): "you picked X · sent · <name> reads it next turn" and
    /// "default X applies …" wrap or truncate, and the card's last cell stays blank.
    #[test]
    fn a_question_cards_status_line_stays_inside_the_card() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "question", "id": "Q1", "text": "Which transport should the server use?", "options": ["stdio", "http-sse", "websocket"],
             "default": "stdio", "applies": "at 14:30 if you don't pick"}]}))
        .unwrap();
        let mut picked = State::default();
        picked.decisions.insert(
            "Q1".into(),
            crate::store::Decision {
                kind: "pick".into(),
                value: json!("websocket"),
                by: crate::who::HUMAN.into(),
                at: String::new(),
                reason: None,
                via: None,
                seq: 0,
                under: None,
                hash: None,
            },
        );
        let cfg = Config::default();
        let view = View::default();
        for (state, want) in [(State::default(), "applies"), (picked, "gets it")] {
            for w in 56..=62u16 {
                let mut sc = Scene::new(&cfg);
                sc.linked = true;
                sc.consumer = "Otto".into();
                let inp = Input {
                    doc: &doc,
                    state: &state,
                    view: &view,
                    delivered: 0,
                    unread: 0,
                    now: 0.0,
                    wall: 0.0,
                    cfg: &cfg,
                    kitty: false,
                    cell: (10, 20),
                    focused_pane: false,
                    mouse: false,
                    project: "p",
                    w,
                    h: 30,
                    activity: &[],
                };
                let g = sc.frame(&inp).grid;
                let text = g.to_text();
                let (y0, h) = sc.item_pos["Q1"];
                let top = (sc.view_top as i32 + y0 - sc.scroll) as u16;
                // the card's last cell: the item grid starts at column 1 and is two short of the pane
                let edge = w - 2;
                for y in top..top + h {
                    let c = g.get(edge, y).unwrap();
                    assert_eq!(
                        (c.sym.as_str(&mut [0; 4]), c.style.bg),
                        (" ", Some(EVERFOREST.bg1)),
                        "row {y} ran to the card's edge at w={w}:\n{text}"
                    );
                    assert_eq!(g.get(1, y).unwrap().sym.as_str(&mut [0; 4]), "▌", "the bar on row {y} at w={w}:\n{text}");
                }
                assert!(text.contains(want), "status tail missing at w={w}:\n{text}");
            }
        }
    }

    #[test]
    fn find_wraps_and_section_step_jumps() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "section", "id": "s1", "title": "First", "children": [{"type": "todo", "id": "t1", "text": "alpha"}, {"type": "bullet", "id": "b1", "text": "Beta notes"}]},
            {"type": "section", "id": "s2", "title": "Second", "children": [{"type": "todo", "id": "t2", "text": "gamma beta"}]}]})).unwrap();
        let mut sc = Scene::new(&Config::default());
        frame_text(&mut sc, &doc, 0.0);
        sc.focus = Some("t1".into());
        // case-insensitive, forward from the focus, wrapping
        assert_eq!(sc.find(&doc, "BETA", true).as_deref(), Some("b1"));
        sc.focus = Some("t2".into());
        assert_eq!(sc.find(&doc, "beta", true).as_deref(), Some("b1"), "wraps to the top");
        assert_eq!(sc.find(&doc, "nope", true), None);
        sc.focus = Some("t1".into());
        sc.section_step(&doc, 1);
        assert_eq!(sc.focus.as_deref(), Some("s2"));
        sc.section_step(&doc, -1);
        assert_eq!(sc.focus.as_deref(), Some("s1"));
    }

    #[test]
    fn notes_show_in_the_gutter_and_the_header_counts_the_draft() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "title": "plan", "rev": 1, "blocks": [
            {"type": "bullet", "id": "b1", "text": "a point"}, {"type": "bullet", "id": "b2", "text": "another"}]}))
        .unwrap();
        let b1 = doc.find("b1").unwrap();
        let state: State = serde_json::from_value(json!({"decisions": {"b1#note#0000": {
            "kind": "note", "value": {"r": "less", "quote": "", "h": crate::store::row_hash(b1)}, "by": "sulin", "at": "", "seq": 5}}}))
        .unwrap();
        let cfg = Config::default();
        let view = View::default();
        let mut sc = Scene::new(&cfg);
        sc.review = true;
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: true,
            project: "p",
            w: 70,
            h: 16,
            activity: &[],
        };
        let text = sc.frame(&inp).grid.to_text();
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].contains("REVIEW") && lines[0].contains("1 note"), "{}", lines[0]);
        let row = lines.iter().find(|l| l.contains("a point")).unwrap();
        assert!(row.starts_with('−'), "the less glyph in the gutter: {row:?}");
        assert!(!lines.iter().find(|l| l.contains("another")).unwrap().starts_with('−'));
        assert!(
            !sc.hits.iter().any(|h| h.3 == "mg:review" || h.3 == "mg:stop") && !lines[0].contains("stop"),
            "the bar says the mode and holds no buttons: {}",
            lines[0]
        );
        // delivered: no longer a draft, the mark stays until the author revises the row
        let text = sc.frame(&Input { delivered: 5, ..inp }).grid.to_text();
        assert!(!text.lines().next().unwrap().contains("note"), "{text}");
    }

    #[test]
    fn ids_the_author_names_are_on_screen() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "todo", "id": "r1", "text": "short id"},
            {"type": "todo", "id": "write-up-the-cause", "text": "slug id"},
            {"type": "bullet", "id": "doc-5eea", "text": "a doc row"}]}))
        .unwrap();
        let mut sc = Scene::new(&Config::default());
        let t = frame_text(&mut sc, &doc, 0.0);
        assert!(t.contains("r1 short id"), "{t}");
        assert!(!t.contains("write-up-the-cause slug") && !t.contains("doc-5eea"), "long ids wait for i: {t}");
        sc.show_ids = true;
        let t = frame_text(&mut sc, &doc, 1.0);
        assert!(t.contains("write-up-the-cause") && t.contains("doc-5eea"), "{t}");
    }

    #[test]
    fn graph_nodes_are_the_status_and_the_button() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "section", "id": "s", "title": "S", "children": [
            {"type": "todo", "id": "a1", "text": "first", "status": "done"},
            {"type": "todo", "id": "b1", "text": "side", "after": ["a1"]},
            {"type": "todo", "id": "c1", "text": "main", "after": ["a1"]}]}]}))
        .unwrap();
        let cfg = Config { graph_glyphs: "flog".into(), ..Config::default() };
        let (state, view) = (State::default(), View::default());
        let mut sc = Scene::new(&cfg);
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: true,
            project: "p",
            w: 60,
            h: 16,
            activity: &[],
        };
        let text = sc.frame(&inp).grid.to_text();
        // a1 done: a filled node branching down; c1 sits in the second lane (a hollow node)
        let line = |id: &str| text.lines().find(|l| l.contains(id)).unwrap().to_string();
        assert!(
            line("a1 first").contains(crate::graph::node_glyph(&crate::graph::Row { down: true, right: true, ..Default::default() }, true)),
            "{text}"
        );
        let c = line("c1 main");
        let node_col = c.chars().position(|ch| ('\u{F5EE}'..='\u{F60D}').contains(&ch)).unwrap() as u16;
        assert!(node_col > 2, "c1's node is in the second lane: {c:?}");
        let y = text.lines().position(|l| l.contains("c1 main")).unwrap() as u16;
        assert_eq!(sc.hit_at(node_col, y), Some("mg:todo/c1=next"), "clicking the node cycles it");
    }

    /// A step inside a dependency chain wraps like any other step (it was cut to one line with
    /// `…`): its first row carries the lanes as laid out, each row under it only the verticals
    /// of the lanes that pass through, and the text sits under the title. A note that does not
    /// fit beside the last line drops below, between the same lanes.
    #[test]
    fn a_step_in_a_chain_wraps_and_its_lanes_stay_joined() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "section", "id": "s", "title": "S", "children": [
            {"type": "todo", "id": "c1", "text": "Rename the thing to board in every help text and hint", "status": "done"},
            {"type": "todo", "id": "c2", "text": "Retire the poll runner from the main path", "status": "done", "after": ["c1"], "note": "the note drops below when it does not fit"},
            {"type": "todo", "id": "c3", "text": "Wrap the steps of a chain so the lanes stay joined", "status": "done", "after": ["c1"]},
            {"type": "todo", "id": "c4", "text": "Ship it", "after": ["c2", "c3"]}]}]})).unwrap();
        let t = frame_text_w(&mut Scene::new(&Config::default()), &doc, 0.0, 44);
        let rows: Vec<&str> = t.lines().skip_while(|l| !l.contains("c1 Rename")).take_while(|l| !l.trim().is_empty()).map(|l| l.trim_end()).collect();
        assert_eq!(
            rows[..8],
            [
                "    ●─╮ c1 Rename the thing to board in",
                "    │ │    every help text and hint",
                "    ● │ c2 Retire the poll runner from",
                "    │ │    the main path",
                "    │ │    the note drops below when it",
                "    │ │    does not fit",
                "    │ ● c3 Wrap the steps of a chain so",
                "    │ │    the lanes stay joined",
            ],
            "{t}"
        );
        assert!(rows.len() == 9 && rows[8].starts_with("    ○─╯ c4 Ship it"), "{t}");
        assert!(!t.contains('…'), "nothing is cut: {t}");
        // a lane that ends at a row does not run on under it: the last step wraps bare
        let last: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "section", "id": "s", "title": "S", "children": [
            {"type": "todo", "id": "c1", "text": "first", "status": "done"},
            {"type": "todo", "id": "c2", "text": "The last step of the chain is long enough to wrap onto a second row", "after": ["c1"]}]}]}))
        .unwrap();
        let t = frame_text_w(&mut Scene::new(&Config::default()), &last, 0.0, 44);
        let rows: Vec<&str> = t.lines().skip_while(|l| !l.contains("c1 first")).take(3).map(|l| l.trim_end()).collect();
        assert_eq!(rows[0], "    ● c1 first", "{t}");
        assert!(
            rows[1].starts_with("    ○ c2 The last step") && rows[2].starts_with("         ") && !rows[2].trim().is_empty() && !rows[2].contains('│'),
            "{t}"
        );
    }

    /// One link in a section leaves every other step its own mark, and a blocked, running or
    /// skipped step keeps its mark with a link too: only the plain open and done steps that are
    /// linked become nodes.
    #[test]
    fn one_link_does_not_change_the_other_steps_marks() {
        let doc = |links: serde_json::Value| -> Doc {
            let mut kids = Vec::new();
            for (id, st) in [("a", "done"), ("b", "doing"), ("c", "todo"), ("d", "blocked"), ("e", "skipped")] {
                kids.push(json!({"type": "todo", "id": id, "text": "step", "status": st, "after": links[id]}));
            }
            serde_json::from_value(json!({"id": "x", "rev": 1, "blocks": [{"type": "section", "id": "s", "title": "S", "children": kids}]})).unwrap()
        };
        let marks = |d: &Doc| -> Vec<String> {
            let t = frame_text_w(&mut Scene::new(&Config::default()), d, 0.0, 44);
            t.lines()
                .filter(|l| l.contains(" step") && !l.contains(parts::SPIN_STILL))
                .map(|l| l.split_whitespace().next().unwrap().to_string())
                .collect()
        };
        let plain = marks(&doc(json!({})));
        let one = marks(&doc(json!({"c": "b"})));
        assert_eq!(plain.len(), 5);
        assert_eq!((&one[0], &one[1], &one[3], &one[4]), (&plain[0], &plain[1], &plain[3], &plain[4]));
        let all = marks(&doc(json!({"b": "a", "c": "b", "d": "c", "e": "d"})));
        assert_eq!((&all[1], &all[3], &all[4]), (&plain[1], &plain[3], &plain[4]));
        assert_eq!((all[0].as_str(), all[2].as_str()), ("●", "○"));
    }

    #[test]
    fn graph_lines_blend_their_ends() {
        // a (done) → c (open) passes b's row halfway; a → b is done → done
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "section", "id": "s", "title": "S", "children": [
            {"type": "todo", "id": "a1", "text": "first", "status": "done"},
            {"type": "todo", "id": "b1", "text": "second", "status": "done", "after": ["a1"]},
            {"type": "todo", "id": "c1", "text": "third", "after": ["a1"]}]}]}))
        .unwrap();
        let cfg = Config { graph_glyphs: "flog".into(), ..Config::default() };
        let (state, view) = (State::default(), View::default());
        let mut sc = Scene::new(&cfg);
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: false,
            project: "p",
            w: 60,
            h: 16,
            activity: &[],
        };
        let f = sc.frame(&inp);
        let text = f.grid.to_text();
        let y = text.lines().position(|l| l.contains("b1 second")).unwrap() as u16;
        // lines are solid: colour alone says what's reached (sulin didn't want dashes, 2026-11-08)
        let x = (0..60u16)
            .find(|&x| f.grid.get(x, y).map(|c| c.sym == vellum::grid::Sym::Char('\u{F5D1}')).unwrap_or(false))
            .expect("a passing lane on b1's row");
        let p = &EVERFOREST;
        // grey is a colour like any other: halfway from done to open is halfway green to grey
        assert_eq!(f.grid.get(x, y).unwrap().style.fg, Some(p.green.mix_lch(p.grey1, 0.5)), "halfway along a done → open edge");
    }

    #[test]
    fn a_struck_claim_flags_the_steps_resting_on_it() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "claim", "id": "A1", "text": "one process"},
            {"type": "todo", "id": "t1", "text": "rests on it", "rests_on": ["A1"]},
            {"type": "todo", "id": "t2", "text": "finished anyway", "status": "done", "rests_on": ["A1"]}]}))
        .unwrap();
        let cfg = Config::default();
        let view = View::default();
        let standing = State::default();
        let struck: State = serde_json::from_value(json!({"decisions": {"A1": {"kind": "strike", "value": true, "by": "sulin", "at": ""}}})).unwrap();
        let t1 = doc.find("t1").unwrap();
        assert!(!components::stale(&standing, t1));
        assert!(components::stale(&struck, t1));
        assert!(!components::stale(&struck, doc.find("t2").unwrap()), "a finished step isn't flagged");
        for (state, want) in [(&standing, "A1"), (&struck, "✗ A1")] {
            let mut sc = Scene::new(&cfg);
            let inp = Input {
                doc: &doc,
                state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: true,
                project: "p",
                w: 70,
                h: 16,
                activity: &[],
            };
            let f = sc.frame(&inp);
            let text = f.grid.to_text();
            let line = text.lines().find(|l| l.contains("rests on it")).unwrap();
            assert!(line.contains(want), "{line}");
            // struck: the step's glyph is red
            let y = text.lines().position(|l| l.contains("rests on it")).unwrap() as u16;
            let red = (0..10u16).any(|x| f.grid.get(x, y).and_then(|c| c.style.fg) == Some(EVERFOREST.red));
            assert_eq!(red, state.decisions.contains_key("A1"), "{line}");
        }
    }

    #[test]
    fn open_to_open_lines_are_solid_and_light() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "section", "id": "s", "title": "S", "children": [
            {"type": "todo", "id": "a1", "text": "first"},
            {"type": "todo", "id": "b1", "text": "second"},
            {"type": "todo", "id": "c1", "text": "third", "after": ["a1"]}]}]}))
        .unwrap();
        let cfg = Config { graph_glyphs: "flog".into(), ..Config::default() };
        let (state, view) = (State::default(), View::default());
        let mut sc = Scene::new(&cfg);
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: false,
            project: "p",
            w: 60,
            h: 16,
            activity: &[],
        };
        let f = sc.frame(&inp);
        let text = f.grid.to_text();
        let y = text.lines().position(|l| l.contains("b1 second")).unwrap() as u16;
        let lane = (0..60u16)
            .filter_map(|x| f.grid.get(x, y))
            .find(|c| matches!(c.sym, vellum::grid::Sym::Char(ch) if ('\u{F5D0}'..='\u{F5D5}').contains(&ch)))
            .expect("a lane passes b1");
        assert_eq!(lane.sym, vellum::grid::Sym::Char('\u{F5D1}'), "solid");
        assert_eq!(lane.style.fg, Some(EVERFOREST.grey1));
    }

    #[test]
    fn a_question_says_when_its_default_is_taken() {
        let mk = |t4: &str, q: serde_json::Value| -> Doc {
            let mut qq = json!({"type": "question", "id": "Q1", "text": "mcp or cli?", "options": ["cli", "mcp"], "default": "cli"});
            for (k, v) in q.as_object().unwrap() {
                qq[k] = v.clone();
            }
            serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [qq, {"type": "todo", "id": "t4", "text": "build it", "status": t4}]}))
                .unwrap()
        };
        let cfg = Config::default();
        let view = View::default();
        let run = |doc: &Doc, state: &State, wall: f64| -> (String, Vec<String>) {
            let mut sc = Scene::new(&cfg);
            let inp = Input {
                doc,
                state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: true,
                project: "p",
                w: 80,
                h: 30,
                activity: &[],
            };
            let t = sc.frame(&inp).grid.to_text();
            (t, sc.hits.iter().map(|h| h.3.clone()).collect())
        };
        let open = State::default();
        let (t, hits) = run(&mk("todo", json!({"applies": "t4"})), &open, 0.0);
        assert!(t.contains("taken when t4 starts") && t.contains("talk about it first"), "{t}");
        assert!(hits.contains(&"mg:talk/Q1".to_string()));
        assert!(t.lines().any(|l| l.contains("t4 build it") && l.contains("? Q1")), "the step links back: {t}");
        let (t, _) = run(&mk("doing", json!({"applies": "t4"})), &open, 0.0);
        assert!(t.contains("t4 started: taking the default now"), "{t}");
        let held: State = serde_json::from_value(json!({"decisions": {"Q1": {"kind": "hold", "value": true, "by": "sulin", "at": ""}}})).unwrap();
        let (t, _) = run(&mk("todo", json!({"applies": "t4"})), &held, 0.0);
        assert!(t.contains("you asked for a wait") && t.contains("stops at t4"), "{t}");
        let (t, _) =
            run(&mk("todo", json!({"takes_at": "2026-11-08T10:05:00Z"})), &open, crate::util::parse_rfc3339("2026-11-08T10:00:00Z").unwrap());
        assert!(t.contains("taken in 5m"), "{t}");
        let (t, _) = run(&mk("done", json!({"applied": true, "applied_at": "2026-11-08T10:00:00Z"})), &open, 0.0);
        assert!(t.contains("Q1") && t.contains("cli") && !t.contains("wait for me"), "resolved: {t}");
    }

    /// Who is on the board comes through the seam (`present`). Nobody: no consumer's name, no
    /// stop control, no stopped pill, no recap, no workers' block, and no activity for a live
    /// strip. Somebody: their name in the foot and on the stop key, and what they are doing.
    #[test]
    fn a_board_nobody_keeps_draws_no_consumer() {
        let doc: Doc =
            serde_json::from_value(json!({"id": "a", "rev": 1, "title": "Services", "blocks": [{"type": "row", "id": "x", "text": "web is up"}]}))
                .unwrap();
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let mut sc = Scene::new(&cfg);
        sc.help_open = true;
        sc.stopped = true; // the project's flag, up for some other board's session
        let acts = sc.present(crate::consumer::Presence::default());
        assert!(acts.is_empty() && !sc.linked && sc.consumer.is_empty() && sc.agents.is_empty() && sc.recap.is_none());
        let text = |sc: &mut Scene, acts: &[crate::store::Activity], help: bool| {
            sc.help_open = help;
            let inp = Input {
                doc: &doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: parse_rfc3339("2026-11-08T10:00:05Z").unwrap(),
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: true,
                mouse: true,
                project: "p",
                w: 200,
                h: 24,
                activity: acts,
            };
            sc.frame(&inp).grid.to_text()
        };
        let t = text(&mut sc, &acts, true);
        for gone in ["stop ", "STOPPED", "Otto", "Agents", "Workers", "your turn", "Build the pane"] {
            assert!(!t.contains(gone), "{gone:?} on a board nobody keeps: {t}");
        }
        assert!(t.contains("web is up") && t.contains("quit"), "{t}");
        // somebody keeps it
        let act = crate::store::Activity {
            session: "s".into(),
            agent: String::new(),
            state: "running".into(),
            tool: "Bash".into(),
            text: "Build the pane".into(),
            since: "2026-11-08T10:00:00Z".into(),
        };
        let who = crate::consumer::Presence {
            name: "Otto".into(),
            linked: true,
            activity: vec![act],
            recap: Some(("The goal is X.".into(), "10:00".into())),
            workers_title: "Helpers".into(),
            workers: vec![crate::consumer::Group { agents: vec![worker("w", "Survey the terminals")] }],
            ..Default::default()
        };
        let acts = sc.present(who);
        let t = text(&mut sc, &acts, true);
        for must in ["STOPPED", "Build the pane", "The goal is X.", "Helpers", "Survey the terminals"] {
            assert!(t.contains(must), "{must:?}: {t}");
        }
        // the live strip sits on the keys' row; with the session quiet the keys name whom S stops
        let t = text(&mut sc, &[], true);
        assert!(t.contains("stop Otto") && !t.contains("Build the pane"), "{t}");
        // decisions it has not been handed: nothing while it is busy with one thing, a warning in the head once
        // it has worked on without them, a plain count when nothing says why; gone once handed
        let at = parse_rfc3339("2026-11-08T09:58:00Z").unwrap();
        let waits = |active_since| crate::consumer::Presence {
            name: "Otto".into(),
            linked: true,
            undelivered: Some(crate::consumer::Undelivered { count: 2, oldest: at, active_since, busy: true }),
            ..Default::default()
        };
        let acts = sc.present(waits(Some(false)));
        assert!(!text(&mut sc, &acts, false).contains("decisions"));
        let acts = sc.present(waits(Some(true)));
        let t = text(&mut sc, &acts, false);
        assert!(
            t.lines().nth(2).is_some_and(|l| l.contains("2 decisions not delivered to Otto: its hooks are not running (margin doctor says why)")),
            "{t}"
        );
        let acts = sc.present(waits(None));
        let t = text(&mut sc, &acts, false);
        assert!(t.contains("2 decisions waiting for Otto") && !t.contains("hooks"), "{t}");
        let acts = sc.present(crate::consumer::Presence { name: "Otto".into(), linked: true, ..Default::default() });
        assert!(!text(&mut sc, &acts, false).contains("decisions"));
        // and gone again once nobody does
        let acts = sc.present(crate::consumer::Presence::default());
        let t = text(&mut sc, &acts, true);
        assert!(!t.contains("Otto") && !t.contains("Helpers") && !t.contains("Build the pane") && !t.contains("The goal is X."), "{t}");
    }

    #[test]
    fn agents_section_groups_a_fan_out_with_progress_and_stops() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "text", "id": "x", "text": "body"}]})).unwrap();
        let mk = |id: &str, fin: bool, said: &str| crate::consumer::Worker {
            id: id.into(),
            name: format!("review {id}"),
            description: format!("review {id}"),
            finished: fin,
            notes: vec!["reading the auth module".into(), said.into()],
            ..Default::default()
        };
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let mut sc = Scene::new(&cfg);
        sc.agents = vec![crate::consumer::Group { agents: vec![mk("sec", true, "found 2 bugs"), mk("perf", false, "now profiling")] }];
        sc.agents_title = "Agents".into();
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: true,
            project: "p",
            w: 70,
            h: 24,
            activity: &[],
        };
        let t = sc.frame(&inp).grid.to_text();
        assert!(t.contains("Agents  1 running · 1 done"), "{t}");
        assert!(t.contains("fan-out · 1/2 done"), "{t}");
        // one line each: who, phase, and nothing of what it said until the row is opened
        let line = |t: &str, who: &str| t.lines().find(|l| l.contains(who)).unwrap_or("").to_string();
        assert!(
            line(&t, "review sec").contains("done") && line(&t, "review perf").contains("planning") && line(&t, "review perf").contains(" stop "),
            "{t}"
        );
        assert!(
            !t.contains("now profiling") && !t.contains("found 2 bugs") && !t.contains("reading the auth module"),
            "closed rows are one line: {t}"
        );
        assert!(sc.hits.iter().any(|h| h.3 == "mg:stopagent/perf"), "a running row has its stop");
        assert!(!sc.hits.iter().any(|h| h.3 == "mg:stopagent/sec"), "a finished one doesn't");
        // opened (a click on the row): its words as a chain, a finished one's result last
        assert!(sc.hits.iter().any(|h| h.3 == "mg:agent/perf"));
        sc.agents_open.extend(["perf".to_string(), "sec".to_string()]);
        sc.frame(&inp);
        let t = sc.frame(&Input { now: 5.0, ..inp }).grid.to_text();
        assert!(t.contains("now profiling") && t.contains("reading the auth module") && t.contains("found 2 bugs"), "{t}");
        assert!(!t.contains("Bash") && !t.contains("tools"), "no tool-level detail: {t}");
    }

    /// A worker that started at 18:00:00 on 2026-11-10 and is coding.
    fn worker(id: &str, name: &str) -> crate::consumer::Worker {
        let t0 = parse_rfc3339("2026-11-10T18:00:00Z").unwrap();
        crate::consumer::Worker {
            id: id.into(),
            name: name.into(),
            description: name.into(),
            phase: crate::consumer::Phase::Coding,
            started: Some(t0),
            ..Default::default()
        }
    }

    fn agents_frame(sc: &mut Scene, now: f64, wall: f64, w: u16) -> Frame {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "text", "id": "x", "text": "body"}]})).unwrap();
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now,
            wall,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: false,
            project: "p",
            w,
            h: 24,
            activity: &[],
        };
        sc.frame(&inp)
    }

    #[test]
    fn an_opened_running_agent_has_no_empty_result_row() {
        let t0 = parse_rfc3339("2026-11-10T18:00:00Z").unwrap();
        let mut a = worker("w", "Build the thing");
        a.notes = vec!["one".into(), "two".into(), "three".into()];
        let mut sc = Scene::new(&Config::default());
        sc.agents = vec![crate::consumer::Group { agents: vec![a] }];
        sc.agents_open.insert("w".into());
        let t = agents_frame(&mut sc, 0.0, t0 + 40.0, 60).grid.to_text();
        // its three notes and nothing after them: a result row belongs to a finished agent
        let nodes: Vec<&str> = t.lines().filter(|l| l.contains('●') || l.contains('○')).collect();
        assert_eq!(nodes.len(), 3, "{t}");
        assert!(nodes[2].contains("three"), "{t}");
    }

    #[test]
    fn an_agent_is_one_line_of_who_phase_plan_and_elapsed() {
        let t0 = parse_rfc3339("2026-11-10T18:00:00Z").unwrap();
        let mut coding = worker("w", "Add dashboard widgets");
        coding.progress = Some(crate::consumer::Progress { done: 3, total: 5, current: "Draw the run strip".into() });
        let bare = worker("s", "Survey the terminals");
        let mut sc = Scene::new(&Config::default());
        sc.agents = vec![crate::consumer::Group { agents: vec![coding] }, crate::consumer::Group { agents: vec![bare] }];
        // twelve minutes in, its last call half a minute old
        let wall = t0 + 40.0;
        let f = agents_frame(&mut sc, 0.0, wall, 80);
        let t = f.grid.to_text();
        let row = t.lines().find(|l| l.contains("widgets")).unwrap_or_else(|| panic!("{t}"));
        for part in ["widgets", "coding", "▰▰▰▱▱", "3/5", "40s"] {
            assert!(row.contains(part), "{part} on the one line: {row}");
        }
        assert!(row.contains("Add dashboard widgets"), "the row is named by its description: {row}");
        assert!(!t.contains("Draw the run strip"), "the step waits for the row to open: {t}");
        // an agent that keeps no plan: no bar and no count, and its phase in the same column
        let other = t.lines().find(|l| l.contains("Survey the terminals")).unwrap_or_else(|| panic!("{t}"));
        assert!(other.contains("coding") && !other.contains('▰') && !other.contains('▱') && !other.contains('/'), "{other}");
        assert_eq!(row.find("coding"), other.find("coding"), "the phase column lines up:\n{row}\n{other}");
        // a running agent's spinner asks for frames
        let ms = agents_frame(&mut sc, 5.0, wall, 80).wake.timeout_ms(5.0);
        assert!((0..1000).contains(&ms), "spinner frames: {ms}");
        // opened: what it was sent to do and its plan's step in hand
        sc.agents_open.insert("w".into());
        agents_frame(&mut sc, 6.0, wall, 80);
        let t = agents_frame(&mut sc, 12.0, wall, 80).grid.to_text();
        assert!(t.contains("Add dashboard widgets") && t.contains("step Draw the run strip"), "{t}");
    }

    #[test]
    fn a_waiting_agent_is_still_and_says_how_long() {
        let t0 = parse_rfc3339("2026-11-10T18:00:00Z").unwrap();
        // blocked since 18:00:20 on a call that says why; half a minute of that makes it a wait
        let mut a = worker("t", "Add tabs");
        a.turns = vec![(t0 + 50.0, crate::consumer::Phase::Waiting)];
        a.blocked_since = t0 + 20.0;
        a.blocked_on = "sleep".into();
        a.progress = Some(crate::consumer::Progress { done: 2, total: 4, current: String::new() });
        let b = crate::consumer::Worker { blocked_on: String::new(), progress: None, ..a.clone() };
        let mut sc = Scene::new(&Config::default());
        sc.agents_title = "Agents".into();
        sc.agents = vec![crate::consumer::Group { agents: vec![a] }];
        let wall = t0 + 20.0 + 125.0;
        let t = agents_frame(&mut sc, 0.0, wall, 80).grid.to_text();
        let row = t.lines().find(|l| l.contains("Add tabs")).unwrap_or_else(|| panic!("{t}"));
        assert!(row.contains("waiting 2m") && row.contains("▰▰▰▱▱ 2/4 · sleep") && row.contains(icon::PAUSE), "{row}");
        assert!(t.contains("Agents  1 waiting"), "{t}");
        // with no plan on the row the reason follows the word; a row too narrow for it says
        // only "waiting", as before; a wait with no knowable reason says nothing more
        let row_of = |sc: &mut Scene, w: u16| {
            let t = agents_frame(sc, 0.0, wall, w).grid.to_text();
            t.lines().find(|l| l.contains("waiting") && !l.contains("Agents")).unwrap_or_default().to_string()
        };
        sc.agents[0].agents[0].progress = None;
        assert!(row_of(&mut sc, 80).contains("waiting 2m · sleep"), "{}", row_of(&mut sc, 80));
        // at every width the reason is whole or absent, and some width has room for the word alone
        let rows: Vec<String> = (24..80).map(|w| row_of(&mut sc, w)).collect();
        assert!(rows.iter().all(|r| !r.contains('·') || r.contains("waiting 2m · sleep")), "{rows:#?}");
        assert!(rows.iter().any(|r| r.contains("waiting 2m") && !r.contains("sleep")), "{rows:#?}");
        sc.agents = vec![crate::consumer::Group { agents: vec![b] }];
        let plain = row_of(&mut sc, 80);
        assert!(plain.contains("waiting 2m") && !plain.contains("·"), "{plain}");
        // motion is on, and still nothing asks for a sub-second frame: its glyph does not spin
        for now in [5.0, 50.0] {
            let ms = agents_frame(&mut sc, now, wall, 80).wake.timeout_ms(now);
            assert!(!(0..1000).contains(&ms), "woke in {ms} ms at t={now}");
        }
    }

    #[test]
    fn your_steps_are_pink_and_yours_to_finish() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "todo", "id": "t1", "text": "try it on the laptop", "owner": "you"},
            {"type": "todo", "id": "t2", "text": "the author's step"}]}))
        .unwrap();
        let cfg = Config::default();
        let view = View::default();
        let open = State::default();
        let (t1, t2) = (doc.find("t1").unwrap(), doc.find("t2").unwrap());
        assert!(components::yours(&open, t1) && !components::yours(&open, t2));
        assert_eq!(components::cycle_for(&open, t1), Some("done"), "his own step: he finishes it");
        assert_eq!(components::cycle_for(&open, t2), Some("next"), "the author's: next, never done");
        // he hands t1 back: his claim wins over the owner field
        let handed: State =
            serde_json::from_value(json!({"decisions": {"t1#own": {"kind": "own", "value": false, "by": "sulin", "at": ""}}})).unwrap();
        assert!(!components::yours(&handed, t1));
        let mut sc = Scene::new(&cfg);
        let inp = Input {
            doc: &doc,
            state: &open,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: true,
            project: "p",
            w: 60,
            h: 16,
            activity: &[],
        };
        let f = sc.frame(&inp);
        let text = f.grid.to_text();
        let y = text.lines().position(|l| l.contains("try it on the laptop")).unwrap() as u16;
        assert!((0..8u16).any(|x| f.grid.get(x, y).and_then(|c| c.style.fg) == Some(EVERFOREST.purple)), "pink glyph: {text}");
        assert!(sc.hits.iter().any(|h| h.3 == "mg:todo/t1=done"), "his circle finishes it");
    }

    #[test]
    fn toasts_are_full_width_boxes_stacked_at_the_bottom() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "todo", "id": "t1", "text": "run the tests"}, {"type": "todo", "id": "t2", "text": "next step"}]}))
        .unwrap();
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let mut sc = Scene::new(&cfg);
        let tt = |id: &str, at: &str, text: &str, level: &str, sent: &str| crate::toast::Toast {
            id: id.into(),
            at: at.into(),
            text: text.into(),
            level: level.into(),
            ttl: 8.0,
            sent: sent.into(),
            ..Default::default()
        };
        sc.toasts = vec![
            (tt("x0", "", "oldest, not shown", "info", "2026-11-08T10:00:00Z"), 1.0),
            (tt("x1", "t1", "132 passed", "ok", "2026-11-08T10:00:01Z"), 0.5),
            (tt("x2", "", "handler jj failed", "error", "2026-11-08T10:00:02Z"), 1.0),
        ];
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: true,
            project: "p",
            w: 70,
            h: 24,
            activity: &[],
        };
        let text = sc.frame(&inp).grid.to_text();
        let rows: Vec<&str> = text.lines().collect();
        let a = rows.iter().position(|l| l.contains("132 passed")).expect("the older of the two, lowest");
        let b = rows.iter().position(|l| l.contains("handler jj failed")).expect("the newest, above it");
        assert_eq!(a, b + 3, "stacked: the oldest lowest, the newer one a box (3 rows) above: {text}");
        assert!(rows[a].contains("on t1"), "it names its row: {text}");
        assert!(!text.contains("oldest, not shown"), "two at most: {text}");
        assert!(rows[a - 1].contains('╔') && rows[a + 1].contains('╚'), "double-bordered by default: {text}");
        assert!(rows.iter().position(|l| l.contains("run the tests")).unwrap() < b, "the rows stay where they were: {text}");
        let toks: Vec<&str> = sc.hits.iter().map(|h| h.3.as_str()).collect();
        assert!(toks.contains(&"mg:toast/x1") && toks.contains(&"mg:toast/x2"), "{toks:?}");
    }

    /// A click anywhere in a toast's box is the toast's: it used to press the button drawn under
    /// it (dismissing an error toast struck a claim he couldn't see).
    #[test]
    fn a_toast_takes_the_clicks_over_what_it_covers() {
        let claims: Vec<serde_json::Value> =
            (1..=14).map(|i| json!({"type": "claim", "id": format!("A{i}"), "text": format!("claim {i}")})).collect();
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": claims})).unwrap();
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let mut sc = Scene::new(&cfg);
        sc.toasts = vec![(
            crate::toast::Toast {
                id: "x1".into(),
                text: "handler jj failed".into(),
                level: "error".into(),
                ttl: 8.0,
                sent: "2026-11-08T10:00:00Z".into(),
                ..Default::default()
            },
            1.0,
        )];
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: true,
            project: "p",
            w: 60,
            h: 16,
            activity: &[],
        };
        let text = sc.frame(&inp).grid.to_text();
        let rows: Vec<&str> = text.lines().collect();
        let ty = rows.iter().position(|l| l.contains("handler jj failed")).expect("the toast") as u16;
        let under: Vec<(u16, u16, u16, String)> =
            sc.hits.iter().filter(|h| h.3.starts_with("mg:strike/") && h.1 + 1 >= ty && h.1 <= ty + 1).cloned().collect();
        assert_eq!(under.iter().map(|h| h.1).collect::<HashSet<_>>().len(), 3, "claims lie under all three rows of the box: {text}");
        // every cell of the box, border and padding included
        for y in ty - 1..=ty + 1 {
            for x in 2..58 {
                assert_eq!(sc.hit_at(x, y), Some("mg:toast/x1"), "({x}, {y}): {text}");
                assert_eq!(sc.overlay_at(x, y), Some("mg:toast/x1"));
            }
            assert_eq!(sc.item_at(y), None, "no row to hover or note under the toast");
        }
        // the rows it doesn't cover still answer
        let (x, y, _, tok) = sc.hits.iter().find(|h| h.3.starts_with("mg:strike/") && h.1 + 1 < ty).cloned().expect("a claim above the toast");
        assert_eq!(sc.hit_at(x, y), Some(tok.as_str()));
        assert!(sc.item_at(y).is_some() && sc.overlay_at(x, y).is_none());
    }

    #[test]
    fn the_live_strip_has_round_ends_that_text_never_covers() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "text", "id": "x", "text": "body"}]})).unwrap();
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let act = [crate::store::Activity {
            session: "s".into(),
            agent: String::new(),
            state: "running".into(),
            tool: "Bash".into(),
            text: "Build the pane".into(),
            since: "2026-11-08T10:00:00Z".into(),
        }];
        let mut sc = Scene::new(&cfg);
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: crate::util::parse_rfc3339("2026-11-08T10:00:05Z").unwrap(),
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: true,
            project: "p",
            w: 60,
            h: 16,
            activity: &act,
        };
        let text = sc.frame(&inp).grid.to_text();
        let strip = text.lines().find(|l| l.contains("Build the pane")).unwrap().to_string();
        assert!(strip.contains(STRIP_CAP_L) && strip.contains(STRIP_CAP_R), "both caps: {strip:?}");
        assert!(!strip.contains("Bash"), "no tool pill: {strip:?}");
    }

    /// A step shows how long it took (done) or has run (doing) at its first line's right, from
    /// the stamps the store keeps beside its status; a step without stamps shows none, the text
    /// wraps clear, and sulin's own done mark is the finish of a step he finished.
    #[test]
    fn steps_show_their_durations_from_the_stamps() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-10T08:00:00Z", "blocks": [
            {"type": "todo", "id": "d", "text": "finished step", "status": "done"},
            {"type": "todo", "id": "old", "text": "finished before the stamps", "status": "done"},
            {"type": "todo", "id": "r", "text": "running step", "status": "doing"},
            {"type": "todo", "id": "w", "text": "a done step whose text runs well past one line of the pane and must wrap clear of the duration zebra", "status": "done"},
            {"type": "todo", "id": "o", "text": "open step with a stale stamp"},
            {"type": "todo", "id": "y", "text": "try the build", "owner": "you"}]})).unwrap();
        let cfg = Config { motion: "off".into(), ..Config::default() };
        let view = View::default();
        let mut state = State::default();
        let mut dec = |k: &str, kind: &str, by: &str, at: &str, v: serde_json::Value| {
            state.decisions.insert(k.into(), serde_json::from_value(json!({"kind": kind, "value": v, "by": by, "at": at})).unwrap());
        };
        dec("d#time", "time", "author", "", json!({"started": "2026-11-10T10:00:00Z", "done": "2026-11-10T10:12:30Z"}));
        dec("r#time", "time", "author", "", json!({"started": "2026-11-10T10:20:00Z"}));
        dec("w#time", "time", "author", "", json!({"started": "2026-11-10T09:00:00Z", "done": "2026-11-10T09:00:45Z"}));
        dec("o#time", "time", "author", "", json!({"started": "2026-11-10T09:00:00Z"}));
        dec("y#time", "time", "author", "", json!({"started": "2026-11-10T10:00:00Z"}));
        dec("y", "status", crate::who::HUMAN, "2026-11-10T10:07:00Z", json!("done"));
        let wall = crate::util::parse_rfc3339("2026-11-10T11:24:10Z").unwrap();
        let inp = |mouse| Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse,
            project: "p",
            w: 60,
            h: 16,
            activity: &[],
        };
        let mut sc = Scene::new(&cfg);
        let f = sc.frame(&inp(true));
        let (text, ms) = (f.grid.to_text(), f.wake.timeout_ms(0.0));
        let line = |pat: &str| text.lines().find(|l| l.contains(pat)).unwrap_or_else(|| panic!("no {pat:?} in\n{text}")).trim_end().to_string();
        assert!(line("finished step").ends_with(" 12m"), "{text}");
        assert!(line("before the stamps").ends_with("stamps"), "no stamps, no duration:\n{text}");
        assert!(line("stale stamp").ends_with("stamp"), "an open step shows none:\n{text}");
        assert!(line("try the build").ends_with(" 7m"), "his mark is the finish:\n{text}");
        // the running step: elapsed, then its stop pill
        let run = line("running step");
        assert!(run.contains(" 1h04 ") && run.find("1h04") < run.find("stop"), "{text}");
        // the wrapped step keeps its duration on the first line, and no text runs under it
        let first = line("a done step whose");
        assert!(first.ends_with(" 45s") && text.contains("zebra"), "{text}");
        let edge = first.chars().count() - 4;
        let next = text.lines().skip_while(|l| !l.contains("a done step whose")).nth(1).unwrap().trim_end();
        assert!(next.chars().count() < edge, "the text wraps clear of the duration:\n{text}");
        // motion off: the hour-scale clock asks for a frame every 30 s, never spinner frames
        assert!((29_000..=30_000).contains(&ms), "woke in {ms} ms");
        // mouse off: the token stays rightmost, the elapsed time left of it
        let text = Scene::new(&cfg).frame(&inp(false)).grid.to_text();
        let run = text.lines().find(|l| l.contains("running step")).unwrap().trim_end().to_string();
        assert!(run.ends_with("1h04 mg:todo/r"), "{text}");
    }

    /// With the mouse on, a link and a status with a target carry no `mg:open` token: the row
    /// is the button. With it off the token is the double-click route.
    #[test]
    fn link_and_status_rows_are_their_own_open_button() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "link", "id": "l", "text": "the design note", "target": "https://example.com"},
            {"type": "status", "id": "st", "text": "cargo test", "state": "pass", "result": "ok", "target": "https://x"},
            {"type": "status", "id": "s2", "text": "cargo build", "state": "pass", "result": "ok"}]}))
        .unwrap();
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let inp = |mouse| Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse,
            project: "p",
            w: 60,
            h: 16,
            activity: &[],
        };
        let mut sc = Scene::new(&cfg);
        let text = sc.frame(&inp(true)).grid.to_text();
        assert!(!text.contains("mg:open"), "no tokens with the mouse on:\n{text}");
        let opens: Vec<&str> = sc.hits.iter().map(|h| h.3.as_str()).filter(|t| t.starts_with("mg:open/")).collect();
        assert_eq!(opens, ["mg:open/l", "mg:open/st"], "a status without a target has nothing to open");
        let (x, y, bw, _) = sc.hits.iter().find(|h| h.3 == "mg:open/l").cloned().unwrap();
        assert!(bw > 40 && sc.hit_at(x + 6, y) == Some("mg:open/l"), "the whole row answers");
        let text = Scene::new(&cfg).frame(&inp(false)).grid.to_text();
        assert!(text.contains("mg:open/l") && text.contains("mg:open/st"), "{text}");
    }

    /// A doc for the head: a goal, a running step, an open question, and `rows` filler rows.
    fn head_doc(rows: usize) -> Doc {
        let mut blocks = vec![json!({"type": "section", "id": "goal", "title": "Goal", "children": [
            {"type": "text", "id": "g", "text": "See **where the work stands** at a glance"},
            {"type": "todo", "id": "t1", "text": "wire the head", "status": "doing"},
            {"type": "todo", "id": "t2", "text": "test the head", "status": "doing"},
            {"type": "question", "id": "Q1", "text": "cli or mcp?", "options": ["cli", "mcp"]},
            {"type": "todo", "id": "t3", "text": "read the frame", "owner": "you"}]})];
        blocks.extend((0..rows).map(|i| json!({"type": "text", "id": format!("r{i}"), "text": format!("filler row {i}")})));
        serde_json::from_value(json!({"id": "a", "title": "plan", "rev": 1, "blocks": blocks})).unwrap()
    }

    /// "N need you" counts a step of the person's only when it can be acted on: every step it
    /// comes `after` is done or skipped. One still held up by an unfinished step is not counted
    /// (it was, even with a later step waiting on it in turn), and comes into the count when
    /// what it waits on finishes.
    #[test]
    fn the_foot_counts_a_step_of_theirs_only_once_what_it_waits_on_is_finished() {
        let cfg = Config::default();
        let doc = |build: &str, review: &str| -> Doc {
            let mut blocks = vec![json!({"type": "section", "id": "next", "title": "Next", "children": [
                {"type": "todo", "id": "c1", "text": "build it", "status": build},
                {"type": "todo", "id": "c2", "text": "review it", "status": review},
                {"type": "todo", "id": "u1", "text": "try it on the phone", "owner": "you", "after": ["c1", "c2"]},
                {"type": "todo", "id": "c3", "text": "ship it", "after": ["u1"]},
                {"type": "todo", "id": "u2", "text": "pick a name", "owner": "you"},
                {"type": "todo", "id": "u3", "text": "sign off", "owner": "you", "after": ["gone"]}]})];
            blocks.extend((0..30).map(|i| json!({"type": "text", "id": format!("r{i}"), "text": format!("filler row {i}")})));
            serde_json::from_value(json!({"id": "a", "title": "plan", "rev": 1, "blocks": blocks})).unwrap()
        };
        let needs = |d: &Doc| {
            let t = frame_text(&mut Scene::new(&cfg), d, 0.0);
            t.lines().find(|l| l.contains("need you") || l.contains("needs you")).map(|l| l.trim().to_string()).unwrap_or_default()
        };
        // u1 waits on c1 and c2: not counted while either is open, though c3 waits on u1
        assert!(needs(&doc("doing", "todo")).contains("2 need you"), "{}", needs(&doc("doing", "todo")));
        assert!(needs(&doc("done", "todo")).contains("2 need you"), "one of two finished is not enough");
        // both finished (done, or skipped): now it is theirs to do
        assert!(needs(&doc("done", "done")).contains("3 need you"), "{}", needs(&doc("done", "done")));
        assert!(needs(&doc("done", "skipped")).contains("3 need you"), "{}", needs(&doc("done", "skipped")));
    }

    /// The step in hand and what waits on him are in one place, the pane's last row, whether the
    /// board scrolls or not; the head is what the pane is for. A purpose taken from the goal
    /// section shows only when that section can scroll away; it stays put while the content
    /// scrolls under it, is a button, and rows under it still map to their blocks.
    #[test]
    fn the_foot_says_the_work_and_the_head_what_it_is_for() {
        let cfg = Config::default();
        let last = |t: &str| t.lines().last().unwrap().trim().to_string();
        // everything on screen: the goal section says the goal
        let mut sc = Scene::new(&cfg);
        let t = frame_text(&mut sc, &head_doc(0), 0.0);
        assert_eq!(t.matches("need you").count(), 1, "said once: {t}");
        assert!(last(&t).contains("wire the head  +1") && last(&t).ends_with(&format!("{} 2 need you", icon::BELL)), "{t}");
        // overflowing: the goal and a rule, markup stripped, and the same foot
        let doc = head_doc(30);
        let mut sc = Scene::new(&cfg);
        let t = frame_text(&mut sc, &doc, 0.0);
        let head = |t: &str| t.lines().skip(2).take(2).map(String::from).collect::<Vec<_>>();
        let h0 = head(&t);
        assert!(h0[0].contains("See where the work stands at a glance") && h0[1].contains("─────"), "{t}");
        assert!(last(&t).contains("wire the head  +1") && last(&t).contains("2 need you"), "{t}");
        assert_eq!((sc.head_h, sc.view_top), (2, 4));
        // the head's line goes to its block, the foot's step to its own; the head is no block's
        // row; and the count walks what waits, one more each press, around
        let foot = t.lines().count() as u16 - 1;
        assert_eq!(sc.hit_at(10, 2), Some("mg:head/g"));
        assert_eq!(sc.hit_at(10, foot), Some("mg:head/t1"));
        let x = width(t.lines().last().unwrap().split("need you").next().unwrap()) as u16;
        assert_eq!(sc.hit_at(x, foot), Some("mg:needs"));
        assert_eq!([sc.next_need(), sc.next_need(), sc.next_need()].map(Option::unwrap), ["Q1", "t3", "Q1"]);
        assert_eq!(sc.item_at(2), None);
        assert_eq!(sc.item_at(4), Some("goal"));
        // scrolled: the head holds, the content moved under it, and rows still map to blocks
        sc.scroll_by(14);
        let t = frame_text(&mut sc, &doc, 1.0);
        assert_eq!(head(&t), h0, "{t}");
        assert!(!t.contains("cli or mcp?"), "{t}");
        let first = t.lines().nth(4).unwrap().to_string();
        let id = sc.item_at(4).unwrap().to_string();
        assert!(first.contains(doc.find(&id).unwrap().s("text")), "{id}: {first}");
        // a click on a head line brings its block to the top of the view
        sc.goto("Q1");
        frame_text(&mut sc, &doc, 2.0);
        assert_eq!(sc.item_at(4), Some("Q1"));
        assert_eq!(sc.focus.as_deref(), Some("Q1"));
    }

    /// An open question and a diff are worked through, so each stands a row apart from its
    /// neighbours; the rows around them stay a list, and answered, a question is a row of it.
    #[test]
    fn what_he_works_through_stands_a_row_apart() {
        let doc: Doc =
            serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [{"type": "section", "id": "s", "title": "Needs you", "children": [
            {"type": "question", "id": "Q1", "text": "cli or mcp?", "options": ["cli", "mcp"]},
            {"type": "claim", "id": "A1", "text": "one caller"},
            {"type": "claim", "id": "A2", "text": "no migration"},
            {"type": "diff", "id": "d1", "path": "a.rs", "text": "@@ -1 +1 @@\n-a\n+b"}]}]}))
            .unwrap();
        let cfg = Config::default();
        let blank_above = |state: &State| -> Vec<bool> {
            let view = View::default();
            let inp = Input {
                doc: &doc,
                state,
                view: &view,
                delivered: 9,
                unread: 0,
                now: 0.0,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: true,
                project: "p",
                w: 46,
                h: 40,
                activity: &[],
            };
            let t = Scene::new(&cfg).frame(&inp).grid.to_text();
            let rows: Vec<&str> = t.lines().collect();
            ["Q1", "A1", "A2", "a.rs"].iter().map(|n| rows[rows.iter().position(|r| r.contains(n)).unwrap() - 1].trim().is_empty()).collect()
        };
        assert_eq!(blank_above(&State::default()), [false, true, false, true]);
        let picked: State =
            serde_json::from_value(json!({"decisions": {"Q1": {"kind": "pick", "value": "cli", "by": "sulin", "at": "", "seq": 1}}})).unwrap();
        assert_eq!(blank_above(&picked), [false, false, false, true], "decided, it is a row of the list");
    }

    /// A watched table (a status table: it has a `state` column) stays a table at 46 cells, one
    /// line a row, with its name column cut before its result; and a stale row narrows no row of
    /// its table: the header and every row's result keep their place whether or not the row is
    /// stale, and the stale row's age is drawn over its own age cell.
    #[test]
    fn a_watched_table_stays_one_line_a_row_at_46_and_a_stale_row_narrows_nothing() {
        let doc: Doc = serde_json::from_value(json!({"id": "w", "rev": 1, "blocks": [{"type": "table", "id": "t", "columns": [
            {"key": "state", "title": "", "kind": "state"}, {"key": "text", "title": "What"}, {"key": "result", "title": "Now"},
            {"key": "since", "title": "Since", "kind": "age", "align": "right"}], "children": [
            {"type": "tr", "id": "a", "cells": {"state": "done", "text": "nginx.service", "result": "active (running)", "since": "2026-12-01T06:12:00Z"}},
            {"type": "tr", "id": "b", "cells": {"state": "done", "text": "/srv/app/ready", "result": "exists, 4 KB", "since": "2026-12-01T09:31:00Z"},
             "as_of": "2026-12-01T09:48:00Z", "stale_after": "30s"},
            {"type": "tr", "id": "c", "cells": {"state": "fail", "text": "CI run 16234500012", "result": "failure", "since": "2026-12-01T09:52:00Z"}}]}]}))
        .unwrap();
        let at = |wall: &str| {
            let cfg = Config::default();
            let (state, view) = (State::default(), View::default());
            let inp = Input {
                doc: &doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: crate::util::parse_rfc3339(wall).unwrap(),
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: false,
                project: "p",
                w: 46,
                h: 16,
                activity: &[],
            };
            Scene::new(&cfg).frame(&inp).grid.to_text()
        };
        let col = |t: &str, row: &str, what: &str| {
            let l = t.lines().find(|l| l.contains(row)).unwrap_or_else(|| panic!("no {row:?}:\n{t}"));
            l[..l.find(what).unwrap_or_else(|| panic!("{what:?} not beside {row:?}:\n{t}"))].chars().count()
        };
        let (fresh, stale) = (at("2026-12-01T09:48:10Z"), at("2026-12-01T10:07:00Z"));
        assert!(stale.contains('◷'), "the row is stale:\n{stale}");
        for t in [&fresh, &stale] {
            assert!(t.lines().any(|l| l.contains("What") && l.contains("Now")), "a table, not cards:\n{t}");
            assert!(t.contains("CI run 162") && !t.contains("CI run 16234500012"), "the name is cut, not wrapped:\n{t}");
            for (row, result) in [("nginx.service", "active (running)"), ("/srv/app/ready", "exists, 4 KB"), ("CI run", "failure")] {
                col(t, row, result);
            }
        }
        for (row, result) in [("What", "Now"), ("nginx.service", "active (running)"), ("/srv/app/ready", "exists, 4 KB"), ("CI run", "failure")] {
            assert_eq!(col(&fresh, row, result), col(&stale, row, result), "{row}: stale or not, the same place:\n{fresh}\n{stale}");
        }
    }

    /// A `tabs` component draws a strip of its sections' titles and only the section on show
    /// under it: the first by default, another once the view names it. The switch swaps the
    /// content in one frame; the sections' own headers never draw; a change in a section out of
    /// view counts on its tab.
    /// A document's `purpose` is the head, shown even when nothing scrolls. It replaces the
    /// derived goal line.
    #[test]
    fn the_purpose_line_always_shows_and_replaces_the_goal_line() {
        let cfg = Config::default();
        let mut doc: Doc = serde_json::from_value(json!({"id": "plan", "rev": 1, "blocks": [
            {"type": "todo", "id": "t1", "text": "wire the head", "status": "doing"},
            {"type": "question", "id": "Q1", "text": "cli or mcp?", "options": ["cli", "mcp"]}]}))
        .unwrap();
        doc.purpose = "Ship the **head** so the work reads at a glance".into();
        let mut sc = Scene::new(&cfg);
        let t = frame_text(&mut sc, &doc, 0.0);
        let rows: Vec<&str> = t.lines().collect();
        assert!(rows[2].contains("Ship the head so the work reads at a glance"), "{t}");
        assert!(rows[3].contains("─────"), "{t}");
        assert_eq!(sc.head_h, 2);
        assert_eq!(sc.hit_at(10, 2), Some("mg:headfold"), "the document's own line goes to no block: it folds");
        // overflowing: the same; the goal section's text is not said twice
        let mut doc = head_doc(30);
        doc.purpose = "Ship the head".into();
        let mut sc = Scene::new(&cfg);
        let t = frame_text(&mut sc, &doc, 0.0);
        let rows: Vec<&str> = t.lines().collect();
        assert!(rows[2].contains("Ship the head") && rows[3].contains("─────") && !rows[4].contains("See where"), "{t}");
        assert_eq!(sc.head_h, 2);
        // a document without one still derives the line from its goal section
        let t = frame_text(&mut Scene::new(&cfg), &head_doc(30), 0.0);
        assert!(t.lines().nth(2).unwrap().contains("See where the work stands at a glance"), "{t}");
    }

    /// The title is set into the top rule as text, not a filled pill: the board's icon and its
    /// name in bold on the pane's ground (the icon purple and the name in fg while the pane has
    /// focus, both grey without it), with no cap glyph around it. The purpose under it starts
    /// flush with the title's rule, at column 2, in quiet grey, with no pin before it.
    #[test]
    fn the_title_is_bold_text_in_the_rule_and_the_purpose_has_no_pin() {
        let p = &EVERFOREST;
        let mut doc: Doc =
            serde_json::from_value(json!({"id": "plan", "rev": 1, "title": "Ship it", "blocks": [{"type": "text", "id": "t", "text": "x"}]}))
                .unwrap();
        doc.purpose = "Why the work matters".into();
        for focused in [true, false] {
            let cfg = Config::default();
            let (state, view) = (State::default(), View::default());
            let inp = Input {
                doc: &doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: focused,
                mouse: false,
                project: "p",
                w: 46,
                h: 16,
                activity: &[],
            };
            let g = Scene::new(&cfg).frame(&inp).grid;
            let text = g.to_text();
            let rows: Vec<Vec<char>> = text.lines().map(|l| l.chars().collect()).collect();
            let top = &rows[0];
            let at = |x: usize, y: u16| g.get(x as u16, y).unwrap().style;
            assert!(!top.iter().any(|c| [parts::CAP_L, parts::CAP_R].contains(&c.to_string().as_str())), "no pill: {text}");
            let ic = top.iter().position(|c| c.to_string() == icon::PLAN).expect("the board's icon");
            let name = top.iter().position(|c| *c == 'S').expect("the title");
            assert_eq!(name, ic + 2, "icon, a blank, the name: {text}");
            let (icon_ink, name_ink) = if focused { (p.purple, p.fg) } else { (p.grey1, p.grey2) };
            assert_eq!((at(ic, 0).fg, at(name, 0).fg, at(name, 0).bold), (Some(icon_ink), Some(name_ink), true), "focused {focused}");
            assert_eq!(at(name, 0).bg, at(ic - 1, 0).bg, "the name sits on the rule's ground, not a fill");
            let y = rows.iter().position(|r| r.iter().collect::<String>().contains("Why the work")).unwrap();
            let x = rows[y].iter().position(|c| *c == 'W').unwrap();
            assert_eq!(x, 2, "flush with the title's rule: {text}");
            assert!(rows[y][..x].iter().all(|c| *c == ' '), "no pin: {text}");
            assert_eq!(at(x, y as u16).fg, Some(p.fg));
        }
    }

    /// j/k stop on rows, not on a rule, a table's header or a run strip; a row with a target
    /// says that enter opens it.
    #[test]
    fn focus_skips_furniture_and_a_target_shows_its_key() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "rule", "id": "ru", "text": "Reviews"},
            {"type": "table", "id": "tb", "columns": [{"key": "t", "title": "Title"}], "children": [
                {"type": "tr", "id": "r1", "cells": {"t": "one"}, "target": "https://example.com/1"},
                {"type": "tr", "id": "r2", "cells": {"t": "two"}}]},
            {"type": "runs", "id": "rs", "label": "nightly", "values": ["ok", "fail"]},
            {"type": "row", "id": "w1", "text": "deploy", "target": "https://example.com/d"}]}))
        .unwrap();
        let cfg = Config::default();
        let mut sc = Scene::new(&cfg);
        let t = frame_text(&mut sc, &doc, 0.0);
        assert_eq!(sc.focusable, ["r1", "r2", "w1"]);
        assert!(t.contains("⏎ open"), "r1 has a target: {t}");
        sc.move_focus(1);
        assert!(!frame_text(&mut sc, &doc, 1.0).contains("⏎ open"), "r2 has none");
        sc.move_focus(1);
        assert!(frame_text(&mut sc, &doc, 2.0).contains("⏎ open"), "an owned row with a target");
    }

    /// The focused row is never cut: a table row's long title and a plain row's long text end in
    /// `…` until the row has the focus, then wrap; moving on restores the line. The rows above
    /// don't move, and the row the focus moves to keeps its screen row.
    #[test]
    fn the_focused_row_draws_in_full_and_the_view_holds_still() {
        let long = "Retry the scheduler with a capped exponential backoff so a flapping worker cannot starve the queue behind it";
        let mut blocks = vec![
            json!({"type": "table", "id": "tb", "columns": [{"key": "n", "title": "#", "kind": "num"}, {"key": "t", "title": "Title"}, {"key": "who", "title": "Who", "kind": "who"}], "children": [
                {"type": "tr", "id": "r1", "cells": {"n": 1, "t": "short one", "who": "ada"}},
                {"type": "tr", "id": "r2", "cells": {"n": 2, "t": long, "who": "grace"}},
                {"type": "tr", "id": "r3", "cells": {"n": 3, "t": format!("Third: {long}"), "who": "ken"}}]}),
            json!({"type": "row", "id": "w1", "text": format!("deploy: {long}"), "meta": "4m"}),
        ];
        blocks.extend((0..30).map(|i| json!({"type": "row", "id": format!("f{i}"), "text": format!("filler {i}")})));
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": blocks})).unwrap();
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let mut sc = Scene::new(&cfg);
        let mut now = 0.0;
        let mut frame = |sc: &mut Scene| {
            now += 1.0;
            let inp = Input {
                doc: &doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: true,
                mouse: false,
                project: "p",
                w: 60,
                h: 24,
                activity: &[],
            };
            sc.frame(&inp).grid.to_text()
        };
        let row_of = |t: &str, what: &str| t.lines().position(|l| l.contains(what)).unwrap_or_else(|| panic!("{what} not in:\n{t}"));
        // focus on r1: the long rows are one line each, cut
        let t = frame(&mut sc);
        assert_eq!(sc.focus.as_deref(), Some("r1"));
        let (y2, y3) = (row_of(&t, "Retry the scheduler"), row_of(&t, "Third: Retry"));
        assert!(t.lines().nth(y2).unwrap().contains('…') && y3 == y2 + 1 && !t.contains("behind it"), "{t}");
        assert!(t.lines().nth(row_of(&t, "deploy: Retry")).unwrap().contains('…'), "{t}");
        // focus r2: its title wraps inside its column, all of it; the other cells stay on the
        // first line, and the rows above it have not moved
        let y1 = row_of(&t, "short one");
        sc.move_focus(1);
        let t = frame(&mut sc);
        assert_eq!((row_of(&t, "short one"), row_of(&t, "Retry the scheduler")), (y1, y2), "{t}");
        let l2 = t.lines().nth(y2).unwrap();
        assert!(!l2.contains('…') && l2.contains("grace") && t.contains("behind it"), "{t}");
        let col = l2.find("Retry").unwrap();
        assert_eq!(
            t.lines().nth(y2 + 1).unwrap().find(|c: char| !c.is_whitespace() && c != '▌'),
            Some(col),
            "the wrapped rows sit in the title's column:\n{t}"
        );
        assert!(row_of(&t, "Third: Retry") > y2 + 1 && t.lines().nth(row_of(&t, "Third: Retry")).unwrap().contains('…'), "{t}");
        // focus a plain row: it wraps, and the table row it left is one cut line again
        sc.move_focus(2);
        let t = frame(&mut sc);
        assert_eq!(sc.focus.as_deref(), Some("w1"));
        let yw = row_of(&t, "deploy: Retry");
        assert!(!t.lines().nth(yw).unwrap().contains('…') && t.lines().nth(yw).unwrap().contains("4m") && t.matches("behind it").count() == 1, "{t}");
        assert!(t.lines().nth(row_of(&t, "2 Retry the scheduler")).unwrap().contains('…'), "{t}");
        // scrolled: moving from an expanded row to the one under it, that row keeps its screen row
        sc.move_focus(-1);
        frame(&mut sc);
        sc.scroll_by(3);
        let t = frame(&mut sc);
        assert_eq!(sc.focus.as_deref(), Some("r3"));
        let at = row_of(&t, "deploy: Retry");
        sc.move_focus(1);
        let t = frame(&mut sc);
        assert_eq!(row_of(&t, "deploy: Retry"), at, "the row the focus moved to stays put:\n{t}");
    }

    /// A pane's tabs sit on the title line, where the title would be, with what changed at the
    /// right; the content starts where a single artifact's does. The age goes before the tabs
    /// collapse, and a strip gets the chooser.
    #[test]
    fn tabs_sit_on_the_title_line() {
        let doc: Doc =
            serde_json::from_value(json!({"id": "tour", "title": "A tour", "rev": 1, "blocks": [{"type": "todo", "id": "t1", "text": "first row"}]}))
                .unwrap();
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let tab = |t: &str, needs: bool| crate::tabs::TabInfo { art: t.into(), title: t.into(), needs, ..Default::default() };
        let mut sc = Scene::new(&cfg);
        sc.tabs = vec![tab("tour", false), tab("PR reviews", true), tab("goal", false)];
        let frame = |sc: &mut Scene, w: u16| {
            let inp = Input {
                doc: &doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: true,
                mouse: true,
                project: "p",
                w,
                h: 16,
                activity: &[],
            };
            sc.frame(&inp).grid.to_text()
        };
        let t = frame(&mut sc, 90);
        let l: Vec<&str> = t.lines().collect();
        assert!(
            l[0].contains("\u{e0b6} 1 tour \u{e0b4}─  2 PR reviews ●  ─  3 goal ") && l[0].contains("ago") && !l[0].contains("A tour"),
            "the tab on screen is the title's pill: {}",
            l[0]
        );
        assert!(l[1].trim().is_empty() && l[2].contains("first row"), "content starts where a single artifact's does: {t}");
        assert_eq!(sc.view_top, 2);
        let col = |s: &str| l[0][..l[0].find(s).unwrap()].chars().count() as u16;
        assert_eq!(sc.hit_at(col("PR reviews"), 0), Some("mg:tab/1"));
        assert_eq!(sc.hit_at(col("goal"), 0), Some("mg:tab/2"));
        assert!(!sc.hits.iter().any(|h| h.3 == "mg:stop" || h.3 == "mg:review"), "the line holds no buttons");
        // too narrow for the tabs and the age: the age goes, the tabs stay whole
        let t = frame(&mut sc, 44);
        let l0 = t.lines().next().unwrap();
        assert!(l0.contains("1 tour") && l0.contains("3 goal") && !l0.contains("ago"), "{l0}");
        // a strip: the chooser
        let t = frame(&mut sc, 34);
        assert!(t.lines().next().unwrap().contains("‹ 1/3 tour ›"), "{t}");
        assert_eq!(sc.hit_at(2, 0), Some("mg:tab/prev"));
    }

    /// A copy is green, one that went nowhere red, and the words say which.
    #[test]
    fn the_foot_s_copy_note_says_what_became_of_it() {
        let p = &EVERFOREST;
        assert_eq!(copied_note("osc52", p), ("copied".to_string(), p.green));
        assert_eq!(copied_note("wl-copy", p), ("copied".to_string(), p.green));
        assert_eq!(copied_note("none", p), ("not copied".to_string(), p.red));
        assert_eq!(copied_note("too long", p), ("too long to copy".to_string(), p.red));
    }

    /// What gives way as the foot narrows: its words to their floor, then the notes, whole, from
    /// the first; the last note (what waits on him, or a copy just made) goes last.
    #[test]
    fn the_foot_s_notes_give_way_whole_and_from_the_first() {
        let notes = [7, 10]; // "1 stale", "2 need you"
        assert_eq!(foot_notes(&notes, 30, 60), (0, 21), "room for both");
        assert_eq!(foot_notes(&notes, 30, 28), (0, 21), "the words are at their floor");
        assert_eq!(foot_notes(&notes, 30, 27), (1, 12), "the first goes");
        assert_eq!(foot_notes(&notes, 30, 19), (1, 12));
        assert_eq!(foot_notes(&notes, 30, 18), (2, 0), "then the last: the words have the row");
        assert_eq!(foot_notes(&notes, 3, 15), (1, 12), "short words need no more than themselves");
        assert_eq!(foot_notes(&[], 30, 4), (0, 0));
    }

    /// The foot names the project as `--project` takes it, never as a made-up path.
    #[test]
    fn the_foot_names_the_project_not_a_path() {
        assert_eq!(project_label("jobs"), "jobs");
        assert_eq!(project_label("home-me-project"), "home-me-project");
        let long = project_label("home-someone-work-clients-acme-dashboards");
        assert!(long.starts_with('…') && long.ends_with("acme-dashboards") && long.chars().count() == 24, "{long}");
        let d: Doc =
            serde_json::from_value(json!({"id": "board", "title": "Board", "rev": 1, "blocks": [{"type": "text", "id": "t", "text": "x"}]})).unwrap();
        let (cfg, state, view) = (Config::default(), State::default(), View::default());
        let inp = Input {
            doc: &d,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: false,
            project: "jobs",
            w: 70,
            h: 12,
            activity: &[],
        };
        let t = Scene::new(&cfg).frame(&inp).grid.to_text();
        let bar = t.lines().last().unwrap();
        assert!(bar.contains("board jobs") && !bar.contains("~/"), "{bar}");
    }

    #[test]
    fn sub_tabs_show_one_section_at_a_time() {
        let cfg = Config::default();
        let state = State::default();
        let d1: Doc = serde_json::from_value(json!({"id": "a", "title": "reviews", "rev": 1, "blocks": [
            {"type": "text", "id": "intro", "text": "above the strip"},
            {"type": "tabs", "id": "views", "children": [
                {"type": "section", "id": "mine", "title": "Mine", "children": [
                    {"type": "row", "id": "m1", "text": "my first review"}, {"type": "row", "id": "m2", "text": "my second review"}]},
                {"type": "section", "id": "team", "title": "Team", "children": [{"type": "row", "id": "t1", "text": "a team review"}]},
                {"type": "section", "id": "done", "title": "Done", "children": [{"type": "row", "id": "d1", "text": "a finished review"}]}]},
            {"type": "text", "id": "outro", "text": "under the tabs"}]}))
        .unwrap();
        let mut view = View { seen_at: "2026-11-06T10:00:00Z".into(), ..View::default() };
        let mut sc = Scene::new(&cfg);
        let frame = |sc: &mut Scene, doc: &Doc, view: &View, now: f64| {
            let inp = Input {
                doc,
                state: &state,
                view,
                delivered: 0,
                unread: 0,
                now,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: true,
                project: "p",
                w: 60,
                h: 20,
                activity: &[],
            };
            sc.frame(&inp).grid.to_text()
        };
        let t = frame(&mut sc, &d1, &view, 0.0);
        let strip = t.lines().find(|l| l.contains("Mine")).unwrap().to_string();
        assert_eq!(strip.trim(), "\u{e0b6} Mine \u{e0b4}  Team    Done", "the one on show is a pill, the others keep a pill's cells: {t}");
        let sy0 = t.lines().position(|l| l.contains("Mine")).unwrap();
        assert!(
            t.lines().nth(sy0 + 1).unwrap().trim().chars().all(|c| c == '─') && t.lines().nth(sy0 + 1).unwrap().contains("────────"),
            "a rule under the strip: {t}"
        );
        assert!(
            t.contains("my first review") && t.contains("my second review") && !t.contains("a team review") && !t.contains("a finished review"),
            "{t}"
        );
        assert!(t.contains("above the strip") && t.contains("under the tabs"), "{t}");
        assert!(!t.contains("mg:fold/mine"), "the section on show has no header of its own: {t}");
        // only what is on show is in the list: focus and search never land in a hidden section
        assert_eq!(sc.order, ["intro", "views", "m1", "m2", "outro"]);
        assert!(sc.focusable.contains(&"views".to_string()));
        // each title is a button to its section
        let sy = t.lines().position(|l| l.contains("Mine")).unwrap() as u16;
        let col = |s: &str| strip[..strip.find(s).unwrap()].chars().count() as u16;
        assert_eq!(sc.hit_at(col("Team"), sy), Some("mg:subtab/views/team"));
        assert_eq!(sc.hit_at(col("Done") + 2, sy), Some("mg:subtab/views/done"));
        assert_eq!(sc.hit_at(col("Mine"), sy), Some("mg:subtab/views/mine"));
        // switched: the very next frame is the other section, whole, with nothing left easing
        view.subtabs.insert("views".into(), "team".into());
        let t = frame(&mut sc, &d1, &view, 1.0);
        assert!(t.contains("a team review") && !t.contains("my first review") && !t.contains("my second review"), "{t}");
        assert_eq!(sc.order, ["intro", "views", "t1", "outro"]);
        let outro_y = t.lines().position(|l| l.contains("under the tabs")).unwrap();
        assert_eq!(
            frame(&mut sc, &d1, &view, 1.5).lines().position(|l| l.contains("under the tabs")).unwrap(),
            outro_y,
            "nothing moves after the switch"
        );
        // a change in a section out of view counts on its tab
        let mut d2 = d1.clone();
        d2.rev = 2;
        d2.apply(&crate::doc::Op::Set { id: "m1".into(), field: "text".into(), value: json!("my first review, updated") }).unwrap();
        let t = frame(&mut sc, &d2, &view, 2.0);
        assert!(t.lines().any(|l| l.contains("Mine +1") && l.contains("Team") && !l.contains("Team +")), "{t}");
        // a section the view names that is gone: back to the first
        view.subtabs.insert("views".into(), "nope".into());
        assert!(frame(&mut sc, &d2, &view, 3.0).contains("my first review, updated"));
    }

    /// A doc for the detail panel: rows with a detail, a target, a long detail, and nothing.
    fn detail_doc() -> Doc {
        let long: String = (1..=40).map(|i| format!("line {i} of the long detail")).collect::<Vec<_>>().join("\n");
        serde_json::from_value(json!({"id": "a", "title": "reviews", "rev": 1, "blocks": [
            {"type": "section", "id": "s", "title": "Incoming", "children": [
                {"type": "row", "id": "r1", "text": "Fix the scheduler", "detail": "Fails **one run in five** on main.\nSecond line.", "meta": "kim", "target": "https://example.test/1"},
                {"type": "row", "id": "r2", "text": "Bump the toolchain", "detail": long},
                {"type": "row", "id": "r3", "text": "A bare row"}]}]}))
        .unwrap()
    }

    /// The detail panel beside the list in a wide pane: the list keeps its columns left of a
    /// rule, the panel shows the focused block and follows the focus at once, and a pointer in
    /// the panel never lands on the list row beside it.
    #[test]
    fn detail_panel_sits_beside_the_list_when_wide() {
        let cfg = Config::default();
        let state = State::default();
        let doc = detail_doc();
        let mut view = View { detail: true, ..View::default() };
        let mut sc = Scene::new(&cfg);
        sc.focus = Some("r1".into());
        let frame = |sc: &mut Scene, view: &View, w: u16, now: f64| {
            let inp = Input {
                doc: &doc,
                state: &state,
                view,
                delivered: 0,
                unread: 0,
                now,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: true,
                mouse: false,
                project: "p",
                w,
                h: 24,
                activity: &[],
            };
            sc.frame(&inp).grid.to_text()
        };
        let t = frame(&mut sc, &view, 110, 0.0);
        let l: Vec<&str> = t.lines().collect();
        let col = |row: &str, s: &str| row.find(s).map(|b| row[..b].chars().count() as u16);
        // 110 columns: the panel has 44, its rule in column 66
        let rule = col(l[4], "│").unwrap();
        assert_eq!(rule, 66, "{t}");
        assert!(col(l[2], "Fix the scheduler").unwrap() > rule && l[3].contains("row · r1"), "{t}");
        assert!(t.contains("Fails one run in five on main.") && t.contains("Second line."), "{t}");
        assert!(t.contains("meta    kim") && t.contains("target  https://example.test/1") && t.contains("⏎ open the target"), "{t}");
        // the list is whole, left of the rule
        let row_y = l.iter().position(|r| r.contains("Bump the toolchain")).unwrap() as u16;
        assert!(col(l[row_y as usize], "Bump the toolchain").unwrap() < rule, "{t}");
        // hit-testing: the list's rows left of the rule, nothing in the panel
        assert_eq!(sc.row_at(10, row_y), Some("r2"));
        assert_eq!(sc.row_at(rule, row_y), None);
        assert_eq!(sc.row_at(rule + 10, row_y), None);
        assert!(sc.in_detail(rule + 10, row_y) && !sc.in_detail(10, row_y));
        // no button of the list reaches into the panel; the panel's own is the open hint
        let panel_hits: Vec<&str> = sc.hits.iter().filter(|h| h.0 + h.2 > rule && h.1 >= 2).map(|h| h.3.as_str()).collect();
        assert_eq!(panel_hits, ["mg:open/r1"], "{:?}", sc.hits);
        // moving the focus: the very next frame shows the new block, whole (no easing)
        // (the panel alone: a row draws its own detail's first line in the list)
        let side = |t: &str| t.lines().map(|r| r.chars().skip(rule as usize + 1).collect::<String>()).collect::<Vec<_>>().join("\n");
        sc.move_focus(1);
        let t = side(&frame(&mut sc, &view, 110, 0.016));
        assert!(t.contains("row · r2") && t.contains("line 1 of the long detail") && !t.contains("Second line."), "{t}");
        // longer than the panel: it scrolls on its own, and the list stays where it was
        let list_scroll = sc.scroll;
        sc.detail_scroll_by(30);
        let whole = frame(&mut sc, &view, 110, 0.032);
        let t = side(&whole);
        assert!(t.contains("line 30 of the long detail") && !t.contains("line 1 of the long detail"), "{t}");
        assert_eq!(sc.scroll, list_scroll);
        assert!(whole.contains("J/K scroll detail"), "{whole}");
        sc.detail_scroll_by(1000);
        let t = side(&frame(&mut sc, &view, 110, 0.05));
        assert!(t.contains("line 40 of the long detail"), "{t}");
        // a block with nothing more says so, and the scroll starts over
        sc.move_focus(1);
        let t = frame(&mut sc, &view, 110, 0.07);
        assert!(t.contains("nothing more on this row") && sc.detail_scroll == 0, "{t}");
        // off: the frame is the one without a panel
        view.detail = false;
        let off = frame(&mut sc, &view, 110, 1.0);
        assert!(!off.contains("nothing more") && !sc.in_detail(rule + 10, row_y), "{off}");
        assert_eq!(sc.row_at(rule + 10, row_y), Some("r2"));
    }

    /// Narrower than 100 columns the panel is under the list: a rule, then the block. The list's
    /// viewport ends above it, so a click in the panel is no row's.
    #[test]
    fn detail_panel_sits_under_the_list_when_narrow() {
        let cfg = Config::default();
        let state = State::default();
        let doc = detail_doc();
        let view = View { detail: true, ..View::default() };
        let mut sc = Scene::new(&cfg);
        sc.focus = Some("r1".into());
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: true,
            mouse: false,
            project: "p",
            w: 70,
            h: 30,
            activity: &[],
        };
        let t = sc.frame(&inp).grid.to_text();
        let l: Vec<&str> = t.lines().collect();
        // rows 2..27 were the list's: the panel has the last 35% (8 rows), a rule on its first
        let rule = l.iter().position(|r| r.trim_start().starts_with("────") && !r.contains("reviews")).unwrap() as u16;
        assert_eq!((rule, sc.view_top + sc.view_h), (19, 19), "{t}");
        assert!(l[20].contains("Fix the scheduler") && l[21].contains("row · r1"), "{t}");
        assert!(l[23].contains("Fails one run in five on main."), "{t}");
        assert!(l[28].contains("? more") && !l[29].contains("? more"), "{t}");
        // the list above it is whole and full width
        assert!(l[3].contains("Fix the scheduler") && l[3].contains("mg:open/r1") || l[3].contains("Fix the scheduler"), "{t}");
        assert_eq!(sc.row_at(10, 3), Some("r1"));
        for y in rule..27 {
            assert_eq!(sc.row_at(10, y), None, "row {y} is the panel's");
            assert!(sc.in_detail(10, y));
        }
        // a pane too short for a panel draws none
        let mut sc = Scene::new(&cfg);
        let short = Input { h: 15, ..inp };
        let t = sc.frame(&short).grid.to_text();
        assert!(!t.contains("row · r1") && !sc.in_detail(10, 10), "{t}");
    }

    /// The artifact's reminders sit above the key hints, wrap rather than cut, take the list's
    /// last rows (never a row of their own from the foot), and go in glance mode and in a
    /// short pane. Without reminders the frame is what it was.
    #[test]
    fn hints_row_sits_above_the_key_hints() {
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let mut doc = head_doc(30);
        let frame = |doc: &Doc, w: u16, h: u16| {
            let mut sc = Scene::new(&cfg);
            let inp = Input {
                doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: true,
                mouse: false,
                project: "p",
                w,
                h,
                activity: &[],
            };
            let t = sc.frame(&inp).grid.to_text();
            (t, sc.view_top + sc.view_h)
        };
        let (plain, bottom0) = frame(&doc, 60, 20);
        doc.hints = vec!["r  re-request review".into(), "merge queue freezes Fri 3pm".into()];
        let (t, bottom) = frame(&doc, 60, 20);
        let l: Vec<&str> = t.lines().collect();
        assert_eq!(l[17].trim(), "r re-request review • merge queue freezes Fri 3pm", "{t}");
        assert!(l[18].contains("? more") && !l[19].contains("? more"), "{t}");
        assert_eq!(bottom, bottom0 - 1, "the list gives up one row");
        assert!(l[16].trim().is_empty(), "a blank row between the list and the reminders: {t}");
        assert!(plain.lines().nth(17).unwrap().trim().is_empty(), "{plain}");
        // narrower: each reminder on its own row; a long one wraps under its own text
        doc.hints.push("m  merge when green, but only after the release branch is cut on Thursday".into());
        let (t, _) = frame(&doc, 44, 24);
        let l: Vec<&str> = t.lines().collect();
        assert_eq!(l[18].trim(), "r re-request review", "{t}");
        assert_eq!(l[19].trim(), "merge queue freezes Fri 3pm", "{t}");
        assert_eq!(l[20].trim(), "m merge when green, but only after the", "{t}");
        assert_eq!(l[21], "    release branch is cut on Thursday", "{t}");
        assert!(!t.contains('…') || !l[18..22].iter().any(|r| r.contains('…')), "{t}");
        // glance mode and a short pane drop them
        assert!(!frame(&doc, 27, 24).0.contains("re-request"));
        assert!(!frame(&doc, 60, 13).0.contains("re-request"));
    }

    /// The help rows say each key once and never cut a pair. An author's reminder for a key an
    /// action button already shows goes (the button says it and takes the click); the pane's
    /// own hint for a key the author described goes (`enter  open the review` beats `⏎ open`).
    /// Pairs that do not fit a row wrap to the next, whole, and the list gives up the rows.
    #[test]
    fn the_help_rows_say_each_key_once_and_never_cut_a_pair() {
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let mut blocks = vec![
            json!({"type": "table", "id": "prs", "actions": [{"key": "A", "name": "approve", "label": "approve"}, {"key": "R", "name": "rerun", "label": "rerun CI"}],
            "columns": [{"key": "pr", "title": "PR"}], "children": [
            {"type": "tr", "id": "r1", "target": "https://example.com/1", "detail": "more", "cells": {"pr": "#1"}}]}),
        ];
        blocks.extend((0..30).map(|i| json!({"type": "text", "id": format!("f{i}"), "text": format!("filler row {i}")})));
        let doc: Doc = serde_json::from_value(
            json!({"id": "a", "title": "prs", "rev": 1, "hints": ["enter  open the review", "A  approve", "R  rerun CI"], "blocks": blocks}),
        )
        .unwrap();
        let frame = |w: u16, help: bool| {
            let mut sc = Scene::new(&cfg);
            sc.focus = Some("r1".into());
            sc.help_open = help;
            let inp = Input {
                doc: &doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: true,
                mouse: true,
                project: "p",
                w,
                h: 30,
                activity: &[],
            };
            let f = sc.frame(&inp);
            (f.grid.to_text(), sc.view_top + sc.view_h, sc.hits.iter().filter(|h| h.3.starts_with("mg:act/")).count())
        };
        // the rows between the list and the foot, as text
        let help = |t: &str, bottom: u16| {
            t.lines()
                .skip(bottom as usize)
                .take_while(|l| !l.starts_with("  a p"))
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        let (t, bottom, buttons) = frame(100, false);
        assert_eq!(help(&t, bottom), ["enter open the review", "A approve • R rerun CI • d detail • ? more"], "{t}");
        assert_eq!(buttons, 2, "the actions are still buttons");
        // 44 columns: the pairs wrap whole, and the list ends a row higher for it
        let (t, bottom44, _) = frame(44, false);
        assert_eq!(help(&t, bottom44), ["enter open the review", "A approve • R rerun CI • d detail", "? more"], "{t}");
        // every key of the open help, each pair whole, at a width that cannot hold them on a row
        let (t, bottom, _) = frame(100, true);
        let rows = help(&t, bottom);
        assert_eq!(rows.len(), 4, "the reminder and three rows of keys: {t}");
        let pairs: Vec<&str> = rows[1..].iter().flat_map(|r| r.split(" • ")).collect();
        assert_eq!(
            pairs,
            [
                "A approve",
                "R rerun CI",
                "j/k move",
                "s/gs sort/reverse",
                "d detail",
                "gg/G top/end",
                "zh fold head",
                "]]/[[ sections",
                "]c/[c changes",
                "/ find",
                "c review",
                "i ids",
                "zM/zR fold all",
                "drag/2×click copy",
                "m mouse off",
                "q quit"
            ],
            "{t}"
        );
        assert!(rows.iter().all(|r| vellum::text::width(r) <= 96), "{t}");
    }

    /// A row of pairs keeps whole pairs only: what does not fit wraps, and when the rows run out
    /// the pairs before the last go, never half of one.
    #[test]
    fn pair_rows_wrap_whole_pairs_and_drop_before_they_cut() {
        let w = |s: &[&str]| s.iter().map(|p| width(p)).collect::<Vec<_>>();
        // "a one • b two" is 13 cells
        assert_eq!(pair_rows(&w(&["a one", "b two", "c three"]), 13, 4), [vec![0, 1], vec![2]]);
        assert_eq!(pair_rows(&w(&["a one", "b two", "c three"]), 40, 4), [vec![0, 1, 2]]);
        // one row only: the last pair (the way to the rest: `? more`) stays, the one before goes
        assert_eq!(pair_rows(&w(&["a one", "b two", "c three"]), 15, 1), [vec![0, 2]]);
        assert_eq!(pair_rows(&w(&["a one", "b two", "c three"]), 8, 1), [vec![2]]);
        // a pair wider than the row has a row to itself (its text is then cut with an ellipsis)
        assert_eq!(pair_rows(&w(&["a one", "b a very long description"]), 10, 4), [vec![0], vec![1]]);
        assert_eq!(pair_rows(&[], 10, 4), Vec::<Vec<usize>>::new());
        assert_eq!(pair_rows(&w(&["a one"]), 0, 0), [vec![0]]);
    }

    #[test]
    fn hints_flow_and_cap() {
        let rows = hint_flow(&["a  one".into(), "two".into(), "  ".into()], 40);
        assert_eq!(
            rows,
            vec![vec![
                ("a ".to_string(), HintRun::Key),
                ("one".to_string(), HintRun::Text),
                (" • ".to_string(), HintRun::Sep),
                ("two".to_string(), HintRun::Text)
            ]]
        );
        // more rows than the cap: the frame cuts the rows, never a reminder mid-word
        let many: Vec<String> = (0..9).map(|i| format!("reminder number {i} takes a whole row")).collect();
        assert_eq!(hint_flow(&many, 40).len(), 9);
    }

    /// The head is authored text: it wraps rather than cuts, at any width, and the list starts
    /// under it.
    #[test]
    fn the_head_wraps_long_lines() {
        let cfg = Config::default();
        let goal = "In a long session, see at a glance where the work stands and what the agents are doing now";
        let step = "Wire the wrapped head into the frame and keep the viewport under it correct";
        let mut blocks = vec![json!({"type": "section", "id": "goal", "title": "Goal", "children": [
            {"type": "text", "id": "g", "text": goal},
            {"type": "todo", "id": "t1", "text": step, "status": "doing"},
            {"type": "todo", "id": "t2", "text": "another", "status": "doing"},
            {"type": "question", "id": "Q1", "text": "cli or mcp?", "options": ["cli", "mcp"]}]})];
        blocks.extend((0..40).map(|i| json!({"type": "text", "id": format!("r{i}"), "text": format!("filler row {i}")})));
        let doc: Doc = serde_json::from_value(json!({"id": "a", "title": "plan", "rev": 1, "blocks": blocks})).unwrap();
        let (state, view) = (State::default(), View::default());
        let mut sc = Scene::new(&cfg);
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: false,
            project: "p",
            w: 60,
            h: 30,
            activity: &[],
        };
        let t = sc.frame(&inp).grid.to_text();
        let head: Vec<&str> = t.lines().skip(2).take(sc.head_h as usize).collect();
        let flat = head.iter().map(|l| l.trim()).collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(!flat.contains('…'), "{t}");
        assert!(flat.contains(goal), "the whole goal: {t}");
        assert!(head.last().unwrap().contains("─────"), "{t}");
        // goal 2 rows and the rule: the list starts under them, and maps rows right
        assert_eq!((sc.head_h, sc.view_top), (3, 5), "{t}");
        assert_eq!(sc.item_at(4), None);
        assert_eq!(sc.item_at(5), Some("goal"));
        // the foot is one row, whatever the step's length
        assert!(t.lines().last().unwrap().contains("Wire the wrapped head") && t.lines().last().unwrap().contains("1 needs you"), "{t}");
    }

    /// The head folds (`zh`, a click on its rule): open, a long line wraps to three rows at most;
    /// folded, each line is one row, cut. The list follows the head's height, its lines still
    /// jump to their rows, and the fold is the view's, so it comes back with the view file.
    #[test]
    fn the_folded_head_is_two_rows() {
        let cfg = Config::default();
        let goal = "The purpose of this whole dashboard, said at such length that at sixty columns it needs more than three rows to say: where every review stands, who is waiting on whom, what broke overnight, and which of them is yours to move today";
        let mut blocks = vec![json!({"type": "section", "id": "goal", "title": "Goal", "children": [
            {"type": "text", "id": "g", "text": goal},
            {"type": "todo", "id": "t1", "text": "wire the head", "status": "doing"},
            {"type": "question", "id": "Q1", "text": "cli or mcp?", "options": ["cli", "mcp"]}]})];
        blocks.extend((0..40).map(|i| json!({"type": "text", "id": format!("r{i}"), "text": format!("filler row {i}")})));
        let doc: Doc = serde_json::from_value(json!({"id": "a", "title": "plan", "rev": 1, "blocks": blocks})).unwrap();
        let state = State::default();
        let frame = |sc: &mut Scene, view: &View| {
            let inp = Input {
                doc: &doc,
                state: &state,
                view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: false,
                project: "p",
                w: 60,
                h: 30,
                activity: &[],
            };
            sc.frame(&inp).grid.to_text()
        };
        // open: the purpose takes its three rows (and is cut only past them), then the others
        let mut view = View::default();
        let mut sc = Scene::new(&cfg);
        let t = frame(&mut sc, &view);
        let l: Vec<&str> = t.lines().collect();
        assert!(
            l[2].contains("The purpose of this whole dashboard") && l[4].trim_end().ends_with('…') && !l[2].contains('…') && !l[3].contains('…'),
            "{t}"
        );
        assert!(l[5].contains("─────") && !l[5].contains(icon::DOWN), "{t}");
        assert_eq!((sc.head_h, sc.view_top), (4, 6));
        assert_eq!(sc.hit_at(10, 4), Some("mg:head/g"), "every row of a wrapped line is its button");
        assert_eq!(sc.hit_at(30, 5), Some("mg:headfold"));
        assert_eq!(sc.item_at(6), Some("goal"));
        // folded: two rows, the line cut and the rule
        view.head_folded = true;
        let t = frame(&mut sc, &view);
        let l: Vec<&str> = t.lines().collect();
        assert!(l[2].contains("The purpose of this whole dashboard") && l[2].trim_end().ends_with('…'), "{t}");
        assert!(l[3].contains("─────") && l.last().unwrap().contains("1 needs you"), "{t}");
        assert_eq!((sc.head_h, sc.view_top), (2, 4));
        assert_eq!(sc.hit_at(10, 2), Some("mg:head/g"));
        assert_eq!(sc.hit_at(30, 3), Some("mg:headfold"));
        assert_eq!(sc.item_at(4), Some("goal"));
        // the fold is in the view file's JSON, and only when set
        let json = serde_json::to_string(&view).unwrap();
        let back: View = serde_json::from_str(&json).unwrap();
        assert!(back.head_folded && json.contains("head_folded"), "{json}");
        assert!(!serde_json::to_string(&View::default()).unwrap().contains("head_folded"));
    }

    /// Content inserted at the top while the view is at the very top stays in view; scrolled
    /// down, the anchor still holds his place.
    #[test]
    fn a_view_at_the_top_sticks_to_the_top() {
        let cfg = Config::default();
        let d1 = head_doc(30);
        let mut d2 = d1.clone();
        d2.rev = 2;
        d2.blocks.insert(0, serde_json::from_value(json!({"type": "text", "id": "fresh", "text": "landed while he was away"})).unwrap());
        let mut sc = Scene::new(&cfg);
        frame_text(&mut sc, &d1, 0.0);
        frame_text(&mut sc, &d2, 5.0);
        let t = frame_text(&mut sc, &d2, 9.0);
        assert_eq!(sc.scroll, 0);
        assert!(t.lines().nth(sc.view_top as usize).unwrap().contains("landed while he was away"), "{t}");
        let mut sc = Scene::new(&cfg);
        frame_text(&mut sc, &d1, 0.0);
        sc.scroll_by(9);
        let at = sc.item_at(sc.view_top).map(String::from);
        frame_text(&mut sc, &d2, 5.0);
        let t = frame_text(&mut sc, &d2, 9.0);
        assert!(sc.scroll > 9, "{t}");
        assert_eq!(sc.item_at(sc.view_top).map(String::from), at);
    }

    /// The title bar says how long ago the doc changed, and how much changed unseen, never the rev.
    #[test]
    fn the_title_bar_says_what_changed_not_the_rev() {
        let cfg = Config::default();
        let state = State::default();
        let view = View { seen_at: "2026-11-06T10:00:00Z".into(), ..View::default() };
        let mut d1 = head_doc(0);
        d1.updated = "2026-11-06T10:00:00Z".into();
        let wall = parse_rfc3339(&d1.updated).unwrap() + 53.0;
        let mut d2 = d1.clone();
        d2.rev = 207;
        d2.apply(&crate::doc::Op::Set { id: "g".into(), field: "text".into(), value: json!("a new goal") }).unwrap();
        let mut sc = Scene::new(&cfg);
        let mut top = |doc: &Doc, now: f64| {
            let inp = Input {
                doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now,
                wall,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: false,
                project: "p",
                w: 60,
                h: 16,
                activity: &[],
            };
            sc.frame(&inp).grid.to_text().lines().next().unwrap_or("").to_string()
        };
        let t = top(&d1, 0.0);
        assert!(t.contains(" 53s ago ") && !t.contains("rev") && !t.contains("new"), "{t}");
        top(&d2, 1.0);
        let t = top(&d2, 1.0 + UNSEEN_TAG);
        assert!(t.contains(" 1 new · 53s ") && !t.contains("rev") && !t.contains("207"), "{t}");
    }

    /// `]c` and `[c` walk the blocks changed since he last looked, in order, wrapping; the list
    /// outlives the change bars, and the next batch replaces it.
    #[test]
    fn the_changes_tour_visits_each_change_and_wraps() {
        let cfg = Config::default();
        let d1 = head_doc(30);
        let mut d2 = d1.clone();
        d2.rev = 2;
        for id in ["r2", "r20"] {
            d2.apply(&crate::doc::Op::Set { id: id.into(), field: "text".into(), value: json!(format!("changed {id}")) }).unwrap();
        }
        let mut sc = Scene::new(&cfg);
        frame_text(&mut sc, &d1, 0.0);
        assert_eq!(sc.change_step(true), None, "nothing changed yet");
        frame_text(&mut sc, &d2, 1.0);
        assert_eq!(sc.change_step(true).as_deref(), Some("r2"));
        assert_eq!(sc.change_step(true).as_deref(), Some("r20"));
        // the stop is scrolled into view
        let t = frame_text(&mut sc, &d2, 2.0);
        assert!(t.contains("changed r20"), "{t}");
        assert_eq!(sc.change_step(true).as_deref(), Some("r2"), "wraps");
        assert_eq!(sc.change_step(false).as_deref(), Some("r20"), "and back");
        // seen and faded: the tour still has them
        sc.retained.mark_seen(2.0);
        frame_text(&mut sc, &d2, 30.0);
        assert!(!sc.retained.nodes.values().any(|n| n.change.is_some()));
        assert_eq!(sc.change_step(false).as_deref(), Some("r2"));
        // the next batch replaces the list
        let mut d3 = d2.clone();
        d3.rev = 3;
        d3.apply(&crate::doc::Op::Set { id: "r9".into(), field: "text".into(), value: json!("changed r9") }).unwrap();
        frame_text(&mut sc, &d3, 31.0);
        assert_eq!(sc.change_step(true).as_deref(), Some("r9"));
        assert_eq!(sc.change_step(true).as_deref(), Some("r9"));
    }

    /// Narrower than 28 columns the pane is a strip: the title bar and the head, wrapped to the
    /// width, with no rows, key hints or foot.
    #[test]
    fn glance_mode_is_the_title_and_the_wrapped_head() {
        let cfg = Config::default();
        let doc = head_doc(0);
        let mut sc = Scene::new(&cfg);
        let t = frame_text_w(&mut sc, &doc, 0.0, 27);
        let l: Vec<&str> = t.lines().collect();
        assert!(l[0].contains("plan"), "{t}");
        assert!(l[2].contains("See where the work") && l[3].contains("at a glance"), "{t}");
        assert!(l[4].contains("wire the head") && l[4].contains("+1"), "{t}");
        assert!(l[5].contains("2 need you: Q1, t3"), "{t}");
        assert!(!t.contains("? more") && !t.contains("cli or mcp?") && !t.contains("Goal"), "{t}");
        assert_eq!(sc.hit_at(8, 3), Some("mg:head/g"));
        assert_eq!(sc.item_at(6), None);
        // at 28 the rows are back, and the foot keeps what waits on him
        let t = frame_text_w(&mut Scene::new(&cfg), &doc, 0.0, 28);
        assert!(t.contains("? more") && t.contains("cli or mcp?") && t.lines().last().unwrap().contains("2 need you"), "{t}");
    }

    /// Glance mode never shows a stale step as live work: the head's running line skips a stale
    /// `doing` step (and does not count it in its `+N`), and the strip gains a grey `◷ N stale`
    /// line, since glance mode has no foot to say it. With only a stale step doing, there
    /// is no running line at all. (Review 2026-12-18, finding 5: at 20 columns a step stale by
    /// an hour drew in colour with its spinner, and nothing said it was old.)
    #[test]
    fn glance_mode_skips_a_stale_step_and_counts_what_is_stale() {
        let board = |fresh: bool| -> Doc {
            let mut kids = vec![
                json!({"type": "text", "id": "g", "text": "Ship the release"}),
                json!({"type": "todo", "id": "old", "text": "an agent that died mid-step", "status": "doing", "as_of": "2026-12-01T09:00:00Z", "stale_after": "5m"}),
            ];
            if fresh {
                kids.push(json!({"type": "todo", "id": "new", "text": "tag the build", "status": "doing", "as_of": "2026-12-01T10:05:00Z", "stale_after": "5m"}));
            }
            serde_json::from_value(json!({"id": "a", "title": "plan", "rev": 1, "updated": "2026-12-01T10:00:00Z", "blocks": [
                {"type": "section", "id": "goal", "title": "Goal", "children": kids}]}))
            .unwrap()
        };
        let t = stale_frame(&mut Scene::new(&Config::default()), &board(true), &View::default(), 0.0, ten_07(), 26, false, "off").grid.to_text();
        assert!(t.contains("tag the build") && !t.contains("agent that died") && !t.contains("+1"), "the fresh step is the one running:\n{t}");
        let (_, l) = row_of(&t, "1 stale");
        assert!(l.contains('◷'), "{t}");
        let f = stale_frame(&mut Scene::new(&Config::default()), &board(false), &View::default(), 0.0, ten_07(), 26, false, "off");
        let t = f.grid.to_text();
        assert!(!t.contains("agent that died"), "a stale step is not live work:\n{t}");
        let (y, l) = row_of(&t, "1 stale");
        let x = width(&l[..l.find('1').unwrap()]) as u16;
        assert_eq!(f.grid.get(x, y as u16).unwrap().style.fg, Some(EVERFOREST.grey1), "grey, as the stale rows are:\n{t}");
    }

    /// A dashboard through the whole frame: a rule, a table's header, and its rows as their own
    /// focusable items in the table's columns.
    #[test]
    fn a_table_draws_its_rows_as_items_in_shared_columns() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "rule", "id": "r", "text": "Reviews"},
            {"type": "table", "id": "prs", "columns": [{"key": "pr", "title": "PR", "kind": "id"}, {"key": "title", "title": "Title"}, {"key": "n", "title": "N", "kind": "num"}], "children": [
                {"type": "tr", "id": "p1", "cells": {"pr": "#1", "title": "first", "n": 5}},
                {"type": "tr", "id": "p2", "cells": {"pr": "#22", "title": "the second", "n": 120}}]}]})).unwrap();
        let mut sc = Scene::new(&Config::default());
        let t = frame_text(&mut sc, &doc, 0.0);
        assert!(
            t.contains("── Reviews ──") && t.contains("PR  Title        N") && t.contains("#1  first        5") && t.contains("#22 the second 120"),
            "{t}"
        );
        assert!(sc.focusable.contains(&"p1".to_string()) && sc.focusable.contains(&"p2".to_string()));
    }

    /// A table of `rows` rows after `before` lines of text and before `after` lines.
    fn tall_table(before: usize, rows: usize, after: usize) -> Doc {
        let mut blocks: Vec<serde_json::Value> =
            (0..before).map(|i| json!({"type": "text", "id": format!("b{i}"), "text": format!("before {i}")})).collect();
        let trs: Vec<serde_json::Value> =
            (0..rows).map(|i| json!({"type": "tr", "id": format!("p{i}"), "cells": {"pr": format!("#{i}"), "title": format!("row {i}")}})).collect();
        blocks.push(json!({"type": "table", "id": "prs", "columns": [{"key": "pr", "title": "PR", "kind": "id"}, {"key": "title", "title": "Title"}], "children": trs}));
        blocks.extend((0..after).map(|i| json!({"type": "text", "id": format!("a{i}"), "text": format!("after {i}")})));
        serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": blocks})).unwrap()
    }

    /// A table taller than the view keeps its header on the view's first rows while its rows
    /// scroll under it: the titles and the rule, in the columns they had. The rows under the
    /// header map to the table, not to the rows it hides. When the table's end comes up, its
    /// last rows push the header out of the view, and after the table nothing of it is left.
    #[test]
    fn a_table_s_header_stays_at_the_top_while_its_rows_scroll() {
        let doc = tall_table(3, 30, 20);
        let mut sc = Scene::new(&Config::default());
        let t0 = frame_text(&mut sc, &doc, 0.0);
        let top = sc.view_top as usize;
        let line = |t: &str, n: usize| t.lines().nth(top + n).unwrap().trim_end().to_string();
        let (titles, rule) = (line(&t0, 3), line(&t0, 4));
        assert!(titles.contains("PR") && titles.contains("Title") && rule.contains("────"), "{t0}");
        assert!(line(&t0, 0).contains("before 0") && line(&t0, 5).contains("row 0"), "nothing sticks while the header is in view: {t0}");
        // ten rows down: the header's own rows are 7 and 6 rows above the view; row 5 is first
        sc.scroll_by(10);
        let t = frame_text(&mut sc, &doc, 1.0);
        assert_eq!((line(&t, 0), line(&t, 1)), (titles.clone(), rule.clone()), "{t}");
        assert!(line(&t, 2).contains("row 7") && !t.contains("row 6") && !t.contains("row 5"), "the rows the header covers are not drawn: {t}");
        assert_eq!(sc.item_at(sc.view_top), Some("prs"), "the header's rows are the table's");
        assert_eq!(sc.item_at(sc.view_top + 1), Some("prs"));
        assert_eq!(sc.item_at(sc.view_top + 2), Some("p7"));
        // the table's end: its last two rows are all that is left in the view, and the header
        // still covers them; one row further its titles have left and its rule is on the first
        // row, pushed out by the table's end
        let end = sc.item_pos["p29"].0;
        sc.scroll = end - 1;
        sc.anchor = None;
        let t = frame_text(&mut sc, &doc, 2.0);
        assert_eq!((line(&t, 0), line(&t, 1)), (titles.clone(), rule.clone()), "{t}");
        assert!(line(&t, 2).contains("after 0"), "{t}");
        sc.scroll = end;
        sc.anchor = None;
        let t = frame_text(&mut sc, &doc, 2.5);
        assert_eq!(line(&t, 0), rule, "{t}");
        assert!(line(&t, 1).contains("after 0") && !t.contains("Title"), "{t}");
        assert_eq!((sc.item_at(sc.view_top), sc.item_at(sc.view_top + 1)), (Some("prs"), Some("a0")));
        // past it: gone
        sc.scroll = end + 1;
        sc.anchor = None;
        let t = frame_text(&mut sc, &doc, 3.0);
        assert!(line(&t, 0).contains("after 0") && line(&t, 1).contains("after 1") && !t.contains("Title"), "{t}");
    }

    /// The pane's pinned head is above the list: a table's header sticks under it, on the
    /// list's first row, never over it.
    #[test]
    fn a_stuck_header_sits_under_the_pane_s_pinned_head() {
        let mut doc = tall_table(0, 30, 0);
        doc.purpose = "Open pull requests".into();
        let mut sc = Scene::new(&Config::default());
        frame_text(&mut sc, &doc, 0.0);
        assert!(sc.head_h > 0, "the purpose line is pinned");
        sc.scroll_by(8);
        let t = frame_text(&mut sc, &doc, 1.0);
        let rows: Vec<&str> = t.lines().collect();
        let top = sc.view_top as usize;
        assert!(rows[..top].iter().any(|r| r.contains("Open pull requests")) && !rows[..top].iter().any(|r| r.contains("Title")), "{t}");
        assert!(rows[top].contains("PR") && rows[top].contains("Title") && rows[top + 1].contains("────") && rows[top + 2].contains("row 8"), "{t}");
    }

    /// Moving the focus up onto a row the stuck header covers brings that row out from under
    /// it: the focused row is always drawn.
    #[test]
    fn the_focus_never_hides_under_a_stuck_header() {
        let doc = tall_table(0, 30, 0);
        let mut sc = Scene::new(&Config::default());
        frame_text(&mut sc, &doc, 0.0);
        sc.focus = Some("p12".into());
        sc.scroll = sc.item_pos["p12"].0;
        sc.anchor = None;
        frame_text(&mut sc, &doc, 1.0);
        sc.move_focus(-1);
        let t = frame_text(&mut sc, &doc, 2.0);
        let top = sc.view_top as usize;
        let rows: Vec<&str> = t.lines().collect();
        assert_eq!(sc.focus.as_deref(), Some("p11"));
        assert!(rows[top].contains("Title") && rows[top + 2].contains("row 11"), "{t}");
    }

    /// A frame at the clock `now` and the wall clock `wall`, the pane focused or not.
    fn frame_at(sc: &mut Scene, doc: &Doc, now: f64, wall: f64, focused_pane: bool) -> Frame {
        let (cfg, state, view) = (Config::default(), State::default(), View::default());
        let inp = Input {
            doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now,
            wall,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane,
            mouse: true,
            project: "p",
            w: 60,
            h: 30,
            activity: &[],
        };
        sc.frame(&inp)
    }

    /// A host list for a status page, drawn at wall 10000 (02:46:40 on the epoch's first day),
    /// last written long before, so the title's age wakes the pane hourly, not sooner.
    fn status_board() -> Doc {
        serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "1970-01-01T00:00:00Z", "blocks": [
            {"type": "section", "id": "hosts", "title": "Hosts", "note": "3 hosts", "children": [
                {"type": "row", "id": "h1", "text": "db1 up"},
                {"type": "row", "id": "h2", "text": "db2 lagging", "expires": "1970-01-01T02:45:40Z"},
                {"type": "row", "id": "h3", "text": "web1 deploying", "expires": "1970-01-01T02:47:40Z"}]},
            {"type": "section", "id": "past", "title": "Last night", "expires": "1970-01-01T02:00:00Z", "children": [
                {"type": "row", "id": "p1", "text": "inside an expired section"}]},
            {"type": "section", "id": "jobs", "title": "Jobs", "border": true, "children": [
                {"type": "row", "id": "j1", "text": "backup ran", "expires": "1970-01-01T02:40:00Z"},
                {"type": "row", "id": "j2", "text": "vacuum ran", "expires": "1970-01-01T02:41:00+00:00"}]},
            {"type": "row", "id": "tail", "text": "the last row"}]}))
        .unwrap()
    }

    /// Past its `expires` a block is not drawn, nor anything under it, and is not in the list
    /// the focus and search walk; the board still holds it. A section counts the children it
    /// lost after its own note, and a section whose children all expired still draws its
    /// header with the count. A block that expires later is drawn, and the frame asks to be
    /// woken by then, so the row goes on time with no key pressed.
    #[test]
    fn an_expired_block_is_not_drawn_and_its_section_counts_it() {
        let doc = status_board();
        let mut sc = Scene::new(&Config::default());
        let f = frame_at(&mut sc, &doc, 100.0, 10000.0, false);
        let t = f.grid.to_text();
        for gone in ["db2 lagging", "Last night", "inside an expired section", "backup ran", "vacuum ran"] {
            assert!(!t.contains(gone), "{gone:?} expired and is drawn:\n{t}");
        }
        for id in ["h2", "past", "p1", "j1", "j2"] {
            assert!(!sc.order.iter().any(|o| o == id), "{id} is in the list: {:?}", sc.order);
        }
        for kept in ["db1 up", "web1 deploying", "the last row"] {
            assert!(t.contains(kept), "{kept:?} is not drawn:\n{t}");
        }
        assert!(doc.find("h2").is_some() && doc.find("p1").is_some(), "the board keeps what expired");
        let line = |t: &str, what: &str| t.lines().find(|l| l.contains(what)).unwrap_or_else(|| panic!("{what:?} not in:\n{t}")).to_string();
        let hosts = line(&t, "Hosts");
        assert!(hosts.contains("3 hosts") && hosts.contains("+1 expired"), "{hosts}");
        assert!(hosts.find("3 hosts") < hosts.find("+1 expired"), "the count follows the section's own note: {hosts}");
        assert!(line(&t, "Jobs").contains("+2 expired"), "a section whose rows all expired keeps its header and says so:\n{t}");
        // the count is the quietest thing on the header
        let y = t.lines().position(|l| l.contains("Hosts")).unwrap() as u16;
        let x = width(&hosts[..hosts.find("+1").unwrap()]) as u16;
        assert_eq!(f.grid.get(x, y).unwrap().style.fg, Some(EVERFOREST.grey0), "{hosts}");
        // web1 expires at 10060: the frame wakes by then (the title's age alone would sleep an hour)
        let at = f.wake.at.expect("a wake");
        assert!(at <= 100.0 + 60.0 && at > 100.0, "woken at {at}");
        // it goes as a removed row does: its row collapses, then it is gone
        let t = frame_at(&mut sc, &doc, 161.0, 10061.0, false).grid.to_text();
        assert!(line(&t, "Hosts").contains("+2 expired"), "{t}");
        let t = frame_at(&mut sc, &doc, 171.0, 10071.0, false).grid.to_text();
        assert!(!t.contains("web1 deploying"), "{t}");
    }

    /// A block that expires with no section around it leaves a trace: the foot says `+N
    /// expired` (the board's top-level blocks, and the cells of a top-level `columns` block, which
    /// have no header to count them), absent while none has. A block that expired inside a
    /// section is its header's to count, not the bar's. (Review 2026-12-18, finding 12: a
    /// board whose only section expired drew an empty list and nothing else.)
    #[test]
    fn a_top_level_block_that_expires_is_counted_in_the_foot() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "1970-01-01T00:00:00Z", "blocks": [
            {"type": "section", "id": "ag", "title": "agent a", "expires": "1970-01-01T02:00:00Z", "children": [
                {"type": "row", "id": "a1", "text": "step 9 of 9"}]},
            {"type": "row", "id": "r", "text": "a loose row", "expires": "1970-01-01T02:10:00Z"},
            {"type": "columns", "id": "cols", "children": [
                {"type": "row", "id": "c1", "text": "a cell", "expires": "1970-01-01T02:20:00Z"},
                {"type": "row", "id": "c2", "text": "a cell that stays"}]},
            {"type": "section", "id": "s", "title": "Kept", "children": [
                {"type": "row", "id": "s1", "text": "gone inside", "expires": "1970-01-01T02:20:00Z"},
                {"type": "row", "id": "s2", "text": "stays inside"}]}]}))
        .unwrap();
        let bar =
            |wall: f64| frame_at(&mut Scene::new(&Config::default()), &doc, 0.0, wall, false).grid.to_text().lines().last().unwrap().to_string();
        assert!(!bar(3600.0).contains("expired"), "nothing has expired yet: {}", bar(3600.0));
        assert!(bar(7300.0).contains("+1 expired"), "the section with nothing around it: {}", bar(7300.0));
        let t = frame_at(&mut Scene::new(&Config::default()), &doc, 0.0, 10000.0, false).grid.to_text();
        assert!(t.lines().last().unwrap().contains("+3 expired"), "the section, the row and the cell; not s1:\n{t}");
        assert!(row_of(&t, "Kept").1.contains("+1 expired"), "s1 is its section's to count:\n{t}");
    }

    /// The focus on a block when it expires moves on as it does when a block is removed: to the
    /// nearest block still drawn (here the row above; the box below starts after a blank row).
    #[test]
    fn the_focus_on_an_expiring_block_moves_to_the_nearest_drawn_one() {
        let doc = status_board();
        let mut sc = Scene::new(&Config::default());
        sc.focus = Some("h3".into());
        frame_at(&mut sc, &doc, 100.0, 10000.0, true);
        assert_eq!(sc.focus.as_deref(), Some("h3"));
        frame_at(&mut sc, &doc, 161.0, 10061.0, true);
        assert_eq!(sc.focus.as_deref(), Some("h1"), "the focus left with the row: {:?}", sc.order);
    }

    // ------------------------------------------------------------ stale_after: the look

    /// The plan's board: written at 10:00 and drawn at 10:07. In `tables`, a fresh spinner, a
    /// pass checked 47 minutes ago and stale after 30, and a failure 12 minutes old and stale
    /// after 5; `gallery` is a section whose own clock went stale 3 hours ago.
    /// Row `y` of `g` as `vellum::mute::region` mutes it on the pane's ground, from column `x0`
    /// on: what a muted twin of the row must be.
    fn muted_row(g: &Grid, y: u16, x0: u16) -> Vec<Style> {
        let mut row = Grid::new(g.w, 1);
        row.blit(g, y, 1, 0, 0, row.area());
        vellum::mute::region(&mut row, Rect::new(x0, 0, g.w, 1), EVERFOREST.bg0, vellum::mute::Mute::DONE);
        row.cells.iter().map(|c| c.style).collect()
    }

    fn styles(g: &Grid, y: usize) -> Vec<Style> {
        (0..g.w).map(|x| g.get(x, y as u16).unwrap().style).collect()
    }

    /// The rows of `t` whose text is `l`.
    fn rows_like(t: &str, l: &str) -> Vec<usize> {
        t.lines().enumerate().filter(|(_, x)| *x == l).map(|(y, _)| y).collect()
    }

    /// A muted row is its unmuted twin with every colour muted by the one vellum pass: the
    /// same glyphs, its hues kept quieter, the pane's ground untouched. Blocks of every family
    /// are muted alike, since the pass works on the cells drawn.
    #[test]
    fn a_muted_block_is_its_twin_through_the_mute_pass() {
        let twin = |muted: bool| {
            vec![
                json!({"type": "row", "id": format!("r{}", muted as u8), "glyph": "fail", "text": "Ship the parser", "tag": "infra", "aside": "2h", "muted": muted}),
                json!({"type": "todo", "id": format!("t{}", muted as u8), "text": "Write the **spec**", "status": "done", "note": "3 runs", "muted": muted}),
                json!({"type": "status", "id": format!("s{}", muted as u8), "text": "nightly", "state": "fail", "result": "3 of 5", "muted": muted}),
                json!({"type": "text", "id": format!("x{}", muted as u8), "text": "see `retry::backoff` and [the log](https://example.com)", "muted": muted}),
            ]
        };
        let blocks: Vec<serde_json::Value> = twin(false).into_iter().chain(twin(true)).collect();
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": blocks})).unwrap();
        let mut sc = Scene::new(&Config::default());
        let f = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 60, false, "off");
        let t = f.grid.to_text();
        for what in ["Ship the parser", "Write the spec", "nightly", "see retry::backoff"] {
            let ys: Vec<usize> = t.lines().enumerate().filter(|(_, l)| l.contains(what)).map(|(y, _)| y).collect();
            assert_eq!(ys.len(), 2, "{what}: two twins in\n{t}");
            let (normal, muted) = (ys[0], ys[1]);
            let want = muted_row(&f.grid, normal as u16, 0);
            assert_eq!(styles(&f.grid, muted), want, "{what}: the muted twin is the pass over the normal one\n{t}");
            assert_ne!(styles(&f.grid, muted), styles(&f.grid, normal), "{what}: and it differs");
        }
    }

    /// Inside a muted section everything is muted: its header, its rows, and a row that says
    /// `muted: false` (muted is the OR down the tree). A sibling section is not.
    #[test]
    fn a_muted_section_mutes_its_header_and_every_row_inside() {
        let sec = |id: &str, muted: bool| {
            json!({"type": "section", "id": id, "title": "Steps", "muted": muted, "children": [
                {"type": "todo", "id": format!("{id}-1"), "text": "Reproduce", "status": "done"},
                {"type": "todo", "id": format!("{id}-2"), "text": "Fix it", "status": "blocked", "muted": false}]})
        };
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [sec("a", false), sec("b", true)]})).unwrap();
        let mut sc = Scene::new(&Config::default());
        let f = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 60, false, "off");
        let t = f.grid.to_text();
        for what in ["Steps", "Reproduce", "Fix it"] {
            let ys = rows_like(&t, &row_of(&t, what).1);
            assert_eq!(ys.len(), 2, "{what}:\n{t}");
            assert_eq!(styles(&f.grid, ys[1]), muted_row(&f.grid, ys[0] as u16, 0), "{what}\n{t}");
        }
        assert_eq!(crate::doc::muted(&doc), ["b", "b-1", "b-2"].iter().map(|s| s.to_string()).collect());
    }

    /// A muted card is muted to its border: every row of a muted bordered section (its top
    /// border with the title, its sides beside each row, its bottom border) and of a muted
    /// question card (its bar is its border) is its unmuted twin's row through the mute pass,
    /// once, and its border cells differ from the twin's. Folded too: the one rule.
    #[test]
    fn a_muted_card_mutes_its_border_once() {
        let card = |id: &str, muted: bool| {
            json!({"type": "section", "id": id, "title": "Incident", "variant": "card", "muted": muted, "children": [
                {"type": "row", "id": format!("{id}-1"), "glyph": "fail", "text": "checkout 502s", "aside": "09:52"},
                {"type": "row", "id": format!("{id}-2"), "glyph": "done", "text": "rolled back", "aside": "09:58"}]})
        };
        let ask = |id: &str, muted: bool| json!({"type": "question", "id": id, "text": "Ship today?", "options": ["Ship", "Wait"], "muted": muted});
        let cases: [(&str, Vec<serde_json::Value>, bool); 3] = [
            ("open card", vec![card("a", false), card("b", true)], false),
            ("folded card", vec![card("a", false), card("b", true)], true),
            ("question", vec![ask("qa", false), ask("qb", true)], false),
        ];
        for (what, blocks, folded) in cases {
            let doc: Doc = serde_json::from_value(json!({"id": "x", "rev": 1, "blocks": blocks})).unwrap();
            let mut view = View::default();
            if folded {
                view.folds.insert("a".into(), true);
                view.folds.insert("b".into(), true);
            }
            let mut sc = Scene::new(&Config::default());
            let f = stale_frame(&mut sc, &doc, &view, 0.0, ten_07(), 60, false, "off");
            let t = f.grid.to_text();
            let lines: Vec<&str> = t.lines().collect();
            // each twin's first row holds its title; a card's edge is its border (a folded
            // one's rule), a question's is its bar
            let tops: Vec<usize> = (0..lines.len()).filter(|y| lines[*y].contains("Incident") || lines[*y].contains("Ship today?")).collect();
            assert_eq!(tops.len(), 2, "{what}: two cards in\n{t}");
            let off = tops[1] - tops[0];
            for y in (tops[0]..tops[1]).filter(|y| !lines[*y].trim().is_empty()) {
                let my = (y + off) as u16;
                // (a question shows its id, `qa` beside `qb`: the same width)
                assert_eq!(lines[y].replace("qa", "qb"), lines[my as usize], "{what}: the twins' rows match\n{t}");
                assert_eq!(styles(&f.grid, my as usize), muted_row(&f.grid, y as u16, 0), "{what}: row {y} muted once\n{t}");
                let edge = lines[y].chars().position(|c| "╭│╰─▌".contains(c)).unwrap_or_else(|| panic!("{what}: no border on row {y}\n{t}"));
                let x = width(&lines[y].chars().take(edge).collect::<String>()) as u16;
                let (n, m) = (f.grid.get(x, y as u16).unwrap().style.fg, f.grid.get(x, my).unwrap().style.fg);
                assert_ne!(n, m, "{what}: the border on row {y} is quieter\n{t}");
            }
        }
    }

    /// A block both stale and muted draws as stale: every ink grey.
    #[test]
    fn a_stale_muted_block_draws_as_stale() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "row", "id": "r", "glyph": "fail", "text": "old and done", "as_of": "2026-12-01T09:00:00Z", "stale_after": "5m", "muted": true}]}))
        .unwrap();
        let mut sc = Scene::new(&Config::default());
        let f = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 50, false, "off");
        let (y, l) = row_of(&f.grid.to_text(), "old and done");
        let x = width(&l[..l.find(icon::BLOCKED).unwrap()]) as u16;
        assert_eq!(f.grid.get(x, y as u16).unwrap().style.fg, Some(EVERFOREST.grey1), "{l}");
    }

    /// A muted spinner is still and asks for no frames: done work does not move.
    #[test]
    fn a_muted_spinner_does_not_ask_for_frames() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-01T00:00:00Z", "blocks": [
            {"type": "row", "id": "r", "glyph": "spin", "text": "finished, kept for the record", "muted": true}]}))
        .unwrap();
        let mut sc = Scene::new(&Config::default());
        let view = View::default();
        let a = stale_frame(&mut sc, &doc, &view, 1.0, ten_07(), 60, false, "on");
        let b = stale_frame(&mut sc, &doc, &view, 1.35, ten_07() + 0.35, 60, false, "on");
        assert_eq!(a.grid.to_text(), b.grid.to_text(), "the glyph does not turn");
        let ms = b.wake.timeout_ms(1.35);
        assert!(!(0..1000).contains(&ms), "woke in {ms} ms");
    }

    /// The focus over a muted row is drawn at full strength: the bar in full purple and the
    /// tint on every cell of the row's ground, a muted table row's stripe included. The row's
    /// own inks stay muted: it is still done.
    #[test]
    fn the_focus_over_a_muted_row_is_full_strength() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "row", "id": "r", "glyph": "done", "text": "Shipped", "muted": true},
            {"type": "table", "id": "tb", "columns": [{"key": "job", "title": "Job"}, {"key": "state", "title": "State", "kind": "pill"}], "children": [
                {"type": "tr", "id": "j-1", "cells": {"job": "nightly", "state": "running"}},
                {"type": "tr", "id": "j-2", "cells": {"job": "bench", "state": "passed"}, "muted": true}]}]}))
        .unwrap();
        for (id, what) in [("r", "Shipped"), ("j-2", "bench")] {
            let mut sc = Scene::new(&Config::default());
            sc.focus = Some(id.into());
            let f = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 50, true, "off");
            let t = f.grid.to_text();
            let (y, l) = row_of(&t, what);
            let bar =
                (0..f.grid.w).find(|x| f.grid.get(*x, y as u16).unwrap().sym.as_str(&mut [0; 4]) == "▌").unwrap_or_else(|| panic!("no bar: {l}"));
            assert_eq!(f.grid.get(bar, y as u16).unwrap().style.fg, Some(EVERFOREST.purple), "{id}: the bar is full purple");
            let x = width(&l[..l.find(what).unwrap()]) as u16;
            let c = f.grid.get(x, y as u16).unwrap();
            let ground = if id == "j-2" { crate::theme::current().select_ground } else { EVERFOREST.bg1 };
            assert_eq!(c.style.bg, Some(ground), "{id}: the text sits on the focus tint: {l}");
            assert_ne!(c.style.fg, Some(EVERFOREST.fg), "{id}: its ink stays muted");
        }
    }

    /// A muted plot's picture recedes too: its pixels pass through the same blend, once (the
    /// muted picture is kept while the plot's is).
    #[test]
    fn a_muted_plot_mutes_its_picture() {
        use vellum::plot::{CellPx, Marks};
        let cfg = Config::default();
        let (state, view) = (State::default(), View::default());
        let pictures = |muted: bool, sc: &mut Scene| {
            let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
                {"type": "plot", "id": "p", "height": 6, "muted": muted, "series": [{"label": "rps", "values": [1, 4, 2, 8, 5, 9, 3]}]}]}))
            .unwrap();
            let f = sc.frame(&Input {
                doc: &doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 0.0,
                wall: 0.0,
                cfg: &cfg,
                kitty: true,
                cell: (10, 27),
                focused_pane: false,
                mouse: false,
                project: "p",
                w: 60,
                h: 16,
                activity: &[],
            });
            f.pictures[0].picture.image.clone()
        };
        let (mut a, mut b) = (Scene::new(&cfg), Scene::new(&cfg));
        a.plots = Marks::Pixels(CellPx { w: 10, h: 27 });
        b.plots = Marks::Pixels(CellPx { w: 10, h: 27 });
        let normal = pictures(false, &mut a);
        let muted = pictures(true, &mut b);
        assert_eq!(muted.rgba, vellum::mute::image(&normal, EVERFOREST.bg0, vellum::mute::Mute::DONE).rgba);
        assert_ne!(muted.rgba, normal.rgba);
        assert!(std::rc::Rc::ptr_eq(&muted, &pictures(true, &mut b)), "kept, not muted again each frame");
    }

    fn stale_board() -> Doc {
        serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-01T00:00:00Z", "blocks": [
            {"type": "section", "id": "tables", "title": "tables", "children": [
                {"type": "row", "id": "t-now", "glyph": "spin", "text": "Rewriting the width solver", "as_of": "2026-12-01T10:00:00Z", "stale_after": "10m"},
                {"type": "status", "id": "t-ci", "text": "specs", "state": "pass", "result": "5 of 5", "as_of": "2026-12-01T09:20:00Z", "stale_after": "30m"},
                {"type": "row", "id": "t-old", "glyph": "fail", "text": "tools/check --shots failed on a 1 px row", "aside": "exit 3",
                 "detail": "the run's last lines", "as_of": "2026-12-01T09:55:00Z", "stale_after": "5m", "expires_after": "30m"}]},
            {"type": "section", "id": "gallery", "title": "gallery", "as_of": "2026-12-01T07:02:00Z", "stale_after": "1h", "children": [
                {"type": "row", "id": "g-1", "text": "shots of the dead agent"}]}]}))
        .unwrap()
    }

    fn ten_07() -> f64 {
        parse_rfc3339("2026-12-01T10:07:00Z").unwrap()
    }

    #[allow(clippy::too_many_arguments)] // a test's knobs, each one varied by some test below
    fn stale_frame(sc: &mut Scene, doc: &Doc, view: &View, now: f64, wall: f64, w: u16, focused_pane: bool, motion: &str) -> Frame {
        let cfg = Config { motion: motion.into(), ..Config::default() };
        let state = State::default();
        sc.frame(&Input {
            doc,
            state: &state,
            view,
            delivered: 0,
            unread: 0,
            now,
            wall,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane,
            mouse: true,
            project: "p",
            w,
            h: 30,
            activity: &[],
        })
    }

    /// A stale decision's mark (who decided) leaves a blank before its age note, as every other
    /// stale row does. The mark is a Nerd Font icon, which Ghostty draws two cells wide when a
    /// blank follows it, so the blank before the note is the second one after the mark. (The
    /// gallery's stale-cut board, 2026-12-18: the robot touched `◷ 1h` at 104 and at 46.)
    #[test]
    fn a_stale_decisions_mark_leaves_a_blank_before_its_age() {
        let mut board: serde_json::Value = serde_json::from_str(include_str!("../../../tests/shot/boards/stale-cut.json")).unwrap();
        board["id"] = json!("stale-cut");
        board["rev"] = json!(1);
        let doc: Doc = serde_json::from_value(board).unwrap();
        for w in [104, 46] {
            let mut sc = Scene::new(&Config::default());
            let f = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), w, false, "off");
            let y = screen_y(&sc, "d1");
            let note = col_of(&f.grid, y, "◷ 1h").unwrap_or_else(|| panic!("the note at {w}:\n{}", f.grid.to_text()));
            let mark = col_of(&f.grid, y, icon::ROBOT).expect("the mark");
            assert_eq!(
                (mark + 3, sym_at(&f.grid, mark + 1, y), sym_at(&f.grid, mark + 2, y)),
                (note, " ".into(), " ".into()),
                "pane {w}:\n{}",
                f.grid.to_text()
            );
        }
    }

    fn row_of(t: &str, what: &str) -> (usize, String) {
        t.lines().enumerate().find(|(_, l)| l.contains(what)).map(|(y, l)| (y, l.to_string())).unwrap_or_else(|| panic!("{what:?} not in:\n{t}"))
    }

    /// A stale block is grey, glyphs included, on one line, with its age at the right end of
    /// its row: `◷ 47m` in the five cells before the row's last, the block drawn that much
    /// narrower so the note covers nothing (a row keeps its own right margin before it). A
    /// fresh sibling keeps its colours. At 44 columns, as the plan drew it with the real glyphs
    /// and a section's indent.
    #[test]
    fn a_stale_block_is_grey_one_line_and_says_its_age() {
        let doc = stale_board();
        let mut sc = Scene::new(&Config::default());
        let f = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 44, false, "off");
        let t = f.grid.to_text();
        let (y_ci, ci) = row_of(&t, "specs");
        assert_eq!(ci, format!("    {}  specs         5 of 5          ◷ 47m", icon::DONE), "{t}");
        let (y_old, old) = row_of(&t, "tools/check");
        assert_eq!(old, format!("    {}  tools/check --shots… exit 3   ◷ 12m", icon::BLOCKED), "{t}");
        assert!(!t.contains("the run's last lines"), "one line: its detail is not drawn:\n{t}");
        let g = &f.grid;
        for y in [y_ci, y_old] {
            for x in 0..44u16 {
                let c = g.get(x, y as u16).unwrap();
                assert_eq!(c.style.bg, Some(EVERFOREST.bg0), "({x},{y}) keeps the pane's ground");
                if c.sym.as_str(&mut [0; 4]) != " " {
                    assert_eq!(c.style.fg, Some(EVERFOREST.grey1), "({x},{y}) {:?} is not grey", c.sym.as_str(&mut [0; 4]));
                }
            }
            // the note: italic, from column 37 (item grid 36) to 41
            assert_eq!(g.get(37, y as u16).unwrap().sym.as_str(&mut [0; 4]), "◷");
            assert!(g.get(37, y as u16).unwrap().style.italic);
            assert_eq!(g.get(36, y as u16).unwrap().sym.as_str(&mut [0; 4]), " ", "the block's own content ends by column 35");
        }
        // the fresh row keeps its colours and its text in full
        let (y_now, now_row) = row_of(&t, "Rewriting");
        assert!(now_row.contains("Rewriting the width solver") && !now_row.contains('◷'), "{now_row}");
        assert_ne!(g.get(2, y_now as u16).unwrap().style.fg, Some(EVERFOREST.grey1), "the spinner keeps its colour");
        assert_ne!(g.get(5, y_now as u16).unwrap().style.fg, Some(EVERFOREST.grey1), "and its text");
    }

    /// The last kept cell of a stale row's own text before its age note, or a panic naming the row.
    fn last_before_note(row: &str) -> char {
        let at = row.find('◷').unwrap_or_else(|| panic!("no age note in {row:?}"));
        row[..at].trim_end().chars().last().unwrap_or(' ')
    }

    /// A stale block cut to one line says so: its one row ends in `…` before the age note, so
    /// a cut step reads apart from a short one. The same step fresh still wraps with its note.
    #[test]
    fn a_stale_wrapped_row_cut_to_one_line_ends_in_an_ellipsis() {
        let text = "Stale todo that is quite long and wraps onto a second line surely";
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-01T00:00:00Z", "blocks": [
            {"type": "todo", "id": "b", "text": text, "note": "note here", "as_of": "2026-12-01T09:00:00Z", "stale_after": "5m"},
            {"type": "decided", "id": "d", "text": "We decided a long thing that needs more than one line here", "as_of": "2026-12-01T09:00:00Z", "stale_after": "5m"},
            {"type": "todo", "id": "f", "text": text, "note": "note here"}]}))
        .unwrap();
        let mut sc = Scene::new(&Config::default());
        let f = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 44, false, "off");
        let t = f.grid.to_text();
        // the step's text ends in `…` right before the note; the decision's before its own mark
        // (who decided), which keeps its place at the right
        assert_eq!(last_before_note(&row_of(&t, "b Stale todo").1), '…', "the cut step ends in …:\n{t}");
        assert!(row_of(&t, "d We decided").1.contains("thing… "), "the cut decision's text ends in …:\n{t}");
        for what in ["b Stale todo", "d We decided"] {
            let (y, _) = row_of(&t, what);
            let next = t.lines().nth(y + 1).unwrap_or("");
            assert!(!next.contains("surely") && !next.contains("line here"), "{what}: one row only:\n{t}");
        }
        // the fresh step draws as before: wrapped, its note kept
        let (y, _) = row_of(&t, "f Stale todo");
        let rest: String = t.lines().skip(y).take(3).collect::<Vec<_>>().join("\n");
        assert!(rest.contains("surely") && rest.contains("note here") && !rest.contains('…'), "{t}");
    }

    fn wide_frame(board: serde_json::Value, w: u16, view: &View) -> (Scene, String) {
        let mut b = json!({"id": "a", "rev": 1, "updated": "2026-12-01T10:00:00Z"});
        for (k, v) in board.as_object().unwrap() {
            b[k] = v.clone();
        }
        let doc: Doc = serde_json::from_value(b).unwrap();
        let mut sc = Scene::new(&Config::default());
        let t = stale_frame(&mut sc, &doc, view, 0.0, ten_07(), w, true, "off").grid.to_text();
        (sc, t)
    }

    /// The board a session keeps, in the pane it is read in (200 columns and more): the words
    /// left in a readable measure, the work beside them from the same row, a line of code whole.
    #[test]
    fn a_wide_pane_puts_the_plan_beside_the_changes() {
        let long = format!("    let total = {};", ["compute(first, second)"; 4].join(" + "));
        let board = json!({"title": "t", "blocks": [
            {"type": "section", "id": "now", "title": "Now", "children": [
                {"type": "todo", "id": "t1", "text": "Reproduce it", "status": "doing"},
                {"type": "claim", "id": "A1", "text": "Only one caller"}]},
            {"type": "section", "id": "chg", "title": "Changes", "children": [
                {"type": "diff", "id": "D1", "path": "src/a.rs", "adds": 1, "dels": 0, "text": format!("@@ -1,1 +1,2 @@\n fn f() {{\n+{long}")}]},
            {"type": "section", "id": "next", "title": "Next", "children": [{"type": "todo", "id": "t2", "text": "Ship it"}]}]});
        for w in [200, 220, 240] {
            let (sc, t) = wide_frame(board.clone(), w, &View::default());
            let (words, work) = (sc.tracks["t1"], sc.tracks["D1"]);
            assert!(words.1 <= RAIL.1 && work.0 > words.1 && work.1 == w - 2, "{w}: {words:?} {work:?}\n{t}");
            assert_eq!(sc.tracks["t2"], words, "{w}: what is next stands under what is now\n{t}");
            assert_eq!(sc.item_pos["now"].0, sc.item_pos["chg"].0, "{w}: level\n{t}");
            assert!(t.contains(long.trim()), "{w}: a line of code is whole\n{t}");
            let order: Vec<&str> = sc.focusable.iter().map(String::as_str).collect();
            assert_eq!(order, ["now", "t1", "A1", "next", "t2", "chg", "D1"], "down one column, then the other");
        }
        // under SPREAD_MIN, one column
        assert!(wide_frame(board, 120, &View::default()).0.tracks.is_empty());
    }

    /// A line of code longer than the work's column takes cells from the words; a board of words alone parts between its sections; prose over a change is
    /// its introduction and stands above it.
    #[test]
    fn how_a_wide_board_parts() {
        let of = |blocks: serde_json::Value, iw: u16| {
            Spread::of(&serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": blocks})).unwrap(), iw).map(|s| {
                let mut at: Vec<(String, usize)> = s.side.into_iter().collect();
                at.sort();
                (s.split, at.into_iter().map(|x| x.1).collect::<Vec<_>>())
            })
        };
        let code = |n: usize| json!({"type": "code", "id": "z", "text": "x".repeat(n)});
        let todo = |id: &str| json!({"type": "todo", "id": id, "text": "a step"});
        let section = |id: &str, n: usize| json!({"type": "section", "id": id, "title": id, "children": (0..n).map(|i| todo(&format!("{id}{i}"))).collect::<Vec<_>>()});
        assert_eq!(of(json!([todo("a"), code(80)]), 218), Some(((72, 142), vec![0, 1])));
        assert_eq!(of(json!([todo("a"), code(150)]), 218), Some(((59, 155), vec![0, 1])));
        // (past that it stands under both, across the pane)
        assert_eq!(of(json!([section("a", 1), section("b", 1), code(170)]), 218), Some(((107, 107), vec![0, 1, 2])));
        assert_eq!(of(json!([section("a", 6), section("b", 2), section("c", 2)]), 218), Some(((107, 107), vec![0, 1, 1])));
        assert_eq!(of(json!([section("a", 6)]), 218).map(|x| x.0 .0), Some(ALONE_W));
        assert_eq!(of(json!([{"type": "text", "id": "a", "text": "why"}, code(80)]), 218), None);
        assert_eq!(of(json!([code(80)]), 218), None);
        assert_eq!(of(json!([{"type": "columns", "id": "c", "children": [todo("a"), todo("b")]}, code(80)]), 218), None);
    }

    /// A trail in a wide pane: a stop's code starts on the row of its title, right of its words,
    /// and the trail's line runs on beside the longer of the two.
    #[test]
    fn a_stops_code_stands_beside_its_words() {
        let board: serde_json::Value = serde_json::from_str(include_str!("../../../tests/shot/boards/trail-parts.json")).unwrap();
        let (_, t) = wide_frame(board.clone(), 220, &View::default());
        let row = t.lines().find(|l| l.contains("stays up to look")).unwrap_or_else(|| panic!("{t}"));
        assert!(row.contains("if handler ||"), "{t}");
        let (_, t) = wide_frame(board, 120, &View::default());
        let row = t.lines().find(|l| l.contains("stays up to look")).unwrap();
        assert!(!row.contains("if handler"), "no room beside: under\n{t}");
    }

    /// Every fixture board draws at every width a pane may have, the focus on each of its blocks
    /// at the widths he uses.
    #[test]
    fn every_board_draws_at_every_width() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/shot/boards");
        for f in std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()).filter(|f| f.extension().is_some_and(|e| e == "json")) {
            let mut board: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
            board["id"] = json!("a");
            board["rev"] = json!(1);
            let Ok(doc) = serde_json::from_value::<Doc>(board) else { continue };
            for w in (20..=300u16).step_by(7).chain([200, 220, 240]) {
                let mut sc = Scene::new(&Config::default());
                stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), w, true, "off");
                for id in if w >= 200 { sc.focusable.clone() } else { vec![] } {
                    sc.focus = Some(id);
                    stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), w, true, "off");
                }
                for (id, &(from, to)) in &sc.tracks {
                    assert!(from < to && to <= sc.list_w - 2, "{f:?} {id} at {w}: {from}..{to}");
                }
            }
        }
    }

    /// A stale table row's age sits two cells after the table's drawn width, beside the row it
    /// dates, not at the pane's right edge a screen away from a narrow table. A row of words has it
    /// at the end of its measure. (Review 2026-12-18, finding 7: at 104 columns a 28-cell table's
    /// `◷ 57m` ended at column 102.)
    #[test]
    fn a_stale_table_rows_age_sits_just_after_the_table() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-01T00:00:00Z", "blocks": [
            {"type": "table", "id": "jobs", "columns": [{"key": "job", "title": "Job"}, {"key": "took", "title": "Took", "align": "right"}], "children": [
                {"type": "tr", "id": "j1", "cells": {"job": "nightly shots", "took": "4m"}, "as_of": "2026-12-01T10:05:00Z", "stale_after": "15m"},
                {"type": "tr", "id": "j2", "cells": {"job": "bench", "took": "12m"}, "as_of": "2026-12-01T09:10:00Z", "stale_after": "20m"}]},
            {"type": "row", "id": "r", "text": "a stale row", "as_of": "2026-12-01T09:10:00Z", "stale_after": "20m"}]}))
        .unwrap();
        let t = stale_frame(&mut Scene::new(&Config::default()), &doc, &View::default(), 0.0, ten_07(), 104, false, "off").grid.to_text();
        let (_, fresh) = row_of(&t, "nightly shots");
        let table_end = width(fresh.trim_end());
        let (_, bench) = row_of(&t, "bench");
        let at = width(&bench[..bench.find('◷').unwrap()]);
        assert_eq!(at, table_end + 2, "two cells after the table's last column:\n{t}");
        let (_, row) = row_of(&t, "a stale row");
        assert!(row.trim_end().ends_with("◷ 57m") && width(row.trim_end()) >= 96, "a row's age ends the row:\n{t}");
    }

    /// A stale paragraph, bullet or claim is cut to one line as a stale row is: its text ends in
    /// `…` before the age note and nothing of it draws on the next row. (Review 2026-12-18,
    /// finding 11: they kept their full height, four rows for a paragraph.)
    #[test]
    fn a_stale_text_bullet_or_claim_is_one_line_ending_in_an_ellipsis() {
        let long = "words that run on well past the width of one row so the block wraps tail";
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-01T00:00:00Z", "blocks": [
            {"type": "text", "id": "p", "text": format!("Paragraph {long}"), "as_of": "2026-12-01T09:00:00Z", "stale_after": "5m"},
            {"type": "bullet", "id": "u", "text": format!("Bullet {long}"), "as_of": "2026-12-01T09:00:00Z", "stale_after": "5m"},
            {"type": "claim", "id": "c", "text": format!("Claim {long}"), "as_of": "2026-12-01T09:00:00Z", "stale_after": "5m"},
            {"type": "text", "id": "f", "text": "the end"}]}))
        .unwrap();
        let mut sc = Scene::new(&Config::default());
        let t = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 44, false, "off").grid.to_text();
        for what in ["Paragraph", "Bullet", "Claim"] {
            let (y, row) = row_of(&t, what);
            assert_eq!(last_before_note(&row), '…', "{what}: one row ending in …:\n{t}");
            let next = t.lines().nth(y + 1).unwrap_or("");
            assert!(!next.contains("tail") && !next.contains("row so"), "{what}: one row only:\n{t}");
        }
        assert!(!t.contains("tail"), "{t}");
    }

    /// A stale spinner is still (motion off for it) and asks for no frames of its own: only its
    /// age's pace, a second at the least.
    #[test]
    fn a_stale_spinner_does_not_ask_for_frames() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-01T00:00:00Z", "blocks": [
            {"type": "row", "id": "r", "glyph": "spin", "text": "an agent that died", "as_of": "2026-12-01T10:00:00Z", "stale_after": "1m"}]}))
        .unwrap();
        let mut sc = Scene::new(&Config::default());
        let view = View::default();
        let a = stale_frame(&mut sc, &doc, &view, 1.0, ten_07(), 60, false, "on");
        let b = stale_frame(&mut sc, &doc, &view, 1.35, ten_07() + 0.35, 60, false, "on");
        assert_eq!(a.grid.to_text(), b.grid.to_text(), "the glyph does not turn");
        let ms = b.wake.timeout_ms(1.35);
        assert!(!(0..1000).contains(&ms), "woke in {ms} ms");
    }

    /// A fresh section counts its stale rows in its header, `◷ 2 stale` in grey before `+N
    /// expired`. Short of room, its own note is cut first, then `+N expired`; `◷ N stale` last.
    #[test]
    fn a_section_counts_its_stale_rows_before_its_expired() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-01T00:00:00Z", "blocks": [
            {"type": "section", "id": "hosts", "title": "Hosts east and west", "note": "four hosts", "as_of": "2026-12-01T09:00:00Z", "children": [
                {"type": "row", "id": "h1", "text": "db1 up", "stale_after": "5m"},
                {"type": "row", "id": "h2", "text": "db2 up", "stale_after": "5m"},
                {"type": "row", "id": "h3", "text": "web1 up", "as_of": "2026-12-01T10:06:00Z", "stale_after": "5m"},
                {"type": "row", "id": "h4", "text": "web2 gone", "expires": "2026-12-01T10:00:00Z"}]}]}))
        .unwrap();
        let mut sc = Scene::new(&Config::default());
        let f = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 62, false, "off");
        let t = f.grid.to_text();
        let (y, head) = row_of(&t, "Hosts");
        let (a, b, c) = (head.find("four"), head.find("◷ 2 stale"), head.find("+1 expired"));
        assert!(a.is_some() && a < b && b < c, "{head}");
        let x = width(&head[..b.unwrap()]) as u16;
        assert_eq!(f.grid.get(x, y as u16).unwrap().style.fg, Some(EVERFOREST.grey1), "{head}");
        // narrower: the note goes, then the expired count; the stale count stays
        let mut sc = Scene::new(&Config::default());
        let head = row_of(&stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 54, false, "off").grid.to_text(), "Hosts").1;
        assert!(!head.contains("four") && head.contains("◷ 2 stale") && head.contains("+1 expired"), "{head}");
        let mut sc = Scene::new(&Config::default());
        let head = row_of(&stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 44, false, "off").grid.to_text(), "Hosts").1;
        assert!(head.contains("◷ 2 stale") && !head.contains("expired") && !head.contains("four"), "{head}");
    }

    /// A section whose own clock went stale, or whose children all did, is folded by default to
    /// its header, grey, saying `◷ stale · <age>` (the youngest `as_of` inside). His own fold
    /// choice wins, and a fresh write opens it by default again. The fold the scene draws is
    /// the one `Scene::folded` says, which the fold key reads (app.rs `toggle_fold`).
    #[test]
    fn a_section_of_only_stale_rows_folds_until_he_opens_it() {
        let doc = stale_board();
        let mut sc = Scene::new(&Config::default());
        let t = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 44, false, "off").grid.to_text();
        assert!(!t.contains("dead agent"), "{t}");
        let head = row_of(&t, "gallery").1;
        assert!(head.ends_with("gallery                  ◷ stale · 3h"), "{head:?}");
        let g = doc.find("gallery").unwrap();
        assert!(sc.folded(&View::default(), &State::default(), g));
        // his choice wins
        let mut view = View::default();
        view.folds.insert("gallery".into(), false);
        let mut sc = Scene::new(&Config::default());
        let t = stale_frame(&mut sc, &doc, &view, 0.0, ten_07(), 44, false, "off").grid.to_text();
        assert!(t.contains("dead agent"), "{t}");
        // a fresh write: open by default
        let mut fresh = doc.clone();
        fresh.apply(&crate::doc::Op::Set { id: "gallery".into(), field: "as_of".into(), value: json!("2026-12-01T10:06:00Z") }).unwrap();
        let mut sc = Scene::new(&Config::default());
        let t = stale_frame(&mut sc, &fresh, &View::default(), 0.0, ten_07(), 44, false, "off").grid.to_text();
        assert!(t.contains("dead agent") && !row_of(&t, "gallery").1.contains("stale"), "{t}");
        // no clock of its own, every child stale: folded too, aged by its youngest child
        let all: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-01T00:00:00Z", "blocks": [
            {"type": "section", "id": "s", "title": "workers", "children": [
                {"type": "row", "id": "w1", "text": "worker one", "as_of": "2026-12-01T09:00:00Z", "stale_after": "5m"},
                {"type": "row", "id": "w2", "text": "worker two", "as_of": "2026-12-01T09:30:00Z", "stale_after": "5m"}]}]}))
        .unwrap();
        let mut sc = Scene::new(&Config::default());
        let t = stale_frame(&mut sc, &all, &View::default(), 0.0, ten_07(), 44, false, "off").grid.to_text();
        assert!(!t.contains("worker one") && row_of(&t, "workers").1.contains("◷ stale · 37m"), "{t}");
    }

    /// An overdue owner's note sits on its section's header line, as a stale block's own age
    /// does, and not on the blank line the section keeps above it. Ran before the fix, a row
    /// then an owner's section at 60 columns: the reason sat alone on the gap row, under the
    /// row before, which read as that row's.
    #[test]
    fn an_overdue_owners_note_sits_on_its_sections_header() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-01T00:00:00Z", "blocks": [
            {"type": "row", "id": "r", "text": "checked by hand"},
            {"type": "section", "id": "f", "title": "feed", "children": [
                {"type": "row", "id": "f-1", "text": "feed row"}]}]}))
        .unwrap();
        let mut sc = Scene::new(&Config::default());
        sc.stale = vec![("f".into(), "last updated 1h ago, expected every 10m".into())];
        let t = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 60, false, "off").grid.to_text();
        let (y, l) = row_of(&t, "◷ stale · last updated 1h ago");
        assert!(l.contains("feed"), "on the header's line, not line {y} alone:\n{t}");
        assert!(row_of(&t, "feed row").1.contains("◷ stale"), "{t}");
    }

    /// The pane wakes at the moment a block turns stale, as it does for the next expiry, and
    /// while a stale block is on screen at the pace its age changes.
    #[test]
    fn the_pane_wakes_when_a_block_turns_stale() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-01T00:00:00Z", "blocks": [
            {"type": "row", "id": "r", "text": "checked at ten", "as_of": "2026-12-01T10:00:00Z", "stale_after": "10m"}]}))
        .unwrap();
        let mut sc = Scene::new(&Config::default());
        let f = stale_frame(&mut sc, &doc, &View::default(), 100.0, ten_07(), 60, false, "off");
        let at = f.wake.at.expect("a wake");
        assert!(at > 100.0 + 179.0 && at <= 100.0 + 181.0, "woken at {at}");
        let f = stale_frame(&mut sc, &doc, &View::default(), 281.0, ten_07() + 181.0, 60, false, "off");
        assert!(f.grid.to_text().contains("◷ 10m"), "{}", f.grid.to_text());
        let at = f.wake.at.expect("a wake");
        assert!(at > 281.0 && at <= 281.0 + 30.0, "its age is looked at again: {at}");
    }

    /// With the focus a stale row draws in full, as any row does (its whole text, its detail),
    /// and stays grey.
    #[test]
    fn a_focused_stale_row_draws_in_full_and_stays_grey() {
        let doc = stale_board();
        let mut sc = Scene::new(&Config::default());
        sc.focus = Some("t-old".into());
        let f = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 44, true, "off");
        let t = f.grid.to_text();
        assert!(t.contains("1 px row") && t.contains("the run's last lines"), "{t}");
        let (y, _) = row_of(&t, "the run's last lines");
        let x = {
            let l = t.lines().nth(y).unwrap();
            width(&l[..l.find("the run").unwrap()]) as u16
        };
        assert_eq!(f.grid.get(x, y as u16).unwrap().style.fg, Some(EVERFOREST.grey1));
        let (y, l) = row_of(&t, "tools/check");
        assert!(l.contains("◷ 12m"), "{l}");
        let x = width(&l[..l.find(icon::BLOCKED).unwrap()]) as u16;
        assert_eq!(f.grid.get(x, y as u16).unwrap().style.fg, Some(EVERFOREST.grey1), "a stale failure is not red");
    }

    /// Going stale moves nothing up: a card under a table stands a row apart whether the last
    /// table row, the card or both are stale. A card folded only because it went stale keeps
    /// the gap it had open (a folded box otherwise sits tight; the review of the stale pictures
    /// found its top border flush under the `bench` row).
    #[test]
    fn a_stale_card_keeps_the_gap_above_it() {
        let board = |as_of: &str, card: &str| -> Doc {
            serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-01T00:00:00Z", "blocks": [
                {"type": "table", "id": "jobs", "columns": [{"key": "job", "title": "Job"}, {"key": "state", "title": "State", "kind": "pill"}],
                 "children": [
                    {"type": "tr", "id": "j-1", "cells": {"job": "nightly", "state": "running"}},
                    {"type": "tr", "id": "j-2", "cells": {"job": "bench", "state": "failed"}, "as_of": as_of, "stale_after": "20m"}]},
                {"type": "section", "id": "next", "title": "reviewer", "variant": "card", "as_of": card, "stale_after": "30m", "children": [
                    {"type": "row", "id": "r-1", "text": "waiting"}]},
                {"type": "row", "id": "after", "text": "the end"}]}))
            .unwrap()
        };
        let gap = |as_of: &str, card: &str| {
            let mut sc = Scene::new(&Config::default());
            let t = stale_frame(&mut sc, &board(as_of, card), &View::default(), 0.0, ten_07(), 60, false, "off").grid.to_text();
            (row_of(&t, "reviewer").0 - row_of(&t, "bench").0, t)
        };
        let (new, old) = ("2026-12-01T10:05:00Z", "2026-12-01T08:40:00Z");
        let (fresh, tf) = gap(new, new);
        for (row, card) in [(old, new), (new, old), (old, old)] {
            let (stale, ts) = gap(row, card);
            assert!(ts.contains('◷'), "{ts}");
            assert_eq!(stale, fresh, "row {row}, card {card}; fresh:\n{tf}\nstale:\n{ts}");
        }
    }

    /// A stale pill is one quiet grey shape: its caps take the same ground as its middle, and
    /// that ground keeps no hue of the colour it had (a stale failure does not alarm).
    #[test]
    fn a_stale_pill_is_one_neutral_shape() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-01T00:00:00Z", "blocks": [
            {"type": "table", "id": "jobs", "columns": [{"key": "job", "title": "Job"}, {"key": "state", "title": "State", "kind": "pill"}],
             "children": [
                {"type": "tr", "id": "j-2", "cells": {"job": "bench", "state": "failed"}, "as_of": "2026-12-01T09:10:00Z", "stale_after": "20m"}]}]}))
        .unwrap();
        let mut sc = Scene::new(&Config::default());
        let f = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 60, false, "off");
        let t = f.grid.to_text();
        let (y, l) = row_of(&t, "bench");
        let x0 = width(&l[..l.find(vellum::parts::CAP_L).expect("a pill")]) as u16;
        let x1 = width(&l[..l.find(vellum::parts::CAP_R).unwrap()]) as u16;
        let g = &f.grid;
        let mid = g.get(x0 + 1, y as u16).unwrap().style.bg.expect("a pill ground");
        assert_eq!(g.get(x0, y as u16).unwrap().style.fg, Some(mid), "left cap: {l}");
        assert_eq!(g.get(x1, y as u16).unwrap().style.fg, Some(mid), "right cap: {l}");
        let (ground, lab) = (EVERFOREST.bg0.to_oklab(), mid.to_oklab());
        let chroma = |a: f32, b: f32| (a * a + b * b).sqrt();
        assert!(chroma(lab.a - ground.a, lab.b - ground.b) < 0.01, "{mid:?} keeps a hue the pane's ground has not");
        assert_ne!(mid, EVERFOREST.bg0, "the pill still shows");
    }

    /// A stale node is grey and says its age, and its counts still draw where a fresh node's
    /// do: the graph's columns are one answer for all its rows, so the node gives up no cells at
    /// its right end. Its age leads its note column instead (`◷ 47m · its note`), cut with the
    /// note. A node inherits `as_of` and `stale_after` from its graph like any container's child.
    #[test]
    fn a_stale_node_is_grey_and_keeps_its_counts() {
        let board = |as_of: &str| -> Doc {
            serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-01T00:00:00Z", "blocks": [
                {"type": "graph", "id": "g", "as_of": as_of, "stale_after": "30m", "children": [
                    {"type": "node", "id": "n-a", "text": "alpha", "note": "the first part", "uses": ["n-b"]},
                    {"type": "node", "id": "n-b", "text": "beta", "note": "the second", "as_of": "2026-12-01T10:05:00Z"}]}]}))
            .unwrap()
        };
        let draw = |as_of: &str| {
            let mut sc = Scene::new(&Config::default());
            stale_frame(&mut sc, &board(as_of), &View::default(), 0.0, ten_07(), 60, false, "off")
        };
        let (fresh, stale) = (draw("2026-12-01T10:05:00Z"), draw("2026-12-01T09:20:00Z"));
        let (tf, ts) = (fresh.grid.to_text(), stale.grid.to_text());
        let (ya, a) = row_of(&ts, "alpha");
        assert!(a.contains("◷ 47m · the first") && a.contains("→1"), "{ts}");
        let col = |l: &str| width(&l[..l.find("→1").unwrap()]);
        assert_eq!(col(&a), col(&row_of(&tf, "alpha").1), "the counts stay put:\nfresh:\n{tf}\nstale:\n{ts}");
        assert!(!a.trim_end().ends_with("47m"), "no note at the row's right end: {a}");
        let x = width(&a[..a.find("alpha").unwrap()]) as u16;
        assert_eq!(stale.grid.get(x, ya as u16).unwrap().style.fg, Some(EVERFOREST.grey1), "{a}");
        // beta has its own fresh as_of: its colours and its note as they were
        let (yb, b) = row_of(&ts, "beta");
        assert!(b.contains("←1") && !b.contains('◷'), "{ts}");
        let x = width(&b[..b.find("beta").unwrap()]) as u16;
        assert_ne!(stale.grid.get(x, yb as u16).unwrap().style.fg, Some(EVERFOREST.grey1), "{b}");
        assert!(ts.lines().last().unwrap().contains("◷ 1 stale"), "{ts}");
    }

    /// The foot counts the stale blocks that are not containers: `◷ N stale`, absent at 0.
    #[test]
    fn the_foot_counts_stale_blocks() {
        let doc = stale_board();
        let mut sc = Scene::new(&Config::default());
        let t = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 80, false, "off").grid.to_text();
        assert!(t.lines().last().unwrap().contains("◷ 3 stale"), "t-ci, t-old and g-1:\n{t}");
        let mut sc = Scene::new(&Config::default());
        let t = stale_frame(&mut sc, &doc, &View::default(), 0.0, parse_rfc3339("2026-12-01T07:30:00Z").unwrap(), 80, false, "off").grid.to_text();
        assert!(!t.lines().last().unwrap().contains("stale"), "{t}");
    }

    /// A stored `as_of` the pane cannot read (a file edited by hand) is stale at once: unknown
    /// age is old age.
    #[test]
    fn an_unreadable_as_of_is_stale_at_once() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "updated": "2026-11-01T00:00:00Z", "blocks": [
            {"type": "row", "id": "r", "glyph": "done", "text": "edited by hand", "as_of": "yesterday", "stale_after": "1d"}]}))
        .unwrap();
        let mut sc = Scene::new(&Config::default());
        let f = stale_frame(&mut sc, &doc, &View::default(), 0.0, ten_07(), 60, false, "off");
        let t = f.grid.to_text();
        let (y, l) = row_of(&t, "edited by hand");
        assert!(l.trim_end().ends_with("◷ no as_of"), "{l}");
        assert_eq!(f.grid.get(2, y as u16).unwrap().style.fg, Some(EVERFOREST.grey1), "{l}");
    }

    fn frame_with(sc: &mut Scene, doc: &Doc, view: &View, now: f64) -> Frame {
        let cfg = Config::default();
        let state = State::default();
        let inp = Input {
            doc,
            state: &state,
            view,
            delivered: 0,
            unread: 0,
            now,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: true,
            project: "p",
            w: 60,
            h: 16,
            activity: &[],
        };
        sc.frame(&inp)
    }

    /// The reader's sort of a table (the view's, by table id) is the order its rows are drawn
    /// and walked in: numbers as numbers, a row with nothing in the cell last. The sorted
    /// column's title carries the arrow, stripes go by the place a row has on screen, and each
    /// title is the button that sorts by its column. The board is not touched: with no sort in
    /// the view the rows are as written, or as the board's own `sort` says. The sort outlives an
    /// update of the board that keeps the column, and lapses when the column goes.
    #[test]
    fn a_table_s_rows_are_drawn_in_the_reader_s_sort() {
        let table = |rev: u64, sort: Option<&str>, cols: serde_json::Value, extra: Option<serde_json::Value>| -> Doc {
            let mut rows = vec![
                json!({"type": "tr", "id": "p1", "cells": {"pr": "#1", "title": "beta", "n": 5}}),
                json!({"type": "tr", "id": "p2", "cells": {"pr": "#2", "title": "Alpha", "n": 120}}),
                json!({"type": "tr", "id": "p3", "cells": {"pr": "#3", "title": "gamma"}}),
                json!({"type": "tr", "id": "p4", "cells": {"pr": "#4", "title": "delta", "n": 40}}),
            ];
            rows.extend(extra);
            let mut t = json!({"type": "table", "id": "prs", "columns": cols, "children": rows});
            if let Some(s) = sort {
                t["sort"] = json!(s);
            }
            serde_json::from_value(json!({"id": "a", "rev": rev, "blocks": [t]})).unwrap()
        };
        let cols = json!([{"key": "pr", "title": "PR", "kind": "id"}, {"key": "title", "title": "Title"}, {"key": "n", "title": "N", "kind": "num"}]);
        let doc = table(1, None, cols.clone(), None);
        let rows = |sc: &Scene| sc.focusable.iter().filter(|f| f.starts_with('p')).cloned().collect::<Vec<_>>().join(" ");
        let mut sc = Scene::new(&Config::default());
        let mut view = View::default();
        let t = frame_with(&mut sc, &doc, &view, 0.0).grid.to_text();
        assert!(rows(&sc) == "p1 p2 p3 p4" && !t.contains('▲') && !t.contains('▼'), "as written: {t}");
        // largest first: 120, 40, 5, and the row with no number last
        view.sorts.insert("prs".into(), "n desc".into());
        let f = frame_with(&mut sc, &doc, &view, 1.0);
        let t = f.grid.to_text();
        assert_eq!(rows(&sc), "p2 p4 p1 p3", "{t}");
        assert!(t.contains("N ▼"), "{t}");
        let line = |id: &str| (sc.view_top as i32 + sc.item_pos[id].0 - sc.scroll) as u16;
        assert!(line("p2") < line("p4") && line("p4") < line("p1") && line("p1") < line("p3"));
        // the second and the fourth row on screen are the striped ones, whichever rows they are
        let th = crate::theme::current();
        let ground = |id: &str| f.grid.get(8, line(id)).unwrap().style.bg;
        let striped = |id: &str| ground(id) == Some(th.zebra_ground);
        assert_eq!([striped("p2"), striped("p4"), striped("p1"), striped("p3")], [false, true, false, true], "stripes by place");
        // a title is its column's button
        let hy = line("p2") - 2;
        let tx = t.lines().nth(hy as usize).unwrap().find("Title").unwrap() as u16;
        assert_eq!(sc.hit_at(tx, hy), Some("mg:sort/prs/title"));
        // text without case
        view.sorts.insert("prs".into(), "title".into());
        let t = frame_with(&mut sc, &doc, &view, 2.0).grid.to_text();
        assert!(rows(&sc) == "p2 p1 p4 p3" && t.contains("Title ▲"), "{t}");
        // an update that keeps the column keeps the sort, and the new row takes its place in it
        let doc2 = table(2, None, cols.clone(), Some(json!({"type": "tr", "id": "p5", "cells": {"pr": "#5", "title": "aardvark", "n": 1}})));
        sc.set_doc(&doc2, &State::default(), 3.0, Motion { on: false, slow: 1.0 });
        frame_with(&mut sc, &doc2, &view, 3.0);
        assert_eq!(rows(&sc), "p5 p2 p1 p4 p3");
        // the column is gone: the rows are as the board has them, and no title has an arrow
        let doc3 = table(3, None, json!([{"key": "pr", "title": "PR", "kind": "id"}, {"key": "n", "title": "N", "kind": "num"}]), None);
        sc.set_doc(&doc3, &State::default(), 4.0, Motion { on: false, slow: 1.0 });
        let t = frame_with(&mut sc, &doc3, &view, 4.0).grid.to_text();
        assert!(rows(&sc) == "p1 p2 p3 p4" && !t.contains('▲'), "{t}");
        // the board's own sort holds until the reader sorts, and his wins
        let own = table(1, Some("n"), cols.clone(), None);
        let mut sc = Scene::new(&Config::default());
        let t = frame_with(&mut sc, &own, &View::default(), 0.0).grid.to_text();
        assert!(rows(&sc) == "p1 p4 p2 p3" && t.contains("N ▲"), "{t}");
        frame_with(&mut sc, &own, &view, 1.0);
        assert_eq!(rows(&sc), "p2 p1 p4 p3");
    }

    /// A table with totals ends in a totals row: a thin rule, then each total in bold under its
    /// column, the sum lined up with the numbers it adds. A cell the board gives wins over a
    /// computed one. The row is not a row: no stripe where the next row's would be, no focus,
    /// no block under the pointer, and it stays last however the rows are sorted. A table with
    /// no rows has none.
    #[test]
    fn a_table_s_totals_row_sits_under_its_last_row_apart_from_the_body() {
        let table = |rows: usize| -> Doc {
            let all = [
                json!({"type": "tr", "id": "p1", "cells": {"title": "beta", "n": 5, "cost": "$1.50", "d": [10, 2]}}),
                json!({"type": "tr", "id": "p2", "cells": {"title": "Alpha", "n": 120, "cost": "$20.25", "d": [1, 0]}}),
                json!({"type": "tr", "id": "p3", "cells": {"title": "gamma", "cost": "$3.00", "d": [100, 40]}}),
            ];
            serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
                {"type": "table", "id": "prs", "totals": {"title": "**Total**"}, "columns": [
                    {"key": "title", "title": "Title", "total": "count"}, {"key": "n", "title": "N", "kind": "num", "total": "sum"},
                    {"key": "cost", "title": "Cost", "total": "avg"}, {"key": "d", "title": "+/-", "kind": "diff", "total": "sum"}],
                 "children": all[..rows].to_vec()},
                {"type": "text", "id": "after", "text": "after the table"}]}))
            .unwrap()
        };
        let doc = table(3);
        let mut sc = Scene::new(&Config::default());
        let f = frame_with(&mut sc, &doc, &View::default(), 0.0);
        let t = f.grid.to_text();
        let lines: Vec<&str> = t.lines().map(str::trim_end).collect();
        let y = (sc.view_top as i32 + sc.item_pos["~foot-prs"].0) as usize;
        assert_eq!(
            &lines[y - 5..y + 2],
            [
                "  Title   N   Cost      +/-",
                "  ─────────────────────────",
                "  beta    5  $1.50  +10  -2",
                "  Alpha 120 $20.25   +1  -0",
                "  gamma      $3.00 +100 -40",
                "  ─────────────────────────",
                "  Total 125  $8.25 +111 -42"
            ],
            "{t}"
        );
        assert!(
            lines[y].contains("────")
                && lines[y + 1].contains("Total")
                && lines[y + 1].contains("125")
                && lines[y + 1].contains("$8.25")
                && lines[y + 1].contains("+111")
                && lines[y + 1].contains("-42"),
            "{t}"
        );
        assert!(lines[y + 2].contains("after the table"), "{t}");
        // the sum ends where its column's numbers end
        let end = |row: &str, what: &str| row.find(what).map(|i| row[..i].chars().count() + what.chars().count());
        assert_eq!(end(lines[y + 1], "125"), end(lines[y - 2], "120"), "{t}");
        assert_eq!(end(lines[y + 1], "$8.25"), end(lines[y - 2], "$20.25"), "{t}");
        // bold, on the pane's ground though a fourth row would be striped; no focus, no block
        let x = lines[y + 1].find("Total").unwrap() as u16;
        let cell = f.grid.get(x, y as u16 + 1).unwrap();
        assert!(cell.style.bold && cell.style.bg != Some(crate::theme::current().zebra_ground), "{:?}", cell.style);
        assert!(!sc.focusable.iter().any(|i| i.contains("foot")) && sc.item_at(y as u16 + 1).is_none());
        // sorted: the totals are still the last row
        let mut view = View::default();
        view.sorts.insert("prs".into(), "n desc".into());
        frame_with(&mut sc, &doc, &view, 1.0);
        assert!(sc.item_pos["~foot-prs"].0 > ["p1", "p2", "p3"].iter().map(|r| sc.item_pos[*r].0).max().unwrap());
        // no rows: nothing to total
        let mut sc = Scene::new(&Config::default());
        let t = frame_with(&mut sc, &table(0), &View::default(), 0.0).grid.to_text();
        assert!(!sc.item_pos.contains_key("~foot-prs") && !t.contains("Total"), "{t}");
    }

    /// The totals of a table longer than the view stay on the view's last rows while its rows
    /// scroll, as the header stays on the first; the focus never hides under them; and at the
    /// table's end the totals are where they belong, under the last row.
    #[test]
    fn a_long_table_s_totals_stay_at_the_bottom_of_the_view() {
        let rows: Vec<serde_json::Value> =
            (0..30).map(|i| json!({"type": "tr", "id": format!("p{i}"), "cells": {"title": format!("row {i}"), "n": i}})).collect();
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "table", "id": "prs", "columns": [{"key": "title", "title": "Title", "total": "count"}, {"key": "n", "title": "N", "kind": "num", "total": "sum"}], "children": rows},
            {"type": "text", "id": "after", "text": "after the table"}]})).unwrap();
        let mut sc = Scene::new(&Config::default());
        let t = frame_with(&mut sc, &doc, &View::default(), 0.0).grid.to_text();
        let lines: Vec<String> = t.lines().map(|l| l.trim_end().to_string()).collect();
        let last = (sc.view_top + sc.view_h) as usize - 1;
        assert!(lines[last - 1].contains("────") && lines[last].contains("30") && lines[last].contains("435"), "{t}");
        assert!(lines[last - 2].contains("row ") && sc.item_at(last as u16).is_none(), "{t}");
        // the focus moves down onto the row the totals cover: it comes out above them
        let covered = sc
            .item_pos
            .iter()
            .filter(|(id, _)| id.starts_with('p'))
            .map(|(id, &(y, _))| (y, id.clone()))
            .filter(|(y, _)| sc.view_top as i32 + *y - sc.scroll >= last as i32 - 1)
            .min()
            .unwrap()
            .1;
        sc.focus = Some(covered.clone());
        sc.scroll_to_focus = true;
        let t = frame_with(&mut sc, &doc, &View::default(), 1.0).grid.to_text();
        let lines: Vec<String> = t.lines().map(|l| l.trim_end().to_string()).collect();
        let title = doc.find(&covered).unwrap().f["cells"]["title"].as_str().unwrap().to_string();
        assert!(lines[last - 2].contains(&title) && lines[last - 1].contains("────") && lines[last].contains("435"), "{covered}: {t}");
        // the table's end: header held at the top, totals in their own place, then what follows
        sc.focus = Some("p29".into());
        sc.scroll = sc.total_h;
        sc.anchor = None;
        let t = frame_with(&mut sc, &doc, &View::default(), 2.0).grid.to_text();
        let lines: Vec<String> = t.lines().map(|l| l.trim_end().to_string()).collect();
        assert!(
            lines[sc.view_top as usize].contains("Title")
                && lines[last].contains("after the table")
                && lines[last - 1].contains("435")
                && lines[last - 3].contains("row 29"),
            "{t}"
        );
    }

    /// Under cards the totals are a rule and one card of their own: each total where its
    /// column's cell is in the cards above, a number with its column's title.
    #[test]
    fn under_cards_the_totals_are_a_card_of_their_own() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "table", "id": "prs", "cards": true, "totals": {"title": "Total"}, "columns": [{"key": "title", "title": "Title"}, {"key": "n", "title": "Lines", "kind": "num", "total": "sum"}], "children": [
                {"type": "tr", "id": "p1", "cells": {"title": "beta", "n": 5}}, {"type": "tr", "id": "p2", "cells": {"title": "Alpha", "n": 120}}]}]})).unwrap();
        let mut sc = Scene::new(&Config::default());
        let f = frame_with(&mut sc, &doc, &View::default(), 0.0);
        let t = f.grid.to_text();
        let lines: Vec<&str> = t.lines().map(str::trim_end).collect();
        let y = (sc.view_top as i32 + sc.item_pos["~foot-prs"].0) as usize;
        assert!(lines[y - 1].contains("Alpha") && lines[y - 1].ends_with("120"), "{t}");
        assert!(lines[y].trim().chars().all(|c| c == '─') && lines[y].contains("────"), "{t}");
        assert!(lines[y + 1].contains("Total") && lines[y + 1].ends_with("125"), "{t}");
        assert_eq!(lines[y + 1].find("125").map(|i| i + 3), lines[y - 1].find("120").map(|i| i + 3), "the sum under the numbers: {t}");
    }

    /// The totals card leaves out a card line none of whose columns has a total: here the
    /// title's line and the short cells' line, so the note's total is the line under the rule.
    #[test]
    fn the_totals_card_has_no_blank_lines() {
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "table", "id": "prs", "cards": true, "totals": {"note": "all told"}, "columns": [{"key": "title", "title": "Title"}, {"key": "by", "title": "By", "kind": "who"}, {"key": "note", "title": "Note"}], "children": [
                {"type": "tr", "id": "p1", "cells": {"title": "beta", "by": "ada", "note": "a note long enough to have a line of its own in the card"}}]}]})).unwrap();
        let mut sc = Scene::new(&Config::default());
        let f = frame_with(&mut sc, &doc, &View::default(), 0.0);
        let t = f.grid.to_text();
        let lines: Vec<&str> = t.lines().map(str::trim_end).collect();
        let y = (sc.view_top as i32 + sc.item_pos["~foot-prs"].0) as usize;
        assert!(lines[y].contains("────") && lines[y + 1].contains("all told"), "{t}");
    }

    /// A view too short for a held header, four rows and the totals holds the header only: the
    /// totals come when the table's end does.
    #[test]
    fn a_short_view_does_not_hold_the_totals() {
        let rows: Vec<serde_json::Value> =
            (0..30).map(|i| json!({"type": "tr", "id": format!("p{i}"), "cells": {"title": format!("row {i}"), "n": i}})).collect();
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "table", "id": "prs", "columns": [{"key": "title", "title": "Title"}, {"key": "n", "title": "N", "kind": "num", "total": "sum"}], "children": rows}]})).unwrap();
        let frame = |sc: &mut Scene, h: u16, now: f64| {
            let (cfg, state, view) = (Config::default(), State::default(), View::default());
            let inp = Input {
                doc: &doc,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now,
                wall: 0.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: true,
                project: "p",
                w: 60,
                h,
                activity: &[],
            };
            sc.frame(&inp).grid.to_text()
        };
        let mut sc = Scene::new(&Config::default());
        let t = frame(&mut sc, 12, 0.0);
        assert!(sc.view_h < 2 + 4 + 2 && !t.contains("435"), "{}: {t}", sc.view_h);
        let mut sc = Scene::new(&Config::default());
        let t = frame(&mut sc, 13, 0.0);
        assert!(sc.view_h == 2 + 4 + 2 && t.contains("435"), "{}: {t}", sc.view_h);
    }

    /// A table the view could show whole keeps its totals where they are: cut by the pane's
    /// last rows, it shows its rows down to the edge, not one row over a held totals row.
    #[test]
    fn a_table_that_fits_the_view_does_not_hold_its_totals() {
        let mut blocks: Vec<serde_json::Value> =
            (0..12).map(|i| json!({"type": "text", "id": format!("b{i}"), "text": format!("before {i}")})).collect();
        let rows: Vec<serde_json::Value> =
            (0..6).map(|i| json!({"type": "tr", "id": format!("p{i}"), "cells": {"title": format!("row {i}"), "n": i}})).collect();
        blocks.push(json!({"type": "table", "id": "prs", "columns": [{"key": "title", "title": "Title"}, {"key": "n", "title": "N", "kind": "num", "total": "sum"}], "children": rows}));
        let doc: Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": blocks})).unwrap();
        let (cfg, state, view) = (Config::default(), State::default(), View::default());
        let inp = Input {
            doc: &doc,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 0.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: false,
            mouse: true,
            project: "p",
            w: 60,
            h: 24,
            activity: &[],
        };
        let mut sc = Scene::new(&Config::default());
        let t = sc.frame(&inp).grid.to_text();
        assert!(t.contains("row 0") && t.contains("row 2") && !t.contains("row 5"), "the table is cut by the view's end: {t}");
        assert!(!t.lines().any(|l| l.split_whitespace().next() == Some("15")), "and its totals are not held over its rows: {t}");
    }

    /// A graph's frame at width 60 with `view`, the pane focused.
    fn graph_frame(sc: &mut Scene, doc: &Doc, view: &View, now: f64) -> String {
        graph_frame_at(sc, doc, view, now, 60)
    }

    /// A graph's frame at pane width `w` with `view`, the pane focused.
    fn graph_frame_at(sc: &mut Scene, doc: &Doc, view: &View, now: f64, w: u16) -> String {
        let cfg = Config { motion: "off".into(), ..Config::default() };
        let state = State::default();
        let inp = Input {
            doc,
            state: &state,
            view,
            delivered: 0,
            unread: 0,
            now,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: true,
            mouse: true,
            project: "p",
            w,
            h: 40,
            activity: &[],
        };
        sc.frame(&inp).grid.to_text()
    }

    /// At 46 cells (the narrow board picture's width) the counts of every row stay in their
    /// columns whichever node has the focus, the longest-named one included: the focused node
    /// wraps its name and note in their own columns and gives up nothing at its right end.
    #[test]
    fn the_counts_hold_their_columns_whichever_node_has_the_focus() {
        let doc = graph_doc();
        let mut view = View::default();
        view.folds.insert("vellum".into(), false);
        // the column of each `→` and `←` that ends a row, by the row's name
        let counts = |t: &str| -> Vec<(String, Vec<usize>)> {
            let names: Vec<&str> =
                "color text layout style grid widgets pen anim parts timeline meter components scene app store".split(' ').collect();
            t.lines()
                .filter_map(|l| {
                    let name = names.iter().find(|n| l.contains(&format!("├ {n} ")) || l.contains(&format!("└ {n} ")))?;
                    let cols: Vec<usize> = l.chars().enumerate().skip(30).filter(|(_, c)| *c == '→' || *c == '←').map(|(i, _)| i).collect();
                    Some((name.to_string(), cols))
                })
                .collect()
        };
        let mut sc = Scene::new(&Config::default());
        let base = counts(&graph_frame_at(&mut sc, &doc, &view, 0.0, 46));
        assert_eq!(base.len(), 15, "{base:?}");
        for (i, f) in ["components", "timeline", "widgets", "grid", "scene"].into_iter().enumerate() {
            sc.focus = Some(f.to_string());
            let t = graph_frame_at(&mut sc, &doc, &view, 1.0 + i as f64, 46);
            assert!(t.contains("← used by"), "{f} draws in full:\n{t}");
            assert_eq!(counts(&t), base, "focus on {f}:\n{t}");
        }
    }

    fn graph_doc() -> Doc {
        serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [crate::depmap::fixture()]})).unwrap()
    }

    /// A node with children folds as a section does: folded (its `folded` field, then the
    /// view's fold), its children leave the list and its row counts them; open, they come back
    /// and take the focus in turn. The graph itself never takes the focus.
    #[test]
    fn a_node_folds_and_its_children_leave_the_list() {
        let doc = graph_doc();
        let mut sc = Scene::new(&Config::default());
        let mut view = View::default();
        let t = graph_frame(&mut sc, &doc, &view, 0.0);
        assert_eq!(sc.focusable, ["vellum", "margin", "components", "scene", "app", "store"], "{t}");
        assert!(t.contains("vellum 11") && !t.contains("cells, diff"), "{t}");
        view.folds.insert("vellum".into(), false);
        let t = graph_frame(&mut sc, &doc, &view, 1.0);
        assert_eq!(sc.focusable.len(), 17, "{t}");
        assert!(sc.focusable.contains(&"grid".to_string()) && !t.contains("vellum 11") && t.contains("cells, diff, the oracle"), "{t}");
        view.folds.insert("margin".into(), true);
        let t = graph_frame(&mut sc, &doc, &view, 2.0);
        assert!(!sc.focusable.contains(&"scene".to_string()) && t.contains("margin 4"), "{t}");
        // folded, margin stands for its four: grid is used by margin's scene, so margin counts it
        let row = |t: &str, s: &str| t.lines().find(|l| l.contains(s)).unwrap_or_else(|| panic!("no {s}:\n{t}")).to_string();
        assert!(row(&t, " grid ").contains("←3"), "{t}");
    }

    /// The focus moves node to node as it does row to row, and each node it lands on names
    /// what it uses and what uses it and marks their rows.
    #[test]
    fn the_focus_moves_node_to_node() {
        let doc = graph_doc();
        let mut sc = Scene::new(&Config::default());
        let view = View::default();
        let row = |t: &str, s: &str| t.lines().find(|l| l.contains(s)).unwrap_or_else(|| panic!("no {s}:\n{t}")).to_string();
        let t = graph_frame(&mut sc, &doc, &view, 0.0);
        assert_eq!(sc.focus.as_deref(), Some("vellum"));
        assert!(row(&t, "vellum 11").contains('▌') && t.contains("← used by components, scene"), "{t}");
        assert!(row(&t, "components").contains('←') && row(&t, "store").chars().filter(|c| *c == '←').count() == 1, "{t}");
        sc.move_focus(1);
        let t = graph_frame(&mut sc, &doc, &view, 1.0);
        assert_eq!(sc.focus.as_deref(), Some("margin"));
        assert!(!t.contains("used by components") && t.matches("→ uses").count() == 1, "margin itself uses nothing, only the legend says uses: {t}");
        sc.move_focus(1);
        let t = graph_frame(&mut sc, &doc, &view, 2.0);
        assert_eq!(sc.focus.as_deref(), Some("components"));
        assert!(t.contains("→ uses widgets, pen, parts, scene") && t.contains("← used by scene") && t.contains("↻ in a cycle with scene"), "{t}");
        assert!(row(&t, "vellum 11").contains('→') && row(&t, "scene ").contains('↔'), "{t}");
    }

    // ------------------------------------------------------------ columns

    /// The plan's example board (B, "What the author writes"), then a section that holds a
    /// `columns` block of two short facts, at the wall clock `cols_wall`.
    fn columns_board() -> serde_json::Value {
        json!({"id": "cols", "rev": 1, "title": "glance", "updated": "2026-12-01T10:00:00Z", "blocks": [
            {"type": "columns", "id": "glance", "min": 18, "children": [
                {"type": "status", "id": "ci", "text": "CI", "state": "pass", "result": "412 ok"},
                {"type": "status", "id": "dep", "text": "deploy", "state": "running", "result": "2/5"},
                {"type": "row", "id": "prs", "glyph": "you", "text": "PRs", "aside": "2 need you"},
                {"type": "timer", "id": "frz", "label": "freeze", "until": "2026-12-01T12:30:00Z"}]},
            {"type": "columns", "id": "work", "children": [
                {"type": "section", "id": "run", "title": "Running", "children": [
                    {"type": "row", "id": "r1", "glyph": "spin", "text": "tables: rewriting the width solver"},
                    {"type": "row", "id": "r2", "glyph": "spin", "text": "fold: shooting folded sections"}]},
                {"type": "section", "id": "wait", "title": "Waits on you", "children": [
                    {"type": "row", "id": "w1", "glyph": "perm", "text": "tables wants to run tools/gallery"}]}]},
            {"type": "section", "id": "checks", "title": "Checks", "children": [
                {"type": "columns", "id": "pair", "min": 18, "children": [
                    {"type": "todo", "id": "t1", "text": "fmt"},
                    {"type": "todo", "id": "t2", "text": "clippy"}]}]}]})
    }

    fn cols_wall() -> f64 {
        crate::util::parse_rfc3339("2026-12-01T10:07:00Z").unwrap()
    }

    /// One frame of a board with motion off and the pane focused, `w` by `h`.
    fn cols_frame(sc: &mut Scene, doc: &Doc, view: &View, now: f64, w: u16, h: u16) -> Frame {
        let cfg = Config { motion: "off".into(), ..Config::default() };
        let state = State::default();
        sc.frame(&Input {
            doc,
            state: &state,
            view,
            delivered: 0,
            unread: 0,
            now,
            wall: cols_wall(),
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: true,
            mouse: true,
            project: "p",
            w,
            h,
            activity: &[],
        })
    }

    /// Every block of a board, with each `columns` block replaced by its children in its place.
    fn without_columns(v: &serde_json::Value) -> serde_json::Value {
        let mut v = v.clone();
        let key = if v.get("blocks").is_some() { "blocks" } else { "children" };
        if let Some(kids) = v.get_mut(key).and_then(|k| k.as_array_mut()) {
            let mut out = Vec::new();
            for k in kids.drain(..) {
                let k = without_columns(&k);
                if k["type"] == "columns" {
                    out.extend(k["children"].as_array().cloned().unwrap_or_default());
                } else {
                    out.push(k);
                }
            }
            *kids = out;
        }
        v
    }

    /// Rule 2, stacked is absence: below the width a `columns` block pairs at, it draws exactly
    /// what its children draw written in its place: the same rows, the same focus order, the
    /// same gaps, cell for cell and colour for colour. With every `min` removed (the default 36)
    /// nothing pairs below an item grid of 74, a pane of 76.
    #[test]
    fn too_narrow_columns_draw_as_their_children_in_place() {
        let mut with = columns_board();
        for c in ["glance", "pair"] {
            fn strip(v: &mut serde_json::Value, id: &str) {
                if v["id"] == id {
                    v.as_object_mut().unwrap().remove("min");
                }
                for k in ["blocks", "children"] {
                    if let Some(a) = v.get_mut(k).and_then(|a| a.as_array_mut()) {
                        a.iter_mut().for_each(|x| strip(x, id));
                    }
                }
            }
            strip(&mut with, c);
        }
        let flat: Doc = serde_json::from_value(without_columns(&with)).unwrap();
        let with: Doc = serde_json::from_value(with).unwrap();
        assert!(flat.find("glance").is_none() && flat.find("ci").is_some());
        let view = View::default();
        for w in 20..=75u16 {
            let (mut a, mut b) = (Scene::new(&Config::default()), Scene::new(&Config::default()));
            for (step, now) in [(0, 0.0), (1, 1.0), (3, 2.0)] {
                for _ in 0..step {
                    a.move_focus(1);
                    b.move_focus(1);
                }
                let fa = cols_frame(&mut a, &with, &view, now, w, 40).grid.to_styled_text(&[]);
                let fb = cols_frame(&mut b, &flat, &view, now, w, 40).grid.to_styled_text(&[]);
                assert_eq!(fa, fb, "pane {w}, focus {:?}", a.focus);
                assert_eq!(a.focusable, b.focusable, "pane {w}");
                assert_eq!(a.focus, b.focus, "pane {w}");
            }
        }
    }

    /// The gallery's `columns` board at the narrow pane (46): its block of two cards stacks and
    /// draws exactly the two cards written one after the other, and a row in a card runs to the
    /// card's inside edge as a paragraph there does. (2026-12-18: the cards' rows were cut with
    /// `…` four cells before the border, keeping the room for an aside the rows do not have,
    /// while the same rows in the plain sections above were whole.)
    #[test]
    fn stacked_cards_draw_as_written_one_after_the_other_and_their_rows_run_to_the_border() {
        let mut board: serde_json::Value = serde_json::from_str(include_str!("../../../tests/shot/boards/columns.json")).unwrap();
        board["id"] = json!("columns");
        board["rev"] = json!(1);
        let flat: Doc = serde_json::from_value(without_columns(&board)).unwrap();
        let with: Doc = serde_json::from_value(board).unwrap();
        let view = View::default();
        let (mut a, mut b) = (Scene::new(&Config::default()), Scene::new(&Config::default()));
        let fa = cols_frame(&mut a, &with, &view, 0.0, 46, 40).grid;
        let fb = cols_frame(&mut b, &flat, &view, 0.0, 46, 40).grid;
        assert!(!a.insets.contains_key("run-c"), "the cards stack at 46:\n{}", fa.to_text());
        // the glance block above pairs in one board and not the other: compare the cards, from
        // the first one's top border to the second one's bottom
        let cards = |sc: &Scene, g: &Grid| {
            let (top, bottom) = (screen_y(sc, "run-c") + sc.item_pos["run-c"].1 - 1, screen_y(sc, "~end-wait-c"));
            let mut out = Grid::new(g.area().w, bottom + 1 - top);
            let r = out.area();
            out.blit(g, top, bottom + 1 - top, 0, 0, r);
            out.to_styled_text(&[])
        };
        assert_eq!(cards(&a, &fa), cards(&b, &fb), "stacked:\n{}\nwritten one after the other:\n{}", fa.to_text(), fb.to_text());
        let text = fa.to_text();
        for row in ["tables: rewriting the width solver", "tables wants to run tools/gallery"] {
            assert_eq!(text.matches(row).count(), 2, "{row:?} whole in its plain section and in its card:\n{text}");
        }
    }

    fn cols_doc(v: serde_json::Value) -> Doc {
        serde_json::from_value(v).unwrap()
    }

    /// Where item `id` starts on the screen this frame.
    fn screen_y(sc: &Scene, id: &str) -> u16 {
        (sc.view_top as i32 + sc.item_pos[id].0 - sc.scroll) as u16
    }

    /// The first cell of row `y` where `s` begins, cell by cell.
    fn col_of(g: &Grid, y: u16, s: &str) -> Option<u16> {
        let sym = |x: u16| g.get(x, y).map(|c| c.sym.as_str(&mut [0; 4]).to_string()).unwrap_or_default();
        let want: Vec<String> = s.chars().map(String::from).collect();
        (0..g.w).find(|&x| want.iter().enumerate().all(|(i, ch)| sym(x + i as u16) == *ch))
    }

    fn sym_at(g: &Grid, x: u16, y: u16) -> String {
        g.get(x, y).map(|c| c.sym.as_str(&mut [0; 4]).to_string()).unwrap_or_default()
    }

    /// Rules 1 and 4: at item grids of 42, 78 and 118 with `min` 18 the left column starts at 0
    /// and is `(W - 2) / 2` wide, the right starts two cells after it and takes the rest; cells
    /// 2r and 2r + 1 start on one line, and the next row under them. `work` (the default 36)
    /// pairs from 78 up and stacks at 42.
    #[test]
    fn two_cells_share_a_row_and_start_on_one_line() {
        let doc = cols_doc(columns_board());
        for (w, wl, rx) in [(44u16, 20u16, 22u16), (80, 38, 40), (120, 58, 60)] {
            let mut sc = Scene::new(&Config::default());
            let f = cols_frame(&mut sc, &doc, &View::default(), 0.0, w, 40);
            let wr = w - 2 - rx;
            assert_eq!(sc.insets.get("ci"), Some(&(0, wl)), "pane {w}");
            assert_eq!(sc.insets.get("dep"), Some(&(rx, wr)), "pane {w}");
            assert_eq!(sc.insets.get("prs"), Some(&(0, wl)), "pane {w}");
            assert_eq!(sc.insets.get("frz"), Some(&(rx, wr)), "pane {w}");
            let (ci, dep) = (sc.item_pos["ci"], sc.item_pos["dep"]);
            assert_eq!(ci.0, dep.0, "pane {w}: one top line");
            assert_eq!(sc.item_pos["prs"].0, sc.item_pos["frz"].0, "pane {w}");
            assert_eq!(sc.item_pos["prs"].0, ci.0 + ci.1.max(dep.1) as i32, "pane {w}: the next row under the taller");
            let y = screen_y(&sc, "ci");
            assert!(col_of(&f.grid, y, "CI").is_some_and(|x| x < 1 + wl), "pane {w}");
            assert!(col_of(&f.grid, y, "deploy").is_some_and(|x| x > rx), "pane {w}: past the gutter and the left column");
            if w >= 80 {
                assert_eq!(sc.insets.get("run"), Some(&(0, wl)), "pane {w}");
                assert_eq!(sc.insets.get("wait"), Some(&(rx, wr)), "pane {w}");
                assert_eq!(sc.item_pos["run"].0, sc.item_pos["wait"].0, "pane {w}");
            } else {
                assert!(!sc.insets.contains_key("run") && !sc.insets.contains_key("wait"), "pane {w}: work stacks");
                assert!(sc.item_pos["wait"].0 > sc.item_pos["r2"].0, "pane {w}");
            }
        }
    }

    /// The split's arithmetic: the two widths always sum to what equal columns use (the inner
    /// width less the gap), the left takes the whole part of its share and a remainder goes
    /// right, `(1, 1)` is exactly the split equal columns have always had, and the block stacks
    /// where the narrower column would be under `min`.
    #[test]
    fn column_widths_split_by_weight_and_stack_where_either_is_under_min() {
        for inner in 0..=400u16 {
            for min in [8u16, 18, 36, 60, 200] {
                // (1, 1) is the old rule: (inner - gap) / 2 on the left, pairing when that is >= min
                let wl = inner.saturating_sub(COLUMNS_GAP) / 2;
                let old = (wl >= min).then(|| (wl, inner.saturating_sub(COLUMNS_GAP + wl)));
                assert_eq!(column_widths(inner, COLUMNS_GAP, (1, 1), min), old, "inner {inner} min {min}");
                for a in 1..=9u16 {
                    for b in 1..=9u16 {
                        if let Some((l, r)) = column_widths(inner, COLUMNS_GAP, (a, b), min) {
                            assert_eq!(l + r + COLUMNS_GAP, inner, "{a}:{b} at {inner}");
                            assert!(l >= min && r >= min, "{a}:{b} at {inner}");
                            // the left's share rounded down: its exact share is within one cell
                            let exact = (inner - COLUMNS_GAP) as f64 * a as f64 / (a + b) as f64;
                            assert!(l as f64 <= exact && exact < l as f64 + 1.0, "{a}:{b} at {inner}: {l} for {exact}");
                        }
                    }
                }
            }
        }
        assert_eq!(column_widths(80, 2, (2, 1), 18), Some((52, 26)));
        assert_eq!(column_widths(80, 2, (1, 3), 18), Some((19, 59)), "78 / 4 is 19.5: the half cell goes right");
        assert_eq!(column_widths(81, 2, (1, 1), 18), Some((39, 40)), "an odd width: the cell goes right, as it always has");
        // where each starts to stack, min 18: (1, 1) needs 38, (2, 1) 54 (its right column is the
        // narrow one), (1, 3) 74
        for (w, at) in [((1u16, 1u16), 38u16), ((2, 1), 54), ((1, 3), 74), ((1, 9), 182)] {
            assert_eq!(column_widths(at - 1, 2, w, 18), None, "{w:?} stacks at {}", at - 1);
            assert!(column_widths(at, 2, w, 18).is_some(), "{w:?} pairs at {at}");
        }
        assert_eq!(column_widths(53, 2, (2, 1), 18), None, "[2, 1] stacks sooner than [1, 1]");
        assert_eq!(column_widths(53, 2, (1, 1), 18), Some((25, 26)));
    }

    /// A status page: a wide left column of rows beside short facts (`[2, 1]`), then a narrow
    /// label column beside long text (`[1, 3]`), both `min` 18.
    fn weighted_board() -> serde_json::Value {
        json!({"id": "w", "rev": 1, "title": "status", "updated": "2026-12-01T10:00:00Z", "blocks": [
            {"type": "columns", "id": "top", "min": 18, "weights": [2, 1], "children": [
                {"type": "section", "id": "run", "title": "Running", "children": [
                    {"type": "row", "id": "r1", "glyph": "spin", "text": "tables: rewriting the width solver"},
                    {"type": "row", "id": "r2", "glyph": "spin", "text": "fold: shooting folded sections"}]},
                {"type": "section", "id": "facts", "title": "Now", "children": [
                    {"type": "status", "id": "ci", "text": "CI", "state": "pass", "result": "412 ok"},
                    {"type": "timer", "id": "frz", "label": "freeze", "until": "2026-12-01T12:30:00Z"}]}]},
            {"type": "columns", "id": "notes", "min": 18, "weights": [1, 3], "children": [
                {"type": "row", "id": "k1", "text": "owner"},
                {"type": "row", "id": "v1", "text": "the release train, until Friday's freeze lifts"},
                {"type": "row", "id": "k2", "text": "next"},
                {"type": "row", "id": "v2", "text": "cut 0.9 once CI is green twice in a row"}]}]})
    }

    /// `weights` at three widths: wide (pane 120: both blocks pair, `[2, 1]` as 77 and 39, `[1, 3]`
    /// as 29 and 87), natural (pane 56, the narrowest where `[2, 1]` pairs: 34 and 18; `[1, 3]`
    /// stacks there, as it does below 76) and too narrow (pane 55 and under: everything stacks
    /// and draws exactly as the cells written in place).
    #[test]
    fn weighted_columns_at_wide_natural_and_too_narrow_widths() {
        let doc = cols_doc(weighted_board());
        for (w, top, notes) in [
            (120u16, Some((77u16, 79u16, 39u16)), Some((29u16, 31u16, 87u16))),
            (76, Some((48, 50, 24)), Some((18, 20, 54))),
            (56, Some((34, 36, 18)), None),
        ] {
            let mut sc = Scene::new(&Config::default());
            let f = cols_frame(&mut sc, &doc, &View::default(), 0.0, w, 40);
            let text = f.grid.to_text();
            match top {
                Some((wl, rx, wr)) => {
                    assert_eq!((sc.insets.get("run"), sc.insets.get("facts")), (Some(&(0, wl)), Some(&(rx, wr))), "pane {w}:\n{text}");
                    assert_eq!(sc.item_pos["run"].0, sc.item_pos["facts"].0, "pane {w}");
                    assert_eq!(wl + wr + 2, w - 2, "pane {w}: the width equal columns use");
                    let y = screen_y(&sc, "ci");
                    assert!(col_of(&f.grid, y, "CI").is_some_and(|x| x > 1 + wl), "pane {w}: CI in the right column\n{text}");
                }
                None => unreachable!(),
            }
            match notes {
                Some((wl, rx, wr)) => {
                    assert_eq!((sc.insets.get("k1"), sc.insets.get("v1")), (Some(&(0, wl)), Some(&(rx, wr))), "pane {w}:\n{text}");
                    assert_eq!(sc.item_pos["k1"].0, sc.item_pos["v1"].0, "pane {w}");
                }
                None => {
                    assert!(!sc.insets.contains_key("k1") && !sc.insets.contains_key("v1"), "pane {w}: notes stacks\n{text}");
                    assert!(sc.item_pos["v1"].0 > sc.item_pos["k1"].0, "pane {w}");
                }
            }
        }
        // too narrow: the board draws as its cells written in place, cell for cell
        let flat: Doc = serde_json::from_value(without_columns(&weighted_board())).unwrap();
        for w in 20..=55u16 {
            let (mut a, mut b) = (Scene::new(&Config::default()), Scene::new(&Config::default()));
            let fa = cols_frame(&mut a, &doc, &View::default(), 0.0, w, 40).grid.to_styled_text(&[]);
            let fb = cols_frame(&mut b, &flat, &View::default(), 0.0, w, 40).grid.to_styled_text(&[]);
            assert_eq!(fa, fb, "pane {w}");
        }
    }

    /// A click, the column a drag stays in and a shown id follow the weighted split: the gap
    /// moves with it, so a cell that was the right column's at `[1, 1]` is the left's at
    /// `[2, 1]`.
    #[test]
    fn a_click_and_the_track_follow_a_weighted_split() {
        let doc = cols_doc(weighted_board());
        let mut sc = Scene::new(&Config::default());
        sc.show_ids = true;
        let f = cols_frame(&mut sc, &doc, &View::default(), 0.0, 120, 40);
        // pane 120: item grid 118, `top` splits 77 | 2 | 39 (screen columns 1..=77, 80..=118)
        let y = screen_y(&sc, "r1");
        assert_eq!(sc.row_at(1 + 3, y), Some("r1"));
        assert_eq!(sc.row_at(1 + 76, y), Some("r1"), "the left column's last cell");
        assert_eq!(sc.row_at(1 + 77, y), None, "the gap");
        assert_eq!(sc.row_at(1 + 78, y), None, "the gap");
        let yc = screen_y(&sc, "ci");
        assert_eq!(sc.row_at(1 + 79, yc), Some("ci"), "the right column's first cell");
        assert_ne!(sc.row_at(1 + 60, yc), Some("ci"), "at [1, 1] this cell was the right column's; at [2, 1] it is the left's");
        assert_eq!(sc.track_at(1 + 10, y), Some(Rect::new(1, sc.view_top, 77, sc.view_h)));
        assert_eq!(sc.track_at(1 + 100, y), Some(Rect::new(1 + 79, sc.view_top, 39, sc.view_h)));
        // `[1, 3]`: the narrow left column holds a shown id inside it
        let yk = screen_y(&sc, "k1");
        let line = f.grid.to_text().lines().nth(yk as usize).unwrap().to_string();
        let at = col_of(&f.grid, yk, "k1").expect("k1's id is shown");
        assert!(at < 1 + 29, "k1's id ends in its column of 29: {line:?}");
    }

    /// A board to measure rows by: a row, then a `columns` block whose first cell is a section
    /// of two rows, then a row after it.
    fn tall_cells() -> Doc {
        cols_doc(json!({"id": "t", "rev": 1, "title": "t", "blocks": [
            {"type": "row", "id": "lead", "text": "before"},
            {"type": "columns", "id": "c", "min": 8, "children": [
                {"type": "section", "id": "A", "title": "A", "children": [
                    {"type": "row", "id": "a1", "text": "one"}, {"type": "row", "id": "a2", "text": "two"}]},
                {"type": "row", "id": "B", "text": "bee"},
                {"type": "row", "id": "C", "text": "sea"},
                {"type": "row", "id": "D", "text": "dee"}]},
            {"type": "row", "id": "T", "text": "after"}]}))
    }

    /// Rules 4 and 6: a row of the grid is as tall as its taller cell and the next starts under
    /// it; a row that holds a section gets the one blank row above it the section would have had,
    /// and the cells' first lines are level under it.
    #[test]
    fn the_row_is_as_tall_as_its_taller_cell_and_the_next_starts_under_it() {
        let doc = tall_cells();
        let mut sc = Scene::new(&Config::default());
        cols_frame(&mut sc, &doc, &View::default(), 0.0, 60, 40);
        let p = |id: &str| sc.item_pos[id];
        let lead_end = p("lead").0 + p("lead").1 as i32;
        assert_eq!(p("A").0, lead_end + 1, "one blank row above the row with the section");
        assert_eq!(p("B").0, p("A").0, "both first lines level");
        assert_eq!(p("A").1, 1, "the header's own blank row went above the whole row");
        let end = p("a2").0 + p("a2").1 as i32;
        assert_eq!((p("C").0, p("D").0), (end, end), "the next row under the taller cell");
        assert_eq!(p("T").0, p("C").0 + p("C").1.max(p("D").1) as i32);
        assert_eq!(sc.total_h, p("T").0 + p("T").1 as i32);
    }

    /// Rule 7: the focus moves in document order with the keys it has: down the left cell, then
    /// to the top of the right cell, then the next row.
    #[test]
    fn the_focus_goes_down_the_left_cell_then_the_right() {
        let doc = tall_cells();
        let mut sc = Scene::new(&Config::default());
        cols_frame(&mut sc, &doc, &View::default(), 0.0, 60, 40);
        assert_eq!(sc.focusable, ["lead", "A", "a1", "a2", "B", "C", "D", "T"]);
        let mut seen = Vec::new();
        for i in 0..8 {
            seen.push(sc.focus.clone().unwrap());
            sc.move_focus(1);
            cols_frame(&mut sc, &doc, &View::default(), 1.0 + i as f64, 60, 40);
        }
        assert_eq!(seen, ["lead", "A", "a1", "a2", "B", "C", "D", "T"]);
    }

    /// Rule 7: a click takes the block under the pointer in its column; the gap is no block's.
    #[test]
    fn a_click_in_the_right_column_takes_the_right_block() {
        let doc = cols_doc(columns_board());
        let mut sc = Scene::new(&Config::default());
        cols_frame(&mut sc, &doc, &View::default(), 0.0, 44, 40);
        let y = screen_y(&sc, "ci");
        assert_eq!(sc.row_at(1 + 3, y), Some("ci"));
        assert_eq!(sc.row_at(1 + 19, y), Some("ci"));
        assert_eq!(sc.row_at(1 + 22, y), Some("dep"));
        assert_eq!(sc.row_at(1 + 30, y), Some("dep"));
        assert_eq!(sc.row_at(1 + 20, y), None, "the gap");
        assert_eq!(sc.item_at(y), Some("ci"), "by row alone: the left one");
        let y = screen_y(&sc, "frz");
        assert_eq!(sc.row_at(1 + 25, y), Some("frz"));
    }

    /// Rule 7: the focus tint and its bar cover the focused block's column only.
    #[test]
    fn the_focus_tint_stays_in_its_column() {
        let doc = cols_doc(columns_board());
        let p = &EVERFOREST;
        for (start, id, from, to) in [(0, "ci", 1u16, 21u16), (1, "dep", 23, 43)] {
            let mut sc = Scene::new(&Config::default());
            cols_frame(&mut sc, &doc, &View::default(), 0.0, 44, 40);
            for _ in 0..start {
                sc.move_focus(1);
            }
            let f = cols_frame(&mut sc, &doc, &View::default(), 1.0, 44, 40);
            assert_eq!(sc.focus.as_deref(), Some(id));
            let y = screen_y(&sc, id);
            assert_eq!(sym_at(&f.grid, from, y), "▌", "{id}: the bar at its column's left");
            for x in 0..44 {
                let tinted = f.grid.get(x, y).is_some_and(|c| c.style.bg == Some(p.bg1));
                assert_eq!(tinted, (from..to).contains(&x), "{id}: cell {x}\n{}", f.grid.to_styled_text(&[("bg1", p.bg1)]));
            }
        }
    }

    /// Rule 7: the focused block draws in full inside its column; its row of the grid grows and
    /// the cell beside it holds still.
    #[test]
    fn a_focused_row_wraps_inside_its_column_and_the_other_cell_holds_still() {
        let doc = cols_doc(json!({"id": "w", "rev": 1, "title": "w", "blocks": [
            {"type": "columns", "id": "c", "min": 18, "children": [
                {"type": "row", "id": "L", "text": "a long line that cannot fit in twenty cells at all"},
                {"type": "row", "id": "R", "text": "short"}]},
            {"type": "row", "id": "T", "text": "after"}]}));
        let mut sc = Scene::new(&Config::default());
        let f = cols_frame(&mut sc, &doc, &View::default(), 0.0, 44, 40);
        assert_eq!(sc.focus.as_deref(), Some("L"));
        let (l, r) = (sc.item_pos["L"], sc.item_pos["R"]);
        assert!(l.1 > 1, "in full, wrapped");
        assert_eq!(sc.item_pos["T"].0, l.0 + l.1 as i32, "the row grew to the taller cell");
        let y0 = screen_y(&sc, "L");
        for y in y0..y0 + l.1 {
            for x in 21..44 {
                let s = sym_at(&f.grid, x, y);
                assert!(y == screen_y(&sc, "R") || s == " ", "L's row {y} reached cell {x}: {s:?}\n{}", f.grid.to_text());
            }
        }
        sc.move_focus(1);
        cols_frame(&mut sc, &doc, &View::default(), 1.0, 44, 40);
        assert_eq!(sc.focus.as_deref(), Some("R"));
        assert_eq!(sc.item_pos["R"], r, "R held still");
        assert_eq!(sc.item_pos["L"].1, 1);
    }

    /// Rule 9: a right-column item's change bar is drawn in the gap cell just left of its column,
    /// not in the pane's gutter.
    #[test]
    fn a_right_column_change_bar_sits_in_the_gap() {
        let d1 = cols_doc(columns_board());
        let mut d2 = d1.clone();
        d2.rev = 2;
        d2.apply(&crate::doc::Op::Set { id: "dep".into(), field: "result".into(), value: json!("3/5") }).unwrap();
        let mut sc = Scene::new(&Config::default());
        cols_frame(&mut sc, &d1, &View::default(), 0.0, 44, 40);
        let f = cols_frame(&mut sc, &d2, &View::default(), 1.0, 44, 40);
        let y = screen_y(&sc, "dep");
        assert_eq!(sym_at(&f.grid, 1 + 22 - 1, y), "▎", "{}", f.grid.to_text());
        assert_ne!(sym_at(&f.grid, 0, y), "▎", "not in the gutter, where ci's would be");
    }

    /// `i` shows each row's id at its right edge, cut to the row like the other notes there: a
    /// right cell's id longer than its column ends in `…` inside it, and the left cell's text
    /// beside it shows. (Ran 2026-12-18: the whole id was written from the row's right edge
    /// leftwards, over the left column, the gap and the gutter.)
    #[test]
    fn an_id_too_long_for_its_column_is_cut_inside_it() {
        let doc = cols_doc(json!({"id": "t", "rev": 1, "title": "t", "blocks": [
            {"type": "columns", "id": "c", "min": 8, "children": [
                {"type": "row", "id": "L", "text": "left text"},
                {"type": "row", "id": "a-very-long-identifier-for-the-right-cell", "text": "right"}]}]}));
        let mut sc = Scene::new(&Config::default());
        sc.show_ids = true;
        let f = cols_frame(&mut sc, &doc, &View::default(), 0.0, 44, 20);
        let y = screen_y(&sc, "L");
        assert!(col_of(&f.grid, y, "left text").is_some_and(|x| x < 1 + 20), "{}", f.grid.to_text());
        let (from, to) = sc.tracks["a-very-long-identifier-for-the-right-cell"];
        let at = col_of(&f.grid, y, "a-very").expect("the id's start, in its column");
        assert!(at > from && at < 1 + to, "{at} in {from}..{to}:\n{}", f.grid.to_text());
        assert!(f.grid.to_text().lines().nth(y as usize).unwrap().trim_end().ends_with('…'), "{}", f.grid.to_text());
    }

    /// Rule 11: a cell that expires leaves and the cells after it move up one place; a block left
    /// with one cell draws it at full width.
    #[test]
    fn a_cell_that_expires_moves_the_rest_up_and_one_cell_takes_the_width() {
        let mut v = columns_board();
        v["blocks"][0]["children"][0]["expires"] = json!("2026-12-01T10:00:00Z");
        v["blocks"][2]["children"][0]["children"][1]["expires"] = json!("2026-12-01T10:00:00Z");
        let doc = cols_doc(v);
        let mut sc = Scene::new(&Config::default());
        cols_frame(&mut sc, &doc, &View::default(), 0.0, 44, 40);
        assert!(!sc.item_pos.contains_key("ci"));
        assert_eq!(sc.insets.get("dep"), Some(&(0, 20)), "dep is the first cell now");
        assert_eq!(sc.insets.get("prs"), Some(&(22, 20)));
        assert_eq!(sc.insets.get("frz"), Some(&(0, 20)), "an odd last cell: the left column");
        assert_eq!(sc.item_pos["dep"].0, sc.item_pos["prs"].0);
        assert!(!sc.insets.contains_key("t1"), "one cell left: full width");
    }

    /// A section in a cell folds alone: the cell beside it holds still.
    #[test]
    fn a_section_in_a_cell_folds_alone() {
        let doc = cols_doc(columns_board());
        let mut sc = Scene::new(&Config::default());
        cols_frame(&mut sc, &doc, &View::default(), 0.0, 80, 40);
        let (wait, w1) = (sc.item_pos["wait"], sc.item_pos["w1"]);
        let mut view = View::default();
        view.folds.insert("run".into(), true);
        let mut sc = Scene::new(&Config::default());
        cols_frame(&mut sc, &doc, &view, 0.0, 80, 40);
        assert!(!sc.item_pos.contains_key("r1"), "folded away");
        assert_eq!((sc.item_pos["wait"], sc.item_pos["w1"]), (wait, w1), "the right cell held still");
        assert_eq!(sc.insets.get("run"), Some(&(0, 38)));
    }

    /// What comes under a row of cells stands apart from it as from the cell that ends lowest:
    /// folding the shorter right card of a row leaves the card under the open left one a row
    /// apart, as it was. (Ran 2026-12-18: it went by the right cell's end, listed last, and
    /// stacked the next card tight against the open left card's bottom border.) Both folded,
    /// they stack tight, as folded cards do.
    #[test]
    fn the_gap_under_a_row_goes_by_the_cell_that_ends_lowest() {
        let doc = cols_doc(json!({"id": "t", "rev": 1, "title": "t", "blocks": [
            {"type": "columns", "id": "c", "min": 8, "children": [
                {"type": "section", "id": "A", "title": "Alpha", "border": true, "children": [
                    {"type": "row", "id": "a1", "text": "one"}, {"type": "row", "id": "a2", "text": "two"}]},
                {"type": "section", "id": "B", "title": "Beta", "border": true, "children": [{"type": "row", "id": "b1", "text": "bee"}]},
                {"type": "section", "id": "D", "title": "Delta", "border": true, "children": [{"type": "row", "id": "d1", "text": "dee"}]}]},
            {"type": "section", "id": "G", "title": "Gamma", "border": true, "children": [{"type": "row", "id": "g1", "text": "gee"}]}]}));
        let gap = |folds: &[&str], under: &str, above: &str| {
            let mut view = View::default();
            folds.iter().for_each(|f| _ = view.folds.insert(f.to_string(), true));
            let mut sc = Scene::new(&Config::default());
            cols_frame(&mut sc, &doc, &view, 0.0, 60, 40);
            let end = sc.item_pos[above].0 + sc.item_pos[above].1 as i32;
            sc.item_pos[under].0 - end
        };
        assert_eq!(gap(&[], "D", "~end-A"), 1, "open cards: a row apart");
        assert_eq!(gap(&["B"], "D", "~end-A"), 1, "the right card folded: still a row apart from the open left one");
        assert_eq!(gap(&["A"], "D", "~end-B"), 1, "the left card folded: a row apart from the open right one");
        assert_eq!(gap(&["A", "B"], "D", "~end-A"), 0, "both folded: tight");
    }

    /// A stale block's note ends inside its column: the cells it gave up are its column's.
    #[test]
    fn a_stale_note_ends_inside_its_column() {
        let mut v = columns_board();
        v["blocks"][0]["children"][0]["as_of"] = json!("2026-12-01T10:00:00Z");
        v["blocks"][0]["children"][0]["stale_after"] = json!("5m");
        let doc = cols_doc(v);
        let mut sc = Scene::new(&Config::default());
        let f = cols_frame(&mut sc, &doc, &View::default(), 0.0, 44, 40);
        let y = screen_y(&sc, "ci");
        let at = col_of(&f.grid, y, "◷ 7m").expect("the note");
        assert!(at + 4 <= 1 + 20, "the note ends inside the left column: {at}\n{}", f.grid.to_text());
        assert!(col_of(&f.grid, y, "deploy").is_some(), "the right cell still shows");
        for x in 21..23 {
            assert_eq!(sym_at(&f.grid, x, y), " ", "gap cell {x}");
        }
    }

    /// A `columns` block inside a card splits the card's inside: both columns between its
    /// sides, and the sides closed on every row of the grid, beside the shorter cell too.
    #[test]
    fn columns_inside_a_card_split_the_cards_inside() {
        let doc = cols_doc(json!({"id": "k", "rev": 1, "title": "k", "blocks": [
            {"type": "section", "id": "card", "title": "Card", "border": true, "children": [
                {"type": "columns", "id": "c", "min": 8, "children": [
                    {"type": "text", "id": "a", "text": "a paragraph long enough to wrap over several lines in half a card"},
                    {"type": "row", "id": "b", "text": "short"}]}]},
            {"type": "row", "id": "T", "text": "after"}]}));
        let mut sc = Scene::new(&Config::default());
        let f = cols_frame(&mut sc, &doc, &View::default(), 0.0, 60, 40);
        let top = screen_y(&sc, "card") + sc.item_pos["card"].1 - 1;
        let bottom = screen_y(&sc, "~end-card");
        let left = (0..60).find(|&x| sym_at(&f.grid, x, top) == "╭").expect("top-left corner");
        let right = (0..60).rev().find(|&x| sym_at(&f.grid, x, top) == "╮").expect("top-right corner");
        let (a, b) = (sc.insets["a"], sc.insets["b"]);
        assert!(1 + a.0 > left && 1 + b.0 + b.1 <= right, "{a:?} {b:?} inside {left}..{right}");
        assert_eq!(a.0 + a.1 + 2, b.0, "two cells between the columns");
        assert!(sc.item_pos["a"].1 > sc.item_pos["b"].1, "the left cell is the taller");
        for y in top + 1..bottom {
            assert_eq!((sym_at(&f.grid, left, y), sym_at(&f.grid, right, y)), ("│".into(), "│".into()), "row {y}\n{}", f.grid.to_text());
        }
        assert_eq!(sym_at(&f.grid, left, bottom), "╰");
    }

    /// `v`'s blocks with every cell of a `columns` block that `blank` names replaced by an empty
    /// row under the same id: the cell stays, in its place among the cells, and stays focusable.
    fn blank_cells(v: &mut serde_json::Value, blank: &dyn Fn(&str) -> bool) {
        for key in ["blocks", "children"] {
            let is_cols = v.get("type").and_then(|t| t.as_str()) == Some("columns");
            if let Some(kids) = v.get_mut(key).and_then(|k| k.as_array_mut()) {
                for k in kids.iter_mut() {
                    let id = k["id"].as_str().unwrap_or("").to_string();
                    if is_cols && blank(&id) {
                        *k = json!({"type": "row", "id": id, "text": ""});
                    } else {
                        blank_cells(k, blank);
                    }
                }
            }
        }
    }

    /// The guarantees over random boards with `columns` at pane widths 20 to 140: no panic, no
    /// two items paint one cell (items that share rows have disjoint columns), the list is as
    /// tall as its lowest end, and the two cells between columns hold nothing. And one column
    /// never paints the other, cell by cell: the board drawn again with every right cell
    /// emptied shows each left item exactly as before, and the left track beside a taller right
    /// cell holds only ground (and the sides of the boxes around the block); the same for the
    /// right column with the left cells emptied.
    #[test]
    fn fuzz_columns_never_overlap_and_the_list_ends_at_the_lowest_end() {
        let p = &EVERFOREST;
        let mut seed: u64 = 0x05ee_dc01;
        let mut rnd = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n.max(1)
        };
        let mut paired = 0;
        let mut compared = 0;
        // tall, so most boards fit whole and the side-emptied drawings compare most of them;
        // rows off the view in either drawing are skipped
        const H: u16 = 240;
        let words = [
            "ok",
            "deploy",
            "a much longer line of text that runs on",
            "CI",
            "fold: shooting folded sections",
            "幅の広い文字の行 with wide glyphs 漢字",
        ];
        for case in 0..300 {
            let id = std::cell::Cell::new(0);
            let next = |pre: &str| {
                id.set(id.get() + 1);
                format!("{pre}{}", id.get())
            };
            let leaf = |rnd: &mut dyn FnMut(u64) -> u64| -> serde_json::Value {
                let t = words[rnd(words.len() as u64) as usize];
                match rnd(6) {
                    0 => json!({"type": "status", "id": next("s"), "text": t, "state": "pass", "result": "412 ok"}),
                    // stale: as of 7 minutes before the wall clock, stale after 5
                    5 => {
                        json!({"type": "status", "id": next("s"), "text": t, "state": "running", "as_of": "2026-12-01T10:00:00Z", "stale_after": "5m"})
                    }
                    1 => json!({"type": "todo", "id": next("t"), "text": t}),
                    2 => json!({"type": "text", "id": next("x"), "text": t}),
                    3 => {
                        json!({"type": "row", "id": next("r"), "text": t, "expires": if rnd(4) == 0 { "2026-12-01T10:00:00Z" } else { "2026-12-02T10:00:00Z" }})
                    }
                    _ => json!({"type": "row", "id": next("r"), "glyph": "spin", "text": t, "aside": "2 need you"}),
                }
            };
            let mut blocks = Vec::new();
            for _ in 0..1 + rnd(3) {
                let mut cells = Vec::new();
                for _ in 0..rnd(6) {
                    cells.push(if rnd(3) == 0 {
                        let kids: Vec<_> = (0..rnd(3)).map(|_| leaf(&mut rnd)).collect();
                        let (title, variant) = (words[rnd(5) as usize], ["card", "quiet", "emphasis", ""][rnd(4) as usize]);
                        json!({"type": "section", "id": next("S"), "title": title, "variant": variant, "children": kids})
                    } else {
                        leaf(&mut rnd)
                    });
                }
                let mut cols = json!({"type": "columns", "id": next("c"), "min": 8 + rnd(40), "children": cells});
                // weights from the case number, so the random stream draws the same boards
                if case % 3 == 0 {
                    cols["weights"] = json!([1 + case % 9, 1 + (case / 9) % 9]);
                }
                blocks.push(match rnd(3) {
                    0 => json!({"type": "section", "id": next("O"), "title": "outer", "border": rnd(2) == 0, "children": [leaf(&mut rnd), cols]}),
                    _ => cols,
                });
                blocks.push(leaf(&mut rnd));
            }
            let board = json!({"id": "f", "rev": 1, "title": "f", "blocks": blocks});
            let doc = cols_doc(board.clone());
            let w = 20 + rnd(121) as u16;
            let mut sc = Scene::new(&Config::default());
            let mut f = cols_frame(&mut sc, &doc, &View::default(), 0.0, w, H);
            let mut now = 0.0;
            for k in 0..rnd(4) {
                sc.move_focus(1 + rnd(3) as i32);
                now = 1.0 + k as f64;
                f = cols_frame(&mut sc, &doc, &View::default(), now, w, H);
            }
            let iw = sc.list_w.saturating_sub(2);
            let span = |id: &str| sc.tracks.get(id).copied().unwrap_or((0, iw));
            let live: Vec<(&String, &(i32, u16))> = sc.item_pos.iter().filter(|(_, (_, h))| *h > 0).collect();
            for (i, (a, (ay, ah))) in live.iter().enumerate() {
                for (b, (by, bh)) in &live[i + 1..] {
                    if ay < &(by + *bh as i32) && by < &(ay + *ah as i32) {
                        let (sa, sb) = (span(a), span(b));
                        assert!(
                            sa.1 <= sb.0 || sb.1 <= sa.0,
                            "case {case} pane {w}: {a} {sa:?} and {b} {sb:?} share rows and columns\n{}",
                            f.grid.to_text()
                        );
                    }
                }
            }
            paired += sc.tracks.len();
            let lowest = sc.item_pos.values().map(|(y, h)| y + *h as i32).max().unwrap_or(0);
            assert_eq!(sc.total_h, lowest, "case {case} pane {w}");
            // the two cells right of a left column hold nothing but the ground
            for (id, &(from, to)) in sc.tracks.iter().filter(|(id, _)| !id.starts_with('~')) {
                let (y0, h) = sc.item_pos[id];
                if from > 0 || !sc.tracks.values().any(|&(f2, _)| f2 > to) {
                    continue;
                }
                let x0 = to;
                for r in 0..h as i32 {
                    let y = sc.view_top as i32 + y0 + r - sc.scroll;
                    if y < sc.view_top as i32 || y >= (sc.view_top + sc.view_h) as i32 {
                        continue;
                    }
                    for x in 1 + x0..1 + x0 + COLUMNS_GAP {
                        let c = f.grid.get(x, y as u16).unwrap();
                        assert!(
                            c.sym.as_str(&mut [0; 4]) == " " && c.style.bg == Some(p.bg0),
                            "case {case} pane {w}: {id} painted the gap at {x},{y}\n{}",
                            f.grid.to_text()
                        );
                    }
                }
            }
            let seen = |s: &Scene, y: i32| y >= s.view_top as i32 && y < (s.view_top + s.view_h) as i32;

            // one column never paints the other: keep side `keep`, empty the other side's cells
            let cell_of = |id: &str| sc.cells.get(id).filter(|_| sc.tracks.contains_key(id)).map(|c| (c.col.clone(), c.idx));
            let screen = |s: &Scene, id: &str| s.view_top as i32 + s.item_pos[id].0 - s.scroll;
            for keep in 0..2 {
                let gone = |id: &str| sc.cells.get(id).is_some_and(|c| c.root && c.idx % 2 != keep) && sc.tracks.contains_key(id);
                let mut v = board.clone();
                blank_cells(&mut v, &gone);
                // the focus where it was, or on the emptied cell that held it
                let focus = sc.focus.as_ref().map(|fid| match cell_of(fid) {
                    Some((col, idx)) if idx % 2 != keep => {
                        sc.cells.iter().find(|(_, c)| c.root && c.col == col && c.idx == idx).map(|(id, _)| id.clone()).unwrap()
                    }
                    _ => fid.clone(),
                });
                let vdoc = cols_doc(v);
                let mut sv = Scene::new(&Config::default());
                sv.focus = focus;
                let fv = cols_frame(&mut sv, &vdoc, &View::default(), now, w, H);
                assert_eq!(sv.list_w, sc.list_w, "case {case} pane {w} keep {keep}: the list kept its width");
                let both = |e: &str| {
                    format!("case {case} pane {w} keep {keep}: {e}\nthe board:\n{}\nits other side emptied:\n{}", f.grid.to_text(), fv.grid.to_text())
                };
                // each kept item, cell for cell in its track
                for (id, _) in sc.item_pos.iter().filter(|(id, (_, h))| *h > 0 && cell_of(id).is_some_and(|(_, i)| i % 2 == keep)) {
                    let (from, to) = sc.tracks[id];
                    let Some(&(_, hv)) = sv.item_pos.get(id) else { panic!("{}", both(&format!("{id} went missing"))) };
                    assert_eq!((hv, sv.tracks.get(id)), (sc.item_pos[id].1, Some(&(from, to))), "{}", both(&format!("{id}'s height and track")));
                    let (ya, yv) = (screen(&sc, id), screen(&sv, id));
                    for r in (0..hv as i32).filter(|r| seen(&sc, ya + r) && seen(&sv, yv + r)) {
                        for x in 1 + from..1 + to {
                            let (a, b) = (f.grid.get(x, (ya + r) as u16), fv.grid.get(x, (yv + r) as u16));
                            assert!(a == b, "{}", both(&format!("{id} differs at {x},{} (row {r}): {a:?} against {b:?}", ya + r)));
                            compared += 1;
                        }
                    }
                }
                // beside a taller cell on the other side: ground, but for the sides of the boxes
                // around the block
                let mut rows: HashMap<(String, usize), Vec<i32>> = HashMap::new();
                for (id, &(y, h)) in sc.item_pos.iter() {
                    if let Some(c) = cell_of(id) {
                        rows.entry(c).or_default().extend(y..y + h as i32);
                    }
                }
                for ((col, idx), ys) in rows.iter().filter(|((_, i), _)| i % 2 == keep) {
                    let Some(other) = rows.get(&(col.clone(), idx ^ 1)) else { continue };
                    let root = sc
                        .cells
                        .iter()
                        .find(|(id, c)| c.root && &c.col == col && c.idx == *idx && sc.tracks.contains_key(*id))
                        .map(|(id, c)| (id, c.depth))
                        .unwrap();
                    let (from, to) = sc.tracks[root.0];
                    let chain = sc.boxes.get(root.0).map(|c| c.as_slice()).unwrap_or(&[]);
                    let k = chain.iter().position(|(_, d)| *d >= root.1).unwrap_or(chain.len());
                    let sides: Vec<u16> = box_place(&chain[..k], sc.list_w.saturating_sub(2)).3.iter().flat_map(|(_, l, r)| [*l, *r]).collect();
                    for y in other.iter().filter(|y| !ys.contains(y)) {
                        let sy = sc.view_top as i32 + y - sc.scroll;
                        if !seen(&sc, sy) {
                            continue;
                        }
                        for x in (from..to).filter(|x| !sides.contains(x)) {
                            let c = f.grid.get(1 + x, sy as u16).unwrap();
                            assert!(
                                c.sym.as_str(&mut [0; 4]) == " " && c.style.bg == Some(p.bg0),
                                "{}",
                                both(&format!("the cell beside {col}'s cell {} at {},{sy} is not ground: {c:?}", idx ^ 1, 1 + x))
                            );
                            compared += 1;
                        }
                    }
                }
            }
        }
        assert!(paired > 500, "the boards paired: {paired} items in columns");
        assert!(compared > 50_000, "cells compared with a side emptied: {compared}");
    }

    /// Two cards as the cells of a `columns` block: each a closed box in its own column, its
    /// four sides drawn, the shorter one closing under its last row while the taller runs on;
    /// and each folds to its one rule in its column while the other holds still.
    #[test]
    fn two_cards_side_by_side_each_close_on_four_sides() {
        let doc = cols_doc(json!({"id": "k", "rev": 1, "title": "k", "blocks": [
            {"type": "row", "id": "lead", "text": "before"},
            {"type": "columns", "id": "c", "children": [
                {"type": "section", "id": "A", "title": "Running", "variant": "card", "children": [
                    {"type": "row", "id": "a1", "text": "tables: rewriting the width solver"},
                    {"type": "row", "id": "a2", "text": "fold: shooting folded sections"}]},
                {"type": "section", "id": "B", "title": "Waits on you", "variant": "card", "children": [
                    {"type": "row", "id": "b1", "text": "tables wants to run tools/gallery"}]}]},
            {"type": "row", "id": "T", "text": "after"}]}));
        // the box of card `id`: its corners' columns, its top and bottom rows; and that its sides
        // stand on every row between
        let check = |sc: &Scene, g: &Grid, id: &str, from: u16, to: u16| -> (u16, u16) {
            let top = screen_y(sc, id) + sc.item_pos[id].1 - 1;
            let bottom = screen_y(sc, &format!("~end-{id}"));
            let left = (from..to).find(|&x| sym_at(g, x, top) == "╭").unwrap_or_else(|| panic!("{id}: no top-left corner\n{}", g.to_text()));
            let right = (from..to).rev().find(|&x| sym_at(g, x, top) == "╮").unwrap_or_else(|| panic!("{id}: no top-right corner\n{}", g.to_text()));
            assert_eq!((sym_at(g, left, bottom), sym_at(g, right, bottom)), ("╰".into(), "╯".into()), "{id}\n{}", g.to_text());
            for y in top + 1..bottom {
                assert_eq!((sym_at(g, left, y), sym_at(g, right, y)), ("│".into(), "│".into()), "{id} row {y}\n{}", g.to_text());
            }
            (top, bottom)
        };
        let mut sc = Scene::new(&Config::default());
        let f = cols_frame(&mut sc, &doc, &View::default(), 0.0, 80, 40);
        assert_eq!(sc.insets.get("A").map(|i| i.0), Some(0), "{}", f.grid.to_text());
        assert_eq!(sc.insets.get("B").map(|i| i.0), Some(40));
        let (at, ab) = check(&sc, &f.grid, "A", 1, 1 + 38);
        let (bt, bb) = check(&sc, &f.grid, "B", 1 + 40, 79);
        assert_eq!(at, bt, "both top borders on one line");
        assert!(bb < ab, "the shorter card closes under its own last row");
        assert_eq!(sc.item_pos["T"].0, sc.item_pos["~end-A"].0 + 1, "the next block under the taller");
        assert_eq!(sc.item_pos["A"].0, sc.item_pos["lead"].0 + 1 + 1, "an open box stands a row apart from the row above it");
        // folded, A is one rule in its column; B holds still
        let mut view = View::default();
        view.folds.insert("A".into(), true);
        let b = (sc.item_pos["B"], sc.item_pos["b1"]);
        let mut sc = Scene::new(&Config::default());
        let f = cols_frame(&mut sc, &doc, &view, 0.0, 80, 40);
        let ay = screen_y(&sc, "A") + sc.item_pos["A"].1 - 1;
        let rule: String = (1..1 + 38).map(|x| sym_at(&f.grid, x, ay)).collect::<String>().trim().to_string();
        assert!(
            rule.starts_with("──") && rule.ends_with("──") && rule.contains("Running"),
            "folded: one rule in its column: {rule:?}\n{}",
            f.grid.to_text()
        );
        assert_eq!(sc.item_pos["~end-A"].1, 0, "and no bottom border\n{}", f.grid.to_text());
        assert!((1..1 + 38).all(|x| sym_at(&f.grid, x, ay + 1) == " "), "nothing under it\n{}", f.grid.to_text());
        assert_eq!((sc.item_pos["B"], sc.item_pos["b1"]), b, "B held still");
        check(&sc, &f.grid, "B", 1 + 40, 79);
    }
}
