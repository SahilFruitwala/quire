# quire-pdf: the Rust crate

The [Quire](https://github.com/SahilFruitwala/quire) PDF engine. The JavaScript, C and Python packages are all built on this crate.

## Add it

It is not on crates.io, so depend on the repository. Quire uses a patched `zune-jpeg`, and Cargo only applies patches from your own top-level `Cargo.toml`, so you need the `[patch]` section too:

```toml
[dependencies]
quire-pdf = { git = "https://github.com/SahilFruitwala/quire", tag = "v1.37.4" }

[patch.crates-io]
zune-jpeg = { git = "https://github.com/SahilFruitwala/quire", tag = "v1.37.4" }
```

## Use

Page indices are **0-based**.

```rust
use quire_pdf::{Document, MergeInput, OpenOptions, RenderOptions, SaveOptions, TextOptions, merge};

fn main() -> quire_pdf::Result<()> {
    let data = std::fs::read("in.pdf").expect("read in.pdf");
    let mut doc = Document::open(data, OpenOptions::default())?;

    // Edit and save
    doc.rotate_pages(&[0], 90)?;
    let out = doc.save(&SaveOptions {
        compress: true,
        ..SaveOptions::default()
    })?;
    std::fs::write("out.pdf", out).expect("write out.pdf");

    // Extract the first page into a new document
    let first = merge(&[MergeInput { doc: &doc, pages: Some(&[0]) }])?;
    std::fs::write("first.pdf", first.save(&SaveOptions::default())?).expect("write first.pdf");

    // Text
    println!("{}", doc.page_text(0, &TextOptions::default())?.text());

    // Render
    let mut opts = RenderOptions::default();
    opts.scale = 2.0;
    let pixmap = doc.render_page(0, &opts)?;
    std::fs::write("page1.png", pixmap.to_png()).expect("write page1.png");
    Ok(())
}
```

## Features

`jbig2`, `jpx` and `webp` (image decoders), `tables` (`page_tables` and `page_markdown`) and `pattern-search` (`TextPattern`, `search_ignoring_accents`) are on by default. `zlib-rs` inflates with zlib-rs instead of miniz_oxide.

More runnable programs are in [`examples/`](examples).

## Licence

Quire Attribution License (see [`LICENSE`](../../LICENSE)).
