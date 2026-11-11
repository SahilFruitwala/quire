//! CCITT Group 4 (ITU-T T.6) encoder for bilevel images (D36).
//!
//! Input is packed 1-bit rows (MSB first, rows padded to a byte), as PDF
//! image samples. A 0 sample is coded as black, which is the
//! `CCITTFaxDecode` default (`/BlackIs1 false`), so the samples survive
//! unchanged. Output ends with EOFB; rows are not byte-aligned.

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

#[cfg(test)]
mod tests {
    use super::*;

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
