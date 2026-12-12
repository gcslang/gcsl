//! The bundled methods through the public interface.

use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{
    Bindings, Load, MemoryHost, Options, Program, Sequential, SourceMap, Stop, View, Want,
};

fn show(source: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = gcsl2::run(&mut sources, "methods", source);
    let diagnostics = render(&outcome.diagnostics, &sources, Color::Never);
    assert!(diagnostics.is_empty(), "{source}\n{diagnostics}");
    outcome.value.expect("the program gave a value").to_string()
}

fn cases(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        assert_eq!(show(source), *expected, "{source}");
    }
}

#[test]
fn strings_use_code_points_and_unicode_properties() {
    cases(&[
        (r#"["aé🙂".len(), "e\u{301}".len(), "".len()]"#, "[3, 2, 0]"),
        (
            r#"["".isEmpty(), " ".isEmpty(), "\u{2003}\n".isBlank(), "".isBlank(), "a ".isBlank()]"#,
            "[true, false, true, true, false]",
        ),
        (
            r#"["aé🙂".contains("é🙂"), "aé🙂".contains("éa"), "".contains("")]"#,
            "[true, false, true]",
        ),
        (
            r#"["αβ".startsWith("α"), "αβ".startsWith("β"), "αβ".startsWith(""), "αβ".endsWith("β"), "αβ".endsWith("α"), "αβ".endsWith("")]"#,
            "[true, false, true, true, false, true]",
        ),
        (
            r#"["🙂éé".indexOf("é"), "🙂éé".lastIndexOf("é"), "ééé".lastIndexOf("éé"), "é".indexOf(""), "é".lastIndexOf(""), "é".indexOf("a"), "é".lastIndexOf("a")]"#,
            "[1, 2, 1, 0, 1, none, none]",
        ),
        (
            r#"["\u{2003}\t".isWhitespace(), "".isWhitespace(), " a".isWhitespace(), "éβ".isAlphabetic(), "é1".isAlphabetic(), "".isAlphabetic(), "٤²".isNumeric(), "٤β".isNumeric(), "".isNumeric(), "".isAscii(), "abc".isAscii(), "β".isAscii()]"#,
            "[true, false, false, true, false, false, true, false, false, true, true, false]",
        ),
        (
            r#"["é".compare("a"), "a".compare("é"), "α".compare("α"), "a".compare("aa")]"#,
            "[1, -1, 0, -1]",
        ),
    ]);
}

#[test]
fn strings_can_be_changed_and_taken_apart() {
    cases(&[
        (
            r#"["éx".removePrefix("é"), "éx".removePrefix("x"), "aé".removeSuffix("é"), "aé".removeSuffix("a"), "aé".removeSuffix("")]"#,
            r#"["x", "éx", "a", "aé", "aé"]"#,
        ),
        (
            r#"["été".replace("é", "e"), "été".replace("é", "e", limit = 1), "été".replace("é", "e", limit = 0), "été".replace("é", "e", limit = none), "é".replace("", "-"), "aaa".replace("aa", "b")]"#,
            r#"["ete", "eté", "été", "ete", "-é-", "ba"]"#,
        ),
        (
            r#"["Straße".upper(), "ΟΣ".lower(), "İ".lower(), "".upper(), "".lower(), "e\u{301}🙂".reverse()]"#,
            "[\"STRASSE\", \"ος\", \"i\u{307}\", \"\", \"\", \"🙂\u{301}e\"]",
        ),
        (
            r#"["é".repeat(2), "é".repeat(0), "".repeat(10 ** 50), "a".padStart(3), "a".padEnd(3), "a".padStart(4, fill = "é🙂"), "a".padEnd(4, fill = "é🙂"), "é🙂".padEnd(1, fill = ""), "".padStart(1, fill = "🙂")]"#,
            r#"["éé", "", "", "  a", "a  ", "é🙂éa", "aé🙂é", "é🙂", "🙂"]"#,
        ),
        (
            r#"["a\r\n\u{2003}\nβ\n".indent("> "), "".indent("x"), "a\rb".indent("x"), "a\nb".indent("")]"#,
            r#"["> a\r\n \n> β\n", "", "xa\rb", "a\nb"]"#,
        ),
        (
            r#"["a\r\nβ\n".lines(), "".lines(), "\n\n".lines(), "a\rb".lines(), "a\r".lines()]"#,
            r#"[["a", "β"], [], ["", ""], ["a\rb"], ["a\r"]]"#,
        ),
        (
            r#"["é🙂".codePoints(), "".codePoints(), String.fromCodePoints([233, 128578]), String.fromCodePoints([]), String.fromCodePoints([0, 1114111]).codePoints()]"#,
            r#"[[233, 128578], [], "é🙂", "", [0, 1114111]]"#,
        ),
    ]);
}

#[test]
fn repeating_and_padding_copy_whole_patterns_before_the_partial_tail() {
    let pattern = "é🙂a";
    for count in [0, 1, 2, 7, 8, 9, 255, 256, 257] {
        let expected = pattern.repeat(count);
        let width = 3 * count + 3;
        assert_eq!(
            show(&format!(
                r#"let p = "{pattern}"
                [p.repeat({count}), "📦".padEnd({width}, fill = p), "📦".padStart({width}, fill = p)]"#
            )),
            format!(r#"["{expected}", "📦{expected}é🙂", "{expected}é🙂📦"]"#),
        );
    }
}

#[test]
fn trimming_uses_a_set_of_code_points_or_unicode_whitespace() {
    cases(&[
        (
            r#"["\u{2003}a\r\n".trim(), "\u{2003}a\r\n".trimStart(), "\u{2003}a\r\n".trimEnd()]"#,
            r#"["a", "a\r\n", " a"]"#,
        ),
        (
            r#"["é🙂été🙂".trim("é🙂"), "é🙂été🙂".trimStart("é🙂"), "é🙂été🙂".trimEnd("é🙂"), "é🙂".trim(chars = "é🙂"), " é ".trim(""), "  ".trim()]"#,
            r#"["t", "té🙂", "é🙂ét", "", " é ", ""]"#,
        ),
    ]);
}

#[test]
fn trimming_long_sets_can_search_further_and_reuse_earlier_matches() {
    cases(&[
        (
            r#"let set = "x".repeat(20000) + "é🙂a📦"
            let text = "é".repeat(10000) + "🙂" + "éa" + "ok" + "📦aé"
            [text.trim(set), text.trimStart(set), text.trimEnd(set).len(), "é".repeat(10000).trim(set)]"#,
            r#"["ok", "ok📦aé", 10005, ""]"#,
        ),
        (
            r#"let set = "x".repeat(1000) + "🙂"
            let text = "🙂".repeat(100) + "y" + "🙂".repeat(100)
            [text.trim(set), "xé🙂".trim(set), "abc".trim(set), "".trim(set)]"#,
            r#"["y", "é", "abc", ""]"#,
        ),
    ]);
}

#[test]
fn splitting_keeps_empty_parts_and_the_remainder_after_a_separator() {
    cases(&[
        (
            r#"["a,b,c".split(",", limit = 2), ",a,,b,".split(","), "".split(","), "a,b".split(",", limit = 1)]"#,
            r#"[["a", "b,c"], ["", "a", "", "b", ""], [""], ["a,b"]]"#,
        ),
        (
            r#"["α🙂é🙂β".split("🙂", limit = 2), "aaa".split("aa"), "a,b".split(separator = ",", limit = 10 ** 30)]"#,
            r#"[["α", "é🙂β"], ["", "a"], ["a", "b"]]"#,
        ),
    ]);
}

#[test]
fn splitting_on_whitespace_keeps_the_capped_tail_as_written() {
    cases(&[
        (
            r#"["a  b  c".split(limit = 2), " \u{2003}é\t🙂  \n".split(), " \t ".split(), "".split()]"#,
            r#"[["a", "b  c"], ["é", "🙂"], [], []]"#,
        ),
        (
            r#"["  a  b \t".split(limit = 2), "  a  b \t".split(limit = 3), "  a  b \t".split(limit = 1), "".split(limit = 1)]"#,
            r#"[["a", "b \t"], ["a", "b"], ["  a  b \t"], [""]]"#,
        ),
    ]);
}

#[test]
fn splitting_reports_invalid_separators_and_limits() {
    cases(&[(
        r#"
fn problem(separator: String?, limit: Int?): String {
    try { "x".split(separator, limit = limit).len().toString() }
    catch err { Error::InvalidArgument => err.parameter }
}
[problem("", 1), problem(",", 0), problem(none, -1)]
"#,
        r#"["separator", "limit", "limit"]"#,
    )]);
}

#[test]
fn ranges_report_their_written_bounds_and_inclusion() {
    cases(&[
        (
            "let r = -3..=2\n[r.start(), r.end(), r.includesEnd()]",
            "[-3, 2, true]",
        ),
        (
            "let r = 8..3\n[r.start(), r.end(), r.includesEnd(), (2..2).includesEnd(), (2..=2).includesEnd()]",
            "[8, 3, false, false, true]",
        ),
        (
            "let bound = 10 ** 50\nlet r = -bound..bound\n[r.start() == -bound, r.end() == bound]",
            "[true, true]",
        ),
    ]);
}

#[test]
fn unneeded_range_calls_and_list_items_stay_lazy() {
    cases(&[(
        r#"
fn stop(): Int { abort "this value is not used" }
let r = 1..(2 + 3)
let items: List<Int> = [r.start(), (stop()..3).end()]
[items.len(), items[0], r.end()]
"#,
        "[2, 1, 5]",
    )]);
}

#[test]
fn numbers_keep_their_types_and_round_at_the_documented_boundaries() {
    cases(&[
        (
            "[(-3).abs(), (-3.5).abs(), 0.abs(), (-0.0).abs(), (-3.5).sign(), (-0.0).sign(), 3.sign()]",
            "[3, 3.5, 0, 0.0, -1, 0, 1]",
        ),
        (
            "[2.min(5), 2.5.min(1.5), 2.max(5), 1.5.max(2.5), 0.clamp(1, 3), 2.clamp(1, 3), 5.clamp(1, 3), 5.5.clamp(3.5, 3.5), 8.toFloat(), 8.5.toFloat(), 7.compare(7.0), 7.0.compare(8), 8.compare(7)]",
            "[2, 1.5, 5, 2.5, 1, 2, 3, 3.5, 8.0, 8.5, 0, -1, 1]",
        ),
        (
            "fn sign(n: Int | Float): Int { n.sign() }\n[sign(-5), sign(0.5)]",
            "[-1, 1]",
        ),
        (
            "[(-1.25).floor(), (-1.25).ceil(), (-1.5).round(), 1.5.round(), (-1.5).truncate(), 1.125.roundTo(2), (-1.125).roundTo(2), 125.0.roundTo(-1), 2.0.isWhole(), 2.5.isWhole()]",
            "[-2, -1, -2, 2, -1, 1.13, -1.13, 130.0, true, false]",
        ),
        (
            "[1.25.roundTo(10 ** 20), (-1.25).roundTo(-(10 ** 20)), (-9223372036854775808.0).floor() == -9223372036854775808]",
            "[1.25, -0.0, true]",
        ),
        (
            "[(-2).isEven(), (-3).isOdd(), 0.isEven(), 0.isOdd(), 13.bitAnd(6), 13.bitOr(6), 13.bitXor(6), (-1).bitXor(5), 3.shiftLeft(4), (-13).shiftRight(2), 5.shiftRight(10 ** 30), (-5).shiftRight(10 ** 30), 0.shiftLeft(10 ** 30)]",
            "[true, true, true, false, 4, 15, 11, -6, 48, -4, 0, -1, 0]",
        ),
    ]);
}

#[test]
fn math_and_parsing() {
    cases(&[
        (
            "[4.sqrt(), 0.25.sqrt(), 0.exp(), 1.ln(), 8.log(2), 0.sin(), 0.cos(), 0.tan(), 0.asin(), 1.acos(), 0.atan(), 0.atan2(2), 1.atan2(0) > 1.5, 1.atan2(0) < 1.6]",
            "[2.0, 0.5, 1.0, 0.0, 3.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, true, true]",
        ),
        (
            r#"[Int.parse("+FF", radix = 16), Int.parse("-110", radix = 2), Int.parse("z", radix = 36), Int.parse("000"), Int.parse("9223372036854775808"), Float.parse("1.25e2"), Float.parse("-.25"), Float.parse("-0.0")]"#,
            "[255, -6, 35, 0, 9223372036854775808, 125.0, -0.25, -0.0]",
        ),
    ]);
}

#[test]
fn failures_have_their_declared_members() {
    for expression in [
        r#""a".repeat(-1)"#,
        r#""a".repeat(10 ** 30)"#,
        r#""a".replace("a", "b", limit = -1)"#,
        r#""a".padStart(-1)"#,
        r#""a".padEnd(2, fill = "")"#,
        r#""a".padEnd(10 ** 30)"#,
        "String.fromCodePoints([-1])",
        "String.fromCodePoints([55296])",
        "String.fromCodePoints([1114112])",
        "String.fromCodePoints([10 ** 30])",
        "1.clamp(3, 2)",
        "4.shiftLeft(-1)",
        "4.shiftRight(-1)",
    ] {
        assert_failure(expression, "InvalidArgument");
    }
    for expression in [
        "(-1).sqrt()",
        "0.ln()",
        "(-1).ln()",
        "2.asin()",
        "(-2).acos()",
        "1.log(0)",
        "1.log(-2)",
        "2.log(1)",
        "0.log(2)",
        "1000.exp()",
        "(10 ** 400).toFloat()",
        "(10 ** 400).atan2(1)",
        "1.atan2(10 ** 400)",
        "1.7e308.roundTo(-308)",
        "1.shiftLeft(1048576)",
    ] {
        assert_failure(expression, "Domain");
    }
    for expression in [
        r#"Int.parse("hi")"#,
        r#"Int.parse(" 1")"#,
        r#"Int.parse("1_000")"#,
        r#"Int.parse("0x10", radix = 16)"#,
        r#"Int.parse("+", radix = 2)"#,
        r#"Int.parse("1", radix = 1)"#,
        r#"Int.parse("1", radix = 37)"#,
        r#"Float.parse(" ")"#,
        r#"Float.parse("NaN")"#,
        r#"Float.parse("Infinity")"#,
        r#"Float.parse("1e1000")"#,
    ] {
        assert_failure(expression, "Parse");
    }
}

fn assert_failure(expression: &str, member: &str) {
    let source = format!(
        "let result = try {{ {expression} }} catch err {{ else => err }}\nresult is Error::{member}"
    );
    assert_eq!(show(&source), "true", "{expression}");
}

fn uncaught(source: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = gcsl2::run(&mut sources, "methods", source);
    assert!(outcome.value.is_none());
    render(&outcome.diagnostics, &sources, Color::Never)
}

#[test]
fn uncaught_invalid_argument() {
    insta::assert_snapshot!(uncaught(r#""é".repeat(-2)"#));
}

#[test]
fn uncaught_domain_error() {
    insta::assert_snapshot!(uncaught("(-1).sqrt()"));
}

#[test]
fn uncaught_parse_error() {
    insta::assert_snapshot!(uncaught(r#"Int.parse("z", radix = 10)"#));
}

#[test]
fn selecting_a_result_leaves_other_methods_and_unneeded_padding_lazy() {
    assert_eq!(
        show(
            r#"
let result = { text = "é".padEnd(1, fill = abort "unused fill"); bad = (-1).sqrt() }
result.text
"#
        ),
        r#""é""#
    );
}

#[test]
fn every_method_is_pure() {
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::nothing(),
        },
        "methods.gcsls",
        r#"[
    (s: String) => s.len(), (s: String) => s.isEmpty(), (s: String) => s.isBlank(),
    (s: String) => s.contains("a"), (s: String) => s.startsWith("a"), (s: String) => s.endsWith("a"),
    (s: String) => s.indexOf("a"), (s: String) => s.lastIndexOf("a"), (s: String) => s.isWhitespace(),
    (s: String) => s.isAlphabetic(), (s: String) => s.isNumeric(), (s: String) => s.isAscii(),
    (s: String) => s.removePrefix("a"), (s: String) => s.removeSuffix("a"),
    (s: String) => s.replace("a", "b"), (s: String) => s.upper(), (s: String) => s.lower(),
    (s: String) => s.repeat(2), (s: String) => s.padStart(2), (s: String) => s.padEnd(2),
    (s: String) => s.indent("a"), (s: String) => s.reverse(), (s: String) => s.lines(),
    (s: String) => s.codePoints(), String.fromCodePoints, (s: String) => s.compare("a"),
    Int.parse, Float.parse, (s: String) => s.split(),
    (r: Range) => r.start(), (r: Range) => r.end(), (r: Range) => r.includesEnd(),
    (n: Int) => n.abs(), (n: Float) => n.abs(), (n: Int) => n.sign(), (n: Int) => n.min(3),
    (n: Int) => n.max(3), (n: Int) => n.clamp(1, 3), (n: Int) => n.toFloat(), (n: Int) => n.sqrt(),
    (n: Int) => n.exp(), (n: Int) => n.ln(), (n: Int) => n.log(2), (n: Int) => n.sin(),
    (n: Int) => n.cos(), (n: Int) => n.tan(), (n: Int) => n.asin(), (n: Int) => n.acos(),
    (n: Int) => n.atan(), (n: Int) => n.atan2(3), (n: Int) => n.compare(3), (n: Float) => n.floor(),
    (n: Float) => n.ceil(), (n: Float) => n.round(), (n: Float) => n.truncate(),
    (n: Float) => n.roundTo(2), (n: Float) => n.isWhole(), (n: Int) => n.isEven(), (n: Int) => n.isOdd(),
    (n: Int) => n.bitAnd(3), (n: Int) => n.bitOr(3), (n: Int) => n.bitXor(3),
    (n: Int) => n.shiftLeft(3), (n: Int) => n.shiftRight(3),
]"#,
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.expect("the program loads");
    let Stop::Finished(Ok(root)) = program.request(Want::Look(program.root())).run() else {
        panic!("the list is pure");
    };
    let Some(View::List(items)) = root.view() else {
        panic!("a list of callables")
    };
    assert_eq!(items.len(), 64);
    for (index, handle) in items.into_iter().enumerate() {
        let Stop::Finished(Ok(handle)) = program.request(Want::Look(handle)).run() else {
            panic!("callable {index} is pure");
        };
        let Some(View::Callable(callable)) = handle.view() else {
            panic!("a callable at {index}")
        };
        assert_eq!(callable.is_pure(), Some(true), "callable {index}");
    }
}
