//! Typed answers in the pane. A question without `options` takes text (one line, or several
//! rows with `lines`), and a question with a `fields` list is a form; sulin answers either by
//! typing into its card. This file owns the card's drawing, the draft a card keeps while it is
//! typed into, and the value a submit sends: one `answer` decision carrying the text (a
//! question) or an object of the fields' values by key (a form).
//!
//! The controls are vellum's (`vellum::controls`): state machines that take input events and
//! draw into a grid. The pane hands them a key only while a card is being typed into
//! ([`Entry::typing`]), and then hands them every key, so a letter typed into a field is never
//! one of the pane's own keys.

use crate::components::{self, decision, icon, Ctx, Drawn, TX};
use crate::doc::{Block, Doc};
use crate::store::Decision;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use vellum::controls::{self as vc, Choice, Control, ControlTheme, Field, Focus, Form, Opts, Reply, Slider, TextArea, TextField, Toggle};
use vellum::grid::Grid;
use vellum::input::{Event, Key};
use vellum::layout::Rect;
use vellum::parts::{self, Ring};
use vellum::style::Style;
use vellum::text::{truncate, width, wrap};

/// The most graphemes one answer holds: a long paragraph or a pasted error fits, a pasted file
/// does not (the answer rides in an event, and events are read whole).
pub const MAX_ANSWER: usize = 4000;
/// The most rows a multi-line answer box takes on the card; longer text scrolls inside it.
const MAX_LINES: i64 = 12;
/// The kinds a form field takes.
pub const FIELD_KINDS: &[&str] = &["text", "area", "toggle", "slider", "choice"];

/// How a question is answered by typing. A question with `options` and no `fields` is a pick,
/// and none of this file's business.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// One line of text.
    Line,
    /// Several rows of text: the box is this many rows high.
    Lines(u16),
    /// A form: the block's `fields`.
    Form,
}

pub fn shape(b: &Block) -> Option<Shape> {
    if b.kind != "question" {
        return None;
    }
    if b.f.get("fields").map(|v| !v.is_null()).unwrap_or(false) {
        return Some(Shape::Form);
    }
    if !b.strs("options").is_empty() {
        return None;
    }
    match b.num("lines").map(|n| n as i64).unwrap_or(1) {
        n if n > 1 => Some(Shape::Lines(n.min(MAX_LINES) as u16)),
        _ => Some(Shape::Line),
    }
}

/// One field of a form, as the block declares it.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub key: String,
    pub label: String,
    pub kind: SpecKind,
    pub required: bool,
    pub placeholder: String,
    /// What the control starts with.
    pub value: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SpecKind {
    Text,
    /// Rows of the box.
    Area(u16),
    /// The labels of off and on.
    Toggle(String, String),
    /// min, max, step.
    Slider(f64, f64, f64),
    /// The options, and whether "other…" lets him type one.
    Choice(Vec<String>, bool),
}

/// The fields of a form, or why its `fields` can't be drawn. Checked on every write (doc.rs), so
/// the pane only ever meets a list that parses.
pub fn specs(b: &Block) -> Result<Vec<Spec>, String> {
    let list = b.f.get("fields").and_then(|v| v.as_array()).ok_or("fields is a list of {key, label?, kind?, …}")?;
    if list.is_empty() {
        return Err("fields is empty: a form needs at least one field".into());
    }
    let mut out: Vec<Spec> = Vec::new();
    for (i, f) in list.iter().enumerate() {
        let o = f.as_object().ok_or_else(|| format!("field {}: not an object", i + 1))?;
        let s = |k: &str| o.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let n = |k: &str, d: f64| o.get(k).and_then(|v| v.as_f64()).filter(|x| x.is_finite()).unwrap_or(d);
        let key = s("key");
        if !crate::util::valid_id(&key) {
            return Err(format!("field {}: needs a key of letters, digits, - or _ (its value is sent under it)", i + 1));
        }
        if out.iter().any(|x| x.key == key) {
            return Err(format!("field {key:?}: two fields share this key"));
        }
        if let Some(k) = o.keys().find(|k| {
            !["key", "label", "kind", "required", "placeholder", "value", "rows", "on", "off", "min", "max", "step", "options", "other"]
                .contains(&k.as_str())
        }) {
            return Err(format!(
                "field {key:?}: no setting {k:?} (key label kind required placeholder value rows on off min max step options other)"
            ));
        }
        let kind = match o.get("kind").and_then(|v| v.as_str()).unwrap_or("text") {
            "text" => SpecKind::Text,
            "area" => SpecKind::Area(n("rows", 3.0).clamp(2.0, MAX_LINES as f64) as u16),
            "toggle" => {
                SpecKind::Toggle(if s("off").is_empty() { "no".into() } else { s("off") }, if s("on").is_empty() { "yes".into() } else { s("on") })
            }
            "slider" => {
                let (min, max, step) = (n("min", 0.0), n("max", 100.0), n("step", 1.0));
                if min >= max || step <= 0.0 {
                    return Err(format!("field {key:?}: a slider needs min < max and step > 0"));
                }
                SpecKind::Slider(min, max, step)
            }
            "choice" => {
                let opts: Vec<String> = o
                    .get("options")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                if opts.is_empty() {
                    return Err(format!("field {key:?}: a choice needs options, a list of texts"));
                }
                SpecKind::Choice(opts, o.get("other").and_then(|v| v.as_bool()).unwrap_or(false))
            }
            k => return Err(format!("field {key:?}: kind {k:?} isn't one of {}", FIELD_KINDS.join(" "))),
        };
        let label = if s("label").is_empty() { key.clone() } else { s("label") };
        out.push(Spec {
            key,
            label,
            kind,
            required: o.get("required").and_then(|v| v.as_bool()).unwrap_or(false),
            placeholder: s("placeholder"),
            value: o.get("value").cloned().unwrap_or(Value::Null),
        });
    }
    Ok(out)
}

/// What the schema asks of a typed question beyond its fields' types.
pub fn check(b: &Block) -> Result<(), String> {
    if shape(b) == Some(Shape::Form) {
        specs(b).map_err(|e| format!("{}: {e}", b.id))?;
        if !b.strs("options").is_empty() {
            return Err(format!("{}: a question takes options (a pick) or fields (a form), not both; a choice field holds a form's options", b.id));
        }
    }
    Ok(())
}

