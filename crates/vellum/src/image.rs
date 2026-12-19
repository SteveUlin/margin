//! Images: kitty graphics placed at the cursor, and a halfblock fallback drawn into cells.
//!
//! Two ways to the terminal. A picture an app shows once, in one place, goes with
//! [`kitty_place`] and comes down with [`kitty_delete`]. Pictures that live across frames
//! and change, move and get cut by a scrolling window (a plot's body in pixels, a PNG in a
//! document that scrolls) go through a [`Layer`]: it is handed every [`Placed`] picture of
//! the frame, and it sends pixels only when the terminal lacks them, an 80-byte placement for
//! a move, and a delete for one that left. The run loop keeps one for the pictures an app
//! returns with its frame (`run::Frame::pictures`, each a [`Shown`]). [`Reported`] collects
//! what the terminal said it can do.
//!
//! Zellij 0.45 implements the kitty protocol itself: it stores an image per pane and re-emits it to
//! the host terminal (ran on 0.45.1). It refuses unicode placeholders and shared memory, so the one
//! path is direct transmission placed at the cursor with `C=1` (cursor stays put). The image's
//! content hash is its kitty id, so an unchanged image is never sent twice; two places that show
//! the same image therefore share an id, and sending it again takes the other place's picture
//! down (ran 2026-12-17, under Zellij and bare). A [`Layer`] gives each key an id of its own.

use crate::color::Rgb;
use crate::grid::{Grid, Sym};
use crate::input::Event;
use crate::layout::Rect;
use crate::parts;
use crate::pen::Pen;
use crate::style::Style;
use std::fmt::Write;
use std::path::Path;
use std::rc::Rc;

#[derive(Clone, Debug)]
pub struct Image {
    pub w: u32,
    pub h: u32,
    /// RGBA8, row-major.
    pub rgba: Vec<u8>,
    /// Content hash; doubles as the kitty image id (never 0).
    pub id: u32,
}

