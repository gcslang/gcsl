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
//! - [`UnitStatements`]: a unit's top-level statements, checked alone, as
//!   the program would check them where it first reads the unit: see
//!   [`gcsl2_check::Declared::check_unit_statements`]. The program takes
//!   the answer rather than checking them again, except the file run's,
//!   which only the program can give its value.
//! - [`Statement`]: one statement of a unit, checked alone, for a unit
//!   whose statements and another's need each other where no value needs
//!   itself, a cycle of [`UnitStatements`], which then answer
//!   [`UnitAnswer::Split`]: a field of such a unit is read from the
//!   answer for the statement that binds it, and the program puts the unit
//!   together from its statements' answers. Values that do need each other
//!   are a cycle of these, checked in place, which reports it.
//! - [`DefinitionGroups`] and [`CheckGroup`]: definitions that use each
//!   other, by their callees, checked together in one computation, in the
//!   order they are declared, so that what each throws is the group's
//!   fixed point and each is reported once.
//!
//! A definition's computation takes each other top-level definition it
//! uses from that one's answer, which it asks for, rather than checking
//! it: so each is checked once. Definitions that use each other, as two
//! that call each other do, are answered as a group. A cycle the callees
//! do not show, through a call they leave out, is a cycle of questions,
//! which the engine finds wherever it is entered, and none of which has an
//! answer. A runner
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

use gcsl2_check::{
    Answers, CheckedDefinition, CheckedUnit, Declared, Definition, Modules, ProgramAnswers,
    Stopped, UnitAnswer, UnitId,
};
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
    /// Whether the request links a program from what is checked: not
    /// checking a whole module, whose answers then build no fragments. Part
    /// of the program, as `analyze` is.
    pub(crate) link: bool,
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
                    && old.link == new.link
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
        let mut declared = declare(loaded.modules.clone(), (*prelude_file, prelude));
        if !loaded.link {
            declared.set_unlinked();
        }
        Ok(Arc::new(declared))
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
        // One of definitions that use each other is answered with them.
        if let Some(least) = cx.ask(&DefinitionGroups)?.least(self.0) {
            let group = cx.ask(&CheckGroup(least))?;
            return Ok(group.and_then(|answers| {
                answers
                    .iter()
                    .find(|(member, _)| *member == self.0)
                    .and_then(|(_, answer)| answer.clone())
            }));
        }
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

/// The definitions of the program that use each other: the strongly
/// connected components of their callees ([`DefinitionCallees`]), each
/// with more than one member. A definition of one is answered with the
/// others, by [`CheckGroup`]; any other alone.
///
/// The callees are found from syntax, and can list one a definition does
/// not use, as one whose name a local hides: such a definition is then
/// checked with a group it need not be in, which changes nothing of what
/// its answer says, since what each throws follows the calls checking
/// finds. Calls the callees leave out, as a method of a name many `impl`s
/// give, can still make a cycle of questions, which recovers with no
/// answer, as before.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct DefinitionGroups;

/// What [`DefinitionGroups`] gives: for each definition in a group, the
/// group's least member, and for each least member, the group's members
/// in the order they are declared.
#[derive(PartialEq, Eq, Debug, Default)]
pub(crate) struct Groups {
    least: HashMap<Definition, Definition>,
    members: HashMap<Definition, Arc<[Definition]>>,
}

impl Groups {
    /// The least member of `definition`'s group, if it is in one.
    pub(crate) fn least(&self, definition: Definition) -> Option<Definition> {
        self.least.get(&definition).copied()
    }

    /// The members of the group whose least member is `least`, in the order
    /// they are declared.
    fn members(&self, least: Definition) -> Arc<[Definition]> {
        self.members
            .get(&least)
            .cloned()
            .expect("a group is named by its least member")
    }
}

