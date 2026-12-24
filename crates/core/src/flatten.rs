//! Flattening (D31, D61): draw annotations' normal appearances into the
//! page content, then remove the annotations.
//!
//! Each annotation's `/AP /N` (the `/AS` state of a sub-dictionary) is
//! placed as a form XObject with the matrix that maps its transformed
//! `/BBox` onto `/Rect` (ISO 32000-1 §12.5.5). The page's existing content
//! is wrapped in `q`/`Q` so an unbalanced graphics state can't leak into
//! the drawn appearances; a page flattened before reuses that wrap rather
//! than nesting another. Hidden or no-view annotations (`/F` bits 2 and 6)
//! and annotations without an appearance are removed without drawing.
//!
//! Widgets are chosen by field ([`FlattenOptions::fields`]); `/AcroForm`
//! is removed once no field is left. Other annotations are drawn only when
//! [`FlattenOptions::annotations`] asks for them (D61): a flattened
//! annotation's `/Popup` goes with it, and `/Link` and `/Popup`
//! annotations are never drawn. The annotation's `/CA` is not applied on
//! top of its appearance, as viewers (pdf.js) don't either; Quire's own
//! appearances already carry their opacity (D32). An annotation in an
//! optional-content group keeps it, as `/OC … BDC` marked content.

use std::collections::BTreeSet;

use crate::annots::Annotation;
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dict, Name, ObjId, Object, Stream, StreamData};
use crate::pagetree::Page;

const F_HIDDEN: i64 = 1 << 1;
const F_NO_VIEW: i64 = 1 << 5;
/// Deepest `/Parent` chain followed when pruning emptied fields.
const MAX_DEPTH: usize = 64;

/// What [`Document::flatten`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlattenReport {
    /// Annotations drawn into page content.
    pub drawn: usize,
    /// Annotations removed without drawing (hidden, or no appearance).
    pub removed: usize,
}

/// Which annotations other than widgets [`Document::flatten_with`] draws.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum AnnotFlatten {
    /// None: only widgets are flattened.
    #[default]
    None,
    /// Every annotation except `/Widget`, `/Link` and `/Popup`.
    All,
    /// Annotations with these `/Subtype` names (`Square`, `Ink`, …).
    /// `Widget`, `Link` and `Popup` are ignored.
    Subtypes(Vec<String>),
}

/// Options for [`Document::flatten_with`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FlattenOptions {
    /// Terminal fields (fully qualified names) whose widgets are drawn, or
    /// `None` for every widget. `Some(vec![])` leaves forms alone.
    pub fields: Option<Vec<String>>,
    /// Other annotations to draw.
    pub annotations: AnnotFlatten,
}

/// What [`Document::flatten_with`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FlattenSummary {
    /// Form widgets.
    pub fields: FlattenReport,
    /// Other annotations.
    pub annotations: FlattenReport,
}

/// Which non-widget annotations a pass draws.
enum Sel<'a> {
    None,
    All,
    Subtypes(&'a [String]),
    Ids(&'a BTreeSet<ObjId>),
}

impl Sel<'_> {
    fn matches(&self, id: Option<ObjId>, subtype: &[u8]) -> bool {
        if matches!(subtype, b"Widget" | b"Link" | b"Popup") {
            return false;
        }
        match self {
            Sel::None => false,
            Sel::All => true,
            Sel::Subtypes(list) => list.iter().any(|s| s.as_bytes() == subtype),
            Sel::Ids(ids) => id.is_some_and(|id| ids.contains(&id)),
        }
    }
}

/// One appearance to draw: the form, its placement and its `/OC`.
struct Draw {
    ap: Object,
    matrix: [f64; 6],
    oc: Option<Object>,
}

impl Document {
    /// Flatten the named terminal fields (fully qualified names), or every
    /// widget of the document when `names` is `None`. Other annotations
    /// are left alone; see [`Document::flatten_with`].
    pub fn flatten(&mut self, names: Option<&[String]>) -> Result<FlattenReport> {
        let opts = FlattenOptions {
            fields: names.map(<[String]>::to_vec),
            annotations: AnnotFlatten::None,
        };
        Ok(self.flatten_with(&opts)?.fields)
    }