impl Image {
    pub fn load_png(path: &Path) -> Result<Image, String> {
        let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut dec = png::Decoder::new(std::io::BufReader::new(f));
        dec.set_transformations(png::Transformations::normalize_to_color8());
        let mut r = dec.read_info().map_err(|e| e.to_string())?;
        let mut buf = vec![0; r.output_buffer_size()];
        let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
        let px = (info.width * info.height) as usize;
        let rgba = match info.color_type {
            png::ColorType::Rgba => buf[..px * 4].to_vec(),
            png::ColorType::Rgb => buf[..px * 3].chunks(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
            png::ColorType::GrayscaleAlpha => buf[..px * 2].chunks(2).flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
            png::ColorType::Grayscale => buf[..px].iter().flat_map(|&g| [g, g, g, 255]).collect(),
            png::ColorType::Indexed => return Err("indexed png not expanded".into()),
        };
        Ok(Image::from_rgba(info.width, info.height, rgba))
    }

    pub fn from_rgba(w: u32, h: u32, rgba: Vec<u8>) -> Image {
        Image { w, h, id: content_id(w, h, &rgba), rgba }
    }

    /// Rows a `cols`-wide slot needs to keep the aspect ratio, given the cell's pixel size.
    pub fn rows_for(&self, cols: u16, cell_w: u16, cell_h: u16) -> u16 {
        let px_w = cols as f32 * cell_w as f32;
        let px_h = px_w * self.h as f32 / self.w.max(1) as f32;
        ((px_h / cell_h as f32).round() as u16).max(1)
    }

    /// A box-filtered copy no larger than `w`×`h` that keeps the aspect ratio (never upscaled).
    /// Sending an image at its slot's pixel size, not its source size, is what keeps a placement
    /// cheap: an 818×335 PNG is 1.5 MB of base64 at full size.
    pub fn fit(&self, w: u32, h: u32) -> Image {
        let k = (w as f32 / self.w.max(1) as f32).min(h as f32 / self.h.max(1) as f32);
        if k >= 1.0 {
            return self.clone();
        }
        let (nw, nh) = (((self.w as f32 * k).round() as u32).max(1), ((self.h as f32 * k).round() as u32).max(1));
        let (sx, sy) = (self.w as f32 / nw as f32, self.h as f32 / nh as f32);
        let mut rgba = Vec::with_capacity((nw * nh * 4) as usize);
        for y in 0..nh {
            for x in 0..nw {
                let (x0, y0) = (x as f32 * sx, y as f32 * sy);
                rgba.extend_from_slice(&self.area_rgba(x0, y0, x0 + sx, y0 + sy));
            }
        }
        Image::from_rgba(nw, nh, rgba)
    }

    /// Average of a pixel rectangle, alpha kept (premultiplied while summing, so transparent
    /// pixels don't darken the edges).
    fn area_rgba(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> [u8; 4] {
        let (xa, ya) = (x0.floor() as u32, y0.floor() as u32);
        let (xb, yb) = ((x1.ceil() as u32).max(xa + 1), (y1.ceil() as u32).max(ya + 1));
        let (mut r, mut g, mut b, mut a, mut n) = (0f32, 0f32, 0f32, 0f32, 0f32);
        for y in ya..yb {
            for x in xa..xb {
                let p = self.px(x, y);
                let al = p[3] as f32;
                r += p[0] as f32 * al;
                g += p[1] as f32 * al;
                b += p[2] as f32 * al;
                a += al;
                n += 1.0;
            }
        }
        if a == 0.0 {
            return [0, 0, 0, 0];
        }
        [(r / a) as u8, (g / a) as u8, (b / a) as u8, (a / n) as u8]
    }

    /// The pixel at (x, y), the nearest one when that is past an edge. A pixel the buffer does
    /// not hold (an empty image, a buffer shorter than `w`×`h`) is transparent.
    fn px(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y.min(self.h.saturating_sub(1)) as usize * self.w as usize + x.min(self.w.saturating_sub(1)) as usize) * 4;
        match self.rgba.get(i..i + 4) {
            Some(p) if self.w > 0 && self.h > 0 => [p[0], p[1], p[2], p[3]],
            _ => [0, 0, 0, 0],
        }
    }

    /// Average colour of a pixel rectangle, alpha-blended over `bg`.
    fn area(&self, x0: f32, y0: f32, x1: f32, y1: f32, bg: Rgb) -> Rgb {
        let (xa, ya) = (x0.floor() as u32, y0.floor() as u32);
        let (xb, yb) = ((x1.ceil() as u32).max(xa + 1), (y1.ceil() as u32).max(ya + 1));
        let (mut r, mut g, mut b, mut n) = (0f32, 0f32, 0f32, 0f32);
        for y in ya..yb {
            for x in xa..xb {
                let p = self.px(x, y);
                let a = p[3] as f32 / 255.0;
                r += p[0] as f32 * a + bg.0 as f32 * (1.0 - a);
                g += p[1] as f32 * a + bg.1 as f32 * (1.0 - a);
                b += p[2] as f32 * a + bg.2 as f32 * (1.0 - a);
                n += 1.0;
            }
        }
        Rgb((r / n) as u8, (g / n) as u8, (b / n) as u8)
    }
}

/// A hash of an image's size and pixels, in 1..2^31. It takes the pixels eight bytes a step
/// (rotate, xor, multiply): a plot's picture is hashed on every draw, and a byte a step took
/// as long as drawing it (0.5 ms for 870x162 px, ran 2026-12-15).
fn content_id(w: u32, h: u32, rgba: &[u8]) -> u32 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mix = |hash: u64, word: u64| (hash.rotate_left(5) ^ word).wrapping_mul(K);
    let mut hash = mix(mix(0, w as u64), h as u64);
    let (words, rest) = rgba.as_chunks::<8>();
    hash = words.iter().fold(hash, |hash, word| mix(hash, u64::from_le_bytes(*word)));
    hash = rest.iter().fold(hash, |hash, b| mix(hash, *b as u64));
    (((hash >> 32) ^ hash) as u32 & 0x7fff_ffff).max(1)
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        s.push(B64[(n >> 18) as usize & 63] as char);
        s.push(B64[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    s
}

/// Transmit and place an image at the cursor in a `cols`×`rows` cell rectangle. Chunked at 4096
/// base64 bytes as the protocol requires; `q=2` silences replies; `C=1` leaves the cursor still.
pub fn kitty_place(img: &Image, cols: u16, rows: u16) -> String {
    let data = base64(&img.rgba);
    let bytes = data.as_bytes();
    let mut out = String::new();
    let chunks: Vec<&[u8]> = bytes.chunks(4096).collect();
    for (i, ch) in chunks.iter().enumerate() {
        let more = (i + 1 < chunks.len()) as u8;
        if i == 0 {
            let _ = write!(out, "\x1b_Ga=T,q=2,f=32,t=d,i={},s={},v={},c={},r={},C=1,m={};", img.id, img.w, img.h, cols, rows, more);
        } else {
            let _ = write!(out, "\x1b_Gm={more};");
        }
        out.push_str(std::str::from_utf8(ch).unwrap());
        out.push_str("\x1b\\");
    }
    out
}

/// Delete an image and its placements.
pub fn kitty_delete(id: u32) -> String {
    format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

/// Ask whether the terminal speaks kitty graphics, followed by DA1. A kitty reply that arrives
/// before the DA1 reply means images will reach the screen; DA1 alone means they won't.
pub fn kitty_probe() -> &'static str {
    "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c"
}

/// The fallback: each cell shows two pixels stacked, as the upper-half block `▀` with the top colour
/// as foreground and the bottom as background. It draws the image and nothing else: the caller
/// says it is a fallback with [`fallback_tag`], on a row of its own choosing.
/// The image fills `slot`; only the cells of it inside `clip` (and on the grid) are drawn, so a
/// narrow clip cuts the image and does not rescale it. An image with no pixels draws as `bg`.
pub fn halfblocks(g: &mut Grid, img: &Image, slot: Rect, bg: Rgb, clip: Rect) {
    let sx = img.w as f32 / slot.w.max(1) as f32;
    let sy = img.h as f32 / (slot.h.max(1) as f32 * 2.0);
    let seen = slot.intersect(clip).intersect(g.area());
    for y in seen.y..seen.bottom() {
        for x in seen.x..seen.right() {
            let (x0, y0) = ((x - slot.x) as f32 * sx, (y - slot.y) as f32 * 2.0 * sy);
            let top = img.area(x0, y0, x0 + sx, y0 + sy, bg);
            let bot = img.area(x0, y0 + sy, x0 + sx, y0 + 2.0 * sy, bg);
            g.put(x, y, "▀", Style::fg(top).on(bot));
        }
    }
}

/// The tag that says an image is the halfblock fallback and not the picture itself: a dim
/// `image: blocks` pill ([`parts::tag`]) at (x, y), in `ink`. Blocky colours with no word beside
/// them read as a broken image, so whoever draws [`halfblocks`] draws this on a row beside it.
/// It gives way whole, never cut: with no room for the words it is `blocks`, and with no room
/// for that it is nothing. Returns the x after it (`x` when nothing was drawn).
pub fn fallback_tag(pen: &mut Pen, x: u16, y: u16, ink: Rgb) -> u16 {
    let room = if y >= pen.clip.y && y < pen.clip.bottom() && x >= pen.clip.x { pen.clip.right().saturating_sub(x) as usize } else { 0 };
    match ["image: blocks", "blocks"].into_iter().find(|t| crate::text::width(t) + 2 <= room) {
        Some(text) => parts::tag(pen, x, y, text, ink),
        None => x,
    }
}

// ---------------------------------------------------------------------------------------------
// pictures an app draws itself: stable ids, sent only when they change

/// What the terminal said about itself when asked ([`kitty_probe`] after `CSI 16 t`). The
/// default is a terminal that said nothing: no graphics, no cell size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reported {
    /// It answered the kitty graphics query with OK.
    pub graphics: bool,
    /// A cell's size in pixels, (width, height); (0, 0) when it did not say.
    pub cell: (u16, u16),
}

impl Reported {
    /// Take in one of the terminal's replies to `CSI 16 t` and [`kitty_probe`]. True once the
    /// last of them (the device attributes) has come: nothing more will.
    pub fn hear(&mut self, reply: &Event) -> bool {
        match reply {
            Event::KittyReply(s) => self.graphics = s.contains("OK"),
            Event::PixelSize { kind: 6, h, w } => self.cell = (*w, *h),
            Event::DeviceAttrs(_) => return true,
            _ => {}
        }
        false
    }
}

/// A picture a component drew in place of cells, in the coordinates of the grid it drew into:
/// the cell rectangle the whole picture fills, and the clip the component was held to (already
/// cut to the grid), which may hide part of it. [`Layer::sync`] shows the part inside the clip.
/// `ground` is what the component left under it: blank cells of this color, which is how
/// [`Placed::uncovered`] tells that something was drawn over the picture since.
/// Cloning one shares its pixels, so a caller may keep a picture whose inputs did not change.
#[derive(Clone, Debug)]
pub struct Picture {
    pub image: Rc<Image>,
    pub rect: Rect,
    pub clip: Rect,
    pub ground: Rgb,
}

impl Picture {
    /// This picture where it was drawn, under the name `key`.
    pub fn placed<'a>(&'a self, key: &'a str) -> Placed<'a> {
        Placed { key, image: &self.image, x: self.rect.x as i32, y: self.rect.y as i32, cols: self.rect.w, rows: self.rect.h, clip: self.clip }
    }

    /// This picture as a frame shows it when it was drawn straight into the frame's grid.
    pub fn shown(self, key: impl Into<String>) -> Shown {
        let window = self.clip;
        self.shown_through(key, 0, 0, window)
    }

    /// This picture as a frame shows it when the grid it was drawn into (a block, a page) sits
    /// `dx`, `dy` cells from the frame's origin and shows through `window`.
    pub fn shown_through(self, key: impl Into<String>, dx: i32, dy: i32, window: Rect) -> Shown {
        Shown { key: key.into(), picture: self, dx, dy, window }
    }
}

/// A picture in a frame (`run::Frame::pictures`): `key` names it from frame to frame, and the
/// grid it was drawn into sits `dx`, `dy` cells from the frame's origin (above the screen for
/// one scrolled half out), showing through `window`. The picture moves with that grid and is
/// cut where the window cuts it.
#[derive(Clone, Debug)]
pub struct Shown {
    pub key: String,
    pub picture: Picture,
    pub dx: i32,
    pub dy: i32,
    pub window: Rect,
}

impl Shown {
    pub fn placed(&self) -> Placed<'_> {
        self.picture.placed(&self.key).shifted(self.dx, self.dy, self.window)
    }

