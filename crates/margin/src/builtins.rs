//! Built-in watcher sources: `unit`, `file`, `gh-run`, `gh-pr`.
//!
//! Each one answers for one watched row with one read-only look at one thing, and speaks the
//! source protocol (`margin help watches`): one flat JSON object on stdout with `state`
//! (`running` `ok` `fail` `waiting` `idle`), `text`, `result` and optionally `detail`, `target`,
//! `since` (RFC 3339) and extra keys; exit `0` for the state now, `10` for a final state, `11`
//! for "cannot tell right now" (nothing on stdout), `2` for a broken run (a reason on stderr).
//!
//! They run as the child `margin source builtin NAME ARGS…`, so they take the same path, timeout
//! and process group as any registered source. Each is a pure function from its tool's output to
//! an [`Answer`]; the tool call is injected ([`Call`]), so the tests need no `systemctl`, no `gh`
//! and no network. Parameters are checked by shape first ([`check_args`]) and reach a tool only
//! after `--` or as a flag's value, never where it could read one as an option.

// The callers (`source.rs`, `margin source builtin`) arrive with the next change in the stack.
#![allow(dead_code)]

use crate::util::{parse_rfc3339, rfc3339};
use serde_json::{Map, Value};

pub struct Builtin {
    pub name: &'static str,
    pub args: &'static str,
    pub about: &'static str,
    pub every: f64,
    pub min_every: f64,
    pub timeout: f64,
}

/// The defaults and floors are the design's (gh-*: ten rows at one a minute are 600 of
/// GitHub's 5000 calls an hour).
pub const ALL: &[Builtin] = &[
    Builtin {
        name: "unit",
        args: "UNIT [user|system]",
        about: "a systemd unit's state (systemctl show, read only); user units unless `system`",
        every: 15.0,
        min_every: 5.0,
        timeout: 20.0,
    },
    Builtin {
        name: "file",
        args: "/abs/path",
        about: "whether a file exists, its size and when it last changed",
        every: 10.0,
        min_every: 2.0,
        timeout: 20.0,
    },
    Builtin {
        name: "gh-run",
        args: "OWNER/REPO RUN_ID",
        about: "a GitHub Actions run, until it completes (one gh call a check)",
        every: 60.0,
        min_every: 30.0,
        timeout: 20.0,
    },
    Builtin {
        name: "gh-pr",
        args: "OWNER/REPO NUMBER",
        about: "a pull request's checks, until it is merged or closed (one gh call a check)",
        every: 60.0,
        min_every: 30.0,
        timeout: 20.0,
    },
];

pub fn get(name: &str) -> Option<&'static Builtin> {
    ALL.iter().find(|b| b.name == name)
}

/// Runs a program with arguments (no shell, stdin empty): its exit code, stdout and stderr, or
/// why it could not be started.
pub type Call<'a> = &'a dyn Fn(&str, &[&str]) -> Result<(i32, String, String), String>;

/// What a file looks like to `file`: `Ok(None)` when it does not exist.
pub type Stat<'a> = &'a dyn Fn(&str) -> Result<Option<FileInfo>, String>;

#[derive(Clone, Debug, PartialEq)]
pub struct FileInfo {
    pub size: u64,
    pub mtime: Option<f64>,
    pub dir: bool,
}

/// One run's answer, before it becomes stdout and an exit status.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// The state now; ask again later (exit 0).
    Now(Map<String, Value>),
    /// The final state (exit 10).
    Final(Map<String, Value>),
    /// Cannot tell right now (exit 11): offline, rate limited. The reason goes to stderr.
    Later(String),
    /// Broken (exit 2): the tool is missing, not logged in, the parameters name nothing.
    Broken(String),
}

impl Answer {
    pub fn exit(&self) -> i32 {
        match self {
            Answer::Now(_) => 0,
            Answer::Final(_) => 10,
            Answer::Later(_) => 11,
            Answer::Broken(_) => 2,
        }
    }
}

// ---- parameters ----

/// The unit types systemd knows (systemd.unit(5)); a name with none of them gets `.service`
/// from systemctl.
const UNIT_SUFFIXES: &[&str] = &["service", "socket", "device", "mount", "automount", "swap", "target", "path", "timer", "slice", "scope"];

/// Refuse parameters of the wrong shape, in words a model can act on.
pub fn check_args(name: &str, args: &[String]) -> Result<(), String> {
    let Some(b) = get(name) else {
        let names: Vec<&str> = ALL.iter().map(|b| b.name).collect();
        return Err(format!("no built-in source {:?}; the built-ins are {}", one_line(name), names.join(", ")));
    };
    let usage = |what: String| format!("{what}; usage: {} {}", b.name, b.args);
    let count = |lo: usize, hi: usize| -> Result<(), String> {
        if args.len() < lo || args.len() > hi {
            let want = if lo == hi { format!("{lo}") } else { format!("{lo} or {hi}") };
            return Err(usage(format!("{name} takes {want} parameters, got {}", args.len())));
        }
        Ok(())
    };
    match name {
        "unit" => {
            count(1, 2)?;
            unit_name(&args[0]).map_err(usage)?;
            if let Some(scope) = args.get(1) {
                if scope != "user" && scope != "system" {
                    return Err(usage(format!("the scope is `user` or `system`, not {:?}", one_line(scope))));
                }
            }
        }
        "file" => {
            count(1, 1)?;
            let p = &args[0];
            if p.chars().any(char::is_control) {
                return Err(usage("the path holds a control character".into()));
            }
            if !p.starts_with('/') {
                return Err(usage(format!("the path must be absolute (start with /), not {:?}", one_line(p))));
            }
        }
        "gh-run" | "gh-pr" => {
            count(2, 2)?;
            repo(&args[0]).map_err(usage)?;
            let id = &args[1];
            if id.is_empty() || id.len() > 20 || !id.bytes().all(|c| c.is_ascii_digit()) {
                let what = if name == "gh-run" { "the run id" } else { "the pull request number" };
                return Err(usage(format!("{what} is digits only, not {:?}", one_line(id))));
            }
        }
        _ => unreachable!("every built-in in ALL is matched"),
    }
    Ok(())
}

/// systemd's unit-name characters (`[A-Za-z0-9:_.@\-\\]`, at most 255), never a leading `-` or
/// `.`, and a known type suffix or none.
fn unit_name(u: &str) -> Result<(), String> {
    let ok_char = |c: char| c.is_ascii_alphanumeric() || ":_.@-\\".contains(c);
    if u.is_empty() || u.len() > 255 || u.starts_with('-') || u.starts_with('.') || !u.chars().all(ok_char) {
        return Err(format!("{:?} is not a unit name (letters, digits and : _ . @ - \\, not starting with - or .)", one_line(u)));
    }
    if let Some((_, suffix)) = u.rsplit_once('.') {
        if !UNIT_SUFFIXES.contains(&suffix) {
            return Err(format!("{:?} has no unit type suffix systemd knows ({})", one_line(u), UNIT_SUFFIXES.join(", ")));
        }
    }
    Ok(())
}

/// `OWNER/REPO`: two parts of `[A-Za-z0-9._-]`, neither empty, `.` or `..`, nor starting with
/// `-`.
fn repo(r: &str) -> Result<(), String> {
    let part_ok = |p: &str| {
        !p.is_empty()
            && p.len() <= 100
            && p != "."
            && p != ".."
            && !p.starts_with('-')
            && p.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    };
    match r.split_once('/') {
        Some((o, n)) if part_ok(o) && part_ok(n) => Ok(()),
        _ => Err(format!("the repository is OWNER/REPO (letters, digits, . _ -), not {:?}", one_line(r))),
    }
}

