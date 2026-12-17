//! sheet: the glyph and image sheet. One screen holding every symbol class vellum and margin
//! draw with, so a render of it in the real terminal (tools/shot) shows what that terminal, its
//! fonts and a multiplexer in between do to each class.
//!
//!     cargo run -p vellum --example sheet        # q quits
//!     cargo run -p vellum --example sheet -- --widths   # vellum's widths against the terminal's
//!     tools/shot -o sheet.png --size 100x38 -- target/debug/examples/sheet
//!
//! How to read a render:
//! - every row ends in a `│` drawn at the same column. vellum writes a row as one run and lets the
//!   terminal advance the cursor, so a glyph the terminal draws wider or narrower than vellum
//!   counted moves that row's `│` out of line: a width disagreement shows as a broken right edge;
//! - the image slots are framed with box drawing: a kitty placement that fills its frame exactly
//!   is scaled and placed as vellum asked;
//! - line 2 says what the terminal answered (kitty graphics probe, cell size) and names the last
//!   key or mouse event received, which is how a scripted input step proves it arrived.

use std::time::Instant;
use vellum::color::{gradient, Rgb, EVERFOREST};
use vellum::grid::Grid;
use vellum::image::{halfblocks, kitty_delete, kitty_place, kitty_probe, Image};
use vellum::input::{Event, Key, MouseKind, Parser};
use vellum::layout::Rect;
use vellum::plot::Braille;
use vellum::run::{self, App, Frame, Next, Screen};
use vellum::style::{Style, Underline};
use vellum::term::{self, Modes, Size, Terminal};

/// Label column width; content starts after it.
const LABEL: u16 = 13;
/// Image slot width in cells.
const SLOT: u16 = 24;

/// The Nerd Font icons margin's components and theme name (grep `\u{f` in crates/margin).
const ICONS: &[char] = &[
    '\u{f00c}',
    '\u{f057}',
    '\u{f058}',
    '\u{f059}',
    '\u{f05a}',
    '\u{f05e}',
    '\u{f071}',
    '\u{f10c}',
    '\u{f192}',
    '\u{f017}',
    '\u{f023}',
    '\u{f03e}',
    '\u{f04c}',
    '\u{f054}',
    '\u{f062}',
    '\u{f06c}',
    '\u{f06e}',
    '\u{f077}',
    '\u{f078}',
    '\u{f08d}',
    '\u{f0ae}',
    '\u{f0c1}',
    '\u{f0eb}',
    '\u{f0f3}',
    '\u{f120}',
    '\u{f15b}',
    '\u{f186}',
    '\u{f1d8}',
    '\u{f252}',
    '\u{f28d}',
    '\u{f417}',
    '\u{f440}',
    '\u{f007}',
    '\u{f06a9}',
];

struct Probe {
    kitty: bool,
    reply: String,
    cell: (u16, u16),
    cell_from: &'static str,
}

/// The same probe margin's pane sends (app.rs detect_kitty): cell size in pixels (`CSI 16 t`),
/// then a kitty graphics query followed by DA1. A kitty reply before the DA1 reply means images
/// will reach the screen.
fn probe(term: &mut Terminal, parser: &mut Parser, clock: &Instant) -> Probe {
    let _ = term.write(&format!("\x1b[16t{}", kitty_probe()));
    let start = Instant::now();
    let mut p = Probe { kitty: false, reply: "no reply".into(), cell: (0, 0), cell_from: "" };
    while start.elapsed().as_millis() < 700 {
        let Ok(polled) = term.poll(&[], 100) else { break };
        let mut done = false;
        for ev in parser.feed(&polled.input, clock.elapsed().as_secs_f64()) {
            match ev {
                Event::KittyReply(s) => {
                    p.kitty = s.contains("OK");
                    p.reply = s;
                }
                Event::PixelSize { kind: 6, h, w } => {
                    p.cell = (w, h);
                    p.cell_from = "CSI 16t";
                }
                Event::DeviceAttrs(_) => done = true,
                _ => {}
            }
        }
        if done {
            break;
        }
    }
    p
}

