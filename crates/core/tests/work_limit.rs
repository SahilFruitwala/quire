//! `Limits::max_work`: one operation on a crafted page stops with a typed
//! error.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use quire_pdf::render::VectorOptions;
use quire_pdf::{
    Document, DrawFont, DrawTextOptions, ErrorKind, LimitKind, Limits, OpenOptions, Rect,
    RedactOptions, RenderOptions, SaveOptions, TextOptions,
};

fn pdf(objects: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    let size = objects.len() + 1;
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    out
}

fn stream(dict: &str, body: &str) -> String {
    format!(
        "<< {dict} /Length {} >>\nstream\n{body}\nendstream",
        body.len()
    )
}

/// A 10 × 10 page (so that its pixels add little to the limit) with
/// `content`, and `forms` as objects 5 on, each drawn by the name `/X`
/// from the one before it; the first from the page.
fn page(content: &str, forms: &[&str]) -> Vec<u8> {
    let xobject = |i: usize| {
        if i < forms.len() {
            format!(
                "/Resources << /XObject << /X {} 0 R >> /Font << /F << /Type /Font \
                 /Subtype /Type1 /BaseFont /Helvetica >> >> >>",
                i + 5
            )
        } else {
            "/Resources << /Font << /F << /Type /Font /Subtype /Type1 \
             /BaseFont /Helvetica >> >> >>"
                .to_owned()
        }
    };
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Contents 4 0 R {} >>",
            xobject(0)
        ),
        stream("", content),
    ];
    for (i, f) in forms.iter().enumerate() {
        let dict = format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 10 10] {}",
            xobject(i + 1)
        );
        objects.push(stream(&dict, f));
    }
    pdf(&objects)
}

/// Forms five deep, each drawing the next ten times: 100,000 runs of the
/// last one.
fn nested() -> Vec<u8> {
    let ten = "/X Do ".repeat(10);
    page(
        &ten,
        &[&ten, &ten, &ten, &ten, "BT /F 1 Tf 1 1 Td (a) Tj ET"],
    )
}

fn open(bytes: &[u8], max_work: u64) -> Document {
    let opts = OpenOptions {
        limits: Limits {
            max_work,
            ..Limits::default()
        },
        ..OpenOptions::default()
    };
    Document::open(bytes.to_vec(), opts).unwrap()
}

fn over<T: std::fmt::Debug>(r: quire_pdf::Result<T>) {
    assert_eq!(r.unwrap_err().kind, ErrorKind::Limit(LimitKind::Work));
}

/// The least `max_work` `run` succeeds with.
fn least(bytes: &[u8], run: impl Fn(&Document) -> bool) -> u64 {
    let (mut lo, mut hi) = (0, 1 << 32);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if run(&open(bytes, mid)) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}

#[test]
fn nested_forms_are_refused() {
    let doc = open(&nested(), 1_000_000);
    over(doc.render_page(0, &RenderOptions::default()));
    over(doc.page_text(0, &TextOptions::default()));
    over(doc.render_page_svg(0, &VectorOptions::default()));
    over(doc.pages_to_pdf(&[0], &VectorOptions::default()));
}

#[test]
fn repeated_fills_are_refused() {
    let bytes = page(&"0 0 10 10 re f ".repeat(5_000), &[]);
    let doc = open(&bytes, 500_000);
    over(doc.render_page(0, &RenderOptions::default()));
}

