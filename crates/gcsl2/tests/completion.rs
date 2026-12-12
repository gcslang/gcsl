//! What can be written at a place, for a tool's completion: see
//! `gcsl2::Analysis::completions`. Each place is marked `‸` in the text,
//! which is taken out before the module is analyzed.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use gcsl2::diagnostics::{Color, TextSize, render};
use gcsl2::{
    Analysis, Candidate, Completions, FileId, Jobs, MemoryHost, Options, Origin, Place, Role,
    Sequential, SourceMap, analyze_module,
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
    ask_with(files, &Sequential)
}

/// The module of `files` at `/proj`, analyzed with `jobs`, where one file
/// marks a place with [`HERE`].
fn ask_with(files: &[(&str, &str)], jobs: &dyn Jobs) -> Asked {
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
        jobs,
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

#[test]
fn a_kind_is_offered_at_a_statement_and_only_its_definitions_after_at() {
    let code = "defkind test<R>(_name: String, body: () -> R) -> R { body() }\ndefkind build<R>(_name: String, body: () -> R) -> R { body() }\ntest boots(port: Int) { port }\ntest dev.fast() { 1 }\nbuild kernel() { 2 }";
    let found = one(&format!("{code}\nte‸")).completions();
    assert_eq!(named(&found, "test").role, Some(Role::Kind));
    for suffix in ["", "bo", "dev.", "dev.f"] {
        let asked = one(&format!("{code}\nresult = test@{suffix}‸"));
        let found = asked.completions();
        assert_eq!(found.place, Place::Kinded, "{}", asked.diagnostics());
        assert_eq!(typed(&asked, &found), suffix);
        assert_eq!(names(&found.candidates), ["boots", "dev.fast"]);
        assert_eq!(
            named(&found, "boots").signature.as_ref().unwrap().params[0]
                .name
                .as_deref(),
            Some("port")
        );
    }
    let called = one(&format!("{code}\nresult = test@boots.‸")).completions();
    assert!(matches!(called.place, Place::Member { .. }));
    assert!(offers(&called, "debugString"));
}

#[test]
fn a_kinded_object_read_completes_the_objects_definitions() {
    for suffix in ["", "bo"] {
        let asked = one(&format!(
            "defkind test<R>(_name: String, body: () -> R) -> R {{ body() }}\ntest top() {{ 1 }}\nlet base = {{ test boots(port: Int) {{ port }} }}\nlet suite = {{ ...base; version = 1 }}\nresult = suite.test@{suffix}‸"
        ));
        let found = asked.completions();
        assert_eq!(found.place, Place::Kinded, "{}", asked.diagnostics());
        assert_eq!(names(&found.candidates), ["boots"]);
        let boots = named(&found, "boots");
        assert_eq!(boots.origin, Origin::Definition);
        assert!(boots.symbol.is_some());
        assert!(boots.signature.is_some());
    }
}

#[test]
fn a_kinded_import_or_directory_read_offers_only_its_public_definitions() {
    for text in [
        "import lib\nresult = lib.test@‸",
        "import test@bo‸ots from lib",
        "import test@boots from lib\nresult = test@‸",
    ] {
        let asked = ask(&[
            (MOD, text),
            (
                "/proj/lib/tool.gcsl",
                "defkind test<R>(_name: String, body: () -> R) -> R { body() }\ntest boots() { 1 }\nlet test hidden() { 0 }",
            ),
        ]);
        let found = asked.completions();
        assert_eq!(
            found.place,
            Place::Kinded,
            "{text}\n{}",
            asked.diagnostics()
        );
        assert_eq!(names(&found.candidates), ["boots"], "{text}");
    }
}

#[test]
fn enum_member_namespaces_stay_separate_in_completion() {
    let asked = one(
        "type Toolchain = enum { [String]: String }\ntype Toolchain::C = { cc: String }\ntype Toolchain::Go = { go: String }\ndefkind Toolchain<T: Toolchain>(name: String, _member: Type<T>, body: Thunk<Int>): String { \"{name}={body()}\" }\nToolchain::C gcc() { 1 }\nToolchain::Go stable() { 2 }\nresult = Toolchain::C@‸",
    );
    let found = asked.completions();
    assert_eq!(found.place, Place::Kinded, "{}", asked.diagnostics());
    assert_eq!(names(&found.candidates), ["gcc"]);
}

#[test]
fn only_properties_are_offered_after_the_open_bracket() {
    for marker in ["#[‸", "#[ti‸] fn run() { 1 }"] {
        let asked = one(&format!(
            "property timeout(seconds: Int)\nlimit = 30\n{marker}"
        ));
        let found = asked.completions();
        assert_eq!(found.place, Place::Property, "{}", asked.diagnostics());
        assert_eq!(names(&found.candidates), ["timeout"]);
    }
    for marker in [
        "#[lib.‸",
        "#[ lib.‸",
        "#[lib.t‸ag] fn run() { 1 }",
        "#[ # comment\n lib.t‸ag] fn run() { 1 }",
    ] {
        let asked = ask(&[
            (MOD, &format!("import lib\n{marker}")),
            (
                "/proj/lib/tag.gcsl",
                "property tag()\nlet property hidden()\nlimit = 30",
            ),
        ]);
        let found = asked.completions();
        assert_eq!(found.place, Place::Property, "{}", asked.diagnostics());
        assert_eq!(names(&found.candidates), ["tag"]);
    }
}

#[test]
fn a_property_offers_its_unfilled_parameters_like_a_call() {
    for args in ["‸", "se‸", "se‸conds = 5"] {
        let asked = one(&format!(
            "property timeout(seconds: Int)\n#[timeout({args})] fn main() {{ 1 }}"
        ));
        let found = asked.completions();
        assert!(
            matches!(found.place, Place::Argument { .. }),
            "{:?}\n{}",
            found.place,
            asked.diagnostics()
        );
        assert_eq!(named(&found, "seconds").origin, Origin::Parameter);
    }
    let asked = one("property timeout(seconds: Int)\n#[timeout(‸");
    let found = asked.completions();
    assert_eq!(named(&found, "seconds").origin, Origin::Parameter);
}

#[test]
fn abort_and_throw_are_offered_in_expressions() {
    let found = one("let value = ab‸").completions();
    for keyword in ["abort", "throw"] {
        assert_eq!(named(&found, keyword).origin, Origin::Keyword);
        assert!(!offers(&one("let value: Ab‸ = 1").completions(), keyword));
    }
}

#[test]
fn an_extern_provider_can_be_completed_inside_its_quotes() {
    for text in [
        r#"extern "‸" fn fix(): Int"#,
        r#"extern "bu‸" type T"#,
        r#"extern "bu‸"#,
    ] {
        let asked = one(text);
        let found = asked.completions();
        assert_eq!(
            found.place,
            Place::ExternProvider,
            "{}",
            asked.diagnostics()
        );
        assert_eq!(names(&found.candidates), ["builtin", "host"]);
        assert_eq!(
            typed(&asked, &found),
            if text.contains("bu") { "bu" } else { "" }
        );
    }
}

#[test]
fn an_abort_has_the_type_never_in_analysis() {
    let asked = one(r#"fn stop() { abo‸rt "stop" }"#);
    let (_, ty) = asked
        .analysis
        .type_at_offset(asked.file, asked.offset)
        .expect("the abort has a recorded type");
    assert_eq!(ty.full.as_ref(), "Never");
}

/// A member of a trait with type parameters is offered with the type its
/// use gives it: through a bound, `T: Source<Int>`, `first` gives an `Int`.
#[test]
fn a_member_of_a_trait_with_type_parameters_has_its_arguments() {
    let asked = one("type Source<Item> = trait {
    fn first(): Item
    fn both(): [Item, Item] { [this.first(), this.first()] }
}
fn f<T: Source<Int>>(s: T): Int {
    let n = s.‸
    1
}");
    let found = asked.completions();
    let first = named(&found, "first");
    assert_eq!(first.ty.as_ref().map(|ty| &*ty.full), Some("(): Int"));
    let both = named(&found, "both");
    assert_eq!(both.ty.as_ref().map(|ty| &*ty.full), Some("(): [Int, Int]"));
}

/// The members of the language's behavior traits are offered with their
/// arguments: through `T: Iterable<Int>`, `iterate` gives an
/// `Iterator<Int>`; and a built-in type offers the methods of the traits it
/// implements.
#[test]
fn members_of_the_behavior_traits_are_offered() {
    let generic = one("fn f<T: Iterable<Int>>(xs: T): Int {
    let n = xs.‸
    1
}")
    .completions();
    assert_eq!(
        named(&generic, "iterate").ty.as_ref().map(|ty| &*ty.full),
        Some("(): Iterator<Int>")
    );
    let numbers = one("value = 3.‸").completions();
    for name in ["add", "compare", "multiply", "negate"] {
        assert!(offers(&numbers, name), "{name}");
    }
    let ranges = one("value = (1..3).‸").completions();
    for name in ["contains", "next", "iterate", "hasStart", "hasEnd"] {
        assert!(offers(&ranges, name), "{name}");
    }
}

/// The methods of the prelude's files that a program loads only by need,
/// `iterable.gcsl` and `objects.gcsl`, are offered after a dot though the
/// program names none of them: a tool loads the whole prelude.
#[test]
fn the_methods_of_files_loaded_by_need_are_offered() {
    let objects = one("value = { a = 1 }.‸").completions();
    for name in ["has", "keys", "pick", "mergeDeep"] {
        assert!(offers(&objects, name), "{name}");
    }
    let lists = one("value = [3, 1].‸").completions();
    for name in ["reverse", "sort", "unique", "sum"] {
        assert!(offers(&lists, name), "{name}");
    }
}

/// The text of the part of a name typed at the place.
fn typed(asked: &Asked, completions: &Completions) -> String {
    let text = asked.sources.file(asked.file).text();
    text[usize::from(completions.typed.range.start())..usize::from(completions.typed.range.end())]
        .to_owned()
}

// Names in an expression.

/// `this` is offered where it can be written, in a definition called on
/// an object, with the object's type: a method of an `impl`, a definition
/// in an object block, as one at the top level of a directory's file is,
/// whose type is known once `this` is used, and a lambda in either. A
/// definition that is not called on one has none, even inside one that
/// is.
#[test]
fn this_is_offered_in_a_definition_called_on_an_object() {
    let method = "type Square = { side: Int }
impl Square {
    fn area(): Int { ‸ }
}";
    let found = one(method).completions();
    let this = named(&found, "this");
    assert_eq!(this.role, Some(Role::Parameter));
    assert_eq!(this.ty.as_ref().map(|ty| &*ty.full), Some("This"));
    assert!(this.symbol.is_some());
    let object = one("box = { size = 2; fn double(): Int { [1].map((x) => x * ‸) } }");
    let found = object.completions();
    assert_eq!(
        named(&found, "this").ty.as_ref().map(|ty| &*ty.full),
        Some("{ size: Int }"),
        "{}",
        object.diagnostics()
    );
    // A directory's object, of the fields made before the definition, has
    // its type once `this` is used, which checks the definition in place.
    let directory = one("fn top(): Int { ‸ }");
    assert_eq!(
        named(&directory.completions(), "this")
            .ty
            .as_ref()
            .map(|ty| &*ty.full),
        None
    );
    let directory = one("x = 1\nfn top(): Int { this.‸ }");
    assert_eq!(
        named(&directory.completions(), "x")
            .ty
            .as_ref()
            .map(|ty| &*ty.full),
        Some("Int"),
        "{}",
        directory.diagnostics()
    );
    for (text, why) in [
        (
            "type Square = { side: Int }
impl Square {
    static fn unit(): Square { ‸ }
}",
            "a `static fn`",
        ),
        (
            "fn outer(): Int {
    fn inner(): Int { ‸ }
    1
}",
            "a definition in a definition's body",
        ),
        (
            "type Square = { side: Int }
impl Square {
    fn area(): Int {
        fn helper(): Int { ‸ }
        1
    }
}",
            "a definition in a method's body",
        ),
    ] {
        let found = one(text).completions();
        assert!(!offers(&found, "this"), "`this` is offered in {why}");
    }
}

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
fn shadowing_is_resolved_before_filtering_by_role() {
    let typed = one("type Shape = { x: Int }
fn f(Shape: Int) { let v: Sha‸pe = Shape; v }");
    let found = typed.completions();
    assert_eq!(found.place, Place::TypeName, "{}", typed.diagnostics());
    assert!(!offers(&found, "Shape"));
    assert!(offers(&found, "Int"));

    let property = one("property tag()
property flag()
fn f(tag: Int) { #[ta‸g] fn nested() { tag }; nested() }");
    let found = property.completions();
    assert_eq!(found.place, Place::Property, "{}", property.diagnostics());
    assert_eq!(names(&found.candidates), ["flag"]);
}

#[test]
fn filtering_visible_names_runs_after_shadowing_and_before_collecting_details() {
    let asked = one("fn outer(x: Int): Int { x }
fn inner(outer: String, `throw`: String) { ou‸ter }");
    let parse = gcsl2_syntax::parse(asked.file, asked.sources.file(asked.file).text());
    let all = asked.completions();
    let mut seen = Vec::new();
    let kept = asked.analysis.completions_filtering_names(
        &parse,
        asked.file,
        asked.offset,
        |range, name| {
            assert_eq!(range, all.typed.range);
            seen.push(name.to_owned());
            name == "outer"
        },
    );
    assert_eq!(seen.iter().filter(|name| *name == "outer").count(), 1);
    assert_eq!(names(&kept.candidates), ["outer", "abort"]);
    assert_eq!(named(&kept, "outer"), named(&all, "outer"));
    assert_eq!(named(&kept, "outer").role, Some(Role::Parameter));
}

#[test]
fn a_shadowed_binding_yields_its_place_in_the_list_to_the_later_declaration() {
    let asked = one("fn f() {
    let x = 1
    let y = x
    let x = x + 1
    let z = x
    let y = y + 1
    let result = x‸
    let z = 3
    result
}");
    let found = asked.completions();
    let local: Vec<_> = found
        .candidates
        .iter()
        .filter(|candidate| candidate.origin == Origin::Block)
        .map(|candidate| candidate.name.as_ref())
        .collect();
    assert_eq!(local, ["x", "z", "y"]);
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

#[test]
fn scopes_of_loops_lambdas_catches_and_definitions() {
    let text = "fn f(xs: List<Int>): Int {
    let total = for x in xs if x > PLACE_A { x }
    let g = (y: Int) => y + PLACE_B
    let n = try g(1) catch err { else => PLACE_C }
    helper(n) + total.length()
}
fn helper(k: Int): Int { k }";
    let at = |mark: &str, names: &[&str], not: &[&str]| {
        let text = text
            .replace(mark, "‸")
            .replace("PLACE_A", "1")
            .replace("PLACE_B", "1")
            .replace("PLACE_C", "1");
        let asked = one(&text);
        let found = asked.completions();
        for name in names {
            assert!(offers(&found, name), "`{name}` at {mark}");
        }
        for name in not {
            assert!(!offers(&found, name), "no `{name}` at {mark}");
        }
    };
    // A `for`'s name in its filter; a lambda's parameter in its body; a
    // `catch`'s name in its arms; a definition before it is declared.
    at("PLACE_A", &["x", "xs", "helper"], &["total", "y", "err"]);
    at("PLACE_B", &["y", "total", "x"][..2], &["g", "err"]);
    at("PLACE_C", &["err", "g", "total"], &["n", "y"]);
}

#[test]
fn what_a_file_sees_of_its_directory_and_those_above() {
    let files = [
        (MOD, "top = 1\nlet topPrivate = 2"),
        (
            "/proj/lib/a.gcsl",
            "shared = 1\nlet own = 2\nfn helper(): Int { 3 }",
        ),
        (
            "/proj/lib/b.gcsl",
            "import ext\nlet mine = 1\nx = ‸\nbelow = 2",
        ),
        ("/proj/ext/e.gcsl", "fn tool(): Int { 1 }"),
        ("/proj/lib/sub/c.gcsl", "deep = 1"),
    ];
    let found = ask(&files).completions();
    let list = names(&found.candidates);
    for name in ["mine", "shared", "helper", "top", "ext"] {
        assert!(list.contains(&name), "`{name}` in {list:?}");
    }
    // Another file's private names, a name declared below in this file,
    // the top's private names, and a submodule's names are not seen.
    for name in ["own", "below", "topPrivate", "deep", "tool", "x"] {
        assert!(!list.contains(&name), "no `{name}` in {list:?}");
    }
    assert_eq!(named(&found, "mine").origin, Origin::Directory);
    assert_eq!(named(&found, "shared").origin, Origin::Directory);
    assert_eq!(named(&found, "top").origin, Origin::DirectoryAbove);
    assert_eq!(named(&found, "ext").origin, Origin::Imported);
    let position = |name: &str| list.iter().position(|found| *found == name).unwrap();
    assert!(position("mine") < position("shared"));
    assert!(position("shared") < position("top"));
}

#[test]
fn a_spread_adds_no_name_and_a_field_is_a_name() {
    let asked = one("base = { a = 1; b = 2 }
copy = {
    ...base
    c = 3
    d = ‸
}");
    let found = asked.completions();
    assert!(offers(&found, "c"));
    assert!(offers(&found, "base"));
    assert!(!offers(&found, "a"));
    assert!(!offers(&found, "b"));
    assert!(!offers(&found, "d"));
}

/// Declarations the places in [`every_kind_amid_unfinished_code`] use.
const DECLARED: &str = "type Size = { width: Int; height: Int }
type Shape = enum
type Shape::Square = { side: Int }
impl Size {
    static fn unit(): Size { { width = 1; height = 1 } }
}
fn area(s: Size, scale: Int = 1): Int { s.width * s.height * scale }
fn parse(text: String): Int {
    if text == \"\" { throw Error::Empty{ reason = \"empty\" } }
    1
}";

#[test]
fn every_kind_amid_unfinished_code() {
    // Each place, at the end of a line in the middle of the file, with
    // what kind it is and a candidate it gives.
    /// A place, what kind it must be, and a candidate it must give.
    type Expected = (&'static str, fn(&Place) -> bool, &'static str);
    let places: [Expected; 9] = [
        (
            "fn f(s: Size): Int {\n    let n = s.‸\n    n\n}",
            |place| matches!(place, Place::Member { .. }),
            "width",
        ),
        (
            "fn f(s: Size): Int {\n    let n = s.width\n    n + ‸\n}",
            |place| *place == Place::Name,
            "n",
        ),
        (
            "fn f(s: Size): Int {\n    area(s, ‸\n}",
            |place| matches!(place, Place::Argument { .. }),
            "scale",
        ),
        (
            "fn f(): Int {\n    area({ width = 1\n        ‸\n    })\n}",
            |place| matches!(place, Place::Field { .. }),
            "height",
        ),
        (
            "fn f(): Shape {\n    Shape::‸\n}",
            |place| matches!(place, Place::EnumMember { .. }),
            "Square",
        ),
        (
            "fn f(): Size {\n    Size.‸\n}",
            |place| matches!(place, Place::TypeMember { .. }),
            "unit",
        ),
        (
            "fn f(x: Si‸): Int { 1 }",
            |place| *place == Place::TypeName,
            "Size",
        ),
        (
            "fn f(b: Bool): Int {\n    match b {\n        true => 1\n        ‸\n    }\n}",
            |place| matches!(place, Place::MatchArm { .. }),
            "false",
        ),
        (
            "fn f(): Int {\n    try parse(\"1\") catch err {\n        ‸\n    }\n}",
            |place| matches!(place, Place::CatchArm { .. }),
            "Error::Empty",
        ),
    ];
    // What else is unfinished in the file, before and after the place.
    let around = [
        ("", ""),
        (
            "let before = (1 +\n",
            "\nfn after(): Int {\n    let y = after.\n",
        ),
        ("fn early(): Int { area(\n", "\nlater = { width = \n"),
    ];
    for (place, is, candidate) in places {
        for (before, after) in around {
            let text = format!("{DECLARED}\n{before}{place}{after}");
            let asked = one(&text);
            let found = asked.completions();
            assert!(is(&found.place), "{:?} in\n{text}", found.place);
            assert!(
                offers(&found, candidate),
                "`{candidate}` in {:?} in\n{text}",
                names(&found.candidates)
            );
        }
    }
}

/// Jobs on four threads, counting how many ran.
struct Threads(AtomicUsize);

impl Jobs for Threads {
    fn run(&self, count: usize, job: &(dyn Fn(usize) + Sync)) {
        self.0.fetch_add(count, Ordering::Relaxed);
        let next = AtomicUsize::new(0);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= count {
                            break;
                        }
                        job(index);
                    }
                });
            }
        });
    }
}

