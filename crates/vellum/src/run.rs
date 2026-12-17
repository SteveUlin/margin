//! The run loop: frame, sleep, wake, input, frame.
//!
//! An app implements [`App`] and hands itself to [`run`]:
//!
//! ```no_run
//! use vellum::input::{Event, Key, Parser};
//! use vellum::run::{self, App, Frame, Next, Screen};
//! use vellum::term::{Modes, Terminal};
//! use vellum::{Grid, Style};
//!
//! struct Counter {
//!     count: u32,
//!     quit: bool,
//! }
//!
//! impl App for Counter {
//!     type End = u32;
//!
//!     fn frame(&mut self, _now: f64, screen: &Screen) -> Frame {
//!         let mut grid = Grid::new(screen.size().cols, screen.size().rows);
//!         grid.put(0, 0, &format!("{} (+ counts, q quits)", self.count), Style::default());
//!         grid.into()
//!     }
//!
//!     fn next(&mut self, _now: f64, _screen: &mut Screen) -> Next<u32> {
//!         if self.quit { Next::End(self.count) } else { Next::Sleep(Default::default()) }
//!     }
//!
//!     fn input(&mut self, event: Event, _now: f64, _screen: &mut Screen) {
//!         match event {
//!             Event::Key(Key::Char('+'), _) => self.count += 1,
//!             Event::Key(Key::Char('q'), _) => self.quit = true,
//!             _ => {}
//!         }
//!     }
//! }
//!
//! let mut term = Terminal::enter(Modes::default())?;
//! let clock = std::time::Instant::now();
//! let counted = run::run(&mut term, Parser::new(), &mut Counter { count: 0, quit: false }, || clock.elapsed().as_secs_f64())?;
//! # std::io::Result::Ok(())
//! ```
//!
//! One turn of the loop: the app draws a frame for `now`; the loop writes what changed since the
//! frame on screen, as one synchronized update; the app says when it next needs a frame without
//! anything happening (`Next::Sleep`), or ends the loop; the terminal sleeps until then or until
//! something happens; what happened goes to the app (`input`, `woke`); and round again. A settled
//! app asks for no wake and costs nothing until a key arrives.
//!
//! The rules, each with its reason:
//!
//! - **Time is an argument.** [`run`] reads the clock; the app and everything under [`Loop`] are
//!   handed `now`. Why: a turn at a given time with given input is then the same turn every
//!   time, so a test plays a session with no terminal and no sleeping.
//! - **A timer is a frame, not an event.** The app names a time in `Next::Sleep` and gets a
//!   `frame` call at it. Why: whatever moves with time is drawn from `now` (the crate's
//!   convention), so the frame is the only place a tick is needed.
//! - **The loop owns what is on screen.** It keeps the last grid, writes the difference, and
//!   redraws whole after a resize. The app sends everything else through the [`Screen`] it is
//!   handed, never to the terminal. Why: `grid::diff` is only right when its idea of the screen
//!   is; one owner keeps it so.
//! - **Signals belong to `run`.** SIGTERM and SIGHUP end it with `Ok(None)`. Why: an app that
//!   forgot to ask would keep the terminal in raw mode until killed.
//!
//! # Testing an app
//!
//! [`Loop`] is `run` without the terminal and the clock: a test plays the terminal's part.
//! Build one with a size, call [`Loop::frame`], hand it input bytes or a new size as a
//! [`Polled`] with [`Loop::woke`], and read the result: `screen().shown()` is the grid on
//! screen (snapshot it with `Grid::to_styled_text`), `take_output()` the bytes a terminal would
//! have been sent. This file's tests are the model: `Stage` there adds a model terminal that
//! checks the bytes produce the grid. `term`'s tests show the other half, a real `Terminal` on a
//! pty.

use crate::anim::Wake;
use crate::grid::{diff, synchronized, Grid};
use crate::image::{Layer, Placed, Shown};
use crate::input::{Event, Parser};
use crate::term::{terminated, Modes, Polled, Size, Terminal};
use std::io;
use std::os::fd::RawFd;

/// What the loop drives.
pub trait App {
    /// What the app ends the loop with: why it left, or its result.
    type End;

    /// Draw the frame for `now`, at `screen.size()`. `screen.shown()` is `None` when the loop
    /// will draw this frame whole.
    fn frame(&mut self, now: f64, screen: &Screen) -> Frame;

    /// The frame is on its way to the terminal: say when the next one is due if nothing happens
    /// before, or end the loop. `now` is the frame's.
    fn next(&mut self, now: f64, screen: &mut Screen) -> Next<Self::End>;

    /// The person did something, or the terminal answered a query. A frame follows.
    fn input(&mut self, event: Event, now: f64, screen: &mut Screen);

    /// The fds whose news should wake the loop: a file watch, a child's pid fd. Asked before
    /// every sleep, so the set may change.
    fn watch(&self) -> Vec<RawFd> {
        Vec::new()
    }

    /// A watched fd is readable: read it, and say whether its news needs a frame.
    fn woke(&mut self, _fd: RawFd, _now: f64, _screen: &mut Screen) -> Redraw {
        Redraw::Now
    }
}

/// One frame: the cells, and what goes out with them.
pub struct Frame {
    pub grid: Grid,
    /// Sent after the cells, inside the same update: image placements, which a terminal draws
    /// over the cells and loses to a whole redraw.
    pub after: String,
    /// The pictures components drew over their own blank cells (a plot's body in pixels). The
    /// loop keeps them on the terminal as it keeps the cells: it sends what changed since the
    /// frame on screen (`image::Layer`), everything after a whole redraw, and a delete for a
    /// picture this frame no longer has. A picture gives way wherever the grid has something
    /// written over its cells.
    pub pictures: Vec<Shown>,
}

