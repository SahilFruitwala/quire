//! Layers (optional content groups, ISO 32000-2 §8.11, D283): listing
//! them, choosing them for one render, and saving a new default
//! configuration.
//!
//! Three things that sound alike and aren't:
//! - [`Document::layers`] reads each layer's state in the default
//!   configuration, `/OCProperties /D`.
//! - `RenderOptions::layers` and `VectorOptions::layers` override that
//!   state for one render. The document is not changed.
//! - [`Document::set_default_layers`] writes a new default configuration,
//!   which a save keeps.
//!
//! `/Configs`, `/Order`, the usage dictionaries and `/AS` are not read;
//! saving only removes the chosen layers from the `/AS` entries for
//! viewing, which would otherwise override the saved state.

use std::collections::{HashMap, HashSet};

use crate::document::Document;
use crate::error::{Error, ErrorKind, LimitKind, Result};
use crate::fill::decode_text;
use crate::object::{Dict, Name, ObjId, Object};
use crate::render::oc::{default_off, refs};

/// Most bytes of a `/Name` read: a file can give many layers one long name.
const MAX_NAME: usize = 4096;

/// Most groups read from the `/AS` entries for viewing when a new default
/// is saved: entries that share one indirect list each get a copy.
const MAX_VIEW_GROUPS: usize = 100_000;

/// A layer: an optional content group listed in `/OCProperties /OCGs`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Layer {
    /// The group's object, which choices name.
    pub id: ObjId,
    /// `/Name`; empty when there is none.
    pub name: String,
    /// Whether the default configuration shows it.
    pub visible: bool,
    /// Listed in the default configuration's `/Locked`: viewers don't let
    /// the reader switch it. Choices made here are not refused.
    pub locked: bool,
}

impl Document {
    /// The document's layers, in the order `/OCProperties /OCGs` lists
    /// them; empty when it has none.
    pub fn layers(&self) -> Result<Vec<Layer>> {
        let cat = self.catalog()?;
        let Some(props) = self.dict_at(cat, b"OCProperties") else {
            return Ok(Vec::new());
        };
        let off = default_off(self).unwrap_or_default();
        let locked: HashSet<ObjId> = match self.dict_at(props, b"D") {
            Some(d) => refs(self, d, b"Locked").into_iter().collect(),
            None => HashSet::new(),
        };
        Ok(self
            .layer_groups(props)
            .into_iter()
            .map(|(id, group)| Layer {
                id,
                name: match self.get_key(group, b"Name") {
                    Ok(Object::String(s)) => {
                        decode_text(s.bytes.get(..MAX_NAME).unwrap_or(&s.bytes))
                    }
                    _ => String::new(),
                },
                visible: !off.contains(&id),
                locked: locked.contains(&id),
            })
            .collect())
    }

