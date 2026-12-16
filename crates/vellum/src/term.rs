//! The terminal: raw mode, alternate screen, modes on and off, size, SIGWINCH, and a poll over its
//! input plus any extra fds the app watches (inotify). Restores everything on drop and on panic.
//!
//! A terminal is a pair of file descriptors on a tty: the process's own (`Terminal::enter`) or
//! any other, such as a pty's slave in a test (`Terminal::enter_on`). Nothing here is tied to
//! fds 0 and 1, and several terminals can be live in one process. `run` is the loop built on
//! this; the tests at the end of this file are the model for driving a terminal through a pty.

use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Write};
use std::marker::PhantomData;
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};

#[derive(Clone, Copy, Debug, Default)]
pub struct Modes {
    /// SGR mouse reporting. Off by default: with it on, Zellij hands drags to the app and
    /// double-click selection of `mg:` tokens stops working inside the pane.
    pub mouse: bool,
    /// Kitty keyboard protocol, flag 1 (disambiguate): ctrl-i vs tab, esc vs alt.
    pub kitty_keys: bool,
    /// Focus in/out reports (mode 1004): the gradient ring only flows while the pane has focus.
    pub focus: bool,
    pub paste: bool,
}

impl Modes {
    /// The escape sequences that turn these modes on, or off.
    pub fn switch(&self, on: bool) -> String {
        let mut s = String::new();
        let hl = if on { 'h' } else { 'l' };
        if self.focus {
            s += &format!("\x1b[?1004{hl}");
        }
        if self.paste {
            s += &format!("\x1b[?2004{hl}");
        }
        if self.mouse {
            s += &format!("\x1b[?1000{hl}\x1b[?1002{hl}\x1b[?1003{hl}\x1b[?1006{hl}");
        }
        if self.kitty_keys {
            s += if on { "\x1b[>1u" } else { "\x1b[<u" };
        }
        s
    }
}

/// The most text one [`clipboard`] sequence carries, in bytes: its base64 is then at most
/// 100 000 bytes. Why a bound at all: a terminal and a multiplexer each buffer the whole
/// sequence before acting on it and drop one they find too long, silently (inferred from their
/// documented limits, 2026-12: none was measured here); a refusal the app can report is better
/// than a copy that never arrives.
pub const CLIPBOARD_MAX: usize = 74_994;

/// The sequence that puts `text` on the person's clipboard: OSC 52, to the clipboard selection
/// `c`. It is the one copy that works wherever the terminal is, since the terminal does the
/// copying: over ssh, in a multiplexer that passes it on, in a browser's terminal. The payload
/// is base64, so nothing in the text can end the sequence early, and it goes out in one piece.
/// `None` for an empty text (an empty payload clears the clipboard) and for one over
/// [`CLIPBOARD_MAX`]. Whether the terminal accepts it is the terminal's setting; it never
/// answers, so an app cannot know.
pub fn clipboard(text: &str) -> Option<String> {
    if text.is_empty() || text.len() > CLIPBOARD_MAX {
        return None;
    }
    Some(format!("\x1b]52;c;{}\x1b\\", crate::image::base64(text.as_bytes())))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    pub px_w: u16,
    pub px_h: u16,
}

/// What one `Terminal::poll` found. All empty: the timeout passed, or a signal interrupted the
/// wait.
#[derive(Debug, Default, PartialEq)]
pub struct Polled {
    /// The bytes the terminal sent: keys, mouse reports, pastes, replies to queries.
    pub input: Vec<u8>,
    /// The terminal's size now, when SIGWINCH said it changed.
    pub resized: Option<Size>,
    /// The extra fds that are readable.
    pub ready: Vec<RawFd>,
}

/// True once SIGTERM or SIGHUP arrived: the app should quit and drop its `Terminal`. The signal
/// is the process's, so this is too; every terminal's `poll` returns when it arrives.
pub fn terminated() -> bool {
    signals::terminated()
}

/// For the one test that sends this process a SIGTERM: the tests after it start with none.
#[cfg(test)]
pub(crate) fn forget_termination() {
    signals::forget_termination();
}

