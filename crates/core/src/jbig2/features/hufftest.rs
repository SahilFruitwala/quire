//! Test-only Huffman encoder for JBIG2 (D198): bit writer, the standard
//! tables and custom ones with codes assigned by B.3 (written again here,
//! not taken from the decoder), the symbol ID code, Huffman-coded symbol
//! dictionaries (uncompressed and MMR collective bitmaps, refinement and
//! aggregate symbols) and text regions, and the streams built with them.
//! Each comes with the picture it was made from; `features::vectors` adds
//! them to the ones other decoders are checked on.
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used,
    clippy::panic,
    clippy::manual_is_multiple_of,
    clippy::type_complexity
)]

use std::cell::RefCell;
use std::collections::HashSet;

use super::super::huffman::standard_lines;
use super::*;

thread_local! {
    /// Lines of the standard tables used so far: (table number, line).
    static HITS: RefCell<HashSet<(u8, usize)>> = RefCell::new(HashSet::new());
}

// ---------------------------------------------------------------------------
// Bits

/// A bit writer, most significant bit first.
#[derive(Default)]
pub(super) struct BitW {
    out: Vec<u8>,
    n: usize,
}

impl BitW {
    fn bit(&mut self, b: u32) {
        if self.n % 8 == 0 {
            self.out.push(0);
        }
        if b != 0 {
            *self.out.last_mut().unwrap() |= 0x80 >> (self.n % 8);
        }
        self.n += 1;
    }

    fn bits(&mut self, v: u64, n: u32) {
        for i in (0..n).rev() {
            self.bit(((v >> i) & 1) as u32);
        }
    }

    fn align(&mut self) {
        self.n = self.n.div_ceil(8) * 8;
    }

    fn bytes(&mut self, d: &[u8]) {
        assert_eq!(self.n % 8, 0);
        self.out.extend_from_slice(d);
        self.n += 8 * d.len();
    }

    fn finish(self) -> Vec<u8> {
        self.out
    }
}

// ---------------------------------------------------------------------------
// Tables

/// The codes of B.3 for prefix lengths (0: none).
fn canonical(lens: &[u8]) -> Vec<u32> {
    let max = lens.iter().copied().max().unwrap_or(0) as usize;
    let mut count = vec![0u64; max + 2];
    for &l in lens {
        if l > 0 {
            count[l as usize] += 1;
        }
    }
    let mut codes = vec![0u32; lens.len()];
    let mut first = 0u64;
    for len in 1..=max {
        first = (first + if len == 1 { 0 } else { count[len - 1] }) * 2;
        let mut c = first;
        for (i, &l) in lens.iter().enumerate() {
            if l as usize == len {
                codes[i] = c as u32;
                c += 1;
            }
        }
    }
    codes
}

#[derive(Clone)]
pub(super) struct HL {
    low: i64,
    pref: u8,
    range: u8,
    /// 0 value, 1 lower range, 2 upper range, 3 out of band.
    kind: u8,
}

/// A table as the encoder sees it.
#[derive(Clone)]
pub(super) struct HT {
    lines: Vec<HL>,
    codes: Vec<u32>,
    /// The standard table's number, to count the lines used.
    id: Option<u8>,
}

impl HT {
    fn new(lines: Vec<HL>) -> HT {
        let codes = canonical(&lines.iter().map(|l| l.pref).collect::<Vec<_>>());
        HT {
            lines,
            codes,
            id: None,
        }
    }

    pub(super) fn std(n: u8) -> HT {
        let mut t = HT::new(
            standard_lines(n)
                .into_iter()
                .map(|(low, pref, range, kind)| HL {
                    low,
                    pref,
                    range,
                    kind,
                })
                .collect(),
        );
        t.id = Some(n);
        t
    }

    fn line_of(&self, v: Option<i64>) -> usize {
        let used = |l: &HL| l.pref > 0;
        let found = match v {
            None => self.lines.iter().position(|l| l.kind == 3 && used(l)),
            Some(v) => self
                .lines
                .iter()
                .position(|l| l.kind == 0 && used(l) && v >= l.low && v < l.low + (1i64 << l.range))
                .or_else(|| {
                    self.lines
                        .iter()
                        .position(|l| l.kind == 1 && used(l) && v <= l.low)
                })
                .or_else(|| {
                    self.lines
                        .iter()
                        .position(|l| l.kind == 2 && used(l) && v >= l.low)
                }),
        };
        found.unwrap_or_else(|| panic!("{v:?} has no line"))
    }

    /// Write a value (`None` is out of band).
    pub(super) fn put(&self, w: &mut BitW, v: Option<i64>) {
        let i = self.line_of(v);
        let l = &self.lines[i];
        if let Some(id) = self.id {
            HITS.with(|h| h.borrow_mut().insert((id, i)));
        }
        w.bits(u64::from(self.codes[i]), u32::from(l.pref));
        match (l.kind, v) {
            (0, Some(v)) => w.bits((v - l.low) as u64, u32::from(l.range)),
            (1, Some(v)) => w.bits((l.low - v) as u64, 32),
            (2, Some(v)) => w.bits((v - l.low) as u64, 32),
            _ => {}
        }
    }
}

/// A custom table's description (B.2): a segment's worth.
#[derive(Clone)]
pub(super) struct Custom {
    pub oob: bool,
    pub low: i32,
    pub high: i32,
    /// Bits of a prefix length and of a range length in the segment.
    pub ps: u32,
    pub rs: u32,
    /// Each value line's (prefix length, range length).
    pub lines: Vec<(u8, u8)>,
    pub lower: u8,
    pub upper: u8,
    pub oob_len: u8,
}

impl Custom {
    /// The table segment's data and the table.
    pub(super) fn build(&self) -> (Vec<u8>, HT) {
        let mut d =
            vec![u8::from(self.oob) | ((self.ps - 1) as u8) << 1 | ((self.rs - 1) as u8) << 4];
        d.extend(self.low.to_be_bytes());
        d.extend(self.high.to_be_bytes());
        let mut w = BitW::default();
        let mut lines = Vec::new();
        let mut cur = i64::from(self.low);
        for &(pref, range) in &self.lines {
            w.bits(u64::from(pref), self.ps);
            w.bits(u64::from(range), self.rs);
            lines.push(HL {
                low: cur,
                pref,
                range,
                kind: 0,
            });
            cur += 1i64 << range;
        }
        // The lines end where they reach HTHIGH, and not before.
        assert!(cur >= i64::from(self.high));
        let before = cur - (1i64 << self.lines.last().unwrap().1);
        assert!(before < i64::from(self.high));
        w.bits(u64::from(self.lower), self.ps);
        lines.push(HL {
            low: i64::from(self.low) - 1,
            pref: self.lower,
            range: 32,
            kind: 1,
        });
        w.bits(u64::from(self.upper), self.ps);
        lines.push(HL {
            low: i64::from(self.high),
            pref: self.upper,
            range: 32,
            kind: 2,
        });
        if self.oob {
            w.bits(u64::from(self.oob_len), self.ps);
            lines.push(HL {
                low: 0,
                pref: self.oob_len,
                range: 0,
                kind: 3,
            });
        }
        d.extend(w.finish());
        (d, HT::new(lines))
    }
}

/// Prefix lengths of a complete code for `n` entries, the shorter ones
/// first or, with `rot`, rotated by that many places.
fn balanced(n: usize, rot: usize) -> Vec<u8> {
    let l = n.next_power_of_two().trailing_zeros().max(1) as usize;
    let short = (1usize << l) - n;
    let mut v: Vec<u8> = (0..n)
        .map(|i| {
            if i < short {
                (l - 1).max(1) as u8
            } else {
                l as u8
            }
        })
        .collect();
    // With one entry of length 1 the code is incomplete, which is allowed.
    v.rotate_left(rot % n.max(1));
    v
}

/// A custom table with value lines of the given range lengths from `low`,
/// all of a complete code (lower and upper range lines and, with `oob`,
/// the OOB line included).
pub(super) fn custom_table(
    low: i32,
    ranges: &[u8],
    oob: bool,
    rot: usize,
    ps: u32,
    rs: u32,
) -> Custom {
    let total: i64 = ranges.iter().map(|r| 1i64 << r).sum();
    let high = i32::try_from(i64::from(low) + total).unwrap();
    let n = ranges.len() + 2 + usize::from(oob);
    let lens = balanced(n, rot);
    assert!(lens.iter().all(|l| u32::from(*l) < (1 << ps)));
    Custom {
        oob,
        low,
        high,
        ps,
        rs,
        lines: ranges
            .iter()
            .enumerate()
            .map(|(i, r)| (lens[i], *r))
            .collect(),
        lower: lens[ranges.len()],
        upper: lens[ranges.len() + 1],
        oob_len: if oob { lens[ranges.len() + 2] } else { 0 },
    }
}

/// A table segment (type 53).
fn table_segment(number: u32, c: &Custom) -> (Vec<u8>, HT) {
    let (d, t) = c.build();
    (segment(number, 53, &[], &d), t)
}

/// A choice of table: standard or custom (its segment's number).
#[derive(Clone)]
pub(super) enum Sel {
    Std(u8),
    Custom(HT, u32),
}

impl Sel {
    fn table(&self) -> HT {
        match self {
            Sel::Std(n) => HT::std(*n),
            Sel::Custom(t, _) => t.clone(),
        }
    }

    /// The selector's bits in a flags field whose standard tables are
    /// `std` (0, 1, 2...), custom being 3 or, where there are two, 1.
    fn code(&self, std: &[u8]) -> u16 {
        match self {
            Sel::Std(n) => std.iter().position(|s| s == n).unwrap() as u16,
            Sel::Custom(..) => {
                if std.len() == 1 {
                    1
                } else {
                    3
                }
            }
        }
    }

    fn number(&self) -> Option<u8> {
        match self {
            Sel::Std(_) => None,
            Sel::Custom(_, n) => Some(*n as u8),
        }
    }
}

/// A segment, in the long form of the header if it refers to more than four
/// (§7.2.4: the count in 4 bytes, then a retention bit for each and one
/// more).
fn segment_any(number: u32, kind: u8, refs: &[u8], data: &[u8]) -> Vec<u8> {
    if refs.len() <= 4 {
        return segment(number, kind, refs, data);
    }
    let mut s = number.to_be_bytes().to_vec();
    s.push(kind);
    s.extend((0xE000_0000u32 | refs.len() as u32).to_be_bytes());
    s.extend(vec![0u8; (refs.len() + 1).div_ceil(8)]);
    s.extend_from_slice(refs);
    s.push(1);
    s.extend((data.len() as u32).to_be_bytes());
    s.extend_from_slice(data);
    s
}

// ---------------------------------------------------------------------------
// Symbol ID codes

/// How a text region numbers its symbols.
pub(super) enum IdEnc {
    Fixed(u32),
    /// Prefix lengths per symbol (0: unused).
    Lens(Vec<u8>),
}

