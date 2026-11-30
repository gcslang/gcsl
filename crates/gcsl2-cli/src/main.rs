//! The `gcsl2` command.

use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand, ValueEnum};
use gcsl2::diagnostics::{Color, render};
use gcsl2::{SourceMap, run};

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
            let (name, text) = match program(args) {
                Ok(program) => program,
                Err(message) => {
                    eprintln!("error: {message}");
                    return ExitCode::FAILURE;
                }
            };
            let mut sources = SourceMap::new();
            let outcome = run(&mut sources, &name, &text);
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

/// The program `args` names, and the name to show it by.
fn program(args: RunArgs) -> Result<(String, String), String> {
    if let Some(text) = args.text {
        return Ok(("<program>".to_owned(), text));
    }
    let path = args.file.expect("clap requires a file or a program");
    if path.as_os_str() == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|error| format!("cannot read standard input: {error}"))?;
        return Ok(("<stdin>".to_owned(), text));
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
    Ok((path.display().to_string(), text))
}
