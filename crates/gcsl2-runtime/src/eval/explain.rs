//! A thunk's explanation observes a single execution. The value and
//! each part share that invocation's lazy slots, including operands of a
//! short-circuited operator that have not run yet.

use super::{
    EvalError, FieldName, Function, Lazy, Machine, NodeId, NodeKind, Object, Program, Shape, Value,
    call_inputs, pair,
};
use std::sync::Arc;

impl Machine<'_> {
    pub(super) fn explain(&mut self, id: NodeId) -> Result<(), EvalError> {
        let Value::Function(f) = self.pop().plain() else {
            unreachable!("explanation takes a thunk")
        };
        let code = self.code();
        let node = code.node(id);
        let NodeKind::BuiltinMany(_, args) = &node.kind else {
            unreachable!()
        };
        let NodeKind::Load(state) = code.node(args[1]).kind else {
            unreachable!("a primitive reads its inputs")
        };
        let state = self.env().slot(self.program, state).clone();
        let mut inputs = call_inputs(self.program, &f, std::iter::empty());
        if self.program.body(f.body()).is_stateful() {
            inputs.push(Some(state.clone()));
        }
        self.enter_call(&f, inputs, node.span, Some(state))
    }
}

pub(super) struct Report {
    text: Value,
    parts: Value,
    state: Option<Lazy>,
}

impl Report {
    pub(super) fn new(program: &Program, f: &Function, slots: &[Lazy], state: Lazy) -> Self {
        let (fragment, body) = f.body();
        let explanation = program
            .fragment(fragment)
            .inspected_body(body)
            .and_then(|info| info.signature.explanation.as_ref());
        let text = explanation.map_or_else(
            || Value::from(f.name()),
            |info| program.source_text(info.source),
        );
        let parts = Value::list(explanation.into_iter().flat_map(|info| &info.parts).map(
            |(span, slot)| {
                record([
                    ("text", Lazy::done(program.source_text(*span))),
                    ("value", slots[slot.index()].clone()),
                ])
            },
        ));
        Self {
            text,
            parts,
            state: (!program.body(f.body()).is_stateful()).then_some(state),
        }
    }

    pub(super) fn finish(self, result: Value) -> Value {
        let (value, state) = match self.state {
            Some(state) => (Lazy::done(result), state),
            None => {
                let Value::Object(pair) = result else {
                    unreachable!("a stateful lambda returns a pair")
                };
                (pair.fields()[0].clone(), pair.fields()[1].clone())
            }
        };
        let report = record([
            ("value", value),
            ("text", Lazy::done(self.text)),
            ("parts", Lazy::done(self.parts)),
        ]);
        pair(Lazy::done(report), state)
    }
}

fn record<const N: usize>(fields: [(&str, Lazy); N]) -> Value {
    let (names, values): (Vec<_>, Vec<_>) = fields
        .into_iter()
        .map(|(name, value)| (FieldName::keyed(name.into()), value))
        .unzip();
    Value::Object(Object::new(
        Arc::new(Shape::new(names)),
        values.into_boxed_slice(),
    ))
}
