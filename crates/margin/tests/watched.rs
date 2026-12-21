//! Watched rows from the outside: `margin source …` and `margin watch …` against the real binary
//! on a private store, and the daemon's scheduler end to end (real short intervals: the floor is
//! lowered for these tests only, through `MARGIN_WATCH_MIN_EVERY`). Every wait polls for its
//! condition with a deadline; none sleeps a fixed time and then asserts.

mod common;

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_margin");

/// A scratch store (`home`), a working directory and a place for scripts beside it.
struct Tmp {
    root: PathBuf,
}

impl Tmp {
    fn new(name: &str) -> Tmp {
        let root = std::env::temp_dir().join(format!("margin-watched-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("work")).unwrap();
        Tmp { root }
    }
    fn home(&self) -> PathBuf {
        self.root.join("home")
    }
    fn work(&self) -> PathBuf {
        self.root.join("work")
    }
    /// A file under the scratch root.
    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
    /// Write an executable script and return its path.
    fn script(&self, name: &str, body: &str) -> String {
        let p = self.work().join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.display().to_string()
    }
    /// Run margin as a person's shell would: (exit code, stdout, stderr).
    fn run(&self, argv: &[&str]) -> (i32, String, String) {
        let out = Command::new(BIN)
            .args(argv)
            .current_dir(self.work())
            .env("HOME", &self.root)
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("MARGIN_HOME", self.home())
            .env("MARGIN_PROJECT", "p")
            .env("MARGIN_HOST", "plain")
            // for these tests only: rows every few tenths of a second
            .env("MARGIN_WATCH_MIN_EVERY", "0.1s")
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("ZELLIJ")
            .env_remove("ZELLIJ_SESSION_NAME")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    }
    fn ok(&self, argv: &[&str]) -> String {
        let (code, out, err) = self.run(argv);
        assert_eq!(code, 0, "margin {argv:?}: {out}{err}");
        out
    }
    fn err(&self, argv: &[&str]) -> String {
        let (code, out, err) = self.run(argv);
        assert_ne!(code, 0, "margin {argv:?} should be refused: {out}");
        err
    }
    fn json(&self, argv: &[&str]) -> Value {
        let out = self.ok(argv);
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("margin {argv:?} printed no JSON ({e}): {out}"))
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        // nothing this test started outlives it: the daemon, if one is up
        let pidf = self.home().join("p/daemon.pid");
        let held = std::fs::File::open(self.home().join("p/daemon.lock")).map(|f| f.try_lock().is_err()).unwrap_or(false);
        if let (true, Ok(pid)) = (held, std::fs::read_to_string(&pidf)) {
            let _ = Command::new("kill").arg(pid.trim()).status();
            let t = Instant::now();
            while std::fs::File::open(self.home().join("p/daemon.lock")).map(|f| f.try_lock().is_err()).unwrap_or(false)
                && t.elapsed() < Duration::from_secs(5)
            {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Poll `done` until it holds, for at most `secs` (generous: the machine may be busy).
fn wait_for(what: &str, secs: u64, mut done: impl FnMut() -> bool) {
    let t = Instant::now();
    while !done() {
        assert!(t.elapsed() < Duration::from_secs(secs), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
        && !std::fs::read_to_string(format!("/proc/{pid}/stat")).map(|s| s.split_whitespace().nth(2) == Some("Z")).unwrap_or(false)
}

// ------------------------------------------------------------------ sources

/// `source add` registers a command once per machine, `ls` lists it beside the built-ins, `run`
/// prints the outcome and the row's fields, and `rm` takes it away; a name that exists, a bad
/// interval and an unknown name are refused.
#[test]
fn a_source_is_registered_listed_run_and_removed() {
    let t = Tmp::new("source");
    let disk = t.script("disk.sh", r#"printf '{"state":"ok","text":"disk %s","result":"42%%","owner":"ada"}\n' "$1""#);
    let out = t.ok(&["source", "add", "disk", "--every", "5m", "--about", "MOUNT: how full a mount is", "--", &disk]);
    assert!(out.contains("source disk") && out.contains("every 5m"), "{out}");
    assert!(t.err(&["source", "add", "disk", "--", &disk]).contains("exists"));
    assert!(t.err(&["source", "add", "x", "--every", "2s", "--", &disk]).contains("under --min-every"));
    assert!(t.err(&["source", "add", "nocmd"]).contains("no command"));
    let ls = t.json(&["source", "ls", "--json"]);
    let d = ls["sources"].as_array().unwrap().iter().find(|s| s["name"] == "disk").unwrap().clone();
    assert_eq!((d["builtin"].clone(), d["every"].clone(), d["about"].clone()), (json!(false), json!(300.0), json!("MOUNT: how full a mount is")));
    assert!(t.ok(&["source", "ls"]).contains("MOUNT: how full a mount is"));
    let run = t.ok(&["source", "run", "disk", "/"]);
    assert!(run.starts_with("live: the state now"), "{run}");
    assert!(run.contains("state    ok") && run.contains("text     disk /") && run.contains("result   42%") && run.contains("owner    ada"), "{run}");
    // a parameter of the wrong shape is refused before anything runs
    assert!(t.err(&["source", "run", "disk", "-rf"]).contains("starts with -"));
    let (code, _, err) = t.run(&["source", "run", "nope"]);
    assert_eq!(code, 3, "{err}");
    t.ok(&["source", "rm", "disk"]);
    assert_eq!(t.run(&["source", "rm", "disk"]).0, 3);
}

/// `source ls` and `watch ls` print every field whole when stdout is not a terminal (here, a
/// pipe): a model reads them from one, and a cut `…` lost the parameters (read 2026-12-19).
#[test]
fn ls_prints_every_field_whole_to_a_pipe() {
    let t = Tmp::new("ls-whole");
    new_board(&t);
    let about =
        "UNIT [user|system]: a systemd unit's state (systemctl show, read only); user units unless system is given, and this sentence runs on";
    let result = "a result that runs well past the sixty cells of the column on a terminal";
    let s = t.script("s.sh", &format!(r#"echo '{{"state":"ok","text":"t","result":"{result}"}}'"#));
    t.ok(&["source", "add", "s", "--every", "1m", "--about", about, "--", &s]);
    let ls = t.ok(&["source", "ls"]);
    assert!(ls.contains(about), "{ls}");
    t.ok(&["watch", "add", "plan", "u", "s", "margin-proof-2594465.service", "user"]);
    wait_for("the first check", 20, || checks(&t, "u") >= 1);
    let ls = t.ok(&["watch", "ls"]);
    assert!(ls.contains("s margin-proof-2594465.service user") && ls.contains(result) && !ls.contains('…'), "{ls}");
}

/// A source that hangs is stopped at its timeout, with its whole process group: broken, and
/// nothing of it left running.
#[test]
fn a_run_past_its_timeout_is_broken_and_leaves_no_process() {
    let t = Tmp::new("timeout");
    let pidf = t.path("child.pid");
    let slow = t.script("slow.sh", &format!("sleep 30 & echo $! > {}; wait", pidf.display()));
    t.ok(&["source", "add", "slow", "--", &slow]);
    let start = Instant::now();
    let (code, _, err) = t.run(&["source", "run", "slow", "--timeout", "1s"]);
    assert_eq!(code, 1);
    assert!(err.contains("broken: timed out after 1s"), "{err}");
    assert!(start.elapsed() < Duration::from_secs(10));
    let child: u32 = std::fs::read_to_string(&pidf).unwrap().trim().parse().unwrap();
    wait_for("the source's own child to go", 5, || !alive(child));
}

// ------------------------------------------------------------------ watches, without the daemon's checks

const BOARD: &str = r#"{"title":"Plan","blocks":[
  {"type":"section","id":"now","title":"Now","children":[{"type":"text","id":"intro","text":"hi"}]},
  {"type":"table","id":"runs","columns":[{"key":"state","kind":"state"},{"key":"text"},{"key":"result"},{"key":"since","kind":"age"}]}]}"#;

fn new_board(t: &Tmp) {
    let (code, _, err) = {
        let mut c = Command::new(BIN);
        c.args(["new", "plan"])
            .current_dir(t.work())
            .env("MARGIN_HOME", t.home())
            .env("MARGIN_PROJECT", "p")
            .env("HOME", &t.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut ch = c.spawn().unwrap();
        common::feed(&mut ch, BOARD);
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    assert_eq!(code, 0, "{err}");
}

fn show(t: &Tmp, id: &str) -> Value {
    t.json(&["show", "plan", id, "--json"])["block"].clone()
}

/// `watch add` refuses, with nothing written, a board that is not there, an unknown source, a
/// bad parameter and an id another claim covers; `run-1` and `run-12` live side by side; the row
/// is the watch's until `watch rm`, which takes it away, or leaves it ordinary with --keep-row.
#[test]
fn a_watch_is_added_refused_owned_and_removed() {
    let t = Tmp::new("add");
    new_board(&t);
    // a check that takes longer than this test: the rows stay as `add` wrote them
    let s = t.script("s.sh", r#"sleep 30; echo '{"state":"ok","text":"t","result":"r"}'"#);
    t.ok(&["source", "add", "s", "--every", "1m", "--", &s]);
    let before = t.ok(&["show", "plan", "--json"]);
    for (argv, why, code) in [
        (vec!["watch", "add", "nope", "x", "s"], "no board \"nope\"", 3),
        (vec!["watch", "add", "plan", "x", "nosuch"], "no source \"nosuch\"", 3),
        (vec!["watch", "add", "plan", "x", "s", "-rf"], "starts with -", 1),
        (vec!["watch", "add", "plan", "x", "s", "--in", "gone"], "no block \"gone\"", 1),
        (vec!["watch", "add", "plan", "intro", "s"], "already has a block \"intro\"", 1),
        (vec!["watch", "add", "plan", "x", "s", "--until", "green"], "--until \"green\"", 1),
    ] {
        let (c, _, err) = t.run(&argv);
        assert_eq!(c, code, "{argv:?}: {err}");
        assert!(err.contains(why), "{argv:?}: {err}");
    }
    assert_eq!(t.ok(&["show", "plan", "--json"]), before, "nothing was written");
    assert!(!t.home().join("p/watches.json").exists());
    t.ok(&["watch", "add", "plan", "run-1", "s", "a", "--in", "runs", "--for", "never"]);
    t.ok(&["watch", "add", "plan", "run-12", "s", "b", "--in", "runs"]);
    assert!(t.err(&["watch", "add", "plan", "run", "s"]).contains("collides with watch run-1"));
    t.ok(&["owner", "add", "o", "--board", "plan", "--owns", "own"]);
    assert!(t.err(&["watch", "add", "plan", "own-1", "s"]).contains("collides with owner o"));
    let out = t.ok(&["watch", "add", "plan", "ci", "s", "x", "--in", "now"]);
    assert!(out.contains("watch ci on plan: s x every 1m for 1d"), "the source's interval: {out}");
    let (_, _, err) = t.run(&["watch", "add", "plan", "cd", "s", "--every", "1s"]);
    assert!(err.contains("raised to 5s"), "{err}");
    let tr = show(&t, "run-1");
    assert_eq!((tr["type"].clone(), tr["cells"]["state"].clone(), tr["cells"]["text"].clone()), (json!("tr"), json!("spin"), json!("s a")));
    let row = show(&t, "ci");
    assert_eq!((row["type"].clone(), row["glyph"].clone(), row["aside"].clone()), (json!("row"), json!("spin"), json!("checking…")));
    let e = t.err(&["set", "plan", "ci", "text", "mine"]);
    assert!(e.contains("belongs to watch `ci`") && e.contains("margin watch rm plan ci"), "{e}");
    let ls = t.json(&["watch", "ls", "--json"]);
    let ids: Vec<&str> = ls["watches"].as_array().unwrap().iter().map(|w| w["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["run-1", "run-12", "ci", "cd"]);
    assert_eq!(ls["watches"][0]["for"], Value::Null, "--for never");
    assert_eq!(ls["watches"][1]["for"], json!(86400.0), "a day by default");
    assert!(t.ok(&["watch", "ls", "plan"]).contains("plan/run-12"));
    t.ok(&["watch", "pause", "plan", "cd"]);
    assert_eq!(t.json(&["watch", "ls", "--json"])["watches"][3]["state"], "paused");
    t.ok(&["watch", "resume", "plan", "cd"]);
    assert_eq!(t.json(&["watch", "ls", "--json"])["watches"][3]["state"], "live");
    // rm: the row goes; --keep-row: an ordinary row that set may change
    t.ok(&["watch", "rm", "plan", "run-12"]);
    assert_eq!(t.run(&["show", "plan", "run-12"]).0, 3);
    t.ok(&["watch", "rm", "plan", "ci", "--keep-row"]);
    t.ok(&["set", "plan", "ci", "text", "mine"]);
    assert_eq!(show(&t, "ci")["text"], "mine");
    assert_eq!(t.run(&["watch", "rm", "plan", "ci"]).0, 3, "no watch: exit 3");
    assert!(t.err(&["watch", "add", "plan", "y", "s", "--", "rm", "-rf", "/"]).contains("never a command"));
}

// ------------------------------------------------------------------ the scheduler, end to end

/// The events a watch appended, as (kind, value).
fn watch_events(t: &Tmp, id: &str) -> Vec<(String, Value)> {
    t.ok(&["events", "--json", "--all", "--name", "watch.*"])
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|e| e["by"] == format!("watch:{id}"))
        .map(|e| (e["kind"].as_str().unwrap().to_string(), e["value"].clone()))
        .collect()
}

/// A watch's entry in `watch ls --json`, if it is registered.
fn listed(t: &Tmp, id: &str) -> Option<Value> {
    t.json(&["watch", "ls", "--json"])["watches"].as_array().unwrap().iter().find(|w| w["id"] == id).cloned()
}

fn checks(t: &Tmp, id: &str) -> u64 {
    listed(t, id).map(|w| w["checks"].as_u64().unwrap_or(0)).unwrap_or(0)
}

/// A source whose state and result come from a file the test writes: `printf` of the file's
/// first line, and its exit status from the second (0 when there is none).
fn file_source(t: &Tmp, name: &str) -> PathBuf {
    let f = t.path(&format!("{name}.state"));
    std::fs::write(&f, r#"{"state":"running","text":"job","result":"started"}"#).unwrap();
    let s = t.script(&format!("{name}.sh"), &format!(r#"f={}; head -n1 "$f"; exit "$(sed -n 2p "$f" | grep . || echo 0)""#, f.display()));
    t.ok(&["source", "add", name, "--every", "0.2s", "--min-every", "0.1s", "--", &s]);
    f
}

/// The row changes on its own, each write newer than the last; a run that says the same thing
/// moves only `as_of`: no event, and the block is the same but for it. One change of state is
/// one `watch.changed`, with from and to. The daemon stays up for the watch alone.
#[test]
fn a_row_keeps_itself_current() {
    let t = Tmp::new("current");
    new_board(&t);
    let n = t.path("n");
    let s = t.script(
        "count.sh",
        &format!(r#"n=$(( $(cat {0} 2>/dev/null || echo 0) + 1 )); echo $n > {0}; if [ $n -le 2 ]; then echo "{{\"state\":\"running\",\"result\":\"run $n\"}}"; else echo '{{"state":"ok","result":"steady"}}'; fi"#, n.display()),
    );
    t.ok(&["source", "add", "count", "--every", "0.3s", "--min-every", "0.1s", "--", &s]);
    t.ok(&["watch", "add", "plan", "c", "count", "--in", "now"]);
    let mut seen: Vec<(String, String)> = Vec::new();
    wait_for("the row to change twice by itself", 20, || {
        let b = show(&t, "c");
        let k = (b["aside"].as_str().unwrap_or("").to_string(), b["as_of"].as_str().unwrap_or("").to_string());
        if seen.last() != Some(&k) {
            seen.push(k);
        }
        seen.iter().filter(|(a, _)| a == "run 1" || a == "run 2" || a == "steady").count() >= 3
    });
    for w in seen.windows(2) {
        // as_of counts seconds: two writes within one share it
        assert!(w[1].1 >= w[0].1, "no write carries an older as_of: {seen:?}");
    }
    let steady = |b: Value| {
        let mut b = b;
        b.as_object_mut().unwrap().remove("as_of");
        b
    };
    let first = show(&t, "c");
    let events = watch_events(&t, "c");
    let at = checks(&t, "c");
    // as_of counts seconds: wait for two more checks and a newer stamp
    wait_for("two more checks, a second later", 20, || checks(&t, "c") >= at + 2 && show(&t, "c")["as_of"].as_str() > first["as_of"].as_str());
    let later = show(&t, "c");
    assert_eq!(steady(later), steady(first.clone()), "the same answer changes nothing but as_of");
    assert_eq!(watch_events(&t, "c"), events, "and appends no event");
    let changed: Vec<&Value> = events.iter().filter(|(k, _)| k == "watch.changed").map(|(_, v)| v).collect();
    assert_eq!(changed.len(), 1, "{events:?}");
    assert_eq!((changed[0]["from"].clone(), changed[0]["to"].clone(), changed[0]["source"].clone()), (json!("running"), json!("ok"), json!("count")));
    assert!(t.json(&["daemon", "status", "--json"])["running"] == json!(true), "the daemon stays up for a live watch, with no handler");
    assert!(first["stale_after"].as_str().is_some());
}

/// Exit 10: the last state is written with no stale_after (and expires_after with --keep), the
/// watch leaves the registry, the row is ordinary content, one `watch.done`, a toast; and the
/// daemon, with nothing left to do, leaves.
#[test]
fn a_finished_watch_hands_its_row_to_the_board() {
    let t = Tmp::new("done");
    new_board(&t);
    let f = file_source(&t, "job");
    t.ok(&["watch", "add", "plan", "j", "job", "--keep", "1h"]);
    wait_for("the first check", 20, || show(&t, "j")["aside"] == "started");
    std::fs::write(&f, "{\"state\":\"ok\",\"text\":\"job\",\"result\":\"passed\"}\n10\n").unwrap();
    wait_for("the watch to finish", 20, || listed(&t, "j").is_none());
    let b = show(&t, "j");
    assert_eq!(
        (b["glyph"].clone(), b["aside"].clone(), b.get("stale_after").cloned(), b["expires_after"].clone()),
        (json!("done"), json!("passed"), None, json!("1h"))
    );
    assert!(!t.home().join("p/plan/owned/watch.j.json").exists());
    t.ok(&["set", "plan", "j", "text", "mine"]);
    let ev = watch_events(&t, "j");
    assert_eq!(ev.iter().filter(|(k, _)| k == "watch.done").count(), 1, "{ev:?}");
    assert_eq!(ev.iter().find(|(k, _)| k == "watch.done").unwrap().1["to"], "ok");
    let toasts = std::fs::read_to_string(t.home().join("p/toasts/plan.json")).unwrap_or_default();
    assert!(toasts.contains("\"at\": \"j\""), "a toast on the row: {toasts}");
    wait_for("the daemon to leave with its last watch", 20, || t.json(&["daemon", "status", "--json"])["running"] == json!(false));
}

/// `--until settled` finishes on the first ok; `--for` runs out: expired, with `watch.expired`.
#[test]
fn until_and_for_end_a_watch() {
    let t = Tmp::new("until");
    new_board(&t);
    let f = file_source(&t, "job");
    t.ok(&["watch", "add", "plan", "u", "job", "--until", "settled"]);
    t.ok(&["watch", "add", "plan", "e", "job", "--for", "1s"]);
    wait_for("u to see running", 20, || show(&t, "u")["aside"] == "started");
    std::fs::write(&f, r#"{"state":"ok","text":"job","result":"green"}"#).unwrap();
    wait_for("u to finish on ok", 20, || listed(&t, "u").is_none());
    assert_eq!(show(&t, "u")["aside"], "green");
    wait_for("e to expire", 20, || listed(&t, "e").map(|w| w["state"] == "expired").unwrap_or(false));
    assert_eq!(watch_events(&t, "e").iter().filter(|(k, _)| k == "watch.expired").count(), 1);
    // expired: no more checks, and the row stays (it greys by itself)
    assert!(show(&t, "e")["stale_after"].is_string());
}

/// The CPU time a process used so far, in clock ticks (utime + stime, all its threads).
fn cpu_ticks(pid: u64) -> u64 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let v: Vec<u64> = stat.rsplit_once(')').unwrap().1.split_whitespace().skip(11).take(2).map(|x| x.parse().unwrap()).collect();
    v[0] + v[1]
}

/// A lifetime that runs out while watches.json won't read cannot be written as `expired`: the
/// scheduler tries again a second later or when the file changes, and does not spin (it did:
/// a full core until the file read again, ran 2026-12-19). Once the file reads, it expires.
#[test]
fn an_expiry_that_cannot_be_written_does_not_spin() {
    let t = Tmp::new("expire-spin");
    new_board(&t);
    let s = t.script("s.sh", r#"echo '{"state":"running","text":"t","result":"r"}'"#);
    t.ok(&["source", "add", "s", "--every", "1m", "--", &s]);
    t.ok(&["watch", "add", "plan", "e", "s", "--for", "2s"]);
    let added = Instant::now();
    wait_for("the first check", 20, || checks(&t, "e") >= 1);
    let pid = t.json(&["daemon", "status", "--json"])["pid"].as_u64().unwrap();
    let reg = t.home().join("p/watches.json");
    let good = std::fs::read_to_string(&reg).unwrap();
    std::fs::write(&reg, "{").unwrap();
    wait_for("the lifetime to run out", 20, || added.elapsed() > Duration::from_millis(2500));
    let (c0, w0) = (cpu_ticks(pid), Instant::now());
    wait_for("a second and a half", 20, || w0.elapsed() > Duration::from_millis(1500));
    let used = cpu_ticks(pid) - c0;
    // 100 ticks a second: a spinning thread uses about 150 here, a waiting one a few
    assert!(used < 50, "the daemon used {used} ticks in 1.5 s while the expiry could not be written");
    std::fs::write(&reg, good).unwrap();
    wait_for("e to expire once the file reads", 20, || listed(&t, "e").map(|w| w["state"] == "expired").unwrap_or(false));
    assert_eq!(watch_events(&t, "e").iter().filter(|(k, _)| k == "watch.expired").count(), 1);
}

/// Five broken runs in a row: failed, the row says why, one `watch.failed`; resume polls again.
/// A source that cannot tell (exit 11) any number of times is still live, with no failure.
#[test]
fn a_broken_source_gives_up_and_a_later_one_does_not() {
    let t = Tmp::new("broken");
    new_board(&t);
    let f = file_source(&t, "job");
    std::fs::write(&f, "\n3\n").unwrap();
    let later = t.script("later.sh", "echo offline >&2; exit 11");
    t.ok(&["source", "add", "later", "--every", "0.2s", "--min-every", "0.1s", "--", &later]);
    t.ok(&["watch", "add", "plan", "b", "job", "--every", "0.1s"]);
    t.ok(&["watch", "add", "plan", "l", "later", "--every", "0.1s"]);
    wait_for("b to give up", 40, || listed(&t, "b").map(|w| w["state"] == "failed").unwrap_or(false));
    let b = show(&t, "b");
    assert_eq!(b["glyph"], "fail");
    assert!(b["aside"].as_str().unwrap().starts_with("watch failed: exit 3"), "{b}");
    assert_eq!(watch_events(&t, "b").iter().filter(|(k, _)| k == "watch.failed").count(), 1);
    let l = listed(&t, "l").unwrap();
    assert!(l["checks"].as_u64().unwrap() >= 3, "{l}");
    assert_eq!((l["state"].clone(), l["fails"].clone()), (json!("live"), json!(0)), "exit 11 is never a failure");
    assert!(watch_events(&t, "l").is_empty());
    // resume: checked again, and with the source fixed it is live again
    std::fs::write(&f, r#"{"state":"ok","text":"job","result":"back"}"#).unwrap();
    t.ok(&["watch", "resume", "plan", "b"]);
    wait_for("b to be checked again", 20, || show(&t, "b")["aside"] == "back");
    assert_eq!(listed(&t, "b").unwrap()["state"], "live");
    let toasts = std::fs::read_to_string(t.home().join("p/toasts/plan.json")).unwrap_or_default();
    assert!(toasts.contains("\"at\": \"b\""), "it recovered: {toasts}");
}

/// A source that has never answered says why on its row from the first failure, not "checking…"
/// until the fifth.
#[test]
fn a_first_check_that_breaks_says_why_at_once() {
    let t = Tmp::new("first-break");
    new_board(&t);
    let f = file_source(&t, "job");
    std::fs::write(&f, "\n3\n").unwrap();
    t.ok(&["watch", "add", "plan", "b", "job", "--every", "30s"]);
    wait_for("the row to say why", 20, || show(&t, "b")["aside"].as_str().unwrap_or("").starts_with("cannot check (1 of 5): exit 3"));
    assert_eq!((show(&t, "b")["glyph"].clone(), listed(&t, "b").unwrap()["state"].clone()), (json!("idle"), json!("live")));
    assert!(watch_events(&t, "b").is_empty(), "not a change of state");
}

/// A watch that answered and then broke gives up with its row's own text, target and since,
/// and `watch.failed` carries that text: not `SOURCE ARGS` (it did, read 2026-12-19).
#[test]
fn a_watch_that_gives_up_keeps_its_rows_text() {
    let t = Tmp::new("give-up-text");
    new_board(&t);
    let f = file_source(&t, "job");
    std::fs::write(
        &f,
        r#"{"state":"running","text":"Dependabot PR Triage Scheduler","result":"started","target":"https://x/run/7","since":"2026-12-19T07:00:00Z"}"#,
    )
    .unwrap();
    t.ok(&["watch", "add", "plan", "d", "job", "a1", "--every", "0.1s"]);
    wait_for("the first answer", 20, || show(&t, "d")["aside"] == "started");
    std::fs::write(&f, "\n3\n").unwrap();
    wait_for("d to give up", 40, || listed(&t, "d").map(|w| w["state"] == "failed").unwrap_or(false));
    let b = show(&t, "d");
    assert_eq!(
        (b["glyph"].clone(), b["text"].clone(), b["target"].clone(), b["since"].clone()),
        (json!("fail"), json!("Dependabot PR Triage Scheduler"), json!("https://x/run/7"), json!("2026-12-19T07:00:00Z")),
        "{b}"
    );
    let ev = watch_events(&t, "d");
    let failed = &ev.iter().find(|(k, _)| k == "watch.failed").unwrap().1;
    assert_eq!(
        (failed["text"].clone(), failed["from"].clone(), failed["to"].clone()),
        (json!("Dependabot PR Triage Scheduler"), json!("running"), json!("fail"))
    );
}

/// A change of state appends exactly one `watch.changed`, and a toast when it turns fail;
/// `--quiet` keeps the event and drops the toast.
#[test]
fn a_change_of_state_is_one_event_and_a_toast_unless_quiet() {
    let t = Tmp::new("change");
    new_board(&t);
    let f = file_source(&t, "job");
    t.ok(&["watch", "add", "plan", "loud", "job"]);
    t.ok(&["watch", "add", "plan", "hush", "job", "--quiet"]);
    wait_for("both to see running", 20, || show(&t, "loud")["aside"] == "started" && show(&t, "hush")["aside"] == "started");
    std::fs::write(&f, r#"{"state":"fail","text":"job","result":"red"}"#).unwrap();
    wait_for("both to see the failure", 20, || show(&t, "loud")["glyph"] == "fail" && show(&t, "hush")["glyph"] == "fail");
    let at = checks(&t, "loud");
    wait_for("more checks of the same", 20, || checks(&t, "loud") >= at + 2);
    for id in ["loud", "hush"] {
        let ch: Vec<Value> = watch_events(&t, id).into_iter().filter(|(k, _)| k == "watch.changed").map(|(_, v)| v).collect();
        assert_eq!(ch.len(), 1, "{id}: {ch:?}");
        assert_eq!((ch[0]["from"].clone(), ch[0]["to"].clone(), ch[0]["result"].clone()), (json!("running"), json!("fail"), json!("red")));
    }
    let toasts = std::fs::read_to_string(t.home().join("p/toasts/plan.json")).unwrap_or_default();
    assert!(toasts.contains("\"at\": \"loud\"") && !toasts.contains("\"at\": \"hush\""), "{toasts}");
}

/// The caps: six due watches of one source never run more than 2 at once; nine of three sources
/// never more than 4.
#[test]
fn checks_run_at_most_two_per_source_and_four_at_once() {
    let t = Tmp::new("caps");
    new_board(&t);
    let log = t.path("spans");
    let s = t.script(
        "slow.sh",
        &format!(
            r#"echo "+ $MARGIN_SOURCE $(date +%s.%N)" >> {0}; sleep 0.4; echo "- $MARGIN_SOURCE $(date +%s.%N)" >> {0}; echo ok"#,
            log.display()
        ),
    );
    for src in ["a", "b", "c"] {
        t.ok(&["source", "add", src, "--every", "0.2s", "--min-every", "0.1s", "--", &s]);
    }
    for i in 0..6 {
        t.ok(&["watch", "add", "plan", &format!("a{i}"), "a"]);
    }
    for src in ["b", "c"] {
        for i in 0..3 {
            t.ok(&["watch", "add", "plan", &format!("{src}{i}"), src]);
        }
    }
    wait_for("each watch to be checked twice", 60, || {
        let ls = t.json(&["watch", "ls", "--json"]);
        ls["watches"].as_array().unwrap().iter().all(|w| w["checks"].as_u64().unwrap_or(0) >= 2)
    });
    let (mut all, mut per, mut most, mut most_per) = (0i32, std::collections::HashMap::<String, i32>::new(), 0, 0);
    let text = std::fs::read_to_string(&log).unwrap();
    let mut marks: Vec<(f64, i32, String)> = text
        .lines()
        .map(|l| {
            let v: Vec<&str> = l.split_whitespace().collect();
            (v[2].parse().unwrap(), if v[0] == "+" { 1 } else { -1 }, v[1].to_string())
        })
        .collect();
    // an end and a start at the same instant: the end first
    marks.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    for (_, d, src) in &marks {
        all += d;
        let p = per.entry(src.clone()).or_default();
        *p += d;
        most = most.max(all);
        most_per = most_per.max(*p);
    }
    assert!(most <= 4, "{most} at once");
    assert!(most_per <= 2, "{most_per} of one source at once");
    assert!(most >= 3, "the caps, not the clock, held them back: {most}");
}

/// SIGTERM kills a running check's process group and leaves the watch live; a new daemon
/// resumes it, and its overdue watches are not all checked in the same instant. `margin emit`
/// starts the daemon for a live watch; pause stops the checks and resume starts them again.
#[test]
fn the_daemon_stops_cleanly_and_resumes() {
    let t = Tmp::new("restart");
    new_board(&t);
    let pidf = t.path("child.pid");
    let starts = t.path("starts");
    let hang = t.script(
        "hang.sh",
        &format!(
            r#"if [ "$MARGIN_WATCH" = h ]; then sleep 30 & echo $! > {0}; wait; fi; echo "$MARGIN_WATCH $(date +%s.%N)" >> {1}; echo ok"#,
            pidf.display(),
            starts.display()
        ),
    );
    t.ok(&["source", "add", "hang", "--every", "0.3s", "--min-every", "0.1s", "--timeout", "1m", "--", &hang]);
    t.ok(&["watch", "add", "plan", "h", "hang"]);
    wait_for("the hanging check to start", 20, || std::fs::read_to_string(&pidf).map(|s| s.trim().parse::<u32>().is_ok()).unwrap_or(false));
    let child: u32 = std::fs::read_to_string(&pidf).unwrap().trim().parse().unwrap();
    let pid = t.json(&["daemon", "status", "--json"])["pid"].as_u64().unwrap();
    let _ = Command::new("kill").arg(pid.to_string()).status();
    wait_for("the daemon to stop", 20, || t.json(&["daemon", "status", "--json"])["running"] == json!(false));
    wait_for("the check's own child to go", 10, || !alive(child));
    assert_eq!(listed(&t, "h").unwrap()["state"], "live", "a stopped check is no failure");
    assert_eq!(listed(&t, "h").unwrap()["fails"], json!(0));
    t.ok(&["watch", "rm", "plan", "h"]);
    // four watches checked once each, then the daemon is gone long enough that all are overdue
    for id in ["w1", "w2", "w3", "w4"] {
        t.ok(&["watch", "add", "plan", id, "hang"]);
    }
    wait_for("each watch checked", 20, || ["w1", "w2", "w3", "w4"].iter().all(|id| checks(&t, id) >= 1));
    let pid = t.json(&["daemon", "status", "--json"])["pid"].as_u64().unwrap();
    let _ = Command::new("kill").arg(pid.to_string()).status();
    wait_for("the daemon to stop", 20, || t.json(&["daemon", "status", "--json"])["running"] == json!(false));
    // the watches fall overdue while nothing runs them: a second is three intervals
    let down = Instant::now();
    wait_for("every watch to be overdue", 20, || down.elapsed() > Duration::from_secs(1));
    std::fs::write(&starts, "").unwrap();
    t.ok(&["emit", "anything"]);
    wait_for("the daemon to come back for the live watches", 20, || t.json(&["daemon", "status", "--json"])["running"] == json!(true));
    wait_for("each watch checked after the restart", 20, || {
        let s = std::fs::read_to_string(&starts).unwrap_or_default();
        ["w1", "w2", "w3", "w4"].iter().all(|id| s.lines().any(|l| l.starts_with(&format!("{id} "))))
    });
    let s = std::fs::read_to_string(&starts).unwrap();
    let firsts: Vec<f64> = ["w1", "w2", "w3", "w4"]
        .iter()
        .map(|id| s.lines().find(|l| l.starts_with(&format!("{id} "))).unwrap().split_whitespace().nth(1).unwrap().parse().unwrap())
        .collect();
    let spread = firsts.iter().cloned().fold(f64::MIN, f64::max) - firsts.iter().cloned().fold(f64::MAX, f64::min);
    assert!(spread > 0.03, "not all in the same instant: {firsts:?}");
    // pause: w1's count stands while w2 goes on (w2 is the clock); resume: it moves again
    t.ok(&["watch", "pause", "plan", "w1"]);
    let (p1, p2) = (checks(&t, "w1"), checks(&t, "w2"));
    wait_for("w2 to be checked three more times", 20, || checks(&t, "w2") >= p2 + 3);
    assert!(checks(&t, "w1") <= p1 + 1, "paused: at most the check in flight");
    let p1 = checks(&t, "w1");
    t.ok(&["watch", "resume", "plan", "w1"]);
    wait_for("w1 to be checked again", 20, || checks(&t, "w1") > p1);
}

/// A source may write the store while the daemon waits on its check: the daemon holds no store
/// lock across a check (it commits the row under the lock afterwards), so a source that writes
/// a set of rows as their registered owner (`apply --as OWNER --replace`) and then reports one
/// summary row works, and the watch's own row is not the owner's. This is how the examples keep
/// a set that changes (a review queue): one watched row, and the rows it writes.
#[test]
fn a_source_writes_a_set_of_rows_as_their_owner() {
    let t = Tmp::new("set-owner");
    new_board(&t);
    t.ok(&["owner", "add", "q", "--board", "plan", "--owns", "q"]);
    let set = t.path("set.json");
    std::fs::write(&set, r#"[{"type":"tr","id":"q-1","parent":"runs","cells":{"text":"one"},"as_of":"now","stale_after":"1m"},{"type":"tr","id":"q-2","parent":"runs","cells":{"text":"two"},"as_of":"now","stale_after":"1m"}]"#).unwrap();
    let s = t.script(
        "set.sh",
        &format!(
            r#"set -e; "$MARGIN_BIN" apply "$MARGIN_BOARD" --as q --replace < {0} >/dev/null; n=$(grep -o '"id":"q-' {0} | wc -l); echo "{{\"state\":\"ok\",\"text\":\"the set\",\"result\":\"$n rows\"}}""#,
            set.display()
        ),
    );
    t.ok(&["source", "add", "set", "--every", "0.3s", "--min-every", "0.1s", "--", &s]);
    t.ok(&["watch", "add", "plan", "sync", "set", "--in", "now", "--for", "never"]);
    wait_for("the summary row to say two rows", 20, || show(&t, "sync")["aside"] == "2 rows");
    let doc = t.json(&["show", "plan", "--json"])["doc"].clone();
    let runs = doc["blocks"].as_array().unwrap().iter().find(|b| b["id"] == "runs").unwrap().clone();
    let ids: Vec<&str> = runs["children"].as_array().unwrap().iter().map(|b| b["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["q-1", "q-2"]);
    assert!(runs["children"][0]["as_of"].as_str().map(|s| s.ends_with('Z')).unwrap_or(false), "as_of now is stamped: {runs}");
    // the set changes: the next check removes what left and the summary follows
    std::fs::write(&set, r#"[{"type":"tr","id":"q-2","parent":"runs","cells":{"text":"two"},"as_of":"now","stale_after":"1m"}]"#).unwrap();
    wait_for("q-1 to leave", 20, || t.run(&["show", "plan", "q-1"]).0 == 3 && show(&t, "sync")["aside"] == "1 rows");
    // the rows are the owner's, the summary row the watch's
    assert!(t.err(&["set", "plan", "q-2", "cells", "{}"]).contains("owner"));
    assert!(t.err(&["set", "plan", "sync", "text", "x"]).contains("belongs to watch `sync`"));
    assert_eq!(listed(&t, "sync").unwrap()["fails"], json!(0));
}

// ------------------------------------------------------------------ assumptions with a check

/// What `margin claude hook KIND` prints for session `s1`.
fn hook(t: &Tmp, kind: &str) -> String {
    let mut ch = Command::new(BIN)
        .args(["claude", "hook", kind])
        .current_dir(t.work())
        .env("HOME", &t.root)
        .env("MARGIN_HOME", t.home())
        .env("MARGIN_PROJECT", "p")
        .env("MARGIN_HOST", "plain")
        .env("XDG_RUNTIME_DIR", t.path("run"))
        .env("XDG_CONFIG_HOME", t.root.join("config"))
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("ZELLIJ")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    common::feed(&mut ch, &json!({"cwd": t.work(), "session_id": "s1", "tool_name": "Read", "tool_input": {}}).to_string());
    String::from_utf8_lossy(&ch.wait_with_output().unwrap().stdout).into_owned()
}

/// An assumption with a check says whether it holds, flags the steps resting on it when it
/// breaks, and says so once to the session that keeps the board, at its next tool call: no
/// toast, no decision of the person's, nothing that wakes anyone. It mends the same way.
#[test]
fn an_assumption_tests_itself() {
    let t = Tmp::new("check");
    new_board(&t);
    let f = file_source(&t, "db");
    let set = |s: &str, r: &str| std::fs::write(&f, json!({"state": s, "result": r}).to_string()).unwrap();
    set("ok", "listening");
    t.ok(&["claude", "link", "plan", "--session", "s1"]);
    hook(&t, "prompt");
    t.ok(&["add", "plan", "-", "claim", "A1", "The database is up", "check=db"]);
    t.ok(&["add", "plan", "-", "todo", "s1", "Migrate", "rests_on=A1"]);
    let shows = |w: &str| t.ok(&["show", "plan"]).contains(w);
    wait_for("the check to hold", 20, || shows("claim A1 [holds] The database is up"));
    assert!(!hook(&t, "post-tool").contains("A1"), "holding is no news");
    set("idle", "closed on db.internal:5432");
    wait_for("the check to break", 30, || shows("claim A1 [BROKEN: closed on db.internal:5432]"));
    assert!(shows("todo s1 [todo] [rests on A1 BROKEN]"));
    assert_eq!(t.ok(&["events", "--name", "broke"]).lines().count(), 1);
    assert_eq!(t.ok(&["events", "--json"]), "", "nobody decided anything");
    assert!(!t.home().join("p/toasts/plan.json").exists(), "no toast");
    let said = hook(&t, "post-tool");
    assert!(said.contains("assumption plan.A1 “The database is up” is broken: closed on db.internal:5432; resting on it: s1"), "{said}");
    // narrow, what was found wraps: its last word is the one that matters
    assert!(t.ok(&["render", "plan", "--width", "42"]).contains("db.internal:5432"));
    assert!(!hook(&t, "post-tool").contains("A1") && !hook(&t, "prompt").contains("is broken"), "said once");
    set("ok", "listening");
    wait_for("the check to hold again", 20, || shows("claim A1 [holds]"));
    assert!(hook(&t, "prompt").contains("assumption plan.A1 “The database is up” holds again"));
    // another check is another question; and with the claim gone nothing runs
    t.ok(&["set", "plan", "A1", "check="]);
    assert!(shows("claim A1  The database is up"));
    let reg = std::fs::read_to_string(t.home().join("p/checks.json")).unwrap();
    assert!(!reg.contains("A1"), "{reg}");
    wait_for("the daemon to leave with its last check", 20, || t.ok(&["daemon", "status"]).contains("not running"));
}

/// A check names a source: a command, a source nobody registered and a bad parameter are
/// refused before the write lands. A relative path counts from where it was written.
#[test]
fn a_check_is_refused_or_resolved_as_it_is_written() {
    let t = Tmp::new("check-refused");
    new_board(&t);
    for (check, why) in [
        ("sh -c true", "names a source, never a command"),
        ("has f.txt", "2 parameters"),
        ("has f.txt \"open", "a \" is not closed"),
        ("port nope", "[HOST:]PORT"),
    ] {
        let e = t.err(&["add", "plan", "-", "claim", "A1", "x", &format!("check={check}")]);
        assert!(e.contains(why) && e.contains("A1: check"), "{check}: {e}");
    }
    assert!(t.err(&["show", "plan", "A1"]).contains("no component"));
    std::fs::write(t.work().join("c.yaml"), "a: 1\nidempotent: true\n").unwrap();
    t.ok(&["add", "plan", "-", "claim", "A1", "safe to retry", "check=has c.yaml 'idempotent: true'"]);
    wait_for("it to hold", 20, || t.ok(&["show", "plan"]).contains("A1 [holds]"));
    // one that is false from the start is found out in seconds
    t.ok(&["add", "plan", "-", "claim", "A2", "nothing dedups", "check=lacks c.yaml idempotent"]);
    wait_for("it to break", 30, || t.ok(&["show", "plan"]).contains("A2 [BROKEN: “idempotent” at c.yaml:2]"));
    let md = t.ok(&["show", "plan", "--md"]);
    assert!(md.contains("nothing dedups _(assumed; broken)_"), "{md}");
}
