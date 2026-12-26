//! Modules: directories whose files share a scope, what each file can
//! see, imports, and running a file, from trees of files held in memory.

use gcsl2::diagnostics::{Color, render};
use std::sync::Arc;

use gcsl2::{
    MemoryHost, Options, Outcome, Sequential, SourceMap, Target, check_file, classify, run_file,
};

/// A host holding `files`, each a path and its text.
fn host(files: &[(&str, &str)]) -> MemoryHost {
    files.iter().fold(MemoryHost::new(), |host, (path, text)| {
        host.with_file(*path, *text)
    })
}

/// Jobs on four threads.
struct Threads;

impl gcsl2::Jobs for Threads {
    fn run(&self, count: usize, job: &(dyn Fn(usize) + Sync)) {
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    loop {
                        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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

/// Runs the file at `path` of `files`, and checks that checking it gives
/// the same diagnostics, in the same order, as the run did before it ran
/// anything.
fn run(sources: &mut SourceMap, files: &[(&str, &str)], path: &str) -> Outcome {
    let outcome = run_file(
        sources,
        Arc::new(host(files)),
        &Options::new(),
        path.as_ref(),
    )
    .expect("the file can be read");
    let checked = check_file(
        &mut SourceMap::new(),
        Arc::new(host(files)),
        &Options::new(),
        &Sequential,
        path.as_ref(),
    )
    .expect("the file can be read");
    // A run that failed adds what it failed with, after what checking
    // found, which then has no error.
    let ran_and_failed =
        outcome.value.is_none() && !checked.diagnostics.iter().any(gcsl2::Diagnostic::is_error);
    let before_running = outcome.diagnostics.len() - usize::from(ran_and_failed);
    assert_eq!(
        checked.diagnostics,
        outcome.diagnostics[..before_running],
        "checking `{path}` differs from running it"
    );
    outcome
}

/// The value of running the file at `path` of `files`, as it is shown. It
/// must run without any diagnostic, not even a warning.
fn value(files: &[(&str, &str)], path: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, files, path);
    match outcome.value {
        Some(value) if outcome.diagnostics.is_empty() => value.to_string(),
        _ => panic!(
            "running `{path}` failed or warned:\n{}",
            render(&outcome.diagnostics, &sources, Color::Never)
        ),
    }
}

#[test]
fn a_module_definition_captures_the_version_where_it_was_declared() {
    for (source, result) in [
        ("let mut x = 3\nfn read() { x }\nx := 4\ny = x", "3"),
        ("mut x = 3\nfn read() { x }\nx := 4", "3"),
        ("mut x = 3\nfn read() { this.x }\nx := 4", "3"),
        ("x = 3\nfn read() { x }\nlet x = 4\ny = x", "3"),
        ("let x = 3\nfn read() { x }\nlet x = 4\ny = x", "3"),
        ("x = 3\nfn read() { x }\n...{x = 4}", "3"),
        ("let x = 3\nfn read() { x }\n...{x = 4}", "3"),
        (
            "mut x = 3\nfn read() { let fn f() { x }; f() }\nx := 4",
            "3",
        ),
    ] {
        assert_eq!(
            value(
                &[
                    ("/m/mod.gcsl", "import lib\nlib.read()"),
                    ("/m/lib/values.gcsl", source),
                ],
                "/m/mod.gcsl",
            ),
            result,
            "{source}"
        );
    }
}

#[test]
fn a_module_definition_sees_only_fields_before_it() {
    let files = [
        ("/m/mod.gcsl", "import lib\nlib.read()"),
        ("/m/lib/values.gcsl", "x = 3\nfn read() { this }\ny = 4"),
    ];
    assert_eq!(value(&files, "/m/mod.gcsl"), "{ x = 3 }");
}

#[test]
fn a_module_method_requires_the_final_field_type_even_when_checked_separately() {
    for read in ["x", "this.x"] {
        let source = format!("mut x = 3.0\nfn add() {{ {read} + 1.0 }}\nx := \"text\"");
        // A direct import uses the function's own captured object.
        assert_eq!(
            value(
                &[
                    ("/m/mod.gcsl", "import lib\nlib.add()"),
                    ("/m/lib/values.gcsl", &source),
                ],
                "/m/mod.gcsl",
            ),
            "4.0"
        );
        let diagnostics = failure(
            &[
                ("/m/mod.gcsl", "import lib\n{ ...lib }.add()"),
                ("/m/lib/values.gcsl", &source),
            ],
            "/m/mod.gcsl",
        );
        assert!(diagnostics.contains("must still fit"), "{diagnostics}");
    }
}

#[test]
fn a_lambda_probe_can_be_the_first_reader_of_an_import() {
    // Inferring the parameter checks the lambda twice. Exercise both a
    // whole unit and a cycle whose statements are answered separately.
    for lib in [
        "limit = 30",
        "import other\nlimit = 30\nanswer = other.base",
    ] {
        let files = [
            ("/proj/mod.gcsl", ""),
            ("/proj/lib/a.gcsl", lib),
            ("/proj/other/a.gcsl", "import lib\nbase = lib.limit"),
            (
                "/proj/main.gcsl",
                "import limit from lib\nfn f(): Int { let add = (x) => x + limit; add(12) }\nf()",
            ),
        ];
        assert_eq!(value(&files, "/proj/main.gcsl"), "42");
    }
}

#[test]
fn a_cycle_can_read_bindings_through_definitions_in_another_file() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/lib/a.gcsl",
            "base = 10\nfn twice(): Int { base + base }\nfn again(): Int { twice() + 1 }",
        ),
        (
            "/proj/lib/b.gcsl",
            "import other\npart = again()\nanswer = other.extra + part",
        ),
        ("/proj/other/a.gcsl", "import lib\nextra = lib.part"),
        ("/proj/main.gcsl", "import answer from lib\nanswer"),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "42");
    let checked = check_file(
        &mut SourceMap::new(),
        Arc::new(host(&files)),
        &Options::new(),
        &Threads,
        "/proj/main.gcsl".as_ref(),
    )
    .unwrap();
    assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
}

#[test]
fn a_static_initializer_can_read_a_field_in_another_file_of_its_unit() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/a.gcsl",
            "let type Scale = distinct Int\nimpl Scale { static factor = base + 1 }\nresult = Scale.factor",
        ),
        ("/proj/z.gcsl", "base = 6"),
    ];
    assert_eq!(value(&files, "/proj/a.gcsl"), "{ result = 7 }");
}

/// The rendered diagnostics for running the file at `path` of `files`,
/// which must fail.
fn failure(files: &[(&str, &str)], path: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, files, path);
    match outcome.value {
        Some(value) => panic!("running `{path}` should fail, but gave {value}"),
        None => render(&outcome.diagnostics, &sources, Color::Never),
    }
}

/// What [`classify`] gives for the file at `path` of `files`.
fn target(files: &[(&str, &str)], path: &str) -> Target {
    classify(Arc::new(host(files)), &Options::new(), path.as_ref()).expect("the file can be read")
}

#[test]
fn a_tool_is_told_what_a_path_is_as_a_run_treats_it() {
    let files = [
        ("/proj/mod.gcsl", "x = 1"),
        ("/proj/lib/util.gcsl", "y = 2"),
        ("/proj/lib/tool.gcsls", "import lib\nlib.y"),
        ("/proj/lib/notes.txt", "1"),
        ("/loose/alone.gcsl", "3"),
        ("/loose/script.gcsls", "4"),
    ];
    let member = |directory: &str| Target::Member {
        top: "/proj".into(),
        directory: directory.into(),
    };
    assert_eq!(target(&files, "/proj/mod.gcsl"), member("/proj"));
    assert_eq!(target(&files, "/proj/lib/util.gcsl"), member("/proj/lib"));
    // The path is normalized, as a run normalizes it.
    assert_eq!(
        target(&files, "/proj/lib/../lib/util.gcsl"),
        member("/proj/lib")
    );
    // A file the language has no extension for runs as a `.gcsl` file.
    assert_eq!(target(&files, "/proj/lib/notes.txt"), member("/proj/lib"));
    // A script in a module stands alone, its unquoted imports starting at
    // the module's top.
    assert_eq!(
        target(&files, "/proj/lib/tool.gcsls"),
        Target::Alone {
            module: Some("/proj".into())
        }
    );
    for path in ["/loose/alone.gcsl", "/loose/script.gcsls"] {
        assert_eq!(target(&files, path), Target::Alone { module: None });
    }
    // A file that cannot be read cannot be run either.
    assert!(
        classify(
            Arc::new(host(&files)),
            &Options::new(),
            "/proj/none.gcsl".as_ref()
        )
        .is_err()
    );
}

