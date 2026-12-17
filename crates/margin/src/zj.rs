//! Pane management through `zellij action`, no plugin (design §6). This is `ZellijHost`'s
//! implementation (host.rs). Tab names are here too, at the end: the waiting mark a pane puts on
//! its tab and `margin tab-name`, which both call it directly.
//!
//! `margin open` finds the home tab from `$ZELLIJ_PANE_ID` (the pane the command was run from), reuses a
//! pane titled `margin:<artifact>` in that tab if one exists, and otherwise creates one with
//! `--tab-id T --no-focus`: a pinned float by default (visible with the floating layer hidden, and
//! keystrokes still reach the chat), or a split in the biggest free space. Neither steals focus
//! (ran on 0.45.1). Updates never touch Zellij: the renderer watches the files.

use crate::config::Config;
use crate::store::{default_home, write_atomic, Store};
use serde_json::{json, Value};
use std::process::Command;

pub use crate::host::OpenOpts;

#[derive(Clone, Debug)]
pub struct Pane {
    pub id: u64,
    pub is_plugin: bool,
    pub title: String,
    pub tab_id: u64,
    pub is_floating: bool,
    pub is_focused: bool,
    pub exited: bool,
}

impl Pane {
    pub fn handle(&self) -> String {
        format!("{}_{}", if self.is_plugin { "plugin" } else { "terminal" }, self.id)
    }
}

#[derive(Clone, Debug)]
pub struct Tab {
    pub tab_id: u64,
    pub name: String,
    pub active: bool,
}

pub fn session(opt: Option<&str>) -> Option<String> {
    opt.map(String::from).or_else(|| std::env::var("ZELLIJ_SESSION_NAME").ok()).filter(|s| !s.is_empty())
}

fn action(sess: &str, args: &[&str]) -> Result<String, String> {
    action_as(sess, None, args)
}

