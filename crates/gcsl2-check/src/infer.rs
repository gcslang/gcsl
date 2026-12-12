//! Calls of generic definitions.
//!
//! A generic definition, `fn ensureJobs<T: { jobs: Int }>(pkg: T): T`, is
//! checked once, where each type parameter stands for any type that fits
//! its bound: only the parameter's own values fit it, and what can be done
//! with them is what its bound allows. So a mistake in its body is
//! reported there, not at its callers, and its body is one body of the
//! program, run for every call.
//!
//! Each call gives the type parameters types: written, as in
//! `ensureJobs<Pkg>(p)`, or worked out from the arguments. Each argument's
//! type is matched against its parameter's, and a type parameter takes the
//! union of the types found for it. A lambda is matched last, with the
//! types found so far, since its parameters' types come from where it is
//! given. A type parameter nothing gives a type takes its bound.
//!
//! The call then checks its arguments against the parameters with those
//! types in place, and its result has its declared type with them in
//! place. A type parameter's values are passed on as they are, without
//! losing fields, so `ensureJobs` returns the very object it was given:
//! that is what generics are for. An argument is converted where the call
//! is, to the type its parameter is given, since the definition's body
//! cannot know what that is.

use std::collections::HashMap;
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span, TextRange};
use gcsl2_syntax::ast::{Arg, Expr, TypeExpr};

use crate::expr::quoted;
use crate::function::{BodySyntax, Given, Spreading, lambda_body, unparenthesized};
use crate::ty::{AppliedAlias, DeclId, FnTy, Literal, NamedTy, ObjectTy, TypeVar, spread_into};
use crate::{Checker, Ty, Typed};

/// What a call's arguments say about a type parameter: each type found,
/// and where.
pub(crate) type Found = HashMap<DeclId, Vec<(Ty, Span)>>;