// ---- one run ----

/// One run: prints the protocol's JSON object on stdout, a reason on stderr; returns the exit status.
pub fn run(name: &str, args: &[String]) -> i32 {
    if let Err(e) = check_args(name, args) {
        eprintln!("{e}");
        return 2;
    }
    let a = answer(name, args, &real_call, &real_stat);
    match &a {
        Answer::Now(m) | Answer::Final(m) => println!("{}", Value::Object(m.clone())),
        Answer::Later(r) | Answer::Broken(r) => eprintln!("{r}"),
    }
    a.exit()
}

fn real_call(prog: &str, args: &[&str]) -> Result<(i32, String, String), String> {
    use std::process::{Command, Stdio};
    let out = Command::new(prog).args(args).stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    // A child killed by a signal has no code; it reads as a broken run's 128+.
    let code = out.status.code().unwrap_or(128);
    Ok((code, String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned()))
}

fn real_stat(path: &str) -> Result<Option<FileInfo>, String> {
    match std::fs::metadata(path) {
        Ok(m) => {
            let mtime = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64());
            Ok(Some(FileInfo { size: m.len(), mtime, dir: m.is_dir() }))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// One run with the tool call and the file lookup handed in. Assumes `check_args` passed, but
/// never panics when it did not.
pub fn answer(name: &str, args: &[String], call: Call, stat: Stat) -> Answer {
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    match name {
        "unit" => unit(arg(0), arg(1) == "system", call),
        "file" => file(arg(0), stat),
        "gh-run" => gh_run(arg(0), arg(1), call),
        "gh-pr" => gh_pr(arg(0), arg(1), call),
        _ => Answer::Broken(format!("no built-in source {:?}", one_line(name))),
    }
}

/// The protocol object: `state`, `text`, `result`, then the optional keys that have a value.
fn row(state: &str, text: &str, result: &str, more: &[(&str, Option<String>)]) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("state".into(), state.into());
    m.insert("text".into(), text.into());
    m.insert("result".into(), result.into());
    for (k, v) in more {
        if let Some(v) = v.as_ref().filter(|v| !v.is_empty()) {
            m.insert((*k).into(), v.as_str().into());
        }
    }
    m
}

/// A reason fit for one stderr line: its last non-empty line holds the error for systemctl
/// and gh (ran), control characters go, at most 200 characters.
fn one_line(s: &str) -> String {
    let line = s.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("");
    let clean: String = line.chars().filter(|c| !c.is_control()).collect();
    if clean.chars().count() > 200 {
        clean.chars().take(199).chain(['…']).collect()
    } else {
        clean
    }
}

/// An RFC 3339 time a tool printed, normalized (`2026-12-19T02:16:40Z`), or none.
fn time(s: Option<&str>) -> Option<String> {
    s.and_then(parse_rfc3339).and_then(stamp)
}

/// Epoch seconds as RFC 3339, for times `rfc3339` writes in four-digit years (up to 9999);
/// anything else is no time at all.
fn stamp(t: f64) -> Option<String> {
    (t.is_finite() && (0.0..253_402_300_800.0).contains(&t)).then(|| rfc3339(t))
}

// ---- unit ----

fn unit(name: &str, system: bool, call: Call) -> Answer {
    let props = "--property=LoadState,ActiveState,SubState,Result,Type,StateChangeTimestamp,ExecMainStartTimestamp,ExecMainStatus";
    let mut argv = vec![];
    if !system {
        argv.push("--user");
    }
    // `--timestamp=unix` prints `@1797440146` in place of `Wed 2026-12-16 08:55:46 PST`, which
    // needs no time zone database to read (ran, systemd 262).
    argv.extend(["show", "--timestamp=unix", props, "--", name]);
    let (code, out, err) = match call("systemctl", &argv) {
        Ok(r) => r,
        Err(e) => return Answer::Broken(format!("systemctl could not be started (is systemd on PATH?): {}", one_line(&e))),
    };
    if code != 0 {
        let why = one_line(&err);
        return Answer::Broken(if why.is_empty() { format!("systemctl show exited {code}") } else { why });
    }
    let props: Vec<(&str, &str)> = out.lines().filter_map(|l| l.split_once('=')).collect();
    let p = |k: &str| props.iter().find(|(key, _)| *key == k).map(|(_, v)| v.trim()).unwrap_or("");
    let active = p("ActiveState");
    if active.is_empty() {
        return Answer::Broken("systemctl show printed no ActiveState".into());
    }
    let scope = if system { "system" } else { "user" };
    let since = p("StateChangeTimestamp").strip_prefix('@').and_then(|t| t.parse::<f64>().ok()).filter(|t| *t > 0.0).and_then(stamp);
    let load = p("LoadState");
    let (state, result, detail) = match load {
        "not-found" => ("idle", "not found".to_string(), Some(format!("systemd knows no {scope} unit by this name"))),
        "masked" => ("idle", "masked".to_string(), None),
        "error" | "bad-setting" => ("fail", format!("load {load}"), None),
        _ => {
            let sub = p("SubState");
            let result = if active == "failed" { format!("failed ({})", p("Result")) } else { format!("{active} ({sub})") };
            let state = match active {
                "active" => "ok",
                "activating" | "deactivating" | "reloading" | "refreshing" | "maintenance" => "running",
                "failed" => "fail",
                // A oneshot that has run and exited 0 is done well, not idle: it is inactive with
                // `Result=success`, a start stamp and status 0, where one that never ran has no
                // start stamp (ran 2026-12-19: hearth-rc-watchdog against luna-alerts' failure
                // alert). Other types stay `idle` when inactive: a stopped daemon is not "ok".
                "inactive"
                    if p("Type") == "oneshot"
                        && p("Result") == "success"
                        && !p("ExecMainStartTimestamp").is_empty()
                        && p("ExecMainStatus") == "0" =>
                {
                    "ok"
                }
                _ => "idle",
            };
            (state, result, None)
        }
    };
    Answer::Now(row(state, name, &result, &[("since", since), ("detail", detail)]))
}

// ---- file ----

fn file(path: &str, stat: Stat) -> Answer {
    match stat(path) {
        Err(e) => Answer::Broken(format!("cannot read {}: {}", one_line(path), one_line(&e))),
        Ok(None) => Answer::Now(row("idle", path, "missing", &[])),
        Ok(Some(f)) => {
            let size = if f.dir { "directory".to_string() } else { fmt_size(f.size) };
            Answer::Now(row("ok", path, &size, &[("since", f.mtime.and_then(stamp))]))
        }
    }
}

/// A size in a few characters, decimal units as `ls --si` counts them: `999 B`, `1.2 kB`,
/// `12 MB`.
pub fn fmt_size(n: u64) -> String {
    if n < 1000 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    for unit in ["kB", "MB", "GB", "TB", "PB", "EB"] {
        v /= 1000.0;
        // Round first, so 999_999 reads `1.0 MB`, not `1000 kB`.
        if v < 9.95 {
            return format!("{v:.1} {unit}");
        }
        if v.round() < 1000.0 || unit == "EB" {
            return format!("{:.0} {unit}", v.round());
        }
    }
    unreachable!("the loop returns at EB")
}

// ---- gh ----

/// What a failed `gh` call means: not installed or not logged in is broken; the network or a
/// rate limit is "later". gh exits 4 when it has no credentials and 1 for every other error
/// (ran 2026-12-19, gh 2.107.0); the cause is read from its stderr.
fn gh_trouble(code: i32, err: &str) -> Answer {
    if code == 4 {
        return Answer::Broken("gh is not logged in: run `gh auth login` (or set GH_TOKEN for the daemon)".into());
    }
    let e = err.to_ascii_lowercase();
    let later = [
        "rate limit",
        "http 429",
        "http 500",
        "http 502",
        "http 503",
        "http 504",
        "dial tcp",
        "no such host",
        "network is unreachable",
        "connection refused",
        "connection reset",
        "i/o timeout",
        "tls handshake timeout",
        "error connecting to",
        "timeout awaiting response",
        "unexpected eof",
    ];
    if later.iter().any(|w| e.contains(w)) {
        return Answer::Later(format!("cannot reach GitHub right now: {}", one_line(err)));
    }
    let why = one_line(err);
    Answer::Broken(if why.is_empty() { format!("gh exited {code}") } else { why })
}

/// One `gh` call that prints a JSON object; the rest of the trouble as an Answer.
fn gh_json(argv: &[&str], call: Call) -> Result<Map<String, Value>, Answer> {
    let (code, out, err) =
        call("gh", argv).map_err(|e| Answer::Broken(format!("gh is not installed (not on the daemon's PATH): {}", one_line(&e))))?;
    if code != 0 {
        return Err(gh_trouble(code, &err));
    }
    match serde_json::from_str::<Value>(&out) {
        Ok(Value::Object(m)) => Ok(m),
        _ => Err(Answer::Broken(format!("gh printed no JSON object: {:?}", out.chars().take(60).collect::<String>()))),
    }
}

fn str_of<'a>(m: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    m.get(k).and_then(Value::as_str)
}

