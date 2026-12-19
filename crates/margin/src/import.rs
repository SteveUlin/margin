//! `margin graph import`: the nodes of a `graph` block read from real data, `cargo metadata`
//! or a DOT graph, and written in one checked write.
//!
//! Two readers turn their input into `Read`, a list of parts in a fixed order with what each
//! uses; `blocks` gives the parts their ids (`<graph>-<slug>`) and makes the node blocks; `write`
//! puts them under the graph through `Store::patch`, the path `margin apply` takes, so the schema
//! and ownership checks apply and nothing is written unless all of it is. The same input makes
//! the same blocks, and the store keeps the revision when the blocks are the ones there
//! (`Store::patch_locked` saves only when the content changed), so a second import is no write.

use crate::doc::{Block, Op};
use crate::store::Store;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The longest id the store takes (`util::valid_id`).
const MAX_ID: usize = 64;
/// The longest graph id: room is left for `-` and a slug of at least a few characters with a
/// clash's `-NN`.
const MAX_GRAPH_ID: usize = 56;
/// How deep `{ … }` blocks may nest in a DOT input: a deeper one is refused, so `{{{{…` cannot
/// take the parser's stack (each level is one recursion).
pub const MAX_DEPTH: usize = 64;

/// One part read from the input, before it has an id.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    /// what its id's slug is made from: a crate's name, a DOT node's id
    pub name: String,
    /// what the node shows: the name, or a DOT label
    pub text: String,
    pub note: Option<String>,
    /// the parts it uses, by index, ascending, each once
    pub uses: Vec<usize>,
    /// a crate outside the workspace: drawn inside the folded `external` node
    pub external: bool,
}

/// What a reader made of its input.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Read {
    pub parts: Vec<Part>,
    /// what was read and not used, as (what, how many), in the order said
    pub ignored: Vec<(&'static str, usize)>,
    /// what the options left out, said after the counts (`41 external crates not shown`)
    pub left_out: Vec<String>,
    /// how to narrow an input with too many parts
    pub narrow: &'static str,
}

impl Read {
    /// The node blocks a graph gets: the parts, and the `external` node when a part is one.
    pub fn nodes(&self) -> usize {
        self.parts.len() + usize::from(self.parts.iter().any(|p| p.external))
    }

    pub fn edges(&self) -> usize {
        self.parts.iter().map(|p| p.uses.len()).sum()
    }

    /// `plan/deps: 12 nodes, 14 edges (ignored: 9 attributes, 1 subgraph)`.
    pub fn summary(&self, art: &str, id: &str) -> String {
        let mut s = format!("{art}/{id}: {}, {}", count(self.nodes(), "node", "nodes"), count(self.edges(), "edge", "edges"));
        let ignored: Vec<String> = self.ignored.iter().filter(|(_, n)| *n > 0).map(|(w, n)| plural(*n, w)).collect();
        if !ignored.is_empty() {
            s += &format!(" (ignored: {})", ignored.join(", "));
        }
        for l in &self.left_out {
            s += &format!("; {l}");
        }
        s
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `1 attribute`, `9 attributes`: `what` is the plural; its singular drops the final `s`.
fn plural(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {}", what.strip_suffix('s').unwrap_or(what))
    } else {
        format!("{n} {what}")
    }
}

/// The slug of a name: `[A-Za-z0-9_-]` kept, every run of anything else one `-`, `-` trimmed
/// from both ends; nothing left is `n`.
pub fn slug(name: &str) -> String {
    let mut s = String::new();
    let mut gap = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            if gap {
                s.push('-');
                gap = false;
            }
            s.push(c);
        } else {
            gap = true;
        }
    }
    let s = s.trim_matches('-');
    if s.is_empty() {
        "n".into()
    } else {
        s.into()
    }
}

/// `base` cut so that it and `suffix` fit `MAX_ID` bytes (both ASCII), without a `-` left at the
/// cut.
fn fit(base: &str, suffix: &str) -> String {
    let room = MAX_ID.saturating_sub(suffix.len());
    let cut = if base.len() > room { base[..room].trim_end_matches('-') } else { base };
    format!("{cut}{suffix}")
}

/// An id for `base` that is not in `used` (then added to it): `base`, else `base-2`, `base-3`, …
fn unique(base: &str, used: &mut HashSet<String>) -> String {
    let mut id = fit(base, "");
    let mut k = 2;
    while used.contains(&id) {
        id = fit(base, &format!("-{k}"));
        k += 1;
    }
    used.insert(id.clone());
    id
}

/// The node blocks for graph `gid`: the parts in order, the external ones inside one folded node
/// `<gid>-external` after them. Ids in `taken` (the board's blocks outside this graph) are not
/// given out, so the write never fails on a duplicate. More than `depmap::MAX_ROWS` nodes is
/// refused, saying how to narrow the input.
pub fn blocks(gid: &str, read: &Read, taken: &HashSet<String>) -> Result<Vec<Block>, String> {
    if gid.len() > MAX_GRAPH_ID {
        return Err(format!(
            "graph id {gid:?} is {} bytes: node ids are <id>-<name> within {MAX_ID}, so use an id of at most {MAX_GRAPH_ID}",
            gid.len()
        ));
    }
    let n = read.nodes();
    if n > crate::depmap::MAX_ROWS {
        return Err(format!(
            "{n} nodes: a graph lays out at most {} rows, and a cut would draw a graph that is not the input; {}",
            crate::depmap::MAX_ROWS,
            read.narrow
        ));
    }
    let mut used = taken.clone();
    let any_external = read.parts.iter().any(|p| p.external);
    let group = any_external.then(|| unique(&format!("{gid}-external"), &mut used));
    let ids: Vec<String> = read.parts.iter().map(|p| unique(&format!("{gid}-{}", slug(&p.name)), &mut used)).collect();
    let node = |i: usize| {
        let p = &read.parts[i];
        let mut f = Map::new();
        f.insert("text".into(), json!(p.text));
        if let Some(note) = &p.note {
            f.insert("note".into(), json!(note));
        }
        if !p.uses.is_empty() {
            f.insert("uses".into(), json!(p.uses.iter().map(|u| &ids[*u]).collect::<Vec<_>>()));
        }
        Block { kind: "node".into(), id: ids[i].clone(), children: Vec::new(), f }
    };
    let mut out: Vec<Block> = (0..read.parts.len()).filter(|&i| !read.parts[i].external).map(node).collect();
    if let Some(g) = group {
        let mut f = Map::new();
        f.insert("text".into(), json!("external"));
        f.insert("note".into(), json!("outside the workspace"));
        f.insert("folded".into(), json!(true));
        let children = (0..read.parts.len()).filter(|&i| read.parts[i].external).map(node).collect();
        out.push(Block { kind: "node".into(), id: g, children, f });
    }
    Ok(out)
}

