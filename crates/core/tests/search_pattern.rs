//! Search with a regular expression or ignoring accents (D296): the cases of
//! `crates/wasm/test/search.test.mjs`, in the `regex` crate's syntax.
#![cfg(feature = "pattern-search")]
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{
    Document, ErrorKind, OpenOptions, PatternOptions, SearchOptions, TextOptions, TextPage,
    TextPattern,
};

/// A line of a test page.
enum Line<'a> {
    /// Shown in WinAnsi; `""` leaves a gap that starts a new block.
    Text(&'a str),
    /// Given as `/ActualText`.
    Actual(&'a str),
}
use Line::{Actual, Text};

/// One page per element of `pages`, in 12pt Helvetica, lines 14pt apart.
fn build(pages: &[Vec<Line<'_>>]) -> Vec<TextPage> {
    let mut bodies: Vec<Vec<u8>> = vec![
        b"<</Type /Catalog /Pages 2 0 R>>".to_vec(),
        format!(
            "<</Type /Pages /Kids [{}] /Count {}>>",
            (0..pages.len())
                .map(|i| format!("{} 0 R", 4 + 2 * i))
                .collect::<Vec<_>>()
                .join(" "),
            pages.len()
        )
        .into_bytes(),
        b"<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>".to_vec(),
    ];
    for (i, lines) in pages.iter().enumerate() {
        let mut content = b"BT /F 12 Tf ".to_vec();
        for (n, line) in lines.iter().enumerate() {
            let at = format!("1 0 0 1 50 {} Tm", 750 - 14 * n as i64);
            match line {
                Text("") => {}
                Text(s) => {
                    content.extend_from_slice(format!("{at} (").as_bytes());
                    for c in s.chars() {
                        if matches!(c, '\\' | '(' | ')') {
                            content.push(b'\\');
                        }
                        content.push(u8::try_from(u32::from(c)).unwrap());
                    }
                    content.extend_from_slice(b") Tj");
                }
                Actual(s) => {
                    let hex: String = s.encode_utf16().map(|u| format!("{u:04X}")).collect();
                    let shown = "x".repeat(s.encode_utf16().count());
                    content.extend_from_slice(
                        format!("{at} /Span <</ActualText <FEFF{hex}>>> BDC ({shown}) Tj EMC")
                            .as_bytes(),
                    );
                }
            }
            content.push(b'\n');
        }
        content.extend_from_slice(b"ET");
        bodies.push(
            format!(
                "<</Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
                 /Resources <</Font <</F 3 0 R>>>> /Contents {} 0 R>>",
                5 + 2 * i
            )
            .into_bytes(),
        );
        let mut stream = format!("<</Length {}>>\nstream\n", content.len()).into_bytes();
        stream.extend(content);
        stream.extend_from_slice(b"\nendstream");
        bodies.push(stream);
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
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
    let doc = Document::open(out, OpenOptions::default()).unwrap();
    (0..pages.len())
        .map(|i| doc.page_text(i, &TextOptions::default()).unwrap())
        .collect()
}

fn page(lines: Vec<Line<'_>>) -> TextPage {
    build(&[lines]).remove(0)
}

fn text_lines(lines: &[&str]) -> TextPage {
    page(lines.iter().map(|&s| Text(s)).collect())
}

const EXACT: PatternOptions = PatternOptions {
    case_sensitive: true,
    multi_line: false,
    ignore_accents: false,
};
const ANY_CASE: PatternOptions = PatternOptions {
    case_sensitive: false,
    multi_line: false,
    ignore_accents: false,
};
const MULTI: PatternOptions = PatternOptions {
    case_sensitive: true,
    multi_line: true,
    ignore_accents: false,
};
const BARE: PatternOptions = PatternOptions {
    case_sensitive: true,
    multi_line: false,
    ignore_accents: true,
};

type Hits = Vec<Vec<quire_pdf::text::Quad>>;

fn find(t: &TextPage, pattern: &str, opts: &PatternOptions) -> Hits {
    t.search_pattern(&TextPattern::new(pattern, opts).unwrap())
}

fn count(t: &TextPage, pattern: &str, opts: &PatternOptions) -> usize {
    find(t, pattern, opts).len()
}

fn plain(t: &TextPage, query: &str) -> Hits {
    t.search(query, &SearchOptions::default())
}

fn bare(t: &TextPage, query: &str) -> Hits {
    t.search_ignoring_accents(query, &SearchOptions::default())
}

fn exact_bare(t: &TextPage, query: &str) -> Hits {
    t.search_ignoring_accents(
        query,
        &SearchOptions {
            case_sensitive: true,
        },
    )
}

#[test]
fn a_pattern_sees_line_breaks_as_spaces_or_lines() {
    let t = text_lines(&["Total due", "amount 42", "", "Next block"]);
    let hits = find(&t, r"due amount \d+", &EXACT);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].len(), 2);
    assert_eq!(vec![vec![hits[0][0]]], plain(&t, "due"));
    assert_eq!(vec![vec![hits[0][1]]], plain(&t, "amount 42"));
    for (pattern, one, multi) in [
        (r"42 Next", 1, 0),
        (r"^amount", 0, 1),
        (r"due$", 0, 1),
        (r"\ATotal[\s\S]*block\z", 1, 1),
        (r"due amount", 1, 0),
        (r"due\namount", 0, 1),
    ] {
        assert_eq!(count(&t, pattern, &EXACT), one, "{pattern}");
        assert_eq!(count(&t, pattern, &MULTI), multi, "{pattern}");
    }
    // The pattern's own flag moves `^`, but the breaks are spaces still.
    assert_eq!(count(&t, "(?m)^amount", &EXACT), 0);
}

#[test]
fn hyphenated_words_are_joined_and_other_line_end_hyphens_stay() {
    let t = text_lines(&["an exam-", "ple, call 555-", "1234 now"]);
    let word = find(&t, "example", &EXACT);
    assert_eq!(word[0].len(), 2);
    assert_eq!(word, plain(&t, "example"));
    assert_eq!(bare(&t, "example"), word);
    assert_eq!(bare(&t, "exam-ple"), plain(&t, "exam-ple"));
    // A digit's hyphen is no broken word: it stays, without the line break.
    let number = find(&t, r"555-\d{4}", &EXACT);
    assert_eq!(number, find(&t, "555-\n1234", &MULTI));
    assert_eq!(number[0].len(), 2);
    // One that stands alone is a dash: the break is a space.
    let dash = text_lines(&["cats -", "dogs"]);
    assert_eq!(count(&dash, "cats - dogs", &EXACT), 1);
    // A soft hyphen always joins; a capital doesn't.
    let soft = text_lines(&["co\u{ad}", "Op and Anglo-", "Saxon"]);
    assert_eq!(count(&soft, "coOp", &EXACT), 1);
    assert_eq!(count(&soft, "Anglo-Saxon", &EXACT), 1);
}

#[test]
fn case_and_matches_of_nothing() {
    let t = text_lines(&["Page one, page two", "ab xx cd"]);
    assert_eq!(count(&t, "page", &EXACT), 1);
    assert_eq!(count(&t, "page", &ANY_CASE), 2);
    assert_eq!(count(&t, "page", &PatternOptions::default()), 2);
    assert_eq!(count(&t, "(?i)page", &EXACT), 2);
    assert_eq!(count(&t, "x*", &EXACT), 1);
    for pattern in ["", "(?:)", "^|$", r"\s+", r"\b"] {
        assert_eq!(count(&t, pattern, &EXACT), 0, "{pattern}");
        assert_eq!(count(&t, pattern, &MULTI), 0, "{pattern}");
    }
    for query in ["", "  ", "\u{301}", " \u{301} "] {
        assert!(bare(&t, query).is_empty(), "{query:?}");
    }
}

#[test]
fn a_bad_pattern_is_an_invalid_argument() {
    for (pattern, opts) in [
        ("(", EXACT),
        ("(é", BARE),
        ("[é", BARE),
        ("[é-a]", BARE),
        (r"\é", BARE),
        (r"(a)\1", EXACT),
        ("(?=a)", EXACT),
        // Past the size limit.
        (r"\w{1000}{1000}", EXACT),
    ] {
        let e = TextPattern::new(pattern, &opts).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidArgument, "{pattern}");
    }
    let e = TextPattern::new("a{2,1}", &EXACT).unwrap_err();
    assert!(e.to_string().contains("repetition"), "{e}");
}

