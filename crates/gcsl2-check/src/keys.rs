//! Keys of objects' fields, and reading a field through a key.
//!
//! A key is any value that can be compared: a name, which is a string, or
//! an integer, a boolean, `none`, a float, or a list or an object of such
//! values. A callable, a range or a type is never a key. An object type
//! lists the fields it knows, by name, `{ http: Int }`, or by another key,
//! `{ [80]: String }`, and can give a type to every other field whose key
//! is of a type, `{ [String]: Int }`: an object of it can have any number
//! of those.
//!
//! `obj["name"]`, `obj[key]` and `obj.$key` read a field. A key known
//! before the program runs reads the field it names, which must be there.
//! One known only while it runs gives an optional value: the union of the
//! types of the fields it could name, and `none`, which it gives when the
//! object has no such field. Such a read finds only the fields the type
//! knows of: an object can have more, as a value narrowed from `Any` can,
//! whose values could be of any type.

use std::collections::HashMap;
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::ir::NodeKind;
use gcsl2_runtime::{Key, KeyFilter};
use gcsl2_syntax::ast::Expr;

use crate::expr::{Operand, quoted};
use crate::ty::{DeclId, Literal, NamedTy, ObjectTy, key_field_name};
use crate::{Checker, Ty, Typed};

/// Which keys a read through a computed key, or a loop over an object of
/// type `object`, can find: those it lists, and those its types for other
/// fields take.
fn key_filter(object: &ObjectTy) -> KeyFilter {
    let mut keys: Vec<Key> = object
        .fields()
        .iter()
        .map(|(name, _)| Key::Name(name.clone()))
        .collect();
    keys.extend(
        object
            .keyed_fields()
            .iter()
            .map(|(key, _)| key_field_name(key).key),
    );
    // The fields of a type parameter's value are its bound's.
    for spread in object.spreads() {
        if let Some(bound) = spread.as_object() {
            keys.extend(key_filter(&bound).keys);
        }
    }
    let tests = object.rests().iter().map(|(key, _)| key.tests()).collect();
    KeyFilter { keys, tests }
}

/// Reuse the same ordered list of names for repeated operations on a
/// wide record. The runtime also remembers which filters keep it whole.
pub(crate) fn shared_filter(object: &ObjectTy) -> Arc<KeyFilter> {
    let make = || Arc::new(key_filter(object));
    match object.named_filter() {
        Some(filter) => filter.get_or_init(make).clone(),
        None => make(),
    }
}

/// All keys visible through at least one member, in member order.
pub(crate) fn member_filter(objects: &[Arc<ObjectTy>]) -> Arc<KeyFilter> {
    if let [object] = objects {
        return shared_filter(object);
    }
    let mut filter = KeyFilter::default();
    for object in objects {
        let more = key_filter(object);
        filter.keys.extend(more.keys);
        filter.tests.extend(more.tests);
    }
    Arc::new(filter)
}

#[test]
fn only_plain_records_share_the_filter_of_their_names() {
    let fields = (0..64).map(|i| (format!("p{i}").into(), Ty::Int)).collect();
    let object = Arc::new(ObjectTy::new(fields));
    let filter = shared_filter(&object);
    assert!(Arc::ptr_eq(
        &filter,
        &member_filter(std::slice::from_ref(&object))
    ));
    let mut reversed = object.fields().to_vec();
    reversed.reverse();
    let other = Arc::new(object.with_fields(reversed));
    assert!(shared_filter(&other).keys[0].is("p63"));
    let both = member_filter(&[object.clone(), other]);
    assert!(both.keys[0].is("p0"));
    assert!(both.keys[64].is("p63"));
    let open = ObjectTy::keyed(
        vec![],
        object.fields().to_vec(),
        vec![],
        vec![(Ty::String, Ty::Int)],
    );
    assert!(open.named_filter().is_none());
    assert_eq!(shared_filter(&open).tests.len(), 1);
}

