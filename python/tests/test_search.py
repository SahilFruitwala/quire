"""Search with a regular expression or ignoring accents (``quire/_search.py``).
The cases of ``crates/wasm/test/search.test.mjs``."""

from __future__ import annotations

import ctypes
import re
from pathlib import Path

import pytest

import quire
from quire import _lib

FIXTURES = Path(__file__).resolve().parents[2] / "tests" / "corpus" / "generated"


def build(*pages: list) -> quire.Document:
    """A document with one page per list of lines, in 12pt Helvetica (WinAnsi),
    14pt apart. A "" leaves a gap that starts a new block; ``{"u": text}`` is a
    line whose text is given as /ActualText."""

    def line(i: int, text: str | dict) -> str:
        at = f"1 0 0 1 50 {750 - 14 * i} Tm"
        if isinstance(text, str):
            escaped = re.sub(r"[\\()]", r"\\\g<0>", text)
            return f"{at} ({escaped}) Tj" if text else ""
        u = text["u"]
        return f"{at} /Span <</ActualText <FEFF{u.encode('utf-16-be').hex()}>>> BDC ({'x' * len(u)}) Tj EMC"

    bodies = [
        "<</Type /Catalog /Pages 2 0 R>>",
        f"<</Type /Pages /Kids [{' '.join(f'{4 + 2 * i} 0 R' for i in range(len(pages)))}] /Count {len(pages)}>>",
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>",
    ]
    for i, lines in enumerate(pages):
        content = "BT /F 12 Tf " + "\n".join(line(n, x) for n, x in enumerate(lines)) + " ET"
        bodies.append(f"<</Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources <</Font <</F 3 0 R>>>> /Contents {5 + 2 * i} 0 R>>")
        bodies.append(f"<</Length {len(content)}>>\nstream\n{content}\nendstream")
    return _open(bodies)


def _open(bodies: list) -> quire.Document:
    """A document of these objects, the first its catalog."""
    out = b"%PDF-1.7\n"
    offsets = []
    for i, body in enumerate(bodies):
        offsets.append(len(out))
        out += f"{i + 1} 0 obj\n{body}\nendobj\n".encode("latin-1")
    xref = len(out)
    out += f"xref\n0 {len(bodies) + 1}\n0000000000 65535 f \n".encode()
    out += b"".join(f"{o:010} 00000 n \n".encode() for o in offsets)
    out += f"trailer\n<</Size {len(bodies) + 1} /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n".encode()
    return quire.open(out)


def same_hit(a: dict, b: dict) -> bool:
    return (
        a["page"] == b["page"]
        and len(a["quads"]) == len(b["quads"])
        and all(q == pytest.approx(r, abs=0.001) for q, r in zip(a["quads"], b["quads"]))
    )


def assert_same(got: list, want: list, what: object = "") -> None:
    assert len(got) == len(want) and all(map(same_hit, got, want)), (what, got, want)


def count(doc: quire.Document, query: str | re.Pattern, **kwargs) -> int:
    return len(doc.search(query, **kwargs))


def invalid(doc: quire.Document, query: object, **kwargs) -> None:
    with pytest.raises(quire.QuireError) as e:
        doc.search(query, **kwargs)
    assert e.value.code == "invalid-argument", (query, kwargs)


def test_pattern_sees_line_breaks_as_spaces_or_lines():
    with build(["Total due", "amount 42", "", "Next block"]) as doc:
        [hit] = doc.search(re.compile(r"due amount \d+"))
        assert len(hit["quads"]) == 2
        assert_same([{"page": 1, "quads": hit["quads"][:1]}], doc.search("due"))
        assert_same([{"page": 1, "quads": hit["quads"][1:]}], doc.search("amount 42"))
        for source, plain, multiline in (
            (r"42 Next", 1, 0),
            (r"^amount", 0, 1),
            (r"due$", 0, 1),
            (r"\ATotal[\s\S]*block\Z", 1, 1),
            (r"due amount", 1, 0),
            (r"due\namount", 0, 1),
        ):
            assert count(doc, re.compile(source)) == plain, source
            assert count(doc, re.compile(source, re.M)) == multiline, source


