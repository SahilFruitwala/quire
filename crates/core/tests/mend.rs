//! Full save of a damaged document: page content is written as valid streams
//! holding what can be read of it (D275).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::flate::{End, deflate_zlib, inflate_capped, inflate_raw_capped};
use quire_pdf::{
    Document, Limits, MergeInput, Object, OpenOptions, SaveOptions, StreamData, content, merge,
};

/// A stream object's body: `data` as stored, with `extra` in its dictionary.
fn stream(extra: &str, data: &[u8]) -> Vec<u8> {
    let mut o = format!("<</Length {} {extra}>>\nstream\n", data.len()).into_bytes();
    o.extend_from_slice(data);
    o.extend_from_slice(b"\nendstream");
    o
}

const FLATE: &str = "/Filter /FlateDecode";

/// One page whose `/Contents` is `contents`; `streams` are objects 4, 5, …
fn pdf(contents: &str, streams: &[Vec<u8>]) -> Vec<u8> {
    pdf_pages(&[contents], streams)
}

/// As [`pdf`], with a page per `/Contents`; `streams` follow the pages.
fn pdf_pages(pages: &[&str], streams: &[Vec<u8>]) -> Vec<u8> {
    let kids: String = (0..pages.len())
        .map(|i| format!("{} 0 R ", i + 3))
        .collect();
    let mut bodies = vec![
        b"<</Type /Catalog /Pages 2 0 R>>".to_vec(),
        format!("<</Type /Pages /Kids [{kids}] /Count {}>>", pages.len()).into_bytes(),
    ];
    bodies.extend(pages.iter().map(|contents| {
        format!("<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents {contents}>>")
            .into_bytes()
    }));
    bodies.extend_from_slice(streams);
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    let size = bodies.len() + 1;
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<</Size {size} /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    out
}

/// Damage away from the content: the table has to be rebuilt.
fn break_startxref(mut pdf: Vec<u8>) -> Vec<u8> {
    let at = pdf.windows(9).rposition(|w| w == b"startxref").unwrap();
    pdf.truncate(at);
    pdf.extend_from_slice(b"startxref\n1\n%%EOF\n");
    pdf
}

fn open(data: Vec<u8>) -> Document {
    Document::open(data, OpenOptions::default()).unwrap()
}

fn open_damaged(data: Vec<u8>) -> Document {
    let doc = open(break_startxref(data));
    assert!(!doc.warnings().is_empty());
    doc
}