#[test]
fn checking_a_file_that_stands_alone_finds_what_running_it_does() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/lib/util.gcsl",
            "fn half(x: Int): Int { x / 2 }\nfn bad(): Int { \"no\" }",
        ),
        (
            "/proj/tool.gcsls",
            "import lib\nlet unused = 1\nlib.half(\"four\")",
        ),
    ];
    let mut sources = SourceMap::new();
    let checked = check_file(
        &mut sources,
        Arc::new(host(&files)),
        &Options::new(),
        &Sequential,
        "/proj/./tool.gcsls".as_ref(),
    )
    .expect("the file can be read");
    assert_eq!(checked.path, std::path::Path::new("/proj/tool.gcsls"));
    // What the script reaches, the directory it imports included, in the
    // order of the source: the same as running it reports.
    assert_eq!(
        render(&checked.diagnostics, &sources, Color::Never),
        failure(&files, "/proj/tool.gcsls")
    );
    assert!(checked.diagnostics.len() >= 3, "{checked:#?}");
}

#[test]
fn checking_a_file_runs_nothing() {
    // It would fail if it ran, which checking does not find: the list's
    // length is not known before it runs.
    let files = [("/loose/fails.gcsls", "let xs: List<Int> = [1, 2]\nxs[5]")];
    let checked = check_file(
        &mut SourceMap::new(),
        Arc::new(host(&files)),
        &Options::new(),
        &Sequential,
        "/loose/fails.gcsls".as_ref(),
    )
    .expect("the file can be read");
    assert!(checked.diagnostics.is_empty(), "{checked:#?}");
    failure(&files, "/loose/fails.gcsls");
}

#[test]
fn a_throw_in_an_imported_field_keeps_its_message_body() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/lib/a.gcsl",
            "type Error::Missing = {}\nimpl Error for Error::Missing { fn message(): String { \"not found\" } }\nvalue = throw Error::Missing{}",
        ),
        ("/proj/main.gcsl", "import lib\nlib.value"),
    ];
    let rendered = failure(&files, "/proj/main.gcsl");
    assert!(rendered.starts_with("error: not found"), "{rendered}");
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

/// What a program declares does not depend on which of its files is run:
/// a built-in type is written nowhere, and shown nowhere, whichever file a
/// request starts in.
#[test]
fn a_built_in_type_has_no_place_in_the_file_run() {
    let files = [
        ("/proj/mod.gcsl", "base = 1"),
        ("/proj/a.gcsl", "fn change() { Int := 1 }\nfirst = change()"),
        ("/proj/b.gcsl", "second = base"),
    ];
    let from_a = failure(&files, "/proj/a.gcsl");
    assert_eq!(from_a, failure(&files, "/proj/b.gcsl"));
    assert_eq!(from_a, failure(&files, "/proj/mod.gcsl"));
    assert!(!from_a.contains("declared here"), "{from_a}");
}

#[test]
fn returned_closures_keep_callback_errors_across_units() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/util/wrap.gcsl",
            "fn wrap(escaping callback: (): Int) { () => () => callback() }",
        ),
        (
            "/proj/main.gcsl",
            "import util\nfn bad(): Int { 1 // 0 }\n\
             fn forward(escaping f: (): Int) { util.wrap(callback = (f)) }\n\
             let a = forward(bad)\nlet b = a()\n\
             try b() catch err { Error::DivisionByZero => 7 }",
        ),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "7");
}

#[test]
fn only_the_file_run_supplies_the_result_of_a_shared_scope() {
    // Declaration dependencies can interleave the files' statements.
    // A sibling's last expression is its value even when it isn't run.
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/a.gcsl", "x = 1\nz = y + 1"),
        ("/proj/b.gcsl", "y = x + 1"),
        ("/proj/c.gcsl", "z * 2"),
        ("/proj/d.gcsl", "y + z"),
    ];
    for (path, expected) in [
        ("/proj/mod.gcsl", "{}"),
        ("/proj/a.gcsl", "{ x = 1; z = 3 }"),
        ("/proj/b.gcsl", "{ y = 2 }"),
        ("/proj/c.gcsl", "6"),
        ("/proj/d.gcsl", "5"),
    ] {
        assert_eq!(value(&files, path), expected, "{path}");
    }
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
fn a_file_sees_the_top_of_its_module_through_more_directories_than_one_chain_of_questions_holds() {
    // Each directory's unit asks for the one above it, a chain longer than
    // the engine's depth budget, so that asking is cut short and begun
    // again from the far end.
    let deep = "/d".repeat(gcsl2_engine::MAX_DEPTH * 2 + 3);
    let path = format!("/proj{deep}/build.gcsl");
    let files = [
        ("/proj/mod.gcsl", "version = \"1.2\""),
        (path.as_str(), "\"top {version}\""),
    ];
    assert_eq!(value(&files, &path), "\"top 1.2\"");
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

/// What [`failure`] gives for the file at `path` of `files`, which is the
/// same every time: checked 16 times, so that a choice left to the order
/// of a map, which differs from one map to the next, shows.
fn same_failure(files: &[(&str, &str)], path: &str) -> String {
    let first = failure(files, path);
    for _ in 0..15 {
        assert_eq!(
            failure(files, path),
            first,
            "checking `{path}` again differs"
        );
    }
    first
}

#[test]
fn a_public_name_private_in_several_other_files_names_the_first() {
    // The imports are bound before `helper = 1` is declared, so it clashes
    // with both, and the first file of the directory is named.
    let files = [
        ("/proj/mod.gcsl", "import helper from other"),
        ("/proj/b.gcsl", "import helper from other"),
        ("/proj/c.gcsl", "helper = 1"),
        ("/proj/other/a.gcsl", "helper = 2"),
    ];
    insta::assert_snapshot!(same_failure(&files, "/proj/c.gcsl"));
}

#[test]
fn a_public_type_private_in_several_other_files_names_the_first() {
    let files = [
        ("/proj/mod.gcsl", "let type T = Int"),
        ("/proj/b.gcsl", "let type T = Int"),
        ("/proj/c.gcsl", "type T = String"),
    ];
    insta::assert_snapshot!(same_failure(&files, "/proj/c.gcsl"));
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

#[test]
fn a_directory_reads_each_kind_of_declaration_of_another() {
    // Each directory is a fragment of the program, which reads the other's
    // declarations through globals: a value, a definition, a method called
    // on a value of its own, and a lambda checked at each call, whose
    // instance is made where the lambda is.
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/lib/lib.gcsl",
            "base = 10\nfn add(x: Int): Int { x + base }\nimpl Int { fn bump(): Int { this + base } }\ntwice = (a, b) => a + b + a",
        ),
        (
            "/proj/main.gcsl",
            "import lib\nvalue = lib.base\ncalled = lib.add(1)\nmethod = 5.bump()\ninstance = lib.twice(\"a\", \"b\")\nsame = lib.base == lib.add(0)",
        ),
    ];
    assert_eq!(
        value(&files, "/proj/main.gcsl"),
        "{ value = 10; called = 11; method = 15; instance = \"aba\"; same = true }"
    );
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

/// A directory whose function reads one of its fields, `size`.
const PLAIN: (&str, &str) = ("/proj/plain/a.gcsl", "size = 1\nfn boots(): Int { size }");

/// A function another directory exports reads its own directory's fields,
/// read through the exporting directory's object as through the import:
/// it was bound to the exporting directory's object, which has no
/// `size`, and the read panicked.
#[test]
fn a_re_exported_function_read_through_the_object_reads_its_own_fields() {
    let files = [
        ("/proj/mod.gcsl", ""),
        PLAIN,
        ("/proj/util/a.gcsl", "export boots from plain\ny = 2"),
        (
            "/proj/main.gcsl",
            "import util\nlet u = util\n[u.boots(), u]",
        ),
    ];
    assert_eq!(
        value(&files, "/proj/main.gcsl"),
        "[1, { boots = <fn boots>; y = 2 }]"
    );
}

/// A directory's function read through an import and put in another
/// object reads its own directory's fields, as one read through the
/// directory's object does, not those of the object it is read through.
#[test]
fn an_imported_function_put_in_another_object_reads_its_own_fields() {
    let files = |main: &'static str| [("/proj/mod.gcsl", ""), PLAIN, ("/proj/main.gcsl", main)];
    assert_eq!(
        value(
            &files("import plain\nlet o = { g = plain.boots }\no.g()"),
            "/proj/main.gcsl"
        ),
        "1"
    );
    assert_eq!(
        value(
            &files("import boots from plain\nlet o = { size = 5; g = boots }\no.g()"),
            "/proj/main.gcsl"
        ),
        "1"
    );
    assert_eq!(
        value(
            &files("import plain\nlet p = plain\nlet o = { size = 5; g = p.boots }\no.g()"),
            "/proj/main.gcsl"
        ),
        "1"
    );
    // A spread of the directory's object copies its functions, which read
    // the copy's fields, as before.
    assert_eq!(
        value(
            &files("import plain\nlet o = { ...plain; size = 5 }\no.boots()"),
            "/proj/main.gcsl"
        ),
        "5"
    );
}

/// An imported definition and its caller can be at the same depth in
/// separate directories. The caller's object may lack the field the
/// definition reads, or give it a different value.
#[test]
fn sibling_directories_do_not_share_receivers() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/lib/a.gcsl",
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }
size = 1
fn boots(): Int { size }
test shoes() { size }",
        ),
        (
            "/proj/client/a.gcsl",
            "import lib
size = 9
fn read() -> [Int, Int] { [lib.boots(), lib.test@shoes()] }",
        ),
        (
            "/proj/bare/a.gcsl",
            "import lib
fn read() -> [Int, Int] { [lib.boots(), lib.test@shoes()] }",
        ),
        (
            "/proj/main.gcsl",
            "import client\nimport bare\n[client.read(), bare.read()]",
        ),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "[[1, 1], [1, 1]]");
}