/// Write `nodes` as the children of graph `gid` on board `art`: a new graph under `parent` (None:
/// the top level), or the graph that is there with its own fields and its place kept. One write
/// through `Store::patch`. Returns the board's revision after it and whether it moved.
pub fn write(st: &Store, art: &str, gid: &str, parent: Option<&str>, read: &Read) -> Result<(u64, bool), String> {
    if !crate::util::valid_id(gid) {
        return Err(format!("bad graph id {gid:?}: letters, digits, - and _, at most {MAX_ID}"));
    }
    let doc = st.load(art)?;
    let old = doc.find(gid);
    if let Some(b) = old.filter(|b| b.kind != "graph") {
        return Err(format!("{gid} is a {} on {art}, not a graph: import into another id, or remove it first (margin rm {art} {gid})", b.kind));
    }
    // every id on the board but the graph's own subtree, which the import replaces
    let mut inside = HashSet::new();
    if let Some(g) = old {
        crate::doc::walk(&g.children, &mut |b, _, _| {
            inside.insert(b.id.clone());
        });
    }
    let taken: HashSet<String> = doc.ids().into_iter().filter(|i| !inside.contains(i)).collect();
    let children = blocks(gid, read, &taken)?;
    let block = match old {
        Some(g) => Block { children, ..g.clone() },
        None => Block { kind: "graph".into(), id: gid.into(), children, f: Map::new() },
    };
    let rev = st.patch(art, &[Op::Replace { block, parent: parent.map(String::from) }], None)?;
    Ok((rev, rev != doc.rev))
}

/// Which crates outside the workspace a cargo import shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum External {
    /// the workspace's own crates only
    None,
    /// and the crates a member depends on directly
    Direct,
    /// and every crate they depend on in turn
    All,
}

impl External {
    pub fn parse(s: &str) -> Result<External, String> {
        match s {
            "none" => Ok(External::None),
            "direct" => Ok(External::Direct),
            "all" => Ok(External::All),
            _ => Err(format!("--external {s:?}: none, direct or all")),
        }
    }
}

/// Whether a dependency of these kinds counts: normal and build always (a kind of null is
/// normal; no `dep_kinds` at all, as cargo before 1.41 wrote, is normal), dev ones with `dev`.
/// Returns (counts, would count with --dev).
fn kinds_count(kinds: &[Option<&str>], dev: bool) -> (bool, bool) {
    if kinds.is_empty() {
        return (true, true);
    }
    let plain = kinds.iter().any(|k| matches!(k, None | Some("normal") | Some("build")));
    let is_dev = kinds.contains(&Some("dev"));
    (plain || (dev && is_dev), plain || is_dev)
}

/// Read `cargo metadata --format-version 1` (with or without `--no-deps`): a part per workspace
/// member sorted by name, `note` its version, and with `external` the crates outside it, sorted
/// by name then version.
pub fn cargo(input: &str, external: External, dev: bool) -> Result<Read, String> {
    let v: Value = serde_json::from_str(input.trim())
        .map_err(|e| format!("stdin is not JSON ({e}); --from cargo reads what `cargo metadata --format-version 1` prints"))?;
    let missing = |what: &str| {
        format!("stdin is not cargo metadata: it has no {what:?} list; --from cargo reads what `cargo metadata --format-version 1` prints")
    };
    let pkgs = v.get("packages").and_then(Value::as_array).ok_or_else(|| missing("packages"))?;
    let members = v.get("workspace_members").and_then(Value::as_array).ok_or_else(|| missing("workspace_members"))?;
    let s = |p: &Value, k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    // id → (name, version)
    let mut by_id: HashMap<String, (String, String)> = HashMap::new();
    for p in pkgs {
        by_id.insert(s(p, "id"), (s(p, "name"), s(p, "version")));
    }
    let mut mem: Vec<String> = Vec::new();
    for m in members {
        let id = m.as_str().unwrap_or("").to_string();
        if !by_id.contains_key(&id) {
            return Err(format!("workspace member {id:?} is not among the packages: not cargo metadata as cargo writes it"));
        }
        mem.push(id);
    }
    let is_member: HashSet<&str> = mem.iter().map(String::as_str).collect();
    // each package's dependencies that count, by id; and how many a member has only as dev ones
    let mut deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut dev_only: HashSet<(String, String)> = HashSet::new();
    let resolve = v.get("resolve").and_then(|r| r.get("nodes")).and_then(Value::as_array);
    let mut left_out = Vec::new();
    match resolve {
        Some(nodes) => {
            for n in nodes {
                let from = s(n, "id");
                let mut out = Vec::new();
                for d in n.get("deps").and_then(Value::as_array).into_iter().flatten() {
                    let to = s(d, "pkg");
                    if !by_id.contains_key(&to) {
                        continue;
                    }
                    let kinds: Vec<Option<&str>> =
                        d.get("dep_kinds").and_then(Value::as_array).into_iter().flatten().map(|k| k.get("kind").and_then(Value::as_str)).collect();
                    match kinds_count(&kinds, dev) {
                        (true, _) => out.push(to),
                        (false, true) if is_member.contains(from.as_str()) => {
                            dev_only.insert((from.clone(), to));
                        }
                        _ => {}
                    }
                }
                deps.insert(from, out);
            }
        }
        None => {
            // `--no-deps`: a member's dependencies by name, a member's own name first; the rest
            // are known by name and version requirement only
            let member_named: HashMap<String, String> = mem.iter().map(|id| (by_id[id].0.clone(), id.clone())).collect();
            for (id, p) in pkgs.iter().map(|p| (s(p, "id"), p)).filter(|(id, _)| is_member.contains(id.as_str())) {
                let mut out = Vec::new();
                for d in p.get("dependencies").and_then(Value::as_array).into_iter().flatten() {
                    let (name, kind) = (s(d, "name"), d.get("kind").and_then(Value::as_str));
                    let to = match member_named.get(&name) {
                        Some(m) => m.clone(),
                        None => {
                            let key = format!("registry:{name}");
                            by_id.entry(key.clone()).or_insert_with(|| (name.clone(), s(d, "req")));
                            key
                        }
                    };
                    match kinds_count(&[kind], dev) {
                        (true, _) => out.push(to),
                        (false, true) => {
                            dev_only.insert((id.clone(), to));
                        }
                        _ => {}
                    }
                }
                deps.insert(id, out);
            }
            if external == External::All {
                left_out.push("--external all needs the resolve graph (cargo metadata without --no-deps): showing direct dependencies".into());
            }
        }
    }
    // every crate outside the workspace reachable from a member, and those a member names
    let direct: HashSet<String> =
        mem.iter().flat_map(|m| deps.get(m).into_iter().flatten()).filter(|d| !is_member.contains(d.as_str())).cloned().collect();
    let mut all: HashSet<String> = HashSet::new();
    let mut todo: Vec<String> = direct.iter().cloned().collect();
    while let Some(x) = todo.pop() {
        if all.insert(x.clone()) {
            todo.extend(deps.get(&x).into_iter().flatten().filter(|d| !is_member.contains(d.as_str())).cloned());
        }
    }
    let shown_ext: HashSet<String> = match external {
        External::None => HashSet::new(),
        External::Direct => direct.clone(),
        External::All if resolve.is_some() => all.clone(),
        External::All => direct.clone(),
    };
    let key = |id: &String| (by_id[id].0.clone(), by_id[id].1.clone(), id.clone());
    mem.sort_by_key(key);
    let mut ext: Vec<String> = shown_ext.iter().cloned().collect();
    ext.sort_by_key(key);
    let order: Vec<String> = mem.iter().chain(ext.iter()).cloned().collect();
    let at: HashMap<&str, usize> = order.iter().enumerate().map(|(i, id)| (id.as_str(), i)).collect();
    let parts = order
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let (name, version) = &by_id[id];
            let mut uses: Vec<usize> = deps.get(id).into_iter().flatten().filter_map(|d| at.get(d.as_str()).copied()).collect();
            uses.sort_unstable();
            uses.dedup();
            Part { name: name.clone(), text: name.clone(), note: (!version.is_empty()).then(|| version.clone()), uses, external: i >= mem.len() }
        })
        .collect();
    let known = if resolve.is_some() { all.len() } else { direct.len() };
    let hidden = known - shown_ext.len().min(known);
    if hidden > 0 {
        let how = match external {
            External::None => "--external direct or all shows them",
            _ => "--external all shows them",
        };
        left_out.insert(0, format!("{} not shown ({how})", count(hidden, "external crate", "external crates")));
    }
    if !dev_only.is_empty() {
        left_out.push(format!("{} not shown (--dev shows them)", count(dev_only.len(), "dev-only dependency", "dev-only dependencies")));
    }
    Ok(Read { parts, ignored: Vec::new(), left_out, narrow: "show fewer crates: --external direct, or --external none (the default)" })
}

