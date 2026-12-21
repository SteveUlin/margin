//! Built-in watcher sources: `unit`, `file`, `gh-run`, `gh-pr`, `port`, `pid`, `tail`, `df`, `has`, `lacks`.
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
    Builtin {
        name: "port",
        args: "[HOST:]PORT",
        about: "whether something accepts TCP connections there (a dev server is up); HOST defaults to localhost",
        every: 10.0,
        min_every: 2.0,
        timeout: 10.0,
    },
    Builtin {
        name: "pid",
        args: "PID",
        about: "a process, until it exits (a long build or a background job); reads /proc",
        every: 10.0,
        min_every: 2.0,
        timeout: 10.0,
    },
    Builtin {
        name: "tail",
        args: "/abs/path [DONE_TEXT [FAIL_TEXT]]",
        about: "a log's last line; finished ok when it holds DONE_TEXT, failed when it holds FAIL_TEXT",
        every: 5.0,
        min_every: 1.0,
        timeout: 10.0,
    },
    Builtin {
        name: "df",
        args: "/abs/mount [PCT]",
        about: "how full a filesystem is; fail at PCT percent used (default 90)",
        every: 300.0,
        min_every: 10.0,
        timeout: 10.0,
    },
    Builtin {
        name: "has",
        args: "PATH TEXT",
        about: "whether a file, or a file in a directory, holds TEXT exactly; fail when none does",
        every: 30.0,
        min_every: 2.0,
        timeout: 20.0,
    },
    Builtin {
        name: "lacks",
        args: "PATH TEXT",
        about: "the other way round: fail once TEXT is there, with the file and line",
        every: 30.0,
        min_every: 2.0,
        timeout: 20.0,
    },
];

/// The ones whose first parameter is a path.
pub const PATHS: &[&str] = &["file", "tail", "df", "has", "lacks"];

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
            let want = if lo == hi {
                format!("{lo}")
            } else if hi == lo + 1 {
                format!("{lo} or {hi}")
            } else {
                format!("{lo} to {hi}")
            };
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
            abs_path(&args[0]).map_err(usage)?;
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
        "port" => {
            count(1, 1)?;
            host_port(&args[0]).map_err(usage)?;
        }
        "pid" => {
            count(1, 1)?;
            let p = &args[0];
            if p.is_empty() || p.len() > 10 || !p.bytes().all(|c| c.is_ascii_digit()) || p.parse::<u32>().map_or(true, |n| n == 0) {
                return Err(usage(format!("the pid is a whole number above 0, not {:?}", one_line(p))));
            }
        }
        "tail" | "df" => {
            if name == "tail" {
                count(1, 3)?
            } else {
                count(1, 2)?
            };
            abs_path(&args[0]).map_err(usage)?;
            if name == "tail" {
                if let Some(t) = args[1..].iter().find(|t| t.is_empty() || t.chars().any(char::is_control)) {
                    return Err(usage(format!("DONE_TEXT and FAIL_TEXT are non-empty, on one line, not {:?}", one_line(t))));
                }
            } else if let Some(p) = args.get(1) {
                if p.parse::<u8>().map_or(true, |n| n == 0 || n > 100) {
                    return Err(usage(format!("PCT is a whole number from 1 to 100, not {:?}", one_line(p))));
                }
            }
        }
        "has" | "lacks" => {
            count(2, 2)?;
            abs_path(&args[0]).map_err(usage)?;
            if args[1].is_empty() || args[1].chars().any(char::is_control) {
                return Err(usage(format!("TEXT is non-empty, on one line, not {:?}", one_line(&args[1]))));
            }
        }
        _ => unreachable!("every built-in in ALL is matched"),
    }
    Ok(())
}

/// An absolute path on one line: what `file`, `tail` and `df` take.
fn abs_path(p: &str) -> Result<(), String> {
    if p.chars().any(char::is_control) {
        return Err("the path holds a control character".into());
    }
    if !p.starts_with('/') {
        return Err(format!("the path must be absolute (start with /), not {:?}", one_line(p)));
    }
    Ok(())
}

