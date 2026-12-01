//! `redact_file <in.pdf> <base.pdf> <redacted.pdf>`: save the input as is,
//! and again with a band across the middle of every page (40–60% of the
//! displayed height, full width) redacted with black boxes (#99). Prints
//! one JSON line per page: what was removed, and `leaks`, the glyphs of
//! the saved output whose box centre is still inside the band (Quire's
//! own geometry over page content and forms), and `rows`, the displayed
//! band widened to the glyphs it overlaps (whole glyphs go, so pixels
//! there may change), and `undrawn`, how many more `/XObject` resources
//! the redacted page lists without drawing them than the plain save does
//! (an original left behind would keep its unredacted data in the file).
//! The harness
//! (`tests/harness/redact.mjs`) checks the rest with pdf.js and qpdf.
use quire_pdf::content::walk_page;
use quire_pdf::redact::DisplayFrame;
use quire_pdf::{Document, OpenOptions, Rect, SaveOptions};

/// The band in displayed-page coordinates.
fn band(doc: &Document, page: &quire_pdf::Page) -> Rect {
    let (w, h) = DisplayFrame::of(doc, page).size();
    Rect::new(0.0, 0.4 * h, w, 0.6 * h)
}

/// The band's rows widened to every glyph box overlapping it.
fn rows(doc: &Document, page: &quire_pdf::Page, b: &Rect) -> Result<(f64, f64), quire_pdf::Error> {
    let frame = DisplayFrame::of(doc, page);
    let user = frame.to_user(b);
    let (mut v0, mut v1) = (b.y0, b.y1);
    walk_page(doc, page, &mut |v| {
        for g in v.glyphs {
            if g.bbox.intersect(&user).is_none() {
                continue;
            }
            for (x, y) in [(g.bbox.x0, g.bbox.y0), (g.bbox.x1, g.bbox.y1)] {
                let (_, dv) = frame.to_display(x, y);
                v0 = v0.min(dv);
                v1 = v1.max(dv);
            }
        }
    })?;
    Ok((v0, v1))
}

fn run(input: &str, base: &str, redacted: &str) -> Result<(), String> {
    let e = |e: quire_pdf::Error| e.to_string();
    let data = std::fs::read(input).map_err(|e| e.to_string())?;
    let mut doc = Document::open(data, OpenOptions::default()).map_err(e)?;
    let opts = SaveOptions::default();
    let base_bytes = doc.save(&opts).map_err(e)?;
    std::fs::write(base, &base_bytes).map_err(|e| e.to_string())?;
    let based = Document::open(base_bytes, OpenOptions::default()).map_err(e)?;
    let base_pages = based.pages().map_err(e)?;
    let pages = doc.pages().map_err(e)?;
    let mut reports = Vec::new();
    for (i, page) in pages.iter().enumerate() {
        let b = band(&doc, page);
        let r = rows(&doc, page, &b).map_err(e)?;
        reports.push((b, r, doc.redact(i, &[b]).map_err(e)?));
    }
    let out = doc.save(&opts).map_err(e)?;
    std::fs::write(redacted, &out).map_err(|e| e.to_string())?;

    let re = Document::open(out, OpenOptions::default()).map_err(e)?;
    for (i, (page, (b, (v0, v1), r))) in re.pages().map_err(e)?.iter().zip(&reports).enumerate() {
        let user = DisplayFrame::of(&re, page).to_user(b);
        let mut leaks = 0usize;
        walk_page(&re, page, &mut |v| {
            for g in v.glyphs {
                let (cx, cy) = ((g.bbox.x0 + g.bbox.x1) / 2.0, (g.bbox.y0 + g.bbox.y1) / 2.0);
                if cx > user.x0 && cx < user.x1 && cy > user.y0 && cy < user.y1 {
                    leaks = leaks.saturating_add(1);
                }
            }
        })
        .map_err(e)?;
        let undrawn =
            undrawn(&re, page).saturating_sub(base_pages.get(i).map_or(0, |p| undrawn(&based, p)));
        println!(
            "{{\"page\":{},\"glyphs\":{},\"painted\":{},\"imagesRemoved\":{},\"paths\":{},\"shadings\":{},\
             \"formsCopied\":{},\"formsRemoved\":{},\"annotations\":{},\"leaks\":{leaks},\"undrawn\":{undrawn},\"rows\":[{v0:.2},{v1:.2}]}}",
            i.saturating_add(1),
            r.text.glyphs,
            r.images.painted,
            r.images.removed,
            r.line_art.paths,
            r.line_art.shadings,
            r.forms_copied,
            r.forms_removed,
            r.annotations,
        );
    }
    Ok(())
}

/// `/XObject` resources of `page` that its own content never draws.
fn undrawn(doc: &Document, page: &quire_pdf::Page) -> usize {
    let drawn: std::collections::HashSet<Vec<u8>> = doc
        .page_content(page)
        .map(|c| quire_pdf::content::parse(&c))
        .unwrap_or_default()
        .iter()
        .filter(|op| op.operator() == b"Do")
        .filter_map(|op| {
            op.operands()
                .first()
                .and_then(|o| o.as_name())
                .map(<[u8]>::to_vec)
        })
        .collect();
    page.dict
        .get(b"Resources")
        .and_then(|o| doc.resolve(o).ok())
        .and_then(|o| o.as_dict())
        .and_then(|r| r.get(b"XObject"))
        .and_then(|o| doc.resolve(o).ok())
        .and_then(|o| o.as_dict())
        .map_or(0, |x| {
            x.iter()
                .filter(|(n, _)| !drawn.contains(n.as_bytes()))
                .count()
        })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(i), Some(b), Some(r)) = (args.get(1), args.get(2), args.get(3)) else {
        eprintln!("usage: redact_file <in.pdf> <base.pdf> <redacted.pdf>");
        std::process::exit(2);
    };
    if let Err(e) = run(i, b, r) {
        eprintln!("ERROR {e}");
        std::process::exit(1);
    }
}
