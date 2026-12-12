//! Properties: `property timeout(seconds: Int)`, and `#[timeout(30)]` put
//! on a declaration.
//!
//! A property's declaration is a definition, of [`DefForm::Property`],
//! declared, imported, exported and made private as a function is, and
//! checked as one whose body gives its parameters as an object: `property
//! timeout(seconds: Int)` is checked as `fn timeout(seconds: Int) {
//! { seconds = seconds } }` would be. It cannot take type parameters.
//!
//! Read by its name, it is not that function but the property itself, a
//! value of `Property<P>`: a `Value::Extern` the checker makes, marked as
//! the prelude's `Property` is, whose identity is the property's key,
//! `module:name`. `P` is what reading the property from a declaration
//! gives: the object its body gives, or `none` where it is not given, as
//! `{ seconds: Int }?`; for one declared `repeated`, a list of them. See
//! `docs/design/kinds.md`.

use std::collections::HashMap;
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::ir::{DefinitionProperties, ListNode, ListSource, NodeId, NodeKind};
use gcsl2_runtime::{ExternValue, PropertyData, Value};
use gcsl2_syntax::SyntaxKind;
use gcsl2_syntax::ast::{
    Arg, BlockExpr, Expr, FnDef, ListItem, Pattern, PrefixOp, PropertyUse, Stmt, StringPart,
    TypeParamList,
};
use gcsl2_syntax::literal::{Number, parse_number};
use gcsl2_syntax::name;
use gcsl2_syntax::string::{Cooked, Piece, cook};

use crate::block::BindingId;
use crate::function::{DefForm, DefId, Given, StateArg};
use crate::module::Imported;
use crate::ty::{FnTy, NamedTy, ObjectTy};
use crate::{Checker, SlotAt, Ty, Typed};

/// Constants can cross between independently checked fragments. Keep
/// their types here, not runtime type or conversion table indices, which
/// only have meaning in the fragment that allocated them.
pub(crate) type Constant = Arc<ConstantValue>;
pub(crate) type Defaults = Arc<Vec<Option<Constant>>>;

#[derive(Debug)]
pub(crate) enum ConstantValue {
    Literal(Value),
    Type(Arc<Ty>),
    List(Vec<Constant>),
    Object(Vec<(Arc<str>, Constant)>),
    Mark(Arc<NamedTy>, Constant),
    Convert(Constant, Ty),
}

/// Names inside an object literal hide those around it. A property's
/// earlier parameters also hide outer names but have no constant value.
type Locals = Vec<(Arc<str>, Option<Constant>)>;

/// Share each named constant's slot within a property body. The arguments
/// and defaults keep the shared constants alive throughout lowering.
type Lowered = HashMap<*const ConstantValue, (SlotAt, Ty)>;

/// Where an argument of a property is not a constant, and what is there.
pub(crate) struct NotConstant {
    pub(crate) at: Span,
    pub(crate) what: &'static str,
}

/// A property put on a declaration, checked: `#[timeout(30)]`.
pub(crate) struct PutProperty {
    /// The property's declaration.
    pub(crate) def: DefId,
    /// What each of its parameters is given, in order, a constant's value;
    /// `None` for one left to its default.
    pub(crate) args: Vec<Option<Constant>>,
    /// Where it is put.
    pub(crate) span: Span,
}

