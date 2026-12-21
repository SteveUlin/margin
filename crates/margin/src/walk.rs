//! A walk: one change explained in the order a reader needs, as an ordinary board.
//!
//! The writer sends a short story (`Story`: a gist, beats, the code worth reading); margin puts the
//! beats in reading order, takes the facts (files, counts, code) from version control, and decides
//! each beat's provenance itself. A beat that cites a note of the trail, a pick in the
//! event log or a sentence of the change's own message was recorded; a reason that cites neither is drawn as `rebuilt`; a citation
//! that is not there is refused. What the walk does not tell is named
//! at the end. So a walk cannot pass a reason made up afterwards for one that was held at the time.

use crate::diffblock;
use crate::doc::Block;
use crate::store::Store;
use crate::trail::{self, Note};
use crate::why::Pick;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The beats in the order a walk tells them, whatever order they came in. `later` is what was
/// learned after the change was made.
const ORDER: &[&str] = &["before", "after", "tried", "rejected", "proof", "surprise", "open", "later"];
/// Beats that say what someone thought. A diff cannot show these, so without a source they are
/// drawn as rebuilt.
const THOUGHT: &[&str] = &["tried", "rejected", "surprise"];
/// Words of prose past which a walk is warned about, and past which it is refused.
const WORDS_WARN: usize = 220;
const WORDS_MAX: usize = 320;
/// Characters a beat's header has for its title and the word at its right in a pane of 46, the
/// narrowest a walk is written for (a word takes at least 5: a section draws no shorter room),
/// and the ones a code section's `say` has, two cells further in.
const HEAD_CELLS: usize = 38;
const SAY_CELLS: usize = 37;
/// Words in one beat past which it is warned about.
const BEAT_WARN: usize = 45;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Story {
    /// a jj revset or a git revision naming one change
    pub change: String,
    pub title: String,
    pub gist: String,
    #[serde(default)]
    pub trail: Option<String>,
    #[serde(default)]
    pub beats: Vec<Beat>,
    #[serde(default)]
    pub code: Vec<Code>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Beat {
    pub beat: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub known: Option<String>,
    /// numbers of the trail's notes this beat rests on
    #[serde(default)]
    pub from: Vec<usize>,
    /// words of the change's message or of a line it adds or removes, exactly
    #[serde(default)]
    pub quote: Option<String>,
    /// the change `quote` is in, when it is another one
    #[serde(default, rename = "in")]
    pub within: Option<String>,
    /// a pick margin recorded, `plan.Q1`: what it turned down is a `rejected` beat with a source
    #[serde(default)]
    pub decision: Option<String>,
    /// the words of that question: its id may have been another question's before or since
    #[serde(default)]
    pub asked: Option<String>,
    /// what was run just now, for `known: ran` with no note
    #[serde(default)]
    pub cmd: Option<String>,
    /// components drawn above the text: a strip, a table, a graph
    #[serde(default)]
    pub show: Vec<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Code {
    pub file: String,
    /// new-file lines, `128-135`; the whole file's change without it
    #[serde(default)]
    pub lines: Option<String>,
    pub say: String,
}

/// Read a story. A key that starts with `_` is a remark for the writer (`draft` leaves some) and
/// is dropped at any depth.
pub fn parse(s: &str) -> Result<Story, String> {
    fn strip(v: &mut Value) {
        match v {
            Value::Object(m) => {
                m.retain(|k, _| !k.starts_with('_'));
                m.values_mut().for_each(strip);
            }
            Value::Array(a) => a.iter_mut().for_each(strip),
            _ => {}
        }
    }
    let mut v: Value = serde_json::from_str(s).map_err(|e| format!("the story is not JSON: {e}"))?;
    strip(&mut v);
    serde_json::from_value(v).map_err(|e| format!("the story: {e} (margin help walks)"))
}

/// One changed file: its path, its added and removed lines, and where its changes are in the new
/// file, near ones joined.
#[derive(Debug, Clone, PartialEq)]
pub struct Changed {
    pub path: String,
    pub adds: usize,
    pub dels: usize,
    pub hunks: Vec<(usize, usize)>,
}

/// The files of a git-format diff with no context lines.
fn changed(diff: &str) -> Vec<Changed> {
    let mut out: Vec<Changed> = Vec::new();
    // the lines a hunk still holds: its text may itself look like a header (`--- x`)
    let (mut old, mut new) = (0usize, 0usize);
    for l in diff.lines() {
        if old + new > 0 {
            let Some(f) = out.last_mut() else { continue };
            match l.as_bytes().first() {
                Some(b'+') => (new, f.adds) = (new.saturating_sub(1), f.adds + 1),
                Some(b'-') => (old, f.dels) = (old.saturating_sub(1), f.dels + 1),
                Some(b'\\') => {}
                _ => (old, new) = (old.saturating_sub(1), new.saturating_sub(1)),
            }
        } else if let Some(r) = l.strip_prefix("diff --git ") {
            // the new name: after the last ` b/` (an added binary file has no +++ line)
            let path = r.rsplit_once(" b/").map(|x| x.1).unwrap_or(r).trim_end_matches('"');
            out.push(Changed { path: path.into(), adds: 0, dels: 0, hunks: vec![] });
        } else if let Some(r) = l.strip_prefix("@@ -") {
            let span = |s: &str| -> (usize, usize) {
                let (a, n) = s.split_once(',').unwrap_or((s, "1"));
                (a.parse().unwrap_or(0), n.parse().unwrap_or(0))
            };
            let mut it = r.split(' ');
            old = span(it.next().unwrap_or("")).1;
            let (at, n) = span(it.next().unwrap_or("").trim_start_matches('+'));
            new = n;
            let (a, b) = (at.max(1), (at + n.max(1) - 1).max(1));
            if let Some(f) = out.last_mut() {
                match f.hunks.last_mut() {
                    Some(h) if a <= h.1 + 8 => h.1 = b,
                    _ => f.hunks.push((a, b)),
                }
            }
        }
    }
    out
}

/// The text a diff adds and removes, without the marks a comment's lines start with, so that a
/// sentence of a comment is found whatever its line breaks.
fn said(diff: &str) -> String {
    let lines = diff.lines().filter(|l| !l.starts_with("+++") && !l.starts_with("---")).filter_map(|l| l.strip_prefix(['+', '-']));
    lines.map(|l| l.trim_start().trim_start_matches(['/', '!', '#', '*', ';']).trim()).collect::<Vec<_>>().join(" ")
}

/// The repository a change is read from: jj when there is a `.jj`, else git.
pub struct Repo {
    root: PathBuf,
    jj: bool,
}

/// What version control says of one change.
#[derive(Debug, Clone)]
pub struct Facts {
    /// the id a reader can type
    pub id: String,
    pub message: String,
    /// when it was last written, in epoch seconds: what was decided later did not shape it
    pub at: f64,
    pub files: Vec<Changed>,
    /// the added and removed lines, comment marks taken off: what a quote is looked up in after
    /// the message
    pub lines: String,
}

impl Repo {
    pub fn find(from: &Path) -> Result<Repo, String> {
        let (vcs, root) = crate::record::repo_root(from).ok_or_else(|| format!("{}: not inside a jj or git repository", from.display()))?;
        Ok(Repo { root, jj: vcs == "jj" })
    }

    fn run(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        let bin = if self.jj { "jj" } else { "git" };
        let own: &[&str] = if self.jj { &[] } else { crate::record::GIT };
        let o = Command::new(bin).args(own).args(args).current_dir(&self.root).output().map_err(|e| format!("{bin}: {e}"))?;
        match o.status.success() {
            true => Ok(o.stdout),
            false => Err(format!("{bin}: {}", String::from_utf8_lossy(&o.stderr).lines().find(|l| !l.trim().is_empty()).unwrap_or("failed").trim())),
        }
    }

    fn text(&self, args: &[&str]) -> Result<String, String> {
        self.run(args).map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    /// The short id, the time (epoch seconds; none: still being made) and the message of the one
    /// change `rev` names.
    fn log(&self, rev: &str) -> Result<(String, f64, String), String> {
        if rev.starts_with('-') {
            return Err(format!("{rev:?} names no change"));
        }
        let s = match self.jj {
            true => {
                self.text(&["log", "--no-graph", "--color", "never", "-r", rev, "-T", "change_id.short(8) ++ \"\\n\" ++ if(current_working_copy, \"\", committer.timestamp().format(\"%s\")) ++ \"\\n\" ++ description ++ \"\\0\""])?
            }
            false => self.text(&["log", "--no-walk", "--format=%h%n%ct%n%B%x00", rev, "--"])?,
        };
        let mut all = s.split('\0').map(|x| x.trim_start_matches('\n')).filter(|x| !x.trim().is_empty());
        match (all.next(), all.next()) {
            (Some(x), None) => {
                let mut l = x.splitn(3, '\n');
                let mut part = || l.next().unwrap_or("").trim().to_string();
                let (id, at) = (part(), part().parse().unwrap_or(f64::MAX));
                Ok((id, at, part()))
            }
            (None, _) => Err(format!("{rev:?} names no change")),
            _ => Err(format!("{rev:?} names more than one change; a walk is about one")),
        }
    }

    pub fn facts(&self, rev: &str) -> Result<Facts, String> {
        let (id, at, message) = self.log(rev)?;
        let diff = match self.jj {
            true => self.text(&["diff", "--git", "--context", "0", "--color", "never", "-r", rev])?,
            false => self.text(&[
                "show",
                "--format=",
                "--unified=0",
                "--no-color",
                "--no-ext-diff",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "--first-parent",
                rev,
                "--",
            ])?,
        };
        Ok(Facts { id, message, at, files: changed(&diff), lines: said(&diff) })
    }

    /// A file before and after the change; empty where it did not exist.
    fn sides(&self, rev: &str, file: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
        let at = |r: String| match self.jj {
            true => self.run(&["file", "show", "-r", &r, &format!("root:{}", json!(file))]),
            false => self.run(&["show", &format!("{r}:{file}")]),
        };
        let (old, new) = match self.jj {
            true => (at(format!("({rev})-")), at(rev.into())),
            false => (at(format!("{rev}^")), at(rev.into())),
        };
        if let (Err(_), Err(e)) = (&old, &new) {
            return Err(e.clone());
        }
        Ok((old.unwrap_or_default(), new.unwrap_or_default()))
    }

    /// A file's change as a diff block, cut to the new file's lines `a..=b`.
    fn code(&self, id: &str, rev: &str, file: &str, lines: Option<(u64, u64)>) -> Result<Block, String> {
        let (old, new) = self.sides(rev, file)?;
        let tmp = std::env::temp_dir().join(format!("margin-walk-{}-{id}", std::process::id()));
        let name = Path::new(file).file_name().unwrap_or_default();
        let put = |side: &str, bytes: &[u8]| -> Result<String, String> {
            let p = tmp.join(side).join(name);
            std::fs::create_dir_all(p.parent().unwrap()).and_then(|_| std::fs::write(&p, bytes)).map_err(|e| format!("{}: {e}", p.display()))?;
            Ok(p.to_string_lossy().into_owned())
        };
        let b = put("a", &old).and_then(|a| diffblock::compute(id, &a, &put("b", &new)?, Some(file), 2));
        let _ = std::fs::remove_dir_all(&tmp);
        let mut b = b?;
        if let Some(r) = lines {
            cut(&mut b, r).map_err(|e| format!("{file}: {e}"))?;
        }
        Ok(b)
    }
}

/// Keep a diff block's rows from the first one in the new file's lines `a..=b` to the last, with
/// the removed lines between them.
fn cut(b: &mut Block, (a, z): (u64, u64)) -> Result<(), String> {
    let rows = b.f.get("rows").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let within = |r: &Value| r["r"].as_u64().is_some_and(|n| n >= a && n <= z);
    let mut from = rows.iter().position(within).ok_or_else(|| format!("no change in lines {a}-{z}"))?;
    let mut to = rows.iter().rposition(within).unwrap_or(from);
    // removed lines have no new number: those touching the range belong to it
    let gone = |r: &Value| r["l"].is_u64() && r["r"].is_null();
    while from > 0 && gone(&rows[from - 1]) {
        from -= 1;
    }
    while to + 1 < rows.len() && gone(&rows[to + 1]) {
        to += 1;
    }
    let kept = &rows[from..=to];
    let count = |k: &str| kept.iter().filter(|r| r[k].is_array()).count();
    let (adds, dels) = (count("rc"), count("lc"));
    if adds + dels == 0 {
        return Err(format!("no change in lines {a}-{z}"));
    }
    b.f.insert("adds".into(), json!(adds));
    b.f.insert("dels".into(), json!(dels));
    b.f.insert("rows".into(), json!(kept));
    Ok(())
}

fn range(s: &str) -> Result<(u64, u64), String> {
    let (a, b) = s.split_once('-').unwrap_or((s, s));
    match (a.trim().parse(), b.trim().parse()) {
        (Ok(a), Ok(b)) if a <= b => Ok((a, b)),
        _ => Err(format!("lines {s:?}: write 128-135")),
    }
}

/// Text as its words, for finding a quote whatever its line breaks.
fn squeeze(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn chars(s: &str) -> usize {
    s.trim().chars().count()
}

fn words(s: &str) -> usize {
    s.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).count()
}

/// Where a beat comes from, decided from what it cites.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Source {
    /// a note taken while the change was made
    Noted,
    /// an answer the person gave, in the event log
    Picked,
    /// a sentence of a change's message
    Message,
    /// a line the change adds or removes: a comment, a test's name
    Diff,
    /// nothing written down
    None,
}

/// A beat's word at the right of its header and that word's tone.
fn warrant(b: &Beat, source: Source, known: Option<&str>) -> (&'static str, &'static str) {
    if source == Source::None && THOUGHT.contains(&b.beat.as_str()) {
        return ("rebuilt", "grey");
    }
    match known {
        Some("ran") => ("ran", "green"),
        Some("read") => ("read", "blue"),
        Some("argued") => ("argued, not run", "yellow"),
        _ => match source {
            Source::Picked => ("your pick", "purple"),
            Source::Message => ("message", "grey"),
            Source::Diff => ("diff", "grey"),
            _ => ("", "grey"),
        },
    }
}

/// Check what a beat cites, and find its source and how it is known.
fn source(b: &Beat, notes: &[Note], pick: Option<&Pick>, f: &Facts) -> Result<(Source, Option<String>), String> {
    let at = format!("beat {} {:?}", b.beat, b.title);
    if let Some(k) = &b.known {
        if !trail::KNOWN.contains(&k.as_str()) {
            return Err(format!("{at}: known {k:?} is none of {}", trail::KNOWN.join(" ")));
        }
    }
    let mut cited = Vec::new();
    for n in &b.from {
        cited.push(notes.iter().find(|x| x.n == *n).ok_or_else(|| format!("{at}: from {n}, and the trail has {} notes", notes.len()))?);
    }
    // a reason must rest on a note of a reason: a `before` note is no record of an alternative
    let turned = |s: &str| matches!(s, "tried" | "rejected");
    let same = |x: &&&Note| x.beat == b.beat || (turned(&x.beat) && turned(&b.beat));
    if THOUGHT.contains(&b.beat.as_str()) && !cited.is_empty() && !cited.iter().any(|x| same(&x)) {
        return Err(format!("{at}: from {:?}, and none of those notes is a {} note", b.from, b.beat));
    }
    let quote = b.quote.as_ref().filter(|q| !q.trim().is_empty());
    let mut quoted = Source::None;
    if let Some(q) = quote {
        quoted = match squeeze(q) {
            q if squeeze(&f.message).contains(&q) => Source::Message,
            q if squeeze(&f.lines).contains(&q) => Source::Diff,
            _ => return Err(format!("{at}: neither the message of {} nor a line it adds or removes says {q:?}", f.id)),
        };
    }
    // a reason noted once the change had landed is a reconstruction like any other
    let late = THOUGHT.contains(&b.beat.as_str()) && cited.iter().all(|x| trail::after_landing(notes, x.n));
    // a pick says which options were turned down and nothing else a reason could rest on
    if pick.is_some() && THOUGHT.contains(&b.beat.as_str()) && b.beat != "rejected" {
        return Err(format!("{at}: a decision records what was turned down; it is a source for a rejected beat"));
    }
    let landed = notes.iter().find(|x| x.beat == "landed").map(|x| x.t.as_str());
    // picked once the change was made, it did not shape it (a second for clocks cut to one)
    let made = |p: &Pick| crate::util::parse_rfc3339(&p.at).is_none_or(|t| t <= f.at + 1.0);
    let picked = pick.is_some_and(|p| made(p) && landed.is_none_or(|t| p.at.as_str() <= t));
    let src = match (cited.is_empty() || late, picked) {
        (false, _) => Source::Noted,
        (_, true) => Source::Picked,
        _ => quoted,
    };
    let known = b.known.clone().or_else(|| cited.iter().find_map(|x| x.known.clone()));
    if b.beat == "proof" && known.is_none() {
        return Err(format!("{at}: say how it is known: known ran (what a note or a quote says was run), read or argued"));
    }
    if known.as_deref() == Some("ran") && src == Source::None && b.cmd.is_none() && cited.iter().all(|x| x.cmd.is_none()) {
        return Err(format!("{at}: known ran needs a source: from (a note), quote (the message) or cmd (what you ran now)"));
    }
    Ok((src, known))
}

/// A walk ready to write: the board as an envelope, and what its writer should hear.
pub struct Walk {
    pub doc: Value,
    pub warnings: Vec<String>,
    pub words: usize,
}

fn section(id: &str, title: String, note: (&str, &str), children: Vec<Value>) -> Value {
    let mut v = json!({"type": "section", "id": id, "title": title, "tone": "fg", "count": false, "children": children});
    if !note.0.is_empty() {
        v["note"] = json!(note.0);
        v["note_tone"] = json!(note.1);
    }
    v
}

/// The line under the title: the change's id and its files with their counts.
fn meta(f: &Facts) -> String {
    let short = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
    let (a, d) = f.files.iter().fold((0, 0), |(a, d), x| (a + x.adds, d + x.dels));
    match f.files.len() {
        0 => format!("{} · no files", f.id),
        1..=3 => f.files.iter().fold(f.id.clone(), |s, x| format!("{s} · {} +{} −{}", short(&x.path), x.adds, x.dels)),
        n => format!("{} · {n} files +{a} −{d}", f.id),
    }
}

/// The text a component draws, near enough to count its words.
fn drawn_words(v: &Value) -> usize {
    match v {
        Value::Object(m) => m.iter().map(|(k, v)| if matches!(k.as_str(), "type" | "id" | "tone" | "look") { 0 } else { drawn_words(v) }).sum(),
        Value::Array(a) => a.iter().map(drawn_words).sum(),
        Value::String(s) => words(s),
        _ => 0,
    }
}

/// Build the board of `story` from its facts and notes. `other` finds another change's facts,
/// `pick` a recorded decision, `code` a file's change as a block.
pub fn build(
    story: &Story,
    f: &Facts,
    notes: &[Note],
    other: &dyn Fn(&str) -> Result<Facts, String>,
    pick: &dyn Fn(&str, Option<&str>) -> Result<Pick, String>,
    code: &dyn Fn(&str, &str, Option<(u64, u64)>) -> Result<Block, String>,
) -> Result<Walk, String> {
    let mut warnings = Vec::new();
    let mut count = words(&story.gist);
    if story.title.trim().is_empty() || story.gist.trim().is_empty() {
        return Err("a walk starts with its title and its gist: what was wrong or missing, and what is true now".into());
    }
    let unfinished = |s: &str| s.trim_start().starts_with("TODO");
    if unfinished(&story.title)
        || unfinished(&story.gist)
        || story.beats.iter().any(|b| unfinished(&b.text))
        || story.code.iter().any(|c| unfinished(&c.say))
    {
        return Err("the story still holds a TODO of the draft: write it, or delete its beat".into());
    }
    let mut blocks = vec![
        // the pane's title line cuts a long title, so the walk opens with the whole of it
        json!({"type": "text", "id": "title", "text": format!("**{}**", story.title.trim())}),
        json!({"type": "text", "id": "gist", "text": story.gist}),
        json!({"type": "text", "id": "meta", "text": meta(f), "style": "dim"}),
    ];

    let mut beats: Vec<(usize, &Beat)> = Vec::new();
    for b in &story.beats {
        let o = ORDER.iter().position(|x| *x == b.beat).ok_or_else(|| format!("beat {:?} is none of {}", b.beat, ORDER.join(" ")))?;
        beats.push((o, b));
    }
    beats.sort_by_key(|x| x.0);
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let (mut noted, mut picked) = (false, false);
    for (_, b) in &beats {
        if b.text.trim().is_empty() && b.show.is_empty() {
            return Err(format!("beat {} {:?} says nothing: give it text or show", b.beat, b.title));
        }
        let within = b.within.as_deref().map(other).transpose()?;
        let p = b.decision.as_deref().map(|n| pick(n, b.asked.as_deref())).transpose().map_err(|e| format!("beat {} {:?}: {e}", b.beat, b.title))?;
        let (src, known) = source(b, notes, p.as_ref(), within.as_ref().unwrap_or(f))?;
        noted |= src == Source::Noted;
        picked |= src == Source::Picked;
        let n = seen.entry(&b.beat).or_default();
        *n += 1;
        let id = if *n == 1 { b.beat.clone() } else { format!("{}-{n}", b.beat) };
        let mut kids = Vec::new();
        for (i, v) in b.show.iter().enumerate() {
            let mut v = v.clone();
            let m = v.as_object_mut().ok_or_else(|| format!("beat {id}: show is a list of components, {{\"type\": …}}"))?;
            m.entry("id").or_insert_with(|| json!(format!("{id}-s{}", i + 1)));
            count += drawn_words(&v);
            kids.push(v);
        }
        if !b.text.trim().is_empty() {
            kids.push(json!({"type": "text", "id": format!("{id}-t"), "text": b.text}));
            let w = words(&b.text);
            count += w;
            if w > BEAT_WARN {
                warnings.push(format!("beat {id} is {w} words; {BEAT_WARN} is long for one beat"));
            }
        }
        // what was run, where the claim rests on it
        let cmd = b.cmd.clone().or_else(|| notes.iter().filter(|x| b.from.contains(&x.n)).find_map(|x| x.cmd.clone()));
        if let Some(c) = cmd.filter(|_| b.beat == "proof") {
            kids.push(json!({"type": "text", "id": format!("{id}-cmd"), "text": format!("$ {c}"), "style": "dim"}));
        }
        // the decision in its own words: an id is used again, and the reader sees which one this is
        if let Some(p) = &p {
            kids.push(json!({"type": "text", "id": format!("{id}-pick"), "text": format!("{} → {}", p.question, p.answer), "style": "dim"}));
        }
        let title = format!("{} {}", b.beat.to_uppercase(), b.title.trim());
        let word = warrant(b, src, known.as_deref());
        if word.0 == "rebuilt" {
            warnings.push(format!(
                "beat {id} cites no note, pick or quote from the time, so it is drawn as rebuilt; what you ran or read now does not say what was thought then"
            ));
        }
        let over = (chars(&title) + if word.0.is_empty() { 0 } else { chars(word.0).max(5) }).saturating_sub(HEAD_CELLS);
        if over > 0 {
            warnings.push(format!("beat {id}: its header is {over} characters too long for a pane of 46; shorten the title"));
        }
        blocks.push(section(&id, title.trim().into(), word, kids));
    }

    let mut kids = Vec::new();
    for (i, c) in story.code.iter().enumerate() {
        let id = format!("c{}", i + 1);
        let r = c.lines.as_deref().map(range).transpose()?;
        let mut b = code(&id, &c.file, r)?;
        b.f.insert("max_rows".into(), json!(16));
        b.f.insert("asks".into(), json!(false));
        let name = c.file.rsplit('/').next().unwrap_or(&c.file);
        let mut s = section(&format!("{id}-s"), c.say.clone(), ("", ""), vec![serde_json::to_value(&b).unwrap()]);
        s["summary"] = json!(name);
        s["folded"] = json!(i > 0);
        count += words(&c.say);
        if chars(&c.say) > SAY_CELLS {
            warnings.push(format!("code {}: say is cut in a pane of 46; at most {SAY_CELLS} characters", i + 1));
        }
        kids.push(s);
    }
    match kids.is_empty() {
        true => warnings.push("no code: name the hunks to read first, in the order to read them".into()),
        false => blocks.push(section("code", "CODE".into(), ("", ""), kids)),
    }

    // what the walk does not tell is said once, at the end: as not told, since only its writer
    // knows whether the record holds one
    let has = |names: &[&str]| beats.iter().any(|(_, b)| names.contains(&b.beat.as_str()));
    let missing: Vec<&str> = [
        (&["tried", "rejected"][..], "an alternative"),
        (&["proof"], "a check"),
        (&["surprise"], "a surprise"),
        (&["open"], "what is still uncertain"),
    ]
    .iter()
    .filter(|(names, _)| !has(names))
    .map(|x| x.1)
    .collect();
    let mut tail = Vec::new();
    if !missing.is_empty() {
        tail.push(format!("Not told here: {}.", missing.join(", ")));
        warnings.push(format!(
            "not told: {}. Look in the message, the comments the diff removes and the earlier changes to these files before you leave it so",
            missing.join(", ")
        ));
    }
    tail.push(match (noted, notes.first(), notes.last()) {
        (true, Some(a), Some(z)) => format!("Notes taken while working, {} to {}.", stamp(&a.t), stamp(&z.t)),
        _ if picked => "No notes were kept while it was made: told from your picks, the message and the diff.".into(),
        _ => "No notes were kept while it was made: told from the message and the diff.".into(),
    });
    blocks.push(json!({"type": "rule", "id": "end"}));
    blocks.push(json!({"type": "text", "id": "sources", "text": tail.join(" "), "style": "dim"}));

    if count > WORDS_MAX {
        return Err(format!("the walk is {count} words; {WORDS_MAX} is the most one takes. Cut what the picture or the code already says"));
    }
    if count > WORDS_WARN {
        warnings.push(format!("the walk is {count} words; aim under {WORDS_WARN}"));
    }
    Ok(Walk { doc: json!({"title": story.title, "kind": "walk", "blocks": blocks}), warnings, words: count })
}

/// A note's time as a reader needs it: `2026-01-01 10:00`.
fn stamp(t: &str) -> String {
    t.get(..16).unwrap_or(t).replace('T', " ")
}

/// Compile a story against the repository around `cwd`.
pub fn compile(st: &Store, story: &Story, notes: &[Note], cwd: &Path) -> Result<Walk, String> {
    let repo = Repo::find(cwd)?;
    let f = repo.facts(&story.change)?;
    let code = |id: &str, file: &str, lines| {
        if !f.files.iter().any(|x| x.path == file) {
            return Err(format!(
                "{} does not change {file}; it changes {}",
                f.id,
                f.files.iter().map(|x| x.path.as_str()).collect::<Vec<_>>().join(", ")
            ));
        }
        repo.code(id, &story.change, file, lines)
    };
    build(story, &f, notes, &|r| repo.facts(r), &|n, asked| crate::why::pick(st, n, asked), &code)
}

/// A story to fill in: the change's facts, its hunks, a beat for each note of the trail and for each
/// pick behind the steps worked on in it. With no trail, the beats a message can usually answer for.
pub fn draft(st: &Store, rev: &str, trail: Option<(&str, &[Note])>, cwd: &Path) -> Result<Value, String> {
    let repo = Repo::find(cwd)?;
    let f = repo.facts(rev)?;
    let mut beats: Vec<Value> = match trail {
        Some((_, notes)) => {
            let mut v: Vec<&Note> = notes.iter().filter(|x| x.beat != "landed").collect();
            v.sort_by_key(|x| ORDER.iter().position(|o| *o == x.beat));
            v.iter()
                .map(|x| {
                    let mut b = json!({"beat": x.beat, "title": "", "text": x.text, "from": [x.n]});
                    if let Some(k) = &x.known {
                        b["known"] = json!(k);
                    }
                    b
                })
                .collect()
        }
        None => ["before", "after", "rejected", "proof", "surprise", "open"]
            .iter()
            .map(|n| json!({"beat": n, "title": "", "text": "TODO", "quote": "", "_note": trail::BEATS.iter().find(|b| b.0 == *n).map(|b| b.1)}))
            .collect(),
    };
    let picks = match repo.jj {
        true => crate::why::picks_in(st, &f.id, ""),
        false => crate::why::picks_in(st, "", repo.text(&["rev-parse", "--verify", "--quiet", &format!("{rev}^")]).unwrap_or_default().trim()),
    };
    // which, and no word on why: the pick does not hold a reason, so the draft asks for none
    beats.extend(picks.iter().filter(|p| !p.others.is_empty() && crate::util::parse_rfc3339(&p.at).is_none_or(|t| t <= f.at + 1.0)).map(|p| {
        let text = format!("{}, not {}.", p.answer, p.others.join(", "));
        json!({"beat": "rejected", "title": "", "text": text, "decision": p.name, "asked": p.question})
    }));
    let code: Vec<Value> =
        f.files.iter().flat_map(|x| x.hunks.iter().map(move |(a, b)| json!({"file": x.path, "lines": format!("{a}-{b}"), "say": "TODO"}))).collect();
    let mut v = json!({
        "change": rev,
        "title": f.message.lines().next().unwrap_or(""),
        "gist": "TODO: what was wrong or missing, and what is true now, in two or three short sentences",
        "beats": beats,
        "code": code,
        "_message": f.message,
        "_next": "keep the beats that have an answer in the notes or the message, delete the rest; keep the few hunks that matter, in reading order (margin help walks)",
    });
    if let Some((name, _)) = trail {
        v["trail"] = json!(name);
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MESSAGE: &str = "ensure() returns once the daemon is up\n\nProbing the lock was rejected:\nthe probe could take it first.";

    fn note(n: usize, beat: &str, known: Option<&str>) -> Note {
        Note {
            n,
            t: format!("2026-01-01T10:0{n}:00Z"),
            beat: beat.into(),
            text: "x".into(),
            known: known.map(Into::into),
            cmd: (known == Some("ran")).then(|| "run-200".into()),
        }
    }

    fn facts() -> Facts {
        Facts {
            id: "pxqtspzl".into(),
            message: MESSAGE.into(),
            at: crate::util::parse_rfc3339("2026-01-01T12:00:00Z").unwrap(),
            files: vec![Changed { path: "src/daemon.rs".into(), adds: 69, dels: 2, hunks: vec![(3, 9)] }],
            lines: said("+    // the pipe was\n+    // too slow\n-/// ran in both"),
        }
    }

    fn walk(story: Value, notes: &[Note]) -> Result<Walk, String> {
        let mut s = json!({"change": "@", "title": "T", "gist": "It was wrong. It is right."});
        s.as_object_mut().unwrap().extend(story.as_object().unwrap().clone());
        let code = |id: &str, file: &str, _| Ok(diffblock::plain(id, "a\nb\n", "a\nc\n", file, 1));
        let other = |r: &str| Ok(Facts { id: r.into(), message: "fixes the two answers".into(), at: 0.0, files: vec![], lines: String::new() });
        let pick = |n: &str, _: Option<&str>| match n {
            "plan.Q1" | "plan.Q2" => Ok(Pick {
                name: n.into(),
                question: "Key by what?".into(),
                answer: "hash".into(),
                others: vec!["caller id".into()],
                at: if n == "plan.Q1" { "2026-01-01T10:02:30Z" } else { "2026-01-01T13:00:00Z" }.into(),
            }),
            _ => Err(format!("no answer to {n} is recorded")),
        };
        build(&parse(&s.to_string())?, &facts(), notes, &other, &pick, &code)
    }

    fn at<'a>(w: &'a Walk, id: &str) -> &'a Value {
        w.doc["blocks"].as_array().unwrap().iter().find(|b| b["id"] == id).unwrap_or_else(|| panic!("no {id}: {}", w.doc))
    }

    #[test]
    fn beats_are_told_in_reading_order_and_the_board_is_a_valid_one() {
        let w = walk(
            json!({"beats": [
                {"beat": "open", "text": "None means two things.", "known": "read"},
                {"beat": "rejected", "title": "probe the lock", "text": "The probe takes it.", "quote": "the probe could take\nit first", "known": "argued"},
                {"beat": "before", "show": [{"type": "strip", "lanes": [{"name": "cli", "steps": [{"at": 0, "text": "add"}]}]}]}],
                "code": [{"file": "src/daemon.rs", "lines": "3-9", "say": "ensure() waits"}, {"file": "src/daemon.rs", "say": "the test"}]}),
            &[],
        )
        .unwrap();
        let ids: Vec<&str> = w.doc["blocks"].as_array().unwrap().iter().map(|b| b["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["title", "gist", "meta", "before", "rejected", "open", "code", "end", "sources"]);
        assert_eq!(at(&w, "meta")["text"], "pxqtspzl · daemon.rs +69 −2");
        assert_eq!((&at(&w, "rejected")["title"], &at(&w, "rejected")["note"]), (&json!("REJECTED probe the lock"), &json!("argued, not run")));
        assert_eq!(at(&w, "code")["children"][1]["folded"], true);
        assert_eq!(
            at(&w, "sources")["text"],
            "Not told here: a check, a surprise. No notes were kept while it was made: told from the message and the diff."
        );
        let d: crate::doc::Doc = serde_json::from_value(json!({"id": "w", "blocks": w.doc["blocks"]})).unwrap();
        d.blocks.iter().for_each(|b| crate::doc::check_block(b).unwrap());
    }

    /// The point of the form: a reason nobody wrote down is drawn as rebuilt whatever the writer
    /// calls it, and a citation that is not there is refused.
    #[test]
    fn a_reason_without_a_source_is_drawn_as_rebuilt_and_a_false_one_is_refused() {
        let notes = [note(1, "before", None), note(2, "tried", Some("ran")), note(3, "landed", None), note(4, "rejected", Some("argued"))];
        let one = |b: Value| walk(json!({"beats": [b]}), &notes);
        let word = |b: Value| {
            let id = b["beat"].as_str().unwrap().to_string();
            let w = one(b).unwrap();
            at(&w, &id)["note"].as_str().unwrap_or("").to_string()
        };
        assert_eq!(word(json!({"beat": "rejected", "text": "t", "known": "argued"})), "rebuilt");
        assert_eq!(word(json!({"beat": "rejected", "text": "t", "from": [2]})), "ran");
        assert_eq!(word(json!({"beat": "rejected", "text": "t", "from": [4]})), "rebuilt", "noted after the change landed");
        assert_eq!(word(json!({"beat": "rejected", "text": "t", "quote": "Probing the lock was rejected"})), "message");
        assert_eq!(
            word(json!({"beat": "surprise", "text": "t", "quote": "the pipe was too slow"})),
            "diff",
            "a comment the change adds or removes is a record too"
        );
        assert_eq!(word(json!({"beat": "before", "text": "t"})), "", "the diff shows it");
        let err = |b: Value| one(b).err().expect("refused");
        assert!(err(json!({"beat": "rejected", "text": "t", "quote": "a pipe was rejected"}))
            .contains("neither the message of pxqtspzl nor a line it adds or removes says \"a pipe was rejected\""));
        assert!(err(json!({"beat": "surprise", "text": "t", "from": [1]})).contains("none of those notes is a surprise note"));
        assert!(err(json!({"beat": "proof", "text": "t", "from": [9]})).contains("the trail has 4 notes"));
        assert!(err(json!({"beat": "proof", "text": "t", "known": "ran"})).contains("known ran needs a source"));
        assert!(err(json!({"beat": "proof", "text": "t", "quote": "the probe"})).contains("say how it is known"));
        assert!(err(json!({"beat": "why", "text": "t"})).contains("beat \"why\" is none of"));
        assert!(err(json!({"beat": "open"})).contains("says nothing"));
        let later = |q: &str| one(json!({"beat": "later", "text": "t", "in": "utwr", "quote": q}));
        assert!(later("fixes the two answers").is_ok() && later("Probing the lock").is_err(), "the quote is looked up in that change");
    }

    /// A pick margin recorded is a source for what it turned down, and for nothing else; the board
    /// says which question it was.
    #[test]
    fn a_recorded_pick_is_a_source_for_what_it_turned_down() {
        let beat = |b: &str, d: &str| json!({"beats": [{"beat": b, "text": "t", "decision": d}]});
        let w = walk(beat("rejected", "plan.Q1"), &[]).unwrap();
        assert_eq!(at(&w, "rejected")["note"], "your pick");
        assert_eq!(at(&w, "rejected")["children"][1]["text"], "Key by what? → hash");
        assert!(at(&w, "sources")["text"].as_str().unwrap().contains("told from your picks"));
        assert!(walk(beat("rejected", "plan.Q9"), &[]).err().unwrap().contains("no answer to plan.Q9 is recorded"));
        assert!(walk(beat("surprise", "plan.Q1"), &[]).err().unwrap().contains("what was turned down"));
        let after = walk(beat("rejected", "plan.Q2"), &[]).unwrap();
        assert_eq!(at(&after, "rejected")["note"], "rebuilt", "picked an hour after the commit");
        // picked once the change had landed, it is no record of the time
        let late = walk(beat("rejected", "plan.Q1"), &[note(1, "landed", None)]).unwrap();
        assert_eq!(at(&late, "rejected")["note"], "rebuilt");
    }

    #[test]
    fn a_long_walk_is_warned_about_then_refused_and_a_draft_is_not_a_walk() {
        let text = |n: usize| vec!["word"; n].join(" ");
        let beats = |n: usize| json!({"beats": [{"beat": "open", "text": text(n)}]});
        assert!(walk(beats(40), &[]).unwrap().warnings.iter().all(|w| !w.contains("words")));
        let w = walk(beats(230), &[]).unwrap().warnings;
        assert!(w[0].contains("beat open is 230 words") && w.last().unwrap().contains("aim under 220"), "{w:?}");
        assert!(walk(beats(400), &[]).err().unwrap().contains("320 is the most"));
        assert!(walk(json!({"beats": [{"beat": "open", "text": "TODO"}]}), &[]).err().unwrap().contains("still holds a TODO"));
        assert!(walk(json!({"_note": "for the writer", "beatz": []}), &[]).err().unwrap().contains("beatz"));
    }

    #[test]
    fn a_diff_is_read_into_files_counts_and_hunks() {
        let d = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,2 @@\n--- gone\n+one\n+two\n@@ -9,0 +10,1 @@\n+near\n@@ -90 +95 @@\n-a\n+b\n\
                 diff --git a/d.md b/d.md\ndeleted file mode 100644\n--- a/d.md\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-a\n-b\n\
                 diff --git a/p.png b/p.png\nnew file mode 100644\nBinary files differ\n";
        let f = |path: &str, adds, dels, hunks: &[(usize, usize)]| Changed { path: path.into(), adds, dels, hunks: hunks.to_vec() };
        assert_eq!(changed(d), [f("x.rs", 4, 2, &[(1, 10), (95, 95)]), f("d.md", 0, 2, &[(1, 1)]), f("p.png", 0, 0, &[])]);
    }

    #[test]
    fn a_diff_is_cut_to_the_lines_named_with_what_was_removed_beside_them() {
        let row = |l: Option<u64>, r: Option<u64>| json!({"l": l, "r": r, "lc": l.map(|_| json!([])), "rc": r.map(|_| json!([]))});
        let rows = [row(Some(1), Some(1)), row(Some(2), None), row(None, Some(2)), row(None, Some(3)), json!({"gap": true}), row(None, Some(40))];
        let mut b: Block = serde_json::from_value(json!({"type": "diff", "id": "d", "rows": rows})).unwrap();
        let mut far = b.clone();
        cut(&mut b, (2, 3)).unwrap();
        assert_eq!((b.f["rows"].as_array().unwrap().len(), &b.f["adds"], &b.f["dels"]), (3, &json!(2), &json!(1)));
        assert!(cut(&mut far, (20, 30)).unwrap_err().contains("no change in lines 20-30"));
        assert_eq!((range("7"), range("7-9")), (Ok((7, 7)), Ok((7, 9))));
        assert!(range("9-7").is_err());
    }
}
