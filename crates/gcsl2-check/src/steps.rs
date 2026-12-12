//! Ordered code, lowered to steps.
//!
//! Unordered code is lazy: it runs when its value is first needed, or
//! never. Ordered code runs where evaluation reaches it, in the order it is
//! written, and always. Both are lowered to the same lazy values; what
//! makes ordered code run where it is written is that each ordered thing is
//! a **step** of the code around it: a slot that the code computes, in the
//! order written, before it gives its value, as it computes its guards. A
//! block's steps and guards are one list, in written order, the steps of a
//! [`NodeKind::Guarded`]; in a loop's body or a callable's they are items
//! of its control plan, which runs them in order between its exits. So a
//! block runs its ordered code where the block itself runs, and an ordered
//! block runs where an ordered step of the code around it runs, up to a
//! request, a file's top level or a body a host runs. The runtime runs a
//! step whose ordered call a host answers later ahead of it: see
//! [`gcsl2_runtime::evaluate`]'s module.
//!
//! # What is a step
//!
//! - **An ordered call**, wherever it is written: its value is put in a
//!   slot, which is made a step of the code it is in, and the expression
//!   that uses it reads the slot. So in `f(read(), write("a"))` both calls
//!   run, in that order, before the statement does, whether or not `f`
//!   needs its arguments. A call is ordered if anything it runs can be (see
//!   [`Checker::call_ordered`]), and, for lowering only, so is a call of a
//!   call-only parameter whose type is ordered, and a call given one: the
//!   callers decide whether it is, and the code is lowered once for all.
//! - **An ordered statement**, `let` or field: a statement whose code has a
//!   step in it is ordered, and is itself a step, after those inside it.
//!   It is never "never used": it ran.
//! - **An `if`, `match`, `try`, block, loop, `and`, `or`, `??` or `?.`
//!   with a step inside**, which is a step of the code around it, so that
//!   it runs where it is written. Its own lazy parts, a branch, an arm, a
//!   right operand, a `try`'s body and `catch`, a loop's body, keep their
//!   steps: each is a stretch of code of its own (see
//!   [`Checker::lazily`]), whose steps run before it gives its value, and
//!   only if it runs.
//!
//! # A file's main line
//!
//! A file's top-level effects run at most once, before the effects of any
//! file that mentions something it declares, and a file that nothing
//! mentions does not run (the language design, section 9). A unit's
//! top-level steps, and its guards with them, in the order written, are
//! kept for each file apart, its main line ([`FileLine`]); its guards are
//! the unit's too, as before. A file **mentions** another when its code
//! names a binding the other declares at its top level, a value, a
//! definition or a type, or imports the other's directory, which mentions
//! every file of it. Mentions are recorded as names are resolved, and an
//! answer carries those of its computation.
//!
//! Once the program is checked, the files that run are those the file run
//! mentions, those they mention, and so on; the steps of each that has a
//! main line come before the value of the file run, each file's after
//! those of every file it reaches through mentions, and the file run's
//! last. Each step is a slot of its file's unit, read through a global from
//! another, so it runs once however many files mention it. Two files with
//! main lines that reach each other are an error, and a file with one that
//! another mentions is warned about.
//!
//! Code that is checked but never run as written, the operand of `typeof`
//! and the parts of a condition an assertion's report shows, makes no step:
//! a report shows only the parts with no ordered code in them, since
//! computing one again would run its ordered code twice.
//!
//! # How it is gathered
//!
//! Each stretch of code being checked that gives its steps to one place is
//! a [`StepScope`], kept on a stack. A step is made in the innermost.
//! Whether a stretch of code made a step is counted with the errors it can
//! throw ([`crate::failure::Errors`]), which a lambda's or a definition's
//! body keeps apart from the code it is written in.
//!
//! [`NodeKind::Guarded`]: gcsl2_runtime::ir::NodeKind::Guarded

use std::collections::{HashMap, HashSet};

use gcsl2_diagnostics::{Diagnostic, FileId, Span};
use gcsl2_runtime::ir::{BodyId, NodeId};

use crate::{Checker, SlotAt, Typed};

