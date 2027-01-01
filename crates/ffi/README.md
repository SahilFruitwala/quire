# quire-ffi: the C API

`libquire`, the [Quire](https://github.com/SahilFruitwala/quire) PDF engine with a C ABI. The header is [`include/quire.h`](include/quire.h); every function is documented there.

## Build

```sh
cargo build --release -p quire-ffi
```

This writes the shared library (`libquire.so`, `libquire.dylib` or `quire.dll`) and the static one (`libquire.a`) to `target/release/`.

```sh
# shared
cc app.c -Icrates/ffi/include -Ltarget/release -lquire -o app
# static, on Linux
cc app.c -Icrates/ffi/include target/release/libquire.a -lpthread -ldl -lm -o app
```

## Example

```c
#include <stdio.h>
#include <stdlib.h>
#include "quire.h"

int main(void) {
  FILE *f = fopen("in.pdf", "rb");
  if (!f) return 1;
  fseek(f, 0, SEEK_END);
  size_t len = (size_t)ftell(f);
  fseek(f, 0, SEEK_SET);
  uint8_t *bytes = malloc(len);
  if (!bytes || fread(bytes, 1, len, f) != len) return 1;
  fclose(f);

  QuireDoc *doc = NULL;
  if (quire_open(bytes, len, NULL, &doc) != QUIRE_STATUS_OK) {
    fprintf(stderr, "%s: %s\n", quire_last_error_code(), quire_last_error_message());
    return 1;
  }
  free(bytes); /* the engine keeps its own copy */

  uint32_t first[] = {1};
  quire_rotate_pages(doc, first, 1, 90);

  QuireSaveOptions opts;
  quire_save_options_init(&opts);
  opts.compress_level = 6;
  QuireBuffer out = {NULL, 0};
  if (quire_save(doc, &opts, &out) == QUIRE_STATUS_OK) {
    FILE *o = fopen("out.pdf", "wb");
    if (o) {
      fwrite(out.data, 1, out.len, o);
      fclose(o);
    }
    quire_buffer_free(&out);
  }
  quire_free(doc);
  return 0;
}
```

## Merging

`quire_merge_with(inputs, count, bookmarks, &out)` merges page selections of several documents. `quire_merge_with_options` takes a `QuireMergeOptions` instead (`quire_merge_options_init` fills it; NULL means the defaults): `bookmarks` adds one outline item per input, and `drop_structure_tree` leaves the tagging (structure tree) out of the output, which is faster on tagged files. By default the tree is kept.

## Verify signatures

`quire_verify_signatures_json(data, len, opts, &out)` writes a JSON array with a report per signed field, with the keys of the JavaScript API (times in Unix seconds, the certificate in base64). `opts` may be NULL; `quire_verify_options_init` fills a `QuireVerifyOptions`, which takes a password, `roots` and `intermediates` (DER or PEM) and the time `at` (with `has_at`; otherwise now). An intact signature is not a trusted one, Quire ships no root certificates, and revocation isn't checked: see [Verify signatures](../../docs/GUIDE.md#verify-signatures).

## Barcodes

`quire_drawing_barcode` adds a barcode to a drawing, and `quire_barcode_json` gives its modules to draw yourself. `quire_page_barcodes_json` finds the barcodes on a page and `quire_read_barcodes_json` those in a gray image. Kinds are named `qrcode`, `code128`, `ean13` and so on; `QuireBarcodeOptions` and `QuireBarcodeReadOptions` (NULL for the defaults) set the rest.

## Layers

`quire_layers_json` lists a document's layers. `quire_set_render_layers(doc, ids, visible, count)` chooses which are shown by every later render of the handle (never saved; `count` 0 goes back to the defaults), and `quire_set_default_layers` changes the default a save writes.

## Undo and redo

`quire_enable_undo(doc, max_steps)` starts recording edits; then `quire_undo`, `quire_redo` and `quire_undo_steps` work. Each editing call is one step, and `quire_begin_edit` and `quire_end_edit(doc, keep)` make several one, or revert them. See [Undo and redo](../../docs/GUIDE.md#undo-and-redo).

## Search, tables, Markdown

`quire_search_with` takes a `QuireSearchOptions` (`quire_search_options_init` fills it): a pattern in the syntax of the Rust [`regex`](https://docs.rs/regex/latest/regex/#syntax) crate, or text ignoring accents. `quire_page_tables_json` finds a page's tables and `quire_page_markdown` writes the page as GitHub Flavored Markdown.

## Word documents

`quire_to_docx` converts the document, or chosen pages, to a `.docx` file. `quire_docx_options_init` fills its `QuireDocxOptions`, and it can give what couldn't be kept as a JSON array of warnings. [What becomes what](../../docs/GUIDE.md#word-documents).

## Images and fonts

`quire_images_json` and `quire_fonts_json` list what the pages use (page 0: the whole document). `quire_extract_image` and `quire_extract_font` give one, by its object number and generation, as a file. Free each buffer of the result.

## Conventions

- Pages are 1-based, in JSON results too.
- A failed call returns a status other than `QUIRE_STATUS_OK` and sets a per-thread error code and message.
- Free every buffer the library returns with `quire_buffer_free`, and every document with `quire_free`.
- Fill option structs with their `_init` function before changing fields.

## Test

`scripts/ffi-test.sh` checks that the header is current and runs `tests/c/smoke.c` under the sanitizers.