fn control(s: &Spec, prev: Option<&Value>) -> Control {
    let v = prev.filter(|v| !v.is_null()).unwrap_or(&s.value);
    let text = v.as_str().unwrap_or("");
    match &s.kind {
        SpecKind::Text => Control::Text(TextField::new().with_placeholder(&s.placeholder).with_max_len(MAX_ANSWER).with_text(text)),
        SpecKind::Area(rows) => {
            Control::Area(TextArea::new().with_placeholder(&s.placeholder).with_max_len(MAX_ANSWER).with_rows(*rows).with_text(text))
        }
        SpecKind::Toggle(off, on) => Control::Toggle(Toggle::new(v.as_bool().unwrap_or(false)).with_labels(off, on)),
        SpecKind::Slider(min, max, step) => Control::Slider(Slider::new(*min, *max, *step, v.as_f64().unwrap_or(*min))),
        SpecKind::Choice(opts, other) => {
            let mut c = Choice::new(opts);
            if *other {
                c = c.with_other(if s.placeholder.is_empty() { "something else" } else { &s.placeholder });
            }
            Control::Choice(c.with_value(text))
        }
    }
}

/// A control's value as it is sent: text trimmed, a whole number without a fraction, nothing
/// chosen as null.
fn sent(v: vc::Value) -> Value {
    match v {
        vc::Value::Text(t) => json!(t.trim()),
        vc::Value::Bool(b) => json!(b),
        vc::Value::Number(n) if n.fract() == 0.0 && n.abs() < 1e15 => json!(n as i64),
        vc::Value::Number(n) => json!(n),
        vc::Value::Empty => Value::Null,
    }
}

/// What a card holds while sulin types into it.
#[derive(Clone, Debug, PartialEq)]
pub enum Draft {
    Line(TextField),
    Lines(TextArea),
    Form(Form),
}

impl Draft {
    /// A draft for `b`, starting from `prev` (an answer already sent, or an older draft's
    /// value) where there is one.
    pub fn of(b: &Block, prev: Option<&Value>) -> Option<Draft> {
        let text = prev.and_then(|v| v.as_str()).unwrap_or("");
        Some(match shape(b)? {
            Shape::Line => Draft::Line(TextField::new().with_placeholder(b.s("placeholder")).with_max_len(MAX_ANSWER).with_text(text)),
            Shape::Lines(n) => {
                Draft::Lines(TextArea::new().with_placeholder(b.s("placeholder")).with_max_len(MAX_ANSWER).with_rows(n).with_text(text))
            }
            Shape::Form => {
                let specs = specs(b).ok()?;
                let fields = specs.iter().map(|s| {
                    let f = Field::new(&s.key, &s.label, control(s, prev.and_then(|v| v.get(&s.key))));
                    if s.required {
                        f.required()
                    } else {
                        f
                    }
                });
                Draft::Form(Form::new(fields.collect(), if b.s("submit").is_empty() { "Send" } else { b.s("submit") }))
            }
        })
    }

    fn fit(&mut self, w: u16) {
        match self {
            Draft::Line(f) => f.set_width(w),
            Draft::Lines(a) => a.set_size(w, a.rows.max(1)),
            Draft::Form(f) => f.set_width(w),
        }
    }

    /// Rows the controls take at width `w`.
    fn rows(&self, w: u16) -> u16 {
        match self {
            Draft::Line(_) => 1,
            Draft::Lines(a) => a.rows.max(1),
            Draft::Form(f) => f.height(w),
        }
    }

    /// The answer as it would be sent now.
    pub fn value(&self) -> Value {
        match self {
            Draft::Line(f) => json!(f.text().trim()),
            Draft::Lines(a) => json!(a.text().trim()),
            Draft::Form(f) => Value::Object(f.values().into_iter().map(|(k, v)| (k.to_string(), sent(v))).collect::<Map<_, _>>()),
        }
    }

    /// Does it hold anything he typed or set? (A form always does: its controls have values.)
    fn is_blank(&self) -> bool {
        self.value().as_str().map(|t| t.is_empty()).unwrap_or(false)
    }
}

/// The cells a card's controls get in an item `w` cells wide: inside the ring, a pad column and
/// the text indent on the left, a pad column on the right.
pub fn field_width(w: u16) -> u16 {
    w.saturating_sub(8)
}

/// The pane's typing state: a draft per card that has one, and the card being typed into.
#[derive(Default)]
pub struct Entry {
    drafts: HashMap<String, (u64, Draft)>,
    typing: Option<String>,
    /// Why the last submit didn't go, shown on the card until the next key.
    refused: Option<String>,
    /// A key reached a field since the pane last lost the focus. A terminal that reports no
    /// focus (or a host that passes none on) still shows a lit cursor once he types: the key
    /// itself proves where the keyboard is.
    keyed: bool,
    pane_focused: bool,
}

impl Entry {
    /// The card being typed into.
    pub fn typing(&self) -> Option<&str> {
        self.typing.as_deref()
    }

    pub fn draft(&self, id: &str) -> Option<&Draft> {
        self.drafts.get(id).map(|(_, d)| d)
    }

    /// Start typing into `b`'s card: its draft where it kept one, else one that starts from
    /// `prev` (the answer he already sent). False when `b` takes no typing.
    pub fn start(&mut self, b: &Block, prev: Option<&Value>) -> bool {
        if !self.drafts.contains_key(&b.id) {
            let Some(d) = Draft::of(b, prev) else { return false };
            self.drafts.insert(b.id.clone(), (b.hash(), d));
        }
        self.typing = Some(b.id.clone());
        // he pressed a key or clicked to get here
        self.keyed = true;
        self.refused = None;
        true
    }

    /// Stop typing. The draft stays on the card, unless nothing is in it.
    pub fn leave(&mut self) {
        if let Some(id) = self.typing.take() {
            if self.drafts.get(&id).map(|(_, d)| d.is_blank()).unwrap_or(false) {
                self.drafts.remove(&id);
            }
        }
        self.refused = None;
    }

    /// The answer was sent: the card shows it, and the draft goes.
    pub fn sent(&mut self, id: &str) {
        self.drafts.remove(id);
        if self.typing.as_deref() == Some(id) {
            self.typing = None;
        }
        self.refused = None;
    }

