//! Local, uncached execution for trusted scripts. Unlike a build host with
//! a pinned toolchain, the script sees the machine's system tools.
use super::{Data, Outputs, Tree};
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, UNIX_EPOCH},
};

use super::directory::relative;
fn collect(root: &Path, dir: &Path, outputs: &mut Outputs) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect(root, &path, outputs)?;
        } else {
            let name = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .ok_or_else(|| io::Error::other("non-UTF-8 output name"))?;
            outputs.insert(relative(name)?.to_owned(), Data::load(&path)?);
        }
    }
    Ok(())
}
pub(super) fn run(tree: &Tree) -> io::Result<Outputs> {
    if relative(&tree.tool)?.contains('/') {
        return Err(io::Error::other(
            "use a system tool name without a directory",
        ));
    }
    let tool = Path::new("/usr/bin")
        .join(&tree.tool)
        .canonicalize()
        .map_err(|e| io::Error::other(format!("system tool {:?}: {e}", tree.tool)))?;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let work = root.join("work");
    let out = root.join("out");
    fs::create_dir(&work)?;
    fs::create_dir(&out)?;
    for (name, input) in &tree.inputs {
        let path = work.join(relative(name)?);
        let data = input.data()?;
        fs::create_dir_all(path.parent().unwrap())?;
        let mut file = fs::File::create_new(&path)?;
        std::io::Write::write_all(&mut file, &data.bytes)?;
        file.set_permissions(fs::Permissions::from_mode(if data.mode & 0o111 != 0 {
            0o755
        } else {
            0o644
        }))?;
        file.set_modified(UNIX_EPOCH + Duration::from_secs(946684800))?;
    }
    let output = Command::new("/usr/bin/bwrap")
        .env_clear()
        .args([
            "--unshare-all",
            "--die-with-parent",
            "--cap-drop",
            "ALL",
            "--ro-bind",
            "/usr",
            "/usr",
            "--ro-bind",
            "/bin",
            "/bin",
            "--ro-bind",
            "/lib",
            "/lib",
            "--ro-bind-try",
            "/lib64",
            "/lib64",
            "--tmpfs",
            "/tmp",
            "--dev",
            "/dev",
            "--ro-bind",
        ])
        .arg(work)
        .args(["/work", "--bind"])
        .arg(&out)
        .args([
            "/out",
            "--chdir",
            "/work",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "LC_ALL",
            "C",
            "--setenv",
            "TZ",
            "UTC",
            "--setenv",
            "TMPDIR",
            "/tmp",
            "--setenv",
            "SOURCE_DATE_EPOCH",
            "946684800",
            "--",
        ])
        .arg(tool)
        .args(&tree.args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| io::Error::other(format!("cannot start /usr/bin/bwrap: {e}")))?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "{} exited with {}\n{}{}",
            tree.tool,
            output.status,
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        )));
    }
    let mut outputs = Outputs::new();
    collect(&out, &out, &mut outputs)?;
    Ok(outputs)
}
