/* C smoke test for the Quire C ABI (#145, D148): the header compiles as
 * C99 with every warning on, and the library links and works from C.
 *
 *   scripts/ffi-test.sh
 *
 * argv[1] is tests/corpus/generated. */

#include "quire.h"

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int failures = 0;

#define CHECK(cond)                                                           \
  do {                                                                        \
    if (!(cond)) {                                                            \
      fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__, __LINE__, #cond); \
      failures++;                                                             \
    }                                                                         \
  } while (0)

#define OK(call)                                                              \
  do {                                                                        \
    QuireStatus s_ = (call);                                                  \
    if (s_ != QUIRE_STATUS_OK) {                                              \
      fprintf(stderr, "%s:%d: %s -> %d (%s: %s)\n", __FILE__, __LINE__, #call, \
              (int)s_, quire_last_error_code(), quire_last_error_message());   \
      failures++;                                                             \
    }                                                                         \
  } while (0)

static unsigned char *read_file(const char *dir, const char *name, size_t *len) {
  char path[4096];
  snprintf(path, sizeof path, "%s/%s", dir, name);
  FILE *f = fopen(path, "rb");
  if (!f) {
    perror(path);
    exit(2);
  }
  fseek(f, 0, SEEK_END);
  long n = ftell(f);
  fseek(f, 0, SEEK_SET);
  unsigned char *data = malloc((size_t)n);
  if (!data || fread(data, 1, (size_t)n, f) != (size_t)n) {
    perror(path);
    exit(2);
  }
  fclose(f);
  *len = (size_t)n;
  return data;
}

static QuireDoc *open_file(const char *dir, const char *name) {
  size_t len;
  unsigned char *data = read_file(dir, name, &len);
  QuireDoc *doc = NULL;
  OK(quire_open(data, len, NULL, &doc));
  free(data); /* the engine copied the bytes */
  return doc;
}

/* The buffer holds `want` somewhere (buffers aren't NUL-terminated). */
static int contains(const QuireBuffer *buf, const char *want) {
  size_t n = strlen(want);
  for (size_t i = 0; buf->data && i + n <= buf->len; i++) {
    if (memcmp(buf->data + i, want, n) == 0) return 1;
  }
  return 0;
}

/* Page text without surrounding whitespace equals want. */
static int text_is(const QuireDoc *doc, uint32_t page, const char *want) {
  QuireBuffer buf = {NULL, 0};
  OK(quire_page_text(doc, page, &buf));
  size_t a = 0, b = buf.len;
  while (a < b && (buf.data[a] == ' ' || buf.data[a] == '\n')) a++;
  while (b > a && (buf.data[b - 1] == ' ' || buf.data[b - 1] == '\n')) b--;
  /* An empty result is {NULL, 0}: no memcmp on it. */
  int same = strlen(want) == b - a && (a == b || memcmp(buf.data + a, want, b - a) == 0);
  quire_buffer_free(&buf);
  return same;
}

/* Images and fonts listed and extracted (D296). */
static void extract(const char *dir) {
  QuireBuffer json = {NULL, 0};
  QuireDoc *doc = open_file(dir, "image.pdf");
  OK(quire_images_json(doc, 0, &json));
  CHECK(contains(&json, "\"pages\":[1]"));
  /* The first entry's object number. */
  uint32_t num = 0;
  for (size_t i = 0; i + 7 < json.len; i++) {
    if (memcmp(json.data + i, "\"num\":", 6) == 0) {
      for (size_t j = i + 6; j < json.len && json.data[j] >= '0' && json.data[j] <= '9'; j++) {
        num = num * 10 + (uint32_t)(json.data[j] - '0');
      }
      break;
    }
  }
  quire_buffer_free(&json);
  QuireExtractImageOptions opts;
  quire_extract_image_options_init(&opts);
  opts.png = true;
  QuireExtractedImage image;
  OK(quire_extract_image(doc, num, 0, &opts, &image));
  CHECK(image.format == QUIRE_IMAGE_FILE_PNG && image.width > 0 && image.height > 0);
  CHECK(image.data.len > 8 && memcmp(image.data.data, "\x89PNG", 4) == 0);
  CHECK(image.warnings.len == 2); /* [] */
  quire_buffer_free(&image.data);
  quire_buffer_free(&image.warnings);
  opts.max_bytes = 1;
  CHECK(quire_extract_image(doc, num, 0, &opts, &image) == QUIRE_STATUS_INVALID_ARGUMENT);
  CHECK(image.data.data == NULL && image.width == 0 && image.warnings.data == NULL);
  CHECK(quire_extract_image(doc, 999999, 0, NULL, &image) == QUIRE_STATUS_INVALID_ARGUMENT);
  quire_free(doc);

  doc = open_file(dir, "fonts-truetype-simple.pdf");
  OK(quire_fonts_json(doc, 1, &json));
  CHECK(contains(&json, "\"format\":\"ttf\""));
  /* The first entry's program stream. */
  uint32_t file = 0;
  for (size_t i = 0; i + 9 < json.len; i++) {
    if (memcmp(json.data + i, "\"file\":[", 8) == 0) {
      for (size_t j = i + 8; j < json.len && json.data[j] >= '0' && json.data[j] <= '9'; j++) {
        file = file * 10 + (uint32_t)(json.data[j] - '0');
      }
      break;
    }
  }
  quire_buffer_free(&json);
  QuireExtractedFont font;
  OK(quire_extract_font(doc, file, 0, &font));
  CHECK(font.data.len > 0 && font.name.len == 0 && contains(&font.ext, "ttf"));
  quire_buffer_free(&font.data);
  quire_buffer_free(&font.name);
  quire_buffer_free(&font.ext);
  CHECK(quire_extract_font(doc, 999999, 0, &font) == QUIRE_STATUS_INVALID_ARGUMENT);
  CHECK(font.data.data == NULL && font.ext.data == NULL);
  CHECK(quire_fonts_json(doc, 99, &json) == QUIRE_STATUS_INVALID_ARGUMENT);
  CHECK(json.data == NULL);
  quire_free(doc);
}

