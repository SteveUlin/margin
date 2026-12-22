//! A trail: stops on one line, in an order somebody chose, with branches off to the side. The
//! argument behind a change (what was wrong, the idea, the dead end), or one click followed
//! through the parts of a program.
//!
//! This module draws the line and nothing else: which rail each row carries, from the shape of the
//! tree alone. What a stop says is its caller's, two cells to the right of its rail.
//!
//! ```text
//! ● a stop            Rail::under = "│"      every row of the stop below its dot
//! │ …
//! ├─╮                 Rail::lead of the stop under it: a branch leaves
//! │ ✕ a dead end      a branch has a rail of its own only while something still hangs on it
//! │
//! ● the next stop     Rail::lead = "│": one row between two stops of the line
//! ├─╮
//! │ ● a side finding
//! │ │ …
//! ├─╯                 a branch that joins again
//! ◎ the last stop     nothing under it
//! ```
//!
//! A level of the tree is two cells: the rail of a stop at depth `d` stands at `2 * d`. A line
//! runs exactly as far as something still hangs on it, so the last stop of a line ends it.

/// A stop as the line needs it, in reading order (a branch follows the stop it leaves).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Node {
    /// 0 on the line itself, 1 on a branch off it.
    pub depth: usize,
    /// How it hangs on the stop before it is not certain: the line leading to it is dotted.
    pub loose: bool,
    /// A branch that comes back to the line it left. Nothing on the line itself.
    pub joins: bool,
}

/// The rails of one stop.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rail {
    /// The rows above its dot, top to bottom.
    pub lead: Vec<String>,
    /// The rails left of its dot, on the dot's own row.
    pub beside: String,
    /// The rail of every row under its dot: what it says and what it holds.
    pub under: String,
}

