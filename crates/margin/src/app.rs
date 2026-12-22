//! `margin view`: the live pane, an app on vellum's run loop (`vellum::run`, `PaneApp` below).
//! The loop sleeps on the terminal, SIGWINCH and an inotify fd on the artifact's files; it wakes
//! for input, a file change, or the frame clock when something animates. With nothing live it
//! never wakes on its own (0 fps).

use crate::config::Config;
use crate::host::{Host, Selection};
use crate::scene::{Input, Scene};
use crate::select;
use crate::store::{Store, View};
use crate::util::epoch_now;
use crate::watch::{Fired, Inotify};
use serde_json::json;
use std::os::fd::RawFd;
use std::time::Instant;
use vellum::anim::Wake;
use vellum::grid::Grid;
use vellum::image::{kitty_probe, Reported};
use vellum::input::{Event, Key, MouseKind, Parser};
use vellum::plot::{Marks, Render};
use vellum::run::{App, Next, Redraw, Screen};
use vellum::term::{self, Modes, Size, Terminal};

struct Live {
    /// The store of the project this tab's board is in: the pane's own, or another project's
    /// under the same home. Everything this tab reads and writes (state, events, datasets, its
    /// view file) goes through it.
    st: Store,
    art: String,
    /// The tab as the pane's view file names it (tabs.rs): `art`, or `project:art` when the
    /// board is another project's.
    key: String,
    /// The board is another project's.
    foreign: bool,
    /// The board (or its whole project) is not there: the line the tab shows instead. Nothing is
    /// written to that project while this is set, so a mistyped name creates no directory.
    gone: Option<String>,
    /// What of the board could not be read at the last load: said on the first row, over what was
    /// last read well.
    damage: Option<String>,
    /// What this tab's files are changed since the watches were built (a missing board appeared,
    /// or went): the pane builds them again.
    rewatch: bool,
    cfg: Config,
    pane: String,
    view: View,
    /// The document as the pane shows it: the stored one, with the rows of any table bound to a
    /// dataset filled in (data.rs `expand`). Never written anywhere.
    doc: crate::doc::Doc,
    /// The document as stored.
    raw: crate::doc::Doc,
    /// The datasets this board reads, as last read; the reads are cached by file length and mtime.
    data: std::rc::Rc<crate::data::Snapshot>,
    data_cache: crate::data::Cache,
    /// A dataset's file changed (or the bindings, or the width) since `data` was read. Only the
    /// tab on screen reads again: a dataset appended to costs a tab out of view nothing.
    data_dirty: bool,
    data_ready: bool,
    /// The project's badge registry as this tab last registered its board's names in it
    /// (who.rs `register`): the slots `theme::assign` hands out before each of its frames.
    who: Vec<String>,
    /// The board reads at least one dataset. One that reads none sleeps through their changes.
    binds: bool,
    /// This tab is the one on screen, and the pane's width in cells (a plot asks for as many
    /// records as it has cells).
    on_screen: bool,
    cols: u16,
    state: crate::store::State,
    delivered: u64,
    unread: usize,
    last_seq: u64,
    scene: Scene,
    mouse: bool,
    focused: bool,
    quit: bool,
    visible_since: Option<f64>,
    last_seen_poll: f64,
    fresh_look: bool,
    activity: Vec<crate::store::Activity>,
    /// A mouse drag in progress: (start, current, moved). Selection is margin's own, because
    /// with mouse reporting on Zellij hands drags to the pane instead of selecting.
    drag: Option<((u16, u16), (u16, u16), bool)>,
    /// Vim-style keys: counts, `gg`, `zc`, `]]` (vellum::keymap; the table is `keys()`).
    keys: vellum::keymap::Keymap<Act>,
    /// A `/` search being typed, and the last one run (for n / N).
    search: Option<String>,
    last_search: String,
    /// Row notes (r3): review mode on, and what a reaction would land on.
    review: bool,
    target: Option<Target>,
    /// Toasts for this artifact, and when this pane first showed each (its clock starts then).
    toasts: Vec<crate::toast::Toast>,
    toast_seen: std::collections::HashMap<String, f64>,
    /// The view as last written to this pane's view file.
    saved: View,
    /// A key or click that is the pane's to carry out, not this tab's (switch tabs).
    pane_act: Option<PaneAct>,
    /// Actions the person fired from this pane and what became of each, by block id.
    sent: std::collections::HashMap<String, Sent>,
    /// The detail panel's block while the focus settles on it: (block, since when, pane clock).
    detail_at: Option<(String, f64)>,
    /// The block `<board>.detail` was last appended for (None: the panel is closed, or the tab
    /// went off screen; the next block it shows is asked about again).
    detail_sent: Option<String>,
    /// The table row the last click selected, and when: a second click within `DOUBLE_CLICK`
    /// seconds opens it.
    row_click: Option<(String, f64)>,
    /// More was asked for and a handler is registered to answer: what the panel says meanwhile.
    asked: Option<Asked>,
    /// the code its trails' stops cite, and when it was last compared with its files
    cited: (crate::stops::Cited, f64),
    /// The text selected in the pane and copied: it stays lit until Esc, the next press, or a
    /// frame that no longer shows that text there.
    picked: Option<Picked>,
    /// Which click of a run on one cell the last one was: the second selects, the third the line.
    clicks: vellum::select::Clicks,
    /// The section the last single click folded or unfolded: a double click takes that back,
    /// since its first click could not know a second was coming.
    fold_click: Option<String>,
}

/// A selection that was copied: its cells, the text they held then, when, and where it went
/// (`select::plain`'s answer, or `too long`).
struct Picked {
    range: vellum::select::Selection,
    /// The cells it may cover: the text columns, or the column of a `columns` block it began in.
    clip: vellum::layout::Rect,
    text: String,
    at: f64,
    how: &'static str,
}

/// How long the foot says what became of a fresh copy (seconds).
const COPIED_SECS: f64 = 1.5;

/// Does a double click on a table row or a timeline span with a target open it? False (sulin,
/// 2026-12-16: "as a default a double click should highlight and copy the text"): it copies the
/// cell like any other, and the row opens with Enter or a click on its open mark. True brings
/// back the double click that opens, and such rows then copy only by dragging.
const DOUBLE_CLICK_OPENS_ROWS: bool = false;

/// The cells a selection may cover: all but the gutter and the right margin, which are not text.
/// Does this block fold: a section, or a graph's node that holds others.
fn folds(b: Option<&crate::doc::Block>) -> bool {
    b.is_some_and(|b| b.kind == "section" || (b.kind == "node" && !b.children.is_empty()))
}

fn text_clip(g: &Grid) -> vellum::layout::Rect {
    vellum::layout::Rect::new(1, 0, g.w.saturating_sub(2), g.h)
}

/// The cells a selection that starts at `at` may cover: `text_clip`, cut to the column of a
/// side-by-side `columns` block when it starts in one (rule 8: it stays in that column).
fn sel_clip(g: &Grid, scene: &crate::scene::Scene, at: (u16, u16)) -> vellum::layout::Rect {
    match scene.track_at(at.0, at.1) {
        Some(r) => text_clip(g).intersect(r),
        None => text_clip(g),
    }
}

/// A `<board>.detail` some handler will be run for: the block, when (epoch seconds), and what
/// the block and the datasets it reads looked like then. A change to either is the answer.
struct Asked {
    id: String,
    at: f64,
    hash: u64,
    sets: Vec<(String, Option<u64>, usize)>,
}

/// The pane says `<board>.shown` again when it regains the terminal focus after this long away
/// (seconds): what it shows may be old, and a provider can refresh it.
pub const REFOCUS_SECS: f64 = 60.0;
/// `<board>.detail` is appended for a block once the detail panel has stayed on it this long
/// (seconds): arrowing through rows asks about the row where the focus rests, not each one passed.
pub const DETAIL_SETTLE: f64 = 0.3;
/// How long the detail panel says "asked for more" before it says "no answer yet" (seconds).
pub const ASKED_SECS: f64 = 10.0;
/// How often a pane compares the code its trails cite with the files (seconds): their times are
/// read then, their text only when a time moved.
const CITED_EVERY: f64 = 3.0;

/// An action fired on a row, until its note on the row goes: the event it appended (or why it
/// was refused), when, the row's content then (a row that changes has been dealt with), and
/// when the pane first saw the event taken.
struct Sent {
    seq: u64,
    kind: String,
    at: f64,
    hash: u64,
    refused: Option<String>,
    taken_at: Option<f64>,
}

/// Two clicks on a table row this close together (seconds) are a double click.
const DOUBLE_CLICK: f64 = 0.45;

/// How long a row says `sent` before the pane asks who took the event.
const SENT_GRACE: f64 = 1.5;
/// How long a handler that exists may leave an event unread before the row says what it waits on.
const SENT_LATE: f64 = 5.0;
/// How long the note stays once the event was taken and the row has not changed: a follow-up
/// event may still update the row.
const SENT_AFTER: f64 = 10.0;
/// How long a row says `nothing handles <name>` when the row does not change.
const SENT_NOBODY: f64 = 60.0;

/// The note for an event its handlers have left unread past SENT_LATE: `late` is each handler
/// whose cursor is behind the event, with its status file. The warning is for a daemon that is
/// not running; a running one is working on the event or has it queued, and the note says which.
fn late_note(daemon_up: bool, late: &[(String, Option<crate::handler::Status>)]) -> (String, bool) {
    if !daemon_up {
        return ("→ sent · nothing has picked this up · margin daemon status".to_string(), true);
    }
    let state = |want: &str| {
        late.iter().find(|(_, s)| s.as_ref().is_some_and(|s| if want == "running" { !s.run_started.is_empty() } else { s.state == want }))
    };
    if let Some((n, _)) = state("running") {
        return (format!("→ sent · {n} is running"), false);
    }
    if let Some((n, _)) = state("retrying") {
        return (format!("→ sent · {n} failed, retrying · margin handler ls"), true);
    }
    (format!("→ sent · waiting on {}", late.first().map(|(n, _)| n.as_str()).unwrap_or("its handler")), false)
}

/// What a tab hands up to the pane.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PaneAct {
    /// `gt`, and `gT`: that many tabs on or back, wrapping.
    Next(u32),
    Prev(u32),
    /// `3gt` or a click: that tab, counted from 0.
    Go(usize),
}

/// A click on the tab bar (`mg:tab/2`, `mg:tab/prev`, `mg:tab/next`) as the pane's action.
fn tab_act(tok: &str) -> Option<PaneAct> {
    match tok.strip_prefix("mg:tab/")? {
        "prev" => Some(PaneAct::Prev(1)),
        "next" => Some(PaneAct::Next(1)),
        n => n.parse().ok().map(PaneAct::Go),
    }
}

/// What a tab says when its board, in another project, is not there: one line naming what is
/// missing.
fn missing_line(st: &Store, art: &str) -> String {
    if st.dir().is_dir() {
        format!("no board {art:?} in project {}: this tab shows it once it exists", st.project)
    } else {
        format!("no project {:?} in {}: this tab shows its board {art} once it exists", st.project, st.home.display())
    }
}

/// The document a tab shows in place of a missing board. Never written anywhere.
fn missing_doc(art: &str, why: &str) -> crate::doc::Doc {
    serde_json::from_value(json!({"id": art, "title": art, "blocks": [{"type": "text", "id": "missing", "text": why}]}))
        .expect("a text block is a document")
}

fn store_like(st: &Store) -> Store {
    Store { home: st.home.clone(), project: st.project.clone(), author: st.author.clone(), now: st.now, cwd: None }
}

/// What a reaction lands on in review mode: a row, and the text sulin selected in it (empty for
/// the whole row). `cells` is the selection to keep tinted; `pills` the reaction buttons drawn
/// for it, as (x, y, width, reaction).
struct Target {
    row: String,
    quote: String,
    cells: Vec<(u16, u16, u16)>,
    pills: Vec<(u16, u16, u16, &'static str)>,
}

/// The pills, in order; on a todo only why and disagree (skip already says "don't do this").
fn reactions(kind: &str) -> &'static [(&'static str, &'static str)] {
    if kind == "todo" {
        &[("? why", "why"), ("✗ disagree", "disagree")]
    } else {
        &[("+ more", "more"), ("− less", "less"), ("✓ keep", "keep"), ("✗ disagree", "disagree"), ("? why", "why")]
    }
}

/// What a key does in the pane. Contextual ones (Activate, a digit's pick) depend on the focused component.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    SortNext,
    SortFlip,
    Down,
    Up,
    Top,
    Bottom,
    HalfDown,
    HalfUp,
    PageDown,
    PageUp,
    NextSection,
    PrevSection,
    NextChange,
    PrevChange,
    FoldClose,
    FoldOpen,
    FoldToggle,
    FoldAll,
    UnfoldAll,
    Search,
    SearchNext,
    SearchPrev,
    Activate,
    Strike,
    Approve,
    Reject,
    Help,
    Mouse,
    Quit,
    Review,
    Ids,
    Stop,
    Own,
    TabNext,
    TabPrev,
    HeadFold,
    SubNext,
    SubPrev,
    Detail,
    DetailDown,
    DetailUp,
}

/// The pane's bindings, vim's names where vim has one. `1-9` on a question picks an option
/// (handled before the table, since a count would otherwise eat the digit).
///
/// The table is compiled in, so a binding that does not parse is a mistake in `bindings()`,
/// not in anyone's config: `the_pane_bindings_all_parse` fails on it before a build ships, and
/// the panic names the binding and the bad name (vellum's `KeyError`). A config that lets a
/// user write bindings shows that same error as a message, never a panic.
fn keys() -> vellum::keymap::Keymap<Act> {
    vellum::keymap::Keymap::new(&bindings()).unwrap_or_else(|e| panic!("margin's key table: {e}"))
}

/// The characters a board's own actions can never use as their key (doc.rs `parse_actions`
/// refuses them at write time): moving the focus (`j`, `k`, `g` and `G`; `g` also begins `gg`
/// and the tab keys `gt` / `gT`), `q`, `?`, `/`, and the digits (a count, a question's pick).
/// Esc, Enter, Tab, Space and the arrows are not characters an action can name at all. Every
/// other key the pane binds is the board's to take: where an action declares it, the action
/// wins (`Live::try_action` runs before the binding table); elsewhere the pane's meaning holds.
pub fn reserved_keys() -> Vec<char> {
    let mut v = vec!['j', 'k', 'g', 'G', 'q', '?', '/'];
    v.extend('0'..='9');
    v
}

/// The reserved keys as an error names them.
pub const RESERVED_TEXT: &str = "j k g G q ? / and the digits";

fn bindings() -> Vec<(&'static str, Act)> {
    use Act::*;
    vec![
        ("j", Down),
        ("<Down>", Down),
        ("k", Up),
        ("<Up>", Up),
        ("gg", Top),
        ("<Home>", Top),
        ("G", Bottom),
        ("<End>", Bottom),
        ("<C-d>", HalfDown),
        ("<C-u>", HalfUp),
        ("<C-f>", PageDown),
        ("<C-b>", PageUp),
        ("<PageDown>", PageDown),
        ("<PageUp>", PageUp),
        ("]]", NextSection),
        ("[[", PrevSection),
        ("}", NextSection),
        ("{", PrevSection),
        // vim's diff-mode names: the next and previous change since he last looked
        ("]c", NextChange),
        ("[c", PrevChange),
        ("zc", FoldClose),
        ("h", FoldClose),
        ("zo", FoldOpen),
        ("l", FoldOpen),
        ("za", FoldToggle),
        ("zM", FoldAll),
        ("zR", UnfoldAll),
        // the pinned head: wrapped, or folded to one row a line
        ("zh", HeadFold),
        // a tabs component: the next and previous of its tabs, from its strip or anything in it
        ("]t", SubNext),
        ("[t", SubPrev),
        ("/", Search),
        ("n", SearchNext),
        ("N", SearchPrev),
        ("<CR>", Activate),
        ("<Space>", Activate),
        ("x", Strike),
        ("a", Approve),
        ("r", Reject),
        ("?", Help),
        ("m", Mouse),
        ("q", Quit),
        ("<C-c>", Quit),
        ("c", Review),
        ("i", Ids),
        ("S", Stop),
        ("o", Own),
        // vim's tab pages: gt and gT step and wrap, 3gt goes to the third
        // the arrows switch top-level tabs (h and l fold, as before)
        ("gt", TabNext),
        ("gT", TabPrev),
        ("<Right>", TabNext),
        ("<Left>", TabPrev),
        // the detail panel: d opens and closes it, J and K scroll it (j and k move the list)
        ("d", Detail),
        ("J", DetailDown),
        ("K", DetailUp),
        // on a table's row: sort the table by its next column, and turn the sort round
        ("s", SortNext),
        ("gs", SortFlip),
    ]
}

impl Live {
    /// One artifact as this pane shows it: its document, the pane's view of it, and its scene.
    fn open(st: &Store, art: &str, cfg: &Config, pane: &str, mouse: bool, focused: bool) -> Result<Live, String> {
        Ok(Live::build(st, art, st.load(art)?, cfg, pane, mouse, focused))
    }

    /// A tab by its view-file entry, seen from the pane's own store `own`: `board`, or
    /// `project:board`. A board of another project that is not there opens all the same, as a
    /// tab that says what is missing; it fills in when the board appears.
    fn open_tab(own: &Store, entry: &str, cfg: &Config, pane: &str, mouse: bool, focused: bool) -> Result<Live, String> {
        let (st, art) = crate::tabs::store_for(own, entry);
        if st.project == own.project {
            return Live::open(own, &art, cfg, pane, mouse, focused);
        }
        let mut l = match st.load(&art) {
            Ok(doc) => Live::build(&st, &art, doc, cfg, pane, mouse, focused),
            Err(_) if !st.exists(&art) => {
                let why = missing_line(&st, &art);
                let mut l = Live::build(&st, &art, missing_doc(&art, &why), cfg, pane, mouse, focused);
                l.gone = Some(why);
                l
            }
            Err(e) => return Err(e),
        };
        l.key = entry.to_string();
        l.foreign = true;
        Ok(l)
    }

    fn build(st: &Store, art: &str, doc: crate::doc::Doc, cfg: &Config, pane: &str, mouse: bool, focused: bool) -> Live {
        let saved = st.view(art, pane);
        let mut view = saved.clone();
        if view.seen_at.is_empty() {
            view.seen_at = crate::util::rfc3339(cfg.wall());
        }
        let mut scene = Scene::new(cfg);
        // a focus the view file names inside a section of a `tabs` block that is not on show
        // (written from outside the pane) brings that section on show
        if let Some(f) = view.focus.clone() {
            crate::scene::show_in_tabs(&doc, &mut view, &f);
        }
        scene.restore(&view);
        let who = crate::who::register(st, &doc, &[]).unwrap_or_default();
        Live {
            last_seq: st.last_seq(),
            st: store_like(st),
            art: art.to_string(),
            key: art.to_string(),
            foreign: false,
            gone: None,
            damage: None,
            rewatch: false,
            cfg: cfg.clone(),
            pane: pane.to_string(),
            view,
            raw: doc.clone(),
            doc,
            data: Default::default(),
            data_cache: Default::default(),
            data_dirty: true,
            data_ready: false,
            who,
            binds: false,
            on_screen: false,
            cols: 80,
            state: Default::default(),
            delivered: 0,
            unread: 0,
            scene,
            mouse,
            focused,
            quit: false,
            visible_since: None,
            last_seen_poll: -10.0,
            fresh_look: false,
            activity: Vec::new(),
            drag: None,
            keys: keys(),
            search: None,
            last_search: String::new(),
            review: false,
            target: None,
            toasts: Vec::new(),
            toast_seen: Default::default(),
            saved,
            pane_act: None,
            sent: Default::default(),
            detail_at: None,
            detail_sent: None,
            row_click: None,
            picked: None,
            clicks: Default::default(),
            fold_click: None,
            asked: None,
            cited: Default::default(),
        }
    }

    /// A passive event about this tab's board, in its own project's log. Nothing while the
    /// board is missing: there is no board for it to be about.
    fn view_log(&self, kind: &str, value: serde_json::Value) {
        if self.gone.is_none() {
            let _ = self.st.log(&self.art, "", kind, value, "pane");
        }
    }

    /// Write the view file when the view, the focus or the scroll anchor changed since the last write.
    fn persist(&mut self) {
        if self.unsaved() {
            self.save_view();
        }
    }

    fn unsaved(&self) -> bool {
        self.view != self.saved || self.scene.focus != self.view.focus || self.scene.anchor.as_ref().map(|a| &a.0) != self.view.anchor.as_ref()
    }

    /// Read the datasets this board is bound to (tail-bounded and cached: data.rs) and fill the
    /// bound tables' rows. Nothing here is a change to the document: the scene reconciles the
    /// rows by id without a change bar or an unseen count. True when the content changed.
    fn refresh_data(&mut self) -> bool {
        self.data_dirty = false;
        self.data_ready = true;
        let wants = crate::data::wants(&self.raw, self.cols);
        self.binds = !wants.is_empty();
        let mut snap = crate::data::Snapshot::load(&self.st, &wants, &mut self.data_cache);
        if snap.same(&self.data) {
            return false;
        }
        snap.gen = crate::data::next_gen();
        self.data = std::rc::Rc::new(snap);
        self.doc = self.shown();
        self.register_who();
        true
    }

    /// Put the names the board draws in its project's badge registry, when one is new to this
    /// tab: on every load and reload, never during a frame.
    fn register_who(&mut self) {
        if let Some(who) = crate::who::register(&self.st, &self.doc, &self.who) {
            self.who = who;
        }
    }

    /// Before a frame of this tab, the one on screen: read its datasets again when one changed
    /// and the pace allows, and make them the ones components draw from. A change that came too
    /// soon after the last data frame waits: the time it is due is returned, for a wake-up.
    fn data_step(&mut self, pace: &mut crate::data::Pace, t: f64, wall: f64) -> Option<f64> {
        let mut due = None;
        if self.data_dirty {
            let hold = pace.hold(t);
            if hold > 0.0 {
                due = Some(t + hold);
            } else {
                self.refresh_data();
                pace.drew(t);
            }
        }
        self.show_data(wall);
        due
    }

    /// The datasets have never been read (a tab that has not drawn yet).
    fn data_dirty_first(&self) -> bool {
        !self.data_ready
    }

    /// Make this tab's datasets the ones components draw from, and mark what is bound to an
    /// overdue one. Before every frame of this tab.
    fn show_data(&mut self, wall: f64) {
        crate::data::install(self.data.clone());
        crate::theme::assign(&self.who);
        self.scene.data_gen = self.data.gen;
        let stale = self.data.stale(wall);
        self.scene.stale_data = if stale.is_empty() {
            Default::default()
        } else {
            crate::data::bound_ids(&self.doc)
                .into_iter()
                .filter_map(|(id, set)| stale.get(&set).map(|why| (id, (set.clone(), why.clone()))))
                .collect()
        };
    }

    /// The document as drawn: the board with its datasets' rows in, and over it, while a file of
    /// the board does not read, one line that says so.
    fn shown(&self) -> crate::doc::Doc {
        let mut d = crate::data::expand(&self.raw, &self.data);
        if let Some(why) = &self.damage {
            let text = format!("**Damaged:** {why}. Below is what was last read well.");
            let b = json!({"type": "text", "id": "margin-damage", "style": "warn", "text": text});
            d.blocks.insert(0, serde_json::from_value(b).expect("a text block"));
        }
        d
    }

    fn reload(&mut self, now: f64) {
        // the board composed (store.rs): the layout and each owner's file, each read again only
        // when that file changed. An owner's write leaves the board's rev (the layout's) where it
        // was and moves its own, in `owned`
        let damage = self.damage.take();
        let mut owner_wrote = false;
        match self.st.load(&self.art) {
            Ok(d) => {
                owner_wrote = d.rev == self.raw.rev && d.owned != self.raw.owned;
                self.raw = d;
                self.rewatch |= self.gone.take().is_some();
            }
            // another project's board that is not there (never was, or was removed): the tab
            // says so. A file caught mid-write keeps what the tab had
            Err(_) if self.foreign && !self.st.exists(&self.art) => {
                let why = missing_line(&self.st, &self.art);
                if self.gone.as_ref() != Some(&why) {
                    self.raw = missing_doc(&self.art, &why);
                    self.gone = Some(why);
                    self.rewatch = true;
                }
            }
            Err(_) if !self.st.exists(&self.art) => {}
            // files are renamed into place whole, so one that does not parse stays that way
            Err(e) => self.damage = Some(e),
        }
        match self.st.state_read(&self.art) {
            Ok(s) => self.state = s,
            // the decisions stay as last read: an empty state would show every finished step undone
            Err(e) => {
                self.damage.get_or_insert(e);
            }
        }
        // the tab on screen reads its datasets with the document (a binding added by this
        // revision draws at once); a tab out of view keeps the rows it had until it is shown.
        // The first load always reads, so opening a pane animates nothing in
        let gen = self.data.gen;
        if self.on_screen || !self.data_ready {
            self.refresh_data();
        } else {
            self.data_dirty = true;
        }
        // the scene and the table layouts take a new look at a document on a new rev or a new
        // data generation. An owner's rows changed on the same rev, so they get a generation:
        // the scene then reconciles them by id as content (change bars, the unseen count), which
        // is what tells them from a dataset's rows
        if (owner_wrote || damage != self.damage) && self.data.gen == gen {
            self.data = std::rc::Rc::new(crate::data::Snapshot { sets: self.data.sets.clone(), gen: crate::data::next_gen() });
        }
        self.doc = self.shown();
        self.register_who();
        self.scene.data_gen = self.data.gen;
        // who is working on this board, through the seam (consumer.rs): nobody, unless a
        // consumer's session keeps it
        // (the pane's own project only: a consumer's sessions are not followed into another)
        let who = if self.foreign { Default::default() } else { crate::consumer::on_board(&self.st, &self.art, self.cfg.wall()) };
        // handed to the session this board's answers go to: another session of the project having
        // read the log says nothing of that one
        self.delivered = who.handed.unwrap_or_else(|| self.st.delivered_max());
        self.activity = self.scene.present(who);
        self.scene.stopped = self.st.stopped();
        self.scene.stale = crate::owner::stale_on(&self.st, &self.art, self.cfg.wall());
        self.toasts = crate::toast::load(&self.st, &self.art);
        // only what is new to Claude or to this pane: never the whole log on every reload
        let evs = self.st.events_since(self.delivered.min(self.last_seq));
        self.unread = evs.iter().filter(|e| e.artifact == self.art && crate::store::is_decision(e) && e.seq > self.delivered).count();
        // a selection that reached margin through Zellij flashes the token it came from; a fold
        // token toggles the fold here (the pane's own keys and clicks fold directly)
        let fresh: Vec<_> = evs.iter().filter(|e| e.seq > self.last_seq && e.artifact == self.art).cloned().collect();
        for e in &fresh {
            if e.via == "select" {
                self.scene.flash(&e.id, now);
            }
            if e.kind == "fold" && e.value.is_null() {
                self.toggle_fold(&e.id, None, false);
            }
        }
        self.last_seq = evs.last().map(|e| e.seq).unwrap_or(self.last_seq);
        // reconcile here, not only in the next frame: a tab out of view draws no frames, and its
        // badge counts the changes this finds
        self.scene.set_doc(&self.doc, &self.state, now, self.cfg.motion());
    }

    fn save_view(&mut self) {
        if self.gone.is_some() {
            return;
        }
        self.view.focus = self.scene.focus.clone();
        self.view.anchor = self.scene.anchor.as_ref().map(|a| a.0.clone());
        self.view.anchor_off = self.scene.anchor.as_ref().map(|a| a.1).unwrap_or(0);
        self.st.save_view(&self.art, &self.pane, &self.view);
        self.saved = self.view.clone();
    }

    fn mark_seen(&mut self, now: f64) {
        let ids = self.scene.retained.mark_seen(now);
        self.fresh_look = true;
        if !ids.is_empty() {
            self.view.seen_rev = self.doc.rev;
            self.view_log("seen", json!({"rev": self.doc.rev, "ids": ids}));
        }
    }

    fn decide(&mut self, id: &str, kind: &str, v: serde_json::Value, now: f64) {
        match self.st.decide(&self.art, id, kind, v, "key", None) {
            Ok(_) => {
                self.scene.flash(id, now);
                self.reload(now);
            }
            Err(e) => select::log_line(&format!("key decide: {e}")),
        }
    }

    /// Ask for a talk about a block, or take the asking back: what its `mg:talk` button does.
    fn talk(&mut self, id: &str, now: f64) {
        let tok = select::Token { verb: "talk".into(), artifact: None, id: id.into(), value: None };
        if select::apply_in(&self.st, &self.art, &tok, "key", &self.cfg).is_ok() {
            self.scene.flash(id, now);
            self.reload(now);
        }
    }

