//! A walk: something explained as a trail, on an ordinary board. A change (what was wrong, the
//! idea, what was turned down, the surprise) or how the parts of a program connect (one concrete
//! thing followed from part to part); both are one story of `stops`.
//!
//! The writer sends a short story (`Story`); margin takes the code from version control, says which
//! parts the change edits and which it only passes, and checks what each stop cites: a note of the
//! trail, a pick in the event log, a sentence of the change's message, lines of a file. A citation
//! that is not there is refused. What was cited stays in the stop's `source` and is not drawn: a
//! walk is for understanding, and only what lowers trust in a stop gets a mark on it (a link
//! nobody checked: `guess`; a reason nobody recorded: `rebuilt`). What a walk leaves out is told to
//! its writer, who can still add it.

use crate::diffblock;
use crate::doc::Block;
use crate::store::Store;
use crate::trail::{self, Note};
use crate::why::Pick;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The beats a trail's notes and an older story use, in the order a walk tells them, with the
/// role each has as a stop. `later` is what was learned after the change was made.
const BEATS: &[(&str, &str)] = &[
    ("before", "wrong"),
    ("after", "idea"),
    ("tried", "dead-end"),
    ("rejected", "dead-end"),
    ("proof", "proof"),
    ("surprise", "surprise"),
    ("open", "open"),
    ("later", "later"),
];
/// Roles that say what someone thought. A diff cannot show these, so without a source they are
/// drawn as rebuilt.
const THOUGHT: &[&str] = &["dead-end", "surprise"];
/// Words of prose past which a walk is warned about, and past which it is refused.
const WORDS_WARN: usize = 240;
const WORDS_MAX: usize = 360;
/// Words in one stop's `why`, stops on the main line and lines of one delta past which each is
/// warned about.
const WHY_WARN: usize = 45;
const STOPS_WARN: usize = 7;
const DELTA_WARN: usize = 14;
/// The most lines an excerpt takes when only its first line was named.
const EXCERPT: usize = 14;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Story {
    /// a jj revset or a git revision naming one change; none: how something works as it is now
    #[serde(default)]
    pub change: Option<String>,
    pub title: String,
    pub gist: String,
    #[serde(default)]
    pub trail: Option<String>,
    #[serde(default)]
    pub stops: Vec<Stop>,
    /// an older story's: beats in any order, and the code after them
    #[serde(default)]
    pub beats: Vec<Stop>,
    #[serde(default)]
    pub code: Vec<Code>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stop {
    #[serde(default, alias = "beat")]
    pub role: String,
    /// the part it is about
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, alias = "text")]
    pub why: String,
    #[serde(default)]
    pub risk: Option<String>,
    /// what the stop before hands it
    #[serde(default)]
    pub takes: Option<String>,
    #[serde(default)]
    pub guess: bool,
    #[serde(default)]
    pub joins: bool,
    #[serde(default)]
    pub part: Option<String>,
    /// code drawn at the stop, `src/x.rs:12-20`: the change's delta there, or the lines as they
    /// are where the change does not touch them
    #[serde(default)]
    pub code: OneOrMore,
    /// code that shows what the stop says, checked and kept, not drawn
    #[serde(default)]
    pub at: OneOrMore,
    /// components drawn under the words: a strip, a table, a graph
    #[serde(default)]
    pub show: Vec<Value>,
    /// branches off this stop
    #[serde(default)]
    pub stops: Vec<Stop>,
    #[serde(default)]
    pub known: Option<String>,
    /// numbers of the trail's notes this stop rests on
    #[serde(default)]
    pub from: Vec<usize>,
    /// words of the change's message or of a line it adds or removes, exactly
    #[serde(default)]
    pub quote: Option<String>,
    /// the change `quote` is in, when it is another one
    #[serde(default, rename = "in")]
    pub within: Option<String>,
    /// a pick margin recorded, `plan.Q1`: what it turned down is a dead end with a source
    #[serde(default)]
    pub decision: Option<String>,
    /// the words of that question: its id may have been another question's before or since
    #[serde(default)]
    pub asked: Option<String>,
    /// what was run just now, for `known: ran` with no note
    #[serde(default)]
    pub cmd: Option<String>,
}

/// One string or a list of them.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(untagged)]
pub enum OneOrMore {
    #[default]
    None,
    One(String),
    More(Vec<String>),
}

impl OneOrMore {
    fn all(&self) -> &[String] {
        match self {
            OneOrMore::None => &[],
            OneOrMore::One(s) => std::slice::from_ref(s),
            OneOrMore::More(v) => v,
        }
    }
}

/// An older story's hunk.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Code {
    pub file: String,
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

impl Story {
    /// The story as stops. An older one's beats come in reading order, what was tried or rejected
    /// as branches off the stop before them, and its code as stops after them.
    fn line(&self) -> Result<Vec<Stop>, String> {
        let mut out = self.stops.clone();
        let mut beats: Vec<(usize, &Stop)> = Vec::new();
        for b in &self.beats {
            let n = BEATS.iter().position(|x| x.0 == b.role).ok_or_else(|| format!("beat {:?} is none of {}", b.role, names(BEATS)))?;
            beats.push((n, b));
        }
        beats.sort_by_key(|x| x.0);
        for (_, b) in beats {
            match (BEATS.iter().any(|x| x.0 == b.role && x.1 == "dead-end"), out.last_mut()) {
                (true, Some(on)) => on.stops.push(b.clone()),
                _ => out.push(b.clone()),
            }
        }
        out.extend(self.code.iter().map(|c| Stop {
            title: c.say.clone(),
            code: OneOrMore::One(c.lines.as_ref().map_or(c.file.clone(), |l| format!("{}:{l}", c.file))),
            ..Default::default()
        }));
        Ok(out)
    }
}

fn names(v: &[(&str, &str)]) -> String {
    v.iter().map(|x| x.0).collect::<Vec<_>>().join(" ")
}

/// A stop's role by either of its names.
fn role(s: &str) -> Result<&str, String> {
    if s.is_empty() || crate::stops::ROLES.contains(&s) {
        return Ok(s);
    }
    BEATS.iter().find(|b| b.0 == s).map(|b| b.1).ok_or_else(|| format!("role {s:?} is none of {}", crate::stops::ROLES.join(" ")))
}

/// What a stop with no title of its own is called.
fn untitled(role: &str) -> &'static str {
    match role {
        "wrong" => "What was wrong",
        "idea" => "What is true now",
        "dead-end" => "Turned down",
        "proof" => "How it was checked",
        "surprise" => "What was not expected",
        "open" => "Still open",
        "later" => "Learned later",
        _ => "",
    }
}

/// Where a piece of code is: `src/x.rs`, `src/x.rs:12-20`, or `src/x.rs: words of its first line`.
#[derive(Debug, Clone, PartialEq)]
struct Spot {
    file: String,
    at: At,
}

#[derive(Debug, Clone, PartialEq)]
enum At {
    All,
    Lines(u64, u64),
    Words(String),
}

fn spot(s: &str) -> Result<Spot, String> {
    let s = s.trim();
    let of = |file: &str, at| Ok(Spot { file: file.trim_start_matches("./").into(), at });
    if let Some((f, w)) = s.split_once(": ").filter(|(_, w)| !w.trim().is_empty()) {
        return of(f, At::Words(squeeze(w)));
    }
    match s.rsplit_once(':') {
        Some((f, l)) => range(l).and_then(|(a, b)| of(f, At::Lines(a, b))),
        None => of(s, At::All),
    }
}

/// One changed file: its path, its added and removed lines, and where its changes are in the new
/// file, near ones joined.
#[derive(Debug, Clone, PartialEq)]
pub struct Changed {
    pub path: String,
    pub adds: usize,
    pub dels: usize,
    pub hunks: Vec<(usize, usize)>,
    /// each edit by itself: the new file's lines it wrote, or `(n, 0)`, lines taken out after `n`
    pub edits: Vec<(usize, usize)>,
}

