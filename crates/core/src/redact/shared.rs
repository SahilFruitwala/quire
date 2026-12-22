//! Originals that a redacted page's old resources still name (D222).
//!
//! A redaction gives the page (or a copied form) resources of its own,
//! without what it removed. The dictionary they came from may still be in
//! use: by the `/Pages` node the page inherited it from, by another page or
//! by a form. The writer saves what is reachable, so the original image,
//! form, font or property list stayed in the file. Here each `/XObject`,
//! `/Properties` and `/Font` dictionary the redacted page used, and that is
//! still referred to, loses the entries no remaining content names. When
//! some content that could use it can't be read, it keeps them all.

use std::collections::HashMap;

use crate::content::{MAX_FORM_DEPTH, parse};
use crate::document::Document;
use crate::error::Result;
use crate::object::{Dict, ObjId, Object, Stream};
use crate::pagetree::{Page, PageTree};

/// The resource categories pruned.
const CATEGORIES: [&[u8]; 3] = [b"XObject", b"Properties", b"Font"];

/// Where a dictionary is: the indirect object that holds it, and the keys
/// from there to it, each ended by a NUL, which no name holds (none: the
/// object is the dictionary).
type Loc = (ObjId, Vec<u8>);

/// Put `t` in the sorted list `v`: `false` when it is there already. These
/// lists are short, and a set costs WASM size (D6).
fn add<T: Ord>(v: &mut Vec<T>, t: T) -> bool {
    match v.binary_search(&t) {
        Ok(_) => false,
        Err(i) => {
            v.insert(i, t);
            true
        }
    }
}

/// A dictionary and where it is.
#[derive(Clone)]
struct At<'a> {
    loc: Loc,
    dict: &'a Dict,
}

/// A category dictionary the redacted page used: each entry's name, and
/// whether content that remains needs it.
struct Shared {
    loc: Loc,
    entries: Vec<(Vec<u8>, bool)>,
}

/// Reads what content names, following what it draws.
struct Scan<'a> {
    doc: &'a Document,
    /// Sorted by `loc`.
    shared: Vec<Shared>,
    /// When set, only the page and the category dictionaries it uses are
    /// being listed: patterns, soft masks and Type 3 fonts, which
    /// redaction leaves as they are, are not looked into.
    listing: Option<(ObjId, Vec<Loc>)>,
    /// Streams read: the object, the first resources its names resolve
    /// against and the page's.
    seen: Vec<(ObjId, Option<Loc>, Option<Loc>)>,
    /// Resources whose patterns, soft masks and Type 3 fonts were read.
    sided: Vec<(Loc, Option<Loc>)>,
    /// Something couldn't be read and no dictionary can be pinned on it:
    /// nothing is removed.
    failed: bool,
}

