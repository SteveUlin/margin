//! Watched rows from the outside: `margin source …` and `margin watch …` against the real binary
//! on a private store, and the daemon's scheduler end to end (real short intervals: the floor is
//! lowered for these tests only, through `MARGIN_WATCH_MIN_EVERY`). Every wait polls for its
//! condition with a deadline; none sleeps a fixed time and then asserts.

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
        use std::io::Write;
        ch.stdin.take().unwrap().write_all(BOARD.as_bytes()).unwrap();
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
    let s = t.script("s.sh", r#"echo '{"state":"ok","text":"t","result":"r"}'"#);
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