impl Checker<'_> {
    /// Reports `params`, a property's type parameters, which it cannot
    /// have.
    pub(crate) fn property_type_params(&mut self, params: &TypeParamList) {
        self.report(
            Diagnostic::error(
                "a property takes no type parameters",
                self.span(params.syntax()),
            )
            .with_note("what it holds is the object of its parameters, whose types are written"),
        );
    }

    /// The value of a property's body, being checked: the object of its
    /// parameters, as their bindings in it hold them.
    pub(crate) fn property_body(&mut self, span: Span) -> Typed {
        let callable = self
            .callables
            .last()
            .expect("a property's body is being checked");
        let id = callable.def_id.expect("a property is a declaration");
        let mut params = self.scopes.scopes[callable.scope].params.clone();
        // A callable parameter's state is a second, hidden binding with
        // the same index. Only the declared parameter names a field.
        params.dedup_by_key(|(_, index)| *index);
        let mut names = HashMap::new();
        if let Some(list) = self.def_syntax(id).params() {
            for param in list.params() {
                let Some(Pattern::Name(name)) = param.pattern() else {
                    self.report(
                        Diagnostic::error(
                            "a property's parameter needs a name",
                            self.span(param.syntax()),
                        )
                        .with_note("its name is the field of the object the property gives"),
                    );
                    return Typed::ERROR;
                };
                let Some(name_text) = name.text() else {
                    return Typed::ERROR;
                };
                let at = self.span(name.syntax());
                if let Some(first) = names.insert(name_text.clone(), at) {
                    self.report(self.declared_twice("the parameter", &name_text, at, first));
                    return Typed::ERROR;
                }
            }
        }
        let mut fields: Vec<(Arc<str>, Ty)> = Vec::with_capacity(params.len());
        let mut slots: Vec<Option<SlotAt>> = Vec::with_capacity(params.len());
        for (binding, _) in params {
            let info = &mut self.scopes.bindings[binding.0];
            info.read = true;
            fields.push((info.name.clone(), info.current.ty.clone()));
            slots.push(info.current.slot);
        }
        let ty = Ty::Object(Arc::new(ObjectTy::new(fields.clone())));
        let Some(slots) = slots.into_iter().collect::<Option<Vec<_>>>() else {
            return Typed { node: None, ty };
        };
        let named: Vec<(&str, SlotAt)> = fields
            .iter()
            .zip(slots)
            .map(|((name, _), slot)| (&**name, slot))
            .collect();
        let node = self.object_of(&named, span);
        Typed::new(node, ty)
    }

    /// The type of the value definition `id`'s name gives, its type being
    /// `ty`: a function's, or, for a property, `Property<P>`.
    pub(crate) fn def_value_ty(&self, id: DefId, ty: &Arc<FnTy>) -> Ty {
        if self.defs[id.0].form != DefForm::Property {
            return Ty::Function(ty.clone());
        }
        self.property_ty(id, ty)
    }

    /// `Property<P>` for property `id`, whose body's type is `ty`.
    fn property_ty(&self, id: DefId, ty: &FnTy) -> Ty {
        let Some(def) = self.prelude.property.clone() else {
            return Ty::Error;
        };
        let read = if self.property_repeated(id) {
            Ty::List(Arc::new(ty.result.clone()))
        } else {
            Ty::union([ty.result.clone(), Ty::None])
        };
        Ty::Named(Arc::new(NamedTy::new(def, vec![read])))
    }

    /// Whether property `id` is declared `repeated`, so that it can be put
    /// on a declaration more than once.
    pub(crate) fn property_repeated(&self, id: DefId) -> bool {
        self.def_syntax(id)
            .as_property()
            .is_some_and(|decl| decl.repeated_token().is_some())
    }

    /// Property `id`'s key: the name of the module that declares it, then
    /// its own, as `lib:timeout`; its name alone where no module does, as
    /// in a program of one file.
    pub(crate) fn property_key(&self, id: DefId) -> Arc<str> {
        let name = self.def_name(id);
        let module = self
            .modules
            .unit_of(self.defs[id.0].file())
            .and_then(|unit| self.modules.module_name(unit));
        match module {
            Some(module) => format!("{module}:{name}").into(),
            None => name,
        }
    }

    /// Property `id`, whose body's type is `ty`, read at `span`: the
    /// property itself, a value of `Property<P>`.
    pub(crate) fn property_value(&mut self, id: DefId, ty: &Arc<FnTy>, span: Span) -> Typed {
        let ty = self.property_ty(id, ty);
        let Ty::Named(named) = &ty else {
            return Typed::ERROR;
        };
        let mark = self.runtime_mark(named);
        let data = Arc::new(PropertyData::declaration(
            self.property_key(id),
            self.property_repeated(id),
            self.scopes.bindings[self.defs[id.0].binding().0].name_span,
        ));
        let value = Value::Extern(ExternValue::new_checked_elsewhere(mark, data));
        let node = self.add(NodeKind::Const(value), span);
        Typed::new(node, ty)
    }

    /// The record of `put`, the properties put on a definition at `span`,
    /// checked: their keys, and a body of their values, built beside the
    /// definition's, which reads nothing around it, so that it is computed
    /// without running the program. `None` if none are put on it.
    pub(crate) fn property_record(
        &mut self,
        put: &[PutProperty],
        span: Span,
    ) -> Option<Arc<DefinitionProperties>> {
        if put.is_empty() {
            return None;
        }
        // Each property once, where it is first put; a repeated one's
        // values in the order they are written.
        let mut groups: Vec<(DefId, Vec<&PutProperty>)> = Vec::new();
        for property in put {
            match groups.iter_mut().find(|(def, _)| *def == property.def) {
                Some((_, uses)) => uses.push(property),
                None => groups.push((property.def, vec![property])),
            }
        }
        let body = self.builder.begin_body(0);
        let mut lowered = Lowered::new();
        let mut keys = Vec::with_capacity(groups.len());
        let mut declarations = Vec::with_capacity(groups.len());
        let mut items = Vec::with_capacity(groups.len());
        let mut ok = true;
        for (def, uses) in groups {
            let Some((_, ty)) = self.ensure_checked(def, None) else {
                ok = false;
                continue;
            };
            let repeated = self.property_repeated(def);
            let objects: Option<Vec<SlotAt>> = uses
                .iter()
                .map(|property| self.property_object(def, &ty, property, &mut lowered))
                .collect();
            let Some(objects) = objects else {
                ok = false;
                continue;
            };
            let value = if repeated {
                let list = self.list_of(&objects, span);
                self.slot(list)
            } else {
                objects[0]
            };
            keys.push((self.property_key(def), repeated));
            declarations.push(self.scopes.bindings[self.defs[def.0].binding().0].name_span);
            items.push(value);
        }
        let entry = self.list_of(&items, span);
        self.builder.set_entry(body, entry);
        self.builder.end_body();
        ok.then(|| {
            Arc::new(DefinitionProperties {
                keys: keys.into(),
                declarations: declarations.into(),
                values: body,
            })
        })
    }

    /// The object of `property`'s arguments, a use of property `def` of
    /// type `ty`, each a constant converted to its parameter's type, with
    /// the defaults of those not given; in the body being built.
    fn property_object(
        &mut self,
        def: DefId,
        ty: &FnTy,
        property: &PutProperty,
        lowered: &mut Lowered,
    ) -> Option<SlotAt> {
        let span = property.span;
        let defaults = self
            .property_defaults
            .get(&def)
            .cloned()
            .unwrap_or_default();
        let mut fields: Vec<(Arc<str>, SlotAt)> = Vec::with_capacity(ty.params.len());
        for (index, param) in ty.params.iter().enumerate() {
            let value = property
                .args
                .get(index)
                .and_then(Option::as_ref)
                .or_else(|| defaults.get(index).and_then(Option::as_ref));
            let name = param.name.clone()?;
            // A rest parameter left empty is given an empty list.
            let Some(value) = value else {
                if !param.rest {
                    return None;
                }
                let node = self.list_of(&[], span);
                fields.push((name, self.slot(node)));
                continue;
            };
            let target = if param.rest {
                Ty::List(Arc::new(param.ty.clone()))
            } else {
                param.ty.clone()
            };
            let (slot, source) = self.lower_constant(value, span, lowered)?;
            let node = self.constant_as(slot, &source, &target, span);
            fields.push((name, self.slot(node)));
        }
        let named: Vec<(&str, SlotAt)> =
            fields.iter().map(|(name, slot)| (&**name, *slot)).collect();
        let object = self.object_of(&named, span);
        Some(self.slot(object))
    }

    /// Convert a checked constant by the same plan as a written binding.
    fn constant_as(&mut self, slot: SlotAt, source: &Ty, target: &Ty, span: Span) -> NodeId {
        let node = self.load(slot, span);
        match self.coercion(source, target, true) {
            Some(plan) => self.add(NodeKind::Coerce(node, Arc::new(plan)), span),
            None => node,
        }
    }

    /// Emit only constants the host can actually read. In particular a
    /// type nested in an object gets its own node, so linking the fragment
    /// renumbers it just as it does a type in ordinary code.
    fn lower_constant(
        &mut self,
        value: &Constant,
        span: Span,
        lowered: &mut Lowered,
    ) -> Option<(SlotAt, Ty)> {
        // A chain of bindings has no syntactic nesting limit. Visit each
        // value after its inputs, without recursing through that chain.
        let mut pending = vec![(value, false)];
        while let Some((next, ready)) = pending.pop() {
            let key = Arc::as_ptr(next);
            if lowered.contains_key(&key) {
                continue;
            }
            if !ready && !matches!(&**next, ConstantValue::Type(_) | ConstantValue::Literal(_)) {
                pending.push((next, true));
                match &**next {
                    ConstantValue::List(items) => {
                        pending.extend(items.iter().rev().map(|item| (item, false)));
                    }
                    ConstantValue::Object(fields) => {
                        pending.extend(fields.iter().rev().map(|(_, item)| (item, false)));
                    }
                    ConstantValue::Mark(_, item) | ConstantValue::Convert(item, _) => {
                        pending.push((item, false));
                    }
                    ConstantValue::Type(_) | ConstantValue::Literal(_) => {}
                }
                continue;
            }
            let made = self.lower_ready(next, span, lowered)?;
            lowered.insert(key, made);
        }
        lowered.get(&Arc::as_ptr(value)).cloned()
    }

    fn lower_ready(
        &mut self,
        value: &ConstantValue,
        span: Span,
        lowered: &Lowered,
    ) -> Option<(SlotAt, Ty)> {
        let input = |item: &Constant| lowered[&Arc::as_ptr(item)].clone();
        let (node, ty) = match value {
            ConstantValue::Literal(literal) => {
                let ty = match literal {
                    Value::Int(n) => Ty::Literal(crate::Literal::Int(n.clone())),
                    Value::Float(_) => Ty::Float,
                    Value::String(s) => Ty::Literal(crate::Literal::String(s.clone())),
                    Value::Bool(b) => Ty::Literal(crate::Literal::Bool(*b)),
                    Value::None => Ty::None,
                    Value::Bytes(_) => Ty::Bytes,
                    _ => return None,
                };
                (self.add(NodeKind::Const(literal.clone()), span), ty)
            }
            ConstantValue::Type(ty) => {
                let typed = self.type_value(ty, span);
                (typed.node?, typed.ty)
            }
            ConstantValue::List(items) => {
                let mut slots = Vec::with_capacity(items.len());
                let mut types = Vec::with_capacity(items.len());
                for item in items {
                    let (slot, ty) = input(item);
                    slots.push(slot);
                    types.push(ty);
                }
                (self.list_of(&slots, span), Ty::Tuple(types.into()))
            }
            ConstantValue::Object(fields) => {
                let mut slots = Vec::with_capacity(fields.len());
                let mut types = Vec::with_capacity(fields.len());
                for (name, item) in fields {
                    let (slot, ty) = input(item);
                    slots.push((&**name, slot));
                    types.push((name.clone(), ty));
                }
                (
                    self.object_of(&slots, span),
                    Ty::Object(Arc::new(ObjectTy::new(types))),
                )
            }
            ConstantValue::Mark(named, value) => {
                let (slot, source) = input(value);
                let node = self.constant_as(slot, &source, named.payload(), span);
                let mark = self.runtime_mark(named);
                (
                    self.add(NodeKind::Mark(node, Arc::new(mark)), span),
                    Ty::Named(named.clone()),
                )
            }
            ConstantValue::Convert(value, target) => {
                let (slot, source) = input(value);
                (
                    self.constant_as(slot, &source, target, span),
                    target.clone(),
                )
            }
        };
        Some((self.slot(node), ty))
    }

    /// A list of the values in `items`, slots of the body being built.
    fn list_of(&mut self, items: &[SlotAt], span: Span) -> NodeId {
        let items = items
            .iter()
            .map(|slot| ListSource::Slot(self.slot_ref(*slot)))
            .collect();
        self.add(
            NodeKind::List(ListNode {
                spreads: Vec::new(),
                items,
            }),
            span,
        )
    }

    /// The value of each of the parameters' defaults of `syntax`, a
    /// property's declaration, checked here, where it is declared: each
    /// must be a constant, so that what a property put without it holds is
    /// known without running the program.
    pub(crate) fn property_defaults(&mut self, syntax: &FnDef) -> Defaults {
        let params: Vec<_> = syntax
            .params()
            .map(|list| list.params().collect())
            .unwrap_or_default();
        let mut defaults = Vec::with_capacity(params.len());
        let mut locals = Locals::new();
        for param in params {
            let before = locals.len();
            let errors = self.diagnostics.error_count();
            match param
                .default()
                .map(|default| self.constant_in(&default, &mut locals))
            {
                Some(Ok(value)) => defaults.push(Some(value)),
                None => defaults.push(None),
                Some(Err(not)) => {
                    if self.diagnostics.error_count() == errors {
                        self.not_a_constant(&not, "a property's default");
                    }
                    defaults.push(None);
                }
            }
            // A rejected default may have stopped partway through an object.
            locals.truncate(before);
            if let Some(Pattern::Name(name)) = param.pattern()
                && let Some(text) = name.text()
            {
                locals.push((text.into(), None));
            }
        }
        Arc::new(defaults)
    }

    /// Reports `not`, where `what`, which must be a constant, is not one.
    fn not_a_constant(&mut self, not: &NotConstant, what: &str) {
        self.report(
            Diagnostic::error(format!("{what} must be a constant, not {}", not.what), not.at)
                .with_note("a property is read without running the program, so what it is given is a literal, a type or a member, a list or an object of those, or a name of a binding whose value is one")
                .with_help("give the value itself, or a name of a binding not declared `mut` whose value is a constant"),
        );
    }

    /// Checks the properties put on a declaration, `uses`, where it is
    /// declared: each its declared property's, given constants as a call
    /// of it would be checked, and given once unless it is `repeated`.
    /// Returns those that are right.
    pub(crate) fn check_properties(
        &mut self,
        uses: impl IntoIterator<Item = PropertyUse>,
    ) -> Vec<PutProperty> {
        let mut put: Vec<PutProperty> = Vec::new();
        for property in uses {
            let span = self.span(property.syntax());
            let Some(checked) = self.check_property(&property, span) else {
                continue;
            };
            if let Some(first) = put.iter().find(|other| other.def == checked.def)
                && !self.property_repeated(checked.def)
            {
                let name = self.def_name(checked.def);
                self.report(
                    Diagnostic::error(
                        format!(
                            "`#[{}]` is put on this declaration twice",
                            name::display(&name)
                        ),
                        span,
                    )
                    .with_label(first.span, "first put here")
                    .with_note(
                        "a property is put on a declaration once, unless it is declared `repeated`",
                    ),
                );
                continue;
            }
            put.push(checked);
        }
        put
    }

    /// Checks `property`, put on a declaration at `span`.
    fn check_property(&mut self, property: &PropertyUse, span: Span) -> Option<PutProperty> {
        let named = property.property()?;
        let id = self.property_named(&named)?;
        let (_, ty) = self.ensure_checked(id, Some(span))?;
        let name = self.def_name(id);
        let shown = name::display(&name);
        let Some(list) = property.args() else {
            // `#[slow]`: what every parameter takes is its default.
            if ty.params.iter().any(|param| !param.default && !param.rest) {
                self.report(
                    Diagnostic::error(
                        format!(
                            "`#[{shown}]` is written without arguments, but `{shown}` takes some"
                        ),
                        span,
                    )
                    .with_note(format!("it is `property {shown}{}`", params_shown(&ty)))
                    .with_help(format!("give them, as in `#[{shown}(…)]`")),
                );
                return None;
            }
            return Some(PutProperty {
                def: id,
                args: vec![None; ty.params.len()],
                span,
            });
        };
        let args: Vec<Arg> = list.args().collect();
        // Checked as a call of it is, on trial: nothing of the check is
        // kept but what it reports, since the arguments' values are
        // constants, worked out apart, after it, so that what they find
        // through imports is kept.
        let reported = self.diagnostics.len();
        let checkpoint = self.checkpoint();
        let mut spreads = self.spreads(&args);
        let matched = self.match_args(
            &ty.params,
            crate::function::ArgumentTarget::Property(&shown, &ty),
            &args,
            None,
            &spreads,
            span,
        );
        if self.recorder.is_some() {
            self.note_property_site(&named, &list, &ty, &matched, span);
        }
        let matched = matched.given();
        let mut ok = matched.is_some();
        let mut given_args = Vec::with_capacity(ty.params.len());
        for (param, given) in ty.params.iter().zip(matched.into_iter().flatten()) {
            given_args.push(given.clone());
            let mut state = StateArg::Unchanged;
            let (_, fine, _) = self.give(param, given, &mut spreads, false, &mut state);
            ok &= fine;
        }
        let reported: Vec<_> = self.diagnostics.drain_reports(reported).collect();
        self.restore(checkpoint);
        for report in reported {
            self.diagnostics
                .record(report.diagnostic, self.checking_definition(), report.once);
        }
        let mut values = Vec::with_capacity(given_args.len());
        for (given, param) in given_args.iter().zip(&ty.params) {
            let errors = self.diagnostics.error_count();
            let value = match given {
                Given::Nothing => Ok(None),
                Given::Rest(items) if items.is_empty() => Ok(None),
                Given::One(_) | Given::Rest(_) if matches!(&param.ty, Ty::Function(ty) if ty.thunk) =>
                {
                    // Ordinary calls can wrap an expression as a thunk.
                    // The resulting callable isn't a constant.
                    Err(NotConstant {
                        at: span,
                        what: "a wrapped argument",
                    })
                }
                Given::One(arg) => self.arg_constant(arg).map(Some),
                Given::Rest(rest) => rest
                    .iter()
                    .map(|arg| self.arg_constant(arg))
                    .collect::<Result<Vec<_>, _>>()
                    .map(|items| Some(Arc::new(ConstantValue::List(items)))),
                Given::Block(_) => unreachable!("a property is given no block"),
            };
            match value {
                Ok(value) => values.push(value),
                Err(not) => {
                    if self.diagnostics.error_count() == errors {
                        self.not_a_constant(&not, "a property's argument");
                    }
                    ok = false;
                }
            }
        }
        ok.then_some(PutProperty {
            def: id,
            args: values,
            span,
        })
    }

    /// The value of `arg`, a property's argument, if it is a constant.
    fn arg_constant(&mut self, arg: &Arg) -> Result<Constant, NotConstant> {
        let expr = match arg {
            Arg::Positional(expr) => Some(expr.clone()),
            Arg::Named(named) => named.value(),
            Arg::Spread(spread) => {
                return Err(NotConstant {
                    at: self.span(spread.syntax()),
                    what: "a spread",
                });
            }
        };
        match expr {
            Some(expr) => self.constant(&expr),
            None => Err(NotConstant {
                at: self.span(arg.syntax()),
                what: "nothing",
            }),
        }
    }

    /// The property `named` names, by its name or read from a directory an
    /// import bound, as in `#[jig.timeout(30)]`. `None`, having reported
    /// it, if it names none.
    fn property_named(&mut self, named: &Expr) -> Option<DefId> {
        let span = self.span(named.syntax());
        let found = self.named_binding(named);
        let Some(id) = found else {
            // What a name of nothing, or of a field of a value, is reported
            // as where it is read.
            let reported = self.diagnostics.len();
            let checkpoint = self.checkpoint();
            self.expr(named);
            let reported: Vec<_> = self.diagnostics.drain_reports(reported).collect();
            self.restore(checkpoint);
            if reported.is_empty() {
                self.report(
                    Diagnostic::error("this does not name a property", span)
                        .with_note("a property is named as it is declared, as in `#[timeout(30)]`, or read from a directory an import bound, as in `#[jig.timeout(30)]`"),
                );
            }
            for report in reported {
                self.diagnostics
                    .record(report.diagnostic, self.checking_definition(), report.once);
            }
            return None;
        };
        self.scopes.bindings[id.0].read = true;
        let id = self.imported_binding(id)?;
        let def = self.scopes.bindings[id.0]
            .def
            .filter(|def| self.defs[def.0].form == DefForm::Property);
        if def.is_none() {
            let shown = name::display(&self.scopes.bindings[id.0].name);
            self.report(
                Diagnostic::error(format!("`{shown}` is not a property"), span)
                    .with_label(
                        self.scopes.bindings[id.0].name_span,
                        format!("`{shown}` is declared here"),
                    )
                    .with_note("a property is declared as `property timeout(seconds: Int)`"),
            );
        }
        def
    }

    /// The binding `named` names, by its name or read from a directory an
    /// import bound, as in `jig.limit`; noted as read there, for tools.
    fn named_binding(&mut self, named: &Expr) -> Option<BindingId> {
        let (id, at) = match named {
            Expr::Name(name) => {
                let text = name.text()?;
                let id = match self.constant_horizon {
                    Some(before) => self.scopes.lookup_before(&text, before)?,
                    None => self.lookup(&text)?.0,
                };
                (id, self.span(name.syntax()))
            }
            Expr::Field(field) => {
                let object = field.object()?;
                let unit = self.imported_unit(&object)?;
                self.note_receiver(&object, &Ty::Error, false);
                let name = field.field()?;
                let id = self.unit_binding(unit, &name.text()?, true)?;
                (id, self.span(name.syntax()))
            }
            _ => return None,
        };
        self.note_occurrence(at, id, crate::facts::Access::Read);
        Some(id)
    }

    /// The binding `id` stands for: the one it imports, if an import made
    /// it, through every import between.
    fn imported_binding(&mut self, id: BindingId) -> Option<BindingId> {
        match self.imported.get(&id).cloned() {
            Some(Imported::Name(unit, name)) => {
                Some(self.unit_binding(unit, &name, true).unwrap_or(id))
            }
            Some(Imported::Nothing(path)) => {
                self.missing_import(path);
                None
            }
            _ => Some(id),
        }
    }

    /// Checks the properties put on `statement`, which is not a definition,
    /// whose own are checked where it is: on a binding, a type or an
    /// `impl`, where nothing yet keeps them, and on a trait's members.
    /// Anything else takes none. A member written with its kind is not
    /// built.
    pub(crate) fn statement_properties(&mut self, statement: &Stmt) {
        match statement {
            Stmt::FnDef(_) | Stmt::KindDef(_) | Stmt::KindedDef(_) | Stmt::Property(_) => {}
            Stmt::Binding(_) | Stmt::TypeDecl(_) | Stmt::Impl(_) => {
                self.check_properties(statement.properties());
            }
            Stmt::Expr(_)
            | Stmt::Defer(_)
            | Stmt::Assignment(_)
            | Stmt::Spread(_)
            | Stmt::Import(_) => {
                for property in statement.properties() {
                    let span = self.span(property.syntax());
                    self.report(
                        Diagnostic::error("a property is put on a declaration, not on a statement", span)
                            .with_note("a definition, a binding, a type, an `impl` or a member of a trait takes properties; a statement and an import do not"),
                    );
                }
            }
        }
        if !matches!(statement, Stmt::TypeDecl(_) | Stmt::Impl(_)) {
            return;
        }
        // The members of a trait or an `impl` declared here, not of one
        // declared in a body inside, which its own block reports. A method
        // of an `impl` is a definition, checked where it is.
        let node = statement.syntax().clone();
        let lists: Vec<_> = node
            .descendants()
            .filter(|list| list.kind() == SyntaxKind::MemberList)
            .filter(|list| {
                !list
                    .ancestors()
                    .take_while(|ancestor| *ancestor != node)
                    .any(|ancestor| ancestor.kind() == SyntaxKind::BlockExpr)
            })
            .collect();
        let in_trait = matches!(statement, Stmt::TypeDecl(_));
        for member in lists.iter().flat_map(|list| list.children()) {
            if member.kind() == SyntaxKind::KindedDef {
                self.not_built(&member, "members written with a kind");
            } else if in_trait {
                self.check_properties(gcsl2_syntax::ast::properties(&member));
            }
        }
    }

    /// Whether a binding declared here keeps its value if it is a
    /// constant: one at a unit's top level, which an import can read from
    /// another unit, where what its value names means something else. One
    /// in a block is named only from inside the block, where its value is
    /// worked out when an argument names it: see
    /// [`binding_value`](Self::binding_value). So the fields of the objects
    /// written in functions, most bindings, keep nothing.
    pub(crate) fn may_name_constant(&self) -> bool {
        self.unit_at(self.scopes.scopes.len() - 1).is_some() && self.modules.has_properties()
    }

    /// The value of a binding whose value, written as `expr`, has just
    /// been checked here and made as `node`, if it is a constant: so that
    /// a property's argument can name it, wherever it is.
    pub(crate) fn binding_constant(
        &mut self,
        expr: &Expr,
        node: NodeId,
        ty: &Ty,
        written: bool,
    ) -> Option<Constant> {
        // A literal, a type or a member: the constant it was made as.
        if let NodeKind::Const(value) = self.builder.kind(node) {
            return match value {
                // An annotation can hide the exact type the value names.
                Value::Type(_) if !matches!(ty, Ty::Exact(_)) => self.constant_leaf(expr),
                _ => Self::constant_node(value, ty),
            };
        }
        // Most values are not constants, and are seen not to be at once: a
        // field read is one only if it reads a directory's name.
        let candidate = match expr {
            Expr::Literal(_)
            | Expr::String(_)
            | Expr::Prefix(_)
            | Expr::Paren(_)
            | Expr::List(_)
            | Expr::Block(_)
            | Expr::Name(_)
            | Expr::Construct(_) => true,
            Expr::Field(field) => match field.object() {
                Some(Expr::Name(name)) => name
                    .text()
                    .and_then(|text| self.lookup(&text))
                    .is_some_and(|(id, _)| {
                        matches!(self.imported.get(&id), Some(Imported::Unit(_)))
                    }),
                _ => false,
            },
            _ => false,
        };
        if !candidate {
            return None;
        }
        // Its value is checked, and what it reads noted for tools, as a
        // value: not again here.
        let recorder = self.recorder.take();
        let constant = self.constant(expr).ok();
        self.recorder = recorder;
        // Keep even a conversion that is a no-op at runtime. Otherwise
        // each annotated list of an earlier list (say, as `Any`) would
        // add another level to the type rebuilt during lowering.
        if written {
            Some(Arc::new(ConstantValue::Convert(constant?, ty.clone())))
        } else {
            constant
        }
    }

    fn constant_node(value: &Value, ty: &Ty) -> Option<Constant> {
        match (value, ty) {
            (Value::Type(_), Ty::Exact(ty)) => Some(Arc::new(ConstantValue::Type(ty.clone()))),
            (
                Value::Int(_)
                | Value::Float(_)
                | Value::Bool(_)
                | Value::None
                | Value::String(_)
                | Value::Bytes(_),
                _,
            ) => Some(Arc::new(ConstantValue::Literal(value.clone()))),
            _ => None,
        }
    }

    /// The value of `expr`, a literal or a string that is not
    /// interpolated, worked out from how it is written, without checking
    /// it; `None` if it is one that checking would report.
    fn literal_constant(expr: &Expr) -> Option<Value> {
        match expr {
            Expr::Literal(literal) => {
                let token = literal.token();
                match token.kind() {
                    SyntaxKind::TrueKw => Some(Value::Bool(true)),
                    SyntaxKind::FalseKw => Some(Value::Bool(false)),
                    SyntaxKind::NoneKw => Some(Value::None),
                    SyntaxKind::IntNumber | SyntaxKind::FloatNumber => {
                        match parse_number(token.text()).ok()? {
                            Number::Int { radix, digits } => {
                                gcsl2_runtime::Int::from_digits(&digits, radix)
                                    .ok()
                                    .map(Value::Int)
                            }
                            Number::Float(text) => {
                                gcsl2_runtime::Float::new(text.parse().ok()?).map(Value::Float)
                            }
                        }
                    }
                    _ => None,
                }
            }
            Expr::String(string) => {
                if string.tag().is_some_and(|tag| tag.text() != "r") {
                    return None;
                }
                let parts: Vec<StringPart> = string.parts().collect();
                let pieces = parts
                    .iter()
                    .map(|part| match part {
                        StringPart::Text(token) => Some(Piece::Text(token.text())),
                        StringPart::Interpolation(_) => None,
                    })
                    .collect::<Option<Vec<_>>>()?;
                let text: String = cook(&pieces, string.is_raw())
                    .into_iter()
                    .map(|cooked| match cooked {
                        Cooked::Text(text) => text,
                        Cooked::Interpolation => String::new(),
                    })
                    .collect();
                Some(Value::String(text.into()))
            }
            _ => None,
        }
    }

    /// The value of `expr`, written where checking is, if it is a
    /// constant: a literal other than an interpolated string, `-` before a
    /// number, a type or a member as a value, `Type{ constant }`, a list of
    /// constants, an object block of fields of constants, or a name of a
    /// binding not declared `mut` whose value is a constant, wherever it is
    /// declared. A call, an operator and a lambda are not.
    fn constant(&mut self, expr: &Expr) -> Result<Constant, NotConstant> {
        self.constant_in(expr, &mut Locals::new())
    }

    fn constant_in(&mut self, expr: &Expr, locals: &mut Locals) -> Result<Constant, NotConstant> {
        let span = self.span(expr.syntax());
        let not = |what| NotConstant { at: span, what };
        match expr {
            Expr::Paren(paren) => match paren.expr() {
                Some(inner) => self.constant_in(&inner, locals),
                None => Err(not("this")),
            },
            Expr::String(string)
                if string
                    .parts()
                    .any(|part| matches!(part, StringPart::Interpolation(_))) =>
            {
                Err(not("an interpolated string"))
            }
            Expr::Literal(_) | Expr::String(_) => match Self::literal_constant(expr) {
                Some(value) => Ok(Arc::new(ConstantValue::Literal(value))),
                None => self.constant_leaf(expr).ok_or(not("this")),
            },
            Expr::TypeValue(_) | Expr::Generic(_) => self.constant_leaf(expr).ok_or(not("this")),
            Expr::Prefix(prefix) => match (prefix.op(), prefix.operand()) {
                (Some((PrefixOp::Neg, _)), Some(operand @ Expr::Literal(_))) => {
                    match Self::literal_constant(&operand) {
                        Some(Value::Int(int)) => {
                            Ok(Arc::new(ConstantValue::Literal(Value::Int(int.neg()))))
                        }
                        Some(Value::Float(float)) => {
                            Ok(Arc::new(ConstantValue::Literal(Value::Float(float.neg()))))
                        }
                        _ => Err(not("an operator")),
                    }
                }
                _ => Err(not("an operator")),
            },
            Expr::List(list) => {
                let mut items = Vec::new();
                for item in list.items() {
                    match item {
                        ListItem::Expr(item) => items.push(self.constant_in(&item, locals)?),
                        ListItem::Spread(spread) => {
                            return Err(NotConstant {
                                at: self.span(spread.syntax()),
                                what: "a spread",
                            });
                        }
                    }
                }
                Ok(Arc::new(ConstantValue::List(items)))
            }
            Expr::Block(block) => self.constant_block(block, locals),
            Expr::Name(name) => {
                if let Some(text) = name.text()
                    && let Some((_, value)) = locals.iter().rev().find(|(local, _)| **local == text)
                {
                    return value.clone().ok_or(not("a parameter"));
                }
                match self.named_binding(expr) {
                    Some(id) => self.binding_value(id, expr, span),
                    None => Err(not("a name of nothing")),
                }
            }
            // A name a directory an import bound shares, as in `lib.limit`;
            // otherwise a type read through one.
            Expr::Field(field) => {
                if let Some(Expr::Name(object)) = field.object()
                    && let Some(name) = object.text()
                    && locals.iter().rev().any(|(local, _)| **local == name)
                {
                    return Err(not("a field read"));
                }
                match self.named_binding(expr) {
                    Some(id) => self.binding_value(id, expr, span),
                    None => self.constant_leaf(expr).ok_or(not("a field read")),
                }
            }
            Expr::Path(_) => self.constant_leaf(expr).ok_or(not("this")),
            Expr::Construct(construct) => {
                // Resolve the target separately. The payload has already
                // been checked with its surrounding fields in scope, and
                // only `locals` still sees them. An undeclared member of
                // an implicit enum gets its type from the whole expression.
                let target = construct.target().ok_or(not("this"))?;
                let named = self
                    .on_trial(&target, |_, ty, _| {
                        let Ty::Exact(ty) = ty else { return None };
                        let Ty::Named(named) = ty.unfold() else {
                            return None;
                        };
                        matches!(
                            named.def.kind,
                            crate::DefKind::Distinct | crate::DefKind::Member { .. }
                        )
                        .then(|| named.clone())
                    })
                    .or_else(|| {
                        self.on_trial(expr, |node, ty, this| {
                            match (this.builder.kind(node), ty.unfold()) {
                                (NodeKind::Mark(_, _), Ty::Named(named)) => Some(named.clone()),
                                _ => None,
                            }
                        })
                    });
                let (Some(named), Some(block)) = (named, construct.block()) else {
                    return Err(not("this"));
                };
                let payload = self.constant_block(&block, locals)?;
                Ok(Arc::new(ConstantValue::Mark(named, payload)))
            }
            Expr::Call(_) => Err(not("a call")),
            Expr::Binary(_) | Expr::Comparison(_) | Expr::Is(_) | Expr::Range(_) => {
                Err(not("an operator"))
            }
            Expr::Lambda(_) => Err(not("a lambda")),
            _ => Err(not("this")),
        }
    }

    /// The value of `block`, a constant: an object of fields of constants,
    /// or one value, as in `Version{ "1.3" }`.
    fn constant_block(
        &mut self,
        block: &BlockExpr,
        locals: &mut Locals,
    ) -> Result<Constant, NotConstant> {
        let statements: Vec<Stmt> = block.statements().collect();
        if let [Stmt::Expr(statement)] = statements.as_slice()
            && let Some(expr) = statement.expr()
        {
            return self.constant_in(&expr, locals);
        }
        let outer = locals.len();
        let mut fields: Vec<(Arc<str>, Constant)> = Vec::with_capacity(statements.len());
        for statement in &statements {
            let span = self.span(statement.syntax());
            let field = match statement {
                Stmt::Binding(binding)
                    if binding.let_token().is_none()
                        && binding.mut_token().is_none()
                        && binding.prefix().is_none() =>
                {
                    binding
                        .name()
                        .and_then(|name| name.text())
                        .zip(binding.value())
                        .map(|(name, value)| (name, value, binding.ty()))
                }
                _ => None,
            };
            let Some((name, value, annotation)) = field else {
                return Err(NotConstant {
                    at: span,
                    what: "a statement other than a field",
                });
            };
            let mut value = self.constant_in(&value, locals)?;
            if let Some(annotation) = annotation {
                let target = annotation
                    .ty()
                    .and_then(|ty| self.type_expr(&ty, false))
                    .ok_or(NotConstant {
                        at: span,
                        what: "a field with an unknown type",
                    })?;
                value = Arc::new(ConstantValue::Convert(value, target));
            }
            let name: Arc<str> = name.into();
            locals.push((name.clone(), Some(value.clone())));
            fields.push((name, value));
        }
        locals.truncate(outer);
        Ok(Arc::new(ConstantValue::Object(fields)))
    }

    /// The value of binding `id`, named at `span` by `expr`, which an
    /// import may have made, if it is a constant. A name of a type is
    /// checked as the type's value.
    fn binding_value(
        &mut self,
        id: BindingId,
        expr: &Expr,
        span: Span,
    ) -> Result<Constant, NotConstant> {
        let not = |what| NotConstant { at: span, what };
        // Naming it uses it.
        self.scopes.bindings[id.0].read = true;
        let mut id = id;
        let mut seen = Vec::new();
        // An import's binding stands for the one it imports.
        while let Some(imported) = self.imported.get(&id).cloned() {
            if seen.contains(&id) {
                return Err(not("a name that refers to itself"));
            }
            seen.push(id);
            if let Imported::Nothing(path) = imported {
                self.missing_import(path);
                return Err(not("a name of nothing"));
            }
            let Imported::Name(unit, name) = imported else {
                return Err(not("a directory"));
            };
            match self.unit_binding(unit, &name, true) {
                Some(target) => id = target,
                None => return Err(not("a name of nothing")),
            }
        }
        let info = &self.scopes.bindings[id.0];
        if info.ty_binding.is_some() {
            return self.constant_leaf(expr).ok_or(not("this"));
        }
        if info.def.is_some() {
            return Err(not("a definition"));
        }
        if info.mut_range.is_some() {
            return Err(not("a binding declared `mut`"));
        }
        if let Some(value) = self.constants.get(&id) {
            return Ok(value.clone());
        }
        // One in a block keeps nothing: it is named only from inside its
        // block, so its value is worked out here, where what that names
        // means what it means where it is declared.
        let declared = info.name_span;
        let written = info.written.clone();
        let value = (seen.is_empty() && declared.file == self.file)
            .then(|| {
                let at = self.source.covering_element(declared.range);
                let statement = at.ancestors().find_map(Stmt::cast);
                match statement {
                    Some(Stmt::Binding(binding)) => binding.value(),
                    _ => None,
                }
            })
            .flatten();
        let Some(value) = value else {
            return Err(not("a binding whose value is not a constant"));
        };
        // A value that names a binding that names it is reported where it
        // is declared.
        const COST: usize = 8;
        if !self.nest(COST, value.syntax()) {
            return Err(not("a binding whose value is not a constant"));
        }
        let outer = self.constant_horizon.replace(declared);
        let found = self.constant(&value);
        self.constant_horizon = outer;
        self.depth -= COST;
        let mut value = found.map_err(|_| not("a binding whose value is not a constant"))?;
        if let Some((target, _)) = written {
            value = Arc::new(ConstantValue::Convert(value, target));
        }
        // Repeated occurrences of an immutable binding share the result,
        // including when one constant refers to an earlier one twice.
        self.constants.insert(id, value.clone());
        Ok(value)
    }

    /// The value of `expr`, a literal, a type or a member, checked on trial
    /// where checking is, and nothing of it kept.
    fn constant_leaf(&mut self, expr: &Expr) -> Option<Constant> {
        self.on_trial(expr, |node, ty, this| match this.builder.kind(node) {
            NodeKind::Const(value) => Self::constant_node(value, ty),
            _ => None,
        })
    }
}

/// `ty`'s parameters as a property's declaration writes them, as in
/// `(seconds: Int)`.
pub(crate) fn params_shown(ty: &FnTy) -> String {
    let params: Vec<String> = ty
        .params
        .iter()
        .map(|param| {
            let name = param
                .name
                .as_deref()
                .map_or_else(String::new, |name| name::display(name).into_owned());
            let rest = if param.rest { "..." } else { "" };
            let default = if param.default { " = …" } else { "" };
            format!("{rest}{name}: {}{default}", param.ty)
        })
        .collect();
    format!("({})", params.join(", "))
}

impl Checker<'_> {
    /// What `read` finds in the node `expr` is made as, checked on trial,
    /// where checking is: nothing of the check is kept, not even what it
    /// reports.
    fn on_trial<T>(
        &mut self,
        expr: &Expr,
        read: impl FnOnce(NodeId, &Ty, &Self) -> Option<T>,
    ) -> Option<T> {
        let checkpoint = self.checkpoint();
        let typed = self.expr(expr);
        let found = typed.node.and_then(|node| read(node, &typed.ty, self));
        self.restore(checkpoint);
        found
    }
}
