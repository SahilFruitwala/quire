//! What the updates after a signature changed, comparing the signed
//! revision with the whole file place by place.
//!
//! Every key of every dictionary the trailer leads to is compared where it
//! is used, by the rule for that place. The rule is that any change, to the
//! value or to anything it leads to, is [`ChangeKind::Other`]; the places an
//! update is for, such as a field's value or a page's annotations, allow
//! their own kind. An object used in two places is judged in both, so a
//! mild use never excuses a change that shows through another.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::appended::Appended;
use super::form::{self, FF_READ_ONLY, FieldType, Form, Node};
use super::reach::{self, Referrers};
use super::rescan::{self, Scan};
use super::settled::Settled;
use super::{ChangeKind, appended, charge};
use crate::document::Document;
use crate::error::{Error, LimitKind, Result};
use crate::limits::Limits;
use crate::object::{Dict, ObjId, Object};
use crate::pagetree::PageTree;
use crate::xref::XrefEntry;

/// Annotations written in place (not by reference) compared on one page.
const MAX_DIRECT: usize = 1000;
/// Where XMP says when and by what a file was last written.
const XMP_STAMPS: [&[u8]; 6] = [
    b"xmp:ModifyDate=\"",
    b"<xmp:ModifyDate>",
    b"xmp:MetadataDate=\"",
    b"<xmp:MetadataDate>",
    b"pdf:Producer=\"",
    b"<pdf:Producer>",
];
/// Keys whose value is a real number (ISO 32000-2), where a writer may put 20
/// for 20.0, as Quire's does.
const REAL_KEYS: [&[u8]; 23] = [
    b"CA",
    b"ca",
    b"W",
    b"UserUnit",
    b"Dur",
    b"LW",
    b"ML",
    b"FL",
    b"SM",
    b"LL",
    b"LLE",
    b"LLO",
    b"ItalicAngle",
    b"Ascent",
    b"Descent",
    b"Leading",
    b"CapHeight",
    b"XHeight",
    b"StemV",
    b"StemH",
    b"AvgWidth",
    b"MaxWidth",
    b"MissingWidth",
];
/// Trailer keys that say how the file is put together.
const FILE_KEYS: [&[u8]; 13] = [
    // ISO/TS 32004: a MAC over the revision, new with every save.
    b"AuthCode",
    b"DocChecksum",
    b"Prev",
    b"Size",
    b"ID",
    b"XRefStm",
    b"Type",
    b"W",
    b"Index",
    b"Filter",
    b"DecodeParms",
    b"Length",
    b"DL",
];

static NULL: Object = Object::Null;

#[derive(Clone)]
pub(super) struct Changes {
    pub(super) kind: ChangeKind,
    /// Fields whose value changed or that are new.
    pub(super) fields: Vec<String>,
    /// Fields of the signed revision changed in any way, for locks.
    pub(super) touched: BTreeSet<String>,
    /// Nothing beyond what DocMDP level 1 permits: validation data and
    /// document timestamps that can't be seen.
    pub(super) ltv_only: bool,
}

impl Changes {
    pub(super) fn of(kind: ChangeKind) -> Self {
        Changes {
            kind,
            fields: Vec::new(),
            touched: BTreeSet::new(),
            ltv_only: true,
        }
    }
}

/// The fields of the whole file whose own signature is intact, by number;
/// `true` for a document timestamp.
pub(super) type Intact = BTreeMap<u32, bool>;

/// Compare `old` (the first `end` bytes) with `new`. `budget` is the number
/// of object visits left for the whole report.
pub(super) fn compare(
    old: &Document,
    new: &Document,
    end: usize,
    scan: &Scan,
    intact: &Intact,
    limits: &Limits,
    budget: &mut u64,
) -> Changes {
    if old.xref().reconstructed || new.xref().reconstructed {
        return Changes::of(ChangeKind::Unknown);
    }
    let _old_op = old.operation();
    // First: it also keeps what follows off objects that share their bytes.
    let Ok(Some(appended)) = appended::read(old, new, end, limits, budget) else {
        return Changes::of(ChangeKind::Unknown);
    };
    let mut cmp = Cmp {
        old,
        new,
        budget,
        out: Changes::of(ChangeKind::None),
        old_form: Rc::default(),
        new_form: Rc::default(),
        intact: intact.clone(),
        changed: BTreeSet::new(),
        deep: BTreeSet::new(),
        linked: BTreeSet::new(),
        shown: BTreeSet::new(),
        stamped: false,
        repainted: BTreeSet::new(),
        judged: BTreeSet::new(),
        compared: BTreeMap::new(),
        viewer: Viewer::default(),
    };
    match cmp.run(end, scan, &appended) {
        Ok(true) => cmp.out,
        _ => Changes::of(ChangeKind::Unknown),
    }
}

/// How far a place reads what it refers to.
#[derive(Clone, Copy)]
enum Reach {
    /// All of it, for what is drawn.
    Deep,
    /// Not on into pages, page tree nodes or the catalog, which are judged
    /// as such and which destinations and the like lead to, nor into a field
    /// or annotation that is only named.
    Linked,
}

/// What an update may do with a field or widget.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Right {
    /// Nothing.
    Sealed,
    /// Sign it.
    Sign,
    /// Fill it in.
    Fill,
}

/// What a viewer that makes appearances itself goes by, for widgets that
/// aren't signatures; `[without /AP, with]`.
#[derive(Default)]
struct Viewer {
    /// The form gained a `/DA` or `/DR` entries.
    new_defaults: bool,
    sealed: [bool; 2],
    /// Fillable ones with a value.
    filled: [bool; 2],
}

