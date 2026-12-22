//! `/ActualText` of structure elements (ISO 32000 §14.9.4, §14.7.4.4).
//!
//! A tagged page's marked-content sequences carry an `/MCID`; the page's
//! `/StructParents` key picks an array in the structure tree's
//! `/ParentTree` (§14.7.4.4) that names, per MCID, the structure element
//! the content belongs to. An element (or one of its ancestors) may carry
//! `/ActualText`, the text its content stands for: Word writes it for text
//! it drew as images or paths. The outermost element with one wins, since
//! it replaces everything beneath it.

use crate::document::Document;
use crate::object::{Dict, ObjId, Object};
use crate::pagetree::Page;

/// Most `/P` steps followed from an element to the root.
const MAX_UP: usize = 64;
/// Deepest `/Kids` descent into a number tree.
const MAX_DEPTH: usize = 32;

/// The structure `/ActualText` of one page's marked content.
#[derive(Default)]
pub(super) struct PageActual {
    /// MCID (ascending) to the index of its text in `texts`.
    by_mcid: Vec<(i64, usize)>,
    /// Each element's text, once.
    texts: Vec<String>,
}

impl PageActual {
    /// The group an MCID belongs to and its text.
    pub(super) fn get(&self, mcid: i64) -> Option<(usize, &str)> {
        let at = self.by_mcid.binary_search_by_key(&mcid, |e| e.0).ok()?;
        let i = self.by_mcid.get(at)?.1;
        Some((i, self.texts.get(i)?.as_str()))
    }
}

/// Which MCIDs of `page` fall under an element with `/ActualText`.
pub(super) fn page_actual(doc: &Document, page: &Page) -> PageActual {
    let mut out = PageActual::default();
    let Some(key) = page
        .dict
        .get(b"StructParents")
        .and_then(|o| doc.resolve(o).ok())
        .and_then(Object::as_integer)
    else {
        return out;
    };
    let Some(root) = doc
        .catalog()
        .ok()
        .and_then(|c| c.get(b"StructTreeRoot"))
        .and_then(|r| doc.resolve(r).ok())
        .and_then(Object::as_dict)
    else {
        return out;
    };
    let Some(tree) = root.get(b"ParentTree") else {
        return out;
    };
    let Some(entry) = lookup(doc, tree, key, 0) else {
        return out;
    };
    let Ok(Object::Array(elems)) = doc.resolve(&entry) else {
        return out;
    };
    // Element -> its outermost ancestor-or-self with text, memoised.
    let mut memo: Sorted<Option<usize>> = Vec::new();
    let mut group_of: Sorted<usize> = Vec::new();
    for (mcid, e) in elems.iter().enumerate() {
        let Object::Ref(id) = e else { continue };
        let Some(g) = outermost(doc, *id, &mut memo, &mut group_of, &mut out.texts) else {
            continue;
        };
        if let Ok(m) = i64::try_from(mcid) {
            out.by_mcid.push((m, g));
        }
    }
    out
}

/// Entries sorted by object id.
type Sorted<T> = Vec<(ObjId, T)>;

/// The group of the outermost element at or above `id` that has
/// `/ActualText`.
fn outermost(
    doc: &Document,
    id: ObjId,
    memo: &mut Sorted<Option<usize>>,
    groups: &mut Sorted<usize>,
    texts: &mut Vec<String>,
) -> Option<usize> {
    let mut path = Vec::new();
    let mut cur = Some(id);
    let mut found = None;
    while let Some(c) = cur {
        if path.len() >= MAX_UP {
            break;
        }
        if let Ok(at) = memo.binary_search_by_key(&c, |e| e.0) {
            found = memo.get(at).and_then(|e| e.1);
            break;
        }
        path.push(c);
        let Ok(Object::Dict(d)) = doc.get(c) else {
            break;
        };
        // An element has /S; the root doesn't (and has no text).
        if d.get(b"S").is_none() {
            break;
        }
        cur = d.get(b"P").and_then(Object::as_ref_id);
    }
    // Walk back down the path (leaf first in `path`): the last element
    // with text is the outermost.
    let mut best = found;
    for c in path.iter().rev() {
        if let Ok(Object::Dict(d)) = doc.get(*c)
            && let Some(t) = text_of(doc, d)
        {
            // Outermost wins: keep `best` once set above this element.
            if best.is_none() {
                best = match groups.binary_search_by_key(c, |e| e.0) {
                    Ok(at) => groups.get(at).map(|e| e.1),
                    Err(at) => {
                        let n = texts.len();
                        texts.push(t);
                        groups.insert(at, (*c, n));
                        Some(n)
                    }
                };
            }
        }
        if let Err(at) = memo.binary_search_by_key(c, |e| e.0) {
            memo.insert(at, (*c, best));
        }
    }
    best
}

fn text_of(doc: &Document, d: &Dict) -> Option<String> {
    match doc.resolve(d.get(b"ActualText")?).ok()? {
        Object::String(s) => Some(crate::fill::decode_text(&s.bytes)),
        _ => None,
    }
}

/// The value at `key` of a number tree (§7.9.7), by descending `/Kids`
/// whose `/Limits` hold it (all of them when `/Limits` is missing).
pub(crate) fn lookup(doc: &Document, node: &Object, key: i64, depth: usize) -> Option<Object> {
    let d = doc.resolve(node).ok()?.as_dict()?;
    if let Some(Object::Array(pairs)) = d.get(b"Nums").and_then(|o| doc.resolve(o).ok()) {
        for [k, v] in pairs.as_chunks::<2>().0 {
            if doc.resolve(k).ok().and_then(Object::as_integer) == Some(key) {
                return Some(v.clone());
            }
        }
    }
    if depth < MAX_DEPTH
        && let Some(Object::Array(kids)) = d.get(b"Kids").and_then(|o| doc.resolve(o).ok())
    {
        for kid in kids {
            let inside = doc
                .resolve(kid)
                .ok()
                .and_then(Object::as_dict)
                .and_then(|k| k.get(b"Limits"))
                .and_then(|l| doc.resolve(l).ok())
                .and_then(|l| match l {
                    Object::Array(a) => Some((
                        doc.resolve(a.first()?).ok()?.as_integer()?,
                        doc.resolve(a.get(1)?).ok()?.as_integer()?,
                    )),
                    _ => None,
                })
                .is_none_or(|(lo, hi)| (lo..=hi).contains(&key));
            if inside && let Some(v) = lookup(doc, kid, key, depth.saturating_add(1)) {
                return Some(v);
            }
        }
    }
    None
}