/// `[HOST:]PORT`, split: a host of letters, digits, `.` and `-` (or an IPv6 address in
/// brackets), never starting with `-`; a port from 1 to 65535. No host is `localhost`.
pub fn host_port(s: &str) -> Result<(String, u16), String> {
    let bad = || format!("the address is [HOST:]PORT (localhost:8080, 8080, [::1]:5432), not {:?}", one_line(s));
    let (host, port) = match s.rsplit_once(':') {
        None => ("localhost", s),
        Some((h, p)) => (h, p),
    };
    let port: u16 = port.parse().ok().filter(|p| *p > 0 && !port.starts_with('+')).ok_or_else(bad)?;
    let host_ok = if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        !inner.is_empty() && inner.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
    } else {
        !host.is_empty() && host.len() <= 253 && !host.starts_with('-') && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    };
    if !host_ok {
        return Err(bad());
    }
    Ok((host.to_string(), port))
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
        // These four read the machine directly (a socket, /proc, a file, statvfs); each is a
        // pure function of what it read, and the tests hand that in.
        "port" => match host_port(arg(0)) {
            Ok((h, p)) => port(arg(0), real_connect(&h, p)),
            Err(e) => Answer::Broken(e),
        },
        "pid" => pid(arg(0), arg(0).parse().ok().and_then(real_proc)),
        "tail" => tail(arg(0), args.get(1).map(String::as_str), args.get(2).map(String::as_str), real_tail(arg(0))),
        "df" => disk(arg(0), args.get(1).and_then(|p| p.parse().ok()).unwrap_or(90), real_statvfs(arg(0))),
        "has" | "lacks" => search(name == "has", arg(0), arg(1), real_search(arg(0), arg(1))),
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

// ---- port ----

/// What one knock on a TCP port found.
#[derive(Clone, Debug, PartialEq)]
pub enum Knock {
    /// Some address of the host accepted the connection.
    Open,
    /// Refused: nothing listens there.
    Refused,
    /// No answer within the connect timeout (a firewall that drops, a host that is down).
    NoAnswer,
    /// The host name did not resolve, or another network error: cannot tell right now.
    Trouble(String),
}

/// How long one address may take to accept.
const KNOCK: std::time::Duration = std::time::Duration::from_secs(3);

fn real_connect(host: &str, port: u16) -> Knock {
    use std::io::ErrorKind;
    use std::net::{TcpStream, ToSocketAddrs};
    let h = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<_> = match (h, port).to_socket_addrs() {
        Ok(a) => a.collect(),
        Err(e) => return Knock::Trouble(format!("cannot resolve {h}: {e}")),
    };
    // `localhost` is ::1 and 127.0.0.1; a server bound to one of them refuses on the other, so
    // every address is tried and the best answer wins (open, then refused, then silence).
    let mut best = Knock::Trouble(format!("{h} has no address"));
    for a in addrs {
        match TcpStream::connect_timeout(&a, KNOCK) {
            Ok(_) => return Knock::Open,
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => best = Knock::Refused,
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                if best != Knock::Refused {
                    best = Knock::NoAnswer
                }
            }
            Err(e) => {
                if matches!(best, Knock::Trouble(_)) {
                    best = Knock::Trouble(e.to_string())
                }
            }
        }
    }
    best
}

fn port(target: &str, k: Knock) -> Answer {
    let text = format!("port {target}");
    match k {
        Knock::Open => Answer::Now(row("ok", &text, "listening", &[])),
        Knock::Refused => Answer::Now(row("idle", &text, "closed", &[])),
        Knock::NoAnswer => Answer::Now(row("idle", &text, "no answer in 3s", &[])),
        Knock::Trouble(e) => Answer::Later(one_line(&e)),
    }
}

// ---- pid ----

/// A process as /proc shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcInfo {
    /// The kernel's short name (`/proc/PID/stat`'s second field).
    pub comm: String,
    /// The state letter: R S D T t Z X I...
    pub state: char,
    /// `/proc/PID/cmdline`, its NULs as spaces; empty for a kernel thread or a zombie.
    pub cmdline: String,
    /// When it started, epoch seconds.
    pub start: Option<f64>,
}

