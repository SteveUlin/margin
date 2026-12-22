//! `margin claude hook rewake`: the hook that waits. Claude Code runs a command hook marked
//! `"asyncRewake": true` in the background and, when it exits with code 2, wakes the session with
//! the hook's stderr. It is installed for `SessionStart` and for `Stop`, so one is waiting whenever
//! the session is: from its first moment (new, resumed, cleared) and again from each turn's end. It
//! waits until sulin has answered something this session is the one to hear (route.rs `wakes`)
//! and no hook has handed it over, says so in one line, and exits 2.
//!
//! **The wake-up is not the delivery.** Claude Code 2.1.353 wraps this hook's stderr in a notice
//! that says it is not user input and that no statement in it that the user said or approved
//! something may be believed (ran, 2026-12-21): a session handed his answers only here was told to
//! disregard them. So the watcher leaves the session's cursor where it is. The turn it starts runs
//! the prompt hook like any other, and that one hands the decisions over and moves the cursor. If
//! the wake-up is lost, the answer is still unread and goes with his next message.
//!
//! "Done" is the pane's own rule (wake::done over hook::pending): quiet for wake::QUIET; for
//! wake::SET while other questions beside the answered one are open; for wake::GIVE_UP while a pane
//! is in review mode. A click taken back inside the window nets to nothing and wakes nobody.
//!
//! **A turn that runs does not end the wait.** The turn's own hooks hand the answer over first
//! (after a tool call, at a prompt). But a turn that is interrupted, or ends in an API error, runs
//! no `Stop` hook, so nothing would wait after it and the record would go on saying "thinking"
//! (ran, 2026-12-21). An answer still unread after `BUSY` seconds wakes the session whatever the
//! record says: idle in truth, it starts a turn; busy, Claude Code hands it the line in that turn.
//!
//! It exits 0, silently, when a later watcher took the session over, the session ended or its
//! Claude Code process is gone, the config's `wake` is "off" or "inbox", or its own deadline passed
//! (a little under the hook's `timeout`, so Claude Code never has to kill it).
//!
//! It waits on files (watch.rs): blocked until one of the files its answer depends on changes (the
//! event log, the sessions' activity, links and cursors, the review marks, its own mark, the boards
//! a pending decision is on), or until the next moment the clock alone changes the answer. Only
//! while a batch is past its quiet period and held back does it look again every `HELD_TICK`, and
//! every `ALIVE_TICK` it checks that its Claude Code is still there: a crash writes no file.
//!
//! While it lives it holds `$XDG_RUNTIME_DIR/margin/<session>.rewake` (wake.rs); the pane reads
//! that mark and leaves the wake-up to it.

use super::{hook, route, wake};
use crate::store::{Event, Store};
use serde_json::{json, Value};
use std::io::Read;
use std::time::SystemTime;

/// Its own deadline, under the hook timeout `init` writes (init::WAIT, a week).
pub const DEADLINE: f64 = super::init::WAIT as f64 - 120.0;
/// How often a batch that is held back (review mode, an open question set) is looked at again.
const HELD_TICK: f64 = 2.0;
/// How often it checks that the Claude Code process it waits for still runs.
const ALIVE_TICK: f64 = 60.0;
/// How long the hooks of a running turn have to hand an answer over before it wakes the session
/// all the same.
pub const BUSY: f64 = 15.0;

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Exit 2 with this on stderr.
    Wake(String),
    /// Exit 0; the reason is for tests and the log.
    Silent(&'static str),
}

pub struct Watch {
    st: Store,
    session: String,
    pid: u32,
    deadline: f64,
    /// The Claude Code process it waits for; None when it cannot be told (not under one).
    claude: Option<wake::Proc>,
    /// Set when the session has just started: an answer from before it, on a board that is not its
    /// own, goes with his first message instead of starting a turn he did not ask for.
    fresh_from: Option<f64>,
    /// The events file and the session's cursor as last parsed (len, mtime, delivered), and the
    /// session's unread decisions then: the log is read only when one of them changed.
    seen: Option<(u64, Option<SystemTime>, u64)>,
    unread: Vec<Event>,
    /// Those of them that are this session's to wake for.
    net: Vec<Event>,
}