def test_hyphenated_words_are_joined():
    with build(["an exam-", "ple, call 555-", "1234 now"]) as doc:
        [word] = doc.search(re.compile("example"))
        assert len(word["quads"]) == 2
        plain = doc.search("example")
        assert_same([word], plain)
        assert_same(doc.search("example", ignore_accents=True), plain)
        assert_same(doc.search("exam-ple", ignore_accents=True), doc.search("exam-ple"))
        # A digit's hyphen is no broken word: it stays, without the line break.
        assert doc.search(re.compile(r"555-\d{4}")) == doc.search(re.compile("555-\n1234", re.M))
        assert len(doc.search(re.compile("555-1234"))[0]["quads"]) == 2
    # One that stands alone is a dash: the break is a space.
    with build(["cats -", "dogs"]) as doc:
        assert count(doc, re.compile("cats - dogs")) == 1


def test_case_and_empty_matches():
    with build(["Page one, page two", "ab xx cd"]) as doc:
        assert count(doc, re.compile("page")) == 1
        assert count(doc, re.compile("page", re.I)) == 2
        assert count(doc, re.compile("x*")) == 1
        assert count(doc, re.compile("")) == 0
        assert count(doc, re.compile("^|$", re.M)) == 0
        assert count(doc, re.compile(r"\s+")) == 0
        assert count(doc, "  ", ignore_accents=True) == 0


def test_bad_queries_and_options():
    with build(["text"]) as doc:
        invalid(doc, re.compile("a"), case_sensitive=True)
        invalid(doc, re.compile(b"a"))
        for query in (1, None, b"a", ["a"]):
            invalid(doc, query)
            invalid(doc, query, ignore_accents=True)
        for value in (1, None, "yes"):
            invalid(doc, "a", ignore_accents=value)
        for page in (0, 2):
            invalid(doc, re.compile("a"), page=page)
            invalid(doc, "", page=page, ignore_accents=True)


def test_ignore_accents():
    with build(["Café cafe CAFÉ", {"u": "cafe\u0301 and \u00c5ngstr\u00f6m"}, "an exam-", "ple"]) as doc:
        all_ = {"ignore_accents": True}
        for query in ("cafe", "café", "cafe\u0301", "CAFÉ", re.compile("cafe", re.I), re.compile("café", re.I)):
            assert count(doc, query, **all_) == 4, query
        assert count(doc, re.compile(r"caf\u00e9", re.I), **all_) == 0  # an escape is left as written
        assert count(doc, "cafe", case_sensitive=True, **all_) == 2
        assert count(doc, "Cafe", case_sensitive=True, **all_) == 1
        assert count(doc, re.compile("cafe"), **all_) == 2
        for query in ("angstrom", "example", "exam-ple", re.compile("example")):
            assert count(doc, query, **all_) == 1, query
        assert_same(doc.search("café", **all_)[:1], doc.search("café")[:1])
        assert_same(doc.search("example", **all_), doc.search("example"))


def test_letters_that_are_not_accented_stay_distinct():
    with build(["Søren", {"u": "\uac00\ub098 \u304b\u304c \u0915\u093f\u0924\u093e\u092c \u0142\u0111"}]) as doc:
        for query, n in (
            ("soren", 0),
            ("søren", 1),
            ("ld", 0),
            ("\uac00", 1),
            ("\u1100", 0),
            ("\u304b", 1),
            ("\u304c", 1),
            ("\u0915\u093f\u0924\u093e\u092c", 1),
            ("\u0915\u0924\u092c", 0),
        ):
            assert count(doc, query, ignore_accents=True) == n, query


def test_astral_characters_and_one_page():
    with build(["nothing here"], [{"u": "\U0001d49c\U0001d49c zz café"}]) as doc:
        plain = doc.search("zz")
        assert len(plain) == 1
        for query, kwargs in (("zz", {"ignore_accents": True}), (re.compile("zz"), {})):
            assert_same(doc.search(query, **kwargs), plain)
            assert_same(doc.search(query, page=2, **kwargs), plain)
            assert doc.search(query, page=1, **kwargs) == []
        assert_same(doc.search(re.compile("\U0001d49c+")), doc.search("\U0001d49c\U0001d49c"))


