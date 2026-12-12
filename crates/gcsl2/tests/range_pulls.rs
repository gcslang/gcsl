//! A lazy list pulled from a range has the same contents, demand and
//! identities whether its next item goes through iterator dispatch or not.

use std::sync::Arc;

use gcsl2::{
    Answer, Bindings, Load, MemoryHost, OperationCall, Options, Program, Range, Sequential,
    SourceMap, Stop, Value, Want,
};
use gcsl2_check::{Declared, Modules, PRELUDE, PRELUDE_FILE, Unit, UnitFile, prelude_declarations};
use gcsl2_runtime::{Graph, Identity, Run, RunStop, count};

fn graph(text: &str, prelude: Option<&str>) -> Arc<Graph> {
    graph_with_extra(text, prelude, None)
}

fn graph_with_extra(text: &str, prelude: Option<&str>, extra: Option<&str>) -> Arc<Graph> {
    let mut sources = SourceMap::new();
    let file = sources.add("main.gcsl", text);
    let parse = gcsl2_syntax::parse(file, text);
    let language = sources.add("prelude.gcsl", prelude.unwrap_or(PRELUDE));
    let prelude = prelude.map_or_else(
        || PRELUDE_FILE.parse(language),
        |text| gcsl2_syntax::parse(language, text),
    );
    let mut modules = Modules::new();
    if let Some(extra) = extra {
        let more = sources.add("more.gcsl", extra);
        let more_parse = gcsl2_syntax::parse(more, extra);
        let declarations = prelude_declarations(&[(language, &prelude), (more, &more_parse)]);
        let library = modules.add(Unit {
            name: "prelude".into(),
            files: vec![
                UnitFile {
                    file: language,
                    parse: prelude.clone(),
                    prelude: None,
                },
                UnitFile {
                    file: more,
                    parse: more_parse,
                    prelude: None,
                },
            ],
            parent: None,
            directory: false,
            declarations: Some(Arc::new(declarations)),
            shared: None,
        });
        modules.set_prelude(library);
    }
    let unit = modules.add(Unit {
        name: String::new(),
        files: vec![UnitFile {
            file,
            parse,
            prelude: None,
        }],
        parent: None,
        directory: false,
        declarations: None,
        shared: None,
    });
    let declared = Arc::new(Declared::new(modules, (language, &prelude)));
    let checked = declared.check_program(unit, file, None);
    assert!(
        !checked.diagnostics.iter().any(|d| d.is_error()),
        "{:?}",
        checked.diagnostics
    );
    Arc::new(Graph::new(checked.program.unwrap()))
}

fn identities(graph: &Arc<Graph>) -> (String, Vec<Identity>, usize) {
    let root = graph.entry();
    let mut ids = vec![graph.identity(&root)];
    let before = count::calls();
    let RunStop::Finished(Ok(_)) = Run::for_value(graph.clone(), root.clone(), false).step() else {
        panic!("looking at the list failed")
    };
    ids.push(graph.contents_identity(&root).unwrap());
    let RunStop::Finished(Ok(value)) = Run::for_value(graph.clone(), root.clone(), true).step()
    else {
        panic!("completing the list failed")
    };
    ids.push(graph.contents_identity(&root).unwrap());
    let Value::List(list) = &value else {
        panic!("expected a list")
    };
    for i in 0..list.len().unwrap() {
        let item = list.lazy_item(i).unwrap();
        ids.push(graph.identity(&item));
        ids.push(graph.contents_identity(&item).unwrap());
    }
    (value.to_string(), ids, count::calls() - before)
}

#[test]
fn direct_range_pulls_match_dispatch_including_identities() {
    const STEP: &str = r#"let extern "builtin" fn rangeStep(range: Range, by: Int): Range?"#;
    for (source, expected) in [
        ("[...(1..5)]", "[1, 2, 3, 4]"),
        (
            r#"(rangeStep(8..=0, -3) ?? (abort "zero")).toList()"#,
            "[8, 5, 2]",
        ),
        ("(0..=0).toList()", "[0]"),
        ("(3..1).toList()", "[]"),
    ] {
        let source = format!("{STEP}\n{source}");
        let (shown, ids, direct) = identities(&graph(&source, None));
        // Parsing the same prelude as custom source leaves dispatch intact.
        let (other, other_ids, dispatched) = identities(&graph(&source, Some(PRELUDE)));
        assert_eq!(shown, expected);
        assert_eq!(shown, other);
        assert_eq!(ids, other_ids);
        assert!(direct < dispatched, "{source}: {direct} vs {dispatched}");
    }
}

