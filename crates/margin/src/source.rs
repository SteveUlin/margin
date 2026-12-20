//! Sources: the kinds of watcher a watched row names (watched.rs). A source is a name and a
//! command; one run of it answers for one row: what the thing it watches is now, and whether it
//! is finished. `margin help watches` states the contract for a source's author.
//!
//! - started by argv exec with no shell: the registered command, then the row's parameters as
//!   further arguments; stdin is empty; cwd and PATH are the registering shell's; the environment
//!   adds MARGIN_SOURCE, MARGIN_BOARD, MARGIN_WATCH, MARGIN_STATE, MARGIN_PROJECT, MARGIN_HOME and
//!   MARGIN_BIN;
//! - stdout (at most 64 KB): one flat JSON object (`state`, `text`, `result`, and optionally
//!   `detail`, `target`, `since`, `done`, and keys that fill table columns), or plain text whose
//!   first line is the result;
//! - exit 0: the state now, ask again later; 10: the final state; 11: cannot tell right now
//!   (nothing applied, asked again with backoff, not a failure); anything else or a timeout: the
//!   source is broken.
//!
//! A *check* (`--check`) is any command with no protocol: exit 0 is `ok`, any other exit `fail`.
//!
//! Sources are per machine (`<home>/sources.json`), not per project: a watcher kind is a tool,
//! registered once. The built-ins (builtins.rs) are listed beside them and run as the child
//! `margin source builtin NAME ARGS…`, so they take the same path, timeout and process group.
//!
//! The rule that makes a row safe for a model to add: a row names a source and gives parameters,
//! never a command. Parameters are arguments, never a shell string, and have a shape
//! (`check_params`).

use crate::owner::fmt_secs;
use crate::util::valid_id;
use crate::watch::PidFd;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The states a source reports, and what each draws as on a row (`glyph`).
pub const STATES: &[(&str, &str)] = &[("running", "spin"), ("ok", "done"), ("fail", "fail"), ("waiting", "you"), ("idle", "idle")];

/// The exit statuses of the protocol beside 0.
pub const EXIT_DONE: i32 = 10;
pub const EXIT_LATER: i32 = 11;

/// The most a run may print on stdout.
pub const MAX_OUT: usize = 64 * 1024;
/// Where text from a source is cut before it reaches a row or a log, in characters.
pub const CUT_TEXT: usize = 200;
pub const CUT_RESULT: usize = 80;
pub const CUT_DETAIL: usize = 2000;

/// Parameters a row may give: how many, and how long each may be in bytes.
pub const MAX_PARAMS: usize = 8;
pub const MAX_PARAM_LEN: usize = 256;

fn d_every() -> f64 {
    30.0
}
fn d_min_every() -> f64 {
    5.0
}
fn d_timeout() -> f64 {
    20.0
}

/// The lowest `--min-every` a registered source may have, in seconds. Why a floor at all: a
/// source registered with no floor lets a row poll as fast as the scheduler can start it.
pub const FLOOR: f64 = 1.0;

