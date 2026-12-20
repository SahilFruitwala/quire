//! What a save reports it wrote (D212): image outcomes, fonts and trimmed
//! streams, counted as the objects are prepared.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{
    Document, Error, ImageOptions, OpenOptions, Result, SaveOptions, SaveReport, Sink,
    TargetOptions, target_step_options,
};

/// One image to place on a page: its dictionary up to (not including)
/// `/Length`, its stream data, and the size it is drawn at in points.
struct Img {
    dict: String,
    data: Vec<u8>,
    w_pt: f64,
    h_pt: f64,
}

/// A one-page file drawing each image, all at (36, 36).
fn pdf_of(images: &[Img], page_extra: &str) -> Vec<u8> {
    let mut content = String::new();
    let mut xobjects = String::new();
    for (i, im) in images.iter().enumerate() {
        content.push_str(&format!(
            "q {} 0 0 {} 36 36 cm /Im{i} Do Q\n",
            im.w_pt, im.h_pt
        ));
        xobjects.push_str(&format!("/Im{i} {} 0 R ", 5 + i));
    }
    let mut objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /XObject << {xobjects}>> >> {page_extra} >>").into_bytes(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes(),
    ];
    for im in images {
        let mut o = format!("{} /Length {} >>\nstream\n", im.dict, im.data.len()).into_bytes();
        o.extend_from_slice(&im.data);
        o.extend_from_slice(b"\nendstream");
        objs.push(o);
    }
    assemble(&objs)
}

fn assemble(objs: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn flate(data: &[u8]) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec_zlib(data, 6)
}

fn photo(w: usize, h: usize, comps: usize) -> Vec<u8> {
    (0..w * h * comps)
        .map(|i| {
            let (x, y) = ((i / comps) % w, (i / comps) / w);
            let v = 128.0
                + 60.0 * ((x as f64) * 0.05).sin()
                + 40.0 * ((y as f64) * 0.07 + (i % comps) as f64).cos();
            (v as i64 + ((i * 7919) % 13) as i64 - 6).clamp(0, 255) as u8
        })
        .collect()
}

/// A 600×400 RGB photo, drawn at 300 dpi: becomes a JPEG.
fn photo_img() -> Img {
    Img {
        dict: "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode".into(),
        data: flate(&photo(600, 400, 3)),
        w_pt: 144.0,
        h_pt: 96.0,
    }
}

/// Flat gray, 600×400: line art, which the lossy pass keeps.
fn flat_img() -> Img {
    Img {
        dict: "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode".into(),
        data: flate(&vec![255u8; 600 * 400]),
        w_pt: 144.0,
        h_pt: 96.0,
    }
}

/// Flat colour blocks, 600×400: with `grayscale`, written as gray Flate.
fn blocks_img() -> Img {
    let colours = [
        [200u8, 30, 30],
        [20, 160, 40],
        [255, 255, 255],
        [10, 10, 200],
    ];
    let px: Vec<u8> = (0..600 * 400)
        .flat_map(|i| colours[((i % 600) / 150 + (i / 600) / 200) % 4])
        .collect();
    Img {
        dict: "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode".into(),
        data: flate(&px),
        w_pt: 144.0,
        h_pt: 96.0,
    }
}

/// A chart saved as a JPEG: with `min_palette_psnr`, a palette.
fn chart_img() -> Img {
    let (w, h) = (720usize, 480usize);
    let bars = [[220, 60, 50], [50, 110, 200], [240, 180, 30], [60, 160, 90]];
    let mut px = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let bar = x / 40 % 6;
            let top = h / 8 + (bar * 53 + x / 240 * 31) % (h / 2);
            let c = if x % 40 >= 30 || bar >= 4 {
                if y % 24 < 2 && (x / 3) % 3 != 0 {
                    [30, 30, 30]
                } else if y % 48 == 0 {
                    [200, 200, 200]
                } else {
                    [255, 255, 255]
                }
            } else if y == top || x % 40 == 0 || x % 40 == 29 {
                [20, 20, 20]
            } else if y > top {
                bars[bar]
            } else if y % 48 == 0 {
                [200, 200, 200]
            } else {
                [255, 255, 255]
            };
            px.extend_from_slice(&c);
        }
    }
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 95)
        .encode(&px, w as u16, h as u16, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    Img {
        dict: "<< /Type /XObject /Subtype /Image /Width 720 /Height 480 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode".into(),
        data: jpeg,
        w_pt: 345.6,
        h_pt: 230.4,
    }
}

