//! One small sort for the whole crate (D99).
//!
//! The standard sorts are instantiated once per element type and comparator,
//! several KB of WASM each. Code where speed doesn't hinge on the sort sorts
//! `f64` keys through [`order_of`] instead, one instantiation for all.

/// Indices of `keys` in ascending order, ties by index.
///
/// A heapsort of our own: the standard sorts are several KB of WASM per
/// element type, this is a few hundred bytes. O(n log n), and the index
/// tie-break makes it stable.
pub(crate) fn order_of(keys: &[f64]) -> Vec<usize> {
    let mut v: Vec<(f64, usize)> = keys.iter().copied().zip(0..).collect();
    let less = |a: &(f64, usize), b: &(f64, usize)| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).is_lt();
    let sift = |v: &mut [(f64, usize)], mut root: usize, end: usize| {
        loop {
            let child = root.saturating_mul(2).saturating_add(1);
            let right = child.saturating_add(1);
            let (Some(c), Some(r)) = (v.get(child), v.get(root)) else {
                break;
            };
            if child >= end {
                break;
            }
            let (c, at) = match v.get(right) {
                Some(rc) if right < end && less(c, rc) => (*rc, right),
                _ => (*c, child),
            };
            if !less(r, &c) {
                break;
            }
            v.swap(root, at);
            root = at;
        }
    };
    let n = v.len();
    for start in (0..n / 2).rev() {
        sift(&mut v, start, n);
    }
    for end in (1..n).rev() {
        v.swap(0, end);
        sift(&mut v, 0, end);
    }
    v.into_iter().map(|(_, i)| i).collect()
}
