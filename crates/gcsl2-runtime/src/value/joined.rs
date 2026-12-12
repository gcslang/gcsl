//! Appending to an immutable list without copying its entire prefix.
//!
//! Keep appended blocks in strictly decreasing size classes (the integer
//! part of log2 of the number of slots). Merge the suffix of blocks
//! whose class is no larger than the incoming block's. Each slot copied
//! from such a block moves up at least one class. Thus appending one item
//! at a time copies O(n log n) slots in total, and each version holds at
//! most one pointer per class. No block is itself a join, so releasing a
//! chain of versions does not recurse through earlier versions. Wide
//! sliding windows also need to remove from the front. They use a
//! second set of blocks in the opposite order, see [`List::shifted`].

use std::sync::{Arc, OnceLock, Weak};

use super::{Cursor, Known, Lazy, List, ListData, Value};

/// Small joins are cheaper as a single allocation of slots.
const SMALL: usize = 32;

#[derive(Debug)]
pub(super) struct Joined {
    /// Each block owns its slots and has no rest.
    blocks: Vec<List>,
    /// Number of leading blocks being consumed by a sliding window.
    front: usize,
    pub(super) len: usize,
    /// Built only for readers that need a contiguous slice.
    flat: OnceLock<Box<[Lazy]>>,
}

impl Joined {
    /// The contents of these blocks followed by the incoming slots.
    fn collect(blocks: &[List], items: &[Lazy], len: usize) -> Box<[Lazy]> {
        let mut result = Vec::with_capacity(len);
        for block in blocks {
            result.extend_from_slice(block.known());
        }
        result.extend_from_slice(items);
        result.into_boxed_slice()
    }

    /// The known items of a list as one flat block. Don't retain a
    /// view's base, a rest, or another join.
    fn block(list: &List) -> List {
        if matches!(list.0.known, Known::One(_) | Known::Pair(_) | Known::Own(_))
            && list.rest().is_none()
        {
            list.clone()
        } else {
            List::new(list.known().to_vec())
        }
    }

    /// How many blocks can stay, and the size of the new last block.
    fn merge_suffix(blocks: &[List], mut tail: usize) -> (usize, usize) {
        let mut keep = blocks.len();
        while keep > 0 {
            let size = blocks[keep - 1].known_len();
            if size.ilog2() > tail.ilog2() {
                break;
            }
            tail += size;
            keep -= 1;
        }
        (keep, tail)
    }

    fn append(left: &List, right: &List) -> Known {
        let len = left.known_len() + right.known_len();
        let blocks = match &left.0.known {
            Known::Joined(joined) if joined.front == 0 => &joined.blocks[..],
            _ => std::slice::from_ref(left),
        };
        let (keep, tail) = Self::merge_suffix(blocks, right.known_len());
        if len <= SMALL || keep == 0 {
            return Known::Own(Self::collect(blocks, right.known(), len));
        }
        let mut next = Vec::with_capacity(keep + 1);
        next.extend(blocks[..keep].iter().map(Self::block));
        next.push(if keep == blocks.len() {
            Self::block(right)
        } else {
            List::new(Self::collect(&blocks[keep..], right.known(), tail))
        });
        Known::Joined(Box::new(Self {
            blocks: next,
            front: 0,
            len,
            flat: OnceLock::new(),
        }))
    }

    pub(super) fn slots(&self) -> &[Lazy] {
        self.flat
            .get_or_init(|| Self::collect(&self.blocks, &[], self.len))
    }

    pub(super) fn get(&self, mut at: usize) -> Option<&Lazy> {
        if let Some(items) = self.flat.get() {
            return items.get(at);
        }
        for block in &self.blocks {
            let items = block.known();
            if at < items.len() {
                return Some(&items[at]);
            }
            at -= items.len();
        }
        None
    }

    pub(super) fn depth(&self) -> u32 {
        self.blocks
            .iter()
            .map(List::viewed_depth)
            .max()
            .unwrap_or(0)
    }

    pub(super) fn take_parts(&mut self, parts: &mut Vec<Lazy>) {
        if let Some(flat) = self.flat.take() {
            // The flat copy keeps every slot alive while the blocks go.
            self.blocks.clear();
            parts.extend(flat.into_vec());
            return;
        }
        for block in self.blocks.drain(..) {
            Value::List(block).into_parts(parts);
        }
    }
}

/// A hint for the next window. Nothing here owns a slot, or forms part
/// of the rest's recipe. If either part has gone away the original
/// cursor in that recipe still suffices to gather the whole window.
pub(crate) struct PreviousWindow {
    window: Weak<ListData>,
    end: Weak<ListData>,
    at: usize,
}