/// The symbol ID code table (§7.4.3.1.7) for `lens`.
fn write_id_table(w: &mut BitW, lens: &[u8]) {
    // The run codes: 0 to 31 a length, 32 repeat it 3 to 6 times, 33 and 34
    // repeat 0, 3 to 10 and 11 to 138 times.
    let mut tokens: Vec<(usize, u64, u32)> = Vec::new();
    let mut i = 0;
    while i < lens.len() {
        let l = lens[i];
        let mut j = i;
        while j < lens.len() && lens[j] == l {
            j += 1;
        }
        let run = j - i;
        if l == 0 {
            let mut left = run;
            while left >= 11 {
                let k = left.min(138);
                tokens.push((34, (k - 11) as u64, 7));
                left -= k;
            }
            if left >= 3 {
                tokens.push((33, (left - 3) as u64, 3));
                left = 0;
            }
            for _ in 0..left {
                tokens.push((0, 0, 0));
            }
        } else {
            tokens.push((l as usize, 0, 0));
            let mut left = run - 1;
            while left >= 3 {
                let k = left.min(6);
                tokens.push((32, (k - 3) as u64, 2));
                left -= k;
            }
            for _ in 0..left {
                tokens.push((l as usize, 0, 0));
            }
        }
        i = j;
    }
    let mut used = [false; 35];
    for t in &tokens {
        used[t.0] = true;
    }
    let n = used.iter().filter(|u| **u).count();
    let lens_used = balanced(n, 0);
    let mut run_lens = [0u8; 35];
    let mut k = 0;
    for (i, u) in used.iter().enumerate() {
        if *u {
            run_lens[i] = lens_used[k];
            k += 1;
        }
    }
    let codes = canonical(&run_lens);
    for l in run_lens {
        w.bits(u64::from(l), 4);
    }
    for (rc, extra, bits) in tokens {
        w.bits(u64::from(codes[rc]), u32::from(run_lens[rc]));
        w.bits(extra, bits);
    }
    w.align();
}

// ---------------------------------------------------------------------------
// Text regions

/// A text region's eight tables.
#[derive(Clone)]
pub(super) struct TextTabs {
    pub fs: Sel,
    pub ds: Sel,
    pub dt: Sel,
    pub rdw: Sel,
    pub rdh: Sel,
    pub rdx: Sel,
    pub rdy: Sel,
    pub rsize: Sel,
}

impl TextTabs {
    pub(super) fn std(fs: u8, ds: u8, dt: u8, rd: u8) -> TextTabs {
        TextTabs {
            fs: Sel::Std(fs),
            ds: Sel::Std(ds),
            dt: Sel::Std(dt),
            rdw: Sel::Std(rd),
            rdh: Sel::Std(rd),
            rdx: Sel::Std(rd),
            rdy: Sel::Std(rd),
            rsize: Sel::Std(1),
        }
    }

    /// The Huffman flags (§7.4.3.1.2).
    fn flags(&self) -> u16 {
        self.fs.code(&[6, 7])
            | self.ds.code(&[8, 9, 10]) << 2
            | self.dt.code(&[11, 12, 13]) << 4
            | self.rdw.code(&[14, 15]) << 6
            | self.rdh.code(&[14, 15]) << 8
            | self.rdx.code(&[14, 15]) << 10
            | self.rdy.code(&[14, 15]) << 12
            | self.rsize.code(&[1]) << 14
    }

    /// The custom tables' segment numbers, in the order the decoder takes
    /// them.
    fn customs(&self) -> Vec<u8> {
        [
            &self.fs,
            &self.ds,
            &self.dt,
            &self.rdw,
            &self.rdh,
            &self.rdx,
            &self.rdy,
            &self.rsize,
        ]
        .iter()
        .filter_map(|s| s.number())
        .collect()
    }
}

/// How a text region is written.
pub(super) struct TextEnc {
    pub tabs: TextTabs,
    pub ids: IdEnc,
    pub log_strips: u32,
    pub ds_offset: i64,
    pub refine: Option<(u8, [(i8, i8); 2])>,
    /// 0 bottom left, 1 top left, 2 bottom right, 3 top right.
    pub corner: u8,
    pub transposed: bool,
}

/// Write the instances' coding (§6.4.5) after whatever `w` holds; the
/// instances are in the order given, which has to put each strip's
/// together. Returns the picture. The region is OR-combined onto 0.
fn enc_text(
    w: &mut BitW,
    gr: &mut [Ec],
    te: &TextEnc,
    syms: &[Bitmap],
    insts: &[Inst],
    (cw, ch): (usize, usize),
) -> Bitmap {
    let t = [
        te.tabs.fs.table(),
        te.tabs.ds.table(),
        te.tabs.dt.table(),
        te.tabs.rdw.table(),
        te.tabs.rdh.table(),
        te.tabs.rdx.table(),
        te.tabs.rdy.table(),
        te.tabs.rsize.table(),
    ];
    let [fs, ds, dt, rdw, rdh, rdx, rdy, rsize] = &t;
    let codes = match &te.ids {
        IdEnc::Fixed(_) => Vec::new(),
        IdEnc::Lens(l) => canonical(l),
    };
    let mut page = Bitmap::new(cw, ch, 0).unwrap();
    let strips = 1i64 << te.log_strips;
    // The instance's size along the S axis and its S and T coordinates
    // (§6.4.5): S the smallest along the axis, whichever corner is the
    // reference, T the reference corner's.
    let geometry = |i: &Inst, shown: &Bitmap| -> (i64, i64, i64) {
        let (wi, hi) = (shown.w as i64, shown.h as i64);
        let top = matches!(te.corner, 1 | 3);
        let left = matches!(te.corner, 0 | 1);
        if te.transposed {
            (i.y, hi, if left { i.x } else { i.x + wi - 1 })
        } else {
            (i.x, wi, if top { i.y } else { i.y + hi - 1 })
        }
    };
    let shown_of = |i: &Inst| -> Bitmap {
        match (&i.refined, te.refine) {
            (Some((bm, _, _)), Some(_)) => bm.clone(),
            (None, _) => syms[i.id].clone(),
            (Some(_), None) => panic!("refinement not enabled"),
        }
    };
    // The initial STRIPT: −1 strip, as tables that start at 1 need.
    dt.put(w, Some(1));
    let mut stript = -strips;
    let (mut firsts, mut k) = (0i64, 0usize);
    while k < insts.len() {
        let (_, _, t0) = geometry(&insts[k], &shown_of(&insts[k]));
        let this = t0.div_euclid(strips) * strips;
        dt.put(w, Some((this - stript) / strips));
        stript = this;
        let mut curs = 0i64;
        let mut first = true;
        while k < insts.len() {
            let i = &insts[k];
            let shown = shown_of(i);
            let (s, e, tt) = geometry(i, &shown);
            if tt.div_euclid(strips) * strips != this {
                break;
            }
            if first {
                fs.put(w, Some(s - firsts));
                firsts = s;
                first = false;
            } else {
                ds.put(w, Some(s - curs - te.ds_offset));
            }
            if strips > 1 {
                w.bits((tt - this) as u64, te.log_strips);
            }
            match &te.ids {
                IdEnc::Fixed(len) => w.bits(i.id as u64, *len),
                IdEnc::Lens(l) => w.bits(u64::from(codes[i.id]), u32::from(l[i.id])),
            }
            if let Some((rtemplate, rat)) = te.refine {
                if let Some((bm, dx, dy)) = &i.refined {
                    w.bit(1);
                    let sym = &syms[i.id];
                    let (dw, dh) = (bm.w as i64 - sym.w as i64, bm.h as i64 - sym.h as i64);
                    rdw.put(w, Some(dw));
                    rdh.put(w, Some(dh));
                    rdx.put(w, Some(*dx));
                    rdy.put(w, Some(*dy));
                    let mut e = Enc::new();
                    refine_into(
                        &mut e,
                        gr,
                        bm,
                        sym,
                        ((dw >> 1) + dx, (dh >> 1) + dy),
                        rtemplate,
                        false,
                        rat,
                    );
                    let data = e.finish();
                    rsize.put(w, Some(data.len() as i64));
                    w.align();
                    w.bytes(&data);
                } else {
                    w.bit(0);
                }
            }
            paste(&mut page, &shown, i.x, i.y, 0);
            curs = s + e - 1;
            k += 1;
        }
        ds.put(w, None);
    }
    page
}

/// A Huffman-coded text region segment (§7.4.3) and its picture. `refs`
/// are the dictionaries it uses, whose exported symbols are `syms`;
/// custom tables follow in the references.
#[allow(clippy::too_many_arguments)]
fn text_segment_h(
    number: u32,
    kind: u8,
    refs: &[u8],
    size: (usize, usize),
    syms: &[Bitmap],
    insts: &[Inst],
    te: &TextEnc,
) -> (Vec<u8>, Bitmap) {
    let mut d = region_info(size.0 as u32, size.1 as u32, 0, 0, 0);
    let (rtemplate, rat) = te.refine.unwrap_or((0, [(0, 0); 2]));
    let mut flags = 1u16 | (u16::from(te.refine.is_some()) << 1);
    flags |= (te.log_strips as u16) << 2;
    flags |= u16::from(te.corner) << 4;
    flags |= u16::from(te.transposed) << 6;
    flags |= ((te.ds_offset & 0x1F) as u16) << 10;
    flags |= u16::from(rtemplate) << 15;
    d.extend(flags.to_be_bytes());
    d.extend(te.tabs.flags().to_be_bytes());
    if te.refine.is_some() && rtemplate == 0 {
        for (x, y) in rat {
            d.extend([x as u8, y as u8]);
        }
    }
    d.extend((insts.len() as u32).to_be_bytes());
    let mut w = BitW::default();
    let IdEnc::Lens(lens) = &te.ids else {
        panic!("a text region needs a symbol code");
    };
    assert_eq!(lens.len(), syms.len());
    write_id_table(&mut w, lens);
    let mut gr = gr_ctx();
    let page = enc_text(&mut w, &mut gr, te, syms, insts, size);
    d.extend(w.finish());
    let mut all_refs = refs.to_vec();
    all_refs.extend(te.tabs.customs());
    (segment_any(number, kind, &all_refs, &d), page)
}

// ---------------------------------------------------------------------------
// Symbol dictionaries

/// How an aggregate symbol is coded.
#[derive(Clone)]
pub(super) enum Agg {
    /// One instance: a refinement of an earlier symbol, at an offset.
    One { of: usize, dx: i64, dy: i64 },
    /// Several instances, a text region of its own.
    Many(Vec<Inst>),
}

#[derive(Clone)]
pub(super) struct HSym {
    pub bm: Bitmap,
    pub agg: Option<Agg>,
}

impl HSym {
    pub(super) fn plain(bm: Bitmap) -> HSym {
        HSym { bm, agg: None }
    }
}

pub(super) struct HDict {
    /// New symbols by height class, the classes in order.
    pub classes: Vec<Vec<HSym>>,
    pub dh: Sel,
    pub dw: Sel,
    pub bmsize: Sel,
    pub agg: Sel,
    /// Whether each class's collective bitmap is MMR (else uncompressed).
    pub mmr: Vec<bool>,
    pub refagg: bool,
    pub rtemplate: u8,
    pub rat: [(i8, i8); 2],
    /// Exported flags over the input symbols then the new ones.
    pub export: Vec<bool>,
    /// Whether MMR data keeps its EOFB (two EOLs after the rows).
    pub eofb: bool,
}

