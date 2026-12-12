//! Taking top-level function answers while checking a caller or linking
//! a program. Keep independent calls as edges. Replay their dependencies
//! in completion order only when the program needs them. An answer can
//! also contain code checked in place, which must be available to callers.

use std::collections::HashSet;
use std::sync::Arc;

use super::{DefBody, DefId, DefState, Dependency, MAX_NESTED_DEFINITIONS};
use crate::{CheckedDefinition, Checker, Definition, Stopped, Ty};

impl CheckedDefinition {
    fn dependencies(&self, caller: bool) -> &[Dependency] {
        if caller {
            let end = self
                .checked
                .iter()
                .rposition(|dep| !dep.deferred)
                .map_or(0, |i| i + 1);
            &self.checked[..end]
        } else {
            &self.checked
        }
    }
}

impl Checker<'_> {
    /// Install the signature before following dependencies so recursive
    /// uses see it. The program also takes diagnostics and editor facts.
    /// A missing or unusable answer is checked in place. A stopped
    /// computation produces no answer.
    pub(crate) fn take_answer(&mut self, id: DefId) -> bool {
        let Some(answer) = self.answer_for(id) else {
            return self.stopped;
        };
        self.install_answer(id, &answer);
        self.take_dependencies(&answer);
        if !self.stopped {
            self.finish_answer(id, &answer);
        }
        true
    }

    /// Ask once, including when the answer cannot be used. A cut stops
    /// the entire answering computation.
    fn answer_for(&mut self, id: DefId) -> Option<Arc<CheckedDefinition>> {
        if id.0 >= self.declared_defs || !self.defs[id.0].is_top_level() || self.group.contains(&id)
        {
            return None;
        }
        let answers = self.answers?;
        let answer = if self.stopped {
            Err(Stopped)
        } else {
            answers.answer(Definition(id.0))
        };
        match answer {
            Ok(found) => found.filter(|answer| answer.takeable(self.entry_file.is_some())),
            Err(Stopped) => {
                self.stopped = true;
                self.log_def(id);
                self.defs[id.0].state = DefState::Failed { ty: None };
                let binding = self.defs[id.0].binding;
                self.scopes.bindings[binding.0].declared = Ty::Error;
                self.scopes.bindings[binding.0].current.ty = Ty::Error;
                None
            }
        }
    }

    /// A long chain must not consume the host stack. The program replays
    /// dependencies in completion order. A definition only needs the
    /// prefix through the last dependency checked in context, so no such
    /// dependency moves ahead of an earlier answer.
    fn take_dependencies(&mut self, root: &CheckedDefinition) {
        enum Work {
            Visit(Dependency),
            Finish(DefId, Arc<CheckedDefinition>),
            Install(DefId, Arc<CheckedDefinition>),
        }
        let caller = self.answering && self.answering_unit.is_none();
        let mut visited = HashSet::new();
        let mut pending = Vec::new();
        for &other in root.dependencies(caller) {
            if !matches!(self.defs[other.id.0].state, DefState::Unchecked) {
                continue;
            }
            pending.push(Work::Visit(other));
            while let Some(work) = pending.pop() {
                if self.stopped {
                    return;
                }
                let dep = match work {
                    Work::Visit(dep) => dep,
                    Work::Finish(id, answer) => {
                        self.finish_answer(id, &answer);
                        continue;
                    }
                    Work::Install(id, answer) => {
                        if matches!(self.defs[id.0].state, DefState::Unchecked) {
                            self.install_answer(id, &answer);
                            self.finish_answer(id, &answer);
                        }
                        continue;
                    }
                };
                let id = dep.id;
                if !matches!(self.defs[id.0].state, DefState::Unchecked) {
                    continue;
                }
                if self.nesting() >= MAX_NESTED_DEFINITIONS {
                    self.ensure_checked(id, None);
                    continue;
                }
                // Custom answer providers can supply a cycle even when
                // the ordinary engine would answer the group together.
                if dep.deferred && !visited.insert(id) {
                    continue;
                }
                let Some(answer) = self.answer_for(id) else {
                    if !self.stopped {
                        self.check_definition(id);
                    }
                    continue;
                };
                if !caller && dep.deferred && answer.defer {
                    pending.push(Work::Install(id, answer.clone()));
                } else {
                    self.install_answer(id, &answer);
                    pending.push(Work::Finish(id, answer.clone()));
                }
                pending.extend(
                    answer
                        .dependencies(caller)
                        .iter()
                        .rev()
                        .copied()
                        .map(Work::Visit),
                );
            }
        }
    }

    fn install_answer(&mut self, id: DefId, answer: &Arc<CheckedDefinition>) {
        let state = match &answer.result {
            Ok(ty) => {
                let global = self.builder.external_global();
                self.linked.insert(global, (id, answer.clone()));
                DefState::Checked {
                    body: DefBody::Answered(global),
                    ty: ty.clone(),
                }
            }
            Err(ty) => DefState::Failed { ty: ty.clone() },
        };
        let ty = match &answer.result {
            Ok(ty) | Err(Some(ty)) => Ty::Function(ty.clone()),
            Err(None) => Ty::Error,
        };
        self.log_def(id);
        let def = &mut self.defs[id.0];
        def.state = state;
        def.reads = answer.reads.clone();
        let binding = def.binding;
        self.scopes.bindings[binding.0].declared = ty.clone();
        self.scopes.bindings[binding.0].current.ty = ty;
    }

    fn finish_answer(&mut self, id: DefId, answer: &CheckedDefinition) {
        if self.answering {
            self.checked_top_level.push(Dependency {
                id,
                deferred: answer.defer,
            });
            self.propagate_throws();
            return;
        }
        self.note_field_links(&answer.links);
        // An expression nested too deeply to check is reported once in a
        // program.
        let reported_too_deep = self.too_deep;
        self.too_deep |= answer.too_deep.is_some();
        for (index, diagnostic) in answer.diagnostics.iter().enumerate() {
            if reported_too_deep && answer.too_deep == Some(index) {
                continue;
            }
            self.report(diagnostic.clone());
        }
        for &(id, read, assigned, current_read) in &answer.flags {
            let binding = &mut self.scopes.bindings[id.0];
            binding.read |= read;
            binding.assigned |= assigned;
            binding.current.read |= current_read;
        }
        self.excused.extend(answer.excused.iter().copied());
        let definition = self.checking_definition();
        self.extern_uses.extend(
            answer
                .externs
                .iter()
                .map(|found| (definition, found.clone())),
        );
        for (mention, at) in &answer.mentions {
            self.mentions.entry(*mention).or_insert(*at);
        }
        // What it learned, as what it reports, is the program's too.
        if let Some(recorder) = &mut self.recorder
            && let Some(facts) = answer.facts()
        {
            recorder.taken.insert(id.0, facts.clone());
        }
        self.propagate_throws();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Answers, Declared, FileId, Modules, PRELUDE_FILE, ProgramAnswers, Unit, UnitFile, UnitId,
    };

    fn answer_fixture(source: &str) -> (Arc<Declared>, UnitId, FileId) {
        let file = FileId::from_index(0);
        let prelude_file = FileId::from_index(1);
        let prelude = PRELUDE_FILE.parse(prelude_file);
        let mut modules = Modules::new();
        let unit = modules.add(Unit {
            name: "test".into(),
            files: vec![UnitFile {
                file,
                parse: gcsl2_syntax::parse(file, source),
                prelude: None,
            }],
            parent: None,
            directory: false,
            declarations: None,
            shared: None,
        });
        let declared = Arc::new(Declared::new(modules, (prelude_file, &prelude)));
        (declared, unit, file)
    }

    #[derive(Default)]
    struct OncePerDefinition {
        asked: std::cell::RefCell<HashSet<Definition>>,
        answers: ProgramAnswers,
    }

    impl Answers for OncePerDefinition {
        fn answer(&self, id: Definition) -> Result<Option<Arc<CheckedDefinition>>, Stopped> {
            assert!(self.asked.borrow_mut().insert(id), "revisited {id:?}");
            self.answers.answer(id)
        }
    }

    #[test]
    fn an_answer_only_links_the_definitions_it_uses_directly() {
        let (declared, unit, file) = answer_fixture(
            "fn root(): Int { left() + right() }
             fn left(): Int { leaf() }
             fn right(): Int { leaf() }
             fn leaf(): Int { 3 }
             root()",
        );
        let mut answers = ProgramAnswers::default();
        let definitions = declared.definitions();
        assert_eq!(definitions.len(), 4);
        for (&id, count) in definitions.iter().rev().zip([0, 1, 1, 2]) {
            let answer = declared
                .check_definition(id, Some(&answers))
                .unwrap()
                .unwrap();
            assert!(answer.checked.iter().all(|dependency| dependency.deferred));
            assert_eq!(answer.checked.len(), count);
            assert_eq!(answer.links.len(), count);
            answers.definitions.insert(id, Arc::new(answer));
        }
        let checked = declared.check_program(unit, file, Some(&answers));
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        assert!(checked.program.is_some());
        // A caller can omit an answer. The leaf must then be checked in
        // place once, even though both branches need it.
        answers.definitions.remove(&definitions[3]);
        let provider = OncePerDefinition {
            answers,
            ..Default::default()
        };
        let checked = declared.check_program(unit, file, Some(&provider));
        assert_eq!(provider.asked.borrow().len(), 4);
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        assert!(checked.program.is_some());
    }

    #[test]
    fn individually_computed_answers_can_form_a_cycle_when_combined() {
        let (declared, unit, file) = answer_fixture(
            "fn root(): Int { a() }\nfn a(): Int { b() }\nfn b(): Int { a() }\nroot()",
        );
        let ids = declared.definitions();
        let mut answers = ProgramAnswers::default();
        // Compute a in place, b using that a, then replace a using b. The
        // ordinary engine groups them, but the public API also allows this.
        for id in [ids[1], ids[2], ids[1], ids[0]] {
            let answer = declared
                .check_definition(id, Some(&answers))
                .unwrap()
                .unwrap();
            answers.definitions.insert(id, Arc::new(answer));
        }
        let provider = OncePerDefinition {
            asked: Default::default(),
            answers,
        };
        let checked = declared.check_program(unit, file, Some(&provider));
        assert_eq!(provider.asked.borrow().len(), 3);
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        assert!(checked.program.is_some());
    }
}
