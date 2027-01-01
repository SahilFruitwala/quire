//! A paragraph that goes on over a column or a page (step 15).

use crate::markdown::{Joint, joint};

use super::super::model::{Inline, Paragraph};

/// Put `next` on the end of `last`, with a column break between when
/// `column`; `behind` are pictures that go under the page it begins.
pub(super) fn join(last: &mut Paragraph, next: Paragraph, column: bool, behind: &mut Vec<Inline>) {
    let first = next.content.iter().find_map(|i| match i {
        Inline::Text { text, .. } => text.chars().next(),
        _ => None,
    });
    let back = last
        .content
        .iter()
        .rev()
        .map_while(|i| match i {
            Inline::Text { text, .. } => Some(text),
            _ => None,
        })
        .flat_map(|t| t.chars().rev())
        .skip_while(|c| *c == ' ');
    let how = first.and_then(|c| joint(back, c));
    last.content.append(behind);
    match how {
        // A column break would part the word.
        Some(Joint::Dehyphenate) => {
            if let Some(Inline::Text { text, .. }) = last
                .content
                .iter_mut()
                .rev()
                .find(|i| matches!(i, Inline::Text { .. }))
            {
                text.pop();
            }
        }
        how => {
            if how == Some(Joint::Space)
                && let Some(Inline::Text { text, .. }) = last.content.last_mut()
            {
                text.push(' ');
            }
            if column {
                last.content.push(Inline::ColumnBreak);
            }
        }
    }
    last.content.extend(next.content);
}