#[test]
fn two_threads_analyzing_give_the_same_completions() {
    let text = format!(
        "{DECLARED}
fn f(s: Size, b: Bool): Int {{
    let n = s.width
    let m = match b {{ true => 1; false => 2 }}
    let k = try parse(\"1\") catch err {{ else => 0 }}
    area({{ width = 1; height = 2 }}) + n + m + k + ‸
}}
fn g(): Int {{ area(Size.unit(), scale = 2) }}"
    );
    let files = [(MOD, text.as_str())];
    let shown = |asked: &Asked| format!("{:?}\n{:?}", asked.analysis, asked.completions());
    let expected = shown(&ask(&files));
    for _ in 0..5 {
        let threads = Threads(AtomicUsize::new(0));
        let (first, second) = thread::scope(|scope| {
            let analyze = || scope.spawn(|| shown(&ask_with(&files, &threads)));
            let first = analyze();
            let second = analyze();
            (first.join().unwrap(), second.join().unwrap())
        });
        assert!(threads.0.load(Ordering::Relaxed) > 0, "jobs ran on threads");
        assert_eq!(first, expected);
        assert_eq!(second, expected);
    }
}

// Members after a dot.

#[test]
fn members_of_a_narrowed_value_and_after_a_question_dot() {
    let asked = one(
        "fn f(s: { kind: \"git\"; url: String } | { kind: \"tar\"; path: String }): String {
    if s.kind == \"git\" { s.‸ } else { \"\" }
}",
    );
    let found = asked.completions();
    assert!(offers(&found, "url"), "{:?}", names(&found.candidates));
    assert!(!offers(&found, "path"));
    assert_eq!(
        named(&found, "kind").ty.as_ref().map(|ty| &*ty.full),
        Some("\"git\"")
    );
    let asked = one("type Size = { width: Int }
fn f(s: Size?): Int? {
    s?.wi‸
}");
    let found = asked.completions();
    assert!(matches!(found.place, Place::Member { .. }));
    assert_eq!(typed(&asked, &found), "wi");
    assert!(offers(&found, "width"));
}

#[test]
fn members_of_an_imported_directory() {
    let files = [
        (MOD, "base = 1"),
        (
            "/proj/lib/maths.gcsl",
            "fn double(x: Int): Int { x * 2 }\nlet hidden = 1\nunit = 1",
        ),
        (
            "/proj/app/main.gcsl",
            "import lib\nvalue = lib.‸\nother = 1",
        ),
    ];
    let found = ask(&files).completions();
    assert!(
        matches!(found.place, Place::Member { .. }),
        "{:?}",
        found.place
    );
    let list = names(&found.candidates);
    assert!(
        list.contains(&"double") && list.contains(&"unit"),
        "{list:?}"
    );
    assert!(!list.contains(&"hidden"));
    assert_eq!(named(&found, "double").origin, Origin::Shared);
}

#[test]
fn qualified_type_completion_follows_the_directory_chain() {
    let complete = |ty: &str| {
        let text = format!(
            "import api\nimport outer as lib\nimport wrong as util\ntype Shape = enum\ntype Shape::Here = Int\nfn use(x: {ty}) {{ x }}"
        );
        ask(&[
            (MOD, ""),
            ("/proj/outer/dir.gcsl", "export api as child"),
            (
                "/proj/api/dir.gcsl",
                "export util\nexport util as `under space`\ntype Build = Int",
            ),
            (
                "/proj/util/dir.gcsl",
                "type Pair<T> = { value: T }\nsize = 3\ntype Shape = enum\ntype Shape::Circle = Int",
            ),
            ("/proj/wrong/dir.gcsl", "type Mismatch = Bool"),
            ("/proj/app/main.gcsl", &text),
        ])
        .completions()
    };
    let found = complete("api.‸");
    assert!(offers(&found, "Build"));
    for ty in [
        "api.util.‸",
        "api.util.P‸air<Int>",
        "api.`under space`.‸",
        "lib.child.util.‸",
    ] {
        let found = complete(ty);
        assert_eq!(found.place, Place::TypeName, "{ty}");
        assert!(offers(&found, "Pair"), "{ty}");
        assert!(
            !offers(&found, "size") && !offers(&found, "Mismatch"),
            "{ty}"
        );
    }
    let found = complete("api.util.Shape::‸");
    assert_eq!(names(&found.candidates), ["Circle"]);
    assert!(complete("missing.util.‸X").candidates.is_empty());
}

#[test]
fn nothing_after_a_dot_on_a_value_whose_type_is_not_known() {
    let asked = one("x = nowhere.‸\ny = 1");
    let found = asked.completions();
    assert_eq!(found.place, Place::Nothing);
    assert!(found.candidates.is_empty());
}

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

// Arguments of a call.

#[test]
fn string_arguments_come_from_the_parameter_type_even_in_open_unions() {
    for call in [
        "compile(1, ‸)",
        "compile(1, \"‸\")",
        "compile(1, \"re‸\")",
        "compile(1, \"re‸",
        "compile(1, mode = ‸)",
        "compile(1, mode = \"‸\")",
        "compile(mode = \"re‸\", jobs = 1)",
    ] {
        let asked = one(&format!(
            "type Mode = \"debug\" | \"release\" | String | \"debug\"\nfn compile(jobs: Int, mode: Mode) {{ mode }}\nresult = {call}"
        ));
        let found = asked.completions();
        let literals: Vec<_> = found
            .candidates
            .iter()
            .filter(|c| matches!(c.origin, Origin::StringArgument { .. }))
            .map(|c| &*c.name)
            .collect();
        assert_eq!(
            literals,
            ["\"debug\"", "\"release\""],
            "{call} {}",
            asked.diagnostics()
        );
        if typed(&asked, &found).starts_with('"') {
            assert_eq!(found.candidates.len(), 2);
        }
    }
}

#[test]
fn string_choices_keep_the_first_spelling_through_shared_aliases() {
    let mut source = String::from(
        "type Flavor<T> = \"strict\" | T | String\n\
         type Left0 = Flavor<\"red\"> | Flavor<\"blue\">\n\
         type Right0 = Flavor<\"red\"> | Flavor<\"green\">\n",
    );
    for i in 1..=14 {
        let prev = i - 1;
        source.push_str(&format!(
            "type Left{i} = Left{prev} | Right{prev}\ntype Right{i} = Right{prev} | Left{prev}\n"
        ));
    }
    source.push_str("fn compile(mode: Left14): Int { 1 }\nresult = compile(\"‸red\")");
    let asked = one(&source);
    let found = asked.completions();
    let literals: Vec<_> = found.candidates.iter().map(|c| &*c.name).collect();
    assert_eq!(literals, ["\"strict\"", "\"red\"", "\"blue\"", "\"green\""]);
}

#[test]
fn accepting_a_string_choice_replaces_the_existing_argument() {
    for (arg, expected) in [
        ("‸\"old\"", "\"test\""),
        ("x = ‸\"old\"", "x = \"test\""),
        ("te‸mp", "\"test\""),
        ("x = te‸mp", "x = \"test\""),
    ] {
        let source = "fn mode(x: \"test\" | String) { x }\nvalue = mode";
        let asked = one(&format!("{source}({arg})"));
        let found = asked.completions();
        let choice = named(&found, "\"test\"");
        let Origin::StringArgument { replace } = choice.origin else {
            panic!("missing edit for {arg}")
        };
        let mut edited = asked.sources.file(asked.file).text().to_string();
        edited.replace_range(std::ops::Range::<usize>::from(replace.range), &choice.name);
        assert_eq!(edited, format!("{source}({expected})"), "{arg}");
    }
}

#[test]
fn string_suggestions_only_apply_to_a_direct_argument() {
    let source = "fn mode(x: \"test\" | String) { x }\n";
    for call in [
        "mode(\"{1}‸\")",
        "mode(‸\"{1}\")",
        "mode(‸\"value\" + \"rest\")",
        "mode(r\"‸\")",
        "mode(\"x\" + \"‸\")",
        "mode({ let ignored = \"‸\"; \"test\" })",
        "mode(\"a\n‸b\")",
        "mode(# ‸\n)",
        "mode(\"text\"‸)",
    ] {
        let found = one(&format!("{source}value = {call}")).completions();
        assert!(!offers(&found, "\"test\""), "{call}");
    }
    let found = one("fn echo<T>(x: T): T { x }\nvalue = echo(\"my‸input\")").completions();
    assert!(found.candidates.is_empty());
}

#[test]
fn parameters_not_given_yet_and_names_inside_a_call() {
    let asked = one(
        "fn area(width: Int, height: Int, scale: Int = 1): Int { width * height * scale }
fn f(): Int {
    let w = 2
    let a = area(w, ‸)
    a
}",
    );
    let found = asked.completions();
    assert!(
        matches!(found.place, Place::Argument { .. }),
        "{:?}",
        found.place
    );
    let list = names(&found.candidates);
    assert_eq!(list[..2], ["height", "scale"], "{list:?}");
    assert_eq!(named(&found, "height").origin, Origin::Parameter);
    assert!(offers(&found, "w"));
    assert!(!offers(&found, "width"));
    // A parameter's name being written gives only parameters.
    let asked = one(
        "fn area(width: Int, height: Int, scale: Int = 1): Int { width * height * scale }
x = area(1, 2, sc‸ = 2)",
    );
    let found = asked.completions();
    assert!(matches!(found.place, Place::Argument { .. }));
    assert_eq!(names(&found.candidates), ["scale"]);
}

#[test]
fn parameters_in_an_unfinished_call() {
    let asked = one(
        "fn area(width: Int, height: Int, scale: Int = 1): Int { width * height * scale }
fn f(): Int {
    let w = 2
    let a = area(w, ‸
    a
}
fn g(): Int { 1 }",
    );
    let found = asked.completions();
    assert!(
        matches!(found.place, Place::Argument { .. }),
        "{:?}",
        found.place
    );
    assert!(offers(&found, "height"));
    assert!(offers(&found, "w"));
}

#[test]
fn a_first_default_is_filled_by_an_argument_given_by_position() {
    let asked = one("fn f(first: Int = 2, next: Int = 3): Int { first + next }\nvalue = f(1, ‸)");
    let found = asked.completions();
    assert!(matches!(found.place, Place::Argument { .. }));
    assert!(!offers(&found, "first"));
    assert_eq!(named(&found, "next").origin, Origin::Parameter);
}

// Fields of a block that has to fit a type.

#[test]
fn nested_block_completions_follow_the_written_name_through_parentheses() {
    let fields = (0..64)
        .map(|i| format!("item{i}: {{ value{i}: Int; note{i}: String }}"))
        .collect::<Vec<_>>()
        .join("; ");
    let asked = one(&format!(
        "type Package = {{ {fields} }}
         package: Package = {{
             item63 = {{ value63 = 1; note63 = \"ok\" }}
             item2 = (({{ value2 = 2; ‸ }}))
             item1 = {{ value1 = 3 }}
         }}"
    ));
    let found = asked.completions();
    let fields: Vec<_> = found
        .candidates
        .iter()
        .filter(|candidate| candidate.origin == Origin::ExpectedField)
        .map(|candidate| &*candidate.name)
        .collect();
    assert_eq!(fields, ["note2"]);
}

#[test]
fn fields_a_block_given_a_type_has_not_written() {
    let source = "type Size = { width: Int; height: Int; depth: Int }
fn volume(s: Size): Int { s.width * s.height * s.depth }
let given: Size = { width = 1; ‸ }";
    let asked = one(&format!("{source}\nn = volume(given)"));
    let found = asked.completions();
    assert!(
        matches!(found.place, Place::Field { .. }),
        "{:?}",
        found.place
    );
    let list = names(&found.candidates);
    assert_eq!(list[..2], ["height", "depth"], "{list:?}");
    assert_eq!(named(&found, "height").origin, Origin::ExpectedField);
    assert_eq!(
        named(&found, "height").ty.as_ref().map(|ty| &*ty.full),
        Some("Int")
    );
    // As an argument, and in `Type{ … }`, unfinished.
    for text in [
        "type Size = { width: Int; height: Int }
fn area(s: Size): Int { s.width * s.height }
fn f(): Int {
    area({ width = 2
        ‸
    })
}",
        "type Size = { width: Int; height: Int }
fn f(): Size {
    Size{ height = 1; ‸
}
fn g(): Int { 1 }",
    ] {
        let asked = one(text);
        let found = asked.completions();
        assert!(
            matches!(found.place, Place::Field { .. }),
            "{:?} in {text}",
            found.place
        );
        let fields: Vec<&str> = found
            .candidates
            .iter()
            .filter(|candidate| candidate.origin == Origin::ExpectedField)
            .map(|candidate| &*candidate.name)
            .collect();
        assert_eq!(fields.len(), 1, "{fields:?}");
    }
}

// Members of an enum.

#[test]
fn members_of_an_enum_after_its_name() {
    let asked = one("type Shape = enum
type Shape::Square = { side: Int }
type Shape::Rect = { width: Int; height: Int }
fn f(): Shape {
    Shape::‸
}");
    let found = asked.completions();
    assert!(
        matches!(found.place, Place::EnumMember { .. }),
        "{:?}",
        found.place
    );
    assert_eq!(names(&found.candidates), ["Square", "Rect"]);
    assert_eq!(named(&found, "Square").role, Some(Role::EnumMember));
    // Unfinished, with a line after it.
    let asked = one("type Shape = enum
type Shape::Square = { side: Int }
x = Shape::Sq‸
y = 1");
    let found = asked.completions();
    assert!(matches!(found.place, Place::EnumMember { .. }));
    assert_eq!(typed(&asked, &found), "Sq");
    assert!(offers(&found, "Square"));
}

// What a type allows.

#[test]
fn a_static_value_is_offered_on_its_type() {
    let asked = one(
        "type Scale = distinct Int\nimpl Scale {\n    # A fixed multiplier.\n    static factor = 3\n}\nvalue = Scale.‸",
    );
    let completions = asked.completions();
    let factor = named(&completions, "factor");
    assert_eq!(factor.role, Some(Role::StaticValue));
    assert_eq!(factor.documentation.as_deref(), Some("A fixed multiplier."));
    assert_eq!(
        factor.ty.as_ref().map(|ty| ty.widened.as_ref()),
        Some("Int")
    );
    assert!(offers(&one("value = Float.‸").completions(), "pi"));
    assert!(!offers(&one("value = 1.0.‸").completions(), "pi"));
}

#[test]
fn bundled_methods_offer_signatures_and_documentation_without_a_call() {
    let strings = one(r#"value = "text".‸"#).completions();
    for name in [
        "len",
        "isEmpty",
        "isBlank",
        "contains",
        "startsWith",
        "endsWith",
        "indexOf",
        "lastIndexOf",
        "isWhitespace",
        "isAlphabetic",
        "isNumeric",
        "isAscii",
        "removePrefix",
        "removeSuffix",
        "replace",
        "upper",
        "lower",
        "repeat",
        "padStart",
        "padEnd",
        "indent",
        "reverse",
        "split",
        "lines",
        "codePoints",
        "compare",
    ] {
        let method = named(&strings, name);
        assert_eq!(method.role, Some(Role::Method), "{name}");
        assert!(method.signature.is_some(), "{name}");
        assert!(method.documentation.is_some(), "{name}");
    }
    let replace = named(&strings, "replace").signature.as_ref().unwrap();
    assert_eq!(&*replace.result.full, "String");
    assert_eq!(replace.params[2].name.as_deref(), Some("limit"));
    assert_eq!(replace.params[2].default.as_deref(), Some("none"));
    assert_eq!(
        &*replace.throws.as_ref().unwrap().errors,
        "Error::InvalidArgument"
    );
    let split = named(&strings, "split").signature.as_ref().unwrap();
    assert_eq!(&*split.result.full, "List<String>");
    assert_eq!(split.params[0].name.as_deref(), Some("separator"));
    assert_eq!(split.params[0].default.as_deref(), Some("none"));
    assert_eq!(split.params[1].name.as_deref(), Some("limit"));
    assert_eq!(split.params[1].default.as_deref(), Some("none"));
    assert_eq!(
        &*split.throws.as_ref().unwrap().errors,
        "Error::InvalidArgument"
    );

    let bytes = one("fn f(x: Bytes) { x.‸ }").completions();
    let base64 = named(&bytes, "base64").signature.as_ref().unwrap();
    assert_eq!(&*base64.result.full, "String");
    assert_eq!(base64.params.len(), 1);
    assert_eq!(base64.params[0].name.as_deref(), Some("urlSafe"));
    assert_eq!(&*base64.params[0].ty.full, "Bool");
    assert_eq!(base64.params[0].default.as_deref(), Some("false"));

    let ints = one("value = (10).‸").completions();
    let floats = one("value = 10.0.‸").completions();
    for numbers in [&ints, &floats] {
        for name in [
            "abs", "sign", "min", "max", "clamp", "toFloat", "sqrt", "exp", "ln", "log", "sin",
            "cos", "tan", "asin", "acos", "atan", "atan2", "compare",
        ] {
            let method = named(numbers, name);
            assert!(method.signature.is_some(), "{name}");
            assert!(method.documentation.is_some(), "{name}");
        }
    }
    for (numbers, methods) in [
        (
            &ints,
            [
                "isEven",
                "isOdd",
                "bitAnd",
                "bitOr",
                "bitXor",
                "shiftLeft",
                "shiftRight",
            ]
            .as_slice(),
        ),
        (
            &floats,
            ["floor", "ceil", "round", "truncate", "roundTo", "isWhole"].as_slice(),
        ),
    ] {
        for name in methods {
            let method = named(numbers, name);
            assert!(method.signature.is_some(), "{name}");
            assert!(method.documentation.is_some(), "{name}");
        }
    }
    assert_eq!(
        &*named(&ints, "min").signature.as_ref().unwrap().result.full,
        "Int"
    );
    assert_eq!(
        &*named(&floats, "min")
            .signature
            .as_ref()
            .unwrap()
            .result
            .full,
        "Float"
    );

    for (source, name, result) in [
        ("value = String.‸", "fromCodePoints", "String"),
        ("value = Int.‸", "parse", "Int"),
        ("value = Float.‸", "parse", "Float"),
    ] {
        let completions = one(source).completions();
        let method = named(&completions, name);
        assert_eq!(method.role, Some(Role::StaticFunction));
        assert_eq!(&*method.signature.as_ref().unwrap().result.full, result);
        assert!(method.documentation.is_some(), "{name}");
    }
}

#[test]
fn iterable_methods_offer_signatures_and_documentation() {
    for source in ["value = [1, 2].‸", "value = (1..3).‸", r#"value = "ab".‸"#] {
        let methods = one(source).completions();
        for name in [
            "toList",
            "map",
            "filter",
            "flatMap",
            "take",
            "skip",
            "takeWhile",
            "skipWhile",
            "zip",
            "enumerate",
            "chunk",
            "windows",
            "unique",
            "concat",
            "len",
            "isEmpty",
            "contains",
            "isAny",
            "isAll",
            "count",
            "first",
            "last",
            "get",
            "findIndex",
            "indexOf",
            "min",
            "max",
            "reduce",
            "fold",
            "join",
            "sort",
            "reverse",
            "partition",
            "each",
        ] {
            let method = named(&methods, name);
            assert_eq!(method.role, Some(Role::Method), "{source} {name}");
            assert!(method.signature.is_some(), "{source} {name}");
            // A list's own `len()`, written before these methods, has none.
            if !(name == "len" && source.contains('[')) {
                assert!(method.documentation.is_some(), "{source} {name}");
            }
        }
    }
    // Numbers only.
    for source in ["value = [1, 2.5].‸", "value = (1..3).‸"] {
        let methods = one(source).completions();
        for name in ["sum", "product"] {
            assert!(
                named(&methods, name).documentation.is_some(),
                "{source} {name}"
            );
        }
    }
    assert!(!offers(&one(r#"value = "ab".‸"#).completions(), "sum"));
    let lists = one("value = [[1], [2]].‸").completions();
    for name in ["flatten", "repeat", "without", "compare"] {
        let method = named(&lists, name);
        assert!(method.signature.is_some(), "{name}");
        assert!(method.documentation.is_some(), "{name}");
    }
    let take_while = named(&lists, "takeWhile").signature.as_ref().unwrap();
    assert_eq!(&*take_while.result.full, "List<[1] | [2]>");
    let first = named(&lists, "first").signature.as_ref().unwrap();
    assert_eq!(first.params[0].name.as_deref(), Some("test"));
    assert_eq!(first.params[0].default.as_deref(), Some("none"));
    let repeat = named(&lists, "repeat").signature.as_ref().unwrap();
    assert_eq!(
        &*repeat.throws.as_ref().unwrap().errors,
        "Error::InvalidArgument"
    );
}

#[test]
fn bundled_methods_specialize_separately_for_each_completion_receiver() {
    let text = "fn ints(xs: List<Int>) { xs.‸first() }
fn strings(ys: List<String>) { ys.first() }
fn flags(zs: List<Bool>) { zs.first() }";
    let clean = text.replace(HERE, "");
    let threads = Threads(AtomicUsize::new(0));
    for jobs in [&Sequential as &dyn Jobs, &threads] {
        let mut asked = ask_with(&[(MOD, text)], jobs);
        for (receiver, element) in [("xs.", "Int"), ("ys.", "String"), ("zs.", "Bool")] {
            asked.offset =
                TextSize::try_from(clean.find(receiver).unwrap() + receiver.len()).unwrap();
            let methods = asked.completions();
            let first = named(&methods, "first").signature.as_ref().unwrap();
            assert_eq!(first.params[0].default.as_deref(), Some("none"));
            let take = named(&methods, "takeWhile").signature.as_ref().unwrap();
            assert_eq!(&*take.result.full, format!("List<{element}>"));
            assert!(take.params[0].ty.full.contains(element));
        }
    }
    assert!(threads.0.load(Ordering::Relaxed) > 0);
}

#[test]
fn range_methods_offer_signatures_and_documentation() {
    let methods = one("value = (1..3).‸").completions();
    for (name, result) in [("start", "Int"), ("end", "Int"), ("includesEnd", "Bool")] {
        let method = named(&methods, name);
        assert_eq!(method.role, Some(Role::Method));
        assert!(method.documentation.is_some(), "{name}");
        let signature = method.signature.as_ref().unwrap();
        assert!(signature.params.is_empty());
        assert_eq!(&*signature.result.full, result);
        assert!(signature.throws.is_none());
    }
}

#[test]
fn a_field_that_hides_a_method_names_it() {
    let found = one(
        "impl { [Any]: Any } { fn size(): Int { 9 }; fn other(): Int { 1 } }
let o = { size = 1 }
v = o.‸",
    )
    .completions();
    // The field is offered, and names the method it hides, which is not.
    let size: Vec<&Candidate> = found
        .candidates
        .iter()
        .filter(|candidate| &*candidate.name == "size")
        .collect();
    assert_eq!(size.len(), 1, "{:?}", names(&found.candidates));
    assert_eq!(size[0].role, Some(Role::Field));
    assert_eq!(size[0].hides.as_deref(), Some("Object.size"));
    // A method no field hides is offered as one, hiding nothing.
    let other = named(&found, "other");
    assert_eq!(other.role, Some(Role::Method));
    assert_eq!(other.hides, None);
}

#[test]
fn wide_this_keeps_each_methods_fields_and_hidden_methods() {
    for width in [63, 64, 65, 96] {
        let fields = (0..width)
            .map(|i| format!("v{i} = {i}\n"))
            .collect::<String>();
        let source = format!(
            "impl {{ enabled: Bool }} {{ fn v0(): Int {{ 7 }} }}
             {fields}
             fn early(): Int {{ this.v0 }}
             enabled = true
             fn late(): Int {{ this.v0 }}
             fn last(): Int {{ this.v0 }}"
        );
        for (method, additional) in [("early", 0), ("late", 2), ("last", 3)] {
            let marked = source.replace(
                &format!("fn {method}(): Int {{ this.v0"),
                &format!("fn {method}(): Int {{ this.‸v0"),
            );
            let found = one(&marked).completions();
            let fields = found
                .candidates
                .iter()
                .filter(|candidate| candidate.role == Some(Role::Field))
                .count();
            assert_eq!(
                fields,
                width + additional,
                "{method}: {:?}",
                names(&found.candidates)
            );
            let first = named(&found, "v0");
            assert!(first.symbol.is_some());
            assert_eq!(first.hides.is_some(), method != "early");
            assert!(!offers(&found, method));
            if method != "early" {
                assert!(named(&found, "early").signature.is_some());
                assert!(offers(&found, "enabled"));
            }
        }
    }
}

#[test]
fn matching_wide_receivers_keep_their_own_symbols_and_changed_types() {
    let fields = (0..96).map(|i| format!("v{i} = {i}\n")).collect::<String>();
    let changed = fields.replace("v59 = 59", "v59 = \"new\"");
    let asked = one(&format!(
        "left = {{ {fields}fn read() {{ this.v59 }} }}\n\
         right = {{ {changed}fn read() {{ this.‸v59 }} }}"
    ));
    let found = asked.completions();
    let source = asked.sources.file(asked.file).text();
    for (name, ty) in [("v0", "Int"), ("v59", "String"), ("v95", "Int")] {
        let field = named(&found, name);
        assert_eq!(field.ty.as_ref().unwrap().widened.as_ref(), ty);
        let declared = asked.analysis.symbol(field.symbol.unwrap()).declared[0];
        assert_eq!(
            usize::from(declared.range.start()),
            source.rfind(&format!("{name} =")).unwrap()
        );
    }
}

#[test]
fn optional_records_keep_the_first_listing_per_object_and_join_across_objects() {
    let fields = (0..48).map(|i| format!("v{i}?: Int; ")).collect::<String>();
    let found = one(&format!(
        r#"type A = {{ ["x" | "y"]?: String; {fields}["x" | "z"]?: Bool }}
type B = {{ z?: String; x?: Float; v47?: Bool }}
fn read(r: A | B) {{ r.‸ }}"#
    ))
    .completions();
    for (name, expected) in [
        ("x", "String | Float | None"),
        ("y", "String | None"),
        ("z", "Bool | String | None"),
        ("v47", "Int | Bool | None"),
    ] {
        let field = named(&found, name);
        assert_eq!(field.role, Some(Role::Field));
        assert_eq!(
            field.ty.as_ref().map(|ty| &*ty.full),
            Some(expected),
            "{name}"
        );
        assert_eq!(
            names(&found.candidates)
                .iter()
                .filter(|&&n| n == name)
                .count(),
            1
        );
    }
}

#[test]
fn a_record_union_distinguishes_fields_hidden_methods_and_partial_fields() {
    let rows = (0..32)
        .map(|n| {
            let extra = if n % 2 == 0 { "; mixed = 9" } else { "" };
            format!(
                "{{ size = {}; tag = {}; metadata = i{extra} }}",
                n / 8,
                n % 8
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let found = one(&format!(
        "impl {{ [Any]: Any }} {{
            fn size(): Int {{ 1 }}
            fn mixed(): Int {{ 2 }}
            fn label(): Int {{ 3 }}
        }}
        let i: Int = 0
        let rows = [{rows}]
        value = rows[i].‸"
    ))
    .completions();
    let size = named(&found, "size");
    assert_eq!(size.role, Some(Role::Field));
    assert_eq!(size.hides.as_deref(), Some("Object.size"));
    assert_eq!(size.ty.as_ref().map(|ty| &*ty.full), Some("0 | 1 | 2 | 3"));
    assert_eq!(named(&found, "label").role, Some(Role::Method));
    assert_eq!(named(&found, "metadata").role, Some(Role::Field));
    assert!(!offers(&found, "mixed"));
}

#[test]
fn static_functions_after_a_type() {
    let asked = one("type Version = distinct String
impl Version {
    static fn parse(text: String): Version { Version{ text } }
    fn text(): String { this }
}
v = Version.‸");
    let found = asked.completions();
    assert!(
        matches!(found.place, Place::TypeMember { .. }),
        "{:?}",
        found.place
    );
    assert!(offers(&found, "parse"), "{:?}", names(&found.candidates));
    assert_eq!(named(&found, "parse").role, Some(Role::StaticFunction));
    // A method of its values is reached through it, taking the value
    // first.
    let text = named(&found, "text");
    assert_eq!(text.role, Some(Role::Method));
    assert!(
        matches!(
            text.origin,
            Origin::ThroughType {
                span: Some(_),
                extension: false
            }
        ),
        "{:?}",
        text.origin
    );
    // A type held in a binding allows what the type does.
    let asked = one("type Version = distinct String
impl Version {
    static fn parse(text: String): Version { Version{ text } }
}
let held = Version
v = held.‸");
    let found = asked.completions();
    assert!(
        matches!(found.place, Place::TypeMember { .. }),
        "{:?}",
        found.place
    );
    assert!(offers(&found, "parse"), "{:?}", names(&found.candidates));
}

// Names of types.

#[test]
fn types_and_type_parameters_in_a_type() {
    let asked = one("type Size = { width: Int }
fn first<T>(xs: List<T>, fallback: T‸): T { fallback }");
    let found = asked.completions();
    assert_eq!(found.place, Place::TypeName);
    for name in ["T", "Size", "Int", "List", "ToString"] {
        assert!(
            offers(&found, name),
            "`{name}` in {:?}",
            names(&found.candidates)
        );
    }
    assert!(!offers(&found, "xs"));
    assert!(!offers(&found, "first"));
    // Unfinished: a name being typed that is no type yet, and none.
    for text in [
        "type Size = { width: Int }
fn first<T>(xs: List<T>, fallback: Si‸): T { fallback }
fn later(): Int { 1 }",
        "type Size = { width: Int }
fn first<T>(xs: List<T>, fallback: ‸): T { fallback }
fn later(): Int { 1 }",
    ] {
        let asked = one(text);
        let found = asked.completions();
        assert_eq!(found.place, Place::TypeName, "{text}");
        for name in ["T", "Size", "Int"] {
            assert!(
                offers(&found, name),
                "`{name}` in {:?} in {text}",
                names(&found.candidates)
            );
        }
    }
    // A binding's type, and the result's of a definition and of an
    // ordered one.
    for text in ["let n: In‸ = 1", "fn f(): In‸ { 1 }", "fn f() -> In‸ { 1 }"] {
        let found = one(text).completions();
        assert_eq!(found.place, Place::TypeName, "{text}");
        assert!(offers(&found, "Int"), "{text}");
    }
}

// Arms of a `match` and a `catch`.

#[test]
fn cases_a_match_has_not_handled() {
    let asked = one("fn f(mode: \"debug\" | \"release\" | \"test\"): Int {
    match mode {
        \"debug\" => 1
        ‸
    }
}");
    let found = asked.completions();
    assert!(
        matches!(found.place, Place::MatchArm { .. }),
        "{:?}",
        found.place
    );
    assert_eq!(names(&found.candidates), ["\"release\"", "\"test\""]);
    let asked = one(
        "fn f(s: { kind: \"git\"; url: String } | { kind: \"tar\"; path: String }): String {
    match s {
        { kind: \"git\" } => s.url
        ‸
    }
}",
    );
    let found = asked.completions();
    assert_eq!(names(&found.candidates), ["{ kind: \"tar\" }"]);
}

#[test]
fn members_an_open_enum_has_not_handled_and_else() {
    let asked = one("type Shape = enum
type Shape::Square = { side: Int }
type Shape::Rect = { width: Int; height: Int }
fn f(s: Shape): Int {
    match s {
        Shape::Square => 1
        ‸
    }
}");
    let found = asked.completions();
    assert!(matches!(found.place, Place::MatchArm { .. }));
    assert_eq!(names(&found.candidates), ["Shape::Rect", "else"]);
    assert_eq!(named(&found, "Shape::Rect").role, Some(Role::EnumMember));
}

#[test]
fn imported_enum_cases_are_qualified_and_filtered_by_family() {
    let complete = |source: &str| {
        ask(&[
            (MOD, source),
            ("/proj/api/lib.gcsl", "export util as `under space`"),
            (
                "/proj/util/shape.gcsl",
                "type Shape = enum\ntype Shape::Circle = Int\ntype Shape::`if` = String",
            ),
            (
                "/proj/other/shape.gcsl",
                "type Shape = enum\ntype Shape::Unrelated = Int",
            ),
        ])
        .completions()
    };
    for (imports, prefix) in [
        ("import util as lib", "lib."),
        ("import api", "api.`under space`."),
        (
            "import util\ntype Shape = enum\ntype Shape::Other = Int",
            "util.",
        ),
        ("import Shape from util", ""),
    ] {
        let circle = format!("{prefix}Shape::Circle");
        let keyword = format!("{prefix}Shape::`if`");
        for (ty, expected) in [
            (format!("{prefix}Shape"), vec![&*circle, &*keyword, "else"]),
            (format!("{keyword} | {circle}"), vec![&*keyword, &*circle]),
        ] {
            let code = format!("{imports}\nimport other\nfn f(x: {ty}) {{ match x {{ ‸ }} }}");
            let found = complete(&code);
            assert_eq!(names(&found.candidates), expected, "{code}");
        }
    }
    let found = complete(
        "import api\nimport util\nfn f(x: util.Shape) { match x { api.`under space`.Shape::Circle => 1; ‸ } }",
    );
    assert_eq!(names(&found.candidates), ["util.Shape::`if`", "else"]);
    let found = complete("import Shape from util\nimport other\nfn f(x: Shape::‸) { x }");
    assert_eq!(names(&found.candidates), ["Circle", "if"]);
}

#[test]
fn enum_cases_look_up_names_and_offer_only_unhandled_spellings() {
    let asked = one("type `if` = enum
type `if`::`A space` = { side: Int }
type `if`::`else` = { n: Int }
type `if`::Plain = { value: Int }
fn f(s: `if`): Int {
    match s {
        `if`::`A space` => 1
        `if`::`Plain` => 2
        ‸
    }
}");
    let found = asked.completions();
    assert_eq!(names(&found.candidates), ["`if`::`else`", "else"]);
}

#[test]
fn a_catch_whose_errors_are_not_known_offers_else() {
    // A callable in a field whose written type gives no errors throws
    // `Error`: any.
    let asked = one("fn f(o: { run: (): Int }): Int {
    try o.run() catch err {
        ‸
    }
}");
    let found = asked.completions();
    assert!(
        matches!(found.place, Place::CatchArm { .. }),
        "{:?}",
        found.place
    );
    assert!(offers(&found, "else"), "{:?}", names(&found.candidates));
    assert!(offers(&found, "Error::Message"));
}

#[test]
fn errors_a_catch_has_not_handled() {
    let asked = one("fn parse(text: String): Int {
    if text == \"\" { throw Error::Empty{ reason = \"empty\" } }
    if text == \"x\" { throw Error::Bad{ text = text } }
    1
}
fn f(): Int {
    try parse(\"1\") catch err {
        Error::Empty => 0
        ‸
    }
}");
    let found = asked.completions();
    assert!(
        matches!(found.place, Place::CatchArm { .. }),
        "{:?}",
        found.place
    );
    assert_eq!(names(&found.candidates), ["Error::Bad"]);
}

// Imports.

#[test]
fn names_a_directory_shares_and_directories_to_import() {
    let files = [
        (MOD, "base = 1"),
        (
            "/proj/lib/maths.gcsl",
            "fn double(x: Int): Int { x * 2 }\nlet hidden = 1\ntype Ratio = { n: Int }",
        ),
        ("/proj/app/main.gcsl", "import do‸ from lib\nvalue = 1"),
    ];
    let asked = ask(&files);
    let found = asked.completions();
    assert!(
        matches!(found.place, Place::ImportName { .. }),
        "{:?}",
        found.place
    );
    let list = names(&found.candidates);
    assert!(
        list.contains(&"double") && list.contains(&"Ratio"),
        "{list:?}"
    );
    assert!(!list.contains(&"hidden"));
    // With nothing typed yet, an import of no names yet from the path.
    let files = [
        (MOD, "base = 1"),
        ("/proj/lib/maths.gcsl", "fn double(x: Int): Int { x * 2 }"),
        ("/proj/app/main.gcsl", "import ‸ from lib\nvalue = 1"),
    ];
    let asked = ask(&files);
    let found = asked.completions();
    assert!(
        matches!(found.place, Place::ImportName { .. }),
        "{:?}",
        found.place
    );
    assert_eq!(names(&found.candidates), ["double"]);
    assert_eq!(typed(&asked, &found), "");
    assert_eq!(
        asked.diagnostics(),
        "error: expected a name before `from`
  ╭▸ /proj/app/main.gcsl:1:9
  │
1 │ import  from lib
  ╰╴        ━━━━

"
    );
    let files = [
        (MOD, "base = 1"),
        ("/proj/lib/maths.gcsl", "fn double(x: Int): Int { x * 2 }"),
        ("/proj/app/main.gcsl", "import l‸\nvalue = 1"),
    ];
    let asked = ask(&files);
    let found = asked.completions();
    assert_eq!(found.place, Place::ImportPath);
    assert_eq!(names(&found.candidates), ["lib"]);
}

// The list of members and the lookup of one agree.

/// A module whose type `Size` has members of every kind, from `impl`s in
/// its own directory, in one `app` imports and in one it does not, with
/// `app/main.gcsl` given `main`.
fn sized(main: &str) -> [(&'static str, String); 4] {
    [
        (
            MOD,
            "type Size = { width: Int; height: Int }
type Named = trait {
    fn label(): String
    fn shout(): String { \"{this.label()}!\" }
}
impl Size {
    fn area(): Int { this.width * this.height }
    static fn unit(): Size { { width = 1; height = 1 } }
}
impl Named for Size {
    fn label(): String { \"size\" }
}"
            .to_owned(),
        ),
        (
            "/proj/ext/more.gcsl",
            "impl Size {\n    fn doubled(): Int { this.width * 2 }\n}".to_owned(),
        ),
        (
            "/proj/other/hidden.gcsl",
            "impl Size {\n    fn secret(): Int { 1 }\n}".to_owned(),
        ),
        ("/proj/app/main.gcsl", format!("import ext\n{main}")),
    ]
}

/// Whether reading `read` from `app/main.gcsl` in [`sized`] finds
/// something, with no error.
fn finds(read: &str) -> bool {
    let files = sized(&format!("fn probe(v: Size) {{ {read} }}"));
    let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (*path, &**text)).collect();
    let host = files.iter().fold(MemoryHost::new(), |host, (path, text)| {
        host.with_file(*path, *text)
    });
    let checked = gcsl2::check_module(
        &mut SourceMap::new(),
        Arc::new(host),
        &Options::new(),
        &Sequential,
        "/proj".as_ref(),
    )
    .expect("a module");
    !checked.diagnostics.iter().any(gcsl2::Diagnostic::is_error)
}

#[test]
fn members_listed_are_exactly_those_a_lookup_finds() {
    // Every name a member could have here: fields, the methods of every
    // `impl`, visible or not, a `static fn`, a trait's member and the
    // prelude's methods, those of every object among them.
    let every = [
        "width",
        "height",
        "area",
        "unit",
        "label",
        "shout",
        "doubled",
        "secret",
        "toString",
        "debugString",
        "message",
        "nothing",
        "len",
        "isEmpty",
        "keys",
        "values",
        "entries",
        "has",
        "get",
        "each",
        "filter",
        "pick",
        "omit",
        "mapValues",
        "mapKeys",
        "merge",
        "mergeDeep",
    ];
    for (receiver, written) in [("v", "v.‸"), ("Size", "Size.‸")] {
        let files = sized(&format!("fn probe(v: Size) {{ {written} }}"));
        let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (*path, &**text)).collect();
        let found = ask(&files).completions();
        let listed = names(&found.candidates);
        for name in every {
            // A method that takes a rest, or a callable it only calls, can
            // only be called through a type, not read: it is listed, to be
            // called.
            let only_called = ["each", "filter", "pick", "omit", "mapValues", "mapKeys"];
            if receiver == "Size" && only_called.contains(&name) {
                assert!(listed.contains(&name), "`{receiver}.{name}`");
                continue;
            }
            assert_eq!(
                listed.contains(&name),
                finds(&format!("{receiver}.{name}")),
                "`{receiver}.{name}`, listed: {listed:?}"
            );
        }
        // And nothing listed that is not among them.
        for name in &listed {
            assert!(every.contains(name), "`{name}` listed for `{receiver}`");
        }
        let expected: &[&str] = match receiver {
            // An object has no `toString`.
            "v" => &[
                "width",
                "height",
                "area",
                "label",
                "shout",
                "doubled",
                "debugString",
                "keys",
                "merge",
            ],
            _ => &["unit", "keys"],
        };
        for name in expected {
            assert!(
                listed.contains(name),
                "`{name}` for `{receiver}`: {listed:?}"
            );
        }
    }
    // The extension the file imports is an extension's; the type's own
    // is not.
    let files = sized("fn probe(v: Size) { v.‸ }");
    let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (*path, &**text)).collect();
    let found = ask(&files).completions();
    assert!(matches!(
        named(&found, "doubled").origin,
        Origin::Method {
            extension: true,
            ..
        }
    ));
    assert!(matches!(
        named(&found, "area").origin,
        Origin::Method {
            extension: false,
            ..
        }
    ));
    assert!(!offers(&found, "secret"));
}

#[test]
fn the_preludes_names_are_offered_in_a_file_that_never_mentions_them() {
    // `print` and `eprint` are declared by a file of the prelude's module
    // that imports `io`, and `debug` by another: offered like any name of
    // the prelude, though nothing in the module names them.
    let found = one("let value = pr‸").completions();
    for name in ["print", "eprint", "debug", "ToString"] {
        assert_eq!(named(&found, name).origin, Origin::Prelude, "{name}");
    }
}
