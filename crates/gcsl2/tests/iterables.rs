//! The methods every iterable has, and those of lists and ranges:
//! `stdlib-methods.md`, sections 2, 3 and 6.

use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{
    Bindings, Load, MemoryHost, Options, Program, Sequential, SourceMap, Stop, View, Want, run,
};
use gcsl2_runtime::count;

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

fn cases(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        assert_eq!(value(source), *expected, "{source}");
    }
}

/// The value of `text`, and how many calls made when their results were
/// first needed it computed: each test of a lazy method, each item of a
/// `map` that was needed.
fn counted(text: &str) -> (String, usize) {
    // How many times a program is run: more than once under the path
    // check, which runs it each way it can be checked.
    let before = count::calls();
    value("[1].map(x => x + 1)[0]");
    let runs = count::calls() - before;
    let before = count::calls();
    let shown = value(text);
    let calls = count::calls() - before;
    assert_eq!(calls % runs, 0, "each run makes the same calls");
    (shown, calls / runs)
}

/// The rendered diagnostics for `text`, which must fail to check or run.
fn failure(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    match outcome.value {
        Some(value) => panic!("`{text}` should fail, but gave {value}"),
        None => render(&outcome.diagnostics, &sources, Color::Never),
    }
}

/// A list of the integers `0..count`, made by a loop, so that its items
/// are computed and no call is made to make it.
fn numbers(count: usize) -> String {
    format!("let xs = for i in 0..{count} {{ i }}\n")
}

/// An iterable of the user's own over a list, `bag`.
const BAG: &str = "type Bag = distinct { items: List<Int> }
impl Iterable<Int> for Bag { fn iterate(): Iterator<Int> { this.items } }
let bag = Bag{ items = [3, 1, 2] }
";

/// An endless iterator of the natural numbers, `naturals`.
const NATURALS: &str = "type Naturals = distinct Int
impl Iterator<Int> for Naturals { fn next(): [Int, Iterator<Int>]? { [(this: Int), Naturals{ (this: Int) + 1 }] } }
let naturals = Naturals{ 0 }
";

