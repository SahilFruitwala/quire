//! CCITT fax coding of bilevel images: a Group 4 (ITU-T T.6) encoder
//! (D36), and a decoder for Group 3 one- and two-dimensional (T.4) and
//! Group 4 data, as PDF's `CCITTFaxDecode` describes them (ISO 32000-1
//! §7.4.6, Table 11; #118, D110).
//!
//! Samples are packed 1-bit rows (MSB first, rows padded to a byte), as
//! PDF image samples. A 0 sample is black, which is the `CCITTFaxDecode`
//! default (`/BlackIs1 false`), so the encoder's input survives unchanged.
//! Encoder output ends with EOFB; rows are not byte-aligned.

/// (code bits, length) for run lengths 0–63, white then black.
const WHITE_TERM: [(u16, u8); 64] = [
    (0x35, 8),
    (0x7, 6),
    (0x7, 4),
    (0x8, 4),
    (0xB, 4),
    (0xC, 4),
    (0xE, 4),
    (0xF, 4),
    (0x13, 5),
    (0x14, 5),
    (0x7, 5),
    (0x8, 5),
    (0x8, 6),
    (0x3, 6),
    (0x34, 6),
    (0x35, 6),
    (0x2A, 6),
    (0x2B, 6),
    (0x27, 7),
    (0xC, 7),
    (0x8, 7),
    (0x17, 7),
    (0x3, 7),
    (0x4, 7),
    (0x28, 7),
    (0x2B, 7),
    (0x13, 7),
    (0x24, 7),
    (0x18, 7),
    (0x2, 8),
    (0x3, 8),
    (0x1A, 8),
    (0x1B, 8),
    (0x12, 8),
    (0x13, 8),
    (0x14, 8),
    (0x15, 8),
    (0x16, 8),
    (0x17, 8),
    (0x28, 8),
    (0x29, 8),
    (0x2A, 8),
    (0x2B, 8),
    (0x2C, 8),
    (0x2D, 8),
    (0x4, 8),
    (0x5, 8),
    (0xA, 8),
    (0xB, 8),
    (0x52, 8),
    (0x53, 8),
    (0x54, 8),
    (0x55, 8),
    (0x24, 8),
    (0x25, 8),
    (0x58, 8),
    (0x59, 8),
    (0x5A, 8),
    (0x5B, 8),
    (0x4A, 8),
    (0x4B, 8),
    (0x32, 8),
    (0x33, 8),
    (0x34, 8),
];

const BLACK_TERM: [(u16, u8); 64] = [
    (0x37, 10),
    (0x2, 3),
    (0x3, 2),
    (0x2, 2),
    (0x3, 3),
    (0x3, 4),
    (0x2, 4),
    (0x3, 5),
    (0x5, 6),
    (0x4, 6),
    (0x4, 7),
    (0x5, 7),
    (0x7, 7),
    (0x4, 8),
    (0x7, 8),
    (0x18, 9),
    (0x17, 10),
    (0x18, 10),
    (0x8, 10),
    (0x67, 11),
    (0x68, 11),
    (0x6C, 11),
    (0x37, 11),
    (0x28, 11),
    (0x17, 11),
    (0x18, 11),
    (0xCA, 12),
    (0xCB, 12),
    (0xCC, 12),
    (0xCD, 12),
    (0x68, 12),
    (0x69, 12),
    (0x6A, 12),
    (0x6B, 12),
    (0xD2, 12),
    (0xD3, 12),
    (0xD4, 12),
    (0xD5, 12),
    (0xD6, 12),
    (0xD7, 12),
    (0x6C, 12),
    (0x6D, 12),
    (0xDA, 12),
    (0xDB, 12),
    (0x54, 12),
    (0x55, 12),
    (0x56, 12),
    (0x57, 12),
    (0x64, 12),
    (0x65, 12),
    (0x52, 12),
    (0x53, 12),
    (0x24, 12),
    (0x37, 12),
    (0x38, 12),
    (0x27, 12),
    (0x28, 12),
    (0x58, 12),
    (0x59, 12),
    (0x2B, 12),
    (0x2C, 12),
    (0x5A, 12),
    (0x66, 12),
    (0x67, 12),
];

