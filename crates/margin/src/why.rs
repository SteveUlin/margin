//! `margin why`: why something is the way it is, from what was recorded and nothing else.
//!
//! Three records are read, and each fact printed comes from one of them:
//! - the event log (record.rs): what was asked, offered, picked, assumed, struck, done, in the
//!   words of the time;
//! - `<project>/edits.jsonl`, written here: which steps were in progress as a line was written.
//!   It holds a hash of each line, never the line, so a line is known again after a commit, a
//!   rebase or a move within its file, and the store carries no code;
//! - the repository: the change a line came with, and that change's description.
//!
//! What no record holds is said as that ("no record …"). Nothing is inferred from two things
//! merely being near each other in time, and where a fact is weaker than it looks (steps worked
//! on in the same change, not for the same line) its label says which it is.

use crate::doc::{Block, Doc};
use crate::record::tool;
use crate::store::{Event, Store};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

// ------------------------------------------------------------------ the record of edits

/// Past this size the file becomes `edits.1.jsonl` and starts again: a year or so of edits.
const EDITS_CAP: u64 = 8 * 1024 * 1024;
/// The most lines one edit is remembered by.
const EDIT_LINES: usize = 4000;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Edit {
    pub at: String,
    /// The board its writer keeps, and the steps in progress on it then (none: it was off the plan).
    pub board: String,
    pub steps: Vec<Step>,
    /// The file, and its path under the repository's root (another checkout of the same one
    /// finds it by that).
    pub file: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rel: String,
    /// Which repository that is (`record::repo_id`): two may hold a `src/lib.rs`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    pub lines: Vec<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Step {
    pub id: String,
    /// Its text then: the id may be another step's by the time somebody asks.
    pub text: String,
}

/// A line as it is remembered: None for one that says too little to be known by (a brace).
fn mark(line: &str) -> Option<u32> {
    let t = line.trim();
    (t.chars().filter(|c| c.is_alphanumeric()).count() >= 3).then(|| {
        let h = crate::util::fnv64(t.as_bytes());
        (h ^ (h >> 32)) as u32
    })
}

fn edits_path(st: &Store, old: bool) -> PathBuf {
    st.dir().join(if old { "edits.1.jsonl" } else { "edits.jsonl" })
}

/// Remember that `lines` were written into `file` while the steps of `board` now `doing` were in
/// progress. One appended line; nothing when no line can be known again.
pub fn note_edit(st: &Store, board: &str, file: &Path, lines: &[&str]) -> Result<(), String> {
    let marks: Vec<u32> = lines.iter().filter_map(|l| mark(l)).take(EDIT_LINES).collect();
    if marks.is_empty() {
        return Ok(());
    }
    let (d, s) = (st.load(board)?, st.state_read(board)?);
    let mut steps = Vec::new();
    crate::doc::walk(&d.blocks, &mut |b, _, _| {
        if b.kind == "todo" && crate::components::status_of(&s, b) == "doing" {
            steps.push(Step { id: b.id.clone(), text: b.s("text").into() });
        }
    });
    let file = std::fs::canonicalize(file).unwrap_or_else(|_| file.into());
    let (repo, rel) = in_repo(&file);
    let e = Edit { at: st.stamp(), board: board.into(), steps, file: file.display().to_string(), rel, repo, lines: marks };
    let _l = st.lock().map_err(|e| e.to_string())?;
    let p = edits_path(st, false);
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > EDITS_CAP) {
        std::fs::rename(&p, edits_path(st, true)).map_err(|e| e.to_string())?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    f.write_all(format!("{}\n", serde_json::to_string(&e).unwrap()).as_bytes()).map_err(|e| e.to_string())
}

/// The repository a file is in, and its path under the root. Both empty outside one.
fn in_repo(file: &Path) -> (String, String) {
    let at = || {
        let (vcs, root) = file.parent().and_then(crate::record::repo_root)?;
        Some((crate::record::repo_id(vcs, &root), file.strip_prefix(&root).ok()?.display().to_string()))
    };
    at().unwrap_or_default()
}

/// The edits of `file`, oldest first. A line of the record that does not parse is passed over.
fn edits_of(st: &Store, file: &Path) -> Vec<Edit> {
    let (name, (repo, rel)) = (file.display().to_string(), in_repo(file));
    [true, false]
        .iter()
        .filter_map(|old| std::fs::read_to_string(edits_path(st, *old)).ok())
        .flat_map(|t| t.lines().filter_map(|l| serde_json::from_str::<Edit>(l).ok()).collect::<Vec<_>>())
        .filter(|e| e.file == name || (!repo.is_empty() && e.repo == repo && e.rel == rel))
        .collect()
}

/// The edit that wrote `line`: the last that named it as new, of those from before `by`, when the
/// change that holds the line was finished. An edit after that added another line like it.
fn wrote<'a>(edits: &'a [Edit], line: &str, by: f64) -> Option<&'a Edit> {
    let m = mark(line)?;
    let before = |e: &Edit| crate::util::parse_rfc3339(&e.at).is_none_or(|t| t <= by + SLACK);
    edits.iter().rfind(|e| e.lines.contains(&m) && before(e))
}

/// Seconds two clocks that both cut to a second may differ by.
const SLACK: f64 = 1.0;

// ------------------------------------------------------------------ the answer

/// One fact: a word for what kind of fact it is, and the fact.
type Fact = (String, String);

fn fact(k: &str, v: impl Into<String>) -> Fact {
    (k.to_string(), v.into())
}

/// The facts as text: the words in a column, what they say beside them, whole.
fn print(title: &str, facts: &[Fact]) -> String {
    let w = facts.iter().map(|f| vellum::text::width(&f.0)).max().unwrap_or(0);
    let mut out = format!("{title}\n");
    for (k, v) in facts {
        for (i, l) in v.lines().enumerate() {
            let k = if i == 0 { k.as_str() } else { "" };
            out += format!("  {k}{}  {l}", " ".repeat(w - vellum::text::width(k))).trim_end();
            out.push('\n');
        }
    }
    crate::who::say(&out)
}

struct Record<'a> {
    st: &'a Store,
    events: Vec<Event>,
    now: f64,
}

