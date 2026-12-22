//! Which session an answer goes to, and what the pane says about it on the way.
//!
//! An answer has one of three ways to Claude, and margin knows which before he answers:
//! - a session keeps the board (link.rs) and is alive: that session gets it;
//! - nobody alive keeps it (a board made by hand or by a script, or whose session ended): the
//!   project's session he used last gets it (`heir`), because there an answer to a question is
//!   more likely meant for the chat beside him than for nobody;
//! - no session of this project runs margin's hooks: nothing can carry it, and the pane says so
//!   at once, with what to do.
//!
//! The rewake watcher (rewake.rs) asks `wakes` which decisions are its session's, so two sessions
//! in one folder never both start a turn for one answer. The hooks of a turn that runs anyway are
//! not narrowed: they hand over everything unread in the project, as they did before.

use super::{link, wake};
use crate::store::{Event, Store};

/// A session with no process on record (its last hook was an older margin's, or the runtime
/// directory was cleared) counts as alive this long after its last sign of life.
const UNKNOWN_SECS: f64 = 3600.0;

/// Is `session` still there: it has not said it ended, and its Claude Code process runs.
pub fn alive(st: &Store, session: &str, now: f64) -> bool {
    let Some(a) = st.activity(session).filter(|a| a.state != "ended") else { return false };
    match wake::owner(session) {
        Some(p) => wake::proc_alive(p),
        None => wake::watcher_live(session, now) || crate::util::parse_rfc3339(&a.since).is_some_and(|t| now - t < UNKNOWN_SECS),
    }
}

/// The live sessions that keep `board`.
pub fn keepers(st: &Store, board: &str, now: f64) -> Vec<String> {
    link::all_at(st, now).into_iter().filter(|l| l.art == board).map(|l| l.session).filter(|s| alive(st, s, now)).collect()
}

/// The live session of this project he used last. `activities` is sorted newest first.
pub fn heir(st: &Store, now: f64) -> Option<String> {
    st.activities().into_iter().filter(|a| a.agent.is_empty()).map(|a| a.session).find(|s| alive(st, s, now))
}

/// An answer to something that was asked, as against a mark he makes on his own (a tick, a pin):
/// on a board nobody keeps only an answer wakes the heir.
fn is_answer(e: &Event) -> bool {
    matches!(e.kind.as_str(), "pick" | "answer" | "talk" | "verdict" | "strike")
}

/// Does `e` wake `session`?
pub fn wakes(st: &Store, session: &str, e: &Event, now: f64) -> bool {
    let keep = keepers(st, &e.artifact, now);
    if keep.is_empty() {
        return is_answer(e) && heir(st, now).as_deref() == Some(session);
    }
    keep.iter().any(|s| s == session)
}

/// What became of the answers on `board` that no session has been handed: the words the
/// card shows (components.rs `fate`), and whether something is wrong (he has to do something).
#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    pub words: String,
    pub stuck: bool,
}

/// Where an answer on `board` given now would go. None: nothing on this machine ever tied Claude
/// to this project, so the board is somebody else's (a script's, a handler's) and the pane does
/// not speak of Claude.
pub fn route(st: &Store, board: &str, mode: &str, now: f64) -> Option<Route> {
    let to = |words: &str, stuck: bool| Some(Route { words: words.to_string(), stuck });
    let keep = keepers(st, board, now);
    let Some(s) = keep.first().cloned().or_else(|| heir(st, now)) else {
        if st.activities().is_empty() {
            // no hook of a session ever ran on this project; Claude's own board says one should have
            let claudes = st.load(board).is_ok_and(|d| d.by == super::AUTHOR);
            return claudes.then(|| to("kept here: Claude Code never ran margin's hooks here · margin doctor", true)).flatten();
        }
        return to("kept here: no Claude session is running; the next one gets it with your first message", true);
    };
    let state = st.activity(&s).map(|a| a.state).unwrap_or_default();
    match state.as_str() {
        "thinking" | "running" => to("Claude gets it after the current step", false),
        "waiting" => to("Claude gets it once you answer the permission it asks for in the chat", false),
        _ if mode == "off" => to("Claude gets it with your next message (wake is off)", false),
        _ if mode != "inbox" && wake::watcher_live(&s, now) => to("waking Claude with it", false),
        // no watcher: the pane writes to its keeper's inbox, which Claude Code may hold back
        _ if mode != "hook" && !keep.is_empty() && wake::has_inbox(&s) => {
            to("asking Claude to wake; if the chat stays still, type anything there", false)
        }
        _ => to("kept here: nothing can wake Claude, type anything in its chat · margin doctor", true),
    }
}