/// Every mode `enter` or the app may have turned on goes off, the style resets, the cursor shows
/// and the main screen comes back. Safe to send when some were never on, which is what lets the
/// panic hook send it without knowing what the app switched since it entered.
const RESTORE: &[u8] = b"\x1b[?1004l\x1b[?2004l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[<u\x1b[0m\x1b[?25h\x1b[?1049l";

/// What it takes to put a terminal back: the tty's settings before raw mode, and where to write.
struct Entered {
    input: RawFd,
    output: RawFd,
    cooked: libc::termios,
}

impl Entered {
    fn restore(&self) {
        unsafe {
            libc::tcsetattr(self.input, libc::TCSAFLUSH, &self.cooked);
            let mut rest = RESTORE;
            while !rest.is_empty() {
                let n = libc::write(self.output, rest.as_ptr() as *const _, rest.len());
                if n <= 0 {
                    break;
                }
                rest = &rest[n as usize..];
            }
        }
    }
}

thread_local! {
    /// The terminals this thread entered and has not restored yet. Per thread, so that a panic
    /// restores the terminals of the thread that panicked and no other's: a test that panics on
    /// purpose would otherwise tear down the terminal of a test running beside it.
    static ENTERED: RefCell<Vec<Entered>> = const { RefCell::new(Vec::new()) };
}

/// Restore the terminal entered on `input` (`None`: all of this thread's), once: the panic hook
/// and `Drop` both come here, and the second finds nothing left to do.
fn restore(input: Option<RawFd>) {
    let _ = ENTERED.try_with(|entered| {
        let mut entered = entered.borrow_mut();
        let (mine, others): (Vec<Entered>, Vec<Entered>) = entered.drain(..).partition(|e| input.is_none_or(|fd| e.input == fd));
        *entered = others;
        for e in mine {
            e.restore();
        }
    });
}

/// Restore this thread's terminals before a panic's message is printed, so the message lands on
/// the main screen in cooked mode where it can be read, not on the alternate screen about to go.
fn restore_on_panic() {
    static HOOKED: std::sync::Once = std::sync::Once::new();
    HOOKED.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore(None);
            prev(info);
        }));
    });
}

pub struct Terminal {
    input: OwnedFd,
    output: File,
    signals: signals::Pipe,
    /// Restoring looks the terminal up in its thread's list, so it must not leave the thread.
    _not_send: PhantomData<*const ()>,
}

impl Terminal {
    /// Enter the process's own terminal, stdin and stdout.
    pub fn enter(modes: Modes) -> io::Result<Terminal> {
        // what the process printed so far goes out before the first escape sequence
        io::stdout().flush()?;
        Terminal::enter_on(io::stdin().as_fd().try_clone_to_owned()?, io::stdout().as_fd().try_clone_to_owned()?, modes)
    }

    /// Enter the terminal that `input` is read from and `output` written to: both on one tty,
    /// for example two handles on a pty's slave.
    pub fn enter_on(input: OwnedFd, output: OwnedFd, modes: Modes) -> io::Result<Terminal> {
        let signals = signals::Pipe::claim()?;
        let cooked = raw_mode(input.as_raw_fd())?;
        ENTERED.with(|e| e.borrow_mut().push(Entered { input: input.as_raw_fd(), output: output.as_raw_fd(), cooked }));
        restore_on_panic();
        let mut term = Terminal { input, output: File::from(output), signals, _not_send: PhantomData };
        term.write(&format!("\x1b[?1049h\x1b[?25l\x1b[H\x1b[2J{}", modes.switch(true)))?;
        Ok(term)
    }

    pub fn write(&mut self, s: &str) -> io::Result<()> {
        self.output.write_all(s.as_bytes())
    }

