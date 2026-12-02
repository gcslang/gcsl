//! Checking, as questions with remembered answers: plan steps 7 and 8 of
//! `docs/design/checker-on-the-engine.md`.
//!
//! - [`Program`]: the program a request loaded, an input the request gives
//!   once it has loaded it. An engine serves one program.
//! - [`ProgramDeclared`]: what the program declares, as
//!   [`gcsl2_check::Declared`]: the prelude and every unit declared,
//!   imports bound, traits finished and `impl`s indexed. It is made once,
//!   and shared, read-only, by every computation that checks the
//!   program's code, on any thread.
//! - [`CheckDefinition`]: a top-level definition, checked alone from what
//!   the program declares by a computation of its own: see
//!   [`gcsl2_check::Declared::check_definition`]. Its answer is its type,
//!   what is reported in it, and its body, in a fragment of its own, or
//!   nothing if it cannot be checked alone yet. Definitions checked at once
//!   on several threads give the same answers as on one.
//!
//! A run, and [`check_module`](crate::check_module), ask them for every
//! top-level definition of the program at once, as jobs
//! ([`declare_and_answer`]), and then check the rest of the program on the
//! calling thread, from what the program declares, taking each
//! definition's answer rather than checking it again, and linking its
//! fragment into the program: see [`gcsl2_check::Answers`].
//! [`check_definitions`](crate::check_definitions) asks them alone.

use std::collections::HashMap;
use std::sync::Arc;

use gcsl2_check::{CheckedDefinition, Declared, Definition, Modules};
use gcsl2_diagnostics::FileId;
use gcsl2_engine::{CutShort, Cx, Cycle, Input, Jobs, Question};
use gcsl2_syntax::Parse;

use crate::files::{Env, Front};

/// The program a request loaded: an input, which the request gives once
/// it has loaded the program, before anything asks what it declares.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Program;

/// A program, as the loader gives it.
pub(crate) struct Loaded {
    /// Its units.
    pub(crate) modules: Modules,
    /// The language's prelude, and its file.
    pub(crate) prelude: (FileId, Arc<Parse>),
}

impl Question<Env> for Program {
    type Answer = Option<Arc<Loaded>>;

    fn compute(&self, _: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        // Until a request gives it, there is no program.
        Ok(None)
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("the program a request loaded asks for nothing")
    }
}

impl Input<Env> for Program {}

/// What the program a request loaded declares.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct ProgramDeclared;

impl Question<Env> for ProgramDeclared {
    type Answer = Arc<Declared>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        let loaded = cx
            .ask(&Program)?
            .expect("a request gives its program before asking what it declares");
        let (prelude_file, prelude) = &loaded.prelude;
        Ok(Arc::new(Declared::new(
            loaded.modules.clone(),
            (*prelude_file, prelude),
        )))
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("declaring a program asks only for the program")
    }
}

/// A top-level definition of the program, checked alone.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct CheckDefinition(pub(crate) Definition);

impl Question<Env> for CheckDefinition {
    type Answer = Option<Arc<CheckedDefinition>>;

    /// Checking a body can take much of a thread's stack, as much as
    /// [`gcsl2_check::MAX_CHECK_DEPTH`] allows, about a mebibyte in a
    /// build without optimizations: so with the engine's default budget of
    /// 128, two can be computed one inside another, and a thread needs room
    /// for that and the request. See "Stack depth" in the plan.
    const WEIGHT: usize = 64;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        #[cfg(test)]
        cx.env()
            .definitions_checked
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let declared = cx.ask(&ProgramDeclared)?;
        Ok(declared.check_definition(self.0).map(Arc::new))
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("checking a definition alone asks only for what the program declares")
    }
}

