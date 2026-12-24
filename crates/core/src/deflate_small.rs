//! zlib encoder for small inputs: LZ77 with hash chains, then one block
//! coded with whichever is smallest of a dynamic Huffman code, the fixed
//! code, or no compression (RFC 1950, RFC 1951).
//!
//! `miniz_oxide` clears a few hundred KiB of tables before every stream,
//! which costs more than compressing a few KiB. The object streams and
//! xref streams a save writes are mostly that small (a split writes two per
//! piece). Tables here are sized to the input, so setup is nearly free.

/// Largest input this encoder takes; distances must stay within 32 KiB.
pub const MAX_INPUT: usize = 32 * 1024;

const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
const MAX_CHAIN: usize = 24;
const LAZY_BELOW: usize = 32;

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

struct Bits {
    out: Vec<u8>,
    buf: u64,
    n: u32,
}

impl Bits {
    #[inline]
    fn put(&mut self, v: u32, len: u32) {
        self.buf |= u64::from(v) << self.n;
        self.n = self.n.wrapping_add(len);
        if self.n >= 32 {
            self.out.extend_from_slice(&(self.buf as u32).to_le_bytes());
            self.buf >>= 32;
            self.n = self.n.wrapping_sub(32);
        }
    }

    /// Huffman codes are defined MSB-first; the bit stream is LSB-first.
    #[inline]
    fn code(&mut self, code: u32, len: u32) {
        self.put(code.reverse_bits() >> 32u32.wrapping_sub(len), len);
    }

    fn flush(&mut self) {
        while self.n >= 8 {
            self.out.push(self.buf as u8);
            self.buf >>= 8;
            self.n = self.n.wrapping_sub(8);
        }
        if self.n > 0 {
            self.out.push(self.buf as u8);
        }
        self.buf = 0;
        self.n = 0;
    }
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a = a.wrapping_add(u32::from(x));
            b = b.wrapping_add(a);
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

/// Table sizes: the largest hash table, and one chain link per input byte.
const HEAD_LEN: usize = 1 << 14;
const PREV_LEN: usize = MAX_INPUT;

/// Entry `i` of a table whose size is a power of two: the index is masked,
/// so there is nothing to check.
#[inline]
fn at<T: Copy + Default, const N: usize>(t: &[T; N], i: usize) -> T {
    t.get(i & N.wrapping_sub(1)).copied().unwrap_or_default()
}

/// Reusable scratch tables for [`tokenize`], avoiding per-stream allocations.
/// Fixed sizes, so masked indices need no bounds checks.
struct Scratch {
    head: Box<[u16; HEAD_LEN]>,
    prev: Box<[u16; PREV_LEN]>,
    toks: Vec<Token>,
}

impl Default for Scratch {
    fn default() -> Self {
        // Through `Vec`, not the stack.
        fn table<const N: usize>() -> Box<[u16; N]> {
            vec![0u16; N]
                .into_boxed_slice()
                .try_into()
                .unwrap_or_else(|_| Box::new([0; N]))
        }
        Scratch {
            head: table(),
            prev: table(),
            toks: Vec::new(),
        }
    }
}

thread_local! {
    static SCRATCH: std::cell::RefCell<Scratch> = std::cell::RefCell::new(Scratch::default());
}

struct Matcher<'a> {
    data: &'a [u8],
    /// Shift that leaves a hash of the wanted table size.
    shift: u32,
    /// Most recent position + 1 for each hash (0 = none).
    head: &'a mut [u16; HEAD_LEN],
    /// Previous position + 1 with the same hash.
    prev: &'a mut [u16; PREV_LEN],
}