/// A 240×160 test card: a hue sweep over a checkerboard, a white border, both diagonals, and a
/// transparent disc at the right (the terminal's background shows through a correct placement).
fn test_card() -> Image {
    let (w, h) = (240u32, 160u32);
    let stops = [Rgb(230, 126, 128), Rgb(219, 188, 127), Rgb(167, 192, 128), Rgb(127, 187, 179), Rgb(214, 153, 182)];
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let c = gradient(&stops, x as f32 / (w - 1) as f32);
            let check = ((x / 16) + (y / 16)) % 2 == 0;
            let k = if y >= h / 2 && check { 0.45 } else { 1.0 };
            let mut px = [(c.0 as f32 * k) as u8, (c.1 as f32 * k) as u8, (c.2 as f32 * k) as u8, 255];
            let (dx, dy) = (x as i32 - 190, y as i32 - 44);
            if dx * dx + dy * dy < 28 * 28 {
                px = [0, 0, 0, 0];
            }
            let diag = (x as i32 * h as i32 - y as i32 * w as i32).abs() < w as i32
                || ((w - 1 - x) as i32 * h as i32 - y as i32 * w as i32).abs() < w as i32;
            if diag || x < 3 || y < 3 || x >= w - 3 || y >= h - 3 {
                px = [255, 255, 255, 255];
            }
            rgba.extend_from_slice(&px);
        }
    }
    Image::from_rgba(w, h, rgba)
}

struct Sheet {
    probe: Probe,
    last: String,
    card: Image,
    /// The kitty placement on screen: its image id and its slot.
    placed: Option<(u32, (u16, u16, u16, u16))>,
    quit: bool,
}

/// Where the kitty placement goes this frame: (x, y, cols, rows), 0-based cells.
type Slot = Option<(u16, u16, u16, u16)>;

