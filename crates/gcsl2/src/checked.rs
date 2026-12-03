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
//! - [`DefinitionCallees`]: the other top-level definitions a definition
//!   may use, found from its syntax: see
//!   [`gcsl2_check::Declared::callees`].
//!
//! A definition's computation takes each other top-level definition it
//! uses from that one's answer, which it asks for, rather than checking
//! it: so each is checked once, and definitions that use each other, as
//! two that call each other do, are a cycle, which the engine finds
//! wherever it is entered, and none of which has an answer. A runner
//! computes one [`CheckDefinition`] at a time, since two, one inside the
//! other, could overflow a host's thread: one that needs another not known
//! yet is cut short, and asked again once that one is. So it asks for its
//! [`DefinitionCallees`] first, before it checks anything, and a cut there
//! costs it no checking.
//!
//! A run, and [`check_module`](crate::check_module), ask them for every
//! top-level definition of the program at once, as jobs
//! ([`declare_and_answer`]), and then check the rest of the program on the
//! calling thread, from what the program declares, taking each
//! definition's answer rather than checking it again, and linking its
//! fragment into the program: see [`gcsl2_check::Answers`].
//! [`check_definitions`](crate::check_definitions) asks them alone.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::Ordering;

use gcsl2_check::{Answers, CheckedDefinition, Declared, Definition, Modules, Stopped};
use gcsl2_diagnostics::FileId;
use gcsl2_engine::{CutShort, Cx, Cycle, Input, Jobs, Question};
use gcsl2_syntax::Parse;

use crate::files::{Env, Front, Phases, computing};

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
    /// Whether the request records what checking learns, for tools: see
    /// [`gcsl2_check::facts`]. A request that does not pays nothing for it.
    /// It is part of the program, an input, so that what is declared
    /// depends on it: an engine that serves requests of both kinds, as a
    /// [`Session`](crate::Session) does, never gives one what was declared
    /// for the other.
    pub(crate) analyze: bool,
}

impl Question<Env> for Program {
    type Answer = Option<Arc<Loaded>>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        // Until a request gives it, there is no program.
        Ok(None)
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("the program a request loaded asks for nothing")
    }

    /// The same program, loaded again by a request after no edit, or
    /// after an edit to a file it does not load: the same units, with the
    /// same trees, the same prelude and the same flag. Then what it
    /// declares, and each definition's answer, is known still.
    fn same(old: &Self::Answer, new: &Self::Answer) -> bool {
        match (old, new) {
            (None, None) => true,
            (Some(old), Some(new)) => {
                old.analyze == new.analyze
                    && old.prelude.0 == new.prelude.0
                    && Arc::ptr_eq(&old.prelude.1, &new.prelude.1)
                    && old.modules.same(&new.modules)
            }
            _ => false,
        }
    }
}

impl Input<Env> for Program {}

/// What the program a request loaded declares.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct ProgramDeclared;