    /// Where `frame` still has this picture's blank cells on its ground ([`Placed::uncovered`]).
    pub fn uncovered(&self, frame: &Grid) -> Option<Placed<'_>> {
        self.placed().uncovered(frame, self.picture.ground)
    }
}

/// One picture a frame wants on screen: `image` over the `cols` x `rows` cells whose top left
/// is (x, y), which may lie off the screen (a picture scrolled half out); the part inside
/// `clip` shows. `clip` must lie on the screen. `key` names the picture from frame to frame.
#[derive(Clone, Copy, Debug)]
pub struct Placed<'a> {
    pub key: &'a str,
    pub image: &'a Image,
    pub x: i32,
    pub y: i32,
    pub cols: u16,
    pub rows: u16,
    pub clip: Rect,
}

/// Where a picture is on the terminal: the cells it covers and the pixels of it shown there
/// (x, y, width, height), `None` for all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    x: u16,
    y: u16,
    cols: u16,
    rows: u16,
    crop: Option<(u32, u32, u32, u32)>,
}

impl<'a> Placed<'a> {
    /// The same picture when the grid it was drawn into is shown `dx`, `dy` cells from the
    /// screen's origin through `window` (a page scrolled under a header): it moves with its
    /// grid, and so does its clip, which the window then cuts.
    pub fn shifted(self, dx: i32, dy: i32, window: Rect) -> Placed<'a> {
        let cut = |from: u16, to: u16, by: i32, lo: u16, hi: u16| {
            let (a, b) = ((from as i64 + by as i64).max(lo as i64), (to as i64 + by as i64).min(hi as i64));
            (a.min(b) as u16, (b - a).max(0) as u16)
        };
        let (x, w) = cut(self.clip.x, self.clip.right(), dx, window.x, window.right());
        let (y, h) = cut(self.clip.y, self.clip.bottom(), dy, window.y, window.bottom());
        Placed { x: self.x.saturating_add(dx), y: self.y.saturating_add(dy), clip: Rect::new(x, y, w, h), ..self }
    }

    /// This picture cut to where `grid`, the frame about to be shown, still has the blank
    /// cells on `ground` that the picture's component left under it. A terminal draws a
    /// picture over its cells, so whatever a later layer wrote there (a toast, a note, a
    /// selection's tint) would sit hidden under it: the picture keeps the largest rectangle
    /// of its cells nothing was written on and gives up the rest. `None` when no cell is left.
    pub fn uncovered(self, grid: &Grid, ground: Rgb) -> Option<Placed<'a>> {
        let seen = self.place()?;
        let free = |x: u16, y: u16| grid.get(x, y).is_some_and(|c| matches!(c.sym, Sym::Char(' ')) && c.style.bg == Some(ground));
        let clip = largest_rect(Rect::new(seen.x, seen.y, seen.cols, seen.rows), free)?;
        Some(Placed { clip, ..self })
    }

    /// The cells this picture shows in and the part of it they show; `None` when the clip
    /// hides all of it or it has no size.
    fn place(&self) -> Option<Place> {
        let (x0, y0) = (self.x as i64, self.y as i64);
        let (vx0, vy0) = (x0.max(self.clip.x as i64), y0.max(self.clip.y as i64));
        let (vx1, vy1) = ((x0 + self.cols as i64).min(self.clip.right() as i64), (y0 + self.rows as i64).min(self.clip.bottom() as i64));
        if vx0 >= vx1 || vy0 >= vy1 || self.image.w == 0 || self.image.h == 0 {
            return None;
        }
        // a cell's share of the picture, in pixels: exact when the picture was drawn for these cells
        let px = |cell: i64, of: u16, size: u32| (cell * size as i64 / of as i64) as u32;
        let (sx, sy) = (px(vx0 - x0, self.cols, self.image.w), px(vy0 - y0, self.rows, self.image.h));
        let (sw, sh) = (px(vx1 - x0, self.cols, self.image.w) - sx, px(vy1 - y0, self.rows, self.image.h) - sy);
        let (cols, rows) = ((vx1 - vx0) as u16, (vy1 - vy0) as u16);
        let whole = (cols, rows) == (self.cols, self.rows);
        (sw > 0 && sh > 0).then_some(Place { x: vx0 as u16, y: vy0 as u16, cols, rows, crop: (!whole).then_some((sx, sy, sw, sh)) })
    }
}

/// The largest rectangle inside `within` whose every cell is `free`; the upper, then the left
/// one of equals. `None` when no cell is. (Row by row: how far up each column is free, then
/// the widest run of columns at least as tall as each column in turn.)
fn largest_rect(within: Rect, free: impl Fn(u16, u16) -> bool) -> Option<Rect> {
    let mut up = vec![0u16; within.w as usize];
    let mut best: Option<Rect> = None;
    for y in within.y..within.bottom() {
        for (i, h) in up.iter_mut().enumerate() {
            *h = if free(within.x + i as u16, y) { *h + 1 } else { 0 };
        }
        for i in 0..up.len() {
            let tall = |j: &usize| up[*j] >= up[i];
            let (left, right) = ((0..i).rev().take_while(tall).count(), (i + 1..up.len()).take_while(tall).count());
            let r = Rect::new(within.x + (i - left) as u16, y + 1 - up[i], (left + 1 + right) as u16, up[i]);
            if up[i] > 0 && best.is_none_or(|b| r.w as u32 * r.h as u32 > b.w as u32 * b.h as u32) {
                best = Some(r);
            }
        }
    }
    best
}

/// A picture the terminal holds.
#[derive(Debug)]
struct Slot {
    key: String,
    /// Its kitty image id, the same for as long as the key is on screen.
    id: u32,
    /// The [`Image::id`] of the pixels the terminal has under that id; `None` before the first.
    content: Option<u32>,
    place: Place,
}

/// The pictures on the terminal, kept in step with what each frame wants at the least cost in
/// bytes. Give [`Layer::sync`] every picture a frame shows; it writes what the terminal needs
/// to get there from the last frame:
///
/// - a picture new to the screen, or whose pixels changed, is transmitted and placed in one
///   command, compressed, under its key's id. The same id replaces the old pixels in place, so
///   there is no moment without the picture;
/// - a picture that only moved, or is cut differently by its clip, has its placement taken off
///   and is placed again by id: about 80 bytes, no pixels;
/// - a picture the frame no longer shows, or that its clip hides, is deleted from the terminal.
///
/// The sequences go after the cells' in the same synchronized frame. A frame that repainted the
/// screen ([`crate::grid::repaints`]) erased the terminal's placements with it, so `sync` sends
/// every picture again.
///
/// The cells under a picture should not change while it shows (a plot leaves them blank on
/// its ground): then `diff` never writes there, and no terminal's rule for text over an image
/// comes into play.
///
/// Ids here are 2^31 and up; [`Image::id`], which [`kitty_place`] uses, is below it, so the two
/// never collide. Checked in Ghostty 1.4.1-dev bare and under Zellij 0.46.1 (ran 2026-12-15):
/// compressed transmission, replacing an id in place, placing again to move, and a source
/// rectangle all work in both. Placing again without taking the placement off first left the
/// old one on screen under Zellij (ran 2026-12-17: a scrolled image block and a scrolled plot
/// both trailed their old places), so a move takes it off. New pixels sent under the id at a new
/// place need no such step: the transmit dropped the old placement under Zellij too (ran
/// 2026-12-18: an image refitted and moved down two rows by the detail panel opening and
/// closing, whole and scrolled part-way out, left no second copy).
#[derive(Debug, Default)]
pub struct Layer {
    slots: Vec<Slot>,
    ids: u32,
}

