//! Test-only encoders for the parts of JBIG2 that the main tests don't
//! cover (generic refinement regions, intermediate regions, pattern
//! dictionaries and halftone regions, symbol dictionaries that keep their
//! contexts, text regions), written from T.88 §6 and Annex A and C, and
//! the streams built with them. Each stream comes with the picture it was
//! made from, so the decoder is checked against that picture, and
//! `$QUIRE_JBIG2_OUT` writes them out for other decoders to read (see
//! `write_vectors`).
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used,
    clippy::panic
)]

use super::tests::{Enc, Rng, context, image, page_info, region_info, samples, segment};
use super::*;

mod hufftest;

/// An encoder's context: state index, MPS.
type Ec = (usize, u32);

fn int_ctx() -> Vec<Ec> {
    vec![(0, 0); 512]
}

/// The integer encoding procedure (A.2); `None` is OOB.
fn enc_int(e: &mut Enc, cx: &mut [Ec], v: Option<i64>) {
    let mut prev = 1usize;
    let mut put = |e: &mut Enc, bit: u64| {
        e.code(&mut cx[prev], bit as u32);
        let next = (prev << 1) | bit as usize;
        prev = if prev < 256 { next } else { (next & 511) | 256 };
    };
    let (sign, mag) = match v {
        None => (1, 0),
        Some(v) => (u64::from(v < 0), v.unsigned_abs()),
    };
    put(e, sign);
    // Prefix bits, the size of the number after them, and what it adds to.
    let (prefix, bits, base): (&[u64], u32, u64) = match mag {
        0..=3 => (&[0], 2, 0),
        4..=19 => (&[1, 0], 4, 4),
        20..=83 => (&[1, 1, 0], 6, 20),
        84..=339 => (&[1, 1, 1, 0], 8, 84),
        340..=4435 => (&[1, 1, 1, 1, 0], 12, 340),
        _ => (&[1, 1, 1, 1, 1], 32, 4436),
    };
    for &b in prefix {
        put(e, b);
    }
    for i in (0..bits).rev() {
        put(e, ((mag - base) >> i) & 1);
    }
}

/// The IAID procedure's encoder (A.3).
fn enc_id(e: &mut Enc, cx: &mut [Ec], len: u32, id: usize) {
    let mut prev = 1usize;
    for i in (0..len).rev() {
        let b = (id >> i) & 1;
        e.code(&mut cx[prev], b as u32);
        prev = (prev << 1) | b;
    }
}

fn gb_ctx() -> Vec<Ec> {
    vec![(0, 0); 1 << 16]
}

fn gr_ctx() -> Vec<Ec> {
    vec![(0, 0); 1 << 13]
}

/// Code a generic region's bitmap with an encoder and contexts that go on
/// after it. Pixels of `skip` aren't coded (and are 0 in `bm`).
fn gen_into(
    e: &mut Enc,
    cx: &mut [Ec],
    bm: &Bitmap,
    template: u8,
    tpgdon: bool,
    at: &At,
    skip: Option<&Bitmap>,
) {
    let sltp = [0x9B25, 0x0795, 0x00E5, 0x0195][usize::from(template)];
    let mut ltp = 0;
    for y in 0..bm.h {
        if tpgdon {
            let same = u32::from(
                y > 0 && bm.row(y) == bm.row(y - 1) || y == 0 && bm.row(0).iter().all(|b| *b == 0),
            );
            e.code(&mut cx[sltp], same ^ ltp);
            ltp = same;
            if same == 1 {
                continue;
            }
        }
        for x in 0..bm.w {
            if skip.is_some_and(|s| s.get(x as i64, y as i64) != 0) {
                continue;
            }
            let c = context(bm, x as i64, y as i64, template, at);
            e.code(&mut cx[c], bm.get(x as i64, y as i64));
        }
    }
}

/// The pixels a refinement context is made of, in the order this encoder
/// numbers them (T.88 Figures 12 and 13): `Cur` from the bitmap being
/// coded, `Refp` from the reference, as offsets from the pixel. The
/// adaptive ones are `Cur` A1 and `Refp` A2.
#[derive(Clone, Copy)]
enum Px {
    Cur(i64, i64),
    Refp(i64, i64),
}

fn refine_pixels(template: u8, at: [(i8, i8); 2]) -> Vec<Px> {
    let a1 = Px::Cur(i64::from(at[0].0), i64::from(at[0].1));
    let a2 = Px::Refp(i64::from(at[1].0), i64::from(at[1].1));
    if template == 0 {
        vec![
            Px::Refp(0, 0),
            Px::Refp(-1, 0),
            Px::Refp(1, 0),
            Px::Refp(0, -1),
            Px::Refp(1, -1),
            Px::Refp(0, 1),
            Px::Refp(-1, 1),
            Px::Refp(1, 1),
            a2,
            Px::Cur(-1, 0),
            Px::Cur(0, -1),
            Px::Cur(1, -1),
            a1,
        ]
    } else {
        vec![
            Px::Refp(0, 0),
            Px::Refp(-1, 0),
            Px::Refp(1, 0),
            Px::Refp(0, -1),
            Px::Refp(0, 1),
            Px::Refp(1, 1),
            Px::Cur(-1, 0),
            Px::Cur(0, -1),
            Px::Cur(1, -1),
            Px::Cur(-1, -1),
        ]
    }
}

/// Whether the 3 × 3 reference pixels around (rx, ry) are all alike, and
/// their value then.
fn uniform(r: &Bitmap, rx: i64, ry: i64) -> Option<u32> {
    let v = r.get(rx, ry);
    (-1..=1)
        .all(|j| (-1..=1).all(|i| r.get(rx + i, ry + j) == v))
        .then_some(v)
}

/// Code `bm` as a refinement of `reference` (§6.3), the reference pixel of
/// (x, y) being (x − dx, y − dy).
#[allow(clippy::too_many_arguments)]
fn refine_into(
    e: &mut Enc,
    cx: &mut [Ec],
    bm: &Bitmap,
    reference: &Bitmap,
    (dx, dy): (i64, i64),
    template: u8,
    tpgron: bool,
    at: [(i8, i8); 2],
) {
    let pixels = refine_pixels(template, at);
    // The SLTP context: only the reference's centre pixel set.
    let sltp = 1usize;
    assert!(matches!(pixels[0], Px::Refp(0, 0)));
    let mut ltp = 0u32;
    for y in 0..bm.h as i64 {
        let typical = (0..bm.w as i64)
            .all(|x| uniform(reference, x - dx, y - dy).is_none_or(|v| bm.get(x, y) == v));
        if tpgron {
            let now = u32::from(typical);
            e.code(&mut cx[sltp], now ^ ltp);
            ltp = now;
        }
        for x in 0..bm.w as i64 {
            if ltp == 1 && uniform(reference, x - dx, y - dy).is_some() {
                continue;
            }
            let c: usize = pixels
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let bit = match *p {
                        Px::Cur(ox, oy) => bm.get(x + ox, y + oy),
                        Px::Refp(ox, oy) => reference.get(x - dx + ox, y - dy + oy),
                    };
                    (bit as usize) << i
                })
                .sum();
            e.code(&mut cx[c], bm.get(x, y));
        }
    }
}

