//! Two calls can supply the same large dependency list in different
//! argument slots. Each slot remembers its own fingerprints. Share a few
//! recent contents fingerprints across slots, within one graph only.

use std::sync::{Arc, Mutex, OnceLock, Weak};

use super::{ListData, ObjectData, Value};
use crate::identity::Hash;
use crate::operation::Need;

const CAPACITY: usize = 8;
type Entry = (Container, Need, Hash);

#[derive(Default)]
pub(crate) struct Shared(OnceLock<Mutex<Vec<Entry>>>);

// A weak pointer keeps the address unique but no items or fields alive.
enum Container {
    List(Weak<ListData>),
    Object(Weak<ObjectData>),
}

impl Container {
    fn of(value: &Value) -> Option<Self> {
        // Avoid locking for small arguments. Never finish a list or
        // flatten a join to find out whether it is large.
        const MIN: usize = 64;
        match value {
            Value::List(list) => {
                let items = match &list.0.rest {
                    Some(rest) => rest.whole.get()?,
                    None => list,
                };
                (items.known_len() >= MIN).then(|| Self::List(Arc::downgrade(&items.0)))
            }
            Value::Object(object) if object.fields().len() >= MIN => {
                Some(Self::Object(Arc::downgrade(&object.0)))
            }
            // Marks are themselves part of a contents fingerprint.
            _ => None,
        }
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::List(a), Self::List(b)) => Weak::ptr_eq(a, b),
            (Self::Object(a), Self::Object(b)) => Weak::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Shared {
    /// A contents fingerprint proves that the container and its parts were
    /// prepared successfully to this depth. A shallower read proves less,
    /// and a deeper one need not give the same fingerprint.
    pub(crate) fn get(&self, value: &Value, need: Need) -> Option<Hash> {
        let entries = self.0.get()?;
        let container = Container::of(value)?;
        // Under contention fall back to the slot's own computation.
        let mut entries = entries.try_lock().ok()?;
        let at = entries.iter().rposition(|(held, depth, _)| {
            // Parts can nest. Comparing the static requests by address
            // keeps the work under this lock bounded even for deep needs.
            held.same(&container)
                && match (*depth, need) {
                    (Need::Parts(a), Need::Parts(b)) => std::ptr::eq(a, b),
                    _ => *depth == need,
                }
        })?;
        let last = entries.len() - 1;
        entries.swap(at, last);
        Some(entries[last].2)
    }

    pub(crate) fn keep(&self, value: &Value, need: Need, hash: Hash) {
        debug_assert_ne!(need, Need::Lazy);
        if let Some(container) = Container::of(value)
            && let Ok(mut entries) = self.0.get_or_init(Mutex::default).try_lock()
        {
            if entries.len() == CAPACITY {
                entries.remove(0);
            }
            entries.push((container, need, hash));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{Mark, MarkId, Marked};

    #[test]
    fn only_the_same_allocation_at_the_same_depth_shares_a_fingerprint() {
        let cache = Shared::default();
        let list = || Value::list((0..128).map(Value::from));
        let object = || Value::object((0..128).map(|i| (format!("field{i}"), Value::from(i))));
        for make in [list as fn() -> Value, object] {
            let value = make();
            cache.keep(&value, Need::Look, [1; 32]);
            cache.keep(&value, Need::Complete, [2; 32]);
            assert_eq!(cache.get(&value.clone(), Need::Look), Some([1; 32]));
            assert_eq!(cache.get(&value, Need::Complete), Some([2; 32]));
            assert_eq!(cache.get(&value, Need::Parts(&Need::Look)), None);
            assert_eq!(cache.get(&make(), Need::Complete), None);
            let mark = Mark::new_checked_elsewhere(MarkId::Distinct(0), "Package".into());
            let marked = Value::Marked(Arc::new(Marked::new(mark, value, None)));
            assert_eq!(cache.get(&marked, Need::Complete), None);
        }
    }

    #[test]
    fn repeated_misses_keep_neither_unbounded_entries_nor_parts_alive() {
        let cache = Shared::default();
        for i in 0..1000 {
            let value = Value::list((0..128).map(|_| Value::from(i)));
            let Value::List(list) = &value else {
                unreachable!()
            };
            let part = list.known()[0].downgrade();
            assert_eq!(cache.get(&value, Need::Complete), None);
            cache.keep(&value, Need::Complete, [0; 32]);
            drop(value);
            assert!(part.upgrade().is_none());
        }
        assert_eq!(cache.0.get().unwrap().lock().unwrap().len(), CAPACITY);
    }
}
