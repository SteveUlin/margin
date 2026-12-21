//! Assumptions that test themselves. A claim may carry a `check`: a source (source.rs) and its
//! parameters, as a watched row has (`check='has consumer.yaml "idempotent: true"'`). The daemon
//! runs it on the source's timer, and the claim says whether it holds.
//!
//! - like a watched row, it names a source and gives parameters, never a command: a board's
//!   writer cannot make the machine run something nobody registered;
//! - what to run is `<project>/checks.json`, kept in step with the boards by the writes that
//!   change them (`Store::sync_checks_locked`). A file of its own: a margin from before checks
//!   reads its registries as they were and leaves this one alone;
//! - what it found is a `tested` entry in the board's state.json under `<id>#check`, so every
//!   reader of the board has it. `ok` holds; `fail` and `idle` are broken; anything else is not
//!   an answer;
//! - an assumption is broken after two runs in a row said so, the second soon after the first,
//!   and holds again after one: a file caught half written breaks nothing;
//! - only a change of answer is an event (`broke`, and `held` after one). It is written to the
//!   log and to the claim, and calls nobody.

use crate::doc::{Block, Doc};
use crate::source::{Outcome, Output};
use crate::store::{Decision, State, Store};
use crate::watched::Stop;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// How soon after a first `broken` the second look is, in seconds.
const RECHECK: f64 = 3.0;
/// A check that keeps finding the same is asked less often, up to this many seconds apart: an
/// assumption holds for days, and a board may carry several.
const SLOWEST: f64 = 300.0;
/// Runs in a row with no answer before a claim that had one says it cannot be checked (one that
/// never had says it at once).
const NO_ANSWER: u32 = 3;
/// How often an unchanged answer is written again with its time, and how old one may be before a
/// reader stops believing it (the daemon is down). Apart by more than the slowest interval.
const REFRESH: f64 = 600.0;
pub const BELIEVED: f64 = 1200.0;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Check {
    pub board: String,
    pub id: String,
    /// The claim's `check` as written: another text is another check.
    pub check: String,
    pub source: String,
    /// Its parameters, a relative path made absolute where it was written.
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Registry {
    #[serde(default)]
    pub checks: Vec<Check>,
}

impl Registry {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("checks.json")
    }
    pub fn load_strict(dir: &Path) -> Result<Registry, String> {
        crate::store::read_registry(&Self::path(dir))
    }
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        crate::store::write_registry(&Self::path(dir), self)
    }
}

/// Is there a check to run in project `dir`? One that won't parse counts: the daemon stays up
/// until it reads again.
pub fn any(dir: &Path) -> bool {
    Registry::path(dir).exists() && Registry::load_strict(dir).map(|r| !r.checks.is_empty()).unwrap_or(true)
}

/// The words of a check: split at blanks, with `"…"` and `'…'` kept whole. No other shell
/// syntax: nothing here goes to a shell.
fn words(s: &str) -> Result<Vec<String>, String> {
    let (mut out, mut cur, mut quote) = (Vec::new(), None::<String>, None);
    for c in s.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.get_or_insert_default().push(c),
            None if c == '"' || c == '\'' => {
                cur.get_or_insert_default();
                quote = Some(c);
            }
            None if c.is_whitespace() => out.extend(cur.take()),
            None => cur.get_or_insert_default().push(c),
        }
    }
    if let Some(q) = quote {
        return Err(format!("a {q} is not closed"));
    }
    out.extend(cur);
    Ok(out)
}

