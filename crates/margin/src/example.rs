//! `margin example`: complete dashboards to copy from, embedded in the binary.
//!
//! Each example is four plain files in `skill/examples/`: the board (`<name>.json`, a whole
//! document for `margin new`), the source that keeps it current (`<name>.source.sh`, registered
//! with `margin source add` and named by watched rows: `margin help watches`), a sample of the
//! data the source reads (`<name>.data.json`), and what the source prints for that sample, run by
//! hand (`<name>.source.out`, which the tests hold it to). They are the worked half of
//! `margin help dashboards`: an AI that has never seen this repository reads one, pipes it into a
//! store, and changes it into the board it was asked for.
//!
//! Two shapes, by what the rows are. Fixed things (services) are one watch a row, the row's
//! parameter naming the thing. A set that changes (a review queue, a tracker) is one watched
//! summary row whose source writes the set's rows as their owner (`apply --as OWNER
//! --replace`) and reports the set in its own row. No example needs a crontab line.

pub struct Example {
    pub name: &'static str,
    /// One line for the list: what the board shows and which components it uses.
    pub about: &'static str,
    pub artifact: &'static str,
    /// The source: the command `margin source add` registers.
    pub script: &'static str,
    pub data: &'static str,
    /// What the source prints run by hand on `data` (stderr's lines, then stdout's), with `arg`
    /// or, when `arg` is empty, once. For a one-watch-a-row source, one line a parameter of
    /// `setup`'s watches.
    // only the tests read it: they hold the source to it and the board to its rows
    #[cfg_attr(not(test), allow(dead_code))]
    pub out: &'static str,
    /// What a hand run gives after the data file: a row's parameter, or nothing.
    pub arg: &'static str,
    /// The owner of the rows the source writes, as (name, id prefix); None for a source whose
    /// rows are its watches' own.
    pub owner: Option<(&'static str, &'static str)>,
    /// The commands that register it and add its watches, one a line, in order.
    pub setup: &'static str,
    /// More steps, for the parts of the board that no source writes (a plot fed by a dataset).
    pub more: &'static str,
}

macro_rules! example {
    ($name:literal, $about:literal, $arg:literal, $owner:expr, $setup:expr, $more:expr) => {
        Example {
            name: $name,
            about: $about,
            artifact: include_str!(concat!("../../../skill/examples/", $name, ".json")),
            script: include_str!(concat!("../../../skill/examples/", $name, ".source.sh")),
            data: include_str!(concat!("../../../skill/examples/", $name, ".data.json")),
            out: include_str!(concat!("../../../skill/examples/", $name, ".source.out")),
            arg: $arg,
            owner: $owner,
            setup: $setup,
            more: $more,
        }
    };
}

pub const EXAMPLES: &[Example] = &[
    example!(
        "reviews",
        "pull requests to review: a table (stack graph, id, author badge, title, CI run strip, age) its source writes, a summary row, rules, hints",
        "",
        Some(("reviews", "pr")),
        "margin owner add reviews --board reviews --owns pr
margin source add reviews --every 5m -- ./reviews.source.sh reviews.data.json
margin watch add reviews sync reviews --after waiting --for never
",
        ""
    ),
    example!(
        "services",
        "background services: a latency plot fed by a dataset; a table with one watched row a service (state glyph, owner badge, run strip with a failure count, age)",
        "ingest-worker",
        None,
        "margin source add svc --every 1m -- ./services.source.sh services.data.json
margin watch add services svc-cert-renew svc cert-renew --in svc --for never
margin watch add services svc-index-rebuild svc index-rebuild --in svc --for never
margin watch add services svc-ingest-worker svc ingest-worker --in svc --for never
margin watch add services svc-nightly-backup svc nightly-backup --in svc --for never
margin watch add services svc-report-mailer svc report-mailer --in svc --for never
",
        SERVICES_DATA
    ),
    example!(
        "tracker",
        "a work tracker: sections Now / Next / Waiting (todos, rows, owner badges) its source writes, a summary row, beside a Rules in force section that is yours",
        "",
        Some(("tracker", "wk")),
        "margin owner add tracker --board tracker --owns wk
margin source add tracker --every 5m -- ./tracker.source.sh tracker.data.json
margin watch add tracker sync tracker --after waiting --for never
",
        ""
    ),
];

