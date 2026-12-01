//! JBIG2 decoder for `JBIG2Decode` images (#118, D112), written from ITU-T
//! T.88 (2000) and ISO 32000-1 §7.4.7.
//!
//! A PDF carries JBIG2's embedded organisation (T.88 Annex D.3): segments
//! back to back for one page, with shared segments (symbol dictionaries)
//! in an optional `/JBIG2Globals` stream read first.
//!
//! Decoded: page information, end of stripe and end of page; generic
//! regions, MMR-coded (T.6, through [`crate::ccitt::decode`]) or
//! arithmetic-coded with templates 0–3 and typical prediction; symbol
//! dictionaries and text regions, arithmetic-coded, with refinement and
//! aggregate symbols. Huffman-coded dictionaries and text regions, pattern
//! dictionaries, halftone regions, refinement regions and intermediate
//! regions aren't decoded yet: data using them gives `None`, as data that
//! is damaged does.

use std::rc::Rc;

use crate::codecs::Bilevel;

/// Most pixels in any one bitmap: 2²⁸, the renderer's image limit.
const MAX_PIXELS: usize = 1 << 28;

/// Most pixels in one symbol: 2²⁴, a 4,096-pixel square, far above any
/// glyph or symbol a real encoder writes.
const MAX_SYMBOL: usize = 1 << 24;

/// Most pixel operations (decoded or composited, counted from the sizes
/// before the work) for one image: 2²⁸, about 4 times what tier C's
/// heaviest stream needs (63 million). Arithmetic coding can describe
/// blank pixels in almost no data, so damaged sizes are bounded by this,
/// not by running out of data.
const MAX_WORK: u64 = 1 << 28;

/// Decode a JBIG2 embedded stream, with its globals, to the page's
/// samples. `None` when the data is damaged or uses parts of JBIG2 that
/// aren't decoded yet (see the module notes).
pub fn decode(data: &[u8], globals: Option<&[u8]>) -> Option<Bilevel> {
    let mut st = State::default();
    if let Some(g) = globals {
        st.segments(g)?;
    }
    st.segments(data)?;
    let page = st.page?;
    let mut bm = page.bitmap;
    if page.striped_unknown {
        // Rows past the last stripe's end aren't part of the page.
        bm.truncate(page.end_row);
    }
    let stride = bm.stride;
    // JBIG2's 1 is black; a PDF image's sample 1 is white (§7.4.7).
    let mut out = bm.data;
    for b in &mut out {
        *b = !*b;
    }
    // The padding bits after each row's last sample are white.
    let pad = bm.w % 8;
    if pad != 0 {
        let tail = 0xFFu8 >> pad;
        for row in out.chunks_exact_mut(stride.max(1)) {
            if let Some(last) = row.last_mut() {
                *last |= tail;
            }
        }
    }
    Some(Bilevel {
        width: bm.w,
        height: bm.h,
        data: out,
    })
}

// ---------------------------------------------------------------------------
// Bitmaps

/// A bitmap, packed: rows of `stride` bytes, most significant bit first,
/// 1 for black.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Bitmap {
    w: usize,
    h: usize,
    stride: usize,
    data: Vec<u8>,
}

impl Bitmap {
    fn new(w: usize, h: usize, fill: u8) -> Option<Bitmap> {
        if area(w, h) > MAX_PIXELS {
            return None;
        }
        let stride = w.div_ceil(8);
        let byte = if fill == 0 { 0 } else { 0xFF };
        Some(Bitmap {
            w,
            h,
            stride,
            data: vec![byte; stride.checked_mul(h)?],
        })
    }

