//! Layers (optional content groups, D283): listing, choosing them for one
//! render, and saving a new default configuration.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::render::VectorOptions;
use quire_pdf::{
    Document, ErrorKind, Layer, ObjId, Object, OpenOptions, Pixmap, RenderOptions, SaveOptions,
};

fn build(bodies: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes(),
    );
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<</Size {} /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n",
            bodies.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn stream(dict: &str, data: &str) -> String {
    format!(
        "<<{dict} /Length {}>>\nstream\n{data}\nendstream",
        data.len()
    )
}

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

/// The layers A, B and C are objects 5, 6 and 7. Left to right, the page
/// has 10 pt red strips in A, in B, in C and in a membership dictionary
/// (A and B both), a blue strip in no layer, and at 60 a green annotation
/// in C. `catalog` follows `/Pages`; `extra` objects start at 11.
fn file(catalog: &str, extra: &[&str]) -> Vec<u8> {
    let content = "\
        /OC /A BDC 1 0 0 rg 0 0 10 50 re f EMC \
        /OC /B BDC 1 0 0 rg 10 0 10 50 re f EMC \
        /OC /C BDC 1 0 0 rg 20 0 10 50 re f EMC \
        /OC /M BDC 1 0 0 rg 30 0 10 50 re f EMC \
        0 0 1 rg 40 0 10 50 re f";
    let mut objs = vec![
        format!("<</Type /Catalog /Pages 2 0 R {catalog}>>"),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Annots [9 0 R] \
         /Resources <</Properties <</A 5 0 R /B 6 0 R /C 7 0 R /M 8 0 R>>>>>>"
            .to_string(),
        stream("", content),
        "<</Type /OCG /Name (Alpha)>>".to_string(),
        // "Bêta ✓" in UTF-16BE.
        "<</Type /OCG /Name <FEFF004200EA0074006100202713>>>".to_string(),
        "<</Type /OCG /Name (Gamma)>>".to_string(),
        "<</Type /OCMD /OCGs [5 0 R 6 0 R] /P /AllOn>>".to_string(),
        "<</Type /Annot /Subtype /Square /OC 7 0 R /Rect [60 0 70 50] /AP <</N 10 0 R>>>>"
            .to_string(),
        stream("/BBox [0 0 10 50]", "0 1 0 rg 0 0 10 50 re f"),
    ];
    objs.extend(extra.iter().map(|s| (*s).to_string()));
    build(&objs)
}

fn open(bytes: Vec<u8>) -> Document {
    Document::open(bytes, OpenOptions::default()).unwrap()
}

/// `file` with `d` as the whole default configuration.
fn with_config(d: &str) -> Document {
    open(file(
        &format!("/OCProperties <</OCGs [5 0 R 6 0 R 7 0 R] /D <<{d}>>>>"),
        &[],
    ))
}

fn id(num: u32) -> ObjId {
    ObjId::new(num, 0)
}

fn px(p: &Pixmap, x: u32) -> [u8; 4] {
    let i = 25 * p.stride + (x as usize) * 4;
    [p.data[i], p.data[i + 1], p.data[i + 2], p.data[i + 3]]
}

/// The middle of the strips A, B, C, M, blue and the annotation.
fn strips(p: &Pixmap) -> [[u8; 4]; 6] {
    [5, 15, 25, 35, 45, 65].map(|x| px(p, x))
}

fn render(d: &Document, layers: &[(ObjId, bool)]) -> [[u8; 4]; 6] {
    let mut o = RenderOptions::default();
    o.layers = layers.to_vec();
    strips(&d.render_page(0, &o).unwrap())
}

fn shown(d: &Document) -> Vec<bool> {
    d.layers().unwrap().iter().map(|l| l.visible).collect()
}

fn summary(l: &Layer) -> (u32, &str, bool, bool) {
    (l.id.num, l.name.as_str(), l.visible, l.locked)
}

