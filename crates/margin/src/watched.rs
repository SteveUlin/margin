//! Watched rows: a row on a board that keeps itself current. A *watch* names a source
//! (source.rs) and gives it parameters; the daemon's scheduler (the thread at the end of this
//! file) runs that source on a timer and writes what it says into the row, as the row's owner.
//! No model and no pane takes part in an update: a check is a child process and one file write.
//!
//! - the registry is `<project>/watches.json`; each watch's status (what the scheduler knows:
//!   its last check, its next, broken runs in a row) and log are in `<project>/watches/`;
//! - the row belongs to its watch: a claim of kind `watch` owning exactly the row's id
//!   (`store::owns`), its blocks in `<board>/owned/watch.<id>.json`;
//! - what a check says becomes the row by `block_for`, a pure function: a `tr` under a table, a
//!   `row` anywhere else;
//! - the schedule is a few pure functions of `now` (interval, jitter, backoff, the spread after a
//!   daemon start), so its tests hold the clock;
//! - a finished watch (exit 10, `done`, `--until`) writes its last state, leaves the registry,
//!   and its row goes back to the board's layout as ordinary content (the path `owner rm` takes).

use crate::doc::{Block, Op};
use crate::source::{Outcome, Output, Source};
use crate::store::{Claim, Store};
use crate::util::valid_id;
use crate::watch::Waker;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::Duration;

/// A watch that does not say how long to live asks for a day. Why a default: a row nobody
/// removed must not poll forever.
pub const LIFETIME: f64 = 86400.0;
/// Broken runs in a row before a watch gives up (`failed`). A `cannot tell now` (exit 11) is
/// never one of them.
pub const GIVE_UP: u32 = 5;
/// Every event a watch writes.
pub const EVENTS: &[&str] = &["watch.done", "watch.changed", "watch.failed", "watch.expired"];
/// Backoff: at most this many intervals, and at most an hour, between two checks.
pub const BACKOFF_INTERVALS: f64 = 16.0;
pub const BACKOFF_MAX: f64 = 3600.0;
/// After a daemon start, an overdue watch is due within this long (or its interval, if shorter).
pub const START_SPREAD: f64 = 10.0;
/// A lifetime that ran out and could not be written as expired is tried again after this long,
/// or at the next change of the registry.
pub const EXPIRE_RETRY: f64 = 1.0;

fn d_lifetime() -> Option<f64> {
    Some(LIFETIME)
}
fn d_live() -> String {
    "live".into()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Watch {
    pub board: String,
    /// The row's id on the board: what the watch owns.
    pub id: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// The interval it asked for (`--every`), in seconds; None: the source's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<f64>,
    /// States that also finish it (`--until`); `settled` is any but running and waiting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub until: Vec<String>,
    /// How long it asks (`--for`), from `started`; None: never stops by itself.
    #[serde(rename = "for", default = "d_lifetime")]
    pub lifetime: Option<f64>,
    /// How long a finished row stays before the pane clears it (`--keep`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<f64>,
    /// The layout block it sits under (`--in`); None: the top level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Its place among the parent's children when it was added (`--after`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// What the row says, over the source's text (`--text`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// No toast when it finishes, fails or recovers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    /// `live` (checked on its schedule), `failed` (the source gave up: `reason`), `expired`
    /// (its `--for` ran out). A finished watch is not here at all.
    #[serde(default = "d_live")]
    pub state: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    pub added: String,
    /// When its lifetime started: `added`, or the last `resume`. A status that names another
    /// start is from before that resume, and its counters start over.
    pub started: String,
}

impl Watch {
    /// Who its writes and events are by.
    pub fn by(&self) -> String {
        format!("watch:{}", self.id)
    }
    pub fn claim(&self) -> Claim {
        Claim { feed: self.id.clone(), owns: self.id.clone(), kind: "watch" }
    }
    /// Is it checked on its schedule?
    pub fn live(&self) -> bool {
        self.state == "live" && !self.paused
    }
    /// `SOURCE ARGS`: what the row says with no `--text` and no text from the source.
    pub fn label(&self) -> String {
        std::iter::once(self.source.as_str()).chain(self.args.iter().map(String::as_str)).collect::<Vec<_>>().join(" ")
    }
    /// Does state `s` finish it? (A source's own done always does.)
    pub fn finishes(&self, s: &str) -> bool {
        self.until.iter().any(|u| u == s || (u == "settled" && s != "running" && s != "waiting"))
    }
    /// When its lifetime runs out (epoch seconds); None: never.
    pub fn ends(&self) -> Option<f64> {
        Some(crate::util::parse_rfc3339(&self.started)? + self.lifetime?)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Registry {
    #[serde(default)]
    pub watches: Vec<Watch>,
}

/// The one message for a watch that is not registered ("no watch …": exit code 3).
pub fn missing(board: &str, id: &str) -> String {
    format!("no watch {id:?} on {board}: margin watch ls lists them; margin watch add {board} {id} SOURCE [ARGS...] makes one")
}

impl Registry {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("watches.json")
    }
    /// For display: empty when there is none or it won't parse.
    pub fn load(dir: &Path) -> Registry {
        Self::load_strict(dir).unwrap_or_default()
    }
    /// Only a missing watches.json is empty; one that won't read or parse is an error, so
    /// ownership checks never read "nothing owned".
    pub fn load_strict(dir: &Path) -> Result<Registry, String> {
        crate::store::read_registry(&Self::path(dir))
    }
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        crate::store::write_registry(&Self::path(dir), self)
    }
    pub fn get(&self, board: &str, id: &str) -> Option<&Watch> {
        self.watches.iter().find(|w| w.board == board && w.id == id)
    }
    pub fn get_mut(&mut self, board: &str, id: &str) -> Option<&mut Watch> {
        self.watches.iter_mut().find(|w| w.board == board && w.id == id)
    }
    pub fn remove(&mut self, board: &str, id: &str) -> Result<Watch, String> {
        let i = self.watches.iter().position(|w| w.board == board && w.id == id).ok_or_else(|| missing(board, id))?;
        Ok(self.watches.remove(i))
    }
    /// The claims on board `art`: one per watch, owning exactly its id.
    pub fn claims(&self, art: &str) -> Vec<Claim> {
        self.watches.iter().filter(|w| w.board == art).map(Watch::claim).collect()
    }
    /// Every claim in the registry, with its board.
    pub fn all_claims(&self) -> Vec<(String, Claim)> {
        self.watches.iter().map(|w| (w.board.clone(), w.claim())).collect()
    }
    /// Is any watch checked on its schedule? What keeps the daemon up.
    pub fn any_live(&self) -> bool {
        self.watches.iter().any(Watch::live)
    }
}

/// Is a watch in project `dir` checked on its schedule? (False for a registry that won't parse:
/// the daemon's own loop reads it strictly.)
pub fn any_live(dir: &Path) -> bool {
    Registry::path(dir).exists() && Registry::load(dir).any_live()
}

/// Change the registry under the project lock. A watch that goes gives its row back to the
/// board's layout first (as `owner rm` does), where it is ordinary content.
pub fn edit_registry<T>(st: &Store, f: impl FnOnce(&mut Registry) -> Result<T, String>) -> Result<T, String> {
    let _l = st.lock().map_err(|e| e.to_string())?;
    edit_registry_locked(st, f)
}

/// `edit_registry` for a caller that holds the lock.
pub fn edit_registry_locked<T>(st: &Store, f: impl FnOnce(&mut Registry) -> Result<T, String>) -> Result<T, String> {
    let mut r = Registry::load_strict(&st.dir())?;
    let before = r.all_claims();
    let out = f(&mut r)?;
    st.claims_going_locked(&before, &r.all_claims())?;
    r.save(&st.dir())?;
    st.claims_came_locked(&before, &r.all_claims());
    Ok(out)
}

// ------------------------------------------------------------------ status and log

/// What the scheduler knows of one watch, beside the registration: written by the daemon only.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Status {
    /// The registration's `started` this status counts from.
    #[serde(default)]
    pub started: String,
    /// Checks run since then.
    #[serde(default)]
    pub checks: u64,
    /// The state the source reported last (`MARGIN_STATE`), and its result.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub result: String,
    /// The source's last `text`, `target` and `since`: what the row keeps when the watch gives up.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub since: String,
    /// The last check's end (RFC 3339) and outcome: live, done, later, broken.
    #[serde(default)]
    pub last_check: String,
    #[serde(default)]
    pub last_outcome: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_error: String,
    /// Broken runs in a row (to `GIVE_UP`), and broken-or-later runs in a row (the backoff's n).
    #[serde(default)]
    pub fails: u32,
    #[serde(default)]
    pub misses: u32,
    /// When the next check is due (epoch seconds); 0: at once.
    #[serde(default)]
    pub due: f64,
    /// The check in flight, if any: its start (RFC 3339).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub running: String,
}