    /// Flatten widgets and, per `opts.annotations`, other annotations
    /// (D61). Unknown field names throw `invalid-argument`.
    pub fn flatten_with(&mut self, opts: &FlattenOptions) -> Result<FlattenSummary> {
        let located = self.located_fields()?;
        let (targets, fields): (Option<BTreeSet<ObjId>>, Vec<ObjId>) = match &opts.fields {
            None => (None, located.iter().map(|(id, _, _)| *id).collect()),
            Some(names) => {
                let mut widgets = BTreeSet::new();
                let mut fields = Vec::new();
                for n in names {
                    let (id, _, ws) =
                        located
                            .iter()
                            .find(|(_, name, _)| name == n)
                            .ok_or_else(|| {
                                Error::new(
                                    ErrorKind::InvalidArgument,
                                    format!("no field named '{n}'"),
                                )
                            })?;
                    widgets.extend(ws.iter().copied());
                    fields.push(*id);
                }
                (Some(widgets), fields)
            }
        };
        let sel = match &opts.annotations {
            AnnotFlatten::None => Sel::None,
            AnnotFlatten::All => Sel::All,
            AnnotFlatten::Subtypes(s) => Sel::Subtypes(s),
        };
        let pages = self.page_tree()?.pages.clone();
        let summary = self.flatten_pages(&pages, targets.as_ref(), &sel)?;
        match (&opts.fields, targets) {
            (None, _) => self.drop_acroform()?,
            (Some(names), Some(_)) if !names.is_empty() => self.prune_fields(&fields)?,
            _ => {}
        }
        Ok(summary)
    }

    /// Add `annot` to page `page` (0-based) and draw it into the page
    /// content at once, leaving no annotation (D61's content mode). It
    /// looks exactly as [`Document::add_annotation`] would show it.
    ///
    /// A page whose content uses a filter Quire can't decode is refused
    /// (`unsupported`): viewers stop at such a stream, so a drawing after
    /// it would not show. Add an annotation instead.
    pub fn draw_annotation(&mut self, page: usize, annot: &Annotation) -> Result<()> {
        if matches!(
            annot.kind,
            crate::AnnotKind::Popup { .. }
                | crate::AnnotKind::Reply { .. }
                | crate::AnnotKind::FileAttachment { .. }
        ) {
            return Err(Error::new(
                ErrorKind::InvalidArgument,
                "pop-ups, replies and file attachments are annotations: they can't be drawn \
                 into the page content",
            ));
        }
        if let Some(pg) = self.page_tree()?.pages.get(page)
            && !self.content_decodable(&pg.dict)
        {
            return Err(Error::new(
                ErrorKind::Unsupported,
                "page content uses a filter Quire can't decode; viewers would hide a drawing \
                 after it, so add an annotation instead",
            ));
        }
        let id = self.add_annotation(page, annot)?;
        let pg = self
            .page_tree()?
            .pages
            .get(page)
            .cloned()
            .ok_or_else(|| Error::new(ErrorKind::Internal, "page vanished"))?;
        let mut ids = BTreeSet::new();
        ids.insert(id);
        self.flatten_pages(&[pg], Some(&BTreeSet::new()), &Sel::Ids(&ids))?;
        Ok(())
    }

    /// Whether every stream of the page's `/Contents` uses known filters.
    fn content_decodable(&self, page: &Dict) -> bool {
        let streams = match self.get_key(page, b"Contents") {
            Ok(Object::Array(a)) => a.clone(),
            Ok(Object::Null) | Err(_) => return true,
            Ok(other) => vec![other.clone()],
        };
        streams.iter().all(|c| match self.resolve(c) {
            Ok(Object::Stream(s)) => crate::filters::known(&s.dict),
            _ => true,
        })
    }