/// The steps of a stretch of code being checked.
pub(crate) struct StepScope {
    /// The body of the program the code is in.
    body: BodyId,
    /// Whether its steps are items of the control plan of the loop or
    /// callable around it, as the guards of a block in control position
    /// are, rather than gathered here.
    planned: bool,
    /// Whether its steps are let go: the code is checked, but never run as
    /// it is written.
    discard: bool,
    /// Its steps, in the order written, unless planned.
    pub(crate) slots: Vec<SlotAt>,
}

impl Checker<'_> {
    /// Starts gathering the steps of a stretch of code in the current body.
    /// If `planned`, they are items of the control plan of the loop or
    /// callable around it, if there is one.
    pub(crate) fn begin_steps(&mut self, planned: bool) {
        let body = self.builder.current_body();
        self.steps.push(StepScope {
            body,
            planned,
            discard: false,
            slots: Vec::new(),
        });
    }

    /// Stops gathering the steps begun last, and gives those not planned.
    pub(crate) fn end_steps(&mut self) -> Vec<SlotAt> {
        self.steps.pop().expect("steps are being gathered").slots
    }

    /// How many steps the code being checked has made, to compare with
    /// later: see [`stepped_since`](Self::stepped_since).
    pub(crate) fn steps_mark(&self) -> u32 {
        self.throwing.last().map_or(0, |errors| errors.steps)
    }

    /// Whether the code being checked made a step since `mark`.
    pub(crate) fn stepped_since(&self, mark: u32) -> bool {
        self.steps_mark() != mark
    }

    /// Makes the value `typed`, of code that runs something ordered, a step
    /// of the code it is in, written at `span`: gives a read of the step's
    /// slot. One that is a step already is given as it is.
    pub(crate) fn step(&mut self, typed: Typed, span: Span) -> Typed {
        let Some(node) = typed.node else {
            return typed;
        };
        if self.last_step == Some(node) {
            return typed;
        }
        let slot = self.slot(node);
        if !self.step_slot(slot, span) {
            return Typed::ERROR;
        }
        let load = self.load(slot, span);
        self.last_step = Some(load);
        Typed::new(load, typed.ty)
    }

    /// Makes `slot`, of the current body, a step of the code being
    /// checked. Returns false after reporting a step with no scope.
    pub(crate) fn step_slot(&mut self, slot: SlotAt, span: Span) -> bool {
        let Some(scope) = self.steps.last().filter(|scope| scope.body == slot.body) else {
            self.report(Diagnostic::error(
                "this ordered step has no enclosing sequence",
                span,
            ));
            return false;
        };
        // Its value is made by running something ordered, so the code and
        // inputs that make it do not identify it.
        self.builder.set_step(slot.body, slot.slot);
        if scope.discard || (scope.planned && self.plan_guard(true, slot)) {
            return true;
        }
        self.steps
            .last_mut()
            .expect("checked above")
            .slots
            .push(slot);
        true
    }

    /// The steps made in the code being checked since it had `from`,
    /// taken from it.
    pub(crate) fn take_steps(&mut self, from: usize) -> Vec<SlotAt> {
        match self.steps.last_mut() {
            Some(scope) if scope.slots.len() > from => scope.slots.split_off(from),
            _ => Vec::new(),
        }
    }

    /// How many steps the code being checked has gathered.
    pub(crate) fn steps_gathered(&self) -> usize {
        self.steps.last().map_or(0, |scope| scope.slots.len())
    }

    /// Records that the code being checked runs something ordered if its
    /// callers give it something ordered, so must be lowered as a step: a
    /// call of a call-only parameter whose type is ordered.
    pub(crate) fn maybe_ordered(&mut self) {
        if let Some(errors) = self.throwing.last_mut() {
            errors.steps += 1;
        }
    }

    /// Checks `check`, code at `span` that runs only when its value is
    /// needed, such as a branch or the right operand of `and`, as a stretch
    /// of code of its own: its steps run before it gives its value. In
    /// `control` position in a loop or a callable, they are items of its
    /// plan.
    pub(crate) fn lazily(
        &mut self,
        control: bool,
        span: Span,
        check: impl FnOnce(&mut Self) -> Typed,
    ) -> Typed {
        self.begin_steps(control);
        let typed = check(self);
        let steps = self.end_steps();
        self.before_steps(typed, &steps, span)
    }

    /// `typed`, given once each of `steps` has run, unless it is the one
    /// step itself.
    pub(crate) fn before_steps(&mut self, typed: Typed, steps: &[SlotAt], span: Span) -> Typed {
        if steps.is_empty() || (steps.len() == 1 && typed.node == self.last_step) {
            return typed;
        }
        self.guarded(typed, steps, span)
    }

    /// Checks `check`, code that is never run as it is written, such as
    /// the operand of `typeof`, making no step. Gives whether it would have
    /// made one.
    pub(crate) fn unevaluated(&mut self, check: impl FnOnce(&mut Self) -> Typed) -> (Typed, bool) {
        let body = self.builder.current_body();
        self.steps.push(StepScope {
            body,
            planned: false,
            discard: true,
            slots: Vec::new(),
        });
        let mark = self.steps_mark();
        let typed = check(self);
        self.steps.pop();
        let stepped = self.stepped_since(mark);
        if let Some(errors) = self.throwing.last_mut() {
            errors.steps = mark;
        }
        (typed, stepped)
    }

    /// Records that the code being checked mentions binding `id` at `at`:
    /// a mention of the file that declares it, if that is another file.
    pub(crate) fn note_mention(&mut self, id: crate::block::BindingId, at: Span) {
        let file = self.scopes.bindings[id.0].name_span.file;
        if file != self.file && file != self.prelude_span.file {
            self.mentions.entry((self.file, file)).or_insert(at);
        }
    }

    /// Records that `import`, in the code being checked, mentions every
    /// file of the directory it imports.
    pub(crate) fn note_import_mention(&mut self, import: &gcsl2_syntax::ast::Import) {
        let Some(path) = import.path() else {
            return;
        };
        let Some(target) = self.modules.target(self.span(path.syntax())) else {
            return;
        };
        let at = self.span(import.syntax());
        let files: Vec<FileId> = self
            .modules
            .unit(target)
            .files
            .iter()
            .map(|file| file.file)
            .collect();
        for file in files {
            if file != self.file {
                self.mentions.entry((self.file, file)).or_insert(at);
            }
        }
    }

    /// Reports two files with effects at their top level that mention each
    /// other, and an effect at the top level of a file another file
    /// mentions; and gives the steps of the main lines that run before the
    /// value of `entry`, the file run, if one is: those of each file with
    /// effects at its top level that `entry` mentions, or that one it
    /// mentions does, and so on, each before those of the files that
    /// mention it, and `entry`'s own last.
    pub(crate) fn main_lines(&mut self, entry: Option<FileId>) -> Vec<(FileId, FileLine)> {
        if self.file_lines.is_empty() {
            return Vec::new();
        }
        // Who mentions whom, among the files of units.
        let mut mentions: HashMap<FileId, Vec<FileId>> = HashMap::new();
        let mut first_mention: HashMap<FileId, (FileId, Span)> = HashMap::new();
        for (&(from, to), &at) in self.mentions.iter() {
            if from == to || self.modules.unit_of(to).is_none() {
                continue;
            }
            mentions.entry(from).or_default().push(to);
            // The first file to mention it in the order the files were
            // found, not by their numbers, which a session gives in another.
            let first = first_mention.entry(to).or_insert((from, at));
            if self.modules.place(from) < self.modules.place(first.0) {
                *first = (from, at);
            }
        }
        let reached = |start: FileId| -> HashSet<FileId> {
            let mut reached = HashSet::from([start]);
            let mut next = vec![start];
            while let Some(file) = next.pop() {
                for &to in mentions.get(&file).into_iter().flatten() {
                    if reached.insert(to) {
                        next.push(to);
                    }
                }
            }
            reached
        };
        let mut effects: Vec<FileId> = self
            .file_lines
            .keys()
            .copied()
            .filter(|&file| {
                !self
                    .modules
                    .unit_of(file)
                    .is_some_and(|unit| self.modules.is_standard_contract(unit))
            })
            .collect();
        effects.sort_by_key(|file| self.modules.place(*file));
        // Report pairs in source order, even when two cycles interleave.
        let cycles = effect_cycles(&mentions, &effects);
        for (index, a) in effects.iter().enumerate() {
            if let Some(others) = cycles.get(a) {
                for &other in &others[others.partition_point(|&i| i <= index)..] {
                    let b = &effects[other];
                    let first = |file: &FileId| self.file_lines[file].first.expect("a main line");
                    self.report(
                        Diagnostic::error(
                            "two files with effects at their top level mention each other",
                            first(a),
                        )
                        .with_label(first(b), "the other file's first effect")
                        .with_note("a file's top-level effects run before those of any file that mentions it, so neither can run first")
                        .with_help("move the effects into definitions"),
                    );
                }
            }
        }
        // An effect at the top level of a file another file mentions.
        for file in &effects {
            if cycles.contains_key(file) {
                continue;
            }
            let Some((_, at)) = first_mention.get(file) else {
                continue;
            };
            let first = self.file_lines[file].first.expect("a main line");
            self.report(
                Diagnostic::warning(
                    "this is an effect at the top level of a file that another file mentions",
                    first,
                )
                .with_label(*at, "the file is mentioned here")
                .with_note("a file's top-level effects run once, before the effects of the files that mention it")
                .with_help("effects belong in definitions"),
            );
        }
        let Some(entry) = entry else {
            return Vec::new();
        };
        // What runs: what the file run reaches, and it, each after what it
        // reaches.
        let running = reached(entry);
        let running: Vec<FileId> = effects
            .iter()
            .copied()
            .filter(|file| running.contains(file))
            .collect();
        execution_order(&running, reached)
            .into_iter()
            .map(|file| (file, self.file_lines.remove(&file).expect("scheduled file")))
            .collect()
    }

    /// Makes `typed`, the value of an `if`, a `match`, a `try`, a block or
    /// another expression with lazy parts, at `span`, a step, if the code
    /// in it made one since `mark`: so that it runs where it is written.
    pub(crate) fn step_if_stepped(&mut self, mark: u32, typed: Typed, span: Span) -> Typed {
        if self.stepped_since(mark) {
            self.step(typed, span)
        } else {
            typed
        }
    }
}

