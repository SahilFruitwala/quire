//! Form filling (D28): list the fields of a document's interactive form and
//! set their values, with new appearance streams.
//!
//! Text and combo-box appearances are generated from the field's `/DA` with
//! standard-14 metrics (Helvetica widths for every font except Courier).
//! When a value has characters the font's WinAnsi encoding cannot show, the
//! appearance shows `?` for them and `/NeedAppearances` is set so viewers
//! regenerate it. Check boxes and radio buttons switch `/AS` between the
//! states their existing appearances define.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dict, Name, ObjId, Object, PdfString, Stream, StreamData};

/// The kind of a terminal form field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Checkbox,
    Radio,
    PushButton,
    ComboBox,
    ListBox,
    Signature,
    Unknown,
}

impl FieldKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FieldKind::Text => "text",
            FieldKind::Checkbox => "checkbox",
            FieldKind::Radio => "radio",
            FieldKind::PushButton => "button",
            FieldKind::ComboBox => "combo",
            FieldKind::ListBox => "list",
            FieldKind::Signature => "signature",
            FieldKind::Unknown => "unknown",
        }
    }
}

/// One terminal field, as [`Document::fields`] reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldInfo {
    /// Fully qualified name (`parent.child`).
    pub name: String,
    pub kind: FieldKind,
    /// Current value: text, the selected option(s), or the on-state name of
    /// a checked box / selected radio button. Empty when unset or off.
    pub value: Vec<String>,
    /// Choice options (export values), or the on-state names of a check
    /// box's or radio group's widgets.
    pub options: Vec<String>,
    pub read_only: bool,
    pub required: bool,
    pub max_len: Option<u32>,
}

/// A value for [`Document::set_field`].
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    /// Text fields and combo boxes; for radio groups, the on-state name to
    /// select; for list boxes, one option.
    Text(String),
    /// Check boxes (checked = the widget's on state). For a radio group,
    /// `false` clears the selection.
    Checked(bool),
    /// List boxes (several when multi-select) and combo boxes.
    Choice(Vec<String>),
}

const FF_READ_ONLY: i64 = 1;
const FF_REQUIRED: i64 = 1 << 1;
const FF_MULTILINE: i64 = 1 << 12;
const FF_PASSWORD: i64 = 1 << 13;
const FF_NO_TOGGLE_OFF: i64 = 1 << 14;
const FF_RADIO: i64 = 1 << 15;
const FF_PUSH: i64 = 1 << 16;
const FF_COMBO: i64 = 1 << 17;
const FF_EDIT: i64 = 1 << 18;
const FF_MULTI_SELECT: i64 = 1 << 21;
const FF_COMB: i64 = 1 << 24;

/// Most field nodes visited.
const MAX_NODES: usize = 1_000_000;
/// Deepest `/Parent` chain followed for inherited attributes.
const MAX_DEPTH: usize = 64;
/// Deepest field node and longest full name located: names grow with the
/// depth, so those of a long chain add up to its square.
const MAX_FIELD_DEPTH: usize = 256;
const MAX_NAME: usize = 64 * 1024;

/// A terminal field located in the document.
#[derive(Debug, Clone)]
pub(crate) struct Located {
    pub(crate) id: ObjId,
    pub(crate) name: String,
    pub(crate) widgets: Vec<ObjId>,
}

/// The form's fields as last located, kept while edits can't have changed
/// them (D256).
#[derive(Debug, Default)]
pub(crate) struct KeptForm {
    fields: Option<Arc<Vec<Located>>>,
    /// Every field node visited.
    seen: BTreeSet<ObjId>,
    /// Every object read, by number.
    reads: BTreeSet<u32>,
    /// Something was missing or cut short, so another object may matter.
    partial: bool,
}

/// What locating the fields reads of the catalog, the form and a field.
const LOCATING: [&[u8]; 4] = [b"AcroForm", b"Fields", b"Kids", b"T"];

impl Document {
    /// Every terminal field of the interactive form, in `/Fields` order.
    /// A document without a form has none.
    pub fn fields(&self) -> Result<Vec<FieldInfo>> {
        let mut out = Vec::new();
        for f in self.locate_fields().iter() {
            let kind = self.field_kind(f.id);
            let d = self.dict_of(f.id);
            let ff = self.inherited_int(f.id, b"Ff").unwrap_or(0);
            let value = match (kind, self.inherited(f.id, b"V")) {
                (_, None) => Vec::new(),
                (FieldKind::Checkbox | FieldKind::Radio, Some(Object::Name(n)))
                    if n.as_bytes() != b"Off" =>
                {
                    vec![String::from_utf8_lossy(n.as_bytes()).into_owned()]
                }
                (FieldKind::Checkbox | FieldKind::Radio, _) => Vec::new(),
                (_, Some(Object::Array(a))) => a.iter().filter_map(|v| self.text_of(v)).collect(),
                (_, Some(v)) => self.text_of(&v).into_iter().collect(),
            };
            let options = match kind {
                FieldKind::ComboBox | FieldKind::ListBox => self
                    .choice_options(f.id)
                    .into_iter()
                    .map(|(e, _)| e)
                    .collect(),
                FieldKind::Checkbox | FieldKind::Radio => {
                    let mut seen = BTreeSet::new();
                    f.widgets
                        .iter()
                        .flat_map(|w| self.on_states(*w))
                        .filter(|s| seen.insert(s.clone()))
                        .collect()
                }
                _ => Vec::new(),
            };
            let max_len = d
                .and_then(|_| self.inherited_int(f.id, b"MaxLen"))
                .and_then(|v| u32::try_from(v).ok());
            out.push(FieldInfo {
                name: f.name.clone(),
                kind,
                value,
                options,
                read_only: ff & FF_READ_ONLY != 0,
                required: ff & FF_REQUIRED != 0,
                max_len,
            });
        }
        Ok(out)
    }

