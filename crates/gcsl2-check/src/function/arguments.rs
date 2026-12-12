//! Match a call once. Checking needs the argument for each parameter,
//! while signature help needs the parameters for each argument, including
//! the usable parts of incomplete calls.

use std::cell::LazyCell;
use std::collections::HashMap;
use std::fmt::Display;

use gcsl2_diagnostics::{Diagnostic, Span, TextRange};
use gcsl2_syntax::ast::{Arg, BlockExpr};
use gcsl2_syntax::name;

use super::{Given, Spreading, param_name};
use crate::expr::quoted;
use crate::suggest::similar;
use crate::ty::ParamTy;
use crate::{Checker, Ty};

/// The signature in an argument diagnostic, rendered only on error.
pub(crate) enum ArgumentTarget<'a> {
    Function(&'a dyn Display),
    Property(&'a str, &'a crate::ty::FnTy),
}

/// What fills a parameter. A known-length spread can fill several
/// consecutive positional parameters with the same argument.
enum Source<'a> {
    Default,
    Argument(usize),
    Block(&'a BlockExpr),
    Rest(Vec<usize>),
}

pub(crate) struct Matched<'a> {
    pub(crate) args: &'a [Arg],
    sources: Vec<Source<'a>>,
    valid: bool,
}

impl Matched<'_> {
    /// The arguments in parameter order, only for a valid call.
    pub(crate) fn given(self) -> Option<Vec<Given>> {
        let args = self.args;
        self.valid.then(|| {
            self.sources
                .into_iter()
                .map(|source| match source {
                    Source::Default => Given::Nothing,
                    Source::Argument(i) => Given::One(args[i].clone()),
                    Source::Block(block) => Given::Block(block.clone()),
                    Source::Rest(indices) => {
                        Given::Rest(indices.into_iter().map(|i| args[i].clone()).collect())
                    }
                })
                .collect()
        })
    }

    /// The inverse, in argument order. An invalid argument has no
    /// parameters, leaving the other arguments available to the editor.
    pub(crate) fn by_argument(&self) -> (Vec<Vec<usize>>, Option<usize>) {
        let mut filled = vec![Vec::new(); self.args.len()];
        let mut block = None;
        for (index, source) in self.sources.iter().enumerate() {
            match source {
                Source::Default => {}
                Source::Argument(i) => filled[*i].push(index),
                Source::Block(_) => block = Some(index),
                Source::Rest(indices) => {
                    for i in indices {
                        filled[*i].push(index);
                    }
                }
            }
        }
        (filled, block)
    }
}

/// A wide call can supply hundreds of parameters by name. As with a
/// positional search, the first declaration wins on duplicates.
fn parameter_names(params: &[ParamTy]) -> HashMap<&str, usize> {
    let mut names = HashMap::with_capacity(params.len());
    for (index, param) in params.iter().enumerate() {
        if let Some(name) = param.name.as_deref() {
            names.entry(name).or_insert(index);
        }
    }
    names
}

