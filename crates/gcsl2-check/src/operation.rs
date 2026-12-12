//! `extern` declarations: operations and a host's types.
//!
//! A host declares what it provides in GCSL, with no body:
//!
//! ```gcsl
//! extern type Vm
//! extern fn boot(image: String) -> Vm throws Error::BootFailed
//! ```
//!
//! An `extern fn` is a definition in every way but its body: it is
//! declared, called, passed, stored, imported and written in an `impl` as
//! any definition is, and has a callable type made from its signature,
//! ordered if it is written with `->`. Its parameters' types and its
//! result's must be written, since there is no body to infer them from,
//! and what it throws is exactly what its `throws` says, so none written
//! means it cannot throw. Its body is an operation: a
//! [`NodeKind::Operation`] that reads the body's inputs, `this` first for a
//! method, which the host answers. The operation, with its name,
//! orderedness and declared types, is in the program's table of
//! operations, once however many fragments use it: a definition checked
//! alone has a table of its own, which a program that links it renumbers
//! into its own (see [`Checker::retabled`]).
//!
//! An `extern type` is a type of its own, whose values only its host
//! makes. It has no payload, so it fits only itself, and `T{ … }` is
//! refused. A value of it is a host's value with its mark.
//!
//! Both are declared at the top level of a file, or, for an `extern fn`,
//! in an `impl` there.
//!
//! A lambda given to an operation's call-only parameter cannot change its
//! caller's bindings, as one given to a definition's can: a host runs a
//! callable it is given by a request of its own, so a change could not come
//! back. A call of an `extern fn` that is given one is refused, at the
//! lambda ([`Checker::call_value`]). A call-only parameter of the caller's
//! own, passed on to an operation, is not refused: its state is given back
//! as it was given.
//!
//! # Uses
//!
//! Each place an `extern` declaration is used, a reference to an `extern
//! fn` or a name of an `extern type` written in code, is recorded with the
//! declaration it names: an answer lists those in its definition
//! ([`CheckedDefinition::externs`]), and a checked program every one in
//! the code it checked ([`Checked::externs`]). "Used" means written in the
//! code checked, whether or not a run reaches it, so that a host's
//! bindings can be compared with them before anything runs. Checking does
//! not depend on bindings: the `gcsl2` crate compares them.
//!
//! [`NodeKind::Operation`]: gcsl2_runtime::ir::NodeKind::Operation
//! [`CheckedDefinition::externs`]: crate::CheckedDefinition::externs
//! [`Checked::externs`]: crate::Checked::externs

use std::collections::HashMap;
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, FileId, Span};
use gcsl2_runtime::Builtin;
use gcsl2_runtime::ir::{GatherMode, NodeId, NodeKind, Operation, SlotRef};
use gcsl2_runtime::types::RtType;
use gcsl2_syntax::SyntaxNode;
use gcsl2_syntax::ast::{StringExpr, StringPart};

use crate::ty::{FnTy, Literal, TypeVar};
use crate::{Checker, Ty, UnitId};

/// Who supplies an extern declaration.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Provider {
    Host,
    Builtin,
    Invalid,
}

fn primitive_type(ty: &RtType) -> Ty {
    match ty {
        RtType::Any => Ty::Any,
        RtType::Int => Ty::Int,
        RtType::Float => Ty::Float,
        RtType::Bool => Ty::Bool,
        RtType::String => Ty::String,
        RtType::Range => Ty::Range,
        RtType::Bytes => Ty::Bytes,
        RtType::None => Ty::None,
        RtType::Literal(gcsl2_runtime::Value::String(text)) => {
            Ty::Literal(Literal::String(text.clone()))
        }
        RtType::List(item) => Ty::List(Arc::new(primitive_type(item))),
        RtType::Type(inner) => Ty::Type(Arc::new(primitive_type(inner))),
        RtType::StringMap(item) => Ty::Object(Arc::new(crate::ty::ObjectTy::keyed(
            vec![],
            vec![],
            vec![],
            vec![(Ty::String, primitive_type(item))],
        ))),
        RtType::Union(types) => Ty::written_union(types.iter().map(primitive_type)),
        RtType::Tuple(items) => Ty::Tuple(items.iter().map(primitive_type).collect()),
        // `{ [Any]: Any }`, every object, which the prelude names `Object`.
        RtType::Object(object) if object.fields.is_empty() => crate::ty::every_object(),
        RtType::Object(object) => Ty::Object(Arc::new(crate::ty::ObjectTy::new(
            object
                .fields
                .iter()
                .map(|(key, _, ty)| {
                    (
                        Arc::from(key.as_name().expect("a primitive record field")),
                        primitive_type(ty),
                    )
                })
                .collect(),
        ))),
        _ => unreachable!("the primitive table uses only known types"),
    }
}