impl Question<Env> for ProgramDeclared {
    type Answer = Arc<Declared>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        let loaded = cx
            .ask(&Program)?
            .expect("a request gives its program before asking what it declares");
        let (prelude_file, prelude) = &loaded.prelude;
        let declare = if loaded.analyze {
            Declared::recording
        } else if cx.env().standard_host_only {
            Declared::for_standard_host
        } else {
            Declared::new
        };
        Ok(Arc::new(declare(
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
    /// [`gcsl2_check::MAX_CHECK_DEPTH`] allows. Measured with calls nested
    /// to the limit, the kind that takes the most: 1.0 to 1.25 MiB in a
    /// build without optimizations, and 0.5 to 1 MiB with them. The
    /// engine's default budget of 128 is for a thread of two mebibytes,
    /// sixteen kibibytes a unit, so one such computation weighs about 80:
    /// at 96, a runner computes one at a
    /// time, with room for small questions, and never two, which could
    /// overflow such a thread. A definition that uses one not known yet is
    /// cut short and asked again once that one is: see "Stack depth" in
    /// the plan.
    const WEIGHT: usize = 96;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        #[cfg(test)]
        cx.env().counts.started.fetch_add(1, Ordering::Relaxed);
        let declared = cx.ask(&ProgramDeclared)?;
        // The definitions it may use first, before anything is checked: a
        // runner computes one of these at a time, so one not known yet is
        // cut short here, which costs no checking, and asked for first.
        for callee in cx.ask(&DefinitionCallees(self.0))?.iter() {
            cx.ask(&CheckDefinition(*callee))?;
        }
        let callees = Callees {
            cx,
            cut: Cell::new(None),
        };
        match declared.check_definition(self.0, Some(&callees)) {
            Ok(answer) => {
                #[cfg(test)]
                cx.env().counts.finished.fetch_add(1, Ordering::Relaxed);
                Ok(answer.map(Arc::new))
            }
            Err(Stopped) => {
                #[cfg(test)]
                cx.env().counts.cut_checking.fetch_add(1, Ordering::Relaxed);
                Err(callees
                    .cut
                    .get()
                    .expect("checking stops only when an ask is cut short"))
            }
        }
    }

    /// Definitions that use each other, as two that call each other with
    /// their results written do, are a cycle of questions where checking
    /// the program in place finds none: none of them has an answer, and a
    /// computation that needs one checks it itself, as the program does.
    fn recover(&self, _: &Cycle) -> Self::Answer {
        None
    }
}

/// The other top-level definitions a definition may use, found from its
/// syntax: see [`Declared::callees`].
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct DefinitionCallees(pub(crate) Definition);

impl Question<Env> for DefinitionCallees {
    type Answer = Arc<[Definition]>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        Ok(cx.ask(&ProgramDeclared)?.callees(self.0).into())
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("a definition's callees ask only for what the program declares")
    }
}

/// The answers of the definitions a definition checked alone uses, asked
/// for through its computation's `Cx`, so that each is checked once and
/// the engine finds definitions that use each other. An ask cut short
/// stops the computation, which gives the cut back.
struct Callees<'c, 'e> {
    cx: &'c Cx<'e, Env>,
    cut: Cell<Option<CutShort>>,
}

impl Answers for Callees<'_, '_> {
    fn answer(&self, definition: Definition) -> Result<Option<Arc<CheckedDefinition>>, Stopped> {
        self.cx.ask(&CheckDefinition(definition)).map_err(|cut| {
            self.cut.set(Some(cut));
            Stopped
        })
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
    phases: &mut Phases,
) -> (Arc<Declared>, HashMap<Definition, Arc<CheckedDefinition>>) {
    front.set(&Program, Some(Arc::new(loaded)));
    let declared = front.ask(&ProgramDeclared);
    phases.end(front.env(), "declaring");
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
    phases.end(front.env(), "definitions");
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
                analyze: false,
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
    /// computation of it: one that uses no other, which is never cut short.
    #[test]
    fn two_threads_needing_one_definition_share_its_answer() {
        let definition = definitions(&front())
            .into_iter()
            .find(|definition| {
                let front = front();
                answer(&front, *definition);
                front.env().counts.started.load(Ordering::Relaxed) == 1
            })
            .expect("a definition uses no other");
        for _ in 0..20 {
            let front = front();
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
            assert_eq!(front.env().counts.started.load(Ordering::Relaxed), 1);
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
            // Each answer is finished once, though a computation cut short
            // is begun again.
            assert_eq!(
                front.env().counts.finished.load(Ordering::Relaxed),
                all.len()
            );
        }
    }

    /// Calls nested `depth` deep around `inner`: the kind of expression
    /// that takes the most of the stack to check for each unit of
    /// [`gcsl2_check::MAX_CHECK_DEPTH`] it is counted as.
    fn calls(depth: usize, inner: &str) -> String {
        format!("{}{inner}{}", "f(".repeat(depth), ")".repeat(depth))
    }

    /// How deeply calls nest at most in a body that checks.
    const CALLS: usize = (gcsl2_check::MAX_CHECK_DEPTH - 25) / 12;

    /// A definition whose body is nested as deeply as checking allows,
    /// with calls, checked alone on a thread of two mebibytes, as a host's
    /// thread usually is: what one computation of [`CheckDefinition`] takes
    /// of the stack, of which its weight allows one at a time.
    #[test]
    fn a_definition_nested_to_the_limit_is_checked_on_a_small_thread() {
        let main = |depth| {
            format!(
                "fn deep(): Any {{ {} }}\nfn f(x: Any): Any {{ x }}",
                calls(depth, "1")
            )
        };
        let check = |depth| {
            let front = front_of(&[("/proj/mod.gcsl", &main(depth))]);
            thread::Builder::new()
                .stack_size(2 << 20)
                .spawn(move || {
                    let definition = definitions(&front)[0];
                    answer(&front, definition)
                })
                .unwrap()
                .join()
                .unwrap()
                .expect("it is checked alone")
        };
        assert!(check(CALLS).ends_with("[]"));
        // Which is the limit.
        assert!(check(CALLS + 5).contains("nested too deeply"));
    }

    /// Two definitions nested as deeply as checking allows, one calling the
    /// other at its deepest, checked alone on a thread of two mebibytes:
    /// the second is not checked inside the first, which could overflow
    /// it, but first, and the first again after it.
    #[test]
    fn a_definition_at_the_limit_calling_another_is_checked_on_a_small_thread() {
        let main = format!(
            "fn outer(): Any {{ {} }}\nfn inner(): Any {{ {} }}\nfn f(x: Any): Any {{ x }}",
            calls(CALLS - 2, "inner()"),
            calls(CALLS, "1"),
        );
        let front = front_of(&[("/proj/mod.gcsl", &main)]);
        let (found, front) = thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || {
                let definition = definitions(&front)[0];
                (answer(&front, definition), front)
            })
            .unwrap()
            .join()
            .unwrap();
        assert!(found.is_some_and(|found| found.ends_with("[]")));
        let counts = &front.env().counts;
        // `outer`, cut short asking for `inner`; `inner`, which asks for
        // `f`; `f`; `inner` again; and `outer` again.
        assert_eq!(counts.finished.load(Ordering::Relaxed), 3);
        assert!(counts.started.load(Ordering::Relaxed) > 3);
        assert_eq!(counts.cut_checking.load(Ordering::Relaxed), 0);
    }
}