impl Layer {
    pub fn new() -> Layer {
        Layer::default()
    }

    /// Append to `out` what turns the pictures on the terminal into `frame`'s. `repainted`:
    /// the cells of this frame were written after erasing the screen.
    pub fn sync(&mut self, frame: &[Placed], repainted: bool, out: &mut String) {
        if repainted {
            // the terminal dropped the placements, and may have dropped the pixels with them:
            // every picture goes again under the id it had, and one the frame no longer shows
            // is deleted by that id below, in case the pixels outlived the placement
            self.slots.iter_mut().for_each(|s| s.content = None);
        }
        // a key names one picture: the first of a repeated key is the one shown
        let first = |i: usize| !frame[..i].iter().any(|q| q.key == frame[i].key);
        let shown: Vec<(&Placed, Place)> = frame.iter().enumerate().filter(|(i, _)| first(*i)).filter_map(|(_, p)| Some((p, p.place()?))).collect();
        self.slots.retain(|s| {
            let stays = shown.iter().any(|(p, _)| p.key == s.key);
            if !stays {
                out.push_str(&kitty_delete(s.id));
            }
            stays
        });
        for (p, place) in shown {
            self.show(p, place, out);
        }
    }

    /// Bring one picture's slot to `place` with `p`'s pixels: all of it for a new picture or
    /// new pixels, a placement alone for a move, nothing when the terminal already shows it.
    fn show(&mut self, p: &Placed, place: Place, out: &mut String) {
        let k = self.slots.iter().position(|s| s.key == p.key).unwrap_or_else(|| {
            let id = self.next_id();
            self.slots.push(Slot { key: p.key.to_string(), id, content: None, place });
            self.slots.len() - 1
        });
        let slot = &mut self.slots[k];
        if slot.content != Some(p.image.id) {
            out.push_str(&kitty_put(slot.id, Some(p.image), place));
        } else if slot.place != place {
            // the old placement comes off first: Ghostty moves placement 1 when it is placed
            // again, Zellij 0.46.1 kept both (ran 2026-12-17, a trail of the old places)
            let _ = write!(out, "\x1b_Ga=d,d=i,i={},p=1,q=2\x1b\\", slot.id);
            out.push_str(&kitty_put(slot.id, None, place));
        }
        (slot.content, slot.place) = (Some(p.image.id), place);
    }

    /// Append to `out` what removes every picture: for leaving the screen to something else.
    pub fn clear(&mut self, out: &mut String) {
        self.sync(&[], false, out);
    }

    /// How many pictures the terminal holds.
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    fn next_id(&mut self) -> u32 {
        self.ids = self.ids.wrapping_add(1) & 0x7fff_ffff;
        0x8000_0000 | self.ids
    }
}

/// Move the cursor to `place` and put image `id` there as its placement 1: with `pixels`,
/// transmitted (replacing what the id held) and placed in one command; without, placed from
/// what the terminal already holds. Placement 1 again moves it; `C=1` leaves the cursor.
fn kitty_put(id: u32, pixels: Option<&Image>, place: Place) -> String {
    let mut keys = match pixels {
        Some(img) => format!("a=T,q=2,f=32,o=z,i={id},p=1,s={},v={}", img.w, img.h),
        None => format!("a=p,q=2,i={id},p=1"),
    };
    if let Some((x, y, w, h)) = place.crop {
        let _ = write!(keys, ",x={x},y={y},w={w},h={h}");
    }
    let _ = write!(keys, ",c={},r={},C=1", place.cols, place.rows);
    let mut out = format!("\x1b[{};{}H", place.y + 1, place.x + 1);
    match pixels {
        Some(img) => kitty_chunks(&mut out, &keys, &base64(&deflate(&img.rgba))),
        None => {
            let _ = write!(out, "\x1b_G{keys}\x1b\\");
        }
    }
    out
}

/// One graphics command with a payload, in chunks of 4096 base64 bytes as the protocol
/// requires: the keys go on the first chunk, `m=1` on every chunk but the last.
fn kitty_chunks(out: &mut String, keys: &str, payload: &str) {
    let mut rest = payload;
    let mut first = true;
    loop {
        let (chunk, tail) = rest.split_at(rest.len().min(4096));
        let more = !tail.is_empty() as u8;
        let _ = if first { write!(out, "\x1b_G{keys},m={more};{chunk}\x1b\\") } else { write!(out, "\x1b_Gm={more};{chunk}\x1b\\") };
        (rest, first) = (tail, false);
        if tail.is_empty() {
            return;
        }
    }
}

