//! What the whole document shares: its fonts, and its pictures, each kept
//! once.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use super::super::model::Picture;
use super::fonts::Fonts;

/// Most pictures a document gets.
const MAX_PICTURES: usize = 10_000;

#[derive(Default)]
pub(in crate::docx) struct Store {
    pub(in crate::docx) fonts: Fonts,
    pub(in crate::docx) pictures: Vec<Picture>,
    picture_ids: HashMap<(u64, usize), usize>,
}

impl Store {
    /// Keep an image file once; `None` past the limit.
    pub fn picture(&mut self, data: Vec<u8>, jpeg: bool) -> Option<usize> {
        let mut hasher = DefaultHasher::new();
        data.hash(&mut hasher);
        let key = (hasher.finish(), data.len());
        if let Some(&id) = self.picture_ids.get(&key)
            && self.pictures.get(id).is_some_and(|p| p.data == data)
        {
            return Some(id);
        }
        let id = self.place(Picture { data, jpeg })?;
        self.picture_ids.insert(key, id);
        Some(id)
    }

    /// Room for a picture that is still to be drawn.
    pub fn waiting(&mut self) -> Option<usize> {
        self.place(Picture {
            data: Vec::new(),
            jpeg: false,
        })
    }

    fn place(&mut self, picture: Picture) -> Option<usize> {
        if self.pictures.len() >= MAX_PICTURES {
            return None;
        }
        self.pictures.push(picture);
        Some(self.pictures.len().saturating_sub(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_kept_once() {
        let mut s = Store::default();
        let a = s.picture(vec![1, 2], false);
        assert_eq!(s.picture(vec![1, 2], false), a);
        assert_ne!(s.picture(vec![2, 1], false), a);
    }
}