def test_string_search_follows_plain_search_rules():
    # Lines of hyphens, spaces and short words, so the line-end rules meet.
    seed = 1

    def pick(values):
        nonlocal seed
        seed = seed * 48271 % 2147483647
        return values[seed % len(values)]

    def word():
        return "".join(pick(["a", "b", "ab", "A", "-", " ", "  ", "\xad"]) for _ in range(pick([1, 2, 3, 4])))

    pages = [
        [pick([word(), f"{word()}-", f"{word()}\xad", f"a {word()}", ""]) for _ in range(6)] for _ in range(40)
    ]
    queries = ["a", "ab", "a b", "a-b", "a -b", "a- b", "ab-", "-a", "-", "--", "b a", "aa", "a\xadb"]
    with build(*pages) as doc:
        for query in queries + [word() for _ in range(60)]:
            for case_sensitive in (False, True):
                got = doc.search(query, ignore_accents=True, case_sensitive=case_sensitive)
                assert_same(got, doc.search(query, case_sensitive=case_sensitive), query)


def test_many_line_end_hyphens():
    with build(["a-", *["-"] * 50, "c", "", "a-", "-b c"]) as doc:
        assert count(doc, "a---------c", ignore_accents=True) == 1
        assert count(doc, "a---------d", ignore_accents=True) == 0
        for query in ("a-b", "a--b", "a-b c", "a---------c"):
            assert_same(doc.search(query, ignore_accents=True), doc.search(query), query)


def test_corpus_ignoring_accents_finds_all_that_plain_search_does():
    files = found = 0
    for path in sorted(FIXTURES.glob("*.pdf")):
        try:
            doc = quire.open(path)
        except quire.QuireError as e:
            assert e.code == "password", path.name
            continue
        with doc:
            files += 1
            for page in range(1, doc.page_count + 1):
                text = doc.text(page)
                words = [w for w in text.split() if re.fullmatch("[ -~]+", w)][:8]
                for query in ("e", "a", "the ", "Page 2", *words, " ".join(words)):
                    plain = doc.search(query, page=page)
                    got = doc.search(query, page=page, ignore_accents=True)
                    found += len(plain)
                    if text.isascii():
                        assert_same(got, plain, (path.name, query))
                    else:
                        assert all(any(same_hit(g, h) for g in got) for h in plain), (path.name, query)
    assert files > 15 and found > 100, (files, found)


def test_pattern_keeps_its_meaning_when_its_accents_go():
    def n(line: str, pattern: str) -> int:
        with build([{"u": line}]) as doc:
            return count(doc, re.compile(pattern), ignore_accents=True)

    assert n("Émith Bmith", "[À-Ö]mith") == 1
    assert n("Zoë Jones", "[A-Za-zÀ-ÖØ-öø-ÿ]+ Jones") == 1
    assert n("é-z o", "[à-ö-]-z") == 1
    assert n("]e", "[]é]{2}") == 1
    assert n("caf and cafe", "cafe\u0301?") == 1
    assert n("x-y - z", "[\u0300-\u036f]") == 0
    assert n("a ≠ b", "a = b") == 0


def search_with(doc: quire.Document, query: str, **options) -> list:
    """The C library's own search (``quire_search_with``), which ``search``
    doesn't use for these: the two must agree."""
    o = _lib.SearchOptions()
    _lib.lib.quire_search_options_init(ctypes.byref(o))
    for name, value in options.items():
        setattr(o, name, value)
    return doc._json(_lib.lib.quire_search_with, query.encode(), 0, ctypes.byref(o))


def test_c_search_agrees_with_search():
    with build(["Caf\xe9 total: 42 and an exam-", "ple, call 555-", "1234 now"], ["cafe 7 date"]) as doc:
        for source, multi_line, ignore_accents in (
            (r"\d+", False, False),
            (r"total|date", False, False),
            (r"555-\d{4}", False, False),
            (r"^\w+", True, False),
            (r"[\xc0-\xd6]+|caf\xe9 ", False, False),
            ("c[\xc0-\xd6]f|caf\xe9 ", False, True),
            ("example|cafe", False, True),
        ):
            flags = re.IGNORECASE | (re.MULTILINE if multi_line else 0)
            want = doc.search(re.compile(source, flags), ignore_accents=ignore_accents)
            got = search_with(doc, source, pattern=True, multi_line=multi_line, ignore_accents=ignore_accents)
            assert want, source
            assert_same(got, want, source)
        for query in ("cafe", "EXAMPLE", "exam-ple, call", "555-1234"):
            want = doc.search(query, ignore_accents=True)
            assert want, query
            assert_same(search_with(doc, query, ignore_accents=True), want, query)


