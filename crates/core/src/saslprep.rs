//! SASLprep (RFC 4013), the stringprep profile (RFC 3454) that prepares
//! AES-256 passwords (§7.6.4.3.3), on Unicode 3.2 as RFC 3454 defines it
//! (D80). Replaces the `stringprep` crate, whose Unicode tables were about
//! 150 KB of the WASM build; these are packed (D70) by
//! `scripts/gen-saslprep.py`.

use std::sync::OnceLock;

use crate::packed;

/// The tables, unpacked on first use.
struct Tables {
    b1: Vec<u32>,
    c12: Vec<u32>,
    prohibited: Vec<[u32; 2]>,
    unassigned: Vec<[u32; 2]>,
    rand_al: Vec<[u32; 2]>,
    l: Vec<[u32; 2]>,
    ccc: Vec<[u32; 3]>,
    keys: Vec<u32>,
    offsets: Vec<u32>,
    values: Vec<u32>,
    compose: Vec<[u32; 3]>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    // Everything is copied out of the sections, so the inflated data needn't
    // outlive this (with `packed::sections` it would leak, unreferenced).
    T.get_or_init(|| {
        packed::with_sections(include_bytes!("saslprep.bin"), |s| {
            let u = |i: usize| packed::u32s(s.get(i).copied());
            let d = |i: usize| delta_varints(s.get(i).copied().unwrap_or_default());
            let pairs = |i: usize| d(i).as_chunks::<2>().0.to_vec();
            let triples = |v: Vec<u32>| v.as_chunks::<3>().0.to_vec();
            Tables {
                b1: d(0),
                c12: d(1),
                prohibited: pairs(2),
                unassigned: pairs(3),
                rand_al: pairs(4),
                l: pairs(5),
                ccc: triples(u(6)),
                keys: d(7),
                offsets: d(8),
                values: u(9),
                compose: triples(u(10)),
            }
        })
    })
}

/// A sorted section stored as LEB128 differences (`gen-saslprep.py`).
fn delta_varints(bytes: &[u8]) -> Vec<u32> {
    let (mut out, mut prev, mut v, mut shift) = (Vec::new(), 0u32, 0u32, 0u32);
    for &b in bytes {
        v |= u32::from(b & 0x7F).checked_shl(shift).unwrap_or(0);
        shift = shift.saturating_add(7);
        if b & 0x80 == 0 {
            prev = prev.saturating_add(v);
            out.push(prev);
            (v, shift) = (0, 0);
        }
    }
    out
}

/// Whether `c` lies in one of the sorted, disjoint `[start, end]` ranges.
fn in_ranges(ranges: &[[u32; 2]], c: u32) -> bool {
    let i = ranges.partition_point(|[_, end]| *end < c);
    ranges.get(i).is_some_and(|[start, _]| *start <= c)
}

fn ccc(t: &Tables, c: u32) -> u32 {
    let i = t.ccc.partition_point(|[_, end, _]| *end < c);
    match t.ccc.get(i) {
        Some([start, _, class]) if *start <= c => *class,
        _ => 0,
    }
}

// Hangul syllables (Unicode 3.2, §3.12).
const S_BASE: u32 = 0xAC00;
const L_BASE: u32 = 0x1100;
const V_BASE: u32 = 0x1161;
const T_BASE: u32 = 0x11A7;
const L_COUNT: u32 = 19;
const V_COUNT: u32 = 21;
const T_COUNT: u32 = 28;
const N_COUNT: u32 = V_COUNT * T_COUNT;
const S_COUNT: u32 = L_COUNT * N_COUNT;

/// Append `c`'s full compatibility decomposition to `out`.
// The Hangul arithmetic stays within the syllable block's bounds.
#[allow(clippy::arithmetic_side_effects)]
fn decompose(t: &Tables, c: u32, out: &mut Vec<u32>) {
    if (S_BASE..S_BASE + S_COUNT).contains(&c) {
        let s = c - S_BASE;
        out.push(L_BASE + s / N_COUNT);
        out.push(V_BASE + (s % N_COUNT) / T_COUNT);
        if !s.is_multiple_of(T_COUNT) {
            out.push(T_BASE + s % T_COUNT);
        }
        return;
    }
    match t.keys.binary_search(&c) {
        Ok(i) => {
            let range = |j: usize| t.offsets.get(j).map(|o| *o as usize);
            if let (Some(a), Some(b)) = (range(i), range(i.saturating_add(1))) {
                out.extend_from_slice(t.values.get(a..b).unwrap_or_default());
            }
        }
        Err(_) => out.push(c),
    }
}

