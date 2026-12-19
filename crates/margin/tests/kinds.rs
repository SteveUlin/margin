//! A block kind added from outside margin, through the public surface only: `margin::register`,
//! `margin::run_with` and `margin::lines`. The registry is set once per process, so this file is
//! a program of its own (`harness = false` in Cargo.toml) that runs in two roles:
//!
//! - as the tests (no `MARGIN_KINDS_CHILD` in the environment): it draws the test kind `gauge`
//!   with `lines` (which needs no registry), and starts itself again as a margin binary for
//!   everything that goes through the command line;
//! - as a margin binary that knows `gauge` (`MARGIN_KINDS_CHILD=gauge`), or one whose
//!   registration is wrong in a named way (`dup`, `builtin`, `twice`), to see the startup error.
//!
//! Its last line is cargo's summary line, which `tools/check` counts.

mod common;

use margin::vellum::pen::Pen;
use margin::vellum::style::Style;
use margin::{kind, lines, Block, Ctx, Drawn, Kind, KindSchema, Ty};
use std::path::{Path, PathBuf};
use std::process::Command;

/// A value against a limit: its label and `value/limit` on the first row, a bar across the
/// area on the second. It also writes one cell left of its area and one right of it on purpose:
/// margin's pen is clipped to the area, so neither may ever show.
struct Gauge;

impl Kind for Gauge {
    fn schema(&self) -> KindSchema {
        kind("gauge")
            .about("a value against a limit, as a bar")
            .field("value", Ty::Num, "how much is used")
            .field("limit", Ty::Num, "how much there is; more than 0")
            .field("label", Ty::Text, "text at the left")
            .target()
            .actions()
    }
    fn check(&self, b: &Block) -> Result<(), String> {
        match b.num("limit") {
            Some(l) if l <= 0.0 => Err(format!("limit must be more than 0, got {l}")),
            _ => Ok(()),
        }
    }
    fn rows(&self, _b: &Block, cx: &Ctx) -> u16 {
        if cx.cut {
            1
        } else {
            2
        }
    }
    fn draw(&self, pen: &mut Pen, b: &Block, cx: &Ctx) -> Drawn {
        let a = cx.area;
        let (v, l) = (b.num("value").unwrap_or(0.0), b.num("limit").unwrap_or(1.0));
        let ink = if cx.focused { cx.p.purple } else { cx.p.fg };
        pen.put(a.x, a.y, b.s("label"), Style::fg(ink));
        let tail = format!("{v}/{l}");
        let tx = (a.x + a.w).saturating_sub(tail.chars().count() as u16);
        pen.put(tx, a.y, &tail, Style::fg(cx.p.grey1));
        // outside the area, on purpose: the pen drops both
        pen.put(a.x.saturating_sub(1), a.y, "<", Style::fg(cx.p.red));
        pen.put(a.x + a.w, a.y, ">", Style::fg(cx.p.red));
        if a.h > 1 {
            let full = ((v / l).clamp(0.0, 1.0) * a.w as f64).round() as usize;
            let bar: String = (0..a.w as usize).map(|i| if i < full { '#' } else { '-' }).collect();
            pen.put(a.x, a.y + 1, &bar, Style::fg(cx.p.green));
        }
        Drawn::default()
    }
}

static GAUGE: Gauge = Gauge;

/// A kind named as one of margin's own: refused at startup.
struct Shadow;
impl Kind for Shadow {
    fn schema(&self) -> KindSchema {
        kind("status")
    }
    fn draw(&self, _pen: &mut Pen, _b: &Block, _cx: &Ctx) -> Drawn {
        Drawn::default()
    }
}
static SHADOW: Shadow = Shadow;