/// Whether the change edits these lines of a file, or the file when none are named.
fn edits(files: &[Changed], file: &str, lines: Option<(u64, u64)>) -> bool {
    files.iter().filter(|f| f.path == file).any(|f| {
        lines.is_none_or(|(a, z)| {
            let (a, z) = (a as usize, z as usize);
            f.edits.iter().any(|&(at, n)| if n == 0 { a <= at && at < z } else { at <= z && at + n > a })
        })
    })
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
            out.push(Changed { path: path.into(), adds: 0, dels: 0, hunks: vec![], edits: vec![] });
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
                f.edits.push((at, n));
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

    /// The code a spot names, as the change left it (as it is now, with no change): the block that
    /// draws it, and the texts it holds, each a run of neighbouring lines.
    fn show(&self, id: &str, rev: Option<&str>, files: &[Changed], s: &Spot) -> Result<Shown, String> {
        let new = self.now(rev, &s.file)?;
        let text = String::from_utf8_lossy(&new).into_owned();
        let all: Vec<&str> = text.lines().collect();
        let within = lines_of(&all, s)?;
        let mut changed = edits(files, &s.file, within);
        let mut b = match (rev.filter(|_| changed), within) {
            (Some(rev), r) => match self.code(id, rev, &s.file, r) {
                Ok(b) => b,
                // an edit that changes no code (a reindent): what is drawn says so too
                Err(e) if e.contains(NO_CHANGE) => {
                    changed = false;
                    excerpt(id, &s.file, &all, r.unwrap())
                }
                Err(e) => return Err(e),
            },
            (None, Some(r)) => excerpt(id, &s.file, &all, r),
            (None, None) => return Err(format!("{}: name the lines to show, {}:12-20", s.file, s.file)),
        };
        // before the indent goes: these are looked up in the file later
        let texts = runs(&b);
        dedent(&mut b);
        b.f.insert("asks".into(), json!(false));
        b.f.insert("bare".into(), json!(true));
        Ok(Shown { texts, block: Some(b), changed })
    }

    /// A file as a change left it, or as it is on disk.
    fn now(&self, rev: Option<&str>, file: &str) -> Result<Vec<u8>, String> {
        match rev {
            Some(r) => self.sides(r, file).map(|x| x.1),
            None => {
                let p = crate::stops::inside(&self.root, file).ok_or_else(|| format!("{file}: name a file of this repository, from its root"))?;
                match std::fs::metadata(&p) {
                    Ok(m) if !m.is_file() => Err(format!("{file}: not a file")),
                    _ => std::fs::read(&p).map_err(|e| format!("{file}: {e}")),
                }
            }
        }
    }

    /// The lines a stop rests on without drawing them.
    fn cite(&self, rev: Option<&str>, files: &[Changed], s: &Spot) -> Result<Shown, String> {
        let new = self.now(rev, &s.file)?;
        let text = String::from_utf8_lossy(&new).into_owned();
        let all: Vec<&str> = text.lines().collect();
        let of = |a: u64, z: u64| all.iter().take(z as usize).skip(a as usize - 1).copied().collect::<Vec<_>>().join("\n");
        let lines = lines_of(&all, s)?;
        let texts = match (&s.at, lines) {
            // words name one line; the code around it may change without the claim changing
            (At::Words(_), Some((a, _))) => vec![of(a, a)],
            (_, Some((a, z))) => vec![of(a, z)],
            _ => vec![],
        };
        Ok(Shown { block: None, texts, changed: edits(files, &s.file, lines) })
    }

    /// For each file and the names it defines, the other files that say one of them: what may lean
    /// on a changed name. A search, not an analysis: one pass over the repository for all of
    /// them, and the bool is false when it ran out of its time (`SEARCH`).
    fn mentions(&self, of: &[(&str, Vec<String>)]) -> (Vec<Vec<String>>, bool) {
        let t0 = std::time::Instant::now();
        let mut out = vec![Vec::new(); of.len()];
        if of.iter().all(|x| x.1.is_empty()) {
            return (out, true);
        }
        let list = match self.jj {
            true => self.text(&["file", "list", "--color", "never"]),
            false => self.text(&["ls-files"]),
        };
        for f in list.unwrap_or_default().lines() {
            if t0.elapsed() > SEARCH {
                return (out, false);
            }
            let p = self.root.join(f);
            if std::fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() < 1 << 20) {
                let s = std::fs::read(&p).unwrap_or_default();
                let s = String::from_utf8_lossy(&s);
                for (out, _) in out.iter_mut().zip(of).filter(|(_, x)| x.0 != f && x.1.iter().any(|w| says(&s, w))) {
                    out.push(f.to_string());
                }
            }
        }
        (out, true)
    }
}

const SEARCH: std::time::Duration = std::time::Duration::from_secs(2);
/// How `cut` says that a range holds no change.
const NO_CHANGE: &str = "no change in lines";

/// Code found for a stop.
pub struct Shown {
    /// what draws it; none for code that is only cited
    pub block: Option<Block>,
    pub texts: Vec<String>,
    /// the change edits these lines
    pub changed: bool,
}

/// Whether `s` holds `w` as a word of its own.
fn says(s: &str, w: &str) -> bool {
    let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    s.match_indices(w).any(|(i, _)| !part(s[..i].chars().next_back()) && !part(s[i + w.len()..].chars().next()))
}