impl Watch {
    /// Take the session over, or say why there is nothing to watch. A session with no board is
    /// watched too: an answer on a board nobody keeps may be its to hear, and it may get a board of
    /// its own while this waits.
    pub fn start(st: Store, session: &str, mode: &str, now: f64, timeout: f64) -> Result<Watch, &'static str> {
        if !st.dir().exists() {
            return Err("no store for this project");
        }
        if matches!(mode, "off" | "inbox") {
            return Err("wake is off or inbox");
        }
        st.first_seen(session);
        let pid = std::process::id();
        wake::watch_begin(session, pid, now, now + timeout);
        Ok(Watch {
            st,
            session: session.into(),
            pid,
            deadline: now + timeout,
            claude: None,
            fresh_from: None,
            seen: None,
            unread: vec![],
            net: vec![],
        })
    }

    /// One look.
    pub fn step(&mut self, now: f64) -> Option<Outcome> {
        if !wake::watch_owned(&self.session, self.pid) {
            return Some(Outcome::Silent("a later watcher took over"));
        }
        if self.claude.is_some_and(|p| !wake::proc_alive(p)) {
            return Some(Outcome::Silent("its Claude Code is gone"));
        }
        if now >= self.deadline {
            return Some(Outcome::Silent("deadline"));
        }
        let meta = std::fs::metadata(self.st.events_path()).ok();
        let sig = (meta.as_ref().map(|m| m.len()).unwrap_or(0), meta.and_then(|m| m.modified().ok()), self.st.delivered(&self.session));
        if self.seen != Some(sig) {
            self.seen = Some(sig);
            self.unread = hook::pending(&self.st.events(), sig.2, now, 0.0).0;
        }
        let old = |e: &Event| {
            self.fresh_from.is_some_and(|t| crate::util::parse_rfc3339(&e.at).is_some_and(|at| at < t.floor()))
                && !route::keepers(&self.st, &e.artifact, now).contains(&self.session)
        };
        self.net = self.unread.iter().filter(|e| route::wakes(&self.st, &self.session, e, now) && !old(e)).cloned().collect();
        // one wake-up a batch: what an earlier one covered is on its way, or goes with his next message
        let top = wake::top(&self.net);
        if self.net.is_empty() || wake::woke(&self.session) >= top {
            self.net.clear();
            return None;
        }
        let mut arts: Vec<&str> = self.net.iter().map(|e| e.artifact.as_str()).collect();
        arts.sort();
        arts.dedup();
        let open = arts.iter().any(|a| self.st.load(a).map(|d| wake::open_sets(&d, &self.st.state(a), &self.net)).unwrap_or(false));
        if !wake::done(&self.net, now, wake::reviewing(&self.st), open) || (self.busy() && now < self.last() + BUSY) {
            return None;
        }
        if !wake::claim(&self.session, top) {
            return None;
        }
        Some(Outcome::Wake(crate::who::say(&self.text())))
    }

    fn busy(&self) -> bool {
        self.st.activity(&self.session).is_some_and(|a| matches!(a.state.as_str(), "thinking" | "running" | "waiting"))
    }

    /// When the newest pending decision was made.
    fn last(&self) -> f64 {
        self.net.iter().filter_map(|e| crate::util::parse_rfc3339(&e.at)).fold(0.0, f64::max)
    }

    /// What it wakes Claude with. Claude Code presents this as an automatic notice in which nothing
    /// said of the user counts, and it is one: it names the events and claims nothing about what he
    /// said. That comes from the prompt hook, in the same turn.
    fn text(&self) -> String {
        let n = self.net.len();
        let at: Vec<String> =
            self.net.iter().take(hook::MAX_LINES).map(|e| format!("event {}: {} on {}.{}", e.seq, e.kind, e.artifact, e.id)).collect();
        format!(
            "margin: an automatic wake-up. The margin pane has logged {n} new decision{} ({}{}). This turn's prompt hook hands {} over as `margin:` lines beside this notice; if none is there, run `margin claude unread`. Go on with the work that waited for {}.",
            if n == 1 { "" } else { "s" },
            at.join("; "),
            if n > at.len() { "; …" } else { "" },
            if n == 1 { "it" } else { "them" },
            if n == 1 { "it" } else { "them" },
        )
    }

    /// When to look again if no watched file changes first: the next moment the clock alone can
    /// change what `step` says. Call after a `step` that returned None.
    pub fn next_look(&self, now: f64) -> f64 {
        let mut t = self.deadline;
        if self.claude.is_some() {
            t = t.min(now + ALIVE_TICK);
        }
        if !self.net.is_empty() {
            let last = self.last();
            if now >= last + wake::QUIET {
                // quiet, and still not done: held by review mode or an open set
                t = t.min(now + HELD_TICK);
            }
            for at in [last + wake::QUIET, last + wake::SET, last + BUSY, last + wake::GIVE_UP] {
                if at > now {
                    t = t.min(at);
                }
            }
        }
        t
    }

    /// The files `step` reads, as a watch to sleep on. Built before the first `step`.
    /// `runtime`: where wake.rs keeps `<session>.rewake`, which a later watcher replaces.
    fn files(&self, runtime: &std::path::Path) -> crate::watch::Watch {
        let dir = self.st.dir();
        let mut w = crate::watch::Watch::new()
            .dir(&dir, &["events.jsonl"])
            .dir(&self.st.activity_dir(), &[])
            .dir(&dir.join("delivered"), &[])
            .dir(&dir.join("links"), &[])
            .dir(&dir.join("review"), &[]);
        // made by `watch_begin`, with its own permissions: watched, never created here
        if runtime.is_dir() {
            w.add_dir(runtime, &[]);
        }
        w
    }

    pub fn end(&self) {
        wake::watch_end(&self.session, self.pid);
    }
}

