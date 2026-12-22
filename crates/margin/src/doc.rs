//! The artifact document: a tree of typed components keyed by id, and the id-addressed operations
//! the AI uses to change it. The AI writes meaning (`todo`, `question`, `claim`), never layout.

use crate::util::valid_id;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Block {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Block>,
    #[serde(flatten)]
    pub f: Map<String, Value>,
}

impl Block {
    pub fn s(&self, k: &str) -> &str {
        self.f.get(k).and_then(|v| v.as_str()).unwrap_or("")
    }
    pub fn opt(&self, k: &str) -> Option<&str> {
        self.f.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty())
    }
    pub fn num(&self, k: &str) -> Option<f64> {
        self.f.get(k).and_then(|v| v.as_f64())
    }
    pub fn flag(&self, k: &str) -> bool {
        self.f.get(k).and_then(|v| v.as_bool()).unwrap_or(false)
    }
    pub fn strs(&self, k: &str) -> Vec<String> {
        self.f
            .get(k)
            .and_then(|v| v.as_array())
            .map(|a| a.iter().map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string())).collect())
            .unwrap_or_default()
    }
    /// A list of numbers (a `Ty::Nums` field): its numbers in order, anything else in it skipped;
    /// empty when the field is missing or not a list.
    pub fn nums(&self, k: &str) -> Vec<f64> {
        self.f.get(k).and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_f64()).collect()).unwrap_or_default()
    }
    /// Stable content hash (for reconcile: same id + different hash = changed).
    pub fn hash(&self) -> u64 {
        // children hash separately, so a changed child doesn't mark its whole section changed
        let mut shallow = self.clone();
        shallow.children.clear();
        // a refresh that only says "still true at a later time" is no change to mark
        shallow.f.remove("as_of");
        crate::util::fnv64(serde_json::to_string(&shallow).unwrap_or_default().as_bytes())
    }
}

/// A field's type in the component schema. `Text` fields always store strings (`set … text 2026`
/// keeps "2026"), so a value never guesses its way into a type the renderer can't draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ty {
    Text,
    Num,
    Bool,
    /// a list of strings (`options`)
    List,
    /// a list of numbers (`spark`)
    Nums,
    /// one of these strings
    Enum(&'static [&'static str]),
    /// any JSON (machine-written payloads: a diff's rows, a proposal)
    Any,
}

impl Ty {
    pub fn name(&self) -> String {
        match self {
            Ty::Text => "text".into(),
            Ty::Num => "number".into(),
            Ty::Bool => "bool".into(),
            Ty::List => "list of text".into(),
            Ty::Nums => "list of numbers".into(),
            Ty::Enum(v) => format!("one of {}", v.join(" ")),
            Ty::Any => "json".into(),
        }
    }
    fn tag(&self) -> &'static str {
        match self {
            Ty::Text => "text",
            Ty::Num => "number",
            Ty::Bool => "bool",
            Ty::List => "list",
            Ty::Nums => "numbers",
            Ty::Enum(_) => "enum",
            Ty::Any => "json",
        }
    }
}

pub(crate) const TONES: &[&str] =
    &["green", "ok", "yellow", "warn", "red", "bad", "orange", "changed", "blue", "claude", "aqua", "purple", "you", "grey", "dim", "fg"];
/// One todo status vocabulary for both writers: Claude's `set … status` and sulin's tick menu.
pub const STATUSES: &[&str] = &["todo", "doing", "done", "blocked", "skipped", "next"];

/// One component type: what it means, its fields, whether it holds children, sulin's action.
pub struct Kind {
    pub name: &'static str,
    pub about: &'static str,
    pub fields: &'static [(&'static str, Ty, &'static str)],
    pub children: bool,
    pub action: &'static str,
}

/// What `actions` holds, said once for every type that takes it.
pub(crate) const ACTIONS_NOTE: &str = "list of {key, name, label?}: with this block focused, the key appends the event <board>.<name> carrying the block's id and a snapshot of it; a handler registered for that name does the work (margin help handlers). key: one character the pane doesn't use itself; label: what the hint row shows (default: name). A table's actions apply to each of its rows. A key the block's own list and a list behind it (its table's, the board's) give different names, or one name under different keys in different lists, is written and warned about on stderr (margin help dashboards)";

/// `after`, wherever a kind takes it (todo, tr): one field, one meaning.
const LINKS_NOTE: &str = "the rows this one follows: an id or a list of ids of rows in the same list (a section's todos, a table's rows); the pane draws each link as a lane (margin help graphs); an id that names no such row is ignored";
const PROPOSAL: (&str, Ty, &str) = ("proposal", Ty::Any, "written by margin propose");

/// The component schema, checked on every write (CLI, apply, handlers, owners) and printed by `margin
/// schema`, so the skill and the guide point here instead of keeping their own tables. A new
/// type is a row here plus its drawing in components.rs.
pub const SCHEMA: &[Kind] = &[
    Kind { name: "section", about: "a titled group", children: true, action: "fold (click the header, or the top border of a bordered one)",
        fields: &[("title", Ty::Text, "the header line"), ("note", Ty::Text, "right of the title, shown open"), ("note_tone", Ty::Enum(TONES), "the note's color (default grey)"), ("summary", Ty::Text, "right of the title, shown folded"), ("folded", Ty::Bool, "starts folded"), ("border", Ty::Bool, "a box around the section, its title in the top border; folded it is one row, a rule holding the title (its right end then shows summary, else note, else how many items are inside)"), ("count", Ty::Bool, "false: no count of what is inside while folded (the number after a folded title that has no summary; the \"3 items\" of a folded bordered section). An open section never shows a count"), ("variant", Ty::Enum(&["card", "quiet", "emphasis"]), "the section's look; card: a box, as border true (variant wins when both are set); quiet: a lowered header in grey, no count, no blank row above, for what a reader may skip (logs, references, done work), tone ignored; emphasis: a box whose border and title take the tone (yellow without one) even folded, purple with the focus, for the one group to read first"), ("tone", Ty::Enum(TONES), "the header's color"), ("prose", Ty::Bool, "its children are spaced like a document: a blank row between paragraphs and between unlike blocks, none inside a list (margin doc sets it)")] },
    Kind { name: "tabs", about: "views of one dashboard: its children are sections, their titles a tab strip, one section's content shown at a time", children: true, action: "switch (click a tab, ]t / [t)",
        fields: &[] },
    Kind { name: "text", about: "a paragraph", children: false, action: "",
        fields: &[("text", Ty::Text, "the paragraph; wraps; **bold** *italic* ~~struck~~ `code` [label](url) @[name]; a bare https:// URL is a link span too; \\* keeps a marker as text; ~[3 5 2 9] a sparkline of those numbers; ~[@dataset.field] one of a dataset's newest values (12 cells; ~[@dataset.field:24|orange] sets the width and the color), here and wherever markup is taken"), ("style", Ty::Enum(&["note", "dim", "warn"]), "note: an aside (grey and upright, drawn as dim), dim: grey, warn: yellow"), ("tone", Ty::Enum(TONES), "the text's color"), ("quote", Ty::Num, "quoted text: this many bars at the left (1 a quote, 2 a quote inside one; at most 4)"), ("target", Ty::Text, "URL or mg: token: the paragraph takes the focus, enter or a click opens it, and the focus shows the URL under the text")] },
    Kind { name: "code", about: "monospace lines, colored by language: a fenced block (margin doc makes them)", children: false, action: "",
        fields: &[("text", Ty::Text, "lines, kept as written; a line too long is cut with … and wraps while the block has the focus, between tokens (never inside a word or an operator like ->), a dotted bar marking the rows that continue it"), ("language", Ty::Text, "the language, shown as a label and used to color the code: a name (cpp python json jsonnet starlark bazel rust sh toml yaml markdown diff, and more), an extension (cc, bzl, libsonnet) or a file name (BUILD, MODULE.bazel, main.rs); anything else draws plain. Config highlight: false turns the colors off")] },
    Kind { name: "bullet", about: "a bullet; children are sub-bullets", children: true, action: "",
        fields: &[("text", Ty::Text, "one idea; wraps; markup as in text"), ("tone", Ty::Enum(TONES), "the text's color"), ("task", Ty::Enum(&["open", "done"]), "a checklist item of a note: a box in place of the bullet (content; a step you track is a todo)"), ("target", Ty::Text, "URL or mg: token, as on text"), ("rests_on", Ty::List, "ids of the questions and claims a rule comes from (rests_on=Q1), on the board or gone; never drawn, `margin why` reads it")] },
    Kind { name: "todo", about: "a plan step", children: false, action: "tick (mg:todo/<id>, space)",
        fields: &[("text", Ty::Text, "the step; wraps; **bold** `code` @[name]"), ("note", Ty::Text, "dim text after the step, set off by a dot (under it when the row is full): a result, a reason"), ("status", Ty::Enum(STATUSES), "default todo; next: sulin's mark for what to do next"), ("after", Ty::Any, LINKS_NOTE), ("rests_on", Ty::List, "ids of the claims this step assumes and the questions that decided it (rests_on=A1,Q2); striking a claim flags the step"), ("owner", Ty::Enum(&["you", "claude"]), "you: sulin's own step; Claude stops there and they mark it done"), PROPOSAL] },
    Kind { name: "progress", about: "a bar: a section's done todos, or a value", children: false, action: "",
        fields: &[("of", Ty::Text, "a section id"), ("value", Ty::Num, "0-1"), ("label", Ty::Text, "text before the bar")] },
    Kind { name: "timer", about: "elapsed since, or left until", children: false, action: "",
        fields: &[("since", Ty::Text, "RFC 3339"), ("until", Ty::Text, "RFC 3339"), ("label", Ty::Text, "text before the time")] },
    Kind { name: "status", about: "a check or job", children: false, action: "open",
        fields: &[("text", Ty::Text, "what is checked"), ("state", Ty::Enum(&["running", "pass", "fail"]), "its glyph; fail marks the tab"), ("result", Ty::Text, "a short outcome at the right: exit 2, 14 passed"), ("spark", Ty::Nums, "recent values, drawn as a sparkline"), ("target", Ty::Text, "URL or mg: token"), ("actions", Ty::Any, ACTIONS_NOTE)] },
    Kind { name: "question", about: "something sulin answers: a choice (options), text typed into the card (no options), or a form (fields)", children: false, action: "pick (1-9, mg:pick/<id>=<opt>); type (enter or a click opens the field, enter sends (alt-enter in a box of several rows), esc leaves; mg:answer/<id>=<text>)",
        fields: &[("text", Ty::Text, "the question"), ("options", Ty::List, "the answers, two or more; each is a button. None (and no fields): sulin types the answer"), ("lines", Ty::Num, "typed answer: rows of the answer box; above 1, enter starts a new line, alt-enter sends and the answer may hold several (default 1, at most 12)"), ("placeholder", Ty::Text, "typed answer: dim text in the empty box, such as an example answer"), ("fields", Ty::Any, "a form, answered in one go: list of {key, label?, kind?: text area toggle slider choice (default text), required?, placeholder?, value?: what it starts with, rows? (area), on? off? (a toggle's labels), min? max? step? (slider; default 0 100 1), options? (choice), other?: true (a choice that also takes typed text)}; the answer is an object by key"), ("submit", Ty::Text, "a form's button label (default Send)"), ("suggest", Ty::Text, "one of options: your recommendation, a line on the card; no option is highlighted until sulin picks"), ("default", Ty::Text, "one of options; only when sulin asked for a default"), ("why", Ty::Text, "why it matters or what each answer costs: drawn under the question in the text's own ink, wrapped, so write it to be read"), ("applies", Ty::Text, "a step id (the default is taken when that step starts), or prose"), ("takes_at", Ty::Any, "RFC 3339: the default is taken then (a countdown on the card)"), ("applied", Ty::Bool, "you took the default"), ("applied_at", Ty::Text, "set for you when applied goes true"), PROPOSAL] },
    Kind { name: "claim", about: "an assumption sulin can strike; with a check, it says by itself whether it holds", children: false, action: "strike (mg:strike/<id>, x)",
        fields: &[("text", Ty::Text, "the assumption; wraps; **bold** `code` @[name]"), ("check", Ty::Text, "a source and its parameters that test it, run on a timer: has PATH TEXT, lacks PATH TEXT, port 5432 or any other (margin source ls); ok holds, fail or idle is broken"), ("ack", Ty::Text, "your reply once it is struck, shown under it"), PROPOSAL] },
    Kind { name: "decided", about: "a settled decision", children: false, action: "",
        fields: &[("text", Ty::Text, "what was decided; wraps; **bold**"), ("by", Ty::Text, "claude or you"), ("at", Ty::Text, "when: RFC 3339, or a short label")] },
    Kind { name: "link", about: "a link", children: false, action: "open",
        fields: &[("text", Ty::Text, "the label shown; the focus shows the target under it"), ("target", Ty::Text, "URL or mg: token"), ("actions", Ty::Any, ACTIONS_NOTE)] },
    Kind { name: "image", about: "a PNG; not part of the documented set; may be removed", children: false, action: "",
        fields: &[("path", Ty::Text, "PNG"), ("alt", Ty::Text, "shown where images can't draw (default: the path)"), ("rows", Ty::Num, "most rows it takes (default 18)"), ("cols", Ty::Num, "most cells wide (default: the pane)")] },
    Kind { name: "diff", about: "one file's change as a structural diff (made by margin diff, which runs difftastic): a small edit written inside its line, other changed lines tinted, the language's colors", children: false, action: "approve / reject / ask",
        fields: &[("path", Ty::Text, "the file's label in the header"), ("why", Ty::Text, "what the change is for, in a sentence; read between the file and the lines; wraps; **bold** `code`"), ("language", Ty::Any, "what difftastic detected"), ("adds", Ty::Num, "added lines"), ("dels", Ty::Num, "removed lines"), ("rows", Ty::Any, "the diff's lines, written by margin diff"), ("bare", Ty::Bool, "a delta to read inside a trail: the lines alone, whole and wrapped, no header, numbers or buttons, no focus"), ("max_rows", Ty::Num, "rows shown until the block has the focus (default 40)"), ("text", Ty::Text, "a plain unified diff, drawn when there are no rows"), ("asks", Ty::Bool, "false: shown to be read; it asks for no verdict and never counts as needing you (margin walk sets it)"), PROPOSAL] },
    Kind { name: "row", about: "one line of a ledger or monitor", children: true, action: "open (click or enter, when it has a target)",
        fields: &[("text", Ty::Text, "the line; cut at the edge, in full when focused; **bold** `code` @[name]"), ("glyph", Ty::Text, "spin done (ok) fail you (bell) perm (lock) idle ended commit wc file term, or any character; fail marks the tab"), ("tone", Ty::Enum(TONES), "the glyph's color"), ("tag", Ty::Text, "a short pill before the text: a ticket, a kind"), ("tag_tone", Ty::Enum(TONES), "the pill's color"), ("aside", Ty::Text, "dim text right of the text: exit 1, 3 files"), ("aside_tone", Ty::Enum(TONES), "the aside's color"), ("since", Ty::Any, "RFC 3339 or unix seconds"), ("meta", Ty::Text, "dim text at the far right, when there is no since"), ("detail", Ty::Text, "longer text under the row: wraps, three rows at most until the row has the focus"), ("text_tone", Ty::Enum(TONES), "the text's color"), ("bold", Ty::Bool, "the whole text bold"), ("who", Ty::Text, "a name, drawn as its badge (glyph + name in the name's color) before the text"), ("target", Ty::Text, "URL or mg: token, opened on click or enter"), ("actions", Ty::Any, ACTIONS_NOTE)] },
    Kind { name: "rule", about: "a horizontal line: a break between parts of a dashboard", children: false, action: "",
        fields: &[("text", Ty::Text, "a label inset at the left")] },
    Kind { name: "strip", about: "who did what, in which order: a lane an actor, its steps on columns all lanes share, so an act stands over what the others were doing then. An order, not a clock (timeline has the clock)", children: false, action: "",
        fields: &[("lanes", Ty::Any, "list of {name, steps: list of {at, to?, text, look?, tone?}}: at and to are columns from 0 (to defaults to at + 1; steps of one lane do not overlap; at most 64); look: act (something it does, the default), soft (a state it is in), solid (the state the picture is about), say (words alone: an outcome); tone as elsewhere (default blue, yellow, green, fg by look). Too narrow for the words side by side, it draws as a numbered list")] },
    Kind { name: "table", about: "a table: a header and aligned columns; its children are tr rows", children: true, action: "",
        fields: &[("columns", Ty::Any, "list of {key, title?, kind?: text num who id runs age state graph path diff pill bar (default text; graph: lanes joining each row to the rows its after names, no cells; path: a file path with an optional :line, its directories dim and cut from the left so the file name and line always show; diff: lines added and removed as +128 -41 in green and red; pill: a status word on a soft pill in the status's color; bar: a share as a small bar with its number beside it), align?: left right center, width?: cells, optional?: true marks a column a narrow table can do without: with cards: false it is dropped first, rightmost first; otherwise the rows become cards before any column is dropped, wrap?: true to wrap its text in the column over up to 3 lines instead of cutting it to one (a number: that many lines; the focused row always shows all of it), summary?: true on a runs column to end each strip with its failure count such as 1/6, total?: sum count avg min max, this column's cell in the table's totals row, computed from its rows: count counts the cells that hold something (any column); the others read the numbers of a text or num column and print the result as the column prints them (the same fraction, unit and currency mark; cells in different units have no total), and sum adds a diff column's two counts, colors?: on a pill column, the color of each word as an object {\"merged\": \"purple\", \"draft\": \"grey\"}: palette names or #rrggbb (the usual status words have colors already: ok done merged approved passing green, fail failed failing error blocked red, running pending review waiting yellow, draft closed skipped grey), color?: on a bar column, the color of its bars (default blue)}"), ("zebra", Ty::Bool, "false: no stripes on alternate rows (default: config dashboard.zebra, on)"), ("empty", Ty::Text, "shown while it has no rows"), ("sort", Ty::Text, "the order the rows are drawn in until the reader sorts them himself: a column's key, smallest first, or the key and desc for largest first (\"age\", \"score desc\"). Numbers and quantities sort as numbers (35m before 2h), text without case, an empty cell last either way. The rows stay as written; in the pane a click on a column's title or s on a row sorts by another column, and that choice is the pane's, kept across updates. Not in a table with a graph column"), ("totals", Ty::Any, "the cells of a totals row under the last row, an object keyed by column key: {\"title\": \"Total\", \"lines\": 1204}. Drawn in bold under a thin rule, each cell in its column, never striped or sorted, and kept at the bottom of the pane while a long table scrolls. A column can compute its own cell instead (the column's total: sum count avg min max); a cell given here wins over a computed one"), ("cards", Ty::Bool, "true: draw each row as a card of a few lines (the title, the short cells, long text under them) at any width; false: never, a narrow pane drops the optional columns from the right and then cuts text. Default: cards as soon as the pane is too narrow to show every column, so nothing is hidden"), ("rows", Ty::Text, "a dataset's name (margin data add): each of its records is a row, read by the pane when it draws; the table then holds no tr children of its own. A record's fields are the cells, by column key; its target and detail fields are the row's"), ("key", Ty::Text, "with rows: the record field that names a row (default id). The row's id is <table id>-<value>, so the focus and actions follow the record; records sharing a value are one row, the newest"), ("actions", Ty::Any, ACTIONS_NOTE)] },
    Kind { name: "tr", about: "one table row, only inside a table; give it a stable id so a rewrite reconciles", children: false, action: "open (enter, or a click on the › a table row with a target ends in)",
        fields: &[("cells", Ty::Any, "object keyed by column key: text (**bold** `code` @[name]), a number, a name (who), an id, a list of ok fail skip running or null (runs), an RFC 3339 time (age), a row glyph name (state), a file path such as src/util.rs:41 (path), a list of two counts [added, removed] or text such as +128 -41 (diff), a status word (pill), a share from 0 to 1 or [n, max] (bar: 0.45 draws a bar and 45%, [3, 10] a bar and 3/10). In a text column one cell can be a pill or a bar by itself: {\"pill\": \"blocked\", \"color\": \"red\"} or {\"bar\": [3, 10]}, color optional; in a pill or bar column the same object gives one cell its own color"), ("target", Ty::Text, "URL or mg: token, opened on click"), ("detail", Ty::Text, "longer text about the row, shown in the detail panel (d)"), ("after", Ty::Any, LINKS_NOTE), ("actions", Ty::Any, ACTIONS_NOTE)] },
    Kind { name: "runs", about: "a run strip: the last n outcomes as small squares, oldest left, a cross for a failure", children: false, action: "",
        fields: &[("label", Ty::Text, "text at the left: what ran"), ("values", Ty::Any, "list of ok fail skip running, or null for no run"), ("summary", Ty::Bool, "end with a count such as 2/20 failed"), ("data", Ty::Text, "a dataset's name (margin data add): the outcomes are read from its newest records instead of values"), ("y", Ty::Text, "with data: the record field holding ok fail skip running (default outcome)"), ("last", Ty::Num, "with data: how many of the newest records to read (default: as many as fit)")] },
    Kind { name: "plot", about: "a plot drawn in the pane: lines, an area, bars, columns, a histogram, sparklines or heat strips", children: false, action: "",
        fields: &[("kind", Ty::Enum(&["line", "area", "bars", "columns", "hist", "spark", "heat"]), "which plot (default line)"), ("series", Ty::Any, "list of {label, values, color?}: values are numbers, null for a gap; color is a palette name. With data: {label?, color?} for the fields of y, by position"), ("data", Ty::Text, "a dataset's name (margin data add): the values are read from its newest records when the pane draws, so new numbers need no write to the board"), ("y", Ty::Any, "with data: the record field to draw, or a list of fields, one series each, labeled by the field name (default: bare-number records as one series, else every numeric field)"), ("last", Ty::Num, "with data: how many of the newest records to draw (default: the plot's width in cells for line, area, spark and heat; 12 for bars and columns; 512 for hist)"), ("labels", Ty::List, "bars and columns: one label per value of the first series"), ("height", Ty::Num, "rows for line, area, columns and hist (default 8)"), ("threshold", Ty::Num, "a reference line at this value"), ("x", Ty::Any, "line and area: the labels at the left and right ends of the x axis, as a list of two texts. With data: a record field holding a time (RFC 3339 or epoch seconds), and the ends are labeled with ages (-5m, now); on bars and columns that field labels each bar"), ("legend", Ty::Bool, "line: name each series under the plot")] },
    Kind { name: "timeline", about: "who ran when: a lane a name, a bar a span, on one time axis with a line at now; its children are span blocks", children: true, action: "",
        fields: &[("window", Ty::Text, "how much time the chart shows, ending now: a length such as 90s, 30m, 2h, 1d or 1h30m (default fit: from the first start to the last end, or to now while a span is still going)"), ("lanes", Ty::List, "lane names, in the order drawn; a lane not listed follows in the order its first span appears, so this is only for an order of your own or a lane with no span yet"), ("rows", Ty::Num, "the most lanes drawn (default 12): lanes with a span still going keep their rows, and a last row counts the rest"), ("now", Ty::Any, "RFC 3339 or unix seconds: draw the chart as of this moment and not the clock (a finished run kept as a record); nothing in it then moves"), ("actions", Ty::Any, ACTIONS_NOTE)] },
    Kind { name: "span", about: "one stretch of time in a timeline's lane, only inside a timeline; give it a stable id so a rewrite reconciles", children: false, action: "open (enter, when it has a target)",
        fields: &[("text", Ty::Text, "the span's label: inside its bar when it fits, beside it when not, in full while the span has the focus"), ("lane", Ty::Text, "the lane it is drawn in: an agent, a job, a machine (spans without one share an unnamed lane)"), ("start", Ty::Any, "when it began: RFC 3339 or unix seconds"), ("end", Ty::Any, "when it ended; without one it is still going and its bar grows to now"), ("status", Ty::Enum(crate::timeline::SPAN_STATUSES), "running: a bar up to now with its elapsed time; ok: a bar; failed: a bar that ends in a cross; waiting: a hatched bar, in the color of what needs you; cancelled: a thin line (default: running without an end, ok with one)"), ("detail", Ty::Text, "longer text about the span: under the chart while the span has the focus, and in the detail panel (d)"), ("target", Ty::Text, "URL or mg: token, opened on enter or a double click"), ("actions", Ty::Any, ACTIONS_NOTE)] },
    Kind { name: "meter", about: "a budget: what is used of a limit as a bar with its soft thresholds marked, and when it runs out; meters that follow one another line up", children: false, action: "",
        fields: &[("label", Ty::Text, "text at the left: what is metered"), ("used", Ty::Num, "the amount used (default: the sum of segments, or the dataset's newest record)"), ("limit", Ty::Num, "the budget; without one the meter shows the amount alone"), ("unit", Ty::Text, "after the amounts (tok, GB, h); a currency sign goes before each ($)"), ("thresholds", Ty::Nums, "soft limits, in the unit of used: the unfilled bar is tinted from each one on, and the fill takes the next color (yellow, then orange) at each one reached, red at the limit"), ("rate", Ty::Num, "units used a minute, lately: with a limit the meter says when it is full (full in 40m)"), ("history", Ty::Any, "instead of rate: a list of [time, amount] pairs (time: RFC 3339 or unix seconds); the rate is the rise over their newest quarter hour"), ("reset", Ty::Any, "RFC 3339 or unix seconds: when the budget resets (resets in 1h20); a limit that will not be reached before then is not projected"), ("segments", Ty::Any, "list of {label, value, color?}: the bar split by contributor, in this order, with a legend under it; color is a palette name or #rrggbb"), ("data", Ty::Text, "a dataset's name (margin data add): the amount is its newest record and the rate comes from its records' times, read when the pane draws, so a new number needs no write to the board"), ("y", Ty::Text, "with data: the record field holding the amount (default used; a bare-number record is the amount)"), ("x", Ty::Text, "with data: the record field holding its time, RFC 3339 or unix seconds (default t)"), ("now", Ty::Any, "RFC 3339 or unix seconds: count the time to the reset from this moment and not the clock (a record of a finished run)")] },
    Kind { name: "stops", about: "a trail: stops on one line, in the order a reader should meet them; its children are stop blocks (margin walk writes one)", children: true, action: "",
        fields: &[("source", Ty::Any, "what the trail was made from, kept and not drawn")] },
    Kind { name: "stop", about: "one stop of a trail, only inside stops or another stop (there it is a branch off it); its other children are drawn under its words: a strip, a delta, a table", children: true, action: "ask about it (a, mg:talk/<id>)",
        fields: &[("name", Ty::Text, "the part it is about: pane, daemon"), ("text", Ty::Text, "what it is, in a few words: its title, or after a name what the part does"), ("why", Ty::Text, "what it is for, why it has this shape; a new line starts a paragraph; markup as in text"), ("risk", Ty::Text, "what breaks, and for whom, when it changes: one sentence, drawn after a red !"), ("takes", Ty::Text, "what the stop before hands it: drawn on the line that leads here"), ("role", Ty::Enum(crate::stops::ROLES), "wrong, idea, surprise, proof, open, later, dead-end: its place in an argument; changed, through, leans: a part the change edits, one it only passes through, one that leans on the stop it branches off"), ("part", Ty::Text, "the graph node it is about, by id or name (default: name): the map's node then lists this trail"), ("guess", Ty::Bool, "that it hangs on the stop before was not checked: the line is dotted and says so"), ("rebuilt", Ty::Bool, "the reason was made up afterwards, nobody noted it at the time: says so"), ("joins", Ty::Bool, "a branch that comes back to the line"), ("source", Ty::Any, "where it comes from (files, quotes, commands): kept for whoever is asked about it, not drawn; when code it cites has changed since, the stop says outdated"), ("actions", Ty::Any, ACTIONS_NOTE)] },
    Kind { name: "graph", about: "a map of parts: a tree of node blocks (what holds what), each row with how many parts it uses and is used by; the focused node names them and marks their rows. No edges are drawn", children: true, action: "",
        fields: &[("empty", Ty::Text, "shown while it has no nodes"), ("actions", Ty::Any, ACTIONS_NOTE)] },
    Kind { name: "node", about: "one part of a graph, only inside a graph or another node; its children are the parts it contains (a crate's modules, a module's files)", children: true, action: "fold (a node with children: click its mark, or the keys a section folds with); open (enter, when it has a target)",
        fields: &[("text", Ty::Text, "its name (default: the id)"), ("note", Ty::Text, "dim: what it is, in one column for the whole graph, cut when the pane is narrow"), ("uses", Ty::List, "ids of the nodes of the same graph it depends on; an id that names none is ignored. A folded node counts for everything inside it"), ("folded", Ty::Bool, "starts folded: its children are hidden and its row stands for them"), ("tone", Ty::Enum(TONES), "the name's color"), ("target", Ty::Text, "URL or mg: token, opened on enter"), ("detail", Ty::Text, "longer text about the part, shown in the detail panel (d)"), ("actions", Ty::Any, ACTIONS_NOTE)] },
    Kind { name: "columns", about: "two columns side by side: its children are the cells, in reading order, filled left then right, row by row (each row as tall as its taller cell). Side by side only where each column can be at least min cells wide and it has two cells; otherwise it draws exactly as its children written in its place. A cell is a text bullet todo progress timer status claim decided link row rule runs plot meter code or image block, or a section holding those; a table tabs timeline diff question graph or columns anywhere inside it is refused", children: true, action: "",
        fields: &[("min", Ty::Num, "the narrowest a column may be, in cells: 8 to 200 (default 36). Short facts (a status, a timer, a one-line row) still read at 18, which pairs them in a 44-column pane; lists and sections keep the default, and stack there"), ("weights", Ty::Any, "how the two columns split the width: two whole numbers from 1 to 9, left then right (default [1, 1]: equal). [2, 1] gives the left column two thirds, for a list beside short facts; the left takes the whole part of its share and the right the rest. Each column must still be at least min cells, so the narrower one decides where the block stacks: [2, 1] stacks sooner than [1, 1]")] },
];