#[test]
fn ignore_accents_folds_both_sides() {
    let t = page(vec![
        Text("Café cafe CAFÉ"),
        Actual("cafe\u{301} and Ångström"),
        Text("an exam-"),
        Text("ple"),
    ]);
    for query in ["cafe", "café", "cafe\u{301}", "CAFÉ"] {
        assert_eq!(bare(&t, query).len(), 4, "{query}");
    }
    for pattern in ["cafe", "café", "cafe\u{301}"] {
        let any_case = PatternOptions {
            case_sensitive: false,
            ..BARE
        };
        assert_eq!(count(&t, pattern, &any_case), 4, "{pattern}");
    }
    // An escape is left as written.
    let escaped = PatternOptions {
        case_sensitive: false,
        ..BARE
    };
    for pattern in [r"caf\u00e9", r"caf\x{e9}", r"caf\xe9", r"caf\U000000e9"] {
        assert_eq!(count(&t, pattern, &escaped), 0, "{pattern}");
    }
    // "cafe" and the decomposed one.
    assert_eq!(exact_bare(&t, "cafe").len(), 2);
    assert_eq!(exact_bare(&t, "Cafe").len(), 1);
    assert_eq!(count(&t, "cafe", &BARE), 2);
    for query in ["angstrom", "example", "exam-ple"] {
        assert_eq!(bare(&t, query).len(), 1, "{query}");
    }
    assert_eq!(count(&t, "example", &BARE), 1);
    // Where both find the same thing, the quads are those of plain search.
    assert_eq!(bare(&t, "café")[0], plain(&t, "café")[0]);
    assert_eq!(bare(&t, "example"), plain(&t, "example"));
}

