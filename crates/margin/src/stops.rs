//! A trail on a board: `stops` and its `stop` blocks. Each stop says one thing about a change or
//! about a part of a program; vellum's `trail` draws the line that joins them. `walk.rs` writes
//! one from a story.
//!
//! A trail is for understanding: what a thing is for, why it has this shape, what leans on it.
//! Where each stop comes from is kept (`source`) and not drawn, so whoever is asked about a stop
//! can answer. Only what changes how a stop is read gets a mark: a guess, a reason rebuilt
//! afterwards, code that has changed since.

use crate::components::{icon, indent, Ctx, Drawn};
use crate::doc::{walk, Block, Doc};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use vellum::color::{Palette, Rgb};
use vellum::style::Style;
use vellum::text::{width, wrap};
use vellum::Grid;

/// What a stop is to its trail.
pub const ROLES: &[&str] = &["wrong", "idea", "surprise", "proof", "open", "later", "dead-end", "changed", "through", "leans"];

/// The widest a stop's words run: a line longer than this is hard to read back to its start.
const MEASURE: u16 = 76;

/// One item's place on its trail: where its trail's line stands in a grid the item's stop is
/// drawn in, and the rails beside it.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// The stop the item is, or is inside of.
    pub stop: String,
    /// How deep that stop is on its trail.
    pub level: usize,
    pub rail: vellum::trail::Rail,
}

