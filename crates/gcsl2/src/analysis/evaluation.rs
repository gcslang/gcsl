//! Static reasons why work may be needed, from the same checked
//! expressions as hover and signature help. No evaluator or host.

pub use gcsl2_check::facts::{EvaluationFact, EvaluationKind};

use super::{Analysis, Facts, FileId, Span, SpanKey, TextSize, collect_column, last_of_each};

/// One link in a static explanation, starting with the operation the
/// reader asked about and working back towards its inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EvaluationStep {
    /// The keyword or callee responsible for this request.
    pub at: Span,
    /// The rule the checker recorded.
    pub kind: EvaluationKind,
    /// What it means in this chain of requests.
    pub detail: &'static str,
}

#[derive(Debug, Default)]
pub(super) struct Evaluations {
    /// In the order of the tokens to annotate.
    facts: Vec<EvaluationFact>,
    /// Index by whole expression. A receiver and its enclosing calls
    /// often start in the very same place.
    expressions: Vec<usize>,
}

impl Evaluations {
    pub(super) fn new(all: &[&Facts]) -> Self {
        let mut found = collect_column(all, |facts| &facts.evaluations);
        last_of_each(&mut found, |fact| fact.span);
        found.sort_unstable_by_key(|fact| SpanKey::of(fact.at));
        let facts: Vec<_> = found.into_iter().copied().collect();
        let mut expressions: Vec<_> = (0..facts.len()).collect();
        expressions.sort_unstable_by_key(|&i| SpanKey::of(facts[i].span));
        Self { facts, expressions }
    }

    fn get(&self, span: Span) -> Option<&EvaluationFact> {
        let i = self
            .expressions
            .binary_search_by_key(&SpanKey::of(span), |&i| SpanKey::of(self.facts[i].span))
            .ok()?;
        Some(&self.facts[self.expressions[i]])
    }
}

impl Analysis {
    /// Recorded rules by keyword or callee, in source order.
    pub fn evaluations(&self, file: FileId) -> &[EvaluationFact] {
        let facts = &self.evaluations.facts;
        let start = facts.partition_point(|fact| fact.at.file < file);
        let end = facts.partition_point(|fact| fact.at.file <= file);
        &facts[start..end]
    }

    /// Explain a keyword or callee at the cursor. Follow direct operands
    /// and known immutable list inputs in this file. No steps means there
    /// is no known rule here. The result predicts neither the path taken
    /// through a program nor how many calls actually run.
    pub fn explain_evaluation(
        &self,
        file: FileId,
        offset: TextSize,
    ) -> impl Iterator<Item = EvaluationStep> {
        let facts = self.evaluations(file);
        let end = facts.partition_point(|fact| fact.at.range.start() <= offset);
        let mut next = facts[..end]
            .last()
            .filter(|f| f.at.range.contains_inclusive(offset));
        let mut demand = Demand::Value;
        std::iter::from_fn(move || {
            let fact = next?;
            // A direct operand is inside this expression. A local's
            // initializer precedes its use. Only follow strict progress,
            // even with incomplete source or a recursive definition.
            next = fact
                .input
                .filter(|input| {
                    input.file == file
                        && (input.range.end() < fact.span.range.end()
                            || (input.range.end() == fact.span.range.end()
                                && input.range.start() > fact.span.range.start()))
                })
                .and_then(|input| self.evaluations.get(input));
            let (detail, input) = explain(fact.kind, demand, next.map(|f| f.kind));
            // A try only settles work created inside it. Following a
            // receiver to an earlier binding crosses that boundary.
            demand = match input {
                Demand::Settle
                    if next.is_some_and(|f| f.span.range.start() < fact.span.range.start()) =>
                {
                    Demand::Value
                }
                _ => input,
            };
            Some(EvaluationStep {
                at: fact.at,
                kind: fact.kind,
                detail,
            })
        })
    }
}

/// What the downstream operation requests of this one. In particular
/// a count goes through map unchanged but becomes a scan at filter.
#[derive(Clone, Copy)]
enum Demand {
    Value,
    Length,
    Prefix,
    Settle,
}