impl HDict {
    pub(super) fn new(classes: Vec<Vec<HSym>>, inputs: usize) -> HDict {
        let total = inputs + classes.iter().map(Vec::len).sum::<usize>();
        let n = classes.len();
        HDict {
            classes,
            dh: Sel::Std(4),
            dw: Sel::Std(2),
            bmsize: Sel::Std(1),
            agg: Sel::Std(1),
            mmr: vec![false; n],
            refagg: false,
            rtemplate: 0,
            rat: NOMINAL_REFINE_AT,
            export: vec![true; total],
            eofb: false,
        }
    }
}

/// MMR data (as `mmr_data` makes it) with its EOFB taken off.
fn without_eofb(d: &[u8]) -> Vec<u8> {
    let eofb = [0u8, 0x10, 0x01];
    let total = d.len() * 8;
    let bit = |i: usize| (d[i / 8] >> (7 - i % 8)) & 1;
    for pad in 0..8 {
        let end = total - pad;
        let start = end - 24;
        let is_eofb = (0..24).all(|i| bit(start + i) == (eofb[i / 8] >> (7 - i % 8)) & 1);
        if is_eofb && (end..total).all(|i| bit(i) == 0) {
            let mut out = d[..start.div_ceil(8)].to_vec();
            if start % 8 != 0 {
                *out.last_mut().unwrap() &= 0xFFu8 << (8 - start % 8);
            }
            return out;
        }
    }
    panic!("no EOFB");
}

/// A Huffman symbol dictionary segment; `known` are its input symbols.
pub(super) fn hdict_segment(number: u32, refs: &[u8], d: &HDict, known: &[Bitmap]) -> Vec<u8> {
    let new: usize = d.classes.iter().map(Vec::len).sum();
    let total = known.len() + new;
    assert_eq!(d.export.len(), total);
    let codelen = code_len(total).max(1);
    let (dh, dw, bms, agg) = (d.dh.table(), d.dw.table(), d.bmsize.table(), d.agg.table());
    let b1 = HT::std(1);
    let mut w = BitW::default();
    let mut gr = gr_ctx();
    let mut all: Vec<Bitmap> = known.to_vec();
    let mut hprev = 0i64;
    for (ci, class) in d.classes.iter().enumerate() {
        let h = class[0].bm.h as i64;
        assert!(class.iter().all(|s| s.bm.h as i64 == h));
        dh.put(&mut w, Some(h - hprev));
        hprev = h;
        let mut wprev = 0i64;
        for s in class {
            dw.put(&mut w, Some(s.bm.w as i64 - wprev));
            wprev = s.bm.w as i64;
            if d.refagg {
                match s.agg.as_ref().expect("aggregate coding needs a reference") {
                    Agg::One { of, dx, dy } => {
                        agg.put(&mut w, Some(1));
                        w.bits(*of as u64, codelen);
                        let b15 = HT::std(15);
                        b15.put(&mut w, Some(*dx));
                        b15.put(&mut w, Some(*dy));
                        let mut e = Enc::new();
                        refine_into(
                            &mut e,
                            &mut gr,
                            &s.bm,
                            &all[*of],
                            (*dx, *dy),
                            d.rtemplate,
                            false,
                            d.rat,
                        );
                        let data = e.finish();
                        b1.put(&mut w, Some(data.len() as i64));
                        w.align();
                        w.bytes(&data);
                    }
                    Agg::Many(insts) => {
                        agg.put(&mut w, Some(insts.len() as i64));
                        let te = TextEnc {
                            tabs: TextTabs::std(6, 8, 11, 15),
                            ids: IdEnc::Fixed(codelen),
                            log_strips: 0,
                            ds_offset: 0,
                            refine: Some((d.rtemplate, d.rat)),
                            corner: 1,
                            transposed: false,
                        };
                        let pic = enc_text(&mut w, &mut gr, &te, &all, insts, (s.bm.w, s.bm.h));
                        assert!(pic == s.bm, "the aggregate's bitmap is its instances'");
                    }
                }
                all.push(s.bm.clone());
            }
        }
        dw.put(&mut w, None);
        if !d.refagg {
            let widths: usize = class.iter().map(|s| s.bm.w).sum();
            let mut coll = Bitmap::new(widths, h as usize, 0).unwrap();
            let mut x = 0;
            for s in class {
                paste(&mut coll, &s.bm, x, 0, 4);
                x += s.bm.w as i64;
                all.push(s.bm.clone());
            }
            if d.mmr[ci] {
                let data = if d.eofb {
                    mmr_data(&coll)
                } else {
                    without_eofb(&mmr_data(&coll))
                };
                bms.put(&mut w, Some(data.len() as i64));
                w.align();
                w.bytes(&data);
            } else {
                bms.put(&mut w, Some(0));
                w.align();
                w.bytes(&coll.data);
            }
        }
    }
    // Export runs: not exported first.
    let mut runs = Vec::new();
    let (mut cur, mut run) = (false, 0i64);
    for &f in &d.export {
        if f == cur {
            run += 1;
        } else {
            runs.push(run);
            cur = f;
            run = 1;
        }
    }
    runs.push(run);
    for r in runs {
        b1.put(&mut w, Some(r));
    }
    let mut flags = 1u16 | u16::from(d.refagg) << 1;
    flags |= d.dh.code(&[4, 5]) << 2;
    flags |= d.dw.code(&[2, 3]) << 4;
    flags |= d.bmsize.code(&[1]) << 6;
    flags |= d.agg.code(&[1]) << 7;
    flags |= u16::from(d.rtemplate) << 12;
    let mut out = flags.to_be_bytes().to_vec();
    if d.refagg && d.rtemplate == 0 {
        for (x, y) in d.rat {
            out.extend([x as u8, y as u8]);
        }
    }
    out.extend((d.export.iter().filter(|f| **f).count() as u32).to_be_bytes());
    out.extend((new as u32).to_be_bytes());
    out.extend(w.finish());
    let mut all_refs = refs.to_vec();
    all_refs.extend(
        [&d.dh, &d.dw, &d.bmsize, &d.agg]
            .iter()
            .filter_map(|s| s.number()),
    );
    segment_any(number, 0, &all_refs, &out)
}

// ---------------------------------------------------------------------------
// Streams

/// The symbols of `all` that the flags export.
fn exported(all: &[Bitmap], flags: &[bool]) -> Vec<Bitmap> {
    all.iter()
        .zip(flags)
        .filter(|(_, f)| **f)
        .map(|(b, _)| b.clone())
        .collect()
}

/// Instances in rows, one symbol after another; the size of the page that
/// holds them.
fn shelf(syms: &[Bitmap], width: usize) -> (Vec<Inst>, (usize, usize)) {
    let mut v = Vec::new();
    let (mut x, mut y, mut rowh) = (1i64, 1i64, 0i64);
    for (id, s) in syms.iter().enumerate() {
        if x + s.w as i64 + 1 > width as i64 {
            x = 1;
            y += rowh + 2;
            rowh = 0;
        }
        v.push(Inst {
            id,
            x,
            y,
            refined: None,
        });
        x += s.w as i64 + 2;
        rowh = rowh.max(s.h as i64);
    }
    (v, (width, (y + rowh + 1) as usize))
}

/// A page of segments.
fn page_of(size: (usize, usize), segs: Vec<Vec<u8>>) -> Vec<u8> {
    let mut data = page_info(size.0 as u32, size.1 as u32, 0);
    for s in segs {
        data.extend(s);
    }
    data.extend(end_of_page(99));
    data
}

/// Random symbols of the given sizes.
fn sized(rng: &mut Rng, dims: &[(usize, usize)]) -> Vec<Bitmap> {
    dims.iter().map(|&(w, h)| image(rng, w, h)).collect()
}

/// Symbols of the sizes, grouped into height classes in the order they
/// come.
fn classes_of(syms: Vec<Bitmap>) -> Vec<Vec<HSym>> {
    let mut out: Vec<Vec<HSym>> = Vec::new();
    for s in syms {
        match out.last_mut() {
            Some(c) if c[0].bm.h == s.h => c.push(HSym::plain(s)),
            _ => out.push(vec![HSym::plain(s)]),
        }
    }
    out
}

/// A vector for a dictionary: the dictionary (segment 5, after `before`
/// segments), then an arithmetic-coded text region that shows every
/// symbol it exports.
fn dict_vector(
    out: &mut Vec<Vector>,
    name: &str,
    before: Vec<Vec<u8>>,
    d: &HDict,
    refs: &[u8],
    known: &[Bitmap],
    width: usize,
) {
    let seg = hdict_segment(5, refs, d, known);
    let mut all = known.to_vec();
    all.extend(d.classes.iter().flatten().map(|s| s.bm.clone()));
    let shown = exported(&all, &d.export);
    let (insts, size) = shelf(&shown, width);
    let (text, want) = text_segment(6, 6, &[5], size, &shown, &insts, None);
    let mut segs = before;
    segs.push(seg);
    segs.push(text);
    out.push(Vector {
        name: name.into(),
        data: page_of(size, segs),
        globals: None,
        want,
    });
}

/// Symbol sizes that put every line of DH B.4 and DW B.2 to use: widths
/// rising by 0, 1, 2, 3, 10, 11, 74, 75 and more in a class, heights by 1,
/// 2, 3, 4, 11, 12, 75, 76 and more.
fn lines_b4_b2() -> Vec<(usize, usize)> {
    let mut v: Vec<(usize, usize)> = [2, 2, 3, 5, 8, 18, 29, 103, 178, 298]
        .iter()
        .map(|&w| (w, 1))
        .collect();
    v.extend([(3, 3), (5, 3)]);
    v.extend([(2, 6)]);
    v.extend([(4, 10)]);
    v.extend([(3, 21)]);
    v.extend([(2, 33), (6, 33)]);
    v.extend([(2, 108)]);
    v.extend([(3, 184)]);
    v.extend([(2, 300)]);
    v
}

/// DH B.5 and DW B.3: heights stepping by 1, 2, 3, 4, 11, 12, 75, 76,
/// 150, then 0, −1, −255, +300 and −256 and −400, widths by −1, −256, −257
/// and −300 among others.
fn lines_b5_b3() -> Vec<(usize, usize)> {
    let mut v = Vec::new();
    // Widths in a class: the first is the delta from 0.
    let class =
        |h: usize, ws: &[usize]| -> Vec<(usize, usize)> { ws.iter().map(|&w| (w, h)).collect() };
    v.extend(class(1, &[300, 299, 43, 100, 20, 21, 96, 20]));
    v.extend(class(3, &[2]));
    v.extend(class(6, &[3]));
    v.extend(class(10, &[2, 5]));
    v.extend(class(21, &[3]));
    v.extend(class(33, &[4]));
    v.extend(class(108, &[2]));
    v.extend(class(184, &[400, 143, 3]));
    v.extend(class(334, &[2]));
    // Height step 0: another class of the same height.
    v.extend(class(334, &[2]));
    v.extend(class(333, &[3]));
    v.extend(class(78, &[2]));
    v.extend(class(378, &[2]));
    v.extend(class(122, &[2]));
    v.extend(class(522, &[1]));
    v.extend(class(122, &[2]));
    v
}

