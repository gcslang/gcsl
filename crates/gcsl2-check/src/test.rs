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

use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::ir::{ContainsKind, NodeId, NodeKind, TypeTest};
use gcsl2_runtime::{Int, Sequence, Value};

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
    Field(Box<Path>, Arc<str>),
}

impl Checker {
    /// The test of whether the value in `slot` is of type `ty`.
    pub(crate) fn type_test(&mut self, slot: SlotAt, ty: &Ty, span: Span) -> Test {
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
                for (name, field) in object.fields() {
                    let value = self.path_node(path, span);
                    let key = self.add(NodeKind::Const(Value::String(name.clone())), span);
                    parts.push(self.add(
                        NodeKind::Contains {
                            kind: ContainsKind::Key,
                            negate: false,
                            needle: key,
                            haystack: value,
                        },
                        span,
                    ));
                    if *field != Ty::Any {
                        let field_path = Path::Field(Box::new(path.clone()), name.clone());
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
        for part in pattern.members() {
            let kind = match part {
                Ty::List(element) if **element != Ty::Any => "lists",
                Ty::Function(_) => "functions",
                _ => continue,
            };
            let confused = scrutinee.members().iter().find(|member| {
                let same_kind = match part {
                    Ty::List(_) => matches!(member, Ty::List(_) | Ty::Tuple(_) | Ty::Any),
                    _ => matches!(member, Ty::Function(_) | Ty::Any),
                };
                same_kind && !member.fits(part) && member.intersect(part) != Ty::Never
            });
            if let Some(confused) = confused {
                let help = if kind == "lists" {
                    "test against `List<Any>`, then test the items"
                } else {
                    "test against the type of every callable it can be"
                };
                self.report(
                    Diagnostic::error(
                        format!("`{part}` cannot be told apart from other {kind} while the program runs"),
                        span,
                    )
                    .with_note(format!("the value can also be `{confused}`"))
                    .with_note(
                        "a test looks at a value's kind, an object's fields and a list's length, not at the type of a list's items or a callable's parameters",
                    )
                    .with_help(help),
                );
                return true;
            }
        }
        false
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