/// The check `text` of claim `id`, ready to run: its source exists, its parameters have the
/// source's shape, and a relative path counts from `cwd`.
pub fn parse(home: &Path, cwd: Option<&Path>, board: &str, id: &str, text: &str) -> Result<Check, String> {
    let bad = |e: String| format!("{id}: check {text:?}: {e}");
    let mut w = words(text).map_err(bad)?;
    if w.is_empty() {
        return Err(bad("name a source and its parameters, as in has PATH TEXT".into()));
    }
    let source = w.remove(0);
    let src = crate::source::resolve(home, &source)
        .map_err(|e| bad(format!("{e}. A check names a source, never a command; for text in a file: has PATH TEXT, lacks PATH TEXT")))?;
    if src.builtin && crate::builtins::PATHS.contains(&source.as_str()) {
        if let Some(p) = w.first_mut().filter(|p| !p.starts_with('/') && !p.is_empty()) {
            let cwd = cwd.ok_or_else(|| bad(format!("the path {p:?} must be absolute here")))?;
            *p = cwd.join(p.strip_prefix("./").unwrap_or(p)).display().to_string();
        }
    }
    crate::source::check_params(&w).map_err(bad)?;
    if src.builtin {
        crate::builtins::check_args(&source, &w).map_err(bad)?;
    }
    Ok(Check { board: board.into(), id: id.into(), check: text.into(), source, args: w })
}

/// Every claim of `d` with a check, in board order.
fn wanted(d: &Doc) -> Vec<(String, String)> {
    let mut out = Vec::new();
    crate::doc::walk(&d.blocks, &mut |b, _, _| {
        if let Some(c) = text_of(b) {
            out.push((b.id.clone(), c.to_string()));
        }
    });
    out
}

fn text_of(b: &Block) -> Option<&str> {
    b.opt("check").filter(|c| b.kind == "claim" && !c.trim().is_empty())
}

/// The checks of board `d` that `was` did not have, parsed: a write that brings in one that
/// cannot run is refused before it lands.
pub fn fresh(home: &Path, cwd: Option<&Path>, d: &Doc, was: Option<&Doc>) -> Result<Vec<Check>, String> {
    let had = was.map(wanted).unwrap_or_default();
    wanted(d).into_iter().filter(|w| !had.contains(w)).map(|(id, c)| parse(home, cwd, &d.id, &id, &c)).collect()
}

/// The registry after a write to board `board` that left it as `d` (None: gone), with `new` the
/// checks it brought in.
pub fn synced(mut r: Registry, board: &str, d: Option<&Doc>, new: Vec<Check>) -> Registry {
    let want = d.map(wanted).unwrap_or_default();
    r.checks.retain(|c| c.board != board || (want.contains(&(c.id.clone(), c.check.clone())) && !new.iter().any(|n| n.id == c.id)));
    r.checks.extend(new);
    r
}

/// The checks of board `d` that `r` does not know: checks.json was lost or damaged, or the board
/// came back from the archive. As far as they can be told: a relative path counted from where it
/// was written, so one that leads nowhere from `cwd` is left, with a line that says so.
pub fn lost(r: &Registry, home: &Path, cwd: Option<&Path>, d: &Doc) -> (Vec<Check>, Vec<String>) {
    let (mut found, mut left) = (Vec::new(), Vec::new());
    for (id, text) in wanted(d) {
        if r.checks.iter().any(|c| c.board == d.id && c.id == id) {
            continue;
        }
        let there = |c: &Check| !crate::builtins::PATHS.contains(&c.source.as_str()) || c.args.first().is_none_or(|p| Path::new(p).exists());
        match parse(home, cwd, &d.id, &id, &text).ok().filter(there) {
            Some(c) => found.push(c),
            None => left.push(format!("nothing runs the check of {id} any more ({text}): write the check again, with a full path")),
        }
    }
    (found, left)
}

/// Is what check `c` was for gone: its board, its claim, or that check on it? A margin from before
/// checks takes a board away and leaves its checks. A board that will not read is not gone.
fn stray(st: &Store, c: &Check) -> bool {
    !st.exists(&c.board) || st.load(&c.board).is_ok_and(|d| d.find(&c.id).and_then(text_of) != Some(c.check.as_str()))
}

/// Take `c` off the list, if it is still stray under the lock.
fn forget(st: &Store, c: &Check) -> Result<(), String> {
    let _l = st.lock().map_err(|e| e.to_string())?;
    let mut r = Registry::load_strict(&st.dir())?;
    r.checks.retain(|x| x != c || !stray(st, x));
    r.save(&st.dir())
}