/// The services example's plot reads the dataset `latency`, which no script of the example
/// writes: these steps register it and append to it from a shell loop. The numbers are not in
/// the board, so appending one redraws the plot and makes no revision.
const SERVICES_DATA: &str = "#
# The latency plot at the top reads a dataset, not the document (margin help dashboards, \"Numbers that
# change often\"). Until the dataset is registered the plot's place says so. Register it, then append to it
# from whatever has the numbers; here a loop with made-up ones. Each append redraws the plot, and the
# board keeps its revision: nothing is marked as changed
#        margin data add latency --cap 600 --expect-every 30s
#        while sleep 5; do
#          margin data append latency \"{\\\"t\\\":$(date +%s),\\\"p50\\\":$((30 + RANDOM % 20)),\\\"p95\\\":$((120 + RANDOM % 150))}\"
#        done
";

/// The fourth example is not a board with a fetcher: it is an outside tool. A run queue that
/// takes submissions as events, runs them one at a time and owns its rows, as a program of its
/// own that margin neither starts nor schedules (`margin help integrate`).
pub struct ToolExample {
    pub name: &'static str,
    pub about: &'static str,
    pub artifact: &'static str,
    /// The tool: one self-contained script.
    pub tool: &'static str,
}

pub const RUNS: ToolExample = ToolExample {
    name: "runs",
    about: "a run queue kept by an outside tool: sections Running / Waiting / Finished, actions cancel and drop; margin runs nothing",
    artifact: include_str!("../../../skill/examples/runs.json"),
    tool: include_str!("../../../skill/examples/runs.tool.sh"),
};

impl ToolExample {
    /// The steps beside the artifact, on stderr.
    pub fn notes(&self) -> String {
        let n = self.name;
        format!(
            "# {n}: {about}
# stdout is the board, a whole document. This example shows a SEPARATE TOOL working with a board:
# it follows the event log, makes every decision itself, and writes the rows it owns. margin runs
# nothing for it, and no margin daemon or handler is involved.
#   1. create the board
#        margin example {n} | margin new {n}
#   2. take the tool (bash + jq) and start it; it registers itself as the owner of the ids run and run-...
#        margin example {n} --tool > {n}.tool.sh && chmod +x {n}.tool.sh
#        ./{n}.tool.sh &                 # its state (queue, logs) goes to ./runs-state, or $RUNS_DIR
#   3. submit work from anywhere (another directory or cron: add --project <project>)
#        margin emit sim.requested '{{\"label\": \"sim A\", \"cmd\": [\"sleep\", \"30\"]}}'
#   4. act on it: X on the running row cancels it, D on a waiting row drops it; from a script
#        margin act {n} run-<seq> cancel        |        margin act {n} run-<seq> drop
#   5. show it
#        margin open {n}
# The tool is yours to replace: order, one-at-a-time, cancel and restart behavior are all in that file.
# What it uses of margin: owner add, events --follow --cursor ... --no-commit / --commit, apply --as.
",
            about = self.about
        )
    }
}

pub fn get(name: &str) -> Option<&'static Example> {
    EXAMPLES.iter().find(|e| e.name == name)
}

/// `margin example`: the names, and how to use one.
pub fn list() -> String {
    let mut s = String::from("examples: complete dashboards to copy from (margin help dashboards explains the parts)\n");
    for e in EXAMPLES {
        s += &format!("  {:<9} {}\n", e.name, e.about);
    }
    s += &format!("  {:<9} {}\n", RUNS.name, RUNS.about);
    s += "\n  margin example <name>          the board: a whole document, ready for `margin new <board>`\n";
    s += "  margin example <name> --script the source that keeps it current (bash + jq), run by its watches\n";
    s += "  margin example <name> --data   a sample of the data that source reads\n";
    s += "  margin example runs --tool     the outside tool of the runs example (it has no --script or --data)\n";
    s += "\n  margin example reviews | margin new reviews && margin render reviews --width 100\n";
    s
}

