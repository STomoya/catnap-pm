use std::collections::{BTreeSet, HashMap, VecDeque};

/// Dependency edges as adjacency lists: `preds[t]` are the tasks `t` depends on, `succs[d]` the tasks depending on `d`.
#[derive(Debug, Default)]
pub(crate) struct Graph {
    preds: HashMap<i64, Vec<i64>>,
    succs: HashMap<i64, Vec<i64>>,
}

impl Graph {
    /// Pairs are `(task_id, depends_on_id)`.
    pub(crate) fn from_edges(edges: &[(i64, i64)]) -> Graph {
        let mut g = Graph::default();
        for &(t, d) in edges {
            g.add(t, d);
        }
        g
    }

    pub(crate) fn add(&mut self, task: i64, depends_on: i64) {
        self.preds.entry(task).or_default().push(depends_on);
        self.succs.entry(depends_on).or_default().push(task);
    }

    /// Shortest path from `from` to `to` following "depends on" edges, both ends included.
    pub(crate) fn path(&self, from: i64, to: i64) -> Option<Vec<i64>> {
        let mut came_from: HashMap<i64, i64> = HashMap::new();
        let mut queue = VecDeque::from([from]);
        while let Some(n) = queue.pop_front() {
            if n == to {
                let mut path = vec![to];
                let mut cur = to;
                while let Some(&prev) = came_from.get(&cur) {
                    path.push(prev);
                    cur = prev;
                }
                path.reverse();
                return Some(path);
            }
            for &p in self.preds.get(&n).into_iter().flatten() {
                if p != from && !came_from.contains_key(&p) {
                    came_from.insert(p, n);
                    queue.push_back(p);
                }
            }
        }
        None
    }

    /// The loop `[task, depends_on, ..., task]` that adding the edge would close, if any.
    pub(crate) fn cycle_if_added(&self, task: i64, depends_on: i64) -> Option<Vec<i64>> {
        if task == depends_on {
            return Some(vec![task, task]);
        }
        let mut path = self.path(depends_on, task)?;
        path.insert(0, task);
        Some(path)
    }

    /// Every task that transitively depends on `root`, in topological order (ties by id), `root` excluded.
    pub(crate) fn dependents_in_order(&self, root: i64) -> Vec<i64> {
        let mut reach = BTreeSet::new();
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            for &s in self.succs.get(&n).into_iter().flatten() {
                if reach.insert(s) {
                    stack.push(s);
                }
            }
        }
        let mut indeg: HashMap<i64, usize> = reach
            .iter()
            .map(|&n| {
                let inside = self.preds[&n].iter().filter(|p| reach.contains(p)).count();
                (n, inside)
            })
            .collect();
        let mut frontier: BTreeSet<i64> = indeg
            .iter()
            .filter(|(_, d)| **d == 0)
            .map(|(n, _)| *n)
            .collect();
        let mut order = Vec::with_capacity(reach.len());
        while let Some(n) = frontier.pop_first() {
            order.push(n);
            for &s in self.succs.get(&n).into_iter().flatten() {
                if let Some(d) = indeg.get_mut(&s) {
                    *d -= 1;
                    if *d == 0 {
                        frontier.insert(s);
                    }
                }
            }
        }
        order
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn self_edge_is_cycle() {
        assert_eq!(Graph::default().cycle_if_added(1, 1), Some(vec![1, 1]));
    }

    #[test]
    fn cycle_path_is_shortest() {
        let g = Graph::from_edges(&[(1, 2), (2, 3), (2, 4), (4, 3)]);
        assert_eq!(g.cycle_if_added(3, 1), Some(vec![3, 1, 2, 3]));
    }

    #[test]
    fn safe_edge_is_none() {
        let g = Graph::from_edges(&[(1, 2), (2, 3)]);
        assert_eq!(g.cycle_if_added(1, 3), None);
        assert_eq!(g.cycle_if_added(4, 1), None);
    }

    #[test]
    fn dependents_in_topological_order() {
        let g = Graph::from_edges(&[(2, 1), (3, 1), (4, 2), (4, 3)]);
        assert_eq!(g.dependents_in_order(1), vec![2, 3, 4]);
        assert!(g.dependents_in_order(4).is_empty());
    }

    pub(crate) fn acyclic(pairs: &[(i64, i64)]) -> Graph {
        let mut g = Graph::default();
        for &(a, b) in pairs {
            if g.cycle_if_added(a, b).is_none() {
                g.add(a, b);
            }
        }
        g
    }

    fn kahn_visits_all(g: &Graph) -> bool {
        let nodes: BTreeSet<i64> = g.preds.keys().chain(g.succs.keys()).copied().collect();
        let mut indeg: HashMap<i64, usize> = nodes
            .iter()
            .map(|n| (*n, g.preds.get(n).map_or(0, Vec::len)))
            .collect();
        let mut ready: Vec<i64> = indeg
            .iter()
            .filter(|(_, d)| **d == 0)
            .map(|(n, _)| *n)
            .collect();
        let mut seen = 0;
        while let Some(n) = ready.pop() {
            seen += 1;
            for s in g.succs.get(&n).into_iter().flatten() {
                let d = indeg.entry(*s).or_default();
                *d -= 1;
                if *d == 0 {
                    ready.push(*s);
                }
            }
        }
        seen == nodes.len()
    }

    proptest! {
        #[test]
        fn random_adds_never_cycle(pairs in prop::collection::vec((0i64..15, 0i64..15), 0..60)) {
            prop_assert!(kahn_visits_all(&acyclic(&pairs)));
        }

        #[test]
        fn order_respects_edges(pairs in prop::collection::vec((0i64..15, 0i64..15), 0..60), root in 0i64..15) {
            let g = acyclic(&pairs);
            let order = g.dependents_in_order(root);
            let pos: HashMap<i64, usize> = order.iter().enumerate().map(|(i, n)| (*n, i)).collect();
            for (&t, ds) in &g.preds {
                for d in ds {
                    if let (Some(pt), Some(pd)) = (pos.get(&t), pos.get(d)) {
                        prop_assert!(pd < pt, "{d} must come before {t}");
                    }
                }
            }
        }
    }
}
