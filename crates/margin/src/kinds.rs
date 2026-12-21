//! Block kinds as one type each: a builder's crate implements [`Kind`] for a type, hands it to
//! [`run_with`](crate::run_with), and gets a whole margin (every command, the daemon, the pane)
//! that checks, draws and lists the kind like one of its own. No fork, no plugin loading.
//!
//! How a kind reaches the rest of margin, all through this module:
//!
//! - its schema row: [`KindSchema`] becomes a `doc::Kind` leaked once at registration, so
//!   `doc::kind`, `margin schema`, the field checks and `coerce` read it as they read a built-in;
//! - its checks: `doc::check_in` runs the row's field types, then [`Kind::check`];
//! - its drawing: `components::draw_kind` asks [`registered`] before its `match`, and
//!   `components::draw_trait` sizes the grid, fills the ground and lends a pen clipped to
//!   [`Ctx::area`], so a kind keeps "stays in its clip" and "owns its ground" without knowing them;
//! - its place in the pane: `scene.rs` asks [`focusable`] and [`one_line_when_stale`].
//!
//! The registry is process-global and set once, by `run_with` before any command runs. margin's
//! own unit tests never register (they share one process); `tests/kinds.rs` and the example
//! crate do, each a process of its own.

use crate::doc::{self, Block, Ty};
use std::sync::OnceLock;
use vellum::anim::Motion;
use vellum::color::Palette;
use vellum::layout::Rect;
use vellum::pen::Pen;

mod builtin;

/// A block kind: its schema, its checks, and how it draws. A leaf: it holds no children, and it
/// stands wherever a `text` may (a section, a `columns` cell), never in a `table` or a `graph`.
pub trait Kind: Sync {
    /// The kind's row of the schema. Called once, at registration.
    fn schema(&self) -> KindSchema;
    /// Checks the field types cannot say (a range, two fields that exclude each other). The
    /// message starts with what is wrong; margin prefixes the block's id.
    fn check(&self, _b: &Block) -> Result<(), String> {
        Ok(())
    }
    /// Rows the block needs at `cx.area.w` cells (`cx.area.h` is 0 while this is asked). margin
    /// clamps it to 1..=200.
    fn rows(&self, _b: &Block, _cx: &Ctx) -> u16 {
        1
    }
    /// Draw into `cx.area` through `pen`: clipped to the area, on the row's ground, already
    /// filled with it. Coordinates are the grid's: the area starts at `cx.area.x`, `cx.area.y`.
    fn draw(&self, pen: &mut Pen, b: &Block, cx: &Ctx) -> Drawn;
    /// Whether `j`/`k` and a click stop on the block. Default: it has a `target` or `actions`.
    fn focusable(&self, b: &Block) -> bool {
        b.opt("target").is_some() || b.f.contains_key("actions")
    }
    /// Whether a stale block of this kind is cut to its first row (margin sets `cx.cut` and keeps
    /// row 0). Default false: a stale block is greyed whole.
    fn one_line_when_stale(&self) -> bool {
        false
    }
}

/// What a kind may read while it draws. `now` is the frame's time and `wall` the clock's: a kind
/// never reads a clock itself, so a frame at a given time is the same frame every time.
pub struct Ctx<'a> {
    /// Where to draw: x past the block's indent, y below any blank rows margin keeps above it, w
    /// the row's content width (one cell short of the grid's edge, as every row), h = `rows()`.
    pub area: Rect,
    pub p: &'a Palette,
    /// The frame's time in seconds, for animation (with `m`).
    pub now: f64,
    /// Wall time in unix seconds, for ages and deadlines.
    pub wall: f64,
    pub m: Motion,
    pub focused: bool,
    /// Drawn as one line (stale, without the focus), when the kind asked for that.
    pub cut: bool,
    /// The pane's own context: a built-in reads the document and the state through it; a
    /// builder's crate cannot name it.
    pub(crate) inner: &'a crate::components::Ctx<'a>,
}

/// What a drawn block asks for beyond its cells.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Drawn {
    /// Ask for frames at this period in seconds (a spinner, a countdown). None: only on change.
    pub tick: Option<f64>,
}

