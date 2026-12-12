//! Ordered code runs where evaluation reaches it, in the order written,
//! and always: each ordered thing is a step of the code it is in.
//!
//! Without a host, the order shows through failures: an ordered function
//! that throws fails where it is called, so which failure comes first shows
//! which ran first, and a failure at all shows that a call whose result
//! nothing uses ran. With operations, a host built here records each call
//! it is given, in the order given; the `gcsl2` crate cannot give a
//! program a host yet, so the program is checked and run through the
//! checker and the runtime directly.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use gcsl2::diagnostics::{Color, render};
use gcsl2::{Bindings, Load, MemoryHost, Options, Program, Sequential, SourceMap, Value, run};
use gcsl2_check::{Declared, Modules, Unit, UnitFile};
use gcsl2_runtime::{
    EvalError, Fulfil, Graph, Issue, Need, Pending, RawAnswer, RawCall, Run, RunStop,
};

// Without a host.

/// Ordered functions that fail, and one that does not.
const FAILING: &str = "fn f(m: String) -> Int { throw m }
fn ok() -> Int { 1 }
fn unit(m: String) -> {} { throw m }
fn ignore(_x: Int, _y: Int): Int { 1 }
";

/// The first error running `text` after [`FAILING`] reports: the failure
/// that came first, or the value if it did not fail.
fn first(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", &format!("{FAILING}{text}"));
    match outcome.value {
        Some(value) => format!("value {value}"),
        None => render(&outcome.diagnostics, &sources, Color::Never)
            .lines()
            .find(|line| line.starts_with("error"))
            .unwrap_or_default()
            .to_owned(),
    }
}

/// A test for each case where the order of ordered code shows: the error
/// that running the program reports first.
macro_rules! first_failures {
    ($($name:ident: $text:expr => $first:expr,)*) => {
        $(
            #[test]
            fn $name() {
                assert_eq!(first($text), format!("error: {}", $first), "in:\n{}", $text);
            }
        )*
    };
}

