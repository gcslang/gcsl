//! A command drains both pipes concurrently. A bounded queue feeds the
//! GCSL loop so custom writers can suspend, fail and run ordered work
//! normally. In capture-only mode one poll runs to completion.
use std::collections::BTreeMap;
use std::env;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::Error;
use crate::{Bindings, HostData, Identity, Value};

type Result<T> = std::result::Result<T, Error>;

pub(super) fn bind_find(bindings: &mut Bindings) {
    let paths = env::var_os("PATH").unwrap_or_default();
    bindings.function("process:findProgram", move |name: String| {
        let found = if name.contains(std::path::is_separator) {
            let path = PathBuf::from(&name);
            executable(&path).then_some(path)
        } else {
            env::split_paths(&paths)
                .map(|p| p.join(&name))
                .find(|p| executable(p))
        };
        found.and_then(|path| path.into_os_string().into_string().ok())
    });
}

pub(super) fn bind_exec(bindings: &mut Bindings) {
    bindings.extern_type::<Job>("fs:Child");
    bindings.function("fs:start", start);
    bindings.function("fs:poll", |job: Arc<Job>| {
        let mut state = job.running.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(child) = state.as_mut() else {
            return Err(Error::io("process", "command already finished"));
        };
        match child.poll() {
            Ok(Step::Output(stream, text)) => {
                let (out, err) = if stream == 0 {
                    (text, String::new())
                } else {
                    (String::new(), text)
                };
                Ok(Some(event(None, out, err)))
            }
            other => {
                let mut child = state.take().expect("a running child");
                match other? {
                    Step::Timeout => Ok(None),
                    Step::Finished(status) => {
                        let [out, err] = std::mem::take(&mut child.captured);
                        Ok(Some(event(Some(status), out, err)))
                    }
                    Step::Output(..) => unreachable!(),
                }
            }
        }
    });
    bindings.function("fs:cancel", |job: Arc<Job>| {
        job.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    });
}

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use rustix::fs::{Access, access};
        path.is_file() && access(path, Access::EXEC_OK).is_ok()
    }
    #[cfg(not(unix))]
    path.is_file()
}

fn event(status: Option<i64>, stdout: String, stderr: String) -> Value {
    Value::object([
        (
            "status",
            status.map_or(Value::None, |n| Value::Int(n.into())),
        ),
        ("stdout", Value::String(stdout.into())),
        ("stderr", Value::String(stderr.into())),
    ])
}

struct Job {
    id: u64,
    running: Mutex<Option<Running>>,
}

impl HostData for Job {
    fn identity(&self) -> Identity {
        Identity::from_bytes(format!("process:{}", self.id).as_bytes())
    }
    fn debug(&self) -> String {
        "process".into()
    }
}

enum Step {
    Output(usize, String),
    Finished(i64),
    Timeout,
}

struct Running {
    child: Option<Child>,
    deadline: Option<Instant>,
    incoming: Receiver<Result<(usize, String)>>,
    modes: [String; 2],
    captured: [String; 2],
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            // A timeout can leave a pipeline alive with the pipes open.
            // The child leads its own group and has not yet been reaped.
            #[cfg(unix)]
            {
                use rustix::process::{Pid, Signal, kill_process_group};
                let _ = kill_process_group(Pid::from_child(child), Signal::KILL);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Running {
    fn poll(&mut self) -> Result<Step> {
        loop {
            let message = match self.deadline {
                None => self.incoming.recv().ok(),
                Some(end) => {
                    let Some(left) = end.checked_duration_since(Instant::now()) else {
                        return Ok(Step::Timeout);
                    };
                    match self.incoming.recv_timeout(left) {
                        Ok(item) => Some(item),
                        Err(RecvTimeoutError::Timeout) => return Ok(Step::Timeout),
                        Err(RecvTimeoutError::Disconnected) => None,
                    }
                }
            };
            let Some(item) = message else {
                return self.finish().map_err(|e| Error::io("process", e));
            };
            let (stream, text) = item?;
            let mode = &self.modes[stream];
            if mode != "show" {
                self.captured[stream].push_str(&text);
            }
            if mode != "capture" {
                return Ok(Step::Output(stream, text));
            }
        }
    }

    // A process can close both pipes before it exits.
    fn finish(&mut self) -> io::Result<Step> {
        let child = self.child.as_mut().expect("an unreaped child");
        let status = if let Some(end) = self.deadline {
            loop {
                if let Some(status) = child.try_wait()? {
                    break status;
                }
                let Some(left) = end.checked_duration_since(Instant::now()) else {
                    return Ok(Step::Timeout);
                };
                thread::sleep(left.min(Duration::from_millis(2)));
            }
        } else {
            child.wait()?
        };
        self.child = None;
        Ok(Step::Finished(exit_code(status)))
    }
}

fn exit_code(status: ExitStatus) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + i64::from(signal);
        }
    }
    i64::from(status.code().unwrap_or(1))
}