impl From<Grid> for Frame {
    fn from(grid: Grid) -> Frame {
        Frame { grid, after: String::new(), pictures: Vec::new() }
    }
}

/// What follows a frame.
pub enum Next<End> {
    /// Sleep until something happens, or until the wake's time if it names one.
    Sleep(Wake),
    End(End),
}

/// How soon a watched fd's news needs a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Redraw {
    Now,
    /// A frame by this time is soon enough: how a burst of file changes becomes a few frames.
    By(f64),
    /// It changed nothing that is drawn.
    No,
}

/// The app's side of the terminal: its size, the frame on it, and a way to send what is not a
/// frame.
pub struct Screen {
    size: Size,
    shown: Option<Grid>,
    /// The pictures of the frame on screen, as the terminal holds them.
    pictures: Layer,
    outbox: String,
}

impl Screen {
    pub fn size(&self) -> Size {
        self.size
    }

    /// The frame on screen. `None` before the first, after a resize and after `repaint`: the
    /// next frame is then drawn whole.
    pub fn shown(&self) -> Option<&Grid> {
        self.shown.as_ref()
    }

    /// Draw the next frame whole, not as a difference: for when something other than a frame
    /// changed what the terminal shows.
    pub fn repaint(&mut self) {
        self.shown = None;
    }

    /// Bytes for the terminal that are no frame's: a query, an image to take down. They go out
    /// before the loop next sleeps, ahead of any frame drawn after this call.
    pub fn send(&mut self, bytes: &str) {
        self.outbox.push_str(bytes);
    }

    /// Turn mouse reporting on or off while running.
    pub fn mouse(&mut self, on: bool) {
        self.send(&Modes { mouse: true, ..Modes::default() }.switch(on));
    }

    /// Put `text` on the person's clipboard (`term::clipboard`: OSC 52). False, with nothing
    /// sent, when the text is empty or over `term::CLIPBOARD_MAX`. True says it was sent, not
    /// that the terminal took it: a terminal set to refuse clipboard writes says nothing.
    pub fn copy(&mut self, text: &str) -> bool {
        match crate::term::clipboard(text) {
            Some(seq) => {
                self.send(&seq);
                true
            }
            None => false,
        }
    }

    fn resize(&mut self, size: Size) {
        self.size = size;
        self.shown = None;
    }

    /// Queue what turns the frame on screen into `frame`, as one synchronized update; nothing
    /// when they are the same.
    fn show(&mut self, frame: Frame) {
        let whole = self.shown.as_ref().is_none_or(|shown| (shown.w, shown.h) != (frame.grid.w, frame.grid.h));
        let mut cells = String::new();
        let written = diff(self.shown.as_ref(), &frame.grid, &mut cells);
        let mut after = frame.after;
        // a terminal draws a picture over its cells, and a whole redraw erased them all
        let pictures: Vec<Placed> = frame.pictures.iter().filter_map(|p| p.uncovered(&frame.grid)).collect();
        self.pictures.sync(&pictures, whole, &mut after);
        if whole || written > 0 || !after.is_empty() {
            self.outbox.push_str(&synchronized(&(cells + &after)));
        }
        self.shown = Some(frame.grid);
    }

    /// The loop is over: its pictures come down, since nothing will draw over them again.
    fn close(&mut self) {
        self.pictures.clear(&mut self.outbox);
    }
}

/// The loop's state between turns, with the terminal and the clock left out: `run` supplies
/// them, and so can a test (the module docs, "Testing an app").
pub struct Loop {
    parser: Parser,
    screen: Screen,
    /// When to stop sleeping with nothing having happened.
    wake: Wake,
}

impl Loop {
    /// `parser`: the one that has read this terminal's input so far, when something was read
    /// before the loop (a capability probe); a sequence cut in half there ends here.
    pub fn new(parser: Parser, size: Size) -> Loop {
        Loop { parser, screen: Screen { size, shown: None, pictures: Layer::new(), outbox: String::new() }, wake: Wake::default() }
    }

    /// Draw the frame for `now` and ask the app what follows. `Some`: the app ended the loop.
    pub fn frame<A: App>(&mut self, app: &mut A, now: f64) -> Option<A::End> {
        let frame = app.frame(now, &self.screen);
        self.screen.show(frame);
        match app.next(now, &mut self.screen) {
            Next::End(end) => {
                self.screen.close();
                Some(end)
            }
            Next::Sleep(wake) => {
                self.wake = wake;
                // a half-read escape sequence is given up on, and a lone ESC becomes the Esc
                // key, once the parser's quiet period is over
                self.wake.merge(Wake { at: self.parser.deadline() });
                None
            }
        }
    }

    /// How long the terminal may sleep from `now`, as `Terminal::poll` takes it: milliseconds,
    /// -1 for until something happens.
    pub fn timeout_ms(&self, now: f64) -> i32 {
        self.wake.timeout_ms(now)
    }

    /// Take what the terminal's `poll` found at `now`. True: a frame is due. False: all that
    /// happened is news that can wait, so sleep again.
    pub fn woke<A: App>(&mut self, app: &mut A, polled: Polled, now: f64) -> bool {
        if self.can_wait(app, &polled, now) {
            return false;
        }
        if let Some(size) = polled.resized {
            self.screen.resize(size);
        }
        let mut events = self.parser.feed(&polled.input, now);
        events.extend(self.parser.flush(now));
        for event in events {
            app.input(event, now, &mut self.screen);
        }
        true
    }

