//! What the updates after a signature changed, comparing the signed
//! revision with the whole file object by object.
//!
//! Every changed object must be explained by the role it had in the signed
//! revision: a form field, an annotation list, validation data and so on,
//! each with its own rule. Whatever no rule explains is
//! [`ChangeKind::Other`], which covers page content, resources and fonts.
//! Roles gained only in the later revision excuse nothing, so an update
//! can't relabel page content as an appearance.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::settled::Settled;
use super::{ChangeKind, appended, charge, fixed};
use crate::document::Document;
use crate::error::Result;
use crate::fill::decode_text;
use crate::limits::Limits;
use crate::object::{Dict, ObjId, Object};
use crate::xref::XrefEntry;

/// Field nodes read from one form, and `/Kids` entries under them.
const MAX_NODES: usize = 100_000;
/// Bytes in one field's full name.
const MAX_NAME: usize = 1024;
/// Annotations written in place (not by reference) compared on one page.
const MAX_DIRECT: usize = 1000;
/// `/Ff` bits: read-only, and a button that is a push button.
const FF_READ_ONLY: i64 = 1;
const FF_PUSH_BUTTON: i64 = 1 << 16;
/// Where XMP says when and by what a file was last written.
const XMP_STAMPS: [&[u8]; 6] = [
    b"xmp:ModifyDate=\"",
    b"<xmp:ModifyDate>",
    b"xmp:MetadataDate=\"",
    b"<xmp:MetadataDate>",
    b"pdf:Producer=\"",
    b"<pdf:Producer>",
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
    intact: &Intact,
    limits: &Limits,
    budget: &mut u64,
) -> Changes {
    if old.xref().reconstructed || new.xref().reconstructed {
        return Changes::of(ChangeKind::Unknown);
    }
    let _old_op = old.operation();
    // First: it also keeps what follows off objects that share their bytes.
    if !matches!(appended::doubtful(old, new, end, limits, budget), Ok(false)) {
        return Changes::of(ChangeKind::Unknown);
    }
    let mut cmp = Cmp {
        old,
        new,
        budget,
        out: Changes::of(ChangeKind::None),
        old_form: Form::default(),
        new_form: Form::default(),
        intact: intact.clone(),
        changed: BTreeSet::new(),
        referrers: BTreeMap::new(),
        roles: BTreeMap::new(),
        fixed: BTreeSet::new(),
        stamped: false,
        repainted: BTreeSet::new(),
        owners_seen: BTreeSet::new(),
    };
    match cmp.run(end) {
        Ok(true) => cmp.out,
        _ => Changes::of(ChangeKind::Unknown),
    }
}

/// Whose appearance or value an object is, which decides what changing it
/// means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Owner {
    /// A signed or untouched signature field.
    Sealed,
    /// A signature field signed by a later update.
    Signing,
    Form,
    Annot,
}

