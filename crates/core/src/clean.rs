//! Clean on save (#141, D142): page content streams sanitized and combined,
//! and resources nothing draws dropped.
//!
//! **Content.** Each page's content streams are parsed together, as readers
//! do, and written back as one stream. Operations readers skip are dropped:
//! unknown operators outside `BX`/`EX`, operators with too few operands or
//! operands of the wrong type, leftover operands, and closers nothing opened
//! (`Q`, `ET`, `EMC`, `EX`, a `BT` inside a text object). Too many operands
//! keep the last ones, as readers use them. What the content leaves open is
//! closed at its end. Redundant operations go too: `q Q` and `BT ET` with
//! nothing between, paths that set no clip and are ended with `n` or left
//! open at the end, and `Tf` where no text is shown in the font it sets
//! (followed through `q` and `Q`). A page whose
//! streams another page also uses, or one of whose streams can't be decoded,
//! is left as it is.
//!
//! **Resources.** The names each content stream uses (`Tf`, `Do`, `gs`,
//! `cs`/`CS`, a pattern in `scn`/`SCN`, `sh`, `BDC`/`DP` properties and an
//! inline image's colour space) are collected from pages, the form XObjects,
//! tiling patterns, soft masks and Type 3 fonts they draw, and annotation
//! appearances. Content without its own `/Resources` counts towards the
//! resources it inherits. `DefaultGray`, `DefaultRGB` and `DefaultCMYK`
//! colour spaces are always kept: they replace the device colour spaces
//! without being named. A resource dictionary, or a category dictionary
//! such as `/Font`, keeps only the names its users draw. One that is an
//! indirect object is changed in place, and only when every reference to it
//! in the file comes from a stream whose names were all read; otherwise it
//! is kept whole. Resources nobody refers to any more aren't written.

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::content::{self, MAX_FORM_DEPTH, Op};
use crate::document::Document;
use crate::object::{Dict, Name, ObjId, Object};
use crate::pagetree::Page;
use crate::work;

/// The resource categories pruned. Others (`/ProcSet` and unknown keys) are
/// kept as written.
const KEYS: [&[u8]; 7] = [
    b"Font",
    b"XObject",
    b"ExtGState",
    b"ColorSpace",
    b"Pattern",
    b"Shading",
    b"Properties",
];
const FONT: usize = 0;
const XOBJECT: usize = 1;
const GSTATE: usize = 2;
const COLORSPACE: usize = 3;
const PATTERN: usize = 4;
const SHADING: usize = 5;
const PROPERTIES: usize = 6;

/// What a clean save writes differently.
#[derive(Default)]
pub(crate) struct Plan {
    /// Replacement dictionaries and other plain objects, by object.
    pub(crate) objects: HashMap<ObjId, Object>,
    /// Replacement dictionaries of streams (forms, appearances, patterns
    /// with direct `/Resources`), by object.
    pub(crate) dicts: HashMap<ObjId, Dict>,
    /// New decoded content, by stream, and whether it must be written
    /// (sanitized, or combined from several streams) rather than only when
    /// it is smaller.
    pub(crate) content: HashMap<ObjId, (Vec<u8>, bool)>,
    /// Pages whose content was rewritten.
    pub(crate) pages: HashSet<ObjId>,
}

/// Names used per category; `unknown` when some content couldn't be read,
/// so every name must be kept.
#[derive(Default, Clone)]
struct Used {
    names: [BTreeSet<Vec<u8>>; 7],
    unknown: bool,
}

impl Used {
    fn add(&mut self, cat: usize, name: &[u8]) {
        if let Some(s) = self.names.get_mut(cat) {
            s.insert(name.to_vec());
        }
    }

    fn merge(&mut self, o: &Used) {
        self.unknown |= o.unknown;
        for (a, b) in self.names.iter_mut().zip(&o.names) {
            a.extend(b.iter().cloned());
        }
    }
}

/// Where a resource dictionary lives.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Loc {
    /// An indirect object.
    Ref(ObjId),
    /// Direct, as `/Resources` in this object's dictionary.
    In(ObjId),
}

