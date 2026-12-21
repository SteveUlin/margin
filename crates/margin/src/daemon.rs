//! `margin daemon`: the dispatcher and scheduler for one project store. It hands appended events
//! to the registered handlers (handler.rs: one worker thread each, fed from the event log through
//! the handler's cursor), and it runs the project's watched rows (watched.rs: one scheduler
//! thread, which checks each live watch's source on its interval and writes the row). Handlers
//! have no timer: a schedule for one lives outside margin and reaches it as an event (`margin
//! emit` from cron or a systemd timer); watched rows are the one thing the daemon schedules. It
//! follows the pinned build (pin.rs): when the pin names another binary than the one running, it
//! lets the handler runs in flight finish, stops the checks in flight (a check is a read: it
//! runs again), and execs the pin with the same arguments.
//!
//! One per project, held by `flock` on `<project>/daemon.lock` (a second one exits at once). It
//! reconciles against handlers.json (and the scheduler against watches.json) whenever that file changes (a file watch: watch.rs), not on
//! a timer: a new handler gets a worker thread, a removed or paused one is stopped, a changed
//! one restarts. Between changes it sleeps in `poll(2)`, as each worker does on the event log, so
//! an idle daemon makes no system call. With no unpaused handler and no live watch left it exits
//! after a short grace, so nothing runs when nothing is registered (`--stay`, which the installed unit passes,
//! keeps it up). The CLI starts it on demand (`ensure`), or the systemd user unit that `margin
//! daemon install` writes runs it.
//!
//! Hooks never talk to the daemon: they only read files, so a busy or wedged handler can't slow
//! a turn.

use crate::handler::Ctl;
use crate::store::{write_atomic, Store};
use crate::watch::{Waker, Watch, Woken};
use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

static EXITING: AtomicBool = AtomicBool::new(false);
/// The exit pipe: its write end for the signal handler, its read end for whoever waits.
static EXIT_WR: AtomicI32 = AtomicI32::new(-1);
static EXIT_RD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_term(_: libc::c_int) {
    EXITING.store(true, Ordering::Relaxed);
    // a thread blocked in poll() is not the one the signal interrupts: the pipe wakes them all
    crate::watch::raise(EXIT_WR.load(Ordering::Relaxed));
}

pub fn exiting() -> bool {
    EXITING.load(Ordering::Relaxed)
}

/// A descriptor that is readable from the moment a trapped signal arrives, and stays so: every
/// blocking wait in the process takes it as an interrupt (`Watch::interrupt`), so a SIGTERM
/// ends them all without any of them waking on a timer to ask. -1 before `trap_signals`.
pub fn exit_fd() -> i32 {
    EXIT_RD.load(Ordering::Relaxed)
}

/// SIGTERM, SIGINT and SIGHUP raise the `exiting` flag instead of killing the process: the
/// daemon stops its workers first, and `margin events --follow` / `job logs --follow` end with
/// exit 0.
pub fn trap_signals() {
    if exit_fd() < 0 {
        // never closed: it lives as long as the process
        let w = std::mem::ManuallyDrop::new(crate::watch::Waker::new());
        EXIT_RD.store(w.fd(), Ordering::Relaxed);
        EXIT_WR.store(w.write_fd(), Ordering::Relaxed);
    }
    unsafe {
        libc::signal(libc::SIGTERM, on_term as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_term as *const () as libc::sighandler_t);
        libc::signal(libc::SIGHUP, on_term as *const () as libc::sighandler_t);
    }
}

fn lock_path(st: &Store) -> std::path::PathBuf {
    st.dir().join("daemon.lock")
}

/// Try the daemon lock without blocking. Some(file) = we hold it (so no daemon is running).
fn try_lock(st: &Store) -> Option<std::fs::File> {
    std::fs::create_dir_all(st.dir()).ok()?;
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(lock_path(st)).ok()?;
    f.try_lock().ok().map(|_| f)
}

/// Where a daemon started on demand writes what it says (one line up, one line down, a registry
/// that stopped parsing).
pub fn log_path(st: &Store) -> std::path::PathBuf {
    st.dir().join("daemon.log")
}

/// The running daemon's pid, if one holds the lock.
pub fn running(st: &Store) -> Option<u32> {
    if try_lock(st).is_some() {
        return None;
    }
    // A daemon takes the lock first and writes its pid next: one that has just started may hold
    // the lock with no pid file yet. Wait a moment for the file before answering "running, pid
    // unknown" (0): a caller that means to signal the daemon needs the number.
    let pid = || std::fs::read_to_string(st.dir().join("daemon.pid")).ok().and_then(|s| s.trim().parse::<u32>().ok());
    for _ in 0..20 {
        if let Some(p) = pid() {
            return Some(p);
        }
        std::thread::sleep(Duration::from_millis(10));
        if try_lock(st).is_some() {
            return None;
        }
    }
    Some(0)
}