impl Matcher<'_> {
    #[inline]
    fn hash3(&self, b: [u8; 3]) -> usize {
        let v = u32::from_le_bytes([b[0], b[1], b[2], 0]);
        (v.wrapping_mul(0x9E37_79B1) >> self.shift) as usize
    }

    /// Hash of the three bytes at `i`; none within two bytes of the end.
    #[inline]
    fn hash(&self, i: usize) -> Option<usize> {
        let b = self.data.get(i..)?.first_chunk::<3>()?;
        Some(self.hash3(*b))
    }

    #[inline]
    fn link(&mut self, i: usize, h: usize) {
        // Masked to the fixed table sizes, so both are always there.
        if let (Some(slot), Some(p)) = (
            self.head.get_mut(h & (HEAD_LEN - 1)),
            self.prev.get_mut(i & (PREV_LEN - 1)),
        ) {
            *p = *slot;
            *slot = i.wrapping_add(1) as u16;
        }
    }

    #[inline]
    fn insert_at(&mut self, i: usize, h: Option<usize>) {
        if let Some(h) = h {
            self.link(i, h);
        }
    }

    /// Insert positions `from..to` in order.
    #[inline]
    fn insert_run(&mut self, from: usize, to: usize) {
        let data = self.data;
        let span = data.get(from..to.saturating_add(2).min(data.len()));
        let Some((&[b0, b1], rest)) = span.and_then(<[u8]>::split_first_chunk) else {
            return;
        };
        // The three bytes roll through `v`.
        let mut v = u32::from(b0) | u32::from(b1) << 8;
        let mut i = from;
        for &c in rest {
            v |= u32::from(c) << 16;
            let h = (v.wrapping_mul(0x9E37_79B1) >> self.shift) as usize;
            self.link(i, h);
            i = i.wrapping_add(1);
            v >>= 8;
        }
    }

    /// Longest earlier match for position `i` with precomputed hash `h`
    /// (inserted already excluded); `(0, 0)` without one of at least
    /// `MIN_MATCH`. Of equally long matches the nearest wins.
    fn longest_at(&self, i: usize, h: Option<usize>) -> (usize, usize) {
        let Some(h) = h else {
            return (0, 0);
        };
        let data = self.data;
        let rest = data.get(i..).unwrap_or_default();
        let rest = rest.get(..MAX_MATCH).unwrap_or(rest);
        // The length to beat: anything shorter than a match is no match.
        let mut best = MIN_MATCH - 1;
        let mut dist = 0usize;
        let Some(&(mut probe)) = rest.get(best) else {
            return (0, 0);
        };
        let prev: &[u16; PREV_LEN] = self.prev;
        let mut cand = usize::from(at(self.head, h));
        // The data from the byte that would extend the best match on.
        let mut ahead = data.get(best..).unwrap_or_default();
        for _ in 0..MAX_CHAIN {
            let Some(p) = cand.checked_sub(1) else {
                break;
            };
            // Quick reject on that byte.
            if ahead.get(p) == Some(&probe) {
                let len = match_len(data.get(p..).unwrap_or_default(), rest);
                if len > best {
                    best = len;
                    dist = i.wrapping_sub(p);
                    let Some(&next) = rest.get(len) else {
                        break;
                    };
                    probe = next;
                    ahead = data.get(best..).unwrap_or_default();
                }
            }
            cand = usize::from(at(prev, p));
        }
        if dist == 0 { (0, 0) } else { (best, dist) }
    }
}

/// Common-prefix length of `a` and `b`, up to the shorter, comparing 8 bytes
/// at a time.
#[inline]
fn match_len(a: &[u8], b: &[u8]) -> usize {
    let mut len = 0usize;
    for (ca, cb) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0) {
        let diff = u64::from_le_bytes(*ca) ^ u64::from_le_bytes(*cb);
        if diff != 0 {
            return len.wrapping_add((diff.trailing_zeros() >> 3) as usize);
        }
        len = len.wrapping_add(8);
    }
    let tail = a
        .get(len..)
        .unwrap_or_default()
        .iter()
        .zip(b.get(len..).unwrap_or_default())
        .take_while(|(x, y)| x == y)
        .count();
    len.wrapping_add(tail)
}

/// One LZ77 token: a literal (`dist == 0`) or a match.
#[derive(Clone, Copy)]
struct Token {
    len_or_lit: u16,
    dist: u16,
}

fn tokenize_into(data: &[u8], scratch: &mut Scratch) {
    let n = data.len();
    let bits = (usize::BITS.wrapping_sub(n.leading_zeros())).clamp(8, 14);
    if let Some(h) = scratch.head.get_mut(..1usize << bits) {
        h.fill(0);
    }
    scratch.toks.clear();
    let mut m = Matcher {
        data,
        shift: 32u32.wrapping_sub(bits),
        head: &mut scratch.head,
        prev: &mut scratch.prev,
    };
    let lit = |i: usize| Token {
        len_or_lit: u16::from(data.get(i).copied().unwrap_or(0)),
        dist: 0,
    };
    let toks = &mut scratch.toks;
    let mut i = 0usize;
    while i < n {
        let h = m.hash(i);
        let (mut len, mut dist) = m.longest_at(i, h);
        m.insert_at(i, h);
        if len > 0 && len < LAZY_BELOW {
            let next = i.wrapping_add(1);
            let h2 = m.hash(next);
            let (len2, dist2) = m.longest_at(next, h2);
            if len2 > len {
                toks.push(lit(i));
                i = next;
                m.insert_at(i, h2);
                (len, dist) = (len2, dist2);
            }
        }
        if len == 0 {
            toks.push(lit(i));
            i = i.wrapping_add(1);
        } else {
            toks.push(Token {
                len_or_lit: len as u16,
                dist: dist as u16,
            });
            m.insert_run(i.wrapping_add(1), i.wrapping_add(len));
            i = i.wrapping_add(len);
        }
    }
}

// Compile-time O(1) lookup tables for RFC 1951 length and distance codes.
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
const LEN_IDX: [u8; 259] = {
    let mut t = [0u8; 259];
    let mut len = 3usize;
    let mut code = 0usize;
    while len <= 258 {
        while code + 1 < LEN_BASE.len() && LEN_BASE[code + 1] as usize <= len {
            code += 1;
        }
        t[len] = code as u8;
        len += 1;
    }
    t
};

