//! Shared directory operations work on handles. Only the system host gives
//! a directory an on-disk baseline, and only saving forces every member.
use super::{Data, Error, File, Outputs, conflict};
use crate::{Bindings, FromGcsl, Handle, HostData, HostType, Identity, Mismatch, Need};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
    sync::Arc,
};

type Files<F> = BTreeMap<String, Arc<F>>;
struct Baseline {
    root: String,
    files: Outputs,
    id: Identity,
}

/// An immutable directory of the host's artifact file handles.
pub struct ArtifactDir<F> {
    files: Files<F>,
    base: Option<Arc<Baseline>>,
}

fn field(h: &mut blake3::Hasher, value: &[u8]) {
    h.update(&(value.len() as u64).to_le_bytes()).update(value);
}

impl<F: HostData> HostData for ArtifactDir<F> {
    fn identity(&self) -> Identity {
        let mut h = blake3::Hasher::new();
        h.update(&[self.base.is_some() as u8]);
        if let Some(base) = &self.base {
            h.update(base.id.as_bytes());
        }
        for (path, file) in &self.files {
            field(&mut h, path.as_bytes());
            field(&mut h, file.identity().as_bytes());
        }
        Identity::from_bytes(h.finalize().as_bytes())
    }
    fn debug(&self) -> String {
        format!("directory of {} files", self.files.len())
    }
}

pub(super) fn relative(name: &str) -> io::Result<&str> {
    if name.split('/').any(|s| matches!(s, "" | "." | ".."))
        || name.contains(['\0', '\r', '\n', '\\'])
        || Path::new(name)
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(io::Error::other(format!(
            "expected a relative file path, got {name:?}"
        )));
    }
    Ok(name)
}

fn check(name: &str) -> Result<(), Error> {
    relative(name).map(|_| ()).map_err(|e| Error::io(name, e))
}

// Complete the nested objects, stopping at opaque file and directory handles.
struct Entries(Handle);
impl FromGcsl for Entries {
    const NEED: Need = Need::Complete;
    fn accepts() -> HostType {
        HostType::Any
    }
    fn from_gcsl(value: &Handle) -> Result<Self, Mismatch> {
        Ok(Self(value.clone()))
    }
}

fn flatten<F: HostData>(entries: &Handle) -> Result<Files<F>, Error> {
    let mut files = Files::new();
    let mut pending = vec![(String::new(), entries.clone())];
    while let Some((prefix, object)) = pending.pop() {
        let fields = BTreeMap::<String, Handle>::from_gcsl(&object)
            .map_err(|_| Error::io(&prefix, "expected an object of files or directories"))?;
        for (key, value) in fields {
            check(&key)?;
            let path = format!("{prefix}{key}");
            let mut insert = |name: String, file| {
                if files.insert(name.clone(), file).is_some() {
                    return Err(Error::io(&name, "duplicate directory entry"));
                }
                Ok(())
            };
            if let Ok(file) = Arc::<F>::from_gcsl(&value) {
                insert(path, file)?;
            } else if let Ok(dir) = Arc::<ArtifactDir<F>>::from_gcsl(&value) {
                for (name, file) in &dir.files {
                    insert(format!("{path}/{name}"), file.clone())?;
                }
            } else {
                pending.push((format!("{path}/"), value));
            }
        }
    }
    Ok(files)
}

impl<F: HostData> ArtifactDir<F> {
    /// Regular files in canonical relative name order.
    pub fn files(&self) -> &BTreeMap<String, Arc<F>> {
        &self.files
    }

    fn new(files: Files<F>, base: Option<Arc<Baseline>>) -> Result<Arc<Self>, Error> {
        for name in files.keys() {
            check(name)?;
            for (i, _) in name.match_indices('/') {
                if files.contains_key(&name[..i]) {
                    return Err(Error::io(&name[..i], "path is both a file and a directory"));
                }
            }
        }
        Ok(Arc::new(Self { files, base }))
    }

    /// Install the standard directory type and its pure structural operations.
    /// The host supplies artifact:File and artifact:sameFile separately.
    pub fn bind(b: &mut Bindings) {
        b.extern_type::<Self>("artifact:Dir");
        b.function("artifact:dir", |entries: Entries| {
            Self::new(flatten(&entries.0)?, None)
        });
        b.function("artifact:Dir.files", |d: Arc<Self>| d.files.clone());
        b.function("artifact:replaceFiles", |d: Arc<Self>, files: Files<F>| {
            Self::new(files, d.base.clone())
        });
        b.function("artifact:Dir.remove", |d: Arc<Self>, path: String| {
            check(&path)?;
            let prefix = format!("{path}/");
            let mut files = d.files.clone();
            files.retain(|name, _| name != &path && !name.starts_with(&prefix));
            Self::new(files, d.base.clone())
        });
    }
}