// ---------------------------------------------------------------------------------------------
// DOT

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    /// an id, and whether it was an HTML string `<…>`; `bare` says a keyword may be meant
    Id {
        s: String,
        html: bool,
        bare: bool,
    },
    LBrace,
    RBrace,
    LBrack,
    RBrack,
    Eq,
    Semi,
    Comma,
    Colon,
    /// `->` or `--`
    Edge,
    Eof,
}

impl Tok {
    fn say(&self) -> String {
        match self {
            Tok::Id { s, html: true, .. } => format!("<{}>", short(s)),
            Tok::Id { s, .. } => format!("{:?}", short(s)),
            Tok::LBrace => "{".into(),
            Tok::RBrace => "}".into(),
            Tok::LBrack => "[".into(),
            Tok::RBrack => "]".into(),
            Tok::Eq => "=".into(),
            Tok::Semi => ";".into(),
            Tok::Comma => ",".into(),
            Tok::Colon => ":".into(),
            Tok::Edge => "an edge (-> or --)".into(),
            Tok::Eof => "the end of the input".into(),
        }
    }
    /// The keyword this bare word is, lowercased (DOT's keywords take any case).
    fn kw(&self) -> Option<String> {
        match self {
            Tok::Id { s, bare: true, .. } => {
                let l = s.to_ascii_lowercase();
                ["strict", "graph", "digraph", "node", "edge", "subgraph"].contains(&l.as_str()).then_some(l)
            }
            _ => None,
        }
    }
}

fn short(s: &str) -> String {
    let c: String = s.chars().take(24).collect();
    if c.len() < s.len() {
        format!("{c}…")
    } else {
        c
    }
}

/// The input as tokens, each with its line.
fn lex(src: &str) -> Result<Vec<(Tok, usize)>, String> {
    let c: Vec<char> = src.chars().collect();
    let (mut i, mut line, mut fresh) = (0usize, 1usize, true);
    let mut out = Vec::new();
    let word = |ch: char| ch.is_ascii_alphanumeric() || ch == '_' || ch as u32 >= 0x80;
    while i < c.len() {
        let ch = c[i];
        let next = c.get(i + 1).copied();
        if ch == '\n' {
            line += 1;
            fresh = true;
            i += 1;
            continue;
        }
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        let at_start = fresh;
        fresh = false;
        match ch {
            '#' if at_start => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            '/' if next == Some('/') => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            '/' if next == Some('*') => {
                let start = line;
                i += 2;
                loop {
                    match c.get(i) {
                        None => return Err(format!("line {start}: a comment /* is never closed with */")),
                        Some('*') if c.get(i + 1) == Some(&'/') => {
                            i += 2;
                            break;
                        }
                        Some('\n') => line += 1,
                        _ => {}
                    }
                    i += 1;
                }
            }
            '{' | '}' | '[' | ']' | '=' | ';' | ',' | ':' => {
                let t = match ch {
                    '{' => Tok::LBrace,
                    '}' => Tok::RBrace,
                    '[' => Tok::LBrack,
                    ']' => Tok::RBrack,
                    '=' => Tok::Eq,
                    ';' => Tok::Semi,
                    ',' => Tok::Comma,
                    _ => Tok::Colon,
                };
                out.push((t, line));
                i += 1;
            }
            '-' if next == Some('>') || next == Some('-') => {
                out.push((Tok::Edge, line));
                i += 2;
            }
            '-' | '.' | '0'..='9' => {
                // a numeral: -?(.[0-9]+ | [0-9]+(.[0-9]*)?)
                let start = i;
                if ch == '-' {
                    i += 1;
                }
                let digits = |i: &mut usize| {
                    let s = *i;
                    while c.get(*i).is_some_and(|d| d.is_ascii_digit()) {
                        *i += 1;
                    }
                    *i > s
                };
                let whole = digits(&mut i);
                let mut frac = false;
                if c.get(i) == Some(&'.') {
                    i += 1;
                    frac = digits(&mut i);
                }
                if !whole && !frac {
                    return Err(format!("line {line}: expected a number after {:?}", c[start..i].iter().collect::<String>()));
                }
                out.push((Tok::Id { s: c[start..i].iter().collect(), html: false, bare: false }, line));
            }
            '"' => {
                let start = line;
                let mut s = String::new();
                i += 1;
                loop {
                    match c.get(i) {
                        None => return Err(format!("line {start}: a quoted id is never closed with \"")),
                        Some('"') => {
                            i += 1;
                            break;
                        }
                        Some('\\') => {
                            match c.get(i + 1) {
                                Some('"') => s.push('"'),
                                Some('\\') => s.push('\\'),
                                Some('n') | Some('l') | Some('r') => s.push(' '),
                                // a line continued: nothing
                                Some('\n') => line += 1,
                                Some(o) => {
                                    s.push('\\');
                                    s.push(*o);
                                }
                                None => return Err(format!("line {start}: a quoted id is never closed with \"")),
                            }
                            i += 2;
                        }
                        Some('\n') => {
                            line += 1;
                            s.push(' ');
                            i += 1;
                        }
                        Some(o) => {
                            s.push(*o);
                            i += 1;
                        }
                    }
                }
                out.push((Tok::Id { s, html: false, bare: false }, line));
            }
            '<' => {
                let start = line;
                let mut depth = 1usize;
                let mut s = String::new();
                i += 1;
                loop {
                    match c.get(i) {
                        None => return Err(format!("line {start}: an HTML id <… is never closed with >")),
                        Some('<') => depth += 1,
                        Some('>') => {
                            depth -= 1;
                            if depth == 0 {
                                i += 1;
                                break;
                            }
                        }
                        Some('\n') => line += 1,
                        _ => {}
                    }
                    s.push(c[i]);
                    i += 1;
                }
                out.push((Tok::Id { s, html: true, bare: false }, line));
            }
            _ if word(ch) && !ch.is_ascii_digit() => {
                let start = i;
                while c.get(i).is_some_and(|&d| word(d)) {
                    i += 1;
                }
                out.push((Tok::Id { s: c[start..i].iter().collect(), html: false, bare: true }, line));
            }
            _ => return Err(format!("line {line}: unexpected {ch:?}: not DOT")),
        }
    }
    out.push((Tok::Eof, line));
    Ok(out)
}

