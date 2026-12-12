//! Runtime type tests. A test can suspend at any uncomputed part. The
//! evaluator resumes it after forcing just that part. Already computed
//! host values and object keys use the same tests without a machine.

use super::{Machine, Task, values_equal};
use crate::ir::Program;
use crate::lazy::Lazy;
use crate::types::{RtType, TestedAliases, TypeDefKind};
use crate::value::Value;

/// A test of whether a value is of a type, made a step at a time, so that
/// what it needs of the value is computed as it would be anywhere else,
/// without recursing: each frame is what is left to do.
pub(super) struct TypeTesting {
    frames: Vec<TestFrame>,
    /// The answer to the last test made, if one was.
    answer: Option<bool>,
    purpose: Purpose,
    erased: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Language {
        check_signatures: bool,
    },
    HostArgument {
        place: gcsl2_diagnostics::Span,
        allow_ints: bool,
    },
    HostAnswer {
        checked: bool,
    },
}

enum TestFrame {
    /// Test a value against a type.
    Test(Lazy, RtType),
    /// If the last test passed, these must hold too, the last first; the
    /// answer is whether all do.
    All(Vec<Goal>),
    /// If the last test failed, test the value against these, the last
    /// first; the answer is whether any passes.
    Any(Lazy, Alternatives),
    /// If the last test passed, the answer is whether this passes too;
    /// otherwise it is `true`. A field a type for other fields takes must
    /// be of its type.
    Then(Lazy, RtType),
}

/// One union test on one value. A nested alias or union adds choices to
/// this test. Entering a field, item or marked payload tests a different
/// value and gets a fresh set of choices.
struct Alternatives {
    pending: Vec<RtType>,
    expanded: usize,
    seen: Option<Box<TestedAliases>>,
}

impl Alternatives {
    fn new(members: &[RtType]) -> Self {
        Self {
            pending: members.iter().rev().cloned().collect(),
            expanded: 0,
            seen: None,
        }
    }

    /// Follow aliases only as far as the next test, in written order.
    /// Repeating a failed test of the same type cannot change its answer.
    fn next(&mut self, program: &Program) -> Option<RtType> {
        while let Some(ty) = self.pending.pop() {
            match &ty {
                RtType::Union(items) => self.pending.extend(items.iter().rev().cloned()),
                RtType::Named(named)
                    if matches!(program.type_def(named.def).kind, TypeDefKind::Alias) =>
                {
                    self.expanded += 1;
                    if self.expanded > 16 && self.seen.get_or_insert_default().repeated(&ty) {
                        continue;
                    }
                    self.pending.push(program.payload(named));
                }
                _ => return Some(ty),
            }
        }
        None
    }
}

/// What a test of a value's type must find.
pub(super) enum Goal {
    /// A host's positional argument and whether the body converts its
    /// integers to floats. Nested tests inherit this rule.
    Argument(Lazy, RtType, bool),
    /// That a value is of a type.
    Is(Lazy, RtType),
    /// That if a key is of a type, a value is of another: a field a type
    /// for other fields takes must be of its type.
    Implies {
        key: Lazy,
        key_ty: RtType,
        value: Lazy,
        value_ty: RtType,
    },
}

impl Machine<'_> {
    /// Push the result of a test, or request its next uncomputed part.
    pub(super) fn test_type(&mut self, mut testing: Box<TypeTesting>) {
        match testing.advance(self.program) {
            Ok(false) if testing.erased => {
                if let Purpose::HostArgument { place, .. } = testing.purpose {
                    self.tasks
                        .push(Task::Fail(Box::new(super::host::erased_callback(place))));
                } else {
                    self.values.push(Value::Bool(false));
                }
            }
            Ok(answer) => self.values.push(Value::Bool(answer)),
            Err((lazy, ty)) => {
                self.tasks.push(Task::TestValue(testing, ty));
                self.force(&lazy);
            }
        }
    }
}