#[test]
fn distinct_glyphs_cost_more_than_one_repeated() {
    let font = std::fs::read(format!(
        "{}/tests/data/text-latin.ttf",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let distinct: String = ('!'..='~').chain('À'..='ž').collect();
    let repeated = "o".repeat(distinct.chars().count());
    let mut doc = Document::empty(OpenOptions::default());
    let f = doc.add_font(&font, 0).unwrap();
    let opts = DrawTextOptions {
        font: DrawFont::Embedded(f),
        size: 2.0,
        ..DrawTextOptions::default()
    };
    for (i, text) in [&repeated, &distinct].into_iter().enumerate() {
        doc.insert_blank_page(i, Some((300.0, 200.0))).unwrap();
        doc.draw_text(i, text, Rect::new(0.0, 0.0, 300.0, 200.0), &opts)
            .unwrap();
    }
    let bytes = doc.save(&SaveOptions::default()).unwrap();
    let mut small = RenderOptions::default();
    small.dpi = Some(1.0);
    let enough = least(&bytes, |d| d.render_page(0, &small).is_ok());
    over(open(&bytes, enough).render_page(1, &small));
}

#[test]
fn each_operation_starts_the_count_again() {
    let bytes = page(&"0 0 10 10 re f BT /F 1 Tf (ab) Tj ET ".repeat(200), &[]);
    // At the least limit one run passes with, a second must pass too.
    let render = RenderOptions::default();
    let limit = least(&bytes, |d| d.render_page(0, &render).is_ok());
    let doc = open(&bytes, limit);
    let first = doc.render_page(0, &render).unwrap();
    let second = doc.render_page(0, &render).unwrap();
    assert_eq!(first.data, second.data);
    let text = |d: &Document| d.page_text(0, &TextOptions::default());
    let limit = least(&bytes, |d| text(d).is_ok());
    let doc = open(&bytes, limit);
    assert_eq!(text(&doc).unwrap().text(), text(&doc).unwrap().text());
}

#[test]
fn a_huge_stroke_outline_is_refused() {
    // 50,000 dashes of one line: more than a 100 KB render limit holds.
    let bytes = page("[.01 .01] 0 d 0 0 m 1000 0 l S", &[]);
    let doc = open(&bytes, Limits::default().max_work);
    let mut opts = RenderOptions::default();
    opts.max_bytes = 100_000;
    let err = doc.render_page(0, &opts).unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidArgument);
    assert!(err.to_string().contains("a stroke needs more"), "{err}");
}

#[test]
fn redaction_over_the_limit_fails() {
    let all = [Rect::new(0.0, 0.0, 10.0, 10.0)];
    let mut doc = open(&nested(), 1_000_000);
    over(doc.redact_page(0, &all, &RedactOptions::default()));
    let mut doc = open(&nested(), 1_000_000);
    over(doc.redact_page_text(0, &all));
}

/// `n` pages, `side` points square, that all draw `content`, under which
/// `/A` draws `/B` ten times, and `/B` draws `/C` ten times. Each page also lists a form it
/// never draws, which a clean save removes from the pages it reads.
fn many(n: usize, side: u32, content: &str) -> Vec<u8> {
    let kids: String = (0..n).map(|i| format!("{} 0 R ", i + 3)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {n} >>"),
    ];
    let (stream_num, a, b, c) = (n + 3, n + 4, n + 5, n + 6);
    for _ in 0..n {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {side} {side}] /Contents {stream_num} 0 R \
             /Resources << /XObject << /A {a} 0 R /B {b} 0 R /C {c} 0 R /Unused {c} 0 R >> \
             /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>"
        ));
    }
    objects.push(stream("", content));
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 10 10]";
    objects.push(stream(form, &"/B Do ".repeat(10)));
    objects.push(stream(form, &"/C Do ".repeat(10)));
    let leaf = "q Q ".repeat(30);
    objects.push(stream(form, &leaf));
    pdf(&objects)
}

const PAGES: usize = 40;
/// Enough for any one page of `many`, not for all of them.
const WORK: u64 = 12_000_000;

fn costly() -> Vec<u8> {
    many(PAGES, 10, &"/A Do ".repeat(10))
}

fn file_over<T: std::fmt::Debug>(r: quire_pdf::Result<T>) {
    let e = r.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Limit(LimitKind::Work));
    assert!(e.to_string().contains("the file's pages need more"), "{e}");
}

/// Run each page in turn: some pass, and all after those fail on the file's
/// limit. Returns how many passed.
fn until_refused(run: impl Fn(usize) -> quire_pdf::Result<()>) -> usize {
    let passed = (0..PAGES).take_while(|&i| run(i).is_ok()).count();
    assert!((3..PAGES).contains(&passed), "{passed} pages passed");
    // The page that failed has been run once: run it again with the rest.
    for i in passed..PAGES {
        file_over(run(i));
    }
    passed
}

#[test]
fn many_costly_pages_are_refused_together() {
    let bytes = costly();
    let render = RenderOptions::default();
    let text = TextOptions::default();
    // The last page alone is within one operation's limit.
    let doc = open(&bytes, WORK);
    doc.render_page(PAGES - 1, &render).unwrap();
    doc.page_text(PAGES - 1, &text).unwrap();

    let doc = open(&bytes, WORK);
    until_refused(|i| doc.render_page(i, &render).map(drop));
    let doc = open(&bytes, WORK);
    until_refused(|i| doc.page_text(i, &text).map(drop));

    let all: Vec<usize> = (0..PAGES).collect();
    file_over(open(&bytes, WORK).pages_to_pdf(&all, &VectorOptions::default()));
}

#[test]
fn a_page_gives_the_same_result_after_the_file_limit_is_used_up() {
    let bytes = costly();
    let doc = open(&bytes, WORK);
    let render = RenderOptions::default();
    let first = doc.render_page(0, &render).unwrap();
    let passed = until_refused(|i| doc.render_page(i, &render).map(drop));
    for i in [0, passed - 1] {
        assert_eq!(doc.render_page(i, &render).unwrap().data, first.data);
    }
    file_over(doc.render_page(passed, &render));
    file_over(doc.render_page(PAGES - 1, &render));
}