    /// Fire an action on a block (`id` empty: the board): append its event and note it on the
    /// row. The pane runs nothing: whichever handler is registered for the event's name does
    /// the work, and `sent_notes` says on the row what became of it.
    fn fire(&mut self, id: &str, action: &str, via: &str, now: f64) {
        let hash = self.doc.find(id).map(|b| b.hash()).unwrap_or(0);
        let r = self.st.act(&self.art, id, action, None, crate::who::HUMAN, via);
        let s = match r {
            Ok(e) => Sent { seq: e.seq, kind: e.kind, at: self.cfg.wall(), hash, refused: None, taken_at: None },
            Err(e) => {
                select::log_line(&format!("action {action} on {id}: {e}"));
                Sent { seq: 0, kind: format!("{}.{action}", self.art), at: self.cfg.wall(), hash, refused: Some(e), taken_at: None }
            }
        };
        self.sent.insert(id.to_string(), s);
        self.scene.flash(id, now);
        self.sent_notes(self.cfg.wall());
    }

    /// The key `c` with the focus where it is: fire the action that declares it, if one does.
    fn action_key(&mut self, c: char, now: f64) -> bool {
        let focus = self.scene.focus.clone();
        match self.doc.actions_for(focus.as_deref()).into_iter().find(|a| a.key == c) {
            Some(a) => {
                self.fire(focus.as_deref().unwrap_or(""), &a.name, "key", now);
                true
            }
            None => false,
        }
    }

    /// A key press as an action of the focused block, checked before the pane's binding table:
    /// an action that declares a key the pane binds too (`o`, `d`, `x` …) wins where it is
    /// declared. Not while a key sequence is under way (`z` then `c` is the pane's `zc` even on a
    /// block with an action on `c`); a count typed before the key is dropped.
    fn try_action(&mut self, k: Key, ctrl: bool, now: f64) -> bool {
        let Key::Char(c) = k else { return false };
        if ctrl || !self.keys.pending().chars().all(|p| p.is_ascii_digit()) || !self.action_key(c, now) {
            return false;
        }
        self.keys.reset();
        self.scene.pending_keys = self.keys.pending();
        true
    }

    /// What each fired action's row says now (scene.sent), from the handler registry, the
    /// cursors, and (for a late event) the daemon's lock and the handlers' status files. The
    /// note stays until the row is updated:
    /// - nothing once the row's content changed: whoever handled the event wrote the row;
    /// - `→ sent` at first, and while a registered handler has had less than SENT_LATE seconds;
    /// - past SENT_LATE with the event unread by a handler registered for it (`late_note`):
    ///   `→ sent · <handler> is running`, `→ sent · waiting on <handler>`, a warning when the
    ///   handler is retrying after a failure, and `nothing has picked this up` when the daemon
    ///   is not running. None of these times out: the note goes when the row changes;
    /// - once the event was taken (every handler registered for its name has moved its cursor
    ///   past it, or, with no handler, some other named cursor has: an outside tool following
    ///   the log) and the row is as it was: `→ sent` for SENT_AFTER seconds more, in case a
    ///   follow-up event updates the row, then nothing (an action such as opening a browser
    ///   changes no row);
    /// - `nothing handles <name>` when no handler is registered for the name and nothing took
    ///   it, until the row changes or SENT_NOBODY seconds pass.
    ///
    /// True while a note is on show (the pane then comes back to look again).
    fn sent_notes(&mut self, wall: f64) -> bool {
        if self.sent.is_empty() {
            self.scene.sent.clear();
            return false;
        }
        let reg = crate::handler::Registry::load(&self.st.dir());
        let mut notes = std::collections::HashMap::new();
        let (st, doc) = (&self.st, &self.doc);
        // asked once a look, and only when some event is late
        let mut daemon_up: Option<bool> = None;
        self.sent.retain(|id, s| {
            let age = wall - s.at;
            if let Some(why) = &s.refused {
                notes.insert(id.clone(), (why.clone(), true));
                return age < 6.0;
            }
            if doc.find(id).map(|b| b.hash() != s.hash).unwrap_or(!id.is_empty()) {
                return false;
            }
            let hs: Vec<&crate::handler::Handler> = reg.for_kind(&s.kind).into_iter().filter(|h| !h.paused).collect();
            let behind: Vec<&crate::handler::Handler> =
                hs.iter().copied().filter(|h| !st.cursor(&h.cursor()).map(|c| c >= s.seq).unwrap_or(false)).collect();
            let taken = if hs.is_empty() { st.outside_cursor_passed(s.seq) } else { behind.is_empty() };
            if taken {
                let since = *s.taken_at.get_or_insert(wall);
                if wall - since >= SENT_AFTER {
                    return false;
                }
                notes.insert(id.clone(), ("→ sent".to_string(), false));
                return true;
            }
            s.taken_at = None;
            let note = match (hs.is_empty(), age) {
                (_, a) if a < SENT_GRACE => ("→ sent".to_string(), false),
                (true, a) if a < SENT_NOBODY => (format!("nothing handles {} · margin doctor", s.kind), true),
                (true, _) => return false,
                (false, a) if a < SENT_LATE => ("→ sent".to_string(), false),
                (false, _) => {
                    let up = *daemon_up.get_or_insert_with(|| crate::daemon::running(st).is_some());
                    let late: Vec<_> = behind.iter().map(|h| (h.name.clone(), crate::handler::read_status(st, &h.name))).collect();
                    late_note(up, &late)
                }
            };
            notes.insert(id.clone(), note);
            true
        });
        self.scene.sent = notes;
        !self.sent.is_empty()
    }

    /// How soon to look at the notes again (seconds): often while one is young, since it is
    /// about to change; seldom once every note is waiting on a handler or the row.
    fn sent_pace(&self, wall: f64) -> f64 {
        if self.sent.values().any(|s| wall - s.at < SENT_LATE + 1.0 || s.taken_at.is_some()) {
            0.5
        } else {
            2.0
        }
    }

    /// The view event `<board>.detail`: appended once the detail panel has stayed on a block for
    /// `DETAIL_SETTLE`, with the block's id and the snapshot an action carries. The pane fetches
    /// nothing: a handler registered for the name may answer by writing the block or a dataset.
    /// Returns when to look again (pane clock) while a block waits out the settle time.
    fn detail_step(&mut self, t: f64, wall: f64) -> Option<f64> {
        if self.gone.is_some() {
            return None;
        }
        let focus = self.scene.focus.clone().filter(|f| self.view.detail && self.doc.find(f).is_some());
        let Some(f) = focus else {
            (self.detail_at, self.detail_sent) = (None, None);
            return None;
        };
        if self.detail_sent.as_deref() == Some(f.as_str()) {
            self.detail_at = None;
            return None;
        }
        let since = match &self.detail_at {
            Some((id, since)) if *id == f => *since,
            _ => {
                self.detail_at = Some((f.clone(), t));
                t
            }
        };
        if t - since < DETAIL_SETTLE {
            return Some(since + DETAIL_SETTLE);
        }
        let kind = format!("{}.detail", self.art);
        let (value, hash) = self.doc.find(&f).map(|b| (crate::store::snapshot(b), b.hash())).unwrap_or_default();
        self.asked = None;
        match self.st.log(&self.art, &f, &kind, value, "pane") {
            // only a handler that will be run for it makes the panel say it asked
            Ok(_) if self.st.handled(&kind) => self.asked = Some(Asked { sets: self.bound_sets(&f), id: f.clone(), at: wall, hash }),
            Ok(_) => {}
            Err(e) => select::log_line(&format!("{kind} on {f}: {e}")),
        }
        (self.detail_at, self.detail_sent) = (None, Some(f));
        None
    }

    /// The datasets block `id` reads, as this tab last read them: name, last change, records.
    fn bound_sets(&self, id: &str) -> Vec<(String, Option<u64>, usize)> {
        crate::data::bound_ids(&self.doc)
            .into_iter()
            .filter(|(i, _)| i == id)
            .map(|(_, name)| {
                let set = self.data.sets.get(&name).and_then(|r| r.as_ref().ok());
                (set.and_then(|s| s.changed).map(f64::to_bits), set.map(|s| s.records.len()).unwrap_or(0), name)
            })
            .map(|(changed, n, name)| (name, changed, n))
            .collect()
    }

    /// The detail panel's line about what was asked (detail.rs `set_note`), before every frame
    /// of this tab: "asked for more" until the block or a dataset it reads changes, "no answer
    /// yet" from `ASKED_SECS` on, nothing once the panel closes. Never waits: it compares what
    /// the tab already holds. Returns when the wording changes (epoch seconds).
    fn asked_note(&mut self, wall: f64) -> Option<f64> {
        let open = self
            .asked
            .as_ref()
            .map(|a| self.view.detail && self.doc.find(&a.id).map(|b| b.hash() == a.hash).unwrap_or(false) && self.bound_sets(&a.id) == a.sets)
            .unwrap_or(false);
        if !open {
            self.asked = None;
            crate::detail::set_note(None);
            return None;
        }
        let a = self.asked.as_ref().unwrap();
        let waiting = wall - a.at < ASKED_SECS;
        crate::detail::set_note(Some((a.id.clone(), if waiting { crate::detail::ASKED } else { crate::detail::NO_ANSWER })));
        waiting.then_some(a.at + ASKED_SECS)
    }

    /// A key or a paste while a card is being typed into (entry.rs): the card's controls take
    /// it, whatever it is, so nothing typed into a field is one of the pane's keys. Enter sends
    /// (Alt-Enter in a box of several rows; on a form, Enter on its button)
    /// the answer as his decision (kind `answer`: the text, or a form's values by key); Esc
    /// leaves the field with its draft kept. False when no card is being typed into: the event
    /// is the pane's.
    fn typed(&mut self, ev: &Event, now: f64) -> bool {
        let Some(id) = self.scene.entry.typing().map(String::from) else { return false };
        // typing lasts while its card holds the focus on a board that is here
        if self.gone.is_some() || self.scene.focus.as_deref() != Some(id.as_str()) {
            self.scene.entry.leave();
            return false;
        }
        match self.scene.entry.handle(ev, now) {
            vellum::controls::Reply::Submit => {
                if let Some(v) = self.scene.entry.value(&id) {
                    self.scene.entry.sent(&id);
                    self.decide(&id, "answer", v, now);
                }
            }
            vellum::controls::Reply::Cancel => self.scene.entry.leave(),
            _ => {}
        }
        true
    }

    /// Start typing into the card of `id` (a question answered by typing): from its draft, or
    /// from the answer he already sent, so sending again corrects it.
    fn type_into(&mut self, id: &str) {
        let Some(b) = self.doc.find(id) else { return };
        let prev = self.state.decisions.get(id).filter(|d| d.kind == "answer").map(|d| d.value.clone());
        if self.scene.entry.start(b, prev.as_ref()) {
            self.scene.focus = Some(id.to_string());
        }
    }

    fn key(&mut self, k: Key, ctrl: bool, now: f64, screen: &mut Screen) {
        // a tab whose board is missing has nothing to act on: only the pane's keys work
        if self.gone.is_some() {
            let counted = self.keys.pending().starts_with(|c: char| c.is_ascii_digit());
            let fed = self.keys.feed(vellum::keymap::Press { key: k, ctrl }, now);
            self.scene.pending_keys = self.keys.pending();
            match fed {
                vellum::keymap::Fed::Act(Act::TabNext, n) if counted => self.pane_act = Some(PaneAct::Go(n as usize - 1)),
                vellum::keymap::Fed::Act(Act::TabNext, _) => self.pane_act = Some(PaneAct::Next(1)),
                vellum::keymap::Fed::Act(Act::TabPrev, n) => self.pane_act = Some(PaneAct::Prev(n)),
                vellum::keymap::Fed::Act(Act::Quit, _) => self.quit = true,
                vellum::keymap::Fed::Act(Act::Help, _) => self.scene.help_open = !self.scene.help_open,
                _ => {}
            }
            return;
        }
        if self.search.is_some() {
            self.search_key(k);
            return;
        }
        // in review mode a reaction key notes the selection, or the focused row
        if self.review && !ctrl {
            let r = match k {
                Key::Char('+') => Some("more"),
                Key::Char('-') => Some("less"),
                Key::Char('=') => Some("keep"),
                Key::Char('!') => Some("disagree"),
                Key::Char('?') => Some("why"),
                Key::Esc => {
                    if self.target.take().is_none() {
                        self.set_review(false);
                    }
                    return;
                }
                _ => None,
            };
            if let Some(r) = r {
                let (row, quote) = match &self.target {
                    Some(t) => (t.row.clone(), t.quote.clone()),
                    None => match self.scene.focus.clone() {
                        Some(f) => (f, String::new()),
                        None => return,
                    },
                };
                self.react(&row, &quote, r, now);
                return;
            }
        }
        let focus = self.scene.focus.clone();
        let fb = focus.as_ref().and_then(|f| self.doc.find(f)).cloned();
        let kind = fb.as_ref().map(|b| b.kind.as_str()).unwrap_or("").to_string();
        // a digit on a question picks an option, unless a count or sequence is under way
        if let (Key::Char(c @ '1'..='9'), false, true, true) = (k, ctrl, kind == "question", self.keys.pending().is_empty()) {
            let b = fb.unwrap();
            if let Some(o) = b.strs("options").get(c as usize - '1' as usize) {
                self.decide(&b.id, "pick", json!(o), now);
            }
            return;
        }
        // a key one of the focused block's actions declares: before the pane's own bindings, so
        // an action that takes a key the pane binds wins on its block
        if self.try_action(k, ctrl, now) {
            return;
        }
        // on a question with answers `t` is the card's last row: talk about it first, or never mind
        let talks = kind == "question" && fb.as_ref().is_some_and(|b| crate::entry::shape(b).is_none());
        if let (Key::Char('t'), false, true, true) = (k, ctrl, talks, self.keys.pending().is_empty()) {
            self.talk(&focus.unwrap(), now);
            return;
        }
        // a count typed before this key: `3gt` is the third tab, `gt` the next one
        let counted = self.keys.pending().starts_with(|c: char| c.is_ascii_digit());
        let fed = self.keys.feed(vellum::keymap::Press { key: k, ctrl }, now);
        self.scene.pending_keys = self.keys.pending();
        let vellum::keymap::Fed::Act(act, n) = fed else { return };
        let n = n as i32;
        let half = (self.scene.view_h as i32 / 2).max(1);
        match act {
            Act::Down => self.scene.move_focus(n),
            Act::Up => self.scene.move_focus(-n),
            Act::Top => self.scene.move_focus(-10_000),
            Act::Bottom => self.scene.move_focus(10_000),
            Act::HalfDown => self.scene.scroll_by(half * n),
            Act::HalfUp => self.scene.scroll_by(-half * n),
            Act::PageDown => self.scene.scroll_by((self.scene.view_h as i32 - 2).max(1) * n),
            Act::PageUp => self.scene.scroll_by(-(self.scene.view_h as i32 - 2).max(1) * n),
            Act::NextSection => self.scene.section_step(&self.doc, n),
            Act::PrevSection => self.scene.section_step(&self.doc, -n),
            Act::NextChange | Act::PrevChange => {
                for _ in 0..n {
                    if let Some(id) = self.scene.change_step(act == Act::NextChange) {
                        self.scene.flash(&id, now);
                    }
                }
            }
            Act::FoldClose | Act::FoldOpen | Act::FoldToggle if folds(fb.as_ref()) => {
                let want = match act {
                    Act::FoldClose => Some(true),
                    Act::FoldOpen => Some(false),
                    _ => None,
                };
                self.toggle_fold(&focus.clone().unwrap(), want, true);
            }
            Act::FoldAll | Act::UnfoldAll => {
                let mut ids = Vec::new();
                crate::doc::walk(&self.doc.blocks, &mut |b, _, _| {
                    if folds(Some(b)) {
                        ids.push(b.id.clone());
                    }
                });
                for id in ids {
                    self.view.folds.insert(id, act == Act::FoldAll);
                }
            }
            Act::Search => {
                self.search = Some(String::new());
                self.scene.prompt = Some(String::new());
            }
            Act::SearchNext | Act::SearchPrev => {
                for _ in 0..n {
                    if let Some(id) = self.scene.find(&self.doc, &self.last_search, act == Act::SearchNext) {
                        self.scene.reveal(&id);
                        self.scene.flash(&id, now);
                    }
                }
            }
            Act::Activate => match kind.as_str() {
                "section" => self.toggle_fold(&focus.clone().unwrap(), None, true),
                // a graph's node with children folds as a section does
                "node" if folds(fb.as_ref()) => self.toggle_fold(&focus.clone().unwrap(), None, true),
                // a question answered by typing: enter opens its field
                "question" if fb.as_ref().and_then(crate::entry::shape).is_some() => self.type_into(&focus.clone().unwrap()),
                // open is an action like any other: the event goes out, a handler opens it
                "link" | "status" => self.fire(&focus.clone().unwrap(), "open", "key", now),
                "todo" => {
                    // the circle's cycle: next → skipped → Claude's again
                    let b = fb.unwrap();
                    let st = crate::components::status_of(&self.state, &b);
                    let _ = &st;
                    match crate::components::cycle_for(&self.state, &b) {
                        Some("clear") => self.decide(&b.id, "untick", serde_json::Value::Null, now),
                        Some(v) => self.decide(&b.id, "tick", json!(v), now),
                        None => {}
                    }
                }
                // a map's part with nothing of its own to open: the trail that passes it
                "node" if fb.as_ref().is_some_and(|b| b.opt("target").is_none()) => {
                    let to = crate::stops::through(&self.doc, fb.as_ref().unwrap()).first().map(|t| t.0.id.clone());
                    if let Some(to) = to {
                        self.go_to(&to, now);
                    }
                }
                // any other block with a target opens it (a row, a table's row): what the
                // detail panel's hint promises
                _ if fb.as_ref().map(|b| b.opt("target").is_some()).unwrap_or(false) => self.fire(&focus.clone().unwrap(), "open", "key", now),
                _ => {}
            },
            Act::Strike if kind == "claim" => {
                let id = focus.unwrap();
                let struck = self.state.decisions.get(&id).map(|d| d.kind == "strike").unwrap_or(false);
                self.decide(&id, if struck { "unstrike" } else { "strike" }, json!(!struck), now);
            }
            // a trail's stop: ask whoever wrote it for more
            Act::Approve if kind == "stop" => self.talk(&focus.unwrap(), now),
            Act::Approve | Act::Reject if kind == "diff" => {
                self.decide(&focus.unwrap(), "verdict", json!(if act == Act::Approve { "approved" } else { "rejected" }), now);
            }
            Act::Help => self.scene.help_open = !self.scene.help_open,
            Act::Mouse => {
                self.mouse = !self.mouse;
                screen.mouse(self.mouse);
            }
            Act::Quit => self.quit = true,
            Act::Review => self.set_review(!self.review),
            Act::Ids => self.scene.show_ids = !self.scene.show_ids,
            Act::Stop => self.stop(now),
            Act::TabNext if counted => self.pane_act = Some(PaneAct::Go(n as usize - 1)),
            Act::TabNext => self.pane_act = Some(PaneAct::Next(1)),
            Act::TabPrev => self.pane_act = Some(PaneAct::Prev(n as u32)),
            Act::Detail => self.view.detail = !self.view.detail,
            Act::SortNext | Act::SortFlip => {
                if let Some(t) = focus.as_deref().and_then(|f| self.doc.parent_of(f)).filter(|t| t.kind == "table") {
                    let to = if act == Act::SortNext {
                        crate::components::sort_after_step(t, &self.view.sorts)
                    } else {
                        crate::components::sort_flipped(t, &self.view.sorts)
                    };
                    self.sort_table(&t.id.clone(), to);
                }
            }
            Act::HeadFold => self.view.head_folded = !self.view.head_folded,
            Act::SubNext => self.subtab_step(n),
            Act::SubPrev => self.subtab_step(-n),
            Act::DetailDown => self.scene.detail_scroll_by(n),
            Act::DetailUp => self.scene.detail_scroll_by(-n),
            // take the focused step as yours, or hand it back
            Act::Own if kind == "todo" => {
                let b = fb.unwrap();
                let now_yours = crate::components::yours(&self.state, &b);
                let _ = self.st.decide_own(&self.art, &b.id, !now_yours, "key");
                self.scene.flash(&b.id, now);
                self.reload(now);
            }
            _ => {}
        }
    }

    /// Sort the table `table` as `to` says (`components::parse_sort`), or put it back in the
    /// board's own order (None). The view holds it; the board is not written. The focused row
    /// is the same row afterwards, and stays in view wherever the sort moved it.
    fn sort_table(&mut self, table: &str, to: Option<String>) {
        match to {
            Some(s) => self.view.sorts.insert(table.to_string(), s),
            None => self.view.sorts.remove(table),
        };
        if self.scene.focus.as_deref().and_then(|f| self.doc.parent_of(f)).is_some_and(|t| t.id == table) {
            self.scene.scroll_to_focus = true;
        }
    }

    /// Show section `sec` of the tabs component `tabs`. A focus left inside the section that
    /// went out of view moves to the strip.
    fn subtab_show(&mut self, tabs: &str, sec: &str) {
        let Some(b) = self.doc.find(tabs).filter(|b| b.kind == "tabs" && b.children.iter().any(|c| c.id == sec)) else { return };
        let was = crate::scene::subtab_active(b, &self.view).map(|c| c.id.clone());
        if was.as_deref() == Some(sec) {
            return;
        }
        // the first is the default: naming it would only pin the view to an id
        if b.children.first().map(|c| c.id.as_str()) == Some(sec) {
            self.view.subtabs.remove(tabs);
        } else {
            self.view.subtabs.insert(tabs.to_string(), sec.to_string());
        }
        if self.scene.focus.as_deref() != Some(tabs) && self.tabs_above(self.scene.focus.clone().as_deref()).as_deref() == Some(tabs) {
            self.scene.focus = Some(tabs.to_string());
            self.scene.scroll_to_focus = true;
        }
    }

    /// The nearest tabs component at or above block `id`.
    fn tabs_above(&self, id: Option<&str>) -> Option<String> {
        let mut at = self.doc.find(id?);
        while let Some(b) = at {
            if b.kind == "tabs" {
                return Some(b.id.clone());
            }
            at = self.doc.parent_of(&b.id);
        }
        None
    }

    /// `]t` / `[t`: `n` tabs on (or back) in the tabs component the focus is in, wrapping.
    fn subtab_step(&mut self, n: i32) {
        let Some(tabs) = self.tabs_above(self.scene.focus.clone().as_deref()) else { return };
        let Some(b) = self.doc.find(&tabs) else { return };
        let len = b.children.len() as i32;
        if len == 0 {
            return;
        }
        let cur = crate::scene::subtab_active(b, &self.view).and_then(|c| b.children.iter().position(|x| x.id == c.id)).unwrap_or(0) as i32;
        let next = b.children[(cur + n).rem_euclid(len) as usize].id.clone();
        self.subtab_show(&tabs, &next);
    }

    /// The stop signal, for the session that keeps this board: its next tool call is refused
    /// until sulin sends a message. On a board no session keeps there is nobody to stop, and the
    /// key does nothing.
    fn stop(&mut self, now: f64) {
        if self.scene.linked && self.st.stop(&self.art, "pane").is_ok() {
            self.reload(now);
        }
    }

    fn set_review(&mut self, on: bool) {
        self.review = on;
        // told to the board's consumer too, which may be holding something back for it
        crate::consumer::review(&self.st, &self.pane, &self.art, on);
        self.scene.review = on;
        if !on {
            self.target = None;
        }
    }

    /// Note a reaction on a row (and quote). The same reaction again takes the note back; a todo
    /// takes only why and disagree.
    fn react(&mut self, row: &str, quote: &str, r: &str, now: f64) {
        let kind = self.doc.find(row).map(|b| b.kind.clone()).unwrap_or_default();
        if !reactions(&kind).iter().any(|(_, x)| *x == r) {
            return;
        }
        let key = crate::store::note_key(row, quote);
        let same = self.state.decisions.get(&key).map(|d| d.value["r"] == r).unwrap_or(false);
        if self.st.note(&self.art, row, if same { "" } else { r }, quote, "pane").is_ok() {
            self.scene.flash(row, now);
            self.target = None;
            self.reload(now);
        }
    }

    /// A release in review mode: a pill notes the target; a drag makes its selection the target;
    /// a plain click targets the whole row under it.
    fn review_release(&mut self, g: &Grid, a: (u16, u16), b: (u16, u16), moved: bool, w: u16, now: f64) {
        if !moved {
            if let Some(r) = self.target.as_ref().and_then(|t| t.pills.iter().find(|p| b.1 == p.1 && b.0 >= p.0 && b.0 < p.0 + p.2)).map(|p| p.3) {
                let (row, quote) = self.target.as_ref().map(|t| (t.row.clone(), t.quote.clone())).unwrap();
                self.react(&row, &quote, r, now);
                return;
            }
            // a toast is on top in review mode too: a click dismisses it, never notes the row under it
            if let Some(id) = self.scene.overlay_at(b.0, b.1).and_then(|t| t.strip_prefix("mg:toast/")).map(String::from) {
                crate::toast::dismiss(&self.st, &self.art, &id);
                self.toasts.retain(|t| t.id != id);
                return;
            }
        }
        // the row the selection starts in, reading top to bottom: a drag upward ends there
        let top = if moved { a.1.min(b.1) } else { b.1 };
        // the row under the pointer where the selection starts; none in the detail panel
        let Some(row) = self.scene.row_at(if moved && a.1 <= b.1 { a.0 } else { b.0 }, top).map(String::from) else {
            self.target = None;
            return;
        };
        // the columns it may cover: the text columns, or the column of a `columns` block it began in
        let clip = sel_clip(g, &self.scene, if moved { a } else { b });
        let (left, right) = (clip.x, (clip.x + clip.w).saturating_sub(1).min(w.saturating_sub(2)));
        let (cells, quote) = if moved {
            let c = sel_rows(a, b, left, right);
            (c.clone(), clean_quote(&sel_text(g, &c)))
        } else {
            (vec![(b.1, left, right)], String::new())
        };
        self.scene.focus = Some(row.clone());
        self.target = Some(Target { row, quote, cells, pills: Vec::new() });
    }

    /// Typing a `/` search: it jumps as you type (incremental, like vim's incsearch); Enter keeps
    /// it for n / N, Esc drops it.
    fn search_key(&mut self, k: Key) {
        let Some(q) = self.search.as_mut() else { return };
        match k {
            Key::Esc => {
                self.search = None;
                self.scene.prompt = None;
                return;
            }
            Key::Enter => {
                self.last_search = q.clone();
                self.search = None;
                self.scene.prompt = None;
                return;
            }
            Key::Backspace => {
                q.pop();
            }
            Key::Char(c) => q.push(c),
            _ => return,
        }
        let q = q.clone();
        self.scene.prompt = Some(q.clone());
        if let Some(id) = self.scene.find(&self.doc, &q, true) {
            self.scene.reveal(&id);
        }
    }

    /// Fold (`Some(true)`), unfold (`Some(false)`) or toggle (`None`) a section in this pane's
    /// view. `log` records it as a passive event; a fold that arrived as an event isn't re-logged.
    fn toggle_fold(&mut self, id: &str, want: Option<bool>, log: bool) {
        let Some(b) = self.doc.find(id).filter(|b| folds(Some(b))) else { return };
        let cur = self.scene.folded(&self.view, &self.state, b);
        let next = want.unwrap_or(!cur);
        if next != cur {
            self.view.folds.insert(id.to_string(), next);
            if log {
                let _ = self.st.log(&self.art, id, if next { "fold" } else { "unfold" }, json!(next), "key");
            }
        }
    }

    /// Select `range` of the frame on screen and copy its text: to `select_command` or the
    /// clipboard as `select::plain` has it, except that an OSC 52 with no Zellij client tty to
    /// write to goes out through the pane's own terminal (a bare terminal, ssh, a web client),
    /// where it used to go nowhere. An empty range selects nothing.
    fn pick(&mut self, range: vellum::select::Selection, clip: vellum::layout::Rect, g: &Grid, now: f64, screen: &mut Screen) {
        let text = range.text(g, clip, vellum::select::is_rule);
        self.picked = None;
        if text.is_empty() {
            return;
        }
        // a test never writes to the ttys of the Zellij session it happens to run in
        let through_pane = self.cfg.select_command.trim().is_empty()
            && select::clipboard_mode(&self.cfg) == "osc52"
            && (cfg!(test) || select::client_ttys().is_empty());
        let how = match through_pane {
            true if screen.copy(&text) => "osc52",
            true => "too long",
            false => select::plain(&text, &self.cfg),
        };
        select::log_line(&format!("pane copy {} chars via {how}", text.chars().count()));
        self.picked = Some(Picked { range, clip, text, at: now, how });
    }

