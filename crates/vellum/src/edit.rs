//! Text editing as a pure state machine: a buffer, a cursor and a selection ([`Editor`]), one
//! change to them ([`Edit`]), and the key that asks for each change ([`binding`]). Nothing here
//! draws or reads a clock; `controls` puts an `Editor` in a field and draws it.
//!
//! What an `Editor` holds is always true of it, whatever was typed or pasted:
//!
//! - the text is NFC, with no control character but `\n` (and that only when multi-line), so
//!   what the buffer holds is what [`crate::Grid::put_clipped`] draws, cell for cell;
//! - the cursor and the selection's other end sit on grapheme boundaries: a wide glyph, an
//!   emoji sequence or a base with its marks is entered, crossed and deleted whole;
//! - the text is at most `max_len` graphemes and about [`MAX_BYTES`] bytes.
//!
//! The keys are readline's (emacs mode), since a terminal user's hands already know them; the
//! table is [`binding`]'s documentation.

use crate::input::{Key, Mods};
use crate::text::{grapheme_width, nfc};
use std::borrow::Cow;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// Bytes a buffer takes at most, whatever `max_len` says: a paste can be a megabyte
/// (`input::PASTE_MAX`), and every edit walks the buffer.
pub const MAX_BYTES: usize = 64 * 1024;

/// Where a change reaches from the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    /// One grapheme back, forward.
    Left,
    Right,
    /// To the start of the word before the cursor, the end of the word after it. A word is a
    /// run of letters, digits and `_` (so a CJK run is one word).
    WordLeft,
    WordRight,
    /// Back over blanks, then to the start of the run of non-blanks: readline's
    /// `unix-word-rubout`, which takes `a/long/path` in one go.
    SpaceLeft,
    /// The start and end of the line the cursor is in (the text between two `\n`).
    LineStart,
    LineEnd,
    /// The start and end of the text.
    Start,
    End,
}

/// One change to an [`Editor`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    /// Put text at the cursor, in place of the selection if there is one. Typed characters and
    /// a paste both arrive here; the text is cleaned on the way in ([`Editor`]'s invariants).
    Insert(String),
    /// Move the cursor and drop the selection.
    Move(Motion),
    /// Move the cursor and keep the selection's other end where it is.
    Select(Motion),
    /// Remove the selection, or with none the text between the cursor and the motion's end.
    Delete(Motion),
    /// As `Delete`, and keep what was removed for `Yank`.
    Kill(Motion),
    /// Insert what the last `Kill` removed.
    Yank,
}

/// The edit a key asks for, or `None` for a key that is not an editing key (Enter, Esc, Tab,
/// the vertical arrows and anything unbound are the field's or its owner's).
///
/// | Key | Edit |
/// |---|---|
/// | a character | insert it |
/// | `←` `→`, `C-b` `C-f` | one grapheme |
/// | `C-←` `C-→`, `M-←` `M-→`, `M-b` `M-f` | one word |
/// | `Home` `End`, `C-a` `C-e` | start and end of the line |
/// | `C-Home` `C-End` | start and end of the text |
/// | Shift with an arrow, `Home` or `End` | the same motion, selecting |
/// | `Backspace`, `C-h` | delete back (or the selection) |
/// | `Delete`, `C-d` | delete forward (or the selection) |
/// | `C-w` | kill back to the last blank |
/// | `M-Backspace`, `C-Backspace` | kill the word before |
/// | `M-d`, `M-Delete`, `C-Delete` | kill the word after |
/// | `C-u` | kill to the start of the line |
/// | `C-k` | kill to the end of the line |
/// | `C-y` | yank the last kill |
pub fn binding(key: Key, m: Mods) -> Option<Edit> {
    use Edit::*;
    use Motion::*;
    let go = |to: Motion| if m.shift { Select(to) } else { Move(to) };
    let plain = !m.ctrl && !m.alt;
    Some(match key {
        Key::Char(c) if plain => Insert(c.to_string()),
        Key::Left if plain => go(Left),
        Key::Right if plain => go(Right),
        Key::Left => go(WordLeft),
        Key::Right => go(WordRight),
        Key::Home if m.ctrl => go(Start),
        Key::End if m.ctrl => go(End),
        Key::Home => go(LineStart),
        Key::End => go(LineEnd),
        Key::Backspace if plain => Delete(Left),
        Key::Backspace => Kill(WordLeft),
        Key::Delete if plain => Delete(Right),
        Key::Delete => Kill(WordRight),
        Key::Char(c) if m.ctrl && !m.alt => match c {
            'a' => Move(LineStart),
            'e' => Move(LineEnd),
            'b' => Move(Left),
            'f' => Move(Right),
            'h' => Delete(Left),
            'd' => Delete(Right),
            'w' => Kill(SpaceLeft),
            'u' => Kill(LineStart),
            'k' => Kill(LineEnd),
            'y' => Yank,
            _ => return None,
        },
        Key::Char(c) if m.alt && !m.ctrl => match c {
            'b' => Move(WordLeft),
            'f' => Move(WordRight),
            'd' => Kill(WordRight),
            _ => return None,
        },
        _ => return None,
    })
}