#[test]
fn layers_are_listed_as_the_default_configuration_shows_them() {
    // Duplicates, a membership dictionary, a stream, a missing object and
    // direct values in /OCGs aren't layers.
    let d = open(file(
        "/OCProperties <</OCGs [5 0 R 6 0 R 7 0 R 5 0 R 8 0 R 4 0 R 99 0 R 42 /X <<>>] \
         /D <</OFF [6 0 R] /Locked [7 0 R 42]>>>>",
        &[],
    ));
    let got = d.layers().unwrap();
    assert_eq!(
        got.iter().map(summary).collect::<Vec<_>>(),
        [
            (5, "Alpha", true, false),
            (6, "Bêta ✓", false, false),
            (7, "Gamma", true, true),
        ]
    );
    assert_eq!(
        shown(&with_config("/BaseState /OFF /ON [5 0 R]")),
        [true, false, false]
    );
    assert_eq!(
        shown(&with_config("/BaseState /Unchanged /OFF [7 0 R]")),
        [true, true, false]
    );
    // Malformed lists are ignored.
    assert_eq!(
        shown(&with_config(
            "/OFF 3 /ON (x) /Locked <<>> /RBGroups [1 [2] 5 0 R]"
        )),
        [true, true, true]
    );
    assert_eq!(open(file("", &[])).layers().unwrap(), []);
    assert_eq!(open(file("/OCProperties 5", &[])).layers().unwrap(), []);
    // No /D: everything is shown. A layer without a name has an empty one.
    let d = open(file(
        "/OCProperties <</OCGs [11 0 R]>>",
        &["<</Type /OCG>>"],
    ));
    assert_eq!(
        d.layers().unwrap().iter().map(summary).collect::<Vec<_>>(),
        [(11, "", true, false)]
    );
}

#[test]
fn a_render_chooses_layers_without_touching_the_document() {
    let d = with_config("/OFF [6 0 R]");
    let default = [RED, WHITE, RED, WHITE, BLUE, GREEN];
    assert_eq!(render(&d, &[]), default);
    let before = d.save(&SaveOptions::default()).unwrap();

    // B on (so M, which needs A and B, shows too), C off (and its annotation).
    let choices = [(id(6), true), (id(7), false)];
    assert_eq!(render(&d, &choices), [RED, RED, WHITE, RED, BLUE, WHITE]);
    assert_eq!(
        render(&d, &[(id(5), false)]),
        [WHITE, WHITE, RED, WHITE, BLUE, GREEN]
    );

    // SVG and PDF output match what a file with that default gives.
    let same = with_config("/OFF [7 0 R]");
    let mut o = VectorOptions::default();
    o.layers = choices.to_vec();
    let plain = VectorOptions::default();
    let svg = d.render_page_svg(0, &o).unwrap();
    assert_eq!(svg, same.render_page_svg(0, &plain).unwrap());
    assert_ne!(svg, d.render_page_svg(0, &plain).unwrap());
    let out = d.pages_to_pdf(&[0], &o).unwrap();
    assert_eq!(render(&out, &[]), [RED, RED, WHITE, RED, BLUE, WHITE]);
    let out = d.pages_to_pdf(&[0], &plain).unwrap();
    assert_eq!(render(&out, &[]), default);

    assert_eq!(render(&d, &[]), default);
    assert_eq!(d.save(&SaveOptions::default()).unwrap(), before);
    assert_eq!(shown(&d), [true, false, true]);
    assert!(d.overlay().is_empty());
}

#[test]
fn radio_button_groups() {
    let d = with_config("/OFF [6 0 R 7 0 R] /RBGroups [[5 0 R 6 0 R 7 0 R] 99 0 R 5]");
    let choose = |c: &[(ObjId, bool)]| d.layer_choices(c).unwrap();
    assert_eq!(
        choose(&[(id(6), true)]),
        [(id(5), false), (id(6), true), (id(7), false)]
    );
    // Members the caller chose keep their state.
    assert_eq!(
        choose(&[(id(6), true), (id(5), true)]),
        [(id(5), true), (id(6), true), (id(7), false)]
    );
    // Choosing off implies nothing; a later choice wins.
    assert_eq!(choose(&[(id(5), false)]), [(id(5), false)]);
    assert_eq!(choose(&[(id(6), true), (id(6), false)]), [(id(6), false)]);
    assert_eq!(choose(&[]), []);
    let expanded = choose(&[(id(6), true)]);
    assert_eq!(
        render(&d, &expanded),
        [WHITE, RED, WHITE, WHITE, BLUE, WHITE]
    );
    // RenderOptions applies what it is given, groups or not.
    assert_eq!(
        render(&d, &[(id(6), true)]),
        [RED, RED, WHITE, RED, BLUE, WHITE]
    );

    for bad in [id(8), id(99), ObjId::new(5, 1)] {
        let e = d.layer_choices(&[(id(5), true), (bad, true)]).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidArgument);
    }
    let mut d = d;
    let e = d.set_default_layers(&[(id(8), true)]).unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
    d.set_default_layers(&[]).unwrap();
    assert!(d.overlay().is_empty());

    d.set_default_layers(&[(id(7), true)]).unwrap();
    assert_eq!(shown(&d), [false, false, true]);
}

/// The dictionary `keys` lead to from the catalog, following references.
fn at<'a>(d: &'a Document, keys: &[&str]) -> &'a quire_pdf::Dict {
    let mut dict = d.catalog().unwrap();
    for k in keys {
        dict = d.get_key(dict, k.as_bytes()).unwrap().as_dict().unwrap();
    }
    dict
}

