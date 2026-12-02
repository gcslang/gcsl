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
//! what is read. [`parse_module`] parses every file of a module, and
//! [`check_module`] checks it. [`check_definitions`] checks each of its
//! top-level definitions alone, on the host's threads. For a tool,
//! [`classify`] says whether a file is a member of a module's directory or
//! stands alone, and [`check_file`] checks a file that stands alone, as
//! running it would, without running it. [`analyze_module`] and
//! [`analyze_file`] check as [`check_module`] and [`check_file`] do and
//! keep what checking learned, for a language server: see [`Analysis`].
//!
//! Files are read and parsed as questions with remembered answers, which
//! the front end is being rebuilt around: see [`gcsl2_engine`] and
//! [`files`]. A program that embeds GCSL can give a way to run [`Jobs`] on
//! its own threads, with [`run_file_with`] and [`parse_module`], so that
//! many files are parsed at once. Without one, everything runs on the
//! calling thread. The language starts no thread of its own.

mod analysis;
mod checked;
mod declared;
mod files;
mod host;
mod load;
#[cfg(test)]
mod memory;
mod units;

use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use analysis::{
    Access, Analysis, Argument, ArgumentKind, Call, CallAt, Cold, ColdPlace, HintKind,
    Implementation, InlayHint, Occurrence, Param, Role, Signature, Symbol, SymbolId, Throws,
    TypeText,
};
pub use gcsl2_check::{MAX_CHECK_DEPTH, ObjectTy, Ty};
pub use gcsl2_diagnostics::{
    self as diagnostics, Diagnostic, FileId, SourceMap, Span, TextRange, TextSize,
};
pub use gcsl2_engine::{Jobs, Sequential};
pub use gcsl2_runtime::{Float, Int, Object, Value};
pub use gcsl2_syntax::{MAX_NESTING, Parse};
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
///
/// It is checked as a run of a file is, on the calling thread: each
/// top-level definition alone, as an answer of a request's engine, and
/// the rest of the program from those answers. See [`run_file_with`].
pub fn run(sources: &mut SourceMap, name: &str, text: &str) -> Outcome {
    let checked = check_text(sources, name, text);
    finish(checked.diagnostics, checked.program)
}

/// Checks `text`, a file's contents, as [`run`] does, adding it to
/// `sources` as `name`: the program, its type, and every problem found,
/// parsing's included, in the order they are shown. Nothing else of the
/// check is kept: the request's engine, what it declared and its answers
/// are dropped.
fn check_text(sources: &mut SourceMap, name: &str, text: &str) -> gcsl2_check::Checked {
    let file = sources.add(name, text);
    let parse = gcsl2_syntax::parse(file, text);
    let mut front = files::Front::new(files::Env::new(
        Arc::new(MemoryHost::new()),
        Options::new(),
        sources,
    ));
    let (prelude_file, prelude) = files::language_prelude(&front);
    files::add_files(&front, sources);
    let mut modules = gcsl2_check::Modules::new();
    let unit = modules.add(gcsl2_check::Unit {
        name: String::new(),
        files: vec![gcsl2_check::UnitFile {
            file,
            parse: parse.clone(),
            prelude: None,
        }],
        parent: None,
        directory: false,
        declarations: None,
        shared: None,
    });
    let (declared, answers) = checked::declare_and_answer(
        &mut front,
        &Sequential,
        checked::Loaded {
            modules,
            prelude: (prelude_file, prelude),
        },
    );
    let mut checked = declared.check_program(unit, file, Some(&answers));
    let mut diagnostics = parse.diagnostics().to_vec();
    diagnostics.append(&mut checked.diagnostics);
    sort_diagnostics(&mut diagnostics, &[prelude_file, file]);
    checked.diagnostics = diagnostics;
    checked
}