int main(int argc, char **argv) {
  if (argc != 2) {
    fprintf(stderr, "usage: %s tests/corpus/generated\n", argv[0]);
    return 2;
  }
  const char *dir = argv[1];
  printf("quire %s\n", quire_version());

  /* Open, inspect. */
  QuireDoc *doc = open_file(dir, "classic.pdf");
  uint32_t pages = 0;
  OK(quire_page_count(doc, &pages));
  CHECK(pages == 3);
  double w = 0, h = 0;
  OK(quire_page_size(doc, 1, &w, &h));
  CHECK(w == 612 && h == 792);
  CHECK(text_is(doc, 2, "Page 2"));

  /* Edit and save with options. */
  uint32_t first[] = {1};
  OK(quire_rotate_pages(doc, first, 1, 90));
  uint32_t order[] = {3, 2, 1};
  OK(quire_reorder_pages(doc, order, 3));
  QuireSaveOptions so;
  quire_save_options_init(&so);
  CHECK(so.struct_size == sizeof so);
  so.compress_level = 9;
  so.classic_xref = true;
  QuireBuffer saved = {NULL, 0};
  OK(quire_save(doc, &so, &saved));
  CHECK(saved.len > 8 && memcmp(saved.data, "%PDF-", 5) == 0);

  QuireDoc *again = NULL;
  OK(quire_open(saved.data, saved.len, NULL, &again));
  quire_buffer_free(&saved);
  CHECK(saved.data == NULL && saved.len == 0);
  quire_buffer_free(&saved); /* a second free is a no-op */
  CHECK(text_is(again, 1, "Page 3"));
  OK(quire_page_size(again, 3, &w, &h));
  CHECK(w == 792 && h == 612);

  /* Render: pixels and PNG. */
  QuireRenderOptions ro;
  quire_render_options_init(&ro);
  ro.dpi = 36;
  ro.format = QUIRE_PIXELS_GRAY;
  QuirePixmap pm;
  OK(quire_render_page(again, 1, &ro, &pm));
  CHECK(pm.width == 306 && pm.height == 396 && pm.channels == 1);
  CHECK(pm.pixels.len == pm.stride * pm.height);
  /* A region: those pixels of the whole page, and no others. */
  QuireRenderOptions rr = ro;
  rr.region[0] = 100;
  rr.region[1] = 50;
  rr.region[2] = 120;
  rr.region[3] = 200;
  QuirePixmap part;
  OK(quire_render_page(again, 1, &rr, &part));
  CHECK(part.width == 120 && part.height == 200 && part.stride == 120);
  for (size_t y = 0; y < 200; y++) {
    CHECK(memcmp(part.pixels.data + y * part.stride, pm.pixels.data + (y + 50) * pm.stride + 100, 120) == 0);
  }
  quire_buffer_free(&part.pixels);
  rr.region[0] = 300; /* 300 + 120 is past the page's 306 pixels */
  CHECK(quire_render_page(again, 1, &rr, &part) == QUIRE_STATUS_INVALID_ARGUMENT);
  quire_buffer_free(&pm.pixels);
  QuireBuffer png = {NULL, 0};
  OK(quire_render_page_png(again, 1, NULL, &png));
  CHECK(png.len > 8 && memcmp(png.data, "\x89PNG", 4) == 0);
  quire_buffer_free(&png);

  /* Netpbm files and a comic book archive (D294). */
  QuireBuffer pnm = {NULL, 0};
  OK(quire_render_page_pnm(again, 1, &ro, &pnm));
  CHECK(pnm.len == 15 + 306 * 396 && memcmp(pnm.data, "P5\n306 396\n255\n", 15) == 0);
  quire_buffer_free(&pnm);
  QuireBuffer pam = {NULL, 0};
  OK(quire_render_page_pam(again, 1, &ro, &pam));
  CHECK(pam.len > 3 && memcmp(pam.data, "P7\n", 3) == 0 && contains(&pam, "TUPLTYPE GRAYSCALE\n"));
  quire_buffer_free(&pam);
  uint32_t two[] = {2, 1};
  QuireBuffer cbz = {NULL, 0};
  OK(quire_render_cbz(again, two, 2, &ro, 80, &cbz));
  CHECK(cbz.len > 4 && memcmp(cbz.data, "PK\x03\x04", 4) == 0);
  CHECK(contains(&cbz, "0002.jpg") && !contains(&cbz, "0003.jpg"));
  quire_buffer_free(&cbz);
  OK(quire_render_cbz(again, NULL, 0, NULL, 0, &cbz));
  CHECK(contains(&cbz, "0003.png"));
  quire_buffer_free(&cbz);
  CHECK(quire_render_cbz(again, NULL, 0, NULL, 101, &cbz) == QUIRE_STATUS_INVALID_ARGUMENT);
  CHECK(cbz.data == NULL && cbz.len == 0);

  /* Vector output: SVG, and the pages redrawn as a new PDF. */
  QuireBuffer svg = {NULL, 0};
  OK(quire_render_page_svg(again, 1, true, 0, &svg));
  CHECK(svg.len > 5 && memcmp(svg.data, "<?xml", 5) == 0);
  quire_buffer_free(&svg);
  OK(quire_render_page_svg_selectable(again, 1, true, 0, &svg));
  CHECK(svg.len > 5 && memcmp(svg.data, "<?xml", 5) == 0);
  quire_buffer_free(&svg);
  QuireDoc *redrawn = NULL;
  OK(quire_pages_to_pdf(again, NULL, 0, true, 0, &redrawn));
  uint32_t redrawn_pages = 0, again_pages = 0;
  OK(quire_page_count(redrawn, &redrawn_pages));
  OK(quire_page_count(again, &again_pages));
  CHECK(redrawn_pages == again_pages);
  quire_free(redrawn);

  /* Merge, warnings. */
  QuireDoc *broken = open_file(dir, "bad-startxref.pdf");
  const QuireDoc *inputs[] = {doc, again, broken};
  QuireDoc *merged = NULL;
  OK(quire_merge(inputs, 3, true, &merged));
  uint32_t broken_pages = 0;
  OK(quire_page_count(broken, &broken_pages));
  OK(quire_page_count(merged, &pages));
  CHECK(pages == 6 + broken_pages);
  QuireBuffer json = {NULL, 0};
  OK(quire_warnings_json(merged, &json));
  CHECK(json.len >= 2 && json.data[0] == '[');
  quire_buffer_free(&json);

  /* Signature verification (D279). */
  size_t siglen, rootlen;
  unsigned char *sigpdf = read_file(dir, "../sign/verify/rsa.pdf", &siglen);
  unsigned char *rootpem = read_file(dir, "../sign/ca.pem", &rootlen);
  QuireVerifyOptions vo;
  quire_verify_options_init(&vo);
  CHECK(vo.struct_size == sizeof vo && !vo.has_at && vo.root_count == 0);
  QuireBuffer reports = {NULL, 0};
  OK(quire_verify_signatures_json(sigpdf, siglen, NULL, &reports));
  CHECK(contains(&reports, "\"integrity\":{\"status\":\"intact\"}"));
  CHECK(contains(&reports, "\"trust\":{\"status\":\"not-checked\""));
  quire_buffer_free(&reports);
  QuireCertBytes anchor = {rootpem, rootlen};
  vo.roots = &anchor;
  vo.root_count = 1;
  vo.at = 1798761600; /* 2027-01-01 */
  vo.has_at = true;
  OK(quire_verify_signatures_json(sigpdf, siglen, &vo, &reports));
  CHECK(contains(&reports, "\"trust\":{\"status\":\"trusted\",\"checkedAt\":1798761600"));
  quire_buffer_free(&reports);
  free(sigpdf);
  free(rootpem);

  /* Slice 2 (D151). Open with options: strict mode refuses a repair. */
  size_t blen;
  unsigned char *bad = read_file(dir, "bad-startxref.pdf", &blen);
  QuireOpenOptions oo;
  quire_open_options_init(&oo);
  CHECK(oo.struct_size == sizeof oo && oo.max_objects > 0);
  oo.strict = true;
  QuireDoc *strict = NULL;
  CHECK(quire_open_with(bad, blen, &oo, &strict) == QUIRE_STATUS_SYNTAX);
  CHECK(strict == NULL);
  oo.strict = false;
  OK(quire_open_with(bad, blen, &oo, &strict));
  quire_free(strict);
  free(bad);

  /* Merge a selection; insert pages; copy pages within a document. */
  uint32_t picked[] = {3, 1};
  QuireMergeInput mi[2] = {
      {doc, picked, 2, NULL, "Picked"},
      {broken, NULL, 0, NULL, NULL},
  };
  QuireDoc *sel = NULL;
  OK(quire_merge_with(mi, 2, true, &sel));
  OK(quire_page_count(sel, &pages));
  CHECK(pages == 2 + broken_pages);
  OK(quire_insert_blank_page(sel, 1, 200, 300));
  OK(quire_page_size(sel, 1, &w, &h));
  CHECK(w == 200 && h == 300);
  OK(quire_insert_pages(sel, 2, sel, NULL, 0, "2-1"));
  OK(quire_page_count(sel, &pages));
  CHECK(pages == 5 + broken_pages);

  /* Merge options (D190): the structure tree is kept unless dropped. */
  static const char tagged_pdf[] =
      "%PDF-1.7\n"
      "1 0 obj\n<</Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R /MarkInfo <</Marked true>>>>\nendobj\n"
      "2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100]>>\nendobj\n"
      "3 0 obj\n<</Type /Page /Parent 2 0 R /StructParents 0 /Annots [7 0 R]>>\nendobj\n"
      "4 0 obj\nnull\nendobj\n"
      "5 0 obj\n<</Type /StructTreeRoot /K 6 0 R /ParentTree 8 0 R /ParentTreeNextKey 2>>\nendobj\n"
      "6 0 obj\n<</Type /StructElem /S /P /P 5 0 R /Pg 3 0 R /K 0>>\nendobj\n"
      "7 0 obj\n<</Type /Annot /Subtype /Link /Rect [0 0 10 10] /StructParent 1>>\nendobj\n"
      "8 0 obj\n<</Nums [0 [6 0 R] 1 6 0 R]>>\nendobj\n"
      "trailer\n<</Size 9 /Root 1 0 R>>\n%%EOF\n";
  QuireDoc *tagged = NULL;
  OK(quire_open((const uint8_t *)tagged_pdf, sizeof tagged_pdf - 1, NULL, &tagged));
  QuireMergeInput ti[2] = {{tagged, NULL, 0, NULL, NULL}, {tagged, NULL, 0, NULL, NULL}};
  QuireMergeOptions mo;
  quire_merge_options_init(&mo);
  CHECK(mo.struct_size == sizeof mo && !mo.bookmarks && !mo.drop_structure_tree);
  QuireSaveOptions cs;
  quire_save_options_init(&cs);
  cs.classic_xref = true;
  for (int pass = 0; pass < 3; pass++) {
    /* 0: NULL options, 1: defaults, 2: drop the tree. */
    mo.drop_structure_tree = pass == 2;
    QuireDoc *tm = NULL;
    OK(quire_merge_with_options(ti, 2, pass == 0 ? NULL : &mo, &tm));
    OK(quire_page_count(tm, &pages));
    CHECK(pages == 2);
    QuireBuffer tb = {NULL, 0};
    OK(quire_save(tm, &cs, &tb));
    CHECK(contains(&tb, "StructTreeRoot") == (pass != 2));
    CHECK(contains(&tb, "StructElem") == (pass != 2));
    CHECK(contains(&tb, "StructParent") == (pass != 2));
    CHECK(contains(&tb, "MarkInfo") == (pass != 2));
    quire_buffer_free(&tb);
    quire_free(tm);
  }
  QuireDoc *no_docs = NULL;
  CHECK(quire_merge_with_options(NULL, 0, &mo, &no_docs) == QUIRE_STATUS_INVALID_ARGUMENT);
  CHECK(no_docs == NULL);
  quire_free(tagged);

  /* Outline, with a NAN for an unset view number. */
  QuireOutlineItem items[2];
  memset(items, 0, sizeof items);
  items[0].title = "Top";
  items[0].open = true;
  items[0].target.kind = QUIRE_TARGET_NONE;
  items[1].title = "Child";
  items[1].level = 1;
  items[1].target.kind = QUIRE_TARGET_PAGE;
  items[1].target.page = 2;
  items[1].target.view = QUIRE_VIEW_XYZ;
  items[1].target.view_nums[0] = 0;
  items[1].target.view_nums[1] = 792;
  items[1].target.view_nums[2] = NAN;
  OK(quire_set_outline(sel, items, 2));
  OK(quire_outline_json(sel, &json));
  CHECK(contains(&json, "\"title\":\"Child\",\"page\":2,\"view\":{\"type\":\"XYZ\",\"left\":0,\"top\":792,\"zoom\":null}"));
  quire_buffer_free(&json);

  /* Metadata, a link, labels, an attachment. */
  QuireMetadata meta;
  memset(&meta, 0, sizeof meta);
  meta.title = "Smoke";
  OK(quire_set_metadata(sel, &meta));
  OK(quire_metadata_json(sel, &json));
  CHECK(json.len == 17 && contains(&json, "{\"title\":\"Smoke\"}"));
  quire_buffer_free(&json);
  double rect[4] = {10, 10, 100, 40};
  QuireTarget to;
  memset(&to, 0, sizeof to);
  to.kind = QUIRE_TARGET_URI;
  to.uri = "https://example.com/";
  uint32_t link = 0;
  OK(quire_add_link(sel, 1, rect, &to, &link));
  CHECK(link > 0);
  OK(quire_links_json(sel, 1, &json));
  CHECK(contains(&json, "\"uri\":\"https://example.com/\""));
  quire_buffer_free(&json);
  QuirePageLabelRange labels[] = {{1, 'r', NULL, 0}, {3, 'D', "P-", 1}};
  OK(quire_set_page_labels(sel, labels, 2));
  OK(quire_page_label(sel, 4, &json));
  CHECK(json.len == 3 && memcmp(json.data, "P-2", 3) == 0);
  quire_buffer_free(&json);
  const unsigned char note[] = "hello";
  QuireAttachOptions ao = {"A note", "text/plain", NULL, NULL};
  OK(quire_add_attachment(sel, "note.txt", note, 5, &ao));
  OK(quire_attachment_data(sel, "note.txt", 0, 0, &json));
  CHECK(json.len == 5 && memcmp(json.data, "hello", 5) == 0);
  quire_buffer_free(&json);

  /* Layers (D283): this file has none, so no id is one. */
  OK(quire_layers_json(sel, &json));
  CHECK(json.len == 2 && memcmp(json.data, "[]", 2) == 0);
  quire_buffer_free(&json);
  const uint32_t layer_ids[] = {1};
  const bool layer_shown[] = {false};
  OK(quire_set_render_layers(sel, NULL, NULL, 0));
  OK(quire_set_default_layers(sel, NULL, NULL, 0));
  CHECK(quire_set_render_layers(sel, layer_ids, layer_shown, 1) == QUIRE_STATUS_INVALID_ARGUMENT);
  CHECK(quire_set_default_layers(sel, layer_ids, NULL, 1) == QUIRE_STATUS_INVALID_ARGUMENT);

  /* Text as HTML and JSON, search, JPEG. */
  QuireTextOptions to2;
  quire_text_options_init(&to2);
  CHECK(to2.struct_size == sizeof to2 && to2.dedupe && to2.reading_order);
  to2.format = QUIRE_TEXT_HTML;
  OK(quire_page_text_with(doc, 2, &to2, &json));
  CHECK(json.len > 0 && json.data[0] == '<' && contains(&json, "Page 2"));
  quire_buffer_free(&json);
  OK(quire_page_text_json(doc, 2, NULL, false, &json));
  CHECK(contains(&json, "\"text\":\"Page 2\""));
  quire_buffer_free(&json);
  OK(quire_search(doc, "page", 0, false, &json));
  CHECK(contains(&json, "{\"page\":3,\"quads\":[["));
  quire_buffer_free(&json);
  /* Tables and Markdown (D296). */
  QuireTableOptions tab;
  quire_table_options_init(&tab);
  CHECK(tab.struct_size == sizeof tab && tab.dedupe && !tab.borderless);
  OK(quire_page_tables_json(doc, 2, &tab, &json));
  CHECK(json.len == 2 && contains(&json, "[]"));
  quire_buffer_free(&json);
  QuireMarkdownOptions mdo;
  quire_markdown_options_init(&mdo);
  CHECK(mdo.struct_size == sizeof mdo && mdo.reading_order && mdo.tables);
  OK(quire_page_markdown(doc, 2, &mdo, &json));
  CHECK(contains(&json, "Page 2"));
  quire_buffer_free(&json);
  QuireSearchOptions search;
  quire_search_options_init(&search);
  CHECK(search.struct_size == sizeof search && !search.pattern && !search.ignore_accents);
  search.pattern = true;
  search.multi_line = true;
  OK(quire_search_with(doc, "^page \\d$", 0, &search, &json));
  CHECK(contains(&json, "{\"page\":3,\"quads\":[["));
  quire_buffer_free(&json);
  search.pattern = false;
  CHECK(quire_search_with(doc, "page", 0, &search, &json) == QUIRE_STATUS_INVALID_ARGUMENT);
  search.multi_line = false;
  search.ignore_accents = true;
  OK(quire_search_with(doc, "p\xc3\xa1ge", 0, &search, &json));
  CHECK(contains(&json, "{\"page\":3,\"quads\":[["));
  quire_buffer_free(&json);
  /* Word documents (D315). */
  QuireDocxOptions docx;
  quire_docx_options_init(&docx);
  CHECK(docx.struct_size == sizeof docx && docx.mode == QUIRE_DOCX_AUTO && docx.page_breaks &&
        docx.headers && docx.picture_dpi == 200 && docx.pages == NULL);
  const uint32_t docx_pages[] = {2, 1};
  docx.pages = docx_pages;
  docx.page_count = 2;
  docx.mode = QUIRE_DOCX_FLOW;
  QuireBuffer word = {NULL, 0}, word_warnings = {NULL, 0};
  OK(quire_to_docx(doc, &docx, &word, &word_warnings));
  CHECK(word.len > 4 && memcmp(word.data, "PK\3\4", 4) == 0);
  CHECK(word_warnings.len == 2 && contains(&word_warnings, "[]"));
  quire_buffer_free(&word);
  quire_buffer_free(&word_warnings);
  docx.mode = 9;
  CHECK(quire_to_docx(doc, &docx, &word, NULL) == QUIRE_STATUS_INVALID_ARGUMENT);
  CHECK(word.data == NULL && word.len == 0);
  QuireBuffer jpeg = {NULL, 0};
  OK(quire_render_page_jpeg(doc, 1, NULL, 80, &jpeg));
  CHECK(jpeg.len > 4 && jpeg.data[0] == 0xFF && jpeg.data[1] == 0xD8);
  quire_buffer_free(&jpeg);
  quire_free(sel);

  /* Slice 3 (D156): forms, annotations, redaction, encryption, target. */
  QuireDoc *f3 = open_file(dir, "classic.pdf");
  QuireNewField nf;
  memset(&nf, 0, sizeof nf);
  nf.name = "who";
  nf.rect[0] = 50; nf.rect[1] = 50; nf.rect[2] = 250; nf.rect[3] = 70;
  OK(quire_add_field(f3, 1, &nf));
  memset(&nf, 0, sizeof nf);
  nf.kind = QUIRE_FIELD_CHECKBOX;
  nf.name = "ok";
  nf.rect[0] = 50; nf.rect[1] = 80; nf.rect[2] = 64; nf.rect[3] = 94;
  OK(quire_add_field(f3, 1, &nf));
  OK(quire_set_field_text(f3, "who", "Grace"));
  OK(quire_set_field_checked(f3, "ok", true));
  OK(quire_fields_json(f3, &json));
  CHECK(contains(&json, "\"name\":\"who\",\"kind\":\"text\",\"value\":[\"Grace\"]"));
  quire_buffer_free(&json);
  CHECK(quire_set_field_text(f3, "nobody", "x") == QUIRE_STATUS_INVALID_ARGUMENT);
  uint32_t reset = 0;
  const char *ok_only[] = {"ok"};
  OK(quire_reset_fields(f3, ok_only, 1, &reset));
  CHECK(reset == 1);

  double quad_rect[4] = {72, 700, 200, 712};
  QuireAnnotation an;
  memset(&an, 0, sizeof an);
  an.kind = QUIRE_ANNOT_HIGHLIGHT;
  an.rects = quad_rect;
  an.rect_count = 1;
  an.contents = "see here";
  uint32_t annot = 0;
  OK(quire_add_annotation(f3, 1, &an, false, &annot));
  CHECK(annot > 0);
  memset(&an, 0, sizeof an);
  an.kind = QUIRE_ANNOT_FREETEXT;
  an.rect[0] = 300; an.rect[1] = 500; an.rect[2] = 450; an.rect[3] = 540;
  an.text = "Note";
  an.has_color = true;
  an.color[2] = 1;
  uint32_t ft = 0;
  OK(quire_add_annotation(f3, 1, &an, false, &ft));
  an.font_size = 18;
  OK(quire_update_annotation(f3, 1, ft, &an));
  OK(quire_set_annotation_text(f3, 1, annot, NULL, "Grace", "D:20261204120000Z"));
  OK(quire_annotations_json(f3, 1, &json));
  CHECK(contains(&json, "\"type\":\"highlight\""));
  CHECK(contains(&json, "\"author\":\"Grace\""));
  CHECK(contains(&json, "\"fontSize\":18,\"type\":\"freetext\",\"color\":[0,0,1]"));
  quire_buffer_free(&json);
  OK(quire_delete_annotation(f3, 1, annot));

  QuireBuffer report = {NULL, 0};
  OK(quire_flatten(f3, NULL, 0, QUIRE_FLATTEN_ALL_ANNOTATIONS, NULL, 0, &report));
  CHECK(contains(&report, "{\"drawn\":2,\"removed\":0,\"annotations\":{\"drawn\":1,"));
  quire_buffer_free(&report);
  CHECK(text_is(f3, 2, "Page 2"));

  /* Stamps, pop-ups, replies, attachments, line endings and callouts (D186). */
  memset(&an, 0, sizeof an);
  an.kind = QUIRE_ANNOT_STAMP;
  an.name = "Approved";
  an.rect[0] = 72; an.rect[1] = 600; an.rect[2] = 222; an.rect[3] = 630;
  uint32_t stamp = 0;
  OK(quire_add_annotation(f3, 1, &an, false, &stamp));
  an.name = "Nope";
  CHECK(quire_add_annotation(f3, 1, &an, false, NULL) == QUIRE_STATUS_INVALID_ARGUMENT);

  memset(&an, 0, sizeof an);
  an.kind = QUIRE_ANNOT_NOTE;
  double at[2] = {300, 300};
  an.points = at;
  an.point_count = 1;
  an.contents = "look";
  uint32_t sticky = 0;
  OK(quire_add_annotation(f3, 1, &an, false, &sticky));
  memset(&an, 0, sizeof an);
  an.kind = QUIRE_ANNOT_POPUP;
  an.parent = sticky;
  an.rect[0] = 320; an.rect[1] = 200; an.rect[2] = 450; an.rect[3] = 290;
  an.flags = QUIRE_ANNOT_FLAG_OPEN;
  OK(quire_add_annotation(f3, 1, &an, false, NULL));
  CHECK(quire_add_annotation(f3, 1, &an, false, NULL) == QUIRE_STATUS_INVALID_ARGUMENT); /* one pop-up */
  memset(&an, 0, sizeof an);
  an.kind = QUIRE_ANNOT_REPLY;
  an.parent = sticky;
  an.contents = "agreed";
  OK(quire_add_annotation(f3, 1, &an, false, NULL));
  CHECK(quire_add_annotation(f3, 1, &an, true, NULL) == QUIRE_STATUS_INVALID_ARGUMENT); /* not in content */

  memset(&an, 0, sizeof an);
  an.kind = QUIRE_ANNOT_ATTACHMENT;
  double clip_at[2] = {72, 500};
  an.points = clip_at;
  an.point_count = 1;
  an.text = "hi.txt";
  an.name = "Paperclip";
  an.mime = "text/plain";
  an.data = (const uint8_t *)"hello";
  an.data_len = 5;
  OK(quire_add_annotation(f3, 1, &an, false, NULL));

  memset(&an, 0, sizeof an);
  an.kind = QUIRE_ANNOT_LINE;
  double ends[4] = {72, 400, 272, 420};
  an.points = ends;
  an.point_count = 2;
  an.line_ends[0] = QUIRE_LINE_END_NONE;
  an.line_ends[1] = QUIRE_LINE_END_CLOSED_ARROW;
  OK(quire_add_annotation(f3, 1, &an, false, NULL));

  memset(&an, 0, sizeof an);
  an.kind = QUIRE_ANNOT_FREETEXT;
  double callout[4] = {350, 350, 400, 400};
  an.points = callout;
  an.point_count = 2;
  an.rect[0] = 400; an.rect[1] = 390; an.rect[2] = 500; an.rect[3] = 410;
  an.text = "Here";
  an.line_ends[0] = QUIRE_LINE_END_OPEN_ARROW;
  OK(quire_add_annotation(f3, 1, &an, false, NULL));

  OK(quire_annotations_json(f3, 1, &json));
  CHECK(contains(&json, "\"type\":\"stamp\""));
  CHECK(contains(&json, "\"name\":\"Approved\""));
  CHECK(contains(&json, "\"replyTo\":"));
  CHECK(contains(&json, "\"subtype\":\"Popup\""));
  CHECK(contains(&json, "\"lineEnds\":[\"None\",\"ClosedArrow\"]"));
  CHECK(contains(&json, "\"callout\":[[350,350],[400,400]]"));
  quire_buffer_free(&json);
  OK(quire_delete_annotation(f3, 1, sticky)); /* with its pop-up and reply */
  OK(quire_annotations_json(f3, 1, &json));
  CHECK(!contains(&json, "\"subtype\":\"Popup\""));
  CHECK(!contains(&json, "\"replyTo\":"));
  quire_buffer_free(&json);
  (void)stamp;

  /* Squiggly underline and a dashed border (D301). */
  memset(&an, 0, sizeof an);
  an.kind = QUIRE_ANNOT_SQUIGGLY;
  an.rects = quad_rect;
  an.rect_count = 1;
  OK(quire_add_annotation(f3, 1, &an, false, NULL));
  memset(&an, 0, sizeof an);
  an.kind = QUIRE_ANNOT_SQUARE;
  an.rect[0] = 20; an.rect[1] = 20; an.rect[2] = 80; an.rect[3] = 60;
  double dash[2] = {6, 3};
  uint32_t dashed = 0;
  OK(quire_add_annotation_with_dash(f3, 1, &an, dash, 2, false, &dashed));
  CHECK(dashed > 0);
  OK(quire_annotations_json(f3, 1, &json));
  CHECK(contains(&json, "\"type\":\"squiggly\""));
  CHECK(contains(&json, "\"dash\":[6,3]"));
  quire_buffer_free(&json);
  OK(quire_update_annotation_with_dash(f3, 1, dashed, &an, NULL, 0));
  OK(quire_annotations_json(f3, 1, &json));
  CHECK(!contains(&json, "\"dash\""));
  quire_buffer_free(&json);

  double everything[4] = {0, 0, 10000, 10000};
  double red[3] = {1, 0, 0};
  OK(quire_redact(f3, 2, everything, 1, red, false, &report));
  CHECK(contains(&report, "\"text\":{\"glyphs\":"));
  quire_buffer_free(&report);
  CHECK(text_is(f3, 2, ""));

  QuireEncryptOptions eo;
  quire_encrypt_options_init(&eo);
  CHECK(eo.struct_size == sizeof eo && eo.print && eo.method == QUIRE_ENCRYPT_AES_256);
  eo.user_password = "pässword";
  eo.copy = false;
  QuireSaveOptions eso;
  quire_save_options_init(&eso);
  eso.encrypt = &eo;
  eso.trim_vectors = true;
  QuireBuffer locked = {NULL, 0};
  OK(quire_save(f3, &eso, &locked));
  QuireDoc *opened = NULL;
  CHECK(quire_open(locked.data, locked.len, NULL, &opened) == QUIRE_STATUS_PASSWORD);
  OK(quire_open(locked.data, locked.len, "pässword", &opened));
  CHECK(text_is(opened, 3, "Page 3"));
  quire_free(opened);
  quire_buffer_free(&locked);

  QuireTargetResult tr;
  OK(quire_save_to_target(f3, 1000000, false, NULL, &locked, &tr));
  CHECK(tr.fit && tr.step == 0 && tr.tries == 1 && locked.len <= 1000000);
  quire_buffer_free(&locked);
  CHECK(quire_save_to_target(f3, 0, false, NULL, &locked, &tr) == QUIRE_STATUS_INVALID_ARGUMENT);
  CHECK(locked.data == NULL && !tr.fit);
  OK(quire_target_ladder_json(&json));
  CHECK(contains(&json, "\"trimVectors\":"));
  quire_buffer_free(&json);
  quire_free(f3);

  /* Errors: a status, a code and a message; outputs cleared. */
  QuireDoc *none = doc;
  const unsigned char junk[] = "not a pdf";
  CHECK(quire_open(junk, sizeof junk - 1, NULL, &none) != QUIRE_STATUS_OK);
  CHECK(none == NULL);
  CHECK(quire_last_error_code() != NULL && quire_last_error_message() != NULL);
  CHECK(quire_page_count(NULL, &pages) == QUIRE_STATUS_INVALID_ARGUMENT);
  CHECK(strcmp(quire_last_error_code(), "invalid-argument") == 0);
  CHECK(pages == 0);
  CHECK(quire_rotate_pages(doc, first, 1, 45) == QUIRE_STATUS_INVALID_ARGUMENT);
  ro.format = 42;
  CHECK(quire_render_page(doc, 1, &ro, &pm) == QUIRE_STATUS_INVALID_ARGUMENT);
  CHECK(pm.pixels.data == NULL);

  size_t len;
  unsigned char *enc = read_file(dir, "encrypted-aes256-r5.pdf", &len);
  CHECK(quire_open(enc, len, "wrong", &none) == QUIRE_STATUS_PASSWORD);
  OK(quire_open(enc, len, "user", &none));
  free(enc);

  /* Undo and redo (D297). */
  QuireDoc *u = open_file(dir, "classic.pdf");
  bool done = true;
  size_t undo = 9, redo = 9;
  uint32_t one[1] = {1};
  OK(quire_undo(u, &done));
  CHECK(!done);
  OK(quire_enable_undo(u, 10));
  OK(quire_delete_pages(u, one, 1));
  OK(quire_begin_edit(u));
  OK(quire_rotate_pages(u, one, 1, 90));
  OK(quire_delete_pages(u, one, 1));
  CHECK(quire_undo(u, &done) == QUIRE_STATUS_INVALID_ARGUMENT);
  OK(quire_end_edit(u, true));
  OK(quire_undo_steps(u, &undo, &redo));
  CHECK(undo == 2 && redo == 0);
  OK(quire_undo(u, &done));
  CHECK(done);
  OK(quire_undo(u, &done));
  OK(quire_page_count(u, &pages));
  CHECK(pages == 3);
  CHECK(text_is(u, 1, "Page 1"));
  OK(quire_redo(u, &done));
  CHECK(done);
  OK(quire_page_count(u, &pages));
  CHECK(pages == 2);
  quire_free(u);

  quire_free(none);
  quire_free(merged);
  quire_free(broken);
  quire_free(again);
  quire_free(doc);
  quire_free(NULL);
  extract(argv[1]);

  if (failures) {
    fprintf(stderr, "%d check(s) failed\n", failures);
    return 1;
  }
  printf("ok\n");
  return 0;
}
