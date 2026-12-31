"""Search with a regular expression or ignoring accents, over the page's text.

``crates/wasm/js/search.js`` in Python: the two must behave alike, and a
string follows the rules of the engine's plain search.
"""

from __future__ import annotations

import functools
import re
import unicodedata
from typing import Any, Callable

# Rust's ``char::is_whitespace`` (``\s`` also has U+001C to U+001F).
_INLINE = r"\t\x0b-\r \x85\xa0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000"
_SPACE = r"\n" + _INLINE
# Accents of Latin, Greek and Cyrillic, Hebrew points and Arabic vowel marks.
# Not every mark: Indic and Thai vowel signs are marks too. Nor U+0338, which
# turns ``=`` into ``≠``.
_MARKS = (
    r"\u0300-\u0337\u0339-\u036f\u0483-\u0487\u0591-\u05bd\u05bf\u05c1\u05c2\u05c4\u05c5\u05c7\u0610-\u061a\u064b-\u065f"
    r"\u0670\u06d6-\u06dc\u06df-\u06e4\u06e7\u06e8\u06ea-\u06ed\u1ab0-\u1aff\u1dc0-\u1dff\u20d0-\u20f0\ufe20-\ufe2f"
)

_ALL_MARKS = re.compile(f"[{_MARKS}]")
_NOT_ASCII = re.compile(r"[^\x00-\x7f]")
_SPACES = re.compile(f"[{_SPACE}]+")
# Whitespace to collapse; a lone mark inside it folds to nothing anyway.
_SPACES_OR_NOT_ASCII = re.compile(rf"[{_SPACE}][{_SPACE}{_MARKS}]*|[^\x00-\x7f]")
_STARTS_SPACE = re.compile(f"[{_SPACE}]")
_NOT_SPACE = re.compile(f"[^{_SPACE}]")

# A hyphen ending a line inside a block, with its line break. A string's page
# text has each as one ``_SOFT``, a lone surrogate: no page text holds one.
_HYPHENS = "-\xad\u2010"
_SOFT = "\ud800"
_AFTER_CHARACTER = re.compile(f"[^{_SPACE}][{_HYPHENS}]$")
_SOFT_OR_NOT_ASCII = re.compile(rf"[-\xad\u2010][{_INLINE}]*\n(?!\n)|[^\x00-\x7f]")

# ``prepare(text, origin=None)``: the text to search. ``origin``, a list, gets
# for each character of it the index in ``text`` it came from.
Prepare = Callable[..., str]


@functools.lru_cache(maxsize=None)
def _unaccent(c: str) -> str:
    """``c`` without its accents; unchanged when it has none."""
    d = unicodedata.normalize("NFD", c)
    bare = _ALL_MARKS.sub("", d)
    return c if bare == d else unicodedata.normalize("NFC", bare)


# A pattern's source: a range (or what looks like one), an escape, a class's
# start (a ``]`` right after it is a character) or end, or a character that
# isn't ASCII.
_ESCAPE = r"\\(?:u[\da-fA-F]{4}|U[\da-fA-F]{8}|x[\da-fA-F]{2}|N\{[^}]*\}|[\s\S])"
_SOURCE = re.compile(rf"({_ESCAPE}|[^\\\[\]])-({_ESCAPE}|[^\\\]])|{_ESCAPE}|\[\^?\]?|\]|[^\x00-\x7f]")
# Above this, only a few compatibility characters have an accent.
_LAST_ACCENTED = 0x1FFF


def _unaccented_range(a: str, b: str) -> str:
    """What the accented characters from ``a`` to ``b`` are without accents."""
    chars = map(chr, range(max(ord(a), 0x80), min(ord(b), _LAST_ACCENTED) + 1))
    return "".join(dict.fromkeys(_unaccent(c) for c in chars if _unaccent(c) != c))


def _unaccented_source(source: str) -> str:
    """A pattern's source without accents. Escapes stay as written, and so
    does a range in a class, after what its characters are without their
    accents. A lone mark becomes an empty group, so a quantifier after it
    still has its own operand; in a class it stays, and matches nothing."""
    inside = False

    def one(m: str) -> str:
        nonlocal inside
        if m.startswith("["):
            inside = True
        elif m == "]":
            inside = False
        elif not m.startswith("\\"):
            return _unaccent(m) or (m if inside else "(?:)")
        return m

    def sub(m: re.Match) -> str:
        a, b = m.groups()
        if a is None:
            return one(m.group())
        if not inside:
            return f"{one(a)}-{one(b)}"
        if a.startswith("\\") or b.startswith("\\"):
            return m.group()
        return _unaccented_range(a, b) + m.group()

    return _SOURCE.sub(sub, source)


