//! The clock a board is drawn at can be handed in: `--now` on `margin render` and `margin view`,
//! or `MARGIN_NOW` for every command. With it fixed, the same board renders to the same bytes
//! on every run, and what a write stamps (the board's `updated`, a step's `started`) is that
//! time too, so a fixture's ages are chosen, not measured. Held against the real binary.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_margin");

const BOARD: &str = r#"{
  "title": "Clock",
  "blocks": [
    {"type": "todo", "id": "s1", "text": "build the release"},
    {"type": "timer", "id": "t1", "label": "deploy window", "since": "2026-12-01T09:58:30Z"},
    {"type": "timer", "id": "t2", "label": "freeze", "until": "2026-12-01T10:10:00Z"}
  ]
}"#;

/// 2026-12-01T10:00:00Z: when the fixture is written.
const T0: &str = "2026-12-01T10:00:00Z";
/// 125 s later: when it is drawn.
const T1: &str = "2026-12-01T10:02:05Z";

struct Tmp {
    root: PathBuf,
}

impl Tmp {
    fn new(name: &str) -> Tmp {
        let root = std::env::temp_dir().join(format!("margin-clock-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("work")).unwrap();
        Tmp { root }
    }
    /// Run margin with `MARGIN_NOW` set to `now` (or unset): (exit code, stdout, stderr).
    fn run(&self, now: Option<&str>, argv: &[&str], stdin: &str) -> (i32, String, String) {
        let mut c = Command::new(BIN);
        c.args(argv)
            .current_dir(self.root.join("work"))
            .env("HOME", &self.root)
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("MARGIN_HOME", self.root.join("home"))
            .env("MARGIN_PROJECT", "p")
            .env("MARGIN_HOST", "plain")
            .env("MARGIN_MOTION", "off")
            .env("TZ", "UTC")
            .env_remove("MARGIN_NOW")
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("ZELLIJ")
            .env_remove("ZELLIJ_SESSION_NAME")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(n) = now {
            c.env("MARGIN_NOW", n);
        }
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let out = ch.wait_with_output().unwrap();
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    }
    fn ok(&self, now: Option<&str>, argv: &[&str], stdin: &str) -> String {
        let (code, out, err) = self.run(now, argv, stdin);
        assert_eq!(code, 0, "margin {argv:?}: {err}");
        out
    }
    /// The fixture: the board written at T0 and its step set to doing at T0.
    fn fixture(name: &str) -> Tmp {
        let t = Tmp::new(name);
        t.ok(Some(T0), &["new", "clock"], BOARD);
        t.ok(Some(T0), &["set", "clock", "s1", "status", "doing"], "");
        t
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn row<'a>(text: &'a str, what: &str) -> &'a str {
    text.lines().find(|l| l.contains(what)).unwrap_or_else(|| panic!("{what:?} not in:\n{text}"))
}

const RENDER: [&str; 6] = ["render", "clock", "--width", "70", "--height", "12"];

#[test]
fn a_board_drawn_at_a_handed_clock_shows_the_ages_that_clock_gives() {
    let t = Tmp::fixture("ages");
    let text = t.ok(Some(T1), &RENDER, "");
    // the title: the board last changed 125 s before the handed clock
    assert!(text.lines().next().unwrap().contains("2m ago"), "{text}");
    // the step went to doing at T0, and has run 2m by T1
    assert!(row(&text, "build the release").contains(" 2m "), "{text}");
    // a timer counts up from its `since` and down to its `until`
    assert!(row(&text, "deploy window").contains("03:35"), "{text}");
    assert!(row(&text, "freeze").contains("07:55"), "{text}");
}

#[test]
fn the_same_clock_gives_the_same_bytes_and_the_wall_clock_is_not_read() {
    let t = Tmp::fixture("same");
    let ansi = [&RENDER[..], &["--ansi"]].concat();
    let first = t.ok(Some(T1), &ansi, "");
    // the wall clock moves on between the two runs; the frame must not
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(first, t.ok(Some(T1), &ansi, ""), "two runs at one handed clock differ");
    // a second store, written at another wall time, draws the same frame
    let u = Tmp::fixture("same-again");
    assert_eq!(first, u.ok(Some(T1), &ansi, ""), "the frame depends on when the fixture was written");
    // another clock is another frame
    assert_ne!(first, t.ok(Some("2026-12-01T11:02:05Z"), &ansi, ""));
}

#[test]
fn the_flag_and_the_variable_take_epoch_seconds_or_rfc_3339_and_the_flag_wins() {
    let t = Tmp::fixture("forms");
    let by_env = t.ok(Some(T1), &RENDER, "");
    // 2026-12-01T10:02:05Z in epoch seconds
    assert_eq!(by_env, t.ok(Some("1796119325"), &RENDER, ""));
    assert_eq!(by_env, t.ok(None, &[&RENDER[..], &["--now", T1]].concat(), ""));
    assert_eq!(by_env, t.ok(Some("2030-01-01T00:00:00Z"), &[&RENDER[..], &["--now", "1796119325"]].concat(), ""), "--now wins over MARGIN_NOW");
}

#[test]
fn a_clock_that_does_not_parse_is_refused_not_ignored() {
    let t = Tmp::fixture("bad");
    for (now, argv) in [(Some("tomorrow"), &RENDER[..]), (None, &[&RENDER[..], &["--now", "10 o'clock"]].concat()[..])] {
        let (code, out, err) = t.run(now, argv, "");
        assert_ne!(code, 0, "a bad clock drew a frame:\n{out}");
        assert!(err.contains("RFC 3339"), "{err}");
    }
}

#[test]
fn with_no_clock_handed_the_frame_follows_the_wall_clock() {
    let t = Tmp::new("wall");
    t.ok(None, &["new", "clock"], BOARD);
    let text = t.ok(None, &RENDER, "");
    // written a moment ago by the wall clock: seconds, not the years since the fixture's dates
    let title = text.lines().next().unwrap();
    assert!(title.contains("s ago"), "{text}");
    // and the timer has run from its `since` to today: hours at least
    assert!(row(&text, "deploy window").matches(':').count() == 2, "{text}");
}

/// Past its `expires` a block is not in `margin render`'s frame, and its section counts it after
/// its own note; one that expires after the handed clock is drawn; the board still holds both.
#[test]
fn a_block_past_its_expiry_is_not_rendered_and_its_section_counts_it() {
    let t = Tmp::new("expires");
    let board = r#"{"title": "Status", "blocks": [
      {"type": "section", "id": "hosts", "title": "Hosts", "note": "3 hosts", "children": [
        {"type": "row", "id": "h1", "text": "db1 up"},
        {"type": "row", "id": "h2", "text": "db2 lagging", "expires": "2026-12-01T10:01:05Z"},
        {"type": "row", "id": "h3", "text": "web1 deploying", "expires": "2026-12-01T10:30:00Z"}
      ]}
    ]}"#;
    t.ok(Some(T0), &["new", "status"], board);
    let text = t.ok(Some(T1), &["render", "status", "--width", "70", "--height", "12"], "");
    assert!(!text.contains("db2 lagging"), "{text}");
    assert!(text.contains("db1 up") && text.contains("web1 deploying"), "{text}");
    let hosts = row(&text, "Hosts");
    assert!(hosts.contains("3 hosts") && hosts.contains("+1 expired"), "{text}");
    // before it expired it was drawn
    assert!(t.ok(Some(T0), &["render", "status", "--width", "70", "--height", "12"], "").contains("db2 lagging"));
    assert!(t.ok(None, &["show", "status", "--json"], "").contains("db2 lagging"), "the board keeps the expired row");
}