/// The names that changed lines define: the word after a defining keyword of the common
/// languages. Short ones are left out, they are found everywhere.
fn defined(lines: &str) -> Vec<String> {
    const DEFINES: &[&str] = &["fn", "struct", "enum", "trait", "const", "static", "type", "def", "class", "func", "function", "interface", "module"];
    let mut out: Vec<String> = Vec::new();
    let w: Vec<&str> = lines.split_whitespace().collect();
    for p in w.windows(2).filter(|p| DEFINES.contains(&p[0])) {
        let n: String = p[1].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        if n.len() > 3 && !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

/// The lines a spot names. Words name the first line that says them and what is indented under it.
fn lines_of(all: &[&str], s: &Spot) -> Result<Option<(u64, u64)>, String> {
    let indent = |l: &str| l.len() - l.trim_start().len();
    match &s.at {
        At::All => Ok(None),
        At::Lines(a, z) if *a >= 1 && *z <= all.len() as u64 => Ok(Some((*a, *z))),
        At::Lines(a, z) => Err(format!("{} has {} lines, not {a}-{z}", s.file, all.len())),
        At::Words(w) => {
            let a = all.iter().position(|l| squeeze(l).contains(w)).ok_or_else(|| format!("no line of {} says {w:?}", s.file))?;
            let mut z = a;
            for (i, l) in all.iter().enumerate().skip(a + 1).take(EXCERPT - 1) {
                if !l.trim().is_empty() && indent(l) <= indent(all[a]) {
                    // the line that closes the block belongs to it (one further out closes another)
                    if indent(l) == indent(all[a]) && l.trim_start().starts_with(['}', ')', ']']) {
                        z = i;
                        // `) -> u8 {`: the end of a signature, and the body is still to come
                        if l.trim_end().ends_with(['{', '(', '[', ':']) {
                            continue;
                        }
                    }
                    break;
                }
                if !l.trim().is_empty() {
                    z = i;
                }
            }
            Ok(Some((a as u64 + 1, z as u64 + 1)))
        }
    }
}

/// Lines of a file as a diff block that changes nothing.
fn excerpt(id: &str, file: &str, all: &[&str], (a, z): (u64, u64)) -> Block {
    let rows: Vec<Value> =
        (a..=z).filter_map(|n| all.get(n as usize - 1).map(|t| json!({"l": n, "r": n, "lt": t, "rt": t, "lc": null, "rc": null}))).collect();
    serde_json::from_value(json!({"type": "diff", "id": id, "path": file, "adds": 0, "dels": 0, "rows": rows})).expect("a diff block")
}

/// A diff's rows without the indent all of them share: in a narrow pane it is room the code needs.
fn dedent(b: &mut Block) {
    let Some(rows) = b.f.get_mut("rows").and_then(|v| v.as_array_mut()) else { return };
    let texts: Vec<&str> = rows.iter().flat_map(|r| [r["lt"].as_str(), r["rt"].as_str()]).flatten().filter(|t| !t.trim().is_empty()).collect();
    let Some(first) = texts.first() else { return };
    let lead = &first.as_bytes()[..first.len() - first.trim_start_matches([' ', '\t']).len()];
    let n = texts.iter().fold(lead.len(), |n, t| lead.iter().zip(t.bytes()).take(n).take_while(|(a, b)| **a == *b).count());
    for r in rows.iter_mut() {
        for (t, c) in [("lt", "lc"), ("rt", "rc")] {
            if let Some(s) = r[t].as_str().map(|s| s.get(n..).unwrap_or("").to_string()) {
                r[t] = json!(s);
            }
            for s in r[c].as_array_mut().into_iter().flatten() {
                for k in 0..2 {
                    s[k] = json!(s[k].as_u64().unwrap_or(0).saturating_sub(n as u64));
                }
            }
        }
    }
}

/// The new side of a diff block as the runs of neighbouring lines it shows.
fn runs(b: &Block) -> Vec<String> {
    let mut out = vec![Vec::new()];
    for r in b.f.get("rows").and_then(|v| v.as_array()).into_iter().flatten() {
        match r["rt"].as_str() {
            Some(t) => out.last_mut().unwrap().push(t.to_string()),
            None if r["gap"] == json!(true) => out.push(Vec::new()),
            None => {}
        }
    }
    out.into_iter().map(|v| v.join("\n")).filter(|s| !s.trim().is_empty()).collect()
}

/// Keep a diff block's rows from the first one in the new file's lines `a..=b` to the last, with
/// the removed lines between them.
fn cut(b: &mut Block, (a, z): (u64, u64)) -> Result<(), String> {
    let rows = b.f.get("rows").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let within = |r: &Value| r["r"].as_u64().is_some_and(|n| n >= a && n <= z);
    let mut from = rows.iter().position(within).ok_or_else(|| format!("{NO_CHANGE} {a}-{z}"))?;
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
        return Err(format!("{NO_CHANGE} {a}-{z}"));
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

fn words(s: &str) -> usize {
    s.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).count()
}

/// Check what a stop cites. Whether anything recorded backs it, and how it is known.
fn source(b: &Stop, role: &str, notes: &[Note], pick: Option<&Pick>, f: Option<&Facts>) -> Result<(bool, Option<String>), String> {
    let at = called(b);
    if let Some(k) = &b.known {
        if !trail::KNOWN.contains(&k.as_str()) {
            return Err(format!("{at}: known {k:?} is none of {}", trail::KNOWN.join(" ")));
        }
    }
    let thought = THOUGHT.contains(&role);
    let mut cited = Vec::new();
    for n in &b.from {
        cited.push(notes.iter().find(|x| x.n == *n).ok_or_else(|| format!("{at}: from {n}, and the trail has {} notes", notes.len()))?);
    }
    // a reason must rest on a note of a reason: a `before` note is no record of an alternative
    if thought && !cited.is_empty() && !cited.iter().any(|x| self::role(&x.beat) == Ok(role)) {
        return Err(format!("{at}: from {:?}, and none of those notes is a {} note", b.from, b.role));
    }
    let mut quoted = false;
    if let Some(q) = b.quote.as_ref().filter(|q| !q.trim().is_empty()) {
        let f = f.ok_or_else(|| format!("{at}: a quote is of a change: name it, \"in\": \"REV\""))?;
        let has = |s: &str| squeeze(s).contains(&squeeze(q));
        if !has(&f.message) && !has(&f.lines) {
            return Err(format!("{at}: neither the message of {} nor a line it adds or removes says {q:?}", f.id));
        }
        quoted = true;
    }
    // a reason noted once the change had landed is a reconstruction like any other
    let late = thought && cited.iter().all(|x| trail::after_landing(notes, x.n));
    // a pick says which options were turned down and nothing else a reason could rest on
    if pick.is_some() && thought && role != "dead-end" {
        return Err(format!("{at}: a decision records what was turned down; it is a source for a dead-end"));
    }
    let landed = notes.iter().find(|x| x.beat == "landed").map(|x| x.t.as_str());
    // picked once the change was made, it did not shape it (a second for clocks cut to one)
    let made = |p: &Pick| f.is_none_or(|f| crate::util::parse_rfc3339(&p.at).is_none_or(|t| t <= f.at + 1.0));
    let picked = pick.is_some_and(|p| made(p) && landed.is_none_or(|t| p.at.as_str() <= t));
    let recorded = (!cited.is_empty() && !late) || picked || quoted;
    let known = b.known.clone().or_else(|| cited.iter().find_map(|x| x.known.clone()));
    if role == "proof" && known.is_none() {
        return Err(format!("{at}: say how it is known: known ran (what a note or a quote says was run), read or argued"));
    }
    if known.as_deref() == Some("ran") && !recorded && b.cmd.is_none() && cited.iter().all(|x| x.cmd.is_none()) {
        return Err(format!("{at}: known ran needs a source: from (a note), quote (the message) or cmd (what you ran now)"));
    }
    Ok((recorded, known))
}

/// A stop as an error or a hint names it.
fn called(b: &Stop) -> String {
    let what = [&b.name, &b.title, &b.role].into_iter().find(|s| !s.trim().is_empty()).map_or("", |s| s.trim());
    format!("stop {what:?}")
}

/// A walk ready to write: the board as an envelope, and what its writer should hear.
pub struct Walk {
    pub doc: Value,
    pub warnings: Vec<String>,
    pub words: usize,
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

/// What a walk is checked against.
pub struct World<'a> {
    pub facts: Option<&'a Facts>,
    pub notes: &'a [Note],
    /// another change's facts
    pub other: &'a dyn Fn(&str) -> Result<Facts, String>,
    /// a recorded decision, by its name and its question's words
    pub pick: &'a dyn Fn(&str, Option<&str>) -> Result<Pick, String>,
    /// the code at a spot; drawn with the id given, only cited without one
    code: &'a dyn Fn(Option<&str>, &Spot) -> Result<Shown, String>,
    /// where the repository is, when this file there still holds these lines: a stop is told
    /// outdated only by code that was once there to compare with
    pub here: &'a dyn Fn(&str, &str) -> Option<String>,
}

/// Turns stops into blocks.
struct Maker<'a> {
    w: &'a World<'a>,
    ids: HashSet<String>,
    /// files some stop shows or cites
    told: HashSet<String>,
    /// some stop is a part the change edits
    changed: bool,
    warnings: Vec<String>,
    words: usize,
    /// what a stop cannot hold, for after the trail
    after: Vec<Value>,
}

/// The components of a stop's `show`. Columns and tabs have no one rail to stand beside, so what
/// they hold is drawn one under the other, as a narrow pane draws columns anyway.
fn stacked(show: &[Value]) -> Vec<Value> {
    show.iter()
        .flat_map(|v| match (v["type"].as_str(), v["children"].as_array()) {
            (Some("columns" | "tabs"), Some(kids)) => stacked(kids),
            _ => vec![v.clone()],
        })
        .collect()
}

impl Maker<'_> {
    fn id(&mut self, want: &str) -> String {
        let slug: String = want.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).take(24).collect();
        let slug = slug.split('-').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-");
        let base = if slug.is_empty() { "stop".to_string() } else { slug };
        let id = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") }).find(|x| !self.ids.contains(x)).unwrap();
        self.ids.insert(id.clone());
        id
    }

    fn stop(&mut self, b: &Stop, on: Option<&Stop>) -> Result<Value, String> {
        let w = self.w;
        let at = called(b);
        let mut role = role(&b.role).map_err(|e| format!("{at}: {e}"))?.to_string();
        let leans = on.map(|s| format!("leans on {}", if s.name.trim().is_empty() { "this" } else { s.name.trim() }));
        let title = match (b.title.trim(), &leans) {
            ("", Some(l)) if role == "leans" => l,
            ("", _) if b.name.trim().is_empty() => untitled(&role),
            (t, _) => t,
        };
        if title.is_empty() && b.name.trim().is_empty() {
            return Err("a stop needs a title, or the name of the part it is about".into());
        }
        let (code, cited) = (b.code.all(), b.at.all());
        let told = !b.name.trim().is_empty() && (b.takes.is_some() || !title.is_empty());
        if b.why.trim().is_empty() && b.show.is_empty() && code.is_empty() && b.risk.is_none() && !told {
            return Err(format!("{at} says nothing: give it a why, a show or code"));
        }
        let id = self.id(if b.name.trim().is_empty() {
            if b.role.is_empty() {
                title
            } else {
                &b.role
            }
        } else {
            &b.name
        });

        // what it rests on
        let within = b.within.as_deref().map(w.other).transpose()?;
        let pick = b.decision.as_deref().map(|n| (w.pick)(n, b.asked.as_deref())).transpose().map_err(|e| format!("{at}: {e}"))?;
        let (recorded, known) = source(b, &role, w.notes, pick.as_ref(), within.as_ref().or(w.facts))?;
        let mut src: Vec<Value> = Vec::new();
        for n in w.notes.iter().filter(|x| b.from.contains(&x.n)) {
            src.push(json!({"note": n.text, "at": n.t, "known": n.known, "cmd": n.cmd}));
        }
        if let Some(q) = &b.quote {
            src.push(json!({"quote": q, "in": within.as_ref().or(w.facts).map(|f| f.id.clone())}));
        }
        if let Some(p) = &pick {
            src.push(json!({"question": p.question, "answer": p.answer, "decision": p.name}));
        }
        if let Some(c) = &b.cmd {
            src.push(json!({"cmd": c, "known": known}));
        }

        // the words count before the pictures, as they are read
        let why = words(&b.why);
        self.words += words(title) + why + words(b.risk.as_deref().unwrap_or("")) + words(b.takes.as_deref().unwrap_or(""));
        if why > WHY_WARN {
            self.warnings.push(format!("{at}: its why is {why} words; {WHY_WARN} is long for one stop"));
        }
        let mut kids = Vec::new();
        for mut v in stacked(&b.show) {
            let m = v.as_object_mut().ok_or_else(|| format!("{at}: show is a list of components, {{\"type\": …}}"))?;
            if let Some(own) = m.get("id").and_then(|x| x.as_str()) {
                self.ids.insert(own.to_string());
            } else {
                let own = self.id(&format!("{id}-show"));
                m.insert("id".into(), json!(own));
            }
            self.words += drawn_words(&v);
            // a question is answered in a card of its own
            if v["type"] == "question" { &mut self.after } else { &mut kids }.push(v);
        }
        let mut changed: Option<bool> = None;
        for (s, draw) in code.iter().map(|s| (s, true)).chain(cited.iter().map(|s| (s, false))) {
            let sp = spot(s).map_err(|e| format!("{at}: {e}"))?;
            let kid = if draw { Some(self.id(&format!("{id}-code"))) } else { None };
            let c = (w.code)(kid.as_deref(), &sp).map_err(|e| format!("{at}: {e}"))?;
            changed = Some(changed.unwrap_or(false) | c.changed);
            self.told.insert(sp.file.clone());
            for t in &c.texts {
                src.push(json!({"file": sp.file, "code": t, "root": (w.here)(&sp.file, t)}));
            }
            if c.texts.is_empty() {
                src.push(json!({"file": sp.file}));
            }
            if let Some(d) = c.block {
                let n = d.f.get("rows").and_then(|r| r.as_array()).map_or(0, |r| r.len());
                if n > DELTA_WARN {
                    self.warnings.push(format!("{at}: {n} lines of {}; name the few that carry the idea, {}:12-20", sp.file, sp.file));
                }
                kids.push(serde_json::to_value(&d).unwrap());
            }
        }

        // a part is changed or passed through by where its code is, not by what the story says
        if let Some(f) = w.facts.filter(|_| !b.name.trim().is_empty()) {
            match (role.as_str(), changed) {
                ("", Some(c)) => role = if c { "changed" } else { "through" }.into(),
                ("changed", Some(false)) => {
                    return Err(format!("{at}: said to be changed, and {} does not change the lines it names; name the ones it does", f.id));
                }
                _ => {}
            }
        }
        // what hangs on the stop before is a claim about the code: unchecked, it says so
        let linked = b.takes.is_some() || role == "leans";
        let checked = changed.is_some() || recorded || b.cmd.is_some();
        let guess = b.guess || (linked && !checked) || (role == "proof" && known.as_deref() == Some("argued"));
        if linked && !checked && !b.guess {
            self.warnings.push(format!("{at}: drawn as a guess; name the code that shows the link, \"at\": \"src/x.rs: words of the line\""));
        }
        // with no change to look in, a comment in the code is where a reason is recorded
        let rebuilt = THOUGHT.contains(&role.as_str()) && !recorded && (w.facts.is_some() || changed.is_none());
        if rebuilt {
            self.warnings.push(format!(
                "{at}: cites no note, pick or quote from the time, so it is drawn as rebuilt; what you ran or read now does not say what was thought then"
            ));
        }
        self.changed |= role == "changed";
        let mut v = json!({"type": "stop", "id": id});
        let m = v.as_object_mut().unwrap();
        let mut put = |k: &str, s: &str| {
            if !s.trim().is_empty() {
                m.insert(k.into(), json!(s.trim()));
            }
        };
        put("name", &b.name);
        put("text", title);
        put("why", &b.why);
        put("role", &role);
        put("risk", b.risk.as_deref().unwrap_or(""));
        put("takes", b.takes.as_deref().unwrap_or(""));
        put("part", b.part.as_deref().unwrap_or(""));
        for (k, on) in [("guess", guess), ("rebuilt", rebuilt), ("joins", b.joins)] {
            if on {
                m.insert(k.into(), json!(true));
            }
        }
        if !src.is_empty() {
            src.iter_mut().for_each(|s| s.as_object_mut().unwrap().retain(|_, v| !v.is_null()));
            m.insert("source".into(), json!(src));
        }
        if b.joins && on.is_none() {
            return Err(format!("{at}: only a branch comes back to the line"));
        }
        for s in &b.stops {
            kids.push(self.stop(s, Some(b))?);
        }
        if !kids.is_empty() {
            v["children"] = json!(kids);
        }
        Ok(v)
    }
}