    /// The pixel at (x, y); 0 outside the bitmap.
    #[inline]
    fn get(&self, x: i64, y: i64) -> u32 {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return 0;
        };
        if x >= self.w || y >= self.h {
            return 0;
        }
        let at = y.wrapping_mul(self.stride).wrapping_add(x / 8);
        self.data
            .get(at)
            .map_or(0, |b| u32::from((b >> (7 ^ (x % 8))) & 1))
    }

    /// Set the pixel at (x, y), inside the bitmap, to `v`.
    #[inline]
    fn set(&mut self, x: usize, y: usize, v: u32) {
        let at = y.wrapping_mul(self.stride).wrapping_add(x / 8);
        if let Some(b) = self.data.get_mut(at) {
            let bit = 0x80u8 >> (x % 8);
            if v != 0 {
                *b |= bit;
            } else {
                *b &= !bit;
            }
        }
    }

    fn row(&self, y: usize) -> &[u8] {
        let start = y.saturating_mul(self.stride);
        self.data
            .get(start..start.saturating_add(self.stride))
            .unwrap_or_default()
    }

    /// Copy row `from` over row `to`.
    fn copy_row(&mut self, from: usize, to: usize) {
        let s = self.stride;
        let src = from.saturating_mul(s);
        if src.saturating_add(s) <= self.data.len() && to.saturating_mul(s) < self.data.len() {
            self.data
                .copy_within(src..src.saturating_add(s), to.saturating_mul(s));
        }
    }

    /// Grow to `h` rows of `fill` (pages of unknown height).
    fn grow(&mut self, h: usize, fill: u8) -> Option<()> {
        if h <= self.h {
            return Some(());
        }
        if self.w.checked_mul(h)? > MAX_PIXELS {
            return None;
        }
        let byte = if fill == 0 { 0 } else { 0xFF };
        self.data.resize(self.stride.checked_mul(h)?, byte);
        self.h = h;
        Some(())
    }

    fn truncate(&mut self, h: usize) {
        if h < self.h {
            self.data.truncate(self.stride.saturating_mul(h));
            self.h = h;
        }
    }

    /// Combine `src` into this bitmap at (x, y) with operator `op` (T.88
    /// §6.2.5.8 / §7.4.1.5: 0 OR, 1 AND, 2 XOR, 3 XNOR, 4 REPLACE).
    fn compose(&mut self, src: &Bitmap, x: i64, y: i64, op: u8) {
        // Byte-aligned and inside on the left: whole bytes at a time.
        if let Ok(ux) = usize::try_from(x)
            && ux % 8 == 0
        {
            let first = ux / 8;
            // The first `w % 8` bits of the last byte, or all of them.
            let tail = match src.w % 8 {
                0 => 0xFFu8,
                r => !(0xFFu8 >> r),
            };
            for sy in 0..src.h {
                let Ok(dy) = usize::try_from(y.saturating_add(sy as i64)) else {
                    continue;
                };
                if dy >= self.h {
                    break;
                }
                let row = src.row(sy);
                let base = dy.saturating_mul(self.stride);
                for (i, &s) in row.iter().enumerate() {
                    let di = first.saturating_add(i);
                    if di >= self.stride {
                        break;
                    }
                    let mask = if i.saturating_add(1) == row.len() {
                        tail
                    } else {
                        0xFF
                    };
                    if let Some(d) = self.data.get_mut(base.saturating_add(di)) {
                        let v = match op {
                            0 => *d | s,
                            1 => *d & s,
                            2 => *d ^ s,
                            3 => !(*d ^ s),
                            _ => s,
                        };
                        *d = (*d & !mask) | (v & mask);
                    }
                }
            }
            return;
        }
        for sy in 0..src.h {
            let dy = y.saturating_add(sy as i64);
            let Ok(uy) = usize::try_from(dy) else {
                continue;
            };
            if uy >= self.h {
                break;
            }
            for sx in 0..src.w {
                let dx = x.saturating_add(sx as i64);
                let Ok(ux) = usize::try_from(dx) else {
                    continue;
                };
                if ux >= self.w {
                    break;
                }
                let s = src.get(sx as i64, sy as i64);
                let d = self.get(dx, dy);
                let v = match op {
                    0 => d | s,
                    1 => d & s,
                    2 => d ^ s,
                    3 => (d ^ s) ^ 1,
                    _ => s,
                };
                self.set(ux, uy, v);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Arithmetic decoding (T.88 Annex E)

/// The probability estimation table (Table E.1): Qe, NMPS, NLPS, SWITCH.
const QE: [(u32, u8, u8, bool); 47] = [
    (0x5601, 1, 1, true),
    (0x3401, 2, 6, false),
    (0x1801, 3, 9, false),
    (0x0AC1, 4, 12, false),
    (0x0521, 5, 29, false),
    (0x0221, 38, 33, false),
    (0x5601, 7, 6, true),
    (0x5401, 8, 14, false),
    (0x4801, 9, 14, false),
    (0x3801, 10, 14, false),
    (0x3001, 11, 17, false),
    (0x2401, 12, 18, false),
    (0x1C01, 13, 20, false),
    (0x1601, 29, 21, false),
    (0x5601, 15, 14, true),
    (0x5401, 16, 14, false),
    (0x5101, 17, 15, false),
    (0x4801, 18, 16, false),
    (0x3801, 19, 17, false),
    (0x3401, 20, 18, false),
    (0x3001, 21, 19, false),
    (0x2801, 22, 19, false),
    (0x2401, 23, 20, false),
    (0x2201, 24, 21, false),
    (0x1C01, 25, 22, false),
    (0x1801, 26, 23, false),
    (0x1601, 27, 24, false),
    (0x1401, 28, 25, false),
    (0x1201, 29, 26, false),
    (0x1101, 30, 27, false),
    (0x0AC1, 31, 28, false),
    (0x09C1, 32, 29, false),
    (0x08A1, 33, 30, false),
    (0x0521, 34, 31, false),
    (0x0441, 35, 32, false),
    (0x02A1, 36, 33, false),
    (0x0221, 37, 34, false),
    (0x0141, 38, 35, false),
    (0x0111, 39, 36, false),
    (0x0085, 40, 37, false),
    (0x0049, 41, 38, false),
    (0x0025, 42, 39, false),
    (0x0015, 43, 40, false),
    (0x0009, 44, 41, false),
    (0x0005, 45, 42, false),
    (0x0001, 45, 43, false),
    (0x5601, 46, 46, false),
];

/// The MQ decoder (E.3), software conventions: `c` holds Chigh in its top
/// 16 bits. Past the end of the data it reads 0xFF bytes, as at a marker.
struct Mq<'a> {
    data: &'a [u8],
    bp: usize,
    c: u32,
    a: u32,
    ct: u32,
    /// Bytes read past the end of the data.
    past: u32,
}

/// Bytes past the end of the data after which a decoder is exhausted.
/// Complete data needs at most a few: the decoder reads what the encoder
/// wrote, plus the flush. The margin allows for encoders that cut the
/// flush short.
const MAX_PAST: u32 = 256;

/// A context: the state index times two, plus the MPS.
type Cx = u8;

impl<'a> Mq<'a> {
    /// INITDEC (E.3.5).
    fn new(data: &'a [u8]) -> Mq<'a> {
        let mut m = Mq {
            data,
            bp: 0,
            c: 0,
            a: 0x8000,
            ct: 0,
            past: 0,
        };
        m.c = m.byte(0) << 16;
        m.byte_in();
        m.c = m.c.wrapping_shl(7);
        m.ct = m.ct.saturating_sub(7);
        m
    }

    #[inline]
    fn byte(&self, i: usize) -> u32 {
        self.data.get(i).map_or(0xFF, |b| u32::from(*b))
    }

    /// BYTEIN (E.3.4).
    #[inline]
    fn byte_in(&mut self) {
        if self.bp.saturating_add(1) >= self.data.len() {
            self.past = self.past.saturating_add(1);
        }
        if self.byte(self.bp) == 0xFF {
            if self.byte(self.bp.saturating_add(1)) > 0x8F {
                self.c = self.c.wrapping_add(0xFF00);
                self.ct = 8;
            } else {
                self.bp = self.bp.saturating_add(1);
                self.c = self.c.wrapping_add(self.byte(self.bp) << 9);
                self.ct = 7;
            }
        } else {
            self.bp = self.bp.saturating_add(1);
            self.c = self.c.wrapping_add(self.byte(self.bp) << 8);
            self.ct = 8;
        }
    }

    /// DECODE (E.3.2) with the context `cx`.
    #[inline]
    fn bit(&mut self, cx: &mut Cx) -> u32 {
        let index = usize::from(*cx >> 1);
        let mut mps = u32::from(*cx & 1);
        let (qe, nmps, nlps, switch) = QE.get(index).copied().unwrap_or(QE[46]);
        self.a = self.a.wrapping_sub(qe);
        let (d, next);
        // The code register holds the offset into the interval, whose
        // lower Qe is the LPS's (before any conditional exchange).
        if (self.c >> 16) < qe {
            // LPS_EXCHANGE
            if self.a < qe {
                d = mps;
                next = nmps;
            } else {
                d = mps ^ 1;
                if switch {
                    mps ^= 1;
                }
                next = nlps;
            }
            self.a = qe;
        } else {
            self.c = self.c.wrapping_sub(qe << 16);
            if self.a & 0x8000 != 0 {
                return mps;
            }
            // MPS_EXCHANGE
            if self.a < qe {
                d = mps ^ 1;
                if switch {
                    mps ^= 1;
                }
                next = nlps;
            } else {
                d = mps;
                next = nmps;
            }
        }
        *cx = (next << 1) | mps as u8;
        // RENORMD
        loop {
            if self.ct == 0 {
                self.byte_in();
            }
            self.a = self.a.wrapping_shl(1);
            self.c = self.c.wrapping_shl(1);
            self.ct = self.ct.saturating_sub(1);
            if self.a & 0x8000 != 0 {
                break;
            }
        }
        d
    }

    /// Whether the decoder has run far past its data: damaged, or sizes
    /// that don't match it. What's decoded so far is kept.
    #[inline]
    fn exhausted(&self) -> bool {
        self.past > MAX_PAST
    }

    /// The integer decoding procedure (A.2) with the 512 contexts `cx`.
    /// `None` is OOB; damaged data can give `None` as well.
    fn int(&mut self, cx: &mut [Cx]) -> Option<i64> {
        let mut prev = 1usize;
        let mut bit = |m: &mut Mq<'_>| -> u32 {
            let d = cx.get_mut(prev).map_or(0, |c| m.bit(c));
            let p = (prev << 1) | d as usize;
            prev = if prev < 256 { p } else { (p & 511) | 256 };
            d
        };
        let s = bit(self);
        let (n, off) = if bit(self) == 0 {
            (2, 0)
        } else if bit(self) == 0 {
            (4, 4)
        } else if bit(self) == 0 {
            (6, 20)
        } else if bit(self) == 0 {
            (8, 84)
        } else if bit(self) == 0 {
            (12, 340)
        } else {
            (32, 4436)
        };
        let mut v = 0i64;
        for _ in 0..n {
            v = (v << 1) | i64::from(bit(self));
        }
        let v = v.saturating_add(off);
        match (s, v) {
            (1, 0) => None,
            (1, v) => Some(v.saturating_neg()),
            (_, v) => Some(v),
        }
    }

    /// The IAID procedure (A.3): a `len`-bit symbol number.
    fn id(&mut self, cx: &mut [Cx], len: u32) -> usize {
        let mut prev = 1usize;
        for _ in 0..len {
            let d = cx.get_mut(prev).map_or(0, |c| self.bit(c));
            prev = (prev << 1) | d as usize;
        }
        prev.saturating_sub(1 << len)
    }
}

/// Contexts for an integer decoder.
fn int_cx() -> Vec<Cx> {
    vec![0; 512]
}

// ---------------------------------------------------------------------------
// Generic regions (T.88 §6.2)

/// Adaptive template pixels, (x, y) each.
type At = [(i8, i8); 4];

struct GenericParams {
    w: usize,
    h: usize,
    template: u8,
    tpgdon: bool,
    at: At,
}

/// Contexts for a generic region with `template`.
fn generic_cx(template: u8) -> Vec<Cx> {
    vec![
        0;
        match template {
            0 => 1 << 16,
            1 => 1 << 13,
            _ => 1 << 10,
        }
    ]
}

/// Arithmetic generic region decoding (§6.2.5).
// Coordinates are below 2²⁸ and offsets small, so i64 sums can't
// overflow; context bits are 0 or 1 shifted below bit 16.
#[allow(clippy::arithmetic_side_effects)]
fn generic(mq: &mut Mq<'_>, cx: &mut [Cx], p: &GenericParams, work: &mut u64) -> Option<Bitmap> {
    let mut bm = Bitmap::new(p.w, p.h, 0)?;
    spend(work, area(p.w, p.h))?;
    // The SLTP contexts (§6.2.5.7).
    let sltp = match p.template {
        0 => 0x9B25,
        1 => 0x0795,
        2 => 0x00E5,
        _ => 0x0195,
    };
    let at = p.at.map(|(x, y)| (i64::from(x), i64::from(y)));
    let [a0, a1, a2, a3] = at;
    let mut ltp = 0u32;
    for y in 0..p.h {
        if mq.exhausted() {
            break;
        }
        let yi = y as i64;
        if p.tpgdon {
            ltp ^= cx.get_mut(sltp).map_or(0, |c| mq.bit(c));
            if ltp == 1 {
                if y > 0 {
                    bm.copy_row(y.saturating_sub(1), y);
                }
                continue;
            }
        }
        if p.template == 0 && p.at == NOMINAL_AT {
            row_t0(mq, cx, &mut bm, y);
            continue;
        }
        let g = |bm: &Bitmap, x: i64, dy: i64| bm.get(x, yi.saturating_add(dy));
        match p.template {
            0 => {
                let mut l1 = g(&bm, 1, -2) | (g(&bm, 0, -2) << 1);
                let mut l2 = g(&bm, 2, -1) | (g(&bm, 1, -1) << 1) | (g(&bm, 0, -1) << 2);
                let mut l3 = 0u32;
                for x in 0..p.w {
                    if x % 64 == 0 && mq.exhausted() {
                        break;
                    }
                    let xi = x as i64;
                    let c = l3
                        | (g(&bm, xi + a0.0, a0.1) << 4)
                        | (l2 << 5)
                        | (g(&bm, xi + a1.0, a1.1) << 10)
                        | (g(&bm, xi + a2.0, a2.1) << 11)
                        | (l1 << 12)
                        | (g(&bm, xi + a3.0, a3.1) << 15);
                    let b = cx.get_mut(c as usize).map_or(0, |c| mq.bit(c));
                    if b != 0 {
                        bm.set(x, y, 1);
                    }
                    l1 = ((l1 << 1) | g(&bm, xi + 2, -2)) & 0x07;
                    l2 = ((l2 << 1) | g(&bm, xi + 3, -1)) & 0x1F;
                    l3 = ((l3 << 1) | b) & 0x0F;
                }
            }
            1 => {
                let mut l1 = g(&bm, 2, -2) | (g(&bm, 1, -2) << 1) | (g(&bm, 0, -2) << 2);
                let mut l2 = g(&bm, 2, -1) | (g(&bm, 1, -1) << 1) | (g(&bm, 0, -1) << 2);
                let mut l3 = 0u32;
                for x in 0..p.w {
                    if x % 64 == 0 && mq.exhausted() {
                        break;
                    }
                    let xi = x as i64;
                    let c = l3 | (g(&bm, xi + a0.0, a0.1) << 3) | (l2 << 4) | (l1 << 9);
                    let b = cx.get_mut(c as usize).map_or(0, |c| mq.bit(c));
                    if b != 0 {
                        bm.set(x, y, 1);
                    }
                    l1 = ((l1 << 1) | g(&bm, xi + 3, -2)) & 0x0F;
                    l2 = ((l2 << 1) | g(&bm, xi + 3, -1)) & 0x1F;
                    l3 = ((l3 << 1) | b) & 0x07;
                }
            }
            2 => {
                let mut l1 = g(&bm, 1, -2) | (g(&bm, 0, -2) << 1);
                let mut l2 = g(&bm, 1, -1) | (g(&bm, 0, -1) << 1);
                let mut l3 = 0u32;
                for x in 0..p.w {
                    if x % 64 == 0 && mq.exhausted() {
                        break;
                    }
                    let xi = x as i64;
                    let c = l3 | (g(&bm, xi + a0.0, a0.1) << 2) | (l2 << 3) | (l1 << 7);
                    let b = cx.get_mut(c as usize).map_or(0, |c| mq.bit(c));
                    if b != 0 {
                        bm.set(x, y, 1);
                    }
                    l1 = ((l1 << 1) | g(&bm, xi + 2, -2)) & 0x07;
                    l2 = ((l2 << 1) | g(&bm, xi + 2, -1)) & 0x0F;
                    l3 = ((l3 << 1) | b) & 0x03;
                }
            }
            _ => {
                let mut l1 = g(&bm, 1, -1) | (g(&bm, 0, -1) << 1);
                let mut l2 = 0u32;
                for x in 0..p.w {
                    if x % 64 == 0 && mq.exhausted() {
                        break;
                    }
                    let xi = x as i64;
                    let c = l2 | (g(&bm, xi + a0.0, a0.1) << 4) | (l1 << 5);
                    let b = cx.get_mut(c as usize).map_or(0, |c| mq.bit(c));
                    if b != 0 {
                        bm.set(x, y, 1);
                    }
                    l1 = ((l1 << 1) | g(&bm, xi + 2, -1)) & 0x1F;
                    l2 = ((l2 << 1) | b) & 0x0F;
                }
            }
        }
    }
    Some(bm)
}

/// Template 0's adaptive pixels where they nominally are (§6.2.5.4).
const NOMINAL_AT: At = [(3, -1), (-3, -1), (2, -2), (-2, -2)];

/// One row of template 0 with the nominal adaptive pixels, which every
/// pixel of its context then comes from the two rows above or the row
/// itself: those rows are read a byte at a time through 32-bit windows,
/// and the row is written a byte at a time. The same contexts as the
/// general path.
// `k` is below 8, so every shift count is in range.
#[allow(clippy::arithmetic_side_effects)]
fn row_t0(mq: &mut Mq<'_>, cx: &mut [Cx], bm: &mut Bitmap, y: usize) {
    let w = bm.w;
    let stride = bm.stride;
    let byte =
        |row: Option<&[u8]>, i: usize| row.and_then(|r| r.get(i)).map_or(0, |b| u32::from(*b));
    let mut out = vec![0u8; stride];
    {
        let r1 = y.checked_sub(1).map(|y| bm.row(y));
        let r2 = y.checked_sub(2).map(|y| bm.row(y));
        // After the refill at a byte's first pixel g, a window's bits from
        // its lowest are positions g+15 down to g−16: position p is bit
        // g + 15 − p.
        let (mut w1, mut w2) = (byte(r1, 0), byte(r2, 0));
        let mut l3 = 0u32;
        for (i, o) in out.iter_mut().enumerate() {
            if i % 8 == 0 && mq.exhausted() {
                break;
            }
            w1 = (w1 << 8) | byte(r1, i.wrapping_add(1));
            w2 = (w2 << 8) | byte(r2, i.wrapping_add(1));
            let mut b8 = 0u8;
            let n = w.saturating_sub(i.saturating_mul(8)).min(8);
            for k in 0..n {
                let k32 = k as u32;
                // Row y−1: A2 (x−3), x−2…x+2, A1 (x+3); row y−2: A4 (x−2),
                // x−1…x+1, A3 (x+2); row y: x−4…x−1.
                let c = l3
                    | (((w1 >> (12 - k32)) & 1) << 4)
                    | (((w1 >> (13 - k32)) & 0x1F) << 5)
                    | (((w1 >> (18 - k32)) & 1) << 10)
                    | (((w2 >> (13 - k32)) & 1) << 11)
                    | (((w2 >> (14 - k32)) & 7) << 12)
                    | (((w2 >> (17 - k32)) & 1) << 15);
                let b = cx.get_mut(c as usize).map_or(0, |c| mq.bit(c));
                b8 |= (b as u8) << (7 - k);
                l3 = ((l3 << 1) | b) & 0x0F;
            }
            *o = b8;
        }
    }
    let start = y.saturating_mul(stride);
    if let Some(dst) = bm.data.get_mut(start..start.saturating_add(stride)) {
        dst.copy_from_slice(&out);
    }
}

/// MMR generic region decoding (§6.2.6): T.6 with 1 for black.
fn generic_mmr(data: &[u8], w: usize, h: usize, work: &mut u64) -> Option<Bitmap> {
    if area(w, h) > MAX_PIXELS {
        return None;
    }
    spend(work, area(w, h))?;
    let params = crate::ccitt::FaxParams {
        k: -1,
        columns: w,
        rows: h,
        byte_align: false,
        black_is_1: true,
    };
    let data = if w == 0 || h == 0 {
        Vec::new()
    } else {
        crate::ccitt::decode(data, &params)?
    };
    Some(Bitmap {
        w,
        h,
        stride: w.div_ceil(8),
        data,
    })
}

// ---------------------------------------------------------------------------
// Generic refinement (T.88 §6.3)

struct RefineParams<'a> {
    w: usize,
    h: usize,
    template: u8,
    reference: &'a Bitmap,
    dx: i64,
    dy: i64,
    at: [(i8, i8); 2],
}

fn refine_cx() -> Vec<Cx> {
    vec![0; 1 << 13]
}

/// Generic refinement region decoding (§6.3.5), without typical
/// prediction (TPGRON is 0 in symbol dictionaries and text regions).
// Coordinates are below 2²⁸, offsets below 2³² (clamped here) and the
// template's ±1, so i64 sums can't overflow.
#[allow(clippy::arithmetic_side_effects)]
fn refine(mq: &mut Mq<'_>, cx: &mut [Cx], p: &RefineParams<'_>, work: &mut u64) -> Option<Bitmap> {
    let lim = 1i64 << 32;
    let (dx, dy) = (p.dx.clamp(-lim, lim), p.dy.clamp(-lim, lim));
    let mut bm = Bitmap::new(p.w, p.h, 0)?;
    spend(work, area(p.w, p.h))?;
    let r = p.reference;
    let (a1x, a1y) = (i64::from(p.at[0].0), i64::from(p.at[0].1));
    let (a2x, a2y) = (i64::from(p.at[1].0), i64::from(p.at[1].1));
    for y in 0..p.h {
        if mq.exhausted() {
            break;
        }
        let yi = y as i64;
        let ry = yi - dy;
        for x in 0..p.w {
            let xi = x as i64;
            let rx = xi - dx;
            let c = if p.template == 0 {
                r.get(rx + 1, ry + 1)
                    | (r.get(rx, ry + 1) << 1)
                    | (r.get(rx - 1, ry + 1) << 2)
                    | (r.get(rx + 1, ry) << 3)
                    | (r.get(rx, ry) << 4)
                    | (r.get(rx - 1, ry) << 5)
                    | (r.get(rx + 1, ry - 1) << 6)
                    | (r.get(rx, ry - 1) << 7)
                    | (r.get(rx + a2x, ry + a2y) << 8)
                    | (bm.get(xi - 1, yi) << 9)
                    | (bm.get(xi + 1, yi - 1) << 10)
                    | (bm.get(xi, yi - 1) << 11)
                    | (bm.get(xi + a1x, yi + a1y) << 12)
            } else {
                r.get(rx + 1, ry + 1)
                    | (r.get(rx, ry + 1) << 1)
                    | (r.get(rx + 1, ry) << 2)
                    | (r.get(rx, ry) << 3)
                    | (r.get(rx - 1, ry) << 4)
                    | (r.get(rx, ry - 1) << 5)
                    | (bm.get(xi - 1, yi) << 6)
                    | (bm.get(xi + 1, yi - 1) << 7)
                    | (bm.get(xi, yi - 1) << 8)
                    | (bm.get(xi - 1, yi - 1) << 9)
            };
            if cx.get_mut(c as usize).map_or(0, |c| mq.bit(c)) != 0 {
                bm.set(x, y, 1);
            }
        }
    }
    Some(bm)
}

// ---------------------------------------------------------------------------
// Text regions (T.88 §6.4)

/// The integer and refinement decoders' contexts shared by a symbol
/// dictionary and the text regions inside it, or by one text region.
struct TextCx {
    dt: Vec<Cx>,
    fs: Vec<Cx>,
    ds: Vec<Cx>,
    it: Vec<Cx>,
    ri: Vec<Cx>,
    rdw: Vec<Cx>,
    rdh: Vec<Cx>,
    rdx: Vec<Cx>,
    rdy: Vec<Cx>,
    id: Vec<Cx>,
    gr: Vec<Cx>,
}

impl TextCx {
    fn new(codelen: u32) -> TextCx {
        TextCx {
            dt: int_cx(),
            fs: int_cx(),
            ds: int_cx(),
            it: int_cx(),
            ri: int_cx(),
            rdw: int_cx(),
            rdh: int_cx(),
            rdx: int_cx(),
            rdy: int_cx(),
            id: vec![0; 1 << codelen.saturating_add(1)],
            gr: refine_cx(),
        }
    }
}

struct TextParams<'a> {
    w: usize,
    h: usize,
    instances: u64,
    strips: i64,
    refine: bool,
    /// 0 bottom left, 1 top left, 2 bottom right, 3 top right.
    corner: u8,
    transposed: bool,
    op: u8,
    default_pixel: u8,
    ds_offset: i64,
    rtemplate: u8,
    rat: [(i8, i8); 2],
    syms: &'a [Rc<Bitmap>],
    codelen: u32,
}

