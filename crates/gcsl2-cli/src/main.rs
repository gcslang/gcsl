//! The `gcsl2` command.

use std::io::IsTerminal;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use gcsl2::diagnostics::{Color, render};
use gcsl2::{SourceMap, eval_expression};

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
    /// Evaluate an expression and print its value.
    Eval {
        /// The expression.
        #[arg(allow_hyphen_values = true)]
        expression: String,
    },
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
        Command::Eval { expression } => {
            let mut sources = SourceMap::new();
            match eval_expression(&mut sources, "<expression>", &expression) {
                Ok(value) => {
                    println!("{value}");
                    ExitCode::SUCCESS
                }
                Err(diagnostics) => {
                    eprint!("{}", render(&diagnostics, &sources, color));
                    ExitCode::FAILURE
                }
            }
        }
    }
}
