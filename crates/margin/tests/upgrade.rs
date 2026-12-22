//! A store an earlier margin wrote keeps working. `fixtures/store-2026-12-19` was written by the
//! build of that day (f14448cb), before events carried what they were about: a plan with a pick
//! and a strike, an owner's row, and a board whose answered question was removed.
//! `fixtures/store-2026-12-21` is a store of wxqzxxwv, before a walk was a trail: a walk of
//! sections, the notes it cites, a map, and an assumption with a check.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn store(name: &str) -> PathBuf {
    copied(name, "store-2026-12-19")
}

fn copied(name: &str, fixture: &str) -> PathBuf {
    let to = std::env::temp_dir().join(format!("margin-upgrade-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&to);
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().flatten() {
            if e.path().is_dir() {
                copy(&e.path(), &to.join(e.file_name()));
            } else {
                std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
            }
        }
    }
    copy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(fixture), &to);
    to
}

/// (exit ok, stdout, stderr) of a margin on the copied store, as a session's writer.
fn run(home: &Path, args: &[&str]) -> (bool, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_margin"))
        .args(["--by", "claude"])
        .args(args)
        .current_dir(home)
        .env("MARGIN_HOME", home)
        .env("MARGIN_PROJECT", "old")
        .env("MARGIN_HOST", "plain")
        .env("HOME", home)
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("ZELLIJ")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

#[test]
fn an_old_store_is_read_and_written_as_it_was() {
    let home = store("rw");
    let (ok, show, err) = run(&home, &["show", "plan"]);
    assert!(ok && err.is_empty(), "{err}");
    for want in ["t1 [done] Reproduce the flaky test", "t2 [doing] [rests on A1 STRUCK] Seed the RNG", "[the user picked test-name]", "row ci-1"] {
        assert!(show.contains(want), "{want:?} in:\n{show}");
    }
    // the old decisions are listed: one whose card is gone has no words, and that is said by leaving them out
    let (_, ev, _) = run(&home, &["events"]);
    assert!(ev.contains("picked test-name for plan.Q1 “Seed from what?”") && ev.contains("picked yes for gone.Q7"), "{ev}");
    // a write goes through, touches nothing it did not name, and is recorded
    assert!(run(&home, &["rm", "plan", "t1"]).0);
    let (_, after, _) = run(&home, &["show", "plan"]);
    let without = |s: &str| s.lines().skip(1).filter(|l| !l.contains("t1")).map(String::from).collect::<Vec<_>>();
    assert_eq!(without(&show), without(&after));
    let (_, ev, _) = run(&home, &["events"]);
    assert!(ev.trim_end().ends_with("removed plan.t1 “Reproduce the flaky test” (done)"), "{ev}");
    // the old lines are byte for byte what they were
    let old = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/store-2026-12-19/old/events.jsonl")).unwrap();
    assert!(std::fs::read_to_string(home.join("old/events.jsonl")).unwrap().starts_with(&old));
    std::fs::remove_dir_all(&home).ok();
}

/// A walk written as sections stays one: it is shown and drawn as it was, takes a write, and the
/// notes it rests on read as before.
#[test]
fn a_walk_from_before_trails_is_drawn_as_it_was() {
    let home = copied("walk", "store-2026-12-21");
    let (ok, out, err) = run(&home, &["render", "fix-walk", "--width", "46", "--height", "50"]);
    assert!(ok && err.is_empty(), "{err}");
    let at = |s: &str| out.find(s).unwrap_or_else(|| panic!("no {s:?} in\n{out}"));
    assert!(at("BEFORE") < at("REJECTED probe the lock") && at("REJECTED") < at("PROOF") && at("rebuilt") < at("CODE"), "{out}");
    assert!(at("wait()") < at("Not told here: what is still uncertain."), "{out}");
    assert!(run(&home, &["set", "fix-walk", "rejected-t", "text", "It could."]).0);
    assert!(run(&home, &["show", "fix-walk"]).1.contains("It could."));
    let (ok, notes, _) = run(&home, &["trail", "show", "fix"]);
    assert!(ok && notes.contains("42 of 200 runs failed"), "{notes}");
    let (ok, map, err) = run(&home, &["show", "map"]);
    assert!(ok && map.contains("daemon") && map.contains("the file is there"), "{map}{err}");
    // and a map from then drafts a trail
    let (ok, draft, err) = run(&home, &["walk", "daemon", "--map", "map"]);
    assert!(ok && draft.contains("\"part\": \"store\""), "{draft}{err}");
    std::fs::remove_dir_all(&home).ok();
}
