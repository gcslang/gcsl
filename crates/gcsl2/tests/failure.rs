//! Failure: `throw`, `try` and `catch`, the errors code can throw, guards,
//! and how failure and laziness meet.
//!
//! The test of failure and laziness is that a program gives the answer it
//! would in a language that is not lazy, except that a failure in a value
//! nobody needs does not happen. Each case here is one where getting a
//! rule wrong would change the answer. A list whose length is not known
//! before the program runs, as `xs` is in these, fails only while it runs.

use gcsl2::diagnostics::{Color, render};
use gcsl2::{SourceMap, run};

/// The value of `text`, as it is shown. The program must run without any
/// diagnostic, not even a warning.
fn value(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    match outcome.value {
        Some(value) if outcome.diagnostics.is_empty() => value.to_string(),
        _ => panic!(
            "`{text}` failed or warned:\n{}",
            render(&outcome.diagnostics, &sources, Color::Never)
        ),
    }
}

#[test]
fn returning_a_float_does_not_add_an_error_to_its_first_caller() {
    assert_eq!(
        value("fn real(): Float { 1.5 }\nfn value(): Float throws Never { real() }\nvalue()"),
        "1.5"
    );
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

/// The rendered diagnostics for `text`, which must run, with warnings,
/// followed by its value.
fn warned(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    let rendered = render(&outcome.diagnostics, &sources, Color::Never);
    match outcome.value {
        Some(value) if !outcome.diagnostics.is_empty() => format!("{rendered}value: {value}"),
        _ => panic!("`{text}` should run with warnings:\n{rendered}"),
    }
}

/// Checks each program's value.
fn values(cases: &[(&str, &str)]) {
    for (text, expected) in cases {
        assert_eq!(value(text), *expected, "`{text}`");
    }
}

/// A list of two items whose length is not known before the program runs.
const XS: &str = "let xs: List<Int> = [1, 2]\n";

fn with_xs(text: &str) -> String {
    format!("{XS}{text}")
}

#[test]
fn a_try_settles_its_result_before_choosing_a_side() {
    // The object has a field that fails: the `try` gives the fallback,
    // whole, never the object with its other field.
    assert_eq!(
        value(&with_xs(
            "let config = try { { host = \"h\"; port = xs[5] } } catch { { host = \"localhost\"; port = 80 } }\n[config.host, config.port]"
        )),
        r#"["localhost", 80]"#
    );
    // So does a list with an item that fails, however deep.
    assert_eq!(
        value(&with_xs(
            "let got = try [[1], [xs[5]]] catch [[0]]\ngot[0][0]"
        )),
        "0"
    );
}

#[test]
fn a_failure_is_handled_where_its_code_is_written() {
    // Defined outside, needed inside: not this `try`'s failure.
    insta::assert_snapshot!(failure(&with_xs(
        "let bad = xs[5]\nlet x = try bad catch 0\nx"
    )));
}

#[test]
fn a_try_around_a_name_explains_where_to_handle_the_failure() {
    let shown = failure(&with_xs("let bad = xs[5]\ntry (bad)"));
    assert!(shown.contains("`bad` is declared here"), "{shown}");
    assert!(shown.contains("around the call"), "{shown}");
    assert!(!shown.contains("its `catch`"), "{shown}");
    assert_eq!(
        value(&with_xs("fn read(): Int { xs[5] }\ntry read() catch 0")),
        "0"
    );
}

#[test]
fn an_unused_local_in_a_try_never_runs() {
    assert_eq!(
        value(&with_xs(
            "let y = try { let _unused = xs[9]; 5 } catch 0\ny"
        )),
        "5"
    );
}

#[test]
fn a_try_is_lazy() {
    // Nothing on a `try`'s line runs until its value is needed: here it
    // never is.
    assert_eq!(value(&with_xs("let _v = try xs[5] catch xs[6]\n1")), "1");
}

#[test]
fn throw_and_catch() {
    values(&[
        ("try (throw \"no\") catch 1", "1"),
        (
            "x = try (throw \"no\") catch err { Error::Message => \"{err}\" }",
            "{ x = \"no\" }",
        ),
        ("try 1 // 0", "Error::DivisionByZero{}"),
        (
            "fn half(n: Int): Int { if n % 2 != 0 { throw \"odd\" }; n // 2 }\n[try half(4) catch -1, try half(3) catch -1]",
            "[2, -1]",
        ),
    ]);
}

#[test]
fn an_abort_narrows_and_an_unused_abort_stays_lazy() {
    assert_eq!(
        value(
            r#"fn get(value: Int | None): Int {
    let _unused = abort "only if needed"
    if value == none { abort "no value" }
    value + 1
}
get(6)"#
        ),
        "7"
    );
}