/// Values structurally equal: references equal the same reference, streams
/// by dictionary and raw data. One document's data is a prefix of the other's,
/// so stream data at the same place needs no comparing.
pub(super) fn same(od: &Document, a: &Object, nd: &Document, b: &Object) -> bool {
    same_value(od, a, nd, b, false)
}

/// [`same`], where with `real` an integer is the real number of its value: in
/// arrays, and under [`REAL_KEYS`]. Elsewhere a reader may ignore a real.
fn same_value(od: &Document, a: &Object, nd: &Document, b: &Object, real: bool) -> bool {
    if a == b {
        return true;
    }
    match (a, b) {
        (Object::Array(a), Object::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_value(od, a, nd, b, true))
        }
        (Object::Integer(i), Object::Real(r)) | (Object::Real(r), Object::Integer(i)) => {
            real && r.fract() == 0.0 && *r as i64 == *i
        }
        (Object::Dict(a), Object::Dict(b)) => same_dict(od, a, nd, b),
        (Object::Stream(a), Object::Stream(b)) => {
            same_dict(od, &a.dict, nd, &b.dict)
                && matches!((od.raw(a), nd.raw(b)), (Ok(a), Ok(b)) if a == b)
        }
        (Object::String(a), Object::String(b)) => a.bytes == b.bytes,
        (Object::Real(a), Object::Real(b)) => a.to_bits() == b.to_bits(),
        _ => false,
    }
}

/// Whether two dictionaries are the same; an absent key is null.
pub(super) fn same_dict(od: &Document, a: &Dict, nd: &Document, b: &Dict) -> bool {
    pairs(a, b)
        .into_iter()
        .all(|(key, (a, b))| same_value(od, a, nd, b, REAL_KEYS.contains(&key)))
}

/// Every key of either dictionary with its value in both.
fn pairs<'a>(a: &'a Dict, b: &'a Dict) -> BTreeMap<&'a [u8], (&'a Object, &'a Object)> {
    let mut out: BTreeMap<_, _> = a.iter().map(|(k, v)| (k.as_bytes(), (v, &NULL))).collect();
    for (k, v) in b.iter() {
        out.entry(k.as_bytes()).or_insert((&NULL, &NULL)).1 = v;
    }
    out
}

/// `xmp` without the text of the properties in [`XMP_STAMPS`]. No markup or
/// quote is left out, so two packets that agree this way differ in that text
/// alone.
fn unstamped(xmp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(xmp.len());
    let mut in_stamp = false;
    for &b in xmp {
        in_stamp &= !matches!(b, b'<' | b'>' | b'"');
        if !in_stamp {
            out.push(b);
            in_stamp = XMP_STAMPS.iter().any(|s| out.ends_with(s));
        }
    }
    out
}

/// How many values `o` holds, itself included.
fn values(o: &Object) -> usize {
    let add = |sum: usize, o: &Object| sum.saturating_add(values(o));
    match o {
        Object::Array(a) => a.iter().fold(1, add),
        Object::Dict(d) => d.iter().map(|(_, o)| o).fold(1, add),
        _ => 1,
    }
}

fn entry<'a>(d: &'a Dict, key: &[u8]) -> &'a Object {
    d.get(key).unwrap_or(&NULL)
}

/// The array `obj` is or refers to, or none.
fn array<'a>(doc: &'a Document, obj: &'a Object) -> Result<&'a [Object]> {
    Ok(match doc.resolve(obj)? {
        Object::Array(a) => a,
        _ => &[],
    })
}

fn is_name(doc: &Document, d: &Dict, key: &[u8], name: &[u8]) -> Result<bool> {
    Ok(doc.get_key(d, key)?.as_name() == Some(name))
}

/// The object `num` as `doc` has it now.
fn object(doc: &Document, num: u32) -> Result<&Object> {
    match doc.xref().get(num) {
        None | Some(XrefEntry::Free) => Ok(&NULL),
        _ => doc.get(ObjId::new(num, doc.generation(num).unwrap_or(0))),
    }
}

/// Whether the widget `num` can't be seen: it has no rectangle, or one
/// without area.
fn unseen(doc: &Document, num: u32) -> Result<bool> {
    let Some(d) = object(doc, num)?.as_dict() else {
        return Ok(true);
    };
    let rect = match doc.get_key(d, b"Rect")? {
        Object::Null => return Ok(true),
        Object::Array(a) if a.len() == 4 => a,
        _ => return Ok(false),
    };
    let mut at = [0.0f64; 4];
    for (to, from) in at.iter_mut().zip(rect) {
        *to = match doc.resolve(from)? {
            Object::Integer(i) => *i as f64,
            Object::Real(r) => *r,
            _ => return Ok(false),
        };
    }
    let [x0, y0, x1, y1] = at;
    Ok(x0 == x1 || y0 == y1)
}

struct Cmp<'a> {
    old: &'a Document,
    new: &'a Document,
    budget: &'a mut u64,
    out: Changes,
    old_form: Rc<Form>,
    new_form: Rc<Form>,
    /// Intact signature fields and their widgets; `true` for a document
    /// timestamp's.
    intact: Intact,
    /// Numbers of the signed revision whose value differs now.
    changed: BTreeSet<u32>,
    /// References to these are changes, by [`Reach`].
    deep: BTreeSet<u32>,
    linked: BTreeSet<u32>,
    /// The fields and annotations of the signed revision, judged as such.
    shown: BTreeSet<u32>,
    /// A document timestamp was added.
    stamped: bool,
    /// Names of fields whose appearance changed.
    repainted: BTreeSet<String>,
    /// Annotations compared, by number: pages may share them.
    judged: BTreeSet<u32>,
    /// Whether two values behind references differ, so that a pair many refer
    /// to is read once.
    compared: BTreeMap<(*const Object, *const Object), bool>,
    viewer: Viewer,
}

