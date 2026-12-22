//! `margin doctor`, the part about Claude: does an answer given in a pane reach a Claude Code
//! session on this machine? It follows the way an answer goes, link by link, says which one is
//! broken and what mends it:
//!
//! 0. the click: Zellij, unless told otherwise, spends the first click on a pane on focusing it,
//!    and the pane never sees it (ran, Zellij 0.46.1, 2026-12-21: one click on an option beside a
//!    focused chat answered nothing, the second did; with `mouse_click_through true` one was enough);
//! 1. the hooks in Claude Code's settings: there, today's, running a margin that exists;
//! 2. the settings that switch hooks off (his, the project's, the administrator's);
//! 3. the loop itself: the hook commands exactly as the settings have them, run as Claude Code
//!    runs them (`sh -c`, JSON on stdin) on a throwaway store: a question, a session, a pick, and
//!    then the waiting hook must exit 2 and the prompt hook must hand the pick over;
//! 4. the sessions of this project: which run margin's hooks, which board each keeps, whether
//!    something waits for an answer on its behalf; and Claude Code processes here that never ran
//!    one;
//! 5. answers nobody has been handed.
//!
//! What it cannot see is Claude Code's own side (a policy an administrator serves over the
//! network, a folder that is not trusted): with all of the above right and no session listed, it
//! says to look at `/hooks` in the chat.

use super::{hook, init, link, route, wake};
use crate::store::Store;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// One line of the report. `fix` is empty when nothing is wrong.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub ok: bool,
    pub what: String,
    pub fix: String,
}

fn ok(what: impl Into<String>) -> Line {
    Line { ok: true, what: what.into(), fix: String::new() }
}
fn bad(what: impl Into<String>, fix: impl Into<String>) -> Line {
    Line { ok: false, what: what.into(), fix: fix.into() }
}

fn read_json(p: &Path) -> Option<Result<Value, String>> {
    let t = std::fs::read_to_string(p).ok()?;
    Some(serde_json::from_str(&t).map_err(|e| e.to_string()))
}

/// The administrator's settings files on Linux.
fn managed() -> Vec<PathBuf> {
    let dir = Path::new("/etc/claude-code");
    let mut v = vec![dir.join("managed-settings.json")];
    v.extend(std::fs::read_dir(dir.join("managed-settings.d")).into_iter().flatten().flatten().map(|e| e.path()));
    v
}

/// The hooks as `settings` has them. The commands come back by kind when all are there.
fn hooks(path: &Path, settings: &Value, out: &mut Vec<Line>) -> Option<Vec<(&'static init::Hook, String)>> {
    let init_line = "run: margin claude init, then restart the running Claude Code sessions";
    let mut found = vec![];
    let mut missing = vec![];
    for h in init::HOOKS {
        match init::installed(settings, h) {
            Some(c) => found.push((h, c)),
            None => missing.push(format!("{} ({})", h.event, h.kind)),
        }
    }
    if found.is_empty() {
        out.push(bad(format!("{}: no margin hook is installed, so nothing you do in a pane reaches Claude", path.display()), init_line));
        return None;
    }
    if !missing.is_empty() {
        out.push(bad(format!("{}: from an earlier margin; missing or outdated: {}", path.display(), missing.join(", ")), init_line));
    }
    let mut bins: Vec<String> = found.iter().filter_map(|(h, c)| init::program(c, h.kind)).collect();
    bins.sort();
    bins.dedup();
    let me = std::env::current_exe().ok().and_then(|p| std::fs::read(p).ok());
    for b in &bins {
        let p = Path::new(b);
        if crate::doctor::command_missing(std::slice::from_ref(b), &std::env::var("PATH").unwrap_or_default()).is_some() {
            out.push(bad(
                format!("the hooks run {b}, which is not there or not executable: every one of them fails"),
                "run: margin pin && margin claude init",
            ));
            return None;
        }
        if p.is_absolute() && me.is_some() && std::fs::read(p).ok() != me {
            out.push(bad(
                format!("the hooks run {b}, another build than the margin you just ran"),
                "run the new build's: margin pin && margin claude init",
            ));
        }
    }
    if missing.is_empty() {
        out.push(ok(format!("{} hooks in {}, running {}", found.len(), path.display(), bins.join(" and "))));
    }
    Some(found)
}

