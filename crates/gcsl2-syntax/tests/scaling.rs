//! How the time to parse grows with the input: in proportion to it, for
//! every form the parser has taken longer on.
//!
//! The test is a binary of its own, so that no other test runs beside it.
//! It compares times on one machine, not against a fixed time, and only
//! fails a form whose time grows much faster than its input several times
//! over, so a busy machine does not fail it.

use std::time::{Duration, Instant};

use gcsl2_diagnostics::FileId;
use gcsl2_syntax::parse;

/// The sizes of input compared: the second is `GROWTH` times the first.
const SMALL: usize = 2_000;
const GROWTH: usize = 10;

/// How much longer than `GROWTH` times the small input's the large one's
/// time may be. Time in proportion to the input gives about 10 times,
/// and a little more as the input outgrows the caches; time in the square
/// of it gives about 100.
const LIMIT: f64 = 3.0 * GROWTH as f64;

/// How many times each input is parsed for each measurement, keeping the
/// shortest time, and how many measurements a form may take before it
/// fails.
const RUNS: usize = 3;
const ROUNDS: usize = 4;

type Form = (&'static str, fn(usize) -> String);

/// Each form, with an input of `n` of whatever it repeats.
const FORMS: [Form; 35] = [
    ("comments after brackets never closed", |n| {
        format!("{}{}fn g() {{ 1 }}", "f(".repeat(400), "# c\n".repeat(n))
    }),
    ("arguments never closed", |n| {
        format!("f({}", "1, ".repeat(n))
    }),
    ("declarations after a call never closed", |n| {
        format!("x = f(1,\n{}", "fn g() { 1 }\n".repeat(n))
    }),
    ("calls never closed, a line each", |n| "x = f(1\n".repeat(n)),
    ("indented calls never closed", |n| {
        "    x = f(1,\n  y\n".repeat(n)
    }),
    ("strings never closed", |n| "x = \"a\n".repeat(n)),
    ("brackets never closed on an indented line", |n| {
        format!("{}{}\n}}", " ".repeat(n), "[(".repeat(n))
    }),
    ("fields", |n| format!("a{}", ".b".repeat(n))),
    ("optional fields", |n| format!("a{}", "?.b".repeat(n))),
    ("method calls", |n| format!("a{}", ".b()".repeat(n))),
    ("calls", |n| format!("f{}", "()".repeat(n))),
    ("indexes", |n| format!("a{}", "[0]".repeat(n))),
    ("fields in a call", |n| format!("f(a{})", ".b".repeat(n))),
    ("dotted declarations", |n| {
        format!("a{} = 1", ".b".repeat(n))
    }),
    ("types read through fields", |n| {
        format!("x = a{}::C", ".b".repeat(n))
    }),
    ("dotted type names", |n| {
        format!("type a{} = Int", ".b".repeat(n))
    }),
    ("dotted function names", |n| {
        format!("fn a{}() {{ 1 }}", ".b".repeat(n))
    }),
    ("`<` after names", |n| format!("x = a{}", "<a".repeat(n))),
    ("types given to names", |n| {
        format!("x = a{}", "<a>".repeat(n))
    }),
    ("ranges of ranges", |n| vec!["x"; n].join("..")),
    ("optional types", |n| {
        format!("let x: Int{} = 1", " ?".repeat(n))
    }),
    ("functions with effects", |n| "fn f() -> { 1 }\n".repeat(n)),
    ("`extern` declarations", |n| {
        "extern fn f() -> {}\nextern type T\n".repeat(n)
    }),
    ("traits' members that give `{}`", |n| {
        format!("type T = trait {{ {}}}", "fn f() -> {}; ".repeat(n))
    }),
    ("operators", |n| vec!["x"; n].join(" + ")),
    ("comparisons", |n| vec!["x"; n].join(" < ")),
    ("arguments", |n| format!("f({})", "1, ".repeat(n))),
    ("lists", |n| format!("[{}]", "1, ".repeat(n))),
    ("objects", |n| format!("{{ {}}}", "a = 1; ".repeat(n))),
    ("statements", |n| "x = 1\n".repeat(n)),
    ("imports on one line", |n| "import a, ".repeat(n)),
    ("interpolations", |n| format!("\"{}\"", "{a}".repeat(n))),
    ("parentheses", |n| {
        format!("{}1{}", "(".repeat(n), ")".repeat(n))
    }),
    ("blocks", |n| format!("{}1{}", "{".repeat(n), "}".repeat(n))),
    ("type parameters", |n| {
        format!("fn f<{}>() {{ 1 }}", "T, ".repeat(n))
    }),
];

#[test]
fn parsing_takes_time_in_proportion_to_the_input() {
    let mut slow = Vec::new();
    for (name, form) in FORMS {
        let small = form(SMALL);
        let large = form(SMALL * GROWTH);
        let mut ratios = Vec::new();
        for _ in 0..ROUNDS {
            let ratio = time(&large).as_secs_f64() / time(&small).as_secs_f64();
            ratios.push(ratio);
            if ratio <= LIMIT {
                break;
            }
        }
        if ratios.iter().all(|&ratio| ratio > LIMIT) {
            slow.push(format!("{name}: {ratios:.1?}"));
        }
    }
    assert!(
        slow.is_empty(),
        "parsing {GROWTH} times the input took more than {LIMIT} times as long, \
         in every measurement: {slow:#?}"
    );
}

/// The shortest of `RUNS` times to parse `text`.
fn time(text: &str) -> Duration {
    (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            let parse = parse(FileId::from_index(0), text);
            let elapsed = start.elapsed();
            drop(std::hint::black_box(parse));
            elapsed
        })
        .min()
        .expect("RUNS is not zero")
}