/// A directory's field that names one of its functions, as `g = boots`, is
/// one of its functions: a spread of the directory's object rebinds it, and
/// put in another object it reads the directory's fields.
#[test]
fn a_directory_s_field_naming_its_function_is_rebound_only_by_a_spread() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/plain/a.gcsl",
            "size = 1\nfn boots(): Int { size }\ng = boots",
        ),
        (
            "/proj/main.gcsl",
            "import plain\n[{ ...plain; size = 5 }.g(), { size = 5; h = plain.g }.h(), plain.g()]",
        ),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "[5, 1, 1]");
}

/// What else a directory exports, a value, a type's static values and
/// functions, and its methods, read through the exporting directory's
/// object, gives what it gives read through the import.
#[test]
fn re_exported_values_and_statics_read_through_the_object() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/plain/a.gcsl",
            "size = 1\nn = size * 2\ntype T = { a: Int }
impl T {
    static k = size + 10
    static fn f(): Int { size + 100 }
    fn g(): Int { this.a + size }
}",
        ),
        ("/proj/util/a.gcsl", "export n, T from plain\ny = 2"),
        (
            "/proj/main.gcsl",
            "import util\nlet u = util
let o = { size = 5; f = u.T.f; g = util.T{ a = 5 }.g }
[u.n, u.T.k, u.T.f(), o.f(), o.g()]",
        ),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "[2, 11, 101, 101, 6]");
}

#[test]
fn a_directory_exports_those_below_it_that_read_its_names() {
    let files = [
        (
            "/proj/mod.gcsl",
            "version = \"1.0\"\nexport pkgs/zlib\nexport pkgs/curl",
        ),
        ("/proj/pkgs/zlib/a.gcsl", "label = \"zlib-{version}\""),
        (
            "/proj/pkgs/curl/a.gcsl",
            "label = \"curl-{version}\"\nneeds = zlib.label",
        ),
        ("/proj/app/run.gcsl", "[zlib.label, curl.needs]"),
        ("/other/mod.gcsl", ""),
        ("/other/use.gcsl", "import \"../proj\"\nproj.curl.label"),
    ];
    assert_eq!(
        value(&files, "/proj/app/run.gcsl"),
        "[\"zlib-1.0\", \"zlib-1.0\"]"
    );
    assert_eq!(value(&files, "/other/use.gcsl"), "\"curl-1.0\"");
}

#[test]
fn a_directory_first_needed_in_a_loop() {
    // A loop's body is checked on trial, then again: a directory first
    // checked in it, and its object first made there, are checked again
    // with it.
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/libs/helpers/a.gcsl",
            "fn label(name: String): String { \"<{name}>\" }\ncount = 3",
        ),
        (
            "/proj/main.gcsl",
            "import libs/helpers\nlet mut total = 0\nfor _name in [\"a\", \"b\"] { total += helpers.count }\nlabels = for name in [\"a\", \"b\"] { helpers.label(name) }\nobjects = for _name in [\"a\"] { let h = helpers; h.count }\nsum = total",
        ),
    ];
    assert_eq!(
        value(&files, "/proj/main.gcsl"),
        "{ labels = [\"<a>\", \"<b>\"]; objects = [3]; sum = 6 }"
    );
}

#[test]
fn export_of_everything_a_directory_shares() {
    let files = [
        ("/proj/mod.gcsl", "version = \"1\"\nexport pkgs/zlib"),
        ("/proj/pkgs/zlib/a.gcsl", "label = \"zlib-{version}\""),
        ("/proj/libs/all/a.gcsl", "export * from libs/base\nown = 1"),
        (
            "/proj/libs/base/a.gcsl",
            "base = 2\nfn twice(n: Int): Int { n * 2 }",
        ),
        (
            "/proj/main.gcsl",
            "import libs/all\n[all.own, all.base, all.twice(2)]",
        ),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "[1, 2, 4]");
    // Running the top directory's own file, whose export reads its names.
    assert_eq!(
        value(&files, "/proj/mod.gcsl"),
        "{ version = \"1\"; zlib = { label = \"zlib-1\" } }"
    );
}

#[test]
fn a_named_reexport_can_return_to_another_binding_in_the_same_directory() {
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/a/a.gcsl", "z = 42\nexport y as x from b"),
        ("/proj/b/b.gcsl", "export z as y from a"),
        ("/proj/main.gcsl", "import x from a\nx"),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "42");
}

#[test]
fn named_reexports_follow_long_chains_but_stop_at_a_repeated_binding() {
    let chain: Vec<_> = (0..96)
        .map(|i| {
            (
                format!("/proj/u{i}/a.gcsl"),
                format!("export x from u{}", i + 1),
            )
        })
        .collect();
    let mut files = vec![
        ("/proj/mod.gcsl", ""),
        (
            "/proj/main.gcsl",
            "import x from u0\nimport u0\n[x, u0.x, u0]",
        ),
    ];
    files.extend(
        chain
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str())),
    );
    files.push(("/proj/u96/a.gcsl", "x = 42"));
    assert_eq!(value(&files, "/proj/main.gcsl"), "[42, 42, { x = 42 }]");
    *files.last_mut().unwrap() = ("/proj/u96/a.gcsl", "export x from u0");
    let errors = failure(&files, "/proj/main.gcsl");
    assert!(errors.contains("declares no `x`"), "{errors}");
}

/// Directories that `export *` from each other share each other's names,
/// and so does one that exports from either, through both.
#[test]
fn export_of_everything_between_directories_in_a_circle() {
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/libs/a/a.gcsl", "export * from libs/b\nx = 1"),
        ("/proj/libs/b/a.gcsl", "export * from libs/a\ny = 2"),
        ("/proj/libs/c/a.gcsl", "export * from libs/a\nz = 3"),
        (
            "/proj/main.gcsl",
            "import libs/a\nimport libs/b\nimport libs/c\n[a.y, b.x, c.x, c.y, c.z]",
        ),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "[2, 1, 1, 2, 3]");
}