/// Make-up codes for 64, 128, … 1728.
const WHITE_MAKEUP: [(u16, u8); 27] = [
    (0x1B, 5),
    (0x12, 5),
    (0x17, 6),
    (0x37, 7),
    (0x36, 8),
    (0x37, 8),
    (0x64, 8),
    (0x65, 8),
    (0x68, 8),
    (0x67, 8),
    (0xCC, 9),
    (0xCD, 9),
    (0xD2, 9),
    (0xD3, 9),
    (0xD4, 9),
    (0xD5, 9),
    (0xD6, 9),
    (0xD7, 9),
    (0xD8, 9),
    (0xD9, 9),
    (0xDA, 9),
    (0xDB, 9),
    (0x98, 9),
    (0x99, 9),
    (0x9A, 9),
    (0x18, 6),
    (0x9B, 9),
];

const BLACK_MAKEUP: [(u16, u8); 27] = [
    (0xF, 10),
    (0xC8, 12),
    (0xC9, 12),
    (0x5B, 12),
    (0x33, 12),
    (0x34, 12),
    (0x35, 12),
    (0x6C, 13),
    (0x6D, 13),
    (0x4A, 13),
    (0x4B, 13),
    (0x4C, 13),
    (0x4D, 13),
    (0x72, 13),
    (0x73, 13),
    (0x74, 13),
    (0x75, 13),
    (0x76, 13),
    (0x77, 13),
    (0x52, 13),
    (0x53, 13),
    (0x54, 13),
    (0x55, 13),
    (0x5A, 13),
    (0x5B, 13),
    (0x64, 13),
    (0x65, 13),
];

/// Make-up codes shared by both colours for 1792, 1856, … 2560.
const EXT_MAKEUP: [(u16, u8); 13] = [
    (0x8, 11),
    (0xC, 11),
    (0xD, 11),
    (0x12, 12),
    (0x13, 12),
    (0x14, 12),
    (0x15, 12),
    (0x16, 12),
    (0x17, 12),
    (0x1C, 12),
    (0x1D, 12),
    (0x1E, 12),
    (0x1F, 12),
];

struct Bits {
    out: Vec<u8>,
    acc: u32,
    n: u32,
}

impl Bits {
    fn put(&mut self, code: u16, len: u8) {
        self.acc = (self.acc << len) | u32::from(code);
        self.n = self.n.saturating_add(u32::from(len));
        while self.n >= 8 {
            self.n = self.n.saturating_sub(8);
            self.out.push((self.acc >> self.n) as u8);
        }
        self.acc &= (1u32 << self.n).wrapping_sub(1);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.n > 0 {
            self.out
                .push((self.acc << (8u32.saturating_sub(self.n))) as u8);
        }
        self.out
    }

    fn run(&mut self, mut len: usize, black: bool) {
        let (term, makeup) = if black {
            (&BLACK_TERM, &BLACK_MAKEUP)
        } else {
            (&WHITE_TERM, &WHITE_MAKEUP)
        };
        while len >= 2560 {
            let (c, l) = EXT_MAKEUP[12];
            self.put(c, l);
            len = len.saturating_sub(2560);
        }
        if len >= 64 {
            let m = len / 64;
            let code = if m <= 27 {
                makeup.get(m.saturating_sub(1)).copied()
            } else {
                EXT_MAKEUP.get(m.saturating_sub(28)).copied()
            };
            if let Some((c, l)) = code {
                self.put(c, l);
            }
            len %= 64;
        }
        if let Some((c, l)) = term.get(len) {
            self.put(*c, *l);
        }
    }
}

/// Whether pixel `x` of a packed row is black (sample bit 0).
fn black(row: &[u8], x: usize) -> bool {
    row.get(x / 8)
        .is_some_and(|b| (b >> (7usize.saturating_sub(x % 8))) & 1 == 0)
}

/// Changing elements of a row: positions where the colour differs from the
/// pixel before (the pixel before position 0 is white), then `w` twice as
/// sentinels.
fn changes(row: &[u8], w: usize, out: &mut Vec<usize>) {
    out.clear();
    let mut prev = false;
    for x in 0..w {
        let b = black(row, x);
        if b != prev {
            out.push(x);
            prev = b;
        }
    }
    out.push(w);
    out.push(w);
}

