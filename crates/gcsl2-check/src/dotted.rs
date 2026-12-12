//! Dotted declarations: `dev.peios.installerd = "hello"`.
//!
//! A dotted declaration declares a field of nested objects. Every dotted
//! declaration in a block whose names start with the same name is one part
//! of one binding of that name, an object: `dev.peios.installerd = "hello"`
//! and `dev.peios.kernel = "there"` declare `dev`, which is `{ peios = {
//! installerd = "hello"; kernel = "there" } }`. A unit's files are one
//! block, so the parts can be in any of them.
//!
//! Each part's value is checked where it is written and kept in a slot of
//! its own. The binding of the first name is declared after its last
//! part, from objects made of those slots, so nothing is computed until it
//! is needed. Code before the last part cannot use it.
//!
//! A part can be any declaration: a field, a definition, as in `fn
//! dev.peios.build() { … }`, which is then a plain function that no
//! object is passed to, or a type, which a type can name through the
//! fields, as `dev.peios.Version`. An import whose last segment holds dots
//! binds a dotted name the same way: `import pkgs/net.busybox.busybox`
//! binds `net.busybox.busybox`. A part declared with `let`, or an import,
//! makes the whole binding private, and every part must agree.

use std::collections::HashMap;
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::ir::{FieldSource, NodeKind, ObjectNode};
use gcsl2_syntax::ast::Stmt;

use crate::block::{BindingId, BindingInfo};
use crate::expr::quoted;
use crate::ty::ObjectTy;
use crate::{Checker, SlotAt, Ty, Typed};

/// The parts of one dotted binding in a block.
pub(crate) struct DottedGroup {
    /// The index of the statement of its last part.
    last: usize,
    /// Whether it is private: a local, or, at a unit's top level, private
    /// to its file.
    private: bool,
    /// Where its first part's first name is.
    span: Span,
    /// Each part checked so far: the names after the first, the slot of
    /// its value, unless it is wrong, its type, and where its last name is.
    parts: Vec<Part>,
    /// Whether it is wrong already, and reported.
    broken: bool,
}

struct Part {
    names: Vec<Arc<str>>,
    slot: Option<SlotAt>,
    ty: Ty,
    span: Span,
    /// Where each of `names` is, if it is a declaration's.
    names_at: Vec<Span>,
}

/// A part of a dotted binding, as written: its names, whether it is
/// private, and where its names are.
pub(crate) struct DottedNames {
    pub(crate) names: Vec<Arc<str>>,
    pub(crate) private: bool,
    pub(crate) first: gcsl2_diagnostics::TextRange,
    pub(crate) last: gcsl2_diagnostics::TextRange,
    /// Where each name is, for a declaration; empty for an import, whose
    /// names are one path.
    pub(crate) ranges: Vec<gcsl2_diagnostics::TextRange>,
}

/// The dotted names `statement` declares, if it is a part of a dotted
/// binding.
pub(crate) fn dotted_names(statement: &Stmt) -> Option<DottedNames> {
    let (prefix, name, private) = match statement {
        Stmt::Binding(binding) => (
            binding.prefix()?,
            binding.name()?,
            binding.let_token().is_some(),
        ),
        Stmt::FnDef(def) => (def.prefix()?, def.name()?, def.let_token().is_some()),
        Stmt::TypeDecl(decl) => (
            decl.prefix()?,
            decl.names().first()?.clone(),
            decl.let_token().is_some(),
        ),
        _ => return None,
    };
    let prefix = prefix.names();
    let first = prefix.first()?.syntax().text_range();
    let mut names = Vec::with_capacity(prefix.len() + 1);
    let mut ranges = Vec::with_capacity(prefix.len() + 1);
    for part in prefix.iter().chain([&name]) {
        names.push(Arc::from(part.text()?));
        ranges.push(part.syntax().text_range());
    }
    Some(DottedNames {
        names,
        private,
        first,
        last: name.syntax().text_range(),
        ranges,
    })
}

