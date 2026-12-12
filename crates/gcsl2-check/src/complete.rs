//! What a tool's completion needs that checking alone knows, recorded as
//! facts: see [`crate::facts`].
//!
//! # Members
//!
//! Each value read with a dot, `value.name`, or with nothing after its
//! dot yet, is recorded with what can be read from it there: the fields
//! of its type, as narrowing has it there, and its methods, from the
//! `impl`s visible where it is read; for a type, its `static fn`s; and,
//! for an imported directory, which of its units it is, whose shared
//! names a tool reads from the scopes recorded.
//!
//! The list is made by asking [`Checker::member_kind`], which decides what
//! `value.name` reads, of every name a value could have a member of: each
//! name some `impl` gives a method or a `static fn` of, each member of a
//! trait the value's type is or is bounded by, and each field of its
//! object types. So the list and the lookup cannot disagree: a name is
//! listed exactly when reading it finds a member. A field the value's type
//! names wins over a method of the same name, so the method it hides is
//! not listed. The members of values of one type read in one file are
//! worked out once, since the `impl`s visible depend only on the file.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gcsl2_diagnostics::Span;
use gcsl2_syntax::ast::Expr;
use gcsl2_syntax::name;

use crate::facts::{
    CaseFact, CasesFact, MemberFact, MemberFrom, MemberGroups, Receiver, Role, SpanKey, SymbolKey,
    Texts,
};
use crate::function::{DefId, Owner};
use crate::traits::{Lookup, MemberKind, MethodReceiver};
use crate::ty::{DefKind, FnTy};
use crate::{Checker, Ty};

/// Which type `ty` is, and where its parts are, for the types whose
/// members are worked out once: one that holds no other type, by its
/// kind, and one whose parts are shared, by where they are. `None` for a
/// literal type, whose members are worked out each time.
fn memo_key(ty: &Ty) -> Option<(u8, usize)> {
    let at = |parts: *const ()| parts as usize;
    Some(match ty {
        Ty::Int => (0, 0),
        Ty::Float => (1, 0),
        Ty::Bool => (2, 0),
        Ty::String => (3, 0),
        Ty::None => (4, 0),
        Ty::Range => (5, 0),
        Ty::Any => (6, 0),
        Ty::Never => (7, 0),
        Ty::Error => (8, 0),
        Ty::List(item) => (9, at(Arc::as_ptr(item).cast())),
        Ty::Tuple(items) => (10, at(Arc::as_ptr(items).cast())),
        Ty::Object(object) => (11, at(Arc::as_ptr(object).cast())),
        Ty::Function(function) => (12, at(Arc::as_ptr(function).cast())),
        Ty::Lambda(lambda) => (13, at(Arc::as_ptr(lambda).cast())),
        Ty::Union(members) => (14, at(Arc::as_ptr(members).cast())),
        Ty::Named(named) => (15, at(Arc::as_ptr(named).cast())),
        Ty::Var(var) => (16, at(Arc::as_ptr(var).cast())),
        Ty::Type(inner) => (17, at(Arc::as_ptr(inner).cast())),
        Ty::Exact(inner) => (18, at(Arc::as_ptr(inner).cast())),
        Ty::Bytes => (19, 0),
        Ty::Callable => (20, 0),
        Ty::Literal(_) => return None,
    })
}

/// The case `ty`, a member of what a `match` has not handled.
fn case(ty: &Ty, texts: &mut Texts) -> CaseFact {
    let written: Arc<str> = match ty {
        // An object is told apart by its fields of literal types.
        Ty::Object(object) => {
            let told: Vec<String> = object
                .fields()
                .iter()
                .filter(|(_, field)| matches!(field, Ty::Literal(_)))
                .map(|(name, field)| format!("{}: {field}", gcsl2_syntax::name::display(name)))
                .collect();
            if told.is_empty() {
                ty.to_string().into()
            } else {
                format!("{{ {} }}", told.join("; ")).into()
            }
        }
        _ => ty.to_string().into(),
    };
    let (symbol, open) = match ty {
        Ty::Named(named) => (
            crate::facts::decl_key(&named.def),
            matches!(named.def.kind, DefKind::Enum { .. }),
        ),
        _ => (None, false),
    };
    CaseFact {
        written,
        ty: texts.text(ty),
        symbol,
        open,
    }
}