pub fn dir(st: &Store) -> PathBuf {
    st.dir().join("watches")
}
fn file(st: &Store, board: &str, id: &str, ext: &str) -> PathBuf {
    dir(st).join(format!("{board}.{id}.{ext}"))
}
pub fn status_path(st: &Store, board: &str, id: &str) -> PathBuf {
    file(st, board, id, "status.json")
}
pub fn log_path(st: &Store, board: &str, id: &str) -> PathBuf {
    file(st, board, id, "log")
}
pub fn read_status(st: &Store, board: &str, id: &str) -> Option<Status> {
    std::fs::read_to_string(status_path(st, board, id)).ok().and_then(|s| serde_json::from_str(&s).ok())
}
pub fn write_status(st: &Store, board: &str, id: &str, s: &Status) {
    let _ = std::fs::create_dir_all(dir(st));
    let _ = crate::store::write_atomic(&status_path(st, board, id), serde_json::to_string_pretty(s).unwrap().as_bytes());
}
pub fn log(st: &Store, w: &Watch) -> crate::handler::Log {
    crate::handler::Log::new(log_path(st, &w.board, &w.id), false)
}

// ------------------------------------------------------------------ the row

/// Where the row goes: a `row` (anywhere but a table), or a `tr` of a table with these
/// columns, as (key, kind).
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Row,
    Table(Vec<(String, String)>),
}

/// How fresh a write says it is: `as_of` (the check's time), and the lengths after it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fresh {
    pub as_of: String,
    pub stale_after: Option<f64>,
    pub expires_after: Option<f64>,
}

/// The glyph a state draws as on a row (the `state` column's value).
pub fn glyph(state: &str) -> &'static str {
    crate::source::STATES.iter().find(|(s, _)| *s == state).map(|(_, g)| *g).unwrap_or("idle")
}

/// What a check said, as the watch's row. Pure.
///
/// - a `row`: `glyph` from the state, `text`, `aside` from the result, and `since`, `detail`,
///   `target`, and `tag` and `who` when the output has them as text;
/// - a `tr`: each column whose key is a key of the output gets that value (a `state` column of
///   kind `state` the glyph's name, of any other kind the word); `target` and `detail` are the
///   row's own.
///
/// The text is `--text`, else the source's, else `SOURCE ARGS`.
pub fn block_for(w: &Watch, o: &Output, place: &Place, fresh: &Fresh) -> Block {
    let text = w.text.clone().filter(|t| !t.is_empty()).or_else(|| Some(o.text.clone()).filter(|t| !t.is_empty())).unwrap_or_else(|| w.label());
    let mut f = Map::new();
    let put = |f: &mut Map<String, Value>, k: &str, v: &str| {
        if !v.is_empty() {
            f.insert(k.into(), Value::String(v.into()));
        }
    };
    let kind = match place {
        Place::Row => {
            put(&mut f, "glyph", glyph(&o.state));
            put(&mut f, "text", &text);
            put(&mut f, "aside", &o.result);
            put(&mut f, "since", &o.since);
            put(&mut f, "detail", &o.detail);
            put(&mut f, "target", &o.target);
            for k in ["tag", "who"] {
                if let Some(v) = o.extra.get(k).and_then(|v| v.as_str()) {
                    put(&mut f, k, v);
                }
            }
            "row"
        }
        Place::Table(cols) => {
            let mut cells = Map::new();
            for (key, ck) in cols {
                let v = match key.as_str() {
                    "state" if ck == "state" => json!(glyph(&o.state)),
                    "state" => json!(o.state),
                    "text" => json!(text),
                    "result" => json!(o.result),
                    "since" if !o.since.is_empty() => json!(o.since),
                    "detail" => json!(o.detail),
                    "target" => json!(o.target),
                    k => match o.extra.get(k) {
                        Some(v) => v.clone(),
                        None => continue,
                    },
                };
                if v != json!("") {
                    cells.insert(key.clone(), v);
                }
            }
            f.insert("cells".into(), Value::Object(cells));
            put(&mut f, "detail", &o.detail);
            put(&mut f, "target", &o.target);
            "tr"
        }
    };
    put(&mut f, "as_of", &fresh.as_of);
    if let Some(s) = fresh.stale_after {
        f.insert("stale_after".into(), json!(crate::owner::fmt_secs(round_len(s))));
    }
    if let Some(s) = fresh.expires_after {
        f.insert("expires_after".into(), json!(crate::owner::fmt_secs(round_len(s))));
    }
    Block { kind: kind.into(), id: w.id.clone(), children: Vec::new(), f }
}

/// A length as a row stores it: whole seconds, or tenths under ten seconds.
fn round_len(s: f64) -> f64 {
    if s >= 10.0 {
        s.ceil()
    } else {
        (s * 10.0).ceil() / 10.0
    }
}

/// A length in the fewest words, days included: `1d`, `90s`, `10m`.
pub fn fmt_len(s: f64) -> String {
    if s >= 86400.0 && s % 86400.0 == 0.0 {
        format!("{}d", s / 86400.0)
    } else {
        crate::owner::fmt_secs(s)
    }
}

/// The row before the first check has answered.
pub fn checking() -> Output {
    Output { state: "running".into(), result: "checking…".into(), ..Output::default() }
}

/// Where the row of `w` goes on board `d`: under a table, a `tr` with its columns.
pub fn place_in(d: &crate::doc::Doc, parent: Option<&str>) -> Result<Place, String> {
    let Some(p) = parent else { return Ok(Place::Row) };
    let b = d.find(p).ok_or_else(|| format!("no block {p:?} in {} to put the row under (--in): margin show {}", d.id, d.id))?;
    Ok(if b.kind == "table" { Place::Table(crate::doc::check_columns(b)?) } else { Place::Row })
}

// ------------------------------------------------------------------ the schedule (pure)

/// The interval a watch is checked at: its `--every`, else the source's, never below the
/// source's floor. The bool says it was raised.
pub fn interval(every: Option<f64>, src: &Source) -> (f64, bool) {
    let want = every.unwrap_or(src.every);
    let min = src.min();
    if want < min {
        (min, true)
    } else {
        (want, false)
    }
}

