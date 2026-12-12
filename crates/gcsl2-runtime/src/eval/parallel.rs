//! Cooperative parallelism. Run a branch up to its next demand, keep
//! its continuation in the branch's slot, and try the remaining branches
//! before giving the host the union of their demands. No Rust recursion or
//! worker threads are required, including for nested groups.
use super::{Arc, Lazy, Line, Machine, Needed, NodeId, NodeKind, RawDemand, Span, Task, Value};

struct Branch {
    name: Option<Arc<str>>,
    value: Lazy,
    place: Span,
    line: Arc<Line>,
}

pub(super) struct Group {
    branches: Vec<Branch>,
    next: usize,
    waiting: Vec<RawDemand>,
    needs: Vec<Needed>,
}

impl Group {
    pub(super) fn dependencies(&self, values: &mut Vec<Lazy>) {
        values.extend(self.branches.iter().map(|branch| branch.value.clone()));
    }

    pub(super) fn line(&self) -> &Arc<Line> {
        &self.branches[self.next - 1].line
    }
}

impl Machine<'_> {
    pub(super) fn start_group(&mut self, names: &[Option<Arc<str>>], nodes: &[NodeId]) {
        let branches = names
            .iter()
            .zip(nodes)
            .map(|(name, &id)| {
                let node = self.code().node(id);
                let NodeKind::Load(slot) = node.kind else {
                    unreachable!("each branch has its own slot")
                };
                Branch {
                    name: name.clone(),
                    value: self.env().slot(self.program, slot).clone(),
                    place: node.span,
                    line: Line::new(),
                }
            })
            .collect();
        self.tasks.push(Task::Parallel(Box::new(Group {
            branches,
            next: 0,
            waiting: Vec::new(),
            needs: Vec::new(),
        })));
    }

    pub(super) fn advance_group(&mut self, mut group: Box<Group>) {
        while let Some(branch) = group.branches.get(group.next) {
            group.next += 1;
            if branch.value.computed().is_none() {
                let (value, place) = (branch.value.clone(), branch.place);
                self.tasks.push(Task::Branch(group));
                self.force_at(&value, Some(place));
                return;
            }
        }
        if !group.waiting.is_empty() {
            group.next = 0;
            let mut waiting = std::mem::take(&mut group.waiting).into_iter();
            self.stopping = waiting.next();
            self.siblings.extend(waiting);
            self.sibling_needs.append(&mut group.needs);
            self.tasks.push(Task::Parallel(group));
            return;
        }
        self.values
            .push(Value::object(group.branches.into_iter().filter_map(|b| {
                Some((
                    b.name?,
                    b.value.computed().expect("finished branch").clone(),
                ))
            })));
    }

    /// A branch unwinding through a pending cleanup has already failed.
    /// Do not race it against fresh work or discard the original abort.
    /// A try inside that branch may still recover, in which case the
    /// other branches remain runnable.
    pub(super) fn suspended_branch(&mut self) -> Option<usize> {
        let mut end = self.tasks.len();
        loop {
            let at = self.tasks[..end].iter().rposition(|task| {
                // An ongoing cleanup from a cancelled branch can have
                // several pending calls of its own, including nested groups.
                if let Task::Deferred(cleanup) = task
                    && let Some(waiting) = &cleanup.waiting
                {
                    self.siblings
                        .extend(waiting.iter().filter(|d| !d.is_settled()).cloned());
                }
                matches!(task, Task::Branch(_))
            })?;
            let above = &self.tasks[at + 1..];
            let escaping = above.iter().enumerate().any(|(i, task)| {
                let Task::Cleaning(_, Some((error, context))) = task else { return false };
                if error.is_abort() {
                    return true;
                }
                let target = super::catcher(context);
                !above[..i].iter().any(|task| {
                    matches!(task, Task::TryEnd(frame) if target.is_some_and(|t| Arc::ptr_eq(t, &frame.activation)))
                })
            });
            if !escaping {
                return Some(at);
            }
            // Replace the join with the cancelled siblings' cleanups.
            // The branch's original unwind stays above them on the stack.
            let Task::Branch(group) = self.tasks.remove(at) else {
                unreachable!()
            };
            let start = self.tasks.len();
            self.cancel_siblings(*group);
            let added = self.tasks.len() - start;
            self.tasks[at..].rotate_right(added);
            end = at + added;
        }
    }

    pub(super) fn park_branch(&mut self, at: usize, demand: RawDemand) {
        let mut needs = self.needed();
        // The outermost running cleanup owns everything above it. Save
        // the actual calls so a sibling failure can requeue it without
        // losing pending work or reconstructing its traces.
        if let Some(Task::Cleaning(cleanup, _)) = self.tasks[at + 1..]
            .iter_mut()
            .find(|task| matches!(task, Task::Cleaning(..)))
        {
            let calls = std::iter::once(&demand).chain(&self.siblings);
            cleanup.waiting = Some(Arc::new(calls.cloned().collect()));
        }
        self.set_aside(at + 1);
        // A branch already waiting on a previous turn only pushed Resume.
        self.tasks.truncate(at + 1);
        let Some(Task::Branch(mut group)) = self.tasks.pop() else {
            unreachable!("located a branch before cutting")
        };
        group.waiting.push(demand);
        group.waiting.append(&mut self.siblings);
        group.needs.append(&mut needs);
        group.needs.append(&mut self.sibling_needs);
        self.tasks.push(Task::Parallel(group));
    }

    pub(super) fn cancel_siblings(&mut self, group: Group) {
        // Only ordered calls belong exclusively to a branch. Leave shared
        // lazy computations available to other readers. Walk one suspended
        // piece at a time, without holding two value locks at once.
        let mut todo: Vec<_> = group
            .branches
            .into_iter()
            .enumerate()
            .filter(|(index, _)| *index + 1 != group.next)
            .map(|(_, b)| (b.value, b.line))
            .collect();
        while let Some((mut value, line)) = todo.pop() {
            let mut cleaning = false;
            loop {
                if value.computed().is_some() {
                    break;
                }
                let next = {
                    let state = value.lock();
                    let super::State::Suspended { work, .. } = &*state else {
                        break;
                    };
                    for task in &work.tasks {
                        match task {
                            Task::Deferred(cleanup) | Task::Cleaning(cleanup, _)
                                if Arc::ptr_eq(&cleanup.line, &line) =>
                            {
                                self.tasks.push(Task::Deferred(cleanup.clone()));
                                if matches!(task, Task::Cleaning(..)) {
                                    // Finish an in-flight cleanup. It owns
                                    // any nested cleanups and pending calls.
                                    cleaning = true;
                                    break;
                                }
                            }
                            Task::Parallel(nested) => {
                                todo.extend(
                                    nested
                                        .branches
                                        .iter()
                                        .map(|b| (b.value.clone(), b.line.clone())),
                                );
                            }
                            _ => {}
                        }
                    }
                    if cleaning {
                        break;
                    }
                    let Some(Task::Resume(next, ..)) = work.tasks.last() else {
                        break;
                    };
                    next.clone()
                };
                value = next;
            }
            if !cleaning {
                self.line.cancel(&line);
            }
        }
    }

    // In a control plan, normal fallthrough continues with the outer
    // block, while a return skips that continuation. Move just this
    // scope's cleanups ahead of the continuation on the normal path.
    pub(super) fn end_defers(&mut self, count: usize, next: NodeId) {
        let mut cleanups = Vec::with_capacity(count);
        let mut at = self.tasks.len();
        while cleanups.len() < count {
            at -= 1;
            if matches!(self.tasks[at], Task::Deferred(_)) {
                cleanups.push(self.tasks.remove(at));
            }
        }
        self.tasks.push(Task::Eval(next));
        self.tasks.extend(cleanups.into_iter().rev());
    }
}