impl Checker<'_> {
    /// The bundled readers accept Type<T> = Data. Their default supplies
    /// T only when no type is given. Ordinary user defaults must still
    /// fit every instantiation, as must a replacement module's defaults.
    pub(crate) fn document_default(
        &self,
        id: Option<crate::function::DefId>,
        expected: &Ty,
        given: &Ty,
    ) -> bool {
        let (Some(id), Ty::Type(inner), Ty::Exact(default)) = (id, expected, given) else {
            return false;
        };
        let (Ty::Var(var), Ty::Named(data)) = (inner.as_ref(), default.as_ref()) else {
            return false;
        };
        let Some(unit) = self.defs[id.0].unit() else {
            return false;
        };
        if !(self.modules.is_library(unit) || self.modules.is_standard_contract(unit))
            || !matches!(self.modules.module_name(unit), Some("json" | "toml"))
            || &*self.def_name(id) != "parse"
            || &*data.def.name != "Data"
            || !default.fits(&var.bound())
        {
            return false;
        }
        var.default_type.get_or_init(|| default.clone()) == default
    }

    /// The argument at `range`, if it was checked already to work out a
    /// generic call's type arguments.
    pub(crate) fn take_prechecked(&mut self, range: TextRange) -> Option<Typed> {
        let index = self
            .prechecked
            .iter()
            .rposition(|(checked, _)| *checked == range)?;
        Some(self.prechecked.remove(index).1)
    }

    /// `function`, a generic definition's type, given the type arguments
    /// that what a call gives its parameters, `given`, says. Checks the
    /// arguments that are not lambdas, keeping them for the call to use,
    /// converted to their parameters' types. `None` if a type argument is
    /// wrong, having reported it.
    pub(crate) fn instantiate(
        &mut self,
        function: &FnTy,
        given: &[Given],
        spreads: &HashMap<TextRange, Spreading>,
        span: Span,
    ) -> Option<Arc<FnTy>> {
        let vars = &function.type_params;
        let mut found: Found = HashMap::new();
        // The arguments checked, each with its parameter's type, or its
        // items' for a rest parameter.
        let mut checked: Vec<(TextRange, Typed, Ty, Span)> = Vec::new();
        let mut lambdas: Vec<usize> = Vec::new();
        let mut spread_items: HashMap<TextRange, usize> = HashMap::new();
        for (index, (param, given)) in function.params.iter().zip(given).enumerate() {
            match given {
                Given::Nothing => {}
                Given::One(Arg::Spread(spread)) => {
                    let range = spread.syntax().text_range();
                    let next = spread_items.entry(range).or_insert(0);
                    if let Some(Spreading {
                        ty: Ty::Tuple(items),
                        ..
                    }) = spreads.get(&range)
                        && let Some(item) = items.get(*next)
                    {
                        let at = self.span(spread.syntax());
                        unify(&param.ty, item, vars, &mut found, at);
                    }
                    *next += 1;
                }
                Given::One(arg) => {
                    let value = match arg {
                        Arg::Positional(expr) => Some(expr.clone()),
                        Arg::Named(named) => named.value(),
                        Arg::Spread(_) => None,
                    };
                    let Some(value) = value else {
                        continue;
                    };
                    if let Expr::Lambda(_) = unparenthesized(&value) {
                        lambdas.push(index);
                        continue;
                    }
                    let at = self.span(value.syntax());
                    // An argument wrapped as a thunk is a lambda too.
                    if self.wraps(&param.ty, &value, at) {
                        lambdas.push(index);
                        continue;
                    }
                    // Inference reads the argument first. Preserve the
                    // permission that give() would have granted to pass
                    // a call-only parameter on, but never to store it.
                    let outer = self.call_only_ok;
                    if param.call_only()
                        && let Expr::Name(name) = unparenthesized(&value)
                    {
                        self.call_only_ok = Some(name.syntax().text_range());
                    }
                    let typed = self.arg_value(arg, None);
                    self.call_only_ok = outer;
                    unify(&param.ty, &typed.ty, vars, &mut found, at);
                    checked.push((value.syntax().text_range(), typed, param.ty.clone(), at));
                }
                Given::Block(block) => {
                    if block.params().is_some() || matches!(param.ty.unfold(), Ty::Function(_)) {
                        lambdas.push(index);
                        continue;
                    }
                    let at = self.span(block.syntax());
                    let typed = self.expr(&Expr::Block(block.clone()));
                    unify(&param.ty, &typed.ty, vars, &mut found, at);
                    checked.push((block.syntax().text_range(), typed, param.ty.clone(), at));
                }
                Given::Rest(args) => {
                    for arg in args {
                        let at = self.span(arg.syntax());
                        match arg {
                            Arg::Spread(spread) => {
                                if let Some(spreading) = spreads.get(&spread.syntax().text_range())
                                {
                                    let list = Ty::List(Arc::new(param.ty.clone()));
                                    unify(&list, &spreading.ty, vars, &mut found, at);
                                }
                            }
                            _ => {
                                let value = match arg {
                                    Arg::Positional(expr) => Some(expr.clone()),
                                    Arg::Named(named) => named.value(),
                                    Arg::Spread(_) => None,
                                };
                                let Some(value) = value else {
                                    continue;
                                };
                                let typed = self.arg_value(arg, None);
                                unify(&param.ty, &typed.ty, vars, &mut found, at);
                                checked.push((
                                    value.syntax().text_range(),
                                    typed,
                                    param.ty.clone(),
                                    at,
                                ));
                            }
                        }
                    }
                }
            }
        }

        // A lambda is checked on trial, with the types found so far, to find
        // what it gives the rest: its result's type, most often.
        for index in lambdas {
            let param = &function.params[index];
            let expected = substitute_known(&param.ty, vars, &found);
            let call_only = param.call_only();
            let checkpoint = self.checkpoint();
            let (typed, at) = match &given[index] {
                Given::One(arg) => {
                    let value = match arg {
                        Arg::Positional(expr) => Some(expr.clone()),
                        Arg::Named(named) => named.value(),
                        Arg::Spread(_) => None,
                    };
                    match value.as_ref().map(unparenthesized) {
                        Some(Expr::Lambda(lambda)) => {
                            let at = self.span(lambda.syntax());
                            let typed = match lambda_body(&lambda) {
                                Some(body) => {
                                    self.lambda_from(
                                        lambda.params(),
                                        body,
                                        Some(&expected),
                                        at,
                                        call_only,
                                    )
                                    .0
                                }
                                None => Typed::ERROR,
                            };
                            (typed, at)
                        }
                        Some(value) => {
                            let at = self.span(value.syntax());
                            let param = crate::ty::ParamTy {
                                ty: expected.clone(),
                                ..param.clone()
                            };
                            (self.wrap(&value, &param, at, call_only).0, at)
                        }
                        None => (Typed::ERROR, span),
                    }
                }
                Given::Block(block) => {
                    let at = self.span(block.syntax());
                    let typed = self
                        .lambda_from(
                            block.params(),
                            BodySyntax::Expr(Expr::Block(block.clone())),
                            Some(&expected),
                            at,
                            call_only,
                        )
                        .0;
                    (typed, at)
                }
                _ => (Typed::ERROR, span),
            };
            self.restore(checkpoint);
            unify(&param.ty, &typed.ty, vars, &mut found, at);
        }

        // An omitted type witness can supply a concrete default. Other
        // unconstrained parameters still take their bounds.
        let mut map: HashMap<DeclId, Ty> = HashMap::new();
        let mut ok = true;
        for var in vars {
            let candidates = found.remove(var.id()).unwrap_or_default();
            let at = candidates.first().map_or(span, |(_, at)| *at);
            let ty = if candidates.is_empty() {
                var.default_type.get().map_or_else(
                    || var.bound().substitute(&map),
                    |default| (**default).clone(),
                )
            } else {
                Ty::union(candidates.into_iter().map(|(ty, _)| ty))
            };
            let bound = var.bound().substitute(&map);
            let ty = match self.check_type_arg(var, ty, &bound, at) {
                Some(ty) => ty,
                None => {
                    ok = false;
                    Ty::Error
                }
            };
            map.insert(var.id().clone(), ty);
        }
        if !ok {
            return None;
        }
        let instance = instance(function, &map);

        // The call uses the arguments checked, and converts them to their
        // parameters' types.
        for (range, typed, _, _) in checked {
            self.prechecked.push((range, typed));
        }
        Some(Arc::new(instance))
    }

    /// The type `ty` found for `var`, whose bound with the types found
    /// before it is `bound`, if it fits the bound; an integer is taken as
    /// a float where the bound wants one. `None` if it does not fit, having
    /// reported it at `at`.
    fn check_type_arg(&mut self, var: &Arc<TypeVar>, ty: Ty, bound: &Ty, at: Span) -> Option<Ty> {
        if ty == Ty::Error {
            return Some(ty);
        }
        if var.is_spread() && !ty.is_object() {
            self.report(
                Diagnostic::error(
                    format!(
                        "{} must be an object, since its fields are spread, but this is {}",
                        quoted(&var.name),
                        ty.with_article()
                    ),
                    at,
                )
                .with_note(format!("{} is a type parameter", quoted(&var.name))),
            );
            return None;
        }
        if var.is_keyed()
            && let Some(member) = crate::keys::not_a_key(&ty)
        {
            self.report(
                Diagnostic::error(
                    format!(
                        "{} is a type of keys, and a key is a value that can be compared, not {}",
                        quoted(&var.name),
                        member.with_article()
                    ),
                    at,
                )
                .with_note(format!(
                    "{} is a type parameter, which an object type takes as its key type",
                    quoted(&var.name)
                )),
            );
            return None;
        }
        if ty.fits(bound) {
            self.note_fitted(&ty, bound, at);
            return Some(ty);
        }
        if ty.fits_converting(bound)
            && let promoted = crate::promoted(&ty, bound)
            && promoted.fits(bound)
        {
            self.note_fitted(&ty, bound, at);
            return Some(promoted);
        }
        self.report(
            Diagnostic::error(
                format!(
                    "{} must fit inside `{bound}`, but this is {}",
                    quoted(&var.name),
                    ty.with_article()
                ),
                at,
            )
            .with_note(format!(
                "{} is a type parameter, which takes the type of what it is given",
                quoted(&var.name)
            )),
        );
        None
    }

    /// `function`, a generic definition's type, given the types `args`
    /// written for its type parameters, as in `f<Int>`, written at `span`.
    /// `None` if they are wrong, having reported it.
    pub(crate) fn apply_type_args(
        &mut self,
        function: &FnTy,
        args: &[TypeExpr],
        span: Span,
    ) -> Option<Arc<FnTy>> {
        let vars = &function.type_params;
        if args.len() != vars.len() {
            self.report(
                Diagnostic::error(
                    format!(
                        "this function takes {}, not {}",
                        match vars.len() {
                            0 => "no types".to_owned(),
                            1 => "one type".to_owned(),
                            count => format!("{count} types"),
                        },
                        args.len()
                    ),
                    span,
                )
                .with_note(format!("it is `{function}`")),
            );
            return None;
        }
        let types: Vec<Option<Ty>> = args.iter().map(|arg| self.type_expr(arg, true)).collect();
        let types: Vec<Ty> = types.into_iter().collect::<Option<_>>()?;
        let mut map: HashMap<DeclId, Ty> = HashMap::new();
        let mut ok = true;
        for ((var, ty), written) in vars.iter().zip(types).zip(args) {
            let bound = var.bound().substitute(&map);
            let at = self.span(written.syntax());
            let ty = if var.is_spread() && !ty.is_object()
                || var.is_keyed() && crate::keys::not_a_key(&ty).is_some()
                || !ty.fits(&bound)
            {
                self.check_type_arg(var, ty, &bound, at)
            } else {
                Some(ty)
            };
            let ty = ty.unwrap_or_else(|| {
                ok = false;
                Ty::Error
            });
            map.insert(var.id().clone(), ty);
        }
        ok.then(|| Arc::new(instance(function, &map)))
    }
}