/// Encode `h` rows of `w` packed 1-bit samples as CCITT G4.
pub(crate) fn encode_g4(data: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    let stride = w.checked_add(7)? / 8;
    if w == 0 || data.len() < stride.checked_mul(h)? {
        return None;
    }
    let mut bits = Bits {
        out: Vec::with_capacity(data.len() / 8),
        acc: 0,
        n: 0,
    };
    // The reference line above the first row is all white.
    let mut refc: Vec<usize> = vec![w, w];
    let mut cur: Vec<usize> = Vec::new();
    for row in data.chunks_exact(stride).take(h) {
        changes(row, w, &mut cur);
        // a0 starts on an imaginary white pixel before the row.
        let mut a0: Option<usize> = None;
        let mut color_black = false;
        // First coding-line / reference-line change right of a0; both only
        // move forward because a0 does.
        let mut ci = 0usize;
        let mut lo = 0usize;
        loop {
            let after = |p: usize| a0.is_none_or(|a| p > a);
            while cur.get(ci).is_some_and(|&p| p < w && !after(p)) {
                ci = ci.saturating_add(1);
            }
            let a1 = cur.get(ci).copied().unwrap_or(w).min(w);
            let a2 = cur.get(ci.saturating_add(1)).copied().unwrap_or(w).min(w);
            while refc.get(lo).is_some_and(|&p| p < w && !after(p)) {
                lo = lo.saturating_add(1);
            }
            // b1 has the colour opposite to a0's. Changes alternate, and
            // the first one (index 0) is to black, so parity is colour.
            let mut bi = lo;
            if refc.get(bi).is_some_and(|&p| p < w) && bi.is_multiple_of(2) == color_black {
                bi = bi.saturating_add(1);
            }
            let b1 = refc.get(bi).copied().unwrap_or(w).min(w);
            let b2 = refc.get(bi.saturating_add(1)).copied().unwrap_or(w).min(w);
            if b2 < a1 {
                bits.put(0x1, 4); // pass
                a0 = Some(b2);
            } else {
                let d = (a1 as i64).saturating_sub(b1 as i64);
                if (-3..=3).contains(&d) {
                    let (c, l) = match d {
                        0 => (0x1, 1),
                        1 => (0x3, 3),
                        2 => (0x3, 6),
                        3 => (0x3, 7),
                        -1 => (0x2, 3),
                        -2 => (0x2, 6),
                        _ => (0x2, 7),
                    };
                    bits.put(c, l);
                    a0 = Some(a1);
                    color_black = !color_black;
                } else {
                    bits.put(0x1, 3); // horizontal
                    let start = a0.unwrap_or(0);
                    bits.run(a1.saturating_sub(start), color_black);
                    bits.run(a2.saturating_sub(a1), !color_black);
                    a0 = Some(a2);
                }
            }
            if a0.is_some_and(|a| a >= w) {
                break;
            }
        }
        std::mem::swap(&mut refc, &mut cur);
    }
    // EOFB: two EOLs.
    bits.put(0x1, 12);
    bits.put(0x1, 12);
    Some(bits.finish())
}

/// A `CCITTFaxDecode` filter's `/DecodeParms` (ISO 32000-1 Table 11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FaxParams {
    /// Below 0: Group 4. 0: Group 3 one-dimensional. Above 0: Group 3 with
    /// one- and two-dimensional rows, each EOL followed by a tag bit.
    pub k: i64,
    pub columns: usize,
    /// Rows to produce: `/Rows`, else the image's height.
    pub rows: usize,
    pub byte_align: bool,
    pub black_is_1: bool,
}

/// Longest code, in bits: black make-up codes reach 13.
const PEEK: u32 = 13;

/// Code → (run, length) for one colour, indexed by the next 13 bits.
/// Make-up runs are 64 and up; length 0 marks no code.
fn run_table(black: bool) -> Vec<(u16, u8)> {
    let (term, makeup) = if black {
        (&BLACK_TERM, &BLACK_MAKEUP)
    } else {
        (&WHITE_TERM, &WHITE_MAKEUP)
    };
    let mut t = vec![(0u16, 0u8); 1 << PEEK];
    let codes = term
        .iter()
        .enumerate()
        .map(|(i, c)| (i, *c))
        .chain(
            makeup
                .iter()
                .enumerate()
                .map(|(i, c)| (i.saturating_add(1).saturating_mul(64), *c)),
        )
        .chain(
            EXT_MAKEUP
                .iter()
                .enumerate()
                .map(|(i, c)| (i.saturating_mul(64).saturating_add(1792), *c)),
        );
    for (run, (code, len)) in codes {
        let shift = PEEK.saturating_sub(u32::from(len));
        let base = usize::from(code) << shift;
        for e in t.iter_mut().skip(base).take(1 << shift) {
            *e = (u16::try_from(run).unwrap_or(0), len);
        }
    }
    t
}