/// A 900×1200 gray scan of text-like strokes at 300 dpi: with `bilevel`,
/// 1-bit G4.
fn scan_img() -> Img {
    let (w, h) = (900usize, 1200usize);
    let mut seed = 0x9E37_79B9u32;
    let mut rnd = move |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % n
    };
    let mut cov = vec![0u8; w * h];
    for line in 0..h / 36 {
        let mut x = 30;
        while x + 20 < w {
            let (gw, y0) = (rnd(9) as usize + 4, line * 36 + 8);
            for y in y0..y0 + 14 {
                for xx in x - 1..=x + gw {
                    cov[y * w + xx] = if xx < x || xx == x + gw { 1 } else { 2 };
                }
            }
            x += gw + rnd(8) as usize + 4;
        }
    }
    let mut px = Vec::with_capacity(w * h);
    for &c in &cov {
        let cover = i32::try_from(rnd(9)).unwrap() + 1;
        let v = match c {
            0 => 235i32,
            2 => 25,
            _ => 235 + (25 - 235) * cover / 10,
        };
        let n = rnd(21) as i32 - 10;
        px.push((v + n).clamp(0, 255) as u8);
    }
    Img {
        dict: "<< /Type /XObject /Subtype /Image /Width 900 /Height 1200 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode".into(),
        data: flate(&px),
        w_pt: 216.0,
        h_pt: 288.0,
    }
}

fn open(bytes: Vec<u8>) -> Document {
    Document::open(bytes, OpenOptions::default()).unwrap()
}

fn images(io: ImageOptions) -> SaveOptions {
    SaveOptions {
        compress: true,
        images: Some(io),
        ..SaveOptions::default()
    }
}

/// Every lossy outcome at once.
fn all_outcomes() -> ImageOptions {
    ImageOptions {
        min_palette_psnr: Some(360),
        bilevel: Some(300),
        ..ImageOptions::default()
    }
}

fn corpus(name: &str) -> Vec<u8> {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/generated")
        .join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn report(doc: &Document, opts: &SaveOptions) -> SaveReport {
    doc.save(opts).unwrap();
    doc.last_save_report().unwrap()
}

#[test]
fn each_image_outcome_is_counted_by_what_was_written() {
    let one = |img: Img, io: ImageOptions| report(&open(pdf_of(&[img], "")), &images(io));
    let want = |considered, jpeg, palette, lossless, bilevel| SaveReport {
        images_considered: considered,
        images_jpeg: jpeg,
        images_palette: palette,
        images_lossless: lossless,
        images_bilevel: bilevel,
        ..SaveReport::default()
    };
    assert_eq!(
        one(photo_img(), ImageOptions::default()),
        want(1, 1, 0, 0, 0),
        "photo"
    );
    assert_eq!(
        one(chart_img(), all_outcomes()),
        want(1, 0, 1, 0, 0),
        "chart"
    );
    assert_eq!(one(scan_img(), all_outcomes()), want(1, 0, 0, 0, 1), "scan");
    assert_eq!(
        one(
            blocks_img(),
            ImageOptions {
                grayscale: true,
                ..ImageOptions::default()
            }
        ),
        want(1, 0, 0, 1, 0),
        "line art converted to gray"
    );
}

#[test]
fn one_file_with_every_kind() {
    let doc = open(pdf_of(
        &[photo_img(), chart_img(), scan_img(), flat_img()],
        "",
    ));
    let r = report(&doc, &images(all_outcomes()));
    // With palettes on, the flat gray image becomes a one-entry palette.
    assert_eq!(
        r,
        SaveReport {
            images_considered: 4,
            images_jpeg: 1,
            images_palette: 2,
            images_lossless: 0,
            images_bilevel: 1,
            ..SaveReport::default()
        }
    );
}

#[test]
fn a_kept_image_is_only_considered() {
    let doc = open(pdf_of(&[flat_img()], ""));
    let r = report(&doc, &images(ImageOptions::default()));
    assert_eq!(
        r,
        SaveReport {
            images_considered: 1,
            ..SaveReport::default()
        }
    );
}

#[test]
fn without_images_nothing_is_considered() {
    let doc = open(pdf_of(&[photo_img(), scan_img()], ""));
    for opts in [
        SaveOptions::default(),
        SaveOptions {
            compress: true,
            ..SaveOptions::default()
        },
    ] {
        assert_eq!(report(&doc, &opts), SaveReport::default());
    }
}

/// A file whose page `i` draws the streams `pages[i]` (indexes into
/// `streams`), in order.
fn content_pdf(streams: &[&str], pages: &[&[usize]]) -> Vec<u8> {
    let n = pages.len();
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 3 + i)).collect();
    let mut objs = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" ")).into_bytes(),
    ];
    for p in pages {
        let refs: Vec<String> = p.iter().map(|s| format!("{} 0 R", 3 + n + s)).collect();
        objs.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents [{}] >>",
                refs.join(" ")
            )
            .into_bytes(),
        );
    }
    for s in streams {
        objs.push(format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len()).into_bytes());
    }
    assemble(&objs)
}