impl Example {
    /// What goes to stderr beside the board: the steps from this JSON to a live board kept by
    /// its watches. On stderr so that `margin example <name> | margin new <board>` pipes clean JSON.
    pub fn notes(&self) -> String {
        let n = self.name;
        let arg = if self.arg.is_empty() { String::new() } else { format!(" {}", self.arg) };
        let setup: String = self.setup.lines().map(|l| format!("#        {l}\n")).collect();
        let how = match self.owner {
            Some((owner, owns)) => format!(
                "#      the rows are a set that changes: the owner {owner} writes the ids `{owns}` and `{owns}-...`, and one
#      watched row, sync, runs the source; each check writes the whole set as that owner and says how
#      many in its own row. Once it is registered those ids are read-only for you: every other id in
#      the board is yours to write
"
            ),
            None => "#      the rows are fixed things: one watch a row, its parameter naming the thing. Each row belongs to
#      its watch (margin set on it is refused until margin watch rm); every other id is yours
"
            .to_string(),
        };
        format!(
            "# {n}: {about}
# stdout is the board, a whole document: {{title, purpose, hints, blocks}}. From here to a live board:
#   1. create the board (prints `{n} rev 1`), and look at one frame of it as text
#        margin example {n} | margin new {n}
#        margin render {n} --width 100 --height 40
#   2. take the source that keeps it current, and the sample data it reads
#        margin example {n} --script > {n}.source.sh && chmod +x {n}.source.sh
#        margin example {n} --data > {n}.data.json
#   3. run it by hand: what one check prints (outside a watch it writes nothing)
#        ./{n}.source.sh {n}.data.json{arg}
#   4. register it and watch: margin's daemon then runs it on its interval and writes what it says,
#      with no AI involved and no crontab line (margin watch ls shows each check)
{setup}{how}#   5. make a row's link open: on a row with a target, enter (or a click on a table row's ›, one
#      click on a link or status row) appends `{n}.open`, and the pane runs nothing itself. This
#      ready-made handler opens it; register it once per project
#        margin handler add open --on '*.open' -- margin handle open
#   6. show it: its own pane, or a tab of a pane that is already open
#        margin open {n}        |        margin tab <that pane's board> add {n}
{more}",
            more = self.more,
            about = self.about,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::parse_line;
    use crate::doc::Doc;
    use crate::store::tests::temp_store;
    use serde_json::Value;

    fn doc(e: &Example) -> Doc {
        let mut v: Value = serde_json::from_str(e.artifact).unwrap_or_else(|x| panic!("{}.json: {x}", e.name));
        for k in ["title", "purpose", "hints", "blocks"] {
            assert!(v.get(k).is_some(), "{}.json has no {k:?}", e.name);
        }
        v["id"] = serde_json::json!(e.name);
        serde_json::from_value(v).unwrap_or_else(|x| panic!("{}.json: {x}", e.name))
    }

    /// The watches `setup` adds, as (board, id, source, parameters).
    fn watches(e: &Example) -> Vec<(String, String, String, Vec<String>)> {
        e.setup
            .lines()
            .filter_map(|l| l.strip_prefix("margin watch add "))
            .map(|l| {
                let w: Vec<&str> = l.split_whitespace().take_while(|w| !w.starts_with("--")).collect();
                (w[0].into(), w[1].into(), w[2].into(), w[3..].iter().map(|s| s.to_string()).collect())
            })
            .collect()
    }

    /// A source's protocol object, as the daemon reads it.
    fn output(e: &Example, line: &str) -> crate::source::Output {
        match crate::source::parse(line.as_bytes(), "", &crate::source::Exit::Code(0), false) {
            crate::source::Outcome::Live(o) => o,
            x => panic!("{}: not a live answer: {x:?}: {line}", e.name),
        }
    }

    /// The three boards the kit promises, each listed with what it shows, and steps that keep
    /// it current with watches: no handler for a refresh, no crontab line.
    #[test]
    fn list_names_every_example() {
        let l = list();
        for n in ["reviews", "services", "tracker"] {
            assert!(get(n).is_some(), "{n}");
        }
        for e in EXAMPLES {
            assert!(l.contains(&format!("  {} ", e.name)) && l.contains(e.about), "{}", e.name);
            let notes = e.notes();
            assert!(notes.contains(&format!("margin example {0} | margin new {0}", e.name)));
            for line in e.setup.lines() {
                assert!(notes.contains(&format!("#        {line}\n")), "{}: the steps print {line}", e.name);
                assert!(
                    e.script.contains(line) || line.starts_with(&format!("margin watch add {} svc-", e.name)),
                    "{}: the script's header says {line}",
                    e.name
                );
            }
            assert!(!watches(e).is_empty() && watches(e).iter().all(|w| w.0 == e.name), "{}", e.name);
            assert!(
                e.setup.lines().filter(|l| l.starts_with("margin watch add ")).all(|l| l.ends_with(" --for never")),
                "{}: a board's rows never expire",
                e.name
            );
            let low = format!("{notes}{}", e.script).to_lowercase();
            for gone in ["feed", "crontab -e", "* * *", "cron:", "--on {}.refresh", "handler add {}-refresh"] {
                assert!(!low.contains(&gone.replace("{}", e.name)), "{}: {gone}", e.name);
            }
            assert!(
                !low.lines().any(|l| l.contains("owner") && l.contains("--expect-every")),
                "{}: an owner's rows say as_of and stale_after",
                e.name
            );
            match e.owner {
                Some((name, owns)) => {
                    assert!(e.setup.starts_with(&format!("margin owner add {name} --board {} --owns {owns}\n", e.name)), "{}", e.name);
                    assert!(e.script.contains(&format!("\"$MARGIN_BIN\" apply \"$MARGIN_BOARD\" --as {name} --replace")), "{}", e.name);
                }
                None => assert!(!e.setup.contains("owner add") && !e.script.contains("apply"), "{}", e.name),
            }
        }
        assert!(get("nope").is_none());
    }

    /// Each board is a whole document the store takes: every block passes the schema
    /// (`check_block`, on the way through `Store::put`). It holds none of its watches' ids
    /// (watch add refuses an id the board has).
    #[test]
    fn every_artifact_applies() {
        for e in EXAMPLES {
            let st = temp_store();
            let d = doc(e);
            assert!(!d.purpose.is_empty() && !d.hints.is_empty(), "{}: a dashboard states its purpose and hints", e.name);
            assert!(d.blocks.iter().all(|b| b.kind != "section" || b.s("title") != "Goal"), "{}: purpose stands where a Goal section did", e.name);
            for (_, id, _, _) in watches(e) {
                assert!(d.find(&id).is_none(), "{}: the board already has {id}", e.name);
            }
            st.put(d, None).unwrap_or_else(|x| panic!("{}: {x}", e.name));
            let _ = std::fs::remove_dir_all(&st.home);
        }
    }

    /// The board without `as_of` (the write's time) anywhere.
    fn timeless(st: &crate::store::Store, name: &str) -> Value {
        fn strip(v: &mut Value) {
            match v {
                Value::Object(m) => {
                    m.remove("as_of");
                    m.values_mut().for_each(strip);
                }
                Value::Array(a) => a.iter_mut().for_each(strip),
                _ => {}
            }
        }
        let mut v = serde_json::to_value(&st.load(name).unwrap().blocks).unwrap();
        strip(&mut v);
        v
    }

    /// The source's sample output fits the board it keeps. A set's rows are written as their
    /// owner (so every id sits inside its prefix) onto the example board and change nothing:
    /// the board already holds exactly those rows. A watch's answer becomes a row with a value
    /// in every column of its table. The last line (or each, for one watch a row) is the
    /// protocol object of a live answer.
    #[test]
    fn every_source_output_fits_its_board() {
        for e in EXAMPLES {
            let lines: Vec<&str> = e.out.lines().collect();
            assert!(!lines.is_empty(), "{}: the source prints nothing", e.name);
            let st = temp_store();
            st.put(doc(e), None).unwrap();
            match e.owner {
                Some((name, owns)) => {
                    let o = output(e, lines.last().unwrap());
                    assert!(o.state == "ok" && !o.text.is_empty() && !o.result.is_empty(), "{}: {o:?}", e.name);
                    let ops: Vec<_> =
                        lines[..lines.len() - 1].iter().flat_map(|l| parse_line(l).unwrap_or_else(|x| panic!("{}: {x}", e.name))).collect();
                    assert!(!ops.is_empty(), "{}: no rows", e.name);
                    crate::owner::edit_registry(&st, |r| {
                        r.add(crate::owner::Owner {
                            name: name.into(),
                            board: e.name.into(),
                            owns: owns.into(),
                            expect_every: None,
                            added: String::new(),
                            last_write: String::new(),
                        })
                    })
                    .unwrap();
                    let before = timeless(&st, e.name);
                    st.apply_as_replacing(e.name, name, &ops).unwrap_or_else(|x| panic!("{}: {x}", e.name));
                    assert_eq!(
                        timeless(&st, e.name),
                        before,
                        "{}.json and {}.source.out disagree: regenerate the board's rows from the source",
                        e.name,
                        e.name
                    );
                    // into a board with the containers only, the same rows land
                    let st2 = temp_store();
                    let mut bare = doc(e);
                    fn prune(bs: &mut Vec<crate::doc::Block>, owns: &str) {
                        bs.retain(|b| !crate::store::owns(owns, &b.id));
                        bs.iter_mut().for_each(|b| prune(&mut b.children, owns));
                    }
                    prune(&mut bare.blocks, owns);
                    st2.put(bare, None).unwrap();
                    crate::owner::edit_registry(&st2, |r| {
                        r.add(crate::owner::Owner {
                            name: name.into(),
                            board: e.name.into(),
                            owns: owns.into(),
                            expect_every: None,
                            added: String::new(),
                            last_write: String::new(),
                        })
                    })
                    .unwrap();
                    st2.apply_as_replacing(e.name, name, &ops).unwrap_or_else(|x| panic!("{}: {x}", e.name));
                    assert_eq!(timeless(&st2, e.name), before, "{}: the rows land where the board ships them", e.name);
                    let _ = std::fs::remove_dir_all(&st2.home);
                }
                None => {
                    let ws = watches(e);
                    assert_eq!(lines.len(), ws.len(), "{}: one line a watch", e.name);
                    let d = st.load(e.name).unwrap();
                    for ((_, id, source, args), line) in ws.iter().zip(&lines) {
                        let o = output(e, line);
                        let w: crate::watched::Watch = serde_json::from_value(serde_json::json!({
                            "board": e.name, "id": id, "source": source, "args": args, "parent": "svc", "state": "live", "added": "", "started": ""
                        }))
                        .unwrap();
                        let place = crate::watched::place_in(&d, Some("svc")).unwrap();
                        let crate::watched::Place::Table(cols) = &place else { panic!("{}: svc is a table", e.name) };
                        let b = crate::watched::block_for(&w, &o, &place, &crate::watched::Fresh::default());
                        for (key, _) in cols {
                            assert!(b.f["cells"].get(key).is_some(), "{}: {id} has no {key}: {line}", e.name);
                        }
                        assert!(b.opt("target").is_some(), "{}: {id} opens nothing", e.name);
                        d.clone().apply(&crate::doc::Op::Add { parent: Some("svc".into()), block: b, before: None, after: None }).unwrap();
                    }
                }
            }
            let _ = std::fs::remove_dir_all(&st.home);
        }
    }

    /// Where bash and jq are installed, the source run by hand on the sample data prints the
    /// stored output (stderr's rows, then stdout's object; for one watch a row, each watch's
    /// parameter in turn). A missing data file is an error on stderr and a non-zero exit, never
    /// an empty set. (A build sandbox without jq skips the run; the stored output is still held
    /// to the board above.)
    #[test]
    fn every_source_prints_its_stored_output() {
        let has = |c: &str| std::process::Command::new(c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false);
        if !has("bash") || !has("jq") {
            eprintln!("skipped: bash or jq is not on PATH");
            return;
        }
        for e in EXAMPLES {
            let dir = std::env::temp_dir().join(format!("margin-example-{}-{}", std::process::id(), e.name));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("source.sh"), e.script).unwrap();
            std::fs::write(dir.join("data.json"), e.data).unwrap();
            let run = |data: &str, args: &[String]| {
                std::process::Command::new("bash")
                    .arg(dir.join("source.sh"))
                    .arg(dir.join(data))
                    .args(args)
                    .env_remove("MARGIN_BOARD")
                    .env_remove("MARGIN_WATCH")
                    .output()
                    .unwrap()
            };
            let params: Vec<Vec<String>> = match e.owner {
                Some(_) => vec![vec![]],
                None => watches(e).into_iter().map(|w| w.3).collect(),
            };
            let mut got = String::new();
            for p in &params {
                let o = run("data.json", p);
                assert!(o.status.success(), "{} {p:?}: {}", e.name, String::from_utf8_lossy(&o.stderr));
                got += &String::from_utf8_lossy(&o.stderr);
                got += &String::from_utf8_lossy(&o.stdout);
            }
            assert_eq!(got, e.out, "{}.source.sh no longer prints {}.source.out", e.name, e.name);
            let o = run("absent.json", &params[0]);
            assert!(!o.status.success() && o.stdout.is_empty() && !o.stderr.is_empty(), "{}", e.name);
            if e.owner.is_none() {
                let o = run("data.json", &["no-such-service".to_string()]);
                assert!(!o.status.success() && o.stdout.is_empty() && !o.stderr.is_empty(), "{}: an unknown parameter is a broken check", e.name);
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// The services board's plot is bound to a dataset: the artifact says which, the steps
    /// register it and append to it, and with records there the plot draws them (before that,
    /// its place names the command that registers the dataset).
    #[test]
    fn the_services_plot_reads_a_dataset_the_steps_register_and_append_to() {
        let e = get("services").unwrap();
        let d = doc(e);
        let plot = d.find("latency").expect("the latency plot");
        assert_eq!((plot.kind.as_str(), plot.opt("data"), plot.strs("y")), ("plot", Some("latency"), vec!["p50".to_string(), "p95".to_string()]));
        assert!(plot.f.get("series").is_none(), "its numbers are not in the document");
        let notes = e.notes();
        let lines: Vec<&str> = notes.lines().map(|l| l.trim_start_matches('#').trim()).collect();
        let at =
            lines.iter().position(|l| *l == "margin data add latency --cap 600 --expect-every 30s").expect("the step that registers the dataset");
        assert!(
            lines[at + 1].starts_with("while ") && lines[at + 2].starts_with("margin data append latency ") && lines[at + 3] == "done",
            "a three-line loop: {:?}",
            &lines[at + 1..at + 4]
        );
        for other in EXAMPLES.iter().filter(|x| x.name != "services") {
            assert!(!other.notes().contains("margin data"), "{}", other.name);
        }
        // the board as the pane draws it: without the dataset, then with records of the loop's shape
        let st = temp_store();
        st.put(d.clone(), None).unwrap();
        let frame = |st: &crate::store::Store| {
            let raw = st.load("services").unwrap();
            let snap = std::rc::Rc::new(crate::data::Snapshot::load(st, &crate::data::wants(&raw, 100), &mut crate::data::Cache::default()));
            crate::data::install(snap.clone());
            let shown = crate::data::expand(&raw, &snap);
            let (cfg, state, view) = (crate::config::Config::default(), crate::store::State::default(), crate::store::View::default());
            let mut sc = crate::scene::Scene::new(&cfg);
            let inp = crate::scene::Input {
                doc: &shown,
                state: &state,
                view: &view,
                delivered: 0,
                unread: 0,
                now: 1.0,
                wall: 1_794_000_057.0,
                cfg: &cfg,
                kitty: false,
                cell: (10, 20),
                focused_pane: false,
                mouse: false,
                project: "p",
                w: 100,
                h: 40,
                activity: &[],
            };
            sc.frame(&inp).grid.to_text()
        };
        let before = frame(&st);
        assert!(before.contains("no dataset \"latency\" (margin data add latency)") && before.contains("no services yet"), "{before}");
        st.data_add(
            "latency",
            crate::data::Dataset { cap: Some(600), expect_every: Some(30.0), added: crate::util::now_rfc3339(), ..Default::default() },
        )
        .unwrap();
        for i in 0..12 {
            st.data_append("latency", None, &[serde_json::json!({"t": 1_794_000_000 + i * 5, "p50": 30 + i % 7, "p95": 120 + (i * 37) % 150})])
                .unwrap();
        }
        let after = frame(&st);
        assert!(
            !after.contains("no dataset") && after.contains("● p50") && after.contains("● p95") && after.contains("-57s") && after.contains("now"),
            "{after}"
        );
        assert_eq!(st.load("services").unwrap().rev, 1, "twelve appends, the same revision");
        let _ = std::fs::remove_dir_all(&st.home);
    }

    /// The examples are for anyone: no name, no machine path.
    #[test]
    fn examples_name_no_one() {
        for e in EXAMPLES {
            for (what, s) in [("json", e.artifact), ("script", e.script), ("data", e.data), ("notes", &e.notes()[..])] {
                let low = s.to_lowercase();
                assert!(!low.contains("sulin") && !low.contains("/home/"), "{}.{what}", e.name);
            }
        }
    }
}