impl Checker<'_> {
    /// Matches a call's arguments to its parameters: positional
    /// ones in order to the parameters that allow them, named ones by
    /// name, the trailing block to the last positional parameter,
    /// and those left to a rest parameter. Report mismatches, showing
    /// the target only when a diagnostic needs it.
    pub(crate) fn match_args<'a>(
        &mut self,
        params: &[ParamTy],
        target: ArgumentTarget<'_>,
        args: &'a [Arg],
        trailing: Option<&'a BlockExpr>,
        spreads: &HashMap<TextRange, Spreading>,
        span: Span,
    ) -> Matched<'a> {
        let noun = match target {
            ArgumentTarget::Function(_) => "function",
            ArgumentTarget::Property(..) => "property",
        };
        let shown = LazyCell::new(|| match target {
            ArgumentTarget::Function(signature) => signature.to_string(),
            ArgumentTarget::Property(name, ty) => {
                format!("property {name}{}", crate::properties::params_shown(ty))
            }
        });
        let mut given: Vec<Source> = params.iter().map(|_| Source::Default).collect();
        let mut by_name = None;
        let mut fill: Vec<usize> = (0..params.len())
            .filter(|&index| params[index].allows_position(index))
            .collect();
        let rest = params.iter().position(|param| param.rest);
        let mut ok = true;
        let mut next = 0;
        // The trailing block fills the last positional parameter.
        let block_param = trailing.and_then(|_| fill.pop());
        if let (Some(block), None) = (trailing, block_param) {
            self.report(
                Diagnostic::error(
                    "this function has no parameter for a block after its arguments",
                    self.span(block.syntax()),
                )
                .with_note(format!("it is `{}`", *shown)),
            );
            ok = false;
        }
        let mut rest_args = Vec::new();
        let mut named_seen = false;
        for (i, arg) in args.iter().enumerate() {
            match arg {
                Arg::Named(named) => {
                    if !named_seen && params.len() >= 32 && args.len() - i >= 8 {
                        by_name = Some(parameter_names(params));
                    }
                    named_seen = true;
                    let Some(name_node) = named.name() else {
                        ok = false;
                        continue;
                    };
                    let Some(name) = name_node.text() else {
                        ok = false;
                        continue;
                    };
                    let name_span = self.span(name_node.syntax());
                    let index = if let Some(names) = &by_name {
                        names.get(name.as_str()).copied()
                    } else {
                        params
                            .iter()
                            .position(|param| param.name.as_deref() == Some(name.as_str()))
                    };
                    match index {
                        Some(index) if params[index].rest => {
                            self.report(Diagnostic::error(
                                format!(
                                    "{} takes the arguments left, so it cannot be given by name",
                                    quoted(&name)
                                ),
                                name_span,
                            ));
                            ok = false;
                        }
                        Some(index) if !matches!(given[index], Source::Default) => {
                            self.report(Diagnostic::error(
                                format!("{} is given twice", quoted(&name)),
                                name_span,
                            ));
                            ok = false;
                        }
                        Some(index) => given[index] = Source::Argument(i),
                        None => {
                            let names = params.iter().filter_map(|param| param.name.as_deref());
                            let mut diagnostic = Diagnostic::error(
                                format!("this {noun} has no parameter {}", quoted(&name)),
                                name_span,
                            )
                            .with_note(format!("it is `{}`", *shown));
                            if let Some(similar) = similar(&name, names) {
                                diagnostic = diagnostic.with_possible_suggestion(
                                    format!(
                                        "a parameter with a similar name exists: {}",
                                        quoted(similar)
                                    ),
                                    name_span,
                                    name::display(similar),
                                );
                            }
                            self.report(diagnostic);
                            ok = false;
                        }
                    }
                }
                Arg::Positional(_) | Arg::Spread(_) => {
                    let arg_span = self.span(arg.syntax());
                    if named_seen {
                        self.report(Diagnostic::error(
                            "an argument given by position must come before those given by name",
                            arg_span,
                        ));
                        ok = false;
                        continue;
                    }
                    if let Arg::Spread(spread) = arg {
                        // A list whose length is known fills parameters
                        // one by one; another can only fill a rest.
                        let length = match spreads.get(&spread.syntax().text_range()) {
                            Some(Spreading {
                                ty: Ty::Tuple(items),
                                ..
                            }) => Some(items.len()),
                            Some(Spreading { ty: Ty::Error, .. }) => {
                                ok = false;
                                continue;
                            }
                            _ => None,
                        };
                        match length {
                            Some(length) if next + length <= fill.len() => {
                                for _ in 0..length {
                                    given[fill[next]] = Source::Argument(i);
                                    next += 1;
                                }
                                continue;
                            }
                            _ if next < fill.len() => {
                                self.report(
                                    Diagnostic::error(
                                        "this list's length is not known before the program runs, so it can only give the arguments a `...rest` parameter takes",
                                        arg_span,
                                    )
                                    .with_note(format!("it is given to `{}`", *shown)),
                                );
                                ok = false;
                                continue;
                            }
                            _ => {}
                        }
                    }
                    if next < fill.len() {
                        given[fill[next]] = Source::Argument(i);
                        next += 1;
                    } else if rest.is_some() {
                        rest_args.push(i);
                    } else if let Some(block_param) = block_param {
                        self.report(
                            Diagnostic::error(
                                format!(
                                    "the block after the arguments gives {}, so this argument has no parameter left",
                                    param_name(&params[block_param], block_param)
                                ),
                                arg_span,
                            )
                            .with_note(format!("it is `{}`", *shown)),
                        );
                        ok = false;
                    } else {
                        let mut diagnostic = Diagnostic::error(
                            format!(
                                "this {noun} takes {} by position",
                                match fill.len() {
                                    0 => "no arguments".to_owned(),
                                    1 => "1 argument".to_owned(),
                                    n => format!("{n} arguments"),
                                }
                            ),
                            arg_span,
                        )
                        .with_note(format!("it is `{}`", *shown));
                        if params.iter().skip(1).any(|param| param.default) {
                            diagnostic = diagnostic
                                .with_note("a parameter with a default can only be given by name");
                        }
                        self.report(diagnostic);
                        ok = false;
                    }
                }
            }
        }
        if let (Some(index), Some(block)) = (block_param, trailing) {
            if !matches!(given[index], Source::Default) {
                self.report(Diagnostic::error(
                    format!(
                        "the block after the arguments gives {}, which is given already",
                        param_name(&params[index], index)
                    ),
                    self.span(block.syntax()),
                ));
                ok = false;
            } else {
                given[index] = Source::Block(block);
            }
        }
        if let Some(index) = rest {
            given[index] = Source::Rest(rest_args);
        }
        let missing: Vec<(usize, &ParamTy)> = params
            .iter()
            .enumerate()
            .filter(|(index, param)| matches!(given[*index], Source::Default) && !param.default)
            .collect();
        // A call that is wrong already can lack arguments only because of
        // that.
        if ok && !missing.is_empty() {
            let (subject, action) = match target {
                ArgumentTarget::Function(_) => ("call", "calls"),
                ArgumentTarget::Property(..) => ("property", "is"),
            };
            let message = match &missing[..] {
                [(index, one)] => format!("this {subject} is missing {}", param_name(one, *index)),
                several => {
                    let names: Vec<String> = several
                        .iter()
                        .map(|(index, param)| match &param.name {
                            Some(name) => quoted(name),
                            None => format!("parameter {}", index + 1),
                        })
                        .collect();
                    format!(
                        "this {subject} is missing the parameters {}",
                        join_names(&names)
                    )
                }
            };
            self.report(
                Diagnostic::error(message, span).with_note(format!("it {action} `{}`", *shown)),
            );
            ok = false;
        }
        Matched {
            args,
            sources: given,
            valid: ok,
        }
    }
}

/// `names` joined as a list in a sentence: "a, b and c".
fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}