/// Bits for `n` symbol numbers: ⌈log₂ n⌉.
fn code_len(n: usize) -> u32 {
    let mut len = 0u32;
    while (1usize << len) < n && len < 31 {
        len = len.saturating_add(1);
    }
    len
}

/// Text region decoding (§6.4.5), arithmetic-coded.
fn text(mq: &mut Mq<'_>, cx: &mut TextCx, p: &TextParams<'_>, work: &mut u64) -> Option<Bitmap> {
    let mut bm = Bitmap::new(p.w, p.h, p.default_pixel)?;
    spend(work, area(p.w, p.h))?;
    let mut strip_t = mq
        .int(&mut cx.dt)?
        .saturating_mul(p.strips)
        .saturating_neg();
    let mut first_s = 0i64;
    let mut n = 0u64;
    while n < p.instances && !mq.exhausted() {
        strip_t = strip_t.saturating_add(mq.int(&mut cx.dt)?.saturating_mul(p.strips));
        let mut cur_s = 0i64;
        let mut first = true;
        while n < p.instances && !mq.exhausted() {
            if first {
                first_s = first_s.saturating_add(mq.int(&mut cx.fs)?);
                cur_s = first_s;
                first = false;
            } else {
                let Some(ds) = mq.int(&mut cx.ds) else {
                    break;
                };
                cur_s = cur_s.saturating_add(ds).saturating_add(p.ds_offset);
            }
            let cur_t = if p.strips == 1 {
                0
            } else {
                mq.int(&mut cx.it)?
            };
            let t = strip_t.saturating_add(cur_t);
            let id = mq.id(&mut cx.id, p.codelen);
            let ri = if p.refine { mq.int(&mut cx.ri)? } else { 0 };
            let sym = p.syms.get(id)?;
            let refined;
            let ib: &Bitmap = if ri == 0 {
                sym
            } else {
                let rdw = mq.int(&mut cx.rdw)?;
                let rdh = mq.int(&mut cx.rdh)?;
                let rdx = mq.int(&mut cx.rdx)?;
                let rdy = mq.int(&mut cx.rdy)?;
                let w = usize::try_from((sym.w as i64).saturating_add(rdw)).ok()?;
                let h = usize::try_from((sym.h as i64).saturating_add(rdh)).ok()?;
                refined = refine(
                    mq,
                    &mut cx.gr,
                    &RefineParams {
                        w,
                        h,
                        template: p.rtemplate,
                        reference: sym,
                        // ⌊RDW/2⌋ + RDX, ⌊RDH/2⌋ + RDY
                        dx: (rdw >> 1).saturating_add(rdx),
                        dy: (rdh >> 1).saturating_add(rdy),
                        at: p.rat,
                    },
                    work,
                )?;
                &refined
            };
            let (wi, hi) = (ib.w as i64, ib.h as i64);
            if !p.transposed && (p.corner == 2 || p.corner == 3) {
                cur_s = cur_s.saturating_add(wi.saturating_sub(1));
            } else if p.transposed && (p.corner == 0 || p.corner == 2) {
                cur_s = cur_s.saturating_add(hi.saturating_sub(1));
            }
            let s = cur_s;
            // The corner's coordinates, and how far the top left is
            // from them.
            let back = |v: i64, size: i64| v.saturating_sub(size).saturating_add(1);
            let (x, y) = match (p.transposed, p.corner) {
                (false, 1) => (s, t),
                (false, 3) => (back(s, wi), t),
                (false, 0) => (s, back(t, hi)),
                (false, _) => (back(s, wi), back(t, hi)),
                (true, 1) => (t, s),
                (true, 3) => (back(t, wi), s),
                (true, 0) => (t, back(s, hi)),
                (true, _) => (back(t, wi), back(s, hi)),
            };
            spend(work, area(ib.w, ib.h))?;
            bm.compose(ib, x, y, p.op);
            if !p.transposed && (p.corner == 0 || p.corner == 1) {
                cur_s = cur_s.saturating_add(wi.saturating_sub(1));
            } else if p.transposed && (p.corner == 1 || p.corner == 3) {
                cur_s = cur_s.saturating_add(hi.saturating_sub(1));
            }
            n = n.saturating_add(1);
        }
    }
    Some(bm)
}

