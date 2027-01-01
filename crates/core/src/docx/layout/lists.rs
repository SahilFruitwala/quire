//! Lists (step 11): paragraphs that start with a marker become items of a
//! numbered or bulleted list; a number that fits no list stays as text.

use super::super::model::{
    Inline, List, ListLevel, Marker as Kind, NumberFormat, RunStyle, Tab, TabKind,
};
use super::paragraph::{Marker, Para};

/// Most lists a document gets, and levels a list has.
const MAX_LISTS: usize = 2000;
const MAX_LEVELS: usize = 9;

/// Put a marker that makes no list item back into the text, hanging before
/// it.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn keep_marker(para: &mut Para) {
    let Some(marker) = para.marker.take() else {
        return;
    };
    let style = para
        .p
        .content
        .iter()
        .find_map(|i| match i {
            Inline::Text { style, .. } => Some(*style),
            _ => None,
        })
        .unwrap_or(RunStyle {
            size: para.size,
            ..RunStyle::default()
        });
    para.p.content.splice(
        0..0,
        [
            Inline::Text {
                text: marker.text,
                style,
                link: None,
            },
            Inline::Tab,
        ],
    );
    para.p.indent = marker.text_at.clamp(0.0, 1584.0);
    para.p.first_line = (marker.at - marker.text_at).clamp(-para.p.indent, 0.0);
    para.p.tabs.push(Tab {
        at: para.p.indent,
        kind: TabKind::Start,
        dots: false,
    });
}

/// What a marker says: how its level counts, and its number.
fn kind(marker: &Marker) -> Option<(Kind, u32)> {
    let text = marker.text.as_str();
    if !marker.ordered {
        return text.chars().next().map(|c| (Kind::Bullet(c), 0));
    }
    let (before, rest) = match text.strip_prefix('(') {
        Some(rest) => ("(", rest),
        None => ("", text),
    };
    let body = rest.strip_suffix(['.', ')'])?;
    let after = rest.strip_prefix(body)?;
    let first = body.bytes().next()?;
    let (format, value) = if body.bytes().all(|b| b.is_ascii_digit()) {
        (NumberFormat::Decimal, body.parse().ok()?)
    } else if first.is_ascii_lowercase() {
        (
            NumberFormat::LowerLetter,
            u32::from(first.saturating_sub(b'a')).saturating_add(1),
        )
    } else {
        (
            NumberFormat::UpperLetter,
            u32::from(first.saturating_sub(b'A')).saturating_add(1),
        )
    };
    let kind = Kind::Number {
        format,
        start: value,
        before: before.to_owned(),
        after: after.to_owned(),
    };
    Some((kind, value))
}

/// Whether two levels look alike, whatever number they start at.
fn alike(a: &Kind, b: &Kind) -> bool {
    match (a, b) {
        (Kind::Bullet(a), Kind::Bullet(b)) => a == b,
        (
            Kind::Number {
                format,
                before,
                after,
                ..
            },
            Kind::Number {
                format: f,
                before: b,
                after: c,
                ..
            },
        ) => format == f && before == b && after == c,
        _ => false,
    }
}

/// An open level: where its markers stand and what comes next.
struct Level {
    at: f64,
    kind: Kind,
    next: u32,
}

/// The lists being made, and the paragraphs that are items of each.
#[derive(Default)]
struct Making {
    lists: Vec<List>,
    members: Vec<Vec<(usize, u8)>>,
    open: Vec<Level>,
}

impl Making {
    /// Place the paragraph `index`, whose marker is `marker`.
    #[allow(clippy::arithmetic_side_effects)] // f64 and small counts
    fn take(&mut self, index: usize, marker: &Marker, size: f64) {
        let Some((kind, value)) = kind(marker) else {
            return;
        };
        let near = 0.5 * size.max(4.0);
        // The level it goes on, or goes under.
        while self.open.last().is_some_and(|l| l.at > marker.at + near) {
            self.open.pop();
        }
        let level = ListLevel {
            marker: kind.clone(),
            indent: marker.text_at.clamp(0.0, 1584.0),
            hanging: (marker.text_at - marker.at).clamp(0.0, 1584.0),
        };
        let beside = self
            .open
            .last()
            .is_some_and(|l| (l.at - marker.at).abs() <= near);
        if beside {
            let goes_on = self
                .open
                .last()
                .is_some_and(|l| alike(&l.kind, &kind) && (value == 0 || value == l.next));
            if goes_on {
                if let Some(l) = self.open.last_mut() {
                    l.next = value.saturating_add(u32::from(value > 0));
                }
                self.member(index);
                return;
            }
            self.open.pop();
        }
        // Under the open levels, if the list has no other look there.
        let depth = self.open.len();
        let fits = depth > 0
            && depth < MAX_LEVELS
            && self.lists.last().is_some_and(|list| {
                list.levels.get(depth).is_none_or(|l| {
                    alike(&l.marker, &kind)
                        && match l.marker {
                            Kind::Number { start, .. } => start == value,
                            Kind::Bullet(_) => true,
                        }
                })
            });
        if !fits {
            if self.lists.len() >= MAX_LISTS {
                return;
            }
            self.open.clear();
            self.lists.push(List::default());
            self.members.push(Vec::new());
        }
        if let Some(list) = self.lists.last_mut()
            && list.levels.len() <= self.open.len()
        {
            list.levels.push(level);
        }
        self.open.push(Level {
            at: marker.at,
            kind,
            next: value.saturating_add(u32::from(value > 0)),
        });
        self.member(index);
    }

    fn member(&mut self, index: usize) {
        let level = u8::try_from(self.open.len().saturating_sub(1)).unwrap_or(0);
        if let Some(members) = self.members.last_mut() {
            members.push((index, level));
        }
    }
}

/// Make lists of the paragraphs, in document order; headings keep their
/// markers as text and close the lists.
pub(super) fn lists(paras: &mut [&mut Para]) -> Vec<List> {
    let mut making = Making::default();
    for (i, para) in paras.iter().enumerate() {
        if para.p.heading.is_some() {
            making.open.clear();
        } else if let Some(marker) = &para.marker {
            making.take(i, marker, para.size);
        }
    }
    let mut out = Vec::new();
    for (list, members) in making.lists.into_iter().zip(making.members) {
        // A lone number other than 1 is more likely a year or a reference.
        let lone = members.len() == 1
            && matches!(
                list.levels.first().map(|l| &l.marker),
                Some(Kind::Number { start, .. }) if *start != 1
            );
        if lone {
            continue;
        }
        for (index, level) in members {
            let Some(para) = paras.get_mut(index) else {
                continue;
            };
            let Some(shape) = list.levels.get(usize::from(level)) else {
                continue;
            };
            para.p.list = Some((out.len(), level));
            para.p.indent = shape.indent;
            para.p.first_line = -shape.hanging.min(shape.indent);
            para.marker = None;
        }
        out.push(list);
    }
    for para in paras {
        keep_marker(para);
    }
    out
}
