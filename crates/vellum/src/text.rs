//! Text: NFC normalisation, grapheme clusters with terminal widths, wrapping and truncation.
//!
//! Why NFC: Zellij 0.45 drops combining characters on their way to the host terminal
//! (ran 2026-11-05: `e` + U+0301 arrived as a bare `e`), so decomposed text would lose its
//! accents. Composing first keeps `é` one codepoint that survives.

use std::borrow::Cow;
use unicode_normalization::{is_nfc_quick, IsNormalized, UnicodeNormalization};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub fn nfc(s: &str) -> Cow<'_, str> {
    match is_nfc_quick(s.chars()) {
        IsNormalized::Yes => Cow::Borrowed(s),
        _ => Cow::Owned(s.nfc().collect()),
    }
}

/// The one normalisation text gets on its way into a [`crate::Grid`]: composed ([`nfc`]), with
/// every soft hyphen (U+00AD) dropped and every tab made a space. `Grid::put_clipped` calls it,
/// and that is the only door from a string to cells, so no decomposed accent, soft hyphen or
/// tab reaches the grid or the terminal.
///
/// Why the soft hyphen goes: bare Ghostty 1.4.1-dev advances a cell for a raw one and Zellij
/// 0.46.1 advances none (ran `sheet --widths` in both, 2026-12-15), so no count is right in
/// both hosts. [`width`] counts it 0, so a width measured on the raw text is the width drawn.
///
/// Why a tab is one space (sulin, 2026-12-15): one blank cell in the style of its text, with no
/// tab stops, so a string is as wide wherever it starts; [`width`] counts it 1. A raw tab would
/// move the terminal's cursor to its own stop. A caller that wants an indent a tab wide expands
/// tabs itself before it draws.
pub fn clean(s: &str) -> Cow<'_, str> {
    if !s.contains([SOFT_HYPHEN, '\t']) {
        return nfc(s);
    }
    let kept: String = s.chars().filter(|c| *c != SOFT_HYPHEN).map(|c| if c == '\t' { ' ' } else { c }).collect();
    Cow::Owned(nfc(&kept).into_owned())
}

const SOFT_HYPHEN: char = '\u{AD}';
const VS15: char = '\u{FE0E}';
const VS16: char = '\u{FE0F}';

/// Characters `unicode-width` 0.2 counts 0 and Ghostty 1.4.1-dev advances a cell for (ran
/// `sheet --widths a+<mark>` for each, 2026-12-15), as inclusive ranges. Two kinds:
/// spacing vowel signs that Unicode lets extend a cluster (Bengali, Tamil and Malayalam aa,
/// the Kannada and Sinhala lengtheners, Balinese tedung, the Hangul tone marks, musical
/// stems), and marks written before their base (Syriac abbreviation mark, Malayalam dot reph).
const SPACING_AS_THE_TERMINAL_COUNTS: &[(u32, u32)] = &[
    (0x070F, 0x070F),
    (0x0890, 0x0891),
    (0x08E2, 0x08E2),
    (0x09BE, 0x09BE),
    (0x09D7, 0x09D7),
    (0x0B3E, 0x0B3E),
    (0x0B57, 0x0B57),
    (0x0BBE, 0x0BBE),
    (0x0BD7, 0x0BD7),
    (0x0CC0, 0x0CC0),
    (0x0CC2, 0x0CC2),
    (0x0CC7, 0x0CC8),
    (0x0CCA, 0x0CCB),
    (0x0CD5, 0x0CD6),
    (0x0D3E, 0x0D3E),
    (0x0D4E, 0x0D4E),
    (0x0D57, 0x0D57),
    (0x0DCF, 0x0DCF),
    (0x0DDF, 0x0DDF),
    (0x1715, 0x1715),
    (0x1734, 0x1734),
    (0x1B35, 0x1B35),
    (0x1B3B, 0x1B3B),
    (0x1B3D, 0x1B3D),
    (0x1B43, 0x1B44),
    (0x1BAA, 0x1BAA),
    (0x1BF2, 0x1BF3),
    (0x302E, 0x302F),
    (0x111C0, 0x111C0),
    (0x111C2, 0x111C3),
    (0x11235, 0x11235),
    (0x1133E, 0x1133E),
    (0x1134D, 0x1134D),
    (0x11357, 0x11357),
    (0x113B8, 0x113B8),
    (0x113C2, 0x113C2),
    (0x113C5, 0x113C5),
    (0x113C7, 0x113CA),
    (0x113CC, 0x113CD),
    (0x113CF, 0x113CF),
    (0x114B0, 0x114B0),
    (0x114BD, 0x114BD),
    (0x115AF, 0x115AF),
    (0x116B6, 0x116B6),
    (0x11930, 0x11930),
    (0x1193D, 0x1193D),
    (0x1193F, 0x1193F),
    (0x11941, 0x11941),
    (0x11A84, 0x11A89),
    (0x11D46, 0x11D46),
    (0x11F02, 0x11F02),
    (0x11F41, 0x11F41),
    (0x16FF0, 0x16FF1),
    (0x1D165, 0x1D166),
    (0x1D16D, 0x1D172),
];

