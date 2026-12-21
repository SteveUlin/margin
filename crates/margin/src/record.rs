//! The record: what the event log keeps so that a board can say later why it is as it is.
//!
//! A board holds the present. A step is removed once it is finished and a card once it is
//! answered, so what they said must be in the log or it is gone. Two things put it there:
//!
//! - every decision and every record event carries `about` (`Event::about`): the block as it was
//!   at that moment (its text, a question's options and suggestion, what it rested on), so the
//!   line can be read after the block is removed or its id is used again;
//! - a writer's own changes to the plan are events too (`KINDS`): a question asked, a claim
//!   made, a step's status, a reworded step, a removal. They are passive: nobody is told, no
//!   handler is run, no daemon is started. They are only there to be read.
//!
//! A rotation drops old events, except these: `keep` says which move to `events.kept.jsonl`.
//! `why.rs` reads all of it back.

use crate::components::status_of;
use crate::doc::{walk, Block, Doc};
use crate::store::{is_decision, Event, State};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The events a content write appends about the plan it changed. All passive.
pub const KINDS: &[&str] = &["asked", "assumed", "set-status", "reworded", "removed"];

/// Is this event part of the record: one of `KINDS`, appended by a write (not a name somebody
/// happened to give `margin emit`), or what a check found?
pub fn is_record(e: &Event) -> bool {
    (KINDS.contains(&e.kind.as_str()) && e.via == "cli") || is_tested(e)
}

/// Is this what an assumption's own check found (checks.rs): it broke, or holds again?
pub fn is_tested(e: &Event) -> bool {
    matches!(e.kind.as_str(), "broke" | "held") && e.via == "check"
}

/// Does this event outlive a rotation? A person's decision, a status that went over one, and the
/// record. Few are written (a person's clicks, a plan's steps), so the file they move to is
/// never rotated itself.
pub fn keep(e: &Event) -> bool {
    is_decision(e) || is_record(e) || e.kind == "overruled"
}

/// The longest text an `about` holds. A decision's text is a sentence or two; the cap is for a
/// note somebody wrote a page into.
const MAX_TEXT: usize = 2000;

fn cut(s: &str) -> Value {
    Value::String(s.chars().take(MAX_TEXT).collect())
}

/// A block as an event remembers it: what it said, what it offered, what it rested on (with the
/// words of each thing, since those blocks go too) and the section it stood in.
pub fn about(d: &Doc, b: &Block) -> Value {
    let mut m = Map::new();
    m.insert("type".into(), json!(b.kind));
    for k in ["title", "text", "path", "note", "why", "suggest", "default", "applies", "check"] {
        if !b.s(k).is_empty() {
            m.insert(k.into(), cut(b.s(k)));
        }
    }
    for k in ["options", "fields", "after"] {
        if let Some(v) = b.f.get(k).filter(|v| !v.is_null()) {
            m.insert(k.into(), v.clone());
        }
    }
    let rests: Vec<Value> = b
        .strs("rests_on")
        .iter()
        .map(|id| match d.find(id) {
            Some(x) => json!({"id": id, "type": x.kind, "text": cut(x.s("text"))}),
            None => json!({"id": id}),
        })
        .collect();
    if !rests.is_empty() {
        m.insert("rests_on".into(), json!(rests));
    }
    if let Some(p) = parent_of(&d.blocks, &b.id).map(|p| if p.s("title").is_empty() { p.id.as_str() } else { p.s("title") }) {
        m.insert("in".into(), json!(p));
    }
    Value::Object(m)
}

fn parent_of<'a>(bs: &'a [Block], id: &str) -> Option<&'a Block> {
    bs.iter().find_map(|b| if b.children.iter().any(|c| c.id == id) { Some(b) } else { parent_of(&b.children, id) })
}

/// One thing a write changed: the block's id, the event's kind, value and `about`.
#[derive(Debug, PartialEq)]
pub struct Change {
    pub id: String,
    pub kind: &'static str,
    pub value: Value,
    pub about: Value,
}

