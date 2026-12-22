//! Operators that redaction left with nothing to act on: text shows without
//! glyphs (D217) and pattern colours nothing paints with (D224).
//!
//!
//! Removing every glyph of a `Tj`/`TJ` leaves a show that only moves the
//! pen. Writing it as `[-8836] TJ` kept the `Tf` that selected its font, so
//! the page still named the font and the saved file still held its program
//! and `/ToUnicode`, which list the characters of the removed text. Here
//! such a show is dropped when nothing can see its movement, or its movement
//! is added to the next show, and a `Tf` that no show uses any more is
//! dropped with it. The caller then removes the `/Font` entries nothing
//! names (`Target::prune_resources`).

use crate::content::{Op, number};
use crate::document::Document;
use crate::object::{Dict, Object};

/// What a show needs to turn another show's pen movement into its own:
/// the font size and horizontal scale it ran under (§9.3.4, §9.4.3), and
/// whether its font writes vertically.
#[derive(Debug, Clone, Copy)]
pub(super) struct ShowInfo {
    pub(super) size: f64,
    pub(super) scale: f64,
    pub(super) vertical: bool,
}

/// One operation of a rewritten stream.
pub(super) struct Item {
    pub(super) op: Op,
    /// For a show: the state it runs under.
    pub(super) info: Option<ShowInfo>,
    /// A `TJ` made by redaction whose glyphs are all gone: only numbers.
    pub(super) emptied: bool,
}

impl Item {
    pub(super) fn plain(op: Op) -> Item {
        Item {
            op,
            info: None,
            emptied: false,
        }
    }
}

/// Whether `op` is a `TJ` of numbers only.
pub(super) fn is_number_only(op: &Op) -> bool {
    op.operator() == b"TJ"
        && matches!(op.operands().last(), Some(Object::Array(a)) if a.iter().all(|o| number(o).is_some()))
}

/// Operators that neither move the text matrix or the line matrix nor show
/// text, so a pen movement survives them.
fn passes_pen(op: &[u8]) -> bool {
    matches!(
        op,
        b"Tf"
            | b"Tc"
            | b"Tw"
            | b"Tz"
            | b"TL"
            | b"Tr"
            | b"Ts"
            | b"gs"
            | b"g"
            | b"G"
            | b"rg"
            | b"RG"
            | b"k"
            | b"K"
            | b"cs"
            | b"CS"
            | b"sc"
            | b"SC"
            | b"scn"
            | b"SCN"
            | b"w"
            | b"J"
            | b"j"
            | b"M"
            | b"d"
            | b"ri"
            | b"i"
            | b"BMC"
            | b"BDC"
            | b"EMC"
            | b"MP"
            | b"DP"
    )
}

/// Operators that set the text matrix (and line matrix) from the line
/// matrix or outright, so the pen's earlier movement is forgotten (§9.4.2).
/// `'` and `"` start with `T*`.
fn resets_pen(op: &[u8]) -> bool {
    matches!(
        op,
        b"Td" | b"TD" | b"T*" | b"Tm" | b"'" | b"\"" | b"BT" | b"ET"
    )
}

fn shows(op: &[u8]) -> bool {
    matches!(op, b"Tj" | b"TJ" | b"'" | b"\"")
}

/// The pen movement of a number-only `TJ`, in thousandths of text space.
fn movement(op: &Op) -> f64 {
    match op.operands().last() {
        Some(Object::Array(a)) => a.iter().filter_map(number).sum(),
        _ => 0.0,
    }
}

/// Add `n` (thousandths) before what the show at `j` shows. `false` when
/// that can't be done exactly: the two shows scale a number differently by
/// zero, one of them is vertical, or the operation isn't a plain show.
fn sink(items: &mut [Item], i: usize, j: usize, n: f64) -> bool {
    let (Some(a), Some(b)) = (
        items.get(i).and_then(|it| it.info),
        items.get(j).and_then(|it| it.info),
    ) else {
        return false;
    };
    let (fa, fb) = (a.size * a.scale, b.size * b.scale);
    let n = n * fa / fb;
    if a.vertical || b.vertical || fa == 0.0 || fb == 0.0 || !n.is_finite() {
        return false;
    }
    let Some(target) = items.get_mut(j) else {
        return false;
    };
    let mut array = match (target.op.operator(), target.op.operands().last()) {
        (b"Tj", Some(s @ Object::String(_))) => vec![s.clone()],
        (b"TJ", Some(Object::Array(a))) => a.clone(),
        _ => return false,
    };
    match array.first().and_then(number) {
        Some(m) => {
            if let Some(first) = array.first_mut() {
                *first = Object::Real(m + n);
            }
        }
        None => array.insert(0, Object::Real(n)),
    }
    target.op = Op::new(b"TJ", vec![Object::Array(array)]);
    true
}