impl Question<Env> for DefinitionGroups {
    type Answer = Arc<Groups>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        let definitions = cx.ask(&ProgramDeclared)?.definitions();
        let index: HashMap<Definition, usize> = definitions
            .iter()
            .enumerate()
            .map(|(at, definition)| (*definition, at))
            .collect();
        let mut edges = Vec::with_capacity(definitions.len());
        for definition in &definitions {
            let callees = cx.ask(&DefinitionCallees(*definition))?;
            edges.push(
                callees
                    .iter()
                    .filter_map(|callee| index.get(callee).copied())
                    .collect::<Vec<usize>>(),
            );
        }
        let mut groups = Groups::default();
        for component in strongly_connected(&edges) {
            if component.len() < 2 {
                continue;
            }
            let mut members: Vec<Definition> =
                component.into_iter().map(|at| definitions[at]).collect();
            members.sort_unstable();
            let least = members[0];
            for member in &members {
                groups.least.insert(*member, least);
            }
            groups.members.insert(least, members.into());
        }
        Ok(Arc::new(groups))
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("the groups ask only for callees, which ask only what the program declares")
    }
}

/// The strongly connected components of the graph whose node `n` has an
/// edge to each node of `edges[n]`, by Tarjan's algorithm, without
/// recursion, so that a long chain of calls takes no stack.
fn strongly_connected(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const UNSEEN: usize = usize::MAX;
    let count = edges.len();
    let mut order = vec![UNSEEN; count];
    let mut low = vec![0; count];
    let mut on_stack = vec![false; count];
    let mut stack = Vec::new();
    let mut components = Vec::new();
    let mut next = 0;
    for start in 0..count {
        if order[start] != UNSEEN {
            continue;
        }
        // Each frame is a node and how many of its edges are followed.
        let mut frames = vec![(start, 0)];
        order[start] = next;
        low[start] = next;
        next += 1;
        stack.push(start);
        on_stack[start] = true;
        while let Some(&mut (node, ref mut followed)) = frames.last_mut() {
            if let Some(&to) = edges[node].get(*followed) {
                *followed += 1;
                if order[to] == UNSEEN {
                    order[to] = next;
                    low[to] = next;
                    next += 1;
                    stack.push(to);
                    on_stack[to] = true;
                    frames.push((to, 0));
                } else if on_stack[to] {
                    low[node] = low[node].min(order[to]);
                }
                continue;
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                low[parent] = low[parent].min(low[node]);
            }
            if low[node] == order[node] {
                let mut component = Vec::new();
                loop {
                    let member = stack.pop().expect("a component's root is on the stack");
                    on_stack[member] = false;
                    component.push(member);
                    if member == node {
                        break;
                    }
                }
                components.push(component);
            }
        }
    }
    components
}

/// A group of definitions that use each other, named by its least
/// member, checked in one computation: see [`DefinitionGroups`] and
/// [`Declared::check_group`]. Its answer is each member's, or nothing if
/// the group cannot be checked alone.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct CheckGroup(pub(crate) Definition);

impl Question<Env> for CheckGroup {
    type Answer = Option<Arc<[(Definition, Option<Arc<CheckedDefinition>>)]>>;