#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
const DIST_IDX_LOW: [u8; 513] = {
    let mut t = [0u8; 513];
    let mut d = 1usize;
    let mut code = 0usize;
    while d <= 512 {
        while code + 1 < DIST_BASE.len() && DIST_BASE[code + 1] as usize <= d {
            code += 1;
        }
        t[d] = code as u8;
        d += 1;
    }
    t
};

#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
const DIST_IDX_HIGH: [u8; 256] = {
    let mut t = [0u8; 256];
    let mut k = 0usize;
    let mut code = 0usize;
    while k < 256 {
        let d = (k << 7) + 1;
        while code + 1 < DIST_BASE.len() && DIST_BASE[code + 1] as usize <= d {
            code += 1;
        }
        t[k] = code as u8;
        k += 1;
    }
    t
};

#[inline]
fn len_index(len: usize) -> usize {
    usize::from(LEN_IDX.get(len).copied().unwrap_or(28))
}

#[inline]
fn dist_index(dist: usize) -> usize {
    if dist <= 512 {
        usize::from(DIST_IDX_LOW.get(dist).copied().unwrap_or(0))
    } else {
        usize::from(
            DIST_IDX_HIGH
                .get(dist.saturating_sub(1) >> 7)
                .copied()
                .unwrap_or(29),
        )
    }
}

/// Huffman code lengths for `freq`, limited to `limit` bits.
fn code_lengths(freq: &[u32], limit: u8) -> Vec<u8> {
    use std::cmp::Reverse;
    let mut lens = vec![0u8; freq.len()];
    let used: Vec<usize> = (0..freq.len())
        .filter(|&s| freq.get(s).is_some_and(|&f| f > 0))
        .collect();
    if used.len() <= 1 {
        // One symbol still needs a 1-bit code; add a second so the code is
        // complete (some decoders reject incomplete codes).
        let first = used.first().copied().unwrap_or(0);
        let second = if first == 0 { 1 } else { 0 };
        for s in [first, second] {
            if let Some(l) = lens.get_mut(s) {
                *l = 1;
            }
        }
        return lens;
    }
    // Two-queue Huffman construction: leaves sorted by weight, internal
    // nodes created in non-decreasing weight order. Node k < m is a leaf.
    let m = used.len();
    let weight_of =
        |k: usize| u64::from(used.get(k).and_then(|&s| freq.get(s)).copied().unwrap_or(0));
    // By weight, then symbol (the crate's shared sort; weights are counts,
    // exact in an f64).
    #[allow(clippy::cast_precision_loss)]
    let keys: Vec<f64> = (0..m).map(|k| weight_of(k) as f64).collect();
    let order = crate::sortkey::order_of(&keys);
    let mut parent: Vec<usize> = vec![usize::MAX; m.saturating_mul(2).saturating_sub(1)];
    let mut weight: Vec<u64> = vec![0; parent.len()];
    for k in 0..m {
        if let Some(w) = weight.get_mut(k) {
            *w = weight_of(k);
        }
    }
    let (mut li, mut ni, mut next) = (0usize, m, m);
    let take = |li: &mut usize, ni: &mut usize, next: usize, weight: &[u64]| -> usize {
        let leaf = order.get(*li).copied();
        let leaf_w = leaf.and_then(|k| weight.get(k)).copied();
        let node_w = (*ni < next).then(|| weight.get(*ni).copied().unwrap_or(0));
        match (leaf_w, node_w) {
            (Some(lw), Some(nw)) if nw < lw => {
                *ni = ni.wrapping_add(1);
                ni.wrapping_sub(1)
            }
            (Some(_), _) => {
                *li = li.wrapping_add(1);
                leaf.unwrap_or(0)
            }
            _ => {
                *ni = ni.wrapping_add(1);
                ni.wrapping_sub(1)
            }
        }
    };
    while next < parent.len() {
        let a = take(&mut li, &mut ni, next, &weight);
        let b = take(&mut li, &mut ni, next, &weight);
        let w = weight
            .get(a)
            .copied()
            .unwrap_or(0)
            .saturating_add(weight.get(b).copied().unwrap_or(0));
        if let Some(x) = weight.get_mut(next) {
            *x = w;
        }
        if let Some(p) = parent.get_mut(a) {
            *p = next;
        }
        if let Some(p) = parent.get_mut(b) {
            *p = next;
        }
        next = next.wrapping_add(1);
    }
    // Depth of every node, root last: walk from the top down.
    let mut depth = vec![0u32; parent.len()];
    for k in (0..parent.len()).rev() {
        let p = parent.get(k).copied().unwrap_or(usize::MAX);
        let d = depth.get(p).map_or(0, |&d| d.saturating_add(1));
        if let Some(x) = depth.get_mut(k) {
            *x = d;
        }
    }
    for (k, &s) in used.iter().enumerate() {
        let d = depth
            .get(k)
            .copied()
            .unwrap_or(1)
            .clamp(1, u32::from(limit));
        if let Some(l) = lens.get_mut(s) {
            *l = d as u8;
        }
    }
    // Clamping can overfill the code space; lengthen codes until it fits.
    let full = 1u64 << limit;
    let kraft = |lens: &[u8]| -> u64 {
        lens.iter()
            .filter(|&&l| l > 0)
            .map(|&l| 1u64 << (limit.wrapping_sub(l)))
            .sum()
    };
    let mut k = kraft(&lens);
    while k > full {
        // Lengthen the longest code that is still below the limit.
        let Some(s) = (0..lens.len())
            .filter(|&s| lens.get(s).is_some_and(|&l| l > 0 && l < limit))
            .max_by_key(|&s| (lens.get(s).copied().unwrap_or(0), Reverse(s)))
        else {
            break;
        };
        if let Some(l) = lens.get_mut(s) {
            k = k.saturating_sub(1u64 << (limit.wrapping_sub(*l).wrapping_sub(1)));
            *l = l.wrapping_add(1);
        }
    }
    // Lengthening can leave the code incomplete, which zlib rejects
    // ("invalid code lengths set"). Every Kraft term is a multiple of the
    // longest code's term, so shortening a longest code fills the slack
    // exactly, one step at a time; take the most frequent one.
    while k < full {
        let Some(s) = (0..lens.len())
            .filter(|&s| lens.get(s).is_some_and(|&l| l > 1))
            .max_by_key(|&s| {
                (
                    lens.get(s).copied().unwrap_or(0),
                    freq.get(s).copied().unwrap_or(0),
                    Reverse(s),
                )
            })
        else {
            break;
        };
        if let Some(l) = lens.get_mut(s) {
            *l = l.wrapping_sub(1);
            k = k.saturating_add(1u64 << (limit.wrapping_sub(*l).wrapping_sub(1)));
        }
    }
    lens
}