#[test]
fn a_mark_that_folds_to_nothing_still_counts_at_a_line_end() {
    // The hyphen doesn't end its line, so it isn't optional.
    let t = page(vec![Actual("ex-\u{301}"), Text("ample")]);
    assert!(bare(&t, "example").is_empty());
    assert_eq!(bare(&t, "ex- ample").len(), 1);
    // A line of nothing but a mark is a break like any other.
    let t = page(vec![Text("foo"), Actual("\u{301}"), Text("bar")]);
    assert_eq!(bare(&t, "foo bar").len(), 1);
}

#[test]
fn letters_that_are_not_accented_stay_distinct() {
    let t = page(vec![
        Text("Søren"),
        Actual(
            "\u{ac00}\u{b098} \u{304b}\u{304c} \u{915}\u{93f}\u{924}\u{93e}\u{92c} \u{142}\u{111}",
        ),
    ]);
    for (query, n) in [
        ("soren", 0),
        ("søren", 1),
        ("ld", 0),
        ("\u{ac00}", 1),
        // Hangul isn't taken apart.
        ("\u{1100}", 0),
        ("\u{304b}", 1),
        ("\u{304c}", 1),
        ("\u{915}\u{93f}\u{924}\u{93e}\u{92c}", 1),
        // Vowel signs stay.
        ("\u{915}\u{924}\u{92c}", 0),
    ] {
        assert_eq!(bare(&t, query).len(), n, "{query}");
    }
}

#[test]
fn quads_stay_right_after_astral_characters() {
    let t = page(vec![Actual("\u{1d49c}\u{1d49c} zz café")]);
    let zz = plain(&t, "zz");
    assert_eq!(zz.len(), 1);
    assert_eq!(bare(&t, "zz"), zz);
    assert_eq!(find(&t, "zz", &EXACT), zz);
    assert_eq!(
        find(&t, "\u{1d49c}+", &EXACT),
        plain(&t, "\u{1d49c}\u{1d49c}")
    );
    let rare = page(vec![Actual("ab \u{10330}\u{10331} cd x\u{10000}y")]);
    for q in ["\u{10330}\u{10331}", "\u{10330}\u{10331} cd", "x\u{10000}"] {
        assert_eq!(bare(&rare, q), plain(&rare, q), "{q}");
        assert_eq!(bare(&rare, q).len(), 1, "{q}");
    }
}

#[test]
fn a_string_ignoring_accents_follows_plain_search_on_random_layouts() {
    // Lines of hyphens, spaces and short words, so the line-end rules meet.
    let mut seed = 1u64;
    let mut pick = |n: usize| {
        seed = seed * 48271 % 2_147_483_647;
        (seed % n as u64) as usize
    };
    const PIECES: [&str; 8] = ["a", "b", "ab", "A", "-", " ", "  ", "\u{ad}"];
    let word = |pick: &mut dyn FnMut(usize) -> usize| -> String {
        (0..1 + pick(4))
            .map(|_| PIECES[pick(PIECES.len())])
            .collect()
    };
    let pages: Vec<Vec<String>> = (0..40)
        .map(|_| {
            (0..6)
                .map(|_| match pick(5) {
                    0 => word(&mut pick),
                    1 => format!("{}-", word(&mut pick)),
                    2 => format!("{}\u{ad}", word(&mut pick)),
                    3 => format!("a {}", word(&mut pick)),
                    _ => String::new(),
                })
                .collect()
        })
        .collect();
    let texts = build(
        &pages
            .iter()
            .map(|p| p.iter().map(|s| Text(s)).collect())
            .collect::<Vec<_>>(),
    );
    let mut queries: Vec<String> = [
        "a", "ab", "a b", "a-b", "a -b", "a- b", "ab-", "-a", "-", "--", "b a", "aa", "a\u{ad}b",
    ]
    .map(String::from)
    .to_vec();
    queries.extend((0..60).map(|_| word(&mut pick)));
    let mut found = 0;
    for query in &queries {
        for case_sensitive in [false, true] {
            let opts = SearchOptions { case_sensitive };
            for t in &texts {
                let want = t.search(query, &opts);
                found += want.len();
                assert_eq!(
                    t.search_ignoring_accents(query, &opts),
                    want,
                    "{query:?} {case_sensitive}"
                );
            }
        }
    }
    assert!(found > 1000, "{found}");
}

