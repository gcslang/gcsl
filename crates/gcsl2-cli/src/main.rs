//! The `gcsl2` command.

use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand, ValueEnum};
use gcsl2::diagnostics::{Color, display};
use gcsl2::{
    Diagnostic, DirEntry, Files, FromGcsl, Options, Sequential, SourceMap, Stop, Target, Value,
    View, Want, check_file, check_module, classify, command,
};

/// GCSL 2.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// When to color diagnostics.
    #[arg(long, value_enum, default_value_t = ColorChoice::Auto, global = true)]
    color: ColorChoice,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a program and print its value, unless it is `{}`.
    Run(RunArgs),
    /// Check a module or standalone file for errors and warnings.
    Check {
        /// The module directory, a file in it, or a standalone file.
        path: PathBuf,
    },
    /// Start the language server on standard input and output.
    Lsp,
}

#[derive(Args)]
#[command(group(clap::ArgGroup::new("program").required(true)))]
struct RunArgs {
    /// The file to run, or `-` to read the program from standard input.
    #[arg(group = "program")]
    file: Option<PathBuf>,

    /// Script arguments. Use `--` before options belonging to the script.
    #[arg(trailing_var_arg = true)]
    arguments: Vec<String>,

    /// Run this text as the program instead of a file.
    #[arg(
        short = 'e',
        long = "eval",
        value_name = "PROGRAM",
        group = "program",
        allow_hyphen_values = true
    )]
    text: Option<String>,

    /// Show library source and trace steps in runtime failures.
    #[arg(long)]
    library_trace: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum ColorChoice {
    /// When standard error is a terminal and `NO_COLOR` is not set.
    Auto,
    Always,
    Never,
}

impl ColorChoice {
    fn resolve(self) -> Color {
        match self {
            ColorChoice::Always => Color::Always,
            ColorChoice::Never => Color::Never,
            ColorChoice::Auto => {
                let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
                if std::io::stderr().is_terminal() && !no_color {
                    Color::Always
                } else {
                    Color::Never
                }
            }
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let color = cli.color.resolve();
    match cli.command {
        Command::Run(mut args) => {
            let library_trace = args.library_trace;
            let arguments = std::mem::take(&mut args.arguments);
            let program = match program(args) {
                Ok(program) => program,
                Err(message) => {
                    eprintln!("error: {message}");
                    return ExitCode::FAILURE;
                }
            };
            let options = Options {
                library_trace,
                ..Options::new()
            };
            let loaded = match program {
                Input::Text { name, text } => command::load_text(&name, &text, options, arguments),
                Input::File(path) => {
                    let host = Arc::new(DiskHost::new());
                    match command::load_file(host.clone(), &path, options, arguments) {
                        Ok(loaded) => loaded,
                        Err(error) => {
                            eprintln!("error: cannot read `{}`: {error}", host.display(&path));
                            return ExitCode::FAILURE;
                        }
                    }
                }
            };
            eprint!("{}", display(&loaded.diagnostics, &loaded.sources, color));
            let Some(program) = loaded.program else {
                return ExitCode::FAILURE;
            };
            let stop = match program.request(Want::Complete(program.root())).run() {
                Stop::Finished(Ok(handle)) => {
                    let value =
                        Value::from_gcsl(&handle).expect("a complete request gives a value");
                    if value.is_empty_object() {
                        return ExitCode::SUCCESS;
                    }
                    let Some(mut render) = command::debug_result(&program) else {
                        println!("{value}");
                        return ExitCode::SUCCESS;
                    };
                    render.run()
                }
                stop => stop,
            };
            match stop {
                Stop::Finished(Ok(handle)) => {
                    let Some(View::String(text)) = handle.view() else {
                        unreachable!("debugString returns a String")
                    };
                    println!("{text}");
                    ExitCode::SUCCESS
                }
                Stop::Finished(Err(failure)) => {
                    if let Some(status) = failure.exit_status() {
                        return ExitCode::from(status);
                    }
                    eprint!(
                        "{}",
                        display(
                            std::slice::from_ref(&failure.diagnostic),
                            &loaded.sources,
                            color
                        )
                    );
                    ExitCode::FAILURE
                }
                Stop::Waiting(_) => {
                    eprintln!("internal error: a one-shot run is waiting for a host");
                    ExitCode::FAILURE
                }
            }
        }
        Command::Check { path } => check(&path, color),
        Command::Lsp => match gcsl2_lsp::serve(Arc::new(DiskHost::new())) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("error: language server: {error}");
                ExitCode::FAILURE
            }
        },
    }
}

