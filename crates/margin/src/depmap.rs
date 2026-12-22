//! The rows of a `graph` block: a containment tree of `node` blocks (what holds what), each row
//! with how many nodes it uses and is used by, and, while a node has the focus, which rows hold
//! what it uses and what uses it. No edge is routed: a code map at 44 columns reads as a tree
//! with counts, and a cycle is a mark and a sentence.
//!
//! A row stands for a set: a leaf, or a parent whose children show, for itself; a folded parent
//! for itself and everything inside it. Counts and marks are computed on sets, so a tree that
//! starts folded still says what leans on what. Pure and clock-free: the scene calls `layout`
//! once per graph per frame and hands each node its row; components.rs draws it.

use crate::doc::Block;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use vellum::text::width;

/// The most rows a graph lays out; the rest are counted on one last row. Their edges still count.
pub const MAX_ROWS: usize = 500;
/// A level deeper than this indents as this.
pub const MAX_LEVEL: usize = 8;

/// What sits in a row's connector column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Conn {
    /// a parent whose children show
    Open,
    /// a parent whose children are folded away
    Folded,
    /// a leaf with a later sibling: `├`
    Mid,
    /// its parent's last child: `└`
    Last,
    /// a leaf at level 0: `·`
    Dot,
}

/// How a row is related to the focused node's set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rel {
    /// the focus uses something in this row's set: `→`
    Uses,
    /// something in this row's set uses the focus: `←`
    UsedBy,
    /// both: `↔`
    Both,
}

/// What the focused row names: the nodes outside its set that it uses and that use it, in
/// document order, and the nodes it shares a cycle with.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Focus {
    pub uses: Vec<String>,
    pub used_by: Vec<String>,
    /// nodes outside the set in a cycle with a member; when the whole cycle is inside the set,
    /// its members
    pub cycle: Vec<String>,
    /// the cycle is the node using itself
    pub self_use: bool,
    /// `cycle` names the members of a cycle wholly inside the set, not nodes outside it
    pub cycle_inside: bool,
}

/// One drawn node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub id: String,
    /// its `text`, or its id
    pub name: String,
    /// 0 for the graph's own children
    pub level: usize,
    /// for each ancestor at level 1 up to the row's (at most `MAX_LEVEL`): a `│` when that
    /// ancestor has a later sibling
    pub guides: Vec<bool>,
    pub conn: Conn,
    /// nodes inside a folded parent; 0 otherwise
    pub inside: usize,
    /// distinct nodes outside the set that members use
    pub uses: usize,
    /// distinct nodes outside the set that use a member
    pub used_by: usize,
    /// the set holds a node in a cycle
    pub cycle: bool,
    pub mark: Option<Rel>,
    /// it has a later sibling
    pub later: bool,
    /// its children show
    pub open: bool,
    /// the names `uses` and `used_by` count
    pub uses_names: Vec<String>,
    pub used_by_names: Vec<String>,
    /// the focused row's lists
    pub focus: Option<Focus>,
}

/// A graph's rows and what lines them up.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub rows: Vec<Row>,
    /// the end of the longest drawn name (a folded parent's count included), in cells from the
    /// row's indent
    pub name_end: usize,
    /// digits of the largest count of any drawn row (at least 1)
    pub digits: usize,
    /// some node of the graph is in a cycle: the rows keep a slot for the mark
    pub cycles: bool,
    /// some node uses another
    pub any_uses: bool,
    /// rows past `MAX_ROWS`, not laid out
    pub more: usize,
    /// the widest note, and the widest lists of what a node uses and what uses it, in cells
    pub note_w: usize,
    pub uses_w: usize,
    pub used_w: usize,
}

/// What every row of one graph lines up by: the graph-wide part of a `Layout`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Cols {
    pub name_end: usize,
    pub digits: usize,
    pub cycles: bool,
    pub any_uses: bool,
    /// rows laid out
    pub rows: usize,
    pub more: usize,
    /// the widest note, and the widest lists of what a node uses and what uses it, in cells
    pub note_w: usize,
    pub uses_w: usize,
    pub used_w: usize,
}