/// `src` combined into `dst` at (x, y) with `op`, pixel by pixel.
fn paste(dst: &mut Bitmap, src: &Bitmap, x: i64, y: i64, op: u8) {
    for sy in 0..src.h as i64 {
        for sx in 0..src.w as i64 {
            let (dx, dy) = (x + sx, y + sy);
            if dx < 0 || dy < 0 || dx >= dst.w as i64 || dy >= dst.h as i64 {
                continue;
            }
            let (s, d) = (src.get(sx, sy), dst.get(dx, dy));
            let v = match op {
                0 => s | d,
                1 => s & d,
                2 => s ^ d,
                3 => 1 ^ s ^ d,
                _ => s,
            };
            dst.set(dx as usize, dy as usize, v);
        }
    }
}

/// `bm` with a band of rows changed, so that the rows outside it are the
/// same and typical prediction has rows to predict.
fn touch_up(rng: &mut Rng, bm: &Bitmap, rows: std::ops::Range<usize>) -> Bitmap {
    let mut out = bm.clone();
    for y in rows {
        for x in 0..bm.w {
            if rng.next().is_multiple_of(11) {
                out.set(x, y, 1 - bm.get(x as i64, y as i64));
            }
        }
    }
    out
}

/// A generic region segment (type `kind`) for `bm` at (x, y).
fn generic_segment(number: u32, kind: u8, bm: &Bitmap, x: u32, y: u32, op: u8) -> Vec<u8> {
    let mut d = region_info(bm.w as u32, bm.h as u32, x, y, op);
    d.push(0);
    for (ax, ay) in NOMINAL_AT {
        d.extend([ax as u8, ay as u8]);
    }
    let mut e = Enc::new();
    gen_into(&mut e, &mut gb_ctx(), bm, 0, false, &NOMINAL_AT, None);
    d.extend(e.finish());
    segment(number, kind, &[], &d)
}

/// A generic refinement region segment: `bm` coded against `reference`.
#[allow(clippy::too_many_arguments)]
fn refinement_segment(
    number: u32,
    kind: u8,
    refs: &[u8],
    bm: &Bitmap,
    reference: &Bitmap,
    (x, y, op): (u32, u32, u8),
    template: u8,
    tpgron: bool,
    at: [(i8, i8); 2],
) -> Vec<u8> {
    let mut d = region_info(bm.w as u32, bm.h as u32, x, y, op);
    d.push(template | if tpgron { 2 } else { 0 });
    if template == 0 {
        for (ax, ay) in at {
            d.extend([ax as u8, ay as u8]);
        }
    }
    let mut e = Enc::new();
    refine_into(
        &mut e,
        &mut gr_ctx(),
        bm,
        reference,
        (0, 0),
        template,
        tpgron,
        at,
    );
    d.extend(e.finish());
    segment(number, kind, refs, &d)
}

/// A stream and the page it should decode to.
pub(super) struct Vector {
    pub name: String,
    pub data: Vec<u8>,
    pub globals: Option<Vec<u8>>,
    pub want: Bitmap,
}

fn end_of_page(number: u32) -> Vec<u8> {
    segment(number, 49, &[], &[])
}

const MOVED_REFINE_AT: [(i8, i8); 2] = [(-2, -1), (1, 2)];
const NOMINAL_REFINE_AT: [(i8, i8); 2] = [(-1, -1), (-1, -1)];

/// The extended template's adaptive pixels at their nominal places: the
/// sixteen pixels of template 0 less the four next to the pixel.
const EXT_NOMINAL: [(i8, i8); 12] = [
    (-2, 0),
    (0, -2),
    (-2, -1),
    (-1, -2),
    (1, -2),
    (2, -1),
    (-3, 0),
    (-4, 0),
    (2, -2),
    (3, -1),
    (-2, -2),
    (-3, -1),
];

/// Code a generic region with the extended template: the four fixed pixels
/// and the twelve adaptive ones (in whatever order: a context is a number).
fn gen_ext_into(e: &mut Enc, cx: &mut [Ec], bm: &Bitmap, ext: &[(i8, i8); 12]) {
    let pixels: Vec<(i64, i64)> = [(-1, 0), (-1, -1), (0, -1), (1, -1)]
        .into_iter()
        .chain(ext.iter().map(|&(x, y)| (i64::from(x), i64::from(y))))
        .collect();
    for y in 0..bm.h as i64 {
        for x in 0..bm.w as i64 {
            let c: usize = pixels
                .iter()
                .enumerate()
                .map(|(i, (ox, oy))| (bm.get(x + ox, y + oy) as usize) << i)
                .sum();
            e.code(&mut cx[c], bm.get(x, y));
        }
    }
}

/// Generic regions with the extended template.
fn ext_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0x0E87_7E3B_1A00);
    let mut moved = EXT_NOMINAL;
    moved[0] = (-5, 0);
    moved[2] = (-1, -3);
    moved[6] = (4, -1);
    moved[11] = (-9, -1);
    moved[4] = (0, -4);
    for (name, ext) in [("nominal", EXT_NOMINAL), ("moved", moved)] {
        let bm = image(&mut rng, 57, 33);
        let mut d = region_info(57, 33, 0, 0, 0);
        d.push(0x10);
        for (x, y) in ext {
            d.extend([x as u8, y as u8]);
        }
        let mut e = Enc::new();
        gen_ext_into(&mut e, &mut gb_ctx(), &bm, &ext);
        d.extend(e.finish());
        let mut data = page_info(57, 33, 0);
        data.extend(segment(1, 38, &[], &d));
        data.extend(end_of_page(2));
        out.push(Vector {
            name: format!("generic-ext-{name}"),
            data,
            globals: None,
            want: bm,
        });
    }
}

/// A plain generic region: what the other streams are read against, to
/// know that a reader is working at all.
fn plain_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0x0DDB_1A5E_5BAD_5EED);
    let bm = image(&mut rng, 57, 33);
    let mut data = page_info(57, 33, 0);
    data.extend(generic_segment(1, 38, &bm, 0, 0, 0));
    data.extend(end_of_page(2));
    out.push(Vector {
        name: "generic-plain".into(),
        data,
        globals: None,
        want: bm,
    });
}

