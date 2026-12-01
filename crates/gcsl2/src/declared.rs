//! What units declare, as questions with remembered answers: plan step 4
//! of `docs/design/checker-on-the-engine.md`.
//!
//! - [`Declared`]: what a unit's files declare at their top level, and
//!   the order their statements are checked in, from their syntax alone:
//!   see [`gcsl2_check::declarations`]. It depends only on the files'
//!   syntax trees, so it cannot cycle, and an edit to one file finds again
//!   only its own unit's.
//!
//! The loader gives each unit's answer to the checker with the unit, and
//! the checker reads it rather than working it out again.

use std::sync::Arc;

use gcsl2_check::Declarations;
use gcsl2_diagnostics::FileId;
use gcsl2_engine::{CutShort, Cx, Cycle, Question};
use gcsl2_syntax::Parse;

use crate::files::{Env, Parsed};

/// What the unit whose files are these, in its order, declares.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Declared(pub(crate) Arc<[FileId]>);

impl Question<Env> for Declared {
    type Answer = Arc<Declarations>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        let parses = self
            .0
            .iter()
            .map(|file| cx.ask(&Parsed(*file)))
            .collect::<Result<Vec<_>, _>>()?;
        let files: Vec<(FileId, &Parse)> = self
            .0
            .iter()
            .copied()
            .zip(parses.iter().map(|parse| &**parse))
            .collect();
        Ok(Arc::new(gcsl2_check::declarations(&files)))
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("what a unit declares asks only for its files' syntax")
    }

    fn same(old: &Self::Answer, new: &Self::Answer) -> bool {
        old == new
    }
}
