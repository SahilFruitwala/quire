//! Palette reduction for the lossy image pass (#106, D137): an image's
//! colours cut down to at most 256, for an `/Indexed` image with Flate data.
//!
//! An image with 256 colours or fewer gets exactly those. Otherwise the
//! colours are split into 256 boxes, each split the one that most lowers
//! the squared error (a greedy variance cut in the spirit of Wu, "Efficient
//! statistical computations for optimal color quantization", Graphics Gems
//! II, 1991, done on the exact list of colours rather than a histogram),
//! and each box becomes its mean colour. The result is used only when its
//! mean squared error per sample stays within the caller's limit (a PSNR
//! target). No dithering: it would add noise that Flate can't compress and
//! that the PSNR target would then have to pay for.

/// An image as palette indices.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reduced {
    /// `colours × comps` samples.
    pub(crate) lookup: Vec<u8>,
    /// Bits per index: 1, 2, 4 or 8.
    pub(crate) bpc: usize,
    /// Packed indices, rows byte-aligned.
    pub(crate) indices: Vec<u8>,
}

/// The most entries an `/Indexed` lookup table holds.
const MAX_COLOURS: usize = 256;
/// Images with more distinct colours than this are first tried on a
/// sample of about this many pixels: when even a palette fitted to the
/// sample misses the target there, the image (a photo) is given up without
/// cutting its whole colour list.
const SAMPLE: usize = 1 << 16;

/// A distinct colour, how often it occurs and where it sits in the sorted
/// list of colours.
#[derive(Clone, Copy)]
struct Item {
    c: [u8; 4],
    n: u32,
    at: u32,
}

/// The pixels of `w×h`, `comps` (1–4) samples each, as at most 256 colours
/// whose mean squared error per sample is at most `max_mse` (0 asks for an
/// exact palette). `None` when that isn't possible.
pub(crate) fn reduce(px: &[u8], w: usize, h: usize, comps: usize, max_mse: f64) -> Option<Reduced> {
    if !(1..=4).contains(&comps) || w == 0 || h == 0 {
        return None;
    }
    let pixels = w.checked_mul(h)?;
    let px = px.get(..pixels.checked_mul(comps)?)?;
    // At most 256 colours: those exactly, found in one pass that stops at
    // the 257th, without sorting or copying every pixel.
    if let Some(colours) = few_colours(px, comps) {
        let lookup = colours
            .iter()
            .flat_map(|&k| unpack(k).into_iter().take(comps))
            .collect();
        let mut last: Option<(u32, u32)> = None;
        let mut ix = Vec::with_capacity(pixels);
        for c in px.chunks_exact(comps) {
            let k = pack(c);
            let i = match last {
                Some((lk, li)) if lk == k => li,
                _ => u32::try_from(colours.binary_search(&k).ok()?).ok()?,
            };
            last = Some((k, i));
            ix.push(i);
        }
        return Some(Reduced {
            lookup,
            bpc: bits_for(colours.len()),
            indices: pack_rows(&ix, w, bits_for(colours.len()))?,
        });
    }
    if max_mse <= 0.0 {
        return None;
    }
    let mut keys: Vec<u32> = px.chunks_exact(comps).map(pack).collect();
    // Photos are given up on a sample first, before sorting every pixel.
    if pixels > SAMPLE.saturating_mul(2) && !sample_fits(&keys, comps, max_mse) {
        return None;
    }
    let mut keys_sorted = keys.clone();
    radix_sort(&mut keys_sorted, comps);
    let distinct = histogram(&keys_sorted);
    drop(keys_sorted);
    let samples = pixels.checked_mul(comps)? as f64;
    let (lookup, of_colour, error) = cut(items_of(&distinct), comps)?;
    if error as f64 > max_mse * samples {
        return None;
    }
    let bpc = bits_for(lookup.len().checked_div(comps)?);
    // Each pixel's colour, by position in the sorted list, to its index.
    for k in &mut keys {
        let at = distinct.binary_search_by_key(k, |&(c, _)| c).ok()?;
        *k = u32::from(*of_colour.get(at)?);
    }
    Some(Reduced {
        lookup,
        bpc,
        indices: pack_rows(&keys, w, bpc)?,
    })
}