    /// Set the value of the terminal field with fully qualified name `name`
    /// and regenerate its widgets' appearances.
    pub fn set_field(&mut self, name: &str, value: FieldValue) -> Result<()> {
        let f = self
            .locate_fields()
            .iter()
            .find(|f| f.name == name)
            .cloned()
            .ok_or_else(|| invalid(format!("no field named '{name}'")))?;
        let kind = self.field_kind(f.id);
        let ff = self.inherited_int(f.id, b"Ff").unwrap_or(0);
        let mut need_appearances = false;
        match (kind, value) {
            (FieldKind::Text, FieldValue::Text(mut s)) => {
                if let Some(max) = self
                    .inherited_int(f.id, b"MaxLen")
                    .and_then(|m| usize::try_from(m).ok())
                {
                    s = s.chars().take(max).collect();
                }
                self.update(f.id, |d| {
                    d.insert(Name::from("V"), text_string(&s));
                });
                let shown = if ff & FF_PASSWORD != 0 {
                    "*".repeat(s.chars().count())
                } else {
                    s.clone()
                };
                let layout = if ff & FF_COMB != 0 {
                    Layout::Comb(self.inherited_int(f.id, b"MaxLen").unwrap_or(0))
                } else if ff & FF_MULTILINE != 0 {
                    Layout::Multi
                } else {
                    Layout::Single
                };
                for w in &f.widgets {
                    need_appearances |=
                        self.text_appearance(f.id, *w, std::slice::from_ref(&shown), layout, &[])?;
                }
            }
            (FieldKind::Checkbox, FieldValue::Checked(on)) => {
                let state = f
                    .widgets
                    .iter()
                    .find_map(|w| self.on_states(*w).into_iter().next());
                let v = match (on, state) {
                    (true, Some(s)) => s,
                    (true, None) => "Yes".to_owned(),
                    (false, _) => "Off".to_owned(),
                };
                self.select_state(&f, &v, &mut need_appearances);
            }
            (FieldKind::Radio, FieldValue::Text(s)) => {
                if !f.widgets.iter().any(|w| self.on_states(*w).contains(&s)) {
                    return Err(invalid(format!("radio group '{name}' has no option '{s}'")));
                }
                self.select_state(&f, &s, &mut need_appearances);
            }
            (FieldKind::Radio, FieldValue::Checked(false)) => {
                if ff & FF_NO_TOGGLE_OFF != 0 {
                    return Err(invalid(format!("radio group '{name}' cannot be cleared")));
                }
                self.select_state(&f, "Off", &mut need_appearances);
            }
            (FieldKind::ComboBox | FieldKind::ListBox, v) => {
                let picked = match v {
                    FieldValue::Text(s) => vec![s],
                    FieldValue::Choice(c) => c,
                    FieldValue::Checked(_) => {
                        return Err(invalid(format!("'{name}' takes text or choices")));
                    }
                };
                let opts = self.choice_options(f.id);
                let free = kind == FieldKind::ComboBox && ff & FF_EDIT != 0;
                if picked.len() > 1 && (kind == FieldKind::ComboBox || ff & FF_MULTI_SELECT == 0) {
                    return Err(invalid(format!("'{name}' takes one choice")));
                }
                let mut indices = Vec::new();
                for p in &picked {
                    match opts.iter().position(|(e, d)| e == p || d == p) {
                        Some(i) => indices.push(i),
                        None if free => {}
                        None => return Err(invalid(format!("'{name}' has no option '{p}'"))),
                    }
                }
                let exports: Vec<String> = picked
                    .iter()
                    .map(|p| {
                        opts.iter()
                            .find(|(e, d)| e == p || d == p)
                            .map_or_else(|| p.clone(), |(e, _)| e.clone())
                    })
                    .collect();
                crate::sortkey::sort_by(&mut indices, |a, b| a < b);
                self.update(f.id, |d| {
                    match exports.as_slice() {
                        [] => {
                            d.remove(b"V");
                        }
                        [one] => {
                            d.insert(Name::from("V"), text_string(one));
                        }
                        many => {
                            d.insert(
                                Name::from("V"),
                                Object::Array(many.iter().map(|s| text_string(s)).collect()),
                            );
                        }
                    }
                    if indices.is_empty() || kind == FieldKind::ComboBox {
                        d.remove(b"I");
                    } else {
                        d.insert(
                            Name::from("I"),
                            Object::Array(
                                indices
                                    .iter()
                                    .map(|i| Object::Integer(i64::try_from(*i).unwrap_or(0)))
                                    .collect(),
                            ),
                        );
                    }
                });
                for w in &f.widgets {
                    need_appearances |= if kind == FieldKind::ComboBox {
                        let shown: Vec<String> = picked
                            .iter()
                            .map(|p| {
                                opts.iter()
                                    .find(|(e, d)| e == p || d == p)
                                    .map_or_else(|| p.clone(), |(_, d)| d.clone())
                            })
                            .collect();
                        self.text_appearance(f.id, *w, &shown, Layout::Single, &[])?
                    } else {
                        let lines: Vec<String> = opts.iter().map(|(_, d)| d.clone()).collect();
                        self.text_appearance(f.id, *w, &lines, Layout::List, &indices)?
                    };
                }
            }
            (FieldKind::PushButton | FieldKind::Signature | FieldKind::Unknown, _) => {
                return Err(Error::new(
                    ErrorKind::Unsupported,
                    format!("field '{name}' ({}) cannot be filled", kind.as_str()),
                ));
            }
            (k, _) => {
                return Err(invalid(format!(
                    "wrong value type for '{name}' ({}): text fields take text, check boxes true/false, radio groups an option name",
                    k.as_str()
                )));
            }
        }
        if need_appearances {
            self.set_need_appearances()?;
        }
        Ok(())
    }

    // ---- locating ----

    pub(crate) fn dict_of(&self, id: ObjId) -> Option<&Dict> {
        self.get(id).ok().and_then(Object::as_dict)
    }

    pub(crate) fn acroform(&self) -> Option<&Dict> {
        let cat = self.catalog().ok()?;
        self.get_key(cat, b"AcroForm")
            .ok()
            .and_then(Object::as_dict)
    }

    /// Before object `id` is set to `obj`: forget the kept fields if
    /// locating them might now differ.
    pub(crate) fn form_before_set(&mut self, id: ObjId, obj: &Object) {
        let kept = self.form.get_mut();
        if kept.fields.is_none() || !kept.reads.contains(&id.num) {
            return;
        }
        let same = matches!((self.get(id), obj), (Ok(Object::Dict(old)), Object::Dict(new))
            if LOCATING.iter().all(|k| old.get(k) == new.get(k)));
        if !same {
            *self.form.get_mut() = KeptForm::default();
        }
    }

    /// Every terminal field, in `/Fields` order.
    pub(crate) fn locate_fields(&self) -> Arc<Vec<Located>> {
        if let Some(fields) = &self.form.borrow().fields {
            return Arc::clone(fields);
        }
        let mut kept = KeptForm::default();
        let mut out = Vec::new();
        if let Some(root) = self.xref().root() {
            kept.reads.insert(root.num);
        } else {
            kept.partial = true;
        }
        if let Some(acro) = self.catalog().ok().and_then(|cat| {
            self.locating(cat, b"AcroForm", &mut kept)
                .and_then(Object::as_dict)
        }) && let Some(Object::Array(top)) = self.locating(acro, b"Fields", &mut kept)
        {
            self.locate(top, &mut kept, &mut out);
        }
        let fields = Arc::new(out);
        if !kept.partial {
            kept.fields = Some(Arc::clone(&fields));
            *self.form.borrow_mut() = kept;
        }
        fields
    }

    /// Set the form's `/Fields` list to `fields`, whose last entry is the new
    /// field `id`, and keep the fields located with it added.
    pub(crate) fn append_field(&mut self, form: ObjId, fields: Vec<Object>, id: ObjId) {
        let mut kept = std::mem::take(self.form.get_mut());
        self.update(form, |a| {
            a.insert(Name::from("Fields"), Object::Array(fields));
        });
        let Some(all) = kept.fields.as_mut().map(std::mem::take) else {
            return;
        };
        let Ok(mut all) = Arc::try_unwrap(all) else {
            return;
        };
        self.locate(&[Object::Ref(id)], &mut kept, &mut all);
        if !kept.partial {
            kept.fields = Some(Arc::new(all));
            *self.form.get_mut() = kept;
        }
    }

    /// `d`'s entry `key`, noting what was read for it. `None` when absent.
    fn locating<'a>(&'a self, d: &'a Dict, key: &[u8], kept: &mut KeptForm) -> Option<&'a Object> {
        let mut via = BTreeSet::new();
        let found = self.resolve_via(d.get(key)?, &mut via);
        kept.reads.extend(via.iter().map(|v| v.num));
        kept.partial |= !matches!(found, Ok(o) if *o != Object::Null);
        found.ok()
    }