/// A kind's row of the schema, built by [`kind`]: what `margin schema` prints and every write is
/// checked against.
#[derive(Clone, Debug)]
pub struct KindSchema {
    name: &'static str,
    about: &'static str,
    fields: Vec<(&'static str, Ty, &'static str)>,
}

/// Start a kind's schema row: `kind("burndown").about("…").field("values", Ty::Nums, "…")`.
pub fn kind(name: &'static str) -> KindSchema {
    KindSchema { name, about: "", fields: Vec::new() }
}

const TARGET_NOTE: &str = "URL or mg: token: the block takes the focus, and enter or a click opens it";

impl KindSchema {
    /// What the kind is, in a few words (`margin schema` prints it after the name).
    pub fn about(mut self, about: &'static str) -> Self {
        self.about = about;
        self
    }
    /// A field: its name, its type (checked on every write) and a few words on what it is.
    pub fn field(mut self, name: &'static str, ty: Ty, note: &'static str) -> Self {
        self.fields.push((name, ty, note));
        self
    }
    /// The standard `target` field: enter or a click opens it, as on a `status` or a `row`.
    pub fn target(self) -> Self {
        self.field("target", Ty::Text, TARGET_NOTE)
    }
    /// The standard `actions` field: keys that append `<board>.<name>` for a handler.
    pub fn actions(self) -> Self {
        self.field("actions", Ty::Any, doc::ACTIONS_NOTE)
    }
    /// The kind's name.
    pub fn name(&self) -> &'static str {
        self.name
    }
    /// A built-in's row of `doc::SCHEMA` as a `KindSchema` (kinds/builtin.rs): the row stays
    /// where `margin schema` reads it, and this hands back the same content.
    pub(crate) fn row(name: &'static str) -> KindSchema {
        let k = doc::SCHEMA.iter().find(|k| k.name == name).expect("a built-in's row is in doc::SCHEMA");
        KindSchema { name: k.name, about: k.about, fields: k.fields.to_vec() }
    }
    /// The schema row every reader of the schema takes, leaked: once per kind at registration
    /// (and once per call of `lines`, a test's).
    fn leak(&self) -> &'static doc::Kind {
        let action = if self.fields.iter().any(|f| f.0 == "target") { "open (enter or a click, when it has a target)" } else { "" };
        Box::leak(Box::new(doc::Kind { name: self.name, about: self.about, fields: self.fields.clone().leak(), children: false, action }))
    }
}

/// The names a builder's kind may not take: margin's own kinds, the ones it had (a board may
/// still hold them), and `document` (`margin schema document`).
fn taken(name: &str) -> bool {
    doc::SCHEMA.iter().any(|k| k.name == name) || matches!(name, "tail" | "feed" | "document")
}

/// What `register` refuses, before anything is set: each rule in the order a reader would look.
pub(crate) fn validate(schemas: &[KindSchema]) -> Result<(), String> {
    let mut seen: Vec<&str> = Vec::new();
    for s in schemas {
        let n = s.name;
        let mut cs = n.chars();
        let ok = cs.next().is_some_and(|c| c.is_ascii_lowercase()) && cs.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !ok {
            return Err(format!("kind {n:?}: a kind's name is a lowercase letter, then lowercase letters, digits and -"));
        }
        if taken(n) {
            return Err(format!("kind {n:?} is one of margin's own kinds; name yours something else"));
        }
        if seen.contains(&n) {
            return Err(format!("kind {n:?} is registered twice"));
        }
        seen.push(n);
        let mut fields: Vec<&str> = Vec::new();
        for (f, _, _) in &s.fields {
            if f.is_empty() || f.starts_with('_') {
                return Err(format!(
                    "kind {n:?}: field {f:?}: a field's name is not empty and does not start with _ (margin keeps those for itself)"
                ));
            }
            if matches!(*f, "type" | "id" | "children") {
                return Err(format!("kind {n:?}: field {f:?} is the block's own {f}, not a field"));
            }
            if doc::COMMON_FIELDS.iter().any(|c| c.0 == *f) {
                return Err(format!("kind {n:?}: field {f:?} is one every kind takes already (margin schema)"));
            }
            if fields.contains(f) {
                return Err(format!("kind {n:?}: field {f:?} is declared twice"));
            }
            fields.push(f);
        }
    }
    Ok(())
}