/// Runs the file at `path`, which `host` supplies with the module it is
/// in and everything it imports, adding each file read to `sources`.
///
/// A `.gcsl` file in a module shares its directory's scope, and sees the
/// directories above it. A `.gcsl` file in no module, and a `.gcsls`
/// script anywhere, stand alone. `options` adds the host's extensions.
/// The program's value is the file's own.
///
/// Everything runs on the calling thread: [`run_file_with`] can use the
/// host's.
///
/// # Errors
///
/// If the file at `path` cannot be read.
pub fn run_file(
    sources: &mut SourceMap,
    host: Arc<dyn Host>,
    options: &Options,
    path: &Path,
) -> std::io::Result<Outcome> {
    run_file_with(sources, host, options, &Sequential, path)
}

/// Runs the file at `path` as [`run_file`] does, parsing the files of each
/// directory it loads, and checking each top-level definition of the
/// program alone, as jobs that `jobs` runs. The rest of the program, its
/// top-level statements, is then checked on the calling thread, taking
/// each definition's answer rather than checking it again, and the
/// definitions' bodies are linked into the program: see
/// `docs/design/checker-on-the-engine.md`.
///
/// # Errors
///
/// If the file at `path` cannot be read.
pub fn run_file_with(
    sources: &mut SourceMap,
    host: Arc<dyn Host>,
    options: &Options,
    jobs: &dyn Jobs,
    path: &Path,
) -> std::io::Result<Outcome> {
    let checked = load_and_check(sources, host, options, jobs, path, false)?;
    // What else the request made is let go once the program has run.
    Ok(finish(checked.diagnostics, checked.program))
}

/// What a path is, for a tool deciding how to check it: what
/// [`classify`] gives.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Target {
    /// A file that is a member of a directory of a module.
    Member {
        /// The top of its module.
        top: PathBuf,
        /// Its directory.
        directory: PathBuf,
    },
    /// A file that stands alone: a `.gcsls` script anywhere, or a `.gcsl`
    /// file under no marker. `module` is the top of the module it is
    /// inside, if any, since a script's unquoted imports start there.
    Alone {
        /// The top of the module it is inside, if any.
        module: Option<PathBuf>,
    },
}

/// What the file at `path` is to a run of it, as [`run_file_with`] treats
/// it: a member of a directory of a module, which a tool checks with
/// [`check_module`], or a file that stands alone, which it checks with
/// [`check_file`]. A file the language has no extension for, as with
/// [`run_file`], is treated as a `.gcsl` file. The paths given are
/// normalized, as a run sees them.
///
/// # Errors
///
/// If the file at `path` cannot be read, as [`run_file_with`] fails then.
pub fn classify(host: Arc<dyn Host>, options: &Options, path: &Path) -> std::io::Result<Target> {
    let front = files::Front::new(files::Env::new(host, options.clone(), &SourceMap::new()));
    let (_, target) = load::classify(&front, path)?;
    Ok(target)
}

/// Every problem found checking a file: what [`check_file`] gives.
#[derive(Debug)]
pub struct CheckedFile {
    /// The file checked, its path normalized.
    pub path: PathBuf,
    /// The problems found, in the order of the source.
    pub diagnostics: Vec<Diagnostic>,
}

/// Checks the program that running `path` would load, adding each file
/// read to `sources`. Runs nothing.
///
/// Its diagnostics are exactly those [`run_file_with`] gives for `path`
/// before it runs anything, in the same order, found the same way: the
/// files are loaded and parsed, and each top-level definition checked
/// alone, as jobs that `jobs` runs, and the rest on the calling thread.
///
/// This is meant for a file that stands alone, a [`Target::Alone`] of
/// [`classify`]. On a [`Target::Member`] it checks only what that file
/// reaches, as a run of it would: tools use [`check_module`] there, which
/// checks every directory of the module.
///
/// # Errors
///
/// If the file at `path` cannot be read.
pub fn check_file(
    sources: &mut SourceMap,
    host: Arc<dyn Host>,
    options: &Options,
    jobs: &dyn Jobs,
    path: &Path,
) -> std::io::Result<CheckedFile> {
    let checked = load_and_check(sources, host, options, jobs, path, false)?;
    Ok(CheckedFile {
        path: checked.path,
        diagnostics: checked.diagnostics,
    })
}