fn dict_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0xD198_0000_0000_0001);
    // 1. Standard tables B.4, B.2, B.1, uncompressed bitmaps.
    let mut syms = symbols_for_test(&mut rng, 14);
    syms.sort_by_key(|b| (b.h, b.w));
    let d = HDict::new(classes_of(syms), 0);
    dict_vector(out, "huff-dict-raw", vec![], &d, &[], &[], 70);
    // 2. The same, MMR.
    let mut syms = symbols_for_test(&mut rng, 14);
    syms.sort_by_key(|b| (b.h, b.w));
    let mut d = HDict::new(classes_of(syms), 0);
    d.mmr = vec![true; d.classes.len()];
    dict_vector(out, "huff-dict-mmr", vec![], &d, &[], &[], 70);
    // 2b. The same with the MMR data keeping its EOFB inside BMSIZE.
    d.eofb = true;
    dict_vector(out, "huff-dict-mmr-eofb", vec![], &d, &[], &[], 70);
    // 3. Some classes uncompressed, some MMR, tables B.5 and B.3, widths
    // falling as well as rising.
    let mut syms = symbols_for_test(&mut rng, 16);
    syms.sort_by_key(|b| (b.h, std::cmp::Reverse(b.w)));
    let mut d = HDict::new(classes_of(syms), 0);
    d.dh = Sel::Std(5);
    d.dw = Sel::Std(3);
    d.mmr = (0..d.classes.len()).map(|i| i % 2 == 1).collect();
    dict_vector(out, "huff-dict-mixed-b5b3", vec![], &d, &[], &[], 70);
    // 4. Every line of B.4 and B.2.
    let syms = sized(&mut rng, &lines_b4_b2());
    let mut d = HDict::new(classes_of(syms), 0);
    d.mmr = (0..d.classes.len()).map(|i| i % 3 == 0).collect();
    dict_vector(out, "huff-dict-lines-b4b2", vec![], &d, &[], &[], 400);
    // 5. Every line of B.5 and B.3.
    let syms = sized(&mut rng, &lines_b5_b3());
    let mut d = HDict::new(classes_of(syms), 0);
    d.dh = Sel::Std(5);
    d.dw = Sel::Std(3);
    d.mmr = (0..d.classes.len()).map(|i| i % 2 == 0).collect();
    dict_vector(out, "huff-dict-lines-b5b3", vec![], &d, &[], &[], 600);
    // 6. B.4 with B.3, B.5 with B.2.
    let mut syms = symbols_for_test(&mut rng, 10);
    syms.sort_by_key(|b| (b.h, b.w));
    let mut d = HDict::new(classes_of(syms.clone()), 0);
    d.dw = Sel::Std(3);
    dict_vector(out, "huff-dict-b4b3", vec![], &d, &[], &[], 70);
    let mut d = HDict::new(classes_of(syms), 0);
    d.dh = Sel::Std(5);
    dict_vector(out, "huff-dict-b5b2", vec![], &d, &[], &[], 70);
}

// ---------------------------------------------------------------------------
// More dictionaries: inputs and exports, custom tables, big bitmaps,
// aggregates

/// An arithmetic-coded dictionary (the existing encoder) of `syms`, sorted
/// by height, all exported.
fn arith_dict(number: u32, syms: &[Bitmap]) -> Vec<u8> {
    let spec = DictSpec {
        inputs: 0,
        new: syms
            .iter()
            .map(|b| NewSym {
                bm: b.clone(),
                of: None,
            })
            .collect(),
        template: 0,
        at: NOMINAL_AT,
        rtemplate: 0,
        rat: NOMINAL_REFINE_AT,
        refagg: false,
        export: vec![true; syms.len()],
        start: None,
        used: false,
        retain: false,
    };
    dict_segment(number, &[], &spec, &[]).0
}

/// `base` as a bitmap of w × h with about one pixel in `every` flipped.
fn refine_of(rng: &mut Rng, base: &Bitmap, w: usize, h: usize, every: u64) -> Bitmap {
    let mut bm = Bitmap::new(w, h, 0).unwrap();
    for y in 0..h {
        for x in 0..w {
            let mut v = base.get(x as i64, y as i64);
            if rng.next() % every == 0 {
                v ^= 1;
            }
            bm.set(x, y, v);
        }
    }
    bm
}

/// Random noise, w × h.
fn noise(rng: &mut Rng, w: usize, h: usize) -> Bitmap {
    let mut bm = Bitmap::new(w, h, 0).unwrap();
    for y in 0..h {
        for x in 0..w {
            bm.set(x, y, (rng.next() >> 20) as u32 & 1);
        }
    }
    bm
}

fn export_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0xD198_0000_0000_0002);
    // Inputs from an arithmetic dictionary, and 300 tiny new symbols of
    // which most are exported: runs of 0 to 3, 20 and 272.
    let known = symbols_for_test(&mut rng, 6);
    let mut tiny = Vec::new();
    for h in 1..=3usize {
        for k in 0..100usize {
            tiny.push(image(&mut rng, 1 + k * 4 / 100, h));
        }
    }
    let mut d = HDict::new(classes_of(tiny), known.len());
    let mut export = vec![true, false, true, false, false, true];
    export.extend([false; 20]);
    export.extend([true; 5]);
    export.extend([false; 3]);
    export.extend([true; 272]);
    d.export = export;
    d.mmr = vec![true, false, true];
    let input = arith_dict(1, &known);
    dict_vector(out, "huff-dict-export", vec![input], &d, &[1], &known, 400);
    // A Huffman dictionary as the input of a Huffman one.
    let mut a = symbols_for_test(&mut rng, 8);
    a.sort_by_key(|b| (b.h, b.w));
    let da = HDict::new(classes_of(a.clone()), 0);
    let first = hdict_segment(1, &[], &da, &[]);
    let mut b = symbols_for_test(&mut rng, 8);
    b.sort_by_key(|b| (b.h, b.w));
    let mut db = HDict::new(classes_of(b), a.len());
    db.export = (0..16).map(|i| i % 3 != 1).collect();
    db.mmr = vec![true; db.classes.len()];
    dict_vector(out, "huff-dict-chain", vec![first], &db, &[1], &a, 120);
}

fn custom_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0xD198_0000_0000_0003);
    // Custom DH, DW (with OOB) and BMSIZE tables, in segments before the
    // dictionary.
    let mut syms = symbols_for_test(&mut rng, 20);
    syms.sort_by_key(|b| (b.h, b.w));
    let (s10, dh) = table_segment(10, &custom_table(0, &[0, 1, 3, 5], false, 1, 3, 4));
    let (s11, dw) = table_segment(11, &custom_table(-4, &[2, 3, 4], true, 2, 3, 4));
    let (s12, bm) = table_segment(12, &custom_table(0, &[3, 6, 9], false, 0, 3, 4));
    let mut d = HDict::new(classes_of(syms.clone()), 0);
    d.dh = Sel::Custom(dh, 10);
    d.dw = Sel::Custom(dw, 11);
    d.bmsize = Sel::Custom(bm, 12);
    d.mmr = (0..d.classes.len()).map(|i| i % 2 == 0).collect();
    dict_vector(
        out,
        "huff-dict-custom",
        vec![s10, s11, s12],
        &d,
        &[],
        &[],
        100,
    );
    // A custom DW table with a line that has no code (the widths don't
    // step by 5 to 8), prefix and range lengths in 3 and 4 bits.
    let mut c = custom_table(1, &[1, 1, 2, 3, 4, 4], true, 3, 3, 4);
    c.lines[2].0 = 0;
    let (s20, dw) = table_segment(20, &c);
    let widths: Vec<(usize, usize)> = vec![
        (1, 4),
        (2, 4),
        (3, 4),
        (12, 4),
        (13, 4),
        (30, 4),
        (20, 5),
        (21, 5),
    ];
    let mut d = HDict::new(classes_of(sized(&mut rng, &widths)), 0);
    d.dw = Sel::Custom(dw, 20);
    dict_vector(out, "huff-dict-custom-gap", vec![s20], &d, &[], &[], 120);
    // One bitmap of more than 65,807 bytes of MMR: the upper line of B.1.
    let big = noise(&mut rng, 1500, 400);
    let mut d = HDict::new(classes_of(vec![big.clone()]), 0);
    d.mmr = vec![true];
    assert!(mmr_data(&big).len() > 65_808, "{}", mmr_data(&big).len());
    dict_vector(out, "huff-dict-bmsize-big", vec![], &d, &[], &[], 1510);
}

/// Instances at the given places and sizes.
fn place(ids: &[(usize, i64, i64)]) -> Vec<Inst> {
    ids.iter()
        .map(|&(id, x, y)| Inst {
            id,
            x,
            y,
            refined: None,
        })
        .collect()
}

/// The picture of an aggregate of `insts` over `syms`.
fn render(syms: &[Bitmap], insts: &[Inst], w: usize, h: usize) -> Bitmap {
    let mut bm = Bitmap::new(w, h, 0).unwrap();
    for i in insts {
        let shown = i.refined.as_ref().map_or(&syms[i.id], |r| &r.0);
        paste(&mut bm, shown, i.x, i.y, 0);
    }
    bm
}

/// New symbols over `known`: each a refinement of an earlier one, one or
/// more instances, in classes of equal height. The classes and every symbol
/// (known, then new).
fn agg_classes(rng: &mut Rng, known: &[Bitmap]) -> (Vec<Vec<HSym>>, Vec<Bitmap>) {
    let mut all = known.to_vec();
    // New symbols: each a refinement of an earlier one, one or more
    // instances, in classes of equal height.
    let mut classes: Vec<Vec<HSym>> = Vec::new();
    for (h, n) in [(5usize, 3usize), (7, 3), (9, 4)] {
        let mut class = Vec::new();
        for k in 0..n {
            let w = 4 + k * 2;
            let hsym = if k % 3 == 2 {
                // Several instances: two or three symbols, one refined.
                let ids = [
                    (k % all.len(), 0i64, 0i64),
                    ((k + 2) % all.len(), 3, 1),
                    ((k + 4) % all.len(), 1, 3),
                ];
                let mut insts = place(&ids[..2 + k % 2]);
                insts.sort_by_key(|i| (i.y, i.x));
                let mid = insts.len() / 2;
                let sym = &all[insts[mid].id];
                let (rw, rh) = (sym.w + 1, sym.h);
                let r = refine_of(rng, sym, rw, rh, 6);
                insts[mid].refined = Some((r, 1, -1));
                let bm = render(&all, &insts, w, h);
                HSym {
                    bm,
                    agg: Some(Agg::Many(insts)),
                }
            } else {
                let of = (k * 2 + 1) % all.len();
                let bm = refine_of(rng, &all[of], w, h, 5);
                HSym {
                    bm,
                    agg: Some(Agg::One {
                        of,
                        dx: k as i64 % 3 - 1,
                        dy: 1 - k as i64 % 3,
                    }),
                }
            };
            all.push(hsym.bm.clone());
            class.push(hsym);
        }
        classes.push(class);
    }
    (classes, all)
}