/// The fields of the document itself: the envelope a whole-document `margin apply` takes
/// (cli.rs `apply_cmd`). `id`, `rev`, `updated` and `by` are margin's and never written.
pub const DOC_FIELDS: &[(&str, Ty, &str)] = &[
    ("title", Ty::Text, "the pane's title line and its tab's name (margin title; default: the board's name)"),
    ("purpose", Ty::Text, "what the pane is for, one line pinned at the top (margin purpose)"),
    ("hints", Ty::List, "reminders at the pane's bottom, one each; `key  text` (two spaces) draws a key (margin hints)"),
    ("kind", Ty::Text, "a free label for what the board is (plan, dashboard); listed by margin ls --json, never drawn"),
    ("actions", Ty::Any, "list of {key, name, label?}: actions of the whole board, offered on every block that has none of its own under that key (see a row's actions)"),
    ("blocks", Ty::Any, "the top-level components, in order: a list of {type, id, fields…, children}"),
    ("v", Ty::Num, "the format version, optional: 1"),
];

/// The fields every component takes beside its own, as it takes `type` and `id`: checked on
/// every write like a kind's own (`field_of`) and listed once by `margin schema`.
pub const COMMON_FIELDS: &[(&str, Ty, &str)] = &[
    (
        "expires",
        Ty::Text,
        "RFC 3339: past it the pane draws neither the block nor its children, and its section (or the bottom line, with none around it) says +N expired; the board keeps it (rm removes it)",
    ),
    (
        "as_of",
        Ty::Text,
        "when what the block says was last known true: RFC 3339, or now (margin stores the time of the write in its place); the blocks inside take it unless they set their own, and a block with blocks inside is as fresh as the freshest as_of in it. Alone it does nothing; write it again (set <id> as_of now) to say checked again, still true",
    ),
    (
        "stale_after",
        Ty::Text,
        "a length (90s 10m 2h 1d) after as_of: past it the block is stale, drawn grey and on one line with its age (◷ 47m), and a section of nothing but stale blocks folds; needs an as_of on the block or one around it; the blocks inside take it unless they set their own",
    ),
    (
        "expires_after",
        Ty::Text,
        "a length after as_of: past it the block expires as at its expires (with both, the earlier wins); needs an as_of; the blocks inside take it unless they set their own",
    ),
    (
        "muted",
        Ty::Bool,
        "true: done, needs less attention; the block and everything inside it are drawn muted, each colour quieter with its hue kept (margin mute B ID...). Not stale, which says may no longer be true and is drawn grey; a block that is both draws as stale. Muted is the OR down the tree: muted false inside a muted block does not un-mute it",
    ),
];

/// Kinds that carry sulin's decisions (tick, pick, strike, verdict): a write that leaves their id
/// out gets one derived from the text, never from position.
pub const DECIDABLE: &[&str] = &["todo", "question", "claim", "diff"];

/// An id from text: the first words, lowercased, joined by `-`, at most 24 characters.
pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for w in text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
        if !out.is_empty() && out.len() + 1 + w.len() > 24 {
            break;
        }
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(&w.to_ascii_lowercase());
    }
    out.truncate(24);
    out
}

/// A kind by name: margin's own first, then those a builder registered (kinds.rs).
pub fn kind(name: &str) -> Option<&'static Kind> {
    SCHEMA.iter().find(|k| k.name == name).or_else(|| crate::kinds::row(name))
}

/// Every kind this binary knows, in `margin schema`'s order: margin's own, then the registered.
pub fn kind_names() -> Vec<&'static str> {
    all_kinds().map(|k| k.name).collect()
}

/// Every kind's schema row, margin's own first.
pub fn all_kinds() -> impl Iterator<Item = &'static Kind> {
    SCHEMA.iter().chain(crate::kinds::rows())
}

fn lev(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + (a[i - 1] != b[j - 1]) as usize);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// " (did you mean X?)" for the closest candidate within reach, else "".
pub fn did_you_mean<'a>(word: &str, cands: impl IntoIterator<Item = &'a str>) -> String {
    match cands.into_iter().map(|c| (lev(word, c), c)).min() {
        Some((d, c)) if d <= 2.max(word.len() / 3) || (word.len() >= 3 && (c.starts_with(word) || word.starts_with(c))) => {
            format!(" (did you mean {c}?)")
        }
        _ => String::new(),
    }
}

/// A field of kind `k`: one of its own, or one every kind takes (`COMMON_FIELDS`).
pub fn field_of(k: &Kind, field: &str) -> Option<&'static (&'static str, Ty, &'static str)> {
    k.fields.iter().chain(COMMON_FIELDS).find(|f| f.0 == field)
}

/// Check one field's value against the schema. `null` always passes: it deletes the field.
pub fn check_field(k: &Kind, field: &str, v: &Value) -> Result<(), String> {
    let Some((_, ty, _)) = field_of(k, field) else {
        let fields: Vec<&str> = k.fields.iter().chain(COMMON_FIELDS).map(|f| f.0).collect();
        return Err(format!(
            "unknown field {field:?} on {}{}; its fields: {}",
            k.name,
            if field == "text" && fields.contains(&"title") { " (did you mean title?)".into() } else { did_you_mean(field, fields.iter().copied()) },
            fields.join(" ")
        ));
    };
    if v.is_null() {
        return Ok(());
    }
    let ok = match ty {
        Ty::Text => v.is_string(),
        Ty::Num => v.is_number(),
        Ty::Bool => v.is_boolean(),
        Ty::List => v.as_array().map(|a| a.iter().all(|x| x.is_string())).unwrap_or(false),
        Ty::Nums => v.as_array().map(|a| a.iter().all(|x| x.is_number())).unwrap_or(false),
        Ty::Any => true,
        Ty::Enum(opts) => match v.as_str() {
            Some(s) if opts.contains(&s) => true,
            Some(s) => return Err(format!("{} {field} {s:?}: {}{}", k.name, ty.name(), did_you_mean(s, opts.iter().copied()))),
            None => false,
        },
    };
    if !ok {
        return Err(format!("{} {field} must be {}, got {v}", k.name, ty.name()));
    }
    // a time the pane could not read would never expire: refused, as a bad `--now` is
    match v.as_str() {
        Some(t) if field == "expires" && crate::util::parse_rfc3339(t).is_none() => {
            Err(format!("{} expires {t:?} isn't an RFC 3339 time (2026-12-01T10:30:00Z, or with an offset: +01:00)", k.name))
        }
        Some(t) if field == "as_of" && t != "now" && crate::util::parse_rfc3339(t).is_none() => {
            Err(format!("{} as_of {t:?} isn't an RFC 3339 time (2026-12-01T10:30:00Z) or now (the moment of this write)", k.name))
        }
        Some(t) if matches!(field, "stale_after" | "expires_after") && parse_length(t).is_none() => {
            Err(format!("{} {field} {t:?} isn't a length more than 0 (90s, 10m, 2h, 1d)", k.name))
        }
        _ => Ok(()),
    }
}

/// A CLI word as the field's value: text and enum fields keep the string as typed; other fields
/// parse as JSON (numbers, bools, lists), falling back to the string, which the check then names.
pub fn coerce(kind_name: &str, field: &str, raw: &str) -> Value {
    match kind(kind_name).and_then(|k| field_of(k, field)).map(|f| f.1) {
        Some(Ty::Text) | Some(Ty::Enum(_)) => Value::String(raw.into()),
        _ => serde_json::from_str(raw).unwrap_or_else(|_| match raw.split(',').map(str::trim).collect::<Vec<_>>() {
            // ids need no JSON around them: after=t1,t2 and rests_on=A1 are lists
            ids if matches!(field, "after" | "rests_on")
                && (field == "rests_on" || ids.len() > 1)
                && ids.iter().all(|i| crate::util::valid_id(i)) =>
            {
                serde_json::json!(ids)
            }
            _ => Value::String(raw.into()),
        }),
    }
}

/// A table column's kinds: how its cells are read and drawn.
pub const COL_KINDS: &[&str] = &["text", "num", "who", "id", "runs", "age", "state", "graph", "path", "diff", "pill", "bar"];
/// What a column's `total` can compute over its rows for the table's totals row.
pub const TOTAL_FNS: &[&str] = &["sum", "count", "avg", "min", "max"];
const ALIGNS: &[&str] = &["left", "right", "center"];

/// A run strip's values: a list of outcome names, null where nothing ran.
fn check_runs(v: &Value, what: &str) -> Result<(), String> {
    let a = v.as_array().ok_or_else(|| format!("{what} must be a list of {} or null, got {v}", vellum::widgets::OUTCOMES.join(" ")))?;
    for x in a {
        match x {
            Value::Null => {}
            Value::String(s) if vellum::widgets::OUTCOMES.contains(&s.as_str()) => {}
            Value::String(s) => {
                return Err(format!(
                    "{what}: {s:?} isn't a run outcome{}; use {} or null",
                    did_you_mean(s, vellum::widgets::OUTCOMES.iter().copied()),
                    vellum::widgets::OUTCOMES.join(" ")
                ))
            }
            other => return Err(format!("{what}: {other} isn't a run outcome; use {} or null", vellum::widgets::OUTCOMES.join(" "))),
        }
    }
    Ok(())
}

/// The palette names a board can color a pill or a bar with (theme.rs `color`).
const COLOR_NAMES: &str = "red orange yellow green aqua blue purple grey";

/// Is `v` a color a board can name: a palette name or `#rrggbb`?
fn is_color(v: &Value) -> bool {
    v.as_str().is_some_and(|c| crate::theme::color(&vellum::color::EVERFOREST, c).is_some())
}

/// A bar's value: a share as one number, or `[n, max]` with a max above zero.
fn is_bar_value(v: &Value) -> bool {
    v.is_number() || v.as_array().is_some_and(|a| a.len() == 2 && a.iter().all(|n| n.is_number()) && a[1].as_f64().is_some_and(|m| m > 0.0))
}