/// The process: read the hook's JSON, wait, and return the exit code (2 wakes Claude).
pub fn run(home: Option<&str>, project: Option<&str>, timeout: f64) -> i32 {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let v: Value = serde_json::from_str(&input).unwrap_or(json!({}));
    // a subagent's stop is not the session's
    if !v["agent_id"].as_str().unwrap_or("").is_empty() {
        return 0;
    }
    let session =
        v["session_id"].as_str().map(String::from).or_else(|| std::env::var("CLAUDE_CODE_SESSION_ID").ok()).unwrap_or_else(|| "default".into());
    let mut st = hook::store_for(&v, &session);
    if let Some(h) = home {
        st.home = h.into();
    }
    if let Some(p) = project {
        st.project = p.into();
    }
    let cfg = crate::config::Config::load();
    if st.dir().exists() {
        // the turn ended, or the session has just started: the hook beside this one says so too, but
        // the two run at once, and a "thinking" still on record would hold an answer back
        let kind = if v["hook_event_name"] == "SessionStart" { "start" } else { "stop" };
        // the board and the place in the log a `/clear` hands on, before `first_seen` settles both
        let _ = super::link::get(&st, &session).or_else(|| super::link::inherit(&st, &session));
        hook::record(&st, kind, &session, &v);
    }
    let Ok(mut w) = Watch::start(st, &session, &cfg.wake, crate::util::epoch_now(), timeout) else { return 0 };
    wake::save_inbox(&session);
    wake::save_proc(&session);
    w.claude = wake::claude_proc();
    w.fresh_from = (v["hook_event_name"] == "SessionStart").then(crate::util::epoch_now);
    let mut files = w.files(&std::env::var("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir()).join("margin"));
    let mut boards: Vec<String> = vec![];
    loop {
        match w.step(crate::util::epoch_now()) {
            Some(Outcome::Wake(text)) => {
                w.end();
                eprintln!("{text}");
                return 2;
            }
            Some(Outcome::Silent(_)) => {
                w.end();
                return 0;
            }
            None => {
                // a pending decision's board: an answer applied or a question added there
                // changes whether its set is still open
                for a in w.net.iter().map(|e| &e.artifact).filter(|a| !a.is_empty()) {
                    if !boards.contains(a) {
                        files.add_dir(&w.st.art(a), &["doc.json", "state.json"]);
                        boards.push(a.clone());
                    }
                }
                let now = crate::util::epoch_now();
                files.wait(Some(std::time::Duration::try_from_secs_f64(w.next_look(now) - now).unwrap_or_default()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::link;
    use crate::store::tests::{plan, temp_store};
    use crate::util::epoch_now;

    /// A store with the plan, a session linked to it, and a runtime directory of the test's own.
    fn setup() -> (Store, std::path::PathBuf) {
        let run = wake::tests::temp_runtime();
        let st = temp_store();
        st.put(plan(), None).unwrap();
        link::set(&st, "S", "plan", "explicit").unwrap();
        hook::record(&st, "stop", "S", &json!({}));
        (st, run)
    }
    fn watch(st: &Store) -> Watch {
        Watch::start(Store::new(st.home.clone(), st.project.clone()), "S", "auto", epoch_now(), 600.0).unwrap()
    }
    fn cleanup(st: &Store, run: &std::path::Path) {
        std::fs::remove_dir_all(&st.home).ok();
        std::fs::remove_dir_all(run).ok();
    }

    #[test]
    fn a_pick_then_quiet_wakes_once_and_leaves_the_delivery_to_the_prompt_hook() {
        let (st, run) = setup();
        let mut w = watch(&st);
        let now = epoch_now();
        assert!(wake::watcher_live("S", now), "the pane can see the watcher");
        assert_eq!(w.step(now), None, "nothing happened yet");
        let e = st.decide("plan", "Q1", "pick", json!("mcp"), "select", None).unwrap();
        assert_eq!(w.step(now + 1.0), None, "inside his undo window");
        let Some(Outcome::Wake(text)) = w.step(now + wake::QUIET + 1.0) else { panic!("no wake") };
        assert!(text.starts_with("margin: ") && text.contains(&format!("(event {}: pick on plan.Q1)", e.seq)), "{text}");
        assert!(!text.contains("sulin") && !text.contains("mcp"), "it says nothing of what he said: {text}");
        assert_eq!(hook::unread(&st, "S").len(), 1, "the wake-up is not the delivery: the prompt hook of the turn it starts is");
        assert_eq!(wake::woke("S"), e.seq, "and the pane's inbox message for it is spoken for");
        assert_eq!(w.step(now + 200.0), None, "one wake-up for one batch");
        w.end();
        assert!(!wake::watcher_live("S", now));
        cleanup(&st, &run);
    }

    /// What the process sleeps until when no file changes: its deadline while nothing waits,
    /// then the end of the quiet period, then (held back) a short look-again up to the give-up.
    #[test]
    fn the_next_look_is_the_next_moment_the_clock_matters() {
        let (st, run) = setup();
        let mut w = watch(&st);
        let mut files = w.files(&run);
        let now = epoch_now();
        assert_eq!(w.step(now), None);
        assert_eq!(w.next_look(now), w.deadline, "nothing pending: no clock but the deadline");
        assert_eq!(files.wait(Some(std::time::Duration::from_millis(30))), crate::watch::Woken::Timeout);
        let e = st.decide("plan", "Q1", "pick", json!("mcp"), "select", None).unwrap();
        assert_eq!(files.wait(Some(std::time::Duration::from_secs(5))), crate::watch::Woken::Changed, "his pick wakes the watcher");
        let at = crate::util::parse_rfc3339(&e.at).unwrap();
        assert_eq!(w.step(at + 1.0), None);
        assert_eq!(w.next_look(at + 1.0), at + wake::QUIET, "the end of his undo window");
        // quiet, but a pane is in review mode: held, looked at again soon, never past the give-up
        wake::review_mark(&st, "tty", "plan", true);
        assert_eq!(w.step(at + wake::QUIET), None);
        assert_eq!(w.next_look(at + wake::QUIET), at + wake::QUIET + HELD_TICK);
        assert_eq!(w.next_look(at + wake::GIVE_UP - 0.5), at + wake::GIVE_UP);
        assert!(matches!(w.step(at + wake::GIVE_UP), Some(Outcome::Wake(_))));
        cleanup(&st, &run);
    }

    #[test]
    fn a_click_taken_back_inside_the_window_wakes_nobody() {
        let (st, run) = setup();
        let mut w = watch(&st);
        let now = epoch_now();
        st.decide("plan", "t1", "tick", json!("next"), "key", None).unwrap();
        assert_eq!(w.step(now + 1.0), None);
        st.decide("plan", "t1", "untick", Value::Null, "key", None).unwrap();
        for dt in [2.0, wake::QUIET + 2.0, wake::GIVE_UP + 2.0] {
            assert_eq!(w.step(now + dt), None, "+{dt}s");
        }
        cleanup(&st, &run);
    }

    #[test]
    fn a_half_answered_set_and_review_mode_hold_it_until_he_steps_away() {
        let (st, run) = setup();
        let two = json!({"id": "qs", "title": "qs", "blocks": [{"type": "section", "id": "set", "title": "Set", "children": [
            {"type": "question", "id": "A", "text": "a?", "options": ["x", "y"]}, {"type": "question", "id": "B", "text": "b?", "options": ["x", "y"]}]}]});
        st.put(serde_json::from_value(two).unwrap(), None).unwrap();
        let mut w = watch(&st);
        let now = epoch_now();
        st.decide("qs", "A", "pick", json!("x"), "select", None).unwrap();
        assert_eq!(w.step(now + wake::QUIET + 1.0), None, "B is still open: time to answer it");
        assert!(now + wake::QUIET + 1.0 < now + wake::SET);
        st.decide("qs", "B", "pick", json!("y"), "select", None).unwrap();
        // a pane (this process) in review mode
        wake::review_mark(&st, "tty", "qs", true);
        assert_eq!(w.step(now + wake::QUIET + 2.0), None, "still marking");
        wake::review_mark(&st, "tty", "qs", false);
        assert!(matches!(w.step(now + wake::QUIET + 2.0), Some(Outcome::Wake(_))));
        cleanup(&st, &run);
    }

    #[test]
    fn a_running_turn_gets_the_first_word_and_a_later_watcher_or_the_deadline_ends_the_wait() {
        let (st, run) = setup();
        let now = epoch_now();
        // a newer turn: his prompt, with a pick waiting
        let mut w = watch(&st);
        st.decide("plan", "Q1", "pick", json!("mcp"), "select", None).unwrap();
        hook::record(&st, "prompt", "S", &json!({}));
        assert_eq!(w.step(now + wake::QUIET + 1.0), None, "the turn's own hooks hand it over");
        // that turn was interrupted: no Stop hook ran and the record says thinking for ever
        assert!(matches!(w.step(now + BUSY + 1.0), Some(Outcome::Wake(_))));
        // the next turn's end starts a watcher that takes the session over
        let mut w2 = watch(&st);
        assert_eq!(w2.step(now), None);
        wake::watch_begin("S", wake::tests::dead_pid(), now, now + 600.0);
        assert_eq!(w2.step(now + wake::QUIET + 1.0), Some(Outcome::Silent("a later watcher took over")));
        w2.end();
        assert!(run.join("S.rewake").exists(), "the mark is the later watcher's to remove");
        // its own deadline
        let mut w3 = watch(&st);
        assert_eq!(w3.step(now + 601.0), Some(Outcome::Silent("deadline")));
        cleanup(&st, &run);
    }

    /// A session that keeps no board waits too: an answer on a board nobody keeps is its to hear,
    /// and a board it comes to keep while it waits is.
    #[test]
    fn a_session_without_a_board_waits_for_the_boards_nobody_keeps() {
        let run = wake::tests::temp_runtime();
        let st = temp_store();
        st.put(plan(), None).unwrap();
        let again = || Store::new(st.home.clone(), st.project.clone());
        assert_eq!(Watch::start(again(), "S", "off", 0.0, 600.0).err(), Some("wake is off or inbox"));
        assert_eq!(Watch::start(again(), "S", "inbox", 0.0, 600.0).err(), Some("wake is off or inbox"));
        hook::record(&st, "stop", "S", &json!({}));
        let mut w = watch(&st);
        let now = epoch_now();
        st.decide("plan", "Q1", "pick", json!("mcp"), "key", None).unwrap();
        // another session, alive, keeps the board: its answer
        hook::record(&st, "stop", "other", &json!({}));
        link::set(&st, "other", "plan", "explicit").unwrap();
        assert_eq!(w.step(now + wake::QUIET + 1.0), None);
        link::remove(&st, "other");
        // a session that started after the answer hears it with his first message
        w.fresh_from = Some(now + 5.0);
        st.set_activity(&crate::store::Activity {
            session: "other".into(),
            state: "ended".into(),
            since: crate::util::now_rfc3339(),
            ..Default::default()
        });
        assert_eq!(w.step(now + wake::QUIET + 1.0), None);
        w.fresh_from = Some(now);
        assert!(matches!(w.step(now + wake::QUIET + 1.0), Some(Outcome::Wake(_))));
        cleanup(&st, &run);
    }

    /// The wait ends with the Claude Code it waits for: a crash runs no hook.
    #[test]
    fn it_leaves_when_its_claude_code_is_gone() {
        let (st, run) = setup();
        let mut w = watch(&st);
        w.claude = wake::claude_proc();
        assert_eq!(w.step(epoch_now()), None);
        w.claude = Some((wake::tests::dead_pid(), 1));
        assert_eq!(w.step(epoch_now()), Some(Outcome::Silent("its Claude Code is gone")));
        cleanup(&st, &run);
    }
}