    /// The second or third click on one cell: select what is under it and copy it. A word; in a
    /// table row the cell's whole value; text in the code and link colour as one span; with a
    /// third click the line. And the fold the first click made is taken back.
    fn pick_unit(&mut self, g: &Grid, x: u16, y: u16, nth: u8, now: f64, screen: &mut Screen) {
        use vellum::select::Unit;
        if let Some(sec) = self.fold_click.take() {
            self.toggle_fold(&sec, None, true);
        }
        let in_table = self.scene.row_at(x, y).and_then(|id| self.doc.find(id)).is_some_and(|b| b.kind == "tr");
        let marked = g.get(x, y).is_some_and(|c| c.style.fg == Some(vellum::color::EVERFOREST.aqua));
        let unit = match nth {
            3.. => Unit::Line,
            _ if in_table => Unit::Field,
            _ if marked => Unit::Span,
            _ => Unit::Word,
        };
        // a table cell is its column's slot, whatever the gap to the next (rows are drawn
        // from column 1, the scene's item origin)
        let slot = self.scene.row_at(x, y).filter(|_| unit == Unit::Field).and_then(|id| crate::components::table_slot_at(id, x.saturating_sub(1)));
        let clip = sel_clip(g, &self.scene, (x, y));
        let range = match slot {
            Some((sx, sw)) => vellum::select::unit_at(g, x, y, Unit::Line, vellum::layout::Rect::new(sx + 1, y, sw, 1).intersect(clip)),
            None => vellum::select::unit_at(g, x, y, unit, clip),
        };
        match range {
            Some(range) => self.pick(range, clip, g, now, screen),
            None => self.picked = None,
        }
    }

    /// Does the element at (x, y) give a double click its own meaning? None does by default:
    /// a double click selects and copies. With `DOUBLE_CLICK_OPENS_ROWS` a table row or a
    /// timeline span with a target opens (`click` counts the two).
    fn double_click_acts(&self, g: &Grid, x: u16, y: u16) -> bool {
        if !DOUBLE_CLICK_OPENS_ROWS || self.scene.in_detail(x, y) {
            return false;
        }
        let tok = self.scene.hit_at(x, y).map(String::from).or_else(|| token_at(g, x, y)).as_deref().and_then(select::parse_token);
        tok.filter(|t| t.verb == "open")
            .and_then(|t| self.doc.find(&t.id))
            .is_some_and(|b| (b.kind == "tr" || b.kind == "span") && b.opt("target").is_some())
    }

    /// Go to a block wherever it is: the folds and tabs it sits in open first.
    fn go_to(&mut self, id: &str, now: f64) {
        let mut up = Vec::new();
        let mut at = id.to_string();
        let mut shows = Vec::new();
        while let Some(p) = self.doc.parent_of(&at) {
            // inside a tabs component: the section that holds it comes on show
            if p.kind == "tabs" {
                shows.push((p.id.clone(), at.clone()));
            }
            at = p.id.clone();
            up.push(at.clone());
        }
        for (tabs, sec) in shows {
            self.subtab_show(&tabs, &sec);
        }
        for sec in up {
            self.toggle_fold(&sec, Some(false), true);
        }
        self.scene.goto(id);
        self.scene.flash(id, now);
    }

    /// A click (mouse mode on): a token under the pointer acts as if selected; anywhere else on a
    /// section header folds that section, so a group closes with one click.
    fn click(&mut self, grid: &Grid, x: u16, y: u16, now: f64) {
        let button = self.scene.hit_at(x, y).map(String::from);
        if let Some(a) = button.as_deref().and_then(tab_act) {
            self.pane_act = Some(a);
            return;
        }
        if self.gone.is_some() {
            return;
        }
        if let Some((tabs, sec)) =
            button.as_deref().and_then(|b| b.strip_prefix("mg:subtab/")).and_then(|r| r.split_once('/')).map(|(a, b)| (a.to_string(), b.to_string()))
        {
            self.subtab_show(&tabs, &sec);
            self.scene.focus = Some(tabs);
            return;
        }
        // the controls of a question answered by typing: a click starts typing there
        if let Some(id) = button.as_deref().and_then(|b| b.strip_prefix("mg:type/")).map(String::from) {
            self.type_into(&id);
            return;
        }
        if button.as_deref() == Some("mg:headfold") {
            self.view.head_folded = !self.view.head_folded;
            return;
        }
        // the foot's count walks what waits on him, and each takes the focus: its keys work
        if button.as_deref() == Some("mg:needs") {
            if let Some(id) = self.scene.next_need() {
                self.go_to(&id, now);
                self.scene.focus = Some(id);
            }
            return;
        }
        if let Some(id) = button.as_deref().and_then(|b| b.strip_prefix("mg:head/")).map(String::from) {
            self.go_to(&id, now);
            return;
        }
        // a graph node's fold mark: it folds or opens, and the node takes the focus
        if let Some(id) = button.as_deref().and_then(|b| b.strip_prefix("mg:nodefold/")).map(String::from) {
            self.toggle_fold(&id, None, true);
            self.scene.focus = Some(id);
            return;
        }
        if button.as_deref() == Some("mg:agents") {
            let running = self.scene.agents.iter().any(|g| g.done() < g.agents.len());
            self.scene.agents_folded = Some(!self.scene.agents_folded.unwrap_or(!running));
            return;
        }
        if let Some(id) = button.as_deref().and_then(|b| b.strip_prefix("mg:toast/")) {
            crate::toast::dismiss(&self.st, &self.art, id);
            self.toasts.retain(|t| t.id != id);
            return;
        }
        if let Some(id) = button.as_deref().and_then(|b| b.strip_prefix("mg:agent/")) {
            // a tracker's header: open or collapse a finished subagent's steps
            if !self.scene.agents_open.remove(id) {
                self.scene.agents_open.insert(id.to_string());
            }
            return;
        }
        if let Some(id) = button.as_deref().and_then(|b| b.strip_prefix("mg:stopagent/")) {
            if self.st.stop_agent(&self.art, id, "pane").is_ok() {
                self.reload(now);
            }
            return;
        }
        // an action's button: in the hint row, or its line in the detail panel
        if let Some((id, name)) =
            button.as_deref().and_then(|b| b.strip_prefix("mg:act/")).and_then(|r| r.rsplit_once('/')).map(|(a, b)| (a.to_string(), b.to_string()))
        {
            self.fire(&id, &name, "mouse", now);
            return;
        }
        // a column's title: sort the table by it, the other way on the next click, and back to
        // the board's order on the third
        if let Some((table, key)) =
            button.as_deref().and_then(|b| b.strip_prefix("mg:sort/")).and_then(|r| r.split_once('/')).map(|(a, b)| (a.to_string(), b.to_string()))
        {
            if let Some(t) = self.doc.find(&table) {
                let to = crate::components::sort_after_click(t, &self.view.sorts, &key);
                self.sort_table(&table, to);
            }
            return;
        }
        // a table row's open mark: the row takes the focus, then opens
        if let Some(id) = button.as_deref().and_then(|b| b.strip_prefix("mg:openmark/")).map(String::from) {
            self.scene.focus = Some(id.clone());
            self.fire(&id, "open", "mouse", now);
            return;
        }
        if let Some(t) = button.or_else(|| token_at(grid, x, y)).as_deref().and_then(select::parse_token) {
            // a click that opens a block's target is the open action: the same event as enter
            if t.verb == "open" && t.artifact.as_deref().map(|a| a == self.art).unwrap_or(true) && self.doc.find(&t.id).is_some() {
                // a click selects a table row (its keys and detail then apply to it); only a
                // double click opens it. The detail panel's open line is a button: one click
                // (a timeline's span the same; one with no target has nothing to open)
                let row = self.doc.find(&t.id).filter(|b| b.kind == "tr" || b.kind == "span").map(|b| b.opt("target").is_some());
                if let Some(has_target) = row.filter(|_| !self.scene.in_detail(x, y)) {
                    let double = self.row_click.take().map(|(id, at)| id == t.id && now - at <= DOUBLE_CLICK).unwrap_or(false);
                    self.scene.focus = Some(t.id.clone());
                    if !DOUBLE_CLICK_OPENS_ROWS || !double || !has_target {
                        self.row_click = Some((t.id.clone(), now));
                        return;
                    }
                }
                self.fire(&t.id, "open", "mouse", now);
                return;
            }
            // the pane's own project and artifact, not whatever `resolve` finds first
            let art = t.artifact.clone().unwrap_or_else(|| self.art.clone());
            if select::apply_in(&self.st, &art, &t, "mouse", &self.cfg).is_ok() {
                self.scene.flash(&t.id, now);
                self.reload(now);
            }
            return;
        }
        let Some(id) = self.scene.row_at(x, y).map(String::from) else { return };
        match self.doc.find(&id).map(|b| b.kind.as_str()) {
            Some("section") => {
                self.toggle_fold(&id, None, true);
                self.scene.focus = Some(id);
            }
            // a click on a todo's text selects it, which shows its buttons (no hover needed)
            Some(_) => self.scene.focus = Some(id),
            None => {}
        }
    }
}

/// A selection as a quote: whitespace runs (indent, wrapped lines, right-aligned padding) become
/// one space, and the ellipsis a truncated row ends in goes.
fn clean_quote(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").trim_end_matches('…').trim().to_string()
}

/// The cells a drag from `a` to `b` covers, in reading order, clipped to columns `left` to
/// `right` (the content columns: the gutter and the right margin aren't text; or one column of a
/// `columns` block): (row, first col, last col) per row.
fn sel_rows(a: (u16, u16), b: (u16, u16), left: u16, right: u16) -> Vec<(u16, u16, u16)> {
    let ((x0, y0), (x1, y1)) = if (a.1, a.0) <= (b.1, b.0) { (a, b) } else { (b, a) };
    (y0..=y1)
        .map(|y| {
            let xs = if y == y0 { x0.max(left) } else { left };
            let xe = if y == y1 { x1.min(right) } else { right };
            (y, xs, xe)
        })
        .filter(|(_, xs, xe)| xs <= xe)
        .collect()
}