/// A table's columns as (key, kind), checked: a list of objects, each with a unique `key`, a
/// known `kind` and `align`, a positive `width`.
pub fn check_columns(table: &Block) -> Result<Vec<(String, String)>, String> {
    let id = &table.id;
    let Some(v) = table.f.get("columns").filter(|v| !v.is_null()) else { return Ok(Vec::new()) };
    let cols = v.as_array().ok_or_else(|| format!("{id}: table columns must be a list of {{key, title, kind}}, got {v}"))?;
    let mut out: Vec<(String, String)> = Vec::new();
    for c in cols {
        let o = c.as_object().ok_or_else(|| format!("{id}: a column must be an object with a key, got {c}"))?;
        let key = o.get("key").and_then(|k| k.as_str()).filter(|k| !k.is_empty()).ok_or_else(|| format!("{id}: a column needs a key, got {c}"))?;
        if out.iter().any(|(k, _)| k == key) {
            return Err(format!("{id}: two columns share the key {key:?}"));
        }
        for f in o.keys() {
            let known = ["key", "title", "kind", "align", "width", "optional", "summary", "wrap", "total", "colors", "color"];
            if !known.contains(&f.as_str()) {
                return Err(format!(
                    "{id}: column {key:?} has an unknown field {f:?}{}; its fields: {}",
                    did_you_mean(f, known.iter().copied()),
                    known.join(" ")
                ));
            }
        }
        let word = |f: &str, opts: &[&'static str], dflt: &str| -> Result<String, String> {
            match o.get(f) {
                None | Some(Value::Null) => Ok(dflt.to_string()),
                Some(Value::String(s)) if opts.contains(&s.as_str()) => Ok(s.clone()),
                Some(Value::String(s)) => {
                    Err(format!("{id}: column {key:?} {f} {s:?}: one of {}{}", opts.join(" "), did_you_mean(s, opts.iter().copied())))
                }
                Some(other) => Err(format!("{id}: column {key:?} {f} must be one of {}, got {other}", opts.join(" "))),
            }
        };
        let kind = word("kind", COL_KINDS, "text")?;
        word("align", ALIGNS, "left")?;
        if let Some(t) = o.get("title").filter(|t| !t.is_null() && !t.is_string()) {
            return Err(format!("{id}: column {key:?} title must be text, got {t}"));
        }
        if let Some(w) = o.get("width").filter(|w| !w.is_null()) {
            if w.as_u64().filter(|n| (1..=500).contains(n)).is_none() {
                return Err(format!("{id}: column {key:?} width must be a number of cells, got {w}"));
            }
        }
        if let Some(x) = o.get("optional").filter(|x| !x.is_null() && !x.is_boolean()) {
            return Err(format!("{id}: column {key:?} optional must be true or false, got {x}"));
        }
        match o.get("wrap") {
            None | Some(Value::Null) | Some(Value::Bool(_)) => {}
            Some(n) if n.as_u64().is_some_and(|n| (1..=40).contains(&n)) => {}
            Some(x) => return Err(format!("{id}: column {key:?} wrap must be true, false or a number of lines from 1 to 40, got {x}")),
        }
        match o.get("total") {
            None | Some(Value::Null) => {}
            Some(Value::String(f)) if !TOTAL_FNS.contains(&f.as_str()) => return Err(format!("{id}: column {key:?} total {f:?}: one of {}{}", TOTAL_FNS.join(" "), did_you_mean(f, TOTAL_FNS.iter().copied()))),
            Some(Value::String(_)) if kind == "graph" => return Err(format!("{id}: column {key:?} total: a graph column has no cells to total")),
            Some(Value::String(f)) if f != "count" && !(matches!(kind.as_str(), "text" | "num") || (kind == "diff" && f == "sum")) => {
                return Err(format!("{id}: column {key:?} total {f:?}: only a text or num column has numbers to {f} (a diff column: sum); this one is {kind}. count works on any column, and the table's totals field takes a cell you computed yourself"))
            }
            Some(Value::String(_)) => {}
            Some(x) => return Err(format!("{id}: column {key:?} total must be one of {}, got {x}", TOTAL_FNS.join(" "))),
        }
        match o.get("colors") {
            None | Some(Value::Null) => {}
            Some(Value::Object(m)) if kind == "pill" => {
                for (word, c) in m {
                    if !is_color(c) {
                        return Err(format!("{id}: column {key:?} colors: {word:?} is {c}, which is no color; use {COLOR_NAMES} or #rrggbb"));
                    }
                }
            }
            Some(Value::Object(_)) => return Err(format!("{id}: column {key:?} colors: only a pill column colors its words (this one is {kind}); one cell of a text column can be {{\"pill\": word, \"color\": name}}")),
            Some(x) => return Err(format!("{id}: column {key:?} colors must be an object of word: color, such as {{\"merged\": \"purple\"}}, got {x}")),
        }
        match o.get("color") {
            None | Some(Value::Null) => {}
            Some(c) if !is_color(c) => return Err(format!("{id}: column {key:?} color {c} is no color; use {COLOR_NAMES} or #rrggbb")),
            Some(_) if kind != "bar" => return Err(format!("{id}: column {key:?} color: only a bar column has one color (this one is {kind}); a pill column takes colors, an object of word: color")),
            Some(_) => {}
        }
        match o.get("summary") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => {}
            Some(Value::Bool(true)) if kind == "runs" => {}
            Some(Value::Bool(true)) => {
                return Err(format!("{id}: column {key:?} summary: only a runs column has a failure count (this one is {kind})"))
            }
            Some(x) => return Err(format!("{id}: column {key:?} summary must be true or false, got {x}")),
        }
        out.push((key.to_string(), kind));
    }
    Ok(out)
}

/// A table's `totals`: an object of cells for its totals row, each under a column's key and
/// shaped as a row's cell in that column is (text or a number; a diff column also takes
/// `[added, removed]`).
fn check_totals(table: &Block, cols: &[(String, String)]) -> Result<(), String> {
    let id = &table.id;
    let Some(v) = table.f.get("totals").filter(|v| !v.is_null()) else { return Ok(()) };
    let cells = v.as_object().ok_or_else(|| {
        format!("{id}: totals must be an object of cells keyed by column key, such as {{\"title\": \"Total\", \"lines\": 1204}}, got {v}")
    })?;
    for (k, cell) in cells {
        let Some((_, kind)) = cols.iter().find(|(key, _)| key == k) else {
            let keys: Vec<&str> = cols.iter().map(|(k, _)| k.as_str()).collect();
            return Err(format!(
                "{id}: totals cell {k:?} names no column{}; the table's columns: {}",
                did_you_mean(k, keys.iter().copied()),
                keys.join(" ")
            ));
        };
        let pair = kind == "diff" && cell.as_array().is_some_and(|a| a.len() == 2 && a.iter().all(|n| n.is_u64()));
        if !(cell.is_string() || cell.is_number() || cell.is_null() || pair) {
            return Err(format!(
                "{id}: totals cell {k:?} must be text or a number{}, got {cell}",
                if kind == "diff" { ", or [added, removed]" } else { "" }
            ));
        }
    }
    Ok(())
}

/// A table's `sort`: the key of one of its columns, then nothing, `asc` or `desc`. A graph
/// column cannot be sorted by, and a table that has one cannot be sorted at all: its lanes join
/// neighbouring rows.
fn check_sort(table: &Block, cols: &[(String, String)]) -> Result<(), String> {
    let id = &table.id;
    let text = match table.f.get("sort") {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::String(s)) if s.trim().is_empty() => return Ok(()),
        Some(Value::String(s)) => s.trim(),
        Some(v) => return Err(format!("{id}: sort must be a column's key, optionally followed by desc, got {v}")),
    };
    let key = text.strip_suffix(" desc").or_else(|| text.strip_suffix(" asc")).unwrap_or(text).trim_end();
    let keys: Vec<&str> = cols.iter().map(|(k, _)| k.as_str()).collect();
    if !keys.contains(&key) {
        return Err(format!(
            "{id}: sort {text:?} names no column{}; write a column's key, optionally followed by desc. The table's columns: {}",
            did_you_mean(key, keys.iter().copied()),
            keys.join(" ")
        ));
    }
    if cols.iter().any(|(_, kind)| kind == "graph") {
        return Err(format!("{id}: a table with a graph column keeps its rows in the order written (its lanes join neighbouring rows); drop sort"));
    }
    Ok(())
}

/// The rows a row names with `after` (a todo, a table row): one id as text, or a list of ids.
pub fn row_links(row: &Block) -> Vec<String> {
    match row.f.get("after") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        _ => Vec::new(),
    }
}

/// A row's `after` is a row id or a list of them (which rows exist is not checked: rows come and
/// go as a handler rewrites them).
fn check_links(row: &Block) -> Result<(), String> {
    match row.f.get("after") {
        None | Some(Value::Null) | Some(Value::String(_)) => Ok(()),
        Some(Value::Array(a)) if a.iter().all(|x| x.is_string()) => Ok(()),
        Some(v) => Err(format!("{}: after must be a row id or a list of row ids, got {v}", row.id)),
    }
}

/// A row's cells against its table's columns: every key names a column, and a runs cell holds
/// run outcomes.
fn check_cells(row: &Block, cols: &[(String, String)]) -> Result<(), String> {
    let Some(v) = row.f.get("cells").filter(|v| !v.is_null()) else { return Ok(()) };
    let cells = v.as_object().ok_or_else(|| format!("{}: tr cells must be an object keyed by column key, got {v}", row.id))?;
    for (k, cell) in cells {
        let Some((_, kind)) = cols.iter().find(|(key, _)| key == k) else {
            let keys: Vec<&str> = cols.iter().map(|(k, _)| k.as_str()).collect();
            return Err(format!(
                "{}: cell {k:?} names no column{}; the table's columns: {}",
                row.id,
                did_you_mean(k, keys.iter().copied()),
                keys.join(" ")
            ));
        };
        if kind == "runs" && !cell.is_null() {
            check_runs(cell, &format!("{}: cell {k:?}", row.id))?;
        } else if kind == "diff" && cell.is_array() {
            let counts = cell.as_array().filter(|a| a.len() == 2 && a.iter().all(|n| n.is_u64()));
            counts.ok_or_else(|| {
                format!("{}: cell {k:?} must be [added, removed], two whole numbers, or text such as \"+128 -41\", got {cell}", row.id)
            })?;
        } else if let Some(o) = cell.as_object() {
            let id = &row.id;
            if !matches!(kind.as_str(), "text" | "pill" | "bar") {
                return Err(format!(
                    "{id}: cell {k:?} is an object, and only a text, pill or bar column draws one as a pill or a bar (this column is {kind})"
                ));
            }
            if let Some(f) = o.keys().find(|f| !["pill", "bar", "color"].contains(&f.as_str())) {
                return Err(format!("{id}: cell {k:?} has an unknown field {f:?}{}; a cell object is {{\"pill\": word, \"color\"?: name}} or {{\"bar\": share, \"color\"?: name}}", did_you_mean(f, ["pill", "bar", "color"])));
            }
            match (o.get("pill"), o.get("bar")) {
                (Some(p), None) if p.is_string() || p.is_number() => {}
                (Some(p), None) => return Err(format!("{id}: cell {k:?} pill must be a word, got {p}")),
                (None, Some(b)) if is_bar_value(b) => {}
                (None, Some(b)) => return Err(format!("{id}: cell {k:?} bar must be a share from 0 to 1 or [n, max], got {b}")),
                _ => return Err(format!("{id}: cell {k:?} must name one of pill or bar, got {cell}")),
            }
            if let Some(c) = o.get("color").filter(|c| !c.is_null() && !is_color(c)) {
                return Err(format!("{id}: cell {k:?} color {c} is no color; use {COLOR_NAMES} or #rrggbb"));
            }
        } else if kind == "bar" && !cell.is_null() {
            if !is_bar_value(cell) {
                return Err(format!("{}: cell {k:?} must be a share from 0 to 1 or [n, max] with a max above zero, got {cell}", row.id));
            }
        } else if cell.is_array() && kind != "runs" {
            return Err(format!("{}: cell {k:?} must be text or a number, got {cell}", row.id));
        }
    }
    Ok(())
}

/// One declared action: the key that fires it, the event name's second half, the hint's words.
#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub key: char,
    pub name: String,
    pub label: String,
}

/// An `actions` value, checked: a list of `{key, name, label?}` where each key is one character
/// outside the few the pane keeps for good (`reserved`: app.rs `reserved_keys`; any other key
/// the pane binds is the action's on its block), no key or name is used twice in the list, and `name` is an id. `what`
/// names the block in the error.
pub fn parse_actions(v: &Value, what: &str, reserved: &[char]) -> Result<Vec<Action>, String> {
    if v.is_null() {
        return Ok(Vec::new());
    }
    let list = v.as_array().ok_or_else(|| format!("{what}: actions must be a list of {{key, name, label}}, got {v}"))?;
    let mut out: Vec<Action> = Vec::new();
    for a in list {
        let o = a.as_object().ok_or_else(|| format!("{what}: an action must be an object {{key, name, label}}, got {a}"))?;
        if let Some(f) = o.keys().find(|f| !["key", "name", "label"].contains(&f.as_str())) {
            return Err(format!(
                "{what}: an action has an unknown field {f:?}{}; its fields: key name label",
                did_you_mean(f, ["key", "name", "label"])
            ));
        }
        let name = o
            .get("name")
            .and_then(|n| n.as_str())
            .filter(|n| valid_id(n))
            .ok_or_else(|| format!("{what}: an action needs a name (letters, digits, - and _), got {a}"))?;
        let key = o.get("key").and_then(|k| k.as_str()).unwrap_or("");
        let mut cs = key.chars();
        let k = match (cs.next(), cs.next()) {
            (Some(c), None) if !c.is_whitespace() && !c.is_control() => c,
            _ => return Err(format!("{what}: action {name:?} needs a key of one character, got {key:?}")),
        };
        if reserved.contains(&k) {
            return Err(format!(
                "{what}: action {name:?} can't use the key {k:?}: the pane keeps {}; any other key is free",
                crate::app::RESERVED_TEXT
            ));
        }
        if let Some(d) = out.iter().find(|x| x.key == k) {
            return Err(format!("{what}: actions {:?} and {name:?} share the key {k:?}", d.name));
        }
        if out.iter().any(|x| x.name == name) {
            return Err(format!("{what}: two actions are named {name:?}"));
        }
        if name == "open" {
            return Err(format!("{what}: open is the action every block with a target has already (enter); name this one something else"));
        }
        let label = match o.get("label") {
            None | Some(Value::Null) => name.to_string(),
            Some(Value::String(l)) if !l.trim().is_empty() => l.clone(),
            Some(l) => return Err(format!("{what}: action {name:?} label must be text, got {l}")),
        };
        out.push(Action { key: k, name: name.to_string(), label });
    }
    Ok(out)
}

/// A board's action lists read together, which `parse_actions` (one list at a time) cannot do.
/// What the pane offers on a block is `Doc::actions_for`: the block's own actions, its table's
/// when it is a row (its timeline's for a span), then the board's, the nearer one winning its
/// key and its name. Two things in that are legal and probably not meant, and each is one line
/// here, without the board's name (the caller says whose it is):
///
/// - a key a block's own list gives one name while a list behind it gives it another: the
///   block's own wins there, and the other action has no key on that block;
/// - one name under different keys in different lists: the same event from two keys, and where
///   both lists reach one block only the nearer key works.
///
/// It warns and never refuses: every such board was accepted before this pass existed, and
/// `Store::put_locked` saves first and asks this afterwards. A list that does not parse (a file
/// edited by hand) has nothing to compare and says nothing.
pub fn action_warnings(d: &Doc) -> Vec<String> {
    let parse = |v: Option<&Value>| v.and_then(|v| parse_actions(v, "", &[]).ok()).unwrap_or_default();
    let listed = |ids: &[&str]| match ids {
        [a] => a.to_string(),
        [a, b] => format!("{a} and {b}"),
        [a, b, c] => format!("{a}, {b} and {c}"),
        _ => format!("{}, {}, {} and {} more", ids[0], ids[1], ids[2], ids.len() - 3),
    };
    let board = parse(Some(&d.actions));
    // (key, the name that wins, the name that loses, whose that one is) -> the blocks it is on
    let mut shadowed: Vec<((char, String, String, String), Vec<&str>)> = Vec::new();
    // name -> each key it has, and where
    let mut names: Vec<(String, Vec<(char, Vec<&str>)>)> = Vec::new();
    let mut named = |a: &Action, at| {
        let i = names.iter().position(|(n, _)| *n == a.name).unwrap_or_else(|| {
            names.push((a.name.clone(), Vec::new()));
            names.len() - 1
        });
        match names[i].1.iter_mut().find(|(k, _)| *k == a.key) {
            Some((_, at_all)) => at_all.push(at),
            None => names[i].1.push((a.key, vec![at])),
        }
    };
    board.iter().for_each(|a| named(a, "the board"));
    walk(&d.blocks, &mut |b, parent, _| {
        let own = parse(b.f.get("actions"));
        // what `actions_for` reads after the block's own, in its order
        let mut behind: Vec<(Action, String)> = Vec::new();
        if let Some(t) = parent.filter(|_| b.kind == "tr" || b.kind == "span") {
            behind.extend(parse(t.f.get("actions")).into_iter().map(|a| (a, format!("the {} {:?}'s", t.kind, t.id))));
        }
        behind.extend(board.iter().map(|a| (a.clone(), "the board's".to_string())));
        for a in &own {
            named(a, b.id.as_str());
            for (far, whose) in behind.iter().filter(|(far, _)| far.key == a.key && far.name != a.name) {
                let k = (a.key, a.name.clone(), far.name.clone(), whose.clone());
                match shadowed.iter_mut().find(|(x, _)| *x == k) {
                    Some((_, ids)) => ids.push(b.id.as_str()),
                    None => shadowed.push((k, vec![b.id.as_str()])),
                }
            }
        }
    });
    let mut out: Vec<String> = shadowed
        .iter()
        .map(|((key, near, far, whose), ids)| {
            format!(
                "the key {key:?} runs {near:?} on {} (the block's own action), so {whose} {far:?} on the same key cannot be run there",
                listed(ids)
            )
        })
        .collect();
    for (name, keys) in names.iter().filter(|(_, keys)| keys.len() > 1) {
        let each: Vec<String> = keys.iter().map(|(k, at)| format!("{k:?} on {}", listed(at))).collect();
        out.push(format!("the action {name:?} has different keys: {}; each appends the same event {}.{name}, and where two of these lists apply to one block only the nearer one's key works", each.join(", "), d.id));
    }
    out
}

/// References on a board that point at nothing: a step `after` a row that is not beside it, a
/// step resting on (`rests_on`) an id that is no assumption or question, a bar `of` no section.
/// Each draws as if the field were not there, so the write that made it says so, one line each.
/// `was`: the board before that write; an id that was there then was taken off on purpose (a
/// finished step tidied away) and is not a mistake. A table's rows come and go with whatever
/// writes them, so their `after` is not looked at.
pub fn link_warnings(d: &Doc, was: Option<&Doc>) -> Vec<String> {
    let mut out = Vec::new();
    let gone = |id: &str| was.is_some_and(|w| w.find(id).is_some()) && d.find(id).is_none();
    let mut say = |b: &Block, field: &str, id: &str, want: &str, ids: Vec<&str>| {
        if gone(id) {
            return;
        }
        let why = match d.find(id) {
            Some(x) => format!("is a {}, not {want}", x.kind),
            None if id.contains(',') => format!("is one id; for several, write {field}=a,b or a list"),
            None => format!("is not on the board{}", did_you_mean(id, ids)),
        };
        out.push(format!("{} {field} {id:?} does nothing: {id:?} {why}", b.id));
    };
    walk(&d.blocks, &mut |b, parent, _| {
        if b.kind == "todo" {
            let beside: Vec<&str> =
                parent.map(|p| &p.children).unwrap_or(&d.blocks).iter().filter(|x| x.kind == "todo" && x.id != b.id).map(|x| x.id.as_str()).collect();
            for id in row_links(b).iter().filter(|id| !beside.contains(&id.as_str())) {
                say(b, "after", id, "a step in the same section", beside.clone());
            }
        }
        for id in b.strs("rests_on") {
            if !d.find(&id).is_some_and(|x| RESTS_ON.contains(&x.kind.as_str())) {
                say(b, "rests_on", &id, "an assumption or a question", ids_of(d, RESTS_ON));
            }
        }
        if let Some(id) = b.opt("of").filter(|id| b.kind == "progress" && !d.find(id).is_some_and(|x| x.kind == "section")) {
            say(b, "of", id, "a section", ids_of(d, &["section"]));
        }
    });
    out
}

/// What a step or a rule can rest on.
const RESTS_ON: &[&str] = &["claim", "question"];

