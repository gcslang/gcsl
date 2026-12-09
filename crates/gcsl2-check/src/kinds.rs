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
use gcsl2_runtime::ir::NodeKind;
use gcsl2_syntax::SyntaxToken;
use gcsl2_syntax::ast::{FnDef, KindHead, KindedName, kinded_key};
use gcsl2_syntax::name;

use crate::block::BindingId;
use crate::expr::quoted;
use crate::failure::GivenArg;
use crate::function::{BodySyntax, DefForm, DefId, FunctionSpec, KindBody};
use crate::module::Imported;
use crate::suggest::similar;
use crate::ty::{DeclId, FnTy};
use crate::{Checker, Ty, Typed};

impl Checker<'_> {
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
        let kind = self.kind_named(&name, span)?;
        let (_, ty) = self.ensure_checked(kind, Some(span))?;
        // A kind of the wrong shape is reported where it is declared.
        let Ty::Function(body) = ty.params.last()?.ty.unfold().clone() else {
            return None;
        };
        if !body.params.is_empty() {
            return None;
        }
        // Its type parameters are found from each definition's body, so
        // what the body must give is what they can be.
        let bounds: HashMap<DeclId, Ty> = ty
            .type_params
            .iter()
            .map(|var| (var.id().clone(), var.bound()))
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
            ty: body,
            gives,
            param,
            ordered: ty.ordered,
        });
        self.defs[id.0].kind = Some(found.clone());
        Some(found)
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
                Imported::Unit(_) | Imported::Nothing => {
                    self.not_a_kind(name, found, span);
                    return None;
                }
            };
        }
        match self.scopes.bindings[id.0].def {
            Some(def) if self.defs[def.0].form == DefForm::Kind => Some(def),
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
                let start = syntax
                    .params()
                    .map_or(arrow.text_range().start(), |params| {
                        params.syntax().text_range().end()
                    });
                (
                    Span::new(self.file, TextRange::new(start, arrow.text_range().end())),
                    ":",
                )
            }
            (None, Some(body)) => (
                Span::new(
                    self.file,
                    TextRange::new(
                        arrow.text_range().start(),
                        body.syntax().text_range().start(),
                    ),
                ),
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

    /// Checks that `syntax`, a `defkind`, of type `ty`, takes what a kind
    /// takes: a definition's name, a `String`, and its body, a callable of
    /// no arguments; or, keyed on an enum, the member between them, which
    /// is not built yet.
    pub(crate) fn check_kind_shape(&mut self, syntax: &FnDef, ty: &FnTy) {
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
        if ty.params.len() == 3 && matches!(ty.params[1].ty.unfold(), Ty::Type(_)) {
            self.not_built(syntax.syntax(), "kinds keyed on an enum");
            return;
        }
        if ty.params.len() != 2 {
            let span = syntax.params().map_or_else(
                || self.span(syntax.syntax()),
                |params| self.span(params.syntax()),
            );
            self.report(
                Diagnostic::error(
                    format!(
                        "a kind takes a definition's name and its body, but this takes {}",
                        match ty.params.len() {
                            0 => "nothing".to_owned(),
                            1 => "1 parameter".to_owned(),
                            n => format!("{n} parameters"),
                        }
                    ),
                    span,
                )
                .with_note("a kind is written `defkind test<R>(name: String, body: () -> R)`")
                .with_note(
                    "what a definition says to its kind beyond its body is said with properties",
                ),
            );
            return;
        }
        let (name, body) = (&ty.params[0], &ty.params[1]);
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
            let span = at(self, 1);
            self.report(
                Diagnostic::error(
                    "a kind's last parameter is the definition's body, a callable that takes no arguments",
                    span,
                )
                .with_note("write its type `() -> R` for a kind whose definitions can be ordered, or `Thunk<R>` for one whose definitions are unordered"),
            );
        }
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
        let (Some(kind), Some(block), Some(KindHead::Name(head))) = (
            self.defs[id.0].kind.clone(),
            syntax.body(),
            syntax.as_kinded().and_then(|kinded| kinded.kind()),
        ) else {
            return Typed::ERROR;
        };
        // The kind, read as a callee is, so that a generic one can be.
        let head_span = self.span(head.syntax());
        let outer = self.generic_ok.replace(head_span.range);
        let callee = self.name_ref(&head);
        self.generic_ok = outer;
        let (Some(callee_node), Ty::Function(kind_ty)) = (callee.node, callee.ty.unfold().clone())
        else {
            return Typed::ERROR;
        };
        let callee_binding = head
            .text()
            .and_then(|text| self.scopes.lookup(&text))
            .map(|(binding, _)| binding);
        if let Some(def) = callee_binding.and_then(|binding| self.scopes.bindings[binding.0].def) {
            self.note_def_call(def);
        }

        // The definition's name, as its kind is given it.
        let Some(name) = syntax.as_kinded().and_then(|kinded| kinded.full_name()) else {
            return Typed::ERROR;
        };
        let name_node = self.add(NodeKind::Const(Value::String(name.into())), span);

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
        let map: HashMap<DeclId, Ty> = kind_ty
            .type_params
            .iter()
            .map(|var| {
                let ty = match found.remove(var.id()) {
                    Some(candidates) if !candidates.is_empty() => {
                        Ty::union(candidates.into_iter().map(|(ty, _)| ty))
                    }
                    _ => var.bound(),
                };
                (var.id().clone(), ty)
            })
            .collect();
        let function = crate::infer::instance(&kind_ty, &map);
        let given = [GivenArg::Value(Ty::String), GivenArg::Value(body_given)];
        let throws = self.call_throws(&function, &given, callee_binding);
        let stepped = self.call_ordered(&function, &given, false, span);
        let name_slot = self.slot(name_node);
        let body_slot = self.slot(body_node);
        let args = vec![
            Some(self.slot_ref(name_slot)),
            Some(self.slot_ref(body_slot)),
        ];
        let node = self.add(
            NodeKind::Call {
                callee: callee_node,
                args,
            },
            span,
        );
        self.mark_fails(node, throws);
        let typed = Typed::new(node, function.result.clone());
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
        if expr.fn_token().is_some() {
            self.report(
                Diagnostic::error("a function is named without `fn@`", span)
                    .with_note(
                        "`fn` is the plain kind: its definitions are named by their names alone",
                    )
                    .with_suggestion("name the function alone", span, name::display(&name)),
            );
            return Typed::ERROR;
        }
        let Some(head) = expr.kind() else {
            return Typed::ERROR;
        };
        let KindHead::Name(kind) = &head else {
            return self.not_built(expr.syntax(), "kinds keyed on an enum");
        };
        let Some(kind) = kind.text() else {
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
            if let Some(similar) = similar(&key, known.iter().map(|other| &**other)) {
                diagnostic = diagnostic.with_possible_suggestion(
                    format!("a definition with a similar name exists: `{similar}`"),
                    span,
                    similar,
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
}
