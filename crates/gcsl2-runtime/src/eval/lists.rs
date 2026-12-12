//! Lists whose length is not known: computing a list's rest, reaching a
//! position in a list, and comparing lists' lengths.
//!
//! Every task here that forces a rest pushes itself again first and forces
//! the rest last, as every task that forces must (see "Waiting" in the
//! module above), so that a strand cut while a rest is computed goes on
//! from the same task when it is taken up. A task's progress is a
//! [`Cursor`] it holds, which moves only over rests already computed, so
//! taking a task up again walks no part of a list twice.

use std::sync::Arc;

use gcsl2_diagnostics::Span;

use super::{Equal, Machine, Task, call_inputs, coerce, int, position};
use crate::Builtin;
use crate::error::{ErrorKind, EvalError, Sequence};
use crate::int::Int;
use crate::ir::{Coercion, NodeId, NodeKind, Program};
use crate::lazy::Lazy;
use crate::rest::{IteratorState, JoinTail, Step, calling_fails};
use crate::value::{Cursor, Function, List, Next, PreviousWindow, Range, Value};

/// A comparison of two lists whose lengths are being found, before their
/// items are compared: see [`Machine::equal_lengths`].
pub(super) struct EqualLengths {
    /// How far each list has been reached.
    pub(super) left: Cursor,
    pub(super) right: Cursor,
    /// The two lists.
    pub(super) lists: (List, List),
    /// The comparison the lists are a pair of.
    pub(super) equal: Equal,
}

/// Only chunking needs a buffer and a second cursor. The other list
/// operations keep their smaller continuations directly in their tasks.
pub(super) struct ChunkWork {
    span: Span,
    size: usize,
    windows: bool,
    cursor: Cursor,
    /// The chunk under construction and where the next window starts.
    chunk: Chunk,
    next_window: Option<Cursor>,
}

enum Chunk {
    /// Collect slots from the start of a chunk or window.
    Gathering(Vec<Lazy>),
    /// The cursor is already at the end of this overlapping window.
    Sliding(List),
}