impl Checker<'_> {
    /// The dotted bindings among `statements`, each in the file `files`
    /// pairs with it, if they are a unit's, by their first names. A part
    /// whose first name another declaration in the block declares whole is
    /// reported.
    pub(crate) fn dotted_groups(
        &mut self,
        statements: &[Stmt],
        files: Option<&[gcsl2_diagnostics::FileId]>,
    ) -> HashMap<Arc<str>, DottedGroup> {
        let mut groups: HashMap<Arc<str>, DottedGroup> = HashMap::new();
        for (index, statement) in statements.iter().enumerate() {
            if let Some(files) = files {
                self.switch_file(files[index]);
            }
            let Some(dotted) = self.dotted_part(statement) else {
                continue;
            };
            let span = Span::new(self.file, dotted.first);
            let head = dotted.names[0].clone();
            match groups.get_mut(&head) {
                Some(group) => {
                    group.last = index;
                    if group.private != dotted.private && !group.broken {
                        group.broken = true;
                        self.report(
                            Diagnostic::error(
                                format!(
                                    "the parts of {} must all be private, or none",
                                    quoted(&head)
                                ),
                                span,
                            )
                            .with_label(group.span, "another part is declared here")
                            .with_note("a part declared with `let`, or by an import, makes the whole private"),
                        );
                    }
                }
                None => {
                    groups.insert(
                        head,
                        DottedGroup {
                            last: index,
                            private: dotted.private,
                            span,
                            parts: Vec::new(),
                            broken: false,
                        },
                    );
                }
            }
        }
        if groups.is_empty() {
            return groups;
        }
        // A name declared whole and in parts.
        for (index, statement) in statements.iter().enumerate() {
            let whole = match statement {
                Stmt::Binding(binding) if binding.prefix().is_none() => binding.name(),
                Stmt::FnDef(def) if def.prefix().is_none() => def.name(),
                Stmt::TypeDecl(decl) if decl.prefix().is_none() && decl.names().len() == 1 => {
                    decl.names().first().cloned()
                }
                _ => None,
            };
            let Some(whole) = whole else {
                continue;
            };
            let Some(text) = whole.text() else {
                continue;
            };
            let file = files.map_or(self.file, |files| files[index]);
            if let Some(group) = groups.get_mut(text.as_str())
                && !group.broken
            {
                group.broken = true;
                let shown = quoted(&text);
                self.report(
                    Diagnostic::error(
                        format!("{shown} is declared both whole and in parts"),
                        group.span,
                    )
                    .with_label(
                        Span::new(file, whole.syntax().text_range()),
                        format!("{shown} is declared whole here"),
                    )
                    .with_note(format!(
                        "a dotted declaration, as in `{}.name = …`, declares a part of an object, which cannot also be declared whole",
                        gcsl2_syntax::name::display(&text)
                    )),
                );
            }
        }
        groups
    }

    /// The dotted names `statement` declares, if it is a part of a dotted
    /// binding: a dotted declaration, or an import whose last segment holds
    /// dots.
    pub(crate) fn dotted_part(&self, statement: &Stmt) -> Option<DottedNames> {
        self.dotted_part_in(statement, self.file)
    }

    pub(crate) fn dotted_part_in(
        &self,
        statement: &Stmt,
        file: gcsl2_diagnostics::FileId,
    ) -> Option<DottedNames> {
        if let Stmt::Import(import) = statement {
            let path = import.path()?;
            if import.has_from() || import.alias().is_some() {
                return None;
            }
            let target = self
                .modules
                .target(Span::new(file, path.syntax().text_range()))?;
            let name = self.bound_name(&path, Some(target))?;
            if !name.contains('.') {
                return None;
            }
            let range = path.syntax().text_range();
            return Some(DottedNames {
                names: name.split('.').map(Arc::from).collect(),
                private: !import.is_export(),
                first: range,
                last: range,
                ranges: Vec::new(),
            });
        }
        dotted_names(statement)
    }

    /// Checks `statement`, a part of a dotted binding of `groups`, where it
    /// is written, and, if it is the last part, declares the binding.
    /// `index` is the statement's place in its block.
    pub(crate) fn dotted_statement(
        &mut self,
        statement: &Stmt,
        dotted: DottedNames,
        index: usize,
        groups: &mut HashMap<Arc<str>, DottedGroup>,
    ) {
        let span = Span::new(self.file, dotted.last);
        let typed = self.dotted_value(statement, &dotted);
        let slot = typed.node.map(|node| self.slot(node));
        let head = dotted.names[0].clone();
        if let Some(group) = groups.get(&head) {
            let first = group.span;
            self.note_dotted_part(Span::new(self.file, dotted.first), &head, first);
        }
        let Some(group) = groups.get_mut(&head) else {
            return;
        };
        // The parser sees a flat list of names. Constructing and later
        // inspecting the object takes one stack frame per implied object.
        // Each path starts at this block's depth, independently of its
        // siblings and the expression on its right.
        let cost = 4 * (dotted.names.len() - 1);
        if !self.nest(cost, statement.syntax()) {
            group.broken = true;
            return;
        }
        self.depth -= cost;
        group.parts.push(Part {
            names: dotted.names.into_iter().skip(1).collect(),
            slot,
            ty: typed.ty,
            span,
            names_at: dotted
                .ranges
                .iter()
                .skip(1)
                .map(|range| Span::new(self.file, *range))
                .collect(),
        });
        if group.last != index {
            return;
        }
        let group = groups.remove(&head).expect("found above");
        if group.broken {
            return;
        }
        let parts: Vec<&Part> = group.parts.iter().collect();
        let Some(object) = self.dotted_object(&mut head.to_string(), &parts, 0, group.span) else {
            return;
        };
        let slot = object.node.map(|node| self.slot(node));
        let id = BindingId(self.scopes.bindings.len());
        if self.recorder.is_some() {
            let parts: Vec<(&[Arc<str>], &[Span])> = group
                .parts
                .iter()
                .map(|part| (&part.names[..], &part.names_at[..]))
                .collect();
            self.note_dotted(id, &head, &parts, &object.ty);
        }
        let current = self.version(slot, object.ty.clone(), group.span);
        self.scopes.bindings.push(BindingInfo {
            name: head.clone(),
            name_span: group.span,
            local: group.private,
            mut_range: None,
            written: None,
            declared: object.ty,
            current,
            read: group.private,
            assigned: false,
            def: None,
            call_only: None,
            ty_binding: None,
            attached: None,
        });
        self.note_binding(id, false);
        self.declare_name(head.clone(), id, group.private);
        if !group.private {
            self.add_field(head, id, group.span);
        }
    }

    /// The value of a part of a dotted binding, `statement`.
    fn dotted_value(&mut self, statement: &Stmt, dotted: &DottedNames) -> Typed {
        match statement {
            Stmt::Binding(binding) => {
                if let Some(token) = binding.mut_token() {
                    let span = Span::new(self.file, token.text_range());
                    let removed = match token.next_token() {
                        Some(space) if space.kind() == gcsl2_syntax::SyntaxKind::Whitespace => {
                            Span::new(self.file, token.text_range().cover(space.text_range()))
                        }
                        _ => span,
                    };
                    self.report(
                        Diagnostic::error("a part of a dotted declaration cannot be `mut`", span)
                            .with_note("its value is part of an object, made once its last part is declared")
                            .with_suggestion("remove `mut`", removed, ""),
                    );
                }
                let value = binding
                    .value()
                    .map_or(Typed::ERROR, |value| self.expr(&value));
                let Some(annotation) = binding.ty() else {
                    return value;
                };
                let Some(expected) = self.annotation(&annotation) else {
                    return Typed::ERROR;
                };
                let value_span = binding.value().map_or_else(
                    || self.span(binding.syntax()),
                    |value| self.span(value.syntax()),
                );
                match self.convert(value.clone(), &expected, value_span) {
                    Some(converted) => converted,
                    None => {
                        let at = annotation.ty().map_or_else(
                            || self.span(annotation.syntax()),
                            |ty| self.span(ty.syntax()),
                        );
                        let written = self.written_type(&expected, at);
                        self.report(
                            Diagnostic::error(
                                format!(
                                    "this is declared as `{written}`, but its value is {}",
                                    value.ty.with_article()
                                ),
                                value_span,
                            )
                            .with_label(at, format!("declared as `{written}` here")),
                        );
                        Typed {
                            node: None,
                            ty: expected,
                        }
                    }
                }
            }
            Stmt::FnDef(def) => {
                let Some(&id) = self.def_at.get(&self.span(def.syntax())) else {
                    return Typed::ERROR;
                };
                let span = self.span(def.syntax());
                self.dotted_def_value(id, span)
            }
            Stmt::TypeDecl(decl) => {
                let full = dotted
                    .names
                    .iter()
                    .map(|name| &**name)
                    .collect::<Vec<_>>()
                    .join(".");
                let span = self.span(decl.syntax());
                let binding = self
                    .scopes
                    .scopes
                    .last()
                    .and_then(|scope| self.scopes.in_scope(scope, &full))
                    .and_then(|id| self.scopes.bindings[id.0].ty_binding.clone());
                match binding {
                    Some(binding) => self.type_name_value(&binding, &full, span),
                    None => Typed::ERROR,
                }
            }
            Stmt::Import(import) => {
                let target = import
                    .path()
                    .and_then(|path| self.modules.target(self.span(path.syntax())));
                match target {
                    Some(target) => {
                        let span = self.span(import.syntax());
                        self.unit_value(target, span)
                    }
                    None => Typed::ERROR,
                }
            }
            _ => Typed::ERROR,
        }
    }

    /// Build the fields in first-declaration order. Each level borrows
    /// the same parts, looking one name further into their paths. Copying
    /// the remaining names at each step would cost quadratic space.
    fn dotted_object(
        &mut self,
        path: &mut String,
        parts: &[&Part],
        level: usize,
        span: Span,
    ) -> Option<Typed> {
        let mut groups: Vec<Vec<&Part>> = Vec::new();
        let mut by_name = HashMap::new();
        for &part in parts {
            let index = by_name.entry(&part.names[level]).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            groups[*index].push(part);
        }
        let mut fields = Vec::with_capacity(groups.len());
        // Where each field is written, if facts are kept: as the first part
        // that writes it writes it, which is its symbol.
        let mut origins: Vec<(Arc<str>, Arc<[crate::facts::SymbolKey]>)> = Vec::new();
        let prefix = path.len();
        for group in groups {
            let field = group[0].names[level].clone();
            path.push('.');
            path.push_str(&field);
            if self.recorder.is_some()
                && let Some((part, at)) = group
                    .iter()
                    .find_map(|part| Some((part, *part.names_at.get(level)?)))
            {
                let declared = (part.names.len() == level + 1)
                    .then(|| self.dotted_declared(path, at))
                    .flatten();
                let key = match declared {
                    Some(binding) => self.binding_key(binding),
                    None => crate::facts::dotted_key(at, &Arc::from(path.as_str())),
                };
                origins.push((field.clone(), Arc::from([key])));
            }
            let mut whole = group.iter().filter(|part| part.names.len() == level + 1);
            if let Some(first) = whole.next() {
                if let Some(second) = whole.next() {
                    self.report(
                        Diagnostic::error(
                            format!("{} is declared twice", quoted(path)),
                            second.span,
                        )
                        .with_label(first.span, "first declared here"),
                    );
                    return None;
                }
                if let Some(deeper) = group.iter().find(|part| part.names.len() > level + 1) {
                    let shown = quoted(path);
                    self.report(
                        Diagnostic::error(
                            format!("{shown} is declared both whole and in parts"),
                            deeper.span,
                        )
                        .with_label(first.span, format!("{shown} is declared whole here")),
                    );
                    return None;
                }
                fields.push((field, first.slot, first.ty.clone()));
            } else {
                let object = self.dotted_object(path, &group, level + 1, span)?;
                let slot = object.node.map(|node| self.slot(node));
                fields.push((field, slot, object.ty));
            }
            path.truncate(prefix);
        }
        let origins = self.recorder.is_some().then(|| origins.into());
        let ty = Ty::Object(Arc::new(
            ObjectTy::new(
                fields
                    .iter()
                    .map(|(name, _, ty)| (name.clone(), ty.clone()))
                    .collect(),
            )
            .with_origins(origins),
        ));
        let sources: Option<Vec<FieldSource>> = fields
            .iter()
            .map(|(_, slot, _)| slot.map(|slot| FieldSource::Slot(self.slot_ref(slot))))
            .collect();
        let Some(sources) = sources else {
            return Some(Typed { node: None, ty });
        };
        let shape = Arc::new(gcsl2_runtime::Shape::new(
            fields
                .iter()
                .map(|(name, _, _)| crate::ty::field_name(name))
                .collect::<Vec<_>>(),
        ));
        let node = self.add(
            NodeKind::Object(ObjectNode {
                keys: Box::default(),
                dynamic: Vec::new(),
                shape,
                spreads: Vec::new(),
                fields: sources,
                definitions: None,
            }),
            span,
        );
        Some(Typed::new(node, ty))
    }
}
