//! A store an earlier margin wrote keeps working. `fixtures/store-2026-12-19` was written by the
//! build of that day (f14448cb), before events carried what they were about: a plan with a pick
//! and a strike, an owner's row, and a board whose answered question was removed.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn store(name: &str) -> PathBuf {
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
    copy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/store-2026-12-19"), &to);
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