/// An arithmetic-coded dictionary with aggregate coding (REFAGGNINST of one
/// or more) of the classes over `known`, exporting every symbol from the
/// `first`th. The existing encoder only writes one-instance aggregates.
fn arith_agg_dict(
    number: u32,
    refs: &[u8],
    known: &[Bitmap],
    classes: &[Vec<HSym>],
    rtemplate: u8,
    rat: [(i8, i8); 2],
    first: usize,
) -> Vec<u8> {
    let count: usize = classes.iter().map(Vec::len).sum();
    let total = known.len() + count;
    let codelen = code_len(total);
    let mut e = Enc::new();
    let mut gr = gr_ctx();
    let (mut dh, mut dw, mut ex, mut ai) = (int_ctx(), int_ctx(), int_ctx(), int_ctx());
    let (mut rdx, mut rdy) = (int_ctx(), int_ctx());
    let (mut dt, mut fs, mut ds, mut ri) = (int_ctx(), int_ctx(), int_ctx(), int_ctx());
    let (mut rdw, mut rdh) = (int_ctx(), int_ctx());
    let mut id = vec![(0, 0); 1 << (codelen + 1)];
    let mut all = known.to_vec();
    let mut height = 0i64;
    for class in classes {
        let h = class[0].bm.h as i64;
        enc_int(&mut e, &mut dh, Some(h - height));
        height = h;
        let mut width = 0i64;
        for s in class {
            enc_int(&mut e, &mut dw, Some(s.bm.w as i64 - width));
            width = s.bm.w as i64;
            match s.agg.as_ref().unwrap() {
                Agg::One { of, dx, dy } => {
                    enc_int(&mut e, &mut ai, Some(1));
                    enc_id(&mut e, &mut id, codelen, *of);
                    enc_int(&mut e, &mut rdx, Some(*dx));
                    enc_int(&mut e, &mut rdy, Some(*dy));
                    refine_into(
                        &mut e,
                        &mut gr,
                        &s.bm,
                        &all[*of],
                        (*dx, *dy),
                        rtemplate,
                        false,
                        rat,
                    );
                }
                Agg::Many(insts) => {
                    enc_int(&mut e, &mut ai, Some(insts.len() as i64));
                    // The text region of Table 17: one-line strips, top left
                    // corner, refinement on, the strip's T from 0.
                    enc_int(&mut e, &mut dt, Some(0));
                    let (mut stript, mut firsts) = (0i64, 0i64);
                    let mut k = 0;
                    while k < insts.len() {
                        let t = insts[k].y;
                        enc_int(&mut e, &mut dt, Some(t - stript));
                        stript = t;
                        let mut curs = 0i64;
                        let mut firstin = true;
                        while k < insts.len() && insts[k].y == t {
                            let i = &insts[k];
                            if firstin {
                                enc_int(&mut e, &mut fs, Some(i.x - firsts));
                                firsts = i.x;
                                firstin = false;
                            } else {
                                enc_int(&mut e, &mut ds, Some(i.x - curs));
                            }
                            enc_id(&mut e, &mut id, codelen, i.id);
                            let sym = &all[i.id];
                            let shown = if let Some((bm, dx, dy)) = &i.refined {
                                enc_int(&mut e, &mut ri, Some(1));
                                let (w, h) =
                                    (bm.w as i64 - sym.w as i64, bm.h as i64 - sym.h as i64);
                                enc_int(&mut e, &mut rdw, Some(w));
                                enc_int(&mut e, &mut rdh, Some(h));
                                enc_int(&mut e, &mut rdx, Some(*dx));
                                enc_int(&mut e, &mut rdy, Some(*dy));
                                refine_into(
                                    &mut e,
                                    &mut gr,
                                    bm,
                                    sym,
                                    ((w >> 1) + dx, (h >> 1) + dy),
                                    rtemplate,
                                    false,
                                    rat,
                                );
                                bm
                            } else {
                                enc_int(&mut e, &mut ri, Some(0));
                                sym
                            };
                            curs = i.x + shown.w as i64 - 1;
                            k += 1;
                        }
                        // Every strip ends with its OOB, the last too.
                        enc_int(&mut e, &mut ds, None);
                    }
                }
            }
            all.push(s.bm.clone());
        }
        enc_int(&mut e, &mut dw, None);
    }
    // Export runs: the known symbols not exported, the new ones.
    enc_int(&mut e, &mut ex, Some(first as i64));
    enc_int(&mut e, &mut ex, Some((total - first) as i64));
    let mut d = (u16::from(true) << 1 | u16::from(rtemplate) << 12)
        .to_be_bytes()
        .to_vec();
    for (x, y) in NOMINAL_AT.iter().take(4) {
        d.extend([*x as u8, *y as u8]);
    }
    if rtemplate == 0 {
        for (x, y) in rat {
            d.extend([x as u8, y as u8]);
        }
    }
    d.extend(((total - first) as u32).to_be_bytes());
    d.extend((count as u32).to_be_bytes());
    d.extend(e.finish());
    segment(number, 0, refs, &d)
}

/// Aggregates of several instances in an arithmetic dictionary: the end of
/// a text region (its last strip's OOB) is part of the symbol.
fn arith_aggregate_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0xD198_0000_0000_0004);
    for (rtemplate, rat) in [
        (0u8, NOMINAL_REFINE_AT),
        (0, MOVED_REFINE_AT),
        (1, [(0, 0); 2]),
    ] {
        let known = symbols_for_test(&mut rng, 6);
        let (classes, all) = agg_classes(&mut rng, &known);
        let dict = arith_agg_dict(5, &[1], &known, &classes, rtemplate, rat, 3);
        let flags: Vec<bool> = (0..all.len()).map(|i| i >= 3).collect();
        let shown = exported(&all, &flags);
        let (insts, size) = shelf(&shown, 80);
        let (text, want) = text_segment(6, 6, &[5], size, &shown, &insts, None);
        let name = format!(
            "arith-dict-refagg-many-rt{rtemplate}{}",
            if rat == MOVED_REFINE_AT { "m" } else { "" }
        );
        out.push(Vector {
            name,
            data: page_of(size, vec![arith_dict(1, &known), dict, text]),
            globals: None,
            want,
        });
    }
}

fn aggregate_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0xD198_0000_0000_0004);
    for (rtemplate, rat) in [
        (0u8, NOMINAL_REFINE_AT),
        (0, MOVED_REFINE_AT),
        (1, [(0, 0); 2]),
    ] {
        let known = symbols_for_test(&mut rng, 6);
        let (classes, all) = agg_classes(&mut rng, &known);
        let mut d = HDict::new(classes, known.len());
        d.refagg = true;
        d.rtemplate = rtemplate;
        d.rat = rat;
        d.export = (0..all.len()).map(|i| i >= 3).collect();
        let name = format!(
            "huff-dict-refagg-rt{rtemplate}{}",
            if rat == MOVED_REFINE_AT { "m" } else { "" }
        );
        dict_vector(
            out,
            &name,
            vec![arith_dict(1, &known)],
            &d,
            &[1],
            &known,
            80,
        );
    }
    // An aggregate of 20 instances (the 16 to 271 line of B.1), with a
    // custom AGGINST table and DW, DH custom too.
    let known = symbols_for_test(&mut rng, 5);
    let mut insts: Vec<Inst> = (0..20)
        .map(|k| Inst {
            id: k % known.len(),
            x: 1 + 3 * (k as i64 % 10),
            y: 1 + 7 * (k as i64 / 10),
            refined: None,
        })
        .collect();
    insts.sort_by_key(|i| (i.y, i.x));
    let (w, h) = (40usize, 16usize);
    let big = HSym {
        bm: render(&known, &insts, w, h),
        agg: Some(Agg::Many(insts)),
    };
    let one = HSym {
        bm: refine_of(&mut rng, &known[0], 6, h, 7),
        agg: Some(Agg::One {
            of: 0,
            dx: 0,
            dy: 0,
        }),
    };
    let mut d = HDict::new(vec![vec![one.clone(), big.clone()]], known.len());
    d.refagg = true;
    d.export = vec![true; known.len() + 2];
    dict_vector(
        out,
        "huff-dict-agg20",
        vec![arith_dict(1, &known)],
        &d,
        &[1],
        &known,
        80,
    );
    let (s30, agg) = table_segment(30, &custom_table(1, &[0, 3, 5, 8], false, 1, 3, 4));
    let (s31, dh) = table_segment(31, &custom_table(1, &[4, 6], false, 0, 3, 4));
    let (s32, dw) = table_segment(32, &custom_table(0, &[3, 5, 7], true, 2, 3, 4));
    let mut d = HDict::new(vec![vec![one, big]], known.len());
    d.refagg = true;
    d.rtemplate = 1;
    d.export = vec![true; known.len() + 2];
    d.agg = Sel::Custom(agg, 30);
    d.dh = Sel::Custom(dh, 31);
    d.dw = Sel::Custom(dw, 32);
    dict_vector(
        out,
        "huff-dict-agg-custom",
        vec![arith_dict(1, &known), s30, s31, s32],
        &d,
        &[1],
        &known,
        80,
    );
}

// ---------------------------------------------------------------------------
// Text regions

/// Prefix lengths for `n` symbols of equal length.
fn lens_uniform(n: usize) -> Vec<u8> {
    vec![code_len(n).max(1) as u8; n]
}

/// A complete code whose lengths differ: 1, 2, 3 ... and the last two alike.
fn lens_varied(n: usize) -> Vec<u8> {
    (0..n)
        .map(|i| (i + 1).min(n.saturating_sub(1)).max(1) as u8)
        .collect()
}

fn text_vector(
    out: &mut Vec<Vector>,
    name: &str,
    syms: &[Bitmap],
    te: &TextEnc,
    insts: &[Inst],
    size: (usize, usize),
    tables: Vec<Vec<u8>>,
) {
    let (seg, want) = text_segment_h(6, 6, &[1], size, syms, insts, te);
    let mut segs = vec![arith_dict(1, syms)];
    segs.extend(tables);
    segs.push(seg);
    out.push(Vector {
        name: name.into(),
        data: page_of(size, segs),
        globals: None,
        want,
    });
}