first_failures! {
    an_ordered_method_value_runs_at_its_call: "impl Int { fn stop() -> Int { f(\"method\") } }\nlet stop = Int.stop\nlet _ignored = stop(1)\nf(\"later\")" => "method",
    an_ordered_method_callback_keeps_its_position_after_the_receiver: "impl Int { fn apply(use: (Int) -> Int): Int { use(this) } }\nlet apply = Int.apply\nlet _ignored = apply(1, _x => f(\"callback\"))\nf(\"later\")" => "callback",
    // Statements of a block, whose values nothing uses.
    statements_at_the_top_level: "f(\"a\")\nf(\"b\")\nx = 1" => "a",
    statements_in_a_definition: "fn g() -> Int {\n    f(\"a\")\n    f(\"b\")\n    1\n}\ng()" => "a",
    statements_that_give_nothing: "fn g() -> {} {\n    unit(\"a\")\n    unit(\"b\")\n}\ng()" => "a",
    // `let`s that nothing uses.
    lets_that_nothing_uses: "fn g() -> Int {\n    let _a = f(\"a\")\n    let _b = f(\"b\")\n    1\n}\ng()" => "a",
    lets_at_the_top_level: "let _a = ok()\nlet _b = f(\"b\")\nx = 1" => "b",
    // Arguments, in order, whether or not the callee needs them.
    arguments_in_order: "fn g() -> Int { ignore(f(\"a\"), f(\"b\")) }\ng()" => "a",
    an_argument_the_callee_does_not_use: "fn g() -> Int { ignore(ok(), f(\"b\")) }\ng()" => "b",
    an_argument_of_a_call_nothing_uses: "fn g() -> Int {\n    let _y = ignore(f(\"a\"), 1)\n    2\n}\ng()" => "a",
    // Operands.
    operands_in_order: "fn g() -> Int { f(\"a\") + f(\"b\") }\ng()" => "a",
    the_second_operand: "fn g() -> Int { ok() + f(\"b\") }\ng()" => "b",
    // Fields, list items and interpolations, though nothing reads them.
    fields_nothing_reads: "fn g() -> Int {\n    let _o = { x = ok(); y = f(\"b\"); z = f(\"c\") }\n    1\n}\ng()" => "b",
    list_items_nothing_reads: "fn g() -> Int {\n    let _l = [ok(), f(\"b\"), f(\"c\")]\n    1\n}\ng()" => "b",
    interpolations: "fn g() -> String { \"{ok()}{f(\"b\")}{f(\"c\")}\" }\ng()" => "b",
    // A branch runs where it is written, and only if it is chosen.
    a_branch_taken: "fn g(c: Bool) -> Int {\n    if c { f(\"a\") } else { 1 }\n    f(\"b\")\n}\ng(true)" => "a",
    a_branch_not_taken: "fn g(c: Bool) -> Int {\n    if c { f(\"a\") } else { 1 }\n    f(\"b\")\n}\ng(false)" => "b",
    an_else_if_not_reached: "fn g(x: Int) -> Int {\n    if x == 1 { 1 } else if f(\"c\") == 1 { 2 } else { 3 }\n    f(\"b\")\n}\ng(1)" => "b",
    an_else_if_reached: "fn g(x: Int) -> Int {\n    if x == 1 { 1 } else if f(\"c\") == 1 { 2 } else { 3 }\n    f(\"b\")\n}\ng(2)" => "c",
    a_match_arm: "fn g(x: Int) -> Int {\n    let _v = match x {\n        1 => f(\"one\")\n        else => f(\"other\")\n    }\n    f(\"b\")\n}\ng(1)" => "one",
    another_match_arm: "fn g(x: Int) -> Int {\n    let _v = match x {\n        1 => f(\"one\")\n        else => f(\"other\")\n    }\n    f(\"b\")\n}\ng(2)" => "other",
    // A loop, each iteration in turn.
    a_loop_that_collects: "fn g() -> {} {\n    for i in [1, 2] { f(\"{i}\") }\n    {}\n}\ng()" => "1",
    a_loop_that_gives_nothing: "fn g() -> {} {\n    for i in [1, 2] { unit(\"{i}\") }\n}\ng()" => "1",
    a_while_loop: "fn g() -> {} {\n    let mut i = 0\n    while i < 3 {\n        i += 1\n        unit(\"w{i}\")\n    }\n}\ng()" => "w1",
    a_loop_filter: "fn g() -> {} {\n    for i in [1, 2] if f(\"filter {i}\") == 1 { unit(\"{i}\") }\n}\ng()" => "filter 1",
    // A `try` waits for and catches the ordered code in it; its `catch`
    // runs only if the body fails.
    a_try_with_an_ordered_body: "fn g() -> Int {\n    let _r = try f(\"a\") catch 0\n    f(\"b\")\n}\ng()" => "b",
    a_try_with_an_ordered_catch: "fn g() -> Int {\n    let _r = try f(\"a\") catch f(\"c\")\n    f(\"b\")\n}\ng()" => "c",
    a_catch_that_does_not_run: "fn g() -> Int {\n    let _r = try ok() catch f(\"c\")\n    f(\"b\")\n}\ng()" => "b",
    // An ordered lambda given to a call-only parameter runs in place.
    a_lambda_called_in_a_loop: "fn each(xs: List<Int>, h: (Int) -> Int): {} {\n    for x in xs { h(x) }\n    {}\n}\nfn g() -> {} { each([1, 2], x => f(\"{x}\")) }\ng()" => "1",
    a_lambda_called_in_list_items: "fn each(h: (Int) -> Int): {} {\n    let _l = [h(1), h(2)]\n    {}\n}\nfn g() -> {} { each(x => f(\"{x}\")) }\ng()" => "1",
    a_lambda_passed_on: "fn run(h: (Int) -> Int): Int { h(1) + 1 }\nfn twice(h: (Int) -> Int): {} {\n    let _a = run(h)\n    let _b = run(h)\n    {}\n}\nfn g() -> {} { twice(x => f(\"{x}\")) }\ng()" => "1",
    // Guards and ordered statements are one list, in the order written.
    a_guard_after_an_ordered_let: "fn g() -> Int {\n    let _a = ok()\n    assert false, \"guard\"\n    f(\"b\")\n}\ng()" => "assertion failed: false",
    an_ordered_let_before_a_guard: "fn g() -> Int {\n    let _a = f(\"a\")\n    assert false, \"guard\"\n    1\n}\ng()" => "a",
    // `and`, `or`, `??` and later operands of a chain run only if needed.
    and_not_needed: "fn g() -> Int {\n    let _b = false and f(\"a\") == 1\n    f(\"b\")\n}\ng()" => "b",
    or_needed: "fn g() -> Int {\n    let _b = false or f(\"a\") == 1\n    f(\"b\")\n}\ng()" => "a",
    coalesce_not_needed: "fn g(x: Int?) -> Int {\n    let _v = x ?? f(\"a\")\n    f(\"b\")\n}\ng(1)" => "b",
    coalesce_needed: "fn g(x: Int?) -> Int {\n    let _v = x ?? f(\"a\")\n    f(\"b\")\n}\ng(none)" => "a",
    a_chain_decided_early: "fn g() -> Int {\n    let _c = 2 < 1 < f(\"a\")\n    f(\"b\")\n}\ng()" => "b",
    a_chain_that_needs_its_last_operand: "fn g() -> Int {\n    let _c = 1 < 2 < f(\"a\")\n    f(\"b\")\n}\ng()" => "a",
    // `?.` calls only if the object is not `none`.
    an_optional_call_of_none: "fn g(x: { m: () -> Int }?) -> Int {\n    let _v = x?.m()\n    f(\"b\")\n}\ng(none)" => "b",
    an_optional_call_of_an_object: "fn g(x: { m: () -> Int }?) -> Int {\n    let _v = x?.m()\n    f(\"b\")\n}\ng({ m = () => f(\"m\") })" => "m",
    // A default runs only if no argument is given.
    a_default_not_needed: "fn h(x: Int = f(\"default\")) -> Int { x }\nfn g() -> Int {\n    let _a = h(x = 1)\n    f(\"b\")\n}\ng()" => "b",
    a_default_needed: "fn h(x: Int = f(\"default\")) -> Int { x }\nfn g() -> Int {\n    let _a = h()\n    f(\"b\")\n}\ng()" => "default",
    // A block used as a value runs where it is written.
    a_block_used_as_a_value: "fn g() -> Int {\n    let _v = {\n        let _a = f(\"a\")\n        1\n    }\n    f(\"b\")\n}\ng()" => "a",
    // `typeof` does not run its operand.
    the_operand_of_typeof: "fn g() -> Int {\n    let _t = typeof f(\"a\")\n    f(\"b\")\n}\ng()" => "b",
}