/// The floor in force: `FLOOR`, unless `$MARGIN_WATCH_MIN_EVERY` (seconds, or a length such as
/// 0.2s) lowers it. FOR TESTS ONLY: the end-to-end tests of the scheduler run rows every few
/// tenths of a second, which the shipped floor refuses; nothing a person runs sets it.
pub fn floor() -> f64 {
    std::env::var("MARGIN_WATCH_MIN_EVERY").ok().and_then(|s| crate::util::parse_duration(&s)).filter(|f| *f > 0.0).unwrap_or(FLOOR)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Source {
    pub name: String,
    /// argv, run directly (no shell), with the row's parameters after it. A first word of
    /// exactly `margin` runs this store's margin.
    pub cmd: Vec<String>,
    /// Where it runs, and the PATH it finds its tools on: the registering shell's. Empty for a
    /// built-in (the daemon's own).
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub path: String,
    /// The interval a row gets when it does not say (`--every`), in seconds.
    #[serde(default = "d_every")]
    pub every: f64,
    /// The shortest interval a row may ask for.
    #[serde(default = "d_min_every")]
    pub min_every: f64,
    /// A run is stopped after this long and counts as broken.
    #[serde(default = "d_timeout")]
    pub timeout: f64,
    /// A check: any command, no protocol (exit 0 is `ok`, anything else `fail`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub check: bool,
    /// What it watches and what its parameters are, in one line (`MOUNT: how full a mount is`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
    #[serde(default)]
    pub added: String,
    /// One of builtins.rs's: never stored, never removed.
    #[serde(skip)]
    pub builtin: bool,
}

impl Source {
    /// A built-in as a source: its command is this binary's `source builtin NAME`.
    pub fn of_builtin(b: &crate::builtins::Builtin) -> Source {
        Source {
            name: b.name.into(),
            cmd: ["margin", "source", "builtin", b.name].iter().map(|s| s.to_string()).collect(),
            cwd: String::new(),
            path: String::new(),
            every: b.every,
            min_every: b.min_every,
            timeout: b.timeout,
            check: false,
            about: if b.args.is_empty() { b.about.to_string() } else { format!("{}: {}", b.args, b.about) },
            added: String::new(),
            builtin: true,
        }
    }
    /// The interval floor for its rows: its own `min_every`, never below the floor in force.
    pub fn min(&self) -> f64 {
        if self.builtin {
            self.min_every
        } else {
            self.min_every.max(floor())
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Registry {
    #[serde(default)]
    pub sources: Vec<Source>,
}

/// The one message for a source that is neither registered nor built in ("no source …": exit 3).
pub fn missing(name: &str) -> String {
    format!("no source {name:?}: margin source ls lists them (built-in and registered); margin source add {name} -- <cmd…> registers one")
}

impl Registry {
    pub fn path(home: &Path) -> PathBuf {
        home.join("sources.json")
    }
    /// Only a missing sources.json is empty; one that won't read or parse is an error, never "no
    /// sources" (a row would then name nothing, and an edit would save an empty registry over it).
    pub fn load_strict(home: &Path) -> Result<Registry, String> {
        crate::store::read_registry(&Self::path(home))
    }
    pub fn save(&self, home: &Path) -> Result<(), String> {
        std::fs::create_dir_all(home).map_err(|e| format!("{}: {e}", home.display()))?;
        crate::store::write_registry(&Self::path(home), self)
    }
    pub fn get(&self, name: &str) -> Option<&Source> {
        self.sources.iter().find(|s| s.name == name)
    }
    pub fn add(&mut self, s: Source) -> Result<(), String> {
        check(&s)?;
        if crate::builtins::get(&s.name).is_some() {
            return Err(format!("{:?} is a built-in source: pick another name (margin source ls)", s.name));
        }
        if self.get(&s.name).is_some() {
            return Err(format!("source {:?} exists: margin source rm {} first to register it again", s.name, s.name));
        }
        self.sources.push(s);
        Ok(())
    }
    pub fn remove(&mut self, name: &str) -> Result<Source, String> {
        // a registration a newer built-in shadows (the built-in wins in `resolve`) can still go
        if crate::builtins::get(name).is_some() && self.get(name).is_none() {
            return Err(format!("{name:?} is built in: it cannot be removed"));
        }
        let i = self.sources.iter().position(|s| s.name == name).ok_or_else(|| missing(name))?;
        Ok(self.sources.remove(i))
    }
}

fn check(s: &Source) -> Result<(), String> {
    if !valid_id(&s.name) {
        return Err(format!("bad source name {:?}: letters, digits, - and _", s.name));
    }
    if s.cmd.is_empty() {
        return Err(format!("no command: margin source add {} [--every 30s] -- <cmd…>", s.name));
    }
    if s.timeout.is_nan() || s.timeout <= 0.0 {
        return Err("--timeout must be more than 0".into());
    }
    if s.min_every.is_nan() || s.min_every < floor() {
        return Err(format!("--min-every must be at least {}", fmt_secs(floor())));
    }
    if s.every.is_nan() || s.every < s.min_every {
        return Err(format!("--every {} is under --min-every {}", fmt_secs(s.every), fmt_secs(s.min_every)));
    }
    Ok(())
}

/// Every source this machine has: the built-ins first, then the registered ones.
pub fn all(home: &Path) -> Result<Vec<Source>, String> {
    let mut v: Vec<Source> = crate::builtins::ALL.iter().map(Source::of_builtin).collect();
    v.extend(Registry::load_strict(home)?.sources);
    Ok(v)
}

/// The warning for `name` when a built-in of that name shadows a registration (one made before
/// the built-in was added: `Registry::add` refuses a built-in's name since). The built-in wins
/// in `resolve`, so without a word the person's own script would never run; `margin doctor`
/// names every such registration too.
pub fn shadowed(home: &Path, name: &str) -> Option<String> {
    crate::builtins::get(name)?;
    Registry::load_strict(home).ok()?.get(name)?;
    Some(format!(
        "margin: {name} is a built-in source and runs as margin's own; your registered {name} is shadowed and never runs: margin source rm {name}, then register it under another name"
    ))
}

/// The source `name`: a built-in, else a registered one.
pub fn resolve(home: &Path, name: &str) -> Result<Source, String> {
    if let Some(b) = crate::builtins::get(name) {
        return Ok(Source::of_builtin(b));
    }
    Registry::load_strict(home)?.get(name).cloned().ok_or_else(|| missing(name))
}

/// Change the registry under a lock of its own (`<home>/.sources.lock`): sources belong to no
/// project, so no project's lock covers them.
pub fn edit_registry<T>(home: &Path, f: impl FnOnce(&mut Registry) -> Result<T, String>) -> Result<T, String> {
    std::fs::create_dir_all(home).map_err(|e| format!("{}: {e}", home.display()))?;
    let lf = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(home.join(".sources.lock")).map_err(|e| e.to_string())?;
    lf.lock().map_err(|e| e.to_string())?;
    let mut r = Registry::load_strict(home)?;
    let out = f(&mut r)?;
    r.save(home)?;
    Ok(out)
}

/// The parameters a row may give a source: arguments, never a shell string. Refused: more than
/// `MAX_PARAMS`, one longer than `MAX_PARAM_LEN` bytes, one starting with `-` (it would read as
/// an option of the command), one holding a control character.
pub fn check_params(args: &[String]) -> Result<(), String> {
    if args.len() > MAX_PARAMS {
        return Err(format!("{} parameters: a row gives a source at most {MAX_PARAMS}", args.len()));
    }
    for a in args {
        if a.len() > MAX_PARAM_LEN {
            return Err(format!("a parameter of {} bytes: at most {MAX_PARAM_LEN} ({}…)", a.len(), cut(a, 24)));
        }
        if a.starts_with('-') {
            return Err(format!("parameter {a:?} starts with -: a parameter is a value, never an option of the source's command"));
        }
        if a.chars().any(char::is_control) {
            return Err(format!("parameter {:?} holds a control character", cut(a, 40)));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ what a run says

/// One run's answer, cleaned: no control characters, each field cut to its length.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Output {
    /// One of `STATES`.
    pub state: String,
    pub text: String,
    pub result: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
    /// RFC 3339.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub since: String,
    /// The other keys of the object: they fill table columns of the same key.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub extra: Map<String, Value>,
}

/// What a run comes to.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Exit 0: the state now; ask again later.
    Live(Output),
    /// Exit 10, or `done: true`: the final state.
    Done(Output),
    /// Exit 11: cannot tell right now. Nothing is applied, and it is not a failure.
    Later,
    /// Anything else: the source is broken, and why.
    Broken(String),
}

/// `s` with control characters gone (a newline kept only when `lines`) and cut to `n` characters.
pub fn clean(s: &str, n: usize, lines: bool) -> String {
    let t: String = s.chars().filter(|c| !c.is_control() || (lines && *c == '\n')).collect();
    cut(t.trim(), n)
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
    t.push('…');
    t
}

/// A value of an extra key, cleaned as text is: a string cleaned and cut, a number or a flag as
/// it is, a list or an object kept only while small (a `runs` cell is a list).
fn clean_value(v: &Value) -> Option<Value> {
    match v {
        Value::String(s) => Some(Value::String(clean(s, CUT_TEXT, false))),
        Value::Number(_) | Value::Bool(_) => Some(v.clone()),
        Value::Array(_) | Value::Object(_) if v.to_string().len() <= CUT_DETAIL => Some(v.clone()),
        _ => None,
    }
}

/// How a run ended, for `parse`.
#[derive(Clone, Debug, PartialEq)]
pub enum Exit {
    Code(i32),
    Signal(i32),
    TimedOut(f64),
}

/// The protocol: what a run's stdout, the last line of its stderr and its exit come to. `check`:
/// a check's rule instead (exit 0 `ok`, anything else `fail`, the first line of stdout as the
/// result, else the last of stderr, else `exit N`). Pure: the tests hold it without a process.
pub fn parse(stdout: &[u8], last_stderr: &str, exit: &Exit, check: bool) -> Outcome {
    if let Exit::TimedOut(t) = exit {
        return Outcome::Broken(format!("timed out after {}", fmt_secs(*t)));
    }
    if stdout.len() > MAX_OUT {
        return Outcome::Broken(format!("printed more than {} KB on stdout", MAX_OUT / 1024));
    }
    let out = String::from_utf8_lossy(stdout);
    let how = match exit {
        Exit::Code(c) => format!("exit {c}"),
        Exit::Signal(s) => format!("signal {s}"),
        Exit::TimedOut(_) => unreachable!(),
    };
    let first_line = out.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    if check {
        let result = [first_line, last_stderr.trim()].into_iter().find(|s| !s.is_empty()).map(String::from).unwrap_or(how);
        let state = if *exit == Exit::Code(0) { "ok" } else { "fail" };
        return Outcome::Live(Output { state: state.into(), result: clean(&result, CUT_RESULT, false), ..Output::default() });
    }
    let code = match exit {
        Exit::Code(c) => *c,
        _ => -1,
    };
    if code == EXIT_LATER {
        return Outcome::Later;
    }
    if code != 0 && code != EXIT_DONE {
        let why = clean(last_stderr, CUT_RESULT * 2, false);
        return Outcome::Broken(if why.is_empty() { how } else { format!("{how}: {why}") });
    }
    let t = out.trim_start();
    let (o, done) = if t.starts_with('{') {
        let m = match serde_json::from_str::<Value>(t.trim()) {
            Ok(Value::Object(m)) => m,
            Ok(_) | Err(_) => return Outcome::Broken(format!("stdout starts with {{ and is not one JSON object: {}", clean(t, 60, false))),
        };
        let text = |k: &str, n: usize, lines: bool| m.get(k).and_then(|v| v.as_str()).map(|s| clean(s, n, lines)).unwrap_or_default();
        let state = text("state", 16, false);
        if !STATES.iter().any(|(s, _)| *s == state) {
            let words: Vec<&str> = STATES.iter().map(|(s, _)| *s).collect();
            return Outcome::Broken(format!("state {state:?}: one of {}", words.join(" ")));
        }
        let since = text("since", 40, false);
        if !since.is_empty() && crate::util::parse_rfc3339(&since).is_none() {
            return Outcome::Broken(format!("since {since:?} is not an RFC 3339 time"));
        }
        let known = ["state", "text", "result", "detail", "target", "since", "done"];
        let extra =
            m.iter().filter(|(k, _)| !known.contains(&k.as_str()) && valid_id(k)).filter_map(|(k, v)| Some((k.clone(), clean_value(v)?))).collect();
        let o = Output {
            state,
            text: text("text", CUT_TEXT, false),
            result: text("result", CUT_RESULT, false),
            detail: text("detail", CUT_DETAIL, true),
            target: text("target", CUT_DETAIL, false),
            since,
            extra,
        };
        (o, m.get("done").and_then(|v| v.as_bool()).unwrap_or(false))
    } else {
        // plain text: its first line is where it stands; it names no state, so it is `ok`
        (Output { state: "ok".into(), result: clean(first_line, CUT_RESULT, false), ..Output::default() }, false)
    };
    if done || code == EXIT_DONE {
        Outcome::Done(o)
    } else {
        Outcome::Live(o)
    }
}

// ------------------------------------------------------------------ one run

/// Who a run is for: what its environment says.
#[derive(Clone, Debug, Default)]
pub struct Ctx {
    pub home: PathBuf,
    pub project: String,
    pub board: String,
    pub watch: String,
    /// The state the row reported last (empty the first time).
    pub state: String,
}

/// One run's outcome, with what it said on stderr (for the log) and how long it took.
#[derive(Clone, Debug)]
pub struct Ran {
    pub outcome: Outcome,
    pub stderr: String,
    pub secs: f64,
}

/// Start `src` with `args`, wait for it (at most its timeout), and parse what it said. `stop`
/// is asked whenever one of `interrupts` is readable: true kills the run's process group (TERM,
/// then KILL) and returns None, which is no outcome at all (the daemon is stopping: a check is a
/// read, and simply runs again). `timeout` overrides the source's.
pub fn run_once(src: &Source, args: &[String], ctx: &Ctx, timeout: Option<f64>, interrupts: &[i32], stop: &dyn Fn() -> bool) -> Option<Ran> {
    let bin = crate::pin::stable_bin(&ctx.home);
    let prog = if src.cmd[0] == "margin" { bin.display().to_string() } else { src.cmd[0].clone() };
    let mut c = Command::new(&prog);
    c.args(&src.cmd[1..]).args(args);
    if !src.cwd.is_empty() {
        c.current_dir(&src.cwd);
    }
    if !src.path.is_empty() {
        c.env("PATH", &src.path);
    }
    c.env("MARGIN_SOURCE", &src.name)
        .env("MARGIN_BOARD", &ctx.board)
        .env("MARGIN_WATCH", &ctx.watch)
        .env("MARGIN_STATE", &ctx.state)
        .env("MARGIN_PROJECT", &ctx.project)
        .env("MARGIN_HOME", &ctx.home)
        .env("MARGIN_BIN", &bin)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    unsafe {
        c.pre_exec(|| {
            // its own process group, so a stop or a timeout kills whatever it started; and it
            // dies with the daemon even if the daemon is killed hard
            libc::setpgid(0, 0);
            #[cfg(target_os = "linux")]
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
            Ok(())
        });
    }
    let start = Instant::now();
    let mut ch = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => return Some(Ran { outcome: Outcome::Broken(format!("{prog}: {e}")), stderr: String::new(), secs: 0.0 }),
    };
    let pid = ch.id();
    // both pipes drained on threads of their own: a full pipe must never block the child
    let (otx, orx) = mpsc::channel();
    let mut out = ch.stdout.take().unwrap();
    std::thread::spawn(move || {
        let mut keep = Vec::new();
        let mut buf = [0u8; 8192];
        // past the cap the rest is read and dropped, so the child is not left blocked
        while let Ok(n) = out.read(&mut buf) {
            if n == 0 {
                break;
            }
            if keep.len() <= MAX_OUT {
                keep.extend_from_slice(&buf[..n]);
            }
        }
        let _ = otx.send(keep);
    });
    let (etx, erx) = mpsc::channel();
    let mut err = ch.stderr.take().unwrap();
    std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = (&mut err).take(64 * 1024).read_to_end(&mut b);
        let _ = std::io::copy(&mut err, &mut std::io::sink());
        let _ = etx.send(String::from_utf8_lossy(&b).into_owned());
    });
    let limit = timeout.unwrap_or(src.timeout);
    let pidfd = PidFd::open(pid);
    let exit = loop {
        if let Ok(Some(s)) = ch.try_wait() {
            use std::os::unix::process::ExitStatusExt;
            break match (s.code(), s.signal()) {
                (Some(c), _) => Exit::Code(c),
                (None, Some(sig)) => Exit::Signal(sig),
                _ => Exit::Code(-1),
            };
        }
        if stop() {
            crate::handler::kill_group(&mut ch, &pidfd);
            return None;
        }
        let left = limit - start.elapsed().as_secs_f64();
        if left <= 0.0 {
            crate::handler::kill_group(&mut ch, &pidfd);
            break Exit::TimedOut(limit);
        }
        pidfd.wait(interrupts, Duration::try_from_secs_f64(left).unwrap_or(Duration::MAX));
    };
    // what the process left running may hold the pipes open: bounded waits
    let stdout = orx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    let stderr = erx.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
    let last = stderr.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("").to_string();
    let outcome = parse(&stdout, &last, &exit, src.check);
    Some(Ran { outcome, stderr, secs: start.elapsed().as_secs_f64() })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    pub fn script(name: &str, sh: &str) -> Source {
        Source {
            name: name.into(),
            cmd: vec!["sh".into(), "-c".into(), sh.into(), "sh".into()],
            cwd: std::env::temp_dir().display().to_string(),
            path: String::new(),
            every: 30.0,
            min_every: 5.0,
            timeout: 20.0,
            check: false,
            about: String::new(),
            added: String::new(),
            builtin: false,
        }
    }

    fn out(state: &str, text: &str, result: &str) -> Output {
        Output { state: state.into(), text: text.into(), result: result.into(), ..Output::default() }
    }

    /// The protocol: a JSON object, plain text, a check; each exit to its outcome.
    #[test]
    fn the_parser_maps_output_and_exit_to_the_four_outcomes() {
        let j = br#"{"state":"running","text":"CI","result":"3/5 jobs","detail":"build\nlint","target":"https://x/1","since":"2026-12-19T08:00:00Z","owner":"ada","n":3}"#;
        let mut want = out("running", "CI", "3/5 jobs");
        want.detail = "build\nlint".into();
        want.target = "https://x/1".into();
        want.since = "2026-12-19T08:00:00Z".into();
        want.extra = json!({"owner": "ada", "n": 3}).as_object().unwrap().clone();
        assert_eq!(parse(j, "", &Exit::Code(0), false), Outcome::Live(want.clone()));
        assert_eq!(parse(j, "", &Exit::Code(10), false), Outcome::Done(want.clone()), "exit 10 is the final state");
        let done = br#"{"state":"ok","text":"CI","result":"passed","done":true}"#;
        assert_eq!(parse(done, "", &Exit::Code(0), false), Outcome::Done(out("ok", "CI", "passed")), "done: true is the same as exit 10");
        assert_eq!(parse(j, "", &Exit::Code(11), false), Outcome::Later, "exit 11: cannot tell now");
        assert_eq!(parse(b"", "gh: not logged in", &Exit::Code(2), false), Outcome::Broken("exit 2: gh: not logged in".into()));
        assert_eq!(parse(b"", "", &Exit::Code(1), false), Outcome::Broken("exit 1".into()));
        assert_eq!(parse(b"", "", &Exit::Signal(9), false), Outcome::Broken("signal 9".into()));
        assert_eq!(parse(j, "", &Exit::TimedOut(1.0), false), Outcome::Broken("timed out after 1s".into()));
        // plain text: its first line is the result
        assert_eq!(parse(b"\n42% used\nmore\n", "", &Exit::Code(0), false), Outcome::Live(out("ok", "", "42% used")));
        // a check: exit 0 ok, else fail; the result from stdout, else stderr, else the exit
        assert_eq!(parse(b"all 12 passed\n", "", &Exit::Code(0), true), Outcome::Live(out("ok", "", "all 12 passed")));
        assert_eq!(parse(b"", "error: 2 failed", &Exit::Code(101), true), Outcome::Live(out("fail", "", "error: 2 failed")));
        assert_eq!(parse(b"", "", &Exit::Code(3), true), Outcome::Live(out("fail", "", "exit 3")));
        assert!(matches!(parse(b"", "", &Exit::TimedOut(2.0), true), Outcome::Broken(_)), "a check that hangs is broken, not failed");
        // a malformed object, a state the protocol does not have, a bad since: broken
        for bad in [&br#"{"state":"ok""#[..], br#"{"state":"green","text":"x"}"#, br#"{"state":"ok","since":"yesterday"}"#] {
            assert!(matches!(parse(bad, "", &Exit::Code(0), false), Outcome::Broken(_)), "{}", String::from_utf8_lossy(bad));
        }
    }

    /// Control characters go (a newline stays only in `detail`), long strings are cut, and more
    /// than 64 KB on stdout is a broken run.
    #[test]
    fn output_is_cleaned_and_cut_and_capped() {
        let long = "x".repeat(500);
        let j = json!({"state": "ok", "text": format!("a\u{1b}[31mb\tc{long}"), "result": long, "detail": format!("l1\nl2\u{7}{}", "d".repeat(3000)), "cell": "q\u{0}r"});
        let Outcome::Live(o) = parse(j.to_string().as_bytes(), "", &Exit::Code(0), false) else { panic!() };
        assert!(o.text.starts_with("a[31mbc") && o.text.chars().count() == CUT_TEXT && o.text.ends_with('…'), "{}", o.text);
        assert_eq!(o.result.chars().count(), CUT_RESULT);
        assert!(o.detail.starts_with("l1\nl2d") && o.detail.chars().count() == CUT_DETAIL);
        assert_eq!(o.extra["cell"], json!("qr"));
        let big = format!("{{\"state\":\"ok\",\"text\":\"{}\"}}", "y".repeat(MAX_OUT));
        assert_eq!(parse(big.as_bytes(), "", &Exit::Code(0), false), Outcome::Broken("printed more than 64 KB on stdout".into()));
    }

    /// What a row may give a source: at most 8 parameters of at most 256 bytes, none starting
    /// with `-`, none holding a control character.
    #[test]
    fn parameters_have_a_shape() {
        let p = |v: &[&str]| check_params(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(p(&["SteveUlin/margin", "16234567890", "/var/log", ""]).is_ok());
        assert!(p(&["-rf"]).unwrap_err().contains("starts with -"));
        assert!(p(&["--x"]).is_err());
        assert!(p(&["a\nb"]).unwrap_err().contains("control character"));
        assert!(p(&["a\u{1b}b"]).is_err());
        assert!(p(&[&"z".repeat(257)]).unwrap_err().contains("257 bytes"));
        assert!(p(&[&"z".repeat(256)]).is_ok());
        assert!(p(&["1"; 9]).unwrap_err().contains("at most 8"));
        assert!(p(&["1"; 8]).is_ok());
    }

    /// A registration made before a built-in of its name was added is shadowed (`resolve` takes
    /// the built-in) and can still be removed; the built-in itself cannot.
    #[test]
    fn a_registration_a_newer_built_in_shadows_can_be_removed() {
        let mut r = Registry { sources: vec![script("df", "true")] };
        assert!(resolve(Path::new("/nonexistent-home"), "df").unwrap().builtin);
        assert_eq!(r.remove("df").unwrap().name, "df");
        assert!(r.remove("df").unwrap_err().contains("built in"));
    }

    /// Running or watching a name a built-in shadows says the registration never runs; a
    /// built-in with no registration of its name, and a registered name of no built-in, say nothing.
    #[test]
    fn a_shadowed_registration_is_said_where_its_name_is_used() {
        let home = std::env::temp_dir().join(format!("margin-shadowed-{}-{}", std::process::id(), crate::util::epoch_now()));
        assert_eq!(shadowed(&home, "df"), None, "no registry at all");
        Registry { sources: vec![script("df", "true"), script("mine", "true")] }.save(&home).unwrap();
        let w = shadowed(&home, "df").expect("df is shadowed");
        assert!(w.contains("your registered df is shadowed") && w.contains("margin source rm df"), "{w}");
        assert_eq!(shadowed(&home, "mine"), None);
        assert_eq!(shadowed(&home, "port"), None);
        std::fs::remove_dir_all(&home).ok();
    }

    /// The registry: a name that exists or a built-in's is refused, a built-in cannot be removed,
    /// `all` lists both kinds, and a corrupt file is an error, not "no sources".
    #[test]
    fn the_registry_keeps_names_apart_and_refuses_a_corrupt_file() {
        let home = std::env::temp_dir().join(format!("margin-sources-{}-{}", std::process::id(), crate::util::epoch_now()));
        edit_registry(&home, |r| r.add(script("disk", "true"))).unwrap();
        assert!(edit_registry(&home, |r| r.add(script("disk", "true"))).unwrap_err().contains("exists"));
        assert!(edit_registry(&home, |r| r.add(Source { min_every: 0.01, every: 0.01, ..script("fast", "true") }))
            .unwrap_err()
            .contains("--min-every"));
        assert!(edit_registry(&home, |r| r.add(Source { every: 2.0, ..script("slow", "true") })).unwrap_err().contains("under --min-every"));
        for b in crate::builtins::ALL {
            assert!(edit_registry(&home, |r| r.add(script(b.name, "true"))).unwrap_err().contains("built-in"));
            assert!(edit_registry(&home, |r| r.remove(b.name)).unwrap_err().contains("built in"));
            assert_eq!(resolve(&home, b.name).unwrap().cmd, ["margin", "source", "builtin", b.name]);
        }
        let names: Vec<String> = all(&home).unwrap().into_iter().map(|s| s.name).collect();
        assert_eq!(names.len(), crate::builtins::ALL.len() + 1);
        assert_eq!(names.last().unwrap(), "disk");
        assert!(resolve(&home, "nope").unwrap_err().starts_with("no source \"nope\""));
        edit_registry(&home, |r| r.remove("disk")).unwrap();
        assert!(edit_registry(&home, |r| r.remove("disk")).unwrap_err().starts_with("no source"));
        std::fs::write(Registry::path(&home), "{").unwrap();
        assert!(all(&home).unwrap_err().contains("sources.json is corrupt"));
        assert!(resolve(&home, "disk").unwrap_err().contains("corrupt"));
        std::fs::remove_dir_all(&home).ok();
    }

    /// A run: the parameters as arguments, the environment, the outcome; a hang past the timeout
    /// is broken and leaves no process of its group behind; a stop kills it and is no outcome.
    #[test]
    fn a_run_gets_its_arguments_and_its_environment_and_a_timeout_leaves_nothing() {
        let ctx = Ctx { home: "/h".into(), project: "p".into(), board: "b".into(), watch: "w".into(), state: "running".into() };
        let s = script(
            "env",
            r#"printf '{"state":"ok","text":"%s|%s","result":"%s|%s|%s|%s|%s"}' "$1" "$2" "$MARGIN_SOURCE" "$MARGIN_BOARD" "$MARGIN_WATCH" "$MARGIN_STATE" "$MARGIN_PROJECT""#,
        );
        let r = run_once(&s, &["a b".into(), "c".into()], &ctx, None, &[], &|| false).unwrap();
        assert_eq!(r.outcome, Outcome::Live(out("ok", "a b|c", "env|b|w|running|p")));
        let pidf = std::env::temp_dir().join(format!("margin-src-child-{}", std::process::id()));
        let slow = script("slow", &format!("sleep 30 & echo $! > {}; wait", pidf.display()));
        let t = Instant::now();
        let r = run_once(&slow, &[], &ctx, Some(1.0), &[], &|| false).unwrap();
        assert_eq!(r.outcome, Outcome::Broken("timed out after 1s".into()));
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        let child: u32 = std::fs::read_to_string(&pidf).unwrap().trim().parse().unwrap();
        let t = Instant::now();
        while crate::watch::alive(child) && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!crate::watch::alive(child), "the run's own child went with it");
        // a stop: no outcome
        let k = crate::watch::Waker::new();
        k.wake();
        assert!(run_once(&slow, &[], &ctx, None, &[k.fd()], &|| true).is_none());
        std::fs::remove_file(&pidf).ok();
    }
}
