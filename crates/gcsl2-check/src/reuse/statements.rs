//! Keep the statement facts of disconnected groups of directories.
//!
//! A fresh checker still handles every statement of an affected group,
//! including any cycles and all reads of enclosing scopes. No mutable
//! checker state, binding versions, slots or code cross the edit.
//! This is narrower than definition reuse. A read of a unit can affect
//! its warnings, so imports and nonempty enclosing scopes join groups in
//! *both* directions. A shared empty directory has no names or statements.
//! A root containing only public helper functions can instead be rechecked
//! alongside each group, provided its own facts stay identical.

use std::collections::BTreeMap;
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, FileId};

use super::{Baseline, Declared, ProgramAnswers, UnitId};
use crate::facts::{Facts, ProgramFacts, ScopeAt, SymbolKey};
use crate::{Answers, Checker, Definition};

/// The result of checking an unlinked module for an editor.
pub struct ModuleAnalysis {
    /// Problems in the same order as a whole-program check.
    pub diagnostics: Vec<Diagnostic>,
    /// All facts, including any taken from an earlier analysis.
    pub facts: Option<ProgramFacts>,
    /// The single complete analysis to retain for later edits.
    pub baseline: Arc<Baseline>,
    /// How many nonempty units supplied their earlier statement facts.
    pub reused_units: usize,
}

pub(super) struct Statements {
    groups: Groups,
    /// Group zero contains the shared facts, including prelude statics.
    parts: Vec<Arc<Facts>>,
    /// Exactly the answers the full check actually took, by definition.
    taken: BTreeMap<usize, Arc<Facts>>,
}

struct Groups {
    units: Vec<UnitId>,
    by_unit: Vec<usize>,
    count: usize,
    helpers: Option<UnitId>,
}

impl Groups {
    fn new(declared: &Declared, units: &[UnitId]) -> Option<Self> {
        let modules = &declared.modules;
        if !modules.standard_replacements.is_empty()
            || declared
                .impls
                .iter()
                .any(|info| !info.prelude && info.unit.is_none_or(|unit| !modules.is_library(unit)))
            || units.len() < 2
        {
            return None;
        }
        // This scope cannot read a child or have a private name whose
        // use by another file could change an unused-name warning. Keep
        // ordinary functions only. In particular, no values, methods,
        // imports, generic instances or effects in the enclosing scope.
        let helpers = units.iter().copied().find(|&id| {
            let unit = modules.unit(id);
            unit.parent.is_none()
                && !modules.is_library(id)
                && !declared.units[id.index()].declarations.order.is_empty()
                && modules.units().any(|(_, child)| child.parent == Some(id))
                && unit.files.iter().all(|file| {
                    file.parse.root().statements().all(|stmt| {
                        matches!(stmt, gcsl2_syntax::ast::Stmt::FnDef(def)
                            if def.prefix().is_none() && def.let_token().is_none()
                                && def.extern_token().is_none() && def.type_params().is_none())
                    })
                })
        });
        let mut edges = vec![Vec::new(); declared.units.len()];
        let mut join = |a: UnitId, b: UnitId| {
            edges[a.index()].push(b);
            edges[b.index()].push(a);
        };
        for (id, unit) in modules.units() {
            if modules.is_library(id) {
                continue;
            }
            if unit
                .files
                .iter()
                .any(|f| f.prelude.is_some() || modules.unit_of(f.file) != Some(id))
            {
                return None;
            }
            // An empty parent may itself have a nonempty parent.
            let mut above = unit.parent;
            while let Some(parent) = above {
                if !declared.units[parent.index()].declarations.order.is_empty() {
                    if Some(parent) != helpers {
                        join(id, parent);
                    }
                    break;
                }
                above = modules.unit(parent).parent;
            }
        }
        for (at, target) in modules.targets() {
            let owner = modules.unit_of(at.file)?;
            if Some(owner) == helpers || Some(target) == helpers {
                return None;
            }
            match (modules.is_library(owner), modules.is_library(target)) {
                (false, false) => join(owner, target),
                (true, true) => {}
                _ => return None,
            }
        }
        // Include dependencies discovered by name resolution independently
        // of the import graph, just as definition reuse does.
        let graph = declared.graph.as_ref()?;
        for (index, callees) in graph.callees.iter().enumerate() {
            let Some(callees) = callees else { continue };
            let Some(unit) = declared.defs[index].unit() else {
                continue;
            };
            for callee in callees.iter() {
                if let Some(other) = declared.defs[callee.0].unit()
                    && other != unit
                    && !modules.is_library(other)
                    && Some(other) != helpers
                {
                    if Some(unit) == helpers {
                        return None;
                    }
                    join(unit, other);
                }
            }
        }
        let mut by_unit = vec![0; edges.len()];
        let mut count = 1;
        for &id in units {
            if by_unit[id.index()] != 0 || declared.units[id.index()].declarations.order.is_empty()
            {
                continue;
            }
            let mut pending = vec![id];
            by_unit[id.index()] = count;
            while let Some(unit) = pending.pop() {
                for &next in &edges[unit.index()] {
                    if by_unit[next.index()] == 0 {
                        by_unit[next.index()] = count;
                        pending.push(next);
                    }
                }
            }
            count += 1;
        }
        (count > 2 + usize::from(helpers.is_some())).then(|| Self {
            units: units.to_vec(),
            by_unit,
            count,
            helpers,
        })
    }