/// A directory that exports itself by name would hold its own object, a
/// value that needs itself, which is reported rather than made.
#[test]
fn a_directory_that_exports_itself_by_name() {
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/lib/deep/a.gcsl", "export lib/deep\nx = 1"),
        ("/proj/lib/a.gcsl", "import lib/deep\ny = deep.deep.deep"),
    ];
    insta::assert_snapshot!(failure(&files, "/proj/lib/a.gcsl"));
    // Running its own file, whose value holds what it exports.
    insta::assert_snapshot!(failure(&files, "/proj/lib/deep/a.gcsl"));
}

/// So would directories that each export the other by name, whether
/// side by side or one above the other.
#[test]
fn directories_that_export_each_other_by_name() {
    let beside = [
        ("/proj/mod.gcsl", ""),
        ("/proj/libs/a/a.gcsl", "export libs/b\nx = 1"),
        ("/proj/libs/b/a.gcsl", "export libs/a\ny = 2"),
        ("/proj/main.gcsl", "import libs/a\na.b.y"),
    ];
    insta::assert_snapshot!(failure(&beside, "/proj/main.gcsl"));
    let above = [
        ("/proj/mod.gcsl", ""),
        ("/proj/lib/a.gcsl", "export lib/deep\nx = 1"),
        ("/proj/lib/deep/a.gcsl", "export lib\ny = 2"),
        ("/proj/main.gcsl", "import lib\nlib"),
    ];
    insta::assert_snapshot!(failure(&above, "/proj/main.gcsl"));
    // One below that holds the directory above as a value of its own.
    let held = [
        ("/proj/mod.gcsl", ""),
        ("/proj/lib/a.gcsl", "export lib/deep\nx = 1"),
        ("/proj/lib/deep/a.gcsl", "import lib\nw = lib"),
        ("/proj/main.gcsl", "import lib\nlib"),
    ];
    insta::assert_snapshot!(failure(&held, "/proj/main.gcsl"));
    // One that exports everything another shares, which exports it by
    // name.
    let through = [
        ("/proj/mod.gcsl", ""),
        ("/proj/libs/a/a.gcsl", "export * from libs/b\nx = 1"),
        ("/proj/libs/b/a.gcsl", "export libs/a\ny = 2"),
        ("/proj/main.gcsl", "import libs/a\na"),
    ];
    insta::assert_snapshot!(failure(&through, "/proj/main.gcsl"));
}

/// What is wrong with an `export` is reported once, when the directory's
/// object is made, however many places read the object: in statements,
/// in definitions, in a lambda or in a loop.
#[test]
fn a_wrong_export_is_reported_once_however_often_it_is_read() {
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/lib/other/a.gcsl", "z = 3"),
        ("/proj/lib/a.gcsl", "export w from lib/other\nx = 1"),
        (
            "/proj/main.gcsl",
            "import lib\nfn one() { lib }\nfn two() { lib }\nf = () => lib\na = lib\nb = lib\nfor _i in [1, 2] { lib }\n[one(), two(), f(), a, b, lib.x]",
        ),
    ];
    insta::assert_snapshot!(failure(&files, "/proj/main.gcsl"));
    let checked = gcsl2::check_module(
        &mut SourceMap::new(),
        Arc::new(host(&files)),
        &Options::new(),
        &Sequential,
        "/proj".as_ref(),
    )
    .unwrap();
    assert_eq!(checked.diagnostics.len(), 1, "{:?}", checked.diagnostics);
    // Running a file of the directory, whose own value is made, and whose
    // object is read while it is being checked.
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/lib/other/a.gcsl", "z = 3"),
        ("/proj/lib/a.gcsl", "export w from lib/other\nx = 1"),
        (
            "/proj/lib/b.gcsl",
            "import lib\nfn one(): Int { lib.x }\ny = lib",
        ),
    ];
    insta::assert_snapshot!(failure(&files, "/proj/lib/a.gcsl"));
}

#[test]
fn checking_a_method_keeps_the_fields_of_its_default_receiver() {
    let source = "let obj = { ...{ x = 7 }; y = 3; fn total(): Int { this.x + y }; base = total() }
let copy = { ...obj; x = 11; y = 6 }
[obj.base, copy.total()]";
    let files = [("/proj/mod.gcsl", ""), ("/proj/main.gcsl", source)];
    assert_eq!(value(&files, "/proj/main.gcsl"), "[10, 17]");
    let wrong = source.replace("total(): Int", "total(): String");
    let files = [("/proj/mod.gcsl", ""), ("/proj/main.gcsl", wrong.as_str())];
    let reports = each_request(&files, &["/proj/main.gcsl"]);
    assert!(reports[0].1.contains("the result is declared as `String`"));
    for (request, report) in &reports[1..] {
        assert_eq!(report, &reports[0].1, "{request}");
    }
}

/// A definition of a directory above, checked in place from one below,
/// can read a name the directory above imports from the one below, whose
/// scope is put aside meanwhile.
#[test]
fn a_definition_checked_from_below_reads_through_an_import_of_below() {
    let files = [
        (
            "/proj/mod.gcsl",
            "export * from lib/deep\nfn up(): Int { other.down() }",
        ),
        (
            "/proj/lib/deep/a.gcsl",
            "export lib/other\nfn here(): Int { up() }\nx = here()",
        ),
        ("/proj/lib/other/a.gcsl", "fn down(): Int { 1 }"),
    ];
    let checked = gcsl2::check_module(
        &mut SourceMap::new(),
        Arc::new(host(&files)),
        &Options::new(),
        &Sequential,
        "/proj".as_ref(),
    )
    .unwrap();
    assert_eq!(checked.diagnostics, []);
    assert_eq!(
        value(&files, "/proj/lib/deep/a.gcsl"),
        "{ other = { down = <fn down> }; here = <fn here>; x = 1 }"
    );
}

/// A directory that exports everything it shares, or its own name under
/// another, adds nothing that holds itself. Exporting everything it
/// shares adds nothing at all, and is warned about.
#[test]
fn a_directory_that_exports_from_itself() {
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/lib/other/a.gcsl", "z = 3"),
        (
            "/proj/lib/deep/a.gcsl",
            "export * from lib/deep\nexport z from lib/other\nexport x as w from lib/deep\nx = 1",
        ),
        (
            "/proj/main.gcsl",
            "import lib/deep\n[deep.x, deep.z, deep.w, deep]",
        ),
    ];
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, &files, "/proj/main.gcsl");
    assert_eq!(
        outcome.value.map(|value| value.to_string()).as_deref(),
        Some("[1, 3, 1, { w = 1; z = 3; x = 1 }]")
    );
    insta::assert_snapshot!(render(&outcome.diagnostics, &sources, Color::Never));
}

/// A directory, or a script inside it, can import the directory, and use
/// its names and its object.
#[test]
fn a_directory_that_imports_itself() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/lib/a.gcsl",
            "import lib\nx = 1\nfn f(): Int { lib.x }\nfn g(): Int { lib.f() }",
        ),
        ("/proj/lib/tool.gcsls", "import lib\n[lib.g(), lib == lib]"),
        ("/proj/main.gcsl", "import lib\n[lib.g(), lib, lib == lib]"),
    ];
    assert_eq!(
        value(&files, "/proj/main.gcsl"),
        "[1, { x = 1; f = <fn f>; g = <fn g> }, true]"
    );
    assert_eq!(value(&files, "/proj/lib/tool.gcsls"), "[1, true]");
}

