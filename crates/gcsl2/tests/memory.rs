//! How many lazy values an evaluation keeps alive.
//!
//! Every binding, field and list item is a lazy value, so counting them
//! measures what an evaluation holds on to. The counts are per thread, and
//! each test runs on a thread of its own.

use std::sync::Arc;

use gcsl2::{MemoryHost, Options, SourceMap, run, run_file};
use gcsl2_runtime::count;

/// The most lazy values alive at once while `text` ran, and how many were
/// left alive once its value was dropped. The program must run without any
/// diagnostic.
fn measure(text: &str) -> (usize, usize) {
    let before = count::live();
    count::reset_peak();
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    assert!(
        outcome.succeeded() && outcome.diagnostics.is_empty(),
        "`{text}` failed or warned: {:?}",
        outcome.diagnostics
    );
    let peak = count::peak() - before;
    drop(outcome);
    (peak, count::live() - before)
}

/// How many more values a loop can keep at once in a steady cycle of
/// hashing its chain of kept recipes than before the first: see
/// `a_loop_keeps_only_what_is_still_needed`.
const KEPT: usize = 16;

/// A module whose directory `lib` declares values, definitions, a method,
/// a lambda checked at each call and an object, which a file of another
/// directory reads, each directory a fragment of the program and each read
/// across them a global.
const LIB: &str = "base = 10\nfn add(x: Int): Int { x + base }\nimpl Int { fn bump(): Int { this + base } }\ntwice = (a, b) => a + b + a\nlimit = { n = base * 100 }";

/// As [`measure`], for `main`, the file `/proj/main.gcsl` of a module with
/// [`LIB`].
fn measure_module(main: &str) -> (usize, usize) {
    let host = MemoryHost::new()
        .with_file("/proj/mod.gcsl", "")
        .with_file("/proj/lib/lib.gcsl", LIB)
        .with_file("/proj/main.gcsl", main);
    let before = count::live();
    count::reset_peak();
    let mut sources = SourceMap::new();
    let outcome = run_file(
        &mut sources,
        Arc::new(host),
        &Options::new(),
        "/proj/main.gcsl".as_ref(),
    )
    .expect("the file can be read");
    assert!(
        outcome.succeeded() && outcome.diagnostics.is_empty(),
        "`{main}` failed or warned: {:?}",
        outcome.diagnostics
    );
    let peak = count::peak() - before;
    drop(outcome);
    (peak, count::live() - before)
}

#[test]
fn nothing_read_from_another_directory_is_kept_once_the_value_is_dropped() {
    for main in [
        "import lib\nx = lib.base",
        "import lib\nx = lib",
        "import add from lib\nlet mut t = 0\nfor i in 0..1000 { t := add(t) + i }\nx = t",
        "import lib\nlet mut t = 0\nfor _i in 0..1000 { t := t.bump() }\nx = t",
        "import lib\nlet mut t = 0\nfor i in 0..1000 { t := lib.twice(t, i) % 1000 }\nx = t",
        "import lib\nx = for i in 0..1000 { { a = lib.add(i); b = lib.limit.n } }",
        "import lib\nlet mut t = \"\"\nfor i in 0..100 { t := lib.add(i).toString() }\nx = t",
    ] {
        let (_, left) = measure_module(main);
        assert_eq!(left, 0, "`{main}` left {left} values alive");
    }
}

#[test]
fn sorting_does_not_convert_every_remaining_row_after_each_item() {
    let peak = |n: usize| {
        let program = format!("let xs = for i in 0..{n} {{ (i * 7919) % {n} }}\nxs.sort().len()");
        let (peak, left) = measure(&program);
        assert_eq!(left, 0);
        peak
    };
    let (small, large) = (peak(128), peak(512));
    // Four times as many rows and two extra levels of merging. Converting
    // both tails on every step used to retain a quadratic number of slots.
    assert!(
        large <= 7 * small,
        "128 rows held {small}, 512 held {large}"
    );
}

#[test]
fn a_loop_that_reads_another_directory_keeps_only_what_is_still_needed() {
    let main = |n: usize| {
        format!(
            "import lib\nlet mut n = 0\nwhile n < {n} {{ n := lib.add(n).bump() - 19 + lib.limit.n - 1000 }}\nx = n"
        )
    };
    let (small, _) = measure_module(&main(100));
    let (large, _) = measure_module(&main(100_000));
    assert!(
        large <= small,
        "100 iterations kept {small} values at once, but 100,000 kept {large}"
    );
}