/// A big-endian bit reader; reads past the end give zeros.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    /// The next `n` bits (1–25), from the four bytes around the reader.
    fn peek(&self, n: u32) -> u32 {
        let at = self.pos / 8;
        let word = (0..4).fold(0u32, |w, i| {
            (w << 8) | u32::from(self.data.get(at.saturating_add(i)).copied().unwrap_or(0))
        });
        (word << (self.pos % 8)) >> 32u32.saturating_sub(n.clamp(1, 25))
    }

    fn skip(&mut self, n: u32) {
        self.pos = self.pos.saturating_add(n as usize);
    }

    fn done(&self) -> bool {
        self.pos >= self.data.len().saturating_mul(8)
    }

    fn align(&mut self) {
        self.pos = self.pos.div_ceil(8).saturating_mul(8);
    }

    /// An EOL (eleven or more zeros, then a 1, so fill bits are allowed)
    /// at the reader: consumed if there, and reported.
    fn eol(&mut self) -> bool {
        let mut zeros = 0usize;
        while zeros < 64 && !self.done() && self.peek_at(zeros) == 0 {
            zeros = zeros.saturating_add(1);
        }
        if zeros >= 11 && self.peek_at(zeros) == 1 {
            self.pos = self.pos.saturating_add(zeros).saturating_add(1);
            true
        } else {
            false
        }
    }

    fn peek_at(&self, i: usize) -> u8 {
        let p = self.pos.saturating_add(i);
        self.data
            .get(p / 8)
            .map_or(0, |b| (b >> 7usize.saturating_sub(p % 8)) & 1)
    }

    /// One run: make-up codes, then a terminating code.
    fn run(&mut self, table: &[(u16, u8)]) -> Option<usize> {
        let mut total = 0usize;
        loop {
            let &(run, len) = table.get(self.peek(PEEK) as usize)?;
            if len == 0 {
                return None;
            }
            self.skip(u32::from(len));
            total = total.checked_add(usize::from(run))?;
            if run < 64 {
                return Some(total);
            }
        }
    }
}

/// One one-dimensional (Modified Huffman) row into `cur`: the changing
/// elements below `w`.
fn row_1d(
    r: &mut Reader<'_>,
    tables: &[Vec<(u16, u8)>; 2],
    w: usize,
    cur: &mut Vec<usize>,
) -> Option<()> {
    let mut x = 0usize;
    let mut black = false;
    while x < w {
        x = x.checked_add(r.run(tables.get(usize::from(black))?)?)?;
        if x < w {
            cur.push(x);
        }
        black = !black;
    }
    Some(())
}

/// One two-dimensional row (T.4 §4.2, T.6) against the reference row's
/// changing elements `refc` (ending in two `w` sentinels).
fn row_2d(
    r: &mut Reader<'_>,
    tables: &[Vec<(u16, u8)>; 2],
    w: usize,
    refc: &[usize],
    cur: &mut Vec<usize>,
) -> Option<()> {
    // a0 starts on an imaginary white pixel before the row.
    let mut a0: Option<usize> = None;
    let mut black = false;
    // First reference change right of a0; it only moves forward.
    let mut lo = 0usize;
    let after = |a0: Option<usize>, p: usize| a0.is_none_or(|a| p > a);
    loop {
        while refc.get(lo).is_some_and(|&p| p < w && !after(a0, p)) {
            lo = lo.saturating_add(1);
        }
        // b1 has the colour opposite to a0's: changes alternate and the
        // first (index 0) is to black, so parity is colour.
        let mut bi = lo;
        if refc.get(bi).is_some_and(|&p| p < w) && bi.is_multiple_of(2) == black {
            bi = bi.saturating_add(1);
        }
        let b1 = refc.get(bi).copied().unwrap_or(w).min(w);
        let b2 = refc.get(bi.saturating_add(1)).copied().unwrap_or(w).min(w);
        let code = r.peek(7);
        let start = a0.unwrap_or(0);
        if code >= 0x40 {
            // V0
            r.skip(1);
            a0 = Some(vertical(cur, start, b1, 0, w)?);
            black = !black;
        } else if code >= 0x20 {
            // 011 VR1, 010 VL1
            r.skip(3);
            let d = if code >= 0x30 { 1 } else { -1 };
            a0 = Some(vertical(cur, start, b1, d, w)?);
            black = !black;
        } else if code >= 0x10 {
            // 001: horizontal, two runs.
            r.skip(3);
            let r1 = r.run(tables.get(usize::from(black))?)?;
            let r2 = r.run(tables.get(usize::from(!black))?)?;
            let a1 = start.checked_add(r1)?.min(w);
            let a2 = a1.checked_add(r2)?.min(w);
            for a in [a1, a2] {
                if a < w {
                    cur.push(a);
                }
            }
            a0 = Some(a2);
        } else if code >= 0x08 {
            // 0001: pass.
            r.skip(4);
            a0 = Some(b2);
        } else if code >= 0x04 {
            // 000011 VR2, 000010 VL2
            r.skip(6);
            let d = if code >= 0x06 { 2 } else { -2 };
            a0 = Some(vertical(cur, start, b1, d, w)?);
            black = !black;
        } else if code >= 0x02 {
            // 0000011 VR3, 0000010 VL3
            r.skip(7);
            let d = if code >= 0x03 { 3 } else { -3 };
            a0 = Some(vertical(cur, start, b1, d, w)?);
            black = !black;
        } else {
            // Extensions (uncompressed mode) and EOL inside a row.
            return None;
        }
        if a0.is_some_and(|a| a >= w) {
            return Some(());
        }
    }
}