/// Drop or merge the shows redaction emptied, then the `Tf` operations
/// nothing shows with, and return the operations left.
///
/// `reads` names the forms the stream draws that show text with the font
/// they are drawn under (see [`reads_font`]).
pub(super) fn prune(mut items: Vec<Item>, reads: &[Vec<u8>]) -> Vec<Op> {
    if !items.iter().any(|it| it.emptied) {
        return items.into_iter().map(|it| it.op).collect();
    }
    let mut gone = vec![false; items.len()];
    for i in (0..items.len()).rev() {
        let Some(item) = items.get(i) else { continue };
        if !item.emptied {
            continue;
        }
        let n = movement(&item.op);
        // The next operation that isn't a bystander.
        let mut j = i.saturating_add(1);
        while let Some(next) = items.get(j) {
            if gone.get(j) == Some(&false) && !passes_pen(next.op.operator()) {
                break;
            }
            j = j.saturating_add(1);
        }
        let done = n == 0.0
            || match items.get(j).map(|it| it.op.operator()) {
                // The end of the stream or a new position: nothing sees it.
                None => true,
                Some(op) if resets_pen(op) => true,
                Some(b"Tj" | b"TJ") => sink(&mut items, i, j, n),
                Some(_) => false,
            };
        if done && let Some(g) = gone.get_mut(i) {
            *g = true;
        }
    }
    let live = tf_live(&items, &gone, reads);
    items
        .into_iter()
        .zip(gone)
        .zip(live)
        .filter(|((_, gone), live)| !gone && *live)
        .map(|((it, _), _)| it.op)
        .collect()
}

/// For each operation (not dropped), whether to keep it: everything but a
/// `Tf` that no show or `Do` can see before another `Tf` replaces it or a
/// `Q` restores the state it ran under. A backward pass, so a `q … Q` block
/// is looked at once: the font before the block is used if the block uses
/// it, or the code after the block does.
fn tf_live(items: &[Item], gone: &[bool], reads: &[Vec<u8>]) -> Vec<bool> {
    let ops: Vec<(usize, &Op)> = items
        .iter()
        .enumerate()
        .filter(|(i, _)| gone.get(*i) == Some(&false))
        .map(|(i, it)| (i, &it.op))
        .collect();
    // Which `Q`s close a `q`; a stray one does nothing.
    let mut closes = vec![false; ops.len()];
    let mut open = 0usize;
    for (k, (_, op)) in ops.iter().enumerate() {
        match op.operator() {
            b"q" => open = open.saturating_add(1),
            b"Q" if open > 0 => {
                open = open.saturating_sub(1);
                if let Some(c) = closes.get_mut(k) {
                    *c = true;
                }
            }
            _ => {}
        }
    }
    let mut keep = vec![true; items.len()];
    let mut used = false;
    let mut saved: Vec<bool> = Vec::new();
    for (k, (i, op)) in ops.iter().enumerate().rev() {
        match op.operator() {
            b"Q" if closes.get(k) == Some(&true) => {
                saved.push(used);
                used = false;
            }
            b"q" => used |= saved.pop().unwrap_or(false),
            b"Tf" => {
                if !used && let Some(k) = keep.get_mut(*i) {
                    *k = false;
                }
                used = false;
            }
            // A form can show text with the font it is drawn under.
            b"Do" => {
                used |= matches!(op.operands().first(), Some(Object::Name(n))
                    if reads.iter().any(|r| r.as_slice() == n.as_bytes()));
            }
            op if shows(op) => used = true,
            _ => {}
        }
    }
    // The dropped operations are filtered by the caller; `keep` is indexed
    // like `items`.
    keep
}

/// What decides which colour a painting operation uses, saved by `q`.
#[derive(Clone, Copy)]
struct Paint {
    /// The operation that selected the current fill, and stroke, pattern.
    fill: Option<usize>,
    stroke: Option<usize>,
    /// Whether text is filled, and stroked (`Tr`).
    text: (bool, bool),
    /// The font may be Type 3, whose glyphs can use either colour.
    any_glyph: bool,
}

