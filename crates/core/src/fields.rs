//! Creating form fields, resetting them, and their calculation order
//! (#137, D131).
//!
//! [`Document::add_field`] makes a text field, check box, radio group,
//! combo box, list box, push button or signature field with its widget(s)
//! on a page, adds it to the interactive form (creating `/AcroForm` when
//! the document has none) and writes its appearances with the generator
//! that filling uses (D28, D94, D96), so a new field looks the same as one
//! filled later. Rects are in displayed-page coordinates, as for
//! [`Document::draw`]; on a rotated page `/MK /R` and the appearance's
//! `/Matrix` keep the widget upright as shown.
//!
//! JavaScript actions (`/AA`, calculation scripts) are never run. A field's
//! calculation order (`/CO`) is reported by [`Document::calculation_order`]
//! and kept valid as fields are added.

use crate::content::Rect;
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::fill::{FieldKind, FieldValue, Layout, text_string};
use crate::object::{Dict, Name, ObjId, Object, Stream};
use crate::redact::DisplayFrame;
use crate::textdraw::TextAlign;

/// What kind of field [`Document::add_field`] makes, with its kind's
/// settings.
#[derive(Debug, Clone, PartialEq)]
pub enum NewFieldKind {
    /// A text field; `max_len` caps the characters, `comb` spreads them
    /// over `max_len` equal cells (needs `max_len`).
    Text {
        value: String,
        multiline: bool,
        password: bool,
        max_len: Option<u32>,
        comb: bool,
    },
    /// A check box whose on state is `Yes`.
    Checkbox { checked: bool },
    /// A radio group: one widget per option, each with its own rect
    /// ([`NewField::rect`] is not used). `selected` names an option.
    Radio {
        options: Vec<(String, Rect)>,
        selected: Option<String>,
    },
    /// A drop-down list; `editable` lets the user type other values.
    ComboBox {
        options: Vec<String>,
        value: Option<String>,
        editable: bool,
    },
    /// A scrolling list; `multi` allows several selected options.
    ListBox {
        options: Vec<String>,
        selected: Vec<String>,
        multi: bool,
    },
    /// A push button showing `caption`. Its actions are not set.
    PushButton { caption: String },
    /// An empty signature field, for [`Document::prepare_signature`] or a
    /// viewer to sign later.
    Signature,
}

/// A field for [`Document::add_field`].
#[derive(Debug, Clone, PartialEq)]
pub struct NewField {
    /// The field's name: not empty, without `.`, and not already a field's
    /// name or the start of one (`name.child`).
    pub name: String,
    pub kind: NewFieldKind,
    /// Widget rect `x0 y0 x1 y1` in displayed-page coordinates.
    pub rect: Rect,
    /// Text size in points; 0 fits the text to the widget.
    pub font_size: f64,
    /// Text (and check mark) colour, RGB 0–1.
    pub color: [f64; 3],
    /// Border colour; `None` for no border.
    pub border_color: Option<[f64; 3]>,
    /// Background colour; `None` for transparent.
    pub background: Option<[f64; 3]>,
    pub border_width: f64,
    /// Text alignment in text fields, combo boxes and list boxes.
    pub align: TextAlign,
    pub read_only: bool,
    pub required: bool,
    /// Shown by viewers on hover (`/TU`).
    pub tooltip: Option<String>,
}

impl NewField {
    /// A field with the usual look: auto-sized black text, a grey 1 pt
    /// border, no background.
    pub fn new(name: &str, kind: NewFieldKind, rect: Rect) -> NewField {
        NewField {
            name: name.to_owned(),
            kind,
            rect,
            font_size: 0.0,
            color: [0.0; 3],
            border_color: Some([0.5; 3]),
            background: None,
            border_width: 1.0,
            align: TextAlign::Left,
            read_only: false,
            required: false,
            tooltip: None,
        }
    }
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
const FF_RADIOS_IN_UNISON: i64 = 1 << 25;

fn bad(m: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, m.to_owned())
}

fn name(s: &str) -> Object {
    Object::Name(Name::from(s))
}