/// Fails on any damage, in the file or in a stream it decodes.
fn strict(data: Vec<u8>) -> Document {
    Document::open(
        data,
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap_or_else(|e| panic!("saved output must open strictly: {e}"))
}

fn each_form() -> [SaveOptions; 3] {
    [
        SaveOptions::default(),
        SaveOptions {
            xref_stream: false,
            ..SaveOptions::default()
        },
        SaveOptions {
            compress: true,
            ..SaveOptions::default()
        },
    ]
}

/// Each page's content, read strictly.
fn contents(saved: Vec<u8>) -> Vec<Vec<u8>> {
    let doc = strict(saved);
    let pages = doc.pages().unwrap();
    pages.iter().map(|p| doc.page_content(p).unwrap()).collect()
}

/// The stored bytes of each of a page's content streams.
fn raw_streams(doc: &Document, page: usize) -> Vec<Vec<u8>> {
    let pages = doc.pages().unwrap();
    let contents = doc
        .resolve(pages[page].dict.get(b"Contents").unwrap())
        .unwrap();
    let list = match contents {
        Object::Array(a) => a.clone(),
        _ => vec![pages[page].dict.get(b"Contents").unwrap().clone()],
    };
    list.iter()
        .map(|o| match doc.resolve(o).unwrap() {
            Object::Stream(s) => doc.raw(s).unwrap().to_vec(),
            other => panic!("not a stream: {other:?}"),
        })
        .collect()
}

/// Enough different operators to compress into something worth cutting.
fn lines() -> Vec<u8> {
    (0..300)
        .flat_map(|i| format!("{i} {} m {} {i} l S\n", i * 7 % 101, i * 13 % 89).into_bytes())
        .collect()
}

/// Flate data holding `text` in stored blocks, cut so that exactly the
/// first `keep` bytes of it can be read (RFC 1950, RFC 1951 §3.2.4).
fn cut_after(text: &[u8], keep: usize) -> Vec<u8> {
    let mut data = miniz_oxide::deflate::compress_to_vec_zlib(text, 0);
    data.truncate(2 + 5 + keep);
    data
}

/// `page_content` of one stream holding all of `lines`.
fn lines_and_newline() -> Vec<u8> {
    [lines(), b"\n".to_vec()].concat()
}

/// What a save writes for damaged content of which `read` could be read.
fn rewritten(read: &[u8]) -> Vec<u8> {
    let mut out = content::write(&content::parse(read));
    out.push(b'\n'); // `page_content` ends each stream with one
    out
}

#[test]
fn damaged_content_is_written_as_valid_streams() {
    let whole = deflate_zlib(&lines());
    let cut = whole[..whole.len() / 2].to_vec();
    let mut corrupt = whole.clone();
    let middle = corrupt.len() / 2;
    // To the end: a shorter run often leaves deflate data that still ends
    // as it should, which only the check value shows.
    corrupt[middle..].fill(0xff);
    let (_, end) = inflate_raw_capped(&corrupt[2..], usize::MAX);
    assert_ne!(end, End::Complete);
    for data in [cut, corrupt] {
        let (read, _) = inflate_capped(&data, usize::MAX);
        assert!(!read.is_empty() && read != lines());
        let file = pdf("4 0 R", &[stream(FLATE, &data)]);
        for opts in each_form() {
            let doc = open_damaged(file.clone());
            let out = doc.save(&opts).unwrap();
            assert_eq!(contents(out), [rewritten(&read)], "{opts:?}");
            // The stream's damage is reported.
            assert!(
                doc.warning_counts()
                    .keys()
                    .any(|c| c.as_str() == "corrupt-flate")
            );

            // Merge carries what its inputs showed.
            let input = MergeInput {
                doc: &open_damaged(file.clone()),
                pages: None,
            };
            let merged = merge(&[input, input]).unwrap();
            let out = merged.save(&opts).unwrap();
            assert_eq!(
                contents(out),
                [rewritten(&read), rewritten(&read)],
                "{opts:?}"
            );
        }
    }
}

/// The limit of D275: nothing else is wrong with the file, so its content
/// is not read, and not found to be damaged.
#[test]
fn damaged_content_alone_is_copied() {
    let data = cut_after(&lines(), 100);
    let file = pdf("4 0 R", &[stream(FLATE, &data)]);
    for opts in each_form() {
        let doc = open(file.clone());
        let out = doc.save(&opts).unwrap();
        assert!(doc.warnings().is_empty(), "{:?}", doc.warnings());
        assert_eq!(
            raw_streams(&open(out), 0),
            std::slice::from_ref(&data),
            "{opts:?}"
        );
    }
}

#[test]
fn a_misspelt_filter_name_over_zlib_data_is_read_as_flate() {
    let data = deflate_zlib(&lines());
    for name in ["/FlateDecgde", "[/FlateDecgde]"] {
        let file = pdf("4 0 R", &[stream(&format!("/Filter {name}"), &data)]);
        for opts in each_form() {
            let doc = open_damaged(file.clone());
            let out = doc.save(&opts).unwrap();
            assert_eq!(contents(out), [lines_and_newline()], "{name} {opts:?}");
            let counts = doc.warning_counts();
            assert!(counts.keys().any(|c| c.as_str() == "corrupt-flate"));
        }
    }
}

/// Some readers need the zlib header that our raw-deflate fallback does
/// without. Compress, which recompresses such a stream, needs no rewrite.
#[test]
fn flate_data_without_a_zlib_header_is_rewritten() {
    let data = miniz_oxide::deflate::compress_to_vec(&lines(), 0);
    let file = pdf("4 0 R", &[stream(FLATE, &data)]);
    for opts in each_form() {
        let out = open_damaged(file.clone()).save(&opts).unwrap();
        let stored = raw_streams(&open(out.clone()), 0).remove(0);
        assert_eq!(stored[0] & 0x0f, 8, "{opts:?}");
        assert_eq!(
            content::parse(&contents(out)[0]),
            content::parse(&lines()),
            "{opts:?}"
        );
    }
}

#[test]
fn sound_streams_of_a_damaged_file_are_copied() {
    // A comment and spacing that a rewrite would not keep.
    // Stored blocks: encoding the text again would not give these bytes.
    let sound = miniz_oxide::deflate::compress_to_vec_zlib(b"% kept\n0  0 m\n10 10 l S", 0);
    let damaged = cut_after(&lines(), 100);
    // A filter named by reference is not an unknown one.
    let indirect = stream("/Filter 7 0 R", &sound);
    let file = pdf(
        "[4 0 R 5 0 R 6 0 R]",
        &[
            stream(FLATE, &sound),
            stream(FLATE, &damaged),
            indirect,
            b"/FlateDecode".to_vec(),
        ],
    );
    let [plain, classic, _] = each_form();
    for opts in [plain, classic] {
        let out = open_damaged(file.clone()).save(&opts).unwrap();
        let stored = raw_streams(&open(out), 0);
        assert_eq!(stored[0], sound, "{opts:?}");
        assert_ne!(stored[1], damaged, "{opts:?}");
        assert_eq!(stored[2], sound, "{opts:?}");
    }
}

#[test]
fn a_string_the_damage_cut_open_does_not_swallow_the_next_stream() {
    let text = b"BT (Hello, world) Tj ET";
    let file = pdf(
        "[4 0 R 5 0 R]",
        &[
            stream(FLATE, &cut_after(text, 7)),
            stream("", b"0 0 m 10 10 l S"),
        ],
    );
    for opts in each_form() {
        let out = open_damaged(file.clone()).save(&opts).unwrap();
        let ops = content::parse(&contents(out)[0]);
        let written = content::write(&ops);
        let written = String::from_utf8_lossy(&written);
        for op in ["BT\n", " m\n", "10 10 l\n", "S\n"] {
            assert!(written.contains(op), "{op:?} in {written:?}, {opts:?}");
        }
    }
}

#[test]
fn operands_at_the_cut_join_the_next_streams_operator() {
    let text = b"q 1 0 0 1 5 5 cm Q";
    let file = pdf(
        "[4 0 R 5 0 R]",
        &[stream(FLATE, &cut_after(text, 14)), stream("", b"cm Q")],
    );
    for opts in each_form() {
        let out = open_damaged(file.clone()).save(&opts).unwrap();
        assert_eq!(
            content::parse(&contents(out)[0]),
            content::parse(b"q 1 0 0 1 5 5 cm Q"),
            "{opts:?}"
        );
    }
}

#[test]
fn a_number_beyond_64_bits_is_written_as_a_real() {
    let text = b"100000000000000000000 0 0 1 0 0 cm 0 0 m S";
    let file = pdf("4 0 R", &[stream(FLATE, &cut_after(text, 36))]);
    for opts in each_form() {
        let out = open_damaged(file.clone()).save(&opts).unwrap();
        let content = contents(out).remove(0);
        assert!(
            content.starts_with(b"100000000000000000000.0 0 0 1 0 0 cm"),
            "{:?}",
            String::from_utf8_lossy(&content)
        );
    }
}

#[test]
fn undecodable_content_is_copied() {
    let data = b"not an image, and not zlib data";
    for extra in ["/Filter /JPXDecode", "/Filter /FlateDecgde"] {
        let file = pdf("4 0 R", &[stream(extra, data)]);
        for opts in each_form() {
            let out = open_damaged(file.clone()).save(&opts).unwrap();
            assert_eq!(raw_streams(&open(out), 0), [data.to_vec()], "{opts:?}");
        }
    }
}

/// Mending stays within the decode budget; what it can't afford is copied.
#[test]
fn mending_is_bounded_by_the_decode_budget() {
    let damaged = cut_after(&lines(), 100);
    let file = pdf(
        "[4 0 R 5 0 R]",
        &[stream(FLATE, &damaged), stream(FLATE, &damaged)],
    );
    let doc = open_with_budget(file, 150);
    let out = open(doc.save(&SaveOptions::default()).unwrap());
    let stored = raw_streams(&out, 0);
    assert_ne!(stored[0], damaged);
    assert_eq!(stored[1], damaged);
    let pages = out.pages().unwrap();
    let Object::Array(a) = out
        .resolve(pages[0].dict.get(b"Contents").unwrap())
        .unwrap()
    else {
        panic!("an array of two streams");
    };
    let Object::Stream(first) = out.resolve(&a[0]).unwrap() else {
        panic!("a stream");
    };
    assert!(matches!(first.data, StreamData::Raw { .. }));
    assert_eq!(
        out.decoded(first).unwrap(),
        content::write(&content::parse(&lines()[..100]))
    );
}

/// Flate data without a zlib header is damaged content too, but with nothing
/// left of the budget it is copied, not emptied.
#[test]
fn a_used_up_budget_leaves_headerless_flate_data_alone() {
    let raw = miniz_oxide::deflate::compress_to_vec(&lines(), 6);
    let file = pdf(
        "[4 0 R 5 0 R]",
        &[stream("", &lines()), stream(FLATE, &raw)],
    );
    let doc = open_with_budget(file, 100);
    let out = open(doc.save(&SaveOptions::default()).unwrap());
    assert_eq!(raw_streams(&out, 0), [lines(), raw]);
}

/// `file` with a broken `startxref` and `total` bytes to decode in all.
fn open_with_budget(file: Vec<u8>, total: u64) -> Document {
    Document::open(
        break_startxref(file),
        OpenOptions {
            limits: Limits {
                max_total_decoded: total,
                ..Limits::default()
            },
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

/// A zlib stream of `text` with a wrong Adler-32.
fn wrong_checksum(text: &[u8]) -> Vec<u8> {
    let mut data = deflate_zlib(text);
    *data.last_mut().unwrap() ^= 1;
    data
}

/// Nothing of these streams is lost, so what spans two of them must survive.
#[test]
fn whole_data_is_re_encoded_as_it_is() {
    let tj: [&[u8]; 2] = [b"BT [(Hel) -20", b"(lo)] TJ ET"];
    let image: [&[u8]; 2] = [b"q BI /W 1 /H 1", b"/CS /G /BPC 8 ID x\nEI Q"];
    let raw = |t: &[u8]| miniz_oxide::deflate::compress_to_vec(t, 6);
    type Encode<'a> = &'a dyn Fn(&[u8]) -> Vec<u8>;
    let cases: [(&str, Encode, [&[u8]; 2]); 4] = [
        (FLATE, &wrong_checksum, tj),
        (FLATE, &raw, tj),
        ("/Filter /FlateDecgde", &deflate_zlib, tj),
        (FLATE, &wrong_checksum, image),
    ];
    for (extra, encode, parts) in cases {
        let file = pdf("[4 0 R 5 0 R]", &parts.map(|t| stream(extra, &encode(t))));
        for opts in each_form() {
            let out = open_damaged(file.clone()).save(&opts).unwrap();
            assert_eq!(
                content::parse(&contents(out)[0]),
                content::parse(&parts.join(&b'\n')),
                "{extra} {opts:?}"
            );
        }
    }
}

/// A page's only stream is rewritten even so: nothing can go on in a next
/// one, and garbled data may hold numbers no reader takes.
#[test]
fn a_lone_stream_with_a_wrong_checksum_is_rewritten() {
    let text = b"100000000000000000000 0 m 9 9 l S";
    // Only entries that are streams count.
    for list in ["[4 0 R]", "[4 0 R 9 0 R]", "[4 0 R null]"] {
        let file = pdf(list, &[stream(FLATE, &wrong_checksum(text))]);
        for opts in each_form() {
            let out = open_damaged(file.clone()).save(&opts).unwrap();
            assert_eq!(contents(out), [rewritten(text)], "{list} {opts:?}");
        }
    }
}

/// A stream another page shares with a next one is not alone, whichever
/// page comes first.
#[test]
fn a_stream_alone_on_one_page_only_is_re_encoded_as_it_is() {
    let parts: [&[u8]; 2] = [b"BT [(Hel) -20", b"(lo)] TJ ET"];
    let streams = [
        stream(FLATE, &wrong_checksum(parts[0])),
        stream(FLATE, &deflate_zlib(parts[1])),
    ];
    for pages in [["5 0 R", "[5 0 R 6 0 R]"], ["[5 0 R 6 0 R]", "5 0 R"]] {
        let file = pdf_pages(&pages, &streams);
        let both = usize::from(pages[0] == "5 0 R");
        for opts in each_form() {
            let out = open_damaged(file.clone()).save(&opts).unwrap();
            assert_eq!(
                content::parse(&contents(out)[both]),
                content::parse(&parts.join(&b'\n')),
                "{pages:?} {opts:?}"
            );
        }
    }
}

/// Rewriting holds operands until their operator, many times their size.
#[test]
fn content_over_four_mib_is_not_rewritten() {
    for (len, rewrites) in [(4 << 20, true), ((4 << 20) + 1, false)] {
        let file = pdf("4 0 R", &[stream(FLATE, &wrong_checksum(&vec![b' '; len]))]);
        let out = open_damaged(file).save(&SaveOptions::default()).unwrap();
        // Spaces alone are written as nothing; `page_content` adds a newline.
        let expected = if rewrites { 1 } else { len + 1 };
        assert_eq!(contents(out)[0].len(), expected, "{len}");
    }
}

fn assert_copied(extra: &str, data: &[u8]) {
    let file = pdf("4 0 R", &[stream(extra, data)]);
    for opts in each_form() {
        let out = open_damaged(file.clone()).save(&opts).unwrap();
        assert_eq!(
            raw_streams(&open(out), 0),
            [data.to_vec()],
            "{extra} {opts:?}"
        );
    }
}

/// Only a name no filter has is taken for a misspelt /FlateDecode.
#[test]
fn a_known_filter_that_cannot_be_undone_is_copied() {
    let data = deflate_zlib(&lines());
    assert_copied(
        "/Filter /FlateDecode /DecodeParms <</Predictor 2 /BitsPerComponent 4 /Columns 8>>",
        &data,
    );
    assert_copied("/Filter /Crypt", &data);
    assert_copied("/Filter /DCTDecode", &data);
}

/// A damaged reference may name an image, form or font program.
#[test]
fn a_stream_that_is_not_page_content_is_copied() {
    let data = cut_after(&lines(), 100);
    assert_copied("/Subtype /Form /Filter /FlateDecode", &data);
    assert_copied("/Length1 3000 /Filter /FlateDecode", &data);
}

/// A decode that fails has still been paid for.
#[test]
fn a_failed_decode_counts_against_the_budget() {
    let damaged = cut_after(&lines(), 100);
    let file = pdf(
        "[4 0 R 5 0 R]",
        &[
            stream(
                "/Filter /FlateDecode /DecodeParms <</Predictor 2 /BitsPerComponent 4>>",
                &deflate_zlib(b"0 0 m S"),
            ),
            stream(FLATE, &damaged),
        ],
    );
    let doc = open_with_budget(file, 150);
    let out = doc.save(&SaveOptions::default()).unwrap();
    assert_eq!(raw_streams(&open(out), 0)[1], damaged);
}

/// What a reference holds is not looked up: such a stream is copied.
#[test]
fn a_filter_or_parameters_by_reference_are_copied() {
    let data = wrong_checksum(&lines());
    for extra in [
        "/Filter /FlateDecode /DecodeParms 5 0 R",
        "/Filter /FlateDecode /DP [5 0 R]",
        "/Filter /FlateDecode /DecodeParms <</Predictor 5 0 R>>",
        "/Filter [5 0 R]",
    ] {
        let file = pdf("4 0 R", &[stream(extra, &data), b"1".to_vec()]);
        for opts in each_form() {
            let out = open_damaged(file.clone()).save(&opts).unwrap();
            assert_eq!(
                raw_streams(&open(out), 0),
                std::slice::from_ref(&data),
                "{extra} {opts:?}"
            );
        }
    }
}

/// A stream that is not decoded costs nothing of the decode budget.
#[test]
fn streams_that_are_not_decoded_cost_no_budget() {
    let damaged = cut_after(&lines(), 100);
    for extra in ["/Filter 9 0 R", "/Filter [/FlateDecode /Foo]"] {
        let skipped = stream(extra, &deflate_zlib(b"0 0 m S"));
        let mut streams = vec![skipped; 4];
        streams.push(stream(FLATE, &damaged));
        streams.push(b"/FlateDecode".to_vec());
        let file = pdf("[4 0 R 5 0 R 6 0 R 7 0 R 8 0 R]", &streams);
        let out = open_with_budget(file, 150)
            .save(&SaveOptions::default())
            .unwrap();
        assert_ne!(raw_streams(&open(out), 0)[4], damaged, "{extra}");
    }
}

/// Inserted pages bring their source's damage with them. A strict document
/// recovers from nothing, so it copies them as they are.
#[test]
fn inserted_pages_of_a_damaged_document_are_mended() {
    let sound = pdf("4 0 R", &[stream("", b"0 0 m S")]);
    let data = cut_after(&lines(), 100);
    let src = open_damaged(pdf("4 0 R", &[stream(FLATE, &data)]));
    for opts in each_form() {
        let mut doc = open(sound.clone());
        doc.insert_pages_from(1, &src, &[0]).unwrap();
        let out = doc.save(&opts).unwrap();
        assert_eq!(contents(out)[1], rewritten(&lines()[..100]), "{opts:?}");

        let mut doc = strict(sound.clone());
        doc.insert_pages_from(1, &src, &[0]).unwrap();
        let out = doc.save(&opts).unwrap();
        assert_eq!(raw_streams(&open(out), 1), std::slice::from_ref(&data));
    }
}