/// The rails of a trail's stops, one for each of `nodes`. A depth that skips a level is taken as
/// one below the stop above it, and the first stop is on the line.
pub fn layout(nodes: &[Node]) -> Vec<Rail> {
    let mut depth = Vec::with_capacity(nodes.len());
    for n in nodes {
        let most = depth.last().map(|d: &usize| d + 1).unwrap_or(0);
        depth.push(n.depth.min(most));
    }
    // the stop each one hangs on, and for each stop whether something of its own line comes
    // after index `i`: a later stop of the line (at depth 0), a branch still to leave, or a
    // branch's return
    let up = |i: usize| (0..i).rev().find(|&j| depth[j] < depth[i]);
    let ends = |i: usize| (i + 1..nodes.len()).find(|&j| depth[j] <= depth[i]).unwrap_or(nodes.len());
    // a branch comes back only to a line that goes on: to the next branch beside it, or to the
    // next stop of the trail
    let comes_back = |a: usize, end: usize| nodes[a].joins && end < nodes.len() && (depth[end] == depth[a] || depth[a] == 1);
    let hangs = |a: usize, from: usize| -> bool {
        let end = ends(a);
        let branches = (from..end).any(|j| depth[j] == depth[a] + 1);
        branches || if depth[a] == 0 { end < nodes.len() } else { comes_back(a, end) }
    };
    let mut out = Vec::with_capacity(nodes.len());
    for i in 0..nodes.len() {
        let d = depth[i];
        // the stops above it in the tree, outermost first
        let mut over = Vec::new();
        let mut at = i;
        while let Some(j) = up(at) {
            over.insert(0, j);
            at = j;
        }
        // what stands beside its rows: the lines of `over` that go on past it
        let beside: String = over.iter().map(|&a| if hangs(a, i + 1) { "│ " } else { "  " }).collect();
        let mut lead = Vec::new();
        // a branch that ended just above comes back in this stop's lead
        let back = (0..i).any(|j| depth[j] >= 1 && ends(j) == i && depth[j] == d.max(1) && comes_back(j, i));
        match d {
            0 if i > 0 => lead.push(
                if back {
                    "├─╯"
                } else if nodes[i].loose {
                    "┊"
                } else {
                    "│"
                }
                .to_string(),
            ),
            0 => {}
            _ => {
                let outer: String = over[..d - 1].iter().map(|&a| if hangs(a, i + 1) { "│ " } else { "  " }).collect();
                if back {
                    lead.push(format!("{outer}├─╯"));
                }
                let on = hangs(over[d - 1], i + 1);
                lead.push(format!("{outer}{}", if on { "├─╮" } else { "╰─╮" }));
            }
        }
        let under = format!("{beside}{}", if hangs(i, i + 1) { "│" } else { "" });
        out.push(Rail { lead, beside: beside.trim_end().to_string(), under: under.trim_end().to_string() });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The trail as text: a digit for a stop's dot, two rows under each.
    fn draw(nodes: &[(usize, &str)]) -> String {
        let ns: Vec<Node> = nodes.iter().map(|(d, f)| Node { depth: *d, loose: f.contains('?'), joins: f.contains('j') }).collect();
        let mut out = Vec::new();
        for (i, r) in layout(&ns).iter().enumerate() {
            out.extend(r.lead.iter().cloned());
            out.push(format!("{:<w$}{i}", r.beside, w = 2 * nodes[i].0));
            out.push(r.under.clone());
        }
        out.join("\n")
    }

    #[test]
    fn a_line_runs_as_far_as_something_hangs_on_it() {
        assert_eq!(draw(&[(0, ""), (0, "?"), (0, "")]), "0\n│\n┊\n1\n│\n│\n2\n");
    }

    #[test]
    fn a_branch_that_ends_leaves_only_the_line_it_left() {
        assert_eq!(draw(&[(0, ""), (1, ""), (1, ""), (0, "")]), "0\n│\n├─╮\n│ 1\n│\n├─╮\n│ 2\n│\n│\n3\n");
        assert_eq!(draw(&[(0, ""), (1, "")]), "0\n│\n╰─╮\n  1\n", "off the last stop, the line turns into the branch");
    }

    #[test]
    fn a_branch_that_joins_comes_back_in_the_row_before_the_next_stop() {
        assert_eq!(draw(&[(0, ""), (1, "j"), (0, "")]), "0\n│\n├─╮\n│ 1\n│ │\n├─╯\n2\n");
        assert_eq!(draw(&[(0, ""), (1, "j"), (1, ""), (0, "")]), "0\n│\n├─╮\n│ 1\n│ │\n├─╯\n├─╮\n│ 2\n│\n│\n3\n");
        assert_eq!(draw(&[(0, ""), (1, "j")]), "0\n│\n╰─╮\n  1\n", "with no stop to come back to, it ends");
    }

    #[test]
    fn a_branch_of_a_branch_stands_two_levels_in() {
        assert_eq!(draw(&[(0, ""), (1, ""), (2, ""), (0, "")]), "0\n│\n├─╮\n│ 1\n│ │\n│ ╰─╮\n│   2\n│\n│\n3\n");
    }

    /// Any list of stops lays out: a rail for each, no wider than its depth allows, the line of a
    /// stop never drawn past the last thing on it.
    #[test]
    fn fuzz_any_tree_lays_out_and_its_rails_stay_left_of_the_words() {
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |n: u64| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s % n
        };
        for case in 0..3000 {
            let nodes: Vec<Node> = (0..next(12)).map(|_| Node { depth: next(4) as usize, loose: next(3) == 0, joins: next(3) == 0 }).collect();
            let rails = layout(&nodes);
            assert_eq!(rails.len(), nodes.len(), "case {case}");
            for (i, r) in rails.iter().enumerate() {
                let w = |s: &str| s.chars().count();
                assert!(w(&r.under) <= 2 * nodes[i].depth + 1 && w(&r.beside) <= 2 * nodes[i].depth, "case {case}: {nodes:?} {r:?}");
                assert_eq!(r.lead.is_empty(), i == 0, "case {case}: {nodes:?}");
                assert!(r.lead.iter().all(|l| w(l) <= 2 * nodes[i].depth + 3), "case {case}: {nodes:?} {r:?}");
            }
            if let Some(r) = rails.last() {
                assert_eq!(r.under, "", "case {case}: nothing hangs past the last stop: {nodes:?}");
            }
        }
    }
}