/// The keys a key looked for in an object of type `object` can find, as
/// [`key_filter`] gives them, or `None` if it finds every key, as for
/// `Object`.
pub(crate) fn finding_filter(object: &ObjectTy) -> Option<Arc<KeyFilter>> {
    let filter = shared_filter(object);
    (!filter.tests.iter().any(Option::is_none)).then_some(filter)
}

/// The member of `ty` that keeps a value of it from being a key, if one
/// does: a callable, a range, a type, or `Any`, which can be any of them.
pub(crate) fn not_a_key(ty: &Ty) -> Option<Ty> {
    not_a_key_in(ty, &mut HashMap::new())
}

/// Group by declaration and literal arguments. Full equality compares
/// the remaining arguments and implicit enum payloads in each group.
type KeyUses = HashMap<(DeclId, Vec<Option<Literal>>), Vec<Arc<NamedTy>>>;

/// Check each named type once, including aliases shared by many fields.
/// Two uses of the same declaration with different arguments can hold
/// different values, as in `[Box<Int>, Box<Range>]`.
fn not_a_key_in(ty: &Ty, seen: &mut KeyUses) -> Option<Ty> {
    match ty {
        Ty::Int | Ty::Float | Ty::Bool | Ty::String | Ty::Bytes | Ty::None | Ty::Literal(_) => None,
        Ty::Never | Ty::Error => None,
        Ty::List(element) => not_a_key_in(element, seen),
        Ty::Tuple(items) | Ty::Union(items) => {
            items.iter().find_map(|item| not_a_key_in(item, seen))
        }
        Ty::Object(object) => object
            .fields()
            .iter()
            .map(|(_, ty)| ty)
            .chain(object.keyed_fields().iter().map(|(_, ty)| ty))
            .chain(object.rests().iter().map(|(_, ty)| ty))
            .chain(object.spreads())
            .find_map(|ty| not_a_key_in(ty, seen)),
        Ty::Named(named) => {
            // A written key can be checked while declarations are still
            // being resolved. Inspect the first use, but stop an invalid
            // growing recursion until the declaration check reports it.
            if !named.def.recursion_checked()
                && crate::named::growing_reference(&named.def).is_some()
                && seen.keys().any(|(id, _)| id == named.def.id())
            {
                return None;
            }
            let literals = named
                .args
                .iter()
                .map(|arg| match arg {
                    Ty::Literal(value) => Some(value.clone()),
                    _ => None,
                })
                .collect();
            let uses = seen.entry((named.def.id().clone(), literals)).or_default();
            if uses.contains(named) {
                return None;
            }
            uses.push(named.clone());
            not_a_key_in(named.payload(), seen)
        }
        // A parameter a written object type takes as a key type is given
        // only types of keys, which each call checks.
        Ty::Var(var) if var.is_keyed() => None,
        Ty::Var(var) => not_a_key_in(&var.bound(), seen),
        other => Some(other.clone()),
    }
}

#[test]
fn key_check_visits_each_shared_alias_once() {
    use crate::ty::{DefKind, Role, TypeDef};
    use gcsl2_diagnostics::FileId;

    let mut ty = Ty::Int;
    for file in 0..12 {
        let span = Span::new(FileId::from_index(file), Default::default());
        let id = DeclId::At(span, Role::Type);
        let def = Arc::new(TypeDef::new(id, "Pair".into(), vec![], DefKind::Alias));
        def.set_target(ty);
        let alias = || Ty::Named(Arc::new(NamedTy::new(def.clone(), vec![])));
        ty = Ty::Tuple(Arc::from([alias(), alias()]));
    }
    let mut seen = HashMap::new();
    assert_eq!(not_a_key_in(&ty, &mut seen), None);
    assert_eq!(seen.values().map(Vec::len).sum::<usize>(), 12);
}

/// The literal key a key of type `ty` is, if it can be only one: a literal
/// or `none`.
pub(crate) fn literal_key(ty: &Ty) -> Option<Ty> {
    match ty.unfold() {
        literal @ (Ty::Literal(_) | Ty::None) => Some(literal.clone()),
        _ => None,
    }
}

