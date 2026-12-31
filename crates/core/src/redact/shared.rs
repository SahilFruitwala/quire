//! Originals that resources dictionaries still name (D222, D223).
//!
//! A redaction gives the page (or a copied form) resources of its own,
//! without what it removed. Other dictionaries may still name the
//! originals: the `/Pages` node the page inherited from, another page, a
//! form. The writer saves what is reachable, so the original image, form,
//! font, shading or property list stayed in the file. Two kinds of entry go,
//! each only when no remaining content names it:
//!
//! - every entry of an `/XObject`, `/Properties`, `/Font`, `/Shading` or
//!   `/Pattern` dictionary that the redacted page used and that is still in
//!   the file, and every `/Pattern` entry of the page's new resources (D224);
//! - in any other resources dictionary in the file, an entry that points at
//!   an object the page no longer uses.
//!
//! Form fields are drawn with fonts `/AcroForm /DR` names (D225). A font
//! entry there also stays while a `/DA` anywhere names it, and goes only if
//! it points at an object the page no longer uses. With a `/DS` or `/RV` rich
//! text style anywhere, whose fonts are not read, they all stay.
//!
//! A pattern is named by content that paints with it, not by one that only
//! selects it, and its own content counts only then. A Type 3 font's glyphs
//! likewise count only when a `Tf`, a `/DA` or a graphics state sets it
//! (D226), so what only an unused font draws goes with it.
//!
//! When some content that could use a dictionary can't be read, it keeps
//! everything. That is counted in [`Unread`] (D234), for the report.

use std::collections::HashMap;

use crate::content::{MAX_FORM_DEPTH, parse};
use crate::document::Document;
use crate::error::Result;
use crate::merge::nav::name_tree;
use crate::object::{Dict, ObjId, Object, Stream};
use crate::pagetree::{Page, PageTree};
use crate::redact::prune::unseen_patterns;

/// The resource categories that can hold an original. The first
/// [`PRUNED`] are those redaction prunes on the page's own resources.
const CATEGORIES: [&[u8]; 6] = [
    b"XObject",
    b"Properties",
    b"Font",
    b"Shading",
    b"Pattern",
    b"ExtGState",
];
const PRUNED: usize = 5;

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

/// A category dictionary with entries that may go: each one's name, and
/// whether content that remains needs it ([`NEEDED`]) or content that
/// couldn't be read might ([`BLIND`]).
struct Shared {
    loc: Loc,
    entries: Vec<(Vec<u8>, u8)>,
}

const NEEDED: u8 = 1;
const BLIND: u8 = 2;

/// What redaction couldn't read while deciding what to keep (D234): the
/// objects, and how many entries naming removed originals stayed because
/// of them.
#[derive(Debug, Default)]
pub(crate) struct Unread {
    /// Sorted.
    pub(crate) objects: Vec<ObjId>,
    pub(crate) kept: usize,
}

impl Unread {
    pub(crate) fn object(&mut self, id: ObjId) {
        add(&mut self.objects, id);
    }

    fn merge(&mut self, other: Unread) {
        for id in other.objects {
            self.object(id);
        }
        self.kept = self.kept.saturating_add(other.kept);
    }
}

/// What [`used`] notes about the redacted page.
struct Listing {
    page: ObjId,
    /// The category dictionaries it uses that others could refer to.
    locs: Vec<Loc>,
    /// The objects its content draws or names, and its annotations draw.
    objects: Vec<ObjId>,
    /// Every `/Pattern` dictionary it uses, its own included.
    patterns: Vec<Loc>,
    /// Count every pattern its resources list, painted with or not.
    listed: bool,
    /// Its content names a property list.
    lists: bool,
}