    /// Draw and remove, on `pages`, the widgets in `widgets` (every widget
    /// when `None`) and the other annotations `sel` picks.
    fn flatten_pages(
        &mut self,
        pages: &[Page],
        widgets: Option<&BTreeSet<ObjId>>,
        sel: &Sel<'_>,
    ) -> Result<FlattenSummary> {
        let mut summary = FlattenSummary::default();
        for page in pages {
            let Ok(Object::Array(annots)) = self.get_key(&page.dict, b"Annots").cloned() else {
                continue;
            };
            let mut keep: Vec<(Object, Option<Dict>)> = Vec::with_capacity(annots.len());
            let mut draws: Vec<Draw> = Vec::new();
            let mut gone: BTreeSet<ObjId> = BTreeSet::new();
            let mut popups: BTreeSet<ObjId> = BTreeSet::new();
            for a in annots {
                let id = a.as_ref_id();
                let Some(d) = self.resolve(&a).ok().and_then(Object::as_dict).cloned() else {
                    keep.push((a, None));
                    continue;
                };
                let subtype = d
                    .get(b"Subtype")
                    .and_then(|s| self.resolve(s).ok())
                    .and_then(Object::as_name)
                    .unwrap_or_default()
                    .to_vec();
                let is_widget = subtype == b"Widget";
                let report = if is_widget {
                    let hit = match (widgets, id) {
                        (None, _) => true,
                        (Some(t), Some(id)) => t.contains(&id),
                        (Some(_), None) => false,
                    };
                    hit.then_some(&mut summary.fields)
                } else {
                    sel.matches(id, &subtype)
                        .then_some(&mut summary.annotations)
                };
                let Some(report) = report else {
                    keep.push((a, Some(d)));
                    continue;
                };
                match self.placement(&d) {
                    Some((ap, matrix)) => {
                        let oc = d.get(b"OC").cloned();
                        draws.push(Draw { ap, matrix, oc });
                        report.drawn = report.drawn.saturating_add(1);
                    }
                    None => report.removed = report.removed.saturating_add(1),
                }
                if !is_widget {
                    gone.extend(id);
                    popups.extend(d.get(b"Popup").and_then(Object::as_ref_id));
                }
            }
            // A flattened annotation's pop-up goes with it.
            let before = keep.len();
            keep.retain(|(a, d)| {
                let id = a.as_ref_id();
                let parent = d
                    .as_ref()
                    .filter(|d| d.get(b"Subtype").and_then(Object::as_name) == Some(b"Popup"))
                    .and_then(|d| d.get(b"Parent"))
                    .and_then(Object::as_ref_id);
                !(id.is_some_and(|id| popups.contains(&id))
                    || parent.is_some_and(|p| gone.contains(&p)))
            });
            let dropped_popups = keep.len() != before;
            if draws.is_empty() && !dropped_popups && keep.len() == annots_len(self, page.id) {
                continue;
            }
            let keep = keep.into_iter().map(|(a, _)| a).collect();
            self.rewrite_page(page.id, &page.dict, keep, draws)?;
        }
        Ok(summary)
    }

    /// Terminal fields as (id, qualified name, widgets).
    fn located_fields(&self) -> Result<Vec<(ObjId, String, Vec<ObjId>)>> {
        Ok(self
            .locate_fields()
            .iter()
            .map(|f| (f.id, f.name.clone(), f.widgets.clone()))
            .collect())
    }

