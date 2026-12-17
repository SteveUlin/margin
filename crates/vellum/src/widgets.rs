//! Dashboard widgets: a labeled rule, name badges, id colors, run strips and a table, all drawn
//! from one [`Theme`] so an app restyles them in one place.
//!
//! The widgets speak in [`Piece`]s: a string and a style without a ground. A caller builds a
//! cell's pieces (`who_pieces`, `run_pieces`, or its own), and `put_pieces` / `table_cell` lay them
//! on whatever ground the row has (a zebra stripe, a focus tint). Nothing here knows about
//! margin's blocks: margin's components parse a block and call these.

use crate::color::{Palette, Rgb};
use crate::grid::Grid;
use crate::layout::Rect;
use crate::parts::{self, Pill, Ramp};
use crate::pen::Pen;
use crate::style::Style;
use crate::text::{graphemes, width};
use std::collections::HashMap;

/// Styled text without a ground; the row it lands on supplies the ground.
pub type Piece = (String, Style);

/// A glyph and its color: one run outcome, or one person's badge.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub glyph: String,
    pub color: Rgb,
}

impl Mark {
    pub fn new(glyph: &str, color: Rgb) -> Mark {
        Mark { glyph: glyph.into(), color }
    }
}

/// A per-name override: either half may be left to the hash.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WhoOverride {
    pub glyph: Option<String>,
    pub color: Option<Rgb>,
}

/// How each run outcome draws, and whether a blank cell separates the squares (off by default:
/// the small square leaves its own gap inside its cell).
#[derive(Clone, Debug, PartialEq)]
pub struct RunTheme {
    pub ok: Mark,
    pub fail: Mark,
    pub skip: Mark,
    pub running: Mark,
    /// No run in that slot (a `null`): a faint dot keeps the positions aligned.
    pub none: Mark,
    pub gap: bool,
}

/// Everything the widgets read to decide how they look.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    /// Tables stripe alternate rows unless the table says otherwise. On by default: a striped
    /// table is the look, and a table without stripes the exception ([`table_row_ground`]).
    pub zebra: bool,
    /// The stripe's ground.
    pub zebra_ground: Rgb,
    /// A selected (focused) row's ground. A step past the stripe, so the selection reads on a
    /// plain row and on a striped one alike.
    pub select_ground: Rgb,
    /// A path's directories ([`path_pieces`]): dim, so the eye lands on the file name.
    pub path_dir: Rgb,
    /// A path's file name.
    pub path_file: Rgb,
    /// A path's `:line` (and `:column`).
    pub path_line: Rgb,
    /// Lines added, in a change's two counts ([`diff_pieces`]).
    pub diff_add: Rgb,
    /// Lines removed.
    pub diff_del: Rgb,
    /// A count of zero: nothing added, or nothing removed.
    pub diff_zero: Rgb,
    /// The glyph a rule repeats (one cell wide).
    pub rule_glyph: String,
    pub rule_color: Rgb,
    pub rule_label: Rgb,
    /// Table header titles.
    pub header: Rgb,
    /// Bold text in running prose (a `**lead-in**`): the one color that says "read this first".
    /// Orange, not yellow: margin already spends yellow on a running step, a claim's mark and
    /// id, and warnings, and a yellow lead-in ran straight into a claim's yellow id.
    pub emphasis: Rgb,
    /// Badge glyphs and colors a name hashes into; ids hash into the colors only.
    pub who_glyphs: Vec<String>,
    pub who_colors: Vec<Rgb>,
    /// Overrides by lowercased name.
    pub who_names: HashMap<String, WhoOverride>,
    /// Badges an app assigned by lowercased name, usually from [`Theme::badge_for_slot`] over a
    /// registry of the names it has seen, so no two of them share a badge. A name with none
    /// falls back to the hash.
    pub who_assigned: HashMap<String, Mark>,
    pub runs: RunTheme,
}

/// Twelve one-cell glyphs that stay distinct at a glance, each with a face in the fonts the
/// render harness pins (shot 2026-12-15, the sheet's `badges` row). The twelfth was `⬢`
/// (U+2B22), which none of those fonts has and Ghostty drew as `�`; `▮` (U+25AE) is in the
/// terminal's own font, solid like its siblings and the only tall one, so it is not taken for
/// `■`. Four fall back to Noto Sans CJK and draw a little smaller, legibly: `★ ♣ ♠ ✚`. `♥` is
/// the terminal font's own, an outline heart in VictorMono.
pub const WHO_GLYPHS: [&str; 12] = ["●", "■", "▲", "▼", "◆", "★", "♥", "♣", "♠", "✚", "◗", "▮"];

/// Six hues that fill the gaps between the palette's accents (sky, blue, violet, magenta, lime,
/// tan), at about the accents' lightness so none shouts on the dark ground. No red and no grey:
/// those mean failure and inactive.
pub const WHO_EXTRA_COLORS: [Rgb; 6] =
    [Rgb::hex("#62b8f0"), Rgb::hex("#8f9df8"), Rgb::hex("#b88cf0"), Rgb::hex("#ee7fd0"), Rgb::hex("#c8dc50"), Rgb::hex("#b89a78")];

impl Theme {
    /// The default look on palette `p`.
    pub fn new(p: &Palette) -> Theme {
        let mut who_colors = vec![p.orange, p.yellow, p.green, p.aqua, p.blue, p.purple];
        who_colors.extend(WHO_EXTRA_COLORS);
        Theme {
            zebra: true,
            zebra_ground: p.bg1,
            select_ground: p.bg2,
            path_dir: p.grey1,
            path_file: p.fg,
            path_line: p.blue,
            diff_add: p.green,
            diff_del: p.red,
            diff_zero: p.grey0,
            rule_glyph: "─".into(),
            rule_color: p.bg4,
            rule_label: p.grey1,
            header: p.grey1,
            // bold is the standard foreground unless the config names a color: one color on every
            // lead-in marked nothing, since color has to mean something where it appears
            emphasis: p.fg,
            who_glyphs: WHO_GLYPHS.iter().map(|s| s.to_string()).collect(),
            who_colors,
            who_names: HashMap::new(),
            who_assigned: HashMap::new(),
            runs: RunTheme {
                ok: Mark::new("▪", p.green),
                fail: Mark::new("✗", p.red),
                skip: Mark::new("▪", p.grey0),
                running: Mark::new("▪", p.yellow),
                none: Mark::new("·", p.bg4),
                gap: false,
            },
        }
    }

    /// A name's badge: its assigned mark ([`Theme::who_assigned`]) when it has one, else glyph
    /// and color from two different halves of the name's hash, so the twelve glyphs and twelve
    /// colors give 144 pairs. The same name gives the same badge everywhere, whatever its case.
    /// An override replaces either half of either.
    pub fn badge(&self, name: &str) -> Mark {
        let key = name.trim().to_lowercase();
        let Mark { mut glyph, mut color } = match self.who_assigned.get(&key) {
            Some(m) => m.clone(),
            None => self.hashed_badge(&key),
        };
        if let Some(o) = self.who_names.get(&key) {
            if let Some(g) = &o.glyph {
                glyph = g.clone();
            }
            if let Some(c) = o.color {
                color = c;
            }
        }
        Mark { glyph, color }
    }

    /// The hash's badge of a lowercased, trimmed name.
    fn hashed_badge(&self, key: &str) -> Mark {
        let h = name_hash(key);
        let pick = |n: usize, bits: u64| if n == 0 { 0 } else { (bits % n as u64) as usize };
        let glyph = self.who_glyphs.get(pick(self.who_glyphs.len(), h >> 32)).cloned().unwrap_or_else(|| "●".into());
        let color = self.who_colors.get(pick(self.who_colors.len(), h & 0xffff_ffff)).copied().unwrap_or_default();
        Mark { glyph, color }
    }

    /// The badge of slot `k` in a registry of names: glyph `k % G` and color `(k + k / G) % C`
    /// for `G` glyphs and `C` colors. The first `G * C` slots are all different pairs (with 12
    /// and 12, 144), and each run of `G` slots from a multiple of `G` differs in both glyph and
    /// color when `G <= C`, so the first twelve names an app sees are told apart by either half
    /// alone. `None` from slot `G * C` on: the app falls back to the hash.
    pub fn badge_for_slot(&self, k: usize) -> Option<Mark> {
        let (g, c) = (self.who_glyphs.len(), self.who_colors.len());
        if k >= g.saturating_mul(c) {
            return None;
        }
        Some(Mark { glyph: self.who_glyphs[k % g].clone(), color: self.who_colors[(k + k / g) % c] })
    }

    /// An id's color (a PR number, a ticket key): hashed like a name's, with no glyph.
    pub fn id_color(&self, id: &str) -> Rgb {
        let h = name_hash(&id.trim().to_lowercase());
        match self.who_colors.len() {
            0 => Rgb::default(),
            n => self.who_colors[((h & 0xffff_ffff) % n as u64) as usize],
        }
    }
}

/// A stable 64-bit hash of a string: FNV-1a, then a splitmix finalizer so both halves vary
/// with every input byte (FNV alone leaves the high half of a short string's hash nearly fixed).
/// Written out here, not `std`'s hasher, because a badge must not change between runs or builds.
pub fn name_hash(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

/// The cell after a symbol whose size must not vary: a no-break space. Terminals such as Ghostty
/// and kitty enlarge a symbol into a following blank cell, and which symbols they enlarge
/// depends on the glyph, so a row of badges came out at uneven sizes. A no-break space is not
/// blank to them: every symbol before one stays in its one cell. Used between a badge's symbol
/// and its name, and after the last mark of a run strip. (Icons that read better enlarged, a
/// section's chevron or a status glyph, keep their ordinary space.)
pub const SYMBOL_SPACE: char = '\u{a0}';

/// A name as its badge: the glyph, a [`SYMBOL_SPACE`], the name, in the badge's color.
pub fn who_pieces(th: &Theme, name: &str) -> Vec<Piece> {
    let name = name.trim();
    if name.is_empty() {
        return Vec::new();
    }
    let m = th.badge(name);
    vec![(format!("{}{SYMBOL_SPACE}{name}", m.glyph), Style::fg(m.color))]
}

/// Put a [`SYMBOL_SPACE`] in the cell at `x`, on the pen's ground: the cell after a strip's last
/// mark, so the newest run is drawn the size of the rest.
pub fn symbol_guard(pen: &mut Pen, x: u16, y: u16) {
    let mut b = [0u8; 4];
    pen.put(x, y, SYMBOL_SPACE.encode_utf8(&mut b), Style::default());
}

/// An id in its hashed color.
pub fn id_pieces(th: &Theme, id: &str) -> Vec<Piece> {
    if id.is_empty() {
        return Vec::new();
    }
    vec![(id.to_string(), Style::fg(th.id_color(id)))]
}

pub fn pieces_width(ps: &[Piece]) -> usize {
    ps.iter().map(|(s, _)| width(s)).sum()
}

/// Cut pieces to `max` cells, ending in a dim `…` when anything was dropped.
pub fn truncate_pieces(ps: Vec<Piece>, max: usize) -> Vec<Piece> {
    if pieces_width(&ps) <= max {
        return ps;
    }
    if max == 0 {
        return Vec::new();
    }
    let mut out: Vec<Piece> = Vec::new();
    let mut left = max - 1;
    let mut last = Style::default();
    'all: for (s, st) in ps {
        last = st;
        let mut kept = String::new();
        for (g, gw) in graphemes(&s) {
            if gw > left {
                if !kept.is_empty() {
                    out.push((kept, st));
                }
                break 'all;
            }
            kept.push_str(g);
            left -= gw;
        }
        out.push((kept, st));
    }
    out.push(("…".into(), last));
    out
}

/// A file path with an optional `:line` or `:line:column`, as a search hit or a diagnostic
/// names a place: the directories dim, the file name bright, the line in its own colour, in at
/// most `max` cells. Too long, it gives up what a reader needs least first: the directories
/// from the left behind a `…/`, then the `…/`, then the end of the file name; the line stays
/// while anything of the name does. A path that fits is returned whole.
pub fn path_pieces(th: &Theme, path: &str, max: usize) -> Vec<Piece> {
    // the line: one or two trailing groups of `:digits`
    let mut cut = path.len();
    for _ in 0..2 {
        let head = &path[..cut];
        let digits = head.len() - head.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        if digits == 0 || !head[..head.len() - digits].ends_with(':') {
            break;
        }
        cut = head.len() - digits - 1;
    }
    let (place, line) = path.split_at(cut);
    let (dir, file) = place.split_at(place.rfind('/').map_or(0, |i| i + 1));
    let (dir_st, file_st, line_st) = (Style::fg(th.path_dir), Style::fg(th.path_file), Style::fg(th.path_line));
    let build = |dir: String, file: &str| -> Vec<Piece> {
        [(dir, dir_st), (file.to_string(), file_st), (line.to_string(), line_st)].into_iter().filter(|(s, _)| !s.is_empty()).collect()
    };
    let rest = width(file) + width(line);
    if width(dir) + rest <= max {
        return build(dir.to_string(), file);
    }
    // fewer directories, nearest the file kept: `…/margin/src/`, `…/src/`, `…/`
    for (i, _) in dir.match_indices('/') {
        let tail = &dir[i + 1..];
        if 2 + width(tail) + rest <= max {
            return build(format!("…/{tail}"), file);
        }
    }
    if rest <= max {
        return build(String::new(), file);
    }
    // the file name gives its end, the line stays
    if !file.is_empty() && width(line) < max {
        return build(String::new(), &crate::text::truncate(file, max - width(line)));
    }
    truncate_pieces(build(String::new(), file), max)
}

/// The cells of `s` after its integer part when `s` reads as a number: the fraction and the
/// unit of `0.97`, `3.5%`, `40ms`, `1.2 GB`. 0 for an integer and for text that is no number.
/// A column of numbers lines up on the point when each is padded to the column's longest tail
/// ([`number_padded`]) and right-aligned.
pub fn number_tail(s: &str) -> usize {
    let body = s.trim_start_matches(['+', '-', '−', '$', '€', '£', '~', '<', '>']);
    let int = body.chars().take_while(|c| c.is_ascii_digit() || *c == ',').count();
    let tail = &body[int..];
    let frac = tail.strip_prefix('.').map_or(0, |f| f.chars().take_while(|c| c.is_ascii_digit()).count());
    let unit = &tail[if tail.starts_with('.') { 1 + frac } else { 0 }..];
    // a number: digits first, then at most a fraction and a short unit with no digit in it
    if int == 0 || unit.chars().count() > 4 || unit.chars().any(|c| c.is_ascii_digit() || c == '.') {
        return 0;
    }
    width(tail)
}

/// `s` with blanks after it up to a tail of `tail` cells, when it reads as a number; text that
/// is no number is returned as it is.
pub fn number_padded(s: &str, tail: usize) -> String {
    let is_number = s.trim_start_matches(['+', '-', '−', '$', '€', '£', '~', '<', '>']).starts_with(|c: char| c.is_ascii_digit());
    let own = number_tail(s);
    if !is_number || (own == 0 && !s.ends_with(|c: char| c.is_ascii_digit())) {
        return s.to_string();
    }
    format!("{s}{}", " ".repeat(tail.saturating_sub(own)))
}

/// A count as a change's size prints it: whole under 10 000, then in thousands and up (`12k`,
/// `1M`), cut not rounded.
fn count_short(n: u64) -> String {
    if n < 10_000 {
        return n.to_string();
    }
    let (mut n, mut unit) = (n / 1000, 0);
    while n >= 1000 && unit < 5 {
        n /= 1000;
        unit += 1;
    }
    format!("{n}{}", ["k", "M", "G", "T", "P", "E"][unit])
}

/// The cells one count of [`diff_pieces`] takes, its sign included.
pub fn diff_count_width(n: u64) -> usize {
    1 + count_short(n).len()
}