/// One node's row as the scene hands it to the drawing (the block's `_map` field).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Map {
    pub row: Row,
    pub cols: Cols,
    /// the last row laid out: it ends with the count of the rows that were not
    pub last: bool,
}

impl Layout {
    pub fn cols(&self) -> Cols {
        Cols {
            name_end: self.name_end,
            digits: self.digits,
            cycles: self.cycles,
            any_uses: self.any_uses,
            rows: self.rows.len(),
            more: self.more,
            note_w: self.note_w,
            uses_w: self.uses_w,
            used_w: self.used_w,
        }
    }

    /// Each drawn node's `_map` by its id, and the graph's own (`{"cols": …}`) under `graph_id`.
    pub fn maps(&self, graph_id: &str) -> HashMap<String, serde_json::Value> {
        let cols = self.cols();
        let mut out: HashMap<String, serde_json::Value> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let m = Map { row: r.clone(), cols, last: i + 1 == self.rows.len() };
                (r.id.clone(), serde_json::to_value(m).unwrap_or_default())
            })
            .collect();
        out.insert(graph_id.to_string(), serde_json::json!({ "cols": cols }));
        out
    }
}

struct N<'a> {
    b: &'a Block,
    parent: Option<usize>,
    level: usize,
    later: bool,
    kids: Vec<usize>,
}

fn collect<'a>(bs: &'a [Block], parent: Option<usize>, level: usize, out: &mut Vec<N<'a>>) {
    let nodes: Vec<&Block> = bs.iter().filter(|b| b.kind == "node").collect();
    for (k, b) in nodes.iter().enumerate() {
        let i = out.len();
        out.push(N { b, parent, level, later: k + 1 < nodes.len(), kids: Vec::new() });
        if let Some(p) = parent {
            out[p].kids.push(i);
        }
        collect(&b.children, Some(i), level + 1, out);
    }
}

