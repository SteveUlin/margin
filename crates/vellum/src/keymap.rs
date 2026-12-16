//! Vim-style key sequences: a count prefix (`5j`), multi-key bindings (`gg`, `zc`), and a timeout
//! that drops a half-typed sequence, like vim's `timeoutlen`. Generic over the app's action type:
//! the table lives with the app, the state machine here.
//!
//! The design follows modalkit's (the Rust vim-keybinding library iamb uses) in miniature: an app
//! that needs navigation, not text editing, wants the counts and sequences without a modal
//! editor's types (2026-11-08: a few hundred lines beat bridging a pre-1.0 crate's key events).

use crate::input::Key;

/// One key as the keymap sees it: the key and whether ctrl was held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub key: Key,
    pub ctrl: bool,
}

impl Press {
    pub fn ch(c: char) -> Press {
        Press { key: Key::Char(c), ctrl: false }
    }
    pub fn ctrl(c: char) -> Press {
        Press { key: Key::Char(c), ctrl: true }
    }
    pub fn key(key: Key) -> Press {
        Press { key, ctrl: false }
    }
}

/// A binding that did not parse: the spec as written, and the `<Name>` in it that names no key.
/// An app shows it as it prints: `binding "<Dle>x": no key is named <Dle> (the names: ...)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyError {
    /// The whole binding, as the table or the config wrote it.
    pub spec: String,
    /// The name between `<` and `>` that is not a key's.
    pub name: String,
}

/// Every name [`keys`] knows, as an error lists them.
pub const KEY_NAMES: &str =
    "<CR> <Esc> <Space> <Tab> <S-Tab> <BS> <Del> <Ins> <Up> <Down> <Left> <Right> <Home> <End> <PageUp> <PageDown> <F1>..<F12> <lt>, and <C-x> or <C-Name> for ctrl";

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "binding {:?}: no key is named <{}> (the names: {KEY_NAMES})", self.spec, self.name)
    }
}

impl std::error::Error for KeyError {}

/// The key a name stands for, vim's names, whatever their case: `CR`, `Esc`, `F5`, `S-Tab`.
fn named(name: &str) -> Option<Press> {
    let lower = name.to_ascii_lowercase();
    Some(Press::key(match lower.as_str() {
        "cr" | "enter" | "return" => Key::Enter,
        "esc" => Key::Esc,
        "space" => Key::Char(' '),
        "lt" => Key::Char('<'),
        "tab" => Key::Tab,
        "s-tab" => Key::BackTab,
        "bs" => Key::Backspace,
        "del" => Key::Delete,
        "ins" => Key::Insert,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        f => match f.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
            // no leading zero or sign: `<F05>` and `<F+5>` are not names
            Some(n @ 1..=12) if f[1..] == n.to_string() => Key::F(n),
            _ => return None,
        },
    }))
}

/// Parse a binding written vim-style: `gg`, `zc`, `<C-d>`, `<Down>`, `<CR>`, `<Space>`, `<F5>`,
/// `<S-Tab>`, `<C-Left>`; [`KEY_NAMES`] lists the names. A `<Name>` that names no key is an
/// error naming it, and the binding binds nothing: dropping the name would leave the rest
/// bound (`<Dle>x` as a bare `x`). A `<` with no `>` after it is the character `<`; `<lt>` writes
/// one before a `>`.
pub fn keys(spec: &str) -> Result<Vec<Press>, KeyError> {
    let mut out = Vec::new();
    let mut rest = spec;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(end) = rest.find('>') {
                let name = &rest[1..end];
                rest = &rest[end + 1..];
                let ctrl = name.get(..2).filter(|p| p.eq_ignore_ascii_case("c-")).map(|_| &name[2..]);
                let mut one = ctrl.unwrap_or("").chars();
                let press = match (ctrl, one.next(), one.next()) {
                    // `<C-d>`: ctrl and one character, in the case written
                    (Some(_), Some(ch), None) => Some(Press::ctrl(ch)),
                    (Some(key), _, _) => named(key).map(|p| Press { ctrl: true, ..p }),
                    (None, _, _) => named(name),
                };
                out.push(press.ok_or_else(|| KeyError { spec: spec.to_string(), name: name.to_string() })?);
                continue;
            }
        }
        out.push(Press::ch(c));
        rest = &rest[c.len_utf8()..];
    }
    Ok(out)
}

