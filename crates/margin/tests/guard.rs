//! Tests never touch the real store, held against the real binary: under `cargo test` a margin
//! that would use the store the guard protects fails, says how to fix the test, and writes
//! nothing; a margin with a store of its own is not affected.
//!
//! The "real store" here is a decoy the marker names (`MARGIN_TEST_GUARD=<path>`), never the
//! person's: a spec for the guard must not be the one test that depends on it working. The
//! rule for the account's own `~/.local/state/margin` is the unit test
//! `store::tests::the_test_guard_refuses_the_real_store_and_nothing_else`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_margin");
const GUARD: &str = "MARGIN_TEST_GUARD";

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("margin-guard-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// `margin --project p <argv>` with `$HOME` and the XDG directories in `decoy`, so the default
/// store is `decoy/state/margin`. Returns (succeeded, stdout and stderr).
fn margin(decoy: &Path, env: &[(&str, &Path)], argv: &[&str], stdin: &str) -> (bool, String) {
    let mut c = Command::new(BIN);
    c.args(["--project", "p"])
        .args(argv)
        .current_dir(decoy)
        .env("HOME", decoy)
        .env("XDG_STATE_HOME", decoy.join("state"))
        .env("XDG_CONFIG_HOME", decoy.join("config"))
        .env("MARGIN_HOST", "plain")
        .env_remove("MARGIN_HOME")
        .env_remove("MARGIN_PROJECT")
        .env_remove("ZELLIJ")
        .env_remove("ZELLIJ_SESSION_NAME")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    // a refused margin leaves without reading its stdin: a closed pipe is its answer, not an error
    match ch.stdin.take().unwrap().write_all(stdin.as_bytes()) {
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => panic!("write margin's stdin: {e}"),
        _ => {}
    }
    let o = ch.wait_with_output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

const BOARD: &str = r#"{"title":"Plan","blocks":[{"type":"todo","id":"t1","text":"One"}]}"#;

/// cargo marks every test process (`.cargo/config.toml`), and a spawned margin inherits the
/// mark: without this the guard below would never be on in a test that forgot its store.
#[test]
fn cargo_marks_every_test_process() {
    let v = std::env::var(GUARD).expect("MARGIN_TEST_GUARD is not set: .cargo/config.toml's [env] did not reach this test");
    assert!(!matches!(v.trim(), "" | "0" | "off"), "the guard is lifted for this run: {GUARD}={v:?}");
}

/// A margin that falls back to the default store, or is pointed at it by `$MARGIN_HOME` or
/// `--home`, fails loudly when that store is the protected one, and creates nothing there. The
/// same commands with a store of their own work, and with the guard lifted the default store is
/// where it always was.
#[test]
fn a_spawned_margin_refuses_the_protected_store_and_writes_nothing() {
    let decoy = temp("decoy");
    let real = decoy.join("state/margin");
    let refused = |env: &[(&str, &Path)], argv: &[&str], how: &str| {
        for (cmd, stdin) in [(&["new", "plan"][..], BOARD), (&["ls"][..], "")] {
            let (ok, out) = margin(&decoy, env, &[argv, cmd].concat(), stdin);
            assert!(!ok, "{how}: `margin {}` ran on the protected store: {out}", cmd.join(" "));
            assert!(out.contains("refusing to use the real store") && out.contains(&real.display().to_string()), "{how}: {out}");
            assert!(out.contains("MARGIN_HOME") && out.contains("--home") && out.contains("mktemp"), "{how}: it says how to fix the test: {out}");
            assert!(!decoy.join("state").exists(), "{how}: `margin {}` wrote under the protected store", cmd.join(" "));
        }
    };
    refused(&[(GUARD, &real)], &[], "the default store");
    refused(&[(GUARD, &real), ("MARGIN_HOME", &real)], &[], "$MARGIN_HOME");
    refused(&[(GUARD, &real)], &["--home", &real.display().to_string()], "--home");

    // a store of the test's own: not affected, by either way of naming it
    let own = temp("own");
    let (ok, out) = margin(&decoy, &[(GUARD, &real), ("MARGIN_HOME", &own)], &["new", "plan"], BOARD);
    assert!(ok && own.join("p/plan/doc.json").exists(), "{out}");
    let (ok, out) = margin(&decoy, &[(GUARD, &real)], &["--home", &own.display().to_string(), "ls"], "");
    assert!(ok && out.contains("plan"), "{out}");
    assert!(!decoy.join("state").exists());

    // the guard lifted (what the installed binary sees): the default store, where it always was
    let (ok, out) = margin(&decoy, &[(GUARD, Path::new("off"))], &["new", "plan"], BOARD);
    assert!(ok && real.join("p/plan/doc.json").exists(), "{out}");
    std::fs::remove_dir_all(&decoy).ok();
    std::fs::remove_dir_all(&own).ok();
}

/// A refused margin leaves before it reads its stdin, so the board the test meant to give it
/// meets a closed pipe. That is the refusal working, not the test failing: `margin` hands the
/// stdin over and reports what the program did (ran 2026-12-17: the refusal above lost the race
/// to the write and died on "Broken pipe" 6 runs in 200 under load; a board larger than the
/// pipe's buffer loses it every time).
#[test]
fn a_refused_margin_that_never_reads_its_stdin_is_still_a_refusal() {
    let decoy = temp("unread");
    let real = decoy.join("state/margin");
    let big = format!(r#"{{"title":"{}","blocks":[]}}"#, "x".repeat(1 << 20));
    let (ok, out) = margin(&decoy, &[(GUARD, &real)], &["new", "plan"], &big);
    assert!(!ok && out.contains("refusing to use the real store"), "{out}");
    assert!(!decoy.join("state").exists());
    std::fs::remove_dir_all(&decoy).ok();
}