/// The pixels' distinct colours in key order, or `None` past 256.
fn few_colours(px: &[u8], comps: usize) -> Option<Vec<u32>> {
    let mut set: Vec<u32> = Vec::with_capacity(MAX_COLOURS);
    let mut last = None;
    for c in px.chunks_exact(comps) {
        let k = pack(c);
        if last == Some(k) {
            continue;
        }
        last = Some(k);
        if let Err(i) = set.binary_search(&k) {
            if set.len() >= MAX_COLOURS {
                return None;
            }
            set.insert(i, k);
        }
    }
    Some(set)
}

/// The fewest bits per index for `colours` entries: 1, 2, 4 or 8.
fn bits_for(colours: usize) -> usize {
    match colours {
        0..=2 => 1,
        3..=4 => 2,
        5..=16 => 4,
        _ => 8,
    }
}

/// A pixel's samples, first in the top byte, so keys sort by them in order.
fn pack(c: &[u8]) -> u32 {
    let mut b = [0u8; 4];
    for (d, s) in b.iter_mut().zip(c) {
        *d = *s;
    }
    u32::from_be_bytes(b)
}

fn unpack(k: u32) -> [u8; 4] {
    k.to_be_bytes()
}

/// Sort keys whose low `4 − comps` bytes are 0, one byte at a time.
fn radix_sort(keys: &mut Vec<u32>, comps: usize) {
    let mut tmp = vec![0u32; keys.len()];
    for pass in 0..comps {
        // Least significant used byte first.
        let byte_at = 4usize.saturating_sub(comps).saturating_add(pass);
        let shift = u32::try_from(byte_at.saturating_mul(8)).unwrap_or(0);
        let byte = |k: u32| usize::from((k >> shift) as u8);
        let mut start = [0usize; 256];
        for &k in keys.iter() {
            if let Some(c) = start.get_mut(byte(k)) {
                *c = c.saturating_add(1);
            }
        }
        let mut at = 0usize;
        for c in &mut start {
            let n = *c;
            *c = at;
            at = at.saturating_add(n);
        }
        for &k in keys.iter() {
            if let Some(c) = start.get_mut(byte(k)) {
                if let Some(t) = tmp.get_mut(*c) {
                    *t = k;
                }
                *c = c.saturating_add(1);
            }
        }
        std::mem::swap(keys, &mut tmp);
    }
}

/// Distinct keys of a sorted list, with their counts.
fn histogram(sorted: &[u32]) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for &k in sorted {
        match out.last_mut() {
            Some((c, n)) if *c == k => *n = n.saturating_add(1),
            _ => out.push((k, 1)),
        }
    }
    out
}

fn items_of(distinct: &[(u32, u32)]) -> Vec<Item> {
    distinct
        .iter()
        .zip(0u32..)
        .map(|(&(k, n), at)| Item {
            c: unpack(k),
            n,
            at,
        })
        .collect()
}

/// Whether a palette cut from every `step`-th pixel (about [`SAMPLE`] of
/// them) reaches `max_mse` on that sample. A palette cut for the sample
/// fits it about as well as the whole image's would, so a miss is taken
/// as a miss; it is a heuristic, as the cut is greedy.
fn sample_fits(keys: &[u32], comps: usize, max_mse: f64) -> bool {
    let step = keys.len().div_ceil(SAMPLE).max(1);
    let mut sample: Vec<u32> = keys.iter().step_by(step).copied().collect();
    radix_sort(&mut sample, comps);
    let distinct = histogram(&sample);
    if distinct.len() <= MAX_COLOURS {
        return true;
    }
    let samples = (sample.len().saturating_mul(comps)) as f64;
    cut(items_of(&distinct), comps).is_some_and(|(_, _, error)| error as f64 <= max_mse * samples)
}