/// Whether a declared parameter or result type fits the primitive's: the
/// same type, where a type parameter of the declaration stands for the
/// primitive's `Any`, and any callable type for its callable. So a list
/// primitive can be declared generic, as `listFilter<T>(list: List<T>,
/// test: (T): Bool): List<T>`, and checked at each call as any generic
/// function is, while it runs on values of any type.
fn fits_primitive(declared: &Ty, primitive: &RtType) -> bool {
    match (declared, primitive) {
        (Ty::Var(_), RtType::Any) => true,
        (Ty::Function(_), RtType::AnyCallable) => true,
        (Ty::List(item), RtType::List(primitive)) => fits_primitive(item, primitive),
        (Ty::Tuple(items), RtType::Tuple(primitives)) => {
            items.len() == primitives.len()
                && items
                    .iter()
                    .zip(primitives.iter())
                    .all(|(item, primitive)| fits_primitive(item, primitive))
        }
        (Ty::Union(_), RtType::Union(primitives)) => {
            let members = declared.members();
            members.len() == primitives.len()
                && primitives.iter().all(|primitive| {
                    members
                        .iter()
                        .any(|member| fits_primitive(member, primitive))
                })
        }
        (_, RtType::AnyCallable | RtType::Tuple(_)) => false,
        _ => declared.same_as(&primitive_type(primitive)),
    }
}

/// What an `extern` declaration declares.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum ExternKind {
    /// An `extern fn`: an operation.
    Fn,
    /// An `extern type`.
    Type,
}

/// A use of an `extern` declaration: where it is written, and which
/// declaration it names.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ExternUse {
    /// Where it is used.
    pub at: Span,
    /// What the declaration declares.
    pub kind: ExternKind,
    /// The declaration's dotted name in the unit that declares it, as in
    /// `boot`, or `Handle.write` for a method.
    pub name: Arc<str>,
    /// Where the declaration's name is written.
    pub declared: Span,
    /// The unit that declares it, unless the language's prelude does.
    pub unit: Option<UnitId>,
}

/// A function or type a host might name in its bindings.
#[derive(Clone, Debug)]
pub struct HostDeclaration {
    /// The name the host uses, including the module.
    pub name: Arc<str>,
    /// Where the name is declared.
    pub span: Span,
    /// What the host can supply, if this is an `extern` declaration.
    pub kind: Option<ExternKind>,
    /// Whether the runtime supplies this declaration.
    pub builtin: bool,
    /// The mark of an extern type.
    pub mark: Option<gcsl2_runtime::MarkId>,
    /// A named type that can be described to the runtime.
    pub ty: Option<RtType>,
    /// Whether only the declaration's own directory can make values.
    pub sealed: bool,
    /// The parameters declared `escaping`, excluding a method receiver.
    pub escaping: Vec<bool>,
    /// Whether the declaration belongs to one of the prelude's library
    /// files, as `debug` does: see [`crate::PRELUDE_LIBRARY`].
    pub standard_prelude: bool,
    /// Whether this declaration is part of a standard module or its replacement.
    pub standard_module: bool,
}

