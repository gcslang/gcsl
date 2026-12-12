//! Check a module after adding and removing temporary files. Compare
//! `churn same` and `churn new` as separate release processes. Each edit
//! shares the input string, but its lossless parse owns the comment.
//! On Linux, report resident memory alongside the count of stable file IDs.

use std::path::Path;
use std::sync::Arc;

use gcsl2::{MemoryHost, Options, Sequential, Session};

fn main() {
    let unique = match std::env::args().nth(1).as_deref() {
        Some("same") => false,
        Some("new") => true,
        _ => panic!("usage: churn same|new"),
    };
    let top = Path::new("/m");
    let host = MemoryHost::new()
        .with_file("/m/mod.gcsl", "")
        .with_file("/m/main.gcsl", "a = 1\n");
    let mut session = Session::new(Arc::new(host), &Options::new());
    let text: Arc<str> = format!("# {}\nx = 123\n", "c".repeat(128 * 1024)).into();
    let check = |session: &mut Session| {
        let checked = session.check_module(&Sequential, top).unwrap();
        assert!(checked.diagnostics.is_empty());
    };
    for edit in 1..=300 {
        let path = top.join(format!("temp{}.gcsl", if unique { edit } else { 0 }));
        session.set_text(&path, text.clone());
        check(&mut session);
        let file = session.file(&path).unwrap();
        session.clear_text(&path);
        check(&mut session);
        assert!(session.sources().file(file).text().is_empty());
        if edit % 50 == 0 {
            let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
            let rss = status
                .lines()
                .find(|line| line.starts_with("VmRSS"))
                .unwrap_or("");
            println!("{edit} edits, {} file IDs, {rss}", session.sources().len());
        }
    }
}