/// Instances of random symbols in lines of the S axis, one line to a strip
/// base, placed for the reference corner `corner` and transposition:
/// non-transposed lines are rows, transposed ones columns, each line's
/// instances at T = base + something under `strips`. Refined instances
/// (every third) change the symbol a little.
#[allow(clippy::too_many_arguments)]
fn row_layout(
    rng: &mut Rng,
    syms: &[Bitmap],
    te: &TextEnc,
    lines: usize,
    s_len: usize,
    refine_every: usize,
    used: &[usize],
) -> (Vec<Inst>, (usize, usize)) {
    let strips = 1i64 << te.log_strips;
    let top = matches!(te.corner, 1 | 3);
    let left = matches!(te.corner, 0 | 1);
    let mut v = Vec::new();
    let mut t_max = 0i64;
    for line in 0..lines {
        let tb = 24 + line as i64 * 24;
        let mut s = 1i64;
        let mut n = 0usize;
        loop {
            let id = used[rng.next() as usize % used.len()];
            let sym = &syms[id];
            let refined =
                (te.refine.is_some() && refine_every > 0 && n % refine_every == 0).then(|| {
                    let (rw, rh) = (sym.w + n % 2, sym.h + 1 - n % 2);
                    (
                        refine_of(rng, sym, rw, rh, 6),
                        (n % 3) as i64 - 1,
                        1 - (n % 3) as i64,
                    )
                });
            let shown = refined.as_ref().map_or(sym, |r| &r.0);
            let (w, h) = (shown.w as i64, shown.h as i64);
            let e = if te.transposed { h } else { w };
            if s + e + 1 > s_len as i64 {
                break;
            }
            let t = tb + (rng.next() % strips as u64) as i64;
            t_max = t_max.max(t);
            let (x, y) = if te.transposed {
                (if left { t } else { t - w + 1 }, s)
            } else {
                (s, if top { t } else { t - h + 1 })
            };
            v.push(Inst { id, x, y, refined });
            s += e + 1 + (rng.next() % 3) as i64;
            n += 1;
        }
    }
    let t_len = (t_max + 24) as usize;
    let size = if te.transposed {
        (t_len, s_len)
    } else {
        (s_len, t_len)
    };
    (v, size)
}

fn text_option_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0xD198_0000_0000_0005);
    let syms = symbols_for_test(&mut rng, 8);
    let all: Vec<usize> = (0..8).collect();
    let rat1 = MOVED_REFINE_AT;
    // The tables: each of B.6 B.7, B.8 B.9 B.10, B.11 B.12 B.13, B.14 B.15
    // (the refinement ones with refinement) at least twice.
    let combos: [(u8, u8, u8, u8, u32, i64, Option<(u8, [(i8, i8); 2])>); 9] = [
        (6, 8, 11, 14, 0, 0, None),
        (7, 9, 12, 15, 0, 0, Some((0, rat1))),
        (6, 10, 13, 14, 2, -3, Some((1, [(0, 0); 2]))),
        (7, 8, 12, 15, 1, 7, None),
        (6, 9, 11, 15, 3, 15, Some((0, NOMINAL_REFINE_AT))),
        (7, 10, 13, 14, 2, -16, Some((0, rat1))),
        (6, 8, 13, 15, 3, 0, None),
        (7, 9, 11, 14, 1, 1, Some((1, [(0, 0); 2]))),
        (6, 10, 12, 14, 0, -1, Some((0, rat1))),
    ];
    for (k, (fs, ds, dt, rd, log, off, refine)) in combos.into_iter().enumerate() {
        let te = TextEnc {
            tabs: TextTabs::std(fs, ds, dt, rd),
            ids: IdEnc::Lens(if k % 2 == 0 {
                lens_varied(8)
            } else {
                lens_uniform(8)
            }),
            log_strips: log,
            ds_offset: off,
            refine,
            corner: 1,
            transposed: false,
        };
        let (insts, size) = row_layout(&mut rng, &syms, &te, 3, 90, 3, &all);
        let name = format!(
            "huff-text-b{fs}b{ds}b{dt}b{rd}-s{}-o{off}{}",
            1 << log,
            if refine.is_some() { "-refine" } else { "" }
        );
        text_vector(out, &name, &syms, &te, &insts, size, vec![]);
    }
    // Every corner, with and without transposition.
    for transposed in [false, true] {
        for corner in 0..4u8 {
            let te = TextEnc {
                tabs: TextTabs::std(6, 8, 11, 14),
                ids: IdEnc::Lens(lens_uniform(8)),
                log_strips: u32::from(corner) % 3,
                ds_offset: i64::from(corner) - 1,
                refine: (corner % 2 == 0).then_some((0, NOMINAL_REFINE_AT)),
                corner,
                transposed,
            };
            let (insts, size) = row_layout(&mut rng, &syms, &te, 3, 90, 4, &all);
            let name = format!(
                "huff-text-corner{corner}{}",
                if transposed { "-transposed" } else { "" }
            );
            text_vector(out, &name, &syms, &te, &insts, size, vec![]);
        }
    }
}

/// Values that put every line of `t` to use: the ends and the middle of
/// each, a few beyond the range lines, within `lo..=hi`.
fn probes(t: &HT, lo: i64, hi: i64, far: bool) -> Vec<i64> {
    let mut v = Vec::new();
    for l in t.lines.iter().filter(|l| l.pref > 0) {
        match l.kind {
            0 => {
                let n = 1i64 << l.range;
                v.extend([l.low, l.low + n / 2, l.low + n - 1]);
            }
            1 => v.extend(
                [l.low, l.low - 1, l.low - 40]
                    .into_iter()
                    .chain(far.then_some(l.low - 700)),
            ),
            2 => v.extend(
                [l.low, l.low + 1, l.low + 40]
                    .into_iter()
                    .chain(far.then_some(l.low + 700)),
            ),
            _ => {}
        }
    }
    v.retain(|x| (lo..=hi).contains(x));
    v.sort_unstable();
    v.dedup();
    v
}

/// The `deltas` in an order that alternates the largest and the smallest,
/// which keeps a running position near where it started.
fn alternate(deltas: &[i64]) -> Vec<i64> {
    let mut sorted = deltas.to_vec();
    sorted.sort_unstable();
    let (mut a, mut b) = (0, sorted.len());
    let mut order = Vec::new();
    let mut big = true;
    while a < b {
        if big {
            b -= 1;
            order.push(sorted[b]);
        } else {
            order.push(sorted[a]);
            a += 1;
        }
        big = !big;
    }
    order
}

/// The `deltas` in strips: in each, `pos + delta` stays within `lo..=hi`
/// from `start`, each step then moving to `pos + delta + shift`.
fn walk(deltas: &[i64], start: i64, lo: i64, hi: i64, shift: i64) -> Vec<Vec<i64>> {
    let mut strips = vec![Vec::new()];
    let mut pos = start;
    for d in alternate(deltas) {
        if !(lo..=hi).contains(&(pos + d)) {
            assert!((lo..=hi).contains(&(start + d)), "{d} never fits");
            strips.push(Vec::new());
            pos = start;
        }
        strips.last_mut().unwrap().push(d);
        pos += d + shift;
    }
    strips
}

fn sweep_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0xD198_0000_0000_0006);
    let small = {
        let mut v = vec![image(&mut rng, 3, 4), image(&mut rng, 3, 4)];
        v.sort_by_key(|b| b.h);
        v
    };
    // DS: one strip with an instance for every probe of the table.
    for ds in [8u8, 9, 10] {
        let t = HT::std(ds);
        let wide = 13_000i64;
        let p = probes(&t, -4800, 4800, true);
        let start = wide / 2;
        let strips = walk(&p, start, 0, wide - 3, 2);
        let mut insts = Vec::new();
        for (k, steps) in strips.iter().enumerate() {
            let y = 2 + 6 * k as i64;
            insts.push(Inst {
                id: 0,
                x: start,
                y,
                refined: None,
            });
            let mut curs = start + 2;
            for d in steps {
                let x = curs + d;
                insts.push(Inst {
                    id: (x % 2) as usize,
                    x,
                    y,
                    refined: None,
                });
                curs = x + 2;
            }
        }
        let height = 2 + 6 * strips.len() + 6;
        let te = TextEnc {
            tabs: TextTabs::std(6, ds, 11, 14),
            ids: IdEnc::Lens(vec![1, 1]),
            log_strips: 0,
            ds_offset: 0,
            refine: None,
            corner: 1,
            transposed: false,
        };
        text_vector(
            out,
            &format!("huff-text-sweep-ds-b{ds}"),
            &small,
            &te,
            &insts,
            (wide as usize, height),
            vec![],
        );
    }
    // FS: a strip to an instance, 6 rows apart (B.11's 5 to 6).
    for fs in [6u8, 7] {
        let t = HT::std(fs);
        let p = probes(&t, -3300, 3300, true);
        // From the page's left, with room for the walk's lowest and highest
        // points.
        let order = alternate(&p);
        let (mut low, mut high, mut at) = (0i64, 0i64, 0i64);
        for d in &order {
            at += d;
            low = low.min(at);
            high = high.max(at);
        }
        let start = 10 - low;
        let wide = start + high + 20;
        let mut insts = Vec::new();
        let mut pos = start;
        // The first strip's FS is its distance from 0.
        for (k, d) in std::iter::once(start)
            .chain(order.iter().copied())
            .enumerate()
        {
            pos = if k == 0 { d } else { pos + d };
            insts.push(Inst {
                id: k % 2,
                x: pos,
                y: 2 + 6 * k as i64,
                refined: None,
            });
        }
        let h = 2 + 6 * insts.len() + 6;
        let te = TextEnc {
            tabs: TextTabs::std(fs, 8, 11, 14),
            ids: IdEnc::Lens(vec![1, 1]),
            log_strips: 0,
            ds_offset: 0,
            refine: None,
            corner: 1,
            transposed: false,
        };
        text_vector(
            out,
            &format!("huff-text-sweep-fs-b{fs}"),
            &small,
            &te,
            &insts,
            (wide as usize, h),
            vec![],
        );
    }
    // DT: an instance to a strip, the strips as far apart as the table's
    // probes say.
    for dt in [11u8, 12, 13] {
        let t = HT::std(dt);
        let p = probes(&t, 1, 400, false);
        let mut insts = Vec::new();
        let mut y = 0i64;
        for (k, d) in p.iter().enumerate() {
            y += if k == 0 { 0 } else { *d };
            insts.push(Inst {
                id: k % 2,
                x: 1 + (k as i64 % 5),
                y,
                refined: None,
            });
        }
        let te = TextEnc {
            tabs: TextTabs::std(6, 8, dt, 14),
            ids: IdEnc::Lens(vec![1, 1]),
            log_strips: 0,
            ds_offset: 0,
            refine: None,
            corner: 1,
            transposed: false,
        };
        // The first strip's value is y + 1, which is probes[0].
        assert_eq!(p[0], 1);
        let size = (12, (y + 8) as usize);
        text_vector(
            out,
            &format!("huff-text-sweep-dt-b{dt}"),
            &small,
            &te,
            &insts,
            size,
            vec![],
        );
    }
    // RDW, RDH, RDX, RDY: refined instances of a 40 × 40 symbol, each
    // role taking every probe of the table.
    let base = vec![image(&mut rng, 40, 40), image(&mut rng, 40, 40)];
    for rd in [14u8, 15] {
        let t = HT::std(rd);
        let p = probes(&t, -35, 60, false);
        let n = p.len();
        let mut insts = Vec::new();
        let mut x = 2i64;
        for i in 0..n {
            let id = i % 2;
            let (rdw, rdh) = (p[i], p[(i + 7) % n]);
            let (rdx, rdy) = (p[(i + 13) % n], p[(i + 19) % n]);
            let (w, h) = ((40 + rdw) as usize, (40 + rdh) as usize);
            let bm = refine_of(&mut rng, &base[id], w, h, 9);
            insts.push(Inst {
                id,
                x,
                y: 2,
                refined: Some((bm, rdx, rdy)),
            });
            x += w as i64 + 2;
        }
        let te = TextEnc {
            tabs: TextTabs::std(6, 8, 11, rd),
            ids: IdEnc::Lens(vec![1, 1]),
            log_strips: 0,
            ds_offset: 0,
            refine: Some((0, MOVED_REFINE_AT)),
            corner: 1,
            transposed: false,
        };
        text_vector(
            out,
            &format!("huff-text-sweep-rd-b{rd}"),
            &base,
            &te,
            &insts,
            (x as usize, 110),
            vec![],
        );
    }
    // RSIZE: refinements of 3 × 3 (under 16 bytes), 40 × 40 and 120 × 120
    // noise (272 bytes and over).
    let mut syms = vec![
        image(&mut rng, 3, 3),
        noise(&mut rng, 40, 40),
        noise(&mut rng, 120, 120),
    ];
    syms.sort_by_key(|b| b.h);
    let mut insts = Vec::new();
    let mut x = 2i64;
    for (id, sym) in syms.iter().enumerate() {
        for k in 0..2 {
            let bm = refine_of(&mut rng, sym, sym.w, sym.h, 4 + k);
            insts.push(Inst {
                id,
                x,
                y: 2,
                refined: Some((bm, 0, 0)),
            });
            x += sym.w as i64 + 2;
        }
    }
    let te = TextEnc {
        tabs: TextTabs::std(6, 8, 11, 14),
        ids: IdEnc::Lens(lens_varied(3)),
        log_strips: 0,
        ds_offset: 0,
        refine: Some((0, NOMINAL_REFINE_AT)),
        corner: 1,
        transposed: false,
    };
    text_vector(
        out,
        "huff-text-sweep-rsize",
        &syms,
        &te,
        &insts,
        (x as usize, 130),
        vec![],
    );
}