impl Owner {
    fn verdict(self) -> ChangeKind {
        match self {
            Owner::Sealed => ChangeKind::Other,
            Owner::Signing => ChangeKind::Signatures,
            Owner::Form => ChangeKind::FormFilling,
            Owner::Annot => ChangeKind::Annotations,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Role {
    Catalog,
    AcroForm,
    /// An indirect `/Fields` array.
    Fields,
    /// `/DR` and its category dictionaries.
    Resources,
    /// A font or other entry of `/DR`.
    Resource,
    /// A field or widget of the form.
    Field,
    Annot,
    /// A widget on a page that the form doesn't list.
    Widget,
    Page,
    Annots,
    Value(Owner),
    Appearance(Owner),
    Dss,
    Metadata,
    Info,
}

/// A node's `/FT`, its own or inherited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldType {
    /// Not a form field.
    None,
    Button,
    Choice,
    Signature,
    Text,
}

/// A field or widget under `/AcroForm /Fields`.
struct Node {
    name: Rc<str>,
    kind: FieldType,
    signed: bool,
    /// `/Ff`, inherited.
    flags: i64,
    /// `/V` as written, inherited.
    value: Rc<Object>,
    kids: Vec<ObjId>,
}

impl Node {
    fn sig(&self) -> bool {
        self.kind == FieldType::Signature
    }

    /// Read-only or a push button: nothing about it is a user's to fill in.
    fn frozen(&self) -> bool {
        self.flags & FF_READ_ONLY != 0
            || (self.kind == FieldType::Button && self.flags & FF_PUSH_BUTTON != 0)
    }
}

#[derive(Default)]
struct Form {
    nodes: BTreeMap<u32, Node>,
}

/// What a field node takes from its parents.
#[derive(Clone)]
struct Inherited {
    name: Rc<str>,
    kind: FieldType,
    flags: i64,
    value: Rc<Object>,
}

/// Whether the widget `num` can't be seen: it has no rectangle, or one
/// without area.
fn unseen(doc: &Document, num: u32) -> Result<bool> {
    let id = ObjId::new(num, doc.generation(num).unwrap_or(0));
    let Some(d) = doc.get(id)?.as_dict() else {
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

/// Values structurally equal: references equal the same reference, streams
/// by dictionary and raw data. One document's data is a prefix of the other's,
/// so stream data at the same place needs no comparing.
pub(super) fn same(od: &Document, a: &Object, nd: &Document, b: &Object) -> bool {
    if a == b {
        return true;
    }
    match (a, b) {
        (Object::Array(a), Object::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(od, a, nd, b))
        }
        (Object::Dict(a), Object::Dict(b)) => differing(od, a, nd, b).is_empty(),
        (Object::Stream(a), Object::Stream(b)) => {
            differing(od, &a.dict, nd, &b.dict).is_empty()
                && matches!((od.raw(a), nd.raw(b)), (Ok(a), Ok(b)) if a == b)
        }
        (Object::String(a), Object::String(b)) => a.bytes == b.bytes,
        (Object::Real(a), Object::Real(b)) => a.to_bits() == b.to_bits(),
        _ => false,
    }
}

/// Whether two signature dictionaries are the same.
pub(super) fn same_dict(od: &Document, a: &Dict, nd: &Document, b: &Dict) -> bool {
    differing(od, a, nd, b).is_empty()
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

/// The keys whose values differ; an absent key is null.
fn differing<'a>(od: &Document, a: &'a Dict, nd: &Document, b: &'a Dict) -> Vec<&'a [u8]> {
    let mut a_map: BTreeMap<&[u8], &Object> = a.iter().map(|(k, v)| (k.as_bytes(), v)).collect();
    let mut out = Vec::new();
    for (k, v) in b.iter() {
        let before = a_map.remove(k.as_bytes()).unwrap_or(&NULL);
        if !same(od, before, nd, v) {
            out.push(k.as_bytes());
        }
    }
    out.extend(
        a_map
            .into_iter()
            .filter(|(_, v)| **v != Object::Null)
            .map(|(k, _)| k),
    );
    out
}

/// Call `f` for every reference written in `obj`.
pub(super) fn refs(obj: &Object, f: &mut impl FnMut(ObjId)) {
    match obj {
        Object::Ref(id) => f(*id),
        Object::Array(a) => a.iter().for_each(|o| refs(o, f)),
        Object::Dict(d) => d.iter().for_each(|(_, o)| refs(o, f)),
        Object::Stream(s) => s.dict.iter().for_each(|(_, o)| refs(o, f)),
        _ => {}
    }
}

fn entry<'a>(d: &'a Dict, key: &[u8]) -> &'a Object {
    d.get(key).unwrap_or(&NULL)
}

/// The resolved dictionary at `d`'s `key`, or an empty one.
fn sub_dict(doc: &Document, d: &Dict, key: &[u8]) -> Result<Dict> {
    Ok(doc.get_key(d, key)?.as_dict().cloned().unwrap_or_default())
}

/// The array `obj` is or refers to, or none. Borrowed: pages share these.
fn array<'a>(doc: &'a Document, obj: &'a Object) -> Result<&'a [Object]> {
    Ok(match doc.resolve(obj)? {
        Object::Array(a) => a,
        _ => &[],
    })
}

/// A dictionary's entries, to look up many without scanning for each.
fn by_key(d: &Dict) -> BTreeMap<&[u8], &Object> {
    d.iter().map(|(k, v)| (k.as_bytes(), v)).collect()
}

fn is_name(doc: &Document, d: &Dict, key: &[u8], name: &[u8]) -> Result<bool> {
    Ok(doc.get_key(d, key)?.as_name() == Some(name))
}

struct Cmp<'a> {
    old: &'a Document,
    new: &'a Document,
    budget: &'a mut u64,
    out: Changes,
    old_form: Form,
    new_form: Form,
    /// Intact signature fields and their widgets; `true` for a document
    /// timestamp's.
    intact: Intact,
    /// Numbers of the signed revision whose value differs now.
    changed: BTreeSet<u32>,
    /// Who refers to each number in the signed revision; 0 is the trailer.
    referrers: BTreeMap<u32, BTreeSet<u32>>,
    roles: BTreeMap<u32, BTreeSet<Role>>,
    /// What no update may change, whatever else it is: see [`fixed`].
    fixed: BTreeSet<u32>,
    /// A document timestamp was added.
    stamped: bool,
    /// Names of fields whose appearance changed.
    repainted: BTreeSet<String>,
    /// Numbers [`Cmp::touch_owners`] has walked, for appearances or values.
    owners_seen: BTreeSet<(u32, bool)>,
}

impl Cmp<'_> {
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

    /// `Ok(false)` when a limit stopped the comparison.
    fn run(&mut self, end: usize) -> Result<bool> {
        self.check_appended(end);
        self.trailer()?;
        if !self.find_changed()? || !self.find_referrers()? {
            return Ok(false);
        }
        let (Some(before), Some(after)) = (self.form(self.old)?, self.form(self.new)?) else {
            return Ok(false);
        };
        self.old_form = before;
        self.new_form = after;
        if !self.spread_intact() || !self.assign_roles()? {
            return Ok(false);
        }
        self.signatures_added()?;
        if !self.catalog()? || !self.annotations()? {
            return Ok(false);
        }
        let changed: Vec<u32> = self.changed.iter().copied().collect();
        for num in changed {
            if !self.judge(num)? {
                return Ok(false);
            }
        }
        self.field_values()?;
        Ok(true)
    }