/// A fraction in 0..1 from a hash of the board, the id and `n`: repeatable, and never the same
/// for two neighbours.
fn frac(board: &str, id: &str, n: u64) -> f64 {
    let mut h = crate::util::fnv64(format!("{board}\0{id}\0{n}").as_bytes());
    // FNV leaves strings that differ in their last bytes close in the high bits: mix them
    // (splitmix64's finalizer), or neighbours and successive checks share a jitter
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58476d1ce4e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d049bb133111eb);
    h ^= h >> 31;
    // the top 53 bits: as many as an f64 holds exactly
    (h >> 11) as f64 / (1u64 << 53) as f64
}

/// The jitter of check `n`: 0.9 to 1.1, so neighbours never fall into step.
pub fn jitter(board: &str, id: &str, n: u64) -> f64 {
    0.9 + 0.2 * frac(board, id, n)
}

/// The gap before the next check after `misses` broken-or-later runs in a row: the interval
/// doubled each time, at most 16 intervals and at most an hour, and never less than the interval.
pub fn backoff(interval: f64, misses: u32) -> f64 {
    if misses == 0 {
        return interval;
    }
    let grown = interval * 2f64.powi(misses.min(32) as i32);
    grown.min(interval * BACKOFF_INTERVALS).min(BACKOFF_MAX).max(interval)
}

/// When check `n + 1` is due, given that check `n` ended at `end`: the gap from the end of one
/// check to the start of the next, with its backoff and jitter.
pub fn next_due(end: f64, interval: f64, misses: u32, board: &str, id: &str, n: u64) -> f64 {
    end + backoff(interval, misses) * jitter(board, id, n)
}

/// When a watch is due as a daemon starts: a time still ahead stays; one that has passed (the
/// daemon was down) is due within `min(interval, 10 s)` at a point its hash picks, so a restart
/// is not a burst; a watch never checked (`due` None) is due at once.
pub fn start_due(now: f64, due: Option<f64>, interval: f64, board: &str, id: &str) -> f64 {
    match due {
        None => now,
        Some(d) if d > now => d,
        Some(_) => now + frac(board, id, u64::MAX) * interval.min(START_SPREAD),
    }
}

/// How long a live row stays fresh: three intervals, and at least an interval and a timeout.
pub fn stale_after(interval: f64, timeout: f64) -> f64 {
    (3.0 * interval).max(interval + timeout)
}

/// `--until`: a comma list of states, or `settled`.
pub fn parse_until(s: &str) -> Result<Vec<String>, String> {
    let words: Vec<&str> = crate::source::STATES.iter().map(|(s, _)| *s).collect();
    s.split(',')
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(|w| {
            if w == "settled" || words.contains(&w) {
                Ok(w.to_string())
            } else {
                Err(format!("--until {w:?}: one of {} or settled", words.join(" ")))
            }
        })
        .collect()
}

// ------------------------------------------------------------------ adding and removing

/// `margin watch add`: register `w` and write its first row (`checking…`), under the project
/// lock, so the checks and the registration are one step. Refused, with nothing written: a board
/// that does not exist, an id the board already has, an id another claim covers or that covers
/// one (by `store::owns`, so `run-1` and `run-12` are apart), a parent or sibling that is not
/// there.
///
/// Returns the log's last seq as it was before the watch could append anything: read under the
/// lock that every append and every check's commit takes, before the registration is saved, so
/// each event of this watch has a greater seq (`margin wait --since`).
pub fn add(st: &Store, w: &Watch, src: &Source) -> Result<u64, String> {
    if !valid_id(&w.id) || w.id.ends_with(['-', '_']) {
        return Err(format!("bad row id {:?}: letters, digits, - and _, not ending in - or _", w.id));
    }
    let _l = st.lock().map_err(|e| e.to_string())?;
    let reg = Registry::load_strict(&st.dir())?;
    if reg.get(&w.board, &w.id).is_some() {
        return Err(format!("{} already has a watch {:?}: margin watch rm {} {} first", w.board, w.id, w.board, w.id));
    }
    if !st.exists(&w.board) {
        return Err(st.missing(&w.board));
    }
    let covers = |a: &str, b: &str| crate::store::owns(a, b) || crate::store::owns(b, a);
    if let Some(c) = st.claims_strict(&w.board)?.into_iter().find(|c| covers(&c.owns, &w.id)) {
        return Err(format!(
            "row id {:?} collides with {} {} (owns {:?} in {}); one id has one owner: pick another id",
            w.id, c.kind, c.feed, c.owns, w.board
        ));
    }
    let seq = st.last_seq();
    let d = st.load(&w.board)?;
    let mut taken = Vec::new();
    crate::doc::walk(&d.blocks, &mut |b, _, _| {
        if crate::store::owns(&w.id, &b.id) {
            taken.push(b.id.clone());
        }
    });
    if let Some(t) = taken.first() {
        return Err(format!("{} already has a block {t:?} under the id {:?}: pick another id, or margin rm {} {t} first", w.board, w.id, w.board));
    }
    let place = place_in(&d, w.parent.as_deref())?;
    if let Some(a) = &w.after {
        let sibs = match &w.parent {
            Some(p) => d.find(p).map(|b| &b.children),
            None => Some(&d.blocks),
        };
        if !sibs.map(|s| s.iter().any(|b| b.id == *a)).unwrap_or(false) {
            return Err(format!("--after {a:?}: no such block beside it in {}", w.parent.as_deref().unwrap_or("the top level")));
        }
    }
    let (every, _) = interval(w.every, src);
    let fresh = Fresh { as_of: st.stamp(), stale_after: Some(stale_after(every, src.timeout)), expires_after: None };
    let op = Op::Add { parent: w.parent.clone(), block: block_for(w, &checking(), &place, &fresh), before: None, after: w.after.clone() };
    // the write as it would land, before anything is saved: a row the board refuses is refused here
    d.clone().apply(&op)?;
    let mut r = reg;
    r.watches.push(w.clone());
    r.save(&st.dir())?;
    match st.watch_write_locked(&w.board, &w.claim(), &op) {
        Ok(_) => Ok(seq),
        Err(e) => {
            // nothing half-made: the registration goes again
            r.watches.retain(|x| !(x.board == w.board && x.id == w.id));
            let _ = r.save(&st.dir());
            Err(e)
        }
    }
}

/// `margin watch rm`: unregister it. Its row goes too, unless `keep_row` gives it back to the
/// board's layout as an ordinary row. Its status and log go.
pub fn remove(st: &Store, board: &str, id: &str, keep_row: bool) -> Result<Watch, String> {
    let _l = st.lock().map_err(|e| e.to_string())?;
    let w = if keep_row {
        edit_registry_locked(st, |r| r.remove(board, id))?
    } else {
        let mut r = Registry::load_strict(&st.dir())?;
        let w = r.remove(board, id)?;
        st.drop_owned_locked(board, &w.claim())?;
        r.save(&st.dir())?;
        w
    };
    let _ = std::fs::remove_file(status_path(st, board, id));
    let _ = std::fs::remove_file(log_path(st, board, id));
    let _ = std::fs::remove_file(log_path(st, board, id).with_extension("log.1"));
    Ok(w)
}

// ------------------------------------------------------------------ the scheduler

/// At most this many checks run at once in one daemon, and at most this many of one source. A
/// due check over a cap waits until one in flight finishes.
pub const MAX_RUNNING: usize = 4;
pub const MAX_PER_SOURCE: usize = 2;