/// An ordered statement is never "never used", and an ordered `let` that
/// nothing reads is still a warning, as any local is; a statement that
/// gives a value and does nothing is reported as before.
#[test]
fn an_ordered_statement_is_not_reported_unused() {
    let mut sources = SourceMap::new();
    let outcome = run(
        &mut sources,
        "input",
        &format!("{FAILING}fn g() -> Int {{\n    ok()\n    ok() + 1\n    1 + 1\n    2\n}}\ng()"),
    );
    let shown = render(&outcome.diagnostics, &sources, Color::Never);
    assert_eq!(shown.matches("never used").count(), 1, "{shown}");
    assert!(shown.contains("1 + 1"), "{shown}");
}

// A file's main line.

/// What running the file at `path` of `files`, a tree held in memory,
/// reports, rendered, or its value; checking the file must report the
/// same as the run did before it ran anything.
fn run_tree(files: &[(&str, &str)], path: &str) -> String {
    let host = || {
        Arc::new(
            files
                .iter()
                .fold(gcsl2::MemoryHost::new(), |host, (path, text)| {
                    host.with_file(*path, *text)
                }),
        )
    };
    let mut sources = SourceMap::new();
    let outcome = gcsl2::run_file(&mut sources, host(), &gcsl2::Options::new(), path.as_ref())
        .expect("the file can be read");
    let checked = gcsl2::check_file(
        &mut SourceMap::new(),
        host(),
        &gcsl2::Options::new(),
        &gcsl2::Sequential,
        path.as_ref(),
    )
    .expect("the file can be read");
    let failed = outcome.value.is_none() && !checked.diagnostics.iter().any(|d| d.is_error());
    let before_running = outcome.diagnostics.len() - usize::from(failed);
    assert_eq!(checked.diagnostics, outcome.diagnostics[..before_running]);
    let shown = render(&outcome.diagnostics, &sources, Color::Never);
    match outcome.value {
        Some(value) => format!("{shown}value {value}"),
        None => shown,
    }
}

/// The definitions the trees here use, in a file of their own.
const DEFS: (&str, &str) = (
    "m/defs.gcsl",
    "fn fail(m: String) -> Int { throw m }\nfn ok(n: Int) -> Int { n }\n",
);

/// A file's top-level effects run before those of the file that mentions
/// it, here the file run's.
#[test]
fn a_mentioned_files_effects_run_before_the_mentioning_files() {
    let shown = run_tree(
        &[
            ("m/mod.gcsl", ""),
            DEFS,
            (
                "m/a.gcsl",
                "let _e = ok(1)\nlet _g = fail(\"first, from a\")\ny = 1\n",
            ),
            (
                "m/main.gcsl",
                "let _f = fail(\"second, from main\")\nw = y + 1\n",
            ),
        ],
        "m/main.gcsl",
    );
    let errors: Vec<&str> = shown
        .lines()
        .filter(|line| line.starts_with("error"))
        .collect();
    assert_eq!(errors, ["error: first, from a"], "{shown}");
}

#[test]
fn applying_a_generic_type_mentions_the_file_that_declares_it() {
    for main in [
        "w: Box<Int> = { n = 1 }",
        "w = Box<Int>",
        "w = Box<Int>{ n = 1 }",
    ] {
        let shown = run_tree(
            &[
                ("m/mod.gcsl", ""),
                DEFS,
                (
                    "m/a.gcsl",
                    "let _e = fail(\"a top\")\ntype Box<T> = { n: T }\n",
                ),
                ("m/main.gcsl", main),
            ],
            "m/main.gcsl",
        );
        assert!(shown.contains("error: a top"), "{main}\n{shown}");
    }
}

/// A file nothing that runs mentions does not run, though it is in the
/// directory of the file run.
#[test]
fn a_file_nothing_mentions_does_not_run() {
    let shown = run_tree(
        &[
            ("m/mod.gcsl", ""),
            DEFS,
            ("m/b.gcsl", "let _f = fail(\"b ran\")\nz = 2\n"),
            ("m/main.gcsl", "w = 1\n"),
        ],
        "m/main.gcsl",
    );
    assert_eq!(shown, "value { w = 1 }");
}

/// A file mentioned only in a definition's body runs, whether or not the
/// definition is called: a mention is where the code is written. The
/// definition is checked alone, so the mention comes with its answer.
#[test]
fn a_file_mentioned_only_in_a_definition() {
    for value in ["use()", "1"] {
        let shown = run_tree(
            &[
                ("m/mod.gcsl", ""),
                DEFS,
                (
                    "m/a.gcsl",
                    "let _e = fail(\"a top\")\nfn helper(): Int { 1 }\n",
                ),
                (
                    "m/main.gcsl",
                    &format!("fn use(): Int {{ helper() }}\nw = {value}\n"),
                ),
            ],
            "m/main.gcsl",
        );
        let errors: Vec<&str> = shown
            .lines()
            .filter(|line| line.starts_with("error"))
            .collect();
        assert_eq!(errors, ["error: a top"], "{shown}");
    }
}

/// A directory read through an import runs its files' top-level effects
/// first, and the effect is warned about.
#[test]
fn a_file_read_from_another_directory() {
    insta::assert_snapshot!(run_tree(
        &[
            ("m/mod.gcsl", ""),
            (
                "m/lib/l.gcsl",
                "fn boom(m: String) -> Int { throw m }\nlet _e = boom(\"lib top\")\nv = 3\n",
            ),
            ("m/main.gcsl", "import lib\nw = lib.v\n"),
        ],
        "m/main.gcsl",
    ));
}