/// A conclusion as words: `timed_out` → `timed out`, `STARTUP_FAILURE` → `startup failure`.
fn words(s: &str) -> String {
    s.to_ascii_lowercase().replace('_', " ")
}

fn gh_run(repo: &str, id: &str, call: Call) -> Answer {
    let fields = "status,conclusion,name,displayTitle,workflowName,headBranch,url,createdAt,jobs";
    let m = match gh_json(&["run", "view", "--repo", repo, "--json", fields, "--", id], call) {
        Ok(m) => m,
        Err(a) => return a,
    };
    let Some(status) = str_of(&m, "status") else {
        return Answer::Broken("gh run view printed no status".into());
    };
    let jobs: &[Value] = match m.get("jobs") {
        Some(Value::Array(j)) => j,
        None | Some(Value::Null) => &[],
        Some(_) => return Answer::Broken("gh run view printed jobs that are not a list".into()),
    };
    let text = [str_of(&m, "displayTitle"), str_of(&m, "workflowName"), str_of(&m, "name")]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|t| !t.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{repo} run {id}"));
    // Failed jobs are named in `detail` as soon as they fail, before the run ends.
    let failed: Vec<String> = jobs
        .iter()
        .filter_map(|j| {
            let c = j.get("conclusion").and_then(Value::as_str)?;
            let n = j.get("name").and_then(Value::as_str).unwrap_or("?");
            match c {
                "failure" => Some(format!("failed: {n}")),
                "timed_out" | "cancelled" | "startup_failure" => Some(format!("{}: {n}", words(c))),
                _ => None,
            }
        })
        .collect();
    let more = [
        ("detail", Some(failed.join("\n"))),
        ("target", str_of(&m, "url").map(str::to_string)),
        ("since", time(str_of(&m, "createdAt"))),
        ("branch", str_of(&m, "headBranch").map(str::to_string)),
        ("workflow", str_of(&m, "workflowName").map(str::to_string)),
    ];
    match status {
        "completed" => {
            let c = str_of(&m, "conclusion").unwrap_or("");
            let state = match c {
                "success" => "ok",
                "skipped" | "neutral" => "idle",
                // failure, cancelled, timed_out, action_required, startup_failure, stale, and
                // whatever GitHub adds next: a completed run that did not succeed.
                _ => "fail",
            };
            let result = if c.is_empty() { "completed".to_string() } else { words(c) };
            Answer::Final(row(state, &text, &result, &more))
        }
        // `waiting`: a deployment waits for someone's approval, which is what `waiting` means.
        "waiting" => Answer::Now(row("waiting", &text, "waiting", &more)),
        "in_progress" => {
            let done = jobs.iter().filter(|j| j.get("status").and_then(Value::as_str) == Some("completed")).count();
            let result = if jobs.is_empty() { "in progress".to_string() } else { format!("{done}/{} jobs", jobs.len()) };
            Answer::Now(row("running", &text, &result, &more))
        }
        // queued, requested, pending
        _ => Answer::Now(row("running", &text, "queued", &more)),
    }
}

enum Check {
    Pass,
    Pending,
    Fail,
}

/// One entry of `statusCheckRollup`, which mixes two shapes: a CheckRun (`name`, `status`,
/// `conclusion`) and a StatusContext (`context`, `state`). Its name, when it started, and how
/// it stands; None for an entry of neither shape.
fn rollup_entry(v: &Value) -> Option<(String, String, Check)> {
    let s = |k: &str| v.get(k).and_then(Value::as_str);
    if let Some(state) = s("state") {
        let name = s("context").or(s("name")).unwrap_or("?").to_string();
        let st = match state {
            "SUCCESS" => Check::Pass,
            "PENDING" | "EXPECTED" => Check::Pending,
            _ => Check::Fail,
        };
        return Some((name, s("createdAt").unwrap_or("").to_string(), st));
    }
    let status = s("status")?;
    let name = s("name").unwrap_or("?").to_string();
    let st = if status != "COMPLETED" {
        Check::Pending
    } else {
        match s("conclusion").unwrap_or("") {
            "SUCCESS" | "NEUTRAL" | "SKIPPED" => Check::Pass,
            _ => Check::Fail,
        }
    };
    Some((name, s("startedAt").unwrap_or("").to_string(), st))
}

fn gh_pr(repo: &str, number: &str, call: Call) -> Answer {
    let fields = "number,title,state,url,statusCheckRollup,mergedAt,headRefName";
    let m = match gh_json(&["pr", "view", "--repo", repo, "--json", fields, "--", number], call) {
        Ok(m) => m,
        Err(a) => return a,
    };
    let Some(state) = str_of(&m, "state") else {
        return Answer::Broken("gh pr view printed no state".into());
    };
    let rollup: &[Value] = match m.get("statusCheckRollup") {
        Some(Value::Array(r)) => r,
        None | Some(Value::Null) => &[],
        Some(_) => return Answer::Broken("gh pr view printed a statusCheckRollup that is not a list".into()),
    };
    let title = str_of(&m, "title").unwrap_or("").trim();
    let text = format!("#{number} {title}").trim_end().to_string();
    let target = str_of(&m, "url").map(str::to_string);
    let branch = str_of(&m, "headRefName").map(str::to_string);
    match state {
        "MERGED" => {
            return Answer::Final(row("ok", &text, "merged", &[("target", target), ("since", time(str_of(&m, "mergedAt"))), ("branch", branch)]))
        }
        "CLOSED" => return Answer::Final(row("idle", &text, "closed", &[("target", target), ("branch", branch)])),
        _ => {}
    }
    // A check that ran again (a re-run, or the same job name on another event) counts once, by
    // its latest start, as `gh pr checks` does (cli/cli PR 15386 lists `label-external` four
    // times; ran 2026-12-19). RFC 3339 stamps in UTC order as strings; ties go to the later entry.
    let mut latest: Vec<(String, String, Check)> = Vec::new();
    for e in rollup.iter().filter_map(rollup_entry) {
        match latest.iter_mut().find(|l| l.0 == e.0) {
            Some(l) if e.1 >= l.1 => *l = e,
            Some(_) => {}
            None => latest.push(e),
        }
    }
    let more = |detail: Option<String>| [("detail", detail), ("target", target.clone()), ("branch", branch.clone())];
    if latest.is_empty() {
        return Answer::Now(row("idle", &text, "no checks", &more(None)));
    }
    let failing: Vec<&str> = latest.iter().filter(|l| matches!(l.2, Check::Fail)).map(|l| l.0.as_str()).collect();
    if !failing.is_empty() {
        let detail = failing.iter().map(|n| format!("failing: {n}")).collect::<Vec<_>>().join("\n");
        return Answer::Now(row("fail", &text, &failing_result(&failing), &more(Some(detail))));
    }
    let pending = latest.iter().filter(|l| matches!(l.2, Check::Pending)).count();
    if pending > 0 {
        let result = format!("{}/{} checks", latest.len() - pending, latest.len());
        return Answer::Now(row("running", &text, &result, &more(None)));
    }
    Answer::Now(row("ok", &text, "checks pass", &more(None)))
}

