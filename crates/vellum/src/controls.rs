//! Form controls: a text field, a text area, a toggle, a slider, a choice with "other…", and a
//! form of labelled controls with a focus order.
//!
//! Each control is a pure state machine and a drawing of its state:
//!
//! - `handle(&mut self, &Event, now) -> Reply` takes one [`input::Event`](crate::input::Event)
//!   and says what became of it: [`Reply::Consumed`] (the control used it), [`Reply::Submit`]
//!   and [`Reply::Cancel`] (Enter and Esc, for the owner to act on), or [`Reply::Ignored`]
//!   (not this control's key: the owner may give it another meaning).
//! - a function of the same name as the control (`text_field`, `form`, …) draws the state
//!   into a rectangle, by the crate's conventions: inside its clip, every cell on a ground it
//!   was given, exactly its rectangle's width, no panic at any size.
//!
//! Nothing here reads a clock, runs a loop or knows where events come from, so a test drives
//! a control with a list of events and snapshots the result.
//!
//! The terminal's own cursor stays hidden: a control paints its cursor into the grid (a block
//! while it has the focus, an underline while it does not), and its drawing returns the cell,
//! for an owner that wants the terminal's cursor there too.
//!
//! A control that scrolls (a field sideways, an area down) keeps its place in its state and
//! needs to know its size to keep the cursor in view: tell it with `set_width` / `set_size`
//! whenever the layout changes. A drawing at another size than the state was told still shows
//! the cursor; only where the view starts may differ from what a `handle` at that size gives.

use crate::color::{Palette, Rgb};
use crate::edit::{binding, offset_at, row_of, wrap_lines, Edit, Editor};
use crate::grid::Grid;
use crate::input::{Event, Key, Mods};
use crate::layout::Rect;
use crate::style::{Style, Underline};
use crate::text::{grapheme_width, truncate, width};
use unicode_segmentation::UnicodeSegmentation;

/// What became of an event a control was handed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// Not a key of this control; its state is unchanged.
    Ignored,
    /// Used: the state may have changed.
    Consumed,
    /// Enter: the owner takes the value.
    Submit,
    /// Esc: the owner leaves the control.
    Cancel,
}

/// The colours controls draw with.
#[derive(Clone, Debug, PartialEq)]
pub struct ControlTheme {
    /// Typed text, a chosen option, the focused label.
    pub text: Rgb,
    /// A placeholder, an option not chosen, a label, a track, the scroll marks.
    pub dim: Rgb,
    /// The cursor block.
    pub cursor: Rgb,
    /// What is set: a lit toggle, a slider's knob, a chosen radio, the submit button.
    pub accent: Rgb,
    /// The ground under selected text.
    pub selection: Rgb,
    /// A validation message.
    pub error: Rgb,
    /// The ground of a text well inside a form or a choice.
    pub well: Rgb,
}

impl ControlTheme {
    /// The default look on palette `p`.
    pub fn new(p: &Palette) -> ControlTheme {
        ControlTheme { text: p.fg, dim: p.grey1, cursor: p.fg, accent: p.purple, selection: p.bg_visual, error: p.red, well: p.bg2 }
    }
}

/// Whether a control has the keyboard, which decides its cursor and what is lit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    /// Keys go to another control: no cursor.
    Off,
    /// Keys would come here, but its owner does not have the keyboard (the terminal lost the
    /// focus): the cursor is an underline, as a terminal hollows its own.
    Resting,
    /// Keys come here: the cursor is a block.
    On,
}

/// How a control is drawn this frame.
#[derive(Clone, Copy, Debug)]
pub struct Opts<'a> {
    pub theme: &'a ControlTheme,
    /// The ground every cell of the control is on.
    pub ground: Rgb,
    /// Whether the control has the keyboard: its cursor, and what is lit.
    pub focus: Focus,
}

fn plain(m: &Mods) -> bool {
    !m.ctrl && !m.alt
}

/// The grapheme boundaries of a string, the end included: the byte offset of each and the
/// cell column it starts at.
struct Cols {
    at: Vec<usize>,
    x: Vec<usize>,
}

impl Cols {
    fn of(s: &str) -> Cols {
        let (mut at, mut x, mut col) = (Vec::new(), Vec::new(), 0);
        for (i, g) in s.grapheme_indices(true) {
            at.push(i);
            x.push(col);
            col += grapheme_width(g);
        }
        at.push(s.len());
        x.push(col);
        Cols { at, x }
    }
    /// The last boundary at or before byte `at`.
    fn index(&self, at: usize) -> usize {
        self.at.partition_point(|a| *a <= at).saturating_sub(1)
    }
    fn last(&self) -> usize {
        self.at.len() - 1
    }
    /// The cells the grapheme at boundary `i` takes as a cursor: 1 at the end and on a
    /// zero-width grapheme.
    fn cursor_width(&self, i: usize) -> usize {
        if i < self.last() {
            (self.x[i + 1] - self.x[i]).clamp(1, 2)
        } else {
            1
        }
    }
}

/// Where a one-line view `w` cells wide starts so that the cursor's cell shows: the boundary
/// index nearest to `scroll` (a byte offset, where the view started before) that does.
fn view_start(c: &Cols, cursor: usize, scroll: usize, w: usize) -> usize {
    let (w, n, cw) = (w.max(1), c.last(), c.cursor_width(cursor));
    // the leftmost start that still shows the cursor's cell
    let mut lo = cursor;
    while lo > 0 && c.x[cursor] - c.x[lo - 1] + cw <= w {
        lo -= 1;
    }
    // the start that shows the whole tail and the cell after it: no further right than that,
    // so deleting at the end brings text back into view instead of leaving the field empty
    let mut tail = n;
    while tail > 0 && c.x[n] - c.x[tail - 1] < w {
        tail -= 1;
    }
    let mut s = c.index(scroll);
    // a view that would start at the cursor starts one grapheme before it, for context
    if s >= cursor {
        s = cursor.saturating_sub(1);
    }
    s.clamp(lo, tail.max(lo))
}

/// Paint the cursor over the `cw` cells at (x, y) that are inside `own`, as `o.focus` says: a
/// block, an underline, or nothing. Returns the cell when a cursor is painted there.
fn paint_cursor(g: &mut Grid, x: u16, y: u16, cw: u16, own: Rect, o: &Opts) -> Option<(u16, u16)> {
    let cells = Rect::new(x, y, cw, 1).intersect(own).intersect(g.area());
    if cells.is_empty() {
        return None;
    }
    for cx in cells.x..cells.right() {
        let Some(cell) = g.get_mut(cx, y) else { continue };
        match o.focus {
            Focus::On => cell.style = Style { fg: Some(o.ground), bg: Some(o.theme.cursor), ..Style::default() },
            Focus::Resting => cell.style = cell.style.underline(Underline::Single, Some(o.theme.dim)),
            Focus::Off => return None,
        }
    }
    Some((cells.x, y))
}

/// A column offset inside a rectangle as a grid x: past `u16` it saturates, off any grid.
fn col(x0: u16, dx: usize) -> u16 {
    x0.saturating_add(dx.min(u16::MAX as usize) as u16)
}

// ---------------------------------------------------------------------------------------------
// text field

/// One line of text. `Enter` submits, `Esc` cancels, the rest is [`binding`]'s table.
#[derive(Clone, Debug, PartialEq)]
pub struct TextField {
    pub editor: Editor,
    /// Shown, dim, while the field is empty.
    pub placeholder: String,
    /// The first visible byte, as of the last `handle` or `set_width`.
    scroll: usize,
    width: u16,
}

impl Default for TextField {
    fn default() -> TextField {
        TextField { editor: Editor::line(), placeholder: String::new(), scroll: 0, width: u16::MAX }
    }
}

impl TextField {
    pub fn new() -> TextField {
        TextField::default()
    }
    pub fn with_placeholder(mut self, p: &str) -> TextField {
        self.placeholder = p.into();
        self
    }
    pub fn with_max_len(mut self, n: usize) -> TextField {
        self.editor = self.editor.with_max_len(n);
        self
    }
    pub fn with_text(mut self, t: &str) -> TextField {
        self.editor.set_text(t);
        self
    }
    pub fn text(&self) -> &str {
        self.editor.text()
    }

    /// The width the field is drawn at, so the cursor stays in view as it moves.
    pub fn set_width(&mut self, w: u16) {
        self.width = w;
        self.keep_in_view();
    }

    fn keep_in_view(&mut self) {
        let c = Cols::of(self.editor.text());
        self.scroll = c.at[view_start(&c, c.index(self.editor.cursor()), self.scroll, self.width as usize)];
    }

    pub fn handle(&mut self, ev: &Event, _now: f64) -> Reply {
        let reply = match ev {
            Event::Key(Key::Enter, _) => Reply::Submit,
            Event::Key(Key::Esc, _) => Reply::Cancel,
            Event::Key(k, m) => match binding(*k, *m) {
                Some(e) => {
                    self.editor.apply(&e);
                    Reply::Consumed
                }
                None => Reply::Ignored,
            },
            Event::Paste(s) => {
                self.editor.apply(&Edit::Insert(s.clone()));
                Reply::Consumed
            }
            _ => Reply::Ignored,
        };
        self.keep_in_view();
        reply
    }
}

/// Draw a text field on the first row of `r`, `r.w` cells wide. Text wider than the field
/// scrolls sideways with the cursor, and a dim `…` at an edge says there is more that way.
/// Returns the cursor's cell.
pub fn text_field(g: &mut Grid, r: Rect, f: &TextField, o: &Opts, clip: Rect) -> Option<(u16, u16)> {
    let own = Rect::new(r.x, r.y, r.w, r.h.min(1)).intersect(clip);
    g.fill(own, Style::default().on(o.ground));
    if own.is_empty() {
        return None;
    }
    let (t, w) = (f.editor.text(), r.w as usize);
    let c = Cols::of(t);
    let cursor = c.index(f.editor.cursor());
    let s = view_start(&c, cursor, f.scroll, w);
    let text = Style::fg(o.theme.text).on(o.ground);
    let dim = Style::fg(o.theme.dim).on(o.ground);
    if t.is_empty() {
        g.put_clipped(r.x, r.y, &truncate(&f.placeholder, w), dim.italic(), own);
    }
    let sel = f.editor.selection().unwrap_or(0..0);
    for i in s..c.last() {
        let x = c.x[i] - c.x[s];
        if x >= w {
            break;
        }
        let st = if sel.contains(&c.at[i]) { text.on(o.theme.selection) } else { text };
        g.put_clipped(col(r.x, x), r.y, &t[c.at[i]..c.at[i + 1]], st, own);
    }
    let (cx, cw) = (c.x[cursor] - c.x[s], c.cursor_width(cursor));
    // more text either way: a mark in the edge cell, unless the cursor is on it
    if s > 0 && cx > 0 {
        g.put_clipped(r.x, r.y, "…", dim, own);
    }
    if c.x[c.last()] - c.x[s] > w && cx + cw < w {
        g.put_clipped(col(r.x, w - 1), r.y, "…", dim, own);
    }
    paint_cursor(g, col(r.x, cx), r.y, cw as u16, own, o)
}

// ---------------------------------------------------------------------------------------------
// text area

