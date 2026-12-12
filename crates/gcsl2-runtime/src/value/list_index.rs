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

#[derive(Default, Debug)]
pub(super) struct Index {
    /// Entry `i` is the cursor `(i + 1) * STRIDE` items into the rest.
    /// The list's own known prefix is already directly addressable.
    entries: Mutex<Vec<(Weak<ListData>, usize)>>,
    /// The last part at which a reader found an uncomputed rest. A
    /// sequential reader can advance far beyond all indexed positions.
    pending: Mutex<Weak<ListData>>,
}

impl Index {
    /// Hold the lock only to read or publish a position. Other requests
    /// may reach the same position concurrently, through the same cells.
    fn start(&self, list: &List, prefix: usize, target: usize) -> Cursor {
        let entries = self.entries.lock().expect("a list index is never poisoned");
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
        let mut entries = self.entries.lock().expect("a list index is never poisoned");
        if (cursor.position - prefix) / STRIDE == entries.len() + 1 {
            entries.push((Arc::downgrade(&cursor.part.0), cursor.at));
        }
    }

    fn stopped_at(&self, part: &List) {
        *self.pending.lock().expect("a list index is never poisoned") = Arc::downgrade(&part.0);
    }

    /// A slice or skip first checks whether it can use a flat view.
    /// Resume that check where it last stopped. A concurrent reader may
    /// have moved the checkpoint since then. Each rest is immutable once
    /// computed, so even an older checkpoint gives the same answer.
    pub(super) fn unfinished(&self) -> bool {
        let pending = self
            .pending
            .lock()
            .expect("a list index is never poisoned")
            .upgrade();
        let Some(part) = pending else { return false };
        let mut cursor = Cursor::new(&List(part));
        if cursor.reach(usize::MAX).is_ok() {
            return false;
        }
        self.stopped_at(&cursor.part);
        true
    }
}

impl List {
    /// Short chains need no index and no extra allocation.
    pub(super) fn stopped_after(&self, parts: usize, last: &List) {
        if parts >= STRIDE
            && let Some(rest) = &self.0.rest
        {
            rest.index.get_or_init(Box::default).stopped_at(last);
        }
    }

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
            // A large flat tail can already address the target directly.
            // Don't fill the index with positions in that same block.
            if cursor.part.rest().is_none()
                || target - cursor.position < cursor.part.known_len() - cursor.at
            {
                break;
            }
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
    fn a_flat_tail_needs_only_one_checkpoint_even_for_out_of_range_seeks() {
        let items = (0..4096)
            .map(|i| Lazy::done(Value::from(i)))
            .collect::<Vec<_>>();
        let list = List::with_rest(Vec::new(), Some(Lazy::done(Value::List(List::new(items)))));
        assert_eq!(list.get(3891).unwrap().to_string(), "3891");
        assert!(list.get(4096).is_none());
        let index = list.0.rest.as_ref().unwrap().index.get().unwrap();
        assert_eq!(index.entries.lock().unwrap().len(), 1);
    }

    #[test]
    fn pending_length_checkpoints_follow_the_reached_prefix_without_owning_it() {
        let first = Lazy::entry();
        let second = Lazy::entry();
        let list = partial(first.clone());
        assert_eq!(list.len(), None);
        let index = list.0.rest.as_ref().unwrap().index.get().unwrap();
        assert!(index.entries.lock().unwrap().is_empty());
        let part = index.pending.lock().unwrap().clone();
        assert!(List(part.upgrade().unwrap()).rest().unwrap().same(&first));
        *first.lock() = State::running(place(1), RunId::new());
        first.fill(Value::List(partial(second.clone())));
        assert_eq!(list.len(), None);
        let later = index.pending.lock().unwrap().clone();
        assert!(List(later.upgrade().unwrap()).rest().unwrap().same(&second));
        *second.lock() = State::running(place(2), RunId::new());
        second.fill(Value::List(List::new(Vec::new())));
        assert_eq!(list.len(), Some(2048));
        drop(first);
        drop(list);
        assert!(part.upgrade().is_none());
        assert!(later.upgrade().is_none());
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
        assert_eq!(index.entries.lock().unwrap().len(), (511 - 1) / STRIDE);
        assert_eq!(index.start(&list, 1, 510).position(), 1 + 15 * STRIDE);
        let first = index.entries.lock().unwrap()[0].0.clone();
        drop(list);
        assert!(first.upgrade().is_none());
    }
}
