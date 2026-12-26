//! Undo and redo (D297): a full save after undo or redo is byte for byte
//! the one from before or after the edit.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use std::path::PathBuf;

use quire_pdf::{
    AnnotKind, Annotation, AttachOptions, Color, Document, DrawFont, DrawMode, DrawTextOptions,
    Drawing, ErrorKind, FieldValue, FillRule, FontId, ImageFit, ImageStamp, LabelStyle, Limits,
    Metadata, Name, NewField, NewFieldKind, ObjId, Object, OpenOptions, OutlineItem, OutlineTarget,
    PageBox, PageLabelRange, Rect, RenderOptions, Resize, SaveOptions, SignOptions, StampMode,
    TextOptions, View,
};

fn file(path: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn corpus(name: &str) -> Vec<u8> {
    file(&format!("../../tests/corpus/{name}"))
}

fn ttf() -> Vec<u8> {
    file("tests/data/text-latin.ttf")
}

fn picture() -> Vec<u8> {
    file("tests/data/images/anim.gif")
}

fn open(bytes: &[u8]) -> Document {
    Document::open(bytes.to_vec(), OpenOptions::default()).unwrap()
}

fn save(doc: &Document) -> Vec<u8> {
    doc.save(&SaveOptions::default()).unwrap()
}

fn page_text(doc: &Document, page: usize) -> String {
    doc.page_text(page, &TextOptions::default()).unwrap().text()
}

fn pages(doc: &Document) -> usize {
    doc.page_tree().unwrap().pages.len()
}

fn write(doc: &mut Document, page: usize, text: &str, font: DrawFont) {
    let opts = DrawTextOptions {
        font,
        ..DrawTextOptions::default()
    };
    doc.draw_text(page, text, Rect::new(20.0, 20.0, 280.0, 60.0), &opts)
        .unwrap();
}

fn helvetica() -> DrawFont {
    DrawTextOptions::default().font
}

fn square(at: f64) -> Annotation {
    Annotation::new(AnnotKind::Square([at, at, at + 40.0, at + 30.0]))
}

/// Three pages with text, and one of everything an edit can change.
fn base() -> Vec<u8> {
    let mut doc = Document::empty(OpenOptions::default());
    for i in 0..3 {
        doc.insert_blank_page(i, Some((300.0, 200.0 + i as f64)))
            .unwrap();
        write(&mut doc, i, &format!("page number {i}"), helvetica());
    }
    doc.add_annotation(0, &square(50.0)).unwrap();
    let text = NewFieldKind::Text {
        value: String::new(),
        multiline: false,
        password: false,
        max_len: None,
        comb: false,
    };
    let rect = Rect::new(10.0, 80.0, 120.0, 100.0);
    doc.add_field(0, &NewField::new("name", text, rect))
        .unwrap();
    doc.set_field("name", FieldValue::Text("Ada".into()))
        .unwrap();
    doc.add_link(
        0,
        [10.0, 110.0, 60.0, 130.0],
        &OutlineTarget::Uri("a".into()),
    )
    .unwrap();
    let to_second = OutlineTarget::Page {
        page: 1,
        view: View::Fit,
    };
    doc.set_outline(&[OutlineItem::new("Second", to_second)])
        .unwrap();
    doc.set_page_labels(&[PageLabelRange::new(0, Some(LabelStyle::LowerRoman))])
        .unwrap();
    doc.set_metadata(&Metadata {
        title: Some("Base".into()),
        ..Metadata::default()
    })
    .unwrap();
    doc.add_attachment("a.txt", b"hello", &AttachOptions::default())
        .unwrap();
    save(&doc)
}

fn annot_id(doc: &Document, subtype: &str) -> ObjId {
    let all = doc.annotations(0).unwrap();
    all.iter().find(|a| a.subtype == subtype).unwrap().id
}

fn root(doc: &Document) -> ObjId {
    doc.trailer().get(b"Root").unwrap().as_ref_id().unwrap()
}

type Edit = (&'static str, fn(&mut Document));

/// One call each, so one step each.
const EDITS: &[Edit] = &[
    ("rotate", |d| d.rotate_pages(&[0], 90).unwrap()),
    ("delete pages", |d| d.delete_pages(&[1]).unwrap()),
    ("reorder", |d| d.reorder_pages(&[2, 0, 1]).unwrap()),
    ("insert blank", |d| d.insert_blank_page(1, None).unwrap()),
    ("insert pages from another", |d| {
        let other = open(&corpus("generated/classic.pdf"));
        d.insert_pages_from(1, &other, &[0]).unwrap();
    }),
    ("copy pages", |d| d.copy_pages(3, &[0]).unwrap()),
    ("page box", |d| {
        let rect = Rect::new(10.0, 10.0, 200.0, 150.0);
        d.set_page_box(&[0], PageBox::Crop, Some(rect)).unwrap();
    }),
    ("resize", |d| {
        d.resize_pages(&[0], Resize::Scale(0.5)).unwrap()
    }),
    ("redact", |d| {
        d.redact(0, &[Rect::new(0.0, 0.0, 300.0, 70.0)]).unwrap();
    }),
    ("draw text, standard font", |d| {
        write(d, 0, "standard words", helvetica())
    }),
    ("draw", |d| {
        let mut drawing = Drawing::default();
        drawing
            .fill_color(Color::Rgb(1.0, 0.0, 0.0))
            .rect(10.0, 10.0, 50.0, 50.0)
            .fill(FillRule::NonZero)
            .image(
                &picture(),
                Rect::new(60.0, 10.0, 90.0, 40.0),
                ImageFit::Fill,
            );
        d.draw(0, &drawing, DrawMode::Append).unwrap();
    }),
    ("place image", |d| {
        let rect = Rect::new(20.0, 120.0, 90.0, 180.0);
        d.place_image(0, &picture(), rect, &ImageStamp::default())
            .unwrap();
    }),
    ("place image as annotation", |d| {
        let rect = Rect::new(20.0, 120.0, 90.0, 180.0);
        let opts = ImageStamp {
            mode: StampMode::Annotation,
            ..ImageStamp::default()
        };
        d.place_image(1, &picture(), rect, &opts).unwrap();
    }),
    ("add annotation", |d| {
        d.add_annotation(1, &square(20.0)).unwrap();
    }),
    ("update annotation", |d| {
        let id = annot_id(d, "Square");
        d.update_annotation(0, id, &square(90.0)).unwrap();
    }),
    ("annotation text", |d| {
        let id = annot_id(d, "Square");
        d.set_annotation_text(0, id, Some("note"), None, None)
            .unwrap();
    }),
    ("delete annotation", |d| {
        let id = annot_id(d, "Square");
        d.delete_annotation(0, id).unwrap();
    }),
    ("add field", |d| {
        let kind = NewFieldKind::Checkbox { checked: true };
        let rect = Rect::new(140.0, 80.0, 160.0, 100.0);
        d.add_field(1, &NewField::new("ok", kind, rect)).unwrap();
    }),
    ("set field", |d| {
        d.set_field("name", FieldValue::Text("Grace".into()))
            .unwrap();
    }),
    ("reset fields", |d| {
        d.reset_fields(None).unwrap();
    }),
    ("flatten", |d| {
        d.flatten(None).unwrap();
    }),
    ("metadata", |d| {
        let m = Metadata {
            title: Some("New".into()),
            ..Metadata::default()
        };
        d.set_metadata(&m).unwrap();
    }),
    ("outline", |d| {
        let item = OutlineItem::new("Other", OutlineTarget::None);
        d.set_outline(&[item]).unwrap();
    }),
    ("add link", |d| {
        let to = OutlineTarget::Uri("b".into());
        d.add_link(1, [1.0, 1.0, 9.0, 9.0], &to).unwrap();
    }),
    ("delete link", |d| {
        let id = d.links(0).unwrap()[0].id.unwrap();
        d.delete_link(0, id).unwrap();
    }),
    ("page labels", |d| d.set_page_labels(&[]).unwrap()),
    ("add attachment", |d| {
        d.add_attachment("b.txt", b"more", &AttachOptions::default())
            .unwrap();
    }),
    ("remove attachment", |d| {
        d.remove_attachment("a.txt").unwrap()
    }),
    ("trailer entry", |d| {
        d.trailer_mut().remove(b"Info").unwrap();
    }),
    ("raw set and add", |d| {
        let id = d.add(Object::Name(Name::from("UseOutlines"))).unwrap();
        let root = root(d);
        let mut cat = d.get(root).unwrap().as_dict().unwrap().clone();
        cat.insert(Name::from("PageMode"), Object::Ref(id));
        d.set(root, Object::Dict(cat));
    }),
];

/// Make `edit`, then undo, redo and undo it, comparing full saves.
fn round_trip(name: &str, doc: &mut Document, edit: impl FnOnce(&mut Document)) {
    let before = save(doc);
    let trailer = doc.trailer().clone();
    edit(doc);
    let after = save(doc);
    assert_ne!(before, after, "{name}: the edit shows");
    assert_eq!(doc.undo_steps(), 1, "{name}");
    assert!(doc.undo().unwrap(), "{name}");
    assert_eq!([doc.undo_steps(), doc.redo_steps()], [0, 1], "{name}");
    assert_eq!(doc.trailer(), &trailer, "{name}");
    assert_eq!(save(doc), before, "{name}: undone");
    assert!(doc.redo().unwrap(), "{name}");
    assert_eq!(save(doc), after, "{name}: redone");
    assert!(doc.undo().unwrap(), "{name}");
    assert_eq!(save(doc), before, "{name}: undone again");
    assert!(!doc.undo().unwrap(), "{name}");
}

#[test]
fn every_edit_undoes_and_redoes() {
    let base = base();
    for (name, edit) in EDITS {
        let mut doc = open(&base);
        doc.enable_undo(10).unwrap();
        round_trip(name, &mut doc, edit);
    }
}

#[test]
fn edits_of_edits_undo_too() {
    // Most objects are already in the overlay, not the file.
    for (name, edit) in EDITS {
        let mut doc = open(&base());
        doc.rotate_pages(&[2], 180).unwrap();
        doc.add_annotation(2, &square(20.0)).unwrap();
        write(&mut doc, 0, "earlier", helvetica());
        doc.enable_undo(10).unwrap();
        round_trip(name, &mut doc, edit);
    }
}

#[test]
fn embedded_font_text_undoes_and_redoes() {
    let mut doc = open(&base());
    doc.enable_undo(10).unwrap();
    let id = doc.add_font(&ttf(), 0).unwrap();
    let font = || DrawFont::Embedded(id);
    assert_eq!(doc.undo_steps(), 0, "adding a font is not a step");
    round_trip("first text", &mut doc, |d| write(d, 0, "embedded", font()));
    doc.redo().unwrap();
    // A draw that changes the font's objects, over an earlier one.
    doc.enable_undo(0).unwrap();
    doc.enable_undo(10).unwrap();
    round_trip("more glyphs", &mut doc, |d| write(d, 1, "quux ZYX", font()));
}

#[test]
fn undoing_everything_gives_the_file_back() {
    let original = corpus("generated/classic.pdf");
    let mut doc = open(&original);
    doc.enable_undo(100).unwrap();
    for edit in [0, 3, 13] {
        EDITS[edit].1(&mut doc);
        doc.checkpoint();
    }
    doc.trailer_mut().remove(b"Info");
    while doc.undo().unwrap() {}
    assert!(doc.overlay().is_empty());
    let incremental = SaveOptions {
        incremental: true,
        ..SaveOptions::default()
    };
    assert_eq!(doc.save(&incremental).unwrap(), original);
}

#[test]
fn off_by_default() {
    let mut doc = open(&base());
    doc.rotate_pages(&[0], 90).unwrap();
    doc.checkpoint();
    assert_eq!([doc.undo_steps(), doc.redo_steps()], [0, 0]);
    assert!(!doc.undo().unwrap());
    assert!(!doc.redo().unwrap());
    assert_eq!(
        doc.begin_edit().unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        doc.end_edit(true).unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    // Turned on, the edits made before stay.
    doc.enable_undo(5).unwrap();
    assert!(!doc.undo().unwrap());
    assert_eq!(angle(&doc), 90);
}

fn turn(doc: &mut Document) {
    doc.rotate_pages(&[0], 90).unwrap();
    doc.checkpoint();
}

fn angle(doc: &Document) -> i64 {
    doc.page_info(0).unwrap().rotate
}

#[test]
fn the_limit_drops_the_oldest_steps() {
    let mut doc = open(&base());
    doc.enable_undo(2).unwrap();
    for _ in 0..3 {
        turn(&mut doc);
    }
    assert_eq!(doc.undo_steps(), 2);
    assert!(doc.undo().unwrap() && doc.undo().unwrap());
    assert!(!doc.undo().unwrap());
    assert_eq!(angle(&doc), 90);
    assert!(doc.redo().unwrap() && doc.redo().unwrap());

    // Changing the limit keeps the newest steps.
    doc.enable_undo(1).unwrap();
    assert_eq!(doc.undo_steps(), 1);
    assert!(doc.undo().unwrap());
    assert_eq!(angle(&doc), 180);

    // With redo steps too, those furthest ahead go after the undo steps.
    doc.enable_undo(4).unwrap();
    doc.redo().unwrap();
    for _ in 0..3 {
        turn(&mut doc);
    }
    while doc.undo_steps() > 1 {
        doc.undo().unwrap();
    }
    assert_eq!([doc.undo_steps(), doc.redo_steps()], [1, 3]);
    let at = angle(&doc);
    doc.enable_undo(2).unwrap();
    assert_eq!([doc.undo_steps(), doc.redo_steps()], [0, 2]);
    assert!(doc.redo().unwrap() && doc.redo().unwrap() && !doc.redo().unwrap());
    assert_eq!(angle(&doc), (at + 180) % 360);

    // Zero forgets all steps and turns recording off.
    doc.enable_undo(0).unwrap();
    turn(&mut doc);
    assert_eq!([doc.undo_steps(), doc.redo_steps()], [0, 0]);
}

#[test]
fn a_new_edit_forgets_the_redo_steps() {
    let mut doc = open(&base());
    doc.enable_undo(10).unwrap();
    turn(&mut doc);
    doc.undo().unwrap();
    assert_eq!(doc.redo_steps(), 1);
    doc.rotate_pages(&[1], 90).unwrap();
    // Counted as soon as something changed, checkpoint or not.
    assert_eq!([doc.undo_steps(), doc.redo_steps()], [1, 0]);
    assert!(!doc.redo().unwrap());
    assert_eq!(doc.undo_steps(), 1);
}

#[test]
fn a_group_is_one_step_or_none() {
    let base = base();
    let mut doc = open(&base);
    doc.enable_undo(10).unwrap();
    let start = save(&doc);
    doc.begin_edit().unwrap();
    doc.rotate_pages(&[0], 90).unwrap();
    doc.checkpoint();
    doc.delete_pages(&[1]).unwrap();
    for refused in [
        doc.begin_edit(),
        doc.undo().map(|_| ()),
        doc.redo().map(|_| ()),
        doc.enable_undo(3),
        doc.enable_undo(0),
    ] {
        assert_eq!(refused.unwrap_err().kind, ErrorKind::InvalidArgument);
    }
    assert_eq!(doc.undo_steps(), 1);
    doc.end_edit(true).unwrap();
    assert_eq!(doc.undo_steps(), 1);
    let grouped = save(&doc);
    assert!(doc.undo().unwrap());
    assert_eq!(save(&doc), start);

    // Rolled back: no step, and what could be redone still can.
    doc.begin_edit().unwrap();
    doc.insert_blank_page(0, None).unwrap();
    write(&mut doc, 0, "gone", helvetica());
    doc.trailer_mut().remove(b"Info");
    assert_eq!(doc.redo_steps(), 0);
    doc.end_edit(false).unwrap();
    assert_eq!([doc.undo_steps(), doc.redo_steps()], [0, 1]);
    assert_eq!(save(&doc), start);
    assert_eq!(pages(&doc), 3);
    assert!(doc.redo().unwrap());
    assert_eq!(save(&doc), grouped);

    // An empty group leaves nothing.
    doc.undo().unwrap();
    doc.begin_edit().unwrap();
    doc.end_edit(true).unwrap();
    assert_eq!([doc.undo_steps(), doc.redo_steps()], [0, 1]);

    // Starting a group ends the step before it.
    doc.redo().unwrap();
    doc.rotate_pages(&[0], 90).unwrap();
    doc.begin_edit().unwrap();
    doc.rotate_pages(&[1], 90).unwrap();
    doc.end_edit(false).unwrap();
    assert_eq!(doc.undo_steps(), 2);
    assert_eq!(angle(&doc), 180);
}

fn sign_options() -> SignOptions {
    SignOptions {
        certificate: corpus("sign/rsa.pem"),
        chain: vec![corpus("sign/ca.pem")],
        time: Some("D:20261112120000Z".into()),
        ..SignOptions::default()
    }
}

#[test]
fn signing_is_not_a_step() {
    let original = corpus("generated/classic.pdf");
    let signed = |doc: &mut Document| {
        let prep = doc.prepare_signature(&sign_options()).unwrap();
        prep.finish(&[0x5a; 256], None).unwrap()
    };
    let mut plain = open(&original);
    plain.rotate_pages(&[0], 90).unwrap();
    let mut doc = open(&original);
    doc.enable_undo(10).unwrap();
    let start = save(&doc);
    doc.rotate_pages(&[0], 90).unwrap();
    let turned = save(&doc);

    // The same file as without undo, with a step not yet ended.
    assert_eq!(signed(&mut doc), signed(&mut plain));
    assert_eq!([doc.undo_steps(), doc.redo_steps()], [1, 0]);
    assert_eq!(save(&doc), turned);

    // One that fails after adding objects changes nothing either.
    assert!(doc.undo().unwrap());
    let missing = SignOptions {
        field: Some("nowhere".into()),
        ..sign_options()
    };
    assert!(doc.prepare_signature(&missing).is_err());
    signed(&mut doc);
    assert_eq!([doc.undo_steps(), doc.redo_steps()], [0, 1]);
    assert_eq!(save(&doc), start);
    assert!(doc.redo().unwrap());
    assert_eq!(save(&doc), turned);
    turn(&mut doc);
    assert_eq!(doc.undo_steps(), 2, "recording goes on");
}

#[test]
fn font_handles_and_object_numbers_stay_good() {
    let mut doc = open(&base());
    doc.enable_undo(10).unwrap();
    turn(&mut doc);
    doc.undo().unwrap();
    let id = doc.add_font(&ttf(), 0).unwrap();
    assert_eq!(doc.redo_steps(), 1, "adding a font keeps the redo steps");
    assert!(doc.add_font(b"not a font", 0).is_err());
    write(&mut doc, 0, "first", DrawFont::Embedded(id));
    doc.checkpoint();
    doc.begin_edit().unwrap();
    let inside = doc.add_font(&ttf(), 0).unwrap();
    write(&mut doc, 0, "rolled back", DrawFont::Embedded(inside));
    doc.end_edit(false).unwrap();
    while doc.undo().unwrap() {}
    assert!(!page_text(&doc, 0).contains("first"));
    for f in [id, inside] {
        write(&mut doc, 1, "still here", DrawFont::Embedded(f));
    }
    let again = open(&save(&doc));
    assert!(page_text(&again, 1).contains("still here"));

    let a = doc.add(Object::Integer(1)).unwrap();
    assert!(doc.undo().unwrap());
    assert_eq!(doc.get(a).unwrap(), &Object::Null);
    let b = doc.add(Object::Integer(2)).unwrap();
    assert!(b.num > a.num, "the number is not given out again");
}

/// Whether any stream of `bytes` shows `word`, as text or as a hex string.
fn holds(bytes: &[u8], word: &str) -> bool {
    let doc = open(bytes);
    let hex: String = word.bytes().map(|b| format!("{b:02x}")).collect();
    doc.object_ids().into_iter().any(|id| {
        let Ok(Object::Stream(s)) = doc.get(id) else {
            return false;
        };
        let data = doc.decoded(s).unwrap();
        let data = String::from_utf8_lossy(&data);
        data.contains(word) || data.to_ascii_lowercase().contains(&hex)
    })
}

#[test]
fn redacted_content_is_not_saved_and_comes_back() {
    let mut doc = Document::empty(OpenOptions::default());
    doc.insert_blank_page(0, Some((300.0, 200.0))).unwrap();
    write(&mut doc, 0, "SECRET", helvetica());
    let mut doc = open(&save(&doc));
    assert!(holds(&save(&doc), "SECRET"));
    doc.enable_undo(10).unwrap();
    doc.redact(0, &[Rect::new(0.0, 0.0, 300.0, 100.0)]).unwrap();
    assert!(!holds(&save(&doc), "SECRET"));
    assert!(doc.undo().unwrap());
    assert!(holds(&save(&doc), "SECRET"));
    assert!(page_text(&doc, 0).contains("SECRET"));
    assert!(doc.redo().unwrap());
    assert!(!holds(&save(&doc), "SECRET"));
}

#[test]
fn nothing_cached_outlives_an_undo() {
    let render = |doc: &Document| doc.render_page(0, &RenderOptions::default()).unwrap().data;
    let mut doc = open(&base());
    doc.enable_undo(10).unwrap();
    let (pixels, text) = (render(&doc), page_text(&doc, 0));
    doc.begin_edit().unwrap();
    write(&mut doc, 0, "extra words", helvetica());
    let rect = Rect::new(20.0, 120.0, 90.0, 180.0);
    doc.place_image(0, &picture(), rect, &ImageStamp::default())
        .unwrap();
    doc.set_field("name", FieldValue::Text("Grace".into()))
        .unwrap();
    doc.insert_blank_page(1, None).unwrap();
    doc.end_edit(true).unwrap();
    let (after_pixels, after_text) = (render(&doc), page_text(&doc, 0));
    assert_ne!(pixels, after_pixels);
    assert!(after_text.contains("extra words"));
    for _ in 0..2 {
        assert!(doc.undo().unwrap());
        assert_eq!(render(&doc), pixels);
        assert_eq!(page_text(&doc, 0), text);
        assert_eq!(pages(&doc), 3);
        assert_eq!(doc.fields().unwrap()[0].value, ["Ada"]);
        assert!(doc.redo().unwrap());
        assert_eq!(render(&doc), after_pixels);
        assert_eq!(page_text(&doc, 0), after_text);
        assert_eq!(pages(&doc), 4);
        assert_eq!(doc.fields().unwrap()[0].value, ["Grace"]);
    }
    // An image placed again after its object was undone is stored again.
    doc.undo().unwrap();
    doc.place_image(0, &picture(), rect, &ImageStamp::default())
        .unwrap();
    let again = open(&save(&doc));
    assert_eq!(render(&again), render(&doc));
    assert_ne!(render(&doc), pixels);
}

/// A linear congruential generator: the same sequence every run.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % n
    }
}

fn random_edit(doc: &mut Document, r: &mut Random, font: FontId, serial: usize) {
    let page = r.below(pages(doc));
    match r.below(7) {
        0 => doc.rotate_pages(&[page], 90).unwrap(),
        1 => doc.insert_blank_page(page, Some((200.0, 300.0))).unwrap(),
        2 if pages(doc) > 1 => doc.delete_pages(&[page]).unwrap(),
        3 => write(
            doc,
            page,
            &format!("text {serial}"),
            DrawFont::Embedded(font),
        ),
        4 => write(doc, page, &format!("text {serial}"), helvetica()),
        5 => {
            doc.add_annotation(page, &square(serial as f64)).unwrap();
        }
        _ => {
            let m = Metadata {
                title: Some(format!("title {serial}")),
                ..Metadata::default()
            };
            doc.set_metadata(&m).unwrap();
        }
    }
}

#[test]
fn a_random_walk_matches_a_stack_of_saves() {
    const LIMIT: usize = 6;
    for seed in 1..=3 {
        let mut r = Random(seed);
        let mut doc = open(&base());
        let font = doc.add_font(&ttf(), 0).unwrap();
        doc.enable_undo(LIMIT).unwrap();
        // The states reachable, and where the document is among them.
        let mut states = vec![save(&doc)];
        let mut at = 0usize;
        for serial in 0..120 {
            match r.below(10) {
                0..=2 => {
                    assert_eq!(doc.undo().unwrap(), at > 0);
                    at = at.saturating_sub(1);
                }
                3 | 4 => {
                    assert_eq!(doc.redo().unwrap(), at + 1 < states.len());
                    at = (at + 1).min(states.len() - 1);
                }
                5 => {
                    doc.begin_edit().unwrap();
                    random_edit(&mut doc, &mut r, font, serial);
                    random_edit(&mut doc, &mut r, font, serial + 1000);
                    doc.end_edit(false).unwrap();
                }
                kind => {
                    let group = kind == 6;
                    if group {
                        doc.begin_edit().unwrap();
                        random_edit(&mut doc, &mut r, font, serial + 1000);
                    }
                    random_edit(&mut doc, &mut r, font, serial);
                    if group {
                        doc.end_edit(true).unwrap();
                    } else {
                        doc.checkpoint();
                    }
                    states.truncate(at + 1);
                    states.push(save(&doc));
                    at += 1;
                    if states.len() > LIMIT + 1 {
                        states.remove(0);
                        at -= 1;
                    }
                }
            }
            assert_eq!(save(&doc), states[at], "seed {seed}, step {serial}");
            assert_eq!(doc.undo_steps(), at, "seed {seed}, step {serial}");
            assert_eq!(doc.redo_steps(), states.len() - 1 - at);
        }
    }
}

#[test]
fn what_a_failing_edit_left_can_be_undone() {
    let base = base();
    let next = open(&base).next_object_number();
    let mut partial = 0;
    // Too few object numbers for all the edit needs.
    for spare in 0..8 {
        let limits = Limits {
            max_objects: u64::from(next + spare),
            ..Limits::default()
        };
        let opts = OpenOptions {
            limits,
            ..OpenOptions::default()
        };
        let mut doc = Document::open(base.clone(), opts).unwrap();
        doc.enable_undo(10).unwrap();
        let before = save(&doc);
        let kind = NewFieldKind::Radio {
            options: vec![
                ("a".into(), Rect::new(1.0, 1.0, 20.0, 20.0)),
                ("b".into(), Rect::new(30.0, 1.0, 50.0, 20.0)),
            ],
            selected: None,
        };
        let field = NewField::new("pick", kind, Rect::new(1.0, 1.0, 20.0, 20.0));
        if doc.add_field(1, &field).is_ok() || doc.overlay().is_empty() {
            continue;
        }
        partial += 1;
        let after = save(&doc);
        assert_eq!(doc.undo_steps(), 1);
        assert!(doc.undo().unwrap());
        assert!(doc.overlay().is_empty());
        assert_eq!(save(&doc), before);
        assert!(doc.redo().unwrap());
        assert_eq!(save(&doc), after);
    }
    assert!(partial > 0, "no edit stopped half way");
}