/// A listed field and its position in `ObjectTy::shape`, without making
/// and indexing that entire shape for each read. A field supplied only
/// by a spread has no listed position and uses the default hint.
fn literal_field(object: &ObjectTy, key: &Ty) -> Option<(usize, Ty)> {
    if let Ty::Literal(Literal::String(name)) = key {
        if let Some((index, ty)) = object.field(name) {
            return Some((index, ty.clone()));
        }
        return object.lookup(name).map(|ty| (0, ty));
    }
    let offset = object.fields().len();
    object
        .keyed_fields()
        .iter()
        .enumerate()
        .find_map(|(index, (listed, ty))| (listed == key).then(|| (offset + index, ty.clone())))
}

#[test]
fn literal_field_hints_match_runtime_shape_positions() {
    let name = |s: &str| Ty::Literal(Literal::String(s.into()));
    let number = Ty::Literal(Literal::Int(42.into()));
    let flag = Ty::Literal(Literal::Bool(false));
    for n in [3, 32, 128] {
        let mut fields: Vec<_> = (0..n)
            .map(|i| (format!("name-{i}").into(), Ty::Int))
            .collect();
        fields.push(("name-1".into(), Ty::String));
        let spread = ObjectTy::new(vec![("extra".into(), Ty::Bytes)]);
        let object = ObjectTy::keyed(
            vec![Ty::Object(Arc::new(spread))],
            fields,
            vec![
                (number.clone(), Ty::Bool),
                (Ty::None, Ty::Float),
                (flag.clone(), Ty::Int),
            ],
            vec![],
        );
        let shape = object.shape();
        for key in [
            name("name-1"),
            name("name-2"),
            name("extra"),
            number.clone(),
            Ty::None,
            flag.clone(),
        ] {
            let at = shape.position(&key_field_name(&key).key).unwrap_or(0);
            assert_eq!(literal_field(&object, &key).unwrap().0, at);
        }
        assert_eq!(literal_field(&object, &name("name-1")), Some((1, Ty::Int)));
        assert_eq!(literal_field(&object, &name("missing")), None);
    }
}