#[derive(Default)]
struct Dot {
    toks: Vec<(Tok, usize)>,
    i: usize,
    /// node ids in first-mention order, and their labels (None: the id)
    names: Vec<String>,
    labels: Vec<Option<String>>,
    at: HashMap<String, usize>,
    uses: Vec<Vec<usize>>,
    /// every node mention, in order: a block's nodes are the ones mentioned while it was open
    mentions: Vec<usize>,
    depth: usize,
    attributes: usize,
    defaults: usize,
    ports: usize,
    subgraphs: usize,
    html_labels: usize,
}

impl Dot {
    fn peek(&self) -> &Tok {
        &self.toks[self.i.min(self.toks.len() - 1)].0
    }
    fn line(&self) -> usize {
        self.toks[self.i.min(self.toks.len() - 1)].1
    }
    fn bump(&mut self) -> Tok {
        let t = self.peek().clone();
        if self.i < self.toks.len() - 1 {
            self.i += 1;
        }
        t
    }
    fn err<T>(&self, expected: &str) -> Result<T, String> {
        Err(format!("line {}: expected {expected}, found {}", self.line(), self.peek().say()))
    }
    fn expect(&mut self, t: Tok, what: &str) -> Result<(), String> {
        if *self.peek() == t {
            self.bump();
            Ok(())
        } else {
            self.err(what)
        }
    }
    /// An id that is not a keyword.
    fn id(&mut self) -> Option<(String, bool)> {
        match self.peek() {
            Tok::Id { s, html, .. } if self.peek().kw().is_none() => {
                let r = (s.clone(), *html);
                self.bump();
                Some(r)
            }
            _ => None,
        }
    }

    fn intern(&mut self, name: String) -> usize {
        let i = match self.at.get(&name) {
            Some(&i) => i,
            None => {
                let i = self.names.len();
                self.at.insert(name.clone(), i);
                self.names.push(name);
                self.labels.push(None);
                self.uses.push(Vec::new());
                i
            }
        };
        self.mentions.push(i);
        i
    }

    fn graph(&mut self) -> Result<(), String> {
        if self.peek().kw().as_deref() == Some("strict") {
            self.bump();
        }
        match self.peek().kw().as_deref() {
            Some("graph") | Some("digraph") => {
                self.bump();
            }
            _ => return self.err("`graph` or `digraph` (a DOT file starts with one)"),
        }
        self.id();
        let open = self.line();
        self.expect(Tok::LBrace, "{ after the graph's name")?;
        self.stmts(open)?;
        if *self.peek() != Tok::Eof {
            return self.err("the end of the input after the graph's closing }");
        }
        Ok(())
    }

    /// Statements up to and including the `}` of a block opened on line `open`.
    fn stmts(&mut self, open: usize) -> Result<(), String> {
        loop {
            match self.peek() {
                Tok::RBrace => {
                    self.bump();
                    return Ok(());
                }
                Tok::Eof => return self.err(&format!("}} to close the {{ of line {open}")),
                Tok::Semi | Tok::Comma => {
                    self.bump();
                }
                _ => self.stmt()?,
            }
        }
    }

    fn stmt(&mut self) -> Result<(), String> {
        match self.peek().kw().as_deref() {
            Some("graph") | Some("node") | Some("edge") => {
                let k = self.peek().kw().unwrap_or_default();
                self.bump();
                if *self.peek() != Tok::LBrack {
                    return self.err(&format!("[ after {k} (a default statement)"));
                }
                self.defaults += 1;
                return self.attrs(None);
            }
            Some("subgraph") => {
                let set = self.block(true)?;
                return self.edges(set);
            }
            Some(_) => return self.err("a statement (a node, an edge, an attribute or a subgraph)"),
            None => {}
        }
        match self.peek() {
            Tok::LBrace => {
                let set = self.block(true)?;
                self.edges(set)
            }
            Tok::Id { .. } => {
                if self.toks.get(self.i + 1).map(|t| &t.0) == Some(&Tok::Eq) {
                    // a graph attribute, k = v
                    self.bump();
                    self.bump();
                    if self.id().is_none() {
                        return self.err("a value after =");
                    }
                    self.attributes += 1;
                    return Ok(());
                }
                let n = self.node()?;
                if *self.peek() == Tok::Edge {
                    self.edges(vec![n])
                } else {
                    self.attrs(Some(n))
                }
            }
            _ => self.err("a statement (a node, an edge, an attribute or a subgraph)"),
        }
    }

    /// A node id with its port, if any (`a:p:ne` is `a`).
    fn node(&mut self) -> Result<usize, String> {
        let Some((name, _)) = self.id() else { return self.err("a node id") };
        let n = self.intern(name);
        let mut port = false;
        while *self.peek() == Tok::Colon {
            self.bump();
            if self.id().is_none() {
                return self.err("a port after :");
            }
            port = true;
        }
        self.ports += usize::from(port);
        Ok(n)
    }