#[test]
fn a_loop_keeps_only_what_is_still_needed() {
    // Each iteration's condition computes the value the one before left,
    // so nothing needs an iteration once the next has started.
    let program = |n: usize| format!("let mut n = 0\nwhile n < {n} {{ n += 1 }}\nn");
    let (small, _) = measure(&program(100));
    let (large, _) = measure(&program(100_000));
    // Each value keeps its recipe, and so the one before, until the chain
    // is hashed as it passes the depth kept recipes go to: a few more are
    // kept in a steady cycle of that than in the first, but no more.
    assert!(
        large <= small + KEPT,
        "100 iterations kept {small} values at once, but 100,000 kept {large}"
    );
}

#[test]
fn range_arithmetic_keeps_one_recipe_for_the_reduction() {
    // Nothing reads the accumulator until after the loop. Keeping a
    // separate lazy addition and item per iteration costs space even
    // though the whole chain can be described by its bounds and body.
    for term in ["_i", "_i % 97", "1"] {
        let program =
            |n| format!("let mut total = 0\nfor _i in 0..{n} {{ total += {term} }}\ntotal");
        let (small, _) = measure(&program(100));
        let (large, left) = measure(&program(100_000));
        assert!(large <= small + KEPT, "{term} kept {small} then {large}");
        assert_eq!(left, 0);
    }
}

#[test]
fn text_appends_keep_one_recipe_for_the_whole_range() {
    for statement in [r#"s += "a""#, r#"s += " src/{i}.rs""#, r#"s := "{s}|{i}""#] {
        let program = |n| {
            format!(
                "let mut s = \"cc\"\nlet mut total = 0\nfor i in ({n}..=0).step(-3) {{ {statement}; total += i }}\n[s.len(), total]"
            )
        };
        let (small, _) = measure(&program(100));
        let (large, left) = measure(&program(30_000));
        assert!(
            large <= small + KEPT,
            "{statement} kept {small} then {large}"
        );
        assert_eq!(left, 0);
    }
}

#[test]
fn independent_updates_on_a_descending_range_keep_one_recipe_each() {
    let program = |n| {
        format!(
            "let mut a = 0\nlet mut b = 0\nfor i in ({n}..=0).step(-3) {{ a += i; b += 1 }}\n[a, b]"
        )
    };
    let (small, _) = measure(&program(100));
    let (large, left) = measure(&program(300_000));
    assert!(large <= small + KEPT, "kept {small} then {large}");
    assert_eq!(left, 0);
}

#[test]
fn an_iteration_frees_what_its_collected_values_do_not_need() {
    // Each item keeps only the slots its value reads: `{ v = b }` needs `b`,
    // which needs `a` and `i`, but not `unused`.
    let program = |n: usize| {
        format!(
            "let xs = for i in 0..{n} {{ let a = i * 10; let _unused = [a, a, a, a]; let b = a + 1; {{ v = b }} }}\nxs[-1].v"
        )
    };
    let (small, _) = measure(&program(1_000));
    let (large, _) = measure(&program(2_000));
    let per_iteration = (large - small) / 1_000;
    assert!(
        per_iteration <= 6,
        "each iteration kept {per_iteration} values"
    );
}

