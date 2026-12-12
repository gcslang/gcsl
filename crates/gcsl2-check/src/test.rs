//! Telling a value's type while the program runs.
//!
//! `x is T` and the arms of a `match` test a value against a type. Most
//! types are told by the kind of value alone: an `Int`, a string, a list.
//! An object type is told by the fields the object has and what they hold,
//! and a tuple type by the list's length and items, so testing against one
//! computes those fields and items. Such a test is a boolean node of the
//! program, so the evaluator computes what it reads as it would anywhere
//! else, and only as far as the answer needs.
//!
//! The items of a `List<T>` and the parameters of a callable are not
//! tested: that would compute every item, or cannot be done at all. A
//! value whose type could be told apart only by them is reported.
//!
//! A type that refers to itself through what a test looks at, or that
//! holds types as values, is tested while the program runs, by the type
//! itself, and so is a type held in a variable: see
//! [`NodeKind::TestType`]. Such a test follows the value as deep as it
//! goes, computing what it needs, and runs on the evaluator's explicit
//! stacks.
//!
//! [`NodeKind::TestType`]: gcsl2_runtime::ir::NodeKind::TestType

use std::collections::HashSet;
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::ir::{ContainsKind, NodeId, NodeKind, TypeTest};
use gcsl2_runtime::{Int, Sequence, Value};

use crate::ty::{DeclId, FnTy, Literal, SharedType, replaced_by_rests};
use crate::{Checker, SlotAt, Ty};

mod callable;

/// How a test of a value's type is made.
pub(crate) enum Test {
    /// Every value passes.
    Any,
    /// A value passes if it passes any of these tests of its kind.
    Kind(Vec<TypeTest>),
    /// A value passes if this node, which reads it, gives `true`.
    Node(NodeId),
}

/// Where the value tested is: in a slot, or inside a value that is.
#[derive(Clone)]
enum Path {
    Slot(SlotAt),
    Item(Box<Path>, usize),
    Field(Box<Path>, gcsl2_runtime::Key),
}

