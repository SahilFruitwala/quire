//! Undo and redo (D297): a journal of what each edit replaced, so a step
//! costs the objects it changed, not the document.
//!
//! Object numbers are never taken back: undoing an edit leaves
//! `next_num` as it is, so the number of an undone object is not given to
//! another one, and an id or font handle a caller still holds can't point at
//! the wrong object.

use std::collections::{BTreeMap, BTreeSet};

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dict, Object};

/// What one step replaced: for each object it changed, once each, what the
/// overlay held before (`None`: nothing), and the trailer if it changed
/// that. Undoing swaps these with the current values, which makes the same
/// step its redo.
#[derive(Debug, Default)]
pub(crate) struct Step {
    objects: Vec<(u32, Option<Object>)>,
    trailer: Option<Dict>,
}

impl Step {
    fn is_empty(&self) -> bool {
        self.objects.is_empty() && self.trailer.is_none()
    }

    pub(crate) fn swap(&mut self, overlay: &mut BTreeMap<u32, Object>, trailer: &mut Dict) {
        let mut gone = BTreeSet::new();
        for (num, kept) in &mut self.objects {
            match kept.take() {
                Some(obj) => *kept = overlay.insert(*num, obj),
                None => {
                    if let Some(obj) = overlay.get_mut(num) {
                        *kept = Some(std::mem::replace(obj, Object::Null));
                        gone.insert(*num);
                    }
                }
            }
        }
        // Rebuilt, not removed from: `BTreeMap::remove` would add 4 KB of
        // code to the WASM. Objects only move, and whatever reads the
        // document next walks it again anyway.
        if !gone.is_empty() {
            for (num, obj) in std::mem::take(overlay) {
                if !gone.contains(&num) {
                    overlay.insert(num, obj);
                }
            }
        }
        if let Some(kept) = &mut self.trailer {
            std::mem::swap(kept, trailer);
        }
    }
}

/// A document's undo and redo steps.
#[derive(Debug, Default)]
pub(crate) struct History {
    max_steps: usize,
    /// Oldest first.
    undo: Vec<Step>,
    /// The next one to redo last.
    redo: Vec<Step>,
    /// Changes not yet made a step.
    open: Step,
    /// The numbers in `open`: a set beside its list, not one map, to keep a
    /// second map's code out of the WASM.
    seen: BTreeSet<u32>,
    /// Between `begin_edit` and `end_edit`.
    group: bool,
}

impl History {
    /// Note that object `num` held `old` before a change. Only what it held
    /// before the step's first change to it matters.
    pub(crate) fn object(&mut self, num: u32, old: Option<Object>) {
        if self.seen.insert(num) {
            self.open.objects.push((num, old));
        }
    }

    /// Note the trailer, `now`, before it may change.
    pub(crate) fn trailer(&mut self, now: &Dict) {
        self.open.trailer.get_or_insert_with(|| now.clone());
    }

    /// Make the open changes a step. Only now are the redo steps lost, so a
    /// group that is rolled back leaves them.
    fn commit(&mut self) {
        if self.open.is_empty() {
            return;
        }
        self.redo.clear();
        self.seen.clear();
        self.undo.push(std::mem::take(&mut self.open));
        self.trim();
    }

    /// Drop the steps over the limit: the oldest first, then the redo steps
    /// furthest ahead, so those kept still follow one another.
    fn trim(&mut self) {
        let steps = self.undo.len().saturating_add(self.redo.len());
        let over = steps.saturating_sub(self.max_steps);
        let old = over.min(self.undo.len());
        self.undo.drain(..old);
        self.redo
            .drain(..over.saturating_sub(old).min(self.redo.len()));
    }
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, message.to_owned())
}

const IN_GROUP: &str = "not allowed while an edit group is open";