// ------------------------------------------------------------------ what it found

pub fn key(id: &str) -> String {
    format!("{id}#check")
}

/// What is known of a claim that has a check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Holds,
    Broke,
    /// It ran, and cannot tell.
    Unsure,
    /// Not run yet, or the last time it held is too long ago to go by.
    Unchecked,
}

/// The verdict on claim `b` at `wall`, with what the check said and when it was last asked
/// (epoch seconds); None for a claim with no check. An answer to another `check` text is none.
pub fn verdict<'a>(state: &'a State, b: &Block, wall: f64) -> Option<(Verdict, &'a str, Option<f64>)> {
    let text = text_of(b)?;
    let Some(v) = state.decisions.get(&key(&b.id)).filter(|d| d.kind == "tested" && d.value["check"] == text) else {
        return Some((Verdict::Unchecked, "", None));
    };
    let seen = v.value["seen"].as_str().and_then(crate::util::parse_rfc3339);
    let is = match v.value["is"].as_str() {
        // broken stays broken until something says otherwise; that it holds has to be recent
        Some("broke") => Verdict::Broke,
        _ if seen.is_none_or(|t| wall - t > BELIEVED) => Verdict::Unchecked,
        Some("holds") => Verdict::Holds,
        _ => Verdict::Unsure,
    };
    Some((is, v.value["said"].as_str().unwrap_or(""), seen))
}

/// Was claim `id` found broken when it was last asked? For a step that rests on it.
pub fn broke(state: &State, id: &str) -> bool {
    state.decisions.get(&key(id)).is_some_and(|d| d.kind == "tested" && d.value["is"] == "broke")
}

/// What an answer says of an assumption: None when it is no answer.
fn read(o: &Output) -> Option<bool> {
    match o.state.as_str() {
        "ok" => Some(true),
        "fail" | "idle" => Some(false),
        _ => None,
    }
}

/// Write what a check found, under the project lock: into state.json, and into the log when the
/// answer changed. Nothing when the claim is gone or carries another check by now.
fn write(st: &Store, c: &Check, is: &str, said: &str) -> Result<(), String> {
    let _l = st.lock().map_err(|e| e.to_string())?;
    let d = st.load(&c.board)?;
    let Some(b) = d.find(&c.id).filter(|b| text_of(b) == Some(c.check.as_str())) else { return Ok(()) };
    let mut s = st.state_rw(&c.board)?;
    let k = key(&c.id);
    let old = s.decisions.get(&k).filter(|d| d.value["check"] == c.check.as_str()).cloned();
    let was = old.as_ref().and_then(|d| d.value["is"].as_str()).unwrap_or("").to_string();
    let at = old.as_ref().filter(|_| was == is).map(|d| d.at.clone()).unwrap_or_else(|| st.stamp());
    // the last real answer: what `held` is measured against when one in between was no answer
    let last = if is == "unsure" { old.as_ref().and_then(|d| d.value["last"].as_str()).unwrap_or("").to_string() } else { is.to_string() };
    let before = old.as_ref().and_then(|d| d.value["last"].as_str()).unwrap_or("").to_string();
    let mut e = Decision {
        kind: "tested".into(),
        value: json!({"is": is, "said": said, "seen": st.stamp(), "check": c.check, "last": last}),
        by: format!("check:{}", c.id),
        at,
        reason: None,
        via: Some("check".into()),
        seq: old.map(|d| d.seq).unwrap_or(0),
        under: None,
        hash: None,
    };
    let event = match (before.as_str(), is) {
        ("broke", "broke") => None,
        (_, "broke") => Some("broke"),
        ("broke", "holds") => Some("held"),
        _ => None,
    };
    if let Some(kind) = event {
        let mut about = crate::record::about(&d, b);
        let rest: Vec<String> = resting(&d, &s, &c.id);
        if !rest.is_empty() {
            about["steps"] = json!(rest);
        }
        e.seq = st.append_about_locked(&c.board, &c.id, kind, json!(said), &e.by, "check", d.rev, about)?.seq;
    }
    s.decisions.insert(k, e);
    st.save_state_locked(&c.board, &s)
}