    /// The size the tty reports; 80x24 when it reports none.
    pub fn size(&self) -> Size {
        unsafe {
            let mut ws: libc::winsize = std::mem::zeroed();
            if libc::ioctl(self.output.as_raw_fd(), libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_col > 0 {
                return Size { cols: ws.ws_col, rows: ws.ws_row, px_w: ws.ws_xpixel, px_h: ws.ws_ypixel };
            }
        }
        Size { cols: 80, rows: 24, px_w: 0, px_h: 0 }
    }

    /// Wait for input, a resize, a signal that ends the process, or one of the `extra` fds, up to
    /// `timeout_ms` (-1 = forever).
    pub fn poll(&mut self, extra: &[RawFd], timeout_ms: i32) -> io::Result<Polled> {
        let readable = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let mut pfds: Vec<libc::pollfd> = vec![readable(self.input.as_raw_fd()), readable(self.signals.fd())];
        pfds.extend(extra.iter().map(|&fd| readable(fd)));
        let n = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as _, timeout_ms) };
        if n < 0 {
            let e = io::Error::last_os_error();
            return if e.kind() == io::ErrorKind::Interrupted { Ok(Polled::default()) } else { Err(e) };
        }
        let (tty, signal) = (pfds[0].revents, pfds[1].revents);
        let mut input = Vec::new();
        if tty & libc::POLLIN != 0 {
            let mut buf = [0u8; 8192];
            let r = unsafe { libc::read(self.input.as_raw_fd(), buf.as_mut_ptr() as *mut _, buf.len()) };
            if r > 0 {
                input.extend_from_slice(&buf[..r as usize]);
            } else if r == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "stdin closed"));
            }
        }
        if tty & (libc::POLLHUP | libc::POLLERR) != 0 && input.is_empty() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tty hung up"));
        }
        let resized = (signal & libc::POLLIN != 0 && self.signals.take_winch()).then(|| self.size());
        let ready = extra.iter().zip(&pfds[2..]).filter(|(_, p)| p.revents & libc::POLLIN != 0).map(|(&fd, _)| fd).collect();
        Ok(Polled { input, resized, ready })
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        restore(Some(self.input.as_raw_fd()));
    }
}

/// Put the tty in raw mode; returns its settings before, for `Entered::restore`.
fn raw_mode(tty: RawFd) -> io::Result<libc::termios> {
    unsafe {
        let mut cooked: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(tty, &mut cooked) != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut raw = cooked;
        libc::cfmakeraw(&mut raw);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        libc::tcsetattr(tty, libc::TCSAFLUSH, &raw);
        Ok(cooked)
    }
}

/// SIGWINCH, SIGTERM and SIGHUP. A signal is the process's, and its handler may only touch
/// statics and write to a pipe: so each live terminal claims one of a fixed set of self-pipes,
/// and the handler writes to all of them. That wakes every terminal's `poll`; nothing here says
/// which terminal is which.
mod signals {
    use std::io;
    use std::os::fd::RawFd;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

    /// Terminals live at once in one process. A handler cannot allocate, so the set is fixed:
    /// the pane uses one, a test run one per test that is inside a pty at that moment.
    const MOST: usize = 16;

    /// A slot's pipe is made the first time the slot is claimed and never closed: a handler that
    /// read the fd just before a close would write into whatever file took the number next.
    struct Slot {
        claimed: AtomicBool,
        rx: AtomicI32,
        tx: AtomicI32,
    }

    static SLOTS: [Slot; MOST] = [const { Slot { claimed: AtomicBool::new(false), rx: AtomicI32::new(-1), tx: AtomicI32::new(-1) } }; MOST];
    static TERMINATED: AtomicBool = AtomicBool::new(false);

    const WINCH: u8 = b'w';
    const TERM: u8 = b't';

    extern "C" fn on_winch(_: libc::c_int) {
        wake_all(WINCH);
    }

    /// SIGTERM / SIGHUP: note it and wake every `poll`, so the app leaves its loop and `Drop`
    /// restores the terminal instead of the process dying in raw mode.
    extern "C" fn on_term(_: libc::c_int) {
        TERMINATED.store(true, Ordering::Relaxed);
        wake_all(TERM);
    }

    fn wake_all(why: u8) {
        unsafe {
            // a write to a full pipe fails, and the code this interrupted may be about to read
            // errno
            let errno = *libc::__errno_location();
            for slot in &SLOTS {
                let tx = slot.tx.load(Ordering::Relaxed);
                if tx >= 0 {
                    libc::write(tx, &why as *const u8 as *const _, 1);
                }
            }
            *libc::__errno_location() = errno;
        }
    }