/// The effectful files of each cycle, indexed in source order. A path
/// between two effects may go through files without effects. Include
/// those in the graph, but exclude them from the pairs to report.
fn effect_cycles(
    mentions: &HashMap<FileId, Vec<FileId>>,
    effects: &[FileId],
) -> HashMap<FileId, std::sync::Arc<[usize]>> {
    if effects.len() < 2 || mentions.is_empty() {
        return HashMap::new();
    }
    // Files with no outgoing mentions cannot be on a cycle.
    let nodes: HashMap<_, _> = mentions.keys().copied().zip(0..).collect();
    let mut edges = vec![Vec::new(); nodes.len()];
    for (file, targets) in mentions {
        edges[nodes[file]].extend(targets.iter().filter_map(|other| nodes.get(other).copied()));
    }
    let mut component = HashMap::new();
    for group in crate::strongly_connected(&edges) {
        if group.len() > 1 {
            for &node in &group {
                component.insert(node, group[0]);
            }
        }
    }
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for (index, file) in effects.iter().enumerate() {
        if let Some(&id) = nodes.get(file).and_then(|node| component.get(node)) {
            groups.entry(id).or_default().push(index);
        }
    }
    let mut cycles = HashMap::new();
    for group in groups.into_values().filter(|group| group.len() > 1) {
        let group: std::sync::Arc<[_]> = group.into();
        for &index in group.iter() {
            cycles.insert(effects[index], group.clone());
        }
    }
    cycles
}