/// What a plain `Enter` does in a text area; `Alt-Enter` does the other. `Shift-Enter` and `C-j`
/// always break the line, so neither can send by accident. That is the key as it arrives: a
/// terminal sends for Shift-Enter what its config says, which may be Enter's byte or
/// Alt-Enter's (below).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EnterKey {
    /// Enter breaks the line and Alt-Enter submits: an editor. The default (sulin, 2026-12-16:
    /// Enter is a new line and a key combination sends, "ok alt enter it is"). Why Alt and not
    /// Ctrl: a terminal sends Ctrl-Enter as Enter's own byte unless it speaks the kitty keyboard
    /// protocol, so there Ctrl-Enter could only ever start a line (read 2026-12-16:
    /// `input::Parser` decodes CR as a plain Enter and `CSI 13;5u` as Ctrl-Enter), while
    /// Alt-Enter is `ESC CR` or `CSI 13;3u`, told from Enter either way. Ctrl-Enter is treated
    /// as Enter. A terminal whose config binds Shift-Enter to `ESC CR` makes it an Alt-Enter
    /// before any app sees it (ran 2026-12-16, a Ghostty config with
    /// `keybind = shift+enter=text:\x1b\r`): there Shift-Enter submits. The decoding is pinned
    /// by `enter_and_its_combinations_as_terminals_send_them` in `input.rs` (`ESC CR` is
    /// Alt-Enter). In a terminal without such a mapping Shift-Enter is whatever it sends: CR, a
    /// plain Enter, or `CSI 13;2u` with the kitty keyboard flag on, and either breaks the line
    /// here.
    #[default]
    Newline,
    /// Enter submits and Alt-Enter breaks the line: a chat box.
    Submit,
}

/// Many lines of text, soft-wrapped, scrolling with the cursor. Beyond [`binding`]'s table:
/// `↑` `↓` (`C-p` `C-n`) move by a row of the wrapped text and keep their column, `PageUp`
/// `PageDown` by a screen, `Enter` (`Shift-Enter`, `C-j`) breaks the line and `Alt-Enter`
/// submits, unless [`TextArea::enter`] swaps the two. A paste keeps its line breaks.
#[derive(Clone, Debug, PartialEq)]
pub struct TextArea {
    pub editor: Editor,
    pub placeholder: String,
    pub enter: EnterKey,
    /// The rows it asks for in a form.
    pub rows: u16,
    /// The first visible row of the wrapped text.
    top: usize,
    size: (u16, u16),
    /// The column vertical moves aim for, while they go on.
    aim: Option<usize>,
}

impl Default for TextArea {
    fn default() -> TextArea {
        TextArea {
            editor: Editor::lines(),
            placeholder: String::new(),
            enter: EnterKey::default(),
            rows: 3,
            top: 0,
            size: (u16::MAX, u16::MAX),
            aim: None,
        }
    }
}

/// The cells text wraps at in an area `w` wide: the last column is kept for the cursor at the
/// end of a full line.
fn wrap_width(w: u16) -> usize {
    (w as usize).saturating_sub(1).max(1)
}

/// The first row to show so that `row` is among the `h` visible ones, moving as little as
/// possible from `top`, and never past the end while rows above are hidden.
fn view_top(top: usize, row: usize, rows: usize, h: usize) -> usize {
    let h = h.max(1);
    top.min(row).max((row + 1).saturating_sub(h)).min(rows.saturating_sub(h))
}

impl TextArea {
    pub fn new() -> TextArea {
        TextArea::default()
    }
    pub fn with_placeholder(mut self, p: &str) -> TextArea {
        self.placeholder = p.into();
        self
    }
    pub fn with_max_len(mut self, n: usize) -> TextArea {
        self.editor = self.editor.with_max_len(n);
        self
    }
    pub fn with_text(mut self, t: &str) -> TextArea {
        self.editor.set_text(t);
        self
    }
    pub fn with_rows(mut self, rows: u16) -> TextArea {
        self.rows = rows.max(1);
        self
    }
    pub fn text(&self) -> &str {
        self.editor.text()
    }

    /// The size the area is drawn at, so vertical moves follow the wrapped rows and the
    /// cursor stays in view.
    pub fn set_size(&mut self, w: u16, h: u16) {
        self.size = (w, h);
        self.keep_in_view();
    }

    fn keep_in_view(&mut self) {
        let lines = wrap_lines(self.editor.text(), wrap_width(self.size.0));
        self.top = view_top(self.top, row_of(&lines, self.editor.cursor()), lines.len(), self.size.1 as usize);
    }

    /// Move the cursor `by` rows of the wrapped text, keeping its column. Past the first row
    /// it goes to the start of the text, past the last to the end.
    fn vertical(&mut self, by: isize, select: bool) {
        let t = self.editor.text();
        let lines = wrap_lines(t, wrap_width(self.size.0));
        let row = row_of(&lines, self.editor.cursor());
        let aim = self.aim.unwrap_or_else(|| width(&t[lines[row].range.start..self.editor.cursor()]));
        let to = match row.checked_add_signed(by) {
            None => 0,
            Some(r) if r >= lines.len() => t.len(),
            Some(r) => {
                let l = &lines[r];
                let at = offset_at(t, l, aim);
                // the end of a soft-wrapped row is the start of the next one: stop a grapheme short
                let last = t[l.range.clone()].graphemes(true).next_back().map_or(0, str::len);
                if !l.hard_end && at == l.range.end {
                    at - last
                } else {
                    at
                }
            }
        };
        self.editor.set_cursor(to, select);
        self.aim = Some(aim);
    }

    pub fn handle(&mut self, ev: &Event, _now: f64) -> Reply {
        let page = (self.size.1 as isize).clamp(1, 1000);
        let mut vertical = false;
        let reply = match ev {
            Event::Key(Key::Esc, _) => Reply::Cancel,
            Event::Key(Key::Enter, m) if !m.shift && (self.enter == EnterKey::Submit) != m.alt => Reply::Submit,
            Event::Key(Key::Enter, _) | Event::Key(Key::Char('j'), Mods { ctrl: true, alt: false, .. }) => {
                self.editor.apply(&Edit::Insert("\n".into()));
                Reply::Consumed
            }
            Event::Key(k, m) => {
                let by = match (k, m.ctrl && !m.alt) {
                    (Key::Up, _) | (Key::Char('p'), true) => Some(-1),
                    (Key::Down, _) | (Key::Char('n'), true) => Some(1),
                    (Key::PageUp, _) => Some(-page),
                    (Key::PageDown, _) => Some(page),
                    _ => None,
                };
                match (by, binding(*k, *m)) {
                    (Some(by), _) => {
                        self.vertical(by, m.shift);
                        vertical = true;
                        Reply::Consumed
                    }
                    (None, Some(e)) => {
                        self.editor.apply(&e);
                        Reply::Consumed
                    }
                    (None, None) => Reply::Ignored,
                }
            }
            Event::Paste(s) => {
                self.editor.apply(&Edit::Insert(s.clone()));
                Reply::Consumed
            }
            _ => Reply::Ignored,
        };
        if !vertical && reply != Reply::Ignored {
            self.aim = None;
        }
        self.keep_in_view();
        reply
    }
}

/// Draw a text area filling `r`: the text soft-wrapped one column short of `r.w` (the last
/// column is the cursor's at the end of a full line; blanks that hang past it are not drawn),
/// scrolled so the cursor's row shows, with a dim `↑` `↓` in the last column while rows are
/// hidden that way. Returns the cursor's cell.
pub fn text_area(g: &mut Grid, r: Rect, a: &TextArea, o: &Opts, clip: Rect) -> Option<(u16, u16)> {
    let own = r.intersect(clip);
    g.fill(own, Style::default().on(o.ground));
    if own.is_empty() {
        return None;
    }
    let (t, w, h) = (a.editor.text(), r.w as usize, r.h as usize);
    let lines = wrap_lines(t, wrap_width(r.w));
    let cursor = a.editor.cursor();
    let crow = row_of(&lines, cursor);
    let top = view_top(a.top, crow, lines.len(), h);
    let text = Style::fg(o.theme.text).on(o.ground);
    let dim = Style::fg(o.theme.dim).on(o.ground);
    if t.is_empty() {
        g.put_clipped(r.x, r.y, &truncate(&a.placeholder, w), dim.italic(), own);
    }
    let sel = a.editor.selection().unwrap_or(0..0);
    let row_y = |row: usize| r.y.saturating_add((row - top).min(u16::MAX as usize) as u16);
    for (row, l) in lines.iter().enumerate().skip(top).take(h) {
        let mut x = 0;
        for (i, gr) in t[l.range.clone()].grapheme_indices(true) {
            if x >= w {
                break;
            }
            let st = if sel.contains(&(l.range.start + i)) { text.on(o.theme.selection) } else { text };
            g.put_clipped(col(r.x, x), row_y(row), gr, st, own);
            x += grapheme_width(gr);
        }
    }
    let l = &lines[crow];
    let cx = width(&t[l.range.start..cursor.clamp(l.range.start, l.range.end)]).min(w.saturating_sub(1));
    let cw = t[cursor.min(t.len())..l.range.end.max(cursor.min(t.len()))].graphemes(true).next().map_or(1, |g| grapheme_width(g).clamp(1, 2));
    let (cy, edge) = (row_y(crow), col(r.x, w.saturating_sub(1)));
    let at_edge = |y: u16| y == cy && cx + cw >= w;
    if top > 0 && !at_edge(r.y) {
        g.put_clipped(edge, r.y, "↑", dim, own);
    }
    let bottom = row_y(top + h.saturating_sub(1));
    if top + h < lines.len() && !at_edge(bottom) {
        g.put_clipped(edge, bottom, "↓", dim, own);
    }
    paint_cursor(g, col(r.x, cx), cy, cw as u16, own, o)
}

// ---------------------------------------------------------------------------------------------
// toggle

/// On or off. `Space` flips it; `←` `h` `n` turn it off and `→` `l` `y` on.
#[derive(Clone, Debug, PartialEq)]
pub struct Toggle {
    pub on: bool,
    pub off_label: String,
    pub on_label: String,
}

impl Default for Toggle {
    fn default() -> Toggle {
        Toggle { on: false, off_label: "off".into(), on_label: "on".into() }
    }
}

impl Toggle {
    pub fn new(on: bool) -> Toggle {
        Toggle { on, ..Toggle::default() }
    }
    pub fn with_labels(mut self, off: &str, on: &str) -> Toggle {
        (self.off_label, self.on_label) = (off.into(), on.into());
        self
    }

    pub fn handle(&mut self, ev: &Event, _now: f64) -> Reply {
        let Event::Key(k, m) = ev else { return Reply::Ignored };
        match k {
            Key::Enter => return Reply::Submit,
            Key::Esc => return Reply::Cancel,
            Key::Char(' ') if plain(m) => self.on = !self.on,
            Key::Left | Key::Char('h' | 'n') if plain(m) => self.on = false,
            Key::Right | Key::Char('l' | 'y') if plain(m) => self.on = true,
            _ => return Reply::Ignored,
        }
        Reply::Consumed
    }
}

/// Draw a toggle on the first row of `r`: a three-cell switch, its knob at the right and lit
/// when on, then the label of its state. With the keyboard ([`Focus::On`]) the switch is
/// underlined and the label bold: the line is on the switch because a toggle cut to its switch,
/// or to part of it, has no label left to show the focus.
pub fn toggle(g: &mut Grid, r: Rect, t: &Toggle, o: &Opts, clip: Rect) {
    let own = Rect::new(r.x, r.y, r.w, r.h.min(1)).intersect(clip);
    g.fill(own, Style::default().on(o.ground));
    let dim = Style::fg(o.theme.dim).on(o.ground);
    let focused = |st: Style| if o.focus == Focus::On { st.underline(Underline::Single, None) } else { st };
    let knob = focused(Style::fg(if t.on { o.theme.accent } else { o.theme.dim }).on(o.ground));
    let x = if t.on {
        let x = g.put_clipped(r.x, r.y, "━━", knob, own);
        g.put_clipped(x, r.y, "●", knob, own)
    } else {
        let x = g.put_clipped(r.x, r.y, "●", knob, own);
        g.put_clipped(x, r.y, "━━", focused(dim), own)
    };
    let label = if t.on { &t.on_label } else { &t.off_label };
    let st = if t.on { Style::fg(o.theme.text).on(o.ground) } else { dim };
    g.put_clipped(x.saturating_add(1), r.y, &truncate(label, (r.w as usize).saturating_sub(4)), st.bold_if(o.focus == Focus::On), own);
}