/// What `ensure` did.
#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    /// It started the daemon, and the daemon is up: its pid.
    Started(u32),
    /// One was already running (before the start, or the one it started found it holding the lock).
    Running,
    /// It started one that was not up within `START_WAIT`, or that failed: see the daemon log.
    NotUp,
}

/// Start the daemon in the background unless one runs, and return once it is up, found another
/// already there, or was not up within `START_WAIT`. Detached (setsid), stdio to the daemon log.
pub fn ensure(st: &Store) -> Result<Start, String> {
    if running(st).is_some() {
        return Ok(Start::Running);
    }
    // the pinned build when there is one (pin.rs), else this binary
    let exe = crate::pin::stable_bin(&st.home);
    let log = std::fs::OpenOptions::new().create(true).append(true).open(log_path(st)).map_err(|e| e.to_string())?;
    let mut c = Command::new(exe);
    c.args(["daemon", "--project", &st.project, "--home"])
        .arg(&st.home)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut ch = c.spawn().map_err(|e| format!("start daemon: {e}"))?;
    // Return once it is up, not while it starts: a caller that asks `daemon status` next, or
    // stops it, must see the daemon it was told was started (ran 2026-12-17: the contract test
    // `a_view_event_reaches_only_…` stopped "nothing" and then met the daemon 21 runs in 100).
    // One that left found another holding the lock: that one is running, and this started nothing.
    //
    // `wake` waits too, under the store's lock: measured, the wait cannot grow long enough to
    // matter there (ran 2026-12-18, dev and release builds on luna's 16 cores, `margin emit`
    // with no daemon running against one with the daemon up, 30 runs each: 6 ms more at the
    // median idle, 7 to 15 ms under a release build or 128 busy loops, at most about 70 ms).
    Ok(wait_up(&st.dir(), &mut ch, START_WAIT))
}

/// How long `ensure` waits for the daemon it started to come up. A start takes 5 to 15 ms (ran,
/// above); the bound only matters on a machine so stalled that waiting longer would not help the
/// caller.
const START_WAIT: Duration = Duration::from_secs(5);