fn q(s: &str) -> String {
    format!("“{}”", s.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Who, for a sentence: the person by the name `who::say` replaces, anyone else as recorded.
fn who(by: &str) -> &str {
    if crate::who::is_human(by) {
        "sulin"
    } else if by.is_empty() {
        "someone"
    } else {
        by
    }
}

/// Which life of an id: the block on the board now, else the last there was; the one in which it
/// said this; the one at this event of the log.
#[derive(Clone, Copy)]
enum Which<'a> {
    Last,
    Said(&'a str),
    At(u64),
}

/// A block from when its id came to mean it until it was removed, or until now.
struct Life<'a> {
    /// The seqs it spans: from its first event (0: the first life) to before the next one's.
    from: u64,
    until: u64,
    /// The block, when it is on the board now.
    now: Option<Block>,
    events: Vec<&'a Event>,
    wordless: usize,
}

impl Life<'_> {
    /// A field, from the board or as last recorded. None when empty.
    fn field(&self, k: &str) -> Option<String> {
        let v = match &self.now {
            Some(b) if k == "type" => b.kind.clone(),
            Some(b) => b.s(k).to_string(),
            None => self.events.last()?.about[k].as_str()?.to_string(),
        };
        Some(v).filter(|v| !v.is_empty())
    }

    fn list(&self, k: &str) -> Vec<String> {
        match &self.now {
            Some(b) => b.strs(k),
            None => {
                let v = self.events.last().and_then(|e| e.about[k].as_array()).cloned().unwrap_or_default();
                v.iter().filter_map(|x| x.as_str().map(String::from)).collect()
            }
        }
    }
}

/// What an event did to its block, for the list under it. None: another fact says it.
fn became(e: &Event) -> Option<String> {
    let v = crate::entry::brief(&e.value);
    let by = who(&e.by);
    Some(match e.kind.as_str() {
        "asked" | "assumed" | "pick" | "answer" => return None,
        "set-status" => v,
        "tick" => format!("{v}, marked by {by}"),
        "untick" => format!("{by} took their mark back"),
        "overruled" => format!("{by} set a status over the person's mark"),
        "strike" => format!("{by} struck it"),
        "unstrike" => format!("{by} took the strike back"),
        "hold" => format!("{by} held it to decide themselves"),
        "talk" => format!("{by} asked to talk about it"),
        "verdict" => format!("{v} by {by}"),
        "broke" => format!("found broken: {v}"),
        "held" => format!("found to hold: {v}"),
        "reworded" => match e.value["from"]["text"].as_str() {
            Some(t) => format!("reworded; it said {}", q(t)),
            None => format!("changed: {}", e.value["from"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>().join(", ")).unwrap_or_default()),
        },
        "removed" => match &e.value["was"] {
            Value::Null => "removed".into(),
            w => format!("removed ({})", crate::entry::brief(w)),
        },
        k => format!("{k} by {by}"),
    })
}