    /// Append the terminal fields under the field nodes `top` to `out`.
    fn locate(&self, top: &[Object], kept: &mut KeptForm, out: &mut Vec<Located>) {
        // The top level is at depth 1.
        let mut stack: Vec<(ObjId, String, usize)> = top
            .iter()
            .rev()
            .filter_map(Object::as_ref_id)
            .map(|id| (id, String::new(), 1))
            .collect();
        while let Some((id, prefix, depth)) = stack.pop() {
            if kept.seen.len() >= MAX_NODES {
                kept.partial = true;
                break;
            }
            if !kept.seen.insert(id) {
                continue;
            }
            kept.reads.insert(id.num);
            let Some(d) = self.dict_of(id) else {
                kept.partial = true;
                continue;
            };
            let name = match (self.locating(d, b"T", kept), prefix.is_empty()) {
                // UTF-16 takes at most two bytes per byte of the name: a
                // longer string is not even decoded, as many may share it.
                (Some(Object::String(t)), _) if t.bytes.len() > 2 * MAX_NAME + 2 => None,
                (Some(Object::String(t)), true) => Some(decode_text(&t.bytes)),
                (Some(Object::String(t)), false) => {
                    Some(format!("{prefix}.{}", decode_text(&t.bytes)))
                }
                _ => Some(prefix),
            };
            let Some(name) = name.filter(|n| n.len() <= MAX_NAME) else {
                kept.partial = true;
                continue;
            };
            let kids: Vec<ObjId> = match self.locating(d, b"Kids", kept) {
                Some(Object::Array(k)) => k.iter().filter_map(Object::as_ref_id).collect(),
                _ => Vec::new(),
            };
            let mut field_kids = Vec::new();
            for k in &kids {
                kept.reads.insert(k.num);
                match self.dict_of(*k) {
                    Some(kd) if kd.get(b"T").is_some() => field_kids.push(*k),
                    Some(_) => {}
                    None => kept.partial = true,
                }
            }
            if field_kids.is_empty() {
                let widgets = if kids.is_empty() { vec![id] } else { kids };
                out.push(Located { id, name, widgets });
            } else if depth < MAX_FIELD_DEPTH {
                for k in field_kids.into_iter().rev() {
                    stack.push((k, name.clone(), depth.saturating_add(1)));
                }
            } else {
                kept.partial = true;
            }
        }
    }

    /// An inheritable field attribute (walks `/Parent`).
    pub(crate) fn inherited(&self, id: ObjId, key: &[u8]) -> Option<Object> {
        let mut at = id;
        for _ in 0..MAX_DEPTH {
            let d = self.dict_of(at)?;
            // A missing key reads as null: look further up (null and
            // absent mean the same).
            match self.get_key(d, key) {
                Ok(Object::Null) | Err(_) => {}
                Ok(v) => return Some(v.clone()),
            }
            at = d.get(b"Parent").and_then(Object::as_ref_id)?;
        }
        None
    }

    fn inherited_int(&self, id: ObjId, key: &[u8]) -> Option<i64> {
        match self.inherited(id, key)? {
            Object::Integer(i) => Some(i),
            _ => None,
        }
    }

    pub(crate) fn field_kind(&self, id: ObjId) -> FieldKind {
        let ff = self.inherited_int(id, b"Ff").unwrap_or(0);
        match self.inherited(id, b"FT") {
            Some(Object::Name(n)) => match n.as_bytes() {
                b"Tx" => FieldKind::Text,
                b"Btn" if ff & FF_PUSH != 0 => FieldKind::PushButton,
                b"Btn" if ff & FF_RADIO != 0 => FieldKind::Radio,
                b"Btn" => FieldKind::Checkbox,
                b"Ch" if ff & FF_COMBO != 0 => FieldKind::ComboBox,
                b"Ch" => FieldKind::ListBox,
                b"Sig" => FieldKind::Signature,
                _ => FieldKind::Unknown,
            },
            _ => FieldKind::Unknown,
        }
    }

    pub(crate) fn text_of(&self, v: &Object) -> Option<String> {
        match self.resolve(v).ok()? {
            Object::String(s) => Some(decode_text(&s.bytes)),
            Object::Name(n) => Some(String::from_utf8_lossy(n.as_bytes()).into_owned()),
            _ => None,
        }
    }

    fn text_of_key(&self, d: &Dict, key: &[u8]) -> Option<String> {
        match self.get_key(d, key).ok()? {
            Object::String(s) => Some(decode_text(&s.bytes)),
            _ => None,
        }
    }

    /// (export value, display text) of each choice option.
    pub(crate) fn choice_options(&self, id: ObjId) -> Vec<(String, String)> {
        let Some(Object::Array(opts)) = self.inherited(id, b"Opt") else {
            return Vec::new();
        };
        opts.iter()
            .filter_map(|o| match self.resolve(o).ok()? {
                Object::Array(pair) => {
                    let e = self.text_of(pair.first()?)?;
                    let d = pair
                        .get(1)
                        .and_then(|d| self.text_of(d))
                        .unwrap_or_else(|| e.clone());
                    Some((e, d))
                }
                other => self.text_of(other).map(|t| (t.clone(), t)),
            })
            .collect()
    }

    /// Names of a button widget's non-Off normal appearance states.
    pub(crate) fn on_states(&self, w: ObjId) -> Vec<String> {
        let Some(d) = self.dict_of(w) else {
            return Vec::new();
        };
        let Some(ap) = self.get_key(d, b"AP").ok().and_then(Object::as_dict) else {
            return Vec::new();
        };
        let Some(n) = self.get_key(ap, b"N").ok().and_then(Object::as_dict) else {
            return Vec::new();
        };
        n.iter()
            .map(|(k, _)| k.as_bytes())
            .filter(|k| *k != b"Off")
            .map(|k| String::from_utf8_lossy(k).into_owned())
            .collect()
    }

    // ---- writing ----

    pub(crate) fn update(&mut self, id: ObjId, f: impl FnOnce(&mut Dict)) {
        if let Some(mut d) = self.dict_of(id).cloned() {
            f(&mut d);
            self.set(id, Object::Dict(d));
        }
    }

    pub(crate) fn select_state(&mut self, f: &Located, state: &str, need: &mut bool) {
        let v = Object::Name(Name::new(state.as_bytes()));
        self.update(f.id, |d| {
            d.insert(Name::from("V"), v.clone());
        });
        for w in &f.widgets {
            let states = self.on_states(*w);
            // A widget without named states shows nothing of its own; the
            // viewer regenerates it from /AS (NeedAppearances).
            let bare = states.is_empty() && f.widgets.len() == 1;
            if state != "Off" && states.is_empty() {
                *need = true;
            }
            let as_ = if bare || states.iter().any(|s| s == state) {
                state
            } else {
                "Off"
            };
            self.update(*w, |d| {
                d.insert(Name::from("AS"), Object::Name(Name::new(as_.as_bytes())));
            });
        }
    }

    pub(crate) fn set_need_appearances(&mut self) -> Result<()> {
        let root = self
            .trailer()
            .get(b"Root")
            .and_then(Object::as_ref_id)
            .ok_or_else(|| Error::new(ErrorKind::Internal, "no catalog reference"))?;
        let cat = self.catalog()?.clone();
        match cat.get(b"AcroForm") {
            Some(Object::Ref(a)) => {
                let a = *a;
                self.update(a, |d| {
                    d.insert(Name::from("NeedAppearances"), Object::Bool(true));
                });
            }
            Some(Object::Dict(acro)) => {
                let mut acro = acro.clone();
                acro.insert(Name::from("NeedAppearances"), Object::Bool(true));
                let mut cat = cat.clone();
                cat.insert(Name::from("AcroForm"), Object::Dict(acro));
                self.set(root, Object::Dict(cat));
            }
            _ => {}
        }
        Ok(())
    }

