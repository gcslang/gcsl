//! Kinds: `defkind`, the definitions written with a kind, and the rule
//! that a kind's body parameter sets whether its definitions are ordered.
//!
//! A kind is a definition, `defkind test<R>(name: String, body: () -> R)
//! -> R { … }`, checked as a function is, whose name is an ordinary name.
//! It takes exactly a definition's name and its body, and its body
//! parameter is always `escaping`, so a kind can keep the bodies it is
//! given.
//!
//! A definition written with its kind, `test boots() { … }`, is declared
//! under its kinded key, `test@boots`, in its block's scope, beside the
//! block's other names: no name can hold `@`, so it is never another
//! name's, and imports, exports and the nearest declaration winning work
//! for it as for any name. It is not a field of its block's object. Its
//! kind is found where it is declared, by the kind's name, when it is
//! first checked, and checked for its body parameter's type, which is
//! both the default and the limit of whether the definition is ordered,
//! and what its body must give. See `docs/design/kinds.md`.

use std::collections::HashMap;
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span, TextRange};
use gcsl2_runtime::Value;
use gcsl2_runtime::ir::{ListedDefinition, NodeKind};
use gcsl2_runtime::types::RtType;
use gcsl2_syntax::SyntaxToken;
use gcsl2_syntax::ast::{FnDef, KindHead, KindedField, KindedName, kinded_key};
use gcsl2_syntax::name;

use crate::block::BindingId;
use crate::expr::quoted;
use crate::failure::GivenArg;
use crate::function::{BodySyntax, DefForm, DefId, DefState, FunctionSpec, KindBody};
use crate::module::{Imported, UnitId};
use crate::suggest::similar;
use crate::ty::{DeclId, FnTy};
use crate::{Checker, Ty, Typed};