#[derive(Debug, PartialEq)]
pub enum Fed<A> {
    /// A binding matched: the action and its count (1 when none was typed).
    Act(A, u32),
    /// A prefix of some binding, or a count: waiting for more keys.
    Pending,
    /// Nothing matches; the sequence was dropped.
    None,
}

pub struct Keymap<A: Clone> {
    binds: Vec<(Vec<Press>, A)>,
    seq: Vec<Press>,
    count: Option<u32>,
    started: f64,
    /// Seconds a half-typed sequence waits for its next key.
    pub timeout: f64,
}

impl<A: Clone> Keymap<A> {
    /// A keymap of `binds`, or the first binding that does not parse ([`KeyError`] names it and
    /// the name in it that is no key's): a table with a misspelt binding is no table.
    pub fn new(binds: &[(&str, A)]) -> Result<Keymap<A>, KeyError> {
        let binds = binds.iter().map(|(s, a)| Ok((keys(s)?, a.clone()))).collect::<Result<_, KeyError>>()?;
        Ok(Keymap { binds, seq: Vec::new(), count: None, started: 0.0, timeout: 1.0 })
    }

    /// Is a sequence or count half-typed (for a status line)?
    pub fn pending(&self) -> String {
        let mut s = self.count.map(|c| c.to_string()).unwrap_or_default();
        for p in &self.seq {
            if let Key::Char(c) = p.key {
                if p.ctrl {
                    s.push('^');
                }
                s.push(c);
            }
        }
        s
    }

    /// Drop a half-typed sequence that has outlived the timeout; true if one was dropped (so the
    /// app can clear its showcmd without waiting for the next key).
    pub fn expire(&mut self, now: f64) -> bool {
        let half = !self.seq.is_empty() || self.count.is_some();
        if half && now - self.started > self.timeout {
            self.reset();
            return true;
        }
        false
    }

    pub fn reset(&mut self) {
        self.seq.clear();
        self.count = None;
    }