/// The size of a change as two counts, `+128 -41`: lines added in [`Theme::diff_add`], lines
/// removed in [`Theme::diff_del`], a zero dim. Each count is right-aligned in its own cells
/// (`add_w`, `del_w`, the widest of the column by [`diff_count_width`]) with one blank
/// between, so a column of them lines up on both. The width is `add_w + 1 + del_w`; a count
/// wider than its cells takes what it needs.
pub fn diff_pieces(th: &Theme, added: u64, removed: u64, add_w: usize, del_w: usize) -> Vec<Piece> {
    let one = |sign: char, n: u64, w: usize, color: Rgb| -> Piece {
        let s = format!("{sign}{}", count_short(n));
        (format!("{}{s}", " ".repeat(w.saturating_sub(s.len()))), Style::fg(if n == 0 { th.diff_zero } else { color }))
    };
    vec![one('+', added, add_w, th.diff_add), (" ".into(), Style::default()), one('-', removed, del_w, th.diff_del)]
}

/// Wrap pieces to lines of at most `w` cells, at most `max_lines` of them (each at least 1).
/// A line breaks at a blank; a word too long for the line breaks after a `/`, so a path keeps
/// its file name whole; only a word with neither breaks inside. When lines are left over, the
/// last one kept ends in `…`; unless it lies inside a word with a `/` (a path), which keeps its
/// end instead: the last line is then `…/` and the last parts that fit, or `…` and the end of
/// a last part wider than the line, so a path's file name and line number stay. Lines are as wide as their text, not padded; empty pieces give
/// one empty line.
pub fn wrap_pieces(ps: &[Piece], w: usize, max_lines: usize) -> Vec<Vec<Piece>> {
    let (w, max_lines) = (w.max(1), max_lines.max(1));
    let gs: Vec<(&str, usize, Style)> = ps.iter().flat_map(|(s, st)| graphemes(s).map(move |(g, gw)| (g, gw, *st))).collect();
    let line_of = |from: usize, to: usize| -> Vec<Piece> {
        let mut out: Vec<Piece> = Vec::new();
        for (g, _, st) in &gs[from..to] {
            match out.last_mut() {
                Some((s, last)) if last == st => s.push_str(g),
                _ => out.push((g.to_string(), *st)),
            }
        }
        out
    };
    let blank = |i: usize| gs[i].0 == " ";
    let mut lines: Vec<Vec<Piece>> = Vec::new();
    let mut start = 0;
    let mut more = false;
    let mut last_start = 0;
    while start < gs.len() {
        if lines.len() == max_lines {
            more = true;
            break;
        }
        // as many graphemes as fit; one too wide for any line is left out
        let (mut end, mut used) = (start, 0);
        while end < gs.len() && used + gs[end].1 <= w {
            used += gs[end].1;
            end += 1;
        }
        if end == start {
            start += 1;
            continue;
        }
        let mut brk = end;
        if end < gs.len() && !blank(end) {
            // the last blank, else the last `/`, else where the line is full
            let at_blank = (start + 1..end).rev().find(|&i| blank(i));
            let after_slash = (start + 1..=end).rev().find(|&i| gs[i - 1].0 == "/");
            brk = at_blank.or(after_slash).unwrap_or(end);
        }
        let text_end = (start..brk).rev().find(|&i| !blank(i)).map_or(start, |i| i + 1);
        lines.push(line_of(start, text_end));
        last_start = start;
        start = brk;
        while start < gs.len() && blank(start) {
            start += 1;
        }
    }
    if lines.is_empty() {
        return vec![Vec::new()];
    }
    // out of lines inside a word with a `/` in it, a path: its end is what names the place, so
    // the last line keeps the end and gives up the start. Whole leading parts go behind `…/`,
    // the nearest kept while they fit; a last part wider than the line loses its own start
    if more && !(last_start..gs.len()).any(blank) && gs[last_start..].iter().any(|g| g.0 == "/") {
        lines.pop();
        let cells = |i: usize| gs[i..].iter().map(|g| g.1).sum::<usize>();
        let line = match (last_start + 1..gs.len()).find(|&i| gs[i - 1].0 == "/" && 2 + cells(i) <= w) {
            Some(i) => [vec![("…/".to_string(), gs[i - 1].2)], line_of(i, gs.len())].concat(),
            None => {
                let (mut i, mut used) = (gs.len(), 1);
                while i > last_start && used + gs[i - 1].1 <= w {
                    used += gs[i - 1].1;
                    i -= 1;
                }
                [vec![("…".to_string(), gs.get(i).map_or(Style::default(), |g| g.2))], line_of(i, gs.len())].concat()
            }
        };
        lines.push(line);
    } else if more {
        let mut last = lines.pop().unwrap_or_default();
        let st = last.last().map_or(Style::default(), |(_, st)| *st);
        last.push(("…".into(), st));
        // a full line: the cut takes its last grapheme and ends in the one `…`
        lines.push(truncate_pieces(last, w));
    }
    lines
}

/// Draw pieces from `x` on the pen's ground; returns the x after the last cell.
pub fn put_pieces(pen: &mut Pen, x: u16, y: u16, ps: &[Piece]) -> u16 {
    let mut x = x;
    for (s, st) in ps {
        x = pen.put(x, y, s, *st);
    }
    x
}

/// A horizontal rule `w` cells wide, with an optional label inset two cells from the left:
/// `── Reviews ─────────`. It owns all `w` cells: each is on the pen's ground, the blank each
/// side of the label included, and nothing is drawn outside them or the pen's clip (a wide
/// `rule_glyph` cut by the end becomes a blank).
pub fn rule(pen: &mut Pen, x: u16, y: u16, w: u16, label: &str, th: &Theme) {
    let mut pen = Pen::new(pen.g, Rect::new(x, y, w, 1), pen.ground, pen.clip);
    let clip = pen.clip;
    let line = Style::fg(th.rule_color);
    let put_line = |pen: &mut Pen, from: u16, to: u16| {
        let (mut cx, to) = (from, to.min(clip.right()));
        while cx < to {
            cx = pen.put(cx, y, &th.rule_glyph, line).max(cx.saturating_add(1));
        }
    };
    let end = x.saturating_add(w);
    if label.is_empty() || w < 8 {
        put_line(&mut pen, x, end);
        return;
    }
    put_line(&mut pen, x, x.saturating_add(2));
    let room = (w - 5) as usize;
    let e = pen.put(x.saturating_add(3), y, &crate::text::truncate(label, room), Style::fg(th.rule_label).bold());
    put_line(&mut pen, e.saturating_add(1), end);
}

/// One run's outcome. `None` is a slot where nothing ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Fail,
    Skip,
    Running,
    None,
}

/// The outcome names a strip accepts, besides null.
pub const OUTCOMES: [&str; 4] = ["ok", "fail", "skip", "running"];

impl Outcome {
    /// `ok`, `fail`, `skip`, `running`, or `None`/"" for no run; anything else is not an outcome.
    pub fn parse(s: Option<&str>) -> Option<Outcome> {
        Some(match s {
            None | Some("") => Outcome::None,
            Some("ok") => Outcome::Ok,
            Some("fail") => Outcome::Fail,
            Some("skip") => Outcome::Skip,
            Some("running") => Outcome::Running,
            _ => return None,
        })
    }
}

/// Cells a strip of `n` runs takes: with gaps, a blank between squares and none after the last.
pub fn runs_width(n: usize, gap: bool) -> u16 {
    (if gap { (n * 2).saturating_sub(1) } else { n }) as u16
}

/// How many runs fit in `w` cells.
pub fn runs_fit(w: u16, gap: bool) -> usize {
    if gap {
        (w as usize).div_ceil(2)
    } else {
        w as usize
    }
}

/// A run strip: oldest left, newest right, each run its outcome's glyph and color. When the
/// values don't fit `max` cells the oldest drop off, so the newest always shows.
pub fn run_pieces(th: &Theme, values: &[Outcome], max: u16) -> Vec<Piece> {
    let gap = th.runs.gap;
    let n = values.len().min(runs_fit(max, gap));
    let shown = &values[values.len() - n..];
    let mut out: Vec<Piece> = Vec::with_capacity(n);
    for (i, v) in shown.iter().enumerate() {
        let m = match v {
            Outcome::Ok => &th.runs.ok,
            Outcome::Fail => &th.runs.fail,
            Outcome::Skip => &th.runs.skip,
            Outcome::Running => &th.runs.running,
            Outcome::None => &th.runs.none,
        };
        let mut s = m.glyph.clone();
        if gap && i + 1 < n {
            s.push(' ');
        }
        out.push((s, Style::fg(m.color).bold_if(*v == Outcome::Fail)));
    }
    out
}

/// "2/20 failed" over the runs that happened (empty slots don't count), and whether the newest
/// of them failed. `None` when nothing ran.
pub fn run_summary(values: &[Outcome]) -> Option<(String, bool)> {
    run_count(values).map(|(failed, ran, newest_failed)| (format!("{failed}/{ran} failed"), newest_failed))
}

/// How many runs failed, how many happened (empty slots don't count), and whether the newest of
/// them failed. `None` when nothing ran. A table's `runs` column prints it as `2/20`.
pub fn run_count(values: &[Outcome]) -> Option<(usize, usize, bool)> {
    let ran: Vec<&Outcome> = values.iter().filter(|v| **v != Outcome::None).collect();
    let newest = ran.last()?;
    let failed = ran.iter().filter(|v| ***v == Outcome::Fail).count();
    Some((failed, ran.len(), **newest == Outcome::Fail))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Left,
    Right,
    Center,
}

/// One table column as the layout sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Column {
    pub title: String,
    pub align: Align,
    /// The widest cell in this column (the title is counted by the layout).
    pub natural: u16,
    /// The narrowest this column gets while anything optional is still on screen. A flexible
    /// column shrinks to it first; once every optional column is gone, a fixed column with
    /// `min < natural` (a run strip) gives cells, and last a flexible one goes under its `min`,
    /// down to [`FLEX_FLOOR`].
    pub min: u16,
    /// Shares the leftover width with the other flexible columns (text). Fixed columns take
    /// their natural width.
    pub flex: bool,
    /// May be dropped when the table doesn't fit.
    pub optional: bool,
    /// Its cells are a strip of marks with blanks between them (a run strip). Two strips side by
    /// side stand [`STRIP_GAP`] cells apart: at the usual one cell the gap between the columns
    /// equals the gap between two marks, and the two strips read as one.
    pub strip: bool,
    /// In a card ([`table_card`]) its title is printed before the cell when the cell stands on
    /// the card's second line: a bare number there means nothing without its name.
    pub label: bool,
    /// The lines its text may take in a row before it is cut with `…`: a column of notes or
    /// snippets worth reading without moving onto the row. 0 and 1 are one line.
    pub lines: u16,
    /// The table's rows are sorted by this column: its title ends in the direction's arrow
    /// ([`table_header`]), and the layout keeps the two cells that takes.
    pub sort: Option<Sort>,
}

/// The direction a table's rows are sorted in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    /// Smallest first: 1 2 10, a b c.
    Asc,
    /// Largest first.
    Desc,
}

impl Sort {
    /// The arrow a sorted column's title ends in: a triangle pointing the way the values
    /// grow down the column's rows (up: smallest first). One cell wide. The full-size triangle,
    /// not the small one (`▴`): beside a bold title in Ghostty the small one read as a speck
    /// (seen in a shot, 2026-12-16).
    pub fn arrow(self) -> &'static str {
        match self {
            Sort::Asc => "▲",
            Sort::Desc => "▼",
        }
    }
}

/// The cells a column's title takes in the header: the title, and for the sorted column a
/// blank and the arrow after it.
fn title_width(c: &Column) -> u16 {
    let t = width(&c.title).min(u16::MAX as usize) as u16;
    match c.sort {
        Some(_) if t > 0 => t.saturating_add(2),
        Some(_) => 1,
        None => t,
    }
}

/// What a cell sorts as ([`sort_key`]).
#[derive(Clone, Debug, PartialEq)]
pub enum SortKey {
    /// A number or a quantity, in its base unit (`35m` is 2100, `2h` 7200).
    Num(f64),
    /// Text, lower-cased.
    Text(String),
    /// Nothing: last in either direction.
    Empty,
}

/// What a cell's text sorts as: a number when it reads as one (`12`, `-3.5`, `1,204`, `$40`,
/// `#1482`, `97%`), a quantity in its base unit when it ends in a unit of time or size (`35m`
/// before `2h` before `1d`; `900K` before `1.2M`), else its text without case; blank text is
/// [`SortKey::Empty`].
pub fn sort_key(text: &str) -> SortKey {
    let t = text.trim();
    if t.is_empty() {
        return SortKey::Empty;
    }
    let (neg, body) = match t.strip_prefix(['-', '−']) {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let body = body.trim_start_matches(['$', '€', '£', '~', '<', '>', '#']);
    let digits: String = body.chars().take_while(|c| c.is_ascii_digit() || matches!(c, ',' | '.')).collect();
    let unit = body[digits.len()..].trim();
    let scale = match unit {
        "" | "%" => Some(1.0),
        "ms" => Some(1e-3),
        "s" | "sec" => Some(1.0),
        "m" | "min" => Some(60.0),
        "h" | "hr" => Some(3600.0),
        "d" => Some(86_400.0),
        "w" | "wk" => Some(604_800.0),
        "mo" => Some(2_592_000.0),
        "y" | "yr" => Some(31_536_000.0),
        "k" | "K" | "KB" | "kB" => Some(1e3),
        "M" | "MB" => Some(1e6),
        "G" | "GB" => Some(1e9),
        "T" | "TB" => Some(1e12),
        // any other short unit with no digit in it (`req`, `rows`): the bare number
        u if u.chars().count() <= 4 && !u.chars().any(|c| c.is_ascii_digit() || c == '.' || c.is_whitespace()) => Some(1.0),
        _ => None,
    };
    let n = digits.replace(',', "").parse::<f64>().ok().filter(|n| n.is_finite() && body.starts_with(|c: char| c.is_ascii_digit()));
    match (n, scale) {
        (Some(n), Some(k)) => SortKey::Num(if neg { -n * k } else { n * k }),
        _ => SortKey::Text(t.to_lowercase()),
    }
}

/// Text against text the way a reader orders names: runs of digits compare as numbers
/// (`pr-9` before `pr-12`), everything else character by character.
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let run = |it: &mut std::iter::Peekable<std::str::Chars>| -> String {
                    let mut s = String::new();
                    while let Some(c) = it.peek().copied().filter(|c| c.is_ascii_digit()) {
                        s.push(c);
                        it.next();
                    }
                    s.trim_start_matches('0').to_string()
                };
                let (x, y) = (run(&mut ai), run(&mut bi));
                let o = x.len().cmp(&y.len()).then_with(|| x.cmp(&y));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                ai.next();
                bi.next();
            }
        }
    }
}

/// The order of rows whose cells in the sorted column are `keys`: the indices of the rows,
/// first row first. Numbers come before text, each in the direction asked; rows with nothing
/// in the cell come last in either direction; rows that compare equal keep the order they had.
pub fn sort_rows(keys: &[SortKey], dir: Sort) -> Vec<usize> {
    use std::cmp::Ordering;
    let class = |k: &SortKey| match k {
        SortKey::Num(_) => 0,
        SortKey::Text(_) => 1,
        SortKey::Empty => 2,
    };
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_by(|&i, &j| {
        let (a, b) = (&keys[i], &keys[j]);
        let within = match (a, b) {
            (SortKey::Num(x), SortKey::Num(y)) => x.total_cmp(y),
            (SortKey::Text(x), SortKey::Text(y)) => natural_cmp(x, y),
            _ => Ordering::Equal,
        };
        class(a).cmp(&class(b)).then(if dir == Sort::Desc { within.reverse() } else { within })
    });
    order
}

/// Blank cells between two neighboring strip columns.
pub const STRIP_GAP: u16 = 3;

/// Where a visible column sits: its index in the columns, its x from the table's left, its width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub col: usize,
    pub x: u16,
    pub w: u16,
}

/// The fewest cells a flexible column keeps when nothing else can give: three letters and `…`.
pub const FLEX_FLOOR: u16 = 4;