/// `function` with the type parameters in `map` replaced by their types,
/// which is no longer generic.
pub(crate) fn instance(function: &FnTy, map: &HashMap<DeclId, Ty>) -> FnTy {
    let substituted = Ty::Function(Arc::new(FnTy {
        type_params: Vec::new(),
        ..function.clone()
    }))
    .substitute(map);
    match substituted {
        Ty::Function(mut instance) => {
            // Specializing parse<Config> must not permit an omitted
            // argument to supply Data where Config was promised. This
            // applies to a function kept as a value as well as a call.
            for (index, param) in function.params.iter().enumerate() {
                if param.default
                    && let Ty::Type(witness) = &param.ty
                    && let Ty::Var(var) = witness.as_ref()
                    && let Some(default) = var.default_type.get()
                    && let Some(given) = map.get(var.id())
                    && !default.fits(given)
                {
                    Arc::make_mut(&mut instance).params[index].default = false;
                }
            }
            Arc::unwrap_or_clone(instance)
        }
        _ => unreachable!("a callable type stays one"),
    }
}

/// `ty` with the type parameters among `vars` that `found` has types for
/// replaced by their union, and the others by `Any`: what a lambda is
/// given where a parameter of type `ty` is, before every type is known.
fn substitute_known(ty: &Ty, vars: &[Arc<TypeVar>], found: &Found) -> Ty {
    let map: HashMap<DeclId, Ty> = vars
        .iter()
        .map(|var| {
            let ty = found.get(var.id()).map_or(Ty::Any, |candidates| {
                Ty::union(candidates.iter().map(|(ty, _)| ty.clone()))
            });
            (var.id().clone(), ty)
        })
        .collect();
    ty.substitute(&map)
}