    /// One input event for the card being typed into. `Submit` means the draft holds an answer
    /// to send ([`Entry::value`]); `Cancel` means he left the field (the caller calls
    /// [`Entry::leave`]). Every other key is the control's, used or not.
    pub fn handle(&mut self, ev: &Event, now: f64) -> Reply {
        let Some((_, d)) = self.typing.as_ref().and_then(|id| self.drafts.get_mut(id)) else { return Reply::Ignored };
        // C-c leaves like Esc: in a terminal it is the key a hand reaches for to get out
        if matches!(ev, Event::Key(Key::Char('c'), m) if m.ctrl && !m.alt) {
            return Reply::Cancel;
        }
        self.refused = None;
        self.keyed = true;
        let reply = match d {
            Draft::Line(f) => f.handle(ev, now),
            Draft::Lines(a) => a.handle(ev, now),
            Draft::Form(f) => f.handle(ev, now),
        };
        if reply == Reply::Submit && d.is_blank() {
            self.refused = Some("nothing typed yet".into());
            return Reply::Consumed;
        }
        reply
    }

    /// The answer the draft of `id` would send.
    pub fn value(&self, id: &str) -> Option<Value> {
        self.draft(id).map(Draft::value)
    }

    /// Before a frame: drafts learn the width they are drawn at, a draft whose block changed
    /// under it is rebuilt around what it held, and one whose block went (or stopped taking
    /// text) goes with it. Typing lasts only while its card holds the focus.
    pub fn fit(&mut self, doc: &Doc, focus: Option<&str>, pane_focused: bool, w: u16) {
        self.fit_in(doc, focus, pane_focused, |_| w)
    }

    /// `fit`, where cards differ in width: `w` gives the width the card of block `id` is drawn
    /// at (a card inside a bordered section has the box's inside, not the pane's row).
    pub fn fit_in(&mut self, doc: &Doc, focus: Option<&str>, pane_focused: bool, w: impl Fn(&str) -> u16) {
        // the pane lost the keyboard: the cursor rests until a key reaches a field again
        if self.pane_focused && !pane_focused {
            self.keyed = false;
        }
        self.pane_focused = pane_focused;
        self.drafts.retain(|id, (hash, d)| {
            let Some(b) = doc.find(id).filter(|b| shape(b).is_some()) else { return false };
            if b.hash() != *hash {
                match Draft::of(b, Some(&d.value())) {
                    Some(n) => (*hash, *d) = (b.hash(), n),
                    None => return false,
                }
            }
            d.fit(field_width(w(id)));
            true
        });
        if let Some(id) = self.typing.clone() {
            if !self.drafts.contains_key(&id) {
                self.typing = None;
                self.refused = None;
            } else if focus != Some(id.as_str()) {
                self.leave();
            }
        }
    }

    /// The keys the help row shows while a card is typed into.
    pub fn keys(&self) -> Option<Vec<(&'static str, &'static str)>> {
        let d = self.draft(self.typing.as_deref()?)?;
        Some(match d {
            Draft::Line(_) => vec![("⏎", "send"), ("esc", "leave, keep the draft")],
            Draft::Lines(_) => vec![("alt-⏎", "send"), ("⏎", "new line"), ("esc", "leave, keep the draft")],
            Draft::Form(_) => vec![("tab", "next field"), ("shift-tab", "back"), ("⏎", "next, send on the button"), ("esc", "leave, keep the draft")],
        })
    }
}

/// Check an answer that didn't come from the pane's controls (`mg:answer/<id>=<value>`): text
/// for a question, a JSON object by field key for a form. Returns the value as the pane would
/// have sent it.
pub fn answer_value(b: &Block, raw: &str) -> Result<Value, String> {
    let over = |t: &str| vellum::text::graphemes(t).count() > MAX_ANSWER;
    match shape(b).ok_or_else(|| format!("{} takes a pick (mg:pick/{}=<option>), not a typed answer", b.id, b.id))? {
        Shape::Line | Shape::Lines(_) => {
            let t = raw.trim();
            if t.is_empty() || over(t) {
                return Err(format!("an answer is 1 to {MAX_ANSWER} characters of text"));
            }
            Ok(json!(t))
        }
        Shape::Form => {
            let given: Map<String, Value> = serde_json::from_str(raw).map_err(|e| format!("a form's answer is a JSON object by field key: {e}"))?;
            let specs = specs(b)?;
            if let Some(k) = given.keys().find(|k| !specs.iter().any(|s| &s.key == *k)) {
                return Err(format!("{} has no field {k:?} ({})", b.id, specs.iter().map(|s| s.key.as_str()).collect::<Vec<_>>().join(", ")));
            }
            let mut out = Map::new();
            for s in &specs {
                let v = given.get(&s.key).filter(|v| !v.is_null()).unwrap_or(&s.value);
                let fits = match &s.kind {
                    SpecKind::Text | SpecKind::Area(_) => v.is_null() || v.as_str().map(|t| !over(t)).unwrap_or(false),
                    SpecKind::Toggle(..) => v.is_null() || v.is_boolean(),
                    SpecKind::Slider(min, max, _) => v.is_null() || v.as_f64().map(|n| n >= *min && n <= *max).unwrap_or(false),
                    SpecKind::Choice(opts, other) => v.is_null() || v.as_str().map(|t| *other || opts.iter().any(|o| o == t)).unwrap_or(false),
                };
                if !fits {
                    return Err(format!("field {:?} doesn't take {v}", s.key));
                }
                // what the control would hold where nothing was given
                let v = match (&s.kind, v.is_null()) {
                    (SpecKind::Toggle(..), true) => json!(false),
                    (SpecKind::Slider(min, ..), true) => sent(vc::Value::Number(*min)),
                    (SpecKind::Text | SpecKind::Area(_), true) => json!(""),
                    _ => v.as_str().map(|t| json!(t.trim())).unwrap_or_else(|| v.clone()),
                };
                if s.required && (v.is_null() || v.as_str() == Some("")) {
                    return Err(format!("field {:?} is required", s.key));
                }
                out.insert(s.key.clone(), v);
            }
            Ok(Value::Object(out))
        }
    }
}

/// One value on one line, for a row of the pane: text as it is, a toggle by its label.
fn shown(spec: Option<&Spec>, v: &Value) -> String {
    match (v, spec.map(|s| &s.kind)) {
        (Value::Bool(on), Some(SpecKind::Toggle(off_l, on_l))) => {
            if *on {
                on_l.clone()
            } else {
                off_l.clone()
            }
        }
        (Value::String(t), _) => t.split_whitespace().collect::<Vec<_>>().join(" "),
        (Value::Null, _) => "—".into(),
        (v, _) => v.to_string(),
    }
}

