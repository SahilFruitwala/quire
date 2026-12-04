/* C smoke test for the Quire C ABI (#145, D148): the header compiles as
 * C99 with every warning on, and the library links and works from C.
 *
 *   scripts/ffi-test.sh
 *
 * argv[1] is tests/corpus/generated. */

#include "quire.h"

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
  quire_buffer_free(&pm.pixels);
  QuireBuffer png = {NULL, 0};
  OK(quire_render_page_png(again, 1, NULL, &png));
  CHECK(png.len > 8 && memcmp(png.data, "\x89PNG", 4) == 0);
  quire_buffer_free(&png);

  /* Vector output: SVG, and the pages redrawn as a new PDF. */
  QuireBuffer svg = {NULL, 0};
  OK(quire_render_page_svg(again, 1, true, 0, &svg));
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

  quire_free(none);
  quire_free(merged);
  quire_free(broken);
  quire_free(again);
  quire_free(doc);
  quire_free(NULL);

  if (failures) {
    fprintf(stderr, "%d check(s) failed\n", failures);
    return 1;
  }
  printf("ok\n");
  return 0;
}