impl Sheet {
    /// `sz`: the terminal's size, for the cell's pixels when the probe got no answer.
    fn draw(&self, g: &mut Grid, sz: Size) -> Slot {
        let p = &EVERFOREST;
        let ground = p.bg_dim;
        let base = Style::fg(p.fg).on(ground);
        let dim = Style::fg(p.grey1).on(ground);
        let area = g.area();
        g.fill(area, base);
        let edge = g.w.saturating_sub(1);
        let mut y = 0u16;

        // one row: the label, then content written as a single run, then the edge mark
        let row = |g: &mut Grid, y: &mut u16, label: &str, text: &str, st: Style| {
            g.put(1, *y, label, dim);
            let end = g.put_clipped(LABEL, *y, text, st, Rect::new(0, 0, edge, g.h));
            for x in end..edge {
                g.put(x, *y, " ", base);
            }
            g.put(edge, *y, "│", dim);
            *y += 1;
        };

        let x =
            vellum::parts::pill(&mut g.pen(ground, area), 1, y, " vellum glyph & image sheet ", vellum::parts::Pill { fill: p.green, ink: p.bg_dim });
        let zj = std::env::var("ZELLIJ").map(|_| "inside zellij").unwrap_or("no multiplexer");
        g.put(x + 1, y, &format!("grid {}x{} · {} · TERM={}", g.w, g.h, zj, std::env::var("TERM").unwrap_or_default()), dim);
        g.put(edge, y, "│", dim);
        y += 1;
        let cell = if self.probe.cell.0 > 0 {
            format!("cell {}x{} px ({})", self.probe.cell.0, self.probe.cell.1, self.probe.cell_from)
        } else if sz.px_w > 0 {
            format!("cell {}x{} px (winsize)", sz.px_w / sz.cols.max(1), sz.px_h / sz.rows.max(1))
        } else {
            "cell size unknown".into()
        };
        let kitty = format!("kitty graphics: {} ({})", if self.probe.kitty { "yes" } else { "no" }, self.probe.reply);
        row(g, &mut y, "terminal", &format!("{cell} · {kitty} · last input: {}", self.last), base);
        y += 1;

        row(g, &mut y, "box drawing", "┌─┬─┐ ┏━┳━┓ ╔═╦═╗ ╭─┬─╮ ┍┯┑ ┎┰┒ ╒╤╕ ╓╥╖  ╱╲ ╳  ┄┄┄ ┈┈┈ ╌╌╌ ┅┅┅ ┉┉┉ ╍╍╍", base);
        row(g, &mut y, "", "├─┼─┤ ┣━╋━┫ ╠═╬═╣ ├─┼─┤ ┝┿┥ ┠╂┨ ╞╪╡ ╟╫╢  ╲╱ ╳  ┆ ┊ ╎ ┇ ┋ ╏ ╴╵╶╷ ╸╹╺╻ ╼╽╾╿", base);
        row(g, &mut y, "", "└─┴─┘ ┗━┻━┛ ╚═╩═╝ ╰─┴─╯ ┕┷┙ ┖┸┚ ╘╧╛ ╙╨╜  ──────━━━━━━══════ (joined runs)", base);
        row(g, &mut y, "blocks", "▁▂▃▄▅▆▇█ ▏▎▍▌▋▊▉█ ▀▄▌▐ ░▒▓█ ▖▗▘▙▚▛▜▝▞▟ ▔▕  ████████▓▓▓▓▒▒▒▒░░░░ (joined)", Style::fg(p.aqua).on(ground));
        let sext: String = (0x1FB00u32..=0x1FB3B).filter_map(char::from_u32).collect();
        row(g, &mut y, "sextants", &sext, Style::fg(p.blue).on(ground));
        let wedge: String = (0x1FB3Cu32..=0x1FB6F).filter_map(char::from_u32).collect();
        row(g, &mut y, "wedges", &wedge, Style::fg(p.blue).on(ground));
        let oct: String = (0x1CD00u32..=0x1CD4F).filter_map(char::from_u32).collect();
        row(g, &mut y, "octants", &oct, Style::fg(p.blue).on(ground));
        row(g, &mut y, "braille", "⠀⠁⠃⠇⡇⣇⣧⣷⣿ ⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏ ⣀⣤⣶⣿⣶⣤⣀ ⡀⡄⡆⡇ (a canvas below: sine, axes, filled box)", Style::fg(p.purple).on(ground));

        // a braille canvas three rows tall
        let cw = 60u16.min(edge.saturating_sub(LABEL));
        let mut b = Braille::new(cw, 3);
        let (dw, dh) = (b.dot_w(), b.dot_h());
        let mut prev: Option<(i32, i32)> = None;
        for dx in 0..dw - 30 {
            let t = dx as f32 / (dw - 30) as f32;
            let dy = ((1.0 - (t * std::f32::consts::TAU * 2.0).sin()) * 0.5 * (dh - 1) as f32).round() as i32;
            if let Some((px, py)) = prev {
                b.line(px, py, dx, dy, p.yellow);
            }
            prev = Some((dx, dy));
        }
        b.fill_rect(dw - 24, 2, dw - 4, dh - 3, p.orange);
        for i in 0..3 {
            g.put(edge, y + i, "│", dim);
        }
        b.draw(&mut g.pen(ground, area), LABEL, y);
        y += 3;

        let spaced: String = ICONS.iter().flat_map(|c| [*c, ' ']).collect();
        row(g, &mut y, "nerd icons", &spaced, Style::fg(p.green).on(ground));
        let tight: String = ICONS.iter().collect();
        row(g, &mut y, "  no gaps", &format!("{tight}  x\u{f00c}x\u{f071}x\u{f0f3}x"), Style::fg(p.green).on(ground));
        g.put(1, y, "powerline", dim);
        let mut px = LABEL;
        for (l, r) in [('\u{e0b6}', '\u{e0b4}'), ('\u{e0b2}', '\u{e0b0}'), ('\u{e0ba}', '\u{e0b8}'), ('\u{e0be}', '\u{e0bc}')] {
            px = g.put(px, y, &l.to_string(), Style::fg(p.blue).on(ground));
            px = g.put(px, y, " cap ", Style::fg(p.bg_dim).on(p.blue).bold());
            px = g.put(px, y, &r.to_string(), Style::fg(p.blue).on(ground)) + 1;
        }
        g.put(px, y, "thin \u{e0b1} \u{e0b3} \u{e0b5} \u{e0b7} \u{e0b9} \u{e0bb}", base);
        g.put(edge, y, "│", dim);
        y += 1;

        row(g, &mut y, "emoji", "😀 🚀 ✅ 🔥 🎉 👍🏽 👩‍💻 🇯🇵 ⚠️ ❤️ ☑️ 1️⃣  |😀|🚀|👍🏽|👩‍💻|🇯🇵|⚠️|", base);
        row(g, &mut y, "  text form", "⚠ ❤ ✔ ✘ ☑ ★ ☆ ● ○ ◆ ▲ ▼ ◗ ▮ ♥ ♣ ♠ ✚ → ← ↑ ↓ ⇒ ≤ ≥ ≠ ± × ÷ ∞ … · •", base);
        // the default badge glyphs as a badge draws them: the glyph, a no-break space (so the
        // terminal keeps the glyph in its one cell), a name. A `�` here is a glyph with no face
        // in the pinned fonts; `default_badge_glyphs_have_a_face_in_the_pinned_fonts` holds that.
        let badges: String = vellum::widgets::WHO_GLYPHS.iter().map(|b| format!("{b}{}ana ", vellum::widgets::SYMBOL_SPACE)).collect();
        row(g, &mut y, "  badges", &badges, Style::fg(p.aqua).on(ground));
        row(g, &mut y, "wide cjk", "日本語のテキスト 中文字符 한국어 텍스트 ｱｲｳ Ａ１ |日|本|語|  12345678 = 日本語字", base);
        row(
            g,
            &mut y,
            "combining",
            "e\u{301} a\u{310} n\u{308} e\u{323}\u{302} o\u{304}\u{301} x\u{336} |a\u{310}|e\u{323}\u{302}|  กำ ที่ कि  ñ ü ç (precomposed)",
            base,
        );
        // clusters of two spacing characters: a base and a spacing vowel, a conjunct, a mark
        // before its base, flags. The terminal gives each two cells, and so does vellum.
        row(g, &mut y, "clusters", "กำ น้ำ ກຳ कि की कः क्ष কি கொ കി កា ကြ \u{600}1 |กำ|कि|क्ष|🇯🇵|🇺🇸|  co\u{ad}op (soft hyphen stripped)", base);
        // the same kind, where Zellij 0.46 reports another cursor advance than Ghostty (`sheet
        // --widths` under each). Drawn through Zellij the row still ends in line (shot
        // 2026-12-15): Ghostty places the glyphs either way.
        row(g, &mut y, "  by host", "🇯 কা கா കാ क्षि क्ष्म ｶﾞ  (zellij's cursor counts these otherwise; the edge holds)", base);

        g.put(1, y, "styles", dim);
        let mut sx = LABEL;
        for (t, st) in [
            ("bold", base.bold()),
            ("italic", base.italic()),
            ("bold italic", base.bold().italic()),
            ("dim", base.dim()),
            ("strike", base.strike()),
            ("reverse", Style { reverse: true, ..base }),
            ("plain", base),
        ] {
            sx = g.put(sx, y, t, st) + 2;
        }
        let link = g.link("https://example.com/vellum");
        g.put(sx, y, "hyperlink", Style { link, ..base.underline(Underline::Single, None) });
        g.put(edge, y, "│", dim);
        y += 1;
        g.put(1, y, "underlines", dim);
        let mut sx = LABEL;
        for (t, u, c) in [
            ("single", Underline::Single, None),
            ("curly red", Underline::Curly, Some(p.red)),
            ("dotted aqua", Underline::Dotted, Some(p.aqua)),
            ("dashed yellow", Underline::Dashed, Some(p.yellow)),
            ("curly, own colour", Underline::Curly, None),
        ] {
            sx = g.put(sx, y, t, base.underline(u, c)) + 2;
        }
        g.put(edge, y, "│", dim);
        y += 1;

        // 24-bit colour: one cell per step, then the same sweep at half-cell resolution
        let stops = [p.red, p.yellow, p.green, p.blue, p.purple];
        let gw = 64u16.min(edge.saturating_sub(LABEL + 1));
        g.put(1, y, "24-bit", dim);
        g.put(1, y + 1, "  halves", dim);
        for i in 0..gw {
            let c = gradient(&stops, i as f32 / (gw - 1).max(1) as f32);
            g.put(LABEL + i, y, " ", Style::fg(p.bg_dim).on(c));
            let c2 = gradient(&stops, (i as f32 + 0.5) / gw as f32);
            g.put(LABEL + i, y + 1, "▌", Style::fg(c).on(c2));
        }
        g.put(edge, y, "│", dim);
        g.put(edge, y + 1, "│", dim);
        y += 2;

        // images: a kitty placement and the halfblock fallback, each in a frame its size
        let cell = if self.probe.cell.0 > 0 {
            self.probe.cell
        } else if sz.px_w > 0 {
            (sz.px_w / sz.cols.max(1), sz.px_h / sz.rows.max(1))
        } else {
            (10, 20)
        };
        let rows = self.card.rows_for(SLOT, cell.0, cell.1);
        g.put(1, y, "image", dim);
        let frame = |g: &mut Grid, x: u16, y: u16, title: &str| {
            let line = Style::fg(p.grey1).on(ground);
            g.put(x, y, &format!("┌{}┐", "─".repeat(SLOT as usize)), line);
            g.put(x + 2, y, &format!(" {title} "), dim);
            for r in 0..rows {
                g.put(x, y + 1 + r, "│", line);
                g.put(x + SLOT + 1, y + 1 + r, "│", line);
            }
            g.put(x, y + 1 + rows, &format!("└{}┘", "─".repeat(SLOT as usize)), line);
        };
        let (ax, bx) = (LABEL, LABEL + SLOT + 4);
        frame(g, ax, y, if self.probe.kitty { "kitty graphics" } else { "kitty: not offered" });
        frame(g, bx, y, "halfblocks");
        halfblocks(g, &self.card, Rect::new(bx + 1, y + 1, SLOT, rows), ground, g.area());
        let note = bx + SLOT + 4;
        for (i, t) in [
            "one 240x160 card in both:",
            "hue sweep, checker below,",
            "white border, 2 diagonals,",
            "a transparent disc. kitty",
            "must fill its frame.",
        ]
        .iter()
        .enumerate()
        {
            g.put(note, y + 1 + i as u16, t, dim);
        }
        for r in 0..rows + 2 {
            g.put(edge, y + r, "│", dim);
        }
        let slot = (self.probe.kitty && y + 1 + rows < g.h).then_some((ax + 1, y + 1, SLOT, rows));
        if !self.probe.kitty {
            g.put(ax + 2, y + 1 + rows / 2, "no image: probe failed", Style::fg(p.red).on(ground));
        }
        y += rows + 2;
        g.put(1, y, "q quits · any key or click shows on line 2", dim);
        g.put(edge, y, "│", dim);
        slot
    }
}

