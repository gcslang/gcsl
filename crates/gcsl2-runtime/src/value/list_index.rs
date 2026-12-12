//! Seeking in a list whose length is still unknown.
//!
//! Filtering and pulling often deliver one item per rest. Starting a
//! cursor at the head for every `xs[i]` makes a loop quadratic, even when
//! it never asks for an item twice. Remember a position every STRIDE items
//! reached by indexing. A cursor can then skip the already reached prefix
//! with a single lookup. The index neither forces a rest nor owns a slot.

use std::sync::{Arc, Mutex, Weak};

use super::{Cursor, Lazy, List, ListData};

const STRIDE: usize = 32;

/// Entry `i` is the cursor `(i + 1) * STRIDE` items into the rest.
/// The list's own known prefix is already directly addressable.
#[derive(Default, Debug)]
pub(super) struct Index(Mutex<Vec<(Weak<ListData>, usize)>>);

impl Index {
    /// Hold the lock only to read or publish a position. Other requests
    /// may reach the same position concurrently, through the same cells.
    fn start(&self, list: &List, prefix: usize, target: usize) -> Cursor {
        let entries = self.0.lock().expect("a list index is never poisoned");
        let n = ((target - prefix) / STRIDE).min(entries.len());
        if n != 0 {
            let (part, at) = &entries[n - 1];
            if let Some(part) = part.upgrade() {
                return Cursor {
                    part: List(part),
                    at: *at,
                    position: prefix + n * STRIDE,
                };
            }
        }
        Cursor {
            part: list.clone(),
            at: prefix,
            position: prefix,
        }
    }

    fn remember(&self, prefix: usize, cursor: &Cursor) {
        let mut entries = self.0.lock().expect("a list index is never poisoned");
        if (cursor.position - prefix) / STRIDE == entries.len() + 1 {
            entries.push((Arc::downgrade(&cursor.part.0), cursor.at));
        }
    }
}

impl List {
    /// The item at `target`, the end if sooner, or the cursor where an
    /// uncomputed rest stopped the search. Do not look past the item to
    /// check whether the list is finished.
    pub(crate) fn item(&self, target: usize) -> Result<Option<Lazy>, Cursor> {
        let Some(rest) = &self.0.rest else {
            return Ok(self.known().get(target).cloned());
        };
        if let Some(whole) = rest.whole.get() {
            return Ok(whole.known().get(target).cloned());
        }
        if let Some(item) = self.known().get(target) {
            return Ok(Some(item.clone()));
        }
        let prefix = self.known().len();
        let mut cursor = if target == usize::MAX || target - prefix < STRIDE {
            Cursor::new(self)
        } else {
            let index = rest.index.get_or_init(Box::default);
            let mut cursor = index.start(self, prefix, target);
            while target - cursor.position >= STRIDE {
                match cursor.reach(cursor.position + STRIDE) {
                    Ok(true) => index.remember(prefix, &cursor),
                    Ok(false) => return Ok(None),
                    Err(_) => return Err(cursor),
                }
            }
            cursor
        };
        match cursor.reach(target) {
            Ok(true) => Ok(Some(cursor.part.known()[cursor.at].clone())),
            Ok(false) => Ok(None),
            Err(_) => Err(cursor),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;

    #[test]
    fn shared_seek_positions_cover_only_the_requested_prefix_and_retain_no_slots() {
        let mut list = List::with_rest(Vec::new(), Some(Lazy::entry()));
        for i in (0..1024).rev() {
            list = List::with_rest(
                vec![Lazy::done(Value::from(i))],
                Some(Lazy::done(Value::List(list))),
            );
        }
        std::thread::scope(|scope| {
            for i in 0..4 {
                let list = &list;
                scope.spawn(move || {
                    for at in (i..512).step_by(4).rev() {
                        assert_eq!(list.get(at).unwrap().to_string(), at.to_string());
                    }
                });
            }
        });
        let rest = list.0.rest.as_ref().unwrap();
        assert!(rest.whole.get().is_none());
        let index = rest.index.get().unwrap();
        assert_eq!(index.0.lock().unwrap().len(), (511 - 1) / STRIDE);
        assert_eq!(index.start(&list, 1, 510).position(), 1 + 15 * STRIDE);
        let first = index.0.lock().unwrap()[0].0.clone();
        drop(list);
        assert!(first.upgrade().is_none());
    }
}