/// A text buffer with a cursor, a selection and a kill buffer. See the module docs for what
/// always holds of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Editor {
    text: String,
    /// A byte offset into `text`, on a grapheme boundary.
    cursor: usize,
    /// The selection's other end, when there is one: never equal to `cursor`.
    anchor: Option<usize>,
    kill: String,
    multiline: bool,
    max_len: Option<usize>,
}

impl Editor {
    /// One line: a newline typed or pasted becomes a blank.
    pub fn line() -> Editor {
        Editor::default()
    }

    /// Many lines: `\n` is kept.
    pub fn lines() -> Editor {
        Editor { multiline: true, ..Editor::default() }
    }

    /// At most `n` graphemes; what would not fit is not inserted.
    pub fn with_max_len(mut self, n: usize) -> Editor {
        self.max_len = Some(n);
        self
    }

    /// Start from `text`, cleaned like anything inserted, with the cursor at its end.
    pub fn with_text(mut self, text: &str) -> Editor {
        self.set_text(text);
        self
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn is_multiline(&self) -> bool {
        self.multiline
    }

    pub fn max_len(&self) -> Option<usize> {
        self.max_len
    }

    /// The text's length in graphemes: what `max_len` counts.
    pub fn len(&self) -> usize {
        self.text.graphemes(true).count()
    }

    /// The cursor: a byte offset into [`Editor::text`], on a grapheme boundary.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The selected bytes, when anything is selected.
    pub fn selection(&self) -> Option<Range<usize>> {
        self.anchor.map(|a| a.min(self.cursor)..a.max(self.cursor))
    }

    /// Replace everything; the cursor goes to the end and the selection and kill buffer stay out.
    pub fn set_text(&mut self, text: &str) {
        self.text.clear();
        self.cursor = 0;
        self.anchor = None;
        self.insert(text);
    }

    /// Put the cursor at byte `at` (moved up to the next grapheme boundary, the end at most).
    /// With `select` the selection's other end stays, or starts where the cursor was.
    pub fn set_cursor(&mut self, at: usize, select: bool) {
        let to = boundary_from(&self.text, at);
        self.anchor = if select { self.anchor.or(Some(self.cursor)).filter(|a| *a != to) } else { None };
        self.cursor = to;
    }

    /// Carry out one edit. True when the text, the cursor or the selection changed.
    pub fn apply(&mut self, e: &Edit) -> bool {
        // an edit that leaves all three as they were changed nothing: one over a selection
        // drops the selection, and any other changes the length or the cursor
        let was = (self.text.len(), self.cursor, self.anchor);
        match e {
            Edit::Insert(s) => self.insert(s),
            Edit::Move(m) => {
                // a selection collapses to the end the motion points at
                let to = match (self.selection(), m) {
                    (Some(r), Motion::Left) => r.start,
                    (Some(r), Motion::Right) => r.end,
                    _ => self.target(*m),
                };
                self.set_cursor(to, false);
            }
            Edit::Select(m) => self.set_cursor(self.target(*m), true),
            Edit::Delete(m) | Edit::Kill(m) => {
                let to = self.target(*m);
                let range = self.selection().unwrap_or(to.min(self.cursor)..to.max(self.cursor));
                let cut = self.remove(range);
                if matches!(e, Edit::Kill(_)) && !cut.is_empty() {
                    self.kill = cut;
                }
            }
            Edit::Yank => {
                let k = self.kill.clone();
                self.insert(&k);
            }
        }
        was != (self.text.len(), self.cursor, self.anchor)
    }

    /// Where a motion ends, from the cursor.
    fn target(&self, m: Motion) -> usize {
        let (t, c) = (self.text.as_str(), self.cursor);
        // back from `i` while the grapheme before it passes `keep`; forward likewise
        let back = |mut i: usize, keep: &dyn Fn(&str) -> bool| {
            while let Some(g) = t[..i].graphemes(true).next_back().filter(|g| keep(g)) {
                i -= g.len();
            }
            i
        };
        let fwd = |mut i: usize, keep: &dyn Fn(&str) -> bool| {
            while let Some(g) = t[i..].graphemes(true).next().filter(|g| keep(g)) {
                i += g.len();
            }
            i
        };
        match m {
            Motion::Left => c - t[..c].graphemes(true).next_back().map_or(0, str::len),
            Motion::Right => c + t[c..].graphemes(true).next().map_or(0, str::len),
            Motion::WordLeft => back(back(c, &|g| !is_word(g)), &is_word),
            Motion::WordRight => fwd(fwd(c, &|g| !is_word(g)), &is_word),
            Motion::SpaceLeft => back(back(c, &is_blank), &|g| !is_blank(g)),
            Motion::LineStart => t[..c].rfind('\n').map_or(0, |i| i + 1),
            Motion::LineEnd => t[c..].find('\n').map_or(t.len(), |i| c + i),
            Motion::Start => 0,
            Motion::End => t.len(),
        }
    }

    /// Insert at the cursor, over the selection: cleaned, and cut to what `max_len` and
    /// `MAX_BYTES` leave room for.
    fn insert(&mut self, s: &str) {
        if let Some(r) = self.selection() {
            self.remove(r);
        }
        let clean = sanitize(s, self.multiline);
        let room = self.max_len.map_or(usize::MAX, |max| max.saturating_sub(self.len()));
        let bytes = MAX_BYTES.saturating_sub(self.text.len());
        // The longest run of whole graphemes that can fit both. Two more than there is room
        // for: the first may join the grapheme before the cursor and the last the one after
        // (a mark typed after its base adds no grapheme), and only the join itself can tell.
        let take =
            clean.grapheme_indices(true).map(|(i, g)| i + g.len()).take(room.saturating_add(2)).take_while(|end| *end <= bytes).last().unwrap_or(0);
        self.text.insert_str(self.cursor, &clean[..take]);
        self.cursor += take;
        self.settle();
        // then give back what was put in, a grapheme at a time, until the count fits
        while self.max_len.is_some_and(|max| self.len() > max) && self.cursor > 0 {
            let from = self.target(Motion::Left);
            self.remove(from..self.cursor);
        }
    }

    /// Remove a byte range (on grapheme boundaries); the cursor lands where it was. Returns the
    /// removed text.
    fn remove(&mut self, r: Range<usize>) -> String {
        let cut: String = self.text.drain(r.clone()).collect();
        self.cursor = r.start;
        self.settle();
        cut
    }

    /// After a change: the text NFC again, the cursor on a grapheme boundary, no selection.
    /// A join can compose (`e`, then a combining acute typed after it) or merge two graphemes
    /// into one (a ZWJ typed between two emoji): the cursor then moves to the end of the
    /// grapheme it landed in.
    fn settle(&mut self) {
        if let Cow::Owned(head) = nfc(&self.text[..self.cursor]) {
            self.text.replace_range(..self.cursor, &head);
            self.cursor = head.len();
        }
        if let Cow::Owned(whole) = nfc(&self.text) {
            self.text = whole;
        }
        self.cursor = boundary_from(&self.text, self.cursor);
        self.anchor = None;
    }
}

/// The first grapheme boundary of `t` at or after byte `at`; the end when there is none.
fn boundary_from(t: &str, at: usize) -> usize {
    if at >= t.len() {
        return t.len();
    }
    t.grapheme_indices(true).map(|(i, _)| i).find(|i| *i >= at).unwrap_or(t.len())
}

fn is_word(g: &str) -> bool {
    g.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_')
}

fn is_blank(g: &str) -> bool {
    g.chars().next().is_some_and(char::is_whitespace)
}

/// Text as a buffer may hold it: NFC; a line break in any spelling is `\n`, or a blank in a
/// one-line buffer (after the breaks at either end of the text are dropped, so a pasted line
/// keeps no trailing blank); a tab is four blanks, since a tab has no cell width of its own;
/// every other control character and the soft hyphen (which no terminal agrees on) are dropped.
fn sanitize(s: &str, multiline: bool) -> String {
    const BREAKS: [char; 5] = ['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'];
    let s = if multiline { s } else { s.trim_matches(BREAKS) };
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}' => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(if multiline { '\n' } else { ' ' });
            }
            '\t' => out.push_str("    "),
            '\u{AD}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    nfc(&out).into_owned()
}