impl<'a> Scan<'a> {
    fn new(doc: &'a Document) -> Scan<'a> {
        Scan {
            doc,
            shared: Vec::new(),
            listing: None,
            seen: Vec::new(),
            sided: Vec::new(),
            failed: false,
        }
    }

    /// The object `id` leads to, and its number.
    fn follow(&mut self, mut id: ObjId) -> (ObjId, &'a Object) {
        let doc = self.doc;
        for _ in 0..MAX_FORM_DEPTH {
            match doc.get(id) {
                Ok(Object::Ref(next)) => id = *next,
                Ok(o) => return (id, o),
                Err(_) => break,
            }
        }
        self.failed = true;
        (id, &Object::Null)
    }

    /// The dictionary at `key` of `at`.
    fn sub(&mut self, at: &At<'a>, key: &[u8]) -> Option<At<'a>> {
        match at.dict.get(key)? {
            Object::Ref(r) => match self.follow(*r) {
                (id, Object::Dict(dict)) => Some(At {
                    loc: (id, Vec::new()),
                    dict,
                }),
                _ => None,
            },
            Object::Dict(dict) => {
                let mut loc = at.loc.clone();
                loc.1.extend_from_slice(key);
                loc.1.push(0);
                Some(At { loc, dict })
            }
            _ => None,
        }
    }

    fn stream(&mut self, o: &Object) -> Option<(ObjId, &'a Stream)> {
        match self.follow(o.as_ref_id()?) {
            (id, Object::Stream(s)) => Some((id, s)),
            _ => None,
        }
    }

    /// Content needs `name` (`None`: any name) from the `category`
    /// dictionary of `res`.
    fn need(&mut self, res: &At<'a>, category: &[u8], name: Option<&[u8]>) {
        let Some(d) = self.sub(res, category) else {
            return;
        };
        let Ok(i) = self.shared.binary_search_by(|s| s.loc.cmp(&d.loc)) else {
            return;
        };
        if let Some(s) = self.shared.get_mut(i) {
            for (entry, needed) in &mut s.entries {
                *needed |= name.is_none_or(|n| n == entry.as_slice());
            }
        }
    }

    /// Note the dictionaries of `res` that something besides the redacted
    /// page could refer to. A dictionary written inside the page or inside a
    /// stream is that object's alone.
    fn list(&mut self, res: &At<'a>) {
        let Some(page) = self.listing.as_ref().map(|l| l.0) else {
            return;
        };
        for category in CATEGORIES {
            let Some(d) = self.sub(res, category) else {
                continue;
            };
            let own = !d.loc.1.is_empty()
                && (d.loc.0 == page || matches!(self.doc.get(d.loc.0), Ok(Object::Stream(_))));
            if !own && let Some((_, locs)) = &mut self.listing {
                add(locs, d.loc);
            }
        }
    }

    /// Read content whose names resolve against `scope`, on a page with
    /// resources `page`. `data` is `None` when it can't be decoded: it then
    /// needs everything in scope, and may draw any form there.
    fn content(
        &mut self,
        data: Option<Vec<u8>>,
        scope: &[At<'a>],
        page: Option<&At<'a>>,
        depth: usize,
    ) {
        if depth > MAX_FORM_DEPTH {
            self.failed = true;
            return;
        }
        let mut drawn: Vec<Vec<u8>> = Vec::new();
        if let Some(data) = data {
            for op in parse(&data) {
                // `BDC` and `DP` name their list after the tag.
                let (category, at) = match op.operator() {
                    b"Do" => (CATEGORIES[0], 0),
                    b"BDC" | b"DP" => (CATEGORIES[1], 1),
                    b"Tf" => (CATEGORIES[2], 0),
                    _ => continue,
                };
                let Some(Object::Name(n)) = op.operands().get(at) else {
                    continue;
                };
                for res in scope {
                    self.need(res, category, Some(n.as_bytes()));
                }
                if category == CATEGORIES[0] {
                    add(&mut drawn, n.as_bytes().to_vec());
                }
            }
        } else {
            for res in scope {
                for category in CATEGORIES {
                    self.need(res, category, None);
                }
                if let Some(x) = self.sub(res, b"XObject") {
                    for (n, _) in x.dict.iter() {
                        add(&mut drawn, n.as_bytes().to_vec());
                    }
                }
            }
        }
        for res in scope {
            self.beside(res, page, depth);
            let Some(x) = self.sub(res, b"XObject") else {
                continue;
            };
            for name in &drawn {
                if let Some((id, s)) = x.dict.get(name).and_then(|o| self.stream(o))
                    && s.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Form")
                {
                    self.form(id, s, scope, page, depth.saturating_add(1));
                }
            }
        }
    }

    /// Read a form, appearance, pattern or glyph. Without `/Resources` of
    /// its own it uses those of what draws it (`drawer`) or, as older
    /// files expect, the page's (§7.8.3): it counts against both.
    fn form(
        &mut self,
        id: ObjId,
        s: &'a Stream,
        drawer: &[At<'a>],
        page: Option<&At<'a>>,
        depth: usize,
    ) {
        let holder = At {
            loc: (id, Vec::new()),
            dict: &s.dict,
        };
        let own = self.sub(&holder, b"Resources");
        let scope = match &own {
            Some(own) => vec![own.clone()],
            None => {
                let mut scope = drawer.to_vec();
                if let Some(p) = page
                    && scope.iter().all(|a| a.loc != p.loc)
                {
                    scope.push(p.clone());
                }
                scope
            }
        };
        let key = (
            id,
            scope.first().map(|a| a.loc.clone()),
            page.map(|p| p.loc.clone()),
        );
        if !add(&mut self.seen, key) {
            return;
        }
        if let Some(own) = &own {
            self.list(own);
        }
        let data = self.doc.decoded(s).ok();
        self.content(data, &scope, page, depth);
    }

    /// The content `res` holds that isn't drawn by `Do`: tiling patterns,
    /// soft-mask groups and Type 3 glyphs.
    fn beside(&mut self, res: &At<'a>, page: Option<&At<'a>>, depth: usize) {
        let key = (res.loc.clone(), page.map(|p| p.loc.clone()));
        if self.listing.is_some() || !add(&mut self.sided, key) {
            return;
        }
        let drawer = std::slice::from_ref(res);
        if let Some(patterns) = self.sub(res, b"Pattern") {
            for (name, p) in patterns.dict.iter() {
                if let Some((id, s)) = self.stream(p) {
                    self.form(id, s, drawer, page, depth.saturating_add(1));
                } else if let Some(shading) = self.sub(&patterns, name.as_bytes())
                    && let Some(state) = self.sub(&shading, b"ExtGState")
                {
                    self.state(&state, drawer, page, depth);
                }
            }
        }
        if let Some(states) = self.sub(res, b"ExtGState") {
            for (name, _) in states.dict.iter() {
                if let Some(state) = self.sub(&states, name.as_bytes()) {
                    self.state(&state, drawer, page, depth);
                }
            }
        }
        if let Some(fonts) = self.sub(res, b"Font") {
            for (name, _) in fonts.dict.iter() {
                if let Some(font) = self.sub(&fonts, name.as_bytes()) {
                    self.type3(&font, drawer, page, depth);
                }
            }
        }
    }

    /// What a graphics state dictionary draws: its soft mask's group, and
    /// the glyphs of a Type 3 font it sets.
    fn state(&mut self, state: &At<'a>, drawer: &[At<'a>], page: Option<&At<'a>>, depth: usize) {
        if let Some(mask) = self.sub(state, b"SMask")
            && let Some((id, s)) = mask.dict.get(b"G").and_then(|o| self.stream(o))
        {
            self.form(id, s, drawer, page, depth.saturating_add(1));
        }
        if let Some(Object::Array(font)) = state.dict.get(b"Font")
            && let Some(Object::Ref(id)) = font.first()
            && let (id, Object::Dict(dict)) = self.follow(*id)
        {
            let font = At {
                loc: (id, Vec::new()),
                dict,
            };
            self.type3(&font, drawer, page, depth);
        }
    }

    fn type3(&mut self, font: &At<'a>, drawer: &[At<'a>], page: Option<&At<'a>>, depth: usize) {
        if font.dict.get(b"Subtype").and_then(Object::as_name) != Some(b"Type3") {
            return;
        }
        let own = self.sub(font, b"Resources");
        let scope = own.as_ref().map_or(drawer, std::slice::from_ref);
        if let Some(procs) = self.sub(font, b"CharProcs") {
            for (_, p) in procs.dict.iter() {
                if let Some((id, s)) = self.stream(p) {
                    self.form(id, s, scope, page, depth.saturating_add(1));
                }
            }
        }
    }

    /// The resources of page `id`: its own, or the nearest ancestor's.
    fn page_resources(&mut self, id: ObjId, parents: &Parents) -> Option<At<'a>> {
        let mut at = id;
        // Bounded, as a `/Parent` chain can loop.
        for _ in 0..1024 {
            let dict = self.follow(at).1.as_dict();
            if let Some(dict) = dict
                && dict.get(b"Resources").is_some()
            {
                let holder = At {
                    loc: (at, Vec::new()),
                    dict,
                };
                return self.sub(&holder, b"Resources");
            }
            at = match parents.get(&at) {
                Some(node) => (*node)?,
                None => dict?.get(b"Parent")?.as_ref_id()?,
            };
        }
        None
    }

    /// Read a page's content and its annotations' appearances.
    fn page(&mut self, page: &Page, parents: &Parents) {
        let res = self.page_resources(page.id, parents);
        if let Some(res) = &res {
            self.list(res);
        }
        let data = self.doc.page_content(page).ok();
        self.content(data, res.as_slice(), res.as_ref(), 0);
        let doc = self.doc;
        let get = |o: &'a Object| doc.resolve(o).ok();
        let Some(Object::Array(annots)) = self
            .follow(page.id)
            .1
            .as_dict()
            .and_then(|d| d.get(b"Annots"))
            .and_then(get)
        else {
            return;
        };
        for annot in annots {
            let Some(ap) = get(annot)
                .and_then(Object::as_dict)
                .and_then(|a| a.get(b"AP"))
                .and_then(get)
                .and_then(Object::as_dict)
            else {
                continue;
            };
            for (_, entry) in ap.iter() {
                // A stream, or a dictionary of one per state.
                let states: Vec<&Object> = match get(entry) {
                    Some(Object::Dict(d)) => d.iter().map(|(_, o)| o).collect(),
                    _ => vec![entry],
                };
                for o in states {
                    if let Some((id, s)) = self.stream(o) {
                        self.form(id, s, res.as_slice(), res.as_ref(), 1);
                    }
                }
            }
        }
    }

    /// Form fields are drawn with fonts `/AcroForm /DR` names, which no
    /// content may name yet: it keeps them all.
    fn field_fonts(&mut self) {
        let Some(root) = self.doc.trailer().get(b"Root").and_then(Object::as_ref_id) else {
            return;
        };
        let (id, Object::Dict(dict)) = self.follow(root) else {
            return;
        };
        let catalog = At {
            loc: (id, Vec::new()),
            dict,
        };
        if let Some(form) = self.sub(&catalog, b"AcroForm")
            && let Some(dr) = self.sub(&form, b"DR")
        {
            self.need(&dr, b"Font", None);
        }
    }
}

/// Each kid of the page tree and its node. The value is optional to share
/// the map type `tags` already has.
type Parents = HashMap<ObjId, Option<ObjId>>;

fn parents(tree: &PageTree) -> Parents {
    tree.branches
        .iter()
        .flat_map(|(node, kids)| kids.iter().map(|k| (*k, Some(*node))))
        .collect()
}

/// The keys of a [`Loc`].
fn keys(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    path.strip_suffix(&[0])
        .into_iter()
        .flat_map(|p| p.split(|b| *b == 0))
}

/// The category dictionaries page `page` uses, itself or through the forms
/// and appearances it draws, that could be shared. Call it before the page
/// is rewritten, and give the result to [`prune`] after.
pub(super) fn used(doc: &Document, page: ObjId) -> Result<Used> {
    let tree = doc.page_tree()?;
    let Some(p) = tree.pages.iter().find(|p| p.id == page) else {
        return Ok(Used {
            page,
            locs: Vec::new(),
        });
    };
    let _op = doc.operation();
    let mut scan = Scan::new(doc);
    scan.listing = Some((page, Vec::new()));
    scan.page(p, &parents(&tree));
    let locs = scan.listing.map(|l| l.1).unwrap_or_default();
    Ok(Used { page, locs })
}

/// What [`used`] found: the page, and the dictionaries in order.
pub(super) struct Used {
    page: ObjId,
    locs: Vec<Loc>,
}

/// Whether any object refers to one that holds a dictionary of `locs`. One
/// that only the redacted page used is referred to no longer, and leaves
/// the file without the other pages being read.
fn referred(doc: &Document, locs: &[Loc]) -> bool {
    fn to(o: &Object, locs: &[Loc]) -> bool {
        match o {
            Object::Ref(r) => locs.binary_search_by_key(r, |l| l.0).is_ok(),
            Object::Array(a) => a.iter().any(|o| to(o, locs)),
            Object::Dict(d) => d.iter().any(|(_, o)| to(o, locs)),
            Object::Stream(s) => s.dict.iter().any(|(_, o)| to(o, locs)),
            _ => false,
        }
    }
    let _op = doc.operation();
    doc.object_ids()
        .into_iter()
        .any(|id| doc.get(id).map_or(true, |o| to(o, locs)))
}

/// Remove from each dictionary of `used` that is still referred to the
/// entries that no page, appearance, form, pattern, soft mask or glyph
/// that remains names.
pub(super) fn prune(doc: &mut Document, used: Used) -> Result<()> {
    let Used {
        page: redacted,
        locs,
    } = used;
    if locs.is_empty() || !referred(doc, &locs) {
        return Ok(());
    }
    let tree = doc.page_tree()?;
    let shared = {
        let _op = doc.operation();
        let mut scan = Scan::new(doc);
        for loc in locs {
            let (id, path) = &loc;
            let mut dict = match doc.get(*id)? {
                Object::Dict(d) => Some(d),
                Object::Stream(s) => Some(&s.dict),
                _ => None,
            };
            for key in keys(path) {
                dict = dict.and_then(|d| d.get(key)).and_then(Object::as_dict);
            }
            let entries: Vec<(Vec<u8>, bool)> = dict
                .into_iter()
                .flat_map(Dict::iter)
                .map(|(n, _)| (n.as_bytes().to_vec(), false))
                .collect();
            if !entries.is_empty() {
                // In the order of `locs`, which is sorted.
                scan.shared.push(Shared { loc, entries });
            }
        }
        scan.field_fonts();
        let parents = parents(&tree);
        // From the page after the redacted one, so redacting page after
        // page finds the next user of a shared entry at once.
        let next = tree.pages.iter().position(|p| p.id == redacted);
        let next = next.map_or(0, |i| i.saturating_add(1));
        for page in tree.pages.iter().cycle().skip(next).take(tree.pages.len()) {
            // Stop once every entry is needed.
            if scan.failed || scan.shared.iter().all(|s| s.entries.iter().all(|e| e.1)) {
                break;
            }
            scan.page(page, &parents);
        }
        if scan.failed {
            return Ok(());
        }
        scan.shared
    };
    for Shared { loc, entries } in shared {
        if entries.iter().all(|e| e.1) {
            continue;
        }
        let (id, path) = loc;
        let mut object = doc.get(id)?.clone();
        let mut dict = match &mut object {
            Object::Dict(d) => Some(d),
            Object::Stream(s) => Some(&mut s.dict),
            _ => None,
        };
        for key in keys(&path) {
            dict = match dict.and_then(|d| d.get_mut(key)) {
                Some(Object::Dict(d)) => Some(d),
                _ => None,
            };
        }
        if let Some(dict) = dict {
            dict.retain(|n| {
                entries
                    .iter()
                    .any(|(e, needed)| *needed && e.as_slice() == n.as_bytes())
            });
            doc.set(id, object);
        }
    }
    Ok(())
}