impl<'a> Cmp<'a> {
    fn note(&mut self, kind: ChangeKind) {
        self.out.kind = self.out.kind.max(kind);
    }

    /// A change of the `signatures` kind that DocMDP level 1 doesn't permit.
    fn beyond_ltv(&mut self) {
        self.note(ChangeKind::Signatures);
        self.out.ltv_only = false;
    }

    /// Count one object visit; false when the budget is spent.
    fn spend(&mut self) -> bool {
        self.charge(1)
    }

    /// Count `n` visits or array entries; false when the budget is spent.
    fn charge(&mut self, n: usize) -> bool {
        charge(self.budget, n)
    }

    /// Whether something written in `a`, of the signed revision, now leads
    /// elsewhere.
    fn leads(&self, a: &Object, reach: Reach) -> bool {
        let mut found = false;
        reach::walk(a, false, &mut |to, named| {
            found |= match reach {
                Reach::Deep => self.deep.contains(&to.num),
                Reach::Linked => {
                    self.linked.contains(&to.num) && !(named && self.shown.contains(&to.num))
                }
            };
        });
        found
    }

    /// Whether the value at one place differs, as written or behind it.
    fn altered(&self, a: &Object, b: &Object, reach: Reach) -> bool {
        !same(self.old, a, self.new, b) || self.leads(a, reach)
    }

    /// [`Cmp::altered`] for the value of the dictionary key `key`.
    fn altered_at(&self, key: &[u8], a: &Object, b: &Object, reach: Reach) -> bool {
        !same_value(self.old, a, self.new, b, REAL_KEYS.contains(&key)) || self.leads(a, reach)
    }

    /// Whether a list of fields differs. Its fields are judged as fields;
    /// anything else in it must stay as it is.
    fn list_altered(&mut self, a: &Object, b: &Object) -> Result<bool> {
        let (a, b) = (self.old.resolve(a)?, self.new.resolve(b)?);
        let pair = (std::ptr::from_ref(a), std::ptr::from_ref(b));
        if let Some(&known) = self.compared.get(&pair) {
            return Ok(known);
        }
        if !self.charge(values(a).saturating_add(values(b))) {
            return Err(Error::limit(LimitKind::ObjectCount, "too much to compare"));
        }
        let other = match a {
            Object::Array(items) => items.iter().any(|o| self.not_a_field_and_altered(o)),
            a => self.leads(a, Reach::Deep),
        };
        let altered = other || !same(self.old, a, self.new, b);
        self.compared.insert(pair, altered);
        Ok(altered)
    }

    fn not_a_field_and_altered(&self, o: &Object) -> bool {
        let field = o
            .as_ref_id()
            .is_some_and(|id| self.old_form.contains_key(&id.num));
        !field && self.leads(o, Reach::Deep)
    }

    /// `Ok(false)` when a limit stopped the comparison.
    fn run(&mut self, end: usize, scan: &Scan, appended: &Appended) -> Result<bool> {
        // The bytes after the signature must be a revision of their own: the
        // last `startxref` points into them.
        if appended.sections.is_empty() {
            self.note(ChangeKind::Other);
        }
        let old = self.old;
        let Some(referrers) = self.find_changed()? else {
            return Ok(false);
        };
        if !rescan::same_objects(scan, old, self.new, end, appended, self.budget)? {
            return Ok(false);
        }
        let pages = old.page_tree()?;
        // Pages found by searching aren't the ones `/Pages` leads to.
        if pages.recovered {
            return Ok(false);
        }
        let (Some(before), Some(after)) = (
            form::read(old, self.budget)?,
            form::read(self.new, self.budget)?,
        ) else {
            return Ok(false);
        };
        self.old_form = Rc::new(before);
        self.new_form = Rc::new(after);
        let mut ends = BTreeSet::new();
        for id in pages.nodes.iter().chain(old.xref().root().iter()) {
            // A missing page is no place of its own: nothing judges it.
            if old.get(*id)?.as_dict().is_some() {
                ends.insert(id.num);
            }
        }
        if !self.find_shown(&pages)? {
            return Ok(false);
        }
        let none = BTreeSet::new();
        self.deep = reach::reaching(&referrers, &self.changed, &none, &none);
        self.linked = reach::reaching(&referrers, &self.changed, &ends, &self.shown);
        if !self.spread_intact() {
            return Ok(false);
        }
        self.signatures_added()?;
        self.trailer()?;
        if !self.catalog()?
            || !self.pages(&pages)?
            || !self.annotations(&pages)?
            || !self.fields()?
        {
            return Ok(false);
        }
        self.field_values()?;
        Ok(true)
    }

