//! Running programs from source text to a value or diagnostics.

use gcsl2::diagnostics::{Color, render};
use gcsl2::{MAX_NESTING, SourceMap, run};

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

/// The rendered diagnostics for `text`, which must fail.
fn failure(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    match outcome.value {
        Some(value) => panic!("`{text}` should fail, but gave {value}"),
        None => render(&outcome.diagnostics, &sources, Color::Never),
    }
}

/// The rendered warnings for `text`, which must run, followed by its value.
fn warned(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    let rendered = render(&outcome.diagnostics, &sources, Color::Never);
    match outcome.value {
        Some(value) if !outcome.diagnostics.is_empty() => format!("{rendered}value: {value}"),
        _ => panic!("`{text}` should run with warnings:\n{rendered}"),
    }
}

/// Checks each expression's value. Expected values are Python's, except
/// where a comment says otherwise.
fn values(cases: &[(&str, &str)]) {
    for (text, expected) in cases {
        assert_eq!(value(text), *expected, "`{text}`");
    }
}

#[test]
fn integer_arithmetic() {
    values(&[
        ("1 + 2 * 3", "7"),
        ("(1 + 2) * 3", "9"),
        ("10 - 2 - 3", "5"),
        ("7 // 2", "3"),
        ("-7 // 2", "-4"),
        ("7 // -2", "-4"),
        ("-7 % 2", "1"),
        ("7 % -2", "-1"),
        ("2 ** 10", "1024"),
        ("0 ** 0", "1"),
        ("2 ** 100", "1267650600228229401496703205376"),
        ("-2 ** 2", "-4"),
        ("(-2) ** 2", "4"),
        ("2 ** 3 ** 2", "512"),
        ("- - 3", "3"),
        ("0xff + 0o17 + 0b101", "275"),
        ("1_000_000", "1000000"),
        ("9223372036854775807 + 1", "9223372036854775808"),
    ]);
}

#[test]
fn true_division_gives_a_float() {
    values(&[
        ("6 / 3", "2.0"),
        ("1 / 3", "0.3333333333333333"),
        ("(2 ** 53 + 1) / 1", "9007199254740992.0"),
        ("1 / 2 ** 1074", "5e-324"),
        ("-1 / 2", "-0.5"),
    ]);
}

#[test]
fn float_arithmetic() {
    values(&[
        ("0.1 + 0.2", "0.30000000000000004"),
        ("1 + 2.5", "3.5"),
        ("2.5 * 2", "5.0"),
        ("-7.0 // 2.0", "-4.0"),
        ("-7.0 % 2.0", "1.0"),
        ("7.0 % -2.0", "-1.0"),
        ("-0.5 // 1.0", "-1.0"),
        ("0.5 % -1.0", "-0.5"),
        ("7 // 2.0", "3.0"),
        ("2.0 ** -1", "0.5"),
        ("2 ** 0.5", "1.4142135623730951"),
        ("1e16", "1e16"),
        ("1.5e-3", "0.0015"),
        ("1e-400", "0.0"),
        ("-0.0", "-0.0"),
    ]);
}

#[test]
fn logical_operators() {
    values(&[
        ("true and false", "false"),
        ("true or false", "true"),
        ("not true", "false"),
        ("not not true", "true"),
        // `and` binds tighter than `or`, and `not` tighter than both.
        ("true or false and false", "true"),
        ("not true or true", "true"),
        ("not false and false", "false"),
        // `not` binds looser than comparisons.
        ("not 1 == 2", "true"),
        ("1 < 2 and 2 < 3", "true"),
    ]);
}

#[test]
fn logical_operators_stop_early() {
    // The second operand would fail if it were evaluated.
    values(&[
        ("false and 1 // 0 == 0", "false"),
        ("true or 1 // 0 == 0", "true"),
    ]);
    assert!(failure("true and 1 // 0 == 0").starts_with("error: division by zero"));
}

