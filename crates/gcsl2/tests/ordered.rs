//! Ordered and unordered code: what is ordered, inferred, and checked.
//!
//! A definition is unordered unless it is declared with `->`, and doing
//! something ordered in one is an error, with the fix. A call is ordered
//! if anything it runs can be: its callable, and the callables given to
//! the call-only parameters it calls. A callable given to an `escaping`
//! parameter is stored, not run by the call. A lambda is ordered if its
//! body is. How ordered code runs is tested in `order.rs`.

use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{
    Bindings, FromGcsl, Load, MemoryHost, Options, Program, Sequential, SourceMap, Stop, Value,
    Want, run,
};

/// The value of `text`, as it is shown. The program must run without any
/// diagnostic, not even a warning.
fn value(text: &str) -> String {
    let load = Load {
        files: Arc::new(MemoryHost::new()),
        options: Options::new(),
        module_name: None,
        jobs: &Sequential,
        bindings: Bindings::nothing(),
    };
    let loaded = Program::load_text(load, "input", text);
    assert!(
        loaded.diagnostics.is_empty(),
        "{}",
        render(&loaded.diagnostics, &loaded.sources, Color::Never)
    );
    let program = loaded.program.expect("a program");
    let Stop::Finished(Ok(value)) = program.request(Want::Complete(program.root())).run() else {
        panic!("`{text}` should run without using an operation");
    };
    Value::from_gcsl(&value).unwrap().to_string()
}

/// The rendered diagnostics for `text`, which must fail.
fn failure(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    match outcome.value {
        Some(value) => panic!("`{text}` should fail, but gave {value}"),
        None => render(&outcome.diagnostics, &sources, Color::Never),
    }
}

/// Operations for the programs here: `write` is ordered, `compile` not.
const OPS: &str = "extern fn write(text: String) -> {}\nextern fn compile(text: String): String\n";

#[test]
fn parallel_results_are_named_in_source_order_and_keep_their_types() {
    for (text, expected) in [
        ("parallel {}", "{}"),
        (
            "fn bump(x: Int) -> Int { x + 1 }
let x = 3
parallel { z = bump(x); bump(7); x: Int = x * 2; a = x }",
            "{ z = 4; x = 6; a = 3 }",
        ),
        (
            "let out = parallel { answer: 42 = 42; tag = \"red\" }
let n: 42 = out.answer
let tag: \"red\" = out.tag
[n, tag]",
            "[42, \"red\"]",
        ),
        (
            "let out = parallel { one = { let mut i = 0; i += 1; i }; two = parallel { x = 2 } }
[out.one, out.two.x]",
            "[1, 2]",
        ),
        (
            "let parallel = true\nif parallel { parallel { ok = parallel } } else { {} }",
            "{ ok = true }",
        ),
        (
            "let result = parallel { row = { a = 1; b = abort \"deferred\" } }\nresult.row.a",
            "1",
        ),
        (
            "fn fail() -> Int { throw \"stopped\" }
let result = try parallel { fail(); kept = 1 } catch { kept = 2 }
result.kept",
            "2",
        ),
    ] {
        assert_eq!(value(text), expected, "{text}");
    }
}

#[test]
fn parallel_has_independent_branches_and_does_not_let_control_escape() {
    for (text, expected) in [
        (
            "parallel { first = 1; next = first }",
            "is a result of this `parallel` block",
        ),
        (
            "parallel { next = first; first = 1 }",
            "is a result of this `parallel` block",
        ),
        ("parallel { x = 1; x = 2 }", "the result `x`"),
        ("parallel { wrong: Int = \"a\" }", "declared as `Int`"),
        (
            "fn bad(): {} { parallel {} }\nbad()",
            "not declared ordered",
        ),
        (
            "let mut x = 1\nparallel { y = { x := 2; x } }",
            "a `parallel` branch cannot change `x`",
        ),
        (
            "let mut x = 0\nparallel { y = [1].each(n => x += n) }",
            "a `parallel` branch cannot change `x`",
        ),
        (
            "fn f() -> Int { parallel { y = { return 1 } }; 0 }\nf()",
            "`return` cannot leave a `parallel` branch",
        ),
        (
            "for i in [1] { parallel { y = { break } } }",
            "`break` cannot leave a `parallel` branch",
        ),
    ] {
        let shown = failure(text);
        assert!(shown.contains(expected), "{text}: {shown}");
    }
    for item in [
        "1",
        "let x = 1",
        "mut x = 1",
        "a.b = 1",
        "x := 2",
        "[1] = 2",
        "...{ a = 2 }",
        "fn calc(): Int { 1 }",
        "defer print(1)",
    ] {
        let shown = failure(&format!("parallel {{ {item} }}"));
        assert!(
            shown.contains("a `parallel` branch must"),
            "{item}: {shown}"
        );
    }
}

