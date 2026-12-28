//! Subsetting a CFF program for a font Quire embeds itself (D285), from
//! Adobe TN 5176 and TN 5177.
//!
//! The result is CID-keyed whatever the source is, with CID = glyph index,
//! and its glyphs are numbered as the caller asks. Charstrings keep their
//! hints and their calls: a subroutine no kept glyph calls becomes empty
//! rather than going, since the numbers in the calls depend on how many
//! there are.

use super::{Cff, Run, Seg, dict_entries, private_range};

/// DICT operators (`12 x` as `1200 + x`).
const FONT_BBOX: u16 = 5;
const CHARSET: u16 = 15;
const CHAR_STRINGS: u16 = 17;
const PRIVATE: u16 = 18;
const SUBRS: u16 = 19;
const FONT_MATRIX: u16 = 1207;
const ROS: u16 = 1230;
const CID_COUNT: u16 = 1234;
const FD_ARRAY: u16 = 1236;
const FD_SELECT: u16 = 1237;
const FONT_NAME: u16 = 1238;

/// The SIDs of the strings written: the first after the standard ones.
const ADOBE: usize = 391;
const IDENTITY: usize = 392;
const NAME: usize = 393;

const ENDCHAR: u8 = 14;

impl Cff {
    /// The program named `name` whose glyph (and CID) `i` is this one's
    /// glyph `order[i]`. A glyph that isn't there or can't be read becomes
    /// empty.
    pub(crate) fn subset_renumbered(&self, order: &[u16], name: &str) -> Option<Vec<u8>> {
        let count = u16::try_from(order.len()).ok()?;
        // The FDs in use, each with which of its subroutines are called.
        let mut fds: Vec<(usize, Vec<bool>)> = Vec::new();
        let mut gsubrs = vec![false; self.gsubrs.len()];
        let mut charstrings = Vec::with_capacity(order.len());
        let mut fd_select = vec![0];
        for &gid in order {
            let fd = self.fd(gid);
            let at = fds.iter().position(|f| f.0 == fd).unwrap_or_else(|| {
                let n = self.privates.get(fd).map_or(0, |p| p.subrs.len());
                fds.push((fd, vec![false; n]));
                fds.len().saturating_sub(1)
            });
            fd_select.push(u8::try_from(at).ok()?);
            let mut run = Run::new(self, fd);
            charstrings.push(if run.glyph(gid, 0).is_none() {
                vec![ENDCHAR]
            } else if run.accented {
                redrawn(&run)
            } else {
                for &(global, i) in &run.called {
                    let used = if global {
                        &mut gsubrs
                    } else {
                        &mut fds.get_mut(at)?.1
                    };
                    *used.get_mut(i)? = true;
                }
                let r = self.charstrings.get(usize::from(gid))?.clone();
                self.data.get(r)?.to_vec()
            });
        }

        let top = self.data.get(self.top.clone())?;
        // Everything before the parts the Top DICT points at: its offsets
        // have a fixed size, so where those start is known beforehand.
        let head = |offsets: [usize; 4]| -> Option<Vec<u8>> {
            let [charset, fd_select, charstrings, fd_array] = offsets;
            let mut d = Vec::new();
            entry(&mut d, &[ADOBE, IDENTITY, 0], ROS)?;
            copy(&mut d, top, &|op| matches!(op, FONT_BBOX | FONT_MATRIX));
            entry(&mut d, &[order.len()], CID_COUNT)?;
            entry(&mut d, &[charset], CHARSET)?;
            entry(&mut d, &[fd_select], FD_SELECT)?;
            entry(&mut d, &[charstrings], CHAR_STRINGS)?;
            entry(&mut d, &[fd_array], FD_ARRAY)?;
            let mut out = vec![1, 0, 4, 4];
            index(&mut out, &[name.into()])?;
            index(&mut out, &[d])?;
            index(
                &mut out,
                &[b"Adobe".into(), b"Identity".into(), name.into()],
            )?;
            index(&mut out, &self.subrs(&self.gsubrs, &gsubrs))?;
            Some(out)
        };

        let mut out = head([0; 4])?;
        let charset = out.len();
        // Glyph 0 has no entry; the others are one range from CID 1.
        match count.checked_sub(2) {
            Some(left) => {
                out.extend_from_slice(&[2, 0, 1]);
                out.extend_from_slice(&left.to_be_bytes());
            }
            None => out.push(0),
        }
        let select = out.len();
        out.extend_from_slice(&fd_select);
        let strings = out.len();
        index(&mut out, &charstrings)?;
        let privates = out.len();
        let mut fd_array = Vec::with_capacity(fds.len());
        for (fd, used) in &fds {
            let font = self.fonts.get(*fd).and_then(|r| self.data.get(r.clone()));
            let font = font.unwrap_or_default();
            let mut private = Vec::new();
            if let Some(b) = private_range(&super::dict(font)).and_then(|r| self.data.get(r)) {
                copy(&mut private, b, &|op| op != SUBRS);
            }
            let all = self
                .privates
                .get(*fd)
                .map_or(&[][..], |p| p.subrs.as_slice());
            let subrs = self.subrs(all, used);
            if !subrs.is_empty() {
                // They follow the DICT, which this entry of six bytes ends.
                let at = private.len().checked_add(6)?;
                entry(&mut private, &[at], SUBRS)?;
            }
            let mut d = Vec::new();
            entry(&mut d, &[NAME], FONT_NAME)?;
            // A name-keyed font's only matrix is the Top DICT's.
            if self.cid_keyed {
                copy(&mut d, font, &|op| op == FONT_MATRIX);
            }
            entry(&mut d, &[private.len(), out.len()], PRIVATE)?;
            fd_array.push(d);
            out.extend_from_slice(&private);
            if !subrs.is_empty() {
                index(&mut out, &subrs)?;
                // Font DICTs that share subroutines each get a copy: in a
                // font made for it, up to 256 of nearly the whole file.
                if out.len().checked_sub(privates)? > self.data.len().saturating_mul(4) {
                    return None;
                }
            }
        }
        let array = out.len();
        index(&mut out, &fd_array)?;
        let head = head([charset, select, strings, array])?;
        out.get_mut(..head.len())?.copy_from_slice(&head);
        Some(out)
    }