// ---------------------------------------------------------------------------
// Symbol dictionaries (T.88 §6.5)

struct SymbolParams<'a> {
    refagg: bool,
    template: u8,
    rtemplate: u8,
    at: At,
    rat: [(i8, i8); 2],
    inputs: &'a [Rc<Bitmap>],
    exported: usize,
    new: usize,
}

/// Symbol dictionary decoding (§6.5.5), arithmetic-coded: the exported
/// symbols.
fn symbols(mq: &mut Mq<'_>, p: &SymbolParams<'_>, work: &mut u64) -> Option<Vec<Rc<Bitmap>>> {
    let total = p.inputs.len().checked_add(p.new)?;
    // A dictionary can't hold more symbols than its data has bits.
    if p.new > mq.data.len().saturating_mul(8).saturating_add(64) {
        return None;
    }
    let codelen = code_len(total);
    let mut tc = TextCx::new(codelen);
    let mut gb = generic_cx(p.template);
    let mut dh = int_cx();
    let mut dw = int_cx();
    let mut ex = int_cx();
    let mut ai = int_cx();
    let mut all: Vec<Rc<Bitmap>> = p.inputs.to_vec();
    let mut height = 0i64;
    while all.len() < total {
        if mq.exhausted() {
            return None;
        }
        height = height.saturating_add(mq.int(&mut dh)?);
        let h = usize::try_from(height).ok()?;
        let mut width = 0i64;
        while let Some(d) = mq.int(&mut dw) {
            if mq.exhausted() {
                return None;
            }
            if all.len() >= total {
                return None;
            }
            width = width.saturating_add(d);
            let w = usize::try_from(width).ok()?;
            if area(w, h) > MAX_SYMBOL {
                return None;
            }
            let bm = if !p.refagg {
                generic(
                    mq,
                    &mut gb,
                    &GenericParams {
                        w,
                        h,
                        template: p.template,
                        tpgdon: false,
                        at: p.at,
                    },
                    work,
                )?
            } else {
                let n = mq.int(&mut ai)?;
                if n == 1 {
                    let id = mq.id(&mut tc.id, codelen);
                    let rdx = mq.int(&mut tc.rdx)?;
                    let rdy = mq.int(&mut tc.rdy)?;
                    let reference = all.get(id)?;
                    refine(
                        mq,
                        &mut tc.gr,
                        &RefineParams {
                            w,
                            h,
                            template: p.rtemplate,
                            reference,
                            dx: rdx,
                            dy: rdy,
                            at: p.rat,
                        },
                        work,
                    )?
                } else {
                    let syms = all.clone();
                    text(
                        mq,
                        &mut tc,
                        &TextParams {
                            w,
                            h,
                            instances: u64::try_from(n).ok()?,
                            strips: 1,
                            refine: true,
                            corner: 1,
                            transposed: false,
                            op: 0,
                            default_pixel: 0,
                            ds_offset: 0,
                            rtemplate: p.rtemplate,
                            rat: p.rat,
                            syms: &syms,
                            codelen,
                        },
                        work,
                    )?
                }
            };
            all.push(Rc::new(bm));
        }
    }
    // Which symbols are exported (§6.5.10): alternating runs.
    let mut out = Vec::with_capacity(p.exported.min(total));
    let mut index = 0usize;
    let mut export = false;
    let mut rounds = 0usize;
    while index < total {
        if mq.exhausted() {
            return None;
        }
        rounds = rounds.saturating_add(1);
        if rounds > total.saturating_mul(2).saturating_add(2) {
            return None;
        }
        let run = usize::try_from(mq.int(&mut ex)?).ok()?;
        let end = index.checked_add(run)?;
        if end > total {
            return None;
        }
        if export {
            out.extend(all.get(index..end)?.iter().cloned());
        }
        index = end;
        export = !export;
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Segments (T.88 §7)

#[derive(Default)]
struct Page {
    bitmap: Bitmap,
    default_pixel: u8,
    /// Height 0xFFFFFFFF: the page grows with its stripes.
    striped_unknown: bool,
    /// One past the last row of the last end-of-stripe segment.
    end_row: usize,
}

#[derive(Default)]
struct State {
    /// Exported symbols by segment number.
    dicts: Vec<(u32, Rc<Vec<Rc<Bitmap>>>)>,
    page: Option<Page>,
    done: bool,
    work: u64,
}

/// A big-endian reader over a segment.
struct Rd<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Rd<'a> {
    fn u8(&mut self) -> Option<u8> {
        let v = *self.d.get(self.p)?;
        self.p = self.p.saturating_add(1);
        Some(v)
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes([self.u8()?, self.u8()?]))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes([
            self.u8()?,
            self.u8()?,
            self.u8()?,
            self.u8()?,
        ]))
    }
    fn i8(&mut self) -> Option<i8> {
        Some(self.u8()? as i8)
    }
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.p.checked_add(n)?;
        let s = self.d.get(self.p..end)?;
        self.p = end;
        Some(s)
    }
    fn rest(&self) -> &'a [u8] {
        self.d.get(self.p..).unwrap_or_default()
    }
}