// ---------------------------------------------------------------------------------------------
// slider

/// A number between two bounds, moved a step at a time: `←` `→` (`h` `l`, `-` `+`) one step,
/// with Shift or `PageDown` `PageUp` ten, `Home` `End` to the bounds.
///
/// The fields are plain numbers a caller may set to anything; what the slider shows and
/// returns is [`Slider::value`], always a multiple of the step from `min`, inside the bounds.
#[derive(Clone, Debug, PartialEq)]
pub struct Slider {
    pub at: f64,
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

impl Slider {
    pub fn new(min: f64, max: f64, step: f64, at: f64) -> Slider {
        Slider { at, min, max, step }
    }

    /// The bounds and step as used: finite, `min` no higher than `max`, a step above zero.
    /// Bounds that are equal leave one value.
    fn range(&self) -> (f64, f64, f64) {
        let fin = |v: f64, or: f64| if v.is_finite() { v } else { or };
        let (a, b) = (fin(self.min, 0.0), fin(self.max, 1.0));
        let (min, max) = if a <= b { (a, b) } else { (b, a) };
        let above_zero = |s: f64| s.is_finite() && s > 0.0;
        let step = [self.step, (max - min) / 10.0].into_iter().find(|s| above_zero(*s)).unwrap_or(1.0);
        (min, max, step)
    }

    /// The value: `at` moved to the nearest step and into the bounds.
    pub fn value(&self) -> f64 {
        let (min, max, step) = self.range();
        let at = if self.at.is_finite() { self.at } else { min };
        // a step too fine for the span overflows on the way: the value as it stands, then
        let stepped = min + ((at - min) / step).round() * step;
        if stepped.is_finite() { stepped } else { at }.clamp(min, max)
    }

    /// The value as text, with the decimals the step has (none for a whole step, six at most).
    pub fn label(&self) -> String {
        self.format(self.value())
    }

    fn format(&self, v: f64) -> String {
        let step = format!("{}", self.range().2);
        let decimals = step.split_once('.').map_or(0, |(_, d)| d.len().min(6));
        format!("{v:.decimals$}")
    }

    fn nudge(&mut self, steps: f64) {
        let (min, max, step) = self.range();
        self.at = (self.value() + steps * step).clamp(min, max);
        self.at = self.value();
    }

    pub fn handle(&mut self, ev: &Event, _now: f64) -> Reply {
        let Event::Key(k, m) = ev else { return Reply::Ignored };
        let (min, max, _) = self.range();
        let big = if m.shift { 10.0 } else { 1.0 };
        match k {
            Key::Enter => return Reply::Submit,
            Key::Esc => return Reply::Cancel,
            Key::Left if plain(m) => self.nudge(-big),
            Key::Right if plain(m) => self.nudge(big),
            Key::Char('h' | '-') if plain(m) => self.nudge(-1.0),
            Key::Char('l' | '+' | '=') if plain(m) => self.nudge(1.0),
            Key::PageDown => self.nudge(-10.0),
            Key::PageUp => self.nudge(10.0),
            Key::Home => self.at = min,
            Key::End => self.at = max,
            _ => return Reply::Ignored,
        }
        Reply::Consumed
    }
}

/// Draw a slider on the first row of `r`: a track with its knob, then the value, right-aligned
/// in a slot as wide as the widest bound. Narrower than a three-cell track and the value, it
/// is the value alone.
pub fn slider(g: &mut Grid, r: Rect, s: &Slider, o: &Opts, clip: Rect) {
    let own = Rect::new(r.x, r.y, r.w, r.h.min(1)).intersect(clip);
    g.fill(own, Style::default().on(o.ground));
    let (min, max, _) = s.range();
    let label = s.label();
    let slot = width(&s.format(min)).max(width(&s.format(max)));
    let w = r.w as usize;
    let value = Style::fg(o.theme.text).on(o.ground).bold_if(o.focus == Focus::On);
    if w < slot + 4 {
        g.put_clipped(r.x, r.y, &truncate(&label, w), value, own);
        return;
    }
    let track = w - slot - 1;
    let frac = ((s.value() - min) / (max - min)).clamp(0.0, 1.0);
    let knob = (frac * (track - 1) as f64).round() as usize;
    let lit = Style::fg(o.theme.accent).on(o.ground);
    let dim = Style::fg(o.theme.dim).on(o.ground);
    for i in 0..track {
        let (glyph, st) = match i.cmp(&knob) {
            std::cmp::Ordering::Less => ("━", lit),
            std::cmp::Ordering::Equal => ("●", lit),
            std::cmp::Ordering::Greater => ("─", dim),
        };
        g.put_clipped(col(r.x, i), r.y, glyph, st, own);
    }
    g.put_clipped(col(r.x, w - width(&label)), r.y, &label, value, own);
}

// ---------------------------------------------------------------------------------------------
// choice

/// One of a list of options, a row each, and optionally "other…": a last row that opens a
/// text field for an answer the list does not hold.
///
/// `↑` `↓` (`k` `j`) move the choice and `1`-`9` pick by number. Landing on "other…" puts the
/// keys in its field; there `↑` or `Esc` leaves the field (a second `Esc` cancels).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    pub options: Vec<String>,
    /// The "other…" field, when the choice offers one.
    pub other: Option<TextField>,
    /// The chosen row: an index into `options`, or `options.len()` for "other…".
    chosen: Option<usize>,
    /// The keys go to the other field.
    typing: bool,
}

impl Choice {
    pub fn new<S: AsRef<str>>(options: &[S]) -> Choice {
        Choice { options: options.iter().map(|o| o.as_ref().to_string()).collect(), ..Choice::default() }
    }
    /// Offer "other…", with `placeholder` in its field.
    pub fn with_other(mut self, placeholder: &str) -> Choice {
        self.other = Some(TextField::new().with_placeholder(placeholder));
        self
    }
    /// Start with the option that reads `value` chosen; a value no option holds goes into the
    /// other field when there is one.
    pub fn with_value(mut self, value: &str) -> Choice {
        match (self.options.iter().position(|o| o == value), &mut self.other) {
            (Some(i), _) => self.chosen = Some(i),
            (None, Some(f)) if !value.is_empty() => {
                f.editor.set_text(value);
                self.chosen = Some(self.options.len());
            }
            _ => {}
        }
        self
    }

    /// Rows it draws: one an option, one for "other…".
    pub fn rows(&self) -> u16 {
        (self.options.len() + self.other.is_some() as usize).min(u16::MAX as usize) as u16
    }

    /// The chosen row, when it is one that exists.
    pub fn chosen(&self) -> Option<usize> {
        self.chosen.filter(|i| *i < self.rows() as usize)
    }

    fn on_other(&self) -> bool {
        self.other.is_some() && self.chosen == Some(self.options.len())
    }

    /// The answer: the chosen option's text, or what the other field holds. `None` while
    /// nothing is chosen, or "other…" is and its field is blank.
    pub fn value(&self) -> Option<&str> {
        let i = self.chosen()?;
        match (self.options.get(i), &self.other) {
            (Some(o), _) => Some(o),
            (None, Some(f)) => Some(f.text()).filter(|t| !t.trim().is_empty()),
            (None, None) => None,
        }
    }

    /// Choose row `i` (the last row at most); on "other…" the keys go to its field.
    pub fn choose(&mut self, i: usize) {
        let n = self.rows() as usize;
        if n > 0 {
            self.chosen = Some(i.min(n - 1));
            self.typing = self.on_other();
        }
    }

    /// The width the choice is drawn at (its other field is two cells narrower).
    pub fn set_width(&mut self, w: u16) {
        if let Some(f) = &mut self.other {
            f.set_width(w.saturating_sub(2));
        }
    }

    pub fn handle(&mut self, ev: &Event, now: f64) -> Reply {
        let n = self.rows() as usize;
        let at = self.chosen();
        if self.typing && self.on_other() {
            return match ev {
                Event::Key(Key::Esc, _) => {
                    self.typing = false;
                    Reply::Consumed
                }
                Event::Key(Key::Up, m) if plain(m) && n > 1 => {
                    self.choose(n - 2);
                    Reply::Consumed
                }
                // the last row: the owner may move on
                Event::Key(Key::Down, m) if plain(m) => Reply::Ignored,
                _ => self.other.as_mut().map_or(Reply::Ignored, |f| f.handle(ev, now)),
            };
        }
        match ev {
            Event::Key(Key::Esc, _) => Reply::Cancel,
            Event::Key(Key::Enter | Key::Char(' '), m) if plain(m) && self.on_other() => {
                self.typing = true;
                Reply::Consumed
            }
            Event::Key(Key::Enter, _) => Reply::Submit,
            Event::Key(Key::Up | Key::Char('k'), m) if plain(m) => match at {
                Some(i) if i > 0 => {
                    self.choose(i - 1);
                    Reply::Consumed
                }
                _ => Reply::Ignored,
            },
            Event::Key(Key::Down | Key::Char('j'), m) if plain(m) => match at {
                Some(i) if i + 1 >= n => Reply::Ignored,
                _ if n == 0 => Reply::Ignored,
                Some(i) => {
                    self.choose(i + 1);
                    Reply::Consumed
                }
                None => {
                    self.choose(0);
                    Reply::Consumed
                }
            },
            Event::Key(Key::Char(c @ '1'..='9'), m) if plain(m) && (*c as usize - '1' as usize) < n => {
                self.choose(*c as usize - '1' as usize);
                Reply::Consumed
            }
            _ => Reply::Ignored,
        }
    }
}

/// Draw a choice from the top of `r`, a row an option: a radio and the option's text, the
/// chosen one lit. Focused with nothing chosen, the first row is lit with its radio hollow. The chosen "other…" row is a radio and its text field, on the theme's well.
/// Returns the cursor's cell while the other field shows one.
pub fn choice(g: &mut Grid, r: Rect, c: &Choice, o: &Opts, clip: Rect) -> Option<(u16, u16)> {
    let own = Rect::new(r.x, r.y, r.w, r.h.min(c.rows())).intersect(clip);
    g.fill(own, Style::default().on(o.ground));
    let dim = Style::fg(o.theme.dim).on(o.ground);
    let room = (r.w as usize).saturating_sub(2);
    let mut cursor = None;
    for row in 0..c.rows().min(r.h) {
        let y = r.y.saturating_add(row);
        let chosen = c.chosen() == Some(row as usize);
        // with the keys here and nothing chosen, the first row (the one Down chooses) is lit
        // as a chosen row is, and its radio stays hollow: the focus shows, and nothing is chosen
        let lit = chosen || (row == 0 && c.chosen().is_none() && o.focus == Focus::On);
        let radio = if lit { Style::fg(o.theme.accent).on(o.ground) } else { dim };
        g.put_clipped(r.x, y, if chosen { "●" } else { "○" }, radio, own);
        let label = if lit { Style::fg(o.theme.text).on(o.ground).bold_if(o.focus == Focus::On) } else { dim };
        match (c.options.get(row as usize), &c.other) {
            (Some(text), _) => {
                g.put_clipped(r.x.saturating_add(2), y, &truncate(text, room), label, own);
            }
            (None, Some(f)) if chosen => {
                let well = Opts { ground: o.theme.well, focus: if c.typing { o.focus } else { Focus::Off }, ..*o };
                cursor = text_field(g, Rect::new(r.x.saturating_add(2), y, r.w.saturating_sub(2), 1), f, &well, own);
            }
            (None, Some(f)) => {
                let text = if f.text().is_empty() { f.placeholder.as_str() } else { f.text() };
                g.put_clipped(r.x.saturating_add(2), y, &truncate(text, room), label, own);
            }
            (None, None) => {}
        }
    }
    cursor
}

