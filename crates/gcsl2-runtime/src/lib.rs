//! GCSL 2's values and evaluator.
//!
//! The runtime knows nothing of syntax or types. It runs [`ir::Program`]s,
//! which the checker produces with every operation resolved, and computes
//! [`Value`]s. Everything here can be shared between threads.
//!
//! Numbers follow Python's semantics, with one difference: a [`Float`] is
//! always finite. See [`Int`] and [`Float`].

mod error;
mod eval;
mod float;
mod int;
pub mod ir;
mod value;

pub use error::{ArithError, EvalError};
pub use eval::evaluate;
pub use float::Float;
pub use int::{Int, MAX_INT_BITS};
pub use value::Value;

#[cfg(test)]
mod tests {
    use gcsl2_diagnostics::{FileId, SourceMap, Span, TextRange, TextSize};

    use super::*;
    use crate::ir::{ArithOp, CmpKind, CmpOp, NodeKind, NumKind, Program, ProgramBuilder};

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn values_and_programs_can_be_shared_between_threads() {
        assert_send_sync::<Value>();
        assert_send_sync::<Program>();
        assert_send_sync::<EvalError>();
    }

    fn file() -> FileId {
        SourceMap::new().add("test", "")
    }

    fn span(start: u32) -> Span {
        Span::new(
            file(),
            TextRange::at(TextSize::new(start), TextSize::new(1)),
        )
    }

    #[test]
    fn evaluates_operands_in_order_and_reports_the_divisor() {
        let mut builder = ProgramBuilder::new();
        let one = builder.add(NodeKind::Const(Value::Int(Int::from(1))), span(0));
        let zero = builder.add(NodeKind::Const(Value::Int(Int::from(0))), span(4));
        let div = builder.add(
            NodeKind::Arith(ArithOp::FloorDiv, NumKind::Int, one, zero),
            span(0),
        );
        let error = evaluate(&builder.finish(div)).unwrap_err();
        assert_eq!(error.kind, ArithError::DivisionByZero);
        assert_eq!(error.span, span(4));
    }

    #[test]
    fn deep_programs_do_not_overflow_the_stack() {
        // Far deeper than the parser allows: the evaluator does not recurse.
        let mut builder = ProgramBuilder::new();
        let mut node = builder.add(NodeKind::Const(Value::Int(Int::from(0))), span(0));
        for _ in 0..1_000_000 {
            let one = builder.add(NodeKind::Const(Value::Int(Int::from(1))), span(0));
            node = builder.add(
                NodeKind::Arith(ArithOp::Add, NumKind::Int, node, one),
                span(0),
            );
        }
        let float = builder.add(NodeKind::IntToFloat(node), span(0));
        let half = builder.add(
            NodeKind::Const(Value::Float(Float::new(0.5).unwrap())),
            span(0),
        );
        let sum = builder.add(
            NodeKind::Arith(ArithOp::Add, NumKind::Float, float, half),
            span(0),
        );
        let limit = builder.add(NodeKind::Const(Value::Int(Int::from(1_000_000))), span(0));
        let compare = builder.add(
            NodeKind::Compare(CmpOp::Gt, CmpKind::FloatInt, sum, limit),
            span(0),
        );
        assert_eq!(
            evaluate(&builder.finish(compare)).unwrap(),
            Value::Bool(true)
        );
    }
}