/// `text` after the operations.
fn with_ops(text: &str) -> String {
    format!("{OPS}{text}")
}

macro_rules! failures {
    ($($name:ident: $text:expr,)*) => {
        $(
            #[test]
            fn $name() {
                insta::assert_snapshot!(failure(&with_ops($text)));
            }
        )*
    };
}

failures! {
    an_unordered_definition_that_calls_an_ordered_operation: "fn log(): {} { write(\"a\") }\nx = 1",
    one_whose_result_is_not_written: "fn log() { write(\"a\") }\nx = 1",
    one_that_writes_what_it_throws_and_not_its_result: "fn log() throws Error::Message { if true { throw \"no\" }; write(\"a\") }\nx = 1",
    one_that_calls_an_ordered_definition: "fn log() -> {} { write(\"a\") }\nfn twice(): {} { log() }\nx = 1",
    ordered_code_in_a_branch_a_loop_and_a_try: "fn branch(c: Bool): {} { if c { write(\"a\") } else { {} } }\nfn looped() { for i in 0..2 { write(\"{i}\") } }\nfn tried(): {} { try write(\"a\") catch {} }\nx = 1",
    an_ordered_lambda_given_to_a_call_only_parameter: "fn each(xs: List<Int>, f: (Int) -> {}): {} { for x in xs { f(x) }; {} }\nfn all(): {} { each([1, 2], x => write(\"{x}\")) }\nx = 1",
    an_ordered_lambda_given_where_an_unordered_callable_is_wanted: "fn each(xs: List<Int>, f: (Int): {}): {} { for x in xs { f(x) }; {} }\nfn all() -> {} { each([1, 2], x => write(\"{x}\")) }\nx = 1",
    a_definition_that_calls_its_escaping_parameter: "fn later(escaping body: () -> {}): {} { body() }\nx = 1",
    a_definition_that_gives_its_escaping_parameter_to_be_run: "fn run(f: () -> {}): {} { f() }\nfn later(escaping body: () -> {}): {} { run(body) }\nx = 1",
    a_method_whose_trait_member_is_unordered: "type Show = trait { fn show(): {} }\nimpl Show for Int { fn show(): {} { write(\"{this}\") } }\nx = 1",
    a_method_written_ordered_for_an_unordered_member: "type Show = trait { fn show(): {} }\nimpl Show for Int { fn show() -> {} { write(\"{this}\") } }\nx = 1",
    a_lambda_has_the_type_its_body_gives_it: "let log = () => write(\"a\")\nlet x: Int = log",
}

/// What is not ordered, or is ordered where it may be, is accepted.
#[test]
fn what_is_unordered_and_where_ordered_code_may_be() {
    let cases = [
        // An unordered operation needs no `->`.
        "fn build(): String { compile(\"a\") + compile(\"b\") }\nbuild",
        // A definition written `->` can do anything, and so can a file's
        // top level.
        "fn log() -> {} { write(\"a\") }\nlog",
        // A callable given to an `escaping` parameter is stored, not run
        // by the call.
        "fn keep(escaping f: () -> {}): () -> {} { f }\nfn later(): () -> {} { keep(() => write(\"a\")) }\nlater",
        // A call-only parameter that can be ordered is its callers' to
        // count: calling it is not ordered here.
        "fn each(xs: List<Int>, f: (Int) -> {}): {} { for x in xs { f(x) }; {} }\nfn sum(): {} { each([1, 2], _x => {}) }\nsum",
        // An unordered lambda given to a parameter that can be ordered.
        "fn run(f: () -> Int): Int { f() }\nfn one(): Int { run(() => 1) }\none()",
        // A definition that gives back a callable without calling it.
        "fn make(): () -> {} { () => write(\"a\") }\nmake",
        // A parameter given on to a call-only parameter that runs it.
        "fn run(f: () -> {}): {} { f() }\nfn twice(f: () -> {}): {} { run(f); run(f) }\ntwice",
    ];
    for case in cases {
        value(&with_ops(case));
    }
}

/// A lambda is ordered if its body is, which its type says, and which a
/// test of its type sees while the program runs.
#[test]
fn a_lambda_is_ordered_if_its_body_is() {
    assert_eq!(
        value(&with_ops(
            "let log = () => write(\"a\")\nlet one = () => 1\nlet built = () => compile(\"a\")\n[log is () -> {}, log is (): {}, one is (): Int, one is () -> Int, built is (): String]"
        )),
        "[true, false, true, true, true]"
    );
}