fn real(v: f64) -> Object {
    Object::Real(v)
}

fn rgb(c: &[f64; 3]) -> Object {
    Object::Array(c.iter().map(|v| real(*v)).collect())
}

fn fmt(v: f64) -> String {
    let s = format!("{:.4}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".to_owned()
    } else {
        s.to_owned()
    }
}

fn check_rect(r: &Rect) -> Result<()> {
    if ![r.x0, r.y0, r.x1, r.y1].iter().all(|v| v.is_finite()) || r.x1 <= r.x0 || r.y1 <= r.y0 {
        return Err(bad("rect must be finite with a positive width and height"));
    }
    Ok(())
}

impl Document {
    /// Add `field` to page `index` (0-based) and the interactive form, with
    /// generated appearances. Returns the field's object.
    pub fn add_field(&mut self, index: usize, field: &NewField) -> Result<ObjId> {
        let tree = self.page_tree()?;
        let page = tree
            .pages
            .get(index)
            .ok_or_else(|| bad("page index out of range"))?
            .clone();
        let f = field;
        if f.name.is_empty() || f.name.contains('.') {
            return Err(bad("field name must not be empty or contain '.'"));
        }
        // Without allocating: every field so far is compared.
        let under = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|r| r.starts_with('.'));
        let taken = self
            .locate_fields()?
            .into_iter()
            .any(|l| l.name == f.name || under(&l.name, &f.name) || under(&f.name, &l.name));
        if taken {
            return Err(bad(&format!("a field named '{}' already exists", f.name)));
        }
        if !(f.font_size.is_finite() && (0.0..=1000.0).contains(&f.font_size)) {
            return Err(bad("font size must be 0 (auto) to 1000"));
        }
        if !(f.border_width.is_finite() && (0.0..=100.0).contains(&f.border_width)) {
            return Err(bad("border width must be 0 to 100"));
        }
        let colours = [Some(f.color), f.border_color, f.background];
        if !colours
            .iter()
            .flatten()
            .flatten()
            .all(|c| (0.0..=1.0).contains(c))
        {
            return Err(bad("colour components must be between 0 and 1"));
        }
        let mut rects = vec![f.rect];
        let mut ff = 0i64;
        if f.read_only {
            ff |= FF_READ_ONLY;
        }
        if f.required {
            ff |= FF_REQUIRED;
        }
        let mut d = Dict::new();
        d.insert(Name::from("T"), text_string(&f.name));
        if let Some(t) = &f.tooltip {
            d.insert(Name::from("TU"), text_string(t));
        }
        let opts = |o: &[String]| Object::Array(o.iter().map(|s| text_string(s)).collect());
        let check_options = |o: &[String]| -> Result<()> {
            if o.is_empty() {
                return Err(bad("a choice field needs at least one option"));
            }
            Ok(())
        };
        match &f.kind {
            NewFieldKind::Text {
                value,
                multiline,
                password,
                max_len,
                comb,
            } => {
                d.insert(Name::from("FT"), name("Tx"));
                if *multiline {
                    ff |= FF_MULTILINE;
                }
                if *password {
                    ff |= FF_PASSWORD;
                }
                if *comb {
                    if max_len.is_none_or(|m| m == 0) || *multiline || *password {
                        return Err(bad(
                            "a comb field needs maxLength and can't be multiline or a password",
                        ));
                    }
                    ff |= FF_COMB;
                }
                let mut v = value.clone();
                if let Some(m) = max_len {
                    d.insert(Name::from("MaxLen"), Object::Integer(i64::from(*m)));
                    v = v.chars().take(*m as usize).collect();
                }
                if !v.is_empty() {
                    d.insert(Name::from("V"), text_string(&v));
                    d.insert(Name::from("DV"), text_string(&v));
                }
            }
            NewFieldKind::Checkbox { checked } => {
                d.insert(Name::from("FT"), name("Btn"));
                let v = name(if *checked { "Yes" } else { "Off" });
                d.insert(Name::from("V"), v.clone());
                d.insert(Name::from("DV"), v);
            }
            NewFieldKind::Radio { options, selected } => {
                d.insert(Name::from("FT"), name("Btn"));
                ff |= FF_RADIO | FF_NO_TOGGLE_OFF | FF_RADIOS_IN_UNISON;
                if options.is_empty() {
                    return Err(bad("a radio group needs at least one option"));
                }
                for (i, (v, r)) in options.iter().enumerate() {
                    if v.is_empty() || v == "Off" {
                        return Err(bad("radio option names must not be empty or 'Off'"));
                    }
                    if options.iter().take(i).any(|(w, _)| w == v) {
                        return Err(bad("radio option names must be different"));
                    }
                    check_rect(r)?;
                }
                if let Some(s) = selected
                    && !options.iter().any(|(v, _)| v == s)
                {
                    return Err(bad(&format!("the radio group has no option '{s}'")));
                }
                if selected.is_none() {
                    ff &= !FF_NO_TOGGLE_OFF;
                }
                let v = name(selected.as_deref().unwrap_or("Off"));
                d.insert(Name::from("V"), v.clone());
                d.insert(Name::from("DV"), v);
                rects = options.iter().map(|(_, r)| *r).collect();
            }
            NewFieldKind::ComboBox {
                options,
                value,
                editable,
            } => {
                check_options(options)?;
                d.insert(Name::from("FT"), name("Ch"));
                ff |= FF_COMBO;
                if *editable {
                    ff |= FF_EDIT;
                }
                if let Some(v) = value {
                    if !editable && !options.contains(v) {
                        return Err(bad(&format!("the combo box has no option '{v}'")));
                    }
                    d.insert(Name::from("V"), text_string(v));
                    d.insert(Name::from("DV"), text_string(v));
                }
                d.insert(Name::from("Opt"), opts(options));
            }
            NewFieldKind::ListBox {
                options,
                selected,
                multi,
            } => {
                check_options(options)?;
                d.insert(Name::from("FT"), name("Ch"));
                if *multi {
                    ff |= FF_MULTI_SELECT;
                }
                if selected.len() > 1 && !multi {
                    return Err(bad("a list box without multiSelect takes one selection"));
                }
                let mut idx = Vec::new();
                for s in selected {
                    let i = options
                        .iter()
                        .position(|o| o == s)
                        .ok_or_else(|| bad(&format!("the list box has no option '{s}'")))?;
                    if !idx.contains(&i) {
                        idx.push(i);
                    }
                }
                crate::sortkey::sort_by(&mut idx, |a, b| a < b);
                d.insert(Name::from("Opt"), opts(options));
                let v = match selected.as_slice() {
                    [] => None,
                    [one] => Some(text_string(one)),
                    many => Some(opts(many)),
                };
                if let Some(v) = v {
                    d.insert(Name::from("V"), v.clone());
                    d.insert(Name::from("DV"), v);
                    // Scroll to the first selected option.
                    if let Some(first) = idx.first().filter(|i| **i > 0) {
                        d.insert(
                            Name::from("TI"),
                            Object::Integer(i64::try_from(*first).unwrap_or(0)),
                        );
                    }
                    d.insert(
                        Name::from("I"),
                        Object::Array(
                            idx.iter()
                                .map(|i| Object::Integer(i64::try_from(*i).unwrap_or(0)))
                                .collect(),
                        ),
                    );
                }
            }
            NewFieldKind::PushButton { .. } => {
                d.insert(Name::from("FT"), name("Btn"));
                ff |= FF_PUSH;
            }
            NewFieldKind::Signature => {
                d.insert(Name::from("FT"), name("Sig"));
            }
        }
        for r in &rects {
            check_rect(r)?;
        }
        if ff != 0 {
            d.insert(Name::from("Ff"), Object::Integer(ff));
        }
        d.insert(
            Name::from("DA"),
            Object::String(crate::object::PdfString {
                bytes: format!(
                    "/Helv {} Tf {} {} {} rg",
                    fmt(f.font_size),
                    fmt(f.color[0]),
                    fmt(f.color[1]),
                    fmt(f.color[2])
                )
                .into_bytes(),
                hex: false,
            }),
        );
        match f.align {
            TextAlign::Left => {}
            TextAlign::Center => {
                d.insert(Name::from("Q"), Object::Integer(1));
            }
            TextAlign::Right => {
                d.insert(Name::from("Q"), Object::Integer(2));
            }
        }
        if matches!(f.kind, NewFieldKind::PushButton { .. }) {
            d.insert(Name::from("Q"), Object::Integer(1));
        }

