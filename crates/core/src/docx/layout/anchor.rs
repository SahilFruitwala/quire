//! What hangs on the nearest paragraph: rules, floating pictures and boxes.

use super::super::model::{Inline, Paragraph};
use super::figures::PageRule;
use super::flow::{Col, Item, Zone};
use super::paragraph::{Column, Para};

fn paragraphs(zones: &mut [Zone]) -> impl Iterator<Item = (f64, f64, &mut Para)> {
    zones.iter_mut().flat_map(|z| &mut z.columns).flat_map(|c| {
        let (left, right) = (c.left, c.right);
        c.items.iter_mut().filter_map(move |i| match i {
            Item::Para(p) => Some((left, right, &mut **p)),
            Item::Table { .. } => None,
        })
    })
}

/// Draw each wide loose line above or below the paragraph nearest to it.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn rules(zones: &mut [Zone], rules: &[PageRule], width: f64) {
    for rule in rules
        .iter()
        .filter(|r| r.to - r.from >= 0.25 * width)
        .take(100)
    {
        let mut best: Option<(f64, bool, &mut Para)> = None;
        for (left, right, p) in paragraphs(zones) {
            if rule.to < left || rule.from > right {
                continue;
            }
            let above = p.top - rule.at;
            let below = rule.at - p.bottom;
            let (distance, over) = if above > below {
                (above.abs(), true)
            } else {
                (below.abs(), false)
            };
            if distance <= 40.0 && best.as_ref().is_none_or(|b| distance < b.0) {
                best = Some((distance, over, p));
            }
        }
        if let Some((_, over, p)) = best {
            let slot = if over {
                &mut p.p.rule_above
            } else {
                &mut p.p.rule_below
            };
            slot.get_or_insert(rule.border);
        }
    }
}

/// Anchor `inline` in the paragraph whose top is nearest to `y`, making one
/// when the page has none.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn put(zones: &mut Vec<Zone>, edges: Column, y: f64, inline: Inline) {
    let nearest = paragraphs(zones)
        .map(|(.., p)| p)
        .min_by(|a, b| (a.top - y).abs().total_cmp(&(b.top - y).abs()));
    if let Some(p) = nearest {
        p.p.content.insert(0, inline);
        return;
    }
    let para = Para {
        p: Paragraph {
            content: vec![inline],
            ..Paragraph::default()
        },
        top: y,
        bottom: y,
        ..Para::default()
    };
    zones.push(Zone {
        columns: vec![Col {
            left: edges.left,
            right: edges.right,
            items: vec![Item::Para(Box::new(para))],
        }],
    });
}
