//! The diff block. difftastic computes a structural diff (`DFT_UNSTABLE=yes difft --display json`)
//! and margin draws it: tinted lines, changed tokens in a stronger tint, the language's colors
//! (highlight.rs), a small edit written inside its line. The JSON carries no line text, so
//! `margin diff` reads both files and stores aligned rows in the document: the renderer stays pure
//! and decides at the pane's width how a change stands. difftastic is a program margin runs, never a
//! library: `difft_bin` finds it, and without it the change is a plain one (`plain`).
//!
//! A line of code is one row, never wrapped: sulin reads margin at 200 columns and more. What
//! that width buys, decided on real changes at 220 (2026-12-21):
//! - The reason stands left of the code, with the buttons, so both are read without scrolling.
//! - An edit in one place is drawn inside its line, what went struck through beside what came.
//! - Rewritten lines stand side by side, old left and new right, where every such run of the change
//!   fits whole in half the room; else old above new. Lines that did not change are drawn once,
//!   across: two whole files side by side say every one of them twice, and cut what they say.

use crate::components::{icon, in_full, rich, wrap_markup, Ctx, Drawn, TX};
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
use vellum::text::width;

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

/// `compute`, or where difftastic is not installed the same change as `plain` makes it. Why not
/// fail: a machine without it still has the change to show, and a small edit is found inside its
/// line when the block is drawn, so what is lost is only the pairing of lines that moved.
pub fn of_files(id: &str, old: &str, new: &str, path: &str, context: usize) -> Result<Block, String> {
    if difft_bin().is_ok() {
        return compute(id, old, new, Some(path), context);
    }
    let read = |f: &str| std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"));
    Ok(plain(id, &read(old)?, &read(new)?, path, context))
}

