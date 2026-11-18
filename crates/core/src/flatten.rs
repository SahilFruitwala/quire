//! Form flattening (D31): draw widgets' normal appearances into the page
//! content, then remove the widgets and their fields.
//!
//! Each widget's `/AP /N` (the `/AS` state of a sub-dictionary) is placed as
//! a form XObject with the matrix that maps its transformed `/BBox` onto
//! `/Rect` (ISO 32000-1 §12.5.5). The page's existing content is wrapped in
//! `q`/`Q` so an unbalanced graphics state can't leak into the drawn
//! appearances. Hidden or no-view widgets (`/F` bits 2 and 6) and widgets
//! without an appearance are removed without drawing. Annotations that are
//! not widgets are left alone. `/AcroForm` is removed once no field is left.

use std::collections::BTreeSet;

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dict, Name, ObjId, Object, Stream, StreamData};

const F_HIDDEN: i64 = 1 << 1;
const F_NO_VIEW: i64 = 1 << 5;
/// Deepest `/Parent` chain followed when pruning emptied fields.
const MAX_DEPTH: usize = 64;

/// What [`Document::flatten`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlattenReport {
    /// Widgets drawn into page content.
    pub drawn: usize,
    /// Widgets removed without drawing (hidden, or no appearance).
    pub removed: usize,
}

impl Document {
    /// Flatten the named terminal fields (fully qualified names), or every
    /// widget of the document when `names` is `None`.
    pub fn flatten(&mut self, names: Option<&[String]>) -> Result<FlattenReport> {
        let located = self.located_fields()?;
        let (targets, fields): (Option<BTreeSet<ObjId>>, Vec<ObjId>) = match names {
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

        let mut report = FlattenReport::default();
        let pages = self.page_tree()?.pages.clone();
        for page in &pages {
            let Ok(Object::Array(annots)) = self.get_key(&page.dict, b"Annots").cloned() else {
                continue;
            };
            let mut keep = Vec::with_capacity(annots.len());
            let mut draws: Vec<(Object, [f64; 6])> = Vec::new();
            for a in annots {
                let id = a.as_ref_id();
                let Some(d) = self.resolve(&a).ok().and_then(Object::as_dict).cloned() else {
                    keep.push(a);
                    continue;
                };
                let is_widget = d.get(b"Subtype").and_then(Object::as_name) == Some(b"Widget");
                let targeted = match (&targets, id) {
                    (None, _) => is_widget,
                    (Some(t), Some(id)) => t.contains(&id),
                    (Some(_), None) => false,
                };
                if !targeted {
                    keep.push(a);
                    continue;
                }
                match self.placement(&d) {
                    Some(p) => {
                        draws.push(p);
                        report.drawn = report.drawn.saturating_add(1);
                    }
                    None => report.removed = report.removed.saturating_add(1),
                }
            }
            if keep.len() == annots_len(self, page.id) {
                continue;
            }
            self.rewrite_page(page.id, &page.dict, keep, draws)?;
        }

        match targets {
            None => self.drop_acroform()?,
            Some(_) => self.prune_fields(&fields)?,
        }
        Ok(report)
    }

    /// Terminal fields as (id, qualified name, widgets).
    fn located_fields(&self) -> Result<Vec<(ObjId, String, Vec<ObjId>)>> {
        Ok(self
            .locate_fields()?
            .into_iter()
            .map(|f| (f.id, f.name, f.widgets))
            .collect())
    }

    /// The appearance to draw for widget `d` and the matrix placing it, or
    /// `None` when it is hidden or has nothing to draw.
    fn placement(&self, d: &Dict) -> Option<(Object, [f64; 6])> {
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

    fn numbers(&self, d: &Dict, key: &[u8]) -> Option<Vec<f64>> {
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
        draws: Vec<(Object, [f64; 6])>,
    ) -> Result<()> {
        let Some(mut pd) = self.get(page)?.as_dict().cloned() else {
            return Ok(());
        };
        if keep.is_empty() {
            pd.remove(b"Annots");
        } else {
            pd.insert(Name::from("Annots"), Object::Array(keep));
        }
        if !draws.is_empty() {
            let mut res = self
                .get_key(inherited, b"Resources")
                .ok()
                .and_then(Object::as_dict)
                .cloned()
                .unwrap_or_default();
            let mut xo = res
                .get(b"XObject")
                .and_then(|x| self.resolve(x).ok())
                .and_then(Object::as_dict)
                .cloned()
                .unwrap_or_default();
            let mut body = String::from("\nQ\n");
            let mut k = 0u32;
            for (ap, m) in draws {
                let ap = self.as_form(ap)?;
                let name = loop {
                    k = k.saturating_add(1);
                    let n = format!("QFlat{k}");
                    if xo.get(n.as_bytes()).is_none() {
                        break n;
                    }
                };
                xo.insert(Name::from(name.as_str()), ap);
                body.push_str("q ");
                for v in m {
                    body.push_str(&fmt(v));
                    body.push(' ');
                }
                body.push_str(&format!("cm /{name} Do Q\n"));
            }
            res.insert(Name::from("XObject"), Object::Dict(xo));
            pd.insert(Name::from("Resources"), Object::Dict(res));

            let mut contents = vec![Object::Ref(self.add(owned_stream(b"q\n".to_vec()))?)];
            match pd.get(b"Contents") {
                Some(c @ Object::Ref(_)) => match self.resolve(c)? {
                    Object::Array(a) => contents.extend(a.iter().cloned()),
                    _ => contents.push(c.clone()),
                },
                Some(Object::Array(a)) => contents.extend(a.iter().cloned()),
                _ => {}
            }
            contents.push(Object::Ref(self.add(owned_stream(body.into_bytes()))?));
            pd.insert(Name::from("Contents"), Object::Array(contents));
        }
        self.set(page, Object::Dict(pd));
        Ok(())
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
                let mut s: Stream = s;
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
        let left: Vec<Object> = match self.get_key(&acro, b"Fields") {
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
        let mut acro = acro;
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

fn owned_stream(bytes: Vec<u8>) -> Object {
    Object::Stream(Stream {
        dict: Dict::new(),
        data: StreamData::Owned {
            bytes,
            encoded: false,
        },
    })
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