#[test]
fn an_abort_can_guard_an_unordered_function() {
    for guard in [
        r#"abort "stopped""#,
        r#"if test { abort "stopped" }"#,
        r#"for item in [test] { if item { abort "stopped" }; {} }"#,
    ] {
        let text = format!("fn get(test: Bool): Int {{ {guard}; 7 }}\nget(true)");
        let shown = failure(&text);
        assert!(shown.contains("error: stopped"), "{shown}");
        assert!(shown.contains("this aborted the evaluation"), "{shown}");
    }
}

#[test]
fn a_call_that_gives_never_is_a_guard() {
    let declarations = r#"fn stop(): Never { abort "stopped" }
fn invoke(stop: (): Never throws Never): Int { stop(); 7 }
"#;
    for call in [
        "stop(); 7",
        "invoke(stop)",
        "if test { stop() }; 7",
        "for item in [test] { if item { stop() } }; 7",
        "while test { if test { stop() } }; 7",
        "match test { true => stop(); else => {} }; 7",
    ] {
        let text = format!("{declarations}fn run(test: Bool): Int {{ {call} }}\nrun(true)");
        let shown = failure(&text);
        assert!(shown.contains("error: stopped"), "{shown}");
    }
}

#[test]
fn a_loop_that_collects_written_as_a_statement_is_never_used() {
    // Computing the list would compute none of its items, so nothing in
    // the loop would run: the language design, section 8. The body can
    // throw, so the message says what the loop collects, not that it has
    // no effect.
    let shown = failure(
        "fn check(n: Int): Int { if n < 0 { throw \"negative\" }; n }\n\
        fn run(xs: List<Int>): Int { for x in xs { check(x) }; 1 }\nrun([-1])",
    );
    assert!(
        shown.contains("this loop collects a list that is never used"),
        "{shown}"
    );
    assert!(shown.contains("`List<Int>`"), "{shown}");
    assert!(!shown.contains("no effect"), "{shown}");
}

#[test]
fn an_if_without_else_whose_branch_gives_nothing_makes_a_guard_loop() {
    // An `if` without `else` gives `{}` when its branch gives `{}` or
    // `Never` (the language design, section 7), so each loop is a guard.
    let declarations = "fn stop(): Never { abort \"negative\" }\n";
    for (body, error) in [
        ("if p < 0 { throw \"negative\" }", "error: negative"),
        ("if p < 0 { assert p >= 0 }", "assertion failed"),
        ("if p < 0 { stop() }", "error: negative"),
        (
            "if p < 0 { throw \"negative\" } else if p > 9 { throw \"large\" }",
            "error: negative",
        ),
    ] {
        let text = format!(
            "{declarations}fn check(ports: List<Int>): Int {{ for p in ports {{ {body} }}; 1 }}\n\
            check([1, -2])"
        );
        let shown = failure(&text);
        assert!(shown.contains(error), "{body}: {shown}");
        let fine = text.replace("check([1, -2])", "check([1, 2])");
        assert_eq!(value(&fine), "1", "{body}");
    }
    // A loop that only assigns in its `if` changes what it assigns.
    assert_eq!(
        value(
            "fn bad(ports: List<Int>): Int { let mut n = 0; for p in ports { if p < 0 { n += 1 } }; n }\n\
            bad([1, -2, -3])"
        ),
        "2"
    );
}

