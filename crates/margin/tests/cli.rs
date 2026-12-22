//! The CLI from the outside: the global flags on either side of the command, and every command
//! acting on the store `--home`/`--project` name, never on the one the environment would give.

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_margin");

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("margin-cli-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Run margin with an environment that points at a decoy store: anything a command writes there
/// is a command that ignored its flags.
fn margin(decoy: &Path, argv: &[String], stdin: &str) -> (bool, String) {
    let mut c = Command::new(BIN);
    c.args(argv)
        .current_dir(decoy)
        .env("HOME", decoy)
        .env("XDG_STATE_HOME", decoy.join("state"))
        .env("XDG_CONFIG_HOME", decoy.join("config"))
        .env("MARGIN_HOST", "plain")
        .env("CLAUDE_CODE_SESSION_ID", "walk")
        .env_remove("MARGIN_HOME")
        .env_remove("MARGIN_PROJECT")
        .env_remove("ZELLIJ")
        .env_remove("ZELLIJ_SESSION_NAME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    common::feed(&mut ch, stdin);
    // drain both pipes while it runs: a pipe may hold as little as a page, and `margin skill`
    // prints more than that
    let drain = |mut r: Box<dyn std::io::Read + Send>| {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = r.read_to_end(&mut b);
            String::from_utf8_lossy(&b).into_owned()
        })
    };
    let out = drain(Box::new(ch.stdout.take().unwrap()));
    let err = drain(Box::new(ch.stderr.take().unwrap()));
    let start = Instant::now();
    let status = loop {
        if let Some(s) = ch.try_wait().unwrap() {
            break s;
        }
        if start.elapsed() > Duration::from_secs(30) {
            let _ = ch.kill();
            panic!("margin {argv:?} did not finish");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    (status.success(), format!("{}{}", out.join().unwrap(), err.join().unwrap()))
}

/// Stops whatever daemon a test's store still has when the test ends, passing or not: a test
/// that panics before its own cleanup must not leave a `margin daemon` behind.
struct Daemons(PathBuf);

impl Drop for Daemons {
    fn drop(&mut self) {
        for project in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let pid = std::fs::read_to_string(project.path().join("daemon.pid")).ok().and_then(|s| s.trim().parse::<i32>().ok());
            // a daemon holds daemon.lock for as long as it lives: only a live one is signalled
            let held = std::fs::File::open(project.path().join("daemon.lock")).map(|f| f.try_lock().is_err()).unwrap_or(false);
            if let (Some(pid), true) = (pid.filter(|p| *p > 1), held) {
                unsafe { libc_kill(pid, 15) };
                let t = Instant::now();
                while unsafe { libc_kill(pid, 0) } == 0 && t.elapsed() < Duration::from_secs(3) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                unsafe { libc_kill(pid, 9) };
            }
        }
    }
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// The command names in cli.rs's table, read from its source: a command added there without a
/// line in the walk below fails the test.
fn command_table() -> Vec<String> {
    let src = include_str!("../src/cli.rs");
    src.split("Cmd { name: \"").skip(1).map(|c| c.split('"').next().unwrap().to_string()).collect()
}

const DOC: &str = r#"{"title":"walk","actions":[{"key":"p","name":"poke"}],"blocks":[{"type":"section","id":"s","title":"S","children":[
  {"type":"todo","id":"t1","text":"one"},{"type":"todo","id":"t3","text":"three"},
  {"type":"question","id":"q1","text":"Which?","options":["x","y"]}]}]}"#;