/// `/proc/PID/stat` read, or none when there is no such process. The name sits in parentheses
/// and may hold `)` and spaces, so the fields are counted from the last `)` (proc(5)).
fn real_proc(pid: u32) -> Option<ProcInfo> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (head, rest) = stat.rsplit_once(')')?;
    let comm = head.split_once('(').map(|(_, c)| c.to_string()).unwrap_or_default();
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let state = fields.first().and_then(|s| s.chars().next()).unwrap_or('?');
    // starttime is field 22, in clock ticks since boot; the state is field 3, so index 19 here.
    let ticks: Option<f64> = fields.get(19).and_then(|t| t.parse().ok());
    let btime: Option<f64> =
        std::fs::read_to_string("/proc/stat").ok().and_then(|s| s.lines().find_map(|l| l.strip_prefix("btime ").and_then(|v| v.trim().parse().ok())));
    // SAFETY: sysconf reads a constant and has no preconditions.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    let start = match (ticks, btime) {
        (Some(t), Some(b)) if hz > 0.0 => Some(b + t / hz),
        _ => None,
    };
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|b| String::from_utf8_lossy(&b).split('\0').filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    Some(ProcInfo { comm, state, cmdline, start })
}

/// Running until it is gone. Gone is final, and `idle`, not `ok`: margin is not its parent and
/// cannot read its exit status, so it never claims the job went well.
fn pid(id: &str, p: Option<ProcInfo>) -> Answer {
    let gone = || Answer::Final(row("idle", &format!("pid {id}"), "exited", &[]));
    let Some(p) = p else { return gone() };
    if matches!(p.state, 'Z' | 'X' | 'x') {
        return gone();
    }
    let text = if p.cmdline.is_empty() { p.comm.clone() } else { p.cmdline.clone() };
    let text = if text.trim().is_empty() { format!("pid {id}") } else { one_line(&text) };
    let (state, result) = match p.state {
        'T' | 't' => ("waiting", format!("stopped · pid {id}")),
        _ => ("running", format!("pid {id}")),
    };
    Answer::Now(row(state, &text, &result, &[("since", p.start.and_then(stamp))]))
}

// ---- tail ----

/// The lines `tail` keeps: the last result, the detail, and where DONE_TEXT and FAIL_TEXT are
/// looked for.
pub const TAIL_LINES: usize = 20;
/// How much of the file's end one check reads.
const TAIL_BYTES: u64 = 64 * 1024;

/// A log's last lines and when it last changed.
#[derive(Clone, Debug, PartialEq)]
pub struct Tail {
    pub lines: Vec<String>,
    pub mtime: Option<f64>,
}

/// The last non-empty lines of `bytes`, oldest first: colour codes out, and of a line a
/// progress bar redrew with `\r` only what it showed last.
pub fn last_lines(bytes: &[u8], n: usize) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut out: Vec<String> = Vec::new();
    for line in text.split('\n').rev() {
        let shown = line.trim_end_matches('\r').rsplit('\r').next().unwrap_or("");
        let clean = strip_csi(shown);
        let clean: String = clean.chars().map(|c| if c == '\t' { ' ' } else { c }).filter(|c| !c.is_control()).collect();
        let clean = clean.trim_end();
        if !clean.trim().is_empty() {
            out.push(clean.to_string());
            if out.len() == n {
                break;
            }
        }
    }
    out.reverse();
    out
}

