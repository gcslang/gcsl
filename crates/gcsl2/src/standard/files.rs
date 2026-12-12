//! The system host owns file access. Names, joins and target selection stay
//! in GCSL so even programs without any host can use them.
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::Digest;

use crate::{Bindings, OperationCall, Value};

use super::{Error, Streams};

type Result<T> = std::result::Result<T, Error>;

fn named(member: &'static str, path: &str) -> Error {
    Error(
        member,
        Value::object([("path", Value::String(path.into()))]),
    )
}

fn read_error(path: &str, error: io::Error) -> Error {
    match error.kind() {
        ErrorKind::NotFound => named("fs:Error::NotFound", path),
        _ => Error::io(path, error),
    }
}

fn access_error(path: &str, error: io::Error) -> Error {
    match error.kind() {
        ErrorKind::PermissionDenied => named("fs:Error::PermissionDenied", path),
        _ => read_error(path, error),
    }
}

fn write_error(path: &str, error: io::Error) -> Error {
    match error.kind() {
        ErrorKind::PermissionDenied => named("fs:Error::PermissionDenied", path),
        ErrorKind::IsADirectory | ErrorKind::NotADirectory | ErrorKind::AlreadyExists => {
            let expected = if error.kind() == ErrorKind::IsADirectory {
                "file"
            } else {
                "directory"
            };
            Error(
                "fs:Error::WrongKind",
                Value::object([
                    ("path", Value::String(path.into())),
                    ("expected", Value::String(expected.into())),
                ]),
            )
        }
        _ => Error::io(path, error),
    }
}

fn bytes(path: &str) -> Result<Vec<u8>> {
    fs::read(path).map_err(|e| read_error(path, e))
}

fn text(path: &str) -> Result<String> {
    Error::decode(path, bytes(path)?)
}

fn write(path: &str, bytes: &[u8], create_parents: bool, append: bool) -> Result<()> {
    use std::io::Write;
    if create_parents && let Some(parent) = Path::new(path).parent() {
        fs::create_dir_all(parent).map_err(|e| write_error(path, e))?;
    }
    OpenOptions::new()
        .write(true)
        .create(true)
        .append(append)
        .truncate(!append)
        .open(path)
        .and_then(|mut file| file.write_all(bytes))
        .map_err(|e| write_error(path, e))
}

fn remove(path: &str, missing_ok: bool, directory: bool, recursive: bool) -> Result<()> {
    let removed = match (directory, recursive) {
        (false, _) => fs::remove_file(path),
        (true, false) => fs::remove_dir(path),
        (true, true) => fs::remove_dir_all(path),
    };
    match removed {
        Ok(()) => Ok(()),
        Err(e) if missing_ok && e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) if directory && e.kind() == ErrorKind::DirectoryNotEmpty => {
            Err(named("fs:Error::NotEmpty", path))
        }
        Err(e) => Err(access_error(path, e)),
    }
}

fn hash(path: String, algorithm: String) -> Result<String> {
    let mut input = File::open(&path).map_err(|e| read_error(&path, e))?;
    let result = match algorithm.as_str() {
        "sha256" => digest::<sha2::Sha256>(&mut input),
        "sha512" => digest::<sha2::Sha512>(&mut input),
        "sha1" => digest::<sha1::Sha1>(&mut input),
        "md5" => digest::<md5::Md5>(&mut input),
        "blake3" => blake3::Hasher::new()
            .update_reader(&mut input)
            .map(|hasher| hasher.finalize().to_hex().to_string()),
        _ => return Err(Error::io(&path, "unknown hash algorithm")),
    };
    result.map_err(|e| read_error(&path, e))
}

fn digest<D: Digest>(input: &mut File) -> io::Result<String> {
    let mut hash = D::new();
    let mut buffer = [0; 16384];
    loop {
        let used = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hash.update(&buffer[..used]);
    }
    Ok(super::hex(&hash.finalize()))
}

fn as_text(path: PathBuf) -> Result<String> {
    path.into_os_string()
        .into_string()
        .map_err(|s| Error::io(&s.to_string_lossy(), "the path is not UTF-8"))
}

fn entries(call: &OperationCall<'_>, path: String) -> Result<Vec<Value>> {
    list(call, path, "*".into(), None)
}

