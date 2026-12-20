//! Lossless compression for save (D22): stream recompression and
//! duplicate-object merging. Unused objects already drop out of every save
//! (D15), and object streams are the default.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use crate::flate::{End, deflate_zlib_at, deflate_zlib_at_budgeted, inflate_capped};
use crate::idhash;
use crate::object::{Dict, Name, ObjId, Object};
use crate::writer::{Prepared, write_object};

/// Decoded streams of at least this many bytes are left alone when their
/// Flate data is already 70% or more of that size (D183).
const NEAR_INCOMPRESSIBLE_MIN: usize = 256 * 1024;

/// Per-document work budget for recompressing streams that are already
/// Flate-encoded (D22, D183). Bounds worst-case inflate + deflate work
/// proportionally to the input file size so files with huge `FLEVEL 0/1`
/// streams don't become >10× slower than engines that copy Flate streams.
pub(crate) struct FlateBudget {
    /// Remaining decoded bytes allowed to inflate across already-Flate streams.
    pub(crate) inflate: usize,
    /// Remaining non-run bytes allowed to deflate across already-Flate streams.
    pub(crate) deflate: usize,
}

impl FlateBudget {
    pub(crate) fn for_document(input_bytes: usize) -> Self {
        Self {
            inflate: input_bytes.saturating_mul(2).max(2 * 1024 * 1024),
            deflate: (input_bytes / 10).max(64 * 1024),
        }
    }

    pub(crate) fn none() -> Self {
        Self {
            inflate: 0,
            deflate: 0,
        }
    }
}

/// Re-encode a stream's raw bytes when that makes them smaller. Only
/// unfiltered streams and streams whose whole filter chain is one
/// FlateDecode are touched; predictors stay as they are (the Flate layer is
/// recompressed around the predicted bytes). `cap` bounds inflation.
/// Without `flate`, Flate streams are kept as they are (D93).
pub(crate) fn recompress<'a>(
    dict: &mut Dict,
    raw: Cow<'a, [u8]>,
    cap: usize,
    level: u8,
    flate: bool,
    budget: &mut FlateBudget,
) -> Cow<'a, [u8]> {
    // External file data: the stream body is not the content.
    if dict.get(b"F").is_some_and(|f| !matches!(f, Object::Null)) {
        return raw;
    }
    let filter = dict.get(b"Filter").cloned().unwrap_or(Object::Null);
    match flate_only(&filter) {
        Some(false) => {
            let cand = deflate_zlib_at(&raw, level);
            // Only when the saving outweighs the `/Filter /FlateDecode`
            // entry this adds to the dictionary.
            const FILTER_ENTRY: usize = b"/Filter /FlateDecode".len();
            if cand.len().saturating_add(FILTER_ENTRY) < raw.len() {
                dict.remove(b"DecodeParms");
                dict.remove(b"DP");
                dict.insert(
                    Name::from("Filter"),
                    Object::Name(Name::from("FlateDecode")),
                );
                return Cow::Owned(cand);
            }
            raw
        }
        Some(true) => {
            if !flate || already_well_compressed(&raw) {
                return raw;
            }
            if budget.inflate == 0 || budget.deflate == 0 || raw.len() > budget.inflate {
                return raw;
            }
            let (plain, end) = inflate_capped(&raw, cap.min(budget.inflate));
            budget.inflate = budget.inflate.saturating_sub(plain.len());
            if end != End::Complete {
                return raw;
            }
            // Little for a re-encode to find in what is already within
            // 70% of its decoded size, and a lot of work finding it (D183).
            if plain.len() >= NEAR_INCOMPRESSIBLE_MIN
                && raw.len().saturating_mul(10) >= plain.len().saturating_mul(7)
            {
                return raw;
            }
            let Some(cand) = deflate_zlib_at_budgeted(&plain, level, &mut budget.deflate) else {
                return raw;
            };
            if cand.len() < raw.len() {
                Cow::Owned(cand)
            } else {
                raw
            }
        }
        None => raw,
    }
}