/// An answer in one line, for `margin show`: the text, or a form's values by key.
pub fn brief(v: &Value) -> String {
    match v {
        Value::Object(o) => o.iter().map(|(k, v)| format!("{k}: {}", shown(None, v))).collect::<Vec<_>>().join("; "),
        v => shown(None, v),
    }
}

/// An answer as its reader is told it (the hook's line, `margin show`): text in quotes, text
/// of several lines as a quoted block under the line, a form as JSON by field key. Never cut:
/// the answer is the message.
pub fn told(v: &Value) -> String {
    match v {
        Value::String(t) if t.contains('\n') => t.lines().map(|l| format!("\n  > {l}")).collect(),
        Value::String(t) => format!("“{t}”"),
        v => v.to_string(),
    }
}

/// The rows a sent answer reads as on the card: a question's text wrapped, a form's values
/// each under its label.
fn answer_rows(b: &Block, v: &Value, w: usize) -> Vec<(String, String)> {
    match v {
        Value::Object(o) => {
            let specs = specs(b).unwrap_or_default();
            let known = specs.iter().filter_map(|s| o.get(&s.key).map(|v| (s.label.clone(), shown(Some(s), v))));
            let other = o.iter().filter(|(k, _)| !specs.iter().any(|s| &s.key == *k)).map(|(k, v)| (k.clone(), shown(None, v)));
            known.chain(other).collect()
        }
        Value::String(t) => t.lines().flat_map(|l| wrap(l, w.max(1))).map(|l| (String::new(), l)).collect(),
        v => vec![(String::new(), v.to_string())],
    }
}

/// Draw `rows` (label, value) from `(x, y)` in `w` cells: values in a column after the widest
/// label, each cut to its row. Returns the rows drawn.
fn put_rows(g: &mut Grid, rows: &[(String, String)], x: u16, y: u16, w: u16, label: Style, value: Style) -> u16 {
    let lw = rows.iter().map(|(l, _)| width(l)).max().unwrap_or(0).min(w as usize / 3) as u16;
    let vx = if lw > 0 { x + lw + 2 } else { x };
    for (i, (l, v)) in rows.iter().enumerate() {
        let yy = y + i as u16;
        g.put(x, yy, &truncate(l, lw as usize), label);
        g.put(vx, yy, &truncate(v, (x + w).saturating_sub(vx) as usize), value);
    }
    rows.len() as u16
}

/// A typed question's card: the question, the why, the controls (or the answer he sent, until
/// its reader has it), and a status line. Once the answer is delivered the card becomes a
/// decided row with the answer under it.
pub fn draw(cx: &Ctx, b: &Block, w: u16) -> Drawn {
    let Some(shape) = shape(b) else { return Drawn::default() };
    let dec = decision(cx, &b.id).filter(|d| d.kind == "answer");
    if components::question_resolved(cx, b) {
        return resolved(cx, b, dec, w);
    }
    let p = cx.p;
    let (g0, ground) = (p.bg0, p.bg1);
    let (x0, lim) = (3u16, w.saturating_sub(3));
    let (bx, bw) = (x0 + 2, field_width(w));
    let inner = w.saturating_sub(6) as usize;
    let qlines = wrap(b.s("text"), inner.saturating_sub(width(&b.id) + 3));
    let why = if b.s("why").is_empty() { vec![] } else { wrap(b.s("why"), inner.saturating_sub(2)) };
    let typing = cx.entry.map(|e| e.typing() == Some(b.id.as_str())).unwrap_or(false);
    // the body: his draft while the card keeps one, else the answer he sent, else empty controls
    let kept = cx.entry.and_then(|e| e.draft(&b.id));
    let fresh;
    let (draft, answer) = match (kept, dec) {
        (Some(d), _) => (Some(d), None),
        (None, Some(d)) => (None, Some(answer_rows(b, &d.value, bw as usize))),
        (None, None) => {
            fresh = Draft::of(b, None).map(|mut d| {
                d.fit(bw);
                d
            });
            (fresh.as_ref(), None)
        }
    };
    let gap = (shape == Shape::Form) as u16;
    let body = draft.map(|d| d.rows(bw)).or(answer.as_ref().map(|a| a.len() as u16)).unwrap_or(0);
    // the status line: what the card waits for, and the keys while he types
    let refused = cx.entry.filter(|_| typing).and_then(|e| e.refused.clone());
    let sent = if cx.linked { format!("{} sent · {} reads it next turn", icon::SEND, cx.consumer) } else { format!("{} sent", icon::SEND) };
    let (pill, line, hot) = match (&answer, typing, kept.is_some()) {
        (Some(_), _, _) => (Some(format!(" {} you answered ", icon::USER)), sent, false),
        (None, true, _) => match (refused, shape) {
            (Some(r), _) => (None, r, true),
            (None, Shape::Line) => (None, "enter sends · esc leaves".into(), false),
            (None, Shape::Lines(_)) => (None, "alt-enter sends · esc leaves".into(), false),
            (None, Shape::Form) => (None, "tab next · shift-tab back · esc leaves".into(), false),
        },
        (None, false, true) => (None, format!("{} draft kept · enter to go on", icon::HOURGLASS), false),
        (None, false, false) if cx.focused == Some(b.id.as_str()) => {
            (None, format!("{} waiting on your answer · enter to type", icon::HOURGLASS), false)
        }
        (None, false, false) => (None, format!("{} waiting on your answer", icon::HOURGLASS), false),
    };
    let pill_w = pill.as_ref().map(|t| width(t) + 3).unwrap_or(0);
    let split = pill.is_some() && pill_w + width(&line) > bw as usize;
    let h = (qlines.len() + why.len()) as u16 + gap + body + 1 + split as u16 + 2;
    let mut g = Grid::new(w, h);
    let a = g.area();
    g.fill(a, Style::default().on(g0));
    g.fill(Rect::new(1, 0, w.saturating_sub(2), h), Style::default().on(ground));
    // the card has the keys: the pane says it has the focus, or a key just reached the field
    let focused = cx.focused == Some(b.id.as_str()) || (typing && cx.entry.map(|e| e.keyed).unwrap_or(false));
    let ring = if focused {
        Ring::Plain(p.purple)
    } else if let Some(&since) = cx.pulse.get(&b.id) {
        Ring::Pulse { base: p.bg3, peak: p.purple, period: cx.pulse_period, since, breaths: cx.pulse_breaths }
    } else {
        Ring::Plain(p.bg3)
    };
    parts::frame(&mut g.pen(g0, a), Rect::new(1, 0, w.saturating_sub(2), h), &ring, parts::Corners::Round, cx.now, cx.m);
    let bg = Style::default().on(ground);
    let mut y = 1;
    for (i, l) in qlines.iter().enumerate() {
        if i == 0 {
            g.put(x0, y, icon::QUESTION, bg.with_fg(p.yellow).bold());
            let x = g.put(x0 + 2, y, &b.id, bg.with_fg(p.yellow).bold());
            g.put(x + 1, y, l, bg.with_fg(p.fg).bold());
        } else {
            g.put(x0 + 3 + width(&b.id) as u16, y, l, bg.with_fg(p.fg).bold());
        }
        y += 1;
    }
    for l in &why {
        g.put(x0 + 2, y, l, bg.with_fg(p.grey1).italic());
        y += 1;
    }
    y += gap;
    let mut buttons = Vec::new();
    // the body's clip ends at the card's pad column: a control never draws onto the ring
    let clip = Rect::new(bx, y, bw, body).intersect(a);
    if let Some(d) = draft {
        let th = ControlTheme::new(p);
        // lit while he types here; an underline cursor while the pane has lost the keyboard
        let focus = match (typing, focused) {
            (true, true) => Focus::On,
            (true, false) => Focus::Resting,
            _ => Focus::Off,
        };
        let on_card = Opts { theme: &th, ground, focus };
        let in_well = Opts { ground: th.well, ..on_card };
        // a text box is a well one cell wider than its text on the left, so the text lines up
        // with the lines above it and still has an edge
        if !matches!(d, Draft::Form(_)) {
            g.fill(Rect::new(bx.saturating_sub(1), y, bw + 1, body).intersect(a), Style::default().on(th.well));
        }
        match d {
            Draft::Line(f) => {
                vc::text_field(&mut g, Rect::new(bx, y, bw, 1), f, &in_well, clip);
            }
            Draft::Lines(t) => {
                vc::text_area(&mut g, Rect::new(bx, y, bw, body), t, &in_well, clip);
            }
            Draft::Form(f) => {
                vc::form(&mut g, Rect::new(bx, y, bw, body), f, &on_card, clip);
            }
        }
        // a click anywhere on the controls starts typing
        buttons.extend((0..body).map(|r| (bx, y + r, bw, format!("mg:type/{}", b.id))));
    } else if let Some(rows) = &answer {
        put_rows(&mut g, rows, bx, y, bw, bg.with_fg(p.grey1), bg.with_fg(p.fg));
    }
    y += body;
    let x = match &pill {
        Some(t) => {
            parts::pill(&mut g.pen(ground, a), bx, y, &truncate(t, bw.saturating_sub(2) as usize), parts::Pill { fill: p.purple, ink: p.bg0 }) + 1
        }
        None => bx,
    };
    let (lx, ly) = if split { (bx, y + 1) } else { (x, y) };
    g.put(lx, ly, &truncate(&line, lim.saturating_sub(lx) as usize), bg.with_fg(if hot { p.red } else { p.grey1 }));
    Drawn { grid: Some(g), ring: Some(ring), buttons, ..Default::default() }
}