    /// The appearance to draw for widget `d` and the matrix placing it, or
    /// `None` when it is hidden or has nothing to draw.
    pub(crate) fn placement(&self, d: &Dict) -> Option<(Object, [f64; 6])> {
        let flags = match self.get_key(d, b"F") {
            Ok(Object::Integer(f)) => *f,
            _ => 0,
        };
        if flags & (F_HIDDEN | F_NO_VIEW) != 0 {
            return None;
        }
        let ap = self.get_key(d, b"AP").ok()?.as_dict()?;
        let n = ap.get(b"N")?;
        let n = match self.resolve(n).ok()? {
            Object::Dict(states) => {
                let state = self.get_key(d, b"AS").ok()?.as_name()?;
                states.get(state)?.clone()
            }
            Object::Stream(_) => n.clone(),
            _ => return None,
        };
        let Object::Stream(s) = self.resolve(&n).ok()? else {
            return None;
        };
        let rect = self.numbers(d, b"Rect")?;
        let bbox = self.numbers(&s.dict, b"BBox")?;
        let r = rect.get(..4)?;
        let b = [*bbox.first()?, *bbox.get(1)?, *bbox.get(2)?, *bbox.get(3)?];
        let m = match self.numbers(&s.dict, b"Matrix") {
            Some(m) if m.len() >= 6 => [
                *m.first()?,
                *m.get(1)?,
                *m.get(2)?,
                *m.get(3)?,
                *m.get(4)?,
                *m.get(5)?,
            ],
            _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        };
        let (rx0, rx1) = minmax(*r.first()?, *r.get(2)?);
        let (ry0, ry1) = minmax(*r.get(1)?, *r.get(3)?);
        let mut xs = Vec::with_capacity(4);
        let mut ys = Vec::with_capacity(4);
        for (x, y) in [(b[0], b[1]), (b[2], b[1]), (b[0], b[3]), (b[2], b[3])] {
            xs.push(m[0] * x + m[2] * y + m[4]);
            ys.push(m[1] * x + m[3] * y + m[5]);
        }
        let bx0 = xs.iter().copied().fold(f64::INFINITY, f64::min);
        let bx1 = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let by0 = ys.iter().copied().fold(f64::INFINITY, f64::min);
        let by1 = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let (bw, bh) = (bx1 - bx0, by1 - by0);
        if !(bw.is_finite() && bh.is_finite()) || bw.abs() < 1e-9 || bh.abs() < 1e-9 {
            return None;
        }
        let sx = (rx1 - rx0) / bw;
        let sy = (ry1 - ry0) / bh;
        let a = [sx, 0.0, 0.0, sy, rx0 - sx * bx0, ry0 - sy * by0];
        a.iter().all(|v| v.is_finite()).then_some((n, a))
    }

    pub(crate) fn numbers(&self, d: &Dict, key: &[u8]) -> Option<Vec<f64>> {
        let Object::Array(a) = self.get_key(d, key).ok()? else {
            return None;
        };
        a.iter()
            .map(|v| match self.resolve(v).ok()? {
                Object::Integer(i) => Some(*i as f64),
                Object::Real(r) => Some(*r),
                _ => None,
            })
            .collect()
    }

    /// Set the page's kept annotations and draw `draws` over its content.
    fn rewrite_page(
        &mut self,
        page: ObjId,
        inherited: &Dict,
        keep: Vec<Object>,
        draws: Vec<Draw>,
    ) -> Result<()> {
        let Some(mut pd) = self.get(page)?.as_dict().cloned() else {
            return Ok(());
        };
        if keep.is_empty() {
            pd.remove(b"Annots");
        } else {
            match pd.get(b"Annots") {
                // An indirect array is rewritten in place so other
                // references to it stay valid.
                Some(Object::Ref(r)) => {
                    let r = *r;
                    self.set(r, Object::Array(keep));
                }
                _ => {
                    pd.insert(Name::from("Annots"), Object::Array(keep));
                }
            }
        }
        if !draws.is_empty() {
            let mut res = self
                .get_key(inherited, b"Resources")
                .ok()
                .and_then(Object::as_dict)
                .cloned()
                .unwrap_or_default();
            let sub = |doc: &Document, res: &Dict, key: &[u8]| {
                res.get(key)
                    .and_then(|x| doc.resolve(x).ok())
                    .and_then(Object::as_dict)
                    .cloned()
                    .unwrap_or_default()
            };
            let mut xo = sub(self, &res, b"XObject");
            let mut props = sub(self, &res, b"Properties");
            let free = |d: &Dict, prefix: &str, k: &mut u32| loop {
                *k = k.saturating_add(1);
                let n = format!("{prefix}{k}");
                if d.get(n.as_bytes()).is_none() {
                    break n;
                }
            };

            let mut contents = self.content_streams(&pd)?;
            // Reuse an earlier flatten's wrap: the closing `Q` and the
            // draws after it are the last stream, so new draws join it.
            let mut body = match self.flattened_tail(&contents) {
                Some(tail) => {
                    contents.pop();
                    tail
                }
                None => {
                    // Close what the content leaves open first, so the `Q`
                    // pops the wrapper and a `cm` or clip it sets outside
                    // any `q` doesn't move or hide the draws (D124).
                    let mut tail = self.content_closers(&contents);
                    tail.extend_from_slice(b"Q\n");
                    contents.insert(0, Object::Ref(self.add(owned_stream(b"q\n".to_vec()))?));
                    tail
                }
            };
            let (mut kx, mut kp) = (0u32, 0u32);
            for Draw { ap, matrix, oc } in draws {
                let ap = self.as_form(ap)?;
                let name = free(&xo, "QFlat", &mut kx);
                xo.insert(Name::from(name.as_str()), ap);
                let mut line = String::new();
                let tag = oc.map(|oc| {
                    let tag = free(&props, "QOC", &mut kp);
                    props.insert(Name::from(tag.as_str()), oc);
                    tag
                });
                if let Some(tag) = &tag {
                    line.push_str(&format!("/OC /{tag} BDC "));
                }
                line.push_str("q ");
                for v in matrix {
                    line.push_str(&fmt(v));
                    line.push(' ');
                }
                line.push_str(&format!("cm /{name} Do Q"));
                if tag.is_some() {
                    line.push_str(" EMC");
                }
                line.push('\n');
                body.extend_from_slice(line.as_bytes());
            }
            res.insert(Name::from("XObject"), Object::Dict(xo));
            if !props.is_empty() {
                res.insert(Name::from("Properties"), Object::Dict(props));
            }
            pd.insert(Name::from("Resources"), Object::Dict(res));
            contents.push(Object::Ref(self.add(owned_stream(body))?));
            pd.insert(Name::from("Contents"), Object::Array(contents));
        }
        self.set(page, Object::Dict(pd));
        Ok(())
    }