/// Checks the program that running `path` would load, as [`check_file`]
/// does, keeping what checking learned, for tools: see [`Analysis`]. Its
/// diagnostics are exactly those [`check_file`] gives.
///
/// Like [`check_file`], it checks only what `path` reaches: on a
/// [`Target::Member`] of [`classify`], what the module's other
/// directories declare, and their uses, are in the analysis only as far
/// as that file reaches them. [`analyze_module`] has every directory.
///
/// # Errors
///
/// If the file at `path` cannot be read.
pub fn analyze_file(
    sources: &mut SourceMap,
    host: Arc<dyn Host>,
    options: &Options,
    jobs: &dyn Jobs,
    path: &Path,
) -> std::io::Result<Analysis> {
    let FileChecked {
        diagnostics,
        facts,
        _request: request,
        ..
    } = load_and_check(sources, host, options, jobs, path, true)?;
    // Let go first, so that the facts its answers hold are the analysis's
    // alone, and are moved into it rather than copied.
    drop(request);
    Ok(Analysis::new(diagnostics, facts, sources))
}

/// Loads and checks the program that running the file at `path` would
/// run, as [`run_file_with`] and [`check_file`] do, recording what
/// checking learns if `analyze` is set.
fn load_and_check(
    sources: &mut SourceMap,
    host: Arc<dyn Host>,
    options: &Options,
    jobs: &dyn Jobs,
    path: &Path,
    analyze: bool,
) -> std::io::Result<FileChecked> {
    let mut env = files::Env::new(host, options.clone(), sources);
    env.analyze = analyze;
    let mut front = files::Front::new(env);
    let loaded = match load::load(&front, jobs, path) {
        Ok(loaded) => loaded,
        Err(error) => {
            files::add_files(&front, sources);
            return Err(error);
        }
    };
    let (prelude_file, prelude) = files::language_prelude(&front);
    files::add_files(&front, sources);
    let mut diagnostics = loaded.diagnostics;
    for (_, unit) in loaded.modules.units() {
        for file in &unit.files {
            diagnostics.extend(file.parse.diagnostics().iter().cloned());
        }
    }
    let (declared, answers) = checked::declare_and_answer(
        &mut front,
        jobs,
        checked::Loaded {
            modules: loaded.modules,
            prelude: (prelude_file, prelude),
        },
    );
    let checked = declared.check_program(loaded.entry, loaded.file, Some(&answers));
    let mut order = loaded.order;
    order.push(prelude_file);
    diagnostics.extend(checked.diagnostics);
    sort_diagnostics(&mut diagnostics, &order);
    Ok(FileChecked {
        path: loaded.path,
        diagnostics,
        program: checked.program,
        facts: checked.facts,
        _request: (front, declared, answers),
    })
}

/// A file's program, loaded and checked: what [`load_and_check`] gives.
struct FileChecked {
    /// The file's path, normalized.
    path: PathBuf,
    /// The problems found, in the order they are shown.
    diagnostics: Vec<Diagnostic>,
    /// The program, if it could be built.
    program: Option<gcsl2_runtime::ir::Program>,
    /// What checking learned, if the request recorded it.
    facts: Option<gcsl2_check::facts::ProgramFacts>,
    /// The request's engine, what it declared and its answers, which a run
    /// lets go only once the program has run: letting them go before made
    /// a run of 3,000 directories 2.5% slower, though it does no more
    /// work, most likely because the program then ran in memory just
    /// freed rather than in new.
    _request: (
        files::Front,
        Arc<gcsl2_check::Declared>,
        std::collections::HashMap<gcsl2_check::Definition, Arc<gcsl2_check::CheckedDefinition>>,
    ),
}