/// zlib (RFC 1950), what the protocol's `o=z` takes, at level 1. A plot is mostly its ground:
/// an 870x162 px one (563,760 bytes of RGBA) came to 41.6 KB in 0.81 ms; level 6 saved a
/// fifth more (33.6 KB) for five times the time (4.3 ms), and a PNG was no smaller than
/// that (ran 2026-12-15, release build).
fn deflate(bytes: &[u8]) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec_zlib(bytes, 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b64() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
    }
    #[test]
    fn kitty_chunks_and_ids() {
        let img = Image::from_rgba(64, 64, vec![7; 64 * 64 * 4]);
        let s = kitty_place(&img, 8, 4);
        assert!(s.starts_with(&format!("\x1b_Ga=T,q=2,f=32,t=d,i={},s=64,v=64,c=8,r=4,C=1,m=1;", img.id)));
        assert!(s.contains("\x1b_Gm=0;"));
        let same = Image::from_rgba(64, 64, vec![7; 64 * 64 * 4]);
        assert_eq!(img.id, same.id);
        assert_ne!(img.id, Image::from_rgba(64, 64, vec![8; 64 * 64 * 4]).id);
    }
    #[test]
    fn halfblock_colours() {
        // top half red, bottom half blue
        let mut px = Vec::new();
        for y in 0..2 {
            px.extend_from_slice(if y == 0 { &[255, 0, 0, 255] } else { &[0, 0, 255, 255] });
        }
        let img = Image::from_rgba(1, 2, px);
        let mut g = Grid::new(1, 1);
        let a = g.area();
        halfblocks(&mut g, &img, a, Rgb(0, 0, 0), a);
        let c = g.get(0, 0).unwrap();
        assert_eq!(c.style.fg, Some(Rgb(255, 0, 0)));
        assert_eq!(c.style.bg, Some(Rgb(0, 0, 255)));
        assert_eq!(img.rows_for(10, 10, 20), 10);
    }
    #[test]
    fn halfblocks_of_an_empty_or_short_image_are_the_ground() {
        let ground = Rgb(9, 9, 9);
        // no pixels at all, and a size that claims more pixels than the buffer holds
        for img in [Image::from_rgba(0, 0, vec![]), Image::from_rgba(0, 3, vec![]), Image::from_rgba(4, 4, vec![])] {
            let mut g = Grid::new(3, 2);
            let a = g.area();
            halfblocks(&mut g, &img, Rect::new(1, 0, 2, 1), ground, a);
            let c = g.get(1, 0).unwrap();
            assert_eq!((c.style.fg, c.style.bg), (Some(ground), Some(ground)), "{}x{}", img.w, img.h);
            let _ = img.fit(1, 1);
        }
    }
    #[test]
    fn halfblocks_take_any_place_and_size() {
        let img = Image::from_rgba(1, 1, vec![255; 4]);
        let mut g = Grid::new(2, 2);
        let a = g.area();
        halfblocks(&mut g, &img, Rect::new(0, 0, 0, 0), Rgb(0, 0, 0), a);
        halfblocks(&mut g, &img, Rect::new(u16::MAX - 1, u16::MAX - 1, 4, 4), Rgb(0, 0, 0), a);
        halfblocks(&mut g, &img, Rect::new(1, 1, u16::MAX, 40000), Rgb(0, 0, 0), a);
        assert_eq!(g.to_text(), "\n ▀\n", "only the cell on the grid is drawn");
    }
    /// Halfblocks stay inside their clip: the cells of the slot outside it keep what they had,
    /// and the clip cuts the image where it stands (the left half is still the left half).
    #[test]
    fn halfblocks_stay_in_their_clip_and_are_cut_not_rescaled() {
        // four columns: red, green, blue, white, each two pixels high
        let cols = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255, 255, 255, 255]];
        let img = Image::from_rgba(4, 2, cols.iter().chain(cols.iter()).flatten().copied().collect());
        let names = [("red", Rgb(255, 0, 0)), ("green", Rgb(0, 255, 0)), ("blue", Rgb(0, 0, 255)), ("white", Rgb(255, 255, 255))];
        let mut g = Grid::new(6, 3);
        halfblocks(&mut g, &img, Rect::new(1, 1, 4, 1), Rgb(0, 0, 0), Rect::new(0, 0, 3, 3));
        crate::grid::assert_lines(
            &g.to_styled_text(&names),
            &["", " ▀▀", "", "", "......", ".ab...", "......", "", "a = red on red", "b = green on green"],
        );
        // any slot and clip: nothing outside the slot, the clip or the grid changes
        let mut s = 0x0bad_5eed_1234_5678u64;
        let mut below = |n: u16| {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((s >> 33) % n as u64) as u16
        };
        for case in 0..1000 {
            let mut g = Grid::new(1 + below(12), 1 + below(6));
            let mut far = |max: u16| if below(9) == 0 { u16::MAX - below(3) } else { below(max) };
            let slot = Rect::new(far(14), far(8), far(14), far(8));
            let clip = Rect::new(far(14), far(8), far(14), far(8));
            let before = g.clone();
            halfblocks(&mut g, &img, slot, Rgb(1, 2, 3), clip);
            let own = slot.intersect(clip);
            for y in 0..g.h {
                for x in 0..g.w {
                    if own.contains(x, y) {
                        assert!(g.get(x, y).unwrap().style.bg.is_some(), "case {case}: ({x},{y}) is the image's and unpainted");
                    } else {
                        assert_eq!(g.get(x, y), before.get(x, y), "case {case}: ({x},{y}) is outside the slot or the clip");
                    }
                }
            }
        }
    }
    /// The fallback's tag: the words on a faint body of their own colour between round caps;
    /// in less room the one word that names the renderer; in less than that nothing, and the
    /// x handed back is the x it was given. Never a cut word.
    #[test]
    fn the_fallback_tag_names_the_renderer_and_gives_way_whole() {
        let (ground, ink) = (Rgb(10, 10, 10), Rgb(200, 200, 200));
        let draw = |w: u16| {
            let mut g = Grid::new(w + 2, 1);
            let end = fallback_tag(&mut g.pen(ground, Rect::new(1, 0, w, 1)), 1, 0, ink);
            (g.to_styled_text(&[("ground", ground), ("ink", ink), ("body", ink.mix(ground, 0.78))]), end)
        };
        let (l, r) = (parts::CAP_L, parts::CAP_R);
        let (wide, end) = draw(18);
        crate::grid::assert_lines(
            &wide,
            &[&format!(" {l}image: blocks{r}"), "", ".abbbbbbbbbbbbba....", "", "a = body on ground", "b = ink on body bold"],
        );
        assert_eq!(end, 16);
        assert_eq!(draw(15).0.lines().next(), Some(format!(" {l}image: blocks{r}").as_str()), "natural: it fits exactly");
        let (narrow, end) = draw(14);
        crate::grid::assert_lines(&narrow, &[&format!(" {l}blocks{r}"), "", ".abbbbbba.......", "", "a = body on ground", "b = ink on body bold"]);
        assert_eq!(end, 9);
        assert_eq!(draw(8).1, 9, "the one word fits exactly");
        assert_eq!(draw(7), ("\n\n.........\n".to_string(), 1), "no room: nothing, and no cut word");
        // off the clip's row, past its right edge, at the far corner: nothing, no panic
        let mut g = Grid::new(4, 2);
        let a = g.area();
        assert_eq!(fallback_tag(&mut g.pen(ground, a), 9, 0, ink), 9);
        assert_eq!(fallback_tag(&mut g.pen(ground, Rect::new(0, 0, 40, 1)), 0, 1, ink), 0);
        assert_eq!(fallback_tag(&mut g.pen(ground, a), u16::MAX, u16::MAX, ink), u16::MAX);
        assert_eq!(g.to_text(), "\n\n", "nothing was written");
    }
    #[test]
    fn fit_downscales_and_keeps_aspect() {
        let img = Image::from_rgba(800, 400, vec![200; 800 * 400 * 4]);
        let f = img.fit(400, 400);
        assert_eq!((f.w, f.h), (400, 200));
        assert_eq!(&f.rgba[..4], &[200, 200, 200, 200]);
        assert_eq!(img.fit(2000, 2000).w, 800, "never upscaled");
    }
}

/// The oracle for [`Layer`]: a model terminal takes the bytes `sync` emits, frame after frame,
/// and must end up holding exactly the pictures the frame asked for, having been sent pixels
/// only when it lacked them.
#[cfg(test)]
mod layer_oracle {
    use super::*;
    use std::collections::HashMap;

    /// The cells a picture covers and the pixel rectangle of it they show.
    type Showing = (u16, u16, u16, u16, (u32, u32, u32, u32));

    /// A terminal that knows the sequences [`Layer`] emits and nothing else: CUP, and the kitty
    /// graphics commands transmit-and-place, place, delete-image and delete-placement, with the
    /// keys `kitty_put` writes. It follows kitty's rules where terminals differ (sending an id
    /// again drops that id's placements, which Zellij 0.46.1 does too for `a=T`, ran
    /// 2026-12-18; erasing the screen frees the pictures), and it panics on a sequence it does
    /// not know, on a placement of pixels it does not hold, and on a picture that leaves the
    /// screen, so a change to what `Layer` emits fails here first.
    struct Kt {
        w: u16,
        h: u16,
        at: Option<(u16, u16)>,
        images: HashMap<u32, Image>,
        placed: HashMap<u32, Showing>,
        /// The command whose payload is still arriving in chunks: its keys and the payload so far.
        partial: Option<(String, String)>,
        /// How many times pixels were sent.
        sent: usize,
    }

