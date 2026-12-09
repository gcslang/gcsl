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
use gcsl2_syntax::SyntaxToken;
use gcsl2_syntax::ast::{FnDef, KindHead, KindedName, kinded_key};
use gcsl2_syntax::name;

use crate::block::BindingId;
use crate::expr::quoted;
use crate::function::{DefForm, DefId, KindBody};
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

    /// `test@boots`: a definition of a kind, by its kind and its name.
    /// Found as any name is, by its kinded key. Using one is not built
    /// yet, which is reported.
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
        let Some((id, _)) = self.lookup(&key) else {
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
        self.note_occurrence(span, id, crate::facts::Access::Read);
        self.scopes.bindings[id.0].read = true;
        self.not_built(expr.syntax(), "uses of a kind's definitions")
    }
}