/// Whether the zlib header marks the stream as compressed at the default
/// or maximum level (FLEVEL 2 or 3). On the tier-B corpus, recompressing
/// those at level 9 shrank them by under 2% overall (77 KB of 5.2 MB) yet
/// took about 70% of compress time, so they are kept as they are.
/// Streams marked fast or fastest, or with a broken header, still go
/// through recompression.
fn already_well_compressed(raw: &[u8]) -> bool {
    match raw {
        [cmf, flg, ..] => cmf & 0x0f == 8 && flg >> 6 >= 2,
        _ => false,
    }
}

/// `Some(false)` = no filter, `Some(true)` = exactly one FlateDecode,
/// `None` = anything else.
fn flate_only(filter: &Object) -> Option<bool> {
    let is_flate = |o: &Object| matches!(o.as_name(), Some(b"FlateDecode" | b"Fl"));
    match filter {
        Object::Null => Some(false),
        Object::Array(a) if a.is_empty() => Some(false),
        Object::Array(a) if a.len() == 1 => a.first().filter(|f| is_flate(f)).map(|_| true),
        o if is_flate(o) => Some(true),
        _ => None,
    }
}

/// Objects that must keep their own identity because something lists them
/// and expects each entry to be a distinct object: pages and page-tree
/// nodes (one `/Parent` each), annotations (a page's `/Annots` may not
/// repeat one), form fields and structure elements (tree nodes).
fn protected(p: &Prepared) -> bool {
    let dict = match p {
        Prepared::Plain(o) => match &**o {
            Object::Dict(d) => d,
            _ => return false,
        },
        Prepared::Stream { dict, .. } => dict,
    };
    let has = |k: &[u8]| dict.get(k).is_some();
    matches!(
        dict.get(b"Type").and_then(Object::as_name),
        Some(b"Page" | b"Pages" | b"Annot" | b"StructElem")
    ) || (has(b"Subtype") && has(b"Rect"))
        || has(b"FT")
        || (has(b"Parent") && has(b"T"))
        || (has(b"S") && has(b"P"))
}