fn describe(ev: &Event) -> Option<String> {
    Some(match ev {
        Event::Key(k, m) => {
            let mut s = String::new();
            if m.ctrl {
                s += "ctrl+";
            }
            if m.alt {
                s += "alt+";
            }
            if m.shift {
                s += "shift+";
            }
            match k {
                Key::Char(c) => format!("key {s}{c}"),
                k => format!("key {s}{k:?}"),
            }
        }
        Event::Mouse { kind: MouseKind::Press(b), x, y, .. } => format!("press {b} at {x},{y}"),
        Event::Mouse { kind: MouseKind::WheelUp, x, y, .. } => format!("wheel up at {x},{y}"),
        Event::Mouse { kind: MouseKind::WheelDown, x, y, .. } => format!("wheel down at {x},{y}"),
        Event::Paste(s) => format!("paste {s:?}"),
        _ => return None,
    })
}

/// Graphemes whose width terminals and libraries disagree about, with what each one is.
const WIDTH_SAMPLES: &[(&str, &str)] = &[
    ("a", "ascii"),
    ("\u{e9}", "e acute, precomposed"),
    ("e\u{301}", "e + combining acute"),
    ("a\u{310}", "a + candrabindu"),
    ("x\u{336}", "x + stroke overlay"),
    ("\u{65e5}", "cjk ideograph"),
    ("\u{ff71}", "halfwidth katakana"),
    ("\u{ff21}", "fullwidth latin"),
    ("\u{1112}\u{1161}\u{11ab}", "hangul jamo"),
    ("\u{1f600}", "emoji"),
    ("\u{2705}", "emoji"),
    ("\u{1f44d}\u{1f3fd}", "emoji + skin tone"),
    ("\u{1f469}\u{200d}\u{1f4bb}", "emoji zwj sequence"),
    ("\u{1f1ef}\u{1f1f5}", "flag"),
    ("\u{26a0}", "warning sign"),
    ("\u{26a0}\u{fe0f}", "warning sign + VS16"),
    ("\u{2764}\u{fe0f}", "heart + VS16"),
    ("\u{2764}\u{fe0e}", "heart + VS15"),
    ("1\u{fe0f}\u{20e3}", "keycap sequence"),
    ("\u{2611}\u{fe0f}", "ballot + VS16"),
    ("\u{e01}\u{e33}", "thai + sara am"),
    ("\u{e17}\u{e35}\u{e48}", "thai + vowel + tone"),
    ("\u{915}\u{93f}", "devanagari + vowel"),
    ("\u{915}\u{94d}\u{937}", "devanagari conjunct"),
    ("\u{f00c}", "nerd icon"),
    ("\u{f06a9}", "nerd icon"),
    ("\u{e0b6}", "powerline cap"),
    ("\u{2500}", "box drawing"),
    ("\u{28ff}", "braille"),
    ("\u{1fb00}", "sextant"),
    ("\u{1cd00}", "octant"),
    ("\u{2192}", "arrow"),
    ("\u{2026}", "ellipsis"),
    ("\u{b7}", "middle dot"),
    ("\u{25cf}", "black circle"),
    ("\u{2605}", "black star"),
    ("\u{25ae}", "black vertical rectangle"),
    ("\u{2b50}", "star emoji"),
    ("\u{a0}", "no-break space"),
    ("\u{ad}", "soft hyphen"),
    ("\u{200b}", "zero width space"),
    // clusters of more than one spacing character: the cases `text::grapheme_width`'s rule
    // was measured against
    ("\u{1f1fa}\u{1f1f8}", "flag"),
    ("\u{1f1ef}", "lone regional indicator"),
    ("\u{1f3f4}\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}", "tag flag"),
    ("\u{1f3f3}\u{fe0f}\u{200d}\u{1f308}", "flag zwj sequence"),
    ("\u{2764}\u{fe0f}\u{200d}\u{1f525}", "heart zwj sequence"),
    ("\u{1f600}\u{fe0e}", "emoji + VS15"),
    ("\u{1f600}\u{200d}", "emoji + dangling zwj"),
    ("a\u{200d}", "a + zwj"),
    ("1\u{fe0f}", "digit + VS16"),
    ("#\u{20e3}", "hash + keycap"),
    ("\u{e19}\u{e49}\u{e33}", "thai + tone + sara am"),
    ("\u{e81}\u{eb3}", "lao + am"),
    ("\u{915}\u{93e}", "devanagari + aa"),
    ("\u{915}\u{940}", "devanagari + ii"),
    ("\u{915}\u{94b}", "devanagari + o"),
    ("\u{915}\u{902}", "devanagari + anusvara"),
    ("\u{915}\u{903}", "devanagari + visarga"),
    ("\u{915}\u{94d}\u{937}\u{93f}", "devanagari conjunct + vowel"),
    ("\u{915}\u{94d}\u{937}\u{94d}\u{92e}", "devanagari 3 consonants"),
    ("\u{915}\u{94d}", "devanagari + virama"),
    ("\u{995}\u{9bf}", "bengali + i"),
    ("\u{995}\u{9be}", "bengali + aa"),
    ("\u{995}\u{9cb}", "bengali + o"),
    ("\u{b95}\u{bbf}", "tamil + i"),
    ("\u{b95}\u{bca}", "tamil + o"),
    ("\u{d15}\u{d3f}", "malayalam + i"),
    ("\u{d9a}\u{dd2}", "sinhala + i"),
    ("\u{1780}\u{17b6}", "khmer + aa"),
    ("\u{1000}\u{102c}", "myanmar + aa"),
    ("\u{1000}\u{103c}", "myanmar + medial ra"),
    ("\u{f40}\u{f72}", "tibetan + i"),
    ("\u{628}\u{64e}", "arabic + fatha"),
    ("\u{600}1", "arabic number sign + digit"),
    ("\u{5e9}\u{5b8}\u{5c1}", "hebrew + points"),
    ("\u{ff76}\u{ff9e}", "halfwidth ka + dakuten"),
    ("\u{304b}\u{3099}", "hiragana + dakuten"),
    ("\u{65e5}\u{fe00}", "cjk + VS1"),
    ("\u{ac00}\u{11a8}", "hangul lv + t"),
    ("a\u{300}\u{301}\u{302}", "a + 3 marks"),
];