impl TypeTesting {
    pub(super) fn new(program: &Program, value: Value, ty: RtType, check_signatures: bool) -> Self {
        Self::value(program, value, ty, Purpose::Language { check_signatures })
    }

    pub(super) fn host_answer(program: &Program, value: Value, ty: RtType, checked: bool) -> Self {
        Self::value(program, value, ty, Purpose::HostAnswer { checked })
    }

    fn value(program: &Program, value: Value, ty: RtType, purpose: Purpose) -> Self {
        let mut testing = Self {
            frames: Vec::new(),
            answer: None,
            purpose,
            erased: false,
        };
        testing.step(program, value, ty);
        testing
    }

    pub(super) fn arguments(goals: Vec<Goal>, place: gcsl2_diagnostics::Span) -> Self {
        Self {
            frames: vec![TestFrame::All(goals)],
            answer: Some(true),
            purpose: Purpose::HostArgument {
                place,
                allow_ints: false,
            },
            erased: false,
        }
    }

    /// If the test needs more input, gives the next value to compute
    /// and the type to test it against when resuming.
    fn advance(&mut self, program: &Program) -> Result<bool, (Lazy, RtType)> {
        loop {
            if let Some(answer) = self.answer.take() {
                match self.frames.pop() {
                    None => return Ok(answer),
                    Some(TestFrame::All(mut rest)) => match (answer, rest.pop()) {
                        (true, Some(Goal::Argument(lazy, ty, allow))) => {
                            let Purpose::HostArgument { allow_ints, .. } = &mut self.purpose else {
                                unreachable!("only host arguments have conversions")
                            };
                            *allow_ints = allow;
                            self.erased = false;
                            self.frames.push(TestFrame::All(rest));
                            self.frames.push(TestFrame::Test(lazy, ty));
                        }
                        (true, Some(Goal::Is(lazy, ty))) => {
                            self.frames.push(TestFrame::All(rest));
                            self.frames.push(TestFrame::Test(lazy, ty));
                        }
                        (
                            true,
                            Some(Goal::Implies {
                                key,
                                key_ty,
                                value,
                                value_ty,
                            }),
                        ) => {
                            self.frames.push(TestFrame::All(rest));
                            self.frames.push(TestFrame::Then(value, value_ty));
                            self.frames.push(TestFrame::Test(key, key_ty));
                        }
                        (answer, _) => self.answer = Some(answer),
                    },
                    Some(TestFrame::Any(lazy, mut rest)) => {
                        if !answer && let Some(ty) = rest.next(program) {
                            if !rest.pending.is_empty() {
                                self.frames.push(TestFrame::Any(lazy.clone(), rest));
                            }
                            self.frames.push(TestFrame::Test(lazy, ty));
                        } else {
                            self.answer = Some(answer);
                        }
                    }
                    Some(TestFrame::Then(lazy, ty)) => {
                        if answer {
                            self.frames.push(TestFrame::Test(lazy, ty));
                        } else {
                            self.answer = Some(true);
                        }
                    }
                    Some(TestFrame::Test(..)) => {
                        unreachable!("a test is made as soon as it is put")
                    }
                }
                continue;
            }
            let Some(TestFrame::Test(lazy, ty)) = self.frames.pop() else {
                unreachable!("a test is made after each answer");
            };
            match lazy.value() {
                Some(value) => self.step(program, value, ty),
                None => return Err((lazy, ty)),
            }
        }
    }