impl PreviousWindow {
    pub(crate) fn after(window: &List, end: &Cursor) -> Option<Arc<Self>> {
        (window.known_len() > SMALL).then(|| {
            Arc::new(Self {
                window: Arc::downgrade(&window.0),
                end: Arc::downgrade(&end.part.0),
                at: end.at,
            })
        })
    }

    pub(crate) fn resume(&self) -> Option<(List, Cursor)> {
        let window = List(self.window.upgrade()?);
        let end = List(self.end.upgrade()?);
        Some((window, Cursor::at(&end, self.at)))
    }
}

impl List {
    /// Discard the first slot of a wide window and add one at the back.
    /// Consume the front blocks from the left, splitting a block into
    /// increasing powers of two when we first touch it. Grow the rear by
    /// appending as usual. Once per window width the rear becomes a new
    /// single front block. Each slot is copied O(log width) times over
    /// all the windows that contain it. No window holds any extra slot.
    pub(crate) fn shifted(&self, item: Lazy) -> Self {
        let (blocks, front) = match &self.0.known {
            Known::One(_) | Known::Pair(_) | Known::Own(_) => (std::slice::from_ref(self), 1),
            Known::Joined(joined) if joined.front > 0 => (&joined.blocks[..], joined.front),
            _ => unreachable!("only a window is shifted"),
        };
        let len = self.known_len();
        let mut remaining = &blocks[0].known()[1..];
        if remaining.is_empty() && front == 1 {
            return List::new(Joined::collect(&blocks[1..], &[item], len));
        }
        let (keep, tail) = Joined::merge_suffix(&blocks[front..], 1);
        let mut next = Vec::with_capacity(front + keep + remaining.len().count_ones() as usize);
        while !remaining.is_empty() {
            let size = 1 << remaining.len().trailing_zeros();
            next.push(List::new(remaining[..size].to_vec()));
            remaining = &remaining[size..];
        }
        next.extend_from_slice(&blocks[1..front]);
        let split = next.len();
        next.extend_from_slice(&blocks[front..front + keep]);
        next.push(List::new(Joined::collect(
            &blocks[front + keep..],
            &[item],
            tail,
        )));
        Self::made(
            Known::Joined(Box::new(Joined {
                blocks: next,
                front: split,
                len,
                flat: OnceLock::new(),
            })),
            None,
        )
    }

