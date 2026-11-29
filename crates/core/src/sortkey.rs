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

/// Indices `0..n` in the order `less` gives, ties by index (so stable).
///
/// The same heapsort as [`order_of`], over indices and behind one `dyn`
/// comparator, so it is compiled once for every element type (D101).
#[inline(never)]
pub(crate) fn order_by(n: usize, less: &dyn Fn(usize, usize) -> bool) -> Vec<usize> {
    let mut v: Vec<usize> = (0..n).collect();
    let lt = |a: usize, b: usize| less(a, b) || (!less(b, a) && a < b);
    let sift = |v: &mut [usize], mut root: usize, end: usize| {
        loop {
            let child = root.saturating_mul(2).saturating_add(1);
            let right = child.saturating_add(1);
            let (Some(&c), Some(&r)) = (v.get(child), v.get(root)) else {
                break;
            };
            if child >= end {
                break;
            }
            let (c, at) = match v.get(right) {
                Some(&rc) if right < end && lt(c, rc) => (rc, right),
                _ => (c, child),
            };
            if !lt(r, c) {
                break;
            }
            v.swap(root, at);
            root = at;
        }
    };
    for start in (0..n / 2).rev() {
        sift(&mut v, start, n);
    }
    for end in (1..n).rev() {
        v.swap(0, end);
        sift(&mut v, 0, end);
    }
    v
}

/// Sort `v` stably by `less`, through [`order_by`]: for code off the hot
/// paths, where a standard sort's several KB per element type don't pay.
pub(crate) fn sort_by<T>(v: &mut Vec<T>, less: impl Fn(&T, &T) -> bool) {
    let order = order_by(v.len(), &|a, b| match (v.get(a), v.get(b)) {
        (Some(x), Some(y)) => less(x, y),
        _ => false,
    });
    let mut slots: Vec<Option<T>> = v.drain(..).map(Some).collect();
    v.extend(
        order
            .iter()
            .filter_map(|i| slots.get_mut(*i).and_then(Option::take)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sort_by_is_stable_and_sorted() {
        // xorshift for a deterministic shuffle with many ties.
        let mut x: u32 = 0x9e37_79b9;
        let mut v: Vec<(u32, usize)> = (0..2000)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x % 50, i)
            })
            .collect();
        let mut want = v.clone();
        want.sort_by_key(|p| p.0);
        sort_by(&mut v, |a, b| a.0 < b.0);
        assert_eq!(v, want);
        let mut e: Vec<u8> = Vec::new();
        sort_by(&mut e, |a, b| a < b);
        assert!(e.is_empty());
    }
}
