//! The diff block. difftastic computes a structural diff (`DFT_UNSTABLE=yes difft --display json`)
//! and margin draws it: tinted lines, changed tokens in a stronger tint, the language's colors
//! (highlight.rs), unified when narrow, side by side when wide. The JSON carries no line text, so
//! `margin diff` reads both files and stores aligned rows in the document: the renderer stays pure
//! and re-flows the same rows to any pane width. difftastic is a program margin runs, never a
//! library: `difft_bin` finds it.

use crate::components::{code_rows, icon, in_full, Ctx, Drawn, TX};
use crate::doc::Block;
use crate::highlight::{self, Role};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::Command;
use vellum::color::{Palette, Rgb};
use vellum::grid::Grid;
use vellum::layout::Rect;
use vellum::parts;
use vellum::pen::Pen;
use vellum::style::Style;
use vellum::text::{truncate, width};

/// Where difftastic is, first hit wins: `$MARGIN_DIFFT`; `difft` on PATH; the config key `difft`;
/// the path compiled in by the nix build (`MARGIN_DIFFT_BUILTIN`, set in flake.nix: it survives
/// `margin pin`, which copies the binary out from behind the wrapper that sets PATH); the usual
/// nix profile dirs. A cargo build has no compiled-in path. A dev build run outside `nix develop`
/// found no difft and failed with a bare "No such file or directory" (2026-11-06), so the error
/// names the ways to fix it, in one line.
pub fn difft_bin() -> Result<std::path::PathBuf, String> {
    use std::path::PathBuf;
    if let Some(p) = std::env::var_os("MARGIN_DIFFT").filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let on_path = std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join("difft")).find(|f| f.is_file()));
    let cfg = crate::config::Config::load().difft;
    let builtin = option_env!("MARGIN_DIFFT_BUILTIN").unwrap_or("");
    let home = std::env::var("HOME").unwrap_or_default();
    let user = std::env::var("USER").unwrap_or_default();
    let fallbacks =
        [format!("{home}/.nix-profile/bin/difft"), format!("/etc/profiles/per-user/{user}/bin/difft"), "/run/current-system/sw/bin/difft".into()];
    on_path
        .or_else(|| (!cfg.is_empty()).then(|| PathBuf::from(&cfg)).filter(|p| p.is_file()))
        .or_else(|| (!builtin.is_empty()).then(|| PathBuf::from(builtin)).filter(|p| p.is_file()))
        .or_else(|| fallbacks.iter().map(PathBuf::from).find(|p| p.is_file()))
        .ok_or_else(|| "difft (difftastic) not found: put it on PATH, or set $MARGIN_DIFFT or the config key \"difft\" to its path (the nix build of margin has it built in)".to_string())
}

/// Build a `diff` block from two files: run difftastic on them and keep `context` unchanged
/// lines around each change.
pub fn compute(id: &str, old: &str, new: &str, path: Option<&str>, context: usize) -> Result<Block, String> {
    let bin = difft_bin()?;
    let out = Command::new(&bin)
        .env("DFT_UNSTABLE", "yes")
        .args(["--display", "json", old, new])
        .output()
        .map_err(|e| format!("{}: {e}", bin.display()))?;
    // difft says what is wrong on stderr (a missing file) and prints no JSON
    let v: Value =
        serde_json::from_slice(&out.stdout).map_err(|e| match String::from_utf8_lossy(&out.stderr).lines().find(|l| !l.trim().is_empty()) {
            Some(why) => format!("difft: {}", why.trim()),
            None => format!("difft printed no JSON ({e})"),
        })?;
    let lt: Vec<String> = std::fs::read_to_string(old).unwrap_or_default().lines().map(String::from).collect();
    let rt: Vec<String> = std::fs::read_to_string(new).map_err(|e| format!("{new}: {e}"))?.lines().map(String::from).collect();
    Ok(build(id, &v, &lt, &rt, path.unwrap_or(new), context))
}

/// A `diff` block for two texts with no program run: a plain unified diff in the block's `text`
/// form, `context` unchanged lines around each change. What the demo shows where difftastic is
/// not installed; it has no structure and no changed-token tint, only the lines.
pub fn plain(id: &str, old: &str, new: &str, path: &str, context: usize) -> Block {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    // the longest common subsequence of lines, by the table of suffix lengths
    let mut lcs = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if a[i] == b[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }
    // each line with its sign and the old and new line numbers it stands at
    let mut ops: Vec<(char, &str, usize, usize)> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            ops.push((' ', a[i], i, j));
            (i, j) = (i + 1, j + 1);
        } else if j == b.len() || (i < a.len() && lcs[i + 1][j] >= lcs[i][j + 1]) {
            ops.push(('-', a[i], i, j));
            i += 1;
        } else {
            ops.push(('+', b[j], i, j));
            j += 1;
        }
    }
    let changed: Vec<usize> = ops.iter().enumerate().filter(|(_, o)| o.0 != ' ').map(|(k, _)| k).collect();
    let mut out: Vec<String> = Vec::new();
    let mut k = 0;
    while k < changed.len() {
        // a hunk: this change and every later one whose context reaches it
        let from = changed[k].saturating_sub(context);
        let mut to = (changed[k] + context).min(ops.len() - 1);
        while k + 1 < changed.len() && changed[k + 1] <= to + context + 1 {
            k += 1;
            to = (changed[k] + context).min(ops.len() - 1);
        }
        k += 1;
        let hunk = &ops[from..=to];
        let (olds, news) = (hunk.iter().filter(|o| o.0 != '+').count(), hunk.iter().filter(|o| o.0 != '-').count());
        out.push(format!("@@ -{},{olds} +{},{news} @@", hunk[0].2 + 1, hunk[0].3 + 1));
        out.extend(hunk.iter().map(|o| format!("{}{}", o.0, o.1)));
    }
    let count = |c: char| ops.iter().filter(|o| o.0 == c).count();
    serde_json::from_value(json!({"type": "diff", "id": id, "path": path, "adds": count('+'), "dels": count('-'), "text": out.join("\n")}))
        .expect("a diff block")
}