#[test]
fn trimmed_streams_are_those_written_trimmed() {
    let long = "100.123456 200.987654 m 300.000001 400.5123456 l 12.3456789 99.87654321 l f";
    let tidy = "100 200 m 300 400 l 10 90 l f";
    let doc = open(content_pdf(&[long, tidy, long], &[&[0], &[1], &[2]]));
    let trim = SaveOptions {
        trim_vectors: true,
        ..SaveOptions::default()
    };
    assert_eq!(report(&doc, &trim).streams_trimmed, 2);
    // Also under compress, and with clean (which leaves a page of one
    // stream as it is, so the trimmed stream is still what is written).
    let both = SaveOptions {
        compress: true,
        ..trim.clone()
    };
    assert_eq!(report(&doc, &both).streams_trimmed, 2);
    let clean = SaveOptions {
        clean: true,
        ..trim.clone()
    };
    assert_eq!(report(&doc, &clean).streams_trimmed, 2);
    // Off: nothing.
    assert_eq!(report(&doc, &SaveOptions::default()), SaveReport::default());
    // Two streams on one page: trimmed one by one without clean, but
    // combined by clean, whose own content is not counted.
    let doc = open(content_pdf(&[long, long], &[&[0, 1]]));
    assert_eq!(report(&doc, &trim).streams_trimmed, 2);
    assert_eq!(report(&doc, &clean).streams_trimmed, 0);
}

#[test]
fn fonts_are_counted_and_subset_ones_apart() {
    for name in [
        "fonts-truetype-simple.pdf",
        "fonts-truetype-type0.pdf",
        "fonts-truetype-differences.pdf",
    ] {
        let doc = open(corpus(name));
        let plain = report(&doc, &SaveOptions::default());
        assert!(plain.fonts_embedded >= 1, "{name}: {plain:?}");
        assert_eq!(plain.fonts_subset, 0, "{name}");
        let compressed = report(
            &doc,
            &SaveOptions {
                compress: true,
                ..SaveOptions::default()
            },
        );
        assert_eq!(compressed, plain, "{name}: compress alone subsets nothing");
        let subset = report(
            &doc,
            &SaveOptions {
                compress: true,
                subset_fonts: true,
                ..SaveOptions::default()
            },
        );
        assert_eq!(subset.fonts_embedded, plain.fonts_embedded, "{name}");
        assert!(
            subset.fonts_subset >= 1 && subset.fonts_subset <= subset.fonts_embedded,
            "{name}: {subset:?}"
        );
        // Subsetting again: the glyphs are already minimal, so none is
        // written as a subset a second time.
        let again = open(
            doc.save(&SaveOptions {
                compress: true,
                subset_fonts: true,
                ..SaveOptions::default()
            })
            .unwrap(),
        );
        let second = report(
            &again,
            &SaveOptions {
                compress: true,
                subset_fonts: true,
                ..SaveOptions::default()
            },
        );
        assert_eq!(second.fonts_embedded, plain.fonts_embedded, "{name}");
        assert_eq!(second.fonts_subset, 0, "{name}");
    }
    // A font a form field may draw with is left whole.
    let doc = open(corpus("fonts-truetype-acroform.pdf"));
    let r = report(
        &doc,
        &SaveOptions {
            compress: true,
            subset_fonts: true,
            ..SaveOptions::default()
        },
    );
    assert!(r.fonts_embedded >= 1 && r.fonts_subset == 0, "{r:?}");
    // No fonts, no counts.
    assert_eq!(
        report(
            &open(content_pdf(&["0 0 m 5 5 l S"], &[&[0]])),
            &SaveOptions::default()
        )
        .fonts_embedded,
        0
    );
}