/// Text without its CSI escapes (`ESC [ … final`), the colours a build writes to a log.
fn strip_csi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' && it.peek() == Some(&'[') {
            it.next();
            for d in it.by_ref() {
                if ('@'..='~').contains(&d) {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn real_tail(path: &str) -> Result<Option<Tail>, String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let m = f.metadata().map_err(|e| e.to_string())?;
    if m.is_dir() {
        return Err("it is a directory".into());
    }
    let mtime = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64());
    let from = m.len().saturating_sub(TAIL_BYTES);
    f.seek(SeekFrom::Start(from)).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    f.take(TAIL_BYTES).read_to_end(&mut buf).map_err(|e| e.to_string())?;
    // A read that starts mid-file drops its first, partial line.
    let buf = if from > 0 { buf.splitn(2, |b| *b == b'\n').nth(1).unwrap_or(&[]).to_vec() } else { buf };
    Ok(Some(Tail { lines: last_lines(&buf, TAIL_LINES), mtime }))
}

/// The last line as the result. With DONE_TEXT the log is `running` until one of its last
/// lines holds it (final, `ok`); FAIL_TEXT ends it as `fail` and wins over DONE_TEXT, because a
/// test runner prints its summary line on failure too (`test result: FAILED`).
fn tail(path: &str, done: Option<&str>, fail: Option<&str>, t: Result<Option<Tail>, String>) -> Answer {
    let t = match t {
        Err(e) => return Answer::Broken(format!("cannot read {}: {}", one_line(path), one_line(&e))),
        Ok(None) => return Answer::Now(row("idle", path, "missing", &[])),
        Ok(Some(t)) => t,
    };
    let last = t.lines.last().map(String::as_str).unwrap_or("(empty)");
    let detail = (t.lines.len() > 1).then(|| t.lines.join("\n"));
    let more = [("since", t.mtime.and_then(stamp)), ("detail", detail)];
    let holds = |needle: Option<&str>| needle.is_some_and(|n| t.lines.iter().any(|l| l.contains(n)));
    if holds(fail) {
        return Answer::Final(row("fail", path, last, &more));
    }
    if holds(done) {
        return Answer::Final(row("ok", path, last, &more));
    }
    // with nothing to look for, a log says nothing of how it went: no tick on a job still going
    let state = if done.is_some() || fail.is_some() { "running" } else { "idle" };
    Answer::Now(row(state, path, last, &more))
}

// ---- has, lacks ----

/// What a search looks at: a file up to this many bytes, and in a directory at most this many
/// files. Past either there is no answer, never a wrong one.
const SEARCH_BYTES: u64 = 8 * 1024 * 1024;
const SEARCH_FILES: usize = 20_000;
/// Directories that hold what a build or a tool wrote, not what a person did.
const SKIPPED: &[&str] = &["target", "node_modules", "dist", "build", "__pycache__"];

/// Where `text` is first found at or under `path`, as (file, line): `Ok(None)` when it is not
/// there. Hidden entries, links and `SKIPPED` directories are passed over; a file that is not
/// text is searched all the same.
fn real_search(path: &str, text: &str) -> Result<Option<(String, usize)>, String> {
    let root = std::path::Path::new(path);
    let find = |p: &std::path::Path| -> Result<Option<usize>, String> {
        let m = std::fs::metadata(p).map_err(|e| e.to_string())?;
        if m.len() > SEARCH_BYTES {
            return Err(format!("{} is over {}", p.file_name().unwrap_or_default().to_string_lossy(), fmt_size(SEARCH_BYTES)));
        }
        let b = std::fs::read(p).map_err(|e| e.to_string())?;
        let at = b.windows(text.len()).position(|w| w == text.as_bytes());
        Ok(at.map(|i| 1 + b[..i].iter().filter(|c| **c == b'\n').count()))
    };
    let m = std::fs::metadata(root).map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "no such file".into() } else { e.to_string() })?;
    if !m.is_dir() {
        let name = root.file_name().unwrap_or_default().to_string_lossy().into_owned();
        return Ok(find(root)?.map(|l| (name, l)));
    }
    let (mut dirs, mut seen) = (vec![root.to_path_buf()], 0);
    while let Some(d) = dirs.pop() {
        let mut es: Vec<_> = std::fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))?.flatten().collect();
        // the same place is named every time it is asked
        es.sort_by_key(|e| e.file_name());
        for e in es {
            let (name, Ok(t)) = (e.file_name(), e.file_type()) else { continue };
            let name = name.to_string_lossy();
            if name.starts_with('.') || t.is_symlink() {
                continue;
            }
            if t.is_dir() {
                if !SKIPPED.contains(&&*name) {
                    dirs.push(e.path());
                }
            } else if t.is_file() {
                seen += 1;
                if seen > SEARCH_FILES {
                    return Err(format!("over {SEARCH_FILES} files: name a smaller directory"));
                }
                // one file that cannot be read makes "not there" a guess
                if let Some(l) = find(&e.path())? {
                    return Ok(Some((e.path().strip_prefix(root).unwrap_or(&e.path()).display().to_string(), l)));
                }
            }
        }
    }
    Ok(None)
}