/// Shared between the daemon and its scheduler thread (and between the scheduler and one check):
/// the stop flag, and the waker that ends a wait when it is raised.
#[derive(Default)]
pub struct Stop {
    flag: AtomicBool,
    wake: Waker,
}

impl Stop {
    /// Readable once stopped: what a wait is interrupted by.
    pub fn fd(&self) -> i32 {
        self.wake.fd()
    }
    pub fn stop(&self) {
        self.flag.store(true, Ordering::Relaxed);
        self.wake.wake();
    }
    pub fn stopped(&self) -> bool {
        self.flag.load(Ordering::Relaxed) || crate::daemon::exiting()
    }
}

/// Start the scheduler thread for the project of `st`. `Stop::stop` (or the daemon's exit) ends
/// it: every check in flight is killed (its process group, TERM then KILL) and every watch stays
/// `live`, since a check is a read and simply runs again.
pub fn spawn(st: Store) -> Result<(Arc<Stop>, JoinHandle<()>), String> {
    let stop = Arc::new(Stop::default());
    let s2 = stop.clone();
    let join = std::thread::Builder::new().name("watches".into()).spawn(move || Scheduler::new(st, s2).run()).map_err(|e| e.to_string())?;
    Ok((stop, join))
}

type Key = (String, String);

/// One check in flight.
struct Running {
    source: String,
    stop: Arc<Stop>,
    join: JoinHandle<()>,
}

/// What a check thread hands back: None when it was stopped (no outcome at all).
struct Finished {
    key: Key,
    started: String,
    ran: Option<crate::source::Ran>,
}

struct Entry {
    /// When its next check is due (epoch seconds).
    due: f64,
    /// Its interval as the entry was made: the gap a check that could not be applied waits.
    every: f64,
    running: Option<Running>,
}

struct Scheduler {
    st: Store,
    stop: Arc<Stop>,
    /// Raised by a check thread as it finishes.
    done: Arc<Waker>,
    tx: mpsc::Sender<Finished>,
    rx: mpsc::Receiver<Finished>,
    entries: HashMap<Key, Entry>,
}

impl Scheduler {
    fn new(st: Store, stop: Arc<Stop>) -> Scheduler {
        let (tx, rx) = mpsc::channel();
        Scheduler { st, stop, done: Arc::new(Waker::new()), tx, rx, entries: HashMap::new() }
    }

    /// Sleep in `poll(2)` until the next due time, a registry change (the project's
    /// watches.json, the home's sources.json), a finished check or a stop: no tick.
    fn run(&mut self) {
        let dir = self.st.dir();
        // armed before the first read of either registry
        let mut fw = crate::watch::Watch::new()
            .dir(&dir, &["watches.json"])
            .interrupt(crate::daemon::exit_fd())
            .interrupt(self.stop.wake.fd())
            .interrupt(self.done.fd());
        if self.st.home.is_dir() {
            fw.add_dir(&self.st.home, &["sources.json"]);
        }
        if let Some(why) = fw.fallback() {
            eprintln!(
                "{} margin daemon: watches: {why}; looking every {} ms instead",
                crate::util::now_rfc3339(),
                crate::watch::FALLBACK_TICK.as_millis()
            );
        }
        // a watches.json that won't parse is not "every watch was removed": the last that parsed
        // stays in force, and the error is said once
        let (mut reg, mut rerr) = (Registry::default(), String::new());
        // lifetimes that ran out and could not be written as expired (the lock or the registry
        // failed): not tried again before this time, or before the registry changes
        let mut held: HashMap<Key, f64> = HashMap::new();
        while !self.stop.stopped() {
            self.done.drain();
            while let Ok(f) = self.rx.try_recv() {
                self.finished(f);
            }
            match Registry::load_strict(&dir) {
                Ok(r) => {
                    if r != reg || !rerr.is_empty() {
                        held.clear();
                    }
                    reg = r;
                    rerr.clear();
                }
                Err(e) if e != rerr => {
                    eprintln!("{} margin daemon: {e}; keeping the last good watches ({})", crate::util::now_rfc3339(), reg.watches.len());
                    rerr = e;
                }
                Err(_) => {}
            }
            let now = crate::util::epoch_now();
            // a lifetime that ran out: expired, and looked at again from the registry it wrote (one
            // that could not be written waits: trying again at once spins while the cause stays)
            let ended = |w: &Watch| w.ends().is_some_and(|e| e <= now);
            let gone: Vec<Watch> = reg
                .watches
                .iter()
                .filter(|w| w.live() && ended(w) && !held.get(&(w.board.clone(), w.id.clone())).is_some_and(|t| *t > now))
                .cloned()
                .collect();
            let mut wrote = false;
            for w in &gone {
                let k = (w.board.clone(), w.id.clone());
                self.drop_entry(&k);
                match expire(&self.st, w) {
                    Ok(()) => wrote = true,
                    Err(e) => {
                        if held.insert(k, now + EXPIRE_RETRY).is_none() {
                            log(&self.st, w).line(&format!("its lifetime ran out and it could not be marked expired: {e}; trying again"));
                        }
                    }
                }
            }
            if wrote {
                continue;
            }
            // a watch whose lifetime ran out is never checked again, marked expired or not
            let live: HashMap<Key, &Watch> =
                reg.watches.iter().filter(|w| w.live() && !ended(w)).map(|w| ((w.board.clone(), w.id.clone()), w)).collect();
            // removed, paused, failed, expired: no more checks, and the one in flight is stopped
            let dropped: Vec<Key> = self.entries.keys().filter(|k| !live.contains_key(*k)).cloned().collect();
            for k in dropped {
                self.drop_entry(&k);
            }
            for (k, w) in &live {
                if self.entries.contains_key(k) {
                    continue;
                }
                let iv = self.interval_of(w).0;
                // a status from before a resume counts nothing; a watch never checked is due at
                // once, one overdue (the daemon was down) within min(interval, 10 s)
                let s = read_status(&self.st, &w.board, &w.id).filter(|s| s.started == w.started && s.checks > 0);
                let due = start_due(now, s.map(|s| s.due), iv, &w.board, &w.id);
                self.entries.insert(k.clone(), Entry { due, every: iv, running: None });
            }
            // what is due, earliest first, within the caps
            let mut due: Vec<(f64, Key)> =
                self.entries.iter().filter(|(_, e)| e.running.is_none() && e.due <= now).map(|(k, e)| (e.due, k.clone())).collect();
            due.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (_, k) in due {
                if self.entries.values().filter(|e| e.running.is_some()).count() >= MAX_RUNNING {
                    break;
                }
                let w = live[&k];
                if self.entries.values().filter_map(|e| e.running.as_ref()).filter(|r| r.source == w.source).count() >= MAX_PER_SOURCE {
                    continue;
                }
                let r = self.start(w);
                if let Some(e) = self.entries.get_mut(&k) {
                    e.running = Some(r);
                }
            }
            // the deadline: the next due among the waiting, and the next lifetime's end. One due
            // and held back by a cap has none: a check finishing wakes this
            let next = self
                .entries
                .values()
                .filter(|e| e.running.is_none() && e.due > now)
                .map(|e| e.due)
                .chain(live.values().filter_map(|w| w.ends()))
                .chain(held.values().copied().filter(|t| *t > now))
                .min_by(|a, b| a.total_cmp(b));
            fw.wait(next.map(|t| Duration::try_from_secs_f64(t - now).unwrap_or(Duration::ZERO)));
        }
        // stopping: every check in flight is killed; the watches stay live
        for e in self.entries.values() {
            if let Some(r) = &e.running {
                r.stop.stop();
            }
        }
        let keys: Vec<Key> = self.entries.keys().cloned().collect();
        for k in keys {
            self.drop_entry(&k);
        }
    }