/// A registered kind: the type that draws it and its schema row.
struct Registered {
    kind: &'static dyn Kind,
    row: &'static doc::Kind,
}

static REGISTRY: OnceLock<Vec<Registered>> = OnceLock::new();

/// Make `kinds` known to this process: their schema rows, checks and drawing. Once per process,
/// before any command runs (`run_with` does it); an error says what is wrong in one line.
pub fn register(kinds: &[&'static dyn Kind]) -> Result<(), String> {
    if REGISTRY.get().is_some() {
        return Err("kinds are registered once, before any command runs; register was called again".into());
    }
    let schemas: Vec<KindSchema> = kinds.iter().map(|k| k.schema()).collect();
    validate(&schemas)?;
    let all = kinds.iter().zip(&schemas).map(|(k, s)| Registered { kind: *k, row: s.leak() }).collect();
    REGISTRY.set(all).map_err(|_| "kinds are registered once, before any command runs; register was called again".to_string())
}

fn all() -> &'static [Registered] {
    REGISTRY.get().map(Vec::as_slice).unwrap_or(&[])
}

/// The kind registered under `name`, if any.
pub(crate) fn registered(name: &str) -> Option<&'static dyn Kind> {
    all().iter().find(|r| r.row.name == name).map(|r| r.kind)
}

/// The schema row of the kind registered under `name` (`doc::kind` asks after the built-ins).
pub(crate) fn row(name: &str) -> Option<&'static doc::Kind> {
    all().iter().find(|r| r.row.name == name).map(|r| r.row)
}

/// Every registered kind's schema row, in registration order.
pub(crate) fn rows() -> impl Iterator<Item = &'static doc::Kind> {
    all().iter().map(|r| r.row)
}

/// One of margin's own kinds behind the trait (kinds/builtin.rs). What it may ask that a
/// builder's kind may not is here, crate-private, never a member of the public trait.
pub(crate) trait Builtin: Kind {
    /// Blank rows above the block, decided by its neighbours (a labeled rule's breathing room):
    /// `draw_trait` puts the area below them, and the scene starts the focus highlight there.
    fn lead(&self, _cx: &crate::components::Ctx, _b: &Block, _depth: usize, _first: bool) -> u16 {
        0
    }
    /// Whether its pen reaches the grid's last cell, one past the area. Only for a built-in that
    /// drew there before it moved behind the trait (the timer's value, pushed along by a long
    /// label), so that no picture moved with the move; a builder's kind never does.
    fn reaches_edge(&self) -> bool {
        false
    }
}

pub(crate) use builtin::strip_steps;

/// margin's own kinds that draw through the trait, consulted before the registry.
static BUILTINS: &[(&str, &dyn Builtin)] =
    &[("progress", &builtin::Progress), ("timer", &builtin::Timer), ("rule", &builtin::Rule), ("strip", &builtin::Strip)];

/// One of margin's own kinds behind the trait, by name.
pub(crate) fn builtin(name: &str) -> Option<&'static dyn Builtin> {
    BUILTINS.iter().find(|(n, _)| *n == name).map(|(_, k)| *k)
}

/// The kind that answers for blocks named `name`: one of margin's own behind the trait, else a
/// registered one.
fn get(name: &str) -> Option<&'static dyn Kind> {
    match builtin(name) {
        Some(k) => Some(k),
        None => registered(name),
    }
}

/// Whether `b` takes the focus, when a kind behind the trait answers for it (`Scene::flatten`).
pub(crate) fn focusable(b: &Block) -> Option<bool> {
    get(&b.kind).map(|k| k.focusable(b))
}

/// Whether a stale block named `name` is cut to its first row, when a kind behind the trait
/// answers for it (`Scene::frame`).
pub(crate) fn one_line_when_stale(name: &str) -> Option<bool> {
    get(name).map(|k| k.one_line_when_stale())
}

/// A block of a kind behind the trait, past its field types: the kind's own `check`, named by the id.
pub(crate) fn check(b: &Block) -> Result<(), String> {
    match get(&b.kind) {
        Some(k) => k.check(b).map_err(|e| format!("{}: {e}", b.id)),
        None => Ok(()),
    }
}

