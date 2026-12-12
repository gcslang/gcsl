//! Taking top-level function answers while checking a caller or linking
//! a program. Keep independent calls as edges. Replay their dependencies
//! in completion order only when the program needs them. An answer can
//! also contain code checked in place, which must be available to callers.

use std::sync::Arc;

use super::{DefBody, DefId, DefState, Dependency, MAX_NESTED_DEFINITIONS};
use crate::{CheckedDefinition, Checker, Definition, Stopped, Ty};

/// Replay one edge at a time. Members of a recursive group share the same
/// completion list, so pushing all their remaining edges at each descent
/// could put a quadratic number of pending visits on the stack.
struct Replay {
    id: DefId,
    answer: Arc<CheckedDefinition>,
    pending: std::ops::Range<usize>,
}

impl Replay {
    fn new(id: DefId, answer: Arc<CheckedDefinition>, caller: bool) -> Self {
        let checked = &answer.computation.checked;
        // A definition only needs the prefix through the last dependency
        // checked in context. The member itself is already installed and
        // must not extend that prefix.
        let end = if caller {
            checked
                .iter()
                .rposition(|dep| !dep.deferred && dep.id != id)
                .map_or(0, |i| i + 1)
        } else {
            checked.len()
        };
        Self {
            id,
            answer,
            pending: 0..end,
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
        self.replay(id, answer);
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
            Ok(found) => {
                found.filter(|answer| answer.takeable(self.entry_file.is_some(), self.unlinked()))
            }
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

    /// Install each signature before following its dependencies. Finish
    /// in postorder so diagnostics and editor facts keep their order.
    fn replay(&mut self, root: DefId, answer: Arc<CheckedDefinition>) {
        let caller = self.answering && self.answering_unit.is_none();
        self.install_answer(root, &answer);
        let mut current = Replay::new(root, answer, caller);
        let mut parents: Vec<Replay> = Vec::new();
        let mut same_completion = false;
        while !self.stopped {
            let Some(index) = current.pending.next() else {
                self.finish_answer(current.id, &current.answer, same_completion);
                let Some(parent) = parents.pop() else { break };
                // With no intervening work, the shared binding changes
                // have just been applied by the member we finished.
                same_completion = parent.pending.is_empty()
                    && Arc::ptr_eq(&parent.answer.computation, &current.answer.computation);
                current = parent;
                continue;
            };
            let id = current.answer.computation.checked[index].id;
            if !matches!(self.defs[id.0].state, DefState::Unchecked) {
                continue;
            }
            if self.nesting() >= MAX_NESTED_DEFINITIONS {
                self.ensure_checked(id, None);
                continue;
            }
            let Some(answer) = self.answer_for(id) else {
                if !self.stopped {
                    self.check_definition(id);
                }
                continue;
            };
            self.install_answer(id, &answer);
            let mut child = Replay::new(id, answer, caller);
            if Arc::ptr_eq(&current.answer.computation, &child.answer.computation)
                && child.pending.end >= current.pending.end
            {
                // These members have the same completion list. Everything
                // through this member is installed. The child visits the
                // entire remaining suffix before either can finish.
                child.pending.start = current.pending.start;
                current.pending.start = current.pending.end;
            }
            parents.push(current);
            current = child;
        }
    }

    fn install_answer(&mut self, id: DefId, answer: &Arc<CheckedDefinition>) {
        let state = match &answer.result {
            Ok(ty) => {
                let global = self.external_global();
                self.linked.insert(global, (id, answer.clone()));
                DefState::Checked {
                    body: DefBody::Answered(global),
                    ty: ty.clone(),
                }
            }
            Err(ty) => DefState::Failed { ty: ty.clone() },
        };
        // The binding holds the declaration's value. For a property this
        // differs from the signature used to check its arguments.
        let ty = answer.ty.clone().unwrap_or(Ty::Error);
        self.log_def(id);
        let def = &mut self.defs[id.0];
        def.state = state;
        def.kind = answer.kind.clone();
        def.reads = answer.reads.clone();
        if let Some(defaults) = &answer.defaults {
            self.property_defaults.insert(id, defaults.clone());
        }
        let binding = def.binding;
        self.scopes.bindings[binding.0].declared = ty.clone();
        self.scopes.bindings[binding.0].current.ty = ty;
    }

    fn finish_answer(&mut self, id: DefId, answer: &CheckedDefinition, same_completion: bool) {
        if self.answering {
            self.checked_top_level.push(Dependency {
                id,
                deferred: answer.defer,
            });
            self.propagate_throws();
            return;
        }
        let computation = &answer.computation;
        self.note_field_links(&computation.links);
        self.replay_reports(&answer.diagnostics, &answer.once);
        // Resolving a field link can itself check a unit and change its
        // bindings. Always merge again in that case.
        if !same_completion
            || computation
                .links
                .iter()
                .any(|link| matches!(link, crate::Link::Field { .. }))
        {
            for &(id, read, assigned, current_read) in &computation.flags {
                let binding = &mut self.scopes.bindings[id.0];
                binding.read |= read;
                binding.assigned |= assigned;
                binding.current.read |= current_read;
            }
            self.excused.extend(computation.excused.iter().copied());
            for (mention, at) in &computation.mentions {
                self.mentions.entry(*mention).or_insert(*at);
            }
        }
        let definition = self.checking_definition();
        self.extern_uses.extend(
            answer
                .externs
                .iter()
                .map(|found| (definition, found.clone())),
        );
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
    use std::collections::HashSet;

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
    fn recursive_members_share_work_but_replay_only_their_own_dependencies() {
        let (declared, unit, file) = answer_fixture(
            "fn root(): Int { a() + leaf() }\nfn a(): Int { root() }\nfn leaf(): Int { 3 }\nroot()",
        );
        let ids = declared.definitions();
        let mut provider = OncePerDefinition::default();
        let leaf = declared.check_definition(ids[2], None).unwrap().unwrap();
        provider.answers.definitions.insert(ids[2], Arc::new(leaf));
        let group = declared
            .check_group(&ids[..2], Some(&provider.answers))
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&group[0].computation, &group[1].computation));
        for (id, answer) in ids.iter().copied().zip(group) {
            provider.answers.definitions.insert(id, Arc::new(answer));
        }
        // Completion order is a, leaf, root. The root itself must not
        // force an independent caller to replay the trailing leaf.
        let root = provider.answers.definitions[&ids[0]].clone();
        assert_eq!(Replay::new(DefId(ids[0].0), root, true).pending, 0..1);
        let checked = declared.check_program(unit, file, Some(&provider));
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        assert!(checked.program.is_some());
        assert_eq!(provider.asked.borrow().len(), 3);
    }

    #[test]
    fn many_callees_stay_in_first_use_order_without_duplicate_or_self_edges() {
        use std::fmt::Write;
        let mut source = String::from("fn root() { [");
        for i in (0..48).rev() {
            write!(source, "f{i}(), ").unwrap();
        }
        source.push_str("`f3`(), root(), f47()] }\n");
        for i in 0..48 {
            writeln!(source, "fn f{i}() {{ {i} }}").unwrap();
        }
        let (declared, _, _) = answer_fixture(&source);
        let definitions = declared.definitions();
        assert_eq!(definitions.len(), 49);
        let expected: Vec<_> = definitions[1..].iter().rev().copied().collect();
        assert_eq!(declared.callees(definitions[0]), expected);
        assert_eq!(declared.callees_of(definitions[0]).as_ref(), expected);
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
            let computation = &answer.computation;
            assert!(
                computation
                    .checked
                    .iter()
                    .all(|dependency| dependency.deferred)
            );
            assert_eq!(computation.checked.len(), count);
            assert_eq!(computation.links.len(), count);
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
        let mut provider = OncePerDefinition {
            asked: Default::default(),
            answers,
        };
        let checked = declared.check_program(unit, file, Some(&provider));
        assert_eq!(provider.asked.borrow().len(), 3);
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        assert!(checked.program.is_some());

        // Checking b in place also reads a, while a's replay is pending.
        provider.asked.get_mut().clear();
        provider.answers.definitions.remove(&ids[2]);
        let checked = declared.check_program(unit, file, Some(&provider));
        assert_eq!(provider.asked.borrow().len(), 3);
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        assert!(checked.program.is_some());
    }
}