/// Refinement regions over the page, and over intermediate regions.
fn refinement_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0x0051_7CC1_B727_220A);
    let (pw, ph) = (57usize, 33usize);
    for picture in 0..2 {
        let base = image(&mut rng, pw, ph);
        // The region: 41 × 25 at (5, 3), replacing the page's pixels.
        let (rw, rh, rx, ry) = (41usize, 25usize, 5u32, 3u32);
        let mut crop = Bitmap::new(rw, rh, 0).unwrap();
        paste(&mut crop, &base, -i64::from(rx), -i64::from(ry), 4);
        let target = touch_up(&mut rng, &crop, 4..15);
        let mut want = base.clone();
        paste(&mut want, &target, rx.into(), ry.into(), 4);
        for template in 0..2u8 {
            for tpgron in [false, true] {
                for (moved, at) in [NOMINAL_REFINE_AT, MOVED_REFINE_AT].into_iter().enumerate() {
                    if template == 1 && moved == 1 {
                        continue;
                    }
                    let mut data = page_info(pw as u32, ph as u32, 0);
                    data.extend(generic_segment(1, 38, &base, 0, 0, 0));
                    data.extend(refinement_segment(
                        2,
                        42,
                        &[],
                        &target,
                        &crop,
                        (rx, ry, 4),
                        template,
                        tpgron,
                        at,
                    ));
                    data.extend(end_of_page(3));
                    out.push(Vector {
                        name: format!(
                            "refine-page-{picture}-t{template}-tp{}-at{moved}",
                            u8::from(tpgron)
                        ),
                        data,
                        globals: None,
                        want: want.clone(),
                    });
                }
            }
        }
    }
    // Intermediate regions: a generic region (36) is not drawn, a refinement
    // region refers to it; a lossless one (43) refers to an intermediate
    // refinement (40) of it.
    for (template, tpgron, chain) in [(0u8, false, false), (1, true, false), (0, true, true)] {
        let (w, h) = (41usize, 25usize);
        let first = image(&mut rng, w, h);
        let second = touch_up(&mut rng, &first, 3..12);
        let last = touch_up(&mut rng, &second, 8..20);
        let mut data = page_info(pw as u32, ph as u32, 0);
        // Its own position means nothing: it isn't on the page.
        let mut seg = generic_segment(1, 36, &first, 20, 11, 0);
        data.append(&mut seg);
        let mut want = Bitmap::new(pw, ph, 0).unwrap();
        if chain {
            data.extend(refinement_segment(
                2,
                40,
                &[1],
                &second,
                &first,
                (0, 0, 0),
                template,
                tpgron,
                NOMINAL_REFINE_AT,
            ));
            data.extend(refinement_segment(
                3,
                43,
                &[2],
                &last,
                &second,
                (6, 4, 0),
                template,
                tpgron,
                NOMINAL_REFINE_AT,
            ));
            paste(&mut want, &last, 6, 4, 0);
        } else {
            data.extend(refinement_segment(
                2,
                42,
                &[1],
                &second,
                &first,
                (6, 4, 0),
                template,
                tpgron,
                NOMINAL_REFINE_AT,
            ));
            paste(&mut want, &second, 6, 4, 0);
        }
        data.extend(end_of_page(9));
        out.push(Vector {
            name: format!("refine-intermediate-t{template}-chain{}", u8::from(chain)),
            data,
            globals: None,
            want,
        });
    }
}

// ---------------------------------------------------------------------------
// Symbol dictionaries and text regions

/// A symbol to put in a dictionary: its bitmap, and, in a dictionary with
/// aggregate coding, the symbol it refines and the offset.
#[derive(Clone)]
struct NewSym {
    bm: Bitmap,
    of: Option<(usize, i64, i64)>,
}

struct DictSpec {
    /// How many symbols come from earlier dictionaries.
    inputs: usize,
    /// Sorted by height.
    new: Vec<NewSym>,
    template: u8,
    at: At,
    rtemplate: u8,
    rat: [(i8, i8); 2],
    refagg: bool,
    /// Exported flags over inputs then new symbols.
    export: Vec<bool>,
    start: Option<(Vec<Ec>, Vec<Ec>)>,
    used: bool,
    retain: bool,
}

/// The segment data of a symbol dictionary (§7.4.2), and the generic and
/// refinement contexts it ends with. `known` are the symbols before it.
fn dict_data(spec: &DictSpec, known: &[Bitmap]) -> (Vec<u8>, (Vec<Ec>, Vec<Ec>)) {
    let total = spec.inputs + spec.new.len();
    assert_eq!(spec.export.len(), total);
    let codelen = code_len(total);
    let mut e = Enc::new();
    let (mut gb, mut gr) = spec.start.clone().unwrap_or_else(|| (gb_ctx(), gr_ctx()));
    let (mut dh, mut dw, mut ex, mut ai, mut rdx, mut rdy) = (
        int_ctx(),
        int_ctx(),
        int_ctx(),
        int_ctx(),
        int_ctx(),
        int_ctx(),
    );
    let mut id = vec![(0, 0); 1 << (codelen + 1)];
    let mut all: Vec<Bitmap> = known.to_vec();
    let (mut height, mut i) = (0i64, 0usize);
    while i < spec.new.len() {
        let h = spec.new[i].bm.h as i64;
        enc_int(&mut e, &mut dh, Some(h - height));
        height = h;
        let mut width = 0i64;
        while i < spec.new.len() && spec.new[i].bm.h as i64 == h {
            let s = &spec.new[i];
            enc_int(&mut e, &mut dw, Some(s.bm.w as i64 - width));
            width = s.bm.w as i64;
            match (&s.of, spec.refagg) {
                (_, false) => {
                    gen_into(&mut e, &mut gb, &s.bm, spec.template, false, &spec.at, None)
                }
                (&Some((of, dx, dy)), true) => {
                    // One instance: refined from an earlier symbol.
                    enc_int(&mut e, &mut ai, Some(1));
                    enc_id(&mut e, &mut id, codelen, of);
                    enc_int(&mut e, &mut rdx, Some(dx));
                    enc_int(&mut e, &mut rdy, Some(dy));
                    refine_into(
                        &mut e,
                        &mut gr,
                        &s.bm,
                        &all[of],
                        (dx, dy),
                        spec.rtemplate,
                        false,
                        spec.rat,
                    );
                }
                (&None, true) => panic!("aggregate coding needs a reference"),
            }
            all.push(s.bm.clone());
            i += 1;
        }
        enc_int(&mut e, &mut dw, None);
    }
    // Export runs: not exported first.
    let mut runs = Vec::new();
    let (mut cur, mut run) = (false, 0i64);
    for &f in &spec.export {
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
        enc_int(&mut e, &mut ex, Some(r));
    }
    (e.finish(), (gb, gr))
}

/// A symbol dictionary segment.
fn dict_segment(
    number: u32,
    refs: &[u8],
    spec: &DictSpec,
    known: &[Bitmap],
) -> (Vec<u8>, (Vec<Ec>, Vec<Ec>)) {
    let (coded, cx) = dict_data(spec, known);
    let mut flags = u16::from(spec.refagg) << 1;
    flags |= u16::from(spec.used) << 8;
    flags |= u16::from(spec.retain) << 9;
    flags |= u16::from(spec.template) << 10;
    flags |= u16::from(spec.rtemplate) << 12;
    let mut d = flags.to_be_bytes().to_vec();
    for (x, y) in spec.at.iter().take(if spec.template == 0 { 4 } else { 1 }) {
        d.extend([*x as u8, *y as u8]);
    }
    if spec.refagg && spec.rtemplate == 0 {
        for (x, y) in spec.rat {
            d.extend([x as u8, y as u8]);
        }
    }
    d.extend((spec.export.iter().filter(|f| **f).count() as u32).to_be_bytes());
    d.extend((spec.new.len() as u32).to_be_bytes());
    d.extend(coded);
    (segment(number, 0, refs, &d), cx)
}

/// One symbol placed by a text region: its number, its top left corner and,
/// refined, the bitmap and offset.
#[derive(Clone)]
struct Inst {
    id: usize,
    x: i64,
    y: i64,
    refined: Option<(Bitmap, i64, i64)>,
}