/// A region segment's information field (§7.4.1).
struct Region {
    w: usize,
    h: usize,
    x: i64,
    y: i64,
    op: u8,
}

fn region(r: &mut Rd<'_>) -> Option<Region> {
    let w = r.u32()? as usize;
    let h = r.u32()? as usize;
    let x = i64::from(r.u32()?);
    let y = i64::from(r.u32()?);
    let op = r.u8()? & 7;
    Some(Region { w, h, x, y, op })
}

/// Pixels for sizes and work: each side counts as at least 1, so an
/// empty bitmap with a huge other side (whose rows are still visited)
/// isn't free.
fn area(w: usize, h: usize) -> usize {
    w.max(1).saturating_mul(h.max(1))
}

fn spend(work: &mut u64, n: usize) -> Option<()> {
    *work = work.saturating_add(n as u64);
    (*work <= MAX_WORK).then_some(())
}

impl State {
    /// Decode every segment of `data` in order.
    fn segments(&mut self, data: &[u8]) -> Option<()> {
        let mut r = Rd { d: data, p: 0 };
        while !self.done && r.p < data.len() {
            // Segment header (§7.2).
            let number = r.u32()?;
            let flags = r.u8()?;
            let kind = flags & 0x3F;
            let first = r.u8()?;
            let mut count = usize::from(first >> 5);
            if count == 7 {
                r.p = r.p.saturating_sub(1);
                count = (r.u32()? & 0x1FFF_FFFF) as usize;
                // Retention bits: one per referred segment, plus one.
                r.bytes(count.checked_add(8)? / 8)?;
            }
            let size = if number <= 256 {
                1
            } else if number <= 65536 {
                2
            } else {
                4
            };
            let mut refs = Vec::with_capacity(count.min(64));
            for _ in 0..count {
                let v = match size {
                    1 => u32::from(r.u8()?),
                    2 => u32::from(r.u16()?),
                    _ => r.u32()?,
                };
                refs.push(v);
            }
            // Page association: 4 bytes or 1.
            r.bytes(if flags & 0x40 != 0 { 4 } else { 1 })?;
            let len = r.u32()?;
            let body: &[u8] = if len == 0xFFFF_FFFF {
                // Only an immediate generic region may have an unknown
                // length (§7.2.7).
                if !matches!(kind, 38 | 39) {
                    return None;
                }
                let n = unknown_length(r.rest())?;
                r.bytes(n)?
            } else {
                r.bytes(len as usize)?
            };
            self.segment(number, kind, &refs, body)?;
        }
        Some(())
    }