#[test]
fn many_line_end_hyphens_do_not_make_a_search_backtrack() {
    let mut lines = vec![Text("a-")];
    lines.extend((0..50).map(|_| Text("-")));
    lines.extend([Text("c"), Text(""), Text("a-"), Text("-b c")]);
    let t = page(lines);
    assert_eq!(bare(&t, "a---------c").len(), 1);
    // Each query hyphen takes one way: not every pairing with the 50 lines'.
    assert!(bare(&t, "a---------d").is_empty());
    assert!(bare(&t, &format!("a{}d", "-".repeat(40))).is_empty());
    // A hyphen at a line's end, then one that starts the next line.
    for query in ["a-b", "a--b", "a-b c", "a---------c"] {
        assert_eq!(bare(&t, query), plain(&t, query), "{query}");
    }
    // The same with a hyphen of their own on each line, between the two.
    let mut lines = vec![Text("a-")];
    lines.extend((0..200).map(|_| Text("--")));
    let t = page(lines);
    assert!(bare(&t, &format!("a{}d", "-".repeat(100))).is_empty());
}

#[test]
fn a_pattern_keeps_its_meaning_when_its_accents_go() {
    let n = |line: &str, pattern: &str| count(&page(vec![Actual(line)]), pattern, &BARE);
    assert_eq!(n("Émith Bmith", "[À-Ö]mith"), 1);
    assert_eq!(n("Zoë Jones", "[A-Za-zÀ-ÖØ-öø-ÿ]+ Jones"), 1);
    assert_eq!(n("é-z o", "[à-ö-]-z"), 1);
    assert_eq!(n("]e", "[]é]{2}"), 1);
    assert_eq!(n("caf and cafe", "cafe\u{301}?"), 1);
    assert_eq!(n("x-y - z", "[\u{300}-\u{36f}]"), 0);
    assert_eq!(n("a \u{2260} b", "a = b"), 0);
    // The crate's own classes: nested ones and set operations.
    assert_eq!(n("a e i o", "[[à-ö]&&[^é]]"), 3);
    assert_eq!(n("a e i o", "[à-ö--é]"), 3);
    // Only `z` is in one of the two and not the other.
    assert_eq!(n("a e i o z", "[a-z~~à-ö]"), 1);
    assert_eq!(n("ae é 1", "[[:alpha:]é]+"), 2);
    assert_eq!(n("cafe", "(?P<né>caf)é"), 1);
    assert_eq!(n("cafe", "(?x) c a f é # [ é"), 1);
    assert_eq!(n("cafe", r"caf\p{Latin}"), 1);
    assert_eq!(n("α ά", "ά"), 2);
}

#[test]
fn on_the_corpus_ignoring_accents_finds_all_that_plain_search_does() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/corpus/generated");
    let (mut files, mut found) = (0, 0);
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "pdf") {
            continue;
        }
        let Ok(doc) = Document::open(std::fs::read(&path).unwrap(), OpenOptions::default()) else {
            continue;
        };
        let Ok(pages) = doc.page_tree().map(|t| t.pages.len()) else {
            continue;
        };
        files += 1;
        for i in 0..pages {
            let Ok(t) = doc.page_text(i, &TextOptions::default()) else {
                continue;
            };
            let text = t.text();
            let words: Vec<&str> = text
                .split_whitespace()
                .filter(|w| w.is_ascii())
                .take(8)
                .collect();
            let joined = words.join(" ");
            for query in ["e", "a", "the ", "Page 2", joined.as_str()]
                .into_iter()
                .chain(words.iter().copied())
            {
                let want = plain(&t, query);
                let got = bare(&t, query);
                found += want.len();
                if text.is_ascii() {
                    assert_eq!(got, want, "{path:?} {query}");
                } else {
                    assert!(want.iter().all(|h| got.contains(h)), "{path:?} {query}");
                }
            }
        }
    }
    assert!(files > 15 && found > 100, "{files} files, {found} matches");
}