/// Strongly connected components (Tarjan's, iterative so a long chain cannot overflow the
/// stack): each node's component number.
fn components(out: &[Vec<usize>]) -> Vec<usize> {
    let n = out.len();
    let (mut index, mut low, mut comp) = (vec![usize::MAX; n], vec![0; n], vec![usize::MAX; n]);
    let mut on = vec![false; n];
    let (mut stack, mut next, mut ncomp) = (Vec::new(), 0, 0);
    for s in 0..n {
        if index[s] != usize::MAX {
            continue;
        }
        // (node, how many of its edges were followed)
        let mut call = vec![(s, 0usize)];
        while let Some(&mut (v, ref mut ei)) = call.last_mut() {
            if *ei == 0 && index[v] == usize::MAX {
                index[v] = next;
                low[v] = next;
                next += 1;
                stack.push(v);
                on[v] = true;
            }
            if let Some(&w) = out[v].get(*ei) {
                *ei += 1;
                if index[w] == usize::MAX {
                    call.push((w, 0));
                } else if on[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            call.pop();
            if let Some(&(u, _)) = call.last() {
                low[u] = low[u].min(low[v]);
            }
            if low[v] == index[v] {
                while let Some(w) = stack.pop() {
                    on[w] = false;
                    comp[w] = ncomp;
                    if w == v {
                        break;
                    }
                }
                ncomp += 1;
            }
        }
    }
    comp
}

fn digits(n: usize) -> usize {
    n.to_string().len()
}

/// Lay out `graph`'s nodes: `folded` says whether a node with children starts folded (the
/// pane's fold, else its `folded` field), `focus` is the focused block's id, if any.
pub fn layout(graph: &Block, folded: &dyn Fn(&Block) -> bool, focus: Option<&str>) -> Layout {
    let mut ns = Vec::new();
    collect(&graph.children, None, 0, &mut ns);
    let mut at: HashMap<&str, usize> = HashMap::new();
    for (i, n) in ns.iter().enumerate() {
        at.entry(n.b.id.as_str()).or_insert(i);
    }
    // edges, each once; an id that names no node of this graph is ignored
    let out: Vec<Vec<usize>> = ns
        .iter()
        .map(|n| {
            let mut v: Vec<usize> = n.b.strs("uses").iter().filter_map(|u| at.get(u.as_str()).copied()).collect();
            v.sort_unstable();
            v.dedup();
            v
        })
        .collect();
    let mut inc: Vec<Vec<usize>> = vec![Vec::new(); ns.len()];
    for (u, vs) in out.iter().enumerate() {
        for &v in vs {
            inc[v].push(u);
        }
    }
    let comp = components(&out);
    let mut size: HashMap<usize, usize> = HashMap::new();
    comp.iter().for_each(|c| *size.entry(*c).or_default() += 1);
    let cyc: Vec<bool> = (0..ns.len()).map(|i| size[&comp[i]] > 1 || out[i].contains(&i)).collect();
    // the row each node is counted in: itself when shown, else its nearest shown ancestor
    // (a folded one: preorder puts parents first)
    let is_folded: Vec<bool> = ns.iter().map(|n| !n.kids.is_empty() && folded(n.b)).collect();
    let mut rep = vec![0usize; ns.len()];
    let mut shown = vec![false; ns.len()];
    for i in 0..ns.len() {
        match ns[i].parent {
            Some(p) if !shown[p] || is_folded[p] => rep[i] = rep[p],
            _ => {
                shown[i] = true;
                rep[i] = i;
            }
        }
    }
    let mut members: HashMap<usize, Vec<usize>> = HashMap::new();
    (0..ns.len()).for_each(|i| members.entry(rep[i]).or_default().push(i));
    // the distinct nodes outside row r's set reached through `edges` from its members
    let reach = |r: usize, edges: &[Vec<usize>]| -> Vec<usize> {
        let mut s: Vec<usize> = members[&r].iter().flat_map(|&m| edges[m].iter().copied()).filter(|&v| rep[v] != r).collect();
        s.sort_unstable();
        s.dedup();
        s
    };
    let fr = focus.and_then(|f| at.get(f).copied()).filter(|&i| shown[i]);
    let (fu, fb): (HashSet<usize>, HashSet<usize>) = match fr {
        Some(r) => (reach(r, &out).into_iter().map(|v| rep[v]).collect(), reach(r, &inc).into_iter().map(|v| rep[v]).collect()),
        None => Default::default(),
    };
    let name = |i: usize| ns[i].b.opt("text").unwrap_or(&ns[i].b.id).to_string();
    let mut lay = Layout { cycles: cyc.iter().any(|c| *c), any_uses: out.iter().any(|v| !v.is_empty()), ..Default::default() };
    let (mut top, mut drawn) = (0usize, 0usize);
    for i in (0..ns.len()).filter(|&i| shown[i]) {
        drawn += 1;
        if drawn > MAX_ROWS {
            continue;
        }
        let n = &ns[i];
        let lv = n.level.min(MAX_LEVEL);
        // the ancestors at levels 1..lv, nearest last
        let mut chain = Vec::new();
        let mut a = n.parent;
        while let Some(p) = a {
            if ns[p].level >= 1 && ns[p].level < lv {
                chain.push(ns[p].later);
            }
            a = ns[p].parent;
        }
        chain.reverse();
        let conn = match (n.kids.is_empty(), is_folded[i], n.level, n.later) {
            (false, true, ..) => Conn::Folded,
            (false, false, ..) => Conn::Open,
            (true, _, 0, _) => Conn::Dot,
            (true, _, _, true) => Conn::Mid,
            (true, _, _, false) => Conn::Last,
        };
        let inside = if is_folded[i] { members[&i].len() - 1 } else { 0 };
        let names = |v: Vec<usize>| v.into_iter().map(name).collect::<Vec<_>>();
        let (uses_names, used_by_names) = (names(reach(i, &out)), names(reach(i, &inc)));
        let (uses, used_by) = (uses_names.len(), used_by_names.len());
        let mark = match (fr == Some(i), fu.contains(&i), fb.contains(&i)) {
            (true, ..) | (false, false, false) => None,
            (_, true, true) => Some(Rel::Both),
            (_, true, false) => Some(Rel::Uses),
            (_, false, true) => Some(Rel::UsedBy),
        };
        let focus = (fr == Some(i)).then(|| {
            let set = &members[&i];
            let cyc_comps: HashSet<usize> = set.iter().filter(|&&m| cyc[m]).map(|&m| comp[m]).collect();
            let all: Vec<usize> = (0..ns.len()).filter(|&v| cyc[v] && cyc_comps.contains(&comp[v])).collect();
            let outside: Vec<usize> = all.iter().copied().filter(|&v| rep[v] != i).collect();
            let self_use = outside.is_empty() && set.len() == 1 && out[i].contains(&i);
            Focus {
                uses: uses_names.clone(),
                used_by: used_by_names.clone(),
                cycle_inside: outside.is_empty() && !self_use && !all.is_empty(),
                cycle: names(if outside.is_empty() && !self_use { all } else { outside }),
                self_use,
            }
        });
        top = top.max(uses).max(used_by);
        let nm = name(i);
        let end = 4 + 2 * lv + width(&nm) + if inside > 0 { 1 + digits(inside) } else { 0 };
        lay.name_end = lay.name_end.max(end);
        lay.note_w = lay.note_w.max(width(n.b.s("note")));
        lay.uses_w = lay.uses_w.max(width(&uses_names.join(", ")));
        lay.used_w = lay.used_w.max(width(&used_by_names.join(", ")));
        lay.rows.push(Row {
            id: n.b.id.clone(),
            name: nm,
            level: n.level,
            guides: chain,
            conn,
            inside,
            uses,
            used_by,
            uses_names,
            used_by_names,
            cycle: members[&i].iter().any(|&m| cyc[m]),
            mark,
            later: n.later,
            open: !n.kids.is_empty() && !is_folded[i],
            focus,
        });
    }
    lay.more = drawn.saturating_sub(MAX_ROWS);
    lay.digits = digits(top);
    lay
}

/// The fixture the plan's drawings show: vellum's modules folded inside `vellum`, margin's open.
#[cfg(test)]
pub fn fixture() -> Block {
    let leaf = |id: &str, note: &str, uses: &[&str]| serde_json::json!({"type": "node", "id": id, "text": id, "note": note, "uses": uses});
    serde_json::from_value(serde_json::json!({"type": "graph", "id": "mods", "children": [
        {"type": "node", "id": "vellum", "text": "vellum", "folded": true, "children": [
            leaf("color", "RGB, blends, the palette's math", &[]),
            leaf("text", "widths, graphemes, truncation", &[]),
            leaf("layout", "Rect and splits", &[]),
            leaf("style", "fg, bg, attributes", &["color"]),
            leaf("grid", "cells, diff, the oracle", &["color", "layout", "style", "text"]),
            leaf("widgets", "rule, table cells, pieces", &["color", "grid", "layout", "style", "text"]),
            leaf("pen", "grid + clip + ground as one argument", &["grid", "widgets"]),
            leaf("anim", "easing, spinners, flashes", &["color"]),
            leaf("parts", "pill, ramp, status bar", &["anim", "pen"]),
            leaf("timeline", "lanes of spans on one time axis", &["anim", "pen"]),
            leaf("meter", "budgets with soft thresholds", &["pen", "timeline", "widgets"])]},
        {"type": "node", "id": "margin", "text": "margin", "children": [
            leaf("components", "draws blocks", &["scene", "pen", "widgets", "parts"]),
            leaf("scene", "lays out the pane", &["components", "grid", "pen"]),
            leaf("app", "the pane's loop", &["scene", "store"]),
            leaf("store", "files and locks", &[])]}]}))
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn by_field(b: &Block) -> bool {
        b.flag("folded")
    }
    fn open(_: &Block) -> bool {
        false
    }
    fn row<'a>(l: &'a Layout, id: &str) -> &'a Row {
        l.rows.iter().find(|r| r.id == id).unwrap_or_else(|| panic!("no row {id}: {:?}", l.rows.iter().map(|r| &r.id).collect::<Vec<_>>()))
    }
    fn counts(l: &Layout, id: &str) -> (usize, usize) {
        let r = row(l, id);
        (r.uses, r.used_by)
    }
    fn marks(l: &Layout) -> String {
        let m = |r: &Row| match r.mark {
            Some(Rel::Uses) => "→",
            Some(Rel::UsedBy) => "←",
            Some(Rel::Both) => "↔",
            None => "",
        };
        l.rows.iter().filter(|r| r.mark.is_some()).map(|r| format!("{}{}", m(r), r.id)).collect::<Vec<_>>().join(" ")
    }

    /// The numbers the plan's drawings show: each count is distinct nodes outside the row's set.
    #[test]
    fn counts_are_distinct_nodes_outside_the_rows_set() {
        let g = fixture();
        let l = layout(&g, &open, None);
        // pen is used by components, scene, parts, timeline and meter
        assert_eq!(counts(&l, "pen"), (2, 5));
        assert_eq!(counts(&l, "widgets"), (5, 3));
        assert_eq!(counts(&l, "grid"), (4, 3));
        assert_eq!(counts(&l, "color"), (0, 4));
        assert_eq!(counts(&l, "components"), (4, 1));
        assert_eq!(counts(&l, "scene"), (3, 2));
        assert_eq!(counts(&l, "app"), (2, 0));
        assert_eq!(counts(&l, "store"), (0, 1));
        // an open parent stands for itself: vellum uses nothing and nothing names it
        assert_eq!(counts(&l, "vellum"), (0, 0));
        assert_eq!((l.digits, l.rows.len()), (1, 17));
        // folded, vellum stands for its eleven: used by components and scene, uses nothing outside
        let l = layout(&g, &by_field, None);
        assert_eq!(l.rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["vellum", "margin", "components", "scene", "app", "store"]);
        assert_eq!(counts(&l, "vellum"), (0, 2));
        assert_eq!(row(&l, "vellum").inside, 11);
        assert_eq!(row(&l, "vellum").conn, Conn::Folded);
        assert_eq!(counts(&l, "components"), (4, 1), "pen, widgets and parts are three nodes, though one row");
        assert_eq!(counts(&l, "scene"), (3, 2));
        // the longest drawn name: `components` at level 1 ends 4 + 2 + 10 cells from the indent
        assert_eq!(l.name_end, 16);
    }

    /// A related node hidden in a fold marks the row that stands for it, and unfolding hands
    /// the mark to the nodes themselves.
    #[test]
    fn a_folded_parent_takes_its_hidden_nodes_marks() {
        let g = fixture();
        let l = layout(&g, &by_field, Some("scene"));
        assert_eq!(marks(&l), "→vellum ↔components ←app");
        let f = row(&l, "scene").focus.clone().unwrap();
        assert_eq!(f.uses, ["grid", "pen", "components"], "named one by one, in document order, folded or not");
        assert_eq!(f.used_by, ["components", "app"]);
        let l = layout(&g, &open, Some("scene"));
        assert_eq!(marks(&l), "→grid →pen ↔components ←app");
        // the folded parent focused: its set's links
        let l = layout(&g, &by_field, Some("vellum"));
        assert_eq!(marks(&l), "←components ←scene");
        let f = row(&l, "vellum").focus.clone().unwrap();
        assert!(f.uses.is_empty() && f.used_by == ["components", "scene"], "{f:?}");
    }

    /// `grid` focused: `→` on what it uses, `←` on what uses it, nothing on the rest.
    #[test]
    fn marks_read_from_the_focus() {
        let g = fixture();
        let l = layout(&g, &open, Some("grid"));
        assert_eq!(marks(&l), "→color →text →layout →style ←widgets ←pen ←scene");
        let f = row(&l, "grid").focus.clone().unwrap();
        assert_eq!(f.uses, ["color", "text", "layout", "style"]);
        assert_eq!(f.used_by, ["widgets", "pen", "scene"]);
        assert!(f.cycle.is_empty() && !f.self_use);
        assert!(l.rows.iter().filter(|r| r.id != "grid").all(|r| r.focus.is_none()));
        // no focus, or a focus that is not a drawn node: no marks
        assert_eq!(marks(&layout(&g, &open, None)), "");
        assert_eq!(marks(&layout(&g, &open, Some("nowhere"))), "");
        assert_eq!(marks(&layout(&g, &by_field, Some("grid"))), "", "grid is folded away");
    }

    #[test]
    fn a_two_node_cycle_marks_both_and_a_self_use_marks_one() {
        let g = fixture();
        let l = layout(&g, &by_field, None);
        let cyc: Vec<&str> = l.rows.iter().filter(|r| r.cycle).map(|r| r.id.as_str()).collect();
        assert_eq!(cyc, ["components", "scene"]);
        assert!(l.cycles);
        let l = layout(&g, &by_field, Some("components"));
        assert_eq!(row(&l, "scene").mark, Some(Rel::Both));
        assert_eq!(row(&l, "components").focus.clone().unwrap().cycle, ["scene"]);
        let l = layout(&g, &by_field, Some("scene"));
        assert_eq!(row(&l, "components").mark, Some(Rel::Both));
        // a node that uses itself is in a cycle alone
        let g: Block = serde_json::from_value(json!({"type": "graph", "id": "g", "children": [
            {"type": "node", "id": "a", "uses": ["a", "b"]}, {"type": "node", "id": "b"}]}))
        .unwrap();
        let l = layout(&g, &open, Some("a"));
        assert_eq!(l.rows.iter().map(|r| r.cycle).collect::<Vec<_>>(), [true, false]);
        assert_eq!(counts(&l, "a"), (1, 0), "a use of itself is inside its own set");
        let f = row(&l, "a").focus.clone().unwrap();
        assert!(f.self_use && f.cycle.is_empty(), "{f:?}");
        // a graph with no cycle keeps no slot
        let g: Block = serde_json::from_value(
            json!({"type": "graph", "id": "g", "children": [{"type": "node", "id": "a", "uses": ["b"]}, {"type": "node", "id": "b"}]}),
        )
        .unwrap();
        assert!(!layout(&g, &open, None).cycles);
    }

    #[test]
    fn guides_follow_later_siblings() {
        let g: Block = serde_json::from_value(json!({"type": "graph", "id": "g", "children": [
            {"type": "node", "id": "a", "children": [
                {"type": "node", "id": "a1", "children": [
                    {"type": "node", "id": "a1x", "children": [{"type": "node", "id": "deep"}]},
                    {"type": "node", "id": "a1y"}]},
                {"type": "node", "id": "a2", "children": [{"type": "node", "id": "a2x"}]}]},
            {"type": "node", "id": "b"}]}))
        .unwrap();
        let l = layout(&g, &open, None);
        let got: Vec<String> = l
            .rows
            .iter()
            .map(|r| {
                let guides: String = r.guides.iter().map(|&g| if g { '│' } else { ' ' }).collect();
                format!("{} {} [{guides}] {:?}", r.id, r.level, r.conn)
            })
            .collect();
        assert_eq!(
            got,
            [
                "a 0 [] Open",
                "a1 1 [] Open",
                // a1 has a later sibling (a2): its column carries a line past a1x
                "a1x 2 [│] Open",
                "deep 3 [││] Last",
                "a1y 2 [│] Last",
                "a2 1 [] Open",
                "a2x 2 [ ] Last",
                "b 0 [] Dot",
            ]
        );
        // deeper than eight levels indents as eight: at most seven guides
        let mut n = json!({"type": "node", "id": "n12"});
        for k in (0..12).rev() {
            n = json!({"type": "node", "id": format!("n{k}"), "children": [n]});
        }
        let g: Block = serde_json::from_value(json!({"type": "graph", "id": "g", "children": [n]})).unwrap();
        let l = layout(&g, &open, None);
        assert_eq!(row(&l, "n12").level, 12);
        assert_eq!(row(&l, "n12").guides.len(), 7);
        assert_eq!(l.name_end, 4 + 2 * MAX_LEVEL + 3);
    }

    #[test]
    fn an_id_that_names_no_node_is_ignored() {
        let g: Block = serde_json::from_value(json!({"type": "graph", "id": "g", "children": [
            {"type": "node", "id": "a", "uses": ["nowhere", "b", "b", "g", "other"]},
            {"type": "node", "id": "b"}]}))
        .unwrap();
        // `other` is a node of another graph, `g` the graph itself: neither is a node here
        let l = layout(&g, &open, Some("a"));
        assert_eq!(counts(&l, "a"), (1, 0), "b named twice counts once");
        assert_eq!(counts(&l, "b"), (0, 1));
        assert_eq!(row(&l, "a").focus.clone().unwrap().uses, ["b"]);
        assert_eq!(row(&l, "b").name, "b", "a node with no text is its id");
    }

    #[test]
    fn past_500_nodes_the_rest_are_counted_not_laid_out() {
        let kids: Vec<serde_json::Value> = (0..620)
            .map(|i| json!({"type": "node", "id": format!("n{i}"), "uses": if i >= 600 { vec!["n0".to_string()] } else { vec![] }}))
            .collect();
        let g: Block = serde_json::from_value(json!({"type": "graph", "id": "g", "children": kids})).unwrap();
        let l = layout(&g, &open, None);
        assert_eq!((l.rows.len(), l.more), (MAX_ROWS, 120));
        assert_eq!(l.rows.last().unwrap().id, "n499");
        assert_eq!(counts(&l, "n0"), (0, 20), "the uses of nodes not laid out still count");
        assert_eq!(l.digits, 2);
    }

    /// Random trees, folds, uses (cycles and self-uses included) and focus: nothing panics, and
    /// every count and mark, the cycle marks and the focused row's cycle list included, equals one
    /// found by brute force from the blocks themselves (cycles from reachability both ways).
    #[test]
    fn fuzz_counts_match_a_brute_force() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n.max(1)
        };
        for case in 0..400 {
            let n = 1 + rnd(40) as usize;
            // node k's parent is a random earlier node, or the graph
            let parents: Vec<Option<usize>> = (0..n).map(|k| if k == 0 || rnd(3) == 0 { None } else { Some(rnd(k as u64) as usize) }).collect();
            let uses: Vec<Vec<String>> = (0..n)
                .map(|_| (0..rnd(5)).map(|_| if rnd(9) == 0 { "ghost".to_string() } else { format!("n{}", rnd(n as u64)) }).collect())
                .collect();
            let folds: Vec<bool> = (0..n).map(|_| rnd(3) == 0).collect();
            fn build(k: Option<usize>, parents: &[Option<usize>], uses: &[Vec<String>], folds: &[bool]) -> Vec<serde_json::Value> {
                (0..parents.len())
                    .filter(|&c| parents[c] == k)
                    .map(|c| json!({"type": "node", "id": format!("n{c}"), "uses": uses[c], "folded": folds[c], "children": build(Some(c), parents, uses, folds)}))
                    .collect()
            }
            let g: Block = serde_json::from_value(json!({"type": "graph", "id": "g", "children": build(None, &parents, &uses, &folds)})).unwrap();
            let focus = format!("n{}", rnd(n as u64 + 2));
            let l = layout(&g, &by_field, Some(&focus));
            // brute force: a node is hidden when an ancestor is folded (and has children)
            let has_kids = |k: usize| parents.contains(&Some(k));
            let anc = |mut k: usize| {
                let mut v = Vec::new();
                while let Some(p) = parents[k] {
                    v.push(p);
                    k = p;
                }
                v
            };
            let hidden = |k: usize| anc(k).iter().any(|&a| folds[a] && has_kids(a));
            let set_of = |r: usize| -> HashSet<usize> { (0..n).filter(|&k| k == r || (folds[r] && has_kids(r) && anc(k).contains(&r))).collect() };
            let id = |k: usize| format!("n{k}");
            let edge = |a: usize, b: usize| uses[a].contains(&id(b));
            // reach[a][b]: a path of one edge or more leads from a to b (a cycle through a when
            // a == b); the cycle marks follow from reachability both ways, not from components
            let mut reach = vec![vec![false; n]; n];
            for (a, row) in reach.iter_mut().enumerate() {
                let mut todo: Vec<usize> = (0..n).filter(|&b| edge(a, b)).collect();
                while let Some(b) = todo.pop() {
                    if !row[b] {
                        row[b] = true;
                        todo.extend((0..n).filter(|&c| edge(b, c)));
                    }
                }
            }
            let in_cycle = |k: usize| reach[k][k];
            assert_eq!(l.cycles, (0..n).any(in_cycle), "case {case}: the graph's cycle slot");
            let shown: Vec<usize> = (0..n).filter(|&k| !hidden(k)).collect();
            // preorder of the shown nodes is the rows' order
            assert_eq!(l.rows.len(), shown.len(), "case {case}");
            let mut fset: Option<HashSet<usize>> = None;
            if let Some(f) = (0..n).find(|&k| id(k) == focus && !hidden(k)) {
                fset = Some(set_of(f));
            }
            for r in &l.rows {
                let k: usize = r.id[1..].parse().unwrap();
                let s = set_of(k);
                let uses_n = (0..n).filter(|v| !s.contains(v) && s.iter().any(|&m| edge(m, *v))).count();
                let used_n = (0..n).filter(|u| !s.contains(u) && s.iter().any(|&m| edge(*u, m))).count();
                assert_eq!((r.uses, r.used_by), (uses_n, used_n), "case {case} row {}", r.id);
                assert_eq!(r.cycle, s.iter().any(|&m| in_cycle(m)), "case {case} row {}: its cycle mark", r.id);
                if let Some(f) = &r.focus {
                    // in a cycle with a member: each reaches the other
                    let all: Vec<usize> = (0..n).filter(|&v| s.iter().any(|&m| reach[m][v] && reach[v][m])).collect();
                    let outside: Vec<usize> = all.iter().copied().filter(|v| !s.contains(v)).collect();
                    let self_use = outside.is_empty() && s.len() == 1 && edge(k, k);
                    let named = if outside.is_empty() && !self_use { &all } else { &outside };
                    let want: Vec<String> = named.iter().map(|&v| id(v)).collect();
                    let mut got = f.cycle.clone();
                    got.sort_by_key(|g| g[1..].parse::<usize>().unwrap());
                    assert_eq!(got, want, "case {case} focus {}: the nodes it shares a cycle with", r.id);
                    assert_eq!(
                        (f.self_use, f.cycle_inside),
                        (self_use, outside.is_empty() && !self_use && !all.is_empty()),
                        "case {case} focus {}",
                        r.id
                    );
                }
                if let Some(fs) = &fset {
                    if !fs.contains(&k) {
                        let to = s.iter().any(|&m| fs.iter().any(|&f| edge(f, m)));
                        let from = s.iter().any(|&m| fs.iter().any(|&f| edge(m, f)));
                        let want = match (to, from) {
                            (true, true) => Some(Rel::Both),
                            (true, false) => Some(Rel::Uses),
                            (false, true) => Some(Rel::UsedBy),
                            _ => None,
                        };
                        assert_eq!(r.mark, want, "case {case} row {} focus {focus}", r.id);
                    }
                }
            }
        }
    }
}