impl Checker<'_> {
    /// The test of whether the value in `slot` is of type `ty`.
    pub(crate) fn type_test(&mut self, slot: SlotAt, ty: &Ty, span: Span) -> Test {
        // A type that refers to itself through what a test looks at, or that
        // holds types, is tested while the program runs, by the type itself.
        let pattern = Pattern::of(ty);
        if pattern.runtime {
            // An unavailable runtime type has already been diagnosed.
            // Never try to build an unbounded tree of static tests.
            let Some(ty) = self.type_value(ty, span).node else {
                return Test::Kind(Vec::new());
            };
            let value = self.load(slot, span);
            return Test::Node(self.add(
                NodeKind::TestType {
                    value,
                    ty,
                    check_signatures: false,
                },
                span,
            ));
        }
        if pattern.inside {
            return Test::Node(self.test_node(&Path::Slot(slot), ty, span));
        }
        match ty.tests() {
            None => Test::Any,
            Some(tests) => Test::Kind(tests),
        }
    }

    /// A node that reads the value at `path`.
    fn path_node(&mut self, path: &Path, span: Span) -> NodeId {
        match path {
            Path::Slot(slot) => self.load(*slot, span),
            Path::Item(list, index) => {
                let list = self.path_node(list, span);
                let index = i64::try_from(*index).expect("fewer than 2 ** 63 items");
                let index = self.add(NodeKind::Const(Value::Int(Int::from(index))), span);
                self.add(NodeKind::Index(Sequence::List, list, index), span)
            }
            Path::Field(object, name) => {
                let object = self.path_node(object, span);
                self.add(
                    NodeKind::FieldNamed {
                        object,
                        name: name.clone(),
                        hint: 0,
                        bind: false,
                    },
                    span,
                )
            }
        }
    }

    /// A boolean node that tells whether the value at `path` is of type
    /// `ty`.
    fn test_node(&mut self, path: &Path, ty: &Ty, span: Span) -> NodeId {
        let members: Vec<NodeId> = ty
            .test_members()
            .iter()
            .map(|member| self.member_test(path, member, span))
            .collect();
        let Some((last, rest)) = members.split_last() else {
            return self.add(NodeKind::Const(Value::Bool(false)), span);
        };
        rest.iter().rev().fold(*last, |node, member| {
            self.add(NodeKind::Or(*member, node), span)
        })
    }

    /// A boolean node that tells whether the value at `path` is of type
    /// `member`, which is not a union.
    fn member_test(&mut self, path: &Path, member: &Ty, span: Span) -> NodeId {
        let mut parts = Vec::new();
        match member {
            Ty::Any => return self.add(NodeKind::Const(Value::Bool(true)), span),
            Ty::Tuple(items) => {
                let value = self.path_node(path, span);
                parts.push(self.add(NodeKind::Is(vec![TypeTest::List], value), span));
                let value = self.path_node(path, span);
                parts.push(self.add(
                    NodeKind::HasLength {
                        list: value,
                        len: items.len(),
                    },
                    span,
                ));
                for (index, item) in items.iter().enumerate() {
                    if *item != Ty::Any {
                        let item_path = Path::Item(Box::new(path.clone()), index);
                        parts.push(self.test_node(&item_path, item, span));
                    }
                }
            }
            Ty::Object(object) => {
                let value = self.path_node(path, span);
                parts.push(self.add(NodeKind::Is(vec![TypeTest::Object], value), span));
                // Each field it lists, whether its key is a name or not.
                let listed = object
                    .fields()
                    .iter()
                    .map(|(name, field)| (gcsl2_runtime::Key::Name(name.clone()), field))
                    .chain(
                        object
                            .keyed_fields()
                            .iter()
                            .map(|(key, field)| (crate::ty::key_field_name(key).key, field)),
                    );
                for (key, field) in listed {
                    let value = self.path_node(path, span);
                    let needle = self.add(NodeKind::Const(key.to_value()), span);
                    parts.push(self.add(
                        NodeKind::Contains {
                            kind: ContainsKind::Key,
                            negate: false,
                            needle,
                            haystack: value,
                            by: None,
                            keys: None,
                        },
                        span,
                    ));
                    if *field != Ty::Any {
                        let field_path = Path::Field(Box::new(path.clone()), key);
                        parts.push(self.test_node(&field_path, field, span));
                    }
                }
            }
            other => {
                let tests = other.tests().expect("only `Any` has no tests");
                let value = self.path_node(path, span);
                return self.add(NodeKind::Is(tests, value), span);
            }
        }
        let (last, rest) = parts.split_last().expect("a part was added");
        rest.iter().rev().fold(*last, |node, part| {
            self.add(NodeKind::And(*part, node), span)
        })
    }

    /// Reports, if `pattern` cannot be told apart from what else a value of
    /// type `scrutinee` can be, because only the types of a list's items or
    /// a callable's parameters differ. Returns whether it did.
    pub(crate) fn report_indistinct(&mut self, scrutinee: &Ty, pattern: &Ty, span: Span) -> bool {
        let test = Pattern::of(pattern);
        if let Some(var) = test.parameter {
            self.report(
                Diagnostic::error(
                    format!(
                        "whether a value is {} cannot be told while the program runs",
                        crate::expr::quoted(&var)
                    ),
                    span,
                )
                .with_note(format!(
                    "{} is a type parameter, and a value does not carry the type its call gave it",
                    crate::expr::quoted(&var)
                ))
                .with_help("test against the types it can be given, or its bound"),
            );
            return true;
        }
        // TestType checks every list item and other field. A static
        // guard instead descends through just tuple items and listed
        // fields. Check that their shallow tests can decide the answer.
        if test.runtime && Self::undecidable_callable_test(scrutinee, pattern) {
            self.report_callable_test(span);
            return true;
        }
        self.report_shallow(
            scrutinee,
            pattern,
            span,
            test.inside && test.shallow && !test.runtime,
        )
    }

    fn report_shallow(&mut self, scrutinee: &Ty, pattern: &Ty, span: Span, nested: bool) -> bool {
        // A type for other fields would have to compute every field.
        let parts = pattern.test_members();
        let rests = parts.iter().any(|part| {
            matches!(part.unfold(), Ty::Object(object)
                if object.rests().iter().any(|(key, value)| *key != Ty::Any || *value != Ty::Any))
        });
        if rests {
            self.report(
                Diagnostic::error(
                    format!("`{pattern}` cannot be told apart from other objects while the program runs"),
                    span,
                )
                .with_note(
                    "a test looks at the fields an object type lists, not at every other field a type for them describes",
                )
                .with_help("test against the fields it lists, then read the others"),
            );
            return true;
        }
        // Structural tests look through marks. Derive the plain source
        // once, and only when the pattern needs it.
        let plain = std::cell::OnceCell::new();
        let source = || plain.get_or_init(|| scrutinee.operational());
        for part in parts.iter() {
            if nested && matches!(part, Ty::Object(_) | Ty::Tuple(_)) {
                for member in source().test_members().iter() {
                    if !member.fits(part)
                        && Self::test_fields(member, part).is_some_and(|fields| {
                            fields
                                .into_iter()
                                .any(|(a, b)| self.report_shallow(&a, b, span, true))
                        })
                    {
                        return true;
                    }
                }
                continue;
            }
            if let Ty::Function(function) = part {
                if self.report_undecided_callable(source(), function, span) {
                    return true;
                }
                continue;
            }
            let Ty::List(element) = part else {
                continue;
            };
            if **element == Ty::Any {
                continue;
            }
            let members = source().test_members();
            // A tuple with disjoint items still passes the shallow
            // list test, which only asks whether the value is a list.
            let confused = members.iter().find(|member| {
                matches!(member, Ty::List(_) | Ty::Tuple(_) | Ty::Any) && !member.fits(part)
            });
            if let Some(confused) = confused {
                self.report(
                    Diagnostic::error(
                        format!("`{part}` cannot be told apart from other lists while the program runs"),
                        span,
                    )
                    .with_note(format!("the value can also be `{confused}`"))
                    .with_note(
                        "a test looks at a value's kind, an object's fields and a list's length, not at the type of a list's items",
                    )
                    .with_help("test against `List<Any>`, then test the items"),
                );
                return true;
            }
        }
        false
    }

    /// Match fields within one alternative at a time. When the tag or
    /// tuple length already rules this alternative out, its other fields
    /// cannot make the test ambiguous.
    fn test_fields<'a>(source: &Ty, target: &'a Ty) -> Option<Vec<(Ty, &'a Ty)>> {
        let mut checks = Vec::new();
        match target {
            Ty::Tuple(items) => match source {
                Ty::Tuple(given) if given.len() == items.len() => {
                    checks.extend(given.iter().cloned().zip(items.iter()));
                }
                Ty::List(item) => checks.extend(items.iter().map(|ty| ((**item).clone(), ty))),
                Ty::Any => checks.extend(items.iter().map(|ty| (Ty::Any, ty))),
                _ => return None,
            },
            Ty::Object(row) => {
                let actual = match source {
                    Ty::Object(row) => Some(row),
                    Ty::Any => None,
                    _ => return None,
                };
                for (name, ty) in row.fields() {
                    let field = actual.and_then(|a| {
                        a.lookup(name).or_else(|| {
                            replaced_by_rests(
                                a.rests(),
                                &Ty::Literal(Literal::String(name.clone())),
                            )
                        })
                    });
                    checks.push((field.unwrap_or(Ty::Any), ty));
                }
                for (key, ty) in row.keyed_fields() {
                    let field = actual.and_then(|a| {
                        a.keyed_field(key)
                            .cloned()
                            .or_else(|| replaced_by_rests(a.rests(), key))
                    });
                    checks.push((field.unwrap_or(Ty::Any), ty));
                }
            }
            _ => return None,
        }
        if checks.iter().any(|(a, b)| rules_out(a, b)) {
            return None;
        }
        Some(checks)
    }

    /// Reports, if a test against the callable type `pattern` cannot be
    /// decided for every value of type `scrutinee`, which can be a callable.
    /// Returns whether it did.
    ///
    /// A test looks at how a callable is called: how many parameters it
    /// has, which have defaults, which are `...rest`, which take callables
    /// that can be stored, and whether it is ordered. It cannot look at the
    /// types of its parameters or result. So it decides the test for a
    /// value whose callable types are all known, if every one either fits
    /// `pattern` or is called differently. For a value that can be `Any`,
    /// it decides it only if every callable called the way `pattern`
    /// says fits it.
    fn report_undecided_callable(
        &mut self,
        scrutinee: &Ty,
        pattern: &Arc<FnTy>,
        span: Span,
    ) -> bool {
        let shape = pattern.shape();
        for member in scrutinee.test_members().iter() {
            let undecided = match member {
                Ty::Function(function) => !function.fits(pattern) && function.shape().fits(&shape),
                // Its parameters' types are known only at each call, so no
                // callable type can be decided for it.
                Ty::Lambda(_) => true,
                Ty::Any | Ty::Callable => !pattern.decided_by_shape(),
                _ => false,
            };
            if !undecided {
                continue;
            }
            let diagnostic = Diagnostic::error(
                format!("whether a value is `{pattern}` cannot be decided while the program runs"),
                span,
            );
            let diagnostic = match member {
                Ty::Any | Ty::Callable => diagnostic
                    .with_note("the value can be any callable")
                    .with_note(
                        "a test can tell how a callable is called: how many parameters it has, how each is given, and whether it is ordered; it cannot tell the types of its parameters or its result",
                    )
                    .with_help(
                        format!("give the value its callable type where it is made, rather than `{member}`"),
                    ),
                Ty::Lambda(_) => diagnostic
                    .with_note(format!(
                        "the value can be `{member}`, a lambda whose parameters' types each call decides"
                    ))
                    .with_help("write the types of the lambda's parameters"),
                other => diagnostic
                    .with_note(format!("the value can also be `{other}`, which is called the same way"))
                    .with_note(
                        "a test can tell how a callable is called, not the types of its parameters or its result",
                    )
                    .with_help("test against the type of every callable it can be"),
            };
            self.report(diagnostic);
            return true;
        }
        false
    }
}