/// The card once its reader has the answer (or went ahead without one): a decided row. A short
/// answer sits on the row; a longer one, or a form's, is under it, two rows at most until the
/// row has the focus.
fn resolved(cx: &Ctx, b: &Block, dec: Option<&Decision>, w: u16) -> Drawn {
    let p = cx.p;
    let at = dec.map(|d| d.at.as_str()).or_else(|| b.opt("applied_at"));
    let Some(d) = dec else {
        return Drawn { grid: Some(components::decided_row(cx, 1, &b.id, b.s("text"), None, false, at, w)), ..Default::default() };
    };
    let short = d.value.as_str().filter(|t| !t.contains('\n') && width(t) <= 24);
    if let Some(t) = short {
        return Drawn { grid: Some(components::decided_row(cx, 1, &b.id, b.s("text"), Some((t, true)), true, at, w)), ..Default::default() };
    }
    let head = components::decided_row(cx, 1, &b.id, b.s("text"), None, true, at, w);
    let (x, rw) = (1 + TX + 2, w.saturating_sub(1 + TX + 3));
    let mut rows = answer_rows(b, &d.value, rw as usize);
    let all = rows.len();
    if !components::in_full(cx, b) && all > 2 {
        rows.truncate(2);
        rows.push((String::new(), format!("… {} more", all - 2)));
    }
    let mut g = Grid::new(w, head.h + rows.len() as u16);
    let a = g.area();
    g.fill(a, Style::default().on(p.bg0));
    g.blit(&head, 0, head.h, 0, 0, a);
    g.put(1 + TX, head.h, "→", Style::fg(p.grey1).on(p.bg0));
    put_rows(&mut g, &rows, x, head.h, rw, Style::fg(p.grey1).on(p.bg0), Style::fg(p.purple).on(p.bg0));
    Drawn { grid: Some(g), ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::State;
    use vellum::anim::Motion;
    use vellum::color::EVERFOREST;
    use vellum::input::Mods;

    fn block(v: Value) -> Block {
        let b: Block = serde_json::from_value(v).unwrap();
        crate::doc::check_block(&b).unwrap();
        b
    }

    fn line() -> Block {
        block(
            json!({"type": "question", "id": "q1", "text": "What should the release be called?", "why": "It goes on the tag", "placeholder": "a short name"}),
        )
    }

    fn lines() -> Block {
        block(json!({"type": "question", "id": "q2", "text": "Anything else?", "lines": 3}))
    }

    fn form() -> Block {
        block(json!({"type": "question", "id": "f1", "text": "Deploy settings", "submit": "Deploy", "fields": [
            {"key": "env", "label": "Environment", "kind": "choice", "options": ["staging", "production"], "other": true, "required": true},
            {"key": "replicas", "label": "Replicas", "kind": "slider", "min": 1, "max": 12, "value": 3},
            {"key": "migrate", "label": "Run migrations", "kind": "toggle"},
            {"key": "owner", "label": "On call", "required": true},
            {"key": "note", "label": "Note", "kind": "area"}]}))
    }

    fn key(k: Key) -> Event {
        Event::Key(k, Mods::default())
    }

    fn type_str(e: &mut Entry, s: &str) {
        for c in s.chars() {
            assert_eq!(e.handle(&key(Key::Char(c)), 0.0), Reply::Consumed, "{c:?}");
        }
    }

    /// Draw `b`'s card at width `w` with `entry` as the pane's typing state; `focused`: the card
    /// has the pane's focus. Icons read as their plain stand-ins.
    fn card(b: &Block, state: &State, entry: Option<&Entry>, focused: bool, delivered: u64, w: u16) -> Grid {
        let doc: Doc = serde_json::from_value(json!({"id": "plan", "blocks": [serde_json::to_value(b).unwrap()]})).unwrap();
        let (flash, progress, images, pulse) = (HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
        let cx = Ctx {
            doc: &doc,
            state,
            p: &EVERFOREST,
            now: 0.0,
            wall: 0.0,
            m: Motion { on: false, slow: 1.0 },
            delivered,
            flash: &flash,
            progress: &progress,
            kitty: false,
            cell: (10, 20),
            plots: Default::default(),
            images: &images,
            focused: focused.then_some(b.id.as_str()),
            pulse: &pulse,
            pulse_period: 2.4,
            pulse_breaths: 0.0,
            mouse: true,
            hover: None,
            flog: false,
            entry,
            linked: true,
            consumer: "Otto",
            sorts: &crate::components::NO_SORTS,
        };
        draw(&cx, b, w).grid.unwrap()
    }

    fn text(g: &Grid) -> String {
        components::plain_text(&g.to_text()).lines().map(|l| l.trim_end().to_string()).collect::<Vec<_>>().join("\n")
    }

    fn answered(id: &str, v: Value, seq: u64) -> State {
        let mut s = State::default();
        s.decisions.insert(
            id.into(),
            Decision {
                kind: "answer".into(),
                value: v,
                by: crate::who::HUMAN.into(),
                at: "2026-12-15T10:00:00Z".into(),
                reason: None,
                via: Some("key".into()),
                seq,
                under: None,
                hash: None,
            },
        );
        s
    }

    #[test]
    fn a_question_without_options_takes_text_and_one_with_fields_is_a_form() {
        assert_eq!(shape(&line()), Some(Shape::Line));
        assert_eq!(shape(&lines()), Some(Shape::Lines(3)));
        assert_eq!(shape(&form()), Some(Shape::Form));
        let pick = block(json!({"type": "question", "id": "p", "text": "?", "options": ["a", "b"]}));
        assert_eq!(shape(&pick), None, "options make it a pick");
        assert_eq!(shape(&block(json!({"type": "text", "id": "t", "text": "x"}))), None);
        // the box is never taller than the pane can afford
        assert_eq!(shape(&block(json!({"type": "question", "id": "p", "text": "?", "lines": 400}))), Some(Shape::Lines(12)));
    }

    #[test]
    fn a_form_that_cannot_be_drawn_is_refused_on_write_with_the_reason() {
        let bad = |fields: Value| {
            crate::doc::check_block(&serde_json::from_value(json!({"type": "question", "id": "f", "text": "?", "fields": fields})).unwrap())
                .unwrap_err()
        };
        assert!(bad(json!([])).contains("at least one field"));
        assert!(bad(json!("x")).contains("fields is a list"));
        assert!(bad(json!([{"label": "no key"}])).contains("needs a key"));
        assert!(bad(json!([{"key": "a"}, {"key": "a"}])).contains("share this key"));
        assert!(bad(json!([{"key": "a", "kind": "date"}])).contains("isn't one of text area toggle slider choice"));
        assert!(bad(json!([{"key": "a", "kind": "choice"}])).contains("needs options"));
        assert!(bad(json!([{"key": "a", "kind": "slider", "min": 5, "max": 5}])).contains("min < max"));
        assert!(bad(json!([{"key": "a", "colour": "red"}])).contains("no setting \"colour\""));
        let both: Block =
            serde_json::from_value(json!({"type": "question", "id": "f", "text": "?", "options": ["a", "b"], "fields": [{"key": "a"}]})).unwrap();
        assert!(crate::doc::check_block(&both).unwrap_err().contains("not both"));
    }

    #[test]
    fn typing_fills_the_draft_and_enter_sends_its_trimmed_text() {
        let (b, mut e) = (line(), Entry::default());
        assert!(e.start(&b, None));
        assert_eq!(e.typing(), Some("q1"));
        // an empty answer is not one: the card says so and the field keeps the keys
        assert_eq!(e.handle(&key(Key::Enter), 0.0), Reply::Consumed);
        assert_eq!(e.refused.as_deref(), Some("nothing typed yet"));
        type_str(&mut e, "  v2 日本語 👍 ");
        assert_eq!(e.refused, None, "the next key clears the message");
        assert_eq!(e.handle(&key(Key::Enter), 0.0), Reply::Submit);
        assert_eq!(e.value("q1"), Some(json!("v2 日本語 👍")));
        e.sent("q1");
        assert_eq!((e.typing(), e.draft("q1")), (None, None));
    }

    #[test]
    fn leaving_keeps_a_draft_with_text_and_drops_an_empty_one() {
        let (b, mut e) = (line(), Entry::default());
        e.start(&b, None);
        assert_eq!(e.handle(&key(Key::Esc), 0.0), Reply::Cancel);
        e.leave();
        assert_eq!(e.draft("q1"), None, "nothing typed: no draft to keep");
        e.start(&b, None);
        type_str(&mut e, "half");
        // C-c leaves like Esc
        assert_eq!(e.handle(&Event::Key(Key::Char('c'), Mods { ctrl: true, ..Mods::default() }), 0.0), Reply::Cancel);
        e.leave();
        assert_eq!(e.typing(), None);
        assert_eq!(e.value("q1"), Some(json!("half")));
        // coming back goes on from the draft, not from the answer already sent
        e.start(&b, Some(&json!("sent before")));
        type_str(&mut e, " way");
        assert_eq!(e.value("q1"), Some(json!("half way")));
    }

    #[test]
    fn several_lines_take_enter_alt_enter_sends_and_a_paste_keeps_its_line_breaks() {
        let (b, mut e) = (lines(), Entry::default());
        e.start(&b, None);
        type_str(&mut e, "one");
        assert_eq!(e.handle(&key(Key::Enter), 0.0), Reply::Consumed);
        assert_eq!(e.handle(&Event::Paste("two\r\nthree\tend\u{7}".into()), 0.0), Reply::Consumed);
        assert_eq!(e.value("q2"), Some(json!("one\ntwo\nthree    end")));
        assert_eq!(e.handle(&Event::Key(Key::Enter, Mods { alt: true, ..Mods::default() }), 0.0), Reply::Submit);
        // one line takes a paste's breaks as blanks
        let (b, mut e) = (line(), Entry::default());
        e.start(&b, None);
        e.handle(&Event::Paste("a\nb".into()), 0.0);
        assert_eq!(e.value("q1"), Some(json!("a b")));
    }

    #[test]
    fn a_form_walks_its_fields_refuses_blank_required_ones_and_sends_values_by_key() {
        let (b, mut e) = (form(), Entry::default());
        e.start(&b, None);
        let tab = |e: &mut Entry, n: usize| (0..n).for_each(|_| assert_eq!(e.handle(&key(Key::Tab), 0.0), Reply::Consumed));
        tab(&mut e, 5);
        // on the button with both required fields blank: refused, marked, back to the first
        assert_eq!(e.handle(&key(Key::Enter), 0.0), Reply::Consumed);
        let Some(Draft::Form(f)) = e.draft("f1") else { panic!() };
        assert_eq!(f.fields.iter().map(|x| x.error.as_deref()).collect::<Vec<_>>(), vec![Some("required"), None, None, Some("required"), None]);
        assert_eq!(f.focus(), 0);
        // the choice: down to "other…", which takes text
        for _ in 0..3 {
            e.handle(&key(Key::Down), 0.0);
        }
        type_str(&mut e, "canary 東京");
        tab(&mut e, 1);
        e.handle(&key(Key::Right), 0.0);
        e.handle(&key(Key::Right), 0.0);
        tab(&mut e, 1);
        e.handle(&key(Key::Char(' ')), 0.0);
        tab(&mut e, 1);
        type_str(&mut e, "sulin");
        tab(&mut e, 2);
        assert_eq!(e.handle(&key(Key::Enter), 0.0), Reply::Submit);
        assert_eq!(e.value("f1"), Some(json!({"env": "canary 東京", "replicas": 5, "migrate": true, "owner": "sulin", "note": ""})));
    }

    /// A card is as wide as the room its place gives it (a card inside a bordered section is
    /// narrower than the pane's rows): `fit_in` asks for each card's width, so a long draft
    /// wraps inside its card and the card's right edge stays whole.
    #[test]
    fn a_draft_is_fitted_to_its_own_cards_width() {
        let (b, mut e) = (block(json!({"type": "question", "id": "q1", "text": "Say more", "lines": 3})), Entry::default());
        let doc: Doc = serde_json::from_value(json!({"id": "plan", "blocks": [serde_json::to_value(&b).unwrap()]})).unwrap();
        e.start(&b, None);
        type_str(&mut e, "a long answer that has to wrap well before the edge of a narrow card inside a box");
        e.fit_in(&doc, Some("q1"), true, |id| if id == "q1" { 40 } else { 80 });
        let t = text(&card(&b, &State::default(), Some(&e), true, 0, 40));
        for l in t.lines().filter(|l| !l.trim().is_empty()) {
            assert!(l.trim_end().ends_with(['╮', '│', '╯']) && width(l.trim_end()) == 39, "the card's right edge is whole: {l:?}\n{t}");
        }
    }

    #[test]
    fn a_draft_follows_its_block_and_typing_ends_where_the_focus_left() {
        let (b, mut e) = (line(), Entry::default());
        let doc = |b: &Block| -> Doc { serde_json::from_value(json!({"id": "plan", "blocks": [serde_json::to_value(b).unwrap()]})).unwrap() };
        e.start(&b, None);
        type_str(&mut e, "kept");
        e.fit(&doc(&b), Some("q1"), true, 60);
        assert_eq!(e.typing(), Some("q1"));
        // the author rewrote the question into several lines: the text typed so far carries over
        let b2 = block(json!({"type": "question", "id": "q1", "text": "Say more", "lines": 4}));
        e.fit(&doc(&b2), Some("q1"), true, 60);
        assert!(matches!(e.draft("q1"), Some(Draft::Lines(_))));
        assert_eq!(e.value("q1"), Some(json!("kept")));
        // the focus moved to another row (a click): the field lets go, the draft stays
        e.fit(&doc(&b2), Some("other"), true, 60);
        assert_eq!((e.typing(), e.value("q1")), (None, Some(json!("kept"))));
        // the question became a pick, or went: nothing to type into
        let pick = block(json!({"type": "question", "id": "q1", "text": "?", "options": ["a", "b"]}));
        e.fit(&doc(&pick), Some("q1"), true, 60);
        assert_eq!(e.draft("q1"), None);
    }

    #[test]
    fn an_answer_from_outside_the_pane_is_checked_as_the_controls_would() {
        assert_eq!(answer_value(&line(), "  v2  "), Ok(json!("v2")));
        assert!(answer_value(&line(), "   ").is_err());
        assert!(answer_value(&line(), &"x".repeat(MAX_ANSWER + 1)).is_err());
        let pick = block(json!({"type": "question", "id": "p", "text": "?", "options": ["a", "b"]}));
        assert!(answer_value(&pick, "a").unwrap_err().contains("mg:pick/p"));
        let f = form();
        assert_eq!(
            answer_value(&f, r#"{"env": "staging", "owner": " ada "}"#),
            Ok(json!({"env": "staging", "replicas": 3, "migrate": false, "owner": "ada", "note": ""}))
        );
        assert!(answer_value(&f, r#"{"env": "staging"}"#).unwrap_err().contains("\"owner\" is required"));
        assert!(answer_value(&f, r#"{"env": "staging", "owner": "a", "replicas": 40}"#).unwrap_err().contains("\"replicas\" doesn't take 40"));
        assert!(answer_value(&f, r#"{"env": "staging", "owner": "a", "colour": 1}"#).unwrap_err().contains("no field \"colour\""));
        assert!(answer_value(&f, "staging").unwrap_err().contains("JSON object"));
        // "other" lets the choice take any text; without it only an option
        assert!(answer_value(&f, r#"{"env": "moon", "owner": "a"}"#).is_ok());
        let strict = block(json!({"type": "question", "id": "s", "text": "?", "fields": [{"key": "env", "kind": "choice", "options": ["a", "b"]}]}));
        assert!(answer_value(&strict, r#"{"env": "moon"}"#).is_err());
    }

    #[test]
    fn the_reader_is_told_the_answer_whole() {
        assert_eq!(told(&json!("v2 日本語")), "“v2 日本語”");
        assert_eq!(told(&json!("one\ntwo")), "\n  > one\n  > two");
        assert_eq!(told(&json!({"env": "staging", "n": 3})), r#"{"env":"staging","n":3}"#);
        assert_eq!(brief(&json!({"env": "staging", "on": true, "note": "a\nb"})), "env: staging; on: true; note: a b");
        let long = "x".repeat(900);
        assert!(told(&json!(long)).contains(&long), "never cut");
    }

    #[test]
    fn the_card_waiting_typed_into_and_sent() {
        let (b, st) = (line(), State::default());
        vellum::grid::assert_lines(
            &text(&card(&b, &st, None, false, 0, 56)),
            &[
                " ╭────────────────────────────────────────────────────╮",
                " │ ? q1 What should the release be called?            │",
                " │   It goes on the tag                               │",
                " │   a short name                                     │",
                " │   ⧗ waiting on your answer                         │",
                " ╰────────────────────────────────────────────────────╯",
            ],
        );
        let mut e = Entry::default();
        e.start(&b, None);
        type_str(&mut e, "v2 日本語 👍");
        let doc: Doc = serde_json::from_value(json!({"id": "plan", "blocks": [serde_json::to_value(&b).unwrap()]})).unwrap();
        e.fit(&doc, Some("q1"), true, 30);
        vellum::grid::assert_lines(
            &text(&card(&b, &st, Some(&e), true, 0, 30)),
            &[
                " ╭──────────────────────────╮",
                " │ ? q1 What should the     │",
                " │      release be called?  │",
                " │   It goes on the tag     │",
                " │   v2 日本語 👍           │",
                " │   enter sends · esc lea… │",
                " ╰──────────────────────────╯",
            ],
        );
        // the cursor is the cell after the emoji: a block in the text colour
        let g = card(&b, &st, Some(&e), true, 0, 30);
        let cur = g.get(5 + 12, 4).unwrap();
        assert_eq!((cur.style.bg, cur.style.fg), (Some(EVERFOREST.fg), Some(ControlTheme::new(&EVERFOREST).well)), "cursor after 12 cells of text");
        // sent and not yet read: the card shows the answer
        let st = answered("q1", json!("v2 日本語 👍"), 7);
        vellum::grid::assert_lines(
            &text(&card(&b, &st, None, false, 0, 56)),
            &[
                " ╭────────────────────────────────────────────────────╮",
                " │ ? q1 What should the release be called?            │",
                " │   It goes on the tag                               │",
                " │   v2 日本語 👍                                     │",
                " │   [ ☺ you answered ]                               │",
                " │   ➤ sent · Otto reads it next turn                 │",
                " ╰────────────────────────────────────────────────────╯",
            ],
        );
        // read: a decided row with the answer on it
        let t = text(&card(&b, &st, None, false, 7, 56));
        assert!(t.starts_with(" ✓  q1") && t.contains("→ v2 日本語 👍"), "{t}");
    }

    #[test]
    fn a_long_answer_once_read_sits_under_its_row_two_rows_until_focused() {
        let b = lines();
        let st = answered("q2", json!("first line\nsecond line\nthird line\nfourth line"), 3);
        let t = text(&card(&b, &st, None, false, 3, 50));
        assert_eq!(t.lines().count(), 4, "{t}");
        assert!(t.contains("first line") && t.contains("second line") && t.contains("… 2 more") && !t.contains("fourth"), "{t}");
        let t = text(&card(&b, &st, None, true, 3, 50));
        assert!(t.contains("fourth line"), "{t}");
        // a form's values under their labels
        let st = answered("f1", json!({"env": "staging", "replicas": 5, "migrate": true, "owner": "ada", "note": ""}), 3);
        let t = text(&card(&form(), &st, None, true, 3, 50));
        assert!(t.contains("Environment     staging") && t.contains("Run migrations  yes"), "{t}");
    }

    /// Any keys into any card at any width: nothing panics, every cell of the card's grid is
    /// drawn on a ground, and the grid is exactly as wide as asked.
    #[test]
    fn fuzz_any_keys_at_any_width_draw_a_whole_card() {
        let mut seed = 0x9e3779b97f4a7c15u64;
        let mut rnd = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let blocks = [line(), lines(), form()];
        let keys = [
            Key::Enter,
            Key::Esc,
            Key::Tab,
            Key::BackTab,
            Key::Up,
            Key::Down,
            Key::Left,
            Key::Right,
            Key::Backspace,
            Key::Delete,
            Key::Home,
            Key::End,
            Key::Char(' '),
            Key::Char('a'),
            Key::Char('語'),
            Key::Char('👍'),
            Key::Char('\u{301}'),
            Key::Char('w'),
            Key::Char('k'),
        ];
        for case in 0..600 {
            let b = &blocks[rnd(3) as usize];
            let doc: Doc = serde_json::from_value(json!({"id": "plan", "blocks": [serde_json::to_value(b).unwrap()]})).unwrap();
            let mut e = Entry::default();
            e.start(b, None);
            for _ in 0..rnd(30) {
                let m = Mods { ctrl: rnd(5) == 0, alt: rnd(6) == 0, shift: rnd(6) == 0, ..Mods::default() };
                match e.handle(&Event::Key(keys[rnd(keys.len() as u64) as usize], m), 0.0) {
                    Reply::Cancel => e.leave(),
                    Reply::Submit => assert!(e.value(&b.id).is_some()),
                    _ => {}
                }
                if e.typing().is_none() {
                    e.start(b, None);
                }
            }
            let w = rnd(90) as u16;
            e.fit(&doc, Some(&b.id), rnd(2) == 0, w);
            let g = card(b, &State::default(), Some(&e), rnd(2) == 0, 0, w);
            assert_eq!(g.w, w, "case {case}");
            for y in 0..g.h {
                for x in 0..g.w {
                    assert!(g.get(x, y).unwrap().style.bg.is_some(), "case {case}: cell {x},{y} of a {w}-wide card has no ground");
                }
            }
        }
    }
}