    /// The entries of `page`'s `/Contents`, a stream or an array of them,
    /// that are streams. Only those belong in the array; readers skip
    /// anything else (a damaged file's missing object), and qpdf reports it.
    pub(crate) fn content_streams(&self, page: &Dict) -> Result<Vec<Object>> {
        let mut contents = match page.get(b"Contents") {
            Some(c @ Object::Ref(_)) => match self.resolve(c)? {
                Object::Array(a) => a.clone(),
                _ => vec![c.clone()],
            },
            Some(Object::Array(a)) => a.clone(),
            _ => Vec::new(),
        };
        contents.retain(|c| matches!(self.resolve(c), Ok(Object::Stream(_))));
        Ok(contents)
    }

    /// `content::closers` of the page content `contents`, written out with
    /// a trailing newline; empty when nothing is left open or a stream
    /// can't be decoded (viewers stop at such a stream anyway).
    fn content_closers(&self, contents: &[Object]) -> Vec<u8> {
        let mut all = Vec::new();
        for c in contents {
            if let Ok(Object::Stream(s)) = self.resolve(c) {
                let Ok(b) = self.decoded(s) else {
                    return Vec::new();
                };
                all.extend_from_slice(&b);
                all.push(b'\n');
            }
        }
        let close = crate::content::closers(&crate::content::parse(&all));
        if close.is_empty() {
            return Vec::new();
        }
        let mut out = crate::content::write(&close);
        out.push(b'\n');
        out
    }

    /// The bytes of `contents`' last stream when an earlier flatten wrote
    /// it: the first stream is `q` alone, and the last is a `Q` (after the
    /// content's closers: `n`, `ET`, `Q`s and `EMC`s) followed only by
    /// appearance draws. New draws can then be appended to it without
    /// wrapping the page again.
    fn flattened_tail(&self, contents: &[Object]) -> Option<Vec<u8>> {
        let (first, last) = (contents.first()?, contents.last()?);
        if contents.len() < 2 {
            return None;
        }
        let bytes = |o: &Object| match self.resolve(o).ok()? {
            Object::Stream(s) => self.decoded(s).ok(),
            _ => None,
        };
        if bytes(first)?.trim_ascii() != b"q" {
            return None;
        }
        let tail = bytes(last)?;
        let ops = crate::content::parse(&tail);
        let (mut head, mut rest) = ops.split_first()?;
        for closer in [&b"n"[..], b"ET"] {
            if head.operator() == closer {
                (head, rest) = rest.split_first()?;
            }
        }
        let ok = matches!(head.operator(), b"Q" | b"EMC")
            && rest
                .iter()
                .all(|o| matches!(o.operator(), b"q" | b"Q" | b"cm" | b"Do" | b"BDC" | b"EMC"));
        ok.then_some(tail)
    }

