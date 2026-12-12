//! Reuse across edits to ordinary function bodies and binding values in a module.
//!
//! Definition and binding numbers belong to a particular declaration.
//! Reuse is possible without relocation when all the tables still line
//! up and no file the answer can see has moved. Keep a single complete
//! analysis as a basis, even across many edits. Never build a chain of
//! prior answers, or use an old body in a linked program.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gcsl2_syntax::{Parse, ast::Stmt};

use crate::{CheckedDefinition, Declared, Definition, ProgramAnswers, UnitId};

mod statements;
pub use statements::ModuleAnalysis;

/// One unlinked analysis with the declarations that own its type meanings.
/// Retain those meanings for exactly as long as we might read its answers.
pub struct Baseline {
    declared: Arc<Declared>,
    answers: HashMap<Definition, Arc<CheckedDefinition>>,
    statements: Option<statements::Statements>,
}

pub(crate) struct Reused {
    base: Arc<Baseline>,
    dirty: HashSet<UnitId>,
    active_groups: Option<Vec<bool>>,
}

impl Declared {
    /// What another module analysis may try to reuse. Reused answers
    /// always come from the same original snapshot.
    pub fn baseline(self: &Arc<Self>, answers: &ProgramAnswers) -> Arc<Baseline> {
        self.baseline_with(answers, None)
    }

    fn baseline_with(
        self: &Arc<Self>,
        answers: &ProgramAnswers,
        statements: Option<statements::Statements>,
    ) -> Arc<Baseline> {
        if let Some(reused) = &self.reused {
            return reused.base.clone();
        }
        Arc::new(Baseline {
            declared: self.clone(),
            answers: answers.definitions.clone(),
            statements,
        })
    }

    /// Try to reuse answers from a previous analysis. When an edit can
    /// affect global declarations or renumber any table, start afresh.
    pub fn reuse_from(&mut self, base: &Arc<Baseline>) {
        let old = &base.declared;
        if !self.unlinked
            || !old.unlinked
            || self.facts.is_none()
            || old.facts.is_none()
            || self.file != old.file
            || !std::ptr::eq(
                &**self.files[&self.file].green(),
                &**old.files[&old.file].green(),
            )
            || self.defs.len() != old.defs.len()
            || self.bindings.len() != old.bindings.len()
            || self.bindings.iter().zip(old.bindings.iter()).any(|(a, b)| {
                a.name != b.name || a.name_span.file != b.name_span.file || a.def != b.def
            })
            || self.defs.iter().zip(old.defs.iter()).any(|(a, b)| {
                a.file() != b.file() || a.unit() != b.unit() || a.binding() != b.binding()
            })
        {
            return;
        }
        let mut dirty = HashSet::new();
        if !self.modules.same_layout(
            &old.modules,
            |a, b| {
                if std::ptr::eq(&**a.parse.green(), &**b.parse.green()) {
                    return true;
                }
                let Some(unit) = self.modules.unit_of(a.file) else {
                    return false;
                };
                dirty.insert(unit);
                !self.modules.is_library(unit) && same_declarations(&a.parse, &b.parse)
            },
            false,
        ) {
            return;
        }
        // A file can see its enclosing directories, imported units (even
        // through re-exports), and any file of its own unit. A dependency
        // may be a failed lookup, so walk visibility, not only successful
        // reads. Follow cycles once. No source positions in clean units
        // need translating.
        let mut users: Vec<Vec<UnitId>> = vec![Vec::new(); self.units.len()];
        for (id, unit) in self.modules.units() {
            if let Some(parent) = unit.parent {
                users[parent.index()].push(id);
            }
            for file in &unit.files {
                // An explicit file import can load a member of a
                // directory as a separate unit too. Its spans then have
                // two owners and unit_of can identify only one. Neither
                // the edit nor the import edges would be unambiguous.
                if self.modules.unit_of(file.file) != Some(id) {
                    return;
                }
                if let Some(prelude) = file.prelude {
                    users[prelude.index()].push(id);
                }
            }
        }
        for (span, target) in self.modules.targets() {
            let Some(owner) = self.modules.unit_of(span.file) else {
                return;
            };
            users[target.index()].push(owner);
        }
        let mut pending: Vec<_> = dirty.iter().copied().collect();
        while let Some(unit) = pending.pop() {
            for &user in &users[unit.index()] {
                if dirty.insert(user) {
                    pending.push(user);
                }
            }
        }
        // Method and constructor visibility can cross import boundaries.
        // Also account for edges the syntax walk found independently of
        // imports (including mutually recursive groups).
        for (index, def) in self.defs.iter().enumerate() {
            let Some(unit) = def.unit() else { continue };
            if dirty.contains(&unit) {
                if def.owner.is_some() || def.is_attached() || def.is_kinded() {
                    return;
                }
            } else if self.callees_of(Definition(index)).iter().any(|callee| {
                self.defs[callee.0]
                    .unit()
                    .is_some_and(|u| dirty.contains(&u))
            }) {
                return;
            }
        }
        // A configuration module can consist entirely of bindings. Its
        // independent groups have statement facts but no function answers.
        // Once edits have touched every group, a complete check can
        // become the next baseline instead of retaining an exhausted one.
        let active_groups = base
            .statements
            .as_ref()
            .and_then(|s| s.active_groups(&dirty));
        // Do not keep an exhausted statement baseline alive merely to
        // reuse a helper function. Definition-only analyses can still
        // benefit from any unchanged answer.
        let useful = match &base.statements {
            Some(_) => active_groups.is_some(),
            None => base
                .answers
                .keys()
                .any(|d| self.defs[d.0].unit().is_some_and(|u| !dirty.contains(&u))),
        };
        if useful {
            self.reused = Some(Reused {
                base: base.clone(),
                dirty,
                active_groups,
            });
        }
    }