/// Plan a clean save. `trim` rounds the rewritten content as D133 does.
/// `gray` converts the rewritten content's colours (D146).
#[inline(never)] // D195: out of line, cold on a first call
pub(crate) fn plan(doc: &Document, trim: Option<f64>, gray: bool) -> Plan {
    let mut plan = Plan::default();
    let Ok(pages) = doc.pages() else {
        return plan;
    };
    let mut c = Cleaner {
        doc,
        usage: HashMap::new(),
        holders: HashMap::new(),
        owners: Vec::new(),
        seen: HashSet::new(),
    };
    // Content streams per page and how many times each is used.
    let lists: Vec<Option<Vec<ObjId>>> = pages.iter().map(|p| content_ids(doc, p)).collect();
    let mut uses: HashMap<ObjId, usize> = HashMap::new();
    for id in lists.iter().flatten().flatten() {
        let n = uses.entry(*id).or_insert(0);
        *n = n.saturating_add(1);
    }
    for (page, ids) in pages.iter().zip(&lists) {
        // Each page and owner has its own work limit.
        doc.reset_work();
        doc.start_page(page.id);
        let ops = page_ops(doc, page, ids.as_deref(), &uses, trim, gray, &mut plan);
        let loc = page_loc(doc, page);
        c.seen.insert(page.id);
        let mut used = Used::default();
        match &ops {
            Some(ops) => c.scan(
                ops,
                res_of(doc, page.dict.get(b"Resources")),
                &mut used,
                0,
                &mut Vec::new(),
            ),
            None => used.unknown = true,
        }
        if let Some((loc, holder)) = loc {
            c.record(loc, holder, &used);
        }
        annotation_owners(doc, page, &mut c);
    }
    // Forms, patterns, soft masks and Type 3 fonts with their own resources,
    // found while scanning (and while scanning those).
    while let Some(id) = c.owners.pop() {
        doc.reset_work();
        doc.start_page(id);
        c.owner(id);
    }
    doc.reset_work();
    c.finish(&mut plan);
    plan
}

/// The objects of a page's content streams, in order; `None` when they
/// aren't all indirect streams.
fn content_ids(doc: &Document, page: &Page) -> Option<Vec<ObjId>> {
    let one = |o: &Object| match o {
        Object::Ref(id) if matches!(doc.get(*id), Ok(Object::Stream(_))) => Some(*id),
        _ => None,
    };
    match page.dict.get(b"Contents")? {
        Object::Array(a) => a.iter().map(one).collect(),
        Object::Ref(id) => match doc.get(*id).ok()? {
            Object::Stream(_) => Some(vec![*id]),
            Object::Array(a) => a.iter().map(one).collect(),
            _ => None,
        },
        _ => None,
    }
}

/// Decoded content of a stream; `None` for external data or a failed decode.
fn decode(doc: &Document, id: ObjId) -> Option<Vec<u8>> {
    let Ok(Object::Stream(s)) = doc.get(id) else {
        return None;
    };
    if s.dict.get(b"F").is_some_and(|f| !matches!(f, Object::Null)) {
        return None;
    }
    doc.decoded_whole(s).ok()
}

/// Content stream `id` parsed, to scan it; `None` when it can't be.
fn parsed(doc: &Document, id: ObjId) -> Option<Vec<Op>> {
    content::parse_charged(doc, &decode(doc, id)?).ok()
}

/// The page's content as operations, after sanitizing, with its rewrite
/// planned when the page's streams are its own. `None` when the content
/// can't all be read (its names are then unknown).
fn page_ops(
    doc: &Document,
    page: &Page,
    ids: Option<&[ObjId]>,
    uses: &HashMap<ObjId, usize>,
    trim: Option<f64>,
    gray: bool,
    plan: &mut Plan,
) -> Option<Vec<Op>> {
    let Some(ids) = ids else {
        // No content at all draws nothing; direct or odd contents are
        // unknown.
        return match page.dict.get(b"Contents") {
            None | Some(Object::Null) => Some(Vec::new()),
            _ => None,
        };
    };
    let mut data = Vec::new();
    let mut raw = 0usize;
    for id in ids {
        let d = decode(doc, *id)?;
        // Stream boundaries count as white space.
        if !data.is_empty() {
            data.push(b'\n');
        }
        data.extend_from_slice(&d);
        if let Ok(Object::Stream(s)) = doc.get(*id) {
            raw = raw.saturating_add(doc.raw(s).map(<[u8]>::len).unwrap_or(0));
        }
    }
    let (mut ops, fixed) = sanitize(content::parse(&data));
    let Some(first) = ids.first() else {
        return Some(ops);
    };
    let own = ids.iter().all(|id| uses.get(id).copied() == Some(1));
    if !own {
        return Some(ops);
    }
    if let Some(t) = trim {
        crate::vectors::trim_ops(doc, page, &mut ops, t);
    }
    // Gray content (D146) is written but not scanned: it names no resource
    // the original doesn't, and the streams may yet be written as they
    // were.
    let recolored = gray
        .then(|| {
            let mut w = ops.clone();
            let res = res_of(doc, page.dict.get(b"Resources"));
            crate::recolor::recolor_page(doc, &mut w, res).then_some(w)
        })
        .flatten();
    let fixed = fixed || recolored.is_some();
    let bytes = content::write(recolored.as_ref().unwrap_or(&ops));
    let combined = ids.len() > 1;
    if combined && !fixed {
        // Several streams become one only when that's smaller: Flate over
        // the whole page against the streams as stored, with a stream's
        // dictionary per extra stream.
        let packed = crate::flate::deflate_zlib(&bytes).len();
        let overhead = ids.len().saturating_sub(1).saturating_mul(40);
        if packed >= raw.saturating_add(overhead) {
            return Some(ops);
        }
    } else if !fixed && bytes.len() >= data.len() {
        return Some(ops);
    }
    plan.content.insert(*first, (bytes, fixed || combined));
    plan.pages.insert(page.id);
    if combined {
        let mut d = match doc.get(page.id) {
            Ok(Object::Dict(d)) => d.clone(),
            _ => return Some(ops),
        };
        d.insert(Name::from("Contents"), Object::Ref(*first));
        plan.objects.insert(page.id, Object::Dict(d));
    }
    Some(ops)
}