#[test]
fn relative_imports_keep_unmatched_parents_but_stop_at_a_root() {
    let files = [
        (
            "main.gcsls",
            "import \"./lib\" as near\nimport \"../../lib\" as far\n[near.answer, far.answer]",
        ),
        ("lib/mod.gcsl", "answer = 1"),
        ("../../lib/mod.gcsl", "answer = 2"),
        ("/app/main.gcsls", "import \"../../lib\"\nlib.answer"),
        ("/lib/mod.gcsl", "answer = 3"),
    ];
    assert_eq!(value(&files, "main.gcsls"), "[1, 2]");
    assert_eq!(value(&files, "/app/main.gcsls"), "3");
    assert_eq!(
        target(&files, "../sub/../../lib/mod.gcsl"),
        Target::Member {
            top: "../../lib".into(),
            directory: "../../lib".into(),
        }
    );
    assert_eq!(
        target(&files, "/../lib/mod.gcsl"),
        target(&files, "/lib/mod.gcsl")
    );
}

#[test]
fn relative_module_membership_does_not_follow_parent_entries_or_roots() {
    use std::path::Path;

    let files = [
        ("mod.gcsl", "x = 1"),
        ("sub/member.gcsl", "y = 2"),
        ("../outside.gcsl", "x = 3"),
        ("/absolute.gcsl", "x = 4"),
    ];
    let parse = |host: MemoryHost, path: &str| {
        gcsl2::parse_module(
            &mut SourceMap::new(),
            Arc::new(host),
            &Options::new(),
            &Sequential,
            path.as_ref(),
        )
    };
    let module = parse(host(&files), ".").unwrap();
    let paths: Vec<_> = module
        .files
        .iter()
        .map(|file| file.path.as_path())
        .collect();
    assert_eq!(paths, [Path::new("mod.gcsl"), Path::new("sub/member.gcsl")]);
    assert_eq!(
        target(&files, "../outside.gcsl"),
        Target::Alone { module: None }
    );
    // An empty parent or root cannot be a file of the local module.
    for path in ["..", "/"] {
        let missing = parse(host(&files[..1]), path).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    }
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
        Arc::new(host),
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

/// A host that finds a module as the command does: as any directory of
/// the module's name, here under `/libs`, whether or not it holds a marker
/// file.
struct ByPath(MemoryHost);

impl gcsl2::Files for ByPath {
    fn read_dir(&self, path: &std::path::Path) -> std::io::Result<Vec<gcsl2::DirEntry>> {
        self.0.read_dir(path)
    }

    fn read_file(&self, path: &std::path::Path) -> std::io::Result<String> {
        self.0.read_file(path)
    }

    fn find_module(
        &self,
        name: &str,
        _importer: Option<&std::path::Path>,
    ) -> Option<std::path::PathBuf> {
        let dir = std::path::Path::new("/libs").join(name);
        self.0.read_dir(&dir).is_ok().then_some(dir)
    }
}

#[test]
fn a_quoted_path_names_a_directory_inside_a_module_found_by_its_path() {
    let library = [
        ("/proj/mod.gcsl", ""),
        ("/libs/github.com/ada/words/mod.gcsl", "suffix = \"s\""),
        (
            "/libs/github.com/ada/words/plurals/plurals.gcsl",
            "fn plural(word: String): String { word + suffix }",
        ),
        (
            "/libs/github.com/ada/words/plurals/odd/odd.gcsl",
            "mice = \"mice\"",
        ),
        ("/libs/github.com/ada/loose/part/part.gcsl", "x = 1"),
    ];
    let run = |program: &str| {
        let mut files = library.to_vec();
        files.push(("/proj/main.gcsl", program));
        let mut sources = SourceMap::new();
        let outcome = run_file(
            &mut sources,
            Arc::new(ByPath(host(&files))),
            &Options::new(),
            "/proj/main.gcsl".as_ref(),
        )
        .expect("the file can be read");
        let report = render(&outcome.diagnostics, &sources, Color::Never);
        (outcome.value.map(|value| value.to_string()), report)
    };
    // The host finds the directory inside the module too, which holds no
    // marker file. The module is the longest start of the path that does.
    for (program, expected) in [
        (
            "import \"github.com/ada/words/plurals\"\nplurals.plural(\"cat\")",
            "\"cats\"",
        ),
        (
            "import mice from \"github.com/ada/words/plurals/odd\"\nmice",
            "\"mice\"",
        ),
        ("import \"github.com/ada/words\"\nwords.suffix", "\"s\""),
    ] {
        let (value, report) = run(program);
        assert_eq!(value.as_deref(), Some(expected), "{program}\n{report}");
        assert!(report.is_empty(), "{program}\n{report}");
    }
    for (program, expected) in [
        (
            "import \"github.com/ada/words/singulars\"\nsingulars",
            "the module `github.com/ada/words` has no directory `singulars`",
        ),
        // No start of the path holds a marker file: the report is of the
        // longest, as it is when the host finds only that one.
        (
            "import \"github.com/ada/loose/part\"\npart",
            "the module `github.com/ada/loose/part` has no marker file",
        ),
    ] {
        let (value, report) = run(program);
        assert_eq!(value, None, "{program}");
        assert!(report.contains(expected), "{program}\n{report}");
    }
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
fn qualified_generic_types_share_lookup_for_annotations_values_and_construction() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/util/a.gcsl",
            "type Pair<T> = distinct { left: T; right: T }\nsize = 2",
        ),
        (
            "/proj/api/a.gcsl",
            "export util\nexport Pair as Duo from util",
        ),
        (
            "/proj/main.gcsl",
            "import api as lib
import util
fn left(pair: lib.Duo<Int>): Int { pair.left }
let pair: util.Pair<Int> = lib.util.Pair<Int>{ left = 1; right = 2 }
let nested = lib.Duo<List<Int>>{ left = [1]; right = [2] }
[left(pair), nested.right, util.Pair<Int> == lib.Duo<Int>, pair is lib.util.Pair<Int>, util.size < 3]",
        ),
    ];
    assert_eq!(
        value(&files, "/proj/main.gcsl"),
        "[1, [2], true, true, true]"
    );
}

#[test]
fn an_imported_trait_keeps_its_arguments_on_a_bounded_enum() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/util/a.gcsl",
            "type Source<T> = trait { fn first(): T }",
        ),
        (
            "/proj/main.gcsl",
            "import util
type E = enum util.Source<Int>
type E::A = Int
impl util.Source<Int> for E::A { fn first(): Int { 3 } }
let x: E = E::A{ 1 }
[typeof x.first(), x.first()]",
        ),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "[Int, 3]");
}

#[test]
fn qualified_generic_types_enforce_visibility_and_constraints() {
    for (expression, expected) in [
        ("util.Hidden<Int>", "declares no type `Hidden`"),
        ("util.Secret<Int>{ value = 3 }", "is sealed"),
        ("util.Box<Int, String>", "takes one type"),
        ("util.Box<String>", "must fit inside `Int`"),
        ("let b: util.Box<String> = 1", "must fit inside `Int`"),
        ("util.Box<String>{ value = 3 }", "must fit inside `Int`"),
    ] {
        let main = format!("import util\n{expression}");
        let files = [
            ("/proj/mod.gcsl", ""),
            (
                "/proj/util/a.gcsl",
                "let type Hidden<T> = distinct T
type Secret<T> = sealed distinct { value: T }
type Box<T: Int> = distinct { value: T }",
            ),
            ("/proj/main.gcsl", &main),
        ];
        let message = failure(&files, "/proj/main.gcsl");
        assert!(message.contains(expected), "{expression}\n{message}");
    }
}

