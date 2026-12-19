//! margin-burndown as a user runs it: a whole margin that knows `burndown`. Each test runs the
//! built binary on a store of its own (a temp directory), never the real one.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("margin-burndown-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run(home: &Path, argv: &[&str], stdin: &str) -> Output {
    use std::io::Write;
    let mut c = Command::new(env!("CARGO_BIN_EXE_margin-burndown"));
    c.args(argv)
        .current_dir(home)
        .env("MARGIN_HOME", home.join("store"))
        .env("MARGIN_PROJECT", "burndown")
        .env("HOME", home)
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("MARGIN_HOST", "plain")
        .env("MARGIN_MOTION", "off")
        .env_remove("ZELLIJ")
        .env_remove("ZELLIJ_SESSION_NAME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    ch.wait_with_output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// The commands the docs teach, in order: a board, a burndown added to it by field, its schema,
/// the pane's drawing of it, and a field of the wrong kind refused with the block's id.
#[test]
fn new_add_schema_render_and_a_refused_field() {
    let home = temp("e2e");
    let o = run(&home, &["new", "sprint"], r#"{"blocks": [{"type": "text", "id": "t", "text": "under"}]}"#);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let o = run(&home, &["add", "sprint", "-", "burndown", "bd", "values=[40,38,35,33,30,28,27]", "total=40", "days=10", "label=sprint"], "");
    assert!(o.status.success(), "{}", text(&o.stderr));

    let o = run(&home, &["schema", "burndown"], "");
    let s = text(&o.stdout);
    assert!(o.status.success(), "{}", text(&o.stderr));
    for f in ["values", "total", "days", "label", "target", "actions"] {
        assert!(s.lines().any(|l| l.trim_start().starts_with(f)), "{f} in:\n{s}");
    }

    let o = run(&home, &["render", "sprint", "--width", "72", "--now", "2026-01-01T00:00:00Z"], "");
    let s = text(&o.stdout);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let at = s.lines().position(|l| l.contains("27 left of 40 · day 6/10 · 11 behind")).unwrap_or_else(|| panic!("no burndown words:\n{s}"));
    let chart: Vec<&str> = s.lines().skip(at + 1).take(3).collect();
    assert!(chart.iter().all(|l| l.contains('█') || l.contains('▁') || l.chars().any(|c| ('\u{2800}'..='\u{28ff}').contains(&c))), "{s}");
    assert!(s.contains("under"), "the row after it is drawn too:\n{s}");

    let o = run(&home, &["set", "sprint", "bd", "days", "0"], "");
    assert!(!o.status.success());
    assert!(text(&o.stderr).contains("bd: days is at least 1; got 0"), "{}", text(&o.stderr));
    let o = run(&home, &["add", "sprint", "-", "burndown", "bd2", "values=lots"], "");
    assert!(!o.status.success());
    assert!(text(&o.stderr).contains("bd2: burndown values must be"), "{}", text(&o.stderr));

    let o = run(&home, &["--version"], "");
    assert!(text(&o.stdout).contains("kinds: burndown"), "{}", text(&o.stdout));
    let _ = std::fs::remove_dir_all(&home);
}
