//! Select positions from a bounded window. Unit strides keep using the
//! contiguous fast paths for list views and byte and text slices.

use super::{
    ErrorKind, EvalError, List, Machine, Next, NodeId, Range, Sequence, Span, Value, lists,
    slice_bounds,
};
use crate::{Int, SteppedRange};

pub(crate) struct SteppedSlice {
    from: usize,
    to: usize,
    step: usize,
    reverse: bool,
}

impl SteppedSlice {
    pub(crate) fn new(range: &Range, by: &Int, len: usize) -> Option<Self> {
        let reverse = by.is_negative();
        let (from, to) = if reverse {
            let bound = |value: &Int| {
                let at = value.to_i64()?;
                let i = if at < 0 {
                    i64::try_from(len).ok()? + at
                } else {
                    at
                };
                usize::try_from(i).ok().filter(|i| *i < len)
            };
            let to = match &range.start {
                Some(first) => bound(first)? + 1,
                None => len,
            };
            let from = match &range.end {
                Some(last) => bound(last)? + usize::from(!range.inclusive),
                None => 0,
            };
            if from > to {
                return None;
            }
            (from, to)
        } else {
            slice_bounds(range, len)?
        };
        let step = by
            .to_i64()
            .and_then(|by| usize::try_from(by.unsigned_abs()).ok())
            .unwrap_or(usize::MAX)
            .min(len.max(1));
        Some(Self {
            from,
            to,
            step,
            reverse,
        })
    }

    pub(crate) fn positions(
        &self,
    ) -> impl ExactSizeIterator<Item = usize> + DoubleEndedIterator + '_ {
        (0..(self.to - self.from).div_ceil(self.step)).map(|i| {
            if self.reverse {
                self.to - 1 - i * self.step
            } else {
                self.from + i * self.step
            }
        })
    }

    fn list(&self, list: &List) -> List {
        // Walk forward even for a descending result. A lazy list may
        // still be a chain of single items. Never compute skipped slots.
        let mut cursor = list.cursor_near(self.from);
        let mut items = Vec::with_capacity(self.positions().len());
        let take = |at| {
            let reached = cursor.reach(at);
            debug_assert!(matches!(reached, Ok(true)));
            let Next::Item(item) = cursor.next() else {
                unreachable!("apply_waits reached the slice")
            };
            items.push(item);
        };
        if self.reverse {
            self.positions().rev().for_each(take);
            items.reverse();
        } else {
            self.positions().for_each(take);
        }
        List::new(items)
    }
}

impl Machine<'_> {
    pub(super) fn stepped_slice(
        &mut self,
        sequence: Sequence,
        source: NodeId,
        base: Value,
        range: SteppedRange,
        span: Span,
    ) -> Result<Value, EvalError> {
        let select = |len| {
            SteppedSlice::new(&range.bounds, range.by(), len).ok_or_else(|| {
                EvalError::new(
                    ErrorKind::SliceOutOfRange {
                        range: Box::new(range.clone()),
                        sequence,
                        len,
                    },
                    span,
                )
            })
        };
        Ok(match base {
            Value::List(list) => {
                // With absolute bounds only a prefix is needed. A negative
                // bound or a bad direction already demanded the full length.
                let len = list.len().unwrap_or_else(|| {
                    lists::slice_target(&range.bounds, range.by()).saturating_add(1)
                });
                Value::List(select(len)?.list(&list))
            }
            Value::String(text) => {
                let cursor = self.text_cursor(source, &text);
                let slice = select(cursor.len)?;
                let chars = cursor.window(&text, slice.from, slice.to).chars();
                let result: String = if slice.reverse {
                    chars.rev().step_by(slice.step).collect()
                } else {
                    chars.step_by(slice.step).collect()
                };
                Value::String(result.into())
            }
            _ => unreachable!("the checker guarantees a list or a string"),
        })
    }
}