/// The dictionary `name` of the `category` resources, in each of `res` that
/// has it.
fn entries<'a>(
    doc: &'a Document,
    res: &'a [&'a Dict],
    category: &'a [u8],
    name: Option<&'a Object>,
) -> impl Iterator<Item = &'a Dict> {
    let name = name.and_then(Object::as_name);
    res.iter().filter_map(move |r| {
        let dict = doc.resolve(r.get(category)?).ok()?.as_dict()?;
        doc.resolve(dict.get(name?)?).ok()?.as_dict()
    })
}

fn is_true(doc: &Document, o: Option<&Object>) -> bool {
    matches!(
        o.and_then(|o| doc.resolve(o).ok()),
        Some(Object::Bool(true))
    )
}

/// For each operation, whether it selects a pattern that no painting
/// operation can see: the colour is replaced, or restored by `Q`, or the
/// stream ends, before anything paints with it. A form drawn meanwhile may
/// paint with it, and so may a soft mask's group a `gs` sets. `res` are the resources the stream's names resolve
/// against; `page` says it starts from the default graphics state, not from
/// that of whatever draws it.
pub(super) fn unseen_patterns(doc: &Document, ops: &[Op], res: &[&Dict], page: bool) -> Vec<bool> {
    let mut unseen = vec![false; ops.len()];
    let mut now = Paint {
        fill: None,
        stroke: None,
        text: (true, !page),
        any_glyph: true,
    };
    let mut saved: Vec<Paint> = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        let operand = op.operands().first();
        let (fill, stroke) = match op {
            // A stencil is painted with the fill colour.
            Op::InlineImage(img) => {
                let mask = img.dict.get(b"IM").or_else(|| img.dict.get(b"ImageMask"));
                (is_true(doc, mask), false)
            }
            _ => match op.operator() {
                b"q" => {
                    saved.push(now);
                    continue;
                }
                b"Q" => {
                    now = saved.pop().unwrap_or(now);
                    continue;
                }
                operator @ (b"sc" | b"scn" | b"SC" | b"SCN") => {
                    let set = matches!(op.operands().last(), Some(Object::Name(_))).then_some(i);
                    if set.is_some()
                        && let Some(u) = unseen.get_mut(i)
                    {
                        *u = true;
                    }
                    if operator.starts_with(b"s") {
                        now.fill = set;
                    } else {
                        now.stroke = set;
                    }
                    continue;
                }
                b"cs" | b"g" | b"rg" | b"k" => {
                    now.fill = None;
                    continue;
                }
                b"CS" | b"G" | b"RG" | b"K" => {
                    now.stroke = None;
                    continue;
                }
                b"Tr" => {
                    now.text = match op.num(0).map(|v| v as i64) {
                        Some(v @ 0..=7) => (matches!(v, 0 | 2 | 4 | 6), matches!(v, 1 | 2 | 5 | 6)),
                        _ => (true, true),
                    };
                    continue;
                }
                b"Tf" => {
                    let mut fonts = entries(doc, res, b"Font", operand).peekable();
                    now.any_glyph = fonts.peek().is_none()
                        || fonts
                            .any(|f| f.get(b"Subtype").and_then(Object::as_name) == Some(b"Type3"));
                    continue;
                }
                b"gs" => {
                    let mut mask = false;
                    for g in entries(doc, res, b"ExtGState", operand) {
                        now.any_glyph |= g.get(b"Font").is_some();
                        // A soft mask's group is painted with the colours
                        // current here (D236).
                        mask |= g
                            .get(b"SMask")
                            .is_some_and(|m| m.as_name() != Some(b"None"));
                    }
                    if !mask {
                        continue;
                    }
                    (true, true)
                }
                b"f" | b"F" | b"f*" => (true, false),
                b"S" | b"s" => (false, true),
                b"B" | b"B*" | b"b" | b"b*" => (true, true),
                operator if shows(operator) => {
                    // A `TJ` of numbers only paints nothing.
                    let glyphs = op.operands().iter().any(|o| match o {
                        Object::String(s) => !s.bytes.is_empty(),
                        Object::Array(a) => a
                            .iter()
                            .any(|o| matches!(o, Object::String(s) if !s.bytes.is_empty())),
                        _ => false,
                    });
                    if !glyphs {
                        continue;
                    }
                    if now.any_glyph {
                        (true, true)
                    } else {
                        now.text
                    }
                }
                b"Do" => {
                    let mut drawn = entries(doc, res, b"XObject", operand).peekable();
                    // A form may paint with either colour, as may what
                    // can't be found; a stencil with the fill, another
                    // image with neither.
                    let mut uses = (drawn.peek().is_none(), drawn.peek().is_none());
                    for x in drawn {
                        if x.get(b"Subtype").and_then(Object::as_name) == Some(b"Image") {
                            uses.0 |= is_true(doc, x.get(b"ImageMask"));
                        } else {
                            uses = (true, true);
                        }
                    }
                    uses
                }
                _ => continue,
            },
        };
        for set in [now.fill.filter(|_| fill), now.stroke.filter(|_| stroke)] {
            if let Some(u) = set.and_then(|s| unseen.get_mut(s)) {
                *u = false;
            }
        }
    }
    unseen
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::content::{parse, write};

    fn info(size: f64) -> Option<ShowInfo> {
        Some(ShowInfo {
            size,
            scale: 1.0,
            vertical: false,
        })
    }

    /// `src` with each `[..] TJ` made of numbers only marked as emptied.
    fn run(src: &str, sizes: &[f64]) -> String {
        let mut sizes = sizes.iter();
        let items = parse(src.as_bytes())
            .into_iter()
            .map(|op| {
                let is_show = shows(op.operator());
                let emptied = is_number_only(&op);
                let info = if is_show {
                    sizes.next().and_then(|s| info(*s))
                } else {
                    None
                };
                Item { op, info, emptied }
            })
            .collect();
        String::from_utf8(write(&prune(items, &[b"Fm".to_vec()]))).unwrap()
    }

    #[test]
    fn drops_a_show_nothing_follows() {
        let s = run("BT /F1 12 Tf 10 10 Td [-500] TJ ET", &[12.0]);
        assert_eq!(
            s.split_whitespace().collect::<Vec<_>>(),
            ["BT", "10", "10", "Td", "ET"]
        );
    }

    #[test]
    fn a_reset_forgets_the_movement() {
        let s = run("BT /F1 12 Tf [-500] TJ 0 -14 Td (x) Tj ET", &[12.0, 12.0]);
        assert!(!s.contains("-500"), "{s}");
        assert!(s.contains("(x) Tj"), "{s}");
    }

    #[test]
    fn movement_moves_to_the_next_show_scaled() {
        // -500 at 12 pt is 6 units; at 24 pt that is -250.
        let s = run("BT /F1 12 Tf [-500] TJ /F2 24 Tf (x) Tj ET", &[12.0, 24.0]);
        assert!(!s.contains("/F1"), "{s}");
        assert!(s.contains("/F2 24 Tf"), "{s}");
        assert!(
            s.contains("-250") && s.contains("(x)") && s.contains("TJ"),
            "{s}"
        );
    }

    #[test]
    fn movement_joins_a_leading_number() {
        let s = run("BT [-500] TJ [-100 (x)] TJ ET", &[10.0, 10.0]);
        assert!(s.contains("-600") && s.contains("(x)"), "{s}");
    }

    #[test]
    fn chains_of_emptied_shows_merge() {
        let s = run("BT [-100] TJ [-200] TJ (x) Tj ET", &[10.0, 10.0, 10.0]);
        assert!(s.contains("-300") && s.contains("(x)"), "{s}");
    }

    #[test]
    fn a_vertical_or_zero_size_show_keeps_its_movement() {
        let s = run("BT [-500] TJ (x) Tj ET", &[0.0, 10.0]);
        assert!(s.contains("[-500] TJ"), "{s}");
    }

    #[test]
    fn tf_is_kept_while_a_show_or_do_can_see_it() {
        // The Q restores the state before the q, so the Tf inside is dead;
        // the one before the q is used by the show after it.
        let s = run("/F1 9 Tf q /F2 9 Tf [-1] TJ ET Q BT (a) Tj ET", &[9.0, 9.0]);
        assert!(s.contains("/F1 9 Tf") && !s.contains("/F2"), "{s}");
        // Not dead: a form drawn after the show uses the text state.
        let s = run("/F1 9 Tf q [-1] TJ ET Q /Fm Do", &[9.0]);
        assert!(s.contains("/F1 9 Tf"), "{s}");
        // An image or a form with its own font doesn't see it.
        let s = run("/F1 9 Tf q [-1] TJ ET Q /Im Do", &[9.0]);
        assert!(!s.contains("/F1"), "{s}");
        // A stray Q doesn't discard it.
        let s = run("/F1 9 Tf [-1] TJ ET Q (a) Tj", &[9.0, 9.0]);
        assert!(s.contains("/F1 9 Tf"), "{s}");
        // Nothing shows with it before the stream ends.
        let s = run("q /F1 9 Tf [-1] TJ ET Q", &[9.0]);
        assert!(!s.contains("/F1"), "{s}");
    }
}