impl Record<'_> {
    fn when(&self, at: &str) -> String {
        crate::cli::local_stamp(at, self.now)
    }

    /// Block `id` of `board` over one life. Ids are used again, so a history starts where the id
    /// was removed or asked anew. Events from before the log kept words (2026-12-21) name an id
    /// and not what it was, so they are only counted.
    fn life(&self, board: &str, id: &str, which: Which) -> Life<'_> {
        let mut lives: Vec<(u64, Vec<&Event>)> = vec![(0, vec![])];
        let mut wordless = 0;
        for e in self.events.iter().filter(|e| e.artifact == board && e.id == id && crate::record::keep(e)) {
            if e.about.is_null() {
                wordless += 1;
                continue;
            }
            if matches!(e.kind.as_str(), "asked" | "assumed") && !lives.last().unwrap().1.is_empty() {
                lives.push((e.seq, vec![]));
            }
            let first = lives.len() == 1;
            let l = lives.last_mut().unwrap();
            if l.1.is_empty() && !first {
                l.0 = e.seq;
            }
            l.1.push(e);
            if e.kind == "removed" {
                lives.push((e.seq + 1, vec![]));
            }
        }
        let now = self.st.load(board).ok().and_then(|d| d.find(id).cloned());
        if now.is_none() && lives.last().is_some_and(|l| l.1.is_empty()) {
            lives.pop();
        }
        let last = lives.len().wrapping_sub(1);
        let said = |i: usize, t: &str| {
            let is_now = i == last && now.as_ref().is_some_and(|b| b.s("text") == t);
            is_now || lives[i].1.iter().any(|e| e.about["text"] == t)
        };
        let at = match which {
            Which::Last => lives.len().checked_sub(1),
            Which::Said(t) => (0..lives.len()).rev().find(|i| said(*i, t)),
            Which::At(seq) => (0..lives.len()).rev().find(|i| lives[*i].0 <= seq),
        };
        let Some(i) = at else { return Life { from: 0, until: 0, now: None, events: vec![], wordless } };
        let until = lives.get(i + 1).map(|l| l.0).unwrap_or(u64::MAX);
        Life { from: lives[i].0, until, now: now.filter(|_| i == last), events: lives.swap_remove(i).1, wordless }
    }

    /// The answer a question was given: (the answer, by whom, when). A question on the board has
    /// it in the board's decisions; one that is gone, in its events.
    fn answer(&self, board: &str, id: &str, life: &Life) -> Option<(String, String, String)> {
        let ok = |k: &str| matches!(k, "pick" | "answer");
        if life.now.is_some() {
            let s = self.st.state(board);
            return s.decisions.get(id).filter(|d| ok(&d.kind)).map(|d| (crate::entry::brief(&d.value), d.by.clone(), d.at.clone()));
        }
        life.events.iter().rfind(|e| ok(&e.kind)).map(|e| (crate::entry::brief(&e.value), e.by.clone(), e.at.clone()))
    }

    /// One thing something rests on, in one line: a question with its answer, an assumption and
    /// how it stands, or that nothing is recorded of it.
    fn ground(&self, board: &str, id: &str, which: Which) -> String {
        let life = self.life(board, id, which);
        let (kind, words) = (life.field("type").unwrap_or_default(), life.field("text").unwrap_or_default());
        let head = if words.is_empty() { id.to_string() } else { format!("{id} {}", q(&words)) };
        match kind.as_str() {
            "question" => match self.answer(board, id, &life) {
                Some((v, by, _)) => {
                    let sug = match life.field("suggest") {
                        Some(s) if s == v => ", as suggested".to_string(),
                        Some(s) => format!("; {s} was suggested"),
                        None => String::new(),
                    };
                    format!("{head} → {v} ({} chose{sug})", who(&by))
                }
                None => format!("{head} · no answer recorded"),
            },
            "claim" => format!("{head} · {}", self.stands(board, id, &life)),
            _ if words.is_empty() => format!("{head} · no record of what it was"),
            _ => head,
        }
    }

    /// How an assumption stands, or stood when it was removed.
    fn stands(&self, board: &str, id: &str, life: &Life) -> String {
        let told = |by: &str, why: Option<&str>| format!("struck by {}{}", who(by), why.map(|r| format!(": {}", q(r))).unwrap_or_default());
        let last = |a: &str, b: &str| life.events.iter().rfind(|e| e.kind == a || e.kind == b).filter(|e| e.kind == a);
        if let Some(b) = &life.now {
            let s = self.st.state(board);
            if let Some(d) = s.decisions.get(id).filter(|d| d.kind == "strike") {
                return told(&d.by, d.reason.as_deref());
            }
            use crate::checks::Verdict::*;
            return match crate::checks::verdict(&s, b, self.now) {
                Some((Holds, said, _)) => format!("holds: {said}"),
                Some((Broke, said, _)) => format!("broken: {said}"),
                Some((Unsure, said, _)) => format!("assumed; its check cannot tell: {said}"),
                Some((Unchecked, ..)) => "assumed; its check has not answered yet".into(),
                None => "assumed, not tested".into(),
            };
        }
        if let Some(e) = last("strike", "unstrike") {
            return told(&e.by, e.about["reason"].as_str());
        }
        match last("broke", "held") {
            Some(e) => format!("found broken: {}", e.value.as_str().unwrap_or("")),
            None if life.events.iter().any(|e| e.kind == "held") => "held when last checked".into(),
            None => "assumed, not tested".into(),
        }
    }

    /// What a block rests on, one line each: each thing as its id was used when the block came to
    /// rest on it.
    fn grounds(&self, board: &str, life: &Life) -> Vec<String> {
        let ids: Vec<String> = match &life.now {
            Some(b) => b.strs("rests_on"),
            None => {
                let of = life.events.last().and_then(|e| e.about["rests_on"].as_array()).cloned().unwrap_or_default();
                of.iter().filter_map(|r| r["id"].as_str().map(String::from)).collect()
            }
        };
        let at = |id: &str| life.events.iter().find(|e| names(e, id)).map(|e| Which::At(e.seq)).unwrap_or(Which::Last);
        ids.iter().map(|id| self.ground(board, id, at(id))).collect()
    }

    /// Everything recorded of block `id` of `board`.
    fn about_block(&self, board: &str, id: &str) -> Result<(String, Vec<Fact>), String> {
        let life = self.life(board, id, Which::Last);
        if life.now.is_none() && life.events.is_empty() {
            let old = if life.wordless > 0 { " (only events from before the log kept words)" } else { "" };
            return Err(format!("no component {id:?} on {board}, and no record of one{old}"));
        }
        let field = |k: &str| life.field(k);
        let kind = field("type").unwrap_or_default();
        let gone = if life.now.is_none() { " · no longer on the board" } else { "" };
        let title = format!("{board}.{id} {}{gone}", field("text").or(field("title")).map(|t| q(&t)).unwrap_or_default());
        let mut f: Vec<Fact> = Vec::new();
        let first = |k: &str| life.events.iter().find(|e| e.kind == k);
        match kind.as_str() {
            "question" => {
                if let Some(e) = first("asked") {
                    f.push(fact("asked", format!("by {} · {}", who(&e.by), self.when(&e.at))));
                }
                let answer = self.answer(board, id, &life);
                let opts = life.list("options");
                if !opts.is_empty() {
                    let sug = field("suggest").unwrap_or_default();
                    let one = |o: &String| {
                        let on = answer.as_ref().is_some_and(|a| a.0 == *o);
                        format!("{} {o}{}", if on { "●" } else { "○" }, if *o == sug { " (suggested)" } else { "" })
                    };
                    f.push(fact("options", opts.iter().map(one).collect::<Vec<_>>().join("\n")));
                }
                f.extend(field("why").map(|w| fact("context", w)));
                match answer {
                    Some((v, by, at)) => f.push(fact("chosen", format!("{v} · by {} · {}", who(&by), self.when(&at)))),
                    None if life.now.is_none() => f.push(fact("chosen", "nothing recorded: it was removed unanswered")),
                    None => f.push(fact("chosen", "nothing yet")),
                }
            }
            "claim" => {
                if let Some(e) = first("assumed") {
                    f.push(fact("assumed", format!("by {} · {}", who(&e.by), self.when(&e.at))));
                }
                f.push(fact("stands", self.stands(board, id, &life)));
                f.extend(field("check").map(|c| fact("check", c)));
                f.extend(field("ack").map(|a| fact("reply", a)));
            }
            _ => {}
        }
        let g = self.grounds(board, &life);
        if !g.is_empty() {
            f.push(fact("rests on", g.join("\n")));
        }
        // what became of it: a step's statuses, its rewordings, what a check found, the person's marks
        let said: Vec<String> = life.events.iter().filter_map(|e| Some(format!("{} {}", self.when(&e.at), became(e)?))).collect();
        if !said.is_empty() {
            f.push(fact("since", said.join("\n")));
        }
        let on = self.resting_on(board, id, &life);
        if !on.is_empty() {
            f.push(fact("carries", on.join("\n")));
        }
        let files = self.files_of(board, id, field("text").as_deref());
        if !files.is_empty() {
            f.push(fact("wrote", files.join("\n")));
        }
        if let Some(b) = &life.now {
            f.extend(self.keeper(board, b));
            if !b.children.is_empty() {
                let mut inside = Vec::new();
                crate::doc::walk(&b.children, &mut |c, _, _| {
                    if matches!(c.kind.as_str(), "question" | "claim") {
                        inside.push(self.ground(board, &c.id, Which::Last));
                    } else if c.kind == "decided" {
                        inside.push(format!("{} {}", c.id, q(c.s("text"))));
                    } else if !c.strs("rests_on").is_empty() {
                        inside.push(format!("{} {} · rests on {}", c.id, q(c.s("text")), c.strs("rests_on").join(", ")));
                    }
                });
                if !inside.is_empty() {
                    f.push(fact("inside", inside.join("\n")));
                }
            }
        }
        if g.is_empty() && !matches!(kind.as_str(), "question" | "claim") && !f.iter().any(|x| x.0 == "inside") {
            f.insert(0, fact("why", "no record: nothing says what it rests on"));
        }
        if life.wordless > 0 {
            f.push(fact(
                "older",
                format!(
                    "{} event{} on this id from before the log kept words, so not shown",
                    life.wordless,
                    if life.wordless == 1 { "" } else { "s" }
                ),
            ));
        }
        Ok((title, f))
    }

    /// The blocks that came to rest on `id` during `life`, on the board now and gone.
    fn resting_on(&self, board: &str, id: &str, life: &Life) -> Vec<String> {
        let within = |seq: u64| life.from <= seq && seq < life.until;
        // each block that names it: the event that first did, until the block is removed
        let mut open: Vec<(&str, u64)> = Vec::new();
        let mut gone: Vec<String> = Vec::new();
        for e in self.events.iter().filter(|e| e.artifact == board) {
            if names(e, id) && !open.iter().any(|o| o.0 == e.id) {
                open.push((&e.id, e.seq));
            }
            if let (true, Some(i)) = (e.kind == "removed", open.iter().position(|o| o.0 == e.id)) {
                if within(open.remove(i).1) {
                    let was = e.value["was"].as_str().unwrap_or("removed");
                    gone.push(format!("{} {} · {was}", e.id, q(e.about["text"].as_str().unwrap_or(""))));
                }
            }
        }
        let mut out: Vec<String> = Vec::new();
        if let Ok(d) = self.st.load(board) {
            crate::doc::walk(&d.blocks, &mut |b, _, _| {
                // one no event tells of rests on what is there now
                let seq = open.iter().find(|o| o.0 == b.id).map(|o| o.1).unwrap_or(u64::MAX - 1);
                if b.strs("rests_on").iter().any(|r| r == id) && within(seq) {
                    out.push(format!("{} {}", b.id, q(b.s("text"))));
                }
            });
        }
        out.extend(gone.into_iter().rev());
        out
    }

    /// The files of the edits made for `board` that `of` picks, the latest first, a dozen named.
    fn files(&self, board: &str, of: impl Fn(&Edit) -> bool) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for old in [false, true] {
            let Ok(t) = std::fs::read_to_string(edits_path(self.st, old)) else { continue };
            for e in t.lines().rev().filter_map(|l| serde_json::from_str::<Edit>(l).ok()).filter(|e| e.board == board && of(e)) {
                let n = if e.rel.is_empty() { e.file } else { e.rel };
                if !out.contains(&n) {
                    out.push(n);
                }
            }
        }
        let more = out.len().saturating_sub(12);
        out.truncate(12);
        if more > 0 {
            out.push(format!("and {more} more"));
        }
        out
    }

    /// The files written while step `id` (saying `text`) was in progress.
    fn files_of(&self, board: &str, id: &str, text: Option<&str>) -> Vec<String> {
        self.files(board, |e| e.steps.iter().any(|s| s.id == id && text.is_none_or(|t| s.text == t)))
    }

    /// Who writes a block that a program keeps.
    fn keeper(&self, board: &str, b: &Block) -> Option<Fact> {
        let c = self.st.claims(board).into_iter().find(|c| crate::store::owns(&c.owns, &b.id))?;
        let what = match c.kind {
            "watch" => {
                let r = crate::watched::Registry::load(&self.st.dir());
                r.get(board, &b.id).map(|w| format!(", asking {} since {}", w.label(), self.when(&w.added))).unwrap_or_default()
            }
            _ => String::new(),
        };
        Some(fact("kept by", format!("{} {}{what}", c.kind, c.feed)))
    }

    /// A step as the heading of the facts under it.
    fn step(&self, e: &Edit, s: &Step) -> Vec<Fact> {
        let mut f = vec![fact("written for", format!("{}.{} {} · {}", e.board, s.id, q(&s.text), self.when(&e.at)))];
        let life = self.life(&e.board, &s.id, Which::Said(&s.text));
        let g = self.grounds(&e.board, &life);
        f.push(fact("rests on", if g.is_empty() { "nothing recorded".to_string() } else { g.join("\n") }));
        f
    }
}

