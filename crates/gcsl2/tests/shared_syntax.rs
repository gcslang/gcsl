//! Session attachment, file rebinding and eviction of an editor parse.
use gcsl2::{MemoryHost, Options, Sequential, Session};
use gcsl2_syntax::{SharedParse, parse};
use std::{path::Path, sync::Arc};

#[test]
fn one_editor_tree_across_sessions_and_file_numbers() {
    let path = Path::new("/m/b.gcsl");
    let disk = Arc::new(
        MemoryHost::new()
            .with_file("/m/mod.gcsl", "")
            .with_file(path, "value = 0"),
    );
    let buffer = SharedParse::new("import a:: as b from x\nvalue = (1 +".into());
    let editor = buffer.get();
    assert!(!editor.diagnostics().is_empty());
    for _ in 0..2 {
        let mut session = Session::new(disk.clone(), &Options::new());
        session.set_buffer(path, buffer.clone());
        let module = session.parse_module(&Sequential, path).unwrap();
        let member = module.files.iter().find(|f| f.path == path).unwrap();
        assert_ne!(member.file.index(), 0);
        assert!(std::ptr::eq(&**editor.green(), &**member.parse.green()));
        let fresh = parse(member.file, buffer.text());
        assert_eq!(fresh.diagnostics(), member.parse.diagnostics());
        session.set_text(path, "value = 1");
        assert!(
            session
                .parse_module(&Sequential, path)
                .unwrap()
                .diagnostics
                .is_empty()
        );
        session.clear_text(path);
        let disk_module = session.parse_module(&Sequential, path).unwrap();
        assert_eq!(
            disk_module
                .files
                .iter()
                .find(|f| f.path == path)
                .unwrap()
                .parse
                .syntax()
                .to_string(),
            "value = 0"
        );
    }
}