    impl Kt {
        fn new(w: u16, h: u16) -> Kt {
            Kt { w, h, at: None, images: HashMap::new(), placed: HashMap::new(), partial: None, sent: 0 }
        }

        /// ED 2, which `diff` writes on a repaint.
        fn erase(&mut self) {
            self.images.clear();
            self.placed.clear();
        }

        fn feed(&mut self, bytes: &str) {
            let mut rest = bytes;
            while !rest.is_empty() {
                rest = if let Some(s) = rest.strip_prefix("\x1b[") {
                    let (params, rest) = s.split_once('H').expect("the only control sequence is CUP");
                    let (row, col) = params.split_once(';').expect("CUP takes row;column");
                    self.at = Some((col.parse::<u16>().unwrap() - 1, row.parse::<u16>().unwrap() - 1));
                    rest
                } else if let Some(s) = rest.strip_prefix("\x1b_G") {
                    let (command, rest) = s.split_once("\x1b\\").expect("an unfinished graphics command");
                    self.chunk(command);
                    rest
                } else {
                    panic!("the model terminal does not know {:?}", &rest[..rest.len().min(20)]);
                };
            }
            assert!(self.partial.is_none(), "a frame ended inside a chunked command");
        }

        /// One APC: a whole command, or a chunk of one (`m=1` says more follow).
        fn chunk(&mut self, command: &str) {
            let (keys, payload) = command.split_once(';').unwrap_or((command, ""));
            let (keys, more) = match keys.rsplit_once("m=") {
                Some((head, m)) => (head.trim_end_matches(','), m == "1"),
                None => (keys, false),
            };
            let (mut all_keys, mut all) = self.partial.take().unwrap_or_else(|| (keys.to_string(), String::new()));
            if all.is_empty() && !keys.is_empty() {
                all_keys = keys.to_string();
            } else {
                assert!(keys.is_empty(), "a later chunk carries only m: {keys:?}");
            }
            assert!(payload.len() <= 4096, "a chunk of {} bytes", payload.len());
            all.push_str(payload);
            if more {
                self.partial = Some((all_keys, all));
            } else {
                self.command(&all_keys, &all);
            }
        }

        fn command(&mut self, keys: &str, payload: &str) {
            let keys: HashMap<&str, &str> = keys.split(',').map(|kv| kv.split_once('=').expect("key=value")).collect();
            let num = |k: &str| keys.get(k).map(|v| v.parse::<u32>().unwrap_or_else(|_| panic!("{k}={v}")));
            assert_eq!(keys.get("q"), Some(&"2"), "a command that lets the terminal reply");
            let id = num("i").expect("every command names its image");
            match keys["a"] {
                "d" => match keys.get("d") {
                    Some(&"I") => {
                        self.images.remove(&id);
                        self.placed.remove(&id);
                    }
                    // the placement alone, before it is placed again
                    Some(&"i") => {
                        assert_eq!(keys.get("p"), Some(&"1"), "the one placement an image has");
                        self.placed.remove(&id);
                    }
                    other => panic!("the model terminal does not know d={other:?}"),
                },
                "p" => {
                    assert!(payload.is_empty());
                    // Zellij 0.46.1 kept an id's old placement beside the one placed again (ran
                    // 2026-12-17), so a move takes the old one off first
                    assert!(!self.placed.contains_key(&id), "image {id} placed again over its placement");
                    let img = self.images.get(&id).unwrap_or_else(|| panic!("image {id} placed, but the terminal does not hold it")).clone();
                    self.place(id, &img, &keys);
                }
                "T" => {
                    assert_eq!((keys.get("f"), keys.get("o")), (Some(&"32"), Some(&"z")));
                    let rgba = miniz_oxide::inflate::decompress_to_vec_zlib(&unbase64(payload)).expect("the payload is zlib");
                    let (w, h) = (num("s").unwrap(), num("v").unwrap());
                    assert_eq!(rgba.len(), w as usize * h as usize * 4, "the payload is the {w}x{h} pixels it claims");
                    let img = Image::from_rgba(w, h, rgba);
                    self.sent += 1;
                    self.placed.remove(&id);
                    self.place(id, &img, &keys);
                    self.images.insert(id, img);
                }
                other => panic!("the model terminal does not know a={other}"),
            }
        }

        fn place(&mut self, id: u32, img: &Image, keys: &HashMap<&str, &str>) {
            let num = |k: &str| keys.get(k).map(|v| v.parse::<u32>().unwrap());
            assert_eq!((keys.get("p"), keys.get("C")), (Some(&"1"), Some(&"1")), "one placement an image, and the cursor stays");
            let (x, y) = self.at.expect("a placement before any cursor move");
            let (cols, rows) = (num("c").unwrap() as u16, num("r").unwrap() as u16);
            assert!(
                cols > 0 && rows > 0 && x + cols <= self.w && y + rows <= self.h,
                "{cols}x{rows} at ({x},{y}) leaves the {}x{} screen",
                self.w,
                self.h
            );
            let crop = (num("x").unwrap_or(0), num("y").unwrap_or(0), num("w").unwrap_or(img.w), num("h").unwrap_or(img.h));
            assert!(
                crop.2 > 0 && crop.3 > 0 && crop.0 + crop.2 <= img.w && crop.1 + crop.3 <= img.h,
                "the source {crop:?} leaves the {}x{} image",
                img.w,
                img.h
            );
            self.placed.insert(id, (x, y, cols, rows, crop));
        }

        /// What the screen shows, by the pixels shown: which picture, where, which part.
        fn showing(&self) -> Vec<(u32, Showing)> {
            let mut v: Vec<(u32, Showing)> = self.placed.iter().map(|(id, s)| (self.images[id].id, *s)).collect();
            v.sort();
            v
        }
    }

    fn unbase64(s: &str) -> Vec<u8> {
        let val = |c: u8| B64.iter().position(|b| *b == c).expect("base64") as u32;
        let mut out = Vec::new();
        for quad in s.as_bytes().chunks(4) {
            let pad = quad.iter().filter(|c| **c == b'=').count();
            let n = quad.iter().fold(0u32, |n, c| n << 6 | if *c == b'=' { 0 } else { val(*c) });
            out.extend_from_slice(&n.to_be_bytes()[1..4 - pad]);
        }
        out
    }

    /// Pixels per cell in these tests.
    const CELL: (u32, u32) = (3, 5);

    /// A `cols` x `rows` cell picture, every pixel different, in one of several versions.
    fn picture(cols: u16, rows: u16, version: u8) -> Image {
        let (w, h) = (cols as u32 * CELL.0, rows as u32 * CELL.1);
        Image::from_rgba(w, h, (0..w * h * 4).map(|i| (i as u8).wrapping_mul(31).wrapping_add(version)).collect())
    }

