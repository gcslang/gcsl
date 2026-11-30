//! Checking strings.

use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::Value;
use gcsl2_runtime::ir::{NodeId, NodeKind};
use gcsl2_syntax::ast::{Expr, StringExpr, StringPart};
use gcsl2_syntax::string::{Cooked, Piece, cook};

use crate::{Checker, Ty, Typed};

impl Checker {
    /// A string literal, with its interpolations.
    pub(crate) fn string(&mut self, string: &StringExpr) -> Typed {
        let span = self.span(string.syntax());
        // An unclosed string has been reported by the parser.
        let mut ok = string.is_closed();
        if let Some(tag) = string.tag()
            && tag.text() != "r"
        {
            let tag_span = Span::new(self.file, tag.text_range());
            self.report(
                Diagnostic::error(format!("there is no string tag `{}`", tag.text()), tag_span)
                    .with_note("the only string tag so far is `r`, which makes a raw string")
                    .with_note("a name directly before a quote is a tag"),
            );
            ok = false;
        }

        let parts: Vec<StringPart> = string.parts().collect();
        let mut pieces = Vec::with_capacity(parts.len());
        let mut values = Vec::new();
        for part in &parts {
            match part {
                StringPart::Text(token) => pieces.push(Piece::Text(token.text())),
                StringPart::Interpolation(interpolation) => {
                    pieces.push(Piece::Interpolation);
                    let value = interpolation
                        .expr()
                        .and_then(|expr| self.interpolated(&expr));
                    ok &= value.is_some();
                    values.extend(value);
                }
            }
        }
        if !ok {
            return Typed {
                node: None,
                ty: Ty::String,
            };
        }

        let mut texts: Vec<Arc<str>> = Vec::with_capacity(values.len() + 1);
        let mut text = String::new();
        for piece in cook(&pieces, string.is_raw()) {
            match piece {
                Cooked::Text(more) => text.push_str(&more),
                Cooked::Interpolation => texts.push(std::mem::take(&mut text).into()),
            }
        }
        texts.push(text.into());
        let kind = if values.is_empty() {
            let text = texts.pop().expect("a string has text");
            NodeKind::Const(Value::String(text))
        } else {
            NodeKind::Interpolate { texts, values }
        };
        Typed::new(self.add(kind, span), Ty::String)
    }

    /// An interpolated expression, which must have text: `None`, having
    /// reported it, if it does not.
    fn interpolated(&mut self, expr: &Expr) -> Option<NodeId> {
        let typed = self.expr(expr);
        match typed.ty {
            Ty::String | Ty::Int | Ty::Float | Ty::Bool => typed.node,
            Ty::Error => None,
            other => {
                let span = self.span(expr.syntax());
                self.report(
                    Diagnostic::error("this value cannot be interpolated into a string", span)
                        .with_primary_label(format!("this is {}", other.with_article()))
                        .with_note("only strings, numbers and booleans can be interpolated so far"),
                );
                None
            }
        }
    }
}