// ---------------------------------------------------------------------------------------------
// form

/// One control of a form.
#[derive(Clone, Debug, PartialEq)]
pub enum Control {
    Text(TextField),
    Area(TextArea),
    Toggle(Toggle),
    Slider(Slider),
    Choice(Choice),
}

/// What a control holds, for the owner to read on submit.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    Bool(bool),
    Number(f64),
    /// A choice with nothing chosen.
    Empty,
}

impl Control {
    pub fn handle(&mut self, ev: &Event, now: f64) -> Reply {
        match self {
            Control::Text(c) => c.handle(ev, now),
            Control::Area(c) => c.handle(ev, now),
            Control::Toggle(c) => c.handle(ev, now),
            Control::Slider(c) => c.handle(ev, now),
            Control::Choice(c) => c.handle(ev, now),
        }
    }

    pub fn value(&self) -> Value {
        match self {
            Control::Text(c) => Value::Text(c.text().to_string()),
            Control::Area(c) => Value::Text(c.text().to_string()),
            Control::Toggle(c) => Value::Bool(c.on),
            Control::Slider(c) => Value::Number(c.value()),
            Control::Choice(c) => c.value().map_or(Value::Empty, |v| Value::Text(v.to_string())),
        }
    }

    /// Nothing to submit: blank text, or a choice with nothing chosen.
    fn is_blank(&self) -> bool {
        match self.value() {
            Value::Text(t) => t.trim().is_empty(),
            Value::Empty => true,
            Value::Bool(_) | Value::Number(_) => false,
        }
    }

    /// Rows the control takes in a form.
    fn rows(&self) -> u16 {
        match self {
            Control::Area(a) => a.rows.max(1),
            Control::Choice(c) => c.rows().max(1),
            _ => 1,
        }
    }

    fn set_width(&mut self, w: u16) {
        match self {
            Control::Text(c) => c.set_width(w),
            Control::Area(c) => c.set_size(w, c.rows.max(1)),
            Control::Choice(c) => c.set_width(w),
            Control::Toggle(_) | Control::Slider(_) => {}
        }
    }
}

/// A labelled control of a form.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    /// The name its value is submitted under.
    pub key: String,
    pub label: String,
    pub control: Control,
    /// Submitting with this one blank is refused, with "required" under it.
    pub required: bool,
    /// The message under the control. [`Form::validate`] sets "required"; the owner may set
    /// its own after a submit it does not accept. A change to the control's value clears it.
    pub error: Option<String>,
}

impl Field {
    pub fn new(key: &str, label: &str, control: Control) -> Field {
        Field { key: key.into(), label: label.into(), control, required: false, error: None }
    }
    pub fn required(mut self) -> Field {
        self.required = true;
        self
    }
}

/// Labelled controls in a column, one of them (or the submit button after the last) holding
/// the focus.
///
/// `Tab` and `Shift-Tab` move the focus round; so do `↓` and `↑` wherever the focused control
/// has no use for them. `Enter` in a control moves on to the next (in a text area it starts a
/// line, and `Alt-Enter` moves on), and on the button submits:
/// [`Form::handle`] replies [`Reply::Submit`] once every required control holds something,
/// and otherwise marks the blank ones and moves the focus to the first. `Esc` cancels.
#[derive(Clone, Debug, PartialEq)]
pub struct Form {
    pub fields: Vec<Field>,
    /// The submit button's label.
    pub submit: String,
    /// The focused control's index; `fields.len()` is the button.
    focus: usize,
}

/// Where a form's rows go at one width.
struct Layout {
    /// Labels sit on their own row above the control (a narrow form), not beside it.
    stacked: bool,
    label_w: u16,
    /// The controls' x offset and width.
    cx: u16,
    cw: u16,
    /// Per field: the label's row, the control's first row and its error's row.
    rows: Vec<(u16, u16, u16)>,
    button_y: u16,
    height: u16,
}

/// Narrower than this, a form stacks each label above its control.
const SIDE_BY_SIDE: u16 = 28;

impl Form {
    pub fn new(fields: Vec<Field>, submit: &str) -> Form {
        Form { fields, submit: submit.into(), focus: 0 }
    }

    /// The focused control's index; `fields.len()` is the submit button.
    pub fn focus(&self) -> usize {
        self.focus.min(self.fields.len())
    }

    pub fn set_focus(&mut self, i: usize) {
        self.focus = i.min(self.fields.len());
    }

    /// Each field's key and value, in order.
    pub fn values(&self) -> Vec<(&str, Value)> {
        self.fields.iter().map(|f| (f.key.as_str(), f.control.value())).collect()
    }

    /// Mark the required fields that are blank, and move the focus to the first field with a
    /// message. True when no field has one.
    pub fn validate(&mut self) -> bool {
        for f in &mut self.fields {
            if f.required && f.control.is_blank() {
                f.error = Some("required".into());
            } else if f.error.as_deref() == Some("required") {
                f.error = None;
            }
        }
        match self.fields.iter().position(|f| f.error.is_some()) {
            Some(i) => {
                self.focus = i;
                false
            }
            None => true,
        }
    }

    fn label_of(f: &Field) -> String {
        if f.required && !f.label.is_empty() {
            format!("{} *", f.label)
        } else {
            f.label.clone()
        }
    }

    fn layout(&self, w: u16) -> Layout {
        let widest = self.fields.iter().map(|f| width(&Form::label_of(f))).max().unwrap_or(0).min(u16::MAX as usize) as u16;
        let stacked = w < SIDE_BY_SIDE && widest > 0;
        // beside the controls, labels take a third of the width at most
        let label_w = if stacked { w } else { widest.min(w / 3) };
        let cx = if stacked || label_w == 0 { 0 } else { label_w.saturating_add(2).min(w) };
        let cw = w - cx;
        let mut y = 0u16;
        let mut rows = Vec::new();
        for (i, f) in self.fields.iter().enumerate() {
            // stacked, a blank row sets the fields apart
            if stacked && i > 0 {
                y = y.saturating_add(1);
            }
            let label_y = y;
            if stacked && !f.label.is_empty() {
                y = y.saturating_add(1);
            }
            let control_y = y;
            y = y.saturating_add(f.control.rows());
            let error_y = y;
            if f.error.is_some() {
                y = y.saturating_add(1);
            }
            rows.push((label_y, control_y, error_y));
        }
        let button_y = if self.fields.is_empty() { 0 } else { y.saturating_add(1) };
        Layout { stacked, label_w, cx, cw, rows, button_y, height: button_y.saturating_add(1) }
    }

    /// Rows the form takes at width `w`.
    pub fn height(&self, w: u16) -> u16 {
        self.layout(w).height
    }

    /// The width the form is drawn at: its controls learn theirs.
    pub fn set_width(&mut self, w: u16) {
        let cw = self.layout(w).cw;
        for f in &mut self.fields {
            f.control.set_width(cw);
        }
    }

    pub fn handle(&mut self, ev: &Event, now: f64) -> Reply {
        let n = self.fields.len();
        self.focus = self.focus.min(n);
        match ev {
            Event::Key(Key::Tab, m) if !m.shift => {
                self.focus = (self.focus + 1) % (n + 1);
                return Reply::Consumed;
            }
            Event::Key(Key::BackTab | Key::Tab, _) => {
                self.focus = (self.focus + n) % (n + 1);
                return Reply::Consumed;
            }
            _ => {}
        }
        let Some(f) = self.fields.get_mut(self.focus) else {
            // the button
            return match ev {
                Event::Key(Key::Enter | Key::Char(' '), m) if plain(m) => {
                    if self.validate() {
                        Reply::Submit
                    } else {
                        Reply::Consumed
                    }
                }
                Event::Key(Key::Esc, _) => Reply::Cancel,
                Event::Key(Key::Up, m) if plain(m) && n > 0 => {
                    self.focus = n - 1;
                    Reply::Consumed
                }
                _ => Reply::Ignored,
            };
        };
        let was = f.control.value();
        match f.control.handle(ev, now) {
            Reply::Submit => {
                self.focus += 1;
                Reply::Consumed
            }
            Reply::Cancel => Reply::Cancel,
            Reply::Consumed => {
                if f.control.value() != was {
                    f.error = None;
                }
                Reply::Consumed
            }
            Reply::Ignored => match ev {
                Event::Key(Key::Up, m) if plain(m) && self.focus > 0 => {
                    self.focus -= 1;
                    Reply::Consumed
                }
                Event::Key(Key::Down, m) if plain(m) => {
                    self.focus += 1;
                    Reply::Consumed
                }
                _ => Reply::Ignored,
            },
        }
    }
}

