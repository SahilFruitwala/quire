//! The field tree under `/AcroForm /Fields`, read with what each node
//! inherits.

use std::collections::BTreeMap;
use std::rc::Rc;

use super::charge;
use crate::document::Document;
use crate::error::Result;
use crate::fill::decode_text;
use crate::object::{Dict, ObjId, Object};

/// Field nodes read from one form, and `/Kids` entries under them.
const MAX_NODES: usize = 100_000;
/// Bytes in one field's full name.
const MAX_NAME: usize = 1024;
/// `/Ff` bits: read-only, and a button that is a push button.
pub(super) const FF_READ_ONLY: i64 = 1;
const FF_PUSH_BUTTON: i64 = 1 << 16;

/// A node's `/FT`, its own or inherited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FieldType {
    /// Not a form field.
    None,
    Button,
    Choice,
    Signature,
    Text,
}

/// A field or widget.
pub(super) struct Node {
    pub(super) name: Rc<str>,
    pub(super) kind: FieldType,
    pub(super) signed: bool,
    /// `/Ff`, inherited.
    pub(super) flags: i64,
    /// A widget of a frozen field, whatever its own `/Ff` says.
    held: bool,
    /// `/V` as written, inherited.
    pub(super) value: Rc<Object>,
    pub(super) kids: Vec<ObjId>,
    /// The node this one was first reached from.
    from: Option<u32>,
    /// Reached from that place alone, and `/Parent` names it, as for every
    /// node above, so that what it inherits is what was read here.
    pub(super) placed: bool,
}

impl Node {
    pub(super) fn sig(&self) -> bool {
        self.kind == FieldType::Signature
    }

    /// Read-only or a push button: nothing about it is a user's to fill in.
    pub(super) fn frozen(&self) -> bool {
        self.held
            || self.flags & FF_READ_ONLY != 0
            || (self.kind == FieldType::Button && self.flags & FF_PUSH_BUTTON != 0)
    }
}

pub(super) type Form = BTreeMap<u32, Node>;

/// What a field node takes from its parents.
#[derive(Clone)]
struct Inherited {
    name: Rc<str>,
    kind: FieldType,
    flags: i64,
    value: Rc<Object>,
    frozen: bool,
}

/// The field tree of `doc`, or `None` when it is too large to compare. Nodes
/// can share `/Kids` and names grow with depth, so both are counted.
pub(super) fn read(doc: &Document, budget: &mut u64) -> Result<Option<Form>> {
    let mut form = Form::new();
    let acro = doc.get_key(doc.catalog()?, b"AcroForm")?;
    let top: &[Object] = match acro.as_dict() {
        Some(d) => match doc.get_key(d, b"Fields")? {
            Object::Array(a) => a,
            _ => &[],
        },
        None => &[],
    };
    if !charge(budget, top.len()) {
        return Ok(None);
    }
    let root = Inherited {
        name: Rc::from(""),
        kind: FieldType::None,
        flags: 0,
        value: Rc::new(Object::Null),
        frozen: false,
    };
    let mut stack: Vec<(ObjId, Option<u32>, Inherited)> = top
        .iter()
        .rev()
        .filter_map(Object::as_ref_id)
        .map(|id| (id, None, root.clone()))
        .collect();
    let mut entries = 0usize;
    while let Some((id, from, inherited)) = stack.pop() {
        if let Some(node) = form.get_mut(&id.num) {
            node.placed &= node.from == from;
            continue;
        }
        if form.len() >= MAX_NODES || !charge(budget, 1) {
            return Ok(None);
        }
        let Some(d) = doc.get(id)?.as_dict() else {
            continue;
        };
        let title = doc.get_key(d, b"T")?;
        // Without a `/T` of its own a kid is a widget of its parent.
        let widget = from.is_some() && !matches!(title, Object::String(_));
        let name: Rc<str> = match title {
            Object::String(t) if t.bytes.len() > MAX_NAME => return Ok(None),
            Object::String(t) if inherited.name.is_empty() => decode_text(&t.bytes).into(),
            Object::String(t) => format!("{}.{}", inherited.name, decode_text(&t.bytes)).into(),
            _ => inherited.name,
        };
        if name.len() > MAX_NAME {
            return Ok(None);
        }
        let mut kind = match doc.get_key(d, b"FT")? {
            Object::Name(n) => match n.as_bytes() {
                b"Btn" => FieldType::Button,
                b"Ch" => FieldType::Choice,
                b"Sig" => FieldType::Signature,
                _ => FieldType::Text,
            },
            _ => inherited.kind,
        };
        if widget && inherited.kind != FieldType::None && kind != inherited.kind {
            kind = FieldType::None;
        }
        // One reader takes 1.0 as 1 where another takes it as nothing.
        let flags = match doc.get_key(d, b"Ff")? {
            Object::Null => inherited.flags,
            Object::Integer(flags) => *flags,
            _ => inherited.flags | FF_READ_ONLY,
        };
        let value = match d.get(b"V") {
            Some(v) if *v != Object::Null => Rc::new(v.clone()),
            _ => inherited.value,
        };
        let mut kids = Vec::new();
        if let Object::Array(k) = doc.get_key(d, b"Kids")? {
            entries = entries.saturating_add(k.len());
            if entries > MAX_NODES || !charge(budget, k.len()) {
                return Ok(None);
            }
            kids = k.iter().filter_map(Object::as_ref_id).collect();
        }
        let node = Node {
            name: name.clone(),
            kind,
            signed: *doc.resolve(&value)? != Object::Null,
            flags,
            held: widget && inherited.frozen,
            value: value.clone(),
            kids,
            from,
            placed: names_parent(d, from),
        };
        let down = Inherited {
            name,
            kind,
            flags,
            value,
            frozen: node.frozen(),
        };
        for kid in node.kids.iter().rev() {
            stack.push((*kid, Some(id.num), down.clone()));
        }
        form.insert(id.num, node);
    }
    // What is below a node out of place is out of place with it.
    let mut unplaced: Vec<u32> = form
        .iter()
        .filter(|(_, n)| !n.placed)
        .map(|(num, _)| *num)
        .collect();
    while let Some(num) = unplaced.pop() {
        let kids = form.get(&num).map(|n| n.kids.clone()).unwrap_or_default();
        for kid in kids {
            if let Some(node) = form.get_mut(&kid.num)
                && std::mem::replace(&mut node.placed, false)
            {
                unplaced.push(kid.num);
            }
        }
    }
    Ok(Some(form))
}

fn names_parent(d: &Dict, from: Option<u32>) -> bool {
    match d.get(b"Parent") {
        None | Some(Object::Null) => from.is_none(),
        Some(parent) => parent.as_ref_id().map(|p| p.num) == from && from.is_some(),
    }
}