fn refs(d: &Document, dict: &quire_pdf::Dict, key: &str) -> Vec<u32> {
    match d.get_key(dict, key.as_bytes()).unwrap() {
        Object::Array(a) => a.iter().map(|o| o.as_ref_id().unwrap().num).collect(),
        Object::Null => Vec::new(),
        o => panic!("{key} is {o:?}"),
    }
}

/// The layers' states in the saved and reopened document, by name.
fn reopened(d: &Document, opts: &SaveOptions) -> (Vec<(String, bool)>, [[u8; 4]; 6]) {
    let out = open(d.save(opts).unwrap());
    let layers = out.layers().unwrap();
    let states = layers.into_iter().map(|l| (l.name, l.visible)).collect();
    (states, render(&out, &[]))
}

#[test]
fn a_new_default_is_saved_wherever_the_configuration_is_held() {
    let ocgs = "/OCGs [5 0 R 6 0 R 7 0 R]";
    let config = "<</Name (Mine) /OFF [6 0 R] /Order [5 0 R]>>";
    // (catalog, objects from 11, the object rewritten)
    let cases: Vec<(String, Vec<String>, u32)> = vec![
        (format!("/OCProperties <<{ocgs} /D {config}>>"), vec![], 1),
        (
            "/OCProperties 11 0 R".into(),
            vec![format!("<<{ocgs} /D {config}>>")],
            11,
        ),
        (
            format!("/OCProperties <<{ocgs} /D 11 0 R>>"),
            vec![config.into()],
            11,
        ),
        (
            "/OCProperties 11 0 R".into(),
            vec![
                format!("<<{ocgs} /D 12 0 R>>"),
                "13 0 R".into(),
                config.into(),
            ],
            13,
        ),
    ];
    for (catalog, extra, written) in cases {
        let extra: Vec<&str> = extra.iter().map(String::as_str).collect();
        let mut d = open(file(&catalog, &extra));
        d.set_default_layers(&[(id(6), true), (id(7), false)])
            .unwrap();
        assert_eq!(
            d.overlay().keys().copied().collect::<Vec<_>>(),
            [written],
            "{catalog}"
        );
        let cfg = at(&d, &["OCProperties", "D"]);
        assert_eq!(refs(&d, cfg, "OFF"), [7]);
        assert_eq!(refs(&d, cfg, "ON"), []);
        // Other keys stay.
        assert!(cfg.get(b"Name").is_some() && cfg.get(b"Order").is_some());
        assert_eq!(shown(&d), [true, true, false]);
        let want = [RED, RED, WHITE, RED, BLUE, WHITE];
        assert_eq!(render(&d, &[]), want);
        let names = vec![
            ("Alpha".to_string(), true),
            ("Bêta ✓".to_string(), true),
            ("Gamma".to_string(), false),
        ];
        let incremental = SaveOptions {
            incremental: true,
            ..SaveOptions::default()
        };
        for opts in [SaveOptions::default(), incremental] {
            assert_eq!(reopened(&d, &opts), (names.clone(), want), "{catalog}");
        }
    }

    // A missing /D, and one that isn't a dictionary.
    for d_entry in ["", "/D 99 0 R", "/D 7"] {
        let mut d = open(file(&format!("/OCProperties <<{ocgs} {d_entry}>>"), &[]));
        d.set_default_layers(&[(id(5), false)]).unwrap();
        assert_eq!(d.overlay().keys().copied().collect::<Vec<_>>(), [1]);
        assert_eq!(refs(&d, at(&d, &["OCProperties", "D"]), "OFF"), [5]);
        assert_eq!(shown(&d), [false, true, true]);
    }
}

#[test]
fn a_new_default_follows_the_base_state() {
    // BaseState OFF: only /ON matters.
    let mut d = with_config("/BaseState /OFF /ON [5 0 R 7 0 R] /OFF [6 0 R]");
    d.set_default_layers(&[(id(5), false), (id(6), true)])
        .unwrap();
    let cfg = at(&d, &["OCProperties", "D"]);
    assert_eq!(refs(&d, cfg, "ON"), [7, 6]);
    assert_eq!(refs(&d, cfg, "OFF"), []);
    assert_eq!(shown(&d), [false, true, true]);

    // Unchanged: both lists say what was chosen.
    let mut d = with_config("/BaseState /Unchanged /ON [6 0 R] /OFF [5 0 R]");
    d.set_default_layers(&[(id(5), true), (id(6), false)])
        .unwrap();
    let cfg = at(&d, &["OCProperties", "D"]);
    assert_eq!(refs(&d, cfg, "ON"), [5]);
    assert_eq!(refs(&d, cfg, "OFF"), [6]);
    assert_eq!(shown(&d), [true, false, true]);

    // ON, the default: a layer turned on is only taken out of the lists.
    let mut d = with_config("/BaseState /ON /ON [5 0 R] /OFF [6 0 R]");
    d.set_default_layers(&[(id(6), true)]).unwrap();
    let cfg = at(&d, &["OCProperties", "D"]);
    assert_eq!(refs(&d, cfg, "ON"), [5]);
    assert_eq!(refs(&d, cfg, "OFF"), []);
}