/// Sums over a run of items: weight, per-channel sums and sums of squares.
#[derive(Clone, Copy, Default)]
struct Sums {
    n: f64,
    s: [f64; 4],
    q: [f64; 4],
}

impl Sums {
    fn add(&mut self, it: &Item) {
        let n = f64::from(it.n);
        self.n += n;
        for ((s, q), &c) in self.s.iter_mut().zip(&mut self.q).zip(&it.c) {
            let c = f64::from(c);
            *s += n * c;
            *q += n * c * c;
        }
    }

    fn plus(&mut self, o: &Sums) {
        self.n += o.n;
        for (a, b) in self.s.iter_mut().zip(&o.s) {
            *a += b;
        }
        for (a, b) in self.q.iter_mut().zip(&o.q) {
            *a += b;
        }
    }

    fn of(items: &[Item]) -> Sums {
        let mut s = Sums::default();
        for it in items {
            s.add(it);
        }
        s
    }

    fn minus(&self, o: &Sums) -> Sums {
        let mut r = *self;
        r.n -= o.n;
        for (a, b) in r.s.iter_mut().zip(&o.s) {
            *a -= b;
        }
        for (a, b) in r.q.iter_mut().zip(&o.q) {
            *a -= b;
        }
        r
    }

    /// Squared error of the run against its mean, per channel.
    fn var(&self, k: usize) -> f64 {
        match (self.s.get(k), self.q.get(k)) {
            (Some(&s), Some(&q)) if self.n > 0.0 => (q - s * s / self.n).max(0.0),
            _ => 0.0,
        }
    }

    fn sse(&self, comps: usize) -> f64 {
        (0..comps).map(|k| self.var(k)).sum()
    }
}

/// A run `lo..hi` of the items, its sums and squared error.
struct Bx {
    lo: usize,
    hi: usize,
    sse: f64,
    sums: Sums,
}

/// Split the colours into at most 256 boxes, always splitting the box with
/// the largest squared error, along its channel of largest variance,
/// between the two values that leave the least error on both sides. Returns the lookup
/// table, each colour's index (by `at`) and the exact total squared error
/// of mapping every pixel to its box's rounded mean.
fn cut(mut items: Vec<Item>, comps: usize) -> Option<(Vec<u8>, Vec<u8>, u64)> {
    let all = Sums::of(&items);
    let mut boxes = vec![Bx {
        lo: 0,
        hi: items.len(),
        sse: all.sse(comps),
        sums: all,
    }];
    while boxes.len() < MAX_COLOURS {
        // The first box with the largest error, if any can be split.
        let mut pick: Option<usize> = None;
        for (i, b) in boxes.iter().enumerate() {
            let better = match pick.and_then(|p| boxes.get(p)) {
                Some(p) => b.sse > p.sse,
                None => true,
            };
            if b.hi.saturating_sub(b.lo) > 1 && b.sse > 0.0 && better {
                pick = Some(i);
            }
        }
        let Some(i) = pick else { break };
        let (lo, hi, total) = {
            let b = boxes.get(i)?;
            (b.lo, b.hi, b.sums)
        };
        let run = items.get_mut(lo..hi)?;
        let mut axis = 0;
        for k in 1..comps {
            if total.var(k) > total.var(axis) {
                axis = k;
            }
        }
        // The run's sums by value along the axis; the split is between
        // two values, so each split costs one pass and 256 steps.
        let mut bins = [Sums::default(); 256];
        for it in run.iter() {
            if let Some(b) = it.c.get(axis).and_then(|&v| bins.get_mut(usize::from(v))) {
                b.add(it);
            }
        }
        let mut left = Sums::default();
        let mut best: Option<(f64, u8, Sums)> = None;
        for (v, bin) in (0u8..=254).zip(&bins) {
            if bin.n == 0.0 {
                continue;
            }
            left.plus(bin);
            if left.n >= total.n {
                break;
            }
            let e = left.sse(comps) + total.minus(&left).sse(comps);
            if best.is_none_or(|(b, ..)| e < b) {
                best = Some((e, v, left));
            }
        }
        let (_, cut_at, left) = best?;
        // Values up to `cut_at` first, in place.
        let below = |it: &Item| it.c.get(axis).is_some_and(|&v| v <= cut_at);
        let mut mid = 0usize;
        for j in 0..run.len() {
            if run.get(j).is_some_and(below) {
                run.swap(mid, j);
                mid = mid.saturating_add(1);
            }
        }
        let right = total.minus(&left);
        let mid = lo.checked_add(mid)?;
        *boxes.get_mut(i)? = Bx {
            lo,
            hi: mid,
            sse: left.sse(comps),
            sums: left,
        };
        boxes.push(Bx {
            lo: mid,
            hi,
            sse: right.sse(comps),
            sums: right,
        });
    }
    let mut lookup = Vec::with_capacity(boxes.len().saturating_mul(comps));
    let mut of = vec![0u8; items.len()];
    let mut error = 0u64;
    for (i, b) in boxes.iter().enumerate() {
        let run = items.get(b.lo..b.hi)?;
        let sums = Sums::of(run);
        let mut mean = [0u8; 4];
        for (k, m) in mean.iter_mut().enumerate().take(comps) {
            let s = sums.s.get(k).copied().unwrap_or(0.0);
            *m = (s / sums.n).round().clamp(0.0, 255.0) as u8;
        }
        lookup.extend_from_slice(mean.get(..comps)?);
        let index = u8::try_from(i).ok()?;
        for it in run {
            *of.get_mut(usize::try_from(it.at).ok()?)? = index;
            let mut d = 0u64;
            for (&c, &m) in it.c.iter().zip(&mean).take(comps) {
                let e = u64::from(c.abs_diff(m));
                d = d.saturating_add(e.saturating_mul(e));
            }
            error = error.saturating_add(d.saturating_mul(u64::from(it.n)));
        }
    }
    Some((lookup, of, error))
}