    /// Stop the check in flight for `k`, if any, and forget the entry.
    fn drop_entry(&mut self, k: &Key) {
        if let Some(r) = self.entries.remove(k).and_then(|e| e.running) {
            r.stop.stop();
            let _ = r.join.join();
            if let Some(mut s) = read_status(&self.st, &k.0, &k.1) {
                s.running.clear();
                write_status(&self.st, &k.0, &k.1, &s);
            }
        }
    }

    /// The interval of `w` and its source's timeout (a source that cannot be resolved: the
    /// interval asked for, else 30 s; the check then says why it is broken).
    fn interval_of(&self, w: &Watch) -> (f64, f64) {
        match crate::source::resolve(&self.st.home, &w.source) {
            Ok(s) => (interval(w.every, &s).0, s.timeout),
            Err(_) => (w.every.unwrap_or(30.0), 20.0),
        }
    }

    /// Start a check of `w` on a thread of its own.
    fn start(&self, w: &Watch) -> Running {
        let mut s = read_status(&self.st, &w.board, &w.id)
            .filter(|s| s.started == w.started)
            .unwrap_or_else(|| Status { started: w.started.clone(), ..Status::default() });
        s.running = crate::util::now_rfc3339();
        write_status(&self.st, &w.board, &w.id, &s);
        let stop = Arc::new(Stop::default());
        let ctx = crate::source::Ctx {
            home: self.st.home.clone(),
            project: self.st.project.clone(),
            board: w.board.clone(),
            watch: w.id.clone(),
            state: s.state.clone(),
        };
        let (w2, stop2, tx, done) = (w.clone(), stop.clone(), self.tx.clone(), self.done.clone());
        let join = std::thread::spawn(move || {
            let ran = match crate::source::resolve(&ctx.home, &w2.source) {
                Err(e) => Some(crate::source::Ran { outcome: Outcome::Broken(e), stderr: String::new(), secs: 0.0 }),
                Ok(src) => crate::source::run_once(&src, &w2.args, &ctx, None, &[stop2.wake.fd(), crate::daemon::exit_fd()], &|| stop2.stopped()),
            };
            let _ = tx.send(Finished { key: (w2.board.clone(), w2.id.clone()), started: w2.started.clone(), ran });
            done.wake();
        });
        Running { source: w.source.clone(), stop, join }
    }

    /// A check came back with nothing to apply: its entry is due an interval from now, with the
    /// backoff its status knows (`next_due`, as after a check), and the status no longer says it
    /// is checking.
    fn hold(&mut self, k: &Key, started: &str) {
        let s = read_status(&self.st, &k.0, &k.1).filter(|s| s.started == started);
        let (misses, n) = s.as_ref().map(|s| (s.misses, s.checks)).unwrap_or((0, 0));
        if let Some(e) = self.entries.get_mut(k) {
            e.due = next_due(crate::util::epoch_now(), e.every, misses, &k.0, &k.1, n);
        }
        if let Some(mut s) = s.filter(|s| !s.running.is_empty()) {
            s.running.clear();
            write_status(&self.st, &k.0, &k.1, &s);
        }
    }

    /// A check came back: apply what it said, and set its next due time.
    fn finished(&mut self, f: Finished) {
        let Some(e) = self.entries.get_mut(&f.key) else { return };
        if let Some(r) = e.running.take() {
            let _ = r.join.join();
        }
        // nothing to apply it to: a watches.json that won't read (the loop keeps the last good
        // one, in which the watch is still live), or a watch removed, paused or restarted while
        // its check ran. The entry waits, or the loop would start the check again at once
        let current = Registry::load_strict(&self.st.dir())
            .ok()
            .and_then(|r| r.get(&f.key.0, &f.key.1).filter(|w| w.started == f.started && w.live()).cloned());
        let (Some(w), Some(ran)) = (current, f.ran) else {
            // stopped, or not applied: no outcome, nothing counted
            self.hold(&f.key, &f.started);
            return;
        };
        let st = &self.st;
        let mut s = read_status(st, &w.board, &w.id)
            .filter(|s| s.started == w.started)
            .unwrap_or_else(|| Status { started: w.started.clone(), ..Status::default() });
        s.running.clear();
        let (iv, timeout) = self.interval_of(&w);
        let log = log(st, &w);
        let lines: Vec<&str> = ran.stderr.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
        for l in &lines[lines.len().saturating_sub(20)..] {
            log.line(&format!("stderr: {}", crate::source::clean(l, 400, false)));
        }
        s.checks += 1;
        s.last_check = crate::util::now_rfc3339();
        let n = s.checks;
        let took = format!("{:.1}s", ran.secs);
        let prev = s.state.clone();
        let mut broken: Option<String> = None;
        let mut finished = false;
        match ran.outcome {
            o @ (Outcome::Live(_) | Outcome::Done(_)) => {
                let (o, said_done) = match o {
                    Outcome::Done(o) => (o, true),
                    Outcome::Live(o) => (o, false),
                    _ => unreachable!(),
                };
                let done = said_done || w.finishes(&o.state);
                match apply(st, &w, &o, &prev, done, iv, timeout) {
                    Ok(()) => {
                        log.line(&format!(
                            "check {n}: {} {} · {} ({took}){}",
                            if done { "done" } else { "live" },
                            o.state,
                            o.result,
                            if done { "; finished: the row is the board's now" } else { "" }
                        ));
                        if prev != o.state && !prev.is_empty() && !done {
                            log.line(&format!("state: {prev} → {}", o.state));
                        }
                        let text = row_text(&w, &o);
                        let level = |state: &str| {
                            if state == "fail" {
                                "error"
                            } else if state == "ok" {
                                "ok"
                            } else {
                                "info"
                            }
                        };
                        let toast = if done {
                            Some((format!("{text}: {}", o.result), level(&o.state)))
                        } else if o.state == "fail" && prev != "fail" && !prev.is_empty() {
                            Some((format!("{text}: {}", o.result), "error"))
                        } else if prev == "fail" && o.state != "fail" {
                            Some((format!("{text}: {}", o.result), level(&o.state)))
                        } else {
                            None
                        };
                        if let (Some((t, lvl)), false) = (toast, w.quiet) {
                            let _ = crate::toast::send(st, &w.board, &t, lvl, &w.id, None, &w.by());
                        }
                        s.fails = 0;
                        s.misses = 0;
                        s.state = o.state.clone();
                        s.result = o.result.clone();
                        (s.text, s.target, s.since) = (o.text.clone(), o.target.clone(), o.since.clone());
                        s.last_outcome = if done { "done" } else { "live" }.into();
                        s.last_error.clear();
                        finished = done;
                    }
                    Err(e) => broken = Some(e),
                }
            }
            Outcome::Later => {
                s.misses += 1;
                s.last_outcome = "later".into();
                log.line(&format!("check {n}: cannot tell right now (exit 11); asked again in {} ({took})", fmt_len(backoff(iv, s.misses).round())));
            }
            Outcome::Broken(why) => broken = Some(why),
        }
        if let Some(why) = broken {
            s.fails += 1;
            s.misses += 1;
            s.last_outcome = "broken".into();
            s.last_error = why.clone();
            if s.fails >= GIVE_UP {
                log.line(&format!("check {n}: broken: {why}; gave up after {} broken runs in a row", s.fails));
                give_up(st, &w, &why, &s, iv);
            } else {
                // a row that never had an answer has nothing to go stale: it says why instead of
                // "checking…" until the watch gives up
                if s.state.is_empty() {
                    cannot_check(st, &w, &why, s.fails, iv, timeout);
                }
                log.line(&format!(
                    "check {n}: broken: {why} ({} of {GIVE_UP}); again in {} ({took})",
                    s.fails,
                    fmt_len(backoff(iv, s.misses).round())
                ));
            }
        }
        if finished {
            let _ = std::fs::remove_file(status_path(st, &w.board, &w.id));
            return;
        }
        s.due = next_due(crate::util::epoch_now(), iv, s.misses, &w.board, &w.id, n);
        if let Some(e) = self.entries.get_mut(&f.key) {
            e.due = s.due;
        }
        write_status(st, &w.board, &w.id, &s);
    }
}