impl Document {
    /// Start recording edits so they can be undone, keeping at most
    /// `max_steps` steps; the oldest are dropped. Edits made before the
    /// first call can't be undone. Called again, it changes the limit and
    /// keeps the newest steps. `0` turns recording off and forgets all steps.
    ///
    /// A step is what changed between two calls of
    /// [`Document::checkpoint`], or one [`Document::begin_edit`] group.
    /// The values an edit replaced, redacted content included, stay in
    /// memory while its step does. [`Document::add_font`] and signing are
    /// not recorded, and warnings are not undone.
    ///
    /// Fails with `InvalidArgument` inside a group.
    pub fn enable_undo(&mut self, max_steps: usize) -> Result<()> {
        if self.history.as_ref().is_some_and(|h| h.group) {
            return Err(invalid(IN_GROUP));
        }
        if max_steps == 0 {
            self.history = None;
            return Ok(());
        }
        self.checkpoint();
        let h = self.history.get_or_insert_default();
        h.max_steps = max_steps;
        h.trim();
        Ok(())
    }

    /// End the current undo step, if anything changed: later changes are a
    /// new step. Does nothing when undo is off or in a group.
    pub fn checkpoint(&mut self) {
        if let Some(h) = &mut self.history
            && !h.group
        {
            h.commit();
        }
    }

    /// Start a group of edits that undo as one step: until
    /// [`Document::end_edit`], [`Document::checkpoint`] does nothing.
    ///
    /// Fails with `InvalidArgument` when undo is off or a group is open.
    pub fn begin_edit(&mut self) -> Result<()> {
        self.checkpoint();
        match &mut self.history {
            Some(h) if !h.group => {
                h.group = true;
                Ok(())
            }
            Some(_) => Err(invalid("an edit group is already open")),
            None => Err(invalid("undo is not enabled")),
        }
    }

    /// End the group [`Document::begin_edit`] started. With `keep`, its
    /// changes become one step. Without, they are reverted and leave no
    /// step, and the steps that could be redone before still can.
    ///
    /// Fails with `InvalidArgument` when no group is open.
    pub fn end_edit(&mut self, keep: bool) -> Result<()> {
        let Some(h) = self.history.as_deref_mut().filter(|h| h.group) else {
            return Err(invalid("no edit group is open"));
        };
        h.group = false;
        if keep {
            h.commit();
        } else {
            h.seen.clear();
            let mut step = std::mem::take(&mut h.open);
            if !step.is_empty() {
                self.swap_step(&mut step);
            }
        }
        Ok(())
    }

    /// Undo the last step. False when there is none or undo is off.
    /// Object numbers the step took are not used again.
    ///
    /// Fails with `InvalidArgument` inside a group.
    pub fn undo(&mut self) -> Result<bool> {
        self.travel(false)
    }

    /// Redo the step last undone. False when there is none (a new edit
    /// forgets the undone steps) or undo is off.
    ///
    /// Fails with `InvalidArgument` inside a group.
    pub fn redo(&mut self) -> Result<bool> {
        self.travel(true)
    }

    fn travel(&mut self, forward: bool) -> Result<bool> {
        if self.history.as_ref().is_some_and(|h| h.group) {
            return Err(invalid(IN_GROUP));
        }
        self.checkpoint();
        let Some(mut h) = self.history.take() else {
            return Ok(false);
        };
        let (from, to) = if forward {
            (&mut h.redo, &mut h.undo)
        } else {
            (&mut h.undo, &mut h.redo)
        };
        let step = from.pop();
        let done = step.is_some();
        if let Some(mut step) = step {
            self.swap_step(&mut step);
            to.push(step);
        }
        self.history = Some(h);
        Ok(done)
    }

    /// How many steps [`Document::undo`] can undo. Changes not yet ended by
    /// a [`Document::checkpoint`] count as one.
    pub fn undo_steps(&self) -> usize {
        self.history.as_ref().map_or(0, |h| {
            let open = usize::from(!h.open.is_empty());
            h.undo.len().saturating_add(open).min(h.max_steps)
        })
    }

    /// How many steps [`Document::redo`] can redo: none once something has
    /// changed since the undo.
    pub fn redo_steps(&self) -> usize {
        let h = self.history.as_ref().filter(|h| h.open.is_empty());
        h.map_or(0, |h| h.redo.len())
    }
}