fn check(path: &Path, color: Color) -> ExitCode {
    let mut sources = SourceMap::new();
    let host: Arc<dyn Files> = Arc::new(DiskHost::new());
    let options = Options::new();
    let checked = std::path::absolute(path).and_then(|absolute| {
        let module = if std::fs::metadata(&absolute)?.is_dir() {
            Some(absolute.clone())
        } else {
            match classify(host.clone(), &options, &absolute)? {
                Target::Member { top, .. } => Some(top),
                Target::Alone { .. } => None,
            }
        };
        match module {
            Some(top) => check_module(&mut sources, host, &options, &Sequential, &top)
                .map(|checked| checked.diagnostics),
            None => check_file(&mut sources, host, &options, &Sequential, &absolute)
                .map(|checked| checked.diagnostics),
        }
    });
    match checked {
        Ok(diagnostics) => {
            eprint!("{}", display(&diagnostics, &sources, color));
            if diagnostics.iter().any(Diagnostic::is_error) {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => {
            eprintln!("error: cannot check `{}`: {error}", path.display());
            ExitCode::FAILURE
        }
    }
}

/// What to run.
enum Input {
    /// Text that stands alone, and the name to show it by.
    Text { name: String, text: String },
    /// A file, with the module it is in and what it imports.
    File(PathBuf),
}

/// The program `args` names.
fn program(args: RunArgs) -> Result<Input, String> {
    if let Some(text) = args.text {
        return Ok(Input::Text {
            name: "<program>".to_owned(),
            text,
        });
    }
    let path = args.file.expect("clap requires a file or a program");
    if path.as_os_str() == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|error| format!("cannot read standard input: {error}"))?;
        return Ok(Input::Text {
            name: "<stdin>".to_owned(),
            text,
        });
    }
    // Absolute, so that the module the file is in can be found above the
    // current directory.
    std::path::absolute(&path)
        .map(Input::File)
        .map_err(|error| format!("cannot read `{}`: {error}", path.display()))
}

/// The environment variable that lists the directories the command looks
/// in for a module that a quoted path names. Provisional.
const LIBRARIES: &str = "GCSL_LIBRARIES";

/// The disk, as the command's source of files.
///
/// A module that a quoted path names, such as `"github.com/gcslib/ppk"`, is
/// looked for, as a directory of that path, in each directory that
/// [`LIBRARIES`] lists, then in `.gcsl/libraries/` at the top of the
/// importing module. This is a proposal, until the embedding API says how
/// a host finds modules.
struct DiskHost {
    /// The current directory, which file names are shown from.
    current: Option<PathBuf>,
}

impl DiskHost {
    fn new() -> Self {
        Self {
            current: std::env::current_dir().ok(),
        }
    }
}

impl Files for DiskHost {
    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<DirEntry>> {
        std::fs::read_dir(path)?
            .map(|entry| {
                let entry = entry?;
                // Most directory listings already include the entry's
                // type. Follow links so linked directories and errors
                // resolving a target keep their usual meaning.
                let kind = entry.file_type()?;
                let is_dir = if kind.is_symlink() {
                    std::fs::metadata(entry.path())?.is_dir()
                } else {
                    kind.is_dir()
                };
                Ok(DirEntry {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    is_dir,
                })
            })
            .collect()
    }

    fn read_file(&self, path: &Path) -> std::io::Result<String> {
        std::fs::read_to_string(path)
    }

    fn find_module(&self, name: &str, importer: Option<&Path>) -> Option<PathBuf> {
        let listed = std::env::var_os(LIBRARIES)
            .map(|dirs| std::env::split_paths(&dirs).collect::<Vec<_>>())
            .unwrap_or_default();
        let local = importer.map(|top| top.join(".gcsl").join("libraries"));
        listed
            .into_iter()
            .chain(local)
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_dir())
    }

    fn display(&self, path: &Path) -> String {
        let shown = self
            .current
            .as_deref()
            .and_then(|current| path.strip_prefix(current).ok())
            .unwrap_or(path);
        // The current directory has no name from itself but `.`.
        if shown.as_os_str().is_empty() {
            ".".to_owned()
        } else {
            shown.display().to_string()
        }
    }
}