/// The row's text: `--text`, else the source's, else `SOURCE ARGS`.
fn row_text(w: &Watch, o: &Output) -> String {
    w.text.clone().filter(|t| !t.is_empty()).or_else(|| Some(o.text.clone()).filter(|t| !t.is_empty())).unwrap_or_else(|| w.label())
}

/// What a change of state carries.
fn change(w: &Watch, o: &Output, from: &str) -> Value {
    json!({"source": w.source, "args": w.args, "from": from, "to": o.state, "text": row_text(w, o), "result": o.result})
}

/// Write what a check said into the row, with its events, in one locked step; a finished watch
/// leaves the registry in the same step and its row is the board's.
fn apply(st: &Store, w: &Watch, o: &Output, prev: &str, done: bool, iv: f64, timeout: f64) -> Result<(), String> {
    let d = st.load(&w.board)?;
    let place = place_in(&d, w.parent.as_deref())?;
    let fresh = Fresh {
        as_of: st.stamp(),
        // a finished state stays true; a live one is true for a few intervals
        stale_after: (!done).then(|| stale_after(iv, timeout)),
        expires_after: if done { w.keep } else { None },
    };
    let op = Op::Replace { block: block_for(w, o, &place, &fresh), parent: w.parent.clone() };
    let events: Vec<(&str, Value)> = if done {
        vec![("watch.done", change(w, o, prev))]
    } else if !prev.is_empty() && prev != o.state {
        vec![("watch.changed", change(w, o, prev))]
    } else {
        vec![]
    };
    st.watch_commit(
        &w.board,
        &w.id,
        &w.started,
        Some(&op),
        |r| {
            if done {
                let _ = r.remove(&w.board, &w.id);
            }
        },
        &events,
    )
}

/// A check broke before any had answered: the row says why, and that it is still being tried.
fn cannot_check(st: &Store, w: &Watch, why: &str, fails: u32, iv: f64, timeout: f64) {
    let result = format!("cannot check ({fails} of {GIVE_UP}): {why}");
    let o = Output { state: "idle".into(), result: crate::source::clean(&result, crate::source::CUT_RESULT, false), ..Output::default() };
    let Some(place) = st.load(&w.board).ok().and_then(|d| place_in(&d, w.parent.as_deref()).ok()) else { return };
    let fresh = Fresh { as_of: st.stamp(), stale_after: Some(stale_after(backoff(iv, fails), timeout)), expires_after: None };
    let op = Op::Replace { block: block_for(w, &o, &place, &fresh), parent: w.parent.clone() };
    let _ = st.watch_commit(&w.board, &w.id, &w.started, Some(&op), |_| {}, &[]);
}

/// The source gave up: the row says so as a failure (when the board is still there), the watch
/// stays registered as `failed` until `resume` or `rm`, and `watch.failed` is appended.
fn give_up(st: &Store, w: &Watch, why: &str, s: &Status, iv: f64) {
    // the row keeps what the source last said it is; only its state and result say it failed
    let o = Output {
        state: "fail".into(),
        result: crate::source::clean(&format!("watch failed: {why}"), crate::source::CUT_RESULT, false),
        text: s.text.clone(),
        target: s.target.clone(),
        since: s.since.clone(),
        ..Output::default()
    };
    let op = st.load(&w.board).ok().and_then(|d| {
        let place = place_in(&d, w.parent.as_deref()).ok()?;
        let fresh = Fresh { as_of: st.stamp(), stale_after: None, expires_after: None };
        Some(Op::Replace { block: block_for(w, &o, &place, &fresh), parent: w.parent.clone() })
    });
    let mut v = change(w, &o, &s.state);
    v["error"] = json!(why);
    let edit = |r: &mut Registry| {
        if let Some(x) = r.get_mut(&w.board, &w.id) {
            x.state = "failed".into();
            x.reason = crate::source::clean(why, crate::source::CUT_RESULT * 2, false);
        }
    };
    // a row that cannot be written (its board or parent went) still fails the watch
    let r = st.watch_commit(&w.board, &w.id, &w.started, op.as_ref(), edit, &[("watch.failed", v.clone())]);
    if r.is_err() && op.is_some() {
        let _ = st.watch_commit(&w.board, &w.id, &w.started, None, edit, &[("watch.failed", v)]);
    }
    if !w.quiet {
        let _ = crate::toast::send(st, &w.board, &format!("{}: watch failed: {why}", row_text(w, &o)), "error", &w.id, None, &w.by());
    }
    let _ = iv;
}