/// Object numbers listed in a `/Kids` or `/Annots` array anywhere. Each
/// entry there must stay a distinct object, whatever it is labelled: a leaf
/// page without `/Type /Page` is still a page, and merging two identical
/// ones lists one page twice, which readers count once.
fn listed(objs: &[Prepared<'_>]) -> HashSet<u32> {
    fn walk(o: &Object, out: &mut HashSet<u32>) {
        match o {
            Object::Dict(d) => walk_dict(d, out),
            Object::Array(a) => a.iter().for_each(|o| walk(o, out)),
            _ => {}
        }
    }
    fn walk_dict(d: &Dict, out: &mut HashSet<u32>) {
        for (k, v) in d.iter() {
            if matches!(k.as_bytes(), b"Kids" | b"Annots")
                && let Object::Array(a) = v
            {
                out.extend(a.iter().filter_map(|o| match o {
                    Object::Ref(id) => Some(id.num),
                    _ => None,
                }));
            }
            walk(v, out);
        }
    }
    let mut out = HashSet::new();
    for p in objs {
        match p {
            Prepared::Plain(o) => walk(o, &mut out),
            Prepared::Stream { dict, .. } => walk_dict(dict, &mut out),
        }
    }
    out
}

/// Merge identical objects. `objs[i]` is object number `i + 1` and every
/// reference already uses those numbers. Repeats until nothing changes (two
/// objects can become identical once the objects they point to merge), then
/// renumbers densely. Returns the new root and info numbers. Deterministic:
/// the first of a set of duplicates is kept.
#[cfg(test)]
pub(crate) fn dedup(
    objs: &mut Vec<Prepared<'_>>,
    root: u32,
    info: Option<u32>,
) -> (u32, Option<u32>) {
    let (root, info, _) = dedup_mapped(objs, root, info);
    (root, info)
}

/// [`dedup`], also returning where each input number went: `table[num]` is
/// its output number (0 for none). Lets a caller count what survived (D213).
#[inline(never)] // D195: out of line, cold on a first call
pub(crate) fn dedup_mapped(
    objs: &mut Vec<Prepared<'_>>,
    root: u32,
    info: Option<u32>,
) -> (u32, Option<u32>, Vec<u32>) {
    let n = objs.len();
    // alias[num] = the number `num` now stands for (index 0 unused).
    let mut alias: Vec<u32> = (0..=u32::try_from(n).unwrap_or(u32::MAX)).collect();
    let mut live: Vec<bool> = vec![true; n];
    let listed = listed(objs);
    loop {
        let mut seen: HashMap<Vec<u8>, usize> = HashMap::new();
        let mut changed = false;
        for i in 0..n {
            let num = u32::try_from(i).unwrap_or(u32::MAX).saturating_add(1);
            let Some(p) = objs.get(i) else { break };
            if !live.get(i).copied().unwrap_or(false)
                || num == root
                || Some(num) == info
                || protected(p)
                || listed.contains(&num)
            {
                continue;
            }
            let key = key_of(p);
            match seen.get(&key) {
                Some(&j) if same_data(objs.get(j), Some(p)) => {
                    if let Some(a) = alias.get_mut(i.saturating_add(1)) {
                        *a = u32::try_from(j).unwrap_or(u32::MAX).saturating_add(1);
                    }
                    if let Some(l) = live.get_mut(i) {
                        *l = false;
                    }
                    changed = true;
                }
                Some(_) => {}
                None => {
                    seen.insert(key, i);
                }
            }
        }
        if !changed {
            break;
        }
        for (i, p) in objs.iter_mut().enumerate() {
            if live.get(i).copied().unwrap_or(false) {
                remap_prepared(p, &|r| alias.get(r as usize).copied().unwrap_or(r));
            }
        }
    }

    // Dense renumbering of the survivors.
    let mut dense: Vec<u32> = vec![0; n.saturating_add(1)];
    let mut next = 0u32;
    for (i, slot) in dense.iter_mut().enumerate().skip(1) {
        if live.get(i.saturating_sub(1)).copied().unwrap_or(false) {
            next = next.saturating_add(1);
            *slot = next;
        }
    }
    let map = |r: u32| -> u32 {
        // A reference to a merged object follows its alias chain.
        let mut r = r;
        for _ in 0..64 {
            match alias.get(r as usize) {
                Some(&a) if a != r => r = a,
                _ => break,
            }
        }
        dense.get(r as usize).copied().unwrap_or(0)
    };
    let mut kept = Vec::with_capacity(next as usize);
    for (i, mut p) in std::mem::take(objs).into_iter().enumerate() {
        if live.get(i).copied().unwrap_or(false) {
            remap_prepared(&mut p, &map);
            kept.push(p);
        }
    }
    *objs = kept;
    let table = (0..=u32::try_from(n).unwrap_or(u32::MAX))
        .map(map)
        .collect();
    (map(root), info.map(map), table)
}

/// Comparison key: the serialized dictionary or object, plus a digest of the
/// stream data (the data itself is compared on a key hit).
fn key_of(p: &Prepared) -> Vec<u8> {
    let mut k = Vec::new();
    match p {
        Prepared::Plain(o) => {
            k.push(b'P');
            write_object(&mut k, o);
        }
        Prepared::Stream { dict, data } => {
            k.push(b'S');
            k.extend_from_slice(&idhash::digest(data));
            k.extend_from_slice(&(data.len() as u64).to_le_bytes());
            write_object(&mut k, &Object::Dict(dict.clone()));
        }
    }
    k
}

fn same_data(a: Option<&Prepared>, b: Option<&Prepared>) -> bool {
    match (a, b) {
        (Some(Prepared::Stream { data: x, .. }), Some(Prepared::Stream { data: y, .. })) => x == y,
        (Some(Prepared::Plain(_)), Some(Prepared::Plain(_))) => true,
        _ => false,
    }
}

fn remap_prepared(p: &mut Prepared, f: &dyn Fn(u32) -> u32) {
    match p {
        Prepared::Plain(o) => remap(o.to_mut(), f),
        Prepared::Stream { dict, .. } => dict.iter_mut().for_each(|(_, v)| remap(v, f)),
    }
}

fn remap(o: &mut Object, f: &dyn Fn(u32) -> u32) {
    match o {
        Object::Ref(id) => {
            let n = f(id.num);
            *o = if n == 0 {
                Object::Null
            } else {
                Object::Ref(ObjId::new(n, 0))
            };
        }
        Object::Array(a) => a.iter_mut().for_each(|x| remap(x, f)),
        Object::Dict(d) => d.iter_mut().for_each(|(_, v)| remap(v, f)),
        Object::Stream(s) => s.dict.iter_mut().for_each(|(_, v)| remap(v, f)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn keeps_streams_marked_default_or_max() {
        let plain = b"0 0 m 100 100 l S\n".repeat(200);
        let fast = miniz_oxide::deflate::compress_to_vec_zlib(&plain, 1);
        assert!(!super::already_well_compressed(&fast));
        for level in [6, 9] {
            let z = miniz_oxide::deflate::compress_to_vec_zlib(&plain, level);
            assert!(super::already_well_compressed(&z));
            let mut d = Dict::new();
            d.insert(
                Name::from("Filter"),
                Object::Name(Name::from("FlateDecode")),
            );
            assert!(matches!(
                recompress(
                    &mut d,
                    Cow::Borrowed(&z),
                    usize::MAX,
                    9,
                    true,
                    &mut FlateBudget::for_document(z.len()),
                ),
                Cow::Borrowed(_)
            ));
        }
    }

    #[test]
    fn flate_budget_caps_recompression() {
        let plain = b"BT /F1 12 Tf (Hello world) Tj ET\n".repeat(400);
        let fast = miniz_oxide::deflate::compress_to_vec_zlib(&plain, 1);
        let mut dict = d(&[("Filter", Object::Name(Name::from("FlateDecode")))]);

        // Zero deflate budget keeps the stream byte for byte without inflating.
        let mut b = FlateBudget {
            inflate: usize::MAX,
            deflate: 0,
        };
        let out = recompress(
            &mut dict,
            Cow::Borrowed(&fast[..]),
            usize::MAX,
            6,
            true,
            &mut b,
        );
        assert!(matches!(out, Cow::Borrowed(bytes) if bytes == &fast[..]));
        assert_eq!(b.inflate, usize::MAX);

        // Deflate budget smaller than decoded stream keeps the stream byte for byte.
        let mut b = FlateBudget {
            inflate: usize::MAX,
            deflate: plain.len() - 1,
        };
        let out = recompress(
            &mut dict,
            Cow::Borrowed(&fast[..]),
            usize::MAX,
            6,
            true,
            &mut b,
        );
        assert!(matches!(out, Cow::Borrowed(bytes) if bytes == &fast[..]));

        // Inflate budget smaller than decoded stream stops early and keeps raw.
        let mut b = FlateBudget {
            inflate: plain.len() / 2,
            deflate: usize::MAX,
        };
        let out = recompress(
            &mut dict,
            Cow::Borrowed(&fast[..]),
            usize::MAX,
            6,
            true,
            &mut b,
        );
        assert!(matches!(out, Cow::Borrowed(bytes) if bytes == &fast[..]));
        assert_eq!(b.inflate, 0);
    }

    fn plain(o: Object) -> Prepared<'static> {
        Prepared::Plain(Cow::Owned(o))
    }
    use super::*;

    fn d(pairs: &[(&str, Object)]) -> Dict {
        let mut d = Dict::new();
        for (k, v) in pairs {
            d.insert(Name::from(*k), v.clone());
        }
        d
    }
    fn r(n: u32) -> Object {
        Object::Ref(ObjId::new(n, 0))
    }

    #[test]
    fn merges_duplicates_to_fixpoint() {
        // 1 root -> [2, 3]; 2 -> 4; 3 -> 5; 4 and 5 identical, so 2 and 3
        // become identical after the first round.
        let font = Object::Dict(d(&[("Type", Object::Name(Name::from("Font")))]));
        let mut objs = vec![
            plain(Object::Dict(d(&[("A", Object::Array(vec![r(2), r(3)]))]))),
            plain(Object::Dict(d(&[("F", r(4))]))),
            plain(Object::Dict(d(&[("F", r(5))]))),
            plain(font.clone()),
            plain(font),
        ];
        let (root, info) = dedup(&mut objs, 1, None);
        assert_eq!((root, info, objs.len()), (1, None, 3));
        match objs.first() {
            Some(Prepared::Plain(o)) if matches!(&**o, Object::Dict(_)) => {
                let Object::Dict(d) = &**o else {
                    unreachable!()
                };
                assert_eq!(d.get(b"A"), Some(&Object::Array(vec![r(2), r(2)])));
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn keeps_annotations_apart() {
        let annot = Object::Dict(d(&[
            ("Subtype", Object::Name(Name::from("Link"))),
            ("Rect", Object::Array(vec![Object::Integer(0); 4])),
        ]));
        let mut objs = vec![
            plain(Object::Dict(d(&[(
                "Annots",
                Object::Array(vec![r(2), r(3)]),
            )]))),
            plain(annot.clone()),
            plain(annot),
        ];
        dedup(&mut objs, 1, None);
        assert_eq!(objs.len(), 3);
    }

    #[test]
    fn keeps_pages_apart() {
        let page = Object::Dict(d(&[("Type", Object::Name(Name::from("Page")))]));
        let mut objs = vec![
            plain(Object::Dict(d(&[("K", Object::Array(vec![r(2), r(3)]))]))),
            plain(page.clone()),
            plain(page),
        ];
        dedup(&mut objs, 1, None);
        assert_eq!(objs.len(), 3);
    }

    #[test]
    fn keeps_untyped_kids_apart() {
        // Leaf pages without `/Type /Page`, as readers accept them.
        let page = Object::Dict(d(&[("Parent", r(1))]));
        let mut objs = vec![
            plain(Object::Dict(d(&[(
                "Kids",
                Object::Array(vec![r(2), r(3)]),
            )]))),
            plain(page.clone()),
            plain(page),
        ];
        dedup(&mut objs, 1, None);
        assert_eq!(objs.len(), 3);
    }

    #[test]
    fn recompresses_only_when_smaller() {
        let text = b"BT /F1 12 Tf (Hello) Tj ET\n".repeat(200);
        let mut dict = Dict::new();
        let mut budget = FlateBudget::for_document(text.len());
        let out = recompress(
            &mut dict,
            Cow::Borrowed(&text[..]),
            usize::MAX,
            9,
            true,
            &mut budget,
        );
        assert!(out.len() < text.len());
        assert_eq!(
            dict.get(b"Filter").and_then(Object::as_name),
            Some(&b"FlateDecode"[..])
        );

        let fast = miniz_oxide::deflate::compress_to_vec_zlib(&text, 1);
        let mut dict = d(&[("Filter", Object::Name(Name::from("FlateDecode")))]);
        let mut budget = FlateBudget::for_document(fast.len());
        let out = recompress(
            &mut dict,
            Cow::Borrowed(&fast[..]),
            usize::MAX,
            9,
            true,
            &mut budget,
        );
        assert!(out.len() < fast.len());
        // Kept byte for byte without `flate` (D93); unfiltered still encoded.
        let kept = recompress(
            &mut dict,
            Cow::Borrowed(&fast[..]),
            usize::MAX,
            9,
            false,
            &mut FlateBudget::none(),
        );
        assert!(matches!(kept, Cow::Borrowed(b) if b == &fast[..]));
        let mut plain = Dict::new();
        assert!(
            recompress(
                &mut plain,
                Cow::Borrowed(&text[..]),
                usize::MAX,
                9,
                false,
                &mut FlateBudget::none(),
            )
            .len()
                < text.len()
        );
        assert_eq!(crate::flate::inflate_capped(&out, usize::MAX).0, text);

        let mut dict = d(&[("Filter", Object::Name(Name::from("DCTDecode")))]);
        let jpeg = b"\xff\xd8 not really".to_vec();
        assert_eq!(
            recompress(
                &mut dict,
                Cow::Borrowed(&jpeg[..]),
                usize::MAX,
                9,
                true,
                &mut FlateBudget::for_document(jpeg.len()),
            ),
            &jpeg[..]
        );
    }
}