fn list(
    call: &OperationCall<'_>,
    path: String,
    pattern: String,
    directories: Option<bool>,
) -> Result<Vec<Value>> {
    use glob::{MatchOptions, Pattern};
    let invalid = |e| Error::io(&path, e);
    let glob = Pattern::new(&pattern).map_err(invalid)?;
    let options = MatchOptions {
        require_literal_separator: true,
        ..MatchOptions::new()
    };
    // Never interpolate the directory into a glob. In particular a
    // directory name containing brackets is ordinary text. Prune each
    // level before **, and never follow links while descending.
    let prefix: Vec<_> = pattern
        .split('/')
        .take_while(|s| *s != "**")
        .map(Pattern::new)
        .collect::<std::result::Result<_, _>>()
        .map_err(invalid)?;
    let recursive = pattern.split('/').any(|part| part == "**");
    let root = Path::new(&path);
    let mut pending = vec![(root.to_owned(), 0)];
    let mut matches = Vec::new();
    while let Some((dir, depth)) = pending.pop() {
        let read = |e| read_error(&dir.to_string_lossy(), e);
        for item in fs::read_dir(&dir).map_err(read)? {
            let entry = item.map_err(read)?;
            let file = entry.path();
            let Some(name) = file.file_name().and_then(|s| s.to_str()) else {
                return Err(Error::io(&file.to_string_lossy(), "the path is not UTF-8"));
            };
            if let Some(part) = prefix.get(depth)
                && !part.matches(name)
            {
                continue;
            }
            let is_dir = entry.file_type().map_err(read)?.is_dir();
            if directories.is_none_or(|wanted| wanted == is_dir)
                && glob.matches_path_with(
                    file.strip_prefix(root).expect("a child of this directory"),
                    options,
                )
            {
                matches.push((as_text(file.clone())?, is_dir));
            }
            if is_dir && (recursive || depth + 1 < prefix.len()) {
                pending.push((file, depth + 1));
            }
        }
    }
    matches.sort_unstable();
    matches
        .into_iter()
        .map(|(text, is_dir)| {
            let name = if is_dir { "fs:Dir" } else { "fs:File" };
            call.program()
                .make(name, Value::String(text.into()))
                .map_err(|e| Error::io(&path, e))
        })
        .collect()
}

fn temporary_directory(prefix: String) -> Result<String> {
    if prefix.contains(std::path::is_separator) {
        return Err(Error::io(
            &prefix,
            "a prefix cannot contain path separators",
        ));
    }
    let dir = tempfile::Builder::new()
        .prefix(&prefix)
        .tempdir()
        .map_err(|e| Error::io(&prefix, e))?;
    let path = as_text(dir.path().to_owned())?;
    let _ = dir.keep();
    Ok(path)
}

pub(super) fn bind(bindings: &mut Bindings, streams: &Streams) {
    let current = std::env::current_dir().unwrap_or_else(|_| ".".into());
    let home = std::env::home_dir().unwrap_or_else(|| current.clone());
    bindings.function("fs:currentDirectory", move || {
        current.to_string_lossy().into_owned()
    });
    bindings.function("fs:homeDirectory", move || {
        home.to_string_lossy().into_owned()
    });
    bindings.function("fs:temporaryDirectory", temporary_directory);
    bindings.function("fs:File.exists", |p: String| Path::new(&p).is_file());
    bindings.function("fs:File.read", |p: String| text(&p));
    bindings.function("fs:File.readBytes", |p: String| bytes(&p));
    bindings.function("fs:File.lines", |p: String| {
        text(&p).map(|input| input.lines().map(str::to_owned).collect::<Vec<_>>())
    });
    bindings.function("fs:File.size", |p: String| {
        let size = fs::metadata(&p).map_err(|e| read_error(&p, e))?.len();
        i64::try_from(size).map_err(|e| Error::io(&p, e))
    });
    bindings.function("fs:File.hash", hash);
    bindings.function("fs:modifiedNanos", |p: String| {
        fs::metadata(&p)
            .and_then(|metadata| metadata.modified())
            .map(super::environment::nanos)
            .map_err(|e| read_error(&p, e))
    });
    let shared = streams.clone();
    bindings.function("fs:File.open", move |p: String, mode: String| {
        let mut opts = OpenOptions::new();
        match mode.as_str() {
            "read" => opts.read(true),
            "write" => opts.write(true).create(true).truncate(true),
            "append" => opts.append(true).create(true),
            _ => return Err(Error::io(&p, "expected read, write or append")),
        };
        let file = opts.open(&p).map_err(|e| access_error(&p, e))?;
        Ok(shared.file(p, file, mode == "read"))
    });
    bindings.function("fs:File.write", |p: String, s: Arc<str>, parents: bool| {
        write(&p, s.as_bytes(), parents, false)
    });
    bindings.function(
        "fs:File.writeBytes",
        |p: String, bytes: Arc<[u8]>, parents: bool| write(&p, &bytes, parents, false),
    );
    bindings.function("fs:File.append", |p: String, s: Arc<str>, parents: bool| {
        write(&p, s.as_bytes(), parents, true)
    });
    bindings.function("fs:File.remove", |p: String, ok: bool| {
        remove(&p, ok, false, false)
    });
    bindings.function("fs:Dir.exists", |p: String| Path::new(&p).is_dir());
    bindings.function("fs:Dir.entries", entries);
    bindings.function(
        "fs:Dir.files",
        |call: &OperationCall<'_>, path: String, pattern: String| {
            list(call, path, pattern, Some(false))
        },
    );
    bindings.function(
        "fs:Dir.dirs",
        |call: &OperationCall<'_>, path: String, pattern: String| {
            list(call, path, pattern, Some(true))
        },
    );
    bindings.function("fs:Dir.create", |p: String| {
        fs::create_dir_all(&p).map_err(|e| write_error(&p, e))
    });
    bindings.function("fs:Dir.remove", |p: String, recursive: bool, ok: bool| {
        remove(&p, ok, true, recursive)
    });
    bindings.function("fs:transfer", transfer);
}