/// The time `lines` draws at: 2026-01-01T00:00:00Z, so a block's ages and its staleness come out
/// the same on every run.
const LINES_WALL: f64 = 1_767_225_600.0;

/// A block of `kind` drawn as the pane draws it, as text: a builder's unit test, with no store and
/// no registry. `block_json` is the block (`type` defaults to the kind's name, `id` to `x`); it
/// is checked as a write would check it (field types, `check`, `actions`) and drawn unfocused
/// at a fixed time (2026-01-01T00:00:00Z, `now` 0), so a block whose `as_of` and `stale_after`
/// make it stale then is drawn in its stale form. `width` is the row's width as the pane gives
/// it; the kind's area is the cells from 1 to `width - 2` (the focus column at the left, one
/// cell at the right). Each row ends at its last character drawn (blanks after it trimmed).
pub fn lines(kind: &dyn Kind, block_json: &str, width: u16) -> Result<Vec<String>, String> {
    let schema = kind.schema();
    validate(std::slice::from_ref(&schema))?;
    drawn(kind, schema, block_json, width)
}

/// `lines` for a kind already allowed: margin's own carry names `validate` keeps for them.
pub(crate) fn drawn(kind: &dyn Kind, schema: KindSchema, block_json: &str, width: u16) -> Result<Vec<String>, String> {
    let mut v: serde_json::Value = serde_json::from_str(block_json).map_err(|e| format!("the block is not JSON: {e}"))?;
    let o = v.as_object_mut().ok_or("the block is a JSON object: {\"type\": …, \"id\": …, fields…}")?;
    o.entry("type").or_insert_with(|| schema.name.into());
    o.entry("id").or_insert_with(|| "x".into());
    let b: Block = serde_json::from_value(v).map_err(|e| format!("the block: {e}"))?;
    if b.kind != schema.name {
        return Err(format!("the block's type is {:?}; this kind is {:?}", b.kind, schema.name));
    }
    let row = schema.leak();
    for (f, v) in &b.f {
        doc::check_field(row, f, v).map_err(|e| format!("{}: {e}", b.id))?;
    }
    if !b.children.is_empty() {
        return Err(format!("{}: a {} holds no children", b.id, row.name));
    }
    if let Some(a) = b.f.get("actions") {
        doc::parse_actions(a, &b.id, &crate::app::reserved_keys())?;
    }
    kind.check(&b).map_err(|e| format!("{}: {e}", b.id))?;
    let d: doc::Doc = serde_json::from_value(serde_json::json!({"id": "lines", "blocks": [&b]})).map_err(|e| e.to_string())?;
    let stale = doc::staleness(&d, LINES_WALL).at.contains_key(&b.id);
    let cut = stale && kind.one_line_when_stale();
    let grid = crate::components::with_still_ctx(&d, LINES_WALL, cut, |cx| crate::components::draw_trait(cx, kind, &b, width, 0, 0, false).grid);
    let mut out: Vec<String> = grid.map(|g| g.to_text().lines().map(String::from).collect()).unwrap_or_default();
    if cut {
        out.truncate(1);
    }
    Ok(out)
}