def _replace(text: str, pattern: re.Pattern, to: Callable[[str, int], str], origin: list | None) -> str:
    """``pattern.sub`` with ``to`` of each match, filling ``origin``."""
    done = 0

    def sub(m: re.Match) -> str:
        nonlocal done
        r = to(m.group(), m.start())
        if origin is not None:
            origin.extend(range(done, m.start()))
            origin.extend([m.start()] * len(r))
            done = m.end()
        return r

    out = pattern.sub(sub, text)
    if origin is not None:
        origin.extend(range(done, len(text)))
    return out


def _pattern_text(ignore_accents: bool, lines: bool) -> Prepare:
    """The page's text, its whitespace runs one space (or ``\\n``). Without
    ``lines``, the break after a hyphen that ends a line inside a block and
    follows a character goes, so ``555-`` / ``1234`` reads ``555-1234``."""
    pattern = _SPACES_OR_NOT_ASCII if ignore_accents else _SPACES

    def prepare(text: str, origin: list | None = None) -> str:
        def to(m: str, at: int) -> str:
            if not _STARTS_SPACE.match(m):
                return _unaccent(m)
            if lines:
                return "\n" if "\n" in m else " "
            return "" if m.count("\n") == 1 and _AFTER_CHARACTER.search(text[max(at - 2, 0) : at]) else " "

        out = _replace(text, pattern, to, origin)
        start = 1 if _STARTS_SPACE.match(out) else 0
        end = len(out) - 1 if len(out) > start and _STARTS_SPACE.match(out[-1]) else len(out)
        if origin is not None:
            del origin[end:]
            del origin[:start]
        return out[start:end]

    return prepare


def _string_text(case_sensitive: bool, pattern: re.Pattern) -> Prepare:
    """A string's folding: lowercase unless case matters, then unaccented."""

    def to(m: str, _at: int) -> str:
        if m.endswith("\n"):
            return _SOFT
        return _unaccent(m if case_sensitive else m.lower())

    def prepare(text: str, origin: list | None = None) -> str:
        out = _replace(text, pattern, to, origin)
        return out if case_sensitive else out.lower()

    return prepare


def _string_pattern(query: str) -> re.Pattern | None:
    """The folded string ``query`` as a pattern over the folded page."""
    source = ""
    for word in filter(None, _SPACES.split(query)):
        if source:
            source += f"{_SOFT}*[{_SPACE}]+"
        for c in word:
            # A query hyphen takes the next line-end one, or else passes them
            # all for a hyphen of its own. Any other character passes them.
            if c in _HYPHENS:
                source += f"(?:({_SOFT})|{_SOFT}*{re.escape(c)})"
            else:
                source += (f"{_SOFT}*" if source else "") + re.escape(c)
    return re.compile(source) if source else None


def _skipped(m: re.Match) -> set[int]:
    """Where a string match passed over a line-end hyphen: not in its quads."""
    taken = {m.start(g) for g in range(1, m.re.groups + 1)}
    return {i for i in range(m.start(), m.end()) if m.string[i] == _SOFT and i not in taken}


def _place(page: dict, text: str) -> dict[int, tuple[tuple[list, list], int]]:
    """For indexes of ``text`` (the page's plain text), ``(line, i)`` of the
    character there: its line's ``(chars, dir)``, and its place in them."""
    at: dict[int, tuple[tuple[list, list], int]] = {}
    p = 0
    for block in page["blocks"]:
        hyphen = False
        for line in block["lines"]:
            chars = [c for span in line["spans"] for c in span["chars"]]
            own = (chars, line["dir"])
            # As in plain search, a run of spaces counts once, and spaces at a
            # line's ends stay outside its quad, unless they follow the last
            # line's hyphen.
            inked = [bool(_NOT_SPACE.match(c["c"])) for c in chars]
            first = 0 if hyphen else next((i for i, x in enumerate(inked) if x), len(chars))
            last = max((i for i, x in enumerate(inked) if x), default=-1)
            hyphen = last >= 0 and chars[last]["c"] in _HYPHENS
            for i, ch in enumerate(chars):
                if not text.startswith(ch["c"], p):
                    continue  # dropped with a line-end hyphen
                if first <= i <= last and (inked[i] or i == 0 or inked[i - 1]):
                    at[p] = (own, i)
                p += len(ch["c"])
            if text.startswith("\n", p):
                p += 1
        if text.startswith("\n", p):
            p += 1
    return at