fn explain(
    kind: EvaluationKind,
    demand: Demand,
    input: Option<EvaluationKind>,
) -> (&'static str, Demand) {
    use EvaluationKind::*;
    match kind {
        Defer => (
            "Reaching this statement registers cleanup for when the enclosing scope exits. The most recently registered cleanup runs first.",
            Demand::Value,
        ),
        Parallel => (
            "These branches can run together. The next step waits for every branch to give a value. A failure cancels the remaining branches. Fields inside a value can still be lazy.",
            Demand::Value,
        ),
        Ordered => (
            "This call runs in source order when execution reaches it, even if its result is unused.",
            Demand::Value,
        ),
        OrderedCallback => (
            "An ordered callback makes this call run in source order, even if its result is unused.",
            Demand::Value,
        ),
        ForwardedCallback => (
            "This callback runs in place. The caller determines whether its work is ordered.",
            Demand::Value,
        ),
        Guard => (
            "This guard runs before the enclosing block can give its value.",
            Demand::Value,
        ),
        UnitGuard => (
            "This standalone call returns an empty object. It runs as a guard before the block gives its value, even if the call cannot fail.",
            Demand::Value,
        ),
        ControlGuard => (
            "A guard in this statement makes its control flow necessary before the block can give its value. Only the selected path runs.",
            Demand::Value,
        ),
        Try { guard: true, .. } => (
            "This standalone try runs as a guard before the block gives its value.",
            Demand::Value,
        ),
        Try {
            ordered,
            fallible,
            list,
            ..
        } => {
            let detail = match (ordered, fallible, list) {
                (false, true, true) if input == Some(FallibleFilter) => {
                    "When its result is needed, this try checks the entire filter or stops at a failure. Even the first item must wait because a later test could fail."
                }
                (true, true, true) if input == Some(FallibleFilter) => {
                    "This try runs in source order. It checks the entire filter or stops at a failure because a later test could fail."
                }
                (true, true, true) => {
                    "This try runs in source order. Before returning a list it checks the parts it made that can fail, which can require the entire list."
                }
                (false, true, true) => {
                    "When its result is needed, this try checks the parts of the list it made that can fail. This can require the entire list."
                }
                (true, true, false) => {
                    "This try runs in source order. It checks the parts of its result it made that can fail before choosing a side."
                }
                (false, true, false) => {
                    "When its result is needed, this try checks the parts it made that can fail before choosing a side."
                }
                (true, false, _) => {
                    "This try runs in source order. The checker found no errors for it to catch."
                }
                (false, false, _) => {
                    "This try waits until its result is needed. The checker found no errors for it to catch."
                }
            };
            (
                detail,
                if fallible && list {
                    Demand::Settle
                } else {
                    Demand::Value
                },
            )
        }
        Map => (
            match demand {
                Demand::Length => {
                    "Mapping preserves length. Counting items needs the input length and can skip computing the mapped values."
                }
                Demand::Settle => {
                    "If the mapping can fail, the try may need to check every mapped value."
                }
                _ => "Each mapped value is computed only when needed.",
            },
            demand,
        ),
        Filter | FallibleFilter => (
            match demand {
                Demand::Length => {
                    "Counting matches requires testing inputs to the end, unless a test fails."
                }
                Demand::Prefix => {
                    "The filter stops once it finds enough matches. It may need to test every input."
                }
                Demand::Settle if kind == FallibleFilter => {
                    "The test can fail. The filter's length is only known after the last test succeeds."
                }
                Demand::Settle => {
                    "If the test can fail, the try checks for matches to the end or until a failure."
                }
                Demand::Value => {
                    "The filter tests inputs as matches are requested. Finding a match can require many tests."
                }
            },
            Demand::Value,
        ),
        Take => (
            "Only a prefix is requested. Finding that many matches may still require scanning the input.",
            Demand::Prefix,
        ),
        First => (
            "Only the first item is requested, if there is one.",
            Demand::Prefix,
        ),
        FirstMatching => (
            "A test can require scanning up to the first match or the end of the input.",
            Demand::Value,
        ),
        Length => (
            "Counting items needs the list's length. Whether that requires a scan depends on how the list was built.",
            Demand::Length,
        ),
        Sort => (
            "Sorting needs the whole input before it can give even the first item.",
            Demand::Value,
        ),
    }
}