#[test]
fn custom_preludes_keep_their_own_iterator_behavior() {
    for custom in [
        PRELUDE.replace("{ iterator.next() }", "{ none }"),
        PRELUDE.replace("{ rangeNext(this) }", "{ none }"),
    ] {
        assert_ne!(custom, PRELUDE);
        let (shown, _, _) = identities(&graph("[...(0..10)]", Some(&custom)));
        assert_eq!(shown, "[]");
    }
    // Even a bundled first file cannot vouch for other prelude files.
    let extra =
        Some("impl Iterator<Int> for Range { fn next(): [Int, Iterator<Int>]? { [99, []] } }");
    let same_source = |language| identities(&graph_with_extra("[...(0..3)]", language, extra));
    let bundled_first = same_source(None);
    assert!(bundled_first.2 > 0, "the iterator was dispatched");
    assert_eq!(bundled_first, same_source(Some(PRELUDE)));
}

#[test]
fn custom_pulls_and_distinct_ranges_are_dispatched() {
    for (source, expected) in [
        (
            r#"let extern "builtin" fn listPulled<S,T>(state: S, step: (S): [T,S]?): List<T>
fn pullNext(_r: Range): [Int, Range]? { none }
listPulled(0..3, pullNext)"#,
            "[]",
        ),
        (
            "type Mine = distinct Range
impl Iterator<Int> for Mine { fn next(): [Int, Iterator<Int>]? { [99, []] } }
Mine{0..3}.toList()",
            "[99]",
        ),
        (
            "type Switch = distinct Int
impl Iterator<Int> for Switch { fn next(): [Int, Iterator<Int>]? { [99, 1..4] } }
Switch{0}.toList()",
            "[99, 1, 2, 3]",
        ),
        (
            r#"(0..10 ** 100).map(i => if i > 4 { abort "late" } else { i }).take(3)"#,
            "[0, 1, 2]",
        ),
    ] {
        assert_eq!(identities(&graph(source, None)).0, expected);
    }
}

#[test]
fn linked_helpers_keep_their_own_dispatch() {
    let run = |end| {
        let files = MemoryHost::new()
            .with_file("/proj/mod.gcsl", "")
            .with_file(
                "/proj/lib/iter.gcsl",
                r#"let extern "builtin" fn listPulled<S,T>(state: S, step: (S): [T,S]?): List<T>
fn pullNext(_r: Range): [Int, Range]? { none }
fn own(r: Range): List<Int> { listPulled(r, pullNext) }
fn native(r: Range): List<Int> { [...r] }"#,
            )
            .with_file(
                "/proj/main.gcsl",
                format!(
                    "import lib\nlet r = (0..{end}).step(2)\n[lib.own(r), lib.native(r).len()]"
                ),
            );
        let before = count::calls();
        let outcome = gcsl2::run_file(
            &mut SourceMap::new(),
            Arc::new(files),
            &Options::new(),
            "/proj/main.gcsl".as_ref(),
        )
        .unwrap();
        assert!(outcome.diagnostics.is_empty(), "{:?}", outcome.diagnostics);
        assert_eq!(
            outcome.value.unwrap().to_string(),
            format!("[[], {}]", end / 2)
        );
        count::calls() - before
    };
    // Only the user helper needs a call, independent of the range size.
    let calls = run(2);
    assert!(calls > 0);
    assert_eq!(calls, run(200));
}

#[test]
fn open_ranges_keep_the_library_failure_and_trace() {
    for (start, end, message) in [
        (None, Some(2.into()), "the range has no start"),
        (Some(3.into()), None, "the range has no end"),
    ] {
        let bounds = Range {
            start,
            end,
            inclusive: false,
        };
        let mut bindings = Bindings::nothing();
        bindings.operation("test:read", move |_: &OperationCall<'_>| {
            Answer::Value(Value::Range(bounds.clone()))
        });
        let loaded = Program::load_text(
            Load {
                files: Arc::new(MemoryHost::new()),
                options: Options::new(),
                module_name: Some("test"),
                jobs: &Sequential,
                bindings,
            },
            "input.gcsls",
            "extern fn read(): Range\nread().toList()",
        );
        let program = loaded.program.unwrap();
        let Stop::Finished(Err(failure)) = program.request(Want::Complete(program.root())).run()
        else {
            panic!("an open range must fail")
        };
        assert!(failure.is_abort());
        assert_eq!(failure.diagnostic.message, message);
        let full = failure.full_diagnostic().primary.span;
        assert!(program.sources().file(full.file).text()[full.range].contains("fn rangeNext("));
        assert_eq!(
            program
                .sources()
                .file(failure.diagnostic.primary.span.file)
                .name(),
            "input.gcsls"
        );
    }
}