    /// Write a new normal appearance for a text-like widget. Returns true
    /// when the value could not be shown exactly (NeedAppearances fallback).
    fn text_appearance(
        &mut self,
        field: ObjId,
        widget: ObjId,
        lines: &[String],
        layout: Layout,
        selected: &[usize],
    ) -> Result<bool> {
        if self.dict_of(widget).is_none() {
            return Ok(false);
        }
        let Some((mut stream, lossy)) =
            self.build_text_appearance(field, widget, lines, layout, selected)
        else {
            return Ok(true);
        };
        // A new Helvetica is written as its own object.
        if let Some(Object::Dict(fonts)) = stream.dict.get_mut(b"Resources").and_then(|r| match r {
            Object::Dict(r) => r.get_mut(b"Font"),
            _ => None,
        }) {
            let names: Vec<Name> = fonts
                .iter()
                .filter(|(_, v)| matches!(v, Object::Dict(_)))
                .map(|(k, _)| k.clone())
                .collect();
            for k in names {
                if let Some(f) = fonts.get(k.as_bytes()).cloned() {
                    fonts.insert(k, Object::Ref(self.add(f)?));
                }
            }
        }
        let ap = self.add(Object::Stream(Box::new(stream)))?;
        self.update(widget, |d| {
            let mut apd = Dict::new();
            apd.insert(Name::from("N"), Object::Ref(ap));
            d.insert(Name::from("AP"), Object::Dict(apd));
        });
        Ok(lossy)
    }