/// Two files with effects at their top level that mention each other are
/// an error: neither can run first.
#[test]
fn two_files_with_effects_that_mention_each_other() {
    insta::assert_snapshot!(run_tree(
        &[
            ("m/mod.gcsl", ""),
            DEFS,
            ("m/a.gcsl", "let _e = ok(1)\nx = y\n"),
            ("m/b.gcsl", "let _e2 = ok(2)\ny = 2\nz = x\n"),
            ("m/main.gcsl", "w = z\n"),
        ],
        "m/main.gcsl",
    ));
}

// With operations.

/// A `try` around an ordered call that cannot throw is warned about as code
/// that cannot fail, with a note that it still waits for the call.
#[test]
fn a_try_around_ordered_code_that_cannot_fail() {
    let load = Load {
        files: Arc::new(MemoryHost::new()),
        options: Options::new(),
        module_name: None,
        jobs: &Sequential,
        bindings: Bindings::nothing(),
    };
    let loaded = Program::load_text(
        load,
        "input",
        &format!(
            "{OPS}fn main() -> {{}} {{\n    let _r = try write(\"a\") catch {{}}\n    write(\"b\")\n}}\nx = 1"
        ),
    );
    assert!(loaded.program.is_some());
    insta::assert_snapshot!(render(&loaded.diagnostics, &loaded.sources, Color::Never));
}

/// The operations the programs here call.
const OPS: &str = "extern fn write(text: String) -> {}
extern fn read(name: String) -> Int
extern fn fails(text: String) -> Int throws Error::Message
extern fn compile(text: String): String
";

/// A host that records each call it is given, as `name(args) #n`, `n` its
/// number on its main line if it is ordered, and answers it as `answer`
/// does.
struct Recorder {
    calls: Mutex<Vec<String>>,
    unit: Value,
    /// Whether to answer with a pending result, given at the next stop.
    later: bool,
    kept: Mutex<Vec<(Fulfil, RawAnswer)>>,
}

impl Recorder {
    fn new(later: bool) -> Self {
        let mut sources = SourceMap::new();
        let unit = run(&mut sources, "unit", "{}").value.expect("`{}` runs");
        Self {
            calls: Mutex::new(Vec::new()),
            unit,
            later,
            kept: Mutex::new(Vec::new()),
        }
    }

    fn answer(&self, call: &RawCall<'_>, text: &str) -> RawAnswer {
        match call.operation().name.as_ref() {
            "write" => RawAnswer::Value(self.unit.clone()),
            "read" => RawAnswer::Value(Value::Int(gcsl2::Int::from(text.len() as i64))),
            "compile" => RawAnswer::Value(Value::String(format!("{text}.o").into())),
            "fails" => RawAnswer::Error(self.error(text)),
            other => panic!("no operation {other}"),
        }
    }

    /// The error `fails(text)` throws: `Error::Message{ text }`, made by
    /// a run of its own.
    fn error(&self, text: &str) -> Value {
        let mut sources = SourceMap::new();
        let outcome = run(
            &mut sources,
            "error",
            &format!("try throw \"{text}\" catch err {{ else => err }}"),
        );
        outcome.value.expect("an error is made")
    }
}

impl Issue for Recorder {
    fn needs(&self, _op: gcsl2_runtime::ir::OpId) -> Vec<Need> {
        vec![Need::Complete]
    }

    fn issue(&self, call: &RawCall<'_>) -> RawAnswer {
        let args: Vec<String> = call
            .args()
            .iter()
            .map(|arg| arg.value().map_or_else(|| "_".into(), |v| v.to_string()))
            .collect();
        let text = args.first().cloned().unwrap_or_default();
        let order = call
            .order()
            .map_or_else(String::new, |order| format!(" #{}", order.number));
        self.calls.lock().unwrap().push(format!(
            "{}({}){order}",
            call.operation().name,
            args.join(", ")
        ));
        let answer = self.answer(call, text.trim_matches('"'));
        if !self.later {
            return answer;
        }
        let (pending, fulfil) = Pending::new();
        self.kept.lock().unwrap().push((fulfil, answer));
        RawAnswer::Pending(pending)
    }
}

/// A program of `text` after [`OPS`], a file of a unit of its own,
/// checked, with no errors: in place, or, if `apart`, with each top-level
/// definition checked alone and linked, as the engine checks it.
fn program(text: &str, apart: bool) -> gcsl2_runtime::ir::Program {
    program_of(&[("main.gcsl", &format!("{OPS}{text}"))], false, apart)
}