#[test]
fn one_page_rendered_again_and_again_counts_once() {
    let doc = open(&costly(), WORK);
    for _ in 0..50 {
        doc.render_page(0, &RenderOptions::default()).unwrap();
    }
}

#[test]
fn many_light_pages_all_pass() {
    let doc = open(&many(PAGES, 10, "0 0 9 9 re f BT /F 1 Tf (ab) Tj ET"), WORK);
    for i in 0..PAGES {
        doc.render_page(i, &RenderOptions::default()).unwrap();
        doc.page_text(i, &TextOptions::default()).unwrap();
    }
}

#[test]
fn clean_saves_of_many_costly_pages_give_the_same_bytes() {
    let bytes = costly();
    let opts = SaveOptions {
        clean: true,
        ..SaveOptions::default()
    };
    let doc = open(&bytes, WORK);
    let first = doc.save(&opts).unwrap();
    assert_eq!(doc.save(&opts).unwrap(), first);
    // The pages past the file's limit weren't read, so they keep what they
    // list.
    let all_read = open(&bytes, Limits::default().max_work).save(&opts);
    assert!(first.len() > all_read.unwrap().len());
}

#[test]
fn stream_data_put_in_by_edits_adds_room() {
    let opts = OpenOptions {
        limits: Limits {
            max_work: 500_000,
            ..Limits::default()
        },
        ..OpenOptions::default()
    };
    let mut doc = Document::empty(opts);
    let text = DrawTextOptions {
        size: 1.0,
        ..DrawTextOptions::default()
    };
    for i in 0..PAGES {
        doc.insert_blank_page(i, Some((300.0, 10.0))).unwrap();
        doc.draw_text(i, &"o".repeat(400), Rect::new(0.0, 0.0, 300.0, 10.0), &text)
            .unwrap();
    }
    // There is no file, so without the data the pages would share only four
    // operations' work.
    for i in 0..PAGES {
        doc.page_text(i, &TextOptions::default()).unwrap();
    }
}

#[test]
fn large_pages_of_vector_output_are_counted() {
    let bytes = many(PAGES, 1000, &"/A Do ".repeat(10));
    let vector = VectorOptions::default();
    let all: Vec<usize> = (0..PAGES).collect();
    file_over(open(&bytes, WORK).pages_to_pdf(&all, &vector));
    let doc = open(&bytes, WORK);
    until_refused(|i| doc.render_page_svg(i, &vector).map(drop));
}

#[test]
fn a_page_charged_without_end_counts_as_one_operation() {
    // One stream of 10,000 bytes listed 200 times: too much to parse.
    let contents = "4 0 R ".repeat(200);
    let page = |contents: &str| {
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Contents {contents} >>")
    };
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R 5 0 R 6 0 R] /Count 3 >>".to_owned(),
        page(&format!("[{contents}]")),
        stream("", &format!("0 0 9 9 re f{}", " ".repeat(10_000))),
    ];
    objects.extend([page("4 0 R"), page("4 0 R")]);
    let doc = open(&pdf(&objects), WORK);
    let render = RenderOptions::default();
    over(doc.render_page(0, &render));
    doc.render_page(1, &render).unwrap();
    doc.render_page(2, &render).unwrap();
}

/// `n` pages that share their resources and 300,000 bytes of space, each
/// drawing an image of its own after them.
fn shared_resources(n: usize) -> Vec<u8> {
    let kids: String = (0..n).map(|i| format!("{} 0 R ", i + 4)).collect();
    let images: String = (0..n)
        .map(|i| format!("/I{i} {} 0 R ", 4 + n + i))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {n} >>"),
        format!("<< /XObject << {images}>> >>"),
    ];
    let space = 4 + 2 * n;
    for i in 0..n {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Resources 3 0 R \
             /Contents [{space} 0 R {} 0 R] >>",
            space + 1 + i
        ));
    }
    let image = "/Type /XObject /Subtype /Image /Width 1 /Height 1 \
                 /ColorSpace /DeviceGray /BitsPerComponent 8";
    objects.extend((0..n).map(|_| stream(image, "a")));
    objects.push(stream("", &" ".repeat(300_000)));
    objects.extend((0..n).map(|i| stream("", &format!("q 10 0 0 10 0 0 cm /I{i} Do Q"))));
    // Compressed, so that the space adds little to the file.
    let doc = open(&pdf(&objects), Limits::default().max_work);
    let save = SaveOptions {
        compress: true,
        ..SaveOptions::default()
    };
    doc.save(&save).unwrap()
}

#[test]
fn redacting_every_page_does_not_count_the_others_again() {
    let n = 24;
    let mut doc = open(&shared_resources(n), 5_000_000);
    let all = [Rect::new(0.0, 0.0, 10.0, 10.0)];
    for i in 0..n {
        // Its image is needed by no page: all of them are read to see that.
        doc.redact_page(i, &all, &RedactOptions::default()).unwrap();
    }
}