#[test]
fn an_incomplete_qualified_type_reports_an_error() {
    for partial in [
        "util.Pair<",
        "util.Pair<>",
        "util.Pair<List<Int>",
        "util.Pair<Int>{",
    ] {
        let main = format!("import util\n{partial}");
        let files = [
            ("/proj/mod.gcsl", ""),
            (
                "/proj/util/a.gcsl",
                "type Pair<T> = distinct { left: T; right: T }",
            ),
            ("/proj/main.gcsl", &main),
        ];
        assert!(!failure(&files, "/proj/main.gcsl").is_empty(), "{partial}");
    }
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
fn definitions_that_call_each_other_across_directories_throw_what_each_throws() {
    // `odd` throws a message itself, and, through `even`, `Error::A`, which
    // a `catch` of messages alone does not handle, whichever of the two is
    // checked first. Before they were checked as a group, `odd` checked
    // inside `even` saw nothing of what `even` throws.
    let files = |run: &str| {
        [
            ("/proj/mod.gcsl", ""),
            (
                "/proj/a/a.gcsl",
                "import b\nfn even(n: Int): Bool { if n == 0 { throw Error::A{} } else { b.odd(n - 1) } }",
            ),
            (
                "/proj/b/b.gcsl",
                "import a\nfn odd(n: Int): Bool { if n == 0 { throw \"x\" } else { a.even(n - 1) } }",
            ),
            ("/proj/main.gcsl", run.to_owned().leak()),
        ]
    };
    let caught = "x = try b.odd(1) catch err { Error::Message => \"m\" }";
    for first in ["", "y = a.even(3)\n"] {
        let run = format!("import a\nimport b\n{first}{caught}");
        let shown = failure(&files(&run), "/proj/main.gcsl");
        assert!(
            shown.contains("this `catch` does not handle every error"),
            "{shown}"
        );
    }
    let run = "import b\ntry b.odd(1) catch err { Error::Message => \"m\"; Error::A => \"a\" }";
    assert_eq!(value(&files(run), "/proj/main.gcsl"), "\"a\"");
}

#[test]
fn directories_whose_values_read_each_other_without_a_value_needing_itself() {
    // `a` reads `b.y`, and `b` reads `a.x`, but no value needs itself:
    // whichever file runs, each value is made after those it needs. Until
    // top-level statements were answered one at a time, a run of `b`
    // reported `y` as "used before its value is made".
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/a/a.gcsl", "import b\nx = 1\nz = b.y + 1"),
        ("/proj/b/b.gcsl", "import a\ny = a.x + 1"),
        ("/proj/run.gcsls", "import a\nimport b\n[a.z, b.y]"),
    ];
    assert_eq!(value(&files, "/proj/a/a.gcsl"), "{ x = 1; z = 3 }");
    assert_eq!(value(&files, "/proj/b/b.gcsl"), "{ y = 2 }");
    assert_eq!(value(&files, "/proj/run.gcsls"), "[3, 2]");
}

#[test]
fn directories_whose_values_need_each_other_are_reported() {
    // `x` needs `y`, which needs `x`: reported, from either file.
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/a/a.gcsl", "import b\nx = b.y"),
        ("/proj/b/b.gcsl", "import a\ny = a.x"),
    ];
    for path in ["/proj/a/a.gcsl", "/proj/b/b.gcsl"] {
        let shown = failure(&files, path);
        assert!(
            shown.contains("is used before its value is made"),
            "{path}: {shown}"
        );
    }
}

/// What each request reports of the module of `files` at `/proj`: a run
/// of each of `runs`, which a check of the file must agree with, and a
/// check and an analysis of the module, each on one thread and on four.
fn each_request(files: &[(&str, &str)], runs: &[&str]) -> Vec<(String, String)> {
    let mut reported = Vec::new();
    for path in runs {
        let mut sources = SourceMap::new();
        let outcome = run(&mut sources, files, path);
        reported.push((
            format!("run {path}"),
            render(&outcome.diagnostics, &sources, Color::Never),
        ));
    }
    for (threads, jobs) in [("1", &Sequential as &dyn gcsl2::Jobs), ("4", &Threads)] {
        let mut sources = SourceMap::new();
        let checked = gcsl2::check_module(
            &mut sources,
            Arc::new(host(files)),
            &Options::new(),
            jobs,
            "/proj".as_ref(),
        )
        .unwrap();
        reported.push((
            format!("check_module on {threads}"),
            render(&checked.diagnostics, &sources, Color::Never),
        ));
        let mut sources = SourceMap::new();
        let analysis = gcsl2::analyze_module(
            &mut sources,
            Arc::new(host(files)),
            &Options::new(),
            jobs,
            "/proj".as_ref(),
        )
        .unwrap();
        reported.push((
            format!("analyze_module on {threads}"),
            render(&analysis.diagnostics, &sources, Color::Never),
        ));
    }
    reported
}

#[test]
fn cyclic_units_keep_each_files_value_and_previous_statement() {
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/a/a.gcsl", "import b\nx = 1\nz = b.y + 1\n-2"),
        ("/proj/a/value.gcsl", "100"),
        ("/proj/b/b.gcsl", "import a\ny = a.x + 1"),
    ];
    for (request, shown) in each_request(&files, &["/proj/a/a.gcsl", "/proj/b/b.gcsl"]) {
        assert_eq!(
            shown.matches("this value is never used").count(),
            1,
            "{request}: {shown}"
        );
        assert!(
            shown.contains("a block that has fields"),
            "{request}: {shown}"
        );
        assert!(shown.contains("to subtract"), "{request}: {shown}");
    }
}

#[test]
fn directories_that_read_each_other_through_a_definition() {
    // `a`'s `z` calls `h`, which reads `b.y`, which reads `a.x`: no value
    // needs itself, whichever file runs, as when `z` reads `b.y` itself.
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/a/a.gcsl",
            "import b\nx = 1\nfn h(): Int { b.y + 1 }\nz = h()",
        ),
        ("/proj/b/b.gcsl", "import a\ny = a.x + 1"),
    ];
    for (request, shown) in each_request(&files, &["/proj/a/a.gcsl", "/proj/b/b.gcsl"]) {
        assert_eq!(shown, "", "{request}");
    }
    assert_eq!(
        value(&files, "/proj/a/a.gcsl"),
        "{ x = 1; h = <fn h>; z = 3 }"
    );
    assert_eq!(value(&files, "/proj/b/b.gcsl"), "{ y = 2 }");
    // `z` calls `h`, which reads `b.y`, which reads `a.z`: `z` needs
    // itself, reported by every request.
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/a/a.gcsl",
            "import b\nfn h(): Int { b.y + 1 }\nz = h()",
        ),
        ("/proj/b/b.gcsl", "import a\ny = a.z + 1"),
    ];
    for (request, shown) in each_request(&files, &["/proj/a/a.gcsl", "/proj/b/b.gcsl"]) {
        assert!(
            shown.contains("is used before its value is made"),
            "{request}: {shown}"
        );
    }
}

#[test]
fn a_value_that_needs_itself_through_its_directory_is_reported_by_each_request() {
    // `v` needs `f`, which reads `v` through the directory's object: a
    // value that needs itself, in one directory. Checking the module
    // reports it as running and checking the file do, on one thread and
    // on several, whatever another file reads of the directory.
    for top in ["", "import lib\nx = lib.v"] {
        let files = [
            ("/proj/mod.gcsl", top),
            (
                "/proj/lib/a.gcsl",
                "import lib\nfn f(): Int { lib.v + 1 }\nv = f()",
            ),
        ];
        let shown = failure(&files, "/proj/lib/a.gcsl");
        assert!(
            shown.contains("`v` is used before its value is made"),
            "{shown}"
        );
        for jobs in [&Sequential as &dyn gcsl2::Jobs, &Threads] {
            let mut sources = SourceMap::new();
            let checked = gcsl2::check_module(
                &mut sources,
                Arc::new(host(&files)),
                &Options::new(),
                jobs,
                "/proj".as_ref(),
            )
            .unwrap();
            let module = render(&checked.diagnostics, &sources, Color::Never);
            assert!(
                module.contains("`v` is used before its value is made"),
                "{module}"
            );
        }
    }
    // Directories whose values read each other, where no value needs
    // itself, are still not reported.
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/a/a.gcsl", "import b\nx = 1\nz = b.y + 1"),
        ("/proj/b/b.gcsl", "import a\ny = a.x + 1"),
    ];
    for jobs in [&Sequential as &dyn gcsl2::Jobs, &Threads] {
        let checked = gcsl2::check_module(
            &mut SourceMap::new(),
            Arc::new(host(&files)),
            &Options::new(),
            jobs,
            "/proj".as_ref(),
        )
        .unwrap();
        assert_eq!(checked.diagnostics, []);
    }
}