/// Lay columns out in `avail` cells, one blank cell between columns ([`STRIP_GAP`] between two
/// strips).
///
/// Fixed columns take their natural width (the wider of title and cells); flexible columns share
/// what is left, none wider than its natural width, the narrow ones served first. When the
/// flexible columns would fall under their `min`, optional columns drop from the right instead.
/// With none left to drop, shrinkable fixed columns give up cells down to their `min`
/// (rightmost first), then whichever column is widest gives a cell at a time, text and fixed
/// alike, down to [`FLEX_FLOOR`] or its title; a strip keeps its `min`. Anything still too wide
/// runs off the
/// right edge, where drawing clips it.
pub fn table_layout(cols: &[Column], avail: u16) -> Vec<Slot> {
    let nat = |c: &Column| c.natural.max(title_width(c)).max(1);
    // a fixed column keeps its title whole: a cut title (`Sco…`) names nothing. A strip's
    // title may be longer than the few runs it can be squeezed to, so a strip is exempt
    let min = |c: &Column| if c.flex || c.strip { c.min } else { c.min.max(title_width(c)) }.clamp(1, nat(c));
    let mut vis: Vec<usize> = (0..cols.len()).collect();
    let gap = |a: usize, b: usize| if cols[a].strip && cols[b].strip { STRIP_GAP } else { 1 };
    let need = |vis: &[usize]| -> u32 {
        let cells: u32 = vis.iter().map(|&i| if cols[i].flex { min(&cols[i]) } else { nat(&cols[i]) } as u32).sum();
        cells + vis.windows(2).map(|p| gap(p[0], p[1]) as u32).sum::<u32>()
    };
    while need(&vis) > avail as u32 {
        match vis.iter().rposition(|&i| cols[i].optional) {
            Some(p) => {
                vis.remove(p);
            }
            None => break,
        }
    }
    let mut ws: Vec<u16> = vis.iter().map(|&i| if cols[i].flex { min(&cols[i]) } else { nat(&cols[i]) }).collect();
    let over = need(&vis).saturating_sub(avail as u32);
    if over > 0 {
        // squeeze shrinkable fixed columns to their minimum, rightmost first
        let mut over = over.min(u16::MAX as u32) as u16;
        for (k, &i) in vis.iter().enumerate().rev() {
            if !cols[i].flex {
                let give = (ws[k] - min(&cols[i])).min(over);
                ws[k] -= give;
                over -= give;
            }
        }
        // then whichever column is widest gives a cell, the rightmost of equals, until the
        // table fits or each is at its floor: four cells or its title. A strip keeps its minimum
        let floor = |k: usize| FLEX_FLOOR.max(title_width(&cols[vis[k]])).min(ws[k]);
        let floors: Vec<u16> = (0..vis.len()).map(floor).collect();
        while over > 0 {
            let Some(k) = (0..vis.len()).filter(|&k| !cols[vis[k]].strip && ws[k] > floors[k]).max_by_key(|&k| (ws[k], k)) else { break };
            // down to the next widest in one step, so a very wide column costs one pass
            let next = (0..vis.len()).filter(|&j| j != k && !cols[vis[j]].strip && ws[j] > floors[j]).map(|j| ws[j]).max().unwrap_or(0);
            let give = (ws[k] - next.max(floors[k]).min(ws[k] - 1)).min(over);
            ws[k] -= give;
            over -= give;
        }
    } else {
        // hand the spare cells to the flexible columns: the ones nearest their natural width fill
        // first, the rest split what remains evenly
        let mut spare = avail as u32 - need(&vis);
        let mut open: Vec<usize> = (0..vis.len()).filter(|&k| cols[vis[k]].flex && ws[k] < nat(&cols[vis[k]])).collect();
        open.sort_by_key(|&k| nat(&cols[vis[k]]) - ws[k]);
        while !open.is_empty() && spare > 0 {
            let share = (spare / open.len() as u32).max(1) as u16;
            let k = open.remove(0);
            let add = (nat(&cols[vis[k]]) - ws[k]).min(share).min(spare as u16);
            ws[k] += add;
            spare -= add as u32;
        }
    }
    let mut x = 0u16;
    let mut out: Vec<Slot> = Vec::with_capacity(vis.len());
    for (k, (&col, w)) in vis.iter().zip(ws).enumerate() {
        if k > 0 {
            x = x.saturating_add(gap(vis[k - 1], col));
        }
        out.push(Slot { col, x, w });
        x = x.saturating_add(w);
    }
    out
}

/// The cells a laid-out table spans.
pub fn table_width(slots: &[Slot]) -> u16 {
    slots.last().map(|s| s.x + s.w).unwrap_or(0)
}

/// Do the columns a table must keep fit in `avail` cells at their minimums, one blank between?
/// When they do not, [`table_layout`] can only cut every column to a few cells, and rows read
/// better as cards ([`card_layout`]).
pub fn table_fits(cols: &[Column], avail: u16) -> bool {
    let kept: Vec<&Column> = cols.iter().filter(|c| !c.optional).collect();
    let nat = |c: &Column| c.natural.max(title_width(c)).max(1) as u32;
    let cells: u32 = kept.iter().map(|c| if c.flex { nat(c).min(c.min.max(1) as u32) } else { nat(c) }).sum();
    cells + kept.len().saturating_sub(1) as u32 <= avail as u32
}

/// What a column's cell is in a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardPart {
    /// Before the title on the first line: a status mark, an id.
    Lead,
    /// The row's name: the first text column. It takes the rest of the first line.
    Title,
    /// A short cell: at the right of the first line when all of them fit there, else together
    /// on the second line.
    Meta,
    /// Long text: a line of its own under the others.
    Body,
    /// A column with nothing in any row: not drawn.
    Empty,
}

/// A text column this wide or narrower is a card's short cell, not a line of its own.
pub const CARD_META_MAX: u16 = 16;
/// The indent of a card's lines under its first when no mark leads the card, and the widest
/// leading column that counts as a mark ([`CardLayout::indent`]).
pub const CARD_INDENT: u16 = 2;

/// A table laid out as cards for `w` cells: one row is a few lines, every column on them, so
/// nothing is dropped and the long text has the whole width. Made by [`card_layout`] once for a
/// table; [`table_card`] draws each row from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardLayout {
    /// The cells every line of a card spans.
    pub w: u16,
    /// Per column.
    pub parts: Vec<CardPart>,
    /// The short cells sit at the right of the first line (they fit beside the title's
    /// minimum in every row); otherwise they share the second line.
    pub inline: bool,
    /// The cells the title has on the first line.
    pub title_room: u16,
    /// The cells a line under the first has, after the indent.
    pub body_room: u16,
    /// The indent of the lines under the first: where the first line's text starts after the
    /// mark that leads it (a column no wider than [`CARD_INDENT`], and its blank), so the
    /// card has one left edge under its mark; [`CARD_INDENT`] when no mark leads.
    pub indent: u16,
    lead_w: u16,
    meta_w: u16,
}

/// Lay a table's rows out as cards `w` cells wide. The columns before the first text column
/// lead the first line (a status mark, an id), that text column is the title, short columns
/// after it are the card's short cells and long text columns its body lines.
pub fn card_layout(cols: &[Column], w: u16) -> CardLayout {
    let title = cols.iter().position(|c| c.flex && c.natural > 0).or_else(|| cols.iter().position(|c| c.natural > 0));
    let mut parts: Vec<CardPart> = cols
        .iter()
        .enumerate()
        .map(|(i, c)| match title {
            _ if c.natural == 0 => CardPart::Empty,
            Some(t) if i == t => CardPart::Title,
            Some(t) if i < t => CardPart::Lead,
            _ if c.flex && c.natural > CARD_META_MAX => CardPart::Body,
            _ => CardPart::Meta,
        })
        .collect();
    // what leads may take half of the line: past that, the last of them (an author before
    // the title) is a short cell like the others
    let lead_of =
        |parts: &[CardPart]| -> u32 { cols.iter().zip(parts).filter(|(_, p)| **p == CardPart::Lead).map(|(c, _)| c.natural as u32 + 1).sum() };
    while lead_of(&parts) > w as u32 / 2 {
        let Some(last) = parts.iter().rposition(|p| *p == CardPart::Lead) else { break };
        parts[last] = CardPart::Meta;
    }
    let sum = |part: CardPart, gap: u32| -> u32 {
        cols.iter().zip(&parts).filter(|(_, p)| **p == part).map(|(c, _)| c.natural as u32 + c.strip as u32 + gap).sum()
    };
    let lead_w = sum(CardPart::Lead, 1) as u16;
    let meta_w = sum(CardPart::Meta, 2).saturating_sub(2).min(u16::MAX as u32) as u16;
    let title_min = title.map_or(0, |t| cols[t].min.clamp(1, cols[t].natural.max(1)));
    let inline = meta_w > 0 && lead_w as u32 + title_min as u32 + 2 + meta_w as u32 <= w as u32;
    let title_room = w.saturating_sub(lead_w).saturating_sub(if inline { meta_w + 2 } else { 0 });
    // under a mark, the card's other lines start where the first line's text does
    let mark = cols.iter().zip(&parts).find(|(_, p)| **p == CardPart::Lead).map(|(c, _)| c.natural).filter(|n| *n <= CARD_INDENT);
    let indent = mark.map_or(CARD_INDENT, |n| n + 1);
    CardLayout { w, parts, inline, title_room, body_room: w.saturating_sub(indent), indent, lead_w, meta_w }
}

/// One row as a card: `cells` are the row's cells by column, whole (a path cut to
/// [`CardLayout::title_room`] by its own rule may be handed in cut). Each line returned is
/// exactly `lay.w` cells. The title and the body lines are cut to one line with `…`, or
/// wrapped when `full` (the row has the focus). Short cells keep their column's width, so
/// they line up from card to card as a table's columns do.
pub fn table_card(th: &Theme, cols: &[Column], lay: &CardLayout, cells: &[Vec<Piece>], full: bool) -> Vec<Vec<Piece>> {
    const MAX_LINES: usize = 40;
    let blank = |n: usize| -> Piece { (" ".repeat(n), Style::default()) };
    let cell = |i: usize| -> Vec<Piece> { cells.get(i).cloned().unwrap_or_default() };
    // a cell in its column's width, aligned; a strip takes one cell more, for the cell after
    // its last mark that must not be blank (see `SYMBOL_SPACE`)
    let boxed = |i: usize, label: bool| -> Vec<Piece> {
        let c = &cols[i];
        let ps = truncate_pieces(cell(i), c.natural as usize);
        let pad = (c.natural as usize).saturating_sub(pieces_width(&ps));
        let (before, after) = match c.align {
            Align::Left => (0, pad),
            Align::Right => (pad, 0),
            Align::Center => (pad / 2, pad - pad / 2),
        };
        let mut out = Vec::new();
        // an empty cell has nothing to name: its label's cells stay blank, so the cells after
        // it keep their place from card to card (a totals card read `Reviews` over no number,
        // in a shot at 44 columns, 2026-12-16)
        if label && c.label && !c.title.is_empty() {
            let named = format!("{} ", c.title);
            out.push(if ps.is_empty() { blank(width(&named)) } else { (named, Style::fg(th.header)) });
        }
        out.push(blank(before));
        let marks = !ps.is_empty();
        out.extend(ps);
        if c.strip {
            out.push(if marks { (SYMBOL_SPACE.to_string(), Style::default()) } else { blank(1) });
        }
        out.push(blank(after));
        out.retain(|(s, _)| !s.is_empty());
        out
    };
    let of = |part: CardPart| -> Vec<usize> { (0..cols.len().min(lay.parts.len())).filter(|&i| lay.parts[i] == part).collect() };
    // a column's text in `room` cells: all of it when the row has the focus, else the lines the
    // column allows, one line cut wherever it is full
    let fit = |i: usize, room: usize| -> Vec<Vec<Piece>> {
        match (full, cols[i].lines) {
            (true, _) => wrap_pieces(&cell(i), room, MAX_LINES),
            (false, 0 | 1) => vec![truncate_pieces(cell(i), room)],
            (false, n) => wrap_pieces(&cell(i), room, n as usize),
        }
    };
    let mut lines: Vec<Vec<Piece>> = Vec::new();
    // the first line: what leads, the title, and the short cells when they fit beside it
    let mut lead: Vec<Piece> = Vec::new();
    for i in of(CardPart::Lead) {
        lead.extend(boxed(i, false));
        lead.push(blank(1));
    }
    let lead = truncate_pieces(lead, lay.lead_w as usize);
    let lead_pad = (lay.lead_w as usize).saturating_sub(pieces_width(&lead));
    let title = of(CardPart::Title).first().map(|&i| fit(i, lay.title_room as usize)).unwrap_or_default();
    let metas = of(CardPart::Meta);
    // every short cell keeps its place, an empty one as blanks, so they line up from card to
    // card; a row with none of them has no such line
    let meta_line = |label: bool| -> Vec<Vec<Piece>> {
        if metas.iter().all(|&i| pieces_width(&cell(i)) == 0) {
            return Vec::new();
        }
        metas.iter().map(|&i| boxed(i, label)).collect()
    };
    let title = if title.is_empty() { vec![Vec::new()] } else { title };
    for (n, t) in title.iter().enumerate().take(MAX_LINES) {
        let mut line = if n == 0 { lead.clone() } else { vec![blank(lay.lead_w as usize)] };
        if n == 0 {
            line.push(blank(lead_pad));
        }
        line.extend(t.iter().cloned());
        if n == 0 && lay.inline {
            let boxes: Vec<Vec<Piece>> = metas.iter().map(|&i| boxed(i, false)).collect();
            let used = pieces_width(&line);
            line.push(blank((lay.w as usize).saturating_sub(used + lay.meta_w as usize)));
            for (k, b) in boxes.into_iter().enumerate() {
                if k > 0 {
                    line.push(blank(2));
                }
                line.extend(b);
            }
        }
        lines.push(line);
    }
    // the short cells on a line of their own, wrapped by whole cells
    if !lay.inline {
        let boxes = meta_line(true);
        // two blanks between the cells, or one when that keeps them all on one line
        let cells: usize = boxes.iter().map(|b| pieces_width(b)).sum();
        let room = (lay.w as usize).saturating_sub(lay.indent as usize);
        let gap = if cells + 2 * boxes.len().saturating_sub(1) > room && cells + boxes.len().saturating_sub(1) <= room { 1 } else { 2 };
        let mut line: Vec<Piece> = Vec::new();
        for b in boxes {
            let (used, bw) = (pieces_width(&line), pieces_width(&b));
            if used > 0 && lay.indent as usize + used + gap + bw > lay.w as usize {
                lines.push(std::iter::once(blank(lay.indent as usize)).chain(std::mem::take(&mut line)).collect());
            }
            if !line.is_empty() {
                line.push(blank(gap));
            }
            line.extend(b);
        }
        if !line.is_empty() {
            lines.push(std::iter::once(blank(lay.indent as usize)).chain(line).collect());
        }
    }
    for i in of(CardPart::Body) {
        if pieces_width(&cell(i)) == 0 {
            continue;
        }
        for l in fit(i, lay.body_room as usize) {
            lines.push(std::iter::once(blank(lay.indent as usize)).chain(l).collect());
        }
    }
    lines.truncate(MAX_LINES);
    // every line exactly the card's width
    lines
        .into_iter()
        .map(|l| {
            let mut l = truncate_pieces(l, lay.w as usize);
            let used = pieces_width(&l);
            l.push(blank((lay.w as usize).saturating_sub(used)));
            l.retain(|(s, _)| !s.is_empty());
            l
        })
        .collect()
}

/// The ground of a table's row `row` (0 is the first under the header) on a table drawn on
/// `ground`: every second row takes the theme's stripe while [`Theme::zebra`] is on, and a
/// selected row takes [`Theme::select_ground`] whichever it was. Every line of a row that wraps
/// is one row, so it keeps one ground; draw each cell with [`table_cell`] on it.
pub fn table_row_ground(th: &Theme, row: usize, selected: bool, ground: Rgb) -> Rgb {
    if selected {
        th.select_ground
    } else if th.zebra && row % 2 == 1 {
        th.zebra_ground
    } else {
        ground
    }
}

/// Draw one cell's pieces in its slot: cut to the slot's width with `…`, then aligned. The
/// cell owns its slot: every cell of it is on the pen's ground, the padding beside the text
/// included, so a caller need not paint under a table (and a mark drawn in the slot goes on
/// after it).
pub fn table_cell(pen: &mut Pen, x0: u16, y: u16, slot: Slot, align: Align, ps: Vec<Piece>) {
    let left = x0.saturating_add(slot.x);
    pen.fill(Rect::new(left, y, slot.w, 1));
    let ps = truncate_pieces(ps, slot.w as usize);
    let pad = slot.w.saturating_sub(pieces_width(&ps).min(u16::MAX as usize) as u16);
    let x = left.saturating_add(match align {
        Align::Left => 0,
        Align::Right => pad,
        Align::Center => pad / 2,
    });
    put_pieces(pen, x, y, &ps);
}