/// A text region (§6.4) with one-line strips, the top left corner as the
/// reference and OR as the operator; `syms` are the symbols it can use.
fn text_segment(
    number: u32,
    kind: u8,
    refs: &[u8],
    (w, h): (usize, usize),
    syms: &[Bitmap],
    insts: &[Inst],
    refine: Option<(u8, [(i8, i8); 2])>,
) -> (Vec<u8>, Bitmap) {
    let codelen = code_len(syms.len());
    let mut e = Enc::new();
    let (mut dt, mut fs, mut ds, mut ri) = (int_ctx(), int_ctx(), int_ctx(), int_ctx());
    let (mut rdw, mut rdh, mut rdx, mut rdy) = (int_ctx(), int_ctx(), int_ctx(), int_ctx());
    let mut id = vec![(0, 0); 1 << (codelen + 1)];
    let mut gr = gr_ctx();
    let mut page = Bitmap::new(w, h, 0).unwrap();
    let mut sorted: Vec<&Inst> = insts.iter().collect();
    sorted.sort_by_key(|i| (i.y, i.x));
    enc_int(&mut e, &mut dt, Some(0));
    let (mut stript, mut firsts) = (0i64, 0i64);
    let mut k = 0;
    while k < sorted.len() {
        let t = sorted[k].y;
        enc_int(&mut e, &mut dt, Some(t - stript));
        stript = t;
        let mut curs = 0i64;
        let mut first = true;
        while k < sorted.len() && sorted[k].y == t {
            let i = sorted[k];
            if first {
                enc_int(&mut e, &mut fs, Some(i.x - firsts));
                firsts = i.x;
                first = false;
            } else {
                enc_int(&mut e, &mut ds, Some(i.x - curs));
            }
            enc_id(&mut e, &mut id, codelen, i.id);
            let sym = &syms[i.id];
            let shown = match (&i.refined, refine) {
                (Some((bm, dx, dy)), Some((rtemplate, rat))) => {
                    enc_int(&mut e, &mut ri, Some(1));
                    let (dw, dh) = (bm.w as i64 - sym.w as i64, bm.h as i64 - sym.h as i64);
                    enc_int(&mut e, &mut rdw, Some(dw));
                    enc_int(&mut e, &mut rdh, Some(dh));
                    enc_int(&mut e, &mut rdx, Some(*dx));
                    enc_int(&mut e, &mut rdy, Some(*dy));
                    refine_into(
                        &mut e,
                        &mut gr,
                        bm,
                        sym,
                        ((dw >> 1) + dx, (dh >> 1) + dy),
                        rtemplate,
                        false,
                        rat,
                    );
                    bm
                }
                (None, Some(_)) => {
                    enc_int(&mut e, &mut ri, Some(0));
                    sym
                }
                (None, None) => sym,
                (Some(_), None) => panic!("refinement not enabled"),
            };
            paste(&mut page, shown, i.x, i.y, 0);
            curs = i.x + shown.w as i64 - 1;
            k += 1;
        }
        enc_int(&mut e, &mut ds, None);
    }
    let mut d = region_info(w as u32, h as u32, 0, 0, 0);
    let (rtemplate, rat) = refine.unwrap_or((0, [(0, 0); 2]));
    // Top left corner (1), no transposition, OR, default pixel 0.
    let flags = (u16::from(refine.is_some()) << 1) | (1 << 4) | (u16::from(rtemplate) << 15);
    d.extend(flags.to_be_bytes());
    if refine.is_some() && rtemplate == 0 {
        for (x, y) in rat {
            d.extend([x as u8, y as u8]);
        }
    }
    d.extend((insts.len() as u32).to_be_bytes());
    d.extend(e.finish());
    (segment(number, kind, refs, &d), page)
}

/// Small symbols, sorted by height.
fn symbols_for_test(rng: &mut Rng, n: usize) -> Vec<Bitmap> {
    let mut v: Vec<Bitmap> = (0..n)
        .map(|_| {
            let w = 3 + rng.next() as usize % 6;
            let h = 4 + rng.next() as usize % 5;
            image(rng, w, h)
        })
        .collect();
    v.sort_by_key(|b| b.h);
    v
}

/// Instances laid out in lines, none overlapping its neighbour on the line.
fn layout(rng: &mut Rng, syms: &[Bitmap], width: usize, lines: usize) -> Vec<Inst> {
    let mut v = Vec::new();
    for line in 0..lines {
        let y = 2 + line as i64 * 14;
        let mut x = 1i64;
        while x + 9 < width as i64 {
            let id = rng.next() as usize % syms.len();
            v.push(Inst {
                id,
                x,
                y,
                refined: None,
            });
            x += syms[id].w as i64 + 1 + (rng.next() % 3) as i64;
        }
    }
    v
}