def _extent(quad: list, direction: list) -> tuple[float, float]:
    """Where ``quad`` starts and ends along its line's ``direction``."""
    x, y = direction
    along = [quad[i] * x + quad[i + 1] * y for i in (0, 2, 4, 6)]
    return min(along), max(along)


def _line_quads(line: tuple[list, list], first: int, last: int) -> list[list[float]]:
    """The quads of a line's characters ``first`` to ``last`` (reading order),
    each spanning from the one furthest back along the line to the one
    furthest forward: right-to-left text runs backwards. One quad, or more (in
    reading order) where the line mixes directions and other text stands
    between them."""
    chars, direction = line
    matched = [(c["quad"], _extent(c["quad"], direction)) for c in chars[first : last + 1]]
    # Text between two parts includes the character before or after the match.
    # One that sits on a matched letter (a point, an accent) is not between them.
    cuts = []
    for i in (first - 1, last + 1):
        if 0 <= i < len(chars):
            m = sum(_extent(chars[i]["quad"], direction)) / 2
            if not any(lo <= m <= hi for _, (lo, hi) in matched):
                cuts.append(m)
    parts: dict[int, list] = {}  # by the number of cuts below
    for quad, (lo, hi) in matched:
        below = sum(m < (lo + hi) / 2 for m in cuts)
        part = parts.get(below)
        if part is None:
            parts[below] = [lo, hi, quad, quad]
            continue
        if lo < part[0]:
            part[0], part[2] = lo, quad
        if hi > part[1]:
            part[1], part[3] = hi, quad
    return [[s[0], s[1], *e[2:6], s[6], s[7]] for _, _, s, e in parts.values()]


def _quads(at: dict[int, tuple[tuple[list, list], int]], first: int, last: int, skip: set[int]) -> list[list[float]]:
    """The quads of each line's characters at ``first`` to ``last``."""
    runs: list[list] = []
    for p in range(first, last + 1):
        c = at.get(p)
        if c is None or p in skip:
            continue
        if runs and runs[-1][0][0] is c[0]:
            runs[-1][1] = c
        else:
            runs.append([c, c])
    return [q for (line, i), (_, j) in runs for q in _line_quads(line, i, j)]


def text_search(query: str | re.Pattern, case_sensitive: bool, ignore_accents: bool) -> tuple[bool, Callable]:
    """A search for a pattern, or for a string ignoring accents, as
    ``(dehyphenate, find)``. ``find(text, text_page)`` takes a page's text
    (dehyphenated as ``dehyphenate`` says) and a function reading its
    characters, called only when there is a match, and returns each match's
    quads. Raises ``re.error`` if the pattern can't be compiled."""
    regex = isinstance(query, re.Pattern)
    if regex:
        pattern = query
        if ignore_accents:
            pattern = re.compile(_unaccented_source(query.pattern), query.flags)
        prepare = _pattern_text(ignore_accents, bool(query.flags & re.MULTILINE))
    else:
        pattern = _string_pattern(_string_text(case_sensitive, _NOT_ASCII)(query))
        prepare = _string_text(case_sensitive, _SOFT_OR_NOT_ASCII)

    def find(text: str, text_page: Callable[[], Any]) -> list[list[list[float]]]:
        if pattern is None:
            return []
        hits = [
            (m.start(), m.end() - 1, set() if regex else _skipped(m))
            for m in pattern.finditer(prepare(text))
            if _NOT_SPACE.search(m.group())
        ]
        if not hits:
            return []
        origin: list[int] = []
        prepare(text, origin)
        at = _place(text_page(), text)
        found = (_quads(at, origin[a], origin[b], {origin[i] for i in skip}) for a, b, skip in hits)
        return [q for q in found if q]

    return regex, find
