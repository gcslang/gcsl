//! Compare the bundled recursive join with the same helper parsed as
//! host source. Keep the GCSL calls and demand sites in library traces.

#[path = "support/bundled.rs"]
mod bundled;

use std::sync::Arc;

use bundled::Source;
use gcsl2::{Bindings, Load, MemoryHost, Options, Program, Sequential, Stop, Value, View, Want};
use gcsl2_check::{PRELUDE_FILE, PRELUDE_LIBRARY, PreludeFile};
use gcsl2_runtime::{EvalError, Identity, Run, RunStop, count};

fn library() -> &'static PreludeFile {
    PRELUDE_LIBRARY
        .iter()
        .find(|part| part.name == "iterable.gcsl")
        .unwrap()
}

fn evaluate(
    source: &str,
    iterable: Source<'_>,
) -> (Identity, Result<(String, Identity), EvalError>) {
    let graph = bundled::graph(source, Source::Bundled(&PRELUDE_FILE), Some(iterable));
    let root = graph.entry();
    let recipe = graph.identity(&root);
    let RunStop::Finished(result) = Run::for_value(graph.clone(), root.clone(), true).step() else {
        panic!("no operations in this program");
    };
    assert_eq!(graph.identity(&root), recipe);
    (
        recipe,
        result.map(|value| (value.to_string(), graph.contents_identity(&root).unwrap())),
    )
}

#[test]
fn joining_keeps_the_same_recipe_contents_and_full_trace() {
    for source in [
        r#"([]: List<String>).join(throw "unused")"#,
        r#"["é"].join(throw "unused")"#,
        r#"["", "β", "", "", "a", "b", "", "c"].join("–")"#,
        r#"(0..57).filter(i => i % 3 == 0).map(i => [i, i + 1, i + 2].join()).join("/")"#,
        r#"let first: String = throw "first"
[first, "b", "c"].join(throw "separator")"#,
        r#"let later: String = throw "later"
["a", later, "c"].join(throw "separator")"#,
        r#"type Word = distinct Int
impl ToString for Word { fn toString(): String {
    if this == 26 { throw "bad word" } else { "word" }
} }
(0..37).map(i => Word{i}).join(" ")"#,
        r#"(0..19).map(i => if i == 11 { abort "stop" } else { i }).join(",")"#,
    ] {
        let (recipe, result) = evaluate(source, Source::Bundled(library()));
        let (reference, ordinary) = evaluate(source, Source::Text(library().text));
        assert_eq!(recipe, reference, "{source}");
        match (result, ordinary) {
            (Ok(a), Ok(b)) => assert_eq!(a, b, "{source}"),
            (Err(a), Err(b)) => {
                assert_eq!(a.kind, b.kind, "{source}");
                assert_eq!(a.span, b.span, "{source}");
                assert_eq!(a.trace, b.trace, "{source}");
            }
            results => panic!("{source}: {results:?}"),
        }
    }
}

#[test]
fn only_the_bundled_helper_skips_intermediate_cells() {
    // The last item makes the largest temporary. While computing it,
    // the right descent should hold no intermediate lists and slots.
    let source = r#"(0..128).map(i => if i == 127 { (0..256).join(",") } else { "x" }).join(",")"#;
    let run = |file| {
        let at = count::live();
        count::reset_peak();
        let (_, value) = evaluate(source, file);
        assert_eq!(count::live(), at);
        (value.unwrap(), count::peak() - at)
    };
    let (value, peak) = run(Source::Bundled(library()));
    let (other, full_peak) = run(Source::Text(library().text));
    assert_eq!(value, other);
    assert!(peak < full_peak, "{peak} vs {full_peak}");
    let custom = library().text.replace(
        r#"{ "" } else { step[0] }"#,
        r#"{ "" } else { step[0] + "!" }"#,
    );
    let (_, result) = evaluate(r#"[1, 2, 3, 4].join(",")"#, Source::Text(&custom));
    assert_eq!(result.unwrap().0, r#""1!,2!,3!,4!""#);
}

#[test]
fn a_join_can_wait_at_each_item_and_resume_in_another_request() {
    let mut bindings = Bindings::new();
    bindings.defer_all();
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new().with_library_trace(),
            module_name: Some("test"),
            jobs: &Sequential,
            bindings,
        },
        "input.gcsls",
        "extern fn read(i: Int): String\n(0..9).map(i => read(i)).join(read(-1))",
    );
    let program = loaded.program.expect("a program");
    let root = program.root();
    let recipe = root.identity();
    for number in [0, -1, 1, 2, 3, 4, 5, 6, 7, 8] {
        let mut request = program.request(Want::Complete(root.clone()));
        let Stop::Waiting(demands) = request.run() else {
            panic!("expected read({number})");
        };
        assert_eq!(demands.len(), 1);
        let demand = &demands[0];
        let input = demand.deferred_call().unwrap().args()[0].clone();
        let Stop::Finished(Ok(value)) = program.request(Want::Look(input)).run() else {
            panic!("the input needs no calls");
        };
        let Some(View::Int(n)) = value.view() else {
            panic!("expected an integer");
        };
        assert_eq!(n.to_i64(), Some(number));
        assert_eq!(root.identity(), recipe);
        assert_eq!(root.depends_on(), [demand.call]);
        drop(request);
        let answer = if number < 0 {
            "-".into()
        } else {
            number.to_string()
        };
        demand
            .take_fulfil()
            .unwrap()
            .value(Value::String(answer.into()));
    }
    let Stop::Finished(Ok(text)) = program.request(Want::Complete(root.clone())).run() else {
        panic!("answered all calls");
    };
    assert_eq!(root.identity(), recipe);
    let Some(View::String(text)) = text.view() else {
        panic!("a string")
    };
    assert_eq!(&*text, "0-1-2-3-4-5-6-7-8");
}