impl Checker<'_> {
    /// `object.name`, read at `span`, if a type for other fields of the
    /// object takes `name`: an optional value, since the object may not
    /// have the field. `None` if none does.
    pub(crate) fn read_through_rests(
        &mut self,
        object: &Operand,
        name: &str,
        span: Span,
    ) -> Option<Typed> {
        let literal = Ty::Literal(Literal::String(name.into()));
        let operational = object.ty.operational();
        let taken = operational.members().iter().any(|member| {
            matches!(member, Ty::Object(object)
                if object.rests().iter().any(|(key, _)| literal.fits(key)))
        });
        if !taken {
            return None;
        }
        let node = self.add(
            NodeKind::Const(gcsl2_runtime::Value::String(name.into())),
            span,
        );
        let key = Typed::new(node, literal);
        // A field that may be absent, read with a dot, is an optional value.
        Some(self.read_key(object, &key, span, span, true))
    }

    /// `object[key]`, a field of an object read through a key, at `span`.
    pub(crate) fn index_object(
        &mut self,
        object: &Operand,
        key: &Typed,
        key_expr: &Expr,
        span: Span,
    ) -> Typed {
        let key_span = self.span(key_expr.syntax());
        let typed = self.read_key(object, key, key_span, span, false);
        if typed.ty != Ty::Error {
            self.note_key_read(&object.ty, &key.ty, key_span);
        }
        typed
    }

    /// `object.$key`, a field of an object whose name `key` computes, at
    /// `span`.
    pub(crate) fn computed_field(
        &mut self,
        object: &Operand,
        key: &Typed,
        key_span: Span,
        span: Span,
    ) -> Typed {
        if key.ty != Ty::Error && !key.ty.is_string() {
            self.report(
                Diagnostic::error(
                    format!(
                        "`$` computes a field's name from a string, not from {}",
                        key.ty.with_article()
                    ),
                    key_span,
                )
                .with_help("to read a field whose key is not a name, use `obj[key]`"),
            );
            return Typed::ERROR;
        }
        let typed = self.read_key(object, key, key_span, span, false);
        if typed.ty != Ty::Error {
            self.note_key_read(&object.ty, &key.ty, key_span);
        }
        typed
    }

    /// A field of `object` read through `key`, at `key_span`, for the read
    /// at `span`. A key known only while running that is not there throws
    /// `Error::KeyNotFound`, unless the read is `optional`, when it gives
    /// `none`.
    fn read_key(
        &mut self,
        object: &Operand,
        key: &Typed,
        key_span: Span,
        span: Span,
        optional: bool,
    ) -> Typed {
        if key.ty == Ty::Error || object.ty == Ty::Error {
            return Typed::ERROR;
        }
        if let Some(member) = not_a_key(&key.ty) {
            self.report(
                Diagnostic::error(
                    format!(
                        "a key is a value that can be compared, not {}",
                        member.with_article()
                    ),
                    key_span,
                )
                .with_primary_label(format!("this is {}", key.ty.with_article())),
            );
            return Typed::ERROR;
        }
        let operational = object.ty.operational();
        let objects: Option<Vec<Arc<ObjectTy>>> = operational
            .members()
            .iter()
            .map(|member| match member {
                Ty::Object(object) => Some(object.clone()),
                _ => None,
            })
            .collect();
        let Some(objects) = objects.filter(|objects| !objects.is_empty()) else {
            let diagnostic = Diagnostic::error(
                format!(
                    "`[…]` reads from a list, a string or an object, not {}",
                    object.ty.with_article()
                ),
                span,
            )
            .with_label(object.span, format!("this is {}", object.ty.with_article()));
            self.report(self.blame(diagnostic, &[object.span]));
            return Typed::ERROR;
        };
        // A key that is one literal names one field, which every object it
        // can be must have.
        if let Some(literal) = literal_key(&key.ty) {
            let found: Option<Vec<_>> = objects
                .iter()
                .map(|object| literal_field(object, &literal))
                .collect();
            if let Some(found) = found {
                let hint = u32::try_from(found[0].0).unwrap_or(0);
                let ty = Ty::union(found.into_iter().map(|(_, ty)| ty));
                let key = match &literal {
                    Ty::Literal(Literal::String(name)) => Key::Name(name.clone()),
                    other => key_field_name(other).key,
                };
                let node = self.add(
                    NodeKind::FieldNamed {
                        object: object.node,
                        name: key,
                        hint,
                        bind: crate::block::has_function(&ty),
                    },
                    span,
                );
                return Typed::new(node, ty);
            }
        }
        // Otherwise the fields it could name, and `none`.
        let mut found: Vec<Ty> = Vec::new();
        for object in &objects {
            for (name, ty) in object.fields() {
                if Ty::Literal(Literal::String(name.clone())).fits(&key.ty) {
                    found.push(ty.clone());
                }
            }
            for (listed, ty) in object.keyed_fields() {
                // An integer key is found by an equal float.
                if listed.fits_converting(&key.ty) {
                    found.push(ty.clone());
                }
            }
            for (rest, ty) in object.rests() {
                if key.ty.intersect(rest) != Ty::Never {
                    found.push(ty.clone());
                }
            }
        }
        if found.is_empty() {
            let shown = match literal_key(&key.ty) {
                Some(Ty::Literal(Literal::String(name))) => quoted(&name),
                Some(other) => format!("`[{other}]`"),
                None => format!("of type `{}`", key.ty.widen()),
            };
            let diagnostic =
                Diagnostic::error(format!("this object has no field {shown}"), key_span)
                    .with_label(object.span, format!("this is `{}`", object.ty));
            self.report(self.blame(diagnostic, &[object.span]));
            return Typed::ERROR;
        }
        // A key that is not there throws, or gives `none` to a read that
        // asks whether it is.
        if optional {
            found.push(Ty::None);
        }
        let ty = Ty::union(found);
        let Some(key_node) = key.node else {
            return Typed::ERROR;
        };
        let key_node = self.key_by(key_node, key_span);
        let node = self.add(
            NodeKind::Lookup {
                object: object.node,
                key: key_node,
                filter: member_filter(&objects),
                optional,
            },
            span,
        );
        Typed::new(node, ty)
    }
}