    /// A `subgraph NAME? { … }` or `{ … }`: the nodes mentioned inside it. `stmt`: a statement
    /// of its own, whose grouping is ignored and counted; else an edge's operand, which is read.
    fn block(&mut self, stmt: bool) -> Result<Vec<usize>, String> {
        if self.depth >= MAX_DEPTH {
            return Err(format!("line {}: blocks nested more than {MAX_DEPTH} deep", self.line()));
        }
        if self.peek().kw().as_deref() == Some("subgraph") {
            self.bump();
            self.id();
        }
        let open = self.line();
        self.expect(Tok::LBrace, "{ to open the subgraph")?;
        let from = self.mentions.len();
        self.depth += 1;
        let r = self.stmts(open);
        self.depth -= 1;
        r?;
        let mut set: Vec<usize> = Vec::new();
        for &m in &self.mentions[from..] {
            if !set.contains(&m) {
                set.push(m);
            }
        }
        // a block that is an edge's operand is read as an edge group; one that stands alone is
        // grouping, which a graph block has no place for
        if stmt && *self.peek() != Tok::Edge {
            self.subgraphs += 1;
        }
        Ok(set)
    }

    /// The rest of an edge statement after its first operand: `-> b -> {c d} [attrs]`. Without
    /// an edge it is a block standing alone.
    fn edges(&mut self, first: Vec<usize>) -> Result<(), String> {
        let mut left = first;
        while *self.peek() == Tok::Edge {
            self.bump();
            let right = match self.peek() {
                Tok::LBrace => self.block(false)?,
                t if t.kw().as_deref() == Some("subgraph") => self.block(false)?,
                _ => vec![self.node()?],
            };
            for &l in &left {
                for &r in &right {
                    if !self.uses[l].contains(&r) {
                        self.uses[l].push(r);
                    }
                }
            }
            left = right;
        }
        self.attrs(None)
    }

    /// Attribute lists `[k=v, k2=v2; …]…`: a node's `label` (`label_of`) is kept, the rest counted.
    fn attrs(&mut self, label_of: Option<usize>) -> Result<(), String> {
        while *self.peek() == Tok::LBrack {
            self.bump();
            loop {
                match self.peek().clone() {
                    Tok::RBrack => {
                        self.bump();
                        break;
                    }
                    Tok::Semi | Tok::Comma => {
                        self.bump();
                    }
                    Tok::Id { s: key, .. } => {
                        self.bump();
                        let mut val = None;
                        if *self.peek() == Tok::Eq {
                            self.bump();
                            match self.peek().clone() {
                                Tok::Id { s, html, .. } => {
                                    self.bump();
                                    val = Some((s, html));
                                }
                                _ => return self.err(&format!("a value after {key} =")),
                            }
                        }
                        match (key.as_str(), label_of, val) {
                            ("label", Some(n), Some((_, true))) => {
                                self.html_labels += 1;
                                self.labels[n] = None;
                            }
                            ("label", Some(n), Some((s, false))) => self.labels[n] = (!s.is_empty()).then_some(s),
                            _ => self.attributes += 1,
                        }
                    }
                    _ => return self.err("an attribute (k=v) or ]"),
                }
            }
        }
        Ok(())
    }
}

