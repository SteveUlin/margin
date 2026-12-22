//! `margin show <board> --md`: a board as Markdown, with the person's decisions merged in, for
//! where a pane cannot go: a pull request's description, a chat message, a note.
//!
//! It writes what a reader of the pane would read, not what the pane draws: sections become
//! headings, todos a checklist, a table a Markdown table, a question its answer. A block the
//! pane draws as a picture (a plot, a timeline's bars, a meter) becomes one line of its numbers
//! or its name in italics, so nothing on the board is left out without a trace. Expired blocks
//! are left out, as the pane leaves them out. A muted block says ` _(muted)_` once, after its
//! first line. A kind registered in this binary is written as the pane draws it, in a text block;
//! a kind it was not built with is one line naming it.

use crate::doc::{Block, Doc};
use crate::store::State;
use serde_json::Value;

/// How wide a registered kind is drawn as text: a pull request's or a chat's code block.
const MD_WIDTH: u16 = 72;

/// The board as Markdown, at `now` (epoch seconds: what has expired by then is left out).
pub fn markdown(d: &Doc, s: &State, now: f64) -> String {
    let mut out = format!("# {}\n\n", one_line(if d.title.is_empty() { &d.id } else { &d.title }));
    if !d.purpose.is_empty() {
        out += &format!("_{}_\n\n", one_line(&d.purpose));
    }
    let mut w = Writer { s, now, out, list: false, muted: crate::doc::muted(d), under_muted: false, mark: false };
    for b in &d.blocks {
        w.block(b, 2, 0);
    }
    w.end_list();
    let mut out = w.out.trim_end().to_string();
    out.push('\n');
    out
}

struct Writer<'a> {
    s: &'a State,
    now: f64,
    out: String,
    /// The last thing written was a list item: a paragraph after it needs a blank line first.
    list: bool,
    /// The ids drawn muted (`doc::muted`), and whether the block being written is inside one.
    muted: std::collections::HashSet<String>,
    under_muted: bool,
    /// The next heading, item or paragraph is the first line of a muted block: it says so.
    mark: bool,
}