    /// Each place belongs to its source file. A link is owned by the
    /// group of its fields. Never ascribe a shared field to one group.
    fn split(&self, declared: &Declared, facts: &mut Facts) -> Option<Vec<Arc<Facts>>> {
        let group = |file: FileId| {
            declared
                .modules
                .unit_of(file)
                .map_or(0, |id| self.by_unit[id.index()])
        };
        let key = |symbol: &SymbolKey| match symbol {
            SymbolKey::At { span, .. } => group(span.file),
            SymbolKey::ImplicitMember { family, .. } => group(family.file),
            SymbolKey::BuiltIn(_) => 0,
        };
        // Validate before moving anything. A whole analysis whose fields
        // cross groups can still publish its original facts unchanged.
        if facts.links.iter().any(|(a, b)| key(a) != key(b))
            || facts
                .cold
                .iter()
                .any(|item| group(item.span.file) != key(&item.field))
            || facts.symbols.iter().any(|item| {
                let owner = key(&item.key);
                item.declared.iter().any(|span| group(span.file) != owner)
            })
        {
            return None;
        }
        let mut parts = vec![Facts::default(); self.count];
        let Facts {
            occurrences,
            more,
            links,
            cold,
            symbols,
            enum_families,
            types,
            hints,
            impls,
            calls,
            evaluations,
            kinds,
            scopes,
            units,
            receivers,
            expected,
            cases,
        } = std::mem::take(facts);
        // Only declaration facts can have these.
        assert!(impls.is_empty() && units.is_empty());
        for item in occurrences {
            parts[group(item.span.file)].occurrences.push(item);
        }
        for item in more {
            parts[group(item.span.file)].more.push(item);
        }
        for item in links {
            let owner = key(&item.0);
            parts[owner].links.push(item);
        }
        for item in cold {
            let owner = group(item.span.file);
            parts[owner].cold.push(item);
        }
        for item in symbols {
            let owner = key(&item.key);
            parts[owner].symbols.push(item);
        }
        for item in enum_families {
            parts[key(&item.0)].enum_families.push(item);
        }
        for item in types {
            parts[group(item.0.file)].types.push(item);
        }
        for item in hints {
            parts[group(item.at.file)].hints.push(item);
        }
        for item in calls {
            parts[group(item.span.file)].calls.push(item);
        }
        for item in evaluations {
            parts[group(item.span.file)].evaluations.push(item);
        }
        for item in kinds {
            parts[group(item.name.file)].kinds.push(item);
        }
        for item in scopes {
            let owner = match item.at {
                ScopeAt::Unit(index) => self.by_unit[index as usize],
                ScopeAt::Block(span) => group(span.file),
                ScopeAt::BuiltIn | ScopeAt::Prelude => 0,
            };
            parts[owner].scopes.push(item);
        }
        for item in receivers {
            parts[group(item.span.file)].receivers.push(item);
        }
        for item in expected {
            parts[group(item.block.file)].expected.push(item);
        }
        for item in cases {
            parts[group(item.at.file)].cases.push(item);
        }
        Some(parts.into_iter().map(Arc::new).collect())
    }

    // Effects have whole-program ordering. Library code checked on demand
    // can likewise contribute shared facts. Leave both to the full pass.
    fn local(&self, checker: &Checker<'_>, active: &[bool]) -> bool {
        let local = |id: UnitId| self.by_unit[id.index()] != 0 && active[self.by_unit[id.index()]];
        checker.file_lines.is_empty()
            && !checker.too_deep
            && checker.diagnostics.len() == 0
            && checker
                .defs
                .changed()
                .all(|(_, def)| def.unit().is_some_and(local))
            && checker
                .units
                .changed()
                .all(|(index, _)| active[self.by_unit[index]])
    }
}

impl Declared {
    /// Whether the editor can wait to ask for this definition until it
    /// needs a whole check. Its group is unchanged and the previous check
    /// found no separate answer for it, as for a function capturing a
    /// binding of its directory. This is a scheduling hint only. A failed
    /// reuse attempt must still ask for every deferred definition.
    pub fn defer_definition(&self, definition: Definition) -> bool {
        let Some(reused) = &self.reused else {
            return false;
        };
        let (Some(active), Some(saved), Some(unit)) = (
            &reused.active_groups,
            &reused.base.statements,
            self.defs[definition.0].unit(),
        ) else {
            return false;
        };
        !active[saved.groups.by_unit[unit.index()]]
            && !reused.base.answers.contains_key(&definition)
    }

