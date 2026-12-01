//! GCSL 2, for programs that embed it.
//!
//! This crate runs the language's stages in order: loading, parsing,
//! checking and evaluation. Programs that embed GCSL, such as the `gcsl2`
//! command, use it rather than the stages directly. It is also where the
//! embedding API will grow.
//!
//! [`run`] runs text that stands alone. [`run_file`] runs a file, with the
//! module it is in and what it imports, which a [`Host`] supplies: see
//! [`host`] for that interface, which is provisional, and [`load`] for
//! what is read.

mod host;
mod load;

pub use gcsl2_check::{MAX_CHECK_DEPTH, ObjectTy, Ty};
pub use gcsl2_diagnostics::{self as diagnostics, Diagnostic, SourceMap};
pub use gcsl2_runtime::{Float, Int, Object, Value};
pub use gcsl2_syntax::MAX_NESTING;
pub use host::{DirEntry, Extension, Host, MemoryHost, Options};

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
    finish(diagnostics, checked.program)
}

/// Runs the file at `path`, which `host` supplies with the module it is
/// in and everything it imports, adding each file read to `sources`.
///
/// A `.gcsl` file in a module shares its directory's scope, and sees the
/// directories above it. A `.gcsl` file in no module, and a `.gcsls`
/// script anywhere, stand alone. `options` adds the host's extensions.
/// The program's value is the file's own.
///
/// # Errors
///
/// If the file at `path` cannot be read.
pub fn run_file(
    sources: &mut SourceMap,
    host: &dyn Host,
    options: &Options,
    path: &std::path::Path,
) -> std::io::Result<Outcome> {
    let loaded = load::load(host, options, sources, path)?;
    let prelude_file = sources.add("<prelude>", gcsl2_check::PRELUDE);
    let prelude = gcsl2_syntax::parse(prelude_file, gcsl2_check::PRELUDE);
    let mut diagnostics = loaded.diagnostics;
    for (_, unit) in loaded.modules.units() {
        for file in &unit.files {
            diagnostics.extend(file.parse.diagnostics().iter().cloned());
        }
    }
    let checked = gcsl2_check::check_program(
        loaded.modules,
        loaded.entry,
        loaded.file,
        Some((prelude_file, &prelude)),
    );
    diagnostics.extend(checked.diagnostics);
    Ok(finish(diagnostics, checked.program))
}

/// Runs `program`, unless `diagnostics`, the problems found before it
/// runs, include an error.
fn finish(
    mut diagnostics: Vec<Diagnostic>,
    program: Option<gcsl2_runtime::ir::Program>,
) -> Outcome {
    // In the order of the source, so that they read from top to bottom,
    // file by file.
    diagnostics.sort_by_key(|diagnostic| {
        (
            diagnostic.primary.span.file,
            diagnostic.primary.span.range.start(),
        )
    });
    let program = match program {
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