#[test]
fn nothing_is_kept_once_the_value_is_dropped() {
    for program in [
        "let mut n = 0\nwhile n < 1000 { n += 1 }\nn",
        "let mut total = 0\nfor i in 0..1000 { total += i }\ntotal",
        "let xs = for i in 0..1000 { { a = i; b = i * 2 } }\nxs",
        // Values nobody needs are never computed, and still freed.
        "let mut total = 0\nlet mut n = 0\nfor i in 0..1000 { total += i; n += 1 }\nn",
        "o = { a = 1; b = [1, 2, { c = 3 }] }\nx = for k, v in o { [k, v] }",
        // Functions capture values, never themselves, so all are freed.
        "fn double(x: Int) { x * 2 }\nlet mut t = 0\nfor i in 0..1000 { t += double(i) }\nt",
        "let mut t = 0\nfor i in 0..1000 { fn add(x: Int) { x + i }\nt := add(t) }\nt",
        "fn even(n: Int): Bool { if n == 0 { true } else { odd(n - 1) } }\nfn odd(n: Int): Bool { if n == 0 { false } else { even(n - 1) } }\neven(1000)",
        "fn f(n: Int): Int { if n == 0 { 0 } else { 1 + f(n - 1) } }\nf(10000)",
        // Calls that change bindings in place free what they no longer need.
        "fn each(xs: List<Int>, body: (Int): {}) { for x in xs { body(x) } }\nlet mut t = 0\neach(for i in 0..1000 { i }) { x => t += x }\nt",
        "fn apply(g: ((Int): Int): Int) { let mut n = 0\nfor i in 0..1000 { n += g(x => x + i) }\nn }\nlet mut t = 0\napply(f => { t += 1\nf(1) })",
        // Lambdas checked at each call free what their instances read.
        "let add = (a, b) => a + b\nlet mut t = 0\nfor i in 0..1000 { t := add(t, i) }\nt",
        "let mut t = 0\nfor i in 0..1000 { let f = (a, b) => a + b + i\nt := f(t, 1) }\nt",
        // Functions in objects, bound or not, free what they hold.
        "o = { a = 1; fn get() { a } }\nx = for i in 0..1000 { { ...o; a = i }.get() }",
        // Converted values share the originals', and are freed with them.
        "let xs: List<{ a: Float }> = for i in 0..1000 { { a = i; b = i * 2 } }\nxs",
        // Methods, called directly or found while the program runs, free
        // what they are bound to.
        "impl Int { fn next(): Int { this + 1 } }\nlet mut t = 0\nfor _i in 0..1000 { t := t.next() }\nt",
        "let mut t = \"\"\nfor i in 0..1000 { let x: ToString = i\nt := x.toString() }\nt",
        // A `try` frees what its body made, whichever side it gives, and
        // so does a failure, which values it abandons remember.
        "let xs: List<Int> = [1, 2]\nlet mut t = 0\nfor i in 0..1000 { t += try xs[i % 3] catch err { Error::IndexOutOfRange => 0 } }\nt",
        "let xs: List<Int> = [1, 2]\nx = for i in 0..1000 { try { { a = xs[i % 3]; b = i } } catch { { a = 0; b = 0 } } }",
    ] {
        let (_, left) = measure(program);
        assert_eq!(left, 0, "`{program}` left {left} values alive");
    }
}

#[test]
fn a_long_chain_of_values_nobody_computes_is_freed_without_recursing() {
    // `total` is never needed, so its 200,000 values are dropped still
    // pending, each holding the one before: once through the loop's value,
    // and once straight from the loop, when its condition fails.
    let (_, left) =
        measure("let mut total = 0\nlet mut n = 0\nfor i in 0..200000 { total += i; n += 1 }\nn");
    assert_eq!(left, 0);

    let before = count::live();
    let mut sources = SourceMap::new();
    let outcome = run(
        &mut sources,
        "input",
        "let mut total = 0\nlet mut n = 0\nwhile 1 // (200000 - n) >= 0 { total += n; n += 1 }\nn",
    );
    assert!(!outcome.succeeded(), "the condition divides by zero");
    drop(outcome);
    assert_eq!(count::live(), before);
}

#[test]
fn calls_of_call_only_parameters_keep_only_what_is_still_needed() {
    // A call-only parameter that takes a callable, called in a loop, with a
    // lambda that changes the caller's bindings. The loop's condition reads
    // what each call gives, so nothing waits to be computed.
    let program = |n: usize| {
        format!(
            "fn apply(g: ((Int): Int): Int) {{ let mut n = 0\nwhile n < {n} {{ n := g(x => x + 1) }}\nn }}\nlet mut t = 0\nlet r = apply(f => {{ t := f(t)\nt }})\n[r, t]"
        )
    };
    let (small, _) = measure(&program(100));
    let (large, _) = measure(&program(100_000));
    assert!(
        large <= small,
        "100 iterations kept {small} values at once, but 100,000 kept {large}"
    );
}