/// A column's title as the header prints it in `w` cells: the title in bold, and for the
/// column the rows are sorted by a blank and the direction's arrow after it, in the theme's
/// emphasis. Too narrow, the title is cut and the arrow stays: the arrow is the news.
fn title_pieces(th: &Theme, c: &Column, w: u16) -> Vec<Piece> {
    let title = Style::fg(th.header).bold();
    let Some(dir) = c.sort else { return vec![(c.title.clone(), title)] };
    let arrow = (dir.arrow().to_string(), Style::fg(th.emphasis).bold());
    if c.title.is_empty() || w < 3 {
        return vec![arrow];
    }
    let mut ps = truncate_pieces(vec![(c.title.clone(), title)], w as usize - 2);
    ps.push((" ".into(), title));
    ps.push(arrow);
    ps
}

/// A table's header: the titles in bold on row `y` (when any column has one), and a thin rule
/// under them. Returns the rows used: 2 with titles, 1 without. It owns those rows for the
/// table's width: each cell is on the pen's ground, the blank between two columns included.
/// The column the rows are sorted by ([`Column::sort`]) ends its title in an arrow.
pub fn table_header(pen: &mut Pen, x0: u16, y: u16, cols: &[Column], slots: &[Slot], th: &Theme) -> u16 {
    let titled = slots.iter().any(|s| cols.get(s.col).is_some_and(|c| !c.title.is_empty() || c.sort.is_some()));
    let mut y = y;
    let w = table_width(slots);
    if titled {
        pen.fill(Rect::new(x0, y, w, 1));
        for s in slots {
            let Some(c) = cols.get(s.col) else { continue };
            table_cell(pen, x0, y, *s, c.align, title_pieces(th, c, s.w));
        }
        y = y.saturating_add(1);
    }
    // `rule` owns its cells and cuts a wide glyph at the table's edge
    rule(pen, x0, y, w, "", th);
    1 + titled as u16
}

/// A table cell that is a status pill: a word on a coloured body ([`parts::pill`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PillCell<'a> {
    /// The pill's word. Empty: the cell is blank.
    pub text: &'a str,
    /// What stands for the pill in a slot too narrow for a cut word, one cell wide. Empty (or
    /// not one cell): the word's first letter.
    pub mark: &'a str,
    /// The body and the text on it.
    pub look: Pill,
    /// The status's own colour: the word without its body and the lone mark are drawn in it (a
    /// soft pill's body is too faint to carry them, and a solid pill's ink is the ground's
    /// colour).
    pub accent: Rgb,
    /// Draw the word without its body even where the whole pill would fit. A caller sets it on
    /// every pill of a column whose widest pill does not fit: a column of bare words with one
    /// short word on a body among them reads as one row being different.
    pub short: bool,
}

/// The fewest cells a pill's word is cut to: three letters and the `…`. In fewer the cell is
/// one mark, since `m…` says no more than `m`.
pub const PILL_WORD_MIN: u16 = 4;

/// The cells a pill cell takes whole: its word and the two caps.
pub fn pill_cell_width(text: &str) -> u16 {
    if text.is_empty() {
        return 0;
    }
    (width(text).min(u16::MAX as usize - 2) + 2) as u16
}

/// Draw a status pill in its slot, aligned as the column is. The cell owns its slot: every
/// cell of it is on `ground` but the pill's body, which is on its fill, so a stripe or a
/// selection shows beside the pill and under its round caps. In a slot too narrow for the
/// whole pill it gives way in steps, each bold in the status's colour and each readable
/// without it: the word with no body, cut with `…` while it has [`PILL_WORD_MIN`] cells
/// (`merg…`), then one cell, the caller's mark or the word's first letter (`m`). The body goes
/// first because its caps cost two cells of the word; the colour alone is never the signal.
// the grid, the ground and the clip are one `Pen` once the widgets take one, as `parts` do
#[allow(clippy::too_many_arguments)]
pub fn table_pill(g: &mut Grid, x0: u16, y: u16, slot: Slot, align: Align, cell: &PillCell, ground: Rgb, clip: Rect) {
    let left = x0.saturating_add(slot.x);
    let own = Rect::new(left, y, slot.w, 1).intersect(clip);
    g.fill(own, Style::default().on(ground));
    let full = pill_cell_width(cell.text);
    if full == 0 || slot.w == 0 {
        return;
    }
    let whole = full <= slot.w && !cell.short;
    // what stands in the slot: the word (on its body, or bare and cut to the slot), or one cell
    let word_fits = slot.w >= PILL_WORD_MIN || slot.w as usize >= width(cell.text);
    let first = crate::text::graphemes(cell.text).next().filter(|(_, w)| *w == 1).map(|(g, _)| g);
    let shown = match () {
        _ if whole => cell.text.to_string(),
        _ if word_fits => crate::text::truncate(cell.text, slot.w as usize).into_owned(),
        _ if width(cell.mark) == 1 => cell.mark.to_string(),
        _ => first.unwrap_or("●").to_string(),
    };
    let w = if whole { full } else { width(&shown).min(slot.w as usize) as u16 };
    let pad = slot.w - w;
    let x = left.saturating_add(match align {
        Align::Left => 0,
        Align::Right => pad,
        Align::Center => pad / 2,
    });
    let mut pen = g.pen(ground, own);
    if whole {
        parts::pill(&mut pen, x, y, &shown, cell.look);
    } else {
        pen.put(x, y, &shown, Style::fg(cell.accent).bold());
    }
}

/// A table cell that is a small bar with its number: a share of a whole, `3/10` or `45%`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarCell<'a> {
    /// How full, 0 to 1. Anything else (NaN, a negative) draws as the nearest of the two.
    pub frac: f32,
    /// The number beside the bar, as text: `45%`, `3/10`. Empty: the bar alone.
    pub label: &'a str,
    /// The cells the column's widest label takes: every row's label is right-aligned in that
    /// many, so the bars of a column are one length and its numbers end on one edge.
    pub label_w: u16,
    /// The filled part, from the bar's left end to its right.
    pub fill: Ramp,
    /// The unfilled part of the line.
    pub track: Rgb,
    /// The label's colour.
    pub ink: Rgb,
}

/// The fewest cells a bar is drawn in. A slot with fewer left beside the label shows the label
/// alone: the number is the fact, the bar its picture.
pub const CELL_BAR_MIN: u16 = 4;
/// The cells a bar takes in a column at its natural width ([`bar_cell_width`]).
pub const CELL_BAR: u16 = 10;

/// The cells a bar cell wants: [`CELL_BAR`] of bar, and a blank and the label when there is one.
pub fn bar_cell_width(label_w: u16) -> u16 {
    CELL_BAR.saturating_add(if label_w > 0 { label_w.saturating_add(1) } else { 0 })
}

/// Draw a bar and its number in a slot: the bar from the slot's left, the label right-aligned
/// at its right in `label_w` cells, a blank between. The bar is a heavy line, filled from the
/// left in half cells and in the track's colour after that. A line and not blocks: the bars of
/// a column stand one under another, and full-height blocks fused into one shape down the
/// column (read in a Ghostty shot of a fourteen-row table, 2026-12-16), while a line leaves
/// each row its own and lets a stripe run under it. A share above nothing shows at least half
/// a cell, a share short of the whole is never drawn full. The cell owns its slot: every cell
/// is on `ground`. Too narrow, the bar goes first, whole (under [`CELL_BAR_MIN`] cells it is
/// no picture of anything), and the label has the slot; a slot narrower than the label cuts
/// it with `…`.
// the grid, the ground and the clip are one `Pen` once the widgets take one, as `parts` do
pub fn table_bar(g: &mut Grid, x0: u16, y: u16, slot: Slot, cell: &BarCell, ground: Rgb, clip: Rect) {
    let left = x0.saturating_add(slot.x);
    let own = Rect::new(left, y, slot.w, 1).intersect(clip);
    g.fill(own, Style::default().on(ground));
    let label_w = cell.label_w.max(width(cell.label).min(u16::MAX as usize) as u16);
    let beside = if label_w > 0 { label_w.saturating_add(1) } else { 0 };
    let bar = slot.w.saturating_sub(beside);
    let bar = if bar >= CELL_BAR_MIN { bar } else { 0 };
    if bar > 0 {
        let frac = if cell.frac.is_finite() { cell.frac.clamp(0.0, 1.0) } else { 0.0 };
        let all = bar as u32 * 2;
        let halves = (frac * all as f32).round() as u32;
        let halves = if frac > 0.0 { halves.max(1) } else { 0 };
        let halves = if frac < 1.0 { halves.min(all - 1) } else { all };
        for k in 0..bar {
            let t = if bar > 1 { k as f32 / (bar - 1) as f32 } else { 0.0 };
            let (sym, color) = match halves.saturating_sub(k as u32 * 2) {
                0 => ("━", cell.track),
                1 => ("╸", cell.fill.at(t)),
                _ => ("━", cell.fill.at(t)),
            };
            g.put_clipped(left.saturating_add(k), y, sym, Style::fg(color).on(ground), own);
        }
    }
    let room = if bar > 0 { label_w } else { slot.w };
    let label = crate::text::truncate(cell.label, room as usize);
    let x = left.saturating_add(slot.w).saturating_sub(width(&label).min(u16::MAX as usize) as u16);
    g.put_clipped(x, y, &label, Style::fg(cell.ink).on(ground), own);
}