/// Canonical codes for `lens` (RFC 1951 §3.2.2).
fn canonical(lens: &[u8]) -> Vec<u32> {
    let mut count = [0u32; 16];
    for &l in lens {
        if let Some(c) = count.get_mut(usize::from(l)) {
            *c = c.wrapping_add(1);
        }
    }
    count[0] = 0;
    let mut next = [0u32; 16];
    let mut code = 0u32;
    for b in 1usize..16 {
        code = code.wrapping_add(count.get(b.wrapping_sub(1)).copied().unwrap_or(0)) << 1;
        if let Some(x) = next.get_mut(b) {
            *x = code;
        }
    }
    lens.iter()
        .map(|&l| {
            if l == 0 {
                return 0;
            }
            let slot = next.get_mut(usize::from(l));
            slot.map_or(0, |x| {
                let c = *x;
                *x = x.wrapping_add(1);
                c
            })
        })
        .collect()
}

/// Run-length coded code lengths: (symbol 0..=18, extra bits value).
fn rle_lengths(lens: &[u8]) -> Vec<(u8, u8)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while let Some(&v) = lens.get(i) {
        let run = lens
            .get(i..)
            .unwrap_or_default()
            .iter()
            .take_while(|&&x| x == v)
            .count();
        let mut left = run;
        if v == 0 {
            while left >= 11 {
                let r = left.min(138);
                out.push((18, r.saturating_sub(11) as u8));
                left = left.saturating_sub(r);
            }
            if left >= 3 {
                out.push((17, left.saturating_sub(3) as u8));
                left = 0;
            }
        } else {
            out.push((v, 0));
            left = left.saturating_sub(1);
            while left >= 3 {
                let r = left.min(6);
                out.push((16, r.saturating_sub(3) as u8));
                left = left.saturating_sub(r);
            }
        }
        for _ in 0..left {
            out.push((v, 0));
        }
        i = i.wrapping_add(run);
    }
    out
}

const CL_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

fn cl_extra(sym: u8) -> u32 {
    match sym {
        16 => 2,
        17 => 3,
        18 => 7,
        _ => 0,
    }
}

/// Bits a block needs with the given lit/len and distance lengths
/// (excluding any header).
fn body_bits(lit_freq: &[u32], dist_freq: &[u32], ll: &[u8], dl: &[u8]) -> u64 {
    let mut bits = 0u64;
    for (s, (&f, &l)) in lit_freq.iter().zip(ll).enumerate() {
        let extra = s
            .checked_sub(257)
            .and_then(|k| LEN_EXTRA.get(k))
            .copied()
            .unwrap_or(0);
        bits = bits.saturating_add(
            u64::from(f).saturating_mul(u64::from(l).saturating_add(u64::from(extra))),
        );
    }
    for (s, (&f, &l)) in dist_freq.iter().zip(dl).enumerate() {
        let extra = DIST_EXTRA.get(s).copied().unwrap_or(0);
        bits = bits.saturating_add(
            u64::from(f).saturating_mul(u64::from(l).saturating_add(u64::from(extra))),
        );
    }
    bits
}