    /// Subroutines `all` with those not `used` empty; none if no glyph uses
    /// any.
    fn subrs(&self, all: &[std::ops::Range<usize>], used: &[bool]) -> Vec<Vec<u8>> {
        if !used.contains(&true) {
            return Vec::new();
        }
        all.iter()
            .zip(used)
            .map(|(r, used)| {
                let r = if *used { r.clone() } else { 0..0 };
                self.data.get(r).unwrap_or_default().to_vec()
            })
            .collect()
    }
}

/// A glyph made of two others (`endchar` with an accent, which finds them by
/// name) as a charstring of its own, without hints: a CID-keyed font has no
/// glyph names.
fn redrawn(run: &Run) -> Vec<u8> {
    let mut out = Vec::new();
    // Coordinates are relative to the point before, in 16.16.
    let mut last = [0i32; 2];
    if let Some(w) = run.width_arg {
        number(&mut out, fixed(w));
    }
    for s in &run.segs {
        let (points, op) = match *s {
            Seg::M(p) => (&[p][..], 21),
            Seg::L(p) => (&[p][..], 5),
            Seg::C(a, b, c) => (&[a, b, c][..], 8),
            Seg::Z => continue,
        };
        for p in points {
            let to = [fixed(p.0), fixed(p.1)];
            for (from, to) in last.iter_mut().zip(to) {
                number(&mut out, to.wrapping_sub(*from));
                *from = to;
            }
        }
        out.push(op);
    }
    out.push(ENDCHAR);
    out
}

fn fixed(v: f64) -> i32 {
    (v * 65536.0).round() as i32
}