    /// What `p` must show, worked out a cell at a time: the cells of it inside its clip, and
    /// the pixels those cells hold.
    fn expected(p: &Placed) -> Option<(u32, Showing)> {
        let inside = |cx: u16, cy: u16| {
            let (x, y) = (p.x + cx as i32, p.y + cy as i32);
            x >= 0 && y >= 0 && p.clip.contains(x as u16, y as u16)
        };
        let xs: Vec<u16> = (0..p.cols).filter(|cx| (0..p.rows).any(|cy| inside(*cx, cy))).collect();
        let ys: Vec<u16> = (0..p.rows).filter(|cy| (0..p.cols).any(|cx| inside(cx, *cy))).collect();
        let (cx, cy) = (*xs.first()?, *ys.first()?);
        let crop = (cx as u32 * CELL.0, cy as u32 * CELL.1, xs.len() as u32 * CELL.0, ys.len() as u32 * CELL.1);
        Some((p.image.id, ((p.x + cx as i32) as u16, (p.y + cy as i32) as u16, xs.len() as u16, ys.len() as u16, crop)))
    }

    #[test]
    fn a_picture_is_sent_once_then_moved_replaced_and_deleted_by_id() {
        let (a, b) = (picture(4, 2, 0), picture(4, 2, 1));
        let screen = Rect::new(0, 0, 20, 10);
        let at = |image, x, y| Placed { key: "p99", image, x, y, cols: 4, rows: 2, clip: screen };
        let mut layer = Layer::new();
        let mut step = |frame: &[Placed], repainted| {
            let mut out = String::new();
            layer.sync(frame, repainted, &mut out);
            out
        };
        // new to the screen: the cursor, then one command that carries the pixels and places them
        let first = step(&[at(&a, 3, 1)], true);
        let (head, payload) = first.rsplit_once(';').unwrap();
        assert_eq!(head, "\x1b[2;4H\x1b_Ga=T,q=2,f=32,o=z,i=2147483649,p=1,s=12,v=10,c=4,r=2,C=1,m=0");
        assert_eq!(miniz_oxide::inflate::decompress_to_vec_zlib(&unbase64(payload.strip_suffix("\x1b\\").unwrap())).unwrap(), a.rgba);
        // the same frame again: nothing
        assert_eq!(step(&[at(&a, 3, 1)], false), "");
        // moved: its placement taken off, then placed again by id, no pixels. Placing an id's
        // placement 1 again moves it on Ghostty; Zellij 0.46.1 kept the old one beside the new
        // (ran 2026-12-17: an image block scrolled under Zellij left a trail of its old places)
        assert_eq!(step(&[at(&a, 5, 2)], false), "\x1b_Ga=d,d=i,i=2147483649,p=1,q=2\x1b\\\x1b[3;6H\x1b_Ga=p,q=2,i=2147483649,p=1,c=4,r=2,C=1\x1b\\");
        // scrolled half off the top: the lower row of cells shows the lower half of the pixels
        assert_eq!(
            step(&[at(&a, 5, -1)], false),
            "\x1b_Ga=d,d=i,i=2147483649,p=1,q=2\x1b\\\x1b[1;6H\x1b_Ga=p,q=2,i=2147483649,p=1,x=0,y=5,w=12,h=5,c=4,r=1,C=1\x1b\\"
        );
        // new pixels: sent under the same id, which replaces the old ones where they are
        assert!(
            step(&[at(&b, 5, -1)], false).starts_with("\x1b[1;6H\x1b_Ga=T,q=2,f=32,o=z,i=2147483649,p=1,s=12,v=10,x=0,y=5,w=12,h=5,c=4,r=1,C=1,m=0;")
        );
        // off the screen, and out of the frame: deleted, pixels and all, once
        assert_eq!(step(&[at(&b, 5, -2)], false), "\x1b_Ga=d,d=I,i=2147483649,q=2\x1b\\");
        assert_eq!(step(&[], false), "");
        // back: a new id, since the terminal no longer holds the old one
        assert!(step(&[at(&b, 0, 0)], false).contains("a=T,q=2,f=32,o=z,i=2147483650,"));
        // a repaint erased it with the screen: sent again, nothing to delete
        assert!(step(&[at(&b, 0, 0)], true).starts_with("\x1b[1;1H\x1b_Ga=T,"));
    }

    #[test]
    fn a_large_picture_goes_in_chunks_and_shrinks() {
        // 80x8 cells of 10x27 px, one flat colour with a line through it: what a plot is
        let (w, h) = (800u32, 216u32);
        let rgba: Vec<u8> = (0..w * h).flat_map(|i| if i / w == (i % w) * h / w { [255, 200, 0, 255] } else { [45, 53, 59, 255] }).collect();
        let img = Image::from_rgba(w, h, rgba);
        let mut out = String::new();
        let mut layer = Layer::new();
        layer.sync(&[Placed { key: "k", image: &img, x: 0, y: 0, cols: 80, rows: 8, clip: Rect::new(0, 0, 80, 8) }], true, &mut out);
        assert!(out.len() < img.rgba.len() / 20, "{} bytes for {} of pixels", out.len(), img.rgba.len());
        let mut vt = Kt::new(80, 8);
        vt.feed(&out);
        assert_eq!(vt.images.values().next().unwrap().rgba, img.rgba);
    }