/// Only execution needs the transitive dependencies of each running
/// file. Visit those in source order, as before, even when a path goes
/// through another effect. Keep the traversal off the host stack.
fn execution_order(running: &[FileId], reached: impl Fn(FileId) -> HashSet<FileId>) -> Vec<FileId> {
    let mut visited = HashSet::new();
    let mut order = Vec::with_capacity(running.len());
    let mut stack = Vec::new();
    for &root in running {
        if !visited.insert(root) {
            continue;
        }
        stack.push((root, reached(root), running.iter()));
        while let Some((file, dependencies, remaining)) = stack.last_mut() {
            if let Some(&next) =
                remaining.find(|&id| dependencies.contains(id) && visited.insert(*id))
            {
                stack.push((next, reached(next), running.iter()));
            } else {
                order.push(*file);
                stack.pop();
            }
        }
    }
    order
}

#[test]
fn effect_cycles_and_execution_agree_with_transitive_file_order() {
    // All directed graphs on four files. One has no effects but can
    // still close a cycle. File numbers differ from discovery order.
    let files = [8, 3, 7, 0].map(FileId::from_index);
    let effects = &files[..3];
    for mask in 0..4096 {
        let mut mentions: HashMap<_, Vec<_>> = HashMap::new();
        let mut bit = 1;
        for from in files {
            for to in files {
                if from != to {
                    if mask & bit != 0 {
                        mentions.entry(from).or_default().push(to);
                    }
                    bit <<= 1;
                }
            }
        }
        let reached = |file| {
            let mut seen = HashSet::from([file]);
            for _ in 1..files.len() {
                for (from, to) in &mentions {
                    if seen.contains(from) {
                        seen.extend(to.iter().copied());
                    }
                }
            }
            seen
        };
        let cycles = effect_cycles(&mentions, effects);
        for &from in effects {
            let mut expected: Vec<_> = effects
                .iter()
                .enumerate()
                .filter(|&(_, &to)| reached(from).contains(&to) && reached(to).contains(&from))
                .map(|(i, _)| i)
                .collect();
            if expected.len() == 1 {
                expected.clear();
            }
            assert_eq!(
                cycles.get(&from).map_or(&[][..], |group| &**group),
                expected,
                "{mask}"
            );
        }
        let mut expected = Vec::new();
        fn visit(
            file: FileId,
            effects: &[FileId],
            reached: &impl Fn(FileId) -> HashSet<FileId>,
            seen: &mut HashSet<FileId>,
            order: &mut Vec<FileId>,
        ) {
            if seen.insert(file) {
                for &other in effects {
                    if reached(file).contains(&other) {
                        visit(other, effects, reached, seen, order);
                    }
                }
                order.push(file);
            }
        }
        let mut seen = HashSet::new();
        for &file in effects {
            visit(file, effects, &reached, &mut seen, &mut expected);
        }
        assert_eq!(execution_order(effects, reached), expected, "{mask}");
    }
}