impl Checker<'_> {
    /// Notes that `object`, of type `ty`, is read with a dot, `?.` if
    /// `optional` is set: what can be read from it there.
    #[inline]
    pub(crate) fn note_receiver(&mut self, object: &Expr, ty: &Ty, optional: bool) {
        if self.recorder.is_some() {
            self.record_receiver(object, ty, optional);
        }
    }

    #[inline(never)]
    fn record_receiver(&mut self, object: &Expr, ty: &Ty, optional: bool) {
        if self.recording().is_none() {
            return;
        }
        let span = self.span(object.syntax());
        // An imported directory is read through by its names: its object,
        // if it is read as a value.
        if matches!(ty, Ty::Error | Ty::Object(_))
            && let Some(unit) = self.unit_named(object)
        {
            let unit = u32::try_from(unit.index()).expect("few units");
            if let Some((recorder, owner)) = self.recording() {
                recorder
                    .receivers
                    .insert(span, (Receiver::Unit(unit), false, owner));
            }
            return;
        }
        if *ty == Ty::Error {
            return;
        }
        // A value that can be `none` has the members of the rest, which
        // `?.` reads.
        let ty = if optional || ty.test_members().contains(&Ty::None) {
            ty.subtract(&Ty::None)
        } else {
            ty.clone()
        };
        let receiver = match &ty {
            Ty::Object(fields)
                if matches!(object, Expr::This(_)) && fields.fields().len() >= 64 =>
            {
                Receiver::Groups(self.this_members(fields, span))
            }
            _ => Receiver::Members(self.receiver_members(&ty, span)),
        };
        let of_type = matches!(ty, Ty::Exact(_));
        if let Some((recorder, owner)) = self.recording() {
            recorder.receivers.insert(span, (receiver, of_type, owner));
        }
    }

    fn receiver_members(&mut self, ty: &Ty, span: Span) -> Arc<[MemberFact]> {
        let key = memo_key(ty).map(|(kind, at)| (self.file, kind, at));
        let known = key.and_then(|key| {
            let recorder = self.recorder.as_deref()?;
            recorder
                .members
                .get(&key)
                .map(|(_, members)| members.clone())
        });
        match known {
            Some(members) => members,
            None => {
                let members: Arc<[MemberFact]> = self.members_of(ty, span, 0).into();
                if let (Some(key), Some(recorder)) = (key, self.recorder.as_deref_mut()) {
                    recorder.members.insert(key, (ty.clone(), members.clone()));
                }
                members
            }
        }
    }

    /// Each definition sees a different prefix. Keep one whole type for
    /// repeated reads in the same body, then share only identical groups
    /// of facts. A later field can change method lookup on an earlier one.
    fn this_members(&mut self, fields: &Arc<crate::ty::ObjectTy>, span: Span) -> MemberGroups {
        const GROUP: usize = 32;
        let previous = self.recorder.as_deref().and_then(|r| r.last_this.as_ref());
        if let Some((file, known, groups)) = previous
            && *file == self.file
            && Arc::ptr_eq(known, fields)
        {
            return groups.clone();
        }
        // Skip whole groups of plain fields when their types and source
        // locations are unchanged. Both objects stay alive for the identity
        // comparison. A field that can hide a method must be checked again
        // against the entire new receiver, even if its own type is unchanged.
        let mut groups = Vec::new();
        if let Some((file, known, saved)) = previous
            && *file == self.file
            && let Some(origins) = fields.origins()
        {
            // Stop at the first missing or out-of-order origin. Matching
            // the common prefix in order avoids a lookup for every name.
            let facts = saved
                .iter()
                .flat_map(|group| group.iter())
                .zip(origins.iter());
            let unchanged = known
                .fields()
                .iter()
                .zip(fields.fields())
                .zip(facts)
                .take_while(|(((prior, before), (name, ty)), (fact, (origin, keys)))| {
                    name == prior
                        && *name == fact.name
                        && name == origin
                        && fact.role == Role::Field
                        && !self.methods.contains_key(name)
                        && memo_key(before).is_some_and(|key| Some(key) == memo_key(ty))
                        && **keys == fact.symbols
                })
                .count();
            groups.extend_from_slice(&saved[..unchanged / GROUP]);
        }
        let mut members = self
            .members_of(&Ty::Object(fields.clone()), span, groups.len() * GROUP)
            .into_iter();
        let recorder = self.recorder.as_deref_mut().expect("recording a receiver");
        let previous = recorder.last_this.as_ref().map(|(_, _, groups)| groups);
        groups.reserve(members.len().div_ceil(GROUP));
        while members.len() > 0 {
            let count = members.len().min(GROUP);
            if let Some(known) = previous.and_then(|groups_| groups_.get(groups.len()))
                && **known == members.as_slice()[..count]
            {
                groups.push(known.clone());
                members.nth(count - 1);
            } else {
                groups.push(members.by_ref().take(count).collect());
            }
        }
        let groups: MemberGroups = groups.into();
        recorder.last_this = Some((self.file, fields.clone(), groups.clone()));
        groups
    }

    /// Notes that `value` is given where a value of type `expected` is
    /// wanted: if it is an object block, the fields of the type are what
    /// it can write, and so, for a block it gives one of them, are that
    /// field's type's.
    #[inline]
    pub(crate) fn note_expected(&mut self, value: &Expr, expected: &Ty) {
        if self.recorder.is_some() {
            self.record_expected(value, expected, 0);
        }
    }

    #[inline(never)]
    fn record_expected(&mut self, value: &Expr, expected: &Ty, depth: usize) {
        /// How deep blocks inside blocks are followed.
        const DEEPEST: usize = 16;
        let Expr::Block(block) = crate::function::unparenthesized(value) else {
            return;
        };
        if depth > DEEPEST || self.recording().is_none() {
            return;
        }
        let operational = expected.operational();
        let mut fields: Vec<MemberFact> = Vec::new();
        let mut texts = self
            .recorder
            .as_deref_mut()
            .map(|recorder| std::mem::take(&mut recorder.texts))
            .unwrap_or_default();
        // Only block-valued bindings can have expectations of their own.
        // Find them in one walk, preserving repeated writes of a name in
        // statement order, then visit them in the expected field order.
        let mut nested: HashMap<String, Vec<Expr>> = HashMap::new();
        for statement in block.statements() {
            if let gcsl2_syntax::ast::Stmt::Binding(binding) = statement
                && let Some(value @ (Expr::Block(_) | Expr::Paren(_))) = binding.value()
                && let Some(name) = binding.name().and_then(|written| written.text())
            {
                nested.entry(name).or_default().push(value);
            }
        }
        let mut inner = Vec::new();
        let mut seen = HashSet::new();
        for member in operational.members().iter() {
            let Ty::Object(object) = member else {
                continue;
            };
            let optional = object.optional_fields();
            for (name, ty) in object.fields().iter().chain(&optional) {
                if !seen.insert(name.clone()) {
                    continue;
                }
                let signature = match ty {
                    Ty::Function(function) => Some(Box::new(texts.signature(function, None))),
                    _ => None,
                };
                fields.push(MemberFact {
                    name: name.clone(),
                    role: Role::Field,
                    symbols: expected.field_origins(name),
                    ty: Some(texts.text(ty)),
                    signature,
                    from: MemberFrom::Field,
                    hides: None,
                });
                if let Some(values) = nested.remove(&**name) {
                    inner.extend(values.into_iter().map(|value| (value, ty.clone())));
                }
            }
        }
        if let Some(recorder) = self.recorder.as_deref_mut() {
            recorder.texts = texts;
        }
        if fields.is_empty() {
            return;
        }
        let span = self.span(block.syntax());
        if let Some((recorder, owner)) = self.recording() {
            recorder.expected.insert(span, (fields.into(), owner));
        }
        for (value, ty) in inner {
            self.record_expected(&value, &ty, depth + 1);
        }
    }

    /// Notes that a `match`, or the `catch` of a `try`, at `span`, leaves
    /// `remaining` unhandled after its arms, and has an `else` arm if
    /// `has_else` is set.
    #[inline]
    pub(crate) fn note_cases(&mut self, span: Span, remaining: &Ty, has_else: bool) {
        if self.recorder.is_some() {
            self.record_cases(span, remaining, has_else);
        }
    }

    #[inline(never)]
    fn record_cases(&mut self, span: Span, remaining: &Ty, has_else: bool) {
        let Some((recorder, owner)) = self.recording() else {
            return;
        };
        let mut texts = std::mem::take(&mut recorder.texts);
        let mut cases = Vec::new();
        if !matches!(remaining, Ty::Never | Ty::Error) {
            for member in remaining.members().iter() {
                // `Bool` is `true | false`, each a case.
                if *member == Ty::Bool {
                    for value in [true, false] {
                        let ty = Ty::Literal(crate::ty::Literal::Bool(value));
                        cases.push(case(&ty, &mut texts));
                    }
                    continue;
                }
                cases.push(case(member, &mut texts));
            }
        }
        recorder.texts = texts;
        let fact = CasesFact {
            at: span,
            cases,
            has_else,
        };
        recorder.cases.insert(span, (fact, owner));
    }

    /// The unit `object` names, if it is a name of an imported directory,
    /// without reading it.
    fn unit_named(&self, object: &Expr) -> Option<crate::module::UnitId> {
        let Expr::Name(name) = object else {
            return None;
        };
        let (id, _) = self.scopes.lookup(&name.text()?)?;
        match self.imported.get(&id)? {
            crate::module::Imported::Unit(unit) => Some(*unit),
            _ => None,
        }
    }

    /// Every member a value of type `ty`, read at `span`, has, as
    /// [`member_kind`](Self::member_kind) finds each: its fields, in the
    /// order its type lists them, then its `static fn`s, if it is a type,
    /// the members of its trait, and its methods, by name.
    /// For a single object the first `shared` fields may already be recorded.
    fn members_of(&mut self, ty: &Ty, span: Span, shared: usize) -> Vec<MemberFact> {
        let receiver = MethodReceiver::new(ty);
        let mut found: Vec<MemberFact> = Vec::new();
        // Fields: those of its object types, which a read finds when its
        // type names them, or no method of the name is found.
        let operational = ty.operational();
        let members = operational.members();
        let objects = !members.is_empty()
            && members
                .iter()
                .all(|member| matches!(member, Ty::Object(_) | Ty::Error));
        let mut field_names = HashSet::new();
        let mut texts = self
            .recorder
            .as_deref_mut()
            .map(|recorder| std::mem::take(&mut recorder.texts))
            .unwrap_or_default();
        // Yield names in the original order. Only membership is indexed.
        for (index, (name, listed)) in members
            .iter()
            .flat_map(|member| match member {
                Ty::Object(object) => object.fields(),
                _ => &[],
            })
            .enumerate()
        {
            if !field_names.insert(&**name) || index < shared {
                continue;
            }
            // A single record with no method of this name already
            // supplies the first listed type. A written union still
            // needs the simplification that a field read performs.
            let (field_ty, hides) = if matches!(ty, Ty::Object(_))
                && !self.methods.contains_key(name)
            {
                (Ty::union([listed.clone()]), None)
            } else {
                let hiding = match self.member_kind_on(&receiver, name, span) {
                    MemberKind::Field => true,
                    MemberKind::Methods(Lookup::None) => false,
                    _ => continue,
                };
                let Some(field_ty) = Ty::field_of(&members, name) else {
                    continue;
                };
                // The method it hides, as it is reached through a type.
                let hides = match self.find_methods_on(&receiver, name, &|_| true) {
                    Lookup::Found(candidates) if hiding => {
                        Some(match self.type_reaching(ty, &candidates) {
                            Some(through) => format!("{through}.{}", name::display(name)).into(),
                            None => name.clone(),
                        })
                    }
                    _ => None,
                };
                (field_ty, hides)
            };
            let signature = match &field_ty {
                Ty::Function(function) => Some(Box::new(texts.signature(function, None))),
                _ => None,
            };
            found.push(MemberFact {
                name: name.clone(),
                role: Role::Field,
                symbols: ty.field_origins(name),
                ty: Some(texts.text(&field_ty)),
                signature,
                from: MemberFrom::Field,
                hides,
            });
        }
        // Fields that may be absent, read as optional values, unless a
        // method of the name wins over them, as over any type for other
        // fields.
        if objects {
            let mut optional: Vec<(Arc<str>, Vec<Ty>)> = Vec::new();
            // Each object already lists a name only once. Across several
            // objects collect its alternatives at its first position.
            let mut positions = HashMap::new();
            for member in members.iter() {
                if let Ty::Object(object) = member {
                    for (name, value) in object.optional_fields() {
                        if field_names.contains(&*name) {
                            continue;
                        }
                        if members.len() > 1 {
                            let at = *positions.entry(name.clone()).or_insert(optional.len());
                            if let Some((_, types)) = optional.get_mut(at) {
                                types.push(value);
                                continue;
                            }
                        }
                        optional.push((name, vec![value]));
                    }
                }
            }
            for (name, types) in optional {
                if !matches!(
                    self.member_kind_on(&receiver, &name, span),
                    MemberKind::Methods(Lookup::None)
                ) {
                    continue;
                }
                let field_ty = Ty::union(types.into_iter().chain([Ty::None]));
                found.push(MemberFact {
                    symbols: ty.field_origins(&name),
                    ty: Some(texts.text(&field_ty)),
                    name,
                    role: Role::Field,
                    signature: None,
                    from: MemberFrom::Field,
                    hides: None,
                });
            }
        }
        // A kinded name reads only definitions held by the object.
        // For a union use the same intersection as a checked read.
        if objects
            && members
                .iter()
                .any(|member| matches!(member, Ty::Object(obj) if !obj.definitions().is_empty()))
            && let Some(object) = ty.as_object()
        {
            for (key, definition) in object.definitions() {
                let signature = match definition {
                    Ty::Function(function) => Some(Box::new(texts.signature(function, None))),
                    _ => None,
                };
                found.push(MemberFact {
                    name: key.clone(),
                    role: Role::Function,
                    symbols: ty.field_origins(key),
                    ty: Some(texts.text(definition)),
                    signature,
                    from: MemberFrom::Definition,
                    hides: None,
                });
            }
        }
        // Methods, `static fn`s and members of traits, by name.
        let mut names: Vec<Arc<str>> = self.methods.keys().cloned().collect();
        if let Ty::Exact(_) = ty {
            names.extend(self.statics.keys().cloned());
        }
        if let Some(trait_def) = self.receiver_trait(ty)
            && let Some(info) = self.traits.get(trait_def.id())
        {
            names.extend(info.members.iter().map(|member| member.name.clone()));
        }
        names.sort();
        names.dedup();
        for name in names {
            let member = match self.member_kind_on(&receiver, &name, span) {
                MemberKind::StaticValue(index, value) => {
                    let info = &self.impls[index];
                    MemberFact {
                        name,
                        role: Role::StaticValue,
                        symbols: vec![self.binding_key(value.binding)],
                        ty: None,
                        signature: None,
                        from: MemberFrom::Method {
                            span: info.span,
                            extension: !info.global,
                        },
                        hides: None,
                    }
                }
                MemberKind::Static(def, map) => {
                    let binding = self.defs[def.0].binding();
                    let span = match &self.defs[def.0].owner {
                        Some(Owner::Impl { index, .. }) => self.impls[*index].span,
                        _ => self.scopes.bindings[binding.0].name_span,
                    };
                    let extension = match &self.defs[def.0].owner {
                        Some(Owner::Impl { index, .. }) => !self.impls[*index].global,
                        _ => false,
                    };
                    let signature = self.prelude_signature(def).and_then(|function| {
                        match Ty::Function(function).substitute(&map) {
                            Ty::Function(function) => Some(function),
                            _ => None,
                        }
                    });
                    let (ty, signature) =
                        self.completion_signature(def, signature, None, &mut texts);
                    MemberFact {
                        name,
                        role: Role::StaticFunction,
                        symbols: vec![self.binding_key(binding)],
                        ty,
                        signature,
                        from: MemberFrom::Method { span, extension },
                        hides: None,
                    }
                }
                MemberKind::Through(method) => {
                    // A method of the type's values, which takes the value
                    // first.
                    let Ty::Exact(inner) = ty else {
                        continue;
                    };
                    let Some(member) =
                        self.method_fact(name, *method, inner, true, span, &mut texts)
                    else {
                        continue;
                    };
                    member
                }
                method @ (MemberKind::Trait(..) | MemberKind::Methods(_)) => {
                    let Some(member) = self.method_fact(name, method, ty, false, span, &mut texts)
                    else {
                        continue;
                    };
                    member
                }
                // A field that hides the method is listed above.
                MemberKind::Field | MemberKind::Mixed { .. } => continue,
            };
            found.push(member);
        }
        if let Some(recorder) = self.recorder.as_deref_mut() {
            recorder.texts = texts;
        }
        found
    }

    /// The fact for the method `name` that `method`, a member of a trait or
    /// methods found, gives a value of type `ty`, read at `span`. If
    /// `through`, it is read through `ty`, a type, and takes such a value
    /// first. `None` if no method is found.
    fn method_fact(
        &mut self,
        name: Arc<str>,
        method: MemberKind,
        ty: &Ty,
        through: bool,
        span: Span,
        texts: &mut Texts,
    ) -> Option<MemberFact> {
        let receiver = through.then_some(ty);
        match method {
            MemberKind::Trait(trait_def, function) => {
                let symbols = self
                    .traits
                    .get(trait_def.id())
                    .and_then(|info| info.members.iter().find(|member| member.name == name))
                    .map(|member| match member.default {
                        Some(def) => self.binding_key(self.defs[def.0].binding()),
                        None => SymbolKey::At {
                            span: SpanKey::of(member.span),
                            name: member.name.clone(),
                        },
                    })
                    .into_iter()
                    .collect();
                let function = match receiver {
                    Some(receiver) => crate::traits::with_receiver(&function, receiver),
                    None => function,
                };
                Some(MemberFact {
                    name,
                    role: Role::Method,
                    symbols,
                    ty: Some(texts.text(&Ty::Function(function.clone()))),
                    signature: Some(Box::new(texts.signature(&function, None))),
                    from: if through {
                        MemberFrom::ThroughType {
                            span: None,
                            extension: false,
                        }
                    } else {
                        MemberFrom::TraitMember
                    },
                    hides: None,
                })
            }
            MemberKind::Methods(Lookup::Found(candidates)) => {
                let first = candidates.first()?;
                let info = &self.impls[first.index];
                let from = if through {
                    MemberFrom::ThroughType {
                        span: Some(info.span),
                        extension: !info.global,
                    }
                } else {
                    MemberFrom::Method {
                        span: info.span,
                        extension: !info.global,
                    }
                };
                let signature = self
                    .prelude_signature(first.source)
                    .and_then(|function| self.specialize_method(*first, ty, span, &function));
                let (ty, signature) =
                    self.completion_signature(first.source, signature, receiver, texts);
                Some(MemberFact {
                    name,
                    role: Role::Method,
                    symbols: vec![self.binding_key(self.defs[first.source.0].binding())],
                    ty,
                    signature,
                    from,
                    hides: None,
                })
            }
            _ => None,
        }
    }

    /// The type and signature of `function`, the type of `def`, with the
    /// defaults its parameters are written with. With a `receiver`, it is
    /// read through a type and takes a value of it first.
    fn completion_signature(
        &self,
        def: DefId,
        function: Option<Arc<FnTy>>,
        receiver: Option<&Ty>,
        texts: &mut Texts,
    ) -> (
        Option<crate::facts::TypeText>,
        Option<Box<crate::facts::Signature>>,
    ) {
        let Some(function) = function else {
            return (None, None);
        };
        let defaults = function.params.iter().any(|param| param.default).then(|| {
            let syntax = self.def_syntax(def);
            receiver
                .map(|_| None)
                .into_iter()
                .chain(
                    syntax
                        .params()
                        .iter()
                        .flat_map(|list| list.params())
                        .map(|param| {
                            param
                                .default()
                                .map(|default| default.syntax().text().to_string().into())
                        }),
                )
                .collect()
        });
        let function = match receiver {
            Some(receiver) => crate::traits::with_receiver(&function, receiver),
            None => function,
        };
        let signature = texts.signature(&function, defaults.as_ref());
        (
            Some(texts.text(&Ty::Function(function))),
            Some(Box::new(signature)),
        )
    }
}