impl Machine<'_> {
    /// Pushes the item of a list that node `id` indexes. Positive
    /// positions need only the requested slot. Only positions counted
    /// from the end, and errors reporting the length, need the whole list.
    pub(super) fn get_item(&mut self, id: NodeId) -> Result<(), EvalError> {
        let NodeKind::Index(_, _, index_node) = self.code().node(id).kind else {
            unreachable!("only an index gets an item");
        };
        let index = int(self.pop());
        let Value::List(list) = self.pop().plain() else {
            unreachable!("the checker guarantees a list");
        };
        let need = Some(self.code().node(id).span);
        if list.rest().is_some() {
            let target = index
                .to_i64()
                .and_then(|i| usize::try_from(i).ok())
                .unwrap_or(usize::MAX);
            match list.item(target) {
                Ok(Some(item)) => {
                    self.force_at(&item, need);
                    return Ok(());
                }
                Err(cursor) => {
                    self.values.push(Value::List(list));
                    self.values.push(Value::Int(index));
                    self.tasks.push(Task::GetItem(id));
                    self.tasks.push(Task::Reach(cursor, target));
                    return Ok(());
                }
                Ok(None) => {}
            }
        }
        let len = list.len().expect("its end was reached");
        let Some(at) = position(&index, len) else {
            return Err(EvalError::new(
                ErrorKind::IndexOutOfRange {
                    index,
                    sequence: Sequence::List,
                    len,
                },
                self.code().node(index_node).span,
            ));
        };
        self.force_at(list.finished_item(at), need);
        Ok(())
    }

    /// Whether calling `function` can fail, as the checker marked it.
    fn calling_fails(&self, function: &Function) -> bool {
        calling_fails(self.program, function)
    }

    /// `field`, a field of the object `whole`, as a read gives it: a
    /// function in it bound to the object, and a value not yet computed
    /// bound when it is, reported at `span`.
    fn bound_field(&self, field: &Lazy, whole: &Lazy, span: gcsl2_diagnostics::Span) -> Lazy {
        match field.value() {
            Some(Value::Function(function)) => function
                .bind(whole)
                .map_or_else(|| field.clone(), |bound| Lazy::done(Value::Function(bound))),
            Some(_) => field.clone(),
            None => Lazy::bind(field.clone(), whole.clone(), span, self.context.clone()),
        }
    }

    /// The fields of `object` whose keys `wanted` has, in `object`'s order,
    /// each as a read gives it: an object's `pick`, `wanted` holding the
    /// keys it was given. Each key of the smaller of the two is looked for
    /// in the larger, through its index if it has more than
    /// [`SEARCHED`](crate::value::SEARCHED) fields, so that picking a few
    /// keys of a large object costs those few, not its every field.
    fn picked(
        &self,
        object: &crate::value::Object,
        wanted: &crate::value::Object,
        span: gcsl2_diagnostics::Span,
    ) -> crate::value::Object {
        let fields = object.shape().fields();
        let positions: Vec<usize> = if wanted.shape().fields().len() < fields.len() {
            let mut found: Vec<usize> = wanted
                .shape()
                .fields()
                .iter()
                .filter_map(|name| object.shape().position(&name.key))
                .collect();
            // The keys of an object are distinct, so each position is
            // found once; sorted, they are in the object's order.
            found.sort_unstable();
            found
        } else {
            (0..fields.len())
                .filter(|&position| wanted.shape().position(&fields[position].key).is_some())
                .collect()
        };
        let whole = Lazy::done(Value::Object(object.clone()));
        let names: Vec<crate::value::FieldName> = positions
            .iter()
            .map(|&position| crate::value::FieldName::keyed(fields[position].key.clone()))
            .collect();
        let values: Vec<Lazy> = positions
            .iter()
            .map(|&position| self.bound_field(&object.fields()[position], &whole, span))
            .collect();
        crate::value::Object::new(
            Arc::new(crate::value::Shape::new(names)),
            values.into_boxed_slice(),
        )
    }

    /// A call of `f`, a callable a builtin was given, with `arg`, computed
    /// when its result is first needed and reported at `span`, `fails`
    /// saying whether it can fail. A method takes the value it is bound to,
    /// and a parameter after the first its default: see [`call_inputs`].
    fn call_given(
        &self,
        f: &Function,
        arg: Lazy,
        span: gcsl2_diagnostics::Span,
        fails: bool,
    ) -> Lazy {
        Lazy::call(
            f.clone(),
            call_inputs(self.program, f, std::iter::once(Some(arg))),
            span,
            self.context.clone(),
            fails,
        )
    }

    /// Pushes `work` again, then forces `lazy`, whose value the work takes
    /// off the value stack when it goes on, or discards if `discard`.
    fn rest_waits(&mut self, work: Task, lazy: &Lazy, discard: bool) {
        self.tasks.push(work);
        if discard {
            self.tasks.push(Task::Discard);
        }
        self.force(lazy);
    }

    /// A rest made by `step`, in the current context, reported where the
    /// rest being computed is.
    fn next_rest(&self, step: Step, span: gcsl2_diagnostics::Span, fails: bool) -> Lazy {
        Lazy::rest(step, span, self.context.clone(), fails)
    }

    /// Goes on computing a list's rest, which is the value being computed:
    /// pushes the list it is, once it is found.
    pub(super) fn rest_step(&mut self, step: Step, span: Span) {
        match &step {
            Step::Map { source, f } => {
                let Some(Value::List(part)) = source.computed() else {
                    let source = source.clone();
                    return self.rest_waits(Task::Rest(step, span), &source, true);
                };
                let fails = self.calling_fails(f);
                let rest = part.rest().map(|rest| {
                    let step = Step::Map {
                        source: rest.clone(),
                        f: f.clone(),
                    };
                    self.next_rest(step, span, rest.may_fail())
                });
                let list = List::mapped(
                    part.known(),
                    |item| self.call_given(f, item.clone(), span, fails),
                    rest,
                );
                self.values.push(Value::List(list));
            }
            Step::Convert { source, coercion } => {
                let Some(Value::List(part)) = source.computed() else {
                    let source = source.clone();
                    return self.rest_waits(Task::Rest(step, span), &source, true);
                };
                let rest = part.rest().map(|rest| {
                    let step = Step::Convert {
                        source: rest.clone(),
                        coercion: coercion.clone(),
                    };
                    self.next_rest(step, span, rest.may_fail())
                });
                let list = List::mapped(
                    part.known(),
                    |item| coerce(self.program, item.clone(), coercion, span, &self.context),
                    rest,
                );
                self.values.push(Value::List(list));
            }
            Step::Join { first, then } => {
                let Some(Value::List(part)) = first.computed() else {
                    let first = first.clone();
                    return self.rest_waits(Task::Rest(step, span), &first, true);
                };
                let rest = self.joined(part.rest().cloned(), then, span);
                self.values.push(Value::List(part.known_from(0, rest)));
            }
            Step::Filter { source, from, test } => {
                self.filter_step(Cursor::at(source, *from), test.clone(), None, span);
            }
            Step::Window {
                source,
                from,
                skip,
                take,
            } => {
                let cursor = if *from == 0 {
                    source.cursor_near(*skip)
                } else {
                    Cursor::at(source, *from)
                };
                self.window_step(cursor, *skip, *take, span);
            }
            Step::Chunks {
                source,
                from,
                size,
                windows,
                previous,
            } => {
                let mut start = Cursor::at(source, *from);
                let (chunk, cursor, next_window) =
                    match previous.as_ref().and_then(|hint| hint.resume()) {
                        Some((window, end)) => {
                            // Advance the recipe's start by one slot, as for
                            // a normal window. Only its new last slot can wait.
                            let first = start.next();
                            debug_assert!(matches!(first, Next::Item(_)));
                            (Chunk::Sliding(window), end, Some(start))
                        }
                        None => (Chunk::Gathering(Vec::new()), start, None),
                    };
                self.chunks_step(Box::new(ChunkWork {
                    span,
                    size: *size,
                    windows: *windows,
                    cursor,
                    chunk,
                    next_window,
                }));
            }
            Step::Pull { iterator, pull } => {
                let fails = self.calling_fails(pull);
                if let Some(list) = self.pull_range(iterator, pull, span, fails) {
                    self.values.push(Value::List(list));
                    return;
                }
                let call = self.call_given(pull, iterator.argument(), span, fails);
                self.rest_waits(Task::Pulled(pull.clone(), span), &call, false);
            }
        }
    }

    /// Only an already computed, unmarked, bounded range can skip the
    /// bundled iterator dispatch. Open ranges and calls near the depth
    /// limit keep their normal errors and traces. Advance just once,
    /// keeping the same recipe for the rest, including its failure flag
    /// and identity.
    fn pull_range(
        &self,
        iterator: &IteratorState,
        pull: &Function,
        span: Span,
        fails: bool,
    ) -> Option<List> {
        let value @ (Value::Range(_) | Value::SteppedRange(_)) = iterator.computed()? else {
            return None;
        };
        if self.calls >= super::MAX_CALL_DEPTH / 2
            || !self.program.body(pull.body()).is_iterator_pull()
        {
            return None;
        }
        let mut range = value.clone().into_range();
        range.ends().ok()?;
        let Some(first) = range.pop() else {
            return Some(List::new(Vec::new()));
        };
        let step = Step::Pull {
            iterator: IteratorState::Range(range.into_value()),
            pull: pull.clone(),
        };
        let rest = self.next_rest(step, span, fails);
        Some(List::one(Lazy::done(Value::Int(first)), Some(rest)))
    }

    pub(super) fn pulled(&mut self, pull: Function, span: Span) {
        let list = match self.pop().plain() {
            Value::None => List::new(Vec::new()),
            Value::List(pair) => {
                let [item, rest] = pair.known() else {
                    unreachable!("the checker guarantees an iterator gives an item and the rest");
                };
                // A rest that is a list already is the list's rest
                // as it is.
                let rest = match rest.computed() {
                    Some(Value::List(_)) => rest.clone(),
                    _ => {
                        let fails = self.calling_fails(&pull) || rest.may_fail();
                        self.next_rest(
                            Step::Pull {
                                iterator: IteratorState::Lazy(rest.clone()),
                                pull,
                            },
                            span,
                            fails,
                        )
                    }
                };
                List::one(item.clone(), Some(rest))
            }
            _ => unreachable!("the checker guarantees what an iterator gives"),
        };
        self.values.push(Value::List(list));
    }

    /// The rest of a join after a part whose own rest is `rest`, when the
    /// lists `then` follow it.
    pub(super) fn joined(
        &self,
        rest: Option<Lazy>,
        then: &JoinTail,
        span: gcsl2_diagnostics::Span,
    ) -> Option<Lazy> {
        match (rest, then.split_first()) {
            (rest, None) => rest,
            (None, Some((only, _))) if then.len() == 1 => {
                Some(Lazy::done(Value::List(only.clone())))
            }
            (None, Some((first, others))) => {
                let fails = then.may_fail();
                Some(self.next_rest(
                    Step::Join {
                        first: Lazy::done(Value::List(first.clone())),
                        then: others.clone(),
                    },
                    span,
                    fails,
                ))
            }
            (Some(rest), Some(_)) => {
                let fails = rest.may_fail() || then.may_fail();
                Some(self.next_rest(
                    Step::Join {
                        first: rest,
                        then: then.clone(),
                    },
                    span,
                    fails,
                ))
            }
        }
    }

    /// Goes on with `Filter`: tests its source's items in turn, each once,
    /// until one passes, which it gives with a rest that goes on after it.
    pub(super) fn filter_step(
        &mut self,
        mut cursor: Cursor,
        test: Function,
        waiting: Option<Lazy>,
        span: Span,
    ) {
        if let Some(item) = waiting {
            let Value::Bool(passed) = self.pop().plain() else {
                unreachable!("the checker guarantees a test gives a `Bool`")
            };
            if passed {
                let (part, at) = cursor.part();
                let fails = self.calling_fails(&test) || part.rest().is_some_and(Lazy::may_fail);
                let step = Step::Filter {
                    source: part.clone(),
                    from: at,
                    test,
                };
                let rest = self.next_rest(step, span, fails);
                self.values.push(Value::List(List::one(item, Some(rest))));
                return;
            }
        }
        match cursor.next() {
            Next::Item(item) => {
                let fails = self.calling_fails(&test);
                let call = self.call_given(&test, item.clone(), span, fails);
                self.rest_waits(Task::Filter(cursor, test, Some(item), span), &call, false);
            }
            Next::End => self.values.push(Value::List(List::new(Vec::new()))),
            Next::Need(rest) => {
                self.rest_waits(Task::Filter(cursor, test, None, span), &rest, true)
            }
        }
    }

    /// Goes on with `Window`: skips what it skips, then gives what its
    /// source knows of what it takes, with a rest for what is left.
    pub(super) fn window_step(
        &mut self,
        mut cursor: Cursor,
        skip: usize,
        take: Option<usize>,
        span: Span,
    ) {
        match cursor.reach(skip) {
            Err(rest) => {
                return self.rest_waits(Task::Window(cursor, skip, take, span), &rest, true);
            }
            Ok(false) => return self.values.push(Value::List(List::new(Vec::new()))),
            Ok(true) => {}
        }
        if take == Some(0) {
            return self.values.push(Value::List(List::new(Vec::new())));
        }
        let (part, at) = cursor.part();
        let known = part.known_len();
        let count = take.map_or(known - at, |take| take.min(known - at));
        let left = take.map(|take| take - count);
        let rest = match left {
            Some(0) => None,
            None => part.rest().cloned(),
            Some(left) => part.rest().map(|rest| {
                let step = Step::Window {
                    source: part.clone(),
                    from: known,
                    skip: 0,
                    take: Some(left),
                };
                self.next_rest(step, span, rest.may_fail())
            }),
        };
        let list = part.known_range(at, at + count, rest);
        self.values.push(Value::List(list));
    }

    /// Goes on with `Chunks`: gathers the next chunk or window, and gives
    /// it with a rest for those after it.
    pub(super) fn chunks_step(&mut self, mut work: Box<ChunkWork>) {
        let (span, size, windows) = (work.span, work.size, work.windows);
        let cursor = &mut work.cursor;
        let chunk = match &mut work.chunk {
            Chunk::Gathering(items) => {
                while items.len() < size {
                    match cursor.next() {
                        Next::Item(item) => {
                            if windows && items.is_empty() {
                                work.next_window = Some(cursor.clone());
                            }
                            items.push(item);
                        }
                        Next::End => break,
                        Next::Need(rest) => {
                            return self.rest_waits(Task::Chunks(work), &rest, true);
                        }
                    }
                }
                List::new(std::mem::take(items))
            }
            Chunk::Sliding(previous) => match cursor.next() {
                Next::Item(item) => previous.shifted(item),
                Next::End => return self.values.push(Value::List(List::new(Vec::new()))),
                Next::Need(rest) => return self.rest_waits(Task::Chunks(work), &rest, true),
            },
        };
        let ended = chunk.known_len() < size;
        if chunk.known_len() == 0 || (windows && ended) {
            return self.values.push(Value::List(List::new(Vec::new())));
        }
        let rest = (!ended).then(|| {
            let (after, previous) = match &work.next_window {
                Some(start) => (start, PreviousWindow::after(&chunk, cursor)),
                None => (&*cursor, None),
            };
            let (part, at) = after.part();
            let fails = part.rest().is_some_and(Lazy::may_fail);
            let step = Step::Chunks {
                source: part.clone(),
                from: at,
                size,
                windows,
                previous,
            };
            self.next_rest(step, span, fails)
        });
        let chunk = Lazy::done(Value::List(chunk));
        self.values.push(Value::List(List::one(chunk, rest)));
    }

    /// Goes on comparing two lists' lengths: reaches each as far as its
    /// rests are computed, and computes the next rest of the one reached
    /// less far, so that neither is reached much past the other's end.
    /// Once both ends are found, the items are compared, first first, if
    /// the lengths are equal.
    pub(super) fn equal_lengths(&mut self, mut work: Box<EqualLengths>) {
        let left = work.left.reach(usize::MAX);
        let right = work.right.reach(usize::MAX);
        let (left_at, right_at) = (work.left.position(), work.right.position());
        let next = match (left, right) {
            (Ok(_), Ok(_)) => {
                let (left, right) = &work.lists;
                let left = left.finished().expect("its end was reached");
                let right = right.finished().expect("its end was reached");
                let mut equal = work.equal;
                if left.len() == right.len() {
                    equal
                        .pairs
                        .extend(left.iter().cloned().zip(right.iter().cloned()).rev());
                    self.tasks.push(Task::Equal(equal));
                } else {
                    self.values.push(Value::Bool(equal.negate));
                }
                return;
            }
            (Ok(_), Err(_)) if right_at > left_at => None,
            (Err(_), Ok(_)) if left_at > right_at => None,
            (Ok(_), Err(rest)) | (Err(rest), Ok(_)) => Some(rest),
            (Err(left), Err(right)) => Some(if left_at <= right_at { left } else { right }),
        };
        match next {
            None => self.values.push(Value::Bool(work.equal.negate)),
            Some(rest) => {
                self.tasks.push(Task::EqualLengths(work));
                self.tasks.push(Task::Discard);
                self.force(&rest);
            }
        }
    }

    /// The list `a + b`: their items, sharing their slots, with a rest if
    /// either has one, which nothing is computed to find.
    pub(super) fn join(&self, left: &List, right: &List, span: gcsl2_diagnostics::Span) -> List {
        match left.appended(right) {
            Some(list) => list,
            None => {
                let then = JoinTail::new(std::iter::once(right.clone()));
                let rest = self.joined(left.rest().cloned(), &then, span);
                left.known_from(0, rest)
            }
        }
    }
}

