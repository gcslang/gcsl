//! The standard modules and the part of the prelude that uses them.

use std::io::{self, Write};
use std::sync::{Arc, Mutex, PoisonError};

use crate::{
    Answer, Bindings, FromGcsl, Handle, HostData, HostTypes, Identity, Int, IntoError, Mismatch,
    Need, Operation, OperationCall, Program, RtType, Value,
};

pub(crate) const DEBUG: &str = "prelude:debug";
const IO_ERROR: &str = "io:Error::Io";

/// A group of prelude definitions that is loaded together.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum Prelude {
    Printing,
    Debug,
}

impl Prelude {
    pub(crate) fn for_name(name: &str) -> Option<Self> {
        match name {
            "print" | "eprint" => Some(Self::Printing),
            "debug" => Some(Self::Debug),
            _ => None,
        }
    }

    pub(crate) fn text(self) -> &'static str {
        match self {
            Self::Printing => include_str!("standard/prelude.gcsl"),
            Self::Debug => include_str!("standard/debug.gcsl"),
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Printing => "<printing prelude>",
            Self::Debug => "<debug prelude>",
        }
    }
}

pub(crate) fn module(name: &str) -> Option<(&'static str, &'static str)> {
    match name {
        "io" => Some(("io", include_str!("standard/io.gcsl"))),
        "builtins" => Some(("builtins", include_str!("standard/builtins.gcsl"))),
        _ => None,
    }
}

type Sink = Arc<Mutex<dyn Write + Send>>;

#[derive(Clone, Copy)]
enum Stream {
    Stdout,
    Stderr,
}

impl Stream {
    fn name(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

impl HostData for Stream {
    fn identity(&self) -> Identity {
        Identity::from_bytes(self.name().as_bytes())
    }

    fn debug(&self) -> String {
        self.name().to_owned()
    }
}

struct Descriptor(Stream);

impl FromGcsl for Descriptor {
    const NEED: Need = Int::NEED;

    fn accepts(types: &HostTypes) -> Result<RtType, Mismatch> {
        Int::accepts(types)
    }

    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch> {
        match Int::from_gcsl(handle)?.to_i64() {
            Some(1) => Ok(Self(Stream::Stdout)),
            Some(2) => Ok(Self(Stream::Stderr)),
            _ => Err(Mismatch::new("expected standard stream descriptor 1 or 2")),
        }
    }
}

pub(crate) fn bindings(
    stdout: impl Write + Send + 'static,
    stderr: impl Write + Send + 'static,
) -> Bindings {
    let stdout: Sink = Arc::new(Mutex::new(stdout));
    let stderr: Sink = Arc::new(Mutex::new(stderr));
    let mut bindings = Bindings::new();
    bindings.extern_type::<Stream>("io:Handle");
    bindings.function("io:standardHandle", |descriptor: Descriptor| {
        Arc::new(descriptor.0)
    });
    let debug = stderr.clone();
    bindings.function(
        "io:Handle.write",
        move |stream: Arc<Stream>, text: String| {
            let sink = match *stream {
                Stream::Stdout => &stdout,
                Stream::Stderr => &stderr,
            };
            write(sink, &text).map_err(|error| WriteError {
                stream: *stream,
                error,
            })
        },
    );
    bindings.operation(DEBUG, DebugValue { stderr: debug });
    bindings.mark_standard();
    bindings
}

fn write(sink: &Sink, text: &str) -> io::Result<()> {
    let mut sink = sink.lock().unwrap_or_else(PoisonError::into_inner);
    sink.write_all(text.as_bytes())?;
    sink.flush()
}

struct WriteError {
    stream: Stream,
    error: io::Error,
}

impl IntoError for WriteError {
    fn error_type() -> Option<&'static str> {
        Some(IO_ERROR)
    }

    fn into_error(self, program: &Program) -> Result<Answer, Mismatch> {
        let payload = Value::object([
            ("path", Value::String(self.stream.name().into())),
            ("reason", Value::String(self.error.to_string().into())),
        ]);
        program
            .make(IO_ERROR, payload)
            .map(Answer::Error)
            .map_err(|error| Mismatch::new(error.to_string()))
    }
}

struct DebugValue {
    stderr: Sink,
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
            write(&self.stderr, &text).map_err(|error| Mismatch::new(error.to_string()))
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