/// A decision as a walk may cite it (`walk.rs`): what was asked, what was picked, and what that
/// turned down.
#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub name: String,
    pub question: String,
    pub answer: String,
    pub others: Vec<String>,
    pub at: String,
}

impl Record<'_> {
    fn pick(&self, board: &str, id: &str, which: Which) -> Option<Pick> {
        let life = self.life(board, id, which);
        let (answer, _, at) = self.answer(board, id, &life).filter(|_| life.field("type").as_deref() == Some("question"))?;
        let others = life.list("options").into_iter().filter(|o| *o != answer).collect();
        Some(Pick { name: format!("{board}.{id}"), question: life.field("text").unwrap_or_default(), answer, others, at })
    }
}

/// The pick `name` (`plan.Q1`) stands for, its question on the board or gone. `asked`: the
/// question's words, needed when the id was used for more than one. Refused when no answer is
/// recorded: a walk may not cite one nobody gave.
pub fn pick(st: &Store, name: &str, asked: Option<&str>) -> Result<Pick, String> {
    let r = Record { st, events: st.history_since(0), now: 0.0 };
    let (b, id) = name.split_once('.').ok_or_else(|| format!("decision {name:?}: write BOARD.ID, as plan.Q1"))?;
    let of = r.events.iter().filter(|e| e.artifact == b && e.id == id && matches!(e.kind.as_str(), "pick" | "answer"));
    let mut said: Vec<&str> = of.filter_map(|e| e.about["text"].as_str()).collect();
    said.dedup();
    if let (None, true) = (asked, said.len() > 1) {
        let all = said.iter().map(|t| q(t)).collect::<Vec<_>>().join(", ");
        return Err(format!("{name} was more than one question: {all}. Say which with \"asked\""));
    }
    let which = asked.map(Which::Said).unwrap_or(Which::Last);
    r.pick(b, id, which)
        .ok_or_else(|| format!("no answer to {name}{} is recorded (margin why {b} {id})", asked.map(|t| format!(" {}", q(t))).unwrap_or_default()))
}