#[test]
fn an_if_without_else_whose_branch_gives_a_value_gives_it_or_none() {
    assert_eq!(value("[if true { 1 }, if false { 1 }]"), "[1, none]");
    let shown = failure("let x: Int = if true { 1 }\nx");
    assert!(shown.contains("`Int | None`"), "{shown}");
}

#[test]
fn a_call_that_gives_never_narrows_the_other_branch() {
    let text = r#"fn stop(): Never { abort "stopped" }
fn get(value: Int?): Int {
    if value == none { stop() }
    value + 1
}
get(6)"#;
    assert_eq!(value(text), "7");
}

#[test]
fn a_function_that_returns_cannot_declare_never() {
    let shown = failure("fn wrong(): Never { 7 }\nwrong()");
    assert!(
        shown.contains("the result is declared as `Never`"),
        "{shown}"
    );
}

#[test]
fn a_standalone_unit_call_runs_even_without_a_declared_failure() {
    for stmt in [
        "stop(true)",
        "if true { stop(true) }",
        "match true { true => stop(true); else => {} }",
        "for x in [true] { stop(x) }",
        "for x in [true] { if x { stop(true) }; {} }",
        "while true { stop(true) }",
    ] {
        let text = format!(
            r#"fn stop(b: Bool): {{}} throws Never {{ if b {{ abort "stopped" }}; {{}} }}
               fn run(): Int {{ {stmt}; 7 }}
               run()"#
        );
        let shown = failure(&text);
        assert!(shown.contains("error: stopped"), "{stmt}: {shown}");
    }
    assert_eq!(value("fn noop(): {} { {} }\nnoop()\n7"), "7");
    assert_eq!(
        value("fn stop(): {} { abort \"unused\" }\nlet _x = stop()\n7"),
        "7"
    );
    assert!(failure("fn row() { x = 1 }\nrow()\n7").contains("never used"));
}

#[test]
fn assignment_alone_does_not_force_a_fallible_branch_or_loop() {
    for stmt in [
        "if 1 // 0 == 1 { n += 1 }",
        "if true { n += 1 // 0 }",
        "match 1 // 0 { 1 => { n += 1 }; else => {} }",
        "for x in [1] { if 1 // 0 == x { n += 1 } }",
        "while 1 // 0 == 1 { n += 1 }",
    ] {
        let code = format!("let mut n = 1\nlet before = n\n{stmt}\nbefore");
        assert_eq!(value(&code), "1", "{stmt}");
        assert!(failure(&format!("{code} + n")).contains("zero"), "{stmt}");
    }
}

#[test]
fn a_never_guard_in_an_unused_binding_does_not_escape_it() {
    let text = r#"fn stop(): Never { abort "only if needed" }
fn run(test: Bool): Int {
    let _unused = if test { stop() }
    7
}
run(true)"#;
    assert_eq!(value(text), "7");
}

#[test]
fn an_abort_needs_a_string_or_an_error() {
    for reason in ["42", "true", "none", "{}", "[\"reason\"]"] {
        let shown = failure(&format!("abort {reason}"));
        assert!(
            shown.contains("`abort` needs a string or an error"),
            "{shown}"
        );
        assert!(shown.contains("this is "), "{shown}");
    }
}

#[test]
fn abort_can_be_a_quoted_field_name() {
    assert_eq!(value("{ `abort` = 7 }"), "{ `abort` = 7 }");
}

#[test]
fn an_abort_alone_does_not_make_a_try_catch_anything() {
    for text in [
        r#"try (abort "stopped") catch 7"#,
        r#"fn test(flag: Bool): Int {
    try { if flag { abort "stopped" } else { abort "also stopped" } } catch 7
}
test(true)"#,
    ] {
        let shown = failure(text);
        assert!(shown.contains("nothing in it can throw"), "{shown}");
        assert!(shown.contains("error: stopped"), "{shown}");
        assert!(shown.contains("this aborted the evaluation"), "{shown}");
    }
}

