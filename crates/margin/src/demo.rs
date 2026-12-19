//! `margin demo`: a v0 artifact with every component (plan steps, checks, question cards,
//! assumptions, decided rows, a diff block and an image).
//!
//! The questions teach the current model: a question has no default and nothing is lit until
//! sulin picks. Claude may mark the answer it recommends with `suggest` (a robot after that
//! answer), and every card carries a "talk about this" button.

use crate::doc::{Block, Doc};
use crate::store::Store;
use crate::util::{epoch_now, rfc3339};
use serde_json::json;
use std::path::PathBuf;

/// The demo's files: `$MARGIN_ASSETS`, else the installed copy a nix build compiled in
/// (`MARGIN_ASSETS_BUILTIN`, set in flake.nix: a binary that `margin pin` copied out from behind
/// the nix wrapper still finds them), else the source tree's. The compiled-in path counts only
/// once it exists: the nix build runs the tests before it installs anything.
pub fn assets() -> PathBuf {
    std::env::var("MARGIN_ASSETS")
        .ok()
        .map(PathBuf::from)
        .or_else(|| option_env!("MARGIN_ASSETS_BUILTIN").map(PathBuf::from).filter(|p| p.is_dir()))
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/demo"))
}

pub fn doc() -> Result<Doc, String> {
    let a = assets();
    let a = a.canonicalize().unwrap_or(a);
    let diff = crate::diffblock::compute(
        "d1",
        &a.join("recs.before.ts").to_string_lossy(),
        &a.join("recs.ts").to_string_lossy(),
        Some("apps/web/recs.ts"),
        2,
    );
    let (d, why) = doc_with(diff)?;
    if let Some(why) = why {
        eprintln!("margin demo: {why}\n  the demo's diff block is a plain diff without it");
    }
    Ok(d)
}

/// The showcase around its diff block. Where difftastic could not make one (a dev build, a
/// machine without it: `margin demo` failed there until 2026-12-16), the block is the same
/// change as a plain unified diff, and the reason comes back for the caller to say.
fn doc_with(diff: Result<Block, String>) -> Result<(Doc, Option<String>), String> {
    let a = assets();
    let a = a.canonicalize().unwrap_or(a);
    let (diff, why) = match diff {
        Ok(b) => (b, None),
        Err(why) => {
            let read = |name: &str| std::fs::read_to_string(a.join(name)).map_err(|e| format!("{}: {e}", a.join(name).display()));
            (crate::diffblock::plain("d1", &read("recs.before.ts")?, &read("recs.ts")?, "apps/web/recs.ts", 2), Some(why))
        }
    };
    let mut d = plan(&a)?;
    if let Some(sec) = d.blocks.iter_mut().find(|b| b.id == "changed") {
        sec.children.push(diff);
    }
    Ok((d, why))
}

/// The showcase without its diff block, which needs difftastic (absent in the nix build's
/// sandbox, where the tests also run).
fn plan(a: &std::path::Path) -> Result<Doc, String> {
    let now = epoch_now();
    serde_json::from_value(json!({
        "id": "plan", "title": "fix recs flake", "kind": "demo",
        "blocks": [
            {"type": "section", "id": "steps", "title": "Steps", "children": [
                {"type": "todo", "id": "t1", "text": "Reproduce the flaky test", "note": "1 in 20 runs", "status": "done"},
                {"type": "todo", "id": "t2", "text": "Find the unseeded draw", "note": "sampleBeta", "status": "done"},
                {"type": "todo", "id": "t3", "text": "Seed RNG per test name", "status": "doing"},
                {"type": "todo", "id": "t4", "text": "Run the suite 200 times"}
            ]},
            {"type": "progress", "id": "p", "of": "steps"},
            {"type": "timer", "id": "clock", "since": rfc3339(now - 842.0), "label": "this turn"},
            {"type": "section", "id": "checks", "title": "Checks", "children": [
                {"type": "status", "id": "c1", "text": "deno test apps/web", "state": "running", "result": "12/20",
                 "spark": [2, 3, 2, 4, 5, 4, 6, 7, 6, 8, 9, 8]},
                {"type": "status", "id": "c2", "text": "deno lint", "state": "pass", "result": "clean"},
                {"type": "status", "id": "c3", "text": "check.py recs", "state": "fail", "result": "2 tells", "target": "https://example.com/recs/check"}
            ]},
            {"type": "section", "id": "inbox", "title": "Open questions", "note": "pick an answer, or talk about it; the robot marks the suggested answer", "children": [
                {"type": "question", "id": "Q1", "text": "MCP server in v0, or CLI only?", "options": ["cli", "mcp", "both"], "suggest": "cli",
                 "why": "CLI works today with zero config; MCP adds typed tools"},
                {"type": "question", "id": "Q2", "text": "Keep build logs after a session?", "options": ["keep", "30d", "drop"]}
            ]},
            {"type": "section", "id": "assume", "title": "Assumptions", "note": "strike to correct", "children": [
                {"type": "claim", "id": "A1", "text": "CI runs tests in one process"},
                {"type": "claim", "id": "A2", "text": "Zellij runs over ssh, not locally"}
            ]},
            {"type": "section", "id": "decided", "title": "Rules in force", "children": [
                {"type": "decided", "id": "D1", "text": "Seed from the test name", "by": "claude", "at": rfc3339(now - 600.0)},
                {"type": "decided", "id": "D2", "text": "Rust for toolkit, app and plugin", "by": "you", "at": rfc3339(now - 3600.0)}
            ]},
            {"type": "section", "id": "changed", "title": "Changed this turn", "note": "recs.ts +3 -1", "children": []},
            {"type": "section", "id": "explain", "title": "How the matcher reaches you", "folded": true, "children": [
                {"type": "image", "id": "g1", "path": a.join("graph.png").to_string_lossy(), "alt": "matcher pipeline (graphviz)", "rows": 12},
                {"type": "text", "id": "x1", "text": "Events land in a jsonl log; the matcher tails it and runs an enabled job, whose result comes back as a claude line.", "style": "note"}
            ]},
            {"type": "link", "id": "pr", "text": "PR #412 notes", "target": "https://github.com/example/web/pull/412"}
        ]
    }))
    .map_err(|e| e.to_string())
}

