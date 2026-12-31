//! Right-to-left lines (UAX #9, the Unicode Bidirectional Algorithm).
//!
//! A line's characters are collected in the order they sit on the page,
//! left to right. For Arabic, Hebrew and the like that is visual order: the
//! first letter of a word comes after its last. [`logical_order`] gives the
//! order the text is read and typed in, by running the algorithm's
//! resolution rules (W1–W7, N1–N2, I1–I2) and reordering (L2) over the
//! visual sequence: reordering by embedding levels is its own inverse for
//! the runs a line has, so applying it to the visual sequence yields the
//! logical one. Explicit embeddings, overrides and isolates (X1–X10) are
//! not handled: PDF producers lay text out already, so lines rarely carry
//! them.

/// Bidirectional character types (UAX #9 table 4), reduced to what the
/// rules above tell apart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    L,
    R,
    Al,
    En,
    An,
    Es,
    Et,
    Cs,
    Nsm,
    On,
}

fn class(c: char) -> Class {
    let u = u32::from(c);
    match u {
        0x30..=0x39 | 0x6F0..=0x6F9 => Class::En,
        0x2B | 0x2D => Class::Es,
        0x23..=0x25 | 0xA2..=0xA5 | 0xB0 | 0xB1 | 0x66A | 0x2030..=0x2034 | 0x20A0..=0x20CF => {
            Class::Et
        }
        0x2C | 0x2E | 0x2F | 0x3A | 0xA0 | 0x60C => Class::Cs,
        0x660..=0x669 | 0x66B | 0x66C | 0x600..=0x605 => Class::An,
        0x300..=0x36F
        | 0x483..=0x489
        | 0x591..=0x5BD
        | 0x5BF
        | 0x5C1
        | 0x5C2
        | 0x5C4
        | 0x5C5
        | 0x5C7
        | 0x610..=0x61A
        | 0x64B..=0x65F
        | 0x670
        | 0x6D6..=0x6DC
        | 0x6DF..=0x6E4
        | 0x6E7
        | 0x6E8
        | 0x6EA..=0x6ED
        | 0x711
        | 0x730..=0x74A
        | 0x7A6..=0x7B0
        | 0x8D3..=0x8FF
        | 0xFB1E
        | 0xFE00..=0xFE0F
        | 0xFE20..=0xFE2F => Class::Nsm,
        0x5BE..=0x5FF | 0x7C0..=0x85F | 0xFB1D..=0xFB4F | 0x10800..=0x10FFF | 0x200F => Class::R,
        0x600..=0x7BF | 0x860..=0x8D2 | 0xFB50..=0xFDFF | 0xFE70..=0xFEFE | 0x1EE00..=0x1EEFF => {
            Class::Al
        }
        0x590 | 0x200E => Class::L,
        // Punctuation, symbols and spaces; every other character is a letter
        // (or a digit of another script, which the rules treat alike).
        0x20..=0x2F
        | 0x3A..=0x40
        | 0x5B..=0x60
        | 0x7B..=0xBF
        | 0xD7
        | 0xF7
        | 0x2000..=0x2BFF
        | 0x3000..=0x303F
        | 0xFF00..=0xFF0F => Class::On,
        _ => Class::L,
    }
}

/// Whether `c` is a right-to-left letter.
pub(super) fn right_to_left(c: char) -> bool {
    matches!(class(c), Class::R | Class::Al)
}