    /// Fill [`Cmp::changed`] with the objects of the signed revision that
    /// differ now, freed ones included, and the numbers it refers to without
    /// defining that the update defines. Returns who refers to what; `None`
    /// also when the signed revision doesn't settle how an object reads.
    fn find_changed(&mut self) -> Result<Option<Referrers>> {
        let (old, new) = (self.old, self.new);
        let mut settled = Settled::new(old);
        // Every object, since one that didn't move can still read differently
        // with bytes after it.
        for (&num, &before) in &old.xref().entries {
            if before == XrefEntry::Free {
                continue;
            }
            if !self.spend() || !settled.object(before) {
                return Ok(None);
            }
            let after = new.xref().get(num).unwrap_or(XrefEntry::Free);
            let generation = |e: XrefEntry| match e {
                XrefEntry::InUse { generation, .. } => generation,
                _ => 0,
            };
            let a = old.get(ObjId::new(num, generation(before)))?;
            let b = object(new, num)?;
            let renumbered = after != XrefEntry::Free && generation(before) != generation(after);
            // A dictionary that became a stream, say, fits no rule.
            let retyped = *b != Object::Null
                && *a != Object::Null
                && std::mem::discriminant(a) != std::mem::discriminant(b);
            if renumbered || retyped {
                self.out.kind = ChangeKind::Other;
            }
            if renumbered || !same(old, a, new, b) {
                self.changed.insert(num);
            }
        }
        if !settled.apart() {
            return Ok(None);
        }
        let defined =
            |doc: &Document, num: u32| !matches!(doc.xref().get(num), None | Some(XrefEntry::Free));
        let mut referrers = Referrers::new();
        let mut dangling = BTreeSet::new();
        // A reference that meant what it said, and names another
        // generation's object now.
        let mut renamed = false;
        let mut check = |to: ObjId| {
            if !defined(old, to.num) {
                dangling.insert(to.num);
            }
            renamed |= new.generation(to.num).is_some_and(|g| g != to.generation)
                && old.generation(to.num).is_none_or(|g| g == to.generation);
        };
        for (_, value) in old.trailer().iter() {
            reach::refs(value, &mut check);
        }
        // Each was charged for above.
        for id in old.object_ids() {
            reach::walk(old.get(id)?, false, &mut |to, named| {
                check(to);
                referrers.entry(to.num).or_default().push((id.num, named));
            });
        }
        if renamed {
            return Ok(None);
        }
        for num in dangling {
            if defined(new, num) && *object(new, num)? != Object::Null {
                self.changed.insert(num);
            }
        }
        Ok(Some(referrers))
    }

    /// Fill [`Cmp::shown`]; false when the budget is spent.
    fn find_shown(&mut self, tree: &PageTree) -> Result<bool> {
        let old = self.old;
        self.shown = self.old_form.keys().copied().collect();
        // Pages may share a list.
        let mut read = BTreeSet::new();
        for page in &tree.pages {
            let Some(d) = old.get(page.id)?.as_dict() else {
                continue;
            };
            let annots = array(old, entry(d, b"Annots"))?;
            if read.insert(annots.as_ptr()) {
                if !self.charge(annots.len()) {
                    return Ok(false);
                }
                let ids = annots.iter().filter_map(Object::as_ref_id);
                self.shown.extend(ids.map(|id| id.num));
            }
        }
        Ok(true)
    }

    /// An intact field's widgets are intact with it.
    fn spread_intact(&mut self) -> bool {
        let mut stack: Vec<(u32, bool)> = self.intact.iter().map(|(n, t)| (*n, *t)).collect();
        while let Some((num, timestamp)) = stack.pop() {
            let Some(node) = self.new_form.get(&num) else {
                continue;
            };
            for kid in &node.kids {
                if let std::collections::btree_map::Entry::Vacant(e) = self.intact.entry(kid.num) {
                    e.insert(timestamp);
                    stack.push((kid.num, timestamp));
                }
            }
        }
        self.charge(self.intact.len())
    }

    /// Whether the update signed anything, and whether only with document
    /// timestamps that are intact and can't be seen.
    fn signatures_added(&mut self) -> Result<()> {
        for (num, node) in self.new_form.iter() {
            if !node.sig() {
                continue;
            }
            let added = match self.old_form.get(num) {
                None => true,
                Some(before) => !before.signed && node.signed,
            };
            if !added {
                continue;
            }
            let timestamp = self.intact.get(num) == Some(&true);
            self.stamped |= timestamp;
            self.out.ltv_only &= timestamp && unseen(self.new, *num)?;
        }
        Ok(())
    }

