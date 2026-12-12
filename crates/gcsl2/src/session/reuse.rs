//! What a session computes again after each kind of edit: a module of 30
//! directories analyzed, then edited once each way and analyzed again,
//! with how many computations of each kind of question each analysis
//! began, and how many times it was cut short and restarted. The counts
//! are stated exactly, so that a change in either direction is seen: see
//! section 6 of the incremental checking plan.

use std::path::Path;
use std::sync::Arc;

use super::Session;
use crate::{MemoryHost, Options, Sequential};

/// How many directories the module has.
const DIRS: usize = 30;

/// The text of file `name` of directory `n`: each directory imports the
/// one before it, and calls a definition of it.
fn text(n: usize, name: &str) -> String {
    let prev = (n + DIRS - 1) % DIRS;
    match name {
        "a" => format!(
            "import pkgs/p{prev:02}\n\
             type T{n} = {{ v: Int }}\n\
             # Doubles.\n\
             fn g{n}(x: Int): Int {{ x * 2 }}\n\
             fn f{n}(x: Int): Int {{ x + p{prev:02}.g{prev}(1) }}\n"
        ),
        _ => format!("fn h{n}(): Int {{ f{n}(3) }}\nvalue{n} = h{n}()\n"),
    }
}

/// The module, at `/proj`, with a script of its top that it does not load.
fn module() -> MemoryHost {
    let mut host = MemoryHost::new()
        .with_file("/proj/mod.gcsl", "")
        .with_file("/proj/run/few.gcsls", "import pkgs/p00\np00.value0\n");
    for n in 0..DIRS {
        for name in ["a", "b"] {
            host = host.with_file(format!("/proj/pkgs/p{n:02}/{name}.gcsl"), text(n, name));
        }
    }
    host
}

/// What each analysis computes: one after each edit.
#[test]
fn what_each_kind_of_edit_computes_again() {
    let mut session = Session::new(Arc::new(module()), &Options::new());
    let top = Path::new("/proj");
    let a = Path::new("/proj/pkgs/p15/a.gcsl");
    let b = Path::new("/proj/pkgs/p15/b.gcsl");
    let original = text(15, "a");
    let mut shown = String::new();
    let mut analyze = |session: &mut Session, what: &str| {
        let analysis = session.analyze_module(&Sequential, top).unwrap();
        shown += &format!("{what}: {} diagnostics\n", analysis.diagnostics.len());
        for (kind, count) in session.computations() {
            shown += &format!("  {kind}: {count}\n");
        }
    };
    analyze(&mut session, "cold");
    analyze(&mut session, "nothing changed");
    session.set_text(
        Path::new("/proj/run/few.gcsls"),
        "import pkgs/p00\np00.value0 + 1\n",
    );
    analyze(&mut session, "a file the module does not load changed");
    session.set_text(a, original.replacen("x * 2", "x * 3", 1));
    analyze(&mut session, "a body changed in place");
    session.set_text(a, original.replacen("x * 2", "x * 2 + 0", 1));
    analyze(&mut session, "a body changed, moving what follows");
    session.set_text(a, format!("# A comment.\n{original}"));
    analyze(&mut session, "a comment inserted above the declarations");
    session.set_text(
        a,
        original.replacen("g15(x: Int)", "g15(x: Int, y: Int = 1)", 1),
    );
    analyze(&mut session, "a signature changed");
    session.set_text(b, format!("{}fn extra(): Int {{ 1 }}\n", text(15, "b")));
    analyze(&mut session, "a declaration added");
    session.set_text(a, format!("import pkgs/p03\n{original}"));
    analyze(&mut session, "an import added");
    session.set_text(Path::new("/proj/pkgs/p15/c.gcsl"), "fn more(): Int { 2 }\n");
    analyze(&mut session, "a file added");
    assert_eq!(shown, COUNTS);
}