/// Whether a diff asks for a verdict: every one does, unless `asks` is false.
pub fn asks(b: &Block) -> bool {
    b.f.get("asks").and_then(|v| v.as_bool()).unwrap_or(true)
}

/// The block for difftastic's JSON `v` and the two files' lines.
pub fn build(id: &str, v: &Value, lt: &[String], rt: &[String], path: &str, context: usize) -> Block {
    // changed spans per line, per side: byte ranges with difftastic's highlight class
    let mut lc: HashMap<u64, Vec<Value>> = HashMap::new();
    let mut rc: HashMap<u64, Vec<Value>> = HashMap::new();
    let mut lchanged = std::collections::HashSet::new();
    let mut rchanged = std::collections::HashSet::new();
    for chunk in v["chunks"].as_array().into_iter().flatten() {
        for e in chunk.as_array().into_iter().flatten() {
            for (side, map, set) in [("lhs", &mut lc, &mut lchanged), ("rhs", &mut rc, &mut rchanged)] {
                if let Some(n) = e[side]["line_number"].as_u64() {
                    set.insert(n);
                    let spans = map.entry(n).or_default();
                    for c in e[side]["changes"].as_array().into_iter().flatten() {
                        spans.push(json!([c["start"], c["end"], c["highlight"]]));
                    }
                }
            }
        }
    }
    // a file that is new or gone has no aligned lines: every line of it is the change
    let aligned: Vec<(Option<u64>, Option<u64>)> = match (v["aligned_lines"].as_array(), v["status"].as_str()) {
        (Some(a), _) => a.iter().map(|p| (p[0].as_u64(), p[1].as_u64())).collect(),
        (None, Some("created")) => (0..rt.len() as u64).map(|n| (None, Some(n))).collect(),
        (None, Some("deleted")) => (0..lt.len() as u64).map(|n| (Some(n), None)).collect(),
        _ => Vec::new(),
    };
    let is_change = |&(l, r): &(Option<u64>, Option<u64>)| {
        l.map(|l| lchanged.contains(&l)).unwrap_or(false) || r.map(|r| rchanged.contains(&r)).unwrap_or(false) || l.is_none() || r.is_none()
    };
    let keep: Vec<bool> = (0..aligned.len())
        .map(|i| {
            let lo = i.saturating_sub(context);
            let hi = (i + context + 1).min(aligned.len());
            (lo..hi).any(|j| is_change(&aligned[j]))
        })
        .collect();
    let mut rows = Vec::new();
    let (mut adds, mut dels) = (0, 0);
    let mut gap = false;
    for (i, &(l, r)) in aligned.iter().enumerate() {
        if !keep[i] {
            gap = true;
            continue;
        }
        if gap && !rows.is_empty() {
            rows.push(json!({"gap": true}));
        }
        gap = false;
        let lch = l.map(|l| lchanged.contains(&l) || r.is_none()).unwrap_or(false);
        let rch = r.map(|r| rchanged.contains(&r) || l.is_none()).unwrap_or(false);
        dels += lch as u32;
        adds += rch as u32;
        rows.push(json!({
            "l": l.map(|n| n + 1), "r": r.map(|n| n + 1),
            "lt": l.and_then(|n| lt.get(n as usize)).cloned(),
            "rt": r.and_then(|n| rt.get(n as usize)).cloned(),
            "lc": if lch { json!(l.and_then(|n| lc.get(&n)).cloned().unwrap_or_default()) } else { Value::Null },
            "rc": if rch { json!(r.and_then(|n| rc.get(&n)).cloned().unwrap_or_default()) } else { Value::Null },
        }));
    }
    let mut f = serde_json::Map::new();
    f.insert("path".into(), json!(path));
    f.insert("language".into(), v["language"].clone());
    f.insert("adds".into(), json!(adds));
    f.insert("dels".into(), json!(dels));
    f.insert("rows".into(), json!(rows));
    Block { kind: "diff".into(), id: id.into(), children: vec![], f }
}

// ---------------------------------------------------------------------------------------------
// drawing

/// A changed span of a line: its byte range, and the role difftastic's own class gives it (None
/// for `normal`: the language's color shows through).
type Span = (usize, usize, Option<Role>);

struct Row {
    gap: bool,
    l: Option<u64>,
    r: Option<u64>,
    lt: Option<String>,
    rt: Option<String>,
    lc: Option<Vec<Span>>,
    rc: Option<Vec<Span>>,
}

fn spans(v: &Value) -> Option<Vec<Span>> {
    let class = |c: &Value| match c.as_str() {
        Some("keyword") => Some(Role::Keyword),
        Some("comment") => Some(Role::Comment),
        Some("string") => Some(Role::Str),
        Some("type") => Some(Role::Name),
        Some("delimiter") => Some(Role::Punct),
        _ => None,
    };
    v.as_array().map(|a| a.iter().map(|s| (s[0].as_u64().unwrap_or(0) as usize, s[1].as_u64().unwrap_or(0) as usize, class(&s[2]))).collect())
}