impl Writer<'_> {
    fn end_list(&mut self) {
        if self.list {
            self.out.push('\n');
            self.list = false;
        }
    }
    /// ` _(muted)_` after the first line a muted block writes (once: what is inside it is muted too).
    fn muted_tag(&mut self) -> &'static str {
        if std::mem::take(&mut self.mark) {
            " _(muted)_"
        } else {
            ""
        }
    }
    fn para(&mut self, text: &str) {
        self.end_list();
        // a fence, a table or a rule would break with words after it: its tag is a line above it
        if ["```", "~~~", "|", "---"].iter().any(|p| text.starts_with(p)) {
            if !self.muted_tag().is_empty() {
                self.out += "_(muted)_\n\n";
            }
            self.out += text;
        } else {
            self.out += text;
            let tag = self.muted_tag();
            self.out += tag;
        }
        self.out += "\n\n";
    }
    fn item(&mut self, depth: usize, text: &str) {
        // a counted bullet carries its number in its text (`1. **Seeds** …`), as the pane draws it
        let digits = text.chars().take_while(char::is_ascii_digit).count();
        let counted = digits > 0 && text[digits..].starts_with(". ");
        let marker = if counted { "" } else { "- " };
        let tag = self.muted_tag();
        self.out += &format!("{}{marker}{}{tag}\n", "  ".repeat(depth), text);
        self.list = true;
    }

    /// `level`: the heading level a section here takes; `depth`: the list nesting of an item.
    fn block(&mut self, b: &Block, level: usize, depth: usize) {
        if b.opt("expires").and_then(crate::util::parse_rfc3339).is_some_and(|t| t <= self.now) {
            return;
        }
        let was = self.under_muted;
        if self.muted.contains(&b.id) {
            self.mark |= !was;
            self.under_muted = true;
        }
        self.write(b, level, depth);
        self.under_muted = was;
        self.mark = false;
    }

    fn write(&mut self, b: &Block, level: usize, depth: usize) {
        let dec = self.s.decisions.get(&b.id);
        match b.kind.as_str() {
            "section" => {
                let title = one_line(b.s("title"));
                let note = b.opt("note").map(|n| format!(" — {}", one_line(n))).unwrap_or_default();
                if !title.is_empty() {
                    self.para(&format!("{} {title}{note}", "#".repeat(level.min(6))));
                }
                self.children(b, level + 1, 0);
                // what follows the section is not one of its items
                self.end_list();
            }
            "tabs" | "columns" | "graph" | "stops" => self.children(b, level, depth),
            "text" => {
                let t = b.s("text");
                let q = b.f.get("quote").and_then(Value::as_u64).unwrap_or(0).min(4) as usize;
                let text = if q > 0 { t.lines().map(|l| format!("{} {l}", ">".repeat(q))).collect::<Vec<_>>().join("\n") } else { t.to_string() };
                let text = names(&text);
                self.para(&text);
            }
            "code" => {
                let fence = if b.s("text").contains("```") { "~~~~" } else { "```" };
                self.para(&format!("{fence}{}\n{}\n{fence}", b.s("language"), b.s("text").trim_end_matches('\n')));
            }
            "rule" => self.para("---"),
            "bullet" => {
                let box_ = match b.s("task") {
                    "done" => "[x] ",
                    "open" => "[ ] ",
                    _ => "",
                };
                self.item(depth, &format!("{box_}{}", one_line(b.s("text"))));
                self.children(b, level, depth + 1);
            }
            "todo" => {
                let status = crate::components::status_of(self.s, b);
                let text = one_line(b.s("text"));
                let line = match status.as_str() {
                    "done" => format!("[x] {text}"),
                    "skipped" => format!("[ ] ~~{text}~~ _(skipped)_"),
                    "todo" => format!("[ ] {text}"),
                    other => format!("[ ] {text} _({other})_"),
                };
                let note = b.opt("note").map(|n| format!(" · {}", one_line(n))).unwrap_or_default();
                self.item(depth, &format!("{line}{note}"));
            }
            "question" => {
                let q = format!("**{}** {}", b.id, one_line(b.s("text")));
                let answer = match dec {
                    Some(d) if d.kind == "pick" => format!(" → **{}**", d.value.as_str().unwrap_or("")),
                    Some(d) if d.kind == "answer" => format!(" → {}", answer_text(&d.value)),
                    _ => {
                        let opts: Vec<String> =
                            b.f.get("options")
                                .and_then(Value::as_array)
                                .map(|o| {
                                    o.iter()
                                        .filter_map(Value::as_str)
                                        .map(|o| if o == b.s("suggest") { format!("{o} (suggested)") } else { o.to_string() })
                                        .collect()
                                })
                                .unwrap_or_default();
                        if opts.is_empty() {
                            " _(open)_".to_string()
                        } else {
                            format!(" _(open: {})_", opts.join(" / "))
                        }
                    }
                };
                self.item(depth, &format!("{q}{answer}"));
            }
            "claim" => {
                let text = one_line(b.s("text"));
                let line = match dec {
                    Some(d) if d.kind == "strike" => {
                        let why = d.reason.as_deref().map(|r| format!(": {}", one_line(r))).unwrap_or_default();
                        format!("~~{text}~~ _(struck{why})_")
                    }
                    _ if crate::checks::broke(self.s, &b.id) => format!("{text} _(assumed; broken)_"),
                    _ => format!("{text} _(assumed)_"),
                };
                let ack = b.opt("ack").map(|a| format!(" — {}", one_line(a))).unwrap_or_default();
                self.item(depth, &format!("{line}{ack}"));
            }
            "decided" => self.item(depth, &format!("**Decided:** {}", one_line(b.s("text")))),
            "link" => {
                let label = if b.s("text").is_empty() { b.s("target") } else { b.s("text") };
                self.item(depth, &link(label, b.s("target")));
            }
            "row" | "status" | "span" | "node" => {
                let mark = match b.kind.as_str() {
                    "row" => glyph_word(b.s("glyph")),
                    "status" => b.s("state").to_string(),
                    "span" => b.s("lane").to_string(),
                    _ => String::new(),
                };
                let text = if b.s("text").is_empty() { b.s("title") } else { b.s("text") };
                let text = link(&one_line(text), b.s("target"));
                let aside = [b.s("aside"), b.s("result"), b.s("status")]
                    .into_iter()
                    .find(|x| !x.is_empty())
                    .map(|x| format!(" — {}", one_line(x)))
                    .unwrap_or_default();
                let mark = if mark.is_empty() { String::new() } else { format!("`{mark}` ") };
                self.item(depth, &format!("{mark}{text}{aside}"));
                self.children(b, level, depth + 1);
            }
            // a stop: its words, then what it holds, its branches one level in
            "stop" => {
                let (name, text) = (one_line(b.s("name")), one_line(b.s("text")));
                let head = match (name.as_str(), text.as_str()) {
                    ("", t) => format!("**{t}**"),
                    (n, "") => format!("**{n}**"),
                    (n, t) => format!("**{n}** {t}"),
                };
                let word = if b.flag("guess") { "guess" } else { b.s("role") };
                let word = match (word, b.flag("rebuilt")) {
                    ("" | "through", false) => String::new(),
                    ("" | "through", true) => " _(rebuilt afterwards)_".into(),
                    (w, r) => format!(" _({w}{})_", if r { ", rebuilt afterwards" } else { "" }),
                };
                let takes = b.opt("takes").map(|t| format!("↓ {} — ", one_line(t))).unwrap_or_default();
                self.item(depth, &format!("{takes}{head}{word}"));
                for l in b.s("why").lines().chain(b.opt("risk")).filter(|l| !l.trim().is_empty()) {
                    self.item(depth + 1, &one_line(l));
                }
                self.children(b, level, depth + 1);
            }
            "timeline" => self.children(b, level, depth),
            // in order, as the narrow pane lists it: one step an item, its lane first
            "strip" => {
                for (n, lane, text) in crate::kinds::strip_steps(b) {
                    self.item(depth, &format!("{n}. {}: {}", one_line(&lane), one_line(&text)));
                }
            }
            "table" => self.table(b),
            "progress" => {
                let label = b.opt("label").map(|l| format!("{} ", one_line(l))).unwrap_or_default();
                let v =
                    b.f.get("value").and_then(Value::as_f64).map(|v| format!("{:.0}%", (v * 100.0).clamp(0.0, 100.0))).unwrap_or_else(|| "—".into());
                self.item(depth, &format!("{label}{v}"));
            }
            "meter" => {
                let num = |k: &str| b.f.get(k).and_then(Value::as_f64);
                let unit = b.opt("unit").map(|u| format!(" {u}")).unwrap_or_default();
                let used = num("used").map(fmt_num).unwrap_or_else(|| "?".into());
                let limit = num("limit").map(|l| format!(" of {}", fmt_num(l))).unwrap_or_default();
                let label = if b.s("label").is_empty() { b.id.as_str() } else { b.s("label") };
                self.item(depth, &format!("{}: {used}{limit}{unit}", one_line(label)));
            }
            // a delta inside a trail is its text
            "diff" if b.flag("bare") => {
                let t = crate::diffblock::as_text(b);
                self.para(&format!("```diff\n{}\n```", t.trim_end_matches('\n')));
            }
            "diff" => {
                let verdict = dec.and_then(|d| d.value.as_str()).map(|v| format!(" _({v})_")).unwrap_or_default();
                self.item(depth, &format!("diff `{}`{verdict}", one_line(b.s("path"))));
                if !b.s("why").is_empty() {
                    self.para(b.s("why"));
                }
                let t = crate::diffblock::as_text(b);
                if !t.is_empty() {
                    self.para(&format!("```diff\n{}\n```", t.trim_end_matches('\n')));
                }
            }
            other => {
                // a kind registered in this binary: what the pane draws, as text
                if let Some(lines) = crate::kinds::registered_text(b, MD_WIDTH, self.now) {
                    self.para(&format!("```text\n{}\n```", lines.join("\n")));
                    return;
                }
                let label = [b.s("title"), b.s("label"), b.s("text")]
                    .into_iter()
                    .find(|x| !x.is_empty())
                    .map(|x| format!(": {}", one_line(x)))
                    .unwrap_or_default();
                // a kind another binary registered: kept on the board, unknown here
                let unknown = if crate::doc::kind(other).is_none() { ", a kind this margin was not built with" } else { "" };
                self.item(depth, &format!("_[{other} {}{label}{unknown}]_", b.id));
            }
        }
    }

    fn children(&mut self, b: &Block, level: usize, depth: usize) {
        for c in &b.children {
            self.block(c, level, depth);
        }
    }

    fn table(&mut self, b: &Block) {
        let cols: Vec<(String, String, bool)> =
            b.f.get("columns")
                .and_then(Value::as_array)
                .map(|cs| {
                    cs.iter()
                        .filter(|c| c["kind"].as_str() != Some("graph"))
                        .filter_map(|c| {
                            let key = c["key"].as_str()?.to_string();
                            let title = c["title"].as_str().filter(|t| !t.is_empty()).unwrap_or(&key).to_string();
                            Some((key, title, c["kind"].as_str() == Some("state")))
                        })
                        .collect()
                })
                .unwrap_or_default();
        if cols.is_empty() {
            return;
        }
        let rows: Vec<&Block> = b
            .children
            .iter()
            .filter(|r| r.kind == "tr" && !r.opt("expires").and_then(crate::util::parse_rfc3339).is_some_and(|t| t <= self.now))
            .collect();
        let mut t = format!(
            "| {} |\n|{}|\n",
            cols.iter().map(|(_, t, _)| cell_text(t)).collect::<Vec<_>>().join(" | "),
            cols.iter().map(|_| "---").collect::<Vec<_>>().join("|")
        );
        for r in &rows {
            let cells = r.f.get("cells");
            let line: Vec<String> = cols
                .iter()
                .map(|(k, _, state)| cells.and_then(|c| c.get(k)).map(|v| if *state { glyph_word(&cell(v)) } else { cell(v) }).unwrap_or_default())
                .collect();
            t += &format!("| {} |\n", line.join(" | "));
        }
        if let Some(totals) = b.f.get("totals").filter(|v| v.is_object()) {
            let line: Vec<String> = cols.iter().map(|(k, _, _)| totals.get(k).map(|v| format!("**{}**", cell(v))).unwrap_or_default()).collect();
            t += &format!("| {} |\n", line.join(" | "));
        }
        if rows.is_empty() {
            if let Some(ds) = b.opt("rows") {
                t += &format!("\n_(rows from dataset {ds})_\n");
            } else if let Some(e) = b.opt("empty") {
                t += &format!("\n_{}_\n", one_line(e));
            }
        }
        self.para(t.trim_end());
    }
}