struct Failing;

impl Sink for Failing {
    fn begin(&mut self, _: u64) -> Result<()> {
        Err(Error::new(quire_pdf::ErrorKind::InvalidArgument, "refused"))
    }
    fn write(&mut self, _: &[u8]) -> Result<()> {
        Ok(())
    }
}

#[test]
fn the_report_is_the_last_successful_save_and_a_failure_keeps_it() {
    let doc = open(pdf_of(&[photo_img(), scan_img()], ""));
    assert_eq!(doc.last_save_report(), None);
    let a = report(&doc, &images(ImageOptions::default()));
    assert_eq!(a.images_considered, 2);
    // A save refused before it starts, and one the sink refuses at the end.
    assert!(
        doc.save(&SaveOptions {
            incremental: true,
            compress: true,
            ..SaveOptions::default()
        })
        .is_err()
    );
    assert_eq!(doc.last_save_report(), Some(a.clone()));
    assert!(doc.save_to(&images(all_outcomes()), &mut Failing).is_err());
    assert_eq!(doc.last_save_report(), Some(a.clone()));
    // The next success replaces it.
    let b = report(&doc, &SaveOptions::default());
    assert_eq!(b, SaveReport::default());
    assert_eq!(doc.last_save_report(), Some(b));
    // A failing first save leaves none.
    let fresh = open(pdf_of(&[photo_img()], ""));
    assert!(
        fresh
            .save_to(&SaveOptions::default(), &mut Failing)
            .is_err()
    );
    assert_eq!(fresh.last_save_report(), None);
    // `save_to` and an incremental save record too.
    let mut out = Vec::new();
    fresh
        .save_to(&images(ImageOptions::default()), &mut out)
        .unwrap();
    assert_eq!(fresh.last_save_report().unwrap().images_jpeg, 1);
    fresh
        .save(&SaveOptions {
            incremental: true,
            ..SaveOptions::default()
        })
        .unwrap();
    assert_eq!(fresh.last_save_report(), Some(SaveReport::default()));
}

#[test]
fn saves_are_deterministic_bytes_and_report() {
    let doc = open(pdf_of(&[photo_img(), chart_img(), scan_img()], ""));
    let opts = SaveOptions {
        trim_vectors: true,
        ..images(all_outcomes())
    };
    let first = doc.save(&opts).unwrap();
    let r1 = doc.last_save_report().unwrap();
    let second = doc.save(&opts).unwrap();
    let r2 = doc.last_save_report().unwrap();
    assert!(first == second, "bytes differ");
    assert_eq!(r1, r2);
    // Reading the report changes nothing about a later save.
    assert!(first == doc.save(&opts).unwrap());
}

#[test]
fn image_workers_give_a_plain_saves_report() {
    let doc = open(pdf_of(
        &[photo_img(), chart_img(), scan_img(), flat_img()],
        "",
    ));
    let io = all_outcomes();
    let opts = images(io.clone());
    let plain_bytes = doc.save(&opts).unwrap();
    let plain = doc.last_save_report().unwrap();
    assert_eq!(
        (
            plain.images_jpeg,
            plain.images_palette,
            plain.images_bilevel
        ),
        (1, 2, 1)
    );
    let jobs = doc.image_jobs(&io);
    assert_eq!(jobs.len(), 4);
    let results = jobs
        .iter()
        .map(|j| (j.id, quire_pdf::run_image_job(&j.data)))
        .collect();
    let worker_bytes = doc.save_with_images(&opts, &results).unwrap();
    assert!(plain_bytes == worker_bytes, "bytes differ");
    assert_eq!(doc.last_save_report().unwrap(), plain);
    let mut sink = Vec::new();
    doc.save_to_with_images(&opts, &mut sink, &results).unwrap();
    assert_eq!(doc.last_save_report().unwrap(), plain);
}