/// A program of `files`, each a name and its text, the files of one
/// unit, a directory if `directory` is set, whose first file is run:
/// checked as [`program`] checks one.
fn program_of(files: &[(&str, &str)], directory: bool, apart: bool) -> gcsl2_runtime::ir::Program {
    let mut sources = SourceMap::new();
    let unit_files: Vec<UnitFile> = files
        .iter()
        .map(|(name, text)| {
            let file = sources.add(*name, *text);
            UnitFile {
                file,
                parse: gcsl2_syntax::parse(file, text),
                prelude: None,
            }
        })
        .collect();
    let file = unit_files[0].file;
    let text: String = files.iter().map(|(_, text)| *text).collect();
    let prelude_file = sources.add("prelude.gcsl", gcsl2_check::PRELUDE);
    let prelude = gcsl2_syntax::parse(prelude_file, gcsl2_check::PRELUDE);
    let mut modules = Modules::new();
    let unit = modules.add(Unit {
        name: String::new(),
        files: unit_files,
        parent: None,
        directory,
        declarations: None,
        shared: None,
    });
    let declared = Arc::new(Declared::new(modules, (prelude_file, &prelude)));
    let answers: HashMap<_, _> = if apart {
        declared
            .definitions()
            .into_iter()
            .filter_map(|definition| {
                let answer = declared.check_definition(definition, None).ok()??;
                Some((definition, Arc::new(answer)))
            })
            .collect()
    } else {
        HashMap::new()
    };
    let checked = declared.check_program(unit, file, apart.then_some(&answers as _));
    let errors: Vec<_> = checked
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| diagnostic.message.clone())
        .collect();
    assert!(errors.is_empty(), "{text}: {errors:?}");
    checked.program.expect("no errors")
}

/// What a run of `text` gives, and the calls its host was given, in
/// order, answered at once or, if `later`, each with a pending result
/// given at the next stop; and how often it stopped.
fn calls(text: &str, apart: bool, later: bool) -> (Result<Value, EvalError>, Vec<String>, usize) {
    calls_of(program(text, apart), later)
}

/// What a run of `program` gives, as [`calls`] says.
fn calls_of(
    program: gcsl2_runtime::ir::Program,
    later: bool,
) -> (Result<Value, EvalError>, Vec<String>, usize) {
    let text = "the program";
    let host = Arc::new(Recorder::new(later));
    let graph = Arc::new(Graph::with_operations(
        program,
        host.clone() as Arc<dyn Issue>,
    ));
    let mut run = Run::new(graph);
    let mut stops = 0;
    let outcome = loop {
        match run.step() {
            RunStop::Finished(outcome) => break outcome,
            RunStop::Waiting(_) => {
                stops += 1;
                assert!(stops < 1000, "{text} does not finish");
                let kept = std::mem::take(&mut *host.kept.lock().unwrap());
                for (fulfil, answer) in kept {
                    match answer {
                        RawAnswer::Value(value) => fulfil.value(value),
                        RawAnswer::Error(error) => fulfil.error(error),
                        other => panic!("not kept: {other:?}"),
                    }
                }
            }
        }
    };
    let calls = host.calls.lock().unwrap().clone();
    (outcome, calls, stops)
}

/// The calls a run of `text` gives its host, which must be the same
/// checked in place and apart, answered at once and later.
fn issued(text: &str) -> Vec<String> {
    let (_, first, _) = calls(text, false, false);
    for (apart, later) in [(true, false), (false, true), (true, true)] {
        let (_, other, _) = calls(text, apart, later);
        assert_eq!(first, other, "apart: {apart}, later: {later}, in:\n{text}");
    }
    first
}

#[test]
fn deferred_calls_run_at_scope_exit_in_reverse_registration_order() {
    let text = r#"
        fn work() -> Int {
            defer write("outer")
            if true { defer write("inner"); write("start") }
            write("end")
            defer write("last")
            return 7
        }
        defer write("file")
        work()
    "#;
    assert_eq!(
        issued(text),
        [
            "write(\"start\") #0",
            "write(\"inner\") #1",
            "write(\"end\") #2",
            "write(\"last\") #3",
            "write(\"outer\") #4",
            "write(\"file\") #5",
        ]
    );
    let (result, _, _) = calls(text, true, true);
    assert_eq!(result.unwrap().to_string(), "7");
}

#[test]
fn defer_survives_abort_and_skips_registrations_that_were_not_reached() {
    for later in [false, true] {
        let (result, order, _) = calls(
            r#"
            defer write("clean")
            defer fails("close")
            abort "original"
            defer write("late")
            1
        "#,
            true,
            later,
        );
        assert_eq!(order, ["fails(\"close\") #0", "write(\"clean\") #1"]);
        let error = result.unwrap_err();
        assert!(error.is_abort());
        assert_eq!(error.to_diagnostic().message, "original");
        assert_eq!(error.secondary.unwrap().len(), 1);
    }
}

