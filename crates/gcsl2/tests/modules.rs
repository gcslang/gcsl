//! Modules: directories whose files share a scope, what each file can
//! see, imports, and running a file, from trees of files held in memory.

use gcsl2::diagnostics::{Color, render};
use gcsl2::{MemoryHost, Options, SourceMap, run_file};

/// A host holding `files`, each a path and its text.
fn host(files: &[(&str, &str)]) -> MemoryHost {
    files.iter().fold(MemoryHost::new(), |host, (path, text)| {
        host.with_file(*path, *text)
    })
}

/// The value of running the file at `path` of `files`, as it is shown. It
/// must run without any diagnostic, not even a warning.
fn value(files: &[(&str, &str)], path: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run_file(&mut sources, &host(files), &Options::new(), path.as_ref())
        .expect("the file can be read");
    match outcome.value {
        Some(value) if outcome.diagnostics.is_empty() => value.to_string(),
        _ => panic!(
            "running `{path}` failed or warned:\n{}",
            render(&outcome.diagnostics, &sources, Color::Never)
        ),
    }
}

/// The rendered diagnostics for running the file at `path` of `files`,
/// which must fail.
fn failure(files: &[(&str, &str)], path: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run_file(&mut sources, &host(files), &Options::new(), path.as_ref())
        .expect("the file can be read");
    match outcome.value {
        Some(value) => panic!("running `{path}` should fail, but gave {value}"),
        None => render(&outcome.diagnostics, &sources, Color::Never),
    }
}

#[test]
fn files_of_a_directory_share_a_scope() {
    // `a` reads a field of `b`, and `b` calls a definition of `a`: in any
    // order.
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/a.gcsl",
            "fn twice(n: Int): Int { n * 2 }\nresult = width + 1",
        ),
        ("/proj/b.gcsl", "width = twice(20)"),
    ];
    assert_eq!(
        value(&files, "/proj/a.gcsl"),
        "{ twice = <fn twice>; result = 41 }"
    );
    assert_eq!(value(&files, "/proj/b.gcsl"), "{ width = 40 }");
}

#[test]
fn a_file_with_no_fields_gives_its_last_expression() {
    let files = [
        ("/proj/mod.gcsl", "greeting = \"hello\""),
        ("/proj/main.gcsl", "\"{greeting}, world\""),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "\"hello, world\"");
}

#[test]
fn a_file_sees_the_directories_above_it() {
    let files = [
        ("/proj/mod.gcsl", "version = \"1.2\"\nname = \"top\""),
        ("/proj/pkgs/defs.gcsl", "name = \"pkgs\""),
        ("/proj/pkgs/zlib/build.gcsl", "\"{name} {version}\""),
    ];
    // The nearest declaration of a name wins.
    assert_eq!(value(&files, "/proj/pkgs/zlib/build.gcsl"), "\"pkgs 1.2\"");
}

#[test]
fn a_file_in_no_module_stands_alone() {
    let files = [("/scripts/a.gcsl", "x = 1"), ("/scripts/b.gcsl", "y = x")];
    assert_eq!(value(&files, "/scripts/a.gcsl"), "{ x = 1 }");
    insta::assert_snapshot!(failure(&files, "/scripts/b.gcsl"));
}

#[test]
fn a_script_stands_alone_inside_a_module() {
    let files = [("/proj/mod.gcsl", "x = 1"), ("/proj/tool.gcsls", "y = x")];
    insta::assert_snapshot!(failure(&files, "/proj/tool.gcsls"));
}

#[test]
fn a_name_declared_in_two_files_is_reported() {
    let files = [("/proj/mod.gcsl", "x = 1"), ("/proj/a.gcsl", "x = 2")];
    insta::assert_snapshot!(failure(&files, "/proj/a.gcsl"));
}

#[test]
fn a_private_name_is_private_to_its_file() {
    let files = [
        ("/proj/mod.gcsl", "let helper = 1\na = helper"),
        ("/proj/b.gcsl", "let helper = 2\nb = helper"),
    ];
    assert_eq!(value(&files, "/proj/mod.gcsl"), "{ a = 1 }");
    assert_eq!(value(&files, "/proj/b.gcsl"), "{ b = 2 }");
    // The files of a directory are checked together, so a mistake in one
    // stops any of them running.
    let files = [
        ("/proj/mod.gcsl", "let helper = 1\na = helper"),
        ("/proj/c.gcsl", "c = helper"),
    ];
    insta::assert_snapshot!(failure(&files, "/proj/mod.gcsl"));
}