#[test]
fn methods_that_make_a_sequence_give_what_they_say() {
    cases(&[
        ("[1, 2].flatMap(n => [n, n * 10])", "[1, 10, 2, 20]"),
        ("[[1], [2, 3], [], [4]].flatten()", "[1, 2, 3, 4]"),
        (r#"[[1], 2..4, ["a"]].flatten()"#, r#"[1, 2, 3, "a"]"#),
        ("[1, 2, 5, 1].takeWhile(n => n < 3)", "[1, 2]"),
        ("[1, 2, 5, 1].skipWhile(n => n < 3)", "[5, 1]"),
        ("[1, 2].takeWhile(n => n < 3)", "[1, 2]"),
        ("[1, 2].skipWhile(n => n < 3)", "[]"),
        (r#"[1, 2, 3].zip("ab")"#, r#"[[1, "a"], [2, "b"]]"#),
        ("[1].zip(5..9)", "[[1, 5]]"),
        (r#"["a", "b"].enumerate()"#, r#"[[0, "a"], [1, "b"]]"#),
        ("[3, 1, 3, 2, 1].unique()", "[3, 1, 2]"),
        (
            r#"["a", "B", "b", "A"].unique(s => s.lower())"#,
            r#"["a", "B"]"#,
        ),
        ("[1, 2].concat(3..5)", "[1, 2, 3, 4]"),
        (r#"[1].concat("ab")"#, r#"[1, "a", "b"]"#),
        ("[[], []].flatten()", "[]"),
        ("([]: List<Int>).unique()", "[]"),
        ("([]: List<Int>).enumerate()", "[]"),
    ]);
}

/// `unique` keeps a key as an object does, so keys equal by `==` are one:
/// through `Equatable`, an integer and a float, and lists and objects of
/// them. A key that cannot be an object's, holding a range, a callable or
/// a type, is compared with `==`: two ranges are never equal, a callable
/// is equal to itself, a type to the same type. Each case is run as
/// written, where its keys are among the first sixteen kept, which are
/// compared with `==`, and after sixteen others, so that its keys are kept
/// in objects.
#[test]
fn unique_keeps_the_items_whose_keys_differ_by_equality() {
    let name = "type Name = distinct String
impl Equatable for Name { fn equalBy(): Any { this.lower() } }
";
    let fillers = (0..16)
        .map(|at| format!("\"f{at}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let both = |code: &str, items: &str, shown: &str, expected: &str| {
        let plain = format!("{code}[{items}].unique(){shown}");
        let filled = format!("{code}[{fillers}, {items}].unique().skip(16){shown}");
        assert_eq!(value(&plain), expected, "{plain}");
        assert_eq!(value(&filled), expected, "{filled}");
    };
    both("", "1, 1.0, 2, 2.5, 2.5", "", "[1, 2, 2.5]");
    both("", "[1, 2], [1, 2], [2, 1]", "", "[[1, 2], [2, 1]]");
    both(
        "",
        "{ a = 1; b = 2 }, { b = 2; a = 1 }, { a = 2 }",
        ".len()",
        "2",
    );
    both("", r#"none, "x", none, 1, "x""#, "", r#"[none, "x", 1]"#);
    both(
        name,
        r#"Name{ "Zlib" }, Name{ "zlib" }, Name{ "curl" }, Name{ "ZLIB" }"#,
        ".len()",
        "2",
    );
    both(
        name,
        r#"[Name{ "a" }], [Name{ "A" }], [Name{ "b" }]"#,
        ".len()",
        "2",
    );
    both("", "1..2, 1..2", ".len()", "2");
    both(
        "let f = (x: Int) => x\nlet g = (x: Int) => x + 1\n",
        "f, f, g, g",
        ".len()",
        "2",
    );
    both("", "Int, Int, String", ".len()", "2");
    both("", "[1, Int], [1, Int], [1, String]", ".len()", "2");
    // Keys that can and cannot be an object's, mixed.
    both("", "1..2, 1, 1..2, 1", ".len()", "3");
    // Enough keys that the objects they are kept in find them through an
    // index, made over and over as they are merged.
    let keyed =
        numbers(2000) + "[xs.unique(x => [x % 500, \"k\"]).len(), xs.unique(x => x % 700).last()]";
    cases(&[
        (&keyed, "[500, 699]"),
        (
            &format!("{NATURALS}naturals.unique(n => n % 20).take(20).last()"),
            "19",
        ),
    ]);
}

#[test]
fn searching_computed_items_respects_numeric_exactness_and_nested_projections() {
    let text = r#"type Name = distinct String
impl Equatable for Name { fn equalBy(): Any { this.lower() } }
let prefix = for i in 0..75 { i }
let n = Name{ "z" }
let xs: List<Any> = [...prefix, n, [n], 9007199254740993]
[xs == xs, Name{ "Z" } in xs, [Name{ "Z" }] in xs, "z" not in xs,
 42.0 in xs, 9007199254740992.0 not in xs, xs[77] != 9007199254740992.0]"#;
    assert_eq!(value(text), "[true, true, true, true, true, true, true]");
}

#[test]
fn a_search_stops_at_its_match_or_the_first_pending_failure() {
    let prefix = r#"fn fail(): Int { throw "late failure" }
let prefix = for i in 0..68 { i }
let xs = [...prefix, fail(), 100]
"#;
    let early = format!("{prefix}[31 in xs, 32 in xs, 63 in xs, 64 in xs, 67 not in xs]");
    assert_eq!(value(&early), "[true, true, true, true, false]");
    let late = failure(&format!("{prefix}100 in xs"));
    assert!(late.contains("error: late failure"), "{late}");
}

#[test]
fn unique_keeps_first_occurrences_across_level_merges_and_other_keys() {
    let text = r#"let xs = for i in 0..144 { i }
let f = (x: Int) => x
let out = [...xs, 17.0, 70, f, 112, f, 144, 1, 142, 145, 144, f, 1..2, 1..2].unique()
[out.len(), out[145], out[146]]"#;
    // The callable is kept once, the ranges twice and the integer
    // matching 17.0 was already in a merged level.
    assert_eq!(value(text), "[149, 144, 145]");
}

#[test]
fn unique_skips_a_run_of_duplicates_without_reading_past_the_next_result() {
    let text = r#"let xs = for i in 0..150 { i }
fn key(x: Int): Int {
    if x == 120 { throw "stop" }
    if x < 80 { x } else if x < 119 { x - 54 } else { 80 }
}
let ys = xs.unique(key)
let caught = try xs.unique(key).take(82).last() catch err { else => -1 }
[ys.take(80).last(), ys.take(81).last(), caught]"#;
    assert_eq!(value(text), "[79, 119, -1]");
}

/// `unique` finds a key among those kept as an object finds one, rather
/// than comparing it with each, so 100,000 different items take about
/// 100,000 steps of about log2 100,000 lookups each: compared with each
/// kept key, they would take five billion comparisons. Every key different
/// is the case that was quadratic. About three seconds optimized.
#[test]
fn unique_is_not_quadratic_at_100_000_items() {
    let distinct = numbers(100_000) + "xs.unique().len()";
    assert_eq!(value(&distinct), "100000");
}

#[test]
fn methods_that_ask_give_what_they_say() {
    cases(&[
        (
            "[[].isEmpty(), [1].isEmpty(), [1, 5].isAny(n => n > 3), [1, 5].isAll(n => n > 3), [].isAll(n => n > 3)]",
            "[true, false, true, false, true]",
        ),
        (
            "let xs = [1, 5, 7]\n[xs.count(n => n > 3), xs.first(), xs.first(n => n > 3), xs.first(n => n > 9), xs.last(), xs.last(n => n < 6), xs.last(n => n > 9)]",
            "[2, 1, 5, none, 7, 5, none]",
        ),
        (
            "let xs = [1, 5, 7]\n[xs.get(0), xs.get(2), xs.get(3), xs.get(-1), xs.get(-3), xs.get(-4)]",
            "[1, 7, none, 7, 1, none]",
        ),
        (
            r#"let xs = ["a", "b", "a"]
[xs.findIndex(s => s == "b"), xs.findIndex(s => s == "c"), xs.indexOf("a"), xs.indexOf(1), xs.contains("b"), xs.len()]"#,
            "[1, none, 0, none, true, 3]",
        ),
        (
            r#"[[3, 9, 4].min(), [3, 9, 4].max(), ["bb", "a", "c"].min(s => s.len()), ["bb", "a", "cc"].max(s => s.len()), ([]: List<Int>).min()]"#,
            r#"[3, 9, "a", "bb", none]"#,
        ),
    ]);
}

#[test]
fn methods_that_combine_give_what_they_say() {
    cases(&[
        (
            "let xs: List<Int> = [1, 2, 3]\n[xs.reduce((a, b) => a * b), ([]: List<Int>).reduce((a, b) => a * b), (4..5).reduce((a, b) => a * b), (1..=4).reduce((a, b) => a - b)]",
            "[6, none, 4, -8]",
        ),
        (
            r#"[["a", "bc"].fold(0, (n, s) => n + s.len()), [].fold("x", (s, _n) => s)]"#,
            r#"[3, "x"]"#,
        ),
        (
            "[[1, 2, 3].sum(), [1, 2.5].sum(), ([]: List<Int>).sum(), ([]: List<Float>).sum(), [2, 3].product(), [0.5, 4].product(), ([]: List<Int>).product(), ([]: List<Float>).product(), ([]: List<Int | Float>).sum()]",
            "[6, 3.5, 0, 0.0, 6, 2.0, 1, 1.0, 0]",
        ),
        // An `Int` of `Int`s, a `Float` of `Float`s, and either of a mix.
        (
            "let a: Int = [1, 2].sum()\nlet b: Float = [1.5, 2.5].sum()\nlet c: Float = ([]: List<Float>).product()\nlet d: Int | Float = [1, 2.5].sum()\nlet e: Int = (1..4).product()\n[a, b, c, d, e]",
            "[3, 4.0, 1.0, 3.5, 6]",
        ),
        (
            r#"[[1, 2, 3].join(", "), ["a", "b"].join(), ([]: List<String>).join("-"), [true].join("-")]"#,
            r#"["1, 2, 3", "ab", "", "true"]"#,
        ),
    ]);
}

#[test]
fn methods_that_collect_give_what_they_say() {
    cases(&[
        (
            r#"[[3, 1, 2].sort(), [3, 1, 2].sort(descending = true), ["bb", "a", "cc", "d"].sort(s => s.len()), ["bb", "a", "cc", "d"].sort(s => s.len(), descending = true)]"#,
            r#"[[1, 2, 3], [3, 2, 1], ["a", "d", "bb", "cc"], ["bb", "cc", "a", "d"]]"#,
        ),
        ("[[1, 2, 3].reverse(), [].reverse()]", "[[3, 2, 1], []]"),
        ("[1, 5, 2].partition(n => n > 1)", "[[5, 2], [1]]"),
        (
            "[[1, 2].repeat(2), [1].repeat(0), [].repeat(1000000000), [1, 2].repeat(10 ** 12).take(3)]",
            "[[1, 2, 1, 2], [], [], [1, 2, 1]]",
        ),
        ("[1, 2, 1].without(1)", "[2]"),
        ("[3, 1].toList()", "[3, 1]"),
    ]);
}

#[test]
fn ranges_strings_and_own_iterables_have_every_method() {
    cases(&[
        (
            "[(1..4).map(n => n * 2), (1..=4).filter(n => n % 2 == 0), (1..4).toList(), (1..4).reverse(), (1..=4).product(), (1..4).sum()]",
            "[[2, 4, 6], [2, 4], [1, 2, 3], [3, 2, 1], 24, 6]",
        ),
        (
            "[(0..10).len(), (5..2).len(), (2..=2).len(), (0..10).last(), (0..10).last(n => n % 3 == 0), (0..0).last(), (0..10).get(-2), (0..10).get(10), (0..10).get(3)]",
            "[10, 0, 1, 9, 9, none, 8, none, 3]",
        ),
        (
            r#"["héllo".map(c => c.upper()).join(), "abc".isAny(c => c == "b"), "abca".count(c => c == "a"), "abc".reverse(), "abc".first(), "abc".enumerate().toList()]"#,
            r#"["HÉLLO", true, 2, "cba", "a", [[0, "a"], [1, "b"], [2, "c"]]]"#,
        ),
    ]);
    assert_eq!(
        value(&format!(
            "{BAG}[bag.sort(), bag.len(), bag.sum(), bag.max(), bag.map(n => n * 2), bag.first(n => n < 3), bag.join(\"-\"), bag.reverse(), bag.isEmpty()]"
        )),
        r#"[[1, 2, 3], 3, 6, 3, [6, 2, 4], 1, "3-1-2", [2, 1, 3], false]"#
    );
}

#[test]
fn a_list_written_out_takes_values_of_its_items_type_widened() {
    // A method that takes items in takes any value of the items' type, not
    // only those written; one that gives them out keeps their types.
    assert_eq!(
        value(
            "let xs = [3, 1, 2]\n[xs.reduce((a, b) => a * b), xs.fold(0, (s, x) => s + x), [1, 2].without(3), [1, 2].indexOf(3), [1, 2].contains(3), [\"a\"].without(\"b\")]"
        ),
        r#"[6, 6, [1, 2], none, false, ["a"]]"#
    );
    // A list written to a literal type keeps it through those that give
    // items out.
    assert_eq!(
        value(
            "let xs: List<1 | 2> = [2, 1]\nlet ys: List<1 | 2> = xs.filter(x => x > 1)\nlet first: (1 | 2)? = xs.first()\nlet sorted: List<1 | 2> = xs.sort()\nlet product: Int? = xs.reduce((a, b) => a * b)\n[ys, first, sorted, product, xs]"
        ),
        "[[2], 2, [1, 2], 2, [2, 1]]"
    );
}

#[test]
fn a_lambda_given_a_list_of_callables_calls_each_as_a_value() {
    // A callable item given to a lambda is not call-only, so the lambda
    // takes no state: a primitive calls it as `map` and `filter` do, and a
    // method's own call as `isAny`'s does. Each panicked.
    cases(&[
        (
            "let fs: List<(): Int> = [() => 1, () => 2]\nfs.map(f => f())",
            "[1, 2]",
        ),
        (
            "let fs: List<(): Int> = [() => 1, () => 2]\nfs.filter(f => f() > 1).map(f => f())",
            "[2]",
        ),
        (
            "let fs: List<(): Int> = [() => 1, () => 2]\n[fs.isAny(f => f() > 1), fs.count(f => f() > 1), fs.fold(0, (s, f) => s + f())]",
            "[true, 1, 3]",
        ),
        (
            "let fs: List<(): Int> = [() => 1, () => 2]\nlet f = fs.first(f => f() > 1) ?? (() => 0)\nf()",
            "2",
        ),
        (
            "let fs: List<(): Int> = [() => 1, () => 2]\nfs.takeWhile(f => f() < 2).map(f => f())",
            "[1]",
        ),
        (
            "let fs: List<(): Int> = [() => 1, () => 2]\nlet mut total = 0\nfs.each(f => { total += f() })\ntotal",
            "3",
        ),
    ]);
}

#[test]
fn iterable_stays_covariant_in_its_items() {
    // Its default methods take items only in the parameters of a callable
    // parameter, so a range is an `Iterable<Int | String>`.
    assert_eq!(
        value(
            "fn show(xs: Iterable<Int | String>): Int { xs.len() }\n[show(1..3), show(\"ab\"), show([1, \"a\"])]"
        ),
        "[2, 2, 2]"
    );
}

#[test]
fn an_endless_iterator_gives_as_much_as_is_asked() {
    assert_eq!(
        value(&format!(
            "{NATURALS}[naturals.map(n => n * n).take(4), naturals.first(n => n > 10), naturals.isAny(n => n == 5), naturals.takeWhile(n => n < 3), naturals.skip(5).first(), naturals.zip([\"a\", \"b\"]), naturals.get(7), naturals.enumerate()[2], naturals.isAll(n => n < 3)]"
        )),
        r#"[[0, 1, 4, 9], 11, true, [0, 1, 2], 5, [[0, "a"], [1, "b"]], 7, [2, 2], false]"#
    );
}

#[test]
fn sorting_keeps_marks_and_unrequested_payloads() {
    cases(&[
        (
            r#"fn key(_x: Int): Int { abort "key" }
[1].sort(key).first()"#,
            "1",
        ),
        (
            r#"type Box = distinct { k: Int; v: String }
let xs = [Box{ k = 1; v = "b" }, Box{ k = 1; v = "a" }, Box{ k = 0; v = "c" }]
xs.sort(x => x.k)"#,
            r#"[Box{ k = 0; v = "c" }, Box{ k = 1; v = "b" }, Box{ k = 1; v = "a" }]"#,
        ),
        (
            r#"fn fail(): String { throw "payload" }
let xs = [{ k = 3; value = fail() }, { k = 1; value = "good" }, { k = 2; value = "also good" }]
xs.sort(x => x.k).take(2).map(x => x.value)"#,
            r#"["good", "also good"]"#,
        ),
    ]);
}

#[test]
fn sort_is_stable_in_both_directions() {
    let text = r#"let xs = [{ k = 1; n = "a" }, { k = 0; n = "b" }, { k = 1; n = "c" }, { k = 0; n = "d" }]
[xs.sort(x => x.k).map(x => x.n), xs.sort(x => x.k, descending = true).map(x => x.n)]"#;
    assert_eq!(
        value(text),
        r#"[["b", "d", "a", "c"], ["a", "c", "b", "d"]]"#
    );
    let text = numbers(500)
        + "let ys = xs.map(x => (x * 7919) % 500)\nlet sorted = ys.sort()\n[sorted.len(), sorted.isAll(n => n >= 0), sorted.windows(2).isAll(p => p[0] <= p[1]), sorted == (0..500).toList()]";
    assert_eq!(value(&text), "[500, true, true, true]");
}

#[test]
fn errors_are_the_declared_members() {
    for (expression, member) in [
        ("[1].repeat(-1)", "InvalidArgument"),
        ("(1..4).chunk(0)", "InvalidArgument"),
        ("bag.windows(0)", "InvalidArgument"),
        (r#"[1, "a"].sort()"#, "WrongThis"),
        (r#"[1, "a"].min()"#, "WrongThis"),
    ] {
        let bag = if expression.contains("bag") { BAG } else { "" };
        let text = format!(
            "{bag}let result = try {{ {expression} }} catch err {{ else => err }}\nresult is Error::{member}"
        );
        assert_eq!(value(&text), "true", "{expression}");
    }
}

fn uncaught(source: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "iterables", source);
    assert!(outcome.value.is_none());
    render(&outcome.diagnostics, &sources, Color::Never)
}

#[test]
fn uncaught_invalid_argument() {
    insta::assert_snapshot!(uncaught("[1, 2].repeat(-1)"));
}

#[test]
fn uncaught_wrong_this() {
    insta::assert_snapshot!(uncaught(r#"[1, "a"].sort()"#));
}

#[test]
fn a_call_through_iterable_throws_only_what_its_impls_throw() {
    // Ranges, strings, lists and this `Bag` cannot fail to give their items.
    assert_eq!(
        value(&format!(
            "{BAG}fn a(): Bool throws Never {{ (1..3).isAny(x => x > 1) }}\nfn b(): Int throws Never {{ \"ab\".count(c => c == \"b\") }}\nfn c(): Int? throws Never {{ [1, 2].first(x => x > 1) }}\nfn d(): Int throws Never {{ bag.count(n => n > 1) }}\n[a(), b(), c(), d()]"
        )),
        "[true, 1, 2, 2]"
    );
    // A callable that can fail makes the call fail, as it would a loop.
    assert_eq!(
        value(
            "fn check(n: Int): Bool { if n == 2 { throw \"two\" }; n > 5 }\nlet r = try [1, 2, 3].isAny(check) catch err { else => none }\nr"
        ),
        "none"
    );
    // An iterable of the user's whose items can fail makes its callers' fail.
    let shown = failure(
        "type Risky = distinct Int\nimpl Iterable<Int> for Risky { fn iterate(): Iterator<Int> { throw \"no\" } }\nfn a(): Bool throws Never { (1..3).isAny(x => x > 1) }\na()",
    );
    assert!(
        shown.contains("this definition can also throw `Error::Message`"),
        "{shown}"
    );
}

#[test]
fn a_try_around_a_lazy_method_catches_its_callables_failure() {
    let text = "fn check(n: Int): Bool { if n == 3 { throw \"three\" }; n < 5 }
let caught = try [1, 2, 3, 4].takeWhile(check) catch err { else => [0] }
let found = [1, 2, 3, 4].takeWhile(check)
[caught, found.first()]";
    assert_eq!(value(text), "[[0], 1]");
}

#[test]
fn a_lambda_that_changes_bindings_is_refused_by_a_lazy_method_and_runs_in_an_eager_one() {
    let shown = failure(
        "let mut seen = 0\nlet some = [1, 2, 3].takeWhile(x => { seen += 1; x < 2 })\n[some, seen]",
    );
    assert!(
        shown.contains("a function cannot change `seen`, which is declared outside it"),
        "{shown}"
    );
    assert_eq!(
        value(
            "let mut seen = 0\nlet found = [1, 2, 3, 4].isAny(n => { seen += 1; n > 1 })\n[found, seen]"
        ),
        "[true, 2]"
    );
}

#[test]
fn predicate_consumers_run_ordered_callbacks_in_place() {
    let defs = r#"
fn test(n: Int) -> Bool { if n == 3 { throw "third" }; n == 1 }
let xs: List<Int> = [1, 2, 3]
"#;
    let shown = failure(&format!("{defs}let _unused = xs.count(test)\n1"));
    assert!(shown.starts_with("error: third"), "{shown}");
    assert_eq!(
        value(&format!(
            "{defs}[xs.isAny(test), xs.isAll(test), xs.findIndex(test)]"
        )),
        "[true, false, 0]"
    );
    let text = format!(
        "{defs}let mut seen = []\nlet result = xs.count(n => {{ seen += [n]; test(n - 1) }})\n[seen, result]"
    );
    assert_eq!(value(&text), "[[1, 2, 3], 1]");
}

#[test]
fn ordered_callbacks_do_not_escape_into_lazy_results() {
    let defs = r#"
fn test(n: Int) -> Bool { if n == 3 { throw "third" }; n == 1 }
fn map(n: Int) -> Int { if n == 3 { throw "third" }; n * 10 }
fn add(a: Int, b: Int) -> Int { if b == 3 { throw "third" }; a + b }
let xs: List<Int> = [1, 2, 3]
"#;
    for call in [
        "xs.map(map)",
        "xs.filter(test)",
        "xs.map(n => map(n)).first()",
        "xs.fold(0, add)",
        "xs.reduce(add)",
        "(1..4).map(map)",
        "(1..4).filter(test)",
        "xs.last(test)",
        "xs.first(n => not test(n) and n == 3)",
        "xs.takeWhile(n => map(n) > 0)",
        "xs.skipWhile(n => map(n) > 0)",
        "xs.flatMap(n => [map(n)])",
        "xs.unique(map)",
        "xs.partition(test)",
        "xs.min(map)",
        "xs.max(map)",
        "xs.sort(map)",
        "xs.group(map)",
        "xs.keyed(map)",
        "{ a = 1; b = 3 }.mapValues(map)",
        "{ [1] = 1; [3] = 3 }.mapKeys(map)",
        "{ a = 1; b = 3 }.filter((_k, n) => test(n))",
    ] {
        let shown = failure(&format!("{defs}let _unused = {call}\nxs"));
        assert!(shown.starts_with("error: third"), "{call}: {shown}");
    }
    let text = format!(
        "{defs}let ys = xs.take(2)\n[ys.map(map), ys.filter(test), ys.fold(0, add), ys.reduce(add), try xs.map(map) catch []]"
    );
    assert_eq!(value(&text), "[[10, 20], [1], 3, 3, []]");
    let text = format!(
        "{defs}let mut seen = []\nlet ys = xs.take(2).map(n => {{ seen += [n]; map(n) }})\n[seen, ys]"
    );
    assert_eq!(value(&text), "[[1, 2], [10, 20]]");
}

#[test]
fn ordered_collection_callbacks_keep_the_method_result_and_stopping_point() {
    let defs = r#"
fn test(n: Int) -> Bool { if n == 3 { throw "third" }; n == 1 }
fn small(n: Int) -> Bool { n < 3 }
fn key(n: Int) -> Int { n % 2 }
fn twice(n: Int) -> List<Int> { [n, n] }
let xs: List<Int> = [1, 2, 3]
"#;
    for (call, expected) in [
        ("xs.first(test)", "1"),
        ("xs.first(n => test(n))", "1"),
        ("xs.last(small)", "2"),
        ("xs.takeWhile(test)", "[1]"),
        ("xs.skipWhile(test)", "[2, 3]"),
        ("xs.flatMap(twice)", "[1, 1, 2, 2, 3, 3]"),
        ("xs.unique(key)", "[1, 2]"),
        ("xs.partition(small)", "[[1, 2], [3]]"),
        ("xs.min(key)", "2"),
        ("xs.max(key)", "1"),
        ("xs.sort(key)", "[2, 1, 3]"),
        ("xs.sort(by = key, descending = true)", "[1, 3, 2]"),
        ("xs.group(key).values()", "[[1, 3], [2]]"),
        ("xs.take(2).keyed(key).values()", "[1, 2]"),
        (
            "try xs.keyed(key) catch err { Error::DuplicateKey => err.key }",
            "\"[1]\"",
        ),
    ] {
        assert_eq!(value(&format!("{defs}{call}")), expected, "{call}");
    }
}

#[test]
fn an_ordered_callback_reaches_the_host_once_per_visited_item_in_source_order() {
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut bindings = Bindings::new();
    let recorded = events.clone();
    bindings.function("test:visit", move |n: i64| {
        recorded.lock().unwrap().push(n);
        n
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
        r#"
extern fn visit(n: Int) -> Int
let xs: List<Int> = [2, 1, 2]
let mapped = xs.map(visit)
visit(10)
let _unused = xs.partition(n => visit(n) > 0)
visit(20)
let _first = xs.first(n => visit(n) == 1)
visit(30)
let _last = (4..7).last(n => visit(n) > 0)
visit(40)
let _sorted = xs.sort(visit)
visit(50)
let _object = { a = 3; b = 4 }.mapValues(visit)
[mapped, mapped]
"#,
    );
    assert!(
        loaded.diagnostics.is_empty(),
        "{}",
        render(&loaded.diagnostics, &loaded.sources, Color::Never)
    );
    let program = loaded.program.unwrap();
    let finished = program.request(Want::Complete(program.root())).run();
    assert!(matches!(finished, Stop::Finished(Ok(_))));
    assert_eq!(
        &*events.lock().unwrap(),
        &[
            2, 1, 2, 10, 2, 1, 2, 20, 2, 1, 30, 4, 5, 6, 40, 2, 1, 2, 50, 3, 4
        ]
    );
}

#[test]
fn ordered_object_callbacks_see_the_same_keys_and_values() {
    let defs = r#"
fn convert(v: Int) -> Int { v * 2 }
fn key(k: String) -> String { k + "!" }
fn keep(_k: String, value: Int) -> Bool { value == 3 }
let source = { a = 1; b = 3 }
"#;
    for (call, expected) in [
        ("source.mapValues(convert).values()", "[2, 6]"),
        ("source.mapKeys(key).keys()", r#"["a!", "b!"]"#),
        ("source.filter(keep).values()", "[3]"),
    ] {
        assert_eq!(value(&format!("{defs}{call}")), expected, "{call}");
    }
}

#[test]
fn ordered_selection_preserves_pure_overrides_and_lazy_tails() {
    let defs = r#"
fn keep(n: Int) -> Bool { n < 2 }
fn plus(n: Int) -> Int { n + 1 }
"#;
    assert_eq!(
        value(&format!("{NATURALS}{defs}naturals.skipWhile(keep).take(3)")),
        "[2, 3, 4]"
    );
    assert_eq!(value(&format!("{BAG}{defs}bag.map(plus)")), "[4, 2, 3]");
    assert_eq!(
        value(&format!(
            "{defs}[(1..5).last(keep), (1..5).first(keep), [3].first(none), [3].last(none)]"
        )),
        "[1, 1, 3, 3]"
    );
    let custom = "type Box = {}\nimpl Box { fn map(test: (Int): Int): Int { test(42) } }";
    let shown = failure(&format!("{defs}{custom}\nBox{{}}.map(plus)"));
    assert!(
        shown.contains("the parameter `test` is `(Int): Int`"),
        "{shown}"
    );
}

#[test]
fn ordered_selection_follows_argument_and_receiver_forms() {
    let defs = r#"
fn twice(n: Int) -> Int { if n == 3 { throw "third" }; n * 2 }
fn alsoTwice(v: Int) -> Int { twice(v) }
fn choose(b: Bool) -> List<Int> {
    let xs: List<Int> = [1, 2, 3]
    let f = if b { twice } else { alsoTwice }
    let _unused = xs.map(f)
    xs
}
fn less(n: Int) -> Bool { twice(n) < 2 }
let xs: List<Int> = [1, 2, 3]
"#;
    for call in [
        "xs.map(f = twice)",
        "xs.map(...[twice])",
        "xs.map() { n => twice(n) }",
        "List.map(xs, twice)",
        "(xs: List<Int>?)?.map(twice)",
        "xs.filter(...[less])",
        "xs.first(less)",
        "xs.filter(n => if n < 0 { true } else { less(n) })",
        "choose(false)",
    ] {
        let shown = failure(&format!("{defs}let _unused = {call}\nxs"));
        assert!(shown.starts_with("error: third"), "{call}: {shown}");
    }
}

#[test]
fn ordered_collection_callbacks_can_return_changes_and_be_forwarded() {
    let defs = r#"
fn mark(n: Int) -> Int { n }
fn run(items: Iterable<Int>, body: (Int) -> Int): List<Int> { items.map(body) }
fn until(items: List<Int>, test: (Int) -> Bool): List<Int> { items.takeWhile(test) }
fn find(items: List<Int>, test: (Int) -> Bool): Int? { items.first(test) }
let xs: List<Int> = [1, 2, 3, 4]
let mut seen = []
"#;
    for (call, expected) in [
        (
            "run(xs, n => { seen += [n]; mark(n) })",
            "[[1, 2, 3, 4], [1, 2, 3, 4]]",
        ),
        (
            "until(xs, n => { seen += [n]; mark(n) < 3 })",
            "[[1, 2, 3], [1, 2]]",
        ),
        (
            "xs.takeWhile(n => { seen += [n]; mark(n) < 3 })",
            "[[1, 2, 3], [1, 2]]",
        ),
        ("xs.first(n => { seen += [n]; mark(n) > 1 })", "[[1, 2], 2]"),
        ("find(xs, n => { seen += [n]; mark(n) > 1 })", "[[1, 2], 2]"),
    ] {
        assert_eq!(
            value(&format!("{defs}let result = {call}\n[seen, result]")),
            expected,
            "{call}"
        );
    }
}

#[test]
fn unordered_accumulators_still_leave_unused_work_alone() {
    for call in [
        "xs.fold(0, (_prev, n) => if n == 1 { throw \"one\" } else { n })",
        "xs.reduce((_prev, n) => if n == 2 { throw \"two\" } else { n })",
    ] {
        let source = format!("let xs: List<Int> = [1, 2, 3]\n{call}");
        assert_eq!(value(&source), "3");
    }
}

#[test]
fn each_runs_its_body_for_each_item_in_order_and_is_ordered_only_when_its_body_is() {
    assert_eq!(
        value(
            "fn seen(xs: Iterable<Int>): List<Int> {\n    let mut seen = []\n    xs.each(n => { seen += [n] })\n    seen\n}\n[seen([3, 1, 2]), seen(1..4)]"
        ),
        "[[3, 1, 2], [1, 2, 3]]"
    );
    let shown = failure("fn show(xs: List<Int>): {} { xs.each(n => print(n)) }\nshow([1])");
    assert!(
        shown.contains("this is ordered, but `show` is not declared ordered"),
        "{shown}"
    );
}

// Laziness: how many calls are made when their results are first needed.
// They are a `map`'s items, a loop's calls of a callable a method was
// given, and the steps of a method that gives a sequence, each of which
// finds one item, testing as many as it must, once, however many times the
// list is read. A test made inside a step is not counted apart from it.

#[test]
fn questions_stop_at_the_item_that_answers_them() {
    let cases = [
        // Tests of 0 to 3.
        ("xs.isAny(x => x > 2)", "true", 4),
        // Four items mapped, and each tested.
        ("xs.map(x => x * 2).isAny(x => x > 4)", "true", 8),
        ("xs.map(x => x * 2).isAll(x => x < 4)", "false", 6),
        // A list's `first` calls its test in the loop that finds the item:
        // four items mapped.
        ("xs.map(x => x * 2).first(x => x > 4)", "6", 4),
        ("xs.map(x => x * 2).findIndex(x => x > 4)", "3", 8),
        // Four items mapped, and compared with no call.
        ("xs.map(x => x * 2).indexOf(6)", "3", 4),
        ("xs.map(x => x * 2).takeWhile(x => x < 6).len()", "3", 8),
        // The filter's tests of 0 to 3, as far as its first item.
        ("xs.filter(x => x > 2).isEmpty()", "false", 4),
    ];
    for (expression, shown, calls) in cases {
        let text = numbers(1000) + expression;
        assert_eq!(counted(&text), (shown.into(), calls), "{expression}");
    }
}

#[test]
fn sequences_test_each_item_at_most_once_and_only_as_far_as_they_are_read() {
    let cases = [
        // A step for each of the five items, and one that finds 5 fails.
        (
            "let ys = xs.takeWhile(x => x < 5)\n[ys.first(), ys.len(), ys.len(), ys[4]]",
            "[0, 5, 5, 4]",
            6,
        ),
        // The first step skips 0 to 4; then a step for each item read.
        (
            "let ys = xs.skipWhile(x => x < 5)\n[ys.first(), ys[10], ys.first()]",
            "[5, 15, 5]",
            11,
        ),
        (
            "let ys = xs.skipWhile(x => x < 5)\n[ys.len(), ys.len()]",
            "[995, 995]",
            996,
        ),
        // Three steps, the last going through the other 997 items, and the
        // end.
        ("xs.unique(x => x % 3).toList()", "[0, 1, 2]", 4),
        ("xs.unique(x => x % 3).take(2).len()", "2", 2),
        // Each item tested once, and a step for each item of either side,
        // with one more for its end.
        (
            "let [yes, no] = xs.partition(x => x % 2 == 0)\n[yes.len(), no.len(), yes[3]]",
            "[500, 500, 6]",
            1000 + 501 + 501,
        ),
        (
            "let [yes, _no] = xs.partition(x => x < 3)\nyes.first()",
            "0",
            2,
        ),
        // Two items mapped and each listed with `toList()`, and a step for
        // each of three items.
        ("xs.flatMap(x => [x, x]).take(3).len()", "3", 2 + 2 + 3),
        // A step, `xs` listed with `toList()`, and the item shown.
        ("xs.map(x => x * 2).zip(xs).first()", "[0, 0]", 3),
        ("xs.map(x => x + 1).enumerate()[2]", "[2, 3]", 3 + 1),
        // Only the item shown.
        ("xs.map(x => x * 2).reverse()[0]", "1998", 1),
        // A step for the first copy and its `toList()`, one for each of
        // three items, and the last shown.
        ("xs.map(x => x * 2).repeat(3)[2]", "4", 1 + 1 + 3 + 1),
    ];
    for (expression, shown, calls) in cases {
        let text = numbers(1000) + expression;
        assert_eq!(counted(&text), (shown.into(), calls), "{expression}");
    }
}

#[test]
fn ranges_work_out_their_length_and_last_and_get_from_their_bounds() {
    // Going through a trillion integers would not finish.
    assert_eq!(
        value(
            "[(0..1000000000000).len(), (0..1000000000000).last(), (0..1000000000000).get(-1), 999999999999 in 0..1000000000000]"
        ),
        "[1000000000000, 999999999999, 999999999999, true]"
    );
}

#[test]
fn stepping_a_range_preserves_its_written_bounds_and_reaches_only_its_items() {
    cases(&[
        ("[...(0..10).step(3)]", "[0, 3, 6, 9]"),
        ("[...(10..=0).step(-2)]", "[10, 8, 6, 4, 2, 0]"),
        ("[...(10..0).step(-2)]", "[10, 8, 6, 4, 2]"),
        ("[...(10..12).step(-1)]", "[]"),
        ("[...(0..=0).step(-7)]", "[0]"),
        ("(0..10).step(1)", "0..10"),
        (
            "let r = (7..=0).step(-2)\n[r.start(), r.end(), r.includesEnd(), r.len(), r.last(), r.last(n => n > 2), r.get(1), r.get(-2), r.get(-5), r.get(4)]",
            "[7, 0, true, 4, 1, 3, 5, 3, none, none]",
        ),
        (
            "let r = (7..=0).step(-2)\n[7 in r, 0 in r, 1 in r, -1 in r, 9 not in r, r.contains(4)]",
            "[true, false, true, false, true, false]",
        ),
        (
            "let r = (2..2).step(-1)\n[r.len(), r.get(0), r.last(), r.next()]",
            "[0, none, none, none]",
        ),
        (
            "fn read(xs: Iterator<Int>) { let [first, rest] = xs.next() ?? (abort \"empty\"); [first, ...rest] }\nread((10..2).step(-3))",
            "[10, 7, 4]",
        ),
        (
            "let mut total = 0\nfor i in (9..0).step(-2) { total += i }\ntotal",
            "25",
        ),
        (
            "try (1..10).step(0) catch err { else => err }",
            r#"Error::InvalidArgument{ parameter = "by"; reason = "must not be zero" }"#,
        ),
    ]);
}

#[test]
fn stepped_range_queries_do_not_walk_the_range_or_truncate_large_strides() {
    cases(&[
        (
            "let r = (0..1000000000000).step(3)\n[r.len(), r.last(), r.get(-2), 999999999999 in r]",
            "[333333333334, 999999999999, 999999999996, true]",
        ),
        (
            "let n = 2 ** 100\nlet r = (n..=-n).step(-n)\n[r.len(), r.get(1), r.last() == -n, -n in r, 1 in r, [...r].len()]",
            "[3, 0, true, true, false, 3]",
        ),
    ]);
}

#[test]
fn stepped_slices_use_sequence_positions_and_leave_other_items_lazy() {
    cases(&[
        ("[0, 1 // 0, 2, 1 // 0, 4][(0..5).step(2)]", "[0, 2, 4]"),
        ("[0, 1, 2, 3, 4][(-1..=0).step(-2)]", "[4, 2, 0]"),
        (r#""aéπ猫🐦"[(4..0).step(-2)]"#, r#""🐦π""#),
        (r#""aéπ猫🐦"[(0..=4).step(2)]"#, r#""aπ🐦""#),
        (
            r#""abcde".toBytes()[(4..=0).step(-2)].toText()"#,
            r#""eca""#,
        ),
        ("[0, 1, 2][(0..3).step(2 ** 100)]", "[0]"),
        (
            "[0, 1, 2, 3, 4].filter(n => n < 4 or (abort \"tail\"))[(3..=1).step(-2)]",
            "[3, 1]",
        ),
    ]);
}

#[test]
fn threads_sharing_a_graph_test_each_item_of_a_take_while_once() {
    const THREADS: usize = 12;
    const ITEMS: usize = 2000;
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("iterables"),
            jobs: &Sequential,
            bindings: Bindings::new(),
        },
        "iterables.gcsls",
        &format!(
            "xs = for i in 0..{ITEMS} {{ i }}\nys = xs.takeWhile(x => x < {})\nsome = ys.isAny(x => x > 100)",
            ITEMS / 2
        ),
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.unwrap();
    let request = |want| {
        let Stop::Finished(result) = program.request(want).run() else {
            panic!("a program with no host operations finishes")
        };
        result.unwrap()
    };
    let root = request(Want::Look(program.root()));
    let Some(View::Object(fields)) = root.view() else {
        panic!("an object")
    };
    let (ys, some) = (fields[1].1.clone(), fields[2].1.clone());
    let barrier = std::sync::Barrier::new(THREADS);
    let counts: Vec<usize> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..THREADS)
            .map(|index| {
                let (ys, some, barrier, request) = (ys.clone(), some.clone(), &barrier, &request);
                scope.spawn(move || {
                    barrier.wait();
                    let before = count::calls();
                    // Some threads ask the question, which stops early,
                    // before the whole list.
                    if index % 2 == 0 {
                        let answer = request(Want::Complete(some));
                        let answer = <gcsl2::Value as gcsl2::FromGcsl>::from_gcsl(&answer).unwrap();
                        assert_eq!(answer.to_string(), "true");
                    }
                    let whole = request(Want::Complete(ys));
                    let Some(View::List(items)) = whole.view() else {
                        panic!("a list")
                    };
                    assert_eq!(items.len(), ITEMS / 2);
                    count::calls() - before
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect()
    });
    // Each item tested once by `takeWhile`, with the first that fails, and
    // `isAny`'s 102 tests, of 0 to 101, made once for the field all share.
    assert_eq!(
        counts.iter().sum::<usize>(),
        ITEMS / 2 + 1 + 102,
        "{counts:?}"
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
        "iterables.gcsls",
        r#"[
    (xs: List<Int>) => xs.flatMap(x => [x]), (xs: List<List<Int>>) => xs.flatten(),
    (xs: List<Int>) => xs.takeWhile(x => x > 0), (xs: List<Int>) => xs.skipWhile(x => x > 0),
    (xs: List<Int>) => xs.zip(xs), (xs: List<Int>) => xs.enumerate(), (xs: List<Int>) => xs.unique(),
    (xs: List<Int>) => xs.concat(xs), (xs: List<Int>) => xs.isEmpty(), (xs: List<Int>) => xs.isAny(x => x > 0),
    (xs: List<Int>) => xs.isAll(x => x > 0), (xs: List<Int>) => xs.count(x => x > 0),
    (xs: List<Int>) => xs.first(x => x > 0), (xs: List<Int>) => xs.last(), (xs: List<Int>) => xs.get(-1),
    (xs: List<Int>) => xs.findIndex(x => x > 0), (xs: List<Int>) => xs.indexOf(1), (xs: List<Int>) => xs.min(),
    (xs: List<Int>) => xs.max(), (xs: List<Int>) => xs.reduce((a, b) => a + b),
    (xs: List<Int>) => xs.fold(0, (a, b) => a + b), (xs: List<Int>) => xs.sum(), (xs: List<Int>) => xs.product(),
    (xs: List<Int>) => xs.join(), (xs: List<Int>) => xs.sort(), (xs: List<Int>) => xs.reverse(),
    (xs: List<Int>) => xs.partition(x => x > 0), (xs: List<Int>) => xs.repeat(2), (xs: List<Int>) => xs.without(1),
    (r: Range) => r.len(), (r: Range) => r.last(), (r: Range) => r.get(0), (r: Range) => r.map(x => x),
    (r: Range) => r.toList(), (s: String) => s.count(c => c == "a"), (s: String) => s.map(c => c).join(),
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
    assert_eq!(items.len(), 36);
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