/// Wait until the daemon `child` is up (its own pid in `dir/daemon.pid`, which `run` writes just
/// after taking the lock) or has exited, for at most `limit`. An exit with success is a daemon
/// that found the lock taken (`run` returns Ok): another runs. Reads only the pid file, never
/// the lock: a probe of the lock (`try_lock`) while the child starts could take it first and
/// make the child leave as "already running".
fn wait_up(dir: &std::path::Path, child: &mut std::process::Child, limit: Duration) -> Start {
    let t = std::time::Instant::now();
    let path = dir.join("daemon.pid");
    loop {
        if std::fs::read_to_string(&path).ok().and_then(|s| s.trim().parse::<u32>().ok()) == Some(child.id()) {
            return Start::Started(child.id());
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Start::Running,
            Ok(None) if t.elapsed() < limit => {}
            _ => return Start::NotUp,
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Start the daemon if a handler or a live watch is registered and none is running: called
/// after an event is appended, so a key in the pane or a `margin emit` from cron is dispatched
/// (and the watched rows of a store whose daemon was stopped are checked again) without anyone
/// having started anything. Cheap when there is nothing to do: two small file reads at most.
pub fn wake(st: &Store) {
    let dir = st.dir();
    let handler = crate::handler::Registry::path(&dir).exists() && crate::handler::Registry::load(&dir).handlers.iter().any(|h| !h.paused);
    if handler || crate::watched::any_live(&dir) || crate::checks::any(&dir) {
        let _ = ensure(st);
    }
}

/// Since when the running daemon has been up: its pid file's time.
pub fn since(st: &Store) -> Option<f64> {
    std::fs::metadata(st.dir().join("daemon.pid")).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs_f64())
}

/// The binary process `pid` of this store's daemon runs, and whether that is the pinned build
/// (None: nothing is pinned): for `margin daemon status`.
pub fn binary(st: &Store, pid: u32) -> (Option<std::path::PathBuf>, Option<bool>) {
    (crate::pin::exe_of(pid), crate::pin::runs_pin(&st.home, pid))
}

/// Should a daemon running `own` become the pinned build `target`? When there is a pin and it
/// is another file than the one running: the pin moved, or the daemon was started from a build
/// that is not the pin. `tried` is a target an exec was already made for (it failed, or it led
/// here): never the same one twice, so a pin that cannot be run is not a loop.
fn should_move(own: &std::path::Path, target: Option<&std::path::Path>, tried: Option<&std::path::Path>) -> bool {
    target.is_some_and(|t| t != own && Some(t) != tried)
}

/// The variable a daemon sets when it execs the pinned build: the target it execed for.
const PIN_EXEC: &str = "MARGIN_PIN_EXEC";

/// With no unpaused handler and no live watch left (and no `--stay`), the daemon exits after
/// this many seconds.
const IDLE_GRACE: f64 = 1.5;

/// Held by a worker thread: tells the main loop when the thread ends without having been told
/// to (a panic), so the handler gets a new worker. A second's pause first, so a worker that
/// dies at once is not restarted in a tight loop.
struct Ended(Arc<Waker>);

impl Drop for Ended {
    fn drop(&mut self) {
        if std::thread::panicking() {
            std::thread::sleep(Duration::from_secs(1));
        }
        self.0.wake();
    }
}

struct RunningHandler {
    h: crate::handler::Handler,
    ctl: Arc<Ctl>,
    join: JoinHandle<()>,
}

/// `stay`: keep running with nothing registered (a systemd unit's daemon: exiting when idle
/// would only make the unit restart it).
pub fn run(st: Store, stay: bool) -> Result<(), String> {
    let Some(lock) = try_lock(&st) else {
        eprintln!("margin daemon: already running for {}", st.project);
        return Ok(());
    };
    let pid_path = st.dir().join("daemon.pid");
    write_atomic(&pid_path, std::process::id().to_string().as_bytes()).map_err(|e| e.to_string())?;
    trap_signals();
    eprintln!("{} margin daemon {} up for {}", crate::util::now_rfc3339(), std::process::id(), st.project);
    let mut handlers: HashMap<String, RunningHandler> = HashMap::new();
    // What ends the main loop's sleep: the registry changing, a signal, a worker thread ending
    // on its own, and (as the wait's deadline) the idle exit. Armed before the first read of the
    // registry, so a change between that read and the wait is not missed.
    let ended = Arc::new(Waker::new());
    let mut watch = Watch::new().dir(&st.dir(), &["handlers.json", "watches.json", "checks.json"]).interrupt(exit_fd()).interrupt(ended.fd());
    // the watched rows, and the assumptions that carry a check: their own threads, which stop (and
    // kill what they run) with the daemon
    let threads = || -> Result<_, String> {
        let own = || Store::new(st.home.clone(), st.project.clone());
        Ok([crate::watched::spawn(own())?, crate::checks::spawn(own())?])
    };
    let mut sched = Some(threads()?);
    // The pin (pin.rs): its link is replaced in `<home>/bin`; before anything is pinned that
    // directory is not there, and its appearing in the home is the news. Nothing is created.
    let bin = crate::pin::dir(&st.home);
    let mut bin_watched = false;
    if !bin.is_dir() && st.home.is_dir() {
        watch.add_dir(&st.home, &[crate::pin::DIR]);
    }
    let canon = |p: std::path::PathBuf| std::fs::canonicalize(&p).unwrap_or(p);
    let own = std::env::current_exe().map(canon).unwrap_or_default();
    // the target an exec was last made for: the one that led here, then any that failed
    let mut tried = std::env::var_os(PIN_EXEC).map(std::path::PathBuf::from);
    std::env::remove_var(PIN_EXEC);
    if let Some(why) = watch.fallback() {
        eprintln!(
            "{} margin daemon: {why}; checking the registry every {} ms instead",
            crate::util::now_rfc3339(),
            crate::watch::FALLBACK_TICK.as_millis()
        );
    }
    // A handlers.json that won't parse (a hand edit's trailing comma) is not "every handler was
    // removed": the last registry that parsed stays in force until the file reads again, and
    // the error is logged once, not once per look.
    let (mut hreg, mut herr) = (crate::handler::Registry::default(), String::new());
    let mut idle_since: Option<f64> = None;
    while !exiting() {
        // arm, then read: a pin made between the two is already queued on the watch
        if !bin_watched && bin.is_dir() {
            watch.add_dir(&bin, &["margin"]);
            bin_watched = true;
        }
        // follow the pin: when it names another build than this one, let every worker finish
        // the run it is in (no command is signalled, no new event is taken), then become the
        // pinned build with the same arguments. Handlers resume from their cursors
        let target = crate::pin::target(&st.home).map(canon);
        if should_move(&own, target.as_deref(), tried.as_deref()) {
            let target = target.unwrap();
            eprintln!(
                "{} margin daemon {}: the pin is {}; finishing runs in flight, then becoming it",
                crate::util::now_rfc3339(),
                std::process::id(),
                target.display()
            );
            for w in handlers.values() {
                w.ctl.drain();
            }
            for (_, w) in handlers.drain() {
                let _ = w.join.join();
            }
            // a check is a read: the one in flight is killed, and runs again in the new image
            for (stop, join) in sched.take().into_iter().flatten() {
                stop.stop();
                let _ = join.join();
            }
            if exiting() {
                break;
            }
            // the lock and the watches close on exec; the new image takes the lock again and
            // rewrites the pid file (the pid is the same)
            let err = Command::new(crate::pin::link(&st.home)).args(std::env::args_os().skip(1)).env(PIN_EXEC, &target).exec();
            eprintln!(
                "{} margin daemon {}: cannot run the pinned build {}: {err}; staying on {}",
                crate::util::now_rfc3339(),
                std::process::id(),
                target.display(),
                own.display()
            );
            tried = Some(target);
            sched = Some(threads()?);
            ended.drain();
        }
        // reconcile against handlers.json: stop what was removed, paused or changed
        match crate::handler::Registry::load_strict(&st.dir()) {
            Ok(r) => {
                hreg = r;
                herr.clear();
            }
            Err(e) if e != herr => {
                eprintln!("{} margin daemon: {e}; keeping the last good registry ({} handlers)", crate::util::now_rfc3339(), hreg.handlers.len());
                herr = e;
            }
            Err(_) => {}
        }
        let mut done = Vec::new();
        for (name, w) in &handlers {
            match hreg.get(name) {
                None => {
                    w.ctl.stop("removed");
                    done.push(name.clone());
                }
                Some(h) if h.paused => {
                    w.ctl.stop("paused");
                    done.push(name.clone());
                }
                Some(h) if *h != w.h => {
                    w.ctl.stop("restart");
                    done.push(name.clone());
                }
                _ if w.join.is_finished() => done.push(name.clone()),
                _ => {}
            }
        }
        for n in done {
            if let Some(w) = handlers.remove(&n) {
                let _ = w.join.join();
            }
        }
        // start what's new
        for h in hreg.handlers.iter().filter(|h| !h.paused) {
            if handlers.contains_key(&h.name) {
                continue;
            }
            let ctl = Arc::new(Ctl::default());
            let (st2, h2, c2, e2) = (Store::new(st.home.clone(), st.project.clone()), h.clone(), ctl.clone(), Ended(ended.clone()));
            let join = std::thread::Builder::new()
                .name(format!("handler-{}", h.name))
                .spawn(move || {
                    let _e = e2;
                    crate::handler::Worker::new(st2, h2, c2, false).run()
                })
                .map_err(|e| e.to_string())?;
            handlers.insert(h.name.clone(), RunningHandler { h: h.clone(), ctl, join });
        }
        // how long to sleep: until something changes, or until the idle exit is due
        let mut sleep = None;
        // a watches.json that won't parse counts as live: stay up until it reads again
        let watching = crate::watched::Registry::load_strict(&st.dir()).map(|r| r.any_live()).unwrap_or(true) || crate::checks::any(&st.dir());
        if handlers.is_empty() && !watching && !stay {
            let now = crate::util::epoch_now();
            // a short grace absorbs `handler rm x` followed at once by `handler add x`
            let idle = now - *idle_since.get_or_insert(now);
            if idle > IDLE_GRACE {
                // Exit under the project lock: `handler add` registers under the same lock and
                // then checks for a daemon, so either we see its handler here or it sees no
                // daemon and starts a new one. Without this, an add landing as we exit would
                // never run.
                // The scheduler stops first, outside the lock (its writes take that lock): with
                // no live watch it has nothing in flight, and it starts again if we stay.
                for (stop, join) in sched.take().into_iter().flatten() {
                    stop.stop();
                    let _ = join.join();
                }
                let _l = st.lock().map_err(|e| e.to_string())?;
                // a registry that won't parse is not "no handlers": stay up until it reads again
                // (`watch add` and `watch resume` register under the same lock too)
                let idle = crate::handler::Registry::load_strict(&st.dir()).map(|r| r.handlers.iter().all(|h| h.paused)).unwrap_or(false)
                    && crate::watched::Registry::load_strict(&st.dir()).map(|r| !r.any_live()).unwrap_or(false)
                    && !crate::checks::any(&st.dir());
                if idle {
                    let _ = std::fs::remove_file(&pid_path);
                    drop(lock);
                    eprintln!("{} margin daemon {} down: no handler and no live watch left", crate::util::now_rfc3339(), std::process::id());
                    return Ok(());
                }
                sched = Some(threads()?);
                idle_since = None;
                // a handler or a watch was added as the grace ran out (the next pass starts it), or the
                // registry does not parse (the next look is a grace away, or when it changes)
                sleep = Some(Duration::ZERO);
                if !herr.is_empty() {
                    sleep = Some(Duration::from_secs_f64(IDLE_GRACE));
                }
            } else {
                sleep = Some(Duration::from_secs_f64(IDLE_GRACE - idle + 0.01));
            }
        } else {
            idle_since = None;
        }
        if watch.wait(sleep) == Woken::Interrupted {
            ended.drain();
        }
    }
    // signalled: stop dispatching, stop every running command (its whole process group: TERM,
    // a grace period, KILL), record each as stopped, not failed
    for w in handlers.values() {
        w.ctl.stop("stopped");
    }
    for (_, w) in handlers.drain() {
        let _ = w.join.join();
    }
    // the scheduler saw the signal too: it kills its checks and leaves every watch live
    for (stop, join) in sched.take().into_iter().flatten() {
        stop.stop();
        let _ = join.join();
    }
    let _ = std::fs::remove_file(&pid_path);
    eprintln!("{} margin daemon {} down: signalled", crate::util::now_rfc3339(), std::process::id());
    drop(lock);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// The daemon moves to the pin when one names another build than the one running, whether
    /// the pin moved or the daemon was started from a build that is not the pin; never with no
    /// pin, and never twice for a target an exec was already made for.
    #[test]
    fn the_daemon_moves_to_the_pin_once_per_target() {
        let (own, a, b) = (Path::new("/src/target/debug/margin"), Path::new("/h/bin/margin-a"), Path::new("/h/bin/margin-b"));
        assert!(!should_move(own, None, None), "nothing pinned: unchanged");
        assert!(should_move(own, Some(a), None), "started from a build that is not the pin");
        assert!(!should_move(a, Some(a), Some(a)), "it runs the pin");
        assert!(should_move(a, Some(b), Some(a)), "the pin moved");
        assert!(!should_move(own, Some(a), Some(a)), "that exec failed, or led here: not again");
    }

    /// `ensure` returns once the daemon it started is up (its own pid in daemon.pid, written
    /// just after it takes the lock) or gone (another held the lock), never while it is still
    /// starting: a caller that asks `daemon status` next must not read "not running" and then
    /// see a daemon appear. A stale pid file from an earlier daemon does not count as up. The
    /// three answers stay apart: a daemon that was not up in time, or that failed, is not
    /// "another one was already running", so `handler add` can say which it was.
    #[test]
    fn ensure_waits_until_the_daemon_it_started_is_up_or_gone() {
        let dir = std::env::temp_dir().join(format!("margin-daemon-wait-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid = dir.join("daemon.pid");
        let sh = |script: &str| Command::new("sh").arg("-c").arg(script).arg(&pid).spawn().unwrap();

        // starts slowly, then writes its pid and stays: up
        let _ = std::fs::remove_file(&pid);
        let mut c = sh(r#"sleep 0.3; echo $$ > "$0.tmp" && mv "$0.tmp" "$0"; sleep 5"#);
        let t = std::time::Instant::now();
        assert_eq!(wait_up(&dir, &mut c, Duration::from_secs(5)), Start::Started(c.id()), "a daemon that wrote its pid is up");
        assert!(t.elapsed() >= Duration::from_millis(250), "it waited for the slow start: {:?}", t.elapsed());
        let _ = c.kill();
        let _ = c.wait();

        // found the lock taken and left: another runs, and said at once rather than at the limit
        let mut c = sh("sleep 0.1; exit 0");
        let t = std::time::Instant::now();
        assert_eq!(wait_up(&dir, &mut c, Duration::from_secs(5)), Start::Running, "a daemon that left found another running");
        assert!(t.elapsed() < Duration::from_secs(2), "it noticed the exit: {:?}", t.elapsed());

        // failed before it wrote its pid (an error, not the lock taken): not up
        let mut c = sh("exit 1");
        assert_eq!(wait_up(&dir, &mut c, Duration::from_secs(5)), Start::NotUp, "a daemon that failed is not another one running");

        // an earlier daemon's pid file names another process: not up, until the limit
        std::fs::write(&pid, "999999").unwrap();
        let mut c = sh("sleep 5");
        assert_eq!(wait_up(&dir, &mut c, Duration::from_millis(300)), Start::NotUp, "a stale pid file is not this daemon");
        let _ = c.kill();
        let _ = c.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