#[test]
fn a_private_name_and_a_public_one_in_another_file_clash() {
    let files = [
        ("/proj/mod.gcsl", "let helper = 1\na = helper"),
        ("/proj/b.gcsl", "helper = 2"),
    ];
    insta::assert_snapshot!(failure(&files, "/proj/mod.gcsl"));
}

#[test]
fn a_directory_does_not_see_its_submodules() {
    let files = [
        ("/proj/mod.gcsl", "x = inner"),
        ("/proj/sub/a.gcsl", "inner = 1"),
    ];
    insta::assert_snapshot!(failure(&files, "/proj/mod.gcsl"));
}

#[test]
fn a_nested_module_sees_nothing_above_it() {
    let files = [
        ("/proj/mod.gcsl", "x = 1"),
        ("/proj/libs/ppk/mod.gcsl", "y = x"),
    ];
    insta::assert_snapshot!(failure(&files, "/proj/libs/ppk/mod.gcsl"));
}

#[test]
fn values_that_need_each_other_across_files_are_reported() {
    let files = [
        ("/proj/mod.gcsl", "a = b + 1"),
        ("/proj/other.gcsl", "b = a + 1"),
    ];
    insta::assert_snapshot!(failure(&files, "/proj/mod.gcsl"));
}

#[test]
fn a_directory_is_checked_only_if_it_is_needed() {
    // An error in a directory above that nothing reads is not reported:
    // it is never checked.
    let files = [
        ("/proj/mod.gcsl", "broken = 1 + true\nused = 2"),
        ("/proj/sub/a.gcsl", "x = 1"),
    ];
    assert_eq!(value(&files, "/proj/sub/a.gcsl"), "{ x = 1 }");
    insta::assert_snapshot!(failure(
        &[
            ("/proj/mod.gcsl", "broken = 1 + true\nused = 2"),
            ("/proj/sub/a.gcsl", "x = used"),
        ],
        "/proj/sub/a.gcsl"
    ));
}

/// A module with a directory of helpers, and a submodule of it.
const HELPERS: [(&str, &str); 4] = [
    ("/proj/mod.gcsl", "prefix = \"lib\""),
    (
        "/proj/libs/helpers/join.gcsl",
        "fn join(items: List<String>, by: String): String {\n    let mut text = \"\"\n    for i, item in items {\n        text := if i == 0 { item } else { \"{text}{by}{item}\" }\n    }\n    text\n}",
    ),
    (
        "/proj/libs/helpers/split.gcsl",
        "fn split(text: String): List<String> { [text] }\nseparator = \", \"",
    ),
    (
        "/proj/libs/helpers/more/extra.gcsl",
        "extra = \"{prefix}-extra\"",
    ),
];

/// `HELPERS` with `main`, the text of `/proj/main.gcsl`, added.
fn with_main(main: &str) -> Vec<(&str, &str)> {
    let mut files = HELPERS.to_vec();
    files.push(("/proj/main.gcsl", main));
    files
}

#[test]
fn importing_a_directory() {
    let cases = [
        (
            "import libs/helpers\nhelpers.join([\"a\", \"b\"], helpers.separator)",
            "\"a, b\"",
        ),
        (
            "import libs/helpers as h\nh.join([\"a\", \"b\"], \"-\")",
            "\"a-b\"",
        ),
        (
            "import join, separator as sep from libs/helpers\njoin([\"a\", \"b\"], sep)",
            "\"a, b\"",
        ),
        // Importing a directory gives its own files' names, and a
        // submodule sees the directories above it.
        ("import libs/helpers/more\nmore.extra", "\"lib-extra\""),
        // An import is scoped to its block.
        (
            "x = { import libs/helpers; helpers.separator }\ny = x",
            "{ x = \", \"; y = \", \" }",
        ),
    ];
    for (main, expected) in cases {
        assert_eq!(
            value(&with_main(main), "/proj/main.gcsl"),
            expected,
            "{main}"
        );
    }
}

#[test]
fn an_imported_directory_is_an_object_of_its_fields() {
    assert_eq!(
        value(
            &with_main("import libs/helpers/more\nmore"),
            "/proj/main.gcsl"
        ),
        "{ extra = \"lib-extra\" }"
    );
}