/// Every command, once with the global flags before it and once after, against a temp store.
/// The third field is stdin; `true` in the fourth means the command must succeed (the others
/// need a tool or a terminal this test doesn't have, and are only held to the decoy check).
#[test]
fn every_command_honors_home_and_project_on_either_side() {
    let decoy = temp("decoy");
    let home = temp("home");
    let _daemons = Daemons(home.clone());
    let hook_in = format!(r#"{{"cwd":"{}","session_id":"walk"}}"#, decoy.display());
    let claude_dir = decoy.join("claude").display().to_string();
    let walk: Vec<(&str, Vec<String>, &str, bool)> = vec![
        ("new", s(&["a", "--title", "walk"]), "", true),
        ("new", s(&["b"]), r#"[{"type":"todo","id":"x","text":"x"}]"#, true),
        ("apply", s(&["a"]), DOC, true),
        ("apply", s(&["b"]), r#"{"blocks":[{"type":"todo","id":"y","text":"y"}]}"#, true),
        ("schema", s(&[]), "", true),
        ("add", s(&["a", "s", "todo", "t2", "two"]), "", true),
        ("set", s(&["a", "t2", "note=n"]), "", true),
        ("rm", s(&["a", "t2"]), "", true),
        ("move", s(&["a", "t1", "--after", "t3"]), "", true),
        ("title", s(&["a", "Walk"]), "", true),
        ("mute", s(&["a", "t1", "t3"]), "", true),
        ("hints", s(&["a", "k  what it does"]), "", true),
        ("purpose", s(&["a", "walk the table"]), "", true),
        ("apply", s(&["a"]), r#"{"op":"set","id":"t3","fields":{"note":"n"}}"#, true),
        ("ask", s(&["a", "q2", "Again?", "x", "y"]), "", true),
        ("claude propose", s(&["a", "t1", "tick", "done"]), "", true),
        ("diff", s(&["a", "d1", "--old", "/nonexistent-a", "--new", "/nonexistent-b"]), "", false),
        ("trail", s(&["add", "tr", "open", "a doubt"]), "", true),
        ("trail", s(&["show", "tr"]), "", true),
        ("trail", s(&["ls"]), "", true),
        ("walk", s(&["w"]), "{}", false),
        ("show", s(&["a"]), "", true),
        ("ls", s(&[]), "", true),
        ("gc", s(&[]), "", true),
        ("events", s(&["--all"]), "", true),
        ("why", s(&["a", "t1"]), "", true),
        ("emit", s(&["walk.done", r#"{"n":1}"#, "--board", "a"]), "", true),
        ("wait", s(&["walk.*", "--board", "a", "--since", "0", "--timeout", "5s"]), "", true),
        ("act", s(&["a", "t1", "poke"]), "", true),
        ("claude hook", s(&["prompt"]), &hook_in, true),
        ("claude unread", s(&["--session", "walk"]), "", true),
        ("doc", s(&["a", "notes"]), "# Notes\n\nA line.\n", true),
        ("toast", s(&["a", "hello"]), "", true),
        ("claude stop", s(&["a"]), "", true),
        ("claude link", s(&["a"]), "", true),
        ("claude unlink", s(&[]), "", true),
        ("open", s(&["a"]), "", true),
        ("tab", s(&["a", "--pane", "tty"]), "", true),
        ("close", s(&["a"]), "", true),
        ("panes", s(&["a"]), "", true),
        ("render", s(&["a"]), "", true),
        ("select", s(&["mg:todo/a.t3=next"]), "", true),
        ("session", s(&[]), "", false),
        ("tab-name", s(&["walking", "the", "table"]), "", true),
        ("daemon", s(&[]), "", true),
        ("demo", s(&[]), "", true),
        ("handler", s(&["add", "h", "--on", "walk.*", "--", "true"]), "", true),
        ("handler", s(&["ls"]), "", true),
        ("handler", s(&["rm", "h"]), "", true),
        ("handle", s(&["open"]), "", true),
        ("source", s(&["add", "s1", "--", "true"]), "", true),
        ("source", s(&["ls"]), "", true),
        ("source", s(&["run", "s1"]), "", true),
        ("watch", s(&["add", "a", "w1", "s1"]), "", true),
        ("watch", s(&["ls"]), "", true),
        ("watch", s(&["pause", "a", "w1"]), "", true),
        ("watch", s(&["resume", "a", "w1"]), "", true),
        ("watch", s(&["logs", "a", "w1"]), "", false),
        ("watch", s(&["rm", "a", "w1"]), "", true),
        ("source", s(&["rm", "s1"]), "", true),
        ("owner", s(&["add", "w", "--board", "a", "--owns", "ow"]), "", true),
        ("owner", s(&["ls"]), "", true),
        ("owner", s(&["rm", "w"]), "", true),
        ("graph", s(&["import", "a", "deps", "--from", "dot"]), "digraph { x -> y }", true),
        ("data", s(&["add", "nums", "--cap", "100"]), "", true),
        ("data", s(&["append", "nums", "3.5"]), "", true),
        ("data", s(&["put", "nums"]), "[1, 2, {\"v\": 3}]", true),
        ("data", s(&["show", "nums"]), "", true),
        ("data", s(&["ls"]), "", true),
        ("data", s(&["rm", "nums"]), "", true),
        ("daemon", s(&["status"]), "", true),
        ("doctor", s(&[]), "", true),
        ("pin", s(&["--show"]), "", true),
        ("claude init", s(&["--dry-run", "--claude-dir", &claude_dir]), "", true),
        ("example", s(&[]), "", true),
        ("version", s(&[]), "", true),
        ("claude skill", s(&[]), "", true),
        ("rm", s(&["b", "--yes"]), "", true),
    ];
    // `view` is the live pane: it needs a terminal
    let skipped = ["view"];
    for name in command_table() {
        // the Claude Code group's commands are walked under their own spelling, `margin claude <name>`
        assert!(
            walk.iter().any(|w| w.0 == name || w.0 == format!("claude {name}")) || skipped.contains(&name.as_str()),
            "margin {name} is not in the walk"
        );
    }
    for (side, project) in [("before", "pb"), ("after", "pa")] {
        let globals = s(&["--home", &home.display().to_string(), "--project", project]);
        for (cmd, args, stdin, must) in &walk {
            let cut = args.iter().position(|a| a == "--").unwrap_or(args.len());
            let mut argv: Vec<String> = Vec::new();
            if side == "before" {
                argv.extend(globals.iter().cloned());
            }
            argv.extend(cmd.split(' ').map(String::from));
            argv.extend(args[..cut].iter().cloned());
            if side == "after" {
                argv.extend(globals.iter().cloned());
            }
            argv.extend(args[cut..].iter().cloned());
            let (ok, out) = margin(&decoy, &argv, stdin);
            assert!(ok || !must, "flags {side}: margin {argv:?} failed: {out}");
            assert!(!out.contains("unknown command") && !out.contains("unknown flag"), "flags {side}: margin {argv:?}: {out}");
            assert!(!decoy.join("state").exists(), "flags {side}: margin {cmd} wrote to the environment's store, not --home");
        }
        // what the walk did is in the store the flags named
        let dir = home.join(project);
        assert!(dir.join("a/doc.json").exists() && !dir.join("b").exists() && dir.join(".archive").exists(), "flags {side}");
        let state = std::fs::read_to_string(dir.join("a/state.json")).unwrap();
        assert!(state.contains("\"t3\"") && state.contains("next"), "flags {side}: select's decision landed: {state}");
        assert!(dir.join("plan/doc.json").exists(), "flags {side}: demo");
        // the daemon `handler add` started leaves once its handler is gone
        let t = Instant::now();
        while dir.join("daemon.pid").exists() && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!dir.join("daemon.pid").exists(), "flags {side}: the daemon is still up");
    }
    let (ok, out) = margin(&decoy, &s(&["--home"]), "");
    assert!(!ok && out.contains("--home needs a value"), "{out}");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// `margin tab-name` outside Zellij (the helper removes `$ZELLIJ_SESSION_NAME`): there is no tab,
/// so it does nothing, says nothing and succeeds, and a hook can call it from any terminal. A
/// call that could never name a tab is still refused.
#[test]
fn tab_name_outside_zellij_is_silent_and_a_bad_call_is_refused() {
    let decoy = std::env::temp_dir().join(format!("margin-tabname-{}", std::process::id()));
    std::fs::create_dir_all(&decoy).unwrap();
    let (ok, out) = margin(&decoy, &s(&["tab-name", "reading the logs"]), "");
    assert!(ok && out.is_empty(), "{out:?}");
    let (ok, out) = margin(&decoy, &s(&["tab-name", "--clear"]), "");
    assert!(ok && out.is_empty(), "{out:?}");
    for (argv, says) in
        [(s(&["tab-name"]), "needs a text"), (s(&["tab-name", " \n\u{7}"]), "needs a text"), (s(&["tab-name", "--clear", "x"]), "not both")]
    {
        let (ok, out) = margin(&decoy, &argv, "");
        assert!(!ok && out.contains(says), "{argv:?}: {out:?}");
    }
    assert!(!decoy.join("state").exists(), "tab-name wrote to a store");
    let _ = std::fs::remove_dir_all(&decoy);
}

/// `margin ls | head -1`: a reader that leaves early ends the command without a panic message.
#[test]
fn a_closed_stdout_ends_the_command_quietly() {
    let decoy = temp("pipe-decoy");
    let home = temp("pipe-home");
    let _daemons = Daemons(home.clone());
    let globals = s(&["--home", &home.display().to_string(), "--project", "p"]);
    // one artifact through the CLI, then enough copies of it that the listing is past a pipe's 64 KB
    let mut argv = globals.clone();
    argv.extend(s(&["new", "art0"]));
    let (ok, out) = margin(&decoy, &argv, r#"{"title":"an artifact with a title long enough to fill a pipe","blocks":[]}"#);
    assert!(ok, "{out}");
    let src = std::fs::read_to_string(home.join("p/art0/doc.json")).unwrap();
    for j in 1..1500 {
        let d = home.join("p").join(format!("art{j}"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("doc.json"), src.replace("\"art0\"", &format!("\"art{j}\""))).unwrap();
    }
    let mut c = Command::new(BIN);
    c.args(&globals).arg("ls").env("XDG_CONFIG_HOME", decoy.join("config")).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    // close the read end before the command has written everything
    drop(ch.stdout.take());
    let o = ch.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!err.contains("panicked") && !err.contains("Broken pipe"), "{err}");
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(o.status.signal(), Some(13), "ended by SIGPIPE, like any Unix tool: {:?} {err}", o.status);
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// Run margin against `home` (project `p`); returns (succeeded, stdout + stderr).
fn at(decoy: &Path, home: &Path, argv: &[&str], stdin: &str) -> (bool, String) {
    let mut v = s(&["--home", &home.display().to_string(), "--project", "p"]);
    v.extend(s(argv));
    margin(decoy, &v, stdin)
}

/// The artifacts a store's project holds, by directory (anything a command created shows here).
fn artifacts(home: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(home.join("p"))
        .map(|rd| rd.flatten().filter(|e| e.path().join("doc.json").exists()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// Creating is `margin new` and nothing else: it makes an artifact once, and every command that
/// writes to an artifact fails on a name that has none, with the one message that names the fix
/// and the artifact that was probably meant. A mistyped name creates nothing.
#[test]
fn only_new_creates_and_every_write_refuses_a_missing_artifact() {
    let decoy = temp("new-decoy");
    let home = temp("new-home");
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str], stdin: &str| at(&decoy, &home, argv, stdin);
    // nothing exists yet: no near name to suggest
    let (ok, out) = run(&["add", "plan", "-", "todo", "t1", "one"], "");
    assert!(!ok && out.trim() == "margin add: no board \"plan\" in project p: create it with margin new plan", "{out}");
    // new: empty (stdin closed at once), then refused a second time, with or without a document
    let (ok, out) = run(&["new", "plan", "--title", "Plan", "--purpose", "walk it"], "");
    assert!(ok && out.trim() == "plan rev 1", "{out}");
    for stdin in ["", DOC] {
        let (ok, out) = run(&["new", "plan"], stdin);
        assert!(
            !ok && out.trim()
                == "margin new: plan already exists (rev 1); change it with margin apply/add/set, or remove it with margin rm plan --yes",
            "{out}"
        );
    }
    let (ok, out) = run(&["show", "plan"], "");
    assert!(ok && out.contains("plan \"Plan\" rev 1") && out.contains("purpose: walk it"), "{out}");
    // a whole-document apply to it is an update; so is put
    let (ok, out) = run(&["apply", "plan"], DOC);
    assert!(ok && out.trim() == "plan rev 2", "{out}");
    let (ok, out) = run(&["apply", "plan"], r#"{"blocks":[]}"#);
    assert!(ok, "{out}");
    let want = "no board \"paln\" in project p: create it with margin new paln (did you mean \"plan\"?)";
    let walk: Vec<(Vec<&str>, &str)> = vec![
        (vec!["apply", "paln"], DOC),
        (vec!["apply", "paln"], r#"{"type":"todo","id":"t9","text":"nine"}"#),
        (vec!["apply", "paln"], r#"{"op":"set","id":"t1","fields":{"note":"n"}}"#),
        (vec!["add", "paln", "s", "todo", "t9", "nine"], ""),
        (vec!["set", "paln", "t1", "note=n"], ""),
        (vec!["rm", "paln", "t1"], ""),
        (vec!["move", "paln", "t1", "--after", "t3"], ""),
        (vec!["ask", "paln", "q9", "Again?", "x", "y"], ""),
        (vec!["doc", "paln", "notes"], "# Notes\n\nA line.\n"),
        (vec!["title", "paln", "Plan"], ""),
        (vec!["purpose", "paln", "why"], ""),
        (vec!["hints", "paln", "k  key"], ""),
        (vec!["claude", "propose", "paln", "t1", "tick", "done"], ""),
        (vec!["diff", "paln", "d1", "--old", "/nonexistent-a", "--new", "/nonexistent-b"], ""),
        (vec!["toast", "paln", "hello"], ""),
        (vec!["graph", "import", "paln", "deps", "--from", "dot"], "digraph { x -> y }"),
    ];
    for (argv, stdin) in &walk {
        let (ok, out) = run(argv, stdin);
        // the message names the command as typed: `margin claude propose` for the group's
        let typed = if argv[0] == "claude" { format!("claude {}", argv[1]) } else { argv[0].to_string() };
        assert!(!ok && out.trim() == format!("margin {typed}: {want}"), "margin {argv:?}: {out}");
        assert_eq!(artifacts(&home), ["plan"], "margin {argv:?} created something");
    }
    let (_, out) = run(&["show", "plan"], "");
    assert!(out.contains("rev 3") || out.contains("rev 2"), "plan is as the last apply left it: {out}");
    // a name further than two edits away gets no suggestion
    let (ok, out) = run(&["add", "scratch", "-", "todo", "t1", "x"], "");
    assert!(!ok && out.trim().ends_with("create it with margin new scratch"), "{out}");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// `margin new <board>` with no document never waits for one that is not coming (it hung a
/// script for two minutes, 2026-11-10): `/dev/null` and a pipe whose writer has gone are empty
/// at once, a pipe that stays open and silent is given a moment and then the board starts
/// empty, with a line saying so. A pipe that carries a document is still read to its end.
#[test]
fn new_without_a_document_never_waits_on_stdin() {
    let decoy = temp("newstdin-decoy");
    let home = temp("newstdin-home");
    let _daemons = Daemons(home.clone());
    let new = |name: &str, stdin: Stdio| {
        let mut c = bare(&decoy, &home, &["new", name]);
        c.stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped());
        c.spawn().unwrap()
    };
    let done = |ch: std::process::Child| {
        let o = ch.wait_with_output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    // < /dev/null
    let t = Instant::now();
    let (ok, out, err) = done(new("devnull", Stdio::null()));
    assert!(ok && out.trim() == "devnull rev 1" && err.is_empty() && t.elapsed() < Duration::from_millis(400), "{out}{err} after {:?}", t.elapsed());
    // a pipe whose write end is already closed: end of file with nothing in it
    let (r, w) = std::io::pipe().unwrap();
    drop(w);
    let t = Instant::now();
    let (ok, out, err) = done(new("closed", Stdio::from(r)));
    assert!(ok && out.trim() == "closed rev 1" && err.is_empty() && t.elapsed() < Duration::from_millis(400), "{out}{err} after {:?}", t.elapsed());
    // a pipe someone holds open and never writes to (stdin inherited from a script runner)
    let (r, w) = std::io::pipe().unwrap();
    let t = Instant::now();
    let (ok, out, err) = done(new("silent", Stdio::from(r)));
    assert!(ok && out.trim() == "silent rev 1" && t.elapsed() < Duration::from_secs(5), "{out}{err} after {:?}", t.elapsed());
    assert!(err.contains("nothing arrived on stdin within 500 ms, so silent starts empty") && err.contains("margin apply silent"), "{err}");
    drop(w);
    // a real pipe with content, more than a pipe's buffer, written as the command runs
    let rows: Vec<String> = (0..2000)
        .map(|i| format!(r#"{{"type":"text","id":"x{i}","text":"a line long enough to fill the pipe's buffer several times over"}}"#))
        .collect();
    let doc = format!(r#"{{"title":"full","blocks":[{}]}}"#, rows.join(","));
    assert!(doc.len() > 128 * 1024);
    let mut ch = new("full", Stdio::piped());
    let mut stdin = ch.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(doc.as_bytes()).unwrap());
    let (ok, out, err) = done(ch);
    writer.join().unwrap();
    assert!(ok && out.trim() == "full rev 1" && err.is_empty(), "{out}{err}");
    for (name, blocks) in [("devnull", 0), ("closed", 0), ("silent", 0), ("full", 2000)] {
        let (_, shown) = at(&decoy, &home, &["show", name, "--json"], "");
        let v: serde_json::Value = serde_json::from_str(&shown).unwrap_or_else(|e| panic!("{name}: {e}: {shown}"));
        assert_eq!(v["doc"]["blocks"].as_array().unwrap().len(), blocks, "{name}");
    }
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// Each bundled example, by the steps `margin example <name>` prints: piped into `margin new`
/// it creates the board, and a second pipe into `new` is refused; its source and data, taken as
/// step 2 says and registered by the lines of step 4, keep it current through the daemon's
/// checks alone (where jq is installed).
#[test]
fn the_examples_run_end_to_end_through_new() {
    let decoy = temp("ex-decoy");
    let home = temp("ex-home");
    let daemons = Daemons(home.clone());
    let jq = Command::new("jq").arg("--version").output().map(|o| o.status.success()).unwrap_or(false);
    let run = |argv: &[&str], stdin: &str| at(&decoy, &home, argv, stdin);
    let (ok, list) = run(&["example"], "");
    assert!(ok && list.contains("margin example reviews | margin new reviews"), "{list}");
    for name in ["reviews", "services", "tracker"] {
        // stdout alone is what a pipe carries; the steps go to stderr
        let o = Command::new(BIN).args(["example", name]).env("XDG_CONFIG_HOME", decoy.join("config")).output().unwrap();
        let (json, steps) = (String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned());
        assert!(
            steps.contains(&format!("margin example {name} | margin new {name}")) && !steps.contains("| margin apply {name}\n#        margin render"),
            "{steps}"
        );
        let (ok, out) = run(&["new", name], &json);
        assert!(ok && out.trim() == format!("{name} rev 1"), "{name}: {out}");
        let (ok, out) = run(&["render", name, "--width", "100", "--height", "40"], "");
        assert!(ok && !out.trim().is_empty(), "{name}: {out}");
        // the services board's plot reads a dataset: the steps register it and append to it
        // from a loop. Run as written (the loop's body three times), the plot draws
        if name == "services" {
            assert!(out.contains("no dataset \"latency\" (margin data add latency)"), "{out}");
            let lines: Vec<&str> = steps.lines().map(|l| l.trim_start_matches('#').trim()).collect();
            let at = lines.iter().position(|l| l.starts_with("margin data add latency")).expect("the dataset step");
            let words: Vec<&str> = lines[at].split_whitespace().skip(1).collect();
            assert!(run(&words, "").0, "{}", lines[at]);
            assert!(lines[at + 1].starts_with("while sleep") && lines[at + 3] == "done", "{:?}", &lines[at..at + 4]);
            let script = format!(
                "margin() {{ {BIN:?} --home {:?} --project p \"$@\"; }}\nfor i in 1 2 3; do\n{}\ndone\n",
                home.display().to_string(),
                lines[at + 2]
            );
            let o = Command::new("bash").arg("-c").arg(&script).current_dir(&decoy).output().unwrap();
            assert!(o.status.success(), "{script}\n{}", String::from_utf8_lossy(&o.stderr));
            let (_, shown) = run(&["data", "show", "latency", "--json"], "");
            let v: serde_json::Value = serde_json::from_str(shown.trim()).unwrap_or_else(|e| panic!("{e}: {shown}"));
            assert!(
                v["records"].as_array().unwrap().len() == 3
                    && v["records"][2]["p95"].as_u64().unwrap() >= 120
                    && v["records"][2]["t"].as_u64().unwrap() > 1_700_000_000,
                "{shown}"
            );
            let (ok, out) = run(&["render", name, "--width", "100", "--height", "40"], "");
            assert!(ok && !out.contains("no dataset") && out.contains("● p50") && out.contains("● p95") && out.contains("now"), "{out}");
            assert!(run(&["show", name, "--json"], "").1.contains("\"rev\": 1,"), "appends make no revision");
        }
        let (ok, out) = run(&["new", name], &json);
        assert!(!ok && out.contains(&format!("{name} already exists (rev 1)")), "{name}: {out}");
        // the steps name no runner of margin's own, no handler for a refresh and no crontab line
        assert!(!steps.to_lowercase().contains("feed") && !steps.contains(".refresh") && !steps.contains("* * *"), "{steps}");
        // --script prints the source; --feed, the spelling the removed runner had, is refused
        let (ok, script) = run(&["example", name, "--script"], "");
        assert!(ok && script.starts_with("#!/usr/bin/env bash") && !script.to_lowercase().contains("feed"), "{name}");
        let (ok, out) = run(&["example", name, "--feed"], "");
        assert!(!ok && out.contains("unknown flag --feed"), "{out}");
        // step 4 as written: the source and its data beside us, its lines run, and the daemon's
        // first checks fill the board with nothing else run
        if !jq {
            continue;
        }
        let file = decoy.join(format!("{name}.source.sh"));
        std::fs::write(&file, &script).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(decoy.join(format!("{name}.data.json")), run(&["example", name, "--data"], "").1).unwrap();
        let at = steps.find("#   4. ").expect("step 4");
        let setup: Vec<&str> = steps[at..]
            .lines()
            .skip(1)
            .map(|l| l.trim_start_matches('#').trim())
            .take_while(|l| !l.starts_with("5. "))
            .filter(|l| l.starts_with("margin "))
            .collect();
        assert!(setup.iter().any(|l| l.starts_with(&format!("margin watch add {name} "))), "{name}: {setup:?}");
        for line in &setup {
            let words: Vec<&str> = line.split_whitespace().skip(1).collect();
            let (ok, out) = run(&words, "");
            assert!(ok, "{name}: {line}: {out}");
        }
        let shown = || run(&["show", name, "--json"], "").1;
        let (row, says) = match name {
            "reviews" => ("sync", "\"aside\": \"5 open\""),
            "tracker" => ("sync", "\"aside\": \"7 items: 3 now, 2 next, 2 waiting\""),
            _ => ("svc-report-mailer", "\"state\": \"fail\""),
        };
        wait_for(&format!("{name}'s first checks"), 30, || run(&["show", name, row, "--json"], "").1.contains(says));
        if name == "services" {
            wait_for("every service's row checked", 30, || !shown().contains("checking…"));
            assert!(shown().contains("\"runs\": ["), "the source's extra keys fill the table's columns");
        } else {
            // the rows are the owner's, written with as_of stamped and stale_after
            let s = shown();
            assert!(s.contains("\"stale_after\": \"15m\"") && !s.contains("\"as_of\": \"now\""), "{s}");
        }
    }
    assert_eq!(artifacts(&home), ["reviews", "services", "tracker"]);
    // the watches never end (--for never): stop the daemon they keep up
    drop(daemons);
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// The skill's worked example (the fenced block under "The turn loop"), run as written against
/// a temp store: every line succeeds, in order, starting from a store with nothing in it.
#[test]
fn the_skills_worked_example_runs_end_to_end() {
    let decoy = temp("skill-decoy");
    let home = temp("skill-home");
    let _daemons = Daemons(home.clone());
    let (ok, skill) = at(&decoy, &home, &["claude", "skill"], "");
    assert!(ok);
    let block = skill.split("```sh\n").nth(1).expect("the turn loop's block").split("```").next().unwrap().to_string();
    assert!(block.contains("margin new plan <<'EOF'") && !block.contains("margin apply plan"), "the example creates with new: {block}");
    // `margin` and `cargo` as the block calls them: this build, and a test run that passes
    let bin = decoy.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(BIN, bin.join("margin")).unwrap();
    std::fs::write(bin.join("cargo"), "#!/bin/sh\nexit 0\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(bin.join("cargo"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let o = Command::new("sh")
        .args(["-e", "-c", &block])
        .current_dir(&decoy)
        .env("PATH", path)
        .env("HOME", &decoy)
        .env("XDG_CONFIG_HOME", decoy.join("config"))
        .env("MARGIN_HOME", &home)
        .env("MARGIN_PROJECT", "p")
        .env("MARGIN_HOST", "plain")
        .env_remove("ZELLIJ")
        .env_remove("ZELLIJ_SESSION_NAME")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let out = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "the skill's example failed: {out}");
    assert_eq!(artifacts(&home), ["plan"]);
    // what `margin show plan` prints at the end is the present and nothing else: the live step,
    // the next one promoted, the rule as last rewritten; no finished step, no answered card, no
    // empty section, no archive
    let shown = &out[out.rfind("plan \"fix the flake\"").expect("margin show plan")..];
    for must in [
        "plan \"fix the flake\"",
        "section now ",
        "todo t3 [doing] Regression test for the seed",
        "todo t4 [todo] Run the suite 200 times in CI",
        "section rules  Rules in force",
        "bullet r1  1. **Seeds** come from the test name and the shard",
    ] {
        assert!(shown.contains(must), "{must}: {shown}");
    }
    for gone in ["t1", "t2", "Q1", "A1", "section ask", "section next", "never the clock", "decided", "Done"] {
        assert!(!shown.contains(gone), "{gone} is still on the pane: {shown}");
    }
    assert_eq!(shown.lines().count(), 7, "{shown}");
    // run again from the top, the create is refused and nothing after it runs
    let o = Command::new("sh")
        .args(["-e", "-c", &block])
        .current_dir(&decoy)
        .env("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default()))
        .env("XDG_CONFIG_HOME", decoy.join("config"))
        .env("MARGIN_HOME", &home)
        .env("MARGIN_PROJECT", "p")
        .env("MARGIN_HOST", "plain")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("plan already exists"));
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// A command for margin with nothing of Claude Code (or of this machine's margin setup) in its
/// environment: PATH, a decoy HOME, and the store on the command line. What cron or a shell with
/// no AI in it would run.
fn bare(decoy: &Path, home: &Path, argv: &[&str]) -> Command {
    let mut c = Command::new(BIN);
    c.args(["--home", &home.display().to_string(), "--project", "p"])
        .args(argv)
        .current_dir(decoy)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", decoy)
        .env("MARGIN_HOST", "plain")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

/// Run one to its end: (succeeded, stdout, stderr).
fn plain(decoy: &Path, home: &Path, argv: &[&str], stdin: &str) -> (bool, String, String) {
    let mut ch = bare(decoy, home, argv).spawn().unwrap();
    common::feed(&mut ch, stdin);
    let o = ch.wait_with_output().unwrap();
    (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

fn json_lines(out: &str) -> Vec<serde_json::Value> {
    out.lines().map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}"))).collect()
}

/// `margin emit`: a named event from anywhere, with the value as JSON (an argument or stdin),
/// the seq on stdout, and a refusal (exit 1, nothing logged) for a value that is not JSON, a bad
/// name or a board that isn't there.
#[test]
fn emit_appends_a_named_event_and_prints_its_seq() {
    let (decoy, home) = (temp("emit-decoy"), temp("emit-home"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str], stdin: &str| plain(&decoy, &home, argv, stdin);
    assert!(run(&["new", "ci"], "").0);
    let (ok, out, _) = run(&["emit", "deploy.finished", r#"{"sha":"abc","ok":true}"#], "");
    assert!(ok && out == "1\n", "{out}");
    let (ok, out, _) = run(&["emit", "ci.report", "-", "--board", "ci", "--id", "x"], "[1, 2]\n");
    assert!(ok && out == "2\n", "{out}");
    let (ok, out, _) = run(&["emit", "bare"], "");
    assert!(ok && out == "3\n", "{out}");
    for (argv, stdin, why) in [
        (vec!["emit", "x", "not json"], "", "the value is not JSON"),
        (vec!["emit", "x", "-"], "{", "stdin is not one JSON value"),
        (vec!["emit", "two words"], "", "bad event name"),
        (vec!["emit", "x", "1", "--board", "nope"], "", "no board \"nope\""),
        (vec!["emit", "handler.failed"], "", "the runner's own"),
        // a project the store does not have: refused, with the ones it has
        (vec!["emit", "x", "--project", "typo"], "", "no project \"typo\""),
        (vec!["emit"], "", "missing <name>"),
    ] {
        let (ok, out, err) = run(&argv, stdin);
        assert!(!ok && out.is_empty() && err.starts_with("margin emit: ") && err.contains(why), "{argv:?}: {out}{err}");
    }
    let (ok, out, _) = run(&["events", "--name", "*", "--json"], "");
    let evs = json_lines(&out);
    assert!(ok && evs.len() == 3, "{out}");
    assert_eq!(
        evs[0],
        serde_json::json!({"v": 1, "seq": 1, "at": evs[0]["at"], "artifact": "", "id": "", "kind": "deploy.finished", "value": {"sha": "abc", "ok": true}, "by": "you", "via": "emit", "rev": 0})
    );
    assert_eq!(
        (&evs[1]["artifact"], &evs[1]["id"], &evs[1]["value"], &evs[1]["rev"]),
        (&serde_json::json!("ci"), &serde_json::json!("x"), &serde_json::json!([1, 2]), &serde_json::json!(1))
    );
    assert!(evs[2]["value"].is_null());
    // the refusal made no directory; --create starts the project and logs the event there
    assert!(!home.join("typo").exists());
    let (_, _, err) = run(&["emit", "x", "--project", "typo"], "");
    assert!(err.contains("(it has ") && err.contains("--create") && err.trim_end().lines().count() == 1, "{err}");
    let (ok, out, _) = run(&["emit", "x", "--project", "fresh", "--create"], "");
    assert!(ok && out == "1\n" && home.join("fresh").is_dir(), "{out}");
    // one board's events: --board, and --artifact (the older spelling) still means the same
    let (ok, new, _) = run(&["events", "--name", "*", "--json", "--board", "ci"], "");
    let (ok2, old, _) = run(&["events", "--name", "*", "--json", "--artifact", "ci"], "");
    assert!(ok && ok2 && new == old && json_lines(&new).len() == 1 && json_lines(&new)[0]["artifact"] == "ci", "{new}{old}");
    // the human listing names the event, what it is about and who sent it
    let (_, out, _) = run(&["events"], "");
    assert!(out.contains("deploy.finished") && out.contains("ci.report ci.x") && out.contains("via emit"), "{out}");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// Two `margin emit` processes at once never share a seq and leave no gap.
#[test]
fn concurrent_emits_from_two_processes_get_consecutive_seqs() {
    let (decoy, home) = (temp("race-decoy"), temp("race-home"));
    let _daemons = Daemons(home.clone());
    let mut seqs = Vec::new();
    for _ in 0..10 {
        let kids: Vec<_> = (0..2).map(|i| bare(&decoy, &home, &["emit", "race", &i.to_string(), "--create"]).spawn().unwrap()).collect();
        for k in kids {
            let o = k.wait_with_output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            seqs.push(String::from_utf8_lossy(&o.stdout).trim().parse::<u64>().unwrap());
        }
    }
    seqs.sort();
    assert_eq!(seqs, (1..=20).collect::<Vec<u64>>());
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// `margin events`: --name matches the kind by glob; a cursor starts at the end of the log and
/// moves as events are printed; --no-commit leaves it; --commit moves it; --since 0 replays.
#[test]
fn events_reads_by_name_and_through_a_named_cursor() {
    let (decoy, home) = (temp("cursor-decoy"), temp("cursor-home"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str]| plain(&decoy, &home, argv, "");
    let kinds = |out: &str| json_lines(out).iter().map(|e| format!("{}:{}", e["seq"], e["kind"].as_str().unwrap())).collect::<Vec<_>>();
    for n in ["a.one", "b.one", "a.two"] {
        assert!(run(&["emit", n, "--create"]).0, "the first emit starts the project");
    }
    assert_eq!(kinds(&run(&["events", "--name", "a.*", "--json"]).1), ["1:a.one", "3:a.two"]);
    assert_eq!(kinds(&run(&["events", "--name", "*.one", "--since", "1", "--json"]).1), ["2:b.one"]);
    assert_eq!(kinds(&run(&["events", "--kind", "b.one", "--json"]).1), ["2:b.one"]);
    // --since a length back or a time: what is that recent, with the other filters
    assert_eq!(kinds(&run(&["events", "--name", "a.*", "--since", "1h", "--json"]).1), ["1:a.one", "3:a.two"]);
    assert_eq!(kinds(&run(&["events", "--all", "--since", "2026-01-01T00:00:00Z", "--json"]).1).len(), 3);
    assert!(run(&["events", "--all", "--since", "2999-01-01T00:00:00Z", "--json"]).1.is_empty());
    assert!(run(&["events", "--all", "--since", "0s", "--json"]).1.is_empty(), "0s back is now: nothing yet");
    // a new cursor starts at the end: nothing of the history
    let (ok, out, _) = run(&["events", "--cursor", "mine", "--json"]);
    assert!(ok && out.is_empty(), "{out}");
    assert_eq!(std::fs::read_to_string(home.join("p/cursors/mine")).unwrap(), "3");
    for n in ["a.three", "b.two"] {
        assert!(run(&["emit", n]).0);
    }
    // --no-commit: the same events again and again
    for _ in 0..2 {
        assert_eq!(kinds(&run(&["events", "--cursor", "mine", "--no-commit", "--json"]).1), ["4:a.three", "5:b.two"]);
    }
    // the explicit commit of at-least-once delivery: one event handled, one left
    assert!(run(&["events", "--cursor", "mine", "--commit", "4"]).0);
    assert_eq!(kinds(&run(&["events", "--cursor", "mine", "--no-commit", "--json"]).1), ["5:b.two"]);
    // a committing read takes what is left, once
    assert_eq!(kinds(&run(&["events", "--cursor", "mine", "--json"]).1), ["5:b.two"]);
    assert!(run(&["events", "--cursor", "mine", "--json"]).1.is_empty());
    // a filtered read moves the cursor past what it left out too
    assert!(run(&["emit", "b.three"]).0 && run(&["emit", "a.four"]).0);
    assert_eq!(kinds(&run(&["events", "--cursor", "mine", "--name", "b.*", "--json"]).1), ["6:b.three"]);
    assert_eq!(std::fs::read_to_string(home.join("p/cursors/mine")).unwrap(), "7");
    // --since 0 replays through the cursor
    assert_eq!(kinds(&run(&["events", "--cursor", "mine", "--since", "0", "--json"]).1).len(), 7);
    // a second cursor is independent, and starts at today's end
    assert!(run(&["events", "--cursor", "other", "--json"]).1.is_empty());
    assert_eq!(std::fs::read_to_string(home.join("p/cursors/other")).unwrap(), "7");
    for (argv, why) in [
        (vec!["events", "--cursor", "a/b"], "bad cursor name"),
        (vec!["events", "--commit", "3"], "--commit moves a cursor"),
        (vec!["events", "--cursor", "mine", "--commit", "x"], "bad --commit"),
        (vec!["events", "--no-commit"], "--no-commit goes with --cursor"),
        (vec!["events", "--since", "soon"], "bad --since"),
        (vec!["events", "--unread", "--follow"], "--unread"),
    ] {
        let (ok, _, err) = run(&argv);
        assert!(!ok && err.contains(why), "{argv:?}: {err}");
    }
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// `--follow` prints an event emitted after it started, commits its cursor as it prints, and
/// ends with exit 0 on SIGINT.
#[test]
fn events_follow_sees_an_event_emitted_after_it_started() {
    use std::io::{BufRead, BufReader};
    let (decoy, home) = (temp("follow-decoy"), temp("follow-home"));
    let _daemons = Daemons(home.clone());
    assert!(plain(&decoy, &home, &["emit", "before", "--create"], "").0);
    let mut ch = bare(&decoy, &home, &["events", "--follow", "--cursor", "f", "--name", "late.*", "--json"]).spawn().unwrap();
    // it is following once its cursor exists (created at the end: seq 1)
    let t = Instant::now();
    while !home.join("p/cursors/f").exists() && t.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(plain(&decoy, &home, &["emit", "other"], "").0);
    assert!(plain(&decoy, &home, &["emit", "late.one", r#"{"n":1}"#], "").0);
    let mut lines = BufReader::new(ch.stdout.take().unwrap()).lines();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for l in lines.by_ref().map_while(Result::ok) {
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    let first: serde_json::Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(10)).expect("the followed event")).unwrap();
    assert_eq!((first["seq"].as_u64(), first["kind"].as_str(), &first["value"]["n"]), (Some(3), Some("late.one"), &serde_json::json!(1)));
    assert!(plain(&decoy, &home, &["emit", "late.two"], "").0);
    let second: serde_json::Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(10)).expect("the second event")).unwrap();
    assert_eq!(second["seq"].as_u64(), Some(4));
    let t = Instant::now();
    while std::fs::read_to_string(home.join("p/cursors/f")).unwrap_or_default() != "4" && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_to_string(home.join("p/cursors/f")).unwrap(), "4", "committed as it printed");
    unsafe { libc_kill(ch.id() as i32, 2) };
    let st = ch.wait().unwrap();
    assert_eq!(st.code(), Some(0), "ctrl-c ends a follow cleanly: {st:?}");
    // a follower whose reader has gone ends too, without an event to trip over
    let mut ch = bare(&decoy, &home, &["events", "--follow", "--json"]).spawn().unwrap();
    drop(ch.stdout.take());
    let t = Instant::now();
    let done = loop {
        if let Some(s) = ch.try_wait().unwrap() {
            break Some(s);
        }
        if t.elapsed() > Duration::from_secs(10) {
            let _ = ch.kill();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(done.and_then(|s| s.code()), Some(0), "a closed stdout ends a follow");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

extern "C" {
    #[link_name = "kill"]
    fn libc_kill(pid: i32, sig: i32) -> i32;
}

/// `margin act` appends the action's event and prints its seq; a refusal exits 1 with the
/// reason. `margin select` exits 1 on a refusal too (it used to exit 0 and only log).
#[test]
fn act_and_select_exit_nonzero_when_they_refuse() {
    let (decoy, home) = (temp("act-decoy"), temp("act-home"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str], stdin: &str| plain(&decoy, &home, argv, stdin);
    let doc = r#"{"title":"Reviews","blocks":[{"type":"table","id":"pr","columns":[{"key":"title"}],"children":[
      {"type":"tr","id":"pr-1","target":"https://example.com/1","cells":{"title":"One"}}]},{"type":"todo","id":"t1","text":"a step"}]}"#;
    assert!(run(&["new", "reviews"], doc).0);
    assert!(run(&["owner", "add", "reviews", "--board", "reviews", "--owns", "pr"], "").0);
    let (ok, out, err) = run(&["act", "reviews", "pr-1", "open"], "");
    assert!(ok && out == "1\n", "{out}{err}");
    let (_, out, _) = run(&["events", "--name", "reviews.*", "--json"], "");
    let e = &json_lines(&out)[0];
    assert_eq!(
        (e["kind"].as_str(), e["id"].as_str(), e["by"].as_str(), e["via"].as_str()),
        (Some("reviews.open"), Some("pr-1"), Some("you"), Some("act"))
    );
    assert_eq!(e["value"], serde_json::json!({"cells": {"title": "One"}, "target": "https://example.com/1"}));
    for (argv, why) in [
        (vec!["act", "reviews", "pr-9", "open"], "no component \"pr-9\""),
        (vec!["act", "review", "pr-1", "open"], "did you mean \"reviews\""),
        (vec!["act", "reviews", "pr-1"], "missing <action>"),
    ] {
        let (ok, out, err) = run(&argv, "");
        assert!(!ok && out.is_empty() && err.starts_with("margin act: ") && err.contains(why), "{argv:?}: {err}");
    }
    // select: a content-changing verb on an owned row is still refused, and now says so
    let (ok, _, err) = run(&["select", "mg:pin/reviews.pr-1"], "");
    assert!(!ok && err.contains("is kept current by owner `reviews`"), "{err}");
    let (ok, _, err) = run(&["select", "mg:pick/reviews.t1=x"], "");
    assert!(!ok && err.contains("t1 is a todo"), "{err}");
    let (ok, _, err) = run(&["select", "mg:todo/reviews.t1=next"], "");
    assert!(ok, "{err}");
    assert!(run(&["owner", "rm", "reviews"], "").0);
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// Run one to its end and give its exit code: (code, stdout, stderr).
fn coded(decoy: &Path, home: &Path, argv: &[&str], stdin: &str) -> (i32, String, String) {
    let mut ch = bare(decoy, home, argv).spawn().unwrap();
    common::feed(&mut ch, stdin);
    let o = ch.wait_with_output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

fn wait_for(what: &str, secs: u64, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(secs), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// The queries an outside tool reads margin through: JSON on stdout, and exit code 3 for
/// "not there" apart from 1 for "refused".
/// A reference that points at nothing is said by the write that made it, with the id it was
/// probably meant to be; the id lists need no JSON; a section's words are its title; a
/// suggestion can be the option's number.
#[test]
fn a_reference_to_nothing_is_said_and_the_plain_spellings_work() {
    let (decoy, home) = (temp("refs-decoy"), temp("refs-home"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str]| coded(&decoy, &home, argv, "");
    let quiet = |argv: &[&str]| {
        let (code, _, err) = run(argv);
        assert_eq!((code, err.as_str()), (0, ""), "{argv:?}");
    };
    let says = |argv: &[&str], want: &[&str]| {
        let (code, _, err) = run(argv);
        assert_eq!(code, 0, "{argv:?}: {err}");
        assert_eq!(err.lines().count(), 1, "{argv:?}: {err}");
        for w in want {
            assert!(err.contains(w), "{argv:?}: {err}");
        }
    };
    let field = |id: &str, f: &str| {
        let v: serde_json::Value = serde_json::from_str(&run(&["show", "plan", id, "--json"]).1).unwrap();
        v["block"][f].clone()
    };
    quiet(&["new", "plan", "--title", "T"]);
    quiet(&["add", "plan", "-", "section", "now", "Right", "now"]);
    assert_eq!(field("now", "title"), "Right now");
    quiet(&["add", "plan", "now", "claim", "A1", "it holds"]);
    quiet(&["add", "plan", "now", "todo", "t1", "one"]);
    quiet(&["add", "plan", "now", "todo", "t2", "two", "after=t1", "rests_on=A1"]);
    quiet(&["add", "plan", "now", "todo", "t3", "three", "after=t1,t2"]);
    assert_eq!(
        (field("t2", "after"), field("t2", "rests_on"), field("t3", "after")),
        ("t1".into(), serde_json::json!(["A1"]), serde_json::json!(["t1", "t2"]))
    );
    says(&["add", "plan", "now", "todo", "t4", "four", "rests_on=A2"], &["t4 rests_on \"A2\"", "did you mean A1?"]);
    says(&["set", "plan", "t3", "after=tt2"], &["t3 after \"tt2\"", "did you mean t2?"]);
    says(&["add", "plan", "now", "progress", "p", "of=nwo"], &["p of \"nwo\"", "did you mean now?"]);
    // one command ticks a step and starts the next
    quiet(&["set", "plan", "t1", "status=done", "t2", "status=doing", "note=on it"]);
    assert_eq!(field("t2", "note"), "on it");
    assert!(run(&["show", "plan"]).1.contains("t2 [doing]"));
    assert_eq!(run(&["set", "plan", "t1", "status=done", "t9", "status=doing"]).0, 3);
    assert_eq!(run(&["set", "plan", "t1", "status=done", "t2"]).0, 1);
    // said once, by the write that made it; and a finished step taken off is no mistake
    quiet(&["set", "plan", "t1", "text=uno"]);
    quiet(&["rm", "plan", "t1"]);
    quiet(&["ask", "plan", "Q1", "Which?", "red", "blue", "--suggest", "2"]);
    assert_eq!(field("Q1", "suggest"), "blue");
    let (code, _, err) = run(&["ask", "plan", "Q2", "Which?", "red", "blue", "--suggest", "3"]);
    assert!(code == 1 && err.contains("red · blue"), "{err}");
}

/// A store file cut off mid-write by something other than margin (a full disk, a copy) is named
/// by every command that would read it; none of them prints a board as if nothing were done.
#[test]
fn a_damaged_store_file_is_named_and_never_read_as_empty() {
    let (decoy, home) = (temp("damage-decoy"), temp("damage-home"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str], stdin: &str| coded(&decoy, &home, argv, stdin);
    assert_eq!(run(&["new", "plan"], DOC).0, 0);
    assert_eq!(run(&["new", "other"], DOC).0, 0);
    assert_eq!(run(&["set", "plan", "t1", "status=done"], "").0, 0);
    let file = |name: &str| {
        let mut v: Vec<PathBuf> =
            std::fs::read_dir(&home).unwrap().flatten().map(|p| p.path().join("plan").join(name)).filter(|p| p.exists()).collect();
        v.pop().unwrap_or_else(|| panic!("no plan/{name} under {}", home.display()))
    };
    let state = file("state.json");
    let good = std::fs::read(&state).unwrap();
    std::fs::write(&state, "{\"decisions\": {\"t1").unwrap();
    for argv in [&["show", "plan"][..], &["show", "plan", "--json"], &["show", "plan", "--md"], &["show", "plan", "t1"], &["render", "plan"]] {
        let (code, out, err) = run(argv, "");
        assert_eq!((code, out.as_str()), (1, ""), "{argv:?}");
        assert!(err.contains("plan/state.json is damaged"), "{argv:?}: {err}");
    }
    let (_, out, _) = run(&["doctor"], "");
    assert!(out.contains("DAMAGED plan/state.json"), "{out}");
    std::fs::write(&state, good).unwrap();
    assert_eq!(run(&["show", "plan"], "").0, 0);

    std::fs::write(file("doc.json"), "{\"v\": 1, \"id").unwrap();
    let (code, out, err) = run(&["ls"], "");
    assert!(code == 1 && out.contains("other") && err.contains("plan/doc.json"), "{code} {out} {err}");
    let (_, out, _) = run(&["doctor"], "");
    assert!(out.contains("DAMAGED plan/doc.json") && !out.contains("other/"), "{out}");
}

#[test]
fn queries_are_json_and_not_found_is_exit_3() {
    let (decoy, home) = (temp("query-decoy"), temp("query-home"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str], stdin: &str| coded(&decoy, &home, argv, stdin);
    let json = |out: &str| -> serde_json::Value { serde_json::from_str(out).unwrap_or_else(|e| panic!("{e}: {out}")) };
    assert_eq!(run(&["new", "plan"], DOC).0, 0);
    assert_eq!(run(&["select", "mg:pick/plan.q1=y"], "").0, 0);
    let (code, out, _) = run(&["show", "plan", "--json"], "");
    let v = json(&out);
    assert_eq!(
        (code, v["doc"]["id"].as_str(), v["doc"]["rev"].as_u64(), v["state"]["decisions"]["q1"]["value"].as_str()),
        (0, Some("plan"), Some(1), Some("y"))
    );
    let (code, out, _) = run(&["show", "plan", "q1", "--json"], "");
    let v = json(&out);
    assert_eq!(
        (
            code,
            v["artifact"].as_str(),
            v["block"]["type"].as_str(),
            v["block"]["options"][1].as_str(),
            v["decision"]["value"].as_str(),
            v["decision"]["by"].as_str()
        ),
        (0, Some("plan"), Some("question"), Some("y"), Some("y"), Some("you"))
    );
    assert!(json(&run(&["show", "plan", "t1"], "").1)["decision"].is_null());
    let v = json(&run(&["ls", "--json"], "").1);
    assert_eq!((v["v"].as_u64(), v["artifacts"][0]["id"].as_str()), (Some(1), Some("plan")));
    assert_eq!(json(&run(&["handler", "ls", "--json"], "").1), serde_json::json!({"v": 1, "daemon": {"running": false, "pid": 0}, "handlers": []}));
    assert_eq!(json(&run(&["owner", "ls", "--json"], "").1), serde_json::json!({"v": 1, "owners": []}));
    assert_eq!(json_lines(&run(&["events", "--json", "--since", "0"], "").1)[0]["kind"], "pick");
    // not found: 3, with the message on stderr and nothing on stdout
    for argv in [
        vec!["show", "nope", "--json"],
        vec!["show", "plan", "zz", "--json"],
        vec!["act", "plan", "zz", "poke"],
        vec!["set", "plan", "zz", "text=x"],
        vec!["apply", "nope"],
        vec!["handler", "rm", "ghost"],
        vec!["handler", "set", "ghost", "--on", "x"],
        vec!["handler", "run", "ghost"],
        vec!["handler", "logs", "ghost"],
        vec!["owner", "rm", "ghost"],
        vec!["owner", "set", "ghost", "--owns", "x"],
        vec!["apply", "plan", "--as", "ghost"],
        vec!["events", "--cursor", "handler:ghost", "--no-commit"],
    ] {
        let (code, out, err) = run(&argv, r#"{"type":"todo","id":"t9","text":"x"}"#);
        assert!(code == 3 && out.is_empty() && err.starts_with("margin "), "{argv:?}: {code} {out}{err}");
    }
    // refused or invalid: 1
    for argv in [
        vec!["new", "plan"],
        vec!["emit", "bad name"],
        vec!["select", "mg:pick/plan.t1=x"],
        vec!["owner", "add", "o", "--board", "plan"],
        vec!["handler", "add", "h", "--", "true"],
    ] {
        let (code, _, err) = run(&argv, "");
        assert!(code == 1 && !err.is_empty(), "{argv:?}: {code} {err}");
    }
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// Datasets from the command line: registered once, appended to from anywhere, read by a board
/// that binds to them by name. New numbers change what the board draws and nothing about the
/// board: its revision stays where it was. A file the provider already writes is read in place.
#[test]
fn a_dataset_feeds_a_board_without_touching_its_revision() {
    let (decoy, home) = (temp("data-decoy"), temp("data-home"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str], stdin: &str| coded(&decoy, &home, argv, stdin);
    let json = |out: &str| -> serde_json::Value { serde_json::from_str(out).unwrap_or_else(|e| panic!("{e}: {out}")) };
    // create and change are separate; a write to an unregistered name is exit 3 with the fix
    let (code, _, err) = run(&["data", "append", "requests", "1"], "");
    assert!(code == 3 && err.contains("no dataset \"requests\" in project p: create it with margin data add requests"), "{code} {err}");
    assert_eq!(run(&["data", "set", "requests", "--cap", "5"], "").0, 3);
    assert_eq!(run(&["data", "add", "requests", "--cap", "50", "--expect-every", "1h"], "").0, 0);
    let (code, _, err) = run(&["data", "add", "requests"], "");
    assert!(code == 1 && err.contains("exists: change it with margin data set requests"), "{err}");
    let (code, _, err) = run(&["data", "append", "request", "1"], "");
    assert!(code == 3 && err.contains("(did you mean \"requests\"?)"), "{err}");
    assert_eq!(run(&["data", "set", "requests", "--cap", "40"], "").0, 0);
    assert_eq!(run(&["data", "add", "prs"], "").0, 0);
    assert_eq!(
        run(
            &["data", "put", "prs"],
            r#"[{"id": 12, "title": "Cache the layout"}, {"id": 14, "title": "Fix the flaky test", "target": "https://example.com/14"}]"#
        )
        .0,
        0
    );
    for (i, rps) in [70, 71, 90].iter().enumerate() {
        assert_eq!(run(&["data", "append", "requests", &format!(r#"{{"t": {}, "rps": {rps}}}"#, 1000 + i)], "").0, 0);
    }
    assert_eq!(run(&["data", "append", "requests", "-"], "{\"t\": 1003, \"rps\": 60}\n{\"t\": 1004, \"rps\": 61}\n").0, 0);
    for bad in [
        vec!["data", "append", "requests", "words"],
        vec!["data", "append", "requests"],
        vec!["data", "put", "requests"],
        vec!["data", "add", "bad name"],
        vec!["data", "show", "requests", "--cap", "3"],
    ] {
        let stdin = if bad[1] == "put" { "[\"text\"]" } else { "" };
        let (code, out, err) = run(&bad, stdin);
        assert!(code == 1 && out.is_empty() && !err.is_empty(), "{bad:?}: {code} {out}{err}");
    }
    let (_, out, _) = run(&["data", "show", "requests", "--last", "2"], "");
    assert_eq!(out, "{\"t\":1003,\"rps\":60}\n{\"t\":1004,\"rps\":61}\n");
    let v = json(&run(&["data", "show", "requests", "--last", "1", "--json"], "").1);
    assert_eq!(
        (v["records"][0]["rps"].as_u64(), v["cap"].as_u64(), v["external"].as_bool(), v["stale"].as_bool()),
        (Some(61), Some(40), Some(false), Some(false))
    );
    let v = json(&run(&["data", "ls", "--json"], "").1);
    assert_eq!(
        (v["datasets"][0]["name"].as_str(), v["datasets"][1]["name"].as_str(), v["datasets"][1]["expect_every"].as_f64()),
        (Some("prs"), Some("requests"), Some(3600.0))
    );
    // a board bound to both
    let board = r#"{"title": "Board", "actions": [{"key": "p", "name": "poke"}], "blocks": [
        {"type": "plot", "id": "load", "kind": "spark", "data": "requests", "y": ["rps"], "last": 3},
        {"type": "table", "id": "pr", "rows": "prs", "key": "id", "columns": [{"key": "id", "title": "PR"}, {"key": "title", "title": "Title"}]},
        {"type": "plot", "id": "gone", "data": "absent"}]}"#;
    assert_eq!(run(&["new", "board"], board).0, 0);
    let frame = |w: &str| run(&["render", "board", "--width", w, "--height", "14"], "").1;
    let one = frame("60");
    assert!(one.contains("rps") && one.contains("█▁▁") && one.contains("12 Cache the layout") && one.contains("14 Fix the flaky test"), "{one}");
    assert!(one.contains("no dataset \"absent\" (margin data add absent)"), "{one}");
    // new numbers, one record gone: another frame, the same revision
    assert_eq!(run(&["data", "append", "requests", r#"{"t": 1005, "rps": 99}"#], "").0, 0);
    assert_eq!(run(&["data", "put", "prs"], r#"{"id": 14, "title": "Fix the flaky test", "target": "https://example.com/14"}"#).0, 0);
    let two = frame("60");
    assert!(two.contains("▁▁█") && !two.contains("Cache the layout") && two.contains("14 Fix the flaky test"), "{two}");
    let v = json(&run(&["show", "board", "--json"], "").1);
    assert_eq!(v["doc"]["rev"].as_u64(), Some(1), "a dataset changing is not the board changing");
    assert!(v["doc"]["blocks"][1].get("children").is_none(), "the rows are never written into the document");
    // a row from a dataset takes actions, and the event carries the record
    let (code, _, err) = run(&["act", "board", "pr-14", "open"], "");
    assert_eq!(code, 0, "{err}");
    let ev = json_lines(&run(&["events", "--json", "--name", "board.open", "--since", "0"], "").1);
    assert_eq!(
        (ev[0]["id"].as_str(), ev[0]["value"]["cells"]["title"].as_str(), ev[0]["value"]["target"].as_str()),
        (Some("pr-14"), Some("Fix the flaky test"), Some("https://example.com/14"))
    );
    assert_eq!(run(&["act", "board", "pr-12", "open"], "").0, 3, "the record that went is no row");
    // a file its provider writes, registered by a relative path: read where it is, never written
    std::fs::write(decoy.join("metrics.csv"), "t,rps\n1,5\n2,50\n3,5\n").unwrap();
    assert_eq!(run(&["data", "add", "metrics", "--file", "metrics.csv"], "").0, 0);
    let v = json(&run(&["data", "show", "metrics", "--json"], "").1);
    assert_eq!(
        (v["path"].as_str().map(|p| std::path::Path::new(p).is_absolute()), v["external"].as_bool(), v["records"][1]["rps"].as_f64()),
        (Some(true), Some(true), Some(50.0))
    );
    let (code, _, err) = run(&["data", "append", "metrics", "1"], "");
    assert!(code == 1 && err.contains("margin reads it and never writes it"), "{err}");
    assert_eq!(std::fs::read_to_string(decoy.join("metrics.csv")).unwrap(), "t,rps\n1,5\n2,50\n3,5\n");
    assert_eq!(run(&["set", "board", "load", "data=metrics"], "").0, 0);
    assert!(frame("60").contains("▁█▁"), "{}", frame("60"));
    // an owner's dataset takes writes only as that owner
    assert_eq!(run(&["owner", "add", "probe", "--board", "board", "--owns", "probe"], "").0, 0);
    assert_eq!(run(&["data", "set", "requests", "--owner", "probe"], "").0, 0);
    let (code, _, err) = run(&["data", "append", "requests", "1"], "");
    assert!(code == 1 && err.contains("margin data append requests --as probe"), "{err}");
    assert_eq!(run(&["data", "append", "requests", "1", "--as", "probe"], "").0, 0);
    // overdue: ls says so, and the bound plot is marked
    assert_eq!(run(&["data", "set", "prs", "--expect-every", "1s"], "").0, 0);
    wait_for("prs to be overdue", 10, || run(&["data", "ls"], "").1.contains("STALE: last updated"));
    assert!(frame("90").contains("◷ stale · last updated"), "{}", frame("90"));
    let (code, out, _) = run(&["data", "rm", "prs"], "");
    assert!(code == 0 && out.contains("its records are kept in"), "{out}");
    assert!(frame("60").contains("no dataset \"prs\" (margin data add prs)"));
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// Owners from the command line: add and set are separate, the owner writes with `apply --as`
/// and nobody else does, `owner ls` shows the last write and says when it is overdue, and the
/// person's action on an owned row still reaches the log.
#[test]
fn an_outside_owner_registers_writes_and_goes_stale() {
    let (decoy, home) = (temp("owner-decoy"), temp("owner-home"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str], stdin: &str| coded(&decoy, &home, argv, stdin);
    assert_eq!(run(&["new", "runs"], r#"{"title":"Runs","actions":[{"key":"X","name":"cancel"}],"blocks":[{"type":"section","id":"run","title":"Running"},{"type":"text","id":"note","text":"mine"}]}"#).0, 0);
    let (code, out, _) = run(&["owner", "add", "queue", "--board", "runs", "--owns", "run"], "");
    assert!(code == 0 && out.trim() == "owner queue: owns \"run\" in runs; it writes with: margin apply runs --as queue", "{out}");
    let (code, _, err) = run(&["owner", "add", "queue", "--board", "runs", "--owns", "x"], "");
    assert!(code == 1 && err.contains("exists: change it with margin owner set queue"), "{err}");
    assert_eq!(run(&["owner", "add", "typo", "--board", "rnus", "--owns", "x"], "").0, 3, "the board must exist");
    let (code, _, err) = run(&["owner", "add", "two", "--board", "runs", "--owns", "run-a"], "");
    assert!(code == 1 && err.contains("overlaps owner queue"), "{err}");
    // the owner writes; anyone else is refused; outside its prefix it is refused
    let row = r#"{"type":"row","id":"run-1","text":"sim A","parent":"run"}"#;
    let (code, out, err) = run(&["apply", "runs", "--as", "queue"], row);
    // the rev it prints is the board's (its layout's), which an owner's write does not move
    assert!(code == 0 && out.trim() == "runs rev 1", "{out}{err}");
    let (code, _, err) = run(&["set", "runs", "run-1", "text=mine"], "");
    assert!(code == 1 && err.contains("belongs to owner `queue`") && err.contains("margin apply runs --as queue"), "{err}");
    let (code, _, err) = run(&["apply", "runs", "--as", "queue"], r#"{"op":"set","id":"note","fields":{"text":"theirs"}}"#);
    assert!(code == 1 && err.contains("owner queue may only write the ids run and run-…"), "{err}");
    let (code, _, err) = run(&["apply", "runs", "--as", "queue"], r#"{"title":"x","blocks":[]}"#);
    assert!(code == 1 && err.contains("not a whole document"), "{err}");
    assert_eq!(run(&["set", "runs", "note", "text=still mine"], "").0, 0);
    let v: serde_json::Value = serde_json::from_str(&run(&["show", "runs", "--json"], "").1).unwrap();
    // the layout's write moved the board's rev; the owner's moved its own, and its row is composed in
    assert_eq!((v["doc"]["rev"].as_u64(), v["doc"]["blocks"][0]["children"][0]["text"].as_str()), (Some(2), Some("sim A")));
    assert!(v["doc"]["owned"]["owner:queue"]["rev"].as_u64() >= Some(1), "{}", v["doc"]["owned"]);
    // an action on the owned row is an event, snapshot and all
    let (code, out, _) = run(&["act", "runs", "run-1", "cancel"], "");
    assert_eq!(code, 0, "{out}");
    let e = &json_lines(&run(&["events", "--name", "runs.cancel", "--json"], "").1)[0];
    assert_eq!((e["id"].as_str(), e["value"]["text"].as_str()), (Some("run-1"), Some("sim A")));
    // staleness: fresh after a write, overdue once the expectation has passed. The owner's last
    // write is its file's mtime, put an hour back here rather than slept past: with `1s` and a
    // sleep, the checks after the write below raced the clock, and under load the owner went
    // stale again before `owner ls` ran
    let (_, out, _) = run(&["owner", "ls"], "");
    assert!(out.contains("queue") && out.contains("runs/run") && out.contains("wrote ") && !out.contains("STALE"), "{out}");
    let (code, out, _) = run(&["owner", "set", "queue", "--expect-every", "10m"], "");
    assert!(code == 0 && out.contains("expected every 10m"), "{out}");
    let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::options().write(true).open(home.join("p/runs/owned/owner.queue.json")).unwrap().set_modified(hour_ago).unwrap();
    let (_, out, _) = run(&["owner", "ls"], "");
    assert!(out.contains("STALE: last updated 1h ago") && out.contains("expected every 10m"), "{out}");
    let v: serde_json::Value = serde_json::from_str(&run(&["owner", "ls", "--json"], "").1).unwrap();
    assert_eq!(
        (v["owners"][0]["name"].as_str(), v["owners"][0]["stale"].as_bool(), v["owners"][0]["expect_every"].as_f64()),
        (Some("queue"), Some(true), Some(600.0))
    );
    // the board draws it: a mark on the owner's rows and the reason on the first
    let (_, out, _) = run(&["render", "runs", "--width", "100"], "");
    assert!(out.contains("stale") && out.contains("expected every 10m"), "{out}");
    // the same write again changes nothing and still counts as a write
    let (code, out, _) = run(&["apply", "runs", "--as", "queue"], row);
    assert!(code == 0 && out.trim() == "runs rev 2", "{out}");
    assert!(!run(&["owner", "ls"], "").1.contains("STALE"));
    assert!(!run(&["render", "runs", "--width", "100"], "").1.contains("stale"));
    // a whole document is a layout write: the owner's row stays whether the document carries
    // it or not, and the command says so; a new row in the owner's prefix is refused
    let whole = r#"{"title":"Runs","blocks":[{"type":"section","id":"run","title":"Running"},{"type":"text","id":"note","text":"rewritten"}]}"#;
    let (code, out, err) = run(&["apply", "runs"], whole);
    assert!(code == 0 && out.trim() == "runs rev 3", "{out}{err}");
    // two: the section `run` is in the owner's prefix too
    assert_eq!(err.trim(), "kept 2 rows owned by queue: a whole-document apply does not replace them");
    let v: serde_json::Value = serde_json::from_str(&run(&["show", "runs", "--json"], "").1).unwrap();
    assert_eq!((v["doc"]["blocks"][0]["children"][0]["text"].as_str(), v["doc"]["blocks"][1]["text"].as_str()), (Some("sim A"), Some("rewritten")));
    let (code, _, err) = run(
        &["apply", "runs"],
        &whole.replace(r#""title":"Running"}"#, r#""title":"Running","children":[{"type":"row","id":"run-9","text":"new"}]}"#),
    );
    assert!(code == 1 && err.contains("\"run-9\" belongs to owner `queue`"), "{err}");
    let (code, out, _) = run(&["owner", "rm", "queue"], "");
    assert!(code == 0 && out.contains("its rows stay in runs, unowned"), "{out}");
    assert_eq!(run(&["set", "runs", "run-1", "text=mine now"], "").0, 0);
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// The handler registry from the command line: add creates and refuses a second time, set
/// changes only what it is given and refuses a missing name, `run --events --dry-run` shows what
/// a run would commit and writes nothing, and rm forgets the cursor.
#[test]
fn handlers_register_change_and_dry_run() {
    let (decoy, home) = (temp("handler-decoy"), temp("handler-home"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str], stdin: &str| coded(&decoy, &home, argv, stdin);
    assert_eq!(run(&["new", "board"], "").0, 0);
    let script = decoy.join("h.sh");
    std::fs::write(&script, "#!/bin/sh\nn=$(wc -l)\necho \"{\\\"type\\\":\\\"text\\\",\\\"id\\\":\\\"h-1\\\",\\\"text\\\":\\\"saw $n\\\"}\"\necho '{\"emit\":\"board.done\",\"value\":1}'\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    // registered paused-free; the daemon it starts is stopped at the end of this test by `rm`
    let (code, out, err) =
        run(&["handler", "add", "h", "--on", "board.*", "--on", "x", "--board", "board", "--owns", "h", "--retries", "0", "--", "./h.sh"], "");
    assert!(code == 0 && out.starts_with("handler h: on board.* x → ./h.sh (writes board, owns \"h\")"), "{out}{err}");
    let (code, _, err) = run(&["handler", "add", "h", "--on", "y", "--", "true"], "");
    assert!(code == 1 && err.contains("handler \"h\" exists: change it with margin handler set h"), "{err}");
    for (argv, why) in [
        (vec!["handler", "add", "n", "--", "true"], "needs the events"),
        (vec!["handler", "add", "n", "--on", "x"], "no command"),
        (vec!["handler", "add", "n", "--on", "x", "--board", "board", "--", "true"], "--board needs the id prefix"),
        (vec!["handler", "add", "n", "--on", "x", "--board", "board", "--owns", "h-x", "--", "true"], "overlaps handler h"),
        (vec!["handler", "add", "n", "--on", "x", "--timeout", "soon", "--", "true"], "bad --timeout"),
        (vec!["handler", "frob"], "unknown handler command"),
    ] {
        let (code, _, err) = run(&argv, "");
        assert!(code == 1 && err.contains(why), "{argv:?}: {err}");
    }
    assert_eq!(run(&["handler", "add", "n", "--on", "x", "--board", "baord", "--owns", "n", "--", "true"], "").0, 3);
    // set: only what is passed changes
    let (code, out, _) = run(&["handler", "set", "h", "--on", "board.go", "--timeout", "5s"], "");
    assert!(code == 0 && out.starts_with("handler h: on board.go → ./h.sh"), "{out}");
    let v: serde_json::Value = serde_json::from_str(&run(&["handler", "ls", "--json"], "").1).unwrap();
    let h = &v["handlers"][0];
    assert_eq!(
        (h["name"].as_str(), &h["on"], &h["cmd"], h["board"].as_str(), h["owns"].as_str(), h["pending"].as_u64(), h["cursor"].as_u64()),
        (Some("h"), &serde_json::json!(["board.go"]), &serde_json::json!(["./h.sh"]), Some("board"), Some("h"), Some(0), Some(0))
    );
    let (_, out, _) = run(&["handler", "ls"], "");
    assert!(out.contains("daemon: running") && out.contains("on board.go") && out.contains("board/h") && out.contains("waiting 0"), "{out}");
    // a dry run on events from a file: prints, writes nothing
    let evs = decoy.join("evs.jsonl");
    std::fs::write(&evs, "{\"v\":1,\"seq\":41,\"at\":\"2026-11-10T10:00:00Z\",\"artifact\":\"board\",\"id\":\"\",\"kind\":\"board.go\",\"value\":null,\"by\":\"you\",\"via\":\"emit\"}\n{\"v\":1,\"seq\":42,\"at\":\"2026-11-10T10:00:01Z\",\"artifact\":\"board\",\"id\":\"\",\"kind\":\"board.go\",\"value\":null,\"by\":\"you\",\"via\":\"emit\"}\n").unwrap();
    let (code, out, err) = run(&["handler", "run", "h", "--events", &evs.display().to_string(), "--dry-run"], "");
    assert!(code == 0, "{out}{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("given  {") && lines[1].starts_with("given  {"), "{out}");
    assert_eq!(&lines[2..], [r#"would  {"type":"text","id":"h-1","text":"saw 2"}"#, r#"would  {"emit":"board.done","value":1}"#], "{out}");
    let (_, out, _) = run(&["show", "board"], "");
    assert!(out.contains("rev 1") && !out.contains("h-1"), "{out}");
    assert!(run(&["events", "--name", "board.done", "--json"], "").1.is_empty());
    // the same run for real: it commits, as the handler, and leaves the cursor (events came from a file)
    let (code, out, err) = run(&["handler", "run", "h", "--events", &evs.display().to_string()], "");
    // (the board's rev is its layout's: the handler's write moves the handler's own)
    assert!(code == 0 && out.contains("board") && out.contains("rev 1") && out.contains("emitted board.done"), "{out}{err}");
    let shown: serde_json::Value = serde_json::from_str(&run(&["show", "board", "--json"], "").1).unwrap();
    assert!(
        shown["doc"]["rev"] == 1 && shown["doc"]["owned"]["handler:h"]["rev"].as_u64() >= Some(1) && shown.to_string().contains("saw 2"),
        "{shown}"
    );
    let e = &json_lines(&run(&["events", "--name", "board.done", "--json"], "").1)[0];
    assert_eq!((e["by"].as_str(), e["via"].as_str(), e["artifact"].as_str()), (Some("handler:h"), Some("handler"), Some("board")));
    assert_eq!(std::fs::read_to_string(home.join("p/cursors/handler.h")).unwrap(), "0");
    // what waits for it is readable through its cursor, and only readable
    let (code, out, _) = run(&["events", "--cursor", "handler:h", "--no-commit", "--name", "*", "--json"], "");
    assert!(code == 0 && json_lines(&out).len() == 1, "{out}");
    let (code, _, err) = run(&["events", "--cursor", "handler:h"], "");
    assert!(code == 1 && err.contains("read it with --no-commit"), "{err}");
    // pause, resume, rm
    assert!(run(&["handler", "pause", "h"], "").1.contains("paused handler h"));
    assert!(run(&["handler", "ls"], "").1.contains("paused"));
    assert!(run(&["handler", "resume", "h"], "").1.contains("resumed handler h"));
    let (code, out, _) = run(&["handler", "rm", "h"], "");
    assert!(code == 0 && out.contains("removed handler h; what it wrote stays in board, unowned"), "{out}");
    assert!(!home.join("p/cursors/handler.h").exists());
    wait_for("the daemon to leave with its last handler", 10, || !home.join("p/daemon.pid").exists());
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// `margin daemon install` writes a per-project systemd user unit where it is told to, prints
/// the line that enables it, and runs nothing; uninstall removes it; status says how the daemon
/// comes back after a reboot.
#[test]
fn daemon_install_writes_a_unit_and_status_says_how_it_comes_back() {
    let (decoy, home) = (temp("unit-decoy"), temp("unit-home"));
    let _daemons = Daemons(home.clone());
    let units = decoy.join("units");
    let run = |argv: &[&str]| coded(&decoy, &home, argv, "");
    let (code, out, _) = run(&["daemon", "status", "--unit-dir", &units.display().to_string()]);
    assert!(
        code == 0
            && out.contains("daemon: not running for project p")
            && out.contains("after a reboot: no unit (margin daemon install)")
            && out.contains("handlers: none"),
        "{out}"
    );
    let (code, out, err) = run(&["daemon", "install", "--unit-dir", &units.display().to_string()]);
    assert!(code == 0, "{out}{err}");
    let unit = std::fs::read_to_string(units.join("margin-p.service")).unwrap();
    assert!(unit.contains(&format!("ExecStart={BIN} daemon --stay --project p --home {}", home.display())), "{unit}");
    assert!(unit.contains("Restart=on-failure") && unit.contains("WantedBy=default.target") && unit.contains("Environment=PATH="), "{unit}");
    assert!(
        out.contains("wrote ")
            && (out.contains("systemctl --user daemon-reload && systemctl --user enable --now margin-p.service")
                || out.contains("systemd is not running here")),
        "{out}"
    );
    let (_, out, _) = run(&["daemon", "status", "--unit-dir", &units.display().to_string()]);
    assert!(out.contains("the unit margin-p.service is installed but not enabled"), "{out}");
    // enabled is the symlink systemctl makes
    std::fs::create_dir_all(units.join("default.target.wants")).unwrap();
    std::fs::write(units.join("default.target.wants/margin-p.service"), "").unwrap();
    let v: serde_json::Value = serde_json::from_str(&run(&["daemon", "status", "--json", "--unit-dir", &units.display().to_string()]).1).unwrap();
    assert_eq!(v["unit"], serde_json::json!({"name": "margin-p.service", "installed": true, "enabled": true}));
    assert_eq!((v["running"].as_bool(), v["project"].as_str()), (Some(false), Some("p")));
    let (code, out, _) = run(&["daemon", "uninstall", "--unit-dir", &units.display().to_string()]);
    assert!(
        code == 0
            && out.contains("removed ")
            && out.contains("systemctl --user disable --now margin-p.service")
            && !units.join("margin-p.service").exists(),
        "{out}"
    );
    assert!(run(&["daemon", "uninstall", "--unit-dir", &units.display().to_string()]).1.contains("nothing to remove"));
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// The proof, with the real binary, a temp store and nothing of Claude in the environment: the
/// reviews example is created; its source, registered and watched by the lines its steps print,
/// keeps its rows current with nothing run by hand; an `open` on a row is an event the daemon
/// hands to the registered `open` handler, which opens that row's URL exactly once. The pane's
/// enter key does what `margin act` does here. A daemon stopped (cleanly, then by kill -9) loses nothing and repeats nothing.
#[test]
fn a_row_is_opened_by_the_registered_handler_through_the_daemon() {
    let has = |c: &str| Command::new(c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false);
    if !has("bash") || !has("jq") {
        eprintln!("skipped: bash or jq is not on PATH");
        return;
    }
    let (decoy, home) = (temp("proof-decoy"), temp("proof-home"));
    let _daemons = Daemons(home.clone());
    let opened = decoy.join("opened.txt");
    // every command carries MARGIN_DRY_OPEN: whichever of them starts the daemon hands it on,
    // and `margin handle open` then records the URL instead of starting a browser
    let run = |argv: &[&str], stdin: &str| {
        let mut ch = bare(&decoy, &home, argv).env("MARGIN_DRY_OPEN", &opened).env("MARGIN_WATCH_MIN_EVERY", "0.1s").spawn().unwrap();
        common::feed(&mut ch, stdin);
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let ok = |argv: &[&str], stdin: &str| {
        let (code, out, err) = run(argv, stdin);
        assert_eq!(code, 0, "margin {argv:?}: {out}{err}");
        out
    };
    let opens = || std::fs::read_to_string(&opened).unwrap_or_default().lines().map(String::from).collect::<Vec<_>>();
    let cursor = |name: &str| std::fs::read_to_string(home.join(format!("p/cursors/handler.{name}"))).ok().and_then(|s| s.trim().parse::<u64>().ok());
    let daemon_pid = || std::fs::read_to_string(home.join("p/daemon.pid")).ok().and_then(|s| s.trim().parse::<i32>().ok());

    // the example's own steps: the board, the source and its data, the lines that register and
    // watch it (with intervals a test can wait for), and the open handler
    let (_, board, steps) = run(&["example", "reviews"], "");
    assert_eq!(ok(&["new", "reviews"], &board).trim(), "reviews rev 1");
    std::fs::write(decoy.join("reviews.source.sh"), ok(&["example", "reviews", "--script"], "")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(decoy.join("reviews.source.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let data = ok(&["example", "reviews", "--data"], "");
    std::fs::write(decoy.join("reviews.data.json"), &data).unwrap();
    for needle in [
        "margin owner add reviews --board reviews --owns pr",
        "margin source add reviews --every 5m -- ./reviews.source.sh reviews.data.json",
        "margin watch add reviews sync reviews --after waiting --for never",
        "margin handler add open --on '*.open' -- margin handle open",
    ] {
        let line = steps.lines().find(|l| l.contains(needle)).unwrap_or_else(|| panic!("the steps don't print: {needle}\n{steps}"));
        let mut words: Vec<String> =
            line.trim_start_matches(['#', ' ']).split_whitespace().skip(1).map(|w| w.trim_matches('\'').to_string()).collect();
        match words[0].as_str() {
            "source" => words.splice(3..3, ["--min-every".to_string(), "0.1s".to_string()]).for_each(drop),
            "watch" => words.extend(["--every".to_string(), "0.3s".to_string()]),
            _ => {}
        }
        ok(&words.iter().map(String::as_str).collect::<Vec<_>>(), "");
    }
    wait_for("the daemon", 10, || daemon_pid().is_some());
    assert!(ok(&["handler", "ls"], "").contains("daemon: running"));
    wait_for("the first check", 15, || ok(&["show", "reviews", "sync", "--json"], "").contains("\"aside\": \"5 open\""));

    // the data gains a pull request: the next check puts its row on the board, as the owner's,
    // with nothing run by hand
    let mut prs: serde_json::Value = serde_json::from_str(&data).unwrap();
    prs.as_array_mut().unwrap().push(serde_json::json!({"number": 9001, "title": "A new one", "author": "ada", "url": "https://example.com/pulls/9001", "created_at": "2026-11-11T09:00:00Z", "body": "", "ci": []}));
    std::fs::write(decoy.join("reviews.data.json"), prs.to_string()).unwrap();
    wait_for("the next check", 15, || ok(&["show", "reviews", "sync", "--json"], "").contains("\"aside\": \"6 open\""));
    let show = ok(&["show", "reviews", "--json"], "");
    assert!(show.contains("pr-9001"), "{show}");
    assert!(std::fs::read_to_string(home.join("p/reviews/owned/owner.reviews.json")).unwrap().contains("pr-9001"), "the owner's row");
    assert!(opens().is_empty(), "a check opens nothing");

    // open the review under the cursor: an event, dispatched to the handler, opened once
    let first: u64 = ok(&["act", "reviews", "pr-4812", "open"], "").trim().parse().unwrap();
    wait_for("the open handler", 15, || cursor("open") == Some(first));
    assert_eq!(opens(), ["https://example.com/pulls/4812"]);
    let e = &json_lines(&ok(&["events", "--name", "reviews.open", "--json"], ""))[0];
    assert_eq!(
        (e["id"].as_str(), e["by"].as_str(), e["via"].as_str(), e["value"]["target"].as_str()),
        (Some("pr-4812"), Some("you"), Some("act"), Some("https://example.com/pulls/4812"))
    );
    // a second act is a second event: it opens again
    let second: u64 = ok(&["act", "reviews", "pr-4812", "open"], "").trim().parse().unwrap();
    wait_for("the second open", 15, || cursor("open") == Some(second));
    assert_eq!(opens(), ["https://example.com/pulls/4812", "https://example.com/pulls/4812"]);
    // the selection route (a click, a Zellij double-click) is the same event
    let (code, _, err) = run(&["select", "mg:open/reviews.pr-4807"], "");
    assert_eq!(code, 0, "{err}");
    wait_for("the selected open", 15, || opens().len() == 3);
    assert_eq!(opens()[2], "https://example.com/pulls/4807");

    // a clean stop: SIGTERM. The handlers are recorded as stopped, not failed, and nothing reopens
    let pid = daemon_pid().unwrap();
    unsafe { libc_kill(pid, 15) };
    wait_for("the daemon to stop", 10, || daemon_pid().is_none());
    assert!(ok(&["daemon", "status", "--unit-dir", &decoy.join("units").display().to_string()], "").contains("daemon: not running"));
    let ls = ok(&["handler", "ls", "--json"], "");
    assert!(ls.contains("\"state\":\"stopped\"") && !ls.contains("\"last_outcome\":\"failed\""), "{ls}");
    // an event appended while it is down starts it again (a handler is registered), and is
    // delivered once; what was handled before the stop is not handled again
    let third: u64 = ok(&["act", "reviews", "pr-4795", "open"], "").trim().parse().unwrap();
    wait_for("the daemon to come back for the event", 15, || cursor("open") == Some(third));
    assert_eq!(opens().len(), 4, "{:?}", opens());
    assert_eq!(opens()[3], "https://example.com/pulls/4795");

    // an unclean stop: kill -9. No stale lock blocks the next daemon; the cursor is the memory
    let pid = daemon_pid().unwrap();
    unsafe { libc_kill(pid, 9) };
    wait_for("the killed daemon to be gone", 10, || unsafe { libc_kill(pid, 0) } != 0);
    let fourth: u64 = ok(&["act", "reviews", "pr-4780", "open"], "").trim().parse().unwrap();
    wait_for("a new daemon after the kill", 15, || cursor("open") == Some(fourth));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        opens(),
        [
            "https://example.com/pulls/4812",
            "https://example.com/pulls/4812",
            "https://example.com/pulls/4807",
            "https://example.com/pulls/4795",
            "https://example.com/pulls/4780"
        ],
        "each event opened exactly once, across a stop and a kill"
    );
    let status = ok(&["daemon", "status", "--unit-dir", &decoy.join("units").display().to_string()], "");
    assert!(
        status.contains("daemon: running for project p") && status.contains("open") && status.contains("waiting 0") && status.contains("ran "),
        "{status}"
    );

    // a row with nothing to open, and an action nobody declared, are refused where they are asked
    let (code, _, err) = run(&["act", "reviews", "note1", "open"], "");
    assert!(code == 1 && err.contains("has no target to open"), "{err}");
    ok(&["handler", "rm", "open"], "");
    ok(&["watch", "rm", "reviews", "sync"], "");
    wait_for("the daemon to leave with its last handler and watch", 10, || daemon_pid().is_none());
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// A Claude session ends (`margin claude hook end`, Claude Code's SessionEnd): its runtime files go and
/// the pane stops speaking of Claude, saying once when the session ended; the board, its events,
/// the session's cursor and its link stay. A new session started later, with nothing but the
/// store left (as after a reboot), is told the board exists.
#[test]
fn a_session_end_cleans_up_and_the_next_session_finds_the_board() {
    let (decoy, home, rt) = (temp("end-decoy"), temp("end-home"), temp("end-runtime"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str], stdin: &str| {
        let mut ch = bare(&decoy, &home, argv).env("XDG_RUNTIME_DIR", &rt).spawn().unwrap();
        common::feed(&mut ch, stdin);
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let hook = |kind: &str, session: &str, extra: &str| {
        run(&["claude", "hook", kind], &format!(r#"{{"cwd":"{}","session_id":"{session}"{extra}}}"#, decoy.display()))
    };
    assert_eq!(run(&["new", "plan"], DOC).0, 0);
    assert_eq!(run(&["claude", "link", "plan", "--session", "S1"], "").0, 0);
    assert_eq!(run(&["select", "mg:todo/plan.t1=next"], "").0, 0);
    let (code, out, _) = hook("prompt", "S1", "");
    assert!(code == 0 && out.contains("margin:"), "{out}");
    assert_eq!(hook("stop", "S1", "").0, 0);
    // a live, linked session: nothing says it ended
    let (_, frame, _) = run(&["render", "plan", "--width", "100"], "");
    assert!(!frame.contains("ended at"), "{frame}");
    // what a live session leaves in the runtime directory
    let rtm = rt.join("margin");
    std::fs::create_dir_all(&rtm).unwrap();
    for f in ["S1.json", "S1.rewake", "S1.woke", "other.json"] {
        std::fs::write(rtm.join(f), "{}").unwrap();
    }
    let (code, out, err) = hook("end", "S1", r#","reason":"prompt_input_exit""#);
    assert!(code == 0 && out.is_empty(), "{out}{err}");
    for f in ["S1.json", "S1.rewake", "S1.woke"] {
        assert!(!rtm.join(f).exists(), "{f} is the ended session's");
    }
    assert!(rtm.join("other.json").exists(), "another session's files are not touched");
    let act: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(home.join("p/activity/S1.json")).unwrap()).unwrap();
    assert_eq!((act["state"].as_str(), act["text"].as_str()), (Some("ended"), Some("prompt_input_exit")));
    // everything durable is where it was
    assert!(home.join("p/plan/doc.json").exists() && home.join("p/delivered/S1").exists());
    assert_eq!(json_lines(&run(&["events", "--json"], "").1).len(), 1);
    assert!(run(&["claude", "link", "--session", "S1"], "").1.starts_with("plan"), "the link stays: a resume takes it up");
    // the pane: no Claude wording, and one line saying when
    let (_, frame, _) = run(&["render", "plan", "--width", "100"], "");
    assert!(!frame.contains("Claude") && frame.contains("the session that kept this board ended at "), "{frame}");
    // a subagent ending is not the session ending
    assert_eq!(hook("stop", "S3", "").0, 0);
    assert_eq!(hook("end", "S3", r#","agent_id":"a1""#).0, 0);
    assert!(std::fs::read_to_string(home.join("p/activity/S3.json")).unwrap().contains("\"idle\""));
    // a reboot: the runtime directory is gone, only the store remains; a new session starts, in a
    // process of its own (here every hook runs under this test, which would read as a `/clear`)
    std::fs::remove_dir_all(&rt).unwrap();
    for f in std::fs::read_dir(home.join("p/links")).unwrap().flatten().map(|e| e.path()) {
        let mut l: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        l["proc"] = serde_json::Value::Null;
        std::fs::write(&f, l.to_string()).unwrap();
    }
    let (code, out, _) = hook("start", "S2", r#","source":"startup""#);
    assert!(code == 0 && out.contains("this project already has 1 board: plan") && out.contains("margin claude link <art>"), "{out}");
    assert_eq!(run(&["claude", "link", "plan", "--session", "S2"], "").0, 0);
    let (_, out, _) = hook("start", "S2", "");
    assert!(out.contains("plan") && out.contains("linked to this session"), "{out}");
    let (_, frame, _) = run(&["render", "plan", "--width", "100"], "");
    assert!(!frame.contains("ended at"), "a live session keeps it again: {frame}");
    // and the doctor has nothing stale to report in a store that went through all that
    let (code, out, _) = run(&["doctor"], "");
    assert!(code == 0 && !out.contains("stale "), "{out}");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// The `runs` example: a separate tool on margin's queries and hooks, with no margin daemon and
/// no handler. Three submissions run strictly one after another and each row moves Waiting →
/// Running → Finished; a cancel stops the running one and the next starts; a drop removes a
/// waiting one; the tool killed and started again loses nothing and repeats nothing.
#[test]
fn the_runs_example_is_an_outside_tool_that_runs_submissions_one_at_a_time() {
    let has = |c: &str, arg: &str| Command::new(c).arg(arg).output().map(|o| o.status.success()).unwrap_or(false);
    if !has("bash", "--version") || !has("jq", "--version") || !has("setsid", "--version") || !has("flock", "--version") {
        eprintln!("skipped: bash, jq, setsid or flock is not on PATH");
        return;
    }
    let (decoy, home) = (temp("runs-decoy"), temp("runs-home"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str], stdin: &str| coded(&decoy, &home, argv, stdin);
    let ok = |argv: &[&str], stdin: &str| {
        let (code, out, err) = run(argv, stdin);
        assert_eq!(code, 0, "margin {argv:?}: {out}{err}");
        out
    };
    let (_, board, steps) = run(&["example", "runs"], "");
    assert!(steps.contains("margin example runs --tool") && steps.contains("no margin daemon or handler is involved"), "{steps}");
    assert_eq!(ok(&["new", "runs"], &board).trim(), "runs rev 1");
    let script = decoy.join("runs.tool.sh");
    std::fs::write(&script, ok(&["example", "runs", "--tool"], "")).unwrap();
    let tool_log = decoy.join("tool.log");
    let start_tool = || {
        let log = std::fs::OpenOptions::new().create(true).append(true).open(&tool_log).unwrap();
        Command::new("bash")
            .arg(&script)
            .current_dir(&decoy)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &decoy)
            .env("MARGIN_HOME", &home)
            .env("MARGIN_PROJECT", "p")
            .env("MARGIN_BIN", BIN)
            .env("RUNS_DIR", decoy.join("state"))
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap()
    };
    let said = || std::fs::read_to_string(&tool_log).unwrap_or_default();
    // where each run's row is now: (running, waiting, finished), by block id
    let sections = || -> [Vec<serde_json::Value>; 3] {
        let v: serde_json::Value = serde_json::from_str(&run(&["show", "runs", "--json"], "").1).unwrap_or_default();
        let kids = |i: usize| v["doc"]["blocks"][i]["children"].as_array().cloned().unwrap_or_default();
        [kids(0), kids(1), kids(2)]
    };
    let place = |id: &str| -> &'static str {
        let s = sections();
        ["now", "wait", "done"].into_iter().zip(s.iter()).find(|(_, rows)| rows.iter().any(|r| r["id"] == id)).map(|(n, _)| n).unwrap_or("-")
    };
    let finished = |id: &str| sections()[2].iter().find(|r| r["id"] == id).cloned();
    let times = decoy.join("times");
    let submit = |label: &str, secs: &str| -> String {
        let cmd = format!(
            "echo \"start {label} $(date +%s%N)\" >> {t}; echo out-of-{label}; sleep {secs}; echo \"end {label} $(date +%s%N)\" >> {t}",
            t = times.display()
        );
        let v = serde_json::json!({"label": label, "cmd": ["sh", "-c", cmd]});
        format!("run-{}", ok(&["emit", "sim.requested", &v.to_string()], "").trim())
    };

    let mut tool = start_tool();
    wait_for("the tool to register and take its cursor", 15, || home.join("p/owners.json").exists() && home.join("p/cursors/runs-tool").exists());
    assert!(ok(&["owner", "ls"], "").contains("runs-tool") && ok(&["owner", "ls"], "").contains("runs/run"));

    // three short runs, submitted back to back
    let ids = [submit("a", "0.3"), submit("b", "0.3"), submit("c", "0.3")];
    let mut seen: Vec<Vec<&str>> = vec![Vec::new(); 3];
    let t = Instant::now();
    while sections()[2].len() < 3 {
        assert!(t.elapsed() < Duration::from_secs(30), "the three runs did not finish: {:?}\n{}", sections(), said());
        for (i, id) in ids.iter().enumerate() {
            let p = place(id);
            if p != "-" && seen[i].last() != Some(&p) {
                seen[i].push(p);
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    for (i, id) in ids.iter().enumerate() {
        seen[i].push(place(id));
        seen[i].dedup();
    }
    assert!(seen[0] == ["now", "done"] || seen[0] == ["wait", "now", "done"], "{seen:?}");
    assert_eq!(seen[1], ["wait", "now", "done"], "{seen:?}");
    assert_eq!(seen[2], ["wait", "now", "done"], "{seen:?}");
    // strictly one at a time: start a, end a, start b, end b, start c, end c, by the clock
    let lines: Vec<(String, String, u128)> = std::fs::read_to_string(&times)
        .unwrap()
        .lines()
        .map(|l| {
            let w: Vec<&str> = l.split(' ').collect();
            (w[0].to_string(), w[1].to_string(), w[2].parse().unwrap())
        })
        .collect();
    assert_eq!(lines.iter().map(|l| format!("{} {}", l.0, l.1)).collect::<Vec<_>>(), ["start a", "end a", "start b", "end b", "start c", "end c"]);
    assert!(lines.windows(2).all(|w| w[0].2 <= w[1].2), "{lines:?}");
    let row = finished(&ids[0]).unwrap();
    assert!(
        row["aside"].as_str().unwrap().starts_with("ok · 0.") && row["glyph"] == "done" && row["detail"].as_str().unwrap().contains("out-of-a"),
        "{row}"
    );
    let shown: serde_json::Value = serde_json::from_str(&run(&["show", "runs", "--json"], "").1).unwrap();
    assert!(shown["doc"]["owned"]["owner:runs-tool"]["rev"].as_u64() >= Some(1), "the rows are written as the owner: {}", shown["doc"]["owned"]);

    // cancel the running one, drop a waiting one
    let (long1, long2, never) = (submit("long1", "30"), submit("long2", "30"), submit("never", "0.1"));
    wait_for("long1 to run with two waiting", 15, || place(&long1) == "now" && place(&long2) == "wait" && place(&never) == "wait");
    let (code, _, err) = run(&["act", "runs", &never, "cancel"], "");
    assert!(code == 1 && err.contains("offers no action \"cancel\"; its actions: drop"), "a waiting row is dropped, not cancelled: {err}");
    ok(&["act", "runs", &never, "drop"], "");
    wait_for("the dropped run to leave the queue", 15, || place(&never) == "-");
    ok(&["act", "runs", &long1, "cancel"], "");
    wait_for("the cancelled run to finish and the next to start", 15, || place(&long1) == "done" && place(&long2) == "now");
    let row = finished(&long1).unwrap();
    assert!(row["aside"].as_str().unwrap().starts_with("cancelled · ") && row["glyph"] == "fail", "{row}");
    ok(&["act", "runs", &long2, "cancel"], "");
    wait_for("the second cancel", 15, || place(&long2) == "done" && sections()[0].is_empty());
    let log = std::fs::read_to_string(&times).unwrap();
    assert!(
        log.contains("start long1") && !log.contains("end long1") && !log.contains("never"),
        "cancelled runs never reached their end, the dropped one never ran: {log}"
    );

    // the tool dies; submissions made while it is down wait in the log, and its cursor is its memory
    tool.kill().unwrap();
    tool.wait().unwrap();
    let before = sections()[2].len();
    let (d, e) = (submit("d", "0.2"), submit("e", "0.2"));
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!((place(&d), place(&e)), ("-", "-"), "nobody is there to take them");
    let mut tool = start_tool();
    wait_for("the restarted tool to run what was submitted while it was down", 30, || place(&d) == "done" && place(&e) == "done");
    let done = sections()[2].clone();
    assert_eq!(done.len(), before + 2, "nothing lost, nothing run twice: {done:?}");
    let mut done_ids: Vec<String> = done.iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
    done_ids.sort();
    done_ids.dedup();
    assert_eq!(done_ids.len(), before + 2);
    let log = std::fs::read_to_string(&times).unwrap();
    assert_eq!((log.matches("start d ").count(), log.matches("start e ").count(), log.matches("start a ").count()), (1, 1, 1), "{log}");
    assert!(log.find("end d").unwrap() < log.find("start e").unwrap(), "still one at a time");
    // margin ran nothing for any of it
    assert!(!home.join("p/daemon.pid").exists() && !home.join("p/handlers.json").exists());
    assert!(!said().contains("margin "), "the tool hit no margin error: {}", said());
    tool.kill().unwrap();
    tool.wait().unwrap();
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// The feed runner is gone from the binary: `margin feed` is an unknown command, and neither
/// `margin --help`, the topic list nor any topic names a feed. One way keeps a board current.
#[test]
fn no_feed_command_and_no_help_that_mentions_one() {
    let (decoy, home) = (temp("nofeed-decoy"), temp("nofeed-home"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str]| plain(&decoy, &home, argv, "");
    for argv in [vec!["feed", "ls"], vec!["feed", "add", "f", "--every", "10s", "--", "true"], vec!["feed", "--help"]] {
        let (ok, out, err) = run(&argv);
        assert!(!ok && out.is_empty() && err.contains("unknown command \"feed\""), "{argv:?}: {out}{err}");
    }
    assert!(!home.join("p/feeds.json").exists() && !home.join("p/daemon.pid").exists());
    let (ok, help, _) = run(&["--help"]);
    assert!(ok && help.contains("margin handler") && help.contains("margin owner") && help.contains("margin data"), "{help}");
    let (ok, topics, _) = run(&["help"]);
    assert!(ok && topics.contains("handlers") && topics.contains("integrate") && topics.contains("dashboards"), "{topics}");
    // the topics, by the files they are built from
    let mut names: Vec<String> = std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skill/topics"))
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().strip_suffix(".md").map(String::from))
        .collect();
    names.sort();
    assert!(names.len() >= 9 && !names.iter().any(|n| n == "feeds"), "{names:?}");
    let mut texts = vec![
        ("margin --help".to_string(), help.clone()),
        ("margin help".to_string(), topics.clone()),
        ("margin claude skill".to_string(), run(&["claude", "skill"]).1),
        ("margin schema".to_string(), run(&["schema"]).1),
        ("margin daemon --help".to_string(), run(&["daemon", "--help"]).1),
    ];
    for n in &names {
        let (ok, text, err) = run(&["help", n]);
        assert!(ok && !text.is_empty(), "margin help {n}: {err}");
        texts.push((format!("margin help {n}"), text));
    }
    for (what, text) in &texts {
        for line in text.lines() {
            let words = line.to_lowercase();
            assert!(!words.split(|c: char| !c.is_alphanumeric()).any(|w| w == "feed" || w == "feeds"), "{what} mentions a feed: {line}");
        }
    }
    assert!(!run(&["help", "feeds"]).0, "the feeds topic is gone");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

fn has(cmd: &str) -> bool {
    Command::new(cmd).arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

/// A synthetic Claude Code transcript for the shipped providers: one turn that edits a file,
/// with a message queued while it ran and another after it.
fn transcript(dir: &Path) -> PathBuf {
    let d = dir.join("projects/-work-demo");
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("sess1.jsonl");
    std::fs::write(
        &p,
        r#"{"type":"user","isSidechain":false,"cwd":"/work/demo","timestamp":"2026-11-11T10:00:00.000Z","message":{"role":"user","content":"build the parser"}}
{"type":"assistant","isSidechain":false,"timestamp":"2026-11-11T10:00:01.000Z","message":{"stop_reason":"tool_use","content":[{"type":"tool_use","id":"toolu_1","name":"Edit","input":{"file_path":"/work/demo/src/parse.rs"}}]}}
{"type":"user","isSidechain":false,"timestamp":"2026-11-11T10:00:02.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"ok"}]}}
{"type":"queue-operation","operation":"enqueue","timestamp":"2026-11-11T10:00:03.000Z","content":"also add a test"}
{"type":"assistant","isSidechain":false,"timestamp":"2026-11-11T10:00:09.000Z","message":{"stop_reason":"end_turn","content":[{"type":"text","text":"done"}]}}
{"type":"queue-operation","operation":"enqueue","timestamp":"2026-11-11T10:00:20.000Z","content":"and one more thing"}
"#,
    )
    .unwrap();
    p
}

/// The shipped run-once providers (`providers/queue`, `providers/turns`) work as handlers, end
/// to end: a board made with `margin new`, `handler add … --board … --owns …`, one `margin
/// emit`, the daemon started on demand, and the rows are in the board under the handlers'
/// names. Nothing in margin is on a timer: the event is the only thing that ran them.
#[test]
fn the_shipped_providers_run_as_handlers_for_a_refresh_event() {
    if !has("bash") || !has("jq") {
        eprintln!("skipped: bash or jq is not on PATH");
        return;
    }
    let (decoy, home) = (temp("prov-decoy"), temp("prov-home"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str], stdin: &str| plain(&decoy, &home, argv, stdin);
    let providers = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../providers").canonicalize().unwrap();
    let t = transcript(&decoy).display().to_string();
    assert!(run(&["new", "live"], "").0);
    for (name, owns, once) in [("queue", "q", "QUEUE_ONCE=1"), ("turns", "tn", "TURNS_ONCE=1")] {
        let script = providers.join(name).display().to_string();
        let (ok, out, err) = run(
            &[
                "handler",
                "add",
                &format!("{name}-refresh"),
                "--on",
                "live.refresh",
                "--board",
                "live",
                "--owns",
                owns,
                "--",
                "env",
                once,
                &script,
                &t,
            ],
            "",
        );
        assert!(ok && out.contains(&format!("(writes live, owns {owns:?})")), "{out}{err}");
    }
    let seq: u64 = run(&["emit", "live.refresh"], "").1.trim().parse().unwrap();
    let cursor = |n: &str| std::fs::read_to_string(home.join(format!("p/cursors/handler.{n}"))).ok().and_then(|s| s.trim().parse::<u64>().ok());
    wait_for("both providers to handle the refresh", 20, || cursor("queue-refresh") == Some(seq) && cursor("turns-refresh") == Some(seq));
    let (_, show, _) = run(&["show", "live"], "");
    for must in [
        "(handler queue-refresh owns the ids q and q-…",
        "(handler turns-refresh owns the ids tn and tn-…",
        "row q-0 [waiting] also add a test",
        "row q-1 [waiting] and one more thing",
        "section tn-1",
        "build the parser",
        "src/parse.rs",
    ] {
        assert!(show.contains(must), "{must}:\n{show}");
    }
    let (_, ls, _) = run(&["handler", "ls"], "");
    assert!(ls.matches("· ok").count() == 2 && ls.contains("waiting 0"), "{ls}");
    // the same event again changes nothing: the scripts print the state, not a delta
    let rev = |s: &str| s.lines().next().unwrap_or("").to_string();
    let seq: u64 = run(&["emit", "live.refresh"], "").1.trim().parse().unwrap();
    wait_for("the second refresh", 20, || cursor("queue-refresh") == Some(seq) && cursor("turns-refresh") == Some(seq));
    assert_eq!(rev(&run(&["show", "live"], "").1), rev(&show), "an unchanged source makes no revision");
    for n in ["queue-refresh", "turns-refresh"] {
        assert!(run(&["handler", "rm", n], "").0);
    }
    wait_for("the daemon to leave with its last handler", 10, || !home.join("p/daemon.pid").exists());
    assert!(!home.join("p/feeds.json").exists() && !home.join("p/feeds").exists(), "nothing of the old runner is written");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// The shipped long-running provider (`providers/agents`) works as an outside owner: `owner
/// add`, then its lines piped into `margin apply --as`, one write per line. margin runs
/// nothing for it: no daemon, no handler.
#[test]
fn the_shipped_agents_provider_writes_as_an_outside_owner() {
    if !has("bash") || !has("jq") {
        eprintln!("skipped: bash or jq is not on PATH");
        return;
    }
    let (decoy, home) = (temp("agents-decoy"), temp("agents-home"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str], stdin: &str| plain(&decoy, &home, argv, stdin);
    transcript(&decoy);
    assert!(run(&["new", "agents"], "").0);
    let (ok, out, _) = run(&["owner", "add", "agents", "--board", "agents", "--owns", "ag"], "");
    assert!(ok && out.contains("margin apply agents --as agents"), "{out}");
    // the loop's first line is the whole section; take it and stop the loop
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../providers/agents");
    let mut ch = Command::new("bash")
        .arg(&script)
        .env("CLAUDE_PROJECTS", decoy.join("projects"))
        .env("AGENTS_EVERY", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(ch.stdout.take().unwrap()), &mut line).unwrap();
    let _ = ch.kill();
    let _ = ch.wait();
    assert!(line.contains("\"id\":\"ag\""), "the agents provider printed: {line}");
    // it says how long its rows stay true, so they grey when the loop stops writing
    assert!(line.contains("\"as_of\":\"now\"") && line.contains("\"stale_after\":\"5m\""), "{line}");
    let (ok, out, err) = run(&["apply", "agents", "--as", "agents"], &line);
    // the rev printed is the board's (its layout's): the owner's write does not move it
    assert!(ok && out.trim() == "agents rev 1", "{out}{err}");
    let (_, show, _) = run(&["show", "agents"], "");
    assert!(
        show.contains("rev 1 by owner:agents")
            && show.contains("(owner agents owns the ids ag and ag-…")
            && show.contains("row ag-sess1")
            && show.contains("last: Edit · parse.rs"),
        "{show}"
    );
    // the same line again is "still the same": no revision, and the owner's last write moves
    let (ok, out, _) = run(&["apply", "agents", "--as", "agents"], &line);
    assert!(ok && out.trim() == "agents rev 1", "{out}");
    assert!(run(&["owner", "ls"], "").1.contains("wrote "));
    assert!(!home.join("p/daemon.pid").exists() && !home.join("p/handlers.json").exists(), "margin ran nothing for it");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// A store the removed feed runner once ran in keeps working with no error and no warning on
/// any command; `margin doctor` names each old feed with the commands that replace it, and
/// `--fix` moves the runner's files into `.archive/`.
#[test]
fn a_store_with_an_old_feeds_json_loads_quietly_and_doctor_migrates_it() {
    let (decoy, home) = (temp("oldfeeds-decoy"), temp("oldfeeds-home"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str], stdin: &str| plain(&decoy, &home, argv, stdin);
    assert!(
        run(
            &["new", "showcase"],
            r#"{"title":"S","blocks":[{"type":"section","id":"jj","title":"jj","children":[{"type":"row","id":"jj-1","text":"a change"}]}]}"#
        )
        .0
    );
    let dir = home.join("p");
    // the board as the runner left it: its health line is a block type the schema no longer has
    let path = dir.join("showcase/doc.json");
    let mut doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    doc["blocks"].as_array_mut().unwrap().insert(
        0,
        serde_json::json!({"type": "feed", "id": "jj-feed", "name": "jj", "state": "stopped", "trigger": "watch .jj/repo/op_heads/heads"}),
    );
    std::fs::write(&path, doc.to_string()).unwrap();
    std::fs::write(dir.join("feeds.json"), r#"{"feeds": [{"name": "jj", "cmd": ["/opt/margin/feeds/jj"], "trigger": {"kind": "watch", "paths": [".jj/repo/op_heads/heads"]}, "artifact": "showcase", "owns": "jj", "paused": true, "cwd": "/work/repo", "min_gap": 1.0, "timeout": 60.0}]}"#).unwrap();
    std::fs::create_dir_all(dir.join("feeds")).unwrap();
    std::fs::write(dir.join("feeds/jj.log"), "2026-11-01T00:00:00Z start\n").unwrap();
    std::fs::write(dir.join("feeds/jj.status.json"), r#"{"state":"paused","since":"2026-11-01T00:00:00Z"}"#).unwrap();
    // every read and write goes on as before, with nothing on stderr
    for (argv, stdin) in [
        (vec!["ls"], ""),
        (vec!["show", "showcase"], ""),
        (vec!["render", "showcase", "--width", "80"], ""),
        (vec!["set", "showcase", "jj-1", "text=mine now"], ""),
        (vec!["apply", "showcase"], r#"{"type":"row","id":"jj-2","text":"another","parent":"jj"}"#),
        (vec!["handler", "ls"], ""),
        (vec!["owner", "ls"], ""),
        (vec!["daemon", "status", "--unit-dir", &decoy.join("units").display().to_string()], ""),
        (vec!["emit", "x.y"], ""),
    ] {
        let (ok, out, err) = run(&argv, stdin);
        assert!(ok && err.is_empty(), "margin {argv:?}: {out}{err}");
        assert!(!out.to_lowercase().contains("feeds.json"), "margin {argv:?} talks about the old file: {out}");
    }
    let (_, frame, _) = run(&["render", "showcase", "--width", "80"], "");
    assert!(frame.contains("jj") && !frame.contains("unknown component"), "the old health line still draws: {frame}");
    let (ok, report, _) = run(&["doctor"], "");
    for must in [
        "old feed jj (watch .jj/repo/op_heads/heads, paused) is no longer run",
        "the ids jj and jj-… in showcase are no longer owned by anyone",
        "cd /work/repo && margin handler add jj --on jj.refresh --board showcase --owns jj -- /opt/margin/feeds/jj",
        "margin --project p emit jj.refresh",
        "margin rm showcase jj-feed",
        "3 files of the removed feed runner",
        "margin doctor --fix",
    ] {
        assert!(ok && report.contains(must), "{must}:\n{report}");
    }
    assert!(dir.join("feeds.json").exists(), "plain doctor moves nothing");
    let (ok, fixed, _) = run(&["doctor", "--fix"], "");
    assert!(ok && fixed.contains("now in .archive/feed-runner-"), "{fixed}");
    assert!(!dir.join("feeds.json").exists() && !dir.join("feeds").exists());
    let kept = std::fs::read_dir(dir.join(".archive")).unwrap().next().unwrap().unwrap().path();
    assert!(kept.join("feeds.json").is_file() && kept.join("feeds/jj.log").is_file() && kept.join("feeds/jj.status.json").is_file(), "{kept:?}");
    assert!(!run(&["doctor"], "").1.contains("feed"), "nothing is left to say");
    // the health line goes with the command the doctor printed
    let (ok, out, err) = run(&["rm", "showcase", "jj-feed"], "");
    assert!(ok, "{out}{err}");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// The guard the tests above hold: a store whose daemon is still up when a test ends (a test
/// that failed before its own cleanup) has it stopped, so a test run leaves no process.
#[test]
fn the_test_guard_stops_a_daemon_left_running() {
    let (decoy, home) = (temp("guard-decoy"), temp("guard-home"));
    let pid = {
        let _daemons = Daemons(home.clone());
        let (ok, out, err) = plain(&decoy, &home, &["handler", "add", "h", "--on", "x", "--", "true"], "");
        assert!(ok && out.contains("daemon started"), "{out}{err}");
        wait_for("the daemon's pid file", 10, || home.join("p/daemon.pid").exists());
        std::fs::read_to_string(home.join("p/daemon.pid")).unwrap().trim().parse::<i32>().unwrap()
    };
    wait_for("the daemon to be gone once the guard dropped", 5, || unsafe { libc_kill(pid, 0) } != 0);
    let (_, status, _) = plain(&decoy, &home, &["daemon", "status", "--unit-dir", &decoy.join("units").display().to_string()], "");
    assert!(status.contains("daemon: not running"), "{status}");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// Everything for Claude Code is one group, `margin claude …`, and the spellings from before the
/// group still run, unlisted: a settings.json written by an earlier `init` holds `margin hook …`,
/// and its hooks must keep handing a session the person's decisions until `margin claude init`
/// rewrites them. Each old spelling does what the new one does.
#[test]
fn the_claude_group_and_the_spellings_from_before_it_run_the_same_code() {
    let (decoy, home, rt) = (temp("group-decoy"), temp("group-home"), temp("group-runtime"));
    let _daemons = Daemons(home.clone());
    let run = |argv: &[&str], stdin: &str| {
        let mut ch = bare(&decoy, &home, argv).env("XDG_RUNTIME_DIR", &rt).env("XDG_CONFIG_HOME", decoy.join("config")).spawn().unwrap();
        common::feed(&mut ch, stdin);
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let ok = |argv: &[&str], stdin: &str| {
        let (code, out, err) = run(argv, stdin);
        assert_eq!(code, 0, "margin {argv:?}: {err}");
        out
    };
    let hook_in = |session: &str| format!(r#"{{"cwd":"{}","session_id":"{session}"}}"#, decoy.display());
    ok(&["new", "plan"], DOC);

    // link, unlink: the old spelling writes the link the new one reads, and the other way round
    assert_eq!(ok(&["link", "plan", "--session", "old"], ""), "linked plan\n");
    assert!(ok(&["claude", "link", "--session", "old"], "").starts_with("plan  (explicit"));
    assert_eq!(ok(&["claude", "link", "plan", "--session", "new"], ""), "linked plan\n");
    assert!(ok(&["link", "--session", "new"], "").starts_with("plan  (explicit"));

    // the hooks: both sessions are noted, the person decides, and each spelling hands its session
    // the same line and moves that session's cursor
    for (spelling, session) in [(&["hook", "prompt"][..], "old"), (&["claude", "hook", "prompt"][..], "new")] {
        ok(spelling, &hook_in(session));
    }
    ok(&["select", "mg:todo/plan.t1=next"], "");
    let unread_old = ok(&["events", "--unread", "--session", "old"], "");
    let unread_new = ok(&["claude", "unread", "--session", "old"], "");
    assert!(unread_old.contains("wants plan.t1") && unread_old == unread_new, "old: {unread_old}\nnew: {unread_new}");
    let handed_old = ok(&["hook", "prompt"], &hook_in("old"));
    let handed_new = ok(&["claude", "hook", "prompt"], &hook_in("new"));
    assert!(handed_old.contains("margin: the user acted in the margin pane") && handed_old.contains("wants plan.t1"), "{handed_old}");
    assert_eq!(handed_old, handed_new, "the hook written yesterday says what today's says");
    assert!(
        ok(&["claude", "unread", "--session", "old"], "").is_empty() && ok(&["claude", "unread", "--session", "new"], "").is_empty(),
        "both cursors moved"
    );
    // every other hook kind runs under both spellings (rewake leaves at once: nothing is pending)
    for kind in ["start", "pre-tool", "post-tool", "stop", "permission", "notify", "end"] {
        assert_eq!(run(&["hook", kind], &hook_in("old")).0, 0, "margin hook {kind}");
        assert_eq!(run(&["claude", "hook", kind], &hook_in("new")).0, 0, "margin claude hook {kind}");
    }
    for spelling in [&["hook", "rewake", "--timeout", "1s"][..], &["claude", "hook", "rewake", "--timeout", "1s"][..]] {
        assert_eq!(run(spelling, &hook_in("nobody")).0, 0, "{spelling:?}");
    }

    // skill, init, stop, propose
    assert_eq!(ok(&["skill"], ""), ok(&["claude", "skill"], ""));
    let dir = decoy.join("claude-dir").display().to_string();
    let (dry_old, dry_new) = (ok(&["init", "--dry-run", "--claude-dir", &dir], ""), ok(&["claude", "init", "--dry-run", "--claude-dir", &dir], ""));
    assert!(dry_old == dry_new && dry_new.starts_with("margin claude init (dry run") && dry_new.contains("added 10"), "{dry_new}");
    assert_eq!(ok(&["stop", "plan"], ""), ok(&["claude", "stop", "plan"], ""));
    ok(&["propose", "plan", "t1", "tick", "done", "--why", "old"], "");
    ok(&["claude", "propose", "plan", "t3", "tick", "done", "--why", "new"], "");
    let shown = ok(&["show", "plan", "--json"], "");
    assert!(shown.matches("\"proposal\"").count() == 2, "{shown}");
    assert_eq!(ok(&["unlink", "--session", "old"], ""), "unlinked\n");
    assert_eq!(ok(&["claude", "unlink", "--session", "new"], ""), "unlinked\n");

    // the listing: the group, and none of the old spellings
    let help = ok(&["--help"], "");
    let group = ok(&["claude", "--help"], "");
    assert_eq!(group, ok(&["claude"], ""));
    assert_eq!(group, ok(&["help", "claude"], ""));
    for sub in ["init", "skill", "link", "unlink", "unread", "stop", "propose", "hook"] {
        assert!(group.contains(&format!("  margin claude {sub}")), "margin claude --help doesn't list {sub}: {group}");
        for text in [&help, &group] {
            assert!(
                !text.lines().any(|l| l.trim_start().starts_with(&format!("margin {sub} ")) || l.trim_start() == format!("margin {sub}")),
                "--help lists the old spelling of {sub}"
            );
        }
        // its own help, reached by either spelling, teaches the new one
        let h = ok(&["claude", sub, "--help"], "");
        assert!(h.starts_with(&format!("margin claude {sub}")), "{h}");
        if sub != "unread" {
            assert_eq!(h, ok(&[sub, "--help"], ""));
        }
    }
    assert!(help.contains("\nClaude Code (") && help.find("margin claude init") > help.find("margin handler add"), "the core first, then the group");
    // a message names the command as it was typed; what was never a top-level command is not one now
    let (code, _, err) = run(&["claude", "link", "nope", "--session", "s"], "");
    assert!(code == 3 && err.starts_with("margin claude link: no board"), "{code} {err}");
    let (code, _, err) = run(&["link", "nope", "--session", "s"], "");
    assert!(code == 3 && err.starts_with("margin link: no board"), "{code} {err}");
    let (code, _, err) = run(&["unread"], "");
    assert!(code == 1 && err.contains("unknown command \"unread\""), "{err}");
    let (code, _, err) = run(&["claude", "ls"], "");
    assert!(code == 1 && err.contains("margin claude: unknown subcommand \"ls\""), "{err}");
    let (code, _, err) = run(&["claude", "link", "--nope"], "");
    assert!(code == 1 && err.contains("unknown flag --nope; margin claude link --help"), "{err}");
    for d in [&home, &decoy, &rt] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// A plain dashboard, with nothing of Claude Code in the environment and no session linked to
/// it: the frame draws no consumer's name, no live strip and no stop control, even while a
/// Claude session is at work on something else in the same project. Linking that session to
/// the board is what brings the name on screen.
#[test]
fn a_plain_dashboard_draws_nothing_of_claude() {
    let (decoy, home) = (temp("plain-decoy"), temp("plain-home"));
    let _daemons = Daemons(home.clone());
    let (ok, board, _) = plain(&decoy, &home, &["example", "services"], "");
    assert!(ok && board.contains("\"blocks\""));
    assert!(plain(&decoy, &home, &["new", "services"], &board).0);
    let render = || {
        let (ok, frame, err) = plain(&decoy, &home, &["render", "services", "--width", "100", "--height", "40"], "");
        assert!(ok, "{err}");
        frame
    };
    let frame = render();
    assert!(frame.contains("services") && !frame.to_lowercase().contains("claude"), "{frame}");
    // a session busy elsewhere in the project: a running tool, recorded by its hook
    let hook = |kind: &str, extra: &str| {
        plain(&decoy, &home, &["claude", "hook", kind], &format!(r#"{{"cwd":"{}","session_id":"S1"{extra}}}"#, decoy.display()))
    };
    assert!(hook("pre-tool", r#","tool_name":"Bash","tool_input":{"command":"cargo build","description":"Build the release binary"}"#).0);
    let busy = render();
    assert_eq!(
        busy.replace(char::is_numeric, ""),
        frame.replace(char::is_numeric, ""),
        "a session that does not keep the board changes nothing on it"
    );
    assert!(!busy.contains("Build the release binary") && !busy.to_lowercase().contains("claude"), "{busy}");
    // linked, the same board names its consumer and shows what it is doing
    assert!(plain(&decoy, &home, &["claude", "link", "services", "--session", "S1"], "").0);
    let linked = render();
    assert!(linked.contains("Build the release binary"), "{linked}");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// `margin --version` and `margin version` print the same line and exit 0; the ids in it depend
/// on where the build ran, so only its shape is held.
#[test]
fn version_is_printed_by_both_spellings() {
    let (decoy, home) = (temp("ver-decoy"), temp("ver-home"));
    let run = |argv: &[&str], stdin: &str| at(&decoy, &home, argv, stdin);
    let (ok1, a) = run(&["--version"], "");
    let (ok2, b) = run(&["version"], "");
    assert!(ok1 && ok2 && a == b, "{a:?} {b:?}");
    assert!(a.starts_with(&format!("margin {} (", env!("CARGO_PKG_VERSION"))) && a.trim_end().ends_with(')'), "{a:?}");
}

/// `margin graph import` end to end on a temp store: this repo's `cargo metadata` makes a graph
/// whose rows name the crates, a second import of it changes nothing (same revision, stderr
/// says so), and a DOT import over the same id replaces the nodes and keeps the graph's own
/// `empty` and `actions`. A refusal (not cargo metadata, too many nodes) writes nothing.
#[test]
fn graph_import_from_cargo_then_dot_end_to_end() {
    let decoy = temp("graph-decoy");
    let home = temp("graph-home");
    let meta = include_str!("fixtures/cargo-metadata.json");
    let run = |argv: &[&str], stdin: &str| coded(&decoy, &home, argv, stdin);
    let (code, out, err) = run(&["new", "plan"], "");
    assert_eq!(code, 0, "{out}{err}");
    let (code, out, err) = run(&["graph", "import", "plan", "deps", "--from", "cargo"], meta);
    assert_eq!((code, out.trim()), (0, "plan rev 2"), "{err}");
    assert_eq!(err.trim(), "plan/deps: 2 nodes, 1 edge; 51 external crates not shown (--external direct or all shows them)");
    let (_, frame, _) = run(&["render", "plan", "--width", "60"], "");
    assert!(frame.contains("margin") && frame.contains("vellum"), "{frame}");
    let (code, out, err) = run(&["graph", "import", "plan", "deps", "--from", "cargo", "--json"], meta);
    assert_eq!(code, 0, "{err}");
    assert_eq!(serde_json::from_str::<serde_json::Value>(out.trim()).unwrap(), serde_json::json!({"v": 1, "artifact": "plan", "rev": 2}));
    assert!(err.trim().ends_with("; no change"), "{err}");
    // the graph's own fields, then DOT over it
    for kv in ["empty=no parts yet", r#"actions=[{"key":"e","name":"edit"}]"#] {
        let (code, _, err) = run(&["set", "plan", "deps", kv], "");
        assert_eq!(code, 0, "{err}");
    }
    let (code, _, err) = run(&["graph", "import", "plan", "deps", "--from", "dot"], "digraph {\n  cli -> store\n  cli [label=\"the CLI\"]\n}\n");
    assert_eq!(code, 0, "{err}");
    assert_eq!(err.trim(), "plan/deps: 2 nodes, 1 edge");
    let (_, shown, _) = run(&["show", "plan", "deps", "--json"], "");
    let g: serde_json::Value = serde_json::from_str(&shown).unwrap_or_else(|e| panic!("{e}: {shown}"));
    let g = if g.get("block").is_some() { g["block"].clone() } else { g };
    assert_eq!(g["empty"], "no parts yet", "{g}");
    assert_eq!(g["actions"][0]["name"], "edit", "{g}");
    let ids: Vec<&str> = g["children"].as_array().unwrap().iter().map(|n| n["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["deps-cli", "deps-store"]);
    assert_eq!(g["children"][0]["text"], "the CLI");
    // refusals: exit 1, nothing written
    let (_, before, _) = run(&["show", "plan", "--json"], "");
    let (code, _, err) = run(&["graph", "import", "plan", "deps", "--from", "cargo"], "{}");
    assert!(code == 1 && err.contains("not cargo metadata"), "{code} {err}");
    let many: String = (0..501).map(|i| format!("n{i}; ")).collect();
    let (code, _, err) = run(&["graph", "import", "plan", "deps", "--from", "dot"], &format!("digraph {{ {many} }}"));
    assert!(code == 1 && err.contains("501 nodes"), "{code} {err}");
    let (code, _, err) = run(&["graph", "import", "plan", "deps", "--from", "dot"], "digraph {\n a ->\n");
    assert!(code == 1 && err.contains("line 3"), "{code} {err}");
    let (code, _, err) = run(&["graph", "import", "nope", "deps", "--from", "dot"], "digraph {}");
    assert!(code == 3 && err.contains("no board \"nope\""), "{code} {err}");
    let (_, after, _) = run(&["show", "plan", "--json"], "");
    assert_eq!(before, after);
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// `show --md` prints the board as Markdown with the person's decisions in it; with an id, that
/// block alone under the board's title.
#[test]
fn show_md_prints_the_board_and_one_block_as_markdown() {
    let (decoy, home) = (temp("md-decoy"), temp("md-home"));
    let run = |argv: &[&str], stdin: &str| plain(&decoy, &home, argv, stdin);
    let doc = r#"{"title": "Fix the flake", "purpose": "CI green", "blocks": [
        {"type": "section", "id": "now", "title": "Now", "children": [
            {"type": "todo", "id": "t1", "text": "Reproduce it", "status": "done"},
            {"type": "todo", "id": "t2", "text": "Seed the RNG"}]},
        {"type": "question", "id": "Q1", "text": "Seed from what?", "options": ["name", "run"]}]}"#;
    assert!(run(&["new", "plan"], doc).0);
    assert!(run(&["select", "mg:pick/plan.Q1=name"], "").0);
    let (ok, out, err) = run(&["show", "plan", "--md"], "");
    assert!(ok, "{err}");
    assert_eq!(out, "# Fix the flake\n\n_CI green_\n\n## Now\n\n- [x] Reproduce it\n- [ ] Seed the RNG\n\n- **Q1** Seed from what? → **name**\n");
    let (ok, out, _) = run(&["show", "plan", "now", "--md"], "");
    assert!(ok && out == "# Fix the flake\n\n## Now\n\n- [x] Reproduce it\n- [ ] Seed the RNG\n", "{out}");
    let (ok, _, err) = run(&["show", "plan", "--md", "--json"], "");
    assert!(!ok && err.contains("--md and --json"), "{err}");
    let (ok, out, _) = run(&["show", "plan", "--md", "now"], "");
    assert!(ok && out.starts_with("# Fix the flake\n\n## Now"), "--md takes no value: now is the block: {out}");
    let (ok, _, err) = run(&["show", "plan", "nope", "--md"], "");
    assert!(!ok && err.contains("no component \"nope\""), "{err}");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&decoy);
}

/// What a session's hook sees written is what `margin why` answers from: a new file, while a step
/// was doing, asked about by line.
#[test]
fn a_line_the_session_wrote_says_which_step_it_was_for() {
    let d = temp("why");
    let run = |argv: &[&str], stdin: &str| {
        let (ok, out) = margin(&d, &argv.iter().map(|s| s.to_string()).collect::<Vec<_>>(), stdin);
        assert!(ok, "{argv:?}: {out}");
        out
    };
    run(&["new", "plan", "--title", "p"], "");
    run(&["add", "plan", "-", "todo", "t1", "Drop duplicates"], "");
    run(&["claude", "link", "plan"], "");
    run(&["set", "plan", "t1", "status=doing"], "");
    std::fs::write(d.join("q.rs"), "let key = hash(&job);\n").unwrap();
    let file = d.join("q.rs").display().to_string();
    let call = serde_json::json!({"session_id": "walk", "tool_name": "Write", "agent_id": "a1",
        "tool_input": {"file_path": file, "content": "let key = hash(&job);\n"}, "tool_response": {"type": "create", "structuredPatch": []}});
    run(&["claude", "hook", "post-tool"], &call.to_string());
    let said = run(&["why", "q.rs:1"], "");
    assert!(said.contains("written for  plan.t1 “Drop duplicates”") && said.contains("rests on     nothing recorded"), "{said}");
    let _ = std::fs::remove_dir_all(&d);
}

/// A walk from notes to board, in a git repository: the draft holds the facts and the notes, the
/// board tells the beats in order with the code cut to the lines named, and what a story claims
/// without a source is refused or drawn as rebuilt. The code needs difft; without it (outside the
/// dev shell) the walk is written without the hunk.
#[test]
fn a_walk_is_drafted_from_a_trail_and_written_from_a_story() {
    let has = |bin: &str| Command::new(bin).arg("--version").output().is_ok_and(|o| o.status.success());
    if !has("git") {
        eprintln!("skipped: no git");
        return;
    }
    let (repo, home) = (temp("walk-repo"), temp("walk-home"));
    let git = |args: &[&str]| {
        let id = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"];
        let o = Command::new("git").current_dir(&repo).env("HOME", &repo).args(id).args(args).output().unwrap();
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    let run = |argv: &[&str], stdin: &str| plain(&repo, &home, argv, stdin);
    git(&["init", "-q"]);
    std::fs::write(repo.join("a.py"), "import os\n\ndef up():\n    return 1\n").unwrap();
    git(&["add", "a.py"]);
    git(&["commit", "-qm", "start"]);
    std::fs::write(repo.join("a.py"), "import os\n\ndef up():\n    wait()\n    return 2\n").unwrap();
    git(&["commit", "-qam", "up() waits\n\nA fixed sleep was tried\nand still failed."]);

    let (ok, out, err) = run(&["trail", "add", "fix", "rejected", "probe the lock", "--known", "argued"], "");
    assert!(ok && out == "fix 1 rejected\n", "{out}{err}");
    assert!(run(&["trail", "add", "fix", "proof", "0 of 200", "--known", "ran", "--cmd", "run-200"], "").0);

    let (ok, out, err) = run(&["walk", "--draft", "HEAD", "--trail", "fix"], "");
    assert!(ok, "{err}");
    let mut story: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        (&story["title"], &story["stops"][0]["from"], &story["stops"][0]["known"]),
        (&"up() waits".into(), &serde_json::json!([1]), &"argued".into())
    );
    assert_eq!((&story["stops"][2]["name"], &story["stops"][2]["code"][0]), (&"a".into(), &"a.py:4-5".into()));
    let (ok, _, err) = run(&["walk", "w"], &out);
    assert!(!ok && err.contains("still holds a TODO"), "{err}");

    story["gist"] = "It returned early. It waits.".into();
    let stops = story["stops"].as_array_mut().unwrap();
    let mut idea = stops.pop().unwrap();
    for (k, v) in [("title", "waits first"), ("why", "Nobody meets it half started.")] {
        idea[k] = v.into();
    }
    idea.as_object_mut().unwrap().remove("takes");
    if !has("difft") {
        idea.as_object_mut().unwrap().remove("code");
        idea["at"] = "a.py: wait()".into();
    }
    idea["stops"] =
        serde_json::json!([{"role": "dead-end", "title": "sleep", "why": "Still failed.", "quote": "A fixed sleep was tried and still failed"}]);
    stops.insert(0, idea);
    stops.push(serde_json::json!({"role": "surprise", "title": "odd", "why": "Nobody noted this."}));
    let (ok, _, err) = run(&["walk", "w"], &story.to_string());
    assert!(ok, "{err}");
    let (ok, out, err) = run(&["render", "w", "--width", "46"], "");
    assert!(ok, "{err}");
    let at = |s: &str| out.find(s).unwrap_or_else(|| panic!("no {s:?} in\n{out}"));
    assert!(at("waits first") < at("✕ sleep") && at("✕ sleep") < at("probe the lock") && at("probe the lock") < at("0 of 200"), "{out}");
    assert!(at("CHANGED") < at("rebuilt") && at("rebuilt") < at("change "), "{out}");
    assert!(!out.contains("also touched"), "{out}");
    assert!(!has("difft") || (at("wait()") < at("✕ sleep") && !out.contains("import os")), "{out}");
    // the file moves on: the stop says so, and only that one
    std::fs::write(repo.join("a.py"), "import os\n\ndef up():\n    return 3\n").unwrap();
    let (_, out, _) = run(&["render", "w", "--width", "46"], "");
    assert_eq!(out.matches("↻ outdated").count(), 1, "{out}");

    // a file outside the repository is not read into a board
    let out = |code: &str| serde_json::json!({"title": "T", "gist": "G.", "stops": [{"name": "x", "why": "y", "code": code}]}).to_string();
    for code in ["/etc/hostname:1", "../x:1"] {
        let (ok, _, err) = run(&["walk", "o"], &out(code));
        assert!(!ok && err.contains("a file of this repository"), "{err}");
    }
    // a walk named as a part of the map it goes on
    assert!(run(&["new", "map"], r#"{"title":"M","blocks":[{"type":"graph","id":"g","children":[{"type":"node","id":"a"}]}]}"#).0);
    for id in ["a", "g"] {
        let (ok, _, err) = run(&["walk", id, "--in", "map", "--replace"], &out("a.py:3"));
        assert!(!ok && err.contains("give the walk another name"), "{err}");
    }
    // a part is marked changed by its own lines: `import os` stood before the edit and stands after
    if has("difft") {
        let line = serde_json::json!({"change": "HEAD", "title": "T", "gist": "G.", "stops": [
            {"name": "top", "why": "y", "code": "a.py: import os"}, {"name": "up", "why": "y", "code": "a.py: def up"}]});
        let (ok, _, err) = run(&["walk", "lines"], &line.to_string());
        assert!(ok, "{err}");
        let (_, out, _) = run(&["render", "lines", "--width", "46"], "");
        let l = |s: &str| out.lines().find(|l| l.contains(s)).unwrap_or_else(|| panic!("no {s:?} in\n{out}")).to_string();
        assert!(l("○ top").trim_end().ends_with("top") && l("● up").contains("CHANGED"), "{out}");
    }
    // a removed file has no lines to name: its draft compiles as it stands
    git(&["rm", "-qf", "a.py"]);
    git(&["commit", "-qm", "drop a.py"]);
    let (ok, out, err) = run(&["walk", "--draft", "HEAD"], "");
    assert!(ok, "{err}");
    let last: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(last["stops"].as_array().unwrap().last().unwrap()["code"], serde_json::json!(["a.py"]));
    git(&["reset", "-q", "--hard", "HEAD^"]);

    let (ok, _, err) = run(&["walk", "w"], &story.to_string());
    assert!(!ok && err.contains("--replace"), "{err}");
    assert!(run(&["walk", "w", "--replace"], &story.to_string()).0);
    story["stops"][1]["from"] = serde_json::json!([7]);
    let (ok, _, err) = run(&["walk", "w", "--replace"], &story.to_string());
    assert!(!ok && err.contains("the trail has 2 notes"), "{err}");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&repo);
}