/// Draw a form from the top of `r`, [`Form::height`] rows at `r.w`: each label beside its
/// control (above it when `r.w` is narrow), a field's message under its control, and the
/// submit button under a blank row. The focused field's label is lit; text controls sit on
/// the theme's well. Returns the cursor's cell while a text control shows one.
pub fn form(g: &mut Grid, r: Rect, f: &Form, o: &Opts, clip: Rect) -> Option<(u16, u16)> {
    let l = f.layout(r.w);
    let own = Rect::new(r.x, r.y, r.w, r.h.min(l.height)).intersect(clip);
    g.fill(own, Style::default().on(o.ground));
    let at = |dy: u16| r.y.saturating_add(dy);
    let (x, cw) = (r.x.saturating_add(l.cx), l.cw);
    let mut cursor = None;
    for (i, (field, (label_y, control_y, error_y))) in f.fields.iter().zip(&l.rows).enumerate() {
        let focus = if f.focus() == i { o.focus } else { Focus::Off };
        let lit = focus != Focus::Off;
        let label = Style::fg(if lit { o.theme.text } else { o.theme.dim }).on(o.ground).bold_if(lit);
        if l.stacked || l.label_w > 0 {
            g.put_clipped(r.x, at(*label_y), &truncate(&Form::label_of(field), l.label_w as usize), label, own);
        }
        let place = Rect::new(x, at(*control_y), cw, field.control.rows());
        let on = Opts { focus, ..*o };
        let well = Opts { ground: o.theme.well, ..on };
        let shown = match &field.control {
            Control::Text(c) => text_field(g, place, c, &well, own),
            Control::Area(c) => text_area(g, place, c, &well, own),
            Control::Toggle(c) => {
                toggle(g, place, c, &on, own);
                None
            }
            Control::Slider(c) => {
                slider(g, place, c, &on, own);
                None
            }
            Control::Choice(c) => choice(g, place, c, &on, own),
        };
        if lit {
            cursor = shown;
        }
        if let Some(e) = &field.error {
            g.put_clipped(x, at(*error_y), &truncate(e, cw as usize), Style::fg(o.theme.error).on(o.ground), own);
        }
    }
    let lit = o.focus == Focus::On && f.focus() == f.fields.len();
    let button = if lit { Style::fg(o.ground).on(o.theme.accent).bold() } else { Style::fg(o.theme.accent).on(o.theme.well) };
    g.put_clipped(x, at(l.button_y), &truncate(&format!(" {} ", f.submit), cw as usize), button, own);
    cursor
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::EVERFOREST as P;
    use crate::grid::assert_lines;

    fn theme() -> ControlTheme {
        ControlTheme::new(&P)
    }

    /// The colours a snapshot's legend names.
    fn names() -> Vec<(&'static str, Rgb)> {
        vec![("ground", P.bg1), ("well", P.bg2), ("text", P.fg), ("dim", P.grey1), ("accent", P.purple), ("selection", P.bg_visual), ("error", P.red)]
    }

    fn key(k: Key) -> Event {
        Event::Key(k, Mods::default())
    }
    fn ch(c: char) -> Event {
        key(Key::Char(c))
    }
    fn with(k: Key, f: impl Fn(&mut Mods)) -> Event {
        let mut m = Mods::default();
        f(&mut m);
        Event::Key(k, m)
    }
    fn ctrl(c: char) -> Event {
        with(Key::Char(c), |m| m.ctrl = true)
    }
    fn shift(k: Key) -> Event {
        with(k, |m| m.shift = true)
    }
    fn typed(s: &str) -> Vec<Event> {
        s.chars().map(ch).collect()
    }

    /// A text field `w` wide after `evs`, drawn one cell in from each edge of a grid.
    fn field_shot(mut f: TextField, w: u16, focus: Focus, evs: &[Event]) -> (String, Option<(u16, u16)>) {
        f.set_width(w);
        for e in evs {
            f.handle(e, 0.0);
        }
        let mut g = Grid::new(w + 2, 1);
        let a = g.area();
        let th = theme();
        let at = text_field(&mut g, Rect::new(1, 0, w, 1), &f, &Opts { theme: &th, ground: P.bg1, focus }, a);
        (g.to_styled_text(&names()), at)
    }

    #[test]
    fn a_field_shows_its_placeholder_then_its_text_with_a_block_at_the_cursor() {
        let f = || TextField::new().with_placeholder("your answer");
        let (shot, at) = field_shot(f(), 16, Focus::On, &[]);
        // empty: the placeholder, dim and italic, under the cursor block at the first cell
        assert_lines(&shot, &[" your answer", "", ".abbbbbbbbbbccccc.", "", "a = ground on text", "b = dim on ground italic", "c = - on ground"]);
        assert_eq!(at, Some((1, 0)));
        let (shot, at) = field_shot(f(), 16, Focus::On, &typed("use 日本語 👍"));
        // wide glyphs take two cells each; the block sits in the blank after the text
        assert_lines(&shot, &[" use 日本語 👍", "", ".aaaaa<a<a<aa<bcc.", "", "a = text on ground", "b = ground on text", "c = - on ground"]);
        assert_eq!(at, Some((14, 0)));
        let mut evs = typed("use 日本語 👍");
        evs.extend([key(Key::Left), key(Key::Left), key(Key::Left)]);
        let (shot, at) = field_shot(f(), 16, Focus::On, &evs);
        // the cursor on a wide glyph is a block two cells wide
        assert_lines(&shot, &[" use 日本語 👍", "", ".aaaaa<a<b<aa<ccc.", "", "a = text on ground", "b = ground on text", "c = - on ground"]);
        assert_eq!(at, Some((9, 0)));
    }

    #[test]
    fn a_field_whose_owner_lost_the_keyboard_underlines_its_cursor_and_one_without_the_focus_has_none() {
        let mut evs = typed("pick 日本");
        evs.extend([shift(Key::Left), shift(Key::Left), shift(Key::Left)]);
        let (shot, _) = field_shot(TextField::new(), 12, Focus::Resting, &evs);
        assert_lines(
            &shot,
            &[
                " pick 日本",
                "",
                ".aaaabc<c<ddd.",
                "",
                "a = text on ground",
                "b = text on selection ul=single ul_color=dim",
                "c = text on selection",
                "d = - on ground",
            ],
        );
        let (shot, _) = field_shot(TextField::new().with_placeholder("name"), 6, Focus::Resting, &[]);
        assert_lines(
            &shot,
            &[" name", "", ".abbbcc.", "", "a = dim on ground italic ul=single ul_color=dim", "b = dim on ground italic", "c = - on ground"],
        );
    }

    #[test]
    fn a_field_scrolls_with_the_cursor_and_marks_the_hidden_side() {
        let text = "the quick 茶色の fox jumps";
        // wide: everything shows
        let (shot, _) = field_shot(TextField::new(), 30, Focus::On, &typed(text));
        assert_eq!(shot.lines().next(), Some(" the quick 茶色の fox jumps"));
        // natural: the end is in view, with the cursor's cell after it
        let (shot, at) = field_shot(TextField::new(), 14, Focus::On, &typed(text));
        assert_lines(
            &shot,
            &[" …  fox jumps", "", ".abbbbbbbbbbbcd.", "", "a = dim on ground", "b = text on ground", "c = ground on text", "d = - on ground"],
        );
        assert_eq!(at, Some((13, 0)));
        // Home: the start is in view, and the mark moves to the right edge
        let mut evs = typed(text);
        evs.push(key(Key::Home));
        let (shot, at) = field_shot(TextField::new(), 14, Focus::On, &evs);
        assert_lines(&shot, &[" the quick 茶 …", "", ".abbbbbbbbbb<bc.", "", "a = ground on text", "b = text on ground", "c = dim on ground"]);
        assert_eq!(at, Some((1, 0)));
        // on into the hidden part: the view moves just far enough to show the cursor's glyph whole
        evs.extend((0..12).map(|_| key(Key::Right)));
        let (shot, _) = field_shot(TextField::new(), 14, Focus::On, &evs);
        assert_lines(&shot, &[" … quick 茶色の", "", ".abbbbbbbb<b<c<.", "", "a = dim on ground", "b = text on ground", "c = ground on text"]);
        // too narrow: three cells still show the cursor and a mark
        let (shot, at) = field_shot(TextField::new(), 3, Focus::On, &typed(text));
        assert_lines(&shot, &[" …s", "", ".abc.", "", "a = dim on ground", "b = text on ground", "c = ground on text"]);
        assert_eq!(at, Some((3, 0)));
        // one cell: the cursor alone
        let (shot, at) = field_shot(TextField::new(), 1, Focus::On, &typed(text));
        assert_lines(&shot, &["", "", ".a.", "", "a = ground on text"]);
        assert_eq!(at, Some((1, 0)));
    }

    #[test]
    fn deleting_at_the_end_of_a_scrolled_field_brings_the_text_back() {
        let mut evs = typed("0123456789abcdef");
        evs.extend((0..6).map(|_| key(Key::Backspace)));
        let (shot, _) = field_shot(TextField::new(), 12, Focus::On, &evs);
        assert_eq!(shot.lines().next(), Some(" 0123456789"), "nothing is hidden once it all fits");
    }

    /// A text area `w` by `h` after `evs`, drawn one cell in from the left and right.
    fn area_shot(mut a: TextArea, (w, h): (u16, u16), focus: Focus, evs: &[Event]) -> (String, Option<(u16, u16)>) {
        a.set_size(w, h);
        for e in evs {
            a.handle(e, 0.0);
        }
        let mut g = Grid::new(w + 2, h);
        let clip = g.area();
        let th = theme();
        let at = text_area(&mut g, Rect::new(1, 0, w, h), &a, &Opts { theme: &th, ground: P.bg1, focus }, clip);
        (g.to_styled_text(&names()), at)
    }

    const NOTE: &str = "Ship it Friday.\nThe 日本語 docs can follow 👍";

    #[test]
    fn an_area_wraps_at_words_and_keeps_the_last_column_for_the_cursor() {
        let a = || TextArea::new().with_placeholder("notes");
        let paste = [Event::Paste(NOTE.into())];
        // wide
        let (shot, at) = area_shot(a(), (34, 3), Focus::On, &paste);
        assert_lines(
            &shot,
            &[
                " Ship it Friday.",
                " The 日本語 docs can follow 👍",
                "",
                "",
                ".aaaaaaaaaaaaaaabbbbbbbbbbbbbbbbbbb.",
                ".aaaaa<a<a<aaaaaaaaaaaaaaaaaa<cbbbb.",
                ".bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.",
                "",
                "a = text on ground",
                "b = - on ground",
                "c = ground on text",
            ],
        );
        assert_eq!(at, Some((30, 1)));
        // natural: the second paragraph wraps before a word, and a wide glyph is never split
        let (shot, at) = area_shot(a(), (16, 4), Focus::On, &paste);
        assert_eq!(&shot.lines().take(4).collect::<Vec<_>>(), &[" Ship it Friday.", " The 日本語 docs", " can follow 👍", ""]);
        assert_eq!(at, Some((14, 2)));
        // too narrow for the text's rows: it scrolls to the cursor, and ↑ says rows are hidden
        let (shot, at) = area_shot(a(), (10, 2), Focus::On, &paste);
        assert_lines(
            &shot,
            &[
                " can      ↑",
                " follow 👍",
                "",
                ".aaaabbbbbc.",
                ".aaaaaaaa<d.",
                "",
                "a = text on ground",
                "b = - on ground",
                "c = dim on ground",
                "d = ground on text",
            ],
        );
        assert_eq!(at, Some((10, 1)), "the cursor after a full row sits in the kept column");
        // empty: the placeholder
        let (shot, _) = area_shot(a(), (9, 2), Focus::Off, &[]);
        assert_eq!(shot.lines().next(), Some(" notes"));
    }

    #[test]
    fn an_area_moves_by_wrapped_rows_and_keeps_its_column() {
        let mut a = TextArea::new();
        a.set_size(16, 4);
        a.handle(&Event::Paste(NOTE.into()), 0.0);
        // rows: "Ship it Friday." / "The 日本語 docs " / "can follow 👍"
        let at = |a: &TextArea| {
            let (t, c) = (a.text(), a.editor.cursor());
            format!("{}|{}", &t[..c], &t[c..]).replace('\n', "⏎")
        };
        a.handle(&key(Key::Up), 0.0);
        assert_eq!(at(&a), "Ship it Friday.⏎The 日本語 do|cs can follow 👍", "column 13 of the row above");
        a.handle(&key(Key::Up), 0.0);
        assert_eq!(at(&a), "Ship it Frida|y.⏎The 日本語 docs can follow 👍");
        a.handle(&key(Key::Down), 0.0);
        a.handle(&key(Key::Down), 0.0);
        assert_eq!(at(&a), "Ship it Friday.⏎The 日本語 docs can follow 👍|", "back where it began: the column is remembered");
        a.handle(&key(Key::Up), 0.0);
        a.handle(&key(Key::Left), 0.0);
        a.handle(&key(Key::Left), 0.0);
        a.handle(&key(Key::Left), 0.0);
        a.handle(&key(Key::Left), 0.0);
        assert_eq!(at(&a), "Ship it Friday.⏎The 日本|語 docs can follow 👍");
        // column 8, inside 語 on the row above: lands on a glyph's start, never inside one
        a.handle(&key(Key::Down), 0.0);
        assert_eq!(at(&a), "Ship it Friday.⏎The 日本語 docs can foll|ow 👍");
        // past the first row: the start; past the last: the end
        a.handle(&key(Key::PageUp), 0.0);
        assert_eq!(a.editor.cursor(), 0);
        a.handle(&shift(Key::PageDown), 0.0);
        assert_eq!(a.editor.selection(), Some(0..a.text().len()));
    }

    #[test]
    fn enter_starts_a_line_in_an_area_and_alt_enter_sends() {
        // sulin, 2026-12-16: Enter is a new line and a key combination sends; "ok alt enter it is"
        let alt_enter = with(Key::Enter, |m| m.alt = true);
        let mut a = TextArea::new();
        assert_eq!(a.enter, EnterKey::Newline, "the default");
        assert_eq!(a.handle(&key(Key::Enter), 0.0), Reply::Consumed, "Enter starts a line");
        assert_eq!(a.handle(&shift(Key::Enter), 0.0), Reply::Consumed, "so does Shift-Enter");
        assert_eq!(a.handle(&ctrl('j'), 0.0), Reply::Consumed, "and C-j");
        // most terminals send Ctrl-Enter as Enter, so it must never mean more than Enter does
        assert_eq!(a.handle(&with(Key::Enter, |m| m.ctrl = true), 0.0), Reply::Consumed, "Ctrl-Enter is Enter");
        assert_eq!(a.text(), "\n\n\n\n");
        assert_eq!(a.handle(&alt_enter, 0.0), Reply::Submit);
        assert_eq!(a.handle(&key(Key::Esc), 0.0), Reply::Cancel);
        assert_eq!(a.handle(&key(Key::Tab), 0.0), Reply::Ignored, "Tab is the owner's: a form moves the focus with it");
        assert_eq!(a.text(), "\n\n\n\n", "sending and leaving type nothing");
    }

    #[test]
    fn an_owner_can_make_enter_send_an_area_and_alt_enter_start_a_line() {
        let mut chat = TextArea { enter: EnterKey::Submit, ..TextArea::new() };
        assert_eq!(chat.handle(&with(Key::Enter, |m| m.alt = true), 0.0), Reply::Consumed);
        assert_eq!(chat.handle(&shift(Key::Enter), 0.0), Reply::Consumed);
        assert_eq!(chat.handle(&ctrl('j'), 0.0), Reply::Consumed);
        assert_eq!(chat.text(), "\n\n\n");
        assert_eq!(chat.handle(&key(Key::Enter), 0.0), Reply::Submit);
    }

    fn row(w: u16, draw: impl Fn(&mut Grid, Rect, &Opts, Rect)) -> String {
        let mut g = Grid::new(w + 2, 1);
        let a = g.area();
        let th = theme();
        draw(&mut g, Rect::new(1, 0, w, 1), &Opts { theme: &th, ground: P.bg1, focus: Focus::On }, a);
        g.to_styled_text(&names())
    }

    #[test]
    fn a_toggle_is_a_switch_and_the_label_of_its_state() {
        let mut t = Toggle::new(false).with_labels("keep the branch", "delete the branch");
        let off = row(22, |g, r, o, clip| toggle(g, r, &t, o, clip));
        assert_lines(
            &off,
            &[" ●━━ keep the branch", "", ".aaabcccccccccccccccbbb.", "", "a = dim on ground ul=single", "b = - on ground", "c = dim on ground bold"],
        );
        assert_eq!(t.handle(&ch(' '), 0.0), Reply::Consumed);
        let on = row(22, |g, r, o, clip| toggle(g, r, &t, o, clip));
        assert_lines(
            &on,
            &[
                " ━━● delete the branch",
                "",
                ".aaabcccccccccccccccccb.",
                "",
                "a = accent on ground ul=single",
                "b = - on ground",
                "c = text on ground bold",
            ],
        );
        // too narrow: the switch and what fits of the label; narrower still, the switch cut
        assert_eq!(row(9, |g, r, o, clip| toggle(g, r, &t, o, clip)).lines().next(), Some(" ━━● dele…"));
        assert_eq!(row(2, |g, r, o, clip| toggle(g, r, &t, o, clip)).lines().next(), Some(" ━━"));
        for (ev, on) in [(ch('n'), false), (ch('y'), true), (key(Key::Left), false), (key(Key::Right), true), (ch('h'), false), (ch('l'), true)] {
            assert_eq!(t.handle(&ev, 0.0), Reply::Consumed);
            assert_eq!(t.on, on, "{ev:?}");
        }
        assert_eq!(
            (t.handle(&key(Key::Enter), 0.0), t.handle(&key(Key::Esc), 0.0), t.handle(&ch('x'), 0.0)),
            (Reply::Submit, Reply::Cancel, Reply::Ignored)
        );
    }

    /// A toggle with the keyboard shows it on the switch itself, underlined, and not only in
    /// the bold of its label: a toggle three cells wide has no label, and drew the same
    /// focused as not (the gallery's `focused` picture at 3 cells, 2026-12-17). At every width
    /// that draws anything, on or off, the focused toggle differs from the unfocused one.
    #[test]
    fn a_focused_toggle_shows_its_focus_at_every_width() {
        let th = theme();
        let shot = |w: u16, on: bool, focus: Focus| {
            let mut g = Grid::new(w + 2, 1);
            let a = g.area();
            toggle(&mut g, Rect::new(1, 0, w, 1), &Toggle::new(on).with_labels("no", "yes"), &Opts { theme: &th, ground: P.bg1, focus }, a);
            g.to_styled_text(&names())
        };
        assert_lines(&shot(3, true, Focus::On), &[" ━━●", "", ".aaa.", "", "a = accent on ground ul=single"]);
        assert_lines(&shot(3, false, Focus::On), &[" ●━━", "", ".aaa.", "", "a = dim on ground ul=single"]);
        assert_lines(&shot(3, true, Focus::Off), &[" ━━●", "", ".aaa.", "", "a = accent on ground"]);
        // the blank between the switch and its label is not underlined: the line is the switch's
        assert_lines(
            &shot(8, true, Focus::On),
            &[" ━━● yes", "", ".aaabcccb.", "", "a = accent on ground ul=single", "b = - on ground", "c = text on ground bold"],
        );
        for w in 1..=12 {
            for on in [false, true] {
                assert_ne!(shot(w, on, Focus::On), shot(w, on, Focus::Off), "{w} cells, on: {on}");
                assert_eq!(shot(w, on, Focus::Resting), shot(w, on, Focus::Off), "resting, {w} cells: the keyboard is elsewhere");
            }
        }
    }

    #[test]
    fn a_slider_is_a_track_a_knob_and_its_value_in_a_fixed_slot() {
        let mut s = Slider::new(0.0, 100.0, 5.0, 40.0);
        let shot = row(24, |g, r, o, clip| slider(g, r, &s, o, clip));
        // the value's slot is as wide as "100", so the track never moves as the value changes
        assert_lines(
            &shot,
            &[
                " ━━━━━━━━●───────────  40",
                "",
                ".aaaaaaaaabbbbbbbbbbbccdd.",
                "",
                "a = accent on ground",
                "b = dim on ground",
                "c = - on ground",
                "d = text on ground bold",
            ],
        );
        for (ev, want) in [
            (key(Key::Right), 45.0),
            (ch('l'), 50.0),
            (ch('+'), 55.0),
            (key(Key::Left), 50.0),
            (shift(Key::Right), 100.0),
            (key(Key::Right), 100.0),
            (key(Key::PageDown), 50.0),
            (key(Key::Home), 0.0),
            (ch('-'), 0.0),
            (key(Key::End), 100.0),
        ] {
            assert_eq!(s.handle(&ev, 0.0), Reply::Consumed);
            assert_eq!(s.value(), want, "{ev:?}");
        }
        assert_eq!(row(24, |g, r, o, clip| slider(g, r, &s, o, clip)).lines().next(), Some(" ━━━━━━━━━━━━━━━━━━━● 100"));
        // natural for a three-cell track, and too narrow: the value alone
        assert_eq!(row(7, |g, r, o, clip| slider(g, r, &s, o, clip)).lines().next(), Some(" ━━● 100"));
        assert_eq!(row(6, |g, r, o, clip| slider(g, r, &s, o, clip)).lines().next(), Some(" 100"));
        assert_eq!(row(2, |g, r, o, clip| slider(g, r, &s, o, clip)).lines().next(), Some(" 1…"));
    }

    #[test]
    fn a_slider_keeps_to_its_steps_and_bounds_whatever_it_is_given() {
        let quarter = Slider::new(0.0, 1.0, 0.25, 0.6);
        assert_eq!((quarter.value(), quarter.label().as_str()), (0.5, "0.50"));
        // bounds the wrong way round, a step of zero, a value that is not a number
        let odd = Slider::new(10.0, -10.0, 0.0, f64::NAN);
        assert_eq!((odd.range(), odd.value()), ((-10.0, 10.0, 2.0), -10.0));
        let flat = Slider::new(f64::INFINITY, f64::NAN, -3.0, 1e300);
        assert_eq!((flat.range(), flat.value()), ((0.0, 1.0, 0.1), 1.0));
        let mut huge = Slider::new(-1e300, 1e300, 1e-300, 0.0);
        huge.handle(&shift(Key::Right), 0.0);
        assert!(huge.value().is_finite());
    }

    /// A choice `w` wide after `evs`.
    fn choice_shot(mut c: Choice, w: u16, evs: &[Event]) -> (String, Option<(u16, u16)>) {
        c.set_width(w);
        for e in evs {
            c.handle(e, 0.0);
        }
        let mut g = Grid::new(w + 2, c.rows());
        let a = g.area();
        let th = theme();
        let at = choice(&mut g, Rect::new(1, 0, w, c.rows()), &c, &Opts { theme: &th, ground: P.bg1, focus: Focus::On }, a);
        (g.to_styled_text(&names()), at)
    }

    #[test]
    fn a_choice_lights_the_chosen_row_and_other_opens_a_field() {
        let c = || Choice::new(&["squash", "rebase 日本"]).with_other("other…");
        let (shot, at) = choice_shot(c(), 16, &[]);
        // nothing chosen until a key chooses. With the keys here the first row, the one Down
        // chooses, is lit as a chosen row is (its text bold), and its radio stays hollow, in
        // the accent: focus shows, and nothing reads as chosen
        assert_lines(
            &shot,
            &[
                " ○ squash",
                " ○ rebase 日本",
                " ○ other…",
                "",
                ".abccccccbbbbbbbb.",
                ".dbdddddddd<d<bbb.",
                ".dbddddddbbbbbbbb.",
                "",
                "a = accent on ground",
                "b = - on ground",
                "c = text on ground bold",
                "d = dim on ground",
            ],
        );
        assert_eq!(at, None);
        // with the keys elsewhere nothing is lit
        for focus in [Focus::Off, Focus::Resting] {
            let mut g = Grid::new(18, 3);
            let (a, th) = (g.area(), theme());
            choice(&mut g, Rect::new(1, 0, 16, 3), &c(), &Opts { theme: &th, ground: P.bg1, focus }, a);
            let styles: Vec<String> = g.to_styled_text(&names()).lines().skip(4).map(str::to_string).collect();
            assert_eq!(styles[..3], [".abaaaaaabbbbbbbb.", ".abaaaaaaaa<a<bbb.", ".abaaaaaabbbbbbbb."], "{focus:?}");
            assert_eq!(styles[4], "a = dim on ground", "{focus:?}");
        }
        let (shot, _) = choice_shot(c(), 16, &[key(Key::Down), ch('j')]);
        assert_lines(
            &shot,
            &[
                " ○ squash",
                " ● rebase 日本",
                " ○ other…",
                "",
                ".abaaaaaabbbbbbbb.",
                ".cbdddddddd<d<bbb.",
                ".abaaaaaabbbbbbbb.",
                "",
                "a = dim on ground",
                "b = - on ground",
                "c = accent on ground",
                "d = text on ground bold",
            ],
        );
        // on "other…" the keys type into its field, on the well
        let mut evs = vec![ch('3')];
        evs.extend(typed("jj 👍"));
        let (shot, at) = choice_shot(c(), 16, &evs);
        assert_lines(
            &shot,
            &[
                " ○ squash",
                " ○ rebase 日本",
                " ● jj 👍",
                "",
                ".abaaaaaabbbbbbbb.",
                ".abaaaaaaaa<a<bbb.",
                ".cbdddd<effffffff.",
                "",
                "a = dim on ground",
                "b = - on ground",
                "c = accent on ground",
                "d = text on well",
                "e = well on text",
                "f = - on well",
            ],
        );
        assert_eq!(at, Some((8, 2)));
        // too narrow: labels cut, the field still shows its cursor
        let (shot, at) = choice_shot(c(), 6, &evs);
        assert_eq!(&shot.lines().take(3).collect::<Vec<_>>(), &[" ○ squ…", " ○ reb…", " ● …👍"]);
        assert_eq!(at, Some((6, 2)));
    }

    #[test]
    fn a_choice_answers_with_the_option_or_the_other_text() {
        let mut c = Choice::new(&["a", "b"]).with_other("other…");
        assert_eq!(c.value(), None);
        // the ends are the owner's: nothing above the first row, nothing chosen yet
        assert_eq!(c.handle(&key(Key::Up), 0.0), Reply::Ignored);
        c.handle(&ch('2'), 0.0);
        assert_eq!(c.value(), Some("b"));
        assert_eq!(c.handle(&key(Key::Enter), 0.0), Reply::Submit);
        c.handle(&key(Key::Down), 0.0);
        assert_eq!(c.value(), None, "other, with nothing typed, is no answer");
        for e in typed("k j 2") {
            assert_eq!(c.handle(&e, 0.0), Reply::Consumed, "in the field, the choice's own keys are text");
        }
        assert_eq!(c.value(), Some("k j 2"));
        assert_eq!(c.handle(&key(Key::Down), 0.0), Reply::Ignored);
        assert_eq!(c.handle(&key(Key::Enter), 0.0), Reply::Submit);
        // Esc leaves the field; then the keys choose again, and a second Esc cancels
        assert_eq!(c.handle(&key(Key::Esc), 0.0), Reply::Consumed);
        assert_eq!(c.handle(&key(Key::Enter), 0.0), Reply::Consumed, "Enter on other… goes back into its field");
        assert_eq!(c.handle(&key(Key::Esc), 0.0), Reply::Consumed);
        assert_eq!(c.handle(&ch('k'), 0.0), Reply::Consumed);
        assert_eq!(c.value(), Some("b"));
        assert_eq!(c.handle(&key(Key::Esc), 0.0), Reply::Cancel);
        assert_eq!(Choice::new(&["a", "b"]).with_other("").with_value("c").value(), Some("c"));
        assert_eq!(Choice::new(&["a", "b"]).with_value("c").value(), None);
        let mut none = Choice::new::<&str>(&[]);
        assert_eq!((none.handle(&key(Key::Down), 0.0), none.handle(&ch('1'), 0.0), none.rows()), (Reply::Ignored, Reply::Ignored, 0));
    }

    fn release_form() -> Form {
        Form::new(
            vec![
                Field::new("tag", "Tag", Control::Text(TextField::new().with_placeholder("v0.2.0"))).required(),
                Field::new("notes", "Notes", Control::Area(TextArea::new().with_rows(2))),
                Field::new("dry", "Dry run", Control::Toggle(Toggle::new(true).with_labels("no", "yes"))),
                Field::new("retries", "Retries", Control::Slider(Slider::new(0.0, 5.0, 1.0, 2.0))),
                Field::new("channel", "Channel", Control::Choice(Choice::new(&["stable", "beta"]).with_other("other…").with_value("stable"))),
            ],
            "Release",
        )
    }

    fn form_shot(f: &mut Form, w: u16, evs: &[Event]) -> (String, Option<(u16, u16)>) {
        f.set_width(w);
        for e in evs {
            f.handle(e, 0.0);
        }
        let h = f.height(w);
        let mut g = Grid::new(w + 2, h);
        let a = g.area();
        let th = theme();
        let at = form(&mut g, Rect::new(1, 0, w, h), f, &Opts { theme: &th, ground: P.bg1, focus: Focus::On }, a);
        (g.to_styled_text(&names()), at)
    }

    #[test]
    fn a_form_sets_labels_beside_controls_and_lights_the_focused_one() {
        let (shot, at) = form_shot(&mut release_form(), 40, &typed("v0.3"));
        assert_lines(
            &shot,
            &[
                " Tag *    v0.3",
                " Notes",
                "",
                " Dry run  ━━● yes",
                " Retries  ━━━━━━━━━━━●───────────────── 2",
                " Channel  ● stable",
                "          ○ beta",
                "          ○ other…",
                "",
                "           Release",
                "",
                ".aaaaabbbbccccdeeeeeeeeeeeeeeeeeeeeeeeeee.",
                ".fffffbbbbeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee.",
                ".bbbbbbbbbeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee.",
                ".fffffffbbgggbhhhbbbbbbbbbbbbbbbbbbbbbbbb.",
                ".fffffffbbggggggggggggfffffffffffffffffbh.",
                ".fffffffbbgbhhhhhhbbbbbbbbbbbbbbbbbbbbbbb.",
                ".bbbbbbbbbfbffffbbbbbbbbbbbbbbbbbbbbbbbbb.",
                ".bbbbbbbbbfbffffffbbbbbbbbbbbbbbbbbbbbbbb.",
                ".bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.",
                ".bbbbbbbbbiiiiiiiiibbbbbbbbbbbbbbbbbbbbbb.",
                "",
                "a = text on ground bold",
                "b = - on ground",
                "c = text on well",
                "d = well on text",
                "e = - on well",
                "f = dim on ground",
                "g = accent on ground",
                "h = text on ground",
                "i = accent on well",
            ],
        );
        assert_eq!(at, Some((14, 0)));
    }

    #[test]
    fn a_narrow_form_stacks_each_label_above_its_control() {
        let (shot, _) = form_shot(&mut release_form(), 14, &[]);
        assert_eq!(
            &shot.lines().take(20).collect::<Vec<_>>(),
            &[
                " Tag *",
                " v0.2.0",
                "",
                " Notes",
                "",
                "",
                "",
                " Dry run",
                " ━━● yes",
                "",
                " Retries",
                " ━━━━●─────── 2",
                "",
                " Channel",
                " ● stable",
                " ○ beta",
                " ○ other…",
                "",
                "  Release",
                "",
            ]
        );
        // too narrow for a word: labels and values cut, nothing outside the form's cells
        let (shot, _) = form_shot(&mut release_form(), 4, &[]);
        assert_eq!(&shot.lines().take(4).collect::<Vec<_>>(), &[" Tag…", " v0.…", "", " Not…"]);
    }

    #[test]
    fn tab_moves_the_focus_round_and_enter_walks_to_the_button() {
        let mut f = release_form();
        let focus = |f: &mut Form, evs: &[Event]| {
            evs.iter()
                .map(|e| {
                    f.handle(e, 0.0);
                    f.focus()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(focus(&mut f, &[key(Key::Tab), key(Key::Tab), key(Key::Tab), key(Key::Tab), key(Key::Tab), key(Key::Tab)]), [1, 2, 3, 4, 5, 0]);
        assert_eq!(focus(&mut f, &[shift(Key::Tab), with(Key::BackTab, |m| m.shift = true), key(Key::BackTab)]), [5, 4, 3]);
        // the arrows move it where the control has no use for them: not inside the area or the choice
        f.set_focus(0);
        assert_eq!(focus(&mut f, &[key(Key::Down), key(Key::Down), key(Key::Tab), key(Key::Down), key(Key::Down)]), [1, 1, 2, 3, 4]);
        // the choice takes two to reach its last row, hands the third on, and the button has none below
        assert_eq!(focus(&mut f, &[key(Key::Down), key(Key::Down), key(Key::Down), key(Key::Down), key(Key::Up), key(Key::Up)]), [4, 4, 5, 5, 4, 4]);
        // Enter moves on from every control but the area, where it starts a line and Alt-Enter moves on;
        // it never submits before the button
        f.set_focus(0);
        assert_eq!(
            focus(&mut f, &[key(Key::Enter), key(Key::Enter), with(Key::Enter, |m| m.alt = true), key(Key::Enter), key(Key::Enter)]),
            [1, 1, 2, 3, 4]
        );
        assert_eq!(f.fields[1].control.value(), Value::Text("\n".into()));
        assert_eq!(f.handle(&key(Key::Down), 0.0), Reply::Consumed);
        assert_eq!(f.handle(&key(Key::Esc), 0.0), Reply::Consumed, "Esc leaves the other… field first");
        assert_eq!(f.handle(&key(Key::Esc), 0.0), Reply::Cancel);
    }

    #[test]
    fn submit_is_refused_while_a_required_field_is_blank() {
        let mut f = release_form();
        f.set_focus(5);
        assert_eq!(f.handle(&key(Key::Enter), 0.0), Reply::Consumed);
        assert_eq!((f.focus(), f.fields[0].error.as_deref()), (0, Some("required")), "the focus goes to the field that needs him");
        let (shot, _) = form_shot(&mut f, 40, &[]);
        assert_eq!(&shot.lines().take(3).collect::<Vec<_>>(), &[" Tag *    v0.2.0", "          required", " Notes"]);
        // typing clears the message; an owner's own message stays until the value changes
        f.handle(&ch('v'), 0.0);
        assert_eq!(f.fields[0].error, None);
        f.fields[0].error = Some("no such tag".into());
        f.set_focus(5);
        assert_eq!(f.handle(&ch(' '), 0.0), Reply::Consumed);
        assert_eq!(f.focus(), 0);
        f.handle(&ch('1'), 0.0);
        f.set_focus(5);
        assert_eq!(f.handle(&key(Key::Enter), 0.0), Reply::Submit);
        assert_eq!(
            f.values(),
            [
                ("tag", Value::Text("v1".into())),
                ("notes", Value::Text(String::new())),
                ("dry", Value::Bool(true)),
                ("retries", Value::Number(2.0)),
                ("channel", Value::Text("stable".into()))
            ]
        );
    }

    // -----------------------------------------------------------------------------------------
    // the conventions, for any events, place, size and clip

    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: u16) -> u16 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) % n as u64) as u16
        }
        fn pick<T: Clone>(&mut self, of: &[T]) -> T {
            of[self.below(of.len() as u16) as usize].clone()
        }
        /// A coordinate or a length: now and then one at the far end of u16.
        fn at(&mut self, max: u16) -> u16 {
            if self.below(9) == 0 {
                u16::MAX - self.below(4)
            } else {
                self.below(max)
            }
        }
    }

    const TEXTS: [&str; 12] = [
        "",
        "a",
        "plain words here",
        "日本語のテキスト",
        "👨\u{200D}👩\u{200D}👧 family",
        "e\u{301}\u{302}",
        "\u{301}",
        "line one\nline two\n\nfour",
        "tab\there",
        "🇯🇵🇺",
        "    ",
        "x\u{200D}",
    ];

    fn any_event(r: &mut Rng) -> Event {
        const KEYS: [Key; 16] = [
            Key::Enter,
            Key::Tab,
            Key::BackTab,
            Key::Backspace,
            Key::Esc,
            Key::Up,
            Key::Down,
            Key::Left,
            Key::Right,
            Key::Home,
            Key::End,
            Key::PageUp,
            Key::PageDown,
            Key::Delete,
            Key::Insert,
            Key::F(5),
        ];
        const CHARS: [char; 20] = ['a', 'b', 'd', 'e', 'f', 'h', 'j', 'k', 'l', 'n', 'u', 'w', 'y', ' ', '1', '3', '9', '日', '👍', '\u{301}'];
        let mods = Mods { shift: r.below(4) == 0, alt: r.below(5) == 0, ctrl: r.below(4) == 0 };
        match r.below(10) {
            0..=3 => Event::Key(r.pick(&KEYS), mods),
            4..=7 => Event::Key(Key::Char(r.pick(&CHARS)), mods),
            8 => Event::Paste(r.pick(&TEXTS).to_string()),
            _ => r.pick(&[Event::Focus(true), Event::Ignored, Event::Mouse { kind: crate::input::MouseKind::Press(0), x: 3, y: 1, mods }]),
        }
    }

    fn any_control(r: &mut Rng) -> Control {
        let bound = |r: &mut Rng| r.pick(&[0.0, 1.0, -5.0, 100.0, 0.25, f64::NAN, f64::INFINITY, -1e300, 1e300]);
        match r.below(5) {
            0 => {
                let mut f = TextField::new().with_placeholder(r.pick(&TEXTS)).with_text(r.pick(&TEXTS));
                if r.below(3) == 0 {
                    f = f.with_max_len(r.below(8) as usize);
                }
                Control::Text(f)
            }
            1 => Control::Area(TextArea {
                enter: r.pick(&[EnterKey::Submit, EnterKey::Newline]),
                rows: r.below(5),
                ..TextArea::new().with_placeholder(r.pick(&TEXTS)).with_text(r.pick(&TEXTS))
            }),
            2 => Control::Toggle(Toggle::new(r.below(2) == 0).with_labels(r.pick(&TEXTS), r.pick(&TEXTS))),
            3 => Control::Slider(Slider::new(bound(r), bound(r), bound(r), bound(r))),
            _ => {
                let n = r.below(4) as usize;
                let mut c = Choice::new(&TEXTS[..n]);
                if r.below(2) == 0 {
                    c = c.with_other(r.pick(&TEXTS));
                }
                Control::Choice(c.with_value(r.pick(&TEXTS)))
            }
        }
    }

    fn any_form(r: &mut Rng) -> Form {
        let fields = (0..r.below(5))
            .map(|i| {
                let mut f = Field::new(&format!("k{i}"), r.pick(&TEXTS), any_control(r));
                f.required = r.below(3) == 0;
                f.error = (r.below(5) == 0).then(|| r.pick(&TEXTS).to_string());
                f
            })
            .collect();
        Form::new(fields, r.pick(&TEXTS))
    }

    /// Draw `f` at a random place and clip and hold it to the conventions: no cell outside its
    /// own rectangle and the clip changes, every cell inside both is on a ground the theme
    /// gave it, and the cursor it reports is one of its cells.
    fn assert_keeps_the_conventions(
        r: &mut Rng,
        what: &str,
        width: Option<u16>,
        rows: impl Fn(u16) -> u16,
        f: impl Fn(&mut Grid, Rect, &Opts, Rect) -> Option<(u16, u16)>,
    ) {
        let mut g = Grid::new(1 + r.below(40), 1 + r.below(8));
        // a grid already drawn on: a wide glyph the control may cover half of
        for y in 0..g.h {
            g.put(r.below(g.w), y, "背景の文字 under", Style::fg(Rgb(1, 2, 3)).on(Rgb(4, 5, 6)));
        }
        let place = Rect::new(r.at(44), r.at(9), r.at(44), r.at(9));
        let place = Rect { w: width.unwrap_or(place.w), ..place };
        let clip = if r.below(3) == 0 { Rect::new(r.at(30), r.at(6), r.at(40), r.at(8)) } else { g.area() };
        let th = theme();
        let o = Opts { theme: &th, ground: P.bg1, focus: r.pick(&[Focus::Off, Focus::Resting, Focus::On]) };
        let before = g.clone();
        let cursor = f(&mut g, place, &o, clip);
        let own = Rect::new(place.x, place.y, place.w, place.h.min(rows(place.w))).intersect(clip);
        let grounds = [Some(o.ground), Some(th.well), Some(th.cursor), Some(th.selection), Some(th.accent)];
        for y in 0..g.h {
            for x in 0..g.w {
                let (now, was) = (g.get(x, y).unwrap(), before.get(x, y).unwrap());
                if own.contains(x, y) {
                    assert!(
                        grounds.contains(&now.style.bg),
                        "{what}: ({x},{y}) is the control's and not on its ground\n{}",
                        g.to_styled_text(&names())
                    );
                } else {
                    // a wide glyph the control covered half of loses its other half to a blank
                    let repaired = now.style == was.style
                        && now.sym == crate::grid::Sym::Char(' ')
                        && (own.contains(x + 1, y) || (x > 0 && own.contains(x - 1, y)));
                    assert!(now == was || repaired, "{what}: ({x},{y}) is outside the control's cells\n{}", g.to_styled_text(&names()));
                }
            }
        }
        if let Some((x, y)) = cursor {
            assert!(own.contains(x, y) && g.get(x, y).is_some(), "{what}: the cursor ({x},{y}) is not a cell of {own:?}");
        }
        // what it drew reaches a terminal: block cursors over wide glyphs, marks over their halves
        crate::grid::oracle::assert_diff_reaches(None, &g);
        crate::grid::oracle::assert_diff_reaches(Some(&before), &g);
    }

    #[test]
    fn fuzz_controls_take_any_events_and_keep_the_conventions_at_any_size() {
        let mut r = Rng(0x9e37_79b9_7f4a_7c15);
        for case in 0..2500 {
            let mut c = any_control(&mut r);
            let mut told = None;
            for step in 0..r.below(30) {
                if r.below(6) == 0 {
                    let w = r.at(30);
                    c.set_width(w);
                    told = Some(w);
                }
                let ev = any_event(&mut r);
                let was = c.clone();
                let reply = c.handle(&ev, step as f64);
                if reply == Reply::Ignored {
                    // by their text: a slider may hold a NaN, which equals nothing
                    assert_eq!(format!("{c:?}"), format!("{was:?}"), "case {case}, step {step}: {ev:?} was ignored and changed the control");
                }
                if let (Control::Slider(s), false) = (&c, reply == Reply::Ignored) {
                    let (min, max, _) = s.range();
                    assert!(s.value() >= min && s.value() <= max, "case {case}, step {step}: {s:?}");
                }
            }
            let rows = match &c {
                Control::Area(_) => u16::MAX,
                // a choice with no rows draws none, though a form gives it one
                Control::Choice(ch) => ch.rows(),
                _ => 1,
            };
            let what = format!("case {case}: {c:?}, told width {told:?}");
            assert_keeps_the_conventions(
                &mut r,
                &what,
                None,
                |_| rows,
                |g, place, o, clip| match &c {
                    Control::Text(c) => text_field(g, place, c, o, clip),
                    Control::Area(c) => text_area(g, place, c, o, clip),
                    Control::Toggle(c) => {
                        toggle(g, place, c, o, clip);
                        None
                    }
                    Control::Slider(c) => {
                        slider(g, place, c, o, clip);
                        None
                    }
                    Control::Choice(c) => choice(g, place, c, o, clip),
                },
            );
        }
    }

    #[test]
    fn fuzz_a_form_takes_any_events_and_keeps_the_conventions_at_any_size() {
        let mut r = Rng(0x0123_4567_89ab_cdef);
        for case in 0..1500 {
            let mut f = any_form(&mut r);
            let mut w = r.at(50);
            f.set_width(w);
            for step in 0..r.below(40) {
                if r.below(10) == 0 {
                    w = r.at(50);
                    f.set_width(w);
                }
                let ev = any_event(&mut r);
                let reply = f.handle(&ev, step as f64);
                assert!(f.focus() <= f.fields.len(), "case {case}, step {step}");
                if reply == Reply::Submit {
                    assert!(
                        f.fields.iter().all(|x| x.error.is_none() && !(x.required && x.control.is_blank())),
                        "case {case}, step {step}: submitted with a field in error"
                    );
                }
            }
            let what = format!("case {case}: {f:?}");
            // drawn at the width it was told, or at any other
            let told = r.below(2) == 0;
            assert_keeps_the_conventions(&mut r, &what, told.then_some(w), |w| f.height(w), |g, place, o, clip| form(g, place, &f, o, clip));
        }
    }

    /// The view follows the cursor: after any events at a told size, the cursor's cell is drawn.
    #[test]
    fn fuzz_the_cursor_of_a_focused_text_control_is_always_in_view() {
        let mut r = Rng(0xfeed_beef_cafe_f00d);
        for case in 0..2000 {
            let (w, h) = (1 + r.below(20), 1 + r.below(5));
            let area = r.below(2) == 0;
            let mut c = if area {
                Control::Area(TextArea::new().with_text(r.pick(&TEXTS)))
            } else {
                Control::Text(TextField::new().with_text(r.pick(&TEXTS)))
            };
            match &mut c {
                Control::Area(a) => a.set_size(w, h),
                c => c.set_width(w),
            }
            for step in 0..r.below(40) {
                c.handle(&any_event(&mut r), step as f64);
            }
            let mut g = Grid::new(w, h);
            let clip = g.area();
            let th = theme();
            let o = Opts { theme: &th, ground: P.bg1, focus: Focus::On };
            let at = match &c {
                Control::Area(a) => text_area(&mut g, clip, a, &o, clip),
                Control::Text(f) => text_field(&mut g, clip, f, &o, clip),
                _ => unreachable!(),
            };
            let (x, y) = at.unwrap_or_else(|| panic!("case {case}: no cursor in view for {c:?} at {w}x{h}\n{}", g.to_styled_text(&names())));
            assert_eq!(
                g.get(x, y).unwrap().style.bg,
                Some(th.cursor),
                "case {case}: the cell at the cursor is not the block\n{}",
                g.to_styled_text(&names())
            );
        }
    }

    /// sulin, 2026-12-16: "if there is a form enter moves to the next cell works, tab and shift
    /// tab would also be nice". A form is never sent before its button.
    #[test]
    fn enter_in_a_forms_field_moves_to_the_next_and_only_the_button_sends() {
        let mut f = Form::new(
            vec![Field::new("a", "A", Control::Text(TextField::new().with_text("x"))), Field::new("b", "B", Control::Text(TextField::new()))],
            "Send",
        );
        assert_eq!((f.handle(&key(Key::Enter), 0.0), f.focus()), (Reply::Consumed, 1), "Enter in a field moves on");
        assert_eq!((f.handle(&key(Key::Enter), 0.0), f.focus()), (Reply::Consumed, 2), "from the last field, to the button");
        assert_eq!(f.handle(&key(Key::Enter), 0.0), Reply::Submit, "Enter on the button sends");
        assert_eq!(f.values(), [("a", Value::Text("x".into())), ("b", Value::Text(String::new()))]);
    }

    /// Tab is never text in a form: a tab typed into an answer would be invisible there and is
    /// four blanks when pasted, so the area gives the key up and the form moves the focus.
    #[test]
    fn tab_and_shift_tab_leave_every_control_of_a_form_the_area_included() {
        let mut f = Form::new(
            vec![
                Field::new("a", "A", Control::Text(TextField::new().with_text("x"))),
                Field::new("n", "N", Control::Area(TextArea::new().with_text("one\ntwo"))),
                Field::new("c", "C", Control::Choice(Choice::new(&["p", "q"]).with_other("other…"))),
            ],
            "Send",
        );
        let mut press = |ev: Event| (f.handle(&ev, 0.0), f.focus());
        assert_eq!(press(key(Key::Tab)), (Reply::Consumed, 1), "into the area");
        assert_eq!(press(key(Key::Tab)), (Reply::Consumed, 2), "and out of it");
        // Shift-Tab as a terminal sends it: CSI Z, or Tab with shift under the kitty keyboard protocol
        assert_eq!(press(key(Key::BackTab)), (Reply::Consumed, 1), "back into the area");
        assert_eq!(press(shift(Key::Tab)), (Reply::Consumed, 0), "and out of it backwards");
        assert_eq!(press(shift(Key::Tab)), (Reply::Consumed, 3), "round to the button");
        assert_eq!(press(key(Key::Tab)), (Reply::Consumed, 0), "and round to the first field");
        assert_eq!(f.values()[..2], [("a", Value::Text("x".into())), ("n", Value::Text("one\ntwo".into()))], "no Tab was typed");
    }
}
