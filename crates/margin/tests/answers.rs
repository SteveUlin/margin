//! An answer given in a pane reaches Claude, end to end, with the commands `margin claude init`
//! writes, run the way Claude Code runs them: `sh -c` under one long-lived process per session
//! (here a shell called `claude`), JSON on stdin, `CLAUDE_PROJECT_DIR` in the environment, the
//! `asyncRewake` hooks left running in the background, and their exit code 2 taken as a wake.
//!
//! Each test is a way the answer used to get lost in a real session (ran, 2026-12-21, Claude Code
//! 2.1.353): a turn stopped with Esc, a board Claude only asked on, a script's board, `/clear`,
//! `--continue`, Claude working in another repository, one of two questions answered.

use serde_json::{json, Value};
use std::cell::RefCell;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_margin");

/// A machine of its own: home, store, runtime directory, and the settings init wrote there.
struct Machine {
    dir: PathBuf,
    settings: Value,
}

impl Machine {
    fn new(name: &str) -> Machine {
        let dir = std::env::temp_dir().join(format!("margin-answers-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["home/.claude", "run", "proj/.git", "proj/other/.git"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let sh = Command::new("sh").args(["-c", "readlink -f \"$(command -v bash || command -v sh)\""]).output().unwrap();
        std::os::unix::fs::symlink(String::from_utf8_lossy(&sh.stdout).trim(), dir.join("claude")).unwrap();
        let mut m = Machine { dir, settings: json!({}) };
        m.margin(&m.proj(), &["claude", "init", "--bin", BIN], None);
        m.settings = serde_json::from_str(&std::fs::read_to_string(m.dir.join("home/.claude/settings.json")).unwrap()).unwrap();
        m
    }
    fn proj(&self) -> PathBuf {
        self.dir.join("proj")
    }
    fn env(&self, c: &mut Command) {
        for (k, _) in std::env::vars() {
            if ["CLAUDE", "MARGIN", "ZELLIJ", "XDG_"].iter().any(|p| k.starts_with(p)) && k != "MARGIN_TEST_GUARD" {
                c.env_remove(k);
            }
        }
        c.env("HOME", self.dir.join("home")).env("XDG_RUNTIME_DIR", self.dir.join("run")).env("MARGIN_HOST", "plain");
    }
    /// A margin command; `session`: as Claude's own Bash tool runs it.
    fn margin(&self, cwd: &Path, argv: &[&str], session: Option<&str>) -> String {
        let mut c = Command::new(BIN);
        self.env(&mut c);
        if let Some(s) = session {
            c.env("CLAUDE_CODE_SESSION_ID", s);
        }
        let o = c.args(argv).current_dir(cwd).stdin(Stdio::null()).output().unwrap();
        let out = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(o.status.success(), "margin {argv:?}: {out}");
        out
    }
    /// He opens the board in a terminal of 220 columns, moves the cursor down `down` cards,
    /// presses 1, and closes the pane.
    fn answer(&self, block: &str, down: usize) {
        let mut pane = Pane::open(self);
        pane.wait_for("Which db?");
        for _ in 0..down {
            pane.press("j");
        }
        pane.press("1");
        let t = Instant::now();
        while !self.margin(&self.proj(), &["events", "--json"], None).contains(&format!("\"id\":\"{block}\",\"kind\":\"pick\"")) {
            assert!(t.elapsed() < Duration::from_secs(5), "the key does not answer {block}: {}", pane.text());
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn ask(&self, session: Option<&str>) {
        self.margin(&self.proj(), &["new", "plan", "--title", "Plan"], session);
        self.margin(&self.proj(), &["ask", "plan", "Q1", "Which db?", "sqlite", "postgres"], session);
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[repr(C)]
struct Winsize {
    rows: u16,
    cols: u16,
    x: u16,
    y: u16,
}
extern "C" {
    fn openpty(master: *mut i32, slave: *mut i32, name: *mut u8, termios: *const u8, size: *const Winsize) -> i32;
}

/// `margin view plan` on a terminal of its own.
struct Pane {
    ch: Child,
    keys: File,
    screen: Arc<Mutex<Vec<u8>>>,
}

impl Pane {
    fn open(m: &Machine) -> Pane {
        let (mut a, mut b) = (0, 0);
        let size = Winsize { rows: 50, cols: 220, x: 0, y: 0 };
        assert_eq!(unsafe { openpty(&mut a, &mut b, std::ptr::null_mut(), std::ptr::null(), &size) }, 0);
        let (keys, tty) = unsafe { (File::from_raw_fd(a), File::from_raw_fd(b)) };
        let mut c = Command::new(BIN);
        m.env(&mut c);
        c.args(["view", "plan"]).current_dir(m.proj()).env("TERM", "xterm-256color");
        let ch = c.stdin(tty.try_clone().unwrap()).stdout(tty.try_clone().unwrap()).stderr(tty).spawn().unwrap();
        let screen = Arc::new(Mutex::new(vec![]));
        let (mut from, to) = (keys.try_clone().unwrap(), screen.clone());
        std::thread::spawn(move || {
            let mut b = [0; 4096];
            while let Ok(n @ 1..) = from.read(&mut b) {
                to.lock().unwrap().extend_from_slice(&b[..n]);
            }
        });
        Pane { ch, keys, screen }
    }
    fn press(&mut self, key: &str) {
        self.keys.write_all(key.as_bytes()).unwrap();
        std::thread::sleep(Duration::from_millis(150));
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.screen.lock().unwrap()).into_owned()
    }
    fn wait_for(&self, what: &str) {
        let t = Instant::now();
        while !self.text().contains(what) {
            assert!(t.elapsed() < Duration::from_secs(10), "the pane never shows {what:?}: {:?}", self.text());
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        let _ = self.ch.kill();
        let _ = self.ch.wait();
    }
}

/// One `claude` process.
struct Claude<'m> {
    m: &'m Machine,
    ch: Child,
    tell: RefCell<ChildStdin>,
    id: String,
    n: RefCell<Vec<PathBuf>>,
}

impl<'m> Claude<'m> {
    fn launch(m: &'m Machine, id: &str) -> Claude<'m> {
        let mut c = Command::new(m.dir.join("claude"));
        m.env(&mut c);
        // its hooks' shells are its children, and a kill of it does not take them along
        let mut ch = c
            .arg("-s")
            .current_dir(m.proj())
            .env("CLAUDE_PROJECT_DIR", m.proj())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let tell = RefCell::new(ch.stdin.take().unwrap());
        Claude { m, ch, tell, id: id.into(), n: RefCell::default() }
    }
    fn start(m: &'m Machine, id: &str, source: &str) -> Claude<'m> {
        let c = Claude::launch(m, id);
        c.fire("SessionStart", json!({"source": source}), &m.proj());
        c
    }
    /// Fire an event: every hook the settings have for it. Gives back what the waited-for ones
    /// said; the background ones are kept for `woken`.
    fn fire(&self, event: &str, extra: Value, cwd: &Path) -> String {
        let mut said = String::new();
        let mut v = json!({"session_id": self.id, "cwd": cwd, "hook_event_name": event});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        for (i, h) in self.m.settings["hooks"][event].as_array().unwrap().iter().flat_map(|g| g["hooks"].as_array().unwrap()).enumerate() {
            let at = self.m.dir.join(format!("{}-{event}-{i}-{}", self.id, self.n.borrow().len()));
            self.n.borrow_mut().push(at.clone());
            std::fs::write(at.with_extension("in"), v.to_string()).unwrap();
            std::fs::write(at.with_extension("sh"), h["command"].as_str().unwrap()).unwrap();
            let p = at.display();
            let run = format!("cd '{}'; sh -c \"$(cat {p}.sh)\" <{p}.in >{p}.out 2>{p}.err; echo $? >{p}.tmp; mv {p}.tmp {p}.code", cwd.display());
            std::fs::write(at.with_extension("run"), run).unwrap();
            let background = h["asyncRewake"] == true;
            // a program of its own, not a subshell, which would be a second process called `claude`
            writeln!(self.tell.borrow_mut(), "sh {p}.run{}", if background { " &" } else { "" }).unwrap();
            if background {
                continue;
            }
            let t = Instant::now();
            while !at.with_extension("code").exists() {
                assert!(t.elapsed() < Duration::from_secs(20), "{event} hook hangs: {h}");
                std::thread::sleep(Duration::from_millis(10));
            }
            said += &std::fs::read_to_string(at.with_extension("out")).unwrap();
        }
        said
    }
    /// The text of a background hook that asked for a wake (exit code 2), within `secs`.
    fn woken(&self, secs: f64) -> Option<String> {
        let t = Instant::now();
        loop {
            for at in self.n.borrow().iter() {
                if std::fs::read_to_string(at.with_extension("code")).is_ok_and(|c| c.trim() == "2") {
                    let _ = std::fs::remove_file(at.with_extension("code"));
                    return Some(std::fs::read_to_string(at.with_extension("err")).unwrap());
                }
            }
            if t.elapsed().as_secs_f64() > secs {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn prompt(&self, text: &str) -> String {
        self.fire("UserPromptSubmit", json!({"prompt": text}), &self.m.proj())
    }
    fn stop(&self) {
        self.fire("Stop", json!({}), &self.m.proj());
    }
    /// The session is woken, and the turn that starts has the decision in it as his own input.
    fn hears(&self, block: &str, secs: f64) {
        let wake = self.woken(secs).unwrap_or_else(|| panic!("{} is not woken in {secs} s", self.id));
        assert!(
            wake.contains("automatic wake-up") && !wake.contains("picked"),
            "Claude Code marks this text as not user input, so it carries no decision: {wake}"
        );
        let said = self.prompt(&format!("<task-notification>{wake}</task-notification>"));
        assert!(said.contains(&format!("picked sqlite for plan.{block}")), "the turn does not get the pick: {said:?}");
    }
}

impl Drop for Claude<'_> {
    fn drop(&mut self) {
        // its waiting hooks see it gone and leave
        let _ = self.ch.kill();
        let _ = self.ch.wait();
    }
}

#[test]
fn an_idle_session_is_woken_and_given_the_answer_once() {
    let m = Machine::new("idle");
    let c = Claude::start(&m, "s1", "startup");
    c.prompt("work");
    m.ask(Some("s1"));
    c.stop();
    m.answer("Q1", 0);
    c.hears("Q1", 12.0);
    let again = c.prompt("hello");
    assert!(!again.contains("picked"), "handed over twice: {again}");
}

#[test]
fn a_working_session_gets_it_after_the_current_step() {
    let m = Machine::new("busy");
    let c = Claude::start(&m, "s1", "startup");
    c.prompt("work");
    m.ask(Some("s1"));
    m.answer("Q1", 0);
    // his hand is still on it for a moment
    std::thread::sleep(Duration::from_secs(4));
    let said = c.fire("PostToolUse", json!({"tool_name": "Bash", "tool_input": {"command": "true"}}), &m.proj());
    assert!(said.contains("picked sqlite for plan.Q1"), "{said:?}");
}

/// Esc runs no Stop hook, so no new wait starts and the activity says "working" for ever.
#[test]
fn a_turn_stopped_with_esc_still_leaves_someone_waiting() {
    let m = Machine::new("esc");
    let c = Claude::start(&m, "s1", "startup");
    c.prompt("work");
    m.ask(Some("s1"));
    c.stop();
    c.prompt("more work");
    m.answer("Q1", 0);
    c.hears("Q1", 30.0);
}

/// A board from a script, and a session that has not been spoken to.
#[test]
fn a_new_session_is_woken_by_a_board_it_did_not_make() {
    let m = Machine::new("script");
    m.ask(None);
    let c = Claude::start(&m, "s1", "startup");
    std::thread::sleep(Duration::from_millis(300));
    m.answer("Q1", 0);
    c.hears("Q1", 12.0);
}

/// An answer older than the session waits for his first message.
#[test]
fn an_answer_from_before_the_session_comes_with_the_first_message() {
    let m = Machine::new("before");
    m.ask(None);
    m.answer("Q1", 0);
    let c = Claude::start(&m, "s1", "startup");
    let said = c.prompt("hello");
    assert!(said.contains("picked sqlite for plan.Q1"), "{said:?}");
}

/// `/clear`: same process, new session id. `--continue`: new process, same id.
#[test]
fn a_cleared_and_a_resumed_session_keep_their_board() {
    let m = Machine::new("clear");
    let mut c = Claude::start(&m, "s1", "startup");
    c.prompt("work");
    m.ask(Some("s1"));
    c.stop();
    c.fire("SessionEnd", json!({"reason": "clear"}), &m.proj());
    c.id = "s2".into();
    c.fire("SessionStart", json!({"source": "clear"}), &m.proj());
    m.answer("Q1", 0);
    c.hears("Q1", 12.0);
    c.stop();
    m.margin(&m.proj(), &["ask", "plan", "Q2", "And here?", "sqlite", "postgres"], Some("s2"));
    c.fire("SessionEnd", json!({"reason": "prompt_input_exit"}), &m.proj());
    drop(c);
    let c = Claude::start(&m, "s2", "resume");
    m.answer("Q2", 1);
    c.hears("Q2", 12.0);
}

/// Hooks are told Claude's current directory, which a `cd` moves into another repository.
#[test]
fn claude_working_in_another_repository_keeps_its_board() {
    let m = Machine::new("cd");
    let other = m.proj().join("other");
    let c = Claude::start(&m, "s1", "startup");
    c.prompt("work");
    m.ask(Some("s1"));
    c.fire("Stop", json!({}), &other);
    m.answer("Q1", 0);
    let wake = c.woken(12.0).expect("not woken");
    let said = c.fire("UserPromptSubmit", json!({"prompt": format!("<task-notification>{wake}")}), &other);
    assert!(said.contains("picked sqlite for plan.Q1"), "{said:?}");
}

/// Two questions, one answered: he may be thinking about the other, so it waits a little; not
/// a minute.
#[test]
fn one_answer_of_two_does_not_wait_for_the_other() {
    let m = Machine::new("set");
    let c = Claude::start(&m, "s1", "startup");
    c.prompt("work");
    m.ask(Some("s1"));
    m.margin(&m.proj(), &["ask", "plan", "Q2", "And here?", "sqlite", "postgres"], Some("s1"));
    c.stop();
    m.answer("Q1", 0);
    c.hears("Q1", 25.0);
}

#[test]
fn of_two_sessions_the_one_that_asked_is_woken() {
    let m = Machine::new("two");
    let a = Claude::start(&m, "s1", "startup");
    let b = Claude::start(&m, "s2", "startup");
    a.prompt("work");
    b.prompt("other work");
    m.ask(Some("s1"));
    a.stop();
    b.stop();
    m.answer("Q1", 0);
    a.hears("Q1", 12.0);
    assert_eq!(b.woken(3.0), None, "the other session is left alone");
}

/// `margin doctor` walks the same way, and names the link that is broken.
#[test]
fn doctor_tells_which_link_is_broken() {
    let m = Machine::new("doctor");
    let c = Claude::start(&m, "s1", "startup");
    c.prompt("work");
    m.ask(Some("s1"));
    c.stop();
    let t = Instant::now();
    let doctor = || m.margin(&m.proj(), &["doctor"], None);
    while !m.dir.join("run/margin/s1.rewake").exists() && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let d = doctor();
    assert!(d.contains("every link works") && d.contains("a test answer went the whole way"), "{d}");
    assert!(d.contains("session s1: keeps plan, idle for") && d.contains("an answer wakes it"), "{d}");
    // the test answer leaves nothing in the real store
    assert!(!m.margin(&m.proj(), &["events"], None).contains("test.Q1"));

    let path = m.dir.join("home/.claude/settings.json");
    let good = std::fs::read_to_string(&path).unwrap();
    let write = |f: &dyn Fn(&mut Value)| {
        let mut v: Value = serde_json::from_str(&good).unwrap();
        f(&mut v);
        std::fs::write(&path, v.to_string()).unwrap();
        doctor()
    };
    let d = write(&|v| v["hooks"] = json!({}));
    assert!(d.contains("no margin hook is installed") && d.contains("fix: run: margin claude init"), "{d}");
    let d = write(&|v| v["disableAllHooks"] = json!(true));
    assert!(d.contains("sets disableAllHooks"), "{d}");
    // an earlier margin's settings: a wait of an hour, none at the start of a session
    let d = write(&|v| {
        v["hooks"]["Stop"][1]["hooks"][0]["timeout"] = json!(3600);
    });
    assert!(d.contains("missing or outdated: Stop (rewake)"), "{d}");
    std::fs::write(&path, good.replace(BIN, "/gone/margin")).unwrap();
    assert!(doctor().contains("the hooks run /gone/margin, which is not there"), "{}", doctor());
    std::fs::write(&path, "{ not json").unwrap();
    assert!(doctor().contains("is not JSON"), "{}", doctor());
}