/// Indices (one per pixel, each below `1 << bpc`) packed `bpc` bits each,
/// rows of `w` byte-aligned, first pixel in the high bits.
fn pack_rows(ix: &[u32], w: usize, bpc: usize) -> Option<Vec<u8>> {
    if bpc == 8 {
        return Some(ix.iter().map(|&i| i as u8).collect());
    }
    let stride = w.checked_mul(bpc)?.div_ceil(8);
    let rows = ix.len().checked_div(w)?;
    let mut out = vec![0u8; stride.checked_mul(rows)?];
    for (src, dst) in ix.chunks_exact(w).zip(out.chunks_exact_mut(stride.max(1))) {
        for (x, &i) in src.iter().enumerate() {
            let bit = x.checked_mul(bpc)?;
            let shift = 8usize.checked_sub(bpc)?.checked_sub(bit % 8)?;
            *dst.get_mut(bit / 8)? |= (i as u8) << shift;
        }
    }
    Some(out)
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn unpack_rows(data: &[u8], w: usize, h: usize, bpc: usize) -> Vec<u8> {
        let stride = (w * bpc).div_ceil(8);
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let bit = x * bpc;
                let b = data[y * stride + bit / 8];
                out.push((b >> (8 - bpc - bit % 8)) & ((1u16 << bpc) - 1) as u8);
            }
        }
        out
    }

    fn expand(r: &Reduced, w: usize, h: usize, comps: usize) -> Vec<u8> {
        unpack_rows(&r.indices, w, h, r.bpc)
            .iter()
            .flat_map(|&i| r.lookup[usize::from(i) * comps..][..comps].to_vec())
            .collect()
    }

    fn mse(a: &[u8], b: &[u8]) -> f64 {
        a.iter()
            .zip(b)
            .map(|(&x, &y)| f64::from(x.abs_diff(y)).powi(2))
            .sum::<f64>()
            / a.len() as f64
    }

    #[test]
    fn few_colours_are_kept_exactly_at_the_fewest_bits() {
        for (colours, bpc) in [
            (2usize, 1usize),
            (3, 2),
            (4, 2),
            (9, 4),
            (16, 4),
            (17, 8),
            (256, 8),
        ] {
            let (w, h) = (37, 11);
            let px: Vec<u8> = (0..w * h)
                .flat_map(|i| {
                    let c = (i * 7 % colours) as u8;
                    [c, c.wrapping_mul(3), 255 - c]
                })
                .collect();
            let r = reduce(&px, w, h, 3, 0.0).unwrap();
            assert_eq!(r.bpc, bpc, "{colours} colours");
            assert_eq!(r.lookup.len(), colours * 3);
            assert_eq!(expand(&r, w, h, 3), px, "{colours} colours");
        }
    }

    #[test]
    fn exact_works_for_gray_and_cmyk() {
        let (w, h) = (9, 5);
        let gray: Vec<u8> = (0..w * h).map(|i| (i % 5 * 60) as u8).collect();
        let r = reduce(&gray, w, h, 1, 0.0).unwrap();
        assert_eq!((r.bpc, r.lookup.len()), (4, 5));
        assert_eq!(expand(&r, w, h, 1), gray);
        let cmyk: Vec<u8> = (0..w * h)
            .flat_map(|i| [(i % 3) as u8 * 100, 0, 9, (i % 2) as u8])
            .collect();
        let r = reduce(&cmyk, w, h, 4, 0.0).unwrap();
        assert_eq!((r.bpc, r.lookup.len()), (4, 24));
        assert_eq!(expand(&r, w, h, 4), cmyk);
    }

    #[test]
    fn many_colours_are_cut_within_the_target_or_refused() {
        // A gradient in five bands: over a thousand colours, easy to cut.
        // (A full two-axis gradient isn't: 51,000 colours in 256 boxes of
        // about 16 × 16 levels leave a mean squared error near 14.)
        let (w, h) = (300, 200);
        let px: Vec<u8> = (0..h)
            .flat_map(|y| (0..w).flat_map(move |x| [(x * 255 / w) as u8, (y / 40 * 50) as u8, 128]))
            .collect();
        assert!(reduce(&px, w, h, 3, 0.0).is_none(), "not exact");
        let r = reduce(&px, w, h, 3, 6.5).unwrap(); // 40 dB
        assert_eq!(r.bpc, 8);
        assert!(r.lookup.len() <= 256 * 3);
        let e = mse(&expand(&r, w, h, 3), &px);
        assert!(e <= 6.5, "mse {e}");
        // Noise can't be cut to 256 colours at 40 dB.
        let mut s = 1u32;
        let noise: Vec<u8> = (0..w * h * 3)
            .map(|_| {
                s = s.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (s >> 16) as u8
            })
            .collect();
        assert!(reduce(&noise, w, h, 3, 6.5).is_none());
        // ...but can to a loose enough target, and the error is measured.
        let r = reduce(&noise, w, h, 3, 1000.0).unwrap();
        assert!(mse(&expand(&r, w, h, 3), &noise) <= 1000.0);
    }

    #[test]
    fn reduction_is_deterministic_and_safe_on_short_input() {
        let (w, h) = (64, 64);
        let px: Vec<u8> = (0..w * h * 3)
            .map(|i| ((i * 31) ^ (i >> 7)) as u8)
            .collect();
        assert_eq!(reduce(&px, w, h, 3, 400.0), reduce(&px, w, h, 3, 400.0));
        assert!(reduce(&px[..10], w, h, 3, 400.0).is_none());
        assert!(reduce(&px, 0, h, 3, 400.0).is_none());
        assert!(reduce(&px, w, h, 5, 400.0).is_none());
    }

    #[test]
    fn radix_sort_sorts() {
        for comps in 1..=4 {
            let mut s = 7u32;
            let mut keys: Vec<u32> = (0..5000)
                .map(|_| {
                    s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let mut b = s.to_be_bytes();
                    b[comps..].fill(0);
                    u32::from_be_bytes(b)
                })
                .collect();
            let mut want = keys.clone();
            want.sort_unstable();
            radix_sort(&mut keys, comps);
            assert_eq!(keys, want);
        }
    }
}