/// The picks behind the steps set going while a change was made: `change` starts jj's change id,
/// `parent` is the commit a git change sits on.
pub fn picks_in(st: &Store, change: &str, parent: &str) -> Vec<Pick> {
    let r = Record { st, events: st.history_since(0), now: 0.0 };
    let mut out: Vec<Pick> = Vec::new();
    for e in r.events.iter().filter(|e| began_in(e, change, parent)) {
        for id in e.about["rests_on"].as_array().into_iter().flatten().filter_map(|q| q["id"].as_str()) {
            let Some(p) = r.pick(&e.artifact, id, Which::At(e.seq)) else { continue };
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// Did `e` set a step going while this change was being made? Only `doing` tells: a step is often
/// ticked just after its work was committed, and by then the repository is at the next change.
fn began_in(e: &Event, change: &str, parent: &str) -> bool {
    let at = &e.about["repo"];
    let hit = |k: &str, id: &str| !id.is_empty() && at[k].as_str().is_some_and(|x| x.starts_with(id));
    e.kind == "set-status" && e.value == "doing" && (hit("change", change) || hit("commit", parent))
}

/// Does event `e` say its block rested on `id`?
fn names(e: &Event, id: &str) -> bool {
    e.about["rests_on"].as_array().is_some_and(|a| a.iter().any(|r| r["id"] == id))
}

// ------------------------------------------------------------------ a line of code

/// The change a line came with.
struct Came {
    /// Its id, short, and its description. None: not committed yet.
    id: Option<(String, String)>,
    /// The full ids an event may name it by: jj's change, git's parent commit (HEAD while the
    /// line was being written).
    change: String,
    parent: String,
    /// When it was last written, in epoch seconds: no line in it is younger.
    at: f64,
}

const PATIENCE: Duration = Duration::from_secs(10);

/// Which change line `n` of `file` came with, asked of the repository, which is only read.
/// `line`: its text, so a jj tree changed since its last snapshot is not misread.
fn came(file: &Path, n: usize, line: &str) -> Result<Came, String> {
    let (vcs, root) = file.parent().and_then(crate::record::repo_root).ok_or("it is in no repository")?;
    let rel = file.strip_prefix(&root).map_err(|e| e.to_string())?.display().to_string();
    let none = || Came { id: None, change: String::new(), parent: String::new(), at: f64::MAX };
    if vcs == "jj" {
        let t = r#"commit.change_id() ++ " " ++ content"#;
        let base = ["--ignore-working-copy", "--no-pager", "--color=never"];
        let out = tool(&root, PATIENCE, "jj", &[&["file", "annotate"][..], &base, &["-T", t, &rel]].concat())?;
        let rows: Vec<(&str, &str)> = out.lines().filter_map(|l| l.split_once(' ')).collect();
        // the snapshot jj reads may be older than the file: the same text, nearest to the line
        let Some(i) = (0..rows.len()).filter(|i| rows[*i].1 == line).min_by_key(|i| i.abs_diff(n - 1)) else { return Ok(none()) };
        let change = rows[i].0.to_string();
        let t = r#"committer.timestamp().format("%s") ++ "\n" ++ description"#;
        let log = tool(&root, PATIENCE, "jj", &[&["log", "--no-graph"][..], &base, &["-r", &change, "-T", t]].concat())?;
        let (at, desc) = log.split_once('\n').unwrap_or((&log, ""));
        let id = Some((change.chars().take(8).collect(), desc.to_string()));
        return Ok(Came { id, change, parent: String::new(), at: at.trim().parse().unwrap_or(f64::MAX) });
    }
    let at = format!("{n},{n}");
    let out = tool(&root, PATIENCE, "git", &[crate::record::GIT, &["blame", "--porcelain", "-L", &at, "--", &rel]].concat())?;
    let sha = out.split_whitespace().next().unwrap_or("").to_string();
    if sha.is_empty() || sha.bytes().all(|b| b == b'0') {
        return Ok(none());
    }
    let log = tool(&root, PATIENCE, "git", &[crate::record::GIT, &["show", "-s", "--format=%P%n%ct%n%B", &sha]].concat())?;
    let (parent, rest) = log.split_once('\n').unwrap_or((&log, ""));
    let (at, desc) = rest.split_once('\n').unwrap_or((rest, ""));
    Ok(Came {
        id: Some((sha.chars().take(8).collect(), desc.to_string())),
        change: String::new(),
        parent: parent.split(' ').next().unwrap_or("").to_string(),
        at: at.trim().parse().unwrap_or(f64::MAX),
    })
}

/// A description without its trailers and at most a dozen lines.
fn described(d: &str) -> String {
    let l: Vec<&str> =
        d.trim().lines().filter(|l| !l.to_lowercase().starts_with("co-authored-by:") && !l.to_lowercase().starts_with("signed-off-by:")).collect();
    let t = l.join("\n");
    let t = t.trim();
    if t.lines().count() > 12 {
        format!("{}\n…", t.lines().take(12).collect::<Vec<_>>().join("\n"))
    } else {
        t.to_string()
    }
}

impl Record<'_> {
    /// The steps set going while the change a line came with was being made.
    fn in_change(&self, c: &Came) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for e in self.events.iter().filter(|e| began_in(e, &c.change, &c.parent)) {
            let s = format!("{}.{} {}", e.artifact, e.id, q(e.about["text"].as_str().unwrap_or("")));
            if !out.contains(&s) {
                out.push(s);
            }
        }
        out
    }

    fn about_line(&self, file: &Path, shown: &str, n: usize) -> Result<(String, Vec<Fact>), String> {
        let text = std::fs::read(file).map_err(|e| format!("{shown}: {e}"))?;
        let text = String::from_utf8_lossy(&text);
        let count = text.lines().count();
        let line = text.lines().nth(n.wrapping_sub(1)).ok_or_else(|| format!("{shown} has {count} lines, no line {n}"))?;
        let mut f = Vec::new();
        let edits = edits_of(self.st, file);
        let from = came(file, n, line);
        let edit = wrote(&edits, line, from.as_ref().map(|c| c.at).unwrap_or(f64::MAX));
        match edit {
            Some(e) if e.steps.is_empty() => {
                f.push(fact("written", format!("{} · with no step in progress on {}", self.when(&e.at), e.board)));
            }
            Some(e) => {
                for s in &e.steps {
                    f.extend(self.step(e, s));
                }
                if e.steps.len() > 1 {
                    f.push(fact("", "(these steps were all in progress: which one the line is for is not recorded)"));
                }
            }
            None => {}
        }
        let same = text.lines().filter(|l| l.trim() == line.trim()).count();
        if edit.is_some() && same > 1 {
            f.push(fact("", format!("(this line stands {same} times in the file: which of them was written then is not recorded)")));
        }
        match from {
            Ok(c) => {
                match &c.id {
                    Some((id, d)) if described(d).is_empty() => f.push(fact("change", format!("{id}, which has no description"))),
                    Some((id, d)) => f.push(fact("change", format!("{id} {}", described(d)))),
                    None => f.push(fact("change", "not committed yet")),
                }
                if edit.is_none() {
                    let steps = self.in_change(&c);
                    if !steps.is_empty() {
                        f.push(fact(
                            "same change",
                            format!("{}\n(set going during it; which one the line is for is not recorded)", steps.join("\n")),
                        ));
                    }
                }
            }
            Err(e) => f.push(fact("change", format!("unknown: {e}"))),
        }
        if edit.is_none() {
            let plain = if mark(line).is_none() { " (it says too little to be told from others: ask for a line beside it)" } else { "" };
            f.push(fact("step", format!("no record of which step it was written for{plain}")));
        }
        Ok((format!("{shown}:{n}  {}", line.trim()), f))
    }

    /// Who wrote to a file, step by step, the latest first.
    fn about_file(&self, file: &Path, shown: &str) -> (String, Vec<Fact>) {
        let mut f = Vec::new();
        let mut seen: Vec<(String, Step)> = Vec::new();
        for e in edits_of(self.st, file).iter().rev() {
            for s in &e.steps {
                if !seen.contains(&(e.board.clone(), s.clone())) && seen.len() < 8 {
                    seen.push((e.board.clone(), s.clone()));
                    f.extend(self.step(e, s));
                }
            }
        }
        if f.is_empty() {
            f.push(fact("step", "no record of a step that wrote to it; for a line: margin why FILE:LINE"));
        }
        (shown.to_string(), f)
    }

    /// A board: what it is for, and each decision and assumption on it.
    fn about_board(&self, d: &Doc) -> (String, Vec<Fact>) {
        let mut f = Vec::new();
        if !d.purpose.is_empty() {
            f.push(fact("for", d.purpose.clone()));
        }
        let mut seen: Vec<(String, u64)> = Vec::new();
        let (mut chosen, mut assumed) = (Vec::new(), Vec::new());
        let known = self.events.iter().filter(|e| e.artifact == d.id && matches!(e.kind.as_str(), "asked" | "pick" | "answer" | "assumed"));
        for e in known {
            let one = (e.id.clone(), self.life(&d.id, &e.id, Which::At(e.seq)).from);
            if e.about.is_null() || seen.contains(&one) {
                continue;
            }
            let line = self.ground(&d.id, &e.id, Which::At(e.seq));
            if e.kind == "assumed" { &mut assumed } else { &mut chosen }.push(line);
            seen.push(one);
        }
        for (k, v) in [("decided", chosen), ("assumed", assumed)] {
            if !v.is_empty() {
                f.push(fact(k, v.join("\n")));
            }
        }
        let off = self.files(&d.id, |e| e.steps.is_empty());
        if !off.is_empty() {
            f.push(fact("off plan", format!("{}\n(written while no step was in progress)", off.join("\n"))));
        }
        if f.is_empty() {
            f.push(fact("why", "no record: no purpose, no question and no assumption on it"));
        }
        (format!("{} {}", d.id, q(&d.title)), f)
    }
}

/// `margin why TARGET [ID]`, as text. `cwd`: where a relative path counts from.
pub fn answer(st: &Store, cwd: &Path, target: &str, id: Option<&str>, now: f64) -> Result<String, String> {
    let r = Record { st, events: st.history_since(0), now };
    if let Some(id) = id {
        if !st.exists(target) && !r.events.iter().any(|e| e.artifact == target) {
            return Err(st.missing(target));
        }
        return r.about_block(target, id).map(|(t, f)| print(&t, &f));
    }
    // a file first: it is there or it is not
    let (path, line) = match target.rsplit_once(':') {
        Some((p, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => (p, n.parse::<usize>().ok()),
        _ => (target, None),
    };
    let file = cwd.join(path);
    if file.is_file() {
        let file = std::fs::canonicalize(&file).unwrap_or(file);
        let (t, f) = match line {
            Some(n) => r.about_line(&file, path, n)?,
            None => r.about_file(&file, path),
        };
        return Ok(print(&t, &f));
    }
    if line.is_some() || path.contains('/') {
        return Err(format!("no file {path} here"));
    }
    if st.exists(target) {
        let (t, f) = r.about_board(&st.load(target)?);
        return Ok(print(&t, &f));
    }
    if let Some((b, id)) = target.split_once('.').filter(|(b, _)| st.exists(b)) {
        return r.about_block(b, id).map(|(t, f)| print(&t, &f));
    }
    // an id alone, when one board has it
    let on: Vec<String> = st.list().into_iter().filter(|d| d.find(target).is_some()).map(|d| d.id).collect();
    match on.as_slice() {
        [b] => r.about_block(b, target).map(|(t, f)| print(&t, &f)),
        [] => Err(format!("{target:?} is no file here, no board and no component: margin why FILE:LINE, or margin why BOARD ID")),
        _ => Err(format!("{target:?} is on {}: margin why BOARD {target}", on.join(", "))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Op;
    use crate::store::tests::temp_store;
    use serde_json::json;

    fn set(s: &Store, id: &str, field: &str, value: Value) {
        s.patch("plan", &[Op::Set { id: id.into(), field: field.into(), value }], None).unwrap();
    }

    fn put(s: &Store, blocks: Value) {
        let d = serde_json::from_value(json!({"id": "plan", "blocks": blocks})).unwrap();
        s.put(d, None).unwrap();
    }

    /// A store where a question was picked against the suggestion, a claim struck with a reason,
    /// a step resting on both written into a file, and all of it taken off the board.
    fn told() -> (Store, PathBuf) {
        let s = temp_store();
        let doc = json!({"id": "plan", "title": "the queue", "purpose": "no job runs twice", "blocks": [
            {"type": "question", "id": "Q1", "text": "Key jobs by what?", "options": ["hash", "caller id"], "suggest": "caller id", "why": "retries keep the id"},
            {"type": "claim", "id": "A1", "text": "one consumer"},
            {"type": "todo", "id": "t1", "text": "Drop duplicates", "rests_on": ["Q1", "A1"]},
            {"type": "todo", "id": "t2", "text": "Log it"}]});
        s.put(serde_json::from_value(doc).unwrap(), None).unwrap();
        s.decide("plan", "Q1", "pick", json!("hash"), "key", None).unwrap();
        s.decide("plan", "A1", "strike", json!(true), "select", Some("there are two".into())).unwrap();
        let f = s.home.join("src/q.rs");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "// by hand\nlet key = hash(&job);\n}\n").unwrap();
        set(&s, "t1", "status", json!("doing"));
        note_edit(&s, "plan", &f, &["let key = hash(&job);", "}"]).unwrap();
        s.patch("plan", &[Op::Rm { id: "Q1".into() }, Op::Rm { id: "A1".into() }, Op::Rm { id: "t1".into() }], None).unwrap();
        (s, f)
    }

    fn why(s: &Store, target: &str, id: Option<&str>) -> String {
        answer(s, &s.home, target, id, crate::util::epoch_now()).unwrap()
    }

    /// The case the command is for: everything that led to a line has left the board, and the
    /// line still says what it was written for, what was picked and over what.
    #[test]
    fn a_line_answers_with_the_decision_behind_it_after_the_board_moved_on() {
        let (s, f) = told();
        let said = why(&s, "src/q.rs:2", None);
        for w in [
            "written for  plan.t1 “Drop duplicates”",
            "Q1 “Key jobs by what?” → hash (",
            "caller id was suggested",
            "A1 “one consumer” · struck by",
            ": “there are two”",
        ] {
            assert!(said.contains(w), "{w}: {said}");
        }
        // moved, indented and with lines above it, it is the same line
        std::fs::write(&f, "// more\n\n    let key = hash(&job);\n").unwrap();
        assert!(why(&s, "src/q.rs:3", None).contains("written for  plan.t1"));
        // the store holds no code
        assert!(!std::fs::read_to_string(edits_path(&s, false)).unwrap().contains("hash(&job)"));
        std::fs::remove_dir_all(&s.home).ok();
    }

    /// No record means it says so: a line by hand, a brace, a line that stands twice, a step
    /// resting on nothing, an id that never was.
    #[test]
    fn what_is_not_recorded_is_said_and_never_guessed() {
        let (s, f) = told();
        for l in ["src/q.rs:1", "src/q.rs:3"] {
            let said = why(&s, l, None);
            assert!(said.contains("no record of which step") && !said.contains("t1"), "{l}: {said}");
        }
        assert!(why(&s, "src/q.rs:3", None).contains("says too little"));
        std::fs::write(&f, "let key = hash(&job);\nlet key = hash(&job);\n").unwrap();
        assert!(why(&s, "src/q.rs:1", None).contains("stands 2 times"));
        assert!(why(&s, "plan", Some("t2")).contains("no record: nothing says what it rests on"));
        let no = |t: &str, id| answer(&s, &s.home, t, id, 0.0).unwrap_err();
        assert!(no("plan", Some("t9")).contains("no record of one"));
        assert!(no("src/q.rs:9", None).contains("2 lines, no line 9") && no("src/none.rs:1", None).contains("no file"));
        // an edit made while nothing was in progress says that
        note_edit(&s, "plan", &f, &["let aside = true;"]).unwrap();
        std::fs::write(&f, "let aside = true;\n").unwrap();
        assert!(why(&s, "src/q.rs:1", None).contains("with no step in progress on plan"));
        let board = why(&s, "plan", None);
        assert!(board.contains("off plan  ") && board.contains("src/q.rs"), "{board}");
        std::fs::remove_dir_all(&s.home).ok();
    }

    /// `Q1` is every board's first question, again and again: each step keeps the one it had.
    #[test]
    fn an_id_used_again_does_not_answer_for_the_old_one() {
        let (s, _) = told();
        put(
            &s,
            json!([{"type": "question", "id": "Q1", "text": "Which log?", "options": ["file", "journal"]},
            {"type": "todo", "id": "t1", "text": "Another step"}]),
        );
        let now = why(&s, "plan", Some("Q1"));
        assert!(now.contains("Which log?") && now.contains("nothing yet") && !now.contains("hash"), "{now}");
        assert!(!why(&s, "plan", Some("t1")).contains("Q1"));
        assert!(why(&s, "src/q.rs:2", None).contains("“Key jobs by what?” → hash"));
        let board = why(&s, "plan", None);
        assert!(board.contains("Key jobs by what?” → hash") && board.contains("Which log?” · no answer recorded"), "{board}");
        std::fs::remove_dir_all(&s.home).ok();
    }

    /// A store from before the log kept words: an old pick on `Q1` is not shown as the answer to
    /// whatever `Q1` is now, and nothing fails for want of a file.
    #[test]
    fn an_older_store_answers_with_what_it_has() {
        let s = temp_store();
        put(&s, json!([]));
        let e = json!({"v": 1, "seq": 1, "at": "2026-11-01T10:00:00Z", "artifact": "plan", "id": "Q1", "kind": "pick", "value": "zebra", "by": "you", "via": "key", "rev": 1});
        std::fs::write(s.dir().join("events.jsonl"), format!("{e}\n")).unwrap();
        assert!(answer(&s, &s.home, "plan", Some("Q1"), 0.0).unwrap_err().contains("before the log kept words"));
        put(&s, json!([{"type": "question", "id": "Q1", "text": "new?", "options": ["a", "b"]}]));
        let said = why(&s, "plan", Some("Q1"));
        assert!(said.contains("nothing yet") && said.contains("1 event on this id") && !said.contains("zebra"), "{said}");
        std::fs::remove_dir_all(&s.home).ok();
    }

    /// The change a line came with, from git: its message, without trailers; and an uncommitted
    /// line is said to be one.
    #[test]
    fn a_committed_line_brings_its_change() {
        let (s, f) = told();
        let git = |args: &[&str]| tool(&s.home, Duration::from_secs(20), "git", args);
        if git(&["init", "-q", "."]).is_err() {
            return; // no git here
        }
        let id = ["-c", "user.name=a", "-c", "user.email=a@b", "-c", "commit.gpgsign=false"];
        git(&["add", "src"]).unwrap();
        git(&[&id[..], &["commit", "-qm", "Drop duplicates\n\nRetries came with new ids.\n\nCo-Authored-By: x <x@y>"]].concat()).unwrap();
        std::fs::write(&f, "// by hand\nlet key = hash(&job);\nlet later = 1;\n").unwrap();
        let said = why(&s, "src/q.rs:1", None);
        assert!(said.contains("Retries came with new ids.") && !said.contains("Co-Authored"), "{said}");
        assert!(why(&s, "src/q.rs:3", None).contains("not committed yet"));
        std::fs::remove_dir_all(&s.home).ok();
    }
    /// What rested on the first `Q1` is not said to rest on the second, whichever is asked about,
    /// and a walk must say which of them it cites.
    #[test]
    fn each_use_of_an_id_carries_its_own() {
        let (s, _) = told();
        put(
            &s,
            json!([{"type": "question", "id": "Q1", "text": "Which log?", "options": ["file", "journal"]},
            {"type": "bullet", "id": "r1", "text": "Log to a file", "rests_on": ["Q1"]}]),
        );
        let now = why(&s, "plan", Some("Q1"));
        assert!(now.contains("carries  r1") && !now.contains("Drop duplicates"), "{now}");
        assert_eq!(pick(&s, "plan.Q1", Some("Key jobs by what?")).unwrap().answer, "hash");
        assert!(pick(&s, "plan.Q1", Some("Which log?")).unwrap_err().contains("no answer to plan.Q1 “Which log?”"));
        s.decide("plan", "Q1", "pick", json!("file"), "key", None).unwrap();
        assert!(pick(&s, "plan.Q1", None).unwrap_err().contains("more than one question"));
        // reworded before it was picked, it is still one question on the board's own list
        put(&s, json!([{"type": "question", "id": "Q2", "text": "one?", "options": ["a", "b"]}]));
        set(&s, "Q2", "text", json!("two?"));
        s.decide("plan", "Q2", "pick", json!("a"), "key", None).unwrap();
        assert_eq!(why(&s, "plan", None).matches("Q2").count(), 1);
        std::fs::remove_dir_all(&s.home).ok();
    }

    /// Beside each other in time or name is not a reason: a step ticked after its commit is not of
    /// the next change, a file of the same name in another repository is another file, and a line
    /// committed before an edit was not written by it.
    #[test]
    fn what_only_looks_alike_is_not_a_record() {
        let e = |v: &str, commit: &str| -> Event {
            let about = json!({"text": "x", "repo": {"vcs": "git", "commit": commit}});
            serde_json::from_value(json!({"v": 1, "seq": 1, "at": "2026-12-21T10:00:00Z", "artifact": "p", "id": "t1", "kind": "set-status", "value": v, "by": "claude", "via": "cli", "rev": 1, "about": about})).unwrap()
        };
        assert!(began_in(&e("doing", "aaa"), "", "aaa"));
        assert!(!began_in(&e("done", "bbb"), "", "bbb") && !began_in(&e("doing", "aaa"), "", ""));

        let edit = |at: &str| Edit { at: at.into(), lines: vec![mark("let a = 1;").unwrap()], ..Edit::default() };
        let edits = [edit("2026-01-01T00:00:00Z"), edit("2026-12-01T00:00:00Z")];
        let by = |t: &str| wrote(&edits, " let a = 1;", crate::util::parse_rfc3339(t).unwrap()).map(|e| e.at.as_str());
        assert_eq!((by("2025-06-01T00:00:00Z"), by("2026-06-01T00:00:00Z")), (None, Some("2026-01-01T00:00:00Z")));

        let s = temp_store();
        put(&s, json!([{"type": "todo", "id": "t1", "text": "x"}]));
        let (a, b) = (s.home.join("a"), s.home.join("a/sub"));
        for r in [&a, &b] {
            std::fs::create_dir_all(r.join(".git")).unwrap();
            std::fs::write(r.join("lib.rs"), "let a = 1;\n").unwrap();
        }
        note_edit(&s, "plan", &b.join("lib.rs"), &["let a = 1;"]).unwrap();
        assert_eq!((edits_of(&s, &a.join("lib.rs")).len(), edits_of(&s, &b.join("lib.rs")).len()), (0, 1));
        // a worktree of the same repository is the same file
        let w = s.home.join("w");
        std::fs::create_dir_all(b.join(".git/worktrees/w")).unwrap();
        std::fs::create_dir_all(&w).unwrap();
        std::fs::write(b.join(".git/worktrees/w/commondir"), "../..\n").unwrap();
        std::fs::write(w.join(".git"), format!("gitdir: {}\n", b.join(".git/worktrees/w").display())).unwrap();
        std::fs::write(w.join("lib.rs"), "").unwrap();
        assert_eq!(edits_of(&s, &w.join("lib.rs")).len(), 1);
        std::fs::remove_dir_all(&s.home).ok();
    }
}