/// A charstring number.
fn number(out: &mut Vec<u8>, v: i32) {
    out.push(255);
    out.extend_from_slice(&v.to_be_bytes());
}

/// The entries of DICT `b` whose operator `keep` accepts, as they are.
fn copy(out: &mut Vec<u8>, b: &[u8], keep: &dyn Fn(u16) -> bool) {
    dict_entries(b, &mut |op, _, r| {
        if keep(op) {
            out.extend_from_slice(b.get(r).unwrap_or_default());
        }
    });
}

/// A DICT entry, with every operand an integer of five bytes.
#[inline(never)]
fn entry(out: &mut Vec<u8>, operands: &[usize], op: u16) -> Option<()> {
    for v in operands {
        out.push(29);
        out.extend_from_slice(&u32::try_from(*v).ok()?.to_be_bytes());
    }
    if let Some(second) = op.checked_sub(1200) {
        out.push(12);
        out.push(second as u8);
    } else {
        out.push(op as u8);
    }
    Some(())
}

/// An INDEX of `items`.
#[inline(never)]
fn index(out: &mut Vec<u8>, items: &[Vec<u8>]) -> Option<()> {
    out.extend_from_slice(&u16::try_from(items.len()).ok()?.to_be_bytes());
    if items.is_empty() {
        return Some(());
    }
    let mut at = 1u32;
    for i in items {
        at = at.checked_add(u32::try_from(i.len()).ok()?)?;
    }
    // As few bytes to an offset as hold the last one.
    let skip = at.leading_zeros() / 8;
    out.push(4u32.saturating_sub(skip) as u8);
    let skip = skip as usize;
    at = 1;
    out.extend_from_slice(at.to_be_bytes().get(skip..)?);
    for i in items {
        at = at.wrapping_add(i.len() as u32);
        out.extend_from_slice(at.to_be_bytes().get(skip..)?);
    }
    for i in items {
        out.extend_from_slice(i);
    }
    Some(())
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use crate::render::path::Path;

    fn font(name: &str) -> Cff {
        let path = format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"));
        Cff::parse(&std::fs::read(path).unwrap()).unwrap()
    }

    fn subset(cff: &Cff, order: &[u16]) -> Cff {
        Cff::parse(&cff.subset_renumbered(order, "ABCDEF+Test").unwrap()).unwrap()
    }

    fn points(p: &Path) -> Vec<(i64, i64)> {
        let grid = |v: f64| (v * 100.0).round() as i64;
        let polygons = p.flatten(0.1);
        let points = polygons.iter().flat_map(|s| &s.points);
        points.map(|p| (grid(p.0), grid(p.1))).collect()
    }

    #[test]
    fn every_glyph_keeps_its_outline_and_width() {
        for name in [
            "text-cff-cjk.otf",
            "text-cff-arabic.otf",
            "text-cff-accent.otf",
        ] {
            let cff = font(name);
            // Backwards, glyph 0 first, each glyph alone and all together.
            let all: Vec<u16> = (0..cff.num_glyphs() as u16).rev().collect();
            let whole = subset(&cff, &all);
            assert_eq!(whole.num_glyphs(), all.len());
            for (i, &gid) in all.iter().enumerate() {
                let (path, width) = cff.outline_and_advance(gid, &mut 0).unwrap();
                let alone = subset(&cff, &[0, gid]);
                for (sub, at) in [(&whole, i as u16), (&alone, 1)] {
                    let (p, w) = sub.outline_and_advance(at, &mut 0).unwrap();
                    assert_eq!(points(&p), points(&path), "{name} {gid}");
                    assert!((w.unwrap() - width.unwrap()).abs() < 0.01, "{name} {gid}");
                    assert_eq!(sub.gid_for_cid(u32::from(at)), Some(at));
                }
            }
        }
    }

    #[test]
    fn only_the_font_dicts_and_subroutines_used_are_kept() {
        let cff = font("text-cff-cjk.otf");
        let used = |c: &Cff| c.gsubrs.iter().filter(|r| !r.is_empty()).count();
        // A kanji: its Font DICT and the one glyph 0 is in.
        let kanji = (1..cff.num_glyphs() as u16)
            .find(|g| cff.fd(*g) != cff.fd(0))
            .unwrap();
        let sub = subset(&cff, &[0, kanji]);
        assert!(cff.fonts.len() > 2);
        assert_eq!((sub.fonts.len(), sub.fd(0), sub.fd(1)), (2, 0, 1));
        assert!(used(&sub) < used(&cff));
        assert!(sub.data.len() < cff.data.len() / 4, "{}", sub.data.len());
    }

    #[test]
    fn glyphs_that_repeat_or_are_missing_keep_their_number() {
        let cff = font("text-cff-accent.otf");
        let sub = subset(&cff, &[0, 2, 999, 2]);
        assert_eq!(sub.num_glyphs(), 4);
        let at = |g| points(&sub.outline(g, &mut 0).unwrap());
        assert_eq!(at(1), at(3));
        assert!(!at(1).is_empty());
        assert!(at(2).is_empty());
    }

    /// A CID-keyed program of `dicts` Font DICTs with the same subroutines,
    /// which the glyphs of each call the first of.
    fn sharing(dicts: usize, subrs: &[Vec<u8>]) -> Vec<u8> {
        let head = |at: [usize; 3]| {
            let mut top = Vec::new();
            entry(&mut top, &[ADOBE, IDENTITY, 0], ROS).unwrap();
            entry(&mut top, &[at[0]], FD_SELECT).unwrap();
            entry(&mut top, &[at[1]], CHAR_STRINGS).unwrap();
            entry(&mut top, &[at[2]], FD_ARRAY).unwrap();
            let mut out = vec![1, 0, 4, 4];
            for items in [vec![b"T".to_vec()], vec![top], vec![], vec![]] {
                index(&mut out, &items).unwrap();
            }
            out
        };
        let mut out = head([0; 3]);
        let select = out.len();
        out.push(0);
        out.extend((0..256).map(|i| i as u8));
        let strings = out.len();
        // The first subroutine's number, less the bias.
        let bias = super::super::bias(subrs.len()) as i16;
        let mut call = vec![28];
        call.extend(bias.wrapping_neg().to_be_bytes());
        call.extend([10, ENDCHAR]);
        index(&mut out, &vec![call; 256]).unwrap();
        let private = out.len();
        entry(&mut out, &[6], SUBRS).unwrap();
        index(&mut out, subrs).unwrap();
        let mut font = Vec::new();
        entry(&mut font, &[6, private], PRIVATE).unwrap();
        let array = out.len();
        index(&mut out, &vec![font; dicts]).unwrap();
        let head = head([select, strings, array]);
        out[..head.len()].copy_from_slice(&head);
        out
    }

    #[test]
    fn font_dicts_share_their_subroutines() {
        let cff = Cff::parse(&sharing(65535, &vec![vec![11]; 40000])).unwrap();
        assert_eq!(cff.privates.len(), 256);
        assert!(std::sync::Arc::ptr_eq(
            &cff.privates[0].subrs,
            &cff.privates[255].subrs
        ));
        let all: Vec<u16> = (0..256).collect();
        // Each writes its own copy: fine for a few, refused for all when
        // that is many times the font.
        let big = Cff::parse(&sharing(256, &[vec![11; 60_000]])).unwrap();
        assert!(big.subset_renumbered(&[0, 1], "T").is_some());
        assert!(big.subset_renumbered(&all, "T").is_none());
    }

    #[test]
    fn index_offsets_take_the_bytes_they_need() {
        for (len, size) in [(254, 1), (255, 2), (65534, 2), (65535, 3)] {
            let mut out = Vec::new();
            index(&mut out, &[vec![7; len]]).unwrap();
            assert_eq!(out[2], size, "{len}");
            let (items, end) = super::super::index(&out, 0).unwrap();
            assert_eq!((items[0].len(), end), (len, out.len()));
        }
    }
}