impl Place {
    /// As the scene hands it to the block it draws.
    pub fn json(&self) -> serde_json::Value {
        let r = &self.rail;
        serde_json::json!({"stop": self.stop, "level": self.level, "lead": r.lead, "beside": r.beside, "under": r.under})
    }
    fn of(v: &serde_json::Value) -> Place {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        let lead = v["lead"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
        Place {
            stop: s("stop"),
            level: v["level"].as_u64().unwrap_or(0) as usize,
            rail: vellum::trail::Rail { lead, beside: s("beside"), under: s("under") },
        }
    }
}

/// Every stop's place, by its id, over all trails of a board.
pub fn places(d: &Doc) -> HashMap<String, Place> {
    fn collect<'a>(bs: &'a [Block], depth: usize, out: &mut Vec<(&'a Block, usize)>) {
        for b in bs.iter().filter(|b| b.kind == "stop") {
            out.push((b, depth));
            collect(&b.children, depth + 1, out);
        }
    }
    let mut out = HashMap::new();
    walk(&d.blocks, &mut |b, _, _| {
        if b.kind == "stops" {
            let mut v = Vec::new();
            collect(&b.children, 0, &mut v);
            let nodes: Vec<vellum::trail::Node> =
                v.iter().map(|(b, depth)| vellum::trail::Node { depth: *depth, loose: b.flag("guess"), joins: b.flag("joins") }).collect();
            for ((b, level), rail) in v.iter().zip(vellum::trail::layout(&nodes)) {
                out.insert(b.id.clone(), Place { stop: b.id.clone(), level: *level, rail });
            }
        }
    });
    out
}

/// What a stop looks like: its dot and the dot's ink, the ink of its name and of its words, and
/// the word at its right.
struct Look {
    dot: &'static str,
    ink: Rgb,
    name: Rgb,
    title: Rgb,
    body: Rgb,
    tag: &'static str,
}

fn look(p: &Palette, b: &Block, branch: bool) -> Look {
    let l = |dot, ink, tag| Look { dot, ink, name: ink, title: p.fg, body: p.fg, tag };
    match b.s("role") {
        "wrong" => l("●", p.red, "wrong"),
        "idea" => l("●", p.green, "idea"),
        "surprise" => l("●", p.aqua, "surprise"),
        "proof" => l("●", p.blue, "checked"),
        "open" => l("◎", p.orange, "open"),
        "later" => Look { name: p.grey2, ..l("○", p.grey1, "later") },
        "dead-end" => Look { name: p.grey2, title: p.grey2, body: p.grey1, ..l("✕", p.grey1, if branch { "dead end" } else { "dropped" }) },
        "changed" => l("●", p.orange, "changed"),
        "through" => Look { name: p.grey2, title: p.grey2, body: p.grey1, ..l("○", p.grey1, "") },
        "leans" => l("◆", p.purple, ""),
        _ => Look { name: p.fg, ..l("●", p.grey2, "") },
    }
}

/// Rows of text in one ink and slant, with what leads the first of them.
struct Para {
    lead: (&'static str, Style),
    lines: Vec<Vec<(String, crate::components::Span)>>,
    ink: Rgb,
}

/// A stop's own rows: the line above it, what it is handed, its title, why, what breaks.
pub fn draw(cx: &Ctx, b: &Block, w: u16, depth: usize) -> Drawn {
    let p = cx.p;
    // (`_place` and `_outdated` are the scene's: a removed stop's ghost has neither)
    let place = b.f.get("_place").map(Place::of);
    let outdated = b.flag("_outdated");
    let own = indent(depth);
    let level = place.as_ref().map(|p| p.level).unwrap_or(0) as u16;
    let base = own.saturating_sub(2 * level);
    let mut rail = place.map(|p| p.rail).unwrap_or_default();
    // a trail stands clear of the words above it
    let (on, before) = crate::components::family(cx, b);
    if before.is_none() && on.is_some_and(|t| t.kind == "stops" && crate::components::family(cx, t).1.is_some()) {
        rail.lead.insert(0, String::new());
    }
    let look = look(p, b, level > 0);
    let x = own + 2;
    // one right edge for the whole trail, branches included: the words there stand in a column
    let edge = w.saturating_sub(1).min((base + 2).saturating_add(MEASURE));
    let room = edge.saturating_sub(x).max(1) as usize;

    // the word at the right: code that changed since outranks the rest, since it says how far to
    // trust them
    let guess = b.flag("guess");
    let takes = b.opt("takes");
    let (tag, chip) = match (outdated, guess && takes.is_none(), b.s("role")) {
        (true, ..) => (("↻ outdated", p.yellow), false),
        (_, true, _) => (("guess", p.yellow), false),
        (_, _, "changed") => ((" CHANGED ", p.orange), true),
        _ => ((look.tag, look.ink), false),
    };
    let tag_w = width(tag.0);
    let name = b.s("name").replace(' ', "\u{a0}");
    let text = match (b.s("text"), b.s("role")) {
        ("", "leans") => "leans on this",
        (t, _) => t,
    };
    let named = !name.is_empty();
    let title = if named && !text.is_empty() { format!("{name}\u{a0} {text}") } else { format!("{name}{text}") };
    // a title keeps clear of the word on its first row; so do the rows under it, which reads
    // as a column and costs a short title nothing
    let title_room = if tag_w > 0 && room >= tag_w + 12 { room - tag_w - 2 } else { room };
    let titles = crate::components::wrap_markup(&title, title_room);
    // how many characters of it are the name's, its markup taken off
    let mut naming: usize = crate::components::wrap_markup(&name, 1000).iter().flatten().map(|s| s.0.chars().count()).sum();
    let handed: Vec<String> = takes.map(|t| wrap(t, room.saturating_sub(if guess { 6 } else { 0 }).max(1))).unwrap_or_default();
    let plain = Style::fg(look.body);
    let mut paras: Vec<Para> = Vec::new();
    for l in b.s("why").lines().filter(|l| !l.trim().is_empty()) {
        paras.push(Para { lead: ("", plain), lines: crate::components::wrap_markup(l, room), ink: look.body });
    }
    if let Some(r) = b.opt("risk") {
        paras.push(Para {
            lead: ("! ", Style::fg(p.red).bold()),
            lines: crate::components::wrap_markup(r, room.saturating_sub(2).max(1)),
            ink: p.orange,
        });
    }
    if b.flag("rebuilt") {
        paras.push(Para { lead: ("≈ ", Style::fg(p.yellow)), lines: crate::components::wrap_markup("rebuilt afterwards", room), ink: p.yellow });
    }
    // asked about, and not yet in front of whoever answers
    if crate::components::decision(cx, &b.id).is_some_and(|d| d.kind == "talk" && d.seq > cx.delivered) {
        let who = if cx.consumer.is_empty() { "asked".to_string() } else { format!("asked: {} answers in the chat", cx.consumer) };
        paras.push(Para {
            lead: (icon::USER, Style::fg(p.purple)),
            lines: crate::components::wrap_markup(&format!(" {who}"), room.saturating_sub(1).max(1)),
            ink: p.purple,
        });
    }

    let lead = rail.lead.len() as u16;
    let body: usize = paras.iter().map(|x| x.lines.len()).sum();
    let h = lead + (handed.len() + titles.len().max(1) + body) as u16;
    let mut g = Grid::new(w, h);
    let a = g.area();
    let mut pen = g.pen(p.bg0, a);
    pen.fill(a);
    let line = Style::fg(p.grey0);
    let mut y = 0;
    for l in &rail.lead {
        pen.put(base, y, l, if l.contains('┊') { Style::fg(p.yellow) } else { line });
        y += 1;
    }
    let link = Style::fg(if guess { p.yellow } else { p.blue });
    for (i, l) in handed.iter().enumerate() {
        pen.put(base, y, &rail.beside, line);
        pen.put(
            own,
            y,
            if i > 0 {
                "│"
            } else if guess {
                "⇣"
            } else {
                "↓"
            },
            if i > 0 { line } else { link },
        );
        pen.put(x, y, l, link.italic());
        if i == 0 && guess {
            pen.put(edge.saturating_sub(5), y, "guess", link);
        }
        y += 1;
    }
    let head = y;
    pen.put(base, y, &rail.beside, line);
    pen.put(own, y, look.dot, Style::fg(look.ink).bold());
    for (i, l) in titles.iter().enumerate() {
        if i > 0 {
            pen.put(base, y, &rail.under, line);
        }
        let mut at = x;
        for (s, sp) in l {
            let st = crate::components::span_style(p, *sp, look.title, None);
            // the name leads the title, so that both wrap as one; its characters have its ink
            let (of_name, rest) = s.split_at(s.char_indices().nth(naming).map_or(s.len(), |c| c.0));
            naming -= of_name.chars().count();
            at = pen.put(at, y, of_name, Style::fg(look.name).bold());
            at = pen.put(at, y, rest, if named { st } else { st.bold() });
        }
        y += 1;
    }

    if tag_w > 0 && room >= tag_w + 12 {
        let tx = edge.saturating_sub(tag_w as u16);
        if chip {
            pen.on(tag.1).put(tx, head, tag.0, Style::fg(p.bg0).bold());
        } else {
            pen.put(tx, head, tag.0, Style::fg(tag.1));
        }
    }
    y = y.max(head + 1);
    for q in &paras {
        for (i, l) in q.lines.iter().enumerate() {
            pen.put(base, y, &rail.under, line);
            if i == 0 {
                pen.put(x, y, q.lead.0, q.lead.1);
            }
            crate::components::rich(&mut pen, cx, x + width(q.lead.0) as u16, y, l, q.ink, false);
            y += 1;
        }
    }
    Drawn { grid: Some(g), lead: head, ..Default::default() }
}

/// The room a `strip` gets beside a stop's words: its lanes read across at this and no wider.
const STRIP_W: usize = 84;

/// The first cell past a stop's words, in a grid the stop is drawn in at `depth`.
pub fn words_end(depth: usize) -> u16 {
    indent(depth) + 2 + MEASURE + 1
}

/// The cells something a stop holds needs to be drawn whole beside its words.
pub fn held_width(b: &Block) -> usize {
    match b.kind.as_str() {
        "diff" => crate::diffblock::natural(b) + 2,
        "code" => b.s("text").lines().map(|l| width(&l.replace('\t', "    "))).max().unwrap_or(0) + 4,
        // a drawing of who did what
        "strip" => STRIP_W,
        // anything else keeps its place under the words
        _ => usize::MAX,
    }
}

/// The rail beside something a stop holds, over the blank cells left of it.
pub fn beside(g: &mut Grid, p: &Palette, x: u16, rail: &vellum::trail::Rail) {
    let a = g.area();
    let mut pen = g.pen(p.bg0, a);
    for y in 0..a.h {
        for (i, c) in rail.under.chars().enumerate().filter(|(_, c)| *c != ' ') {
            pen.put(x + i as u16, y, c.encode_utf8(&mut [0; 4]), Style::fg(p.grey0));
        }
    }
}

/// The trails a map's part is on: the first stop about it on each, with the trail's title.
pub fn through<'a>(d: &'a Doc, node: &Block) -> Vec<(&'a Block, String)> {
    let same = |s: &str| !s.is_empty() && (s == node.id || s == node.s("text"));
    let mut out = Vec::new();
    walk(&d.blocks, &mut |b, _, _| {
        if b.kind != "stops" {
            return;
        }
        let title = d.parent_of(&b.id).map(|p| p.s("title")).filter(|t| !t.is_empty()).unwrap_or("a trail");
        let mut hit: Option<&Block> = None;
        walk(&b.children, &mut |x, _, _| {
            if hit.is_none() && x.kind == "stop" && same(x.opt("part").unwrap_or(x.s("name"))) {
                hit = Some(x);
            }
        });
        out.extend(hit.map(|x| (x, title.to_string())));
    });
    out
}

// ------------------------------------------------------------------ code that changed since

/// Which stops cite code that is no longer in its file as it was. Files are read when their time
/// or size changed and never otherwise; a file whose repository is not on this machine says
/// nothing either way.
#[derive(Default)]
pub struct Cited {
    files: HashMap<PathBuf, (Option<(SystemTime, u64)>, String)>,
}

/// The most bytes of a file that are read to look for cited code.
const CITED_MAX: u64 = 4 << 20;

/// Where `file` is in a repository: none when it would leave it.
pub fn inside(root: &Path, file: &str) -> Option<PathBuf> {
    use std::path::Component::{CurDir, Normal};
    Path::new(file).components().all(|c| matches!(c, Normal(_) | CurDir)).then(|| root.join(file))
}

/// Lines without their indents and blanks at the ends: a reindent changes nothing a stop says.
pub fn squash(s: &str) -> String {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

/// Whether any stop of a board cites code.
pub fn cites(d: &Doc) -> bool {
    let mut any = false;
    walk(&d.blocks, &mut |b, _, _| any |= b.kind == "stop" && b.f.contains_key("source"));
    any
}

/// Whether a file's squashed text holds these squashed lines, as whole lines.
pub fn holds(text: &str, code: &str) -> bool {
    !code.is_empty() && format!("\n{text}\n").contains(&format!("\n{code}\n"))
}

impl Cited {
    /// A file's squashed text, empty when it is gone; none for what is not read here: a pipe would
    /// hold the pane, and a huge file its next frame.
    fn text(&mut self, p: &PathBuf) -> Option<&str> {
        let meta = std::fs::metadata(p).ok();
        if meta.as_ref().is_some_and(|m| !m.is_file() || m.len() > CITED_MAX) {
            return None;
        }
        let at = meta.and_then(|m| Some((m.modified().ok()?, m.len())));
        if self.files.get(p).is_none_or(|f| f.0 != at) {
            let s = if at.is_some() { std::fs::read(p).map(|b| squash(&String::from_utf8_lossy(&b))).unwrap_or_default() } else { String::new() };
            self.files.insert(p.clone(), (at, s));
        }
        Some(&self.files[p].1)
    }

    pub fn outdated(&mut self, d: &Doc) -> HashSet<String> {
        let mut cites: Vec<(String, PathBuf, PathBuf, String)> = Vec::new();
        walk(&d.blocks, &mut |b, _, _| {
            for c in b.f.get("source").filter(|_| b.kind == "stop").and_then(|v| v.as_array()).into_iter().flatten() {
                if let (Some(r), Some(f), Some(t)) = (c["root"].as_str(), c["file"].as_str(), c["code"].as_str()) {
                    let root = PathBuf::from(r);
                    cites.extend(inside(&root, f).map(|p| (b.id.clone(), root, p, squash(t))));
                }
            }
        });
        cites
            .into_iter()
            .filter(|(_, root, file, code)| root.is_dir() && !code.is_empty() && self.text(file).is_some_and(|t| !holds(t, code)))
            .map(|c| c.0)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::scene::{Input, Scene};
    use crate::store::{State, View};
    use serde_json::json;

    fn doc() -> Doc {
        serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": [
            {"type": "text", "id": "gist", "text": "The gist."},
            {"type": "stops", "id": "trail", "children": [
                {"type": "stop", "id": "pane", "name": "pane", "text": "draws the board", "role": "through"},
                {"type": "stop", "id": "daemon", "name": "daemon", "text": "starts and waits until it is up", "why": "Nobody meets it half started.",
                 "role": "changed", "takes": "a click", "children": [
                    {"type": "diff", "id": "d", "bare": true, "asks": false, "path": "a.py", "text": "@@ -1,2 +1,3 @@\n def up():\n+    wait()\n     return 1"},
                    {"type": "stop", "id": "probe", "role": "dead-end", "text": "probe the lock", "why": "It could take it.", "rebuilt": true},
                    {"type": "stop", "id": "hook", "role": "leans", "name": "hook", "risk": "It would wait too.", "guess": true, "takes": "the pid", "joins": true}]},
                {"type": "stop", "id": "open", "role": "open", "text": "None means two things"}]},
            {"type": "text", "id": "end", "text": "change x", "style": "dim"}]}))
        .unwrap()
    }

    fn frame(sc: &mut Scene, d: &Doc, w: u16) -> String {
        grid(sc, d, w).to_text().lines().map(|l| format!("{}\n", l.trim_end())).collect()
    }

    fn grid(sc: &mut Scene, d: &Doc, w: u16) -> Grid {
        let (cfg, state, view) = (Config::default(), State::default(), View::default());
        let inp = Input {
            doc: d,
            state: &state,
            view: &view,
            delivered: 0,
            unread: 0,
            now: 1.0,
            wall: 0.0,
            cfg: &cfg,
            kitty: false,
            cell: (10, 20),
            focused_pane: true,
            mouse: false,
            project: "p",
            w,
            h: 60,
            activity: &[],
        };
        sc.frame(&inp).grid
    }

    /// The line runs beside a stop's words and what it holds, steps right at a branch and comes
    /// back where one joins; the first and the last stop stand clear of the text around them.
    #[test]
    fn a_trail_as_drawn() {
        let mut sc = Scene::new(&Config::default());
        let t = frame(&mut sc, &doc(), 46);
        let body: String = t.lines().skip(2).take_while(|l| !l.contains("change x")).map(|l| format!("{l}\n")).collect();
        assert_eq!(body, include_str!("../tests/fixtures/trail-46.txt"), "{t}");
        // no cell of a stop is left without a ground: the terminal's own would show through
        let g = grid(&mut Scene::new(&Config::default()), &doc(), 46);
        let bare: Vec<(u16, u16)> = (0..g.h)
            .flat_map(|y| (0..46).map(move |x| (x, y)))
            .filter(|(x, y)| g.get(*x, *y).is_some_and(|c| c.width > 0 && c.style.bg.is_none()))
            .collect();
        assert!(bare.is_empty(), "{bare:?}");
        // at every width the words of each stop are all there, or the pane says nothing at all
        for w in 46..120 {
            let t = frame(&mut Scene::new(&Config::default()), &doc(), w);
            assert!(t.contains("draws the board") && t.contains("wait()") && t.contains("change x"), "{w}\n{t}");
        }
    }

    #[test]
    fn a_stop_says_when_its_code_changed_since() {
        let dir = std::env::temp_dir().join(format!("margin-stops-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.py"), "def up():\n    wait()\n    return 1\n").unwrap();
        let mut d = doc();
        let cite = |code: &str, root: &std::path::Path| json!([{"file": "a.py", "code": code, "root": root}, {"quote": "x"}, {"file": "b.py"}]);
        let set = |d: &mut Doc, id: &str, v| d.apply(&crate::doc::Op::Set { id: id.into(), field: "source".into(), value: v }).unwrap();
        // whole lines, whatever their indent; a repository that is not here says nothing
        set(&mut d, "daemon", cite("wait()\n  return 1", &dir));
        set(&mut d, "open", cite("ait()", &dir));
        set(&mut d, "pane", cite("gone", &dir.join("elsewhere")));
        let mut c = Cited::default();
        assert!(cites(&d) && !cites(&doc()));
        assert_eq!(c.outdated(&d), HashSet::from(["open".to_string()]));
        std::fs::write(dir.join("a.py"), "def up():\n    return 1\n").unwrap();
        let out = c.outdated(&d);
        assert_eq!(out, HashSet::from(["open".to_string(), "daemon".to_string()]));
        let mut sc = Scene::new(&Config::default());
        sc.outdated = out;
        assert_eq!(frame(&mut sc, &d, 46).matches("↻ outdated").count(), 2);
        // outside the repository, or not a plain file: not read, and so not called outdated
        set(&mut d, "open", json!([{"file": "../x.py", "code": "gone", "root": &dir}, {"file": "/etc/hostname", "code": "gone", "root": &dir}]));
        set(&mut d, "pane", json!([{"file": "pipe", "code": "gone", "root": &dir}]));
        assert!(std::process::Command::new("mkfifo").arg(dir.join("pipe")).status().unwrap().success());
        assert_eq!(c.outdated(&d), HashSet::from(["daemon".to_string()]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A name may hold markup: the marks are not drawn and the title stands clear of it.
    #[test]
    fn a_name_with_markup_keeps_its_title() {
        let d: Doc = serde_json::from_value(json!({"id": "a", "blocks": [{"type": "stops", "id": "t", "children": [
            {"type": "stop", "id": "s", "name": "`daemon.rs`", "text": "does **two** things"}]}]}))
        .unwrap();
        let t = frame(&mut Scene::new(&Config::default()), &d, 60);
        let l = t.lines().find(|l| l.contains("daemon.rs")).unwrap();
        assert!(l.split_whitespace().collect::<Vec<_>>().ends_with(&["daemon.rs", "does", "two", "things"]), "{l:?}");
    }

    #[test]
    fn a_stop_stands_only_on_a_trail() {
        let check = |v: serde_json::Value| crate::doc::check_block(&serde_json::from_value(v).unwrap());
        assert!(check(json!({"type": "stop", "id": "s", "text": "x"})).unwrap_err().contains("belongs inside a stops block"));
        assert!(check(json!({"type": "stops", "id": "t", "children": [{"type": "row", "id": "r", "text": "x"}]}))
            .unwrap_err()
            .contains("only stop blocks"));
        let holds = |k: &str| {
            check(
                json!({"type": "stops", "id": "t", "children": [{"type": "stop", "id": "s", "text": "x", "children": [{"type": k, "id": "k", "text": "x"}]}]}),
            )
        };
        assert!(holds("question").unwrap_err().contains("cannot hold a question") && holds("text").is_ok());
    }

    #[test]
    fn a_part_of_a_map_lists_the_trails_it_is_on() {
        let d: Doc = serde_json::from_value(json!({"id": "m", "blocks": [
            {"type": "graph", "id": "g", "children": [{"type": "node", "id": "n1", "text": "daemon"}, {"type": "node", "id": "n2", "text": "store"}]},
            {"type": "section", "id": "q", "title": "How does it start?", "children": [{"type": "stops", "id": "t", "children": [
                {"type": "stop", "id": "a", "name": "cli"}, {"type": "stop", "id": "b", "text": "it waits", "part": "n1"}]}]}]}))
        .unwrap();
        let on = |id: &str| through(&d, d.find(id).unwrap()).into_iter().map(|(s, l)| (s.id.clone(), l)).collect::<Vec<_>>();
        assert_eq!(on("n1"), [("b".to_string(), "How does it start?".to_string())]);
        assert!(on("n2").is_empty());
        let mut sc = Scene::new(&Config::default());
        sc.focus = Some("n1".into());
        let t = frame(&mut sc, &d, 60);
        assert!(t.contains("● How does it start?") && t.contains("its trail"), "{t}");
        assert!(sc.hits.iter().any(|h| h.3 == "mg:head/b"));
    }
}