#[test]
fn calls_of_lambdas_checked_at_each_call_keep_only_what_is_still_needed() {
    let program = |n: usize| {
        format!("let add = (a, b) => a + b\nlet mut n = 0\nwhile n < {n} {{ n := add(n, 1) }}\nn")
    };
    let (small, _) = measure(&program(100));
    let (large, _) = measure(&program(100_000));
    assert!(
        large <= small,
        "100 iterations kept {small} values at once, but 100,000 kept {large}"
    );
}

#[test]
fn calls_of_methods_keep_only_what_is_still_needed() {
    // A method found while the program runs, and one called directly, are
    // let go once their results are computed.
    let program = |n: usize| {
        format!(
            "type Step = trait {{ fn step(): Int }}\nimpl Step for Int {{ fn step(): Int {{ this + 1 }} }}\nimpl Step for String {{ fn step(): Int {{ 0 }} }}\nlet mut n = 0\nwhile n < {n} {{ let s: Step = n\nn := s.step() }}\nn"
        )
    };
    let (small, _) = measure(&program(100));
    let (large, _) = measure(&program(100_000));
    assert!(
        large <= small,
        "100 iterations kept {small} values at once, but 100,000 kept {large}"
    );
}

#[test]
fn calls_keep_only_what_is_still_needed() {
    // Each call's run of its body is let go once its result is computed.
    let program = |n: usize| {
        format!("fn step(x: Int) {{ x + 1 }}\nlet mut n = 0\nwhile n < {n} {{ n := step(n) }}\nn")
    };
    let (small, _) = measure(&program(100));
    let (large, _) = measure(&program(100_000));
    assert!(
        large <= small,
        "100 iterations kept {small} values at once, but 100,000 kept {large}"
    );
}

#[test]
fn a_try_in_a_loop_keeps_only_what_is_still_needed() {
    // Every third iteration's `try` fails and gives its `catch`'s value.
    let program = |n: usize| {
        format!(
            "let xs: List<Int> = [1, 2]\nlet mut n = 0\nwhile n < {n} {{ n := try xs[n % 3] + n catch n + 1 }}\nn"
        )
    };
    let (small, _) = measure(&program(100));
    let (large, _) = measure(&program(100_000));
    // As in `a_loop_keeps_only_what_is_still_needed`.
    assert!(
        large <= small + KEPT,
        "100 iterations kept {small} values at once, but 100,000 kept {large}"
    );
}

/// The most lazy values alive at once while `text` ran, loaded as a host
/// that keeps identities loads it.
fn measure_kept(text: &str) -> usize {
    use gcsl2::{Bindings, Load, Program, Sequential, Stop, Want};

    let before = count::live();
    count::reset_peak();
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("kept"),
            jobs: &Sequential,
            bindings: Bindings::new(),
        },
        "input.gcsls",
        text,
    );
    let program = loaded.program.expect("the program checks");
    let Stop::Finished(Ok(_)) = program.request(Want::Complete(program.root())).run() else {
        panic!("`{text}` fails")
    };
    let peak = count::peak() - before;
    drop(program);
    assert_eq!(count::live(), before, "`{text}` left values alive");
    peak
}

#[test]
fn kept_recipes_keep_a_bounded_chain_of_values() {
    // Each value keeps how it was made, which holds the value before it,
    // until the chain is deeper than the kept recipes go and is hashed.
    // So the values kept at once do not grow with the loop.
    for program in [
        |n: usize| format!("let mut n = 0\nwhile n < {n} {{ n += 1 }}\nn"),
        |n: usize| {
            format!(
                "fn step(x: Int) {{ x + 1 }}\nlet mut n = 0\nwhile n < {n} {{ n := step(n) }}\nn"
            )
        },
        |n: usize| format!("let mut t = \"\"\nfor i in 0..{n} {{ t := \"{{i % 10}}\" }}\nt"),
        |n: usize| {
            format!(
                "fn apply(g: ((Int): Int): Int) {{ let mut n = 0\nwhile n < {n} {{ n := g(x => x + 1) }}\nn }}\nlet mut t = 0\nlet r = apply(f => {{ t := f(t)\nt }})\n[r, t]"
            )
        },
    ] {
        let small = measure_kept(&program(1_000));
        let large = measure_kept(&program(100_000));
        assert!(
            large <= small + KEPT,
            "1,000 iterations kept {small} values at once, but 100,000 kept {large}: `{}`",
            program(1)
        );
    }
}