#[test]
fn a_catch_handles_a_throw_but_passes_an_abort_with_the_same_error() {
    let text = r#"fn run(stop: Bool): Int {
    try {
        if stop { abort Error::Message{ "stopped" } }
        throw Error::Message{ "stopped" }
    } catch 7
}"#;
    assert_eq!(value(&format!("{text}\nrun(false)")), "7");
    let shown = failure(&format!("{text}\nrun(true)"));
    assert!(shown.contains("this aborted the evaluation"), "{shown}");
    assert!(!shown.contains("nothing in it can throw"), "{shown}");
}

#[test]
fn a_try_does_not_force_an_unused_field_that_only_aborts() {
    assert!(
        warned(
            r#"let fields = try { { ok = 7; unused = abort "only if needed" } }
fields.ok"#
        )
        .ends_with("value: 7")
    );
}

#[test]
fn errors_flow_through_callables() {
    // `apply` throws what the callable given to it throws, so the arms
    // need no `else`.
    assert_eq!(
        value(
            "fn apply(f: (Int): Int, x: Int): Int { f(x) }\ntry apply(n => n // 0, 1) catch err { Error::DivisionByZero => 0 }"
        ),
        "0"
    );
}

#[test]
fn making_a_closure_and_calling_it_have_separate_errors() {
    let setup =
        "fn bad(): Int { 1 // 0 }\nfn wrap(escaping f: (): Int) { () => f() }\nlet g = wrap(bad)\n";
    assert_eq!(
        value(&format!(
            "{setup}try g() catch err {{ Error::DivisionByZero => 4 }}"
        )),
        "4"
    );
    let wrong = failure(&format!("{setup}let a: Int = try g()\na"));
    assert!(wrong.contains("Error::DivisionByZero"), "{wrong}");
    let unused = warned(
        "fn bad(): Int { 1 // 0 }\nfn wrap(escaping f: (): Int) { () => f() }\ntry wrap(bad)",
    );
    assert!(unused.contains("cannot fail"), "{unused}");
}

#[test]
fn a_nested_definition_keeps_the_parameters_of_its_declaring_scope() {
    let text = r#"fn bad(): Int { 1 // 0 }
fn later(escaping f: (): Int) {
    fn read(): Int { f() }
    fn next(): Int { read() }
    next
}
let read = later(bad)
try read() catch err { Error::DivisionByZero => 0 }"#;
    assert_eq!(value(text), "0");
    assert_eq!(
        value(&text.replace("    next\n", "    () => next()\n")),
        "0"
    );
}

#[test]
fn callback_errors_follow_the_argument_through_returned_functions() {
    let text = r#"fn bad(): Int { 1 // 0 }
fn good(): Int { 7 }
fn wrap(escaping callback: (): Int) { () => callback() }
fn forward(escaping f: (): Int) { wrap(f) }
fn pair(escaping a: (): Int, escaping b: (): Int) {
    first = forward(a)
    second = () => b()
}
let p = pair(good, bad)
let q = pair(bad, good)
let x: Int = p.first()
let y: Int = q.second()
[x, try p.second() catch err { Error::DivisionByZero => 1 },
 try q.first() catch err { Error::DivisionByZero => 2 }, y]"#;
    assert_eq!(value(text), "[7, 1, 2, 7]");
}

#[test]
fn a_try_around_code_that_cannot_fail_is_warned_about() {
    insta::assert_snapshot!(warned("try 1 + 1 catch 0"));
}