/// A vertical mode: a1 = b1 + d, a change unless it is at the row's end.
fn vertical(cur: &mut Vec<usize>, a0: usize, b1: usize, d: isize, w: usize) -> Option<usize> {
    let a1 = b1.checked_add_signed(d)?;
    if a1 < a0 || a1 > w || cur.last().is_some_and(|&l| a1 < l) {
        return None;
    }
    if a1 < w {
        cur.push(a1);
    }
    Some(a1)
}

/// Decode CCITT fax data to `p.rows` packed rows of `p.columns` samples.
/// Rows the data doesn't reach (it ends, or is damaged) are white, as far
/// as they go; `None` only for parameters no image could have.
pub(crate) fn decode(data: &[u8], p: &FaxParams) -> Option<Vec<u8>> {
    let w = p.columns;
    let stride = w.checked_add(7)? / 8;
    if w == 0 || w > 1 << 20 {
        return None;
    }
    // White is 1 unless /BlackIs1.
    let (white, ink) = if p.black_is_1 {
        (0x00u8, 0xFFu8)
    } else {
        (0xFF, 0x00)
    };
    let mut out = vec![white; stride.checked_mul(p.rows)?];
    let tables = [run_table(false), run_table(true)];
    let mut r = Reader { data, pos: 0 };
    let mut refc: Vec<usize> = vec![w, w];
    let mut cur: Vec<usize> = Vec::new();
    for row in out.chunks_exact_mut(stride) {
        if r.done() {
            break;
        }
        let eol = r.eol();
        if eol && r.peek(12) == 1 {
            // A second EOL: EOFB (Group 4) or RTC (Group 3).
            break;
        }
        if p.byte_align && !eol {
            r.align();
        }
        let two_d = match p.k {
            k if k < 0 => true,
            0 => false,
            _ => {
                let tag = r.peek(1) == 0;
                r.skip(1);
                tag
            }
        };
        cur.clear();
        let ok = if two_d {
            row_2d(&mut r, &tables, w, &refc, &mut cur)
        } else {
            row_1d(&mut r, &tables, w, &mut cur)
        };
        if ok.is_none() {
            break;
        }
        // Black runs lie between change pairs: [c0, c1), [c2, c3), …
        let ends = cur.iter().copied().chain([w, w]);
        let mut it = ends;
        while let (Some(a), Some(b)) = (it.next(), it.next()) {
            fill(row, a.min(w), b.min(w), ink);
        }
        cur.push(w);
        cur.push(w);
        std::mem::swap(&mut refc, &mut cur);
    }
    Some(out)
}

