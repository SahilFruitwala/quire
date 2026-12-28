//! Standard security handler decryption against qpdf-generated files
//! (scripts/gen-corpus.py): every revision, both passwords, and the saved
//! output compared with the unencrypted original.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::xref::XrefEntry;
use quire_pdf::{
    Dict, Document, EncryptMethod, Encryption, ErrorKind, Limits, Name, Object, OpenOptions,
    Permissions, SaveOptions, Stream, StreamData, WarningCode,
};

fn corpus(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../tests/corpus/generated/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn open(name: &str, password: Option<&str>) -> quire_pdf::Result<Document> {
    Document::open(
        corpus(name),
        OpenOptions {
            password: password.map(str::to_owned),
            ..OpenOptions::default()
        },
    )
}

/// Decoded content of every page, plus every string in each page dict
/// tree one level down (exercises string decryption).
fn fingerprint(doc: &Document) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for page in doc.pages().unwrap() {
        let streams = match doc.get_key(&page.dict, b"Contents").unwrap() {
            Object::Array(a) => a.clone(),
            other => vec![other.clone()],
        };
        for s in &streams {
            if let Object::Stream(s) = doc.resolve(s).unwrap() {
                out.push(doc.decoded(s).unwrap());
            }
        }
    }
    if let Ok(Object::Dict(info)) = doc
        .trailer()
        .get(b"Info")
        .map_or(Ok(&Object::Null), |i| doc.resolve(i))
    {
        for (_, v) in info.iter() {
            if let Ok(Object::String(s)) = doc.resolve(v) {
                out.push(s.bytes.to_vec());
            }
        }
    }
    out
}

const PROTECTED: [(&str, &str); 7] = [
    ("encrypted-rc4-40.pdf", "classic.pdf"),
    ("encrypted-rc4-128.pdf", "classic.pdf"),
    ("encrypted-aes128.pdf", "classic.pdf"),
    ("encrypted-aes128-cleartext-meta.pdf", "classic.pdf"),
    ("encrypted-aes256-r5.pdf", "classic.pdf"),
    ("encrypted-aes256-objstm.pdf", "objstm.pdf"),
    // #58: broken startxref; the rebuild indexes the encrypted object
    // streams after decryption.
    ("encrypted-aes256-objstm-bad-startxref.pdf", "objstm.pdf"),
];

#[test]
fn user_and_owner_passwords_decrypt_to_the_original() {
    for (name, original) in PROTECTED {
        let want = fingerprint(&open(original, None).unwrap());
        assert!(!want.is_empty(), "{original} has content");
        for pw in ["user", "owner"] {
            let doc = open(name, Some(pw)).unwrap_or_else(|e| panic!("{name} / {pw}: {e:?}"));
            assert!(doc.was_encrypted());
            assert!(
                doc.warning_counts().contains_key(&WarningCode::Decrypted),
                "{name}"
            );
            assert_eq!(fingerprint(&doc), want, "{name} / {pw}");
        }
    }
}

#[test]
fn wrong_or_missing_password_is_a_password_error() {
    for (name, _) in PROTECTED {
        for pw in [None, Some("wrong"), Some("")] {
            let err = open(name, pw).unwrap_err();
            assert_eq!(err.kind, ErrorKind::Password, "{name} / {pw:?}");
        }
    }
}

#[test]
fn empty_user_password_opens_without_one() {
    let doc = open("encrypted-aes256.pdf", None).unwrap();
    assert_eq!(
        fingerprint(&doc),
        fingerprint(&open("classic.pdf", None).unwrap())
    );
    // The owner password works too.
    assert!(open("encrypted-aes256.pdf", Some("owner")).is_ok());
}

#[test]
fn saved_output_is_unencrypted_and_identical_in_content() {
    for (name, original) in PROTECTED {
        let doc = open(name, Some("user")).unwrap();
        let bytes = doc.save(&SaveOptions::default()).unwrap();
        let back = Document::open(
            bytes,
            OpenOptions {
                strict: true,
                ..OpenOptions::default()
            },
        )
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(!back.was_encrypted(), "{name}");
        assert!(back.trailer().get(b"Encrypt").is_none(), "{name}");
        assert_eq!(
            fingerprint(&back),
            fingerprint(&open(original, None).unwrap()),
            "{name}"
        );
    }
}

