//! The system host's implementation of immutable files. Only snapshot and
//! save touch script paths. Recipes carry their input values to the runner.
use super::Error;
use crate::{Bindings, HostData, Identity, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::Path,
    sync::{Arc, OnceLock},
};

mod directory;
#[cfg(target_os = "linux")]
mod linux;
pub use directory::ArtifactDir;

type Inputs = BTreeMap<String, Arc<File>>;
type Outputs = BTreeMap<String, Data>;

#[derive(Clone, PartialEq)]
struct Data {
    bytes: Arc<[u8]>,
    mode: u32,
}
impl Data {
    fn load(path: &Path) -> io::Result<Self> {
        let meta = path.symlink_metadata()?;
        if !meta.is_file() {
            return Err(io::Error::other("expected a regular file"));
        }
        #[cfg(unix)]
        let mode = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777;
        #[cfg(not(unix))]
        let mode = 0o600;
        Ok(Self {
            bytes: fs::read(path)?.into(),
            mode,
        })
    }
    fn hash(&self, h: &mut blake3::Hasher) {
        h.update(&self.mode.to_le_bytes())
            .update(blake3::hash(&self.bytes).as_bytes());
    }
}

struct Origin {
    path: String,
    original: Data,
}
enum File {
    Held(Data, Option<Arc<Origin>>),
    Member(Arc<Tree>, String),
}
impl File {
    fn data(&self) -> io::Result<&Data> {
        match self {
            Self::Held(data, _) => Ok(data),
            Self::Member(tree, name) => tree.outputs()?.get(name).ok_or_else(|| {
                io::Error::other(format!("{} did not produce {name:?}", tree.label))
            }),
        }
    }
    fn origin(&self) -> Option<&Arc<Origin>> {
        match self {
            Self::Held(_, origin) => origin.as_ref(),
            Self::Member(..) => None,
        }
    }
    fn captured(path: String, data: Data) -> Arc<Self> {
        let origin = Origin {
            path,
            original: data.clone(),
        };
        Arc::new(Self::Held(data, Some(Arc::new(origin))))
    }
    fn text(text: String, origin: Option<Arc<Origin>>) -> Arc<Self> {
        let mode = origin.as_ref().map_or(0o600, |o| o.original.mode);
        Arc::new(Self::Held(
            Data {
                bytes: text.into_bytes().into(),
                mode,
            },
            origin,
        ))
    }
}

impl HostData for File {
    fn identity(&self) -> Identity {
        let mut h = blake3::Hasher::new();
        match self {
            Self::Held(data, origin) => {
                h.update(b"held");
                data.hash(&mut h);
                // Equal edits based on different versions must keep distinct save rights.
                if let Some(o) = origin {
                    o.original.hash(&mut h);
                    h.update(o.path.as_bytes());
                }
            }
            Self::Member(tree, path) => {
                h.update(b"member")
                    .update(tree.id.as_bytes())
                    .update(path.as_bytes());
            }
        }
        Identity::from_bytes(h.finalize().as_bytes())
    }
    fn debug(&self) -> String {
        match self {
            Self::Held(_, Some(o)) => format!("snapshot {:?}", o.path),
            Self::Held(_, None) => "literal".into(),
            Self::Member(tree, path) => format!("{} / {path}", tree.label),
        }
    }
}

struct Tree {
    id: Identity,
    label: String,
    tool: String,
    args: Vec<String>,
    inputs: Inputs,
    result: OnceLock<Result<Outputs, String>>,
}
impl Tree {
    fn new(label: String, tool: String, args: Vec<String>, inputs: Inputs) -> Arc<Self> {
        let mut h = blake3::Hasher::new();
        h.update(&(args.len() as u64).to_le_bytes());
        let mut field = |s: &str| {
            h.update(&(s.len() as u64).to_le_bytes())
                .update(s.as_bytes());
        };
        field(&label);
        field(&tool);
        for arg in &args {
            field(arg);
        }
        for (path, input) in &inputs {
            h.update(&(path.len() as u64).to_le_bytes())
                .update(path.as_bytes())
                .update(input.identity().as_bytes());
        }
        Arc::new(Self {
            id: Identity::from_bytes(h.finalize().as_bytes()),
            label,
            tool,
            args,
            inputs,
            result: OnceLock::new(),
        })
    }
    fn outputs(&self) -> io::Result<&Outputs> {
        self.result
            .get_or_init(|| {
                #[cfg(target_os = "linux")]
                {
                    linux::run(self).map_err(|e| format!("{}: {e}", self.label))
                }
                #[cfg(not(target_os = "linux"))]
                {
                    Err("artifact actions need the Linux Bubblewrap runner".into())
                }
            })
            .as_ref()
            .map_err(|s| io::Error::other(s.clone()))
    }
}
impl HostData for Tree {
    fn identity(&self) -> Identity {
        self.id.clone()
    }
    fn debug(&self) -> String {
        self.label.clone()
    }
}