/// `sheet --widths`: ask the terminal how far each sample moves the cursor (write it at column
/// 1, read the position back with `CSI 6 n`) and set that beside vellum's own count. vellum
/// writes a row as one run and trusts its count, so every DIFF line is a grapheme that shifts
/// the rest of its row in this terminal.
///
/// `sheet --widths 915+93F 1F1EF` measures the clusters named (hex codepoints joined by `+`)
/// in place of the built-in samples: how to ask the terminal about a cluster before changing
/// `text::grapheme_width`.
fn widths(term: &mut Terminal, asked: &[String]) -> std::io::Result<()> {
    let hex = |a: &String| a.split('+').filter_map(|h| u32::from_str_radix(h, 16).ok().and_then(char::from_u32)).collect::<String>();
    let samples: Vec<(String, &str)> = if asked.is_empty() {
        WIDTH_SAMPLES.iter().map(|(s, what)| (s.to_string(), *what)).collect()
    } else {
        asked.iter().map(|a| (hex(a), "asked")).collect()
    };
    let mut measured = Vec::new();
    for (s, _) in &samples {
        term.write(&format!("\x1b[1;1H\x1b[2K{}\x1b[6n", vellum::text::clean(s)))?;
        let mut buf: Vec<u8> = Vec::new();
        let start = Instant::now();
        let mut col = None;
        while col.is_none() && start.elapsed().as_millis() < 1000 {
            buf.extend_from_slice(&term.poll(&[], 100)?.input);
            // the reply is ESC [ row ; col R
            if let Some(end) = buf.iter().position(|b| *b == b'R') {
                let body = String::from_utf8_lossy(&buf[..end]).into_owned();
                col = body.rsplit(';').next().and_then(|c| c.parse::<usize>().ok());
            }
        }
        measured.push(col.map(|c| c - 1));
    }
    let mut out = String::from("\x1b[H\x1b[2J");
    let diffs = samples.iter().zip(&measured).filter(|((s, _), m)| **m != Some(vellum::text::width(s))).count();
    out += &format!("cells per grapheme: v = vellum's count, t = the terminal's cursor advance (CSI 6n); {} of {} differ\r\n", diffs, samples.len());
    let half = samples.len().div_ceil(2);
    for (i, ((s, what), m)) in samples.iter().zip(&measured).enumerate() {
        let v = vellum::text::width(s);
        let t = m.map(|c| c.to_string()).unwrap_or("?".into());
        let mark = if *m == Some(v) { "\x1b[32mok  \x1b[0m" } else { "\x1b[1;31mDIFF\x1b[0m" };
        let (row, x) = (2 + i % half, 1 + (i / half) * 50);
        let code: Vec<String> = s.chars().map(|c| format!("{:X}", c as u32)).collect();
        // the sample goes last on its line, so a wrong width moves nothing after it
        out += &format!("\x1b[{row};{x}H{mark} v{v} t{t} {:<32.32}", format!("{what} {}", code.join("+")));
        out += &format!("\x1b[{row};{}H{}", x + 44, vellum::text::clean(s));
    }
    out += &format!("\x1b[{};1Hq quits", half + 3);
    term.write(&out)?;
    loop {
        let typed = term.poll(&[], 250)?.input;
        if term::terminated() || typed.contains(&b'q') || typed.contains(&3) {
            return Ok(());
        }
    }
}