/// For a line shown left to right, the index of each character in reading
/// order; `None` when it has no right-to-left letters (nothing to do).
pub(super) fn logical_order(line: &[char]) -> Option<Vec<usize>> {
    let mut cls: Vec<Class> = line.iter().map(|c| class(*c)).collect();
    let (mut r, mut l) = (0usize, 0usize);
    let mut last = Class::On;
    for c in &cls {
        match c {
            Class::R | Class::Al => {
                r = r.saturating_add(1);
                last = Class::R;
            }
            Class::L => {
                l = l.saturating_add(1);
                last = Class::L;
            }
            _ => {}
        }
    }
    if r == 0 {
        return None;
    }
    // The paragraph's direction: the side most letters belong to; on a tie
    // the line's last letter on the right says it is a right-to-left one.
    let base: u8 = u8::from(r > l || (r == l && last == Class::R));
    let sos = if base == 1 { Class::R } else { Class::L };

    // W1: marks take the type of what they follow.
    let mut prev = sos;
    for c in &mut cls {
        if *c == Class::Nsm {
            *c = prev;
        }
        prev = *c;
    }
    // W2, W3: numbers after Arabic letters are Arabic numbers; AL is R.
    let mut strong = sos;
    for c in &mut cls {
        match *c {
            Class::L | Class::R | Class::Al => strong = *c,
            Class::En if strong == Class::Al => *c = Class::An,
            _ => {}
        }
    }
    for c in &mut cls {
        if *c == Class::Al {
            *c = Class::R;
        }
    }
    // W4: a lone separator between two numbers of one kind joins them.
    for i in 1..cls.len().saturating_sub(1) {
        let (Some(&a), Some(&m), Some(&b)) = (
            cls.get(i.saturating_sub(1)),
            cls.get(i),
            cls.get(i.saturating_add(1)),
        ) else {
            continue;
        };
        if a == b
            && ((m == Class::Es || m == Class::Cs) && a == Class::En
                || m == Class::Cs && a == Class::An)
            && let Some(slot) = cls.get_mut(i)
        {
            *slot = a;
        }
    }
    // W5: terminators next to European numbers are European numbers.
    for i in 0..cls.len() {
        if cls.get(i) != Some(&Class::Et) {
            continue;
        }
        let start = i;
        let mut end = i;
        while cls.get(end) == Some(&Class::Et) {
            end = end.saturating_add(1);
        }
        let before = start.checked_sub(1).and_then(|j| cls.get(j)) == Some(&Class::En);
        let after = cls.get(end) == Some(&Class::En);
        if (before || after)
            && let Some(run) = cls.get_mut(start..end)
        {
            run.fill(Class::En);
        }
    }
    // W6, W7: stray separators are neutral; European numbers after left
    // letters are left letters.
    let mut strong = sos;
    for c in &mut cls {
        match *c {
            Class::Es | Class::Et | Class::Cs => *c = Class::On,
            Class::L | Class::R => strong = *c,
            Class::En if strong == Class::L => *c = Class::L,
            _ => {}
        }
    }
    // N1, N2: neutrals between letters of one direction take it (numbers
    // count as right-to-left); otherwise the paragraph's.
    let dir_of = |c: Class| match c {
        Class::R | Class::En | Class::An => Some(Class::R),
        Class::L => Some(Class::L),
        _ => None,
    };
    let mut i = 0;
    while i < cls.len() {
        if cls.get(i) != Some(&Class::On) {
            i = i.saturating_add(1);
            continue;
        }
        let mut end = i;
        while cls.get(end) == Some(&Class::On) {
            end = end.saturating_add(1);
        }
        let before = i
            .checked_sub(1)
            .and_then(|j| cls.get(j))
            .and_then(|c| dir_of(*c));
        let after = cls.get(end).and_then(|c| dir_of(*c));
        let fill = match (before.unwrap_or(sos), after.unwrap_or(sos)) {
            (a, b) if a == b => a,
            _ => sos,
        };
        if let Some(run) = cls.get_mut(i..end) {
            run.fill(fill);
        }
        i = end;
    }
    // I1, I2: embedding levels.
    let levels: Vec<u8> = cls
        .iter()
        .map(|c| match (base, c) {
            (0, Class::R) => 1,
            (0, Class::En | Class::An) => 2,
            (_, Class::R) => 1,
            (_, _) if base == 1 => 2,
            _ => 0,
        })
        .collect();
    // L2: from the highest level down to the lowest odd one, reverse each
    // run at or above it.
    let mut order: Vec<usize> = (0..line.len()).collect();
    let top = levels.iter().copied().max().unwrap_or(0);
    let low = levels
        .iter()
        .copied()
        .filter(|v| v % 2 == 1)
        .min()
        .unwrap_or(1);
    let mut level = top;
    while level >= low && level > 0 {
        let mut i = 0;
        while i < levels.len() {
            if levels.get(i).is_none_or(|v| *v < level) {
                i = i.saturating_add(1);
                continue;
            }
            let mut end = i;
            while levels.get(end).is_some_and(|v| *v >= level) {
                end = end.saturating_add(1);
            }
            if let Some(run) = order.get_mut(i..end) {
                run.reverse();
            }
            i = end;
        }
        level = level.saturating_sub(1);
    }
    Some(order)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fix(s: &str) -> String {
        let v: Vec<char> = s.chars().collect();
        match logical_order(&v) {
            Some(o) => o.iter().filter_map(|i| v.get(*i)).collect(),
            None => s.to_owned(),
        }
    }

    #[test]
    fn left_to_right_is_untouched() {
        assert!(logical_order(&"hello 123, world".chars().collect::<Vec<_>>()).is_none());
    }

    #[test]
    fn hebrew_word_reverses() {
        // Visual "םולש" is logical "שלום".
        assert_eq!(
            fix("\u{5DD}\u{5D5}\u{5DC}\u{5E9}"),
            "\u{5E9}\u{5DC}\u{5D5}\u{5DD}"
        );
    }

    #[test]
    fn numbers_keep_their_order_in_right_to_left_text() {
        // Visual (left to right): digits, space, three letters; logical:
        // the letters first, then the digits.
        assert_eq!(fix("12 \u{5D2}\u{5D1}\u{5D0}"), "\u{5D0}\u{5D1}\u{5D2} 12");
    }

    #[test]
    fn left_to_right_word_inside_right_to_left_line_keeps_its_order() {
        // Visual: "ab" then a space and letters; the paragraph is right to
        // left (more RTL letters), so the Latin word stays in order and
        // comes last in reading order.
        assert_eq!(
            fix("ab \u{5D2}\u{5D1}\u{5D0}\u{5D3}"),
            "\u{5D3}\u{5D0}\u{5D1}\u{5D2} ab"
        );
    }

    #[test]
    fn left_to_right_paragraph_with_an_embedded_right_to_left_word() {
        // "a b" then Hebrew visual: it stays after the Latin words, and the
        // Hebrew run is reversed.
        assert_eq!(
            fix("ab cd efg \u{5DD}\u{5D5}\u{5DC}\u{5E9}"),
            "ab cd efg \u{5E9}\u{5DC}\u{5D5}\u{5DD}"
        );
    }
}
