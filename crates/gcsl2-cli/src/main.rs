//! The `gcsl2` command.

use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand, ValueEnum};
use gcsl2::diagnostics::{Color, render};
use gcsl2::{DirEntry, Host, Options, SourceMap, run, run_file};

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
}

#[derive(Args)]
#[command(group(clap::ArgGroup::new("program").required(true)))]
struct RunArgs {
    /// The file to run, or `-` to read the program from standard input.
    #[arg(group = "program")]
    file: Option<PathBuf>,

    /// Run this text as the program instead of a file.
    #[arg(
        short = 'e',
        long = "eval",
        value_name = "PROGRAM",
        group = "program",
        allow_hyphen_values = true
    )]
    text: Option<String>,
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
        Command::Run(args) => {
            let program = match program(args) {
                Ok(program) => program,
                Err(message) => {
                    eprintln!("error: {message}");
                    return ExitCode::FAILURE;
                }
            };
            let mut sources = SourceMap::new();
            let outcome = match program {
                Program::Text { name, text } => run(&mut sources, &name, &text),
                Program::File(path) => {
                    let host = Arc::new(DiskHost::new());
                    match run_file(&mut sources, host.clone(), &Options::new(), &path) {
                        Ok(outcome) => outcome,
                        Err(error) => {
                            eprintln!("error: cannot read `{}`: {error}", host.display(&path));
                            return ExitCode::FAILURE;
                        }
                    }
                }
            };
            eprint!("{}", render(&outcome.diagnostics, &sources, color));
            match outcome.value {
                Some(value) => {
                    if !value.is_empty_object() {
                        println!("{value}");
                    }
                    ExitCode::SUCCESS
                }
                None => ExitCode::FAILURE,
            }
        }
    }
}

/// What to run.
enum Program {
    /// Text that stands alone, and the name to show it by.
    Text { name: String, text: String },
    /// A file, with the module it is in and what it imports.
    File(PathBuf),
}

/// The program `args` names.
fn program(args: RunArgs) -> Result<Program, String> {
    if let Some(text) = args.text {
        return Ok(Program::Text {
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
        return Ok(Program::Text {
            name: "<stdin>".to_owned(),
            text,
        });
    }
    // Absolute, so that the module the file is in can be found above the
    // current directory.
    std::path::absolute(&path)
        .map(Program::File)
        .map_err(|error| format!("cannot read `{}`: {error}", path.display()))
}

/// The environment variable that lists the directories the command looks
/// in for a module that a quoted path names. Provisional.
const LIBRARIES: &str = "GCSL_LIBRARIES";

/// The disk, as the command's host: see [`gcsl2::Host`].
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

impl Host for DiskHost {
    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<DirEntry>> {
        std::fs::read_dir(path)?
            .map(|entry| {
                let entry = entry?;
                // A link to a directory is a directory.
                let is_dir = std::fs::metadata(entry.path())?.is_dir();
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
        self.current
            .as_deref()
            .and_then(|current| path.strip_prefix(current).ok())
            .unwrap_or(path)
            .display()
            .to_string()
    }
}