impl Machine<'_> {
    /// Whether node `id`, about to be applied to the values on the top of
    /// the value stack, needs a list among them known further than it is:
    /// if so, it is applied again once the list has been reached that far.
    /// A slice needs its list as far as its end, a pattern of `n` items as
    /// far as position `n`, and `listLength` to the end.
    pub(super) fn apply_waits(&mut self, id: NodeId) -> bool {
        let node = self.code().node(id);
        let top = self.values.len();
        let (list, target) = match &node.kind {
            NodeKind::Slice(Sequence::List, ..) => {
                let (Value::List(list), Some((range, by))) = (
                    self.values[top - 2].plain_ref(),
                    self.values[top - 1].range_parts(),
                ) else {
                    unreachable!("the checker guarantees a list and a range")
                };
                (list, slice_target(range, by))
            }
            &NodeKind::HasLength { len, .. } => (top_list(&self.values), len),
            // A pattern of only a rest fits any list.
            &NodeKind::CheckLength {
                count: 0,
                rest: true,
                ..
            } => return false,
            &NodeKind::CheckLength { count, rest, .. } => {
                let list = top_list(&self.values);
                let target = if rest { count.saturating_sub(1) } else { count };
                // An exact pattern that does not fit reports the length.
                let target = match Cursor::new(list).reach(target) {
                    Ok(true) if !rest => usize::MAX,
                    _ => target,
                };
                (list, target)
            }
            NodeKind::Builtin(Builtin::ListLength, _) => (top_list(&self.values), usize::MAX),
            NodeKind::Builtin(Builtin::ListNext, _) => (top_list(&self.values), 0),
            _ => return false,
        };
        if list.rest().is_none() {
            return false;
        }
        let mut cursor = list.cursor_near(target);
        if cursor.reach(target).is_ok() {
            return false;
        }
        // A finite seek may need another check. For example, an exact
        // pattern that was too short now needs the actual list length.
        self.tasks.push(if target == usize::MAX {
            Task::ApplyReached(id)
        } else {
            Task::Apply(id)
        });
        self.tasks.push(Task::Reach(cursor, target));
        true
    }
}