/// Each symbol's code as it goes into the stream (Huffman codes are defined
/// MSB-first, the bit stream is LSB-first), with its length above bit 16.
/// `N` is a power of two, so indices are masked, not checked.
fn packed<const N: usize>(lens: &[u8], codes: &[u32]) -> [u32; N] {
    let mut t = [0u32; N];
    for ((x, &l), &c) in t.iter_mut().zip(lens).zip(codes) {
        let l = u32::from(l);
        let rev = c.reverse_bits().checked_shr(32u32.wrapping_sub(l));
        *x = rev.unwrap_or(0) | l << 16;
    }
    t
}

fn emit_tokens(w: &mut Bits, toks: &[Token], ll: &[u8], lc: &[u32], dl: &[u8], dc: &[u32]) {
    let lit: [u32; 512] = packed(ll, lc);
    let far: [u32; 32] = packed(dl, dc);
    // A symbol with its extra bits, in one piece (at most 28 bits).
    let sym = |w: &mut Bits, e: u32, extra: u32, extra_len: u8| {
        let l = e >> 16;
        w.put(
            (e & 0xffff) | extra << (l & 31),
            l.wrapping_add(u32::from(extra_len)),
        );
    };
    for t in toks {
        if t.dist == 0 {
            sym(w, at(&lit, usize::from(t.len_or_lit)), 0, 0);
            continue;
        }
        let (len, dist) = (usize::from(t.len_or_lit), usize::from(t.dist));
        let li = len_index(len);
        let base = LEN_BASE.get(li).copied().unwrap_or(3);
        sym(
            w,
            at(&lit, li.wrapping_add(257)),
            len.wrapping_sub(usize::from(base)) as u32,
            LEN_EXTRA.get(li).copied().unwrap_or(0),
        );
        let di = dist_index(dist);
        let base = DIST_BASE.get(di).copied().unwrap_or(1);
        sym(
            w,
            at(&far, di),
            dist.wrapping_sub(usize::from(base)) as u32,
            DIST_EXTRA.get(di).copied().unwrap_or(0),
        );
    }
    sym(w, at(&lit, 256), 0, 0);
}

/// Fixed code lengths (RFC 1951 §3.2.6) and their canonical codes.
// Evaluated at compile time: a bad index fails the build, never panics.
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
const FIXED_LL: [u8; 288] = {
    let mut l = [8u8; 288];
    let mut s = 144;
    while s < 288 {
        l[s] = if s < 256 {
            9
        } else if s < 280 {
            7
        } else {
            8
        };
        s += 1;
    }
    l
};
// Evaluated at compile time: a bad index fails the build, never panics.
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
const FIXED_LC: [u32; 288] = {
    let mut c = [0u32; 288];
    let mut s = 0;
    while s < 288 {
        c[s] = if s < 144 {
            0x30 + s as u32
        } else if s < 256 {
            0x190 + (s as u32 - 144)
        } else if s < 280 {
            s as u32 - 256
        } else {
            0xC0 + (s as u32 - 280)
        };
        s += 1;
    }
    c
};
const FIXED_DL: [u8; 30] = [5; 30];
// Evaluated at compile time: a bad index fails the build, never panics.
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
const FIXED_DC: [u32; 30] = {
    let mut c = [0u32; 30];
    let mut s = 0;
    while s < 30 {
        c[s] = s as u32;
        s += 1;
    }
    c
};

/// A dynamic block's code-length tables (RFC 1951 §3.2.7).
struct DynTables {
    hlit: usize,
    hdist: usize,
    hclen: usize,
    cl: Vec<u8>,
    rle: Vec<(u8, u8)>,
}

impl DynTables {
    fn new(ll: &[u8], dl: &[u8]) -> Self {
        let hlit = ll
            .iter()
            .rposition(|&l| l > 0)
            .map_or(257, |p| p.saturating_add(1))
            .max(257);
        let hdist = dl
            .iter()
            .rposition(|&l| l > 0)
            .map_or(1, |p| p.saturating_add(1))
            .max(1);
        let mut all = ll.get(..hlit).unwrap_or_default().to_vec();
        all.extend_from_slice(dl.get(..hdist).unwrap_or_default());
        let rle = rle_lengths(&all);
        let mut cl_freq = vec![0u32; 19];
        for &(s, _) in &rle {
            if let Some(f) = cl_freq.get_mut(usize::from(s)) {
                *f = f.wrapping_add(1);
            }
        }
        let cl = code_lengths(&cl_freq, 7);
        let hclen = CL_ORDER
            .iter()
            .rposition(|&s| cl.get(s).is_some_and(|&l| l > 0))
            .map_or(4, |p| p.saturating_add(1))
            .max(4);
        Self {
            hlit,
            hdist,
            hclen,
            cl,
            rle,
        }
    }

    /// Bits the tables take after the 3-bit block header.
    fn bits(&self) -> u64 {
        let rle_bits: u64 = self
            .rle
            .iter()
            .map(|&(s, _)| {
                u64::from(self.cl.get(usize::from(s)).copied().unwrap_or(0))
                    .saturating_add(u64::from(cl_extra(s)))
            })
            .fold(0, u64::saturating_add);
        (self.hclen as u64)
            .saturating_mul(3)
            .saturating_add(14)
            .saturating_add(rle_bits)
    }

