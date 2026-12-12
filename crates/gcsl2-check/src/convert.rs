//! Converting a value to a type it fits.
//!
//! A value given a type, by a written type, a parameter or a declared
//! result, becomes exactly that type. An integer where a float is expected
//! becomes a float, and an object given a type with fewer fields loses the
//! others, inside lists and other objects too. The new object shares the
//! original's lazy values, so nothing is computed by converting.
//!
//! The checker works out a [`Coercion`] from the type expected. Where it
//! knows the value's type too, it can rule out incompatible alternatives
//! without forcing fields and omit unnecessary conversions.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use gcsl2_runtime::ir::Coercion;

use crate::ty::SharedType;
use crate::{Checker, Ty, TypeDef};

mod branches;
mod objects;

pub(crate) use branches::BranchSources;

/// Repeated uses of an alias in one conversion can share the whole
/// conversion below it. Keep plans local to this walk: recursive plans
/// carry indices into this checker's own program. The root type keeps
/// each declaration alive through its uses for the duration of the walk.
#[derive(Default)]
struct AliasPlans {
    // An inferred type can have the same sharing without any alias.
    // Grouping union members makes temporary types, so retain the keys.
    cached: HashMap<SharedType, (Ty, Option<Arc<Coercion>>)>,
    // Two fields can share a whole group of aliases after grouping
    // projections by their keys. Cache that work just like a lone alias.
    groups: HashMap<Vec<*const TypeDef>, Option<Arc<Coercion>>>,
}

struct FieldPlan {
    // A field can come from a temporary union. Keep both keys alive.
    _types: (Ty, Ty),
    plan: Option<Arc<Coercion>>,
}

/// For a conversion from a known type, the source, target and whether
/// fields are stripped all matter.
#[derive(Default)]
struct FieldPlans {
    cached: HashMap<(SharedType, SharedType, bool), FieldPlan>,
    /// A bound guarantees the listed fields, but can hide additional
    /// fields, including in objects nested inside it.
    through_bound: bool,
}

fn through_bound(ty: &Ty) -> bool {
    fn visit(ty: &Ty, seen: &mut HashSet<SharedType>) -> bool {
        match ty.unfold() {
            Ty::Var(_) => true,
            Ty::Union(members) => {
                if let Some(key) = SharedType::for_conversion(ty)
                    && !seen.insert(key)
                {
                    return false;
                }
                members.iter().any(|member| visit(member, seen))
            }
            Ty::Named(named) if !named.def.is_recursive() => visit(named.payload(), seen),
            _ => false,
        }
    }
    visit(ty, &mut HashSet::new())
}

/// A full projection has no source type. Before flattening a union of
/// aliases, rule out the leaves that can require any work at all, even
/// deep inside tuples or lists. This proof cannot be used for a known
/// source, which might need to lose a mark along the way.
fn needs_projection(ty: &Ty, seen: &mut HashSet<SharedType>) -> bool {
    if let Some(key) = SharedType::for_conversion(ty)
        && !seen.insert(key)
    {
        return false;
    }
    match ty {
        Ty::Named(named) if named.def.is_alias() => {
            named.def.is_recursive() || needs_projection(named.payload(), seen)
        }
        Ty::Union(members) | Ty::Tuple(members) => {
            members.iter().any(|member| needs_projection(member, seen))
        }
        Ty::List(item) => needs_projection(item, seen),
        Ty::Float | Ty::Object(_) | Ty::Function(_) | Ty::Callable => true,
        _ => false,
    }
}

/// Expose alternatives hidden behind aliases before grouping lists.
/// Recursive aliases must keep their own conversion-table entries, and
/// an alias for a single object can keep sharing its cached field plan.
fn projection_members(members: &[Ty]) -> Cow<'_, [Ty]> {
    fn expand(mut member: &Ty) -> Option<&Ty> {
        while let Ty::Named(named) = member
            && named.def.is_alias()
            && !named.def.is_recursive()
        {
            member = named.payload();
            if matches!(member, Ty::List(_) | Ty::Tuple(_) | Ty::Union(_)) {
                return Some(member);
            }
        }
        None
    }
    let mut flat = None;
    for (index, member) in members.iter().enumerate() {
        if let Some(inner) = expand(member) {
            let flat = flat.get_or_insert_with(|| members[..index].to_vec());
            match inner {
                Ty::Union(choices) => flat.extend_from_slice(&projection_members(choices)),
                _ => flat.push(inner.clone()),
            }
        } else if let Some(flat) = &mut flat {
            flat.push(member.clone());
        }
    }
    flat.map_or(Cow::Borrowed(members), Cow::Owned)
}

/// The runtime can distinguish a tuple by length, but must not read a
/// list's items to choose a projection. Keep only alternatives a known
/// input could fit, then let each item's lazy conversion choose its shape.
/// This changes the conversion plan only. The result type is still the
/// original union of lists, and a call still has to fit that union.
fn list_choices<'a>(members: &'a [Ty], inputs: Option<&[Ty]>) -> Cow<'a, [Ty]> {
    fn projects(ty: &Ty) -> bool {
        if matches!(ty, Ty::Named(named) if named.def.is_recursive()) {
            return true;
        }
        match ty.unfold() {
            Ty::Object(_) => true,
            Ty::List(item) => projects(item),
            Ty::Tuple(items) | Ty::Union(items) => items.iter().any(projects),
            _ => false,
        }
    }
    let mut sequences = members
        .iter()
        .filter(|member| matches!(member, Ty::List(_) | Ty::Tuple(_)));
    if sequences.clone().nth(1).is_none() || !sequences.any(projects) {
        return Cow::Borrowed(members);
    }

    let mut choices = Vec::new();
    let mut elements = Vec::new();
    let mut tuples = BTreeMap::new();
    for member in members {
        if !matches!(member, Ty::List(_) | Ty::Tuple(_)) {
            choices.push(member.clone());
            continue;
        }
        if inputs.is_some_and(|types| !types.iter().any(|ty| ty.fits_converting(member))) {
            continue;
        }
        match member {
            Ty::List(item) => elements.push((**item).clone()),
            Ty::Tuple(items) => {
                let columns = tuples
                    .entry(items.len())
                    .or_insert_with(|| vec![Vec::new(); items.len()]);
                for (column, item) in columns.iter_mut().zip(items.iter()) {
                    column.push(item.clone());
                }
            }
            _ => unreachable!("only list and tuple members"),
        }
    }
    // A tuple of matching length takes precedence over a list. Its item
    // choices must include the list's, since that too can have this length.
    for columns in tuples.into_values() {
        choices.push(Ty::Tuple(
            columns
                .into_iter()
                .map(|items| Ty::written_union(items.into_iter().chain(elements.iter().cloned())))
                .collect(),
        ));
    }
    if !elements.is_empty() {
        choices.push(Ty::List(Arc::new(Ty::written_union(elements))));
    }
    Cow::Owned(choices)
}

