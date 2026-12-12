//! Seeking in a list whose length is still unknown.
//!
//! Filtering and pulling often deliver one item per rest. Starting a
//! cursor at the head for every index, slice or skip makes a loop
//! quadratic, even when it never asks for an item twice. Remember a
//! position every STRIDE items reached by seeking. A cursor can then
//! skip the reached prefix with a single lookup. The index neither
//! forces a rest nor owns a slot.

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

    /// A slice or skip first checks whether it can use a flat view.
    /// Prove the list unfinished from the last checkpoint without
    /// walking the reached prefix all over again.
    pub(super) fn unfinished(&self, list: &List) -> bool {
        let mut cursor = self.start(list, list.known_len(), usize::MAX);
        cursor.reach(usize::MAX).is_err()
    }
}

impl List {
    /// A cursor positioned at or before `target`, ready to reach it.
    /// Advance the shared index in whole strides, stopping early at the
    /// end or where a rest still needs computing. A request for the end
    /// alone does not need an index.
    pub(crate) fn cursor_near(&self, target: usize) -> Cursor {
        let Some(rest) = &self.0.rest else {
            return Cursor::new(self);
        };
        let prefix = self.known_len();
        if target == usize::MAX
            || target.saturating_sub(prefix) < STRIDE
            || rest.whole.get().is_some()
        {
            return Cursor::new(self);
        }
        let index = rest.index.get_or_init(Box::default);
        let mut cursor = index.start(self, prefix, target);
        while target - cursor.position >= STRIDE {
            if !matches!(cursor.reach(cursor.position + STRIDE), Ok(true)) {
                break;
            }
            index.remember(prefix, &cursor);
        }
        cursor
    }

    /// The item at `target`, the end if sooner, or the cursor where an
    /// uncomputed rest stopped the search. Do not look past the item to
    /// check whether the list is finished.
    pub(crate) fn item(&self, target: usize) -> Result<Option<Lazy>, Cursor> {
        let Some(rest) = &self.0.rest else {
            return Ok(self.known_item(target).cloned());
        };
        if let Some(whole) = rest.whole.get() {
            return Ok(whole.known().get(target).cloned());
        }
        if let Some(item) = self.known_item(target) {
            return Ok(Some(item.clone()));
        }
        let mut cursor = self.cursor_near(target);
        match cursor.reach(target) {
            Ok(true) => Ok(cursor.part.known_item(cursor.at).cloned()),
            Ok(false) => Ok(None),
            Err(_) => Err(cursor),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;
    use crate::lazy::{RunId, State};
    use crate::operation::tests::place;
    use crate::value::Next;

    fn partial(pending: Lazy) -> List {
        let mut list = List::with_rest(Vec::new(), Some(pending));
        for i in (0..1024).rev() {
            list = List::with_rest(
                vec![Lazy::done(Value::from(i))],
                Some(Lazy::done(Value::List(list))),
            );
        }
        list
    }

    #[test]
    fn a_seek_can_resume_after_another_reader_finishes_the_list() {
        let pending = Lazy::entry();
        *pending.lock() = State::running(place(0), RunId::new());
        let list = partial(pending.clone());
        let mut stopped = list.cursor_near(1050);
        assert!(matches!(stopped.reach(1050), Err(rest) if rest.same(&pending)));
        assert_eq!(stopped.position(), 1024);
        assert_eq!(list.len(), None);
        // Keep a checkpoint in the chain while the root and a suffix
        // acquire their flat caches. Readers may see either partition.
        let mut earlier = list.cursor_near(650);
        let suffix = earlier.part().0;
        let start = earlier.position();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let items = (1024..1100)
                    .map(|i| Lazy::done(Value::from(i)))
                    .collect::<Vec<_>>();
                pending.fill(Value::List(List::new(items)));
                assert_eq!(suffix.len(), Some(1100 - start));
                assert_eq!(list.len(), Some(1100));
            });
            for at in (0..1024).rev() {
                assert_eq!(list.get(at).unwrap().to_string(), at.to_string());
            }
        });
        for cursor in [&mut earlier, &mut stopped] {
            assert!(matches!(cursor.reach(1050), Ok(true)));
            let Next::Item(item) = cursor.next() else {
                panic!("an item in the added tail")
            };
            assert_eq!(item.value().unwrap().to_string(), "1050");
            assert!(matches!(cursor.reach(1100), Ok(false)));
        }
        assert_eq!(list.len(), Some(1100));
        assert_eq!(list.get(1099).unwrap().to_string(), "1099");
        assert!(list.get(1100).is_none());
    }

    #[test]
    fn shared_seek_positions_cover_only_the_requested_prefix_and_retain_no_slots() {
        let list = partial(Lazy::entry());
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