/// Settings that keep hooks from running.
fn switched_off(claude_dir: &Path, project: &Path, out: &mut Vec<Line>) {
    for p in managed() {
        let Some(Ok(v)) = read_json(&p) else { continue };
        if v["allowManagedHooksOnly"] == true || v["disableAllHooks"] == true {
            let k = if v["disableAllHooks"] == true { "disableAllHooks" } else { "allowManagedHooksOnly" };
            out.push(bad(
                format!("{} sets {k}: Claude Code ignores your own hooks, and margin has no other way in", p.display()),
                "only your administrator can change that; until then tell Claude in the chat: run `margin claude unread`",
            ));
        }
    }
    // the nearest file that says it wins: project over user
    let mut files = vec![project.join(".claude/settings.local.json"), project.join(".claude/settings.json")];
    files.push(claude_dir.join("settings.json"));
    for p in files {
        match read_json(&p) {
            Some(Err(e)) => {
                out.push(bad(format!("{} is not JSON ({e}): Claude Code ignores all of it, hooks included", p.display()), "mend the file"))
            }
            Some(Ok(v)) if v["disableAllHooks"].is_boolean() => {
                if v["disableAllHooks"] == true {
                    out.push(bad(format!("{} sets disableAllHooks: no hook runs", p.display()), "take that line out"));
                }
                break;
            }
            _ => {}
        }
    }
}

/// Does the first click on an option answer it? None: Zellij is not used here.
fn click(config: &Path, inside: bool) -> Option<Line> {
    let text = std::fs::read_to_string(config).ok();
    if text.is_none() && !inside {
        return None;
    }
    let on = text.unwrap_or_default().lines().any(|l| {
        let mut w = l.split_whitespace();
        w.next() == Some("mouse_click_through") && w.next().is_some_and(|v| v.starts_with("true"))
    });
    Some(if on {
        ok("a click on an option answers it, also when the pane is not focused (Zellij: mouse_click_through)")
    } else {
        bad(
            "Zellij keeps the first click on a pane that is not focused: it only moves the focus, and the option you clicked is not answered (press again, or use the key)",
            format!("add this line to {}: mouse_click_through true (a session started by margin session has it already)", config.display()),
        )
    })
}

/// Zellij's config file, as it looks for it.
fn zellij_config() -> PathBuf {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(f) = var("ZELLIJ_CONFIG_FILE") {
        return f;
    }
    let dir = var("ZELLIJ_CONFIG_DIR")
        .or_else(|| var("XDG_CONFIG_HOME").map(|d| d.join("zellij")))
        .unwrap_or_else(|| var("HOME").unwrap_or_default().join(".config/zellij"));
    dir.join("config.kdl")
}

struct Loop {
    dir: PathBuf,
    st: Store,
}

