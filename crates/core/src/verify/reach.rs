//! Which objects of the signed revision lead to a changed one, so that a
//! value written in one place can be told apart from what is now behind it.

use std::collections::{BTreeMap, BTreeSet};

use crate::object::{Dict, ObjId, Object};

/// Call `f` for every reference written in `obj`, saying whether it only
/// names what it points at: the object of a structure tree's object
/// reference, the data of a signature reference, the fields of a reset or
/// submit action and the targets of a hide action. A field or annotation
/// named so is judged where it is shown; without telling these apart, filling
/// in a form with a reset button would change the button.
pub(super) fn walk(obj: &Object, named: bool, f: &mut dyn FnMut(ObjId, bool)) {
    let dict = |d: &Dict, f: &mut dyn FnMut(ObjId, bool)| {
        let name = |key: &[u8]| d.get(key).and_then(Object::as_name);
        let action = name(b"S");
        let objr = name(b"Type") == Some(b"OBJR");
        let transform = d.get(b"TransformMethod").is_some();
        for (key, value) in d.iter() {
            let names = match key.as_bytes() {
                b"Obj" => objr,
                b"Data" => transform,
                b"Fields" => matches!(action, Some(b"ResetForm" | b"SubmitForm")),
                b"T" => action == Some(b"Hide"),
                _ => false,
            };
            walk(value, named || names, f);
        }
    };
    match obj {
        Object::Ref(id) => f(*id, named),
        Object::Array(a) => a.iter().for_each(|o| walk(o, named, f)),
        Object::Dict(d) => dict(d, f),
        Object::Stream(s) => dict(&s.dict, f),
        _ => {}
    }
}

/// Call `f` for every reference written in `obj`.
pub(super) fn refs(obj: &Object, f: &mut impl FnMut(ObjId)) {
    walk(obj, false, &mut |id, _| f(id));
}

/// Who refers to each number, and whether only by name.
pub(super) type Referrers = BTreeMap<u32, Vec<(u32, bool)>>;

/// The objects whose references count as changed: the `changed` ones and all
/// that lead to one, without passing through a reference to one of `ends`,
/// or one that only names one of `named_apart`.
pub(super) fn reaching(
    referrers: &Referrers,
    changed: &BTreeSet<u32>,
    ends: &BTreeSet<u32>,
    named_apart: &BTreeSet<u32>,
) -> BTreeSet<u32> {
    let mut out = changed.clone();
    let mut stack: Vec<u32> = changed.iter().copied().collect();
    while let Some(num) = stack.pop() {
        if ends.contains(&num) {
            continue;
        }
        let skip_named = named_apart.contains(&num);
        for &(from, named) in referrers.get(&num).into_iter().flatten() {
            if !(named && skip_named) && out.insert(from) {
                stack.push(from);
            }
        }
    }
    out.retain(|num| !ends.contains(num));
    out
}