/// The open steps of `d` that rest on claim `id`.
pub fn resting(d: &Doc, s: &State, id: &str) -> Vec<String> {
    let mut out = Vec::new();
    crate::doc::walk(&d.blocks, &mut |b, _, _| {
        let open = || !matches!(crate::components::status_of(s, b).as_str(), "done" | "skipped");
        if b.kind == "todo" && b.strs("rests_on").iter().any(|r| r == id) && open() {
            out.push(b.id.clone());
        }
    });
    out
}

// ------------------------------------------------------------------ the thread

/// What the thread knows of one check between runs.
struct Entry {
    due: f64,
    /// `broken` once already: the next one counts.
    doubt: bool,
    /// Runs in a row with no answer, and with the same answer.
    misses: u32,
    same: u32,
    /// The answer last written, and when.
    wrote: Option<(String, f64)>,
}

/// The gap after a run: the source's interval, longer the longer the answer stays the same.
fn gap(every: f64, same: u32, misses: u32) -> f64 {
    if misses > 0 {
        return crate::watched::backoff(every, misses);
    }
    (every * (1.0 + same as f64 / 10.0)).min(SLOWEST).max(every)
}

/// Start the thread that runs the project's checks, one at a time. It ends as the watched rows'
/// does.
pub fn spawn(st: Store) -> Result<(Arc<Stop>, JoinHandle<()>), String> {
    let stop = Arc::new(Stop::default());
    let s2 = stop.clone();
    let join = std::thread::Builder::new().name("checks".into()).spawn(move || run(&st, &s2)).map_err(|e| e.to_string())?;
    Ok((stop, join))
}

fn run(st: &Store, stop: &Stop) {
    let dir = st.dir();
    let mut fw = crate::watch::Watch::new().dir(&dir, &["checks.json"]).interrupt(crate::daemon::exit_fd()).interrupt(stop.fd());
    let mut reg = Registry::default();
    let mut entries: HashMap<(String, String), (Check, Entry)> = HashMap::new();
    while !stop.stopped() {
        // one that won't parse is not "none": the last that parsed stays in force
        if let Ok(r) = Registry::load_strict(&dir) {
            reg = r;
        }
        entries.retain(|_, (c, _)| reg.checks.contains(c));
        for c in &reg.checks {
            entries
                .entry((c.board.clone(), c.id.clone()))
                .or_insert_with(|| (c.clone(), Entry { due: 0.0, doubt: false, misses: 0, same: 0, wrote: None }));
        }
        let now = crate::util::epoch_now();
        let next = entries.values_mut().min_by(|a, b| a.1.due.total_cmp(&b.1.due));
        let Some((c, e)) = next else {
            fw.wait(None);
            continue;
        };
        if e.due > now {
            fw.wait(Some(Duration::try_from_secs_f64(e.due - now).unwrap_or(Duration::ZERO)));
            continue;
        }
        if stray(st, c) && forget(st, c).is_ok() {
            // read again at the top; should the list not have changed, not at once
            e.due = now + SLOWEST;
            continue;
        }
        if !look(st, stop, c, e) {
            return;
        }
    }
}

