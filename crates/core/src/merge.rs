//! Merge (D16): copy selected pages of several documents into a new one.
//!
//! Per source, a deep copy carries everything a selected page reaches,
//! sharing objects that pages of that source share. References into a
//! source's page tree are never followed: a reference to a selected page
//! becomes a reference to its copy, any other page-tree reference becomes
//! null. Inherited attributes are flattened onto each page and the output
//! gets a fresh balanced page tree. Outlines, named destinations and
//! internal links are carried (D24, see [`nav`]), and so are interactive
//! forms (D25, see [`form`]); other name trees and the structure tree are
//! dropped with notices.

mod form;
pub(crate) mod nav;
pub(crate) mod structure;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::document::{Document, OpenOptions};
use crate::error::{Result, Warning, WarningCode};
use crate::object::{Dict, IdMap, IdSet, Name, ObjId, Object, Stream, StreamData};
use crate::pagetree::Page;

/// Maximum kids per node of the output page tree.
const FANOUT: usize = 32;

/// One merge input: a document and an optional 0-based page selection
/// (whole document when `None`). See [`crate::pagetree::parse_page_ranges`].
#[derive(Debug, Clone, Copy)]
pub struct MergeInput<'a> {
    pub doc: &'a Document,
    pub pages: Option<&'a [usize]>,
}

/// Catalog entries carried over from the first input.
const CARRIED: [&[u8]; 6] = [
    b"ViewerPreferences",
    b"PageLayout",
    b"PageMode",
    b"Lang",
    b"OutputIntents",
    b"Metadata",
];

/// Options for [`merge_with`]. Build from `MergeOptions::default()` and
/// set fields; new options may be added in minor versions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct MergeOptions {
    /// Add one top-level outline item per input (that has a page in the
    /// output), pointing at its first page, with the input's own outline
    /// nested under it, closed (D58).
    pub bookmarks: bool,
    /// Titles for those items, by input index. A missing, `None` or empty
    /// title falls back to the input's metadata title, then `Document N`.
    pub titles: Vec<Option<String>>,
    /// Drop the logical structure tree (tagging), as for an untagged input
    /// (D190): the `/StructTreeRoot` and everything only it references, and
    /// the structure keys on pages, annotations and XObjects. Marked content
    /// in content streams is left as is. No warning is issued, since this
    /// was asked for. Default `false`: the tree is kept (D34).
    pub drop_structure_tree: bool,
}