/// `has`: ok while the text is there; `lacks`: ok while it is not. Which place, or that there is
/// none, is the result either way.
fn search(want: bool, path: &str, text: &str, found: Result<Option<(String, usize)>, String>) -> Answer {
    let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or(path);
    let quoted = format!("“{}”", one_line(text));
    let label = format!("{name} {} {quoted}", if want { "has" } else { "lacks" });
    match found {
        Err(e) => Answer::Broken(format!("cannot search {}: {}", one_line(path), one_line(&e))),
        Ok(Some((file, line))) => Answer::Now(row(if want { "ok" } else { "fail" }, &label, &format!("{quoted} at {}:{line}", one_line(&file)), &[])),
        Ok(None) => Answer::Now(row(if want { "fail" } else { "ok" }, &label, &format!("no {quoted} in {name}"), &[])),
    }
}

// ---- disk ----

/// A filesystem's size as `df` counts it, in bytes: used (blocks less free blocks) and what an
/// unprivileged user may still write (available blocks), whose sum is less than the size by the
/// root reserve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fs {
    pub used: u64,
    pub avail: u64,
}

fn real_statvfs(path: &str) -> Result<Option<Fs>, String> {
    let c = std::ffi::CString::new(path).map_err(|e| e.to_string())?;
    // SAFETY: a zeroed statvfs is a valid out-parameter; `c` is a NUL-terminated path.
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        let e = std::io::Error::last_os_error();
        return if e.kind() == std::io::ErrorKind::NotFound { Ok(None) } else { Err(e.to_string()) };
    }
    let fr = s.f_frsize as u64;
    Ok(Some(Fs { used: (s.f_blocks as u64).saturating_sub(s.f_bfree as u64).saturating_mul(fr), avail: (s.f_bavail as u64).saturating_mul(fr) }))
}

/// Percent used, rounded up as `df` rounds it (a disk at 89.1% reads 90%).
pub fn used_pct(f: Fs) -> u64 {
    let total = f.used as u128 + f.avail as u128;
    if total == 0 {
        return 0;
    }
    (f.used as u128 * 100).div_ceil(total) as u64
}

