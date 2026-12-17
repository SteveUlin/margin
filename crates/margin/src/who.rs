//! Who the person is, as far as margin's data and its messages go.
//!
//! Every decision the person makes in the pane is stored with `by` = `HUMAN` ("you", the word the
//! decided rows already use). State written before that says "sulin" (margin's first user), so
//! `is_human` accepts both. What a consumer of the pane's events reads names the person by `user_name` from the config
//! (default "the user"): the messages are written with the word "sulin" and `say` swaps in the
//! configured name on the way out, so no one's name is baked into the source's behaviour.
//!
//! And who else a board names: `names_in` lists the names it draws as badges, and `register`
//! puts them in the project's registry (`Store::who_register`), whose order gives each name a
//! badge of its own (`theme::assign`).

use crate::doc::Doc;
use crate::store::Store;
use serde_json::Value;

/// The `by` of the person's decisions and events.
pub const HUMAN: &str = "you";

/// Is this `by` the person's? ("sulin" is the identity state used before `HUMAN`.)
pub fn is_human(by: &str) -> bool {
    by == HUMAN || by == "sulin"
}

/// The person's name in messages to a consumer: the config's `user_name`, else "the user".
pub fn name() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        let n = crate::config::Config::load().user_name;
        if n.trim().is_empty() {
            "the user".to_string()
        } else {
            n
        }
    })
}

/// A message to a consumer with the person's configured name in it.
pub fn say(text: &str) -> String {
    if name() == "sulin" {
        return text.to_string();
    }
    text.replace("sulin's", &format!("{}'s", name())).replace("sulin", name())
}

/// The names `doc` draws as badges, lowercased, each once, in reading order: `@[name]`
/// mentions in the purpose and in any text of a block (found by the markup parser itself,
/// `components::mentions`), a row's `who`, and a table row's cells in its columns' order, a
/// `who` column's cell being a name. Blocks in document order, a block before its children.
pub fn names_in(doc: &Doc) -> Vec<String> {
    fn strings(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) if s.contains("@[") => out.extend(crate::components::mentions(s)),
            Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
            Value::Object(m) => m.values().for_each(|x| strings(x, out)),
            _ => {}
        }
    }
    let mut raw = crate::components::mentions(&doc.purpose);
    crate::doc::walk(&doc.blocks, &mut |b, parent, _| {
        if let Some(n) = b.opt("who") {
            raw.push(n.to_string());
        }
        let columns = parent.filter(|p| p.kind == "table").and_then(|p| p.f.get("columns")).and_then(|c| c.as_array());
        let in_table = columns.is_some() && b.f.contains_key("cells");
        for c in columns.into_iter().flatten().filter(|_| in_table) {
            let key = c["key"].as_str().unwrap_or("");
            let text = crate::components::cell_text_of(b, key);
            if crate::components::is_who_column(c) {
                raw.push(text);
            } else if text.contains("@[") {
                raw.extend(crate::components::mentions(&text));
            }
        }
        for (k, v) in &b.f {
            if k != "who" && !(in_table && k == "cells") {
                strings(v, &mut raw);
            }
        }
    });
    let mut out: Vec<String> = Vec::new();
    for n in raw.iter().map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()) {
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

/// Register the names `doc` draws in its project's registry and return the registry, the
/// slots `theme::assign` hands out. None when every name is already in `known` (the list this
/// caller last got): nothing to read or write, since a name's slot never changes. A registry
/// that cannot be written (a read-only store) is read as it is; a name missing from it falls
/// back to the hash.
pub fn register(st: &Store, doc: &Doc, known: &[String]) -> Option<Vec<String>> {
    let names = names_in(doc);
    if names.iter().all(|n| known.contains(n)) {
        return None;
    }
    Some(st.who_register(&names).unwrap_or_else(|_| st.who_names()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_state_still_counts_as_the_person() {
        assert!(is_human("you") && is_human("sulin") && !is_human("author"));
    }

    /// The names a board draws as badges, in reading order, each once: a mention in any text,
    /// a row's `who`, a table's who cells in column order. Text that only looks like a mention
    /// (an address) is not one.
    #[test]
    fn names_in_finds_mentions_who_cells_and_a_rows_who_in_document_order() {
        let doc: crate::doc::Doc = serde_json::from_value(serde_json::json!({
            "id": "b", "title": "Board", "purpose": "Ask @[Zed] first",
            "blocks": [
                {"type": "text", "id": "t", "text": "review from @[Ada] is pending, ping user@[::1]"},
                {"type": "row", "id": "r", "text": "with @[linus]", "who": "grace"},
                {"type": "table", "id": "tb", "columns": [{"key": "title", "title": "Title"}, {"key": "by", "title": "Author", "kind": "who"}],
                 "children": [
                    {"type": "tr", "id": "r1", "cells": {"by": "ken", "title": "from @[margaret]"}},
                    {"type": "tr", "id": "r2", "cells": {"by": "ADA", "title": "again"}}
                 ]},
                {"type": "section", "id": "s", "title": "Later", "children": [{"type": "todo", "id": "d", "text": "ask @[dennis]"}]}
            ]
        }))
        .unwrap();
        assert_eq!(names_in(&doc), ["zed", "ada", "grace", "linus", "margaret", "ken", "dennis"]);
    }
}