    fn segment(&mut self, number: u32, kind: u8, refs: &[u32], body: &[u8]) -> Option<()> {
        let mut r = Rd { d: body, p: 0 };
        match kind {
            // Symbol dictionary (§7.4.2).
            0 => {
                let flags = r.u16()?;
                if flags & 1 != 0 || flags & 0x100 != 0 {
                    // Huffman coding, or contexts from an earlier
                    // dictionary: not yet.
                    return None;
                }
                let refagg = flags & 2 != 0;
                let template = ((flags >> 10) & 3) as u8;
                let rtemplate = ((flags >> 12) & 1) as u8;
                let mut at = [(0i8, 0i8); 4];
                let n = if template == 0 { 4 } else { 1 };
                for a in at.iter_mut().take(n) {
                    *a = (r.i8()?, r.i8()?);
                }
                let mut rat = [(0i8, 0i8); 2];
                if refagg && rtemplate == 0 {
                    for a in &mut rat {
                        *a = (r.i8()?, r.i8()?);
                    }
                }
                let exported = r.u32()? as usize;
                let new = r.u32()? as usize;
                let inputs = self.inputs(refs);
                let mut mq = Mq::new(r.rest());
                let syms = symbols(
                    &mut mq,
                    &SymbolParams {
                        refagg,
                        template,
                        rtemplate,
                        at,
                        rat,
                        inputs: &inputs,
                        exported,
                        new,
                    },
                    &mut self.work,
                )?;
                self.dicts.push((number, Rc::new(syms)));
            }
            // Immediate text region (§7.4.3); intermediate ones (4) aren't
            // supported.
            6 | 7 => {
                let reg = region(&mut r)?;
                self.fits(&reg)?;
                let flags = r.u16()?;
                if flags & 1 != 0 {
                    return None; // Huffman
                }
                let refine = flags & 2 != 0;
                let strips = 1i64 << ((flags >> 2) & 3);
                let corner = ((flags >> 4) & 3) as u8;
                let transposed = flags & 0x40 != 0;
                let op = ((flags >> 7) & 3) as u8;
                let default_pixel = ((flags >> 9) & 1) as u8;
                // A five-bit signed number.
                let raw = i64::from((flags >> 10) & 0x1F);
                let ds_offset = if raw >= 16 { raw.wrapping_sub(32) } else { raw };
                let rtemplate = ((flags >> 15) & 1) as u8;
                let mut rat = [(0i8, 0i8); 2];
                if refine && rtemplate == 0 {
                    for a in &mut rat {
                        *a = (r.i8()?, r.i8()?);
                    }
                }
                let instances = u64::from(r.u32()?);
                let syms = self.inputs(refs);
                let codelen = code_len(syms.len());
                if codelen > 24 {
                    return None;
                }
                let mut tc = TextCx::new(codelen);
                let mut mq = Mq::new(r.rest());
                let bm = text(
                    &mut mq,
                    &mut tc,
                    &TextParams {
                        w: reg.w,
                        h: reg.h,
                        instances,
                        strips,
                        refine,
                        corner,
                        transposed,
                        op,
                        default_pixel,
                        ds_offset,
                        rtemplate,
                        rat,
                        syms: &syms,
                        codelen,
                    },
                    &mut self.work,
                )?;
                self.place(&reg, &bm)?;
            }
            // Immediate generic region (§7.4.6).
            38 | 39 => {
                let mut reg = region(&mut r)?;
                let flags = r.u8()?;
                let mmr = flags & 1 != 0;
                let template = (flags >> 1) & 3;
                let tpgdon = flags & 8 != 0;
                if flags & 0x10 != 0 {
                    return None; // EXTTEMPLATE
                }
                let mut at = [(0i8, 0i8); 4];
                if !mmr {
                    let n = if template == 0 { 4 } else { 1 };
                    for a in at.iter_mut().take(n) {
                        *a = (r.i8()?, r.i8()?);
                    }
                }
                let mut rest = r.rest();
                if reg.h == 0xFFFF_FFFF {
                    // Unknown height: the row count follows the data
                    // (§7.4.6.4).
                    let n = rest.len().checked_sub(4)?;
                    let tail = rest.get(n..)?;
                    reg.h = u32::from_be_bytes(tail.try_into().ok()?) as usize;
                    rest = rest.get(..n)?;
                }
                self.fits(&reg)?;
                let bm = if mmr {
                    generic_mmr(rest, reg.w, reg.h, &mut self.work)?
                } else {
                    let mut cx = generic_cx(template);
                    let mut mq = Mq::new(rest);
                    generic(
                        &mut mq,
                        &mut cx,
                        &GenericParams {
                            w: reg.w,
                            h: reg.h,
                            template,
                            tpgdon,
                            at,
                        },
                        &mut self.work,
                    )?
                };
                self.place(&reg, &bm)?;
            }
            // Page information (§7.4.8).
            48 => {
                let w = r.u32()?;
                let h = r.u32()?;
                r.u32()?; // resolutions
                r.u32()?;
                let flags = r.u8()?;
                let default_pixel = (flags >> 2) & 1;
                let unknown = h == 0xFFFF_FFFF;
                let bitmap = Bitmap::new(
                    w as usize,
                    if unknown { 0 } else { h as usize },
                    default_pixel,
                )?;
                self.page = Some(Page {
                    bitmap,
                    default_pixel,
                    striped_unknown: unknown,
                    end_row: 0,
                });
            }
            // End of page, end of file.
            49 | 51 => self.done = true,
            // End of stripe (§7.4.10).
            50 => {
                let row = r.u32()? as usize;
                if let Some(page) = &mut self.page
                    && page.striped_unknown
                {
                    let end = row.checked_add(1)?;
                    page.end_row = page.end_row.max(end);
                    page.bitmap.grow(end, page.default_pixel)?;
                }
            }
            // Profiles, tables, extensions: nothing to draw. Tables only
            // serve Huffman coding, which isn't supported yet.
            52 | 53 | 62 => {}
            // Everything else, including intermediate regions, pattern
            // dictionaries, halftone and refinement regions: not yet.
            _ => return None,
        }
        Some(())
    }

    /// The exported symbols of the referred-to dictionaries, in order.
    fn inputs(&self, refs: &[u32]) -> Vec<Rc<Bitmap>> {
        let mut out = Vec::new();
        for r in refs {
            if let Some((_, syms)) = self.dicts.iter().find(|(n, _)| n == r) {
                out.extend(syms.iter().cloned());
            }
        }
        out
    }

    /// Refuse a region far larger than its page (over 4× its area, with a
    /// margin): such sizes are damage, and arithmetic-coded blank rows
    /// cost so little data that they would otherwise be decoded at length.
    fn fits(&self, reg: &Region) -> Option<()> {
        let page = self.page.as_ref()?;
        let w = page.bitmap.w;
        // A page of unknown height: its width only.
        let area = if page.striped_unknown {
            w.saturating_mul(reg.h)
        } else {
            w.saturating_mul(page.bitmap.h)
        };
        let limit = area.saturating_mul(4).saturating_add(1 << 16);
        (reg.w.saturating_mul(reg.h) <= limit).then_some(())
    }

    /// Combine a region onto the page.
    fn place(&mut self, reg: &Region, bm: &Bitmap) -> Option<()> {
        let page = self.page.as_mut()?;
        if page.striped_unknown {
            let bottom = usize::try_from(reg.y).ok()?.checked_add(bm.h)?;
            page.bitmap.grow(bottom, page.default_pixel)?;
            page.end_row = page.end_row.max(bottom);
        }
        spend(&mut self.work, area(bm.w, bm.h))?;
        page.bitmap.compose(bm, reg.x, reg.y, reg.op);
        Some(())
    }
}

/// The length of an immediate generic region whose header says
/// 0xFFFFFFFF (§7.2.7): through the end marker (0xFF 0xAC after
/// arithmetic data, 0x00 0x00 after MMR data) and the 4-byte row count
/// after it.
fn unknown_length(d: &[u8]) -> Option<usize> {
    // Region information (17 bytes), then the flags.
    let flags = *d.get(17)?;
    let mmr = flags & 1 != 0;
    let at = if mmr {
        0
    } else if (flags >> 1) & 3 == 0 {
        8
    } else {
        2
    };
    let start = 18usize.checked_add(at)?;
    let marker: [u8; 2] = if mmr { [0x00, 0x00] } else { [0xFF, 0xAC] };
    let at = d
        .get(start..)?
        .windows(2)
        .position(|w| w == marker)?
        .checked_add(start)?;
    at.checked_add(6).filter(|n| *n <= d.len())
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used,
    clippy::panic
)]
mod tests {
    use super::*;

    #[test]
    fn code_lengths() {
        assert_eq!(code_len(0), 0);
        assert_eq!(code_len(1), 0);
        assert_eq!(code_len(2), 1);
        assert_eq!(code_len(3), 2);
        assert_eq!(code_len(256), 8);
        assert_eq!(code_len(257), 9);
    }

    #[test]
    fn compose_ops_match_per_pixel() {
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for op in 0..5u8 {
            for (sw, sh, px, py) in [(13, 5, 8, 2), (8, 3, 0, 0), (21, 7, 16, -2), (9, 4, 3, 1)] {
                let mut dst = Bitmap::new(40, 10, 0).unwrap();
                for b in &mut dst.data {
                    *b = rnd() as u8;
                }
                let mut src = Bitmap::new(sw, sh, 0).unwrap();
                for b in &mut src.data {
                    *b = rnd() as u8;
                }
                let mut want = dst.clone();
                for sy in 0..sh as i64 {
                    for sx in 0..sw as i64 {
                        let (dx, dy) = (px + sx, py + sy);
                        if dx < 0 || dy < 0 || dx >= 40 || dy >= 10 {
                            continue;
                        }
                        let s = src.get(sx, sy);
                        let d = want.get(dx, dy);
                        let v = match op {
                            0 => d | s,
                            1 => d & s,
                            2 => d ^ s,
                            3 => 1 ^ d ^ s,
                            _ => s,
                        };
                        want.set(dx as usize, dy as usize, v);
                    }
                }
                dst.compose(&src, px, py, op);
                assert_eq!(dst, want, "op {op} at ({px}, {py}) {sw}x{sh}");
            }
        }
    }

    /// A pseudo-random generator for test data.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    /// The MQ encoder of T.88 Annex E.2, for tests.
    struct Enc {
        a: u32,
        c: u32,
        ct: i32,
        b: i32,
        out: Vec<u8>,
    }

    impl Enc {
        fn new() -> Enc {
            Enc {
                a: 0x8000,
                c: 0,
                ct: 12,
                b: -1,
                out: Vec::new(),
            }
        }

        fn byte_out(&mut self) {
            if self.b == 0xFF {
                self.out.push(self.b as u8);
                self.b = (self.c >> 20) as i32;
                self.c &= 0xFFFFF;
                self.ct = 7;
            } else if self.c < 0x8000000 {
                self.out.push(self.b as u8);
                self.b = (self.c >> 19) as i32;
                self.c &= 0x7FFFF;
                self.ct = 8;
            } else {
                self.b += 1;
                if self.b == 0xFF {
                    self.c &= 0x7FFFFFF;
                    self.out.push(self.b as u8);
                    self.b = (self.c >> 20) as i32;
                    self.c &= 0xFFFFF;
                    self.ct = 7;
                } else {
                    self.out.push(self.b as u8);
                    self.b = (self.c >> 19) as i32;
                    self.c &= 0x7FFFF;
                    self.ct = 8;
                }
            }
        }

