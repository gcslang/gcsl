//! Types as values.
//!
//! A type is a value like any other. A type's name, a type given types,
//! as in `List<Int>`, an enum's member and a union of these are values as
//! they are written; any other type is written as one after `type`, as in
//! `type { width: Int }`. `typeof e` is the type of `e`. The type of the
//! value `X` is `typeof X`, the one type `X`, which fits inside `Type<X>`,
//! the type of every type that fits inside `X`.
//!
//! While the program runs, a type is a [`RtType`], made from the checker's
//! type as it is written, and a declared type is in the program's table,
//! which each use refers to by its number. A type parameter's type is not
//! kept while the program runs, so it cannot be a value.

use std::collections::HashMap;
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::Value;
use gcsl2_runtime::ir::NodeKind;
use gcsl2_runtime::types::{
    DataConstructor, InspectedImpl, InspectedTrait, RtCallable, RtImplicit, RtNamed, RtObject,
    RtType, TypeDef, TypeDefKind,
};
use gcsl2_syntax::ast::Expr;

use crate::named::{TypeBinding, shown_name};
use crate::ty::{Branch, DeclId, DefKind, NamedTy};
use crate::{Checker, Ty, Typed};

/// What a type parameter is, while a declaration's meaning is made: its
/// place among the declaration's parameters.
type Params = HashMap<DeclId, u32>;

/// One walk of a borrowed type, with one fixed set of parameters. Each
/// declaration's target gets its own walk, since its parameter numbers
/// need not have the same meaning. A forward alias makes the entire walk
/// provisional, even if it appears several declarations down.
#[derive(Default)]
struct Lowering {
    pending: bool,
    visits: usize,
    done: HashMap<Branch, RtType>,
}

/// Remember whether a declaration can be a value at the same time as
/// putting it in the table. Walking an alias chain at every use would
/// repeat the work of making its runtime meaning.
#[derive(Clone, Copy)]
pub(crate) struct RuntimeDef {
    index: u32,
    state: RuntimeState,
}

#[derive(Clone, Copy)]
enum RuntimeState {
    Pending,
    Ready,
    PerCallLambda,
}

enum Unavailable {
    PerCallLambda,
    Other,
}