/// A cell's value as text a Markdown table holds: a run list as its outcomes, `[added, removed]`
/// as `+a -r`, a pill or bar object as its word or numbers; never a `|` or a line break.
fn cell(v: &Value) -> String {
    let s = match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Array(a) if a.len() == 2 && a.iter().all(Value::is_number) => format!("+{} -{}", a[0], a[1]),
        Value::Array(a) => a.iter().map(cell).collect::<Vec<_>>().join(" "),
        Value::Object(o) => match (o.get("pill"), o.get("bar")) {
            (Some(p), _) => cell(p),
            (_, Some(Value::Array(nm))) if nm.len() == 2 => format!("{}/{}", cell(&nm[0]), cell(&nm[1])),
            (_, Some(b)) => cell(b),
            _ => v.to_string(),
        },
    };
    cell_text(&s)
}

fn cell_text(s: &str) -> String {
    one_line(s).replace('|', "\\|")
}

/// One line: breaks become spaces, so a list item or a heading stays one; a name badge
/// (`@[sam]`) reads as `@sam`.
fn one_line(s: &str) -> String {
    names(&s.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// `@[sam]` as `@sam`: margin's name markup, which Markdown would print as written.
fn names(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("@[") {
        let Some(j) = rest[i + 2..].find(']') else { break };
        out += &rest[..i];
        out.push('@');
        out += &rest[i + 2..i + 2 + j];
        rest = &rest[i + 3 + j..];
    }
    out + rest
}

fn link(label: &str, target: &str) -> String {
    if target.starts_with("http://") || target.starts_with("https://") {
        format!("[{label}]({target})")
    } else {
        label.to_string()
    }
}

/// A row's glyph as a word a reader of text understands.
fn glyph_word(g: &str) -> String {
    match g {
        "done" | "ok" => "ok",
        "fail" => "fail",
        "spin" => "running",
        "you" | "bell" => "waiting",
        "perm" | "lock" => "needs permission",
        "idle" => "idle",
        "ended" => "ended",
        other => other,
    }
    .to_string()
}

fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v:.2}")
    }
}