    /// As [`CheckDefinition`]'s, for it checks bodies as one does.
    const WEIGHT: usize = 96;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        let declared = cx.ask(&ProgramDeclared)?;
        let members = cx.ask(&DefinitionGroups)?.members(self.0);
        // What the members use outside the group first, as a definition
        // checked alone asks for its callees first.
        for member in members.iter() {
            for callee in cx.ask(&DefinitionCallees(*member))?.iter() {
                if !members.contains(callee) {
                    cx.ask(&CheckDefinition(*callee))?;
                }
            }
        }
        let callees = Callees {
            cx,
            cut: Cell::new(None),
        };
        match declared.check_group(&members, Some(&callees)) {
            Ok(answers) => Ok(answers.map(|answers| {
                members
                    .iter()
                    .copied()
                    .zip(answers.into_iter().map(|answer| Some(Arc::new(answer))))
                    .collect()
            })),
            Err(Stopped) => Err(callees
                .cut
                .get()
                .expect("checking stops only when an ask is cut short")),
        }
    }

    /// A cycle the callees do not show, through a call they leave out:
    /// none of the members has an answer, and each is checked in place, as
    /// before groups.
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

    fn unit(&self, unit: UnitId) -> Result<UnitAnswer, Stopped> {
        self.cx.ask(&UnitStatements(unit)).map_err(|cut| {
            self.cut.set(Some(cut));
            Stopped
        })
    }

    fn statement(&self, unit: UnitId, index: usize) -> Result<Option<Arc<CheckedUnit>>, Stopped> {
        self.cx.ask(&Statement(unit, index)).map_err(|cut| {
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
    entry: Option<UnitId>,
    phases: &mut Phases,
) -> (Arc<Declared>, ProgramAnswers) {
    // A request that records what checking learns, for tools, checks
    // every unit where it is read: see `Declared::check_unit_statements`.
    // So does a run, which checks on one thread, where answers would only
    // cost it: it asks for a unit's only where checking it in place would
    // meet a unit being checked, through `RequestAnswers`.
    let units: Vec<UnitStatements> = if loaded.analyze || entry.is_some() {
        Vec::new()
    } else {
        loaded
            .modules
            .units()
            .map(|(unit, _)| unit)
            .filter(|unit| Some(*unit) != entry && loaded.modules.prelude() != Some(*unit))
            .map(UnitStatements)
            .collect()
    };
    front.set(&Program, Some(Arc::new(loaded)));
    let declared = front.ask(&ProgramDeclared);
    phases.end(front.env(), "declaring");
    let definitions = declared.definitions();
    // Every definition's callees first, as jobs, so that the groups they
    // make are found from known answers rather than on one thread.
    let callees: Vec<DefinitionCallees> =
        definitions.iter().copied().map(DefinitionCallees).collect();
    front.ask_all(jobs, &callees);
    front.ask(&DefinitionGroups);
    let questions: Vec<CheckDefinition> = definitions.into_iter().map(CheckDefinition).collect();
    let answers = front.ask_all(jobs, &questions);
    let definitions = questions
        .into_iter()
        .zip(answers)
        .filter_map(|(question, answer)| Some((question.0, answer?)))
        .collect();
    phases.end(front.env(), "definitions");
    let answers = front.ask_all(jobs, &units);
    // The statements of each unit answered one at a time.
    let statements: Vec<Statement> = units
        .iter()
        .zip(&answers)
        .filter(|(_, answer)| matches!(answer, UnitAnswer::Split))
        .flat_map(|(question, _)| {
            (0..declared.statement_count(question.0)).map(|index| Statement(question.0, index))
        })
        .collect();
    let found = front.ask_all(jobs, &statements);
    let statements = statements
        .into_iter()
        .zip(found)
        .filter_map(|(question, answer)| Some(((question.0, question.1), answer?)))
        .collect();
    let units = units
        .into_iter()
        .zip(answers)
        .map(|(question, answer)| (question.0, answer))
        .collect();
    phases.end(front.env(), "units");
    (
        declared,
        ProgramAnswers {
            definitions,
            units,
            statements,
        },
    )
}

/// The answers a request found, with its engine, which a computation that
/// checks the program on the request's thread asks for a unit's answers it
/// did not ask for as jobs: see [`Answers::units_first`].
pub(crate) struct RequestAnswers<'a> {
    pub(crate) found: &'a ProgramAnswers,
    pub(crate) front: &'a Front,
}

impl Answers for RequestAnswers<'_> {
    fn answer(&self, definition: Definition) -> Result<Option<Arc<CheckedDefinition>>, Stopped> {
        self.found.answer(definition)
    }

    fn unit(&self, unit: UnitId) -> Result<UnitAnswer, Stopped> {
        match self.found.units.get(&unit) {
            Some(answer) => Ok(answer.clone()),
            None => Ok(self.front.ask(&UnitStatements(unit))),
        }
    }

    fn statement(&self, unit: UnitId, index: usize) -> Result<Option<Arc<CheckedUnit>>, Stopped> {
        match self.found.statements.get(&(unit, index)) {
            Some(answer) => Ok(Some(answer.clone())),
            None => Ok(self.front.ask(&Statement(unit, index))),
        }
    }

    fn units_first(&self) -> bool {
        self.found.units_first()
    }
}

/// A unit's top-level statements, checked alone, from what the program
/// declares: see [`Declared::check_unit_statements`]. Its answer is what
/// checking them leaves, or nothing if they cannot be checked alone yet.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct UnitStatements(pub(crate) UnitId);

impl Question<Env> for UnitStatements {
    type Answer = UnitAnswer;