#[test]
fn an_import_does_not_give_submodules_or_private_names() {
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/libs/a.gcsl", "let hidden = 1\nshown = hidden"),
        ("/proj/libs/sub/b.gcsl", "deep = 2"),
        (
            "/proj/main.gcsl",
            "import libs\n[libs.shown, libs.hidden, libs.sub]",
        ),
    ];
    insta::assert_snapshot!(failure(&files, "/proj/main.gcsl"));
}

#[test]
fn an_import_is_private_to_its_file() {
    let files = [
        ("/proj/mod.gcsl", "import libs/helpers"),
        ("/proj/libs/helpers/a.gcsl", "x = 1"),
        ("/proj/main.gcsl", "helpers.x"),
    ];
    insta::assert_snapshot!(failure(&files, "/proj/main.gcsl"));
}

#[test]
fn an_export_shares_what_it_imports() {
    let files = [
        (
            "/proj/mod.gcsl",
            "export libs/helpers\nexport x from libs/helpers",
        ),
        ("/proj/libs/helpers/a.gcsl", "x = 1\ny = 2"),
        // A file of the directory, and of one below, sees what it exports.
        ("/proj/main.gcsl", "[helpers.y, x]"),
        ("/proj/pkgs/zlib/build.gcsl", "helpers.x + x"),
        // An importer gets it too.
        ("/other/mod.gcsl", ""),
        (
            "/other/use.gcsl",
            "import \"../proj\"\n[proj.x, proj.helpers.y]",
        ),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "[2, 1]");
    assert_eq!(value(&files, "/proj/pkgs/zlib/build.gcsl"), "2");
    assert_eq!(value(&files, "/other/use.gcsl"), "[1, 2]");
}

#[test]
fn quoted_paths() {
    let host_files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/main.gcsl",
            "import \"../tools/gen\"\nimport \"./util.gcsl\"\nimport * from \"github.com/gcslib/ppk\"\n[gen.made, util.value, pack(2)]",
        ),
        ("/proj/util.gcsl", "value = 3"),
        ("/tools/mod.gcsl", ""),
        ("/tools/gen/a.gcsl", "made = \"gen\""),
        ("/libs/ppk/mod.gcsl", "fn pack(n: Int): Int { n * 10 }"),
    ];
    let mut sources = SourceMap::new();
    let host = host(&host_files).with_module("github.com/gcslib/ppk", "/libs/ppk");
    let outcome = run_file(
        &mut sources,
        &host,
        &Options::new(),
        "/proj/main.gcsl".as_ref(),
    )
    .expect("the file can be read");
    assert!(
        outcome.diagnostics.is_empty(),
        "{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
    assert_eq!(
        outcome.value.map(|value| value.to_string()),
        Some("[\"gen\", 3, 20]".to_owned())
    );
}

#[test]
fn a_nested_module_stays_sealed() {
    let files = [
        ("/proj/mod.gcsl", "secret = 1"),
        // Its unquoted paths start at its own top.
        (
            "/proj/libs/ppk/mod.gcsl",
            "import inner\nfn pack(): Int { inner.value }",
        ),
        ("/proj/libs/ppk/inner/a.gcsl", "value = 7"),
        ("/proj/main.gcsl", "import pack from libs/ppk\npack()"),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "7");
}

#[test]
fn one_directory_reached_two_ways_is_one_thing() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/libs/types/a.gcsl",
            "type Version = distinct String\nv = Version{ \"1\" }",
        ),
        (
            "/proj/main.gcsl",
            "import libs/types\nimport \"./libs/types\" as again\nlet v: types.Version = again.v\nv is again.Version",
        ),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "true");
}

#[test]
fn types_through_imports() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/libs/types/a.gcsl",
            "type Size = { width: Int; height: Int }\ntype Shape = enum { [String]: Any }\ntype Shape::Square = { side: Int }",
        ),
        (
            "/proj/main.gcsl",
            "import libs/types\nimport Size from libs/types\nfn area(s: Size): Int { s.width * s.height }\nlet square: types.Shape::Square = types.Shape::Square{ side = 2 }\nlet size: types.Size = { width = 2; height = 3 }\n[area(size), square.side]",
        ),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "[6, 2]");
}

#[test]
fn directories_can_refer_to_each_other_through_definitions() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/a/a.gcsl",
            "import b\nfn even(n: Int): Bool { if n == 0 { true } else { b.odd(n - 1) } }",
        ),
        (
            "/proj/b/b.gcsl",
            "import a\nfn odd(n: Int): Bool { if n == 0 { false } else { a.even(n - 1) } }",
        ),
        ("/proj/main.gcsl", "import a\na.even(10)"),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "true");
}