/// Is `b` a block whose changes are recorded? The plan's own (steps, questions, claims), and any
/// block that says what it rests on. Not the rest: a dashboard's rows and a note's paragraphs
/// change all day and explain nothing.
fn recorded(b: &Block) -> bool {
    matches!(b.kind.as_str(), "todo" | "question" | "claim" | "decided") || !b.strs("rests_on").is_empty()
}

/// What a write to the layout changed in the plan, from the board and its decisions before and
/// after. Pure. In the order a reader wants: what went, then what came or changed.
pub fn changes(old: &Doc, old_st: &State, new: &Doc, new_st: &State) -> Vec<Change> {
    let index = |d: &Doc| {
        let mut m: HashMap<String, Block> = HashMap::new();
        walk(&d.blocks, &mut |b, _, _| {
            m.insert(b.id.clone(), Block { children: Vec::new(), ..b.clone() });
        });
        m
    };
    let (was, is) = (index(old), index(new));
    let mut out = Vec::new();
    walk(&old.blocks, &mut |b, _, _| {
        if recorded(b) && !is.contains_key(&b.id) {
            out.push(Change { id: b.id.clone(), kind: "removed", value: json!({"was": last_word(old_st, b)}), about: about(old, b) });
        }
    });
    walk(&new.blocks, &mut |b, _, _| {
        if !recorded(b) {
            return;
        }
        let mut push = |kind, value| out.push(Change { id: b.id.clone(), kind, value, about: about(new, b) });
        let before = was.get(&b.id);
        match (before, b.kind.as_str()) {
            (None, "question") => push("asked", Value::Null),
            (None, "claim") => push("assumed", Value::Null),
            (None, _) => {}
            (Some(o), _) => {
                let mut from = Map::new();
                for k in ["text", "rests_on", "options", "check"] {
                    let v = |b: &Block| b.f.get(k).cloned().unwrap_or(Value::Null);
                    if v(o) != v(b) {
                        from.insert(k.into(), v(o));
                    }
                }
                if !from.is_empty() {
                    push("reworded", json!({"from": from}));
                }
            }
        }
        if b.kind == "todo" {
            let (o, n) = (before.map(|o| status_of(old_st, o)).unwrap_or_else(|| "todo".into()), status_of(new_st, b));
            if o != n {
                push("set-status", json!(n));
            }
        }
    });
    out
}

/// Where a block stood when it was removed: a step's status, a question's answer (null: still
/// open), whether a claim had been struck.
fn last_word(st: &State, b: &Block) -> Value {
    let d = st.decisions.get(&b.id);
    match b.kind.as_str() {
        "todo" => json!(status_of(st, b)),
        "question" => d.filter(|d| matches!(d.kind.as_str(), "pick" | "answer")).map(|d| d.value.clone()).unwrap_or(Value::Null),
        "claim" if d.is_some_and(|d| d.kind == "strike") => json!("struck"),
        "claim" => json!("stood"),
        _ => Value::Null,
    }
}

// ------------------------------------------------------------------ where the code stood

/// The most time a write waits for the version control tool to say where it is. Past it the
/// event goes without: a write must never hang on a repository.
const PATIENCE: Duration = Duration::from_millis(1000);

/// The repository around `dir`: its root and which tool keeps it. A jj repository first: one
/// that shares its directory with git has both.
pub fn repo_root(dir: &Path) -> Option<(&'static str, PathBuf)> {
    dir.ancestors().find_map(|p| {
        if p.join(".jj").is_dir() {
            Some(("jj", p.to_path_buf()))
        } else if p.join(".git").exists() {
            Some(("git", p.to_path_buf()))
        } else {
            None
        }
    })
}

/// Settings of the reader's own that change what git prints, put back: a signature or a color in a
/// commit's text, a file's name in octal. Before the subcommand.
pub const GIT: &[&str] = &["-c", "log.showSignature=false", "-c", "core.quotePath=false", "-c", "color.ui=false"];