        // Widget look shared by every widget.
        let rotate = DisplayFrame::of(self, &page).rotate;
        let mut mk = Dict::new();
        if let Some(c) = f.border_color {
            mk.insert(Name::from("BC"), rgb(&c));
        }
        if let Some(c) = f.background {
            mk.insert(Name::from("BG"), rgb(&c));
        }
        if rotate != 0 {
            mk.insert(Name::from("R"), Object::Integer(rotate));
        }
        match &f.kind {
            NewFieldKind::Checkbox { .. } => {
                mk.insert(Name::from("CA"), text_string("4"));
            }
            NewFieldKind::Radio { .. } => {
                mk.insert(Name::from("CA"), text_string("l"));
            }
            NewFieldKind::PushButton { caption } => {
                mk.insert(Name::from("CA"), text_string(caption));
            }
            _ => {}
        }
        let mut bs = Dict::new();
        bs.insert(Name::from("W"), real(f.border_width));
        bs.insert(Name::from("S"), name("S"));

        let (acro, catalog) = self.ensure_acroform()?;
        let field_id = self.add(Object::Null)?;
        let radio = matches!(f.kind, NewFieldKind::Radio { .. });
        let mut widgets = Vec::new();
        for (i, r) in rects.iter().enumerate() {
            let mut w = if radio { Dict::new() } else { d.clone() };
            w.insert(Name::from("Type"), name("Annot"));
            w.insert(Name::from("Subtype"), name("Widget"));
            w.insert(Name::from("F"), Object::Integer(4));
            w.insert(Name::from("P"), Object::Ref(page.id));
            w.insert(Name::from("MK"), Object::Dict(mk.clone()));
            w.insert(Name::from("BS"), Object::Dict(bs.clone()));
            if radio {
                w.insert(Name::from("Parent"), Object::Ref(field_id));
            }
            // Generate upright at the widget's size, then place it in user
            // space.
            let user = DisplayFrame::of(self, &page).to_user(r);
            let (uw, uh) = (user.x1 - user.x0, user.y1 - user.y0);
            let (gw, gh) = if rotate % 180 == 0 {
                (uw, uh)
            } else {
                (uh, uw)
            };
            w.insert(
                Name::from("Rect"),
                Object::Array(vec![real(0.0), real(0.0), real(gw), real(gh)]),
            );
            let id = if radio {
                self.add(Object::Dict(w))?
            } else {
                self.set(field_id, Object::Dict(w));
                field_id
            };
            let on = match &f.kind {
                NewFieldKind::Radio { options, .. } => options.get(i).map(|(v, _)| v.clone()),
                NewFieldKind::Checkbox { .. } => Some("Yes".to_owned()),
                _ => None,
            };
            if radio {
                // The group exists before its widgets' appearances read it.
                let mut g = d.clone();
                g.insert(
                    Name::from("Kids"),
                    Object::Array(
                        widgets
                            .iter()
                            .chain(std::iter::once(&id))
                            .map(|w| Object::Ref(*w))
                            .collect(),
                    ),
                );
                self.set(field_id, Object::Dict(g));
            }
            self.write_widget_appearance(field_id, id, &f.kind, on.as_deref())?;
            let m = match rotate {
                90 => Some([0.0, 1.0, -1.0, 0.0, 0.0, 0.0]),
                180 => Some([-1.0, 0.0, 0.0, -1.0, 0.0, 0.0]),
                270 => Some([0.0, -1.0, 1.0, 0.0, 0.0, 0.0]),
                _ => None,
            };
            let aps = self.appearance_streams(id);
            for ap in aps {
                if let Some(m) = m
                    && let Ok(Object::Stream(s)) = self.get(ap)
                {
                    let mut s = s.clone();
                    s.dict.insert(
                        Name::from("Matrix"),
                        Object::Array(m.iter().map(|v| real(*v)).collect()),
                    );
                    self.set(ap, Object::Stream(s));
                }
            }
            self.update(id, |w| {
                w.insert(
                    Name::from("Rect"),
                    Object::Array(vec![
                        real(user.x0),
                        real(user.y0),
                        real(user.x1),
                        real(user.y1),
                    ]),
                );
            });
            widgets.push(id);
        }

