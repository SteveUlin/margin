//! A trail: notes taken while a change is made, in order, stamped by margin's clock.
//!
//! The reasons behind a change (what was tried, what was turned down, what surprised) exist only
//! while it is being made: the diff does not hold them, and an account written afterwards cannot
//! tell what was thought from what would sound good. So a trail is append-only and margin writes
//! the time: a walk (`walk.rs`) may cite a note, and a reader can tell a reason that was noted from
//! one that was reconstructed.
//!
//! One file per trail, `<project>/.trails/<name>.jsonl`, one note a line.

use crate::store::Store;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;

/// What a note is about, in the order a walk tells them. `landed` marks the change as made: what
/// is noted after it was noted later.
pub const BEATS: &[(&str, &str)] = &[
    ("before", "what was true, and wrong or missing, before the change"),
    ("after", "what is true now"),
    ("tried", "an attempt that was built or run, and dropped"),
    ("rejected", "an alternative turned down without building it"),
    ("proof", "what was run to check it, and what came out"),
    ("surprise", "something that was not what you expected"),
    ("open", "what is still uncertain, or left undone"),
    ("landed", "the change is made (text: its revision); later notes count as later"),
];

/// How a thing is known.
pub const KNOWN: &[&str] = &["ran", "read", "argued"];

/// One note.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub n: usize,
    pub t: String,
    pub beat: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cmd: Option<String>,
}

fn one_of(what: &str, v: &str, names: &[&str]) -> Result<(), String> {
    match names.contains(&v) {
        true => Ok(()),
        false => Err(format!("{what} {v:?} is none of {}", names.join(" "))),
    }
}