/// A distinct type, a type parameter or `Any` may carry an object too.
/// An aliased union can hold more than one alternative on its own.
fn object_choice(members: &[Ty]) -> bool {
    let mut seen = false;
    for member in members {
        match member.unfold() {
            Ty::Union(_) => return true,
            Ty::Object(_) | Ty::Named(_) | Ty::Var(_) | Ty::Any => {
                if seen {
                    return true;
                }
                seen = true;
            }
            _ => {}
        }
    }
    false
}

/// An object projection reads each field unconditionally. Even a single
/// projection needs the runtime union's shape check if another member can
/// supply an object unchanged, e.g. `T | { a: Int }`.
fn union_plan(members: &[Ty], mut plans: Vec<Coercion>) -> Option<Coercion> {
    match plans.as_slice() {
        [] => None,
        [Coercion::Object { .. } | Coercion::Recursive(_)] if object_choice(members) => {
            Some(Coercion::Union(plans))
        }
        [_] => plans.pop(),
        _ => Some(Coercion::Union(plans)),
    }
}

/// An explicit nominal alternative wins before converting its payload
/// for another alternative. For example, in `Version | Float` an integer
/// carried by a `Version` stays there. Other integers become floats.
fn preserve_marks(target: &Ty, plan: Coercion) -> Coercion {
    if !matches!(target.unfold(), Ty::Union(_)) {
        return plan;
    }
    let tests: Vec<_> = target
        .test_members()
        .iter()
        .filter_map(|member| match member {
            Ty::Named(named) => Some(named.mark_test()),
            _ => None,
        })
        .collect();
    if tests.is_empty() {
        plan
    } else {
        Coercion::UnlessMarked {
            tests: tests.into(),
            otherwise: Arc::new(plan),
        }
    }
}

/// Whether a value of type `source`, given type `target`, loses its mark:
/// whether it can be of a distinct type or an enum's member that `target`
/// does not hold as itself, as its enum, or as a trait, a type parameter or
/// `Any`, which keep a value as it is. A value given its payload's type
/// becomes a plain value of that type, as an object given a type with fewer
/// fields loses the others.
pub(crate) fn loses_mark(source: &Ty, target: &Ty) -> bool {
    if !matches!(source, Ty::Named(_) | Ty::Var(_) | Ty::Union(_)) {
        return false;
    }
    let targets = target.test_members();
    let keeps = |def: &crate::TypeDef| {
        targets.iter().any(|member| match member.unfold() {
            Ty::Any | Ty::Var(_) => true,
            Ty::Named(named) => {
                named.def.is_trait()
                    || named.def.id() == def.id()
                    || def
                        .family()
                        .is_some_and(|family| family.id() == named.def.id())
            }
            _ => false,
        })
    };
    // A type parameter's value is of its bound, as `this` in a method is.
    let mut pending = vec![source.clone()];
    let mut vars: Vec<crate::ty::DeclId> = Vec::new();
    while let Some(ty) = pending.pop() {
        for member in ty.test_members().iter() {
            match member {
                Ty::Var(var) if !vars.contains(var.id()) => {
                    vars.push(var.id().clone());
                    pending.push(var.bound());
                }
                Ty::Named(named)
                    if matches!(
                        named.def.kind,
                        crate::DefKind::Distinct | crate::DefKind::Member { .. }
                    ) && !keeps(&named.def) =>
                {
                    return true;
                }
                _ => {}
            }
        }
    }
    false
}

/// A value satisfying a bound can carry a mark that the bound does not
/// mention, even on a field of a record or an item of a list. Giving
/// that value a plain type drops the mark. A trait, in contrast, keeps
/// its implementations as they are, even if its meaning is a built-in.
#[derive(Default)]
struct PlainPayload {
    integers: bool,
    floats: bool,
    sequences: bool,
}

impl PlainPayload {
    fn of(target: &Ty) -> Option<Self> {
        let mut plain = Self::default();
        plain.visit(target, &mut HashSet::new()).then_some(plain)
    }

    fn visit(&mut self, ty: &Ty, seen: &mut HashSet<SharedType>) -> bool {
        match ty {
            Ty::Named(named)
                if matches!(named.def.kind, crate::DefKind::Alias) && !named.def.is_recursive() =>
            {
                if let Some(key) = SharedType::for_conversion(ty)
                    && !seen.insert(key)
                {
                    return true;
                }
                return self.visit(named.payload(), seen);
            }
            Ty::Union(members) => return members.iter().all(|ty| self.visit(ty, seen)),
            Ty::Int => self.integers = true,
            Ty::Float => self.floats = true,
            Ty::Tuple(_) | Ty::List(_) => self.sequences = true,
            Ty::Bool | Ty::String | Ty::Bytes | Ty::Range | Ty::None | Ty::Literal(_) => {}
            _ => return false,
        }
        true
    }

    /// Avoid rebuilding the source union for each possible scalar target.
    /// Aliases can describe exponentially many such alternatives.
    /// A float needs one only if the union cannot take integers as is.
    fn scalar_identity(target: &Ty) -> bool {
        matches!(target.unfold(), Ty::Union(_))
            && Self::of(target)
                .is_some_and(|plain| !plain.sequences && (!plain.floats || plain.integers))
    }
}

/// A uniform conversion for a tuple of scalar records. Each column is
/// already of its target type or needs only an integer-to-float conversion.
/// Decide that directly in one pass instead of joining all pairs of rows.
/// The outer option distinguishes an unsupported shape from no conversion.
fn record_items(source: &Ty, element: &Ty, strip: bool) -> Option<Option<Coercion>> {
    let (Ty::Tuple(items), Ty::Object(expected)) = (source, element.unfold()) else {
        return None;
    };
    if !expected.is_plain()
        || !expected.fields().iter().all(|(_, ty)| {
            matches!(
                ty,
                Ty::Int | Ty::Float | Ty::Bool | Ty::String | Ty::None | Ty::Range | Ty::Bytes
            )
        })
    {
        return None;
    }
    let mut fields = vec![None; expected.fields().len()];
    for item in items.iter() {
        let Ty::Object(record) = item else {
            return None;
        };
        if !record.is_plain() || record.fields().len() != expected.fields().len() {
            return None;
        }
        for ((name, target), field) in expected.fields().iter().zip(&mut fields) {
            let (_, source) = record.field(name)?;
            let base = match source {
                Ty::Literal(literal) => literal.base(),
                other => other.clone(),
            };
            if base == *target {
                continue;
            }
            if !strip || base != Ty::Int || *target != Ty::Float {
                return None;
            }
            field.get_or_insert_with(|| Arc::new(Coercion::Float));
        }
    }
    Some(fields.iter().any(Option::is_some).then(|| {
        Coercion::List(Arc::new(Coercion::Object {
            shape: Arc::new(expected.shape()),
            fields,
            rests: Vec::new(),
        }))
    }))
}