    fn write(&self, w: &mut Bits) {
        w.put(self.hlit.saturating_sub(257) as u32, 5);
        w.put(self.hdist.saturating_sub(1) as u32, 5);
        w.put(self.hclen.saturating_sub(4) as u32, 4);
        for &s in CL_ORDER.get(..self.hclen).unwrap_or_default() {
            w.put(u32::from(self.cl.get(s).copied().unwrap_or(0)), 3);
        }
        let cc = canonical(&self.cl);
        for &(s, e) in &self.rle {
            let su = usize::from(s);
            w.code(
                cc.get(su).copied().unwrap_or(0),
                u32::from(self.cl.get(su).copied().unwrap_or(0)),
            );
            let eb = cl_extra(s);
            if eb > 0 {
                w.put(u32::from(e), eb);
            }
        }
    }
}

/// zlib-compress `data` (at most [`MAX_INPUT`] bytes) as one deflate block.
pub fn deflate_zlib(data: &[u8]) -> Vec<u8> {
    let n = data.len().min(MAX_INPUT);
    let data = data.get(..n).unwrap_or_default();
    SCRATCH.with(|cell| match cell.try_borrow_mut() {
        Ok(mut scratch) => {
            tokenize_into(data, &mut scratch);
            finish_deflate(data, &scratch.toks)
        }
        Err(_) => {
            let mut scratch = Scratch::default();
            tokenize_into(data, &mut scratch);
            finish_deflate(data, &scratch.toks)
        }
    })
}