/// The node of a step's read, if `node` is one: see [`Checker::step`].
pub(crate) fn is_step(checker: &Checker<'_>, node: Option<NodeId>) -> bool {
    node.is_some() && node == checker.last_step
}

/// A file's main line: its top-level steps and guards, in the order
/// written. Only a file whose top level has a step has one.
#[derive(Clone, Debug, Default)]
pub(crate) struct FileLine {
    pub(crate) slots: Vec<SlotAt>,
    /// Indexes of registrations among the ordered steps.
    pub(crate) deferred: Vec<usize>,
    /// Where its first ordered statement is, if it has one.
    pub(crate) first: Option<Span>,
}

/// Places `slots`, made by a statement at `at` of a block, among its
/// `guards`, or, for a statement of `file`, a file of a unit, in the file's
/// line: a step only there, a guard both there and among the unit's
/// guards, which its object and its files' values are given after, as
/// before there were steps.
pub(crate) fn place(
    guards: &mut Vec<SlotAt>,
    lines: &mut Vec<(FileId, FileLine)>,
    file: Option<FileId>,
    slots: Vec<SlotAt>,
    step: bool,
    at: Span,
) {
    let Some(file) = file else {
        guards.extend(slots);
        return;
    };
    if slots.is_empty() {
        return;
    }
    if !step {
        guards.extend(slots.iter().copied());
    }
    let index = match lines.iter().position(|(other, _)| *other == file) {
        Some(index) => index,
        None => {
            lines.push((file, FileLine::default()));
            lines.len() - 1
        }
    };
    let line = &mut lines[index].1;
    line.slots.extend(slots);
    if step {
        line.first.get_or_insert(at);
    }
}