    /// An independent top-level answer with the same declaration indices
    /// and unchanged syntax throughout its visibility closure.
    pub fn reused_definition(&self, id: Definition) -> Option<Arc<CheckedDefinition>> {
        let reused = self.reused.as_ref()?;
        let unit = self.defs[id.0].unit()?;
        if reused.dirty.contains(&unit) {
            return None;
        }
        reused.base.answers.get(&id).cloned()
    }
}

/// Compare top-level statements outside ordinary bodies and values. A shifted type,
/// method or import could change an identity outside the edited unit.
/// Only ordinary functions and bindings can move in the edited suffix.
fn same_declarations(new: &Parse, old: &Parse) -> bool {
    // Both forms end with the expression being edited. Keep the name,
    // annotation, parameters and any modifiers exactly as written.
    let head = |stmt: &Stmt, value: &gcsl2_syntax::SyntaxNode| {
        let end = value.text_range().start() - stmt.syntax().text_range().start();
        stmt.syntax().text().slice(..end)
    };
    if !new.diagnostics().is_empty() || !old.diagnostics().is_empty() {
        return false;
    }
    let root = old.root();
    let mut earlier = root.statements();
    for now in new.root().statements() {
        let Some(before) = earlier.next() else {
            return false;
        };
        if now.syntax().kind() != before.syntax().kind() {
            return false;
        }
        let moved = now.syntax().text_range() != before.syntax().text_range();
        match (&now, &before) {
            (Stmt::FnDef(a), Stmt::FnDef(b)) if a.prefix().is_none() && b.prefix().is_none() => {
                let (Some(a_body), Some(b_body)) = (a.body(), b.body()) else {
                    return false;
                };
                if head(&now, a_body.syntax()) != head(&before, b_body.syntax()) {
                    return false;
                }
            }
            (Stmt::Binding(a), Stmt::Binding(b))
                if a.prefix().is_none()
                    && b.prefix().is_none()
                    && a.name().is_some()
                    && b.name().is_some() =>
            {
                // The initializer is checked again in the edited unit,
                // together with every unit that might read the new type.
                let (Some(a_value), Some(b_value)) = (a.value(), b.value()) else {
                    return false;
                };
                if head(&now, a_value.syntax()) != head(&before, b_value.syntax()) {
                    return false;
                }
            }
            _ if moved && !matches!(now, Stmt::Binding(_)) => return false,
            _ if now.syntax().text() != before.syntax().text() => return false,
            _ => {}
        }
    }
    earlier.next().is_none()
}