    fn trailer(&mut self) -> Result<()> {
        let (old, new) = (self.old, self.new);
        let (a, b) = (old.trailer(), new.trailer());
        for (key, (x, y)) in pairs(a, b) {
            match key {
                b"Root" if !same(old, x, new, y) => self.note(ChangeKind::Other),
                b"Root" => {}
                b"Info" if self.altered(x, y, Reach::Deep) => self.note(ChangeKind::Signatures),
                b"Info" => {}
                b"Encrypt" if self.altered(x, y, Reach::Deep) => self.note(ChangeKind::Other),
                _ if FILE_KEYS.contains(&key) => {}
                _ if self.altered(x, y, Reach::Linked) => self.note(ChangeKind::Other),
                _ => {}
            }
        }
        // Level 1 lets /Info say when and by what the file was last written.
        let before = old.get_key(a, b"Info")?;
        let after = new.get_key(b, b"Info")?;
        let empty = Dict::new();
        let as_dict = |o: &'a Object| match o {
            Object::Null => Some(None),
            o => o.as_dict().map(Some),
        };
        let only_stamp = match (as_dict(before), as_dict(after)) {
            (Some(x), Some(y)) => pairs(x.unwrap_or(&empty), y.unwrap_or(&empty))
                .into_iter()
                .all(|(k, (x, y))| {
                    matches!(k, b"ModDate" | b"Producer") || !self.altered(x, y, Reach::Deep)
                }),
            _ => !self.altered(before, after, Reach::Deep),
        };
        self.out.ltv_only &= only_stamp;
        Ok(())
    }

    /// The catalog and the form dictionary in it.
    fn catalog(&mut self) -> Result<bool> {
        let (old, new) = (self.old, self.new);
        let (a, b) = (old.catalog()?, new.catalog()?);
        // Something that is drawn or run as well fits no rule.
        if let Some(root) = old.xref().root()
            && matches!(old.get(root)?, Object::Stream(_))
            && self.changed.contains(&root.num)
        {
            self.note(ChangeKind::Other);
        }
        for (key, (x, y)) in pairs(a, b) {
            match key {
                b"AcroForm" => {}
                b"Pages" if !same(old, x, new, y) => self.note(ChangeKind::Other),
                b"Pages" => {}
                // Validation data needs both.
                b"DSS" | b"Extensions" => {
                    if self.altered(x, y, Reach::Deep) {
                        self.note(ChangeKind::Signatures);
                    }
                }
                // pyHanko declares 1.7 in an older file it adds validation
                // data to, which changes nothing a reader shows.
                b"Version" => {
                    if self.altered(x, y, Reach::Linked) {
                        let before = old.resolve(x)?.as_name();
                        if new.resolve(y)?.as_name() == Some(b"1.7")
                            && before.is_none_or(|v| v < b"1.7".as_slice())
                        {
                            self.note(ChangeKind::Signatures);
                        } else {
                            self.beyond_ltv();
                        }
                    }
                }
                b"Metadata" => {
                    if self.altered(x, y, Reach::Deep) {
                        self.metadata(old.resolve(x)?, new.resolve(y)?);
                    }
                }
                _ => {
                    let reach = match key {
                        b"OCProperties" => Reach::Deep,
                        _ => Reach::Linked,
                    };
                    if self.altered(x, y, reach) {
                        self.note(ChangeKind::Other);
                    }
                }
            }
        }
        self.acro_form(a, b)
    }

    /// `/Metadata` changed. As with `/Info`, DocMDP level 1 lets it say only
    /// when and by what the file was last written: pyHanko sets both with
    /// every update.
    fn metadata(&mut self, before: &Object, after: &Object) {
        let only_stamp = match (before, after) {
            (Object::Stream(a), Object::Stream(b)) => {
                pairs(&a.dict, &b.dict)
                    .into_iter()
                    .all(|(k, (x, y))| k == b"Length" || same(self.old, x, self.new, y))
                    && matches!(
                        (self.old.decoded(a), self.new.decoded(b)),
                        (Ok(a), Ok(b)) if unstamped(&a) == unstamped(&b)
                    )
            }
            _ => false,
        };
        if only_stamp {
            self.note(ChangeKind::Signatures);
        } else {
            self.beyond_ltv();
        }
    }

    fn acro_form(&mut self, a: &'a Dict, b: &'a Dict) -> Result<bool> {
        let (old, new) = (self.old, self.new);
        let before = old.get_key(a, b"AcroForm")?;
        let after = new.get_key(b, b"AcroForm")?;
        let dicts = matches!(
            (before, after),
            (Object::Dict(_) | Object::Null, Object::Dict(_))
        );
        if !dicts && self.altered(before, after, Reach::Deep) {
            self.note(ChangeKind::Other);
        }
        let empty = Dict::new();
        let x = before.as_dict().unwrap_or(&empty);
        let y = after.as_dict().unwrap_or(&empty);
        for (key, (u, v)) in pairs(x, y) {
            match key {
                b"Fields" | b"DR" => {}
                b"CO" => {
                    if self.list_altered(u, v)? {
                        self.note(ChangeKind::Other);
                    }
                }
                _ if !self.altered(u, v, Reach::Deep) => {}
                b"SigFlags" if self.stamped => self.note(ChangeKind::Signatures),
                b"SigFlags" => self.beyond_ltv(),
                b"NeedAppearances" => self.note(ChangeKind::FormFilling),
                // Signing libraries give a form that had none a default
                // appearance.
                b"DA" if *u == Object::Null => {
                    self.viewer.new_defaults = true;
                    self.beyond_ltv();
                }
                _ => self.note(ChangeKind::Other),
            }
        }
        if !self.field_list(entry(x, b"Fields"), entry(y, b"Fields"))? {
            return Ok(false);
        }
        self.resources(entry(x, b"DR"), entry(y, b"DR"))
    }

    /// Every old entry stays, in order; only signature fields are added.
    fn field_list(&mut self, before: &Object, after: &Object) -> Result<bool> {
        let (old, new) = (self.old, self.new);
        let before = array(old, before)?;
        let after = array(new, after)?;
        if !self.charge(before.len().saturating_add(after.len())) {
            return Ok(false);
        }
        let mut rest = after.iter();
        let mut added = Vec::new();
        for kept in before {
            let mut found = false;
            for entry in rest.by_ref() {
                if same(old, kept, new, entry) {
                    found = true;
                    break;
                }
                added.push(entry);
            }
            if !found || self.not_a_field_and_altered(kept) {
                self.note(ChangeKind::Other);
                return Ok(true);
            }
        }
        added.extend(rest);
        let mut seen = BTreeMap::new();
        for a in added {
            let new_signature = a.as_ref_id().is_some_and(|id| {
                !self.old_form.contains_key(&id.num) && self.all_signatures(id.num, &mut seen)
            });
            self.note(if new_signature {
                ChangeKind::Signatures
            } else {
                ChangeKind::Other
            });
        }
        Ok(true)
    }

    /// The new field `num` is a signature field that is intact itself or has
    /// kids, all of which count in turn; a cycle doesn't. `seen` holds what
    /// this and earlier calls entered, and whether they have left it again.
    fn all_signatures(&self, num: u32, seen: &mut BTreeMap<u32, bool>) -> bool {
        let mut stack = vec![(num, false)];
        while let Some((num, leaving)) = stack.pop() {
            if leaving {
                seen.insert(num, true);
                continue;
            }
            match seen.get(&num) {
                Some(true) => continue,
                Some(false) => return false,
                None => {}
            }
            match self.new_form.get(&num) {
                Some(n) if n.sig() && (self.intact.contains_key(&num) || !n.kids.is_empty()) => {
                    seen.insert(num, false);
                    stack.push((num, true));
                    stack.extend(n.kids.iter().map(|k| (k.num, false)));
                }
                _ => return false,
            }
        }
        true
    }

    /// `/DR` and its categories may gain entries; replacing or dropping one
    /// changes how existing fields look.
    fn resources(&mut self, before: &Object, after: &Object) -> Result<bool> {
        let (old, new) = (self.old, self.new);
        let a = old.resolve(before)?;
        let b = new.resolve(after)?;
        let (Object::Dict(x), Object::Dict(y)) = (a, b) else {
            match b {
                Object::Dict(_) if *a == Object::Null => self.new_resources(),
                _ if self.altered(a, b, Reach::Deep) => self.note(ChangeKind::Other),
                _ => {}
            }
            return Ok(true);
        };
        let mut read = BTreeSet::new();
        for (_, (u, v)) in pairs(x, y) {
            if *u == Object::Null {
                if *v != Object::Null {
                    self.new_resources();
                }
                continue;
            }
            let (u, v) = (old.resolve(u)?, new.resolve(v)?);
            // Categories may share what they refer to, and what a pair shows
            // was noted when it was first read.
            let pair = (std::ptr::from_ref(u), std::ptr::from_ref(v));
            if !read.insert(pair) {
                continue;
            }
            if !self.charge(values(u).saturating_add(values(v))) {
                return Ok(false);
            }
            let (Object::Dict(u), Object::Dict(v)) = (u, v) else {
                if self.altered(u, v, Reach::Deep) {
                    self.note(ChangeKind::Other);
                }
                continue;
            };
            for (_, (u, v)) in pairs(u, v) {
                if *u == Object::Null && *v != Object::Null {
                    self.new_resources();
                } else if self.altered(u, v, Reach::Deep) {
                    self.note(ChangeKind::Other);
                }
            }
        }
        Ok(true)
    }

    fn new_resources(&mut self) {
        self.viewer.new_defaults = true;
        self.beyond_ltv();
    }

    /// Every page tree node and page. Which pages there are stays, so the
    /// signed revision's tree is the one to walk.
    fn pages(&mut self, tree: &PageTree) -> Result<bool> {
        let (old, new) = (self.old, self.new);
        let nodes: BTreeSet<u32> = tree.branches.iter().map(|(id, _)| id.num).collect();
        for id in &tree.nodes {
            if !self.spend() {
                return Ok(false);
            }
            let a = old.get(*id)?;
            // Something that is drawn or run as well fits no rule.
            if !matches!(a, Object::Dict(_)) && self.changed.contains(&id.num) {
                self.note(ChangeKind::Other);
            }
            let Some(a) = a.as_dict() else {
                continue;
            };
            let Some(b) = object(new, id.num)?.as_dict() else {
                self.note(ChangeKind::Other);
                continue;
            };
            let node = nodes.contains(&id.num);
            for (key, (x, y)) in pairs(a, b) {
                let altered = match key {
                    b"Annots" if !node => false,
                    // What is inherited comes through here, so it must name
                    // a node, which is judged.
                    b"Parent" if x.as_ref_id().is_some_and(|p| nodes.contains(&p.num)) => {
                        !same(old, x, new, y)
                    }
                    b"Kids" if node => self.altered(x, y, Reach::Linked),
                    // Not drawn. Anything else on a node is inherited by
                    // pages, so it is read as a page's.
                    b"B" | b"AA" | b"Metadata" | b"PieceInfo" | b"PresSteps"
                    | b"SeparationInfo" | b"Trans"
                        if !node =>
                    {
                        self.altered(x, y, Reach::Linked)
                    }
                    _ => self.altered_at(key, x, y, Reach::Deep),
                };
                if altered {
                    self.note(ChangeKind::Other);
                }
            }
        }
        Ok(true)
    }

    /// Widgets of intact signature fields the update added.
    fn new_widgets(&self) -> BTreeSet<u32> {
        self.new_form
            .iter()
            .filter(|(num, node)| {
                node.sig() && self.intact.contains_key(num) && !self.old_form.contains_key(num)
            })
            .map(|(num, _)| *num)
            .collect()
    }

    /// Each page's annotation list, and the annotations on it.
    fn annotations(&mut self, tree: &PageTree) -> Result<bool> {
        let (old, new) = (self.old, self.new);
        let new_widgets = self.new_widgets();
        // Pages that share both lists, through whatever references, change
        // the same way.
        let mut compared = BTreeSet::new();
        for page in &tree.pages {
            if !self.spend() {
                return Ok(false);
            }
            let (Some(a), Some(b)) = (
                old.get(page.id)?.as_dict(),
                object(new, page.id.num)?.as_dict(),
            ) else {
                continue;
            };
            let a = old.resolve(entry(a, b"Annots"))?;
            let b = new.resolve(entry(b, b"Annots"))?;
            if !compared.insert((std::ptr::from_ref(a), std::ptr::from_ref(b))) {
                continue;
            }
            let (a, b): (&[Object], &[Object]) = match (a, b) {
                (Object::Array(a), Object::Array(b)) => (a, b),
                (Object::Array(a), Object::Null) => (a, &[]),
                (Object::Null, Object::Array(b)) => (&[], b),
                _ => {
                    if self.altered(a, b, Reach::Deep) {
                        self.note(ChangeKind::Other);
                    }
                    continue;
                }
            };
            if !self.charge(a.len().saturating_add(b.len())) {
                return Ok(false);
            }
            if a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(old, a, new, b)) {
                for entry in a {
                    self.listed(entry)?;
                }
                continue;
            }
            let direct = |l: &[Object]| l.iter().filter(|o| o.as_ref_id().is_none()).count();
            let (in_a, in_b) = (direct(a), direct(b));
            if in_a > MAX_DIRECT || in_b > MAX_DIRECT {
                self.note(ChangeKind::Other);
                continue;
            }
            // Each written in place is sought among the other list's, and
            // comparing a large one takes longer.
            let weight = a
                .iter()
                .filter(|o| o.as_ref_id().is_none())
                .fold(0usize, |sum, o| {
                    sum.saturating_add((values(o) / 16).saturating_add(1))
                });
            if !self.charge(weight.saturating_mul(in_b)) {
                return Ok(false);
            }
            let (kept_a, removed) = split(old, a, new, b);
            let (kept_b, added) = split(new, b, old, a);
            // Another order paints them differently.
            if kept_a.len() != kept_b.len()
                || kept_a
                    .iter()
                    .zip(&kept_b)
                    .any(|(a, b)| !same(old, a, new, b))
            {
                self.note(ChangeKind::Annotations);
            }
            for entry in kept_a {
                self.listed(entry)?;
            }
            for entry in added {
                let kind = match new.resolve(entry)? {
                    Object::Dict(d) if is_name(new, d, b"Subtype", b"Widget")? => {
                        if entry
                            .as_ref_id()
                            .is_some_and(|id| new_widgets.contains(&id.num))
                        {
                            ChangeKind::Signatures
                        } else {
                            ChangeKind::Other
                        }
                    }
                    Object::Dict(_) => ChangeKind::Annotations,
                    _ => ChangeKind::Other,
                };
                self.note(kind);
            }
            for entry in removed {
                let widget = match old.resolve(entry)?.as_dict() {
                    Some(d) => is_name(old, d, b"Subtype", b"Widget")?,
                    None => false,
                };
                self.note(if widget {
                    ChangeKind::Other
                } else {
                    ChangeKind::Annotations
                });
            }
        }
        Ok(true)
    }

    /// An entry the signed revision's annotation list had and still has.
    fn listed(&mut self, entry: &'a Object) -> Result<()> {
        let (a, b, field) = match entry.as_ref_id() {
            Some(id) => {
                if !self.judged.insert(id.num) {
                    return Ok(());
                }
                let field = self.old_form.contains_key(&id.num);
                (self.old.get(id)?, object(self.new, id.num)?, field)
            }
            None => (entry, entry, false),
        };
        let subtype = match a.as_dict() {
            Some(d) => self.old.get_key(d, b"Subtype")?.as_name(),
            None => None,
        };
        let widget = subtype == Some(b"Widget");
        // A field's widget is judged with the fields.
        if field && (widget || subtype.is_none()) {
            return Ok(());
        }
        match (a, b) {
            (Object::Dict(a), Object::Dict(b)) if widget => {
                self.widget(a, b, None)?;
            }
            (Object::Dict(x), Object::Dict(y)) => {
                if is_name(self.new, y, b"Subtype", b"Widget")? {
                    self.note(ChangeKind::Other);
                } else if pairs(x, y).into_iter().any(|(key, (x, y))| {
                    let reach = match key {
                        b"P" | b"Parent" | b"Popup" | b"IRT" | b"A" | b"AA" | b"PA" | b"Dest" => {
                            Reach::Linked
                        }
                        _ => Reach::Deep,
                    };
                    self.altered_at(key, x, y, reach)
                }) {
                    self.note(ChangeKind::Annotations);
                }
            }
            _ => {
                if self.altered(a, b, Reach::Deep) {
                    self.note(ChangeKind::Other);
                }
            }
        }
        Ok(())
    }

    fn right(&self, num: u32, node: &Node) -> Right {
        if !node.placed || node.kind == FieldType::None || node.frozen() {
            Right::Sealed
        } else if !node.sig() {
            Right::Fill
        } else if !node.signed
            && self.intact.contains_key(&num)
            && self.new_form.get(&num).is_some_and(|n| n.signed)
        {
            Right::Sign
        } else {
            Right::Sealed
        }
    }

    /// A field or widget dictionary; `num` is none for a widget the form
    /// doesn't list, which nothing allows to change.
    fn widget(&mut self, a: &'a Dict, b: &'a Dict, num: Option<u32>) -> Result<()> {
        let (old, new) = (self.old, self.new);
        let form = Rc::clone(&self.old_form);
        let node = num.and_then(|n| form.get(&n).map(|node| (n, node)));
        let right = node.map_or(Right::Sealed, |(n, node)| self.right(n, node));
        // Signing may lock fields, which viewers write into `/Ff`.
        let locked = node.is_some_and(|(n, node)| {
            self.new_form
                .get(&n)
                .is_some_and(|now| now.flags == node.flags | FF_READ_ONLY)
        });
        let choice = node.is_some_and(|(_, n)| n.kind == FieldType::Choice);
        for (key, (x, y)) in pairs(a, b) {
            let altered = match key {
                b"P" => !same(old, x, new, y),
                b"Parent" if node.is_some_and(|(_, n)| n.placed) => !same(old, x, new, y),
                // Charged for when the form was read; an unlisted widget's
                // is compared whole.
                b"Kids" if node.is_some() => self.list_altered(x, y)?,
                b"A" | b"AA" | b"Lock" | b"SV" => self.altered(x, y, Reach::Linked),
                // A signature, which refers back into the document.
                b"V" if right != Right::Fill && matches!(old.resolve(x)?, Object::Dict(_)) => {
                    self.altered(x, y, Reach::Linked)
                }
                _ => self.altered_at(key, x, y, Reach::Deep),
            };
            if !altered {
                continue;
            }
            if let Some((_, node)) = node {
                self.out.touched.insert(node.name.to_string());
                if matches!(key, b"AP" | b"AS") {
                    self.repainted.insert(node.name.to_string());
                }
            }
            let kind = match right {
                Right::Fill
                    if match key {
                        b"V" | b"RV" | b"I" | b"AP" | b"AS" | b"M" => true,
                        // List boxes scroll.
                        b"TI" => choice,
                        b"Ff" => locked,
                        _ => false,
                    } =>
                {
                    ChangeKind::FormFilling
                }
                Right::Sign if matches!(key, b"V" | b"AP" | b"AS" | b"M") => ChangeKind::Signatures,
                _ => ChangeKind::Other,
            };
            self.note(kind);
        }
        // What a viewer would draw it from.
        let signature =
            node.map_or_else(|| is_name(old, a, b"FT", b"Sig"), |(_, n)| Ok(n.sig()))?;
        if !signature && a.get(b"Rect").is_some() {
            let ap = usize::from(*old.get_key(a, b"AP")? != Object::Null);
            let seen = match right {
                Right::Fill => match node {
                    Some((_, n)) if n.signed => self.viewer.filled.get_mut(ap),
                    _ => None,
                },
                _ => self.viewer.sealed.get_mut(ap),
            };
            if let Some(seen) = seen {
                *seen = true;
            }
        }
        Ok(())
    }

    /// Every field and widget of the form, then what a viewer would now draw
    /// for itself.
    fn fields(&mut self) -> Result<bool> {
        let (old, new) = (self.old, self.new);
        let form = Rc::clone(&self.old_form);
        for &num in form.keys() {
            if !self.spend() {
                return Ok(false);
            }
            let a = object(old, num)?;
            if !matches!(a, Object::Dict(_)) && self.changed.contains(&num) {
                self.note(ChangeKind::Other);
            }
            match (a.as_dict(), object(new, num)?.as_dict()) {
                (Some(a), Some(b)) => self.widget(a, b, Some(num))?,
                _ => self.note(ChangeKind::Other),
            }
        }
        let needs = |doc: &Document| -> Result<bool> {
            let acro = doc.get_key(doc.catalog()?, b"AcroForm")?;
            Ok(match acro.as_dict() {
                Some(d) => *doc.get_key(d, b"NeedAppearances")? == Object::Bool(true),
                None => false,
            })
        };
        let (before, now) = (needs(old)?, needs(new)?);
        let [without, with] = self.viewer.sealed;
        let [filled_without, filled_with] = self.viewer.filled;
        // A read-only field then shows its value, not what was signed; new
        // defaults change what is drawn from a value.
        if now && !before && with {
            self.note(ChangeKind::Other);
        }
        if self.viewer.new_defaults {
            if without || (now && with) {
                self.note(ChangeKind::Other);
            } else if filled_without || (now && filled_with) {
                self.note(ChangeKind::FormFilling);
            }
        }
        Ok(true)
    }

    /// Fields whose value or appearance changed or that are new, by name.
    fn field_values(&mut self) -> Result<()> {
        let before: BTreeSet<u32> = self.old.locate_fields().iter().map(|f| f.id.num).collect();
        // Kids inherit one value, which is compared once.
        let mut compared = BTreeMap::new();
        let (old_form, new_form) = (Rc::clone(&self.old_form), Rc::clone(&self.new_form));
        let mut new_value = |a: &Node, b: &Node| -> Result<bool> {
            let key = (Rc::as_ptr(&a.value), Rc::as_ptr(&b.value));
            if let Some(&known) = compared.get(&key) {
                return Ok(known);
            }
            let reach = match self.old.resolve(&a.value)? {
                Object::Dict(_) => Reach::Linked,
                _ => Reach::Deep,
            };
            let new = self.altered(&a.value, &b.value, reach);
            compared.insert(key, new);
            Ok(new)
        };
        // A read-only field or push button shows what it inherits, so a new
        // value there changes it, though its own dictionary is as it was.
        let mut inherited = false;
        for (num, a) in old_form.iter() {
            if !a.sig()
                && a.frozen()
                && let Some(b) = new_form.get(num)
            {
                inherited |= new_value(a, b)?;
            }
        }
        let mut fields = Vec::new();
        let mut valued = Vec::new();
        for f in self.new.locate_fields().iter() {
            if !before.contains(&f.id.num) {
                fields.push(f.name.clone());
                continue;
            }
            let (Some(a), Some(b)) = (old_form.get(&f.id.num), new_form.get(&f.id.num)) else {
                continue;
            };
            if new_value(a, b)? {
                fields.push(f.name.clone());
                valued.push(a.name.to_string());
            } else if self.repainted.contains(&*a.name) {
                fields.push(f.name.clone());
            }
        }
        self.out.fields = fields;
        self.out.touched.extend(valued);
        if inherited {
            self.note(ChangeKind::Other);
        }
        Ok(())
    }
}

/// `list`'s entries split into those also in `other` and the rest, each
/// entry of `other` matching once.
fn split<'a>(
    doc: &Document,
    list: &'a [Object],
    other_doc: &Document,
    other: &[Object],
) -> (Vec<&'a Object>, Vec<&'a Object>) {
    let mut refs: BTreeMap<ObjId, usize> = BTreeMap::new();
    let mut direct: Vec<Option<&Object>> = Vec::new();
    for o in other {
        match o.as_ref_id() {
            Some(id) => {
                let n = refs.entry(id).or_default();
                *n = n.saturating_add(1);
            }
            None => direct.push(Some(o)),
        }
    }
    list.iter().partition(|o| match o.as_ref_id() {
        Some(id) => match refs.get_mut(&id) {
            Some(n) if *n > 0 => {
                *n = n.saturating_sub(1);
                true
            }
            _ => false,
        },
        None => direct
            .iter_mut()
            .find(|d| d.is_some_and(|d| same(doc, o, other_doc, d)))
            .is_some_and(|d| d.take().is_some()),
    })
}