fn ids_of<'a>(d: &'a Doc, kinds: &[&str]) -> Vec<&'a str> {
    fn go<'a>(bs: &'a [Block], kinds: &[&str], out: &mut Vec<&'a str>) {
        for b in bs {
            if kinds.contains(&b.kind.as_str()) {
                out.push(&b.id);
            }
            go(&b.children, kinds, out);
        }
    }
    let mut out = Vec::new();
    go(&d.blocks, kinds, &mut out);
    out
}

/// Check a block and its descendants against the schema, as a top-level block.
pub fn check_block(b: &Block) -> Result<(), String> {
    check_under(b, None)
}

/// Check a block and its descendants against the schema, as a child of `parent` (None = top
/// level). The parent matters to a table: a `tr` lives only in one, and its cells are checked
/// against that table's columns.
pub fn check_under(b: &Block, parent: Option<&Block>) -> Result<(), String> {
    check_in(b, parent, &[])
}

/// `check_under` for a write to a board stored as `stored`: a block of a kind this binary does
/// not know passes when `stored` holds it exactly so (same id, kind, fields and children),
/// because it is carried, not changed. The write paths that have the stored board check through
/// this (`Doc::apply`, with the board as it was before the op; `Store::put_locked`).
pub fn check_kept(b: &Block, parent: Option<&Block>, stored: &Doc) -> Result<(), String> {
    check_in(b, parent, &[stored])
}

/// `check_kept` against several stored boards: an unknown block is carried when any of them
/// holds it exactly so. An owner's `--replace` needs two: the board its ops are applied to,
/// which lacks the owner's rows, and the board with the owner's file as stored.
pub fn check_kept_in(b: &Block, parent: Option<&Block>, stored: &[&Doc]) -> Result<(), String> {
    check_in(b, parent, stored)
}

/// What a change to a stored block of a kind this binary does not know is refused with.
pub fn unknown_change(b: &Block) -> String {
    format!(
        "{}: this margin does not know the kind {:?}, so it cannot check a change to it; use the binary that registered it (the block is kept as it is)",
        b.id, b.kind
    )
}

/// What a new block of a kind this binary does not know is refused with: a typo's nearest kind,
/// else where such a kind comes from, then every kind it knows.
fn unknown_type(b: &Block) -> String {
    let names = kind_names();
    let near = did_you_mean(&b.kind, names.iter().copied());
    let whence = if near.is_empty() { "; a kind another margin binary registers is written with that binary" } else { "" };
    format!("unknown component type {:?}{near} (known: {}){whence}", b.kind, names.join(", "))
}

/// A block of a kind this binary does not know: carried when `stored` holds it as it is, else
/// refused (as a change when `stored` has a block of that kind under its id, else as a new
/// block, which a typo is). Its place is still checked (a table and a graph hold their own rows
/// only); its fields and children are not read, since nothing here knows what they mean.
fn check_unknown(b: &Block, parent: Option<&Block>, stored: &[&Doc]) -> Result<(), String> {
    let held: Vec<&Block> = stored.iter().filter_map(|d| d.find(&b.id)).collect();
    if !held.contains(&b) {
        return Err(if held.iter().any(|s| s.kind == b.kind) { unknown_change(b) } else { unknown_type(b) });
    }
    match parent.map(|p| p.kind.as_str()) {
        Some("table") => Err(format!("{}: a table holds only tr rows, not a {}", b.id, b.kind)),
        Some("graph" | "node") => Err(format!("{}: a graph holds only node blocks, not a {}", b.id, b.kind)),
        _ => Ok(()),
    }
}

fn check_in(b: &Block, parent: Option<&Block>, stored: &[&Doc]) -> Result<(), String> {
    let Some(k) = kind(&b.kind) else { return check_unknown(b, parent, stored) };
    for (f, v) in &b.f {
        check_field(k, f, v).map_err(|e| format!("{}: {e}", b.id))?;
    }
    if !k.children && !b.children.is_empty() {
        return Err(format!("{}: a {} holds no children", b.id, k.name));
    }
    if let Some(v) = b.f.get("actions") {
        parse_actions(v, &b.id, &crate::app::reserved_keys())?;
    }
    // a builder's kind: its own checks, past the field types
    crate::kinds::check(b)?;
    if b.kind == "question" {
        crate::entry::check(b)?;
        let opts = b.strs("options");
        for field in ["default", "suggest"] {
            if let Some(d) = b.opt(field) {
                if !opts.is_empty() && !opts.iter().any(|o| o == d) {
                    return Err(format!("{}: {field} {d:?} isn't one of the options", b.id));
                }
            }
        }
    }
    if matches!(b.kind.as_str(), "todo" | "tr") {
        check_links(b)?;
    }
    let in_table = parent.map(|p| p.kind == "table").unwrap_or(false);
    match (b.kind.as_str(), in_table) {
        ("tr", false) => return Err(format!("{}: a tr belongs inside a table (add it with the table as its parent)", b.id)),
        ("tr", true) => check_cells(b, &check_columns(parent.unwrap())?)?,
        (other, true) => return Err(format!("{}: a table holds only tr rows, not a {other}", b.id)),
        _ => {}
    }
    // a node lives only in a graph or a node, and those hold only nodes, as a tr and its table
    let in_graph = parent.map(|p| matches!(p.kind.as_str(), "graph" | "node")).unwrap_or(false);
    match (b.kind.as_str(), in_graph) {
        ("node", false) => return Err(format!("{}: a node belongs inside a graph or another node (add it with one as its parent)", b.id)),
        ("node", true) => {}
        (other, true) => return Err(format!("{}: a graph holds only node blocks, not a {other}", b.id)),
        _ => {}
    }
    // a stop lives in a trail or on the stop it branches off, and a trail holds only stops. What
    // draws side by side or behind a tab has no one rail to stand beside
    match (b.kind.as_str(), parent.map(|p| p.kind.as_str())) {
        ("stop", Some("stops" | "stop")) => {}
        ("stop", _) => return Err(format!("{}: a stop belongs inside a stops block or another stop", b.id)),
        (other, Some("stops")) => return Err(format!("{}: a stops block holds only stop blocks, not a {other}", b.id)),
        (other @ ("stops" | "tabs" | "columns" | "question"), Some("stop")) => return Err(format!("{}: a stop cannot hold a {other}", b.id)),
        _ => {}
    }
    if b.kind == "table" {
        // the columns are parsed once here; each row is checked against them below
        let cols = check_columns(b)?;
        for c in &b.children {
            if c.kind == "tr" {
                check_cells(c, &cols)?;
            }
        }
        check_sort(b, &cols)?;
        check_totals(b, &cols)?;
    }
    if b.kind == "runs" {
        if let Some(v) = b.f.get("values").filter(|v| !v.is_null()) {
            check_runs(v, &format!("{}: runs values", b.id))?;
        }
    }
    if b.kind == "columns" {
        check_columns_block(b)?;
    }
    crate::timeline::check(b, parent)?;
    crate::meter::check(b)?;
    check_binding(b)?;
    b.children.iter().try_for_each(|c| check_in(c, Some(b), stored))
}

/// The kinds a `columns` block refuses anywhere inside it: each keeps a held header, a typed
/// entry sized to the pane, or a side-by-side form of its own, none of which fits a column.
pub const NOT_IN_COLUMNS: &[&str] = &["table", "tabs", "timeline", "diff", "question", "graph", "columns", "stops"];

/// The smallest and largest `min` a `columns` block takes, and the one it has unwritten.
pub const COLUMNS_MIN: (f64, f64, u16) = (8.0, 200.0, 36);

/// The most a column's weight may be: past 9 to 1 the narrow column is a sliver that stacks at
/// any width a pane has.
pub const COLUMNS_WEIGHT_MAX: u64 = 9;

/// A `columns` block's `weights` as the scene splits by: the two numbers as written, or `(1, 1)`
/// when there are none or they are not two whole numbers in range (a board edited by hand past
/// the check draws as equal columns).
pub fn columns_weights(b: &Block) -> (u16, u16) {
    b.f.get("weights").and_then(weights_of).unwrap_or((1, 1))
}

fn weights_of(v: &Value) -> Option<(u16, u16)> {
    let a = v.as_array().filter(|a| a.len() == 2)?;
    let w = |x: &Value| x.as_f64().filter(|n| n.fract() == 0.0 && (1.0..=COLUMNS_WEIGHT_MAX as f64).contains(n)).map(|n| n as u16);
    Some((w(&a[0])?, w(&a[1])?))
}

/// A `columns` block: its `min` in range, and no kind of `NOT_IN_COLUMNS` among its
/// descendants. Called by `check_under` on the block, and for the whole board after every op
/// (`Doc::check_columns`), since an op that adds under a section inside the block shows
/// `check_under` that section only.
fn check_columns_block(b: &Block) -> Result<(), String> {
    if let Some(v) = b.f.get("min").filter(|v| !v.is_null()) {
        let (lo, hi, _) = COLUMNS_MIN;
        let ok = v.as_f64().is_some_and(|n| n.fract() == 0.0 && (lo..=hi).contains(&n));
        if !ok {
            return Err(format!("{}: columns min {v}: a whole number of cells from {lo} to {hi}", b.id));
        }
    }
    if let Some(v) = b.f.get("weights").filter(|v| !v.is_null()) {
        if weights_of(v).is_none() {
            return Err(format!(
                "{}: columns weights {v}: a list of two whole numbers from 1 to {COLUMNS_WEIGHT_MAX}, left then right, such as [2, 1]",
                b.id
            ));
        }
    }
    let mut err = None;
    walk(&b.children, &mut |c, _, _| {
        if err.is_none() && NOT_IN_COLUMNS.contains(&c.kind.as_str()) {
            err = Some(format!(
                "{}: a {} can't be inside columns {:?}: it keeps a header, an entry or a side-by-side form of its own; put it before or after the columns block",
                c.id, c.kind, b.id
            ));
        }
    });
    err.map_or(Ok(()), Err)
}

/// A list of blocks as a reader sees it: each `columns` block replaced by its cells and each
/// `stops` block by its stops, in their place (rule 2: the block has no row of its own). What a section counts and what follows its
/// header read through this.
pub fn cells_of(bs: &[Block]) -> Vec<&Block> {
    let mut out = Vec::new();
    for b in bs {
        if matches!(b.kind.as_str(), "columns" | "stops") {
            out.extend(cells_of(&b.children));
        } else {
            out.push(b);
        }
    }
    out
}

/// A component's binding to a dataset (data.rs): the name is a dataset's name, and the fields
/// that only mean something with a binding are refused without one.
fn check_binding(b: &Block) -> Result<(), String> {
    let id = &b.id;
    let field = match b.kind.as_str() {
        "plot" | "runs" | "meter" => "data",
        "table" => "rows",
        _ => return Ok(()),
    };
    let bound = b.opt(field);
    if let Some(name) = bound {
        if !valid_id(name) {
            return Err(format!("{id}: {field} {name:?} isn't a dataset name (letters, digits, - and _)"));
        }
    }
    let texts =
        |v: &Value| v.as_array().map(|a| !a.is_empty() && a.iter().all(|x| x.as_str().map(|s| !s.is_empty()).unwrap_or(false))).unwrap_or(false);
    let needs = |f: &str| -> Result<(), String> {
        match (b.f.get(f).filter(|v| !v.is_null()), bound) {
            (Some(_), None) => Err(format!("{id}: {f} names a field of a dataset's records: it needs {field:?} (a dataset's name) beside it")),
            _ => Ok(()),
        }
    };
    if let Some(n) = b.f.get("last").filter(|v| !v.is_null()) {
        needs("last")?;
        if n.as_u64().filter(|n| *n >= 1).is_none() {
            return Err(format!("{id}: last must be a number of records, 1 or more, got {n}"));
        }
    }
    match b.kind.as_str() {
        "plot" => {
            match b.f.get("x").filter(|v| !v.is_null()) {
                None => {}
                Some(Value::String(s)) if bound.is_some() && !s.is_empty() => {}
                Some(Value::String(_)) => {
                    return Err(format!(
                        "{id}: x as one text is a field of a dataset's records and needs \"data\"; without one, x is a list of two labels"
                    ))
                }
                Some(v) if v.as_array().map(|a| a.iter().all(|x| x.is_string())).unwrap_or(false) => {}
                Some(v) => return Err(format!("{id}: plot x must be a list of two labels, or (with data) a record field, got {v}")),
            }
            if let Some(y) = b.f.get("y").filter(|v| !v.is_null()) {
                needs("y")?;
                if !(y.as_str().map(|s| !s.is_empty()).unwrap_or(false) || texts(y)) {
                    return Err(format!("{id}: plot y must be a record field or a list of them, got {y}"));
                }
            }
        }
        "runs" => needs("y")?,
        "meter" => {
            needs("y")?;
            needs("x")?;
        }
        _ => {
            needs("key")?;
            if bound.is_some() && !b.children.is_empty() {
                return Err(format!("{id}: a table whose rows come from a dataset holds no rows of its own (drop \"rows\", or the tr children)"));
            }
        }
    }
    Ok(())
}

fn pick(only: Option<&str>) -> Result<Vec<&'static Kind>, String> {
    match only {
        Some(n) => Ok(vec![kind(n).ok_or_else(|| format!("unknown type {n:?}{}", did_you_mean(n, kind_names())))?]),
        None => Ok(all_kinds().collect()),
    }
}

/// `document` is not a component type: `margin schema document` prints the envelope's fields.
const DOCUMENT: &str = "document";
const DOCUMENT_ABOUT: &str =
    "the board itself: the envelope of a whole-document `margin apply <board>`; a write without purpose or hints keeps the ones it has";

fn field_json(fields: &[(&str, Ty, &str)]) -> Map<String, Value> {
    fields
        .iter()
        .map(|(f, t, note)| {
            let mut o = serde_json::json!({"type": t.tag()});
            if let Ty::Enum(v) = t {
                o["values"] = serde_json::json!(v);
            }
            if !note.is_empty() {
                o["note"] = serde_json::json!(note);
            }
            (f.to_string(), o)
        })
        .collect()
}

fn field_text(fields: &[(&str, Ty, &str)]) -> String {
    fields
        .iter()
        .map(|(f, t, note)| format!("  {f:<11} {}{}\n", t.name(), if note.is_empty() { String::new() } else { format!("  ({note})") }))
        .collect()
}

/// `margin schema [type]`, for reading: the document's own fields first, then each component
/// type. Every field has a few words on what it is.
pub fn schema_text(only: Option<&str>) -> Result<String, String> {
    let mut out = String::new();
    if only.is_none() || only == Some(DOCUMENT) {
        out += &format!("{DOCUMENT}: {DOCUMENT_ABOUT}\n{}", field_text(DOC_FIELDS));
        if only.is_some() {
            return Ok(out);
        }
        out += "every component below also takes: type, id (letters, digits, - and _; unique in the board), and children where it holds them\n";
        out += &field_text(COMMON_FIELDS);
    }
    for k in pick(only)? {
        let action = if k.action.is_empty() { String::new() } else { format!("; sulin: {}", k.action) };
        // a builder's kind says so: a stock margin reading the same board does not know it
        let own = if crate::kinds::row(k.name).is_some() { "; this binary's own kind" } else { "" };
        out += &format!("{}: {}{}{own}{action}\n{}", k.name, k.about, if k.children { "; holds children" } else { "" }, field_text(k.fields));
        // one kind asked for alone: the fields every kind takes are its too
        if only.is_some() {
            out += &field_text(COMMON_FIELDS);
        }
    }
    Ok(out)
}

/// `margin schema [type] --json`.
pub fn schema_json(only: Option<&str>) -> Result<Value, String> {
    let document = serde_json::json!({"about": DOCUMENT_ABOUT, "fields": field_json(DOC_FIELDS)});
    if only == Some(DOCUMENT) {
        return Ok(serde_json::json!({"v": 1, "document": document, "types": {}}));
    }
    let mut m = Map::new();
    for k in pick(only)? {
        let mut t = serde_json::json!({"about": k.about, "children": k.children, "action": k.action, "fields": field_json(k.fields)});
        // a builder's kind (kinds.rs): a stock margin does not know it
        if crate::kinds::row(k.name).is_some() {
            t["custom"] = serde_json::json!(true);
        }
        m.insert(k.name.into(), t);
    }
    let mut out = serde_json::json!({"v": 1, "types": m, "common": field_json(COMMON_FIELDS)});
    if only.is_none() {
        out["document"] = document;
    }
    Ok(out)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Doc {
    /// format version; a doc written before versions reads as 1
    #[serde(default = "crate::util::v1")]
    pub v: u64,
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub blocks: Vec<Block>,
    #[serde(default)]
    pub updated: String,
    /// Claude Code session ids that wrote this artifact.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<String>,
    /// Who wrote this revision: `claude`, the person, or `handler:<name>` / `owner:<name>`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
    /// Reminders the author keeps at the bottom of the pane while this artifact is on screen
    /// (`margin hints`): "r  re-request review", "merge queue freezes Fri 3pm".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hints: Vec<String>,
    /// What this pane is for, in one line (`margin purpose`): the first line of the pinned head.
    /// It stands where a Goal section used to, so the top of the pane goes to what changes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub purpose: String,
    /// Actions of the whole board (`{key, name, label?}`): offered on every block that has no
    /// action of its own under that key, and with nothing focused.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub actions: Value,
    /// The owners and handlers whose blocks are part of this board, by who they write as
    /// (`owner:<name>`, `handler:<name>`): each one's own revision and when its blocks last
    /// changed. Filled when the board is read (store.rs `compose`), never stored in doc.json:
    /// `rev` above is the layout's and does not move when an owner writes; these do.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub owned: std::collections::BTreeMap<String, OwnedRev>,
}

/// One owner's or handler's part of a board, as a reader sees it (`show --json`, `doc.owned`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct OwnedRev {
    /// Goes up by one each time the owner's blocks change.
    pub rev: u64,
    /// When they last changed (RFC 3339); empty before the first change.
    #[serde(default)]
    pub updated: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Op {
    /// Insert `block` into `parent` (None = top level), before/after a sibling, else at the end.
    Add {
        #[serde(default)]
        parent: Option<String>,
        block: Block,
        #[serde(default)]
        before: Option<String>,
        #[serde(default)]
        after: Option<String>,
    },
    /// Set one field. `value: null` removes it.
    Set {
        id: String,
        field: String,
        value: Value,
    },
    Rm {
        id: String,
    },
    /// Move a block before/after a sibling, or to the end of `parent`.
    Move {
        id: String,
        #[serde(default)]
        before: Option<String>,
        #[serde(default)]
        after: Option<String>,
        #[serde(default)]
        parent: Option<String>,
    },
    Title {
        value: String,
    },
    /// Replace the component with `block.id` in place (same position, same parent), or add it to
    /// `parent` (None = top level) when it doesn't exist yet. A handler's usual write: one line of
    /// stdout carries the whole component, and reconcile-by-id keeps folds and focus.
    Replace {
        block: Block,
        #[serde(default)]
        parent: Option<String>,
    },
}

impl Op {
    /// The ids this op writes, judged against `doc` before it applies: the target, every
    /// descendant it replaces or removes, and the parent it inserts into. Ownership is checked
    /// against this list (store.rs), so a removal can't take an owner's components with it.
    pub fn touched(&self, doc: &Doc) -> (Vec<String>, Option<String>) {
        fn with_desc(b: &Block, out: &mut Vec<String>) {
            out.push(b.id.clone());
            for c in &b.children {
                with_desc(c, out);
            }
        }
        let mut ids = Vec::new();
        let parent = match self {
            Op::Title { .. } => return (vec![], None),
            Op::Set { id, .. } => {
                ids.push(id.clone());
                None
            }
            Op::Rm { id } => {
                match doc.find(id) {
                    Some(b) => with_desc(b, &mut ids),
                    None => ids.push(id.clone()),
                }
                None
            }
            Op::Add { parent, block, .. } => {
                with_desc(block, &mut ids);
                parent.clone()
            }
            Op::Move { id, parent, before, after } => {
                match doc.find(id) {
                    Some(b) => with_desc(b, &mut ids),
                    None => ids.push(id.clone()),
                }
                // moving next to a sibling lands in that sibling's parent
                parent.clone().or_else(|| before.as_ref().or(after.as_ref()).and_then(|s| doc.parent_of(s)).map(|p| p.id.clone()))
            }
            Op::Replace { block, parent } => {
                with_desc(block, &mut ids);
                if let Some(old) = doc.find(&block.id) {
                    with_desc(old, &mut ids);
                    doc.parent_of(&block.id).map(|p| p.id.clone())
                } else {
                    parent.clone()
                }
            }
        };
        ids.sort();
        ids.dedup();
        (ids, parent)
    }
}

/// When a block stops being drawn: its `expires`, read as `timer.until` is. A time that does not
/// parse (a board written by hand, past the check) never expires.
pub fn expires_at(b: &Block) -> Option<f64> {
    b.opt("expires").and_then(crate::util::parse_rfc3339)
}

/// The board as the pane draws it at `wall`: every block whose `expires` is at or before `wall`
/// left out, with its children. `None` when nothing has expired, so the caller draws the board
/// it has without copying it. With the copy comes, by parent id, how many children each block
/// lost (what a section's header counts as "+N expired"); under the empty id, those lost with
/// no block around them to count them (the board's own blocks, and a top-level `columns`
/// block's cells: the foot's "+N expired"). The store's board is never touched:
/// the writer owns its data, and a block that expired is still there to `set` or `rm`.
pub fn unexpired(d: &Doc, wall: f64) -> Option<(Doc, std::collections::HashMap<String, usize>)> {
    // an `expires_after` needs the `as_of` around the block, so what goes is decided on the
    // walk that carries the clocks, and pruned by id (ids are unique in a board)
    let mut ids = std::collections::HashSet::new();
    walk_clocks(&d.blocks, &mut |b, c| {
        if c.expiry(b).is_some_and(|t| t <= wall) {
            ids.insert(b.id.clone());
        }
    });
    if ids.is_empty() {
        return None;
    }
    let gone = |b: &Block| ids.contains(&b.id);
    // `parent`: the block that counts what this list loses. A `columns` block has no header to
    // say so, so the block around it counts its cells (rule 11)
    fn prune(bs: &mut Vec<Block>, gone: &dyn Fn(&Block) -> bool, parent: &str, lost: &mut std::collections::HashMap<String, usize>) {
        let before = bs.len();
        bs.retain(|b| !gone(b));
        if bs.len() < before {
            *lost.entry(parent.to_string()).or_default() += before - bs.len();
        }
        for b in bs.iter_mut() {
            let id = if b.kind == "columns" { parent.to_string() } else { b.id.clone() };
            prune(&mut b.children, gone, &id, lost);
        }
    }
    let (mut out, mut lost) = (d.clone(), std::collections::HashMap::new());
    prune(&mut out.blocks, &gone, "", &mut lost);
    Some((out, lost))
}

/// The earliest expiry after `wall` among `blocks` (`expires`, or `as_of` + `expires_after`):
/// when the pane must draw again for a block to go on time.
pub fn next_expiry(blocks: &[Block], wall: f64) -> Option<f64> {
    let mut next: Option<f64> = None;
    walk_clocks(blocks, &mut |b, c| {
        if let Some(t) = c.expiry(b).filter(|t| *t > wall) {
            next = Some(next.map_or(t, |n| n.min(t)));
        }
    });
    next
}

/// A length a block stays true for (`stale_after`, `expires_after`): `util::parse_duration`'s
/// forms, finite and more than 0.
fn parse_length(s: &str) -> Option<f64> {
    crate::util::parse_duration(s).filter(|v| v.is_finite() && *v > 0.0)
}

/// A block's clock: its three freshness fields, each resolved on its own to the nearest value
/// on the block or a block around it (`Clock::under`, walked down by `walk_clocks`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clock {
    /// None: no `as_of` on the block or around it. `Some(None)`: one that does not parse (a
    /// file edited by hand, or `now` before the store stamped it).
    pub as_of: Option<Option<f64>>,
    pub stale_after: Option<f64>,
    pub expires_after: Option<f64>,
}