/// Every stop of a story and their branches.
fn each<'a>(v: &'a [Stop], f: &mut dyn FnMut(&'a Stop)) {
    for s in v {
        f(s);
        each(&s.stops, f);
    }
}

/// Build the board of `story`.
pub fn build(story: &Story, w: &World) -> Result<Walk, String> {
    if story.title.trim().is_empty() || story.gist.trim().is_empty() {
        return Err(
            "a walk starts with its title and its gist: what was wrong or missing and what is true now, or the question and its answer".into()
        );
    }
    let line = story.line()?;
    let mut todo = false;
    let unfinished = |s: &str| s.trim_start().starts_with("TODO");
    each(&line, &mut |s| {
        let more = [&s.risk, &s.takes].into_iter().flatten().chain(s.code.all()).chain(s.at.all());
        todo |= [&s.name, &s.title, &s.why].into_iter().chain(more).any(|x| unfinished(x));
    });
    if todo || unfinished(&story.title) || unfinished(&story.gist) {
        return Err("the story still holds a TODO of the draft: write it, or delete its stop".into());
    }
    if line.is_empty() {
        return Err("a walk without a stop is a paragraph: say it in the chat".into());
    }
    let mut m = Maker {
        w,
        ids: ["title", "gist", "trail", "end"].iter().map(|s| s.to_string()).collect(),
        told: HashSet::new(),
        changed: false,
        warnings: Vec::new(),
        words: words(&story.gist),
        after: Vec::new(),
    };
    let stops = line.iter().map(|s| m.stop(s, None)).collect::<Result<Vec<_>, _>>()?;
    let mut blocks = vec![
        // the pane's title line cuts a long title, so the walk opens with the whole of it
        json!({"type": "text", "id": "title", "text": format!("**{}**", story.title.trim())}),
        json!({"type": "text", "id": "gist", "text": story.gist}),
        json!({"type": "stops", "id": "trail", "children": stops}),
    ];
    let Maker { mut warnings, words: count, told, changed, after, .. } = m;
    blocks.extend(after);
    let mut risk = false;
    each(&line, &mut |s| risk |= s.risk.is_some());
    if changed && !risk {
        warnings.push(
            "no stop says what leans on a changed part: which nearby change would be a mistake, and what would break? (risk, one sentence)".into(),
        );
    }
    if line.len() > STOPS_WARN {
        warnings.push(format!("{} stops on the line; {STOPS_WARN} is many. Keep the ones each worth reading, branch or drop the rest", line.len()));
    }
    if let Some(f) = w.facts {
        // one quiet line for the reader, the names for the writer: which of them matter is the
        // writer's to say
        let left: Vec<&str> = f.files.iter().map(|x| x.path.as_str()).filter(|p| !told.contains(*p)).collect();
        let mut end = format!("change {}", f.id);
        if !left.is_empty() {
            end += &format!(" · also touched: {} file{} the trail leaves out", left.len(), if left.len() == 1 { "" } else { "s" });
            warnings.push(format!("not on the trail: {}. Does one of them change how the rest is understood?", list(&left, 8)));
        }
        blocks.push(json!({"type": "text", "id": "end", "text": end, "style": "dim"}));
        // an argument with a gap: which, only its writer can tell
        let mut has: HashSet<&str> = HashSet::new();
        each(&line, &mut |s| {
            has.extend(role(&s.role));
        });
        let missing: Vec<&str> = [("dead-end", "an alternative"), ("surprise", "a surprise"), ("open", "what is still uncertain")]
            .iter()
            .filter(|x| !has.contains(x.0))
            .map(|x| x.1)
            .collect();
        if has.contains("wrong") && !missing.is_empty() {
            warnings.push(format!(
                "not told: {}. Worth a look in the message, the comments the diff removes and the earlier changes to these files; leave out what nobody recorded",
                missing.join(", ")
            ));
        }
    }
    if count > WORDS_MAX {
        return Err(format!("the walk is {count} words; {WORDS_MAX} is the most one takes. Cut what the picture or the code already says"));
    }
    if count > WORDS_WARN {
        warnings.push(format!("the walk is {count} words; aim under {WORDS_WARN}"));
    }
    Ok(Walk { doc: json!({"title": story.title, "kind": "walk", "blocks": blocks}), warnings, words: count })
}