        fn renorm(&mut self) {
            loop {
                self.a <<= 1;
                self.c <<= 1;
                self.ct -= 1;
                if self.ct == 0 {
                    self.byte_out();
                }
                if self.a & 0x8000 != 0 {
                    break;
                }
            }
        }

        /// Code `d` in the context `cx` (state index, MPS).
        fn code(&mut self, cx: &mut (usize, u32), d: u32) {
            let (qe, nmps, nlps, sw) = QE[cx.0];
            self.a -= qe;
            if d == cx.1 {
                if self.a & 0x8000 == 0 {
                    if self.a < qe {
                        self.a = qe;
                    } else {
                        self.c += qe;
                    }
                    cx.0 = usize::from(nmps);
                    self.renorm();
                } else {
                    self.c += qe;
                }
            } else {
                if self.a < qe {
                    self.c += qe;
                } else {
                    self.a = qe;
                }
                if sw {
                    cx.1 = 1 - cx.1;
                }
                cx.0 = usize::from(nlps);
                self.renorm();
            }
        }

        /// FLUSH (E.2.9), then the 0xFF 0xAC end marker.
        fn finish(mut self) -> Vec<u8> {
            let temp = self.c + self.a;
            self.c |= 0xFFFF;
            if self.c >= temp {
                self.c -= 0x8000;
            }
            self.c <<= self.ct;
            self.byte_out();
            self.c <<= self.ct;
            self.byte_out();
            if self.b != 0xFF {
                self.out.push(self.b as u8);
            }
            self.out.extend([0xFF, 0xAC]);
            // The first byte out is the placeholder before the data.
            self.out.remove(0);
            self.out
        }
    }