impl Machine<'_> {
    /// The value of a list primitive applied to the `count` values on the
    /// top of the value stack, taking them off. It computes nothing: what
    /// it makes is lazy, and a rest it makes is made here, in this context,
    /// so that its failures are handled where the method was called.
    pub(super) fn list_primitive(
        &mut self,
        builtin: Builtin,
        count: usize,
        span: gcsl2_diagnostics::Span,
    ) -> Value {
        let args = self.values.split_off(self.values.len() - count);
        let list = || match args[0].plain_ref() {
            Value::List(list) => list.clone(),
            _ => unreachable!("the checker guarantees a list"),
        };
        let function = || match args[1].plain_ref() {
            Value::Function(function) => function.clone(),
            _ => unreachable!("the checker guarantees a callable"),
        };
        // A count below zero counts as zero; one too large for the machine
        // as more than any list holds.
        let count = || match args[1].plain_ref() {
            Value::Int(count) if *count < Int::from(0) => 0,
            Value::Int(count) => count
                .to_i64()
                .and_then(|count| usize::try_from(count).ok())
                .unwrap_or(usize::MAX),
            _ => unreachable!("the checker guarantees an integer"),
        };
        let rest_fails = |list: &List| list.rest().is_some_and(Lazy::may_fail);
        if let Builtin::ObjectPicked = builtin {
            let (Value::Object(object), Value::Object(wanted)) =
                (args[0].plain_ref(), args[1].plain_ref())
            else {
                unreachable!("the checker guarantees two objects");
            };
            return Value::Object(self.picked(object, wanted, span));
        }
        if let Builtin::ObjectMapValues
        | Builtin::ObjectValues
        | Builtin::ObjectEntries
        | Builtin::ObjectBound = builtin
        {
            let Value::Object(object) = args[0].plain_ref() else {
                unreachable!("the checker guarantees an object");
            };
            // Each value as a read gives it: a function in the object bound
            // to it.
            let whole = Lazy::done(Value::Object(object.clone()));
            let values: Vec<Lazy> = object
                .fields()
                .iter()
                .map(|field| self.bound_field(field, &whole, span))
                .collect();
            return match builtin {
                Builtin::ObjectValues => Value::List(List::new(values)),
                Builtin::ObjectBound => Value::Object(crate::value::Object::new(
                    object.shape_arc(),
                    values.into_boxed_slice(),
                )),
                Builtin::ObjectEntries => {
                    let names = object.shape().fields();
                    let pairs: Vec<Lazy> = names
                        .iter()
                        .zip(values)
                        .map(|(name, value)| {
                            let pair = List::pair(Lazy::done(name.key.to_value()), value);
                            Lazy::done(Value::List(pair))
                        })
                        .collect();
                    Value::List(List::new(pairs))
                }
                // An object's `mapValues`: its shape, each field a call made
                // when it is needed, as a list's `map` makes each item.
                _ => {
                    let f = function();
                    let fails = self.calling_fails(&f);
                    let fields: Vec<Lazy> = values
                        .into_iter()
                        .map(|value| self.call_given(&f, value, span, fails))
                        .collect();
                    Value::Object(crate::value::Object::new(
                        object.shape_arc(),
                        fields.into_boxed_slice(),
                    ))
                }
            };
        }
        let made = match builtin {
            Builtin::ListMap => {
                let (list, f) = (list(), function());
                let fails = self.calling_fails(&f);
                let call = |item: &Lazy| self.call_given(&f, item.clone(), span, fails);
                match list.finished() {
                    Some(items) => List::new(items.iter().map(call).collect::<Vec<_>>()),
                    None => {
                        let items: Vec<Lazy> = list.known().iter().map(call).collect();
                        let rest = list.rest().expect("a list not finished has a rest");
                        let step = Step::Map {
                            source: rest.clone(),
                            f: f.clone(),
                        };
                        let rest = self.next_rest(step, span, rest.may_fail());
                        List::with_rest(items, Some(rest))
                    }
                }
            }
            Builtin::ListFilter => {
                let (list, test) = (list(), function());
                let fails = self.calling_fails(&test) || rest_fails(&list);
                let step = Step::Filter {
                    source: list,
                    from: 0,
                    test,
                };
                List::with_rest(Vec::new(), Some(self.next_rest(step, span, fails)))
            }
            Builtin::ListSkip => {
                let (list, skip) = (list(), count());
                match list.len() {
                    Some(len) => list.slice(skip.min(len), len),
                    None if skip <= list.known_len() => list.known_from(skip, list.rest().cloned()),
                    None => {
                        let fails = rest_fails(&list);
                        let step = Step::Window {
                            source: list,
                            from: 0,
                            skip,
                            take: None,
                        };
                        List::with_rest(Vec::new(), Some(self.next_rest(step, span, fails)))
                    }
                }
            }
            Builtin::ListTake => {
                let (list, take) = (list(), count());
                let known = list.known_len();
                match list.len() {
                    Some(len) => list.slice(0, take.min(len)),
                    None if take <= known => list.known_range(0, take, None),
                    None => {
                        let fails = rest_fails(&list);
                        let step = Step::Window {
                            source: list.clone(),
                            from: known,
                            skip: 0,
                            take: Some(take - known),
                        };
                        let rest = self.next_rest(step, span, fails);
                        list.known_from(0, Some(rest))
                    }
                }
            }
            Builtin::ListChunk | Builtin::ListWindows => {
                let (list, size) = (list(), count().max(1));
                let windows = builtin == Builtin::ListWindows;
                match list.len() {
                    // Views of the list, made at once: no item is computed
                    // and no slot copied.
                    Some(len) => {
                        let starts: Vec<usize> = if windows {
                            (0..(len + 1).saturating_sub(size)).collect()
                        } else {
                            (0..len).step_by(size).collect()
                        };
                        List::new(
                            starts
                                .into_iter()
                                .map(|start| {
                                    let view = list.slice(start, (start + size).min(len));
                                    Lazy::done(Value::List(view))
                                })
                                .collect::<Vec<_>>(),
                        )
                    }
                    None => {
                        let fails = rest_fails(&list);
                        let step = Step::Chunks {
                            source: list,
                            from: 0,
                            size,
                            windows,
                            previous: None,
                        };
                        List::with_rest(Vec::new(), Some(self.next_rest(step, span, fails)))
                    }
                }
            }
            Builtin::ListNext => {
                // Reached as far as the first item: see `apply_waits`.
                let list = list();
                let mut cursor = Cursor::new(&list);
                return match cursor.next() {
                    Next::Item(item) => {
                        let (part, at) = cursor.part();
                        let rest = part.known_from(at, part.rest().cloned());
                        Value::List(List::pair(item, Lazy::done(Value::List(rest))))
                    }
                    Next::End => Value::None,
                    Next::Need(_) => unreachable!("the list was reached as far as its first item"),
                };
            }
            Builtin::ListPulled => {
                let pull = function();
                let fails = self.calling_fails(&pull);
                let step = Step::Pull {
                    iterator: IteratorState::Lazy(Lazy::done(args[0].clone())),
                    pull,
                };
                List::with_rest(Vec::new(), Some(self.next_rest(step, span, fails)))
            }
            _ => unreachable!("only the list primitives are run by the machine"),
        };
        Value::List(made)
    }
}