    /// `ap` as a reference to a form XObject (adds `/Subtype /Form` where
    /// it is missing).
    fn as_form(&mut self, ap: Object) -> Result<Object> {
        let Object::Stream(s) = self.resolve(&ap)?.clone() else {
            return Ok(ap);
        };
        let ok = s.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Form");
        match (ok, ap) {
            (true, r @ Object::Ref(_)) => Ok(r),
            (_, ap) => {
                let mut s = s;
                s.dict
                    .insert(Name::from("Type"), Object::Name(Name::from("XObject")));
                s.dict
                    .insert(Name::from("Subtype"), Object::Name(Name::from("Form")));
                match ap {
                    Object::Ref(id) => {
                        self.set(id, Object::Stream(s));
                        Ok(Object::Ref(id))
                    }
                    _ => Ok(Object::Ref(self.add(Object::Stream(s))?)),
                }
            }
        }
    }

    fn catalog_id(&self) -> Result<ObjId> {
        self.trailer()
            .get(b"Root")
            .and_then(Object::as_ref_id)
            .ok_or_else(|| Error::new(ErrorKind::Internal, "no catalog reference"))
    }

    fn drop_acroform(&mut self) -> Result<()> {
        let root = self.catalog_id()?;
        let mut cat = self.catalog()?.clone();
        if cat.remove(b"AcroForm").is_some() {
            self.set(root, Object::Dict(cat));
        }
        Ok(())
    }

    /// Remove `fields` from the hierarchy; parents left without kids go
    /// too. `/AcroForm` goes when `/Fields` empties.
    pub(crate) fn prune_fields(&mut self, fields: &[ObjId]) -> Result<()> {
        let mut gone: BTreeSet<ObjId> = BTreeSet::new();
        for f in fields {
            let mut at = *f;
            for _ in 0..MAX_DEPTH {
                gone.insert(at);
                let Some(p) = self
                    .get(at)?
                    .as_dict()
                    .and_then(|d| d.get(b"Parent"))
                    .and_then(Object::as_ref_id)
                else {
                    break;
                };
                let Some(mut pd) = self.get(p)?.as_dict().cloned() else {
                    break;
                };
                let kids: Vec<Object> = match self.get_key(&pd, b"Kids") {
                    Ok(Object::Array(k)) => k
                        .iter()
                        .filter(|k| k.as_ref_id().is_none_or(|r| !gone.contains(&r)))
                        .cloned()
                        .collect(),
                    _ => Vec::new(),
                };
                let empty = kids.is_empty();
                pd.insert(Name::from("Kids"), Object::Array(kids));
                self.set(p, Object::Dict(pd));
                if !empty {
                    break;
                }
                at = p;
            }
        }
        let Some(acro) = self.acroform() else {
            return Ok(());
        };
        let left: Vec<Object> = match self.get_key(acro, b"Fields") {
            Ok(Object::Array(a)) => a
                .iter()
                .filter(|o| o.as_ref_id().is_none_or(|r| !gone.contains(&r)))
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        if left.is_empty() {
            return self.drop_acroform();
        }
        let mut acro = acro.clone();
        acro.insert(Name::from("Fields"), Object::Array(left));
        let root = self.catalog_id()?;
        let mut cat = self.catalog()?.clone();
        match cat.get(b"AcroForm") {
            Some(Object::Ref(a)) => {
                let a = *a;
                self.set(a, Object::Dict(acro));
            }
            _ => {
                cat.insert(Name::from("AcroForm"), Object::Dict(acro));
                self.set(root, Object::Dict(cat));
            }
        }
        Ok(())
    }
}

fn annots_len(doc: &Document, page: ObjId) -> usize {
    let Ok(Object::Dict(d)) = doc.get(page) else {
        return 0;
    };
    match doc.get_key(d, b"Annots") {
        Ok(Object::Array(a)) => a.len(),
        _ => 0,
    }
}

fn minmax(a: f64, b: f64) -> (f64, f64) {
    if a <= b { (a, b) } else { (b, a) }
}

/// A new, not yet encoded stream holding `bytes`.
pub(crate) fn owned_stream(bytes: Vec<u8>) -> Object {
    Object::Stream(Box::new(Stream {
        dict: Dict::new(),
        data: StreamData::Owned {
            bytes,
            encoded: false,
        },
    }))
}

fn fmt(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" || s.is_empty() {
        "0".to_owned()
    } else {
        s.to_owned()
    }
}