def test_rare_scripts_keep_their_quads():
    with build([{"u": "ab \U00010330\U00010331 cd x\U00010000y"}]) as doc:
        for q in ["\U00010330\U00010331", "\U00010330\U00010331 cd", "x\U00010000"]:
            assert_same(doc.search(q, ignore_accents=True), doc.search(q), q)
            assert count(doc, q) == 1


def hebrew(content: str) -> quire.Document:
    """A one-page document drawing ``content``, in a font whose codes A to E
    are shin, lamed, vav, final mem and the point qamats. Other codes are
    ASCII."""
    cmap = (
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n"
        "1 begincodespacerange <00> <FF> endcodespacerange\n"
        "5 beginbfchar\n<41> <05E9>\n<42> <05DC>\n<43> <05D5>\n<44> <05DD>\n<45> <05B8>\n"
        "endbfchar endcmap end end"
    )
    return _open([
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1>>",
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Resources <</Font <</F 4 0 R>>>> /Contents 6 0 R>>",
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 5 0 R>>",
        f"<</Length {len(cmap)}>>\nstream\n{cmap}\nendstream",
        f"<</Length {len(content)}>>\nstream\n{content}\nendstream",
    ])


def line_chars(doc: quire.Document) -> list:
    line = doc.text_page(1, chars=True)["blocks"][0]["lines"][0]
    return [c for span in line["spans"] for c in span["chars"]]


def span(back: dict, front: dict) -> list:
    """The quad from where ``back``'s starts to where ``front``'s ends."""
    s, e = back["quad"], front["quad"]
    return [s[0], s[1], *e[2:6], s[6], s[7]]


def agreed(doc: quire.Document, query: str) -> list:
    """``query``'s quads, the same from a string, a pattern and ignoring accents."""
    hits = doc.search(query)
    assert_same(doc.search(re.compile(query)), hits, query)
    assert_same(doc.search(query, ignore_accents=True), hits, query)
    return hits


WORD = "\u05e9\u05dc\u05d5\u05dd"


# Level, and then turned a quarter.
@pytest.mark.parametrize("at", ["20 150 Td", "0 1 -1 0 100 50 Tm"])
def test_right_to_left_quads_cover_their_letters(at):
    # Drawn last letter first.
    with hebrew(f"BT /F 10 Tf {at} (DCBA) Tj ET") as doc:
        c = line_chars(doc)  # in reading order, so c[3] is drawn first
        assert_same(agreed(doc, WORD), [{"page": 1, "quads": [span(c[3], c[0])]}])
        assert_same(agreed(doc, "\u05dc\u05d5"), [{"page": 1, "quads": [span(c[2], c[1])]}])


def test_match_across_directions_has_a_quad_for_each_part():
    # "latinword", then two Hebrew words, the second in reading order first.
    with hebrew("BT /F 10 Tf 20 150 Td (latinword BA DC) Tj ET") as doc:
        c = line_chars(doc)
        assert "".join(x["c"] for x in c) == "latinword \u05d5\u05dd \u05e9\u05dc"
        quads = [span(c[0], c[9]), span(c[11], c[10])]
        assert_same(agreed(doc, "latinword \u05d5\u05dd"), [{"page": 1, "quads": quads}])
        assert_same(agreed(doc, "\u05d5\u05dd \u05e9\u05dc"), [{"page": 1, "quads": [span(c[14], c[10])]}])


def test_point_on_the_last_letter_does_not_split_its_quad():
    # Wider than the letter and starting before it, so its centre is right of
    # the letter's.
    with hebrew("BT /F 10 Tf 160 Tz 1 0 0 1 19 150 Tm (E) Tj 100 Tz 1 0 0 1 20 150 Tm (DCBA) Tj ET") as doc:
        c = line_chars(doc)
        assert c[4]["c"] == "\u05b8"
        assert_same(agreed(doc, WORD), [{"page": 1, "quads": [span(c[3], c[0])]}])
