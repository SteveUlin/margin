//! `margin wait` from the outside: the real binary on a private store, events appended by
//! `margin emit` from the test and by a real watch's daemon. Short timeouts; no test sleeps a
//! fixed time and then asserts: each waits for a process to exit, with a deadline.

use serde_json::Value;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_margin");

/// A scratch store (`home`) and a working directory beside it.
struct Tmp {
    root: PathBuf,
}

impl Tmp {
    fn new(name: &str) -> Tmp {
        let root = std::env::temp_dir().join(format!("margin-wait-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("work")).unwrap();
        Tmp { root }
    }
    fn home(&self) -> PathBuf {
        self.root.join("home")
    }
    fn cmd(&self, argv: &[&str]) -> Command {
        let mut c = Command::new(BIN);
        c.args(argv)
            .current_dir(self.root.join("work"))
            .env("HOME", &self.root)
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("MARGIN_HOME", self.home())
            .env("MARGIN_PROJECT", "p")
            .env("MARGIN_HOST", "plain")
            // for these tests only: a watch may ask every few tenths of a second
            .env("MARGIN_WATCH_MIN_EVERY", "0.1s")
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("ZELLIJ")
            .env_remove("ZELLIJ_SESSION_NAME")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }
    /// Run margin to the end: (exit code, stdout, stderr).
    fn run(&self, argv: &[&str]) -> (i32, String, String) {
        let out = self.cmd(argv).output().unwrap();
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    }
    fn ok(&self, argv: &[&str]) -> String {
        let (code, out, err) = self.run(argv);
        assert_eq!(code, 0, "margin {argv:?}: {out}{err}");
        out
    }
    /// `margin emit NAME --board B [--id ID]`: the event's seq.
    fn emit(&self, name: &str, board: &str, id: &str) -> u64 {
        let mut v = vec!["emit", name, "--board", board];
        if !id.is_empty() {
            v.extend(["--id", id]);
        }
        self.ok(&v).trim().parse().unwrap()
    }
    /// The log's last seq, as `margin events --seq` prints it.
    fn seq(&self) -> u64 {
        let out = self.ok(&["events", "--seq"]);
        out.trim().parse().unwrap_or_else(|_| panic!("events --seq printed {out:?}"))
    }
    /// A board with nothing on it.
    fn board(&self, name: &str) {
        self.ok(&["new", name]);
    }
    /// `margin wait ARGS` in the background.
    fn spawn(&self, argv: &[&str]) -> Child {
        let mut v = vec!["wait"];
        v.extend(argv);
        self.cmd(&v).spawn().unwrap()
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        // nothing this test started outlives it: the daemon, if one is up
        let lock = self.home().join("p/daemon.lock");
        let held = || std::fs::File::open(&lock).map(|f| f.try_lock().is_err()).unwrap_or(false);
        if let (true, Ok(pid)) = (held(), std::fs::read_to_string(self.home().join("p/daemon.pid"))) {
            let _ = Command::new("kill").arg(pid.trim()).status();
            let t = Instant::now();
            while held() && t.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Wait for a child to exit, for at most `secs`: (exit code, stdout, stderr, how long it took).
fn finish(mut ch: Child, secs: u64) -> (i32, String, String) {
    let t = Instant::now();
    loop {
        if ch.try_wait().unwrap().is_some() {
            break;
        }
        if t.elapsed() > Duration::from_secs(secs) {
            let _ = ch.kill();
            panic!("margin wait did not exit within {secs}s");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let o = ch.wait_with_output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

/// The one event `wait` printed: exactly one JSON line.
fn one_event(out: &str) -> Value {
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 1, "one line: {out:?}");
    serde_json::from_str(lines[0]).unwrap_or_else(|e| panic!("{e}: {out}"))
}

/// An event appended after `wait` started wakes it: it prints that event as `events --json`
/// prints it and exits 0. The seq taken before spawning closes the race with the emit.
#[test]
fn it_returns_on_an_event_emitted_after_it_started() {
    let t = Tmp::new("after");
    t.board("plan");
    let since = t.seq();
    let ch = t.spawn(&["x.done", "--board", "plan", "--since", &since.to_string(), "--timeout", "20s"]);
    // give it time to be asleep (it would find the event by --since either way)
    std::thread::sleep(Duration::from_millis(100));
    let seq = t.emit("x.done", "plan", "");
    let (code, out, err) = finish(ch, 20);
    assert_eq!(code, 0, "{err}");
    let e = one_event(&out);
    assert_eq!((e["seq"].as_u64(), e["kind"].as_str(), e["artifact"].as_str()), (Some(seq), Some("x.done"), Some("plan")));
    let listed = t.ok(&["events", "--json", "--all", "--since", &since.to_string()]);
    assert_eq!(out, listed, "the same line events --json prints");
}

/// With `--since`, an event that landed before `wait` started is found at once; without it, an
/// event already in the log is not taken.
#[test]
fn since_finds_an_event_already_in_the_log_and_without_it_only_new_ones_count() {
    let t = Tmp::new("since");
    t.board("plan");
    let since = t.seq();
    let seq = t.emit("x.done", "plan", "ci");
    let start = Instant::now();
    let (code, out, err) = finish(t.spawn(&["x.done", "--board", "plan", "--id", "ci", "--since", &since.to_string(), "--timeout", "30s"]), 20);
    assert_eq!(code, 0, "{err}");
    assert_eq!(one_event(&out)["seq"].as_u64(), Some(seq));
    assert!(start.elapsed() < Duration::from_secs(5), "at once, not at the timeout: {:?}", start.elapsed());
    let (code, out, _) = finish(t.spawn(&["x.done", "--board", "plan", "--timeout", "1s"]), 20);
    assert_eq!((code, out.as_str()), (124, ""), "without --since the event before it started is not taken");
}

/// `--since` takes what `events --since` takes: a length back or a time finds an event that
/// recent already in the log, and one from before then is passed over.
#[test]
fn since_a_length_or_a_time_finds_an_event_that_recent() {
    let t = Tmp::new("since-at");
    t.board("plan");
    let seq = t.emit("x.done", "plan", "ci");
    let (code, out, err) = finish(t.spawn(&["x.done", "--board", "plan", "--since", "1h", "--timeout", "20s"]), 20);
    assert_eq!((code, one_event(&out)["seq"].as_u64()), (0, Some(seq)), "{err}");
    let (code, out, err) = finish(t.spawn(&["x.done", "--since", "2026-01-01T00:00:00Z", "--timeout", "20s"]), 20);
    assert_eq!((code, one_event(&out)["seq"].as_u64()), (0, Some(seq)), "{err}");
    let (code, out, err) = finish(t.spawn(&["x.done", "--since", "2999-01-01T00:00:00Z", "--timeout", "1s"]), 20);
    assert_eq!((code, out.as_str()), (124, ""), "an event from before the time is not taken: {err}");
    assert!(err.contains("since 2999-01-01T00:00:00Z"), "{err}");
}

/// Other boards, other ids and other names are passed over; the first match in log order wins.
#[test]
fn it_ignores_other_boards_ids_and_names() {
    let t = Tmp::new("filters");
    t.board("plan");
    t.board("other");
    let since = t.seq();
    t.emit("x.done", "other", "ci");
    t.emit("x.done", "plan", "cd");
    t.emit("x.failed", "plan", "ci");
    let ch = t.spawn(&["x.done", "--board", "plan", "--id", "ci", "--since", &since.to_string(), "--timeout", "20s"]);
    std::thread::sleep(Duration::from_millis(100));
    t.emit("y.done", "plan", "ci");
    let want = t.emit("x.done", "plan", "ci");
    t.emit("x.done", "plan", "ci");
    let (code, out, err) = finish(ch, 20);
    assert_eq!(code, 0, "{err}");
    let e = one_event(&out);
    assert_eq!((e["seq"].as_u64(), e["artifact"].as_str(), e["id"].as_str()), (Some(want), Some("plan"), Some("ci")));
}

/// Several patterns: any one matches; a pattern is the glob `events --name` takes.
#[test]
fn several_patterns_and_a_glob() {
    let t = Tmp::new("globs");
    t.board("plan");
    let since = t.seq();
    t.emit("build.started", "plan", "");
    let want = t.emit("watch.failed", "plan", "ci");
    let (code, out, err) = finish(t.spawn(&["a.one", "watch.*", "--since", &since.to_string(), "--timeout", "20s"]), 20);
    assert_eq!(code, 0, "{err}");
    assert_eq!(one_event(&out)["seq"].as_u64(), Some(want));
    let since = t.seq();
    let want = t.emit("a.one", "plan", "");
    let (code, out, _) = finish(t.spawn(&["a.one", "watch.*", "--since", &since.to_string(), "--timeout", "20s"]), 20);
    assert_eq!((code, one_event(&out)["seq"].as_u64()), (0, Some(want)));
}

/// Nothing by the timeout: exit 124 (as timeout(1)), nothing on stdout, one line on stderr
/// saying what it waited for and how long.
#[test]
fn a_timeout_exits_124_with_nothing_on_stdout() {
    let t = Tmp::new("timeout");
    t.board("plan");
    let start = Instant::now();
    let (code, out, err) = finish(t.spawn(&["watch.done", "--board", "plan", "--id", "ci", "--timeout", "1s"]), 20);
    assert_eq!((code, out.as_str()), (124, ""), "{err}");
    assert!(start.elapsed() >= Duration::from_secs(1));
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains("watch.done") && err.contains("plan") && err.contains("ci") && err.contains("1s"), "{err}");
}

/// A board that is not there is exit 3 at once (a typo must not wait for an hour); a bad flag,
/// no pattern, a bad --since or --timeout is exit 1.
#[test]
fn a_missing_board_is_3_and_a_bad_flag_is_1() {
    let t = Tmp::new("refused");
    t.board("plan");
    let (code, _, err) = finish(t.spawn(&["x.done", "--board", "paln"]), 20);
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("no board \"paln\"") && err.contains("did you mean \"plan\""), "{err}");
    for (argv, why) in [
        (vec!["--board", "plan"], "missing <pattern>"),
        (vec!["x", "--since", "soon"], "--since"),
        (vec!["x", "--timeout", "soon"], "--timeout"),
        (vec!["x", "--timeout", "-5s"], "--timeout"),
        (vec!["x", "--nope", "1"], "unknown flag --nope"),
        (vec!["x", "--board"], "--board needs"),
        // a name margin never writes would only time out
        (vec!["watch.finished"], "a watch writes watch.done"),
    ] {
        let (code, out, err) = finish(t.spawn(&argv), 20);
        assert_eq!((code, out.as_str()), (1, ""), "{argv:?}: {err}");
        assert!(err.contains(why), "{argv:?}: {err}");
    }
}

/// A waiting `wait` holds no lock: 20 writes beside it each return promptly. A signal ends it
/// with 130 and nothing on stdout.
#[test]
fn a_writer_is_never_blocked_by_a_wait_and_a_signal_ends_it() {
    let t = Tmp::new("writers");
    t.board("plan");
    let ch = t.spawn(&["never.happens", "--timeout", "60s"]);
    std::thread::sleep(Duration::from_millis(100));
    for i in 0..20 {
        let start = Instant::now();
        t.emit("busy.tick", "plan", "");
        assert!(start.elapsed() < Duration::from_secs(2), "emit {i} took {:?}", start.elapsed());
    }
    let _ = Command::new("kill").args(["-TERM", &ch.id().to_string()]).status();
    let (code, out, _) = finish(ch, 20);
    assert_eq!((code, out.as_str()), (130, ""));
}

/// `events --seq` prints the log's last seq and nothing else.
#[test]
fn events_seq_prints_the_last_seq() {
    let t = Tmp::new("seq");
    t.board("plan");
    let seq = t.emit("x", "plan", "");
    assert_eq!(t.seq(), seq);
    assert_eq!(t.ok(&["events", "--seq"]), format!("{seq}\n"));
    let (code, _, err) = t.run(&["events", "--seq", "--follow"]);
    assert!(code == 1 && err.contains("--seq"), "{err}");
}

/// End to end: a watch on a script source that reports `running` once and then finishes;
/// `watch add --json` says the seq to wait past, and `wait` returns the `watch.done` line.
#[test]
fn it_sleeps_on_a_real_watch_until_it_is_done() {
    let t = Tmp::new("watch");
    t.board("plan");
    let n = t.root.join("n");
    let script = t.root.join("work/job.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nn=$(( $(cat {0} 2>/dev/null || echo 0) + 1 )); echo $n > {0}\nif [ $n -le 1 ]; then echo '{{\"state\":\"running\",\"text\":\"job\",\"result\":\"started\"}}'; exit 0; fi\necho '{{\"state\":\"ok\",\"text\":\"job\",\"result\":\"passed\"}}'; exit 10\n",
            n.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    t.ok(&["source", "add", "job", "--every", "0.2s", "--min-every", "0.1s", "--", &script.display().to_string()]);
    let before = t.seq();
    let added: Value = serde_json::from_str(&t.ok(&["watch", "add", "plan", "ci", "job", "--json"])).unwrap();
    let seq = added["seq"].as_u64().unwrap_or_else(|| panic!("no seq: {added}"));
    assert!(seq >= before, "the seq before the watch could append anything: {seq} < {before}");
    assert_eq!((added["board"].as_str(), added["id"].as_str()), (Some("plan"), Some("ci")));
    let (code, out, err) =
        finish(t.spawn(&["watch.done", "watch.failed", "--board", "plan", "--id", "ci", "--since", &seq.to_string(), "--timeout", "60s"]), 70);
    assert_eq!(code, 0, "{err}");
    let e = one_event(&out);
    assert_eq!((e["kind"].as_str(), e["id"].as_str(), e["value"]["to"].as_str()), (Some("watch.done"), Some("ci"), Some("ok")));
    // the human line says the same seq
    let line = t.ok(&["watch", "add", "plan", "cd", "job"]);
    assert!(line.contains("(events after seq "), "{line}");
}