/// Cells one character adds to its cluster, as Ghostty counts: `unicode-width`'s answer but for
/// a regional indicator (2, where the table says 1 and a pair 2), the spacing marks above (1),
/// and four characters that draw nothing (0). A tab is the one blank cell [`clean`] makes of it.
fn char_width(c: char) -> usize {
    match c {
        '\t' => 1,
        '\u{1F1E6}'..='\u{1F1FF}' => 2,
        // soft hyphen, Hangul choseong filler, line and paragraph separator
        SOFT_HYPHEN | '\u{115F}' | '\u{2028}' | '\u{2029}' => 0,
        _ => {
            let cp = c as u32;
            // most text is below the table's first entry and never searches it
            let listed = cp >= 0x070F && SPACING_AS_THE_TERMINAL_COUNTS.iter().any(|(lo, hi)| (*lo..=*hi).contains(&cp));
            UnicodeWidthChar::width(c).unwrap_or(0).max(listed as usize)
        }
    }
}

/// Cells `base` takes once a variation selector follows it. A selector changes only a
/// character that has both an emoji and a text form (`☑`, `©`, a keycap digit: VS16 makes it
/// 2, VS15 makes it 1); after anything else (`a`, `→`, `★`, a face) it changes nothing.
/// `unicode-width` knows those sequences, all but six wide characters with a text form.
fn selected_width(base: char, selector: char) -> usize {
    if selector == VS15 && matches!(base, '\u{3030}' | '\u{303D}' | '\u{3297}' | '\u{3299}' | '\u{1F202}' | '\u{1F237}') {
        return 1;
    }
    let mut buf = [0u8; 8];
    let n = base.encode_utf8(&mut buf).len();
    let m = selector.encode_utf8(&mut buf[n..]).len();
    // the two characters just encoded: always valid UTF-8
    std::str::from_utf8(&buf[..n + m]).map(UnicodeWidthStr::width).unwrap_or(char_width(base))
}

/// Terminal cell width of one grapheme cluster: 0, 1 or 2.
///
/// The count is Ghostty's (1.4.1-dev, measured with `sheet --widths`; the spec
/// `widths_of_flags_and_spacing_vowels_match_the_terminal` holds the table): the cluster's
/// characters add up, to 2 at most. So a base with combining marks is as wide as its base, a
/// base with a spacing vowel (Thai sara am, a Devanagari matra) or a second consonant is 2, a
/// flag is 2, and an emoji sequence is 2 however long. A variation selector widens or narrows
/// only a character that has both forms ([`selected_width`]). A control character is 0, but
/// for a tab: 1, the blank cell [`clean`] makes of it.
///
/// Zellij 0.46.1 reports another cursor advance for a few rare clusters (a regional indicator
/// alone 1, a conjunct of three consonants 3, a base with Bengali or Tamil aa 1: tests/shot's
/// widths-zellij.txt). Ghostty decides, since it is the terminal that draws, and a row of
/// those clusters drawn through Zellij still ends in line (the sheet's `by host` row, shot
/// 2026-12-15).
///
/// Not matched: an emoji modifier after a character that takes none (`a` + U+1F3FB). Ghostty
/// draws the two apart, 3 or 4 cells; here they are one cluster of 2.
pub fn grapheme_width(g: &str) -> usize {
    let (mut w, mut prev) = (0usize, None);
    for c in g.chars() {
        match (c, prev) {
            (VS15 | VS16, Some(base)) => w = w.saturating_sub(char_width(base)) + selected_width(base, c),
            _ => w += char_width(c),
        }
        prev = Some(c);
    }
    w.min(2)
}

