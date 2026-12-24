#![no_main]
//! Content parser, writer and state tracker (#93) must never panic, and
//! written output must be stable (write → parse → write gives the same
//! bytes) when there are no inline images (garbage inline-image data
//! without a real `EI` is ambiguous). A draw on a page with the content
//! reads it with the quick scan and, in a debug build, checks that against
//! the plain one (D252).
use libfuzzer_sys::fuzz_target;
use quire_pdf::content::{Op, StateTracker, parse, write};
use quire_pdf::font::CMap;
use quire_pdf::object::{Dict, Name, Object, Stream, StreamData};
use quire_pdf::{Document, DrawMode, Drawing, FillRule, OpenOptions};

fuzz_target!(|data: &[u8]| {
    // The same bytes as a CMap program (#94).
    let cmap = CMap::parse(data);
    let _ = cmap.codes(data);
    let ops = parse(data);
    let mut t = StateTracker::new();
    for op in &ops {
        t.apply(op);
    }
    // Writing is stable: whole-valued reals are written without a point
    // (`0.0` → `0`, the same value), so compare written bytes, not types.
    let once = write(&ops);
    let again = write(&parse(&once));
    if !ops.iter().any(|o| matches!(o, Op::InlineImage(_))) {
        assert_eq!(once, again);
    }

    let mut doc = Document::empty(OpenOptions::default());
    doc.insert_blank_page(0, None).unwrap();
    let stream = Stream {
        dict: Dict::new(),
        data: StreamData::Owned {
            bytes: data.to_vec(),
            encoded: false,
        },
    };
    let content = doc.add(Object::Stream(Box::new(stream))).unwrap();
    let id = doc.pages().unwrap()[0].id;
    let mut page = doc.get(id).unwrap().as_dict().unwrap().clone();
    page.insert(Name::from("Contents"), Object::Ref(content));
    doc.set(id, Object::Dict(page));
    let mut d = Drawing::new();
    d.rect(1.0, 1.0, 5.0, 5.0).fill(FillRule::NonZero);
    let _ = doc.draw(0, &d, DrawMode::Append);
});