    /// Hand the readable fds to the app. True when they are all that happened and none needs a
    /// frame now; the wake moves up to the earliest time one of them asked for.
    fn can_wait<A: App>(&mut self, app: &mut A, polled: &Polled, now: f64) -> bool {
        let asked: Vec<Redraw> = polled.ready.iter().map(|&fd| app.woke(fd, now, &mut self.screen)).collect();
        for redraw in &asked {
            if let Redraw::By(t) = redraw {
                self.wake.at(*t);
            }
        }
        let only_fds = !asked.is_empty() && polled.input.is_empty() && polled.resized.is_none();
        only_fds && !asked.contains(&Redraw::Now)
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// The bytes queued for the terminal since the last call.
    pub fn take_output(&mut self) -> String {
        std::mem::take(&mut self.screen.outbox)
    }
}

/// Run `app` on `term` until it ends the loop (`Some` of what it ended with) or SIGTERM or
/// SIGHUP does (`None`). `clock` gives seconds on any monotonic clock: every `now` the app sees
/// comes from it. An error is the terminal's: it went away, or a write failed.
///
/// The terminal is the caller's before and after: entering it, a probe before the loop (whose
/// `parser` the loop goes on with) and restoring it, by dropping it, are not the loop's.
pub fn run<A: App>(term: &mut Terminal, parser: Parser, app: &mut A, clock: impl Fn() -> f64) -> io::Result<Option<A::End>> {
    let mut ui = Loop::new(parser, term.size());
    loop {
        let ended = ui.frame(app, clock());
        let signalled = terminated();
        if signalled {
            // the loop ends without the app's say: its pictures come down all the same
            ui.screen.close();
        }
        term.write(&ui.take_output())?;
        if ended.is_some() || signalled {
            return Ok(ended);
        }
        sleep(term, &mut ui, app, &clock)?;
    }
}

/// Sleep until a frame is due: through news that can wait, with what the app sent meanwhile
/// written out.
fn sleep<A: App>(term: &mut Terminal, ui: &mut Loop, app: &mut A, clock: &impl Fn() -> f64) -> io::Result<()> {
    loop {
        let polled = term.poll(&app.watch(), ui.timeout_ms(clock()))?;
        let due = ui.woke(app, polled, clock());
        term.write(&ui.take_output())?;
        if due {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::assert_lines;
    use crate::grid::oracle::Vt;
    use crate::image::{Image, Picture};
    use crate::input::{Key, MouseKind};
    use crate::layout::Rect;
    use crate::select::{highlight, is_rule, unit_at, Clicks, Look, Selection, Unit};
    use crate::term::pty::Pty;
    use crate::{Rgb, Style};

    const GROUND: Rgb = Rgb(30, 35, 38);
    const INK: Rgb = Rgb(211, 198, 170);
    const MARK: Rgb = Rgb(230, 126, 128);
    const NAMES: &[(&str, Rgb)] = &[("ground", GROUND), ("ink", INK), ("mark", MARK)];

    /// An app small enough to read whole. It counts `+` keys (Esc resets), shows the last paste
    /// on its second row, marks the cell last clicked, and has a key for each thing an app can
    /// ask of the `Screen`.
    #[derive(Default)]
    struct Pad {
        count: u32,
        pasted: String,
        clicked: Option<(u16, u16)>,
        /// The glyph that was on screen under the last click.
        clicked_on: String,
        quit: bool,
        /// Leave by itself once this holds, for a session nobody types `q` into.
        leave_when: Option<fn(&Pad) -> bool>,
        /// Ask for a frame this long after each one.
        tick: Option<f64>,
        frames: u32,
        /// A watched fd and what its news is worth; `rings` counts the times it was readable.
        bell: Option<(RawFd, Redraw)>,
        rings: u32,
        /// Sent after the cells of every frame.
        image: String,
        /// A picture two cells wide in every frame: its pixels' value, and the row it is on.
        picture: Option<(u8, u16)>,
        /// The range a drag covers, highlighted; copied when the button comes up.
        selected: Option<Selection>,
        /// The count of clicks on one cell, and what the copies carried.
        clicks: Clicks,
        copied: Vec<String>,
    }

    impl App for Pad {
        type End = u32;

        fn frame(&mut self, _now: f64, screen: &Screen) -> Frame {
            self.frames += 1;
            let mut grid = Grid::new(screen.size().cols, screen.size().rows);
            let text = Style::fg(INK).on(GROUND);
            grid.fill(grid.area(), text);
            grid.put(0, 0, &format!("count {} rings {}", self.count, self.rings), text.bold());
            grid.put(0, 1, &self.pasted, text);
            if let Some((x, y)) = self.clicked {
                grid.put(x, y, "x", Style::fg(GROUND).on(MARK));
            }
            if let Some(sel) = &self.selected {
                let area = grid.area();
                highlight(&mut grid, sel, area, Look { ground: MARK, ink: GROUND });
            }
            let pictures = self.picture.iter().map(|&(value, row)| picture(value, row, grid.area()).shown("p")).collect();
            Frame { grid, after: self.image.clone(), pictures }
        }

        fn next(&mut self, now: f64, _screen: &mut Screen) -> Next<u32> {
            if self.quit || self.leave_when.is_some_and(|holds| holds(self)) {
                return Next::End(self.count);
            }
            Next::Sleep(Wake { at: self.tick.map(|every| now + every) })
        }

        fn input(&mut self, event: Event, now: f64, screen: &mut Screen) {
            match event {
                Event::Key(Key::Char('+'), _) => self.count += 1,
                Event::Key(Key::Esc, _) => self.count = 0,
                Event::Key(Key::Char('q'), _) => self.quit = true,
                Event::Key(Key::Char('m'), _) => screen.mouse(true),
                Event::Key(Key::Char('r'), _) => screen.repaint(),
                Event::Key(Key::Char('?'), _) => screen.send("\x1b_Gi=1,a=q\x1b\\"),
                Event::Key(Key::Char('!'), _) => panic!("the app broke (a test of the panic hook: expected)"),
                Event::Mouse { kind: MouseKind::Press(0), x, y, .. } => {
                    self.clicked = Some((x, y));
                    let mut buf = [0u8; 4];
                    self.clicked_on = screen.shown().and_then(|g| g.get(x, y)).map(|c| c.sym.as_str(&mut buf).to_string()).unwrap_or_default();
                }
                Event::Mouse { kind: MouseKind::Press(2), x, y, .. } => self.selected = Some(Selection::new((x, y), (x, y))),
                Event::Mouse { kind: MouseKind::Drag(2), x, y, .. } => self.selected = self.selected.map(|s| Selection::new(s.anchor, (x, y))),
                // the right button comes up: a drag copies its range, a second click on one
                // cell the word there
                Event::Mouse { kind: MouseKind::Release(2), x, y, .. } => {
                    let Some(shown) = screen.shown().cloned() else { return };
                    if self.selected.is_some_and(|s| s.anchor == s.head) {
                        self.selected = None;
                        if self.clicks.click((x, y), now) == 2 {
                            self.selected = unit_at(&shown, x, y, Unit::Word, shown.area());
                        }
                    }
                    if let Some(sel) = self.selected {
                        let text = sel.text(&shown, shown.area(), is_rule);
                        if screen.copy(&text) {
                            self.copied.push(text);
                        }
                    }
                }
                Event::Paste(text) => self.pasted = text,
                _ => {}
            }
        }

        fn watch(&self) -> Vec<RawFd> {
            self.bell.iter().map(|(fd, _)| *fd).collect()
        }

        fn woke(&mut self, fd: RawFd, _now: f64, _screen: &mut Screen) -> Redraw {
            let (bell, worth) = self.bell.expect("woke without a watch");
            assert_eq!(fd, bell);
            let mut buf = [0u8; 16];
            unsafe { libc::read(fd, buf.as_mut_ptr() as *mut _, buf.len()) };
            self.rings += 1;
            worth
        }
    }

    /// A picture over cells 4 and 5 of `row`, 4x8 pixels a cell, every byte `value`.
    fn picture(value: u8, row: u16, clip: Rect) -> Picture {
        Picture { image: Image::from_rgba(8, 8, vec![value; 8 * 8 * 4]).into(), rect: Rect::new(4, row, 2, 1), clip, ground: GROUND }
    }

    fn size(cols: u16, rows: u16) -> Size {
        Size { cols, rows, px_w: 0, px_h: 0 }
    }

    fn typed(bytes: &[u8]) -> Polled {
        Polled { input: bytes.to_vec(), ..Polled::default() }
    }

    /// A `Loop` with a model terminal on the other end. The test holds the clock: each call is
    /// one turn of `run`, and after each the model terminal must show the loop's grid.
    struct Stage {
        ui: Loop,
        vt: Vt,
        /// What the last turn sent.
        sent: String,
    }

    impl Stage {
        /// The first frame, at time 0.
        fn open(app: &mut Pad, cols: u16, rows: u16) -> Stage {
            let mut stage = Stage { ui: Loop::new(Parser::new(), size(cols, rows)), vt: Vt::junk(cols, rows), sent: String::new() };
            stage.frame(app, 0.0);
            stage
        }

        fn frame(&mut self, app: &mut Pad, now: f64) -> Option<u32> {
            let ended = self.ui.frame(app, now);
            self.deliver();
            self.vt.assert_shows(self.ui.screen().shown().unwrap(), &self.sent);
            ended
        }

        /// The terminal's `poll` found `polled` at `now`; a frame follows if one is due.
        fn turn(&mut self, app: &mut Pad, polled: Polled, now: f64) -> bool {
            if let Some(size) = polled.resized {
                self.vt.resize(size.cols, size.rows);
            }
            self.sent.clear();
            let due = self.ui.woke(app, polled, now);
            self.deliver();
            if due {
                let before = std::mem::take(&mut self.sent);
                self.frame(app, now);
                self.sent.insert_str(0, &before);
            }
            due
        }

        fn deliver(&mut self) {
            self.sent = self.ui.take_output();
            self.vt.feed(&self.sent);
        }

        fn screen(&self) -> String {
            self.ui.screen().shown().unwrap().to_styled_text(NAMES)
        }
    }

    #[test]
    fn the_first_frame_is_drawn_whole_in_one_update() {
        let mut pad = Pad::default();
        let stage = Stage::open(&mut pad, 16, 3);
        assert_lines(
            &stage.screen(),
            &[
                "count 0 rings 0",
                "",
                "",
                "",
                "aaaaaaaaaaaaaaab",
                "bbbbbbbbbbbbbbbb",
                "bbbbbbbbbbbbbbbb",
                "",
                "a = ink on ground bold",
                "b = ink on ground",
            ],
        );
        assert!(stage.sent.starts_with("\x1b[?2026h\x1b[0m\x1b[H\x1b[2J"), "an update that starts by clearing: {:?}", stage.sent);
        assert!(stage.sent.ends_with("\x1b[?2026l"));
        assert_eq!(stage.sent.matches("\x1b[?2026h").count(), 1);
    }

    #[test]
    fn a_key_changes_the_frame_and_only_the_changed_cell_is_written() {
        let mut pad = Pad::default();
        let mut stage = Stage::open(&mut pad, 16, 3);
        assert!(stage.turn(&mut pad, typed(b"+"), 0.1));
        assert_eq!(stage.screen().lines().next(), Some("count 1 rings 0"));
        assert_eq!(stage.sent, "\x1b[?2026h\x1b[0m\x1b[1;7H\x1b[1;38;2;211;198;170;48;2;30;35;38m1\x1b[0m\x1b[?2026l");
    }

    #[test]
    fn a_frame_like_the_one_on_screen_writes_nothing() {
        let mut pad = Pad::default();
        let mut stage = Stage::open(&mut pad, 16, 3);
        // a key the app has no use for, then a wake with nothing to read
        assert!(stage.turn(&mut pad, typed(b"z"), 0.1));
        assert_eq!(stage.sent, "");
        assert!(stage.turn(&mut pad, Polled::default(), 0.2));
        assert_eq!(stage.sent, "");
        assert_eq!(pad.frames, 3, "the app was still asked for each frame");
    }

    /// A drag reaches the app as a press, moves and a release, each with its cell; the range
    /// shows while the button is down and after, and the copy goes out once, when it comes up.
    #[test]
    fn a_drag_selects_and_its_text_is_copied_once_when_the_button_comes_up() {
        let mut pad = Pad::default();
        let mut stage = Stage::open(&mut pad, 16, 3);
        // the right button (2) down on the c of count, dragged to the 0 after "rings"
        stage.turn(&mut pad, typed(b"\x1b[<2;1;1M\x1b[<34;4;1M\x1b[<34;15;1M"), 0.1);
        assert_eq!(stage.vt.clipboard, [""; 0], "nothing is copied while the button is down");
        assert_lines(
            &stage.screen(),
            &[
                "count 0 rings 0",
                "",
                "",
                "",
                "aaaaaaaaaaaaaaab",
                "bbbbbbbbbbbbbbbb",
                "bbbbbbbbbbbbbbbb",
                "",
                "a = ground on mark bold",
                "b = ink on ground",
            ],
        );
        stage.turn(&mut pad, typed(b"\x1b[<2;15;1m"), 0.2);
        assert_eq!(stage.vt.clipboard, ["count 0 rings 0"]);
        assert_eq!(pad.copied, ["count 0 rings 0"]);
        // a later frame copies nothing more, and the range is still shown
        stage.turn(&mut pad, typed(b"+"), 0.3);
        assert_eq!(stage.vt.clipboard.len(), 1);
        assert!(stage.screen().contains("ground on mark"), "{}", stage.screen());
    }

    #[test]
    fn a_double_click_selects_the_word_under_it_and_copies_it() {
        let mut pad = Pad::default();
        let mut stage = Stage::open(&mut pad, 16, 3);
        stage.turn(&mut pad, typed(b"\x1b[<2;10;1M\x1b[<2;10;1m"), 0.1);
        assert_eq!(stage.vt.clipboard, [""; 0], "one click copies nothing");
        stage.turn(&mut pad, typed(b"\x1b[<2;10;1M\x1b[<2;10;1m"), 0.3);
        assert_eq!(stage.vt.clipboard, ["rings"]);
        assert_lines(
            &stage.screen(),
            &[
                "count 0 rings 0",
                "",
                "",
                "",
                "aaaaaaaabbbbbaac",
                "cccccccccccccccc",
                "cccccccccccccccc",
                "",
                "a = ink on ground bold",
                "b = ground on mark bold",
                "c = ink on ground",
            ],
        );
    }

    /// A copy is refused, and nothing is sent, when there is nothing to copy or too much.
    #[test]
    fn an_empty_or_oversized_copy_sends_nothing() {
        let mut ui = Loop::new(Parser::new(), size(4, 1));
        assert!(!ui.screen.copy(""));
        assert!(!ui.screen.copy(&"x".repeat(crate::term::CLIPBOARD_MAX + 1)));
        assert_eq!(ui.take_output(), "");
        assert!(ui.screen.copy(&"x".repeat(crate::term::CLIPBOARD_MAX)));
        let mut vt = Vt::junk(4, 1);
        vt.feed(&ui.take_output());
        assert_eq!(vt.clipboard[0].len(), crate::term::CLIPBOARD_MAX);
    }

    #[test]
    fn a_click_reaches_the_app_with_its_cell_and_the_frame_under_it() {
        let mut pad = Pad::default();
        let mut stage = Stage::open(&mut pad, 16, 3);
        // SGR mouse: left button down, then up, at column 3, row 1 (1-based on the wire)
        stage.turn(&mut pad, typed(b"\x1b[<0;3;1M\x1b[<0;3;1m"), 0.1);
        assert_eq!((pad.clicked, pad.clicked_on.as_str()), (Some((2, 0)), "u"), "the u of count was under the pointer");
        assert_lines(
            &stage.screen(),
            &[
                "coxnt 0 rings 0",
                "",
                "",
                "",
                "aabaaaaaaaaaaaac",
                "cccccccccccccccc",
                "cccccccccccccccc",
                "",
                "a = ink on ground bold",
                "b = ground on mark",
                "c = ink on ground",
            ],
        );
    }

    #[test]
    fn a_paste_arrives_as_one_event_however_the_terminal_split_it() {
        let mut pad = Pad::default();
        let mut stage = Stage::open(&mut pad, 16, 3);
        stage.turn(&mut pad, typed(b"\x1b[200~two "), 0.1);
        assert_eq!(pad.pasted, "", "an open paste is no event yet");
        stage.turn(&mut pad, typed(b"reads+q\x1b[201~"), 0.2);
        assert_eq!(pad.pasted, "two reads+q");
        assert_eq!((pad.count, pad.quit), (0, false), "pasted text is not typed");
        assert_eq!(stage.screen().lines().nth(1), Some("two reads+q"));
    }

    #[test]
    fn a_resize_redraws_the_frame_whole_at_the_new_size() {
        let mut pad = Pad { pasted: "kept".into(), ..Pad::default() };
        let mut stage = Stage::open(&mut pad, 16, 3);
        assert!(stage.turn(&mut pad, Polled { resized: Some(size(8, 2)), ..Polled::default() }, 0.1));
        assert_lines(&stage.screen(), &["count 0", "kept", "", "aaaaaaaa", "bbbbbbbb", "", "a = ink on ground bold", "b = ink on ground"]);
        assert!(stage.sent.contains("\x1b[2J"), "the terminal's old contents are cleared: {:?}", stage.sent);
        assert_eq!(stage.ui.screen().size(), size(8, 2));
    }

    /// SIGWINCH with the size it already had (a font change that keeps the grid, a multiplexer
    /// reattaching): what the terminal holds is its own choice, so the frame is drawn whole.
    #[test]
    fn a_resize_to_the_same_size_still_redraws_whole() {
        let mut pad = Pad::default();
        let mut stage = Stage::open(&mut pad, 16, 3);
        let first = stage.sent.clone();
        assert!(stage.turn(&mut pad, Polled { resized: Some(size(16, 3)), ..Polled::default() }, 0.1));
        assert_eq!(stage.sent, first);
    }

    #[test]
    fn a_lone_esc_is_the_esc_key_once_the_quiet_period_has_passed() {
        let mut pad = Pad { count: 5, ..Pad::default() };
        let mut stage = Stage::open(&mut pad, 16, 3);
        assert_eq!(stage.ui.timeout_ms(0.0), -1, "nothing pending: sleep until something happens");
        stage.turn(&mut pad, typed(b"\x1b"), 1.0);
        assert_eq!(pad.count, 5, "it may be the start of an arrow key");
        assert_eq!(stage.ui.timeout_ms(1.0), 30, "the loop wakes itself when the parser stops waiting");
        stage.turn(&mut pad, Polled::default(), 1.04);
        assert_eq!(pad.count, 0);
        assert_eq!(stage.ui.timeout_ms(1.04), -1);
    }

    #[test]
    fn an_escape_sequence_split_across_reads_is_one_key() {
        let mut pad = Pad { count: 5, ..Pad::default() };
        let mut stage = Stage::open(&mut pad, 16, 3);
        stage.turn(&mut pad, typed(b"\x1b"), 1.0);
        stage.turn(&mut pad, typed(b"[A"), 1.01);
        stage.turn(&mut pad, Polled::default(), 2.0);
        assert_eq!(pad.count, 5, "an up arrow, not Esc");
    }

    #[test]
    fn the_app_names_the_time_of_its_next_frame() {
        let mut pad = Pad { tick: Some(0.5), ..Pad::default() };
        let mut stage = Stage::open(&mut pad, 16, 3);
        assert_eq!(stage.ui.timeout_ms(0.0), 500);
        assert_eq!(stage.ui.timeout_ms(0.4), 100);
        assert_eq!(stage.ui.timeout_ms(0.7), 0, "overdue: do not sleep");
        stage.turn(&mut pad, Polled::default(), 0.5);
        assert_eq!((pad.frames, stage.ui.timeout_ms(0.5)), (2, 500), "the frame at the wake names the next");
    }

    /// A pipe for the app to watch, and the `bell` that says what its news is worth. A `Stage`
    /// test never writes to it: the stage plays `poll` and says the fd is readable.
    fn bell(worth: Redraw) -> ((io::PipeReader, io::PipeWriter), Option<(RawFd, Redraw)>) {
        use std::os::fd::AsRawFd;
        let (rx, tx) = io::pipe().unwrap();
        unsafe { libc::fcntl(rx.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
        let fd = rx.as_raw_fd();
        ((rx, tx), Some((fd, worth)))
    }

    /// What `poll` finds when the pad's watched fd is readable.
    fn rung(pad: &Pad) -> Polled {
        Polled { ready: pad.watch(), ..Polled::default() }
    }

    #[test]
    fn a_watched_fd_with_news_gets_a_frame() {
        let (_pipe, bell) = bell(Redraw::Now);
        let mut pad = Pad { bell, ..Pad::default() };
        let mut stage = Stage::open(&mut pad, 16, 3);
        let news = rung(&pad);
        assert!(stage.turn(&mut pad, news, 0.1));
        assert_eq!(stage.screen().lines().next(), Some("count 0 rings 1"));
    }

    #[test]
    fn news_that_changes_nothing_drawn_lets_the_loop_sleep_on() {
        let (_pipe, bell) = bell(Redraw::No);
        let mut pad = Pad { bell, tick: Some(5.0), ..Pad::default() };
        let mut stage = Stage::open(&mut pad, 16, 3);
        let news = rung(&pad);
        assert!(!stage.turn(&mut pad, news, 0.1));
        assert_eq!((pad.rings, pad.frames), (1, 1), "the app read the fd; no frame was drawn");
        assert_eq!(stage.ui.timeout_ms(0.1), 4900, "the sleep goes on to the time the app named");
    }

    #[test]
    fn news_that_can_wait_gets_its_frame_by_the_time_it_named() {
        let (_pipe, bell) = bell(Redraw::By(0.25));
        let mut pad = Pad { bell, ..Pad::default() };
        let mut stage = Stage::open(&mut pad, 16, 3);
        for now in [0.1, 0.15, 0.2] {
            let news = rung(&pad);
            assert!(!stage.turn(&mut pad, news, now));
        }
        assert_eq!((pad.rings, pad.frames), (3, 1), "three changes, no frame yet");
        assert_eq!(stage.ui.timeout_ms(0.2), 50);
        assert!(stage.turn(&mut pad, Polled::default(), 0.25));
        assert_eq!(stage.screen().lines().next(), Some("count 0 rings 3"));
    }

    #[test]
    fn news_that_can_wait_does_not_hold_back_a_key() {
        let (_pipe, bell) = bell(Redraw::By(9.0));
        let mut pad = Pad { bell, ..Pad::default() };
        let mut stage = Stage::open(&mut pad, 16, 3);
        let news = Polled { input: b"+".to_vec(), ..rung(&pad) };
        assert!(stage.turn(&mut pad, news, 0.1));
        assert_eq!(stage.screen().lines().next(), Some("count 1 rings 1"));
    }

    #[test]
    fn what_the_app_sends_goes_out_ahead_of_the_next_frame() {
        let mut pad = Pad::default();
        let mut stage = Stage::open(&mut pad, 16, 3);
        stage.turn(&mut pad, typed(b"?+"), 0.1);
        assert!(stage.sent.starts_with("\x1b_Gi=1,a=q\x1b\\\x1b[?2026h"), "the query, then the frame: {:?}", stage.sent);
        assert_eq!(stage.vt.graphics, ["i=1,a=q"]);
    }

    #[test]
    fn the_app_switches_mouse_reporting_through_the_screen() {
        let mut pad = Pad::default();
        let mut stage = Stage::open(&mut pad, 16, 3);
        assert_eq!(stage.vt.modes(), "main screen, cursor shown, modes none, key level 0");
        stage.turn(&mut pad, typed(b"m"), 0.1);
        assert_eq!(stage.vt.modes(), "main screen, cursor shown, modes 1000 1002 1003 1006, key level 0");
    }

    #[test]
    fn a_repaint_draws_the_same_frame_whole() {
        let mut pad = Pad::default();
        let mut stage = Stage::open(&mut pad, 16, 3);
        let first = stage.sent.clone();
        stage.turn(&mut pad, typed(b"r"), 0.1);
        assert_eq!(stage.sent, first);
    }

    /// A frame's pictures are the loop's to keep on the terminal, as its cells are. Each step:
    /// what the app's frame has, and the graphics commands the turn sent.
    #[test]
    fn the_loop_keeps_a_frames_pictures_on_the_terminal() {
        let mut pad = Pad { picture: Some((0, 2)), ..Pad::default() };
        let mut stage = Stage::open(&mut pad, 12, 5);
        let mut seen = 0;
        let mut sent = |stage: &Stage| {
            let new: Vec<String> = stage.vt.graphics[seen..].iter().map(|c| c.split(',').take(2).collect::<Vec<_>>().join(",")).collect();
            seen = stage.vt.graphics.len();
            new
        };
        assert_eq!(sent(&stage), ["a=T,q=2"], "the first frame: its pixels, placed");
        assert!(stage.sent.ends_with("\x1b\\\x1b[?2026l"), "inside the frame's update: {:?}", stage.sent);
        stage.frame(&mut pad, 0.1);
        assert_eq!(sent(&stage), [""; 0], "the same frame again: nothing");
        pad.picture = Some((0, 3));
        stage.frame(&mut pad, 0.2);
        assert_eq!(sent(&stage), ["a=d,d=i", "a=p,q=2"], "moved a row: its placement off, placed again, no pixels");
        pad.picture = Some((7, 3));
        stage.frame(&mut pad, 0.3);
        assert_eq!(sent(&stage), ["a=T,q=2"], "new pixels: sent under the same id");
        pad.clicked = Some((4, 3));
        stage.frame(&mut pad, 0.4);
        assert_eq!(sent(&stage), ["a=d,d=i", "a=p,q=2"], "a mark written on its first cell: it keeps the other");
        assert!(stage.vt.graphics.last().unwrap().contains(",c=1,r=1"), "{:?}", stage.vt.graphics.last());
        assert!(stage.turn(&mut pad, Polled { resized: Some(size(14, 5)), ..Polled::default() }, 0.5));
        assert_eq!(sent(&stage), ["a=T,q=2"], "a whole redraw erased it: sent again");
        pad.picture = None;
        stage.frame(&mut pad, 0.6);
        assert_eq!(sent(&stage), ["a=d,d=I"], "gone from the frame: deleted");
        pad.picture = Some((7, 3));
        stage.frame(&mut pad, 0.7);
        sent(&stage);
        pad.quit = true;
        assert!(stage.frame(&mut pad, 0.8).is_some());
        assert_eq!(sent(&stage), ["a=d,d=I"], "the loop ended: its picture comes down");
    }

    #[test]
    fn what_a_frame_sends_after_its_cells_is_inside_the_same_update() {
        let mut pad = Pad { image: "\x1b_Ga=p,i=7\x1b\\".into(), ..Pad::default() };
        let mut stage = Stage::open(&mut pad, 16, 3);
        assert!(stage.sent.ends_with(" \x1b[0m\x1b_Ga=p,i=7\x1b\\\x1b[?2026l"), "cells, image, end of update: {:?}", stage.sent);
        // with no cell changed, the image still goes
        stage.turn(&mut pad, Polled::default(), 0.1);
        assert_eq!(stage.sent, "\x1b[?2026h\x1b[0m\x1b[0m\x1b_Ga=p,i=7\x1b\\\x1b[?2026l");
        assert_eq!(stage.vt.graphics.len(), 2);
    }

    #[test]
    fn the_app_ends_the_loop_with_its_result() {
        let mut pad = Pad::default();
        let mut stage = Stage::open(&mut pad, 16, 3);
        stage.ui.woke(&mut pad, typed(b"++q"), 0.1);
        assert_eq!(stage.frame(&mut pad, 0.1), Some(2), "the last frame is drawn, then the loop ends");
        assert_eq!(stage.screen().lines().next(), Some("count 2 rings 0"));
    }

    // --- `run` itself, on a pty: the same app, a real `Terminal`, the real clock ---

    /// Run `pad` on the pty until it ends, with what is typed already waiting.
    fn run_on(pty: &mut Pty, term: &mut Terminal, pad: &mut Pad, typed: &[u8]) -> io::Result<Option<u32>> {
        pty.type_in(typed);
        let clock = std::time::Instant::now();
        run(term, Parser::new(), pad, || clock.elapsed().as_secs_f64())
    }

    #[test]
    fn a_session_on_a_pty_from_entering_to_leaving() {
        let mut pty = Pty::open(16, 3);
        let mut vt = Vt::junk(16, 3);
        let mut term = pty.enter(Modes { mouse: true, paste: true, ..Modes::default() });
        let mut pad = Pad::default();
        let ended = run_on(&mut pty, &mut term, &mut pad, b"++\x1b[<0;3;1M\x1b[<0;3;1m\x1b[200~hi\x1b[201~q");
        assert_eq!(ended.unwrap(), Some(2));

        let drawn = pty.written();
        vt.feed(&drawn);
        assert_eq!(vt.modes(), "alt screen, cursor hidden, modes 1000 1002 1003 1006 2004, key level 0");
        let mut last = Grid::new(16, 3);
        let text = Style::fg(INK).on(GROUND);
        last.fill(last.area(), text);
        last.put(0, 0, "count 2 rings 0", text.bold());
        last.put(0, 1, "hi", text);
        last.put(2, 0, "x", Style::fg(GROUND).on(MARK));
        vt.assert_shows(&last, &drawn);

        drop(term);
        vt.feed(&pty.written());
        assert_eq!(vt.modes(), "main screen, cursor shown, modes none, key level 0");
        assert!(!pty.is_raw());
    }

    #[test]
    fn run_sleeps_until_the_time_the_app_named() {
        let mut pty = Pty::open(16, 3);
        let mut term = pty.enter(Modes::default());
        // nothing is typed: only the 2 ms wake moves the loop along
        let mut pad = Pad { tick: Some(0.002), leave_when: Some(|pad| pad.frames == 3), ..Pad::default() };
        let clock = std::time::Instant::now();
        assert_eq!(run_on(&mut pty, &mut term, &mut pad, b"").unwrap(), Some(0));
        let took = clock.elapsed().as_secs_f64();
        assert!((0.004..1.0).contains(&took), "three frames with a sleep of 2 ms between them, not {took} s");
    }

    #[test]
    fn run_wakes_for_a_watched_fd() {
        use std::io::Write;
        let mut pty = Pty::open(16, 3);
        let mut term = pty.enter(Modes::default());
        let ((_rx, mut tx), bell) = bell(Redraw::Now);
        tx.write_all(b"!").unwrap();
        // nothing is typed and no wake is asked for: only the pipe ends the first sleep
        let mut pad = Pad { bell, leave_when: Some(|pad| pad.rings == 1), ..Pad::default() };
        assert_eq!(run_on(&mut pty, &mut term, &mut pad, b"").unwrap(), Some(0));
        assert_eq!(pad.frames, 2);
    }

    #[test]
    fn a_terminal_that_goes_away_ends_run_with_its_error() {
        let pty = Pty::open(16, 3);
        let mut term = pty.enter(Modes::default());
        let _slave = pty.hang_up();
        let clock = std::time::Instant::now();
        let ended = run(&mut term, Parser::new(), &mut Pad::default(), || clock.elapsed().as_secs_f64());
        assert!(ended.is_err(), "the write of the first frame fails, or the poll after it: either way run returns");
    }

    #[test]
    fn a_panic_in_the_app_restores_the_terminal() {
        let mut pty = Pty::open(16, 3);
        let mut vt = Vt::junk(16, 3);
        let mut term = pty.enter(Modes { mouse: true, kitty_keys: true, focus: true, paste: true });
        let mut pad = Pad::default();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_on(&mut pty, &mut term, &mut pad, b"+!")));
        assert!(panicked.is_err());
        assert!(!pty.is_raw(), "restored by the panic hook, with the terminal not yet dropped");
        vt.feed(&pty.written());
        assert_eq!(vt.modes(), "main screen, cursor shown, modes none, key level 0");
        drop(term);
        assert_eq!(pty.written(), "", "nothing is left for the drop to do");
    }

    #[test]
    fn sigterm_ends_run_and_the_terminal_is_restored_by_its_owner() {
        let mut pty = Pty::open(16, 3);
        let mut term = pty.enter(Modes::default());
        // the handler is installed once a terminal is entered; the signal waits in the pipe
        unsafe { libc::raise(libc::SIGTERM) };
        let ended = run_on(&mut pty, &mut term, &mut Pad::default(), b"");
        crate::term::forget_termination();
        assert_eq!(ended.unwrap(), None);
        assert!(pty.is_raw(), "run leaves the terminal entered");
        drop(term);
        assert!(!pty.is_raw());
    }
}