/// The lifetime (`--for`) ran out: the watch is `expired`, its row is left to grey with its age,
/// and `watch.expired` is appended.
fn expire(st: &Store, w: &Watch) -> Result<(), String> {
    let s = read_status(st, &w.board, &w.id).filter(|s| s.started == w.started).unwrap_or_default();
    let v = json!({"source": w.source, "args": w.args, "state": s.state, "result": s.result, "for": w.lifetime});
    let edit = |r: &mut Registry| {
        if let Some(x) = r.get_mut(&w.board, &w.id) {
            x.state = "expired".into();
        }
    };
    st.watch_commit(&w.board, &w.id, &w.started, None, edit, &[("watch.expired", v)])?;
    log(st, w).line(&format!(
        "expired after {}: no more checks (margin watch resume {} {} starts it over)",
        fmt_len(w.lifetime.unwrap_or(0.0)),
        w.board,
        w.id
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::tests::script;
    use crate::store::tests::temp_store;

    pub fn watch(board: &str, id: &str, source: &str) -> Watch {
        Watch {
            board: board.into(),
            id: id.into(),
            source: source.into(),
            args: vec![],
            every: None,
            until: vec![],
            lifetime: Some(LIFETIME),
            keep: None,
            parent: None,
            after: None,
            text: None,
            quiet: false,
            paused: false,
            state: "live".into(),
            reason: String::new(),
            added: "2026-12-19T08:00:00Z".into(),
            started: "2026-12-19T08:00:00Z".into(),
        }
    }

    fn out(state: &str, text: &str, result: &str) -> Output {
        Output { state: state.into(), text: text.into(), result: result.into(), ..Output::default() }
    }

    fn fresh() -> Fresh {
        Fresh { as_of: "2026-12-19T08:00:00Z".into(), stale_after: Some(90.0), expires_after: None }
    }

    /// A row: the glyph from the state, the text, the result aside, and the fields the output has.
    #[test]
    fn block_for_a_row_maps_each_state_to_its_glyph() {
        let w = Watch { args: vec!["SteveUlin/margin".into(), "42".into()], ..watch("plan", "ci", "gh-run") };
        for (state, g) in [("running", "spin"), ("ok", "done"), ("fail", "fail"), ("waiting", "you"), ("idle", "idle")] {
            let mut o = out(state, "CI on main", "3/5 jobs");
            o.since = "2026-12-19T07:00:00Z".into();
            o.detail = "lint failed".into();
            o.target = "https://x/run/42".into();
            o.extra.insert("tag".into(), json!("main"));
            o.extra.insert("who".into(), json!("ada"));
            o.extra.insert("other".into(), json!("not a row field"));
            let b = block_for(&w, &o, &Place::Row, &fresh());
            assert_eq!(
                serde_json::to_value(&b).unwrap(),
                json!({"type": "row", "id": "ci", "glyph": g, "text": "CI on main", "aside": "3/5 jobs", "since": "2026-12-19T07:00:00Z",
                       "detail": "lint failed", "target": "https://x/run/42", "tag": "main", "who": "ada",
                       "as_of": "2026-12-19T08:00:00Z", "stale_after": "90s"}),
                "{state}"
            );
        }
        // the text: --text, else the source's, else SOURCE ARGS
        let b = block_for(&w, &out("ok", "", "x"), &Place::Row, &Fresh::default());
        assert_eq!(b.s("text"), "gh-run SteveUlin/margin 42");
        let t = Watch { text: Some("the release run".into()), ..w.clone() };
        assert_eq!(block_for(&t, &out("ok", "CI on main", "x"), &Place::Row, &Fresh::default()).s("text"), "the release run");
        // finished: no stale_after, an expires_after with --keep
        let f = Fresh { as_of: "2026-12-19T08:00:00Z".into(), stale_after: None, expires_after: Some(3600.0) };
        let b = block_for(&w, &out("ok", "", "passed"), &Place::Row, &f);
        assert_eq!((b.opt("stale_after"), b.s("expires_after")), (None, "1h"));
    }

    /// A table row: each column whose key is an output key gets that value; a `state` column of
    /// kind state the glyph, of another kind the word; target and detail are the row's.
    #[test]
    fn block_for_a_table_row_fills_the_columns_it_has() {
        let w = watch("ci", "run-1", "gh-run");
        let mut o = out("fail", "release", "2/5 failed");
        o.since = "2026-12-19T07:00:00Z".into();
        o.target = "https://x/1".into();
        o.detail = "lint, test".into();
        o.extra.insert("branch".into(), json!("main"));
        o.extra.insert("jobs".into(), json!(5));
        let cols = |v: &[(&str, &str)]| Place::Table(v.iter().map(|(k, c)| (k.to_string(), c.to_string())).collect());
        let std = cols(&[("state", "state"), ("text", "text"), ("result", "text"), ("since", "age"), ("branch", "text")]);
        let b = block_for(&w, &o, &std, &fresh());
        assert_eq!(
            serde_json::to_value(&b).unwrap(),
            json!({"type": "tr", "id": "run-1", "cells": {"state": "fail", "text": "release", "result": "2/5 failed", "since": "2026-12-19T07:00:00Z", "branch": "main"},
                   "target": "https://x/1", "detail": "lint, test", "as_of": "2026-12-19T08:00:00Z", "stale_after": "90s"})
        );
        // a state column of another kind gets the word; no state column, no state cell; an
        // extra key fills a column of its name, and a column nobody fills stays empty
        let b = block_for(&w, &o, &cols(&[("state", "pill"), ("jobs", "num"), ("owner", "who")]), &fresh());
        assert_eq!(b.f["cells"], json!({"state": "fail", "jobs": 5}));
        let b = block_for(&w, &out("ok", "", "x"), &cols(&[("text", "text"), ("result", "text")]), &fresh());
        assert_eq!(b.f["cells"], json!({"text": "gh-run", "result": "x"}));
        let t = Watch { text: Some("mine".into()), ..w.clone() };
        assert_eq!(block_for(&t, &o, &std, &fresh()).f["cells"]["text"], json!("mine"), "--text wins");
    }

    /// The schedule: jitter stays in 0.9..1.1 and differs between two ids; backoff doubles to
    /// 16 intervals and one hour; an interval under the floor is raised; the start spread is
    /// within min(interval, 10 s); a never-checked watch is due at once.
    #[test]
    fn the_schedule_is_a_function_of_now() {
        for n in 0..200 {
            let j = jitter("plan", "ci", n);
            assert!((0.9..1.1).contains(&j), "{j}");
            assert_eq!(j, jitter("plan", "ci", n), "repeatable");
        }
        let differ = (0..20).filter(|n| jitter("plan", "ci", *n) != jitter("plan", "cd", *n)).count();
        assert_eq!(differ, 20, "two ids never in step");
        let spread: Vec<f64> = (0..20).map(|n| jitter("plan", "ci", n)).collect();
        assert!(spread.iter().any(|j| *j < 0.95) && spread.iter().any(|j| *j > 1.05), "it spreads: {spread:?}");
        assert_eq!((0..7).map(|m| backoff(60.0, m)).collect::<Vec<_>>(), [60.0, 120.0, 240.0, 480.0, 960.0, 960.0, 960.0], "16 intervals");
        assert_eq!((0..8).map(|m| backoff(300.0, m)).collect::<Vec<_>>(), [300.0, 600.0, 1200.0, 2400.0, 3600.0, 3600.0, 3600.0, 3600.0], "an hour");
        assert_eq!(backoff(7200.0, 3), 7200.0, "never less than the interval");
        let src = Source { every: 60.0, min_every: 30.0, ..script("gh", "true") };
        assert_eq!(interval(None, &src), (60.0, false));
        assert_eq!(interval(Some(45.0), &src), (45.0, false));
        assert_eq!(interval(Some(5.0), &src), (30.0, true), "raised to the floor");
        let now = 1_000_000.0;
        assert_eq!(start_due(now, None, 60.0, "plan", "ci"), now, "the first check at once");
        assert_eq!(start_due(now, Some(now + 30.0), 60.0, "plan", "ci"), now + 30.0, "a time ahead stays");
        let starts: Vec<f64> = ["a", "b", "c", "d", "e", "f"].iter().map(|id| start_due(now, Some(now - 500.0), 60.0, "plan", id) - now).collect();
        assert!(starts.iter().all(|s| (0.0..=10.0).contains(s)), "{starts:?}");
        assert!(starts.windows(2).any(|w| w[0] != w[1]), "not all at the same moment: {starts:?}");
        assert!((0.0..=2.0).contains(&(start_due(now, Some(0.0), 2.0, "plan", "x") - now)), "within the interval when it is shorter");
        let n = next_due(now, 60.0, 0, "plan", "ci", 3);
        assert!((now + 54.0..=now + 66.0).contains(&n));
        let n = next_due(now, 60.0, 2, "plan", "ci", 3);
        assert!((now + 216.0..=now + 264.0).contains(&n), "backoff then jitter");
        assert_eq!((stale_after(60.0, 20.0), stale_after(5.0, 20.0)), (180.0, 25.0));
        assert_eq!(parse_until("ok, fail").unwrap(), ["ok", "fail"]);
        assert!(parse_until("green").unwrap_err().contains("one of running ok fail waiting idle or settled"));
        let w = Watch { until: vec!["settled".into()], ..watch("b", "x", "s") };
        assert!(w.finishes("ok") && w.finishes("fail") && w.finishes("idle") && !w.finishes("running") && !w.finishes("waiting"));
    }

    fn board(st: &Store) {
        let d: crate::doc::Doc = serde_json::from_value(json!({"id": "plan", "title": "p", "blocks": [
            {"type": "section", "id": "now", "title": "Now", "children": [{"type": "text", "id": "intro", "text": "hi"}]},
            {"type": "table", "id": "runs", "columns": [{"key": "state", "kind": "state"}, {"key": "text"}, {"key": "result"}, {"key": "since", "kind": "age"}]},
            {"type": "todo", "id": "mine", "text": "a todo"}]}))
        .unwrap();
        st.create(d).unwrap();
    }

    /// Adding: refused with nothing written for a missing board, an id a claim covers, an id the
    /// board has, a parent that is not there. `run-1` beside `run-12`: both. The row is the
    /// watch's (a `set` is refused naming it), a `tr` in a table and a `row` elsewhere. Removing:
    /// the row goes, or with `keep_row` stays as ordinary content.
    #[test]
    fn a_watch_owns_its_row_from_add_to_rm() {
        let st = temp_store();
        board(&st);
        let src = script("s", "true");
        let snapshot = |st: &Store| (std::fs::read_to_string(Registry::path(&st.dir())).unwrap_or_default(), st.load("plan").unwrap());
        let before = snapshot(&st);
        for (w, why) in [
            (watch("nope", "ci", "s"), "no board \"nope\""),
            (Watch { parent: Some("gone".into()), ..watch("plan", "ci", "s") }, "no block \"gone\""),
            (Watch { parent: Some("now".into()), after: Some("zz".into()), ..watch("plan", "ci", "s") }, "--after \"zz\""),
            (watch("plan", "mine", "s"), "already has a block \"mine\""),
            (watch("plan", "bad-", "s"), "bad row id"),
        ] {
            let e = add(&st, &w, &src).unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
            assert_eq!(snapshot(&st), before, "{why}: nothing written");
        }
        st.add_owner(crate::owner::Owner {
            name: "q".into(),
            board: "plan".into(),
            owns: "run".into(),
            expect_every: None,
            added: String::new(),
            last_write: String::new(),
        })
        .unwrap();
        let e = add(&st, &watch("plan", "run-1", "s"), &src).unwrap_err();
        assert!(e.contains("collides with owner q"), "{e}");
        st.remove_owner("q").unwrap();
        add(&st, &Watch { parent: Some("runs".into()), ..watch("plan", "run-1", "s") }, &src).unwrap();
        add(&st, &Watch { parent: Some("runs".into()), ..watch("plan", "run-12", "s") }, &src).unwrap();
        let e = add(&st, &watch("plan", "run", "s"), &src).unwrap_err();
        assert!(e.contains("collides with watch run-1"), "a prefix that covers a watch's id: {e}");
        let e = add(&st, &watch("plan", "run-1", "s"), &src).unwrap_err();
        assert!(e.contains("already has a watch"), "{e}");
        add(&st, &Watch { parent: Some("now".into()), after: Some("intro".into()), ..watch("plan", "ci", "s") }, &src).unwrap();
        let d = st.load("plan").unwrap();
        let tr = d.find("run-1").unwrap();
        assert_eq!((tr.kind.as_str(), tr.f["cells"]["state"].clone(), tr.f["cells"]["result"].clone()), ("tr", json!("spin"), json!("checking…")));
        let row = d.find("ci").unwrap();
        assert_eq!((row.kind.as_str(), row.s("glyph"), row.s("aside"), row.s("text")), ("row", "spin", "checking…", "s"));
        assert!(row.opt("as_of").is_some() && row.s("stale_after") == "90s", "a row nobody updates greys by itself");
        assert_eq!(d.find("now").unwrap().children.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["intro", "ci"]);
        assert!(st.art("plan").join("owned/watch.ci.json").exists());
        let set = |id: &str| st.patch("plan", &[Op::Set { id: id.into(), field: "text".into(), value: json!("mine") }], None);
        let e = set("ci").unwrap_err();
        assert!(e.contains("belongs to watch `ci`") && e.contains("margin watch rm plan ci"), "{e}");
        // a handler or an owner cannot take the prefix either
        assert!(st.claim_overlap("plan", "ci", ("owner", "")).unwrap_err().contains("overlaps watch ci"));
        // rm: the row goes; --keep-row: it stays, ordinary
        remove(&st, "plan", "run-12", false).unwrap();
        assert!(st.load("plan").unwrap().find("run-12").is_none() && !st.art("plan").join("owned/watch.run-12.json").exists());
        remove(&st, "plan", "ci", true).unwrap();
        assert!(!st.art("plan").join("owned/watch.ci.json").exists());
        set("ci").unwrap();
        assert_eq!(st.load("plan").unwrap().find("ci").unwrap().s("text"), "mine");
        assert!(remove(&st, "plan", "ci", true).unwrap_err().starts_with("no watch \"ci\" on plan"));
        assert_eq!(Registry::load(&st.dir()).watches.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["run-1"]);
        // the test hands its source in without registering it, which the doctor rightly names
        assert!(
            crate::doctor::check(&st, 30).iter().all(|f| !f.what.contains("watch") || f.what.contains("names source \"s\"")),
            "nothing left that doctor finds"
        );
        std::fs::remove_dir_all(&st.home).ok();
    }

    /// A check that came back and cannot be applied (watches.json corrupt; the watch paused, or
    /// restarted while it ran) is not due again at once: its entry waits an interval from now,
    /// with the backoff its status knows. Before, the entry kept its past due time and the loop
    /// started the check again at once, for as long as the file stayed corrupt (read 2026-12-19).
    #[test]
    fn a_check_that_cannot_be_applied_waits_an_interval() {
        let st = temp_store();
        board(&st);
        add(&st, &watch("plan", "ci", "s"), &script("s", "true")).unwrap();
        let path = Registry::path(&st.dir());
        let good = std::fs::read_to_string(&path).unwrap();
        let mut sched = Scheduler::new(Store::new(st.home.clone(), st.project.clone()), Arc::new(Stop::default()));
        let key: Key = ("plan".into(), "ci".into());
        let ran = || crate::source::Ran { outcome: Outcome::Live(out("ok", "t", "r")), stderr: String::new(), secs: 0.1 };
        let mut came_back = |started: &str| {
            sched.entries.insert(key.clone(), Entry { due: 0.0, every: 30.0, running: None });
            let now = crate::util::epoch_now();
            sched.finished(Finished { key: key.clone(), started: started.into(), ran: Some(ran()) });
            sched.entries[&key].due - now
        };
        let started = "2026-12-19T08:00:00Z";
        std::fs::write(&path, "{").unwrap();
        let gap = came_back(started);
        assert!((27.0..=33.0).contains(&gap), "watches.json corrupt: due in {gap}");
        std::fs::write(&path, &good).unwrap();
        let gap = came_back("2026-12-19T07:00:00Z");
        assert!((27.0..=33.0).contains(&gap), "restarted while it ran: due in {gap}");
        write_status(&st, "plan", "ci", &Status { started: started.into(), checks: 4, misses: 3, ..Status::default() });
        edit_registry(&st, |r| {
            r.get_mut("plan", "ci").unwrap().paused = true;
            Ok(())
        })
        .unwrap();
        let gap = came_back(started);
        assert!((0.9 * backoff(30.0, 3)..=1.1 * backoff(30.0, 3)).contains(&gap), "paused, 3 misses: due in {gap}");
        std::fs::remove_dir_all(&st.home).ok();
    }
}