#[test]
fn a_repaired_document_reports_the_save_it_made() {
    // The catalog's /Pages points nowhere: the pages are found by scanning
    // and the file is written through a new page tree.
    let mut bytes = pdf_of(&[photo_img()], "");
    let at = bytes
        .windows(12)
        .position(|w| w == b"/Pages 2 0 R")
        .unwrap();
    bytes[at..at + 12].copy_from_slice(b"/Pages 9 0 R");
    let doc = open(bytes);
    assert!(
        doc.page_tree()
            .is_ok_and(|t| t.recovered || t.placeholders > 0)
    );
    let r = report(&doc, &images(ImageOptions::default()));
    assert_eq!((r.images_considered, r.images_jpeg), (1, 1));
}

#[test]
fn a_target_result_carries_the_report_of_the_save_it_kept() {
    let doc = open(pdf_of(&[photo_img(), scan_img()], ""));
    let lossless = doc
        .save(&SaveOptions {
            compress: true,
            ..SaveOptions::default()
        })
        .unwrap()
        .len() as u64;
    let base = SaveOptions::default();
    let by_step = |step: usize| {
        let bytes = doc.save(&target_step_options(&base, step, false)).unwrap();
        (bytes, doc.last_save_report().unwrap())
    };
    let sizes: Vec<usize> = (0..=5).map(|s| by_step(s).0.len()).collect();
    for target in [lossless, lossless / 2, sizes[3] as u64, 100] {
        let r = doc
            .save_to_target(&TargetOptions {
                target,
                ..TargetOptions::default()
            })
            .unwrap();
        let (bytes, report) = by_step(r.step);
        assert!(
            r.bytes == bytes,
            "target {target}: bytes of step {}",
            r.step
        );
        assert_eq!(r.report, report, "target {target}: step {}", r.step);
    }
    // Lossless compress has no image work; a lossy step does.
    let r = doc
        .save_to_target(&TargetOptions {
            target: lossless,
            ..TargetOptions::default()
        })
        .unwrap();
    assert_eq!((r.step, r.report.images_considered), (0, 0));
    let r = doc
        .save_to_target(&TargetOptions {
            target: lossless / 2,
            ..TargetOptions::default()
        })
        .unwrap();
    assert!(r.step >= 1 && r.report.images_considered == 2, "{r:?}");
}

#[test]
fn duplicate_font_programs_merged_by_compress_count_once() {
    // Two fonts, each with its own copy of the same program.
    let program = b"not parsed: a save without subsetting copies it".to_vec();
    let file = |p: &[u8]| {
        let mut o = format!("<< /Length {} >>\nstream\n", p.len()).into_bytes();
        o.extend_from_slice(p);
        o.extend_from_slice(b"\nendstream");
        o
    };
    let desc = |f: usize, ff: usize| {
        format!(
            "<< /Type /FontDescriptor /FontName /F{f} /Flags 32 /FontBBox [0 0 1000 1000] \
             /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 /FontFile2 {ff} 0 R >>"
        )
        .into_bytes()
    };
    let font = |f: usize, d: usize| {
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /F{f} /FirstChar 65 /LastChar 65 \
             /Widths [600] /FontDescriptor {d} 0 R >>"
        )
        .into_bytes()
    };
    let content = b"BT /A 12 Tf 10 10 Td (A) Tj /B 12 Tf (A) Tj ET";
    let objs = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
           /Resources << /Font << /A 5 0 R /B 6 0 R >> >> >>"
            .to_vec(),
        file(content),
        font(1, 7),
        font(2, 8),
        desc(1, 9),
        desc(2, 10),
        file(&program),
        file(&program),
    ];
    let doc = open(assemble(&objs));
    assert_eq!(report(&doc, &SaveOptions::default()).fonts_embedded, 2);
    let r = report(
        &doc,
        &SaveOptions {
            compress: true,
            ..SaveOptions::default()
        },
    );
    assert_eq!(r.fonts_embedded, 1, "{r:?}");
    assert_eq!(r.fonts_subset, 0);
}