    /// Append the right list's known slots and retain its rest. If the
    /// left list's length isn't known, the evaluator needs a lazy join.
    pub(crate) fn appended(&self, right: &Self) -> Option<Self> {
        let left = match &self.0.rest {
            None => self,
            Some(rest) => {
                self.finished()?;
                rest.whole.get().expect("a finished list keeps its items")
            }
        };
        if left.known_len() == 0 {
            return Some(right.clone());
        }
        if right.known_len() == 0 {
            return Some(match right.rest() {
                None => left.clone(),
                Some(rest) => left.known_from(0, Some(rest.clone())),
            });
        }
        Some(Self::made(
            Joined::append(left, right),
            right.rest().cloned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Next;

    fn numbers(from: i64, count: i64) -> List {
        List::new(
            (from..from + count)
                .map(|i| Lazy::done(Value::from(i)))
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn windows_share_their_overlap_across_multiple_turnovers() {
        let slots = numbers(0, 2048);
        for width in [33, 63, 64, 65, 100, 127, 256, 400] {
            let mut window = List::new(slots.known()[..width].to_vec());
            let mut copied = 0;
            for start in 1..=width * 3 {
                let last = start + width - 1;
                let next = window.shifted(slots.known()[last].clone());
                assert_eq!(next.len(), Some(width));
                assert_eq!(next.held_depth(), 0);
                for i in 0..width {
                    assert!(next.known_item(i).unwrap().same(&slots.known()[start + i]));
                }
                if let Known::Joined(joined) = &next.0.known {
                    assert!(joined.flat.get().is_none());
                    assert!(joined.blocks.len() <= 2 * (width.ilog2() as usize + 1));
                    for block in &joined.blocks {
                        if Arc::strong_count(&block.0) == 1 {
                            copied += block.known_len();
                        }
                    }
                } else {
                    assert_eq!(start % width, 0);
                    copied += width;
                }
                if start % width == 1 {
                    let longer = next.appended(&numbers(999, 1)).unwrap();
                    assert_eq!(longer.len(), Some(width + 1));
                    assert_eq!(longer.get(width).unwrap().to_string(), "999");
                    assert!(longer.known()[0].same(&slots.known()[start]));
                }
                window = next;
            }
            assert!(copied <= width * 3 * (2 * width.ilog2() as usize + 2));
        }
    }

    #[test]
    fn a_window_hint_neither_keeps_its_slots_nor_the_source_alive() {
        let source = numbers(0, 256);
        let window = List::new(source.known()[..100].to_vec());
        let hint = PreviousWindow::after(&window, &Cursor::at(&source, 100)).unwrap();
        let Next::Item(item) = hint.resume().unwrap().1.next() else {
            panic!("a next item")
        };
        assert!(item.same(&source.known()[100]));
        drop(window);
        assert!(hint.resume().is_none());
        drop(source);
        assert!(hint.end.upgrade().is_none());
    }

    #[test]
    fn appends_share_blocks_without_flattening_for_depth_length_or_indexing() {
        let first = numbers(0, 1024);
        let mut list = first.clone();
        for i in 1024..2047 {
            list = list.appended(&numbers(i, 1)).unwrap();
            assert_eq!(list.held_depth(), 0);
            assert_eq!(list.len(), Some(i as usize + 1));
            assert_eq!(list.get(i as usize).unwrap().to_string(), i.to_string());
            let Known::Joined(joined) = &list.0.known else {
                panic!("a join")
            };
            assert!(Arc::ptr_eq(&joined.blocks[0].0, &first.0));
            assert!(joined.flat.get().is_none());
            assert!(joined.blocks.len() <= 11);
        }
        // The final carry merges all blocks. The preceding list, and
        // views and copies of it, still contain the very same slots.
        let all = list.appended(&numbers(2047, 1)).unwrap();
        let view = list.slice(1000, 1500);
        for (at, item) in view.known().iter().enumerate() {
            assert!(item.same(&all.known()[at + 1000]));
        }
        assert_eq!(list.len(), Some(2047));
        assert_eq!(all.len(), Some(2048));
    }

    #[test]
    fn a_view_across_blocks_reads_only_its_range_without_flattening_the_join() {
        let list = numbers(0, 1024).appended(&numbers(1024, 17)).unwrap();
        let view = list.slice(995, 1041).slice(25, 35);
        assert_eq!(view.len(), Some(10));
        assert_eq!(view.get(0).unwrap().to_string(), "1020");
        assert_eq!(view.get(9).unwrap().to_string(), "1029");
        assert!(view.get(10).is_none());
        assert!(view.get(usize::MAX).is_none());
        let mut cursor = Cursor::new(&view);
        for i in 1020..1030 {
            let Next::Item(item) = cursor.next() else {
                panic!("a known item")
            };
            assert_eq!(item.value().unwrap().to_string(), i.to_string());
        }
        assert!(matches!(cursor.next(), Next::End));
        let Known::Joined(joined) = &list.0.known else {
            panic!("a join")
        };
        assert!(joined.flat.get().is_none());
    }

    #[test]
    fn variable_width_appends_views_and_empty_lists_preserve_order() {
        let mut list = List::new(Vec::new());
        let mut start = 0;
        for width in [0, 2, 50, 37, 0, 15, 11, 9, 200, 3, 0, 2, 1, 5, 1] {
            let next = numbers(start - 1, width + 2).slice(1, width as usize + 1);
            list = list.appended(&next).unwrap();
            start += width;
            assert_eq!(list.len(), Some(start as usize));
            if let Known::Joined(joined) = &list.0.known {
                for blocks in joined.blocks.windows(2) {
                    assert!(blocks[0].known_len().ilog2() > blocks[1].known_len().ilog2());
                }
            }
        }
        for i in 0..start as usize {
            assert_eq!(list.get(i).unwrap().to_string(), i.to_string());
        }
        assert!(list.get(start as usize).is_none());
    }

    #[test]
    fn a_join_can_end_in_a_lazy_rest() {
        let rest = Lazy::entry();
        let left = numbers(0, 100);
        let right = numbers(100, 5).known_from(0, Some(rest.clone()));
        let joined = left.appended(&right).unwrap();
        assert_eq!(joined.get(102).unwrap().to_string(), "102");
        assert_eq!(joined.len(), None);
        assert!(joined.rest().unwrap().same(&rest));
        assert!(joined.appended(&left).is_none());
        assert!(
            left.appended(&List::with_rest(Vec::new(), Some(rest.clone())))
                .unwrap()
                .rest()
                .unwrap()
                .same(&rest)
        );
    }
}