/// Run check `c` once and write what changed. False when it was stopped.
fn look(st: &Store, stop: &Stop, c: &Check, e: &mut Entry) -> bool {
    let ctx =
        crate::source::Ctx { home: st.home.clone(), project: st.project.clone(), board: c.board.clone(), watch: c.id.clone(), state: String::new() };
    let (outcome, every) = match crate::source::resolve(&st.home, &c.source) {
        Err(why) => (Outcome::Broken(why), 30.0),
        Ok(src) => match crate::source::run_once(&src, &c.args, &ctx, None, &[stop.fd(), crate::daemon::exit_fd()], &|| stop.stopped()) {
            None => return false,
            Some(r) => (r.outcome, crate::watched::interval(None, &src).0),
        },
    };
    let now = crate::util::epoch_now();
    let found = match &outcome {
        Outcome::Live(o) | Outcome::Done(o) => read(o).map(|ok| (ok, o.result.clone())).ok_or_else(|| o.result.clone()),
        Outcome::Later => Err("cannot tell right now".into()),
        Outcome::Broken(why) => Err(why.clone()),
    };
    let clean = |s: &str| crate::source::clean(s, crate::source::CUT_RESULT * 2, false);
    let say = match found {
        Ok((false, _)) if !e.doubt && e.wrote.as_ref().is_none_or(|w| w.0 != "broke") => {
            (e.doubt, e.misses, e.due) = (true, 0, now + RECHECK.min(every));
            return true;
        }
        Ok((ok, said)) => {
            (e.doubt, e.misses) = (false, 0);
            Some((if ok { "holds" } else { "broke" }, clean(&said)))
        }
        Err(why) => {
            e.misses += 1;
            (e.misses >= NO_ANSWER || e.wrote.is_none()).then(|| ("unsure", clean(&why)))
        }
    };
    if let Some((is, said)) = say {
        let news = e.wrote.as_ref().is_none_or(|w| w.0 != is);
        e.same = if news { 0 } else { e.same + 1 };
        // a write that fails (a file that will not read) is tried again at the next run
        if (news || e.wrote.as_ref().is_some_and(|w| now - w.1 >= REFRESH)) && write(st, c, is, &said).is_ok() {
            e.wrote = Some((is.to_string(), now));
        }
    }
    e.due = now + gap(every, e.same, e.misses);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::temp_store;

    #[test]
    fn a_check_is_split_as_a_shell_would_and_no_further() {
        let w = |s: &str| words(s).unwrap();
        assert_eq!(w(r#"has a.yaml "idempotent: true""#), ["has", "a.yaml", "idempotent: true"]);
        assert_eq!(w("lacks src 'x \"y\"'  "), ["lacks", "src", "x \"y\""]);
        assert_eq!(w("a \"\" $(b);c"), ["a", "", "$(b);c"]);
        assert!(words("has 'x").is_err());
    }

    fn board(st: &Store, check: &str) -> Check {
        let d = json!({"id": "b", "blocks": [
            {"type": "claim", "id": "A1", "text": "X holds", "check": check},
            {"type": "todo", "id": "t1", "text": "on it", "rests_on": ["A1"]},
            {"type": "todo", "id": "t2", "text": "off it"}]});
        st.put(serde_json::from_value(d).unwrap(), None).unwrap();
        Registry::load_strict(&st.dir()).unwrap().checks.into_iter().find(|c| c.id == "A1").unwrap()
    }

    fn found(st: &Store, wall: f64) -> Verdict {
        verdict(&st.state("b"), st.load("b").unwrap().find("A1").unwrap(), wall).unwrap().0
    }

    /// A list that will not read stops no write and is not written over; once it is gone, the next
    /// write brings back what the board asks for, and says what it could not.
    #[test]
    fn a_lost_list_comes_back_and_a_damaged_one_stops_no_write() {
        let st = temp_store();
        let c = board(&st, "port 5432");
        let p = Registry::path(&st.dir());
        let set = |t: &str| st.patch("b", &[crate::doc::Op::Set { id: "t2".into(), field: "text".into(), value: json!(t) }], None);
        std::fs::write(&p, "{\"che").unwrap();
        let at = st.last_seq();
        set("landed").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"che", "left to be mended");
        assert_eq!(st.events_since(at).len(), 1, "and its history was written");
        std::fs::remove_file(&p).unwrap();
        set("again").unwrap();
        assert_eq!(Registry::load_strict(&st.dir()).unwrap().checks, std::slice::from_ref(&c));
        let d: Doc =
            serde_json::from_value(json!({"id": "b", "blocks": [{"type": "claim", "id": "A1", "text": "x", "check": "has no/such.yaml x"}]}))
                .unwrap();
        let (found, left) = lost(&Registry::default(), &st.home, Some(Path::new("/")), &d);
        assert!(found.is_empty() && left[0].contains("nothing runs the check of A1"), "{left:?}");
        // the board taken away by a margin that knows no checks
        assert!(!stray(&st, &c));
        std::fs::rename(st.dir().join("b"), st.dir().join(".gone")).unwrap();
        assert!(stray(&st, &c));
        forget(&st, &c).unwrap();
        assert!(!any(&st.dir()));
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// Only a change of answer is an event; `held` only after a `broke`, also with a spell of no
    /// answer in between; an old `holds` is not believed and an old `broke` still is.
    #[test]
    fn a_change_of_answer_is_one_event() {
        let st = temp_store();
        let c = board(&st, "port 5432");
        let at = st.last_seq();
        let now = crate::util::epoch_now();
        assert_eq!(found(&st, now), Verdict::Unchecked);
        for (is, v) in [
            ("holds", Verdict::Holds),
            ("broke", Verdict::Broke),
            ("broke", Verdict::Broke),
            ("unsure", Verdict::Unsure),
            ("broke", Verdict::Broke),
            ("unsure", Verdict::Unsure),
            ("holds", Verdict::Holds),
        ] {
            write(&st, &c, is, "said").unwrap();
            assert_eq!(found(&st, now), v, "{is}");
        }
        let evs = st.events_since(at);
        assert_eq!(evs.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["broke", "held"]);
        assert_eq!((evs[0].about["text"].as_str(), &evs[0].about["steps"]), (Some("X holds"), &json!(["t1"])));
        assert!(evs.iter().all(|e| crate::record::keep(e) && !crate::store::is_decision(e)));
        assert_eq!(found(&st, now + BELIEVED + 60.0), Verdict::Unchecked);
        write(&st, &c, "broke", "said").unwrap();
        assert_eq!(found(&st, now + BELIEVED + 60.0), Verdict::Broke);
    }

    /// The registry follows the board: another check text is another check, whose old answer
    /// says nothing; a claim removed and a board archived take theirs along, state and all.
    #[test]
    fn checks_follow_their_claims() {
        let st = temp_store();
        let c = board(&st, "port 5432");
        write(&st, &c, "broke", "closed").unwrap();
        let set = |f: &str, v: &str| crate::doc::Op::Set { id: "A1".into(), field: f.into(), value: json!(v) };
        st.patch("b", &[set("text", "X still holds")], None).unwrap();
        assert_eq!(found(&st, crate::util::epoch_now()), Verdict::Broke, "the same check");
        st.patch("b", &[set("check", "port 5433")], None).unwrap();
        assert_eq!(found(&st, crate::util::epoch_now()), Verdict::Unchecked);
        assert_eq!(Registry::load_strict(&st.dir()).unwrap().checks[0].args, ["5433"]);
        // the run that was in flight for the old text writes nothing
        write(&st, &c, "holds", "listening").unwrap();
        assert_eq!(found(&st, crate::util::epoch_now()), Verdict::Unchecked);
        assert!(st.patch("b", &[set("check", "rm -rf /")], None).unwrap_err().contains("never a command"));
        st.patch("b", &[crate::doc::Op::Rm { id: "A1".into() }], None).unwrap();
        assert!(!any(&st.dir()) && !st.state("b").decisions.contains_key(&key("A1")));
        board(&st, "port 5432");
        assert!(any(&st.dir()));
        st.archive("b").unwrap();
        assert!(!any(&st.dir()));
    }

    #[test]
    fn an_answer_that_stays_the_same_is_asked_for_less() {
        assert_eq!(gap(30.0, 0, 0), 30.0);
        assert!(gap(30.0, 5, 0) > 30.0 && gap(30.0, 1000, 0) == SLOWEST);
        assert_eq!(gap(3600.0, 1000, 0), 3600.0, "never sooner than the source asks");
        assert!(gap(30.0, 0, 3) > 30.0);
        // a living daemon's answer is always believed
        const { assert!(SLOWEST + REFRESH < BELIEVED) };
    }
}