/// The list on the top of `values`.
fn top_list(values: &[Value]) -> &List {
    let Some(Value::List(list)) = values.last().map(Value::plain_ref) else {
        unreachable!("the checker guarantees a list")
    };
    list
}

/// How far a list must be reached to slice it with `range`: the last
/// position it takes, or the one before its start if it has no end, or
/// the end of the list if a bound counts from there or the range is
/// empty the wrong way round, so that its length is reported.
pub(super) fn slice_target(range: &Range, by: &Int) -> usize {
    let bound = |value: &Option<Int>| match value {
        None => Some(None),
        Some(value) => value
            .to_i64()
            .filter(|value| *value >= 0)
            .and_then(|value| usize::try_from(value).ok())
            .map(Some),
    };
    let (Some(start), Some(end)) = (bound(&range.start), bound(&range.end)) else {
        return usize::MAX;
    };
    if by.is_negative() {
        return match start {
            Some(first) if end.is_none_or(|last| last <= first) => first,
            _ => usize::MAX,
        };
    }
    let start = start.unwrap_or(0);
    match end {
        None if by != &Int::ONE => usize::MAX,
        None => start.saturating_sub(1),
        Some(end) => {
            let end = if range.inclusive {
                end.saturating_add(1)
            } else {
                end
            };
            if start > end {
                usize::MAX
            } else {
                end.saturating_sub(1)
            }
        }
    }
}