/// The text a selection covers, trailing blanks trimmed per line.
fn sel_text(g: &Grid, rows: &[(u16, u16, u16)]) -> String {
    let mut buf = [0u8; 4];
    rows.iter()
        .map(|&(y, xs, xe)| {
            (xs..=xe)
                .filter_map(|x| g.get(x, y).filter(|c| c.width > 0).map(|c| c.sym.as_str(&mut buf).to_string()))
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim_matches('\n')
        .to_string()
}

/// The whitespace-delimited word under (x, y) if it's an `mg:` token, the same rule Zellij's
/// double-click uses.
pub fn token_at(g: &Grid, x: u16, y: u16) -> Option<String> {
    let mut buf = [0u8; 4];
    let row: Vec<String> = (0..g.w).map(|i| g.get(i, y).map(|c| c.sym.as_str(&mut buf).to_string()).unwrap_or_default()).collect();
    if row.get(x as usize).map(|s| s.trim().is_empty()).unwrap_or(true) {
        return None;
    }
    let mut a = x as usize;
    while a > 0 && !row[a - 1].trim().is_empty() {
        a -= 1;
    }
    let mut b = x as usize;
    while b + 1 < row.len() && !row[b + 1].trim().is_empty() {
        b += 1;
    }
    let word: String = row[a..=b].concat();
    word.starts_with("mg:").then_some(word)
}

fn detect_kitty(term: &mut Terminal, parser: &mut Parser, clock: &Instant) -> (bool, (u16, u16)) {
    let _ = term.write(&format!("\x1b[16t{}", kitty_probe()));
    let start = Instant::now();
    let mut kitty = false;
    let mut cell = (0u16, 0u16);
    while start.elapsed().as_millis() < 700 {
        let Ok(polled) = term.poll(&[], 100) else { break };
        let mut done = false;
        for ev in parser.feed(&polled.input, clock.elapsed().as_secs_f64()) {
            match ev {
                Event::KittyReply(s) if s.contains("OK") => kitty = true,
                Event::PixelSize { kind: 6, h, w } => cell = (w, h),
                Event::DeviceAttrs(_) => done = true,
                _ => {}
            }
        }
        if done {
            break;
        }
    }
    (kitty, cell)
}

/// The pane's own binary and when it last changed, for reloading in place after a rebuild.
fn exe_mtime(exe: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(exe).ok()?.modified().ok()
}

/// What a pane does about the pinned build (pin.rs), from the pin's target when the pane
/// started and its target now.
#[derive(Debug, PartialEq)]
enum Follow {
    /// No pin: the pane follows its own executable, as before there were pins.
    Own,
    /// The pin is where it was: nothing to do, whatever was rebuilt elsewhere.
    Stay,
    /// The pin moved (or was made) since the pane started: become the pinned build.
    Pin,
}

fn follow(at_start: &Option<std::path::PathBuf>, now: &Option<std::path::PathBuf>) -> Follow {
    match now {
        None => Follow::Own,
        Some(_) if now == at_start => Follow::Stay,
        Some(_) => Follow::Pin,
    }
}

/// The pane: one `Live` per tab and the tab on screen. The first tab is the pane's own artifact
/// (what `margin view` was given first, what the Zellij pane is titled after); its view file
/// keeps the tab set and the tab on screen (tabs.rs). Only the tab on screen is drawn, takes
/// input, and is ever marked seen; the others reload when their files change so their badges
/// stay right, and ask for no frames.
struct Pane {
    tabs: Vec<Live>,
    active: usize,
    /// The board `<board>.shown` was last appended for: the one on screen as far as the log
    /// knows, and when (epoch seconds).
    shown: Option<(String, f64)>,
    /// When each board this pane showed went off screen (epoch seconds).
    hidden_at: std::collections::HashMap<String, f64>,
    /// When the pane lost the terminal focus (epoch seconds), until it has it back.
    blurred: Option<f64>,
}

impl Pane {
    /// `more`: the other artifacts named on the command line (none: the set the view file
    /// remembers). One named there that doesn't exist is an error; a remembered one that has
    /// gone is dropped.
    fn open(st: &Store, primary: &str, more: &[String], cfg: &Config, pane: &str, mouse: bool, focused: bool) -> Result<Pane, String> {
        let first = Live::open(st, primary, cfg, pane, mouse, focused)?;
        let (set, active) = crate::tabs::resolve(primary, more, &first.view);
        let active_art = set[active].clone();
        let mut tabs = vec![first];
        for a in &set[1..] {
            match Live::open_tab(st, a, cfg, pane, mouse, focused) {
                Ok(l) => tabs.push(l),
                Err(e) if more.contains(a) => return Err(e),
                Err(e) => select::log_line(&format!("tab {a} dropped: {e}")),
            }
        }
        let active = tabs.iter().position(|l| l.key == active_art).unwrap_or(0);
        let mut pn = Pane { tabs, active, shown: None, hidden_at: Default::default(), blurred: None };
        pn.store_set();
        Ok(pn)
    }

    /// The view events `<board>.hidden` and `<board>.shown`: appended when the board on screen
    /// is not the one the log was last told, so once per tab switch however it came about (a
    /// key, a click, `margin tab`) and once at the pane's start. `shown` carries how long the
    /// board was off screen in this pane (`since`, seconds; null the first time).
    fn view_step(&mut self, wall: f64) {
        let l = &self.tabs[self.active];
        let key = l.key.clone();
        if self.shown.as_ref().map(|(a, _)| *a == key).unwrap_or(false) {
            return;
        }
        self.hide(wall);
        let l = &self.tabs[self.active];
        let since = self.hidden_at.get(&key).map(|h| (wall - h).max(0.0).round() as u64);
        // in the log of the board's own project: its handlers are the ones to hear it
        l.view_log(&format!("{}.shown", l.art), json!({"since": since}));
        self.shown = Some((key, wall));
    }

    /// The board on screen stops being it (another tab, or the pane is leaving): `<board>.hidden`,
    /// with how long it was on screen. Its detail panel asks again when it is next shown.
    fn hide(&mut self, wall: f64) {
        let Some((key, at)) = self.shown.take() else { return };
        let value = json!({"for": (wall - at).max(0.0).round() as u64});
        match self.tabs.iter_mut().find(|l| l.key == key) {
            Some(l) => {
                l.view_log(&format!("{}.hidden", l.art), value);
                (l.detail_at, l.detail_sent) = (None, None);
            }
            // its tab was removed: the board is still told, if it is there
            None => {
                let (st, art) = crate::tabs::store_for(&self.tabs[0].st, &key);
                if st.exists(&art) {
                    let _ = st.log(&art, "", &format!("{art}.hidden"), value, "pane");
                }
            }
        }
        self.hidden_at.insert(key, wall);
    }

    /// The terminal focus left the pane or came back. Back after `REFOCUS_SECS` or more, the
    /// board on screen is `shown` again (`since`: the seconds away). Losing the focus alone
    /// hides nothing: the pane may be in plain sight beside the chat.
    fn focus_changed(&mut self, focused: bool, wall: f64) {
        if !focused {
            self.blurred.get_or_insert(wall);
            return;
        }
        let Some(away) = self.blurred.take().map(|b| wall - b) else { return };
        if let (true, Some((key, _))) = (away >= REFOCUS_SECS, self.shown.as_ref()) {
            if let Some(l) = self.tabs.iter().find(|l| l.key == *key) {
                l.view_log(&format!("{}.shown", l.art), json!({"since": away.round() as u64}));
            }
        }
    }

    fn set(&self) -> Vec<String> {
        self.tabs.iter().map(|l| l.key.clone()).collect()
    }

    /// Put the tab set and the tab on screen into the pane's own view (written by `persist`).
    fn store_set(&mut self) {
        let set = self.set();
        crate::tabs::store(&mut self.tabs[0].view, &set, self.active);
    }

    fn lv(&mut self) -> &mut Live {
        &mut self.tabs[self.active]
    }

    fn reload(&mut self, now: f64) {
        for l in &mut self.tabs {
            l.reload(now);
        }
    }

    fn persist(&mut self) {
        for l in &mut self.tabs {
            l.persist();
        }
    }

    /// About to save the pane's own view: does the file hold a tab set this pane hasn't read
    /// (`margin tab`, or `margin open --tabs` racing a pane that just started)? Saving would
    /// undo it. Reads the file only when there is something to save.
    fn edited_outside(&self) -> bool {
        let l = &self.tabs[0];
        if !l.unsaved() {
            return false;
        }
        let disk = l.st.view(&l.art, &l.pane);
        (&disk.tabs, &disk.tab) != (&l.saved.tabs, &l.saved.tab)
    }

    /// Bring tab `i` on screen. The tab left behind keeps everything (scroll, focus, folds, a
    /// search), and its changes not yet seen stay unseen: they become its badge.
    fn switch(&mut self, i: usize) -> bool {
        if i >= self.tabs.len() || i == self.active {
            return false;
        }
        let old = self.lv();
        old.drag = None;
        old.keys.reset();
        old.scene.pending_keys.clear();
        self.active = i;
        let new = self.lv();
        // its time on screen starts now
        new.visible_since = None;
        new.last_seen_poll = -10.0;
        // and its datasets are read again: they were not while it was out of view
        new.data_dirty = true;
        self.store_set();
        true
    }

    /// Carry out what a tab handed up. True when the tab on screen changed.
    fn act(&mut self, a: PaneAct) -> bool {
        let n = self.tabs.len() as i64;
        let to = match a {
            PaneAct::Go(i) => (i as i64).min(n - 1),
            PaneAct::Next(k) => (self.active as i64 + k as i64).rem_euclid(n),
            PaneAct::Prev(k) => (self.active as i64 - k as i64).rem_euclid(n),
        };
        self.switch(to as usize)
    }

    /// What the tab bar says about each tab (tabs.rs): its title, what changed in it since it
    /// was last on screen, whether it waits on the person, whether something in it failed.
    fn infos(&self) -> Vec<crate::tabs::TabInfo> {
        let titles = crate::tabs::short_titles(
            &self.tabs.iter().map(|l| if l.doc.title.is_empty() { l.art.clone() } else { l.doc.title.clone() }).collect::<Vec<_>>(),
        );
        let own = &self.tabs[0].st.project;
        // a tab from another project names it; one of the pane's own does only when a tab from
        // another project has the same title
        let projects: Vec<String> = self
            .tabs
            .iter()
            .zip(&titles)
            .map(|(l, t)| {
                if l.foreign || self.tabs.iter().zip(&titles).any(|(o, ot)| o.foreign && ot == t) {
                    crate::tabs::short_project(own, &l.st.project)
                } else {
                    String::new()
                }
            })
            .collect();
        self.tabs
            .iter()
            .zip(titles)
            .zip(projects)
            .enumerate()
            .map(|(i, ((l, title), project))| {
                let (needs, failed) = crate::tabs::attention(&l.doc, &l.state);
                // Claude blocked on a permission prompt in a session that keeps this artifact
                let waiting = l.activity.iter().find(|a| a.agent.is_empty()).map(|a| a.state == "waiting").unwrap_or(false);
                crate::tabs::TabInfo {
                    art: l.art.clone(),
                    title,
                    project,
                    // (a missing board has nothing to see: only its mark)
                    unseen: if i == self.active || l.gone.is_some() { 0 } else { l.scene.unseen_count() },
                    needs: needs || waiting,
                    // an overdue writer of the board is a failure of the board; so is a board
                    // that is not there
                    failed: failed
                        || l.gone.is_some()
                        || !l.scene.stale.is_empty()
                        || !l.data.stale(l.cfg.wall()).is_empty()
                        || l.toasts.iter().any(|t| t.level == "error"),
                }
            })
            .collect()
    }

    /// The tab on screen has been looked at: its change bars start to fade and a `seen` event is
    /// logged for its artifact. No other tab's: nobody has seen those.
    fn mark_seen(&mut self, now: f64) {
        self.lv().mark_seen(now);
    }

    /// Follow the view file: `margin tab` changed the tab set or the tab on screen. Tabs that
    /// stay keep their scenes. True when anything changed.
    fn sync(&mut self, cfg: &Config, now: f64) -> bool {
        let (st, pane, primary) = (store_like(&self.tabs[0].st), self.tabs[0].pane.clone(), self.tabs[0].art.clone());
        let disk = st.view(&primary, &pane);
        let mine = &self.tabs[0].view;
        if (&disk.tabs, &disk.tab) == (&mine.tabs, &mine.tab) {
            return false;
        }
        let (set, active) = crate::tabs::resolve(&primary, &[], &disk);
        let active_art = set[active].clone();
        let (mouse, focused) = (self.tabs[0].mouse, self.tabs[0].focused);
        let mut old: Vec<Live> = std::mem::take(&mut self.tabs);
        for a in &set {
            match old.iter().position(|l| l.key == *a) {
                Some(i) => self.tabs.push(old.remove(i)),
                None => match Live::open_tab(&st, a, cfg, &pane, mouse, focused) {
                    Ok(mut l) => {
                        l.reload(now);
                        l.view_log("view", json!({"pane": pane, "tab_of": primary}));
                        self.tabs.push(l);
                    }
                    Err(e) => select::log_line(&format!("tab {a}: {e}")),
                },
            }
        }
        self.active = self.tabs.iter().position(|l| l.key == active_art).unwrap_or(0);
        let lv = self.lv();
        lv.visible_since = None;
        lv.last_seen_poll = -10.0;
        // what the file says is now what this pane holds: nothing to write back, unless a tab
        // it named could not be opened
        self.tabs[0].saved.tabs = disk.tabs;
        self.tabs[0].saved.tab = disk.tab;
        self.store_set();
        true
    }

    /// What Claude sessions are doing across every tab's artifact, newest first: the pane marks
    /// its Zellij tab and wakes an idle Claude for any of them, whichever tab is on screen.
    fn activity(&self) -> Vec<crate::store::Activity> {
        if self.tabs.len() == 1 {
            return self.tabs[0].activity.clone();
        }
        let mut v: Vec<crate::store::Activity> = Vec::new();
        for a in self.tabs.iter().flat_map(|l| l.activity.iter()) {
            if !v.iter().any(|x| x.session == a.session && x.agent == a.agent) {
                v.push(a.clone());
            }
        }
        v.sort_by(|a, b| b.since.cmp(&a.since));
        v
    }

    /// The directories whose changes mean "reload": each tab's artifact, and the
    /// project's shared ones. A tab from another project adds that project's directory (its
    /// event log), its cursors (who took an action) and its toasts. A missing board adds nothing
    /// here: these are created when absent.
    fn watch(&self) -> Vec<std::path::PathBuf> {
        let st = &self.tabs[0].st;
        let mut w =
            vec![st.dir(), st.dir().join("delivered"), st.dir().join("cursors"), st.dir().join("links"), st.activity_dir(), st.dir().join("toasts")];
        for l in self.tabs.iter().filter(|l| l.gone.is_none()) {
            if l.foreign {
                w.extend([l.st.dir(), l.st.dir().join("cursors"), l.st.dir().join("toasts")]);
            }
            w.push(l.st.art(&l.art));
            // where its owners' files are: an owner's write changes nothing else of the board
            w.push(l.st.owned_dir(&l.art));
        }
        w
    }

    /// Where a missing board would appear: the store's home (a project is created there) and
    /// the project's directory if it exists. Watched as they are, never created.
    fn watch_missing(&self) -> Vec<std::path::PathBuf> {
        self.tabs.iter().filter(|l| l.gone.is_some()).flat_map(|l| [l.st.home.clone(), l.st.dir()]).collect()
    }

    /// The other projects whose boards are on show: (project directory, its `data/`).
    fn foreign_projects(&self) -> Vec<(std::path::PathBuf, std::path::PathBuf)> {
        let mut v: Vec<_> = self.tabs.iter().filter(|l| l.foreign && l.gone.is_none()).map(|l| (l.st.dir(), l.st.data_dir())).collect();
        v.dedup();
        v
    }

    /// A tab's board appeared or went since the watches were built.
    // every tab's flag is taken, so `any`, which stops at the first true, would leave the rest set
    #[allow(clippy::unnecessary_fold)]
    fn take_rewatch(&mut self) -> bool {
        self.tabs.iter_mut().fold(false, |any, l| std::mem::take(&mut l.rewatch) || any)
    }

    fn view_dir(&self) -> std::path::PathBuf {
        self.tabs[0].st.art(&self.tabs[0].art).join("view")
    }

    /// The registered external dataset files (`margin data add --file`): each is watched where
    /// it is.
    fn data_files(&self) -> Vec<std::path::PathBuf> {
        let mut dirs = vec![self.tabs[0].st.dir()];
        dirs.extend(self.foreign_projects().into_iter().map(|(d, _)| d));
        dirs.iter().flat_map(|d| crate::data::Registry::load(d).datasets.into_values().filter_map(|d| d.file.map(std::path::PathBuf::from))).collect()
    }

    /// A dataset's file changed: every tab's datasets are out of date. Nothing is read here.
    fn data_changed(&mut self) {
        for l in &mut self.tabs {
            l.data_dirty = true;
        }
    }

    /// Say which tab is on screen, and how wide the pane is.
    fn on_screen(&mut self, cols: u16) {
        let active = self.active;
        for (i, l) in self.tabs.iter_mut().enumerate() {
            l.on_screen = i == active;
            if l.on_screen && l.cols != cols {
                l.cols = cols;
                l.data_dirty = true;
            }
        }
    }
}

/// What a pane does on its way out, however it goes: every tab's view is saved, and the marks
/// that say "a pane with this pid is in review mode" are removed (a mark left behind held back
/// Claude's wake-up until something noticed the pid was dead).
fn leave(pn: &mut Pane) {
    let wall = pn.tabs.first().map(|l| l.cfg.wall()).unwrap_or_else(epoch_now);
    pn.hide(wall);
    for l in &mut pn.tabs {
        l.save_view();
        if l.review {
            crate::consumer::review(&l.st, &l.pane, &l.art, false);
        }
    }
}

/// Reloading in place: the build this pane should become once a newer one is there.
struct Reload {
    home: std::path::PathBuf,
    /// The pin's target when the pane started.
    pin0: Option<std::path::PathBuf>,
    /// The pane's own binary, and when it was last changed as the pane started.
    exe: Option<std::path::PathBuf>,
    exe_t0: Option<std::time::SystemTime>,
    /// A rebuild seen in progress: the binary's new mtime, and since when (pane clock) it has
    /// had it.
    rebuilt: Option<(std::time::SystemTime, f64)>,
}

impl Reload {
    fn from_now(home: &std::path::Path) -> Reload {
        let exe = std::env::current_exe().ok();
        let exe_t0 = exe.as_deref().and_then(exe_mtime);
        Reload { home: home.to_path_buf(), pin0: crate::pin::target(home), exe, exe_t0, rebuilt: None }
    }

    /// The binary to become at `t`, if it is time.
    /// With a pin the pane follows the pin and nothing else: a rebuild of the binary it was
    /// started from changes nothing. The pinned copy is whole before the link moves, so there
    /// is nothing to wait out. Without one, it reloads once its own binary has stopped changing
    /// for a second (the linker writes it in pieces); a file mid-write would fail to exec.
    fn due(&mut self, t: f64) -> Option<std::path::PathBuf> {
        let following = follow(&self.pin0, &crate::pin::target(&self.home));
        if following == Follow::Pin {
            return Some(crate::pin::link(&self.home));
        }
        let (Some(exe), Some(t0), Follow::Own) = (self.exe.as_deref(), self.exe_t0, &following) else { return None };
        let changed = exe_mtime(exe).filter(|m| *m != t0)?;
        match self.rebuilt {
            Some((seen, since)) if seen == changed && t - since >= 1.0 => return Some(exe.to_path_buf()),
            Some((seen, _)) if seen == changed => {}
            _ => self.rebuilt = Some((changed, t)),
        }
        None
    }
}

/// How the pane's loop ends.
enum Leave {
    /// q, the `--while-pid` process ended, or SIGTERM or SIGHUP (the tab or terminal closed).
    Close,
    /// There is a newer build: the caller execs it in this pane.
    Become(std::path::PathBuf),
}

/// The pane as vellum's run loop drives it (`vellum::run::App`): the tabs, and what one turn of
/// the loop leaves for the next.
struct PaneApp {
    pn: Pane,
    cfg: Config,
    host: Box<dyn Host>,
    reload: Reload,
    /// `--while-pid`: the pane lives as long as that process. Its pid fd wakes the loop when it
    /// ends; without one (an old kernel) every other wake asks whether it is still there.
    until: Option<(u32, crate::watch::PidFd)>,
    /// The pid fd read as ready: the process ended (it may stay a zombie, which `alive` counts).
    until_ended: bool,
    /// Whether kitty graphics reach the screen, and a cell's size in pixels.
    kitty: bool,
    cell: (u16, u16),
    /// What plots draw their series with: the config's `plots` on this terminal.
    plots: Marks,
    data_files: Vec<std::path::PathBuf>,
    ino: Inotify,
    /// Frames drawn because a dataset changed: 10 a second at most (data.rs `Pace`).
    pace: crate::data::Pace,
    /// Toasts: is the pane on screen (their clocks start then), checked at most once a second.
    toast_vis: bool,
    toast_vis_t: f64,
    /// The seam to a consumer of the person's events (consumer.rs): what an adapter keeps for
    /// this pane, if one is installed. Marking the terminal tab and waking an idle session are
    /// the adapter's manners, not the pane's: the loop only hands it each frame.
    consumer: Option<Box<dyn crate::consumer::PaneWatch>>,
    /// Whether the last frame had a session's activity to hand over (the frame after gets one
    /// more call, so the adapter can take down what it put up).
    consumer_on: bool,
    /// When the frame just drawn needs its successor, for `next` to add to and hand the loop.
    wake: Wake,
}

/// The pane's watches: its boards' directories, the datasets in `files`, and where a newer
/// build would appear.
fn watch(pn: &Pane, reload: &Reload, files: &[std::path::PathBuf]) -> Inotify {
    let mut w = pn.watch();
    // the binary's directory: a build replacing it is how the pane learns to reload
    w.extend(reload.exe.as_deref().and_then(|e| e.parent()).map(|d| d.to_path_buf()));
    let st = &pn.tabs[0].st;
    let mut ino = Inotify::new(&w, &pn.view_dir(), &st.dir(), &st.data_dir(), files);
    for (dir, data) in pn.foreign_projects() {
        ino.project(&dir, &data);
    }
    for p in pn.watch_missing() {
        ino.also(&p);
    }
    // the pin: its directory, where the link is replaced; before there is one, the home it
    // will appear in
    let bin = crate::pin::dir(&reload.home);
    ino.also(if bin.is_dir() { &bin } else { &reload.home });
    ino
}

impl PaneApp {
    /// `told`: what the terminal said about pictures (`probe_images`).
    /// `cols`: the terminal's width as the pane starts.
    fn start(
        mut pn: Pane,
        cfg: Config,
        host: Box<dyn Host>,
        reload: Reload,
        until: Option<(u32, crate::watch::PidFd)>,
        told: Reported,
        cols: u16,
    ) -> PaneApp {
        // images need some cell size and take a guess. Plots are drawn for the exact cell, so
        // they go by what the terminal told and draw cells without it (vellum::plot::Render)
        let (kitty, cell) = (told.graphics, if told.cell.0 > 0 { told.cell } else { (10, 20) });
        let plots = Render::parse(&cfg.plots).unwrap_or(Render::Auto).on(told);
        let data_files = pn.data_files();
        let ino = watch(&pn, &reload, &data_files);
        pn.on_screen(cols);
        pn.reload(0.0);
        pn.take_rewatch();
        for l in &pn.tabs {
            l.view_log("view", json!({"pane": l.pane, "kitty": kitty, "plots": plots.to_string()}));
        }
        PaneApp {
            pn,
            cfg,
            host,
            reload,
            until,
            until_ended: false,
            kitty,
            cell,
            plots: plots.marks,
            data_files,
            ino,
            pace: crate::data::Pace::new(),
            toast_vis: false,
            toast_vis_t: -10.0,
            consumer: crate::consumer::pane(),
            consumer_on: false,
            wake: Wake::default(),
        }
    }

    /// Take up what `margin tab` wrote to the view file: the tab set, or the tab on screen.
    fn follow_view_file(&mut self, t: f64, screen: &mut Screen) {
        if self.pn.sync(&self.cfg, t) {
            self.ino = watch(&self.pn, &self.reload, &self.data_files);
            screen.repaint();
        }
    }

    /// The clocks of the tab on screen, before it is drawn: its datasets, its detail panel, its
    /// notes, whether its owner went stale. Returns when the earliest of them is next due.
    fn step_tab(&mut self, cols: u16, t: f64, wall: f64) -> Wake {
        // the tab bar's badges, from every tab; then this frame is the tab on screen's
        let infos = self.pn.infos();
        self.pn.on_screen(cols);
        // the view events: which board is on screen, and the block the detail panel rests on
        self.pn.view_step(wall);
        let active = self.pn.active;
        let lv = &mut self.pn.tabs[active];
        lv.scene.tabs = infos;
        lv.scene.tab = active;
        let data_due = lv.data_step(&mut self.pace, t, wall);
        let detail_due = lv.detail_step(t, wall);
        let asked_due = lv.asked_note(wall);
        // an owner goes stale by the clock alone: looked at on every frame, with a wake-up for
        // the moment the next one would
        lv.scene.stale = crate::owner::stale_on(&lv.st, &lv.art, wall);
        // a trail's stops say when the code they cite has changed: files' times, now and then
        let cites = crate::stops::cites(&lv.doc);
        if !cites {
            lv.scene.outdated.clear();
        }
        let cited_due = cites.then(|| {
            if t >= lv.cited.1 {
                lv.scene.outdated = lv.cited.0.outdated(&lv.doc);
                lv.cited.1 = t + CITED_EVERY;
            }
            lv.cited.1
        });
        let sent_wait = lv.sent_notes(wall).then(|| lv.sent_pace(wall));
        let next_stale =
            [crate::owner::next_stale(&lv.st, &lv.art, wall), lv.data.next_stale(wall)].into_iter().flatten().min_by(|a, b| a.total_cmp(b));

        let mut wake = Wake::default();
        if let Some(at) = next_stale {
            wake.at(t + (at - wall).max(0.0) + 0.5);
        }
        if let Some(at) = data_due.into_iter().chain(detail_due).chain(cited_due).reduce(f64::min) {
            wake.at(at);
        }
        // "asked for more" becomes "no answer yet"
        if let Some(at) = asked_due {
            wake.at(t + (at - wall).max(0.0) + 0.05);
        }
        // a row saying `sent` is looked at again until its note goes
        if let Some(pace) = sent_wait {
            wake.at(t + pace);
        }
        wake
    }

    /// Toasts: start each one's clock when the pane is first on screen, drop the ones run out.
    fn step_toasts(&mut self, t: f64, wall: f64) {
        let lv = self.pn.lv();
        if lv.toasts.is_empty() {
            lv.scene.toasts.clear();
            return;
        }
        if lv.toasts.iter().any(|x| !lv.toast_seen.contains_key(&x.id)) && t - self.toast_vis_t >= 1.0 {
            self.toast_vis_t = t;
            self.toast_vis = lv.focused || self.host.is_visible().unwrap_or(true);
        }
        let mut shown = Vec::new();
        let mut gone = Vec::new();
        for x in &lv.toasts {
            if self.toast_vis || lv.focused {
                lv.toast_seen.entry(x.id.clone()).or_insert(wall);
            }
            match crate::toast::left(x, lv.toast_seen.get(&x.id).copied(), wall) {
                Some(f) => shown.push((x.clone(), f)),
                None => gone.push(x.id.clone()),
            }
        }
        for id in gone {
            crate::toast::dismiss(&lv.st, &lv.art, &id);
            lv.toasts.retain(|x| x.id != id);
        }
        lv.scene.toasts = shown;
    }

    /// The scene of the tab on screen, drawn at `size`.
    fn draw_scene(&mut self, size: Size, t: f64, wall: f64) -> crate::scene::Frame {
        let lv = self.pn.lv();
        lv.scene.plots = self.plots;
        // what became of a fresh copy, said in the foot for `COPIED_SECS`
        lv.scene.copied = lv.picked.as_ref().filter(|p| t < p.at + COPIED_SECS).map(|p| p.how);
        lv.scene.frame(&Input {
            doc: &lv.doc,
            state: &lv.state,
            view: &lv.view,
            delivered: lv.delivered,
            unread: lv.unread,
            now: t,
            wall,
            cfg: &lv.cfg,
            kitty: self.kitty,
            cell: self.cell,
            focused_pane: lv.focused,
            mouse: lv.mouse,
            project: &lv.st.project,
            w: size.cols,
            h: size.rows,
            activity: &lv.activity,
        })
    }

    /// What the pointer left on the frame: the selection being dragged, and in review mode the
    /// target with its reaction pills.
    fn draw_pointer_marks(&mut self, grid: &mut Grid, size: Size, t: f64) -> Wake {
        let lv = self.pn.lv();
        let mut wake = Wake::default();
        // the selection highlight, Everforest's visual-mode ground: the range being dragged,
        // else the one that was copied, for as long as its text is still what is there
        let look = vellum::select::Look::of(&vellum::color::EVERFOREST);
        if let Some((a, b, true)) = lv.drag {
            vellum::select::highlight(grid, &vellum::select::Selection::new(a, b), sel_clip(grid, &lv.scene, a), look);
        } else if lv.picked.as_ref().is_some_and(|p| p.range.text(grid, p.clip, vellum::select::is_rule) != p.text) {
            lv.picked = None;
        } else if let Some(p) = &lv.picked {
            vellum::select::highlight(grid, &p.range, p.clip, look);
            // the note itself is the foot's (`Scene::copied`, set in `draw_scene`)
            if t < p.at + COPIED_SECS {
                wake.at(p.at + COPIED_SECS);
            }
        }
        // review mode: the target stays tinted, and its reaction pills sit under it (above it
        // when it's at the bottom of the view)
        if let Some(tg) = lv.target.as_mut() {
            let p = &vellum::color::EVERFOREST;
            for &(y, xs, xe) in &tg.cells {
                grid.tint(vellum::layout::Rect::new(xs, y, xe.saturating_sub(xs) + 1, 1), p.purple.mix(p.bg0, 0.75));
            }
            let last = tg.cells.iter().map(|c| c.0).max().unwrap_or(0);
            let first = tg.cells.iter().map(|c| c.0).min().unwrap_or(0);
            let py = if last + 1 < size.rows.saturating_sub(3) { last + 1 } else { first.saturating_sub(1) };
            let kind = lv.doc.find(&tg.row).map(|b| b.kind.clone()).unwrap_or_default();
            let area = grid.area();
            grid.fill(vellum::layout::Rect::new(1, py, size.cols.saturating_sub(2), 1), vellum::style::Style::default().on(p.bg0));
            let mut x = 2u16;
            tg.pills.clear();
            for (label, r) in reactions(&kind) {
                let x0 = x;
                x = vellum::parts::tag(&mut grid.pen(p.bg0, area), x, py, &format!(" {label} "), p.purple) + 1;
                tg.pills.push((x0, py, x - 1 - x0, r));
            }
        }
        wake
    }

    /// The board's consumer, for every tab's sessions: a pane none of whose boards a session
    /// keeps has no activity and takes none of this path. Returns when the consumer wants the
    /// pane awake next.
    fn step_consumer(&mut self, t: f64) -> Option<f64> {
        let pn = &self.pn;
        let acts = pn.activity();
        let consumer = self.consumer.as_mut().filter(|_| !acts.is_empty() || self.consumer_on)?;
        self.consumer_on = !acts.is_empty();
        // the pane's own project's boards: another project's log has its own seqs
        let boards: Vec<(&crate::doc::Doc, &crate::store::State)> = pn.tabs.iter().filter(|l| !l.foreign).map(|l| (&l.doc, &l.state)).collect();
        let host = &self.host;
        let tick = crate::consumer::Tick {
            activity: &acts,
            t,
            wall: self.cfg.wall(),
            cfg: &self.cfg,
            store: &pn.tabs[0].st,
            last_seq: pn.tabs.iter().filter(|l| !l.foreign).map(|l| l.last_seq).max().unwrap_or(0),
            review: pn.tabs.iter().any(|l| l.review && !l.foreign),
            boards: &boards,
            visible: &|| host.is_visible(),
        };
        consumer.step(&tick)
    }

    /// Seen: an unseen change on the tab on screen waits until the pane is actually on screen
    /// for 1.5 s (a tab out of view keeps its changes unseen: they are its badge). True once
    /// the changes were marked seen just now; until then `wake` is asked to look again.
    fn see_changes(&mut self, t: f64, wake: &mut Wake) -> bool {
        let lv = self.pn.lv();
        if !lv.scene.retained.any_unseen() {
            return false;
        }
        // the host knows whether this pane is on screen (Zellij: is its tab the active one)
        let visible = if t - lv.last_seen_poll >= 1.0 {
            lv.last_seen_poll = t;
            self.host.is_visible().unwrap_or(true)
        } else {
            lv.visible_since.is_some()
        };
        if visible || lv.focused {
            let since = *lv.visible_since.get_or_insert(t);
            if lv.focused || t - since >= 1.5 {
                lv.visible_since = None;
                self.pn.mark_seen(t);
                return true;
            }
        } else {
            lv.visible_since = None;
        }
        wake.at(t + 0.5);
        false
    }

    /// The boards' files changed: read them again, and watch where they are now. A dataset
    /// registered on a file of its own is watched where that file is; a board of another
    /// project that appeared (or went) is watched where it is now. Arm, then read: whatever
    /// was written before the new watches is read.
    fn reload_boards(&mut self, t: f64) {
        self.pn.reload(t);
        for _ in 0..3 {
            let files = self.pn.data_files();
            if files == self.data_files && !self.pn.take_rewatch() {
                break;
            }
            self.data_files = files;
            self.ino = watch(&self.pn, &self.reload, &self.data_files);
            self.pn.reload(t);
        }
    }

    /// A mouse button came up at (x, y): the end of a drag, or a click (a release without
    /// movement, so a selection that starts on a button doesn't press it).
    fn release(&mut self, x: u16, y: u16, t: f64, screen: &mut Screen) {
        let lv = self.pn.lv();
        let cols = screen.size().cols;
        // a click on the tab bar is the pane's, in review mode too
        let tab = lv.scene.hit_at(x, y).and_then(tab_act).filter(|_| matches!(lv.drag, Some((_, _, false))));
        if tab.is_some() {
            lv.drag = None;
            lv.pane_act = tab;
        } else if let (true, Some((a, _, moved)), Some(g)) = (lv.review, lv.drag, screen.shown().cloned()) {
            lv.drag = None;
            lv.review_release(&g, a, (x, y), moved, cols, t);
            screen.repaint();
        } else if let (Some((a, b, moved)), Some(g)) = (lv.drag.take(), screen.shown().cloned()) {
            if moved {
                // the range stays lit: it is what was copied
                lv.clicks.reset();
                let clip = sel_clip(&g, &lv.scene, a);
                lv.pick(vellum::select::Selection::new(a, b), clip, &g, t, screen);
            } else {
                let nth = lv.clicks.click((x, y), t);
                if nth >= 2 && !lv.double_click_acts(&g, x, y) {
                    lv.pick_unit(&g, x, y, nth, t, screen);
                } else {
                    let folds = lv.view.folds.clone();
                    lv.click(&g, x, y, t);
                    lv.fold_click = lv.view.folds.iter().find(|(id, f)| folds.get(*id) != Some(*f)).map(|(id, _)| id.clone());
                }
            }
        }
    }

    /// The keyboard focus and mouse reporting are the pane's, so every tab holds the same; and
    /// what the event asked of the pane itself (another tab) is done.
    fn settle_pane(&mut self) {
        let lv = self.pn.lv();
        let (mouse, focused, act) = (lv.mouse, lv.focused, lv.pane_act.take());
        for l in &mut self.pn.tabs {
            (l.mouse, l.focused) = (mouse, focused);
        }
        // the pictures of the tab being left come down through the run loop's picture layer,
        // which deletes what the next frame no longer shows
        if let Some(a) = act {
            self.pn.act(a);
        }
    }

    /// The pane is leaving for good (q, the `--while-pid` process ended, SIGTERM, SIGHUP: the
    /// tab or terminal closed): the view is kept and this pane's own marks go. Its pictures came
    /// down as the run loop ended (`run::Loop`, on a signal too). The terminal itself (raw mode,
    /// mouse reporting, the alternate screen, the cursor) is restored when `term` drops, on a
    /// panic too (vellum's term.rs).
    fn close(&mut self) {
        leave(&mut self.pn);
    }
}

impl App for PaneApp {
    type End = Leave;

    fn frame(&mut self, t: f64, screen: &Screen) -> vellum::run::Frame {
        let (size, wall) = (screen.size(), self.cfg.wall());
        self.wake = self.step_tab(size.cols, t, wall);
        self.step_toasts(t, wall);
        let mut frame = self.draw_scene(size, t, wall);
        let marks_due = self.draw_pointer_marks(&mut frame.grid, size, t);
        self.wake.merge(marks_due);
        self.wake.merge(frame.wake);
        vellum::run::Frame { grid: frame.grid, after: String::new(), pictures: frame.pictures }
    }

    fn next(&mut self, t: f64, screen: &mut Screen) -> Next<Leave> {
        let lv = self.pn.lv();
        // once the change bars have faded, this look becomes the new "since you looked"
        if lv.fresh_look && !lv.scene.retained.nodes.values().any(|n| n.change.is_some()) {
            lv.view.seen_at = crate::util::rfc3339(lv.cfg.wall());
            lv.fresh_look = false;
        }
        // `margin tab` may have written the view file since this pane last read it: follow it
        // before saving over it
        if self.pn.edited_outside() {
            self.follow_view_file(t, screen);
        }
        self.pn.persist();

        let mut wake = self.wake;
        if let Some(at) = self.step_consumer(t) {
            wake.at(at);
        }
        let lv = self.pn.lv();
        // a half-typed `z` or count clears itself after the keymap's timeout
        if !lv.scene.pending_keys.is_empty() {
            if lv.keys.expire(t) {
                lv.scene.pending_keys.clear();
                screen.repaint();
            } else {
                wake.at(t + lv.keys.timeout);
            }
        }
        if self.see_changes(t, &mut wake) {
            // the frame that shows them seen comes at once, before anything below is asked
            return Next::Sleep(Wake { at: Some(t) });
        }
        let until_gone = self.until_ended || self.until.as_ref().is_some_and(|(p, _)| !crate::watch::alive(*p));
        // SIGTERM and SIGHUP are asked about here, not left to the loop: they come before a reload
        if self.pn.tabs.iter().any(|l| l.quit) || term::terminated() || until_gone {
            return Next::End(Leave::Close);
        }
        if let Some(exe) = self.reload.due(t) {
            // the new binary's pane says `shown` when it starts
            self.pn.hide(self.cfg.wall());
            for l in &mut self.pn.tabs {
                l.save_view();
            }
            return Next::End(Leave::Become(exe));
        }
        // a rebuild in progress is looked at again until it holds still
        if self.reload.rebuilt.is_some() {
            wake.at(t + 0.25);
        }
        Next::Sleep(wake)
    }

    fn input(&mut self, event: Event, t: f64, screen: &mut Screen) {
        let lv = self.pn.lv();
        match event {
            // a card being typed into takes every key and paste, with their modifiers
            Event::Key(..) | Event::Paste(_) if lv.typed(&event, t) => {}
            // Esc lets go of the selection, and is spent on that
            Event::Key(Key::Esc, _) if lv.picked.take().is_some() => {}
            Event::Key(k, mods) => lv.key(k, mods.ctrl, t, screen),
            Event::Focus(f) => {
                lv.focused = f;
                if f && lv.scene.retained.any_unseen() {
                    self.pn.mark_seen(t);
                }
                self.pn.focus_changed(f, self.cfg.wall());
            }
            // the wheel scrolls what it is over: the detail panel, or the list
            Event::Mouse { kind: MouseKind::WheelDown, x, y, .. } if lv.scene.in_detail(x, y) => lv.scene.detail_scroll_by(3),
            Event::Mouse { kind: MouseKind::WheelUp, x, y, .. } if lv.scene.in_detail(x, y) => lv.scene.detail_scroll_by(-3),
            Event::Mouse { kind: MouseKind::WheelDown, .. } => lv.scene.scroll_by(3),
            Event::Mouse { kind: MouseKind::WheelUp, .. } => lv.scene.scroll_by(-3),
            Event::Mouse { kind: MouseKind::Press(0), x, y, .. } => {
                // a press anywhere lets go of the selection
                lv.picked = None;
                lv.drag = Some(((x, y), (x, y), false));
            }
            Event::Mouse { kind: MouseKind::Drag(0), x, y, .. } => {
                if let Some(d) = &mut lv.drag {
                    d.1 = (x, y);
                    d.2 |= d.1 != d.0;
                }
            }
            Event::Mouse { kind: MouseKind::Release(_), x, y, .. } => self.release(x, y, t, screen),
            // kitty graphics replies Zellij writes into the pane are never keystrokes, and
            // nothing else the terminal says is the pane's
            _ => {}
        }
        self.settle_pane();
    }

    fn watch(&self) -> Vec<RawFd> {
        std::iter::once(self.ino.fd).chain(self.until.iter().map(|(_, pidfd)| pidfd.fd()).filter(|fd| *fd >= 0)).collect()
    }

    fn woke(&mut self, fd: RawFd, t: f64, screen: &mut Screen) -> Redraw {
        if fd != self.ino.fd {
            self.until_ended = true;
            return Redraw::Now;
        }
        let fired = self.ino.drain();
        if fired.other {
            self.reload_boards(t);
        }
        // the view directory: this pane's own saves, or `margin tab` changing the set
        if fired.views {
            self.follow_view_file(t, screen);
        }
        if fired.data {
            self.pn.data_changed();
        }
        if fired != (Fired { data: true, ..Default::default() }) {
            return Redraw::Now;
        }
        // only a dataset changed. A board that reads none has nothing to draw for it; a board
        // that does waits out the pace: while the last data frame is less than `Pace::GAP` old
        // the pane sleeps on, so a burst of appends draws a bounded number of frames
        let lv = self.pn.lv();
        if !lv.binds && !lv.data_dirty_first() {
            return Redraw::No;
        }
        match self.pace.hold(t) {
            hold if hold > 0.0 => Redraw::By(t + hold),
            _ => Redraw::Now,
        }
    }
}

/// Whether kitty graphics reach the screen, as the config says or as the terminal answers, and
/// a cell's size in pixels as the terminal gave it: its reply to the query, else the window
/// size it set, (0, 0) when it gave neither.
fn probe_images(cfg: &Config, term: &mut Terminal, parser: &mut Parser, clock: &Instant) -> Reported {
    let (graphics, probed_cell) = match cfg.images.as_str() {
        "blocks" => (false, (0, 0)),
        "kitty" => (true, (0, 0)),
        _ => detect_kitty(term, parser, clock),
    };
    let sz = term.size();
    let cell = if probed_cell.0 > 0 {
        probed_cell
    } else if sz.px_w > 0 {
        (sz.px_w / sz.cols.max(1), sz.px_h / sz.rows.max(1))
    } else {
        (0, 0)
    };
    Reported { graphics, cell }
}

/// `art` is the pane's own artifact; `more` the other artifacts to show as tabs beside it (none:
/// the tabs its view file remembers).
/// Run the pane. Returns the binary the caller should exec in this same pane, when there is a
/// newer one to become: the pinned build once the pin moves (pin.rs), or, with no pin, the
/// pane's own executable once it is rebuilt. A new build then reaches every open pane without
/// anyone closing, reopening or restacking panes in sulin's Zellij layout.
pub fn run(
    st: Store,
    art: String,
    more: Vec<String>,
    cfg: Config,
    host: Box<dyn Host>,
    while_pid: Option<u32>,
) -> Result<Option<std::path::PathBuf>, String> {
    let reload = Reload::from_now(&st.home);
    let until = while_pid.map(|p| (p, crate::watch::PidFd::open(p)));
    let pane = std::env::var("ZELLIJ_PANE_ID").map(|p| format!("zj-{p}")).unwrap_or_else(|_| "tty".into());
    // without a copy_command route (plain host), a click on a token is the only pointer input
    let mouse = cfg.mouse || host.selection() == Selection::InPane;
    let pn = Pane::open(&st, &art, &more, &cfg, &pane, mouse, host.is_visible().is_none())?;
    crate::consumer::pane_started(&st);
    let mut term = Terminal::enter(Modes { mouse, kitty_keys: true, focus: true, paste: true }).map_err(|e| e.to_string())?;
    // one clock and one parser, for the probe's replies and then the loop's input
    let clock = Instant::now();
    let mut parser = Parser::new();
    let images = probe_images(&cfg, &mut term, &mut parser, &clock);
    let mut app = PaneApp::start(pn, cfg, host, reload, until, images, term.size().cols);
    let left = vellum::run::run(&mut term, parser, &mut app, || clock.elapsed().as_secs_f64()).map_err(|e| e.to_string())?;
    match left {
        Some(Leave::Become(exe)) => Ok(Some(exe)),
        Some(Leave::Close) | None => {
            app.close();
            Ok(None)
        }
    }
}

#[cfg(test)]
mod pane_tests {
    use super::*;
    use crate::doc::Op;

    fn pane(arts: &[&str]) -> (Store, Pane) {
        let st = crate::store::tests::temp_store();
        for a in arts {
            let doc: crate::doc::Doc = serde_json::from_value(json!({"id": a, "title": format!("proj · {a}"), "blocks": [
                {"type": "text", "id": "x", "text": "one"}, {"type": "text", "id": "y", "text": "two"}]}))
            .unwrap();
            st.put(doc, None).unwrap();
        }
        let more: Vec<String> = arts[1..].iter().map(|s| s.to_string()).collect();
        let mut pn = Pane::open(&st, arts[0], &more, &Config::default(), "tty", false, true).unwrap();
        pn.reload(0.0);
        (st, pn)
    }

    fn seen(st: &Store) -> Vec<String> {
        st.events().into_iter().filter(|e| e.kind == "seen").map(|e| e.artifact).collect()
    }

    /// A change in a tab out of view becomes its badge and stays unseen; only the tab on screen
    /// is ever logged as seen, and the other one is when it comes on screen.
    #[test]
    fn only_the_tab_on_screen_is_seen() {
        let (st, mut pn) = pane(&["a", "b"]);
        assert_eq!(pn.infos().iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        for a in ["a", "b"] {
            st.patch(a, &[Op::Set { id: "x".into(), field: "text".into(), value: json!("uno") }], None).unwrap();
        }
        pn.reload(1.0);
        let infos = pn.infos();
        assert_eq!((infos[0].unseen, infos[1].unseen), (0, 1), "the tab on screen has no badge; the other counts its change");
        pn.mark_seen(2.0);
        assert_eq!(seen(&st), ["a"]);
        assert_eq!(pn.infos()[1].unseen, 1, "b is still unseen");
        assert!(pn.act(PaneAct::Next(1)));
        assert_eq!(pn.active, 1);
        pn.mark_seen(3.0);
        assert_eq!(seen(&st), ["a", "b"]);
        // a, now out of view, has nothing new
        assert_eq!(pn.infos()[0].unseen, 0);
    }

    fn views(st: &Store) -> Vec<(String, serde_json::Value)> {
        st.events().into_iter().filter(|e| crate::store::is_view(&e.kind)).map(|e| (e.kind, e.value)).collect()
    }

    /// The board on screen is said once: `shown` at the start, `hidden` then `shown` on a tab
    /// switch (with how long the board coming back was away), `shown` again after a long time
    /// without the terminal focus, `hidden` on the way out. None of it is a decision or an
    /// action: the hooks hand a Claude session nothing.
    #[test]
    fn a_tab_switch_says_hidden_then_shown_once_each() {
        let (st, mut pn) = pane(&["a", "b"]);
        pn.view_step(100.0);
        pn.view_step(101.0);
        assert_eq!(views(&st), [("a.shown".to_string(), json!({"since": null}))], "once, however many frames");
        assert!(pn.act(PaneAct::Next(1)));
        pn.view_step(130.0);
        pn.view_step(131.0);
        assert_eq!(views(&st)[1..], [("a.hidden".to_string(), json!({"for": 30})), ("b.shown".to_string(), json!({"since": null}))]);
        assert!(pn.act(PaneAct::Prev(1)));
        pn.view_step(190.0);
        assert_eq!(views(&st)[3..], [("b.hidden".to_string(), json!({"for": 60})), ("a.shown".to_string(), json!({"since": 60}))]);
        // the focus: a short time away says nothing, a long one says shown again; never hidden
        pn.focus_changed(false, 200.0);
        pn.focus_changed(true, 200.0 + REFOCUS_SECS - 1.0);
        assert_eq!(views(&st).len(), 5);
        pn.focus_changed(false, 300.0);
        pn.focus_changed(true, 300.0 + REFOCUS_SECS + 30.0);
        pn.focus_changed(true, 500.0);
        assert_eq!(views(&st)[5..], [("a.shown".to_string(), json!({"since": 90}))]);
        pn.hide(500.0);
        assert_eq!(views(&st)[6..], [("a.hidden".to_string(), json!({"for": 310}))]);
        let evs = st.events();
        let e = evs.iter().find(|e| e.kind == "a.shown").unwrap();
        assert_eq!((e.artifact.as_str(), e.id.as_str(), e.by.as_str(), e.via.as_str()), ("a", "", "you", "pane"));
        // passive: no decision, no action, nothing for a Claude session's hooks
        assert!(evs.iter().all(|e| !crate::store::is_decision(e) && !crate::store::is_action(e)));
        assert!(crate::claude::hook::unread(&st, "sess").is_empty());
        assert!(crate::claude::hook::actions_for_session(&st, "a", 0).is_empty() && crate::claude::hook::actions_for_session(&st, "b", 0).is_empty());
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// A tab from another project: read from that project's store, and what the person does on
    /// it (an action key, the view events) is appended to that project's log, not the pane's.
    #[test]
    fn a_foreign_tab_reads_and_writes_its_own_project() {
        let (st, _) = pane(&["a"]);
        let work = Store::new(st.home.clone(), "work".into());
        let doc: crate::doc::Doc = serde_json::from_value(json!({"id": "reviews", "title": "Reviews", "blocks": [
            {"type": "row", "id": "pr-1", "text": "Cache the layout", "actions": [{"key": "e", "name": "retry"}]}]}))
        .unwrap();
        work.put(doc, None).unwrap();
        let mut pn = Pane::open(&st, "a", &["work:reviews".into()], &Config::default(), "tty", false, true).unwrap();
        pn.reload(0.0);
        assert_eq!(pn.set(), ["a", "work:reviews"]);
        let infos = pn.infos();
        assert_eq!((infos[0].project.as_str(), infos[1].title.as_str(), infos[1].project.as_str()), ("", "Reviews", "work"));
        assert!(pn.act(PaneAct::Next(1)));
        pn.view_step(10.0);
        let lv = pn.lv();
        lv.scene.focus = Some("pr-1".into());
        assert!(lv.action_key('e', 1.0));
        let kinds = |s: &Store| s.events().into_iter().map(|e| e.kind).filter(|k| k.starts_with("reviews.")).collect::<Vec<_>>();
        assert_eq!(kinds(&work), ["reviews.shown", "reviews.retry"]);
        assert!(kinds(&st).is_empty(), "nothing of it in the pane's own project");
        let e = work.events().into_iter().find(|e| e.kind == "reviews.retry").unwrap();
        assert_eq!((e.artifact.as_str(), e.id.as_str()), ("reviews", "pr-1"));
        // the set, with the project, is in the pane's own view file; the tab's view in its project's
        pn.persist();
        assert_eq!((st.view("a", "tty").tabs, st.view("a", "tty").tab), (vec!["a".to_string(), "work:reviews".into()], "work:reviews".to_string()));
        assert_eq!(work.view("reviews", "tty").focus.as_deref(), Some("pr-1"));
        let again = Pane::open(&st, "a", &[], &Config::default(), "tty", false, true).unwrap();
        assert_eq!((again.set(), again.active, again.tabs[1].st.project.as_str()), (vec!["a".to_string(), "work:reviews".into()], 1, "work"));
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// A tab whose project or board is not there opens saying so, writes nothing there, and
    /// fills in when the board appears.
    #[test]
    fn a_missing_foreign_board_is_a_tab_that_says_so() {
        let (st, _) = pane(&["a"]);
        let mut v = st.view("a", "tty");
        crate::tabs::edit(&mut v, "a", "add", "gone:reviews").unwrap();
        crate::tabs::edit(&mut v, "a", "show", "gone:reviews").unwrap();
        st.save_view("a", "tty", &v);
        let mut pn = Pane::open(&st, "a", &[], &Config::default(), "tty", false, true).unwrap();
        pn.reload(0.0);
        assert_eq!((pn.set(), pn.active), (vec!["a".to_string(), "gone:reviews".into()], 1));
        let why = pn.tabs[1].gone.clone().unwrap();
        assert!(why.starts_with("no project \"gone\" in ") && pn.tabs[1].doc.find("missing").is_some(), "{why}");
        assert!(pn.infos()[1].failed);
        // looked at, switched away from, saved: the project is not created by any of it
        pn.view_step(1.0);
        pn.mark_seen(2.0);
        assert!(pn.act(PaneAct::Prev(1)));
        pn.view_step(3.0);
        pn.persist();
        leave(&mut pn);
        let gone = Store::new(st.home.clone(), "gone".into());
        assert!(!gone.dir().exists());
        // the project with another board: the line names the board; then the board itself
        gone.put(serde_json::from_value(json!({"id": "other", "blocks": []})).unwrap(), None).unwrap();
        pn.reload(4.0);
        assert_eq!(pn.tabs[1].gone.as_deref(), Some("no board \"reviews\" in project gone: this tab shows it once it exists"));
        gone.put(
            serde_json::from_value(json!({"id": "reviews", "title": "Reviews", "blocks": [{"type": "text", "id": "x", "text": "here"}]})).unwrap(),
            None,
        )
        .unwrap();
        pn.reload(5.0);
        assert!(pn.tabs[1].gone.is_none() && pn.tabs[1].doc.find("x").is_some() && pn.take_rewatch());
        assert!(pn.watch().contains(&gone.art("reviews")));
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// The tab set and the tab on screen are written to the pane's own view file and come back
    /// on the next start; each tab keeps its own focus.
    #[test]
    fn tabs_persist_in_the_view_file() {
        let (st, mut pn) = pane(&["a", "b", "c"]);
        pn.tabs[0].scene.focus = Some("x".into());
        assert!(pn.act(PaneAct::Go(2)));
        pn.tabs[2].scene.focus = Some("y".into());
        pn.persist();
        let v = st.view("a", "tty");
        assert_eq!((v.tabs.clone(), v.tab.as_str(), v.focus.as_deref()), (vec!["a".to_string(), "b".into(), "c".into()], "c", Some("x")));
        assert_eq!(st.view("c", "tty").focus.as_deref(), Some("y"));
        assert!(st.view("b", "tty").tabs.is_empty(), "only the pane's own artifact holds the set");
        // a start with no tabs named restores the set and the tab on screen
        let again = Pane::open(&st, "a", &[], &Config::default(), "tty", false, true).unwrap();
        assert_eq!((again.set(), again.active), (vec!["a".to_string(), "b".into(), "c".into()], 2));
        // an artifact named on the command line that doesn't exist is an error
        assert!(Pane::open(&st, "a", &["nope".into()], &Config::default(), "tty", false, true).is_err());
    }

    /// `]t` / `[t` step the tabs component the focus is in, wrapping; the choice is the view's
    /// (per pane, by the component's id) and the default writes nothing; a focus inside the
    /// section that went moves to the strip.
    #[test]
    fn sub_tab_keys_step_and_persist() {
        let st = crate::store::tests::temp_store();
        let doc: crate::doc::Doc = serde_json::from_value(json!({"id": "a", "title": "a", "blocks": [
            {"type": "tabs", "id": "views", "children": [
                {"type": "section", "id": "mine", "title": "Mine", "children": [{"type": "row", "id": "m1", "text": "mine"}]},
                {"type": "section", "id": "team", "title": "Team", "children": [{"type": "row", "id": "t1", "text": "team"}]}]},
            {"type": "row", "id": "out", "text": "outside"}]}))
        .unwrap();
        st.put(doc, None).unwrap();
        let mut pn = Pane::open(&st, "a", &[], &Config::default(), "tty", false, true).unwrap();
        pn.reload(0.0);
        let lv = pn.lv();
        lv.scene.focus = Some("m1".into());
        lv.subtab_step(1);
        assert_eq!(lv.view.subtabs.get("views").map(String::as_str), Some("team"));
        assert_eq!(lv.scene.focus.as_deref(), Some("views"), "the focus left with its section: it goes to the strip");
        pn.persist();
        assert_eq!(st.view("a", "tty").subtabs.get("views").map(String::as_str), Some("team"));
        let lv = pn.lv();
        lv.subtab_step(1);
        assert!(lv.view.subtabs.is_empty(), "wrapped to the first, which is the default");
        lv.subtab_step(-1);
        assert_eq!(lv.view.subtabs.get("views").map(String::as_str), Some("team"));
        // outside any tabs component the keys do nothing
        lv.scene.focus = Some("out".into());
        lv.subtab_step(1);
        assert_eq!(lv.view.subtabs.get("views").map(String::as_str), Some("team"));
        // a click on a tab is the same switch
        lv.subtab_show("views", "mine");
        assert!(lv.view.subtabs.is_empty());
        lv.subtab_show("views", "nope");
        assert!(lv.view.subtabs.is_empty(), "a section that isn't there changes nothing");
        // the keymap
        let mut k = keys();
        let mut feed = |s: &str| s.chars().map(|c| k.feed(vellum::keymap::Press::ch(c), 0.0)).last().unwrap();
        assert_eq!(feed("]t"), vellum::keymap::Fed::Act(Act::SubNext, 1));
        assert_eq!(feed("[t"), vellum::keymap::Fed::Act(Act::SubPrev, 1));
        assert_eq!(feed("]]"), vellum::keymap::Fed::Act(Act::NextSection, 1));
    }

    /// gt and gT wrap; a count goes to that tab; a click on the bar is the same action.
    #[test]
    fn tab_keys_and_clicks() {
        let (_st, mut pn) = pane(&["a", "b", "c"]);
        assert!(pn.act(PaneAct::Prev(1)));
        assert_eq!(pn.active, 2, "gT from the first wraps to the last");
        assert!(pn.act(PaneAct::Next(1)));
        assert_eq!(pn.active, 0);
        assert!(pn.act(PaneAct::Go(1)));
        assert!(!pn.act(PaneAct::Go(1)), "already there");
        assert!(pn.act(PaneAct::Go(9)));
        assert_eq!(pn.active, 2, "a count past the end is the last tab");
        assert_eq!(tab_act("mg:tab/1"), Some(PaneAct::Go(1)));
        assert_eq!(tab_act("mg:tab/prev"), Some(PaneAct::Prev(1)));
        assert_eq!(tab_act("mg:todo/x"), None);
        // the keymap: gt, 2gt, gT
        let mut k = keys();
        let mut feed = |s: &str| s.chars().map(|c| k.feed(vellum::keymap::Press::ch(c), 0.0)).last().unwrap();
        assert_eq!(feed("gt"), vellum::keymap::Fed::Act(Act::TabNext, 1));
        assert_eq!(feed("2gt"), vellum::keymap::Fed::Act(Act::TabNext, 2));
        assert_eq!(feed("gT"), vellum::keymap::Fed::Act(Act::TabPrev, 1));
    }

    /// `margin tab` writes the view file; the pane follows it, keeping the scenes of the tabs
    /// that stay.
    #[test]
    fn pane_follows_the_view_file() {
        let (st, mut pn) = pane(&["a", "b"]);
        pn.persist();
        pn.tabs[1].scene.focus = Some("y".into());
        let doc: crate::doc::Doc = serde_json::from_value(json!({"id": "c", "title": "c", "blocks": []})).unwrap();
        st.put(doc, None).unwrap();
        let mut v = st.view("a", "tty");
        crate::tabs::edit(&mut v, "a", "add", "c").unwrap();
        crate::tabs::edit(&mut v, "a", "show", "c").unwrap();
        st.save_view("a", "tty", &v);
        assert!(pn.sync(&Config::default(), 1.0));
        assert_eq!((pn.set(), pn.active), (vec!["a".to_string(), "b".into(), "c".into()], 2));
        assert_eq!(pn.tabs[1].scene.focus.as_deref(), Some("y"), "b kept its scene");
        assert!(!pn.sync(&Config::default(), 2.0), "nothing new in the file");
        // the tab on screen is removed: its left neighbour comes forward
        crate::tabs::edit(&mut v, "a", "rm", "c").unwrap();
        st.save_view("a", "tty", &v);
        assert!(pn.sync(&Config::default(), 3.0));
        assert_eq!((pn.set(), pn.active), (vec!["a".to_string(), "b".into()], 1));
    }
}

#[cfg(test)]
mod action_tests {
    use super::*;
    use crate::doc::Op;

    /// A board with a feed-owned table whose rows offer `e retry`, one row with its own action,
    /// and a board-wide `u refresh`.
    fn board() -> (Store, Pane) {
        let st = crate::store::tests::temp_store();
        let doc: crate::doc::Doc = serde_json::from_value(json!({"id": "ci", "title": "CI", "actions": [{"key": "u", "name": "refresh", "label": "refresh all"}], "blocks": [
            {"type": "table", "id": "job", "columns": [{"key": "name"}], "actions": [{"key": "e", "name": "retry", "label": "retry the job"}], "children": [
                {"type": "tr", "id": "job-1", "target": "https://example.com/job/1", "detail": "exit 2", "cells": {"name": "build"}},
                {"type": "tr", "id": "job-2", "cells": {"name": "test"}, "actions": [{"key": "X", "name": "cancel"}]}]},
            {"type": "text", "id": "note", "text": "a note"}]}))
        .unwrap();
        st.put(doc, None).unwrap();
        // the table is a feed's: its rows are read-only content, and still take the person's actions
        std::fs::write(st.dir().join("owners.json"), r#"{"owners": [{"name": "ci", "board": "ci", "owns": "job"}]}"#).unwrap();
        let mut pn = Pane::open(&st, "ci", &[], &Config::default(), "tty", false, true).unwrap();
        pn.reload(0.0);
        (st, pn)
    }

    fn handler(st: &Store, name: &str, on: &str) {
        let h = crate::handler::Handler {
            name: name.into(),
            cmd: vec!["true".into()],
            on: vec![on.into()],
            board: String::new(),
            owns: String::new(),
            paused: false,
            cwd: "/".into(),
            path: String::new(),
            timeout: 60.0,
            retries: 3,
            added: String::new(),
        };
        crate::handler::edit_registry(st, |r| r.add(h)).unwrap();
        st.cursor_or_create(&format!("handler:{name}"));
    }

    fn frame(lv: &mut Live, w: u16) -> (String, Grid) {
        let g = lv
            .scene
            .frame(&Input {
                doc: &lv.doc,
                state: &lv.state,
                view: &lv.view,
                delivered: 0,
                unread: 0,
                now: 10.0,
                wall: epoch_now(),
                cfg: &lv.cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: true,
                mouse: true,
                project: "proj",
                w,
                h: 30,
                activity: &[],
            })
            .grid;
        (g.to_text(), g)
    }

    /// A store file that does not parse is said on the first row, over what was last read well,
    /// and the row goes once the file is whole again. An unreadable state.json read as an empty
    /// one would draw every finished step as not done.
    #[test]
    fn a_damaged_file_keeps_what_was_read_and_says_so() {
        let st = crate::store::tests::temp_store();
        let doc = json!({"id": "plan", "title": "Plan", "blocks": [{"type": "todo", "id": "t1", "text": "Seed the db"}]});
        st.put(serde_json::from_value(doc).unwrap(), None).unwrap();
        st.decide("plan", "t1", "check", json!("done"), "click", None).unwrap();
        let cfg = Config { motion: "off".into(), ..Config::default() };
        let mut pn = Pane::open(&st, "plan", &[], &cfg, "tty", false, true).unwrap();
        pn.reload(0.0);
        let status = |pn: &mut Pane| pn.lv().state.decisions.get("t1").map(|d| d.value.clone());
        let whole = status(&mut pn);
        assert!(whole.is_some());
        for file in ["state.json", "doc.json"] {
            let p = st.dir().join("plan").join(file);
            let good = std::fs::read(&p).unwrap();
            std::fs::write(&p, "{\"v\": 1, \"cut").unwrap();
            pn.reload(1.0);
            let (text, _) = frame(pn.lv(), 90);
            assert!(text.contains("Damaged:") && text.contains(file), "{file}: {text}");
            assert!(text.contains("Seed the db"), "{file}: {text}");
            assert_eq!(status(&mut pn), whole, "{file}");
            std::fs::write(&p, good).unwrap();
            pn.reload(2.0);
            assert!(!frame(pn.lv(), 90).0.contains("Damaged:"), "{file} is whole again");
        }
    }

    /// A section folded by itself because it is stale opens on one press of the fold key:
    /// `toggle_fold` reads the fold the scene draws (`Scene::folded`), staleness included.
    #[test]
    fn an_auto_folded_stale_section_opens_in_one_press() {
        let st = crate::store::tests::temp_store();
        let doc: crate::doc::Doc = serde_json::from_value(json!({"id": "old", "title": "Old", "blocks": [
            {"type": "section", "id": "s", "title": "S", "as_of": "2026-01-01T00:00:00Z", "stale_after": "1h", "children": [
                {"type": "row", "id": "r", "text": "from a dead agent"}]}]}))
        .unwrap();
        st.put(doc, None).unwrap();
        let mut pn = Pane::open(&st, "old", &[], &Config::default(), "tty", false, true).unwrap();
        pn.reload(0.0);
        let lv = &mut pn.tabs[0];
        assert!(!frame(lv, 60).0.contains("from a dead agent"), "folded by itself");
        lv.toggle_fold("s", None, false);
        assert_eq!(lv.view.folds.get("s"), Some(&false));
        frame(lv, 60);
        assert!(lv.scene.order.iter().any(|i| i == "r"), "its row is listed again (it eases in): {:?}", lv.scene.order);
    }

    /// A board bound to two datasets, in a pane: a plot, a line of text and a table.
    fn data_board() -> (Store, Pane) {
        let st = crate::store::tests::temp_store();
        crate::data::tests::held(&st, "requests");
        crate::data::tests::held(&st, "prs");
        st.data_put("requests", None, &(0..5).map(|i| json!({"rps": 70 + i})).collect::<Vec<_>>()).unwrap();
        st.data_put(
            "prs",
            None,
            &[json!({"id": 12, "title": "Cache the layout"}), json!({"id": 14, "title": "Fix the flaky test", "target": "https://example.com/14"})],
        )
        .unwrap();
        let doc: crate::doc::Doc = serde_json::from_value(json!({"id": "dash", "title": "Dash", "blocks": [
            {"type": "plot", "id": "load", "kind": "spark", "data": "requests", "y": ["rps"], "last": 5},
            {"type": "text", "id": "note", "text": "now ~[@requests.rps:3]"},
            {"type": "table", "id": "pr", "rows": "prs", "key": "id", "actions": [{"key": "e", "name": "retry"}], "columns": [{"key": "id", "title": "PR"}, {"key": "title", "title": "Title"}]}]}))
        .unwrap();
        st.put(doc, None).unwrap();
        st.put(
            serde_json::from_value(json!({"id": "other", "title": "Other", "blocks": [{"type": "text", "id": "x", "text": "nothing bound"}]}))
                .unwrap(),
            None,
        )
        .unwrap();
        let mut pn = Pane::open(&st, "dash", &["other".to_string()], &Config::default(), "tty", false, true).unwrap();
        pn.on_screen(80);
        pn.reload(0.0);
        (st, pn)
    }

    /// One frame of the tab on screen at `now`, the way the loop draws it: the datasets first.
    fn data_frame(pn: &mut Pane, pace: &mut crate::data::Pace, now: f64) -> String {
        pn.on_screen(80);
        let lv = pn.lv();
        lv.data_step(pace, now, epoch_now());
        lv.scene
            .frame(&Input {
                doc: &lv.doc,
                state: &lv.state,
                view: &lv.view,
                delivered: 0,
                unread: 0,
                now,
                wall: epoch_now(),
                cfg: &lv.cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: false,
                project: "proj",
                w: 80,
                h: 24,
                activity: &[],
            })
            .grid
            .to_text()
    }

    /// A dataset changing is not the document changing: the plot and the inline strip draw the
    /// new numbers, a table's rows keep their ids (the focus stays on a record, a record that
    /// goes collapses away, a new one opens), and through all of it the board has the revision
    /// it had, no change bar, no unseen count and no "new" in its title bar.
    #[test]
    fn a_dataset_change_redraws_without_a_revision_a_change_bar_or_an_unseen_count() {
        let (st, mut pn) = data_board();
        let mut pace = crate::data::Pace::new();
        let t = data_frame(&mut pn, &mut pace, 1.0);
        assert!(t.contains("12 Cache the layout") && t.contains("14 Fix the flaky test") && t.contains("now ▁▅█"), "{t}");
        let ids = |pn: &mut Pane| pn.lv().doc.find("pr").unwrap().children.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&mut pn), ["pr-12", "pr-14"], "a row's id is the table's id and the record's key");
        assert!(pn.lv().scene.focusable.contains(&"pr-14".to_string()));
        pn.lv().scene.focus = Some("pr-14".into());
        let rev = st.load("dash").unwrap().rev;
        // new numbers, a record gone and a record new
        st.data_append("requests", None, &[json!({"rps": 10}), json!({"rps": 200})]).unwrap();
        st.data_put("prs", None, &[json!({"id": 14, "title": "Fix the flaky test"}), json!({"id": 15, "title": "A third"})]).unwrap();
        pn.data_changed();
        let t = data_frame(&mut pn, &mut pace, 10.0);
        assert!(t.contains("now ▃▁█"), "{t}");
        assert_eq!(ids(&mut pn), ["pr-14", "pr-15"]);
        let lv = pn.lv();
        assert_eq!((lv.scene.focus.as_deref(), lv.doc.rev, lv.raw.rev, st.load("dash").unwrap().rev), (Some("pr-14"), rev, rev, rev));
        assert!(lv.raw.find("pr").unwrap().children.is_empty(), "the rows live in the pane's copy only");
        // the row that went is leaving (it collapses where it was), the new one is opening
        assert!(lv.scene.retained.get("pr-12").map(|n| n.leaving).unwrap_or(false), "pr-12 animates out");
        assert!(lv.scene.retained.get("pr-15").is_some());
        // and nothing is marked as changed: no bar, no unseen count, no tour stop, no title tag
        assert!(lv.scene.retained.nodes.values().all(|n| n.change.is_none() && !n.unseen), "a change bar or an unseen mark");
        assert_eq!((lv.scene.unseen_count(), lv.scene.change_step(true)), (0, None));
        let later = data_frame(&mut pn, &mut pace, 30.0);
        assert!(!later.lines().next().unwrap().contains(" new ") && !later.contains("Cache the layout") && later.contains("15 A third"), "{later}");
        assert_eq!(pn.infos()[0].unseen, 0);
        // the action's event carries the record
        pn.lv().fire("pr-15", "retry", "key", 31.0);
        let ev = st.events().into_iter().find(|e| e.kind == "dash.retry").unwrap();
        assert_eq!((ev.id.as_str(), ev.value["cells"]["title"].as_str(), ev.rev), ("pr-15", Some("A third"), rev));
        // a real change to the document is still one
        st.patch("dash", &[crate::doc::Op::Set { id: "note".into(), field: "text".into(), value: json!("edited ~[@requests.rps:3]") }], None)
            .unwrap();
        pn.reload(40.0);
        data_frame(&mut pn, &mut pace, 40.0);
        assert!(pn.lv().scene.retained.get("note").unwrap().unseen && pn.lv().doc.rev == rev + 1);
        assert_eq!(ids(&mut pn), ["pr-14", "pr-15"], "and the rows are still there after a reload");
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// An owner's rows are content, kept in the owner's own file: its write leaves the board's
    /// rev (the layout's) where it was, and the pane still reconciles the rows by id and flags
    /// them as it always did: a change bar and an unseen mark on what changed or appeared, the
    /// row that went collapsing where it was, the count in the title bar and on the tab. The
    /// reload reads the one file that changed and nothing else.
    #[test]
    fn an_owners_write_marks_its_changed_rows_and_the_title_counts_them() {
        let st = crate::store::tests::temp_store();
        let doc: crate::doc::Doc = serde_json::from_value(json!({"id": "ci", "title": "CI", "blocks": [
            {"type": "table", "id": "jobs", "columns": [{"key": "name", "title": "Job"}]},
            {"type": "text", "id": "note", "text": "a note of the layout"}]}))
        .unwrap();
        st.put(doc, None).unwrap();
        st.add_owner(crate::owner::Owner {
            name: "queue".into(),
            board: "ci".into(),
            owns: "run".into(),
            expect_every: None,
            added: crate::util::now_rfc3339(),
            last_write: String::new(),
        })
        .unwrap();
        let row = |id: &str, name: &str| {
            crate::doc::parse_line(&json!({"type": "tr", "id": id, "parent": "jobs", "cells": {"name": name}}).to_string()).unwrap()
        };
        st.apply_as("ci", "queue", &[row("run-1", "build"), row("run-2", "test")].concat()).unwrap();
        let mut pn = Pane::open(&st, "ci", &[], &Config::default(), "tty", false, true).unwrap();
        pn.on_screen(80);
        pn.reload(0.0);
        let mut pace = crate::data::Pace::new();
        let t = data_frame(&mut pn, &mut pace, 1.0);
        assert!(t.contains("build") && t.contains("test") && !t.lines().next().unwrap().contains(" new "), "{t}");
        let rev = pn.lv().doc.rev;
        // nothing changed: a reload reads no file again
        let r0 = crate::store::file_reads();
        pn.reload(2.0);
        assert_eq!(crate::store::file_reads(), r0, "an unchanged board is not read again");
        // the owner writes: one row changed, one new, one gone
        let mut ops = [row("run-2", "test (retried)"), row("run-3", "deploy")].concat();
        ops.push(crate::doc::Op::Rm { id: "run-1".into() });
        assert_eq!(st.apply_as("ci", "queue", &ops).unwrap(), rev, "the board's rev did not move");
        let r1 = crate::store::file_reads();
        pn.reload(10.0);
        let (reads, bytes) = crate::store::file_reads();
        let file = std::fs::metadata(st.art("ci").join("owned/owner.queue.json")).unwrap().len();
        assert_eq!((reads - r1.0, bytes - r1.1), (1, file), "the reload reads the owner's file, and only it");
        data_frame(&mut pn, &mut pace, 10.0);
        // a moment later: the new row has opened, the one that went has closed
        let t = data_frame(&mut pn, &mut pace, 12.0);
        let lv = pn.lv();
        assert_eq!((lv.doc.rev, lv.raw.owned["owner:queue"].rev), (rev, 2));
        assert!(t.contains("test (retried)") && t.contains("deploy"), "{t}");
        for id in ["run-2", "run-3"] {
            let n = lv.scene.retained.get(id).unwrap();
            assert!(n.unseen && n.change.is_some(), "{id} is flagged as changed");
        }
        assert!(lv.scene.retained.get("run-1").map(|n| n.leaving).unwrap_or(true) && !t.contains("build"), "run-1 animated out: {t}");
        assert!(!lv.scene.retained.get("note").unwrap().unseen && !lv.scene.retained.get("jobs").unwrap().unseen, "the layout did not change");
        assert_eq!(lv.scene.unseen_count(), 2);
        // unseen for a while (nobody looked): the title bar says how many
        let t = data_frame(&mut pn, &mut pace, 30.0);
        assert!(t.lines().next().unwrap().contains(" 2 new "), "the title bar counts them: {t}");
        assert_eq!(pn.infos()[0].unseen, 0, "the tab on screen has no badge");
        let lv = pn.lv();
        // the same state again is no change: nothing new is flagged
        st.apply_as("ci", "queue", &row("run-3", "deploy")).unwrap();
        lv.reload(40.0);
        assert_eq!(lv.scene.unseen_count(), 2);
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// The pace and the tab on screen bound what a busy dataset costs: a burst of appends is
    /// read and drawn at most once per `Pace::GAP`, an unchanged file is not read at all, and a
    /// tab out of view reads nothing until it is shown.
    #[test]
    fn a_burst_of_appends_is_read_at_the_pace_and_only_by_the_tab_on_screen() {
        let (st, mut pn) = data_board();
        let mut pace = crate::data::Pace::new();
        data_frame(&mut pn, &mut pace, 1.0);
        let r0 = crate::data::reads();
        // 50 appends 10 ms apart: half a second
        let mut refreshes = 0;
        for i in 0..50 {
            let t = 2.0 + i as f64 * 0.01;
            st.data_append("requests", None, &[json!({"rps": i})]).unwrap();
            pn.data_changed();
            let before = crate::data::reads();
            let due = pn.lv().data_step(&mut pace, t, epoch_now());
            let read = crate::data::reads() > before;
            refreshes += read as usize;
            assert!(read || due.is_some(), "a change that is not drawn is owed a wake-up");
        }
        assert!((4..=6).contains(&refreshes), "{refreshes} reads for 50 appends in half a second");
        // the wake-up comes: the last appends are drawn
        let t = data_frame(&mut pn, &mut pace, 3.0);
        assert!(!pn.lv().data_dirty && t.contains("now ▁▅█"), "{t}");
        // nothing changed: a frame reads nothing (the cache is by length and mtime)
        let r1 = crate::data::reads();
        pn.data_changed();
        data_frame(&mut pn, &mut pace, 4.0);
        assert_eq!(crate::data::reads(), r1);
        assert!(r1 - r0 < 20);
        // the other tab on screen: appends are not read by the board out of view
        pn.switch(1);
        data_frame(&mut pn, &mut pace, 5.0);
        let r2 = crate::data::reads();
        for i in 0..20 {
            st.data_append("requests", None, &[json!({"rps": 500 + i})]).unwrap();
            pn.data_changed();
            data_frame(&mut pn, &mut pace, 6.0 + i as f64);
        }
        assert_eq!(crate::data::reads(), r2, "a tab out of view costs nothing");
        assert!(!pn.lv().binds && pn.tabs[0].data_dirty);
        pn.switch(0);
        let t = data_frame(&mut pn, &mut pace, 60.0);
        assert!(crate::data::reads() > r2 && t.contains("now ▁▅█"), "shown again, it reads: {t}");
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// An overdue dataset marks what is bound to it the way an overdue owner marks its rows, and
    /// puts the failure mark on the board's tab.
    #[test]
    fn an_overdue_dataset_marks_what_is_bound_to_it() {
        let (st, mut pn) = data_board();
        st.data_set("prs", |d| d.expect_every = Some(600.0)).unwrap();
        pn.reload(0.0);
        let mut pace = crate::data::Pace::new();
        let t = data_frame(&mut pn, &mut pace, 1.0);
        assert!(!t.contains("stale") && !pn.infos()[0].failed, "{t}");
        let next = pn.lv().data.next_stale(epoch_now()).unwrap();
        assert!((next - epoch_now() - 600.0).abs() < 5.0, "the pane wakes when it would go stale");
        // an hour on
        let lv = pn.lv();
        lv.show_data(epoch_now() + 3600.0);
        assert_eq!(
            lv.scene.stale_data.keys().cloned().collect::<std::collections::BTreeSet<_>>(),
            ["pr", "pr-12", "pr-14"].iter().map(|s| s.to_string()).collect()
        );
        let t = lv
            .scene
            .frame(&Input {
                doc: &lv.doc,
                state: &lv.state,
                view: &lv.view,
                delivered: 0,
                unread: 0,
                now: 2.0,
                wall: epoch_now() + 3600.0,
                cfg: &lv.cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: false,
                project: "proj",
                w: 90,
                h: 24,
                activity: &[],
            })
            .grid
            .to_text();
        assert_eq!(t.matches("◷ stale · last updated 1h ago, expected every 10m").count(), 1, "{t}");
        assert_eq!(t.matches("◷ stale").count(), 3, "the table and its two rows: {t}");
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// What the pane's watches report: a dataset's file is `data` and never a reload; the project
    /// lock every command opens is nothing; an external file counts by its own name only.
    #[test]
    fn the_watch_tells_a_dataset_from_a_document_and_ignores_the_lock() {
        let st = crate::store::tests::temp_store();
        let ext = st.home.join("elsewhere");
        std::fs::create_dir_all(&ext).unwrap();
        crate::data::tests::held(&st, "requests");
        st.data_add("log", crate::data::Dataset { file: Some(ext.join("app.jsonl").display().to_string()), ..Default::default() }).unwrap();
        let ino = Inotify::new(&[st.dir()], &st.dir().join("view"), &st.dir(), &st.data_dir(), &[ext.join("app.jsonl")]);
        // making the watched directories is itself news: read past it
        ino.drain();
        assert_eq!(ino.drain(), Fired::default());
        st.data_append("requests", None, &[json!(1)]).unwrap();
        assert_eq!(ino.drain(), Fired { data: true, ..Default::default() }, "an append: the lock is taken, the file grows, no document changed");
        std::fs::write(ext.join("unrelated.txt"), "x").unwrap();
        assert_eq!(ino.drain(), Fired::default(), "another file beside an external dataset");
        std::fs::write(ext.join("app.jsonl"), "{\"a\": 1}\n").unwrap();
        assert_eq!(ino.drain(), Fired { data: true, ..Default::default() });
        st.emit("x.y", "", "", json!(1), "you", "emit").unwrap();
        assert_eq!(ino.drain(), Fired { other: true, ..Default::default() }, "an event is appended to the log in the project directory");
        st.data_set("requests", |d| d.cap = Some(9)).unwrap();
        assert!(ino.drain().other, "the registry changed: reload, and look at the watches again");
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// An action's key on a feed-owned row appends `<board>.<name>` with the row's id and a
    /// snapshot of it, by the person, via the key. The nearest declaration wins; a key nothing
    /// declares is not an action; the pane's own keys can't be declared at all.
    #[test]
    fn an_action_key_appends_the_event_with_the_row_snapshot() {
        let (st, mut pn) = board();
        let lv = pn.lv();
        lv.scene.focus = Some("job-1".into());
        assert!(lv.action_key('e', 1.0));
        let e = st.events().into_iter().find(|e| e.kind == "ci.retry").expect("the event");
        assert_eq!((e.artifact.as_str(), e.id.as_str(), e.by.as_str(), e.via.as_str(), e.rev), ("ci", "job-1", "you", "key", 1));
        assert_eq!(e.value, json!({"cells": {"name": "build"}, "target": "https://example.com/job/1", "detail": "exit 2"}));
        assert_eq!(st.load("ci").unwrap().rev, 1, "an action changes no content");
        // the row's own action, the table's, and the board's, each from the same row
        lv.scene.focus = Some("job-2".into());
        assert!(lv.action_key('X', 1.0) && lv.action_key('e', 1.0) && lv.action_key('u', 1.0));
        assert!(!lv.action_key('y', 1.0), "nothing declares y");
        // off the table only the board's action is on offer
        lv.scene.focus = Some("note".into());
        assert!(!lv.action_key('e', 1.0) && lv.action_key('u', 1.0));
        let kinds: Vec<(String, String)> = st.events().into_iter().filter(crate::store::is_action).map(|e| (e.kind, e.id)).collect();
        assert_eq!(
            kinds,
            [("ci.retry", "job-1"), ("ci.cancel", "job-2"), ("ci.retry", "job-2"), ("ci.refresh", "job-2"), ("ci.refresh", "note")]
                .map(|(k, i)| (k.to_string(), i.to_string()))
        );
        // enter on a row with a target is the open action: an event, and nothing is run here
        lv.fire("job-1", "open", "key", 2.0);
        let e = st.events().into_iter().find(|e| e.kind == "ci.open").unwrap();
        assert_eq!((e.id.as_str(), e.value["target"].as_str()), ("job-1", Some("https://example.com/job/1")));
        // a row with no target has nothing to open: refused, said on the row, nothing logged
        let n = st.events().len();
        lv.fire("job-2", "open", "key", 2.0);
        assert_eq!(st.events().len(), n);
        assert!(lv.scene.sent["job-2"].0.contains("has no target to open") && lv.scene.sent["job-2"].1);
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// Every binding in the pane's table parses (`keys()` panics on one that does not, and this
    /// is where that shows), and a misspelt one is refused with the binding and the name in it.
    #[test]
    fn the_pane_bindings_all_parse() {
        for (spec, act) in bindings() {
            assert!(vellum::keymap::keys(spec).is_ok(), "{spec} ({act:?}): {}", vellum::keymap::keys(spec).unwrap_err());
        }
        let err = vellum::keymap::Keymap::new(&[("j", Act::Down), ("<PgDn>", Act::PageDown)]).err().expect("PgDn is no key's name");
        assert!(err.to_string().starts_with("binding \"<PgDn>\": no key is named <PgDn>"), "{err}");
    }

    /// The keys an action can never take are the few that move the focus, quit, search, ask for
    /// help and count; a write that declares one is refused and lists only those, as is a
    /// repeated key or name and a second `open`. Any other key the pane binds is allowed.
    #[test]
    fn a_reserved_or_repeated_action_key_is_refused_at_write() {
        let reserved = reserved_keys();
        for c in ['j', 'k', 'g', 'G', '/', '?', 'q', '0', '3', '9'] {
            assert!(reserved.contains(&c), "{c} is the pane's for good");
        }
        for c in ['o', 'r', 'd', 'x', 'c', 'a', 'm', 'n', 'S', 'z', ']', 'h', 'l', 'i', 'J', 'u', 'R', 'e', '+'] {
            assert!(!reserved.contains(&c), "{c} is a board's to take");
        }
        let st = crate::store::tests::temp_store();
        st.create(crate::doc::Doc::empty("b")).unwrap();
        let add = |actions: serde_json::Value| {
            st.patch(
                "b",
                &[Op::Replace {
                    block: serde_json::from_value(json!({"type": "row", "id": "r1", "text": "t", "actions": actions})).unwrap(),
                    parent: None,
                }],
                None,
            )
        };
        let e = add(json!([{"key": "j", "name": "jump"}])).unwrap_err();
        assert!(e.ends_with("r1: action \"jump\" can't use the key 'j': the pane keeps j k g G q ? / and the digits; any other key is free"), "{e}");
        add(json!([{"key": "d", "name": "drop"}, {"key": "o", "name": "own"}, {"key": "x", "name": "cut"}])).unwrap();
        assert!(add(json!([{"key": "e", "name": "a"}, {"key": "e", "name": "b"}])).unwrap_err().contains("share the key 'e'"));
        assert!(add(json!([{"key": "e", "name": "a"}, {"key": "f", "name": "a"}])).unwrap_err().contains("two actions are named \"a\""));
        assert!(add(json!([{"key": "ee", "name": "a"}])).unwrap_err().contains("a key of one character"));
        assert!(add(json!([{"key": "e"}])).unwrap_err().contains("needs a name"));
        assert!(add(json!([{"key": "e", "name": "open"}])).unwrap_err().contains("open is the action every block with a target has"));
        assert!(add(json!([{"key": "e", "name": "a", "lable": "x"}])).unwrap_err().contains("did you mean label?"));
        assert!(add(json!("e")).unwrap_err().contains("must be a list"));
        assert_eq!(st.load("b").unwrap().rev, 2, "nothing more was written");
        add(json!([{"key": "e", "name": "edit"}, {"key": "R", "name": "rerun", "label": "run again"}])).unwrap();
        let acts = st.load("b").unwrap().actions_for(Some("r1"));
        assert_eq!(
            acts.iter().map(|a| (a.key, a.name.as_str(), a.label.as_str())).collect::<Vec<_>>(),
            [('e', "edit", "edit"), ('R', "rerun", "run again")]
        );
        // a todo takes no actions of its own; the document does, under the same rule
        let todo = Op::Add {
            parent: None,
            block: serde_json::from_value(json!({"type": "todo", "id": "t1", "text": "t", "actions": []})).unwrap(),
            before: None,
            after: None,
        };
        assert!(st.patch("b", &[todo], None).unwrap_err().contains("unknown field \"actions\" on todo"));
        let mut d = st.load("b").unwrap();
        d.actions = json!([{"key": "q", "name": "quit"}]);
        assert!(st.replace(d, None).unwrap_err().contains("the document: action \"quit\" can't use the key 'q'"));
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// The row says what became of the action until the row is updated: `sent`, then
    /// `nothing handles <name>` when no handler is registered for it; with a handler, `sent`
    /// stays while the event is unread (a warning only when the daemon is not running), and for
    /// SENT_AFTER more once its cursor passes the event.
    #[test]
    fn the_row_says_sent_until_it_is_updated_or_the_event_is_long_taken() {
        let (st, mut pn) = board();
        let lv = pn.lv();
        lv.scene.focus = Some("job-1".into());
        assert!(lv.action_key('e', 1.0));
        let t0 = epoch_now();
        assert_eq!(lv.scene.sent["job-1"], ("→ sent".to_string(), false));
        assert!(frame(lv, 100).0.contains("→ sent"), "{}", frame(lv, 100).0);
        // nobody is registered for ci.retry, and nothing took it
        assert!(lv.sent_notes(t0 + SENT_GRACE + 0.5));
        assert_eq!(lv.scene.sent["job-1"], ("nothing handles ci.retry · margin doctor".to_string(), true));
        let text = frame(lv, 100).0;
        assert!(
            text.lines().any(|l| l.contains("build") && l.contains("nothing handles ci.retry")),
            "on its row:
{text}"
        );
        assert!(lv.sent_notes(t0 + 30.0), "it stays while the row is as it was");
        assert!(!lv.sent_notes(t0 + SENT_NOBODY + 1.0) && lv.scene.sent.is_empty(), "and goes after a minute");
        // an outside tool following the log with its own cursor took it: sent a while longer
        assert!(lv.action_key('e', 1.0));
        let (seq, t0) = (st.last_seq(), epoch_now());
        st.set_cursor("mytool", seq);
        assert!(lv.sent_notes(t0 + SENT_GRACE + 0.5));
        assert_eq!(lv.scene.sent["job-1"], ("→ sent".to_string(), false));
        assert!(!lv.sent_notes(t0 + SENT_GRACE + 0.5 + SENT_AFTER) && lv.scene.sent.is_empty());
        // a handler is registered: sent until its cursor passes the event
        handler(&st, "retry", "ci.retry");
        assert!(lv.action_key('e', 1.0));
        let (seq, t0) = (st.last_seq(), epoch_now());
        assert!(lv.sent_notes(t0 + 3.0));
        assert_eq!(lv.scene.sent["job-1"].0, "→ sent", "a handler exists: it is given time");
        // no daemon runs in a test: that is what the warning is for, and it does not time out
        assert!(lv.sent_notes(t0 + SENT_LATE + 1.0));
        assert_eq!(lv.scene.sent["job-1"], ("→ sent · nothing has picked this up · margin daemon status".to_string(), true));
        assert!(lv.sent_notes(t0 + 3600.0) && lv.scene.sent["job-1"].1, "no silent drop");
        // taken with the row as it was: the note stays SENT_AFTER from when the pane saw it taken
        st.set_cursor("handler:retry", seq);
        assert!(lv.sent_notes(t0 + 3601.0));
        assert_eq!(lv.scene.sent["job-1"], ("→ sent".to_string(), false));
        assert!(lv.sent_notes(t0 + 3600.5 + SENT_AFTER));
        assert!(!lv.sent_notes(t0 + 3601.0 + SENT_AFTER) && lv.scene.sent.is_empty(), "its handler finished with it and wrote nothing");
        // a paused handler handles nothing
        crate::handler::edit_registry(&st, |r| r.set_paused("retry", true)).unwrap();
        assert!(lv.action_key('e', 1.0));
        lv.sent_notes(epoch_now() + SENT_GRACE + 0.5);
        assert!(lv.scene.sent["job-1"].0.starts_with("nothing handles ci.retry"));
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// A late event under a running daemon is no alarm: the note names the handler and what it
    /// is doing. Only a daemon that is not running, or a handler retrying a failure, warns.
    #[test]
    fn a_late_event_says_what_it_waits_on() {
        let s = |state: &str, run: &str| Some(crate::handler::Status { state: state.into(), run_started: run.into(), ..Default::default() });
        assert_eq!(late_note(true, &[("ci".into(), s("live", "2026-11-11T10:00:00Z"))]), ("→ sent · ci is running".to_string(), false));
        assert_eq!(late_note(true, &[("ci".into(), s("live", ""))]), ("→ sent · waiting on ci".to_string(), false));
        assert_eq!(late_note(true, &[("ci".into(), None), ("slow".into(), s("live", "2026-11-11T10:00:00Z"))]).0, "→ sent · slow is running");
        let (text, warn) = late_note(true, &[("ci".into(), s("retrying", ""))]);
        assert!(warn && text.starts_with("→ sent · ci failed, retrying"));
        let (text, warn) = late_note(false, &[("ci".into(), s("live", "2026-11-11T10:00:00Z"))]);
        assert!(warn && text.contains("nothing has picked this up · margin daemon status"));
    }

    /// An action may take a key the pane binds: on the block that declares it the action fires
    /// and the hint row shows the board's label, not the pane's; on another block the key is
    /// the pane's as before. A sequence under way stays the pane's.
    #[test]
    fn an_action_on_a_pane_key_wins_on_its_block_only() {
        let (st, mut pn) = board();
        let w = crate::store::Writer::Named { by: "handler:ci".into(), owns: "job".into() };
        let set = |field: &str, value: serde_json::Value| Op::Set { id: "job-2".into(), field: field.into(), value };
        st.handler_commit(
            "ci",
            &[vec![
                set("actions", json!([{"key": "d", "name": "drop", "label": "drop the job"}, {"key": "c", "name": "cancel"}])),
                set("detail", json!("more")),
            ]],
            &w,
            &[],
            None,
        );
        pn.reload(1.0);
        let lv = pn.lv();
        let n = |st: &Store| st.events().into_iter().filter(|e| e.kind == "ci.drop").count();
        lv.scene.focus = Some("job-2".into());
        assert!(lv.try_action(Key::Char('d'), false, 1.0));
        assert_eq!(n(&st), 1);
        let text = frame(lv, 140).0;
        let help = text.lines().find(|l| l.contains("? more")).expect("the hint row");
        assert!(help.contains("d drop the job") && !help.contains("d detail"), "{help}");
        // the row beside it declares no d: the pane opens the detail panel there
        lv.scene.focus = Some("job-1".into());
        assert!(!lv.try_action(Key::Char('d'), false, 1.0));
        assert_eq!(n(&st), 1);
        let text = frame(lv, 140).0;
        assert!(text.lines().any(|l| l.contains("? more") && l.contains("d detail")), "{text}");
        // z then c is the pane's zc, on the row with an action on c too; a count is dropped
        lv.scene.focus = Some("job-2".into());
        lv.keys.feed(vellum::keymap::Press { key: Key::Char('z'), ctrl: false }, 1.0);
        assert!(!lv.try_action(Key::Char('c'), false, 1.0));
        lv.keys.reset();
        lv.keys.feed(vellum::keymap::Press { key: Key::Char('3'), ctrl: false }, 1.0);
        assert!(lv.try_action(Key::Char('c'), false, 1.0) && lv.keys.pending().is_empty());
        assert!(!lv.try_action(Key::Char('d'), true, 1.0), "ctrl-d scrolls");
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// A pane follows the pin when there is one: it moves only when the pin does, and a pin
    /// made while it runs takes it over. With no pin it follows its own executable.
    #[test]
    fn a_pane_follows_the_pin_and_only_the_pin() {
        let (a, b) = (Some(std::path::PathBuf::from("/h/bin/margin-a")), Some(std::path::PathBuf::from("/h/bin/margin-b")));
        assert_eq!(follow(&None, &None), Follow::Own);
        assert_eq!(follow(&a, &a), Follow::Stay);
        assert_eq!(follow(&a, &b), Follow::Pin);
        assert_eq!(follow(&None, &a), Follow::Pin, "pinned while the pane ran");
        assert_eq!(follow(&a, &None), Follow::Own, "the pin was removed: as without one");
    }

    /// The sent mark goes when the row's content changes: whoever handled it wrote the row.
    #[test]
    fn the_sent_mark_clears_when_the_row_changes() {
        let (st, mut pn) = board();
        let lv = pn.lv();
        lv.scene.focus = Some("job-1".into());
        assert!(lv.action_key('e', 1.0));
        assert!(lv.scene.sent.contains_key("job-1"));
        // another row changing is not this row changing
        let w = crate::store::Writer::Named { by: "handler:ci".into(), owns: "job".into() };
        st.handler_commit("ci", &[vec![Op::Set { id: "job-2".into(), field: "detail".into(), value: json!("x") }]], &w, &[], None);
        lv.reload(2.0);
        assert!(lv.sent_notes(epoch_now()) && lv.scene.sent.contains_key("job-1"));
        st.handler_commit("ci", &[vec![Op::Set { id: "job-1".into(), field: "detail".into(), value: json!("retrying") }]], &w, &[], None);
        lv.reload(3.0);
        assert!(!lv.sent_notes(epoch_now()) && lv.scene.sent.is_empty());
        assert!(!frame(lv, 100).0.contains("→ sent"));
        // a row that is removed takes its note with it
        assert!(lv.action_key('e', 1.0));
        st.handler_commit("ci", &[vec![Op::Rm { id: "job-1".into() }]], &w, &[], None);
        lv.reload(4.0);
        assert!(!lv.sent_notes(epoch_now()));
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// A click on a bordered section's top border folds it to its two rows and takes the focus;
    /// a click on either row of the folded loop opens it again; an open box's bottom border
    /// does nothing.
    #[test]
    fn a_click_on_a_bordered_sections_border_folds_and_unfolds_it() {
        let st = crate::store::tests::temp_store();
        let doc: crate::doc::Doc = serde_json::from_value(json!({"id": "pr", "title": "Review", "blocks": [
            {"type": "section", "id": "f1", "title": "Retry storm", "border": true, "children": [{"type": "text", "id": "f1a", "text": "The loop has no backoff."}]},
            {"type": "text", "id": "after", "text": "after"}]}))
        .unwrap();
        st.put(doc, None).unwrap();
        let mut pn = Pane::open(&st, "pr", &[], &Config::default(), "tty", false, true).unwrap();
        pn.reload(0.0);
        let lv = pn.lv();
        let row = |lv: &Live, id: &str| (lv.scene.view_top as i32 + lv.scene.item_pos[id].0) as u16;
        // a frame well after the last click, so a fold has finished easing
        let at = |lv: &mut Live, now: f64| {
            let inp = Input {
                doc: &lv.doc,
                state: &lv.state,
                view: &lv.view,
                delivered: 0,
                unread: 0,
                now,
                wall: epoch_now(),
                cfg: &lv.cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: true,
                mouse: true,
                project: "proj",
                w: 60,
                h: 30,
                activity: &[],
            };
            let g = lv.scene.frame(&inp).grid;
            (g.to_text(), g)
        };
        let (text, g) = at(lv, 10.0);
        assert!(text.contains("no backoff"), "{text}");
        lv.click(&g, 20, row(lv, "~end-f1"), 10.0);
        assert!(!lv.view.folds.contains_key("f1"), "an open box's bottom border is not a button");
        lv.click(&g, 20, row(lv, "f1"), 11.0);
        assert_eq!((lv.view.folds.get("f1"), lv.scene.focus.as_deref()), (Some(&true), Some("f1")));
        at(lv, 11.0);
        let (text, g) = at(lv, 20.0);
        assert!(!text.contains("no backoff"), "{text}");
        assert_eq!(lv.scene.item_pos["~end-f1"].1, 0, "folded: one row, no bottom border\n{text}");
        lv.click(&g, 20, row(lv, "f1"), 20.0);
        assert_eq!(lv.view.folds.get("f1"), Some(&false), "a click on the folded rule opens it");
        at(lv, 20.0);
        let (text, g) = at(lv, 30.0);
        assert!(text.contains("no backoff"), "{text}");
        lv.click(&g, 5, row(lv, "f1"), 30.0);
        assert_eq!(lv.view.folds.get("f1"), Some(&true), "the mark's cell is on the top border");
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// The hint row leads with the focused block's actions, the detail panel lists them, and a
    /// click on either fires the action; a block with a target says `⏎ open`.
    #[test]
    fn actions_show_in_the_hint_row_and_the_detail_panel_and_take_clicks() {
        let (st, mut pn) = board();
        let lv = pn.lv();
        lv.scene.focus = Some("job-1".into());
        let (text, g) = frame(lv, 100);
        let help = text.lines().find(|l| l.contains("? more")).expect("the hint row");
        assert!(help.trim_start().starts_with("e retry the job • u refresh all • ⏎ open"), "{help}");
        assert!(help.contains("⏎ open"), "{help}");
        let (x, y, _, tok) = lv.scene.hits.iter().find(|h| h.3 == "mg:act/job-1/retry").cloned().expect("the hint is a button");
        assert_eq!(tok, "mg:act/job-1/retry");
        lv.click(&g, x + 1, y, 5.0);
        assert_eq!(
            st.events().into_iter().filter(|e| e.kind == "ci.retry").map(|e| (e.id, e.via)).collect::<Vec<_>>(),
            [("job-1".to_string(), "mouse".to_string())]
        );
        // another row: its own action too
        lv.scene.focus = Some("job-2".into());
        let text = frame(lv, 100).0;
        assert!(text.lines().any(|l| l.trim_start().starts_with("X cancel • e retry the job • u refresh all")), "{text}");
        // the detail panel lists them under the fields, each a button
        lv.view.detail = true;
        lv.scene.focus = Some("job-1".into());
        let (text, g) = frame(lv, 120);
        assert!(
            text.contains("⏎ open the target")
                && text.lines().any(|l| l.trim_end().ends_with("e retry the job"))
                && text.lines().any(|l| l.trim_end().ends_with("u refresh all")),
            "{text}"
        );
        let (x, y) = lv
            .scene
            .hits
            .iter()
            .filter(|h| h.3 == "mg:act/job-1/refresh")
            .map(|h| (h.0, h.1))
            .max_by_key(|h| h.0)
            .expect("the panel line is a button");
        lv.click(&g, x, y, 6.0);
        assert!(st.events().iter().any(|e| e.kind == "ci.refresh" && e.id == "job-1" && e.via == "mouse"));
        // a click on the line that opens the target is the open action, not an opener
        let (x, y) = lv.scene.hits.iter().find(|h| h.3 == "mg:open/job-1").map(|h| (h.0, h.1)).unwrap();
        let on_row = !lv.scene.in_detail(x, y);
        lv.click(&g, x, y, 7.0);
        if on_row {
            // the row itself: a click selects, and so does a second (a double click copies:
            // copy_tests); its open mark opens
            assert!(!st.events().iter().any(|e| e.kind == "ci.open"), "one click only selects");
            lv.click(&g, x, y, 7.2);
            assert!(!st.events().iter().any(|e| e.kind == "ci.open"), "nor does a second click open");
            let (x, y) = lv.scene.hits.iter().find(|h| h.3 == "mg:openmark/job-1").map(|h| (h.0, h.1)).expect("the row's open mark");
            lv.click(&g, x + 1, y, 9.0);
        }
        assert!(st.events().iter().any(|e| e.kind == "ci.open" && e.id == "job-1" && e.via == "mouse"));
        std::fs::remove_dir_all(&st.home).ok();
    }

    fn details(st: &Store) -> Vec<String> {
        st.events().into_iter().filter(|e| e.kind == "ci.detail").map(|e| e.id).collect()
    }

    /// The detail panel asks about the block where the focus rests: a quick run of `j` appends
    /// one `<board>.detail`, for the last block, carrying the snapshot an action carries. A
    /// block already asked about is not asked again until the panel was closed.
    #[test]
    fn a_quick_run_of_j_asks_about_the_block_where_the_focus_rests() {
        let (st, mut pn) = board();
        let lv = pn.lv();
        frame(lv, 100);
        lv.scene.focus = Some("job".into());
        assert_eq!(lv.detail_step(1.0, 1.0), None, "the panel is closed: nothing is asked");
        lv.view.detail = true;
        assert_eq!(lv.detail_step(1.0, 1.0), Some(1.0 + DETAIL_SETTLE));
        // j, j, 100 ms apart: each press starts the wait again
        lv.scene.move_focus(1);
        assert_eq!(lv.scene.focus.as_deref(), Some("job-1"));
        assert_eq!(lv.detail_step(1.1, 1.1), Some(1.1 + DETAIL_SETTLE));
        lv.scene.move_focus(1);
        assert_eq!(lv.scene.focus.as_deref(), Some("job-2"));
        assert_eq!(lv.detail_step(1.2, 1.2), Some(1.2 + DETAIL_SETTLE));
        assert_eq!(lv.detail_step(1.35, 1.35), Some(1.2 + DETAIL_SETTLE));
        assert!(details(&st).is_empty(), "nothing while the focus moves");
        assert_eq!(lv.detail_step(1.25 + DETAIL_SETTLE, 1.5), None);
        assert_eq!(lv.detail_step(5.0, 5.0), None);
        assert_eq!(details(&st), ["job-2"], "one event, for the block where the focus rests");
        let e = st.events().into_iter().find(|e| e.kind == "ci.detail").unwrap();
        assert_eq!((e.artifact.as_str(), e.by.as_str(), e.via.as_str(), &e.value), ("ci", "you", "pane", &json!({"cells": {"name": "test"}})));
        assert!(!crate::store::is_decision(&e) && !crate::store::is_action(&e));
        // back to a block: asked about once it rests there
        lv.scene.move_focus(-1);
        lv.detail_step(6.0, 6.0);
        lv.detail_step(6.05 + DETAIL_SETTLE, 6.3);
        assert_eq!(details(&st), ["job-2", "job-1"]);
        assert_eq!(
            st.events().into_iter().find(|e| e.id == "job-1").unwrap().value,
            json!({"cells": {"name": "build"}, "target": "https://example.com/job/1", "detail": "exit 2"})
        );
        // closed and opened again on the same block: asked again
        lv.view.detail = false;
        lv.detail_step(7.0, 7.0);
        lv.view.detail = true;
        lv.detail_step(8.0, 8.0);
        lv.detail_step(8.05 + DETAIL_SETTLE, 8.3);
        assert_eq!(details(&st), ["job-2", "job-1", "job-1"]);
        // nothing registered for the name: the panel says nothing extra, and no daemon is wanted
        lv.asked_note(9.0);
        assert!(lv.asked.is_none() && !frame(lv, 120).0.contains(crate::detail::ASKED));
        assert!(!st.wants_daemon("ci.detail") && !st.wants_daemon("ci.shown"));
        assert!(crate::claude::hook::unread(&st, "sess").is_empty() && crate::claude::hook::actions_for_session(&st, "ci", 0).is_empty());
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// A handler registered for `<board>.detail` is given the event and one registered for an
    /// action is not; while the first exists the panel says "asked for more", then "no answer
    /// yet", and nothing once the block changed.
    #[test]
    fn a_handler_for_detail_gets_it_and_the_panel_says_it_asked() {
        let (st, mut pn) = board();
        handler(&st, "more", "ci.detail");
        handler(&st, "approve", "ci.approve");
        handler(&st, "all", "*");
        let reg = crate::handler::Registry::load(&st.dir());
        let lv = pn.lv();
        frame(lv, 120);
        lv.view.detail = true;
        lv.scene.focus = Some("job-1".into());
        let wall = epoch_now();
        lv.detail_step(1.0, wall);
        lv.detail_step(1.05 + DETAIL_SETTLE, wall);
        let waiting = |name: &str| crate::handler::pending(&st, reg.get(name).unwrap()).into_iter().map(|e| (e.kind, e.id)).collect::<Vec<_>>();
        assert_eq!(waiting("more"), [("ci.detail".to_string(), "job-1".to_string())]);
        assert!(waiting("approve").is_empty() && waiting("all").is_empty(), "a view event goes only to a handler that names it");
        assert!(st.wants_daemon("ci.detail") && !st.wants_daemon("ci.shown") && !st.wants_daemon("seen") && st.wants_daemon("ci.retry"));
        // the panel: one quiet line under the block's content, above the hint that opens it
        assert_eq!(lv.asked_note(wall + 1.0), Some(wall + ASKED_SECS));
        let text = frame(lv, 120).0;
        let at = |t: &str, what: &str| t.lines().position(|l| l.contains(what));
        assert!(at(&text, "exit 2") < at(&text, "asked for more") && at(&text, "asked for more") < at(&text, "open the target"), "{text}");
        // another block in the panel: the line is the block's, not the panel's
        lv.scene.focus = Some("note".into());
        lv.asked_note(wall + 2.0);
        assert!(!frame(lv, 120).0.contains("asked for more"));
        lv.scene.focus = Some("job-1".into());
        assert_eq!(lv.asked_note(wall + ASKED_SECS + 1.0), None);
        let text = frame(lv, 120).0;
        assert!(text.contains("no answer yet") && !text.contains("asked for more"), "{text}");
        // the answer: whoever handled it wrote the block
        let w = crate::store::Writer::Named { by: "handler:ci".into(), owns: "job".into() };
        st.handler_commit(
            "ci",
            &[vec![Op::Set { id: "job-1".into(), field: "detail".into(), value: json!("exit 2: the linker ran out of memory") }]],
            &w,
            &[],
            None,
        );
        lv.reload(3.0);
        lv.asked_note(wall + ASKED_SECS + 2.0);
        let text = frame(lv, 120).0;
        assert!(
            lv.asked.is_none() && text.contains("ran out of memory") && !text.contains("no answer yet") && !text.contains("asked for more"),
            "{text}"
        );
        // a paused handler will not be run: nothing is said
        crate::handler::edit_registry(&st, |r| r.set_paused("more", true)).unwrap();
        lv.scene.focus = Some("job-2".into());
        lv.detail_step(4.0, wall);
        lv.detail_step(4.05 + DETAIL_SETTLE, wall);
        assert!(lv.asked.is_none() && !st.wants_daemon("ci.detail"));
        crate::detail::set_note(None);
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// A board no Claude session keeps says nothing about Claude, whatever another session in
    /// the project is doing; one that is linked does.
    #[test]
    fn claude_is_named_only_on_a_board_a_session_keeps() {
        crate::claude::install();
        let (st, mut pn) = board();
        st.set_activity(&crate::store::Activity {
            session: "elsewhere".into(),
            state: "running".into(),
            text: "Build the thing".into(),
            since: crate::util::now_rfc3339(),
            ..Default::default()
        });
        let lv = pn.lv();
        lv.reload(0.5);
        lv.scene.help_open = true;
        let text = frame(lv, 140).0;
        assert!(
            !text.contains("Claude") && !text.contains("Build the thing") && lv.activity.is_empty(),
            "no session is linked:
{text}"
        );
        crate::claude::link::set(&st, "sess-1", "ci", "explicit");
        lv.reload(1.0);
        let text = frame(lv, 200).0;
        assert!(text.contains("stop Claude"), "{text}");
        std::fs::remove_dir_all(&st.home).ok();
    }
}

#[cfg(test)]
mod sel_tests {
    use super::*;
    #[test]
    fn selection_reads_in_order_without_borders() {
        let mut g = Grid::new(12, 3);
        // column 0 is the gutter (change bars): text starts at 1, the last column is margin
        g.put(0, 0, ".ab cd      ", vellum::style::Style::default());
        g.put(0, 1, ".ef         ", vellum::style::Style::default());
        let rows = sel_rows((3, 1), (2, 0), 1, 10);
        assert_eq!(rows, vec![(0, 2, 10), (1, 1, 3)]);
        assert_eq!(sel_text(&g, &rows), "b cd\nef");
    }
}

#[test]
fn quotes_lose_padding_and_ellipses() {
    assert_eq!(clean_quote("  Reviews, triage and the not-doing list (archive)        …"), "Reviews, triage and the not-doing list (archive)");
    assert_eq!(clean_quote("first line\n   second"), "first line second");
}

/// Image blocks on a terminal that speaks kitty graphics, through the whole pane: the board's
/// images go out as kitty commands after the frame's cells, and the terminal model below keeps
/// which image ids hold a placement.
#[cfg(test)]
mod image_tests {
    use super::*;
    use std::collections::BTreeSet;
    use vellum::run::Loop;
    use vellum::term::{Polled, Size};

    /// The kitty ids that hold a placement after `out`, from `before`: a transmit-and-place
    /// (`a=T`, which also replaces whatever the id held, its placements included) or a place
    /// (`a=p`) leaves its id placed, a delete (`a=d`) takes it down; the ids returned beside them
    /// are the images deleted (`d=I`), not a placement taken off to be placed again (`d=i`). A chunk that continues a
    /// transmission carries no `a=` and changes nothing.
    fn placed_after(before: &BTreeSet<u32>, out: &str) -> (BTreeSet<u32>, Vec<u32>) {
        let (mut placed, mut deleted) = (before.clone(), vec![]);
        for cmd in out.split("\x1b_G").skip(1) {
            let keys = cmd.split([';', '\x1b']).next().unwrap_or("");
            let key = |k: &str| keys.split(',').find_map(|kv| kv.strip_prefix(k).and_then(|v| v.strip_prefix('=')));
            let Some(id) = key("i").and_then(|v| v.parse::<u32>().ok()) else { continue };
            match key("a") {
                Some("T") | Some("p") => {
                    placed.insert(id);
                }
                Some("d") => {
                    placed.remove(&id);
                    // `d=I` frees the image; `d=i` takes off its placement before a move
                    if key("d") == Some("I") {
                        deleted.push(id);
                    }
                }
                _ => {}
            }
        }
        (placed, deleted)
    }

    /// Two image blocks that show the same PNG are two pictures on the terminal, each under an
    /// id of its own: folding one block's section takes down that one's picture and leaves the
    /// other placed. Ran on 2026-12-17, before the image block went through the run loop's
    /// picture layer: both were sent under the content hash's id, so the second transmission
    /// replaced the first and only one image ever showed (a shot, bare and under Zellij).
    #[test]
    fn two_blocks_with_the_same_image_are_two_pictures() {
        let st = crate::store::tests::temp_store();
        let png = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/demo/graph.png");
        let doc: crate::doc::Doc = serde_json::from_value(json!({"id": "two", "title": "two", "blocks": [
            {"type": "section", "id": "a", "title": "First", "children": [{"type": "image", "id": "g1", "path": png, "alt": "first", "rows": 4}]},
            {"type": "section", "id": "b", "title": "Second", "children": [{"type": "image", "id": "g2", "path": png, "alt": "second", "rows": 4}]}]}))
        .unwrap();
        st.put(doc, None).unwrap();
        let cfg = Config { motion: "off".into(), ..Config::default() };
        let pn = Pane::open(&st, "two", &[], &cfg, "tty", false, true).unwrap();
        let told = Reported { graphics: true, cell: (10, 20) };
        let mut app = PaneApp::start(pn, cfg, Box::new(crate::host::PlainHost), Reload::from_now(&st.home), None, told, 70);
        let mut lp = Loop::new(Parser::new(), Size { cols: 70, rows: 30, px_w: 700, px_h: 600 });
        // a few frames, a second apart: whatever waits for the pictures to hold still is over
        let mut out = String::new();
        for t in [1.0, 2.0, 3.0] {
            assert!(lp.frame(&mut app, t).is_none());
            out += &lp.take_output();
        }
        let (shown, _) = placed_after(&BTreeSet::new(), &out);
        assert_eq!(shown.len(), 2, "both images placed, each under an id of its own: {shown:?}");
        // the first section has the focus: fold it
        lp.woke(&mut app, Polled { input: b"za".to_vec(), resized: None, ready: vec![] }, 4.0);
        let mut out = String::new();
        for t in [4.0, 5.0, 6.0] {
            assert!(lp.frame(&mut app, t).is_none());
            out += &lp.take_output();
        }
        let text = lp.screen().shown().unwrap().to_text();
        assert!(!text.contains("first") && text.contains("second"), "the first section folded:\n{text}");
        let (left, deleted) = placed_after(&shown, &out);
        assert_eq!(left.len(), 1, "the second image is still placed: {left:?}, after deleting {deleted:?}");
        assert!(
            left.is_subset(&shown) && deleted.len() == 1,
            "one picture taken down, the other kept under its id: deleted {deleted:?}, placed {left:?} of {shown:?}"
        );
        std::fs::remove_dir_all(&st.home).ok();
    }
}

/// Typed answers through the whole pane: bytes as a terminal sends them go in through vellum's
/// `Loop` (the run loop without the terminal), the parser turns them into events, `PaneApp`
/// routes them, and the store shows what was sent.
#[cfg(test)]
mod typing_tests {
    use super::*;
    use vellum::run::Loop;
    use vellum::term::{Polled, Size};

    struct Stage {
        st: Store,
        app: PaneApp,
        lp: Loop,
        t: f64,
    }

    fn stage() -> Stage {
        let st = crate::store::tests::temp_store();
        let doc: crate::doc::Doc = serde_json::from_value(json!({"id": "ask", "title": "ask", "blocks": [
            {"type": "question", "id": "name", "text": "What should it be called?", "placeholder": "a short name"},
            {"type": "question", "id": "notes", "text": "Anything else?", "lines": 3},
            {"type": "todo", "id": "t1", "text": "ship it"},
            {"type": "question", "id": "pick", "text": "Which?", "options": ["red", "blue"]}]}))
        .unwrap();
        st.put(doc, None).unwrap();
        let cfg = Config { motion: "off".into(), ..Config::default() };
        let pn = Pane::open(&st, "ask", &[], &cfg, "tty", false, true).unwrap();
        let app = PaneApp::start(pn, cfg, Box::new(crate::host::PlainHost), Reload::from_now(&st.home), None, Reported::default(), 70);
        let mut s = Stage { st, app, lp: Loop::new(Parser::new(), Size { cols: 70, rows: 30, px_w: 0, px_h: 0 }), t: 1.0 };
        assert!(s.lp.frame(&mut s.app, s.t).is_none());
        s
    }

    impl Stage {
        /// The terminal sends `bytes`; the pane takes them and draws. False: the pane left.
        fn send(&mut self, bytes: &str) -> bool {
            self.t += 0.5;
            self.lp.woke(&mut self.app, Polled { input: bytes.as_bytes().to_vec(), resized: None, ready: vec![] }, self.t);
            self.lp.frame(&mut self.app, self.t).is_none()
        }
        fn screen(&self) -> String {
            crate::components::plain_text(&self.lp.screen().shown().unwrap().to_text())
        }
        /// His decisions so far: (id, kind, value).
        fn decided(&self) -> Vec<(String, String, serde_json::Value)> {
            self.st.events().into_iter().filter(crate::store::is_decision).map(|e| (e.id, e.kind, e.value)).collect()
        }
        fn typing(&mut self) -> Option<String> {
            self.app.pn.lv().scene.entry.typing().map(String::from)
        }
    }

    /// Kitty's Esc (the pane asks for disambiguated keys): a lone 0x1b would wait out the
    /// parser's quiet period first.
    const ESC: &str = "\x1b[27u";

    #[test]
    fn enter_opens_the_field_every_key_is_text_there_and_enter_sends_it() {
        let mut s = stage();
        assert_eq!(s.app.pn.lv().scene.focus.as_deref(), Some("name"));
        assert!(s.screen().contains("a short name"), "{}", s.screen());
        assert!(s.send("\r"));
        assert_eq!(s.typing().as_deref(), Some("name"));
        // letters that are the pane's keys elsewhere (q quits, j and G move, x strikes, digits
        // pick, space activates, ? opens the help), CJK and an emoji: all text here
        assert!(s.send("q jG x1 ? 日本語 👍"), "q typed into a field quit the pane");
        assert_eq!(s.app.pn.lv().scene.focus.as_deref(), Some("name"), "j moved the focus");
        assert!(s.screen().contains("q jG x1 ? 日本語 👍"), "{}", s.screen());
        assert_eq!(s.decided(), vec![], "nothing is sent, ticked or picked while he types");
        // the help row is the field's
        assert!(s.screen().contains("send") && s.screen().contains("leave, keep the draft"), "{}", s.screen());
        assert!(s.send("\r"));
        assert_eq!(s.decided(), vec![("name".into(), "answer".into(), json!("q jG x1 ? 日本語 👍"))]);
        assert_eq!(s.typing(), None);
        // (what is said of it is the consumer's, when a test beside this one installed it)
        assert!(["kept here:", "gets it"].iter().any(|w| s.screen().contains(w)), "{}", s.screen());
        // the pane's keys are its own again: j moves on
        assert!(s.send("j"));
        assert_eq!(s.app.pn.lv().scene.focus.as_deref(), Some("notes"));
    }

    #[test]
    fn esc_leaves_with_the_draft_kept_and_the_pane_has_its_keys_back() {
        let mut s = stage();
        s.send("\rhalf an answer");
        assert!(s.send(ESC));
        assert_eq!(s.typing(), None);
        assert!(s.screen().contains("half an answer") && s.screen().contains("not sent yet"), "{}", s.screen());
        assert_eq!(s.decided(), vec![]);
        // back in: the draft goes on; control keys edit (C-w takes the last word, C-a home)
        s.send("j");
        s.send("k");
        s.send("\r, done\x17\x17finished\x01so: ");
        assert!(s.send("\r"));
        assert_eq!(s.decided(), vec![("name".into(), "answer".into(), json!("so: half an finished"))]);
    }

    #[test]
    fn several_lines_take_enter_and_a_bracketed_paste_and_alt_enter_sends() {
        // alt-enter as a legacy terminal sends it (ESC CR) and as kitty does (CSI 13;3u)
        for alt_enter in ["\x1b\r", "\x1b[13;3u"] {
            let mut s = stage();
            s.send("j");
            s.send("\rfirst");
            // enter starts a line, and so does everything a terminal may send for a modified
            // enter that is not alt's: ctrl-enter and shift-enter as kitty encodes them
            // (CSI 13;5u, CSI 13;2u), and LF, which is C-j without the kitty flag
            s.send("\rsecond");
            s.send("\x1b[13;5u3");
            s.send("\x1b[13;2u4");
            s.send("\n5 ");
            // a paste is text whatever it holds: its escape sequence and its q do nothing else
            assert!(s.send("\x1b[200~pasted q\x1b[A\x1b[201~"));
            assert_eq!(s.typing().as_deref(), Some("notes"));
            assert_eq!(s.decided(), vec![], "nothing but alt-enter sends");
            assert!(s.send(alt_enter));
            assert_eq!(s.decided(), vec![("notes".into(), "answer".into(), json!("first\nsecond\n3\n4\n5 pasted q[A"))]);
        }
    }

    #[test]
    fn a_pick_and_a_todo_keep_their_single_keys() {
        let mut s = stage();
        s.send("jj ");
        s.send("j2");
        let d = s.decided();
        assert_eq!(d.iter().map(|(id, k, _)| (id.as_str(), k.as_str())).collect::<Vec<_>>(), vec![("t1", "tick"), ("pick", "pick")], "{d:?}");
        assert_eq!(s.typing(), None, "enter on a pick opens no field");
        s.send("\r");
        assert_eq!(s.typing(), None);
    }

    #[test]
    fn a_click_on_the_field_starts_typing_and_a_click_elsewhere_lets_go() {
        let mut s = stage();
        s.app.pn.lv().mouse = true;
        s.send("");
        let screen = s.screen();
        let row = screen.lines().position(|l| l.contains("a short name")).unwrap();
        let col = screen.lines().nth(row).unwrap().chars().position(|c| c == 'a').unwrap();
        // SGR mouse: press and release of the left button (1-based cells)
        s.send(&format!("\x1b[<0;{};{}M\x1b[<0;{};{}m", col + 2, row + 1, col + 2, row + 1));
        assert_eq!(s.typing().as_deref(), Some("name"));
        s.send("typed");
        let row = s.screen().lines().position(|l| l.contains("ship it")).unwrap();
        s.send(&format!("\x1b[<0;12;{}M\x1b[<0;12;{}m", row + 1, row + 1));
        assert_eq!(s.typing(), None, "the focus left the card");
        assert!(s.screen().contains("typed") && s.screen().contains("not sent yet"), "{}", s.screen());
    }
}

/// Selecting and copying in the pane, through the whole loop: SGR mouse bytes go in, the frame
/// on screen and the bytes for the terminal come out. The clipboard is the OSC 52 in those bytes.
#[cfg(test)]
mod copy_tests {
    use super::*;
    use vellum::run::Loop;
    use vellum::term::{Polled, Size};

    struct Stage {
        st: Store,
        app: PaneApp,
        lp: Loop,
        t: f64,
        /// Every byte sent to the terminal since the last `copies`.
        out: String,
    }

    fn stage() -> Stage {
        stage_with(json!({"id": "b", "title": "b", "blocks": [
            {"type": "text", "id": "p", "text": "See src/run.rs:42, then run `cargo test -p vellum` twice."},
            {"type": "todo", "id": "t1", "text": "ship it"},
            {"type": "section", "id": "sec", "title": "Jobs", "children": [
                {"type": "table", "id": "job", "columns": [{"key": "name", "title": "Job"}, {"key": "note", "title": "Note"}], "children": [
                    {"type": "tr", "id": "job-1", "target": "https://example.com/job/1", "cells": {"name": "build", "note": "exit code 2"}},
                    {"type": "tr", "id": "job-2", "cells": {"name": "test", "note": "all 40 green"}}]}]}]}))
    }

    fn stage_with(doc: serde_json::Value) -> Stage {
        let st = crate::store::tests::temp_store();
        let doc: crate::doc::Doc = serde_json::from_value(doc).unwrap();
        st.put(doc, None).unwrap();
        let cfg = Config { motion: "off".into(), clipboard: "osc52".into(), ..Config::default() };
        let pn = Pane::open(&st, "b", &[], &cfg, "tty", true, true).unwrap();
        let app = PaneApp::start(pn, cfg, Box::new(crate::host::PlainHost), Reload::from_now(&st.home), None, Reported::default(), 70);
        let mut s = Stage { st, app, lp: Loop::new(Parser::new(), Size { cols: 70, rows: 30, px_w: 0, px_h: 0 }), t: 1.0, out: String::new() };
        assert!(s.lp.frame(&mut s.app, s.t).is_none());
        s
    }

    impl Stage {
        /// The terminal sends `bytes` `dt` seconds after the last; the pane takes them and draws.
        fn send(&mut self, bytes: &str, dt: f64) {
            self.t += dt;
            self.lp.woke(&mut self.app, Polled { input: bytes.as_bytes().to_vec(), resized: None, ready: vec![] }, self.t);
            assert!(self.lp.frame(&mut self.app, self.t).is_none());
            self.out += &self.lp.take_output();
        }
        fn grid(&self) -> &Grid {
            self.lp.screen().shown().unwrap()
        }
        /// The cell where `needle` starts on screen (the fixture has no wide glyph before any).
        fn find(&self, needle: &str) -> (u16, u16) {
            let text = self.grid().to_text();
            let (y, line) =
                text.lines().enumerate().find(|(_, l)| l.contains(needle)).unwrap_or_else(|| panic!("{needle:?} is not on screen:\n{text}"));
            (line[..line.find(needle).unwrap()].chars().count() as u16, y as u16)
        }
        fn press(&mut self, (x, y): (u16, u16), dt: f64) {
            self.send(&format!("\x1b[<0;{};{}M", x + 1, y + 1), dt);
        }
        fn release(&mut self, (x, y): (u16, u16)) {
            self.send(&format!("\x1b[<0;{};{}m", x + 1, y + 1), 0.02);
        }
        /// A click, `dt` after whatever came before.
        fn click(&mut self, at: (u16, u16), dt: f64) {
            self.press(at, dt);
            self.release(at);
        }
        fn dclick(&mut self, at: (u16, u16)) {
            self.click(at, 1.0);
            self.click(at, 0.15);
        }
        /// The texts copied since the last call: one for each OSC 52 sent.
        fn copies(&mut self) -> Vec<String> {
            let out = std::mem::take(&mut self.out);
            out.split("\x1b]52;c;").skip(1).map(|s| String::from_utf8(unbase64(s.split('\x1b').next().unwrap())).unwrap()).collect()
        }
        /// The text on the selection's ground, row by row.
        fn lit(&self) -> String {
            let g = self.grid();
            let mut buf = [0u8; 4];
            let row = |y: u16| {
                (0..g.w)
                    .filter_map(|x| g.get(x, y).filter(|c| c.style.bg == Some(vellum::color::EVERFOREST.bg_visual) && c.width > 0))
                    .map(|c| c.sym.as_str(&mut buf).to_string())
                    .collect::<String>()
            };
            (0..g.h).map(row).filter(|r| !r.is_empty()).collect::<Vec<_>>().join("\n")
        }
        fn events(&self, kind: &str) -> Vec<String> {
            self.st.events().into_iter().filter(|e| e.kind == kind).map(|e| e.id).collect()
        }
    }

    fn unbase64(s: &str) -> Vec<u8> {
        const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = Vec::new();
        for quad in s.as_bytes().chunks(4) {
            let pad = quad.iter().filter(|b| **b == b'=').count();
            let n = quad[..4 - pad].iter().fold(0u32, |n, b| n << 6 | ABC.iter().position(|a| a == b).unwrap() as u32) << (6 * pad as u32);
            out.extend_from_slice(&n.to_be_bytes()[1..4 - pad]);
        }
        out
    }

    #[test]
    fn a_drag_highlights_and_copies_once_when_the_button_comes_up() {
        let mut s = stage();
        let (x, y) = s.find("See src");
        s.press((x, y), 1.0);
        s.send(&format!("\x1b[<32;{};{}M", x + 17, y + 1), 0.1);
        assert_eq!(s.lit(), "See src/run.rs:42", "the range shows while the button is down");
        assert_eq!(s.copies(), [""; 0], "and nothing is copied yet");
        s.release((x + 16, y));
        assert_eq!(s.copies(), ["See src/run.rs:42"]);
        // the foot says so, and no row of the board does: the note never sits on data
        let text = s.grid().to_text();
        let said: Vec<usize> = text.lines().enumerate().filter(|(_, l)| l.contains(" copied")).map(|(i, _)| i).collect();
        assert_eq!(said, [text.lines().count() - 1], "the note is in the foot only:\n{text}");
        assert!(text.lines().last().unwrap().trim_end().ends_with(" copied"), "at the bar's right edge:\n{text}");
        assert_eq!(s.lit(), "See src/run.rs:42", "and the selection reads whole under no note");
        // later frames: the range stays, nothing is copied again, and the note goes
        s.send("", 5.0);
        assert_eq!((s.lit().as_str(), s.copies().len()), ("See src/run.rs:42", 0));
        assert!(!s.grid().to_text().contains(" copied"));
        // Esc lets go of it, and does nothing else
        s.send("\x1b[27u", 0.5);
        assert_eq!(s.lit(), "");
        // a click elsewhere does too
        s.press((x, y), 1.0);
        s.send(&format!("\x1b[<32;{};{}M", x + 3, y + 1), 0.1);
        s.release((x + 2, y));
        assert_eq!((s.lit().as_str(), s.copies()), ("See", vec!["See".to_string()]));
        let blank = (60, y);
        s.click(blank, 2.0);
        assert_eq!((s.lit().as_str(), s.copies().len()), ("", 0));
        std::fs::remove_dir_all(&s.st.home).ok();
    }

    #[test]
    fn a_double_click_copies_the_word_a_code_span_or_with_a_third_click_the_line() {
        let mut s = stage();
        let (x, y) = s.find("run.rs");
        s.click((x, y), 1.0);
        assert_eq!((s.lit().as_str(), s.copies().len()), ("", 0), "one click selects nothing");
        s.click((x, y), 0.15);
        assert_eq!((s.lit().as_str(), s.copies()), ("src/run.rs:42", vec!["src/run.rs:42".to_string()]), "the path with its line, without the comma");
        s.click((x, y), 0.15);
        let line = "See src/run.rs:42, then run cargo test -p vellum twice.";
        assert_eq!((s.lit().as_str(), s.copies()), (line, vec![line.to_string()]), "a third click takes the line");
        let code = s.find("test -p");
        s.dclick(code);
        assert_eq!(s.copies(), ["cargo test -p vellum"], "a code span is one unit");
        std::fs::remove_dir_all(&s.st.home).ok();
    }

    /// Two columns of plain lines, side by side at 70 cells (item grid 68, columns of 33).
    fn columns_stage() -> Stage {
        stage_with(json!({"id": "b", "title": "b", "blocks": [
            {"type": "columns", "id": "c", "min": 18, "children": [
                {"type": "text", "id": "l1", "text": "left one"},
                {"type": "text", "id": "r1", "text": "right one"},
                {"type": "text", "id": "l2", "text": "left two"},
                {"type": "text", "id": "r2", "text": "right two"}]}]}))
    }

    /// Rule 8: a drag that starts in a column stays in it, for the highlight and the copy, however
    /// far across the other column the pointer goes.
    #[test]
    fn a_drag_begun_in_a_column_copies_that_column_only() {
        let mut s = columns_stage();
        let (x, y) = s.find("left one");
        let (_, y2) = s.find("left two");
        let (rx, _) = s.find("right two");
        assert!(rx > x + 20, "side by side:\n{}", s.grid().to_text());
        s.press((x, y), 1.0);
        s.send(&format!("\x1b[<32;{};{}M", rx + 9, y2 + 1), 0.1);
        let lit = s.lit();
        assert!(lit.contains("left one") && lit.contains("left two") && !lit.contains("right"), "{lit:?}");
        s.release((rx + 8, y2));
        assert_eq!(s.copies(), ["left one\nleft two"]);
        // and from the right column, the right column's
        let (x, y) = s.find("right one");
        s.press((x, y), 1.0);
        s.send(&format!("\x1b[<32;{};{}M", 69, y2 + 1), 0.1);
        s.release((68, y2));
        assert_eq!(s.copies(), ["right one\nright two"]);
        std::fs::remove_dir_all(&s.st.home).ok();
    }

    /// Rule 8 with weights: in a `[1, 3]` block the narrow left column is the one a drag begun
    /// there stays in, and the wide right column's text never joins it.
    #[test]
    fn a_drag_in_a_weighted_column_copies_that_column_only() {
        let mut s = stage_with(json!({"id": "b", "title": "b", "blocks": [
            {"type": "columns", "id": "c", "min": 12, "weights": [1, 3], "children": [
                {"type": "text", "id": "l1", "text": "key one"},
                {"type": "text", "id": "r1", "text": "a value as wide as the right column"},
                {"type": "text", "id": "l2", "text": "key two"},
                {"type": "text", "id": "r2", "text": "another value"}]}]}));
        let (x, y) = s.find("key one");
        let (_, y2) = s.find("key two");
        let (rx, _) = s.find("another value");
        // pane 70, item grid 68: 16 | 2 | 50
        assert!(rx > x + 15 && rx < x + 22, "the left column is the narrow one:\n{}", s.grid().to_text());
        s.press((x, y), 1.0);
        s.send(&format!("\x1b[<32;{};{}M", rx + 9, y2 + 1), 0.1);
        let lit = s.lit();
        assert!(lit.contains("key one") && lit.contains("key two") && !lit.contains("value"), "{lit:?}");
        s.release((rx + 8, y2));
        assert_eq!(s.copies(), ["key one\nkey two"]);
        let (x, y) = s.find("a value");
        s.press((x, y), 1.0);
        s.send(&format!("\x1b[<32;{};{}M", 69, y2 + 1), 0.1);
        s.release((68, y2));
        assert_eq!(s.copies(), ["a value as wide as the right column\nanother value"]);
        std::fs::remove_dir_all(&s.st.home).ok();
    }

    /// A todo in the right column of a side-by-side `columns` block answers to the keyboard (the
    /// focus goes down the left cell, then to the right) and to a click on its circle, and
    /// nothing in the left column is decided by either.
    #[test]
    fn a_todo_in_the_right_column_ticks_by_key_and_by_click() {
        let mut s = stage_with(json!({"id": "b", "title": "b", "blocks": [
            {"type": "columns", "id": "c", "min": 18, "children": [
                {"type": "todo", "id": "l1", "text": "left one"},
                {"type": "todo", "id": "r1", "text": "right one"},
                {"type": "todo", "id": "l2", "text": "left two"},
                {"type": "todo", "id": "r2", "text": "right two"}]}]}));
        let decided = |s: &Stage| -> Vec<String> { s.st.events().into_iter().filter(crate::store::is_decision).map(|e| e.id).collect() };
        let (lx, ly) = s.find("left one");
        let (rx, ry) = s.find("right one");
        assert!(ly == ry && rx > lx + 20, "side by side:\n{}", s.grid().to_text());
        assert_eq!(s.app.pn.lv().scene.focus.as_deref(), Some("l1"));
        s.send("j", 0.5);
        assert_eq!(s.app.pn.lv().scene.focus.as_deref(), Some("r1"), "the next cell is the right one");
        s.send(" ", 0.5);
        assert_eq!(decided(&s), ["r1"], "space ticks the focused right todo");
        // a click on its circle, left of its short id (a todo shows one, dim)
        let (tx, ty) = s.find("right two");
        s.click((tx - 5, ty), 1.0);
        assert_eq!(decided(&s), ["r1", "r2"], "a click on its circle:\n{}", s.grid().to_text());
        std::fs::remove_dir_all(&s.st.home).ok();
    }

    /// Rule 8 holds wherever in a column the drag begins: on a card's bottom border, or on a
    /// blank row beside the taller cell. (Ran 2026-12-18: the column was the block under the
    /// pointer's, and a border or a blank row is no block's, so such a drag lit both columns and
    /// copied the right column's text.)
    #[test]
    fn a_drag_begun_on_a_border_or_a_blank_in_a_column_stays_in_it() {
        let mut s = stage_with(json!({"id": "b", "title": "b", "blocks": [
            {"type": "columns", "id": "c", "min": 18, "children": [
                {"type": "section", "id": "A", "title": "Alpha", "border": true, "children": [{"type": "text", "id": "l1", "text": "left one"}]},
                {"type": "section", "id": "R", "title": "Right", "children": [
                    {"type": "text", "id": "r1", "text": "right one"},
                    {"type": "text", "id": "r2", "text": "right two"},
                    {"type": "text", "id": "r3", "text": "right three"}]}]}]}));
        let (lx, ly) = s.find("left one");
        let (rx, r3) = s.find("right three");
        assert!(r3 > ly + 1 && rx > lx + 20, "side by side, the right cell taller:\n{}", s.grid().to_text());
        // from the left card's bottom border, then from the blank row under it
        for y in [ly + 1, r3] {
            s.press((lx, y), 1.0);
            s.send(&format!("\x1b[<32;{};{}M", rx + 12, r3 + 1), 0.1);
            let lit = s.lit();
            assert!(!lit.contains("right"), "row {y}: {lit:?}\n{}", s.grid().to_text());
            s.release((rx + 11, r3));
            assert!(s.copies().iter().all(|c| !c.contains("right")), "row {y}");
            s.send("\x1b[27u", 0.5);
        }
        std::fs::remove_dir_all(&s.st.home).ok();
    }

    /// Rule 8: a triple click takes the line within its column, not the screen row.
    #[test]
    fn a_triple_click_takes_the_line_within_the_column() {
        let mut s = columns_stage();
        let at = s.find("left one");
        s.click(at, 1.0);
        s.click(at, 0.15);
        s.click(at, 0.15);
        assert_eq!(s.copies().last().map(String::as_str), Some("left one"));
        let at = s.find("right one");
        s.click(at, 1.0);
        s.click(at, 0.15);
        s.click(at, 0.15);
        assert_eq!(s.copies().last().map(String::as_str), Some("right one"));
        std::fs::remove_dir_all(&s.st.home).ok();
    }

    #[test]
    fn a_double_click_in_a_table_copies_the_cell_and_the_open_mark_opens_the_row() {
        let mut s = stage();
        let cell = s.find("40 green");
        s.dclick(cell);
        assert_eq!((s.lit().as_str(), s.copies()), ("all 40 green", vec!["all 40 green".to_string()]));
        assert_eq!(s.app.pn.lv().scene.focus.as_deref(), Some("job-2"), "the first click still selected the row");
        // a row with a target is no different: a double click copies its cell and opens nothing
        let cell = s.find("exit code");
        s.dclick(cell);
        assert_eq!((s.events("b.open"), s.copies(), s.lit().as_str()), (vec![], vec!["exit code 2".to_string()], "exit code 2"));
        // its open mark opens it with one click, and the row takes the focus
        s.click((60, cell.1 + 1), 1.0);
        let (x, y, ..) = s.app.pn.lv().scene.hits.iter().find(|h| h.3 == "mg:openmark/job-1").cloned().expect("a row with a target has an open mark");
        assert_eq!(s.grid().to_text().lines().nth(y as usize).unwrap().trim_end().chars().last(), Some('›'));
        s.click((x + 1, y), 1.0);
        assert_eq!((s.events("b.open"), s.copies().len()), (vec!["job-1".to_string()], 0));
        assert_eq!(s.app.pn.lv().scene.focus.as_deref(), Some("job-1"));
        std::fs::remove_dir_all(&s.st.home).ok();
    }

    /// A click on a column's title sorts the table by it: ascending, descending on the next,
    /// the board's order on the third. `s` on a row steps the sort through the columns and `gs`
    /// turns it round. The sort is the pane's (its view), the selected row is the same row
    /// wherever the sort puts it, and nothing is written to the board.
    #[test]
    fn a_click_on_a_title_and_s_on_a_row_sort_the_table() {
        let mut s = stage();
        let rev = s.st.load("b").unwrap().rev;
        let order = |s: &Stage| {
            let t = s.grid().to_text();
            (t.find("exit code 2").unwrap() < t.find("all 40 green").unwrap(), t.lines().find(|l| l.contains("Note")).unwrap().trim().to_string())
        };
        assert_eq!(order(&s), (true, "Job   Note".to_string()));
        s.click(s.find("exit code"), 1.0);
        assert_eq!(s.app.pn.lv().scene.focus.as_deref(), Some("job-1"));
        let note = s.find("Note");
        s.click(note, 1.0);
        assert_eq!(order(&s), (false, "Job   Note ▲".to_string()), "all 40 green sorts before exit code 2");
        assert_eq!(s.app.pn.lv().view.sorts.get("job").map(String::as_str), Some("note"));
        assert_eq!(s.app.pn.lv().scene.focus.as_deref(), Some("job-1"), "the selected row is still job-1");
        s.click(note, 1.0);
        assert_eq!(order(&s), (true, "Job   Note ▼".to_string()));
        s.click(note, 1.0);
        assert_eq!(order(&s), (true, "Job   Note".to_string()));
        assert!(s.app.pn.lv().view.sorts.is_empty(), "back in the board's order: the view holds nothing");
        // the keys, from the selected row: s by the first column, s by the next, gs the other way
        s.send("s", 1.0);
        assert_eq!(order(&s), (true, "Job ▲ Note".to_string()));
        s.send("s", 1.0);
        assert_eq!(order(&s), (false, "Job   Note ▲".to_string()));
        s.send("gs", 1.0);
        assert_eq!(order(&s), (true, "Job   Note ▼".to_string()));
        s.send("s", 1.0);
        assert_eq!(order(&s), (true, "Job   Note".to_string()), "after the last column: the board's order");
        assert_eq!(
            (s.st.load("b").unwrap().rev, s.events("b.open").len(), s.copies().len()),
            (rev, 0, 0),
            "the board was not written, nothing opened or copied"
        );
        std::fs::remove_dir_all(&s.st.home).ok();
    }

    #[test]
    fn a_single_click_acts_and_copies_nothing() {
        let mut s = stage();
        let (x, y, ..) = s.app.pn.lv().scene.hits.iter().find(|h| h.3.starts_with("mg:todo/t1")).cloned().expect("the todo's box is a button");
        s.click((x, y), 1.0);
        assert_eq!(s.events("tick"), ["t1"]);
        let head = s.find("Jobs");
        s.click(head, 1.0);
        assert!(!s.grid().to_text().contains("all 40 green"), "the section folded");
        assert_eq!((s.copies().len(), s.lit().as_str()), (0, ""));
        // a double click on the header: the word is copied and the fold is as it was
        s.click(head, 1.0);
        assert!(s.grid().to_text().contains("all 40 green"));
        s.dclick(head);
        assert_eq!(s.copies(), ["Jobs"]);
        assert!(s.grid().to_text().contains("all 40 green"), "the second click took the fold back");
        std::fs::remove_dir_all(&s.st.home).ok();
    }

    #[test]
    fn the_selection_goes_when_what_is_under_it_changes() {
        let mut s = stage();
        let cell = s.find("40 green");
        s.dclick(cell);
        assert_eq!(s.lit(), "all 40 green");
        s.send("zM", 1.0);
        assert!(!s.grid().to_text().contains("all 40 green"), "every section folded");
        assert_eq!(s.lit(), "");
        s.send("zR", 1.0);
        assert_eq!(s.lit(), "", "and it does not come back with the text");
        std::fs::remove_dir_all(&s.st.home).ok();
    }
}

/// The pane at a handed clock (`--now`, `MARGIN_NOW`: `Config::now`): what it draws counts from
/// that time, not from the wall clock, so two panes on the same board show the same screen.
#[cfg(test)]
mod clock_tests {
    use super::*;
    use vellum::run::Loop;
    use vellum::term::Size;

    /// A pane's first screen of a board written at `t0` and drawn at `t0 + 125`.
    fn screen() -> String {
        let t0 = crate::util::parse_rfc3339("2026-12-01T10:00:00Z").unwrap();
        let mut st = crate::store::tests::temp_store();
        st.now = Some(t0);
        let doc: crate::doc::Doc = serde_json::from_value(json!({"id": "clock", "title": "Clock", "blocks": [
            {"type": "todo", "id": "s1", "text": "build the release"},
            {"type": "timer", "id": "t1", "label": "deploy window", "since": "2026-12-01T09:58:30Z"}]}))
        .unwrap();
        st.put(doc, None).unwrap();
        st.patch("clock", &[crate::doc::Op::Set { id: "s1".into(), field: "status".into(), value: json!("doing") }], None).unwrap();
        let cfg = Config { motion: "off".into(), now: Some(t0 + 125.0), ..Config::default() };
        let pn = Pane::open(&st, "clock", &[], &cfg, "tty", false, true).unwrap();
        let mut app = PaneApp::start(pn, cfg, Box::new(crate::host::PlainHost), Reload::from_now(&st.home), None, Reported::default(), 70);
        let mut lp = Loop::new(Parser::new(), Size { cols: 70, rows: 12, px_w: 0, px_h: 0 });
        assert!(lp.frame(&mut app, 1.0).is_none());
        let text = crate::components::plain_text(&lp.screen().shown().unwrap().to_text());
        let _ = std::fs::remove_dir_all(&st.home);
        text
    }

    #[test]
    fn the_pane_counts_ages_from_the_handed_clock() {
        let text = screen();
        assert!(text.lines().next().unwrap().contains("2m ago"), "the title's age:\n{text}");
        assert!(text.lines().any(|l| l.contains("build the release") && l.contains(" 2m")), "the step's time:\n{text}");
        assert!(text.contains("03:35"), "the timer:\n{text}");
        // a second pane, started later by the wall clock, shows the same screen
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert_eq!(text, screen());
    }
}

/// Staleness and expiry over time in a pane left open: the run loop with both clocks in the
/// test's hands. The loop's clock `t` and the board's wall clock (`Config::now`, `base + t`)
/// move together, as they do in a real pane, and the pane is woken only at the time it asked
/// for, as `run` wakes it when nothing else happens.
#[cfg(test)]
mod stale_live_tests {
    use super::*;
    use vellum::run::Loop;
    use vellum::term::{Polled, Size};

    const T0: &str = "2026-12-01T10:00:00Z";

    fn t0() -> f64 {
        crate::util::parse_rfc3339(T0).unwrap()
    }

    struct Stage {
        st: Store,
        app: PaneApp,
        lp: Loop,
        /// The wall clock at t = 0.
        base: f64,
        t: f64,
        /// The t of every frame drawn.
        frames: Vec<f64>,
    }

    /// `doc` (its id `live`) written at `written`, and a pane on it opened at `wall`.
    fn stage(doc: serde_json::Value, written: f64, wall: f64) -> Stage {
        let mut st = crate::store::tests::temp_store();
        st.now = Some(written);
        st.put(serde_json::from_value(doc).unwrap(), None).unwrap();
        let cfg = Config { motion: "off".into(), now: Some(wall), ..Config::default() };
        let pn = Pane::open(&st, "live", &[], &cfg, "tty", true, true).unwrap();
        let app = PaneApp::start(pn, cfg, Box::new(crate::host::PlainHost), Reload::from_now(&st.home), None, Reported::default(), 60);
        let lp = Loop::new(Parser::new(), Size { cols: 60, rows: 20, px_w: 0, px_h: 0 });
        let mut s = Stage { st, app, lp, base: wall - 1.0, t: 1.0, frames: vec![] };
        s.clock();
        assert!(s.lp.frame(&mut s.app, s.t).is_none());
        s.frames.push(s.t);
        s
    }

    impl Stage {
        /// Every clock to `self.t`: the pane's, its tabs', and the store's the test writes with.
        fn clock(&mut self) {
            let w = self.base + self.t;
            self.st.now = Some(w);
            self.app.cfg.now = Some(w);
            for l in &mut self.app.pn.tabs {
                l.cfg.now = Some(w);
                l.st.now = Some(w);
            }
        }
        /// When the pane asked to be woken, on the loop's clock (None: not until something happens).
        fn wake(&self) -> Option<f64> {
            match self.lp.timeout_ms(self.t) {
                -1 => None,
                ms => Some(self.t + ms as f64 / 1000.0),
            }
        }
        /// Leave the pane alone until `until`: each wake it asks for before then is a poll that
        /// found nothing, and a frame.
        fn sleep_until(&mut self, until: f64) {
            while let Some(at) = self.wake().filter(|at| *at <= until) {
                self.t = at;
                self.clock();
                assert!(self.lp.woke(&mut self.app, Polled::default(), self.t));
                assert!(self.lp.frame(&mut self.app, self.t).is_none());
                self.frames.push(self.t);
                assert!(self.frames.len() < 10_000, "the pane spins: {:?}", &self.frames[self.frames.len() - 10..]);
            }
            self.t = until;
            self.clock();
        }
        /// The terminal sends `bytes`; the pane takes them and draws.
        fn send(&mut self, bytes: &str) {
            self.clock();
            self.lp.woke(&mut self.app, Polled { input: bytes.as_bytes().to_vec(), resized: None, ready: vec![] }, self.t);
            assert!(self.lp.frame(&mut self.app, self.t).is_none());
            self.frames.push(self.t);
        }
        /// Something wrote the board (`margin set`, an owner's `apply --as`): the pane's inotify fd
        /// is readable, and the pane draws when it asks to.
        fn files_changed(&mut self) {
            self.clock();
            let fd = self.app.ino.fd;
            assert!(
                self.lp.woke(&mut self.app, Polled { input: vec![], resized: None, ready: vec![fd] }, self.t),
                "a board's change is drawn at once"
            );
            assert!(self.lp.frame(&mut self.app, self.t).is_none());
            self.frames.push(self.t);
        }
        fn focus(&self) -> Option<String> {
            self.app.pn.tabs[self.app.pn.active].scene.focus.clone()
        }
        fn screen(&self) -> String {
            crate::components::plain_text(&self.lp.screen().shown().unwrap().to_text())
        }
        /// The ink of the first cell of `needle` on screen (no wide glyph before it on its line).
        fn ink(&self, needle: &str) -> Option<vellum::color::Rgb> {
            let g = self.lp.screen().shown().unwrap();
            let text = g.to_text();
            let (y, l) = text.lines().enumerate().find(|(_, l)| l.contains(needle)).unwrap();
            let x = l[..l.find(needle).unwrap()].chars().count();
            g.get(x as u16, y as u16).unwrap().style.fg
        }
        /// The lines on screen that hold any of `needles`.
        fn lines_of(&self, needles: &[&str]) -> usize {
            self.screen().lines().filter(|l| needles.iter().any(|n| l.contains(n))).count()
        }
        /// The pane's last row.
        fn foot(&self) -> String {
            self.screen().lines().last().unwrap_or_default().to_string()
        }
        /// The line on screen that holds `needle`.
        fn line(&self, needle: &str) -> String {
            let text = self.screen();
            text.lines().find(|l| l.contains(needle)).unwrap_or_else(|| panic!("{needle:?} is not on screen:\n{text}")).to_string()
        }
    }

    impl Drop for Stage {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.st.home).ok();
        }
    }

    /// A section folded because every row in it went stale says its age, and the age moves on
    /// with no key pressed, at the pace a stale row's does. Ran before the fix: the header said
    /// `◷ stale · 1h` for half an hour after the section was 2h old, until the title's hourly
    /// tick (its own age, a board written an hour ago) happened to redraw it; a stale row's age
    /// had a wake of its own, a section stale through its rows had none.
    #[test]
    fn a_stale_sections_age_moves_on_by_itself() {
        let mut s = stage(
            json!({"id": "live", "title": "live", "blocks": [
                {"type": "section", "id": "s", "title": "workers", "children": [
                    {"type": "row", "id": "w1", "text": "worker one", "as_of": T0, "stale_after": "10m"}]},
                {"type": "todo", "id": "t", "text": "plain todo"}]}),
            t0() + 1800.0,
            t0() + 5400.0,
        );
        assert!(s.line("workers").contains("◷ stale · 1h"), "{}", s.screen());
        // the section is 2h old at t = 1801
        s.sleep_until(1801.0 + 30.0);
        assert!(s.line("workers").contains("◷ stale · 2h"), "{}", s.screen());
        assert!(s.frames.len() <= 1830 / 30 + 2, "a frame per age tick, no more: {:?}", s.frames);
    }

    /// Two workers that report every 10m, in a section; a note that expires after 20m; a todo
    /// with no clock. Written at T0.
    fn workers() -> serde_json::Value {
        json!({"id": "live", "title": "live", "blocks": [
            {"type": "section", "id": "s", "title": "workers", "children": [
                {"type": "row", "id": "w1", "text": "worker one", "as_of": T0, "stale_after": "10m"},
                {"type": "row", "id": "w2", "text": "worker two", "as_of": T0, "stale_after": "10m"}]},
            {"type": "row", "id": "solo", "text": "one-off note", "as_of": T0, "expires_after": "20m"},
            {"type": "todo", "id": "t", "text": "plain todo"}]})
    }

    /// A pane left open redraws by itself the moment its rows turn stale and the moment a block
    /// expires, and in between asks for no more frames than its ages need.
    #[test]
    fn the_pane_redraws_when_a_block_turns_stale_and_when_it_expires() {
        // t = 1 is T0 + 1m: the rows go stale at t = 541, the note goes at t = 1141
        let mut s = stage(workers(), t0() + 60.0, t0() + 60.0);
        s.sleep_until(540.0);
        assert!(s.screen().contains("worker one") && !s.screen().contains("stale"), "{}", s.screen());
        let at = s.wake().unwrap();
        assert!((541.0..541.01).contains(&at), "woken just after the rows' moment: {at}");
        s.sleep_until(541.01);
        assert!(!s.screen().contains("worker one") && s.line("workers").contains("◷ stale · 10m"), "folded, with no key pressed:\n{}", s.screen());
        assert!(s.foot().contains("◷ 2 stale"), "{}", s.screen());
        s.sleep_until(1140.99);
        assert!(s.screen().contains("one-off note") && !s.screen().contains("expired"), "{}", s.screen());
        assert!(s.wake().is_some_and(|at| at <= 1141.0), "woken for the expiry: {:?}", s.wake());
        s.sleep_until(1141.0);
        assert!(!s.screen().contains("one-off note") && s.foot().contains("+1 expired"), "gone, with no key pressed:\n{}", s.screen());
        // the frames: the title's age (each second for its first minute, then each minute), the
        // stale header's (each 30 s), the two moments; nothing that spins
        let late = s.frames.iter().filter(|t| **t > 61.0).count();
        assert!(late <= 1080 / 60 + 1080 / 30 + 4, "{late} frames in 18 minutes: {:?}", s.frames);
        assert!(s.frames.windows(2).all(|w| w[1] - w[0] >= 0.001), "{:?}", s.frames);
    }

    /// What has the focus when it goes stale or expires: a row folded away under its section by
    /// staleness gives the focus to the section; a row that expires gives it to the block before
    /// it; a section that expires with the focus inside leaves a board with nothing to focus,
    /// where the keys still do nothing harmful. A fresh write to a row of the folded section
    /// opens it again.
    #[test]
    fn the_focus_survives_what_goes_stale_or_expires_under_it() {
        let mut s = stage(workers(), t0() + 60.0, t0() + 60.0);
        s.send("j");
        assert_eq!(s.focus().as_deref(), Some("w1"));
        s.sleep_until(542.0);
        assert_eq!(s.focus().as_deref(), Some("s"), "{}", s.screen());
        s.send("j");
        assert_eq!(s.focus().as_deref(), Some("solo"), "j steps over the folded rows");
        s.sleep_until(1142.0);
        assert_eq!(s.focus().as_deref(), Some("s"), "{}", s.screen());
        s.send("j");
        assert_eq!(s.focus().as_deref(), Some("t"));
        s.st.patch("live", &[crate::doc::Op::Set { id: "w2".into(), field: "as_of".into(), value: json!("now") }], None).unwrap();
        s.files_changed();
        assert!(s.screen().contains("worker one") && s.screen().contains("worker two"), "the section opens:\n{}", s.screen());
        assert!(
            s.line("workers").contains("◷ 1 stale") && s.line("worker one").contains('◷') && !s.line("worker two").contains('◷'),
            "{}",
            s.screen()
        );
        assert_eq!(s.focus().as_deref(), Some("t"), "and the focus stays where he put it");

        let mut s = stage(
            json!({"id": "live", "title": "live", "blocks": [
                {"type": "section", "id": "s", "title": "workers", "as_of": T0, "expires_after": "10m", "children": [
                    {"type": "row", "id": "w1", "text": "worker one"},
                    {"type": "row", "id": "w2", "text": "worker two"}]}]}),
            t0() + 60.0,
            t0() + 60.0,
        );
        s.send("jj");
        assert_eq!(s.focus().as_deref(), Some("w2"));
        s.sleep_until(542.0);
        assert_eq!(s.focus(), None);
        assert!(!s.screen().contains("worker") && s.foot().contains("+1 expired"), "{}", s.screen());
        for k in ["j", "k", "za", "\r", " ", "x"] {
            s.send(k);
        }
        assert_eq!(s.focus(), None);
    }

    /// A fresh write (`margin set … as_of=now`) to a stale row while the pane is open brings it
    /// back as it was: its colour, its full height, its section open, and a new wake for when
    /// it goes stale again.
    #[test]
    fn a_fresh_write_brings_a_stale_row_back_in_colour_and_in_full() {
        let long = "the long report that wraps onto a second line at sixty columns, surely";
        let mut s = stage(
            json!({"id": "live", "title": "live", "blocks": [
                {"type": "todo", "id": "long", "text": long, "as_of": T0, "stale_after": "10m"},
                {"type": "section", "id": "s", "title": "workers", "children": [
                    {"type": "row", "id": "w1", "text": "worker one", "as_of": T0, "stale_after": "10m"}]}]}),
            t0() + 60.0,
            t0() + 60.0,
        );
        // the focus on the section: a focused stale row draws in full (scene.rs)
        s.send("j");
        assert_eq!(s.focus().as_deref(), Some("s"));
        let fresh = s.ink("the long report");
        assert!(fresh.is_some() && fresh != Some(vellum::color::EVERFOREST.grey1));
        assert_eq!(s.lines_of(&["the long report", "surely"]), 2, "{}", s.screen());
        s.sleep_until(700.0);
        assert_eq!(s.ink("the long report"), Some(vellum::color::EVERFOREST.grey1));
        assert!(s.line("the long report").contains('…') && s.lines_of(&["the long report", "surely"]) == 1, "cut to one line:\n{}", s.screen());
        assert!(!s.screen().contains("worker one"), "{}", s.screen());
        for id in ["long", "w1"] {
            s.st.patch("live", &[crate::doc::Op::Set { id: id.into(), field: "as_of".into(), value: json!("now") }], None).unwrap();
        }
        s.files_changed();
        assert_eq!(s.ink("the long report"), fresh, "its colour back");
        assert_eq!(s.lines_of(&["the long report", "surely"]), 2, "its full height back:\n{}", s.screen());
        assert!(s.screen().contains("worker one") && !s.screen().contains('◷'), "{}", s.screen());
        // written at t = 700 (T0 + 759): stale again 10m on
        s.sleep_until(1299.0);
        assert!(!s.screen().contains('◷'), "{}", s.screen());
        s.sleep_until(1301.0);
        assert!(s.line("the long report").contains("◷ 10m"), "{}", s.screen());
    }

    /// An owner's rows that it has stopped writing (`--expect-every`) are marked as before,
    /// beside a row whose own `as_of` went stale: each mark comes at its own moment with no key
    /// pressed, neither hides the other, and the owner's next write clears only its own.
    #[test]
    fn owner_staleness_and_as_of_staleness_side_by_side() {
        let now = crate::util::epoch_now().floor();
        let mut s = stage(
            json!({"id": "live", "title": "live", "blocks": [
                {"type": "row", "id": "r", "text": "checked by hand", "as_of": "now", "stale_after": "5m"},
                {"type": "section", "id": "f", "title": "feed", "children": []}]}),
            now,
            now,
        );
        s.st.add_owner(crate::owner::Owner {
            name: "feed".into(),
            board: "live".into(),
            owns: "f".into(),
            expect_every: Some(60.0),
            added: crate::util::rfc3339(now),
            last_write: String::new(),
        })
        .unwrap();
        // the owner's last write is its file's mtime: kept on the test's clock
        let write = |s: &mut Stage| {
            let ops = crate::doc::parse_line(&json!({"type": "row", "id": "f-1", "parent": "f", "text": "feed row"}).to_string()).unwrap();
            s.st.apply_as("live", "feed", &ops).unwrap();
            let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs_f64(s.base + s.t);
            std::fs::File::options().write(true).open(s.st.art("live").join("owned/owner.feed.json")).unwrap().set_modified(at).unwrap();
            s.files_changed();
        };
        write(&mut s);
        assert!(!s.screen().contains('◷'), "{}", s.screen());
        // written at t = 1: overdue after t = 61, woken half a second on
        s.sleep_until(61.5);
        assert!(
            s.line("feed").contains("◷ stale · last updated 1m ago, expected every 1m") && s.line("feed row").contains("◷ stale"),
            "{}",
            s.screen()
        );
        assert!(!s.line("checked by hand").contains('◷'), "{}", s.screen());
        s.sleep_until(302.0);
        assert!(s.line("checked by hand").contains("◷ 5m") && s.line("feed row").contains("◷ stale"), "{}", s.screen());
        write(&mut s);
        assert!(!s.line("feed").contains('◷') && !s.line("feed row").contains('◷'), "{}", s.screen());
        assert!(s.line("checked by hand").contains("◷ 5m"), "{}", s.screen());
    }
}
