// The body of the `partial` fuzz target, which crates/core/tests/partial.rs
// also runs over mutated corpus files. Included, not a module.

/// `input`: eight bytes that decide how the file arrives, then the file.
fn run(input: &[u8]) {
    use quire_pdf::{Document, Limits, OpenOptions, TextOptions};
    let Some((seed, file)) = input.split_first_chunk::<8>() else {
        return;
    };
    let len = file.len();
    if len > 1 << 20 {
        return;
    }
    let mut state = u64::from_le_bytes(*seed) | 1;
    let mut below = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n.max(1) as u64) as usize
    };
    let opts = OpenOptions {
        strict: below(8) == 0,
        password: Some("user".into()),
        limits: Limits {
            max_objects: 10_000,
            max_stream_decoded: 1 << 20,
            max_total_decoded: 4 << 20,
            ..Limits::default()
        },
        ..OpenOptions::default()
    };
    let mut doc = Document::open_partial(len, opts.clone()).expect("open_partial");
    let mut have = vec![false; len];
    // Some bytes may come unasked.
    for _ in 0..below(4) {
        let at = below(len);
        let n = below(len - at + 1) / (1 + below(4));
        doc.supply(at, &file[at..at + n]).expect("supply");
        have[at..at + n].fill(true);
    }
    for page in [0, below(3), 2, 1] {
        loop {
            let asked = match doc.prepare_page(page) {
                Err(_) => break,
                Ok(ranges) if ranges.is_empty() => {
                    let _ = doc.page_info(page);
                    let _ = doc.page_text(page, &TextOptions::default());
                    let asked = doc.take_missing();
                    if asked.is_empty() {
                        break;
                    }
                    asked
                }
                Ok(ranges) => ranges,
            };
            // Apart, in order, not yet present: so every round makes
            // progress and the loop ends.
            let mut after = 0;
            for r in &asked {
                assert!(r.start >= after && r.start < r.end && r.end <= len, "{asked:?}");
                assert!(!have[r.clone()].contains(&true), "asked again: {r:?}");
                after = r.end + 1;
            }
            for r in asked {
                let mid = r.start + below(r.len());
                for part in [mid..r.end, r.start..mid] {
                    doc.supply(part.start, &file[part.clone()]).expect("supply");
                    have[part].fill(true);
                }
            }
        }
    }
    let _ = doc.prepare_count();
    for i in 0..len {
        if !have[i] {
            doc.supply(i, &file[i..=i]).expect("supply");
        }
    }
    let finished = doc.finish_partial();
    let whole = Document::open(file.to_vec(), opts);
    match (finished, whole) {
        (Ok(a), Ok(b)) => assert_eq!(
            format!("{:?}", a.page_info(0)),
            format!("{:?}", b.page_info(0))
        ),
        (Err(_), Err(_)) => {}
        _ => panic!("finish_partial and open disagree"),
    }
}