impl Drop for Loop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Loop {
    fn new() -> std::io::Result<Loop> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = std::env::temp_dir().join(format!("margin-doctor-{}-{}", std::process::id(), (crate::util::epoch_now() * 1e3) as u64));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        std::fs::create_dir(dir.join("run"))?;
        let st = Store::new(dir.join("store"), "doctor".into());
        Ok(Loop { dir, st })
    }

    /// A hook command, as Claude Code starts one.
    fn spawn(&self, command: &str, event: &str) -> std::io::Result<Child> {
        let mut c = Command::new("sh")
            .args(["-c", command])
            .env("MARGIN_HOME", &self.st.home)
            .env("MARGIN_PROJECT", &self.st.project)
            .env("XDG_RUNTIME_DIR", self.dir.join("run"))
            .env_remove("CLAUDE_CODE_MESSAGING_SOCKET")
            .env_remove("CLAUDE_CODE_MESSAGING_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let cwd = self.dir.display().to_string();
        let v = json!({"session_id": "doctor", "cwd": cwd, "hook_event_name": event, "source": "startup", "prompt": "margin doctor"});
        if let Some(mut i) = c.stdin.take() {
            let _ = i.write_all(v.to_string().as_bytes());
        }
        Ok(c)
    }

    /// Wait for it, at most `secs`: (exit code, stdout, stderr); None when it had to be stopped.
    fn finish(mut c: Child, secs: u64) -> Option<(i32, String, String)> {
        let t = Instant::now();
        while c.try_wait().ok()?.is_none() {
            if t.elapsed() > Duration::from_secs(secs) {
                let _ = c.kill();
                let _ = c.wait();
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let o = c.wait_with_output().ok()?;
        Some((o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into()))
    }
}

/// Ask, answer, wake, hand over: the whole way, with the commands the settings name.
fn try_loop(found: &[(&'static init::Hook, String)]) -> Line {
    let cmd = |event: &str, kind: &str| found.iter().find(|(h, _)| h.event == event && h.kind == kind).map(|(_, c)| c.clone());
    let (Some(start), Some(wait), Some(prompt)) = (cmd("SessionStart", "start"), cmd("Stop", "rewake"), cmd("UserPromptSubmit", "prompt")) else {
        return bad("the test answer was not tried: a hook it needs is missing", "run: margin claude init");
    };
    let run = || -> Result<f64, String> {
        let l = Loop::new().map_err(|e| format!("no room for a test store: {e}"))?;
        let doc =
            json!({"id": "test", "title": "test", "blocks": [{"type": "question", "id": "Q1", "text": "Does it arrive?", "options": ["yes", "no"]}]});
        l.st.put(serde_json::from_value(doc).map_err(|e| e.to_string())?, None).map_err(|e| e.to_string())?;
        link::set(&l.st, "doctor", "test", "explicit");
        let go = |c: &str, event: &str| l.spawn(c, event).map_err(|e| format!("`{c}` does not start: {e}"));
        let (code, _, err) = Loop::finish(go(&start, "SessionStart")?, 10).ok_or(format!("`{start}` hangs"))?;
        if code != 0 {
            return Err(format!("`{start}` exits {code}: {}", err.trim()));
        }
        let waiting = go(&wait, "Stop")?;
        let mark = l.dir.join("run/margin/doctor.rewake");
        let t = Instant::now();
        while !mark.exists() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        l.st.decide("test", "Q1", "pick", json!("yes"), "key", None).map_err(|e| e.to_string())?;
        let t = Instant::now();
        match Loop::finish(waiting, 15) {
            None => return Err(format!("`{wait}` did not notice the answer in 15 s (is the store on a file system without inotify?)")),
            Some((2, _, e)) if e.contains("margin:") => {}
            Some((c, _, e)) => return Err(format!("`{wait}` exits {c} instead of 2, so Claude is not woken: {}", e.trim())),
        }
        let took = t.elapsed().as_secs_f64();
        let (_, said, _) = Loop::finish(go(&prompt, "UserPromptSubmit")?, 10).ok_or(format!("`{prompt}` hangs"))?;
        if !said.contains("picked yes for test.Q1") {
            return Err(format!("`{prompt}` does not hand the answer over; it says: {:?}", said.trim()));
        }
        Ok(took)
    };
    match run() {
        Ok(s) => ok(format!("a test answer went the whole way through these hooks: the session is woken after {s:.0} s and handed the pick")),
        Err(e) => {
            bad(format!("a test answer did not get through: {e}"), "margin pin && margin claude init; if it stays, this line is the bug report")
        }
    }
}

/// A Claude Code process of this user: its pid, start, and working directory.
struct Proc {
    id: wake::Proc,
    cwd: PathBuf,
    /// Settings of its environment that send its hooks to another store than this command's.
    elsewhere: Vec<String>,
}

/// The variables that decide which store a hook writes to and which settings Claude Code reads.
const PLACES: &[&str] = &["MARGIN_HOME", "MARGIN_PROJECT", "XDG_STATE_HOME", "XDG_RUNTIME_DIR", "CLAUDE_CONFIG_DIR", "HOME"];

fn claudes() -> Vec<Proc> {
    let mut v = vec![];
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Ok(cmd) = std::fs::read(e.path().join("cmdline")) else { continue };
        let first = String::from_utf8_lossy(cmd.split(|b| *b == 0).next().unwrap_or(&[])).into_owned();
        if first.rsplit('/').next() != Some("claude") {
            continue;
        }
        // another user's process: neither of these can be read
        let (Ok(cwd), Ok(env)) = (std::fs::read_link(e.path().join("cwd")), std::fs::read(e.path().join("environ"))) else { continue };
        let Some(id) = wake::proc_at(pid) else { continue };
        let has = |k: &str| {
            env.split(|b| *b == 0).find_map(|l| String::from_utf8_lossy(l).strip_prefix(&format!("{k}=")).map(String::from)).unwrap_or_default()
        };
        let elsewhere = PLACES.iter().filter(|k| has(k) != std::env::var(k).unwrap_or_default()).map(|k| k.to_string()).collect();
        v.push(Proc { id, cwd, elsewhere });
    }
    // one that a listed one started is part of it
    let pids: Vec<u32> = v.iter().map(|p| p.id.0).collect();
    v.retain(|p| !wake::parent(p.id.0).is_some_and(|pp| pids.contains(&pp)));
    v.sort_by_key(|p| p.id.0);
    v
}

fn sessions(st: &Store, now: f64, out: &mut Vec<Line>) {
    let mut known = vec![];
    // a live session whose process is not on record (an earlier margin's hooks): it may be any
    // of the processes below
    let mut unnamed = false;
    for a in st.activities().into_iter().filter(|a| a.agent.is_empty()) {
        let owner = wake::owner(&a.session);
        known.extend(owner);
        if !route::alive(st, &a.session, now) {
            continue;
        }
        unnamed |= owner.is_none();
        let id: String = a.session.chars().take(8).collect();
        let ago = crate::util::parse_rfc3339(&a.since).map(|t| crate::components::age_short((now - t).max(0.0))).unwrap_or_default();
        let board = link::get(st, &a.session).map(|l| format!("keeps {}", l.art)).unwrap_or_else(|| "keeps no board".into());
        let what = format!("session {id}: {board}, {} for {ago}", a.state);
        if wake::watcher_live(&a.session, now) {
            out.push(ok(format!("{what}; an answer wakes it")));
        } else if a.state == "idle" {
            out.push(bad(
                format!("{what}; nothing waits for your answers, so an answer cannot wake it"),
                "type anything in that chat: it is handed your answers at once, and waits again after that turn (a session older than the hooks: restart it)",
            ));
        } else {
            out.push(ok(format!("{what}; it is handed answers as it works")));
        }
    }
    let mine = claudes();
    for p in mine.iter().filter(|p| !unnamed && !known.contains(&p.id) && crate::store::project_for(&p.cwd) == st.project) {
        let why = if p.elsewhere.is_empty() {
            "restart it (claude --continue): hooks load at its start. If it is still listed here after that, look at /hooks in the chat, and check that you trusted the folder".to_string()
        } else {
            format!("its environment differs from this shell's in {}: start both from the same one, or set the same values", p.elsewhere.join(", "))
        };
        out.push(bad(format!("Claude Code (pid {}) runs in this project and has never run a margin hook on this store", p.id.0), why));
    }
    if !st.activities().iter().any(|a| route::alive(st, &a.session, now)) {
        let others: Vec<String> = mine
            .iter()
            .filter(|p| crate::store::project_for(&p.cwd) != st.project)
            .map(|p| format!("{} (pid {})", p.cwd.display(), p.id.0))
            .collect();
        if others.is_empty() {
            out.push(ok("no Claude Code session runs in this project now; the next one is handed what waits with your first message"));
        } else {
            // not a fault by itself: this command may simply have been run elsewhere
            out.push(ok(format!(
                "no Claude Code session runs in this project; there are some in {}. An answer reaches only sessions of its board's own project: run margin doctor in the folder yours was started in",
                others.join(", ")
            )));
        }
    }
}

fn unread(st: &Store, mode: &str, now: f64, out: &mut Vec<Line>) {
    for d in st.list() {
        let from = route::handed(st, &d.id, now).unwrap_or_else(|| st.delivered_max());
        let (net, _) = hook::pending(&st.events(), from, now, 0.0);
        let n = net.iter().filter(|e| e.artifact == d.id).count();
        if n > 0 {
            let r = route::route(st, &d.id, mode, now).map(|r| (r.words, r.stuck)).unwrap_or(("nobody reads them".into(), false));
            let what = format!("board {}: {n} answer{} not handed over yet: {}", d.id, if n == 1 { "" } else { "s" }, r.0);
            out.push(if r.1 { bad(what, "type anything in the chat of the session that should have them") } else { ok(what) });
        }
    }
}

/// The whole report. `claude_dir`: Claude Code's directory; none there: Claude Code is not used
/// here, and there is nothing to say.
pub fn check(st: &Store, claude_dir: &Path, mode: &str) -> Vec<Line> {
    let mut out = vec![];
    if !claude_dir.is_dir() {
        return out;
    }
    out.extend(click(&zellij_config(), std::env::var_os("ZELLIJ").is_some()));
    let now = crate::util::epoch_now();
    let path = claude_dir.join("settings.json");
    let settings = read_json(&path).and_then(|r| r.ok()).unwrap_or(json!({}));
    let found = hooks(&path, &settings, &mut out);
    switched_off(claude_dir, &std::env::current_dir().unwrap_or_default(), &mut out);
    match (found, mode) {
        (None, _) => {}
        (Some(_), "off") => {
            out.push(ok("margin's config has \"wake\": \"off\": an answer waits for your next message (take the line out to be woken)"))
        }
        (Some(_), "inbox") => out.push(bad(
            "margin's config has \"wake\": \"inbox\": answers wake Claude by a message that Claude Code holds back in some permission modes",
            "take \"wake\" out of margin's config.json",
        )),
        (Some(f), _) => out.push(try_loop(&f)),
    }
    if st.dir().exists() {
        sessions(st, now, &mut out);
        unread(st, mode, now, &mut out);
    }
    out
}

/// As `margin doctor` prints it.
pub fn report(st: &Store, claude_dir: &Path, mode: &str) -> String {
    let lines = check(st, claude_dir, mode);
    if lines.is_empty() {
        return String::new();
    }
    let broken = lines.iter().filter(|l| !l.ok).count();
    let mut s = format!(
        "answers from the pane to Claude: {}\n",
        match broken {
            0 => "every link works".to_string(),
            1 => "1 broken link".to_string(),
            n => format!("{n} broken links"),
        }
    );
    for l in lines {
        s += &format!("  {} {}\n", if l.ok { "ok     " } else { "BROKEN " }, l.what);
        if !l.fix.is_empty() {
            s += &format!("          fix: {}\n", l.fix);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Zellij keeps the first click unless its config says otherwise; a line that is commented out
    /// says nothing, and without Zellij there is nothing to say.
    #[test]
    fn the_first_click_needs_zellijs_leave() {
        let f = std::env::temp_dir().join(format!("margin-click-{}.kdl", std::process::id()));
        let _ = std::fs::remove_file(&f);
        assert_eq!(click(&f, false), None);
        assert!(!click(&f, true).unwrap().ok, "no config file: Zellij's default");
        for (text, ok) in [
            ("mouse_mode true\n", false),
            ("// mouse_click_through true\n", false),
            ("mouse_click_through false\n", false),
            ("theme \"x\"\n  mouse_click_through true // one click\n", true),
        ] {
            std::fs::write(&f, text).unwrap();
            let l = click(&f, false).unwrap();
            assert_eq!((l.ok, l.fix.is_empty()), (ok, ok), "{text:?}");
        }
        std::fs::remove_file(&f).unwrap();
    }
}
