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

use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::ir::{ContainsKind, NodeId, NodeKind, TypeTest};
use gcsl2_runtime::{Int, Sequence, Value};

use crate::ty::{DeclId, FnTy};
use crate::{Checker, SlotAt, Ty};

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
        if (endless(ty, &mut Vec::new()) || holds_types(ty))
            && let Some(rt) = self.rt_type(ty, &std::collections::HashMap::new())
        {
            let value = self.load(slot, span);
            let ty = self.add(
                NodeKind::Const(gcsl2_runtime::Value::Type(Arc::new(rt))),
                span,
            );
            return Test::Node(self.add(NodeKind::TestType { value, ty }, span));
        }
        if looks_inside(ty) {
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
            .members()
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
        if let Some(var) = type_param(pattern, &mut Vec::new()) {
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
        // A type for other fields would have to compute every field.
        let rests = pattern.members().iter().any(|part| {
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
        for part in pattern.members().iter() {
            if let Ty::Function(function) = part {
                if self.report_undecided_callable(scrutinee, function, span) {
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
            let members = scrutinee.members();
            let confused = members.iter().find(|member| {
                matches!(member, Ty::List(_) | Ty::Tuple(_) | Ty::Any)
                    && !member.fits(part)
                    && member.intersect(part) != Ty::Never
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
        for member in scrutinee.members().iter() {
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

/// The name of a type parameter `ty` holds where a test would look at it,
/// if it holds one.
fn type_param(ty: &Ty, seen: &mut Vec<DeclId>) -> Option<std::sync::Arc<str>> {
    match ty {
        Ty::Named(named) if named.def.is_alias() => {
            if seen.contains(named.def.id()) {
                return None;
            }
            seen.push(named.def.id().clone());
            type_param(named.payload(), seen)
        }
        Ty::Var(var) => Some(var.name.clone()),
        Ty::Union(members) | Ty::Tuple(members) => {
            members.iter().find_map(|member| type_param(member, seen))
        }
        Ty::Object(object) => object
            .spreads()
            .iter()
            .chain(object.fields().iter().map(|(_, field)| field))
            .find_map(|member| type_param(member, seen)),
        _ => None,
    }
}

/// Whether a test against `ty` would go on without end, because the type
/// refers to itself through what a test looks at: an object's fields or a
/// tuple's items. `path` holds the types that refer to themselves that it
/// was reached through.
fn endless(ty: &Ty, path: &mut Vec<DeclId>) -> bool {
    match ty {
        Ty::Named(named) => {
            let id = named.def.id();
            if named.def.is_recursive() {
                if path.contains(id) {
                    return true;
                }
                path.push(id.clone());
            }
            let found = endless(named.payload(), path);
            if named.def.is_recursive() {
                path.pop();
            }
            found
        }
        Ty::Union(members) | Ty::Tuple(members) => {
            members.iter().any(|member| endless(member, path))
        }
        Ty::Object(object) => object
            .fields()
            .iter()
            .any(|(_, field)| endless(field, path)),
        _ => false,
    }
}

/// Whether a test against `ty` looks at a type held in a value: whether it
/// holds `Type<X>` or `typeof X` where a test looks.
fn holds_types(ty: &Ty) -> bool {
    let mut seen = Vec::new();
    holds_types_in(ty, &mut seen)
}

fn holds_types_in(ty: &Ty, seen: &mut Vec<DeclId>) -> bool {
    match ty {
        Ty::Type(_) | Ty::Exact(_) => true,
        Ty::Named(named) if named.def.is_alias() => {
            if seen.contains(named.def.id()) {
                return false;
            }
            seen.push(named.def.id().clone());
            holds_types_in(named.payload(), seen)
        }
        Ty::Union(members) | Ty::Tuple(members) => {
            members.iter().any(|member| holds_types_in(member, seen))
        }
        Ty::Object(object) => object
            .fields()
            .iter()
            .map(|(_, field)| field)
            .chain(object.keyed_fields().iter().map(|(_, field)| field))
            .any(|field| holds_types_in(field, seen)),
        _ => false,
    }
}

/// Whether a test against `ty` must look inside the value: at an object's
/// fields or a tuple's items.
fn looks_inside(ty: &Ty) -> bool {
    ty.members().iter().any(|member| match member {
        Ty::Tuple(_) => true,
        Ty::Object(object) => !object.fields().is_empty(),
        _ => false,
    })
}