/// Which repository `root` is a checkout of: the directory that holds its history, which its other
/// worktrees (git) and workspaces (jj) name too.
pub fn repo_id(vcs: &str, root: &Path) -> String {
    let read = |p: PathBuf| std::fs::read_to_string(p).ok().map(|s| s.trim().to_string());
    let dir = match vcs {
        "jj" => {
            let at = root.join(".jj");
            read(at.join("repo")).map(|p| at.join(p)).unwrap_or_else(|| at.join("repo"))
        }
        _ => {
            let at = root.join(".git");
            let dir = read(at.clone()).and_then(|s| Some(root.join(s.strip_prefix("gitdir:")?.trim()))).unwrap_or(at);
            read(dir.join("commondir")).map(|c| dir.join(c)).unwrap_or(dir)
        }
    };
    std::fs::canonicalize(&dir).unwrap_or(dir).display().to_string()
}

/// Which change was being worked on in `dir`: `{vcs, root, change, on}` in a jj repository (the
/// working copy's change id, which a rebase keeps, and its parent's), `{vcs, root, commit}` in a
/// git one (HEAD: the commit the work sits on). Null outside a repository, or when the tool is
/// missing or slow. Read only: jj is told to leave the working copy unsnapshotted.
pub fn repo_at(dir: &Path) -> Value {
    let Some((vcs, root)) = repo_root(dir) else { return Value::Null };
    let r = root.display().to_string();
    match vcs {
        "jj" => {
            let t = r#"change_id ++ "\n" ++ parents.map(|c| c.change_id()).join(" ") ++ "\n""#;
            let Ok(out) =
                tool(&root, PATIENCE, "jj", &["log", "--ignore-working-copy", "--no-pager", "--color=never", "--no-graph", "-r", "@", "-T", t])
            else {
                return Value::Null;
            };
            let mut l = out.lines();
            match l.next().filter(|c| !c.is_empty()) {
                Some(c) => json!({"vcs": "jj", "root": r, "change": c, "on": l.next().unwrap_or("").split(' ').next().unwrap_or("")}),
                None => Value::Null,
            }
        }
        _ => match tool(&root, PATIENCE, "git", &["rev-parse", "--verify", "HEAD"]) {
            Ok(out) => json!({"vcs": "git", "root": r, "commit": out.trim()}),
            Err(_) => Value::Null,
        },
    }
}