impl Checker<'_> {
    /// A file can import a defkind without otherwise needing the unit's
    /// statements. The host can still ask for the definitions written
    /// there. Give those units the same check as the entry unit, leaving
    /// which main lines run to the ordinary file mention rules.
    pub(crate) fn check_listed_units(&mut self, entry: UnitId) -> bool {
        let mut found = false;
        for (id, unit) in self.modules.clone().units() {
            if (id == entry || unit.directory) && self.units[id.index()].kinded {
                self.check_unit(id);
                found = true;
            }
        }
        found
    }

    /// Give a host an entry point into each top-level definition written
    /// with a kind. Only declarations checked in this program can appear:
    /// the table's added entries are local, and untouched declarations
    /// include library code that no file uses.
    pub(crate) fn listed_definitions(&mut self, entry: UnitId) -> Box<[ListedDefinition]> {
        let mut ids: Vec<_> = self
            .defs
            .changed()
            .filter_map(|(index, def)| {
                (def.kind.is_some()
                    && matches!(def.state, DefState::Checked { .. })
                    && def
                        .unit()
                        .is_some_and(|id| id == entry || self.modules.unit(id).directory))
                .then_some(index)
            })
            .collect();
        ids.sort_unstable();
        ids.into_iter()
            .map(|index| {
                let def = &self.defs[index];
                let directory_file = def
                    .unit()
                    .filter(|&unit| self.modules.unit(unit).directory)
                    .map(|_| def.file());
                let in_entry = def.unit() == Some(entry);
                let kind = def.kind.as_ref().expect("a kinded definition").clone();
                let ty = Ty::Function(def.checked_type().expect("a checked definition"));
                let kind_name = kind.declared.clone();
                let kind_key = self
                    .modules
                    .unit_of(kind.param.file)
                    .and_then(|unit| self.modules.module_name(unit))
                    .map_or_else(
                        || kind_name.clone(),
                        |module| format!("{module}:{kind_name}").into(),
                    );
                // A checked answer can have its own type numbers. Resolve
                // both types here, against the final program's table.
                let params = HashMap::new();
                ListedDefinition {
                    global: self.def_global(DefId(index)),
                    directory_file,
                    in_entry,
                    kind_key,
                    kind_name,
                    member: kind
                        .member
                        .as_ref()
                        .and_then(|member| self.rt_type(member, &params)),
                    ty: self.rt_type(&ty, &params).unwrap_or(RtType::AnyCallable),
                }
            })
            .collect()
    }

    /// What the kind of definition `id`, written as `syntax`, gives its
    /// definitions, if it is a definition written with its kind: found by
    /// the kind's name where the definition is declared, and checked, for
    /// its body parameter's type. `None` for any other definition, and,
    /// having reported it, if the name names no kind.
    pub(crate) fn kind_of(&mut self, id: DefId, syntax: &FnDef) -> Option<Arc<KindBody>> {
        if let Some(kind) = &self.defs[id.0].kind {
            return Some(kind.clone());
        }
        let DefForm::Kinded { kind: name } = self.defs[id.0].form.clone() else {
            return None;
        };
        let head = syntax.as_kinded()?.kind()?;
        let span = self.span(head.syntax());
        // A kind keyed on an enum is named by a member of it, which its
        // definition is of.
        let (kind, member) = match &head {
            KindHead::Name(_) => (self.kind_named(&name, span)?, None),
            KindHead::Member(path) => {
                let member = self.path_type(path, true)?;
                let family = path.segments().first()?.text()?;
                (self.keyed_kind(&family, span)?, Some(member))
            }
        };
        let (_, ty) = self.ensure_checked(kind, Some(span))?;
        // A kind of the wrong shape is reported where it is declared.
        let Ty::Function(body) = ty.params.last()?.ty.unfold().clone() else {
            return None;
        };
        if !body.params.is_empty() || ty.params.len() != 2 + usize::from(member.is_some()) {
            return None;
        }
        // Its type parameters are found from each definition's body, so
        // what the body must give is what they can be; a keyed kind's
        // first is the member.
        let bounds: HashMap<DeclId, Ty> = ty
            .type_params
            .iter()
            .enumerate()
            .map(|(index, var)| {
                let ty = match &member {
                    Some(member) if index == 0 => member.clone(),
                    _ => var.bound(),
                };
                (var.id().clone(), ty)
            })
            .collect();
        let gives = body.result.substitute(&bounds);
        let file = self.defs[kind.0].file();
        let param = self
            .def_syntax(kind)
            .params()
            .and_then(|params| params.params().last())
            .map_or(span, |param| Span::new(file, param.syntax().text_range()));
        let found = Arc::new(KindBody {
            name: name.clone(),
            declared: self.def_name(kind),
            ty: body,
            gives,
            param,
            ordered: ty.ordered,
            member,
        });
        self.defs[id.0].kind = Some(found.clone());
        Some(found)
    }

    /// The kind keyed on the enum named `family`, at `span`: the `defkind`
    /// of its name declared beside it. `None`, having reported it, if it
    /// has none.
    fn keyed_kind(&mut self, family: &str, span: Span) -> Option<DefId> {
        let id = self.type_lookup(family)?;
        let attached = self.scopes.bindings[id.0]
            .attached
            .filter(|def| self.defs[def.0].form == DefForm::Kind);
        if attached.is_none() {
            let shown = quoted(family);
            self.report(
                Diagnostic::error(format!("no kind is keyed on {shown}"), span).with_note(format!(
                    "a kind keyed on an enum is declared beside it, with its name, as in `defkind {}<T: {}>(name: String, member: Type<T>, body: Thunk<…>)`",
                    name::display(family),
                    name::display(family)
                )),
            );
        }
        attached
    }

    /// The kind named `name`, written at `span`: the definition of a
    /// `defkind` the name binds, through any imports. `None`, having
    /// reported it, if it binds none, or something else.
    pub(crate) fn kind_named(&mut self, name: &str, span: Span) -> Option<DefId> {
        let Some((found, _)) = self.lookup(name) else {
            let kinds = self.kind_names();
            let mut diagnostic =
                Diagnostic::error(format!("there is no kind {}", quoted(name)), span);
            if let Some(similar) = similar(name, kinds.iter().map(|kind| &**kind)) {
                diagnostic = diagnostic.with_possible_suggestion(
                    format!("a kind with a similar name exists: {}", quoted(similar)),
                    span,
                    name::display(similar),
                );
            }
            self.report(diagnostic.with_note(
                "a definition is written with its kind's name first, as in `test boots() { … }`, where `defkind test(…)` declares the kind",
            ));
            return None;
        };
        self.note_mention(found, span);
        self.note_occurrence(span, found, crate::facts::Access::Read);
        self.scopes.bindings[found.0].read = true;
        let mut id = found;
        while let Some(imported) = self.imported.get(&id).cloned() {
            id = match imported {
                Imported::Name(unit, imported) => self.unit_binding(unit, &imported, true)?,
                Imported::Nothing(path) => {
                    self.missing_import(path);
                    return None;
                }
                Imported::Unit(_) => {
                    self.not_a_kind(name, found, span);
                    return None;
                }
            };
        }
        match self.scopes.bindings[id.0].def {
            Some(def) if self.defs[def.0].form == DefForm::Kind => Some(def),
            _ if self.scopes.bindings[id.0]
                .attached
                .is_some_and(|def| self.defs[def.0].form == DefForm::Kind) =>
            {
                let shown = name::display(name);
                self.report(
                    Diagnostic::error(
                        format!("the kind {} is keyed on an enum, so a definition of it names a member", quoted(name)),
                        span,
                    )
                    .with_note(format!(
                        "each member has definitions of its own, written as in `{shown}::Member gcc() {{ … }}`"
                    )),
                );
                None
            }
            _ => {
                self.not_a_kind(name, found, span);
                None
            }
        }
    }

    /// Reports `name`, at `span`, which names binding `id`, as not naming
    /// a kind.
    fn not_a_kind(&mut self, name: &str, id: BindingId, span: Span) {
        let shown = quoted(name);
        let mut diagnostic = Diagnostic::error(format!("{shown} is not a kind"), span).with_note(
            "a definition is written with its kind's name first, and a kind is declared with `defkind`",
        );
        if let Some(declared) = self.place_of(id) {
            diagnostic = diagnostic.with_label(declared, format!("{shown} is declared here"));
        }
        self.report(diagnostic);
    }

    /// The names of the kinds in scope, to suggest.
    fn kind_names(&self) -> Vec<Arc<str>> {
        let mut names: Vec<Arc<str>> = self
            .scopes
            .scopes
            .iter()
            .flat_map(|scope| {
                scope
                    .names
                    .iter()
                    .chain(scope.private.values().flat_map(|names| names.iter()))
            })
            .filter(|(_, id)| {
                self.scopes.bindings[id.0]
                    .def
                    .is_some_and(|def| self.defs[def.0].form == DefForm::Kind)
            })
            .map(|(name, _)| name.clone())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// Reports the `->`, `arrow`, that makes `syntax`, a definition of
    /// `kind`, ordered, which its kind's body parameter does not allow,
    /// with a fix that takes it away.
    pub(crate) fn kind_forbids_order(
        &mut self,
        kind: &KindBody,
        syntax: &FnDef,
        arrow: &SyntaxToken,
    ) {
        let at = Span::new(self.file, arrow.text_range());
        let shown = quoted(&kind.name);
        // `-> Int` becomes `: Int`, after the parameters, and `-> {` loses
        // its arrow.
        let (edit, text) = match (syntax.result(), syntax.body()) {
            (Some(_), _) => {
                let mut range = arrow.text_range();
                if let Some(space) = arrow.prev_token()
                    && space.kind() == gcsl2_syntax::SyntaxKind::Whitespace
                    && !space.text().contains(['\n', '\r'])
                {
                    range = range.cover(space.text_range());
                }
                (Span::new(self.file, range), ":")
            }
            (None, Some(_)) => (
                Span::new(self.file, crate::block::with_following_space(arrow)),
                "",
            ),
            (None, None) => (at, ""),
        };
        self.report(
            Diagnostic::error(format!("a definition of {shown} cannot be ordered"), at)
                .with_label(
                    kind.param,
                    format!(
                        "{shown}'s definitions are unordered: its body parameter is `{}`",
                        kind.ty
                    ),
                )
                .with_note("a kind's body parameter says whether its definitions can be ordered")
                .with_suggestion("make it unordered", edit, text),
        );
    }

    /// Checks that `ty`, the type of `syntax`, a definition of `kind`,
    /// gives what its kind's body parameter takes.
    pub(crate) fn check_kinded_result(&mut self, kind: &KindBody, syntax: &FnDef, ty: &FnTy) {
        if ty.result == Ty::Error || ty.result.fits(&kind.gives) {
            return;
        }
        let at = syntax
            .result()
            .map(|result| self.span(result.syntax()))
            .or_else(|| syntax.name().map(|name| self.span(name.syntax())))
            .unwrap_or_else(|| self.span(syntax.syntax()));
        let shown = quoted(&kind.name);
        self.report(
            Diagnostic::error(
                format!(
                    "this gives {}, but a definition of {shown} must give {}",
                    ty.result.with_article(),
                    kind.gives.with_article()
                ),
                at,
            )
            .with_label(
                kind.param,
                format!("{shown}'s body parameter is `{}`", kind.ty),
            ),
        );
    }

    /// Checks that `syntax`, the `defkind` of definition `id`, of type
    /// `ty`, takes what a kind takes: a definition's name, a `String`, and
    /// its body, a callable of no arguments; and, for a kind keyed on an
    /// enum, the member between them, of type `Type<T>`, where `T` is its
    /// first type parameter, bounded by the enum.
    pub(crate) fn check_kind_shape(&mut self, id: DefId, syntax: &FnDef, ty: &FnTy) {
        let written: Vec<_> = syntax
            .params()
            .map(|params| params.params().collect())
            .unwrap_or_default();
        let at = |checker: &Self, index: usize| {
            written.get(index).map_or_else(
                || checker.span(syntax.syntax()),
                |param| checker.span(param.syntax()),
            )
        };
        let keyed = self.defs[id.0].is_attached();
        let takes_member = ty.params.len() == 3 && matches!(ty.params[1].ty.unfold(), Ty::Type(_));
        let wanted = if keyed { 3 } else { 2 };
        if takes_member && !keyed {
            let span = at(self, 1);
            self.report(
                Diagnostic::error(
                    "a kind takes a member only when it is keyed on an enum",
                    span,
                )
                .with_note("a kind keyed on an enum is declared beside it, with its name, as in `defkind Toolchain<T: Toolchain>(name: String, member: Type<T>, body: Thunk<…>)`"),
            );
            return;
        }
        if ty.params.len() != wanted {
            let span = syntax.params().map_or_else(
                || self.span(syntax.syntax()),
                |params| self.span(params.syntax()),
            );
            let (takes, written) = if keyed {
                (
                    "a definition's name, its member and its body",
                    "`defkind Toolchain<T: Toolchain>(name: String, member: Type<T>, body: Thunk<…>)`",
                )
            } else {
                (
                    "a definition's name and its body",
                    "`defkind test<R>(name: String, body: () -> R)`",
                )
            };
            self.report(
                Diagnostic::error(
                    format!(
                        "{} takes {takes}, but this takes {}",
                        if keyed {
                            "a kind keyed on an enum"
                        } else {
                            "a kind"
                        },
                        match ty.params.len() {
                            0 => "nothing".to_owned(),
                            1 => "1 parameter".to_owned(),
                            n => format!("{n} parameters"),
                        }
                    ),
                    span,
                )
                .with_note(format!("a kind is written {written}"))
                .with_note(
                    "what a definition says to its kind beyond its body is said with properties",
                ),
            );
            return;
        }
        if keyed {
            self.check_member_param(syntax, ty, at(self, 1));
        }
        let (name, body) = (&ty.params[0], &ty.params[wanted - 1]);
        if name.ty != Ty::String || name.default || name.rest {
            let span = at(self, 0);
            self.report(
                Diagnostic::error(
                    "a kind's first parameter is the definition's name, a `String`",
                    span,
                )
                .with_note("a kind is written `defkind test<R>(name: String, body: () -> R)`"),
            );
        }
        let callable =
            matches!(body.ty.unfold(), Ty::Function(function) if function.params.is_empty());
        if !callable || body.default || body.rest {
            let span = at(self, wanted - 1);
            self.report(
                Diagnostic::error(
                    "a kind's last parameter is the definition's body, a callable that takes no arguments",
                    span,
                )
                .with_note("write its type `() -> R` for a kind whose definitions can be ordered, or `Thunk<R>` for one whose definitions are unordered"),
            );
        }
    }

    /// Checks that the second parameter of `syntax`, a kind keyed on the
    /// enum of its name, of type `ty`, written at `at`, is its member:
    /// `Type<T>`, where `T` is the kind's first type parameter, bounded by
    /// the enum, so that each definition's member gives `T`.
    fn check_member_param(&mut self, syntax: &FnDef, ty: &FnTy, at: Span) {
        let enumerated = syntax
            .name()
            .and_then(|name| name.text())
            .and_then(|name| self.type_lookup(&name))
            .and_then(|id| match &self.scopes.bindings[id.0].ty_binding {
                Some(crate::named::TypeBinding::Decl(def)) => Some(def.clone()),
                _ => None,
            });
        let first = ty.type_params.first();
        let member_of_first = matches!(
            ty.params[1].ty.unfold(),
            Ty::Type(inner) if matches!(&**inner, Ty::Var(var) if first.is_some_and(|first| first.id() == var.id()))
        );
        let bounded = first.is_some_and(|first| {
            matches!(first.bound(), Ty::Named(named)
                if enumerated.as_ref().is_some_and(|def| def.id() == named.def.id()))
        });
        if member_of_first && bounded {
            return;
        }
        let family = syntax.name().and_then(|name| name.text()).map_or_else(
            || "Toolchain".to_owned(),
            |name| name::display(&name).into_owned(),
        );
        self.report(
            Diagnostic::error(
                "a kind keyed on an enum takes its definition's member as `Type<T>`, where `T` is its first type parameter, bounded by the enum",
                at,
            )
            .with_note(format!(
                "it is written `defkind {family}<T: {family}>(name: String, member: Type<T>, body: …)`, so that each definition's body is checked for its own member"
            )),
        );
    }

    /// The body of definition `id`, `syntax`, of a kind, at `span`: a call
    /// of its kind with its name and its body, a callable of no arguments
    /// whose code is the definition's block. The definition's function,
    /// which `test@boots` is, takes the definition's parameters, so the
    /// body captures them: it is a thunk, whose arguments are fixed.
    ///
    /// The body is checked as the definition: against the result written
    /// on it, as ordered as the definition is, with what is ordered in it
    /// reported as the definition's, and against what the kind's body
    /// parameter takes. Its kind is generic in what the body gives, which
    /// the call finds from the body's type, as for any generic call.
    pub(crate) fn kinded_call(&mut self, id: DefId, syntax: &FnDef, span: Span) -> Typed {
        let (Some(kind), Some(block), Some(head)) = (
            self.defs[id.0].kind.clone(),
            syntax.body(),
            syntax.as_kinded().and_then(|kinded| kinded.kind()),
        ) else {
            return Typed::ERROR;
        };
        // A kind keyed on an enum is named by the enum's name, which calls
        // the kind attached to it.
        let head = match head {
            KindHead::Name(head) => head,
            KindHead::Member(path) => match path.segments().into_iter().next() {
                Some(family) => family,
                None => return Typed::ERROR,
            },
        };
        // The kind, read as a callee is, so that a generic one can be.
        let head_span = self.span(head.syntax());
        let outer = self.generic_ok.replace(head_span.range);
        let outer_bindable = self.bindable_ok.replace((head_span.range, None));
        let callee = self.name_ref(&head);
        self.generic_ok = outer;
        self.bindable_ok = outer_bindable;
        let (Some(callee_node), Ty::Function(kind_ty)) = (callee.node, callee.ty.unfold().clone())
        else {
            return Typed::ERROR;
        };
        let callee_binding = head
            .text()
            .and_then(|text| self.scopes.lookup(&text))
            .map(|(binding, _)| binding);
        if let Some(def) = callee_binding.and_then(|binding| {
            let info = &self.scopes.bindings[binding.0];
            info.def.or(info.attached)
        }) {
            self.note_def_call(def);
        }

        // The definition's name, as its kind is given it, and, for a kind
        // keyed on an enum, its member.
        let Some(name) = syntax.as_kinded().and_then(|kinded| kinded.full_name()) else {
            return Typed::ERROR;
        };
        let name_node = self.add(NodeKind::Const(Value::String(name.into())), span);
        let member = match &kind.member {
            Some(member) => {
                let typed = self.type_value(member, span);
                let Some(node) = typed.node else {
                    return Typed::ERROR;
                };
                Some((node, Ty::Type(Arc::new(member.clone()))))
            }
            None => None,
        };

        // Its body, a callable of no arguments.
        let block_span = self.span(block.syntax());
        let outer = self.kinded_body.replace((block_span, id));
        let (checked, _, _) = self.function(FunctionSpec {
            params: None,
            expected: Some(kind.ty.clone()),
            result: syntax.result(),
            ordered: self.defs[id.0].body_ordered,
            body: BodySyntax::Block(block),
            def: None,
            inferred: Vec::new(),
            probing: false,
            method: None,
            receiver: None,
            static_fn: false,
            carried: Vec::new(),
            type_params: None,
            throws: None,
            span: block_span,
        });
        self.kinded_body = outer;
        let Ok((body, body_ty)) = checked else {
            return Typed::ERROR;
        };
        self.check_kinded_result(&kind, syntax, &body_ty);
        self.body_proper = Some(body);
        let key = self.def_name(id);
        let body_node = self.add(
            NodeKind::Closure {
                body,
                up: 0,
                name: key,
                this: None,
            },
            block_span,
        );

        // The call, its kind's type parameters found from the body.
        let body_given = Ty::Function(body_ty);
        let mut found = crate::infer::Found::new();
        if let Some(param) = kind_ty.params.last() {
            crate::infer::unify(
                &param.ty,
                &body_given,
                &kind_ty.type_params,
                &mut found,
                span,
            );
        }
        // A keyed kind's first type parameter is the member.
        let map: HashMap<DeclId, Ty> = kind_ty
            .type_params
            .iter()
            .enumerate()
            .map(|(index, var)| {
                let ty = match (index, &kind.member, found.remove(var.id())) {
                    (0, Some(member), _) => member.clone(),
                    (_, _, Some(candidates)) if !candidates.is_empty() => {
                        Ty::union(candidates.into_iter().map(|(ty, _)| ty))
                    }
                    _ => var.bound(),
                };
                (var.id().clone(), ty)
            })
            .collect();
        let function = crate::infer::instance(&kind_ty, &map);
        let mut given = vec![GivenArg::Value(Ty::String)];
        given.extend(member.iter().map(|(_, ty)| GivenArg::Value(ty.clone())));
        given.push(GivenArg::Value(body_given));
        let throws = self.call_throws(&function, &given, callee_binding);
        let stepped = self.call_ordered(&function, &given, false, span);
        let name_slot = self.slot(name_node);
        let body_slot = self.slot(body_node);
        let mut args = vec![Some(self.slot_ref(name_slot))];
        if let Some((node, _)) = member {
            let slot = self.slot(node);
            args.push(Some(self.slot_ref(slot)));
        }
        args.push(Some(self.slot_ref(body_slot)));
        let node = self.add(
            NodeKind::Call {
                callee: callee_node,
                args,
            },
            span,
        );
        self.mark_fails(node, throws);
        let typed = Typed::new(node, self.call_result(&function, &given));
        if stepped {
            self.step(typed, span)
        } else {
            typed
        }
    }

    /// `test@boots`: a definition of a kind, by its kind and its name.
    /// Found as any name is, by its kinded key: its function, which calls
    /// its kind with its name and its body.
    pub(crate) fn kinded_name(&mut self, expr: &KindedName) -> Typed {
        let span = self.span(expr.syntax());
        let Some(name) = expr.name() else {
            return Typed::ERROR;
        };
        if let Some(keyword) = expr.fn_token() {
            let mut diagnostic = Diagnostic::error("a function is named without `fn@`", span)
                .with_note(
                    "`fn` is the plain kind: its definitions are named by their names alone",
                );
            // Keep the original path. Quoting the joined parts would
            // turn tools.run into the different name `tools.run`.
            if let Some(at) = expr.at_token() {
                let prefix = TextRange::new(keyword.text_range().start(), at.text_range().end());
                diagnostic = diagnostic.with_suggestion(
                    "name the function alone",
                    Span::new(self.file, prefix),
                    "",
                );
            }
            self.report(diagnostic);
            return Typed::ERROR;
        }
        // A kind's name, or a member of the enum a kind is keyed on, whose
        // definitions are its own.
        let Some(kind) = expr.kind().and_then(|head| head.text()) else {
            return Typed::ERROR;
        };
        let key = kinded_key(&kind, &name);
        let Some((id, found)) = self.lookup(&key) else {
            let prefix = format!("{kind}@");
            let known: Vec<Arc<str>> = self
                .scopes
                .scopes
                .iter()
                .flat_map(|scope| scope.names.keys())
                .filter(|other| other.starts_with(&prefix))
                .cloned()
                .collect();
            let mut diagnostic = Diagnostic::error(format!("there is no definition `{key}`"), span);
            if let Some(similar) = similar(&key, known.iter().map(|other| &**other))
                && let Some(at) = expr.at_token()
                && let Some(name) = similar.strip_prefix(&prefix)
            {
                diagnostic = diagnostic.with_possible_suggestion(
                    format!("a definition with a similar name exists: `{similar}`"),
                    Span::new(
                        self.file,
                        TextRange::new(at.text_range().end(), span.range.end()),
                    ),
                    name::display_definition(name, name::BindingSite::Expression),
                );
            }
            self.report(diagnostic);
            return Typed::ERROR;
        };
        self.note_mention(id, span);
        if let Some(imported) = self.imported.get(&id).cloned() {
            self.scopes.bindings[id.0].read = true;
            let typed = self.imported_value(imported, span);
            self.note_imported_use(span, id);
            return typed;
        }
        self.read_binding(id, Some(found), &key, span)
    }

    /// `lib.test@boots`: a definition of a kind that an object holds, which
    /// is not one of its fields. A directory an import bound gives it as it
    /// gives its names.
    pub(crate) fn kinded_field(&mut self, expr: &KindedField) -> Typed {
        let span = self.span(expr.syntax());
        let Some(object_expr) = expr.object() else {
            return Typed::ERROR;
        };
        let (Some(kind), Some(name)) = (expr.kind().and_then(|kind| kind.text()), expr.name())
        else {
            let object = self.expr(&object_expr);
            self.note_receiver(&object_expr, &object.ty, false);
            return Typed::ERROR;
        };
        let key = kinded_key(&kind, &name);
        if let Some(unit) = self.imported_unit(&object_expr) {
            self.note_receiver(&object_expr, &Ty::Error, false);
            return self.unit_member(unit, &key, span);
        }
        let object = self.expr(&object_expr);
        self.note_receiver(&object_expr, &object.ty, false);
        if object.ty == Ty::Error {
            return Typed::ERROR;
        }
        let held = object.ty.as_object();
        let Some(ty) = held
            .as_ref()
            .and_then(|held| held.definition(&key))
            .cloned()
        else {
            let mut diagnostic = Diagnostic::error(
                format!(
                    "there is no definition `{key}` in {}",
                    object.ty.with_article()
                ),
                span,
            )
            .with_note(
                "an object holds the definitions of other kinds that its block declares or spreads",
            );
            let known: Vec<Arc<str>> = held.map_or_else(Vec::new, |held| {
                held.definitions()
                    .iter()
                    .map(|(key, _)| key.clone())
                    .collect()
            });
            if let Some(similar) = similar(&key, known.iter().map(|other| &**other))
                && let Some(head) = expr.kind()
            {
                let start = head.syntax().text_range().start();
                diagnostic = diagnostic.with_possible_suggestion(
                    format!("a definition with a similar name exists: `{similar}`"),
                    Span::new(self.file, TextRange::new(start, span.range.end())),
                    name::display_binding(similar, name::BindingSite::Member),
                );
            }
            self.report(diagnostic);
            return Typed::ERROR;
        };
        self.note_field(span, &object.ty, &key, crate::facts::Access::Read);
        let Some(node) = object.node else {
            return Typed { node: None, ty };
        };
        let node = self.add(
            NodeKind::Definition {
                object: node,
                key: key.into(),
            },
            span,
        );
        Typed::new(node, ty)
    }
}
