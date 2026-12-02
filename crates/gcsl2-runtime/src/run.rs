//! A request into a program: a host asking its graph for one value.
//!
//! A [`Run`] owns its work and its main line, so that it can be kept
//! between steps and moved between threads: see
//! `docs/design/effects-and-requests.md`, section 3. A step runs the work
//! on the calling thread until it finishes, or until it needs a result a
//! host has not given yet. Every call is issued to the graph's
//! [`Issue`](crate::Issue) on that thread, which answers at once, perhaps
//! with a [`Pending`](crate::Pending) result.
//!
//! A run that waits has been cut at every value it was computing, so that
//! each value holds its own work, which any run that needs the value takes
//! up once what it waits for is settled. The run keeps only what is below
//! them. Stepping it again takes the lowest value up, if it can.

use std::sync::Arc;

use crate::error::EvalError;
use crate::eval::{Machine, Stopped, Strand};
use crate::graph::Graph;
use crate::operation::{Line, RawDemand};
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
    /// The run must wait for these calls: step it again once one is
    /// settled. Stepping it before only stops it again.
    Waiting(Vec<RawDemand>),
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
        match machine.run_until_stopped() {
            Stopped::Finished(outcome) => RunStop::Finished(outcome),
            Stopped::Waiting(strand, demand) => {
                self.strand = Some(strand);
                RunStop::Waiting(vec![demand])
            }
        }
    }
}