fn finish_deflate(data: &[u8], toks: &[Token]) -> Vec<u8> {
    let n = data.len();
    let mut lit_freq = [0u32; 286];
    let mut dist_freq = [0u32; 30];
    for t in toks {
        let s = if t.dist == 0 {
            usize::from(t.len_or_lit)
        } else {
            if let Some(f) = dist_freq.get_mut(dist_index(usize::from(t.dist))) {
                *f = f.wrapping_add(1);
            }
            257usize.wrapping_add(len_index(usize::from(t.len_or_lit)))
        };
        if let Some(f) = lit_freq.get_mut(s) {
            *f = f.wrapping_add(1);
        }
    }
    if let Some(f) = lit_freq.get_mut(256) {
        *f = 1;
    }

    // Dynamic code and its header.
    let ll = code_lengths(&lit_freq, 15);
    let dl = code_lengths(&dist_freq, 15);
    let tables = DynTables::new(&ll, &dl);
    let header_bits = tables.bits();
    let dyn_bits = header_bits.saturating_add(body_bits(&lit_freq, &dist_freq, &ll, &dl));
    let fixed_bits = body_bits(&lit_freq, &dist_freq, &FIXED_LL, &FIXED_DL);
    let stored_bits = (n as u64).saturating_add(5).saturating_mul(8);

    let mut w = Bits {
        out: Vec::with_capacity((n / 3).saturating_add(16)),
        buf: 0,
        n: 0,
    };
    if stored_bits <= dyn_bits.min(fixed_bits).saturating_add(3) {
        w.out.extend_from_slice(&[0x78, 0x01, 0x01]);
        let len = n as u16;
        w.out.extend_from_slice(&len.to_le_bytes());
        w.out.extend_from_slice(&(!len).to_le_bytes());
        w.out.extend_from_slice(data);
    } else {
        w.out.extend_from_slice(&[0x78, 0x9C]);
        if fixed_bits <= dyn_bits {
            w.put(0b011, 3); // BFINAL, fixed Huffman
            emit_tokens(&mut w, toks, &FIXED_LL, &FIXED_LC, &FIXED_DL, &FIXED_DC);
        } else {
            w.put(0b101, 3); // BFINAL, dynamic Huffman
            tables.write(&mut w);
            let (lc, dc) = (canonical(&ll), canonical(&dl));
            emit_tokens(&mut w, toks, &ll, &lc, &dl, &dc);
        }
        w.flush();
    }
    let mut out = w.out;
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

/// Appends to `out` the deflate blocks for `n` copies of `byte` (D183): a
/// literal, then matches at distance 1, under a dynamic code built for just
/// those symbols (about two bits per 258 bytes), then an empty stored block
/// so the next block starts on a byte. `out` must end on a byte boundary,
/// as after a sync flush; the bytes before the run are never referred to.
/// Needs `n >= 1`.
pub(crate) fn push_run_blocks(out: &mut Vec<u8>, byte: u8, n: usize) {
    let rest = n.saturating_sub(1);
    let mut full = rest / MAX_MATCH;
    let short = rest % MAX_MATCH;
    // Lengths of the matches after the 258s, and literals for what is too
    // short to match (a match is at least three bytes).
    let mut tail: Vec<usize> = Vec::new();
    let mut lits = 0usize;
    if short >= MIN_MATCH {
        tail.push(short);
    } else if short > 0 && full == 0 {
        lits = short;
    } else if short > 0 {
        // One 258 and one or two bytes: a match of 255 or 256 and one of 3.
        full = full.saturating_sub(1);
        tail.extend([
            short.saturating_add(MAX_MATCH).saturating_sub(MIN_MATCH),
            MIN_MATCH,
        ]);
    }
    let mut lit_freq = vec![0u32; 286];
    let mut dist_freq = vec![0u32; 30];
    let add = |f: &mut Vec<u32>, i: usize, k: u32| {
        if let Some(x) = f.get_mut(i) {
            *x = x.saturating_add(k);
        }
    };
    add(
        &mut lit_freq,
        usize::from(byte),
        1u32.saturating_add(lits as u32),
    );
    add(&mut lit_freq, 256, 1);
    let big = 257usize.saturating_add(len_index(MAX_MATCH));
    add(&mut lit_freq, big, u32::try_from(full).unwrap_or(u32::MAX));
    for &l in &tail {
        add(&mut lit_freq, 257usize.saturating_add(len_index(l)), 1);
    }
    let matches = full.saturating_add(tail.len());
    add(
        &mut dist_freq,
        0,
        u32::try_from(matches).unwrap_or(u32::MAX),
    );
    let ll = code_lengths(&lit_freq, 15);
    let dl = code_lengths(&dist_freq, 15);
    let (lc, dc) = (canonical(&ll), canonical(&dl));
    let mut w = Bits {
        out: std::mem::take(out),
        buf: 0,
        n: 0,
    };
    w.put(0b100, 3); // not final, dynamic Huffman
    DynTables::new(&ll, &dl).write(&mut w);
    let sym = |w: &mut Bits, s: usize| {
        w.code(
            lc.get(s).copied().unwrap_or(0),
            u32::from(ll.get(s).copied().unwrap_or(0)),
        );
    };
    let dist0 = |w: &mut Bits| {
        w.code(
            dc.first().copied().unwrap_or(0),
            u32::from(dl.first().copied().unwrap_or(0)),
        );
    };
    sym(&mut w, usize::from(byte));
    for _ in 0..full {
        sym(&mut w, big);
        dist0(&mut w);
    }
    for &l in &tail {
        let li = len_index(l);
        sym(&mut w, 257usize.saturating_add(li));
        let extra = LEN_EXTRA.get(li).copied().unwrap_or(0);
        if extra > 0 {
            let base = LEN_BASE.get(li).copied().unwrap_or(3);
            w.put(l.wrapping_sub(usize::from(base)) as u32, u32::from(extra));
        }
        dist0(&mut w);
    }
    for _ in 0..lits {
        sym(&mut w, usize::from(byte));
    }
    sym(&mut w, 256);
    w.put(0, 3); // an empty stored block, to end on a byte
    w.flush();
    w.out.extend_from_slice(&[0, 0, 0xff, 0xff]);
    *out = w.out;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(input: &[u8]) -> usize {
        let z = deflate_zlib(input);
        let back = miniz_oxide::inflate::decompress_to_vec_zlib(&z).unwrap();
        assert_eq!(back, input);
        z.len()
    }

    #[test]
    fn roundtrips() {
        roundtrip(b"");
        roundtrip(b"a");
        roundtrip(b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let text = b"12 0 13 40 << /Type /Page /Parent 3 0 R /Contents 14 0 R >>\n".repeat(400);
        let text = &text[..MAX_INPUT.min(text.len())];
        assert!(roundtrip(text) < text.len() / 10);
        let noise: Vec<u8> = (0u32..MAX_INPUT as u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        assert!(roundtrip(&noise) <= noise.len() + 11);
        let all: Vec<u8> = (0..=255u8).cycle().take(5000).collect();
        roundtrip(&all);
        // Long runs and max-length matches at the end of input.
        let mut runs = vec![0u8; 300];
        runs.extend(std::iter::repeat_n(7u8, 1000));
        runs.extend_from_slice(b"xyz");
        roundtrip(&runs);
    }

    /// The matcher written plainly: among the 24 nearest earlier positions
    /// with the same hash, the first of the longest matches.
    #[allow(clippy::arithmetic_side_effects)]
    fn plain_match(data: &[u8], chains: &[Vec<usize>], h: usize, i: usize) -> (usize, usize) {
        let mut best = (0, 0);
        for &p in chains[h].iter().rev().take(MAX_CHAIN) {
            let max = MAX_MATCH.min(data.len() - i);
            let len = (0..max).take_while(|&k| data[p + k] == data[i + k]).count();
            if len > best.0 && len >= MIN_MATCH {
                best = (len, i - p);
            }
        }
        best
    }

    /// [`tokenize_into`] with [`plain_match`]: tokens as `(length or byte,
    /// distance)`.
    #[allow(clippy::arithmetic_side_effects)]
    fn plain_tokens(data: &[u8]) -> Vec<(u16, u16)> {
        let bits = (usize::BITS - data.len().leading_zeros()).clamp(8, 14);
        let hash = |i: usize| {
            let b = data.get(i..i + 3)?;
            let v = u32::from_le_bytes([b[0], b[1], b[2], 0]);
            Some((v.wrapping_mul(0x9E37_79B1) >> (32 - bits)) as usize)
        };
        let mut chains = vec![Vec::new(); 1 << bits];
        let mut inserted = 0;
        let insert = |chains: &mut Vec<Vec<usize>>, inserted: &mut usize, end: usize| {
            while *inserted < end {
                if let Some(h) = hash(*inserted) {
                    chains[h].push(*inserted);
                }
                *inserted += 1;
            }
        };
        let find = |chains: &[Vec<usize>], i: usize| {
            hash(i).map_or((0, 0), |h| plain_match(data, chains, h, i))
        };
        let (mut toks, mut i) = (Vec::new(), 0);
        while i < data.len() {
            let (mut len, mut dist) = find(&chains, i);
            insert(&mut chains, &mut inserted, i + 1);
            if len > 0 && len < LAZY_BELOW {
                let (len2, dist2) = find(&chains, i + 1);
                if len2 > len {
                    toks.push((u16::from(data[i]), 0));
                    i += 1;
                    insert(&mut chains, &mut inserted, i + 1);
                    (len, dist) = (len2, dist2);
                }
            }
            if len == 0 {
                toks.push((u16::from(data[i]), 0));
                i += 1;
            } else {
                toks.push((len as u16, dist as u16));
                i += len;
                insert(&mut chains, &mut inserted, i);
            }
        }
        toks
    }

    /// The matcher's shortcuts change no token, on random and structured
    /// input of many sizes, one after another through the same tables.
    #[test]
    #[allow(clippy::arithmetic_side_effects)]
    fn tokens_are_the_plain_matchers() {
        let mut scratch = Scratch::default();
        let mut x = 0x2545_F491u32;
        let mut rng = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as usize
        };
        for case in 0..400 {
            let len = match case % 40 {
                0 => MAX_INPUT - case / 40,
                1 => case / 40,
                _ => rng() % 2000,
            };
            let alphabet = [2, 3, 17, 256][case % 4];
            let mut data = Vec::new();
            while data.len() < len {
                match rng() % 4 {
                    0 if !data.is_empty() => {
                        let from = rng() % data.len();
                        for k in 0..1 + rng() % 400 {
                            data.push(data[from + k]);
                        }
                    }
                    1 => data.extend_from_slice(b"<</Type/StructElem/S/TD/K[5]>>\n"),
                    2 if case % 8 < 4 => data.extend(std::iter::repeat_n(rng() as u8, rng() % 600)),
                    _ => data.push((rng() % alphabet) as u8),
                }
            }
            data.truncate(len);
            tokenize_into(&data, &mut scratch);
            let got: Vec<(u16, u16)> = scratch
                .toks
                .iter()
                .map(|t| (t.len_or_lit, t.dist))
                .collect();
            assert!(got == plain_tokens(&data), "case {case}, {len} bytes");
            roundtrip(&data);
        }
    }

    #[test]
    fn code_lengths_respect_limit() {
        // Fibonacci weights give a 30-deep unrestricted tree.
        let mut freq = vec![1u32, 1];
        while freq.len() < 30 {
            let n = freq.len();
            freq.push(freq[n - 1] + freq[n - 2]);
        }
        for limit in [7u8, 15] {
            let lens = code_lengths(&freq, limit);
            assert!(lens.iter().all(|&l| (1..=limit).contains(&l)));
            let kraft: u64 = lens.iter().map(|&l| 1u64 << (limit - l)).sum();
            // Complete, as zlib requires.
            assert_eq!(kraft, 1u64 << limit);
        }
    }

    #[test]
    fn code_lengths_are_always_complete() {
        let mut x = 0x9E37_79B9u32;
        for case in 0..2000usize {
            let n = 2 + case % 286;
            let freq: Vec<u32> = (0..n)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    // Heavy skew so the length limit is often hit.
                    if x.is_multiple_of(3) {
                        0
                    } else {
                        1 << (x % 24)
                    }
                })
                .collect();
            // Limit 7 is only used for the 19-symbol code-length alphabet.
            for limit in [7u8, 15] {
                let freq = if limit == 7 {
                    &freq[..n.min(19)]
                } else {
                    &freq[..]
                };
                let lens = code_lengths(freq, limit);
                let kraft: u64 = lens
                    .iter()
                    .filter(|&&l| l > 0)
                    .map(|&l| 1u64 << (limit - l))
                    .sum();
                assert!(lens.iter().all(|&l| l <= limit));
                assert_eq!(kraft, 1u64 << limit, "case {case} limit {limit}");
            }
        }
    }

    #[test]
    fn roundtrips_varied_inputs() {
        let mut x = 0x1234_5678u32;
        for case in 0..200usize {
            let len = (case * 163) % MAX_INPUT;
            let alphabet = 1 + case % 40;
            let data: Vec<u8> = (0..len)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    // Skewed: small symbols far more common.
                    let r = (x % 1000) as usize;
                    (r * r / 1000 * alphabet / 1000) as u8
                })
                .collect();
            roundtrip(&data);
        }
    }
}