/// Whether converting with `coercion` can choose a tuple, which needs a
/// list's length.
pub(super) fn converts_to_tuple(program: &Program, coercion: &Coercion, value: &Value) -> bool {
    fn visit(program: &Program, coercion: &Coercion, value: &Value, follow: bool) -> bool {
        match coercion {
            Coercion::Tuple(_) => true,
            Coercion::Union(members) => members
                .iter()
                .any(|member| visit(program, member, value, follow)),
            Coercion::Plain(Some(inner)) => visit(program, inner, value.plain_ref(), follow),
            Coercion::Projected { plan, .. } => visit(program, plan, value, follow),
            Coercion::Recursive(index) if follow => {
                visit(program, program.coercion(*index), value, false)
            }
            Coercion::UnlessMarked { tests, otherwise } => {
                !super::keeps_mark(program, tests, value)
                    && visit(program, otherwise, value, follow)
            }
            _ => false,
        }
    }
    visit(program, coercion, value, true)
}

/// The items of `list` from `from`, which it has been reached as far as,
/// with the same rest: no rest is made.
pub(super) fn items_from(list: &List, from: usize) -> List {
    let mut cursor = list.cursor_near(from);
    // Reached as far as the item before: the cursor stops at `from`, at
    // the end of a part's known items if the next part is not computed,
    // whose rest is then the slice's.
    let _ = cursor.reach(from);
    let (part, at) = cursor.part();
    part.known_from(at, part.rest().cloned())
}

/// A list made of `parts` in order, each a list that may have a rest,
/// sharing their slots. Nothing is computed to make it: the items after
/// the first part with a rest are found by a rest that joins them.
pub(super) fn joined_parts(
    machine: &Machine<'_>,
    parts: Vec<List>,
    span: gcsl2_diagnostics::Span,
) -> List {
    let mut items = Vec::new();
    let mut parts = parts.into_iter();
    while let Some(part) = parts.next() {
        match part.finished() {
            Some(known) => items.extend_from_slice(known),
            None => {
                items.extend_from_slice(part.known());
                let then = JoinTail::new(parts);
                let rest = machine.joined(part.rest().cloned(), &then, span);
                return List::with_rest(items, rest);
            }
        }
    }
    List::new(items)
}

/// The rest of a list converted with `coercion`, item by item.
pub(super) fn converted_rest(
    rest: &Lazy,
    coercion: &Arc<crate::ir::Coercion>,
    span: gcsl2_diagnostics::Span,
    context: &crate::lazy::Context,
) -> Lazy {
    Lazy::rest(
        Step::Convert {
            source: rest.clone(),
            coercion: coercion.clone(),
        },
        span,
        context.clone(),
        rest.may_fail(),
    )
}