/// The sheet on vellum's run loop: a frame per key, click or resize, and no wake of its own, so
/// an idle sheet uses no CPU, which is the settle signal tools/shot waits for.
impl App for Sheet {
    type End = ();

    fn frame(&mut self, _now: f64, screen: &Screen) -> Frame {
        let sz = screen.size();
        let mut grid = Grid::new(sz.cols, sz.rows);
        let slot = self.draw(&mut grid, sz);
        // the image goes out after the cells, at its slot's pixel size, and only when the slot
        // moved or the screen is redrawn whole (a full redraw clears kitty placements)
        let mut after = String::new();
        if screen.shown().is_none() || self.placed.map(|(_, s)| Some(s)) != Some(slot) {
            if let Some((id, _)) = self.placed.take() {
                after.push_str(&kitty_delete(id));
            }
            if let Some((x, y, cols, rows)) = slot {
                let cell = if self.probe.cell.0 > 0 { self.probe.cell } else { (sz.px_w / sz.cols.max(1), sz.px_h / sz.rows.max(1)) };
                let f = self.card.fit(cols as u32 * cell.0.max(1) as u32, rows as u32 * cell.1.max(1) as u32);
                after.push_str(&format!("\x1b[{};{}H", y + 1, x + 1));
                after.push_str(&kitty_place(&f, cols, rows));
                self.placed = Some((f.id, (x, y, cols, rows)));
            }
        }
        Frame { grid, after, pictures: Vec::new() }
    }

    fn next(&mut self, _now: f64, _screen: &mut Screen) -> Next<()> {
        if self.quit {
            Next::End(())
        } else {
            Next::Sleep(Default::default())
        }
    }

    fn input(&mut self, event: Event, _now: f64, _screen: &mut Screen) {
        if matches!(event, Event::Key(Key::Char('q'), _)) || matches!(event, Event::Key(Key::Char('c'), m) if m.ctrl) {
            self.quit = true;
        }
        if let Some(d) = describe(&event) {
            self.last = d;
        }
    }
}

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--widths") {
        let mut term = Terminal::enter(Modes::default())?;
        return widths(&mut term, &args[1..]);
    }
    let mut term = Terminal::enter(Modes { mouse: true, kitty_keys: true, ..Default::default() })?;
    let mut parser = Parser::new();
    let clock = Instant::now();
    let mut sheet = Sheet { probe: probe(&mut term, &mut parser, &clock), last: "none yet".into(), card: test_card(), placed: None, quit: false };
    run::run(&mut term, parser, &mut sheet, || clock.elapsed().as_secs_f64())?;
    if let Some((id, _)) = sheet.placed {
        let _ = term.write(&kitty_delete(id));
    }
    Ok(())
}
