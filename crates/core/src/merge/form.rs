//! Interactive forms carried through merge (D25).
//!
//! Per input, the widgets on kept pages are kept together with their
//! `/Parent` chain; every other field of the input is pruned (references to
//! it become null) and `/Kids` arrays are filtered to what is kept. Top-level
//! fields whose partial name (`/T`) was already used by an earlier input are
//! renamed `<name>_<k>` (smallest k ≥ 2 still free), so fields from
//! different inputs stay independent. All inputs' `/AcroForm` dictionaries
//! fold into one: `/Fields` concatenated, `/DR` merged (first input wins on a
//! resource-name clash), `/CO` concatenated, `/NeedAppearances` true if any
//! input sets it. An input's `/DA` and `/Q`, where they differ from the
//! output's, are pushed onto its top-level fields (both are inheritable).
//! `/XFA` and `/SigFlags` are not carried. Signed signature fields lose
//! their value and appearance (D33).

use std::collections::{BTreeMap, BTreeSet};

use crate::document::Document;
use crate::error::Result;
use crate::object::{Dict, Name, ObjId, Object, PdfString};
use crate::pagetree::Page;

use super::{Copier, out_dict};

/// Most field nodes read from one source.
const MAX_FIELDS: usize = 1_000_000;
/// Deepest `/Parent` chain followed up from a widget.
const MAX_DEPTH: usize = 64;

/// What one input contributes, in source terms, decided before copying.
pub(super) struct Plan {
    /// Kept top-level fields, in source `/Fields` order.
    roots: Vec<ObjId>,
    /// Source `/AcroForm` dictionary (resolved).
    acro: Dict,
    /// Top-level fields renamed because of a clash.
    pub renamed: usize,
    /// Signature values removed (signed fields now unsigned).
    pub cleared_signatures: usize,
}

impl Plan {
    pub(super) fn has_xfa(&self) -> bool {
        self.acro.get(b"XFA").is_some()
    }
}

/// The output `/AcroForm`, built up over the inputs (output terms).
#[derive(Default)]
pub(super) struct Acc {
    fields: Vec<Object>,
    dr: Option<Dict>,
    da: Option<Object>,
    q: Option<Object>,
    co: Vec<Object>,
    need_appearances: bool,
    started: bool,
}

fn name_of(src: &Document, d: &Dict) -> Option<Vec<u8>> {
    match src.get_key(d, b"T") {
        Ok(Object::String(s)) => Some(s.bytes.clone()),
        _ => None,
    }
}

fn parent_of(src: &Document, d: &Dict) -> Option<ObjId> {
    d.get(b"Parent")
        .and_then(Object::as_ref_id)
        .filter(|p| matches!(src.get(*p), Ok(Object::Dict(_))))
}