/// One visual line of soft-wrapped text: the bytes it shows, and whether it ends its
/// paragraph (the next line then starts after a `\n`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub range: Range<usize>,
    pub hard_end: bool,
}

/// Soft-wrap `text` to lines of at most `width` cells, as byte ranges into it, so a cursor
/// offset maps to a row and a column and back. Every byte but a `\n` is in exactly one line.
///
/// A line breaks before a word that does not fit, and inside a word longer than a line; a
/// wide glyph is a word by itself, so CJK text breaks between any two of its characters. The
/// blanks before a break stay on the line they end and may run past `width`: they hang, as
/// in any editor, so no line starts with the blank that separated two words. The caller
/// clips them. There is always at least one line.
pub fn wrap_lines(text: &str, width: usize) -> Vec<Line> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut at = 0;
    for para in text.split('\n') {
        let (base, mut start) = (at, 0);
        // the line so far: its width, and where its last word began (byte, and width before it)
        let (mut w, mut word, mut in_word) = (0usize, None::<(usize, usize)>, false);
        let mut after_wide = false;
        for (i, g) in para.grapheme_indices(true) {
            let gw = grapheme_width(g);
            let blank = is_blank(g);
            if !blank && (!in_word || gw == 2 || after_wide) {
                word = Some((i, w));
            }
            in_word = !blank;
            after_wide = gw == 2;
            if !blank && w + gw > width && i > start {
                // before the word when it began on this line and is not the line's first; else here
                let (cut, kept) = match word {
                    Some((ws, ww)) if ws > start => (ws, w - ww),
                    _ => (i, 0),
                };
                lines.push(Line { range: base + start..base + cut, hard_end: false });
                start = cut;
                w = kept;
                word = Some((cut, 0));
            }
            w += gw;
        }
        lines.push(Line { range: base + start..base + para.len(), hard_end: true });
        at += para.len() + 1;
    }
    lines
}