/// A Zellij action run "from" pane `as_pane`: `--near-current-pane` then means that pane, not
/// wherever sulin's focus is, so margin can place a pane without moving his focus.
fn action_as(sess: &str, as_pane: Option<u64>, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new("zellij");
    c.args(["-s", sess, "action"]).args(args);
    if let Some(id) = as_pane {
        c.env("ZELLIJ_PANE_ID", id.to_string());
    }
    let out = c.output().map_err(|e| format!("zellij: {e}"))?;
    if !out.status.success() && !matches!(out.status.code(), Some(2)) {
        return Err(format!("zellij action {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn list_panes(sess: &str) -> Result<Vec<Pane>, String> {
    let v: Value = serde_json::from_str(&action(sess, &["list-panes", "-a", "-j"])?).map_err(|e| e.to_string())?;
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .map(|p| Pane {
                    id: p["id"].as_u64().unwrap_or(0),
                    is_plugin: p["is_plugin"].as_bool().unwrap_or(false),
                    title: p["title"].as_str().unwrap_or("").to_string(),
                    tab_id: p["tab_id"].as_u64().unwrap_or(0),
                    is_floating: p["is_floating"].as_bool().unwrap_or(false),
                    is_focused: p["is_focused"].as_bool().unwrap_or(false),
                    exited: p["exited"].as_bool().unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default())
}

pub fn list_tabs(sess: &str) -> Result<Vec<Tab>, String> {
    let v: Value = serde_json::from_str(&action(sess, &["list-tabs", "-j"])?).map_err(|e| e.to_string())?;
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .map(|t| Tab {
                    tab_id: t["tab_id"].as_u64().unwrap_or(0),
                    name: t["name"].as_str().unwrap_or("").to_string(),
                    active: t["active"].as_bool().unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default())
}

/// The tab holding `$ZELLIJ_PANE_ID` (a terminal pane id).
pub fn home_tab(sess: &str) -> Result<u64, String> {
    let pid: u64 = std::env::var("ZELLIJ_PANE_ID")
        .ok()
        .and_then(|s| s.trim_start_matches("terminal_").parse().ok())
        .ok_or("not inside a Zellij pane: pass --tab-id")?;
    list_panes(sess)?
        .into_iter()
        .find(|p| !p.is_plugin && p.id == pid)
        .map(|p| p.tab_id)
        .ok_or_else(|| format!("pane {pid} not found in session {sess}"))
}

pub fn title(art: &str) -> String {
    format!("margin:{art}")
}

/// Remember that this Zellij session shows artifacts from this project, so `margin select` (which
/// runs as a child of the Zellij server, cwd unknown) resolves short tokens to the right project.
fn remember(sess: &str, st: &Store) {
    let p = default_home().join("zellij").join(format!("{sess}.json"));
    let mut v: Value = std::fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({}));
    let mut ps: Vec<String> = v["projects"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    ps.retain(|x| x != &st.project);
    ps.insert(0, st.project.clone());
    v["projects"] = json!(ps);
    let _ = write_atomic(&p, serde_json::to_string_pretty(&v).unwrap().as_bytes());
}

/// Open (or reuse) the pane for an artifact. Returns the pane handle and whether it was created.
pub fn open(st: &Store, art: &str, o: &OpenOpts, cfg: &Config) -> Result<(String, bool), String> {
    if !st.exists(art) {
        return Err(st.missing(art));
    }
    let sess = session(o.session.as_deref()).ok_or("not inside Zellij ($ZELLIJ_SESSION_NAME unset): pass --session")?;
    let tab = match o.tab_id {
        Some(t) => t,
        None => home_tab(&sess)?,
    };
    remember(&sess, st);
    let t = title(art);
    if let Some(p) = list_panes(&sess)?.into_iter().find(|p| p.title == t && p.tab_id == tab && !p.exited) {
        return Ok((p.handle(), false));
    }
    // the pinned build when there is one (pin.rs), else this binary
    let exe = crate::pin::stable_bin(&st.home);
    let exe = exe.to_string_lossy().into_owned();
    let tab_s = tab.to_string();
    let float = o.float.unwrap_or(cfg.pane == "float");
    // stacking onto the tab's margin pane: run the action as that pane with --near-current-pane,
    // so Zellij stacks there. Never by focusing it: focus is sulin's (it pulled him out of his work)
    let stack_on = if o.stacked && !float {
        list_panes(&sess)?
            .into_iter()
            .find(|p| !p.is_plugin && p.tab_id == tab && !p.exited && !p.is_floating && p.title.starts_with("margin:"))
            .map(|p| p.id)
    } else {
        None
    };
    // --near-current-pane already places it in the margin pane's tab; with --tab-id as well,
    // Zellij created nothing and printed no handle
    let mut args: Vec<&str> = if stack_on.is_some() {
        vec!["new-pane", "--stacked", "--near-current-pane", "--no-focus", "-n", &t]
    } else {
        vec!["new-pane", "--tab-id", &tab_s, "--no-focus", "-n", &t]
    };
    if float {
        args.extend([
            "--floating",
            "--pinned",
            "true",
            "-x",
            &cfg.float_x,
            "-y",
            &cfg.float_y,
            "--width",
            &cfg.float_width,
            "--height",
            &cfg.float_height,
        ]);
    }
    let home = st.home.to_string_lossy().into_owned();
    args.extend(["--", &exe, "view", art, "--project", &st.project, "--home", &home]);
    let while_pid = o.while_pid.map(|p| p.to_string());
    if let Some(p) = &while_pid {
        args.extend(["--while-pid", p]);
    }
    let out = action_as(&sess, stack_on, &args)?;
    let handle = out.trim().to_string();
    if handle.is_empty() {
        return Err(format!("zellij opened no pane for {art} (new-pane printed nothing)"));
    }
    let _ = st.log(art, "", "open", json!({"pane": handle, "tab": tab, "float": float}), "cli");
    Ok((handle, true))
}

pub fn close(st: &Store, art: &str, session_opt: Option<&str>) -> Result<usize, String> {
    let sess = session(session_opt).ok_or("not inside Zellij: pass --session")?;
    let t = title(art);
    let mut n = 0;
    for p in list_panes(&sess)?.into_iter().filter(|p| p.title == t) {
        action(&sess, &["close-pane", "-p", &p.handle()])?;
        n += 1;
    }
    if n > 0 {
        let _ = st.log(art, "", "close", Value::Null, "cli");
    }
    Ok(n)
}

/// For the renderer's `seen` check: is the tab that holds this pane the active one?
pub fn pane_tab_active(sess: &str, pane_id: u64) -> Option<bool> {
    let tab = list_panes(sess).ok()?.into_iter().find(|p| !p.is_plugin && p.id == pane_id)?.tab_id;
    Some(list_tabs(sess).ok()?.into_iter().any(|t| t.tab_id == tab && t.active))
}

/// Rename a tab by id without focusing it.
fn rename_tab(sess: &str, tab: u64, name: &str) -> Result<(), String> {
    action(sess, &["rename-tab", "--tab-id", &tab.to_string(), name]).map(|_| ())
}

/// The tab holding terminal pane `pane`: (tab id, tab name).
pub fn tab_of(sess: &str, pane: u64) -> Option<(u64, String)> {
    let tab = list_panes(sess).ok()?.into_iter().find(|p| !p.is_plugin && p.id == pane)?.tab_id;
    let name = list_tabs(sess).ok()?.into_iter().find(|t| t.tab_id == tab)?.name;
    Some((tab, name))
}

/// The waiting mark on a tab's name (a margin pane puts it up while its session waits on sulin out of view, and takes it down).
pub const TAB_MARK: &str = "● ";

/// The longest tab name `margin tab-name` sets, in cells. Why a cap: the text comes from scripts,
/// and Zellij's tab bar drops whole tabs once the names outgrow the terminal's width.
pub const TAB_NAME_CELLS: usize = 40;

/// What taking the mark down does to the tab.
#[derive(Debug, PartialEq)]
pub enum Restore {
    /// The name carries no mark (sulin renamed the tab by hand meanwhile): his name stays.
    Leave,
    Rename(String),
    /// Under the mark is Zellij's own name for the tab: give the tab its default back.
    Default,
}

/// A caller's text as a tab name: one line, no control characters, at most `TAB_NAME_CELLS`,
/// and no mark of its own (the mark is the pane's to put up).
pub fn clean_tab_name(text: &str) -> String {
    let spaced: String = text.chars().filter(|c| c.is_whitespace() || !c.is_control()).collect();
    let mut one = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    while let Some(rest) = one.strip_prefix(TAB_MARK.trim_end()) {
        one = rest.trim_start().to_string();
    }
    vellum::text::truncate(&one, TAB_NAME_CELLS).into_owned()
}

/// The name `margin tab-name` sets on a tab now named `current`: a mark that is up stays up.
pub fn tab_named(current: &str, name: &str) -> String {
    if current.starts_with(TAB_MARK) {
        format!("{TAB_MARK}{name}")
    } else {
        name.to_string()
    }
}

/// `current` with the waiting mark; None when the mark is already there.
pub fn tab_marked(current: &str) -> Option<String> {
    (!current.starts_with(TAB_MARK)).then(|| format!("{TAB_MARK}{current}"))
}

/// What taking the mark down does to a tab now named `current`. It reads the name the tab has
/// now and keeps no copy from when the mark went up: a saved name would undo a `margin tab-name`
/// or a hand rename made while the mark was up.
pub fn tab_unmarked(current: &str) -> Restore {
    let Some(under) = current.strip_prefix(TAB_MARK) else { return Restore::Leave };
    // Zellij names an unnamed tab "Tab #N", and undo-rename-tab gives that name back (ran on
    // 0.46.1, 2026-12-17: new-tab, list-tabs -j)
    let default = under.strip_prefix("Tab #").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if under.is_empty() || default {
        Restore::Default
    } else {
        Restore::Rename(under.to_string())
    }
}

/// One writer of tab names at a time, across the panes and `margin tab-name`: each reads the
/// name and then renames, and between the two another's rename would be lost (a mark left up
/// with no pane to take it down). Held for the few `zellij action` calls of one change.
fn tab_lock(sess: &str) -> Option<std::fs::File> {
    let p = default_home().join("zellij").join(format!("{sess}.tabs.lock"));
    std::fs::create_dir_all(p.parent()?).ok()?;
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(p).ok()?;
    f.lock().ok()?;
    Some(f)
}

fn undo_rename_tab(sess: &str, tab: u64) -> Result<(), String> {
    action(sess, &["undo-rename-tab", "--tab-id", &tab.to_string()]).map(|_| ())
}

/// Put the waiting mark on the tab holding terminal pane `pane`. Returns the tab when the mark
/// is up (this call's or another pane's), for `unmark_tab`.
pub fn mark_tab(sess: &str, pane: u64) -> Option<u64> {
    let _lock = tab_lock(sess);
    let (tab, name) = tab_of(sess, pane)?;
    if let Some(marked) = tab_marked(&name) {
        rename_tab(sess, tab, &marked).ok()?;
    }
    Some(tab)
}

/// Take the waiting mark off a tab, leaving the name it has now under the mark.
pub fn unmark_tab(sess: &str, tab: u64) {
    let _lock = tab_lock(sess);
    let Some(name) = list_tabs(sess).ok().and_then(|ts| ts.into_iter().find(|t| t.tab_id == tab)).map(|t| t.name) else { return };
    let _ = match tab_unmarked(&name) {
        Restore::Leave => Ok(()),
        Restore::Rename(n) => rename_tab(sess, tab, &n),
        Restore::Default => undo_rename_tab(sess, tab),
    };
}

/// `margin tab-name`: name the tab holding terminal pane `pane` (None: give it back Zellij's own
/// name). A waiting mark on the tab stays. Returns the name the tab then has.
pub fn set_tab_name(sess: &str, pane: u64, name: Option<&str>) -> Result<String, String> {
    let _lock = tab_lock(sess);
    let (tab, current) = tab_of(sess, pane).ok_or_else(|| format!("pane {pane} not found in session {sess}"))?;
    let new = match name {
        Some(n) => tab_named(&current, n),
        None => {
            undo_rename_tab(sess, tab)?;
            let own = list_tabs(sess)?.into_iter().find(|t| t.tab_id == tab).map(|t| t.name).unwrap_or_default();
            if !current.starts_with(TAB_MARK) {
                return Ok(own);
            }
            format!("{TAB_MARK}{own}")
        }
    };
    rename_tab(sess, tab, &new)?;
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tab as Zellij holds it, for the sequences below: a name, or None for Zellij's own
    /// `Tab #N`. `tab_marked`, `tab_unmarked` and `tab_named` are the only writers, as in the
    /// pane and in `margin tab-name`.
    struct Tab(Option<String>);
    impl Tab {
        fn name(&self) -> String {
            self.0.clone().unwrap_or_else(|| "Tab #2".into())
        }
        fn hand(&mut self, s: &str) {
            self.0 = Some(s.into());
        }
        fn tab_name(&mut self, text: &str) {
            self.0 = Some(tab_named(&self.name(), &clean_tab_name(text)));
        }
        fn clear(&mut self) {
            let was_marked = self.name().starts_with(TAB_MARK);
            self.0 = None;
            if was_marked {
                self.mark();
            }
        }
        fn mark(&mut self) {
            if let Some(n) = tab_marked(&self.name()) {
                self.0 = Some(n);
            }
        }
        fn unmark(&mut self) {
            match tab_unmarked(&self.name()) {
                Restore::Leave => {}
                Restore::Rename(n) => self.0 = Some(n),
                Restore::Default => self.0 = None,
            }
        }
    }

    #[test]
    fn a_hand_typed_name_survives_the_mark() {
        let mut t = Tab(None);
        t.hand("deploy");
        t.mark();
        assert_eq!(t.name(), "● deploy");
        t.unmark();
        assert_eq!(t.0.as_deref(), Some("deploy"));
    }

    /// The mark's way down restores what is under the mark now, never a name saved when it went up.
    #[test]
    fn tab_name_under_the_mark_keeps_the_mark_and_is_what_unmark_restores() {
        let mut t = Tab(None);
        t.tab_name("reading the logs");
        assert_eq!(t.name(), "reading the logs");
        t.mark();
        assert_eq!(t.name(), "● reading the logs");
        t.tab_name("fixing the build");
        assert_eq!(t.name(), "● fixing the build", "the mark stays up over the new name");
        t.unmark();
        assert_eq!(t.0.as_deref(), Some("fixing the build"), "not the name from before the mark");
    }

    #[test]
    fn a_name_typed_by_hand_over_the_mark_is_left_alone() {
        let mut t = Tab(Some("old".into()));
        t.mark();
        t.hand("mine");
        t.unmark();
        assert_eq!(t.0.as_deref(), Some("mine"), "unmark resurrects nothing");
        // and an explicit tab-name does overwrite a hand-typed name: the caller asked
        t.tab_name("asked");
        assert_eq!(t.0.as_deref(), Some("asked"));
    }

    #[test]
    fn a_tab_with_zellijs_own_name_gets_its_default_back() {
        let mut t = Tab(None);
        t.mark();
        assert_eq!(t.name(), "● Tab #2");
        t.unmark();
        assert_eq!(t.0, None, "not a tab renamed to the text \"Tab #2\"");
        // --clear under the mark: the mark stays, and comes down to the default
        t.tab_name("x");
        t.mark();
        t.clear();
        assert_eq!(t.name(), "● Tab #2");
        t.unmark();
        assert_eq!(t.0, None);
        assert_eq!(tab_unmarked("● Tab #x"), Restore::Rename("Tab #x".into()));
        assert_eq!(tab_unmarked("● "), Restore::Default, "nothing under the mark");
    }

    #[test]
    fn the_mark_goes_up_once() {
        assert_eq!(tab_marked("a"), Some("● a".into()));
        assert_eq!(tab_marked("● a"), None, "another pane of the tab marked it already");
        assert_eq!(tab_unmarked("a"), Restore::Leave);
    }

    #[test]
    fn a_callers_text_becomes_one_short_line() {
        assert_eq!(clean_tab_name("  build\tfailed\r\n3 tests  "), "build failed 3 tests");
        assert_eq!(clean_tab_name("a\x1b[31mred\x07\u{9b}b\0"), "a[31mredb", "control characters are dropped");
        assert_eq!(clean_tab_name("● ● sneaky"), "sneaky", "a caller cannot put the mark up");
        assert_eq!(clean_tab_name(" \n\t"), "");
        let long = clean_tab_name(&"界".repeat(30));
        assert_eq!(vellum::text::width(&long), TAB_NAME_CELLS - 1, "39 cells of wide glyphs and the ellipsis: 19 × 2 + 1");
        assert!(long.ends_with('…'));
        let exact = "x".repeat(TAB_NAME_CELLS);
        assert_eq!(clean_tab_name(&exact), exact);
        assert_eq!(vellum::text::width(&clean_tab_name(&"x".repeat(500))), TAB_NAME_CELLS);
    }
}