/// Reads what content names, following what it draws.
struct Scan<'a> {
    doc: &'a Document,
    /// Sorted by `loc`.
    shared: Vec<Shared>,
    /// When set, only what the redacted page uses is being listed: soft
    /// masks, which redaction leaves as they are, and graphics states are
    /// not looked into.
    listing: Option<Listing>,
    /// Streams read: the object, the first resources its names resolve
    /// against and the page's.
    seen: Vec<(ObjId, Option<Loc>, Option<Loc>)>,
    /// Resources whose graphics states were read.
    sided: Vec<(Loc, Option<Loc>)>,
    /// Something couldn't be read and no dictionary can be pinned on it:
    /// nothing is removed.
    failed: bool,
    /// The font names the `/DA` strings in the file set, in order.
    appearance_fonts: Vec<Vec<u8>>,
    /// Some dictionary has a rich text style.
    styled: bool,
    /// What couldn't be read.
    unread: Unread,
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
            appearance_fonts: Vec::new(),
            styled: false,
            unread: Unread::default(),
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
        self.unread.object(id);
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

    /// The objects a resources entry points at: its value, the font,
    /// soft-mask group or shading a graphics state or pattern holds, and a
    /// font's program and `/ToUnicode`, which another font object may
    /// share (D235).
    fn held(&mut self, value: &'a Object) -> Vec<ObjId> {
        let mut out = Vec::new();
        let value = match value {
            Object::Ref(r) => {
                let (id, o) = self.follow(*r);
                out.push(id);
                o
            }
            o => o,
        };
        if let Object::Dict(d) = value {
            let font = match d.get(b"Font") {
                Some(Object::Array(a)) => a.first(),
                _ => None,
            };
            let doc = self.doc;
            let group = d
                .get(b"SMask")
                .and_then(|m| doc.resolve(m).ok())
                .and_then(Object::as_dict)
                .and_then(|m| m.get(b"G"));
            for o in [font, group, d.get(b"Shading")].into_iter().flatten() {
                out.extend(o.as_ref_id());
            }
            font_files(doc, d, &mut out);
            if let Some(Ok(Object::Dict(f))) = font.map(|f| doc.resolve(f)) {
                font_files(doc, f, &mut out);
            }
        }
        out
    }

    /// Content needs `name` (`None`: any name) from the `category`
    /// dictionary of `res`; `blind`: content that couldn't be read might.
    fn need(&mut self, res: &At<'a>, category: &[u8], name: Option<&[u8]>, blind: bool) {
        let Some(d) = self.sub(res, category) else {
            return;
        };
        if let Some(listing) = &mut self.listing {
            listing.lists |= category == CATEGORIES[1] && name.is_some();
            for (entry, value) in d.dict.iter() {
                if name.is_none_or(|n| n == entry.as_bytes()) {
                    for id in self.held(value) {
                        self.uses(id);
                    }
                }
            }
        }
        let Ok(i) = self.shared.binary_search_by(|s| s.loc.cmp(&d.loc)) else {
            return;
        };
        if let Some(s) = self.shared.get_mut(i) {
            let flag = if blind { BLIND } else { NEEDED };
            for (entry, needed) in &mut s.entries {
                if name.is_none_or(|n| n == entry.as_slice()) {
                    *needed |= flag;
                }
            }
        }
    }

    /// When listing: the redacted page uses object `id`.
    fn uses(&mut self, id: ObjId) {
        if let Some(listing) = &mut self.listing {
            add(&mut listing.objects, id);
        }
    }

    /// The entries `names` of the dictionary at `loc` may go.
    fn target(&mut self, loc: Loc, names: Vec<Vec<u8>>) {
        if names.is_empty() {
            return;
        }
        let i = match self.shared.binary_search_by(|s| s.loc.cmp(&loc)) {
            Ok(i) => i,
            Err(i) => {
                let entries = Vec::new();
                self.shared.insert(i, Shared { loc, entries });
                i
            }
        };
        if let Some(s) = self.shared.get_mut(i) {
            for name in names {
                if s.entries.iter().all(|e| e.0 != name) {
                    s.entries.push((name, 0));
                }
            }
        }
    }

    /// Note the dictionaries of `res` that something besides the redacted
    /// page could refer to. A dictionary written inside the page or inside a
    /// stream is that object's alone.
    fn list(&mut self, res: &At<'a>) {
        let Some(page) = self.listing.as_ref().map(|l| l.page) else {
            return;
        };
        for category in CATEGORIES.iter().take(PRUNED) {
            let Some(d) = self.sub(res, category) else {
                continue;
            };
            let own = !d.loc.1.is_empty()
                && (d.loc.0 == page || matches!(self.doc.get(d.loc.0), Ok(Object::Stream(_))));
            if let Some(listing) = &mut self.listing {
                if *category == CATEGORIES[4] {
                    add(&mut listing.patterns, d.loc.clone());
                }
                if !own {
                    add(&mut listing.locs, d.loc);
                }
            }
        }
    }

    /// Read content whose names resolve against `scope`, on a page with
    /// resources `page`. `data` is `None` when it can't be decoded: it then
    /// may need everything in scope, and draw any form there.
    fn content(
        &mut self,
        data: Option<Vec<u8>>,
        scope: &[At<'a>],
        page: Option<&At<'a>>,
        depth: usize,
    ) {
        let mut drawn: Vec<Vec<u8>> = Vec::new();
        let mut painted: Vec<Vec<u8>> = Vec::new();
        let mut fonts: Vec<Vec<u8>> = Vec::new();
        let readable = data.is_some();
        if let Some(data) = data {
            let ops = parse(&data);
            let dicts: Vec<&Dict> = scope.iter().map(|a| a.dict).collect();
            // Only the page's content, at depth 0, starts from the default
            // graphics state.
            let unseen = unseen_patterns(self.doc, &ops, &dicts, depth == 0);
            for (op, unseen) in ops.iter().zip(unseen) {
                // Selects a pattern nothing paints with.
                if unseen {
                    continue;
                }
                // `BDC` and `DP` name their list after the tag, `scn` its
                // pattern after the components.
                let (category, at) = match op.operator() {
                    b"Do" => (CATEGORIES[0], 0),
                    b"BDC" | b"DP" => (CATEGORIES[1], 1),
                    b"Tf" => (CATEGORIES[2], 0),
                    b"sh" => (CATEGORIES[3], 0),
                    b"sc" | b"scn" | b"SC" | b"SCN" => {
                        (CATEGORIES[4], op.operands().len().saturating_sub(1))
                    }
                    b"gs" => (CATEGORIES[5], 0),
                    _ => continue,
                };
                let Some(Object::Name(n)) = op.operands().get(at) else {
                    continue;
                };
                for res in scope {
                    self.need(res, category, Some(n.as_bytes()), false);
                }
                let named = if category == CATEGORIES[0] {
                    &mut drawn
                } else if category == CATEGORIES[2] {
                    &mut fonts
                } else if category == CATEGORIES[4] {
                    &mut painted
                } else {
                    continue;
                };
                add(named, n.as_bytes().to_vec());
            }
        } else {
            for res in scope {
                for category in CATEGORIES {
                    self.need(res, category, None, true);
                }
                self.names(res, b"XObject", &mut drawn);
                self.names(res, b"Font", &mut fonts);
            }
        }
        // Every pattern in scope may be painted with when the content can't
        // be read, and counts when all the page holds is being listed.
        if !readable || self.listing.as_ref().is_some_and(|l| l.listed) {
            for res in scope {
                self.need(res, CATEGORIES[4], None, !readable);
                self.names(res, CATEGORIES[4], &mut painted);
            }
        }
        for res in scope {
            self.beside(res, page, depth);
            self.patterns(res, &painted, scope, page, depth);
            self.glyphs(res, &fonts, scope, page, depth);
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

    /// Add to `out` every name in the `category` dictionary of `res`.
    fn names(&mut self, res: &At<'a>, category: &[u8], out: &mut Vec<Vec<u8>>) {
        if let Some(d) = self.sub(res, category) {
            for (n, _) in d.dict.iter() {
                add(out, n.as_bytes().to_vec());
            }
        }
    }

    /// Read the glyphs of the Type 3 fonts among `names` of `res`.
    fn glyphs(
        &mut self,
        res: &At<'a>,
        names: &[Vec<u8>],
        scope: &[At<'a>],
        page: Option<&At<'a>>,
        depth: usize,
    ) {
        let Some(fonts) = self.sub(res, b"Font") else {
            return;
        };
        for name in names {
            if let Some(font) = self.sub(&fonts, name) {
                self.type3(&font, scope, page, depth);
            }
        }
    }

    /// Read the patterns `names` of `res`: a tiling pattern's content, or
    /// the graphics state of a shading pattern.
    fn patterns(
        &mut self,
        res: &At<'a>,
        names: &[Vec<u8>],
        scope: &[At<'a>],
        page: Option<&At<'a>>,
        depth: usize,
    ) {
        let Some(patterns) = self.sub(res, CATEGORIES[4]) else {
            return;
        };
        for name in names {
            if let Some((id, s)) = patterns.dict.get(name).and_then(|p| self.stream(p)) {
                self.form(id, s, scope, page, depth.saturating_add(1));
            } else if let Some(shading) = self.sub(&patterns, name)
                && let Some(state) = self.sub(&shading, b"ExtGState")
            {
                self.state(&state, scope, page, depth);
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
        if depth > MAX_FORM_DEPTH {
            self.unread.object(id);
            self.failed = true;
            return;
        }
        if let Some(own) = &own {
            self.list(own);
        }
        let data = self.read(id, s);
        self.content(data, &scope, page, depth);
    }

    /// The decoded data of stream `id`, noting it when it can't be read.
    fn read(&mut self, id: ObjId, s: &Stream) -> Option<Vec<u8>> {
        let data = self.doc.decoded(s).ok();
        if data.is_none() {
            self.unread.object(id);
        }
        data
    }

    /// The content the graphics states of `res` hold, whether or not one is
    /// set: soft-mask groups and Type 3 glyphs.
    fn beside(&mut self, res: &At<'a>, page: Option<&At<'a>>, depth: usize) {
        let key = (res.loc.clone(), page.map(|p| p.loc.clone()));
        if self.listing.is_some() || !add(&mut self.sided, key) {
            return;
        }
        let drawer = std::slice::from_ref(res);
        if let Some(states) = self.sub(res, b"ExtGState") {
            for (name, _) in states.dict.iter() {
                if let Some(state) = self.sub(&states, name.as_bytes()) {
                    self.state(&state, drawer, page, depth);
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
        if data.is_none() {
            self.unread.object(page.id);
        }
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
            let Some(annot) = get(annot).and_then(Object::as_dict) else {
                continue;
            };
            let dict = |key: &[u8]| annot.get(key).and_then(get).and_then(Object::as_dict);
            // A button's icons, and the appearances: each a stream, or a
            // dictionary of one per state.
            let mut streams: Vec<&Object> = dict(b"MK")
                .into_iter()
                .flat_map(|mk| [&b"I"[..], b"RI", b"IX"].map(|k| mk.get(k)))
                .flatten()
                .collect();
            for (_, entry) in dict(b"AP").into_iter().flat_map(Dict::iter) {
                match get(entry) {
                    Some(Object::Dict(d)) => streams.extend(d.iter().map(|(_, o)| o)),
                    _ => streams.push(entry),
                }
            }
            for o in streams {
                if let Some((id, s)) = self.stream(o) {
                    self.uses(id);
                    self.form(id, s, res.as_slice(), res.as_ref(), 1);
                }
            }
        }
    }

    /// Read the template pages: pages named in the catalog that aren't in
    /// the page tree, but that a viewer can add to it (§12.7.7).
    fn templates(&mut self, tree: &PageTree, parents: &Parents) {
        let doc = self.doc;
        let Some(names) = doc
            .catalog()
            .ok()
            .and_then(|c| c.get(b"Names"))
            .and_then(|n| doc.resolve(n).ok())
            .and_then(Object::as_dict)
        else {
            return;
        };
        for key in [&b"Pages"[..], b"Templates"] {
            let Some(root) = names.get(key) else {
                continue;
            };
            for (_, page) in name_tree(doc, root) {
                let Some(id) = page.as_ref_id() else {
                    continue;
                };
                if tree.pages.iter().any(|p| p.id == id) {
                    continue;
                }
                if let (id, Object::Dict(dict)) = self.follow(id) {
                    let dict = dict.clone();
                    self.page(&Page { id, dict }, parents);
                }
            }
        }
    }

    /// Note the default appearances and rich text styles in `o`, without
    /// following references: each object is looked at on its own.
    fn styles(&mut self, o: &Object) {
        let dict = match o {
            Object::Array(a) => return a.iter().for_each(|o| self.styles(o)),
            Object::Dict(d) => d,
            Object::Stream(s) => &s.dict,
            _ => return,
        };
        let doc = self.doc;
        for (key, value) in dict.iter() {
            // Resources are named at will, `DA` too: only text counts.
            match (key.as_bytes(), doc.resolve(value).ok()) {
                (b"DA", Some(Object::String(da))) => {
                    for op in parse(&da.bytes) {
                        if op.operator() == b"Tf"
                            && let Some(Object::Name(n)) = op.operands().first()
                        {
                            add(&mut self.appearance_fonts, n.as_bytes().to_vec());
                        }
                    }
                }
                (b"DS" | b"RV", Some(Object::String(_))) => self.styled = true,
                (b"RV", Some(Object::Stream(_))) => self.styled = true,
                _ => self.styles(value),
            }
        }
    }

    /// Go through what the file keeps, from the trailer and the pages, by
    /// dictionaries alone (no content is read): returns those objects, notes
    /// their [`Scan::styles`], and makes targets of the entries of their
    /// resources dictionaries that point at one of `removed`, and with
    /// `lists`, of the property lists written in them (D235): such a list
    /// may be a copy of one the redaction took text keys from.
    fn reach(&mut self, tree: &PageTree, removed: &[ObjId], lists: bool) -> Parents {
        let doc = self.doc;
        let mut seen = Parents::new();
        let mut stack: Vec<ObjId> = tree.pages.iter().map(|p| p.id).collect();
        for (_, o) in doc.trailer().iter() {
            refs(o, &mut stack);
        }
        while let Some(id) = stack.pop() {
            if seen.insert(id, None).is_some() {
                continue;
            }
            // What can't be read isn't written either.
            let Ok(o) = doc.get(id) else {
                continue;
            };
            self.styles(o);
            let dict = match o {
                Object::Dict(d) => d,
                Object::Stream(s) => &s.dict,
                o => {
                    refs(o, &mut stack);
                    continue;
                }
            };
            let loc = (id, Vec::new());
            self.look(&At { loc, dict }, removed, lists, &mut stack);
        }
        seen
    }

    /// One dictionary of [`Scan::reach`]: its references, and the resources
    /// it or a dictionary inside it holds.
    fn look(&mut self, at: &At<'a>, removed: &[ObjId], lists: bool, stack: &mut Vec<ObjId>) {
        for (key, value) in at.dict.iter() {
            let key = key.as_bytes();
            if (lists || !removed.is_empty())
                && matches!(key, b"Resources" | b"DR")
                && let Some(res) = self.sub(at, key)
            {
                for category in CATEGORIES {
                    let Some(d) = self.sub(&res, category) else {
                        continue;
                    };
                    let mut names = Vec::new();
                    let inline = lists && category == CATEGORIES[1];
                    for (name, value) in d.dict.iter() {
                        let held = self.held(value);
                        if (inline && matches!(value, Object::Dict(_)))
                            || held.iter().any(|id| removed.binary_search(id).is_ok())
                        {
                            names.push(name.as_bytes().to_vec());
                        }
                    }
                    self.target(d.loc, names);
                }
            }
            match value {
                Object::Dict(dict) => {
                    let mut loc = at.loc.clone();
                    loc.1.extend_from_slice(key);
                    loc.1.push(0);
                    self.look(&At { loc, dict }, removed, lists, stack);
                }
                value => refs(value, stack),
            }
        }
    }

    /// The `/AcroForm /DR` fonts that stay whether or not content names them
    /// (D225): those a `/DA` sets, which fields may not have drawn with yet,
    /// and those the redaction has nothing to do with.
    fn field_fonts(&mut self, removed: &[ObjId]) {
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
            && let Some(fonts) = self.sub(&dr, b"Font")
        {
            let mut set = Vec::new();
            for (name, value) in fonts.dict.iter() {
                let name = name.as_bytes();
                let sets = self.styled
                    || self
                        .appearance_fonts
                        .binary_search_by(|n| n.as_slice().cmp(name))
                        .is_ok();
                if sets {
                    set.push(name.to_vec());
                }
                if sets
                    || self
                        .held(value)
                        .iter()
                        .all(|id| removed.binary_search(id).is_err())
                {
                    self.need(&dr, b"Font", Some(name), false);
                }
            }
            self.glyphs(&dr, &set, std::slice::from_ref(&dr), None, 0);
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

/// The program (`/FontFile`, `/FontFile2`, `/FontFile3`) and `/ToUnicode`
/// streams of `font`, and of its descendant.
fn font_files<'a>(doc: &'a Document, font: &'a Dict, out: &mut Vec<ObjId>) {
    fn get<'a>(doc: &'a Document, d: &'a Dict, k: &[u8]) -> Option<&'a Object> {
        d.get(k).and_then(|o| doc.resolve(o).ok())
    }
    let child = match get(doc, font, b"DescendantFonts") {
        Some(Object::Array(a)) => a.first().and_then(|o| doc.resolve(o).ok()),
        _ => None,
    };
    for f in [Some(font), child.and_then(Object::as_dict)]
        .into_iter()
        .flatten()
    {
        out.extend(f.get(b"ToUnicode").and_then(Object::as_ref_id));
        if let Some(Object::Dict(desc)) = get(doc, f, b"FontDescriptor") {
            for k in [&b"FontFile"[..], b"FontFile2", b"FontFile3"] {
                out.extend(desc.get(k).and_then(Object::as_ref_id));
            }
        }
    }
}

/// Every reference in a value.
fn refs(o: &Object, out: &mut Vec<ObjId>) {
    match o {
        Object::Ref(r) => out.push(*r),
        Object::Array(a) => a.iter().for_each(|o| refs(o, out)),
        Object::Dict(d) => d.iter().for_each(|(_, o)| refs(o, out)),
        _ => {}
    }
}

/// The keys of a [`Loc`].
fn keys(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    path.strip_suffix(&[0])
        .into_iter()
        .flat_map(|p| p.split(|b| *b == 0))
}

/// What page `page` holds and uses, itself or through the forms, patterns
/// and appearances it draws: call it before the page is rewritten, and give
/// the result to [`prune`] after.
pub(super) fn used(doc: &Document, page: ObjId) -> Result<Used> {
    walk(doc, page, true)
}

/// [`used`]; without `listed`, only the patterns content paints with count.
fn walk(doc: &Document, page: ObjId, listed: bool) -> Result<Used> {
    let tree = doc.page_tree()?;
    let _op = doc.operation();
    let mut scan = Scan::new(doc);
    scan.listing = Some(Listing {
        page,
        locs: Vec::new(),
        objects: Vec::new(),
        patterns: Vec::new(),
        listed,
        lists: false,
    });
    if let Some(p) = tree.pages.iter().find(|p| p.id == page) {
        scan.page(p, &parents(&tree));
    }
    let unread = std::mem::take(&mut scan.unread);
    let (locs, objects, patterns, lists) = scan
        .listing
        .map(|l| (l.locs, l.objects, l.patterns, l.lists))
        .unwrap_or_default();
    Ok(Used {
        page,
        locs,
        objects,
        patterns,
        lists,
        unread,
    })
}

/// What [`used`] found: the page, the shareable dictionaries, the objects
/// and the `/Pattern` dictionaries, each list in order, and what it
/// couldn't read.
pub(super) struct Used {
    page: ObjId,
    locs: Vec<Loc>,
    objects: Vec<ObjId>,
    patterns: Vec<Loc>,
    /// It named a property list.
    lists: bool,
    unread: Unread,
}

/// Remove the entries that name originals of the redacted page and that no
/// page, template, appearance, icon, form, pattern, soft mask or glyph that
/// remains needs. `before` is what [`used`] found before the rewrite.
/// What couldn't be read on the way is added to `unread`.
pub(super) fn prune(doc: &mut Document, before: Used, unread: &mut Unread) -> Result<()> {
    let redacted = before.page;
    unread.merge(before.unread);
    // The objects the page used and no longer does.
    let mut removed = before.objects;
    let mut after = walk(doc, redacted, false)?;
    unread.merge(std::mem::take(&mut after.unread));
    removed.retain(|id| after.objects.binary_search(id).is_err());
    let lists = before.lists;
    if !lists && removed.is_empty() && before.locs.is_empty() && after.patterns.is_empty() {
        return Ok(());
    }
    let tree = doc.page_tree()?;
    // Reading the other pages is no work of the redacted one: else redacting
    // page after page would count the square of their number.
    doc.settle();
    let shared = {
        let _op = doc.operation();
        let mut scan = Scan::new(doc);
        let reached = scan.reach(&tree, &removed, lists);
        // A dictionary only the redacted page used has left the file.
        // The page's new patterns go too when nothing paints with them.
        for loc in before.locs.into_iter().chain(after.patterns) {
            if !reached.contains_key(&loc.0) {
                continue;
            }
            let (id, path) = &loc;
            let mut dict = doc.get(*id)?.as_dict();
            for key in keys(path) {
                dict = dict.and_then(|d| d.get(key)).and_then(Object::as_dict);
            }
            let names = dict
                .into_iter()
                .flat_map(Dict::iter)
                .map(|(n, _)| n.as_bytes().to_vec())
                .collect();
            scan.target(loc, names);
        }
        // No entry to remove: no content needs reading.
        if scan.shared.is_empty() {
            unread.merge(scan.unread);
            return Ok(());
        }
        scan.field_fonts(&removed);
        let parents = parents(&tree);
        scan.templates(&tree, &parents);
        // From the redacted page on: it needs what is its own, and redacting
        // page after page finds the next user of a shared entry at once.
        let first = tree.pages.iter().position(|p| p.id == redacted);
        let first = first.unwrap_or(0);
        for page in tree.pages.iter().cycle().skip(first).take(tree.pages.len()) {
            // Stop once every entry is needed.
            let needed = |s: &Shared| s.entries.iter().all(|e| e.1 & NEEDED != 0);
            if scan.failed || scan.shared.iter().all(needed) {
                break;
            }
            scan.page(page, &parents);
        }
        // Entries that stay only because something couldn't be read.
        let failed = scan.failed;
        let kept = scan
            .shared
            .iter()
            .flat_map(|s| &s.entries)
            .filter(|e| {
                if failed {
                    e.1 & NEEDED == 0
                } else {
                    e.1 == BLIND
                }
            })
            .count();
        unread.merge(std::mem::take(&mut scan.unread));
        unread.kept = unread.kept.saturating_add(kept);
        if failed {
            return Ok(());
        }
        scan.shared
    };
    for Shared { loc, entries } in shared {
        if entries.iter().all(|e| e.1 != 0) {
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
                    .all(|(e, needed)| *needed != 0 || e.as_slice() != n.as_bytes())
            });
            doc.set(id, object);
        }
    }
    Ok(())
}