    /// As [`CheckDefinition`]'s, for it checks code as one does.
    const WEIGHT: usize = 96;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        let declared = cx.ask(&ProgramDeclared)?;
        // The units whose fields its statements read first, before anything
        // is checked: a runner computes one of these at a time, so one not
        // known yet is cut short here, which costs no checking.
        for unit in declared.units_read(self.0) {
            cx.ask(&UnitStatements(unit))?;
        }
        let callees = Callees {
            cx,
            cut: Cell::new(None),
        };
        match declared.check_unit_statements(self.0, Some(&callees)) {
            Ok(Some(answer)) => Ok(UnitAnswer::Checked(Arc::new(answer))),
            Ok(None) => Ok(UnitAnswer::None),
            Err(Stopped) => Err(callees
                .cut
                .get()
                .expect("checking stops only when an ask is cut short")),
        }
    }

    /// Units whose statements need each other, as when a directory reads a
    /// field of another that reads one of it, though no value needs
    /// itself: each statement is answered alone ([`Statement`]), so that
    /// what reads a field of the unit needs only the statement that binds
    /// it, and two values that do need each other are a cycle of those.
    fn recover(&self, _: &Cycle) -> Self::Answer {
        UnitAnswer::Split
    }
}

/// A unit's top-level statement, checked alone: see
/// [`Declared::check_statement`]. Asked for only of a unit whose
/// [`UnitStatements`] is [`UnitAnswer::Split`].
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Statement(pub(crate) UnitId, pub(crate) usize);

impl Question<Env> for Statement {
    type Answer = Option<Arc<CheckedUnit>>;