/// `2 failing: build, lint`, cut to 80 characters (the row's `result` limit) with `+N more`;
/// each name at most 30 characters, so one long matrix name leaves room for a second.
fn failing_result(names: &[&str]) -> String {
    const MAX: usize = 80;
    let short = |n: &str| if n.chars().count() > 30 { n.chars().take(29).chain(['…']).collect() } else { n.to_string() };
    let mut out = format!("{} failing: ", names.len());
    for (i, n) in names.iter().enumerate() {
        let piece = if i == 0 { short(n) } else { format!(", {}", short(n)) };
        let rest = names.len() - i - 1;
        let tail = if rest > 0 { format!(" +{rest} more").chars().count() } else { 0 };
        if out.chars().count() + piece.chars().count() + tail > MAX && i > 0 {
            out.push_str(&format!(" +{} more", names.len() - i));
            return out;
        }
        out.push_str(&piece);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn no_stat(_: &str) -> Result<Option<FileInfo>, String> {
        panic!("this source reads no file")
    }

    /// A tool that prints `out`/`err` and exits `code`, recording each argv it was given.
    struct Tool {
        code: i32,
        out: String,
        err: String,
        seen: RefCell<Vec<Vec<String>>>,
    }
    impl Tool {
        fn new(code: i32, out: &str, err: &str) -> Tool {
            Tool { code, out: out.into(), err: err.into(), seen: RefCell::new(Vec::new()) }
        }
        fn call(&self, prog: &str, args: &[&str]) -> Result<(i32, String, String), String> {
            let mut v = vec![prog.to_string()];
            v.extend(args.iter().map(|a| a.to_string()));
            self.seen.borrow_mut().push(v);
            Ok((self.code, self.out.clone(), self.err.clone()))
        }
        fn ask(&self, name: &str, args: &[&str]) -> Answer {
            answer(name, &s(args), &|p, a| self.call(p, a), &no_stat)
        }
    }

    fn missing_tool(_: &str, _: &[&str]) -> Result<(i32, String, String), String> {
        Err("No such file or directory (os error 2)".into())
    }

    fn obj(a: &Answer) -> &Map<String, Value> {
        match a {
            Answer::Now(m) | Answer::Final(m) => m,
            other => panic!("expected an object, got {other:?}"),
        }
    }
    fn field<'a>(a: &'a Answer, k: &str) -> &'a str {
        obj(a).get(k).and_then(Value::as_str).unwrap_or_else(|| panic!("no {k} in {a:?}"))
    }

    // ---- the table ----

    #[test]
    fn the_four_builtins_with_their_defaults_and_floors() {
        let names: Vec<&str> = ALL.iter().map(|b| b.name).collect();
        assert_eq!(names, ["unit", "file", "gh-run", "gh-pr"]);
        let u = get("unit").unwrap();
        assert_eq!((u.every, u.min_every, u.timeout), (15.0, 5.0, 20.0));
        let f = get("file").unwrap();
        assert_eq!((f.every, f.min_every, f.timeout), (10.0, 2.0, 20.0));
        for g in ["gh-run", "gh-pr"] {
            let g = get(g).unwrap();
            assert_eq!((g.every, g.min_every, g.timeout), (60.0, 30.0, 20.0));
        }
        assert!(get("cmd").is_none());
    }

    // ---- check_args ----

    #[test]
    fn check_args_refuses_each_wrong_shape_with_the_usage_line() {
        for (name, args, says) in [
            ("unit", &["-x"][..], "unit"),
            ("unit", &["--user"][..], "unit"),
            ("unit", &["a b.service"][..], "unit"),
            ("unit", &["foo.bogus"][..], "suffix"),
            ("unit", &[".service"][..], "unit"),
            ("unit", &["hearth-rc.service", "both"][..], "user"),
            ("unit", &[][..], "1 or 2"),
            ("unit", &["a.service", "user", "x"][..], "1 or 2"),
            ("gh-run", &["../x", "123"][..], "OWNER/REPO"),
            ("gh-run", &["cli/..", "123"][..], "OWNER/REPO"),
            ("gh-run", &["cli", "123"][..], "OWNER/REPO"),
            ("gh-run", &["cli/cli/x", "123"][..], "OWNER/REPO"),
            ("gh-run", &["-R/cli", "123"][..], "OWNER/REPO"),
            ("gh-run", &["cli/cli", "12a"][..], "digits"),
            ("gh-run", &["cli/cli", "-1"][..], "digits"),
            ("gh-run", &["cli/cli"][..], "2"),
            ("gh-pr", &["cli/cli", ""][..], "digits"),
            ("gh-pr", &["cli/cli", "1", "2"][..], "2"),
            ("file", &["relative/path"][..], "absolute"),
            ("file", &["-rf"][..], "absolute"),
            ("file", &["/tmp/a\nb"][..], "control"),
            ("file", &[][..], "1"),
        ] {
            let b = get(name).unwrap();
            let usage = format!("usage: {} {}", b.name, b.args);
            let e = check_args(name, &s(args)).expect_err(&format!("{name} {args:?} was accepted"));
            assert!(e.contains(says), "{name} {args:?}: {e:?} does not say {says:?}");
            assert!(e.ends_with(&usage), "{name} {args:?}: {e:?} does not end with {usage:?}");
            assert!(!e.contains('\n'), "{e:?}");
        }
        let e = check_args("cmd", &s(&["rm"])).unwrap_err();
        assert!(e.contains("unit, file, gh-run, gh-pr"), "{e}");
    }

    #[test]
    fn check_args_accepts_the_shapes_people_use() {
        for (name, args) in [
            ("unit", &["hearth-rc.service"][..]),
            ("unit", &["hearth-rc"][..]),
            ("unit", &["luna-failure-alert@luna-alerts.service.service", "user"][..]),
            ("unit", &["sshd.service", "system"][..]),
            ("unit", &["dev-disk-by\\x2duuid-1234.device", "system"][..]),
            ("unit", &["luna-alerts.timer"][..]),
            ("gh-run", &["cli/cli", "50430577146"][..]),
            ("gh-run", &["SteveUlin/margin.rs", "1"][..]),
            ("gh-pr", &["my_org/repo-name", "15386"][..]),
            ("file", &["/etc/hostname"][..]),
            ("file", &["/home/me/a file with spaces.txt"][..]),
        ] {
            assert_eq!(check_args(name, &s(args)), Ok(()), "{name} {args:?}");
        }
    }

    // ---- unit ----

    // Fixtures: real `systemctl --user show --timestamp=unix --property=LoadState,ActiveState,
    // SubState,Result,Type,StateChangeTimestamp,ExecMainStartTimestamp,ExecMainStatus -- UNIT`
    // on luna, systemd 262 (ran 2026-12-19). It prints the properties in its own order, not in
    // the order asked, and exits 0 for a unit it does not know (LoadState=not-found).
    const UNIT_RUNNING: &str = "LoadState=loaded\nActiveState=active\nSubState=running\nStateChangeTimestamp=@1797440146\nType=simple\n\
                                Result=success\nExecMainStartTimestamp=@1797440146\nExecMainStatus=0\n";
    const UNIT_ONESHOT_RAN: &str = "LoadState=loaded\nActiveState=inactive\nSubState=dead\nStateChangeTimestamp=@1797696980\nType=oneshot\n\
                                    Result=success\nExecMainStartTimestamp=@1797696979\nExecMainStatus=0\n";
    const UNIT_ONESHOT_NEVER_RAN: &str = "LoadState=loaded\nActiveState=inactive\nSubState=dead\nStateChangeTimestamp=\nType=oneshot\n\
                                          Result=success\nExecMainStartTimestamp=\nExecMainStatus=0\n";
    const UNIT_NOT_FOUND: &str = "LoadState=not-found\nActiveState=inactive\nSubState=dead\nStateChangeTimestamp=\nType=\n\
                                  Result=success\nExecMainStartTimestamp=\nExecMainStatus=0\n";
    // Derived from the running one by hand (inferred shape: no unit was failed on luna today).
    const UNIT_FAILED: &str = "LoadState=loaded\nActiveState=failed\nSubState=failed\nStateChangeTimestamp=@1797440146\nType=simple\n\
                               Result=exit-code\nExecMainStartTimestamp=@1797440100\nExecMainStatus=1\n";
    const UNIT_STARTING: &str = "LoadState=loaded\nActiveState=activating\nSubState=start\nStateChangeTimestamp=@1797440146\nType=oneshot\n\
                                 Result=success\nExecMainStartTimestamp=@1797440146\nExecMainStatus=0\n";

    #[test]
    fn unit_maps_systemds_states() {
        let since = rfc3339(1797440146.0);
        for (out, state, result, has_since) in [
            (UNIT_RUNNING, "ok", "active (running)", true),
            (UNIT_ONESHOT_RAN, "ok", "inactive (dead)", true),
            (UNIT_ONESHOT_NEVER_RAN, "idle", "inactive (dead)", false),
            (UNIT_NOT_FOUND, "idle", "not found", false),
            (UNIT_FAILED, "fail", "failed (exit-code)", true),
            (UNIT_STARTING, "running", "activating (start)", true),
        ] {
            let t = Tool::new(0, out, "");
            let a = t.ask("unit", &["hearth-rc.service"]);
            assert_eq!(a.exit(), 0, "a unit is never done by itself: {a:?}");
            assert_eq!(field(&a, "state"), state, "{out}");
            assert_eq!(field(&a, "result"), result, "{out}");
            assert_eq!(field(&a, "text"), "hearth-rc.service");
            assert_eq!(obj(&a).contains_key("since"), has_since, "{a:?}");
            if out == UNIT_RUNNING {
                assert_eq!(field(&a, "since"), since);
            }
        }
    }

    #[test]
    fn unit_asks_systemctl_read_only_with_the_name_after_a_double_dash() {
        let t = Tool::new(0, UNIT_RUNNING, "");
        t.ask("unit", &["hearth-rc.service"]);
        t.ask("unit", &["sshd.service", "system"]);
        let seen = t.seen.borrow();
        assert_eq!(seen[0][0], "systemctl");
        assert_eq!(seen[0][1..3], ["--user", "show"]);
        assert_eq!(seen[0][seen[0].len() - 2..], ["--", "hearth-rc.service"]);
        assert!(seen[0].iter().any(|a| a == "--timestamp=unix"), "{seen:?}");
        assert_eq!(seen[1][1], "show", "system scope has no --user: {seen:?}");
        assert_eq!(seen[1].last().unwrap(), "sshd.service");
    }

    #[test]
    fn unit_without_systemctl_or_a_bus_is_broken() {
        let a = answer("unit", &s(&["x.service"]), &missing_tool, &no_stat);
        assert_eq!(a.exit(), 2);
        assert!(matches!(&a, Answer::Broken(r) if r.contains("systemctl")), "{a:?}");
        // Inferred from systemctl's wording when no user bus is reachable.
        let t = Tool::new(1, "", "Failed to connect to user scope bus via local transport: No such file or directory\n");
        let a = t.ask("unit", &["x.service"]);
        assert!(matches!(&a, Answer::Broken(r) if r.contains("Failed to connect")), "{a:?}");
        let t = Tool::new(0, "", "");
        assert_eq!(t.ask("unit", &["x.service"]).exit(), 2, "no ActiveState is a broken run");
    }

    // ---- gh-run ----

    // Fixtures: real `gh run view ID --repo cli/cli --json status,conclusion,name,displayTitle,
    // workflowName,headBranch,url,createdAt,updatedAt,jobs` with gh 2.107.0 (ran 2026-12-19),
    // each job's steps cut out.
    const RUN_FAILED: &str = r#"{"conclusion":"failure","createdAt":"2026-12-19T02:16:40Z","displayTitle":"Issue Triage (skills-driven)","headBranch":"trunk","jobs":[{"name":"activation","status":"completed","conclusion":"success","startedAt":"2026-12-19T02:16:48Z","completedAt":"2026-12-19T02:17:17Z","url":"https://github.com/cli/cli/actions/runs/50430577146/job/155602757998"},{"name":"agent","status":"completed","conclusion":"success","startedAt":"2026-12-19T02:17:27Z","completedAt":"2026-12-19T02:20:42Z","url":"https://github.com/cli/cli/actions/runs/50430577146/job/155602980968"},{"name":"detection","status":"completed","conclusion":"failure","startedAt":"2026-12-19T02:20:50Z","completedAt":"2026-12-19T02:26:18Z","url":"https://github.com/cli/cli/actions/runs/50430577146/job/155604193806"},{"name":"conclusion","status":"completed","conclusion":"success","startedAt":"2026-12-19T02:26:24Z","completedAt":"2026-12-19T02:26:43Z","url":"https://github.com/cli/cli/actions/runs/50430577146/job/155606155556"},{"name":"apply_suspected_spam","status":"completed","conclusion":"skipped","startedAt":"2026-12-19T02:26:18Z","completedAt":"2026-12-19T02:26:18Z","url":"https://github.com/cli/cli/actions/runs/50430577146/job/155606155651"}],"name":"Issue Triage (skills-driven)","status":"completed","updatedAt":"2026-12-19T02:26:44Z","url":"https://github.com/cli/cli/actions/runs/50430577146","workflowName":"Issue Triage (skills-driven)"}"#;
    const RUN_OK: &str = r#"{"conclusion":"success","createdAt":"2026-12-19T16:14:44Z","displayTitle":"Dependabot PR Triage Scheduler","headBranch":"trunk","jobs":[{"completedAt":"2026-12-19T16:14:59Z","conclusion":"success","databaseId":155851148718,"name":"dispatch","startedAt":"2026-12-19T16:14:52Z","status":"completed","url":"https://github.com/cli/cli/actions/runs/50509737002/job/155851148718"}],"name":"Dependabot PR Triage Scheduler","status":"completed","updatedAt":"2026-12-19T16:15:00Z","url":"https://github.com/cli/cli/actions/runs/50509737002","workflowName":"Dependabot PR Triage Scheduler"}"#;
    const RUN_QUEUED: &str = r#"{"conclusion":"","createdAt":"2026-12-07T19:14:10Z","displayTitle":"Add `gh auth identity` create, list, view, and delete commands","headBranch":"bagtoad/ma-04-auth-identity-cmd","jobs":[],"name":"Code Scanning","status":"queued","updatedAt":"2026-12-07T19:14:10Z","url":"https://github.com/cli/cli/actions/runs/47899713451","workflowName":"Code Scanning"}"#;
    // Derived by hand from RUN_FAILED (no run of cli/cli was in progress when the fixtures were
    // taken): the shape of an in-progress run is inferred.
    const RUN_IN_PROGRESS: &str = r#"{"conclusion":"","createdAt":"2026-12-19T02:16:40Z","displayTitle":"","headBranch":"trunk","jobs":[{"name":"activation","status":"completed","conclusion":"success"},{"name":"agent","status":"completed","conclusion":"failure"},{"name":"detection","status":"in_progress","conclusion":""}],"name":"Issue Triage","status":"in_progress","url":"https://github.com/cli/cli/actions/runs/50430577146","workflowName":"Issue Triage"}"#;

    fn run_with(status: &str, conclusion: &str) -> String {
        RUN_OK
            .replace(r#""status":"completed","updatedAt""#, &format!(r#""status":"{status}","updatedAt""#))
            .replace(r#""conclusion":"success","createdAt""#, &format!(r#""conclusion":"{conclusion}","createdAt""#))
    }

    #[test]
    fn gh_run_maps_a_runs_life() {
        let t = Tool::new(0, RUN_FAILED, "");
        let a = t.ask("gh-run", &["cli/cli", "50430577146"]);
        assert_eq!(a.exit(), 10, "{a:?}");
        assert_eq!(field(&a, "state"), "fail");
        assert_eq!(field(&a, "result"), "failure");
        assert_eq!(field(&a, "text"), "Issue Triage (skills-driven)");
        assert_eq!(field(&a, "target"), "https://github.com/cli/cli/actions/runs/50430577146");
        assert_eq!(field(&a, "since"), "2026-12-19T02:16:40Z");
        assert_eq!(field(&a, "detail"), "failed: detection");
        assert_eq!(field(&a, "branch"), "trunk");

        let a = Tool::new(0, RUN_OK, "").ask("gh-run", &["cli/cli", "50509737002"]);
        assert_eq!((a.exit(), field(&a, "state"), field(&a, "result")), (10, "ok", "success"));
        assert!(!obj(&a).contains_key("detail"));

        let a = Tool::new(0, RUN_QUEUED, "").ask("gh-run", &["cli/cli", "47899713451"]);
        assert_eq!((a.exit(), field(&a, "state"), field(&a, "result")), (0, "running", "queued"));

        let a = Tool::new(0, RUN_IN_PROGRESS, "").ask("gh-run", &["cli/cli", "50430577146"]);
        assert_eq!((a.exit(), field(&a, "state"), field(&a, "result")), (0, "running", "2/3 jobs"));
        assert_eq!(field(&a, "text"), "Issue Triage", "an empty display title falls back to the workflow");
        assert_eq!(field(&a, "detail"), "failed: agent", "a job that failed shows before the run ends");

        for (status, conclusion, state, result, exit) in [
            ("completed", "cancelled", "fail", "cancelled", 10),
            ("completed", "timed_out", "fail", "timed out", 10),
            ("completed", "action_required", "fail", "action required", 10),
            ("completed", "startup_failure", "fail", "startup failure", 10),
            ("completed", "skipped", "idle", "skipped", 10),
            ("completed", "neutral", "idle", "neutral", 10),
            ("waiting", "", "waiting", "waiting", 0),
            ("pending", "", "running", "queued", 0),
            ("requested", "", "running", "queued", 0),
        ] {
            let a = Tool::new(0, &run_with(status, conclusion), "").ask("gh-run", &["cli/cli", "1"]);
            assert_eq!((a.exit(), field(&a, "state"), field(&a, "result")), (exit, state, result), "{status} {conclusion}");
        }
    }

    #[test]
    fn gh_run_puts_its_parameters_after_flags_and_a_double_dash() {
        let t = Tool::new(0, RUN_OK, "");
        t.ask("gh-run", &["cli/cli", "50509737002"]);
        let seen = t.seen.borrow();
        assert_eq!(seen[0][..3], ["gh", "run", "view"]);
        let r = seen[0].iter().position(|a| a == "--repo").unwrap();
        assert_eq!(seen[0][r + 1], "cli/cli");
        assert_eq!(seen[0][seen[0].len() - 2..], ["--", "50509737002"]);
    }

    // Real stderr and exit codes of gh 2.107.0 (ran 2026-12-19): a run id that does not exist
    // (exit 1), no credentials (exit 4, an empty GH_CONFIG_DIR), no network (exit 1, under
    // `unshare -rn`). The rate-limit and server-error lines are inferred from gh's error format.
    const GH_404: &str = "failed to get run: HTTP 404: Not Found (https://api.github.com/repos/cli/cli/actions/runs/1?exclude_pull_requests=true)\n";
    const GH_NO_AUTH: &str =
        "To get started with GitHub CLI, please run:  gh auth login\nAlternatively, populate the GH_TOKEN environment variable with a GitHub API authentication token.\n";
    const GH_OFFLINE: &str = "failed to get run: Get \"https://api.github.com/repos/cli/cli/actions/runs/50430577146?exclude_pull_requests=true\": dial tcp 172.182.252.137:443: connect: network is unreachable\n";
    const GH_PR_404: &str = "GraphQL: Could not resolve to a PullRequest with the number of 999999. (repository.pullRequest)\n";

    #[test]
    fn gh_trouble_is_broken_or_later_by_its_cause() {
        for name in ["gh-run", "gh-pr"] {
            let args = ["cli/cli", "1"];
            let a = answer(name, &s(&args), &missing_tool, &no_stat);
            assert!(matches!(&a, Answer::Broken(r) if r.contains("gh is not installed")), "{a:?}");
            let a = Tool::new(4, "", GH_NO_AUTH).ask(name, &args);
            assert!(matches!(&a, Answer::Broken(r) if r.contains("not logged in") && r.contains("gh auth login")), "{a:?}");
            for err in [
                GH_OFFLINE,
                "error connecting to api.github.com\ncheck your internet connection or https://githubstatus.com\n",
                "HTTP 403: API rate limit exceeded for user ID 1. (https://api.github.com/graphql)\n",
                "HTTP 429: Too Many Requests\n",
                "You have exceeded a secondary rate limit.\n",
                "HTTP 502: Bad Gateway (https://api.github.com/repos/cli/cli/actions/runs/1)\n",
                "Post \"https://api.github.com/graphql\": dial tcp: lookup api.github.com: no such host\n",
                "net/http: TLS handshake timeout\n",
            ] {
                let a = Tool::new(1, "", err).ask(name, &args);
                assert_eq!(a.exit(), 11, "{name} {err:?}: {a:?}");
            }
            for err in [GH_404, GH_PR_404, "something odd\n", ""] {
                let a = Tool::new(1, "", err).ask(name, &args);
                assert_eq!(a.exit(), 2, "{name} {err:?}: {a:?}");
                assert!(matches!(&a, Answer::Broken(r) if !r.is_empty() && !r.contains('\n')), "{a:?}");
            }
            let a = Tool::new(1, "", GH_404).ask(name, &args);
            assert!(matches!(&a, Answer::Broken(r) if r.contains("404")), "{a:?}");
        }
    }

    // ---- gh-pr ----

    // Fixtures: real `gh pr view N --repo cli/cli --json number,title,state,url,
    // statusCheckRollup,mergedAt,headRefName` with gh 2.107.0 (ran 2026-12-19), the rollup cut
    // to a few entries and to the fields read. cli/cli reports only CheckRuns; the StatusContext
    // shape (`context`, `state`) is inferred from GitHub's GraphQL schema.
    const PR_OPEN: &str = r#"{"headRefName":"dependabot/github_actions/codeql-actions-dceba9cf0f","mergedAt":null,"number":15386,"state":"OPEN","statusCheckRollup":[{"__typename":"CheckRun","name":"label-external","status":"COMPLETED","conclusion":"SKIPPED","startedAt":"2026-12-18T14:02:23Z"},{"__typename":"CheckRun","name":"label-external","status":"COMPLETED","conclusion":"SKIPPED","startedAt":"2026-12-18T14:02:31Z"},{"__typename":"CheckRun","name":"CodeQL-Build (go, manual, ./.github/codeql/codeql-config.yml)","status":"COMPLETED","conclusion":"SUCCESS","startedAt":"2026-12-18T14:02:31Z"},{"__typename":"CheckRun","name":"build (ubuntu-latest)","status":"COMPLETED","conclusion":"SUCCESS","startedAt":"2026-12-18T14:02:32Z"},{"__typename":"CheckRun","name":"build (windows-latest)","status":"COMPLETED","conclusion":"SUCCESS","startedAt":"2026-12-18T14:02:27Z"},{"__typename":"CheckRun","name":"build (macos-latest)","status":"COMPLETED","conclusion":"SUCCESS","startedAt":"2026-12-18T14:02:28Z"},{"__typename":"CheckRun","name":"integration-tests (ubuntu-latest)","status":"COMPLETED","conclusion":"SUCCESS","startedAt":"2026-12-18T14:02:32Z"},{"__typename":"CheckRun","name":"CodeQL","status":"COMPLETED","conclusion":"SUCCESS","startedAt":"2026-12-18T14:02:59Z"}],"title":"chore(deps): Bump the codeql-actions group with 3 updates","url":"https://github.com/cli/cli/pull/15386"}"#;
    const PR_MERGED: &str = r#"{"headRefName":"copilot/fix-59704711","mergedAt":"2026-12-18T16:53:40Z","number":15389,"state":"MERGED","statusCheckRollup":[{"__typename":"CheckRun","conclusion":"SUCCESS","name":"lint","status":"COMPLETED"}],"title":"Add Tirion support to `gh skill install`","url":"https://github.com/cli/cli/pull/15389"}"#;
    const PR_CLOSED: &str = r#"{"headRefName":"cloudy-daze","mergedAt":null,"number":15381,"state":"CLOSED","statusCheckRollup":[{"__typename":"CheckRun","conclusion":"SUCCESS","name":"label-external / label_issues","status":"COMPLETED"},{"__typename":"CheckRun","conclusion":"SKIPPED","name":"ready-for-review","status":"COMPLETED"}],"title":"🐛 Match auth token usernames case-insensitively","url":"https://github.com/cli/cli/pull/15381"}"#;

    fn pr_with(rollup: &str) -> String {
        let head = &PR_OPEN[..PR_OPEN.find(r#""statusCheckRollup":"#).unwrap()];
        let tail = &PR_OPEN[PR_OPEN.find(r#","title":"#).unwrap()..];
        format!(r#"{head}"statusCheckRollup":{rollup}{tail}"#)
    }
    fn check(name: &str, status: &str, conclusion: &str) -> String {
        format!(r#"{{"__typename":"CheckRun","name":"{name}","status":"{status}","conclusion":"{conclusion}"}}"#)
    }
    fn context(name: &str, state: &str) -> String {
        format!(r#"{{"__typename":"StatusContext","context":"{name}","state":"{state}","targetUrl":"https://ci.example/1"}}"#)
    }

    #[test]
    fn gh_pr_maps_checks_and_the_end() {
        let a = Tool::new(0, PR_OPEN, "").ask("gh-pr", &["cli/cli", "15386"]);
        assert_eq!((a.exit(), field(&a, "state"), field(&a, "result")), (0, "ok", "checks pass"));
        assert_eq!(field(&a, "text"), "#15386 chore(deps): Bump the codeql-actions group with 3 updates");
        assert_eq!(field(&a, "target"), "https://github.com/cli/cli/pull/15386");
        assert_eq!(field(&a, "branch"), "dependabot/github_actions/codeql-actions-dceba9cf0f");

        let a = Tool::new(0, PR_MERGED, "").ask("gh-pr", &["cli/cli", "15389"]);
        assert_eq!((a.exit(), field(&a, "state"), field(&a, "result")), (10, "ok", "merged"));
        assert_eq!(field(&a, "since"), "2026-12-18T16:53:40Z");
        let a = Tool::new(0, PR_CLOSED, "").ask("gh-pr", &["cli/cli", "15381"]);
        assert_eq!((a.exit(), field(&a, "state"), field(&a, "result")), (10, "idle", "closed"));
        assert!(field(&a, "text").starts_with("#15381 🐛 Match"));

        let pending =
            format!("[{},{},{}]", check("build", "COMPLETED", "SUCCESS"), check("test", "IN_PROGRESS", ""), context("ci/legacy", "PENDING"));
        let a = Tool::new(0, &pr_with(&pending), "").ask("gh-pr", &["cli/cli", "15386"]);
        assert_eq!((a.exit(), field(&a, "state"), field(&a, "result")), (0, "running", "1/3 checks"));

        let failing = format!(
            "[{},{},{},{}]",
            check("build", "COMPLETED", "FAILURE"),
            check("test", "IN_PROGRESS", ""),
            context("ci/legacy", "ERROR"),
            check("lint", "COMPLETED", "SUCCESS")
        );
        let a = Tool::new(0, &pr_with(&failing), "").ask("gh-pr", &["cli/cli", "15386"]);
        assert_eq!((a.exit(), field(&a, "state"), field(&a, "result")), (0, "fail", "2 failing: build, ci/legacy"));
        assert_eq!(field(&a, "detail"), "failing: build\nfailing: ci/legacy");

        let a = Tool::new(0, &pr_with("[]"), "").ask("gh-pr", &["cli/cli", "15386"]);
        assert_eq!((a.exit(), field(&a, "state"), field(&a, "result")), (0, "idle", "no checks"));
        let a = Tool::new(0, &pr_with("null"), "").ask("gh-pr", &["cli/cli", "15386"]);
        assert_eq!((field(&a, "state"), field(&a, "result")), ("idle", "no checks"));

        let ok = format!("[{},{}]", context("ci/a", "SUCCESS"), check("b", "COMPLETED", "NEUTRAL"));
        let a = Tool::new(0, &pr_with(&ok), "").ask("gh-pr", &["cli/cli", "15386"]);
        assert_eq!((field(&a, "state"), field(&a, "result")), ("ok", "checks pass"));
    }

    #[test]
    fn gh_pr_counts_a_rerun_check_once_by_its_latest_run() {
        let rollup = r#"[{"__typename":"CheckRun","name":"build","status":"COMPLETED","conclusion":"FAILURE","startedAt":"2026-12-18T14:00:00Z"},
                         {"__typename":"CheckRun","name":"build","status":"COMPLETED","conclusion":"SUCCESS","startedAt":"2026-12-18T15:00:00Z"},
                         {"__typename":"CheckRun","name":"lint","status":"IN_PROGRESS","conclusion":"","startedAt":"2026-12-18T15:00:00Z"}]"#;
        let a = Tool::new(0, &pr_with(rollup), "").ask("gh-pr", &["cli/cli", "15386"]);
        assert_eq!((field(&a, "state"), field(&a, "result")), ("running", "1/2 checks"));
    }

    #[test]
    fn gh_pr_cuts_a_long_failing_list() {
        let names: Vec<String> = (0..12).map(|i| format!("integration-tests (matrix entry number {i})")).collect();
        let rollup = format!("[{}]", names.iter().map(|n| check(n, "COMPLETED", "FAILURE")).collect::<Vec<_>>().join(","));
        let a = Tool::new(0, &pr_with(&rollup), "").ask("gh-pr", &["cli/cli", "15386"]);
        let r = field(&a, "result");
        assert!(r.starts_with("12 failing: integration-tests"), "{r}");
        assert!(r.chars().count() <= 80, "{r}");
        assert!(r.ends_with(" more"), "{r}");
        assert_eq!(field(&a, "detail").lines().count(), 12);
    }

    #[test]
    fn gh_pr_puts_its_parameters_after_flags_and_a_double_dash() {
        let t = Tool::new(0, PR_OPEN, "");
        t.ask("gh-pr", &["cli/cli", "15386"]);
        let seen = t.seen.borrow();
        assert_eq!(seen[0][..3], ["gh", "pr", "view"]);
        assert_eq!(seen[0][seen[0].len() - 2..], ["--", "15386"]);
    }

    // ---- file ----

    #[test]
    fn file_reports_size_and_mtime_or_missing_and_is_never_done() {
        let st = |p: &str| -> Result<Option<FileInfo>, String> {
            match p {
                "/a" => Ok(Some(FileInfo { size: 1_234_567, mtime: Some(1797440146.5), dir: false })),
                "/d" => Ok(Some(FileInfo { size: 4096, mtime: Some(1797440146.0), dir: true })),
                "/locked/x" => Err("Permission denied (os error 13)".into()),
                _ => Ok(None),
            }
        };
        let ask = |p: &str| answer("file", &s(&[p]), &missing_tool, &st);
        let a = ask("/a");
        assert_eq!((a.exit(), field(&a, "state"), field(&a, "result"), field(&a, "text")), (0, "ok", "1.2 MB", "/a"));
        assert_eq!(field(&a, "since"), rfc3339(1797440146.0));
        let a = ask("/d");
        assert_eq!((field(&a, "state"), field(&a, "result")), ("ok", "directory"));
        let a = ask("/gone");
        assert_eq!((a.exit(), field(&a, "state"), field(&a, "result")), (0, "idle", "missing"));
        assert!(!obj(&a).contains_key("since"));
        let a = ask("/locked/x");
        assert!(matches!(&a, Answer::Broken(r) if r.contains("Permission denied")), "{a:?}");
    }

    #[test]
    fn sizes_read_in_a_few_characters() {
        for (n, want) in [
            (0, "0 B"),
            (999, "999 B"),
            (1000, "1.0 kB"),
            (1_234, "1.2 kB"),
            (12_345, "12 kB"),
            (999_499, "999 kB"),
            (999_999, "1.0 MB"),
            (1_234_567, "1.2 MB"),
            (123_456_789, "123 MB"),
            (5_000_000_000, "5.0 GB"),
            (u64::MAX, "18 EB"),
        ] {
            assert_eq!(fmt_size(n), want, "{n}");
        }
    }

    // ---- never panic ----

    /// The real fixtures cut at every character, and seeded random garbage, through every
    /// built-in with exit codes 0, 1 and 4: no panic, and every answer keeps the protocol.
    #[test]
    fn fuzz_no_tool_output_panics_and_every_answer_keeps_the_protocol() {
        let fixtures = [
            UNIT_RUNNING,
            UNIT_ONESHOT_RAN,
            UNIT_NOT_FOUND,
            UNIT_FAILED,
            RUN_FAILED,
            RUN_OK,
            RUN_QUEUED,
            RUN_IN_PROGRESS,
            PR_OPEN,
            PR_MERGED,
            PR_CLOSED,
            GH_OFFLINE,
        ];
        let pieces = [
            "{",
            "}",
            "[",
            "]",
            "\"",
            ":",
            ",",
            "null",
            "true",
            "1e999",
            "-0",
            "\"status\"",
            "\"state\"",
            "\"jobs\"",
            "\"statusCheckRollup\"",
            "\"conclusion\"",
            "\"completed\"",
            "\"OPEN\"",
            "\"MERGED\"",
            "\"number\"",
            "\"CheckRun\"",
            "\"StatusContext\"",
            "\"name\"",
            "ActiveState=",
            "LoadState=",
            "\n",
            "=",
            "@",
            "@99999999999999999999",
            "active",
            "failed",
            "\u{0}",
            "é",
            "🐛",
            "\\u0000",
        ];
        let mut seed: u64 = 0x5eed;
        let mut next = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        let mut inputs: Vec<String> = Vec::new();
        for f in fixtures {
            for (i, _) in f.char_indices() {
                inputs.push(f[..i].to_string());
            }
        }
        for _ in 0..3000 {
            let n = next() % 24;
            inputs.push((0..n).map(|_| pieces[next() % pieces.len()]).collect());
        }
        let checks = |name: &str, args: &[&str], out: &str, code: i32, case: usize| {
            let a = Tool::new(code, out, out).ask(name, args);
            match &a {
                Answer::Now(m) | Answer::Final(m) => {
                    let st = m.get("state").and_then(Value::as_str).unwrap_or("");
                    assert!(["running", "ok", "fail", "waiting", "idle"].contains(&st), "case {case}: {a:?}");
                    assert!(m.get("text").and_then(Value::as_str).is_some_and(|t| !t.is_empty()), "case {case}: {a:?}");
                    assert!(m.get("result").and_then(Value::as_str).is_some(), "case {case}: {a:?}");
                    assert!(m.values().all(Value::is_string), "case {case}: flat strings only: {a:?}");
                    if let Some(t) = m.get("since").and_then(Value::as_str) {
                        assert!(parse_rfc3339(t).is_some(), "case {case}: since {t:?}");
                    }
                }
                Answer::Later(r) | Answer::Broken(r) => {
                    assert!(!r.is_empty() && !r.contains('\n') && !r.chars().any(char::is_control), "case {case}: {r:?}")
                }
            }
        };
        for (case, out) in inputs.iter().enumerate() {
            for code in [0, 1, 4] {
                checks("unit", &["x.service"], out, code, case);
                checks("gh-run", &["cli/cli", "1"], out, code, case);
                checks("gh-pr", &["cli/cli", "1"], out, code, case);
            }
        }
    }

    #[test]
    fn run_refuses_bad_parameters_before_calling_anything() {
        assert_eq!(run("gh-run", &s(&["--help", "1"])), 2);
        assert_eq!(run("nope", &s(&[])), 2);
    }
}