/// Iterate (grapheme, width) over NFC-normalised text, skipping zero-width clusters.
pub fn graphemes(s: &str) -> impl Iterator<Item = (&str, usize)> {
    s.graphemes(true).map(|g| (g, grapheme_width(g))).filter(|(_, w)| *w > 0)
}

pub fn width(s: &str) -> usize {
    s.graphemes(true).map(grapheme_width).sum()
}

/// Cut `s` to at most `max` cells, ending in `…` when anything was dropped.
pub fn truncate(s: &str, max: usize) -> Cow<'_, str> {
    if width(s) <= max {
        return Cow::Borrowed(s);
    }
    if max == 0 {
        return Cow::Borrowed("");
    }
    let mut out = String::new();
    let mut w = 0;
    for (g, gw) in graphemes(s) {
        if w + gw > max - 1 {
            break;
        }
        out.push_str(g);
        w += gw;
    }
    out.push('…');
    Cow::Owned(out)
}

/// Greedy word wrap by cell width. Words longer than a line break at grapheme boundaries.
/// Keeps explicit newlines as paragraph breaks.
pub fn wrap(s: &str, max: usize) -> Vec<String> {
    let max = max.max(1);
    let mut lines = Vec::new();
    for para in s.split('\n') {
        let mut line = String::new();
        let mut lw = 0;
        for word in para.split(' ') {
            let ww = width(word);
            let sep = if line.is_empty() { 0 } else { 1 };
            if lw + sep + ww <= max {
                if sep == 1 {
                    line.push(' ');
                }
                line.push_str(word);
                lw += sep + ww;
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
                lw = 0;
            }
            if ww <= max {
                line.push_str(word);
                lw = ww;
            } else {
                for (g, gw) in graphemes(word) {
                    if lw + gw > max {
                        lines.push(std::mem::take(&mut line));
                        lw = 0;
                    }
                    line.push_str(g);
                    lw += gw;
                }
            }
        }
        lines.push(line);
    }
    lines
}