/// Records in `found` the types `arg`, a value's type, gives the type
/// parameters among `vars` that `param`, the type it is given where,
/// mentions. The argument is at `at`.
pub(crate) fn unify(param: &Ty, arg: &Ty, vars: &[Arc<TypeVar>], found: &mut Found, at: Span) {
    unify_in(param, arg, vars, found, at, &mut Matching::default());
}

/// Matching a recursive alias may meet the same parameter and argument
/// again. Each expansion makes fresh aliases, so compare their meanings
/// as written, including the type arguments on both sides. An anonymous
/// chain can still give a different type at each step.
#[derive(Default)]
struct Matching {
    active: Vec<(Arc<NamedTy>, Ty)>,
    // One argument contributes the union of the types found. Repeating
    // the same pair can only contribute the same candidates at the same
    // span. Retain both types so the application keys stay valid.
    matched: Option<AliasMatches>,
}

type AliasMatches = HashMap<(AppliedAlias, AppliedAlias), (Ty, Ty)>;

fn unify_in(
    param: &Ty,
    arg: &Ty,
    vars: &[Arc<TypeVar>],
    found: &mut Found,
    at: Span,
    path: &mut Matching,
) {
    if matches!(arg, Ty::Error) {
        return;
    }
    let mentions = |ty: &Ty| mentions(ty, vars);
    if !mentions(param) {
        return;
    }
    let mut each = |param: &Ty, arg: &Ty| unify_in(param, arg, vars, found, at, path);
    match param {
        Ty::Var(var) if vars.iter().any(|known| known.id() == var.id()) => {
            found
                .entry(var.id().clone())
                .or_default()
                .push((arg.clone(), at));
        }
        Ty::Named(named) if named.def.is_alias() => {
            if path.active.iter().any(|(p, a)| p == named && a == arg) {
                return;
            }
            if !path.active.is_empty()
                && let Some(left) = AppliedAlias::of(param)
                && let Some(right) = AppliedAlias::of(arg)
            {
                let std::collections::hash_map::Entry::Vacant(entry) =
                    path.matched.get_or_insert_default().entry((left, right))
                else {
                    return;
                };
                entry.insert((param.clone(), arg.clone()));
            }
            path.active.push((named.clone(), arg.clone()));
            let from_impl = named.def.is_trait()
                && !named.def.params.is_empty()
                && unify_through_impls(named, arg, vars, found, at, path);
            if !from_impl {
                unify_in(named.payload(), arg, vars, found, at, path);
            }
            path.active.pop();
        }
        Ty::Named(named) => {
            if let Ty::Named(given) = arg.unfold()
                && given.def.id() == named.def.id()
            {
                for (mine, theirs) in named.args.iter().zip(&given.args) {
                    each(mine, theirs);
                }
            }
        }
        Ty::List(element) => {
            if let Some(items) = arg.as_list() {
                each(element, &items);
            }
        }
        Ty::Tuple(items) => match arg.unfold() {
            Ty::Tuple(given) if given.len() == items.len() => {
                for (mine, theirs) in items.iter().zip(given.iter()) {
                    each(mine, theirs);
                }
            }
            _ => {
                if let Some(element) = arg.as_list() {
                    for item in items.iter() {
                        each(item, &element);
                    }
                }
            }
        },
        Ty::Object(object) => {
            // A spread type parameter takes the whole object; a listed
            // field, the field's type.
            for spread in object.spreads() {
                let rest = without_fields(arg, object);
                each(spread, &rest);
            }
            for (name, field) in object.fields() {
                if let Some(given) = arg.field(name) {
                    each(field, &given);
                }
            }
            // A type for other fields takes the keys and values of every
            // field of the argument the type does not list: `{ [K]: V }`
            // given `{ a: Int; b: String }` finds `"a" | "b"` and `Int |
            // String`.
            let rests: Vec<&(Ty, Ty)> = object
                .rests()
                .iter()
                .filter(|(key, value)| mentions(key) || mentions(value))
                .collect();
            if !rests.is_empty() {
                let listed = |key: &Ty| match key {
                    Ty::Literal(Literal::String(name)) => object.field(name).is_some(),
                    other => object.keyed_field(other).is_some(),
                };
                let given: Vec<crate::object::Entry> = crate::object::object_members(arg)
                    .unwrap_or_default()
                    .iter()
                    .flat_map(|member| crate::object::entries(member))
                    .filter(|entry| !listed(&entry.key))
                    .collect();
                for (key, value) in rests {
                    for entry in &given {
                        each(key, &entry.key);
                        each(value, &entry.value);
                    }
                }
            }
        }
        Ty::Function(function) => {
            if let Ty::Function(given) = arg.unfold() {
                for (mine, theirs) in function.params.iter().zip(&given.params) {
                    each(&mine.ty, &theirs.ty);
                }
                each(&function.result, &given.result);
            }
        }
        Ty::Union(members) => {
            // What the members that mention no type parameter do not take
            // is what the others are given.
            let (open, fixed): (Vec<&Ty>, Vec<&Ty>) =
                members.iter().partition(|member| mentions(member));
            let rest: Vec<Ty> = arg
                .test_members()
                .iter()
                .filter(|member| !fixed.iter().any(|fixed| member.fits(fixed)))
                .cloned()
                .collect();
            if let [only] = open[..]
                && !rest.is_empty()
            {
                each(only, &Ty::union(rest));
            }
        }
        Ty::Type(inner) => {
            if let Ty::Type(given) | Ty::Exact(given) = arg.unfold() {
                each(inner, given);
            }
        }
        _ => {}
    }
}