impl Checker<'_> {
    /// How to convert a value of type `source`, which fits `target` once
    /// integers are converted to floats, to exactly `target`; `None` if it
    /// needs no converting. If `strip` is not set, objects keep their
    /// fields, and only integers are converted. A value given a type that
    /// keeps no mark for it loses its mark: see [`loses_mark`].
    pub(crate) fn coercion(&mut self, source: &Ty, target: &Ty, strip: bool) -> Option<Coercion> {
        self.coerce_with(source, target, strip, &mut FieldPlans::default())
    }

    fn coerce_with(
        &mut self,
        source: &Ty,
        target: &Ty,
        strip: bool,
        plans: &mut FieldPlans,
    ) -> Option<Coercion> {
        let inner = self.marked_coercion(source, target, strip, plans);
        let plan = if strip
            && (loses_mark(source, target)
                || (inner.is_none()
                    && (plans.through_bound || matches!(source.unfold(), Ty::Var(_)))
                    && PlainPayload::of(target).is_some()))
        {
            Coercion::Plain(inner.map(Arc::new))
        } else {
            inner?
        };
        // A mixed input can need unmarking on just one branch. Test
        // for the marks it keeps before even the outer Plain conversion.
        Some(
            if matches!(source, Ty::Named(_) | Ty::Var(_) | Ty::Union(_)) {
                preserve_marks(target, plan)
            } else {
                plan
            },
        )
    }

    /// A pair of shared types can occur repeatedly below the same
    /// record or tuple. A recursive comparison starts a separate walk:
    /// its answer can depend on which comparisons are in progress.
    fn field_plan(
        &mut self,
        source: &Ty,
        target: &Ty,
        strip: bool,
        plans: &mut FieldPlans,
    ) -> Option<Arc<Coercion>> {
        let key = SharedType::for_conversion(source)
            .zip(SharedType::for_conversion(target))
            .map(|(a, b)| (a, b, strip));
        if let Some(saved) = key.as_ref().and_then(|pair| plans.cached.get(pair)) {
            return saved.plan.clone();
        }
        let plan = self.coerce_with(source, target, strip, plans).map(Arc::new);
        if let Some(pair) = key {
            plans.cached.insert(
                pair,
                FieldPlan {
                    _types: (source.clone(), target.clone()),
                    plan: plan.clone(),
                },
            );
        }
        plan
    }

    /// How to convert a value of type `source` to exactly `target`, as
    /// [`coercion`](Self::coercion) does, but keeping its mark if it has
    /// one: for a member of a union, which the union as a whole decides
    /// that for.
    fn marked_coercion(
        &mut self,
        source: &Ty,
        target: &Ty,
        strip: bool,
        plans: &mut FieldPlans,
    ) -> Option<Coercion> {
        // A type that refers to itself is converted by a conversion that
        // refers to itself, whatever the value's own type, unless it is
        // that type already.
        fn recursive(ty: &Ty) -> bool {
            match ty {
                Ty::Named(named) => named.def.is_recursive(),
                Ty::Union(members) => members.iter().any(recursive),
                _ => false,
            }
        }
        if recursive(source) || recursive(target) {
            if source == target {
                return None;
            }
            // Followed through the types' structures, until a pair comes
            // round again, which converts as the target's type does.
            let pair = (source.clone(), target.clone());
            if self.coercing.contains(&pair) {
                return if strip {
                    self.full_coercion(target)
                } else {
                    None
                };
            }
            self.coercing.push(pair);
            let unfolded = match target {
                Ty::Named(named) if named.def.is_alias() => named.payload().clone(),
                other => other.clone(),
            };
            let coercion = self.coercion(source, &unfolded, strip);
            self.coercing.pop();
            return coercion;
        }
        // A distinct type's value, or a type parameter's, converts as its
        // payload or its bound does, and a value given another type loses
        // its mark with the fields it loses.
        if PlainPayload::scalar_identity(target)
            || (!plans.through_bound
                && (objects::same_plain_rows(source, target)
                    || objects::plain_sequences(source, target)))
        {
            return None;
        }
        if strip
            && matches!(source.unfold(), Ty::Var(_))
            && target
                .test_members()
                .iter()
                .any(|member| member == source.unfold())
        {
            return None;
        }
        if strip
            && !plans.through_bound
            && matches!(
                target.unfold(),
                Ty::Object(_) | Ty::List(_) | Ty::Tuple(_) | Ty::Union(_)
            )
            && through_bound(source)
        {
            // Conversion through an open bound cannot reuse a cached
            // no-op proved for the same record with an exact shape.
            let mut open = FieldPlans {
                through_bound: true,
                ..FieldPlans::default()
            };
            return self.marked_coercion(source, target, strip, &mut open);
        }
        let source = &source.operational();
        match target.unfold() {
            Ty::Float => source
                .members()
                .iter()
                .any(|member| matches!(member, Ty::Int | Ty::Literal(crate::Literal::Int(_))))
                .then_some(Coercion::Float),
            // A type parameter's fields are kept, and those listed are
            // converted.
            Ty::Object(target_object) if !target_object.spreads().is_empty() => {
                let mut converted = Vec::new();
                for (name, field_target) in target_object.fields() {
                    let field_source = source.field(name).unwrap_or(Ty::Error);
                    if let Some(coercion) =
                        self.field_plan(&field_source, field_target, false, plans)
                    {
                        converted.push((name.clone(), coercion));
                    }
                }
                (!converted.is_empty()).then_some(Coercion::Keep(converted))
            }
            // `{ [Any]: Any }`, every object, keeps every field as it is: an
            // object given it is the same object, which a method of every
            // object called in a loop must not make again each time.
            Ty::Object(target_object)
                if target_object.fields().is_empty()
                    && target_object.keyed_fields().is_empty()
                    && matches!(target_object.rests(), [(Ty::Any, Ty::Any)]) =>
            {
                None
            }
            // Instantiating a generic parameter with the record it was
            // passed often gives us the exact same type allocation.
            // Reuse the proof that no field needs conversion or rebinding.
            Ty::Object(target_object)
                if !plans.through_bound
                    && matches!(source, Ty::Object(row) if Arc::ptr_eq(row, target_object))
                    && target_object.is_data_record() =>
            {
                None
            }
            Ty::Object(target_object) => {
                let members = source.members();
                let objects: Vec<&crate::ObjectTy> = members
                    .iter()
                    .filter_map(|member| match member {
                        Ty::Object(object) => Some(&**object),
                        _ => None,
                    })
                    .collect();
                let mut fields: Vec<Option<Arc<Coercion>>> = Vec::new();
                for (name, field_target) in target_object.fields() {
                    let field_source = Ty::union(
                        objects
                            .iter()
                            .filter_map(|object| object.field(name).map(|(_, ty)| ty.clone())),
                    );
                    fields.push(self.field_plan(&field_source, field_target, strip, plans));
                }
                for (key, field_target) in target_object.keyed_fields() {
                    let field_source = Ty::union(
                        objects
                            .iter()
                            .filter_map(|object| object.keyed_field(key).cloned()),
                    );
                    fields.push(self.field_plan(&field_source, field_target, strip, plans));
                }
                // Every object it can be already has exactly these fields.
                let exact = !plans.through_bound
                    && target_object.rests().is_empty()
                    && objects.iter().all(|object| {
                        object.fields().len() == target_object.fields().len()
                            && object.keyed_fields().len() == target_object.keyed_fields().len()
                            && object.rests().is_empty()
                            && target_object
                                .fields()
                                .iter()
                                .all(|(name, _)| object.field(name).is_some())
                            && target_object
                                .keyed_fields()
                                .iter()
                                .all(|(key, _)| object.keyed_field(key).is_some())
                    });
                if strip {
                    if exact && fields.iter().all(Option::is_none) {
                        return None;
                    }
                    let mut shape: Vec<gcsl2_runtime::FieldName> =
                        target_object.shape().fields().to_vec();
                    let mut rests = Vec::new();
                    // The fields the value's type lists, and those its types
                    // for other fields take, that the target's types for
                    // other fields take too.
                    for (key, value) in target_object.rests() {
                        // A field listed by one source alternative may be
                        // absent from another. Keep these fields by testing
                        // the keys actually present, just like a source
                        // catch-all. The required fields in the shape above
                        // take precedence over these tests.
                        if objects.len() > 1 {
                            let (keys, values): (Vec<_>, Vec<_>) = objects
                                .iter()
                                .flat_map(|object| crate::object::entries(object))
                                .filter(|entry| {
                                    let listed = match &entry.key {
                                        Ty::Literal(crate::Literal::String(name)) => {
                                            target_object.field(name).is_some()
                                        }
                                        other => target_object.keyed_field(other).is_some(),
                                    };
                                    !listed && entry.key.intersect(key) != Ty::Never
                                })
                                .map(|entry| (entry.key, entry.value))
                                .unzip();
                            if !keys.is_empty() {
                                rests.push(gcsl2_runtime::ir::KeptRest {
                                    keys: key.tests(),
                                    within: Ty::written_union(keys).tests(),
                                    coercion: self.field_plan(
                                        &Ty::union(values),
                                        value,
                                        strip,
                                        plans,
                                    ),
                                });
                            }
                            continue;
                        }
                        for object in &objects {
                            for (name, ty) in object.fields() {
                                let literal = Ty::Literal(crate::Literal::String(name.clone()));
                                let listed = target_object.field(name).is_some()
                                    || shape.iter().any(|field| field.key.is(name));
                                if listed || !literal.fits(key) {
                                    continue;
                                }
                                shape.push(crate::ty::field_name(name));
                                fields.push(self.field_plan(ty, value, strip, plans));
                            }
                            for (listed, ty) in object.keyed_fields() {
                                let field = crate::ty::key_field_name(listed);
                                if shape.iter().any(|known| known.key.same(&field.key))
                                    || !listed.fits(key)
                                {
                                    continue;
                                }
                                shape.push(field);
                                fields.push(self.field_plan(ty, value, strip, plans));
                            }
                            for (other, ty) in object.rests() {
                                if other.intersect(key) == Ty::Never {
                                    continue;
                                }
                                rests.push(gcsl2_runtime::ir::KeptRest {
                                    keys: key.tests(),
                                    within: other.tests(),
                                    coercion: self.field_plan(ty, value, strip, plans),
                                });
                            }
                        }
                    }
                    return Some(Coercion::Object {
                        shape: Arc::new(gcsl2_runtime::Shape::new(shape)),
                        fields,
                        rests,
                    });
                }
                // Without stripping, the object keeps its fields, and those
                // that need it are converted. That needs one shape to keep.
                let [object] = objects[..] else {
                    return None;
                };
                let mut fields: Vec<Option<Arc<Coercion>>> = Vec::new();
                for (name, ty) in object.fields() {
                    fields.push(match target_object.field(name) {
                        Some((_, target)) => self.field_plan(ty, target, strip, plans),
                        None => None,
                    });
                }
                (object.keyed_fields().is_empty() && fields.iter().any(Option::is_some)).then(
                    || Coercion::Object {
                        shape: Arc::new(object.shape()),
                        fields,
                        rests: Vec::new(),
                    },
                )
            }
            // A function in an object that loses fields keeps reading the
            // object it is taken from.
            Ty::Function(target) if strip => {
                let plan = match source.unfold() {
                    Ty::Function(source) => self.instance_inputs(source, target),
                    _ => None,
                };
                Some(plan.unwrap_or(Coercion::Method))
            }
            Ty::Callable if strip => Some(Coercion::Method),
            Ty::List(target_element) => {
                if !plans.through_bound
                    && let Some(plan) = record_items(source, target_element, strip)
                {
                    return plan;
                }
                // Joining a tuple's item types first can lose the only
                // evidence of which projection an item fits. Its length
                // is already known, so each lazy item can keep its plan.
                if let Ty::Tuple(items) = source
                    && items.len() > 1
                    && matches!(target_element.unfold(), Ty::Union(_))
                    && object_choice(&target_element.members())
                {
                    let plans: Vec<_> = items
                        .iter()
                        .map(|item| self.field_plan(item, target_element, strip, plans))
                        .collect();
                    return plans
                        .iter()
                        .any(Option::is_some)
                        .then_some(Coercion::Tuple(plans));
                }
                let element = source.as_list()?;
                self.field_plan(&element, target_element, strip, plans)
                    .map(Coercion::List)
            }
            Ty::Tuple(target_items) => {
                let mut items: Vec<Option<Arc<Coercion>>> = Vec::new();
                match source {
                    Ty::Tuple(source_items) if source_items.len() == target_items.len() => {
                        for (item, target) in source_items.iter().zip(target_items.iter()) {
                            items.push(self.field_plan(item, target, strip, plans));
                        }
                    }
                    _ => {
                        let element = source.as_list()?;
                        for target in target_items.iter() {
                            items.push(self.field_plan(&element, target, strip, plans));
                        }
                    }
                }
                items
                    .iter()
                    .any(Option::is_some)
                    .then_some(Coercion::Tuple(items))
            }
            Ty::Union(_) => {
                let members = target.members();
                let inputs = source.members();
                let remember = strip && objects::has_open_alternatives(&members);
                let distinguish =
                    strip && !plans.through_bound && objects::distinguish_inputs(&inputs, &members);
                let members = list_choices(&members, Some(&inputs));
                let members = objects::group(&members, Some(&inputs));
                let objects = inputs.iter().filter(|ty| matches!(ty, Ty::Object(_)));
                let choose = object_choice(&members);
                let mut exact = false;
                // An integer stays one where the union takes integers.
                let takes_ints = Ty::Int.fits(target);
                let mut coercions: Vec<Coercion> = Vec::new();
                for member in members.iter() {
                    if takes_ints && member.unfold() == &Ty::Float {
                        continue;
                    }
                    if let Ty::Object(row) = member
                        && choose
                    {
                        // The runtime can compare keys without forcing the
                        // fields, but only the checker can rule out members
                        // with incompatible field types.
                        let fits = |ty: &Ty| ty.fits_converting(member);
                        if exact || !objects.clone().any(fits) {
                            continue;
                        }
                        let plan = self.marked_coercion(source, member, strip, plans);
                        if plan.is_none()
                            && strip
                            && row.spreads().is_empty()
                            && row.rests().is_empty()
                            && objects.clone().all(fits)
                        {
                            // Every possible object already has exactly
                            // these fields. Only an earlier member keeping
                            // just as many can win the runtime tie-break.
                            exact = true;
                            let width = row.fields().len() + row.keyed_fields().len();
                            coercions.retain(|plan| {
                                !matches!(plan, Coercion::Object { shape, .. }
                                if shape.fields().len() < width)
                            });
                        }
                        coercions.extend(plan);
                    } else if matches!(member, Ty::List(_) | Ty::Tuple(_))
                        && matches!(source, Ty::Union(_))
                    {
                        // Other alternatives, such as `none`, say nothing
                        // about a list's items and are not lists themselves.
                        let lists = Ty::written_union(
                            inputs
                                .iter()
                                .filter(|ty| matches!(ty, Ty::List(_) | Ty::Tuple(_)))
                                .cloned(),
                        );
                        coercions.extend(self.marked_coercion(&lists, member, strip, plans));
                    } else {
                        coercions.extend(self.marked_coercion(source, member, strip, plans));
                    }
                }
                let fallback = union_plan(&members, coercions);
                let plan = if distinguish {
                    let choices = inputs
                        .iter()
                        .map(|input| {
                            let Ty::Object(row) = input else {
                                unreachable!("only concrete inputs")
                            };
                            (
                                Arc::new(row.shape()),
                                self.field_plan(input, target, strip, plans),
                            )
                        })
                        .collect();
                    Some(Coercion::ByShape {
                        choices,
                        fallback: fallback.map(Arc::new),
                    })
                } else {
                    fallback
                }?;
                Some(if remember {
                    self.projected(target.unfold(), plan)
                } else {
                    plan
                })
            }
            _ => None,
        }
    }

    /// Optional fields and typed rests can leave two different projections
    /// with the same required keys. The caller has checked the entire row,
    /// often including a literal tag. Keep that choice when the body sees
    /// only the keys. No field is read to decide whether to reuse it.
    fn projected(&mut self, ty: &Ty, plan: Coercion) -> Coercion {
        match self.rt_type(ty, &HashMap::new()) {
            Some(target) => Coercion::Projected {
                index: self.conversion_index(ty),
                target: Arc::new(target),
                plan: Arc::new(plan),
            },
            None => plan,
        }
    }

    /// One table position per destination, shared across linked fragments.
    /// A recursive alias keeps its plan here. A union uses the index alone
    /// to recognize an earlier projection, with the plan at each use.
    pub(crate) fn conversion_index(&mut self, ty: &Ty) -> u32 {
        if let Some(index) = self.conversion_types.iter().position(|made| made == ty) {
            return u32::try_from(index).expect("the builder reserved this conversion");
        }
        let index = self.builder.reserve_coercion();
        debug_assert_eq!(index as usize, self.conversion_types.len());
        self.conversion_types.push(ty.clone());
        match ty {
            Ty::Union(_) => {}
            Ty::Named(named) => {
                if let Some(coercion) = self.full_coercion(named.payload()) {
                    self.builder.set_coercion(index, coercion);
                }
            }
            _ => unreachable!("only recursive aliases and projected unions use the table"),
        }
        index
    }

    /// How to convert any value that fits `ty` to exactly `ty`, whatever
    /// its own type: `None` if no value ever needs converting, because `ty`
    /// holds no floats and no objects.
    pub(crate) fn full_coercion(&mut self, ty: &Ty) -> Option<Coercion> {
        let plan = self.full_plan(ty, &mut AliasPlans::default());
        plan.map(Arc::unwrap_or_clone)
    }

    /// An ordinary body converts its parameters from their declarations.
    /// A generic body can see only T. When the caller will see a different
    /// parameter type, preserve the original instance's conversions here,
    /// before that information disappears. A later change of signature
    /// can affect a different position, so retain all the parameters.
    pub(crate) fn instance_inputs(
        &mut self,
        source: &crate::ty::FnTy,
        target: &crate::ty::FnTy,
    ) -> Option<Coercion> {
        if !source
            .params
            .iter()
            .zip(&target.params)
            .any(|(a, b)| a.ty != b.ty)
            || source.params.iter().any(|param| param.ty.holds_var())
        {
            return None;
        }
        let mut aliases = AliasPlans::default();
        let inputs = source
            .params
            .iter()
            .map(|param| {
                let plan = self.full_plan(&param.ty, &mut aliases)?;
                Some(if param.rest {
                    Arc::new(Coercion::List(plan))
                } else {
                    plan
                })
            })
            .collect();
        Some(Coercion::Arguments(inputs))
    }

    fn full_plan(&mut self, ty: &Ty, aliases: &mut AliasPlans) -> Option<Arc<Coercion>> {
        let Some(branch) = SharedType::for_conversion(ty) else {
            return self.build_full_plan(ty, aliases);
        };
        if let Some((_, plan)) = aliases.cached.get(&branch) {
            return plan.clone();
        }
        let plan = self.build_full_plan(ty, aliases);
        aliases.cached.insert(branch, (ty.clone(), plan.clone()));
        plan
    }

    fn build_full_plan(&mut self, ty: &Ty, aliases: &mut AliasPlans) -> Option<Arc<Coercion>> {
        let plan = match ty {
            // A type that refers to itself has a conversion that refers to
            // itself, through the program's table.
            Ty::Named(named) if named.def.is_alias() && named.def.is_recursive() => {
                Some(Coercion::Recursive(self.conversion_index(ty)))
            }
            Ty::Named(named) if named.def.is_alias() => {
                return self.full_plan(named.payload(), aliases);
            }
            Ty::Float => Some(Coercion::Float),
            Ty::Function(_) | Ty::Callable => Some(Coercion::Method),
            Ty::Object(object) if !object.spreads().is_empty() => {
                let mut converted = Vec::new();
                for (name, field) in object.fields() {
                    if let Some(coercion) = self.full_plan(field, aliases) {
                        // Only integers are converted: the fields' objects
                        // keep theirs, as the object does.
                        if matches!(*coercion, Coercion::Float) {
                            converted.push((name.clone(), coercion));
                        }
                    }
                }
                (!converted.is_empty()).then_some(Coercion::Keep(converted))
            }
            Ty::Object(object) => {
                let mut fields = Vec::new();
                for (_, field) in object.fields() {
                    fields.push(self.full_plan(field, aliases));
                }
                for (_, field) in object.keyed_fields() {
                    fields.push(self.full_plan(field, aliases));
                }
                let mut rests = Vec::new();
                for (key, value) in object.rests() {
                    rests.push(gcsl2_runtime::ir::KeptRest {
                        keys: key.tests(),
                        within: None,
                        coercion: self.full_plan(value, aliases),
                    });
                }
                Some(Coercion::Object {
                    shape: Arc::new(object.shape()),
                    fields,
                    rests,
                })
            }
            Ty::List(element) => self.full_plan(element, aliases).map(Coercion::List),
            Ty::Tuple(items) => {
                let mut converted: Vec<Option<Arc<Coercion>>> = Vec::new();
                for item in items.iter() {
                    converted.push(self.full_plan(item, aliases));
                }
                converted
                    .iter()
                    .any(Option::is_some)
                    .then_some(Coercion::Tuple(converted))
            }
            Ty::Union(members) => {
                let group: Option<Vec<_>> = members.iter().map(Ty::fixed_alias).collect();
                if let Some(plan) = group.as_ref().and_then(|key| aliases.groups.get(key)) {
                    return plan.clone();
                }
                if PlainPayload::scalar_identity(ty) {
                    return None;
                }
                // An alias can lead back to the same union through every
                // branch. Avoid materializing every path to a simple row.
                let nested = members
                    .iter()
                    .any(|member| matches!(member.unfold(), Ty::Union(_)));
                if nested && !needs_projection(ty, &mut HashSet::new()) {
                    return None;
                }
                let members = if nested && let Some(rows) = objects::scalar_rows(members) {
                    Cow::Owned(rows)
                } else {
                    projection_members(members)
                };
                let remember = objects::has_open_alternatives(&members);
                let members = list_choices(&members, None);
                let members = objects::group(&members, None);
                // Only a float conversion cares about integer alternatives.
                // Testing the unflattened type can itself revisit every path.
                let takes_ints =
                    members.iter().any(|member| member.unfold() == &Ty::Float) && Ty::Int.fits(ty);
                let mut coercions: Vec<Coercion> = Vec::new();
                for member in members.iter() {
                    if takes_ints && member.unfold() == &Ty::Float {
                        continue;
                    }
                    coercions.extend(self.full_plan(member, aliases).map(Arc::unwrap_or_clone));
                }
                let plan = union_plan(&members, coercions).map(|plan| {
                    let plan = if remember {
                        self.projected(ty, plan)
                    } else {
                        plan
                    };
                    Arc::new(preserve_marks(ty, plan))
                });
                if let Some(key) = group {
                    aliases.groups.insert(key, plan.clone());
                }
                return plan;
            }
            // A distinct type's values, a member's and a type parameter's
            // stay as they are: only values of the type itself are given
            // it.
            _ => None,
        };
        plan.map(Arc::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ty::AppliedAlias;
    use crate::{DeclId, DefKind, Modules, NamedTy, ObjectTy, Role, TypeDef};
    use gcsl2_diagnostics::{FileId, Span, TextRange};

    fn checker() -> Checker<'static> {
        let file = FileId::from_index(0);
        let prelude = gcsl2_syntax::parse(file, crate::PRELUDE);
        Checker::start(Modules::new(), (file, &prelude), false)
    }

    fn declaration(ty: Ty) -> Arc<TypeDef> {
        let span = Span::new(FileId::from_index(0), TextRange::empty(0.into()));
        let id = DeclId::At(span, Role::Type);
        let def = Arc::new(TypeDef::new(id, "A".into(), vec![], DefKind::Alias));
        def.set_target(ty);
        def
    }

    fn alias(def: &Arc<TypeDef>) -> Ty {
        Ty::Named(Arc::new(NamedTy::new(def.clone(), vec![])))
    }

    fn parameter() -> Arc<crate::ty::TypeVar> {
        let span = Span::new(FileId::from_index(0), TextRange::empty(0.into()));
        Arc::new(crate::ty::TypeVar::new(
            DeclId::At(span, Role::Param),
            "T".into(),
        ))
    }

    fn identity() -> Arc<TypeDef> {
        let span = Span::new(FileId::from_index(0), TextRange::empty(0.into()));
        let t = parameter();
        let def = Arc::new(TypeDef::new(
            DeclId::At(span, Role::Type),
            "Identity".into(),
            vec![t.clone()],
            DefKind::Alias,
        ));
        def.set_target(Ty::Var(t));
        def
    }

    #[test]
    fn generic_alias_plans_are_specific_to_the_supplied_types() {
        let def = identity();
        let applied = |arg| Ty::Named(Arc::new(NamedTy::new(def.clone(), vec![arg])));
        let mut checker = checker();
        let mut plans = AliasPlans::default();
        // An unvalidated declaration can still change.
        assert!(AppliedAlias::of(&applied(Ty::Int)).is_none());
        def.check_recursion();
        let first = checker.full_plan(&applied(Ty::Float), &mut plans).unwrap();
        assert!(checker.full_plan(&applied(Ty::Int), &mut plans).is_none());
        let second = checker.full_plan(&applied(Ty::Float), &mut plans).unwrap();
        assert!(Arc::ptr_eq(&first, &second));

        // Separate substitutions can install fresh variables with the
        // same source location but different bounds.
        let x = parameter();
        let y = parameter();
        x.set_bound(Ty::Int);
        y.set_bound(Ty::Float);
        let x = applied(Ty::Var(x));
        let y = applied(Ty::Var(y));
        assert!(AppliedAlias::of(&x).is_some());
        assert!(AppliedAlias::of(&x) != AppliedAlias::of(&y));

        // Equal records can have different origins. A compound argument
        // shares its plan only when the record itself is shared.
        let row = Ty::empty_object();
        let x = applied(row.clone());
        let y = applied(row);
        let z = applied(Ty::empty_object());
        assert!(AppliedAlias::of(&x) == AppliedAlias::of(&y));
        assert!(AppliedAlias::of(&x) != AppliedAlias::of(&z));
        let item = Arc::new(Ty::Int);
        let list = applied(Ty::List(item.clone()));
        let ty = applied(Ty::Type(item));
        assert!(AppliedAlias::of(&list) != AppliedAlias::of(&ty));
    }

    #[test]
    fn plain_scalar_unions_skip_only_conversion_free_alternatives() {
        let repeated = |first| {
            let def = declaration(Ty::written_union([first, Ty::String]));
            Ty::written_union([alias(&def), alias(&def)])
        };
        let mixed = repeated(Ty::written_union([Ty::Int, Ty::Float]));
        let floats = repeated(Ty::Float);
        let mut checker = checker();
        assert!(PlainPayload::scalar_identity(&mixed));
        assert!(checker.full_coercion(&mixed).is_none());
        assert!(!PlainPayload::scalar_identity(&floats));
        // A single Float also strips the mark from non-integers. A
        // union of Float conversions leaves other values alone.
        let Some(Coercion::Union(choices)) = checker.full_coercion(&floats) else {
            panic!("a union of float conversions")
        };
        assert_eq!(choices.len(), 2);
        assert!(!PlainPayload::scalar_identity(&repeated(Ty::List(
            Arc::new(Ty::Float)
        ))));
        assert!(!PlainPayload::scalar_identity(
            &repeated(Ty::empty_object())
        ));
    }

    #[test]
    fn identical_record_unions_skip_only_empty_conversion_plans() {
        let rows = |other: Ty| {
            Ty::written_union(
                [Ty::Tuple(vec![Ty::String].into()), other]
                    .into_iter()
                    .enumerate()
                    .map(|(i, deps)| {
                        Ty::Object(Arc::new(ObjectTy::new(vec![
                            (
                                "name".into(),
                                Ty::Literal(crate::Literal::String(format!("pkg{i}").into())),
                            ),
                            ("deps".into(), deps),
                        ])))
                    }),
            )
        };
        let mut checker = checker();
        for value in [
            Ty::Tuple(vec![Ty::String, Ty::String].into()),
            Ty::List(Arc::new(Ty::String)),
            Ty::None,
        ] {
            let source = rows(value.clone());
            let separate = rows(value);
            let tuple = Ty::Tuple(source.members().into());
            let list = Ty::List(Arc::new(source.clone()));
            let separate_list = Ty::List(Arc::new(separate.clone()));
            let wrapped = alias(&declaration(list.clone()));
            let distinct = Arc::new(TypeDef::new(
                DeclId::At(
                    Span::new(FileId::from_index(1), Default::default()),
                    Role::Type,
                ),
                "Packages".into(),
                vec![],
                DefKind::Distinct,
            ));
            distinct.set_target(list.clone());
            let marked = Ty::Named(Arc::new(NamedTy::new(distinct, vec![])));
            assert!(objects::same_plain_rows(&source, &source));
            assert!(!objects::same_plain_rows(&source, &separate));
            assert!(objects::same_plain_rows(&tuple, &list));
            assert!(objects::same_plain_rows(&tuple, &wrapped));
            assert!(!objects::same_plain_rows(&tuple, &marked));
            assert!(!objects::same_plain_rows(
                &tuple,
                &alias(&declaration(marked))
            ));
            assert!(!objects::same_plain_rows(&tuple, &separate_list));
            // Separately constructed records take the ordinary path.
            for strip in [false, true] {
                assert!(checker.coercion(&source, &separate, strip).is_none());
                assert!(checker.coercion(&source, &source, strip).is_none());
                assert!(checker.coercion(&tuple, &list, strip).is_none());
                assert!(checker.coercion(&tuple, &wrapped, strip).is_none());
                assert!(checker.coercion(&tuple, &separate_list, strip).is_none());
            }
        }
        for value in [
            Ty::Tuple(vec![Ty::Float].into()),
            Ty::List(Arc::new(Ty::Callable)),
            Ty::Var(parameter()),
            Ty::empty_object(),
            Ty::Any,
        ] {
            let source = rows(value);
            assert!(!objects::same_plain_rows(&source, &source));
            let tuple = Ty::Tuple(source.members().into());
            assert!(!objects::same_plain_rows(
                &tuple,
                &Ty::List(Arc::new(source))
            ));
        }
    }

    #[test]
    fn nested_aliases_skip_only_projection_free_items() {
        let repeated = |mut ty: Ty, depth| {
            for _ in 0..depth {
                let def = declaration(ty);
                ty = Ty::written_union([alias(&def), alias(&def)]);
            }
            ty
        };
        let list = |item| Ty::List(Arc::new(Ty::Tuple(vec![Ty::String, item].into())));
        let ty = repeated(list(Ty::Type(Arc::new(Ty::Float))), 30);
        assert!(!needs_projection(&ty, &mut HashSet::new()));
        assert!(!through_bound(&ty));
        let mut checker = checker();
        assert!(checker.full_coercion(&ty).is_none());

        let open = Ty::written_union([ty, Ty::Var(parameter())]);
        assert!(through_bound(&open));
        for target in [Ty::Float, Ty::empty_object(), Ty::Callable] {
            let ty = repeated(list(target), 2);
            assert!(needs_projection(&ty, &mut HashSet::new()));
            assert!(checker.full_coercion(&ty).is_some());
        }
    }

    #[test]
    fn shared_row_projections_keep_the_first_shape_and_all_required_conversions() {
        let row = |name: &str, ty| Ty::Object(Arc::new(ObjectTy::new(vec![(name.into(), ty)])));
        let mut rows = Ty::written_union([row("n", Ty::Int), row("n", Ty::String)]);
        for _ in 0..12 {
            let def = declaration(rows);
            rows = Ty::written_union([alias(&def), alias(&def)]);
        }
        let Ty::Union(members) = &rows else {
            panic!("a written union")
        };
        assert_eq!(objects::scalar_rows(members).unwrap().len(), 2);
        let mut checker = checker();
        let Some(Coercion::Object { fields, .. }) = checker.full_coercion(&rows) else {
            panic!("one shared shape")
        };
        assert!(matches!(fields.as_slice(), [None]));

        // A different shape must survive. The repeated float column
        // needs both conversions, even through the same alias.
        let def = declaration(Ty::written_union([
            row("n", Ty::Float),
            row("s", Ty::String),
        ]));
        let rows = Ty::written_union([alias(&def), alias(&def)]);
        let Some(Coercion::Union(plans)) = checker.full_coercion(&rows) else {
            panic!("two different shapes")
        };
        assert_eq!(plans.len(), 2);
        let Coercion::Object { fields, .. } = &plans[0] else {
            panic!("the first row")
        };
        let Some(Coercion::Union(choices)) = fields[0].as_deref() else {
            panic!("both float conversions")
        };
        assert!(matches!(
            choices.as_slice(),
            [Coercion::Float, Coercion::Float]
        ));
    }

    #[test]
    fn testing_can_skip_a_repeated_alias_but_written_members_keep_their_positions() {
        let def = identity();
        def.check_recursion();
        let applied = |arg| Ty::Named(Arc::new(NamedTy::new(def.clone(), vec![arg])));
        let first = declaration(Ty::written_union([Ty::Float, Ty::None]));
        let other = declaration(Ty::String);
        let ty = Ty::written_union([
            applied(Ty::Int),
            alias(&first),
            applied(Ty::Int),
            alias(&other),
            alias(&first),
            applied(Ty::Bool),
        ]);
        assert_eq!(
            ty.test_members().as_ref(),
            &[Ty::Int, Ty::Float, Ty::None, Ty::String, Ty::Bool]
        );
        assert_eq!(
            ty.members().as_ref(),
            &[
                Ty::Int,
                Ty::Float,
                Ty::None,
                Ty::Int,
                Ty::String,
                Ty::Float,
                Ty::None,
                Ty::Bool
            ]
        );
    }

    #[test]
    fn generic_alias_keys_keep_nested_names_order_and_wide_tuples() {
        let def = identity();
        def.check_recursion();
        let applied = |arg| Ty::Named(Arc::new(NamedTy::new(def.clone(), vec![arg])));
        let one = declaration(Ty::Int);
        let two = declaration(Ty::Int);
        one.check_recursion();
        two.check_recursion();
        let list = |a, b| applied(Ty::List(Arc::new(applied(Ty::written_union([a, b])))));
        let original = list(alias(&one), Ty::None);
        let same = original.with_fresh_uses();
        let reordered = list(Ty::None, alias(&one));
        let different = list(alias(&two), Ty::None);
        let key = AppliedAlias::of(&original);
        assert!(key.is_some());
        assert!(key == AppliedAlias::of(&same));
        assert!(key != AppliedAlias::of(&reordered));
        assert!(key != AppliedAlias::of(&different));

        let list = |item| applied(Ty::List(Arc::new(item)));
        let ints = list(Ty::Int);
        let key = AppliedAlias::of(&ints);
        assert!(key.is_some());
        assert!(key == AppliedAlias::of(&list(Ty::Int)));
        assert!(key != AppliedAlias::of(&list(Ty::Float)));
        assert!(key != AppliedAlias::of(&applied(Ty::Type(Arc::new(Ty::Int)))));

        // A huge ordered argument uses allocation identity once the
        // small key budget runs out. It must not get truncated.
        let wide = |last| {
            let mut items = vec![Ty::Int; 128];
            items.push(last);
            applied(Ty::Tuple(items.into()))
        };
        let a = wide(Ty::Float);
        let b = wide(Ty::String);
        assert!(AppliedAlias::of(&a) != AppliedAlias::of(&b));
    }

    #[test]
    fn converting_between_inferred_records_shares_work_including_no_ops() {
        fn tree(mut leaf: Ty) -> Ty {
            for _ in 0..12 {
                leaf = Ty::Object(Arc::new(ObjectTy::new(vec![
                    ("left".into(), leaf.clone()),
                    ("right".into(), leaf),
                ])));
            }
            leaf
        }
        let mut checker = checker();
        let mut plans = FieldPlans::default();
        let source = tree(Ty::Int);
        assert!(
            checker
                .coerce_with(&source, &tree(Ty::Int), true, &mut plans)
                .is_none()
        );
        assert_eq!(plans.cached.len(), 11);
        let plan = checker
            .coerce_with(&source, &tree(Ty::Float), true, &mut plans)
            .unwrap();
        let Coercion::Object { fields, .. } = &plan else {
            panic!("a record")
        };
        assert!(Arc::ptr_eq(
            fields[0].as_ref().unwrap(),
            fields[1].as_ref().unwrap()
        ));
        assert!(plan.converts_to_float(None));
    }

    #[test]
    fn inferred_tuples_and_records_reuse_shared_conversions() {
        let mut ty = Ty::Float;
        for _ in 0..6 {
            let pair = Ty::Tuple(Arc::new([ty.clone(), ty]));
            ty = Ty::Object(Arc::new(ObjectTy::new(vec![
                ("left".into(), pair.clone()),
                ("right".into(), pair),
            ])));
        }
        let plan = checker().full_coercion(&ty).unwrap();
        let mut current = &plan;
        for _ in 0..6 {
            let Coercion::Object { fields, .. } = current else {
                panic!("a record")
            };
            let left = fields[0].as_ref().unwrap();
            assert!(Arc::ptr_eq(left, fields[1].as_ref().unwrap()));
            let Coercion::Tuple(items) = left.as_ref() else {
                panic!("a tuple")
            };
            current = items[0].as_deref().unwrap();
            if !matches!(current, Coercion::Float) {
                assert!(std::ptr::eq(current, items[1].as_deref().unwrap()));
            }
        }
        assert!(plan.converts_to_float(None));
    }

    #[test]
    fn equal_key_projection_groups_share_repeated_child_plans() {
        fn tree(name: &str) -> Ty {
            let mut ty = alias(&declaration(Ty::Object(Arc::new(ObjectTy::new(vec![(
                name.into(),
                Ty::Int,
            )])))));
            for _ in 0..12 {
                ty = alias(&declaration(Ty::Object(Arc::new(ObjectTy::new(vec![
                    ("left".into(), ty.clone()),
                    ("right".into(), ty),
                ])))));
            }
            ty
        }
        let ty = Ty::written_union([tree("x"), tree("y")]);
        let plan = checker().full_coercion(&ty).expect("projects a tree");
        let mut current = &plan;
        for _ in 0..12 {
            let Coercion::Object { fields, .. } = current else {
                panic!("a pair projection");
            };
            let left = fields[0].as_ref().unwrap();
            let right = fields[1].as_ref().unwrap();
            assert!(Arc::ptr_eq(left, right));
            current = left;
        }
        assert!(matches!(current, Coercion::Union(plans) if plans.len() == 2));
    }

    #[test]
    fn conversions_share_aliases_but_not_distinct_declarations_at_the_same_place() {
        let mut checker = checker();
        let mut pair = declaration(Ty::Float);
        for _ in 0..12 {
            pair = declaration(Ty::Object(Arc::new(ObjectTy::new(vec![
                ("left".into(), alias(&pair)),
                ("right".into(), alias(&pair)),
            ]))));
        }
        let ty = Ty::Tuple(Arc::from([alias(&pair), alias(&declaration(Ty::Int))]));
        let Some(Coercion::Tuple(items)) = checker.full_coercion(&ty) else {
            panic!("a tuple conversion");
        };
        assert!(items[1].is_none());
        let mut plan = items[0].as_deref().expect("the root");
        for _ in 0..12 {
            let Coercion::Object { fields, .. } = plan else {
                panic!("a pair conversion");
            };
            let left = fields[0].as_ref().expect("left");
            let right = fields[1].as_ref().expect("right");
            assert!(Arc::ptr_eq(left, right));
            plan = left;
        }
        assert!(matches!(plan, Coercion::Float));
    }

    #[test]
    fn a_field_conversion_depends_on_both_aliases_and_whether_it_strips() {
        let mut checker = checker();
        let int = declaration(Ty::Int);
        let float = declaration(Ty::Float);
        let source = Ty::Tuple(Arc::from([
            alias(&int),
            alias(&int),
            alias(&float),
            alias(&int),
        ]));
        let target = Ty::Tuple(Arc::from([
            alias(&float),
            alias(&float),
            alias(&float),
            alias(&int),
        ]));
        let Some(Coercion::Tuple(plans)) = checker.coercion(&source, &target, true) else {
            panic!("a tuple conversion");
        };
        let first = plans[0].as_ref().expect("convert the integer");
        assert!(matches!(**first, Coercion::Float));
        assert!(Arc::ptr_eq(
            first,
            plans[1].as_ref().expect("another integer")
        ));
        assert!(plans[2..].iter().all(Option::is_none));

        let wider = alias(&declaration(Ty::Object(Arc::new(ObjectTy::new(vec![(
            "other".into(),
            Ty::Int,
        )])))));
        let narrower = alias(&declaration(Ty::empty_object()));
        let mut fields = FieldPlans::default();
        assert!(
            checker
                .field_plan(&wider, &narrower, true, &mut fields)
                .is_some()
        );
        assert!(
            checker
                .field_plan(&wider, &narrower, false, &mut fields)
                .is_none()
        );
    }
}