    pub fn feed(&mut self, p: Press, now: f64) -> Fed<A> {
        if (!self.seq.is_empty() || self.count.is_some()) && now - self.started > self.timeout {
            self.reset();
        }
        if self.seq.is_empty() && self.count.is_none() {
            self.started = now;
        }
        // a count: 1-9 starts it, 0 continues it (a bare 0 is a key like any other)
        if self.seq.is_empty() && !p.ctrl {
            if let Key::Char(c @ '0'..='9') = p.key {
                if c != '0' || self.count.is_some() {
                    let d = c as u32 - '0' as u32;
                    self.count = Some(self.count.unwrap_or(0).saturating_mul(10).saturating_add(d).min(9999));
                    return Fed::Pending;
                }
            }
        }
        self.seq.push(p);
        let exact = self.binds.iter().find(|(k, _)| *k == self.seq).map(|(_, a)| a.clone());
        let longer = self.binds.iter().any(|(k, _)| k.len() > self.seq.len() && k.starts_with(&self.seq));
        match (exact, longer) {
            // a binding that is also a prefix of a longer one waits (vim does, until the timeout);
            // margin's table avoids that shape, so exact wins at once
            (Some(a), _) => {
                let n = self.count.unwrap_or(1);
                self.reset();
                Fed::Act(a, n)
            }
            (None, true) => Fed::Pending,
            (None, false) => {
                self.reset();
                Fed::None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq)]
    enum A {
        Down,
        Top,
        Close,
        Half,
    }

    fn km() -> Keymap<A> {
        Keymap::new(&[("j", A::Down), ("<Down>", A::Down), ("gg", A::Top), ("zc", A::Close), ("<C-d>", A::Half)]).unwrap()
    }

    #[test]
    fn counts_sequences_and_ctrl() {
        let mut k = km();
        assert_eq!(k.feed(Press::ch('j'), 0.0), Fed::Act(A::Down, 1));
        assert_eq!(k.feed(Press::ch('1'), 0.0), Fed::Pending);
        assert_eq!(k.feed(Press::ch('2'), 0.0), Fed::Pending);
        assert_eq!(k.pending(), "12");
        assert_eq!(k.feed(Press::ch('j'), 0.1), Fed::Act(A::Down, 12));
        assert_eq!(k.feed(Press::ch('g'), 0.2), Fed::Pending);
        assert_eq!(k.feed(Press::ch('g'), 0.3), Fed::Act(A::Top, 1));
        assert_eq!(k.feed(Press::ctrl('d'), 0.4), Fed::Act(A::Half, 1));
        assert_eq!(k.feed(Press::key(Key::Down), 0.5), Fed::Act(A::Down, 1));
    }

    #[test]
    fn a_stale_or_wrong_sequence_is_dropped() {
        let mut k = km();
        assert_eq!(k.feed(Press::ch('z'), 0.0), Fed::Pending);
        // too slow: the z is forgotten, and c alone binds nothing
        assert_eq!(k.feed(Press::ch('c'), 5.0), Fed::None);
        assert_eq!(k.feed(Press::ch('z'), 6.0), Fed::Pending);
        assert_eq!(k.feed(Press::ch('q'), 6.1), Fed::None, "zq binds nothing");
        assert_eq!(k.feed(Press::ch('j'), 6.2), Fed::Act(A::Down, 1), "and the next key starts fresh");
    }

    /// Every key the parser can report has a name, so every key can be bound.
    #[test]
    fn every_key_has_a_name() {
        let named = [
            ("<CR>", Key::Enter),
            ("<Enter>", Key::Enter),
            ("<Esc>", Key::Esc),
            ("<Tab>", Key::Tab),
            ("<S-Tab>", Key::BackTab),
            ("<BS>", Key::Backspace),
            ("<Del>", Key::Delete),
            ("<Ins>", Key::Insert),
            ("<Up>", Key::Up),
            ("<Down>", Key::Down),
            ("<Left>", Key::Left),
            ("<Right>", Key::Right),
            ("<Home>", Key::Home),
            ("<End>", Key::End),
            ("<PageUp>", Key::PageUp),
            ("<PageDown>", Key::PageDown),
            ("<Space>", Key::Char(' ')),
            ("<lt>", Key::Char('<')),
        ];
        for (spec, key) in named {
            assert_eq!(keys(spec), Ok(vec![Press::key(key)]), "{spec}");
            assert_eq!(keys(&spec.to_lowercase()), Ok(vec![Press::key(key)]), "names read in any case, as vim's do: {spec}");
        }
        for n in 1..=12 {
            assert_eq!(keys(&format!("<F{n}>")), Ok(vec![Press::key(Key::F(n))]));
        }
        assert_eq!(keys("<C-u>"), Ok(vec![Press::ctrl('u')]));
        assert_eq!(keys("<C-Left>g"), Ok(vec![Press { key: Key::Left, ctrl: true }, Press::ch('g')]));
        assert_eq!(keys("<Del>x"), Ok(vec![Press::key(Key::Delete), Press::ch('x')]), "a sequence of two keys, not a bare x");
    }

    /// sulin's decision (2026-12-15): a `<Name>` that names no key is an error, never a silent
    /// nothing. The error holds the binding and the name, and reads as a line a user can act on.
    #[test]
    fn an_unknown_name_is_an_error_that_names_it() {
        let err = keys("g<Dle>x").unwrap_err();
        assert_eq!(err, KeyError { spec: "g<Dle>x".into(), name: "Dle".into() });
        assert_eq!(err.to_string(), format!("binding \"g<Dle>x\": no key is named <Dle> (the names: {KEY_NAMES})"));
        for bad in ["<Bogus>x", "<>", "<F0>", "<F13>", "<F05>", "<C->", "<C-Bogus>", "<S-Up>", "<Down >"] {
            assert!(keys(bad).is_err(), "{bad} names no key");
        }
        // the first bad binding fails the whole table: nothing of it is bound
        let table = Keymap::new(&[("j", A::Down), ("<Dwn>", A::Down), ("<Bogus>", A::Top)]);
        assert_eq!(table.err(), Some(KeyError { spec: "<Dwn>".into(), name: "Dwn".into() }));
    }

    #[test]
    fn specs_parse() {
        assert_eq!(keys("<C-u>"), Ok(vec![Press::ctrl('u')]));
        assert_eq!(keys("<Space>"), Ok(vec![Press::ch(' ')]));
        assert_eq!(keys("]]"), Ok(vec![Press::ch(']'), Press::ch(']')]));
        // a `<` that opens no name is the character
        assert_eq!(keys("<"), Ok(vec![Press::ch('<')]));
        assert_eq!(keys("<<"), Ok(vec![Press::ch('<'), Press::ch('<')]));
        assert_eq!(keys("<lt>>"), Ok(vec![Press::ch('<'), Press::ch('>')]));
    }
}
