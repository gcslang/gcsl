//! The lists still to come after a spread whose length is unknown.
//!
//! Each reached part makes another rest. Copying the entire suffix
//! into each rest and again into its kept recipe would be quadratic.
//! A shared suffix also lets an iterator release consumed lists.

use std::sync::Arc;

use crate::lazy::{Lazy, dismantle};
use crate::value::{List, Value};

#[derive(Clone, Default)]
pub(crate) struct JoinTail(Option<Arc<Part>>);

struct Part {
    list: List,
    then: JoinTail,
    len: usize,
    /// The depth of this suffix if none of its lists has a rest. A
    /// rest's depth and failure state can change as it is computed.
    fixed_depth: Option<u32>,
}

impl JoinTail {
    pub(crate) fn new(parts: impl DoubleEndedIterator<Item = List>) -> Self {
        parts.rev().fold(Self::default(), |then, list| {
            let fixed_depth = match &then.0 {
                Some(part) => part.fixed_depth,
                None => Some(0),
            }
            .filter(|_| list.rest().is_none())
            .map(|depth| depth.max(list.held_depth()));
            Self(Some(Arc::new(Part {
                len: then.len() + 1,
                list,
                then,
                fixed_depth,
            })))
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |part| part.len)
    }

    pub(crate) fn split_first(&self) -> Option<(&List, &Self)> {
        self.0.as_ref().map(|part| (&part.list, &part.then))
    }

    fn parts(&self) -> impl Iterator<Item = &Part> {
        std::iter::successors(self.0.as_deref(), |part| part.then.0.as_deref())
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &List> {
        self.parts().map(|part| &part.list)
    }

    pub(crate) fn may_fail(&self) -> bool {
        self.parts()
            .take_while(|part| part.fixed_depth.is_none())
            .any(|part| part.list.rest().is_some_and(Lazy::may_fail))
    }

    pub(super) fn held_depth(&self) -> u32 {
        let mut depth = 0;
        for part in self.parts() {
            if let Some(fixed) = part.fixed_depth {
                return depth.max(fixed);
            }
            depth = depth.max(part.list.held_depth());
        }
        depth
    }

    /// Take the unshared prefix iteratively, including when several
    /// threads release references at the same time.
    pub(super) fn take_inputs(&mut self, taken: &mut Vec<Lazy>) {
        let mut next = self.0.take();
        while let Some(mut part) = next.and_then(Arc::into_inner) {
            next = part.then.0.take();
            taken.extend(Value::List(part.list).into_parts());
        }
    }
}

impl Drop for JoinTail {
    fn drop(&mut self) {
        let mut taken = Vec::new();
        self.take_inputs(&mut taken);
        dismantle(taken);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lazy::{RunId, State};
    use crate::operation::tests::place;

    #[test]
    fn a_pending_rest_in_a_shared_suffix_remains_live() {
        let pending = Lazy::entry();
        let items = [
            List::new(Vec::new()),
            List::with_rest(Vec::new(), Some(pending.clone())),
            List::new(vec![Lazy::done(Value::from(10))]),
        ];
        let then = JoinTail::new(items.into_iter());
        let (_, suffix) = then.split_first().unwrap();
        assert!(then.may_fail());
        pending.set_depth(8);
        assert_eq!(suffix.held_depth(), 8);
        *pending.lock() = State::running(place(0), RunId::new());
        pending.fill(Value::List(List::new(Vec::new())));
        assert!(!then.may_fail());
        assert!(!suffix.may_fail());
        pending.set_depth(0);
        assert_eq!(then.held_depth(), 0);
    }

    #[test]
    fn a_long_shared_suffix_drops_iteratively_and_releases_the_consumed_prefix() {
        let slot = Lazy::entry();
        let observer = slot.downgrade();
        let empty = List::new(Vec::new());
        let parts =
            std::iter::once(List::new(vec![slot])).chain(std::iter::repeat_n(empty, 100_000));
        let then = JoinTail::new(parts);
        let (_, suffix) = then.split_first().unwrap();
        let suffix = suffix.clone();
        assert_eq!(then.len(), 100_001);
        drop(then);
        assert!(observer.upgrade().is_none());
        assert_eq!(suffix.iter().count(), 100_000);
        drop(suffix);
    }
}