/// A `diff` block for two texts with no program run: a plain unified diff in the block's `text`
/// form, `context` unchanged lines around each change. What `margin diff` and the demo show where
/// difftastic is not installed.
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
                .map(|r| {
                    // difftastic marks every line of a string that changed anywhere in it: a line
                    // that reads the same before and after did not change
                    let same = r["lt"].is_string() && r["lt"] == r["rt"];
                    Row {
                        gap: r["gap"].as_bool().unwrap_or(false),
                        l: r["l"].as_u64(),
                        r: r["r"].as_u64(),
                        lt: r["lt"].as_str().map(String::from),
                        rt: r["rt"].as_str().map(String::from),
                        lc: spans(&r["lc"]).filter(|_| !same),
                        rc: spans(&r["rc"]).filter(|_| !same),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A block with no rows but a `text`: a plain unified diff, read line by line. A hunk's header
/// gives the lines their numbers, and in a run that takes out as many lines as it puts in, each
/// line is paired with the one in its place, so a small edit can be drawn inside its line.
fn text_rows(text: &str) -> Vec<Row> {
    let line = |s: &str| Some(s.to_string());
    let (mut out, mut gone, mut new): (Vec<Row>, Vec<Row>, Vec<Row>) = (Vec::new(), Vec::new(), Vec::new());
    fn flush(out: &mut Vec<Row>, gone: &mut Vec<Row>, new: &mut Vec<Row>) {
        if gone.len() == new.len() {
            out.extend(gone.drain(..).zip(new.drain(..)).map(|(a, b)| Row { r: b.r, rt: b.rt, rc: b.rc, ..a }));
        } else {
            out.append(gone);
            out.append(new);
        }
    }
    // where the next line stands in the old file and in the new one, once a hunk has said
    let (mut l, mut r): (Option<u64>, Option<u64>) = (None, None);
    let step = |n: &mut Option<u64>| std::mem::replace(n, n.map(|n| n + 1));
    for t in text.lines().filter(|l| !["+++", "---", "diff ", "index "].iter().any(|h| l.starts_with(h))) {
        let blank = Row { gap: false, l: None, r: None, lt: None, rt: None, lc: None, rc: None };
        match t.chars().next() {
            Some('+') => new.push(Row { r: step(&mut r), rt: line(&t[1..]), rc: Some(Vec::new()), ..blank }),
            Some('-') => gone.push(Row { l: step(&mut l), lt: line(&t[1..]), lc: Some(Vec::new()), ..blank }),
            c => {
                flush(&mut out, &mut gone, &mut new);
                if c == Some('@') {
                    let at = |sign: char| t.split(sign).nth(1).and_then(|s| s.split([',', ' ']).next()).and_then(|n| n.parse().ok());
                    (l, r) = (at('-'), at('+'));
                    out.push(Row { gap: true, ..blank });
                } else {
                    let same = t.get(1..).unwrap_or("");
                    out.push(Row { l: step(&mut l), r: step(&mut r), lt: line(same), rt: line(same), ..blank });
                }
            }
        }
    }
    flush(&mut out, &mut gone, &mut new);
    out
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

/// Cells in one row of `maxw`: a line of code is a row, never two, so one that is longer than the
/// room it has ends in `…`. The board gives a diff the width its longest line needs (scene.rs,
/// `Spread`), so this is for a line past what the whole pane holds.
fn cut(mut cells: Vec<Cell>, maxw: usize) -> Vec<Cell> {
    if cells.len() > maxw {
        cells.truncate(maxw);
        if let Some(c) = cells.last_mut() {
            c.0 = '…';
        }
    }
    cells
}

/// A path in `room` cells: cut from the left with a leading `…`, at a `/` where there is one, so
/// the file's name stays (`…/src/daemon.rs`).
fn tail(path: &str, room: usize) -> String {
    if width(path) <= room {
        return path.to_string();
    }
    if room == 0 {
        return String::new();
    }
    // the longest end of the path that fits beside the `…`
    let start = path.char_indices().map(|(i, _)| i).find(|&i| width(&path[i..]) < room).unwrap_or(path.len());
    let end = &path[start..];
    let end = end.find('/').filter(|&k| k + 1 < end.len()).map_or(end, |k| &end[k..]);
    format!("…{end}")
}

/// The most characters an edit may take out and still be written inside its line (`one_edit`).
const EDIT_OUT: usize = 24;

/// A changed line whose old and new text differ in one place: the byte ranges that went (in
/// `old`) and came (in `new`). None when the line was rewritten: more than half of it is new or
/// gone, or what went is longer than `EDIT_OUT`. The place is widened to whole words, so `min`
/// made `max` reads as one word for another and never as letters.
fn one_edit(old: &str, new: &str) -> Option<(std::ops::Range<usize>, std::ops::Range<usize>)> {
    let (a, b): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let word = |c: Option<&char>| c.is_some_and(|c| c.is_alphanumeric() || *c == '_');
    // a cut at `i` in `s` stands between words
    let clean = |s: &[char], i: usize| i == 0 || !(word(s.get(i - 1)) && word(s.get(i)));
    let mut head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    while head > 0 && !(clean(&a, head) && clean(&b, head)) {
        head -= 1;
    }
    let most = a.len().min(b.len()) - head;
    let mut end = a.iter().rev().zip(b.iter().rev()).take(most).take_while(|(x, y)| x == y).count();
    while end > 0 && !(clean(&a, a.len() - end) && clean(&b, b.len() - end)) {
        end -= 1;
    }
    let ink = |s: &[char]| s.iter().filter(|c| !c.is_whitespace()).count();
    let same = ink(&a[..head]) + ink(&a[a.len() - end..]);
    let out = &a[head..a.len() - end];
    if same * 2 < ink(&a).max(ink(&b)) || same == 0 || out.len() > EDIT_OUT {
        return None;
    }
    let byte = |s: &[char], i: usize| s[..i].iter().map(|c| c.len_utf8()).sum::<usize>();
    Some((byte(&a, head)..byte(&a, a.len() - end), byte(&b, head)..byte(&b, b.len() - end)))
}

/// Cells in a row from (x, y), each on its own ground (the line's tint, or a changed run's).
fn put_cells(pen: &mut Pen, x: u16, y: u16, cells: &[Cell]) {
    let mut buf = [0u8; 4];
    for (i, (ch, st)) in cells.iter().enumerate() {
        pen.put_own(x + i as u16, y, ch.encode_utf8(&mut buf), *st);
    }
}

/// The rows a diff shows (`max_rows` changes it), and the most it shows with the focus: 40 holds
/// a change of one function whole and still ends a long one within a screen.
const ROWS: usize = 40;
const FULL_ROWS: usize = 400;

/// One line of the change as it is read.
struct Line {
    /// `-` went, `+` came, `~` edited in place, a blank for a line nobody touched, `╌` left out.
    sign: char,
    no: Option<u64>,
    ground: Rgb,
    cells: Vec<Cell>,
}

/// One drawn row of a diff: a line across it, or a line that went beside the one that came.
enum Shown {
    One(Line),
    Two(Option<Line>, Option<Line>),
}

/// The two files' kept lines, ready to be drawn: each side in the language's colors, and the
/// indentation every line has, which is left off.
struct Sides<'a> {
    cx: &'a Ctx<'a>,
    rs: &'a [Row],
    rest: Rgb,
    colors: [Vec<Option<Vec<Role>>>; 2],
    shared: usize,
}

/// Cells a stretch of a line takes (a tab is four, as `cells` draws it).
fn cells_wide(s: &str) -> usize {
    s.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

impl<'a> Sides<'a> {
    fn new(cx: &'a Ctx, b: &Block, rs: &'a [Row], rest: Rgb) -> Sides<'a> {
        // each side's kept lines: joined, parsed once (cached), then read back by row. The label
        // is difftastic's language name, else the path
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
        Sides { cx, rs, rest, colors: [colors(|r| r.lt.as_ref()), colors(|r| r.rt.as_ref())], shared: shared_indent(rs) }
    }

    /// Row `i`'s text on one side (0 as it was, 1 as it is), on `ground` with `spans` louder.
    fn whole(&self, i: usize, side: usize, spans: &[Span], ground: Rgb, hl: Rgb) -> Vec<Cell> {
        let r = &self.rs[i];
        let text = if side == 0 { &r.lt } else { &r.rt };
        cells(text.as_deref().unwrap_or(""), self.colors[side][i].as_deref(), spans, ground, hl, self.cx)
    }

    fn line(&self, sign: char, no: Option<u64>, ground: Rgb, mut c: Vec<Cell>) -> Line {
        c.drain(..self.shared.min(c.len()));
        Line { sign, no, ground, cells: c }
    }

    /// Row `i` as it was (`-`) or as it is (`+`): a changed line on its tint. The strong tint
    /// marks the tokens that differ from the line's other side; a line with no other side is new
    /// or gone whole, and its own tint says all of it.
    fn changed(&self, i: usize, side: usize, no: Option<u64>) -> Line {
        let (r, p) = (&self.rs[i], self.cx.p);
        let (sign, spans, ground, hl) = if side == 0 { ('-', &r.lc, p.bg_red, p.hl_red) } else { ('+', &r.rc, p.bg_green, p.hl_green) };
        let against = if r.lt.is_some() && r.rt.is_some() { spans.as_deref().unwrap_or(&[]) } else { &[] };
        self.line(sign, no, ground, self.whole(i, side, against, ground, hl))
    }
}

/// The indentation every kept line has, in cells.
fn shared_indent(rs: &[Row]) -> usize {
    let lead = |s: &String| cells_wide(&s[..s.len() - s.trim_start().len()]);
    rs.iter().flat_map(|r| [&r.lt, &r.rt]).flatten().filter(|s| !s.trim().is_empty()).map(lead).min().unwrap_or(0)
}

/// The change in the order it is read, in `room` cells with `gut` of them before the code. A line
/// changed in one place is drawn once, what went struck through beside what came (`one_edit`):
/// the eye finds the edit without comparing two lines. A run of rewritten lines stands as it was,
/// left, beside as it is, right, where every run of the diff fits whole in half the room; else
/// each reads as it was, then as it is. The lines nobody touched are drawn once, across: the
/// whole file twice cost each side half its line (a line of 108 cells did not fit in 107, and
/// one such line cost the rewrite beside it its two sides; seen on this repository's own changes
/// at 220 columns, 2026-12-21).
///
/// Also the cells a line across takes, and a line beside another (0: none is).
fn lines(s: &Sides, room: u16, gut: u16) -> (Vec<Shown>, u16, u16) {
    let (p, rs, rest) = (s.cx.p, s.rs, s.rest);
    let mut out: Vec<Shown> = Vec::new();
    // the lines of the current run that went and that came, until something else ends the run
    let (mut went, mut came): (Vec<Line>, Vec<Line>) = (Vec::new(), Vec::new());
    // each run, and the row it stands before
    let mut runs: Vec<(usize, Vec<Line>, Vec<Line>)> = Vec::new();
    let mut end_run = |at: usize, went: &mut Vec<Line>, came: &mut Vec<Line>| {
        if !(went.is_empty() && came.is_empty()) {
            runs.push((at, std::mem::take(went), std::mem::take(came)));
        }
    };
    // a number names a line of the file as it is now, so one that went has none: two countings
    // in one column read as 130, 129, 131. A file that went whole has only the old ones
    let gone_whole = rs.iter().all(|r| r.r.is_none());
    for (i, r) in rs.iter().enumerate() {
        let touched = r.lc.is_some() || r.rc.is_some();
        let both = r.lt.as_ref().zip(r.rt.as_ref());
        let edit = both.filter(|_| touched).and_then(|(l, t)| one_edit(l, t));
        if r.gap || !touched || edit.is_some() {
            end_run(out.len(), &mut went, &mut came);
        }
        if r.gap {
            out.push(Shown::One(Line { sign: '╌', no: None, ground: p.bg0, cells: vec![] }));
        } else if let Some((gone, new)) = edit {
            let mut a = s.whole(i, 0, &[(gone.start, gone.end, None)], rest, p.hl_red);
            let c = s.whole(i, 1, &[(new.start, new.end, None)], rest, p.hl_green);
            // both texts are the same up to the edit, so its first cell is the same in both
            let (l, t) = both.unwrap();
            // (`cells` makes one cell of a character, four of a tab)
            let cell = |s: &str, at: usize| s[..at].chars().map(|c| if c == '\t' { 4 } else { 1 }).sum::<usize>();
            let (from, to) = (cell(l, gone.start), cell(l, gone.end));
            let mut merged: Vec<Cell> = c[..from].to_vec();
            merged.extend(a.drain(from..to).map(|(ch, st)| (ch, st.strike())));
            // a cell between what went and what came, where no blank stands there already
            let split = |s: &str| !s.is_empty() && !s.starts_with(char::is_whitespace) && !s.ends_with(char::is_whitespace);
            if split(&l[gone]) && split(&t[new]) {
                merged.push((' ', Style::fg(rest).on(rest)));
            }
            merged.extend_from_slice(&c[from..]);
            out.push(Shown::One(s.line('~', r.r, rest, merged)));
        } else if !touched {
            out.push(Shown::One(s.line(' ', r.r.or(r.l), rest, s.whole(i, r.rt.is_some() as usize, &[], rest, rest))));
        } else {
            if r.lt.is_some() {
                went.push(s.changed(i, 0, r.l.filter(|_| gone_whole)));
            }
            if r.rt.is_some() {
                came.push(s.changed(i, 1, r.r));
            }
        }
    }
    end_run(out.len(), &mut went, &mut came);
    let wide = |ls: &[Line]| ls.iter().map(|l| l.cells.len()).max().unwrap_or(0) as u16 + gut + 1;
    let rewritten = |(_, went, came): &&(usize, Vec<Line>, Vec<Line>)| !went.is_empty() && !came.is_empty();
    let side = runs.iter().filter(rewritten).map(|(_, went, came)| wide(went).max(wide(came))).max().unwrap_or(0);
    let side = if side <= room.saturating_sub(SIDES_GAP) / 2 { side } else { 0 };
    for (at, went, came) in runs.into_iter().rev() {
        let rows: Vec<Shown> = if side > 0 && !went.is_empty() && !came.is_empty() {
            let n = went.len().max(came.len());
            let (mut a, mut b) = (went.into_iter(), came.into_iter());
            (0..n).map(|_| Shown::Two(a.next(), b.next())).collect()
        } else {
            went.into_iter().chain(came).map(Shown::One).collect()
        };
        out.splice(at..at, rows);
    }
    // a mark for left-out lines stands between two pieces, and a blank line nobody touched is
    // there to part two pieces: neither says anything at an end
    let idle = |l: &Shown| matches!(l, Shown::One(l) if l.sign == '╌' || l.sign == ' ' && l.cells.iter().all(|c| c.0 == ' '));
    while out.last().is_some_and(idle) {
        out.pop();
    }
    out.drain(..out.iter().take_while(|l| idle(l)).count());
    let one: usize = out.iter().map(|l| if let Shown::One(l) = l { l.cells.len() } else { 0 }).max().unwrap_or(0) + gut as usize;
    // (each side is as wide as the widest needs, so the right sides start in one column)
    (out, panel(one, room), side)
}

/// The number, the sign and the blank before a line's text; no number takes no cells.
fn gutter(numw: usize) -> u16 {
    if numw > 0 {
        numw as u16 + 3
    } else {
        2
    }
}

/// Draw one line at (x, y) in `cw` cells: the number (`numw` cells, 0 for none), the sign, the
/// code, on the line's ground from edge to edge.
fn put_line(pen: &mut Pen, l: &Line, (x, y, cw): (u16, u16, u16), numw: usize, p: &Palette) {
    if l.sign == '╌' {
        pen.put(x, y, &"╌".repeat(cw as usize), Style::fg(p.bg3));
        return;
    }
    let ink = match l.sign {
        '-' => p.red,
        '+' => p.green,
        '~' => p.yellow,
        _ => p.grey0,
    };
    let mut row = pen.on(l.ground);
    row.fill(Rect::new(x, y, cw, 1));
    if let Some(n) = l.no.filter(|_| numw > 0) {
        row.put(x, y, &format!("{n:>numw$}"), Style::fg(p.grey1));
    }
    let gut = gutter(numw);
    row.put(x + gut - 2, y, &l.sign.to_string(), Style::fg(ink).bold());
    put_cells(&mut row, x + gut, y, &cut(l.cells.clone(), cw.saturating_sub(gut) as usize));
}

/// Draw a diff's rows from (x, y): a line across in `pw` cells, one beside another in `half`.
fn put_shown(pen: &mut Pen, ls: &[Shown], (x, y, pw, half): (u16, u16, u16, u16), numw: usize, p: &Palette) {
    for (i, row) in ls.iter().enumerate() {
        let y = y + i as u16;
        match row {
            Shown::One(l) => put_line(pen, l, (x, y, pw), numw, p),
            Shown::Two(was, is) => {
                for (side, x) in [(was, x), (is, x + half + SIDES_GAP)] {
                    if let Some(l) = side {
                        put_line(pen, l, (x, y, half), numw, p);
                    }
                }
            }
        }
    }
}

/// The narrowest a panel of code is drawn: panels of short lines under each other share an edge.
const PANEL_MIN: u16 = 72;

/// How wide the panel of a piece of code is, in `room` cells: its longest line and a blank, so
/// the ground says where the code is and does not run on across an empty pane.
pub(crate) fn panel(natural: usize, room: u16) -> u16 {
    (natural as u16 + 1).max(PANEL_MIN).min(room)
}

/// The words beside a change: the cells they get, the least they give way to when the code needs
/// the room, and the blanks between them and the code.
pub(crate) const WORDS: u16 = 60;
const WORDS_LEAST: u16 = 40;
const WORDS_GAP: u16 = 3;
/// The blanks between lines as they were and as they are.
const SIDES_GAP: u16 = 2;

fn number_width(rs: &[Row]) -> usize {
    rs.iter().flat_map(|r| [r.l, r.r]).flatten().max().map_or(0, |n| n.to_string().len())
}

/// The cells a diff's code takes in one column, its gutter included and its indentation (`ind`)
/// not: what the board asks to know how much room to give it (scene.rs, `Spread`).
pub(crate) fn natural(b: &Block) -> usize {
    let mut rs = rows(b);
    if rs.is_empty() {
        rs = text_rows(b.s("text"));
    }
    let shared = shared_indent(&rs);
    // an edit drawn inside its line holds both texts: at most `EDIT_OUT` cells more
    let one = |r: &Row| {
        let of = |t: &Option<String>| t.as_ref().map_or(0, |t| cells_wide(t).saturating_sub(shared));
        let edited = r.lt.as_ref().zip(r.rt.as_ref()).filter(|_| r.lc.is_some()).and_then(|(a, b)| one_edit(a, b));
        of(&r.lt).max(of(&r.rt)) + edited.map_or(0, |(gone, _)| gone.len() + 1)
    };
    rs.iter().map(one).max().unwrap_or(0) + gutter(if b.flag("bare") { 0 } else { number_width(&rs) }) as usize
}

pub fn draw(cx: &Ctx, b: &Block, w: u16, ind: u16) -> Drawn {
    let p = cx.p;
    let g0 = p.bg0;
    let mut rs = rows(b);
    if rs.is_empty() && !b.s("text").is_empty() {
        rs = text_rows(b.s("text"));
    }
    // bare: the change alone, inside a trail
    let bare = b.flag("bare");
    let cw = w.saturating_sub(ind + 1);
    // lines nobody changed, all of them: a piece of code, on the ground code has
    let excerpt = bare && rs.iter().all(|r| r.lc.is_none() && r.rc.is_none());
    let rest = if excerpt { p.bg1 } else { g0 };
    let numw = if bare { 0 } else { number_width(&rs) };
    let gut = gutter(numw);
    let sides = Sides::new(cx, b, &rs, rest);
    if bare {
        let (ls, pw, side) = lines(&sides, cw, gut);
        let mut g = Grid::new(w, (ls.len() as u16).max(1));
        let a = g.area();
        put_shown(&mut Pen::new(&mut g, a, g0, a), &ls, (ind, 0, pw, side), numw, p);
        return Drawn { grid: Some(g), ..Default::default() };
    }
    // a reason, and room for it beside the whole of the code: the two on the same rows, words
    // left. Else the code under the reason
    let has_why = !b.s("why").trim().is_empty();
    let spare = (cw.saturating_sub(WORDS_GAP + 1) as usize).saturating_sub(natural(b)).min(WORDS as usize) as u16;
    let beside = has_why && spare >= WORDS_LEAST;
    let cx0 = if beside { ind + spare + WORDS_GAP } else { ind };
    let (mut ls, pw, side) = lines(&sides, w.saturating_sub(cx0 + 1), gut);
    let empty = ls.is_empty();
    // the cap counts the lines it left out
    let max_rows = if in_full(cx, b) { FULL_ROWS } else { b.num("max_rows").unwrap_or(ROWS as f64).max(1.0) as usize };
    let hidden = ls.iter().skip(max_rows).filter(|l| !matches!(l, Shown::One(l) if l.sign == '╌')).count();
    ls.truncate(max_rows);
    let verdict = cx.state.decisions.get(&b.id).filter(|d| d.kind == "verdict").and_then(|d| d.value.as_str().map(String::from));
    // a verdict given on other content does not stand; one line under the buttons says there was one
    let earlier =
        cx.state.decisions.get(&crate::store::earlier_key(&b.id)).and_then(|d| d.value.as_str().map(String::from)).filter(|_| verdict.is_none());
    // shown to be read: no buttons, until a verdict is given anyway (the keys still give one)
    let read = !asks(b) && verdict.is_none();
    // what the change is for, in the text's own ink: the lines say what changed, this says why
    let measure = if beside { spare } else { cw.min(crate::components::MEASURE) };
    let why = if has_why { wrap_markup(b.s("why"), measure.saturating_sub(TX).max(1) as usize) } else { vec![] };
    let code_h = ls.len() as u16 + (hidden > 0 || empty) as u16;
    let said_h = why.len() as u16;
    let ask_h = !read as u16 + earlier.is_some() as u16;
    // beside, the buttons close the reason: what he reads, then what he can answer
    let h = 1 + if beside { code_h.max(said_h + ask_h + (ask_h > 0) as u16) } else { said_h + code_h + ask_h };
    let mut g = Grid::new(w, h);
    let a = g.area();
    let mut pen = Pen::new(&mut g, a, g0, a);
    // header: icon, path, +a -d
    pen.put(ind, 0, icon::DIFF, Style::fg(p.blue));
    let (adds, dels) = (format!("+{}", b.num("adds").unwrap_or(0.0)), format!("-{}", b.num("dels").unwrap_or(0.0)));
    let room = w.saturating_sub(ind + TX + 3 + (width(&adds) + width(&dels)) as u16 + 1) as usize;
    let x = pen.put(ind + TX, 0, &tail(b.s("path"), room), Style::fg(p.fg).bold());
    let x = pen.put(x + 2, 0, &adds, Style::fg(p.green));
    pen.put(x + 1, 0, &dels, Style::fg(p.red));
    for (i, l) in why.iter().enumerate() {
        rich(&mut pen, cx, ind + TX, 1 + i as u16, l, p.fg, true);
    }
    let top = if beside { 1 } else { 1 + said_h };
    put_shown(&mut pen, &ls, (cx0, top, pw, side), numw, p);
    let below = top + ls.len() as u16;
    if hidden > 0 {
        pen.put(cx0 + gut, below, &format!("… {hidden} more line{} (focus to read)", if hidden == 1 { "" } else { "s" }), Style::fg(p.grey1));
    } else if empty {
        pen.put(cx0 + TX, below, "no changes", Style::fg(p.grey1));
    }
    let (x0, y) = if beside { (ind + TX, 1 + said_h + (ask_h > 0) as u16) } else { (ind, top + code_h) };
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
            }
            let (said, warn) = crate::components::fate(cx, cx.state.decisions.get(&b.id));
            pen.put(e + 1, y, &said, Style::fg(if warn { p.yellow } else { p.grey1 }));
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
            route: "",
            stuck: false,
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

    /// A line edited in one place is one line: what went struck through beside what came, each on
    /// its strong tint, the rest of the line on the pane's ground in the language's colors. Until
    /// 2026-12-21 it was two lines the reader had to compare.
    #[test]
    fn a_line_edited_in_one_place_is_drawn_once_with_the_edit_inside_it() {
        let b = sample();
        assert_eq!((b.num("adds"), b.num("dels"), b.s("language"), b.s("path")), (Some(2.0), Some(1.0), "C++", "src/cap.cc"));
        let (t, g) = text(&b, 50, None);
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines[0], " ±  src/cap.cc  +2 -1".replace('±', icon::DIFF), "{t}");
        assert_eq!(&lines[1..4], [" 1   // the cap", " 2 ~ int cap = 1 300;", " 3   int f() {"], "{t}");
        // a line is a row: one past the pane's edge ends in …
        assert!(lines[4].starts_with(" 4 + return cap; // a line") && lines[4].ends_with('…'), "{t}");
        assert!(lines.iter().all(|l| l.chars().count() <= 49), "{t}");
        assert!(lines[6].contains("mg:approve/d1") && lines[6].contains("mg:reject/d1") && lines[6].contains("mg:ask/d1"), "{t}");
        let p = &EVERFOREST;
        let at = |x: u16, y: u16| g.get(x, y).unwrap().style;
        assert_eq!((at(5, 1).fg, at(5, 1).bg), (Some(p.grey0), Some(p.bg0)), "a comment nobody touched is dim");
        assert_eq!((at(3, 2).fg, at(5, 2).fg, at(5, 2).bg), (Some(p.yellow), Some(p.orange), Some(p.bg0)), "the mark, and `int` as code is");
        assert_eq!((at(15, 2).bg, at(15, 2).strike), (Some(p.hl_red), true), "1 went");
        assert_eq!((at(16, 2).bg, at(17, 2).bg, at(17, 2).strike), (Some(p.bg0), Some(p.hl_green), false), "a cell between, then 300 came");
        // a line with nothing on the other side is new whole: its own tint, no token louder
        assert_eq!((at(5, 4).fg, at(5, 4).bg), (Some(p.orange), Some(p.bg_green)));
        // the focus changes nothing about how a line is drawn, so no row moves under the reader
        assert_eq!(text(&b, 50, Some("d1")).0, t);
        // nor does the width
        assert_eq!(text(&b, 120, None).0.lines().nth(2), Some(" 2 ~ int cap = 1 300;"));
    }

    /// Every line of a changed string literal comes marked; one that reads the same is not a change.
    #[test]
    fn a_line_that_reads_the_same_is_not_marked() {
        let b: Block = serde_json::from_value(json!({"type": "diff", "id": "d1", "path": "a.rs", "adds": 2, "dels": 2, "rows": [
            {"l": 1, "r": 1, "lt": "  one two", "rt": "  one two", "lc": [[0, 9, "string"]], "rc": [[0, 9, "string"]]},
            {"l": 2, "r": 2, "lt": "  a b c quite long three", "rt": "  a b c quite long four", "lc": [[0, 24, "string"]], "rc": [[0, 23, "string"]]}]}))
        .unwrap();
        let t = text(&b, 200, None).0;
        assert!(t.contains(" 1   one two\n") && t.contains(" 2 ~ a b c quite long three four\n"), "{t}");
    }

    /// Where an edit is one place and where it is a rewrite, in the words of the two lines.
    #[test]
    fn one_edit_finds_the_place_and_leaves_a_rewrite_as_two_lines() {
        let at = |a: &str, b: &str| one_edit(a, b).map(|(x, y)| (a[x].to_string(), b[y].to_string()));
        let some = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!(at("fn wait(n: u32) -> Duration {", "fn wait(n: u32, max: Duration) -> Duration {"), some("", ", max: Duration"));
        assert_eq!(at("    attempt < 3 && err.transient()", "    attempt < MAX && err.transient()"), some("3", "MAX"));
        assert_eq!(at("    Duration::from_secs(2u64.pow(n))", "    Duration::from_secs(secs).min(max)"), some("2u64.pow(n)", "secs).min(max"));
        assert_eq!(at("let a = foo_min(x);", "let a = foo_max(x);"), some("foo_min", "foo_max"), "whole words, never letters");
        assert_eq!(at("naïve café", "naïve thé café"), some("", "thé "), "byte ranges stand on characters");
        assert_eq!(at("    x", "        x"), some("", "    "), "an indent");
        assert_eq!(at("old(a)", "new(b)"), None, "more changed than stayed");
        assert_eq!(
            at("a = first_long_name(and_another_one) + b_that_stays_as_it_was_before_all_this", "a = c + b_that_stays_as_it_was_before_all_this"),
            None,
            "too much went"
        );
        assert_eq!((at("", "x"), at("x", "")), (None, None));
    }

    /// For any two lines: the ranges are inside them, what is left of both is the same text, and
    /// no word is cut.
    #[test]
    fn fuzz_one_edit_leaves_the_same_text_on_both_sides() {
        const BITS: [&str; 9] = ["fn ", "wait", "(", ")", " ", "max_", "é", "日本", "\t"];
        let mut s = 0x5eed_u64;
        let mut below = |n: usize| {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((s >> 33) % n as u64) as usize
        };
        let mut found = 0;
        for case in 0..20_000 {
            let mut bits: Vec<&str> = (0..below(9)).map(|_| BITS[below(9)]).collect();
            let old = bits.concat();
            for _ in 0..below(3) {
                let at = below(bits.len() + 1);
                bits.insert(at, BITS[below(9)]);
            }
            if !bits.is_empty() && below(2) == 0 {
                bits.remove(below(bits.len()));
            }
            let new = bits.concat();
            let Some((x, y)) = one_edit(&old, &new) else { continue };
            found += 1;
            assert_eq!((&old[..x.start], &old[x.end..]), (&new[..y.start], &new[y.end..]), "case {case}: {old:?} {new:?}");
        }
        assert!(found > 5000, "{found}");
    }

    /// What the change is for stands between the file and the code, whole, in the text's ink.
    #[test]
    fn the_why_is_read_before_the_lines() {
        let mut b = sample();
        b.f.insert("why".into(), json!("A retry never waits longer than the client does, so none is **lost**."));
        let (t, g) = text(&b, 46, None);
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(&lines[1..3], ["    A retry never waits longer than the", "    client does, so none is lost."], "{t}");
        assert_eq!(lines[3], " 1   // the cap");
        assert_eq!(g.get(4, 1).unwrap().style.fg, Some(EVERFOREST.fg));
    }

    /// A run of changed rows that are not edits in one place reads as it was, then as it is, and
    /// the indentation every line has is left off. difftastic aligns an inserted line above the
    /// changed line it belongs with (seen 2026-12-17: `5 +`, `5 -`, `6 +`).
    #[test]
    fn a_run_of_changes_reads_as_it_was_then_as_it_is() {
        let row = |l: Option<u64>, r: Option<u64>, lt: Option<&str>, rt: Option<&str>| json!({"l": l, "r": r, "lt": lt, "rt": rt, "lc": lt.filter(|_| lt != rt).map(|_| json!([])), "rc": rt.filter(|_| lt != rt).map(|_| json!([]))});
        let b: Block = serde_json::from_value(json!({"type": "diff", "id": "d1", "path": "x.rs", "adds": 4, "dels": 2, "rows": [
            row(Some(3), Some(3), Some(""), Some("")),
            row(Some(4), Some(4), Some("  fn f() {"), Some("  fn f() {")),
            row(None, Some(5), None, Some("  let a = 1;")),
            row(Some(5), Some(6), Some("    old(a)"), Some("  new(b)")),
            row(Some(6), Some(7), Some("  }"), Some("  }")),
            row(None, Some(8), None, Some("  // added alone")),
            row(Some(7), Some(9), Some("  end"), Some("  end")),
            row(None, Some(10), None, Some("  x")),
            row(Some(8), None, Some("  gone"), None),
            row(Some(9), Some(11), Some(""), Some("")),
        ]}))
        .unwrap();
        let (t, _) = text(&b, 30, None);
        let lines: Vec<&str> = t.lines().skip(1).take(9).collect();
        assert_eq!(
            lines,
            [
                "  4   fn f() {",
                "    -   old(a)",
                "  5 + let a = 1;",
                "  6 + new(b)",
                "  7   }",
                "  8 + // added alone",
                "  9   end",
                "    - gone",
                " 10 + x"
            ],
            "no blank line at an end\n{t}"
        );
        assert_eq!(t.lines().count(), 11, "{t}");
    }

    /// The cap counts the lines it leaves out.
    #[test]
    fn a_long_diff_says_how_many_lines_it_left() {
        let new: Vec<String> = (0..60).map(|i| format!("let name_{i} = compute(first_argument, second_argument, {i});")).collect();
        let b = build("d1", &json!({"language": "Rust", "status": "created"}), &[], &new, "x.rs", 2);
        let (t, _) = text(&b, 46, None);
        assert!(t.contains(" 40 + let name_39") && !t.contains("name_40") && t.contains("… 20 more lines (focus to read)"), "{t}");
        assert!(!text(&b, 46, Some("d1")).0.contains("more line"));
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
    /// first diff board pictures, 2026-12-17; the lines here are a rewrite, so both are drawn). A blank between two changed spans joins them; the
    /// line's leading indent, its trailing blanks and a blank that has unchanged text on one
    /// side stay on the line's tint.
    #[test]
    fn changed_tokens_read_as_one_run_and_the_indent_and_unchanged_text_keep_the_line_tint() {
        let p = &EVERFOREST;
        let b: Block = serde_json::from_value(json!({"type": "diff", "id": "d1", "path": "x.rs", "adds": 1, "dels": 1, "rows": [
            {"l": 1, "r": 1, "lt": "old", "rt": "    let secs = 1 ", "lc": [], "rc": [[4, 7, "keyword"], [8, 12, "normal"], [15, 16, "normal"]]},
        ]}))
        .unwrap();
        let (t, g) = text(&b, 40, None);
        // the added line's text starts at x 5 on row 2
        let bg: Vec<Option<Rgb>> = (0..17).map(|i| g.get(5 + i, 2).unwrap().style.bg).collect();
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
            {"l": 2, "r": 2, "lt": "// old note", "rt": "// new text on it", "lc": [[3, 6, "comment"]], "rc": [[3, 6, "comment"]]},
        ]}))
        .unwrap();
        let (t, g) = text(&b, 40, None);
        let at = |x: u16, y: u16| g.get(x, y).unwrap().style;
        // text from x 5; row 1 unchanged, row 2 removed, row 3 added
        assert_eq!((at(5, 1).fg, at(5, 1).bg), (Some(p.grey0), Some(p.bg0)), "an unchanged comment is dim\n{t}");
        for (x, y, tint) in [(5, 2, p.bg_red), (8, 2, p.hl_red), (5, 3, p.bg_green), (8, 3, p.hl_green)] {
            let st = at(x, y);
            assert_eq!(st.bg, Some(tint), "cell {x},{y}\n{t}");
            let ink = st.fg.unwrap();
            assert!(contrast(ink, tint) >= 3.0, "comment ink {ink:?} on {tint:?} reads at {:.2}:1\n{t}", contrast(ink, tint));
        }
    }

    /// A line of code is one row at any width: past the room it ends in `…`, and no row follows.
    #[test]
    fn a_line_of_code_is_one_row() {
        let new = vec!["let total_seconds = std::time::compute(minutes) * 60; // a comment that runs on".to_string()];
        let b = build("d1", &json!({"language": "Rust", "status": "created"}), &[], &new, "x.rs", 2);
        let wide = text(&b, 100, None).0;
        assert!(wide.lines().nth(1).unwrap().ends_with("runs on"), "{wide}");
        let (t, _) = text(&b, 40, Some("d1"));
        assert_eq!(t.lines().count(), wide.lines().count(), "{t}");
        assert!(t.lines().nth(1).unwrap().ends_with('…'), "{t}");
    }

    /// Lines rewritten, at the width a pane has: what went stands beside what came, the lines
    /// nobody touched are drawn once, and nothing is cut. Where a side would be, all of the
    /// diff's runs read one under the other. A reason stands at the left of the code.
    #[test]
    fn rewritten_lines_stand_side_by_side_where_both_fit_whole() {
        let row = |l: Option<u64>, r: Option<u64>, lt: Option<&str>, rt: Option<&str>| json!({"l": l, "r": r, "lt": lt, "rt": rt, "lc": lt.filter(|_| lt != rt).map(|_| json!([])), "rc": rt.filter(|_| lt != rt).map(|_| json!([]))});
        let mut b: Block = serde_json::from_value(json!({"type": "diff", "id": "d1", "path": "x.rs", "adds": 1, "dels": 2, "rows": [
            row(Some(1), Some(1), Some("fn f() {"), Some("fn f() {")),
            row(Some(2), Some(2), Some("    for x in all.iter().rev() {"), Some("    all.into_iter().sum()")),
            row(Some(3), None, Some("        total += x;"), None),
            row(Some(4), Some(3), Some("}"), Some("}")),
        ]}))
        .unwrap();
        let (t, _) = text(&b, 200, None);
        let ls: Vec<&str> = t.lines().collect();
        assert_eq!(ls[1], " 1   fn f() {", "{t}");
        assert!(ls[2].starts_with("   -     for x in") && ls[2].ends_with("2 +     all.into_iter().sum()"), "{t}");
        assert_eq!((ls[3], ls[4]), ("   -         total += x;", " 3   }"), "{t}");
        let (t, _) = text(&b, 60, None);
        assert_eq!(t.lines().count(), ls.len() + 1, "stacked: a row more\n{t}");
        b.f.insert("why".into(), json!("One pass is enough."));
        let (t, _) = text(&b, 200, None);
        let first = t.lines().nth(1).unwrap();
        assert!(first.starts_with("    One pass is enough.") && first.ends_with("1   fn f() {"), "{t}");
        let (t, _) = text(&b, 60, None);
        assert_eq!(t.lines().nth(1).unwrap(), "    One pass is enough.", "no room beside: above\n{t}");
    }

    #[test]
    fn a_new_file_an_unchanged_one_and_a_plain_text_diff_all_draw() {
        let new: Vec<String> = vec!["a = 1".into(), "b = 2".into()];
        let created = build("d1", &json!({"language": "Python", "status": "created"}), &[], &new, "x.py", 2);
        let (t, _) = text(&created, 40, None);
        assert!(t.contains("+2 -0") && t.contains(" 1 + a = 1") && t.contains(" 2 + b = 2"), "{t}");
        let same = build("d1", &json!({"language": "Python", "status": "unchanged"}), &new, &new, "x.py", 2);
        assert!(text(&same, 40, None).0.contains("no changes"));
        let plain: Block = serde_json::from_value(
            json!({"type": "diff", "id": "d1", "path": "x.py", "text": "--- a/x.py\n+++ b/x.py\n@@ -1,2 +1,2 @@\n a = 1\n-b = 2\n+b = 3"}),
        )
        .unwrap();
        let (t, _) = text(&plain, 40, None);
        assert!(t.contains(" 1   a = 1\n 2 ~ b = 2 3"), "a hunk's header numbers its lines, and a pair in place is one edit: {t}");
    }
}