    /// Check a whole unlinked module and retain its answers for an editor.
    /// A failed independence check always uses the ordinary whole check.
    pub fn analyze_session(
        self: &Arc<Self>,
        units: &[UnitId],
        answers: &dyn Answers,
        found: &ProgramAnswers,
    ) -> ModuleAnalysis {
        self.try_reuse_session(units, answers)
            .unwrap_or_else(|| self.analyze_full_session(units, answers, found))
    }

    /// Check the active groups, if any groups can be reused. If this
    /// fails or checking needed a deferred answer, use
    /// [`Self::analyze_full_session`] with the complete set of answers.
    pub fn try_reuse_session(
        self: &Arc<Self>,
        units: &[UnitId],
        answers: &dyn Answers,
    ) -> Option<ModuleAnalysis> {
        let reused = self.reused.as_ref()?;
        let saved = reused.base.statements.as_ref()?;
        if saved.groups.units != units {
            return None;
        }
        let active = reused.active_groups.as_ref()?;
        let (facts, reused_units) = saved.after_edit(self, answers, active)?;
        Some(ModuleAnalysis {
            diagnostics: Vec::new(),
            facts: Some(facts),
            baseline: reused.base.clone(),
            reused_units,
        })
    }

    /// Check every unit, including any left out of a failed reuse attempt.
    pub fn analyze_full_session(
        self: &Arc<Self>,
        units: &[UnitId],
        answers: &dyn Answers,
        found: &ProgramAnswers,
    ) -> ModuleAnalysis {
        let mut checker = Checker::over(self, None, false);
        checker.answers = Some(answers);
        checker.check_unit_set(units);
        if self.reused.is_none()
            && self.unlinked
            && self.facts.is_some()
            && let Some(groups) = Groups::new(self, units)
            && groups.local(&checker, &vec![true; groups.count])
        {
            let taken = std::mem::take(&mut checker.recorder.as_mut().expect("recording").taken);
            let mut facts = checker.program_facts().expect("recording");
            let statements = if let Some(parts) = groups.split(self, &mut facts.program) {
                facts.answers.extend(parts.iter().cloned());
                facts.answers.extend(taken.values().cloned());
                Some(Statements {
                    groups,
                    parts,
                    taken,
                })
            } else {
                facts.answers.extend(taken.into_values());
                None
            };
            return ModuleAnalysis {
                diagnostics: Vec::new(),
                facts: Some(facts),
                baseline: self.baseline_with(found, statements),
                reused_units: 0,
            };
        }
        ModuleAnalysis {
            diagnostics: checker.diagnostics.finish(),
            facts: checker.program_facts(),
            baseline: self.baseline(found),
            reused_units: 0,
        }
    }
}

impl Statements {
    /// A plan to recheck the dirty groups, if at least one can be skipped.
    pub(super) fn active_groups(
        &self,
        dirty: &std::collections::HashSet<UnitId>,
    ) -> Option<Vec<bool>> {
        let groups = &self.groups;
        let mut active = vec![false; groups.count];
        active[0] = true;
        if let Some(root) = groups.helpers {
            if dirty.contains(&root) {
                return None;
            }
            active[groups.by_unit[root.index()]] = true;
        }
        for unit in dirty {
            active[groups.by_unit[unit.index()]] = true;
        }
        active.contains(&false).then_some(active)
    }

    fn after_edit(
        &self,
        declared: &Arc<Declared>,
        answers: &dyn Answers,
        active: &[bool],
    ) -> Option<(ProgramFacts, usize)> {
        let groups = &self.groups;
        let mut skipped = 0;
        let mut check = Vec::new();
        for &unit in &groups.units {
            if active[groups.by_unit[unit.index()]] {
                check.push(unit);
            } else if !declared.units[unit.index()].declarations.order.is_empty() {
                skipped += 1;
            }
        }
        debug_assert!(skipped > 0);
        let mut checker = Checker::over(declared, None, false);
        checker.answers = Some(answers);
        checker.check_unit_set(&check);
        if !groups.local(&checker, active) {
            return None;
        }
        let mut taken = std::mem::take(&mut checker.recorder.as_mut()?.taken);
        let mut facts = checker.program_facts()?;
        let mut parts = groups.split(declared, &mut facts.program)?;
        if parts[0] != self.parts[0] {
            return None;
        }
        if let Some(root) = groups.helpers {
            let index = groups.by_unit[root.index()];
            if parts[index] != self.parts[index] {
                return None;
            }
        }
        for (index, part) in parts.iter_mut().enumerate() {
            if !active[index] {
                if **part != Facts::default() {
                    return None;
                }
                *part = self.parts[index].clone();
            }
        }
        for (&index, facts) in &self.taken {
            let unit = declared.defs[index].unit()?;
            if !active[groups.by_unit[unit.index()]] {
                taken.insert(index, facts.clone());
            }
        }
        facts.answers = parts.into_iter().chain(taken.into_values()).collect();
        Some((facts, skipped))
    }
}
