//! Decode a JBIG2 embedded stream (and optional globals) to a PBM file.
//! `jbig2_decode IN.jb2e [GLOBALS.jb2g] OUT.pbm`; the streams as
//! `pdfimages -jbig2` writes them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (input, globals, out) = match args.as_slice() {
        [i, o] => (i, None, o),
        [i, g, o] => (i, Some(g), o),
        _ => {
            eprintln!("usage: jbig2_decode IN.jb2e [GLOBALS.jb2g] OUT.pbm");
            std::process::exit(2);
        }
    };
    let data = std::fs::read(input).expect("read input");
    let globals = globals.map(|g| std::fs::read(g).expect("read globals"));
    let t = std::time::Instant::now();
    let Some(img) = quire_pdf::jbig2::decode(&data, globals.as_deref()) else {
        eprintln!("{input}: not decoded");
        std::process::exit(1);
    };
    eprintln!("{input}: {}x{} in {:?}", img.width, img.height, t.elapsed());
    // PBM's 1 is black: the PDF samples inverted back.
    let mut pbm = format!("P4\n{} {}\n", img.width, img.height).into_bytes();
    pbm.extend(img.data.iter().map(|b| !b));
    std::fs::write(out, pbm).expect("write output");
}