/// The first `n` of a list, and how many more there are.
fn list(v: &[&str], n: usize) -> String {
    let more = v.len().saturating_sub(n);
    let s = v.iter().take(n).copied().collect::<Vec<_>>().join(", ");
    if more > 0 {
        format!("{s} and {more} more")
    } else {
        s
    }
}

/// A walk as one folded section of a standing board, its ids led by the section's: what a map's
/// trails are.
pub fn as_section(w: &Walk, id: &str) -> Value {
    fn ids(v: &Value, out: &mut HashSet<String>) {
        match v {
            Value::Object(m) => {
                out.extend(m.get("id").filter(|_| m.contains_key("type")).and_then(|x| x.as_str()).map(String::from));
                m.values().for_each(|v| ids(v, out));
            }
            Value::Array(a) => a.iter().for_each(|v| ids(v, out)),
            _ => {}
        }
    }
    // an id, and every link to one of the walk's own; an id of the board it joins stays as it is
    fn link(v: &mut Value, by: &str, own: &HashSet<String>) {
        match v {
            Value::String(s) if own.contains(s.as_str()) => *s = format!("{by}-{s}"),
            Value::Array(a) => a.iter_mut().for_each(|v| link(v, by, own)),
            Value::Object(m) => m.values_mut().for_each(|v| link(v, by, own)),
            _ => {}
        }
    }
    fn lead(v: &mut Value, by: &str, own: &HashSet<String>) {
        match v {
            Value::Object(m) => {
                let block = m.contains_key("type");
                for (k, v) in m.iter_mut() {
                    match (k.as_str(), v) {
                        ("id", v) if block => link(v, by, own),
                        ("uses" | "after" | "rests_on", v) => link(v, by, own),
                        ("target", Value::String(s)) => {
                            let t =
                                s.strip_prefix("mg:").and_then(|r| r.split_once('/')).map(|(verb, r)| (verb, r.split('=').next().unwrap_or(r), r));
                            if let Some((verb, _, rest)) = t.filter(|t| own.contains(t.1)) {
                                *s = format!("mg:{verb}/{by}-{rest}");
                            }
                        }
                        (_, v) => lead(v, by, own),
                    }
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|v| lead(v, by, own)),
            _ => {}
        }
    }
    let mut kids = w.doc["blocks"].clone();
    let mut own = HashSet::new();
    ids(&kids, &mut own);
    lead(&mut kids, id, &own);
    // the section's title is the walk's
    kids.as_array_mut().unwrap().remove(0);
    json!({"type": "section", "id": id, "title": w.doc["title"], "count": false, "folded": true, "children": kids})
}

/// Compile a story against the repository around `cwd`.
pub fn compile(st: &Store, story: &Story, notes: &[Note], cwd: &Path) -> Result<Walk, String> {
    let repo = Repo::find(cwd)?;
    let rev = story.change.as_deref().filter(|r| !r.trim().is_empty());
    let f = rev.map(|r| repo.facts(r)).transpose()?;
    let files = f.as_ref().map_or(&[][..], |f| &f.files);
    let code = |id: Option<&str>, s: &Spot| match id {
        Some(id) => repo.show(id, rev, files, s),
        None => repo.cite(rev, files, s),
    };
    let here = |file: &str, text: &str| {
        let now = crate::stops::squash(&String::from_utf8_lossy(&repo.now(None, file).unwrap_or_default()));
        crate::stops::holds(&now, &crate::stops::squash(text)).then(|| repo.root.to_string_lossy().into_owned())
    };
    let w = World { facts: f.as_ref(), notes, other: &|r| repo.facts(r), pick: &|n, asked| crate::why::pick(st, n, asked), code: &code, here: &here };
    build(story, &w)
}

/// A story to fill in for a change: a stop for each note of the trail and for each pick behind the
/// steps worked on in it (with no trail, the stops a message can usually answer for), and one for
/// each file it edits, with its hunks and the files that say a name it defines.
pub fn draft(st: &Store, rev: &str, trail: Option<(&str, &[Note])>, cwd: &Path) -> Result<Value, String> {
    let repo = Repo::find(cwd)?;
    let f = repo.facts(rev)?;
    let mut stops: Vec<Value> = match trail {
        Some((_, notes)) => {
            let mut v: Vec<&Note> = notes.iter().filter(|x| x.beat != "landed").collect();
            v.sort_by_key(|x| BEATS.iter().position(|o| o.0 == x.beat));
            v.iter()
                .map(|x| {
                    let mut b = json!({"role": role(&x.beat).unwrap_or(""), "title": "", "why": x.text, "from": [x.n]});
                    if let Some(k) = &x.known {
                        b["known"] = json!(k);
                    }
                    b
                })
                .collect()
        }
        None => ["before", "after", "rejected", "surprise", "open"]
            .iter()
            .map(|n| json!({"role": role(n).unwrap(), "title": "", "why": "TODO", "quote": "", "_note": trail::BEATS.iter().find(|b| b.0 == *n).map(|b| b.1)}))
            .collect(),
    };
    let picks = match repo.jj {
        true => crate::why::picks_in(st, &f.id, ""),
        false => crate::why::picks_in(st, "", repo.text(&["rev-parse", "--verify", "--quiet", &format!("{rev}^")]).unwrap_or_default().trim()),
    };
    // which, and no word on why: the pick does not hold a reason, so the draft asks for none
    stops.extend(picks.iter().filter(|p| !p.others.is_empty() && crate::util::parse_rfc3339(&p.at).is_none_or(|t| t <= f.at + 1.0)).map(|p| {
        let text = format!("{}, not {}.", p.answer, p.others.join(", "));
        json!({"role": "dead-end", "title": "", "why": text, "decision": p.name, "asked": p.question})
    }));
    let mut parts: Vec<(Vec<String>, Vec<String>)> = Vec::new();
    for x in &f.files {
        let (old, new) = repo.sides(rev, &x.path).unwrap_or_default();
        let hunks: Vec<String> = match new.is_empty() && !old.is_empty() {
            // a file the change removes has no lines left to name
            true => vec![x.path.clone()],
            false => x.hunks.iter().map(|(a, b)| format!("{}:{a}-{b}", x.path)).collect(),
        };
        let new = String::from_utf8_lossy(&new).into_owned();
        let old = String::from_utf8_lossy(&old).into_owned();
        // the names this file's changed lines define: a line that is not on the other side
        let olds: HashSet<&str> = old.lines().collect();
        let news: HashSet<&str> = new.lines().collect();
        let edited = new.lines().filter(|l| !olds.contains(l)).chain(old.lines().filter(|l| !news.contains(l))).collect::<Vec<_>>().join("\n");
        parts.push((hunks, defined(&edited)));
    }
    let (used, whole) = repo.mentions(&f.files.iter().zip(&parts).map(|(x, p)| (x.path.as_str(), p.1.clone())).collect::<Vec<_>>());
    for ((x, (hunks, names)), used) in f.files.iter().zip(parts).zip(used) {
        let name = Path::new(&x.path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let mut s = json!({"name": name, "title": "TODO", "why": "TODO", "takes": "TODO", "code": hunks});
        if !used.is_empty() {
            s["_names"] = json!(names);
            s["_mentioned_in"] = json!(used);
        }
        stops.push(s);
    }
    let mut v = json!({
        "change": rev,
        "title": f.message.lines().next().unwrap_or(""),
        "gist": "TODO: what was wrong or missing, and what is true now, in two or three short sentences",
        "stops": stops,
        "_message": f.message,
        "_next": "choose what this explains. Why the change is so: keep the stops with a role, and put the delta that carries the idea on the idea. How its parts connect: keep the named stops, in the order one concrete thing passes them, with what each hands on. Delete the rest (margin help walks)",
    });
    if !whole {
        v["_search"] = json!("ran out of time: _mentioned_in is not complete");
    }
    if let Some((name, _)) = trail {
        v["trail"] = json!(name);
    }
    Ok(v)
}

/// A story to fill in for how something works, from a map: the part, what it uses as the stops
/// that may follow, and what uses it as what leans on it. An edge of a map says that a part names
/// another, never what passes between them, so every link is the writer's to find.
pub fn draft_from_map(d: &crate::doc::Doc, part: &str) -> Result<Value, String> {
    let mut nodes: Vec<&Block> = Vec::new();
    crate::doc::walk(&d.blocks, &mut |b, _, _| {
        if b.kind == "node" {
            nodes.push(b);
        }
    });
    let name = |b: &Block| b.opt("text").unwrap_or(&b.id).to_string();
    let n = nodes.iter().find(|b| b.id == part || b.s("text") == part).ok_or_else(|| match nodes.is_empty() {
        true => format!("{} holds no map: margin graph import makes one", d.id),
        false => format!("no part {part:?} on the map in {}", d.id),
    })?;
    let stop = |b: &Block| json!({"name": name(b), "part": b.id, "title": "TODO", "why": "TODO", "takes": "TODO", "at": "TODO: src/x.rs: words of the line that shows it"});
    let mut first = stop(n);
    first.as_object_mut().unwrap().remove("takes");
    let by: Vec<Value> = nodes
        .iter()
        .filter(|b| b.strs("uses").contains(&n.id))
        .map(|b| json!({"role": "leans", "name": name(b), "part": b.id, "risk": "TODO"}))
        .collect();
    if !by.is_empty() {
        first["stops"] = json!(by);
    }
    let mut stops = vec![first];
    stops.extend(nodes.iter().filter(|b| b.id != n.id && n.strs("uses").contains(&b.id)).map(|b| stop(b)));
    Ok(json!({
        "title": "TODO: the question, as the reader would ask it",
        "gist": "TODO: its answer in two or three short sentences",
        "stops": stops,
        "_next": format!("one question a trail: follow one concrete thing through these parts, reorder and delete; then margin walk <name> --in {} < story.json", d.id),
    }))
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
        let f = |p: &str| Changed { path: p.into(), adds: 69, dels: 2, hunks: vec![(3, 9)], edits: vec![(3, 7)] };
        Facts {
            id: "pxqtspzl".into(),
            message: MESSAGE.into(),
            at: crate::util::parse_rfc3339("2026-01-01T12:00:00Z").unwrap(),
            files: vec![f("src/daemon.rs"), f("README.md")],
            lines: said("+    // the pipe was\n+    // too slow\n-/// ran in both"),
        }
    }

    fn walk(story: Value, notes: &[Note]) -> Result<Walk, String> {
        let mut s = json!({"change": "@", "title": "T", "gist": "It was wrong. It is right."});
        s.as_object_mut().unwrap().extend(story.as_object().unwrap().clone());
        let f = facts();
        let code = |id: Option<&str>, s: &Spot| match s.file.as_str() {
            "gone.rs" => Err("gone.rs: no such file".into()),
            file => Ok(Shown {
                block: id.map(|id| diffblock::plain(id, "a\nb\n", "a\nc\n", file, 1)),
                texts: vec!["a\nc".into()],
                changed: file == "src/daemon.rs",
            }),
        };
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
        let story = parse(&s.to_string())?;
        let facts = story.change.is_some().then_some(&f);
        build(&story, &World { facts, notes, other: &other, pick: &pick, code: &code, here: &|_, _| Some("/repo".into()) })
    }

    fn board(w: &Walk) -> crate::doc::Doc {
        let d: crate::doc::Doc = serde_json::from_value(json!({"id": "w", "blocks": w.doc["blocks"]})).unwrap();
        d.blocks.iter().for_each(|b| crate::doc::check_block(b).unwrap());
        d
    }

    fn end(w: &Walk) -> String {
        board(w).find("end").map(|b| b.s("text").to_string()).unwrap_or_default()
    }

    /// Every story written before stops: its beats become the line in reading order, what was
    /// turned down branches off it, and its hunks are the last stops.
    #[test]
    fn a_story_of_beats_is_a_trail() {
        let w = walk(
            json!({"beats": [{"beat": "open", "text": "None means two things."},
                             {"beat": "rejected", "title": "probe the lock", "text": "The probe could take it.", "quote": "Probing the lock was rejected"},
                             {"beat": "before", "show": [{"type": "strip", "lanes": [{"name": "cli", "steps": [{"at": 0, "text": "add"}]}]}]}],
                   "code": [{"file": "src/daemon.rs", "lines": "3-9", "say": "ensure() waits"}]}),
            &[],
        )
        .unwrap();
        let d = board(&w);
        let line: Vec<(&str, &str)> = d.find("trail").unwrap().children.iter().map(|b| (b.s("role"), b.s("text"))).collect();
        assert_eq!(line, [("wrong", "What was wrong"), ("open", "Still open"), ("", "ensure() waits")]);
        assert_eq!(d.parent_of("rejected").unwrap().id, "before", "a dead end hangs on the stop before it");
        assert_eq!(d.find("before").unwrap().children[0].kind, "strip");
        assert!(d.find("ensure-waits-code").unwrap().kind == "diff");
        assert_eq!(end(&w), "change pxqtspzl · also touched: 1 file the trail leaves out");
        assert!(w.warnings.iter().any(|l| l.contains("not on the trail: README.md")), "{:?}", w.warnings);
        assert!(w.warnings.iter().any(|l| l.contains("not told: a surprise")), "{:?}", w.warnings);
    }

    /// Changed or passed through is read off the change; a link with no code behind it is a guess,
    /// and what a stop cites is kept and not drawn.
    #[test]
    fn a_part_is_changed_by_its_code_and_a_link_without_code_is_a_guess() {
        let w = walk(
            json!({"stops": [
                {"name": "daemon", "why": "it waits", "code": "src/daemon.rs:3-9", "stops": [
                    {"role": "leans", "name": "pane", "risk": "It would wait too.", "at": "src/pane.rs: ensure(st)"},
                    {"role": "leans", "name": "hook", "risk": "Nobody looked."}]},
                {"name": "store", "takes": "a rev", "at": "src/store.rs:4"},
                {"name": "chat", "takes": "a line", "why": "it hears"}]}),
            &[],
        )
        .unwrap();
        let d = board(&w);
        let of = |id: &str| (d.find(id).unwrap().s("role").to_string(), d.find(id).unwrap().flag("guess"));
        assert_eq!(of("daemon"), ("changed".into(), false));
        assert_eq!(of("store"), ("through".into(), false));
        assert_eq!(of("chat"), ("".into(), true));
        assert_eq!((of("pane").1, of("hook").1), (false, true));
        assert_eq!(d.find("pane").unwrap().f["source"], json!([{"file": "src/pane.rs", "code": "a\nc", "root": "/repo"}]));
        assert!(d.find("pane").unwrap().children.is_empty(), "cited, not drawn");
        let err = |s: Value| walk(json!({"stops": [s]}), &[]).err().expect("refused");
        assert!(err(json!({"name": "x", "role": "changed", "why": "t", "at": "src/pane.rs:4"})).contains("does not change the lines it names"));
        assert!(err(json!({"name": "x", "why": "t", "at": "gone.rs:4"})).contains("no such file"));
        assert!(err(json!({"why": "t"})).contains("needs a title"));
        assert!(err(json!({"title": "x"})).contains("says nothing"));
        assert!(err(json!({"title": "x", "why": "t", "joins": true})).contains("only a branch"));
    }

    /// What an older story showed still compiles: columns stand one under the other, a question
    /// after the trail. On a map, the links inside a picture go with its ids.
    #[test]
    fn what_a_stop_shows_keeps_its_parts_and_links() {
        let w = walk(
            json!({"beats": [{"beat": "before", "show": [
                {"type": "columns", "children": [{"type": "text", "id": "l", "text": "x"}, {"type": "text", "text": "y"}]},
                {"type": "question", "id": "Q", "text": "Which?", "options": ["a", "b"]},
                {"type": "graph", "id": "g", "children": [{"type": "node", "id": "p", "uses": ["q", "host"], "target": "mg:head/q"}, {"type": "node", "id": "q"}]}]}]}),
            &[],
        )
        .unwrap();
        let d = board(&w);
        assert_eq!(d.find("before").unwrap().children.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["l", "before-show", "g"]);
        assert!(d.parent_of("Q").is_none() && d.find("Q").is_some());
        let s: Block = serde_json::from_value(as_section(&w, "how")).unwrap();
        let d: crate::doc::Doc = serde_json::from_value(json!({"id": "m", "blocks": [s]})).unwrap();
        let p = d.find("how-p").unwrap();
        assert_eq!((p.strs("uses"), p.s("target")), (vec!["how-q".to_string(), "host".into()], "mg:head/how-q"));
    }

    /// With no change there is nothing to have edited: no part is marked, and no line at the end.
    #[test]
    fn a_question_about_the_code_needs_no_change() {
        let w = walk(json!({"change": null, "stops": [{"name": "pane", "why": "t", "code": "src/daemon.rs:3-9"}]}), &[]).unwrap();
        let d = board(&w);
        assert_eq!((d.find("pane").unwrap().s("role"), end(&w).as_str()), ("", ""));
        assert!(w.warnings.is_empty(), "{:?}", w.warnings);
        let why = |at: Value| walk(json!({"change": null, "stops": [{"role": "dead-end", "title": "x", "why": "t", "at": at}]}), &[]).unwrap();
        let rebuilt = |at: Value| board(&why(at)).find("dead-end").unwrap().flag("rebuilt");
        assert!(rebuilt(json!([])) && !rebuilt(json!("src/pane.rs:4")), "a comment in the code is a source");
        assert!(walk(json!({"change": null, "stops": [{"title": "x", "why": "t", "quote": "q"}]}), &[])
            .err()
            .unwrap()
            .contains("a quote is of a change"));
        // on a map: one section whose ids are its own
        let s: Block = serde_json::from_value(as_section(&w, "howto")).unwrap();
        let d: crate::doc::Doc = serde_json::from_value(json!({"id": "m", "blocks": [s]})).unwrap();
        assert!(d.find("howto-pane").is_some() && d.find("howto-pane-code").is_some() && d.find("howto-title").is_none());
        d.blocks.iter().for_each(|b| crate::doc::check_block(b).unwrap());
    }

    /// A reason nobody wrote down is drawn as rebuilt whatever the writer calls it, and a citation
    /// that is not there is refused.
    #[test]
    fn a_reason_without_a_source_is_drawn_as_rebuilt_and_a_false_one_is_refused() {
        let notes = [note(1, "before", None), note(2, "tried", Some("ran")), note(3, "landed", None), note(4, "rejected", Some("argued"))];
        let one = |b: Value| walk(json!({"beats": [b]}), &notes);
        let rebuilt = |b: Value| {
            let id = b["beat"].as_str().unwrap().to_string();
            board(&one(b).unwrap()).find(&id).unwrap().flag("rebuilt")
        };
        assert!(rebuilt(json!({"beat": "rejected", "text": "t", "known": "argued"})));
        assert!(!rebuilt(json!({"beat": "rejected", "text": "t", "from": [2]})));
        assert!(rebuilt(json!({"beat": "rejected", "text": "t", "from": [4]})), "noted after the change landed");
        assert!(!rebuilt(json!({"beat": "rejected", "text": "t", "quote": "Probing the lock was rejected"})));
        assert!(!rebuilt(json!({"beat": "surprise", "text": "t", "quote": "the pipe was too slow"})), "a comment is a record too");
        assert!(!rebuilt(json!({"beat": "before", "text": "t"})), "the diff shows it");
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
        // a proof that was argued is not drawn as a check that was made
        let w = one(json!({"beat": "proof", "text": "t", "known": "argued"})).unwrap();
        assert!(board(&w).find("proof").unwrap().flag("guess"));
    }

    /// A pick margin recorded is a source for what it turned down, and for nothing else.
    #[test]
    fn a_recorded_pick_is_a_source_for_what_it_turned_down() {
        let beat = |b: &str, d: &str| json!({"stops": [{"role": b, "title": "x", "why": "t", "decision": d}]});
        let rebuilt = |w: &Walk| board(w).find("dead-end").unwrap().flag("rebuilt");
        let w = walk(beat("dead-end", "plan.Q1"), &[]).unwrap();
        assert!(!rebuilt(&w));
        assert_eq!(board(&w).find("dead-end").unwrap().f["source"][0]["answer"], "hash");
        assert!(walk(beat("dead-end", "plan.Q9"), &[]).err().unwrap().contains("no answer to plan.Q9 is recorded"));
        assert!(walk(beat("surprise", "plan.Q1"), &[]).err().unwrap().contains("what was turned down"));
        assert!(rebuilt(&walk(beat("dead-end", "plan.Q2"), &[]).unwrap()), "picked an hour after the commit");
        // picked once the change had landed, it is no record of the time
        assert!(rebuilt(&walk(beat("dead-end", "plan.Q1"), &[note(1, "landed", None)]).unwrap()));
    }

    #[test]
    fn a_long_walk_is_warned_about_then_refused_and_a_draft_is_not_a_walk() {
        let text = |n: usize| vec!["word"; n].join(" ");
        let one = |n: usize| json!({"stops": [{"role": "open", "title": "x", "why": text(n)}]});
        assert!(walk(one(40), &[]).unwrap().warnings.iter().all(|w| !w.contains("words")));
        let w = walk(one(250), &[]).unwrap().warnings;
        assert!(w[0].contains("its why is 250 words") && w.last().unwrap().contains("aim under 240"), "{w:?}");
        assert!(walk(one(400), &[]).err().unwrap().contains("360 is the most"));
        let many = json!({"stops": vec![json!({"title": "x", "why": "t"}); 8]});
        assert!(walk(many, &[]).unwrap().warnings.iter().any(|w| w.contains("8 stops on the line")));
        for s in [
            json!({"title": "x", "why": "TODO"}),
            json!({"title": "x", "why": "t", "stops": [{"name": "y", "risk": "TODO"}]}),
            json!({"title": "x", "at": "TODO: a"}),
        ] {
            assert!(walk(json!({"stops": [s]}), &[]).err().unwrap().contains("still holds a TODO"));
        }
        assert!(walk(json!({"_note": "for the writer", "stopz": []}), &[]).err().unwrap().contains("stopz"));
        assert!(walk(json!({}), &[]).err().unwrap().contains("without a stop"));
    }

    #[test]
    fn a_map_drafts_the_part_what_it_uses_and_what_leans_on_it() {
        let d: crate::doc::Doc = serde_json::from_value(json!({"id": "map", "blocks": [{"type": "graph", "id": "g", "children": [
            {"type": "node", "id": "n1", "text": "daemon", "uses": ["n2"]}, {"type": "node", "id": "n2", "text": "store"},
            {"type": "node", "id": "n3", "text": "pane", "uses": ["n1"]}]}]}))
        .unwrap();
        let v = draft_from_map(&d, "daemon").unwrap();
        assert_eq!(
            (&v["stops"][0]["name"], &v["stops"][0]["stops"][0]["name"], &v["stops"][1]["name"]),
            (&json!("daemon"), &json!("pane"), &json!("store"))
        );
        assert!(draft_from_map(&d, "nope").unwrap_err().contains("no part \"nope\""));
        parse(&v.to_string()).unwrap();
    }

    #[test]
    fn a_spot_names_lines_by_number_or_by_their_words() {
        assert_eq!(spot("a/b.rs:12-20").unwrap(), Spot { file: "a/b.rs".into(), at: At::Lines(12, 20) });
        assert_eq!(spot("./b.rs").unwrap(), Spot { file: "b.rs".into(), at: At::All });
        assert_eq!(spot("b.rs: fn  up() {").unwrap(), Spot { file: "b.rs".into(), at: At::Words("fn up() {".into()) });
        assert!(spot("b.rs:x").is_err());
        let all: Vec<&str> = "one\n  fn up() {\n    a\n\n    b\n  }\n  fn down()\nend".lines().collect();
        let of = |s: &str| lines_of(&all, &spot(s).unwrap());
        assert_eq!(of("b.rs: fn up"), Ok(Some((2, 6))), "to the line that closes its block");
        assert_eq!(of("b.rs: fn down"), Ok(Some((7, 7))));
        let sig: Vec<&str> = "fn up(\n    a: u8,\n) -> u8 {\n    a + 1\n}\nfn down()".lines().collect();
        assert_eq!(lines_of(&sig, &spot("b.rs: fn up(").unwrap()), Ok(Some((1, 5))), "a signature of several lines and its body");
        assert!(of("b.rs:7-9").is_err() && of("b.rs: fn gone").is_err());
    }

    #[test]
    fn the_names_a_change_defines_are_found_as_whole_words() {
        assert_eq!(defined("pub fn ensure(st: &Store) {\n  let fn_x = 1;\nclass Pane:\nconst AT: u8"), ["ensure", "Pane"]);
        assert!(says("x.ensure(y)", "ensure") && !says("ensured", "ensure") && !says("re_ensure", "ensure"));
    }

    #[test]
    fn a_diff_is_read_into_files_counts_and_hunks() {
        let d = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,2 @@\n--- gone\n+one\n+two\n@@ -9,0 +10,1 @@\n+near\n@@ -90 +95 @@\n-a\n+b\n\
                 diff --git a/d.md b/d.md\ndeleted file mode 100644\n--- a/d.md\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-a\n-b\n\
                 diff --git a/p.png b/p.png\nnew file mode 100644\nBinary files differ\n";
        let v = changed(d);
        let of: Vec<_> = v.iter().map(|f| (f.path.as_str(), f.adds, f.dels, f.hunks.clone(), f.edits.clone())).collect();
        assert_eq!(
            of,
            [
                ("x.rs", 4, 2, vec![(1, 10), (95, 95)], vec![(1, 2), (10, 1), (95, 1)]),
                ("d.md", 0, 2, vec![(1, 1)], vec![(0, 0)]),
                ("p.png", 0, 0, vec![], vec![])
            ]
        );
        // changed is said of the lines named, not of their file
        let x = |a, z| edits(&v, "x.rs", Some((a, z)));
        assert_eq!((x(2, 2), x(3, 9), x(9, 12), x(96, 99)), (true, false, true, false));
        assert!(edits(&v, "p.png", None) && !edits(&v, "y.rs", None));
        let cut = changed("diff --git a/x b/x\n@@ -5,2 +4,0 @@\n-a\n-b\n");
        let x = |a, z| edits(&cut, "x", Some((a, z)));
        assert_eq!((x(1, 4), x(3, 5), x(5, 9)), (false, true, false), "lines taken out change what they stood in");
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

    /// The indent all lines share goes, and the changed spans move with their text.
    #[test]
    fn a_delta_loses_the_indent_its_lines_share() {
        let rows = json!([{"l": 1, "r": 1, "lt": "    a", "rt": "    a", "lc": null, "rc": null}, {"l": null, "r": 2, "lt": null, "rt": "      b", "lc": null, "rc": [[6, 7, "normal"]]},
            {"l": 2, "r": 3, "lt": "", "rt": "", "lc": null, "rc": null}]);
        let mut b: Block = serde_json::from_value(json!({"type": "diff", "id": "d", "rows": rows})).unwrap();
        dedent(&mut b);
        let r = &b.f["rows"];
        assert_eq!((&r[0]["rt"], &r[1]["rt"], &r[1]["rc"], &r[2]["rt"]), (&json!("a"), &json!("  b"), &json!([[2, 3, "normal"]]), &json!("")));
        assert_eq!(diffblock::as_text(&b), " a\n+  b\n \n");
    }
}