/// Read a DOT graph: a part per node in first-mention order, its text the `label` or the id; an
/// edge `a -> b` (or `a -- b`) is "a uses b". What is read and not used is counted.
pub fn dot(input: &str) -> Result<Read, String> {
    let mut p = Dot { toks: lex(input)?, ..Default::default() };
    p.graph()?;
    let parts = (0..p.names.len())
        .map(|i| {
            let mut uses = p.uses[i].clone();
            uses.sort_unstable();
            Part { name: p.names[i].clone(), text: p.labels[i].clone().unwrap_or_else(|| p.names[i].clone()), note: None, uses, external: false }
        })
        .collect();
    Ok(Read {
        parts,
        ignored: vec![
            ("attributes", p.attributes),
            ("default statements", p.defaults),
            ("ports", p.ports),
            ("subgraphs", p.subgraphs),
            ("HTML labels", p.html_labels),
        ],
        left_out: Vec::new(),
        narrow: "filter the DOT to the part you want to see before piping it in",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const META: &str = include_str!("../tests/fixtures/cargo-metadata.json");
    const META_NO_DEPS: &str = include_str!("../tests/fixtures/cargo-metadata-no-deps.json");
    const EVERY: &str = include_str!("../tests/fixtures/every-construct.dot");

    /// (id, text, note, uses) of each node block, depth first, children indented by "  ".
    fn golden(bs: &[Block]) -> Vec<String> {
        fn go(bs: &[Block], pad: &str, out: &mut Vec<String>) {
            for b in bs {
                let mut l = format!("{pad}{} {:?}", b.id, b.s("text"));
                if let Some(n) = b.opt("note") {
                    l += &format!(" ({n})");
                }
                if b.flag("folded") {
                    l += " folded";
                }
                let u = b.strs("uses");
                if !u.is_empty() {
                    l += &format!(" -> {}", u.join(" "));
                }
                out.push(l);
                go(&b.children, &format!("{pad}  "), out);
            }
        }
        let mut out = Vec::new();
        go(bs, "", &mut out);
        out
    }

    fn nodes(gid: &str, r: &Read) -> Vec<String> {
        golden(&blocks(gid, r, &HashSet::new()).unwrap())
    }

    /// This repo's own metadata (ran `cargo metadata --format-version 1` on 2026-12-19, fields
    /// cut to the ones read): its two crates, margin using vellum, and nothing else by default.
    #[test]
    fn cargo_shows_the_workspace_by_default() {
        let r = cargo(META, External::None, false).unwrap();
        assert_eq!(nodes("deps", &r), ["deps-margin \"margin\" (0.1.0) -> deps-vellum", "deps-vellum \"vellum\" (0.1.0)"]);
        assert_eq!(r.summary("plan", "deps"), "plan/deps: 2 nodes, 1 edge; 51 external crates not shown (--external direct or all shows them)");
    }

    #[test]
    fn cargo_direct_puts_the_named_crates_in_one_folded_node() {
        let r = cargo(META, External::Direct, false).unwrap();
        assert_eq!(
            nodes("deps", &r),
            [
                "deps-margin \"margin\" (0.1.0) -> deps-vellum deps-libc deps-serde deps-serde_json deps-syntect deps-two-face",
                "deps-vellum \"vellum\" (0.1.0) -> deps-libc deps-miniz_oxide deps-png deps-unicode-normalization deps-unicode-segmentation deps-unicode-width",
                "deps-external \"external\" (outside the workspace) folded",
                "  deps-libc \"libc\" (0.2.191)",
                "  deps-miniz_oxide \"miniz_oxide\" (0.8.9)",
                "  deps-png \"png\" (0.17.16) -> deps-miniz_oxide",
                "  deps-serde \"serde\" (1.0.229)",
                "  deps-serde_json \"serde_json\" (1.0.154) -> deps-serde",
                "  deps-syntect \"syntect\" (5.3.0) -> deps-serde",
                "  deps-two-face \"two-face\" (0.5.2+bat-0.26.1) -> deps-serde deps-syntect",
                "  deps-unicode-normalization \"unicode-normalization\" (0.1.26)",
                "  deps-unicode-segmentation \"unicode-segmentation\" (1.13.3)",
                "  deps-unicode-width \"unicode-width\" (0.2.3)",
            ]
        );
        assert!(r.summary("p", "deps").ends_with("; 41 external crates not shown (--external all shows them)"), "{}", r.summary("p", "deps"));
    }

    #[test]
    fn cargo_all_shows_every_crate_and_nothing_is_left_out() {
        let r = cargo(META, External::All, false).unwrap();
        assert_eq!(r.parts.len(), 53);
        assert!(r.left_out.is_empty(), "{:?}", r.left_out);
        // externals by name, after the members
        let names: Vec<&str> = r.parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(&names[..3], ["margin", "vellum", names[2]]);
        let ext = &names[2..];
        assert!(ext.windows(2).all(|w| w[0] <= w[1]), "{ext:?}");
    }

    /// The same repo with `--no-deps`: no resolve graph, so the members' dependencies are read
    /// by name (a member's name is the member), and a crate outside is known by its requirement.
    #[test]
    fn cargo_without_resolve_reads_the_dependencies_by_name() {
        let r = cargo(META_NO_DEPS, External::None, false).unwrap();
        assert_eq!(nodes("deps", &r), ["deps-margin \"margin\" (0.1.0) -> deps-vellum", "deps-vellum \"vellum\" (0.1.0)"]);
        let r = cargo(META_NO_DEPS, External::Direct, false).unwrap();
        let g = nodes("d", &r);
        assert!(g.contains(&"  d-serde_json \"serde_json\" (^1)".to_string()), "a crate outside is known by its requirement: {g:?}");
        assert_eq!(r.parts.iter().filter(|p| p.external).count(), 10, "{g:?}");
        let r = cargo(META_NO_DEPS, External::All, false).unwrap();
        assert!(r.left_out.iter().any(|l| l.contains("--external all needs the resolve graph")), "{:?}", r.left_out);
    }

    /// Kinds of dependency, on a small hand-made metadata (this repo has no dev or build
    /// dependency): normal (null) and build count, dev only with --dev, and a dependency that is
    /// both counts without it.
    #[test]
    fn cargo_counts_normal_and_build_and_dev_only_with_dev() {
        let meta = json!({
            "packages": [
                {"id": "a 1", "name": "a", "version": "1.0.0", "dependencies": [{"name": "b", "kind": null}, {"name": "c", "kind": "build"}, {"name": "d", "kind": "dev"}, {"name": "x", "kind": "dev"}]},
                {"id": "b 1", "name": "b", "version": "1.0.0", "dependencies": []},
                {"id": "c 1", "name": "c", "version": "1.0.0", "dependencies": []},
                {"id": "d 1", "name": "d", "version": "1.0.0", "dependencies": [{"name": "a", "kind": "dev"}]},
                {"id": "x 1", "name": "x", "version": "0.3.0", "dependencies": []}],
            "workspace_members": ["d 1", "c 1", "b 1", "a 1"],
            "resolve": {"nodes": [
                {"id": "a 1", "deps": [
                    {"pkg": "b 1", "dep_kinds": [{"kind": null}]},
                    {"pkg": "c 1", "dep_kinds": [{"kind": "build"}]},
                    {"pkg": "d 1", "dep_kinds": [{"kind": "dev"}, {"kind": null}]},
                    {"pkg": "x 1", "dep_kinds": [{"kind": "dev"}]}]},
                {"id": "d 1", "deps": [{"pkg": "a 1", "dep_kinds": [{"kind": "dev"}]}]},
                {"id": "b 1", "deps": []}, {"id": "c 1", "deps": []}, {"id": "x 1", "deps": []}]}
        })
        .to_string();
        let r = cargo(&meta, External::Direct, false).unwrap();
        assert_eq!(nodes("g", &r), ["g-a \"a\" (1.0.0) -> g-b g-c g-d", "g-b \"b\" (1.0.0)", "g-c \"c\" (1.0.0)", "g-d \"d\" (1.0.0)"]);
        assert_eq!(r.left_out, ["2 dev-only dependencies not shown (--dev shows them)"]);
        let r = cargo(&meta, External::Direct, true).unwrap();
        assert_eq!(
            nodes("g", &r),
            [
                "g-a \"a\" (1.0.0) -> g-b g-c g-d g-x",
                "g-b \"b\" (1.0.0)",
                "g-c \"c\" (1.0.0)",
                "g-d \"d\" (1.0.0) -> g-a",
                "g-external \"external\" (outside the workspace) folded",
                "  g-x \"x\" (0.3.0)"
            ]
        );
        assert!(r.left_out.is_empty());
        // the same without resolve, from the packages' own lists
        let mut v: Value = serde_json::from_str(&meta).unwrap();
        v["resolve"] = Value::Null;
        let r = cargo(&v.to_string(), External::Direct, false).unwrap();
        assert_eq!(nodes("g", &r), ["g-a \"a\" (1.0.0) -> g-b g-c", "g-b \"b\" (1.0.0)", "g-c \"c\" (1.0.0)", "g-d \"d\" (1.0.0)"]);
        assert_eq!(r.left_out, ["3 dev-only dependencies not shown (--dev shows them)"]);
    }

    #[test]
    fn cargo_refuses_what_is_not_cargo_metadata() {
        for (input, says) in [
            ("", "not JSON"),
            ("digraph { a -> b }", "not JSON"),
            ("{}", "no \"packages\" list"),
            ("{\"packages\": []}", "no \"workspace_members\" list"),
            ("[1, 2]", "no \"packages\" list"),
            ("{\"packages\": [], \"workspace_members\": [\"a 1\"]}", "not among the packages"),
        ] {
            let e = cargo(input, External::None, false).unwrap_err();
            assert!(e.contains(says), "{input}: {e}");
        }
    }

    /// Every construct the fixture holds, against the node list it must make.
    #[test]
    fn dot_reads_every_construct() {
        let r = dot(EVERY).unwrap();
        assert_eq!(
            nodes("plan", &r),
            [
                "plan-cli \"the CLI\" -> plan-1-5 plan-render",
                "plan-store-v2-x \"the store\"",
                "plan-1-5 \"-1.5\"",
                "plan-b-html-b \"<b>html</b>\"",
                "plan-render \"render\" -> plan-scene plan-right1 plan-right2",
                "plan-scene \"scene\" -> plan-store-v2-x",
                "plan-a \"a\"",
                "plan-b \"b\"",
                "plan-c \"c\" -> plan-c",
                "plan-io_read \"io_read\" -> plan-io_write",
                "plan-io_write \"io_write\"",
                "plan-deep \"deep\"",
                "plan-extra \"extra\"",
                "plan-left1 \"left1\" -> plan-scene",
                "plan-left2 \"left2\" -> plan-scene",
                "plan-right1 \"right1\"",
                "plan-right2 \"right2\"",
                "plan-a-b \"a b\"",
                "plan-n \"\"",
                "plan-n-code \"Ünïcode\"",
            ]
        );
        assert_eq!(
            r.summary("p", "plan"),
            "p/plan: 20 nodes, 10 edges (ignored: 11 attributes, 3 default statements, 2 ports, 3 subgraphs, 1 HTML label)"
        );
    }

    #[test]
    fn dot_takes_what_a_plain_producer_writes() {
        let r = dot("digraph G {\n  a -> b;\n  b -> c;\n  a -> c;\n}\n").unwrap();
        assert_eq!(nodes("g", &r), ["g-a \"a\" -> g-b g-c", "g-b \"b\" -> g-c", "g-c \"c\""]);
        assert_eq!(r.summary("p", "g"), "p/g: 3 nodes, 3 edges");
        // undirected, no name, no semicolons, a keyword in capitals
        let r = dot("GRAPH { x -- y y -- x }").unwrap();
        assert_eq!(nodes("g", &r), ["g-x \"x\" -> g-y", "g-y \"y\" -> g-x"]);
        // an empty graph is no nodes, not an error
        assert!(dot("digraph {}").unwrap().parts.is_empty());
    }

    #[test]
    fn dot_refuses_what_is_not_dot_with_the_line() {
        for (input, says) in [
            ("", "line 1: expected `graph` or `digraph`"),
            ("{\"packages\": []}", "line 1: expected `graph` or `digraph`"),
            ("digraph {\n a -> \n}", "line 3: expected a node id, found }"),
            ("digraph {\n a -> b\n", "expected } to close the { of line 1"),
            ("digraph { a [label=] }", "a value after label ="),
            ("digraph { a } trailing", "the end of the input"),
            ("digraph {\n\n \"open }", "line 3: a quoted id is never closed"),
            ("digraph { /* never closed }", "line 1: a comment /* is never closed"),
            ("digraph { <b <i> }", "an HTML id <… is never closed"),
            ("digraph { a @ b }", "unexpected '@'"),
            ("digraph { node }", "[ after node"),
            ("digraph { a:: }", "a port after :"),
            ("digraph { . }", "expected a number"),
            ("digraph { x # y }", "unexpected '#'"),
        ] {
            let e = dot(input).unwrap_err();
            assert!(e.contains(says), "{input:?}: {e}");
        }
    }

    /// A deep `{{{{…` is refused at `MAX_DEPTH`, not taken to the end of the stack.
    #[test]
    fn dot_refuses_blocks_nested_too_deep() {
        let ok = format!("digraph {{ {}a{} }}", "{".repeat(MAX_DEPTH), "}".repeat(MAX_DEPTH));
        assert_eq!(dot(&ok).unwrap().parts.len(), 1);
        let deep = format!("digraph {{ {}a{} }}", "{".repeat(MAX_DEPTH + 1), "}".repeat(MAX_DEPTH + 1));
        assert!(dot(&deep).unwrap_err().contains("nested more than 64 deep"));
        let huge = format!("digraph {{ {} }}", "{".repeat(200_000));
        assert!(dot(&huge).unwrap_err().contains("nested more than 64 deep"));
    }

    #[test]
    fn slugs_keep_the_safe_characters_and_runs_become_one_dash() {
        for (name, want) in [
            ("serde_json", "serde_json"),
            ("unicode-width", "unicode-width"),
            ("a b  c", "a-b-c"),
            ("  spaced  ", "spaced"),
            ("--x--", "x"),
            ("Ünïcode", "n-code"),
            ("crate::mod::f", "crate-mod-f"),
            ("", "n"),
            ("...", "n"),
            ("界", "n"),
        ] {
            assert_eq!(slug(name), want, "{name:?}");
        }
    }

    fn named(names: &[&str]) -> Read {
        Read {
            parts: names.iter().map(|n| Part { name: n.to_string(), text: n.to_string(), note: None, uses: vec![], external: false }).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_clash_takes_the_next_number_in_input_order_and_ids_fit_64() {
        let ids = |r: &Read, taken: &[&str]| -> Vec<String> {
            blocks("g", r, &taken.iter().map(|s| s.to_string()).collect()).unwrap().into_iter().map(|b| b.id).collect()
        };
        assert_eq!(ids(&named(&["a b", "a-b", "a.b", "a_b"]), &[]), ["g-a-b", "g-a-b-2", "g-a-b-3", "g-a_b"]);
        // an id the board already has elsewhere is not given out
        assert_eq!(ids(&named(&["x", "x"]), &["g-x"]), ["g-x-2", "g-x-3"]);
        // `<graph>-external` is the group's, first: a crate named external takes -2
        let mut r = named(&["external", "dep"]);
        r.parts[1].external = true;
        assert_eq!(
            golden(&blocks("g", &r, &HashSet::new()).unwrap()),
            ["g-external-2 \"external\"", "g-external \"external\" (outside the workspace) folded", "  g-dep \"dep\""]
        );
        // a long name is cut to fit 64 bytes, its clash too
        let long = "x".repeat(100);
        let got = ids(&named(&[&long, &long, &long]), &[]);
        assert_eq!(got.iter().map(|i| i.len()).collect::<Vec<_>>(), [64, 64, 64]);
        assert!(got[0].starts_with("g-xxx") && got[1].ends_with("x-2") && got[2].ends_with("x-3"), "{got:?}");
        assert!(got.iter().all(|i| crate::util::valid_id(i)));
        // a cut never leaves a dash at the end
        let dashy = format!("{}-{}", "y".repeat(61), "z".repeat(10));
        assert_eq!(ids(&named(&[&dashy]), &[]), [format!("g-{}", "y".repeat(61))]);
        // a graph id with no room for its nodes' names is refused
        let e = blocks(&"g".repeat(57), &named(&["a"]), &HashSet::new()).unwrap_err();
        assert!(e.contains("at most 56"), "{e}");
    }

    #[test]
    fn more_than_max_rows_nodes_is_refused_with_how_to_narrow() {
        let many: Vec<String> = (0..=crate::depmap::MAX_ROWS).map(|i| format!("n{i}")).collect();
        let src = format!("digraph {{ {} }}", many.join(" "));
        let r = dot(&src).unwrap();
        let e = blocks("g", &r, &HashSet::new()).unwrap_err();
        assert!(e.starts_with("501 nodes") && e.contains("filter the DOT"), "{e}");
        let r = cargo(META, External::Direct, false).unwrap();
        let mut big = r.clone();
        big.parts = (0..500).map(|i| Part { name: format!("c{i}"), text: format!("c{i}"), note: None, uses: vec![], external: true }).collect();
        let e = blocks("g", &big, &HashSet::new()).unwrap_err();
        assert!(e.starts_with("501 nodes") && e.contains("--external direct"), "{e}");
        big.parts.pop();
        assert_eq!(blocks("g", &big, &HashSet::new()).unwrap().len(), 1, "500 nodes (499 inside external) are taken");
    }

    /// The same input makes the same blocks, every time.
    #[test]
    fn the_same_input_makes_the_same_blocks() {
        for _ in 0..3 {
            assert_eq!(
                blocks("d", &cargo(META, External::All, true).unwrap(), &HashSet::new()),
                blocks("d", &cargo(META, External::All, true).unwrap(), &HashSet::new())
            );
            assert_eq!(blocks("d", &dot(EVERY).unwrap(), &HashSet::new()), blocks("d", &dot(EVERY).unwrap(), &HashSet::new()));
        }
    }

    /// Through the store: a new graph, a second import that changes nothing (same revision),
    /// a DOT import over it that keeps the graph's own fields and its place, and the refusals.
    #[test]
    fn write_creates_replaces_and_keeps_the_graphs_fields() {
        let st = crate::store::tests::temp_store();
        let d: crate::doc::Doc = serde_json::from_value(json!({"id": "b", "title": "B", "blocks": [
            {"type": "text", "id": "first", "text": "x"},
            {"type": "section", "id": "s", "title": "S", "children": [{"type": "text", "id": "deps-other", "text": "y"}]},
            {"type": "text", "id": "last", "text": "z"}]}))
        .unwrap();
        st.create(d).unwrap();
        let r = cargo(META, External::None, false).unwrap();
        let (rev, moved) = write(&st, "b", "deps", Some("s"), &r).unwrap();
        assert!(moved);
        let (again, moved) = write(&st, "b", "deps", Some("s"), &r).unwrap();
        assert_eq!((again, moved), (rev, false), "a second import of the same input is no write");
        st.patch("b", &[Op::Set { id: "deps".into(), field: "empty".into(), value: json!("no crates") }], None).unwrap();
        st.patch("b", &[Op::Set { id: "deps".into(), field: "actions".into(), value: json!([{"key": "e", "name": "edit"}]) }], None).unwrap();
        let (_, moved) = write(&st, "b", "deps", None, &dot("digraph { other -> margin }").unwrap()).unwrap();
        assert!(moved);
        let doc = st.load("b").unwrap();
        let g = doc.find("deps").unwrap();
        assert_eq!((g.s("empty"), g.f["actions"][0]["name"].as_str()), ("no crates", Some("edit")));
        assert_eq!(doc.parent_of("deps").map(|p| p.id.as_str()), Some("s"), "it stays where it was");
        // `deps-other` is the section's text: the node takes -2
        assert_eq!(golden(&g.children), ["deps-other-2 \"other\" -> deps-margin", "deps-margin \"margin\""]);
        // refusals: another kind, a missing board, a missing parent; nothing written
        let before = st.load("b").unwrap();
        assert!(write(&st, "b", "first", None, &r).unwrap_err().contains("first is a text on b, not a graph"));
        assert!(write(&st, "nope", "deps", None, &r).unwrap_err().starts_with("no board \"nope\""));
        assert!(write(&st, "b", "g2", Some("missing"), &r).is_err());
        assert!(write(&st, "b", "bad id", None, &r).unwrap_err().contains("bad graph id"));
        assert_eq!(st.load("b").unwrap(), before);
        let _ = std::fs::remove_dir_all(&st.home);
    }

    /// xorshift64*: a fixed seed, so a failure reproduces.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }
        fn below(&mut self, n: u64) -> u64 {
            (self.next() >> 11) % n.max(1)
        }
    }

    /// The DOT reader on random bytes, on soups of its own tokens and on valid inputs with a few
    /// bytes changed: it returns (a graph or an error) every time and never panics, and what it
    /// returns makes node blocks the schema takes.
    #[test]
    fn fuzz_dot_never_panics_and_always_ends() {
        let mut rng = Rng(0x00d0_7f00_d5ee_d001);
        let soup = [
            "digraph",
            "graph",
            "strict",
            "subgraph",
            "node",
            "edge",
            "{",
            "}",
            "[",
            "]",
            "=",
            ";",
            ",",
            ":",
            "->",
            "--",
            "a",
            "b",
            "\"q\\\"x\"",
            "<h<i>>",
            "-1.5",
            ".5",
            "label",
            "\n",
            " ",
            "//c\n",
            "/*c*/",
            "#x\n",
            "\"",
            "<",
            "/*",
            "Ü",
            "\\",
        ];
        let valid = [EVERY, "digraph { a -> b -> c; b -> a }", "graph { x -- {y z} }"];
        for case in 0..3000u64 {
            let src: String = match case % 3 {
                0 => {
                    let n = rng.below(80) as usize;
                    let bytes: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
                    String::from_utf8_lossy(&bytes).into_owned()
                }
                1 => {
                    let n = rng.below(60) as usize;
                    let mut s = String::from(if rng.below(2) == 0 { "digraph {" } else { "" });
                    for _ in 0..n {
                        s += soup[rng.below(soup.len() as u64) as usize];
                        s.push(' ');
                    }
                    s
                }
                _ => {
                    let mut b = valid[rng.below(valid.len() as u64) as usize].as_bytes().to_vec();
                    for _ in 0..=rng.below(4) {
                        if b.is_empty() {
                            break;
                        }
                        let at = rng.below(b.len() as u64) as usize;
                        match rng.below(3) {
                            0 => b[at] = rng.next() as u8,
                            1 => {
                                b.remove(at);
                            }
                            _ => b.insert(at, b"{}[]=;:-<>\"\\#/*"[rng.below(15) as usize]),
                        }
                    }
                    String::from_utf8_lossy(&b).into_owned()
                }
            };
            let got = std::panic::catch_unwind(|| dot(&src));
            let Ok(got) = got else { panic!("case {case}: dot panicked on {src:?}") };
            if let Ok(r) = got {
                if let Ok(bs) = blocks("g", &r, &HashSet::new()) {
                    let g = Block { kind: "graph".into(), id: "g".into(), children: bs, f: Map::new() };
                    crate::doc::check_block(&g).unwrap_or_else(|e| panic!("case {case}: {e} on {src:?}"));
                }
            }
        }
    }
}