impl Clock {
    /// The clock of `b`, inside a block whose clock is `self`.
    pub fn under(self, b: &Block) -> Clock {
        let len = |f: &str, up: Option<f64>| match b.opt(f) {
            Some(s) => parse_length(s),
            None => up,
        };
        Clock {
            as_of: b.opt("as_of").map(crate::util::parse_rfc3339).or(self.as_of),
            stale_after: len("stale_after", self.stale_after),
            expires_after: len("expires_after", self.expires_after),
        }
    }
    /// The clock `b` (whose clock this is) judges its own staleness and `expires_after` by: a
    /// container is as fresh as the freshest thing in it, so its `as_of` is the latest of its own
    /// and every readable `as_of` written on a block inside it. The blocks inside still inherit
    /// `self` (`under`), the section's written `as_of`. Why: a writer that refreshes its rows
    /// must not have their section folded as stale or expired around them (review 2026-12-18,
    /// finding 1).
    pub fn own(self, b: &Block) -> Clock {
        fn latest(bs: &[Block], acc: Option<f64>) -> Option<f64> {
            bs.iter().fold(acc, |acc, x| {
                let mine = x.opt("as_of").and_then(crate::util::parse_rfc3339);
                let acc = match (acc, mine) {
                    (Some(a), Some(m)) => Some(a.max(m)),
                    (a, m) => a.or(m),
                };
                latest(&x.children, acc)
            })
        }
        match latest(&b.children, None) {
            Some(t) => Clock { as_of: Some(Some(self.as_of.flatten().map_or(t, |o| o.max(t)))), ..self },
            None => self,
        }
    }
    /// When `b` (whose clock this is) stops being drawn: its own `expires`, or its `as_of` plus
    /// `expires_after`, whichever is earlier. A container's `as_of` here is its freshest (`own`).
    pub fn expiry(&self, b: &Block) -> Option<f64> {
        let after = self.own(b).as_of.flatten().zip(self.expires_after).map(|(t, l)| t + l);
        match (expires_at(b), after) {
            (Some(a), Some(z)) => Some(a.min(z)),
            (a, z) => a.or(z),
        }
    }
    /// When the block turns stale: `as_of` plus `stale_after`. A length with no `as_of` the pane
    /// can read (rule 5: unknown age is old age) turns it stale from the start of time.
    fn stale_from(&self) -> Option<f64> {
        match self.as_of {
            Some(Some(t)) => self.stale_after.map(|l| t + l),
            _ if self.stale_after.is_some() || self.expires_after.is_some() => Some(f64::NEG_INFINITY),
            _ => None,
        }
    }
}

/// `walk`, with each block's clock.
pub fn walk_clocks<'a>(blocks: &'a [Block], f: &mut dyn FnMut(&'a Block, Clock)) {
    fn go<'a>(bs: &'a [Block], up: Clock, f: &mut dyn FnMut(&'a Block, Clock)) {
        for b in bs {
            let c = up.under(b);
            f(b, c);
            go(&b.children, c, f);
        }
    }
    go(blocks, Clock::default(), f)
}

/// Which blocks of a board are stale at a moment (`staleness`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Staleness {
    /// Each stale block's `as_of`, by id: None where it has none the pane can read.
    pub at: std::collections::HashMap<String, Option<f64>>,
    /// The stale sections: their own clock says so (counted from the freshest `as_of` in them,
    /// `Clock::own`), or they have children and every one is stale.
    pub sections: std::collections::HashSet<String>,
    /// The next moment after `wall` a block turns stale.
    pub next: Option<f64>,
}

/// The board's stale blocks at `wall`: stale once the clock is past `as_of` + `stale_after`, each
/// resolved to the nearest value on the block or around it.
pub fn staleness(d: &Doc, wall: f64) -> Staleness {
    fn go(bs: &[Block], up: Clock, wall: f64, out: &mut Staleness) -> Vec<bool> {
        bs.iter()
            .map(|b| {
                let c = up.under(b);
                // its own staleness on its freshest as_of; its children inherit the written one
                let own = c.own(b);
                let stale = match own.stale_from() {
                    Some(t) if wall > t => {
                        out.at.insert(b.id.clone(), own.as_of.flatten());
                        true
                    }
                    Some(t) => {
                        out.next = Some(out.next.map_or(t, |n| n.min(t)));
                        false
                    }
                    None => false,
                };
                let kids = go(&b.children, c, wall, out);
                if b.kind == "section" && (stale || (!kids.is_empty() && kids.iter().all(|k| *k))) {
                    out.sections.insert(b.id.clone());
                    return true;
                }
                stale
            })
            .collect()
    }
    let mut out = Staleness::default();
    go(&d.blocks, Clock::default(), wall, &mut out);
    out
}

/// The ids of the blocks drawn muted: each block with `muted: true` and everything inside it.
/// Muted is the OR down the tree: `"muted": false` inside a muted block does not un-mute it.
pub fn muted(d: &Doc) -> std::collections::HashSet<String> {
    fn go(bs: &[Block], under: bool, out: &mut std::collections::HashSet<String>) {
        for b in bs {
            let m = under || b.f.get("muted").and_then(Value::as_bool).unwrap_or(false);
            if m {
                out.insert(b.id.clone());
            }
            go(&b.children, m, out);
        }
    }
    let mut out = std::collections::HashSet::new();
    go(&d.blocks, false, &mut out);
    out
}

pub fn walk<'a>(blocks: &'a [Block], f: &mut dyn FnMut(&'a Block, Option<&'a Block>, usize)) {
    fn go<'a>(bs: &'a [Block], parent: Option<&'a Block>, depth: usize, f: &mut dyn FnMut(&'a Block, Option<&'a Block>, usize)) {
        for b in bs {
            f(b, parent, depth);
            go(&b.children, Some(b), depth + 1, f);
        }
    }
    go(blocks, None, 0, f)
}

impl Doc {
    /// An artifact with nothing in it yet, titled by its id: what `margin new <board>` creates
    /// when it is given no document.
    #[cfg(test)]
    pub fn empty(id: &str) -> Doc {
        Doc {
            v: 1,
            id: id.into(),
            title: id.into(),
            kind: String::new(),
            rev: 0,
            icon: None,
            blocks: vec![],
            updated: String::new(),
            sessions: vec![],
            by: String::new(),
            hints: vec![],
            purpose: String::new(),
            actions: Value::Null,
            owned: Default::default(),
        }
    }
    /// The actions on offer for block `id` (None or empty: the board with nothing focused): the
    /// block's own, then its table's when it is a table row, then the board's; a nearer one wins
    /// its key and its name. `open` is not in the list: every block with a `target` has it.
    pub fn actions_for(&self, id: Option<&str>) -> Vec<Action> {
        let mut out: Vec<Action> = Vec::new();
        let mut take = |v: Option<&Value>| {
            // checked at write time: what is stored parses
            for a in v.and_then(|v| parse_actions(v, "", &[]).ok()).unwrap_or_default() {
                if !out.iter().any(|x| x.key == a.key || x.name == a.name) {
                    out.push(a);
                }
            }
        };
        if let Some(b) = id.filter(|i| !i.is_empty()).and_then(|i| self.find(i)) {
            take(b.f.get("actions"));
            // (a span is to its timeline what a row is to its table)
            if b.kind == "tr" || b.kind == "span" {
                take(self.parent_of(&b.id).and_then(|t| t.f.get("actions")));
            }
        }
        take(Some(&self.actions));
        out
    }

    pub fn find(&self, id: &str) -> Option<&Block> {
        let mut out = None;
        walk(&self.blocks, &mut |b, _, _| {
            if b.id == id && out.is_none() {
                out = Some(b)
            }
        });
        out
    }

    pub fn parent_of(&self, id: &str) -> Option<&Block> {
        let mut out = None;
        walk(&self.blocks, &mut |b, p, _| {
            if b.id == id {
                out = p
            }
        });
        out
    }

    pub fn ids(&self) -> Vec<String> {
        let mut v = Vec::new();
        walk(&self.blocks, &mut |b, _, _| v.push(b.id.clone()));
        v
    }

    fn find_mut<'a>(bs: &'a mut [Block], id: &str) -> Option<&'a mut Block> {
        for b in bs.iter_mut() {
            if b.id == id {
                return Some(b);
            }
            if let Some(x) = Self::find_mut(&mut b.children, id) {
                return Some(x);
            }
        }
        None
    }

    /// The sibling list that holds `id`.
    fn list_of<'a>(bs: &'a mut Vec<Block>, id: &str) -> Option<&'a mut Vec<Block>> {
        if bs.iter().any(|b| b.id == id) {
            return Some(bs);
        }
        for b in bs.iter_mut() {
            if let Some(l) = Self::list_of(&mut b.children, id) {
                return Some(l);
            }
        }
        None
    }

    /// Give every block without an id one (`<kind initial><n>`), and check ids are valid and unique.
    pub fn normalize(&mut self) -> Result<(), String> {
        let mut seen = std::collections::HashSet::new();
        let mut n = 0;
        fn go(bs: &mut [Block], seen: &mut std::collections::HashSet<String>, n: &mut usize) -> Result<(), String> {
            for b in bs.iter_mut() {
                if b.id.is_empty() {
                    loop {
                        *n += 1;
                        let c = b.kind.chars().next().unwrap_or('b');
                        let cand = format!("{c}{n}");
                        if !seen.contains(&cand) {
                            b.id = cand;
                            break;
                        }
                    }
                }
                if !valid_id(&b.id) {
                    return Err(format!("bad id {:?}: use letters, digits, - and _, 64 characters at most", b.id));
                }
                if !seen.insert(b.id.clone()) {
                    return Err(format!("duplicate id {:?}", b.id));
                }
                // these are the block's own keys; a field of the same name serialised a second
                // `"type"` and left doc.json unloadable
                if let Some(k) = ["type", "id", "children"].iter().find(|k| b.f.contains_key(**k)) {
                    return Err(format!("{:?} can't be a field of {:?}: it's the component's own {k}", k, b.id));
                }
                go(&mut b.children, seen, n)?;
            }
            Ok(())
        }
        // pre-collect explicit ids so generated ones never collide with later explicit ones
        let mut explicit = std::collections::HashSet::new();
        walk(&self.blocks, &mut |b, _, _| {
            if !b.id.is_empty() {
                explicit.insert(b.id.clone());
            }
        });
        let mut taken = explicit.clone();
        fn assign(bs: &mut [Block], taken: &mut std::collections::HashSet<String>, n: &mut usize) -> Result<(), String> {
            for b in bs.iter_mut() {
                if b.id.is_empty() && DECIDABLE.contains(&b.kind.as_str()) {
                    // sulin's decisions are keyed by id: a positional id would carry his tick onto
                    // whatever lands in that position next time (2026-11-06 review), so derive it
                    // from the text, which survives reorders and inserts
                    let base = slug(b.s("text"));
                    if base.is_empty() {
                        return Err(format!("a {} without text needs an id: sulin's decisions on it are kept by id", b.kind));
                    }
                    let mut cand = base.clone();
                    let mut k = 1;
                    while !taken.insert(cand.clone()) {
                        k += 1;
                        cand = format!("{base}-{k}");
                    }
                    b.id = cand;
                } else if b.id.is_empty() {
                    let c = b.kind.chars().next().unwrap_or('b');
                    loop {
                        *n += 1;
                        let cand = format!("{c}{n}");
                        if taken.insert(cand.clone()) {
                            b.id = cand;
                            break;
                        }
                    }
                }
                assign(&mut b.children, taken, n)?;
            }
            Ok(())
        }
        assign(&mut self.blocks, &mut taken, &mut n)?;
        go(&mut self.blocks, &mut seen, &mut n)
    }

    pub fn apply(&mut self, op: &Op) -> Result<(), String> {
        self.apply_carrying(op, None)
    }

    /// `apply`, where a block of a kind this binary does not know is carried when the board as
    /// it was before the op holds it as sent, or when `also` does (an owner's `--replace`
    /// applies its ops to a board without the owner's rows, and passes the board with them).
    pub fn apply_carrying(&mut self, op: &Op, also: Option<&Doc>) -> Result<(), String> {
        let check_kept = |b: &Block, parent: Option<&Block>, this: &Doc| match also {
            Some(a) => check_kept_in(b, parent, &[this, a]),
            None => check_kept(b, parent, this),
        };
        match op {
            Op::Title { value } => self.title = value.clone(),
            Op::Add { parent, block, before, after } => {
                check_kept(block, parent.as_ref().and_then(|p| self.find(p)), self)?;
                let mut block = block.clone();
                if !block.id.is_empty() && self.find(&block.id).is_some() {
                    return Err(format!("id {:?} already exists; use set to change it", block.id));
                }
                let list = match parent {
                    None => &mut self.blocks,
                    Some(p) => &mut Self::find_mut(&mut self.blocks, p).ok_or_else(|| format!("no parent {p:?}"))?.children,
                };
                if block.id.is_empty() {
                    block.id = String::new();
                }
                let at = match (before, after) {
                    (Some(s), _) => list.iter().position(|b| &b.id == s).ok_or_else(|| format!("no sibling {s:?}"))?,
                    (None, Some(s)) => list.iter().position(|b| &b.id == s).ok_or_else(|| format!("no sibling {s:?}"))? + 1,
                    _ => list.len(),
                };
                list.insert(at, block);
            }
            Op::Set { id, field, value } => {
                let b = Self::find_mut(&mut self.blocks, id).ok_or_else(|| format!("no component {id:?}"))?;
                match field.as_str() {
                    "id" | "type" | "children" => return Err(format!("field {field:?} can't be set; rm and add instead")),
                    _ => {}
                }
                // a kind this binary does not know: nothing here can check the field
                let k = kind(&b.kind).ok_or_else(|| unknown_change(b))?;
                check_field(k, field, value).map_err(|e| format!("{id}: {e}"))?;
                // a builder's kind checks the block whole (kinds.rs `Kind::check`): as it would be
                if crate::kinds::registered(&b.kind).is_some() {
                    let mut next = b.clone();
                    match value {
                        Value::Null => next.f.remove(field),
                        v => next.f.insert(field.clone(), v.clone()),
                    };
                    crate::kinds::check(&next)?;
                }
                // fields whose value is checked against the block's surroundings (a row's cells
                // against its table's columns, a table's columns against its rows): check the
                // block as it would be, before it changes
                if matches!(
                    (b.kind.as_str(), field.as_str()),
                    ("tr", "cells") | ("table", "columns") | ("runs", "values") | ("timeline" | "span" | "meter", _)
                ) {
                    let mut next = b.clone();
                    next.f.insert(field.clone(), value.clone());
                    check_under(&next, self.parent_of(id))?;
                }
                let b = Self::find_mut(&mut self.blocks, id).unwrap();
                if value.is_null() {
                    b.f.remove(field);
                } else {
                    b.f.insert(field.clone(), value.clone());
                }
            }
            Op::Replace { block, parent } => {
                // in place it keeps its parent; new, it lands in `parent`
                let under = if self.find(&block.id).is_some() { self.parent_of(&block.id) } else { parent.as_ref().and_then(|p| self.find(p)) };
                check_kept(block, under, self)?;
                if block.id.is_empty() {
                    return Err("replace needs the component's id".into());
                }
                if let Some(list) = Self::list_of(&mut self.blocks, &block.id) {
                    let i = list.iter().position(|b| b.id == block.id).unwrap();
                    list[i] = block.clone();
                } else {
                    let list = match parent {
                        None => &mut self.blocks,
                        Some(p) => &mut Self::find_mut(&mut self.blocks, p).ok_or_else(|| format!("no parent {p:?}"))?.children,
                    };
                    list.push(block.clone());
                }
            }
            Op::Rm { id } => {
                let list = Self::list_of(&mut self.blocks, id).ok_or_else(|| format!("no component {id:?}"))?;
                list.retain(|b| &b.id != id);
            }
            Op::Move { id, before, after, parent } => {
                // where it lands decides whether it may: a tr only in a table, a table only trs
                if let Some(b) = self.find(id) {
                    let to = match parent {
                        Some(p) => self.find(p),
                        None => before.as_ref().or(after.as_ref()).and_then(|s| self.parent_of(s)),
                    };
                    if b.kind == "tr" || to.map(|t| t.kind == "table").unwrap_or(false) {
                        check_kept(b, to, self)?;
                    }
                }
                let list = Self::list_of(&mut self.blocks, id).ok_or_else(|| format!("no component {id:?}"))?;
                let i = list.iter().position(|b| &b.id == id).unwrap();
                let b = list.remove(i);
                let target = match parent {
                    Some(p) => &mut Self::find_mut(&mut self.blocks, p).ok_or_else(|| format!("no parent {p:?}"))?.children,
                    None => {
                        let sib = before.as_ref().or(after.as_ref()).ok_or("move needs --before, --after or --parent")?;
                        Self::list_of(&mut self.blocks, sib).ok_or_else(|| format!("no sibling {sib:?}"))?
                    }
                };
                let at = match (before, after) {
                    (Some(s), _) => target.iter().position(|x| &x.id == s).unwrap_or(target.len()),
                    (None, Some(s)) => target.iter().position(|x| &x.id == s).map(|p| p + 1).unwrap_or(target.len()),
                    _ => target.len(),
                };
                target.insert(at, b);
            }
        }
        self.normalize()?;
        // after the op, over the whole board: what a `columns` block holds, wherever the op put it
        self.check_columns()?;
        // after the op: an `as_of` removed from a section is checked against the rows that relied on it
        self.check_freshness()
    }

    /// Rule 3 of `columns` over the whole board: an op that adds or moves a block under a
    /// section inside a `columns` block shows `check_under` the section only.
    pub fn check_columns(&self) -> Result<(), String> {
        let mut err = None;
        walk(&self.blocks, &mut |b, _, _| {
            if err.is_none() && b.kind == "columns" {
                err = check_columns_block(b).err();
            }
        });
        err.map_or(Ok(()), Err)
    }

    /// Rule 3 of `stale_after`: a `stale_after` or `expires_after` that resolves no `as_of` (on
    /// the block or a block around it) is refused, with the sentence that teaches `now`. Over the
    /// whole board, because `check_under` sees one parent only.
    pub fn check_freshness(&self) -> Result<(), String> {
        let mut err = None;
        walk_clocks(&self.blocks, &mut |b, c| {
            if err.is_none() && c.as_of.is_none() {
                let f = if c.stale_after.is_some() {
                    "stale_after"
                } else if c.expires_after.is_some() {
                    "expires_after"
                } else {
                    return;
                };
                err = Some(format!(
                    "{}: {f} needs as_of, the time this was last known true, on the block or one around it: an RFC 3339 time, or \"now\" for the moment of this write",
                    b.id
                ));
            }
        });
        err.map_or(Ok(()), Err)
    }
}