fn id_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0xD198_0000_0000_0007);
    // 45 symbols of which 20 are used: prefix lengths of a complete code
    // for those, 0 for the rest, in runs of every kind the run codes
    // cover (single zeros, 3 to 10, 11 to 138; equal lengths 3 to 6 and
    // more times).
    let syms = symbols_for_test(&mut rng, 45);
    let used: Vec<usize> = [
        5usize, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 30, 31, 44,
    ]
    .to_vec();
    let codes = balanced(used.len(), 0);
    let mut lens = vec![0u8; 45];
    for (k, &u) in used.iter().enumerate() {
        lens[u] = codes[k];
    }
    // The zeros: 0..5 five of them (a 33), 22..30 eight, 32..44 twelve (a
    // 34), and singles inside the used runs.
    lens[9] = 0;
    lens[15] = 0;
    let used_now: Vec<usize> = (0..45).filter(|i| lens[*i] > 0).collect();
    // The lengths with two holes are no longer complete, which is allowed.
    let te = TextEnc {
        tabs: TextTabs::std(6, 8, 11, 14),
        ids: IdEnc::Lens(lens),
        log_strips: 0,
        ds_offset: 0,
        refine: None,
        corner: 1,
        transposed: false,
    };
    let (insts, size) = row_layout(&mut rng, &syms, &te, 3, 90, 0, &used_now);
    text_vector(out, "huff-text-ids-runs", &syms, &te, &insts, size, vec![]);
    // Runs of 179 and 11 zeros, and eight equal lengths.
    let syms = symbols_for_test(&mut rng, 400);
    let mut lens = vec![0u8; 400];
    lens[200] = 1;
    lens[399] = 2;
    for l in lens.iter_mut().skip(380).take(8) {
        *l = 5;
    }
    let used_now: Vec<usize> = (0..400).filter(|i| lens[*i] > 0).collect();
    let te = TextEnc {
        tabs: TextTabs::std(6, 8, 11, 14),
        ids: IdEnc::Lens(lens),
        log_strips: 0,
        ds_offset: 0,
        refine: None,
        corner: 1,
        transposed: false,
    };
    let (insts, size) = row_layout(&mut rng, &syms, &te, 2, 90, 0, &used_now);
    text_vector(out, "huff-text-ids-long", &syms, &te, &insts, size, vec![]);
}

fn custom_text_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0xD198_0000_0000_0008);
    let syms = symbols_for_test(&mut rng, 8);
    let all: Vec<usize> = (0..8).collect();
    let mk = |n: u32, c: &Custom| {
        let (seg, t) = table_segment(n, c);
        (seg, Sel::Custom(t, n))
    };
    let (s10, fs) = mk(10, &custom_table(-8, &[3, 4, 5, 6, 8], false, 1, 3, 4));
    let (s11, ds) = mk(11, &custom_table(-6, &[2, 3], true, 2, 2, 3));
    let (s12, dt) = mk(12, &custom_table(1, &[0, 1, 3], false, 0, 3, 4));
    let (s13, rdw) = mk(13, &custom_table(-3, &[1, 2], false, 1, 3, 4));
    let (s14, rdh) = mk(14, &custom_table(-4, &[3], false, 0, 3, 4));
    let (s15, rdx) = mk(15, &custom_table(-2, &[2, 2], false, 2, 3, 4));
    let (s16, rdy) = mk(16, &custom_table(0, &[1, 1, 2], false, 1, 3, 4));
    let (s17, rsize) = mk(17, &custom_table(0, &[4, 7, 9], false, 0, 3, 4));
    let tabs = TextTabs {
        fs,
        ds,
        dt,
        rdw,
        rdh,
        rdx,
        rdy,
        rsize,
    };
    let te = TextEnc {
        tabs,
        ids: IdEnc::Lens(lens_varied(8)),
        log_strips: 1,
        ds_offset: 2,
        refine: Some((0, MOVED_REFINE_AT)),
        corner: 1,
        transposed: false,
    };
    let (insts, size) = row_layout(&mut rng, &syms, &te, 3, 90, 2, &all);
    text_vector(
        out,
        "huff-text-custom-all",
        &syms,
        &te,
        &insts,
        size,
        vec![s10, s11, s12, s13, s14, s15, s16, s17],
    );
    // Two custom tables among the standard ones: DS and RSIZE.
    let (s20, ds) = mk(20, &custom_table(-10, &[1, 3, 5], true, 1, 3, 4));
    let (s21, rsize) = mk(21, &custom_table(0, &[6, 8], false, 0, 3, 4));
    let mut tabs = TextTabs::std(7, 8, 12, 15);
    tabs.ds = ds;
    tabs.rsize = rsize;
    let te = TextEnc {
        tabs,
        ids: IdEnc::Lens(lens_uniform(8)),
        log_strips: 2,
        ds_offset: -2,
        refine: Some((1, [(0, 0); 2])),
        corner: 1,
        transposed: false,
    };
    let (insts, size) = row_layout(&mut rng, &syms, &te, 3, 90, 2, &all);
    text_vector(
        out,
        "huff-text-custom-mix",
        &syms,
        &te,
        &insts,
        size,
        vec![s20, s21],
    );
}

/// Huffman dictionary and Huffman text region together, a dictionary in the
/// globals with its tables, and an intermediate text region refined.
fn together_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0xD198_0000_0000_0009);
    let mut syms = symbols_for_test(&mut rng, 12);
    syms.sort_by_key(|b| (b.h, b.w));
    let (s10, dh) = table_segment(10, &custom_table(0, &[2, 5], false, 0, 3, 4));
    let mut d = HDict::new(classes_of(syms.clone()), 0);
    d.dh = Sel::Custom(dh, 10);
    d.mmr = (0..d.classes.len()).map(|i| i % 2 == 0).collect();
    let dict = hdict_segment(5, &[], &d, &[]);
    let (s11, ds) = table_segment(11, &custom_table(-5, &[2, 4], true, 1, 3, 4));
    let all: Vec<usize> = (0..12).collect();
    let mut tabs = TextTabs::std(7, 9, 12, 15);
    tabs.ds = Sel::Custom(ds, 11);
    let te = TextEnc {
        tabs,
        ids: IdEnc::Lens(lens_varied(12)),
        log_strips: 1,
        ds_offset: 1,
        refine: Some((0, MOVED_REFINE_AT)),
        corner: 1,
        transposed: false,
    };
    let (insts, size) = row_layout(&mut rng, &syms, &te, 3, 90, 3, &all);
    let (text, want) = text_segment_h(6, 6, &[5], size, &syms, &insts, &te);
    // Both Huffman, in the page's stream.
    let data = page_of(
        size,
        vec![s10.clone(), dict.clone(), s11.clone(), text.clone()],
    );
    out.push(Vector {
        name: "huff-both".into(),
        data,
        globals: None,
        want: want.clone(),
    });
    // The dictionary and its table in the globals, the text region's table
    // and region in the page.
    let mut globals = s10.clone();
    globals.extend(dict.clone());
    out.push(Vector {
        name: "huff-globals".into(),
        data: page_of(size, vec![s11.clone(), text]),
        globals: Some(globals),
        want: want.clone(),
    });
    // The same region as an intermediate one, refined as a whole.
    let (inter, shown) = text_segment_h(7, 4, &[5], size, &syms, &insts, &te);
    assert_eq!(shown, want);
    let target = touch_up(&mut rng, &shown, 5..20);
    let mut data = page_info(size.0 as u32, size.1 as u32, 0);
    for s in [s10, dict, s11, inter] {
        data.extend(s);
    }
    data.extend(refinement_segment(
        8,
        42,
        &[7],
        &target,
        &shown,
        (0, 0, 4),
        1,
        false,
        NOMINAL_REFINE_AT,
    ));
    data.extend(end_of_page(99));
    out.push(Vector {
        name: "huff-text-intermediate".into(),
        data,
        globals: None,
        want: target,
    });
}

pub(in super::super) fn vectors(out: &mut Vec<Vector>) {
    dict_vectors(out);
    export_vectors(out);
    custom_vectors(out);
    aggregate_vectors(out);
    arith_aggregate_vectors(out);
    text_option_vectors(out);
    sweep_vectors(out);
    id_vectors(out);
    custom_text_vectors(out);
    together_vectors(out);
}

// ---------------------------------------------------------------------------
// Tests of the tables themselves and of damaged Huffman data

use super::super::huffman::{Bits, Table, standard};

/// B.1 to B.15 are complete prefix codes (Kraft sum 1), their value lines
/// follow each other without a gap and the range lines fit at both ends.
#[test]
fn standard_tables_are_complete_codes() {
    for n in 1..=15u8 {
        let lines = standard_lines(n);
        let mut kraft = 0u64;
        for &(_, pref, _, _) in &lines {
            if pref > 0 {
                kraft += 1u64 << (32 - u32::from(pref));
            }
        }
        assert_eq!(kraft, 1 << 32, "B.{n}");
        let values: Vec<_> = lines.iter().filter(|l| l.3 == 0).collect();
        let lines: Vec<_> = lines.iter().filter(|l| l.1 > 0).cloned().collect();
        for pair in values.windows(2) {
            assert_eq!(pair[0].0 + (1 << pair[0].2), pair[1].0, "B.{n}");
        }
        let last = values.last().unwrap();
        for l in &lines {
            match l.3 {
                1 => assert_eq!(l.0, values[0].0 - 1, "B.{n} lower"),
                2 => assert_eq!(l.0, last.0 + (1 << last.2), "B.{n} upper"),
                _ => {}
            }
        }
        // The tables with an out-of-band line: those for DW (B.2, B.3) and
        // DS (B.8, B.9, B.10).
        let has_oob = lines.iter().any(|l| l.3 == 3);
        assert_eq!(
            has_oob,
            [2, 3, 8, 9, 10].contains(&n),
            "B.{n} out of band line"
        );
        assert!(standard(n).is_some());
    }
    assert!(standard(0).is_none() && standard(16).is_none());
}