fn main() {
    match std::env::var("MARGIN_KINDS_CHILD").as_deref() {
        Ok("gauge") => margin::run_with(&[&GAUGE]),
        Ok("dup") => margin::run_with(&[&GAUGE, &GAUGE]),
        Ok("builtin") => margin::run_with(&[&SHADOW]),
        Ok("twice") => {
            margin::register(&[&GAUGE]).unwrap();
            margin::run_with(&[&GAUGE])
        }
        _ => {}
    }
    let tests: &[(&str, fn())] = &[
        ("lines_draw_the_kind_inside_its_area_at_three_widths", lines_draw_the_kind_inside_its_area_at_three_widths),
        ("lines_check_the_block_as_a_write_would", lines_check_the_block_as_a_write_would),
        ("lines_of_a_stale_block_are_its_cut_form", lines_of_a_stale_block_are_its_cut_form),
        ("schema_lists_the_kind_after_the_built_ins", schema_lists_the_kind_after_the_built_ins),
        ("a_block_of_the_kind_is_checked_on_every_write", a_block_of_the_kind_is_checked_on_every_write),
        ("render_draws_the_kind_inside_its_area_at_three_widths", render_draws_the_kind_inside_its_area_at_three_widths),
        ("a_muted_block_of_the_kind_draws_muted", a_muted_block_of_the_kind_draws_muted),
        ("show_md_draws_the_kind_as_text_and_names_it_where_unknown", show_md_draws_the_kind_as_text_and_names_it_where_unknown),
        ("version_names_the_kinds", version_names_the_kinds),
        ("a_wrong_registration_stops_the_binary_at_startup", a_wrong_registration_stops_the_binary_at_startup),
    ];
    let filter: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with('-')).collect();
    let mut passed = 0;
    for (name, f) in tests {
        if !filter.is_empty() && !filter.iter().any(|x| name.contains(x.as_str())) {
            continue;
        }
        f();
        println!("test {name} ... ok");
        passed += 1;
    }
    println!("\ntest result: ok. {passed} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out");
}

const BLOCK: &str = r#"{"type": "gauge", "id": "g", "value": 3, "limit": 10, "label": "disk"}"#;

/// `lines` at a width wider than the kind needs, at its natural width and too narrow: the label
/// at the area's left (one cell in, past the focus column), `value/limit` ending a cell short of
/// the row, the bar filling the area exactly, and nothing written outside it.
fn lines_draw_the_kind_inside_its_area_at_three_widths() {
    let got = |w| lines(&GAUGE, BLOCK, w).unwrap();
    // wide: 30 cells, the area 28 (x 1 to 28), 3/10 of it filled
    assert_eq!(got(30), vec![" disk                    3/10", " ########--------------------"]);
    // natural: the label, a blank, the tail
    assert_eq!(got(11), vec![" disk 3/10", " ###------"]);
    // too narrow: the tail draws over the label, and the pen keeps both inside the area
    assert_eq!(got(6), vec![" 3/10", " #---"]);
    // zero and one cell: no row wider than asked, no panic
    for w in [0, 1, 2] {
        for l in got(w) {
            assert!(l.chars().count() <= w as usize, "{w}: {l:?}");
        }
    }
    for w in 0..80 {
        for l in got(w) {
            assert!(!l.contains('<') && !l.contains('>'), "a write outside the area showed at {w}: {l:?}");
        }
    }
}

