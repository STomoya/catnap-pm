use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};

use jiff::civil::Date;

use crate::core::calendar::days_between;

const MINUTES_PER_DAY: i64 = 480;

/// Spec 5.4: the date span if both dates exist, else the estimate in 8-hour days, else 1.
pub(crate) fn duration_days(
    start: Option<Date>,
    due: Option<Date>,
    estimate_minutes: Option<i64>,
) -> i64 {
    if let (Some(s), Some(d)) = (start, due) {
        return days_between(s, d) + 1;
    }
    let est = estimate_minutes.unwrap_or(0);
    ((est + MINUTES_PER_DAY - 1) / MINUTES_PER_DAY).max(1)
}

/// A candidate task; `project` and `seq` order keys (`CAT-2` before `CAT-10`).
#[derive(Debug, Clone)]
pub(crate) struct CpNode {
    pub id: i64,
    pub project: String,
    pub seq: i64,
    pub start: Option<Date>,
    pub duration: i64,
}

/// The longest chain by total duration, first task first (spec 5.4). Edges are `(task, depends_on)`;
/// edges touching unknown ids are dropped, and tasks left without an edge are not candidates.
pub(crate) fn critical_path(nodes: &[CpNode], edges: &[(i64, i64)]) -> Vec<i64> {
    let by_id: HashMap<i64, &CpNode> = nodes.iter().map(|n| (n.id, n)).collect();
    let edges: Vec<(i64, i64)> = edges
        .iter()
        .copied()
        .filter(|(t, d)| t != d && by_id.contains_key(t) && by_id.contains_key(d))
        .collect();
    let mut preds: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut succs: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut indeg: HashMap<i64, usize> = HashMap::new();
    for &(t, d) in &edges {
        preds.entry(t).or_default().push(d);
        succs.entry(d).or_default().push(t);
        *indeg.entry(t).or_default() += 1;
        indeg.entry(d).or_default();
    }
    let mut frontier: BTreeSet<i64> = indeg
        .iter()
        .filter(|(_, n)| **n == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut best: HashMap<i64, (i64, Vec<i64>)> = HashMap::new();
    let mut winner: Option<(i64, Vec<i64>)> = None;
    while let Some(id) = frontier.pop_first() {
        let duration = by_id.get(&id).map_or(1, |n| n.duration);
        let mut path = (duration, vec![id]);
        for p in preds.get(&id).into_iter().flatten() {
            if let Some((total, prefix)) = best.get(p) {
                let mut candidate = prefix.clone();
                candidate.push(id);
                let candidate = (total + duration, candidate);
                if compare(&by_id, &candidate, &path) == Ordering::Less {
                    path = candidate;
                }
            }
        }
        if winner
            .as_ref()
            .is_none_or(|w| compare(&by_id, &path, w) == Ordering::Less)
        {
            winner = Some(path.clone());
        }
        best.insert(id, path);
        for s in succs.get(&id).into_iter().flatten() {
            if let Some(n) = indeg.get_mut(s) {
                *n -= 1;
                if *n == 0 {
                    frontier.insert(*s);
                }
            }
        }
    }
    winner.map(|(_, path)| path).unwrap_or_default()
}

/// `Less` means `a` is the better path: longer, then earlier first start (none last), then lower keys.
fn compare(by_id: &HashMap<i64, &CpNode>, a: &(i64, Vec<i64>), b: &(i64, Vec<i64>)) -> Ordering {
    let start = |p: &[i64]| p.first().and_then(|id| by_id.get(id)).and_then(|n| n.start);
    let by_start = match (start(&a.1), start(&b.1)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    let keys = |p: &[i64]| -> Vec<(String, i64)> {
        p.iter()
            .filter_map(|id| by_id.get(id).map(|n| (n.project.clone(), n.seq)))
            .collect()
    };
    b.0.cmp(&a.0)
        .then(by_start)
        .then_with(|| keys(&a.1).cmp(&keys(&b.1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Date {
        s.parse().unwrap()
    }

    fn node(id: i64, seq: i64, start: Option<&str>, duration: i64) -> CpNode {
        CpNode {
            id,
            project: "CAT".into(),
            seq,
            start: start.map(d),
            duration,
        }
    }

    #[test]
    fn duration_rules() {
        assert_eq!(
            duration_days(Some(d("2026-12-01")), Some(d("2026-12-03")), None),
            3
        );
        assert_eq!(duration_days(None, None, Some(481)), 2);
        assert_eq!(duration_days(None, None, Some(480)), 1);
        assert_eq!(duration_days(None, None, Some(0)), 1);
        assert_eq!(duration_days(None, Some(d("2026-12-03")), None), 1);
        assert_eq!(duration_days(None, None, None), 1);
    }

    #[test]
    fn longest_by_duration_not_count() {
        let nodes = [
            node(1, 1, None, 1),
            node(2, 2, None, 1),
            node(3, 3, None, 1),
            node(4, 4, None, 5),
            node(5, 5, None, 1),
        ];
        let edges = [(2, 1), (3, 2), (5, 4)];
        assert_eq!(critical_path(&nodes, &edges), vec![4, 5]);
    }

    #[test]
    fn tie_breaks_by_start_then_key() {
        let nodes = [
            node(1, 1, Some("2026-12-05"), 1),
            node(2, 2, None, 1),
            node(3, 3, Some("2026-12-01"), 1),
            node(4, 4, None, 1),
        ];
        assert_eq!(critical_path(&nodes, &[(2, 1), (4, 3)]), vec![3, 4]);
        let nodes = [
            node(10, 10, None, 1),
            node(11, 11, None, 1),
            node(2, 2, None, 1),
            node(3, 3, None, 1),
        ];
        assert_eq!(critical_path(&nodes, &[(11, 10), (3, 2)]), vec![2, 3]);
    }

    #[test]
    fn no_edges_empty() {
        assert!(critical_path(&[node(1, 1, None, 3)], &[]).is_empty());
        assert!(critical_path(&[node(1, 1, None, 3)], &[(1, 99)]).is_empty());
    }
}