/// How far the sessions that answer for `board` have been handed the log: the furthest behind of
/// its keepers, or the heir. None: no live session.
pub fn handed(st: &Store, board: &str, now: f64) -> Option<u64> {
    let keep = keepers(st, board, now);
    if keep.is_empty() {
        return heir(st, now).map(|s| st.delivered(&s));
    }
    keep.iter().map(|s| st.delivered(s)).min()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::{plan, temp_store};
    use crate::util::epoch_now;
    use serde_json::json;

    fn act(st: &Store, s: &str, state: &str, since: f64) {
        st.set_activity(&crate::store::Activity { session: s.into(), state: state.into(), since: crate::util::rfc3339(since), ..Default::default() });
    }

    /// One answer starts one turn: the keeper's; with no live keeper, the session used last; and a
    /// session whose process is gone keeps nothing, though it never said it ended.
    #[test]
    fn an_answer_has_one_session_to_wake() {
        let run = wake::tests::temp_runtime();
        let st = temp_store();
        st.put(plan(), None).unwrap();
        let now = epoch_now();
        let e = st.decide("plan", "Q1", "pick", json!("mcp"), "key", None).unwrap();
        let who = |e: &Event| ["A", "B"].into_iter().filter(|s| wakes(&st, s, e, now)).collect::<Vec<_>>();
        assert!(who(&e).is_empty(), "nobody here");
        act(&st, "A", "idle", now - 50.0);
        act(&st, "B", "idle", now - 10.0);
        assert_eq!(who(&e), ["B"], "a board nobody keeps: the session he used last");
        let t = st.decide("plan", "t1", "tick", json!("next"), "key", None).unwrap();
        assert!(who(&t).is_empty(), "a mark nobody asked for wakes nobody there");
        link::set(&st, "A", "plan", "explicit").unwrap();
        assert_eq!((who(&e), who(&t)), (vec!["A"], vec!["A"]));
        // A crashed: its process is gone, no hook said so
        std::fs::write(run.join("A.pid"), json!({"pid": wake::tests::dead_pid(), "start": 1}).to_string()).unwrap();
        assert_eq!(who(&e), ["B"]);
        act(&st, "B", "ended", now);
        assert!(who(&e).is_empty());
        std::fs::remove_dir_all(&st.home).ok();
        std::fs::remove_dir_all(&run).ok();
    }

    /// The card's words, for each thing that can become of an answer.
    #[test]
    fn the_pane_says_what_becomes_of_an_answer() {
        let run = wake::tests::temp_runtime();
        let st = temp_store();
        st.put(plan(), None).unwrap();
        let now = epoch_now();
        let words = |mode: &str| route(&st, "plan", mode, now).map(|r| (r.words, r.stuck));
        assert!(words("auto").is_some_and(|(w, bad)| w.contains("never ran margin's hooks") && bad), "a board of Claude's, and no hook ever ran");
        let own = Store { author: crate::who::HUMAN.into(), ..Store::new(st.home.clone(), "own".into()) };
        own.put(plan(), None).unwrap();
        assert_eq!(route(&own, "plan", "auto", now), None, "a project Claude never touched");
        act(&st, "A", "running", now);
        assert!(words("auto").is_some_and(|(w, bad)| w.contains("after the current step") && !bad));
        act(&st, "A", "idle", now);
        assert!(words("auto").is_some_and(|(w, bad)| w.contains("nothing can wake") && w.contains("margin doctor") && bad));
        wake::watch_begin("A", std::process::id(), now, now + 60.0);
        assert_eq!(words("auto"), Some(("waking Claude with it".into(), false)));
        assert!(words("off").is_some_and(|(w, _)| w.contains("next message")));
        act(&st, "A", "ended", now);
        assert!(words("auto").is_some_and(|(w, bad)| w.contains("no Claude session is running") && bad));
        std::fs::remove_dir_all(&st.home).ok();
        std::fs::remove_dir_all(&run).ok();
    }
}
