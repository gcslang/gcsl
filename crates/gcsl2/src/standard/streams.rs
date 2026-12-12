//! Each open handle has one cursor shared by all its readers, including
//! streams returned by lines(). Closing it invalidates all aliases.

use std::fs::File;
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::Error;
use crate::{Bindings, FromGcsl, Handle, HostData, HostType, Identity, Int, Mismatch, Need};

enum Channel {
    Input(Box<dyn BufRead + Send>),
    Output(Box<dyn Write + Send>),
}

pub(super) struct Stream {
    name: String,
    identity: Identity,
    #[cfg(unix)]
    descriptor: i32,
    terminal: bool,
    channel: Mutex<Option<Channel>>,
}

impl Stream {
    fn standard(name: &str, _descriptor: i32, terminal: bool, channel: Channel) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            identity: Identity::from_bytes(name.as_bytes()),
            #[cfg(unix)]
            descriptor: _descriptor,
            terminal,
            channel: Mutex::new(Some(channel)),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Option<Channel>> {
        self.channel.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn with_input<T>(
        &self,
        read: impl FnOnce(&mut dyn BufRead) -> io::Result<T>,
    ) -> Result<T, Error> {
        let mut channel = self.lock();
        let input = match channel.as_mut() {
            Some(Channel::Input(input)) => input,
            Some(_) => return Err(Error::io(&self.name, "handle is not readable")),
            None => return Err(Error::io(&self.name, "handle is closed")),
        };
        read(input.as_mut()).map_err(|e| Error::io(&self.name, e))
    }

    fn read(&self, line: bool) -> Result<Option<String>, Error> {
        let mut bytes = Vec::new();
        if line {
            let read = self.with_input(|input| input.read_until(b'\n', &mut bytes))?;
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
            self.with_input(|input| input.read_to_end(&mut bytes))?;
        }
        Error::decode(&self.name, bytes).map(Some)
    }

    fn read_bytes(&self, count: Int) -> Result<Vec<u8>, Error> {
        let Some(count) = count.to_i64().and_then(|n| u64::try_from(n).ok()) else {
            return Err(Error::invalid(
                "count",
                "expected a non-negative count up to 2^63 - 1",
            ));
        };
        // Keep the buffered reader's cursor. Bound the read, without
        // reserving the requested size when the stream could be empty.
        let mut bytes = Vec::new();
        self.with_input(|input| input.take(count).read_to_end(&mut bytes))?;
        Ok(bytes)
    }

    pub(super) fn write(&self, text: &str) -> io::Result<()> {
        self.write_bytes(text.as_bytes())
    }

    fn write_bytes(&self, bytes: &[u8]) -> io::Result<()> {
        match self.lock().as_mut() {
            Some(Channel::Output(output)) => {
                output.write_all(bytes)?;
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
        self.identity.clone()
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

#[derive(Clone)]
pub(crate) struct Streams {
    stdin: Arc<Stream>,
    stdout: Arc<Stream>,
    pub(super) stderr: Arc<Stream>,
    #[cfg(unix)]
    files: Arc<Mutex<std::collections::BTreeMap<i32, std::sync::Weak<Stream>>>>,
}

impl Streams {
    pub(super) fn new(
        stdin: impl BufRead + Send + 'static,
        stdout: impl Write + Send + 'static,
        stderr: impl Write + Send + 'static,
        terminals: [bool; 3],
    ) -> Self {
        Self {
            stdin: Stream::standard("stdin", 0, terminals[0], Channel::Input(Box::new(stdin))),
            stdout: Stream::standard("stdout", 1, terminals[1], Channel::Output(Box::new(stdout))),
            stderr: Stream::standard("stderr", 2, terminals[2], Channel::Output(Box::new(stderr))),
            #[cfg(unix)]
            files: Arc::default(),
        }
    }

    pub(super) fn file(&self, name: String, file: File, read: bool) -> Arc<Stream> {
        // A descriptor may be reused after close. Two opens must never
        // compare as the same handle, even if their path and fd coincide.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let stream = Arc::new(Stream {
            name,
            identity: Identity::from_bytes(format!("file:{id}").as_bytes()),
            #[cfg(unix)]
            descriptor: std::os::fd::AsRawFd::as_raw_fd(&file),
            terminal: file.is_terminal(),
            channel: Mutex::new(Some(if read {
                Channel::Input(Box::new(BufReader::new(file)))
            } else {
                Channel::Output(Box::new(file))
            })),
        });
        #[cfg(unix)]
        self.files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(stream.descriptor, Arc::downgrade(&stream));
        stream
    }

    #[cfg(unix)]
    pub(super) fn bind_posix(&self, bindings: &mut Bindings) {
        let streams = self.clone();
        bindings.function("posix:Handle.descriptor", |stream: Arc<Stream>| {
            i64::from(stream.descriptor)
        });
        // Only expose descriptors already supplied by this host. A
        // process-wide descriptor number is not an ownership token.
        bindings.function("posix:handle", move |descriptor: Int| {
            let fd = descriptor.to_i64().and_then(|n| i32::try_from(n).ok());
            let stream = match fd {
                Some(0) => Some(streams.stdin.clone()),
                Some(1) => Some(streams.stdout.clone()),
                Some(2) => Some(streams.stderr.clone()),
                Some(fd) => streams
                    .files
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(&fd)
                    .and_then(std::sync::Weak::upgrade),
                None => None,
            };
            stream
                .filter(|stream| stream.lock().is_some())
                .ok_or_else(|| Error::invalid("descriptor", "expected an open handle"))
        });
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
        bindings.function(
            "io:Handle.writeBytes",
            |stream: Arc<Stream>, bytes: Arc<[u8]>| {
                stream
                    .write_bytes(&bytes)
                    .map_err(|e| Error::io(&stream.name, e))
            },
        );
        bindings.function("io:Handle.readBytes", |stream: Arc<Stream>, count: Int| {
            stream.read_bytes(count)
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