    /// The groups `/OCGs` lists, each once.
    fn layer_groups<'a>(&'a self, props: &'a Dict) -> Vec<(ObjId, &'a Dict)> {
        let mut seen = HashSet::new();
        refs(self, props, b"OCGs")
            .into_iter()
            .filter(|id| seen.insert(id.num))
            .filter_map(|id| {
                let group = self.get(id).and_then(|o| self.resolve(o)).ok()?;
                let Object::Dict(group) = group else {
                    return None;
                };
                // A membership dictionary is not a group.
                (self.name_at(group, b"Type") != Some(b"OCMD")).then_some((id, group))
            })
            .collect()
    }

    /// Check `choices` (layer, shown) against [`Document::layers`] and add
    /// what the radio button groups (`/D /RBGroups`) imply: a layer chosen
    /// on turns off the other members of its groups that the caller didn't
    /// choose. A later choice of a layer replaces an earlier one. The
    /// result is in the layers' order, ready for `RenderOptions::layers`.
    /// An id that isn't a layer is [`ErrorKind::InvalidArgument`].
    pub fn layer_choices(&self, choices: &[(ObjId, bool)]) -> Result<Vec<(ObjId, bool)>> {
        if choices.is_empty() {
            return Ok(Vec::new());
        }
        let layers: Vec<ObjId> = match self.dict_at(self.catalog()?, b"OCProperties") {
            Some(props) => self.layer_groups(props).iter().map(|g| g.0).collect(),
            None => Vec::new(),
        };
        let at: HashMap<ObjId, usize> = layers.iter().copied().zip(0..).collect();
        let mut given: Vec<Option<bool>> = vec![None; layers.len()];
        for &(id, on) in choices {
            let slot = at.get(&id).and_then(|&i| given.get_mut(i));
            let Some(slot) = slot else {
                return Err(Error::new(
                    ErrorKind::InvalidArgument,
                    format!("object {} {} is not a layer", id.num, id.generation),
                ));
            };
            *slot = Some(on);
        }
        let mut out = given.clone();
        for group in self.radio_groups() {
            let members: Vec<usize> = group
                .iter()
                .filter_map(Object::as_ref_id)
                .filter_map(|id| at.get(&id).copied())
                .collect();
            if !members.iter().any(|&i| given.get(i) == Some(&Some(true))) {
                continue;
            }
            for i in members {
                if given.get(i) == Some(&None)
                    && let Some(slot) = out.get_mut(i)
                {
                    *slot = Some(false);
                }
            }
        }
        Ok(layers
            .into_iter()
            .zip(out)
            .filter_map(|(id, on)| Some((id, on?)))
            .collect())
    }

    /// Make `choices` (expanded by [`Document::layer_choices`]) part of
    /// the default configuration, `/OCProperties /D`, so that they hold
    /// after a save. Exactly one object is rewritten: the innermost
    /// indirect one of the catalog, `/OCProperties` and `/D`. The chosen
    /// layers also leave the `/AS` entries for the `View` event, which
    /// would override them when the file is opened. Empty `choices`
    /// change nothing.
    pub fn set_default_layers(&mut self, choices: &[(ObjId, bool)]) -> Result<()> {
        let chosen = self.layer_choices(choices)?;
        if chosen.is_empty() {
            return Ok(());
        }
        let lost = || Error::new(ErrorKind::Xref, "trailer has no /Root");
        let mut holder = self.xref().root().ok_or_else(lost)?;
        // The keys from the object `holder` down to `/D`.
        let mut path: Vec<&[u8]> = Vec::new();
        let mut at = Some(self.catalog()?);
        for key in [&b"OCProperties"[..], b"D"] {
            let entry = at.and_then(|d| d.get(key));
            match entry.and_then(|e| self.dict_through(e)) {
                Some((Some(id), dict)) => {
                    holder = id;
                    path.clear();
                    at = Some(dict);
                }
                Some((None, dict)) => {
                    path.push(key);
                    at = Some(dict);
                }
                // A missing or unreadable `/D` is replaced.
                None => {
                    path.push(key);
                    at = None;
                }
            }
        }
        let mut d = at.cloned().unwrap_or_default();
        self.choose_in_config(&mut d, &chosen)?;

        let mut object = self.get(holder)?.clone();
        let mut slot = &mut object;
        let odd = || Error::new(ErrorKind::Syntax, "/OCProperties is not a dictionary");
        if let Some((last, above)) = path.split_last() {
            for key in above {
                slot = dict_mut(slot)
                    .and_then(|d| d.get_mut(key))
                    .ok_or_else(odd)?;
            }
            dict_mut(slot)
                .ok_or_else(odd)?
                .insert(Name::new(*last), Object::Dict(d));
        } else {
            *dict_mut(slot).ok_or_else(odd)? = d;
        }
        self.set(holder, object);
        Ok(())
    }

    /// Write `chosen` into the configuration dictionary `d`.
    fn choose_in_config(&self, d: &mut Dict, chosen: &[(ObjId, bool)]) -> Result<()> {
        let ids: HashSet<ObjId> = chosen.iter().map(|c| c.0).collect();
        let listed = |o: &Object| o.as_ref_id().is_some_and(|id| ids.contains(&id));
        let base = self.name_at(d, b"BaseState");
        // A list is needed for the states `/BaseState` doesn't already give.
        let add_on = base.is_some_and(|b| b != b"ON");
        let add_off = base != Some(b"OFF");
        for (key, shown, needed) in [("ON", true, add_on), ("OFF", false, add_off)] {
            let old = match self.get_key(d, key.as_bytes()) {
                Ok(Object::Array(a)) => a.as_slice(),
                _ => &[],
            };
            let mut new: Vec<Object> = old.iter().filter(|o| !listed(o)).cloned().collect();
            let removed = new.len() != old.len();
            let before = new.len();
            if needed {
                new.extend(
                    chosen
                        .iter()
                        .filter(|c| c.1 == shown)
                        .map(|c| Object::Ref(c.0)),
                );
            }
            // An unchanged list stays as it is, indirect or not.
            if removed || new.len() != before {
                d.insert(Name::from(key), Object::Array(new));
            }
        }
        let Ok(Object::Array(entries)) = self.get_key(d, b"AS") else {
            return Ok(());
        };
        let mut changed = false;
        let mut read = 0usize;
        let mut seen: HashSet<*const Dict> = HashSet::new();
        let mut new = Vec::with_capacity(entries.len());
        for entry in entries {
            let app = self
                .resolve(entry)
                .ok()
                .and_then(Object::as_dict)
                .filter(|app| self.name_at(app, b"Event") == Some(b"View"));
            let Some(app) = app else {
                new.push(entry.clone());
                continue;
            };
            // A repeated entry says nothing new.
            if !seen.insert(std::ptr::from_ref(app)) {
                changed = true;
                continue;
            }
            let groups = match self.get_key(app, b"OCGs") {
                Ok(Object::Array(groups)) => groups.as_slice(),
                _ => &[],
            };
            read = read.saturating_add(groups.len());
            if read > MAX_VIEW_GROUPS {
                return Err(Error::limit(
                    LimitKind::ObjectCount,
                    "/AS lists too many groups",
                ));
            }
            if !groups.iter().any(listed) {
                new.push(entry.clone());
                continue;
            }
            changed = true;
            let kept = groups.iter().filter(|g| !listed(g)).cloned().collect();
            let mut app = app.clone();
            app.insert(Name::from("OCGs"), Object::Array(kept));
            new.push(Object::Dict(app));
        }
        if changed {
            d.insert(Name::from("AS"), Object::Array(new));
        }
        Ok(())
    }

    /// `/D /RBGroups`' groups, each array once.
    fn radio_groups(&self) -> Vec<&[Object]> {
        let all = self
            .catalog()
            .ok()
            .and_then(|c| self.dict_at(c, b"OCProperties"))
            .and_then(|p| self.dict_at(p, b"D"))
            .map(|d| self.get_key(d, b"RBGroups"));
        let Some(Ok(Object::Array(all))) = all else {
            return Vec::new();
        };
        // A file can name one large array many times.
        let mut seen = HashSet::new();
        all.iter()
            .filter_map(|g| match self.resolve(g) {
                Ok(Object::Array(a)) => Some(a.as_slice()),
                _ => None,
            })
            .filter(|a| seen.insert(a.as_ptr()))
            .collect()
    }

    fn dict_at<'a>(&'a self, dict: &'a Dict, key: &[u8]) -> Option<&'a Dict> {
        self.get_key(dict, key).ok()?.as_dict()
    }

    fn name_at<'a>(&'a self, dict: &'a Dict, key: &[u8]) -> Option<&'a [u8]> {
        self.get_key(dict, key).ok()?.as_name()
    }

    /// The dictionary `value` is or refers to, with the last object in the
    /// reference chain that leads there (`None` for a direct one).
    fn dict_through<'a>(&'a self, value: &'a Object) -> Option<(Option<ObjId>, &'a Dict)> {
        let dict = self.resolve(value).ok()?.as_dict()?;
        let mut last = None;
        let mut cur = value;
        // `resolve` succeeded, so the chain ends.
        while let Object::Ref(id) = cur {
            last = Some(*id);
            cur = self.get(*id).ok()?;
        }
        Some((last, dict))
    }
}

fn dict_mut(o: &mut Object) -> Option<&mut Dict> {
    match o {
        Object::Dict(d) => Some(d),
        Object::Stream(s) => Some(&mut s.dict),
        _ => None,
    }
}