fn symbol_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0x2F1D_7A33_90C5_0E41);
    let (w, h) = (60usize, 30usize);
    let syms = symbols_for_test(&mut rng, 6);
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
    let (dict, _) = dict_segment(1, &[], &spec, &[]);
    // Plain: a dictionary and a text region, both coding paths the main
    // tests don't reach with an encoder.
    let insts = layout(&mut rng, &syms, w, 2);
    let (text, want) = text_segment(2, 6, &[1], (w, h), &syms, &insts, None);
    let mut data = page_info(w as u32, h as u32, 0);
    data.extend(&dict);
    data.extend(text);
    data.extend(end_of_page(9));
    out.push(Vector {
        name: "text-plain".into(),
        data,
        globals: None,
        want,
    });
    // The dictionary in the globals, the text region refining some of its
    // symbols, and an intermediate text region refined as a whole.
    for rtemplate in 0..2u8 {
        let mut insts = layout(&mut rng, &syms, w, 2);
        for (n, i) in insts.iter_mut().enumerate() {
            if n % 3 == 0 {
                let s = &syms[i.id];
                let (rw, rh) = (s.w + n % 2, s.h + 1 - n % 2);
                let mut bm = Bitmap::new(rw, rh, 0).unwrap();
                paste(&mut bm, s, 0, 0, 0);
                bm.set(rw - 1, rh - 1, 1);
                bm.set(0, 0, 1 - bm.get(0, 0));
                // Instances are 1 pixel apart: keep the width for them.
                i.refined = Some((bm, 0, 0));
            }
        }
        // Refined symbols may be wider than the gap left: spread them.
        let mut x = 0;
        let mut y = -1;
        for i in insts.iter_mut() {
            if i.y != y {
                y = i.y;
                x = 1;
            }
            i.x = x;
            x += i.refined.as_ref().map_or(syms[i.id].w, |r| r.0.w) as i64 + 1;
        }
        let rat = if rtemplate == 0 {
            MOVED_REFINE_AT
        } else {
            NOMINAL_REFINE_AT
        };
        let (text, shown) = text_segment(2, 4, &[1], (w, h), &syms, &insts, Some((rtemplate, rat)));
        let target = touch_up(&mut rng, &shown, 5..20);
        let mut data = page_info(w as u32, h as u32, 0);
        data.extend(text);
        data.extend(refinement_segment(
            3,
            42,
            &[2],
            &target,
            &shown,
            (0, 0, 4),
            1,
            false,
            NOMINAL_REFINE_AT,
        ));
        data.extend(end_of_page(9));
        // The globals hold the dictionary, so the page stream has none.
        out.push(Vector {
            name: format!("text-refined-intermediate-rt{rtemplate}"),
            data,
            globals: Some(dict.clone()),
            want: target,
        });
    }
    // Dictionaries that keep their contexts: the last starts from the one
    // before it, with generic coding in each template and, with aggregate
    // coding, a chain of three (the second refines the first's symbols and
    // keeps its refinement contexts for the third).
    for template in 0..4u8 {
        for refagg in [false, true] {
            let at: At = if template == 0 {
                [(2, -1), (-3, -1), (2, -2), (-2, -2)]
            } else {
                [(3, -1), (0, 0), (0, 0), (0, 0)]
            };
            let rtemplate = template % 2;
            let spec = |inputs: usize, syms: &[Bitmap], refagg: bool| DictSpec {
                inputs,
                new: syms
                    .iter()
                    .enumerate()
                    .map(|(i, b)| NewSym {
                        bm: b.clone(),
                        // Refined from an input, with a shift.
                        of: refagg.then_some((i % inputs.max(1), (i % 3) as i64 - 1, 0)),
                    })
                    .collect(),
                template,
                at,
                rtemplate,
                rat: MOVED_REFINE_AT,
                refagg,
                export: Vec::new(),
                start: None,
                used: false,
                retain: false,
            };
            let all = symbols_for_test(&mut rng, 14);
            let (base, rest) = all.split_at(4);
            let (mid, last) = rest.split_at(5);
            let mut data = page_info(60, 30, 0);
            // The earlier dictionary (generic-coded, nothing kept) in the
            // aggregate case, or the first of two.
            let (first, first_syms, number) = if refagg {
                let mut s0 = spec(0, base, false);
                s0.export = vec![true; base.len()];
                data.extend(dict_segment(1, &[], &s0, &[]).0);
                let mut s1 = spec(base.len(), mid, true);
                s1.export = [vec![false; base.len()], vec![true; mid.len()]].concat();
                s1.retain = true;
                let (seg, cx) = dict_segment(2, &[1], &s1, base);
                data.extend(seg);
                (cx, mid.to_vec(), 2)
            } else {
                let mut s1 = spec(0, mid, false);
                s1.export = vec![true; mid.len()];
                s1.retain = true;
                let (seg, cx) = dict_segment(1, &[], &s1, &[]);
                data.extend(seg);
                (cx, mid.to_vec(), 1)
            };
            let mut s2 = spec(first_syms.len(), last, refagg);
            s2.export = [vec![false; first_syms.len()], vec![true; last.len()]].concat();
            s2.start = Some(first);
            s2.used = true;
            let (seg, _) = dict_segment(10, &[number], &s2, &first_syms);
            data.extend(seg);
            let insts = layout(&mut rng, last, 60, 2);
            let (text, want) = text_segment(11, 6, &[10], (60, 30), last, &insts, None);
            data.extend(text);
            data.extend(end_of_page(12));
            out.push(Vector {
                name: format!("dict-retained-t{template}-agg{}", u8::from(refagg)),
                data,
                globals: None,
                want,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Pattern dictionaries and halftone regions

/// `n` patterns of `w` × `h`, the k-th with k pixels set in a fixed
/// scattered order, so that the dictionary is a dither ramp.
fn patterns(rng: &mut Rng, w: usize, h: usize, n: usize) -> Vec<Bitmap> {
    let mut order: Vec<usize> = (0..w * h).collect();
    for i in (1..order.len()).rev() {
        order.swap(i, rng.next() as usize % (i + 1));
    }
    (0..n)
        .map(|k| {
            let mut bm = Bitmap::new(w, h, 0).unwrap();
            for &p in order.iter().take(k * w * h / (n - 1).max(1)) {
                bm.set(p % w, p / w, 1);
            }
            bm
        })
        .collect()
}

/// A bitmap of the patterns side by side.
fn collective(pats: &[Bitmap]) -> Bitmap {
    let (pw, ph) = (pats[0].w, pats[0].h);
    let mut bm = Bitmap::new(pw * pats.len(), ph, 0).unwrap();
    for (i, p) in pats.iter().enumerate() {
        paste(&mut bm, p, (i * pw) as i64, 0, 4);
    }
    bm
}

/// MMR data (T.6, 1 black) for a bitmap: with its EOFB.
fn mmr_data(bm: &Bitmap) -> Vec<u8> {
    let inverted: Vec<u8> = bm.data.iter().map(|b| !b).collect();
    crate::ccitt::encode_g4(&inverted, bm.w, bm.h).unwrap()
}

fn pattern_segment(number: u32, pats: &[Bitmap], template: u8, mmr: bool) -> Vec<u8> {
    let (pw, ph) = (pats[0].w, pats[0].h);
    let coll = collective(pats);
    let mut d = vec![u8::from(mmr) | (template << 1), pw as u8, ph as u8];
    d.extend(((pats.len() - 1) as u32).to_be_bytes());
    if mmr {
        d.extend(mmr_data(&coll));
    } else {
        let at: At = [(-(pw as i16), 0), (-3, -1), (2, -2), (-2, -2)];
        let mut e = Enc::new();
        gen_into(&mut e, &mut gb_ctx(), &coll, template, false, &at, None);
        d.extend(e.finish());
    }
    segment(number, 16, &[], &d)
}

/// The grid of a halftone region.
struct Grid {
    gw: usize,
    gh: usize,
    gx: i32,
    gy: i32,
    rx: u16,
    ry: u16,
}

impl Grid {
    /// Where cell (m, n)'s pattern goes (§6.6.5.2).
    fn at(&self, m: usize, n: usize) -> (i64, i64) {
        let (m, n) = (m as i64, n as i64);
        (
            (i64::from(self.gx) + m * i64::from(self.ry) + n * i64::from(self.rx)) >> 8,
            (i64::from(self.gy) + m * i64::from(self.rx) - n * i64::from(self.ry)) >> 8,
        )
    }
}

/// How a halftone region is coded and drawn.
#[derive(Clone, Copy)]
struct Ht {
    template: u8,
    mmr: bool,
    skip: bool,
    op: u8,
    default_pixel: u8,
}

/// A halftone region segment for `values` (row-major), and its picture.
#[allow(clippy::too_many_arguments)]
fn halftone_segment(
    number: u32,
    kind: u8,
    refs: &[u8],
    (w, h): (usize, usize),
    (x, y): (u32, u32),
    grid: &Grid,
    pats: &[Bitmap],
    values: &mut [u16],
    ht: Ht,
) -> (Vec<u8>, Bitmap) {
    let (pw, ph) = (pats[0].w as i64, pats[0].h as i64);
    // Cells whose pattern is wholly outside the region.
    let mut skip = Bitmap::new(grid.gw, grid.gh, 0).unwrap();
    for m in 0..grid.gh {
        for n in 0..grid.gw {
            let (cx, cy) = grid.at(m, n);
            if cx + pw <= 0 || cx >= w as i64 || cy + ph <= 0 || cy >= h as i64 {
                skip.set(n, m, 1);
                if ht.skip {
                    values[m * grid.gw + n] = 0;
                }
            }
        }
    }
    let mut pic = Bitmap::new(w, h, ht.default_pixel).unwrap();
    for m in 0..grid.gh {
        for n in 0..grid.gw {
            let (cx, cy) = grid.at(m, n);
            paste(
                &mut pic,
                &pats[usize::from(values[m * grid.gw + n])],
                cx,
                cy,
                ht.op,
            );
        }
    }
    let bpp = code_len(pats.len()) as usize;
    // Gray-coded planes, most significant first.
    let plane = |j: usize| -> Bitmap {
        let mut bm = Bitmap::new(grid.gw, grid.gh, 0).unwrap();
        for m in 0..grid.gh {
            for n in 0..grid.gw {
                let v = usize::from(values[m * grid.gw + n]);
                let bit = (v >> j) & 1;
                let above = if j + 1 < bpp { (v >> (j + 1)) & 1 } else { 0 };
                bm.set(n, m, (bit ^ above) as u32);
            }
        }
        bm
    };
    let mut coded = Vec::new();
    let mut e = Enc::new();
    let mut cx = gb_ctx();
    let at: At = [
        (if ht.template <= 1 { 3 } else { 2 }, -1),
        (-3, -1),
        (2, -2),
        (-2, -2),
    ];
    let planes: Vec<Bitmap> = (0..bpp).rev().map(plane).collect();
    for p in &planes {
        if ht.mmr {
            coded.extend(mmr_data(p));
        } else {
            gen_into(
                &mut e,
                &mut cx,
                p,
                ht.template,
                false,
                &at,
                ht.skip.then_some(&skip),
            );
        }
    }
    if !ht.mmr {
        coded = e.finish();
    }
    let mut d = region_info(w as u32, h as u32, x, y, 0);
    d.push(
        u8::from(ht.mmr)
            | (ht.template << 1)
            | (u8::from(ht.skip) << 3)
            | (ht.op << 4)
            | (ht.default_pixel << 7),
    );
    d.extend((grid.gw as u32).to_be_bytes());
    d.extend((grid.gh as u32).to_be_bytes());
    d.extend(grid.gx.to_be_bytes());
    d.extend(grid.gy.to_be_bytes());
    d.extend(grid.rx.to_be_bytes());
    d.extend(grid.ry.to_be_bytes());
    d.extend(coded);
    (segment(number, kind, refs, &d), pic)
}

/// One halftone stream: a pattern dictionary, a halftone region over a
/// ramp of gray values and, for an intermediate one, the refinement region
/// that draws it.
#[allow(clippy::too_many_arguments)]
fn halftone_vector(
    out: &mut Vec<Vector>,
    rng: &mut Rng,
    name: String,
    pats: &[Bitmap],
    dict: Vec<u8>,
    ht: Ht,
    size: (usize, usize),
    grid: &Grid,
    kind: u8,
) {
    let n = pats.len();
    let mut values: Vec<u16> = (0..grid.gw * grid.gh)
        .map(|i| {
            let (m, k) = (i / grid.gw, i % grid.gw);
            (((m * 3 + k * 2) * n / (grid.gw * 2 + grid.gh * 3).max(1) + rng.next() as usize % 3)
                % n) as u16
        })
        .collect();
    let (seg, pic) = halftone_segment(2, kind, &[1], size, (0, 0), grid, pats, &mut values, ht);
    let (pw, ph) = (size.0 + 7, size.1 + 4);
    let mut data = page_info(pw as u32, ph as u32, 0);
    data.extend(dict);
    data.extend(seg);
    let mut want = Bitmap::new(pw, ph, 0).unwrap();
    if kind == 20 {
        // An intermediate region isn't drawn: a refinement region of it is.
        let target = touch_up(rng, &pic, 5..15);
        data.extend(refinement_segment(
            3,
            42,
            &[2],
            &target,
            &pic,
            (3, 2, 0),
            0,
            true,
            NOMINAL_REFINE_AT,
        ));
        paste(&mut want, &target, 3, 2, 0);
    } else {
        paste(&mut want, &pic, 0, 0, 0);
    }
    data.extend(end_of_page(9));
    out.push(Vector {
        name,
        data,
        globals: None,
        want,
    });
}

fn halftone_vectors(out: &mut Vec<Vector>) {
    let mut rng = Rng(0x7B1A_44D9_0C2E_F853);
    // A grid of cells as far apart as the patterns are wide.
    let aligned = |gw: usize, gh: usize, pw: usize| Grid {
        gw,
        gh,
        gx: 0,
        gy: 0,
        rx: (pw * 256) as u16,
        ry: 0,
    };
    let plain = |template: u8, mmr: bool| Ht {
        template,
        mmr,
        skip: false,
        op: 0,
        default_pixel: 0,
    };
    // Aligned grids, every template, arithmetic and MMR; square patterns
    // 4 × 4, 8 × 8 (a byte wide) and 5 × 5.
    for (pw, n) in [(4usize, 17usize), (8, 33), (5, 12)] {
        let pats = patterns(&mut rng, pw, pw, n);
        for template in 0..4u8 {
            let dict = pattern_segment(1, &pats, template, false);
            let name = format!("halftone-p{pw}-t{template}");
            let (size, grid) = ((pw * 9, pw * 7), aligned(9, 7, pw));
            let ht = plain(template, false);
            halftone_vector(out, &mut rng, name, &pats, dict, ht, size, &grid, 22);
        }
        let dict = pattern_segment(1, &pats, 0, true);
        let name = format!("halftone-p{pw}-mmr");
        let (size, grid) = ((pw * 9, pw * 7), aligned(9, 7, pw));
        halftone_vector(
            out,
            &mut rng,
            name,
            &pats,
            dict,
            plain(0, true),
            size,
            &grid,
            22,
        );
    }
    // Combination operators and default pixels over an overlapping grid
    // (cells 3 pixels apart) with a negative origin.
    let pats = patterns(&mut rng, 4, 4, 17);
    for (op, default_pixel) in [(0u8, 0u8), (1, 1), (2, 0), (2, 1), (3, 0), (4, 1)] {
        let dict = pattern_segment(1, &pats, 1, false);
        let ht = Ht {
            template: 2,
            mmr: false,
            skip: false,
            op,
            default_pixel,
        };
        let grid = Grid {
            gw: 14,
            gh: 12,
            gx: -2 * 256 - 100,
            gy: -(3 * 256),
            rx: 3 * 256,
            ry: 0,
        };
        let name = format!("halftone-op{op}-def{default_pixel}");
        halftone_vector(out, &mut rng, name, &pats, dict, ht, (36, 30), &grid, 22);
    }
    // Rotated grids (45 degrees and a flatter angle), with and without
    // skipping the cells outside the region.
    for (rx, ry, skip) in [(724u16, 724u16, true), (724, 724, false), (900, 300, true)] {
        let pats = patterns(&mut rng, 4, 4, 17);
        let dict = pattern_segment(1, &pats, 0, false);
        let ht = Ht {
            skip,
            ..plain(0, false)
        };
        let grid = Grid {
            gw: 22,
            gh: 22,
            gx: 0,
            gy: 12 * 256,
            rx,
            ry,
        };
        let name = format!("halftone-rot{rx}-{ry}-skip{}", u8::from(skip));
        halftone_vector(out, &mut rng, name, &pats, dict, ht, (44, 30), &grid, 22);
    }
    // Intermediate: a halftone region (20) refined onto the page.
    let pats = patterns(&mut rng, 4, 4, 9);
    let dict = pattern_segment(1, &pats, 3, false);
    let name = "halftone-intermediate".to_string();
    let grid = aligned(9, 7, 4);
    halftone_vector(
        out,
        &mut rng,
        name,
        &pats,
        dict,
        plain(3, false),
        (36, 28),
        &grid,
        20,
    );
    // Patterns that aren't square: cells 5 apart both ways.
    let pats = patterns(&mut rng, 5, 3, 10);
    let dict = pattern_segment(1, &pats, 0, false);
    let name = "halftone-5x3".to_string();
    let grid = aligned(8, 6, 5);
    halftone_vector(
        out,
        &mut rng,
        name,
        &pats,
        dict,
        plain(0, false),
        (40, 24),
        &grid,
        22,
    );
}

/// Every stream.
pub(super) fn vectors() -> Vec<Vector> {
    let mut out = Vec::new();
    plain_vectors(&mut out);
    ext_vectors(&mut out);
    refinement_vectors(&mut out);
    symbol_vectors(&mut out);
    halftone_vectors(&mut out);
    hufftest::vectors(&mut out);
    out
}

fn pbm(bm: &Bitmap) -> Vec<u8> {
    let mut v = format!("P4\n{} {}\n", bm.w, bm.h).into_bytes();
    v.extend(&bm.data);
    v
}

#[test]
fn feature_streams_decode_to_their_pictures() {
    for v in vectors() {
        if v.name.starts_with("generic-ext") {
            continue;
        }
        let got = decode(&v.data, v.globals.as_deref())
            .unwrap_or_else(|| panic!("{} not decoded", v.name));
        assert_eq!((got.width, got.height), (v.want.w, v.want.h), "{}", v.name);
        assert_eq!(got.data, samples(&v.want), "{}", v.name);
    }
}

/// Turns the extended template on for a test, and off again after it.
struct ExtOn;

impl ExtOn {
    fn new() -> Self {
        super::EXT_TEMPLATE.with(|c| c.set(true));
        ExtOn
    }
}

impl Drop for ExtOn {
    fn drop(&mut self) {
        super::EXT_TEMPLATE.with(|c| c.set(false));
    }
}

/// The extended template is not drawn (its layout is unconfirmed, see
/// `ext_template_enabled`): its streams give no image. With the switch on
/// they decode to their pictures, which checks the code that waits for a
/// decoder or the text to confirm the layout, against the encoder here.
#[test]
fn extended_template_is_refused_unless_switched_on() {
    let ext: Vec<Vector> = vectors()
        .into_iter()
        .filter(|v| v.name.starts_with("generic-ext"))
        .collect();
    assert_eq!(ext.len(), 2);
    for v in &ext {
        assert!(decode(&v.data, None).is_none(), "{} drawn", v.name);
    }
    let _on = ExtOn::new();
    for v in &ext {
        let got = decode(&v.data, None).unwrap_or_else(|| panic!("{} not decoded", v.name));
        assert_eq!(got.data, samples(&v.want), "{}", v.name);
    }
}

/// Writes the streams to `$QUIRE_JBIG2_OUT` as `<name>.jb2e`, `.jb2g` and
/// `.pbm` (the picture), for other decoders to read.
#[test]
#[ignore]
fn write_vectors() {
    let Ok(dir) = std::env::var("QUIRE_JBIG2_OUT") else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    for v in vectors() {
        let base = std::path::Path::new(&dir).join(&v.name);
        std::fs::write(base.with_extension("jb2e"), &v.data).unwrap();
        if let Some(g) = &v.globals {
            std::fs::write(base.with_extension("jb2g"), g).unwrap();
        }
        std::fs::write(base.with_extension("pbm"), pbm(&v.want)).unwrap();
    }
}

/// Page-sized streams written to `$QUIRE_JBIG2_OUT`, to time the decoder
/// on (`cargo test --release`, then `examples/jbig2_decode`): a generic
/// region (3872 × 3284, template 0 with and without typical prediction),
/// a refinement region of it, and a halftone region (2400 × 3200, 4 × 4
/// patterns).
#[test]
#[ignore]
fn write_big_generic() {
    let Ok(dir) = std::env::var("QUIRE_JBIG2_OUT") else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let mut rng = Rng(0x0B16_B16B_16B1);
    let bm = image(&mut rng, 3872, 3284);
    for tpgdon in [false, true] {
        let mut d = region_info(3872, 3284, 0, 0, 0);
        d.push(if tpgdon { 8 } else { 0 });
        for (ax, ay) in NOMINAL_AT {
            d.extend([ax as u8, ay as u8]);
        }
        let mut e = Enc::new();
        gen_into(&mut e, &mut gb_ctx(), &bm, 0, tpgdon, &NOMINAL_AT, None);
        d.extend(e.finish());
        let mut data = page_info(3872, 3284, 0);
        data.extend(segment(1, 38, &[], &d));
        data.extend(end_of_page(2));
        let name = if tpgdon { "big-tpgdon" } else { "big" };
        std::fs::write(
            std::path::Path::new(&dir).join(format!("{name}.jb2e")),
            data,
        )
        .unwrap();
    }
    let out = |name: &str, data: Vec<u8>| {
        std::fs::write(std::path::Path::new(&dir).join(name), data).unwrap();
    };
    // The same page refined: a band of rows changed.
    let target = touch_up(&mut rng, &bm, 1000..1200);
    let mut data = page_info(3872, 3284, 0);
    data.extend(generic_segment(1, 38, &bm, 0, 0, 0));
    data.extend(refinement_segment(
        2,
        42,
        &[],
        &target,
        &bm,
        (0, 0, 4),
        0,
        true,
        NOMINAL_REFINE_AT,
    ));
    data.extend(end_of_page(3));
    out("big-refine.jb2e", data);
    // 600 × 800 cells of 4 × 4.
    let pats = patterns(&mut rng, 4, 4, 17);
    let grid = Grid {
        gw: 600,
        gh: 800,
        gx: 0,
        gy: 0,
        rx: 4 * 256,
        ry: 0,
    };
    let mut values: Vec<u16> = (0..600 * 800)
        .map(|i| ((i % 600 + i / 600) % 17) as u16)
        .collect();
    let ht = Ht {
        template: 0,
        mmr: false,
        skip: false,
        op: 0,
        default_pixel: 0,
    };
    let (seg, _) = halftone_segment(
        2,
        22,
        &[1],
        (2400, 3200),
        (0, 0),
        &grid,
        &pats,
        &mut values,
        ht,
    );
    let mut data = page_info(2400, 3200, 0);
    data.extend(pattern_segment(1, &pats, 0, false));
    data.extend(seg);
    data.extend(end_of_page(3));
    out("big-halftone.jb2e", data);
}

/// The segments of a stream (short header forms): number, type, bytes.
fn split(data: &[u8]) -> Vec<(u32, u8, Vec<u8>)> {
    let mut out = Vec::new();
    let mut p = 0;
    while p < data.len() {
        let number = u32::from_be_bytes(data[p..p + 4].try_into().unwrap());
        let refs = usize::from(data[p + 5] >> 5);
        let q = p + 6 + refs + 1;
        let len = u32::from_be_bytes(data[q..q + 4].try_into().unwrap()) as usize;
        out.push((number, data[p + 4] & 63, data[p..q + 4 + len].to_vec()));
        p = q + 4 + len;
    }
    out
}

/// A dictionary that starts from another's contexts only decodes if it
/// does (the stream is the same but for its flag, which is cleared).
#[test]
fn retained_contexts_are_needed() {
    for v in vectors()
        .into_iter()
        .filter(|v| v.name.starts_with("dict-retained"))
    {
        let mut data = Vec::new();
        for (number, _, mut seg) in split(&v.data) {
            if number == 10 {
                // Bit 8 of the flags (the high byte's lowest) is "used".
                let header = 11 + usize::from(seg[5] >> 5);
                assert_eq!(seg[header] & 1, 1);
                seg[header] &= !1;
            }
            data.extend(seg);
        }
        let got = decode(&data, None);
        assert!(
            got.is_none_or(|g| g.data != samples(&v.want)),
            "{} decoded without the contexts",
            v.name
        );
    }
}

/// What isn't decoded gives nothing: Huffman dictionaries and text regions,
/// and the extended generic template (also with it switched on, with typical
/// prediction or MMR).
#[test]
fn unsupported_features_give_no_image() {
    let want = vectors();
    let find = |n: &str| want.iter().find(|v| v.name == n).unwrap();
    // A bit set in the second flags byte of the segment of `kind`
    // (`offset` into its data), or the one flags byte of a generic region.
    let with = |name: &str, kind: u8, offset: usize, bit: u8| {
        let mut data = Vec::new();
        for (_, k, mut seg) in split(&find(name).data) {
            if k == kind {
                let header = 11 + usize::from(seg[5] >> 5);
                seg[header + offset] |= bit;
            }
            data.extend(seg);
        }
        data
    };
    // Huffman coding is supported (D198), so the flag alone doesn't make a
    // stream unsupported; arithmetic data read as Huffman codes is damage:
    // SDHUFF (bit 0 of a dictionary's flags) and SBHUFF (a text region's,
    // after the 17-byte region information) set on a stream that isn't.
    assert!(decode(&with("text-plain", 0, 1, 1), None).is_none());
    assert!(decode(&with("text-plain", 6, 18, 1), None).is_none());
    // EXTTEMPLATE (bit 4 of the generic region's flags) with typical
    // prediction (bit 3), or MMR (bit 0), with the template on.
    let _on = ExtOn::new();
    assert!(decode(&with("generic-ext-nominal", 38, 17, 8), None).is_none());
    assert!(decode(&with("generic-ext-nominal", 38, 17, 1), None).is_none());
    // The same streams, unchanged, decode.
    for name in ["text-plain", "generic-plain"] {
        assert!(decode(&find(name).data, None).is_some());
    }
}

/// Every stream, cut short and with a byte changed: no panic, no long
/// decode.
#[test]
fn damaged_feature_streams_are_refused() {
    let mut rng = Rng(0x600D_F00D);
    for v in vectors() {
        let globals = v.globals.as_deref();
        // The big Huffman streams (up to 100 KB) get fewer cuts and changes.
        let big = v.data.len() > 20_000;
        for n in (0..v.data.len()).step_by(if big { 997 } else { 11 }) {
            let _ = decode(&v.data[..n], globals);
        }
        for _ in 0..if big { 10 } else { 40 } {
            let mut d = v.data.clone();
            let i = rng.next() as usize % d.len();
            d[i] = rng.next() as u8;
            let t = std::time::Instant::now();
            let _ = decode(&d, globals);
            // The work cap (2²⁸ pixels) takes about a second built for
            // release, ten times that without optimisation.
            let limit = if cfg!(debug_assertions) { 60 } else { 10 };
            assert!(
                t.elapsed().as_secs() < limit,
                "{}: byte {i} = {:#x}",
                v.name,
                d[i]
            );
        }
    }
}

/// Sizes that no image has are refused before anything is allocated.
#[test]
fn huge_feature_sizes_are_refused() {
    let mut rng = Rng(3);
    let pats = patterns(&mut rng, 4, 4, 5);
    let dict = pattern_segment(1, &pats, 0, false);
    let halftone = |gw: u32, gh: u32, flags: u8| {
        let mut d = region_info(8, 8, 0, 0, 0);
        d.push(flags);
        d.extend(gw.to_be_bytes());
        d.extend(gh.to_be_bytes());
        d.extend(i32::MIN.to_be_bytes());
        d.extend(i32::MAX.to_be_bytes());
        d.extend(u16::MAX.to_be_bytes());
        d.extend(u16::MAX.to_be_bytes());
        d.extend([0xAA; 20]);
        let mut s = page_info(8, 8, 0);
        s.extend(&dict);
        s.extend(segment(2, 22, &[1], &d));
        s
    };
    // 2³² × 2³² cells, 2²⁵ cells, one row of 2³² cells, skipping with MMR.
    for (gw, gh, flags) in [
        (u32::MAX, u32::MAX, 0),
        (1 << 12, 1 << 13, 0),
        (u32::MAX, 1, 0),
        (4, 4, 9),
    ] {
        let t = std::time::Instant::now();
        assert!(
            decode(&halftone(gw, gh, flags), None).is_none(),
            "{gw} {gh} {flags}"
        );
        assert!(t.elapsed().as_secs() < 2);
    }
    // A pattern dictionary of 2³² patterns, and of 2¹⁶ + 1.
    for count in [u32::MAX, 1 << 16] {
        let mut d = vec![0, 4, 4];
        d.extend(count.to_be_bytes());
        d.extend([0xFF; 8]);
        let mut s = page_info(8, 8, 0);
        s.extend(segment(1, 16, &[], &d));
        assert!(decode(&s, None).is_none(), "{count}");
    }
    // A pattern 255 × 255 in 2¹⁶ patterns: 2³² pixels.
    let mut d = vec![0, 255, 255];
    d.extend(((1u32 << 16) - 1).to_be_bytes());
    let mut s = page_info(8, 8, 0);
    s.extend(segment(1, 16, &[], &d));
    assert!(decode(&s, None).is_none());
    // A refinement region far larger than its page, and one of the page's
    // size but wider than refinement takes.
    let mut d = region_info(1 << 20, 1 << 20, 0, 0, 0);
    d.extend([0, 0, 0, 0, 0]);
    d.extend([0xFF; 8]);
    let mut s = page_info(8, 8, 0);
    s.extend(segment(1, 42, &[], &d));
    assert!(decode(&s, None).is_none());
    let mut d = region_info(1 << 23, 1, 0, 0, 0);
    d.extend([1]);
    d.extend([0xFF; 8]);
    let mut s = page_info(1 << 23, 1, 0);
    s.extend(segment(1, 42, &[], &d));
    assert!(decode(&s, None).is_none());
    // A refinement region of an intermediate region of another size.
    let mut rng = Rng(8);
    let a = image(&mut rng, 10, 10);
    let b = image(&mut rng, 11, 10);
    let mut s = page_info(20, 20, 0);
    s.extend(generic_segment(1, 36, &a, 0, 0, 0));
    s.extend(refinement_segment(
        2,
        42,
        &[1],
        &b,
        &a,
        (0, 0, 0),
        1,
        false,
        NOMINAL_REFINE_AT,
    ));
    assert!(decode(&s, None).is_none());
    // A refinement of nothing: no such segment.
    let mut s = page_info(20, 20, 0);
    s.extend(refinement_segment(
        2,
        42,
        &[7],
        &a,
        &a,
        (0, 0, 0),
        1,
        false,
        NOMINAL_REFINE_AT,
    ));
    assert!(decode(&s, None).is_none());
}

/// Huffman text regions with refinement or user tables give no image outside
/// tests (`huff_text_extras_enabled`, D198); plain Huffman text regions with
/// the standard tables still decode.
#[test]
fn huffman_text_extras_are_refused_unless_switched_on() {
    struct Off;
    impl Drop for Off {
        fn drop(&mut self) {
            super::HUFF_TEXT_EXTRAS.with(|c| c.set(true));
        }
    }
    let all = vectors();
    let pick = |n: &str| {
        all.iter()
            .find(|v| v.name == n)
            .unwrap_or_else(|| panic!("{n}"))
    };
    let refused = [
        "huff-text-b7b9b11b14-s2-o1-refine",
        "huff-text-custom-all",
        "huff-both",
    ];
    let kept = [
        "huff-text-corner1",
        "huff-text-sweep-ds-b8",
        "huff-dict-raw",
    ];
    for n in refused.iter().chain(&kept) {
        let v = pick(n);
        assert!(
            decode(&v.data, v.globals.as_deref()).is_some(),
            "{n} with the switch on"
        );
    }
    super::HUFF_TEXT_EXTRAS.with(|c| c.set(false));
    let _off = Off;
    for n in refused {
        let v = pick(n);
        assert!(
            decode(&v.data, v.globals.as_deref()).is_none(),
            "{n} refused"
        );
    }
    for n in kept {
        let v = pick(n);
        assert!(decode(&v.data, v.globals.as_deref()).is_some(), "{n} kept");
    }
}
