//! Each open handle has one cursor shared by all its readers, including
//! streams returned by lines(). Closing it invalidates all aliases.

use std::io::{self, BufRead, Write};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::Error;
use crate::{Bindings, FromGcsl, Handle, HostData, HostType, Identity, Int, Mismatch, Need};

enum Channel {
    Input(Box<dyn BufRead + Send>),
    Output(Box<dyn Write + Send>),
}

pub(super) struct Stream {
    name: String,
    terminal: bool,
    channel: Mutex<Option<Channel>>,
}

impl Stream {
    fn new(name: &str, terminal: bool, channel: Channel) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            terminal,
            channel: Mutex::new(Some(channel)),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Option<Channel>> {
        self.channel.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn read(&self, line: bool) -> Result<Option<String>, Error> {
        let mut channel = self.lock();
        let input = match channel.as_mut() {
            Some(Channel::Input(input)) => input,
            Some(_) => return Err(Error::io(&self.name, "handle is not readable")),
            None => return Err(Error::io(&self.name, "handle is closed")),
        };
        let mut bytes = Vec::new();
        if line {
            let read = input
                .read_until(b'\n', &mut bytes)
                .map_err(|e| Error::io(&self.name, e))?;
            if read == 0 {
                return Ok(None);
            }
            if bytes.last() == Some(&b'\n') {
                bytes.pop();
                if bytes.last() == Some(&b'\r') {
                    bytes.pop();
                }
            }
        } else {
            input
                .read_to_end(&mut bytes)
                .map_err(|e| Error::io(&self.name, e))?;
        }
        Error::decode(&self.name, bytes).map(Some)
    }

    pub(super) fn write(&self, text: &str) -> io::Result<()> {
        match self.lock().as_mut() {
            Some(Channel::Output(output)) => {
                output.write_all(text.as_bytes())?;
                output.flush()
            }
            Some(_) => Err(io::Error::other("handle is not writable")),
            None => Err(io::Error::other("handle is closed")),
        }
    }

    fn flush(&self, close: bool) -> Result<(), Error> {
        let mut channel = self.lock();
        let result = match channel.as_mut() {
            Some(Channel::Output(output)) => output.flush().map_err(|e| Error::io(&self.name, e)),
            None if !close => Err(Error::io(&self.name, "handle is closed")),
            _ => Ok(()),
        };
        if close {
            *channel = None;
        }
        result
    }
}

impl HostData for Stream {
    fn identity(&self) -> Identity {
        Identity::from_bytes(self.name.as_bytes())
    }

    fn debug(&self) -> String {
        self.name.clone()
    }
}

struct Descriptor(usize);

impl FromGcsl for Descriptor {
    const NEED: Need = Int::NEED;

    fn accepts() -> HostType {
        Int::accepts()
    }

    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch> {
        match Int::from_gcsl(handle)?.to_i64() {
            Some(n @ 0..=2) => Ok(Self(n as usize)),
            _ => Err(Mismatch::new(
                "expected standard stream descriptor 0, 1 or 2",
            )),
        }
    }
}

pub(super) struct Streams {
    stdin: Arc<Stream>,
    stdout: Arc<Stream>,
    pub(super) stderr: Arc<Stream>,
}

impl Streams {
    pub(super) fn new(
        stdin: impl BufRead + Send + 'static,
        stdout: impl Write + Send + 'static,
        stderr: impl Write + Send + 'static,
        terminals: [bool; 3],
    ) -> Self {
        Self {
            stdin: Stream::new("stdin", terminals[0], Channel::Input(Box::new(stdin))),
            stdout: Stream::new("stdout", terminals[1], Channel::Output(Box::new(stdout))),
            stderr: Stream::new("stderr", terminals[2], Channel::Output(Box::new(stderr))),
        }
    }

    pub(super) fn bind(&self, bindings: &mut Bindings) {
        let streams = [self.stdin.clone(), self.stdout.clone(), self.stderr.clone()];
        bindings.extern_type::<Stream>("io:Handle");
        bindings.function("io:standardHandle", move |descriptor: Descriptor| {
            streams[descriptor.0].clone()
        });
        bindings.function("io:Handle.write", |stream: Arc<Stream>, text: Arc<str>| {
            stream.write(&text).map_err(|e| Error::io(&stream.name, e))
        });
        bindings.function("io:Handle.read", |stream: Arc<Stream>| {
            stream.read(false).map(Option::unwrap_or_default)
        });
        bindings.function("io:Handle.readLine", |stream: Arc<Stream>| {
            stream.read(true)
        });
        bindings.function("io:Handle.isTerminal", |stream: Arc<Stream>| {
            stream.terminal
        });
        bindings.function("io:Handle.flush", |stream: Arc<Stream>| stream.flush(false));
        bindings.function("io:Handle.close", |stream: Arc<Stream>| stream.flush(true));
    }
}