/// The row of `lines` that shows byte `at`: the last line starting at or before it, so a
/// cursor at a soft break is at the start of the next line, where typing would put the text.
pub fn row_of(lines: &[Line], at: usize) -> usize {
    lines.iter().rposition(|l| l.range.start <= at).unwrap_or(0)
}

/// The byte in `line` whose cell column is nearest to `col` without passing it: where a
/// vertical move or a click lands. A column inside a wide glyph is the glyph's start.
pub fn offset_at(text: &str, line: &Line, col: usize) -> usize {
    let mut x = 0;
    for (i, g) in text[line.range.clone()].grapheme_indices(true) {
        let gw = grapheme_width(g);
        if x + gw > col || (gw == 0 && x >= col) {
            return line.range.start + i;
        }
        x += gw;
    }
    line.range.end
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none() -> Mods {
        Mods::default()
    }
    fn ctrl() -> Mods {
        Mods { ctrl: true, ..Mods::default() }
    }
    fn alt() -> Mods {
        Mods { alt: true, ..Mods::default() }
    }
    fn shift() -> Mods {
        Mods { shift: true, ..Mods::default() }
    }

    /// Type `keys` into `e`: each a key with its modifiers.
    fn press(e: &mut Editor, keys: &[(Key, Mods)]) {
        for (k, m) in keys {
            if let Some(edit) = binding(*k, *m) {
                e.apply(&edit);
            }
        }
    }

    /// The buffer with `|` at the cursor and `[` `]` around the selection.
    fn show(e: &Editor) -> String {
        let mut s = e.text().to_string();
        match e.selection() {
            Some(r) => {
                s.insert(r.end, ']');
                s.insert(r.start, '[');
            }
            None => s.insert(e.cursor(), '|'),
        }
        s
    }

    fn at(text: &str, cursor: usize) -> Editor {
        let mut e = Editor::lines().with_text(text);
        e.set_cursor(cursor, false);
        e
    }

    #[test]
    fn typing_inserts_at_the_cursor_and_the_arrows_cross_whole_graphemes() {
        let mut e = Editor::line();
        for c in "日本👍e".chars() {
            e.apply(&Edit::Insert(c.to_string()));
        }
        // a combining mark typed after its base composes with it
        e.apply(&Edit::Insert("\u{301}".into()));
        assert_eq!(show(&e), "日本👍é|");
        press(&mut e, &[(Key::Left, none()), (Key::Left, none())]);
        assert_eq!(show(&e), "日本|👍é");
        e.apply(&Edit::Insert("x".into()));
        press(&mut e, &[(Key::Right, none())]);
        assert_eq!(show(&e), "日本x👍|é");
        press(&mut e, &[(Key::Backspace, none()), (Key::Delete, none())]);
        assert_eq!(show(&e), "日本x|");
    }

    #[test]
    fn a_sequence_is_one_step_and_a_joiner_typed_between_two_emoji_merges_them() {
        let family = "👨\u{200D}👩\u{200D}👧";
        let mut e = Editor::line().with_text(&format!("a{family}🇯🇵e\u{301}\u{302}"));
        let mut stops = vec![e.cursor()];
        while e.apply(&Edit::Move(Motion::Left)) {
            stops.push(e.cursor());
        }
        // the end, before the doubly accented e, before the flag, before the family, the start
        assert_eq!(stops.len(), 5, "{stops:?}");
        let mut e = Editor::line().with_text("👩💻");
        e.apply(&Edit::Move(Motion::Left));
        e.apply(&Edit::Insert("\u{200D}".into()));
        assert_eq!(show(&e), "👩\u{200D}💻|", "the cursor leaves the grapheme the joiner made");
        e.apply(&Edit::Delete(Motion::Left));
        assert_eq!(show(&e), "|");
    }

    #[test]
    fn readline_keys_move_and_kill() {
        let mut e = Editor::line().with_text("git commit  -m path/to/file.rs");
        press(&mut e, &[(Key::Char('w'), ctrl())]);
        assert_eq!(show(&e), "git commit  -m |", "C-w takes back to the blank, the slashes with it");
        press(&mut e, &[(Key::Backspace, alt())]);
        assert_eq!(show(&e), "git commit  -|", "M-Backspace takes a word of letters");
        press(&mut e, &[(Key::Char('a'), ctrl()), (Key::Char('f'), alt()), (Key::Char('f'), alt())]);
        assert_eq!(show(&e), "git commit|  -");
        press(&mut e, &[(Key::Char('b'), alt())]);
        assert_eq!(show(&e), "git |commit  -");
        press(&mut e, &[(Key::Char('k'), ctrl())]);
        assert_eq!(show(&e), "git |");
        press(&mut e, &[(Key::Char('a'), ctrl()), (Key::Char('y'), ctrl())]);
        assert_eq!(show(&e), "commit  -|git ", "C-y puts the last kill back at the cursor");
        press(&mut e, &[(Key::Char('e'), ctrl()), (Key::Char('u'), ctrl())]);
        assert_eq!(show(&e), "|");
        press(&mut e, &[(Key::Char('y'), ctrl()), (Key::Char('b'), ctrl()), (Key::Char('d'), ctrl()), (Key::Char('h'), ctrl())]);
        assert_eq!(show(&e), "commit  -gi|");
        press(&mut e, &[(Key::Left, ctrl()), (Key::Char('d'), alt())]);
        assert_eq!(show(&e), "commit  -|");
    }

    #[test]
    fn a_word_is_letters_digits_and_underscores_in_any_script() {
        let mut e = Editor::line().with_text("snake_case 日本語のテキスト, done");
        let mut stops = Vec::new();
        while e.apply(&Edit::Move(Motion::WordLeft)) {
            stops.push(show(&e));
        }
        assert_eq!(stops, ["snake_case 日本語のテキスト, |done", "snake_case |日本語のテキスト, done", "|snake_case 日本語のテキスト, done"]);
    }

    #[test]
    fn shift_selects_and_typing_replaces_the_selection() {
        let mut e = Editor::line().with_text("one two three");
        press(&mut e, &[(Key::Left, Mods { shift: true, ctrl: true, alt: false })]);
        assert_eq!(show(&e), "one two [three]");
        press(&mut e, &[(Key::Home, shift())]);
        assert_eq!(show(&e), "[one two three]");
        press(&mut e, &[(Key::Right, shift()), (Key::Right, shift()), (Key::Right, shift())]);
        assert_eq!(show(&e), "one[ two three]");
        // a plain arrow collapses to the end it points at
        press(&mut e, &[(Key::Left, none())]);
        assert_eq!(show(&e), "one| two three");
        press(&mut e, &[(Key::Right, Mods { shift: true, alt: true, ctrl: false })]);
        assert_eq!(show(&e), "one[ two] three");
        assert!(e.apply(&Edit::Insert("X".into())), "replacing three bytes by one is a change");
        assert_eq!(show(&e), "oneX| three");
        press(&mut e, &[(Key::Home, shift()), (Key::Char('w'), ctrl())]);
        assert_eq!(show(&e), "| three", "a kill takes the selection, whatever its motion");
        press(&mut e, &[(Key::End, none()), (Key::Char('y'), ctrl())]);
        assert_eq!(show(&e), " threeoneX|");
        // an insert the same length as the selection it replaces is still a change
        press(&mut e, &[(Key::Left, shift())]);
        assert!(e.apply(&Edit::Insert("Y".into())));
        assert_eq!(show(&e), " threeoneY|");
    }

    #[test]
    fn a_paste_is_cleaned_on_the_way_in() {
        let mut one = Editor::line();
        one.apply(&Edit::Insert("\r\n  first\tline\r\nsecond\x1b[31m line\u{AD}\x07\n\n".into()));
        assert_eq!(one.text(), "  first    line second[31m line", "one line: breaks are blanks, none left at the ends");
        let mut many = Editor::lines();
        many.apply(&Edit::Insert("a\r\nb\rc\u{2028}d\x00e\u{301}".into()));
        assert_eq!(many.text(), "a\nb\nc\nd\u{e9}");
    }

    #[test]
    fn max_len_counts_graphemes_and_cuts_what_does_not_fit() {
        let mut e = Editor::line().with_max_len(4);
        e.apply(&Edit::Insert("日本👨\u{200D}👩\u{200D}👧e\u{301}xyz".into()));
        assert_eq!(e.text(), "日本👨\u{200D}👩\u{200D}👧é");
        assert!(!e.apply(&Edit::Insert("z".into())), "full: nothing changes");
        // a mark that joins the last grapheme adds none
        assert!(e.apply(&Edit::Insert("\u{302}".into())));
        assert_eq!(e.len(), 4);
        press(&mut e, &[(Key::Left, shift())]);
        e.apply(&Edit::Insert("ab".into()));
        assert_eq!(e.text(), "日本👨\u{200D}👩\u{200D}👧a", "over a selection there is room for one");
    }

    #[test]
    fn lines_have_starts_and_ends_and_a_kill_at_the_end_joins_them() {
        let mut e = at("one\ntwo\nthree", 5);
        press(&mut e, &[(Key::Char('a'), ctrl())]);
        assert_eq!(show(&e), "one\n|two\nthree");
        press(&mut e, &[(Key::Char('e'), ctrl())]);
        assert_eq!(show(&e), "one\ntwo|\nthree");
        press(&mut e, &[(Key::Char('k'), ctrl())]);
        assert_eq!(show(&e), "one\ntwo|\nthree", "nothing between the cursor and the line's end: C-k kills nothing");
        press(&mut e, &[(Key::Delete, none()), (Key::Char('u'), ctrl())]);
        assert_eq!(show(&e), "one\n|three");
        press(&mut e, &[(Key::Home, ctrl()), (Key::End, Mods { ctrl: true, shift: true, alt: false })]);
        assert_eq!(show(&e), "[one\nthree]");
    }

    #[test]
    fn set_cursor_lands_on_a_grapheme_boundary() {
        let mut e = Editor::line().with_text("a日👍b");
        for (asked, lands) in [(0, 0), (1, 1), (2, 4), (3, 4), (4, 4), (5, 8), (8, 8), (9, 9), (500, 9)] {
            e.set_cursor(asked, false);
            assert_eq!(e.cursor(), lands, "asked {asked}");
        }
    }

    #[test]
    fn wrap_breaks_before_a_word_and_lets_blanks_hang() {
        let text = "the quick  brown fox\n\nsupercalifragilistic 日本語のテキスト";
        let show = |w: usize| {
            wrap_lines(text, w).iter().map(|l| format!("{}{}", &text[l.range.clone()], if l.hard_end { "$" } else { "" })).collect::<Vec<_>>()
        };
        assert_eq!(show(80), ["the quick  brown fox$", "$", "supercalifragilistic 日本語のテキスト$"]);
        // "the quick  " is eleven cells in a line of nine: the blanks hang, "brown" starts clean
        assert_eq!(show(9), ["the quick  ", "brown fox$", "$", "supercali", "fragilist", "ic 日本語", "のテキス", "ト$"]);
        assert_eq!(show(5), ["the ", "quick  ", "brown ", "fox$", "$", "super", "calif", "ragil", "istic ", "日本", "語の", "テキ", "スト$"]);
        // narrower than a wide glyph: one a line, never an empty line or a loop
        assert_eq!(wrap_lines("日本", 1).len(), 2);
        assert_eq!(wrap_lines("", 0), [Line { range: 0..0, hard_end: true }]);
    }

    #[test]
    fn an_offset_maps_to_a_row_and_a_column_and_back() {
        let text = "the quick brown\nfox 日本語";
        let lines = wrap_lines(text, 9);
        assert_eq!(lines.iter().map(|l| &text[l.range.clone()]).collect::<Vec<_>>(), ["the quick ", "brown", "fox 日本", "語"]);
        // the byte at a soft break belongs to the line it starts
        assert_eq!([0, 9, 10, 15, 16, 26, 29].map(|at| row_of(&lines, at)), [0, 0, 1, 1, 2, 3, 3]);
        assert_eq!(offset_at(text, &lines[0], 4), 4);
        assert_eq!(offset_at(text, &lines[1], 40), 15, "past the end: the line's end");
        // a column inside a wide glyph is the glyph's start
        assert_eq!([4, 5, 6, 7, 8].map(|col| offset_at(text, &lines[2], col)), [20, 20, 23, 23, 26]);
    }

    // The editing model against random scripts. A linear congruential generator: a failing
    // case reproduces from its number.
    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) % n as u64) as usize
        }
        fn pick<T: Copy>(&mut self, of: &[T]) -> T {
            of[self.below(of.len())]
        }
    }

    /// Text that breaks naive editors: wide, zero-width, joined, decomposed, control, breaks.
    const PIECES: [&str; 24] = [
        "a",
        "Z",
        " ",
        "  ",
        "_",
        "-",
        "日",
        "本語",
        "👍",
        "👨\u{200D}👩\u{200D}👧",
        "\u{200D}",
        "🇯",
        "🇵",
        "e\u{301}",
        "\u{301}",
        "\u{302}\u{303}",
        "\u{FE0F}",
        "❤\u{FE0F}",
        "\n",
        "\r\n",
        "\t",
        "\x1b[2J",
        "\u{AD}",
        "한",
    ];
    const MOTIONS: [Motion; 9] = [
        Motion::Left,
        Motion::Right,
        Motion::WordLeft,
        Motion::WordRight,
        Motion::SpaceLeft,
        Motion::LineStart,
        Motion::LineEnd,
        Motion::Start,
        Motion::End,
    ];

    fn any_text(r: &mut Rng, pieces: usize) -> String {
        (0..r.below(pieces + 1)).map(|_| r.pick(&PIECES)).collect()
    }

    fn any_edit(r: &mut Rng) -> Edit {
        match r.below(12) {
            0..=3 => Edit::Insert(any_text(r, 3)),
            4 | 5 => Edit::Move(r.pick(&MOTIONS)),
            6 | 7 => Edit::Select(r.pick(&MOTIONS)),
            8 | 9 => Edit::Delete(r.pick(&MOTIONS)),
            10 => Edit::Kill(r.pick(&MOTIONS)),
            _ => Edit::Yank,
        }
    }

    /// What always holds of an editor (the module docs), checked from outside.
    fn assert_sound(e: &Editor, what: &str) {
        let t = e.text();
        let bounds: Vec<usize> = t.grapheme_indices(true).map(|(i, _)| i).chain([t.len()]).collect();
        assert!(bounds.contains(&e.cursor()), "{what}: the cursor {} is inside a grapheme of {t:?}", e.cursor());
        if let Some(r) = e.selection() {
            assert!(r.start < r.end && bounds.contains(&r.start) && bounds.contains(&r.end), "{what}: the selection {r:?} of {t:?}");
        }
        assert!(nfc(t) == t, "{what}: {t:?} is not NFC");
        assert!(!t.chars().any(|c| c == '\u{AD}' || (c.is_control() && !(c == '\n' && e.is_multiline()))), "{what}: {t:?} holds a control character");
        if let Some(max) = e.max_len() {
            assert!(e.len() <= max, "{what}: {} graphemes of {t:?}, more than {max}", e.len());
        }
    }

    #[test]
    fn fuzz_no_script_panics_and_the_cursor_stays_on_a_grapheme_boundary() {
        let mut r = Rng(0x9e37_79b9_7f4a_7c15);
        for case in 0..3000 {
            let mut e = if r.below(2) == 0 { Editor::line() } else { Editor::lines() };
            if r.below(3) == 0 {
                e = e.with_max_len(r.below(12));
            }
            e.set_text(&any_text(&mut r, 6));
            assert_sound(&e, &format!("case {case}, at the start"));
            for step in 0..40 {
                let edit = any_edit(&mut r);
                let was = e.clone();
                let changed = e.apply(&edit);
                assert_sound(&e, &format!("case {case}, step {step}: {edit:?} on {:?}", show(&was)));
                // the kill buffer is not part of what `apply` reports on
                let same = (e.text(), e.cursor(), e.selection()) == (was.text(), was.cursor(), was.selection());
                assert_eq!(changed, !same, "case {case}, step {step}: {edit:?} on {:?} gave {:?}", show(&was), show(&e));
                if r.below(8) == 0 {
                    e.set_cursor(r.below(e.text().len() + 3), r.below(2) == 0);
                    assert_sound(&e, &format!("case {case}, step {step}: set_cursor"));
                }
            }
        }
    }

    /// The buffer round-trips: what goes in comes out, however it goes in, and comes out again
    /// when it is taken back.
    #[test]
    fn fuzz_the_buffer_round_trips() {
        let mut r = Rng(0x0123_4567_89ab_cdef);
        for case in 0..1500 {
            let multiline = r.below(2) == 0;
            let new = || if multiline { Editor::lines() } else { Editor::line() };
            let text = any_text(&mut r, 8);
            let whole = new().with_text(&text);
            // cleaning is idempotent: the buffer's own text goes back in unchanged
            assert_eq!(new().with_text(whole.text()).text(), whole.text(), "case {case}: {text:?}");
            // one paste, or the same characters typed one by one
            let mut typed = new();
            for c in whole.text().chars() {
                typed.apply(&Edit::Insert(c.to_string()));
            }
            assert_eq!(typed.text(), whole.text(), "case {case}: typed {text:?}");
            // killed whole and yanked back
            let mut e = whole.clone();
            e.apply(&Edit::Move(Motion::Start));
            e.apply(&Edit::Select(Motion::End));
            e.apply(&Edit::Kill(Motion::Left));
            assert!(e.is_empty(), "case {case}: a kill of everything left {:?}", e.text());
            e.apply(&Edit::Yank);
            assert_eq!((e.text(), e.cursor()), (whole.text(), whole.text().len()), "case {case}: yanked {text:?}");
            // an insert anywhere leaves a sound buffer
            let mut e = whole.clone();
            e.set_cursor(r.below(e.text().len() + 1), false);
            let ins = any_text(&mut r, 4);
            e.apply(&Edit::Insert(ins.clone()));
            assert_sound(&e, &format!("case {case}: {ins:?} into {text:?}"));
            // backspace from the end empties it, one grapheme a press and no more presses than that
            let mut e = whole.clone();
            let n = e.len();
            for _ in 0..n {
                assert!(e.apply(&Edit::Delete(Motion::Left)), "case {case}: backspace stopped early in {:?}", show(&e));
            }
            assert!(e.is_empty(), "case {case}: {n} backspaces left {:?} of {text:?}", e.text());
        }
    }

    #[test]
    fn fuzz_wrap_covers_every_byte_once_and_maps_offsets_both_ways() {
        let mut r = Rng(0xfeed_beef_cafe_f00d);
        for case in 0..2000 {
            let e = Editor::lines().with_text(&any_text(&mut r, 14));
            let (t, width) = (e.text(), r.below(12));
            let lines = wrap_lines(t, width);
            assert!(!lines.is_empty(), "case {case}");
            let mut at = 0;
            for (i, l) in lines.iter().enumerate() {
                assert_eq!(l.range.start, at, "case {case}: line {i} of {t:?} at width {width}: {lines:?}");
                assert!(t.is_char_boundary(l.range.start) && t.is_char_boundary(l.range.end), "case {case}");
                // the blanks that hang past the width are not held to it
                let mut shown = &t[l.range.clone()];
                while let Some(g) = shown.graphemes(true).next_back().filter(|g| is_blank(g)) {
                    shown = &shown[..shown.len() - g.len()];
                }
                let over = crate::text::width(shown) > width.max(1) && shown.graphemes(true).count() > 1;
                assert!(!over, "case {case}: line {i} {shown:?} is wider than {width}");
                assert!(l.hard_end || l.range.end > l.range.start, "case {case}: an empty soft line in {t:?} at width {width}");
                at = l.range.end + l.hard_end as usize;
            }
            assert_eq!(at, t.len() + 1, "case {case}: the lines of {t:?} end at {at}");
            // every grapheme boundary is on a row, at a column that leads back to it
            for b in t.grapheme_indices(true).map(|(i, _)| i).chain([t.len()]) {
                let row = row_of(&lines, b);
                let l = &lines[row];
                assert!(l.range.start <= b && b <= l.range.end, "case {case}: byte {b} of {t:?} is not in its row {l:?}");
                let col = crate::text::width(&t[l.range.start..b]);
                let back = offset_at(t, l, col);
                // zero-width graphemes share a column: the first of them is where the column leads
                assert!(back <= b && crate::text::width(&t[back..b]) == 0, "case {case}: byte {b} of {t:?}, row {row} col {col}, led back to {back}");
            }
        }
    }
}
