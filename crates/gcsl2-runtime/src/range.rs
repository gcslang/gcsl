//! Arithmetic for integer ranges. Ordinary ranges stay inline in Value.
//! Only a stride other than one needs the extra allocation.

use std::fmt;
use std::sync::Arc;

use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::{Signed, Zero};

use crate::{ErrorKind, Int, Range, Value};

/// The bounds of a range and the nonzero step between consecutive items.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SteppedRange {
    /// The bounds as written, even when the final item misses the end.
    pub bounds: Range,
    by: Int,
}

impl Range {
    /// Gives this range a step, or returns `None` for a step of zero.
    pub fn stepped(self, by: Int) -> Option<Value> {
        (!by.is_zero()).then(|| SteppedRange { bounds: self, by }.into_value())
    }
}

impl Value {
    /// The written bounds and signed step of a range, including ordinary
    /// ranges whose step is one. Looks through a distinct type's mark.
    pub fn range_parts(&self) -> Option<(&Range, &Int)> {
        static ONE: Int = Int::ONE;
        match self.plain_ref() {
            Value::Range(bounds) => Some((bounds, &ONE)),
            Value::SteppedRange(range) => Some((&range.bounds, &range.by)),
            _ => None,
        }
    }

    pub(crate) fn into_range(self) -> SteppedRange {
        match self.plain() {
            Value::Range(bounds) => SteppedRange {
                bounds,
                by: Int::ONE,
            },
            Value::SteppedRange(range) => Arc::unwrap_or_clone(range),
            _ => unreachable!("the checker guarantees a range"),
        }
    }
}

impl fmt::Display for SteppedRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.by == Int::ONE {
            self.bounds.fmt(f)
        } else {
            write!(f, "({}).step({})", self.bounds, self.by)
        }
    }
}

impl SteppedRange {
    /// How far to advance after each item.
    pub fn by(&self) -> &Int {
        &self.by
    }

    pub(crate) fn into_value(self) -> Value {
        if self.by == Int::ONE {
            Value::Range(self.bounds)
        } else {
            Value::SteppedRange(Arc::new(self))
        }
    }

    // Hosts and custom index implementations can supply an open range.
    pub(crate) fn ends(&self) -> Result<(&Int, &Int), ErrorKind> {
        let start = self
            .bounds
            .start
            .as_ref()
            .ok_or_else(|| ErrorKind::Aborted(Some("the range has no start".into())))?;
        let end = self
            .bounds
            .end
            .as_ref()
            .ok_or_else(|| ErrorKind::Aborted(Some("the range has no end".into())))?;
        Ok((start, end))
    }

    /// Advance a bounded range in place. The last step can cross the
    /// integer limit, in which case there cannot be another item.
    pub(crate) fn pop(&mut self) -> Option<Int> {
        let start = self.bounds.start.as_mut()?;
        let end = self.bounds.end.as_ref()?;
        let ordering = (*start).cmp(end);
        let before = if self.by.is_negative() {
            ordering.is_gt()
        } else {
            ordering.is_lt()
        };
        if !(before || self.bounds.inclusive && ordering.is_eq()) {
            return None;
        }
        match start.add(&self.by) {
            Ok(next) => Some(std::mem::replace(start, next)),
            Err(_) => {
                self.bounds.inclusive = false;
                self.bounds.end = Some(start.clone());
                Some(start.clone())
            }
        }
    }

    // The distance between two legal endpoints can need one extra bit.
    // Limit the returned Int, never the intermediate distance or offset.
    pub(crate) fn count(&self) -> Result<BigInt, ErrorKind> {
        let (start, end) = self.ends()?;
        let mut distance = end.to_big() - start.to_big();
        if self.by.is_negative() {
            distance = -distance;
        }
        if distance.is_negative() {
            return Ok(BigInt::zero());
        }
        if self.bounds.inclusive {
            distance += 1;
        }
        Ok(distance.div_ceil(&self.by.to_big().abs()))
    }

    pub(crate) fn get(&self, index: &Int) -> Result<Option<Int>, ErrorKind> {
        let len = self.count()?;
        let mut at = index.to_big();
        if index.is_negative() {
            at += &len;
        }
        if at.is_negative() || at >= len {
            return Ok(None);
        }
        let (start, _) = self.ends()?;
        Ok(Some(Int::from_big(start.to_big() + at * self.by.to_big())?))
    }

    pub(crate) fn contains(&self, item: &Int) -> Result<bool, ErrorKind> {
        // A host can omit the end. As with the short-circuiting prelude
        // test, an item before the start does not need that bound.
        if let Some(start) = &self.bounds.start
            && if self.by.is_negative() {
                item > start
            } else {
                item < start
            }
        {
            return Ok(false);
        }
        let (start, end) = self.ends()?;
        let inside = if self.by.is_negative() {
            item > end || self.bounds.inclusive && item == end
        } else {
            item < end || self.bounds.inclusive && item == end
        };
        Ok(inside
            && (self.by == Int::ONE
                || (item.to_big() - start.to_big()).is_multiple_of(&self.by.to_big())))
    }
}