/// Only use distinctions made by the test itself. In particular, a
/// mismatch between the types of two lists' items proves nothing here.
fn rules_out(source: &Ty, target: &Ty) -> bool {
    fn scalar(ty: &Ty) -> bool {
        matches!(
            ty,
            Ty::Literal(_)
                | Ty::Int
                | Ty::Bool
                | Ty::Float
                | Ty::None
                | Ty::String
                | Ty::Bytes
                | Ty::Range
        )
    }
    match (source.unfold(), target.unfold()) {
        (Ty::Tuple(a), Ty::Tuple(b)) => a.len() != b.len(),
        (a, b) if scalar(a) && scalar(b) => !a.fits(b) && !b.fits(a),
        _ => false,
    }
}

/// What it takes to test a value against a written type. Inspect the same
/// listed fields and tuple items as the test itself. A marked value can
/// be recognised by its mark alone, except when the recursive test needs
/// to follow its payload.
#[derive(Default)]
struct Pattern {
    inside: bool,
    shallow: bool,
    runtime: bool,
    parameter: Option<Arc<str>>,
}

impl Pattern {
    fn of(ty: &Ty) -> Self {
        let mut walk = Inspect::default();
        walk.visit(ty, false);
        walk.pattern
    }
}

#[derive(Default)]
struct Inspect {
    pattern: Pattern,
    path: Vec<DeclId>,
    visits: usize,
    visited: HashSet<(bool, SharedType)>,
}

