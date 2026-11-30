//! GCSL 2, for programs that embed it.
//!
//! This crate runs the language's stages in order: parsing, checking and
//! evaluation. Programs that embed GCSL, such as the `gcsl2` command, use it
//! rather than the stages directly. It is also where the embedding API will
//! grow.

pub use gcsl2_check::Ty;
pub use gcsl2_diagnostics::{self as diagnostics, Diagnostic, SourceMap};
pub use gcsl2_runtime::{Float, Int, Value};
pub use gcsl2_syntax::MAX_NESTING;

/// Evaluates `text` as an expression, adding it to `sources` as `name`.
///
/// # Errors
///
/// Every problem found while parsing and checking, or the error raised
/// while evaluating. Evaluation only starts when parsing and checking found
/// no errors.
pub fn eval_expression(
    sources: &mut SourceMap,
    name: &str,
    text: &str,
) -> Result<Value, Vec<Diagnostic>> {
    let file = sources.add(name, text);
    let parse = gcsl2_syntax::parse(file, text);
    let checked = gcsl2_check::check(file, &parse.root());

    let mut diagnostics = parse.diagnostics().to_vec();
    diagnostics.extend(checked.diagnostics);
    let program = match checked.program {
        Some(program) if !diagnostics.iter().any(Diagnostic::is_error) => program,
        _ => return Err(diagnostics),
    };
    gcsl2_runtime::evaluate(&program).map_err(|error| vec![error.to_diagnostic()])
}