    /// As [`CheckDefinition`]'s, for it checks code as one does.
    const WEIGHT: usize = 96;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        let declared = cx.ask(&ProgramDeclared)?;
        let callees = Callees {
            cx,
            cut: Cell::new(None),
        };
        match declared.check_statement(self.0, self.1, Some(&callees)) {
            Ok(answer) => Ok(answer.map(Arc::new)),
            Err(Stopped) => Err(callees
                .cut
                .get()
                .expect("checking stops only when an ask is cut short")),
        }
    }

    /// Values that need each other: checked in place, which reports it.
    fn recover(&self, _: &Cycle) -> Self::Answer {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Barrier};
    use std::thread;

    use gcsl2_check::Definition;
    use gcsl2_diagnostics::{FileId, SourceMap};
    use gcsl2_engine::Sequential;

    use super::{CheckDefinition, Loaded, Program, ProgramDeclared, UnitAnswer};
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
        let loaded = load::load_module(&front, &Sequential, Path::new("/proj"), false);
        let prelude = files::language_prelude(&front);
        front.set(
            &Program,
            Some(Arc::new(Loaded {
                modules: loaded.modules,
                prelude,
                analyze: false,
                link: true,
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
        // `reads` reads a field of `lib`, which its computation takes from
        // the answer for `lib`'s statements.
        assert!(answers.iter().all(Option::is_some), "{answers:#?}");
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

    /// A module whose definitions use each other: a pair across two
    /// directories, with what each throws; a pair whose results are
    /// inferred, which needs a written one; and a ring of three, with a
    /// mistake in two of them.
    const GROUPS: &[(&str, &str)] = &[
        ("/proj/mod.gcsl", ""),
        (
            "/proj/a/a.gcsl",
            "import b\nfn even(n: Int): Bool { if n == 0 { throw Error::A{} } else { b.odd(n - 1) } }\nfn ping(n: Int) { if n == 0 { 0 } else { pong(n - 1) } }\nfn pong(n: Int) { if n == 0 { 1 } else { ping(n - 1) } }\nfn alone(): Int { 1 }",
        ),
        (
            "/proj/b/b.gcsl",
            "import a\nfn odd(n: Int): Bool { if n == 0 { throw \"x\" } else { a.even(n - 1) } }\nfn r1(): Int { r2() + missing }\nfn r2(): Int { r3() }\nfn r3(): Int { r1() - \"s\" }",
        ),
    ];

    /// Each definition of [`GROUPS`] by its name, with its answer, asked
    /// in the order given by `order`, a permutation of the definitions'
    /// places.
    fn groups_answered(order: &[usize]) -> Vec<(String, Option<String>)> {
        let front = front_of(GROUPS);
        let declared = front.ask(&ProgramDeclared);
        let all = declared.definitions();
        let mut answers = vec![None; all.len()];
        for &index in order {
            answers[index] = Some(answer(&front, all[index]));
        }
        all.iter()
            .zip(answers)
            .map(|(definition, found)| {
                let span = declared.definition_span(*definition);
                let text = GROUPS
                    .iter()
                    .find_map(|(path, text)| {
                        (front.env().file(&crate::files::Source::Path(path.into())) == span.file)
                            .then_some(*text)
                    })
                    .expect("a definition is in a file of the module");
                let name = text[span.range.start().into()..span.range.end().into()].to_owned();
                (name, found.expect("every definition is asked for"))
            })
            .collect()
    }

    #[test]
    fn definitions_that_use_each_other_are_answered_as_a_group() {
        let count = definitions(&front_of(GROUPS)).len();
        let answers = groups_answered(&(0..count).collect::<Vec<_>>());
        let of = |name: &str| {
            answers
                .iter()
                .find(|(found, _)| found == name)
                .and_then(|(_, answer)| answer.clone())
                .unwrap_or_else(|| panic!("`{name}` has an answer: {answers:#?}"))
        };
        // What each of a pair throws is the group's fixed point.
        for name in ["even", "odd"] {
            let answer = of(name);
            assert!(
                answer.contains("Error::A") && answer.contains("Message"),
                "{answer}"
            );
        }
        // Reported once, in the second declared, which the first checks.
        assert!(!of("ping").contains("own result"), "{}", of("ping"));
        assert!(of("pong").contains("own result"), "{}", of("pong"));
        // Each mistake of a ring in its own member's answer, once.
        assert!(
            of("r1").contains("`missing`") && !of("r1").contains("`-`"),
            "{}",
            of("r1")
        );
        assert!(
            of("r3").contains("`-`") && !of("r3").contains("`missing`"),
            "{}",
            of("r3")
        );
        assert!(of("r2").ends_with("[]"), "{}", of("r2"));
        assert!(of("alone").ends_with("[]"), "{}", of("alone"));
    }

    #[test]
    fn a_group_gives_the_same_answers_from_every_member_and_on_many_threads() {
        let count = definitions(&front_of(GROUPS)).len();
        let expected = groups_answered(&(0..count).collect::<Vec<_>>());
        for first in 0..count {
            let order: Vec<usize> = (0..count).map(|step| (step + first) % count).collect();
            assert_eq!(groups_answered(&order), expected, "from {first}");
        }
        for round in 0..20 {
            let front = front_of(GROUPS);
            let all = definitions(&front);
            let shown = |answers: Vec<Option<String>>| {
                expected
                    .iter()
                    .map(|(name, _)| name.clone())
                    .zip(answers)
                    .collect::<Vec<_>>()
            };
            let answers: Vec<Vec<Option<String>>> = thread::scope(|scope| {
                let threads: Vec<_> = (0..12)
                    .map(|thread| {
                        let (front, all) = (&front, &all);
                        scope.spawn(move || {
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
                assert_eq!(shown(found), expected);
            }
        }
    }

    #[test]
    fn a_units_statements_are_answered_unless_they_need_another_units_object() {
        let front = front_of(&[
            ("/proj/mod.gcsl", "base = 1"),
            (
                "/proj/lib/a.gcsl",
                "limit = 10\nfn double(x: Int): Int { x * 2 }",
            ),
            ("/proj/app/a.gcsl", "import lib\nx = lib.limit + base"),
            ("/proj/whole/a.gcsl", "import lib\ny = lib"),
        ]);
        let answered = |path: &str| {
            let file = front
                .env()
                .file(&crate::files::Source::Path(std::path::PathBuf::from(path)));
            let loaded = front.ask(&Program).expect("the program is given");
            let unit = loaded
                .modules
                .unit_of(file)
                .expect("a file of the module is in a unit");
            match front.ask(&super::UnitStatements(unit)) {
                UnitAnswer::Checked(answer) => Some(answer),
                _ => None,
            }
        };
        let lib = answered("/proj/lib/a.gcsl").expect("`lib` is answered");
        assert!(lib.diagnostics.is_empty(), "{lib:?}");
        // Fields of another directory and of the one above, taken from the
        // answers for their statements.
        assert!(answered("/proj/app/a.gcsl").is_some());
        // `lib`'s object is the program's to make.
        assert!(answered("/proj/whole/a.gcsl").is_none());
    }

    #[test]
    fn print_and_eprint_are_answered_though_they_read_a_field_of_io() {
        let front = front_of(&[
            ("/proj/mod.gcsl", ""),
            (
                "/proj/app/a.gcsl",
                "fn show() -> {} { print(1)\neprint(2) }",
            ),
        ]);
        let declared = front.ask(&ProgramDeclared);
        let named = |wanted: &str| {
            declared
                .all_definitions()
                .into_iter()
                .find(|definition| {
                    let span = declared.definition_span(*definition);
                    let text = front
                        .ask(&crate::files::Parsed(span.file))
                        .syntax()
                        .text()
                        .to_string();
                    text[span.range.start().into()..span.range.end().into()] == *wanted
                })
                .unwrap_or_else(|| panic!("`{wanted}` is declared"))
        };
        for name in ["print", "eprint", "show"] {
            let answer = front.ask(&CheckDefinition(named(name)));
            let answer = answer.unwrap_or_else(|| panic!("`{name}` has an answer"));
            assert!(answer.diagnostics.is_empty(), "{name}: {answer:?}");
        }
    }

    /// What checking `text`, the file `/proj/app/a.gcsl`, computes: each
    /// kind of question, and the names of the units loaded.
    fn checking(text: &str) -> (std::collections::BTreeMap<&'static str, usize>, Vec<String>) {
        let host = MemoryHost::new()
            .with_file("/proj/mod.gcsl", "")
            .with_file("/proj/app/a.gcsl", text);
        let mut session = crate::Session::new(Arc::new(host), &Options::new());
        let checked = session
            .check_file(&Sequential, Path::new("/proj/app/a.gcsl"))
            .unwrap();
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        let sources = session.sources();
        let names = (0..sources.len())
            .map(|index| {
                let file = FileId::from_index(u32::try_from(index).unwrap());
                sources.file(file).name().to_owned()
            })
            .collect();
        (session.computations(), names)
    }

    #[test]
    fn a_program_that_never_prints_checks_none_of_print_and_loads_no_io() {
        let (computed, files) =
            checking("fn double(x: Int): Int { x * 2 }\ny = { print = 1 }.print + double(2)");
        // `double` alone is checked alone: not `print`, though a field of
        // that name is read.
        assert_eq!(computed.get("CheckDefinition"), Some(&1), "{computed:?}");
        assert!(
            !files.iter().any(|name| name.contains("print.gcsl")),
            "{files:?}"
        );
        assert!(!files.iter().any(|name| name.contains("io")), "{files:?}");
        // A program that prints loads `print.gcsl`, and `io`, which it
        // imports, and checks `print` alone.
        let (computed, files) = checking("fn show() -> {} { print(1) }");
        assert!(
            files.iter().any(|name| name == "<prelude/print.gcsl>"),
            "{files:?}"
        );
        assert!(
            files.iter().any(|name| name == "<standard module io>"),
            "{files:?}"
        );
        assert!(
            computed
                .get("CheckDefinition")
                .is_some_and(|count| *count > 1),
            "{computed:?}"
        );
        // A user's own `print` hides the prelude's.
        let (_, files) = checking("fn print(x: Int): Int { x }\ny = print(1)");
        assert!(
            !files.iter().any(|name| name.contains("print.gcsl")),
            "{files:?}"
        );
    }

    #[test]
    fn components_are_found_without_recursion() {
        // A chain of 100,000, then a ring of three at its end.
        let mut edges: Vec<Vec<usize>> = (1..=100_000).map(|next| vec![next]).collect();
        edges.push(vec![100_001]);
        edges.push(vec![100_002]);
        edges.push(vec![100_000]);
        let components = super::strongly_connected(&edges);
        let mut rings: Vec<Vec<usize>> = components
            .into_iter()
            .filter(|component| component.len() > 1)
            .collect();
        assert_eq!(rings.len(), 1);
        rings[0].sort_unstable();
        assert_eq!(rings[0], [100_000, 100_001, 100_002]);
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