impl Inspect {
    fn visit(&mut self, ty: &Ty, marked: bool) {
        if self.pattern.parameter.is_some() || (marked && self.pattern.runtime) {
            return;
        }
        // A second use of an alias can have different arguments.
        // Remember only identical applications in the borrowed graph.
        self.visits += 1;
        if self.visits > 16
            && let Some(key) = SharedType::for_conversion(ty)
            && !self.visited.insert((marked, key))
        {
            return;
        }
        match ty {
            Ty::Named(named) => {
                let recursive = named.def.is_recursive();
                if recursive {
                    if self.path.contains(named.def.id()) {
                        self.pattern.runtime = true;
                        return;
                    }
                    self.path.push(named.def.id().clone());
                }
                self.visit(named.payload(), marked || !named.def.is_alias());
                if recursive {
                    self.path.pop();
                }
            }
            Ty::Type(_) | Ty::Exact(_) if !marked => {
                self.pattern.runtime = true;
                // Checking a type held as a value needs its entire
                // bound, including any nested type arguments.
                ty.any_var(|var| {
                    self.pattern.parameter = Some(var.name.clone());
                    true
                });
            }
            Ty::Var(var) if !marked => self.pattern.parameter = Some(var.name.clone()),
            Ty::List(element) if !marked && **element != Ty::Any => self.pattern.shallow = true,
            Ty::Function(_) if !marked => self.pattern.shallow = true,
            Ty::Union(members) | Ty::Tuple(members) => {
                self.pattern.inside |= !marked && matches!(ty, Ty::Tuple(_));
                for member in members.iter() {
                    self.visit(member, marked);
                }
            }
            Ty::Object(object) => {
                self.pattern.shallow |= !marked && !object.rests().is_empty();
                self.pattern.inside |=
                    !marked && (!object.fields().is_empty() || !object.keyed_fields().is_empty());
                for field in object
                    .spreads()
                    .iter()
                    .chain(object.fields().iter().map(|(_, field)| field))
                    .chain(object.keyed_fields().iter().map(|(_, field)| field))
                {
                    self.visit(field, marked);
                }
            }
            _ => {}
        }
    }
}