/// Where a page's resources live, and the object whose dictionary refers to
/// them (the page, or the page tree node it inherits them from).
fn page_loc(doc: &Document, page: &Page) -> Option<(Loc, ObjId)> {
    let mut id = page.id;
    for _ in 0..64 {
        let d = match doc.get(id).ok()? {
            Object::Dict(d) => d,
            _ => return None,
        };
        match d.get(b"Resources") {
            Some(Object::Ref(r)) => return Some((Loc::Ref(*r), id)),
            Some(Object::Dict(_)) => return Some((Loc::In(id), id)),
            Some(Object::Null) | None => {}
            Some(_) => return None,
        }
        id = d.get(b"Parent")?.as_ref_id()?;
    }
    None
}

/// The resource dictionary `o` (a `/Resources` value) names.
fn res_of<'a>(doc: &'a Document, o: Option<&'a Object>) -> Option<&'a Dict> {
    match doc.resolve(o?).ok()? {
        Object::Dict(d) => Some(d),
        _ => None,
    }
}

/// The dictionary of an object, stream or not.
fn dict_of(o: &Object) -> Option<&Dict> {
    match o {
        Object::Dict(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

/// Annotation appearance streams are owners of their own resources.
fn annotation_owners(doc: &Document, page: &Page, c: &mut Cleaner) {
    let Some(annots) = page.dict.get(b"Annots").and_then(|a| doc.resolve(a).ok()) else {
        return;
    };
    let Object::Array(annots) = annots else {
        return;
    };
    for a in annots {
        let Some(ap) = doc
            .resolve(a)
            .ok()
            .and_then(Object::as_dict)
            .and_then(|a| a.get(b"AP"))
            .and_then(|ap| doc.resolve(ap).ok())
            .and_then(Object::as_dict)
        else {
            continue;
        };
        for (_, v) in ap.iter() {
            match v {
                Object::Ref(id) if matches!(doc.get(*id), Ok(Object::Stream(_))) => c.push(*id),
                other => {
                    if let Some(states) = doc.resolve(other).ok().and_then(Object::as_dict) {
                        for (_, s) in states.iter() {
                            if let Object::Ref(id) = s {
                                c.push(*id);
                            }
                        }
                    }
                }
            }
        }
    }
}

struct Cleaner<'a> {
    doc: &'a Document,
    /// Names used per resource dictionary, over all its users.
    usage: HashMap<Loc, Used>,
    /// The objects whose dictionaries refer to each indirect resource
    /// dictionary as `/Resources`.
    holders: HashMap<ObjId, HashSet<ObjId>>,
    /// Owners still to scan.
    owners: Vec<ObjId>,
    /// Owners scanned or queued.
    seen: HashSet<ObjId>,
}

impl<'a> Cleaner<'a> {
    fn push(&mut self, id: ObjId) {
        if self.seen.insert(id) {
            self.owners.push(id);
        }
    }

    fn record(&mut self, loc: Loc, holder: ObjId, used: &Used) {
        let u = self.usage.entry(loc).or_default();
        u.merge(used);
        // Used without being named: they stand in for the device colour
        // spaces everywhere in the content.
        for n in [&b"DefaultGray"[..], b"DefaultRGB", b"DefaultCMYK"] {
            u.add(COLORSPACE, n);
        }
        if let Loc::Ref(r) = loc {
            self.holders.entry(r).or_default().insert(holder);
        }
    }

    /// Scan an object with its own `/Resources`: a form, a tiling pattern,
    /// an annotation appearance, or a Type 3 font.
    fn owner(&mut self, id: ObjId) {
        let doc = self.doc;
        let Ok(obj) = doc.get(id) else {
            return;
        };
        let Some(d) = dict_of(obj) else {
            return;
        };
        let loc = match d.get(b"Resources") {
            Some(Object::Ref(r)) => Loc::Ref(*r),
            Some(Object::Dict(_)) => Loc::In(id),
            _ => return,
        };
        let res = res_of(doc, d.get(b"Resources"));
        let mut used = Used::default();
        let mut stack = vec![id];
        if d.get(b"Type").and_then(Object::as_name) == Some(b"Font") {
            self.charprocs(d, res, &mut used, 0, &mut stack);
        } else {
            match parsed(doc, id) {
                Some(ops) => self.scan(&ops, res, &mut used, 0, &mut stack),
                None => used.unknown = true,
            }
        }
        self.record(loc, id, &used);
    }

    /// Scan a Type 3 font's glyph procedures.
    fn charprocs(
        &mut self,
        font: &Dict,
        res: Option<&'a Dict>,
        used: &mut Used,
        depth: usize,
        stack: &mut Vec<ObjId>,
    ) {
        let doc = self.doc;
        let Some(procs) = font
            .get(b"CharProcs")
            .and_then(|p| doc.resolve(p).ok())
            .and_then(Object::as_dict)
        else {
            return;
        };
        for (_, p) in procs.iter() {
            let Some(id) = p.as_ref_id() else {
                used.unknown = true;
                continue;
            };
            match parsed(doc, id) {
                Some(ops) => self.scan(&ops, res, used, depth.saturating_add(1), stack),
                None => used.unknown = true,
            }
        }
    }

    /// Something drawn from content using `res`: when it has its own
    /// resources it is an owner; otherwise its content uses `res`.
    fn child(
        &mut self,
        id: Option<ObjId>,
        res: Option<&'a Dict>,
        used: &mut Used,
        depth: usize,
        stack: &mut Vec<ObjId>,
    ) {
        let doc = self.doc;
        let Some(id) = id else {
            // A direct object can't be one of these with content.
            return;
        };
        let Ok(obj) = doc.get(id) else {
            return;
        };
        let Some(d) = dict_of(obj) else {
            return;
        };
        let is_font = d.get(b"Type").and_then(Object::as_name) == Some(b"Font");
        if is_font && d.get(b"Subtype").and_then(Object::as_name) != Some(b"Type3") {
            return;
        }
        // Only forms (soft masks included) and tiling patterns have content;
        // an image's data isn't parsed.
        let form = d.get(b"Subtype").and_then(Object::as_name) == Some(b"Form")
            || d.get(b"PatternType").and_then(Object::as_integer) == Some(1);
        if !is_font && !(form && matches!(obj, Object::Stream(_))) {
            return;
        }
        if d.get(b"Resources")
            .is_some_and(|r| !matches!(r, Object::Null))
        {
            self.push(id);
            return;
        }
        if depth >= MAX_FORM_DEPTH || stack.contains(&id) {
            used.unknown = true;
            return;
        }
        stack.push(id);
        if is_font {
            self.charprocs(d, res, used, depth, stack);
        } else {
            match parsed(doc, id) {
                Some(ops) => self.scan(&ops, res, used, depth.saturating_add(1), stack),
                None => used.unknown = true,
            }
        }
        stack.pop();
    }

    /// The entry `name` of category `cat` in `res`: its object id when
    /// indirect, and the object.
    fn lookup(
        &self,
        res: Option<&'a Dict>,
        cat: usize,
        name: &[u8],
    ) -> Option<(Option<ObjId>, &'a Object)> {
        let doc = self.doc;
        let key = KEYS.get(cat)?;
        let d = doc.resolve(res?.get(key)?).ok()?.as_dict()?;
        let v = d.get(name)?;
        let id = v.as_ref_id();
        Some((id, doc.resolve(v).ok()?))
    }

    fn scan(
        &mut self,
        ops: &[Op],
        res: Option<&'a Dict>,
        used: &mut Used,
        depth: usize,
        stack: &mut Vec<ObjId>,
    ) {
        let doc = self.doc;
        for op in ops {
            // Over the work limit: what's left is unread.
            if doc.spend(work::OP).is_err() {
                used.unknown = true;
                return;
            }
            let operands = op.operands();
            let name = |i: usize| operands.get(i).and_then(Object::as_name);
            match op.operator() {
                b"Tf" => {
                    if let Some(n) = name(0) {
                        used.add(FONT, n);
                        if let Some((id, _)) = self.lookup(res, FONT, n) {
                            self.child(id, res, used, depth, stack);
                        }
                    }
                }
                b"Do" => {
                    if let Some(n) = name(0) {
                        used.add(XOBJECT, n);
                        if let Some((id, _)) = self.lookup(res, XOBJECT, n) {
                            self.child(id, res, used, depth, stack);
                        }
                    }
                }
                b"gs" => {
                    if let Some(n) = name(0) {
                        used.add(GSTATE, n);
                        let mask = self
                            .lookup(res, GSTATE, n)
                            .and_then(|(_, g)| g.as_dict())
                            .and_then(|g| g.get(b"SMask"))
                            .and_then(|m| doc.resolve(m).ok())
                            .and_then(Object::as_dict)
                            .and_then(|m| m.get(b"G"))
                            .and_then(Object::as_ref_id);
                        if mask.is_some() {
                            self.child(mask, res, used, depth, stack);
                        }
                    }
                }
                b"cs" | b"CS" => {
                    if let Some(n) = name(0) {
                        used.add(COLORSPACE, n);
                    }
                }
                b"scn" | b"SCN" => {
                    if let Some(n) = operands.last().and_then(Object::as_name) {
                        used.add(PATTERN, n);
                        if let Some((id, p)) = self.lookup(res, PATTERN, n)
                            && dict_of(p)
                                .and_then(|p| p.get(b"PatternType"))
                                .and_then(Object::as_integer)
                                == Some(1)
                        {
                            self.child(id, res, used, depth, stack);
                        }
                    }
                }
                b"sh" => {
                    if let Some(n) = name(0) {
                        used.add(SHADING, n);
                    }
                }
                b"BDC" | b"DP" => {
                    if let Some(n) = name(1) {
                        used.add(PROPERTIES, n);
                    }
                }
                b"BI" => {
                    if let Op::InlineImage(img) = op {
                        for k in [&b"CS"[..], b"ColorSpace"] {
                            if let Some(v) = img.dict.get(k) {
                                names_in(v, &mut |n| used.add(COLORSPACE, n));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Prune what can be pruned into `plan`.
    fn finish(self, plan: &mut Plan) {
        let doc = self.doc;
        let refs = ref_counts(doc);
        // Usage of indirect resource dictionaries referred to only from
        // scanned objects; others keep everything.
        let known = |r: &ObjId, holders: &HashMap<ObjId, HashSet<ObjId>>| {
            let n = holders.get(r).map_or(0, HashSet::len);
            n > 0 && refs.get(r).copied() == Some(n)
        };
        // Category dictionaries that are indirect objects: their users'
        // names and the objects referring to them.
        let mut cats: HashMap<ObjId, (usize, Used, HashSet<ObjId>)> = HashMap::new();
        let mut locs: Vec<_> = self.usage.iter().collect();
        crate::sortkey::sort_by_key(&mut locs, |(l, _)| match l {
            Loc::Ref(id) => crate::sortkey::id_key(*id),
            // After every `Ref`: past the 48 bits of an id.
            Loc::In(id) => 2f64.powi(48) + crate::sortkey::id_key(*id),
        });
        for (loc, used) in locs {
            let (res, holder) = match loc {
                Loc::Ref(r) => {
                    let Some(d) = doc.get(*r).ok().and_then(Object::as_dict) else {
                        continue;
                    };
                    (d, *r)
                }
                Loc::In(o) => {
                    let Some(d) = doc
                        .get(*o)
                        .ok()
                        .and_then(dict_of)
                        .and_then(|d| d.get(b"Resources"))
                        .and_then(Object::as_dict)
                    else {
                        continue;
                    };
                    (d, *o)
                }
            };
            let mut used = used.clone();
            if let Loc::Ref(r) = loc
                && !known(r, &self.holders)
            {
                used.unknown = true;
            }
            let mut new = res.clone();
            let mut changed = false;
            for (cat, key) in KEYS.iter().enumerate() {
                match res.get(key) {
                    Some(Object::Ref(f)) => {
                        let e = cats
                            .entry(*f)
                            .or_insert_with(|| (cat, Used::default(), HashSet::new()));
                        if e.0 != cat {
                            e.1.unknown = true;
                        }
                        let mut u = Used {
                            unknown: used.unknown,
                            ..Used::default()
                        };
                        if let (Some(dst), Some(src)) = (u.names.get_mut(cat), used.names.get(cat))
                        {
                            *dst = src.clone();
                        }
                        e.1.merge(&u);
                        e.2.insert(holder);
                    }
                    Some(Object::Dict(d)) if !used.unknown => {
                        if let Some(p) = used.names.get(cat).and_then(|keep| prune(d, keep)) {
                            new.insert(Name::new(*key), Object::Dict(p));
                            changed = true;
                        }
                    }
                    _ => {}
                }
            }
            if changed {
                match loc {
                    Loc::Ref(r) => {
                        plan.objects.insert(*r, Object::Dict(new));
                    }
                    Loc::In(o) => set_resources(doc, plan, *o, new),
                }
            }
        }
        let mut cats: Vec<_> = cats.into_iter().collect();
        crate::sortkey::sort_by_key(&mut cats, |(id, _)| crate::sortkey::id_key(*id));
        for (f, (cat, used, holders)) in cats {
            if used.unknown || refs.get(&f).copied() != Some(holders.len()) {
                continue;
            }
            let Some(d) = doc.get(f).ok().and_then(Object::as_dict) else {
                continue;
            };
            if let Some(p) = used.names.get(cat).and_then(|keep| prune(d, keep)) {
                plan.objects.insert(f, Object::Dict(p));
            }
        }
    }
}

/// Every name in `o`, through arrays.
fn names_in(o: &Object, f: &mut dyn FnMut(&[u8])) {
    match o {
        Object::Name(n) => f(n.as_bytes()),
        Object::Array(a) => a.iter().for_each(|x| names_in(x, f)),
        _ => {}
    }
}

/// `d` with only the names in `keep`; `None` when nothing goes.
fn prune(d: &Dict, keep: &BTreeSet<Vec<u8>>) -> Option<Dict> {
    if d.iter().all(|(k, _)| keep.contains(k.as_bytes())) {
        return None;
    }
    let mut out = Dict::new();
    for (k, v) in d.iter() {
        if keep.contains(k.as_bytes()) {
            out.insert(k.clone(), v.clone());
        }
    }
    Some(out)
}

/// Replace the direct `/Resources` of object `o`.
fn set_resources(doc: &Document, plan: &mut Plan, o: ObjId, res: Dict) {
    match doc.get(o) {
        Ok(Object::Stream(s)) => {
            let d = plan.dicts.entry(o).or_insert_with(|| s.dict.clone());
            d.insert(Name::from("Resources"), Object::Dict(res));
        }
        Ok(Object::Dict(d)) => {
            let e = plan
                .objects
                .entry(o)
                .or_insert_with(|| Object::Dict(d.clone()));
            if let Object::Dict(d) = e {
                d.insert(Name::from("Resources"), Object::Dict(res));
            }
        }
        _ => {}
    }
}

/// How many times each object is referred to from objects a save writes
/// (those reachable from the trailer's `/Root` and `/Info`).
fn ref_counts(doc: &Document) -> HashMap<ObjId, usize> {
    let mut counts: HashMap<ObjId, usize> = HashMap::new();
    let mut seen: HashSet<ObjId> = HashSet::new();
    let mut queue: Vec<ObjId> = Vec::new();
    for k in [&b"Root"[..], b"Info"] {
        if let Some(id) = doc.trailer().get(k).and_then(Object::as_ref_id)
            && seen.insert(id)
        {
            queue.push(id);
        }
    }
    let mut refs = Vec::new();
    while let Some(id) = queue.pop() {
        let Ok(o) = doc.get(id) else {
            continue;
        };
        refs.clear();
        collect(o, &mut refs);
        for r in refs.drain(..) {
            let n = counts.entry(r).or_insert(0);
            *n = n.saturating_add(1);
            if seen.insert(r) {
                queue.push(r);
            }
        }
    }
    counts
}

fn collect(o: &Object, out: &mut Vec<ObjId>) {
    match o {
        Object::Ref(id) => out.push(*id),
        Object::Array(a) => a.iter().for_each(|x| collect(x, out)),
        Object::Dict(d) => d.iter().for_each(|(_, v)| collect(v, out)),
        Object::Stream(s) => s.dict.iter().for_each(|(_, v)| collect(v, out)),
        _ => {}
    }
}

// ---- sanitizing -------------------------------------------------------------

/// Operand kinds: `n` number, `N` name, `s` string, `a` array, `p` name or
/// dictionary.
fn signature(op: &[u8]) -> Option<&'static [u8]> {
    Some(match op {
        b"w" | b"J" | b"j" | b"M" | b"i" | b"Tc" | b"Tw" | b"Tz" | b"TL" | b"Tr" | b"Ts" | b"G"
        | b"g" => b"n",
        b"d" => b"an",
        b"ri" | b"gs" | b"CS" | b"cs" | b"sh" | b"Do" | b"MP" | b"BMC" => b"N",
        b"q" | b"Q" | b"h" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*"
        | b"n" | b"W" | b"W*" | b"BT" | b"ET" | b"T*" | b"EMC" | b"BX" | b"EX" => b"",
        b"cm" | b"c" | b"Tm" | b"d1" => b"nnnnnn",
        b"m" | b"l" | b"Td" | b"TD" | b"d0" => b"nn",
        b"v" | b"y" | b"re" | b"K" | b"k" => b"nnnn",
        b"RG" | b"rg" => b"nnn",
        b"Tf" => b"Nn",
        b"Tj" | b"'" => b"s",
        b"\"" => b"nns",
        b"TJ" => b"a",
        b"DP" | b"BDC" => b"Np",
        _ => return None,
    })
}

fn kind_ok(k: u8, o: &Object) -> bool {
    match k {
        b'n' => content::number(o).is_some(),
        b'N' => matches!(o, Object::Name(_)),
        b's' => matches!(o, Object::String(_)),
        b'a' => matches!(o, Object::Array(_)),
        b'p' => matches!(o, Object::Name(_) | Object::Dict(_)),
        _ => false,
    }
}

/// `sc`/`SC` take 1 to 4 numbers, `scn`/`SCN` 1 to 4 numbers or up to 4
/// numbers and a pattern name. Readers use the last operands: keep at most
/// four numbers (plus the name).
fn colour_operands(op: &[u8], operands: &[Object]) -> Option<Vec<Object>> {
    let named = matches!(op, b"scn" | b"SCN")
        && operands
            .last()
            .is_some_and(|o| matches!(o, Object::Name(_)));
    let nums = match named {
        true => operands.get(..operands.len().saturating_sub(1))?,
        false => operands,
    };
    let start = nums.len().saturating_sub(4);
    let nums = nums.get(start..)?;
    if nums.iter().any(|o| content::number(o).is_none()) || (nums.is_empty() && !named) {
        return None;
    }
    let mut out = nums.to_vec();
    if named {
        out.extend(operands.last().cloned());
    }
    Some(out)
}

fn is_path(op: &[u8]) -> bool {
    matches!(op, b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h")
}

/// Drop the path that starts at `start` in `out`; whatever else stands
/// inside it stays.
fn drop_path(out: &mut Vec<Op>, start: usize) {
    let mut end = start;
    for i in start..out.len() {
        if out.get(i).is_some_and(|o| !is_path(o.operator())) {
            out.swap(end, i);
            end = end.saturating_add(1);
        }
    }
    out.truncate(end);
}

/// Sanitize parsed content (see the module notes). Returns the operations
/// and whether anything readers would treat differently from the bytes
/// was fixed (as opposed to only made shorter).
pub(crate) fn sanitize(ops: Vec<Op>) -> (Vec<Op>, bool) {
    let mut out: Vec<Op> = Vec::with_capacity(ops.len());
    let mut fixed = false;
    let mut saves = 0usize;
    let mut marked = 0usize;
    let mut compat = 0usize;
    let mut text = false;
    // Where the current path began in `out`, and whether it sets a clip.
    let mut path: Option<usize> = None;
    let mut clip = false;
    for op in ops {
        let Op::Op { operator, operands } = op else {
            out.push(op);
            continue;
        };
        let operator: &[u8] = &operator;
        let operands = match operator {
            b"sc" | b"SC" | b"scn" | b"SCN" => match colour_operands(operator, &operands) {
                Some(o) => {
                    fixed |= o.len() != operands.len();
                    o
                }
                None => {
                    fixed = true;
                    continue;
                }
            },
            _ => match signature(operator) {
                Some(sig) => {
                    let Some(start) = operands.len().checked_sub(sig.len()) else {
                        fixed = true;
                        continue;
                    };
                    let tail = operands.get(start..).unwrap_or(&[]);
                    if !sig.iter().zip(tail).all(|(k, o)| kind_ok(*k, o)) {
                        fixed = true;
                        continue;
                    }
                    if start > 0 {
                        fixed = true;
                        tail.to_vec()
                    } else {
                        operands
                    }
                }
                None if compat > 0 && !operator.is_empty() => operands,
                None => {
                    // Unknown operator, leftover operands or a stray `]`.
                    fixed = true;
                    continue;
                }
            },
        };
        match operator {
            b"q" => saves = saves.saturating_add(1),
            b"Q" => {
                if saves == 0 {
                    fixed = true;
                    continue;
                }
                saves = saves.saturating_sub(1);
                if out.last().map(Op::operator) == Some(b"q") {
                    out.pop();
                    continue;
                }
            }
            b"BT" => {
                if text {
                    fixed = true;
                    continue;
                }
                text = true;
            }
            b"ET" => {
                if !text {
                    fixed = true;
                    continue;
                }
                text = false;
                if out.last().map(Op::operator) == Some(b"BT") {
                    out.pop();
                    continue;
                }
            }
            b"BMC" | b"BDC" => marked = marked.saturating_add(1),
            b"EMC" => {
                if marked == 0 {
                    fixed = true;
                    continue;
                }
                marked = marked.saturating_sub(1);
            }
            b"BX" => compat = compat.saturating_add(1),
            b"EX" => {
                if compat == 0 {
                    fixed = true;
                    continue;
                }
                compat = compat.saturating_sub(1);
            }
            _ => {}
        }
        if is_path(operator) {
            if path.is_none() {
                path = Some(out.len());
                clip = false;
            }
        } else if matches!(operator, b"W" | b"W*") {
            clip = true;
        } else if operator == b"n" {
            if !clip {
                // A path that is neither painted nor clips (or no path).
                if let Some(start) = path.take() {
                    drop_path(&mut out, start);
                }
                continue;
            }
            path = None;
        } else if content::paints(operator) {
            // Only painting ends a path: it stays open across anything else.
            path = None;
        }
        out.push(Op::new(operator, operands));
    }
    // A path left open paints nothing.
    if let Some(start) = path
        && !clip
    {
        drop_path(&mut out, start);
        fixed = true;
    }
    let close = content::closers(&out);
    fixed |= !close.is_empty() || compat > 0;
    out.extend(close);
    for _ in 0..compat {
        out.push(Op::new(b"EX", vec![]));
    }
    drop_unused_fonts(&mut out);
    // `q Q` and `BT ET` left empty by that, or opened only to be closed at
    // the end.
    let mut squeezed: Vec<Op> = Vec::with_capacity(out.len());
    for op in out {
        let pair = match op.operator() {
            b"Q" => Some(&b"q"[..]),
            b"ET" => Some(&b"BT"[..]),
            _ => None,
        };
        if pair.is_some() && squeezed.last().map(Op::operator) == pair {
            squeezed.pop();
            continue;
        }
        squeezed.push(op);
    }
    (squeezed, fixed)
}

/// Drop each `Tf` whose font no text is shown in: the font is part of the
/// graphics state, so it is followed through `q` and `Q` (not reset by
/// `BT` or `ET`). Its size only matters to text shown in it.
fn drop_unused_fonts(ops: &mut Vec<Op>) {
    let mut current: Option<usize> = None;
    let mut saved: Vec<Option<usize>> = Vec::new();
    let mut used = vec![false; ops.len()];
    let mut any = false;
    for (i, op) in ops.iter().enumerate() {
        match op.operator() {
            b"Tf" => {
                current = Some(i);
                any = true;
            }
            b"q" => saved.push(current),
            b"Q" => {
                if let Some(c) = saved.pop() {
                    current = c;
                }
            }
            b"Tj" | b"TJ" | b"'" | b"\"" => {
                if let Some(slot) = current.and_then(|c| used.get_mut(c)) {
                    *slot = true;
                }
            }
            _ => {}
        }
    }
    if !any {
        return;
    }
    let mut i = 0usize;
    ops.retain(|op| {
        let keep = op.operator() != b"Tf" || used.get(i).copied().unwrap_or(true);
        i = i.saturating_add(1);
        keep
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &str) -> (String, bool) {
        let (ops, fixed) = sanitize(content::parse(s.as_bytes()));
        let s = String::from_utf8(content::write(&ops)).unwrap_or_default();
        (s.split_whitespace().collect::<Vec<_>>().join(" "), fixed)
    }

    #[test]
    fn drops_what_readers_skip() {
        let (s, fixed) = run("1 0 0 RG foo 5 Tf 1 2 3 4 re f 9 1 0 0 1 0 0 cm (x) 7 Tj 3");
        assert!(fixed);
        assert!(
            !s.contains("foo") && !s.contains("Tf") && !s.ends_with(" 3"),
            "{s}"
        );
        assert!(s.contains("1 0 0 1 0 0 cm") && !s.contains("9 1 0"), "{s}");
        assert!(!s.contains("Tj"), "{s}");
    }

    #[test]
    fn balances_and_closes() {
        let (s, fixed) = run("Q q 1 w BT /F1 9 Tf (a) Tj ET ET /P BMC");
        assert!(fixed);
        let ops: Vec<_> = s.split_whitespace().collect();
        assert_eq!(ops.first(), Some(&"q"));
        assert_eq!(ops.iter().filter(|o| **o == "ET").count(), 1);
        assert!(s.ends_with("EMC Q"), "{s}");
    }

    #[test]
    fn redundant_go_without_a_fix() {
        let (s, fixed) = run("q Q BT ET 0 0 5 5 re n 0 0 9 9 re W n 1 g 0 0 1 1 re f");
        assert!(!fixed);
        assert!(!s.contains("5 5 re") && s.contains("9 9 re W n"), "{s}");
        assert!(!s.contains("BT"), "{s}");
    }

    #[test]
    fn fonts_no_text_uses_go() {
        let (s, fixed) = run(
            "BT /F2 10 Tf ET q BT /F1 9 Tf ET Q BT /F3 8 Tf ET q BT /F4 7 Tf ET Q BT (x) Tj ET",
        );
        assert!(!fixed);
        assert_eq!(s, "BT /F3 8 Tf ET BT (x) Tj ET");
    }

    #[test]
    fn unknown_kept_in_compat() {
        let (s, fixed) = run("BX 1 foo EX 2 bar");
        assert!(fixed);
        assert!(s.contains("1 foo") && !s.contains("bar"), "{s}");
    }

    #[test]
    fn colour_operands() {
        let (s, _) = run("9 1 0 0 1 k 1 2 3 4 5 sc 0.5 /P0 scn /P1 scn");
        assert!(s.contains("2 3 4 5 sc"), "{s}");
        assert!(s.contains("0.5 /P0 scn") && s.contains("/P1 scn"), "{s}");
        assert!(s.contains("1 0 0 1 k") && !s.contains("9 1"), "{s}");
    }
}