/// Unifies `trait_use`, a use of a trait with type parameters whose
/// arguments hold some of `vars`, with `arg`, through the `impl`s that
/// make `arg`'s values the trait's: for `fn sum<T>(xs: Iterable<T>)` given
/// a `List<Int>`, the `impl<T> Iterable<T> for List<T>` gives `Iterable<Int>`,
/// so `T` is `Int`. Each member of `arg` is taken alone: a use of the same
/// trait gives its arguments, a type parameter its bound, and any other
/// the arguments of each `impl` whose type it fits. Whether any member
/// gave arguments; if none did, the trait's meaning is unified instead.
fn unify_through_impls(
    trait_use: &NamedTy,
    arg: &Ty,
    vars: &[Arc<TypeVar>],
    found: &mut Found,
    at: Span,
    path: &mut Matching,
) -> bool {
    let Some(shape) = trait_use.def.shape() else {
        return false;
    };
    let mut any = false;
    // A use of the same trait gives its arguments as they are: its members
    // would give those of every `impl` that might make a value one.
    let add_members = |ty: &Ty, pending: &mut Vec<Ty>| match ty {
        Ty::Named(given) if given.def.id() == trait_use.def.id() => pending.push(ty.clone()),
        // The stack pops the last candidate first. A repeated alias
        // contributes that same candidate at the same argument span.
        _ => pending.extend_from_slice(&ty.last_members()),
    };
    let mut pending = Vec::new();
    add_members(arg, &mut pending);
    // Only following a type parameter's bound can add new work here.
    // Visit each parameter once, without cutting off a wide union.
    let mut followed = Vec::new();
    while let Some(member) = pending.pop() {
        match &member {
            Ty::Var(var) => {
                if !followed.iter().any(|other| Arc::ptr_eq(other, var)) {
                    followed.push(var.clone());
                    add_members(&var.bound(), &mut pending);
                }
            }
            Ty::Named(given) if given.def.id() == trait_use.def.id() => {
                for (mine, theirs) in trait_use.args.iter().zip(&given.args) {
                    unify_in(mine, theirs, vars, found, at, path);
                }
                any = true;
            }
            Ty::Error | Ty::Never => {}
            _ => {
                for head in &shape.heads {
                    let mut own: Found = HashMap::new();
                    // Each impl infers its own variables independently.
                    // Only the active recursion path crosses this boundary.
                    let outer = path.matched.take();
                    unify_in(&head.ty, &member, &head.vars, &mut own, at, path);
                    path.matched = outer;
                    let map: HashMap<DeclId, Ty> = head
                        .vars
                        .iter()
                        .map(|var| {
                            let ty = own.get(var.id()).map_or_else(
                                || var.bound(),
                                |candidates| Ty::union(candidates.iter().map(|(ty, _)| ty.clone())),
                            );
                            (var.id().clone(), ty)
                        })
                        .collect();
                    if !member.fits(&head.ty.substitute(&map)) {
                        continue;
                    }
                    for (mine, theirs) in trait_use.args.iter().zip(&head.args) {
                        unify_in(mine, &theirs.substitute(&map), vars, found, at, path);
                    }
                    any = true;
                }
            }
        }
    }
    any
}

