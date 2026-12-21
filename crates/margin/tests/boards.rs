//! The fixture boards of `tests/shot/boards/` are the gallery's board pictures: `tools/gallery`
//! writes each into a store of its own at one pinned time and shoots `margin view` at a later
//! one. A picture can only be a golden when its frame is the same on every run, so this holds
//! each fixture to that without a terminal: two stores, written and drawn under the pinned
//! clock, give the same bytes at both of the gallery's widths. It also holds the list to its
//! notes: every fixture has its line in `tools/gallery_notes.txt`, and every line a fixture.

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_margin");
/// The times and widths `tools/gallery.py` uses (BOARD_T0, BOARD_T1, BOARD_WIDTHS).
const T0: &str = "2026-12-01T10:00:00Z";
const T1: &str = "2026-12-01T10:07:00Z";
const WIDTHS: [&str; 2] = ["104", "46"];
/// The gallery's name for a board picture's component; its notes are under `[margin::board]`.
const COMPONENT: &str = "margin::board";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixtures() -> Vec<(String, String)> {
    let dir = repo().join("tests/shot/boards");
    let mut out: Vec<(String, String)> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|f| f.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .map(|p| (p.file_stem().unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(&p).unwrap()))
        .collect();
    out.sort();
    out
}

/// Run margin in the store `root`, at `now`, with nothing on PATH: (stdout, stderr, exit code).
fn margin(root: &Path, now: &str, argv: &[&str], stdin: &str) -> (String, String, i32) {
    std::fs::create_dir_all(root.join("work")).unwrap();
    let mut c = Command::new(BIN);
    c.args(argv)
        .current_dir(root.join("work"))
        .env("HOME", root)
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("MARGIN_HOME", root.join("home"))
        .env("MARGIN_PROJECT", "demo")
        .env("MARGIN_HOST", "plain")
        .env("MARGIN_MOTION", "off")
        .env("MARGIN_NOW", now)
        .env("TZ", "UTC")
        // a fixture that needed a tool at drawing time (difftastic for a diff) would make its
        // picture depend on the machine: nothing is on PATH here
        .env("PATH", "")
        .env_remove("MARGIN_CONFIG")
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("ZELLIJ")
        .env_remove("ZELLIJ_SESSION_NAME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    common::feed(&mut ch, stdin);
    let out = ch.wait_with_output().unwrap();
    (String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned(), out.status.code().unwrap_or(-1))
}

#[test]
fn every_fixture_board_draws_the_same_frame_from_two_stores() {
    let all = fixtures();
    assert!(all.len() >= 5, "the first set is five boards; found {:?}", all.iter().map(|f| &f.0).collect::<Vec<_>>());
    let base = std::env::temp_dir().join(format!("margin-boards-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    for (name, json) in &all {
        let frames: Vec<Vec<String>> = ["a", "b"]
            .iter()
            .map(|store| {
                let root = base.join(name).join(store);
                let (_, err, code) = margin(&root, T0, &["new", name], json);
                assert_eq!(code, 0, "margin new {name}: {err}");
                // as tools/gallery.py: what was decided and found on the board, in a file beside it
                let state = repo().join("tests/shot/boards").join(format!("{name}.state"));
                if state.exists() {
                    std::fs::copy(state, root.join("home/demo").join(name).join("state.json")).unwrap();
                }
                WIDTHS
                    .iter()
                    .map(|w| {
                        let (out, err, code) = margin(&root, T1, &["render", name, "--width", w, "--height", "60", "--ansi"], "");
                        assert_eq!(code, 0, "margin render {name} --width {w}: {err}");
                        out
                    })
                    .collect()
            })
            .collect();
        for (k, w) in WIDTHS.iter().enumerate() {
            assert!(frames[0][k] == frames[1][k], "{name} at {w} cells: two stores under one clock drew different frames");
            // written at T0 and drawn seven minutes later: the title says so, which is the pinned clock at work
            assert!(frames[0][k].contains("7m ago"), "{name} at {w} cells: no \"7m ago\" in the title");
        }
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn every_fixture_board_has_its_note_and_every_note_a_fixture() {
    let notes = std::fs::read_to_string(repo().join("tools/gallery_notes.txt")).unwrap();
    let mut mine = BTreeSet::new();
    let mut inside = false;
    for line in notes.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if line.starts_with('[') {
            inside = line.starts_with(&format!("[{COMPONENT}]"));
        } else if let (true, Some((state, _))) = (inside, line.split_once(':')) {
            mine.insert(state.trim().to_string());
        }
    }
    let have: BTreeSet<String> = fixtures().into_iter().map(|f| f.0).collect();
    assert_eq!(mine, have, "the notes under [{COMPONENT}] in tools/gallery_notes.txt (left) and the boards in tests/shot/boards/ (right)");
}

/// `margin render --mouse` draws what a pane with mouse reporting on draws, which is what
/// `margin view` starts as: a click target in place of each `mg:` token. The gallery sizes a
/// board's pane from that frame, so it has to be the pane's and not the plain one.
#[test]
fn render_with_the_mouse_on_shows_no_tokens() {
    let (_, json) = fixtures().into_iter().find(|f| f.0 == "mixed").expect("tests/shot/boards/mixed.json");
    let root = std::env::temp_dir().join(format!("margin-boards-mouse-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (_, err, code) = margin(&root, T0, &["new", "mixed"], &json);
    assert_eq!(code, 0, "margin new mixed: {err}");
    let (plain, _, _) = margin(&root, T1, &["render", "mixed", "--width", "104", "--height", "60"], "");
    assert!(plain.contains("mg:pick/q1="), "without the mouse a question's options are tokens to select:\n{plain}");
    let (out, err, code) = margin(&root, T1, &["render", "mixed", "--width", "104", "--height", "60", "--mouse"], "");
    assert_eq!(code, 0, "margin render --mouse: {err}");
    assert!(!out.contains("mg:"), "with the mouse on nothing is a token:\n{out}");
    assert!(out.contains("Wait for the soak") && out.lines().count() == 60, "the frame is still the whole board at the size asked:\n{out}");
    let _ = std::fs::remove_dir_all(&root);
}
