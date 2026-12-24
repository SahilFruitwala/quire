//! One small sort for the whole crate (D99).
//!
//! The standard sorts are instantiated once per element type and comparator,
//! several KB of WASM each. Code where speed doesn't hinge on the sort sorts
//! `f64` keys through [`order_of`] instead, one instantiation for all.

use crate::object::ObjId;

/// Indices of `keys` in ascending order, ties by index.
///
/// A stable merge sort of our own over (key, index) pairs (D202): the
/// standard sorts are several KB of WASM per element type, this is a few
/// hundred bytes. O(n log n), at most 2n extra pairs, and each merge is
/// skipped when its two halves are already in order, so text in reading
/// order (nearly sorted) costs little. It replaced a heapsort: the same
/// order (the index tie-break makes it unique), about 4× fewer
/// instructions on a page of 5,000 characters.
pub(crate) fn order_of(keys: &[f64]) -> Vec<usize> {
    /// Pairs sorted by insertion before merging.
    const RUN: usize = 12;
    fn less(a: &(f64, usize), b: &(f64, usize)) -> bool {
        a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).is_lt()
    }
    let mut src: Vec<(f64, usize)> = keys.iter().copied().zip(0..).collect();
    for run in src.chunks_mut(RUN) {
        for i in 1..run.len() {
            let mut j = i;
            while j > 0 {
                let prev = j.saturating_sub(1);
                match (run.get(prev), run.get(j)) {
                    (Some(a), Some(b)) if less(b, a) => run.swap(prev, j),
                    _ => break,
                }
                j = prev;
            }
        }
    }
    let n = src.len();
    let mut dst: Vec<(f64, usize)> = Vec::with_capacity(n);
    let mut width = RUN;
    while width < n {
        dst.clear();
        for pair in src.chunks(width.saturating_mul(2)) {
            let (l, r) = pair.split_at(width.min(pair.len()));
            if let (Some(a), Some(b)) = (l.last(), r.first())
                && less(b, a)
            {
                let (mut i, mut j) = (0usize, 0usize);
                while let (Some(a), Some(b)) = (l.get(i), r.get(j)) {
                    if less(b, a) {
                        dst.push(*b);
                        j = j.saturating_add(1);
                    } else {
                        dst.push(*a);
                        i = i.saturating_add(1);
                    }
                }
                dst.extend_from_slice(l.get(i..).unwrap_or_default());
                dst.extend_from_slice(r.get(j..).unwrap_or_default());
            } else {
                dst.extend_from_slice(pair);
            }
        }
        std::mem::swap(&mut src, &mut dst);
        width = width.saturating_mul(2);
    }
    src.into_iter().map(|(_, i)| i).collect()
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

/// Sort `v` stably by an exact `f64` key, through [`order_of`].
pub(crate) fn sort_by_key<T>(v: &mut Vec<T>, key: impl Fn(&T) -> f64) {
    let keys: Vec<f64> = v.iter().map(key).collect();
    let mut slots: Vec<Option<T>> = v.drain(..).map(Some).collect();
    v.extend(
        order_of(&keys)
            .iter()
            .filter_map(|i| slots.get_mut(*i).and_then(Option::take)),
    );
}

/// The [`sort_by_key`] key that orders ids as `ObjId` does: number, then
/// generation. 48 bits, so exact in an `f64`.
pub(crate) fn id_key(id: ObjId) -> f64 {
    f64::from(id.num) * 65536.0 + f64::from(id.generation)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_of_matches_a_reference_sort() {
        let mut x: u32 = 0x1234_5678;
        for n in [0usize, 1, 2, 3, 11, 12, 13, 24, 25, 100, 1000, 4097] {
            let keys: Vec<f64> = (0..n)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    // Many ties, both zeros, a NaN and infinities.
                    match x % 40 {
                        0 => f64::NAN,
                        1 => -0.0,
                        2 => 0.0,
                        3 => f64::INFINITY,
                        4 => f64::NEG_INFINITY,
                        v => f64::from(v) - 20.0,
                    }
                })
                .collect();
            let mut want: Vec<usize> = (0..n).collect();
            want.sort_by(|a, b| keys[*a].total_cmp(&keys[*b]).then(a.cmp(b)));
            assert_eq!(order_of(&keys), want, "n = {n}");
            // Already sorted, and reversed.
            let mut up = keys.clone();
            up.sort_by(f64::total_cmp);
            let want: Vec<usize> = (0..n).collect();
            assert_eq!(order_of(&up), want);
            let down: Vec<f64> = up.iter().rev().copied().collect();
            let mut want: Vec<usize> = (0..n).collect();
            want.sort_by(|a, b| down[*a].total_cmp(&down[*b]).then(a.cmp(b)));
            assert_eq!(order_of(&down), want);
        }
    }

    #[test]
    fn ids_sort_as_they_compare() {
        let some = [0, 1, 2, 9, 10, 65_535, 65_536, u32::MAX - 1, u32::MAX];
        let mut v: Vec<(ObjId, usize)> = Vec::new();
        for (i, num) in some.iter().rev().enumerate() {
            for g in [u16::MAX, 0, 1, 0] {
                v.push((ObjId::new(*num, g), i));
            }
        }
        let mut want = v.clone();
        want.sort_by_key(|p| p.0);
        sort_by_key(&mut v, |p| id_key(p.0));
        assert_eq!(v, want);
        // `clean`'s second kind of place comes after any id.
        assert!(id_key(ObjId::new(u32::MAX, u16::MAX)) < 2f64.powi(48));
    }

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