    /// The appearance a viewer would generate for field `field`'s widget
    /// `widget` from its current value, for rendering fields without one or
    /// under `/NeedAppearances` (#122, D94, D96): text and choice fields,
    /// check boxes and radio buttons. `None` for other kinds of field, or
    /// a widget without a usable `/Rect`.
    pub(crate) fn generated_appearance(&self, field: ObjId, widget: ObjId) -> Option<Stream> {
        let kind = self.field_kind(field);
        let ff = self.inherited_int(field, b"Ff").unwrap_or(0);
        let value = self.inherited(field, b"V");
        let first = |v: &Object| match self.resolve(v).ok()? {
            Object::Array(a) => a.first().and_then(|x| self.text_of(x)),
            other => self.text_of(other),
        };
        let (lines, layout, selected) = match kind {
            FieldKind::Text => {
                let s = value.as_ref().and_then(first).unwrap_or_default();
                let shown = if ff & FF_PASSWORD != 0 {
                    "*".repeat(s.chars().count())
                } else {
                    s
                };
                let layout = if ff & FF_COMB != 0 {
                    Layout::Comb(self.inherited_int(field, b"MaxLen").unwrap_or(0))
                } else if ff & FF_MULTILINE != 0 {
                    Layout::Multi
                } else {
                    Layout::Single
                };
                (vec![shown], layout, Vec::new())
            }
            FieldKind::ComboBox => {
                let opts = self.choice_options(field);
                let v = value.as_ref().and_then(first).unwrap_or_default();
                let shown = opts
                    .iter()
                    .find(|(e, _)| *e == v)
                    .map_or(v.clone(), |(_, d)| d.clone());
                (vec![shown], Layout::Single, Vec::new())
            }
            FieldKind::Checkbox | FieldKind::Radio => {
                return self.button_appearance(field, widget, kind == FieldKind::Radio);
            }
            FieldKind::ListBox => {
                let opts = self.choice_options(field);
                let mut picked: Vec<usize> = match self.inherited(field, b"I") {
                    Some(Object::Array(i)) => i
                        .iter()
                        .filter_map(|x| match x {
                            Object::Integer(n) => usize::try_from(*n).ok(),
                            _ => None,
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                if picked.is_empty() {
                    let values: Vec<String> = match value.as_ref().map(|v| self.resolve(v)) {
                        Some(Ok(Object::Array(a))) => {
                            a.iter().filter_map(|x| self.text_of(x)).collect()
                        }
                        Some(Ok(other)) => self.text_of(other).into_iter().collect(),
                        _ => Vec::new(),
                    };
                    picked = opts
                        .iter()
                        .enumerate()
                        .filter(|(_, (e, _))| values.contains(e))
                        .map(|(i, _)| i)
                        .collect();
                }
                let lines = opts.into_iter().map(|(_, d)| d).collect();
                (lines, Layout::List, picked)
            }
            _ => return None,
        };
        self.build_text_appearance(field, widget, &lines, layout, &selected)
            .map(|(s, _)| s)
    }

    /// A check box or radio button's appearance as viewers generate it
    /// (D96): `/MK` background and border (round for a radio's dot), and,
    /// when on, a ZapfDingbats mark (`/MK /CA`, else ✓ for check boxes
    /// and ● for radio buttons) centred at the `/DA` size or 0.8 of the
    /// smaller side, in the `/DA` colour. A check box is on when `/AS`
    /// (else `/V`) isn't `Off`; a radio button needs an `/AP /N`
    /// dictionary, and is on when `/AS` or the field's `/V` names its on
    /// state.
    pub(crate) fn button_appearance(
        &self,
        field: ObjId,
        widget: ObjId,
        radio: bool,
    ) -> Option<Stream> {
        let wd = self.dict_of(widget)?.clone();
        let rect = match self.get_key(&wd, b"Rect") {
            Ok(Object::Array(r)) => r.iter().filter_map(num_of).collect::<Vec<f64>>(),
            _ => Vec::new(),
        };
        let [x0, y0, x1, y1] = rect.as_slice() else {
            return None;
        };
        let (w, h) = ((x1 - x0).abs(), (y1 - y0).abs());
        let name = |o: Option<Object>| match o {
            Some(Object::Name(n)) => Some(String::from_utf8_lossy(n.as_bytes()).into_owned()),
            _ => None,
        };
        let as_ = name(self.get_key(&wd, b"AS").ok().cloned());
        let on = if radio {
            let states = self.on_states(widget);
            let on_state = states.first()?;
            as_.as_ref() == Some(on_state)
                || name(self.inherited(field, b"V")).as_ref() == Some(on_state)
        } else {
            as_.or_else(|| name(self.inherited(field, b"V")))
                .is_some_and(|v| v != "Off")
        };
        let mk = self
            .get_key(&wd, b"MK")
            .ok()
            .and_then(Object::as_dict)
            .cloned();
        let colour = |key: &[u8], fill: bool| -> Option<String> {
            let Ok(Object::Array(c)) = self.get_key(mk.as_ref()?, key) else {
                return None;
            };
            let v: Vec<String> = c.iter().filter_map(num_of).map(fmt).collect();
            let op = match (v.len(), fill) {
                (1, true) => "g",
                (1, false) => "G",
                (3, true) => "rg",
                (3, false) => "RG",
                (4, true) => "k",
                (4, false) => "K",
                _ => return None,
            };
            Some(format!("{} {op}", v.join(" ")))
        };
        let caption = mk
            .as_ref()
            .and_then(|m| self.text_of_key(m, b"CA"))
            .and_then(|c| c.bytes().next())
            .filter(|c| zapf_width(*c).is_some());
        let mark = caption.unwrap_or(if radio { b'l' } else { b'3' });
        let circle = radio && mark == b'l';
        let border = self
            .get_key(&wd, b"BS")
            .ok()
            .and_then(Object::as_dict)
            .and_then(|bs| bs.get(b"W"))
            .and_then(num_of)
            .unwrap_or(1.0);
        let path = if circle {
            let r = (w.min(h) - border) / 2.0;
            let k = r * 4.0 / 3.0 * (std::f64::consts::PI / 8.0).tan();
            let (cx, cy) = (w / 2.0, h / 2.0);
            let p = |x: f64, y: f64| format!("{} {}", fmt(x), fmt(y));
            format!(
                "{} m {} {} {} c {} {} {} c {} {} {} c {} {} {} c h",
                p(cx + r, cy),
                p(cx + r, cy + k),
                p(cx + k, cy + r),
                p(cx, cy + r),
                p(cx - k, cy + r),
                p(cx - r, cy + k),
                p(cx - r, cy),
                p(cx - r, cy - k),
                p(cx - k, cy - r),
                p(cx, cy - r),
                p(cx + k, cy - r),
                p(cx + r, cy - k),
                p(cx + r, cy)
            )
        } else {
            format!("0 0 {} {} re", fmt(w), fmt(h))
        };
        let mut body = String::from("q ");
        if let Some(bg) = colour(b"BG", true) {
            body.push_str(&format!("{bg} {path} f "));
        }
        if let Some(bc) = colour(b"BC", false)
            && border > 0.0
        {
            body.push_str(&format!("{} w {bc} {path} S ", fmt(border)));
        }
        if on {
            let da = self
                .inherited(widget, b"DA")
                .or_else(|| self.inherited(field, b"DA"))
                .and_then(|v| self.text_of(&v))
                .map(|d| parse_da(&d));
            let size = da
                .as_ref()
                .map(|d| d.size)
                .filter(|s| *s > 0.0)
                .unwrap_or(w.min(h) * 0.8);
            let gw = zapf_width(mark).unwrap_or(0.0) / 1000.0 * size;
            let colour = da.map_or_else(|| "0 g".to_owned(), |d| d.rest);
            body.push_str(&format!(
                "BT /ZaDb {} Tf {colour} {} {} Td ({}) Tj ET ",
                fmt(size),
                fmt((w - gw) / 2.0),
                fmt((h - 0.705 * size) / 2.0),
                lit(&[mark])
            ));
        }
        body.push('Q');
        let mut font = Dict::new();
        font.insert(Name::from("Type"), Object::Name(Name::from("Font")));
        font.insert(Name::from("Subtype"), Object::Name(Name::from("Type1")));
        font.insert(
            Name::from("BaseFont"),
            Object::Name(Name::from("ZapfDingbats")),
        );
        let mut fonts = Dict::new();
        fonts.insert(Name::from("ZaDb"), Object::Dict(font));
        let mut res = Dict::new();
        res.insert(Name::from("Font"), Object::Dict(fonts));
        let mut sd = Dict::new();
        sd.insert(Name::from("Subtype"), Object::Name(Name::from("Form")));
        sd.insert(
            Name::from("BBox"),
            Object::Array(vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Real(w),
                Object::Real(h),
            ]),
        );
        sd.insert(Name::from("Resources"), Object::Dict(res));
        Some(Stream {
            dict: sd,
            data: StreamData::Owned {
                bytes: body.into_bytes(),
                encoded: false,
            },
        })
    }

    /// Build a normal appearance for a text-like widget: the stream (a new
    /// Helvetica, when `/DR` has no font for `/DA`, as a direct dictionary)
    /// and whether the value could not be shown exactly. `None` without a
    /// usable `/Rect`.
    pub(crate) fn build_text_appearance(
        &self,
        field: ObjId,
        widget: ObjId,
        lines: &[String],
        layout: Layout,
        selected: &[usize],
    ) -> Option<(Stream, bool)> {
        let wd = self.dict_of(widget)?.clone();
        let rect = match self.get_key(&wd, b"Rect") {
            Ok(Object::Array(r)) => r.iter().filter_map(num_of).collect::<Vec<f64>>(),
            _ => Vec::new(),
        };
        let [x0, y0, x1, y1] = rect.as_slice() else {
            return None;
        };
        let (w, h) = ((x1 - x0).abs(), (y1 - y0).abs());
        let none = Dict::new();
        let acro = self.acroform().unwrap_or(&none);
        let da = self
            .inherited(widget, b"DA")
            .or_else(|| self.inherited(field, b"DA"))
            .or_else(|| acro.get(b"DA").cloned())
            .and_then(|v| self.text_of(&v))
            .unwrap_or_else(|| "/Helv 0 Tf 0 g".to_owned());
        let q = self
            .inherited_int(field, b"Q")
            .or_else(|| match self.get_key(acro, b"Q") {
                Ok(Object::Integer(i)) => Some(*i),
                _ => None,
            })
            .unwrap_or(0);
        let da = parse_da(&da);
        // Font resource: from /DR, else a new standard Helvetica.
        let dr_font = self
            .get_key(acro, b"DR")
            .ok()
            .and_then(Object::as_dict)
            .and_then(|dr| self.get_key(dr, b"Font").ok())
            .and_then(Object::as_dict)
            .and_then(|f| f.get(da.font.as_bytes()).cloned());
        let base = dr_font
            .as_ref()
            .and_then(|f| self.resolve(f).ok())
            .and_then(Object::as_dict)
            .and_then(|f| f.get(b"BaseFont"))
            .and_then(Object::as_name)
            .map(<[u8]>::to_vec)
            .unwrap_or_else(|| b"Helvetica".to_vec());
        let font_ref = match dr_font {
            Some(f) => f,
            None => {
                let mut fd = Dict::new();
                fd.insert(Name::from("Type"), Object::Name(Name::from("Font")));
                fd.insert(Name::from("Subtype"), Object::Name(Name::from("Type1")));
                fd.insert(
                    Name::from("BaseFont"),
                    Object::Name(Name::from("Helvetica")),
                );
                fd.insert(
                    Name::from("Encoding"),
                    Object::Name(Name::from("WinAnsiEncoding")),
                );
                Object::Dict(fd)
            }
        };
        let mono = base.starts_with(b"Courier");
        let mut lossy = false;
        let encoded: Vec<Vec<u8>> = lines
            .iter()
            .map(|l| {
                let (b, ok) = win_ansi(l);
                lossy |= !ok;
                b
            })
            .collect();
        let width = |b: &[u8], size: f64| {
            b.iter().map(|c| glyph_width(*c, mono)).sum::<f64>() * size / 1000.0
        };
        let border = self
            .get_key(&wd, b"BS")
            .ok()
            .and_then(Object::as_dict)
            .and_then(|bs| bs.get(b"W"))
            .and_then(num_of)
            .unwrap_or(1.0);
        let pad = 2.0 + border;
        let (iw, ih) = ((w - 2.0 * pad).max(1.0), (h - 2.0 * pad).max(1.0));

        let mut body = String::new();
        // Background and border from /MK.
        let mk = self
            .get_key(&wd, b"MK")
            .ok()
            .and_then(Object::as_dict)
            .cloned();
        let colour = |key: &[u8], fill: bool| -> Option<String> {
            let Ok(Object::Array(c)) = self.get_key(mk.as_ref()?, key) else {
                return None;
            };
            let v: Vec<String> = c.iter().filter_map(num_of).map(fmt).collect();
            let op = match (v.len(), fill) {
                (1, true) => "g",
                (1, false) => "G",
                (3, true) => "rg",
                (3, false) => "RG",
                (4, true) => "k",
                (4, false) => "K",
                _ => return None,
            };
            Some(format!("{} {op}", v.join(" ")))
        };
        if let Some(bg) = colour(b"BG", true) {
            body.push_str(&format!("{bg} 0 0 {} {} re f\n", fmt(w), fmt(h)));
        }
        if let Some(bc) = colour(b"BC", false)
            && border > 0.0
        {
            let o = border / 2.0;
            body.push_str(&format!(
                "{bc} {} w {} {} {} {} re S\n",
                fmt(border),
                fmt(o),
                fmt(o),
                fmt(w - border),
                fmt(h - border)
            ));
        }
        body.push_str("/Tx BMC\nq\n");
        body.push_str(&format!(
            "{} {} {} {} re W n\n",
            fmt(pad - 1.0),
            fmt(pad - 1.0),
            fmt(iw + 2.0),
            fmt(ih + 2.0)
        ));
        let line_h = |s: f64| s * 1.15;
        let auto = da.size <= 0.0;
        match layout {
            Layout::List => {
                // Auto size: 12 pt, smaller when one row wouldn't fit.
                let size = if auto {
                    12.0_f64.min(ih / 1.15).max(1.0)
                } else {
                    da.size
                };
                let top = self
                    .inherited_int(field, b"TI")
                    .and_then(|t| usize::try_from(t).ok())
                    .unwrap_or(0);
                let mut y = h - pad - line_h(size);
                for (i, b) in encoded.iter().enumerate().skip(top) {
                    if y < pad - size {
                        break;
                    }
                    if selected.contains(&i) {
                        body.push_str(&format!(
                            "q 0.6 0.75 0.85 rg {} {} {} {} re f Q\n",
                            fmt(pad - 1.0),
                            fmt(y - size * 0.25),
                            fmt(iw + 2.0),
                            fmt(line_h(size))
                        ));
                    }
                    body.push_str(&format!(
                        "BT {} {} {} Td ({}) Tj ET\n",
                        da.with_size(size),
                        fmt(pad),
                        fmt(y),
                        lit(b)
                    ));
                    y -= line_h(size);
                }
            }
            Layout::Multi => {
                let size = if auto { 12.0_f64.min(ih) } else { da.size };
                let mut rows: Vec<Vec<u8>> = Vec::new();
                for para in encoded
                    .iter()
                    .flat_map(|b| b.split(|c| *c == b'\n').map(<[u8]>::to_vec))
                {
                    let mut row: Vec<u8> = Vec::new();
                    for word in para.split(|c| *c == b' ') {
                        let mut cand = row.clone();
                        if !cand.is_empty() {
                            cand.push(b' ');
                        }
                        cand.extend_from_slice(word);
                        if width(&cand, size) > iw && !row.is_empty() {
                            rows.push(std::mem::take(&mut row));
                            row = word.to_vec();
                        } else {
                            row = cand;
                        }
                    }
                    rows.push(row);
                }
                let mut y = h - pad - size * 0.9;
                for r in rows {
                    let x = align(q, pad, iw, width(&r, size));
                    body.push_str(&format!(
                        "BT {} {} {} Td ({}) Tj ET\n",
                        da.with_size(size),
                        fmt(x),
                        fmt(y),
                        lit(&r)
                    ));
                    y -= line_h(size);
                }
            }
            Layout::Single => {
                let b = encoded.first().cloned().unwrap_or_default();
                let size = if auto {
                    let tw = width(&b, 1.0);
                    let by_w = if tw > 0.0 { iw / tw } else { f64::MAX };
                    (ih * 0.78).min(12.0).min(by_w).max(4.0)
                } else {
                    da.size
                };
                let y = (h - size * 0.78) / 2.0 + size * 0.07;
                let x = align(q, pad, iw, width(&b, size));
                body.push_str(&format!(
                    "BT {} {} {} Td ({}) Tj ET\n",
                    da.with_size(size),
                    fmt(x),
                    fmt(y),
                    lit(&b)
                ));
            }
            Layout::Comb(cells) => {
                let b = encoded.first().cloned().unwrap_or_default();
                let n = f64::from(u32::try_from(cells.max(1)).unwrap_or(1));
                let cw = w / n;
                let size = if auto {
                    (ih * 0.78).min(12.0).min(cw * 1.4).max(4.0)
                } else {
                    da.size
                };
                let y = (h - size * 0.78) / 2.0 + size * 0.07;
                let mut x_cell = 0.0;
                body.push_str("BT ");
                body.push_str(&da.with_size(size));
                for c in &b {
                    let gw = glyph_width(*c, mono) * size / 1000.0;
                    body.push_str(&format!(
                        " 1 0 0 1 {} {} Tm ({}) Tj",
                        fmt(x_cell + (cw - gw) / 2.0),
                        fmt(y),
                        lit(&[*c])
                    ));
                    x_cell += cw;
                }
                body.push_str(" ET\n");
            }
        }
        body.push_str("Q\nEMC\n");

        let mut fonts = Dict::new();
        fonts.insert(Name::new(da.font.as_bytes()), font_ref);
        let mut res = Dict::new();
        res.insert(Name::from("Font"), Object::Dict(fonts));
        let mut sd = Dict::new();
        sd.insert(Name::from("Type"), Object::Name(Name::from("XObject")));
        sd.insert(Name::from("Subtype"), Object::Name(Name::from("Form")));
        sd.insert(
            Name::from("BBox"),
            Object::Array(vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Real(w),
                Object::Real(h),
            ]),
        );
        sd.insert(Name::from("Resources"), Object::Dict(res));
        let stream = Stream {
            dict: sd,
            data: StreamData::Owned {
                bytes: body.into_bytes(),
                encoded: false,
            },
        };
        Some((stream, lossy))
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Layout {
    Single,
    Multi,
    Comb(i64),
    List,
}

/// A ZapfDingbats glyph's width in 1/1000 em, by its code in the font's
/// built-in encoding.
fn zapf_width(c: u8) -> Option<f64> {
    let font = crate::std14::FONTS
        .iter()
        .find(|f| f.name == "ZapfDingbats")?;
    let g = *font.builtin().get(usize::from(c))?;
    if g == crate::std14::NONE {
        return None;
    }
    font.widths()
        .iter()
        .find(|(id, _)| *id == g)
        .map(|(_, w)| f64::from(*w))
}

fn invalid(m: String) -> Error {
    Error::new(ErrorKind::InvalidArgument, m)
}

fn num_of(o: &Object) -> Option<f64> {
    match o {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) if r.is_finite() => Some(*r),
        _ => None,
    }
}

pub(crate) fn fmt(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".to_owned()
    } else {
        s.to_owned()
    }
}

fn align(q: i64, pad: f64, iw: f64, tw: f64) -> f64 {
    match q {
        1 => pad + (iw - tw) / 2.0,
        2 => pad + iw - tw,
        _ => pad,
    }
}

/// `/DA` split into font name, size, and the rest (colour operators).
struct Da {
    font: String,
    size: f64,
    rest: String,
}

impl Da {
    fn with_size(&self, size: f64) -> String {
        format!("/{} {} Tf {}", self.font, fmt(size), self.rest)
    }
}

fn parse_da(da: &str) -> Da {
    let toks: Vec<&str> = da.split_whitespace().collect();
    let tf = toks.iter().rposition(|t| *t == "Tf");
    let (font, size) = match tf {
        Some(i) if i >= 2 => (
            toks.get(i.saturating_sub(2))
                .map_or("Helv", |f| f.trim_start_matches('/')),
            toks.get(i.saturating_sub(1))
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0),
        ),
        _ => ("Helv", 0.0),
    };
    let rest: Vec<&str> = toks
        .iter()
        .enumerate()
        .filter(|(k, _)| tf.is_none_or(|i| *k > i || k.saturating_add(2) < i))
        .map(|(_, t)| *t)
        .collect();
    let font = if font.is_empty() { "Helv" } else { font };
    Da {
        font: font.to_owned(),
        size: if size.is_finite() { size } else { 0.0 },
        rest: rest.join(" "),
    }
}