#[test]
fn paths_that_lead_nowhere_are_reported() {
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/lib/helpers/a.gcsl", "x = 1"),
        (
            "/proj/main.gcsl",
            "import lib.helpers\nimport lib/nothing\nimport \"./missing\"\nimport \"no/such/module\"\nimport pkgs/*",
        ),
    ];
    insta::assert_snapshot!(failure(&files, "/proj/main.gcsl"));
}

#[test]
fn an_unquoted_path_needs_a_module() {
    let files = [("/scripts/a.gcsl", "import libs/helpers\n1")];
    insta::assert_snapshot!(failure(&files, "/scripts/a.gcsl"));
}

#[test]
fn imports_of_kinds_and_of_every_member_are_not_built() {
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/lib/a.gcsl", "x = 1"),
        (
            "/proj/main.gcsl",
            "import build@zlib, Toolchain::* from lib\n1",
        ),
    ];
    insta::assert_snapshot!(failure(&files, "/proj/main.gcsl"));
}

#[test]
fn dotted_declarations_merge() {
    let files = [
        ("/proj/mod.gcsl", "dev.peios.installerd = \"hello\""),
        (
            "/proj/more.gcsl",
            "dev.peios.kernel = \"there\"\nfn dev.peios.greet(name: String): String { \"hi {name}\" }",
        ),
        (
            "/proj/main.gcsl",
            "[dev.peios.installerd, dev.peios.kernel, dev.peios.greet(\"x\")]",
        ),
    ];
    assert_eq!(
        value(&files, "/proj/main.gcsl"),
        "[\"hello\", \"there\", \"hi x\"]"
    );
    assert_eq!(
        gcsl2_value("dev.peios.installerd = \"hello\"\ndev.peios.kernel = \"there\""),
        "{ dev = { peios = { installerd = \"hello\"; kernel = \"there\" } } }"
    );
    // A type declared in parts is named through them.
    assert_eq!(
        gcsl2_value(
            "type dev.peios.Version = distinct String\nlet v: dev.peios.Version = dev.peios.Version{ \"1\" }\nv is dev.peios.Version"
        ),
        "true"
    );
}

#[test]
fn a_dotted_import_binds_a_dotted_name() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/pkgs/net.busybox.busybox/a.gcsl",
            "version = \"1.36\"",
        ),
        (
            "/proj/main.gcsl",
            "import pkgs/net.busybox.busybox\nnet.busybox.busybox.version",
        ),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "\"1.36\"");
}

#[test]
fn a_name_declared_whole_and_in_parts_is_reported() {
    insta::assert_snapshot!(gcsl2_failure("dev = { a = 1 }\ndev.peios.x = 2"));
    insta::assert_snapshot!(gcsl2_failure(
        "dev.a = 1\ndev.a.b = 2\ndev.c = 3\ndev.c = 4"
    ));
}

#[test]
fn a_private_definition_is_private_to_its_file() {
    let files = [
        ("/proj/mod.gcsl", "let fn helper(): Int { 1 }\na = helper()"),
        ("/proj/b.gcsl", "let fn helper(): Int { 2 }\nb = helper()"),
        ("/proj/main.gcsl", "[a, b]"),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "[1, 2]");
}

#[test]
fn a_value_changes_only_in_its_own_file() {
    let files = [
        ("/proj/mod.gcsl", "mut count = 0"),
        ("/proj/main.gcsl", "count += 1\ncount"),
    ];
    insta::assert_snapshot!(failure(&files, "/proj/main.gcsl"));
}

/// The value of `text`, run on its own.
fn gcsl2_value(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = gcsl2::run(&mut sources, "input", text);
    match outcome.value {
        Some(value) if outcome.diagnostics.is_empty() => value.to_string(),
        _ => panic!(
            "`{text}` failed or warned:\n{}",
            render(&outcome.diagnostics, &sources, Color::Never)
        ),
    }
}

/// The rendered diagnostics for `text`, run on its own, which must fail.
fn gcsl2_failure(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = gcsl2::run(&mut sources, "input", text);
    assert!(outcome.value.is_none(), "`{text}` should fail");
    render(&outcome.diagnostics, &sources, Color::Never)
}

#[test]
fn a_directory_with_two_markers_is_reported() {
    let files = [("/proj/mod.gcsl", "x = 1"), ("/proj/MOD.gcsl", "y = 2")];
    insta::assert_snapshot!(failure(&files, "/proj/mod.gcsl"));
}