fn rows(b: &Block) -> Vec<Row> {
    b.f.get("rows")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .map(|r| Row {
                    gap: r["gap"].as_bool().unwrap_or(false),
                    l: r["l"].as_u64(),
                    r: r["r"].as_u64(),
                    lt: r["lt"].as_str().map(String::from),
                    rt: r["rt"].as_str().map(String::from),
                    lc: spans(&r["lc"]),
                    rc: spans(&r["rc"]),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A block with no rows but a `text`: a plain unified diff, read line by line.
fn text_rows(text: &str) -> Vec<Row> {
    let line = |s: &str| Some(s.to_string());
    text.lines()
        .filter(|l| !l.starts_with("+++") && !l.starts_with("---") && !l.starts_with("diff ") && !l.starts_with("index "))
        .map(|l| {
            let blank = Row { gap: false, l: None, r: None, lt: None, rt: None, lc: None, rc: None };
            match l.chars().next() {
                Some('@') => Row { gap: true, ..blank },
                Some('+') => Row { rt: line(&l[1..]), rc: Some(Vec::new()), ..blank },
                Some('-') => Row { lt: line(&l[1..]), lc: Some(Vec::new()), ..blank },
                _ => Row { lt: line(l.get(1..).unwrap_or("")), rt: line(l.get(1..).unwrap_or("")), ..blank },
            }
        })
        .collect()
}

/// A diff's lines as a plain unified diff, without line numbers: what its Markdown says.
pub fn as_text(b: &Block) -> String {
    let rs = rows(b);
    if rs.is_empty() {
        return b.s("text").to_string();
    }
    let (mut out, mut plus) = (String::new(), String::new());
    for r in &rs {
        let same = !r.gap && r.lc.is_none() && r.rc.is_none();
        if same || r.gap {
            out.push_str(&std::mem::take(&mut plus));
        }
        if r.gap {
            out.push_str("@@\n");
        } else if same {
            out.push_str(&format!(" {}\n", r.lt.as_ref().or(r.rt.as_ref()).map_or("", |s| s)));
        } else {
            // a run of changed lines: what went, then what came
            if let Some(l) = r.lt.as_ref() {
                out.push_str(&format!("{}{l}\n", if r.lc.is_some() { '-' } else { ' ' }));
            }
            if let Some(t) = r.rt.as_ref().filter(|_| r.rc.is_some()) {
                plus.push_str(&format!("+{t}\n"));
            }
        }
    }
    out + &plus
}

/// One cell of a drawn line.
type Cell = (char, Style);

/// A comment's ink on a ground. On the pane's ground it is the language's dim grey (grey0); on
/// a changed line's tint it is lifted to read at 3:1 or better (WCAG; the test
/// `a_comment_on_any_diff_tint_reads_at_three_to_one` measures it): grey2 on the line's tint
/// (4.0 red, 3.5 green), still dimmer than code. On the strong tint of a changed token grey2
/// measures 2.9 (red) and 2.2 (green), and grey2 blended toward fg less still, so a changed
/// comment takes the text's own ink, fg, the one palette ink that reaches 3:1 on both (4.2, 3.1).
fn comment_ink(p: &Palette, ground: Rgb) -> Rgb {
    if ground == p.bg0 {
        highlight::color(p, Role::Comment)
    } else if ground == p.hl_red || ground == p.hl_green {
        p.fg
    } else {
        p.grey2
    }
}

/// A line of code as cells: each character in its language's color (`roles`, one per character;
/// none: plain), on the line's ground. A changed span takes the stronger tint, and the color of
/// difftastic's class for it where it has one: its change highlighting comes first.
///
/// difftastic reports a changed run as one span per token, without the blanks between them, so
/// a blank with a changed character on each side (past any other unchanged blanks) takes the
/// stronger tint too: the run reads as one. Leading and trailing blanks, and a blank next to
/// unchanged text, stay on the line's ground.
fn cells(src: &str, roles: Option<&[Role]>, changed: &[Span], ground: Rgb, hl: Rgb, cx: &Ctx) -> Vec<Cell> {
    let chars: Vec<(usize, char)> = src.char_indices().collect();
    let spans: Vec<Option<&Span>> = chars.iter().map(|&(bi, _)| changed.iter().find(|&&(s, e, _)| bi >= s && bi < e)).collect();
    // for each character, whether the nearest character before it (after it) that is not an
    // unchanged blank is changed; the line's ends count as unchanged
    let reach = |order: &mut dyn Iterator<Item = usize>| {
        let mut seen = vec![false; chars.len()];
        let mut last = false;
        for j in order {
            seen[j] = last;
            if spans[j].is_some() {
                last = true;
            } else if !chars[j].1.is_whitespace() {
                last = false;
            }
        }
        seen
    };
    let (before, after) = (reach(&mut (0..chars.len())), reach(&mut (0..chars.len()).rev()));
    let mut out = Vec::new();
    for (ci, &(_, ch)) in chars.iter().enumerate() {
        let span = spans[ci];
        let bridged = span.is_none() && ch.is_whitespace() && before[ci] && after[ci];
        let bg = if span.is_some() || bridged { hl } else { ground };
        let role = span.and_then(|s| s.2).or_else(|| roles.and_then(|r| r.get(ci).copied())).unwrap_or(Role::Plain);
        let ink = if role == Role::Comment { comment_ink(cx.p, bg) } else { highlight::color(cx.p, role) };
        let st = Style::fg(ink).on(bg);
        if ch == '\t' {
            // an indent four cells wide, as a code block draws it (vellum's `put` alone would
            // make it one blank cell)
            out.extend([(' ', st); 4]);
        } else {
            out.push((ch, st));
        }
    }
    out
}

/// Cells in rows of `maxw`: wrapped between tokens when `full` (the block has the focus), else one
/// row cut with `…`.
fn fit(mut cells: Vec<Cell>, maxw: usize, full: bool, ground: Rgb, cx: &Ctx) -> Vec<Vec<Cell>> {
    let maxw = maxw.max(1);
    if cells.len() <= maxw {
        return vec![cells];
    }
    if full {
        // between tokens, as a code block wraps (`code_rows`): the rows partition the cells, so
        // each keeps its tint and ink
        let chars: Vec<char> = cells.iter().map(|c| c.0).collect();
        let mut rest = cells.into_iter();
        return code_rows(&chars, maxw).into_iter().map(|n| rest.by_ref().take(n).collect()).collect();
    }
    cells.truncate(maxw - 1);
    cells.push(('…', Style::fg(cx.p.grey1).on(ground)));
    vec![cells]
}

/// Cells in a row from (x, y), each on its own ground (the line's tint, or a changed run's).
fn put_cells(pen: &mut Pen, x: u16, y: u16, cells: &[Cell]) {
    let mut buf = [0u8; 4];
    for (i, (ch, st)) in cells.iter().enumerate() {
        pen.put_own(x + i as u16, y, ch.encode_utf8(&mut buf), *st);
    }
}

/// The most rows a focused diff shows (unfocused: `max_rows`, default 16).
const FULL_ROWS: usize = 400;

pub fn draw(cx: &Ctx, b: &Block, w: u16, ind: u16) -> Drawn {
    let p = cx.p;
    let g0 = p.bg0;
    let mut rs = rows(b);
    if rs.is_empty() && !b.s("text").is_empty() {
        rs = text_rows(b.s("text"));
    }
    // bare: the change alone, inside a trail. One column of lines, whole, in the words' place
    let bare = b.flag("bare");
    let side = w >= 100 && !bare;
    // focused, the block is read: long lines wrap and every row shows
    let full = in_full(cx, b) || bare;
    let max_rows = if full { FULL_ROWS } else { b.num("max_rows").unwrap_or(16.0).max(1.0) as usize };
    let x0 = ind;
    let cw = w.saturating_sub(x0 + 1);
    let half = cw.saturating_sub(1) / 2;
    // lines nobody changed, all of them: a piece of code, on the ground code has
    let excerpt = bare && rs.iter().all(|r| r.lc.is_none() && r.rc.is_none());
    let rest = if excerpt { p.bg1 } else { g0 };
    // each side's kept lines in the language's colors: the lines joined, parsed once (cached),
    // then read back by row. The label is difftastic's language name, else the path.
    let colors = |pick: fn(&Row) -> Option<&String>| -> Vec<Option<Vec<Role>>> {
        let text: Vec<&str> = rs.iter().filter_map(|r| pick(r).map(|s| s.as_str())).collect();
        let joined = text.join("\n");
        let hl = highlight::lines(b.s("language"), &joined).or_else(|| highlight::lines(b.s("path"), &joined));
        let mut n = 0;
        rs.iter()
            .map(|r| {
                pick(r).and_then(|_| {
                    n += 1;
                    hl.as_ref().and_then(|h| h.get(n - 1)).map(highlight::per_char)
                })
            })
            .collect()
    };
    let (lcol, rcol) = (colors(|r| r.lt.as_ref()), colors(|r| r.rt.as_ref()));
    // one side of one row, as drawn rows of cells: (ground, number color, wrapped cells)
    let one = |text: &Option<String>, roles: &Option<Vec<Role>>, ch: &Option<Vec<Span>>, minus: bool, maxw: usize| -> (Rgb, Rgb, Vec<Vec<Cell>>) {
        let (ground, hl, nc) = match (ch.is_some(), minus) {
            (false, _) => (rest, rest, p.grey0),
            (true, true) => (p.bg_red, p.hl_red, p.red),
            (true, false) => (p.bg_green, p.hl_green, p.green),
        };
        let c = cells(text.as_deref().unwrap_or(""), roles.as_deref(), ch.as_deref().unwrap_or(&[]), ground, hl, cx);
        (ground, nc, fit(c, maxw, full, ground, cx))
    };
    // lay out the visual lines first
    enum Line {
        Gap,
        /// sign, line number (the first row of a wrapped line only), ground, number color, cells
        Uni(char, Option<u64>, Rgb, Rgb, Vec<Cell>),
        /// per side: line number, ground, number color, cells
        Side([(Option<u64>, Rgb, Rgb, Vec<Cell>); 2]),
    }
    let mut lines: Vec<Line> = Vec::new();
    // stacked: one side of a row as its drawn lines, the sign and the number on the first only
    let gutter = if bare { 2 } else { 6 };
    let uni_w = cw.saturating_sub(gutter) as usize;
    let uni = |lines: &mut Vec<Line>, sign: char, no: Option<u64>, (ground, nc, rows): (Rgb, Rgb, Vec<Vec<Cell>>)| {
        for (k, c) in rows.into_iter().enumerate() {
            lines.push(Line::Uni(if k == 0 { sign } else { ' ' }, no.filter(|_| k == 0), ground, nc, c));
        }
    };
    // stacked, a run of changed rows reads removed then added, as a unified diff does. The rows
    // are in difftastic's alignment, where an inserted line can stand above the changed line it
    // belongs with (`5 +`, then `5 -` and `6 +`: seen in a shot, 2026-12-17), so a row that is
    // only an addition waits here until the run's next removal is drawn, or the run ends.
    let mut held: Vec<usize> = Vec::new();
    let flush = |lines: &mut Vec<Line>, held: &mut Vec<usize>| {
        for j in held.drain(..) {
            uni(lines, '+', rs[j].r, one(&rs[j].rt, &rcol[j], &rs[j].rc, false, uni_w));
        }
    };
    for (i, r) in rs.iter().enumerate() {
        if r.gap {
            flush(&mut lines, &mut held);
            lines.push(Line::Gap);
        } else if side {
            let (lg, ln, lrows) = one(&r.lt, &lcol[i], &r.lc, true, half.saturating_sub(4) as usize);
            let (rg, rn, rrows) = one(&r.rt, &rcol[i], &r.rc, false, half.saturating_sub(4) as usize);
            for k in 0..lrows.len().max(rrows.len()) {
                let no = |n: Option<u64>| n.filter(|_| k == 0);
                lines.push(Line::Side([
                    (no(r.l), lg, ln, lrows.get(k).cloned().unwrap_or_default()),
                    (no(r.r), rg, rn, rrows.get(k).cloned().unwrap_or_default()),
                ]));
            }
        } else {
            match (r.lc.is_some(), r.rc.is_some()) {
                (false, true) => held.push(i),
                (false, false) => {
                    flush(&mut lines, &mut held);
                    uni(&mut lines, ' ', r.r, one(&r.rt, &rcol[i], &None, false, uni_w));
                }
                (true, rch) => {
                    uni(&mut lines, '-', r.l, one(&r.lt, &lcol[i], &r.lc, true, uni_w));
                    flush(&mut lines, &mut held);
                    if rch {
                        uni(&mut lines, '+', r.r, one(&r.rt, &rcol[i], &r.rc, false, uni_w));
                    }
                }
            }
        }
    }
    flush(&mut lines, &mut held);
    if bare {
        // a mark for left-out lines stands between two pieces, not at an end
        let gap = |l: &Line| !matches!(l, Line::Uni(..));
        while lines.last().is_some_and(gap) {
            lines.pop();
        }
        lines.drain(..lines.iter().take_while(|l| gap(l)).count());
        let mut g = Grid::new(w, (lines.len() as u16).max(1));
        let a = g.area();
        let mut pen = Pen::new(&mut g, a, g0, a);
        for (y, ln) in lines.iter().enumerate() {
            match ln {
                Line::Uni(k, _, ground, nc, c) => {
                    let mut row = pen.on(*ground);
                    row.fill(Rect::new(x0, y as u16, cw, 1));
                    row.put(x0, y as u16, &k.to_string(), Style::fg(*nc).bold());
                    put_cells(&mut row, x0 + gutter, y as u16, c);
                }
                _ => _ = pen.put(x0, y as u16, &"╌".repeat(cw as usize), Style::fg(p.bg3)),
            }
        }
        return Drawn { grid: Some(g), ..Default::default() };
    }
    let empty = lines.is_empty();
    let hidden = lines.len().saturating_sub(max_rows);
    lines.truncate(max_rows);
    let verdict = cx.state.decisions.get(&b.id).filter(|d| d.kind == "verdict").and_then(|d| d.value.as_str().map(String::from));
    // a verdict given on other content does not stand; one line under the buttons says there was one
    let earlier =
        cx.state.decisions.get(&crate::store::earlier_key(&b.id)).and_then(|d| d.value.as_str().map(String::from)).filter(|_| verdict.is_none());
    // shown to be read: no buttons, until a verdict is given anyway (the keys still give one)
    let read = !asks(b) && verdict.is_none();
    let h = 1 + lines.len() as u16 + (hidden > 0 || empty) as u16 + !read as u16 + earlier.is_some() as u16;
    let mut g = Grid::new(w, h);
    let a = g.area();
    let mut pen = Pen::new(&mut g, a, g0, a);
    // header: icon, path, +a -d, language
    pen.put(ind, 0, icon::DIFF, Style::fg(p.blue));
    let lang = b.s("language");
    let stat = format!("+{} -{}", b.num("adds").unwrap_or(0.0), b.num("dels").unwrap_or(0.0));
    let room = w.saturating_sub(ind + TX + 2 + width(&stat) as u16 + width(lang) as u16 + 4) as usize;
    let mut x = pen.put(ind + TX, 0, &truncate(b.s("path"), room), Style::fg(p.fg).bold());
    let adds = format!("+{}", b.num("adds").unwrap_or(0.0));
    x = pen.put(x + 2, 0, &adds, Style::fg(p.green));
    x = pen.put(x + 1, 0, &format!("-{}", b.num("dels").unwrap_or(0.0)), Style::fg(p.red));
    if !lang.is_empty() {
        parts::tag(&mut pen, x + 2, 0, lang, p.grey2);
    }
    for (i, ln) in lines.iter().enumerate() {
        let y = 1 + i as u16;
        match ln {
            Line::Gap => {
                pen.put(x0, y, &"╌".repeat(cw as usize), Style::fg(p.bg3));
            }
            Line::Uni(k, no, ground, nc, c) => {
                let mut row = pen.on(*ground);
                row.fill(Rect::new(x0, y, cw, 1));
                row.put(x0, y, &no.map(|n| format!("{n:>3}")).unwrap_or("   ".into()), Style::fg(*nc));
                row.put(x0 + 4, y, &k.to_string(), Style::fg(*nc).bold());
                put_cells(&mut row, x0 + 6, y, c);
            }
            Line::Side(sides) => {
                for ((no, ground, nc, c), sx) in sides.iter().zip([x0, x0 + half + 1]) {
                    let mut side = pen.on(*ground);
                    side.fill(Rect::new(sx, y, half, 1));
                    side.put(sx, y, &no.map(|n| format!("{n:>3} ")).unwrap_or("    ".into()), Style::fg(*nc));
                    put_cells(&mut side, sx + 4, y, c);
                }
                pen.put(x0 + half, y, "│", Style::fg(p.bg3));
            }
        }
    }
    let mut y = 1 + lines.len() as u16;
    if hidden > 0 {
        pen.put(x0 + 6, y, &format!("… {hidden} more lines (focus the diff to read them)"), Style::fg(p.grey1).italic());
        y += 1;
    } else if empty {
        pen.put(x0 + TX, y, "no changes", Style::fg(p.grey1).italic());
        y += 1;
    }
    let f = cx.flash.get(&b.id).copied().unwrap_or(0.0);
    let mut buttons = Vec::new();
    match verdict.as_deref() {
        Some(v) => {
            let col = match v {
                "approved" => p.green,
                "rejected" => p.red,
                _ => p.yellow,
            };
            let e = parts::pill(&mut pen, x0, y, &format!(" {} you {v} ", icon::USER), parts::Pill { fill: col.mix(g0, f * 0.3), ink: p.bg0 });
            if cx.mouse {
                // the verdict pill is the undo, like a todo's glyph: click it to take it back
                buttons.push((x0, y, e - x0, crate::select::short("ask", &b.id, Some("clear"))));
                pen.put(e + 1, y, "click to take back", Style::fg(p.grey1));
            } else {
                pen.put(e + 1, y, if cx.linked { "Claude reads it next turn" } else { "sent" }, Style::fg(p.grey1));
            }
        }
        None => {
            let mut x = x0;
            if read {
            } else if cx.mouse {
                // buttons, always shown: the verdict is the whole point of the block
                for (verb, c) in [("approve", p.green), ("reject", p.red), ("ask", p.yellow)] {
                    let x1 = parts::tag(&mut pen, x, y, &format!(" {verb} "), c);
                    buttons.push((x, y, x1 - x, crate::select::short(verb, &b.id, None)));
                    x = x1 + 1;
                }
            } else {
                for verb in ["approve", "reject", "ask"] {
                    x = parts::token(&mut pen, x, y, &crate::select::short(verb, &b.id, None), p, 0.0) + 2;
                }
            }
            if let Some(v) = &earlier {
                pen.put(x0, y + !read as u16, &format!("you {v} an earlier version"), Style::fg(p.grey1));
            }
        }
    }
    Drawn { grid: Some(g), buttons, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::State;
    use vellum::anim::Motion;
    use vellum::color::EVERFOREST;

    /// A diff shown to be read has no buttons and is one row shorter; it counts nowhere as waiting.
    #[test]
    fn a_diff_that_asks_nothing_has_no_buttons() {
        let mut b = sample();
        let asked = text(&b, 60, None).0;
        b.f.insert("asks".into(), json!(false));
        let read = text(&b, 60, None).0;
        assert!(asked.contains("mg:approve/d1") && !read.contains("mg:"), "{read}");
        assert_eq!(read.lines().count() + 1, asked.lines().count());
    }

    /// What `difft --display json` prints for the two files of `sample`: one line changed, one added.
    const DIFFT: &str = r#"{"aligned_lines":[[0,0],[1,1],[2,2],[null,3],[3,4]],"chunks":[[
        {"lhs":{"line_number":1,"changes":[{"start":9,"end":10,"content":"1","highlight":"normal"}]},
         "rhs":{"line_number":1,"changes":[{"start":9,"end":12,"content":"300","highlight":"normal"}]}},
        {"rhs":{"line_number":3,"changes":[{"start":0,"end":6,"content":"return","highlight":"keyword"},{"start":7,"end":10,"content":"cap","highlight":"normal"},{"start":10,"end":11,"content":";","highlight":"delimiter"}]}}]],
        "language":"C++","path":"new.cc","status":"changed"}"#;

    fn sample() -> Block {
        let lines = |s: &str| s.lines().map(String::from).collect::<Vec<_>>();
        let old = lines("// the cap\nint cap = 1;\nint f() {\n}");
        let new = lines("// the cap\nint cap = 300;\nint f() {\nreturn cap; // a line long enough that a narrow pane has to cut it somewhere\n}");
        build("d1", &serde_json::from_str(DIFFT).unwrap(), &old, &new, "src/cap.cc", 2)
    }

    fn text(b: &Block, w: u16, focus: Option<&str>) -> (String, Grid) {
        let doc: crate::doc::Doc = serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": []})).unwrap();
        let state = State::default();
        let (flash, progress, images, pulse) = (HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
        let cx = Ctx {
            doc: &doc,
            state: &state,
            p: &EVERFOREST,
            now: 0.0,
            wall: 0.0,
            m: Motion { on: false, slow: 1.0 },
            delivered: 0,
            flash: &flash,
            progress: &progress,
            kitty: false,
            cell: (10, 20),
            plots: Default::default(),
            images: &images,
            focused: focus,
            pulse: &pulse,
            pulse_period: 2.4,
            pulse_breaths: 0.0,
            mouse: false,
            flog: false,
            cut: false,
            entry: None,
            linked: true,
            consumer: "Otto",
            sorts: &crate::components::NO_SORTS,
        };
        let g = draw(&cx, b, w, 1).grid.unwrap();
        (g.to_text().lines().map(|l| l.trim_end().to_string()).collect::<Vec<_>>().join("\n"), g)
    }

    /// `plain` is a unified diff of two texts with no program run: hunks with their line
    /// numbers, `context` unchanged lines around each change, and two changes far apart as
    /// two hunks.
    #[test]
    fn a_plain_diff_is_unified_hunks_with_context() {
        let old: Vec<String> = (1..=20).map(|i| format!("line {i}")).collect();
        let mut new = old.clone();
        new[2] = "line three".into();
        new.insert(15, "added".into());
        new.remove(19);
        let b = plain("d1", &old.join("\n"), &new.join("\n"), "x.txt", 1);
        assert_eq!(
            b.s("text"),
            "@@ -2,3 +2,3 @@\n line 2\n-line 3\n+line three\n line 4\n@@ -15,2 +15,3 @@\n line 15\n+added\n line 16\n@@ -18,3 +19,2 @@\n line 18\n-line 19\n line 20"
        );
        assert_eq!((b.f["adds"].as_u64(), b.f["dels"].as_u64(), b.s("path")), (Some(2), Some(2), "x.txt"));
        assert_eq!(plain("d1", "same\n", "same\n", "x", 2).s("text"), "", "no change, no hunk");
    }

    #[test]
    fn a_canned_difft_result_becomes_rows_and_draws_unified_then_side_by_side() {
        let b = sample();
        assert_eq!((b.num("adds"), b.num("dels"), b.s("language"), b.s("path")), (Some(2.0), Some(1.0), "C++", "src/cap.cc"));
        let (t, g) = text(&b, 50, None);
        let lines: Vec<&str> = t.lines().collect();
        assert!(lines[0].contains("src/cap.cc") && lines[0].contains("+2 -1") && lines[0].contains("C++"), "{t}");
        assert_eq!(&lines[1..5], ["   1   // the cap", "   2 - int cap = 1;", "   2 + int cap = 300;", "   3   int f() {"], "{t}");
        // a line too long for the pane is cut with …, inside the pane
        assert!(lines[5].starts_with("   4 + return cap; // a line") && lines[5].ends_with('…') && lines[5].chars().count() <= 49, "{t}");
        assert!(lines[7].contains("mg:approve/d1") && lines[7].contains("mg:reject/d1") && lines[7].contains("mg:ask/d1"), "{t}");
        let p = &EVERFOREST;
        let at = |x: u16, y: u16| g.get(x, y).unwrap().style;
        // context in the language's colors; a changed line tinted, its changed token stronger
        assert_eq!((at(7, 1).fg, at(7, 1).bg), (Some(p.grey0), Some(p.bg0)), "the comment is dim");
        assert_eq!(
            (at(7, 3).fg, at(7, 3).bg, at(17, 3).bg),
            (Some(p.orange), Some(p.bg_green), Some(p.hl_green)),
            "int on the added line; 300 is the change"
        );
        assert_eq!((at(7, 5).fg, at(7, 5).bg), (Some(p.orange), Some(p.hl_green)), "difftastic's class colors a changed token");
        // focused, the long line wraps and nothing is cut
        let (full, _) = text(&b, 50, Some("d1"));
        assert!(!full.contains('…') && full.contains("somewhere") && full.lines().count() > t.lines().count(), "{full}");
        // wide: the two files side by side, the added line alone on the right
        let (wide, _) = text(&b, 120, None);
        let l: Vec<&str> = wide.lines().collect();
        assert!(l[2].contains("2 int cap = 1;") && l[2].contains("│  2 int cap = 300;"), "{wide}");
        assert!(l[4].trim_start().starts_with("│  4 return cap;"), "{wide}");
    }

    /// Stacked, a run of changed rows reads removed then added, as a unified diff does: a line
    /// that is only added and stands before a removed one in the rows (difftastic aligns an
    /// inserted line above the changed line it belongs with) is drawn after that removal. Seen
    /// in the first board pictures (2026-12-17): `5 +`, `5 -`, `6 +`. Side by side keeps the
    /// rows as they are aligned.
    #[test]
    fn stacked_a_run_of_changes_reads_removed_then_added() {
        let row = |l: Option<u64>, r: Option<u64>, lt: Option<&str>, rt: Option<&str>| json!({"l": l, "r": r, "lt": lt, "rt": rt, "lc": lt.filter(|_| lt != rt).map(|_| json!([])), "rc": rt.filter(|_| lt != rt).map(|_| json!([]))});
        let b: Block = serde_json::from_value(json!({"type": "diff", "id": "d1", "path": "x.rs", "adds": 4, "dels": 2, "rows": [
            row(Some(4), Some(4), Some("fn f() {"), Some("fn f() {")),
            row(None, Some(5), None, Some("let a = 1;")),
            row(Some(5), Some(6), Some("old(a)"), Some("new(a)")),
            row(Some(6), Some(7), Some("}"), Some("}")),
            row(None, Some(8), None, Some("// added alone")),
            row(Some(7), Some(9), Some("end"), Some("end")),
            row(None, Some(10), None, Some("x")),
            row(None, Some(11), None, Some("y")),
            row(Some(8), None, Some("gone"), None),
        ]}))
        .unwrap();
        let (t, _) = text(&b, 50, None);
        let lines: Vec<&str> = t.lines().skip(1).take(10).collect();
        assert_eq!(
            lines,
            [
                "   4   fn f() {",
                "   5 - old(a)",
                "   5 + let a = 1;",
                "   6 + new(a)",
                "   7   }",
                "   8 + // added alone",
                "   9   end",
                "   8 - gone",
                "  10 + x",
                "  11 + y"
            ],
            "{t}"
        );
        let (wide, _) = text(&b, 120, None);
        let l: Vec<&str> = wide.lines().collect();
        assert!(l[2].trim_start().starts_with("│  5 let a = 1;") && l[3].contains("5 old(a)") && l[3].contains("│  6 new(a)"), "{wide}");
    }

    /// WCAG 2 contrast ratio of two colours: (L1 + 0.05) / (L2 + 0.05) on relative luminance.
    fn contrast(a: Rgb, b: Rgb) -> f32 {
        let lum = |c: Rgb| {
            let lin = |v: u8| {
                let v = v as f32 / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * lin(c.0) + 0.7152 * lin(c.1) + 0.0722 * lin(c.2)
        };
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// difftastic reports a changed run as one span per token and leaves the blanks between them
    /// out, so the strong tint showed a notch of the line's tint at every blank (seen in the
    /// first diff board pictures, 2026-12-17). A blank between two changed spans joins them; the
    /// line's leading indent, its trailing blanks and a blank that has unchanged text on one
    /// side stay on the line's tint.
    #[test]
    fn changed_tokens_read_as_one_run_and_the_indent_and_unchanged_text_keep_the_line_tint() {
        let p = &EVERFOREST;
        let b: Block = serde_json::from_value(json!({"type": "diff", "id": "d1", "path": "x.rs", "adds": 1, "dels": 0, "rows": [
            {"l": null, "r": 1, "lt": null, "rt": "    let secs = 1 ", "lc": null, "rc": [[4, 7, "keyword"], [8, 12, "normal"], [15, 16, "normal"]]},
        ]}))
        .unwrap();
        let (t, g) = text(&b, 50, None);
        // stacked at 50 cells: the line's text starts at x 7 on row 1
        let bg: Vec<Option<Rgb>> = (0..17).map(|i| g.get(7 + i, 1).unwrap().style.bg).collect();
        let (lo, hi) = (Some(p.bg_green), Some(p.hl_green));
        assert_eq!(&bg[0..4], [lo; 4], "the indent stays on the line's tint\n{t}");
        assert_eq!(&bg[4..12], [hi; 8], "`let secs` is one strong run, the blank between them included\n{t}");
        assert_eq!(&bg[12..15], [lo; 3], "a blank between a change and unchanged text, and the unchanged `=`, keep the line's tint\n{t}");
        assert_eq!((bg[15], bg[16]), (hi, lo), "the changed `1`, then the trailing blank on the line's tint\n{t}");
    }

    /// A comment's ink is grey0, dim against the pane's ground, and about 1.4:1 on the strong
    /// green tint (2026-12-17). On every tint a changed line takes, it reads at 3:1 or better
    /// (WCAG's floor for large text, measured here), and an unchanged line's comment stays dim.
    #[test]
    fn a_comment_on_any_diff_tint_reads_at_three_to_one() {
        let p = &EVERFOREST;
        let b: Block = serde_json::from_value(json!({"type": "diff", "id": "d1", "path": "x.rs", "language": "Rust", "adds": 1, "dels": 1, "rows": [
            {"l": 1, "r": 1, "lt": "// keep note", "rt": "// keep note", "lc": null, "rc": null},
            {"l": 2, "r": 2, "lt": "// old note", "rt": "// new note", "lc": [[3, 6, "comment"]], "rc": [[3, 6, "comment"]]},
        ]}))
        .unwrap();
        let (t, g) = text(&b, 50, None);
        let at = |x: u16, y: u16| g.get(x, y).unwrap().style;
        // stacked at 50 cells: text from x 7; row 1 unchanged, row 2 removed, row 3 added
        assert_eq!((at(7, 1).fg, at(7, 1).bg), (Some(p.grey0), Some(p.bg0)), "an unchanged comment is dim\n{t}");
        for (x, y, tint) in [(7, 2, p.bg_red), (10, 2, p.hl_red), (7, 3, p.bg_green), (10, 3, p.hl_green)] {
            let st = at(x, y);
            assert_eq!(st.bg, Some(tint), "cell {x},{y}\n{t}");
            let ink = st.fg.unwrap();
            assert!(contrast(ink, tint) >= 3.0, "comment ink {ink:?} on {tint:?} reads at {:.2}:1\n{t}", contrast(ink, tint));
        }
    }

    /// A focused diff wraps a line longer than its half. It cut every `maxw` cells, inside
    /// identifiers and `::` (2026-12-17, the diff board pictures); it breaks between tokens,
    /// as a code block does, and the rows are the line's cells exactly, each with its style.
    #[test]
    fn a_focused_line_wraps_between_tokens_and_keeps_every_cell_and_style() {
        let p = &EVERFOREST;
        let (state, doc) = (State::default(), serde_json::from_value(json!({"id": "a", "rev": 1, "blocks": []})).unwrap());
        let (flash, progress, images, pulse) = (HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
        let cx = Ctx {
            doc: &doc,
            state: &state,
            p,
            now: 0.0,
            wall: 0.0,
            m: Motion { on: false, slow: 1.0 },
            delivered: 0,
            flash: &flash,
            progress: &progress,
            kitty: false,
            cell: (10, 20),
            plots: Default::default(),
            images: &images,
            focused: None,
            pulse: &pulse,
            pulse_period: 2.4,
            pulse_breaths: 0.0,
            mouse: false,
            flog: false,
            cut: false,
            entry: None,
            linked: true,
            consumer: "Otto",
            sorts: &crate::components::NO_SORTS,
        };
        let src = "    let total_seconds = std::time::compute(minutes) * 60; // a comment that runs on";
        let roles: Vec<Role> = src.char_indices().map(|(i, _)| if i >= 58 { Role::Comment } else { Role::Plain }).collect();
        // `compute(minutes)` changed, so a break inside it would show in the tint too
        let line = cells(src, Some(&roles), &[(35, 51, None)], p.bg_green, p.hl_green, &cx);
        for maxw in [14, 17, 20, 23, 30] {
            let rows = fit(line.clone(), maxw, true, p.bg_green, &cx);
            assert_eq!(rows.concat(), line, "maxw {maxw}: the rows are the line's cells, every style kept");
            let s: Vec<String> = rows.iter().map(|r| r.iter().map(|c| c.0).collect()).collect();
            for (r, row) in rows.iter().enumerate() {
                assert!(row.len() <= maxw, "maxw {maxw}: row {r} is {} cells: {s:?}", row.len());
            }
            for w in s.windows(2) {
                let (a, b) = (w[0].chars().last().unwrap(), w[1].chars().next().unwrap());
                let word = |c: char| c.is_alphanumeric() || c == '_';
                assert!(!(word(a) && word(b)), "maxw {maxw}: a break inside a word: {s:?}");
                assert!(!(a == ':' && b == ':'), "maxw {maxw}: a break inside `::`: {s:?}");
            }
        }
        // the comment split across rows keeps its ink on the next row
        let rows = fit(line.clone(), 20, true, p.bg_green, &cx);
        let last = rows.last().unwrap();
        assert!(last.iter().all(|c| c.1.fg == Some(comment_ink(p, p.bg_green))), "{rows:?}");
    }

    #[test]
    fn a_new_file_an_unchanged_one_and_a_plain_text_diff_all_draw() {
        let new: Vec<String> = vec!["a = 1".into(), "b = 2".into()];
        let created = build("d1", &json!({"language": "Python", "status": "created"}), &[], &new, "x.py", 2);
        let (t, _) = text(&created, 40, None);
        assert!(t.contains("+2 -0") && t.contains("  1 + a = 1") && t.contains("  2 + b = 2"), "{t}");
        let same = build("d1", &json!({"language": "Python", "status": "unchanged"}), &new, &new, "x.py", 2);
        assert!(text(&same, 40, None).0.contains("no changes"));
        let plain: Block = serde_json::from_value(
            json!({"type": "diff", "id": "d1", "path": "x.py", "text": "--- a/x.py\n+++ b/x.py\n@@ -1,2 +1,2 @@\n a = 1\n-b = 2\n+b = 3"}),
        )
        .unwrap();
        let (t, _) = text(&plain, 40, None);
        assert!(t.contains("      a = 1") && t.contains("    - b = 2") && t.contains("    + b = 3"), "{t}");
    }
}