/// Run a program in `dir` with no stdin, for at most `patience`: its stdout, or why not (its
/// last stderr line when it failed).
pub fn tool(dir: &Path, patience: Duration, cmd: &str, args: &[&str]) -> Result<String, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut ch = Command::new(cmd)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{cmd}: {e}"))?;
    // read on threads: a program that fills a pipe nobody drains never exits
    fn drain(r: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut b);
            }
            String::from_utf8_lossy(&b).into_owned()
        })
    }
    let (out, err) = (drain(ch.stdout.take()), drain(ch.stderr.take()));
    let start = Instant::now();
    let status = loop {
        match ch.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() < patience => std::thread::sleep(Duration::from_millis(3)),
            _ => {
                let _ = ch.kill();
                let _ = ch.wait();
                return Err(format!("{cmd} took longer than {:.1}s", patience.as_secs_f64()));
            }
        }
    };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    if status.success() {
        Ok(out)
    } else {
        Err(err.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("it failed and said nothing").trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Op;
    use crate::store::tests::temp_store;

    fn set(id: &str, field: &str, value: Value) -> Op {
        Op::Set { id: id.into(), field: field.into(), value }
    }

    /// The critique's case (2026-12-21): tick a step, remove it, and it was as if it had never
    /// been. Each write says what it did to the plan, in words that outlive the block.
    #[test]
    fn a_finished_and_removed_step_is_in_the_log() {
        let s = temp_store();
        let doc = json!({"id": "plan", "blocks": [{"type": "section", "id": "now", "title": "Now", "children": [
            {"type": "claim", "id": "A1", "text": "one process"},
            {"type": "todo", "id": "t1", "text": "Seed the RNG", "rests_on": ["A1", "Q9"]}]},
            {"type": "text", "id": "p", "text": "a paragraph"}]});
        s.put(serde_json::from_value(doc).unwrap(), None).unwrap();
        let said = |s: &crate::store::Store, from: u64| -> Vec<(String, String, Value)> {
            s.events_since(from).into_iter().map(|e| (e.id, e.kind, e.value)).collect()
        };
        let row = |id: &str, k: &str, v: Value| (id.to_string(), k.to_string(), v);
        assert_eq!(said(&s, 0), [row("A1", "assumed", Value::Null)]);
        s.patch("plan", &[set("t1", "status", json!("doing"))], None).unwrap();
        s.patch("plan", &[set("t1", "status", json!("doing")), set("p", "text", json!("another")), set("t1", "note", json!("n"))], None).unwrap();
        s.patch("plan", &[set("t1", "status", json!("done")), set("t1", "text", json!("Seed it per test"))], None).unwrap();
        assert_eq!(
            said(&s, 1),
            [
                row("t1", "set-status", json!("doing")),
                row("t1", "reworded", json!({"from": {"text": "Seed the RNG"}})),
                row("t1", "set-status", json!("done"))
            ],
            "a status set again, a paragraph and a note are not history"
        );
        let at = s.last_seq();
        s.patch("plan", &[Op::Rm { id: "now".into() }], None).unwrap();
        let e = &s.events_since(at)[1];
        assert_eq!((e.id.as_str(), e.kind.as_str(), &e.value), ("t1", "removed", &json!({"was": "done"})));
        assert_eq!(
            e.about,
            json!({"type": "todo", "text": "Seed it per test", "note": "n", "in": "Now",
                "rests_on": [{"id": "A1", "type": "claim", "text": "one process"}, {"id": "Q9"}]})
        );
        // nobody is told, and no handler asked for everything is run
        assert!(s.events().iter().all(|e| crate::store::is_passive(&e.kind) && !is_decision(e) && keep(e)));
        std::fs::remove_dir_all(&s.home).ok();
    }

    /// A whole-document write that leaves blocks out removes them, and is recorded as `rm` is.
    #[test]
    fn a_whole_document_write_records_what_it_dropped() {
        let s = temp_store();
        s.put(crate::store::tests::plan(), None).unwrap();
        let mut d = s.load("plan").unwrap();
        d.blocks.retain(|b| b.kind != "question");
        let at = s.last_seq();
        s.replace(d, None).unwrap();
        let e = s.events_since(at);
        assert_eq!((e.len(), e[0].id.as_str(), &e[0].value), (1, "Q1", &json!({"was": null})));
        std::fs::remove_dir_all(&s.home).ok();
    }

    #[test]
    fn a_tool_that_hangs_is_given_up_on_and_a_failure_says_why() {
        let d = std::env::temp_dir();
        assert_eq!(tool(&d, PATIENCE, "echo", &["hi"]).unwrap(), "hi\n");
        assert!(tool(&d, Duration::from_millis(30), "sleep", &["5"]).unwrap_err().contains("took longer"));
        assert!(tool(&d, PATIENCE, "ls", &["/no/such/place"]).unwrap_err().contains("/no/such/place"));
        assert!(tool(&d, PATIENCE, "no-such-tool-here", &[]).is_err());
    }

    /// HEAD in a git repository, nothing outside one.
    #[test]
    fn repo_at_reads_git_and_says_nothing_elsewhere() {
        let d = std::env::temp_dir().join(format!("margin-repo-{}", std::process::id()));
        std::fs::create_dir_all(d.join("sub")).unwrap();
        assert_eq!(repo_at(&d.join("sub")), Value::Null);
        let git = |args: &[&str]| tool(&d, Duration::from_secs(20), "git", args);
        if git(&["init", "-q"]).is_err() {
            return; // no git on this machine: nothing to read
        }
        assert_eq!(repo_at(&d), Value::Null, "no commit yet");
        git(&["-c", "user.name=x", "-c", "user.email=x@example.com", "commit", "-q", "--allow-empty", "-m", "one"]).unwrap();
        let head = git(&["rev-parse", "HEAD"]).unwrap();
        assert_eq!(repo_at(&d.join("sub")), json!({"vcs": "git", "root": d.display().to_string(), "commit": head.trim()}));
        std::fs::remove_dir_all(&d).ok();
    }
}