#[test]
fn a_guard_runs_before_its_block_gives_its_value() {
    // Reading a field declared above a guard still runs the guard first.
    insta::assert_snapshot!(failure(
        "o = { a = 1; if a == 1 { throw \"guarded\" }; b = 2 }\nx = o.a"
    ));
    // A guard is as lazy as the call it is in: writing the call runs
    // nothing.
    assert_eq!(
        value(
            "fn check(n: Int): Int { if n < 0 { throw \"negative\" }; n }\nlet _unused = check(-1)\n1"
        ),
        "1"
    );
    // A `let` is never a guard.
    assert_eq!(
        value(&with_xs("fn f(): Int { let _y = xs[10]; 1 }\nf()")),
        "1"
    );
}

#[test]
fn a_guard_in_a_loop_that_gives_an_empty_object_runs_when_needed() {
    let definition = "fn check(): Int { for x in [1] { assert x > 1 }; 1 }";
    assert!(failure(&format!("{definition}\ncheck()")).contains("assertion failed"));
    assert_eq!(value(&format!("{definition}\ntry check() catch 2")), "2");
    assert_eq!(
        value(&format!("{definition}\nlet _unused = check()\n1")),
        "1"
    );
    assert_eq!(
        value(
            "fn check(): Int { while true { if true { assert false; {} }; {} }; 1 }\ntry check() catch 2"
        ),
        "2"
    );
}

/// As above, in a definition that reads a value of its own file, which has
/// no answer of its own: the program checks it where it reaches it.
#[test]
fn a_guard_in_a_loop_runs_in_a_definition_checked_in_place() {
    let definition = "let n = 1\nfn check(): Int { for x in [n] { assert x > 1 }; 1 }";
    assert!(failure(&format!("{definition}\ncheck()")).contains("assertion failed"));
    assert_eq!(value(&format!("{definition}\ntry check() catch 2")), "2");
    assert_eq!(
        value(&format!("{definition}\nlet _unused = check()\n1")),
        "1"
    );
}

#[test]
fn a_plain_value_that_can_throw_is_still_never_used() {
    insta::assert_snapshot!(failure(&with_xs("fn f(): Int { xs[10]; 1 }\nf()")));
}

#[test]
fn assert() {
    values(&[
        (
            "fn half(n: Int): Int {\n    assert n % 2 == 0\n    n // 2\n}\nhalf(10)",
            "5",
        ),
        (
            "fn half(n: Int): Int {\n    assert n % 2 == 0\n    n // 2\n}\ntry half(3) catch err { Error::Assertion => err.condition }",
            "\"n % 2 == 0\"",
        ),
        // An error after the comma is thrown in its place.
        (
            "let port = 0\nfn check(): {} { assert port > 0, Error::BadPort{ port = port } }\ntry check() catch err { Error::BadPort => err.port }",
            "0",
        ),
        // `assert` narrows for the rest of the block.
        (
            "fn f(x: Int?): Int {\n    assert x != none\n    x + 1\n}\nf(1)",
            "2",
        ),
    ]);
}

#[test]
fn an_assertion_reports_its_parts() {
    insta::assert_snapshot!(failure(
        "let vm = { status = \"stopped\"; cpus = 2 }\nassert vm.cpus == 4, \"the VM has the wrong number of CPUs\"\nx = 1"
    ));
    // Long values are shown as a difference.
    insta::assert_snapshot!(failure(
        "let a = \"the quick brown fox jumps over the lazy dog and runs\"\nlet b = \"the quick brown fox jumps over the lazy cat and runs\"\nassert a == b\nx = 1"
    ));
}

#[test]
fn a_throwing_branch_narrows_what_follows_it() {
    assert_eq!(
        value(
            "fn f(x: Int?): Int { if x == none { throw \"no x\" }; x + 1 }\n[f(1), try f(none) catch -1]"
        ),
        "[2, -1]"
    );
}

#[test]
fn throwing_a_caught_error_again_keeps_its_trace() {
    insta::assert_snapshot!(failure(&with_xs(
        "fn get(i: Int): Int { xs[i] }\nfn wrapped(): Int { try get(5) catch err { else => throw err } }\nw = wrapped()"
    )));
}