/// The codes of B.1 to B.5 against the ones the standard prints (the
/// first of each length is all ones but the last bit, and so on).
#[test]
fn the_first_standard_tables_have_the_printed_codes() {
    // (code, length) in standard_lines order: value lines, lower range,
    // upper range, out of band; length 0 for a line the table hasn't.
    let want: [(u8, &[(u32, u8)]); 5] = [
        (
            1,
            &[(0b0, 1), (0b10, 2), (0b110, 3), (0, 0), (0b111, 3), (0, 0)],
        ),
        (
            2,
            &[
                (0b0, 1),
                (0b10, 2),
                (0b110, 3),
                (0b1110, 4),
                (0b11110, 5),
                (0, 0),
                (0b111110, 6),
                (0b111111, 6),
            ],
        ),
        (
            3,
            &[
                (0b11111110, 8),
                (0b0, 1),
                (0b10, 2),
                (0b110, 3),
                (0b1110, 4),
                (0b11110, 5),
                (0b11111111, 8),
                (0b1111110, 7),
                (0b111110, 6),
            ],
        ),
        (
            4,
            &[
                (0b0, 1),
                (0b10, 2),
                (0b110, 3),
                (0b1110, 4),
                (0b11110, 5),
                (0, 0),
                (0b11111, 5),
                (0, 0),
            ],
        ),
        (
            5,
            &[
                (0b1111110, 7),
                (0b0, 1),
                (0b10, 2),
                (0b110, 3),
                (0b1110, 4),
                (0b11110, 5),
                (0b1111111, 7),
                (0b111110, 6),
                (0, 0),
            ],
        ),
    ];
    for (n, codes) in want {
        let t = HT::std(n);
        assert_eq!(t.lines.len(), codes.len(), "B.{n}");
        for (i, &(code, len)) in codes.iter().enumerate() {
            assert_eq!(t.lines[i].pref, len, "B.{n} line {i}");
            if len > 0 {
                assert_eq!(t.codes[i], code, "B.{n} line {i}");
            }
        }
    }
}

/// Every line of every standard table is used by some vector (so a wrong
/// prefix length, range length or offset anywhere in B.1 to B.15 would
/// show in a round trip).
#[test]
fn every_line_of_the_standard_tables_is_exercised() {
    HITS.with(|h| h.borrow_mut().clear());
    let mut out = Vec::new();
    vectors(&mut out);
    let hits = HITS.with(|h| h.borrow().clone());
    let mut missing = Vec::new();
    for n in 1..=15u8 {
        for (i, l) in standard_lines(n).iter().enumerate() {
            if l.1 > 0 && !hits.contains(&(n, i)) {
                missing.push((n, i));
            }
        }
    }
    assert!(missing.is_empty(), "lines never coded: {missing:?}");
}

/// Values through the encoder's table and back through the decoder's, for
/// the standard tables and a set of custom ones.
#[test]
fn table_values_round_trip() {
    let mut rng = Rng(0x7AB1E);
    let mut tables: Vec<(HT, Table)> = (1..=15u8)
        .map(|n| {
            (
                HT::std(n),
                Rc::try_unwrap(standard(n).unwrap()).ok().unwrap(),
            )
        })
        .collect();
    for c in [
        custom_table(0, &[0], false, 0, 3, 4),
        custom_table(-20, &[2, 3, 0, 5], true, 2, 3, 4),
        custom_table(1000, &[8, 8, 8], true, 1, 4, 4),
        custom_table(-1_000_000, &[20, 1], false, 0, 5, 5),
        custom_table(5, &[1, 1, 1, 1, 1, 1, 1], true, 3, 4, 2),
        custom_table(0, &[3, 3], true, 0, 8, 8),
    ] {
        let (d, t) = c.build();
        tables.push((t, Table::parse(&d).expect("a table segment")));
    }
    for (enc, dec) in &tables {
        let mut vals: Vec<Option<i64>> = Vec::new();
        for l in &enc.lines {
            if l.pref == 0 {
                continue;
            }
            match l.kind {
                0 => {
                    let span = 1i64 << l.range;
                    vals.extend([l.low, l.low + span - 1, l.low + span / 2].map(Some));
                }
                1 => {
                    vals.extend([l.low, l.low - 1, l.low - 70_000, l.low - 4_000_000_000].map(Some))
                }
                2 => {
                    vals.extend([l.low, l.low + 1, l.low + 70_000, l.low + 4_000_000_000].map(Some))
                }
                _ => vals.push(None),
            }
        }
        // And a shuffle of them, for the codes running into each other.
        for i in (1..vals.len()).rev() {
            vals.swap(i, rng.next() as usize % (i + 1));
        }
        let mut w = BitW::default();
        for &v in &vals {
            enc.put(&mut w, v);
        }
        let bytes = w.finish();
        let mut r = Bits::new(&bytes);
        for &v in &vals {
            assert_eq!(dec.oob(&mut r), Some(v));
        }
    }
}

/// A table segment that isn't one is refused, one cut short too, and none
/// takes unbounded lines.
#[test]
fn damaged_table_segments_are_refused() {
    let (good, _) = custom_table(-5, &[2, 4, 1], true, 1, 3, 4).build();
    assert!(Table::parse(&good).is_some());
    for n in 0..good.len() {
        // Cut short: at worst fewer lines than the range needs.
        assert!(Table::parse(&good[..n]).is_none(), "{n} bytes");
    }
    // HTLOW above HTHIGH.
    let mut bad = good.clone();
    bad[1..5].copy_from_slice(&10i32.to_be_bytes());
    bad[5..9].copy_from_slice(&5i32.to_be_bytes());
    assert!(Table::parse(&bad).is_none());
    // A range length above 32: four bits of RANGELEN, all set (15).
    let mut bad = vec![0b0111_0000 | 0b0100];
    bad.extend(0i32.to_be_bytes());
    bad.extend(1000i32.to_be_bytes());
    bad.extend([0xFF; 8]);
    assert!(Table::parse(&bad).is_none());
    // More prefix codes than there is room for: three lines of length 1.
    let mut over = vec![1u8 << 1];
    over.extend(0i32.to_be_bytes());
    over.extend(2i32.to_be_bytes());
    // Two value lines (length 1, range 0 each), lower and upper of length 1.
    over.extend([0b1010_1010]);
    assert!(Table::parse(&over).is_none());
    // Lines forever: a range of 2³¹ − 1 in one-value lines, as far as the
    // data goes (two bits a line, so 2²⁰ lines in 256 KB): refused, not
    // slow or large.
    let mut many = vec![0u8];
    many.extend(0i32.to_be_bytes());
    many.extend(i32::MAX.to_be_bytes());
    many.extend(vec![0b1010_1010; 1 << 18]);
    let t = std::time::Instant::now();
    assert!(Table::parse(&many).is_none());
    assert!(t.elapsed().as_secs() < 2);
    // A random table never panics.
    let mut rng = Rng(77);
    for _ in 0..2000 {
        let n = rng.next() as usize % 40;
        let d: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
        let _ = Table::parse(&d);
    }
}

/// Counts and sizes that are large, in streams whose data are not: refused
/// quickly, nothing allocated for them.
#[test]
fn huge_huffman_sizes_are_refused() {
    let want = super::vectors();
    let find = |n: &str| want.iter().find(|v| v.name == n).unwrap();
    let patch = |name: &str, kind: u8, at: usize, with: &[u8]| {
        let mut data = Vec::new();
        for (_, k, mut seg) in split(&find(name).data) {
            if k == kind {
                let header = 11 + usize::from(seg[5] >> 5);
                seg[header + at..header + at + with.len()].copy_from_slice(with);
            }
            data.extend(seg);
        }
        data
    };
    let globals = |n: &str| find(n).globals.clone();
    let quick = |data: Vec<u8>, g: Option<Vec<u8>>, what: &str| {
        let t = std::time::Instant::now();
        let _ = decode(&data, g.as_deref());
        assert!(t.elapsed().as_secs() < 5, "{what}");
    };
    // A dictionary of 2³² − 1 new symbols (SDNUMNEWSYMS, at 6): no image,
    // and the count is no allocation. (The exported count, at 2, is only a
    // hint, as for arithmetic dictionaries.)
    let d = patch("huff-dict-raw", 0, 6, &[0xFF; 4]);
    assert!(decode(&d, globals("huff-dict-raw").as_deref()).is_none());
    quick(d, None, "new");
    quick(patch("huff-dict-raw", 0, 2, &[0xFF; 4]), None, "exported");
    // The same with a dictionary that is not the last: a text region over
    // 2³² − 1 instances (SBNUMINSTANCES after the region information, the
    // flags and the Huffman flags).
    let d = patch("huff-text-b6b8b11b14-s1-o0", 6, 17 + 2 + 2, &[0xFF; 4]);
    quick(d, None, "instances");
    // A collective bitmap of 2³² − 1 bytes (BMSIZE in B.1's upper line is
    // in the data; patch the first byte of a class's size field instead by
    // damaging the data wholesale).
    let mut rng = Rng(5);
    for name in [
        "huff-dict-mmr",
        "huff-dict-raw",
        "huff-dict-bmsize-big",
        "huff-dict-lines-b4b2",
    ] {
        let v = find(name);
        for _ in 0..60 {
            let mut d = v.data.clone();
            let at = (rng.next() as usize % 60) + 40;
            d[at] = rng.next() as u8;
            quick(d, None, name);
        }
    }
}

/// A stream that selects a custom table needs the table segment it refers
/// to (type 53), and a Huffman dictionary has no contexts to keep or use.
#[test]
fn custom_tables_and_context_flags_are_checked() {
    let want = super::vectors();
    // (`split` reads short-form headers, up to four referred-to segments.)
    for name in ["huff-dict-custom", "huff-text-custom-mix"] {
        let v = want.iter().find(|v| v.name == name).unwrap();
        assert!(decode(&v.data, v.globals.as_deref()).is_some(), "{name}");
        let kept: Vec<u8> = split(&v.data)
            .into_iter()
            .filter(|(_, k, _)| *k != 53)
            .flat_map(|(_, _, s)| s)
            .collect();
        assert!(
            decode(&kept, v.globals.as_deref()).is_none(),
            "{name} without its tables"
        );
    }
    // "Bitmap coding context used" (bit 8) and "retained" (bit 9) with
    // Huffman coding are refused.
    let v = want.iter().find(|v| v.name == "huff-dict-raw").unwrap();
    for bit in [0x01u8, 0x02] {
        let mut d = Vec::new();
        for (_, k, mut seg) in split(&v.data) {
            if k == 0 {
                let header = 11 + usize::from(seg[5] >> 5);
                seg[header] |= bit;
            }
            d.extend(seg);
        }
        assert!(decode(&d, None).is_none(), "flag {bit:#x}");
    }
}