    pub fn terminated() -> bool {
        TERMINATED.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn forget_termination() {
        TERMINATED.store(false, Ordering::Relaxed);
    }

    fn handle() {
        static HANDLED: std::sync::Once = std::sync::Once::new();
        HANDLED.call_once(|| unsafe {
            libc::signal(libc::SIGWINCH, on_winch as *const () as libc::sighandler_t);
            libc::signal(libc::SIGTERM, on_term as *const () as libc::sighandler_t);
            libc::signal(libc::SIGHUP, on_term as *const () as libc::sighandler_t);
        });
    }

    /// One terminal's self-pipe, given back when it drops.
    pub struct Pipe(&'static Slot);

    impl Pipe {
        pub fn claim() -> io::Result<Pipe> {
            let free = |s: &&Slot| s.claimed.compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed).is_ok();
            let Some(slot) = SLOTS.iter().find(free) else {
                return Err(io::Error::other(format!("more than {MOST} terminals live in one process")));
            };
            let pipe = Pipe(slot);
            if slot.tx.load(Ordering::Relaxed) < 0 {
                let mut fds = [0; 2];
                if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } != 0 {
                    return Err(io::Error::last_os_error());
                }
                slot.rx.store(fds[0], Ordering::Relaxed);
                slot.tx.store(fds[1], Ordering::Relaxed);
            }
            // a signal from before this terminal was entered is not its news
            pipe.take_winch();
            handle();
            Ok(pipe)
        }

        pub fn fd(&self) -> RawFd {
            self.0.rx.load(Ordering::Relaxed)
        }

        /// Empty the pipe; true when a SIGWINCH is among what it held.
        pub fn take_winch(&self) -> bool {
            let mut buf = [0u8; 64];
            let mut winch = false;
            loop {
                let n = unsafe { libc::read(self.fd(), buf.as_mut_ptr() as *mut _, buf.len()) };
                if n <= 0 {
                    return winch;
                }
                winch |= buf[..n as usize].contains(&WINCH);
            }
        }
    }

    impl Drop for Pipe {
        fn drop(&mut self) {
            self.0.claimed.store(false, Ordering::Relaxed);
        }
    }
}

/// A pty for tests: the slave is the tty a `Terminal` enters, the master is the emulator's side,
/// where a test types and reads what was written.
#[cfg(test)]
pub(crate) mod pty {
    use super::*;
    use std::io::Read;
    use std::os::fd::FromRawFd;
    use std::sync::{Mutex, MutexGuard};

