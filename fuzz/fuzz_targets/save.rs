#![no_main]
//! open → save (plain, compress, lossy images, grayscale images and content, 1-bit, SSIM, encrypted) → reopen: never panics, and anything saved
//! must reopen without xref reconstruction and with the same page count.
use libfuzzer_sys::fuzz_target;
use quire_pdf::{Document, EncryptMethod, Encryption, ImageOptions, Limits, OpenOptions, Permissions, SaveOptions};

fuzz_target!(|data: &[u8]| {
    let limits = Limits {
        max_stream_decoded: 1 << 20,
        max_total_decoded: 4 << 20,
        max_objects: 100_000,
        ..Limits::default()
    };
    let opts = OpenOptions { strict: false, limits, password: None, ..OpenOptions::default() };
    let Ok(doc) = Document::open(data.to_vec(), opts.clone()) else {
        return;
    };
    let pages = doc.pages().map(|p| p.len()).ok();
    // Compress (D22) with object streams; plain saves in both xref modes;
    // lossy image recompression (D23), which decodes and re-encodes images,
    // the same converting them to gray (D134), with black-and-white images
    // made 1-bit (D135), with each JPEG's quality picked by SSIM (D136), and
    // with palettes (D137).
    for (xref_stream, compress, images) in [
        (true, false, None),
        (false, false, None),
        (true, true, None),
        (true, true, Some(ImageOptions::default())),
        (true, true, Some(ImageOptions { grayscale: true, ..ImageOptions::default() })),
        (true, true, Some(ImageOptions { grayscale: true, bilevel: Some(300), ..ImageOptions::default() })),
        (true, true, Some(ImageOptions { min_ssim: Some(955), min_quality: 45, quality: 85, ..ImageOptions::default() })),
        (true, true, Some(ImageOptions { min_palette_psnr: Some(360), max_dpi: Some(100), ..ImageOptions::default() })),
    ] {
        let save = SaveOptions { xref_stream, compress, images, ..SaveOptions::default() };
        if let Ok(out) = doc.save(&save) {
            let back = Document::open(out, opts.clone())
                .unwrap_or_else(|e| panic!("saved output does not reopen: {e}"));
            assert!(!back.xref().reconstructed, "saved output needed reconstruction");
            if let Some(n) = pages {
                assert_eq!(back.pages().map(|p| p.len()).ok(), Some(n), "page count changed");
            }
        }
    }
    // Gray content (D146), alone and with clean and trimming, which it
    // builds on.
    for (clean, trim_vectors) in [(false, false), (true, true)] {
        let save = SaveOptions { compress: true, clean, trim_vectors, grayscale_content: true, ..SaveOptions::default() };
        if let Ok(out) = doc.save(&save) {
            let back = Document::open(out, opts.clone())
                .unwrap_or_else(|e| panic!("gray output does not reopen: {e}"));
            assert!(!back.xref().reconstructed, "gray output needed reconstruction");
            if let Some(n) = pages {
                assert_eq!(back.pages().map(|p| p.len()).ok(), Some(n), "page count changed");
            }
        }
    }
    // Encrypted (D118), reopened with the user password. AES-128 only: the
    // AES-256 key derivation is slow on purpose and would dominate a run.
    let encrypt = Encryption {
        method: EncryptMethod::Aes128,
        user_password: "u".into(),
        owner_password: Some("o".into()),
        permissions: Permissions::default(),
        seed: [7; 32],
    };
    let save = SaveOptions { encrypt: Some(encrypt), ..SaveOptions::default() };
    if let Ok(out) = doc.save(&save) {
        let back = Document::open(out, OpenOptions { password: Some("u".into()), ..opts.clone() })
            .unwrap_or_else(|e| panic!("encrypted output does not reopen: {e}"));
        assert!(!back.xref().reconstructed, "encrypted output needed reconstruction");
    }
});