/// A PDF literal string body for content streams.
pub(crate) fn lit(b: &[u8]) -> String {
    let mut s = String::new();
    for c in b {
        match c {
            b'(' | b')' | b'\\' => {
                s.push('\\');
                s.push(char::from(*c));
            }
            0x20..=0x7E => s.push(char::from(*c)),
            _ => s.push_str(&format!("\\{c:03o}")),
        }
    }
    s
}

/// Encode as a PDF text string: PDFDocEncoding when every character is
/// printable Latin-1, else UTF-16BE with a byte-order mark.
pub(crate) fn text_string(s: &str) -> Object {
    let latin = s
        .chars()
        .all(|c| matches!(c as u32, 0x20..=0x7E | 0x0A | 0x0D | 0x09 | 0xA1..=0xAC | 0xAE..=0xFF));
    let bytes = if latin {
        s.chars()
            .map(|c| u8::try_from(c as u32).unwrap_or(b'?'))
            .collect()
    } else {
        let mut b = vec![0xFE, 0xFF];
        for u in s.encode_utf16() {
            b.extend_from_slice(&u.to_be_bytes());
        }
        b
    };
    Object::String(PdfString { bytes, hex: false })
}

pub(crate) fn decode_text(b: &[u8]) -> String {
    if let Some(rest) = b.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .chunks(2)
            .map(|c| {
                u16::from_be_bytes([
                    c.first().copied().unwrap_or(0),
                    c.get(1).copied().unwrap_or(0),
                ])
            })
            .collect();
        String::from_utf16_lossy(&units)
    } else if let Some(rest) = b.strip_prefix(&[0xFF, 0xFE]) {
        // Not allowed by ISO 32000, but some writers emit UTF-16LE with a
        // BOM, and viewers accept it.
        let units: Vec<u16> = rest
            .chunks(2)
            .map(|c| {
                u16::from_le_bytes([
                    c.first().copied().unwrap_or(0),
                    c.get(1).copied().unwrap_or(0),
                ])
            })
            .collect();
        String::from_utf16_lossy(&units)
    } else if let Some(rest) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(rest).into_owned()
    } else {
        b.iter().map(|c| pdf_doc_char(*c)).collect()
    }
}