#[cfg(unix)]
pub(super) fn bind_posix(bindings: &mut Bindings, streams: &Streams) {
    use crate::Int;
    use std::os::unix::fs::PermissionsExt;
    streams.bind_posix(bindings);
    bindings.function("posix:File.mode", |p: String| {
        fs::metadata(&p)
            .map(|m| i64::from(m.permissions().mode() & 0o7777))
            .map_err(|e| read_error(&p, e))
    });
    bindings.function("posix:File.setMode", |p: String, mode: Int| {
        let Some(n @ 0..=0o7777) = mode.to_i64() else {
            return Err(Error::io(&p, "expected a mode in 0..=0o7777"));
        };
        fs::set_permissions(&p, fs::Permissions::from_mode(n as u32))
            .map_err(|e| access_error(&p, e))
    });
}

// Stage copies beside the destination. A failed copy must neither truncate
// an existing file nor publish a partially populated tree.
fn transfer(
    source: String,
    target: String,
    directory: bool,
    moving: bool,
    overwrite: bool,
) -> Result<()> {
    let src = Path::new(&source);
    let dest = Path::new(&target);
    let kind = fs::symlink_metadata(src)
        .map_err(|e| read_error(&source, e))?
        .file_type();
    if (directory && !kind.is_dir()) || (!directory && !kind.is_file()) {
        return Err(Error::io(
            &source,
            if directory {
                "expected a directory"
            } else {
                "expected a regular file"
            },
        ));
    }
    let install = |staged: &Path| {
        rename(staged, dest, overwrite).map_err(|e| match e.kind() {
            ErrorKind::AlreadyExists => named("fs:Error::AlreadyExists", &target),
            _ => read_error(&target, e),
        })
    };
    if moving {
        return install(src);
    }
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if directory {
        let folder = parent.canonicalize().map_err(|e| read_error(&target, e))?;
        if folder.starts_with(src.canonicalize().map_err(|e| read_error(&source, e))?) {
            return Err(Error::io(&target, "cannot copy a directory into itself"));
        }
    }
    let staging = tempfile::tempdir_in(parent).map_err(|e| read_error(&target, e))?;
    let staged = staging.path().join("copy");
    if directory {
        copy_tree(src, &staged).map_err(|e| read_error(&source, e))?;
    } else {
        fs::copy(src, &staged).map_err(|e| read_error(&source, e))?;
    }
    install(&staged)
}

fn copy_tree(source: &Path, target: &Path) -> io::Result<()> {
    let mut queue = vec![(source.to_owned(), target.to_owned())];
    while let Some((src, dest)) = queue.pop() {
        fs::create_dir(&dest)?;
        for item in fs::read_dir(src)? {
            let entry = item?;
            let to = dest.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                queue.push((entry.path(), to));
            } else if kind.is_file() {
                fs::copy(entry.path(), to)?;
            } else {
                return Err(io::Error::other("expected a regular file or directory"));
            }
        }
    }
    Ok(())
}

fn rename(source: &Path, target: &Path, overwrite: bool) -> io::Result<()> {
    if overwrite {
        return fs::rename(source, target);
    }
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        renameat_with(CWD, source, CWD, target, RenameFlags::NOREPLACE)?;
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        match target.symlink_metadata() {
            Ok(_) => Err(ErrorKind::AlreadyExists.into()),
            Err(error) if error.kind() == ErrorKind::NotFound => fs::rename(source, target),
            Err(error) => Err(error),
        }
    }
}