/// A table's footer, the row of totals under its last row: a thin rule on row `y`, the header's
/// rule again, and under it `cells` (by column, as [`table_cell`] takes them) in bold, each in
/// its column's slot and alignment, so a sum stands under the numbers it adds. Returns the rows
/// used, 2. It owns those rows for the table's width, on `ground`: the footer is not a row of
/// the body, so it takes no stripe, and the rule and the weight set it apart.
// the grid, the ground and the clip are one `Pen` once the widgets take one, as `parts` do
#[allow(clippy::too_many_arguments)]
pub fn table_footer(
    g: &mut Grid,
    x0: u16,
    y: u16,
    cols: &[Column],
    slots: &[Slot],
    cells: &[Vec<Piece>],
    th: &Theme,
    ground: Rgb,
    clip: Rect,
) -> u16 {
    let w = table_width(slots);
    rule(&mut g.pen(ground, clip), x0, y, w, "", th);
    let y = y.saturating_add(1);
    g.fill(Rect::new(x0, y, w, 1).intersect(clip), Style::default().on(ground));
    for s in slots {
        let Some(c) = cols.get(s.col) else { continue };
        let ps = cells.get(s.col).map(|ps| ps.iter().map(|(t, st)| (t.clone(), st.bold())).collect()).unwrap_or_default();
        table_cell(&mut g.pen(ground, clip), x0, y, *s, c.align, ps);
    }
    2
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::EVERFOREST;
    use crate::grid::assert_lines;

    fn th() -> Theme {
        Theme::new(&EVERFOREST)
    }

    fn col(title: &str, natural: u16) -> Column {
        Column { title: title.into(), natural, min: natural, ..Default::default() }
    }

    fn text(ps: &[Piece]) -> String {
        ps.iter().map(|(s, _)| s.as_str()).collect()
    }

    #[test]
    fn badges_are_stable_distinct_and_overridable() {
        let mut t = th();
        assert_eq!(t.badge("ada"), t.badge("ada"), "the same name, the same badge");
        assert_eq!(t.badge("Ada "), t.badge("ada"), "case and stray spaces don't change it");
        // pinned: a badge must not change between runs, builds or machines
        assert_eq!(name_hash("ada"), name_hash("ada"));
        assert_ne!(name_hash("ada"), name_hash("adb"));
        let names = ["ada", "grace", "linus", "margaret", "ken", "dennis", "barbara", "edsger", "donald", "alan", "john", "frances"];
        let badges: Vec<Mark> = names.iter().map(|n| t.badge(n)).collect();
        let mut pairs: Vec<(String, Rgb)> = badges.iter().map(|m| (m.glyph.clone(), m.color)).collect();
        pairs.sort_by(|a, b| (a.0.as_str(), a.1 .0, a.1 .1, a.1 .2).cmp(&(b.0.as_str(), b.1 .0, b.1 .1, b.1 .2)));
        pairs.dedup();
        assert!(pairs.len() >= 11, "twelve names, {} distinct badges", pairs.len());
        // glyph and color move independently: neither is a function of the other
        let glyphs: std::collections::HashSet<&str> = badges.iter().map(|m| m.glyph.as_str()).collect();
        let colors: std::collections::HashSet<Rgb> = badges.iter().map(|m| m.color).collect();
        assert!(glyphs.len() >= 6 && colors.len() >= 6, "{} glyphs, {} colors", glyphs.len(), colors.len());
        t.who_names.insert("ada".into(), WhoOverride { glyph: Some("λ".into()), color: None });
        let hashed = th().badge("ada");
        assert_eq!(t.badge("ADA"), Mark { glyph: "λ".into(), color: hashed.color }, "the override wins, half by half");
        t.who_names.insert("ada".into(), WhoOverride { glyph: None, color: Some(Rgb(1, 2, 3)) });
        assert_eq!(t.badge("ada"), Mark { glyph: hashed.glyph, color: Rgb(1, 2, 3) });
        assert_eq!(t.id_color("PR-12"), t.id_color("pr-12"));
        assert_eq!(text(&who_pieces(&t, "grace")), format!("{}\u{a0}grace", t.badge("grace").glyph));
    }

    /// Slot `k` is glyph `k % G` and colour `(k + k / G) % C`: the first `G * C` slots are all
    /// different pairs, each run of `G` slots from a multiple of `G` (0 to 11, 12 to 23, ...)
    /// differs in both halves, and there is no slot past the last pair. (Every `G` consecutive
    /// slots cannot differ in both: sliding the window by one would force the colour to repeat
    /// every `G` slots, leaving only `G` pairs.)
    #[test]
    fn slots_give_every_pair_once_and_neighbours_differ_in_both_halves() {
        let t = th();
        let (g, c) = (t.who_glyphs.len(), t.who_colors.len());
        assert_eq!(g * c, 144);
        let marks: Vec<Mark> = (0..g * c).map(|k| t.badge_for_slot(k).expect("a slot below G*C has a mark")).collect();
        let pairs: std::collections::HashSet<(String, Rgb)> = marks.iter().map(|m| (m.glyph.clone(), m.color)).collect();
        assert_eq!(pairs.len(), 144, "144 slots, 144 different pairs");
        assert_eq!(t.badge_for_slot(144), None);
        assert_eq!(t.badge_for_slot(usize::MAX), None);
        assert_eq!(marks[0], Mark { glyph: t.who_glyphs[0].clone(), color: t.who_colors[0] });
        assert_eq!(marks[13], Mark { glyph: t.who_glyphs[1].clone(), color: t.who_colors[2] });
        for w in marks.chunks(g) {
            let gs: std::collections::HashSet<&str> = w.iter().map(|m| m.glyph.as_str()).collect();
            let cs: std::collections::HashSet<Rgb> = w.iter().map(|m| m.color).collect();
            assert_eq!((gs.len(), cs.len()), (g, g), "a run of {g} slots differs in glyph and colour");
        }
        let mut empty = th();
        empty.who_glyphs.clear();
        assert_eq!(empty.badge_for_slot(0), None, "no glyphs, no slots");
    }

    /// An assigned name draws its assigned mark, whatever its case; an override still wins
    /// half by half; a name nobody assigned keeps the hash's badge, so pictures drawn without
    /// a registry do not move.
    #[test]
    fn an_assigned_badge_wins_over_the_hash_and_loses_to_an_override() {
        let plain = th();
        let mut t = th();
        let slot = t.badge_for_slot(7).unwrap();
        t.who_assigned.insert("ada".into(), slot.clone());
        assert_eq!(t.badge("Ada "), slot);
        assert_eq!(t.badge("grace"), plain.badge("grace"), "an unassigned name hashes as before");
        // the fallback is today's hash, computed independently, so a change to it shows here
        for n in ["grace", "linus", "Margaret", "ken"] {
            assert_eq!(t.badge(n), hashed_badge(&plain, n), "{n}");
        }
        t.who_names.insert("ada".into(), WhoOverride { glyph: Some("λ".into()), color: None });
        assert_eq!(t.badge("ada"), Mark { glyph: "λ".into(), color: slot.color }, "the override's glyph, the slot's colour");
        t.who_names.insert("ada".into(), WhoOverride { glyph: None, color: Some(Rgb(1, 2, 3)) });
        assert_eq!(t.badge("ada"), Mark { glyph: slot.glyph.clone(), color: Rgb(1, 2, 3) });
    }

    /// The hash's badge computed from the public pieces, independently of `badge`.
    fn hashed_badge(t: &Theme, name: &str) -> Mark {
        let h = name_hash(&name.trim().to_lowercase());
        Mark { glyph: t.who_glyphs[((h >> 32) % 12) as usize].clone(), color: t.who_colors[((h & 0xffff_ffff) % 12) as usize] }
    }

    /// A badge's symbol and name are joined by a no-break space: one cell wide, never a place
    /// to wrap, and still there when the name is cut.
    #[test]
    fn a_badge_is_one_word_with_a_one_cell_no_break_space() {
        let t = th();
        let ps = who_pieces(&t, "grace");
        assert_eq!(width("\u{a0}"), 1);
        assert_eq!(pieces_width(&ps), 1 + 1 + 5);
        assert_eq!(ps[0].0.chars().nth(1), Some(SYMBOL_SPACE));
        // wrapping breaks at spaces only: the badge moves to the next line whole
        let mut line = vec![("reviewed by".to_string(), Style::default())];
        line.push((" ".to_string(), Style::default()));
        line.extend(ps.clone());
        let rows = crate::text::wrap_runs(&line, 13);
        assert_eq!(rows.len(), 2);
        assert_eq!(text(&rows[1]), text(&ps), "symbol and name stay together");
        assert_eq!(crate::text::wrap(&text(&ps), 3).concat(), text(&ps).replace(' ', ""), "no break point inside it: only a hard split of the word");
        // cut to four cells: the symbol, its no-break space, one letter, the ellipsis
        let cut = text(&truncate_pieces(ps.clone(), 4));
        assert_eq!(cut, format!("{}\u{a0}g…", t.badge("grace").glyph));
        // the guard after a strip is the same character, on the pen's ground and inside its clip
        let mut g = Grid::new(4, 1);
        let mut pen = g.pen(EVERFOREST.bg0, Rect::new(0, 0, 3, 1));
        symbol_guard(&mut pen, 2, 0);
        symbol_guard(&mut pen, 3, 0);
        let mut b = [0u8; 4];
        assert_eq!(g.get(2, 0).unwrap().sym.as_str(&mut b), "\u{a0}");
        assert_eq!(g.get(2, 0).unwrap().style.bg, Some(EVERFOREST.bg0));
        assert_eq!(g.get(3, 0).unwrap().sym.as_str(&mut b), " ", "outside the clip: untouched");
    }

    #[test]
    fn default_glyphs_are_one_cell_and_colors_stand_apart() {
        let t = th();
        assert_eq!((t.who_glyphs.len(), t.who_colors.len()), (12, 12));
        for g in t.who_glyphs.iter().chain([
            &t.rule_glyph,
            &t.runs.ok.glyph,
            &t.runs.fail.glyph,
            &t.runs.skip.glyph,
            &t.runs.running.glyph,
            &t.runs.none.glyph,
        ]) {
            assert_eq!(width(g), 1, "{g} must be one cell");
        }
        let uniq: std::collections::HashSet<&String> = t.who_glyphs.iter().collect();
        assert_eq!(uniq.len(), 12);
        let dist = |a: Rgb, b: Rgb| {
            let (a, b) = (a.to_oklab(), b.to_oklab());
            ((a.l - b.l).powi(2) + (a.a - b.a).powi(2) + (a.b - b.b).powi(2)).sqrt()
        };
        let p = &EVERFOREST;
        for (i, a) in t.who_colors.iter().enumerate() {
            for b in &t.who_colors[i + 1..] {
                assert!(dist(*a, *b) > 0.035, "{} and {} read as one color ({})", a.to_hex(), b.to_hex(), dist(*a, *b));
            }
            // red means failure, grey means inactive: no badge may pass for either
            assert!(dist(*a, p.red) > 0.06, "{} is too close to red", a.to_hex());
            let lab = a.to_oklab();
            assert!(lab.a.hypot(lab.b) > 0.045, "{} reads as grey", a.to_hex());
            assert!(a.to_oklab().l - p.bg0.to_oklab().l > 0.3, "{} is too dark for the ground", a.to_hex());
        }
    }

    #[test]
    fn run_strip_has_a_cross_for_failure_and_keeps_the_newest() {
        let v = [Outcome::Ok, Outcome::Fail, Outcome::Skip, Outcome::Running, Outcome::None, Outcome::Ok];
        // by default the squares sit in adjacent cells, one cell a run
        let ps = run_pieces(&th(), &v, 40);
        assert_eq!(text(&ps), "▪✗▪▪·▪");
        assert_eq!(pieces_width(&ps) as u16, runs_width(6, false));
        assert_eq!(text(&run_pieces(&th(), &v, 3)), "▪·▪", "three cells hold the three newest");
        // with the gap a theme may ask for
        let mut t = th();
        t.runs.gap = true;
        let ps = run_pieces(&t, &v, 40);
        assert_eq!(text(&ps), "▪ ✗ ▪ ▪ · ▪");
        assert_eq!(pieces_width(&ps) as u16, runs_width(6, true));
        let colors: Vec<Rgb> = ps.iter().map(|(_, s)| s.fg.unwrap()).collect();
        let p = &EVERFOREST;
        assert_eq!(colors, [p.green, p.red, p.grey0, p.yellow, p.bg4, p.green]);
        // five cells hold three runs: the three newest
        let ps = run_pieces(&t, &v, 5);
        assert_eq!(text(&ps), "▪ · ▪");
        assert_eq!(ps[0].1.fg, Some(p.yellow), "the oldest dropped off the left");
        let mut tight = th();
        tight.runs.gap = false;
        assert_eq!(text(&run_pieces(&tight, &v, 4)), "▪▪·▪");
        assert_eq!((runs_fit(5, true), runs_fit(6, true), runs_width(0, true)), (3, 3, 0));
        assert_eq!(run_summary(&v), Some(("1/5 failed".into(), false)), "the empty slot isn't a run");
        assert_eq!(run_summary(&[Outcome::Ok, Outcome::Fail, Outcome::None]), Some(("1/2 failed".into(), true)));
        assert_eq!(run_summary(&[Outcome::None]), None);
        assert_eq!(Outcome::parse(Some("fail")), Some(Outcome::Fail));
        assert_eq!(Outcome::parse(None), Some(Outcome::None));
        assert_eq!(Outcome::parse(Some("flaky")), None);
    }

    /// Pieces go on the pen's ground whatever ground their styles name, stop at its clip, and
    /// the call returns the x after the text, cut or not, so a caller can place what follows.
    #[test]
    fn put_pieces_writes_on_the_pen_and_returns_the_x_after() {
        let (ground, other) = (EVERFOREST.bg0, EVERFOREST.bg2);
        let (ink, ok) = (EVERFOREST.fg, EVERFOREST.green);
        let mut g = Grid::new(10, 1);
        let ps = [("build ".to_string(), Style::fg(ink).on(other)), ("passed".to_string(), Style::fg(ok))];
        assert_eq!(put_pieces(&mut g.pen(ground, Rect::new(0, 0, 9, 1)), 1, 0, &ps), 13);
        assert_lines(
            &g.to_styled_text(&[("ground", ground), ("other", other), ("ink", ink), ("ok", ok)]),
            &[" build pa", "", ".aaaaaabb.", "", "a = ink on ground", "b = ok on ground"],
        );
    }

    #[test]
    fn rule_runs_the_width_with_its_label_inset() {
        let t = th();
        let mut g = Grid::new(24, 2);
        let a = g.area();
        rule(&mut g.pen(EVERFOREST.bg0, a), 1, 0, 20, "Reviews", &t);
        rule(&mut g.pen(EVERFOREST.bg0, a), 1, 1, 20, "", &t);
        // the rule owns all twenty cells, the blank each side of the label included
        assert_lines(
            &g.to_styled_text(&[("line", t.rule_color), ("label", t.rule_label), ("ground", EVERFOREST.bg0)]),
            &[
                " ── Reviews ─────────",
                " ────────────────────",
                "",
                ".aabcccccccbaaaaaaaaa...",
                ".aaaaaaaaaaaaaaaaaaaa...",
                "",
                "a = line on ground",
                "b = - on ground",
                "c = label on ground bold",
            ],
        );
    }

    /// A table cell owns its slot and a header its rows, for any place, slot, text and clip:
    /// no panic, every cell of its own inside the clip on the ground it was given, and
    /// nothing drawn outside them.
    #[test]
    fn fuzz_table_cells_and_headers_own_their_cells() {
        const TEXTS: [&str; 6] = ["", "7", "name", "日本語のタイトル", "a long title that cannot fit", "👩\u{200d}💻"];
        const ALIGNS: [Align; 3] = [Align::Left, Align::Right, Align::Center];
        let ground = EVERFOREST.bg1;
        fn below(seed: &mut u64, n: u16) -> u16 {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((*seed >> 33) % n as u64) as u16
        }
        fn at(seed: &mut u64, max: u16) -> u16 {
            if below(seed, 9) == 0 {
                u16::MAX - below(seed, 4)
            } else {
                below(seed, max)
            }
        }
        // every cell of `own` on the ground (or on the body of the pill or the bar the cell
        // holds), every other cell as it was
        let (body, track) = (EVERFOREST.purple, EVERFOREST.bg3);
        let check = |what: &str, case: usize, g: &Grid, before: &Grid, own: &[Rect]| {
            for cy in 0..g.h {
                for cx in 0..g.w {
                    let (now, was) = (g.get(cx, cy).unwrap(), before.get(cx, cy).unwrap());
                    if own.iter().any(|r| r.contains(cx, cy)) {
                        let bodies = [Some(ground), (what == "pill").then_some(body)];
                        assert!(
                            now.style.bg.is_some() && bodies.contains(&now.style.bg),
                            "case {case}: ({cx},{cy}) is the {what}'s and not on its ground\n{}",
                            g.to_styled_text(&[])
                        );
                    } else {
                        assert_eq!(now, was, "case {case}: ({cx},{cy}) is outside the {what}'s cells\n{}", g.to_styled_text(&[]));
                    }
                }
            }
        };
        let mut s = 0x2545_f491_4f6c_dd1du64;
        for case in 0..2000 {
            let mut g = Grid::new(1 + below(&mut s, 30), 1 + below(&mut s, 3));
            let (x0, y) = (at(&mut s, 12), at(&mut s, 4));
            let clip = if below(&mut s, 3) == 0 { Rect::new(at(&mut s, 20), at(&mut s, 3), at(&mut s, 30), at(&mut s, 4)) } else { g.area() };
            let before = g.clone();
            let kind = below(&mut s, 4);
            if kind < 3 {
                let slot = Slot { col: 0, x: at(&mut s, 20), w: at(&mut s, 16) };
                let text = TEXTS[below(&mut s, 6) as usize];
                let what = match kind {
                    0 => {
                        table_cell(
                            &mut g.pen(ground, clip),
                            x0,
                            y,
                            slot,
                            ALIGNS[below(&mut s, 3) as usize],
                            vec![(text.to_string(), Style::default())],
                        );
                        "cell"
                    }
                    1 => {
                        let cell = PillCell {
                            text,
                            mark: ["", "✓", "日本", "\u{301}"][below(&mut s, 4) as usize],
                            look: Pill { fill: body, ink: EVERFOREST.bg0 },
                            accent: body,
                            short: below(&mut s, 4) == 0,
                        };
                        table_pill(&mut g, x0, y, slot, ALIGNS[below(&mut s, 3) as usize], &cell, ground, clip);
                        "pill"
                    }
                    _ => {
                        let frac = [0.0, 0.42, 1.0, -3.0, 7.5, f32::NAN, f32::INFINITY][below(&mut s, 7) as usize];
                        let cell = BarCell {
                            frac,
                            label: text,
                            label_w: at(&mut s, 12),
                            fill: Ramp { from: EVERFOREST.green, to: EVERFOREST.aqua },
                            track,
                            ink: EVERFOREST.fg,
                        };
                        table_bar(&mut g, x0, y, slot, &cell, ground, clip);
                        "bar"
                    }
                };
                check(what, case, &g, &before, &[Rect::new(x0.saturating_add(slot.x), y, slot.w, 1).intersect(clip)]);
            } else {
                let cols: Vec<Column> = (0..1 + below(&mut s, 4))
                    .map(|_| Column {
                        title: TEXTS[below(&mut s, 6) as usize].into(),
                        natural: 1 + below(&mut s, 12),
                        min: 1,
                        align: ALIGNS[below(&mut s, 3) as usize],
                        sort: [None, None, Some(Sort::Asc), Some(Sort::Desc)][below(&mut s, 4) as usize],
                        ..Default::default()
                    })
                    .collect();
                let slots = table_layout(&cols, below(&mut s, 40));
                // the header, or the footer with a cell for some of the columns
                let (what, rows) = if below(&mut s, 2) == 0 {
                    let rows = table_header(&mut g.pen(ground, clip), x0, y, &cols, &slots, &th());
                    assert_eq!(rows, 1 + slots.iter().any(|s| !cols[s.col].title.is_empty() || cols[s.col].sort.is_some()) as u16, "case {case}");
                    ("header", rows)
                } else {
                    let cells: Vec<Vec<Piece>> =
                        (0..below(&mut s, 6)).map(|_| vec![(TEXTS[below(&mut s, 6) as usize].to_string(), Style::default())]).collect();
                    ("footer", table_footer(&mut g, x0, y, &cols, &slots, &cells, &th(), ground, clip))
                };
                // (rows past the grid's last, or the one after `u16::MAX`, are nobody's)
                let own: Vec<Rect> =
                    (0..rows).filter_map(|r| y.checked_add(r)).map(|yy| Rect::new(x0, yy, table_width(&slots), 1).intersect(clip)).collect();
                check(what, case, &g, &before, &own);
            }
        }
    }

    /// The conventions every component follows (the crate docs) held against `rule` for any
    /// place, width, label, glyph and clip: no panic, nothing drawn outside the clip or its own
    /// cells, and every cell of its own inside the clip on the ground it was given.
    #[test]
    fn fuzz_rule_stays_in_its_clip_and_owns_its_ground() {
        const LABELS: [&str; 7] = ["", "Reviews", "日本語のラベル", "a\u{301}\u{200d}", "x", "a long label that cannot fit", "👩\u{200d}💻 pair"];
        const GLYPHS: [&str; 5] = ["─", "═", "", "汉", "\u{301}"];
        let ground = EVERFOREST.bg1;
        // a linear congruential generator: a failing case reproduces from its number
        fn below(seed: &mut u64, n: u16) -> u16 {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((*seed >> 33) % n as u64) as u16
        }
        // a coordinate or a length: now and then one at the far end of u16
        fn at(seed: &mut u64, max: u16) -> u16 {
            if below(seed, 9) == 0 {
                u16::MAX - below(seed, 4)
            } else {
                below(seed, max)
            }
        }
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        for case in 0..2000 {
            let mut g = Grid::new(1 + below(&mut s, 30), 1 + below(&mut s, 3));
            let (x, y, w) = (at(&mut s, 34), at(&mut s, 4), at(&mut s, 40));
            let clip = if below(&mut s, 3) == 0 { Rect::new(at(&mut s, 20), at(&mut s, 3), at(&mut s, 30), at(&mut s, 4)) } else { g.area() };
            let mut t = th();
            t.rule_glyph = GLYPHS[below(&mut s, 5) as usize].into();
            let before = g.clone();
            rule(&mut g.pen(ground, clip), x, y, w, LABELS[below(&mut s, 7) as usize], &t);
            let own = Rect::new(x, y, w, 1).intersect(clip);
            for cy in 0..g.h {
                for cx in 0..g.w {
                    let (now, was) = (g.get(cx, cy).unwrap(), before.get(cx, cy).unwrap());
                    if own.contains(cx, cy) {
                        assert_eq!(
                            now.style.bg,
                            Some(ground),
                            "case {case}: ({cx},{cy}) is the rule's and not on its ground\n{}",
                            g.to_styled_text(&[])
                        );
                    } else {
                        assert_eq!(now, was, "case {case}: ({cx},{cy}) is outside the rule's cells\n{}", g.to_styled_text(&[]));
                    }
                }
            }
        }
    }

    /// Stripes are the default look of a table: every second row is on the stripe, the first row
    /// and the header stay on the table's ground, and a selected row has a ground of its own that
    /// differs from both, so the selection reads on either.
    #[test]
    fn rows_stripe_by_default_and_a_selected_row_reads_on_either_ground() {
        let (t, bg) = (th(), EVERFOREST.bg0);
        assert!(t.zebra, "striped unless a table says otherwise");
        let grounds: Vec<Rgb> = (0..4).map(|r| table_row_ground(&t, r, false, bg)).collect();
        assert_eq!(grounds, [bg, t.zebra_ground, bg, t.zebra_ground]);
        assert_ne!(t.zebra_ground, bg);
        for r in 0..2 {
            let sel = table_row_ground(&t, r, true, bg);
            assert!(sel != bg && sel != t.zebra_ground, "row {r}: the selection must differ from both grounds");
        }
        let plain = Theme { zebra: false, ..th() };
        assert_eq!(table_row_ground(&plain, 1, false, bg), bg, "a table may turn its stripes off");
        assert_eq!(table_row_ground(&plain, 1, true, bg), plain.select_ground);
    }

    /// A path cut to a column keeps what a reader opens it by: the file name and the line. The
    /// directories go first, from the left, behind a `…/`; then the `…/`; then the file name's
    /// end, never the line.
    #[test]
    fn a_path_keeps_its_file_name_and_line_and_gives_up_directories_from_the_left() {
        let t = th();
        let show = |max| text(&path_pieces(&t, "crates/margin/src/util.rs:41", max));
        assert_eq!(show(40), "crates/margin/src/util.rs:41");
        assert_eq!(show(28), "crates/margin/src/util.rs:41");
        assert_eq!(show(27), "…/margin/src/util.rs:41");
        assert_eq!(show(22), "…/src/util.rs:41");
        assert_eq!(show(15), "…/util.rs:41");
        assert_eq!(show(11), "util.rs:41");
        assert_eq!(show(9), "util.…:41");
        assert_eq!(show(4), "…:41");
        assert_eq!(show(0), "");
        // the directory is dim, the file name bright, the line in its own colour
        let ps = path_pieces(&t, "src/日本語.rs:7:12", 40);
        assert_eq!(
            ps,
            vec![
                ("src/".to_string(), Style::fg(t.path_dir)),
                ("日本語.rs".to_string(), Style::fg(t.path_file)),
                (":7:12".to_string(), Style::fg(t.path_line))
            ]
        );
        assert!(t.path_dir != t.path_file);
        // no directory, no line, a directory alone, a colon that is not a line
        assert_eq!(text(&path_pieces(&t, "Makefile", 40)), "Makefile");
        assert_eq!(path_pieces(&t, "Makefile", 40)[0].1, Style::fg(t.path_file));
        assert_eq!(path_pieces(&t, "tools/", 40), vec![("tools/".to_string(), Style::fg(t.path_dir))]);
        assert_eq!(path_pieces(&t, "a/b:c", 40).len(), 2);
        // any path at any width: never wider than asked, never a panic
        for p in ["", "/", "//", ":", ":3", "a:3", "/abs/日本語/ファイル.rs:120", "x/👩\u{200d}💻.rs:1", "a/b/c/d/e/f/g/h.rs"] {
            for max in 0..30 {
                let ps = path_pieces(&t, p, max);
                assert!(pieces_width(&ps) <= max, "{p:?} at {max}: {:?}", text(&ps));
                if pieces_width(&path_pieces(&t, p, usize::MAX)) <= max {
                    assert_eq!(text(&ps), p, "a path that fits is drawn whole");
                }
            }
        }
    }

    /// Numbers in a column line up on the point: each is padded after its last digit to the
    /// longest tail (the fraction and the unit) of the column, then right-aligned as before.
    #[test]
    fn numbers_pad_their_tails_so_the_points_line_up() {
        for (s, tail) in [
            ("0.97", 3),
            ("12", 0),
            ("3.5%", 3),
            ("40ms", 2),
            ("-1,204.50", 3),
            ("1.2 GB", 5),
            ("+7", 0),
            ("$3", 0),
            ("", 0),
            ("abc", 0),
            ("v1.2.3", 0),
            ("5.", 1),
            ("日本", 0),
        ] {
            assert_eq!(number_tail(s), tail, "{s:?}");
        }
        let col = ["0.97", "0.5", "12", "3.25", "n/a"];
        let w = col.iter().map(|s| number_tail(s)).max().unwrap();
        let padded: Vec<String> = col.iter().map(|s| number_padded(s, w)).collect();
        assert_eq!(padded, ["0.97", "0.5 ", "12   ", "3.25", "n/a"], "text that is no number is left as it is");
    }

    /// A change's size as two counts: added in green, removed in red, each right-aligned in
    /// its own cells so a column of them lines up twice; a zero is dim.
    #[test]
    fn diff_counts_are_two_right_aligned_numbers_in_their_colours() {
        let t = th();
        let ps = diff_pieces(&t, 128, 41, 5, 5);
        assert_eq!(text(&ps), " +128   -41");
        let color = |ps: &[Piece], what: &str| ps.iter().find(|(s, _)| s.contains(what)).map(|(_, st)| st.fg).unwrap();
        assert_eq!((color(&ps, "+128"), color(&ps, "-41")), (Some(t.diff_add), Some(t.diff_del)));
        let none = diff_pieces(&t, 0, 7, 2, 2);
        assert_eq!((text(&none), color(&none, "+0")), ("+0 -7".to_string(), Some(t.diff_zero)));
        // big counts shorten: a column of them stays narrow
        assert_eq!(text(&diff_pieces(&t, 12_345, 1_999_999, 4, 3)), "+12k -1M");
        assert_eq!((diff_count_width(128), diff_count_width(0), diff_count_width(12_345), diff_count_width(u64::MAX)), (4, 2, 4, 4));
        // any counts in any cells: exactly the width asked for when they fit, never a panic
        for (a, d) in [(0, 0), (9, 99), (1234, 5), (u64::MAX, u64::MAX)] {
            for (wa, wd) in [(0, 0), (1, 1), (3, 6), (8, 8)] {
                let ps = diff_pieces(&t, a, d, wa, wd);
                assert_eq!(pieces_width(&ps), wa.max(diff_count_width(a)) + 1 + wd.max(diff_count_width(d)), "{a} {d} in {wa}+{wd}");
            }
        }
    }

    /// The columns of a table of pull requests: a mark, an id, a title, an author, an age, runs.
    fn review_cols() -> Vec<Column> {
        vec![
            col("", 2),
            col("PR", 5),
            Column { title: "Title".into(), natural: 31, min: 20, flex: true, ..Default::default() },
            col("Author", 6),
            Column { title: "Age".into(), natural: 3, min: 3, align: Align::Right, label: true, ..Default::default() },
            Column { title: "CI".into(), natural: 5, min: 3, strip: true, ..Default::default() },
        ]
    }

    fn review_cells(title: &str) -> Vec<Vec<Piece>> {
        ["ok", "#1482", title, "ana", "2h", "▪▪✗▪▪"].iter().map(|s| vec![(s.to_string(), Style::default())]).collect()
    }

    fn card_text(lines: &[Vec<Piece>]) -> Vec<String> {
        lines.iter().map(|l| text(l).replace(SYMBOL_SPACE, " ").trim_end().to_string()).collect()
    }

    /// A table whose kept columns cannot have their minimums draws its rows as cards: the mark
    /// and the id lead the first line, the title takes the rest of it, the short cells share
    /// the second line in their columns' widths (a number with its title), and long text has
    /// lines of its own. Wide enough, the short cells sit at the right of the first line.
    #[test]
    fn a_row_too_wide_for_its_columns_is_a_card() {
        let (t, cols) = (th(), review_cols());
        assert!(table_fits(&cols, 60) && table_fits(&cols, 46) && !table_fits(&cols, 45), "2+5+20+6+3+5 and five blanks");
        let lay = card_layout(&cols, 34);
        use CardPart::*;
        assert_eq!(lay.parts, [Lead, Lead, Title, Meta, Meta, Meta]);
        assert!(!lay.inline && lay.title_room == 34 - 9);
        let card = table_card(&t, &cols, &lay, &review_cells("Cut the retry storm in checkout"), false);
        assert_eq!(card_text(&card), ["ok #1482 Cut the retry storm in c…", "   ana     Age  2h  ▪▪✗▪▪"]);
        // focused: the title wraps under itself
        let card = table_card(&t, &cols, &lay, &review_cells("Cut the retry storm in checkout"), true);
        assert_eq!(card_text(&card), ["ok #1482 Cut the retry storm in", "         checkout", "   ana     Age  2h  ▪▪✗▪▪"]);
        // room for the short cells beside the title's minimum: one line a row, no labels
        let lay = card_layout(&cols, 50);
        assert!(lay.inline);
        let card = table_card(&t, &cols, &lay, &review_cells("Bump png"), false);
        assert_eq!(card_text(&card), ["ok #1482 Bump png              ana      2h  ▪▪✗▪▪"]);
        // long text after the title is a line of its own; an empty cell leaves no line
        let hits = vec![
            Column { title: "Where".into(), natural: 28, min: 12, flex: true, ..Default::default() },
            Column { title: "Code".into(), natural: 40, min: 20, flex: true, ..Default::default() },
            Column { title: "Note".into(), natural: 60, min: 20, flex: true, ..Default::default() },
            Column { title: "Score".into(), natural: 4, min: 4, align: Align::Right, label: true, ..Default::default() },
        ];
        let lay = card_layout(&hits, 30);
        assert_eq!((lay.parts.clone(), lay.inline), (vec![Title, Body, Body, Meta], true));
        let cells: Vec<Vec<Piece>> = ["src/util.rs:41", "SystemTime::now().duration_since(UNIX_EPOCH)", "", "0.97"]
            .iter()
            .map(|s| vec![(s.to_string(), Style::default())])
            .collect();
        assert_eq!(card_text(&table_card(&t, &hits, &lay, &cells, false)), ["src/util.rs:41            0.97", "  SystemTime::now().duration_…"]);
        // short cells one cell too wide for a line at two blanks apart close up to one
        let lay = card_layout(&cols, 24);
        let card = table_card(&t, &cols, &lay, &review_cells("Bump png"), false);
        assert_eq!(card_text(&card), ["ok #1482 Bump png", "   ana    Age  2h ▪▪✗▪▪"]);
        // an empty cell is not named: its label's cells are blank, and the strip keeps its place
        let mut cells = review_cells("Cut the retry storm in checkout");
        cells[4].clear();
        let card = table_card(&t, &cols, &card_layout(&cols, 34), &cells, false);
        assert_eq!(card_text(&card), ["ok #1482 Cut the retry storm in c…", "   ana              ▪▪✗▪▪"]);
    }

    /// Every line of a card under its first starts on one column: where the first line's text
    /// starts, after the mark that leads it. The lines stood at two cells whatever led the
    /// card: one cell left of the text over them after a two-cell mark, so a card whose title
    /// wrapped (under itself, at three) had ragged left edges (a reviewer's note on the
    /// gallery's cards, 2026-12-17). A card with no mark keeps the indent of two.
    #[test]
    fn a_card_s_lines_under_its_first_start_where_its_text_starts() {
        let (t, cols) = (th(), review_cols());
        // 16 cells: the id would take half the line as a lead, so it joins the short cells
        let lay = card_layout(&cols, 16);
        assert_eq!((lay.indent, lay.body_room, lay.title_room), (3, 13, 13));
        let card = table_card(&t, &cols, &lay, &review_cells("Move the layout cache behind a trait"), true);
        let ground = Rgb(1, 2, 3);
        let mut g = Grid::new(16, card.len() as u16);
        let a = g.area();
        for (y, line) in card.iter().enumerate() {
            put_pieces(&mut g.pen(ground, a), 0, y as u16, line);
        }
        crate::grid::assert_lines(
            &g.to_styled_text(&[("ground", ground), ("header", t.header)]).replace(SYMBOL_SPACE, " "),
            &[
                "ok Move the",
                "   layout cache",
                "   behind a",
                "   trait",
                "   #1482  ana",
                "   Age  2h",
                "   ▪▪✗▪▪",
                "",
                "aaaaaaaaaaaaaaaa",
                "aaaaaaaaaaaaaaaa",
                "aaaaaaaaaaaaaaaa",
                "aaaaaaaaaaaaaaaa",
                "aaaaaaaaaaaaaaaa",
                "aaabbbbaaaaaaaaa",
                "aaaaaaaaaaaaaaaa",
                "",
                "a = - on ground",
                "b = header on ground",
            ],
        );
        // a mark of one cell: the lines hang at two, under the text after it
        let mut one = review_cols();
        one[0].natural = 1;
        assert_eq!(card_layout(&one, 34).indent, 2);
        // no mark leads (the title is first, or an id wider than a mark): the plain indent
        let hits = vec![Column { title: "Where".into(), natural: 28, min: 12, flex: true, ..Default::default() }, col("Score", 4)];
        assert_eq!(card_layout(&hits, 30).indent, CARD_INDENT);
        let ids = vec![col("PR", 5), Column { title: "Title".into(), natural: 31, min: 20, flex: true, ..Default::default() }, col("Author", 6)];
        assert_eq!(card_layout(&ids, 30).indent, CARD_INDENT);
    }

    /// Any columns, cells and width: every line of a card is exactly the card's width, and
    /// nothing panics.
    #[test]
    fn fuzz_every_line_of_a_card_is_exactly_its_width() {
        const TEXTS: [&str; 6] = ["", "7", "name", "日本語のタイトル", "a long title that cannot fit in any narrow card at all", "👩\u{200d}💻"];
        let t = th();
        let mut seed = 0x7f4a_7c15_9e37_79b9u64;
        let mut below = |n: u16| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) % n as u64) as u16
        };
        for case in 0..800 {
            let cols: Vec<Column> = (0..below(7))
                .map(|_| Column {
                    title: TEXTS[below(4) as usize].into(),
                    natural: if below(20) == 0 { u16::MAX } else { below(40) },
                    min: below(30),
                    flex: below(2) == 0,
                    strip: below(5) == 0,
                    label: below(2) == 0,
                    align: [Align::Left, Align::Right, Align::Center][below(3) as usize],
                    ..Default::default()
                })
                .collect();
            let w = if below(60) == 0 { u16::MAX } else { below(60) };
            let lay = card_layout(&cols, w);
            let cells: Vec<Vec<Piece>> = (0..below(8)).map(|_| vec![(TEXTS[below(6) as usize].to_string(), Style::default())]).collect();
            for full in [false, true] {
                let card = table_card(&t, &cols, &lay, &cells, full);
                assert!(!card.is_empty() && card.len() <= 40, "case {case}");
                for l in &card {
                    assert_eq!(pieces_width(l), w as usize, "case {case} (full: {full}): {:?}", text(l));
                }
            }
        }
    }

    /// Text wrapped in a column breaks at a blank, a word too long for the line after a `/`
    /// (a path keeps its file name whole), and only then inside a word; past `max_lines` the
    /// last line ends in `…`.
    #[test]
    fn pieces_wrap_at_blanks_then_after_a_slash_and_end_in_an_ellipsis() {
        let plain = |s: &str| vec![(s.to_string(), Style::default())];
        let lines = |ps: &[Piece], w, n| wrap_pieces(ps, w, n).iter().map(|l| text(l)).collect::<Vec<_>>();
        let note = plain("The run loop itself: the one place allowed.");
        assert_eq!(lines(&note, 20, 9), ["The run loop itself:", "the one place", "allowed."]);
        assert_eq!(lines(&note, 20, 2), ["The run loop itself:", "the one place…"]);
        assert_eq!(lines(&note, 20, 1), ["The run loop itself…"]);
        assert_eq!(lines(&note, 80, 3), ["The run loop itself: the one place allowed."]);
        assert_eq!(lines(&plain("crates/vellum/src/run.rs:310"), 18, 9), ["crates/vellum/src/", "run.rs:310"]);
        assert_eq!(lines(&plain("see crates/vellum/src/run.rs"), 12, 9), ["see", "crates/", "vellum/src/", "run.rs"]);
        assert_eq!(lines(&plain("abcdefghij"), 4, 9), ["abcd", "efgh", "ij"]);
        assert_eq!(lines(&plain("日本語のタイトル"), 5, 9), ["日本", "語の", "タイ", "トル"]);
        assert_eq!(lines(&plain(""), 5, 3), [""]);
        // styles carry over the break
        let two = vec![("bold words ".to_string(), Style::default().bold()), ("then plain ones".to_string(), Style::default())];
        let w = wrap_pieces(&two, 12, 9);
        assert_eq!(w[0], vec![("bold words".to_string(), Style::default().bold())]);
        assert_eq!(w[1], vec![("then plain".to_string(), Style::default())]);
        // any text in any width: no line wider than asked, no more lines than asked, and with
        // lines to spare nothing but blanks is lost
        const TEXTS: [&str; 6] = [
            "",
            "a b  c",
            "crates/margin/src/util.rs:41 and more",
            "日本語 のタイトル",
            "👩\u{200d}💻 pair x",
            "a-very-long-word-with-no-break-in-it",
        ];
        for (i, t) in TEXTS.iter().enumerate() {
            for w in 0..24 {
                for n in 0..5 {
                    let out = wrap_pieces(&plain(t), w, n);
                    assert!(!out.is_empty() && out.len() <= n.max(1), "text {i} at {w}x{n}");
                    assert!(out.iter().all(|l| pieces_width(l) <= w.max(1)), "text {i} at {w}x{n}: {:?}", lines(&plain(t), w, n));
                }
                if w >= 2 {
                    let all: String = wrap_pieces(&plain(t), w, usize::MAX).iter().map(|l| text(l)).collect();
                    assert_eq!(all.replace(' ', ""), t.replace(' ', ""), "text {i} at {w}");
                }
            }
        }
    }

    /// A path with fewer lines than it wraps to keeps its end, the file name and the line: the
    /// last line drops directories behind `…/`, and a name too long for the line loses its
    /// start. Found in the gallery, 2026-12-16: three lines of nine cells showed `crates/`,
    /// `margin/`, `src/…` and no file at all.
    #[test]
    fn a_path_out_of_lines_keeps_its_file_name_and_line() {
        let th = th();
        let path = |p: &str| path_pieces(&th, p, usize::MAX);
        let lines = |p: &str, w, n| wrap_pieces(&path(p), w, n).iter().map(|l| text(l)).collect::<Vec<_>>();
        let long = "crates/margin/src/components.rs:2147";
        assert_eq!(lines(long, 20, 3), ["crates/margin/src/", "components.rs:2147"], "lines to spare: whole");
        assert_eq!(lines(long, 20, 1), ["…/components.rs:2147"], "one line: the directories go");
        assert_eq!(lines(long, 24, 1), ["…/src/components.rs:2147"], "as many of the nearest as fit");
        assert_eq!(lines("a/b/c/d/e/f/util.rs:41", 12, 2), ["a/b/c/d/e/f/", "util.rs:41"]);
        assert_eq!(lines("a/b/c/d/e/f/util.rs:41", 8, 2), ["a/b/c/d/", "…l.rs:41"]);
        assert_eq!(lines("alpha/beta/gamma/util.rs:41", 12, 2), ["alpha/beta/", "…/util.rs:41"]);
        // the name alone is wider than a line: its end stays, with the line number
        assert_eq!(lines(long, 9, 3), ["crates/", "margin/", "….rs:2147"]);
        assert_eq!(lines(long, 1, 1), ["…"]);
        // the mark is dim like the directories it stands for, and the name keeps its colours
        let last = wrap_pieces(&path(long), 20, 1).pop().unwrap();
        assert_eq!(
            last,
            vec![
                ("…/".to_string(), Style::fg(th.path_dir)),
                ("components.rs".to_string(), Style::fg(th.path_file)),
                (":2147".to_string(), Style::fg(th.path_line))
            ]
        );
        // prose is as it was: it ends in the mark
        let plain = vec![("see the notes in crates/vellum/src".to_string(), Style::default())];
        assert_eq!(wrap_pieces(&plain, 12, 2).iter().map(|l| text(l)).collect::<Vec<_>>(), ["see the", "notes in…"]);
    }

    #[test]
    fn table_columns_take_natural_widths_and_text_takes_the_rest() {
        let cols = vec![col("id", 4), Column { title: "title".into(), natural: 30, min: 8, flex: true, ..Default::default() }, col("age", 3)];
        // room for everything: each column at its natural width, one cell between
        let s = table_layout(&cols, 60);
        assert_eq!(s, vec![Slot { col: 0, x: 0, w: 4 }, Slot { col: 1, x: 5, w: 30 }, Slot { col: 2, x: 36, w: 3 }]);
        // narrower: the fixed columns hold, the text column gives
        let s = table_layout(&cols, 25);
        assert_eq!(s, vec![Slot { col: 0, x: 0, w: 4 }, Slot { col: 1, x: 5, w: 16 }, Slot { col: 2, x: 22, w: 3 }]);
        assert_eq!(table_width(&s), 25);
        // a title wider than its cells sets the width
        assert_eq!(table_layout(&[col("author", 3)], 40)[0].w, 6);
        // a fixed column is never cut under its title: the text goes under its minimum first
        let scored = vec![Column { natural: 30, min: 20, flex: true, ..Default::default() }, col("Score", 4)];
        let s = table_layout(&scored, 22);
        assert_eq!((s[0].w, s[1].w), (16, 5));
        // two text columns: the short one keeps its natural width, the long one takes the rest
        let two =
            vec![Column { natural: 6, min: 4, flex: true, ..Default::default() }, Column { natural: 50, min: 4, flex: true, ..Default::default() }];
        let s = table_layout(&two, 31);
        assert_eq!((s[0].w, s[1].w), (6, 24));
    }

    /// A fixed column far wider than the room (a long id) gives way too, once the text is at
    /// its minimum: the widest column gives first, so no column is pushed off the right edge
    /// while another could still be read shorter. Found at 44 columns: a 35-cell id beside a
    /// text column put the text past the edge, where the focused row wrapped it out of sight.
    #[test]
    fn the_widest_column_gives_first_so_nothing_runs_off_the_edge() {
        let cols = vec![col("", 5), col("Module", 35), Column { title: "Note".into(), natural: 30, min: 20, flex: true, ..Default::default() }];
        let s = table_layout(&cols, 39);
        assert_eq!(s.iter().map(|s| s.w).collect::<Vec<_>>(), [5, 16, 16]);
        assert_eq!(table_width(&s), 39);
        // any columns in any room: left to right without overlap, and inside the room whenever
        // the floors (four cells or the title, a strip's minimum) fit in it
        let mut seed = 0x51ed_270b_9f3c_66a5u64;
        let mut below = |n: u16| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) % n as u64) as u16
        };
        for case in 0..3000 {
            let cols: Vec<Column> = (0..1 + below(6))
                .map(|_| {
                    let natural = 1 + below(40);
                    Column {
                        title: ["", "id", "Module", "A long title"][below(4) as usize].into(),
                        natural,
                        min: 1 + below(natural),
                        flex: below(2) == 0,
                        optional: below(3) == 0,
                        strip: below(5) == 0,
                        ..Default::default()
                    }
                })
                .collect();
            let avail = below(90);
            let s = table_layout(&cols, avail);
            for p in s.windows(2) {
                assert!(p[1].x > p[0].x + p[0].w && p[1].col > p[0].col, "case {case}: {s:?}");
            }
            let floor = |sl: &Slot| {
                let c = &cols[sl.col];
                let nat = c.natural.max(width(&c.title) as u16);
                if c.strip {
                    c.min.min(nat)
                } else {
                    FLEX_FLOOR.max(width(&c.title) as u16).min(nat)
                }
            };
            if s.iter().any(|sl| sl.w > floor(sl)) {
                assert!(table_width(&s) <= avail.max(1), "case {case}: {} cells in {avail}: {s:?} of {cols:?}", table_width(&s));
            }
        }
    }

    #[test]
    fn optional_columns_drop_from_the_right_before_text_is_squeezed() {
        let cols = vec![
            col("id", 4),
            Column { title: "who".into(), natural: 8, min: 8, optional: true, ..Default::default() },
            Column { title: "title".into(), natural: 30, min: 8, flex: true, ..Default::default() },
            Column { title: "ci".into(), natural: 19, min: 9, optional: true, ..Default::default() },
            col("age", 3),
        ];
        let shown = |w| table_layout(&cols, w).iter().map(|s| s.col).collect::<Vec<_>>();
        assert_eq!(shown(70), [0, 1, 2, 3, 4]);
        assert_eq!(shown(46), [0, 1, 2, 3, 4], "everything fits with the text at its minimum");
        assert_eq!(shown(45), [0, 1, 2, 4], "the rightmost optional column goes first");
        assert_eq!(shown(25), [0, 2, 4]);
        let s = table_layout(&cols, 25);
        assert_eq!(s[1].w, 16, "and the text takes what the dropped columns freed");
        // nothing optional left and still too wide: text at its minimum, the strip gives up cells
        let hard =
            vec![Column { natural: 30, min: 8, flex: true, ..Default::default() }, Column { natural: 19, min: 9, strip: true, ..Default::default() }];
        let s = table_layout(&hard, 20);
        assert_eq!((s[0].w, s[1].w), (8, 11));
        // tighter still: the strip at its minimum, then the text under its own, never under the floor
        let s = table_layout(&hard, 16);
        assert_eq!((s[0].w, s[1].w), (6, 9));
        let s = table_layout(&hard, 5);
        assert_eq!((s[0].w, s[1].w), (FLEX_FLOOR, 9), "what is left runs off the edge");
        // two strips side by side stand apart by more than the blank between two marks; a strip
        // beside anything else keeps the one cell
        let strip = |n| Column { natural: n, min: n, strip: true, ..Default::default() };
        let s = table_layout(&[col("id", 4), strip(9), strip(9), col("age", 3)], 60);
        assert_eq!(s.iter().map(|s| s.x).collect::<Vec<_>>(), [0, 5, 5 + 9 + STRIP_GAP, 5 + 9 + STRIP_GAP + 9 + 1]);
        assert_eq!(table_width(&s), 4 + 1 + 9 + STRIP_GAP + 9 + 1 + 3);
    }

    #[test]
    fn cells_truncate_and_align_and_the_header_sits_over_a_rule() {
        let t = th();
        let cols = vec![col("name", 6), Column { title: "n".into(), natural: 3, min: 3, align: Align::Right, ..Default::default() }];
        let slots = table_layout(&cols, 20);
        let mut g = Grid::new(14, 3);
        let a = g.area();
        let bg = EVERFOREST.bg0;
        assert_eq!(table_header(&mut g.pen(bg, a), 1, 0, &cols, &slots, &t), 2);
        table_cell(&mut g.pen(bg, a), 1, 2, slots[0], Align::Left, vec![("abcdefghij".into(), Style::default())]);
        table_cell(&mut g.pen(bg, a), 1, 2, slots[1], Align::Right, vec![("7".into(), Style::default())]);
        assert_lines(
            &g.to_styled_text(&[("header", t.header), ("line", t.rule_color), ("ground", bg)]),
            &[
                " name     n",
                " ──────────",
                " abcde…   7",
                "",
                ".aaaabbbbba...",
                ".cccccccccc...",
                ".bbbbbb.bbb...",
                "",
                "a = header on ground bold",
                "b = - on ground",
                "c = line on ground",
            ],
        );
        // no titles: the rule alone
        let bare = vec![col("", 4)];
        assert_eq!(table_header(&mut Grid::new(8, 2).pen(bg, a), 0, 0, &bare, &table_layout(&bare, 8), &t), 1);
        let cut = truncate_pieces(vec![("ab".into(), Style::default()), ("cdef".into(), Style::default().bold())], 4);
        assert_eq!((text(&cut), cut.last().unwrap().1.bold), ("abc…".to_string(), true));
    }

    /// A status pill in a cell: the word on its body between two round caps, aligned as its
    /// column is, the rest of the slot on the row's ground (the caps too: they are the body's
    /// colour drawn on the ground). Exactly fitting, it fills the slot. Too narrow, it gives way
    /// in steps that each read without colour: the word with no body, cut with `…` down to
    /// four cells, then one cell that is the caller's mark or the word's first letter. Until
    /// 2026-12-17 the only step was a `●` in the status's colour, so a narrow status column
    /// was a column of dots that said nothing to a reader who cannot tell the colours apart
    /// (a reviewer's note on a table at 44 columns). An empty pill is a blank cell.
    #[test]
    fn a_pill_cell_gives_way_to_its_word_then_to_one_cell() {
        let p = &EVERFOREST;
        let (ground, fill) = (p.bg1, p.purple);
        let cell = PillCell { text: "merged", mark: "", look: Pill { fill, ink: p.bg0 }, accent: fill, short: false };
        let draw = |w: u16, align: Align, cell: &PillCell| {
            let mut g = Grid::new(12, 1);
            let a = g.area();
            table_pill(&mut g, 1, 0, Slot { col: 0, x: 0, w }, align, cell, ground, a);
            g.to_styled_text(&[("ground", ground), ("fill", fill), ("ink", p.bg0)])
        };
        let (l, r) = (parts::CAP_L, parts::CAP_R);
        // wide: left in a slot of ten, two cells of ground after it
        assert_lines(
            &draw(10, Align::Left, &cell),
            &[&format!(" {l}merged{r}"), "", ".abbbbbbacc.", "", "a = fill on ground", "b = ink on fill bold", "c = - on ground"],
        );
        assert_lines(
            &draw(10, Align::Right, &cell),
            &[&format!("   {l}merged{r}"), "", ".aabccccccb.", "", "a = - on ground", "b = fill on ground", "c = ink on fill bold"],
        );
        assert_eq!(draw(10, Align::Center, &cell).lines().next().unwrap(), format!("  {l}merged{r}"));
        // natural: the slot is the pill
        assert_lines(
            &draw(8, Align::Left, &cell),
            &[&format!(" {l}merged{r}"), "", ".abbbbbba...", "", "a = fill on ground", "b = ink on fill bold"],
        );
        assert_eq!(pill_cell_width("merged"), 8);
        // too narrow by one cell: the word without its body, bold in the status's colour,
        // where the column aligns it
        assert_lines(&draw(7, Align::Left, &cell), &[" merged", "", ".aaaaaab....", "", "a = fill on ground bold", "b = - on ground"]);
        assert_eq!(draw(7, Align::Right, &cell).lines().next().unwrap(), "  merged");
        // narrower than the word: cut with `…`, down to four cells
        assert_lines(&draw(5, Align::Left, &cell), &[" merg…", "", ".aaaaa......", "", "a = fill on ground bold"]);
        assert_eq!(draw(4, Align::Center, &cell).lines().next().unwrap(), " mer…");
        // under four cells a cut word is one letter and the `…`: one cell says as much. It is
        // the word's first letter, or the caller's mark
        assert_lines(&draw(3, Align::Left, &cell), &[" m", "", ".abb........", "", "a = fill on ground bold", "b = - on ground"]);
        assert_eq!(draw(3, Align::Right, &cell).lines().next().unwrap(), "   m");
        assert_eq!(draw(1, Align::Left, &cell).lines().next().unwrap(), " m");
        assert_eq!(draw(3, Align::Left, &PillCell { mark: "✓", ..cell }).lines().next().unwrap(), " ✓");
        assert_eq!(draw(5, Align::Left, &PillCell { mark: "✓", ..cell }).lines().next().unwrap(), " merg…", "the word while it has four cells");
        assert_eq!(
            draw(3, Align::Left, &PillCell { mark: "too wide", ..cell }).lines().next().unwrap(),
            " m",
            "a mark that is not one cell is not used"
        );
        // a word that fits whole is the word, however narrow the slot
        assert_eq!(draw(3, Align::Left, &PillCell { text: "ok", ..cell }).lines().next().unwrap(), " ok");
        assert_eq!(draw(1, Align::Left, &PillCell { text: "ok", ..cell }).lines().next().unwrap(), " o");
        // a first letter two cells wide cannot be the one cell: the dot stands for it
        assert_eq!(draw(3, Align::Left, &PillCell { text: "日本語のタイトル", ..cell }).lines().next().unwrap(), " ●");
        assert_eq!(draw(5, Align::Left, &PillCell { text: "日本語のタイトル", ..cell }).lines().next().unwrap(), " 日本…");
        // short: the word without its body, with room to spare for the pill
        assert_lines(
            &draw(10, Align::Right, &PillCell { short: true, ..cell }),
            &["     merged", "", ".aaaabbbbbb.", "", "a = - on ground", "b = fill on ground bold"],
        );
        // nothing to say: a blank cell on the ground, and no width asked for
        assert_lines(&draw(6, Align::Left, &PillCell { text: "", ..cell }), &["", "", ".aaaaaa.....", "", "a = - on ground"]);
        assert_eq!(pill_cell_width(""), 0);
    }

    /// A bar cell: the bar, a line on the row's ground, from the slot's left, a blank, the number right-aligned
    /// in the column's label width, so every row's bar is one length. Wider, the bar takes the
    /// room. Too narrow for a bar of four cells, the bar goes whole and the number has the
    /// slot; narrower than the number, the number is cut.
    #[test]
    fn a_bar_cell_gives_up_its_bar_before_its_number() {
        let p = &EVERFOREST;
        let (ground, track) = (p.bg1, p.bg3);
        let bar = |frac: f32, label: &'static str| BarCell { frac, label, label_w: 4, fill: Ramp { from: p.green, to: p.green }, track, ink: p.fg };
        let draw = |w: u16, cell: &BarCell| {
            let mut g = Grid::new(18, 1);
            let a = g.area();
            table_bar(&mut g, 1, 0, Slot { col: 0, x: 0, w }, cell, ground, a);
            g.to_styled_text(&[("ground", ground), ("track", track), ("green", p.green), ("fg", p.fg)])
        };
        // natural: ten cells of bar, half full; "50%" ends on the slot's edge, in four cells
        assert_eq!(bar_cell_width(4), 15);
        assert_lines(
            &draw(15, &bar(0.5, "50%")),
            &[" ━━━━━━━━━━  50%", "", ".aaaaabbbbbccddd..", "", "a = green on ground", "b = track on ground", "c = - on ground", "d = fg on ground"],
        );
        assert_eq!(draw(15, &bar(1.0, "100%")).lines().next().unwrap(), " ━━━━━━━━━━ 100%");
        assert_lines(
            &draw(15, &bar(0.0, "0%")),
            &[" ━━━━━━━━━━   0%", "", ".aaaaaaaaaabbbcc..", "", "a = track on ground", "b = - on ground", "c = fg on ground"],
        );
        // a half cell: 45% of ten cells is four and a half
        assert_eq!(draw(15, &bar(0.45, "45%")).lines().next().unwrap(), " ━━━━╸━━━━━  45%");
        // a sliver is half a cell, never nothing; nearly all is never the whole
        assert_eq!(draw(15, &bar(0.01, "1%")).lines().next().unwrap(), " ╸━━━━━━━━━   1%");
        assert_lines(
            &draw(15, &bar(0.99, "99%")),
            &[" ━━━━━━━━━╸  99%", "", ".aaaaaaaaaabbccc..", "", "a = green on ground", "b = - on ground", "c = fg on ground"],
        );
        // wide: the bar takes what the label leaves
        assert_eq!(draw(17, &bar(0.5, "50%")).lines().next().unwrap(), " ━━━━━━━━━━━━  50%");
        // too narrow: four cells of bar is the least (9 = 4 + 1 + 4); at 8 the number alone
        assert_eq!(draw(9, &bar(0.5, "50%")).lines().next().unwrap(), " ━━━━  50%");
        assert_lines(&draw(8, &bar(0.5, "50%")), &["      50%", "", ".aaaaabbb.........", "", "a = - on ground", "b = fg on ground"]);
        assert_eq!(draw(2, &bar(0.5, "50%")).lines().next().unwrap(), " 5…");
        // no label: the bar alone, the whole slot
        let alone = BarCell { label: "", label_w: 0, ..bar(1.0, "") };
        assert_eq!(draw(6, &alone).lines().next().unwrap(), " ━━━━━━");
        assert_eq!(bar_cell_width(0), CELL_BAR);
    }

    /// A footer is a thin rule and under it the totals in bold, each in its column's slot and
    /// alignment: a sum ends where its column's numbers end. Wide, natural and too narrow: it
    /// is as wide as the table, a cell too long for its slot is cut with `…`, a column the
    /// layout dropped takes its total with it, and a column with no total is blank.
    #[test]
    fn a_footer_is_a_rule_over_bold_totals_in_their_columns() {
        let t = th();
        let bg = EVERFOREST.bg0;
        let cols = vec![
            col("name", 9),
            Column { title: "who".into(), natural: 4, min: 4, optional: true, ..Default::default() },
            Column { title: "n".into(), natural: 5, min: 5, align: Align::Right, ..Default::default() },
        ];
        let fg = Style::fg(EVERFOREST.fg);
        let cells = vec![vec![("Total of 3".to_string(), fg)], vec![], vec![("1,204".to_string(), fg)]];
        let footer = |w: u16, grid_w: u16| {
            let mut g = Grid::new(grid_w, 2);
            let a = g.area();
            let slots = table_layout(&cols, w);
            assert_eq!(table_footer(&mut g, 0, 0, &cols, &slots, &cells, &t, bg, a), 2);
            g.to_styled_text(&[("fg", EVERFOREST.fg), ("line", t.rule_color), ("ground", bg)])
        };
        // wide: the table takes its natural 20 cells of the 30; the long label is cut to its slot
        assert_lines(
            &footer(30, 24),
            &[
                "────────────────────",
                "Total of…      1,204",
                "",
                "aaaaaaaaaaaaaaaaaaaa....",
                "bbbbbbbbbccccccbbbbb....",
                "",
                "a = line on ground",
                "b = fg on ground bold",
                "c = - on ground",
            ],
        );
        // natural
        assert_eq!(footer(20, 20).lines().take(2).collect::<Vec<_>>(), ["────────────────────", "Total of…      1,204"]);
        // too narrow: the optional column is gone, the sum still ends on the table's edge
        assert_eq!(footer(15, 20).lines().take(2).collect::<Vec<_>>(), ["───────────────", "Total of… 1,204"]);
        // no cells at all: the rule and a blank row on the ground, still two rows
        let mut g = Grid::new(8, 2);
        let a = g.area();
        assert_eq!(table_footer(&mut g, 0, 0, &cols, &table_layout(&cols, 8), &[], &t, bg, a), 2);
        assert!((0..8).all(|x| g.get(x, 1).unwrap().style.bg == Some(bg)));
    }

    /// The column a table is sorted by ends its title in an arrow, a blank after the title: up
    /// for smallest first, down for largest first, in the theme's emphasis. The layout keeps the
    /// two cells, so a title as wide as its column is not cut by its own arrow; in a slot too
    /// narrow for both, the title is cut and the arrow stays, and under three cells the arrow
    /// stands alone.
    #[test]
    fn the_sorted_column_s_title_ends_in_an_arrow() {
        let t = th();
        let bg = EVERFOREST.bg0;
        let cols = |sort: Option<Sort>, by_n: Option<Sort>| {
            vec![
                Column { sort, ..col("name", 6) },
                Column { title: "score".into(), natural: 3, min: 3, align: Align::Right, sort: by_n, ..Default::default() },
            ]
        };
        let header = |cols: &[Column], w: u16| {
            let mut g = Grid::new(w, 2);
            let a = g.area();
            let slots = table_layout(cols, w);
            assert_eq!(table_header(&mut g.pen(bg, a), 0, 0, cols, &slots, &t), 2);
            (g.to_styled_text(&[("header", t.header), ("arrow", t.emphasis), ("line", t.rule_color), ("ground", bg)]), table_width(&slots))
        };
        // wide: the arrow a blank after its title; the right-aligned column's title and arrow
        // end on the column's edge. The sorted column is two cells wider than its title
        let (wide, w) = header(&cols(Some(Sort::Asc), None), 30);
        assert_lines(
            &wide,
            &[
                "name ▲ score",
                "────────────",
                "",
                "aaaaabcaaaaa..................",
                "dddddddddddd..................",
                "",
                "a = header on ground bold",
                "b = arrow on ground bold",
                "c = - on ground",
                "d = line on ground",
            ],
        );
        assert_eq!(w, 12);
        let (desc, w) = header(&cols(None, Some(Sort::Desc)), 30);
        assert_eq!(desc.lines().next(), Some("name   score ▼"));
        assert_eq!(w, 6 + 1 + 7, "the score column grew from its title's five cells to seven");
        // natural: exactly the cells the table needs
        let (nat, _) = header(&cols(None, Some(Sort::Desc)), 14);
        assert_eq!(nat.lines().next(), Some("name   score ▼"));
        // too narrow: the widest column gives first, and a title is cut before its arrow goes
        let narrow = vec![Column { sort: Some(Sort::Asc), flex: true, min: 1, ..col("a long title", 12) }];
        let mut g = Grid::new(6, 2);
        let a = g.area();
        table_header(&mut g.pen(bg, a), 0, 0, &narrow, &[Slot { col: 0, x: 0, w: 6 }], &t);
        assert_eq!(g.to_text().lines().next(), Some("a l… ▲"));
        let mut g = Grid::new(2, 2);
        let a = g.area();
        table_header(&mut g.pen(bg, a), 0, 0, &narrow, &[Slot { col: 0, x: 0, w: 2 }], &t);
        assert_eq!(g.to_text().lines().next(), Some("▲"));
        // a sorted column with no title: the arrow alone, and the header has its title row
        let bare = vec![Column { sort: Some(Sort::Desc), ..col("", 4) }];
        let mut g = Grid::new(6, 2);
        let a = g.area();
        assert_eq!(table_header(&mut g.pen(bg, a), 0, 0, &bare, &table_layout(&bare, 6), &t), 2);
        assert_eq!(g.to_text().lines().next(), Some("▼"));
    }

    /// What cells sort as: numbers as numbers (not as text: 9 before 10), quantities in their
    /// base unit (35m before 2h before 1d), text without case and with its digit runs as numbers
    /// (pr-9 before pr-12). Numbers come before text. A blank cell is last in both directions,
    /// and equal cells keep the order the rows had.
    #[test]
    fn rows_sort_by_number_then_text_and_blanks_stay_last() {
        let order = |cells: &[&str], dir: Sort| -> Vec<String> {
            let keys: Vec<SortKey> = cells.iter().map(|c| sort_key(c)).collect();
            sort_rows(&keys, dir).into_iter().map(|i| cells[i].to_string()).collect()
        };
        assert_eq!(order(&["10", "9", "", "-3.5", "1,204", "$40", "#7"], Sort::Asc), ["-3.5", "#7", "9", "10", "$40", "1,204", ""]);
        assert_eq!(order(&["10", "9", "", "-3.5", "1,204"], Sort::Desc), ["1,204", "10", "9", "-3.5", ""]);
        assert_eq!(order(&["2h", "35m", "1d", "41d", "90s", "  "], Sort::Asc), ["90s", "35m", "2h", "1d", "41d", "  "]);
        assert_eq!(order(&["1.2M", "900K", "3G", "12"], Sort::Desc), ["3G", "1.2M", "900K", "12"]);
        assert_eq!(order(&["banana", "Apple", "cherry", "apple"], Sort::Asc), ["Apple", "apple", "banana", "cherry"]);
        assert_eq!(
            order(&["banana", "Apple", "", "cherry", "apple"], Sort::Desc),
            ["cherry", "banana", "Apple", "apple", ""],
            "equal cells keep their order in both directions"
        );
        assert_eq!(order(&["pr-12", "pr-9", "PR-100", "pr-9b"], Sort::Asc), ["pr-9", "pr-9b", "pr-12", "PR-100"]);
        assert_eq!(order(&["n/a", "7", "v1.2.3", "0.5"], Sort::Asc), ["0.5", "7", "n/a", "v1.2.3"], "numbers before text");
        assert_eq!(sort_key(" 97% "), SortKey::Num(97.0));
        assert_eq!(sort_key("12 req"), SortKey::Num(12.0));
        assert_eq!(sort_key("1.2.3"), SortKey::Text("1.2.3".into()));
        assert_eq!(sort_key("日本語"), SortKey::Text("日本語".into()));
        assert!(sort_rows(&[], Sort::Asc).is_empty());
    }

    /// Any cells sort without a panic into a permutation of the rows, the same one every time,
    /// with every blank cell after every other.
    #[test]
    fn fuzz_sort_rows_is_a_permutation_with_blanks_last() {
        const CELLS: [&str; 14] = [
            "",
            " ",
            "7",
            "-0",
            "1e9",
            "0009",
            "999999999999999999999999999999999999",
            "0.5.5",
            "日本語",
            "a\u{301}",
            "👩\u{200d}💻",
            "12%",
            "3 GB",
            "NaN",
        ];
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut below = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) % n as u64) as usize
        };
        for case in 0..500 {
            let cells: Vec<&str> = (0..below(12)).map(|_| CELLS[below(CELLS.len())]).collect();
            let keys: Vec<SortKey> = cells.iter().map(|c| sort_key(c)).collect();
            for dir in [Sort::Asc, Sort::Desc] {
                let order = sort_rows(&keys, dir);
                let mut seen = order.clone();
                seen.sort_unstable();
                assert_eq!(seen, (0..cells.len()).collect::<Vec<_>>(), "case {case}: {cells:?}");
                assert_eq!(order, sort_rows(&keys, dir), "case {case}");
                let first_blank = order.iter().position(|&i| keys[i] == SortKey::Empty).unwrap_or(order.len());
                assert!(order[first_blank..].iter().all(|&i| keys[i] == SortKey::Empty), "case {case}: {cells:?} {order:?}");
            }
        }
    }

    /// Every default badge glyph has a face in the fonts the render harness pins (VictorMono
    /// Nerd Font, Noto Color Emoji, Noto Sans CJK): one with none draws as `�` in a shot and as
    /// whatever fallback a desktop finds. sulin's decision (2026-12-15): `⬢` (U+2B22), which had
    /// none, gave way to a glyph those fonts draw, and no font joined the set. The sheet's
    /// `badges` row is the same claim as Ghostty draws it (the golden holds it).
    ///
    /// The font set is the dev shell's (`MARGIN_SHOT_FONTCONFIG`). Where it is not named (the
    /// nix build's sandbox) there is nothing to ask, and the test says so and passes.
    #[test]
    fn default_badge_glyphs_have_a_face_in_the_pinned_fonts() {
        let Ok(fonts) = std::env::var("MARGIN_SHOT_FONTCONFIG") else {
            eprintln!("skipped: MARGIN_SHOT_FONTCONFIG is not set (run inside the dev shell)");
            return;
        };
        let faceless: Vec<&str> = WHO_GLYPHS
            .into_iter()
            .filter(|g| {
                let query = format!(":charset={:x}", g.chars().next().unwrap() as u32);
                let found = std::process::Command::new("fc-list")
                    .env("FONTCONFIG_FILE", &fonts)
                    .args([query.as_str(), "family"])
                    .output()
                    .expect("fc-list, from the dev shell");
                found.stdout.is_empty()
            })
            .collect();
        assert!(faceless.is_empty(), "no pinned font has {faceless:?}");
    }

    /// A badge glyph is one cell and one character, so a badge is the same width for every
    /// name and `who_pieces` never needs to measure.
    #[test]
    fn default_badge_glyphs_are_one_cell_each_and_all_different() {
        for g in WHO_GLYPHS {
            assert_eq!((width(g), g.chars().count()), (1, 1), "{g}");
        }
        let distinct: std::collections::HashSet<&str> = WHO_GLYPHS.into_iter().collect();
        assert_eq!(distinct.len(), WHO_GLYPHS.len());
    }
}
