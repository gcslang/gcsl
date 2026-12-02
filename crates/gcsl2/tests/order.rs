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
use gcsl2::{SourceMap, Value, run};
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

// With operations.

/// A `try` around an ordered call that cannot throw is warned about as code
/// that cannot fail, with a note that it still waits for the call.
#[test]
fn a_try_around_ordered_code_that_cannot_fail() {
    let mut sources = SourceMap::new();
    let outcome = run(
        &mut sources,
        "input",
        &format!(
            "{OPS}fn main() -> {{}} {{\n    let _r = try write(\"a\") catch {{}}\n    write(\"b\")\n}}\nx = 1"
        ),
    );
    insta::assert_snapshot!(render(&outcome.diagnostics, &sources, Color::Never));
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
    let text = format!("{OPS}{text}");
    let mut sources = SourceMap::new();
    let file = sources.add("main.gcsl", text.as_str());
    let parse = gcsl2_syntax::parse(file, &text);
    let prelude_file = sources.add("prelude.gcsl", gcsl2_check::PRELUDE);
    let prelude = gcsl2_syntax::parse(prelude_file, gcsl2_check::PRELUDE);
    let mut modules = Modules::new();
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
    let host = Arc::new(Recorder::new(later));
    let graph = Arc::new(Graph::with_operations(
        program(text, apart),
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
