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

    /// A name's badge: glyph and color from two different halves of the name's hash, so the
    /// twelve glyphs and twelve colors give 144 pairs. The same name gives the same badge
    /// everywhere, whatever its case. An override replaces either half.
    pub fn badge(&self, name: &str) -> Mark {
        let key = name.trim().to_lowercase();
        let h = name_hash(&key);
        let pick = |n: usize, bits: u64| if n == 0 { 0 } else { (bits % n as u64) as usize };
        let mut glyph = self.who_glyphs.get(pick(self.who_glyphs.len(), h >> 32)).cloned().unwrap_or_else(|| "●".into());
        let mut color = self.who_colors.get(pick(self.who_colors.len(), h & 0xffff_ffff)).copied().unwrap_or_default();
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

/// Put a [`SYMBOL_SPACE`] in the cell at `x`, on `ground`: the cell after a strip's last mark,
/// so the newest run is drawn the size of the rest.
pub fn symbol_guard(g: &mut Grid, x: u16, y: u16, ground: Rgb, clip: Rect) {
    let mut b = [0u8; 4];
    g.put_clipped(x, y, SYMBOL_SPACE.encode_utf8(&mut b), Style::default().on(ground), clip);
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

/// Draw pieces from `x` on `ground`; returns the x after the last cell.
pub fn put_pieces(g: &mut Grid, x: u16, y: u16, ps: &[Piece], ground: Rgb, clip: Rect) -> u16 {
    let mut x = x;
    for (s, st) in ps {
        x = g.put_clipped(x, y, s, st.on(ground), clip);
    }
    x
}

/// A horizontal rule `w` cells wide, with an optional label inset two cells from the left:
/// `── Reviews ─────────`. It owns all `w` cells: each is on `ground`, the blank each side of the
/// label included, and nothing is drawn outside them (a wide `rule_glyph` cut by the end
/// becomes a blank).
// the grid, the ground and the clip are one `Pen` once the widgets take one, as `parts` do
#[allow(clippy::too_many_arguments)]
pub fn rule(g: &mut Grid, x: u16, y: u16, w: u16, label: &str, th: &Theme, ground: Rgb, clip: Rect) {
    let clip = clip.intersect(Rect::new(x, y, w, 1));
    g.fill(clip, Style::default().on(ground));
    let line = Style::fg(th.rule_color).on(ground);
    let put_line = |g: &mut Grid, from: u16, to: u16| {
        let (mut cx, to) = (from, to.min(clip.right()));
        while cx < to {
            cx = g.put_clipped(cx, y, &th.rule_glyph, line, clip).max(cx.saturating_add(1));
        }
    };
    let end = x.saturating_add(w);
    if label.is_empty() || w < 8 {
        put_line(g, x, end);
        return;
    }
    put_line(g, x, x.saturating_add(2));
    let room = (w - 5) as usize;
    let e = g.put_clipped(x.saturating_add(3), y, &crate::text::truncate(label, room), Style::fg(th.rule_label).on(ground).bold(), clip);
    put_line(g, e.saturating_add(1), end);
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
    let nat = |c: &Column| c.natural.max(width(&c.title) as u16).max(1);
    // a fixed column keeps its title whole: a cut title (`Sco…`) names nothing. A strip's
    // title may be longer than the few runs it can be squeezed to, so a strip is exempt
    let min = |c: &Column| if c.flex || c.strip { c.min } else { c.min.max(width(&c.title) as u16) }.clamp(1, nat(c));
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
        let floor = |k: usize| FLEX_FLOOR.max(width(&cols[vis[k]].title) as u16).min(ws[k]);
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
/// cell owns its slot: every cell of it is on `ground`, the padding beside the text included,
/// so a caller need not paint under a table (and a mark drawn in the slot goes on after it).
// the grid, the ground and the clip are one `Pen` once the widgets take one, as `parts` do
#[allow(clippy::too_many_arguments)]
pub fn table_cell(g: &mut Grid, x0: u16, y: u16, slot: Slot, align: Align, ps: Vec<Piece>, ground: Rgb, clip: Rect) {
    let left = x0.saturating_add(slot.x);
    g.fill(Rect::new(left, y, slot.w, 1).intersect(clip), Style::default().on(ground));
    let ps = truncate_pieces(ps, slot.w as usize);
    let pad = slot.w.saturating_sub(pieces_width(&ps).min(u16::MAX as usize) as u16);
    let x = left.saturating_add(match align {
        Align::Left => 0,
        Align::Right => pad,
        Align::Center => pad / 2,
    });
    put_pieces(g, x, y, &ps, ground, clip);
}

/// A table's header: the titles in bold on row `y` (when any column has one), and a thin rule
/// under them. Returns the rows used: 2 with titles, 1 without. It owns those rows for the
/// table's width: each cell is on `ground`, the blank between two columns included.
// the grid, the ground and the clip are one `Pen` once the widgets take one, as `parts` do
#[allow(clippy::too_many_arguments)]
pub fn table_header(g: &mut Grid, x0: u16, y: u16, cols: &[Column], slots: &[Slot], th: &Theme, ground: Rgb, clip: Rect) -> u16 {
    let titled = slots.iter().any(|s| !cols[s.col].title.is_empty());
    let mut y = y;
    let w = table_width(slots);
    if titled {
        g.fill(Rect::new(x0, y, w, 1).intersect(clip), Style::default().on(ground));
        for s in slots {
            let Some(c) = cols.get(s.col) else { continue };
            table_cell(g, x0, y, *s, c.align, vec![(c.title.clone(), Style::fg(th.header).bold())], ground, clip);
        }
        y = y.saturating_add(1);
    }
    // `rule` owns its cells and cuts a wide glyph at the table's edge
    rule(g, x0, y, w, "", th, ground, clip);
    1 + titled as u16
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
        // the guard after a strip is the same character
        let mut g = Grid::new(4, 1);
        let a = g.area();
        symbol_guard(&mut g, 2, 0, EVERFOREST.bg0, a);
        let mut b = [0u8; 4];
        assert_eq!(g.get(2, 0).unwrap().sym.as_str(&mut b), "\u{a0}");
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

    #[test]
    fn rule_runs_the_width_with_its_label_inset() {
        let t = th();
        let mut g = Grid::new(24, 2);
        let a = g.area();
        rule(&mut g, 1, 0, 20, "Reviews", &t, EVERFOREST.bg0, a);
        rule(&mut g, 1, 1, 20, "", &t, EVERFOREST.bg0, a);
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
        // every cell of `own` on the ground, every other cell as it was
        let check = |what: &str, case: usize, g: &Grid, before: &Grid, own: &[Rect]| {
            for cy in 0..g.h {
                for cx in 0..g.w {
                    let (now, was) = (g.get(cx, cy).unwrap(), before.get(cx, cy).unwrap());
                    if own.iter().any(|r| r.contains(cx, cy)) {
                        assert_eq!(
                            now.style.bg,
                            Some(ground),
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
            if below(&mut s, 2) == 0 {
                let slot = Slot { col: 0, x: at(&mut s, 20), w: at(&mut s, 16) };
                let ps = vec![(TEXTS[below(&mut s, 6) as usize].to_string(), Style::default())];
                table_cell(&mut g, x0, y, slot, ALIGNS[below(&mut s, 3) as usize], ps, ground, clip);
                check("cell", case, &g, &before, &[Rect::new(x0.saturating_add(slot.x), y, slot.w, 1).intersect(clip)]);
            } else {
                let cols: Vec<Column> = (0..1 + below(&mut s, 4))
                    .map(|_| Column {
                        title: TEXTS[below(&mut s, 6) as usize].into(),
                        natural: 1 + below(&mut s, 12),
                        min: 1,
                        align: ALIGNS[below(&mut s, 3) as usize],
                        ..Default::default()
                    })
                    .collect();
                let slots = table_layout(&cols, below(&mut s, 40));
                let rows = table_header(&mut g, x0, y, &cols, &slots, &th(), ground, clip);
                assert_eq!(rows, 1 + cols.iter().any(|c| !c.title.is_empty()) as u16, "case {case}");
                let own: Vec<Rect> = (0..rows).map(|r| Rect::new(x0, y.saturating_add(r), table_width(&slots), 1).intersect(clip)).collect();
                check("header", case, &g, &before, &own);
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
            rule(&mut g, x, y, w, LABELS[below(&mut s, 7) as usize], &t, ground, clip);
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
        assert_eq!(table_header(&mut g, 1, 0, &cols, &slots, &t, bg, a), 2);
        table_cell(&mut g, 1, 2, slots[0], Align::Left, vec![("abcdefghij".into(), Style::default())], bg, a);
        table_cell(&mut g, 1, 2, slots[1], Align::Right, vec![("7".into(), Style::default())], bg, a);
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
        assert_eq!(table_header(&mut Grid::new(8, 2), 0, 0, &bare, &table_layout(&bare, 8), &t, bg, a), 1);
        let cut = truncate_pieces(vec![("ab".into(), Style::default()), ("cdef".into(), Style::default().bold())], 4);
        assert_eq!((text(&cut), cut.last().unwrap().1.bold), ("abc…".to_string(), true));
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