impl Checker<'_> {
    /// Library functions are normally checked on demand. A document
    /// reader can call one without the program ever naming it as a
    /// function, so have those bodies ready before linking fragments.
    pub(crate) fn prepare_data_constructors(&mut self) -> bool {
        use crate::function::{DefId, DefState};
        if !(0..self.defs.len()).rev().any(|index| {
            let def = &self.defs[index];
            def.provider == Some(crate::operation::Provider::Builtin)
                && matches!(def.state, DefState::Checked { .. })
                && &*self.def_name(DefId(index)) == "dataDecode"
        }) {
            return false;
        }
        for index in 0..self.defs.len() {
            let def = &self.defs[index];
            if def.is_attached()
                && def.form == crate::function::DefForm::Function
                && def.unit().is_some_and(|unit| self.modules.is_library(unit))
                && matches!(def.state, DefState::Unchecked)
            {
                self.ensure_checked(DefId(index), None);
            }
        }
        true
    }

    /// Resolve against the final program. A reusable answer may have
    /// numbered its globals and its input's type declarations differently.
    pub(crate) fn data_constructors(&mut self) -> Vec<(u32, DataConstructor)> {
        let mut constructors = Vec::new();
        let mut cursor = 0;
        // An input can itself introduce further declarations.
        while let Some(def) = self.rt_decls.get(cursor).cloned() {
            cursor += 1;
            let Some(&at) = def.constructor.get() else {
                continue;
            };
            let index = self.rt_defs[def.id()].index;
            let ctor = self
                .data_constructor(&def, at)
                .unwrap_or(DataConstructor::Unavailable);
            constructors.push((at, index, ctor));
        }
        // Keep declarations with the same name in source order even when
        // the fragments that use them were linked in another order.
        constructors.sort_by_key(|(at, _, _)| (at.file.index(), at.range.start()));
        constructors
            .into_iter()
            .map(|(_, index, ctor)| (index, ctor))
            .collect()
    }

    fn data_constructor(
        &mut self,
        target: &Arc<crate::ty::TypeDef>,
        at: Span,
    ) -> Option<DataConstructor> {
        let id = *self.def_at.get(&at)?;
        let def = &self.defs[id.0];
        let crate::function::DefState::Checked { ty, .. } = &def.state else {
            return None;
        };
        let [param] = ty.params.as_slice() else {
            return None;
        };
        if !def.is_top_level()
            || ty.ordered
            || param.rest
            || param.call_only()
            || !matches!(target.kind, DefKind::Distinct | DefKind::Alias)
            || target.params.len() != ty.type_params.len()
        {
            return None;
        }
        // Invert a result like Pair<A, B>. A specialized result or a
        // tighter bound would not be valid for every requested instance.
        let mut params = Params::new();
        if target.params.is_empty() {
            if !ty
                .result
                .fits(&Ty::Named(Arc::new(NamedTy::new(target.clone(), vec![]))))
            {
                return None;
            }
        } else {
            let Ty::Named(named) = &ty.result else {
                return None;
            };
            if named.def.id() != target.id() || named.args.len() != target.params.len() {
                return None;
            }
            for (index, arg) in named.args.iter().enumerate() {
                let Ty::Var(var) = arg else { return None };
                if var.bound() != Ty::Any {
                    return None;
                }
                params.insert(var.id().clone(), u32::try_from(index).ok()?);
            }
            if !ty
                .type_params
                .iter()
                .all(|var| params.contains_key(var.id()))
            {
                return None;
            }
        }
        let input = self.rt_type(&param.ty.clone(), &params)?;
        Some(DataConstructor::Checked {
            function: self.def_global(id),
            input,
        })
    }

    /// Build inspection metadata only at final link, where every unit's
    /// declarations and the local types in separate answers are available.
    /// An enum member need not be used as a value to be discoverable.
    pub(crate) fn inspected_members(&mut self) -> Vec<u32> {
        let declarations = self
            ._declared
            .iter()
            .map(|declared| &declared._meanings)
            .chain(std::iter::once(&self.type_defs))
            .chain(
                self.linked
                    .values()
                    .map(|(_, answer)| &answer.computation._meanings),
            )
            .chain(
                self.linked_units
                    .values()
                    .map(|(answer, _)| &*answer._meanings),
            );
        // Several globals can come from the same computation. Visit it
        // once and restore source order independently of link order.
        let mut seen = std::collections::HashSet::new();
        let mut members: Vec<_> = declarations
            .filter(|defs| seen.insert(std::ptr::from_ref(*defs)))
            .flat_map(crate::ty::Meanings::enum_members)
            .cloned()
            .collect();
        members.sort_by_key(|def| match def.id() {
            DeclId::At(span, _) | DeclId::Member(span, _) => {
                (span.file.index(), span.range.start())
            }
        });
        members.dedup_by(|left, right| left.id() == right.id());
        members.iter().map(|def| self.rt_def(def)).collect()
    }

    /// A generic trait's applied arguments select its impls, even when
    /// the program only tests or compares a type and never imports
    /// inspect. Plain traits already have their union in the type table.
    pub(crate) fn runtime_traits(&mut self, inspect: bool) -> HashMap<u32, InspectedTrait> {
        let mut traits = HashMap::new();
        // Translating an impl can register further declarations, e.g. a
        // trait used only as a parameter bound. Follow those as well.
        let mut cursor = 0;
        while let Some(def) = self.rt_decls.get(cursor).cloned() {
            cursor += 1;
            if !def.is_trait() || (!inspect && def.params.is_empty()) {
                continue;
            }
            let index = self.rt_defs[def.id()].index;
            let mut info = InspectedTrait::default();
            if let Some(shape) = def.shape() {
                info.variance = shape.variance.iter().map(|v| (v.given, v.taken)).collect();
                info.heads = shape
                    .heads
                    .iter()
                    .filter_map(|head| self.inspected_impl(head))
                    .collect();
            }
            traits.insert(index, info);
        }
        traits
    }

    fn inspected_impl(&mut self, head: &crate::ty::Head) -> Option<InspectedImpl> {
        let params: Params = head
            .vars
            .iter()
            .enumerate()
            .map(|(index, var)| {
                (
                    var.id().clone(),
                    u32::try_from(index).expect("few parameters"),
                )
            })
            .collect();
        Some(InspectedImpl {
            bounds: head
                .vars
                .iter()
                .map(|var| self.rt_type(&var.bound(), &params))
                .collect::<Option<_>>()?,
            args: head
                .args
                .iter()
                .map(|arg| self.rt_type(arg, &params))
                .collect::<Option<_>>()?,
            receiver: self.rt_type(&head.ty, &params)?,
        })
    }

    /// A type's runtime name, including the module that declares it.
    fn runtime_type_name(&self, def: &crate::TypeDef) -> Arc<str> {
        let name = shown_name(&def.name);
        let declaration = match def.id() {
            crate::DeclId::At(span, _) | crate::DeclId::Member(span, _) => span.file,
        };
        let module = self
            .modules
            .unit_of(declaration)
            .and_then(|unit| self.modules.module_name(unit))
            .or_else(|| {
                self._declared
                    .as_ref()
                    .filter(|declared| declared.file == declaration)
                    .map(|_| "prelude")
            });
        module.map_or_else(
            || Arc::from(name.as_str()),
            |module| format!("{module}:{name}").into(),
        )
    }

    /// A value's mark, with its declaration's runtime name.
    pub(crate) fn runtime_mark(&self, named: &NamedTy) -> gcsl2_runtime::Mark {
        let mark = named.mark();
        gcsl2_runtime::Mark::new_checked_elsewhere(
            mark.id().clone(),
            self.runtime_type_name(&named.def),
        )
    }

    /// `ty` as a value, at `span`: a constant, whose type is the one type
    /// `ty`. An error, having reported it, if `ty` cannot be kept while the
    /// program runs.
    pub(crate) fn type_value(&mut self, ty: &Ty, span: Span) -> Typed {
        match self.rt_type(ty, &Params::new()) {
            Some(rt) => {
                let node = self.add(NodeKind::Const(Value::Type(Arc::new(rt))), span);
                Typed::new(node, Ty::Exact(Arc::new(ty.clone())))
            }
            None => {
                self.report(
                    Diagnostic::error(format!("`{ty}` cannot be a value"), span).with_note(
                        "a type parameter's type, and a lambda's whose parameters' types each call decides, are not kept while the program runs",
                    ),
                );
                Typed::ERROR
            }
        }
    }

    /// `ty` as the program keeps it while it runs, with the type
    /// parameters in `params` as the parameters of the declaration whose
    /// meaning it is. `None` if it cannot be kept.
    pub(crate) fn rt_type(&mut self, ty: &Ty, params: &Params) -> Option<RtType> {
        self.lower_type(ty, params, &mut Lowering::default()).ok()
    }

    fn lower_type(
        &mut self,
        ty: &Ty,
        params: &Params,
        walk: &mut Lowering,
    ) -> Result<RtType, Unavailable> {
        walk.visits += 1;
        if walk.visits > 32
            && let Some(key) = Branch::of(ty)
            && let Some(done) = walk.done.get(&key)
        {
            return Ok(done.clone());
        }
        let mut each = |this: &mut Self, ty: &Ty| this.lower_type(ty, params, walk);
        let lowered = match ty {
            Ty::Int => RtType::Int,
            Ty::Float => RtType::Float,
            Ty::Bool => RtType::Bool,
            Ty::String => RtType::String,
            Ty::None => RtType::None,
            Ty::Range => RtType::Range,
            Ty::Callable => RtType::AnyCallable,
            Ty::Bytes => RtType::Bytes,
            Ty::Any => RtType::Any,
            Ty::Never => RtType::Never,
            Ty::Literal(literal) => RtType::Literal(literal.value()),
            Ty::List(element) => RtType::List(Arc::new(each(self, element)?)),
            Ty::Tuple(items) => {
                let items: Result<Vec<RtType>, _> =
                    items.iter().map(|item| each(self, item)).collect();
                RtType::Tuple(items?.into())
            }
            Ty::Union(members) => {
                let members: Result<Vec<RtType>, _> =
                    members.iter().map(|member| each(self, member)).collect();
                RtType::Union(members?.into())
            }
            Ty::Object(object) => {
                if !object.spreads().is_empty() {
                    return Err(Unavailable::Other);
                }
                let mut fields = Vec::new();
                for (name, field) in object.fields() {
                    let written = crate::ty::field_name(name).written;
                    fields.push((
                        gcsl2_runtime::Key::Name(name.clone()),
                        written,
                        each(self, field)?,
                    ));
                }
                for (key, field) in object.keyed_fields() {
                    let name = crate::ty::key_field_name(key);
                    fields.push((name.key, name.written, each(self, field)?));
                }
                let mut rests = Vec::new();
                for (key, value) in object.rests() {
                    rests.push((each(self, key)?, each(self, value)?));
                }
                RtType::Object(Arc::new(RtObject { fields, rests }))
            }
            Ty::Function(function) => {
                let mut types = Vec::new();
                for param in &function.params {
                    types.push(each(self, &param.ty)?);
                }
                RtType::Callable(Arc::new(RtCallable {
                    shape: Arc::new(function.shape()),
                    params: types,
                    result: each(self, &function.result)?,
                    written: function.runtime_signature(),
                }))
            }
            Ty::Named(named) if named.def.is_implicit() => {
                let family = named.def.family().expect("a member has an enum").clone();
                let family = self.rt_def(&family);
                RtType::Implicit(Arc::new(RtImplicit {
                    family,
                    mark: named.mark().id().clone(),
                    name: self.runtime_type_name(&named.def),
                    payload: each(self, named.payload())?,
                }))
            }
            Ty::Named(named) => {
                let entry = self.runtime_def(&named.def);
                let mut args = Vec::new();
                for arg in &named.args {
                    args.push(each(self, arg)?);
                }
                match entry.state {
                    RuntimeState::Pending => walk.pending = true,
                    RuntimeState::PerCallLambda => return Err(Unavailable::PerCallLambda),
                    RuntimeState::Ready => {}
                }
                RtType::Named(Arc::new(RtNamed {
                    def: entry.index,
                    name: shown_name(&named.def.name).into(),
                    args,
                }))
            }
            Ty::Var(var) => RtType::Param(*params.get(var.id()).ok_or(Unavailable::Other)?),
            Ty::Type(inner) => RtType::Type(Arc::new(each(self, inner)?)),
            Ty::Exact(inner) => RtType::Exact(Arc::new(each(self, inner)?)),
            Ty::Lambda(_) => return Err(Unavailable::PerCallLambda),
            Ty::Error => return Err(Unavailable::Other),
        };
        if walk.visits > 32
            && let Some(key) = Branch::of(ty)
        {
            walk.done.insert(key, lowered.clone());
        }
        Ok(lowered)
    }

    /// The place in the program's table of `def`, a type declaration,
    /// putting it there if it is not yet.
    pub(crate) fn rt_def(&mut self, def: &Arc<crate::ty::TypeDef>) -> u32 {
        self.runtime_def(def).index
    }

    fn runtime_def(&mut self, def: &Arc<crate::ty::TypeDef>) -> RuntimeDef {
        let index = match self.rt_defs.get(def.id()) {
            Some(entry) if matches!(entry.state, RuntimeState::Pending) && def.is_resolved() => {
                entry.index
            }
            Some(entry) => return *entry,
            None => {
                let index = self.reserve_runtime_def(def);
                self.rt_decls.push(def.clone());
                if !def.is_resolved() {
                    // A forward use in a declaration operand must not
                    // cache the temporary Any as the final meaning.
                    let entry = RuntimeDef {
                        index,
                        state: RuntimeState::Pending,
                    };
                    self.rt_defs.insert(def.id().clone(), entry);
                    return entry;
                }
                index
            }
        };
        // Its meaning can refer to itself. Reserve its number first.
        let mut entry = RuntimeDef {
            index,
            state: RuntimeState::Ready,
        };
        self.rt_defs.insert(def.id().clone(), entry);
        let params: Params = def
            .params
            .iter()
            .enumerate()
            .map(|(position, param)| {
                let position = u32::try_from(position).expect("few parameters");
                (param.id().clone(), position)
            })
            .collect();
        let mut walk = Lowering::default();
        match self.lower_type(&def.target(), &params, &mut walk) {
            Ok(target) => {
                self.builder.set_type_def(index, target);
                if walk.pending {
                    entry.state = RuntimeState::Pending;
                    self.rt_defs.insert(def.id().clone(), entry);
                }
            }
            // An alias of a lambda specialized at each call is still
            // that lambda. Its table fallback, Any, would let every
            // value pass a test against the alias.
            Err(Unavailable::PerCallLambda) if matches!(def.kind, DefKind::Alias) => {
                entry.state = RuntimeState::PerCallLambda;
                self.rt_defs.insert(def.id().clone(), entry);
            }
            Err(_) => {}
        }
        entry
    }

    fn reserve_runtime_def(&mut self, def: &Arc<crate::ty::TypeDef>) -> u32 {
        let kind = match &def.kind {
            // A trait is the union of the types its `impl`s are for.
            DefKind::Alias | DefKind::Trait => TypeDefKind::Alias,
            DefKind::Distinct => {
                TypeDefKind::Distinct(NamedTy::new(def.clone(), Vec::new()).mark().id().clone())
            }
            DefKind::Enum { .. } => TypeDefKind::Enum(def.mark_number()),
            DefKind::Extern => {
                TypeDefKind::Extern(NamedTy::new(def.clone(), Vec::new()).mark().id().clone())
            }
            DefKind::Member { family, .. } => {
                let family_index = self.rt_def(family);
                TypeDefKind::Member {
                    mark: def.member_mark(family),
                    family: family_index,
                }
            }
        };
        self.builder.add_type_def(TypeDef {
            sealed: self.sealed.get(def.id()).is_some(),
            name: self.runtime_type_name(def),
            kind,
            target: RtType::Any,
        })
    }

    /// A name that names a type, used as a value, at `span`.
    pub(crate) fn type_name_value(
        &mut self,
        binding: &TypeBinding,
        name: &str,
        span: Span,
    ) -> Typed {
        // A generic type named before a dot, without its arguments: a call
        // through it finds them from the value it is called on.
        if self.open_type_ok.take() == Some(span.range) {
            let open = match binding {
                TypeBinding::List => {
                    let var = Arc::new(crate::ty::TypeVar::new(
                        DeclId::At(span, crate::ty::Role::Param),
                        "T".into(),
                    ));
                    Some((Ty::List(Arc::new(Ty::Var(var.clone()))), vec![var]))
                }
                TypeBinding::Decl(def) if !def.params.is_empty() => {
                    let args = def.params.iter().map(|param| Ty::Var(param.clone()));
                    let generic = Ty::Named(Arc::new(NamedTy::new(def.clone(), args.collect())));
                    Some((generic, def.params.clone()))
                }
                _ => None,
            };
            if let Some((generic, params)) = open {
                let map: HashMap<DeclId, Ty> = params
                    .iter()
                    .map(|param| (param.id().clone(), param.bound()))
                    .collect();
                let typed = self.type_value(&generic.substitute(&map), span);
                self.open_types.insert(span, (generic, params));
                return typed;
            }
        }
        match binding {
            TypeBinding::Plain(ty) => self.type_value(&ty.clone(), span),
            TypeBinding::StaticParameter => {
                self.static_parameter_used(name, span);
                Typed::ERROR
            }
            TypeBinding::Type => self.type_value(&Ty::Type(Arc::new(Ty::Any)), span),
            TypeBinding::Thunk => {
                self.thunk_needs_result(span);
                Typed::ERROR
            }
            TypeBinding::List => {
                self.report(
                    Diagnostic::error("`List` needs the type of its items", span).with_suggestion(
                        "for a list of anything, write `List<Any>`",
                        span,
                        "List<Any>",
                    ),
                );
                Typed::ERROR
            }
            TypeBinding::Decl(def) if !def.params.is_empty() => {
                self.report(Diagnostic::error(
                    format!(
                        "`{}` needs {} to be a type",
                        shown_name(name),
                        if def.params.len() == 1 {
                            "a type".to_owned()
                        } else {
                            format!("{} types", def.params.len())
                        }
                    ),
                    span,
                ));
                Typed::ERROR
            }
            TypeBinding::Decl(def) => {
                let ty = Ty::Named(Arc::new(NamedTy::new(def.clone(), Vec::new())));
                self.type_value(&ty, span)
            }
        }
    }

    /// `typeof e`: the type of `e`, as a value.
    pub(crate) fn typeof_expr(&mut self, expr: &gcsl2_syntax::ast::TypeofExpr) -> Typed {
        let span = self.span(expr.syntax());
        let Some(operand) = expr.operand() else {
            return Typed::ERROR;
        };
        match self.typeof_operand(&operand) {
            Some(ty) => self.type_value(&ty, span),
            None => Typed::ERROR,
        }
    }

    /// Both forms of `typeof` check the operand without executing its
    /// steps or adding its errors to those of the surrounding code.
    pub(crate) fn typeof_operand(&mut self, operand: &Expr) -> Option<Ty> {
        let ty = if !self.traits_ready && !self.trials.active() {
            self.declaration_operand(operand)
        } else {
            self.unevaluated_type(operand)
        };
        (ty != Ty::Error).then_some(ty)
    }

    /// A declaration's operand can reach a function before its body is
    /// checked separately. A separate answer starts with an empty builder,
    /// so it cannot reuse a body built here. Keep only the inferred type,
    /// diagnostics and source facts.
    fn declaration_operand(&mut self, operand: &Expr) -> Ty {
        let reported = self.diagnostics.len();
        let changed = std::mem::take(&mut self.changed_defs);
        let excused = std::mem::take(&mut self.excused);
        let next_call = self.next_call;
        let types = self.rt_decls.len();
        let coercions = self.conversion_types.len();
        let operations = self.operations.len();
        let trial = self.checkpoint();
        let ty = self.unevaluated_type(operand);
        let reports: Vec<_> = self.diagnostics.drain_reports(reported).collect();
        self.restore(trial);
        self.changed_defs = changed;
        self.excused = excused;
        self.next_call = next_call;
        // The operand may have reached a whole unit with unresolved
        // types. Its runtime tables are provisional, too.
        for def in self.rt_decls.drain(types..) {
            self.rt_defs.forget(def.id());
        }
        self.conversion_types.truncate(coercions);
        self.operations.truncate(operations);
        self.builder
            .restore_declaration_tables(types, coercions, operations);
        for report in reports {
            self.diagnostics
                .record(report.diagnostic, self.checking_definition(), report.once);
        }
        ty
    }

    fn unevaluated_type(&mut self, operand: &Expr) -> Ty {
        self.begin_errors();
        let previous = self
            .callables
            .last_mut()
            .map(|callable| std::mem::replace(&mut callable.unevaluated, true));
        let (typed, _) = self.unevaluated(|this| this.branch(&[], |this| this.expr(operand)).value);
        if let Some(previous) = previous {
            self.callables
                .last_mut()
                .expect("checking an operand preserves its caller")
                .unevaluated = previous;
        }
        self.end_errors();
        typed.ty
    }

    /// `A | B`, the union of two types as values, at `span`.
    pub(crate) fn type_union(
        &mut self,
        left: &crate::expr::Operand,
        right: &crate::expr::Operand,
        span: Span,
    ) -> Option<Typed> {
        // Two types known before the program runs make one.
        if let (Ty::Exact(a), Ty::Exact(b)) = (&left.ty, &right.ty) {
            let union = Ty::written_union([(**a).clone(), (**b).clone()]);
            return Some(self.type_value(&union, span));
        }
        let bounds = [
            Self::dynamic_bound(&left.ty)?,
            Self::dynamic_bound(&right.ty)?,
        ];
        let ty = Ty::Type(Arc::new(Ty::union(bounds)));
        let node = self.add(NodeKind::TypeUnion(left.node, right.node), span);
        Some(Typed::new(node, ty))
    }

    /// The types the value of `name` can be, if it is a variable holding a
    /// type that is not known before the program runs: the union of what
    /// they fit inside.
    pub(crate) fn dynamic_type(&self, name: &gcsl2_syntax::ast::NameRef) -> Option<Ty> {
        let text = name.text()?;
        let (id, _) = self.scopes.lookup(&text)?;
        if self.scopes.bindings[id.0].ty_binding.is_some() {
            return None;
        }
        let ty = self.narrowed(id);
        if matches!(ty, Ty::Exact(_)) {
            return None;
        }
        Self::dynamic_bound(&ty)
    }

    /// Reports, if a test against a type held in a variable, which fits
    /// inside `bound`, cannot be decided for every value of type
    /// `scrutinee`: if it can hold a callable type, whose parameters' types
    /// a test cannot tell, or a type parameter. Returns whether it did.
    pub(crate) fn report_untestable(&mut self, scrutinee: &Ty, bound: &Ty, span: Span) -> bool {
        // The binding can hold a more specific callable than its bound.
        // Keep this restriction distinct from an exact written pattern.
        let callable =
            bound.test_members().iter().any(
                |member| matches!(member, Ty::Function(function) if !function.decided_by_shape()),
            ) && scrutinee.test_members().iter().any(|member| {
                matches!(
                    member,
                    Ty::Callable | Ty::Function(_) | Ty::Lambda(_) | Ty::Any
                )
            });
        if callable || Self::undecidable_callable_test(scrutinee, bound) {
            self.report_callable_test(span);
            return true;
        }
        false
    }

    pub(crate) fn report_callable_test(&mut self, span: Span) {
        self.report(
            Diagnostic::error(
                "whether a value is of this type cannot always be decided while the program runs",
                span,
            )
            .with_note(
                "the type can be a callable type, and the value can be a callable, whose parameters' types a test cannot tell",
            )
            .with_help("narrow the value to what is not a callable first"),
        );
    }

    /// The type a value of type `ty`, a type held in a variable, can be:
    /// the union of the types it fits inside, if every value of it is a
    /// type.
    pub(crate) fn dynamic_bound(ty: &Ty) -> Option<Ty> {
        // Inferred bounds simplify repeated alternatives. Keep the first
        // expansion of each alias instead of materializing every path.
        let members = ty.test_members();
        if members.is_empty() {
            return None;
        }
        let bounds: Option<Vec<Ty>> = members
            .iter()
            .map(|member| match member {
                Ty::Type(inner) | Ty::Exact(inner) => Some((**inner).clone()),
                _ => None,
            })
            .collect();
        Some(Ty::union(bounds?))
    }
}