#[test]
fn defer_does_not_force_lazy_fields_and_each_iteration_has_its_own_scope() {
    let text = r#"
        fn work() -> { value: Int; unused: Int } {
            defer write("closed")
            for i in [1, 2, 3] {
                defer write("{i}")
                if i == 1 { continue }
                if i == 2 { break }
            }
            { value = 7; unused = 1 // 0 }
        }
        work().value
    "#;
    let (result, order, _) = calls(text, true, true);
    assert_eq!(result.unwrap().to_string(), "7");
    assert_eq!(
        order,
        ["write(\"1\") #0", "write(\"2\") #1", "write(\"closed\") #2"]
    );
}

#[test]
fn parallel_waits_for_the_enclosing_line_before_starting_new_lines() {
    for body in [
        r#"parallel { a = read("a"); b = read("b") }"#,
        r#"try parallel { a = read("a"); b = fails("b") } catch 0"#,
    ] {
        let text = format!(r#"write("before"); {body}; write("after")"#);
        let host = Arc::new(Recorder::new(true));
        let code = program(&text, true);
        let mut run = Run::new(Arc::new(Graph::with_operations(code, host.clone())));
        let RunStop::Waiting(first) = run.step() else {
            panic!("expected first write")
        };
        assert_eq!(first.len(), 1);
        assert_eq!(
            host.calls.lock().unwrap().as_slice(),
            ["write(\"before\") #0"]
        );
        let (fulfil, RawAnswer::Value(value)) = host.kept.lock().unwrap().pop().unwrap() else {
            panic!()
        };
        fulfil.value(value);
        let RunStop::Waiting(branches) = run.step() else {
            panic!("expected both branches")
        };
        assert_eq!(branches.len(), 2);
        assert_eq!(host.calls.lock().unwrap().len(), 3);
    }
}

#[test]
fn parallel_keeps_independent_lines_and_waits_for_each_result() {
    let text = r#"
        fn twice(s: String) -> Int { read(s) + read(s) }
        let r = parallel { left = twice("a"); right = twice("bb"); write("started") }
        write("done")
        r.left + r.right
    "#;
    let (result, order, stops) = calls(text, true, true);
    assert_eq!(result.unwrap().to_string(), "6");
    assert_eq!(
        order,
        [
            "read(\"a\") #0",
            "read(\"bb\") #0",
            "write(\"started\") #0",
            "read(\"a\") #1",
            "read(\"bb\") #1",
            "write(\"done\") #0"
        ]
    );
    assert_eq!(stops, 3);
}

#[test]
fn a_parallel_failure_cancels_a_pending_sibling_without_waiting_for_it() {
    let host = Arc::new(Recorder::new(true));
    let code = program(
        r#"try parallel { a = read("slow"); b = fails("bad") } catch 17"#,
        true,
    );
    let mut run = Run::new(Arc::new(Graph::with_operations(code, host.clone())));
    let RunStop::Waiting(demands) = run.step() else {
        panic!("expected pending reads")
    };
    assert_eq!(demands.len(), 2);
    let (fulfil, RawAnswer::Error(error)) = host.kept.lock().unwrap().pop().unwrap() else {
        panic!()
    };
    fulfil.error(error);
    let RunStop::Finished(Ok(value)) = run.step() else {
        panic!("the slow call was not cancelled")
    };
    assert_eq!(value.to_string(), "17");
    assert_eq!(run.overtaken(), [demands[0].call]);
}

#[test]
fn cancelling_a_sibling_keeps_both_in_flight_cleanups_visible() {
    for (cleanup, count) in [
        (r#"write("closed")"#, 2),
        (r#"parallel { write("first"); write("second") }"#, 3),
    ] {
        let text = format!(
            r#"
        fn completed() -> Int {{ defer {cleanup}; 1 }}
        fn doomed() -> Int {{ defer write("failed"); abort "body" }}
        parallel {{ a = completed(); b = doomed() }}
    "#
        );
        let host = Arc::new(Recorder::new(true));
        let code = program(&text, true);
        let mut run = Run::new(Arc::new(Graph::with_operations(code, host.clone())));
        for _ in 0..2 {
            let RunStop::Waiting(pending) = run.step() else {
                panic!("expected cleanup")
            };
            assert_eq!(pending.len(), count);
            assert!(run.overtaken().is_empty());
        }
        let kept = std::mem::take(&mut *host.kept.lock().unwrap());
        assert_eq!(kept.len(), count);
        for (fulfil, answer) in kept {
            let RawAnswer::Value(value) = answer else {
                panic!()
            };
            fulfil.value(value);
        }
        let RunStop::Finished(Err(failure)) = run.step() else {
            panic!("lost abort")
        };
        assert!(failure.is_abort());
        assert_eq!(failure.to_diagnostic().message, "body");
    }
}

#[test]
fn an_abort_waiting_for_cleanup_cannot_be_replaced_by_a_sibling_failure() {
    for branches in [
        r#"a = doomed(); b = fails("bad")"#,
        r#"b = read("slow"); a = doomed()"#,
    ] {
        let text = format!(
            r#"
            fn doomed() -> Int {{ defer write("closed"); abort "fatal" }}
            try parallel {{ {branches} }} catch 17
        "#
        );
        let host = Arc::new(Recorder::new(true));
        let code = program(&text, true);
        let mut run = Run::new(Arc::new(Graph::with_operations(code, host.clone())));
        let RunStop::Waiting(pending) = run.step() else {
            panic!("expected cleanup")
        };
        assert_eq!(pending.len(), 1);
        let (fulfil, RawAnswer::Value(value)) = host.kept.lock().unwrap().pop().unwrap() else {
            panic!()
        };
        assert_eq!(
            run.overtaken().len(),
            usize::from(branches.starts_with('b'))
        );
        fulfil.value(value);
        let RunStop::Finished(Err(failure)) = run.step() else {
            panic!("lost abort")
        };
        assert!(failure.is_abort());
        assert_eq!(failure.to_diagnostic().message, "fatal");
    }
}

#[test]
fn a_branch_that_can_still_recover_does_not_cancel_siblings() {
    let text = r#"
        fn recover() -> Int { try { defer write("closed"); throw "local" } catch 7 }
        let both = parallel { a = recover(); b = read("bb") }
        both.a + both.b
    "#;
    let (answer, order, stops) = calls(text, true, true);
    assert_eq!(answer.unwrap().to_string(), "9");
    assert_eq!(order, ["write(\"closed\") #0", "read(\"bb\") #0"]);
    assert_eq!(stops, 1);
}

#[test]
fn a_loop_return_evaluates_the_outer_value_before_iteration_cleanup() {
    let text = r#"
        fn bad(): Int { abort "body" }
        fn f() -> Int {
            for _i in [1] {
                defer throw "cleanup"
                return bad()
            }
            0
        }
        try f() catch 17
    "#;
    let failure = calls(text, true, true).0.unwrap_err();
    assert!(failure.is_abort());
    assert_eq!(failure.to_diagnostic().message, "body");
    assert_eq!(failure.secondary.unwrap().len(), 1);
}

#[test]
fn cleanup_does_not_extend_to_an_unrelated_final_expression() {
    let text = r#"
        fn bad(): Int { abort "body" }
        fn f() -> Int { { defer throw "cleanup"; write("nested") }; bad() }
        try f() catch 17
    "#;
    assert_eq!(calls(text, true, true).0.unwrap().to_string(), "17");
}

#[test]
fn a_cancelled_branch_runs_cleanup_even_if_it_was_already_waiting() {
    for started in [false, true] {
        let host = Arc::new(Recorder::new(true));
        let work = if started { "1" } else { "read(\"slow\")" };
        let text = format!(
            r#"
            fn work() -> Int {{ defer write("closed"); {work} }}
            try parallel {{ a = work(); b = fails("bad") }} catch 17
        "#
        );
        let code = program(&text, true);
        let mut run = Run::new(Arc::new(Graph::with_operations(code, host.clone())));
        let RunStop::Waiting(first) = run.step() else {
            panic!("expected branches")
        };
        assert_eq!(first.len(), 2);
        let (fulfil, RawAnswer::Error(error)) = host.kept.lock().unwrap().pop().unwrap() else {
            panic!()
        };
        fulfil.error(error);
        let RunStop::Waiting(second) = run.step() else {
            panic!("cleanup should wait")
        };
        assert_eq!(second.len(), 1);
        if started {
            assert_eq!(second[0].call, first[0].call);
            assert!(run.overtaken().is_empty());
        } else {
            assert_ne!(second[0].call, first[0].call);
            assert_eq!(run.overtaken(), [first[0].call]);
        }
        let (fulfil, RawAnswer::Value(value)) = host.kept.lock().unwrap().pop().unwrap() else {
            panic!()
        };
        fulfil.value(value);
        let RunStop::Finished(Ok(value)) = run.step() else {
            panic!("cleanup should finish")
        };
        assert_eq!(value.to_string(), "17");
        assert_eq!(
            host.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| c.starts_with("write"))
                .count(),
            1
        );
    }
}

#[test]
fn defer_preserves_the_first_failure_unless_cleanup_aborts() {
    let cases = [
        (
            r#"defer fails("a"); defer fails("b"); fails("body")"#,
            "body",
            2,
        ),
        (r#"defer fails("a"); defer fails("b"); 1"#, "b", 1),
        (
            r#"fn f() -> Int { defer fails("a"); throw "body" }; f()"#,
            "body",
            1,
        ),
        (r#"defer abort "fatal"; fails("body")"#, "fatal", 1),
    ];
    for (text, primary, extras) in cases {
        for later in [false, true] {
            let (result, _, _) = calls(text, true, later);
            let failure = result.unwrap_err();
            assert!(
                failure.to_diagnostic().message.contains(primary),
                "{text}: {failure:?}"
            );
            assert_eq!(
                failure.secondary.as_deref().map_or(0, Vec::len),
                extras,
                "{text}"
            );
        }
    }
}

#[test]
fn defer_keeps_the_implicit_result_inside_its_scope() {
    for expr in [
        r#"{ defer throw "cleanup"; bad() }"#,
        r#"if true { defer throw "cleanup"; bad() } else { 4 }"#,
        r#"match true { true => { defer throw "cleanup"; bad() }; else => 4 }"#,
    ] {
        let text = format!(
            r#"
            fn bad(): Int {{ abort "body" }}
            fn f() -> Int {{ {expr} }}
            try f() catch 17
        "#
        );
        let failure = calls(&text, true, true).0.unwrap_err();
        assert!(failure.is_abort());
        assert_eq!(failure.to_diagnostic().message, "body");
        assert_eq!(failure.secondary.unwrap().len(), 1);
    }
}

#[test]
fn failed_acquisition_never_registers_a_cleanup() {
    let text = r#"fails("open"); defer write("late"); 0"#;
    assert_eq!(issued(text), ["fails(\"open\") #0"]);
}

#[test]
fn nested_parallel_groups_share_one_pending_unordered_value() {
    let text = r#"
        let shared = compile("source")
        let r = parallel { a = parallel { x = shared; y = read("a") }; b = shared }
        [r.a.x, r.a.y, r.b]
    "#;
    let (result, order, stops) = calls(text, true, true);
    assert_eq!(
        result.unwrap().to_string(),
        r#"["source.o", 1, "source.o"]"#
    );
    assert_eq!(order, ["compile(\"source\")", "read(\"a\") #0"]);
    assert_eq!(stops, 1);
}

#[test]
fn a_host_is_given_ordered_calls_in_the_order_written() {
    let cases: &[(&str, &[&str])] = &[
        // Statements in a block, at a file's top level and in a definition.
        (
            "write(\"a\")\nwrite(\"b\")\nx = 1",
            &["write(\"a\") #0", "write(\"b\") #1"],
        ),
        (
            "fn main() -> {} {\n    write(\"a\")\n    write(\"b\")\n    write(\"c\")\n}\nmain()",
            &["write(\"a\") #0", "write(\"b\") #1", "write(\"c\") #2"],
        ),
        // A result nothing uses.
        (
            "fn main() -> Int {\n    let _x = read(\"a\")\n    1\n}\nmain()",
            &["read(\"a\") #0"],
        ),
        // Arguments and operands.
        (
            "fn pair(_a: Int, _b: Int): Int { 0 }\nfn main() -> Int { pair(read(\"a\"), read(\"b\")) }\nmain()",
            &["read(\"a\") #0", "read(\"b\") #1"],
        ),
        (
            "fn main() -> Int { read(\"a\") + read(\"bb\") }\nmain()",
            &["read(\"a\") #0", "read(\"bb\") #1"],
        ),
        // A field, a list item and an interpolation.
        (
            "fn main() -> Int {\n    let _o = { x = read(\"a\"); y = read(\"b\") }\n    let _l = [read(\"c\")]\n    let _s = \"{read(\"d\")}\"\n    1\n}\nmain()",
            &[
                "read(\"a\") #0",
                "read(\"b\") #1",
                "read(\"c\") #2",
                "read(\"d\") #3",
            ],
        ),
        // A branch and a loop with an ordered body.
        (
            "fn main(c: Bool) -> {} {\n    if c { write(\"then\") } else { write(\"else\") }\n    write(\"after\")\n}\nmain(false)",
            &["write(\"else\") #0", "write(\"after\") #1"],
        ),
        (
            "fn main() -> {} {\n    for x in [\"a\", \"b\"] { write(x) }\n    write(\"after\")\n}\nmain()",
            &["write(\"a\") #0", "write(\"b\") #1", "write(\"after\") #2"],
        ),
        // A `try` with an ordered body, and one with an ordered `catch`.
        (
            "fn main() -> {} {\n    let _r = try read(\"a\") catch 0\n    write(\"after\")\n}\nmain()",
            &["read(\"a\") #0", "write(\"after\") #1"],
        ),
        (
            "fn main() -> {} {\n    let _r = try fails(\"no\") catch read(\"caught\")\n    write(\"after\")\n}\nmain()",
            &[
                "fails(\"no\") #0",
                "read(\"caught\") #1",
                "write(\"after\") #2",
            ],
        ),
        // An ordered lambda given to a call-only parameter.
        (
            "fn each(xs: List<String>, f: (String) -> {}): {} {\n    for x in xs { f(x) }\n    {}\n}\nfn main() -> {} {\n    each([\"a\", \"b\"], x => write(x))\n    write(\"after\")\n}\nmain()",
            &["write(\"a\") #0", "write(\"b\") #1", "write(\"after\") #2"],
        ),
        // A guard between two ordered statements stops the second.
        (
            "fn main(n: Int) -> {} {\n    write(\"a\")\n    assert n > 0\n    write(\"b\")\n}\nmain(0)",
            &["write(\"a\") #0"],
        ),
        // An unordered call whose result nothing needs is not issued.
        (
            "fn main() -> {} {\n    let _c = compile(\"x\")\n    write(\"a\")\n}\nmain()",
            &["write(\"a\") #0"],
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(issued(text), *expected, "in:\n{text}");
    }
}

/// A host that answers later sees every ordered call of a block issued
/// before the run first stops: the run goes on ahead of each pending
/// result, since its steps do not use it.
#[test]
fn a_run_goes_on_ahead_of_ordered_calls_answered_later() {
    let text = "fn main() -> {} {\n    write(\"a\")\n    write(\"b\")\n    write(\"c\")\n}\nmain()";
    for apart in [false, true] {
        let (outcome, calls, stops) = calls(text, apart, true);
        assert!(outcome.is_ok(), "{outcome:?}");
        assert_eq!(
            calls,
            ["write(\"a\") #0", "write(\"b\") #1", "write(\"c\") #2"]
        );
        assert_eq!(stops, 1, "every call is issued before the first stop");
    }
}

#[test]
fn a_dependency_finishes_cleanup_before_its_importer_starts() {
    let files = [
        ("main.gcsl", "write(\"main\")\nw = y\n"),
        ("ops.gcsl", OPS),
        ("a.gcsl", "defer write(\"closed\")\nwrite(\"a\")\ny = 1\n"),
    ];
    for apart in [false, true] {
        let (result, order, _) = calls_of(program_of(&files, true, apart), true);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(
            order,
            [
                "write(\"a\") #0",
                "write(\"closed\") #1",
                "write(\"main\") #2"
            ]
        );
    }
}

/// Each file's top-level effects run once, before those of every file
/// that mentions it, the file run's last; a file nothing mentions does not
/// run. Here the file run mentions `a` and `b`, and `b` mentions `a`.
#[test]
fn each_files_main_line_runs_once_before_the_files_that_mention_it() {
    let files: &[(&str, &str)] = &[
        ("main.gcsl", "write(\"main\")\nw = y + z\n"),
        ("ops.gcsl", OPS),
        ("a.gcsl", "write(\"a\")\ny = 1\n"),
        ("b.gcsl", "write(\"b\")\nz = y + 1\n"),
        ("c.gcsl", "write(\"c\")\nq = 3\n"),
    ];
    for apart in [false, true] {
        for later in [false, true] {
            let (outcome, calls, _) = calls_of(program_of(files, true, apart), later);
            assert!(outcome.is_ok(), "{outcome:?}");
            assert_eq!(
                calls,
                ["write(\"a\") #0", "write(\"b\") #1", "write(\"main\") #2"],
                "apart: {apart}, later: {later}"
            );
        }
    }
}
