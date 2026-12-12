//! Lists: views of their slots, and lengths that are computed only as far
//! as something asks.

use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{
    Answer, Bindings, Handle, Load, MemoryHost, OperationCall, Options, Sequential, SourceMap,
    Stop, View, Want, run,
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

/// The value of `text`, as it is shown, and how many calls made when
/// their results were first needed it computed: each test of a `filter`,
/// each item of a `map` that was needed.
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

/// The rendered diagnostics for `text`, which must fail.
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

fn load(text: &str) -> gcsl2::Program {
    let loaded = gcsl2::Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("lists"),
            jobs: &Sequential,
            bindings: Bindings::new(),
        },
        "lists.gcsls",
        text,
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    loaded.program.unwrap()
}

fn request(program: &gcsl2::Program, want: Want) -> Handle {
    let Stop::Finished(result) = program.request(want).run() else {
        panic!("a program with no host operations finishes")
    };
    result.unwrap()
}

/// The handles of the fields of the object `program` gives.
fn fields(program: &gcsl2::Program) -> Vec<Handle> {
    let root = request(program, Want::Look(program.root()));
    let Some(View::Object(fields)) = root.view() else {
        panic!("an object")
    };
    fields
        .into_iter()
        .map(|(_, field)| request(program, Want::Look(field)))
        .collect()
}

#[test]
fn explicit_next_on_a_list_takes_each_item_without_copying_the_rest() {
    // Each `next()` gives a view of the rest, so this is linear: copying
    // the rest for each item would take minutes.
    let text = "fn count(xs: Iterator<Int>): Int {
    let mut it = xs
    let mut n = 0
    let mut more = true
    while more {
        let step = it.next()
        if step is None { more := false } else { n += step[0]; it := step[1] }
    }
    n
}
count(for i in 0..10000 { i })";
    assert_eq!(value(text), "49995000");
}

#[test]
fn a_slice_has_the_contents_identity_of_a_copy_of_the_same_items() {
    let program = load("xs = [1 + 2, 4 + 5, 6, 7]\nslice = xs[1..3]\ncopy = [...xs[1..3]]");
    let fields = fields(&program);
    let (slice, copy) = (&fields[1], &fields[2]);
    assert_eq!(slice.contents_identity(), copy.contents_identity());
    let Some(View::List(items)) = slice.view() else {
        panic!("a list")
    };
    assert_eq!(items.len(), 2);
}

#[test]
fn slices_of_slices_read_the_items_of_the_list_they_were_taken_from() {
    assert_eq!(
        value(
            "let xs = [0, 1, 2, 3, 4, 5, 6, 7]\nlet a = xs[2..7]\nlet b = a[1..4]\n[b, b[-1], a[..2], b[1..], xs[8..]]"
        ),
        "[[3, 4, 5], 5, [2, 3], [4, 5], []]"
    );
}

#[test]
fn a_try_finds_the_length_of_a_list_filtered_by_an_operation_that_can_throw() {
    let mut bindings = Bindings::new();
    bindings.function("lists:check", |call: &OperationCall<'_>, n: i64| {
        if n == 3 {
            let error = call
                .program()
                .make(
                    "lists:Error::Three",
                    gcsl2::Value::object([("n", n.into())]),
                )
                .unwrap();
            Answer::Error(error)
        } else {
            Answer::Value(gcsl2::Value::Bool(n > 1))
        }
    });
    let loaded = gcsl2::Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("lists"),
            jobs: &Sequential,
            bindings,
        },
        "lists.gcsls",
        "type Error::Three = { n: Int }\nextern fn check(n: Int): Bool throws Error::Three\nys = try [1, 2, 3, 4].filter(check) catch []\nfirst = try [1, 2, 3, 4].filter(check).first() catch none",
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.unwrap();
    let root = request(&program, Want::Complete(program.root()));
    let shown = <gcsl2::Value as gcsl2::FromGcsl>::from_gcsl(&root).unwrap();
    assert_eq!(
        shown.to_string(),
        "{ check = <fn check>; ys = []; first = 2 }"
    );
}

// A callable given to a method the runtime carries out, as a list's `map`
// and `filter` and an object's `mapValues` are, is called with one
// argument. It takes the defaults of its other parameters, and a method
// the value it is bound to, as a call written in GCSL gives them.