/// Parse a whole `margin apply` input: one JSON value (an op, an op array, a component), or
/// several lines in the line grammar. All lines together form one all-or-nothing write.
pub fn parse_input(s: &str) -> Result<Vec<Op>, String> {
    if let Ok(v) = serde_json::from_str::<Value>(s) {
        return match v {
            Value::Array(a) => Ok(a.into_iter().map(parse_value).collect::<Result<Vec<_>, _>>()?.into_iter().flatten().collect()),
            v => parse_value(v),
        };
    }
    let mut ops = Vec::new();
    for (i, l) in s.lines().enumerate() {
        ops.extend(parse_line(l).map_err(|e| format!("line {}: {e}", i + 1))?);
    }
    Ok(ops)
}

/// One line of a handler's or an owner's output → ops. Blank lines and `#` comments are skipped.
pub fn parse_line(line: &str) -> Result<Vec<Op>, String> {
    let t = line.trim();
    if t.is_empty() || t.starts_with('#') {
        return Ok(vec![]);
    }
    let v: Value = serde_json::from_str(t).map_err(|e| format!("not JSON ({e}): {}", vellum::text::truncate(t, 80)))?;
    match v {
        Value::Array(a) => Ok(a.into_iter().map(parse_value).collect::<Result<Vec<_>, _>>()?.into_iter().flatten().collect()),
        v => parse_value(v),
    }
}