/// Greedy word wrap over styled runs: the same rule as [`wrap`], but each word keeps the style of
/// the run it came from, a word that spans two runs (`**bold**,`) keeps both pieces, and the space
/// between two words keeps the style of the run it was written in. Returns
/// lines of (text, style) pieces; adjacent pieces of one style are merged.
pub fn wrap_runs<T: Copy + PartialEq>(runs: &[(String, T)], max: usize) -> Vec<Vec<(String, T)>> {
    let max = max.max(1);
    // split into words, each a list of pieces and the style of the space written before it (None
    // at the start of a line); a space ends a word, a newline ends a line
    enum Tok<T> {
        Word(Vec<(String, T)>, Option<T>),
        Break,
    }
    let mut toks: Vec<Tok<T>> = Vec::new();
    let mut cur: Vec<(String, T)> = Vec::new();
    let mut before: Option<T> = None;
    for (s, st) in runs {
        let mut piece = String::new();
        for ch in s.chars() {
            if ch == ' ' || ch == '\n' {
                if !piece.is_empty() {
                    cur.push((std::mem::take(&mut piece), *st));
                }
                if !cur.is_empty() {
                    toks.push(Tok::Word(std::mem::take(&mut cur), before.take()));
                }
                before = (ch == ' ').then_some(*st);
                if ch == '\n' {
                    toks.push(Tok::Break);
                }
            } else {
                piece.push(ch);
            }
        }
        if !piece.is_empty() {
            cur.push((piece, *st));
        }
    }
    if !cur.is_empty() {
        toks.push(Tok::Word(cur, before));
    }
    fn push<T: Copy + PartialEq>(line: &mut Vec<(String, T)>, s: &str, st: T) {
        match line.last_mut() {
            Some((ls, lst)) if *lst == st => ls.push_str(s),
            _ => line.push((s.to_string(), st)),
        }
    }
    let mut lines: Vec<Vec<(String, T)>> = Vec::new();
    let mut line: Vec<(String, T)> = Vec::new();
    let mut lw = 0;
    for t in toks {
        let (word, before) = match t {
            Tok::Break => {
                lines.push(std::mem::take(&mut line));
                lw = 0;
                continue;
            }
            Tok::Word(w, before) => (w, before),
        };
        let ww: usize = word.iter().map(|(s, _)| width(s)).sum();
        let sep = if lw == 0 { 0 } else { 1 };
        if lw + sep + ww > max && lw > 0 {
            lines.push(std::mem::take(&mut line));
            lw = 0;
        }
        if lw > 0 {
            // the space keeps the style of the run it was written in: a bold phrase stays one run,
            // and a style that shows on a blank (an underline, a strike) ends with its text
            let st = before.or(line.last().map(|(_, st)| *st)).unwrap_or(word[0].1);
            push(&mut line, " ", st);
            lw += 1;
        }
        for (s, st) in word {
            for (g, gw) in graphemes(&s) {
                if lw + gw > max {
                    lines.push(std::mem::take(&mut line));
                    lw = 0;
                }
                push(&mut line, g, st);
                lw += gw;
            }
        }
    }
    lines.push(line);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrap_runs_keeps_styles() {
        let runs = vec![("the ".to_string(), 0u8), ("quick brown".to_string(), 1), (" fox".to_string(), 0)];
        let l = wrap_runs(&runs, 9);
        assert_eq!(l, vec![vec![("the ".into(), 0), ("quick".into(), 1)], vec![("brown".into(), 1), (" fox".into(), 0)]]);
        let words: Vec<String> = wrap_runs(&[("the quick brown fox".to_string(), 0u8)], 9).into_iter().map(|l| l[0].0.clone()).collect();
        assert_eq!(words, wrap("the quick brown fox", 9));
    }
    /// A space keeps the style of the run it was written in, so a style that shows on a blank (an
    /// underline, a strike, a ground) ends where its text does: the blank after a link's label
    /// was underlined while it took the style of the piece before it (seen in a shot,
    /// 2026-12-17). A space inside a styled phrase is the phrase's.
    #[test]
    fn wrap_runs_gives_a_space_the_style_of_its_own_run() {
        let runs = vec![("See ".to_string(), 0u8), ("the run".to_string(), 1), (" for its log.".to_string(), 0)];
        assert_eq!(wrap_runs(&runs, 80), vec![vec![("See ".into(), 0), ("the run".into(), 1), (" for its log.".into(), 0)]]);
        // the same when the space is the styled run's own last character, and across a wrap
        let runs = vec![("a".to_string(), 0u8), (" b ".to_string(), 1), ("c d".to_string(), 0)];
        assert_eq!(wrap_runs(&runs, 80), vec![vec![("a".into(), 0), (" b ".into(), 1), ("c d".into(), 0)]]);
        assert_eq!(wrap_runs(&runs, 3), vec![vec![("a".into(), 0), (" b".into(), 1)], vec![("c d".into(), 0)]]);
    }
    #[test]
    fn widths() {
        assert_eq!(width("abc"), 3);
        assert_eq!(width("日本"), 4);
        assert_eq!(width("e\u{301}"), 1); // decomposed é is one cell
        assert_eq!(width("👍"), 2);
        assert_eq!(width("❤\u{FE0F}"), 2); // text-default heart made emoji by VS16
        assert_eq!(width("👨\u{200D}👩\u{200D}👧"), 2);
        assert_eq!(width("\u{1b}"), 0);
        assert_eq!((width("a\tb"), clean("a\tb").as_ref()), (3, "a b")); // a tab is one blank cell
    }
    /// The width table is the terminal's: each row is a cluster and the cells Ghostty 1.4.1-dev
    /// (c390e71) advanced for it, measured with `sheet --widths` under tools/shot on 2026-12-15
    /// (tests/shot/widths.txt). A cluster vellum counts differently draws wider or narrower
    /// than its cells and pushes the rest of its row out of line.
    #[test]
    fn widths_of_flags_and_spacing_vowels_match_the_terminal() {
        let measured = [
            // flags: a pair of regional indicators, and one alone
            ("flag", "\u{1F1EF}\u{1F1F5}", 2),
            ("lone regional indicator", "\u{1F1EF}", 2),
            ("flag + lone regional indicator", "\u{1F1EF}\u{1F1F5}\u{1F1FA}", 4),
            ("tag flag", "\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}", 2),
            // a base and a spacing vowel or sign: two cells
            ("thai + sara am", "\u{E01}\u{E33}", 2),
            ("thai + tone + sara am", "\u{E19}\u{E49}\u{E33}", 2),
            ("lao + am", "\u{E81}\u{EB3}", 2),
            ("devanagari + i", "\u{915}\u{93F}", 2),
            ("devanagari + aa", "\u{915}\u{93E}", 2),
            ("devanagari + visarga", "\u{915}\u{903}", 2),
            ("bengali + i", "\u{995}\u{9BF}", 2),
            ("bengali + aa", "\u{995}\u{9BE}", 2),
            ("tamil + o", "\u{B95}\u{BCA}", 2),
            ("tamil + aa", "\u{B95}\u{BBE}", 2),
            ("kannada + ii", "\u{C95}\u{CC0}", 2),
            ("malayalam + i", "\u{D15}\u{D3F}", 2),
            ("malayalam + aa", "\u{D15}\u{D3E}", 2),
            ("sinhala + aa", "\u{D9A}\u{DCF}", 2),
            ("khmer + aa", "\u{1780}\u{17B6}", 2),
            ("myanmar + medial ra", "\u{1000}\u{103C}", 2),
            ("balinese + tedung", "\u{1B13}\u{1B35}", 2),
            ("halfwidth ka + dakuten", "\u{FF76}\u{FF9E}", 2),
            // a conjunct: never more than two cells, however many consonants
            ("devanagari conjunct", "\u{915}\u{94D}\u{937}", 2),
            ("devanagari conjunct + vowel", "\u{915}\u{94D}\u{937}\u{93F}", 2),
            ("devanagari 3 consonants", "\u{915}\u{94D}\u{937}\u{94D}\u{92E}", 2),
            // a mark written before its base
            ("arabic number sign + digit", "\u{600}1", 2),
            ("syriac abbreviation mark + alaph", "\u{70F}\u{710}", 2),
            ("malayalam dot reph + ka", "\u{D4E}\u{D15}", 2),
            // a spacing mark alone still takes its cell
            ("sara am alone", "\u{E33}", 1),
            ("bengali aa alone", "\u{9BE}", 1),
            // marks that take no cell
            ("thai + vowel above + tone", "\u{E17}\u{E35}\u{E48}", 1),
            ("devanagari + anusvara", "\u{915}\u{902}", 1),
            ("devanagari + virama", "\u{915}\u{94D}", 1),
            ("sinhala + i", "\u{D9A}\u{DD2}", 1),
            ("tibetan + i", "\u{F40}\u{F72}", 1),
            ("arabic + fatha", "\u{628}\u{64E}", 1),
            ("hebrew + points", "\u{5E9}\u{5B8}\u{5C1}", 1),
            ("a + 3 marks", "a\u{300}\u{301}\u{302}", 1),
            ("hash + keycap", "#\u{20E3}", 1),
            ("a + zwj", "a\u{200D}", 1),
            ("a + diaeresis + zwj, then b", "a\u{308}\u{200D}b", 2),
            // wide bases stay two
            ("hangul jamo", "\u{1112}\u{1161}\u{11AB}", 2),
            ("hangul lv + t", "\u{AC00}\u{11A8}", 2),
            ("hiragana + dakuten", "\u{304B}\u{3099}", 2),
            ("emoji + skin tone", "\u{1F44D}\u{1F3FD}", 2),
            ("text hand + skin tone", "\u{261D}\u{1F3FB}", 2),
            ("emoji zwj sequence", "\u{1F469}\u{200D}\u{1F4BB}", 2),
            ("text-form zwj sequence", "\u{26F9}\u{200D}\u{2642}", 2),
            ("flag zwj sequence", "\u{1F3F3}\u{FE0F}\u{200D}\u{1F308}", 2),
            // variation selectors: only on a character that has an emoji and a text form
            ("warning + VS16", "\u{26A0}\u{FE0F}", 2),
            ("copyright + VS16", "\u{A9}\u{FE0F}", 2),
            ("digit + VS16", "1\u{FE0F}", 2),
            ("keycap sequence", "1\u{FE0F}\u{20E3}", 2),
            ("a + VS16", "a\u{FE0F}", 1),
            ("arrow + VS16", "\u{2192}\u{FE0F}", 1),
            ("black star + VS16", "\u{2605}\u{FE0F}", 1),
            ("VS16 alone", "\u{FE0F}", 0),
            ("heart + VS15", "\u{2764}\u{FE0E}", 1),
            ("high voltage + VS15", "\u{26A1}\u{FE0E}", 1),
            ("star emoji + VS15", "\u{2B50}\u{FE0E}", 1),
            ("mahjong dragon + VS15", "\u{1F004}\u{FE0E}", 1),
            ("circled congratulation + VS15", "\u{3297}\u{FE0E}", 1),
            ("grinning face + VS15", "\u{1F600}\u{FE0E}", 2),
            // characters that draw nothing
            ("zero width space", "\u{200B}", 0),
            ("hangul choseong filler", "\u{115F}", 0),
            ("line separator", "\u{2028}", 0),
            ("paragraph separator", "\u{2029}", 0),
        ];
        let off: Vec<_> = measured
            .iter()
            .filter(|(_, s, cells)| width(s) != *cells)
            .map(|(what, s, cells)| format!("{what}: vellum {}, terminal {cells}", width(s)))
            .collect();
        assert!(off.is_empty(), "{off:#?}");
    }
    /// A soft hyphen (U+00AD) never reaches the grid: bare Ghostty gives a raw one a cell and
    /// Zellij gives it none (measured, same run), so [`clean`] drops it and it counts no cells.
    #[test]
    fn a_soft_hyphen_is_stripped_and_counts_no_cells() {
        assert_eq!(clean("co\u{AD}op\u{AD}"), "coop");
        assert_eq!((grapheme_width("\u{AD}"), width("co\u{AD}op")), (0, 4));
        assert_eq!(truncate("co\u{AD}operate", 5), "coop…", "a cut counts cells, so the hyphen takes none of the room");
        assert_eq!(clean("e\u{301}\u{AD}"), "é", "and the rest is still composed");
        assert!(matches!(clean("plain"), Cow::Borrowed(_)));
    }
    #[test]
    fn nfc_composes() {
        assert_eq!(nfc("e\u{301}"), "é");
        assert!(matches!(nfc("plain"), Cow::Borrowed(_)));
    }
    #[test]
    fn wrap_and_truncate() {
        assert_eq!(wrap("the quick brown fox", 9), vec!["the quick", "brown fox"]);
        assert_eq!(wrap("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert_eq!(wrap("日本語テキスト", 5), vec!["日本", "語テ", "キス", "ト"]);
        assert_eq!(truncate("hello world", 6), "hello…");
        assert_eq!(truncate("日本語", 4), "日…");
    }
}
