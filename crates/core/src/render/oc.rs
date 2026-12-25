//! Optional content (ISO 32000-2 §8.11, D95): which optional content
//! groups the document's default configuration turns off, and whether an
//! `/OC` entry (a group or a membership dictionary) is visible.
//!
//! Only the default configuration (`/OCProperties /D`) is read:
//! `/BaseState`, `/ON` and `/OFF`, with a render's own layer choices over
//! them (D283). A document without `/OCProperties` shows everything.
//! Usage-based state (`/AS`) and `/Intent` are ignored, as in pdf.js's
//! default view.

use std::collections::HashSet;

use crate::document::Document;
use crate::object::{Dict, ObjId, Object};

/// Deepest visibility expression evaluated; deeper is visible.
const MAX_VE_DEPTH: usize = 32;

/// The references in `d`'s array `key`; none when it isn't an array.
pub(crate) fn refs(doc: &Document, d: &Dict, key: &[u8]) -> Vec<ObjId> {
    match doc.get_key(d, key) {
        Ok(Object::Array(a)) => a.iter().filter_map(Object::as_ref_id).collect(),
        _ => Vec::new(),
    }
}

/// The groups the default configuration (`/OCProperties /D`) turns off;
/// `None` when the document has no `/OCProperties`.
pub(crate) fn default_off(doc: &Document) -> Option<HashSet<ObjId>> {
    let cat = doc.catalog().ok()?;
    let props = doc.get_key(cat, b"OCProperties").ok()?.as_dict()?;
    let d = doc.get_key(props, b"D").ok().and_then(Object::as_dict);
    let base_off = d.is_some_and(|d| {
        doc.get_key(d, b"BaseState").ok().and_then(Object::as_name) == Some(b"OFF".as_slice())
    });
    Some(match d {
        Some(d) if base_off => {
            let on: HashSet<ObjId> = refs(doc, d, b"ON").into_iter().collect();
            refs(doc, props, b"OCGs")
                .into_iter()
                .filter(|g| !on.contains(g))
                .collect()
        }
        Some(d) => refs(doc, d, b"OFF").into_iter().collect(),
        None => HashSet::new(),
    })
}

#[derive(Debug, Default)]
pub(crate) struct OptionalContent {
    off: HashSet<ObjId>,
}

impl OptionalContent {
    /// The groups hidden: those the default configuration turns off, with
    /// `layers` (group, shown) applied over that (D283). `None` when the
    /// document has no optional content, so there is no layer to choose and
    /// nothing is hidden.
    pub(crate) fn of(doc: &Document, layers: &[(ObjId, bool)]) -> Option<OptionalContent> {
        let mut off = default_off(doc)?;
        for &(id, on) in layers {
            if on {
                off.remove(&id);
            } else {
                off.insert(id);
            }
        }
        Some(OptionalContent { off })
    }

    /// Whether content marked with `oc` (an OCG or OCMD, or a reference to
    /// one) is shown. Anything unrecognised is shown.
    pub(crate) fn visible(&self, doc: &Document, oc: &Object) -> bool {
        let Ok(Object::Dict(d)) = doc.resolve(oc) else {
            return true;
        };
        match doc.get_key(d, b"Type").ok().and_then(Object::as_name) {
            Some(b"OCMD") => self.membership(doc, d),
            _ => oc.as_ref_id().is_none_or(|id| !self.off.contains(&id)),
        }
    }

    fn group_on(&self, o: &Object) -> bool {
        o.as_ref_id().is_none_or(|id| !self.off.contains(&id))
    }

    /// An optional content membership dictionary (§8.11.2.2): its `/VE`
    /// expression when present, else `/OCGs` under policy `/P`.
    fn membership(&self, doc: &Document, d: &Dict) -> bool {
        if let Ok(ve @ Object::Array(_)) = doc.get_key(d, b"VE") {
            return self.expression(doc, ve, 0);
        }
        let groups: Vec<&Object> = match d.get(b"OCGs") {
            Some(o) => match doc.resolve(o) {
                Ok(Object::Array(a)) => a.iter().collect(),
                Ok(Object::Dict(_)) => vec![o],
                _ => Vec::new(),
            },
            None => Vec::new(),
        };
        if groups.is_empty() {
            return true;
        }
        let mut on = groups.iter().map(|g| self.group_on(g));
        match doc.get_key(d, b"P").ok().and_then(Object::as_name) {
            Some(b"AllOn") => on.all(|v| v),
            Some(b"AnyOff") => on.any(|v| !v),
            Some(b"AllOff") => on.all(|v| !v),
            _ => on.any(|v| v),
        }
    }

    /// A visibility expression: `[/And …]`, `[/Or …]` or `[/Not x]` over
    /// groups and nested expressions.
    fn expression(&self, doc: &Document, e: &Object, depth: usize) -> bool {
        if depth >= MAX_VE_DEPTH {
            return true;
        }
        let Ok(Object::Array(a)) = doc.resolve(e) else {
            return self.group_on(e);
        };
        let Some((op, args)) = a.split_first() else {
            return true;
        };
        let mut vals = args.iter().map(|x| match doc.resolve(x) {
            Ok(Object::Array(_)) => self.expression(doc, x, depth.saturating_add(1)),
            _ => self.group_on(x),
        });
        match op.as_name() {
            Some(b"And") => vals.all(|v| v),
            Some(b"Or") => vals.any(|v| v),
            Some(b"Not") => !vals.next().unwrap_or(false),
            _ => true,
        }
    }
}
