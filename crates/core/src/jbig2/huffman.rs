//! Huffman coding in JBIG2 (#118, D198): the standard tables of T.88
//! Annex B, custom tables (table segments, §7.4.13, B.2), the symbol ID
//! code of a Huffman text region (§7.4.3.1.7), and the Huffman-coded
//! symbol dictionaries (§6.5) and text regions (§6.4) that use them.
//! Written from the text of T.88, recalled and not re-read.
//!
//! A Huffman-coded stream is read bit by bit, most significant first.
//! Running out of data is damage here (unlike the arithmetic decoder,
//! which keeps what it decoded): every code is at least one bit, so every
//! loop below is bounded by the data's length.

use std::rc::Rc;

use super::{
    Bitmap, Cx, MAX_PIXELS, MAX_SYMBOL, Mq, RefineParams, TextParams, area, code_len,
    draw_instance, export_runs, generic_mmr, refine, refine_cx, spend,
};

/// Longest prefix code: 32 bits.
const MAX_PREFIX: usize = 32;

/// Most lines in a custom table: 2¹⁶. A line takes at least two bits of
/// the segment, so the data bounds them too.
const MAX_LINES: usize = 1 << 16;

/// Most symbols a text region's ID code covers: 2²⁴, as for arithmetic
/// coding (24-bit IDs).
const MAX_SYMBOLS: usize = 1 << 24;

// ---------------------------------------------------------------------------
// Bits

/// A bit reader over a segment's data.
pub(super) struct Bits<'a> {
    d: &'a [u8],
    /// The next bit's position.
    pos: usize,
}

impl<'a> Bits<'a> {
    pub(super) fn new(d: &'a [u8]) -> Bits<'a> {
        Bits { d, pos: 0 }
    }

    /// The next bit; `None` past the end of the data.
    pub(super) fn bit(&mut self) -> Option<u32> {
        let b = *self.d.get(self.pos >> 3)?;
        self.pos = self.pos.saturating_add(1);
        // The bit read is at (pos − 1) % 8 from the top.
        Some(u32::from((b >> (7 ^ (self.pos.wrapping_sub(1) & 7))) & 1))
    }

    /// The next `n` bits (at most 32) as a number, first bit highest.
    pub(super) fn bits(&mut self, n: u32) -> Option<u32> {
        if n > 32 {
            return None;
        }
        let mut v = 0u64;
        for _ in 0..n {
            v = (v << 1) | u64::from(self.bit()?);
        }
        u32::try_from(v).ok()
    }

    /// Skip the rest of the byte.
    pub(super) fn align(&mut self) {
        self.pos = self.pos.saturating_add(7) & !7;
    }

    /// The next `n` whole bytes, after [`align`](Self::align).
    pub(super) fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let start = self.pos.checked_add(7)? >> 3;
        let end = start.checked_add(n)?;
        let s = self.d.get(start..end)?;
        self.pos = end.checked_mul(8)?;
        Some(s)
    }
}

// ---------------------------------------------------------------------------
// Prefix codes (B.3)

/// A set of prefix codes assigned by the canonical rule of B.3: codes of
/// one length follow each other in the order of the entries, and the
/// first of a length follows the last of the one before, shifted.
pub(super) struct Canon {
    /// The first code of each length.
    first: [u64; MAX_PREFIX + 1],
    /// How many codes each length has.
    count: [u32; MAX_PREFIX + 1],
    /// Where each length's entries start in `order`.
    start: [u32; MAX_PREFIX + 1],
    /// The entries with a code, by length and then in order.
    order: Vec<u32>,
    /// The longest code.
    max: usize,
}