/// Plan the form of one input. `None` when the input has no `/AcroForm`
/// (its widgets are then dropped, as before D25). `used` holds the
/// top-level names taken by earlier inputs; this input's are added.
pub(super) fn plan(
    copier: &mut Copier<'_>,
    selected: &[&Page],
    used: &mut BTreeSet<Vec<u8>>,
    acc: &Acc,
) -> Result<Option<Plan>> {
    let src = copier.src;
    let cat = src.catalog()?;
    let Some(acro) = src
        .get_key(cat, b"AcroForm")
        .ok()
        .and_then(Object::as_dict)
        .cloned()
    else {
        return Ok(None);
    };
    copier.keep_widgets = true;

    // Widgets on kept pages (by reference; direct widgets can't be fields
    // of a hierarchy and are simply kept as annotations).
    let mut kept: BTreeSet<ObjId> = BTreeSet::new();
    for page in selected {
        let Ok(Object::Array(annots)) = src.get_key(&page.dict, b"Annots") else {
            continue;
        };
        for a in annots {
            if let Object::Ref(id) = a
                && let Ok(Object::Dict(d)) = src.get(*id)
                && d.get(b"Subtype").and_then(Object::as_name) == Some(b"Widget")
            {
                kept.insert(*id);
            }
        }
    }

    // Every field node reachable from /Fields, the source root order, and
    // each node's parent as /Kids says (a kid's own /Parent may be missing).
    let mut all: BTreeSet<ObjId> = BTreeSet::new();
    let mut up: BTreeMap<ObjId, ObjId> = BTreeMap::new();
    let mut order: Vec<ObjId> = Vec::new();
    let top = match src.get_key(&acro, b"Fields") {
        Ok(Object::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    let mut stack: Vec<ObjId> = top.iter().rev().filter_map(Object::as_ref_id).collect();
    order.extend(top.iter().filter_map(Object::as_ref_id));
    while let Some(id) = stack.pop() {
        if all.len() >= MAX_FIELDS || !all.insert(id) {
            continue;
        }
        if let Ok(Object::Dict(d)) = src.get(id)
            && let Ok(Object::Array(kids)) = src.get_key(d, b"Kids")
        {
            for kid in kids.iter().rev().filter_map(Object::as_ref_id) {
                up.entry(kid).or_insert(id);
                stack.push(kid);
            }
        }
    }
    let parent = |id: ObjId| -> Option<ObjId> {
        up.get(&id).copied().or_else(|| match src.get(id) {
            Ok(Object::Dict(d)) => parent_of(src, d),
            _ => None,
        })
    };

    // Kept: kept widgets and their ancestors.
    for w in kept.clone() {
        let mut at = w;
        for _ in 0..MAX_DEPTH {
            let Some(p) = parent(at) else { break };
            if !kept.insert(p) {
                break;
            }
            all.insert(p);
            at = p;
        }
    }
    // `extend`, not `collect`: a collect sorts (D101).
    copier.blocked.clear();
    copier.blocked.extend(all.difference(&kept).copied());

    // Top-level kept fields: /Fields order first, then roots found only by
    // walking up from widgets (field-like nodes only: /T, /FT or /Kids).
    let mut roots: Vec<ObjId> = Vec::new();
    let mut seen = BTreeSet::new();
    let is_root = |id: &ObjId| {
        matches!(src.get(*id), Ok(Object::Dict(_)))
            && parent(*id).is_none_or(|p| !kept.contains(&p))
    };
    for id in order.iter().filter(|i| kept.contains(i)) {
        if is_root(id) && seen.insert(*id) {
            roots.push(*id);
        }
    }
    for id in &kept {
        let field_like = matches!(src.get(*id), Ok(Object::Dict(d))
            if d.get(b"T").is_some() || d.get(b"FT").is_some() || d.get(b"Kids").is_some());
        if field_like && is_root(id) && seen.insert(*id) {
            roots.push(*id);
        }
    }

    // Overrides: filtered /Kids, renamed roots, pushed-down /DA and /Q.
    let mut mine: BTreeSet<Vec<u8>> = BTreeSet::new();
    mine.extend(
        roots
            .iter()
            .filter_map(|r| src.get(*r).ok().and_then(Object::as_dict))
            .filter_map(|d| name_of(src, d)),
    );
    let mut taken: BTreeSet<Vec<u8>> = used.clone();
    taken.extend(mine.iter().cloned());
    let mut renamed = 0usize;
    let push = |key: &[u8], cur: &Option<Object>| -> Option<Object> {
        let v = acro.get(key)?;
        let v = src.resolve(v).ok()?.clone();
        (acc.started && cur.as_ref() != Some(&v)).then_some(v)
    };
    // An inheritable attribute, following the same parent links.
    let inherit = |id: ObjId, key: &[u8]| -> Option<Object> {
        let mut at = id;
        for _ in 0..MAX_DEPTH {
            if let Ok(Object::Dict(d)) = src.get(at)
                && let Ok(v) = src.get_key(d, key)
                && !matches!(v, Object::Null)
            {
                return Some(v.clone());
            }
            at = parent(at)?;
        }
        None
    };
    let mut cleared_signatures = 0usize;
    let da = push(b"DA", &acc.da);
    let q = push(b"Q", &acc.q);
    for id in &kept {
        let Ok(Object::Dict(d)) = src.get(*id) else {
            continue;
        };
        let mut d = d.clone();
        let mut changed = false;
        if let Ok(Object::Array(kids)) = src.get_key(&d, b"Kids") {
            let filtered: Vec<Object> = kids
                .iter()
                .filter(|k| k.as_ref_id().is_none_or(|r| kept.contains(&r)))
                .cloned()
                .collect();
            d.insert(Name::from("Kids"), Object::Array(filtered));
            changed = true;
        }
        // Merging changes the bytes a signature covers, so a signed field
        // would show a broken signature: its value and the widgets'
        // "signed" appearances go, the empty field stays (D33).
        let signed = inherit(*id, b"FT").as_ref().and_then(Object::as_name) == Some(b"Sig")
            && inherit(*id, b"V").is_some();
        if signed {
            if d.remove(b"V").is_some() {
                cleared_signatures = cleared_signatures.saturating_add(1);
                changed = true;
            }
            if d.get(b"Subtype").and_then(Object::as_name) == Some(b"Widget")
                && d.remove(b"AP").is_some()
            {
                changed = true;
            }
        }
        if roots.contains(id) {
            if let Some(t) = name_of(src, &d)
                && used.contains(&t)
            {
                let new = super::unique_name(&t, |c| taken.contains(c));
                taken.insert(new.clone());
                d.insert(
                    Name::from("T"),
                    Object::String(PdfString {
                        bytes: new,
                        hex: false,
                    }),
                );
                renamed = renamed.saturating_add(1);
                changed = true;
            }
            for (key, v) in [("DA", &da), ("Q", &q)] {
                if let Some(v) = v
                    && d.get(key.as_bytes()).is_none()
                {
                    d.insert(Name::from(key), v.clone());
                    changed = true;
                }
            }
        }
        if changed {
            copier.overrides.insert(*id, Object::Dict(d));
        }
    }
    used.extend(taken);
    copier.fields.clear();
    copier.fields.extend(kept);
    Ok(Some(Plan {
        roots,
        acro,
        renamed,
        cleared_signatures,
    }))
}

/// Copy the planned roots and the input's form-level entries into `acc`.
/// Call after the input's pages are copied and drained.
pub(super) fn collect(
    copier: &mut Copier<'_>,
    out: &mut Document,
    plan: &Plan,
    acc: &mut Acc,
) -> Result<()> {
    for r in &plan.roots {
        let c = copier.copy(&Object::Ref(*r), out)?;
        if !matches!(c, Object::Null) {
            acc.fields.push(c);
        }
    }
    let acro = &plan.acro;
    let src = copier.src;
    if let Ok(Object::Array(co)) = src.get_key(acro, b"CO") {
        for item in co.clone() {
            let c = copier.copy(&item, out)?;
            if !matches!(c, Object::Null) {
                acc.co.push(c);
            }
        }
    }
    let dr = match acro.get(b"DR") {
        Some(v) => Some(copier.copy(v, out)?),
        None => None,
    };
    copier.drain(out)?;
    if let Some(dr) = dr.and_then(|d| out_dict(out, &d)) {
        merge_dr(&mut acc.dr, out, dr);
    }
    if src.get_key(acro, b"NeedAppearances").ok() == Some(&Object::Bool(true)) {
        acc.need_appearances = true;
    }
    if !acc.started {
        for (key, slot) in [(&b"DA"[..], &mut acc.da), (b"Q", &mut acc.q)] {
            if let Some(v) = acro.get(key).and_then(|v| src.resolve(v).ok()) {
                *slot = Some(v.clone());
            }
        }
        acc.started = true;
    }
    Ok(())
}

/// Merge one input's `/DR` into the accumulated one: per category, union of
/// entries, first input wins on a name clash; non-dictionary entries
/// (`/ProcSet`, …) come from the first input that has them.
fn merge_dr(acc: &mut Option<Dict>, out: &Document, dr: Dict) {
    let Some(acc) = acc else {
        *acc = Some(dr);
        return;
    };
    for (k, v) in dr.iter() {
        let theirs = out_dict(out, v);
        match (acc.get(k.as_bytes()).and_then(|m| out_dict(out, m)), theirs) {
            (Some(mut mine), Some(theirs)) => {
                for (rk, rv) in theirs.iter() {
                    if mine.get(rk.as_bytes()).is_none() {
                        mine.insert(rk.clone(), rv.clone());
                    }
                }
                acc.insert(k.clone(), Object::Dict(mine));
            }
            (None, _) if acc.get(k.as_bytes()).is_none() => {
                acc.insert(k.clone(), v.clone());
            }
            _ => {}
        }
    }
}

/// The output `/AcroForm`, or `None` when no field was kept.
pub(super) fn finish(acc: Acc, out: &Document) -> Option<Dict> {
    if acc.fields.is_empty() {
        return None;
    }
    let mut d = Dict::new();
    d.insert(Name::from("Fields"), Object::Array(acc.fields));
    if let Some(dr) = acc.dr {
        d.insert(Name::from("DR"), Object::Dict(dr));
    }
    if let Some(da) = acc.da {
        d.insert(Name::from("DA"), da);
    }
    if let Some(q) = acc.q {
        d.insert(Name::from("Q"), q);
    }
    let co: Vec<Object> = acc
        .co
        .into_iter()
        .filter(|c| !matches!(c, Object::Ref(id) if matches!(out.get(*id), Ok(Object::Null))))
        .collect();
    if !co.is_empty() {
        d.insert(Name::from("CO"), Object::Array(co));
    }
    if acc.need_appearances {
        d.insert(Name::from("NeedAppearances"), Object::Bool(true));
    }
    Some(d)
}