/// The compatibility decomposition of one character (UAX #15), where it
/// has one: how text extraction turns Arabic presentation forms back into
/// letters.
pub(crate) fn compat_decomposition(c: char) -> Option<Vec<char>> {
    let t = tables();
    t.keys.binary_search(&u32::from(c)).ok()?;
    let mut out = Vec::new();
    decompose(t, u32::from(c), &mut out);
    Some(out.into_iter().filter_map(char::from_u32).collect())
}

/// The primary composite of `a` and `b`, if any.
// The Hangul arithmetic stays within the jamo and syllable blocks.
#[allow(clippy::arithmetic_side_effects)]
fn compose(t: &Tables, a: u32, b: u32) -> Option<u32> {
    if (L_BASE..L_BASE + L_COUNT).contains(&a) && (V_BASE..V_BASE + V_COUNT).contains(&b) {
        return Some(S_BASE + ((a - L_BASE) * V_COUNT + (b - V_BASE)) * T_COUNT);
    }
    if (S_BASE..S_BASE + S_COUNT).contains(&a)
        && (a - S_BASE).is_multiple_of(T_COUNT)
        && (T_BASE + 1..T_BASE + T_COUNT).contains(&b)
    {
        return Some(a + (b - T_BASE));
    }
    let i = t.compose.partition_point(|[x, y, _]| (*x, *y) < (a, b));
    match t.compose.get(i) {
        Some([x, y, c]) if (*x, *y) == (a, b) => Some(*c),
        _ => None,
    }
}

/// NFKC (UAX #15): full compatibility decomposition, canonical ordering,
/// then canonical composition.
fn nfkc(t: &Tables, input: &[u32]) -> Vec<u32> {
    let mut d = Vec::with_capacity(input.len());
    for &c in input {
        decompose(t, c, &mut d);
    }
    // Canonical ordering: a stable sort of each run of non-starters.
    let mut i = 0;
    while i < d.len() {
        let start = i;
        while d.get(i).is_some_and(|c| ccc(t, *c) != 0) {
            i = i.saturating_add(1);
        }
        // An insertion sort: runs are a few marks long, and the standard
        // sort would add 10 KB of WASM (D99).
        if let Some(run) = d.get_mut(start..i) {
            for a in 1..run.len() {
                let mut b = a;
                while b > 0 {
                    let (Some(&x), Some(&y)) = (run.get(b.saturating_sub(1)), run.get(b)) else {
                        break;
                    };
                    if ccc(t, x) <= ccc(t, y) {
                        break;
                    }
                    run.swap(b.saturating_sub(1), b);
                    b = b.saturating_sub(1);
                }
            }
        }
        i = i.saturating_add(1).max(start.saturating_add(1));
    }
    // Composition: each character joins the last starter unless a
    // character between them blocks it (has class 0 or one at least its
    // own).
    let mut out: Vec<u32> = Vec::with_capacity(d.len());
    let mut starter: Option<usize> = None;
    // The class of the last character after the starter; `None` when the
    // next character is right after it.
    let mut last: Option<u32> = None;
    for c in d {
        let class = ccc(t, c);
        if let Some(s) = starter {
            let open = match last {
                None => true,
                Some(l) => l != 0 && l < class,
            };
            if open
                && let Some(slot) = out.get_mut(s)
                && let Some(comp) = compose(t, *slot, c)
            {
                *slot = comp;
                continue;
            }
        }
        if class == 0 {
            starter = Some(out.len());
            last = None;
        } else {
            last = Some(class);
        }
        out.push(c);
    }
    out
}