fn path(st: &Store, name: &str) -> Result<PathBuf, String> {
    let ok = name.starts_with(|c: char| c.is_ascii_alphanumeric()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !ok {
        return Err(format!("trail {name:?}: a name is letters, digits and - _ ., starting with a letter or digit"));
    }
    Ok(st.dir().join(".trails").join(format!("{name}.jsonl")))
}

/// The trail's notes, oldest first. A trail that does not exist is an error that says how one
/// starts; a line that does not parse is one too, because a note skipped in silence would read as
/// never taken.
pub fn load(st: &Store, name: &str) -> Result<Vec<Note>, String> {
    let p = path(st, name)?;
    let s = std::fs::read_to_string(&p)
        .map_err(|_| format!("no trail {name:?} in project {}: margin trail add {name} before \"…\" starts it", st.project))?;
    s[..whole(&s)].lines().enumerate().map(|(i, l)| serde_json::from_str(l).map_err(|e| format!("{}, line {}: {e}", p.display(), i + 1))).collect()
}

/// How much of a trail's text is whole notes: a last line without its newline was cut off by a crash
/// as it was written, and `add` never said it was taken.
fn whole(s: &str) -> usize {
    s.rfind('\n').map(|i| i + 1).unwrap_or(0)
}

/// Add one note, stamped with `now` (RFC 3339); returns it as written.
pub fn add(st: &Store, name: &str, beat: &str, text: &str, known: Option<&str>, cmd: Option<&str>, now: &str) -> Result<Note, String> {
    one_of("beat", beat, &BEATS.iter().map(|b| b.0).collect::<Vec<_>>())?;
    if let Some(k) = known {
        one_of("--known", k, KNOWN)?;
    }
    let text = text.trim();
    if text.is_empty() {
        return Err("a note needs its text".into());
    }
    if known == Some("ran") && cmd.is_none() {
        return Err("--known ran needs --cmd \"…\": what you ran".into());
    }
    let p = path(st, name)?;
    let _l = st.lock().map_err(|e| e.to_string())?;
    let n = if p.exists() { load(st, name)?.len() + 1 } else { 1 };
    let note = Note { n, t: now.into(), beat: beat.into(), text: text.into(), known: known.map(Into::into), cmd: cmd.map(Into::into) };
    std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let had = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    if whole(&had) < had.len() {
        f.set_len(whole(&had) as u64).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let line = format!("{}\n", serde_json::to_string(&note).unwrap());
    f.write_all(line.as_bytes()).and_then(|_| f.sync_all()).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(note)
}

/// The names of the project's trails.
pub fn names(st: &Store) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(st.dir().join(".trails")) else { return vec![] };
    let mut v: Vec<String> = rd.flatten().filter_map(|e| e.file_name().to_str()?.strip_suffix(".jsonl").map(String::from)).collect();
    v.sort();
    v
}

/// Whether note `n` was taken after the change was marked as landed.
pub fn after_landing(notes: &[Note], n: usize) -> bool {
    notes.iter().take_while(|x| x.n < n).any(|x| x.beat == "landed")
}

/// The trail as text, one note a line and what was run under it.
pub fn text(notes: &[Note]) -> String {
    let mut out = String::new();
    for x in notes {
        let known = x.known.as_deref().map(|k| format!(" [{k}]")).unwrap_or_default();
        out += &format!("{:>3}  {}  {:<8}  {}{known}\n", x.n, x.t, x.beat, x.text);
        if let Some(c) = &x.cmd {
            out += &format!("{:37}$ {c}\n", "");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(name: &str) -> Store {
        let home = std::env::temp_dir().join(format!("margin-trail-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        Store::new(home, "p".into())
    }

    #[test]
    fn notes_are_numbered_stamped_and_read_back_in_order() {
        let s = st("order");
        assert!(load(&s, "fix").unwrap_err().contains("no trail \"fix\" in project p"));
        add(&s, "fix", "before", " stop found nothing ", None, None, "2026-01-01T10:00:00Z").unwrap();
        add(&s, "fix", "proof", "0 of 200 fail", Some("ran"), Some("run-200"), "2026-01-01T11:00:00Z").unwrap();
        add(&s, "fix", "landed", "abc", None, None, "2026-01-01T11:05:00Z").unwrap();
        add(&s, "fix", "open", "None means two things", Some("read"), None, "2026-01-02T09:00:00Z").unwrap();
        let v = load(&s, "fix").unwrap();
        assert_eq!(v.iter().map(|x| x.n).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert_eq!((v[0].text.as_str(), v[1].cmd.as_deref()), ("stop found nothing", Some("run-200")));
        assert!(!after_landing(&v, 2) && after_landing(&v, 4));
        assert_eq!(names(&s), ["fix"]);
        assert!(s.list().is_empty(), "a trail is no board");
        // a note a crash cut short was never taken: it blocks nothing, and the next one is whole
        let p = path(&s, "fix").unwrap();
        std::fs::write(&p, format!("{}{{\"n\":5,\"t", std::fs::read_to_string(&p).unwrap())).unwrap();
        assert_eq!(load(&s, "fix").unwrap().len(), 4);
        assert_eq!(add(&s, "fix", "open", "again", None, None, "2026-01-02T10:00:00Z").unwrap().n, 5);
        assert_eq!(load(&s, "fix").unwrap().len(), 5);
        assert!(text(&v).contains("  2  2026-01-01T11:00:00Z  proof     0 of 200 fail [ran]\n"), "{}", text(&v));
        let _ = std::fs::remove_dir_all(&s.home);
    }

    #[test]
    fn a_note_that_says_too_little_is_refused() {
        let s = st("refused");
        let err = |name: &str, beat: &str, text: &str, known: Option<&str>| add(&s, name, beat, text, known, None, "t").unwrap_err();
        assert!(err("a", "why", "x", None).contains("beat \"why\" is none of before after tried"));
        assert!(err("a", "open", "  ", None).contains("needs its text"));
        assert!(err("a", "proof", "x", Some("ran")).contains("needs --cmd"));
        assert!(err("a", "proof", "x", Some("sure")).contains("ran read argued"));
        assert!(err("../a", "open", "x", None).contains("a name is letters"));
        assert!(names(&s).is_empty());
        let _ = std::fs::remove_dir_all(&s.home);
    }
}