/// Runs `program`, unless `diagnostics`, the problems found before it
/// runs, in the order they are shown, include an error.
fn finish(
    mut diagnostics: Vec<Diagnostic>,
    program: Option<gcsl2_runtime::ir::Program>,
) -> Outcome {
    let graph = match program {
        Some(program) if !diagnostics.iter().any(Diagnostic::is_error) => {
            gcsl2_runtime::Graph::new(program)
        }
        _ => {
            return Outcome {
                value: None,
                diagnostics,
            };
        }
    };
    match graph.evaluate() {
        Ok(value) => Outcome {
            value: Some(value),
            diagnostics,
        },
        Err(error) => {
            // An error the program threw says its own message, with its
            // `message()` method, unless giving it fails too.
            let message = |error: &gcsl2_runtime::EvalError| {
                graph.message(error).unwrap_or_else(|| {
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

/// Every file of a module, parsed: what [`parse_module`] gives.
#[derive(Debug)]
pub struct ParsedModule {
    /// The module's top directory.
    pub top: PathBuf,
    /// Its files: those of its top directory, then those of each level of
    /// directories below it in turn, and in each directory its marker file
    /// first, then the rest by name.
    pub files: Vec<ParsedFile>,
    /// The problems found parsing them, in the order of the source.
    pub diagnostics: Vec<Diagnostic>,
}

/// A file of a module, parsed.
#[derive(Debug)]
pub struct ParsedFile {
    /// Where it is.
    pub path: PathBuf,
    /// The file, in the source map it was added to.
    pub file: FileId,
    /// Its syntax tree.
    pub parse: Parse,
}

/// Parses every file of the module that the directory or file at `path` is
/// in, adding each to `sources`: the files that are members of its top
/// directory and of every directory below it, but not of a module nested
/// inside it, nor scripts. The directories are listed, and the files read
/// and parsed, as jobs that `jobs` runs, so that a host can parse a large
/// module on its own threads.
///
/// This is what listing a module's definitions needs.
///
/// # Errors
///
/// If `path` is in no module.
pub fn parse_module(
    sources: &mut SourceMap,
    host: Arc<dyn Host>,
    options: &Options,
    jobs: &dyn Jobs,
    path: &Path,
) -> std::io::Result<ParsedModule> {
    use files::{Parsed, Source, Text};

    let front = files::Front::new(files::Env::new(host, options.clone(), sources));
    let top = module_top(&front, path)?;
    let paths = files::module_files(&front, jobs, &top);
    let texts: Vec<Text> = paths
        .iter()
        .map(|path| Text(Source::Path(path.clone())))
        .collect();
    let texts = front.ask_all(jobs, &texts);
    // Identifiers in order, before any file is parsed.
    let found: Vec<(PathBuf, FileId)> = paths
        .into_iter()
        .zip(texts)
        .filter(|(_, text)| text.is_ok())
        .map(|(path, _)| {
            let file = front.env().file(&Source::Path(path.clone()));
            (path, file)
        })
        .collect();
    let parses: Vec<Parsed> = found.iter().map(|(_, file)| Parsed(*file)).collect();
    let parses = front.ask_all(jobs, &parses);
    files::add_files(&front, sources);
    let mut diagnostics: Vec<Diagnostic> = parses
        .iter()
        .flat_map(|parse| parse.diagnostics().iter().cloned())
        .collect();
    let order: Vec<FileId> = found.iter().map(|(_, file)| *file).collect();
    sort_diagnostics(&mut diagnostics, &order);
    let files = found
        .into_iter()
        .zip(parses)
        .map(|((path, file), parse)| ParsedFile {
            path,
            file,
            parse: (*parse).clone(),
        })
        .collect();
    Ok(ParsedModule {
        top,
        files,
        diagnostics,
    })
}

/// The top of the module that the directory or file at `path` is in.
///
/// # Errors
///
/// If `path` is in no module.
fn module_top(front: &files::Front, path: &Path) -> std::io::Result<PathBuf> {
    let path = host::normalize(path);
    let dir = if front.ask(&files::Listing(path.clone())).readable {
        path.clone()
    } else {
        path.parent().map(Path::to_path_buf).unwrap_or_default()
    };
    let Ok(top) = units::find_top(front, &dir);
    top.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("`{}` is in no module", front.env().host.display(&path)),
        )
    })
}

/// Every problem found checking a whole module: what [`check_module`]
/// gives.
#[derive(Debug)]
pub struct CheckedModule {
    /// The module's top directory.
    pub top: PathBuf,
    /// The problems found, in the order of the source.
    pub diagnostics: Vec<Diagnostic>,
}

/// Checks every file of the module that the directory or file at `path` is
/// in, adding each file read to `sources`: the files that are members of
/// its top directory and of every directory below it, but not of a module
/// nested inside it, nor scripts, as [`parse_module`] has them. What the
/// module imports from elsewhere is read and checked as far as it needs.
/// Nothing is run.
///
/// This is what checking a module in continuous integration, or in an
/// editor, needs. The module's directories are listed, its files read and
/// parsed, and each top-level definition checked alone, as jobs that
/// `jobs` runs. Its directories are then checked as one program, as if one
/// file read every directory, on the calling thread, taking each
/// definition's answer rather than checking it again. Checking the
/// directories' top-level statements as jobs too is step 9 of the plan for
/// moving the checker onto the engine.
///
/// # Errors
///
/// If `path` is in no module.
pub fn check_module(
    sources: &mut SourceMap,
    host: Arc<dyn Host>,
    options: &Options,
    jobs: &dyn Jobs,
    path: &Path,
) -> std::io::Result<CheckedModule> {
    module_checked(sources, host, options, jobs, path, false).map(|(checked, _)| checked)
}

/// Checks every file of the module that the directory or file at `path`
/// is in, as [`check_module`] does, keeping what checking learned, for
/// tools: see [`Analysis`]. Its diagnostics are exactly those
/// [`check_module`] gives.
///
/// # Errors
///
/// If `path` is in no module.
pub fn analyze_module(
    sources: &mut SourceMap,
    host: Arc<dyn Host>,
    options: &Options,
    jobs: &dyn Jobs,
    path: &Path,
) -> std::io::Result<Analysis> {
    let (checked, facts) = module_checked(sources, host, options, jobs, path, true)?;
    Ok(Analysis::new(checked.diagnostics, facts, sources))
}

/// Checks a module as [`check_module`] does, and gives what checking
/// learned too if `analyze` is set.
fn module_checked(
    sources: &mut SourceMap,
    host: Arc<dyn Host>,
    options: &Options,
    jobs: &dyn Jobs,
    path: &Path,
    analyze: bool,
) -> std::io::Result<(CheckedModule, Option<gcsl2_check::facts::ProgramFacts>)> {
    let mut env = files::Env::new(host, options.clone(), sources);
    env.analyze = analyze;
    let mut front = files::Front::new(env);
    let top = module_top(&front, path)?;
    let loaded = load::load_module(&front, jobs, &top);
    let (prelude_file, prelude) = files::language_prelude(&front);
    files::add_files(&front, sources);
    let mut diagnostics = loaded.diagnostics;
    for (_, unit) in loaded.modules.units() {
        for file in &unit.files {
            diagnostics.extend(file.parse.diagnostics().iter().cloned());
        }
    }
    let mut order = loaded.order;
    order.push(prelude_file);
    let any_file = loaded
        .units
        .iter()
        .any(|unit| !loaded.modules.unit(*unit).files.is_empty());
    let mut facts = None;
    if any_file {
        let (declared, answers) = checked::declare_and_answer(
            &mut front,
            jobs,
            checked::Loaded {
                modules: loaded.modules,
                prelude: (prelude_file, prelude),
            },
        );
        let (found, learned) = declared.analyze_units(&loaded.units, Some(&answers));
        diagnostics.extend(found);
        facts = learned;
    }
    sort_diagnostics(&mut diagnostics, &order);
    Ok((CheckedModule { top, diagnostics }, facts))
}

/// What [`check_definitions`] gives.
#[derive(Debug)]
pub struct CheckedDefinitions {
    /// The module's top directory.
    pub top: PathBuf,
    /// How many top-level definitions were checked alone.
    pub checked: usize,
    /// How many cannot be checked alone yet: those that read a field of a
    /// directory, or need the inferred result of a definition that needs
    /// theirs.
    pub not_alone: usize,
    /// The problems found in the definitions checked, in the order of the
    /// source.
    pub diagnostics: Vec<Diagnostic>,
}

/// Checks each top-level definition of the module that the directory or
/// file at `path` is in, and of what it loads, alone, as jobs that `jobs`
/// runs: each from what the program declares, which is worked out once,
/// with state of its own, so that many are checked at once on the host's
/// threads. A definition that cannot be checked alone yet is counted, and
/// not checked; nor is any other statement. Nothing is run.
///
/// This is a step towards [`check_module`] checking on the caller's
/// threads, which checking top-level statements alone needs too: see
/// step 8 of `docs/design/checker-on-the-engine.md`. Each definition's
/// problems are those checking its module finds in it.
///
/// # Errors
///
/// If `path` is in no module.
pub fn check_definitions(
    sources: &mut SourceMap,
    host: Arc<dyn Host>,
    options: &Options,
    jobs: &dyn Jobs,
    path: &Path,
) -> std::io::Result<CheckedDefinitions> {
    let mut front = files::Front::new(files::Env::new(host, options.clone(), sources));
    let top = module_top(&front, path)?;
    let loaded = load::load_module(&front, jobs, &top);
    let prelude = files::language_prelude(&front);
    files::add_files(&front, sources);
    let mut order = loaded.order;
    order.push(prelude.0);
    if loaded
        .units
        .iter()
        .all(|unit| loaded.modules.unit(*unit).files.is_empty())
    {
        return Ok(CheckedDefinitions {
            top,
            checked: 0,
            not_alone: 0,
            diagnostics: Vec::new(),
        });
    }
    front.set(
        &checked::Program,
        Some(Arc::new(checked::Loaded {
            modules: loaded.modules,
            prelude,
        })),
    );
    let questions: Vec<checked::CheckDefinition> = front
        .ask(&checked::ProgramDeclared)
        .definitions()
        .into_iter()
        .map(checked::CheckDefinition)
        .collect();
    let answers = front.ask_all(jobs, &questions);
    let checked = answers.iter().flatten().count();
    let mut diagnostics: Vec<Diagnostic> = answers
        .iter()
        .flatten()
        .flat_map(|answer| answer.diagnostics.iter().cloned())
        .collect();
    sort_diagnostics(&mut diagnostics, &order);
    Ok(CheckedDefinitions {
        top,
        checked,
        not_alone: answers.len() - checked,
        diagnostics,
    })
}

/// Puts `diagnostics` in the order of the source, so that they read from
/// top to bottom, file by file: the files in `order`, which the request
/// that found them gives, each where it is first, and any other after
/// them. Diagnostics at one place keep the order they were found in.
///
/// The order is the request's, not that of the files' identifiers, since
/// a file's identifier is given by whichever request first finds it.
fn sort_diagnostics(diagnostics: &mut [Diagnostic], order: &[FileId]) {
    let mut rank = std::collections::HashMap::new();
    for file in order {
        let next = rank.len();
        rank.entry(*file).or_insert(next);
    }
    diagnostics.sort_by_key(|diagnostic| {
        let file = diagnostic.primary.span.file;
        (
            rank.get(&file).copied().unwrap_or(usize::MAX),
            file,
            diagnostic.primary.span.range.start(),
        )
    });
}