    /// SplitMix64: a failing case reproduces from the seed.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            (z ^ (z >> 31)) % n
        }
    }

    /// A picture in a random frame: which key's, which pixels, where.
    #[derive(Clone, Copy, PartialEq, Debug)]
    struct Want {
        key: usize,
        cols: u16,
        rows: u16,
        version: u8,
        x: i32,
        y: i32,
    }

    #[test]
    fn random_frames_reach_the_terminal_and_send_pixels_only_when_it_lacks_them() {
        const KEYS: [&str; 4] = ["a", "b", "c", "d"];
        let (w, h) = (40u16, 20u16);
        let mut rng = Rng(7);
        let mut layer = Layer::new();
        let mut vt = Kt::new(w, h);
        let mut wants: Vec<Want> = Vec::new();
        // what the terminal held after the last frame: key and pixels
        let mut held: Vec<(usize, u32)> = Vec::new();
        let mut clip = Rect::new(0, 0, w, h);
        for case in 0..3000 {
            // change the frame a little: a picture arrives, leaves, moves, changes, or the view does
            match rng.below(8) {
                0 if wants.len() < KEYS.len() => {
                    let key = (0..KEYS.len()).find(|k| !wants.iter().any(|w| w.key == *k)).unwrap();
                    wants.push(Want {
                        key,
                        cols: 1 + rng.below(12) as u16,
                        rows: 1 + rng.below(6) as u16,
                        version: 0,
                        x: rng.below(30) as i32,
                        y: rng.below(15) as i32,
                    });
                }
                1 if !wants.is_empty() => {
                    wants.remove(rng.below(wants.len() as u64) as usize);
                }
                2 | 3 => wants.iter_mut().for_each(|w| w.y += rng.below(7) as i32 - 3),
                4 => wants.iter_mut().for_each(|w| w.x += rng.below(9) as i32 - 4),
                5 if !wants.is_empty() => {
                    let i = rng.below(wants.len() as u64) as usize;
                    wants[i].version = wants[i].version.wrapping_add(1 + rng.below(2) as u8);
                }
                6 => clip = Rect::new(rng.below(4) as u16, rng.below(4) as u16, w - 4 - rng.below(8) as u16, h - 4 - rng.below(6) as u16),
                // new pixels at a new place in one frame: a picture refitted to a slot that also
                // moved (a panel opening beside the list)
                7 if !wants.is_empty() => {
                    let i = rng.below(wants.len() as u64) as usize;
                    let want = &mut wants[i];
                    want.version = want.version.wrapping_add(1);
                    want.cols = 1 + rng.below(12) as u16;
                    want.y += rng.below(5) as i32 - 2;
                }
                _ => {}
            }
            let repainted = rng.below(25) == 0;
            let images: Vec<Image> = wants.iter().map(|w| picture(w.cols, w.rows, w.version)).collect();
            let frame: Vec<Placed> = wants
                .iter()
                .zip(&images)
                .map(|(w, image)| Placed { key: KEYS[w.key], image, x: w.x, y: w.y, cols: w.cols, rows: w.rows, clip })
                .collect();

            let mut out = String::new();
            layer.sync(&frame, repainted, &mut out);
            if repainted {
                vt.erase();
                held.clear();
            }
            let sent_before = vt.sent;
            vt.feed(&out);

            let mut want: Vec<(u32, Showing)> = frame.iter().filter_map(expected).collect();
            want.sort();
            assert_eq!(vt.showing(), want, "case {case}: the terminal (left) does not show the frame (right)\nbytes: {out:?}");
            assert_eq!(vt.images.len(), want.len(), "case {case}: the terminal holds pictures the frame does not show");
            // pixels went out for exactly the pictures the terminal did not already hold
            let now: Vec<(usize, u32)> = wants.iter().zip(&frame).filter(|(_, p)| expected(p).is_some()).map(|(w, p)| (w.key, p.image.id)).collect();
            let lacking = now.iter().filter(|k| !held.contains(k)).count();
            assert_eq!(
                vt.sent - sent_before,
                lacking,
                "case {case}: pixels sent {} times for {lacking} pictures the terminal lacked",
                vt.sent - sent_before
            );
            if lacking == 0 {
                // a move: the placement off (about 35 bytes) and placed again (about 50)
                assert!(out.len() <= 120 * KEYS.len(), "case {case}: {} bytes to move pictures", out.len());
            }
            held = now;
        }
        let mut out = String::new();
        layer.clear(&mut out);
        vt.feed(&out);
        assert!(vt.images.is_empty() && layer.is_empty());
    }

    #[test]
    fn a_picture_with_no_size_or_no_place_is_not_shown() {
        let screen = Rect::new(0, 0, 10, 10);
        let (empty, one) = (Image::from_rgba(0, 0, vec![]), picture(1, 1, 0));
        let mut layer = Layer::new();
        let mut out = String::new();
        let frame = [
            Placed { key: "empty", image: &empty, x: 0, y: 0, cols: 4, rows: 4, clip: screen },
            Placed { key: "no cells", image: &one, x: 0, y: 0, cols: 0, rows: 3, clip: screen },
            Placed { key: "no clip", image: &one, x: 0, y: 0, cols: 1, rows: 1, clip: Rect::new(0, 0, 0, 0) },
            Placed { key: "far", image: &one, x: i32::MAX, y: i32::MIN, cols: u16::MAX, rows: u16::MAX, clip: screen },
            Placed { key: "twice", image: &one, x: 1, y: 1, cols: 1, rows: 1, clip: screen },
            Placed { key: "twice", image: &one, x: 5, y: 5, cols: 1, rows: 1, clip: screen },
        ];
        layer.sync(&frame, true, &mut out);
        assert_eq!(layer.len(), 1, "only the first of the repeated key: {out:?}");
        let mut vt = Kt::new(10, 10);
        vt.feed(&out);
        assert_eq!(vt.showing(), vec![(one.id, (1, 1, 1, 1, (0, 0, 3, 5)))]);
    }

    /// What a later layer wrote over a picture's cells stays readable: the picture keeps the
    /// largest rectangle of blank cells on its own ground. Each case: what was written, and
    /// the cells the picture still shows in (it was drawn over columns 2..10 of rows 1..5).
    #[test]
    fn a_picture_gives_up_the_cells_something_was_written_on() {
        let ground = Rgb(10, 20, 30);
        let image = picture(8, 4, 0);
        let on = |write: &dyn Fn(&mut Grid)| {
            let mut g = Grid::new(12, 6);
            g.fill(g.area(), Style::default().on(ground));
            write(&mut g);
            let placed = Placed { key: "p", image: &image, x: 2, y: 1, cols: 8, rows: 4, clip: g.area() };
            placed.uncovered(&g, ground).and_then(|p| p.place()).map(|p| (p.x, p.y, p.cols, p.rows))
        };
        assert_eq!(on(&|_| {}), Some((2, 1, 8, 4)), "nothing written: all of it");
        assert_eq!(on(&|g| _ = g.put(0, 0, "a title above and beside", Style::default().on(ground))), Some((2, 1, 8, 4)), "text beside it");
        assert_eq!(
            on(&|g| _ = g.put(7, 1, "stale", Style::default().on(ground))),
            Some((2, 2, 8, 3)),
            "a note in its top right corner: the rows under it"
        );
        assert_eq!(on(&|g| _ = g.put(8, 1, "note", Style::default().on(ground))), Some((2, 1, 6, 4)), "a shorter one: the columns beside it");
        assert_eq!(on(&|g| g.tint(Rect::new(0, 3, 12, 1), Rgb(90, 20, 30))), Some((2, 1, 8, 2)), "a row tinted: blank cells, not its ground");
        assert_eq!(
            on(&|g| g.fill(Rect::new(4, 0, 3, 6), Style::default().on(Rgb(0, 0, 0)))),
            Some((7, 1, 3, 4)),
            "a panel through its middle: the wider side"
        );
        assert_eq!(on(&|g| g.tint(g.area(), Rgb(0, 0, 0))), None, "all of it covered");
        // cut to the part its clip shows first, and off the grid nothing is free
        let g = Grid::new(4, 2);
        let off = Placed { key: "p", image: &image, x: -3, y: 0, cols: 8, rows: 4, clip: Rect::new(0, 0, 40, 40) };
        assert!(off.uncovered(&g, ground).is_none(), "cells with no ground set are not the picture's");
    }

    /// A repaint sends every picture again under the id it had, and deletes the one that left
    /// with the repaint, whose pixels the terminal may still hold.
    #[test]
    fn a_repaint_keeps_ids_and_deletes_what_left() {
        let screen = Rect::new(0, 0, 20, 10);
        let (a, b) = (picture(2, 2, 0), picture(2, 2, 1));
        let at = |key: &'static str, image, x| Placed { key, image, x, y: 1, cols: 2, rows: 2, clip: screen };
        let mut layer = Layer::new();
        let mut first = String::new();
        layer.sync(&[at("a", &a, 0), at("b", &b, 5)], true, &mut first);
        let mut again = String::new();
        layer.sync(&[at("a", &a, 0)], true, &mut again);
        let id = |out: &str, n: usize| out.split("i=").nth(n).and_then(|s| s.split(',').next()).map(String::from);
        assert_eq!(id(&again, 1), id(&first, 2), "b, deleted by its id: {again:?}");
        assert!(again.starts_with("\x1b_Ga=d,d=I,"), "{again:?}");
        assert_eq!(id(&again, 2), id(&first, 1), "a, sent again under its id: {again:?}");
        assert!(again.contains("a=T"), "with its pixels: {again:?}");
    }
}