/// One value of the line grammar. Beyond the stored op shapes: `set` takes `fields` (several at
/// once, null deletes), and a bare component takes `parent` (where to add it when it's new).
fn parse_value(mut v: Value) -> Result<Vec<Op>, String> {
    // a writer may stamp every value with the format version; only 1 exists
    if let Some(m) = v.as_object_mut() {
        match m.remove("v") {
            None => {}
            Some(n) if n == 1 => {}
            Some(n) => return Err(format!("version {n}: this margin reads v 1")),
        }
    }
    if v.get("op").is_some() {
        if v["op"] == "set" {
            if let Some(Value::Object(fields)) = v.get("fields").cloned() {
                let id = v.get("id").and_then(|x| x.as_str()).ok_or("set needs an id")?.to_string();
                if fields.is_empty() {
                    return Err("set with empty fields".into());
                }
                return Ok(fields.into_iter().map(|(field, value)| Op::Set { id: id.clone(), field, value }).collect());
            }
        }
        return serde_json::from_value(v).map(|o| vec![o]).map_err(|e| format!("bad op: {e}"));
    }
    if v.get("type").is_some() {
        let parent = match v.as_object_mut().and_then(|m| m.remove("parent")) {
            None | Some(Value::Null) => None,
            Some(Value::String(p)) => Some(p),
            Some(p) => return Err(format!("parent must be a component id, got {p}")),
        };
        let block: Block = serde_json::from_value(v).map_err(|e| format!("bad component: {e}"))?;
        if block.id.is_empty() {
            return Err("a whole component needs an id (it replaces the component with that id)".into());
        }
        return Ok(vec![Op::Replace { block, parent }]);
    }
    Err("each line is an op ({\"op\":…}), an array of ops, or a component ({\"type\":…,\"id\":…})".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn doc() -> Doc {
        serde_json::from_value(json!({
            "id": "plan", "title": "t", "blocks": [
                {"type": "section", "id": "steps", "title": "Steps", "children": [
                    {"type": "todo", "id": "t1", "text": "one"},
                    {"type": "todo", "id": "t2", "text": "two"}
                ]},
                {"type": "progress", "id": "p", "of": "steps"}
            ]
        }))
        .unwrap()
    }

    fn todo(id: &str) -> Block {
        serde_json::from_value(json!({"type": "todo", "id": id, "text": id})).unwrap()
    }

    #[test]
    fn ops_by_id() {
        let mut d = doc();
        d.apply(&Op::Add { parent: Some("steps".into()), block: todo("t3"), before: Some("t2".into()), after: None }).unwrap();
        assert_eq!(d.ids(), vec!["steps", "t1", "t3", "t2", "p"]);
        d.apply(&Op::Set { id: "t1".into(), field: "note".into(), value: json!("1 in 20") }).unwrap();
        assert_eq!(d.find("t1").unwrap().s("note"), "1 in 20");
        d.apply(&Op::Move { id: "t2".into(), before: Some("t1".into()), after: None, parent: None }).unwrap();
        assert_eq!(d.ids(), vec!["steps", "t2", "t1", "t3", "p"]);
        d.apply(&Op::Rm { id: "t1".into() }).unwrap();
        assert!(d.find("t1").is_none());
        assert_eq!(d.parent_of("t3").unwrap().id, "steps");
    }

    #[test]
    fn ops_refuse_mistakes() {
        let mut d = doc();
        assert!(d.apply(&Op::Add { parent: None, block: todo("t1"), before: None, after: None }).is_err());
        assert!(d.apply(&Op::Rm { id: "nope".into() }).is_err());
        assert!(d.apply(&Op::Set { id: "t1".into(), field: "id".into(), value: json!("x") }).is_err());
        let mut bad = todo("a.b");
        bad.id = "a.b".into();
        assert!(d.clone().apply(&Op::Add { parent: None, block: bad, before: None, after: None }).is_err());
        let mut unk = todo("u");
        unk.kind = "widget".into();
        assert!(d.apply(&Op::Add { parent: None, block: unk, before: None, after: None }).is_err());
        let mut dup = todo("t9");
        dup.f.insert("type".into(), json!("section"));
        assert!(d.apply(&Op::Add { parent: None, block: dup, before: None, after: None }).is_err());
    }

    #[test]
    fn ids_assigned_without_collisions() {
        let mut d: Doc = serde_json::from_value(json!({"id": "x", "blocks": [
            {"type": "todo", "text": "a"}, {"type": "todo", "id": "t1", "text": "b"}
        ]}))
        .unwrap();
        d.normalize().unwrap();
        let ids = d.ids();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
    }

    #[test]
    fn replace_in_place_or_add() {
        let mut d = doc();
        let mut s: Block = serde_json::from_value(json!({"type": "section", "id": "steps", "title": "New", "children": [
            {"type": "todo", "id": "t9", "text": "nine"}]}))
        .unwrap();
        d.apply(&Op::Replace { block: s.clone(), parent: None }).unwrap();
        assert_eq!(d.ids(), vec!["steps", "t9", "p"], "replaced where it stood, children and all");
        s.id = "fresh".into();
        s.children.clear();
        d.apply(&Op::Replace { block: s, parent: None }).unwrap();
        assert_eq!(d.ids().last().unwrap(), "fresh");
        let (ids, parent) = Op::Rm { id: "steps".into() }.touched(&d);
        assert_eq!((ids, parent), (vec!["steps".to_string(), "t9".to_string()], None));
    }

    /// `margin schema` describes the document's own fields and every field of every type, and
    /// the document section lists exactly the keys an envelope may carry.
    #[test]
    fn schema_describes_the_document_and_every_field() {
        for k in SCHEMA {
            for (f, _, note) in k.fields {
                assert!(note.trim().len() >= 3, "{}.{f} has no description", k.name);
            }
        }
        let all = schema_text(None).unwrap();
        assert!(all.starts_with("document: "), "the document comes first: {}", &all[..80]);
        for f in ["title", "purpose", "hints", "kind", "blocks"] {
            assert!(DOC_FIELDS.iter().any(|d| d.0 == f && !d.2.is_empty()), "document.{f}");
            assert!(all.lines().take(8).any(|l| l.trim_start().starts_with(f)), "{f} is listed under document");
        }
        let doc = schema_text(Some("document")).unwrap();
        assert!(doc.contains("purpose") && !doc.contains("section:"), "{doc}");
        let glyph = schema_text(Some("row")).unwrap();
        for alias in ["(ok)", "(bell)", "(lock)"] {
            assert!(glyph.contains(alias), "row.glyph doesn't name the alias {alias}");
        }
        let j = schema_json(None).unwrap();
        assert_eq!(j["document"]["fields"]["hints"]["type"], "list");
        assert!(j["types"].get("feed").is_none(), "the feed health block left the schema with the feed runner");
        assert!(schema_json(Some("document")).unwrap()["document"]["fields"]["title"].is_object());
        assert!(schema_json(Some("todo")).unwrap().get("document").is_none());
        // a document with each of the described fields is one the store's envelope takes
        let d: Doc = serde_json::from_value(
            serde_json::json!({"id": "a", "v": 1, "title": "T", "purpose": "p", "hints": ["k  v"], "kind": "dashboard", "blocks": []}),
        )
        .unwrap();
        assert_eq!((d.title.as_str(), d.purpose.as_str(), d.kind.as_str(), d.hints.len()), ("T", "p", "dashboard", 1));
    }

    #[test]
    fn schema_checks_every_write() {
        let mut d = doc();
        let set = |f: &str, v: Value| Op::Set { id: "t1".into(), field: f.into(), value: v };
        let e = d.clone().apply(&set("txt", json!("x"))).unwrap_err();
        assert!(e.contains("unknown field \"txt\" on todo (did you mean text?)"), "{e}");
        let e = d.clone().apply(&set("status", json!("bloked"))).unwrap_err();
        assert!(e.contains("did you mean blocked?"), "{e}");
        assert!(d.clone().apply(&set("text", json!(2026))).unwrap_err().contains("must be text"));
        d.apply(&set("note", Value::Null)).unwrap();
        let mut bad = todo("t7");
        bad.f.insert("colour".into(), json!("red"));
        assert!(d.clone().apply(&Op::Replace { block: bad.clone(), parent: None }).is_err());
        assert!(d.clone().apply(&Op::Add { parent: None, block: bad, before: None, after: None }).is_err());
        let q: Block = serde_json::from_value(json!({"type": "question", "id": "q", "text": "?", "options": ["a", "b"], "default": "c"})).unwrap();
        assert!(check_block(&q).unwrap_err().contains("isn't one of the options"));
        let mut kid = todo("t8");
        kid.children.push(todo("t9"));
        assert!(check_block(&kid).is_err(), "a todo holds no children");
    }

    /// A section's `variant` is one of three looks: card, quiet, emphasis. A fourth is refused
    /// with the three named.
    #[test]
    fn a_sections_variant_is_card_quiet_or_emphasis() {
        let sec = |v: &str| -> Block { serde_json::from_value(json!({"type": "section", "id": "s", "title": "S", "variant": v})).unwrap() };
        for v in ["card", "quiet", "emphasis"] {
            check_block(&sec(v)).unwrap_or_else(|e| panic!("{v}: {e}"));
        }
        let e = check_block(&sec("loud")).unwrap_err();
        assert!(e.contains("card") && e.contains("quiet") && e.contains("emphasis"), "{e}");
    }

    #[test]
    fn decidable_ids_come_from_text_not_position() {
        let mk = |texts: &[&str]| {
            let mut d: Doc =
                serde_json::from_value(json!({"id": "x", "blocks": texts.iter().map(|t| json!({"type": "todo", "text": t})).collect::<Vec<_>>()}))
                    .unwrap();
            d.normalize().unwrap();
            d.ids()
        };
        assert_eq!(mk(&["beta", "gamma"]), vec!["beta", "gamma"]);
        assert_eq!(mk(&["alpha", "beta", "gamma"])[1], "beta", "an insert before it leaves its id alone");
        assert_eq!(mk(&["Fix the flake!", "fix the flake"]), vec!["fix-the-flake", "fix-the-flake-2"]);
        let mut d: Doc = serde_json::from_value(json!({"id": "x", "blocks": [{"type": "claim"}]})).unwrap();
        assert!(d.normalize().unwrap_err().contains("needs an id"));
        assert!(slug("a very long sentence that keeps on going").len() <= 24);
    }

    #[test]
    fn coerce_keeps_text_as_text() {
        assert_eq!(coerce("todo", "text", "2026"), json!("2026"));
        assert_eq!(coerce("todo", "text", "true"), json!("true"));
        assert_eq!(coerce("progress", "value", "0.5"), json!(0.5));
        assert_eq!(coerce("question", "options", r#"["a","b"]"#), json!(["a", "b"]));
        assert!(schema_text(Some("todo")).unwrap().contains("status"));
        assert!(schema_text(Some("tod")).unwrap_err().contains("did you mean todo?"));
        assert_eq!(schema_json(None).unwrap()["types"].as_object().unwrap().len(), SCHEMA.len());
    }

    #[test]
    fn tables_rows_and_run_strips_are_checked() {
        let block = |v: Value| -> Block { serde_json::from_value(v).unwrap() };
        let table = json!({"type": "table", "id": "prs", "zebra": true, "columns": [
            {"key": "pr", "title": "PR", "kind": "id"}, {"key": "title", "title": "Title"},
            {"key": "ci", "title": "CI", "kind": "runs", "optional": true}], "children": [
            {"type": "tr", "id": "pr1", "cells": {"pr": "#1", "title": "one", "ci": ["ok", null, "fail"]}, "target": "https://x", "detail": "d"}]});
        check_block(&block(table.clone())).unwrap();
        let tr = |cells: Value| block(json!({"type": "tr", "id": "r", "cells": cells}));
        let e = check_block(&tr(json!({"pr": "#2"}))).unwrap_err();
        assert!(e.contains("belongs inside a table"), "{e}");
        let t = block(table.clone());
        let e = check_under(&tr(json!({"titel": "x"})), Some(&t)).unwrap_err();
        assert!(e.contains("names no column (did you mean title?)"), "{e}");
        let e = check_under(&tr(json!({"ci": ["ok", "flaky"]})), Some(&t)).unwrap_err();
        assert!(e.contains("\"flaky\" isn't a run outcome"), "{e}");
        assert!(check_under(&tr(json!({"title": {"a": 1}})), Some(&t)).is_err(), "a cell is text or a number");
        check_under(&tr(json!({"title": 3, "pr": null})), Some(&t)).unwrap();
        // a declared sort names one of the columns, and a graph's rows stay as written
        let sorted = |sort: Value, cols: Value| check_block(&block(json!({"type": "table", "id": "t", "sort": sort, "columns": cols})));
        let two = json!([{"key": "pr"}, {"key": "age"}]);
        for ok in [json!("age"), json!("age desc"), json!("pr asc"), json!(""), Value::Null] {
            sorted(ok.clone(), two.clone()).unwrap_or_else(|e| panic!("{ok}: {e}"));
        }
        let e = sorted(json!("agee desc"), two.clone()).unwrap_err();
        assert!(e.contains("names no column") && e.contains("did you mean") && e.contains("pr age"), "{e}");
        assert!(sorted(json!(3), two.clone()).is_err(), "a sort is text");
        let e = sorted(json!("pr"), json!([{"key": "g", "kind": "graph"}, {"key": "pr"}])).unwrap_err();
        assert!(e.contains("graph column") && e.contains("drop sort"), "{e}");
        // a totals row: cells under the table's own keys, and functions a column can compute
        let totals = |t: Value, cols: Value| check_block(&block(json!({"type": "table", "id": "t", "totals": t, "columns": cols})));
        let three =
            json!([{"key": "pr", "total": "count"}, {"key": "n", "kind": "num", "total": "avg"}, {"key": "d", "kind": "diff", "total": "sum"}]);
        totals(json!({"pr": "Total", "n": 12.5, "d": [3, 4]}), three.clone()).unwrap();
        totals(json!({"d": "+3 -4"}), three.clone()).unwrap();
        assert!(totals(json!({"nn": 1}), three.clone()).unwrap_err().contains("names no column (did you mean n?)"));
        assert!(totals(json!({"n": [1, 2]}), three.clone()).unwrap_err().contains("must be text or a number, got"));
        assert!(totals(json!(["Total"]), three.clone()).unwrap_err().contains("keyed by column key"));
        let e = totals(Value::Null, json!([{"key": "n", "total": "summ"}])).unwrap_err();
        assert!(e.contains("one of sum count avg min max (did you mean sum?)"), "{e}");
        let e = totals(Value::Null, json!([{"key": "ci", "kind": "runs", "total": "sum"}])).unwrap_err();
        assert!(e.contains("only a text or num column") && e.contains("count works on any column"), "{e}");
        totals(Value::Null, json!([{"key": "ci", "kind": "runs", "total": "count"}])).unwrap();
        assert!(totals(Value::Null, json!([{"key": "d", "kind": "diff", "total": "avg"}])).is_err());
        assert!(totals(Value::Null, json!([{"key": "g", "kind": "graph", "total": "count"}])).unwrap_err().contains("no cells to total"));
        // the table's own shape
        let with = |cols: Value| block(json!({"type": "table", "id": "t", "columns": cols}));
        assert!(check_block(&with(json!([{"title": "no key"}]))).unwrap_err().contains("needs a key"));
        assert!(check_block(&with(json!([{"key": "a"}, {"key": "a"}]))).unwrap_err().contains("share the key"));
        assert!(check_block(&with(json!([{"key": "a", "kind": "nums"}]))).unwrap_err().contains("did you mean num?"));
        assert!(check_block(&with(json!([{"key": "a", "align": "middle"}]))).is_err());
        assert!(check_block(&with(json!([{"key": "a", "widht": 4}]))).unwrap_err().contains("did you mean width?"));
        assert!(check_block(&with(json!("a,b"))).is_err());
        let mut t2 = block(table.clone());
        t2.children.push(todo("t1"));
        assert!(check_block(&t2).unwrap_err().contains("holds only tr rows"));
        // the standalone strip
        check_block(&block(json!({"type": "runs", "id": "n", "label": "nightly", "values": ["ok", "skip", "running", null], "summary": true})))
            .unwrap();
        assert!(check_block(&block(json!({"type": "runs", "id": "n", "values": ["pass"]}))).unwrap_err().contains("isn't a run outcome"));
        assert!(check_block(&block(json!({"type": "runs", "id": "n", "values": "ok"}))).is_err());
        check_block(&block(json!({"type": "rule", "id": "r", "text": "Reviews"}))).unwrap();
        // through the ops: a row is added under its table, never beside it, and can't move out
        let mut d: Doc = serde_json::from_value(json!({"id": "x", "blocks": [table, {"type": "section", "id": "s", "title": "S"}]})).unwrap();
        let row = tr(json!({"pr": "#2", "title": "two"}));
        assert!(d.clone().apply(&Op::Add { parent: None, block: row.clone(), before: None, after: None }).is_err());
        assert!(d.clone().apply(&Op::Add { parent: Some("s".into()), block: row.clone(), before: None, after: None }).is_err());
        d.apply(&Op::Add { parent: Some("prs".into()), block: row.clone(), before: None, after: None }).unwrap();
        d.apply(&Op::Replace { block: tr(json!({"pr": "#2", "title": "two again"})), parent: None }).unwrap();
        assert_eq!(d.parent_of("r").unwrap().id, "prs", "replaced where it stood");
        assert!(d.clone().apply(&Op::Move { id: "r".into(), before: None, after: None, parent: Some("s".into()) }).is_err());
        assert!(
            d.clone().apply(&Op::Move { id: "s".into(), before: Some("r".into()), after: None, parent: None }).is_err(),
            "a section can't move into a table"
        );
        d.apply(&Op::Move { id: "r".into(), before: Some("pr1".into()), after: None, parent: None }).unwrap();
        let set = |id: &str, f: &str, v: Value| Op::Set { id: id.into(), field: f.into(), value: v };
        assert!(d.clone().apply(&set("r", "cells", json!({"nope": 1}))).unwrap_err().contains("names no column"));
        d.apply(&set("r", "cells", json!({"title": "three"}))).unwrap();
        let e = d.clone().apply(&set("prs", "columns", json!([{"key": "pr"}]))).unwrap_err();
        assert!(e.contains("names no column"), "dropping a column its rows still fill is refused: {e}");
        assert!(schema_text(Some("tr")).unwrap().contains("cells") && schema_text(Some("row")).unwrap().contains("who"));
        // pills and bars: column kinds, their colors, and a cell that is one by itself
        let dressed = |cols: serde_json::Value, cells: serde_json::Value| {
            let d: Doc = serde_json::from_value(json!({"id": "d", "rev": 1, "blocks": [{"type": "table", "id": "t", "columns": cols, "children": [{"type": "tr", "id": "r", "cells": cells}]}]})).unwrap();
            check_block(&d.blocks[0])
        };
        let cols = json!([{"key": "n"}, {"key": "st", "kind": "pill", "colors": {"merged": "purple", "odd": "#aabbcc"}}, {"key": "b", "kind": "bar", "color": "green"}, {"key": "ci", "kind": "runs"}]);
        assert_eq!(dressed(cols.clone(), json!({"n": {"pill": "hot", "color": "red"}, "st": "merged", "b": 0.4})), Ok(()));
        assert_eq!(dressed(cols.clone(), json!({"n": {"bar": [3, 10]}, "st": {"pill": "x"}, "b": [3, 10]})), Ok(()));
        for bad in [
            json!({"b": "half"}),
            json!({"b": [1, 0]}),
            json!({"b": [1, 2, 3]}),
            json!({"n": {"pill": "a", "bar": 1}}),
            json!({"n": {"pil": "a"}}),
            json!({"n": {"pill": "a", "color": "plaid"}}),
            json!({"n": {}}),
            json!({"ci": {"pill": "a"}}),
            json!({"n": {"bar": "x"}}),
        ] {
            assert!(dressed(cols.clone(), bad.clone()).is_err(), "{bad}");
        }
        let e = dressed(json!([{"key": "st", "kind": "pill", "colors": {"merged": "plaid"}}]), json!({})).unwrap_err();
        assert!(e.contains("\"merged\" is \"plaid\", which is no color"), "{e}");
        assert!(dressed(json!([{"key": "st", "colors": {"a": "red"}}]), json!({})).is_err(), "only a pill column has colors");
        assert!(dressed(json!([{"key": "st", "kind": "pill", "color": "red"}]), json!({})).is_err(), "only a bar column has a color");
        assert!(dressed(json!([{"key": "b", "kind": "bar", "color": "nope"}]), json!({})).is_err());
    }

    #[test]
    fn hash_ignores_children() {
        let d = doc();
        let mut e = d.clone();
        e.apply(&Op::Set { id: "t1".into(), field: "text".into(), value: json!("changed") }).unwrap();
        assert_eq!(d.find("steps").unwrap().hash(), e.find("steps").unwrap().hash());
        assert_ne!(d.find("t1").unwrap().hash(), e.find("t1").unwrap().hash());
    }

    #[test]
    fn lines_parse_as_ops_arrays_or_components() {
        assert!(matches!(parse_line(r#"{"op":"set","id":"jj-1","field":"text","value":"x"}"#).unwrap()[..], [Op::Set { .. }]));
        assert_eq!(parse_line(r#"[{"op":"rm","id":"a"},{"op":"rm","id":"b"}]"#).unwrap().len(), 2);
        assert!(matches!(&parse_line(r#"{"type":"row","id":"jj-1","text":"hi"}"#).unwrap()[..], [Op::Replace { block, .. }] if block.id == "jj-1"));
        assert!(parse_line("").unwrap().is_empty());
        assert!(parse_line("# comment").unwrap().is_empty());
        assert!(parse_line("hello").is_err());
        assert!(parse_line(r#"{"type":"row","text":"no id"}"#).is_err());
        // apply's extras: multi-field set, a component's parent, several lines as one write
        assert_eq!(parse_line(r#"{"op":"set","id":"t1","fields":{"a":"x","b":null}}"#).unwrap().len(), 2);
        assert!(
            matches!(&parse_line(r#"{"type":"todo","id":"t9","parent":"steps"}"#).unwrap()[..], [Op::Replace { parent: Some(p), block }] if p == "steps" && !block.f.contains_key("parent"))
        );
        assert_eq!(parse_input("{\"op\":\"rm\",\"id\":\"a\"}\n# c\n[{\"op\":\"rm\",\"id\":\"b\"}]").unwrap().len(), 2);
        assert!(parse_input("{\"op\":\"rm\",\"id\":\"a\"}\nnope").unwrap_err().starts_with("line 2"));
        assert!(parse_line(r#"{"what":1}"#).is_err());
    }

    // ------------------------------------------------------------ a block's actions as a set

    fn board(v: Value) -> Doc {
        serde_json::from_value(v).unwrap()
    }

    /// A key bound twice in the set a block is offered (its own actions, its table's when it
    /// is a row, the board's), under different names: the nearer one wins the key (`actions_for`,
    /// which is what the pane's key handler reads), and the warning says which and where.
    #[test]
    fn a_key_with_two_names_in_a_blocks_set_is_a_warning_that_says_which_wins() {
        // a row's own against the board's
        let d = board(json!({"id": "ci", "title": "CI", "actions": [{"key": "e", "name": "refresh"}], "blocks": [
            {"type": "row", "id": "pr-1", "text": "one", "actions": [{"key": "e", "name": "retry"}]}]}));
        assert_eq!(
            action_warnings(&d),
            [r#"the key 'e' runs "retry" on pr-1 (the block's own action), so the board's "refresh" on the same key cannot be run there"#]
        );
        assert_eq!(
            d.actions_for(Some("pr-1")).iter().map(|a| (a.key, a.name.as_str())).collect::<Vec<_>>(),
            [('e', "retry")],
            "the warning says what the pane does"
        );
        // a table's against the board's, and a row's own against its table's
        let d = board(json!({"id": "ci", "title": "CI", "actions": [{"key": "e", "name": "refresh"}], "blocks": [
            {"type": "table", "id": "job", "columns": [{"key": "name"}], "actions": [{"key": "e", "name": "retry"}, {"key": "X", "name": "cancel"}], "children": [
                {"type": "tr", "id": "job-1", "cells": {"name": "a"}},
                {"type": "tr", "id": "job-2", "cells": {"name": "b"}, "actions": [{"key": "X", "name": "drop"}]}]}]}));
        assert_eq!(
            action_warnings(&d),
            [
                r#"the key 'e' runs "retry" on job (the block's own action), so the board's "refresh" on the same key cannot be run there"#,
                r#"the key 'X' runs "drop" on job-2 (the block's own action), so the table "job"'s "cancel" on the same key cannot be run there"#,
            ]
        );
        // many rows with the same clash are one line
        let rows: Vec<Value> =
            (1..=6).map(|i| json!({"type": "row", "id": format!("r-{i}"), "text": "t", "actions": [{"key": "e", "name": "retry"}]})).collect();
        let d = board(json!({"id": "ci", "title": "CI", "actions": [{"key": "e", "name": "refresh"}], "blocks": rows}));
        assert_eq!(
            action_warnings(&d),
            [
                r#"the key 'e' runs "retry" on r-1, r-2, r-3 and 3 more (the block's own action), so the board's "refresh" on the same key cannot be run there"#
            ]
        );
    }

    /// One action name on different keys in different lists of the board.
    #[test]
    fn a_name_on_different_keys_across_the_board_is_a_warning() {
        let d = board(json!({"id": "ci", "title": "CI", "actions": [{"key": "u", "name": "refresh"}], "blocks": [
            {"type": "table", "id": "job", "columns": [{"key": "name"}], "actions": [{"key": "e", "name": "retry"}], "children": [{"type": "tr", "id": "job-1", "cells": {"name": "a"}}]},
            {"type": "row", "id": "pr-1", "text": "one", "actions": [{"key": "r", "name": "retry"}]},
            {"type": "row", "id": "pr-2", "text": "two", "actions": [{"key": "r", "name": "retry"}, {"key": "U", "name": "refresh"}]}]}));
        assert_eq!(
            action_warnings(&d),
            [
                r#"the action "refresh" has different keys: 'u' on the board, 'U' on pr-2; each appends the same event ci.refresh, and where two of these lists apply to one block only the nearer one's key works"#,
                r#"the action "retry" has different keys: 'e' on job, 'r' on pr-1 and pr-2; each appends the same event ci.retry, and where two of these lists apply to one block only the nearer one's key works"#,
            ]
        );
    }

    /// A board whose lists agree trips nothing: the same key for the same name at every level,
    /// different keys for different names, and blocks with no actions at all.
    #[test]
    fn a_consistent_board_has_no_action_warnings() {
        let d = board(json!({"id": "ci", "title": "CI", "actions": [{"key": "u", "name": "refresh"}], "blocks": [
            {"type": "table", "id": "job", "columns": [{"key": "name"}], "actions": [{"key": "e", "name": "retry"}, {"key": "u", "name": "refresh"}], "children": [
                {"type": "tr", "id": "job-1", "cells": {"name": "a"}, "actions": [{"key": "e", "name": "retry"}, {"key": "X", "name": "cancel"}]}]},
            {"type": "row", "id": "pr-1", "text": "one", "actions": [{"key": "e", "name": "retry"}]},
            {"type": "text", "id": "note", "text": "plain"}]}));
        assert_eq!(action_warnings(&d), Vec::<String>::new());
        assert_eq!(action_warnings(&doc()), Vec::<String>::new());
        // what is stored unparsed (an old file, edited by hand) warns of nothing and panics on nothing
        let d = board(
            json!({"id": "ci", "title": "CI", "actions": "nonsense", "blocks": [{"type": "row", "id": "a", "text": "t", "actions": [{"key": "toolong", "name": "x"}]}]}),
        );
        assert_eq!(action_warnings(&d), Vec::<String>::new());
    }

    /// `expires` is a field of every kind, an RFC 3339 time as `timer.until` is: the schema
    /// takes it on any block (a write, a set, a whole board), refuses a time that does not
    /// parse and anything that is not text, and lists it once, beside `id`, as every
    /// component's.
    #[test]
    fn expires_is_a_time_every_kind_takes() {
        let at = json!("2026-12-01T10:30:00Z");
        for k in SCHEMA {
            assert!(field_of(k, "expires").is_some(), "{} doesn't take expires", k.name);
            assert_eq!(check_field(k, "expires", &at), Ok(()), "{}", k.name);
            assert!(check_field(k, "expires", &json!(1796119325)).is_err(), "{}: a number passed as a time", k.name);
        }
        let block = |v: Value| -> Block { serde_json::from_value(v).unwrap() };
        let row = |e: Value| block(json!({"type": "row", "id": "r", "text": "host", "expires": e}));
        check_block(&row(at.clone())).unwrap();
        let bad = check_block(&row(json!("tomorrow"))).unwrap_err();
        assert!(bad.contains("r:") && bad.contains("expires") && bad.contains("RFC 3339"), "{bad}");
        // a section and the rows of a table take it too, checked where they stand
        let sec = block(json!({"type": "section", "id": "s", "title": "S", "expires": "2026-12-01T10:30:00+01:00", "children": [
            {"type": "row", "id": "a", "text": "a", "expires": "not a time"}]}));
        assert!(check_block(&sec).unwrap_err().contains("a:"), "a child's bad time is refused");
        let table = json!({"type": "table", "id": "t", "columns": [{"key": "h", "title": "Host"}], "children": [
            {"type": "tr", "id": "t1", "cells": {"h": "db1"}, "expires": "2026-12-01T10:30:00Z"}]});
        check_block(&block(table)).unwrap();
        // `margin set` goes through the same check
        let mut d: Doc = serde_json::from_value(json!({"id": "x", "blocks": [{"type": "row", "id": "r", "text": "host"}]})).unwrap();
        d.apply(&Op::Set { id: "r".into(), field: "expires".into(), value: at }).unwrap();
        assert!(d.apply(&Op::Set { id: "r".into(), field: "expires".into(), value: json!("soon") }).unwrap_err().contains("RFC 3339"));
        assert_eq!(coerce("row", "expires", "2026-12-01T10:30:00Z"), json!("2026-12-01T10:30:00Z"));
        // said once, as every component's (its line; `expires_after` beside it names it too)
        let all = schema_text(None).unwrap();
        assert_eq!(all.matches("\n  expires ").count(), 1, "{all}");
        assert!(schema_text(Some("row")).unwrap().contains("expires"), "a single kind's schema names it too");
        assert_eq!(schema_json(None).unwrap()["common"]["expires"]["type"], "text");
    }

    /// A `graph` holds `node`s, a `node` holds `node`s, and a `node` lives nowhere else, as a
    /// `tr` lives only in a table.
    #[test]
    fn a_graph_holds_nodes_and_a_node_lives_only_in_one() {
        let block = |v: Value| -> Block { serde_json::from_value(v).unwrap() };
        let g = block(json!({"type": "graph", "id": "mods", "empty": "no modules", "children": [
            {"type": "node", "id": "vellum", "text": "vellum", "folded": true, "children": [
                {"type": "node", "id": "color", "text": "color", "note": "RGB"},
                {"type": "node", "id": "style", "text": "style", "uses": ["color"], "tone": "blue", "target": "https://x", "detail": "d"}]},
            {"type": "node", "id": "margin", "text": "margin"}]}));
        check_block(&g).unwrap();
        let lone = check_block(&block(json!({"type": "node", "id": "n", "text": "n"}))).unwrap_err();
        assert!(lone.contains("n:") && lone.contains("inside a graph"), "{lone}");
        let in_sec = block(json!({"type": "section", "id": "s", "title": "S", "children": [{"type": "node", "id": "n", "text": "n"}]}));
        assert!(check_block(&in_sec).unwrap_err().contains("inside a graph"));
        let holds_row = block(json!({"type": "graph", "id": "g", "children": [{"type": "row", "id": "r", "text": "r"}]}));
        let e = check_block(&holds_row).unwrap_err();
        assert!(e.contains("r:") && e.contains("only node"), "{e}");
        let node_holds_row = block(
            json!({"type": "graph", "id": "g", "children": [{"type": "node", "id": "n", "children": [{"type": "row", "id": "r", "text": "r"}]}]}),
        );
        assert!(check_block(&node_holds_row).unwrap_err().contains("only node"));
        // both kinds are listed by margin schema
        assert!(schema_text(Some("graph")).unwrap().contains("empty"));
        assert!(schema_text(Some("node")).unwrap().contains("uses"));
    }

    /// `uses` is a list of text: anything else is refused, and an id that names no node is
    /// not, as `after` ignores an id that names no row.
    #[test]
    fn uses_is_a_list_of_ids_and_a_missing_one_is_not_refused() {
        let block = |v: Value| -> Block { serde_json::from_value(v).unwrap() };
        let g = |uses: Value| block(json!({"type": "graph", "id": "g", "children": [{"type": "node", "id": "a", "uses": uses}]}));
        check_block(&g(json!(["a", "nowhere"]))).unwrap();
        check_block(&g(json!([]))).unwrap();
        let e = check_block(&g(json!("b"))).unwrap_err();
        assert!(e.contains("a:") && e.contains("uses") && e.contains("list of text"), "{e}");
        assert!(check_block(&g(json!([1, 2]))).is_err());
        assert_eq!(coerce("node", "uses", r#"["a","b"]"#), json!(["a", "b"]), "margin set reads a list as JSON");
    }

    // ------------------------------------------------------------ how long a block stays true

    fn at(t: &str) -> f64 {
        crate::util::parse_rfc3339(t).unwrap()
    }

    /// `as_of`, `stale_after` and `expires_after` are fields of every kind, beside `expires`:
    /// `as_of` is an RFC 3339 time or the word `now`; the two lengths are `util::parse_duration`'s
    /// forms, more than 0. Each is listed once, as every component's.
    #[test]
    fn as_of_stale_after_and_expires_after_are_fields_every_kind_takes() {
        for k in SCHEMA {
            for f in ["as_of", "stale_after", "expires_after"] {
                assert!(field_of(k, f).is_some(), "{} doesn't take {f}", k.name);
            }
            assert_eq!(check_field(k, "as_of", &json!("now")), Ok(()), "{}", k.name);
            assert_eq!(check_field(k, "as_of", &json!("2026-12-01T09:20:00Z")), Ok(()), "{}", k.name);
            for f in ["stale_after", "expires_after"] {
                for ok in ["10m", "90s", "2h", "1d"] {
                    assert_eq!(check_field(k, f, &json!(ok)), Ok(()), "{} {f} {ok}", k.name);
                }
            }
        }
        let row = kind("row").unwrap();
        let e = check_field(row, "as_of", &json!("soon")).unwrap_err();
        assert!(e.contains("as_of") && e.contains("RFC 3339") && e.contains("now"), "{e}");
        assert!(check_field(row, "as_of", &json!(1796119325)).is_err(), "a number passed as a time");
        for f in ["stale_after", "expires_after"] {
            for bad in ["0", "0m", "soon", "-5m", "10 minutes"] {
                let e = check_field(row, f, &json!(bad)).unwrap_err();
                assert!(e.contains(f) && e.contains("10m"), "{f} {bad}: {e}");
            }
            assert!(check_field(row, f, &json!(600)).is_err(), "{f}: a number is not a length");
        }
        let all = schema_text(None).unwrap();
        for f in ["as_of", "stale_after", "expires_after"] {
            assert_eq!(all.matches(&format!("\n  {f} ")).count(), 1, "{f}: {all}");
            assert_eq!(schema_json(None).unwrap()["common"][f]["type"], "text");
        }
    }

    /// Each of the three resolves on its own to the nearest value on the block or around it: a
    /// row takes its section's pair, overrides one half, and a table's `tr` takes what its
    /// table inherits. Stale is past `as_of` + `stale_after`, strictly; an `as_of` alone does
    /// nothing; one the pane cannot read is stale at once, with no time.
    #[test]
    fn staleness_follows_the_nearest_as_of_and_length() {
        let d = board(json!({"id": "b", "blocks": [
            {"type": "section", "id": "s", "title": "S", "as_of": "2026-12-01T09:00:00Z", "stale_after": "1h", "children": [
                {"type": "row", "id": "a", "text": "both inherited"},
                {"type": "row", "id": "b", "text": "its own length", "stale_after": "3h"},
                {"type": "row", "id": "c", "text": "its own time", "as_of": "2026-12-01T09:50:00Z"},
                {"type": "table", "id": "t", "columns": [{"key": "h"}], "children": [{"type": "tr", "id": "t1", "cells": {"h": "x"}}]}]},
            {"type": "row", "id": "free", "text": "no clock"},
            {"type": "row", "id": "alone", "text": "an as_of alone", "as_of": "2026-12-01T00:00:00Z"}]}));
        let t0 = at("2026-12-01T09:00:00Z");
        let s = staleness(&d, t0 + 1800.0);
        assert!(s.at.is_empty() && s.sections.is_empty(), "{s:?}");
        assert_eq!(s.next, Some(t0 + 3600.0), "the section and what inherits from it turn first");
        assert!(staleness(&d, t0 + 3600.0).at.is_empty(), "at the moment itself it is not yet stale");
        let s = staleness(&d, t0 + 5400.0);
        let mut ids: Vec<&str> = s.at.keys().map(|k| k.as_str()).collect();
        ids.sort();
        assert_eq!(ids, ["a", "t", "t1"], "{s:?}");
        assert_eq!(s.at["t1"], Some(t0), "a table's row takes the as_of its table inherits");
        assert_eq!(s.next, Some(at("2026-12-01T10:50:00Z")), "c, on its own as_of, turns next, and s with it");
        assert!(!s.sections.contains("s"), "s is as fresh as c, the freshest row in it");
        let s = staleness(&d, at("2026-12-01T10:51:00Z"));
        assert!(s.sections.contains("s"), "its own clock says so");
        // a section with no clock of its own is stale when every child is, and not before
        let d = board(json!({"id": "b", "blocks": [
            {"type": "section", "id": "all", "title": "A", "children": [
                {"type": "row", "id": "x", "text": "x", "as_of": "2026-12-01T09:00:00Z", "stale_after": "5m"},
                {"type": "section", "id": "inner", "title": "I", "as_of": "2026-12-01T09:00:00Z", "stale_after": "5m"}]},
            {"type": "section", "id": "some", "title": "S", "children": [
                {"type": "row", "id": "y", "text": "y", "as_of": "2026-12-01T09:00:00Z", "stale_after": "5m"},
                {"type": "row", "id": "z", "text": "z"}]},
            {"type": "section", "id": "empty", "title": "E"},
            {"type": "row", "id": "bad", "text": "hand-edited", "as_of": "yesterday", "stale_after": "5m"},
            {"type": "row", "id": "none", "text": "no as_of anywhere", "stale_after": "5m"}]}));
        let s = staleness(&d, t0 + 60.0);
        assert_eq!(s.at.get("bad"), Some(&None), "an as_of the pane cannot read is stale at once: {s:?}");
        assert_eq!(s.at.get("none"), Some(&None), "and so is a length with none around it");
        assert!(s.sections.is_empty(), "{s:?}");
        let s = staleness(&d, t0 + 600.0);
        assert!(s.sections.contains("all") && s.sections.contains("inner"), "{s:?}");
        assert!(!s.sections.contains("some") && !s.sections.contains("empty"), "{s:?}");
    }

    /// A container is as fresh as the freshest thing in it: a section's own staleness and its
    /// own `expires_after` count from the latest of its `as_of` and every `as_of` written inside
    /// it, so a writer that refreshes its rows keeps the section open. Its rows still inherit the
    /// section's written `as_of`. (Review 2026-12-18, finding 1: the section folded at 10:15 with
    /// both rows under a minute old, and expired with a row refreshed 30 s earlier.)
    #[test]
    fn a_section_is_as_fresh_as_its_freshest_row() {
        let ag = |expires_after: Option<&str>, st_as_of: &str| {
            let mut s = json!({"type": "section", "id": "ag", "title": "agent a", "as_of": "2026-12-01T10:00:00Z", "stale_after": "10m", "children": [
                {"type": "status", "id": "ci", "text": "CI", "state": "pass", "result": "5/5", "as_of": "2026-12-01T10:14:00Z"},
                {"type": "row", "id": "st", "text": "step 9 of 9", "as_of": st_as_of}]});
            if let Some(l) = expires_after {
                s["expires_after"] = json!(l);
            }
            board(json!({"id": "ag", "blocks": [s]}))
        };
        let d = ag(None, "2026-12-01T10:14:30Z");
        let s = staleness(&d, at("2026-12-01T10:15:00Z"));
        assert!(s.sections.is_empty(), "a section with fresh rows is not stale: {s:?}");
        assert!(!s.at.contains_key("ci") && !s.at.contains_key("st") && !s.at.contains_key("ag"), "{s:?}");
        assert_eq!(s.next, Some(at("2026-12-01T10:24:00Z")), "ci turns first");
        let s = staleness(&d, at("2026-12-01T10:25:00Z"));
        assert!(s.sections.contains("ag"), "once every row is stale it is: {s:?}");
        assert_eq!(s.at["ag"], Some(at("2026-12-01T10:14:30Z")), "its age counts from its freshest row");
        // a row with no as_of of its own still takes the section's written one
        let mut d2 = d.clone();
        d2.blocks[0].children.push(serde_json::from_value(json!({"type": "row", "id": "old", "text": "inherits"})).unwrap());
        let s = staleness(&d2, at("2026-12-01T10:15:00Z"));
        assert_eq!(s.at.get("old"), Some(&Some(at("2026-12-01T10:00:00Z"))), "{s:?}");
        assert!(s.sections.is_empty(), "{s:?}");
        // expires_after on the section counts from its freshest row too
        let d = ag(Some("20m"), "2026-12-01T10:21:00Z");
        assert!(unexpired(&d, at("2026-12-01T10:21:30Z")).is_none(), "a row refreshed 30 s ago keeps its section");
        assert_eq!(next_expiry(&d.blocks, at("2026-12-01T10:21:30Z")), Some(at("2026-12-01T10:34:00Z")), "ci, on its own as_of, goes first");
        let (out, _) = unexpired(&d, at("2026-12-01T10:35:00Z")).unwrap();
        assert_eq!(out.ids(), ["ag", "st"], "the section stays while st is fresh");
        assert_eq!(next_expiry(&out.blocks, at("2026-12-01T10:35:00Z")), Some(at("2026-12-01T10:41:00Z")));
        // an explicit expires on a section stays absolute
        let mut d3 = d.clone();
        d3.blocks[0].f.insert("expires".into(), json!("2026-12-01T10:05:00Z"));
        let (out, _) = unexpired(&d3, at("2026-12-01T10:21:30Z")).unwrap();
        assert!(out.blocks.is_empty(), "{:?}", out.ids());
    }

    /// Rule 3: a `stale_after` or `expires_after` that resolves no `as_of` is refused at write,
    /// with the sentence that teaches `now`: through add, set, replace, and the removal of an
    /// `as_of` a child relied on, and through a whole-document put.
    #[test]
    fn a_length_with_no_as_of_around_it_is_refused() {
        let teaches = |e: &str, id: &str, f: &str| {
            let want = format!(
                "{id}: {f} needs as_of, the time this was last known true, on the block or one around it: an RFC 3339 time, or \"now\" for the moment of this write"
            );
            assert!(e.contains(&want), "{e}");
        };
        let block = |v: Value| -> Block { serde_json::from_value(v).unwrap() };
        let d = board(json!({"id": "b", "blocks": [
            {"type": "section", "id": "s", "title": "S", "as_of": "now", "children": [
                {"type": "row", "id": "r", "text": "x", "stale_after": "10m"}]},
            {"type": "section", "id": "bare", "title": "B"}]}));
        let row = |id: &str, f: &str| block(json!({"type": "row", "id": id, "text": "y", (f): "10m"}));
        let add = |parent: &str, b: Block| Op::Add { parent: Some(parent.into()), block: b, before: None, after: None };
        teaches(&d.clone().apply(&add("bare", row("n", "stale_after"))).unwrap_err(), "n", "stale_after");
        teaches(&d.clone().apply(&add("bare", row("n", "expires_after"))).unwrap_err(), "n", "expires_after");
        d.clone().apply(&add("s", row("n", "stale_after"))).unwrap();
        let set = |id: &str, f: &str, v: Value| Op::Set { id: id.into(), field: f.into(), value: v };
        teaches(&d.clone().apply(&set("bare", "expires_after", json!("1h"))).unwrap_err(), "bare", "expires_after");
        teaches(&d.clone().apply(&set("s", "as_of", Value::Null)).unwrap_err(), "r", "stale_after");
        d.clone().apply(&set("bare", "as_of", json!("2026-12-01T09:00:00Z"))).unwrap();
        let bare_s =
            block(json!({"type": "section", "id": "s", "title": "S", "children": [{"type": "row", "id": "r", "text": "x", "stale_after": "10m"}]}));
        teaches(&d.clone().apply(&Op::Replace { block: bare_s, parent: None }).unwrap_err(), "r", "stale_after");
        let own = block(json!({"type": "row", "id": "top", "text": "t", "as_of": "now", "stale_after": "10m", "expires_after": "1h"}));
        d.clone().apply(&Op::Replace { block: own, parent: None }).unwrap();
        // an as_of alone is accepted and does nothing
        d.clone().apply(&set("bare", "as_of", json!("now"))).unwrap();
        // a whole document
        let st = crate::store::tests::temp_store();
        let whole = board(json!({"id": "w", "blocks": [{"type": "row", "id": "r", "text": "x", "stale_after": "10m"}]}));
        teaches(&st.put(whole, None).unwrap_err(), "r", "stale_after");
        assert!(!st.exists("w"), "nothing was written");
    }

    /// `expires_after` expires a block as `expires` does, at its inherited `as_of` plus the
    /// length; with both, the earlier wins, and `next_expiry` sees it.
    #[test]
    fn a_block_expires_after_its_as_of_plus_expires_after() {
        let d = board(json!({"id": "b", "blocks": [
            {"type": "section", "id": "s", "title": "S", "as_of": "2026-12-01T09:00:00Z", "children": [
                {"type": "row", "id": "a", "text": "a", "expires_after": "30m"},
                {"type": "row", "id": "b", "text": "b", "expires_after": "30m", "expires": "2026-12-01T09:10:00Z"},
                {"type": "row", "id": "c", "text": "c", "expires_after": "1h", "expires": "2026-12-01T09:20:00Z"},
                {"type": "row", "id": "d", "text": "d", "as_of": "2026-12-01T09:40:00Z", "expires_after": "30m"},
                {"type": "table", "id": "t", "expires_after": "15m", "columns": [{"key": "h"}], "children": [{"type": "tr", "id": "t1", "cells": {"h": "x"}}]}]}]}));
        let t0 = at("2026-12-01T09:00:00Z");
        assert_eq!(next_expiry(&d.blocks, t0), Some(t0 + 600.0), "b's own expires is the earlier");
        assert!(unexpired(&d, t0).is_none());
        let (out, lost) = unexpired(&d, t0 + 720.0).unwrap();
        assert!(out.find("b").is_none() && out.find("a").is_some(), "{:?}", out.ids());
        assert_eq!(lost["s"], 1);
        assert_eq!(next_expiry(&out.blocks, t0 + 720.0), Some(t0 + 900.0), "the table, from its section's as_of");
        let (out, lost) = unexpired(&d, t0 + 35.0 * 60.0).unwrap();
        assert_eq!(out.ids(), ["s", "d"], "a, b, c and the table with its row are gone");
        assert_eq!(lost["s"], 4);
        assert_eq!(next_expiry(&out.blocks, t0 + 35.0 * 60.0), Some(t0 + 70.0 * 60.0));
    }

    /// A refresh that only moves `as_of` is no change: the hash leaves it out.
    #[test]
    fn a_hash_ignores_as_of() {
        let row = |as_of: &str, len: &str| -> Block {
            serde_json::from_value(json!({"type": "row", "id": "r", "text": "t", "as_of": as_of, "stale_after": len})).unwrap()
        };
        assert_eq!(row("2026-12-01T09:00:00Z", "10m").hash(), row("2026-12-01T10:00:00Z", "10m").hash());
        assert_ne!(row("2026-12-01T09:00:00Z", "10m").hash(), row("2026-12-01T09:00:00Z", "20m").hash());
    }

    // ------------------------------------------------------------ columns

    fn columns(min: Value, cells: Value) -> Block {
        let mut v = json!({"type": "columns", "id": "cols", "children": cells});
        if !min.is_null() {
            v["min"] = min;
        }
        serde_json::from_value(v).unwrap()
    }

    /// A `columns` block holds cells, any kind of rule 3, and one field, `min`: a number from
    /// 8 to 200, the narrowest a column may be. `margin schema` lists it.
    #[test]
    fn columns_take_cells_and_a_least_width() {
        let cells = json!([
            {"type": "status", "id": "ci", "text": "CI", "state": "pass", "result": "412 ok"},
            {"type": "row", "id": "prs", "glyph": "you", "text": "PRs", "aside": "2 need you"},
            {"type": "timer", "id": "frz", "label": "freeze", "until": "2026-12-01T12:30:00Z"},
            {"type": "section", "id": "run", "title": "Running", "children": [{"type": "row", "id": "r1", "text": "a"}]}]);
        check_block(&columns(Value::Null, cells.clone())).unwrap();
        for ok in [json!(8), json!(18), json!(36), json!(200)] {
            check_block(&columns(ok.clone(), cells.clone())).unwrap_or_else(|e| panic!("min {ok}: {e}"));
        }
        for bad in [json!(7), json!(201), json!(0), json!(-3), json!(18.5)] {
            let e = check_block(&columns(bad.clone(), cells.clone())).unwrap_err();
            assert!(e.contains("cols:") && e.contains("min") && e.contains("8") && e.contains("200"), "min {bad}: {e}");
        }
        assert!(check_block(&columns(json!("18"), cells.clone())).unwrap_err().contains("must be number"));
        check_block(&columns(Value::Null, json!([]))).unwrap();
        let s = schema_text(Some("columns")).unwrap();
        assert!(s.contains("min") && s.contains("36"), "{s}");
    }

    /// `weights`: two whole numbers from 1 to 9, left then right; any other shape is refused
    /// naming the field and the rule, on a whole block and on a `set`. `margin schema columns`
    /// says it; a board past the check (edited by hand) splits as equal columns.
    #[test]
    fn columns_weights_are_two_whole_numbers_from_1_to_9() {
        let with = |w: Value| {
            let mut b = columns(Value::Null, json!([{"type": "row", "id": "a", "text": "a"}, {"type": "row", "id": "b", "text": "b"}]));
            b.f.insert("weights".into(), w);
            b
        };
        for ok in [json!([1, 1]), json!([2, 1]), json!([1, 9]), json!([9, 9]), json!([3.0, 1]), Value::Null] {
            check_block(&with(ok.clone())).unwrap_or_else(|e| panic!("weights {ok}: {e}"));
        }
        for bad in [
            json!(2),
            json!("2,1"),
            json!([2]),
            json!([2, 1, 1]),
            json!([]),
            json!([1.5, 1]),
            json!([0, 1]),
            json!([1, 10]),
            json!([-1, 2]),
            json!(["2", "1"]),
            json!({"left": 2}),
        ] {
            let e = check_block(&with(bad.clone())).unwrap_err();
            assert!(e.starts_with("cols: columns weights") && e.contains("two whole numbers from 1 to 9"), "weights {bad}: {e}");
            assert_eq!(columns_weights(&with(bad.clone())), (1, 1), "{bad}");
        }
        assert_eq!((columns_weights(&with(json!([2, 1]))), columns_weights(&with(Value::Null))), ((2, 1), (1, 1)));
        let mut d: Doc = serde_json::from_value(json!({"id": "b", "title": "t", "blocks": [with(json!([2, 1]))]})).unwrap();
        let e = d.apply(&Op::Set { id: "cols".into(), field: "weights".into(), value: json!([1, 0]) }).unwrap_err();
        assert!(e.contains("weights") && e.contains("1 to 9"), "{e}");
        d.apply(&Op::Set { id: "cols".into(), field: "weights".into(), value: coerce("columns", "weights", "[1,3]") }).unwrap();
        assert_eq!(columns_weights(d.find("cols").unwrap()), (1, 3));
        let s = schema_text(Some("columns")).unwrap();
        assert!(s.contains("weights") && s.contains("[2, 1] stacks sooner than [1, 1]"), "{s}");
    }

    /// Rule 3: a table (and a tabs, a timeline, a diff, a question, a graph, another columns)
    /// is refused anywhere inside `columns`, its kind named, on every path a write takes: a whole
    /// document, an add into the block, an add into a section inside it, a move into it, and a
    /// replace of a section inside it.
    #[test]
    fn a_table_anywhere_inside_columns_is_refused_on_every_write_path() {
        let block = |v: Value| -> Block { serde_json::from_value(v).unwrap() };
        let table = || json!({"type": "table", "id": "tb", "columns": [{"key": "a"}]});
        let refused = [
            table(),
            json!({"type": "tabs", "id": "tb", "children": [{"type": "section", "id": "s9", "title": "x"}]}),
            json!({"type": "timeline", "id": "tb"}),
            json!({"type": "diff", "id": "tb", "path": "a.rs", "text": "-a\n+b"}),
            json!({"type": "question", "id": "tb", "text": "?", "options": ["a", "b"]}),
            json!({"type": "graph", "id": "tb"}),
            json!({"type": "columns", "id": "tb"}),
        ];
        // a whole document: directly a cell, and inside a section that is a cell
        for k in &refused {
            let kind = k["type"].as_str().unwrap();
            let direct = check_block(&columns(Value::Null, json!([k]))).unwrap_err();
            assert!(direct.contains("tb:") && direct.contains(kind) && direct.contains("columns"), "{kind}: {direct}");
            let nested = check_block(&columns(Value::Null, json!([{"type": "section", "id": "s", "title": "S", "children": [k]}]))).unwrap_err();
            assert!(nested.contains(kind) && nested.contains("columns"), "{kind} in a section: {nested}");
        }
        let mut d: Doc = serde_json::from_value(json!({"id": "b", "title": "t", "blocks": [
            {"type": "columns", "id": "cols", "children": [
                {"type": "section", "id": "s", "title": "S", "children": [{"type": "row", "id": "r", "text": "r"}]}]},
            {"type": "section", "id": "out", "title": "Out", "children": [table()]}]}))
        .unwrap();
        d.normalize().unwrap();
        let t = || block(json!({"type": "table", "id": "t2", "columns": [{"key": "a"}]}));
        // add into the block
        let e = d.clone().apply(&Op::Add { parent: Some("cols".into()), block: t(), before: None, after: None }).unwrap_err();
        assert!(e.contains("table") && e.contains("columns"), "{e}");
        // add into a section inside it
        let e = d.clone().apply(&Op::Add { parent: Some("s".into()), block: t(), before: None, after: None }).unwrap_err();
        assert!(e.contains("table") && e.contains("columns"), "{e}");
        // move into it: by parent, and beside a block inside it
        let e = d.clone().apply(&Op::Move { id: "tb".into(), before: None, after: None, parent: Some("s".into()) }).unwrap_err();
        assert!(e.contains("table") && e.contains("columns"), "{e}");
        let e = d.clone().apply(&Op::Move { id: "tb".into(), before: Some("r".into()), after: None, parent: None }).unwrap_err();
        assert!(e.contains("table") && e.contains("columns"), "{e}");
        // replace the section inside it with one that holds a table
        let s = block(json!({"type": "section", "id": "s", "title": "S", "children": [{"type": "table", "id": "t2", "columns": [{"key": "a"}]}]}));
        let e = d.clone().apply(&Op::Replace { block: s, parent: None }).unwrap_err();
        assert!(e.contains("table") && e.contains("columns"), "{e}");
        // a section holding a table moved in whole is refused too; what may be a cell lands
        assert!(d.clone().apply(&Op::Move { id: "out".into(), before: None, after: None, parent: Some("cols".into()) }).is_err());
        d.apply(&Op::Add { parent: Some("s".into()), block: todo("t5"), before: None, after: None }).unwrap();
    }

    /// Rule 11: a cell that expires is counted on the nearest section around its `columns`
    /// block, which has no header to say so.
    #[test]
    fn a_cell_that_expires_is_counted_on_the_section_around_its_columns() {
        let d: Doc = serde_json::from_value(json!({"id": "b", "title": "t", "blocks": [
            {"type": "section", "id": "s", "title": "S", "children": [
                {"type": "columns", "id": "cols", "children": [
                    {"type": "row", "id": "a", "text": "a", "expires": "2026-12-01T09:00:00Z"},
                    {"type": "row", "id": "b", "text": "b"}]}]}]}))
        .unwrap();
        let (out, lost) = unexpired(&d, at("2026-12-01T10:00:00Z")).unwrap();
        assert_eq!(out.ids(), ["s", "cols", "b"]);
        assert_eq!(lost.get("s"), Some(&1), "{lost:?}");
        assert!(!lost.contains_key("cols"));
    }
}