impl Canon {
    /// The codes for entries of length `lens` (0: the entry has none).
    /// `None` for a length over 32 bits and for lengths no prefix code has
    /// (more codes than the lengths leave room for). A code that leaves
    /// room over is allowed.
    pub(super) fn new(lens: &[u8]) -> Option<Canon> {
        let mut count = [0u32; MAX_PREFIX + 1];
        let mut max = 0usize;
        for &l in lens {
            let l = usize::from(l);
            if l > MAX_PREFIX {
                return None;
            }
            if l > 0 {
                let c = count.get_mut(l)?;
                *c = c.saturating_add(1);
                max = max.max(l);
            }
        }
        // The codes' room: 2⁻ˡ each, in units of 2⁻³².
        let mut room = 0u64;
        for (l, &c) in count.iter().enumerate().skip(1) {
            room = room.saturating_add(u64::from(c) << (MAX_PREFIX.saturating_sub(l)));
        }
        if room > 1 << MAX_PREFIX {
            return None;
        }
        let mut first = [0u64; MAX_PREFIX + 1];
        let mut start = [0u32; MAX_PREFIX + 1];
        let (mut code, mut prev, mut at) = (0u64, 0u64, 0u32);
        for l in 1..=MAX_PREFIX {
            code = code.saturating_add(prev).saturating_mul(2);
            if let Some(f) = first.get_mut(l) {
                *f = code;
            }
            if let Some(s) = start.get_mut(l) {
                *s = at;
            }
            let c = *count.get(l)?;
            prev = u64::from(c);
            at = at.saturating_add(c);
        }
        let mut next = start;
        let mut order = vec![0u32; usize::try_from(at).ok()?];
        for (i, &l) in lens.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let n = next.get_mut(usize::from(l))?;
            *order.get_mut(usize::try_from(*n).ok()?)? = u32::try_from(i).ok()?;
            *n = n.saturating_add(1);
        }
        Some(Canon {
            first,
            count,
            start,
            order,
            max,
        })
    }

    /// Read one code: the number of its entry. `None` past the data or
    /// for bits no code starts with.
    pub(super) fn read(&self, r: &mut Bits<'_>) -> Option<usize> {
        let mut code = 0u64;
        for l in 1..=self.max {
            code = (code << 1) | u64::from(r.bit()?);
            let c = u64::from(*self.count.get(l)?);
            let f = *self.first.get(l)?;
            if c > 0 && code >= f && code.wrapping_sub(f) < c {
                let at = u64::from(*self.start.get(l)?).saturating_add(code.wrapping_sub(f));
                return self
                    .order
                    .get(usize::try_from(at).ok()?)
                    .and_then(|v| usize::try_from(*v).ok());
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Tables (Annex B)

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Normal,
    /// The line for every value below the table's low end: its value is
    /// `low` less a 32-bit offset.
    Lower,
    /// The line for every value from the table's high end up: `low` plus
    /// a 32-bit offset.
    Upper,
    Oob,
}

#[derive(Clone, Copy)]
struct Line {
    /// The line's first value (for a lower range line, its highest).
    low: i64,
    /// Bits of offset after the prefix.
    range: u8,
    kind: Kind,
}

/// A Huffman table of integers (B.1): lines of values, each a prefix and
/// an offset; maybe a lower and an upper range line and an out-of-band
/// value.
pub(super) struct Table {
    canon: Canon,
    lines: Vec<Line>,
}

impl Table {
    /// A table from its lines and their prefix lengths, in the order that
    /// assigns codes: value lines, lower range, upper range, OOB.
    fn new(lines: Vec<(Line, u8)>) -> Option<Table> {
        let lens: Vec<u8> = lines.iter().map(|(_, l)| *l).collect();
        Some(Table {
            canon: Canon::new(&lens)?,
            lines: lines.into_iter().map(|(l, _)| l).collect(),
        })
    }

    /// Read a value: `Some(None)` is out of band, `None` is damage.
    pub(super) fn oob(&self, r: &mut Bits<'_>) -> Option<Option<i64>> {
        let line = self.lines.get(self.canon.read(r)?)?;
        let offset = |r: &mut Bits<'_>, n: u8| r.bits(u32::from(n)).map(i64::from);
        Some(match line.kind {
            Kind::Oob => None,
            Kind::Normal => Some(line.low.saturating_add(offset(r, line.range)?)),
            Kind::Lower => Some(line.low.saturating_sub(offset(r, 32)?)),
            Kind::Upper => Some(line.low.saturating_add(offset(r, 32)?)),
        })
    }

    /// Read a value that mustn't be out of band.
    pub(super) fn val(&self, r: &mut Bits<'_>) -> Option<i64> {
        self.oob(r)?
    }

    /// A table segment's data (§7.4.13, B.2).
    pub(super) fn parse(data: &[u8]) -> Option<Table> {
        let flags = *data.first()?;
        let oob = flags & 1 != 0;
        let ps = u32::from((flags >> 1) & 7) + 1;
        let rs = u32::from((flags >> 4) & 7) + 1;
        let low = i64::from(i32::from_be_bytes(data.get(1..5)?.try_into().ok()?));
        let high = i64::from(i32::from_be_bytes(data.get(5..9)?.try_into().ok()?));
        if low > high {
            return None;
        }
        let mut r = Bits::new(data.get(9..)?);
        let mut lines = Vec::new();
        let mut cur = low;
        // Lines until the range is covered; at least one.
        loop {
            if lines.len() >= MAX_LINES {
                return None;
            }
            let pref = r.bits(ps)? as u8;
            let range = r.bits(rs)?;
            if range > 32 {
                return None;
            }
            lines.push((
                Line {
                    low: cur,
                    range: range as u8,
                    kind: Kind::Normal,
                },
                pref,
            ));
            cur = cur.saturating_add(1i64 << range);
            if cur >= high {
                break;
            }
        }
        let lower = r.bits(ps)? as u8;
        lines.push((
            Line {
                low: low.saturating_sub(1),
                range: 32,
                kind: Kind::Lower,
            },
            lower,
        ));
        let upper = r.bits(ps)? as u8;
        lines.push((
            Line {
                low: high,
                range: 32,
                kind: Kind::Upper,
            },
            upper,
        ));
        if oob {
            let pref = r.bits(ps)? as u8;
            lines.push((
                Line {
                    low: 0,
                    range: 0,
                    kind: Kind::Oob,
                },
                pref,
            ));
        }
        Table::new(lines)
    }
}

/// A standard table's lines (first value, PREFLEN, RANGELEN), then its
/// lower range line (the value below the first, PREFLEN), upper range line
/// (the value after the last, PREFLEN) and OOB line (PREFLEN); a PREFLEN of
/// 0 is a line it doesn't have.
struct Std {
    lines: &'static [(i32, u8, u8)],
    lower: (i32, u8),
    upper: (i32, u8),
    oob: u8,
}

/// Tables B.1 to B.15.
const STANDARD: [Std; 15] = [
    // B.1
    Std {
        lines: &[(0, 1, 4), (16, 2, 8), (272, 3, 16)],
        lower: (0, 0),
        upper: (65808, 3),
        oob: 0,
    },
    // B.2
    Std {
        lines: &[(0, 1, 0), (1, 2, 0), (2, 3, 0), (3, 4, 3), (11, 5, 6)],
        lower: (0, 0),
        upper: (75, 6),
        oob: 6,
    },
    // B.3
    Std {
        lines: &[
            (-256, 8, 8),
            (0, 1, 0),
            (1, 2, 0),
            (2, 3, 0),
            (3, 4, 3),
            (11, 5, 6),
        ],
        lower: (-257, 8),
        upper: (75, 7),
        oob: 6,
    },
    // B.4
    Std {
        lines: &[(1, 1, 0), (2, 2, 0), (3, 3, 0), (4, 4, 3), (12, 5, 6)],
        lower: (0, 0),
        upper: (76, 5),
        oob: 0,
    },
    // B.5
    Std {
        lines: &[
            (-255, 7, 8),
            (1, 1, 0),
            (2, 2, 0),
            (3, 3, 0),
            (4, 4, 3),
            (12, 5, 6),
        ],
        lower: (-256, 7),
        upper: (76, 6),
        oob: 0,
    },
    // B.6
    Std {
        lines: &[
            (-2048, 5, 10),
            (-1024, 4, 9),
            (-512, 4, 8),
            (-256, 4, 7),
            (-128, 5, 6),
            (-64, 5, 5),
            (-32, 4, 5),
            (0, 2, 7),
            (128, 3, 7),
            (256, 3, 8),
            (512, 4, 9),
            (1024, 4, 10),
        ],
        lower: (-2049, 6),
        upper: (2048, 6),
        oob: 0,
    },
    // B.7
    Std {
        lines: &[
            (-1024, 4, 9),
            (-512, 3, 8),
            (-256, 4, 7),
            (-128, 5, 6),
            (-64, 5, 5),
            (-32, 4, 5),
            (0, 4, 5),
            (32, 5, 5),
            (64, 5, 6),
            (128, 4, 7),
            (256, 3, 8),
            (512, 3, 9),
            (1024, 3, 10),
        ],
        lower: (-1025, 5),
        upper: (2048, 5),
        oob: 0,
    },
    // B.8
    Std {
        lines: &[
            (-15, 8, 3),
            (-7, 9, 1),
            (-5, 8, 1),
            (-3, 9, 0),
            (-2, 7, 0),
            (-1, 4, 0),
            (0, 2, 1),
            (2, 5, 0),
            (3, 6, 0),
            (4, 3, 4),
            (20, 6, 1),
            (22, 4, 4),
            (38, 4, 5),
            (70, 5, 6),
            (134, 5, 7),
            (262, 6, 7),
            (390, 7, 8),
            (646, 6, 10),
        ],
        lower: (-16, 9),
        upper: (1670, 9),
        oob: 2,
    },
    // B.9
    Std {
        lines: &[
            (-31, 8, 4),
            (-15, 9, 2),
            (-11, 8, 2),
            (-7, 9, 1),
            (-5, 7, 1),
            (-3, 4, 1),
            (-1, 3, 1),
            (1, 3, 1),
            (3, 5, 1),
            (5, 6, 1),
            (7, 3, 5),
            (39, 6, 2),
            (43, 4, 5),
            (75, 4, 6),
            (139, 5, 7),
            (267, 5, 8),
            (523, 6, 8),
            (779, 7, 9),
            (1291, 6, 11),
        ],
        lower: (-32, 9),
        upper: (3339, 9),
        oob: 2,
    },
    // B.10
    Std {
        lines: &[
            (-21, 7, 4),
            (-5, 8, 0),
            (-4, 7, 0),
            (-3, 5, 0),
            (-2, 2, 2),
            (2, 5, 0),
            (3, 6, 0),
            (4, 7, 0),
            (5, 8, 0),
            (6, 2, 6),
            (70, 5, 5),
            (102, 6, 5),
            (134, 6, 6),
            (198, 6, 7),
            (326, 6, 8),
            (582, 6, 9),
            (1094, 6, 10),
            (2118, 7, 11),
        ],
        lower: (-22, 8),
        upper: (4166, 8),
        oob: 2,
    },
    // B.11
    Std {
        lines: &[
            (1, 1, 0),
            (2, 2, 1),
            (4, 4, 0),
            (5, 4, 1),
            (7, 5, 1),
            (9, 5, 2),
            (13, 6, 2),
            (17, 7, 2),
            (21, 7, 3),
            (29, 7, 4),
            (45, 7, 5),
            (77, 7, 6),
        ],
        lower: (0, 0),
        upper: (141, 7),
        oob: 0,
    },
    // B.12
    Std {
        lines: &[
            (1, 1, 0),
            (2, 2, 0),
            (3, 3, 1),
            (5, 5, 0),
            (6, 5, 1),
            (8, 6, 1),
            (10, 7, 0),
            (11, 7, 1),
            (13, 7, 2),
            (17, 7, 3),
            (25, 7, 4),
            (41, 8, 5),
        ],
        lower: (0, 0),
        upper: (73, 8),
        oob: 0,
    },
    // B.13
    Std {
        lines: &[
            (1, 1, 0),
            (2, 3, 0),
            (3, 4, 0),
            (4, 5, 0),
            (5, 4, 1),
            (7, 3, 3),
            (15, 6, 1),
            (17, 6, 2),
            (21, 6, 3),
            (29, 6, 4),
            (45, 6, 5),
            (77, 7, 6),
        ],
        lower: (0, 0),
        upper: (141, 7),
        oob: 0,
    },
    // B.14
    Std {
        lines: &[(-2, 3, 0), (-1, 3, 0), (0, 1, 0), (1, 3, 0), (2, 3, 0)],
        lower: (0, 0),
        upper: (0, 0),
        oob: 0,
    },
    // B.15
    Std {
        lines: &[
            (-24, 7, 4),
            (-8, 6, 2),
            (-4, 5, 1),
            (-2, 4, 0),
            (-1, 3, 0),
            (0, 1, 0),
            (1, 3, 0),
            (2, 4, 0),
            (3, 5, 1),
            (5, 6, 2),
            (9, 7, 4),
        ],
        lower: (-25, 7),
        upper: (25, 7),
        oob: 0,
    },
];

/// The lines of standard table B.`n` as the tests' encoder wants them:
/// first value, PREFLEN, RANGELEN and the kind (0 value, 1 lower range,
/// 2 upper range, 3 out of band), in the order that assigns codes.
#[cfg(test)]
#[allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]
pub(super) fn standard_lines(n: u8) -> Vec<(i64, u8, u8, u8)> {
    let def = &STANDARD[usize::from(n) - 1];
    let mut v: Vec<(i64, u8, u8, u8)> = def
        .lines
        .iter()
        .map(|&(low, pref, range)| (i64::from(low), pref, range, 0))
        .collect();
    v.push((i64::from(def.lower.0), def.lower.1, 32, 1));
    v.push((i64::from(def.upper.0), def.upper.1, 32, 2));
    v.push((0, def.oob, 0, 3));
    v
}

/// Standard table B.`n` (1 to 15).
pub(super) fn standard(n: u8) -> Option<Rc<Table>> {
    let def = STANDARD.get(usize::from(n).checked_sub(1)?)?;
    let mut lines: Vec<(Line, u8)> = def
        .lines
        .iter()
        .map(|&(low, pref, range)| {
            (
                Line {
                    low: i64::from(low),
                    range,
                    kind: Kind::Normal,
                },
                pref,
            )
        })
        .collect();
    let (low, pref) = def.lower;
    lines.push((
        Line {
            low: i64::from(low),
            range: 32,
            kind: Kind::Lower,
        },
        pref,
    ));
    let (low, pref) = def.upper;
    lines.push((
        Line {
            low: i64::from(low),
            range: 32,
            kind: Kind::Upper,
        },
        pref,
    ));
    lines.push((
        Line {
            low: 0,
            range: 0,
            kind: Kind::Oob,
        },
        def.oob,
    ));
    Table::new(lines).map(Rc::new)
}

/// Where a selector's value points: a standard table, one of the referred
/// tables, or nothing (a reserved value).
#[derive(Clone, Copy)]
pub(super) enum Ch {
    Std(u8),
    User,
    Bad,
}

/// Hands out the tables a segment's selectors choose: standard ones by
/// number, user ones from the referred-to table segments in order.
pub(super) struct Pick<'a> {
    custom: &'a [Rc<Table>],
    used: usize,
}

impl<'a> Pick<'a> {
    pub(super) fn new(custom: &'a [Rc<Table>]) -> Pick<'a> {
        Pick { custom, used: 0 }
    }

    pub(super) fn get(&mut self, choices: &[Ch], sel: u16) -> Option<Rc<Table>> {
        match *choices.get(usize::from(sel))? {
            Ch::Std(n) => standard(n),
            Ch::User => {
                let t = self.custom.get(self.used)?;
                self.used = self.used.saturating_add(1);
                Some(Rc::clone(t))
            }
            Ch::Bad => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Symbol ID codes (§7.4.3.1.7)

/// Read a text region's symbol ID code: 35 run code lengths of 4 bits,
/// then the code length of each of the `n` symbols, with the run codes
/// 32 (the length before, 3 to 6 times), 33 (length 0, 3 to 10 times) and
/// 34 (length 0, 11 to 138 times), then to the next byte.
pub(super) fn symbol_codes(r: &mut Bits<'_>, n: usize) -> Option<Canon> {
    if n > MAX_SYMBOLS {
        return None;
    }
    let mut run = [0u8; 35];
    for l in &mut run {
        *l = r.bits(4)? as u8;
    }
    let runs = Canon::new(&run)?;
    let mut lens: Vec<u8> = Vec::with_capacity(n.min(1 << 16));
    while lens.len() < n {
        let code = runs.read(r)?;
        let (len, times) = match code {
            0..=31 => (code as u8, 1usize),
            32 => (*lens.last()?, 3usize.saturating_add(r.bits(2)? as usize)),
            33 => (0, 3usize.saturating_add(r.bits(3)? as usize)),
            _ => (0, 11usize.saturating_add(r.bits(7)? as usize)),
        };
        if lens.len().saturating_add(times) > n {
            return None;
        }
        lens.extend(std::iter::repeat_n(len, times));
    }
    r.align();
    Canon::new(&lens)
}

// ---------------------------------------------------------------------------
// Text regions (§6.4 with SBHUFF = 1)

/// A text region's eight tables.
pub(super) struct TextTables {
    pub fs: Rc<Table>,
    pub ds: Rc<Table>,
    pub dt: Rc<Table>,
    pub rdw: Rc<Table>,
    pub rdh: Rc<Table>,
    pub rdx: Rc<Table>,
    pub rdy: Rc<Table>,
    pub rsize: Rc<Table>,
}

impl TextTables {
    /// The tables of the text region inside an aggregate symbol (Table 17):
    /// B.6, B.8, B.11, B.15 for all four refinement values, B.1.
    fn aggregate() -> Option<TextTables> {
        let b15 = standard(15)?;
        Some(TextTables {
            fs: standard(6)?,
            ds: standard(8)?,
            dt: standard(11)?,
            rdw: Rc::clone(&b15),
            rdh: Rc::clone(&b15),
            rdx: Rc::clone(&b15),
            rdy: b15,
            rsize: standard(1)?,
        })
    }
}

/// How a text region's symbols are numbered in its data.
pub(super) enum Ids<'a> {
    /// Fixed-length numbers (the symbols of an aggregate).
    Fixed(u32),
    /// The region's symbol ID code.
    Code(&'a Canon),
}

/// Read a refined symbol's bitmap: BMSIZE, then that many bytes of
/// arithmetic-coded refinement (a fresh decoder on them, the contexts
/// carried on), as §6.4.11 and §6.5.8.2.2 have it for Huffman coding.
fn refined(
    r: &mut Bits<'_>,
    size: &Table,
    gr: &mut [Cx],
    p: &RefineParams<'_>,
    work: &mut u64,
) -> Option<Bitmap> {
    let n = usize::try_from(size.val(r)?).ok()?;
    r.align();
    let mut mq = Mq::new(r.take(n)?);
    refine(&mut mq, gr, p, work)
}

/// Text region decoding with Huffman codes (§6.4.5): `gr` are the
/// refinement's contexts.
pub(super) fn text(
    r: &mut Bits<'_>,
    gr: &mut [Cx],
    t: &TextTables,
    ids: &Ids<'_>,
    p: &TextParams<'_>,
    work: &mut u64,
) -> Option<Bitmap> {
    let mut bm = Bitmap::new(p.w, p.h, p.default_pixel)?;
    spend(work, area(p.w, p.h))?;
    // The strip's rows within it take log₂ SBSTRIPS bits.
    let strip_bits = p.strips.trailing_zeros();
    let mut strip_t = t.dt.val(r)?.saturating_mul(p.strips).saturating_neg();
    let mut first_s = 0i64;
    let mut n = 0u64;
    while n < p.instances {
        strip_t = strip_t.saturating_add(t.dt.val(r)?.saturating_mul(p.strips));
        let mut cur_s = 0i64;
        let mut first = true;
        while n < p.instances {
            if first {
                first_s = first_s.saturating_add(t.fs.val(r)?);
                cur_s = first_s;
                first = false;
            } else {
                let Some(ds) = t.ds.oob(r)? else {
                    break;
                };
                cur_s = cur_s.saturating_add(ds).saturating_add(p.ds_offset);
            }
            let cur_t = if p.strips == 1 {
                0
            } else {
                i64::from(r.bits(strip_bits)?)
            };
            let top = strip_t.saturating_add(cur_t);
            let id = match ids {
                Ids::Fixed(len) => r.bits(*len)? as usize,
                Ids::Code(c) => c.read(r)?,
            };
            let sym = p.syms.get(id)?;
            let ri = if p.refine { r.bit()? } else { 0 };
            let made;
            let ib: &Bitmap = if ri == 0 {
                sym
            } else {
                let rdw = t.rdw.val(r)?;
                let rdh = t.rdh.val(r)?;
                let rdx = t.rdx.val(r)?;
                let rdy = t.rdy.val(r)?;
                let w = usize::try_from((sym.w as i64).saturating_add(rdw)).ok()?;
                let h = usize::try_from((sym.h as i64).saturating_add(rdh)).ok()?;
                made = refined(
                    r,
                    &t.rsize,
                    gr,
                    &RefineParams {
                        w,
                        h,
                        template: p.rtemplate,
                        reference: sym,
                        dx: (rdw >> 1).saturating_add(rdx),
                        dy: (rdh >> 1).saturating_add(rdy),
                        at: p.rat,
                        tpgron: false,
                    },
                    work,
                )?;
                &made
            };
            draw_instance(&mut bm, ib, &mut cur_s, top, p, work)?;
            n = n.saturating_add(1);
            if n >= p.instances {
                // The last strip ends with an OOB too (§6.4.5 step 3c ii),
                // which an aggregate symbol's data goes on after.
                let _ = t.ds.oob(r);
            }
        }
    }
    Some(bm)
}

// ---------------------------------------------------------------------------
// Symbol dictionaries (§6.5 with SDHUFF = 1)

/// A dictionary's four tables.
pub(super) struct DictTables {
    pub dh: Rc<Table>,
    pub dw: Rc<Table>,
    pub bmsize: Rc<Table>,
    pub agginst: Rc<Table>,
}

pub(super) struct DictParams<'a> {
    pub refagg: bool,
    pub rtemplate: u8,
    pub rat: [(i8, i8); 2],
    pub inputs: &'a [Rc<Bitmap>],
    pub exported: usize,
    pub new: usize,
    pub tables: &'a DictTables,
}

/// Symbol dictionary decoding with Huffman codes (§6.5.5): the exported
/// symbols.
pub(super) fn symbols(data: &[u8], p: &DictParams<'_>, work: &mut u64) -> Option<Vec<Rc<Bitmap>>> {
    let total = p.inputs.len().checked_add(p.new)?;
    // A dictionary can't hold more symbols than its data has bits.
    if p.new > data.len().saturating_mul(8).saturating_add(64) {
        return None;
    }
    // At least a bit, as a Huffman code is (§6.5.8.2.3).
    let codelen = code_len(total).max(1);
    let b1 = standard(1)?;
    let aggregate_tables = if p.refagg {
        Some(TextTables::aggregate()?)
    } else {
        None
    };
    let mut r = Bits::new(data);
    let mut gr = refine_cx();
    let mut all: Vec<Rc<Bitmap>> = p.inputs.to_vec();
    let mut height = 0i64;
    while all.len() < total {
        height = height.saturating_add(p.tables.dh.val(&mut r)?);
        let h = usize::try_from(height).ok()?;
        let mut width = 0i64;
        let mut widths: Vec<usize> = Vec::new();
        let mut total_width = 0usize;
        let mut decoded = all.len();
        while let Some(d) = p.tables.dw.oob(&mut r)? {
            if decoded >= total {
                return None;
            }
            width = width.saturating_add(d);
            let w = usize::try_from(width).ok()?;
            if area(w, h) > MAX_SYMBOL {
                return None;
            }
            total_width = total_width.checked_add(w)?;
            decoded = decoded.saturating_add(1);
            if let Some(tables) = &aggregate_tables {
                let n = p.tables.agginst.val(&mut r)?;
                let bm = if n == 1 {
                    let id = r.bits(codelen)? as usize;
                    let b15 = &tables.rdx;
                    let rdx = b15.val(&mut r)?;
                    let rdy = b15.val(&mut r)?;
                    let reference = all.get(id)?;
                    refined(
                        &mut r,
                        &b1,
                        &mut gr,
                        &RefineParams {
                            w,
                            h,
                            template: p.rtemplate,
                            reference,
                            dx: rdx,
                            dy: rdy,
                            at: p.rat,
                            tpgron: false,
                        },
                        work,
                    )?
                } else if n > 1 {
                    text(
                        &mut r,
                        &mut gr,
                        tables,
                        &Ids::Fixed(codelen),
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
                            syms: &all,
                            codelen,
                        },
                        work,
                    )?
                } else {
                    return None;
                };
                all.push(Rc::new(bm));
            } else {
                widths.push(w);
            }
        }
        if p.refagg {
            continue;
        }
        // The class's symbols are one bitmap side by side (§6.5.9).
        let pixels = area(total_width, h);
        if pixels > MAX_PIXELS {
            return None;
        }
        spend(work, pixels)?;
        let size = usize::try_from(p.tables.bmsize.val(&mut r)?).ok()?;
        r.align();
        let stride = total_width.div_ceil(8);
        let collective = if size == 0 {
            // Uncompressed: rows padded to bytes.
            let raw = r.take(stride.checked_mul(h)?)?;
            Bitmap {
                w: total_width,
                h,
                stride,
                data: raw.to_vec(),
            }
        } else {
            generic_mmr(r.take(size)?, total_width, h, work)?
        };
        let mut x = 0usize;
        for w in widths {
            all.push(Rc::new(collective.crop(x, w)?));
            x = x.saturating_add(w);
        }
    }
    export_runs(&all, total, p.exported, &mut || {
        usize::try_from(b1.val(&mut r)?).ok()
    })
}
