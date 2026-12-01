//! Decode JPEG 2000 data (a `.jp2` file or bare codestream) to a PNM file:
//! `jpx_decode IN OUT` (PGM for one channel, PPM for three; alpha and
//! other counts are dropped or refused).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, out] = args.as_slice() else {
        eprintln!("usage: jpx_decode IN OUT");
        std::process::exit(2);
    };
    let data = std::fs::read(input).expect("read input");
    let t = std::time::Instant::now();
    let Some(img) = quire_pdf::jpx::decode(
        &data,
        &quire_pdf::JpxOptions {
            scale: std::env::var("SCALE")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(1),
            ..quire_pdf::JpxOptions::FULL
        },
    ) else {
        eprintln!("{input}: not decoded");
        std::process::exit(1);
    };
    eprintln!(
        "{input}: {}x{} {} channels{} in {:?}",
        img.width,
        img.height,
        img.channels,
        if img.alpha { " + alpha" } else { "" },
        t.elapsed()
    );
    let per = img.channels + usize::from(img.alpha);
    let (magic, keep) = match img.channels {
        1 => ("P5", 1),
        3 => ("P6", 3),
        n => {
            eprintln!("{input}: {n} channels not written");
            std::process::exit(3);
        }
    };
    let mut pnm = format!("{magic}\n{} {}\n255\n", img.width, img.height).into_bytes();
    for px in img.data.chunks_exact(per) {
        pnm.extend_from_slice(&px[..keep]);
    }
    std::fs::write(out, pnm).expect("write output");
}
