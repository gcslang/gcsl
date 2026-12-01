//! GCSL 2, for programs that embed it.
//!
//! This crate runs the language's stages in order: parsing, checking and
//! evaluation. Programs that embed GCSL, such as the `gcsl2` command, use it
//! rather than the stages directly. It is also where the embedding API will
//! grow.

pub use gcsl2_check::{MAX_CHECK_DEPTH, ObjectTy, Ty};
pub use gcsl2_diagnostics::{self as diagnostics, Diagnostic, SourceMap};
pub use gcsl2_runtime::{Float, Int, Object, Value};
pub use gcsl2_syntax::MAX_NESTING;

/// The result of running a program.
#[derive(Debug)]
pub struct Outcome {
    /// The program's value, computed in full; `None` if it could not be
    /// run or failed.
    pub value: Option<Value>,
    /// Every problem found: errors, which stop the program running or
    /// mean it failed, and warnings, which do not.
    pub diagnostics: Vec<Diagnostic>,
}

impl Outcome {
    /// Whether the program ran and gave a value.
    pub fn succeeded(&self) -> bool {
        self.value.is_some()
    }
}

/// Runs `text`, a file's contents, adding it to `sources` as `name`.
///
/// The program is only run when parsing and checking found no errors.
/// Warnings do not stop it.
pub fn run(sources: &mut SourceMap, name: &str, text: &str) -> Outcome {
    let prelude_file = sources.add("<prelude>", gcsl2_check::PRELUDE);
    let prelude = gcsl2_syntax::parse(prelude_file, gcsl2_check::PRELUDE);
    let file = sources.add(name, text);
    let parse = gcsl2_syntax::parse(file, text);
    let checked = gcsl2_check::check(file, &parse, Some((prelude_file, &prelude)));

    let mut diagnostics = parse.diagnostics().to_vec();
    diagnostics.extend(checked.diagnostics);
    // In the order of the source, so that they read from top to bottom.
    diagnostics.sort_by_key(|diagnostic| diagnostic.primary.span.range.start());
    let program = match checked.program {
        Some(program) if !diagnostics.iter().any(Diagnostic::is_error) => program,
        _ => {
            return Outcome {
                value: None,
                diagnostics,
            };
        }
    };
    match gcsl2_runtime::evaluate(&program) {
        Ok(value) => Outcome {
            value: Some(value),
            diagnostics,
        },
        Err(error) => {
            // An error the program threw says its own message, with its
            // `message()` method, unless giving it fails too.
            let message = |error: &gcsl2_runtime::EvalError| {
                gcsl2_runtime::message(&program, error).unwrap_or_else(|| {
                    error
                        .error
                        .as_deref()
                        .map_or_else(|| "an error".to_owned(), ToString::to_string)
                })
            };
            diagnostics.push(error.to_diagnostic_with(&message));
            Outcome {
                value: None,
                diagnostics,
            }
        }
    }
}
