//! Seeking in a list whose length is still unknown.
//!
//! Filtering and pulling often deliver one item per rest. Starting a
//! cursor at the head for every index, slice or skip makes a loop
//! quadratic, even when it never asks for an item twice. Remember a
//! position every STRIDE items reached by seeking. A cursor can then
//! skip the reached prefix with a single lookup. Seek positions are
//! weak. Repeated bounded slices can also share blocks of reached slots.

use std::sync::{Arc, Mutex, Weak};

use super::{Cursor, Lazy, List, ListData, Next};

const STRIDE: usize = 32;

#[derive(Default, Debug)]
pub(super) struct Index {
    /// Entry `i` is the cursor `(i + 1) * STRIDE` items into the rest.
    /// The list's own known prefix is already directly addressable.
    entries: Mutex<Vec<(Weak<ListData>, usize)>>,
    /// The last part at which a reader found an uncomputed rest. A
    /// sequential reader can advance far beyond all indexed positions.
    pending: Mutex<Weak<ListData>>,
    /// Repeated slices with the same lower bound, as in `xs[..=i]`.
    /// Remember only the bound on the first such read. Later reads
    /// share the blocks of one immutable, rest-free list. Like the
    /// finished list, this holds only slots already owned by the chain.
    range: Mutex<Option<ReachedRange>>,
}

#[derive(Debug)]
struct ReachedRange {
    from: usize,
    items: Option<List>,
}

impl Index {
    /// Once the whole list is cached, all slices use that instead.
    pub(super) fn forget_range(&self) {
        let old = self
            .range
            .lock()
            .expect("a list index is never poisoned")
            .take();
        drop(old);
    }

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
    fn reached_position(&self, position: usize) -> Cursor {
        let mut cursor = self.cursor_near(position);
        let found = cursor.reach(position);
        debug_assert!(matches!(found, Ok(true)), "the list was reached");
        cursor
    }

    /// The slots in `from..to`, after reaching the last one. A slice
    /// within one part needs only a view. A slice across parts collects
    /// slots into its own blocks, so it keeps no rest or other items.
    pub(crate) fn reached_slice(&self, from: usize, to: usize) -> List {
        if from >= to {
            return List::new(Vec::new());
        }
        let cursor = self.reached_position(from);
        let (part, at) = cursor.part();
        let len = to - from;
        if len <= part.known_len() - at {
            return part.known_range(at, at + len, None);
        }
        let Some(rest) = &self.0.rest else {
            unreachable!("only a list with a rest has several parts")
        };
        let Some(index) = rest.index.get().filter(|_| len >= STRIDE) else {
            return cursor.collect_slots(len);
        };
        // Don't hold a lock while seeking, making blocks or dropping the
        // previous range. A racing reader can only affect how much work
        // we reuse. Never cache a view as it could hold this list itself.
        let previous = {
            let mut cached = index.range.lock().expect("a list index is never poisoned");
            match &*cached {
                Some(range) if range.from == from => range.items.clone(),
                _ => {
                    let old = cached.replace(ReachedRange { from, items: None });
                    drop(cached);
                    drop(old);
                    return cursor.collect_slots(len);
                }
            }
        };
        let result = match previous {
            Some(prefix) if prefix.known_len() == len => return prefix,
            Some(prefix) if prefix.known_len() < len => {
                let start = from + prefix.known_len();
                let tail = self.reached_position(start);
                prefix
                    .appended(&tail.collect_slots(to - start))
                    .expect("no rest")
            }
            _ => cursor.collect_slots(len),
        };
        let mut cached = index.range.lock().expect("a list index is never poisoned");
        if let Some(range) = &mut *cached
            && range.from == from
            && rest.whole.get().is_none()
        {
            let old = range.items.replace(result.clone());
            drop(cached);
            drop(old);
        }
        result
    }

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

impl Cursor {
    /// Copy references to slots already reached, without reading ahead.
    fn collect_slots(mut self, len: usize) -> List {
        let mut items = Vec::with_capacity(len);
        while items.len() < len {
            let Next::Item(item) = self.next() else {
                unreachable!("the list was reached as far as the slice takes")
            };
            items.push(item);
        }
        List::new(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;
    use crate::lazy::{RunId, State};
    use crate::operation::tests::place;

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

    fn cached_range(index: &Index) -> Option<List> {
        index.range.lock().unwrap().as_ref()?.items.clone()
    }

    #[test]
    fn growing_slices_share_blocks_and_keep_neither_the_source_nor_its_rest() {
        let list = partial(Lazy::entry());
        let source = Arc::downgrade(&list.0);
        assert_eq!(list.len(), None);
        let index = list.0.rest.as_ref().unwrap().index.get().unwrap();
        let first = list.reached_slice(7, 70);
        assert!(cached_range(index).is_none());
        let previous = list.reached_slice(7, 71);
        let next = list.reached_slice(7, 72);
        // The next 65-slot result holds the 64-slot block as is.
        assert_eq!(Arc::strong_count(&previous.0), 2);
        let again = list.reached_slice(7, 72);
        assert!(Arc::ptr_eq(&again.0, &next.0));
        for slice in [&first, &previous, &next] {
            for (i, slot) in slice.known().iter().enumerate() {
                assert!(slot.same(&list.item(i + 7).unwrap().unwrap()));
            }
            assert!(slice.rest().is_none());
        }
        let part = index.pending.lock().unwrap().clone();
        drop(list);
        assert!(source.upgrade().is_none());
        assert!(part.upgrade().is_none());
        assert_eq!(next.get(64).unwrap().to_string(), "71");
        assert!(previous.get(64).is_none());
    }

    #[test]
    fn concurrent_slices_keep_their_own_bounds_while_the_source_finishes() {
        let pending = Lazy::entry();
        *pending.lock() = State::running(place(2), RunId::new());
        let list = partial(pending.clone());
        assert_eq!(list.len(), None);
        let index = list.0.rest.as_ref().unwrap().index.get().unwrap();
        for end in [255, 256, 257, 1024, 64, 65] {
            let slice = list.reached_slice(0, end);
            assert_eq!(slice.len(), Some(end));
            assert_eq!(
                slice.get(end - 1).unwrap().to_string(),
                (end - 1).to_string()
            );
        }
        assert!(cached_range(index).is_some());
        std::thread::scope(|scope| {
            for from in [0, 0, 1, 32] {
                let list = &list;
                scope.spawn(move || {
                    for to in (100..=1024).step_by(3) {
                        let slice = list.reached_slice(from, to);
                        assert_eq!(slice.len(), Some(to - from));
                        assert_eq!(slice.get(0).unwrap().to_string(), from.to_string());
                        assert_eq!(
                            slice.get(to - from - 1).unwrap().to_string(),
                            (to - 1).to_string()
                        );
                    }
                });
            }
            pending.fill(Value::List(List::new(Vec::new())));
            assert_eq!(list.len(), Some(1024));
        });
        assert!(cached_range(index).is_none());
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