#[test]
fn an_analysis_and_its_sources_are_reused_and_retired_together() {
    let mut session = Session::new(Arc::new(module()), &Options::new());
    let path = Path::new("/proj/run/few.gcsls");
    let first = session.analyze_file(&Sequential, path).unwrap();
    let sources = session.sources();
    let id = session.file(path).unwrap();
    let text = sources.file(id).text().clone();
    assert!(Arc::ptr_eq(
        &first,
        &session.analyze_file(&Sequential, path).unwrap()
    ));
    assert!(Arc::ptr_eq(&sources, &session.sources()));
    session.set_text(path, "unknownVariable");
    let next = session.analyze_file(&Sequential, path).unwrap();
    assert!(!next.diagnostics.is_empty());
    assert!(!Arc::ptr_eq(&first, &next));
    assert_eq!(&**session.sources().file(id).text(), "unknownVariable");
    assert_eq!(sources.file(id).text(), &text);
    session.clear_text(path);
    assert!(
        session
            .analyze_file(&Sequential, path)
            .unwrap()
            .diagnostics
            .is_empty()
    );
    assert_eq!(session.sources().file(id).text(), &text);
}

#[test]
fn replacing_the_source_map_releases_the_cached_analysis() {
    let mut session = Session::new(Arc::new(module()), &Options::new());
    let path = Path::new("/proj");
    let analysis = Arc::downgrade(&session.analyze_module(&Sequential, path).unwrap());
    assert!(analysis.upgrade().is_some());
    session.parse_module(&Sequential, path).unwrap();
    assert!(analysis.upgrade().is_none());
}

#[test]
fn a_retired_overlay_releases_its_parse_but_keeps_its_file_number() {
    use crate::files::Parsed;
    let mut session = Session::new(
        Arc::new(MemoryHost::new().with_file("/p/mod.gcsl", "")),
        &Options::new(),
    );
    let top = Path::new("/p");
    let file = Path::new("/p/temp.gcsl");
    session.set_text(file, format!("# {}\nv = 1", "x".repeat(128 * 1024)));
    session.parse_module(&Sequential, top).unwrap();
    let id = session.file(file).unwrap();
    let old = Arc::downgrade(&session.front.ask(&Parsed(id)));
    assert!(old.upgrade().is_some());
    session.clear_text(file);
    session.parse_module(&Sequential, top).unwrap();
    assert!(old.upgrade().is_none());
    assert!(session.sources().file(id).text().is_empty());
    session.set_text(file, "v = 2");
    session.parse_module(&Sequential, top).unwrap();
    assert_eq!(session.file(file), Some(id));
    assert_eq!(&**session.sources().file(id).text(), "v = 2");
}

/// What each analysis computed. With no edit, or one to a file the module
/// does not load, the program is the same. In this fixture the import
/// cycle makes every unit reachable from the changed unit. An analysis loads the whole prelude,
/// so that a tool offers every name it declares: its library's files, and
/// `io`, which they import.
const COUNTS: &str = "\
cold: 0 diagnostics
  (restarts): 1
  CheckDefinition: 91
  Declared: 33
  DirUnit: 33
  Entries: 33
  FindModule: 1
  ImportTarget: 31
  Listing: 33
  Parsed: 68
  ProgramDeclared: 1
  Text: 68
nothing changed: 0 diagnostics
a file the module does not load changed: 0 diagnostics
  Entries: 2
a body changed in place: 0 diagnostics
  (restarts): 1
  CheckDefinition: 91
  Declared: 1
  Entries: 3
  Parsed: 1
  ProgramDeclared: 1
a body changed, moving what follows: 0 diagnostics
  (restarts): 1
  CheckDefinition: 91
  Declared: 1
  Parsed: 1
  ProgramDeclared: 1
a comment inserted above the declarations: 0 diagnostics
  (restarts): 1
  CheckDefinition: 91
  Declared: 1
  Parsed: 1
  ProgramDeclared: 1
a signature changed: 1 diagnostics
  (restarts): 1
  CheckDefinition: 91
  Declared: 1
  Parsed: 1
  ProgramDeclared: 1
a declaration added: 1 diagnostics
  (restarts): 1
  CheckDefinition: 92
  Declared: 1
  Entries: 3
  Parsed: 1
  ProgramDeclared: 1
an import added: 0 diagnostics
  (restarts): 1
  CheckDefinition: 92
  Declared: 1
  Parsed: 1
  ProgramDeclared: 1
a file added: 0 diagnostics
  (restarts): 1
  CheckDefinition: 93
  Declared: 1
  DirUnit: 1
  Entries: 3
  Listing: 1
  Parsed: 1
  ProgramDeclared: 1
";
