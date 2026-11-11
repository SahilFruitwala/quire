//! Fast 128-bit non-cryptographic hash for the second `/ID` element (D15).
//! `/ID` only has to identify a file, not resist attack, and MD5 over the
//! whole output was the largest cost of a save. Four independent 64-bit
//! lanes (multiply-rotate) let the CPU work on 32 bytes at a time; a
//! splitmix64 finalizer spreads every input bit across the output.

const P1: u64 = 0x9e37_79b9_7f4a_7c15;
const P2: u64 = 0xc2b2_ae3d_27d4_eb4f;

#[inline(always)]
fn round(lane: u64, w: u64) -> u64 {
    lane.wrapping_add(w.wrapping_mul(P2))
        .rotate_left(31)
        .wrapping_mul(P1)
}

#[inline(always)]
fn fmix(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// 16-byte digest of `data`; deterministic across platforms.
pub fn digest(data: &[u8]) -> [u8; 16] {
    let mut lanes: [u64; 4] = [P1, P2, !P1, !P2];
    let (blocks, rest) = data.as_chunks::<32>();
    for block in blocks {
        for (lane, w) in lanes.iter_mut().zip(block.as_chunks::<8>().0) {
            *lane = round(*lane, u64::from_le_bytes(*w));
        }
    }
    // Tail: zero-padded to a block; the length below tells paddings apart.
    let mut tail = [0u8; 32];
    for (t, b) in tail.iter_mut().zip(rest) {
        *t = *b;
    }
    for (lane, w) in lanes.iter_mut().zip(tail.as_chunks::<8>().0) {
        *lane = round(*lane, u64::from_le_bytes(*w));
    }
    let len = data.len() as u64;
    let [a, b, c, d] = lanes;
    let hi =
        fmix(a.rotate_left(1) ^ b.rotate_left(7) ^ c.rotate_left(12) ^ d.rotate_left(18) ^ len);
    let lo = fmix(hi ^ a ^ c.wrapping_mul(P1) ^ b.wrapping_mul(P2) ^ d.rotate_left(29));
    let mut out = [0u8; 16];
    if let Some((h, l)) = out.split_first_chunk_mut::<8>() {
        *h = hi.to_le_bytes();
        if let Some(l) = l.first_chunk_mut::<8>() {
            *l = lo.to_le_bytes();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::digest;
    use std::collections::BTreeSet;

    #[test]
    fn deterministic_and_length_sensitive() {
        assert_eq!(digest(b"abc"), digest(b"abc"));
        // Same bytes after zero padding must still differ by length.
        assert_ne!(digest(b""), digest(&[0]));
        assert_ne!(digest(&[0; 31]), digest(&[0; 32]));
    }

    #[test]
    fn single_bit_changes_spread() {
        let base = vec![0x55u8; 1000];
        let h0 = digest(&base);
        let mut seen = BTreeSet::from([h0]);
        for byte in [0usize, 31, 32, 500, 999] {
            for bit in 0..8 {
                let mut v = base.clone();
                if let Some(b) = v.get_mut(byte) {
                    *b ^= 1 << bit;
                }
                let h = digest(&v);
                let diff: u32 = h.iter().zip(h0).map(|(a, b)| (a ^ b).count_ones()).sum();
                assert!(
                    (32..=96).contains(&diff),
                    "byte {byte} bit {bit}: {diff} bits"
                );
                assert!(seen.insert(h));
            }
        }
    }

    /// Pins the output so a change to the algorithm (and thus every saved
    /// file's /ID) is deliberate.
    #[test]
    fn pinned() {
        let hex: String = digest(b"quire")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(hex, PINNED);
    }
    const PINNED: &str = "d70f0f5bb4f3cba1741bb0e88ecc655b";
}