impl Checker<'_> {
    pub(crate) fn extern_provider(&mut self, provider: Option<StringExpr>) -> Provider {
        let Some(provider) = provider else {
            return Provider::Host;
        };
        let mut parts = provider.parts();
        if let (Some(StringPart::Text(word)), None) = (parts.next(), parts.next()) {
            match word.text() {
                "host" => return Provider::Host,
                "builtin" => return Provider::Builtin,
                _ => {}
            }
        }
        self.report(Diagnostic::error(
            "an extern provider must be \"host\" or \"builtin\"",
            self.span(provider.syntax()),
        ));
        Provider::Invalid
    }

    /// Each function and type declared at the top level, including
    /// declarations whose bodies or types the runtime will never need.
    pub(crate) fn host_declarations(&mut self, lower: bool) -> Vec<HostDeclaration> {
        let mut declarations = Vec::new();
        let prelude = self._declared.as_ref().map(|declared| declared.file);
        // Of the prelude, as of its first file, the language's own.
        let in_prelude = |file: FileId| Some(file) == prelude || self.modules.is_prelude_file(file);
        let standard_host_only = self.standard_host_only();
        for index in 0..self.defs.len() {
            let def = &self.defs[index];
            if def
                .unit()
                .is_some_and(|unit| self.modules.is_standard_contract(unit))
            {
                continue;
            }
            let span = self.scopes.bindings[def.binding().0].name_span;
            let standard_prelude = self.modules.is_library_prelude_file(span.file);
            let standard_module = def
                .unit()
                .is_some_and(|unit| self.modules.is_standard_module(unit));
            if standard_host_only && def.provider.is_none() && !standard_prelude && !standard_module
            {
                continue;
            }
            if def.unit().is_some() || in_prelude(span.file) {
                declarations.push(HostDeclaration {
                    name: self.host_name(
                        def.unit(),
                        &self.operation_name(crate::function::DefId(index)),
                    ),
                    span,
                    kind: (def.provider == Some(Provider::Host)).then_some(ExternKind::Fn),
                    builtin: def.provider == Some(Provider::Builtin),
                    mark: None,
                    ty: None,
                    sealed: false,
                    escaping: def.checked_type().map_or_else(Vec::new, |ty| {
                        ty.params.iter().map(|param| param.escaping).collect()
                    }),
                    standard_prelude,
                    standard_module,
                });
            }
        }
        let mut types = Vec::new();
        for index in 0..self.scopes.bindings.len() {
            let info = &self.scopes.bindings[index];
            let Some(crate::named::TypeBinding::Decl(def)) = &info.ty_binding else {
                continue;
            };
            let unit = self.type_units.get(def.id()).copied();
            if unit.is_some_and(|unit| self.modules.is_standard_contract(unit)) {
                continue;
            }
            if (unit.is_some() || in_prelude(info.name_span.file))
                && matches!(def.id(), crate::DeclId::At(span, _) if *span == info.name_span)
            {
                types.push((def.clone(), unit, info.name_span));
            }
        }
        for (def, unit, span) in types {
            let external = matches!(def.kind, crate::DefKind::Extern);
            let standard_prelude = self.modules.is_library_prelude_file(span.file);
            let standard_module = unit.is_some_and(|unit| self.modules.is_standard_module(unit));
            // Typed host operations can reject a value by constructing
            // this member. It lives in the language's own prelude file,
            // outside the library files the standard host keeps.
            let argument_error =
                Some(span.file) == prelude && def.name.as_ref() == "Error::InvalidArgument";
            if standard_host_only
                && !external
                && !standard_prelude
                && !standard_module
                && !argument_error
            {
                continue;
            }
            let named = crate::NamedTy::new(def.clone(), Vec::new());
            let mark = matches!(
                def.kind,
                crate::DefKind::Extern | crate::DefKind::Distinct | crate::DefKind::Member { .. }
            )
            .then(|| named.mark().id().clone());
            let ty = if lower && def.params.is_empty() && mark.is_some() {
                self.rt_type(&Ty::Named(Arc::new(named)), &HashMap::new())
            } else {
                None
            };
            declarations.push(HostDeclaration {
                name: self.host_name(unit, &def.name),
                span,
                kind: external.then_some(ExternKind::Type),
                builtin: false,
                mark,
                ty,
                sealed: self.sealed.get(def.id()).is_some(),
                escaping: Vec::new(),
                standard_prelude,
                standard_module,
            });
        }
        declarations
    }

    fn host_name(&self, unit: Option<UnitId>, name: &str) -> Arc<str> {
        let module = unit
            .filter(|unit| Some(*unit) != self.modules.prelude())
            .map_or(Some("prelude"), |unit| self.modules.module_name(unit));
        format!("{}:{name}", module.unwrap_or_default()).into()
    }

    /// Reports `syntax`, `what`, an `extern` declaration, if it is not
    /// declared at the top level of a file, or in the language's prelude.
    pub(crate) fn check_extern_placed(&mut self, syntax: &SyntaxNode, what: &str) {
        let scope = self.scopes.scopes.len() - 1;
        if scope < crate::module::CHAIN_START || self.unit_at(scope).is_some() {
            return;
        }
        let span = self.span(syntax);
        self.report(
            Diagnostic::error(format!("{what} belongs at the top level of a file"), span)
                .with_note("a host provides what it declares to the whole program, so it belongs where the program can see it"),
        );
    }

    /// Records a use, at `at`, of the `extern` declaration whose name is
    /// `binding`'s.
    pub(crate) fn note_extern_use(
        &mut self,
        kind: ExternKind,
        binding: crate::block::BindingId,
        at: Span,
    ) {
        let info = &self.scopes.bindings[binding.0];
        let declared = info.name_span;
        // A method is found at its own name where its `impl` is checked.
        if at == declared {
            return;
        }
        let unit = match (kind, info.def, &info.ty_binding) {
            (ExternKind::Fn, Some(def), _) => self.defs[def.0].unit(),
            (ExternKind::Type, _, Some(crate::named::TypeBinding::Decl(def))) => {
                self.type_units.get(def.id()).copied()
            }
            _ => None,
        };
        let name = match info.def {
            Some(def) => self.operation_name(def),
            None => info.name.clone(),
        };
        let found = ExternUse {
            at,
            kind,
            name,
            declared,
            unit,
        };
        let definition = self.checking_definition();
        self.extern_uses.push((definition, found));
    }

    /// The name of definition `id`, an `extern fn`, as its operation is
    /// named: its dotted name, after its type's name if it is a method.
    pub(crate) fn operation_name(&self, id: crate::function::DefId) -> Arc<str> {
        let name = self.def_name(id);
        match &self.defs[id.0].owner {
            Some(crate::function::Owner::Impl { index, .. }) => {
                format!("{}.{name}", self.impls[*index].ty).into()
            }
            _ => name,
        }
    }

    /// The node, in the body being built, that calls the operation of
    /// definition `id`, an `extern fn` of type `ty`, written at `span`: the
    /// entry of its body, which reads the body's inputs, the first
    /// `inputs`, in order. The operation is put in the program's table the
    /// first time.
    pub(crate) fn operation_node(
        &mut self,
        id: crate::function::DefId,
        ty: &FnTy,
        inputs: usize,
        receiver: Option<&Ty>,
        span: Span,
    ) -> NodeId {
        let at = self.scopes.bindings[self.defs[id.0].binding().0].name_span;
        let op = match self.operations.iter().find(|(place, _)| *place == at) {
            Some((_, op)) => *op,
            None => {
                let operation = self.operation(id, ty, receiver);
                let op = self.builder.add_operation(operation);
                self.operations.push((at, op));
                op
            }
        };
        let inputs = (0..inputs)
            .map(|index| SlotRef::local(self.builder.input(index)))
            .collect();
        let node = self.add(NodeKind::Operation { op, inputs }, span);
        // It fails as what it is declared to throw says.
        let fails = ty
            .throws
            .as_ref()
            .is_some_and(|throws| throws.errors != Ty::Never);
        self.mark_fails(node, fails);
        node
    }

    /// Checks and lowers the body supplied by the primitive's table entry.
    pub(crate) fn builtin_node(
        &mut self,
        id: crate::function::DefId,
        ty: &FnTy,
        receiver: Option<&Ty>,
        span: Span,
    ) -> Option<NodeId> {
        let name = self.def_name(id);
        let at = self.scopes.bindings[self.defs[id.0].binding().0].name_span;
        let Some(builtin) = Builtin::named(&name) else {
            self.report(Diagnostic::error(
                format!("there is no runtime primitive `{name}`"),
                at,
            ));
            return None;
        };
        if ty.ordered {
            self.report(
                Diagnostic::error("a runtime primitive cannot be ordered", at)
                    .with_help("write its result type after `:`"),
            );
            return None;
        }
        let (params, result) = builtin.signature();
        let receiver = receiver.map(|receiver| match receiver {
            Ty::Var(this) => this.bound(),
            receiver => receiver.clone(),
        });
        let arity = ty.params.len() + usize::from(receiver.is_some());
        let input = receiver
            .iter()
            .chain(ty.params.iter().map(|param| &param.ty));
        let fits = if builtin == Builtin::DataDecode {
            // The runtime only produces the type it was given. A
            // wider witness would let a declaration promise any result.
            matches!((&*ty.type_params, &*ty.params, &ty.result),
                ([t], [value, into, extra], Ty::Var(result))
                    if value.ty == Ty::Any && extra.ty == Ty::Bool
                    && result.id() == t.id() && matches!(&into.ty, Ty::Type(inner) if **inner == ty.result)
                    && !ty.params.iter().any(|param| param.default))
        } else if builtin == Builtin::InspectProperty {
            // A property isn't an arbitrary value. Its type argument is
            // the result type, including the optional or repeated case.
            matches!((&*ty.type_params, &*ty.params, &ty.result),
                ([p], [f, property], Ty::Var(result))
                    if f.ty == Ty::Callable && result.id() == p.id()
                    && matches!(&property.ty, Ty::Named(named)
                        if self.prelude.property.as_ref().is_some_and(|def| def.id() == named.def.id())
                        && named.args.as_slice() == std::slice::from_ref(&ty.result)))
        } else if builtin == Builtin::InspectExplain {
            // The thunk and the value in the report have the same type.
            // A declaration with a wider callable shape could leave the
            // runtime without the arguments it must supply.
            if let ([t], [f], Ty::Object(record)) =
                (&*ty.type_params, &*ty.params, primitive_type(&result))
            {
                let mut fields = record.fields().to_vec();
                fields[0].1 = Ty::Var(t.clone());
                matches!(&f.ty, Ty::Function(thunk)
                    if thunk.thunk && thunk.params.is_empty() && !thunk.ordered
                    && matches!(&thunk.result, Ty::Var(var) if var.id() == t.id()))
                    && ty
                        .result
                        .same_as(&Ty::Object(Arc::new(record.with_fields(fields))))
            } else {
                false
            }
        } else {
            input.zip(&params).all(|(input, param)| {
                // Only inspection accepts a callable without a signature.
                builtin.inspects_callable() && matches!(input, Ty::Callable)
                    || fits_primitive(input, param)
            }) && fits_primitive(&ty.result, &result)
        };
        // A lazy primitive keeps its second input to call later, with
        // only an item or iterator state. It cannot accept a call-only
        // callback that needs the caller's hidden mutable state. Check
        // the declaration so aliases have the right convention too.
        let retains_callback = matches!(
            builtin,
            Builtin::ListMap | Builtin::ListFilter | Builtin::ListPulled | Builtin::ObjectMapValues
        );
        if retains_callback && arity == 2 && ty.params.last().is_some_and(|p| !p.escaping) {
            self.report(
                Diagnostic::error(
                    format!("the primitive `{name}` keeps its callback to call later"),
                    at,
                )
                .with_help("declare the callback parameter `escaping`"),
            );
            return None;
        }
        if arity != params.len()
            || ty.params.iter().enumerate().any(|(index, param)| {
                param.rest
                    || (param.escaping && !(retains_callback && index + 1 == ty.params.len()))
            })
            || !fits
        {
            let params = params
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            self.report(
                Diagnostic::error(
                    format!("this declaration does not fit the primitive `{name}`"),
                    at,
                )
                .with_note(format!(
                    "the primitive has signature `({params}): {result}`"
                )),
            );
            return None;
        }
        let load = |this: &mut Self, index| {
            let slot = this.builder.input(index);
            this.add(NodeKind::Load(SlotRef::local(slot)), span)
        };
        if builtin == Builtin::InspectExplain {
            // Like a call in place, explanation takes and returns the
            // callable's state alongside its result.
            let args = vec![load(self, 0), load(self, 1)];
            return Some(self.add(NodeKind::BuiltinMany(builtin, args.into()), span));
        }
        // The object primitives whose keys follow `Equatable` are nodes of
        // the language's own, which do.
        let gathered = match builtin {
            Builtin::ObjectFromPairs => Some(GatherMode::Distinct),
            Builtin::ObjectReplacing => Some(GatherMode::Replace),
            Builtin::ObjectGroup => Some(GatherMode::Group),
            _ => None,
        };
        if let Some(mode) = gathered {
            let pairs = load(self, 0);
            let by = self.equal_by(span);
            return Some(self.add(NodeKind::Gather { pairs, mode, by }, span));
        }
        match builtin {
            Builtin::ObjectHas => {
                let (haystack, needle) = (load(self, 0), load(self, 1));
                let needle = self.key_by(needle, span);
                let kind = NodeKind::Contains {
                    kind: gcsl2_runtime::ir::ContainsKind::Key,
                    negate: false,
                    needle,
                    haystack,
                    by: None,
                    keys: None,
                };
                return Some(self.add(kind, span));
            }
            Builtin::ObjectGet => {
                let (object, key) = (load(self, 0), load(self, 1));
                let key = self.key_by(key, span);
                let kind = NodeKind::Lookup {
                    object,
                    key,
                    filter: Arc::new(gcsl2_runtime::KeyFilter {
                        keys: Vec::new(),
                        tests: vec![None],
                    }),
                    optional: true,
                };
                return Some(self.add(kind, span));
            }
            _ => {}
        }
        let kind = if arity == 1 {
            let value = load(self, 0);
            // A debug form shows a value of a type with a `Debug` of its
            // own, wherever it is in the value, by that.
            match builtin {
                gcsl2_runtime::Builtin::DebugString => match self.show_by(span) {
                    Some(by) => NodeKind::ShowBy { value, by },
                    None => NodeKind::Builtin(builtin, value),
                },
                // A value has a `ToString` of its own if its type is
                // one of those with an `impl` of their own.
                gcsl2_runtime::Builtin::HasOwnToString => match self.own_to_string() {
                    Some(tests) => NodeKind::OutermostIs(tests, value),
                    None => NodeKind::Builtin(builtin, value),
                },
                _ => NodeKind::Builtin(builtin, value),
            }
        } else {
            let arguments = (0..arity).map(|index| load(self, index)).collect();
            NodeKind::BuiltinMany(builtin, arguments)
        };
        Some(self.add(kind, span))
    }

    /// The operation of definition `id`, an `extern fn` of type `ty`, as
    /// the program's table holds it, with each type parameter `Any`.
    fn operation(
        &mut self,
        id: crate::function::DefId,
        ty: &FnTy,
        receiver: Option<&Ty>,
    ) -> Operation {
        // A method's `this` is of `This`, which stands for its `impl`'s
        // type.
        let receiver = receiver.map(|receiver| match receiver {
            Ty::Var(var) => var.bound(),
            other => other.clone(),
        });
        let receiver = receiver.as_ref();
        let mut vars = Vec::new();
        for param in &ty.params {
            vars_of(&param.ty, &mut vars);
        }
        vars_of(&ty.result, &mut vars);
        if let Some(receiver) = receiver {
            vars_of(receiver, &mut vars);
        }
        let any: HashMap<_, _> = vars.iter().map(|var| (var.id().clone(), Ty::Any)).collect();
        let rt = |this: &mut Self, ty: &Ty| {
            this.rt_type(&ty.substitute(&any), &HashMap::new())
                .unwrap_or(RtType::Any)
        };
        let mut params = Vec::with_capacity(ty.params.len() + 1);
        let mut param_names = Vec::with_capacity(ty.params.len() + 1);
        if let Some(receiver) = receiver {
            params.push(rt(self, receiver));
            param_names.push("this".into());
        }
        for (index, param) in ty.params.iter().enumerate() {
            // An `extern fn`'s parameters are named: the position stands
            // in, in case one is not.
            param_names.push(
                param
                    .name
                    .clone()
                    .unwrap_or_else(|| (index + 1).to_string().into()),
            );
            let declared = if param.rest {
                Ty::List(Arc::new(param.ty.clone()))
            } else {
                param.ty.clone()
            };
            params.push(rt(self, &declared));
        }
        let result = rt(self, &ty.result);
        let throws = ty
            .throws
            .as_deref()
            .map_or_else(Vec::new, |throws| members(&throws.errors))
            .iter()
            .map(|error| rt(self, error))
            .collect();
        let name = self.operation_name(id);
        let unit = self.defs[id.0].unit();
        let name = if unit
            .and_then(|unit| self.modules.module_name(unit))
            .is_some()
        {
            self.host_name(unit, &name)
        } else {
            name
        };
        Operation {
            name,
            ordered: ty.ordered,
            params,
            param_names,
            result,
            throws,
        }
    }

    /// The places of the `extern fn`s whose operations are in this
    /// computation's builder's table, in the table's order: what a
    /// definition checked alone gives with its part, so that the program
    /// that links it finds each.
    pub(crate) fn take_operation_places(&mut self) -> Vec<Span> {
        // Appended in lockstep with the builder, including when a
        // declaration's provisional operations are rolled back.
        std::mem::take(&mut self.operations)
            .into_iter()
            .enumerate()
            .map(|(index, (place, op))| {
                debug_assert_eq!(index, op.index());
                place
            })
            .collect()
    }

    /// The place in the program's table of the operation of the `extern
    /// fn` written at `place`, `operation` in a part's own table, putting
    /// it there, with its types' declarations numbered as `types` gives,
    /// if it is not yet.
    pub(crate) fn linked_operation(
        &mut self,
        place: Span,
        operation: &Operation,
        types: &[u32],
    ) -> u32 {
        let op = match self.operations.iter().find(|(at, _)| *at == place) {
            Some((_, op)) => *op,
            None => {
                let op = self.builder.add_operation(operation.retabled(types));
                self.operations.push((place, op));
                op
            }
        };
        u32::try_from(op.index()).expect("fewer than 2 ** 32 operations")
    }

    /// The uses of `extern` declarations found in this computation, in the
    /// order of where they are, each once; only those found while
    /// checking definition `id`, if it is given.
    pub(crate) fn extern_uses_of(&self, id: Option<crate::function::DefId>) -> Vec<ExternUse> {
        let mut uses: Vec<ExternUse> = self
            .extern_uses
            .iter()
            .filter(|(definition, _)| id.is_none() || *definition == id)
            .filter(|(_, found)| {
                !self
                    .modules
                    .unit_of(found.at.file)
                    .is_some_and(|unit| self.modules.is_standard_contract(unit))
            })
            .map(|(_, found)| found.clone())
            .collect();
        uses.sort_by_key(|found| {
            let (at, declared) = (found.at, found.declared);
            (
                at.file.index(),
                at.range.start(),
                at.range.end(),
                found.kind,
                declared.file.index(),
                declared.range.start(),
            )
        });
        uses.dedup();
        uses
    }
}