/// A PDFDocEncoding byte as a character (ISO 32000-1 Annex D.2). It is
/// Latin-1 except for 0x18–0x1F and 0x80–0xA0; the undefined codes
/// (0x7F, 0x9F, 0xAD) are read as Latin-1.
fn pdf_doc_char(b: u8) -> char {
    const LOW: [char; 8] = ['˘', 'ˇ', 'ˆ', '˙', '˝', '˛', '˚', '˜'];
    const HIGH: [char; 33] = [
        '•', '†', '‡', '…', '—', '–', 'ƒ', '⁄', '‹', '›', '−', '‰', '„', '“', '”', '‘', '’', '‚',
        '™', 'ﬁ', 'ﬂ', 'Ł', 'Œ', 'Š', 'Ÿ', 'Ž', 'ı', 'ł', 'œ', 'š', 'ž', '\u{9F}', '€',
    ];
    match b {
        0x18..=0x1F => LOW.get(usize::from(b.wrapping_sub(0x18))).copied(),
        0x80..=0xA0 => HIGH.get(usize::from(b.wrapping_sub(0x80))).copied(),
        _ => None,
    }
    .unwrap_or(char::from(b))
}

/// WinAnsi bytes for `s`; false when a character had to become `?`.
pub(crate) fn win_ansi(s: &str) -> (Vec<u8>, bool) {
    const HIGH: [(char, u8); 27] = [
        ('€', 0x80),
        ('‚', 0x82),
        ('ƒ', 0x83),
        ('„', 0x84),
        ('…', 0x85),
        ('†', 0x86),
        ('‡', 0x87),
        ('ˆ', 0x88),
        ('‰', 0x89),
        ('Š', 0x8A),
        ('‹', 0x8B),
        ('Œ', 0x8C),
        ('Ž', 0x8E),
        ('‘', 0x91),
        ('’', 0x92),
        ('“', 0x93),
        ('”', 0x94),
        ('•', 0x95),
        ('–', 0x96),
        ('—', 0x97),
        ('˜', 0x98),
        ('™', 0x99),
        ('š', 0x9A),
        ('›', 0x9B),
        ('œ', 0x9C),
        ('ž', 0x9E),
        ('Ÿ', 0x9F),
    ];
    let mut ok = true;
    let b = s
        .chars()
        .map(|c| match c as u32 {
            0x0A => b'\n',
            0x20..=0x7E | 0xA0..=0xFF => u8::try_from(c as u32).unwrap_or(b'?'),
            _ => HIGH.iter().find(|(h, _)| *h == c).map_or_else(
                || {
                    ok = false;
                    b'?'
                },
                |(_, b)| *b,
            ),
        })
        .collect();
    (b, ok)
}

/// Glyph width (1/1000 em) of a WinAnsi byte: Helvetica metrics, or 600
/// for Courier.
pub(crate) fn glyph_width(c: u8, mono: bool) -> f64 {
    if mono {
        return 600.0;
    }
    const ASCII: [u16; 95] = [
        278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278,
        278, // space../
        556, 556, 556, 556, 556, 556, 556, 556, 556, 556, // 0-9
        278, 278, 584, 584, 584, 556, 1015, // :..@
        667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722,
        667, 611, 722, 667, 944, 667, 667, 611, // A-Z
        278, 278, 278, 469, 556, 333, // [..`
        556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333,
        500, 278, 556, 500, 722, 500, 500, 500, // a-z
        334, 260, 334, 584, // {..~
    ];
    match c {
        0x20..=0x7E => f64::from(
            ASCII
                .get(usize::from(c).saturating_sub(0x20))
                .copied()
                .unwrap_or(556),
        ),
        _ => 556.0,
    }
}

#[cfg(test)]
mod kept_tests {
    #![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
    use super::*;
    use crate::Rect;
    use crate::document::OpenOptions;
    use crate::fields::{NewField, NewFieldKind};

    fn open(objs: &[&str]) -> Document {
        let mut pdf = String::from("%PDF-1.7\n");
        for (i, o) in objs.iter().enumerate() {
            pdf.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
        }
        pdf.push_str("trailer\n<< /Root 1 0 R >>\n%%EOF");
        Document::open(pdf.into_bytes(), OpenOptions::default()).unwrap()
    }