#[test]
fn decrypted_notice_does_not_fail_strict_mode() {
    let doc = Document::open(
        corpus("encrypted-aes128.pdf"),
        OpenOptions {
            strict: true,
            password: Some("user".into()),
            ..OpenOptions::default()
        },
    );
    assert!(doc.is_ok());
}

#[test]
fn missing_key_length_falls_back_to_128_bits() {
    // Rename the Encrypt dict's /Length (same byte count, offsets intact):
    // the default 40-bit key fails, the 128-bit retry succeeds.
    let mut data = corpus("encrypted-rc4-128.pdf");
    let pat = b"/Length 128";
    let at = data
        .windows(pat.len())
        .position(|w| w == pat)
        .expect("fixture has /Length 128");
    data[at + 1] = b'W';
    let doc = Document::open(
        data,
        OpenOptions {
            password: Some("user".into()),
            ..OpenOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        fingerprint(&doc),
        fingerprint(&open("classic.pdf", None).unwrap())
    );
}

#[test]
fn damaged_encrypted_files_never_panic() {
    // Deterministic damage: byte flips and truncations at many positions.
    // Any outcome is fine except a panic (D14).
    let mut seed: u32 = 0x1234_5678;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    for (name, _) in PROTECTED.iter().chain(&[("encrypted-aes256.pdf", "")]) {
        let base = corpus(name);
        for _ in 0..150 {
            let mut d = base.clone();
            for _ in 0..4 {
                let i = next() % d.len();
                d[i] ^= 1 << (next() % 8);
            }
            if next() % 4 == 0 {
                d.truncate(next() % d.len());
            }
            let opts = OpenOptions {
                password: Some("user".into()),
                ..OpenOptions::default()
            };
            if let Ok(doc) = Document::open(d, opts) {
                if let Ok(pages) = doc.pages() {
                    for p in pages {
                        let _ = doc.get_key(&p.dict, b"Contents");
                    }
                }
                let _ = doc.save(&SaveOptions::default());
            }
        }
    }
}

/// R6 file whose passwords are "café 日本" (user) and "ABC file" (owner),
/// both already in NFKC form. SASLprep (RFC 4013) makes equivalent
/// spellings open it.
#[test]
fn saslprep_normalizes_unicode_passwords() {
    for pw in [
        "café 日本",             // as stored
        "cafe\u{301} 日本",      // decomposed é
        "café\u{A0}日本",        // no-break space maps to space
        "ＡＢＣ ﬁle",            // full-width letters and the fi ligature (NFKC)
        "AB\u{AD}C\u{2003}file", // soft hyphen maps to nothing, em space to space
    ] {
        let doc = open("encrypted-aes256-unicode.pdf", Some(pw))
            .unwrap_or_else(|e| panic!("{pw:?}: {e:?}"));
        assert!(!doc.pages().unwrap().is_empty());
    }
    for wrong in ["cafe 日本", "abc file", ""] {
        let e = open("encrypted-aes256-unicode.pdf", Some(wrong)).unwrap_err();
        assert_eq!(e.kind, quire_pdf::ErrorKind::Password, "{wrong:?}");
    }
}

// --- Encrypting on save (D118) ---

fn encryption(method: EncryptMethod, user: &str, owner: Option<&str>) -> Encryption {
    Encryption {
        method,
        user_password: user.into(),
        owner_password: owner.map(str::to_owned),
        permissions: Permissions {
            print: false,
            copy: false,
            ..Permissions::default()
        },
        seed: [42; 32],
    }
}

fn reopen(bytes: &[u8], password: Option<&str>) -> quire_pdf::Result<Document> {
    Document::open(
        bytes.to_vec(),
        OpenOptions {
            password: password.map(str::to_owned),
            strict: true,
            ..OpenOptions::default()
        },
    )
}

#[test]
fn encrypted_output_opens_with_either_password_and_keeps_the_content() {
    let inputs = [
        ("classic.pdf", None),
        ("objstm.pdf", None),
        ("fonts-truetype-acroform.pdf", None),
        ("image.pdf", None),
        ("encrypted-aes256.pdf", Some("owner")),
    ];
    for (name, pw) in inputs {
        let doc = open(name, pw).unwrap();
        let want = fingerprint(&doc);
        for method in [EncryptMethod::Aes256, EncryptMethod::Aes128] {
            for (xref_stream, compress) in [(true, false), (false, false), (true, true)] {
                let what =
                    format!("{name} {method:?} xref_stream={xref_stream} compress={compress}");
                let out = doc
                    .save(&SaveOptions {
                        xref_stream,
                        compress,
                        encrypt: Some(encryption(method, "u-pass", Some("o-pass"))),
                        ..SaveOptions::default()
                    })
                    .unwrap_or_else(|e| panic!("{what}: {e:?}"));
                for pw in ["u-pass", "o-pass"] {
                    let back =
                        reopen(&out, Some(pw)).unwrap_or_else(|e| panic!("{what} / {pw}: {e:?}"));
                    assert!(back.was_encrypted(), "{what}");
                    assert_eq!(fingerprint(&back), want, "{what} / {pw}");
                }
                for pw in [None, Some("wrong")] {
                    let err = reopen(&out, pw)
                        .err()
                        .unwrap_or_else(|| panic!("{what} opened with {pw:?}"));
                    assert_eq!(err.kind, ErrorKind::Password, "{what}");
                }
                let back = reopen(&out, Some("o-pass")).unwrap();
                assert!(
                    matches!(back.trailer().get(b"Encrypt"), Some(Object::Ref(_))),
                    "{what}: /Encrypt is not a reference"
                );
            }
        }
    }
}

#[test]
fn encrypted_output_hides_strings_and_records_permissions() {
    let doc = open("classic.pdf", None).unwrap();
    let plain = doc.save(&SaveOptions::default()).unwrap();
    let info: Vec<Vec<u8>> = fingerprint(&doc)
        .into_iter()
        .filter(|s| s.len() >= 6 && plain.windows(s.len()).any(|w| w == s.as_slice()))
        .collect();
    assert!(
        !info.is_empty(),
        "classic.pdf has a literal string to look for"
    );
    for method in [EncryptMethod::Aes256, EncryptMethod::Aes128] {
        let out = doc
            .save(&SaveOptions {
                xref_stream: false,
                encrypt: Some(encryption(method, "", Some("owner"))),
                ..SaveOptions::default()
            })
            .unwrap();
        for s in &info {
            assert!(
                !out.windows(s.len()).any(|w| w == s.as_slice()),
                "{method:?}: string in clear"
            );
        }
        // An empty user password opens without one.
        let back = reopen(&out, None).unwrap();
        let enc = back
            .resolve(back.trailer().get(b"Encrypt").unwrap())
            .unwrap();
        let p = enc
            .as_dict()
            .and_then(|d| d.get(b"P"))
            .and_then(Object::as_integer)
            .unwrap();
        // print (bit 3) and copy (bit 5) off, the rest on.
        assert_eq!(p as u32, 0xFFFF_FFFC & !(1 << 2) & !(1 << 4), "{method:?}");
    }
}

#[test]
fn owner_password_defaults_to_the_user_password() {
    let doc = open("classic.pdf", None).unwrap();
    let out = doc
        .save(&SaveOptions {
            encrypt: Some(encryption(EncryptMethod::Aes256, "same", None)),
            ..SaveOptions::default()
        })
        .unwrap();
    assert!(reopen(&out, Some("same")).is_ok());
}

#[test]
fn same_seed_same_bytes() {
    let doc = open("objstm.pdf", None).unwrap();
    let opts = SaveOptions {
        encrypt: Some(encryption(EncryptMethod::Aes256, "a", Some("b"))),
        ..SaveOptions::default()
    };
    assert_eq!(doc.save(&opts).unwrap(), doc.save(&opts).unwrap());
    let mut other = opts.clone();
    if let Some(e) = &mut other.encrypt {
        e.seed[0] ^= 1;
    }
    assert_ne!(doc.save(&opts).unwrap(), doc.save(&other).unwrap());
}

#[test]
fn unicode_passwords_with_aes256() {
    let doc = open("classic.pdf", None).unwrap();
    let out = doc
        .save(&SaveOptions {
            encrypt: Some(encryption(
                EncryptMethod::Aes256,
                "café 日本",
                Some("ABC file"),
            )),
            ..SaveOptions::default()
        })
        .unwrap();
    // SASLprep: a decomposed é opens it too (D30).
    assert!(reopen(&out, Some("cafe\u{301} 日本")).is_ok());
    assert!(reopen(&out, Some("ABC file")).is_ok());
    let err = doc
        .save(&SaveOptions {
            encrypt: Some(encryption(EncryptMethod::Aes128, "日本", None)),
            ..SaveOptions::default()
        })
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidArgument);
}

