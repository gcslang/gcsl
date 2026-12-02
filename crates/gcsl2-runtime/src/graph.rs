//! A program's shared graph of values.
//!
//! A host loads a program once and makes many requests into it, on threads
//! of its choosing: see `docs/design/effects-and-requests.md`, section 3. The
//! values those requests compute are one graph, which they share, so that
//! each value is computed at most once however many requests need it.
//!
//! The graph holds the program, and each global's lazy value, made the
//! first time code reads one of its fragment's globals, when the fragment's
//! root body is run. Running a root body only makes pending values,
//! computing nothing, so it is run under the fragment's lock. A global
//! lives as long as the graph: the program keeps every value it has
//! computed until it is dropped (Jack's decision 7 on the plan).
//!
//! The graph also keeps what the entry fragment's root node reads, so that
//! every request for the program's value reads the same slots. The root
//! node itself is evaluated again for each request, from those slots, as a
//! value made by code that runs is; the slots are computed once.

use std::sync::{Arc, OnceLock};

use crate::error::EvalError;
use crate::eval::{self, Machine};
use crate::ir::{BodyId, FragmentId, GlobalId, Program};
use crate::lazy::{Code, Env, Lazy};
use crate::value::Value;

/// A program's shared graph of values: see [the module
/// documentation](self).
pub struct Graph {
    program: Arc<Program>,
    /// For each fragment, once its root body has run, the lazy values of
    /// the slots its entry node reads, if it has one.
    roots: Box<[OnceLock<Box<[Lazy]>>]>,
    /// The lazy value of each global, once its fragment's root body has
    /// run.
    globals: Box<[OnceLock<Lazy>]>,
}

impl Graph {
    /// A graph of `program`'s values, none of them made yet.
    pub fn new(program: impl Into<Arc<Program>>) -> Self {
        let program = program.into();
        Self {
            roots: (0..program.fragment_count())
                .map(|_| OnceLock::new())
                .collect(),
            globals: (0..program.global_count())
                .map(|_| OnceLock::new())
                .collect(),
            program,
        }
    }

    /// The program.
    pub fn program(&self) -> &Arc<Program> {
        &self.program
    }

    /// The program's value, computed in full: every field of an object it
    /// gives, however deeply nested, is computed before it returns. The
    /// values it reads are the graph's, so a second call computes again
    /// only the root node, from slots already computed.
    ///
    /// # Errors
    ///
    /// The first error raised while evaluating.
    pub fn evaluate(&self) -> Result<Value, EvalError> {
        #[cfg(feature = "cut-check")]
        return eval::cut::compare(
            |cutting| {
                // The plain run is made on a graph of its own, so that the
                // run that cuts computes everything again, on this one.
                if cutting {
                    Machine::new(self, true).run()
                } else {
                    Machine::new(&Graph::new(self.program.clone()), false).run()
                }
            },
            eval::same_outcome,
            |outcome| format!("{outcome:?}"),
        );
        #[cfg(not(feature = "cut-check"))]
        Machine::new(self, false).run()
    }

    /// The message of `error`, an error that was thrown and not caught, as
    /// its `message()` method gives it, reading the graph's values: `None`
    /// if the program has no way to give it, or giving it fails.
    pub fn message(&self, error: &EvalError) -> Option<String> {
        eval::message(self, error)
    }

    /// What the entry node of `fragment`'s root body reads, after running
    /// the root body if it has not been run.
    pub(crate) fn root(&self, fragment: FragmentId) -> Env {
        Env {
            fragment,
            body: BodyId::ROOT,
            code: Code::Entry,
            values: self.run_root(fragment).into(),
        }
    }

    /// Runs `fragment`'s root body, unless it has been run, which makes
    /// its globals. Returns the lazy values of the slots its entry node
    /// reads.
    fn run_root(&self, fragment: FragmentId) -> &[Lazy] {
        self.roots[fragment.index()].get_or_init(|| {
            let program = &*self.program;
            let (slots, env) = eval::run(program, fragment, BodyId::ROOT, Vec::new(), &[], &None);
            for (global, slot) in program.fragment_globals(fragment) {
                let made = self.globals[global.index()].set(slots[slot.index()].clone());
                debug_assert!(made.is_ok(), "a global is made once, by its fragment");
            }
            env.values
        })
    }

    /// The lazy value of `global`, after running its fragment's root body
    /// if this is the first of its globals read.
    pub(crate) fn global(&self, global: GlobalId) -> Lazy {
        if let Some(lazy) = self.globals[global.index()].get() {
            return lazy.clone();
        }
        self.run_root(self.program.global(global).fragment);
        self.globals[global.index()]
            .get()
            .expect("running a fragment's root body makes its globals")
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use gcsl2_diagnostics::{SourceMap, Span, TextRange, TextSize};

    use super::*;
    use crate::int::Int;
    use crate::ir::{ArithOp, NodeId, NodeKind, NumKind, ProgramBuilder};
    use crate::lazy::count;

    pub(super) fn span() -> Span {
        Span::new(
            SourceMap::new().add("test", ""),
            TextRange::at(TextSize::new(0), TextSize::new(1)),
        )
    }

    pub(super) fn int(builder: &mut ProgramBuilder, value: i64) -> NodeId {
        builder.add(NodeKind::Const(Value::Int(Int::from(value))), span())
    }

    /// A program of `count` fragments, each with one global that adds one
    /// to the global of the fragment before, read twice, and whose value
    /// is the last global.
    pub(super) fn chain(count: usize) -> Program {
        let mut builder = ProgramBuilder::new();
        let one = int(&mut builder, 1);
        let mut global = {
            let slot = builder.slot(one);
            builder.global(BodyId::ROOT, slot)
        };
        for _ in 1..count {
            let root = builder.begin_fragment();
            let saved = builder.open_only(vec![root]);
            let a = builder.add(NodeKind::Global(global), span());
            let b = builder.add(NodeKind::Global(global), span());
            let sum = builder.add(NodeKind::Arith(ArithOp::Add, NumKind::Int, a, b), span());
            let one = int(&mut builder, 1);
            let next = builder.add(
                NodeKind::Arith(ArithOp::Sub, NumKind::Int, sum, one),
                span(),
            );
            let slot = builder.slot(next);
            global = builder.global(root, slot);
            builder.reopen_only(saved);
        }
        let entry = builder.begin_fragment();
        builder.open_only(vec![entry]);
        let root = builder.add(NodeKind::Global(global), span());
        builder.finish(root)
    }

    #[test]
    fn a_graph_makes_its_globals_once_however_often_it_is_evaluated() {
        let graph = Graph::new(chain(100));
        assert_eq!(graph.evaluate().unwrap().to_string(), "1");
        let kept = count::live();
        for _ in 0..3 {
            assert_eq!(graph.evaluate().unwrap().to_string(), "1");
            assert_eq!(count::live(), kept, "an evaluation keeps nothing more");
        }
        drop(graph);
        assert!(count::live() < kept, "a dropped graph lets its values go");
    }
}
