//! What can be written at a place, for a tool's completion: see
//! `gcsl2::Analysis::completions`. Each place is marked `‸` in the text,
//! which is taken out before the module is analyzed.

use std::sync::Arc;

use gcsl2::diagnostics::{Color, TextSize, render};
use gcsl2::{
    Analysis, Candidate, Completions, FileId, MemoryHost, Options, Origin, Place, Role, Sequential,
    SourceMap, analyze_module,
};

/// The mark of the place asked about.
const HERE: char = '‸';

/// The path of a module's top file.
const MOD: &str = "/proj/mod.gcsl";

/// A module analyzed, with the place marked in one of its files.
struct Asked {
    analysis: Analysis,
    sources: SourceMap,
    file: FileId,
    offset: TextSize,
}

impl Asked {
    /// The completions at the place.
    fn completions(&self) -> Completions {
        self.analysis
            .completions(&self.sources, self.file, self.offset)
    }

    /// The diagnostics, shown.
    fn diagnostics(&self) -> String {
        render(&self.analysis.diagnostics, &self.sources, Color::Never)
    }
}

/// The module of `files` at `/proj`, analyzed, where one file marks a
/// place with [`HERE`].
fn ask(files: &[(&str, &str)]) -> Asked {
    let mut marked = None;
    let host = files.iter().fold(MemoryHost::new(), |host, (path, text)| {
        let text = match text.find(HERE) {
            Some(at) => {
                marked = Some((*path, TextSize::try_from(at).unwrap()));
                text.replacen(HERE, "", 1)
            }
            None => (*text).to_owned(),
        };
        host.with_file(*path, text)
    });
    let (path, offset) = marked.expect("a place is marked");
    let mut sources = SourceMap::new();
    let analysis = analyze_module(
        &mut sources,
        Arc::new(host),
        &Options::new(),
        &Sequential,
        "/proj".as_ref(),
    )
    .expect("a module");
    let file = (0..sources.len())
        .map(|index| FileId::from_index(u32::try_from(index).unwrap()))
        .find(|file| sources.file(*file).name() == path)
        .expect("the marked file");
    Asked {
        analysis,
        sources,
        file,
        offset,
    }
}

/// A module of one file of `text`, with a place marked.
fn one(text: &str) -> Asked {
    ask(&[(MOD, text)])
}

/// The names of `candidates`, in order.
fn names(candidates: &[Candidate]) -> Vec<&str> {
    candidates
        .iter()
        .map(|candidate| &*candidate.name)
        .collect()
}

/// The candidate named `name`.
fn named<'a>(completions: &'a Completions, name: &str) -> &'a Candidate {
    completions
        .candidates
        .iter()
        .find(|candidate| &*candidate.name == name)
        .unwrap_or_else(|| panic!("no `{name}` in {:?}", names(&completions.candidates)))
}

/// Whether `completions` offer `name`.
fn offers(completions: &Completions, name: &str) -> bool {
    completions
        .candidates
        .iter()
        .any(|candidate| &*candidate.name == name)
}

/// The text of the part of a name typed at the place.
fn typed(asked: &Asked, completions: &Completions) -> String {
    let text = asked.sources.file(asked.file).text();
    text[usize::from(completions.typed.range.start())..usize::from(completions.typed.range.end())]
        .to_owned()
}

// Names in an expression.

#[test]
fn names_visible_in_a_body_nearest_first() {
    let asked = one("base = 10
fn outer(a: Int): Int {
    let before = 1
    let x = { let inner = 2; inner }
    let y = be‸
    let after = 3
    x + y + after + before
}
fn later() { 1 }");
    let found = asked.completions();
    assert_eq!(found.place, Place::Name, "{}", asked.diagnostics());
    assert_eq!(typed(&asked, &found), "be");
    let list = names(&found.candidates);
    for name in [
        "before", "x", "a", "outer", "later", "base", "Int", "ToString",
    ] {
        assert!(list.contains(&name), "`{name}` in {list:?}");
    }
    for name in ["inner", "after", "y"] {
        assert!(!list.contains(&name), "`{name}` not in {list:?}");
    }
    // Nearest first.
    let position = |name: &str| list.iter().position(|found| *found == name).unwrap();
    assert!(position("before") < position("a"));
    assert!(position("a") < position("outer"));
    assert!(position("base") < position("ToString"));
    assert!(position("ToString") < position("Int"));
    assert_eq!(named(&found, "before").origin, Origin::Block);
    assert_eq!(named(&found, "a").origin, Origin::EnclosingBlock);
    assert_eq!(named(&found, "a").role, Some(Role::Parameter));
    assert_eq!(named(&found, "outer").origin, Origin::Directory);
    assert_eq!(named(&found, "ToString").origin, Origin::Prelude);
    assert_eq!(named(&found, "Int").origin, Origin::BuiltIn);
    assert_eq!(
        named(&found, "before").ty.as_ref().map(|ty| &*ty.widened),
        Some("Int")
    );
    assert!(named(&found, "outer").signature.is_some());
}

#[test]
fn a_binding_is_not_visible_in_its_own_value_and_shadows_after() {
    let asked = one("fn f(): Int {
    let x = 1
    let x = x‸
    x
}");
    let found = asked.completions();
    let x = named(&found, "x");
    let declared = asked.analysis.symbol(x.symbol.unwrap()).declared[0];
    let text = asked.sources.file(asked.file).text();
    // The first `x`, on the line before.
    assert_eq!(
        usize::from(declared.range.start()),
        text.find("x = 1").unwrap()
    );
    let asked = one("fn f(): Int {
    let x = 1
    let x = x + 1
    ‸
    x
}");
    let found = asked.completions();
    let x = named(&found, "x");
    let declared = asked.analysis.symbol(x.symbol.unwrap()).declared[0];
    let text = asked.sources.file(asked.file).text();
    assert_eq!(
        usize::from(declared.range.start()),
        text.find("x = x").unwrap()
    );
    assert_eq!(
        found
            .candidates
            .iter()
            .filter(|candidate| &*candidate.name == "x")
            .count(),
        1
    );
}

// Members after a dot.

#[test]
fn members_of_a_value_after_a_dot() {
    let asked = one("type Size = { width: Int; height: Int }
impl Size {
    fn area(): Int { this.width * this.height }
}
fn f(s: Size): Int {
    let n = s.‸
    n
}");
    let found = asked.completions();
    assert!(
        matches!(found.place, Place::Member { .. }),
        "{:?}\n{}",
        found.place,
        asked.diagnostics()
    );
    assert_eq!(typed(&asked, &found), "");
    assert_eq!(names(&found.candidates)[..2], ["width", "height"]);
    assert!(offers(&found, "area"));
    assert!(offers(&found, "debugString"));
    let width = named(&found, "width");
    assert_eq!(width.role, Some(Role::Field));
    assert_eq!(width.origin, Origin::Field);
    assert_eq!(width.ty.as_ref().map(|ty| &*ty.full), Some("Int"));
    let area = named(&found, "area");
    assert_eq!(area.role, Some(Role::Method));
    assert!(matches!(
        area.origin,
        Origin::Method {
            extension: false,
            ..
        }
    ));
    assert!(area.signature.is_some());
}