fn disk(path: &str, limit: u8, f: Result<Option<Fs>, String>) -> Answer {
    let text = format!("disk {path}");
    match f {
        Err(e) => Answer::Broken(format!("cannot statvfs {}: {}", one_line(path), one_line(&e))),
        Ok(None) => Answer::Now(row("idle", &text, "missing", &[])),
        Ok(Some(f)) => {
            let pct = used_pct(f);
            let state = if pct >= limit as u64 { "fail" } else { "ok" };
            Answer::Now(row(state, &text, &format!("{pct}% used · {} free", fmt_size(f.avail)), &[]))
        }
    }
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
        assert_eq!(names, ["unit", "file", "gh-run", "gh-pr", "port", "pid", "tail", "df", "has", "lacks"]);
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
        assert!(e.contains("unit, file, gh-run, gh-pr, port, pid, tail, df"), "{e}");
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

    // ---- port, pid, tail, disk ----

    #[test]
    fn the_machine_sources_refuse_wrong_shapes_with_the_usage_line() {
        for (name, args, says) in [
            ("port", &[][..], "1"),
            ("port", &["http://localhost:80"][..], "[HOST:]PORT"),
            ("port", &["localhost:0"][..], "[HOST:]PORT"),
            ("port", &["localhost:65536"][..], "[HOST:]PORT"),
            ("port", &["localhost:+80"][..], "[HOST:]PORT"),
            ("port", &["-oProxy:22"][..], "[HOST:]PORT"),
            ("port", &["a b:22"][..], "[HOST:]PORT"),
            ("port", &["[]:22"][..], "[HOST:]PORT"),
            ("pid", &["0"][..], "above 0"),
            ("pid", &["-1"][..], "above 0"),
            ("pid", &["12a"][..], "above 0"),
            ("pid", &["99999999999"][..], "above 0"),
            ("tail", &["log.txt"][..], "absolute"),
            ("tail", &["/tmp/log", ""][..], "non-empty"),
            ("tail", &["/tmp/log", "ok", "a\nb"][..], "one line"),
            ("tail", &["/tmp/log", "a", "b", "c"][..], "1 to 3"),
            ("df", &["home"][..], "absolute"),
            ("df", &["/", "0"][..], "1 to 100"),
            ("df", &["/", "101"][..], "1 to 100"),
            ("df", &["/", "9x"][..], "1 to 100"),
        ] {
            let b = get(name).unwrap();
            let usage = format!("usage: {} {}", b.name, b.args);
            let e = check_args(name, &s(args)).expect_err(&format!("{name} {args:?} was accepted"));
            assert!(e.contains(says), "{name} {args:?}: {e:?} does not say {says:?}");
            assert!(e.ends_with(&usage), "{name} {args:?}: {e:?} does not end with {usage:?}");
        }
        for (name, args) in [
            ("port", &["8080"][..]),
            ("port", &["localhost:5173"][..]),
            ("port", &["db.internal:5432"][..]),
            ("port", &["[::1]:5432"][..]),
            ("port", &["127.0.0.1:22"][..]),
            ("pid", &["1"][..]),
            ("tail", &["/tmp/build.log"][..]),
            ("tail", &["/tmp/build.log", "test result: ok", "FAILED"][..]),
            ("df", &["/"][..]),
            ("df", &["/home", "95"][..]),
        ] {
            assert_eq!(check_args(name, &s(args)), Ok(()), "{name} {args:?}");
        }
        assert_eq!(host_port("8080"), Ok(("localhost".into(), 8080)));
        assert_eq!(host_port("[::1]:5432"), Ok(("[::1]".into(), 5432)));
    }

    #[test]
    fn port_says_listening_closed_or_silent_and_trouble_is_later() {
        let a = port("localhost:8080", Knock::Open);
        assert_eq!((field(&a, "state"), field(&a, "text"), field(&a, "result")), ("ok", "port localhost:8080", "listening"));
        assert_eq!(a.exit(), 0);
        let a = port("8080", Knock::Refused);
        assert_eq!((field(&a, "state"), field(&a, "result")), ("idle", "closed"));
        let a = port("8080", Knock::NoAnswer);
        assert_eq!((field(&a, "state"), field(&a, "result")), ("idle", "no answer in 3s"));
        assert_eq!(port("nohost:1", Knock::Trouble("cannot resolve nohost: failed\nlookup".into())), Answer::Later("lookup".into()));
    }

    #[test]
    fn port_knocks_on_a_real_listener_and_on_a_closed_port() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        assert_eq!(real_connect("127.0.0.1", p), Knock::Open);
        // `localhost` resolves to ::1 too, which refuses: the open address still wins.
        assert_eq!(real_connect("localhost", p), Knock::Open);
        drop(l);
        // a port freed a moment ago may be taken by another test running beside this one (seen
        // once in the gate, 2026-12-20): a fresh one until it refuses, five tries at most
        let closed = (0..5).map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port());
        let knocks: Vec<Knock> = std::iter::once(p).chain(closed).map(|p| real_connect("127.0.0.1", p)).collect();
        assert!(knocks.contains(&Knock::Refused), "{knocks:?}");
        assert!(knocks.iter().all(|k| matches!(k, Knock::Refused | Knock::Open)), "{knocks:?}");
    }

    #[test]
    fn pid_runs_until_the_process_is_gone_and_never_claims_it_went_well() {
        let p = |state: char, cmdline: &str| ProcInfo { comm: "cargo".into(), state, cmdline: cmdline.into(), start: Some(1_797_000_000.0) };
        let a = pid("42", Some(p('R', "cargo build --release")));
        assert_eq!((field(&a, "state"), field(&a, "text"), field(&a, "result")), ("running", "cargo build --release", "pid 42"));
        assert_eq!(field(&a, "since"), "2026-12-11T14:40:00Z");
        assert_eq!(a.exit(), 0);
        let a = pid("42", Some(p('S', "")));
        assert_eq!(field(&a, "text"), "cargo", "a kernel thread has no cmdline: its name");
        let a = pid("42", Some(p('T', "vim")));
        assert_eq!((field(&a, "state"), field(&a, "result")), ("waiting", "stopped · pid 42"));
        for gone in [None, Some(p('Z', "")), Some(p('X', ""))] {
            let a = pid("42", gone);
            assert_eq!((field(&a, "state"), field(&a, "text"), field(&a, "result")), ("idle", "pid 42", "exited"));
            assert_eq!(a.exit(), 10, "gone is final");
        }
    }

    #[test]
    fn pid_reads_this_process_from_proc() {
        let me = real_proc(std::process::id()).expect("this process is in /proc");
        assert!(!me.cmdline.is_empty() && me.state != 'Z', "{me:?}");
        let started = me.start.expect("a start time");
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        assert!(started <= now + 1.0 && started > now - 86_400.0 * 365.0, "start {started} vs now {now}");
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let id = child.id();
        child.wait().unwrap();
        assert_eq!(real_proc(id), None, "a reaped child is gone");
    }

    #[test]
    fn last_lines_keep_what_a_terminal_would_show_last() {
        let log = b"compiling a\n\x1b[32mcompiling b\x1b[0m\n\n  0%\r 50%\r100%\r\nwarning:\tunused\n";
        assert_eq!(last_lines(log, 20), ["compiling a", "compiling b", "100%", "warning: unused"]);
        assert_eq!(last_lines(log, 2), ["100%", "warning: unused"]);
        assert_eq!(last_lines(b"", 5), Vec::<String>::new());
        assert_eq!(last_lines(b"\xff\xfe broken utf8", 5), ["\u{fffd}\u{fffd} broken utf8"]);
    }

    #[test]
    fn tail_reports_the_last_line_and_finishes_on_its_texts() {
        let t = |lines: &[&str]| Ok(Some(Tail { lines: lines.iter().map(|l| l.to_string()).collect(), mtime: Some(1_797_000_000.0) }));
        let a = tail("/tmp/b.log", None, None, t(&["Compiling x", "Compiling y"]));
        assert_eq!((field(&a, "state"), field(&a, "text"), field(&a, "result")), ("idle", "/tmp/b.log", "Compiling y"));
        assert_eq!(field(&a, "detail"), "Compiling x\nCompiling y");
        assert_eq!(a.exit(), 0);
        let a = tail("/tmp/b.log", Some("test result: ok"), Some("FAILED"), t(&["running 3 tests", "test a ... ok"]));
        assert_eq!((field(&a, "state"), a.exit()), ("running", 0), "waiting for its text");
        let a = tail("/tmp/b.log", Some("test result: ok"), Some("FAILED"), t(&["test a ... ok", "test result: ok. 3 passed"]));
        assert_eq!((field(&a, "state"), a.exit()), ("ok", 10));
        let summary = ["test b ... FAILED", "test result: FAILED. 2 passed; 1 failed", "error: test failed, to rerun pass `--lib`"];
        let a = tail("/tmp/b.log", Some("test result:"), Some("FAILED"), t(&summary));
        assert_eq!((field(&a, "state"), field(&a, "result"), a.exit()), ("fail", "error: test failed, to rerun pass `--lib`", 10));
        let a = tail("/tmp/b.log", None, None, t(&[]));
        assert_eq!(field(&a, "result"), "(empty)");
        let a = tail("/tmp/none.log", Some("done"), None, Ok(None));
        assert_eq!((field(&a, "state"), field(&a, "result"), a.exit()), ("idle", "missing", 0));
        assert!(matches!(tail("/tmp", None, None, Err("it is a directory".into())), Answer::Broken(_)));
    }

    #[test]
    fn tail_reads_only_the_end_of_a_long_file() {
        let dir = std::env::temp_dir().join(format!("margin-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("long.log");
        let mut body = String::new();
        for i in 0..20_000 {
            body.push_str(&format!("line {i}\n"));
        }
        std::fs::write(&p, &body).unwrap();
        let t = real_tail(p.to_str().unwrap()).unwrap().unwrap();
        assert_eq!(t.lines.len(), TAIL_LINES);
        assert_eq!(t.lines.last().unwrap(), "line 19999");
        assert_eq!(t.lines[0], "line 19980");
        assert!(t.mtime.is_some());
        assert_eq!(real_tail(dir.join("none").to_str().unwrap()), Ok(None));
        assert!(real_tail(dir.to_str().unwrap()).is_err(), "a directory is no log");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn disk_fails_at_its_limit_and_rounds_up_as_df_does() {
        assert_eq!(used_pct(Fs { used: 891, avail: 109 }), 90);
        assert_eq!(used_pct(Fs { used: 0, avail: 0 }), 0);
        assert_eq!(used_pct(Fs { used: u64::MAX, avail: u64::MAX }), 50);
        let a = disk("/", 90, Ok(Some(Fs { used: 73_000_000_000, avail: 27_000_000_000 })));
        assert_eq!((field(&a, "state"), field(&a, "text"), field(&a, "result")), ("ok", "disk /", "73% used · 27 GB free"));
        let a = disk("/", 90, Ok(Some(Fs { used: 891, avail: 109 })));
        assert_eq!(field(&a, "state"), "fail");
        let a = disk("/", 95, Ok(Some(Fs { used: 891, avail: 109 })));
        assert_eq!(field(&a, "state"), "ok", "the limit is the row's");
        assert_eq!(field(&disk("/gone", 90, Ok(None)), "result"), "missing");
        let root = real_statvfs("/").unwrap().expect("/ is mounted");
        assert!(root.used + root.avail > 0, "{root:?}");
        assert_eq!(real_statvfs("/no/such/mount/here"), Ok(None));
    }

    // ---- has, lacks ----

    #[test]
    fn has_and_lacks_say_where_or_that_it_is_nowhere() {
        let d = std::env::temp_dir().join(format!("margin-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for sub in ["src/a", "src/target", "src/.git"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        std::fs::write(d.join("src/a/x.rs"), "one\ntwo dedup(\n").unwrap();
        std::fs::write(d.join("src/target/y.rs"), "built\n").unwrap();
        std::fs::write(d.join("src/.git/z"), "built\n").unwrap();
        let ask = |name: &str, p: &str, t: &str| {
            let p = d.join(p).display().to_string();
            let a = answer(name, &[p, t.into()], &|_, _| panic!("runs nothing"), &|_| panic!("stats nothing"));
            (field(&a, "state").to_string(), field(&a, "result").to_string())
        };
        let is = |s: &str, r: &str| (s.to_string(), r.to_string());
        assert_eq!(ask("has", "src/a/x.rs", "dedup("), is("ok", "“dedup(” at x.rs:2"));
        assert_eq!(ask("lacks", "src", "dedup("), is("fail", "“dedup(” at a/x.rs:2"));
        assert_eq!(ask("has", "src", "built"), is("fail", "no “built” in src"), "what a build wrote is not the source");
        assert_eq!(ask("lacks", "src", "nope"), is("ok", "no “nope” in src"));
        // a file that moved is no answer: `lacks` must not hold because of a typo
        for name in ["has", "lacks"] {
            let a = answer(name, &[d.join("gone").display().to_string(), "x".into()], &|_, _| panic!(), &|_| panic!());
            assert!(matches!(&a, Answer::Broken(e) if e.contains("no such file")), "{a:?}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