    /// The MQ decoder against the encoder, on skewed random bits in a few
    /// contexts, so the estimates move through the whole table.
    #[test]
    fn mq_round_trip() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let bits: Vec<u32> = (0..20_000)
            .map(|i| {
                let p = (i / 1000) % 4;
                ((rng.next() % 16) < p * 4 + 1) as u32
            })
            .collect();
        let mut e = Enc::new();
        let mut ecx = [(0usize, 0u32); 4];
        for (i, &b) in bits.iter().enumerate() {
            e.code(&mut ecx[i % 4], b);
        }
        let data = e.finish();
        let mut mq = Mq::new(&data);
        let mut cx = [0u8; 4];
        for (i, &b) in bits.iter().enumerate() {
            assert_eq!(mq.bit(&mut cx[i % 4]), b, "bit {i}");
        }
    }

    /// A generic region's context at (x, y), pixel by pixel as T.88
    /// Figures 3–6 place them (the bit order the decoder uses).
    fn context(bm: &Bitmap, x: i64, y: i64, template: u8, at: &At) -> usize {
        let p = |dx: i64, dy: i64| bm.get(x + dx, y + dy) as usize;
        let a = |i: usize| p(i64::from(at[i].0), i64::from(at[i].1));
        let bits: Vec<usize> = match template {
            0 => vec![
                p(-1, 0),
                p(-2, 0),
                p(-3, 0),
                p(-4, 0),
                a(0),
                p(2, -1),
                p(1, -1),
                p(0, -1),
                p(-1, -1),
                p(-2, -1),
                a(1),
                a(2),
                p(1, -2),
                p(0, -2),
                p(-1, -2),
                a(3),
            ],
            1 => vec![
                p(-1, 0),
                p(-2, 0),
                p(-3, 0),
                a(0),
                p(2, -1),
                p(1, -1),
                p(0, -1),
                p(-1, -1),
                p(-2, -1),
                p(2, -2),
                p(1, -2),
                p(0, -2),
                p(-1, -2),
            ],
            2 => vec![
                p(-1, 0),
                p(-2, 0),
                a(0),
                p(1, -1),
                p(0, -1),
                p(-1, -1),
                p(-2, -1),
                p(1, -2),
                p(0, -2),
                p(-1, -2),
            ],
            _ => vec![
                p(-1, 0),
                p(-2, 0),
                p(-3, 0),
                p(-4, 0),
                a(0),
                p(1, -1),
                p(0, -1),
                p(-1, -1),
                p(-2, -1),
                p(-3, -1),
            ],
        };
        bits.iter().enumerate().map(|(i, b)| b << i).sum()
    }

    /// A test image: random rectangles, some rows repeated (for TPGDON).
    fn image(rng: &mut Rng, w: usize, h: usize) -> Bitmap {
        let mut bm = Bitmap::new(w, h, 0).unwrap();
        for _ in 0..(w * h / 40).max(1) {
            let (x0, y0) = (rng.next() as usize % w, rng.next() as usize % h);
            let (rw, rh) = (rng.next() as usize % 9 + 1, rng.next() as usize % 5 + 1);
            for y in y0..(y0 + rh).min(h) {
                for x in x0..(x0 + rw).min(w) {
                    bm.set(x, y, 1);
                }
            }
        }
        for y in 1..h {
            if rng.next().is_multiple_of(4) {
                bm.copy_row(y - 1, y);
            }
        }
        bm
    }

    /// Arithmetic-code a generic region (§6.2.5), for tests.
    fn encode_generic(bm: &Bitmap, template: u8, tpgdon: bool, at: &At) -> Vec<u8> {
        let mut e = Enc::new();
        let mut cx = vec![(0usize, 0u32); 1 << 16];
        let sltp = [0x9B25, 0x0795, 0x00E5, 0x0195][usize::from(template)];
        let mut ltp = 0;
        for y in 0..bm.h {
            if tpgdon {
                let same = u32::from(
                    y > 0 && bm.row(y) == bm.row(y - 1)
                        || y == 0 && bm.row(0).iter().all(|b| *b == 0),
                );
                e.code(&mut cx[sltp], same ^ ltp);
                ltp = same;
                if same == 1 {
                    continue;
                }
            }
            for x in 0..bm.w {
                let c = context(bm, x as i64, y as i64, template, at);
                e.code(&mut cx[c], bm.get(x as i64, y as i64));
            }
        }
        e.finish()
    }

    /// One segment: header (short forms, page 1) and data.
    fn segment(number: u32, kind: u8, refs: &[u8], data: &[u8]) -> Vec<u8> {
        let mut s = number.to_be_bytes().to_vec();
        s.push(kind);
        s.push((refs.len() as u8) << 5);
        s.extend_from_slice(refs);
        s.push(1);
        s.extend((data.len() as u32).to_be_bytes());
        s.extend_from_slice(data);
        s
    }

    fn page_info(w: u32, h: u32, flags: u8) -> Vec<u8> {
        let mut d = Vec::new();
        for v in [w, h, 0, 0] {
            d.extend(v.to_be_bytes());
        }
        d.push(flags);
        d.extend([0, 0]);
        segment(0, 48, &[], &d)
    }

    /// A region segment information field.
    fn region_info(w: u32, h: u32, x: u32, y: u32, op: u8) -> Vec<u8> {
        let mut d = Vec::new();
        for v in [w, h, x, y] {
            d.extend(v.to_be_bytes());
        }
        d.push(op);
        d
    }

    /// The PDF samples of a bitmap: rows packed, 0 for black.
    fn samples(bm: &Bitmap) -> Vec<u8> {
        let mut out = bm.data.iter().map(|b| !b).collect::<Vec<u8>>();
        if !bm.w.is_multiple_of(8) {
            for row in out.chunks_exact_mut(bm.stride) {
                *row.last_mut().unwrap() |= 0xFF >> (bm.w % 8);
            }
        }
        out
    }

    /// Generic regions in every template, with and without typical
    /// prediction, nominal and moved adaptive pixels, through whole
    /// streams: segment headers, page information and composition.
    #[test]
    fn generic_regions_round_trip() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        let moved: At = [(-2, -1), (1, -2), (-4, -1), (0, -2)];
        for template in 0..4u8 {
            for tpgdon in [false, true] {
                for at in [NOMINAL_AT, moved] {
                    let at = if template == 0 {
                        at
                    } else {
                        // One adaptive pixel; its nominal place.
                        let first = if at == NOMINAL_AT {
                            [(3, -1), (3, -1), (2, -1), (2, -1)][usize::from(template)]
                        } else {
                            at[0]
                        };
                        [first, (0, 0), (0, 0), (0, 0)]
                    };
                    for (w, h) in [(1, 1), (7, 3), (37, 20), (64, 9), (130, 41)] {
                        let bm = image(&mut rng, w, h);
                        let mut d = region_info(w as u32, h as u32, 0, 0, 0);
                        d.push((template << 1) | if tpgdon { 8 } else { 0 });
                        for (x, y) in at.iter().take(if template == 0 { 4 } else { 1 }) {
                            d.extend([*x as u8, *y as u8]);
                        }
                        d.extend(encode_generic(&bm, template, tpgdon, &at));
                        let mut stream = page_info(w as u32, h as u32, 0);
                        stream.extend(segment(1, 38, &[], &d));
                        stream.extend(segment(2, 49, &[], &[]));
                        let got = decode(&stream, None).unwrap();
                        assert_eq!((got.width, got.height), (w, h));
                        assert_eq!(
                            got.data,
                            samples(&bm),
                            "template {template} tpgdon {tpgdon} at {at:?} {w}x{h}"
                        );
                    }
                }
            }
        }
    }

    /// Template 0's fast path gives what context-by-context decoding
    /// gives, on arbitrary data.
    #[test]
    fn template_0_fast_path_matches() {
        let mut rng = Rng(0x1234_5678_9ABC_DEF1);
        for (w, h) in [(1, 3), (8, 4), (13, 7), (100, 30), (257, 5)] {
            let data: Vec<u8> = (0..400).map(|_| rng.next() as u8).collect();
            let mut mq = Mq::new(&data);
            let mut cx = generic_cx(0);
            let p = GenericParams {
                w,
                h,
                template: 0,
                tpgdon: false,
                at: NOMINAL_AT,
            };
            let fast = generic(&mut mq, &mut cx, &p, &mut 0).unwrap();
            let mut mq = Mq::new(&data);
            let mut cx = generic_cx(0);
            let mut slow = Bitmap::new(w, h, 0).unwrap();
            for y in 0..h {
                for x in 0..w {
                    let c = context(&slow, x as i64, y as i64, 0, &NOMINAL_AT);
                    let b = mq.bit(&mut cx[c]);
                    slow.set(x, y, b);
                }
            }
            assert_eq!(fast, slow, "{w}x{h}");
        }
    }

    /// An MMR generic region (written by hand, T.6) placed on a page
    /// with the default pixel 1, combined by XOR at an offset.
    #[test]
    fn mmr_region_on_a_page() {
        // 8 × 2, each row black at 0–3: horizontal mode (001, white 0,
        // black 4) then V0, and V0 V0 V0 for the second row.
        let mmr = [0x26, 0xAF, 0xC0];
        let mut d = region_info(8, 2, 0, 0, 0);
        d.push(1);
        d.extend(mmr);
        let mut stream = page_info(8, 2, 0);
        stream.extend(segment(1, 38, &[], &d));
        stream.extend(segment(2, 49, &[], &[]));
        let got = decode(&stream, None).unwrap();
        assert_eq!((got.width, got.height, got.data), (8, 2, vec![0x0F, 0x0F]));
        // A black page (flags bit 2), the region XORed at x = 2, y = 1.
        let mut d = region_info(8, 2, 2, 1, 2);
        d.push(1);
        d.extend(mmr);
        let mut stream = page_info(12, 3, 4);
        stream.extend(segment(1, 38, &[], &d));
        let got = decode(&stream, None).unwrap();
        // Rows: all black; black except white at 2–5; the same.
        assert_eq!(got.data, vec![0x00, 0x0F, 0x3C, 0x0F, 0x3C, 0x0F]);
    }

    /// Unknown sizes: a page of unknown height grows with its stripes,
    /// and an immediate region of unknown length ends at its marker and
    /// row count (§7.2.7).
    #[test]
    fn unknown_heights_and_lengths() {
        let mut rng = Rng(77);
        let bm = image(&mut rng, 20, 6);
        let mut d = region_info(20, 0xFFFF_FFFF, 0, 0, 0);
        d.push(0);
        for (x, y) in NOMINAL_AT {
            d.extend([x as u8, y as u8]);
        }
        d.extend(encode_generic(&bm, 0, false, &NOMINAL_AT));
        d.extend(6u32.to_be_bytes());
        let mut seg = segment(1, 38, &[], &d);
        // Data length 0xFFFFFFFF.
        seg[7..11].copy_from_slice(&[0xFF; 4]);
        let mut stream = page_info(20, 0xFFFF_FFFF, 0);
        stream.extend(seg);
        stream.extend(segment(2, 50, &[], &5u32.to_be_bytes()));
        stream.extend(segment(3, 49, &[], &[]));
        let got = decode(&stream, None).unwrap();
        assert_eq!((got.width, got.height), (20, 6));
        assert_eq!(got.data, samples(&bm));
    }

    /// Damaged, truncated or unsupported data gives `None`, never a
    /// panic, and huge sizes are refused before allocating.
    #[test]
    fn damaged_data_is_refused() {
        let mut rng = Rng(5);
        let bm = image(&mut rng, 30, 10);
        let mut d = region_info(30, 10, 0, 0, 0);
        d.push(0);
        for (x, y) in NOMINAL_AT {
            d.extend([x as u8, y as u8]);
        }
        d.extend(encode_generic(&bm, 0, false, &NOMINAL_AT));
        let mut stream = page_info(30, 10, 0);
        stream.extend(segment(1, 38, &[], &d));
        for n in (0..stream.len()).step_by(3) {
            let _ = decode(&stream[..n], None);
        }
        for _ in 0..2000 {
            let mut s = stream.clone();
            let i = rng.next() as usize % s.len();
            s[i] = rng.next() as u8;
            let t = std::time::Instant::now();
            let _ = decode(&s, None);
            assert!(t.elapsed().as_secs() < 5, "byte {i} = {:#x}", s[i]);
        }
        // A region of 2³² × 2³² pixels.
        let mut d = region_info(u32::MAX - 1, u32::MAX - 1, 0, 0, 0);
        d.push(1);
        let mut s = page_info(8, 8, 0);
        s.extend(segment(1, 38, &[], &d));
        assert!(decode(&s, None).is_none());
        // A region 0 pixels wide and 2³² − 2 high: no pixels, but its
        // rows would still be visited.
        let mut d = region_info(0, u32::MAX - 1, 0, 0, 0);
        d.push(0);
        d.extend([3, 0xFF, 0xFD, 0xFF, 2, 0xFE, 0xFE, 0xFE]);
        let mut s = page_info(8, 8, 0);
        s.extend(segment(1, 38, &[], &d));
        assert!(decode(&s, None).is_none());
        // A halftone region: not supported yet.
        let mut s = page_info(8, 8, 0);
        s.extend(segment(1, 22, &[], &region_info(8, 8, 0, 0, 0)));
        assert!(decode(&s, None).is_none());
        assert!(decode(&[], None).is_none());
    }

    /// Decodes JBIG2 streams against an independent decoder (poppler's
    /// `pdfimages`, black box, D7): `$QUIRE_JBIG2_IN` holds `<name>.jb2e`
    /// streams (with `<name>.jb2g` globals where there are any) and the
    /// pages in `<name>.pbm`, as `pdfimages -jbig2` and `pdfimages` write
    /// them. `pdfimages` writes some pages inverted (it applies the
    /// image's `/Decode` or mask polarity), so either polarity passes
    /// (D112).
    #[test]
    #[ignore]
    fn decodes_external_vectors() {
        let Ok(dir) = std::env::var("QUIRE_JBIG2_IN") else {
            return;
        };
        let mut checked = 0;
        for e in std::fs::read_dir(&dir).unwrap() {
            let path = e.unwrap().path();
            if path.extension().and_then(|x| x.to_str()) != Some("jb2e") {
                continue;
            }
            let Ok(pbm) = std::fs::read(path.with_extension("pbm")) else {
                continue;
            };
            let data = std::fs::read(&path).unwrap();
            let globals = std::fs::read(path.with_extension("jb2g")).ok();
            let got = decode(&data, globals.as_deref())
                .unwrap_or_else(|| panic!("{} not decoded", path.display()));
            // P4 header: magic, width, height, then one whitespace byte.
            let mut fields = Vec::new();
            let mut i = 0;
            while fields.len() < 3 {
                while pbm[i].is_ascii_whitespace() {
                    i += 1;
                }
                let start = i;
                while !pbm[i].is_ascii_whitespace() {
                    i += 1;
                }
                fields.push(String::from_utf8_lossy(&pbm[start..i]).into_owned());
            }
            let (w, h): (usize, usize) = (fields[1].parse().unwrap(), fields[2].parse().unwrap());
            assert_eq!((got.width, got.height), (w, h), "{}", path.display());
            let want = &pbm[i + 1..];
            let mask = |x: usize, b: u8| {
                if x + 1 == w.div_ceil(8) && w % 8 != 0 {
                    b & !(0xFF >> (w % 8))
                } else {
                    b
                }
            };
            let stride = w.div_ceil(8);
            let same = |invert: bool| {
                got.data.iter().zip(want).enumerate().all(|(i, (g, p))| {
                    // PBM's 1 is black, a PDF sample's 0.
                    let g = if invert { *g } else { !*g };
                    mask(i % stride, g) == mask(i % stride, *p)
                })
            };
            assert!(same(false) || same(true), "{}", path.display());
            checked += 1;
        }
        assert!(checked > 0);
    }
}