    /// A field `deep` nodes down has a name of `deep` parts; past the limit
    /// it isn't listed, nor is one whose name is too long.
    #[test]
    fn fields_too_deep_or_too_long_named_are_left_out() {
        // Two chains, from objects 3 and 259, and a parent with three kids.
        let chain = |first: usize, deep: usize| {
            (0..deep).map(move |i| match i + 1 == deep {
                true => "<< /T (z) /FT /Tx >>".to_owned(),
                false => format!("<< /T (a) /Kids [{} 0 R] >>", first + i + 1),
            })
        };
        let mut objs = vec![
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [3 0 R 259 0 R 516 0 R] >> >>"
                .to_owned(),
            "<< /Type /Pages /Kids [] /Count 0 >>".to_owned(),
        ];
        objs.extend(chain(3, 256));
        objs.extend(chain(259, 257));
        let long = "x".repeat(40_000);
        objs.push(format!("<< /T ({long}) /Kids [517 0 R 518 0 R 519 0 R] >>"));
        objs.push(format!("<< /T ({long}) /FT /Tx >>"));
        objs.push("<< /T (short) /FT /Tx >>".to_owned());
        objs.push(format!("<< /T ({}) /FT /Tx >>", "y".repeat(140_000)));
        let objs: Vec<&str> = objs.iter().map(String::as_str).collect();
        let fields = open(&objs).locate_fields();
        let names: Vec<usize> = fields.iter().map(|f| f.name.len()).collect();
        assert_eq!(names, [2 * 255 + 1, 40_000 + ".short".len()]);
    }

    /// The fields given are what locating them anew gives. Whether they were
    /// kept.
    fn check(doc: &Document) -> bool {
        let was = doc.form.borrow().fields.is_some();
        let got = doc.locate_fields();
        let kept = doc.form.take();
        let new = doc.locate_fields();
        assert_eq!(format!("{got:?}"), format!("{new:?}"));
        let same = doc.form.replace(kept);
        assert_eq!(same.fields.is_some(), doc.form.borrow().fields.is_some());
        was
    }

    fn text(name: &str) -> NewField {
        let kind = NewFieldKind::Text {
            value: "x".into(),
            multiline: false,
            password: false,
            max_len: None,
            comb: false,
        };
        NewField::new(name, kind, Rect::new(10.0, 10.0, 90.0, 30.0))
    }

    #[test]
    fn filling_and_adding_keep_the_fields() {
        for form in ["", "/AcroForm 5 0 R", "/AcroForm << /Fields [4 0 R] >>"] {
            let cat = format!("<< /Type /Catalog /Pages 2 0 R {form} >>");
            let mut doc = open(&[
                &cat,
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [4 0 R] >>",
                "<< /Subtype /Widget /FT /Tx /T (a) /Rect [0 0 90 20] >>",
                "<< /Fields 6 0 R >>",
                "[4 0 R]",
            ]);
            doc.add_field(0, &text("b0")).unwrap();
            check(&doc);
            for i in 1..20 {
                doc.add_field(0, &text(&format!("b{i}"))).unwrap();
                assert!(check(&doc), "{form} {i}");
                let radio = NewFieldKind::Radio {
                    options: vec![
                        ("on".into(), Rect::new(1.0, 1.0, 9.0, 9.0)),
                        ("off".into(), Rect::new(11.0, 1.0, 19.0, 9.0)),
                    ],
                    selected: None,
                };
                let mut radio = NewField {
                    kind: radio,
                    ..text("r")
                };
                radio.name = format!("r{i}");
                doc.add_field(0, &radio).unwrap();
                assert!(check(&doc), "{form} {i}");
                let value = FieldValue::Text(format!("v{i}"));
                doc.set_field("b0", value).unwrap();
                doc.set_field(&radio.name, FieldValue::Text("on".into()))
                    .unwrap();
                assert!(check(&doc), "{form} {i}");
                doc.add_field(0, &text("b0")).unwrap_err();
                assert!(check(&doc));
            }
            doc.reset_fields(None).unwrap();
            assert!(check(&doc));
            // While something else holds the list.
            let held = doc.locate_fields();
            doc.add_field(0, &text("last")).unwrap();
            check(&doc);
            assert_eq!(doc.locate_fields().len(), held.len() + 1);
        }
    }

    /// Any object written over any other, with forms of all shapes.
    #[test]
    fn any_write_leaves_the_fields_a_walk_gives() {
        let mut x = 0x1234_5679_u32;
        let mut below = |n: u32| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x % n
        };
        let mut kept = 0;
        for round in 0..3000 {
            let form = [
                "4 0 R",
                "<< /Fields 5 0 R >>",
                "<< /Fields [6 0 R 7 0 R] >>",
            ][round % 3];
            let cat = format!("<< /Type /Catalog /Pages 2 0 R /AcroForm {form} >>");
            let mut doc = open(&[
                &cat,
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>",
                "<< /Fields 5 0 R >>",
                "[6 0 R 7 0 R]",
                "<< /FT /Tx /T (a) /Kids 11 0 R >>",
                "<< /FT /Tx /T 12 0 R /Subtype /Widget /Rect [0 0 50 20] >>",
                "<< /T (c) /FT /Btn >>",
                "<< /Subtype /Widget >>",
                "<< /T (d) /Kids [9 0 R] >>",
                "[8 0 R 10 0 R]",
                "(b)",
            ]);
            for _ in 0..12 {
                let held = (below(8) == 0).then(|| doc.locate_fields());
                let list = {
                    let kid = |_| Object::Ref(ObjId::new(6 + below(9), 0));
                    Object::Array((0..round % 3).map(kid).collect())
                };
                let mut d = Dict::new();
                match below(4) {
                    0 => {}
                    1 => {
                        // The last two don't exist until something is added.
                        let t = ObjId::new(12 + below(3), 0);
                        d.insert(Name::from("T"), Object::Ref(t));
                    }
                    _ => {
                        d.insert(Name::from("T"), text_string(["p", "q"][below(2) as usize]));
                    }
                }
                match below(5) {
                    0 => {
                        d.insert(Name::from("Kids"), list.clone());
                    }
                    1 => {
                        d.insert(Name::from("Kids"), Object::Ref(ObjId::new(11, 0)));
                    }
                    _ => {}
                }
                let num = 1 + below(12);
                // Often what is there, with something else in it.
                let old = doc.dict_of(ObjId::new(num, 0)).cloned();
                let obj = match (below(8), num, old) {
                    (0..=2, _, Some(mut old)) | (_, 1, Some(mut old)) => {
                        old.insert(Name::from("V"), Object::Integer(i64::from(below(9))));
                        if num == 1 && below(3) == 0 {
                            old.insert(Name::from("AcroForm"), Object::Ref(ObjId::new(4, 0)));
                        }
                        Object::Dict(old)
                    }
                    (3, ..) => Object::Null,
                    (4, ..) => text_string("z"),
                    (5, ..) => list,
                    (6, 4, _) => {
                        let mut f = Dict::new();
                        f.insert(Name::from("Fields"), list);
                        Object::Dict(f)
                    }
                    _ => Object::Dict(d),
                };
                match below(8) {
                    0 => {
                        doc.add(obj).unwrap();
                    }
                    1 => {
                        let name = format!("n{}", below(1000));
                        let _ = doc.add_field(0, &text(&name));
                    }
                    2 => {
                        let _ = doc.set_field("a.c", FieldValue::Checked(true));
                    }
                    _ => doc.set(ObjId::new(num, 0), obj),
                }
                drop(held);
                if below(3) != 0 {
                    kept += usize::from(check(&doc));
                }
            }
        }
        assert!(kept > 3000, "{kept}");
    }
}