#[allow(
    clippy::too_many_arguments,
    reason = "matches the private fs:start operation"
)]
fn start(
    dir: String,
    command: Vec<String>,
    env: BTreeMap<String, String>,
    inherit: bool,
    input: Option<String>,
    timeout: Option<i64>,
    stdout: String,
    stderr: String,
) -> Result<Arc<Job>> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let Some((program, args)) = command.split_first().filter(|(p, _)| !p.is_empty()) else {
        return Err(Error::invalid("command", "expected a program name"));
    };
    let deadline = timeout.map(|n| Instant::now() + Duration::from_nanos(n.max(0) as u64));
    let mut cmd = Command::new(program);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    if !inherit {
        cmd.env_clear();
    }
    cmd.current_dir(&dir)
        .envs(env)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound && Path::new(&dir).is_dir() {
            let names = command.iter().map(|s| Value::String(s.as_str().into()));
            Error(
                "fs:Error::CommandNotFound",
                Value::object([("command", Value::list(names))]),
            )
        } else {
            Error::io(program, e)
        }
    })?;
    let output = child.stdout.take().expect("piped stdout");
    let errors = child.stderr.take().expect("piped stderr");
    let stdin = child.stdin.take();
    let (tx, incoming) = mpsc::sync_channel(8);
    let state = Running {
        child: Some(child),
        deadline,
        incoming,
        modes: [stdout, stderr],
        captured: Default::default(),
    };
    reader(output, 0, tx.clone())?;
    reader(errors, 1, tx.clone())?;
    if let (Some(mut pipe), Some(input)) = (stdin, input) {
        thread::Builder::new()
            .spawn(move || {
                if let Err(e) = pipe.write_all(input.as_bytes())
                    && e.kind() != io::ErrorKind::BrokenPipe
                {
                    let _ = tx.send(Err(Error::io("stdin", e)));
                }
            })
            .map_err(|e| Error::io("stdin", e))?;
    }
    Ok(Arc::new(Job {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        running: Mutex::new(Some(state)),
    }))
}

fn reader(
    mut input: impl Read + Send + 'static,
    stream: usize,
    sender: SyncSender<Result<(usize, String)>>,
) -> Result<()> {
    let name = ["stdout", "stderr"][stream];
    thread::Builder::new()
        .spawn(move || {
            // Carry incomplete UTF-8 across reads, even for a pipe that
            // returns a single byte at a time.
            let mut bytes = [0; 8192];
            let mut held = 0;
            let mut position = 0;
            loop {
                let count = match input.read(&mut bytes[held..]) {
                    Ok(0) if held == 0 => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        let _ = sender.send(Err(Error::io(name, e)));
                        break;
                    }
                };
                let end = held + count;
                let valid = match std::str::from_utf8(&bytes[..end]) {
                    Ok(_) => end,
                    Err(e) if e.error_len().is_none() && count != 0 => e.valid_up_to(),
                    Err(e) => {
                        let _ = sender.send(Err(Error::not_text(name, position + e.valid_up_to())));
                        break;
                    }
                };
                if valid != 0 {
                    let text = std::str::from_utf8(&bytes[..valid])
                        .expect("validated UTF-8")
                        .to_owned();
                    if sender.send(Ok((stream, text))).is_err() {
                        break;
                    }
                }
                bytes.copy_within(valid..end, 0);
                held = end - valid;
                position += valid;
            }
        })
        .map_err(|e| Error::io(name, e))?;
    Ok(())
}