fn answer_text(v: &Value) -> String {
    match v {
        Value::String(t) => format!("“{}”", one_line(t)),
        Value::Object(o) => o.iter().map(|(k, v)| format!("{k}: {}", cell(v))).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Decision;
    use serde_json::json;

    fn doc(v: Value) -> Doc {
        serde_json::from_value(v).unwrap()
    }
    fn decided(s: &mut State, id: &str, kind: &str, value: Value) {
        s.decisions.insert(
            id.into(),
            serde_json::from_value::<Decision>(json!({"kind": kind, "value": value, "by": "you", "at": "2026-12-19T00:00:00Z"})).unwrap(),
        );
    }
    const NOW: f64 = 1_797_000_000.0;

    #[test]
    fn a_plan_reads_as_headings_a_checklist_and_its_answers() {
        let d = doc(json!({"id": "plan", "title": "Fix the flake", "purpose": "CI green", "blocks": [
            {"type": "section", "id": "now", "title": "Now", "children": [
                {"type": "todo", "id": "t1", "text": "Reproduce it", "status": "done", "note": "1 in 40"},
                {"type": "todo", "id": "t2", "text": "Seed the RNG", "status": "doing"},
                {"type": "todo", "id": "t3", "text": "Ask CI | infra"}]},
            {"type": "section", "id": "ask", "title": "Needs you", "children": [
                {"type": "question", "id": "Q1", "text": "Seed from what?", "options": ["test-name", "run-id"], "suggest": "test-name"},
                {"type": "question", "id": "Q2", "text": "Tag name?"},
                {"type": "question", "id": "Q3", "text": "Shard?", "options": ["yes", "no"]},
                {"type": "claim", "id": "A1", "text": "CI runs one process"},
                {"type": "claim", "id": "A2", "text": "Tests are independent", "ack": "re-checked: they share a temp dir"}]},
            {"type": "text", "id": "p", "text": "A paragraph\nover two lines."},
            {"type": "bullet", "id": "b1", "text": "**Seeds** come from the name", "children": [{"type": "bullet", "id": "b2", "text": "and the shard", "task": "done"}]},
            {"type": "code", "id": "c", "language": "sh", "text": "cargo test\n"},
            {"type": "text", "id": "gone", "text": "expired", "expires": "2026-01-01T00:00:00Z"}]}));
        let mut s = State::default();
        decided(&mut s, "t3", "status", json!("skipped"));
        decided(&mut s, "Q2", "answer", json!("flaky-seed"));
        decided(&mut s, "Q3", "pick", json!("no"));
        s.decisions.insert(
            "A2".into(),
            serde_json::from_value(json!({"kind": "strike", "value": true, "by": "you", "at": "2026-12-19T00:00:00Z", "reason": "they share /tmp"}))
                .unwrap(),
        );
        let md = markdown(&d, &s, NOW);
        let want = "# Fix the flake

_CI green_

## Now

- [x] Reproduce it · 1 in 40
- [ ] Seed the RNG _(doing)_
- [ ] ~~Ask CI | infra~~ _(skipped)_

## Needs you

- **Q1** Seed from what? _(open: test-name (suggested) / run-id)_
- **Q2** Tag name? → “flaky-seed”
- **Q3** Shard? → **no**
- CI runs one process _(assumed)_
- ~~Tests are independent~~ _(struck: they share /tmp)_ — re-checked: they share a temp dir

A paragraph
over two lines.

- **Seeds** come from the name
  - [x] and the shard

```sh
cargo test
```
";
        assert_eq!(md, want, "\n{md}");
    }

    #[test]
    fn a_dashboard_reads_as_a_table_and_rows_with_their_state() {
        let d = doc(json!({"id": "svc", "title": "", "blocks": [
            {"type": "tabs", "id": "tabs", "children": [
                {"type": "section", "id": "all", "title": "All", "note": "5 services", "children": [
                    {"type": "table", "id": "t", "columns": [{"key": "g", "kind": "graph"}, {"key": "name", "title": "Service"}, {"key": "runs", "kind": "runs"}, {"key": "lines", "kind": "diff"}, {"key": "st", "kind": "pill"}],
                     "totals": {"name": "Total"},
                     "children": [
                        {"type": "tr", "id": "r1", "cells": {"name": "ingest | worker", "runs": ["ok", "fail"], "lines": [12, 3], "st": {"pill": "blocked", "color": "red"}}},
                        {"type": "tr", "id": "r2", "cells": {"name": "mailer"}, "expires": "2026-01-01T00:00:00Z"}]},
                    {"type": "table", "id": "live", "rows": "latency", "columns": [{"key": "p50"}]}]}]},
            {"type": "row", "id": "ci", "glyph": "spin", "text": "CI on main", "aside": "3/7 checks", "target": "https://ci.example/1"},
            {"type": "status", "id": "s", "text": "tests", "state": "fail", "result": "exit 2"},
            {"type": "meter", "id": "tok", "label": "tokens", "used": 412000, "limit": 1000000, "unit": "tok"},
            {"type": "plot", "id": "lat", "title": "latency"},
            {"type": "rule", "id": "r"}]}));
        let md = markdown(&d, &State::default(), NOW);
        let want = "# svc

## All — 5 services

| Service | runs | lines | st |
|---|---|---|---|
| ingest \\| worker | ok fail | +12 -3 | blocked |
| **Total** |  |  |  |

| p50 |
|---|

_(rows from dataset latency)_

- `running` [CI on main](https://ci.example/1) — 3/7 checks
- `fail` tests — exit 2
- tokens: 412000 of 1000000 tok
- _[plot lat: latency]_

---
";
        assert_eq!(md, want, "\n{md}");
    }

    #[test]
    fn counted_bullets_names_and_state_cells_read_as_words() {
        let d = doc(json!({"id": "w", "title": "Work", "blocks": [
            {"type": "bullet", "id": "r1", "text": "1. **Order**: billing first, @[sam] leads"},
            {"type": "bullet", "id": "r2", "text": "12. no alerts"},
            {"type": "bullet", "id": "r3", "text": "1.5 is not a count"},
            {"type": "text", "id": "p", "text": "@[marcus] is out; @[ unclosed"},
            {"type": "table", "id": "t", "columns": [{"key": "st", "kind": "state"}, {"key": "who"}], "children": [
                {"type": "tr", "id": "a", "cells": {"st": "spin", "who": "@[ada]"}}]}]}));
        let md = markdown(&d, &State::default(), NOW);
        let want = "# Work

1. **Order**: billing first, @sam leads
12. no alerts
- 1.5 is not a count

@marcus is out; @[ unclosed

| st | who |
|---|---|
| running | @ada |
";
        assert_eq!(md, want, "\n{md}");
    }

    /// A muted block says so once, on the first line it writes (what is inside it is muted too,
    /// and says nothing more); a table's tag is a line above it, where it cannot break the table.
    /// Columns with weights read as their blocks in order; a kind this margin does not know is
    /// one line that names it as such.
    #[test]
    fn muted_blocks_weighted_columns_and_unknown_kinds() {
        let d = doc(json!({"id": "w", "title": "Release", "blocks": [
            {"type": "section", "id": "done", "title": "Shipped", "muted": true, "children": [
                {"type": "todo", "id": "t1", "text": "Tag it", "status": "done"},
                {"type": "todo", "id": "t2", "text": "Notes", "muted": false}]},
            {"type": "todo", "id": "t3", "text": "Announce", "muted": true},
            {"type": "text", "id": "p", "text": "Quiet now.", "muted": true},
            {"type": "table", "id": "tb", "muted": true, "columns": [{"key": "a"}], "children": [{"type": "tr", "id": "r", "cells": {"a": "x"}}]},
            {"type": "columns", "id": "cols", "weights": [2, 1], "children": [
                {"type": "text", "id": "l", "text": "left"},
                {"type": "text", "id": "r2", "text": "right"}]},
            {"type": "burndown", "id": "bd", "label": "sprint"}]}));
        let md = markdown(&d, &State::default(), NOW);
        let want = "# Release

## Shipped _(muted)_

- [x] Tag it
- [ ] Notes

- [ ] Announce _(muted)_

Quiet now. _(muted)_

_(muted)_

| a |
|---|
| x |

left

right

- _[burndown bd: sprint, a kind this margin was not built with]_
";
        assert_eq!(md, want, "\n{md}");
    }

    #[test]
    fn no_block_or_value_panics() {
        let kinds = [
            "section", "tabs", "text", "code", "bullet", "todo", "question", "claim", "decided", "link", "row", "status", "table", "tr", "progress",
            "meter", "diff", "plot", "timeline", "span", "graph", "node", "columns", "image", "rule", "timer", "runs", "nope",
        ];
        let values =
            [json!(null), json!("a\nb|c"), json!(3.5), json!([1, 2]), json!({"pill": null}), json!([[1]]), json!(f64::MAX), json!(""), json!(-1)];
        let fields = [
            "text", "title", "note", "status", "options", "columns", "cells", "value", "used", "limit", "quote", "expires", "target", "glyph",
            "aside", "totals", "rows", "label",
        ];
        let mut seed: u64 = 7;
        let mut next = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        for case in 0..2000 {
            let make = |depth: usize, next: &mut dyn FnMut() -> usize| -> Value {
                let mut b = serde_json::Map::new();
                b.insert("type".into(), json!(kinds[next() % kinds.len()]));
                b.insert("id".into(), json!(format!("b{depth}")));
                for _ in 0..next() % 5 {
                    b.insert(fields[next() % fields.len()].into(), values[next() % values.len()].clone());
                }
                Value::Object(b)
            };
            let mut inner = make(1, &mut next);
            if let Value::Object(o) = &mut inner {
                o.insert("children".into(), json!([make(2, &mut next)]));
            }
            let Ok(d) = serde_json::from_value::<Doc>(json!({"id": "x", "title": "t", "blocks": [inner, make(0, &mut next)]})) else { continue };
            let md = markdown(&d, &State::default(), NOW);
            assert!(md.starts_with("# t\n") && md.ends_with('\n'), "case {case}: {md:?}");
        }
    }
}