    /// The bytes after the signature must be a revision of their own: the
    /// last `startxref` points into them.
    fn check_appended(&mut self, end: usize) {
        let data = self.new.data();
        let kw = b"startxref";
        let offset = data
            .windows(kw.len())
            .rposition(|w| w == kw)
            .and_then(|at| {
                let rest = data.get(at.saturating_add(kw.len())..)?;
                let start = rest.iter().position(u8::is_ascii_digit)?;
                rest.get(start..)?
                    .iter()
                    .take_while(|b| b.is_ascii_digit())
                    .try_fold(0usize, |a, b| {
                        a.checked_mul(10)?
                            .checked_add(usize::from(b.saturating_sub(b'0')))
                    })
            });
        let shift = self.new.xref().header_offset;
        if offset.is_none_or(|o| o.saturating_add(shift) < end) {
            self.note(ChangeKind::Other);
        }
    }

    fn trailer(&mut self) -> Result<()> {
        let (a, b) = (self.old.trailer(), self.new.trailer());
        let differs = |k: &[u8]| !same(self.old, entry(a, k), self.new, entry(b, k));
        let (root, info) = (differs(b"Root") || differs(b"Encrypt"), differs(b"Info"));
        if root {
            self.note(ChangeKind::Other);
        }
        if info {
            self.note(ChangeKind::Signatures);
        }
        // Level 1 lets /Info say when and by what the file was last written.
        let before = self.old.get_key(a, b"Info")?;
        let after = self.new.get_key(b, b"Info")?;
        let empty = Dict::new();
        let as_dict = |o: &'_ Object| match o {
            Object::Null => Some(empty.clone()),
            o => o.as_dict().cloned(),
        };
        let only_stamp = match (as_dict(before), as_dict(after)) {
            (Some(before), Some(after)) => differing(self.old, &before, self.new, &after)
                .iter()
                .all(|k| matches!(*k, b"ModDate" | b"Producer")),
            _ => same(self.old, before, self.new, after),
        };
        self.out.ltv_only &= only_stamp;
        Ok(())
    }

    /// Objects of the signed revision that differ now, freed ones included.
    /// `Ok(false)` also when the signed revision doesn't settle how one reads.
    fn find_changed(&mut self) -> Result<bool> {
        let (old, new) = (self.old.xref(), self.new.xref());
        let mut settled = Settled::new(self.old);
        // Every object, since one that didn't move can still read differently
        // with bytes after it.
        for (&num, &before) in &old.entries {
            if before == XrefEntry::Free {
                continue;
            }
            if !self.spend() || !settled.object(before) {
                return Ok(false);
            }
            let after = new.get(num).unwrap_or(XrefEntry::Free);
            let generation = |e: XrefEntry| match e {
                XrefEntry::InUse { generation, .. } => generation,
                _ => 0,
            };
            let a = self.old.get(ObjId::new(num, generation(before)))?;
            let b = match after {
                XrefEntry::Free => &NULL,
                _ => self.new.get(ObjId::new(num, generation(after)))?,
            };
            let renumbered = after != XrefEntry::Free && generation(before) != generation(after);
            // A dictionary that became a stream, say, fits no rule.
            let retyped = *b != Object::Null
                && *a != Object::Null
                && std::mem::discriminant(a) != std::mem::discriminant(b);
            if renumbered || retyped {
                self.out.kind = ChangeKind::Other;
            }
            if renumbered || !same(self.old, a, self.new, b) {
                self.changed.insert(num);
            }
        }
        Ok(true)
    }

    /// Walk the signed revision once: who refers to what, and whether the
    /// update defines a number it referred to without defining.
    fn find_referrers(&mut self) -> Result<bool> {
        let old = self.old;
        let defined =
            |doc: &Document, num: u32| !matches!(doc.xref().get(num), None | Some(XrefEntry::Free));
        let new = self.new;
        let mut dangling = BTreeSet::new();
        // A reference that meant what it said, and names another
        // generation's object now.
        let mut renamed = false;
        let mut add = |referrers: &mut BTreeMap<u32, BTreeSet<u32>>, from: u32, to: ObjId| {
            referrers.entry(to.num).or_default().insert(from);
            if !defined(old, to.num) {
                dangling.insert(to.num);
            }
            renamed |= new.generation(to.num).is_some_and(|g| g != to.generation)
                && old.generation(to.num).is_none_or(|g| g == to.generation);
        };
        let trailer = old.trailer();
        for (_, value) in trailer.iter() {
            refs(value, &mut |to| add(&mut self.referrers, 0, to));
        }
        // A cross-reference stream's dictionary is the trailer again, so what
        // it says as one isn't a reference of its own, unless the object is
        // used as something else too.
        let mut as_trailer = Vec::new();
        // [`Cmp::find_changed`] has charged for each.
        for id in old.object_ids() {
            let obj = old.get(id)?;
            let xref = obj
                .as_dict()
                .filter(|d| d.get(b"Type").and_then(Object::as_name) == Some(b"XRef"));
            let Some(d) = xref else {
                refs(obj, &mut |to| add(&mut self.referrers, id.num, to));
                continue;
            };
            for (key, value) in d.iter() {
                if matches!(key.as_bytes(), b"Root" | b"Info" | b"Encrypt") {
                    refs(value, &mut |to| as_trailer.push((id.num, to)));
                } else {
                    refs(value, &mut |to| add(&mut self.referrers, id.num, to));
                }
            }
        }
        for (from, to) in as_trailer {
            if self.referrers.contains_key(&from) {
                add(&mut self.referrers, from, to);
            }
        }
        if renamed {
            return Ok(false);
        }
        for num in dangling {
            if defined(self.new, num) && *self.new.get(ObjId::new(num, 0))? != Object::Null {
                self.note(ChangeKind::Other);
            }
        }
        Ok(true)
    }

    /// The field tree, or `None` when it is too large to compare. Nodes can
    /// share `/Kids` and names grow with depth, so both are counted.
    fn form(&mut self, doc: &Document) -> Result<Option<Form>> {
        let mut form = Form::default();
        let acro = sub_dict(doc, doc.catalog()?, b"AcroForm")?;
        let top = array(doc, entry(&acro, b"Fields"))?;
        if !self.charge(top.len()) {
            return Ok(None);
        }
        // What a node inherits: name, /FT, /Ff and /V.
        let root = Inherited {
            name: Rc::from(""),
            kind: FieldType::None,
            flags: 0,
            value: Rc::new(Object::Null),
        };
        let mut stack: Vec<(ObjId, Inherited)> = top
            .iter()
            .rev()
            .filter_map(Object::as_ref_id)
            .map(|id| (id, root.clone()))
            .collect();
        let mut entries = 0usize;
        while let Some((id, from)) = stack.pop() {
            if form.nodes.contains_key(&id.num) {
                continue;
            }
            if form.nodes.len() >= MAX_NODES || !self.spend() {
                return Ok(None);
            }
            let Some(d) = doc.get(id)?.as_dict() else {
                continue;
            };
            let name: Rc<str> = match doc.get_key(d, b"T")? {
                Object::String(t) if t.bytes.len() > MAX_NAME => return Ok(None),
                Object::String(t) if from.name.is_empty() => decode_text(&t.bytes).into(),
                Object::String(t) => format!("{}.{}", from.name, decode_text(&t.bytes)).into(),
                _ => from.name,
            };
            if name.len() > MAX_NAME {
                return Ok(None);
            }
            let kind = match doc.get_key(d, b"FT")? {
                Object::Name(n) => match n.as_bytes() {
                    b"Btn" => FieldType::Button,
                    b"Ch" => FieldType::Choice,
                    b"Sig" => FieldType::Signature,
                    _ => FieldType::Text,
                },
                _ => from.kind,
            };
            let flags = doc.get_key(d, b"Ff")?.as_integer().unwrap_or(from.flags);
            let value = match d.get(b"V") {
                Some(v) if *v != Object::Null => Rc::new(v.clone()),
                _ => from.value,
            };
            let mut kids = Vec::new();
            if let Object::Array(k) = doc.resolve(entry(d, b"Kids"))? {
                entries = entries.saturating_add(k.len());
                if entries > MAX_NODES || !self.charge(k.len()) {
                    return Ok(None);
                }
                kids = k.iter().filter_map(Object::as_ref_id).collect();
            }
            let down = Inherited {
                name: name.clone(),
                kind,
                flags,
                value: value.clone(),
            };
            for k in kids.iter().rev() {
                stack.push((*k, down.clone()));
            }
            let signed = *doc.resolve(&value)? != Object::Null;
            form.nodes.insert(
                id.num,
                Node {
                    name,
                    kind,
                    signed,
                    flags,
                    value,
                    kids,
                },
            );
        }
        Ok(Some(form))
    }

    /// An intact field's widgets are intact with it.
    fn spread_intact(&mut self) -> bool {
        let mut stack: Vec<(u32, bool)> = self.intact.iter().map(|(n, t)| (*n, *t)).collect();
        while let Some((num, timestamp)) = stack.pop() {
            let Some(node) = self.new_form.nodes.get(&num) else {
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

    fn role(&mut self, obj: &Object, role: Role) {
        if let Some(id) = obj.as_ref_id() {
            self.roles.entry(id.num).or_default().insert(role);
        }
    }

    fn has_role(&self, num: u32, role: Role) -> bool {
        self.roles.get(&num).is_some_and(|r| r.contains(&role))
    }

    /// Give `role` to everything reachable from `from`, stopping at pages
    /// and the catalog and not climbing to parents.
    fn role_tree(&mut self, from: &Object, role: Role) -> Result<bool> {
        let mut stack = Vec::new();
        refs(from, &mut |id| stack.push(id));
        while let Some(id) = stack.pop() {
            if self.has_role(id.num, role)
                || self.has_role(id.num, Role::Catalog)
                || self.has_role(id.num, Role::Page)
            {
                continue;
            }
            if !self.spend() {
                return Ok(false);
            }
            self.roles.entry(id.num).or_default().insert(role);
            let obj = self.old.get(id)?;
            match obj.as_dict() {
                Some(d) => {
                    for (k, v) in d.iter() {
                        if !matches!(k.as_bytes(), b"Parent" | b"P") {
                            refs(v, &mut |id| stack.push(id));
                        }
                    }
                }
                None => refs(obj, &mut |id| stack.push(id)),
            }
        }
        Ok(true)
    }

    fn owner(&self, num: u32) -> Owner {
        match self.old_form.nodes.get(&num) {
            Some(n) if !n.sig() && n.kind != FieldType::None && !n.frozen() => Owner::Form,
            Some(n)
                if n.sig()
                    && !n.signed
                    && self.intact.contains_key(&num)
                    && self.new_form.nodes.get(&num).is_some_and(|n| n.signed) =>
            {
                Owner::Signing
            }
            _ => Owner::Sealed,
        }
    }

    /// Roles come from the signed revision only.
    fn assign_roles(&mut self) -> Result<bool> {
        let old = self.old;
        if let Some(root) = old.trailer().get(b"Root") {
            self.role(root, Role::Catalog);
        }
        let pages = old.page_tree()?;
        for page in &pages.pages {
            self.role(&Object::Ref(page.id), Role::Page);
        }
        let cat = old.catalog()?;
        self.role(entry(cat, b"AcroForm"), Role::AcroForm);
        self.role(entry(cat, b"Metadata"), Role::Metadata);
        if let Some(info) = old.trailer().get(b"Info") {
            self.role(info, Role::Info);
        }
        let acro = sub_dict(old, cat, b"AcroForm")?;
        self.role(entry(&acro, b"Fields"), Role::Fields);
        self.role(entry(&acro, b"DR"), Role::Resources);
        for (_, category) in sub_dict(old, &acro, b"DR")?.iter() {
            self.role(category, Role::Resources);
            if let Some(d) = old.resolve(category)?.as_dict() {
                for (_, v) in d.iter() {
                    self.role(v, Role::Resource);
                }
            }
        }
        if !self.role_tree(entry(cat, b"DSS"), Role::Dss)? {
            return Ok(false);
        }

        // Arrays and annotations that many refer to are read once.
        let mut read = BTreeSet::new();
        let nodes: Vec<u32> = self.old_form.nodes.keys().copied().collect();
        for num in nodes {
            let id = ObjId::new(num, old.generation(num).unwrap_or(0));
            self.role(&Object::Ref(id), Role::Field);
            let Some(d) = old.get(id)?.as_dict() else {
                continue;
            };
            let owner = self.owner(num);
            let sig = self.old_form.nodes.get(&num).is_some_and(Node::sig);
            for key in [&b"V"[..], b"RV"] {
                let v = entry(d, key);
                // A signature dictionary's own references lead back into
                // the document, so only the dictionary is a value.
                if sig {
                    self.role(v, Role::Value(owner));
                    continue;
                }
                self.role(v, Role::Value(owner));
                if let Object::Array(items) = old.resolve(v)? {
                    if v.as_ref_id()
                        .is_some_and(|id| !read.insert((id.num, Some(owner))))
                    {
                        continue;
                    }
                    if !self.charge(items.len()) {
                        return Ok(false);
                    }
                    for item in items {
                        self.role(item, Role::Value(owner));
                    }
                }
            }
            if !self.role_tree(entry(d, b"AP"), Role::Appearance(owner))? {
                return Ok(false);
            }
        }

        let mut listed = BTreeSet::new();
        for page in &pages.pages {
            let Some(d) = old.get(page.id)?.as_dict() else {
                continue;
            };
            let annots = entry(d, b"Annots");
            self.role(annots, Role::Annots);
            if annots
                .as_ref_id()
                .is_some_and(|id| !read.insert((id.num, None)))
            {
                continue;
            }
            let annots = array(old, annots)?;
            if !self.charge(annots.len()) {
                return Ok(false);
            }
            for a in annots {
                let Some(id) = a.as_ref_id() else {
                    continue;
                };
                if self.old_form.nodes.contains_key(&id.num) || !listed.insert(id.num) {
                    continue;
                }
                let Some(ad) = old.get(id)?.as_dict() else {
                    continue;
                };
                let (role, owner) = if is_name(old, ad, b"Subtype", b"Widget")? {
                    (Role::Widget, Owner::Sealed)
                } else {
                    (Role::Annot, Owner::Annot)
                };
                self.role(a, role);
                if !self.role_tree(entry(ad, b"AP"), Role::Appearance(owner))? {
                    return Ok(false);
                }
            }
        }
        let roles = &self.roles;
        let widget = |num: u32| {
            roles.get(&num).is_some_and(|r| {
                r.iter()
                    .any(|r| matches!(r, Role::Field | Role::Annot | Role::Widget))
            })
        };
        let Some(fixed) = fixed::find(old, &pages, &widget, self.budget)? else {
            return Ok(false);
        };
        self.fixed = fixed;
        Ok(true)
    }

    /// The catalog, the form dictionary and its field list and resources.
    fn catalog(&mut self) -> Result<bool> {
        let (old, new) = (self.old, self.new);
        let (a, b) = (old.catalog()?, new.catalog()?);
        for key in differing(old, a, new, b) {
            match key {
                b"AcroForm" => {}
                // Validation data needs both.
                b"DSS" | b"Extensions" => self.note(ChangeKind::Signatures),
                // pyHanko declares 1.7 in an older file it adds validation
                // data to, which changes nothing a reader shows.
                b"Version" => {
                    let before = old.get_key(a, key)?.as_name();
                    if new.get_key(b, key)?.as_name() == Some(b"1.7")
                        && before.is_none_or(|v| v < b"1.7".as_slice())
                    {
                        self.note(ChangeKind::Signatures);
                    } else {
                        self.beyond_ltv();
                    }
                }
                b"Metadata" => self.metadata(old.get_key(a, key)?, new.get_key(b, key)?),
                _ => self.note(ChangeKind::Other),
            }
        }
        let before = old.get_key(a, b"AcroForm")?;
        let after = new.get_key(b, b"AcroForm")?;
        let lost = before.as_dict().is_some() && after.as_dict().is_none();
        if lost || (after.as_dict().is_none() && !same(old, before, new, after)) {
            self.note(ChangeKind::Other);
        }
        let before = before.as_dict().cloned().unwrap_or_default();
        let after = after.as_dict().cloned().unwrap_or_default();
        for key in differing(old, &before, new, &after) {
            match key {
                b"Fields" | b"DR" => {}
                b"SigFlags" if self.stamped => self.note(ChangeKind::Signatures),
                b"SigFlags" => self.beyond_ltv(),
                b"NeedAppearances" => self.note(ChangeKind::FormFilling),
                // Signing libraries give a form that had none a default
                // appearance.
                b"DA" if *entry(&before, b"DA") == Object::Null => self.beyond_ltv(),
                _ => self.note(ChangeKind::Other),
            }
        }
        if !self.field_list(entry(&before, b"Fields"), entry(&after, b"Fields"))? {
            return Ok(false);
        }
        self.resources(&before, &after)?;
        Ok(true)
    }

    /// `/Metadata` changed. As with `/Info`, DocMDP level 1 lets it say only
    /// when and by what the file was last written: pyHanko sets both with
    /// every update.
    fn metadata(&mut self, before: &Object, after: &Object) {
        let only_stamp = match (before, after) {
            (Object::Stream(a), Object::Stream(b)) => {
                differing(self.old, &a.dict, self.new, &b.dict)
                    .iter()
                    .all(|k| *k == b"Length")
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
            if !found {
                self.note(ChangeKind::Other);
                return Ok(true);
            }
        }
        added.extend(rest);
        let mut seen = BTreeMap::new();
        for a in added {
            let new_signature = a.as_ref_id().is_some_and(|id| {
                !self.old_form.nodes.contains_key(&id.num) && self.all_signatures(id.num, &mut seen)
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
            match self.new_form.nodes.get(&num) {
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

    /// `/DR` may gain entries; replacing or dropping one changes how
    /// existing fields look.
    fn resources(&mut self, before: &Dict, after: &Dict) -> Result<()> {
        let (old, new) = (self.old, self.new);
        let a = old.get_key(before, b"DR")?;
        let b = new.get_key(after, b"DR")?;
        if (a.as_dict().is_some() && b.as_dict().is_none())
            || (b.as_dict().is_none() && !same(old, a, new, b))
        {
            self.note(ChangeKind::Other);
        }
        let a = a.as_dict().cloned().unwrap_or_default();
        let b = b.as_dict().cloned().unwrap_or_default();
        let (a_keys, b_keys) = (by_key(&a), by_key(&b));
        for (key, v) in &a_keys {
            let v = old.resolve(v)?;
            let w = new.resolve(b_keys.get(key).copied().unwrap_or(&NULL))?;
            match (v, w) {
                (Object::Dict(v), Object::Dict(w)) => {
                    let (v_keys, w_keys) = (by_key(v), by_key(w));
                    if v_keys
                        .iter()
                        .any(|(k, x)| !same(old, x, new, w_keys.get(k).copied().unwrap_or(&NULL)))
                    {
                        self.note(ChangeKind::Other);
                    }
                    if w_keys.keys().any(|k| !v_keys.contains_key(k)) {
                        self.beyond_ltv();
                    }
                }
                _ if same(old, v, new, w) => {}
                _ => self.note(ChangeKind::Other),
            }
        }
        if b_keys.keys().any(|k| !a_keys.contains_key(k)) {
            self.beyond_ltv();
        }
        Ok(())
    }

    /// Widgets of intact signature fields the update added.
    fn new_widgets(&self) -> BTreeSet<u32> {
        self.new_form
            .nodes
            .iter()
            .filter(|(num, node)| {
                node.sig()
                    && self.intact.contains_key(num)
                    && !self.old_form.nodes.contains_key(num)
            })
            .map(|(num, _)| *num)
            .collect()
    }

    /// Each page's annotation list.
    fn annotations(&mut self) -> Result<bool> {
        let (old, new) = (self.old, self.new);
        let new_widgets = self.new_widgets();
        // Pages that share both lists change the same way.
        let mut compared = BTreeSet::new();
        for page in &old.page_tree()?.pages {
            if !self.spend() {
                return Ok(false);
            }
            let (Some(a), Some(b)) = (old.get(page.id)?.as_dict(), new.get(page.id)?.as_dict())
            else {
                continue;
            };
            let (a, b) = (entry(a, b"Annots"), entry(b, b"Annots"));
            if let (Some(a), Some(b)) = (a.as_ref_id(), b.as_ref_id())
                && !compared.insert((a, b))
            {
                continue;
            }
            let a = array(old, a)?;
            let b = array(new, b)?;
            if !self.charge(a.len().saturating_add(b.len())) {
                return Ok(false);
            }
            if a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(old, a, new, b)) {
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

    /// Whether the update signed anything, and whether only with document
    /// timestamps that are intact and can't be seen.
    fn signatures_added(&mut self) -> Result<()> {
        for (num, node) in &self.new_form.nodes {
            if !node.sig() {
                continue;
            }
            let added = match self.old_form.nodes.get(num) {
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

    /// Every referrer of `num` has only roles in `allowed`.
    fn referred_only_by(&self, num: u32, allowed: fn(Role) -> bool) -> bool {
        self.referrers.get(&num).is_none_or(|from| {
            from.iter().all(|f| {
                self.roles
                    .get(f)
                    .is_some_and(|r| r.iter().all(|r| allowed(*r)))
            })
        })
    }

    /// Apply the rules of every role of the changed object `num`.
    fn judge(&mut self, num: u32) -> Result<bool> {
        // Before the roles: what is fixed stays so whatever it also is.
        if self.fixed.contains(&num) && !self.has_role(num, Role::Page) {
            self.note(ChangeKind::Other);
        }
        let Some(roles) = self.roles.get(&num).cloned() else {
            // Unused objects can't be seen; anything else is page content,
            // resources and the like.
            if self.referrers.contains_key(&num) {
                self.note(ChangeKind::Other);
            }
            return Ok(true);
        };
        for role in roles {
            let id = ObjId::new(num, self.old.generation(num).unwrap_or(0));
            let now = match self.new.xref().get(num) {
                None | Some(XrefEntry::Free) => &NULL,
                _ => self
                    .new
                    .get(ObjId::new(num, self.new.generation(num).unwrap_or(0)))?,
            };
            match role {
                // Compared as a whole by `catalog`.
                Role::Catalog | Role::AcroForm => {}
                Role::Fields => {
                    if !self.referred_only_by(num, |r| matches!(r, Role::Catalog | Role::AcroForm))
                    {
                        self.note(ChangeKind::Other);
                    }
                }
                Role::Resources => {
                    if !self.referred_only_by(num, |r| {
                        matches!(r, Role::Catalog | Role::AcroForm | Role::Resources)
                    }) {
                        self.note(ChangeKind::Other);
                    }
                }
                Role::Resource | Role::Widget => self.note(ChangeKind::Other),
                Role::Field => self.field(id, now)?,
                Role::Annot => {
                    let widget = match now.as_dict() {
                        Some(d) => is_name(self.new, d, b"Subtype", b"Widget")?,
                        None => false,
                    };
                    self.note(if widget {
                        ChangeKind::Other
                    } else {
                        ChangeKind::Annotations
                    });
                }
                Role::Page => {
                    let only_annots = match (self.old.get(id)?.as_dict(), now.as_dict()) {
                        (Some(a), Some(b)) => differing(self.old, a, self.new, b)
                            .iter()
                            .all(|k| *k == b"Annots"),
                        _ => false,
                    };
                    if !only_annots {
                        self.note(ChangeKind::Other);
                    }
                }
                Role::Annots => {
                    if !self.referred_only_by(num, |r| r == Role::Page) {
                        self.note(ChangeKind::Other);
                    }
                }
                Role::Value(owner) | Role::Appearance(owner) => {
                    let painted = matches!(role, Role::Appearance(_));
                    let own = self.referred_only_by(num, |r| {
                        matches!(
                            r,
                            Role::Field
                                | Role::Annot
                                | Role::Widget
                                | Role::Value(_)
                                | Role::Appearance(_)
                        )
                    });
                    self.note(if own {
                        owner.verdict()
                    } else {
                        ChangeKind::Other
                    });
                    if !self.touch_owners(num, painted) {
                        return Ok(false);
                    }
                }
                Role::Dss => {
                    let own =
                        self.referred_only_by(num, |r| matches!(r, Role::Catalog | Role::Dss));
                    self.note(if own {
                        ChangeKind::Signatures
                    } else {
                        ChangeKind::Other
                    });
                }
                Role::Metadata => {
                    if self.referred_only_by(num, |r| r == Role::Catalog) {
                        self.metadata(self.old.get(id)?, now);
                    } else {
                        self.note(ChangeKind::Other);
                    }
                }
                Role::Info => {
                    let own = self
                        .referrers
                        .get(&num)
                        .is_none_or(|f| f.iter().all(|f| *f == 0));
                    self.note(if own {
                        ChangeKind::Signatures
                    } else {
                        ChangeKind::Other
                    });
                }
            }
        }
        Ok(true)
    }

    /// A field or widget dictionary.
    fn field(&mut self, id: ObjId, now: &Object) -> Result<()> {
        let old = self.old;
        let (Some(a), Some(b)) = (old.get(id)?.as_dict(), now.as_dict()) else {
            self.note(ChangeKind::Other);
            return Ok(());
        };
        let keys = differing(old, a, self.new, b);
        let Some(node) = self.old_form.nodes.get(&id.num) else {
            return Ok(());
        };
        if keys.is_empty() {
            return Ok(());
        }
        let (sig, signed, frozen) = (node.sig(), node.signed, node.frozen());
        let (field_type, flags) = (node.kind, node.flags);
        self.out.touched.insert(node.name.to_string());
        if keys.iter().any(|k| matches!(*k, b"AP" | b"AS")) {
            self.repainted.insert(node.name.to_string());
        }
        let kind = if !sig {
            // Signing may lock fields, which viewers write into `/Ff`.
            let locked = self
                .new_form
                .nodes
                .get(&id.num)
                .is_some_and(|n| n.flags == flags | FF_READ_ONLY);
            let filled = keys.iter().all(|k| match *k {
                b"V" | b"RV" | b"I" | b"AP" | b"AS" | b"M" => true,
                // List boxes scroll.
                b"TI" => field_type == FieldType::Choice,
                b"Ff" => locked,
                _ => false,
            });
            if filled && !frozen && field_type != FieldType::None {
                ChangeKind::FormFilling
            } else {
                ChangeKind::Other
            }
        } else {
            let signing = !signed
                && self.owner(id.num) == Owner::Signing
                && keys
                    .iter()
                    .all(|k| matches!(*k, b"V" | b"AP" | b"AS" | b"M"));
            if signing {
                ChangeKind::Signatures
            } else {
                ChangeKind::Other
            }
        };
        self.note(kind);
        Ok(())
    }

    /// Note the fields whose appearance (`painted`) or value `num` is part
    /// of.
    fn touch_owners(&mut self, num: u32, painted: bool) -> bool {
        let mut stack = vec![num];
        while let Some(at) = stack.pop() {
            if !self.owners_seen.insert((at, painted)) {
                continue;
            }
            if !self.spend() {
                return false;
            }
            if let Some(node) = self.old_form.nodes.get(&at) {
                self.out.touched.insert(node.name.to_string());
                if painted {
                    self.repainted.insert(node.name.to_string());
                }
                continue;
            }
            let part = self.roles.get(&at).is_some_and(|r| {
                r.iter()
                    .any(|r| matches!(r, Role::Value(_) | Role::Appearance(_)))
            });
            if part && let Some(from) = self.referrers.get(&at) {
                stack.extend(from.iter().copied());
            }
        }
        true
    }

    /// Fields whose value or appearance changed or that are new, by name.
    fn field_values(&mut self) -> Result<()> {
        let before: BTreeSet<u32> = self.old.locate_fields().iter().map(|f| f.id.num).collect();
        // Kids inherit one value, which is compared once.
        let mut compared = BTreeMap::new();
        let (old, new, changed) = (self.old, self.new, &self.changed);
        let mut new_value = |a: &Node, b: &Node| {
            a.value
                .as_ref_id()
                .is_some_and(|v| changed.contains(&v.num))
                || *compared
                    .entry((Rc::as_ptr(&a.value), Rc::as_ptr(&b.value)))
                    .or_insert_with(|| !same(old, &a.value, new, &b.value))
        };
        // A read-only field or push button shows what it inherits, so a new
        // value there changes it, though its own dictionary is as it was.
        let inherited = self.old_form.nodes.iter().any(|(num, a)| {
            !a.sig()
                && a.frozen()
                && self
                    .new_form
                    .nodes
                    .get(num)
                    .is_some_and(|b| new_value(a, b))
        });
        if inherited {
            self.out.kind = self.out.kind.max(ChangeKind::Other);
        }
        for f in self.new.locate_fields().iter() {
            let after = self.new_form.nodes.get(&f.id.num);
            if !before.contains(&f.id.num) {
                self.out.fields.push(f.name.clone());
                continue;
            }
            let (Some(a), Some(b)) = (self.old_form.nodes.get(&f.id.num), after) else {
                continue;
            };
            if new_value(a, b) {
                self.out.fields.push(f.name.clone());
                self.out.touched.insert(a.name.to_string());
            } else if self.repainted.contains(&*a.name) {
                self.out.fields.push(f.name.clone());
            }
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