/// Gives the engine the program a request loaded, and asks it what the
/// program declares, and for every top-level definition's answer, as jobs
/// that `jobs` runs: so that a request checks the program from them,
/// taking each definition's answer rather than checking it again. Each is
/// remembered, for any other request to the program.
pub(crate) fn declare_and_answer(
    front: &mut Front,
    jobs: &dyn Jobs,
    loaded: Loaded,
) -> (Arc<Declared>, HashMap<Definition, Arc<CheckedDefinition>>) {
    front.set(&Program, Some(Arc::new(loaded)));
    let declared = front.ask(&ProgramDeclared);
    let questions: Vec<CheckDefinition> = declared
        .definitions()
        .into_iter()
        .map(CheckDefinition)
        .collect();
    let answers = front.ask_all(jobs, &questions);
    let answers: HashMap<Definition, Arc<CheckedDefinition>> = questions
        .into_iter()
        .zip(answers)
        .filter_map(|(question, answer)| Some((question.0, answer?)))
        .collect();
    (declared, answers)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Barrier};
    use std::thread;

    use gcsl2_check::Definition;
    use gcsl2_diagnostics::SourceMap;
    use gcsl2_engine::Sequential;

    use super::{CheckDefinition, Loaded, Program, ProgramDeclared};
    use crate::files::{self, Env, Front};
    use crate::{MemoryHost, Options, load};

    /// A module of three directories, whose definitions call each other
    /// across them, with mistakes in some, and one that reads a field.
    const MODULE: &[(&str, &str)] = &[
        ("/proj/mod.gcsl", "base = 1"),
        (
            "/proj/lib/maths.gcsl",
            "limit = 10\nfn double(x: Int): Int { x * 2 }\nfn wrong(): Int { \"no\" }\nfn twice(x: Int) { double(double(x)) }",
        ),
        (
            "/proj/lib/text.gcsl",
            "fn shout(s: String): String { s + \"!\" }\nfn worse(s: String) { s - 1 }\nfn both(s: String) { shout(shout(s)) + double(1) }",
        ),
        (
            "/proj/app/main.gcsl",
            "import lib\nfn run(): Int { lib.twice(3) + lib.double(1) }\nfn broken() { lib.missing(1) }\nfn reads() { lib.limit }\nfn local() { let y = [1, 2]\n y[0] + undefined }",
        ),
    ];

    /// A request's engine, with the module loaded and given to it.
    fn front() -> Front {
        front_of(MODULE)
    }

    /// A request's engine, with the module of `files` at `/proj` loaded and
    /// given to it.
    fn front_of(files: &[(&str, &str)]) -> Front {
        let host = files.iter().fold(MemoryHost::new(), |host, (path, text)| {
            host.with_file(*path, *text)
        });
        let mut front = Front::new(Env::new(Arc::new(host), Options::new(), &SourceMap::new()));
        let loaded = load::load_module(&front, &Sequential, Path::new("/proj"));
        let prelude = files::language_prelude(&front);
        front.set(
            &Program,
            Some(Arc::new(Loaded {
                modules: loaded.modules,
                prelude,
            })),
        );
        front
    }

    /// The program's top-level definitions.
    fn definitions(front: &Front) -> Vec<Definition> {
        front.ask(&ProgramDeclared).definitions()
    }

    /// What checking `definition` alone gives, to compare: its type and its
    /// diagnostics, shown.
    fn answer(front: &Front, definition: Definition) -> Option<String> {
        front
            .ask(&CheckDefinition(definition))
            .map(|checked| format!("{:?} {:?}", checked.ty, checked.diagnostics))
    }

    /// Every definition's answer, asked one at a time on this thread, of
    /// a new engine.
    fn on_one_thread() -> Vec<Option<String>> {
        let front = front();
        definitions(&front)
            .into_iter()
            .map(|definition| answer(&front, definition))
            .collect()
    }

    #[test]
    fn the_module_has_definitions_with_and_without_mistakes() {
        let answers = on_one_thread();
        assert!(answers.len() >= 10, "{answers:#?}");
        let answered: Vec<&String> = answers.iter().flatten().collect();
        assert!(answered.iter().any(|answer| answer.contains("Error")));
        assert!(answered.iter().any(|answer| answer.ends_with("[]")));
        // `reads` reads a field of `lib`, which only its statements make.
        assert!(answers.iter().any(Option::is_none), "{answers:#?}");
    }

    /// Two threads check different definitions of one program at once, and
    /// each gets what one thread gets.
    #[test]
    fn two_threads_check_different_definitions_at_once() {
        let expected = on_one_thread();
        for _ in 0..20 {
            let front = front();
            let all = definitions(&front);
            let (evens, odds): (Vec<_>, Vec<_>) = all
                .iter()
                .copied()
                .enumerate()
                .partition(|(index, _)| index % 2 == 0);
            let start = Barrier::new(2);
            let (evens, odds) = thread::scope(|scope| {
                let check = |half: Vec<(usize, Definition)>| {
                    let (front, start) = (&front, &start);
                    scope.spawn(move || {
                        start.wait();
                        half.into_iter()
                            .map(|(index, definition)| (index, answer(front, definition)))
                            .collect::<Vec<_>>()
                    })
                };
                let evens = check(evens);
                let odds = check(odds);
                (evens.join().unwrap(), odds.join().unwrap())
            });
            let mut answers = vec![None; all.len()];
            for (index, found) in evens.into_iter().chain(odds) {
                answers[index] = found;
            }
            assert_eq!(answers, expected);
        }
    }

    /// Two threads that need the same definition at once share one
    /// computation of it.
    #[test]
    fn two_threads_needing_one_definition_share_its_answer() {
        for _ in 0..20 {
            let front = front();
            let definition = definitions(&front)[0];
            let start = Barrier::new(2);
            let (first, second) = thread::scope(|scope| {
                let ask = || {
                    scope.spawn(|| {
                        start.wait();
                        front.ask(&CheckDefinition(definition))
                    })
                };
                let first = ask();
                let second = ask();
                (first.join().unwrap(), second.join().unwrap())
            });
            let (first, second) = (first.unwrap(), second.unwrap());
            assert!(Arc::ptr_eq(&first, &second));
            assert_eq!(front.env().definitions_checked.load(Ordering::Relaxed), 1);
        }
    }

    /// Every definition checked many times over, on one thread and on
    /// eight, each in its own order, gives the same answers every time.
    #[test]
    fn checking_on_many_threads_gives_the_same_answers_each_time() {
        let expected = on_one_thread();
        for round in 0..20 {
            let front = front();
            let all = definitions(&front);
            let answers: Vec<Vec<Option<String>>> = thread::scope(|scope| {
                let threads: Vec<_> = (0..8)
                    .map(|thread| {
                        let (front, all) = (&front, &all);
                        scope.spawn(move || {
                            // Each thread starts at another definition.
                            let mut answers = vec![None; all.len()];
                            for step in 0..all.len() {
                                let index = (step + thread + round) % all.len();
                                answers[index] = answer(front, all[index]);
                            }
                            answers
                        })
                    })
                    .collect();
                threads
                    .into_iter()
                    .map(|thread| thread.join().unwrap())
                    .collect()
            });
            for found in answers {
                assert_eq!(found, expected);
            }
            assert_eq!(
                front.env().definitions_checked.load(Ordering::Relaxed),
                all.len()
            );
        }
    }

    /// A definition whose body is nested as deeply as checking allows,
    /// checked alone on a thread of two mebibytes, as a host's thread
    /// usually is: what one computation of [`CheckDefinition`] takes of the
    /// stack, of which its weight allows two at once.
    #[test]
    fn a_definition_nested_to_the_limit_is_checked_on_a_small_thread() {
        // Five units of the checker's budget for each of the parentheses,
        // the negation and the innermost literal, as in the tests of
        // nesting.
        let pairs = (gcsl2_check::MAX_CHECK_DEPTH - 25) / 10;
        let deep = format!("{}1{}", "(-".repeat(pairs), ")".repeat(pairs));
        let main = format!("fn deep(): Int {{ {deep} }}");
        let front = front_of(&[("/proj/mod.gcsl", &main)]);
        let found = thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || {
                let definition = definitions(&front)[0];
                answer(&front, definition)
            })
            .unwrap()
            .join()
            .unwrap();
        assert!(found.is_some_and(|found| found.ends_with("[]")));
    }
}