#[test]
fn comparison_chains() {
    values(&[
        ("1 < 2 < 3", "true"),
        ("0 <= 5 < 10", "true"),
        ("0 <= 10 < 10", "false"),
        ("3 > 2 >= 2 > 1", "true"),
        ("1 < 2.5 < 3", "true"),
        // A chain stops at the first false comparison, so the operand after
        // it is never evaluated.
        ("3 < 2 < 1 // 0", "false"),
        ("(1 < 2) == true", "true"),
    ]);
    assert!(failure("1 < 2 < 1 // 0").starts_with("error: division by zero"));
}

#[test]
fn comparisons() {
    values(&[
        ("1 < 2", "true"),
        ("2 <= 1", "false"),
        ("1 == 1.0", "true"),
        ("1 != 1.5", "true"),
        ("2 ** 53 + 1 > 9007199254740992.0", "true"),
        ("2 ** 1024 > 1e308", "true"),
        ("0.0 == -0.0", "true"),
        ("true == true", "true"),
        ("true != false", "true"),
        ("(1 < 2) == true", "true"),
        ("1 + 1 == 2", "true"),
    ]);
}

#[test]
fn strings() {
    values(&[
        (r#""hello""#, r#""hello""#),
        (r#""""#, r#""""#),
        (r#""a" + "b""#, r#""ab""#),
        (r#""a\tb\n\"c\" \\ \u{1F600}""#, r#""a\tb\n\"c\" \\ 😀""#),
        (r#""{{braces}}""#, r#""{{braces}}""#),
        (r#""""say "hi" """"#, r#""say \"hi\" ""#),
        (r#"r"C:\new\{x}""#, r#""C:\\new\\{{x}}""#),
        ("\"one \\\n  two\"", r#""one   two""#),
        // Control characters are shown escaped.
        (r#""\u{7}""#, r#""\u{7}""#),
    ]);
}

#[test]
fn multi_line_strings_lose_their_indentation() {
    values(&[
        (
            "\"\"\"\n    first\n      second\n    \"\"\"",
            r#""first\n  second""#,
        ),
        ("\"\n  a\n\n  b\n  \"", r#""a\n\nb""#),
        ("r\"\"\"\n  a\\n\n  \"\"\"", r#""a\\n""#),
    ]);
}

#[test]
fn interpolation() {
    programs(&[
        (
            "let n = 3\n\"{n} items at {1.5} each: {n * 1.5}, {n > 2}\"",
            r#""3 items at 1.5 each: 4.5, true""#,
        ),
        ("let name = \"zlib\"\n\"lib{name}.so\"", r#""libzlib.so""#),
        (r#""{"in" + "ner"}""#, r#""inner""#),
        (r#""{ 1 + 1 }""#, r#""2""#),
    ]);
}

#[test]
fn comparing_strings() {
    values(&[
        (r#""a" < "b""#, "true"),
        (r#""b" == "b""#, "true"),
        (r#""a" != "b""#, "true"),
        (r#""ab" < "b""#, "true"),
        // Code points, not any locale's order.
        (r#""Z" < "a""#, "true"),
        (r#""é" > "z""#, "true"),
        (r#""a" <= "b" < "c""#, "true"),
    ]);
}

/// Checks each program's value.
fn programs(cases: &[(&str, &str)]) {
    values(cases);
}

#[test]
fn bindings() {
    programs(&[
        ("let x = 2\nx * 3", "6"),
        ("let x = 1\nlet x = x + 1\nx", "2"),
        ("let x: Float = 1\nx", "1.0"),
        ("let `let` = 2\n`let` * 2", "4"),
        ("let a = 1; let b = 2; a + b", "3"),
    ]);
}

#[test]
fn mutable_bindings() {
    programs(&[
        ("let mut n = 1\nn += 2\nn *= 3\nn", "9"),
        ("let mut n = 7\nn //= 2\nn", "3"),
        ("let mut f = 1.0\nf += 1\nf", "2.0"),
        (
            "let mut n = 1\nlet before = n\nn := 5\nbefore * 10 + n",
            "15",
        ),
        ("mut deps = 1\ndeps += 1", "{ deps = 2 }"),
        // An outer binding changed inside a block refers to the new value
        // after it, whether or not the block's value is ever computed.
        (
            "let mut n = 1\nlet a = n\nlet _o = { n := 5; b = 1 }\na * 10 + n",
            "15",
        ),
        ("let mut n = 1\nlet m = { n += 1; n * 10 }\nm + n", "22"),
    ]);
}

#[test]
fn a_file_with_fields_is_an_object() {
    programs(&[
        ("x = 1; y = x + 1", "{ x = 1; y = 2 }"),
        (
            "width = 3\nheight = 4\narea = width * height",
            "{ width = 3; height = 4; area = 12 }",
        ),
        ("`rust-1.83` = 1", "{ `rust-1.83` = 1 }"),
        ("", "{}"),
        (
            "let unused-but-fine = 1; _x = unused-but-fine",
            "{ _x = 1 }",
        ),
    ]);
}

#[test]
fn blocks() {
    programs(&[
        ("{ let t = 2; t * t }", "4"),
        ("{}", "{}"),
        ("let o = { a = { b = 1 } }\no.a.b", "1"),
        ("let o = { a = 1; b = 2 }\no.b", "2"),
        ("{ { { 1 } } }", "1"),
        ("let x = 2\n{ let y = x * 2; y + 1 }", "5"),
    ]);
}

#[test]
fn spreads() {
    programs(&[
        (
            "let base = { a = 1; b = 2 }\n{ ...base; b = 3 }",
            "{ a = 1; b = 3 }",
        ),
        ("{ ...{ a = 1 }; ...{ a = 2 } }", "{ a = 2 }"),
        ("{ ...{} }", "{}"),
        // A spread replaces a field declared above it, and the name follows.
        (
            "{ hello = 10; ...{ hello = 5 }; bye = hello * 2 }",
            "{ hello = 5; bye = 10 }",
        ),
        ("{ mut n = 1; ...{ n = 5 }; n += 1 }", "{ n = 6 }"),
        // Defaults, then overrides, then something derived from both.
        (
            "let overrides = { version = 2 }\n{ version = 1; ...overrides; url = version * 100 }",
            "{ version = 2; url = 200 }",
        ),
        ("{ x = 1.0; ...{ x = 2.0 } }.x", "2.0"),
    ]);
}

#[test]
fn line_breaks() {
    programs(&[
        ("x = 1 +\n  2", "{ x = 3 }"),
        ("x = 2\n  * 3", "{ x = 6 }"),
        ("x = (1\n+ 2)", "{ x = 3 }"),
        ("x = 1 \\ # more\n  + 2", "{ x = 3 }"),
        ("let o = { a = { b = 1 } }\no\n  .a\n  .b", "1"),
        ("let x\n  = 1\nx", "1"),
    ]);
}

#[test]
fn values_nobody_needs_are_never_computed() {
    programs(&[
        ("{ a = 1; b = 1 // 0 }.a", "1"),
        ("let o = { a = 1 // 0; b = 2 }\n{ ...o; a = 3 }.b", "2"),
        ("let o = { a = 1 // 0; b = 2 }\no.b", "2"),
        // `_` marks a binding as deliberately unused.
        ("let _x = 1 // 0\n2", "2"),
    ]);
    // A field is computed when the object is shown.
    assert!(failure("{ a = 1 // 0 }").starts_with("error: division by zero"));
}

#[test]
fn nesting_up_to_the_limit_evaluates() {
    // The root and the innermost literal take a level each, and each `(-`
    // takes two: the parentheses and the negation.
    let pairs = (MAX_NESTING as usize - 2) / 2;
    let text = format!("{}1{}", "(-".repeat(pairs), ")".repeat(pairs));
    let expected = if pairs.is_multiple_of(2) { "1" } else { "-1" };
    assert_eq!(value(&text), expected);
}

#[test]
fn deeper_nesting_is_refused_once_by_every_stage() {
    for text in [
        format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000)),
        vec!["1"; 100_000].join(" + "),
    ] {
        let rendered = failure(&text);
        assert_eq!(rendered.matches("error:").count(), 1, "{rendered}");
        assert!(rendered.starts_with("error: this expression is nested too deeply"));
    }
}

macro_rules! failures {
    ($($name:ident: $text:expr,)*) => {
        $(
            #[test]
            fn $name() {
                insta::assert_snapshot!(failure($text));
            }
        )*
    };
}

failures! {
    integer_division_by_zero: "1 // (2 - 2)",
    true_division_by_zero: "1 / 0",
    float_division_by_zero: "1.0 % 0.0",
    negative_integer_exponent: "2 ** -1",
    float_overflow: "1e308 * 10",
    float_literal_too_large: "1e400",
    integer_too_large: "2 ** 2 ** 21",
    integer_literal_too_large_for_float: "2 ** 1024 + 0.5",
    zero_to_negative_power: "0.0 ** -1",
    negative_to_fractional_power: "(-8.0) ** 0.5",
    adding_a_boolean: "true + 1",
    ordering_booleans: "true < false",
    negating_a_boolean: "-true",
    comparing_a_number_with_a_boolean: "1 == true",
    syntax_and_type_errors_together: "(true + 1) * (2 +",
    errors_are_reported_once: "(1 +) + true",
    comparing_a_comparison_in_parentheses: "(1 < 2) < 3",
    chain_pointing_both_ways_is_reported_once: "1 < 2 > 0",
    wrong_type_in_a_chain: "1 < true < 3",
    and_on_a_number: "1 and true",
    or_on_two_numbers: "1 or 2",
    not_on_a_number: "not 1",

    // Names.
    unknown_name: "nothing",
    name_with_an_operator_in_it: "let i = 1\ni+1",
    name_that_splits_two_ways: "let total = 1; let count = 2; let total-count = 3\ntotal-count-1",
    misspelled_name: "let total = 1\ntotl + 1",
    name_defined_later: "let a = b\nlet b = 1\na",
    binding_refers_to_the_one_before: "let x = x + 1",

    // Bindings.
    changing_a_let: "let x = 1\nx := 2\nx",
    changing_a_field: "x = 1\nx += 1",
    changing_the_type: "let mut x = 1\nx := true\nx",
    compound_assignment_changing_the_type: "let mut x = 1\nx += 1.5\nx",
    wrong_annotation: "let x: Bool = 1\nx",
    unknown_type: "let x: Integer = 1\nx",
    field_declared_twice: "x = 1\nx = 2",

    // Blocks and objects.
    unused_value: "1 + 1\n2",
    expression_after_fields: "x = 1\nx + 1",
    line_starting_with_minus: "total = 10\n  - 2",
    missing_field: "let o = { width = 1 }\no.widht",
    field_of_a_number: "let n = 1\nn.x",
    spread_of_a_number: "{ ...1 }",
    spread_changing_a_type: "{ x = 1; ...{ x = true } }",
    field_changing_a_spread_type: "{ ...{ x = 1 }; x = true }",
    spread_adds_no_names: "{ ...{ a = 1 }; b = a }",
    comparing_objects: "{} == {}",

    // Strings.
    adding_a_number_to_a_string: r#""total: " + 1"#,
    comparing_a_string_with_a_number: r#""1" < 2"#,
    interpolating_an_object: "let o = { a = 1 }\n\"{o}\"",
    unknown_string_tag: r#"sh"ls""#,
    unknown_escape_in_a_string: r#""\d+""#,
    subtracting_strings: r#""a" - "b""#,
}

macro_rules! warnings {
    ($($name:ident: $text:expr,)*) => {
        $(
            #[test]
            fn $name() {
                insta::assert_snapshot!(warned($text));
            }
        )*
    };
}

warnings! {
    unused_local_is_never_computed: "let x = 1 // 0\n2",
    mut_that_never_changes: "let mut x = 1\nx",
    value_overwritten_before_use: "let mut x = 1\nx := 2\nx",
    spread_field_differs_from_outer_name: "let version = 1\nlet base = { version = 2 }\n{ ...base; v = version }",
    spread_field_differs_from_local: "{ let v = 1; ...{ v = 2 }; w = v }",
}