    /// SIGWINCH is the process's: a test that sends one wakes every live terminal. A test holds
    /// this lock for as long as it holds a pty, so no other test's terminal sees its resize.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    pub struct Pty {
        master: File,
        slave: OwnedFd,
        _alone: MutexGuard<'static, ()>,
    }

    fn window(cols: u16, rows: u16) -> libc::winsize {
        libc::winsize { ws_col: cols, ws_row: rows, ws_xpixel: cols * 10, ws_ypixel: rows * 20 }
    }

    impl Pty {
        /// A pty whose window is `cols` by `rows` cells of 10x20 pixels.
        pub fn open(cols: u16, rows: u16) -> Pty {
            let alone = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let (mut master, mut slave) = (0, 0);
            let opened = unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), &window(cols, rows)) };
            assert_eq!(opened, 0, "openpty: {}", io::Error::last_os_error());
            unsafe {
                libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK);
                Pty { master: File::from_raw_fd(master), slave: OwnedFd::from_raw_fd(slave), _alone: alone }
            }
        }

        /// A `Terminal` on the slave.
        pub fn enter(&self, modes: Modes) -> Terminal {
            Terminal::enter_on(self.slave.try_clone().unwrap(), self.slave.try_clone().unwrap(), modes).unwrap()
        }

        /// Type at the terminal: the bytes an emulator sends for keys, the mouse, a paste.
        pub fn type_in(&mut self, bytes: &[u8]) {
            self.master.write_all(bytes).unwrap();
        }

        /// Everything written to the terminal since the last call.
        pub fn written(&mut self) -> String {
            let mut out = Vec::new();
            let mut buf = [0u8; 4096];
            while let Ok(n) = self.master.read(&mut buf) {
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..n]);
            }
            String::from_utf8(out).unwrap()
        }

        /// What an emulator does when its window changes: set the size, then signal. This pty is
        /// no process's controlling terminal, so the kernel signals nobody and the test does it.
        pub fn resize(&self, cols: u16, rows: u16) {
            unsafe {
                assert_eq!(libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &window(cols, rows)), 0);
                libc::raise(libc::SIGWINCH);
            }
        }

        /// The emulator's window closes.
        pub fn hang_up(self) -> OwnedFd {
            self.slave
        }

        /// Whether the tty is in raw mode: no echo, no line editing.
        pub fn is_raw(&self) -> bool {
            unsafe {
                let mut t: libc::termios = std::mem::zeroed();
                assert_eq!(libc::tcgetattr(self.slave.as_raw_fd(), &mut t), 0);
                t.c_lflag & (libc::ECHO | libc::ICANON) == 0
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::pty::Pty;
    use super::*;
    use crate::grid::oracle::Vt;

    /// A copy is one OSC 52 to the clipboard `c`, its payload base64 so no byte of the text can
    /// end the sequence or start another.
    #[test]
    fn a_copy_is_one_osc_52_with_the_text_in_base64() {
        assert_eq!(clipboard("hi").as_deref(), Some("\x1b]52;c;aGk=\x1b\\"));
        let seq = clipboard("a\x1b\\b\x07 \n漢").unwrap();
        assert!(seq[7..seq.len() - 2].bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)), "{seq:?}");
        assert_eq!(clipboard(""), None, "an empty payload would clear the clipboard");
        assert_eq!(clipboard(&"x".repeat(CLIPBOARD_MAX + 1)), None);
        assert!(clipboard(&"x".repeat(CLIPBOARD_MAX)).is_some_and(|s| s.len() <= 100_009));
    }

    const ALL: Modes = Modes { mouse: true, kitty_keys: true, focus: true, paste: true };

    /// What the model terminal's modes are after `bytes`, starting on the main screen with none.
    fn modes_after(bytes: &str) -> String {
        let mut vt = Vt::junk(20, 4);
        vt.feed(bytes);
        vt.modes()
    }

    #[test]
    fn entering_takes_the_alternate_screen_hides_the_cursor_and_turns_the_modes_on() {
        let mut pty = Pty::open(20, 4);
        assert!(!pty.is_raw(), "a fresh pty is in cooked mode");
        let _term = pty.enter(ALL);
        assert!(pty.is_raw());
        let entered = pty.written();
        assert_eq!(entered, "\x1b[?1049h\x1b[?25l\x1b[H\x1b[2J\x1b[?1004h\x1b[?2004h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h\x1b[>1u");
        assert_eq!(modes_after(&entered), "alt screen, cursor hidden, modes 1000 1002 1003 1004 1006 2004, key level 1");
    }

    #[test]
    fn entering_turns_on_only_the_modes_asked_for() {
        let mut pty = Pty::open(20, 4);
        let _term = pty.enter(Modes { paste: true, ..Modes::default() });
        assert_eq!(modes_after(&pty.written()), "alt screen, cursor hidden, modes 2004, key level 0");
    }

    #[test]
    fn dropping_puts_the_terminal_back_as_it_was() {
        let mut pty = Pty::open(20, 4);
        let term = pty.enter(ALL);
        let entered = pty.written();
        drop(term);
        assert!(!pty.is_raw(), "the tty is cooked again");
        let left = pty.written();
        assert_eq!(left.as_bytes(), RESTORE, "the restore sequence, once");
        assert_eq!(modes_after(&(entered + &left)), "main screen, cursor shown, modes none, key level 0");
    }

    /// A mode the app switched on after entering (the pane's mouse key) goes off too: the
    /// restore sequence does not depend on what `enter` was asked for.
    #[test]
    fn dropping_turns_off_a_mode_switched_on_later() {
        let mut pty = Pty::open(20, 4);
        let mut term = pty.enter(Modes::default());
        term.write(&Modes { mouse: true, ..Modes::default() }.switch(true)).unwrap();
        let entered = pty.written();
        assert_eq!(modes_after(&entered), "alt screen, cursor hidden, modes 1000 1002 1003 1006, key level 0");
        drop(term);
        assert_eq!(modes_after(&(entered + &pty.written())), "main screen, cursor shown, modes none, key level 0");
    }

    /// The restore happens in the panic hook: before the message is printed, and before the
    /// unwinding drops the terminal, which then has nothing left to write.
    #[test]
    fn a_panic_restores_the_terminal_once() {
        let mut pty = Pty::open(20, 4);
        let term = pty.enter(ALL);
        pty.written();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _term = term;
            panic!("the app broke (a test of the panic hook: expected)");
        }));
        assert!(panicked.is_err());
        assert!(!pty.is_raw());
        assert_eq!(pty.written().as_bytes(), RESTORE);
    }

    #[test]
    fn a_panic_on_another_thread_leaves_this_threads_terminal_alone() {
        let mut pty = Pty::open(20, 4);
        let _term = pty.enter(ALL);
        pty.written();
        assert!(std::thread::spawn(|| panic!("another thread's panic (a test of the panic hook: expected)")).join().is_err());
        assert!(pty.is_raw());
        assert_eq!(pty.written(), "");
    }

    #[test]
    fn two_terminals_are_live_at_once_and_each_restores_its_own() {
        let (mut one, other) = (Pty::open(20, 4), second_pty());
        let first = one.enter(ALL);
        let mut second = Terminal::enter_on(other.1.try_clone().unwrap(), other.1, Modes::default()).unwrap();
        one.written();

        (&other.0).write_all(b"k").unwrap();
        assert_eq!(second.poll(&[], 1000).unwrap().input, b"k", "the second terminal reads its own input");
        drop(second);
        assert!(one.is_raw(), "the first is still entered");
        assert_eq!(one.written(), "", "and was sent nothing");
        drop(first);
        assert_eq!(one.written().as_bytes(), RESTORE);
    }

    /// A pty beside the one `Pty` hands out (which is one at a time): its master and slave.
    fn second_pty() -> (File, OwnedFd) {
        use std::os::fd::FromRawFd;
        let (mut master, mut slave) = (0, 0);
        assert_eq!(unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) }, 0);
        unsafe { (File::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) }
    }

    #[test]
    fn poll_names_what_it_found() {
        let mut pty = Pty::open(20, 4);
        let mut term = pty.enter(Modes::default());
        assert_eq!(term.poll(&[], 0).unwrap(), Polled::default(), "nothing yet: the timeout passed");

        pty.type_in(b"\x1b[A");
        assert_eq!(term.poll(&[], 1000).unwrap(), Polled { input: b"\x1b[A".to_vec(), ..Polled::default() });

        let (rx, tx) = io::pipe().unwrap();
        assert_eq!(term.poll(&[rx.as_raw_fd()], 0).unwrap(), Polled::default(), "a watched fd with nothing to read");
        (&tx).write_all(b"!").unwrap();
        assert_eq!(term.poll(&[rx.as_raw_fd()], 1000).unwrap(), Polled { ready: vec![rx.as_raw_fd()], ..Polled::default() });
    }

    #[test]
    fn a_resize_is_reported_once_with_the_new_size() {
        let pty = Pty::open(20, 4);
        let mut term = pty.enter(Modes::default());
        assert_eq!(term.size(), Size { cols: 20, rows: 4, px_w: 200, px_h: 80 });
        pty.resize(30, 6);
        let size = Size { cols: 30, rows: 6, px_w: 300, px_h: 120 };
        assert_eq!(term.poll(&[], 1000).unwrap(), Polled { resized: Some(size), ..Polled::default() });
        assert_eq!(term.poll(&[], 0).unwrap(), Polled::default());
    }

    #[test]
    fn a_terminal_whose_window_closed_is_an_error() {
        let pty = Pty::open(20, 4);
        let mut term = pty.enter(Modes::default());
        let _slave = pty.hang_up();
        assert_eq!(term.poll(&[], 1000).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn entering_what_is_not_a_tty_fails_and_writes_nothing() {
        let (rx, tx) = io::pipe().unwrap();
        let (input, output) = (OwnedFd::from(rx.try_clone().unwrap()), OwnedFd::from(tx));
        assert!(Terminal::enter_on(input, output, Modes::default()).is_err());
        // the write end closed with the failed terminal: the pipe reads as empty and ended
        let mut written = Vec::new();
        std::io::Read::read_to_end(&mut &rx, &mut written).unwrap();
        assert!(written.is_empty());
    }
}