    /// Tests `value` against `ty`: answers, or puts what it needs tested.
    pub(super) fn step(&mut self, program: &Program, value: Value, ty: RtType) {
        let answer = |state: &mut TypeTesting, answer: bool| state.answer = Some(answer);
        match ty {
            RtType::Any | RtType::Param(_) => answer(self, true),
            RtType::AnyCallable => answer(self, matches!(value.plain_ref(), Value::Function(_))),
            RtType::StringMap(ty) => {
                let Value::Object(object) = value.plain_ref() else {
                    return answer(self, false);
                };
                if object
                    .shape()
                    .fields()
                    .iter()
                    .any(|field| field.key.as_name().is_none())
                {
                    return answer(self, false);
                }
                let goals = object
                    .fields()
                    .iter()
                    .rev()
                    .map(|part| Goal::Is(part.clone(), (*ty).clone()))
                    .collect();
                self.frames.push(TestFrame::All(goals));
                answer(self, true);
            }
            RtType::Never => answer(self, false),
            RtType::Int => answer(self, matches!(value.plain_ref(), Value::Int(_))),
            RtType::Float => {
                let fits = match value.plain_ref() {
                    Value::Float(_) => true,
                    Value::Int(_) => matches!(
                        self.purpose,
                        Purpose::HostArgument {
                            allow_ints: true,
                            ..
                        }
                    ),
                    _ => false,
                };
                answer(self, fits);
            }
            RtType::Bool => answer(self, matches!(value.plain_ref(), Value::Bool(_))),
            RtType::String => answer(self, matches!(value.plain_ref(), Value::String(_))),
            RtType::None => answer(self, matches!(value.plain_ref(), Value::None)),
            RtType::Range => answer(self, value.range_parts().is_some()),
            RtType::Bytes => answer(self, matches!(value.plain_ref(), Value::Bytes(_))),
            RtType::Literal(literal) => answer(
                self,
                !matches!(value, Value::Marked(_))
                    && std::mem::discriminant(&literal) == std::mem::discriminant(&value)
                    && values_equal(&literal, &value),
            ),
            RtType::Union(members) => {
                let lazy = Lazy::done(value);
                let mut rest = Alternatives::new(&members);
                let Some(first) = rest.next(program) else {
                    return answer(self, false);
                };
                if !rest.pending.is_empty() {
                    self.frames.push(TestFrame::Any(lazy.clone(), rest));
                }
                self.frames.push(TestFrame::Test(lazy, first));
            }
            // A list's rest is tested last, as a list of the same type, so
            // that its items are found only as far as the test goes.
            RtType::List(element) => match value.plain_ref() {
                Value::List(list) => {
                    let rest = list
                        .rest()
                        .map(|rest| Goal::Is(rest.clone(), RtType::List(element.clone())));
                    let goals: Vec<Goal> = rest
                        .into_iter()
                        .chain(
                            list.known()
                                .iter()
                                .rev()
                                .map(|item| Goal::Is(item.clone(), (*element).clone())),
                        )
                        .collect();
                    self.frames.push(TestFrame::All(goals));
                    answer(self, true);
                }
                _ => answer(self, false),
            },
            RtType::Tuple(items) => match value.plain_ref() {
                Value::List(list)
                    if list.known().len() == items.len()
                        || (list.rest().is_some() && list.known().len() < items.len()) =>
                {
                    let known = list.known().len();
                    let rest = list.rest().map(|rest| {
                        Goal::Is(rest.clone(), RtType::Tuple(items[known..].to_vec().into()))
                    });
                    let goals: Vec<Goal> = rest
                        .into_iter()
                        .chain(
                            list.known()
                                .iter()
                                .zip(items.iter())
                                .rev()
                                .map(|(item, ty)| Goal::Is(item.clone(), ty.clone())),
                        )
                        .collect();
                    self.frames.push(TestFrame::All(goals));
                    answer(self, true);
                }
                _ => answer(self, false),
            },
            RtType::Object(object_ty) => {
                let Value::Object(object) = value.plain_ref() else {
                    return answer(self, false);
                };
                let mut goals = Vec::with_capacity(object_ty.fields.len());
                // Only need to distinguish the remaining fields if there
                // are rests. Record their positions as we check the listed
                // fields, instead of searching all the keys a second time.
                let mut listed = if object_ty.rests.is_empty() {
                    Vec::new()
                } else {
                    vec![false; object.fields().len()]
                };
                for (key, _, ty) in &object_ty.fields {
                    let Some(at) = object.shape().position(key) else {
                        return answer(self, false);
                    };
                    goals.push(Goal::Is(object.fields()[at].clone(), ty.clone()));
                    if !listed.is_empty() {
                        listed[at] = true;
                    }
                }
                // Each other field a type for them takes must be of its
                // type.
                for (at, is_listed) in listed.into_iter().enumerate() {
                    if is_listed {
                        continue;
                    }
                    let name = &object.shape().fields()[at];
                    let field = &object.fields()[at];
                    for (key, ty) in &object_ty.rests {
                        goals.push(Goal::Implies {
                            key: Lazy::done(name.key.to_value()),
                            key_ty: key.clone(),
                            value: field.clone(),
                            value_ty: ty.clone(),
                        });
                    }
                }
                goals.reverse();
                self.frames.push(TestFrame::All(goals));
                answer(self, true);
            }
            RtType::Callable(callable) => {
                let Value::Function(function) = value.plain_ref() else {
                    return answer(self, false);
                };
                let body = program.body(function.body());
                let fits = match self.purpose {
                    Purpose::Language {
                        check_signatures: false,
                    } => body.shape().is_some_and(|own| own.fits(&callable.shape)),
                    Purpose::Language {
                        check_signatures: true,
                    } => program.callable_fits(body, &callable, false),
                    Purpose::HostArgument { .. } | Purpose::HostAnswer { .. } => {
                        self.erased |= body.needs_instance();
                        let checked = matches!(self.purpose, Purpose::HostAnswer { checked: true });
                        !body.is_stateful() && program.callable_fits(body, &callable, checked)
                    }
                };
                answer(self, fits);
            }
            RtType::Named(named) => {
                let def = program.type_def(named.def);
                match &def.kind {
                    TypeDefKind::Alias => {
                        self
                            .frames
                            .push(TestFrame::Test(Lazy::done(value), program.payload(&named)));
                    }
                    TypeDefKind::Distinct(mark) | TypeDefKind::Member { mark, .. } => {
                        match under_mark(&value, mark) {
                            Some(inner) => self
                                .frames
                                .push(TestFrame::Test(Lazy::done(inner.clone()), program.payload(&named))),
                            None => answer(self, false),
                        }
                    }
                    TypeDefKind::Enum(family) => answer(
                        self,
                        value.marks().any(|mark| {
                            matches!(&mark.id, crate::value::MarkId::Member { family: of, .. } if of == family)
                        }),
                    ),
                    // A host's value, which has no payload to test.
                    TypeDefKind::Extern(mark) => answer(
                        self,
                        matches!(value.plain_ref(), Value::Extern(host) if host.mark().id == *mark),
                    ),
                }
            }
            RtType::Implicit(member) => match under_mark(&value, &member.mark) {
                Some(inner) => self.frames.push(TestFrame::Test(
                    Lazy::done(inner.clone()),
                    member.payload.clone(),
                )),
                None => answer(self, false),
            },
            RtType::Type(bound) => answer(
                self,
                matches!(&value, Value::Type(ty) if program.type_fits(ty, &bound)),
            ),
            RtType::Exact(exact) => answer(
                self,
                matches!(&value, Value::Type(ty) if program.same_type(ty, &exact)),
            ),
        }
    }
}

/// Tests an already computed value, without ever asking for more work.
pub(crate) fn computed_fits(program: &Program, value: Value, ty: RtType) -> bool {
    TypeTesting::new(program, value, ty, false)
        .advance(program)
        .unwrap_or(false)
}

/// The value under the mark `id` that `value` carries, if it carries it.
fn under_mark<'v>(value: &'v Value, id: &crate::value::MarkId) -> Option<&'v Value> {
    let mut value = value;
    while let Value::Marked(marked) = value {
        if marked.mark.id == *id {
            return Some(&marked.value);
        }
        value = &marked.value;
    }
    None
}