#[test]
fn a_marker_can_list_dependencies_before_the_host_fetches_them() {
    let files = [
        (
            "/proj/mod.gcsl",
            "import \"packages/tool\"\nimport local/missing as local\n\
             import Name, version from \"other\"\n\
             dependencies = [\"packages/tool\", \"other\"]",
        ),
        ("/proj/sub/a.gcsl", "fn f() { import \"./future\"; 1 }"),
    ];
    assert_eq!(
        value(&files, "/proj/mod.gcsl"),
        "{ dependencies = [\"packages/tool\", \"other\"] }"
    );
    for (request, report) in each_request(&files, &["/proj/mod.gcsl"]) {
        assert!(report.is_empty(), "{request}: {report}");
    }
}

#[test]
fn missing_targets_are_reported_once_at_the_path_when_a_name_is_needed() {
    for source in [
        "import \"unfetched\" as dep\nfn a() { dep }\nfn b() { dep.x }\n[a(), b()]",
        "import a, b as c from \"unfetched\"\n[a, c, a]",
        "import T from \"unfetched\"\nfn read(v: T) { v }\nread",
        "import T from \"unfetched\"\nT::A{}",
        "import x from \"unfetched\"\nproperty wait(n: Int)\n#[wait(x)]\nfn f() { 1 }\nf()",
        "import \"unfetched\"\nfn read(v: unfetched.T) { v }\nread",
        "fn read() { import value from \"unfetched\"; value }\nread()",
        "import timeout from \"unfetched\"\n#[timeout(4)]\nfn f() { 1 }\nf()",
        "import test from \"unfetched\"\ntest boots() { 1 }",
        "import test@boots from \"unfetched\"\ntest@boots()",
    ] {
        let files = [("/proj/mod.gcsl", ""), ("/proj/main.gcsl", source)];
        for (request, report) in each_request(&files, &["/proj/main.gcsl"]) {
            assert_eq!(
                report.matches("there is no module named").count(),
                1,
                "{request}: {source}\n{report}"
            );
            assert!(
                !report.contains("must be a constant"),
                "{request}: {source}\n{report}"
            );
            assert!(
                report.contains("main.gcsl:1:"),
                "{request}: {source}\n{report}"
            );
        }
    }
}

#[test]
fn paths_that_lead_nowhere_are_reported() {
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/lib/helpers/a.gcsl", "x = 1"),
        (
            "/proj/main.gcsl",
            "import lib.helpers\nimport lib/nothing\nimport \"./missing\"\nimport \"no/such/module\"\nimport pkgs/*\n[nothing, missing, module]",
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
fn imports_of_every_member_are_not_built() {
    // `build@zlib`, a definition of a kind, is imported by its kinded key;
    // nothing reads it, so that it is not shared is not reported.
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
fn dotted_declarations_count_implied_objects_towards_check_depth() {
    let entry = "/proj/main.gcsl";
    let short = format!("{}leaf = 1", "a.".repeat(128));
    let nested = value(&[(entry, &short)], entry);
    assert_eq!(nested.matches("a = ").count(), 128);
    assert!(nested.contains("leaf = 1"));

    let deep = format!("{}leaf = 1\na.other = 2", "a.".repeat(4096));
    let error = failure(&[(entry, &deep)], entry);
    assert_eq!(error.matches("nested too deeply to check").count(), 1);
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
    assert!(
        gcsl2_failure("mut dev.x = 1")
            .starts_with("error: a part of a dotted declaration cannot be `mut`")
    );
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

/// The rendered warnings for running the file at `path` of `files`, which
/// must run.
fn warnings(files: &[(&str, &str)], path: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run_file(
        &mut sources,
        Arc::new(host(files)),
        &Options::new(),
        path.as_ref(),
    )
    .expect("the file can be read");
    let rendered = render(&outcome.diagnostics, &sources, Color::Never);
    assert!(
        outcome.value.is_some(),
        "running `{path}` should succeed:\n{rendered}"
    );
    rendered
}

#[test]
fn an_impl_elsewhere_is_found_where_its_directory_is_in_scope() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/ext/a.gcsl",
            "impl Int { fn twice(): Int { this * 2 } }",
        ),
        // Below the extension's directory, and where it is imported, the
        // method is found.
        ("/proj/ext/sub/b.gcsl", "3.twice()"),
        ("/proj/main.gcsl", "import ext\n4.twice()"),
        // Elsewhere it is not.
        ("/proj/other.gcsl", "import ext\nx = 1"),
        ("/proj/elsewhere/c.gcsl", "5.twice()"),
    ];
    assert_eq!(value(&files, "/proj/ext/sub/b.gcsl"), "6");
    assert_eq!(value(&files, "/proj/main.gcsl"), "8");
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/ext/a.gcsl",
            "impl Int { fn twice(): Int { this * 2 } }",
        ),
        (
            "/proj/elsewhere/c.gcsl",
            "import \"../ext\" as unused\n5.twice()",
        ),
        ("/proj/elsewhere/d.gcsl", "x = 1"),
    ];
    // `d` does not import `ext`, but its directory's file `c` does: the
    // method is found only in `c`.
    assert_eq!(value(&files, "/proj/elsewhere/c.gcsl"), "10");
    insta::assert_snapshot!(failure(
        &[
            ("/proj/mod.gcsl", ""),
            (
                "/proj/ext/a.gcsl",
                "impl Int { fn twice(): Int { this * 2 } }"
            ),
            ("/proj/elsewhere/c.gcsl", "import ext\nx = 1"),
            ("/proj/elsewhere/d.gcsl", "5.twice()"),
        ],
        "/proj/elsewhere/d.gcsl"
    ));
}

#[test]
fn an_impl_with_its_type_is_found_everywhere() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/types/a.gcsl",
            "type Version = distinct String\nimpl Version { fn major(): String { \"{this}\" } }\nv = Version{ \"2\" }",
        ),
        // `main` imports `types`, but `pass` is given a version without it.
        (
            "/proj/main.gcsl",
            "import types\nimport pass from other\npass(types.v)",
        ),
        ("/proj/other/b.gcsl", "fn pass(v: Any): Any { v }"),
        ("/proj/main2.gcsl", "import v from types\nv.major()"),
    ];
    assert_eq!(value(&files, "/proj/main2.gcsl"), "\"2\"");
}

#[test]
fn a_types_own_method_wins_over_an_extension() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/types/a.gcsl",
            "type Version = distinct String\nimpl Version { fn label(): String { \"own\" } }\nv = Version{ \"2\" }",
        ),
        (
            "/proj/ext/b.gcsl",
            "import types\nimpl types.Version { fn label(): String { \"extension\" } }",
        ),
        (
            "/proj/main.gcsl",
            "import types\nimport ext\ntypes.v.label()",
        ),
    ];
    insta::assert_snapshot!(warnings(&files, "/proj/main.gcsl"));
    assert!(warnings(&files, "/proj/main.gcsl").contains("hidden"));
}

#[test]
fn two_extensions_in_scope_clash_at_the_call() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/a/a.gcsl",
            "impl Int { fn twice(): Int { this * 2 } }",
        ),
        (
            "/proj/b/b.gcsl",
            "impl Int { fn twice(): Int { this + this } }",
        ),
        ("/proj/one/a.gcsl", "import a\n1.twice()"),
        ("/proj/both/a.gcsl", "import a\nimport b\n1.twice()"),
    ];
    assert_eq!(value(&files, "/proj/one/a.gcsl"), "2");
    insta::assert_snapshot!(failure(&files, "/proj/both/a.gcsl"));
}

#[test]
fn an_enum_member_elsewhere_is_found_where_its_directory_is_imported() {
    let files = [
        ("/proj/mod.gcsl", "type Shape = enum { [String]: Any }"),
        ("/proj/shapes/a.gcsl", "type Shape::Square = { side: Int }"),
        (
            "/proj/main.gcsl",
            "import shapes\nlet s: Shape::Square = Shape::Square{ side = 2 }\ns.side",
        ),
        ("/proj/other/a.gcsl", "x = Shape::Square{ side = 2 }"),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "2");
    insta::assert_snapshot!(failure(&files, "/proj/other/a.gcsl"));
}