#[test]
fn skipping_message_dispatch_preserves_builtin_errors_and_checks_written_methods() {
    for text in [
        "1 // 0",
        "try (1 // 0) catch e { else => throw e }",
        "try (1 // 0) catch e { else => abort e }",
    ] {
        let rendered = failure(text);
        assert!(
            rendered.starts_with("error: division by zero"),
            "{rendered}"
        );
    }
    assert_eq!(
        value("Error::DivisionByZero{}.message()"),
        r#""division by zero""#
    );
    let rendered = failure(
        "type Error::Bad = {}\nimpl Error for Error::Bad { fn message(): String { 123 } }\n1",
    );
    assert!(
        rendered.contains("the result is declared as `String`"),
        "{rendered}"
    );
}

#[test]
fn a_cause_is_shown_after_the_error() {
    insta::assert_snapshot!(failure(
        "type Error::NotFound = { path: String }\nimpl Error for Error::NotFound { fn message(): String { \"{this.path} was not found\" } }\nfn load(path: String): Int { throw Error::NotFound{ path = path } }\nfn config(): Int { try load(\"a.conf\") catch err { else => throw \"could not load the config\" from err } }\nc = config()"
    ));
}

#[test]
fn aborts_cannot_be_caught() {
    insta::assert_snapshot!(failure(
        "fn f(n: Int): Int { f(n + 1) }\nx = try f(0) catch 1"
    ));
    insta::assert_snapshot!(failure("x = try 2 ** (2 ** 21) catch 1"));
}

#[test]
fn a_try_leaves_alone_what_cannot_fail() {
    // An endless stream, which a `try` that computed it would never
    // finish.
    assert_eq!(
        warned(
            "type Stream = { head: Int; tail: Stream }\nfn nat(n: Int): Stream { { head = n; tail = nat(n + 1) } }\nlet s = try nat(0) catch { head = -1; tail = nat(0) }\ns.tail.tail.head"
        )
        .rsplit("value: ")
        .next(),
        Some("2")
    );
}

#[test]
fn implicit_members_that_meet_must_agree() {
    insta::assert_snapshot!(failure(
        "fn a(n: Int): Int { if n > 0 { throw Error::Bad{ code = n } }; 1 }\nfn b(n: Int): Int { if n > 0 { throw Error::Bad{ reason = \"x\" } }; 1 }\nx = try [a(1), b(1)] catch err { Error::Bad => 0 }"
    ));
}

#[test]
fn a_catch_must_handle_every_error() {
    insta::assert_snapshot!(failure(&with_xs(
        "x = try xs[5] // xs[0] catch err { Error::DivisionByZero => 0 }"
    )));
    // An arm for an error that cannot happen is warned about.
    insta::assert_snapshot!(warned(
        "try 1 // 0 catch err { Error::DivisionByZero => 0; Error::IndexOutOfRange => 1 }"
    ));
}

#[test]
fn a_written_claim_is_checked() {
    insta::assert_snapshot!(failure(
        "fn f(n: Int): Int throws Error::Message { n // 0 }\ng = f"
    ));
    assert_eq!(
        value(
            "fn f(n: Int): Int throws Error::DivisionByZero { 10 // n }\ntry f(0) catch err { Error::DivisionByZero => -1 }"
        ),
        "-1"
    );
}

#[test]
fn a_definition_does_not_throw_what_its_try_catches() {
    // Whether its errors are written or not, and whether what it calls
    // can throw anything, as a method of a trait can, or a member.
    for callee in [
        "fn inner(value: ToString): String { value.toString() }",
        "fn inner(value: ToString): String { if value is Int { throw \"big\" }; \"s\" }",
    ] {
        for (clause, handler) in [
            ("", "\"caught\""),
            ("throws Never", "\"caught\""),
            ("", "abort error"),
        ] {
            let text = format!(
                "{callee}
fn show(): String {clause} {{ try {{ inner(2) }} catch error {{ else => {handler} }} }}
fn announce(): String throws Never {{ show() }}
announce()"
            );
            // It is checked; one that aborts aborts while it runs.
            let mut sources = SourceMap::new();
            let outcome = run(&mut sources, "input", &text);
            let rendered = render(&outcome.diagnostics, &sources, Color::Never);
            assert!(
                outcome.value.is_some() || rendered.contains("this aborted the evaluation"),
                "`{text}`:\n{rendered}"
            );
        }
    }
}

