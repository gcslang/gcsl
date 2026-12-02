//! A request into a program: a host asking its graph for one value.
//!
//! A [`Run`] owns its work and its main line, so that it can be kept
//! between steps and moved between threads: see
//! `docs/design/effects-and-requests.md`, section 3. A step runs the work
//! on the calling thread until it finishes. Every operation is answered at
//! once, by the graph's [`Issue`](crate::Issue), on that thread.

use std::sync::Arc;

use crate::error::EvalError;
use crate::eval::{Machine, Strand};
use crate::graph::Graph;
use crate::operation::Line;
use crate::value::Value;

/// A request into a program's graph: what it computes, and the main line
/// its ordered calls are numbered on.
pub struct Run {
    graph: Arc<Graph>,
    line: Arc<Line>,
    /// What is left to do, until it has finished.
    strand: Option<Strand>,
}

/// Why a step of a [`Run`] stopped.
#[derive(Debug)]
pub enum RunStop {
    /// The run finished, with its value computed in full, or failed.
    Finished(Result<Value, EvalError>),
}

impl Run {
    /// A run that computes the value of `graph`'s program in full.
    pub fn new(graph: Arc<Graph>) -> Self {
        Self {
            line: Line::new(),
            strand: Some(Strand::root(&graph)),
            graph,
        }
    }

    /// Runs it, on this thread, until it stops.
    ///
    /// # Panics
    ///
    /// If it has finished already.
    pub fn step(&mut self) -> RunStop {
        let strand = self
            .strand
            .take()
            .expect("a run that has finished is not stepped again");
        let machine = Machine::resume(&self.graph, strand, self.line.clone(), false);
        RunStop::Finished(machine.run())
    }
}
