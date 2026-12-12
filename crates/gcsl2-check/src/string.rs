//! Checking strings.

use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::ir::{NodeId, NodeKind};
use gcsl2_runtime::{Builtin, Value};
use gcsl2_syntax::ast::{Expr, StringExpr, StringPart};
use gcsl2_syntax::string::{Cooked, Piece, cook};

use crate::list::ListBuilder;
use crate::ty::Literal;
use crate::{Checker, Ty, Typed};

impl Checker<'_> {
    /// A string literal, with its interpolations.
    pub(crate) fn string(&mut self, string: &StringExpr) -> Typed {
        let span = self.span(string.syntax());
        // An unclosed string has been reported by the parser.
        let mut ok = string.is_closed();
        let parts: Vec<StringPart> = string.parts().collect();
        if string.tag().is_some_and(|tag| tag.text() == "cmd") {
            return self.command_words(&parts, span, ok);
        }
        let regex = string.tag().is_some_and(|tag| tag.text() == "re");
        if let Some(tag) = string.tag()
            && !regex
            && tag.text() != "r"
        {
            let tag_span = Span::new(self.file, tag.text_range());
            self.report(
                Diagnostic::error(format!("there is no string tag `{}`", tag.text()), tag_span)
                    .with_note(
                        "use `r` for raw text, `re` for a pattern, or `cmd` for command arguments",
                    )
                    .with_note("a name directly before a quote is a tag"),
            );
            ok = false;
        }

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
                    let value = if regex {
                        let at = self.span(interpolation.syntax());
                        value.and_then(|node| {
                            // As in ordinary strings, text_of leaves primitive
                            // numbers and booleans to the interpolation node.
                            let text =
                                self.string_value(vec!["".into(), "".into()], vec![node], at);
                            self.regex_call(self.prelude.regex_escape, text.node?, at)
                                .node
                        })
                    } else {
                        value
                    };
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
        for piece in cook(&pieces, regex || string.is_raw()) {
            match piece {
                Cooked::Text(more) => text.push_str(&more),
                Cooked::Interpolation => texts.push(std::mem::take(&mut text).into()),
            }
        }
        texts.push(text.into());
        if !regex {
            return self.string_value(texts, values, span);
        }
        let constructor = if values.is_empty() {
            if let Some(reason) = Builtin::regex_error(&texts[0]) {
                self.report(
                    Diagnostic::error("invalid regular expression", span).with_note(reason),
                );
                return Typed::ERROR;
            }
            self.prelude.regex_literal
        } else {
            self.prelude.regex_interpolated
        };
        let pattern = self.string_value(texts, values, span);
        match pattern.node {
            Some(node) => self.regex_call(constructor, node, span),
            None => Typed::ERROR,
        }
    }

    fn regex_call(
        &mut self,
        function: Option<crate::function::DefId>,
        node: NodeId,
        span: Span,
    ) -> Typed {
        let Some(id) = function else {
            return Typed::ERROR;
        };
        let callee = self.def_ref(id, span);
        let argument = self.slot(node);
        self.call_with_operands(callee, &[(0, Ty::String, argument, span)], None, "re", span)
    }

    fn string_value(&mut self, mut texts: Vec<Arc<str>>, values: Vec<NodeId>, span: Span) -> Typed {
        let (kind, ty) = if values.is_empty() {
            let text = texts.pop().expect("a string has text");
            (
                NodeKind::Const(Value::String(text.clone())),
                Ty::Literal(Literal::String(text)),
            )
        } else {
            (NodeKind::Interpolate { texts, values }, Ty::String)
        };
        Typed::new(self.add(kind, span), ty)
    }

    /// Split before substituting. A scalar can be part of a word, but
    /// the number of arguments in a list may only be known at run time.
    fn command_words(&mut self, parts: &[StringPart], span: Span, mut ok: bool) -> Typed {
        let mut expressions = parts.iter().filter_map(|part| match part {
            StringPart::Interpolation(part) => Some(part),
            _ => None,
        });
        let pieces: Vec<_> = parts
            .iter()
            .map(|part| match part {
                StringPart::Text(token) => Piece::Text(token.text()),
                StringPart::Interpolation(_) => Piece::Interpolation,
            })
            .collect();
        let mut args = ListBuilder::default();
        let mut word = Word::default();
        let mut cooked = cook(&pieces, false).into_iter().peekable();
        while let Some(piece) = cooked.next() {
            match piece {
                Cooked::Text(text) => {
                    for chunk in text.split_inclusive(char::is_whitespace) {
                        let literal = chunk.trim_end();
                        word.tail.push_str(literal);
                        if literal.len() != chunk.len() {
                            word.flush(self, &mut args, span);
                        }
                    }
                }
                Cooked::Interpolation => {
                    let Some(expr) = expressions.next().and_then(|part| part.expr()) else {
                        ok = false;
                        continue;
                    };
                    let at = self.span(expr.syntax());
                    let value = self.expr(&expr);
                    if value.ty.is_list() {
                        let separated = match cooked.peek() {
                            None => true,
                            Some(Cooked::Text(next)) => next.starts_with(char::is_whitespace),
                            Some(Cooked::Interpolation) => false,
                        };
                        if !word.is_empty() || !separated {
                            self.report(Diagnostic::error("a list needs a word of its own in a command", at)
                                .with_help("put whitespace around the interpolation to spread the arguments"));
                            ok = false;
                        } else if !value.ty.fits(&Ty::List(Arc::new(Ty::String))) {
                            self.report(
                                Diagnostic::error(
                                    "command arguments must be a list of strings",
                                    at,
                                )
                                .with_primary_label(format!("this is {}", value.ty.with_article())),
                            );
                            ok = false;
                        } else {
                            ok &= args.spread(value).is_ok();
                        }
                    } else if value.ty != Ty::Error
                        && let Some(node) = self.text_of(value, &expr, at)
                    {
                        word.texts.push(std::mem::take(&mut word.tail).into());
                        word.values.push(node);
                    } else {
                        ok = false;
                    }
                }
            }
        }
        if !ok {
            return Typed::ERROR;
        }
        word.flush(self, &mut args, span);
        args.finish(self, span)
    }

    /// An interpolated expression, whose type must implement `ToString`:
    /// `None`, having reported it, if it does not. See
    /// [`Checker::text_of`].
    fn interpolated(&mut self, expr: &Expr) -> Option<NodeId> {
        let typed = self.expr(expr);
        if typed.ty == Ty::Error {
            return None;
        }
        let span = self.span(expr.syntax());
        self.text_of(typed, expr, span)
    }
}

#[derive(Default)]
struct Word {
    texts: Vec<Arc<str>>,
    values: Vec<NodeId>,
    tail: String,
}

impl Word {
    fn is_empty(&self) -> bool {
        self.values.is_empty() && self.tail.is_empty()
    }

    fn flush(&mut self, checker: &mut Checker<'_>, args: &mut ListBuilder, span: Span) {
        if self.is_empty() {
            return;
        }
        let mut word = std::mem::take(self);
        word.texts.push(word.tail.into());
        let arg = checker.string_value(word.texts, word.values, span);
        args.item(checker, arg);
    }
}
