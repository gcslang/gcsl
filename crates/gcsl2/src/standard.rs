//! The standard modules, and the host operations of them and of the
//! prelude.

use std::io::{self, BufRead, IsTerminal, Write};
use std::sync::{Arc, Mutex, PoisonError};

use crate::{
    Answer, Bindings, FromGcsl, IntoError, Mismatch, Need, Operation, OperationCall, Program, Value,
};

pub(crate) mod artifact;
mod environment;
mod files;
mod process;
mod random;
mod streams;
use streams::{Stream, Streams};

pub(crate) const DEBUG: &str = "prelude:debug";

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        text.push(DIGITS[usize::from(byte >> 4)] as char);
        text.push(DIGITS[usize::from(byte & 15)] as char);
    }
    text
}

pub(crate) fn module(name: &str) -> Option<(&'static str, &'static str)> {
    match name {
        "artifact" => Some(("artifact", include_str!("standard/artifact.gcsl"))),
        "env" => Some(("env", include_str!("standard/env.gcsl"))),
        "fs" => Some(("fs", include_str!("standard/fs.gcsl"))),
        "process" => Some(("process", include_str!("standard/process.gcsl"))),
        "posix" => Some(("posix", include_str!("standard/posix.gcsl"))),
        "random" => Some(("random", include_str!("standard/random.gcsl"))),
        "time" => Some(("time", include_str!("standard/time.gcsl"))),
        "data" => Some(("data", include_str!("standard/data.gcsl"))),
        "json" => Some(("json", include_str!("standard/json.gcsl"))),
        "toml" => Some(("toml", include_str!("standard/toml.gcsl"))),
        "regex" => Some(("regex", include_str!("standard/regex.gcsl"))),
        "io" => Some(("io", include_str!("standard/io.gcsl"))),
        "path" => Some(("path", include_str!("standard/path.gcsl"))),
        "builtins" => Some(("builtins", include_str!("standard/builtins.gcsl"))),
        "inspect" => Some(("inspect", include_str!("standard/inspect.gcsl"))),
        _ => None,
    }
}

/// Before loading, keep the host's inputs. Opening streams and reading
/// the environment can wait until we know which operations are declared.
pub(crate) enum Defaults {
    Streams(Streams),
    System(Vec<String>),
}

impl Defaults {
    pub(crate) fn streams(
        stdin: impl BufRead + Send + 'static,
        stdout: impl Write + Send + 'static,
        stderr: impl Write + Send + 'static,
    ) -> Self {
        Self::Streams(Streams::new(stdin, stdout, stderr, [false; 3]))
    }

    pub(crate) fn bind(self, declarations: &[gcsl2_check::HostDeclaration]) -> Bindings {
        let mut modules = std::collections::BTreeSet::new();
        let mut debug = false;
        for declaration in declarations {
            if declaration.builtin || declaration.kind.is_none() {
                continue;
            }
            if declaration.standard_prelude && declaration.name.as_ref() == DEBUG {
                debug = true;
            }
            if declaration.standard_module
                && let Some((module, _)) = declaration.name.split_once(':')
            {
                modules.insert(module);
            }
        }

        let mut bindings = Bindings::new();
        let system = matches!(self, Self::System(_));
        if system {
            if modules.contains("artifact") {
                artifact::bind(&mut bindings);
            }
            if modules.contains("time") {
                environment::bind_time(&mut bindings);
            }
            if modules.contains("process") {
                process::bind_find(&mut bindings);
                bindings.operation("process:exit", Exit);
            }
            if modules.contains("random") {
                random::bind(&mut bindings);
            }
        }
        let streams = match self {
            Self::Streams(streams) => streams,
            Self::System(arguments) => {
                if modules.contains("env") {
                    environment::bind(&mut bindings, arguments);
                }
                if !debug
                    && !modules.contains("io")
                    && !modules.contains("fs")
                    && !modules.contains("posix")
                {
                    return bindings;
                }
                let stdin = io::stdin();
                let stdout = io::stdout();
                let stderr = io::stderr();
                let terminals = [
                    stdin.is_terminal(),
                    stdout.is_terminal(),
                    stderr.is_terminal(),
                ];
                Streams::new(io::BufReader::new(stdin), stdout, stderr, terminals)
            }
        };
        if modules.contains("io") {
            streams.bind(&mut bindings);
        }
        if system && modules.contains("fs") {
            files::bind(&mut bindings, &streams);
            process::bind_exec(&mut bindings);
        }
        #[cfg(unix)]
        if system && modules.contains("posix") {
            files::bind_posix(&mut bindings, &streams);
        }
        if debug {
            bindings.operation(
                DEBUG,
                DebugValue {
                    stderr: streams.stderr,
                },
            );
        }
        bindings
    }
}

/// A checked error payload, labelled with the member that declares it.
struct Error(&'static str, Value);

impl Error {
    fn invalid(parameter: &str, reason: &str) -> Self {
        Self(
            "prelude:Error::InvalidArgument",
            Value::object([
                ("parameter", Value::String(parameter.into())),
                ("reason", Value::String(reason.into())),
            ]),
        )
    }

    fn io(path: &str, error: impl ToString) -> Self {
        Self(
            "io:Error::Io",
            Value::object([
                ("path", Value::String(path.into())),
                ("reason", Value::String(error.to_string().into())),
            ]),
        )
    }

    fn decode(path: &str, bytes: Vec<u8>) -> Result<String, Self> {
        String::from_utf8(bytes)
            .map_err(|error| Self::not_text(path, error.utf8_error().valid_up_to()))
    }

    fn not_text(path: &str, position: usize) -> Self {
        Self(
            "prelude:Error::NotText",
            Value::object([
                ("position", Value::Int((position as i64).into())),
                ("path", Value::String(path.into())),
            ]),
        )
    }
}

impl IntoError for Error {
    fn into_error(self, program: &Program) -> Result<Answer, Mismatch> {
        program
            .make(self.0, self.1)
            .map(Answer::Error)
            .map_err(|error| Mismatch::new(error.to_string()))
    }
}

struct Exit;

impl Operation for Exit {
    fn needs(&self) -> &[Need] {
        &[Need::Complete]
    }

    fn call(&self, call: &OperationCall<'_>) -> Answer {
        let status = match crate::Int::from_gcsl(&call.args()[0]) {
            Ok(status) => status,
            Err(error) => return call.mismatch(error),
        };
        // The command returns the low byte, even for a negative or large Int.
        let byte = status.rem(&256.into()).expect("nonzero modulus");
        call.exit(u8::try_from(byte.to_i64().expect("a byte")).expect("a byte"))
    }
}

struct DebugValue {
    stderr: Arc<Stream>,
}

impl Operation for DebugValue {
    fn needs(&self) -> &[Need] {
        &[Need::Complete, Need::Complete]
    }

    fn call(&self, call: &OperationCall<'_>) -> Answer {
        let result = (|| {
            let value = Value::from_gcsl(&call.args()[0])?;
            let label = Option::<String>::from_gcsl(&call.args()[1])?;
            let text = match label {
                Some(label) => format!("{label}: {value}\n"),
                None => format!("{value}\n"),
            };
            self.stderr
                .write(&text)
                .map_err(|error| Mismatch::new(error.to_string()))
        })();
        match result {
            Ok(()) => Answer::Handle(call.args()[0].clone()),
            Err(error) => call.mismatch(error),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Capture(Arc<Mutex<Vec<u8>>>);

impl Capture {
    pub(crate) fn text(&self) -> String {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