#[test]
fn map_given_a_library_function_with_a_default() {
    assert_eq!(value(r#"["1", "2"].map(Int.parse)"#), "[1, 2]");
}

#[test]
fn map_given_a_function_with_a_default() {
    let text = "fn f(x: Int, by: Int = 10): Int { x * by }\n[1, 2].map(f)";
    assert_eq!(value(text), "[10, 20]");
}

#[test]
fn map_given_a_generic_function_with_a_default() {
    let text = "fn f<T>(x: T, again: Bool = true): List<T> { if again { [x, x] } else { [x] } }\n[1].map(f<Int>)";
    assert_eq!(value(text), "[[1, 1]]");
}

#[test]
fn map_given_a_static_method_with_a_default() {
    let text =
        "type T = {}\nimpl T { static fn f(x: Int, by: Int = 10): Int { x * by } }\n[1].map(T.f)";
    assert_eq!(value(text), "[10]");
}

#[test]
fn map_given_a_method_bound_to_its_value() {
    let text = "type P = { n: Int }\nimpl P { fn add(k: Int): Int { this.n + k } }\n[1, 2].map(P{ n = 10 }.add)";
    assert_eq!(value(text), "[11, 12]");
}

#[test]
fn map_given_a_bound_method_with_a_default() {
    let text = "type P = { n: Int }\nimpl P { fn add(k: Int, by: Int = 100): Int { this.n + k + by } }\n[1].map(P{ n = 10 }.add)";
    assert_eq!(value(text), "[111]");
}

#[test]
fn map_of_a_list_found_as_it_is_read_given_a_function_with_a_default() {
    let text = "fn f(x: Int, by: Int = 10): Int { x * by }\n(1..3).map(f)";
    assert_eq!(value(text), "[10, 20]");
}

#[test]
fn filter_given_a_function_with_a_default() {
    let text = "fn f(x: Int, above: Int = 1): Bool { x > above }\n[1, 2, 3].filter(f)";
    assert_eq!(value(text), "[2, 3]");
}

#[test]
fn filter_given_a_method_bound_to_its_value() {
    let text = "type P = { n: Int }\nimpl P { fn below(k: Int): Bool { k < this.n } }\n[1, 2, 3].filter(P{ n = 3 }.below)";
    assert_eq!(value(text), "[1, 2]");
}

// The methods written in GCSL that hand the callable they were given on
// to one of those builtins.

#[test]
fn filter_of_a_range_given_a_function_with_a_default() {
    let text = "fn f(x: Int, above: Int = 1): Bool { x > above }\n(1..4).filter(f)";
    assert_eq!(value(text), "[2, 3]");
}

#[test]
fn flat_map_given_a_function_with_a_default() {
    let text = "fn f(x: Int, by: Int = 10): List<Int> { [x * by] }\n[1, 2].flatMap(f)";
    assert_eq!(value(text), "[10, 20]");
}

#[test]
fn partition_given_a_function_with_a_default() {
    let text = "fn f(x: Int, above: Int = 1): Bool { x > above }\n[1, 2, 3].partition(f)";
    assert_eq!(value(text), "[[2, 3], [1]]");
}

#[test]
fn map_values_given_a_function_with_a_default() {
    let text = "fn f(x: Int, by: Int = 10): Int { x * by }\n{ a = 1 }.mapValues(f)";
    assert_eq!(value(text), "{ a = 10 }");
}

// Section 11 of the language design: a list computes only as much as is
// asked of it.

#[test]
fn filter_then_first_tests_items_until_one_passes_and_stops() {
    let text = numbers(1000) + "xs.filter(x => x > 2).first()";
    assert_eq!(counted(&text), ("3".into(), 4));
}

#[test]
fn a_filter_remembers_its_progress_and_tests_each_item_once() {
    let text = numbers(1000)
        + "let ys = xs.filter(x => x % 2 == 0)\n[ys.first(), ys[3], ys.len(), ys.len(), ys[-1], ys == ys]";
    assert_eq!(counted(&text), ("[0, 6, 500, 500, 998, true]".into(), 1000));
}

#[test]
fn the_length_of_a_literal_or_a_map_is_known_with_no_work() {
    let text = numbers(1000) + "let ys = xs.map(x => x * 2)\n[ys.len(), [1, 2, 3].len(), ys[10]]";
    // Only the item asked for is computed.
    assert_eq!(counted(&text), ("[1000, 3, 20]".into(), 1));
}

#[test]
fn skip_take_chunk_and_windows_of_a_known_length_compute_no_item() {
    let text = numbers(10)
        + "let ys = xs.map(x => x * 2)\n[ys.skip(2).take(3).len(), ys.chunk(3).len(), ys.windows(4).len(), ys.chunk(3)[3].len()]";
    assert_eq!(counted(&text), ("[3, 4, 7, 1]".into(), 0));
}

#[test]
fn skip_take_chunk_and_windows_give_what_they_say() {
    assert_eq!(
        value(
            "let xs = [1, 2, 3, 4, 5]\nlet ys = xs.filter(x => x > 0)\n[xs.skip(2), xs.take(2), xs.skip(9), xs.take(-1), xs.chunk(2), xs.windows(2), xs.windows(6), ys.skip(2), ys.take(2), ys.skip(9), ys.chunk(2), ys.windows(2), ys.windows(6)]"
        ),
        "[[3, 4, 5], [1, 2], [], [], [[1, 2], [3, 4], [5]], [[1, 2], [2, 3], [3, 4], [4, 5]], [], [3, 4, 5], [1, 2], [], [[1, 2], [3, 4], [5]], [[1, 2], [2, 3], [3, 4], [4, 5]], []]"
    );
    assert!(failure("[1, 2].chunk(0)").contains("expected at least one item"));
    assert!(failure("[1, 2].windows(0)").contains("expected at least one item"));
}

#[test]
fn methods_on_a_filter_result_reach_only_as_far_as_they_need() {
    let cases = [
        // `take` and `skip` reach as far as they give.
        ("xs.filter(x => x > 0).take(2).len()", "2", 3),
        ("xs.filter(x => x > 0).skip(2).first()", "3", 4),
        ("xs.filter(x => x > 0).chunk(2).first()", "[1, 2]", 3),
        ("xs.filter(x => x > 0).windows(3).first()", "[1, 2, 3]", 4),
        // A map of a filter maps what the filter has found.
        ("xs.filter(x => x > 0).map(x => x * 10).first()", "10", 3),
        (
            "xs.filter(x => x > 0).filter(x => x % 5 == 0).first()",
            "5",
            11,
        ),
        ("xs.filter(x => x > 0).toList().first()", "1", 2),
    ];
    for (expression, shown, calls) in cases {
        let text = numbers(1000) + expression;
        assert_eq!(counted(&text), (shown.into(), calls), "{expression}");
    }
}

#[test]
fn reading_a_filter_result_reaches_only_as_far_as_it_reads() {
    let cases = [
        ("ys[2]", "4", 5),
        ("ys[1..3]", "[2, 4]", 5),
        ("ys[2..].first()", "4", 5),
        ("[...ys, -1].first()", "0", 1),
        ("[-1, ...ys][1]", "0", 1),
        ("(ys + [-1]).first()", "0", 1),
        ("([-1] + ys)[1]", "0", 1),
        ("4 in ys", "true", 5),
        ("for y in ys { if y > 3 { break }; y }", "[0, 2]", 5),
        ("ys.next() is None", "false", 1),
        ("ys == []", "false", 1),
    ];
    for (expression, shown, calls) in cases {
        let text = numbers(1000) + "let ys = xs.filter(x => x % 2 == 0)\n" + expression;
        assert_eq!(counted(&text), (shown.into(), calls), "{expression}");
    }
}

#[test]
fn appending_preserves_the_versions_captured_in_a_loop() {
    let text = "let mut xs: List<Int> = []
let versions = for i in 0..384 {
    let previous = xs
    xs := xs + [i]
    fn last(): Int { if previous.len() == 0 { -1 } else { previous[-1] } }
    last
}
[versions[0](), versions[33](), versions[255](), versions[383](), xs.len(), xs[-1], xs[29..34]]";
    assert_eq!(
        value(text),
        "[-1, 32, 254, 382, 384, 383, [29, 30, 31, 32, 33]]"
    );
}

#[test]
fn a_break_and_an_unread_failure_in_an_append_loop() {
    let text = "let mut xs: List<Int> = []
for i in 0..200 {
    if i == 100 { break }
    xs := xs + [if i == 50 { 1 // 0 } else { i }]
}
[xs.len(), xs[49], xs[51], xs[-1]]";
    assert_eq!(value(text), "[100, 49, 51, 99]");
}

#[test]
fn views_between_appends_keep_their_bounds_and_leave_an_unused_failure_lazy() {
    let text = "let mut xs: List<Int> = [1 // 0]
let views = for i in 1..134 {
    xs := xs + [i]
    if i > 32 { xs[-2..] } else { xs.take(1) }
}
[views[0].len(), views[62], views[63], views[-1], xs.skip(130).get(3), xs[127..129]]";
    assert_eq!(
        value(text),
        "[1, [62, 63], [63, 64], [132, 133], 133, [127, 128]]"
    );
}

#[test]
fn length_and_last_item_can_be_read_between_appends() {
    let text = "let mut xs: List<Int> = []
let mut sum = 0
for i in 0..100 {
    xs := xs + [i]
    sum += xs[-1] + xs.len()
}
[xs.len(), sum]";
    assert_eq!(value(text), "[100, 10000]");
}

#[test]
fn indexing_a_growing_prefix_never_needs_its_failing_tail() {
    let text = numbers(4097)
        + "
let ys = xs.filter(x => if x == 4096 { throw \"past the requested prefix\" } else { x % 2 == 0 })
let mut sum = 0
for i in 0..2048 { sum += ys[i] }
[sum, ys[2047], ys[0], ys[33], ys[1024]]";
    assert_eq!(
        counted(&text),
        ("[4192256, 4094, 0, 66, 2048]".into(), 4095)
    );
}

#[test]
fn indexing_an_unfinished_list_after_a_known_prefix() {
    let text = numbers(400)
        + "
let ys = [7, 8, 9] + xs.filter(x => x % 2 == 0)
[ys[34], ys[35], ys[36], ys[199], ys[100], ys[1], ys[-2], ys[201]]";
    assert_eq!(
        counted(&text),
        ("[62, 64, 66, 392, 194, 8, 396, 396]".into(), 400)
    );
    assert!(failure("let ys = (0..68).filter(x => x < 64)\nys[64]").contains("list has 64 items"));
}

#[test]
fn skipping_and_slicing_share_seek_positions_without_forcing_the_tail() {
    let text = numbers(401)
        + "
let ys = [7, 8, 9] + xs.filter(x => if x == 400 { throw \"past the prefix\" } else { x % 2 == 0 })
let mut sum = 0
for i in 3..203 {
    sum += ys.get(i) ?? -1
    sum += ys[i..=i][0]
}
[sum, ys[34..37], ys[67..].first(), ys.skip(99).first(), ys[202..203]]";
    assert_eq!(
        counted(&text),
        ("[79600, [62, 64, 66], 128, 192, [398]]".into(), 399)
    );
}

#[test]
fn wide_windows_reach_their_last_slot_and_leave_unread_items_lazy() {
    let text = numbers(401)
        + "
let ys = xs.filter(x => if x == 400 { throw \"past the prefix\" } else { x % 2 == 0 })
let zs = ys.map(x => if x == 2 { throw \"unused\" } else { x }).windows(65)
[zs[135][64], zs[0][0], zs[1][63], zs[64][0], zs[65][64], zs[130][5]]";
    // 399 filter calls and five distinct items, including a shared one.
    assert_eq!(counted(&text), ("[398, 0, 128, 128, 258, 270]".into(), 404));
    let failing = numbers(401)
        + "
let ys = xs.filter(x => if x == 400 { throw \"past the prefix\" } else { x % 2 == 0 })
ys.windows(65)[136][0]";
    assert!(failure(&failing).contains("past the prefix"));
}

#[test]
fn a_wide_window_shares_the_contents_identity_of_its_source_slice() {
    let program = load(
        "let xs = (0..300).toList().filter(x => x % 2 == 0)
let ws = xs.windows(65)
window = ws[70]
copy = xs[70..135]",
    );
    let fields = fields(&program);
    assert_eq!(fields.len(), 2);
    assert_eq!(
        fields[0].contents_identity().unwrap(),
        fields[1].contents_identity().unwrap()
    );
}

#[test]
fn simultaneous_reads_of_wide_windows_and_the_source_keep_the_same_slots() {
    let program = load(
        "xs = (0..512).toList().filter(x => x % 2 == 0)
let ws = xs.windows(72)
first = ws[14]
last = ws[184]
copy = xs[184..256]",
    );
    let root = request(&program, Want::Look(program.root()));
    let Some(View::Object(fields)) = root.view() else {
        panic!("an object")
    };
    let barrier = std::sync::Barrier::new(fields.len());
    std::thread::scope(|scope| {
        for (_, field) in &fields {
            scope.spawn(|| {
                let made = field.identity();
                barrier.wait();
                request(&program, Want::Look(field.clone()));
                assert_eq!(made, field.identity());
            });
        }
    });
    assert_eq!(
        fields[2].1.contents_identity().unwrap(),
        fields[3].1.contents_identity().unwrap()
    );
}

#[test]
fn growing_slices_share_reached_slots_without_computing_the_tail_or_unused_items() {
    let text = numbers(401)
        + "
let ys = xs.filter(x => if x == 400 { throw \"past the prefix\" } else { x % 2 == 0 })
let zs = ys.map(x => if x == 2 { throw \"unused\" } else { x })
let mut sum = 0
for i in 2..200 { sum += zs[1..=i][-1] }
[sum, zs[1..=150].len(), zs[1..=151][149], zs[..=100][100]]";
    // The filter sees 399 items. The map sees just the 198 distinct
    // requested slots, even across changes of slice length and start.
    assert_eq!(counted(&text), ("[39798, 150, 300, 200]".into(), 597));
}

#[test]
fn repeated_short_views_follow_an_advancing_iterator_without_forcing_its_tail() {
    let text = numbers(401)
        + "
let ys = xs.filter(x => if x == 400 { throw \"past the prefix\" } else { x % 2 == 0 })
let mut sum = 0
for i in ys {
    sum += ys.take(1)[0] + (ys.get(1) ?? -1) + i
    if i == 398 { break }
}
[sum, ys[0..2]]";
    assert_eq!(counted(&text), ("[40200, [0, 2]]".into(), 399));
}

#[test]
fn seeking_near_the_end_checks_the_reached_length_and_propagates_failures() {
    let text = "let ys = (0..129).filter(x => x % 2 == 0)\n";
    assert_eq!(
        value(&format!(
            "{text}[ys[64..65], ys.get(65), ys.skip(99), ys[65..], ys[-1]]"
        )),
        "[[128], none, [], [], 128]"
    );
    assert!(failure(&format!("{text}ys[64..66]")).contains("list has 65 items"));
    let text = "let ys = (0..130).filter(x => if x == 129 { throw \"failed tail\" } else { x % 2 == 0 })\n";
    for access in ["ys.get(65)", "ys[64..66]", "ys[65..].first()"] {
        assert!(failure(&format!("{text}[ys[64], {access}]")).contains("failed tail"));
    }
}

#[test]
fn patterns_reach_a_list_only_as_far_as_their_items() {
    let text = numbers(1000)
        + "let ys = xs.filter(x => x % 2 == 0)\nlet [a, b, ...rest] = ys\n[a, b, rest.first()]";
    assert_eq!(counted(&text), ("[0, 2, 4]".into(), 5));
    let matched = numbers(1000)
        + "let ys = xs.filter(x => x % 2 == 0)\nmatch ys { [Int, Int] => \"two\"; else => \"more\" }";
    assert_eq!(counted(&matched), ("\"more\"".into(), 5));
}

#[test]
fn an_exact_pattern_reaches_the_end_after_finding_a_surplus_item() {
    let source = "let ys = (0..9).filter(i => i % 2 == 0)\nlet [a, b] = ys\n[a, b]";
    assert!(failure(source).contains("the list has 5 items"));
    let delayed = source.replace(
        "i % 2 == 0",
        r#"if i == 8 { throw "failed tail" } else { true }"#,
    );
    assert!(failure(&delayed).contains("error: failed tail"));
}

#[test]
fn equality_compares_lengths_first() {
    // The lengths differ, so no item is compared.
    assert_eq!(
        value(
            "fn boom(): Int { throw \"boom\" }\nlet ys = [1, 2, 3].filter(x => x > 0)\n[[boom(), 9] == ys, ys == [boom(), 2, 3, 4], ys != [1, 2], ys == [1, 2, 3], [1, 2, 3] == ys, ys == ys.filter(x => x < 9)]"
        ),
        "[false, false, true, true, true, true]"
    );
    // A list whose length is known is not reached past.
    let text = numbers(1000) + "xs.filter(x => x > 0) == [1, 2]";
    assert_eq!(counted(&text), ("false".into(), 4));
}

#[test]
fn a_whole_list_is_shown() {
    assert_eq!(
        value(
            "[[1, 2, 3, 4].filter(x => x % 2 == 0), [1, 2].map(x => [x]), [1].filter(x => x > 5)]"
        ),
        "[[2, 4], [[1], [2]], []]"
    );
}

#[test]
fn a_failure_in_the_middle_fails_the_list_from_there_on() {
    let check = "fn check(n: Int): Bool {\n    if n == 3 { throw \"three\" }\n    n > 1\n}\nlet ys = [1, 2, 3, 4].filter(check)\n";
    assert_eq!(
        value(&format!("{check}[ys.first(), ys[0], ys.take(1)]")),
        "[2, 2, [2]]"
    );
    for expression in ["ys.len()", "ys[1]", "ys == [2, 4]", "4 in ys", "ys"] {
        let shown = failure(&format!("{check}{expression}"));
        assert!(shown.contains("error: three"), "{expression}: {shown}");
    }
    // A `try` around a read does not catch it: the list was made outside.
    let shown = failure(&format!("{check}try ys.len() catch 0"));
    assert!(shown.contains("error: three"), "{shown}");
}

#[test]
fn a_try_finds_the_length_of_a_list_it_made_that_can_fail() {
    let check = "fn check(n: Int): Bool {\n    if n == 3 { throw \"three\" }\n    n > 1\n}\n";
    assert_eq!(
        value(&format!(
            "{check}let ys = try [1, 2, 3, 4].filter(check) catch []\nlet first = try [1, 2, 3, 4].filter(check).first() catch none\nlet zs = try [1, 2, 3, 4].map(x => if x == 3 {{ throw \"three\" }} else {{ x }}) catch []\n[ys, first, zs]"
        )),
        "[[], 2, []]"
    );
    // A lambda checked at each call runs an instance of itself, whose
    // body is marked as able to fail.
    assert_eq!(
        value(
            "let check = n => if n == 3 { throw \"three\" } else { n > 1 }\nlet ys = try [1, 2, 3, 4].filter(check) catch []\nys"
        ),
        "[]"
    );
}

#[test]
fn a_map_fails_only_in_the_items_that_fail() {
    let text = "let ys = [1, 2, 3].map(x => if x == 2 { throw \"two\" } else { x })\n[ys.len(), ys[0], ys[2]]";
    assert_eq!(value(text), "[3, 1, 3]");
    assert!(
        failure("let ys = [1, 2, 3].map(x => if x == 2 { throw \"two\" } else { x })\nys[1]")
            .contains("error: two")
    );
}

#[test]
fn a_type_test_reaches_a_list_as_far_as_it_tests() {
    assert_eq!(
        value(
            "let ys: Any = [1, 2, 3].filter(x => x > 1)\nlet zs: Any = [1, \"a\"].filter(x => x != 2)\n[ys is [Int, Int], ys is [Int], ys is [Int, Int, Int], zs is [Int, String], zs is [Int, Int]]"
        ),
        "[true, false, false, true, false]"
    );
}

#[test]
fn a_conversion_converts_the_items_a_list_finds() {
    assert_eq!(
        value("let ys: List<Float> = [1, 2, 3].filter(x => x > 1)\nys"),
        "[2.0, 3.0]"
    );
}

#[test]
fn chains_of_methods_take_time_in_proportion_to_their_length() {
    // Quadratic in the length would take minutes here.
    let text = numbers(20_000)
        + "let ys = xs.filter(x => x % 2 == 0).map(x => x + 1).filter(x => x % 3 == 0)\n[ys.len(), ys[-1], ys.skip(100).take(2)]";
    assert_eq!(value(&text), "[3333, 19995, [603, 609]]");
}

#[test]
fn a_filter_that_keeps_every_item_of_a_long_list_takes_time_in_proportion() {
    // Each item found is a rest of its own, which holds the list it reads:
    // counting that list's items again for each would take hours here.
    let text = numbers(200_000) + "let ys = xs.filter(x => x >= 0)\n[ys.len(), ys[-1]]";
    assert_eq!(value(&text), "[200000, 199999]");
}

#[test]
fn shared_spread_suffixes_keep_the_order_and_failure_of_the_original_lists() {
    let text = numbers(64)
        + "
let a = xs.filter(x => x >= 0)
let b = xs.filter(x => if x == 32 { throw \"late spread\" } else { x >= 0 })
let ys = [...a, -1, ...a, ...b, ...a, ...b]
";
    let head = text.clone() + "[ys[0], ys[63], ys[64], ys[65], ys[129], ys[160]]";
    assert_eq!(counted(&head), ("[0, 63, -1, 0, 0, 31]".into(), 96));
    assert!(failure(&(text + "ys[161]")).contains("late spread"));
}

#[test]
fn shared_spread_suffixes_give_the_same_slots_as_pairwise_joins() {
    let program = load(
        "let xs = (0..128).toList().filter(x => x % 2 == 0)
let ys = xs.map(x => x + 1)
joined = [...xs, ...ys, ...ys, ...xs]
copy = xs + ys + ys + xs",
    );
    let fields = fields(&program);
    assert_eq!(
        fields[0].contents_identity().unwrap(),
        fields[1].contents_identity().unwrap()
    );
}

#[test]
fn a_long_chain_of_lazy_lists_is_computed_and_dropped_without_recursing() {
    let text = numbers(10)
        + "let mut ys = xs\nfor _ in 0..20000 { ys := ys.filter(x => x > 0) }\n[ys.first(), ys.len()]";
    assert_eq!(value(&text), "[1, 9]");
}

#[test]
fn spreading_an_iterator_pulls_its_items_as_they_are_needed() {
    let naturals = "type Naturals = distinct Int\nimpl Iterator<Int> for Naturals { fn next(): [Int, Iterator<Int>]? { [(this: Int), Naturals{ (this: Int) + 1 }] } }\n";
    assert_eq!(
        value(&format!(
            "{naturals}let all = [...Naturals{{ 0 }}]\n[all.first(), all.take(3), all[10]]"
        )),
        "[0, [0, 1, 2], 10]"
    );
}

#[test]
fn only_an_ordered_map_or_filter_can_run_a_lambda_that_changes_bindings() {
    let shown = failure(
        "let mut seen = 0\nlet big = [1, 2, 3].filter(x => { seen += 1; x > 2 })\n[big.first(), seen]",
    );
    assert!(shown.contains("cannot be given to `filter`"), "{shown}");
    let shown = failure(
        "let mut seen = 0\nlet big = [1, 2, 3].map(x => { seen += 1; x })\n[big.first(), seen]",
    );
    assert!(shown.contains("cannot be given to `map`"), "{shown}");
    assert_eq!(
        value("let big = [1, 2, 3].map(x => print(x))\nbig"),
        "[{}, {}, {}]"
    );
}

#[test]
fn a_retained_callback_cannot_take_a_forwarded_callers_state() {
    // A retained callback is called after the wrapper has returned, with
    // no state input. Forwarding a call-only parameter used to let this
    // compile and panic the first time the list was read.
    for body in [
        "xs.map(f)",
        "xs.map(n => f(n))",
        "let map = xs.map; map(f)",
        "let map = xs.map; map(n => f(n))",
        "List.map(xs, f)",
        "let map = List<Int>.map; map(xs, f)",
    ] {
        let text = format!(
            "fn relay(xs: List<Int>, f: (Int): Int): List<Int> {{ {body} }}
let mut seen = 0
let result = relay([1], n => {{ seen += 1; n }})
[seen, result]"
        );
        let shown = failure(&text);
        assert!(shown.contains("`f` can only be called"), "{body}: {shown}");
        assert!(!shown.contains("#state"), "{body}: {shown}");
    }
    for text in [
        "fn relay(xs: List<Int>, f: (Int): Bool) { xs.filter(f) }\nrelay([1], n => n > 0)",
        "fn relay(f: (Int): Int) { { a = 1 }.mapValues(f) }\nrelay(n => n * 2)",
        "fn relay(f: (Int): Int) { let m = { a = 1 }.mapValues; m(f) }\nrelay(n => n * 2)",
    ] {
        let shown = failure(text);
        assert!(shown.contains("`f` can only be called"), "{text}: {shown}");
    }
    let text = "fn relay(xs: List<Int>, escaping f: (Int): Int): List<Int> { xs.map(f) }
relay([1], n => n + 1)";
    assert_eq!(value(text), "[2]");
}

#[test]
fn a_custom_lazy_primitive_must_declare_its_callback_escaping() {
    let shown = failure(
        r#"let extern "builtin" fn listPulled<S,T>(state: S, step: (S): [T, S]?): List<T>
listPulled(1, (_n: Int) => none)"#,
    );
    assert!(
        shown.contains("declare the callback parameter `escaping`"),
        "{shown}"
    );
}

#[test]
fn looking_at_a_list_finds_its_length_and_identity() {
    let program = load("xs = [1 + 2, 4 + 5, 6, 7]\nfound = xs.filter(x => x > 0)\ncopy = [...xs]");
    let root = request(&program, Want::Look(program.root()));
    let Some(View::Object(fields)) = root.view() else {
        panic!("an object")
    };
    let found = fields[1].1.clone();
    let made = found.identity();
    let looked = request(&program, Want::Look(found.clone()));
    let Some(View::List(items)) = looked.view() else {
        panic!("a list whose length was found")
    };
    assert_eq!(items.len(), 4);
    assert_eq!(made, found.identity(), "its made identity does not change");
    let copy = request(&program, Want::Look(fields[2].1.clone()));
    assert_eq!(found.contents_identity(), copy.contents_identity());
}

#[test]
fn dropping_shared_slices_windows_and_spreads_releases_every_lazy_cell() {
    // A request can make cells that another request or the main thread
    // drops. Sum all the per-thread counts with wrapping arithmetic.
    let before = count::live();
    let workers = {
        let program = load(
            "let slots = for i in 0..514 { i }
let xs = slots.filter(x => x % 2 == 0)
let ys = xs.map(x => x * 3)
let joined = [...ys, ...ys, ...xs, ...ys]
let ws = joined.windows(65)
prefix = joined[..160]
longer = joined[..240]
later = joined[1..=237]
window = ws[960]
copy = joined[960..1025]
all = joined",
        );
        let root = request(&program, Want::Look(program.root()));
        let Some(View::Object(fields)) = root.view() else {
            panic!("an object")
        };
        let barrier = std::sync::Barrier::new(fields.len());
        let workers = std::thread::scope(|scope| {
            let threads: Vec<_> = fields
                .iter()
                .map(|(_, field)| {
                    scope.spawn(|| {
                        let start = count::live();
                        barrier.wait();
                        let value = request(&program, Want::Complete(field.clone()));
                        assert!(value.depends_on().is_empty());
                        drop(value);
                        count::live().wrapping_sub(start)
                    })
                })
                .collect();
            threads.into_iter().fold(0usize, |total, thread| {
                total.wrapping_add(thread.join().unwrap())
            })
        });
        assert_eq!(
            fields[3].1.contents_identity().unwrap(),
            fields[4].1.contents_identity().unwrap()
        );
        workers
    };
    assert_eq!(count::live().wrapping_add(workers), before);
}

#[test]
fn threads_sharing_a_graph_test_each_item_once() {
    const THREADS: usize = 12;
    const ITEMS: usize = 2000;
    let program = load(&format!(
        "xs = for i in 0..{ITEMS} {{ i }}\nys = xs.filter(x => x % 3 == 0)\nfirst = ys.first()"
    ));
    let root = request(&program, Want::Look(program.root()));
    let Some(View::Object(fields)) = root.view() else {
        panic!("an object")
    };
    let ys = fields[1].1.clone();
    let barrier = std::sync::Barrier::new(THREADS);
    let counts: Vec<usize> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..THREADS)
            .map(|index| {
                let (program, ys, barrier) = (&program, ys.clone(), &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    let before = count::calls();
                    // Some threads look at the first item first, others
                    // ask for the whole list at once.
                    if index % 2 == 0 {
                        let first = fields_first(program);
                        assert_eq!(first, "0");
                    }
                    let whole = request(program, Want::Complete(ys));
                    let Some(View::List(items)) = whole.view() else {
                        panic!("a list")
                    };
                    assert_eq!(items.len(), ITEMS.div_ceil(3));
                    count::calls() - before
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect()
    });
    assert_eq!(counts.iter().sum::<usize>(), ITEMS, "{counts:?}");
}

/// The value of the field `first` of `program`, computed.
fn fields_first(program: &gcsl2::Program) -> String {
    let first = fields(program)[2].clone();
    <gcsl2::Value as gcsl2::FromGcsl>::from_gcsl(&request(program, Want::Complete(first)))
        .unwrap()
        .to_string()
}