/// Merge `inputs` in order into a new document. Limits and strictness come
/// from the first input.
pub fn merge(inputs: &[MergeInput<'_>]) -> Result<Document> {
    merge_with(inputs, &MergeOptions::default())
}

/// [`merge`] with options.
#[inline(never)] // D195: out of line, cold on a first call
pub fn merge_with(inputs: &[MergeInput<'_>], opts: &MergeOptions) -> Result<Document> {
    let merge_opts = opts;
    let opts = inputs
        .first()
        .map_or_else(OpenOptions::default, |i| OpenOptions {
            strict: i.doc.is_strict(),
            limits: i.doc.limits().clone(),
            password: None,
            cid_maps: i.doc.cid_maps().clone(),
            codecs: i.doc.codecs().clone(),
        });
    let mut out = Document::empty(opts);
    let mut leaves: Vec<(ObjId, Dict)> = Vec::new();
    let mut max_version: Option<Vec<u8>> = None;
    let mut oc: Option<Dict> = None;
    let mut shared: Vec<(&Document, IdMap<ObjId>)> = Vec::new();
    let mut outline_tops: Vec<nav::TopItem> = Vec::new();
    let mut dests: BTreeMap<Vec<u8>, Object> = BTreeMap::new();
    let mut acro = form::Acc::default();
    let mut files: BTreeMap<Vec<u8>, Object> = BTreeMap::new();
    let mut files_from: Vec<&Document> = Vec::new();
    let mut field_names: BTreeSet<Vec<u8>> = BTreeSet::new();
    let mut tagged = structure::Acc::default();

    for (n, input) in inputs.iter().enumerate() {
        let src = input.doc;
        let tree = src.page_tree()?;
        let selected: Vec<&Page> = match input.pages {
            None => tree.pages.iter().collect(),
            Some(sel) => sel
                .iter()
                .map(|i| {
                    tree.pages.get(*i).ok_or_else(|| {
                        crate::Error::new(
                            crate::ErrorKind::InvalidArgument,
                            format!(
                                "page index {i} out of range (document has {})",
                                tree.pages.len()
                            ),
                        )
                    })
                })
                .collect::<Result<_>>()?,
        };
        let mut copier = Copier::new(src, &tree.nodes);
        copier.raw_out = true;
        copier.names = nav::named_dests(src);
        // Objects (fonts, images, content) already copied from this same
        // document by an earlier input are reused, not written twice.
        if let Some((_, m)) = shared.iter().find(|(d, _)| std::ptr::eq(*d, src)) {
            copier.map = m.clone();
        }
        // New ids first so links between selected pages can be remapped.
        let mut page_ids = Vec::with_capacity(selected.len());
        for page in &selected {
            let id = out.add_raw(Object::Null)?;
            copier.page_map.entry(page.id).or_insert(id);
            page_ids.push(id);
        }
        let first_page = page_ids.first().copied();
        let plan = form::plan(&mut copier, &selected, &mut field_names, &acro)?;
        // With the tree dropped it is not planned: the input is handled as
        // an untagged one (its structure keys go, nothing is kept).
        let splan = if merge_opts.drop_structure_tree {
            None
        } else {
            structure::plan(
                &mut copier,
                &mut out,
                &selected,
                &page_ids,
                tree.pages.len(),
                &mut tagged,
            )?
        };
        let first_leaf = leaves.len();
        let mut seen = BTreeSet::new();
        for (page, new_id) in selected.iter().zip(page_ids) {
            // A page selected twice: each copy gets its own annotations
            // (they belong to one page, /P). Widgets stay shared, since a
            // field lists each widget once.
            if !seen.insert(page.id) {
                copier.forget_markup();
            }
            let mut dict = copier.page_dict(page, &mut out)?;
            if let Some(k) = splan.as_ref().and_then(|p| p.page_keys.get(&new_id)) {
                dict.insert(Name::from("StructParents"), Object::Integer(*k));
            }
            leaves.push((new_id, dict));
        }
        copier.drain(&mut out)?;
        // /P names a page's first copy; point each annotation at its own.
        for (page, dict) in leaves.get(first_leaf..).unwrap_or_default() {
            set_owner(&mut out, dict, *page);
        }
        if let Some(plan) = &plan {
            form::collect(&mut copier, &mut out, plan, &mut acro)?;
            if plan.renamed > 0 {
                out.warn(Warning::about(
                    WarningCode::RenamedFields,
                    None,
                    format!(
                        "input {}: {} form field(s) renamed (name already used by an earlier input)",
                        n.saturating_add(1),
                        plan.renamed
                    ),
                ))?;
            }
            if plan.cleared_signatures > 0 {
                out.warn(Warning::about(
                    WarningCode::ClearedSignatures,
                    None,
                    format!(
                        "input {}: {} signature(s) removed (merging invalidates them; the empty signature fields are kept)",
                        n.saturating_add(1),
                        plan.cleared_signatures
                    ),
                ))?;
            }
            if plan.has_xfa() {
                out.warn(Warning::about(
                    WarningCode::DroppedAcroform,
                    None,
                    format!(
                        "input {}: XFA form data dropped (AcroForm fields kept)",
                        n.saturating_add(1)
                    ),
                ))?;
            }
        }
        if let Some(splan) = splan {
            // The tree's `/OBJR`s name the first copy of each annotation.
            let first = std::mem::take(&mut copier.first_copies);
            copier.map.extend(first);
            let before = tagged.clashes;
            structure::collect(&mut copier, &mut out, splan, &mut tagged)?;
            let clashes = tagged.clashes.saturating_sub(before);
            if clashes > 0 {
                out.warn(Warning::about(
                    WarningCode::DroppedStructTree,
                    None,
                    format!(
                        "input {}: {clashes} role/class map entr(ies) dropped (name already mapped differently by an earlier input)",
                        n.saturating_add(1)
                    ),
                ))?;
            }
        }
        // Annotations belong to one page (/P), and form fields to one copy,
        // so each copy gets its own.
        let mut streams: IdMap<ObjId> = IdMap::default();
        streams.extend(
            copier
                .map
                .iter()
                .filter(|(old, _)| {
                    !copier.struct_elems.contains(old)
                        && !copier.fields.contains(old)
                        && !is_annotation(src.get(**old))
                })
                .map(|(o, n)| (*o, *n)),
        );
        match shared.iter_mut().find(|(d, _)| std::ptr::eq(*d, src)) {
            Some((_, m)) => m.extend(streams),
            None => shared.push((src, streams)),
        }

        let cat = src.catalog()?;
        let (tops, dropped_items) = nav::copy_outlines(&mut copier, &mut out, cat)?;
        copier.drain(&mut out)?;
        match first_page {
            Some(first) if merge_opts.bookmarks => {
                let given = merge_opts
                    .titles
                    .get(n)
                    .and_then(Option::as_deref)
                    .filter(|t| !t.trim().is_empty())
                    .map(str::to_owned);
                let title = given
                    .or_else(|| {
                        src.metadata()
                            .ok()
                            .and_then(|m| m.title)
                            .filter(|t| !t.trim().is_empty())
                    })
                    .unwrap_or_else(|| format!("Document {}", n.saturating_add(1)));
                outline_tops.push(nav::wrap_input(&mut out, &title, first, tops)?);
            }
            _ => outline_tops.extend(tops),
        }
        if dropped_items > 0 {
            out.warn(Warning::about(
                WarningCode::DroppedOutlines,
                None,
                format!(
                    "input {}: {dropped_items} outline item(s) dropped (target page not in output)",
                    n.saturating_add(1)
                ),
            ))?;
        }
        let mut clashes = 0usize;
        for (name, arr) in std::mem::take(&mut copier.names) {
            if !matches!(arr.first(), Some(Object::Ref(p)) if copier.page_map.contains_key(p)) {
                continue;
            }
            if dests.contains_key(&name) {
                clashes = clashes.saturating_add(1);
                continue;
            }
            let copied = copier.copy(&Object::Array(arr), &mut out)?;
            dests.insert(name, copied);
        }
        copier.drain(&mut out)?;
        if clashes > 0 {
            out.warn(Warning::about(
                WarningCode::DroppedNames,
                None,
                format!(
                    "input {}: {clashes} named destination(s) dropped (name already used by an earlier input; links to them still work)",
                    n.saturating_add(1)
                ),
            ))?;
        }
        // Attachments (D26): once per source document, names made unique.
        let tree = src
            .get_key(cat, b"Names")
            .ok()
            .and_then(Object::as_dict)
            .and_then(|d| d.get(b"EmbeddedFiles"))
            .cloned();
        if let Some(root) = tree
            && !files_from.iter().any(|d| std::ptr::eq(*d, src))
        {
            files_from.push(src);
            let mut renamed = 0usize;
            for (key, value) in nav::name_tree(src, &root) {
                let copied = copier.copy(&value, &mut out)?;
                if matches!(copied, Object::Null) {
                    continue;
                }
                let key = if files.contains_key(&key) {
                    renamed = renamed.saturating_add(1);
                    unique_name(&key, |k| files.contains_key(k))
                } else {
                    key
                };
                files.insert(key, copied);
            }
            copier.drain(&mut out)?;
            if renamed > 0 {
                out.warn(Warning::about(
                    WarningCode::RenamedAttachments,
                    None,
                    format!(
                        "input {}: {renamed} attachment name(s) changed (name already used by an earlier input)",
                        n.saturating_add(1)
                    ),
                ))?;
            }
        }
        if let Some(props) = cat.get(b"OCProperties") {
            let copied = copier.copy(props, &mut out)?;
            copier.drain(&mut out)?;
            merge_oc(&mut oc, &out, &copied);
        }
        note_dropped(src, &out, cat, n, !merge_opts.drop_structure_tree)?;
        if copier.dropped_links > 0 {
            out.warn(Warning::about(
                WarningCode::DroppedLinks,
                None,
                format!(
                    "input {}: {} link annotation(s) dropped (target page not in output)",
                    n.saturating_add(1),
                    copier.dropped_links
                ),
            ))?;
        }
        if copier.dropped_widgets > 0 && cat.get(b"AcroForm").is_none() {
            out.warn(Warning::about(
                WarningCode::DroppedAcroform,
                None,
                format!(
                    "input {}: {} form widget(s) dropped",
                    n.saturating_add(1),
                    copier.dropped_widgets
                ),
            ))?;
        }
        if let Some(v) = input_version(src)
            && max_version.as_ref().is_none_or(|m| v > *m)
        {
            max_version = Some(v);
        }

        if n == 0 {
            let mut carried = Dict::new();
            for key in CARRIED {
                if let Some(v) = cat.get(key) {
                    if key == b"PageMode" && v.as_name() == Some(b"UseOutlines") {
                        // Kept below only if the output has an outline.
                        continue;
                    }
                    carried.insert(Name::new(key), copier.copy(v, &mut out)?);
                }
            }
            let info = match src.trailer().get(b"Info") {
                Some(v) => Some(copier.copy(v, &mut out)?),
                None => None,
            };
            copier.drain(&mut out)?;
            let root = ObjId::new(1, 0);
            if let Some(Object::Dict(c)) = out.overlay().get(&root.num).cloned() {
                let mut c = c;
                for (k, v) in carried.iter() {
                    c.insert(k.clone(), v.clone());
                }
                out.set(root, Object::Dict(c));
            }
            if let Some(Object::Ref(i)) = info {
                out.trailer_mut().insert(Name::from("Info"), Object::Ref(i));
            }
            if let Some(id) = src.trailer().get(b"ID") {
                out.trailer_mut().insert(Name::from("ID"), id.clone());
            }
        }
    }

    build_tree(&mut out, leaves)?;
    let outline_root = nav::write_outline_root(&mut out, outline_tops)?;
    let dest_tree = nav::write_name_tree(&mut out, dests)?;
    let file_tree = nav::write_name_tree(&mut out, files)?;
    let first_mode_outlines = inputs
        .first()
        .and_then(|i| i.doc.catalog().ok())
        .and_then(|c| c.get(b"PageMode"))
        .and_then(Object::as_name)
        == Some(b"UseOutlines");
    {
        let root = ObjId::new(1, 0);
        if let Some(Object::Dict(mut c)) = out.overlay().get(&root.num).cloned() {
            if let Some(o) = outline_root {
                c.insert(Name::from("Outlines"), Object::Ref(o));
                if first_mode_outlines {
                    c.insert(
                        Name::from("PageMode"),
                        Object::Name(Name::from("UseOutlines")),
                    );
                }
            }
            let mut names = Dict::new();
            if let Some(t) = dest_tree {
                names.insert(Name::from("Dests"), Object::Ref(t));
            }
            if let Some(t) = file_tree {
                names.insert(Name::from("EmbeddedFiles"), Object::Ref(t));
            }
            if !names.is_empty() {
                c.insert(Name::from("Names"), Object::Dict(names));
            }
            out.set(root, Object::Dict(c));
        }
    }
    let tags = structure::finish(tagged, &mut out)?;
    if !tags.is_empty() {
        let root = ObjId::new(1, 0);
        if let Some(Object::Dict(mut c)) = out.overlay().get(&root.num).cloned() {
            for (k, v) in tags {
                c.insert(k, v);
            }
            out.set(root, Object::Dict(c));
        }
    }
    if let Some(form) = form::finish(acro, &out) {
        let root = ObjId::new(1, 0);
        if let Some(Object::Dict(mut c)) = out.overlay().get(&root.num).cloned() {
            c.insert(Name::from("AcroForm"), Object::Dict(form));
            out.set(root, Object::Dict(c));
        }
    }
    if let Some(oc) = oc {
        let root = ObjId::new(1, 0);
        if let Some(Object::Dict(mut c)) = out.overlay().get(&root.num).cloned() {
            c.insert(Name::from("OCProperties"), Object::Dict(oc));
            out.set(root, Object::Dict(c));
        }
    }
    if let Some(v) = max_version {
        let root = ObjId::new(1, 0);
        if let Some(Object::Dict(mut c)) = out.overlay().get(&root.num).cloned() {
            c.insert(Name::from("Version"), Object::Name(Name::new(v)));
            out.set(root, Object::Dict(c));
        }
    }
    Ok(out)
}

/// Resolve `o` in the output document to a direct dictionary (copy).
fn out_dict(out: &Document, o: &Object) -> Option<Dict> {
    match o {
        Object::Ref(id) => out.get(*id).ok().and_then(Object::as_dict).cloned(),
        other => other.as_dict().cloned(),
    }
}

/// Resolve `o` in the output document to a direct array (copy).
fn out_array(out: &Document, o: Option<&Object>) -> Vec<Object> {
    match o {
        Some(Object::Array(a)) => a.clone(),
        Some(Object::Ref(id)) => match out.get(*id) {
            Ok(Object::Array(a)) => a.clone(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// Fold one input's (already copied) `/OCProperties` into the output's.
/// `/OCGs` are concatenated; the first input's default config `/D` is the
/// base and later inputs add to its `/ON`, `/OFF`, `/Order`, `/RBGroups` and
/// `/Locked`, with OFF/ON derived from their own `/BaseState` when it differs.
/// Alternate configurations (`/Configs`) are not carried.
pub(crate) fn merge_oc(acc: &mut Option<Dict>, out: &Document, copied: &Object) {
    let Some(props) = out_dict(out, copied) else {
        return;
    };
    let ocgs = out_array(out, props.get(b"OCGs"));
    let d = props
        .get(b"D")
        .and_then(|d| out_dict(out, d))
        .unwrap_or_default();
    let base_off = |d: &Dict| d.get(b"BaseState").and_then(Object::as_name) == Some(b"OFF");
    let list = |d: &Dict, k: &[u8]| out_array(out, d.get(k));

    let Some(acc) = acc else {
        let mut first = Dict::new();
        first.insert(Name::from("OCGs"), Object::Array(ocgs));
        first.insert(Name::from("D"), Object::Dict(d));
        *acc = Some(first);
        return;
    };

    let mut all = out_array(out, acc.get(b"OCGs"));
    all.extend(ocgs.iter().cloned());
    acc.insert(Name::from("OCGs"), Object::Array(all));
    let mut base = acc
        .get(b"D")
        .and_then(Object::as_dict)
        .cloned()
        .unwrap_or_default();
    let (on, off) = (list(&d, b"ON"), list(&d, b"OFF"));
    let states = (base_off(&base), base_off(&d));
    let mut add = |key: &str, items: Vec<Object>| {
        if items.is_empty() {
            return;
        }
        let mut v = out_array(out, base.get(key.as_bytes()));
        v.extend(items);
        base.insert(Name::from(key), Object::Array(v));
    };
    match states {
        (false, true) => add(
            "OFF",
            ocgs.iter().filter(|g| !on.contains(g)).cloned().collect(),
        ),
        (true, false) => add(
            "ON",
            ocgs.iter().filter(|g| !off.contains(g)).cloned().collect(),
        ),
        _ => {
            add("ON", on);
            add("OFF", off);
        }
    }
    for key in ["Order", "RBGroups", "Locked"] {
        add(key, list(&d, key.as_bytes()));
    }
    acc.insert(Name::from("D"), Object::Dict(base));
}

/// The input's version as `b"1.x"`, from its header or catalog.
fn input_version(src: &Document) -> Option<Vec<u8>> {
    let at = src.xref().header_offset;
    let header = src
        .data()
        .get(at..)
        .and_then(|d| d.strip_prefix(b"%PDF-"))
        .and_then(|d| d.get(..3))
        .filter(|v| v.first().is_some_and(u8::is_ascii_digit) && v.get(1) == Some(&b'.'))
        .map(<[u8]>::to_vec);
    let cat = src
        .catalog()
        .ok()
        .and_then(|c| c.get(b"Version"))
        .and_then(Object::as_name)
        .map(<[u8]>::to_vec);
    header.max(cat)
}

fn note_dropped(
    src: &Document,
    out: &Document,
    cat: &Dict,
    n: usize,
    keeps_tree: bool,
) -> Result<()> {
    // Name trees other than /Dests (attachments, JavaScript, …).
    let other_names: Vec<String> = match cat.get(b"Names").map(|v| src.resolve(v)) {
        Some(Ok(Object::Dict(d))) => d
            .iter()
            .map(|(k, _)| k.as_bytes())
            .filter(|k| *k != b"Dests" && *k != b"EmbeddedFiles")
            .map(|k| String::from_utf8_lossy(k).into_owned())
            .collect(),
        Some(_) => vec!["(unreadable)".to_owned()],
        None => Vec::new(),
    };
    if !other_names.is_empty() {
        out.warn(Warning::about(
            WarningCode::DroppedNames,
            None,
            format!(
                "input {}: name trees dropped: {}",
                n.saturating_add(1),
                other_names.join(", ")
            ),
        ))?;
    }
    if keeps_tree
        && cat.get(b"StructTreeRoot").is_some_and(|r| {
            r.as_ref_id()
                .is_none_or(|id| !matches!(src.get(id), Ok(Object::Dict(_))))
        })
    {
        out.warn(Warning::about(
            WarningCode::DroppedStructTree,
            None,
            format!(
                "input {}: unreadable structure tree (tagging) dropped",
                n.saturating_add(1)
            ),
        ))?;
    }
    Ok(())
}

/// `base` with the smallest suffix `_k` (k ≥ 2) that `taken` rejects.
pub(super) fn unique_name(base: &[u8], taken: impl Fn(&[u8]) -> bool) -> Vec<u8> {
    let mut k = 2u64;
    loop {
        let mut c = base.to_vec();
        c.extend_from_slice(format!("_{k}").as_bytes());
        if !taken(&c) {
            return c;
        }
        k = k.saturating_add(1);
    }
}

/// Build a balanced page tree under object 2 and write the leaves.
pub(crate) fn build_tree(out: &mut Document, leaves: Vec<(ObjId, Dict)>) -> Result<()> {
    build_tree_at(out, ObjId::new(2, 0), leaves)
}

/// [`build_tree`] with the root at `root` (an existing or new object).
pub(crate) fn build_tree_at(
    out: &mut Document,
    root: ObjId,
    leaves: Vec<(ObjId, Dict)>,
) -> Result<()> {
    // Each level: (node id, leaf count).
    let mut level: Vec<(ObjId, usize)> = leaves.iter().map(|(id, _)| (*id, 1)).collect();
    let mut parent_of: BTreeMap<ObjId, ObjId> = BTreeMap::new();
    let mut nodes: Vec<(ObjId, Vec<(ObjId, usize)>)> = Vec::new();
    while level.len() > FANOUT {
        let mut next = Vec::new();
        for chunk in level.chunks(FANOUT) {
            let id = out.add(Object::Null)?;
            for (kid, _) in chunk {
                parent_of.insert(*kid, id);
            }
            next.push((id, chunk.iter().map(|(_, c)| *c).sum()));
            nodes.push((id, chunk.to_vec()));
        }
        level = next;
    }
    for (kid, _) in &level {
        parent_of.insert(*kid, root);
    }
    nodes.push((root, level));

    for (id, kids) in nodes {
        let mut d = Dict::new();
        d.insert(Name::from("Type"), Object::Name(Name::from("Pages")));
        if let Some(p) = parent_of.get(&id) {
            d.insert(Name::from("Parent"), Object::Ref(*p));
        }
        let count: usize = kids.iter().map(|(_, c)| *c).sum();
        d.insert(
            Name::from("Kids"),
            Object::Array(kids.iter().map(|(k, _)| Object::Ref(*k)).collect()),
        );
        d.insert(
            Name::from("Count"),
            Object::Integer(i64::try_from(count).unwrap_or(i64::MAX)),
        );
        out.set(id, Object::Dict(d));
    }
    for (id, mut dict) in leaves {
        if let Some(p) = parent_of.get(&id) {
            dict.insert(Name::from("Parent"), Object::Ref(*p));
        }
        out.set(id, Object::Dict(dict));
    }
    Ok(())
}

/// Why merge drops an annotation (see [`Copier::drops_annot`]).
pub(crate) enum Dropped {
    Widget,
    Link,
}

pub(crate) fn is_annotation(o: Result<&Object>) -> bool {
    matches!(o, Ok(Object::Dict(d)) if d.get(b"Rect").is_some() && d.get(b"Subtype").is_some())
}

/// An annotation other than a form widget.
pub(crate) fn is_markup(o: Result<&Object>) -> bool {
    match o {
        Ok(Object::Dict(d)) => {
            d.get(b"Rect").is_some()
                && d.get(b"Subtype")
                    .is_some_and(|t| t.as_name() != Some(b"Widget"))
        }
        _ => false,
    }
}

/// Point `/P` of each annotation (other than widgets) in the page
/// dictionary `dict` at `page`.
pub(crate) fn set_owner(out: &mut Document, dict: &Dict, page: ObjId) {
    let Some(Object::Array(annots)) = dict.get(b"Annots") else {
        return;
    };
    for a in annots {
        let Object::Ref(aid) = a else { continue };
        let Ok(o) = out.get(*aid) else { continue };
        if !is_markup(Ok(o)) {
            continue;
        }
        if let Object::Dict(d) = o
            && d.get(b"P").is_some_and(|p| *p != Object::Ref(page))
        {
            let mut d = d.clone();
            d.insert(Name::from("P"), Object::Ref(page));
            out.set(*aid, Object::Dict(d));
        }
    }
}

/// Deep copy from one source document into the output (also used by
/// [`Document::insert_pages_from`], D119).
pub(crate) struct Copier<'s> {
    src: &'s Document,
    /// Selected source page → its (first) copy.
    pub(crate) page_map: IdMap<ObjId>,
    /// Source object → output object, for everything else.
    pub(crate) map: IdMap<ObjId>,
    /// Allocated but not yet filled.
    queue: VecDeque<(ObjId, ObjId)>,
    pub(crate) dropped_links: usize,
    pub(crate) dropped_widgets: usize,
    /// Named destinations of the source (D24), as explicit arrays.
    pub(crate) names: BTreeMap<Vec<u8>, Vec<Object>>,
    /// Source objects written with a different value (links whose
    /// destination was made explicit).
    overrides: IdMap<Object>,
    /// The source has an `/AcroForm`: widgets are kept (D25).
    keep_widgets: bool,
    /// Never followed, references to them become null: every page-tree
    /// node of the source, pruned form fields and pruned elements.
    blocked: IdSet,
    /// Kept form fields (copied once per input, never shared).
    fields: IdSet,
    /// Structure elements of the source (copied per input, never shared).
    struct_elems: IdSet,
    /// New `/StructParent` keys for annotations (D34).
    struct_parent: IdMap<i64>,
    /// Source annotation → its first copy, for those of a page selected
    /// twice: the copy the structure tree refers to (D160).
    pub(crate) first_copies: IdMap<ObjId>,
    /// New keys for XObjects' `/StructParent(s)`; `None` for an untagged
    /// source (and outside merge), whose keys are dropped.
    pub(crate) xkeys: Option<structure::XKeys>,
    /// The source's structure index (D139): its elements not in
    /// `struct_elems` were skipped by the pruner, and are dropped.
    struct_index: Option<std::sync::Arc<structure::Index>>,
    /// Set while the structure tree is copied: every newly allocated source
    /// object is then recorded in `struct_elems`, so it is not shared with
    /// later inputs of the same doc, and equal attribute objects become one.
    attrs: Option<structure::Attrs>,
    /// When true, `out` is a fresh document with no populated caches, so
    /// `reserve`/`set_raw` can skip cache resets.
    pub(super) raw_out: bool,
}

impl<'s> Copier<'s> {
    pub(crate) fn new(src: &'s Document, tree_nodes: &BTreeSet<ObjId>) -> Self {
        let mut blocked = IdSet::default();
        blocked.extend(tree_nodes.iter().copied());
        Copier {
            src,
            page_map: IdMap::default(),
            map: IdMap::default(),
            queue: VecDeque::new(),
            dropped_links: 0,
            dropped_widgets: 0,
            names: BTreeMap::new(),
            overrides: IdMap::default(),
            keep_widgets: false,
            blocked,
            fields: IdSet::default(),
            struct_elems: IdSet::default(),
            struct_parent: IdMap::default(),
            first_copies: IdMap::default(),
            xkeys: None,
            struct_index: None,
            attrs: None,
            raw_out: false,
        }
    }

    /// The output dictionary for a page: flattened, `/Parent` and
    /// tagging/thread keys removed, annotations filtered.
    pub(crate) fn page_dict(&mut self, page: &Page, out: &mut Document) -> Result<Dict> {
        let mut d = page.dict.clone();
        for key in [&b"Parent"[..], b"StructParents", b"B", b"PieceInfo"] {
            d.remove(key);
        }
        // The page tree says this is a page, whatever a damaged /Type says.
        d.insert(Name::from("Type"), Object::Name(Name::from("Page")));
        if crate::redact::page_box(self.src, page, b"MediaBox").is_none() {
            out.warn(Warning::about(
                WarningCode::MissingMediaBox,
                Some(page.id),
                "page has no valid /MediaBox; using US Letter",
            ))?;
            d.insert(
                Name::from("MediaBox"),
                Object::Array([0, 0, 612, 792].map(Object::Integer).to_vec()),
            );
        }
        if d.get(b"Resources").is_none() {
            d.insert(Name::from("Resources"), Object::Dict(Dict::new()));
        }
        if let Some(annots) = d.remove(b"Annots") {
            let kept = self.filter_annots(&annots)?;
            if !kept.is_empty() {
                d.insert(Name::from("Annots"), Object::Array(kept));
            }
        }
        let mut copied = Dict::new();
        for (k, v) in d.iter() {
            copied.insert(k.clone(), self.copy(v, out)?);
        }
        Ok(copied)
    }

    /// Keep annotations except form widgets of a source without a form and internal links whose target
    /// is not in the output (D16). Internal links that are kept get an
    /// explicit destination (D24). Returned values are in source terms.
    fn filter_annots(&mut self, annots: &Object) -> Result<Vec<Object>> {
        let Object::Array(list) = self.src.resolve(annots)? else {
            return Ok(Vec::new());
        };
        let mut kept = Vec::new();
        for a in list {
            let Some(dict) = self.src.resolve(a)?.as_dict() else {
                continue;
            };
            match self.drops_annot(dict) {
                Some(Dropped::Widget) => {
                    self.dropped_widgets = self.dropped_widgets.saturating_add(1);
                    continue;
                }
                Some(Dropped::Link) => {
                    self.dropped_links = self.dropped_links.saturating_add(1);
                    continue;
                }
                None => {}
            }
            if dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Link") {
                match self.target(dict) {
                    (nav::Target::Other | nav::Target::Lost, _) => {}
                    (nav::Target::Page(arr), action) => {
                        let rewritten = Object::Dict(Self::with_explicit(dict, arr, action));
                        match a {
                            Object::Ref(id) if !self.map.contains_key(id) => {
                                self.overrides.insert(*id, rewritten);
                            }
                            Object::Ref(_) => {}
                            _ => {
                                kept.push(rewritten);
                                continue;
                            }
                        }
                    }
                }
            }
            kept.push(a.clone());
        }
        Ok(kept)
    }

    /// Whether [`Self::filter_annots`] drops annotation `dict`, and why:
    /// a form widget of a source without a form, or an internal link
    /// whose target is not in the output.
    pub(crate) fn drops_annot(&self, dict: &Dict) -> Option<Dropped> {
        match dict.get(b"Subtype").and_then(Object::as_name) {
            Some(b"Widget") if !self.keep_widgets => Some(Dropped::Widget),
            Some(b"Link") if matches!(self.target(dict).0, nav::Target::Lost) => {
                Some(Dropped::Link)
            }
            _ => None,
        }
    }

    /// Copy a value, allocating output objects for references it reaches.
    pub(crate) fn copy(&mut self, v: &Object, out: &mut Document) -> Result<Object> {
        Ok(match v {
            Object::Ref(id) => self.copy_ref(*id, out)?,
            Object::Array(a) => {
                let mut c = Vec::with_capacity(a.len());
                for x in a {
                    c.push(self.copy(x, out)?);
                }
                Object::Array(c)
            }
            Object::Dict(d) => Object::Dict(self.copy_dict(d, out)?),
            Object::Stream(s) => Object::Stream(Box::new(self.copy_stream(s, out)?)),
            other => other.clone(),
        })
    }

    fn copy_dict(&mut self, d: &Dict, out: &mut Document) -> Result<Dict> {
        // Keys of a dictionary are unique, so no lookup per key.
        let mut c = Dict::with_capacity(d.len());
        for (k, v) in d.iter() {
            c.push_new(k.clone(), self.copy(v, out)?);
        }
        Ok(c)
    }

    fn copy_stream(&mut self, s: &Stream, out: &mut Document) -> Result<Stream> {
        let len = self.src.raw(s)?.len();
        // Bytes still in a source buffer are shared, not copied (#53).
        let data = match &s.data {
            StreamData::Raw { offset, len } => StreamData::Shared {
                buf: self.src.shared_data(),
                offset: *offset,
                len: *len,
            },
            shared @ StreamData::Shared { .. } => shared.clone(),
            StreamData::Owned { bytes, encoded } => StreamData::Owned {
                bytes: bytes.clone(),
                encoded: *encoded,
            },
        };
        let mut dict = s.dict.clone();
        // An indirect /Length would drag in an object the writer discards.
        dict.insert(
            Name::from("Length"),
            Object::Integer(i64::try_from(len).unwrap_or(i64::MAX)),
        );
        Ok(Stream {
            dict: self.copy_dict(&dict, out)?,
            data,
        })
    }

    fn copy_ref(&mut self, id: ObjId, out: &mut Document) -> Result<Object> {
        if let Some(p) = self.page_map.get(&id) {
            return Ok(Object::Ref(*p));
        }
        if self.blocked.contains(&id)
            || self
                .struct_index
                .as_ref()
                .is_some_and(|ix| ix.has(id) && !self.struct_elems.contains(&id))
        {
            return Ok(Object::Null);
        }
        if let Some(n) = self.map.get(&id) {
            return Ok(Object::Ref(*n));
        }
        let src = self.src;
        let source = src.get(id)?;
        if matches!(source, Object::Null) {
            return Ok(Object::Null);
        }
        // While the tree is copied, an attribute object equal to one copied
        // before is that one (D250).
        let mut key = None;
        if let Some(attrs) = &self.attrs {
            key = structure::Attrs::key(source).filter(|_| !self.overrides.contains_key(&id));
            if let Some(n) = key.as_deref().and_then(|k| attrs.get(k)) {
                self.map.insert(id, n);
                self.struct_elems.insert(id);
                return Ok(Object::Ref(n));
            }
        }
        // Filled by `drain`; nothing reads it before.
        let new = if self.raw_out {
            out.reserve()?
        } else {
            out.add(Object::Null)?
        };
        self.map.insert(id, new);
        if let Some(attrs) = &mut self.attrs {
            self.struct_elems.insert(id);
            if let Some(key) = key {
                attrs.add(key, new);
            }
        }
        self.queue.push_back((id, new));
        Ok(Object::Ref(new))
    }

    /// An XObject's `/StructParent(s)` gets a new key with its entry, or
    /// goes: the source's would name some other entry of the output's.
    fn rekey_xobject(&mut self, d: &mut Dict) {
        for key in ["StructParent", "StructParents"] {
            if let Some(Object::Integer(k)) = d.remove(key.as_bytes())
                && let Some(nk) = self.xkeys.as_mut().and_then(|x| x.add(k))
            {
                d.insert(Name::from(key), Object::Integer(nk));
            }
        }
    }

    /// Forget the copies of annotations other than widgets, so the next
    /// page that reaches them gets its own; returns the forgotten copies.
    /// (Rebuilt with `extend`: `BTreeMap::retain` costs WASM size, D119.)
    pub(crate) fn forget_markup(&mut self) -> Vec<ObjId> {
        let mut forgotten = Vec::new();
        let old = std::mem::take(&mut self.map);
        let src = self.src;
        let first = &mut self.first_copies;
        self.map.extend(old.into_iter().filter(|(o, n)| {
            let keep = !is_markup(src.get(*o));
            if !keep {
                forgotten.push(*n);
                first.entry(*o).or_insert(*n);
            }
            keep
        }));
        forgotten
    }

    /// Fill every allocated object (iterative, so deep graphs can't
    /// overflow the stack through references).
    pub(crate) fn drain(&mut self, out: &mut Document) -> Result<()> {
        while let Some((old, new)) = self.queue.pop_front() {
            // Cloned only when the object is changed below.
            let src = self.src;
            let mut obj: Cow<'_, Object> = match self.overrides.get(&old) {
                Some(o) => Cow::Owned(o.clone()),
                None => Cow::Borrowed(src.get(old)?),
            };
            if let Object::Dict(d) = &*obj
                && d.get(b"StructParent").is_some()
                && d.get(b"Rect").is_some()
                && d.get(b"Subtype").is_some()
                && let Object::Dict(d) = obj.to_mut()
            {
                // An annotation keeps a `/StructParent` only with a new key:
                // the source's would name some other entry of the output's
                // parent tree. Only the first copy of one is in the tree.
                match self.struct_parent.get(&old) {
                    Some(k) if self.first_copies.get(&old).is_none_or(|f| *f == new) => {
                        d.insert(Name::from("StructParent"), Object::Integer(*k));
                    }
                    _ => {
                        d.remove(b"StructParent");
                    }
                }
            }
            if let Object::Stream(st) = &*obj
                && matches!(
                    st.dict.get(b"Subtype").and_then(Object::as_name),
                    Some(b"Form" | b"Image")
                )
                && (st.dict.get(b"StructParent").is_some()
                    || st.dict.get(b"StructParents").is_some())
                && let Object::Stream(st) = obj.to_mut()
            {
                self.rekey_xobject(&mut st.dict);
            }
            let copied = self.copy(&obj, out)?;
            if self.raw_out {
                out.set_raw(new, copied);
            } else {
                out.set(new, copied);
            }
        }
        // Merge and `insert_pages_from` both copy through here.
        out.inherit_damage(self.src);
        Ok(())
    }
}