#[test]
fn a_definition_throws_what_its_catch_throws() {
    // Thrown in the `catch`, or by a definition it calls.
    for handler in ["throw \"again\"", "inner(2)"] {
        let rendered = failure(&format!(
            "fn inner(value: Int): String {{ if value > 1 {{ throw \"big\" }}; \"s\" }}
fn show(): String throws Never {{ try {{ throw \"first\" }} catch error {{ else => {handler} }} }}
show()"
        ));
        assert!(
            rendered.contains("this definition can also throw `Error::Message`"),
            "{rendered}"
        );
    }
    // And a definition that does not say what it throws throws it too.
    let rendered = failure(
        "fn show(): String { try { throw \"first\" } catch error { else => throw \"again\" } }
fn announce(): String throws Never { show() }
announce()",
    );
    assert!(
        rendered.contains("this definition can also throw `Error::Message`"),
        "{rendered}"
    );
}

#[test]
fn what_mutual_recursion_finds_after_a_claim_was_checked_still_counts() {
    // `f` is checked while `h` is, so what `g` throws through `h` is
    // found only after `f`'s body: the `catch` in `f` has no arm for it,
    // and it escapes, whether `f` says what it throws or not, and with no
    // `try` at all.
    let cycle = |f: &str, g: &str, check: &str| {
        format!(
            "fn h(n: Int): Int {{ if n > 3 {{ throw \"deep\" }}; f(n + 1) }}
{f}
fn g(n: Int): Int {{ if n == 0 {{ {g} }} else {{ h(n) }} }}
{check}
check()"
        )
    };
    let caught = "{ try { g(n) } catch error { Error::DivisionByZero => 0 } }";
    for (f, g, check, line) in [
        (
            format!("fn f(n: Int): Int {caught}"),
            "1 // n",
            "fn check(): Int throws Never { f(1) }",
            4,
        ),
        (
            format!("fn f(n: Int): Int throws Never {caught}"),
            "1 // n",
            "fn check(): Int { f(1) }",
            2,
        ),
        (
            "fn f(n: Int): Int throws Never { g(n) }".to_string(),
            "0",
            "fn check(): Int { f(1) }",
            2,
        ),
    ] {
        let rendered = failure(&cycle(&f, g, check));
        assert!(
            rendered.contains("this definition can also throw `Error::Message`")
                && rendered.contains(&format!("input:{line}:")),
            "{rendered}"
        );
    }
}

#[test]
fn every_recursive_caller_learns_the_finished_callees_errors_once() {
    // Both claims are checked before root finishes. A new call by root
    // must not displace the earlier edge or report either claim twice.
    let rendered = failure(
        r#"fn root(n: Int): Int { if n == 0 { throw "deep" } else { b(n - 1) + a(n - 1) } }
fn a(n: Int): Int throws Never { root(n) }
fn b(n: Int): Int throws Never { root(n) }
root(1)"#,
    );
    assert_eq!(
        rendered
            .matches("this definition can also throw `Error::Message`")
            .count(),
        2,
        "{rendered}"
    );
    for line in [2, 3] {
        assert!(rendered.contains(&format!("input:{line}:")), "{rendered}");
    }
}

#[test]
fn two_recursive_paths_to_one_error_break_a_claim_once() {
    for (body, via) in [
        ("a(n) + c(n)", "fn c(n: Int): Int { a(n) }"),
        ("a(n) + (try a(n) catch 0)", ""),
    ] {
        let rendered = failure(&format!(
            r#"fn a(n: Int): Int {{ if n <= 0 {{ throw "deep" }} else {{ b(n - 1) }} }}
fn b(n: Int): Int throws Never {{ {body} }}
{via}
try a(1) catch 123"#
        ));
        assert_eq!(
            rendered
                .matches("this definition can also throw `Error::Message`")
                .count(),
            1,
            "{body}\n{rendered}"
        );
    }
}

#[test]
fn retrying_a_loop_or_lambda_still_reports_a_broken_recursive_claim() {
    for body in [
        "let mut result = none; for i in 0..1 { result := a(i) }",
        "let mut result = 0; for i in 0..1 { result := a(i) }",
        "let apply = x => a(x); let result = apply(0)",
        "let apply = (x: Int) => a(x); let result = apply(0)",
        "let mut result = none; for i in 0..1 { for j in 0..1 { result := a(i + j) } }",
    ] {
        let rendered = failure(&format!(
            r#"fn z() {{
    {body}
    fn a(n: Int): Int {{ if n <= 0 {{ throw "deep" }} else {{ b(n - 1) }} }}
    fn b(n: Int): Int throws Never {{ a(n) }}
    result
}}
try z() catch 123"#
        ));
        assert_eq!(
            rendered
                .matches("this definition can also throw `Error::Message`")
                .count(),
            1,
            "{body}\n{rendered}"
        );
        assert!(rendered.contains("input:4:"), "{body}\n{rendered}");
    }
}

#[test]
fn a_try_cannot_change_or_leave_the_code_around_it() {
    insta::assert_snapshot!(failure(
        "mut x = 1\ny = try { x := 2 } catch {}\nfn f(): Int { try { return 1 } catch 2 }"
    ));
}

#[test]
fn an_uncaught_message_is_its_message() {
    insta::assert_snapshot!(failure(
        "fn port(text: String): Int { if text == \"\" { throw \"no port set\" }; 80 }\np = port(\"\")"
    ));
}

#[test]
fn a_callable_type_says_what_it_throws() {
    // A callable fits a type that says it throws more than it does.
    assert_eq!(
        value(
            "fn g(n: Int): Int { 10 // n }\nlet f: (Int): Int throws Error::DivisionByZero = g\ntry f(0) catch err { Error::DivisionByZero => 1 }"
        ),
        "1"
    );
    insta::assert_snapshot!(failure(
        "fn g(n: Int): Int { 10 // n }\nlet f: (Int): Int throws Error::Message = g\nx = f(1)"
    ));
}

#[test]
fn definitions_that_call_each_other_throw_what_each_throws() {
    // `odd` is checked while `even` is, so it sees all that `even` throws
    // only once `even` is done.
    let program = "fn even(n: Int): Bool { if n == 0 { throw Error::A{} } else { odd(n - 1) } }\nfn odd(n: Int): Bool { if n == 0 { throw \"x\" } else { even(n - 1) } }\na = try even(3) catch err { Error::Message => false; Error::A => true }\n";
    assert_eq!(
        value(&format!(
            "{program}b = try odd(1) catch err {{ Error::Message => false; Error::A => true }}"
        )),
        "{ even = <fn even>; odd = <fn odd>; a = false; b = true }"
    );
    insta::assert_snapshot!(failure(&format!(
        "{program}b = try odd(1) catch err {{ Error::Message => false }}"
    )));
}

#[test]
fn narrowing_holds_only_where_the_guard_has_run() {
    // A block whose guard teaches `x != none` may never run, so after it
    // nothing is known.
    insta::assert_snapshot!(failure(
        "fn f(x: Int?): Int { let _v = { assert x != none; 1 }; x + 1 }\ny = f(none)"
    ));
    // Nor does an `if` inside another expression teach anything: an
    // argument is computed only if the callee needs it.
    insta::assert_snapshot!(failure(
        "fn g(v: Int): {} { assert v >= 0 }\nfn f(x: Int?): Int { g(if x == none { throw \"no\" } else { 1 }); x + 1 }\ny = f(none)"
    ));
}