/// The members of `errors`, a union of members of `Error` or one.
fn members(errors: &Ty) -> Vec<Ty> {
    match errors {
        Ty::Never => Vec::new(),
        Ty::Union(members) => members.to_vec(),
        other => vec![other.clone()],
    }
}

/// Adds to `found` each type parameter `ty` holds that it does not hold.
fn vars_of(ty: &Ty, found: &mut Vec<Arc<TypeVar>>) {
    let mut each = |ty: &Ty| vars_of(ty, found);
    match ty {
        Ty::Var(var) => {
            if !found.contains(var) {
                found.push(var.clone());
            }
        }
        Ty::Named(named) => named.args.iter().for_each(each),
        Ty::List(element) | Ty::Type(element) | Ty::Exact(element) => each(element),
        Ty::Tuple(items) | Ty::Union(items) => items.iter().for_each(each),
        Ty::Object(object) => {
            object.fields().iter().for_each(|(_, ty)| each(ty));
            object.spreads().iter().for_each(&mut each);
            object.keyed_fields().iter().for_each(|(_, ty)| each(ty));
            for (key, ty) in object.rests() {
                each(key);
                each(ty);
            }
        }
        Ty::Function(function) => {
            function.params.iter().for_each(|param| each(&param.ty));
            each(&function.result);
        }
        _ => {}
    }
}