#[test]
fn incremental_save_cannot_encrypt() {
    let doc = open("classic.pdf", None).unwrap();
    let err = doc
        .save(&SaveOptions {
            incremental: true,
            encrypt: Some(encryption(EncryptMethod::Aes256, "a", None)),
            ..SaveOptions::default()
        })
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidArgument);
}

/// The object streams indexed after decryption share `max_total_decoded`,
/// and one that fails to decode counts for the most it may have produced.
#[test]
fn encrypted_object_streams_of_a_rebuild_share_the_total_decode_limit() {
    let mut doc = open("objstm.pdf", None).unwrap();
    let zeros = Stream {
        dict: Dict::new(),
        data: StreamData::Owned {
            bytes: vec![0; 100_000],
            encoded: false,
        },
    };
    let id = doc.add(Object::Stream(Box::new(zeros))).unwrap();
    let mut catalog = doc.catalog().unwrap().clone();
    catalog.insert(Name::from("X"), Object::Ref(id));
    let root = doc.xref().root().unwrap();
    doc.set(root, Object::Dict(catalog));
    let saved = doc
        .save(&SaveOptions {
            compress: true,
            encrypt: Some(encryption(EncryptMethod::Aes256, "", None)),
            ..SaveOptions::default()
        })
        .unwrap();

    // The big stream's ciphertext again, as an object stream ahead of the
    // real one. The shifted offsets force a rebuild.
    let back = reopen(&saved, None).unwrap();
    let Object::Ref(big) = back.catalog().unwrap().get(b"X").unwrap() else {
        panic!("/X");
    };
    let Some(XrefEntry::InUse { offset, .. }) = back.xref().get(big.num) else {
        panic!("not a plain object");
    };
    let rest = &saved[offset..];
    let find = |needle: &[u8]| rest.windows(needle.len()).position(|w| w == needle);
    let start = find(b"stream").unwrap() + b"stream".len();
    let start = start + rest[start..].iter().position(|&b| b == b'\n').unwrap() + 1;
    let cipher = &rest[start..find(b"\nendstream").unwrap()];
    let mut pdf = format!(
        "%PDF-1.7\n999 0 obj<</Type/ObjStm/N 0/First 0/Filter/FlateDecode/Length {}>>stream\n",
        cipher.len()
    )
    .into_bytes();
    pdf.extend_from_slice(cipher);
    pdf.extend_from_slice(b"\nendstream endobj\n");
    pdf.extend_from_slice(&saved);

    let open_with = |total| {
        Document::open(
            pdf.clone(),
            OpenOptions {
                limits: Limits {
                    max_stream_decoded: 50_000,
                    max_total_decoded: total,
                    ..Limits::default()
                },
                ..OpenOptions::default()
            },
        )
    };
    assert!(open_with(200_000).is_ok());
    assert!(open_with(50_000).is_err());
}