fn conflict(path: &str) -> Error {
    Error(
        "artifact:Error::SaveConflict",
        Value::object([("path", Value::String(path.into()))]),
    )
}

// Stage next to the destination. Never truncate it on a failed build, a
// failed write or a conflict. The version check is optimistic, not a lock
// against another program changing an existing file during the rename.
fn save(file: Arc<File>, target: Option<String>, force: bool) -> Result<Arc<File>, Error> {
    let origin = file.origin();
    let path = target
        .or_else(|| origin.map(|o| o.path.clone()))
        .ok_or_else(|| Error::io("save", "give a path when saving a new file"))?;
    let dest = Path::new(&path);
    let fail = |e| Error::io(&path, e);
    let data = file.data().map_err(fail)?;
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(fail)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(fail)?;
    tmp.write_all(&data.bytes).map_err(fail)?;
    #[cfg(unix)]
    tmp.as_file()
        .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(data.mode))
        .map_err(fail)?;
    let baseline = origin.filter(|o| o.path == path);
    if !force && baseline.is_none() {
        tmp.persist_noclobber(dest).map_err(|e| {
            if e.error.kind() == io::ErrorKind::AlreadyExists {
                conflict(&path)
            } else {
                fail(e.error)
            }
        })?;
    } else {
        if let Some(base) = baseline
            && !force
        {
            match Data::load(dest) {
                Ok(current) if current == base.original => (),
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(fail(e)),
                _ => return Err(conflict(&path)),
            }
        }
        tmp.persist(dest).map_err(|e| fail(e.error))?;
    }
    Ok(File::captured(path, data.clone()))
}

pub(super) fn bind(b: &mut Bindings) {
    ArtifactDir::<File>::bind(b);
    b.function("artifact:snapshotDir", directory::snapshot);
    b.function("artifact:Dir.save", directory::save);
    b.function("artifact:sameFile", |left: Arc<File>, right: Arc<File>| {
        let a = left.data().map_err(|e| Error::io(&left.debug(), e))?;
        let b = right.data().map_err(|e| Error::io(&right.debug(), e))?;
        Ok::<_, Error>(a.bytes == b.bytes && (a.mode & 0o111 != 0) == (b.mode & 0o111 != 0))
    });
    b.extern_type::<File>("artifact:File");
    b.extern_type::<Tree>("artifact:Tree");
    b.function("artifact:snapshot", |path: String| {
        let data = Data::load(Path::new(&path)).map_err(|e| Error::io(&path, e))?;
        Ok::<_, Error>(File::captured(path, data))
    });
    b.function("artifact:textFile", |s: String| File::text(s, None));
    b.function("artifact:File.write", |file: Arc<File>, s: String| {
        File::text(s, file.origin().cloned())
    });
    b.function("artifact:File.save", save);
    b.function("artifact:action", Tree::new);
    b.function("artifact:member", |tree: Arc<Tree>, path: String| {
        Arc::new(File::Member(tree, path))
    });
    b.function("artifact:read", |file: Arc<File>| {
        let data = file.data().map_err(|e| Error::io(&file.debug(), e))?;
        Error::decode(&file.debug(), data.bytes.to_vec())
    });
    b.function("artifact:members", |tree: Arc<Tree>| {
        tree.outputs()
            .map(|o| o.keys().cloned().collect::<Vec<_>>())
            .map_err(|e| Error::io(&tree.label, e))
    });
}