        // On the page and in the form.
        let mut pd = page.dict.clone();
        let mut annots = match pd.get(b"Annots").map(|o| self.resolve(o)) {
            Some(Ok(Object::Array(a))) => a.clone(),
            _ => Vec::new(),
        };
        annots.extend(widgets.iter().map(|w| Object::Ref(*w)));
        pd.insert(Name::from("Annots"), Object::Array(annots));
        self.set(page.id, Object::Dict(pd));
        self.update(acro, |a| {
            let mut fields = match a.get(b"Fields") {
                Some(Object::Array(v)) => v.clone(),
                _ => Vec::new(),
            };
            fields.push(Object::Ref(field_id));
            a.insert(Name::from("Fields"), Object::Array(fields));
            if matches!(f.kind, NewFieldKind::Signature) {
                // SignaturesExist | AppendOnly are set when signed (D33).
                if a.get(b"SigFlags").is_none() {
                    a.insert(Name::from("SigFlags"), Object::Integer(0));
                }
            }
        });
        // A walk doesn't read the catalog's /AcroForm, only the catalog as a
        // node or page of the tree.
        let catalog = catalog.filter(|c| tree.reads(c.num));
        self.keep_page_tree_after(tree, index, &[Some(acro), catalog]);
        Ok(field_id)
    }

    /// The interactive form dictionary as its own object, created (with
    /// `/DR` fonts `Helv` and `ZaDb` and a default `/DA`) when missing. Also
    /// returns the catalog, if its `/AcroForm` was written.
    fn ensure_acroform(&mut self) -> Result<(ObjId, Option<ObjId>)> {
        let root = self
            .trailer()
            .get(b"Root")
            .and_then(Object::as_ref_id)
            .ok_or_else(|| Error::new(ErrorKind::Internal, "no catalog reference"))?;
        let mut cat = self.catalog()?.clone();
        let (id, mut acro) = match cat.get(b"AcroForm") {
            Some(Object::Ref(a)) => match self.get(*a) {
                Ok(Object::Dict(d)) => (Some(*a), d.clone()),
                _ => (None, Dict::new()),
            },
            Some(Object::Dict(d)) => (None, d.clone()),
            _ => (None, Dict::new()),
        };
        // Default resources: Helvetica and ZapfDingbats for appearances.
        let mut dr = acro
            .get(b"DR")
            .and_then(|o| self.resolve(o).ok())
            .and_then(Object::as_dict)
            .cloned()
            .unwrap_or_default();
        let mut fonts = dr
            .get(b"Font")
            .and_then(|o| self.resolve(o).ok())
            .and_then(Object::as_dict)
            .cloned()
            .unwrap_or_default();
        let mut changed = id.is_none();
        for (k, base, enc) in [
            ("Helv", "Helvetica", Some("WinAnsiEncoding")),
            ("ZaDb", "ZapfDingbats", None),
        ] {
            if fonts.get(k.as_bytes()).is_none() {
                let mut fd = Dict::of(vec![
                    ("Type", name("Font")),
                    ("Subtype", name("Type1")),
                    ("BaseFont", name(base)),
                ]);
                if let Some(e) = enc {
                    fd.insert(Name::from("Encoding"), name(e));
                }
                fonts.insert(Name::from(k), Object::Ref(self.add(Object::Dict(fd))?));
                changed = true;
            }
        }
        if changed {
            dr.insert(Name::from("Font"), Object::Dict(fonts));
            acro.insert(Name::from("DR"), Object::Dict(dr));
            if acro.get(b"DA").is_none() {
                acro.insert(
                    Name::from("DA"),
                    Object::String(crate::object::PdfString {
                        bytes: b"/Helv 0 Tf 0 g".to_vec(),
                        hex: false,
                    }),
                );
            }
            if acro.get(b"Fields").is_none() {
                acro.insert(Name::from("Fields"), Object::Array(Vec::new()));
            }
        }
        match id {
            Some(a) => {
                if changed {
                    self.set(a, Object::Dict(acro));
                }
                Ok((a, None))
            }
            None => {
                let a = self.add(Object::Dict(acro))?;
                cat.insert(Name::from("AcroForm"), Object::Ref(a));
                self.set(root, Object::Dict(cat));
                Ok((a, Some(root)))
            }
        }
    }

    /// Write widget `widget`'s normal appearance(s): `/N` with the on state
    /// `on` and `Off` for check boxes and radio buttons, else one stream.
    fn write_widget_appearance(
        &mut self,
        field: ObjId,
        widget: ObjId,
        kind: &NewFieldKind,
        on: Option<&str>,
    ) -> Result<()> {
        let n = match (kind, on) {
            (NewFieldKind::Checkbox { .. } | NewFieldKind::Radio { .. }, Some(on)) => {
                let radio = matches!(kind, NewFieldKind::Radio { .. });
                // Placeholder states, so the generator sees this widget's
                // on state.
                let states = Dict::of(vec![(on, Object::Null), ("Off", Object::Null)]);
                self.update(widget, |w| {
                    w.insert(
                        Name::from("AP"),
                        Object::Dict(Dict::of(vec![("N", Object::Dict(states))])),
                    );
                });
                let mut n = Dict::new();
                for state in [on, "Off"] {
                    self.update(widget, |w| {
                        w.insert(Name::from("AS"), Object::Name(Name::from(state)));
                    });
                    let s = self
                        .button_appearance(field, widget, radio)
                        .ok_or_else(|| Error::new(ErrorKind::Internal, "no button appearance"))?;
                    n.insert(Name::from(state), Object::Ref(self.add_appearance(s)?));
                }
                let v = match self.inherited(field, b"V") {
                    Some(Object::Name(v)) => String::from_utf8_lossy(v.as_bytes()).into_owned(),
                    _ => "Off".to_owned(),
                };
                let as_ = if v == on { on } else { "Off" };
                self.update(widget, |w| {
                    w.insert(Name::from("AS"), Object::Name(Name::from(as_)));
                });
                Object::Dict(n)
            }
            (NewFieldKind::PushButton { caption }, _) => {
                let (s, _) = self
                    .build_text_appearance(
                        field,
                        widget,
                        std::slice::from_ref(caption),
                        Layout::Single,
                        &[],
                    )
                    .ok_or_else(|| Error::new(ErrorKind::Internal, "no button appearance"))?;
                Object::Ref(self.add_appearance(s)?)
            }
            (NewFieldKind::Signature, _) => {
                let (s, _) = self
                    .build_text_appearance(field, widget, &[], Layout::Single, &[])
                    .ok_or_else(|| Error::new(ErrorKind::Internal, "no signature appearance"))?;
                Object::Ref(self.add_appearance(s)?)
            }
            _ => {
                let s = self
                    .generated_appearance(field, widget)
                    .ok_or_else(|| Error::new(ErrorKind::Internal, "no field appearance"))?;
                Object::Ref(self.add_appearance(s)?)
            }
        };
        self.update(widget, |w| {
            w.insert(
                Name::from("AP"),
                Object::Dict(Dict::of(vec![("N", n.clone())])),
            );
        });
        Ok(())
    }

    /// Add appearance stream `s`, its direct font dictionaries made objects.
    fn add_appearance(&mut self, mut s: Stream) -> Result<ObjId> {
        if let Some(Object::Dict(fonts)) = s.dict.get_mut(b"Resources").and_then(|r| match r {
            Object::Dict(r) => r.get_mut(b"Font"),
            _ => None,
        }) {
            let keys: Vec<Name> = fonts
                .iter()
                .filter(|(_, v)| matches!(v, Object::Dict(_)))
                .map(|(k, _)| k.clone())
                .collect();
            for k in keys {
                if let Some(f) = fonts.get(k.as_bytes()).cloned() {
                    fonts.insert(k, Object::Ref(self.add(f)?));
                }
            }
        }
        self.add(Object::Stream(Box::new(s)))
    }

    /// The normal appearance streams of widget `w`.
    fn appearance_streams(&self, w: ObjId) -> Vec<ObjId> {
        let Some(n) = self
            .get(w)
            .ok()
            .and_then(Object::as_dict)
            .and_then(|d| d.get(b"AP"))
            .and_then(Object::as_dict)
            .and_then(|ap| ap.get(b"N"))
        else {
            return Vec::new();
        };
        match n {
            Object::Ref(r) => vec![*r],
            Object::Dict(states) => states.iter().filter_map(|(_, v)| v.as_ref_id()).collect(),
            _ => Vec::new(),
        }
    }

    /// Reset fields to their default values (`/DV`, else empty or off) and
    /// regenerate their appearances: those named in `names`, or every
    /// fillable field when `None`. Push buttons and signature fields are
    /// left as they are. Returns how many fields were reset.
    pub fn reset_fields(&mut self, names: Option<&[String]>) -> Result<usize> {
        let fields = self.locate_fields()?;
        if let Some(names) = names
            && let Some(n) = names.iter().find(|n| !fields.iter().any(|f| f.name == **n))
        {
            return Err(bad(&format!("no field named '{n}'")));
        }
        let mut count: usize = 0;
        for f in fields {
            if names.is_some_and(|n| !n.contains(&f.name)) {
                continue;
            }
            let kind = self.field_kind(f.id);
            let dv = self
                .inherited(f.id, b"DV")
                .filter(|v| !matches!(v, Object::Null));
            let texts = |v: &Option<Object>| -> Vec<String> {
                match v.as_ref().map(|v| self.resolve(v)) {
                    Some(Ok(Object::Array(a))) => {
                        a.iter().filter_map(|x| self.text_of(x)).collect()
                    }
                    Some(Ok(o)) => self.text_of(o).into_iter().collect(),
                    _ => Vec::new(),
                }
            };
            match kind {
                FieldKind::Text => {
                    let v = texts(&dv).into_iter().next().unwrap_or_default();
                    self.set_field(&f.name, FieldValue::Text(v))?;
                    if dv.is_none() {
                        self.update(f.id, |d| {
                            d.remove(b"V");
                        });
                    }
                }
                FieldKind::Checkbox | FieldKind::Radio => {
                    let state = match &dv {
                        Some(Object::Name(n)) => String::from_utf8_lossy(n.as_bytes()).into_owned(),
                        _ => "Off".to_owned(),
                    };
                    let mut need = false;
                    self.select_state(&f, &state, &mut need);
                    if need {
                        self.set_need_appearances()?;
                    }
                }
                FieldKind::ComboBox | FieldKind::ListBox => {
                    self.set_field(&f.name, FieldValue::Choice(texts(&dv)))?;
                }
                _ => continue,
            }
            count = count.saturating_add(1);
        }
        Ok(count)
    }

    /// The names of the fields in the form's calculation order (`/CO`).
    /// Quire doesn't run the JavaScript that calculates them; viewers run
    /// it in this order when a value changes.
    pub fn calculation_order(&self) -> Result<Vec<String>> {
        let Some(acro) = self.acroform() else {
            return Ok(Vec::new());
        };
        let Ok(Object::Array(co)) = self.get_key(&acro, b"CO") else {
            return Ok(Vec::new());
        };
        let fields = self.locate_fields()?;
        Ok(co
            .iter()
            .filter_map(Object::as_ref_id)
            .filter_map(|id| {
                // A /CO entry is a field (or a widget merged with it).
                fields
                    .iter()
                    .find(|f| f.id == id || f.widgets.contains(&id))
                    .map(|f| f.name.clone())
            })
            .collect())
    }
}