/// A block of a kind registered in this process drawn as text, `width` cells wide at wall time
/// `wall` (`show --md` writes it as the pane would show it); None when no registered kind
/// answers for it. Rows end at their last character drawn, and trailing blank rows are dropped.
pub(crate) fn registered_text(b: &Block, width: u16, wall: f64) -> Option<Vec<String>> {
    let kind = registered(&b.kind)?;
    let d: doc::Doc = serde_json::from_value(serde_json::json!({"id": "text", "blocks": [b]})).ok()?;
    let grid = crate::components::with_still_ctx(&d, wall, false, |cx| crate::components::draw_trait(cx, kind, b, width, 0, 0, false).grid)?;
    let mut out: Vec<String> = grid.to_text().lines().map(|l| l.trim_end().to_string()).collect();
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(s: KindSchema) -> Result<(), String> {
        validate(&[s])
    }

    /// Every rule `register` holds a registration to, each with the line it stops the binary
    /// with. In-crate, on `validate`: a test that registered would share this process with tests
    /// that count kinds.
    #[test]
    fn a_registration_margin_cannot_use_is_refused_with_one_line() {
        ok(kind("burndown").field("values", Ty::Nums, "").target().actions()).unwrap();
        ok(kind("x2-y").field("a_b", Ty::Text, "")).unwrap();
        let err = |s: KindSchema| ok(s).unwrap_err();
        for bad in ["", "Burn", "2x", "-x", "burn down", "burn_down", "burné"] {
            assert!(err(kind(bad)).contains("a kind's name is a lowercase letter"), "{bad:?}");
        }
        for own in ["status", "text", "columns", "tail", "feed", "document"] {
            assert_eq!(err(kind(own)), format!("kind {own:?} is one of margin's own kinds; name yours something else"));
        }
        assert_eq!(validate(&[kind("a"), kind("b"), kind("a")]).unwrap_err(), "kind \"a\" is registered twice");
        for f in ["type", "id", "children"] {
            assert_eq!(err(kind("k").field(f, Ty::Text, "")), format!("kind \"k\": field {f:?} is the block's own {f}, not a field"));
        }
        for f in ["expires", "as_of", "stale_after", "expires_after"] {
            assert!(err(kind("k").field(f, Ty::Text, "")).contains("is one every kind takes already"), "{f}");
        }
        for f in ["_hidden", ""] {
            assert!(err(kind("k").field(f, Ty::Text, "")).contains("does not start with _"), "{f:?}");
        }
        assert_eq!(err(kind("k").target().field("target", Ty::Text, "")), "kind \"k\": field \"target\" is declared twice");
        for s in [kind("Bad"), kind("k").field("id", Ty::Text, "")] {
            assert_eq!(err(s).lines().count(), 1, "one line");
        }
    }

    /// The builder's row becomes a schema row of the same shape as a built-in's: a leaf, its
    /// fields in order, `open` as its action when it takes a target.
    #[test]
    fn a_schema_row_is_a_leaf_with_the_fields_in_order() {
        let r = kind("burndown").about("work left").field("values", Ty::Nums, "per day").target().actions().leak();
        assert_eq!((r.name, r.about, r.children), ("burndown", "work left", false));
        assert_eq!(r.fields.iter().map(|f| f.0).collect::<Vec<_>>(), ["values", "target", "actions"]);
        assert!(r.action.starts_with("open"));
        assert_eq!(kind("plain").leak().action, "");
    }

    /// margin's own kinds behind the trait: each under the name of its row in `doc::SCHEMA`, whose
    /// content `schema()` hands back; none takes the focus, and a stale progress or timer is cut
    /// to one line while a stale rule or strip is greyed whole, as `scene.rs`'s lists said before them.
    #[test]
    fn the_built_ins_behind_the_trait_keep_their_rows_and_their_place() {
        for (name, k) in BUILTINS {
            let s = k.schema();
            let row = doc::kind(name).unwrap();
            assert_eq!((s.name, s.about, s.fields.len()), (row.name, row.about, row.fields.len()), "{name}");
            assert!(s.fields.iter().zip(row.fields).all(|(a, b)| a.0 == b.0 && a.1 == b.1 && a.2 == b.2), "{name}");
            let b: Block = serde_json::from_value(serde_json::json!({"type": name, "id": "x", "target": "https://x"})).unwrap();
            assert_eq!(focusable(&b), Some(false), "{name}");
            assert_eq!(one_line_when_stale(name), Some(!matches!(*name, "rule" | "strip")), "{name}");
        }
        assert!(builtin("status").is_none() && focusable(&serde_json::from_str(r#"{"type": "status", "id": "s"}"#).unwrap()).is_none());
    }

    /// No unit test registers, so the registry reads empty here: margin's own kinds are all
    /// there is, and the lookups answer nothing.
    #[test]
    fn an_unregistered_process_knows_only_the_built_ins() {
        assert!(registered("burndown").is_none() && row("burndown").is_none() && rows().next().is_none());
        assert_eq!(doc::kind_names().len(), doc::SCHEMA.len());
    }
}