#[test]
fn a_new_default_leaves_the_view_usage_entries() {
    // Indirect /AS, an indirect entry and an indirect /OCGs.
    let mut d = open(file(
        "/OCProperties <</OCGs [5 0 R 6 0 R 7 0 R] /D <</AS 11 0 R>>>>",
        &[
            "[12 0 R <</Event /Print /OCGs 13 0 R /Category [/Print]>> \
              <</Event /View /OCGs 13 0 R /Category [/View]>> \
              <</Event /Export /OCGs [5 0 R]>> <</Event /View /OCGs [7 0 R]>> 3]",
            "<</Event /View /OCGs [5 0 R 6 0 R] /Category [/View]>>",
            "[5 0 R 7 0 R]",
        ],
    ));
    d.set_default_layers(&[(id(5), false)]).unwrap();
    assert_eq!(d.overlay().keys().copied().collect::<Vec<_>>(), [1]);
    let cfg = at(&d, &["OCProperties", "D"]);
    let Some(Object::Array(apps)) = cfg.get(b"AS") else {
        panic!("/AS is inlined");
    };
    let app = |i: usize| apps[i].as_dict().unwrap();
    // The View entries lose layer 5; Print and Export keep it.
    assert_eq!(refs(&d, app(0), "OCGs"), [6]);
    assert!(app(0).get(b"Category").is_some());
    assert_eq!(app(1).get(b"OCGs").unwrap().as_ref_id(), Some(id(13)));
    assert_eq!(refs(&d, app(2), "OCGs"), [7]);
    assert_eq!(refs(&d, app(3), "OCGs"), [5]);
    assert_eq!(
        apps[4].as_dict().unwrap().get(b"OCGs").unwrap(),
        &Object::Array(vec![Object::Ref(id(7))])
    );
    assert_eq!(apps[5], Object::Integer(3));

    // Nothing to remove: the indirect /AS stays indirect.
    let mut d = open(file(
        "/OCProperties <</OCGs [5 0 R] /D <</AS 11 0 R>>>>",
        &["[<</Event /Print /OCGs [5 0 R]>>]"],
    ));
    d.set_default_layers(&[(id(5), false)]).unwrap();
    let cfg = at(&d, &["OCProperties", "D"]);
    assert_eq!(cfg.get(b"AS").unwrap().as_ref_id(), Some(id(11)));
}

#[test]
fn shared_view_entries_are_bounded() {
    // One /AS entry named 1,000 times is rewritten once.
    let many = |r: &str, n: usize| format!("[{}]", vec![r; n].join(" "));
    let mut d = open(file(
        "/OCProperties <</OCGs [5 0 R] /D <</AS 11 0 R>>>>",
        &[
            &many("12 0 R", 1000),
            "<</Event /View /OCGs [5 0 R 6 0 R]>>",
        ],
    ));
    d.set_default_layers(&[(id(5), false)]).unwrap();
    let cfg = at(&d, &["OCProperties", "D"]);
    let Some(Object::Array(apps)) = cfg.get(b"AS") else {
        panic!("/AS is inlined");
    };
    assert_eq!(apps.len(), 1);
    assert_eq!(refs(&d, apps[0].as_dict().unwrap(), "OCGs"), [6]);

    // Different entries that share one long list are refused, unchanged.
    let mut d = open(file(
        "/OCProperties <</OCGs [5 0 R] /D <</AS 11 0 R>>>>",
        &[
            &many("<</Event /View /OCGs 12 0 R>>", 400),
            &many("5 0 R", 400),
        ],
    ));
    let e = d.set_default_layers(&[(id(5), false)]).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Limit(quire_pdf::LimitKind::ObjectCount));
    assert!(d.overlay().is_empty());
}

#[test]
fn long_names_are_cut() {
    let name = format!("({})", "n".repeat(5000));
    let mut bytes = file(
        "/OCProperties <</OCGs [11 0 R]>>",
        &["<</Type /OCG /Name 12 0 R>>", &name],
    );
    let d = open(std::mem::take(&mut bytes));
    assert_eq!(d.layers().unwrap()[0].name.len(), 4096);
}