/// `lines` refuses what a write would: a field of the wrong type, a field the kind does not
/// have, a failing `check` (named by the block's id), a malformed action.
fn lines_check_the_block_as_a_write_would() {
    let e = lines(&GAUGE, r#"{"type": "gauge", "id": "g", "value": "lots"}"#, 30).unwrap_err();
    assert!(e.starts_with("g: gauge value must be number"), "{e}");
    let e = lines(&GAUGE, r#"{"type": "gauge", "id": "g", "colour": "red"}"#, 30).unwrap_err();
    assert!(e.contains("unknown field \"colour\" on gauge"), "{e}");
    let e = lines(&GAUGE, r#"{"type": "gauge", "id": "g", "limit": 0}"#, 30).unwrap_err();
    assert_eq!(e, "g: limit must be more than 0, got 0");
    let e = lines(&GAUGE, r#"{"type": "gauge", "id": "g", "actions": [{"key": "xy", "name": "go"}]}"#, 30).unwrap_err();
    assert!(e.contains("needs a key of one character"), "{e}");
    // with no type and no id, the kind's and a placeholder are taken
    assert_eq!(lines(&GAUGE, r#"{"value": 1, "limit": 2, "label": "x"}"#, 11).unwrap()[0], " x     1/2");
    let e = lines(&GAUGE, r#"{"type": "status", "id": "g"}"#, 30).unwrap_err();
    assert!(e.contains("\"status\"") && e.contains("gauge"), "{e}");
}

/// A block stale at `lines`' fixed time is drawn as the pane draws a stale one: cut to its first
/// row when the kind asks for that (here it does not, so whole).
fn lines_of_a_stale_block_are_its_cut_form() {
    let stale = r#"{"type": "gauge", "id": "g", "value": 3, "limit": 10, "label": "disk", "as_of": "2020-01-01T00:00:00Z", "stale_after": "1m"}"#;
    assert_eq!(lines(&GAUGE, stale, 11).unwrap(), vec![" disk 3/10", " ###------"], "greyed, not cut: one_line_when_stale is false");
}

// --- through the command line, as a margin binary that knows `gauge`

struct Run {
    ok: bool,
    code: Option<i32>,
    out: String,
    err: String,
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("margin-kinds-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run_as(child: &str, home: &Path, argv: &[&str], stdin: &str) -> Run {
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.args(argv)
        .current_dir(home)
        .env("MARGIN_KINDS_CHILD", child)
        .env("MARGIN_HOME", home.join("store"))
        .env("MARGIN_PROJECT", "kinds")
        .env("HOME", home)
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("MARGIN_HOST", "plain")
        .env("MARGIN_MOTION", "off")
        .env_remove("ZELLIJ")
        .env_remove("ZELLIJ_SESSION_NAME")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut ch = c.spawn().unwrap();
    common::feed(&mut ch, stdin);
    let o = ch.wait_with_output().unwrap();
    Run {
        ok: o.status.success(),
        code: o.status.code(),
        out: String::from_utf8_lossy(&o.stdout).into(),
        err: String::from_utf8_lossy(&o.stderr).into(),
    }
}

fn margin(home: &Path, argv: &[&str]) -> Run {
    run_as("gauge", home, argv, "")
}

/// `margin schema` lists `gauge` after every built-in kind and says it is this binary's own;
/// `--json` marks it `custom`, and the built-ins not.
fn schema_lists_the_kind_after_the_built_ins() {
    let home = temp("schema");
    let r = margin(&home, &["schema"]);
    assert!(r.ok, "{}", r.err);
    let heads: Vec<&str> = r.out.lines().filter(|l| !l.starts_with(' ') && l.contains(": ")).map(|l| l.split(':').next().unwrap()).collect();
    assert_eq!(heads.last(), Some(&"gauge"), "{heads:?}");
    assert_eq!(heads[heads.len() - 2], "columns", "after the last built-in: {heads:?}");
    let line = r.out.lines().find(|l| l.starts_with("gauge:")).unwrap();
    assert!(line.contains("a value against a limit, as a bar") && line.contains("this binary's own kind"), "{line}");
    let one = margin(&home, &["schema", "gauge"]).out;
    for f in ["value", "limit", "label", "target", "actions", "as_of"] {
        assert!(one.lines().any(|l| l.trim_start().starts_with(f)), "{f} in:\n{one}");
    }
    let j: serde_json::Value = serde_json::from_str(&margin(&home, &["schema", "--json"]).out).unwrap();
    let types = j["types"].as_object().unwrap();
    assert_eq!(types.keys().next_back().map(String::as_str), Some("gauge"));
    assert_eq!(types["gauge"]["custom"], serde_json::json!(true));
    assert_eq!(types["gauge"]["children"], serde_json::json!(false));
    assert!(types["status"].get("custom").is_none());
    // a near miss of its name is suggested as a built-in's would be
    let r = margin(&home, &["schema", "gaueg"]);
    assert!(!r.ok && r.err.contains("did you mean gauge?"), "{}", r.err);
    let _ = std::fs::remove_dir_all(&home);
}

/// A block of the kind passes the write check where a `text` may be (the top level, a section,
/// a `columns` cell); a wrong field type and a failing `check` are refused naming the block's
/// id; it holds no children and is refused in a table and a graph.
fn a_block_of_the_kind_is_checked_on_every_write() {
    let home = temp("write");
    assert!(margin(&home, &["new", "plan"]).ok);
    let add = |args: &[&str]| margin(&home, &[&["add", "plan"][..], args].concat());
    let r = add(&["-", "gauge", "g1", "value=3", "limit=10", "label=disk"]);
    assert!(r.ok, "{}", r.err);
    let r = add(&["-", "gauge", "g2", "value=lots"]);
    assert!(!r.ok && r.err.contains("g2: gauge value must be number"), "{}", r.err);
    let r = add(&["-", "gauge", "g3", "limit=0"]);
    assert!(!r.ok && r.err.contains("g3: limit must be more than 0, got 0"), "{}", r.err);
    let r = margin(&home, &["set", "plan", "g1", "limit", "-1"]);
    assert!(!r.ok && r.err.contains("g1: limit must be more than 0"), "{}", r.err);
    assert!(margin(&home, &["set", "plan", "g1", "value", "7"]).ok);
    // where it may stand
    let doc = r#"{"blocks": [
        {"type": "section", "id": "s", "title": "S", "children": [{"type": "gauge", "id": "a", "value": 1, "limit": 2}]},
        {"type": "columns", "id": "c", "min": 10, "children": [{"type": "gauge", "id": "b", "value": 1, "limit": 2}, {"type": "text", "id": "t", "text": "x"}]}]}"#;
    let r = run_as("gauge", &home, &["new", "where"], doc);
    assert!(r.ok, "{}", r.err);
    let r = run_as(
        "gauge",
        &home,
        &["new", "kids"],
        r#"{"blocks": [{"type": "gauge", "id": "k", "children": [{"type": "text", "id": "t", "text": "x"}]}]}"#,
    );
    assert!(!r.ok && r.err.contains("k: a gauge holds no children"), "{}", r.err);
    let r = run_as(
        "gauge",
        &home,
        &["new", "tab"],
        r#"{"blocks": [{"type": "table", "id": "t", "columns": [{"key": "a"}], "children": [{"type": "gauge", "id": "k"}]}]}"#,
    );
    assert!(!r.ok && r.err.contains("a table holds only tr rows, not a gauge"), "{}", r.err);
    let r = run_as("gauge", &home, &["new", "gr"], r#"{"blocks": [{"type": "graph", "id": "m", "children": [{"type": "gauge", "id": "k"}]}]}"#);
    assert!(!r.ok && r.err.contains("a graph holds only node blocks, not a gauge"), "{}", r.err);
    // the stock binary carries the block and refuses to change it
    let stock = Command::new(env!("CARGO_BIN_EXE_margin"))
        .args(["set", "plan", "g1", "value", "8"])
        .env("MARGIN_HOME", home.join("store"))
        .env("MARGIN_PROJECT", "kinds")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&stock.stderr);
    assert!(!stock.status.success() && err.contains("g1: this margin does not know the kind \"gauge\""), "{err}");
    let _ = std::fs::remove_dir_all(&home);
}

/// `margin render` draws the block through the real path (the scene, the registry, the pen
/// clipped to the area): the label one cell past the caret column, the tail and the bar ending
/// a cell short of the row, the same at every width, and never a cell outside the area.
fn render_draws_the_kind_inside_its_area_at_three_widths() {
    let home = temp("render");
    let doc = r#"{"blocks": [{"type": "gauge", "id": "g", "value": 3, "limit": 10, "label": "disk"}, {"type": "text", "id": "t", "text": "under"}]}"#;
    assert!(run_as("gauge", &home, &["new", "plan"], doc).ok);
    // (below 40 cells `render` draws an empty frame for any board: not the kind's; `lines` holds the narrow widths)
    for w in [72u16, 48, 40] {
        let r = margin(&home, &["render", "plan", "--width", &w.to_string(), "--now", "2026-01-01T00:00:00Z"]);
        assert!(r.ok, "{}", r.err);
        let rows: Vec<&str> = r.out.lines().collect();
        let at = rows.iter().position(|l| l.contains("disk") || l.contains("3/10")).unwrap_or_else(|| panic!("no gauge at {w}:\n{}", r.out));
        let (top, bar) = (rows[at], rows[at + 1]);
        assert!(!top.contains('<') && !top.contains('>'), "a write outside the area showed at {w}: {top:?}");
        // the bar is the area: from the block's indent to one cell short of the content's edge
        let lead = bar.chars().take_while(|c| *c == ' ').count();
        let body: String = bar.chars().skip(lead).take_while(|c| *c == '#' || *c == '-').collect();
        assert!(body.len() >= 3 && body.chars().all(|c| c == '#' || c == '-'), "{w}: {bar:?}");
        let text_x = rows.iter().find(|l| l.contains("under")).unwrap().find("under").unwrap();
        assert_eq!(top.find(|c: char| c != ' ').unwrap(), text_x, "{w}: the gauge starts where a text row does:\n{}", r.out);
        assert_eq!(lead, text_x, "{w}: {bar:?}");
        assert!(top.trim_end().ends_with("3/10") || w < 12, "{w}: {top:?}");
        assert_eq!(top.trim_end().chars().count(), lead + body.chars().count(), "{w}: the tail ends where the bar does:\n{}", r.out);
    }
    let _ = std::fs::remove_dir_all(&home);
}

/// A muted block of the kind is drawn muted with no code of its own: its green bar comes out in
/// the green `mute::Mute::DONE` makes of it, beside an unmuted gauge in full green. The stock
/// binary, which carries the block without knowing it, draws its warning row in the muted
/// yellow. Read through `render --ansi`, the colours as the terminal is sent them.
fn a_muted_block_of_the_kind_draws_muted() {
    use margin::vellum::color::{Rgb, EVERFOREST as P};
    use margin::vellum::mute::Mute;
    let home = temp("muted");
    let doc = r#"{"blocks": [
        {"type": "gauge", "id": "g", "value": 3, "limit": 10, "label": "live"},
        {"type": "gauge", "id": "m", "value": 3, "limit": 10, "label": "done", "muted": true}]}"#;
    assert!(run_as("gauge", &home, &["new", "plan"], doc).ok);
    let sgr = |c: Rgb| format!("38;2;{};{};{}m", c.0, c.1, c.2);
    let (green, muted_green) = (sgr(P.green), sgr(Mute::DONE.ink(P.green, P.bg0)));
    let r = margin(&home, &["render", "plan", "--width", "60", "--ansi", "--now", "2026-01-01T00:00:00Z"]);
    assert!(r.ok, "{}", r.err);
    let rows: Vec<&str> = r.out.lines().collect();
    let bar = |label: &str| rows[rows.iter().position(|l| l.contains(label)).unwrap_or_else(|| panic!("{label}:\n{}", r.out)) + 1];
    assert!(bar("live").contains(&green) && !bar("live").contains(&muted_green), "{:?}", bar("live"));
    assert!(bar("done").contains(&muted_green) && !bar("done").contains(&green), "{:?}", bar("done"));
    let stock = Command::new(env!("CARGO_BIN_EXE_margin"))
        .args(["render", "plan", "--width", "60", "--ansi", "--now", "2026-01-01T00:00:00Z"])
        .env("MARGIN_HOME", home.join("store"))
        .env("MARGIN_PROJECT", "kinds")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("MARGIN_MOTION", "off")
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&stock.stdout);
    let row = |id: &str| out.lines().find(|l| l.contains(&format!("gauge {id}"))).unwrap_or_else(|| panic!("{id}:\n{out}")).to_string();
    let (yellow, muted_yellow) = (sgr(P.yellow), sgr(Mute::DONE.ink(P.yellow, P.bg0)));
    assert!(row("g").contains(&yellow) && !row("g").contains(&muted_yellow), "{:?}", row("g"));
    assert!(row("m").contains(&muted_yellow) && !row("m").contains(&yellow), "{:?}", row("m"));
    let _ = std::fs::remove_dir_all(&home);
}

/// `show --md` on a board holding the kind: the binary that registered it writes what the pane
/// draws as a text block (label, value/limit, the bar); the stock binary, which carries the block
/// without knowing it, writes one line naming the kind as one it was not built with.
fn show_md_draws_the_kind_as_text_and_names_it_where_unknown() {
    let home = temp("md");
    let doc = r#"{"title": "Disks", "blocks": [{"type": "gauge", "id": "g", "value": 3, "limit": 10, "label": "disk"}]}"#;
    assert!(run_as("gauge", &home, &["new", "plan"], doc).ok);
    let r = margin(&home, &["show", "plan", "--md"]);
    assert!(r.ok, "{}", r.err);
    let lines: Vec<&str> = r.out.lines().collect();
    assert_eq!(&lines[..3], ["# Disks", "", "```text"], "{}", r.out);
    assert!(lines[3].trim_start().starts_with("disk") && lines[3].ends_with("3/10"), "{}", r.out);
    assert!(lines[4].trim().chars().all(|c| c == '#' || c == '-') && lines[4].contains('#'), "{}", r.out);
    assert_eq!(&lines[5..], ["```"], "{}", r.out);
    let stock = Command::new(env!("CARGO_BIN_EXE_margin"))
        .args(["show", "plan", "--md"])
        .env("MARGIN_HOME", home.join("store"))
        .env("MARGIN_PROJECT", "kinds")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&stock.stdout);
    assert_eq!(out, "# Disks\n\n- _[gauge g: disk, a kind this margin was not built with]_\n", "{}", String::from_utf8_lossy(&stock.stderr));
    let _ = std::fs::remove_dir_all(&home);
}

/// `margin --version` says which kinds the binary was built with, on a second line.
fn version_names_the_kinds() {
    let home = temp("version");
    let r = margin(&home, &["--version"]);
    assert!(r.ok);
    let lines: Vec<&str> = r.out.lines().collect();
    assert!(lines[0].starts_with("margin "), "{}", r.out);
    assert_eq!(lines.get(1), Some(&"kinds: gauge"), "{}", r.out);
    let stock = Command::new(env!("CARGO_BIN_EXE_margin")).arg("--version").output().unwrap();
    assert_eq!(String::from_utf8_lossy(&stock.stdout).lines().count(), 1, "the stock binary names none");
    let _ = std::fs::remove_dir_all(&home);
}

/// A registration margin cannot use stops the binary before any command: one line on stderr,
/// exit 2. (Every rule is held by `kinds::tests` in the crate; these three show the exit.)
fn a_wrong_registration_stops_the_binary_at_startup() {
    let home = temp("startup");
    for (child, says) in
        [("dup", "kind \"gauge\" is registered twice"), ("builtin", "kind \"status\" is one of margin's own"), ("twice", "kinds are registered once")]
    {
        let r = run_as(child, &home, &["ls"], "");
        assert_eq!(r.code, Some(2), "{child}: {}", r.err);
        assert_eq!(r.err.lines().count(), 1, "{child}: one line: {}", r.err);
        assert!(r.err.starts_with("margin: ") && r.err.contains(says), "{child}: {}", r.err);
        assert!(r.out.is_empty(), "{child}: no command ran: {}", r.out);
    }
    let _ = std::fs::remove_dir_all(&home);
}