/// SASLprep `s`, or `None` where RFC 4013 rejects it.
pub(crate) fn saslprep(s: &str) -> Option<String> {
    let control = |c: char| matches!(c, '\0'..='\u{1F}' | '\u{7F}');
    if s.chars().all(|c| c.is_ascii() && !control(c)) {
        return Some(s.to_owned());
    }
    let t = tables();
    // 2.1 Mapping: B.1 to nothing, C.1.2 to a space.
    let mapped: Vec<u32> = s
        .chars()
        .map(u32::from)
        .filter(|c| t.b1.binary_search(c).is_err())
        .map(|c| {
            if t.c12.binary_search(&c).is_ok() {
                0x20
            } else {
                c
            }
        })
        .collect();
    // 2.2 Normalisation.
    let n = nfkc(t, &mapped);
    // 2.3 Prohibited output.
    if n.iter().any(|c| in_ranges(&t.prohibited, *c)) {
        return None;
    }
    // 2.4 Bidirectional text (RFC 3454 §6): with any RandALCat character,
    // no LCat one, and RandALCat first and last.
    if n.iter().any(|c| in_ranges(&t.rand_al, *c)) {
        let ends = n.first().zip(n.last());
        if n.iter().any(|c| in_ranges(&t.l, *c))
            || !ends.is_some_and(|(a, b)| in_ranges(&t.rand_al, *a) && in_ranges(&t.rand_al, *b))
        {
            return None;
        }
    }
    // 2.5 Unassigned code points (A.1).
    if n.iter().any(|c| in_ranges(&t.unassigned, *c)) {
        return None;
    }
    n.into_iter().map(char::from_u32).collect()
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    #[test]
    fn tables_load() {
        let t = tables();
        assert!(t.b1.len() > 20 && t.c12.len() > 10, "mapping tables");
        assert!(t.keys.len() > 3000 && t.offsets.len() == t.keys.len() + 1);
        assert!(t.compose.len() > 900 && t.ccc.len() > 100);
        assert!(!t.prohibited.is_empty() && !t.unassigned.is_empty());
    }

    #[test]
    fn rfc4013_examples() {
        // RFC 4013 §3.
        assert_eq!(saslprep("I\u{AD}X").as_deref(), Some("IX"));
        assert_eq!(saslprep("user").as_deref(), Some("user"));
        assert_eq!(saslprep("USER").as_deref(), Some("USER"));
        assert_eq!(saslprep("\u{AA}").as_deref(), Some("a"));
        assert_eq!(saslprep("\u{2168}").as_deref(), Some("IX"));
        assert_eq!(saslprep("\u{7}"), None);
        assert_eq!(saslprep("\u{627}1"), None);
        // A no-break space becomes a space; e + combining acute composes.
        assert_eq!(saslprep("a\u{A0}b").as_deref(), Some("a b"));
        assert_eq!(saslprep("e\u{301}").as_deref(), Some("\u{E9}"));
        // Hangul jamo compose into a syllable.
        assert_eq!(
            saslprep("\u{1100}\u{1161}\u{11A8}").as_deref(),
            Some("\u{AC01}")
        );
    }

    /// Every vector `scripts/gen-saslprep.py` made with Python's Unicode
    /// 3.2 reference: single code points the tables concern, combining
    /// sequences, Hangul, and random mixes.
    #[test]
    fn matches_reference_vectors() {
        let z = include_bytes!("../tests/data/saslprep-vectors.bin");
        let (raw, end) = crate::flate::inflate_capped(z, 1 << 26);
        assert!(matches!(end, crate::flate::End::Complete));
        let words: Vec<u32> = raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect();
        let (mut i, mut n, mut bad) = (0, 0, Vec::new());
        while i < words.len() {
            let len = words[i] as usize;
            let input: String = words[i + 1..i + 1 + len]
                .iter()
                .map(|c| char::from_u32(*c).unwrap())
                .collect();
            i += 1 + len;
            let olen = words[i] as usize;
            let out = &words[i + 1..i + 1 + olen];
            i += 1 + olen;
            let want: Option<String> = if out == [u32::MAX] {
                None
            } else {
                Some(out.iter().map(|c| char::from_u32(*c).unwrap()).collect())
            };
            if saslprep(&input) != want && bad.len() < 10 {
                bad.push((input.escape_unicode().to_string(), want, saslprep(&input)));
            }
            n += 1;
        }
        assert!(n > 10_000, "{n} vectors");
        assert!(bad.is_empty(), "{bad:?}");
    }
}