/// [`decode`], and the bytes it used: the rows' data, an EOFB (two EOLs)
/// after it if there is one, and the padding to the next byte. JBIG2
/// halftone regions put several MMR bitmaps one after the other. A copy of
/// `decode` rather than a change to it, so that the core WASM, which has no
/// JBIG2, stays as it was (D197); the test `counted_decode_matches` keeps
/// the two together.
#[cfg(feature = "jbig2")]
pub(crate) fn decode_counted(data: &[u8], p: &FaxParams) -> Option<(Vec<u8>, usize)> {
    let w = p.columns;
    let stride = w.checked_add(7)? / 8;
    if w == 0 || w > 1 << 20 {
        return None;
    }
    // White is 1 unless /BlackIs1.
    let (white, ink) = if p.black_is_1 {
        (0x00u8, 0xFFu8)
    } else {
        (0xFF, 0x00)
    };
    let mut out = vec![white; stride.checked_mul(p.rows)?];
    let tables = [run_table(false), run_table(true)];
    let mut r = Reader { data, pos: 0 };
    let mut refc: Vec<usize> = vec![w, w];
    let mut cur: Vec<usize> = Vec::new();
    let mut ended = false;
    for row in out.chunks_exact_mut(stride) {
        if r.done() {
            break;
        }
        let eol = r.eol();
        if eol && r.peek(12) == 1 {
            // A second EOL: EOFB (Group 4) or RTC (Group 3).
            ended = true;
            r.skip(12);
            break;
        }
        if p.byte_align && !eol {
            r.align();
        }
        let two_d = match p.k {
            k if k < 0 => true,
            0 => false,
            _ => {
                let tag = r.peek(1) == 0;
                r.skip(1);
                tag
            }
        };
        cur.clear();
        let ok = if two_d {
            row_2d(&mut r, &tables, w, &refc, &mut cur)
        } else {
            row_1d(&mut r, &tables, w, &mut cur)
        };
        if ok.is_none() {
            break;
        }
        // Black runs lie between change pairs: [c0, c1), [c2, c3), …
        let ends = cur.iter().copied().chain([w, w]);
        let mut it = ends;
        while let (Some(a), Some(b)) = (it.next(), it.next()) {
            fill(row, a.min(w), b.min(w), ink);
        }
        cur.push(w);
        cur.push(w);
        std::mem::swap(&mut refc, &mut cur);
    }
    if !ended && r.eol() && r.peek(12) == 1 {
        r.skip(12);
    }
    r.align();
    Some((out, (r.pos / 8).min(data.len())))
}