/// `arg`, an object's type, without the fields `object` lists: what a
/// spread of a type parameter in `object` holds.
fn without_fields(arg: &Ty, object: &ObjectTy) -> Ty {
    let members: Vec<Ty> = arg
        .operational()
        .members()
        .iter()
        .map(|member| match member {
            Ty::Object(given) => {
                let fields = given
                    .fields()
                    .iter()
                    .filter(|(name, _)| object.field(name).is_none())
                    .cloned()
                    .collect();
                Ty::Object(Arc::new(given.with_fields(fields)))
            }
            other => other.clone(),
        })
        .collect();
    let rest = Ty::union(members);
    // An object with nothing left but a spread is that spread.
    spread_into(&Ty::empty_object(), &rest)
}

/// Whether `ty` mentions any of `vars`.
pub(crate) fn mentions(ty: &Ty, vars: &[Arc<TypeVar>]) -> bool {
    ty.any_var(|var| vars.iter().any(|known| known.id() == var.id()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ty::{DefKind, Role, TypeDef};
    use gcsl2_diagnostics::FileId;

    #[test]
    fn repeated_alias_pairs_supply_each_distinct_candidate_once() {
        let at = |i: u32| Span::new(FileId::from_index(0), TextRange::empty(i.into()));
        let var = |i| Arc::new(TypeVar::new(DeclId::At(at(i), Role::Param), "T".into()));
        let pair = |a, b| {
            Ty::Object(Arc::new(ObjectTy::new(vec![
                ("a".into(), a),
                ("b".into(), b),
            ])))
        };
        let applied =
            |def: &Arc<TypeDef>, arg| Ty::Named(Arc::new(NamedTy::new(def.clone(), vec![arg])));
        let mut previous = None;
        for i in 0..12 {
            let t = var(i);
            let def = Arc::new(TypeDef::new(
                DeclId::At(at(i), Role::Type),
                format!("Branch{i}").into(),
                vec![t.clone()],
                DefKind::Alias,
            ));
            def.set_target(match &previous {
                Some(child) => pair(
                    applied(child, Ty::Var(t.clone())),
                    applied(child, Ty::Var(t)),
                ),
                None => Ty::Var(t),
            });
            def.check_recursion();
            previous = Some(def);
        }
        let top = previous.unwrap();
        let t = var(12);
        let item = applied(&top, Ty::Var(t.clone()));
        let param = pair(item.clone(), item);
        let argument = pair(applied(&top, Ty::Int), applied(&top, Ty::String));
        let mut found = Found::new();
        unify(
            &param,
            &argument,
            std::slice::from_ref(&t),
            &mut found,
            at(20),
        );
        let candidates = &found[t.id()];
        assert_eq!(candidates.len(), 2);
        for ((candidate, span), expected) in candidates.iter().zip([Ty::Int, Ty::String]) {
            // Branch0<T> names T. Inference preserves the written alias.
            assert!(matches!(candidate, Ty::Named(_)));
            assert_eq!(candidate.unfold(), &expected);
            assert_eq!(*span, at(20));
        }
    }
}
