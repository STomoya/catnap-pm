//! Fractional ordering for board columns (spec 13).

/// Smallest gap between neighbours before the column is renumbered.
const MIN_GAP: f64 = 1e-6;

/// The `sort_order` for a card dropped between `prev` (above) and `next` (below).
pub fn midpoint(prev: Option<f64>, next: Option<f64>) -> f64 {
    match (prev, next) {
        (Some(p), Some(n)) => (p + n) / 2.0,
        (Some(p), None) => p + 1.0,
        (None, Some(n)) => n - 1.0,
        (None, None) => 1.0,
    }
}

/// True when there is no usable room between the neighbours, including when they are out of order.
pub fn needs_renumber(prev: Option<f64>, next: Option<f64>) -> bool {
    matches!((prev, next), (Some(p), Some(n)) if n - p < MIN_GAP)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renumbers_below_spec_gap() {
        assert!(needs_renumber(Some(1.0), Some(1.0 + 5e-7)));
        assert!(!needs_renumber(Some(1.0), Some(1.0 + 2e-6)));
    }

    #[test]
    fn midpoint_between() {
        assert_eq!(midpoint(Some(1.0), Some(2.0)), 1.5);
    }

    #[test]
    fn midpoint_ends() {
        assert_eq!(midpoint(Some(3.0), None), 4.0);
        assert_eq!(midpoint(None, Some(3.0)), 2.0);
    }

    #[test]
    fn midpoint_empty_is_one() {
        assert_eq!(midpoint(None, None), 1.0);
    }

    #[test]
    fn renumber_when_gap_tiny() {
        assert!(needs_renumber(Some(1.0), Some(1.0 + 1e-10)));
        assert!(
            needs_renumber(Some(2.0), Some(1.0)),
            "neighbours out of order"
        );
        assert!(!needs_renumber(Some(1.0), Some(1.001)));
        assert!(!needs_renumber(None, Some(1.0)));
        assert!(!needs_renumber(Some(1.0), None));
    }
}