/// Create the demo artifact `plan`, or reset it when it is the demo's own (kind `demo`). A
/// `plan` that is someone's work is refused: the demo is a creating command, and it once
/// replaced whatever `plan` held.
pub fn setup(st: &Store) -> Result<u64, String> {
    if let Ok(d) = st.load("plan") {
        if d.kind != "demo" {
            return Err(format!("plan already exists (rev {}) and is not the demo's; run the demo in another project (--project demo), or remove it with margin rm plan --yes", d.rev));
        }
    }
    // a fresh start: drop old decisions and events for the demo artifact
    let _ = std::fs::remove_file(st.state_path("plan"));
    let _ = std::fs::remove_dir_all(st.art("plan").join("view"));
    st.put(doc()?, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::walk;

    /// Without difftastic the demo still opens: its diff block is the same change as a plain
    /// unified diff (the block's `text` form), with its counts, and the reason is kept.
    #[test]
    fn the_demo_falls_back_to_a_plain_diff_without_difftastic() {
        let (d, why) = doc_with(Err("difft (difftastic) not found".into())).unwrap();
        assert_eq!(why.as_deref(), Some("difft (difftastic) not found"));
        let diff = d.find("d1").expect("the diff block");
        let text = diff.s("text");
        assert_eq!((diff.kind.as_str(), diff.s("path")), ("diff", "apps/web/recs.ts"));
        assert!(text.starts_with("@@ -") && text.lines().any(|l| l.starts_with('+')) && text.lines().any(|l| l.starts_with('-')), "{text}");
        let count = |c: char| text.lines().filter(|l| l.starts_with(c)).count() as u64;
        assert_eq!((diff.f["adds"].as_u64(), diff.f["dels"].as_u64()), (Some(count('+')), Some(count('-'))));
        walk(&d.blocks, &mut |b, _, _| crate::doc::check_block(b).expect("a block margin accepts"));
    }

    /// The showcase teaches the current question model: no default, no "applies", an optional
    /// `suggest` that is one of the options.
    #[test]
    fn questions_have_no_default_and_suggest_an_option() {
        let d = plan(&assets()).unwrap();
        let (mut questions, mut suggested) = (0, 0);
        walk(&d.blocks, &mut |b, _, _| {
            assert!(!b.s("note").contains("default"), "{}: {}", b.id, b.s("note"));
            if b.kind == "question" {
                questions += 1;
                for f in ["default", "applies", "applied", "takes_at"] {
                    assert!(b.opt(f).is_none(), "{} still has `{f}`", b.id);
                }
                if let Some(s) = b.opt("suggest") {
                    suggested += 1;
                    assert!(b.strs("options").iter().any(|o| o == s), "{}: suggest {s} is not an option", b.id);
                }
            }
        });
        assert!(questions >= 2 && suggested >= 1, "{questions} questions, {suggested} suggested");
    }
}