// Inspect path components separately so a trailing slash or a missing child
// below a link cannot make an existing link look like a real directory.
fn check_root(root: &str) -> Result<(), Error> {
    let mut path = std::path::PathBuf::new();
    for part in Path::new(root).components() {
        path.push(part);
        match path.symlink_metadata() {
            Ok(meta) if meta.is_dir() => (),
            Ok(_) => {
                return Err(Error::io(
                    root,
                    format!("expected directory at {}", path.display()),
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(Error::io(root, e)),
        }
    }
    Ok(())
}

fn scan(root: &Path) -> io::Result<Outputs> {
    let mut files = Outputs::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        if !dir.symlink_metadata()?.is_dir() {
            return Err(io::Error::other(format!(
                "expected directory at {}",
                dir.display()
            )));
        }
        for item in fs::read_dir(&dir)? {
            let path = item?.path();
            let name = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .ok_or_else(|| io::Error::other("non-UTF-8 directory member"))?;
            relative(name)?;
            if path.symlink_metadata()?.is_dir() {
                dirs.push(path);
            } else {
                files.insert(name.to_owned(), Data::load(&path)?);
            }
        }
    }
    Ok(files)
}

pub(super) fn snapshot(root: String) -> Result<Arc<ArtifactDir<File>>, Error> {
    check_root(&root)?;
    let original = scan(Path::new(&root)).map_err(|e| Error::io(&root, e))?;
    let mut h = blake3::Hasher::new();
    field(&mut h, root.as_bytes());
    let mut files = Files::new();
    for (name, data) in &original {
        field(&mut h, name.as_bytes());
        data.hash(&mut h);
        files.insert(
            name.clone(),
            File::captured(
                Path::new(&root).join(name).to_str().unwrap().to_owned(),
                data.clone(),
            ),
        );
    }
    let base = Baseline {
        root,
        files: original,
        id: Identity::from_bytes(h.finalize().as_bytes()),
    };
    ArtifactDir::new(files, Some(Arc::new(base)))
}

pub(super) fn save(
    dir: Arc<ArtifactDir<File>>,
    path: Option<String>,
    force: bool,
    mirror: bool,
) -> Result<Arc<ArtifactDir<File>>, Error> {
    let root = path
        .or_else(|| dir.base.as_ref().map(|b| b.root.clone()))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::io("save", "give a directory path"))?;
    check_root(&root)?;
    let empty = Outputs::new();
    let base = dir
        .base
        .as_ref()
        .filter(|b| b.root == root)
        .map_or(&empty, |b| &b.files);
    let dest = Path::new(&root);
    let current = match dest.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Outputs::new(),
        Err(e) => return Err(Error::io(&root, e)),
        Ok(_) => scan(dest).map_err(|e| Error::io(&root, e))?,
    };

    // Resolve every output and preflight the whole delta before touching disk.
    let mut names: BTreeSet<_> = base.keys().chain(dir.files.keys()).collect();
    if mirror {
        names.extend(current.keys());
    }
    let mut changes = Vec::new();
    for name in names {
        let path = dest.join(name);
        let target = path.to_str().unwrap();
        let old = base.get(name);
        let disk = current.get(name);
        let next = dir
            .files
            .get(name)
            .map(|f| f.data())
            .transpose()
            .map_err(|e| Error::io(target, e))?;
        if (!mirror && old == next) || disk == next {
            continue;
        }
        if !force && old != disk {
            return Err(conflict(target));
        }
        // Even a forced overlay may not replace a directory with a file or
        // remove a file to make room for a subtree.
        if next.is_some() && disk.is_none() {
            match path.symlink_metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) if e.kind() != io::ErrorKind::NotADirectory => {
                    return Err(Error::io(target, e));
                }
                _ => return Err(conflict(target)),
            }
        }
        changes.push((target.to_owned(), disk, next));
    }
    fs::create_dir_all(dest).map_err(|e| Error::io(&root, e))?;
    for (target, disk, next) in changes {
        if let Some(data) = next {
            let baseline = disk.map(|original| {
                Arc::new(super::Origin {
                    path: target.clone(),
                    original: original.clone(),
                })
            });
            super::save(
                Arc::new(File::Held(data.clone(), baseline)),
                Some(target),
                false,
            )?;
        } else if let Some(expected) = disk {
            let path = Path::new(&target);
            if Data::load(path).as_ref().ok() != Some(expected) {
                return Err(conflict(&target));
            }
            fs::remove_file(path).map_err(|e| Error::io(&target, e))?;
        }
    }
    snapshot(root)
}