/// Set samples `a..b` of a packed row to `ink`'s bit.
fn fill(row: &mut [u8], a: usize, b: usize, ink: u8) {
    let mut x = a;
    while x < b {
        let Some(byte) = row.get_mut(x / 8) else {
            return;
        };
        let bit = x % 8;
        let n = 8usize.saturating_sub(bit).min(b.saturating_sub(x));
        // The top `n` bits of a byte, moved to start at `bit`.
        let mask = ((0xFFu16 << 8usize.saturating_sub(n)) as u8) >> bit;
        *byte = (*byte & !mask) | (ink & mask);
        x = x.saturating_add(n.max(1));
    }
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

    /// `decode_counted` is `decode` and the bytes used: the same rows on
    /// images and on damaged data, and the length of the whole stream, its
    /// EOFB and padding, when that is all there is.
    #[cfg(feature = "jbig2")]
    #[test]
    fn counted_decode_matches() {
        let mut seed = 0x1357_9BDF_2468_ACE1u64;
        for (w, h) in [(1, 1), (9, 5), (64, 7), (200, 40), (1728, 6)] {
            let img = random_image(&mut seed, w, h);
            let coded = encode_g4(&img, w, h).unwrap();
            let p = FaxParams {
                k: -1,
                columns: w,
                rows: h,
                byte_align: false,
                black_is_1: true,
            };
            let (rows, used) = decode_counted(&coded, &p).unwrap();
            assert_eq!(Some(rows), decode(&coded, &p), "{w}x{h}");
            assert_eq!(used, coded.len(), "{w}x{h}");
            // Something after it: not used.
            let mut more = coded.clone();
            more.extend([0xAA, 0x55]);
            assert_eq!(decode_counted(&more, &p).unwrap().1, coded.len());
            // Without the EOFB (three bytes cover it and its padding).
            let cut = &coded[..coded.len() - 3];
            let (rows, used) = decode_counted(cut, &p).unwrap();
            assert_eq!(Some(rows), decode(cut, &p));
            assert!(used <= cut.len());
            // Damaged data.
            for _ in 0..50 {
                let mut bad = coded.clone();
                let n = seed as usize % bad.len();
                bad[n] ^= (seed >> 9) as u8 | 1;
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let (rows, used) = decode_counted(&bad, &p).unwrap();
                assert_eq!(Some(rows), decode(&bad, &p));
                assert!(used <= bad.len());
            }
        }
    }

    /// Random bilevel rows: runs of mixed lengths, rows sometimes copied
    /// from the one above.
    fn random_image(seed: &mut u64, w: usize, h: usize) -> Vec<u8> {
        let mut rnd = || {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            *seed
        };
        let stride = w.div_ceil(8);
        let mut data = vec![0xFFu8; stride * h];
        for y in 0..h {
            let mut x = 0usize;
            let mut black = rnd() % 2 == 0;
            let long = rnd() % 4 == 0;
            while x < w {
                let run = if long {
                    (rnd() % 3000) as usize + 1
                } else {
                    (rnd() % 12) as usize + 1
                };
                if black {
                    for p in x..(x + run).min(w) {
                        data[y * stride + p / 8] &= !(0x80u8 >> (p % 8));
                    }
                }
                x += run;
                black = !black;
            }
            if y > 0 && rnd() % 3 == 0 {
                let (a, b) = data.split_at_mut(y * stride);
                b[..stride].copy_from_slice(&a[(y - 1) * stride..]);
            }
        }
        data
    }

    fn params(k: i64, w: usize, h: usize) -> FaxParams {
        FaxParams {
            k,
            columns: w,
            rows: h,
            byte_align: false,
            black_is_1: false,
        }
    }

    /// Group 3 one-dimensional data for `data`: each row an optional EOL
    /// (with fill to a byte boundary when `align`) and a `tag` bit (for
    /// K > 0), then its runs.
    fn encode_g3(data: &[u8], w: usize, h: usize, eol: bool, align: bool, tag: bool) -> Vec<u8> {
        let stride = w.div_ceil(8);
        let mut bits = Bits {
            out: Vec::new(),
            acc: 0,
            n: 0,
        };
        for row in data.chunks_exact(stride).take(h) {
            if eol {
                if align {
                    // Fill so the EOL (and tag) ends on a byte boundary.
                    let used = (bits.n + 12 + u32::from(tag)) % 8;
                    if used != 0 {
                        bits.put(0, (8 - used) as u8);
                    }
                }
                bits.put(0x1, 12);
                if tag {
                    bits.put(1, 1);
                }
            } else if align && bits.n > 0 {
                bits.put(0, (8 - bits.n) as u8);
            }
            let mut x = 0;
            let mut b = false;
            while x < w {
                let mut e = x;
                while e < w && black(row, e) == b {
                    e += 1;
                }
                bits.run(e - x, b);
                x = e;
                b = !b;
            }
            if x == 0 {
                bits.run(0, false);
            }
        }
        bits.finish()
    }

    #[test]
    fn decodes_group_4_round_trips() {
        let mut seed = 0x9E37_79B9u64;
        for (w, h) in [
            (1, 1),
            (7, 3),
            (8, 8),
            (9, 5),
            (1728, 20),
            (2561, 4),
            (5000, 6),
            (33, 64),
        ] {
            for _ in 0..6 {
                let data = random_image(&mut seed, w, h);
                let g4 = encode_g4(&data, w, h).unwrap();
                assert_eq!(decode(&g4, &params(-1, w, h)).unwrap(), data, "{w}×{h}");
            }
        }
    }

    #[test]
    fn decodes_group_3_one_dimensional() {
        let mut seed = 0x1234_5678u64;
        for (w, h) in [(1, 2), (13, 4), (1728, 12), (2600, 3)] {
            let data = random_image(&mut seed, w, h);
            for (eol, align) in [(false, false), (true, false), (true, true), (false, true)] {
                let g3 = encode_g3(&data, w, h, eol, align, false);
                let mut p = params(0, w, h);
                p.byte_align = align;
                assert_eq!(
                    decode(&g3, &p).unwrap(),
                    data,
                    "{w}×{h} eol {eol} align {align}"
                );
            }
            // K > 0 with every row one-dimensional (tag 1).
            let g3 = encode_g3(&data, w, h, true, false, true);
            assert_eq!(decode(&g3, &params(1, w, h)).unwrap(), data, "{w}×{h} K=1");
        }
    }

    #[test]
    fn black_is_1_short_data_and_eofb() {
        let mut seed = 0xABCD_EF01u64;
        let (w, h) = (100, 10);
        let data = random_image(&mut seed, w, h);
        let g4 = encode_g4(&data, w, h).unwrap();
        let mut p = params(-1, w, h);
        p.black_is_1 = true;
        let inverted: Vec<u8> = data.iter().map(|b| !b).collect();
        let got = decode(&g4, &p).unwrap();
        // Padding bits of each row stay white (0 with /BlackIs1).
        let stride = w.div_ceil(8);
        for (g, want) in got.chunks(stride).zip(inverted.chunks(stride)) {
            assert_eq!(g[..stride - 1], want[..stride - 1]);
            assert_eq!(g[stride - 1] & 0xF0, want[stride - 1] & 0xF0);
        }
        // More rows asked for than coded: EOFB ends the data, the rest is white.
        let more = decode(&g4, &params(-1, w, h + 5)).unwrap();
        assert_eq!(more[..data.len()], data[..]);
        assert!(more[data.len()..].iter().all(|b| *b == 0xFF));
        // Truncated data: rows decoded so far are kept, the rest is white.
        let cut = decode(&g4[..g4.len() / 2], &params(-1, w, h)).unwrap();
        assert_eq!(cut.len(), data.len());
        assert!(cut[cut.len() - stride..].iter().all(|b| *b == 0xFF));
        // Garbage never panics.
        for junk in [&[0u8; 40][..], &[0xFF; 40], &[0x01, 0x80, 0x00, 0x7F]] {
            for k in [-1, 0, 1] {
                assert_eq!(decode(junk, &params(k, 50, 7)).unwrap().len(), 7 * 7);
            }
        }
        assert!(decode(&g4, &params(-1, 0, 1)).is_none());
    }

    /// Decodes data from an independent encoder (libtiff via Pillow, Group
    /// 3 one- and two-dimensional and Group 4): `$QUIRE_FAX_IN` holds
    /// `<n>_<w>_<h>_<K>.fax` with the expected samples in the matching
    /// `.raw` (D110).
    #[test]
    #[ignore]
    fn decodes_external_vectors() {
        let Ok(dir) = std::env::var("QUIRE_FAX_IN") else {
            return;
        };
        let mut checked = 0;
        for e in std::fs::read_dir(&dir).unwrap() {
            let path = e.unwrap().path();
            if path.extension().and_then(|x| x.to_str()) != Some("fax") {
                continue;
            }
            let stem = path.file_stem().unwrap().to_str().unwrap().to_owned();
            let f: Vec<i64> = stem.split('_').map(|v| v.parse().unwrap()).collect();
            let (w, h, k) = (f[1] as usize, f[2] as usize, f[3]);
            let data = std::fs::read(&path).unwrap();
            let want = std::fs::read(path.with_extension("raw")).unwrap();
            // Pillow writes BlackIsZero TIFFs (a 0 sample is black) and
            // libtiff codes 0 samples as white runs, so these are PDF's
            // `/BlackIs1 true`.
            let mut p = params(k, w, h);
            p.black_is_1 = true;
            assert_eq!(decode(&data, &p).unwrap(), want, "{stem}");
            checked += 1;
        }
        assert!(checked > 0);
    }

    #[test]
    fn all_white_rows_are_v0() {
        // Each all-white row is one V0 (a1 = b1 = w): "1" per row + EOFB.
        let out = encode_g4(&[0xFF; 4], 8, 4).unwrap_or_default();
        assert_eq!(out.first(), Some(&0xF0));
    }

    /// Writes random images and their G4 data to `$QUIRE_G4_OUT` for an
    /// independent decoder (libtiff via PIL) to check.
    #[test]
    #[ignore]
    fn dump_for_external_check() {
        let Ok(dir) = std::env::var("QUIRE_G4_OUT") else {
            return;
        };
        let mut seed = 0x1234_5678u64;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for case in 0..300u32 {
            let w = (rnd() % 3000) as usize + 1;
            let h = (rnd() % 40) as usize + 1;
            let stride = w.div_ceil(8);
            let mode = case % 4;
            let mut data = vec![0xFFu8; stride * h];
            for y in 0..h {
                let mut x = 0usize;
                let mut black = rnd() % 2 == 0;
                while x < w {
                    let run = match mode {
                        0 => (rnd() % 8) as usize + 1,
                        1 => (rnd() % 200) as usize + 1,
                        2 => (rnd() % 3000) as usize + 1,
                        _ => {
                            if rnd() % 3 == 0 {
                                1
                            } else {
                                (rnd() % 40) as usize + 1
                            }
                        }
                    };
                    if black {
                        for p in x..(x + run).min(w) {
                            data[y * stride + p / 8] &= !(0x80u8 >> (p % 8));
                        }
                    }
                    x += run;
                    black = !black;
                }
                // Copy the row above sometimes, so vertical modes dominate.
                if y > 0 && rnd() % 3 == 0 {
                    let (a, b) = data.split_at_mut(y * stride);
                    b[..stride].copy_from_slice(&a[(y - 1) * stride..]);
                }
            }
            let g4 = encode_g4(&data, w, h).unwrap();
            std::fs::write(format!("{dir}/{case}_{w}_{h}.raw"), &data).unwrap();
            std::fs::write(format!("{dir}/{case}_{w}_{h}.g4"), &g4).unwrap();
        }
    }
}
