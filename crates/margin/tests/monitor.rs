//! The timeline and the budget meter, held against the real binary: the fixture board the
//! golden shots are taken from draws, a span takes the focus and fires its timeline's actions
//! with its own id, the CLI adds and ends spans, and a meter reads its amount and its rate
//! from a dataset. How each looks cell by cell is vellum's to test (`timeline.rs`, `meter.rs`).

use serde_json::Value;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_margin");
/// The board `tools/shot` draws for `tests/shot/agents*.png`: five agents and three budgets,
/// with `now` pinned so that it draws the same every day.
const FIXTURE: &str = include_str!("../../../tests/shot/agents.json");

/// A scratch store and a working directory beside it.
struct Tmp {
    root: PathBuf,
}

impl Tmp {
    fn new(name: &str) -> Tmp {
        let root = std::env::temp_dir().join(format!("margin-monitor-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("work")).unwrap();
        Tmp { root }
    }
    /// Run margin as a person's shell would: (exit code, stdout, stderr).
    fn run(&self, argv: &[&str], stdin: &str) -> (i32, String, String) {
        let mut ch = Command::new(BIN)
            .args(argv)
            .current_dir(self.root.join("work"))
            .env("HOME", &self.root)
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("MARGIN_HOME", self.root.join("home"))
            .env("MARGIN_PROJECT", "p")
            .env("MARGIN_HOST", "plain")
            .env("MARGIN_MOTION", "off")
            .env("TZ", "UTC")
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("ZELLIJ")
            .env_remove("ZELLIJ_SESSION_NAME")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let out = ch.wait_with_output().unwrap();
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    }
    fn ok(&self, argv: &[&str], stdin: &str) -> String {
        let (code, out, err) = self.run(argv, stdin);
        assert_eq!(code, 0, "margin {argv:?}: {err}");
        out
    }
    /// The message a refused command prints.
    fn refused(&self, argv: &[&str]) -> String {
        let (code, _, err) = self.run(argv, "");
        assert_ne!(code, 0, "margin {argv:?} should be refused");
        err
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The row of `text` that holds `what`.
fn row<'a>(text: &'a str, what: &str) -> &'a str {
    text.lines().find(|l| l.contains(what)).unwrap_or_else(|| panic!("{what:?} not in:\n{text}"))
}

/// The column a string starts at in its row, in characters.
fn col(text: &str, in_row: &str, what: &str) -> usize {
    let r = row(text, in_row);
    r[..r.find(what).unwrap_or_else(|| panic!("{what:?} not in {r:?}"))].chars().count()
}

#[test]
fn the_fixture_board_draws_its_lanes_against_one_axis_and_its_meters_in_shared_columns() {
    let t = Tmp::new("fixture");
    t.ok(&["new", "agents"], FIXTURE);
    let text = t.ok(&["render", "agents", "--width", "94", "--height", "30"], "");
    // the axis counts back from the fixture's pinned now, and each lane's running span says how long
    let axis = row(&text, "-40m");
    assert!(axis.contains("-10m") && axis.trim_end().ends_with("now"), "{axis}");
    for (lane, elapsed) in [("lead", "6m"), ("parts-api", "7m"), ("runloop", "3m"), ("pixel-plots", "11m"), ("timeline", "27m")] {
        let r = row(&text, &format!("    {lane} "));
        assert!(r.trim_end().ends_with(&format!("▏ {elapsed}")), "{lane}: {r}");
    }
    assert!(row(&text, "run loop").contains('✗') && row(&text, "runloop").contains('╱'), "failed and waiting have their shapes:\n{text}");
    // the meters that follow one another share their columns
    let pct: Vec<usize> = [("tokens", "78%"), ("lead context", "74%"), ("week", "31%")].iter().map(|(m, p)| col(&text, &format!("    {m} "), p)).collect();
    assert!(pct[0] == pct[1] && pct[1] == pct[2], "the percentages line up: {pct:?}\n{text}");
    assert!(row(&text, "tokens").ends_with("1.55M / 2M tok  78%  full in 14m · resets in 1h13"), "{}", row(&text, "tokens"));
    assert!(row(&text, "■\u{a0}lead 412k").contains("■\u{a0}parts-api 388k"), "the segmented meter names its parts under its bar:\n{text}");
    assert!(row(&text, "week").ends_with("$61.40 / $200  31%  resets in 5d"), "{}", row(&text, "week"));
    // in fewer columns the projection goes under the bar and the amounts go
    let narrow = t.ok(&["render", "agents", "--width", "47", "--height", "30"], "");
    assert!(row(&narrow, "tokens").trim_end().ends_with("78%") && narrow.contains("full in 14m · resets in 1h13") && !narrow.contains("1.55M"), "{narrow}");
}

/// A span is a block: it takes the focus, shows in full under the chart, and the timeline's
/// actions fire on it with its id and a snapshot of it, as a table's do on a row.
#[test]
fn a_focused_span_shows_in_full_and_the_timelines_actions_fire_with_its_id() {
    let t = Tmp::new("focus");
    t.ok(&["new", "agents"], FIXTURE);
    let text = t.ok(&["render", "agents", "--width", "94", "--height", "30", "--focus", "loop-2", "--focused"], "");
    assert!(row(&text, "runloop").starts_with(" ▌"), "the caret is on the span's lane:\n{text}");
    assert!(row(&text, "run loop  failed").contains("run loop  failed · 12m · 18:14–18:26"), "{text}");
    assert!(text.contains("cargo test: 2 failed in term::tests"), "its detail shows while it has the focus:\n{text}");
    let unfocused = t.ok(&["render", "agents", "--width", "94", "--height", "30"], "");
    assert!(!unfocused.contains("cargo test: 2 failed"), "and only then:\n{unfocused}");
    // a running span counts up to the pinned now
    let running = t.ok(&["render", "agents", "--width", "94", "--height", "30", "--focus", "tl-2", "--focused"], "");
    assert!(running.contains("running · 27m · 18:19–now"), "{running}");

    let ev: Value = serde_json::from_str(&t.ok(&["act", "agents", "loop-2", "stop", "--json"], "")).unwrap();
    assert_eq!((ev["kind"].as_str(), ev["id"].as_str()), (Some("agents.stop"), Some("loop-2")));
    assert_eq!((ev["value"]["lane"].as_str(), ev["value"]["status"].as_str()), (Some("runloop"), Some("failed")));
    assert!(t.refused(&["act", "agents", "loop-2", "restart"]).contains("restart"), "an action the timeline does not declare is refused");
    // open needs a target, as on any row
    assert!(t.refused(&["act", "agents", "loop-2", "open"]).contains("no target"));
    t.ok(&["set", "agents", "loop-2", "target=https://example.com/log"], "");
    t.ok(&["act", "agents", "loop-2", "open"], "");
    let kinds: Vec<String> = t.ok(&["events", "--name", "agents.*", "--json"], "").lines().map(|l| serde_json::from_str::<Value>(l).unwrap()["kind"].as_str().unwrap().to_string()).collect();
    assert_eq!(kinds, ["agents.stop", "agents.open"]);
}

/// The README's example: a timeline and its spans from the shell, one span ended with `set`.
#[test]
fn spans_are_added_and_ended_from_the_shell_and_wrong_ones_are_refused_with_the_fix() {
    let t = Tmp::new("cli");
    t.ok(&["new", "work"], r#"{"title": "Work", "blocks": []}"#);
    t.ok(&["add", "work", "-", "timeline", "tl", "window=30m", "now=2026-12-15T10:30:00Z"], "");
    t.ok(&["add", "work", "tl", "span", "r1", "survey", "lane=researcher", "start=2026-12-15T10:02:00Z"], "");
    t.ok(&["add", "work", "tl", "span", "b1", "scaffold", "lane=builder", "start=2026-12-15T10:10:00Z", "status=waiting"], "");
    let text = t.ok(&["render", "work", "--width", "70", "--height", "12"], "");
    assert!(row(&text, "researcher").contains("survey") && row(&text, "researcher").trim_end().ends_with("▏ 28m"), "a span with no end is running:\n{text}");
    assert!(row(&text, "builder").contains('╱') && row(&text, "builder").trim_end().ends_with("▏ 20m"), "{text}");
    t.ok(&["set", "work", "r1", "status=ok", "end=2026-12-15T10:20:00Z"], "");
    let text = t.ok(&["render", "work", "--width", "70", "--height", "12"], "");
    assert!(!row(&text, "researcher").contains("28m"), "an ended span no longer counts:\n{text}");

    for (argv, why) in [
        (vec!["add", "work", "-", "span", "x", "lane=a", "start=1"], "belongs inside a timeline"),
        (vec!["add", "work", "tl", "span", "x", "lane=a"], "needs a start"),
        (vec!["add", "work", "tl", "span", "x", "start=5", "status=done"], "one of running ok failed waiting cancelled"),
        (vec!["add", "work", "tl", "text", "x", "hello"], "a timeline holds only spans"),
        (vec!["set", "work", "tl", "window=soon"], "a length of time such as 90s, 30m"),
        (vec!["set", "work", "tl", "rows=0"], "1 to 200"),
        (vec!["set", "work", "r1", "start=yesterday"], "start must be a time"),
    ] {
        let err = t.refused(&argv);
        assert!(err.contains(why), "{argv:?}: {err}");
    }
    t.ok(&["add", "work", "-", "meter", "tok", "label=tokens", "used=412000", "limit=1000000", "unit=tok", "thresholds=[800000]", "rate=14700"], "");
    let text = t.ok(&["render", "work", "--width", "80", "--height", "12"], "");
    assert!(row(&text, "tokens").ends_with("412k / 1M tok  41%  full in 40m"), "a rate is a minute's:\n{text}");
    for (argv, why) in [
        (vec!["set", "work", "tok", "reset=later"], "reset must be a time"),
        (vec!["set", "work", "tok", r#"segments=[{"label":"a"}]"#], "a segment needs a label (text) and a value"),
        (vec!["set", "work", "tok", "history=[[1,2],[3]]"], "a list of [time, amount] pairs"),
        (vec!["set", "work", "tok", "y=used"], "it needs \"data\""),
    ] {
        let err = t.refused(&argv);
        assert!(err.contains(why), "{argv:?}: {err}");
    }
}

/// A meter bound to a dataset: the newest record is the amount and the slope of the records is
/// the rate, so a script appends a number and the board needs no write.
#[test]
fn a_meter_reads_its_amount_and_its_rate_from_a_dataset() {
    let t = Tmp::new("data");
    t.ok(&["data", "add", "tokens"], "");
    t.ok(&["data", "put", "tokens"], "{\"t\": \"2026-12-15T10:20:00Z\", \"used\": 300}\n{\"t\": \"2026-12-15T10:25:00Z\", \"used\": 600}\n");
    let board = r#"{"title": "Budget", "blocks": [
        {"type": "meter", "id": "m", "label": "tokens", "data": "tokens", "y": "used", "x": "t", "limit": 1000, "unit": "tok", "now": "2026-12-15T10:25:00Z"},
        {"type": "meter", "id": "gone", "label": "cost", "data": "nowhere", "y": "used", "x": "t", "limit": 20, "unit": "$"}]}"#;
    t.ok(&["new", "budget"], board);
    let text = t.ok(&["render", "budget", "--width", "80", "--height", "12"], "");
    // 300 in 5 minutes is 1 a second; 400 are left
    assert!(row(&text, "tokens").ends_with("600 / 1000 tok  60%  full in 6m"), "{text}");
    assert!(text.contains("nowhere"), "a dataset that is not there is named under its meter:\n{text}");
    t.ok(&["data", "append", "tokens", r#"{"t": "2026-12-15T10:30:00Z", "used": 900}"#], "");
    let text = t.ok(&["render", "budget", "--width", "80", "--height", "12"], "");
    assert!(row(&text, "tokens").contains("900 / 1000 tok  90%"), "a record more and the meter follows, with no write to the board:\n{text}");
}