#[test]
fn an_error_declared_elsewhere_names_the_directory_to_import() {
    let square = "type Error::TooSmall = { side: Int }
fn square(side: Int): Int throws Error::TooSmall {
    if side < 1 { throw Error::TooSmall{ side = side } }
    side * side
}";
    let caught = "try area(0) catch err { Error::TooSmall => 0 }";
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/shapes/a.gcsl", square),
        (
            "/proj/areas/a.gcsl",
            "import square from shapes\nfn area(side: Int): Int { square(side) }",
        ),
        (
            "/proj/with/a.gcsl",
            &format!("import area from areas\nimport shapes\n{caught}"),
        ),
        (
            "/proj/without/a.gcsl",
            &format!("import area from areas\n{caught}"),
        ),
        (
            "/proj/standard/a.gcsl",
            "import parse from \"json\"\ntry parse(\"1\") catch err { Error::Syntax => 0; else => 1 }",
        ),
    ];
    assert_eq!(value(&files, "/proj/with/a.gcsl"), "0");
    insta::assert_snapshot!(failure(&files, "/proj/without/a.gcsl"));
    // A standard module is imported by its quoted name.
    let standard = failure(&files, "/proj/standard/a.gcsl");
    for expected in [
        "`Error::Syntax` is declared in `data`, which this file does not import",
        "add `import \"data\"` to name it here",
    ] {
        assert!(standard.contains(expected), "{standard}");
    }
    // So is a directory of another module, by its module's name and its
    // path inside that.
    let odd = "type Error::Odd = { word: String }
fn plural(word: String): String throws Error::Odd {
    if word == \"\" { throw Error::Odd{ word = word } }
    word + \"s\"
}";
    let library = [
        ("/proj/mod.gcsl", ""),
        ("/libs/words/mod.gcsl", ""),
        ("/libs/words/plurals/a.gcsl", odd),
        (
            "/proj/forms/a.gcsl",
            "import plural from \"github.com/ada/words/plurals\"
fn form(word: String): String throws Error::Odd { plural(word) }",
        ),
        (
            "/proj/main.gcsl",
            "import form from forms\ntry form(\"\") catch err { Error::Odd => \"none\" }",
        ),
    ];
    let mut sources = SourceMap::new();
    let host = host(&library).with_module("github.com/ada/words", "/libs/words");
    let outcome = run_file(
        &mut sources,
        Arc::new(host),
        &Options::new(),
        "/proj/main.gcsl".as_ref(),
    )
    .expect("the file can be read");
    let report = render(&outcome.diagnostics, &sources, Color::Never);
    for expected in [
        "`Error::Odd` is declared in `github.com/ada/words/plurals`, which this file does not",
        "add `import \"github.com/ada/words/plurals\"` to name it here",
    ] {
        assert!(report.contains(expected), "{report}");
    }
}

#[test]
fn a_sealed_type_is_made_only_in_its_directory() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/types/a.gcsl",
            "type Version = sealed distinct String\nfn Version(text: String): Version {\n    assert text != \"\", \"a version cannot be empty\"\n    Version{ text }\n}",
        ),
        (
            "/proj/main.gcsl",
            "import types\nlet v = types.Version(\"1.3\")\nv",
        ),
        ("/proj/bad/a.gcsl", "import types\ntypes.Version{ \"1.3\" }"),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "Version{ \"1.3\" }");
    insta::assert_snapshot!(failure(&files, "/proj/bad/a.gcsl"));
    insta::assert_snapshot!(gcsl2_failure("type Size = sealed Int"));
}

#[test]
fn a_constructor_attaches_to_the_private_type_of_its_own_file() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/lib/a.gcsl",
            "let type T = distinct Int\nlet fn T(n: Int): T { T{ n + 1 } }\na = T(1)",
        ),
        (
            "/proj/lib/b.gcsl",
            "let type T = distinct Int\nlet fn T(n: Int): T { T{ n + 2 } }\nb = T(1)",
        ),
        ("/proj/main.gcsl", "import lib\n[lib.a, lib.b]"),
        ("/proj/bad/a.gcsl", "import lib\nlib.T(1)"),
    ];
    assert_eq!(value(&files, "/proj/main.gcsl"), "[T{ 2 }, T{ 3 }]");
    assert!(failure(&files, "/proj/bad/a.gcsl").contains("declares no `T`"));
}

#[test]
fn a_function_of_a_types_name_elsewhere_hides_it() {
    let files = [
        ("/proj/mod.gcsl", "type Version = distinct String"),
        (
            "/proj/sub/a.gcsl",
            "fn Version(text: String): String { text }\nVersion(\"1\")",
        ),
    ];
    insta::assert_snapshot!(warnings(&files, "/proj/sub/a.gcsl"));
}

#[test]
fn a_hosts_prelude_can_import() {
    // A host's prelude is a module as the language's is: it imports a
    // standard module, and what its definitions read of it is there for
    // every file of its extension.
    let jig = Options::new().with_extension(gcsl2::Extension {
        name: "jig".into(),
        prelude: Some(
            "import \"io\"\nfn say(text: String) -> {} { io.stdout.write(text + \"!\\n\") }".into(),
        ),
        member: true,
    });
    let files = [("/proj/MOD.jig", ""), ("/proj/build.jig", "say(\"built\")")];
    let mut sources = SourceMap::new();
    let outcome = run_file(
        &mut sources,
        Arc::new(host(&files)),
        &jig,
        "/proj/build.jig".as_ref(),
    )
    .expect("the file can be read");
    assert!(
        outcome.diagnostics.is_empty(),
        "{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
    assert_eq!(outcome.stdout, "built!\n");
}

#[test]
fn a_hosts_extension_has_its_own_prelude_and_marker() {
    let jig = Options::new().with_extension(gcsl2::Extension {
        name: "jig".into(),
        prelude: Some(
            "fn step(name: String): String { \"step {name}\" }\nimpl Int { fn jobs(): Int { this * 2 } }".into(),
        ),
        member: true,
    });
    let files = [
        ("/proj/MOD.jig", "name = \"proj\""),
        ("/proj/build.jig", "[step(name), 4.jobs()]"),
        // A `.gcsl` file beside it does not get the host's prelude.
        ("/proj/plain/a.gcsl", "x = step(\"a\")"),
    ];
    let mut sources = SourceMap::new();
    let outcome = run_file(
        &mut sources,
        Arc::new(host(&files)),
        &jig,
        "/proj/build.jig".as_ref(),
    )
    .expect("the file can be read");
    assert!(
        outcome.diagnostics.is_empty(),
        "{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
    assert_eq!(
        outcome.value.map(|value| value.to_string()),
        Some("[\"step proj\", 8]".to_owned())
    );
    let mut sources = SourceMap::new();
    let outcome = run_file(
        &mut sources,
        Arc::new(host(&files)),
        &jig,
        "/proj/plain/a.gcsl".as_ref(),
    )
    .expect("the file can be read");
    insta::assert_snapshot!(render(&outcome.diagnostics, &sources, Color::Never));
    // Without the host, `MOD.jig` is no marker, and a `.jig` file stands
    // alone.
    let mut sources = SourceMap::new();
    let outcome = run_file(
        &mut sources,
        Arc::new(host(&files)),
        &Options::new(),
        "/proj/build.jig".as_ref(),
    )
    .expect("the file can be read");
    assert!(outcome.value.is_none());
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

/// Of a cycle of traits, each `impl`'s type the other, the one reported is
/// the one declared first: here `B`, since `a.gcsl` reads a name of
/// `b.gcsl`, whose statements are then declared before its own. Not the
/// first by place, which would be `A`.
#[test]
fn the_first_trait_declared_of_a_cycle_is_reported() {
    let files = [
        ("/proj/mod.gcsl", "z = 1"),
        (
            "/proj/a.gcsl",
            "x = y\ntype A = trait { fn f(): Int }\nimpl A for B { fn f(): Int { 1 } }",
        ),
        (
            "/proj/b.gcsl",
            "type B = trait { fn g(): Int }\nimpl B for A { fn g(): Int { 2 } }\ny = 1",
        ),
    ];
    let shown = failure(&files, "/proj/mod.gcsl");
    assert!(
        shown.contains("the `impl`s of `B` are for itself"),
        "{shown}"
    );
    assert!(!shown.contains("the `impl`s of `A`"), "{shown}");
}
