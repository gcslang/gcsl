//! Parsing generated input: whatever the text, parsing returns, keeps to
//! its stack, and gives a tree that holds the text exactly, with
//! diagnostics that point into it.
//!
//! The inputs come from six generators, each driven by a seed: tokens
//! strung together at random; random text; programs with tokens deleted,
//! swapped, repeated and replaced; runs of brackets and quotes that open
//! and close at random; programs left unfinished as an author leaves them
//! while typing, with the rest of the program after; and programs
//! indented at random. The seed is fixed, so a run is repeatable, and an
//! input that fails is named by its generator and number.
//!
//! The ordinary run parses a few thousand inputs. `GCSL2_GENERATED` sets
//! how many each generator makes, and `GCSL2_GENERATED_SEED` the seed, for
//! a longer search.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{LazyLock, mpsc};
use std::thread;
use std::time::Duration;

use gcsl2_diagnostics::{Color, SourceMap, Span, render};
use gcsl2_syntax::lexer::lex;
use gcsl2_syntax::{PARSE_STACK, parse};

/// How many inputs each generator makes in the ordinary run.
const INPUTS: u64 = 2_500;

/// How long one input may take to parse, in a build without
/// optimizations, before it is taken never to finish. The inputs are a
/// few hundred bytes at most, and each takes well under a millisecond.
const TIMEOUT: Duration = Duration::from_secs(10);

#[test]
fn generated_input_parses_into_a_tree_that_holds_it() {
    let count = env_number("GCSL2_GENERATED").unwrap_or(INPUTS);
    let seed = env_number("GCSL2_GENERATED_SEED").unwrap_or(0);
    let (inputs, texts) = mpsc::channel::<String>();
    let (results, outcomes) = mpsc::channel::<Result<(), String>>();
    let worker = thread::Builder::new()
        .stack_size(PARSE_STACK)
        .spawn(move || {
            for text in texts {
                let outcome = catch_unwind(AssertUnwindSafe(|| check(&text)))
                    .unwrap_or_else(|panic| Err(format!("parsing panicked: {}", message(&panic))));
                if results.send(outcome).is_err() {
                    break;
                }
            }
        })
        .expect("the worker starts");
    for (name, generator) in GENERATORS {
        for index in 0..count {
            let text = generator(&mut Rng::new(seed, name, index));
            inputs.send(text.clone()).expect("the worker is running");
            let outcome = outcomes.recv_timeout(TIMEOUT).unwrap_or_else(|_| {
                Err(format!(
                    "parsing took more than {} seconds",
                    TIMEOUT.as_secs()
                ))
            });
            if let Err(problem) = outcome {
                panic!("{problem}\ngenerator {name}, seed {seed}, input {index}: {text:?}");
            }
        }
    }
    drop(inputs);
    worker.join().expect("the worker stops");
}

/// Parses `text` and checks the result: the tree holds the text exactly,
/// and every diagnostic points into the text and can be shown.
fn check(text: &str) -> Result<(), String> {
    let mut sources = SourceMap::new();
    let file = sources.add("input", text);
    let parse = parse(file, text);
    let tree = parse.syntax().to_string();
    if tree != text {
        return Err(format!("the tree holds {tree:?}, not the input"));
    }
    for diagnostic in parse.diagnostics() {
        let labels = std::iter::once(&diagnostic.primary).chain(&diagnostic.secondary);
        let edits = diagnostic
            .suggestions
            .iter()
            .flat_map(|suggestion| &suggestion.edits);
        let spans = labels
            .map(|label| label.span)
            .chain(edits.map(|edit| edit.span));
        if let Some(span) = spans.into_iter().find(|&span| !points_into(span, text)) {
            return Err(format!(
                "a diagnostic points outside the text, at {:?}: {diagnostic:?}",
                span.range
            ));
        }
    }
    render(parse.diagnostics(), &sources, Color::Never);
    Ok(())
}

/// Whether `span` covers whole characters of `text`.
fn points_into(span: Span, text: &str) -> bool {
    let (start, end) = (span.range.start().into(), span.range.end().into());
    end <= text.len() && text.is_char_boundary(start) && text.is_char_boundary(end)
}

/// What a panic said.
fn message(panic: &Box<dyn std::any::Any + Send>) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_default()
}

/// The number the environment variable `name` holds, if it is set.
fn env_number(name: &str) -> Option<u64> {
    let value = std::env::var(name).ok()?;
    Some(
        value
            .parse()
            .unwrap_or_else(|_| panic!("{name} must be a number, not {value:?}")),
    )
}

type Generator = fn(&mut Rng) -> String;

/// Each generator, by name.
const GENERATORS: [(&str, Generator); 6] = [
    ("tokens", tokens),
    ("text", text),
    ("programs", programs),
    ("brackets", brackets),
    ("unfinished", unfinished),
    ("layout", layout),
];

/// Pieces of the language: every keyword and operator, and names,
/// numbers, quotes, comments and line breaks, well and badly formed.
static PIECES: LazyLock<Vec<&str>> = LazyLock::new(|| {
    let words = [WORDS, NUMBERS, PUNCTUATION, STRINGS].map(str::split_whitespace);
    words.into_iter().flatten().chain(SPACES).collect()
});

/// Words, including those that are keywords only in some places, and
/// names, plain, in backticks and as a string's tag.
const WORDS: &str = "true false and or not let mut if else for in while match break \
    continue is none fn return this typeof try catch throw assert type impl import export \
    from as static extern escaping sealed distinct enum implicit trait throws x y f a-b c++ Int \
    List T `q` ` `` `let` r sh";

const NUMBERS: &str = "0 1 42 1.5 1e9 1.5e-3 0x 0xff 0b2 1_ 1__0 007 1foo";

/// Operators, punctuation and brackets, and characters that start no
/// token.
const PUNCTUATION: &str = "+ - * ** / // % = == != < <= > >= += -= *= **= /= //= %= := : \
    :: . .. ..= ... ? ?. ?? | => -> , ; $ @ ! ~ ^ & ' ( ) [ ] { } {{ }} # #[ é \u{feff} \0";

/// Quotes, strings and escapes.
const STRINGS: &str = r#"" "" """ """" r" sh" "a" "{ "a{x}b" \ \n \u{ \u{41} \""#;

/// Pieces that are space or hold it.
const SPACES: [&str; 12] = [
    " ", "  ", "\t", "\n", "\r\n", "\r", "\n\n", "\\\n", "# c\n", "\u{a0}", "\u{2028}", "x = 1\n",
];

/// Brackets and quotes, and a few pieces to put between them.
const BRACKETS: &[&str] = &[
    "(", ")", "[", "]", "{", "}", "{{", "}}", "<", ">", "\"", "\"\"\"", "r\"", "`", "=>", "->",
    "x", "1", ",", ";", ":", "=", ".", "\\", "#", " ", "\n",
];

/// Programs to take apart.
const PROGRAMS: &[&str] = &[
    "let x: List<Int | String>? = none\nfn area(width: Int, height: Int = 2): Int { width * height }",
    "f(1, name = 2, ...xs)(3)\neach(xs) { x => x * 2 }\nfold(xs) { (a, b) => a + b }\nlet g = (a, b) => { a + b }",
    "match x {\n  Int | None => 1\n  \"a\" => { 2 }; else => 3\n}\nfor i, x in xs if i > 0 { break; continue }",
    "type Pair<A, B: Int> = { first: A; second: B }\nimpl<T> List<T> {\n    static fn empty(): List<T> { [] }\n    fn first(): T { this[0] }\n}",
    "import join, split as cut from libs/helpers\nimport * from \"github.com/gcslib/ppk\"\ndev.peios.kernel = \"hello {name}\"",
    "config = try load(path) catch err {\n    Error::NotFound => defaults\n    else => throw err\n}\nassert vm.cpus == 4, \"wrong\"",
    "let [first, [a, b], ...rest] = xs\nlet { name; version } = pkg\nxs[1..3]; xs[2..]; xs[..=2]\n0 <= i < n and b not in ys",
    "x = \"\"\"\n  a {y + 1}\n  \"\"\"\nr\"a\\q{b}\"\nVersion{ \"1.3\" }\nToolchain::C{ root = 1 }\n(x: Int) ?? -2 ** 2",
    "fn load(path: String): Config throws Error::NotFound | Error::Parse { 1 }\nlet f: (escaping (Int): Int, Int) -> Int = g\ntype Shape = enum trait { fn area(): Float }",
    "let t: { best: Int; [String]: Int; ...T } = x\n[80] = \"http\"\n$name = 1\ny = obj.$key\nx = 1 \\ # why\n+ 2",
    "extern type Vm\nextern fn boot(image: String) -> Vm throws Error::Boot\nlet extern fn id(n: Int): Int\ntype W = trait { fn write(text: String) -> {}; fn log() -> {} { 1 } }\nimpl W for Vm { extern fn write(text: String) -> {} }",
    "defkind test<R>(name: String, body: () -> R) -> R { body() }\nproperty repeated tag(name: String)\n#[timeout(30)] #[tag(\"vm\")]\ntest boots(n: Int) { n }\nToolchain::C gcc() { 1 }\nx = [test@boots(1), lib.test@boots, Toolchain::C@gcc]",
];

/// A string of pieces of the language, with or without space between.
fn tokens(rng: &mut Rng) -> String {
    let mut text = String::new();
    for _ in 0..rng.up_to(40) {
        text.push_str(rng.pick(&PIECES));
        match rng.below(4) {
            0 => text.push(' '),
            1 if rng.below(4) == 0 => text.push('\n'),
            _ => {}
        }
    }
    text
}

/// Random text: mostly printable ASCII, with line breaks and some
/// characters of several bytes.
fn text(rng: &mut Rng) -> String {
    const OTHERS: &[char] = &[
        '\n', '\r', '\t', '\0', '\u{7f}', '\u{85}', '\u{a0}', 'é', '中', '😀', '\u{feff}',
        '\u{2028}',
    ];
    (0..rng.up_to(60))
        .map(|_| {
            if rng.below(8) == 0 {
                *rng.pick(OTHERS)
            } else {
                char::from(b' ' + u8::try_from(rng.below(95)).expect("below 95"))
            }
        })
        .collect()
}

/// A program from [`PROGRAMS`] with a few of its tokens deleted, swapped,
/// repeated or replaced, or the program cut short.
fn programs(rng: &mut Rng) -> String {
    let program = rng.pick(PROGRAMS);
    let mut pieces = split(program);
    for _ in 0..rng.up_to(4) {
        if pieces.is_empty() {
            break;
        }
        let at = rng.below(pieces.len() as u64) as usize;
        match rng.below(6) {
            0 => {
                pieces.remove(at);
            }
            1 => {
                let other = rng.below(pieces.len() as u64) as usize;
                pieces.swap(at, other);
            }
            2 => {
                for _ in 0..rng.up_to(3) {
                    pieces.insert(at, pieces[at]);
                }
            }
            3 => pieces.insert(at, rng.pick(&PIECES)),
            4 => pieces[at] = rng.pick(&PIECES),
            _ => pieces.truncate(at),
        }
    }
    pieces.concat()
}

/// Brackets and quotes, opened and closed at random, with a little between.
fn brackets(rng: &mut Rng) -> String {
    (0..rng.up_to(24)).map(|_| *rng.pick(BRACKETS)).collect()
}

/// Programs laid out over lines as an author writes them, with brackets
/// that span lines and declarations after them.
const LAID_OUT: &[&str] = &[
    "fn first(a: Int, b: Int): Int {\n    let x = compute(a,\n        b, [1, 2,\n            3])\n    if x > 0 {\n        match x {\n            1 => \"one\"\n            else => \"{x + 1}\"\n        }\n    } else { 0 }\n}\n\nfn second() { 2 }\n",
    "type Point = {\n    x: Int\n    y: List<Int>\n}\nlet p = Point{\n    x = 1\n    y = f(2, g(3))\n}\nimport a from libs/b\nlet total = items\n    .map { x => x.cost }\n    .sum()\n",
    "impl Point {\n    fn norm(): Float {\n        let xs = [\n            this.x,\n            this.y,\n        ]\n        xs.sum() ** 0.5\n    }\n}\nlet f = (a, b) => a + b\nexport { f }\nfor x in xs {\n    print(\"{x.name}: {x.value}\")\n}\n",
    "let config = {\n    name = \"kernel\"\n    deps = [\n        \"zlib\",\n        \"musl\",\n    ]\n    build = (dir: Path) => {\n        run(\"make\", dir = dir)\n    }\n}\nlet y = try load(path) catch err {\n    else => none\n}\nwhile i < n { i += 1 }\n",
    "extern type Handle\n\ntype Writer = trait {\n    fn write(text: String) -> {}\n}\n\nimpl Writer for Handle {\n    extern fn write(text: String) -> {} throws Error::Io\n}\n\nextern fn compile(\n    source: String,\n    flags: List<String>,\n): String\nlet out = compile(\"a\", flags = [\n    \"-O2\",\n])\n",
];

/// A program as an author leaves it while typing: a line cut short, a
/// closing bracket missing, something added, often at the end of a line,
/// or lines removed, with the rest of the program after.
fn unfinished(rng: &mut Rng) -> String {
    const ADDED: &[&str] = &[
        "(",
        "[",
        "{",
        "\"",
        "\"\"\"",
        ".",
        "?.",
        "+",
        " + ",
        "=",
        " = ",
        "=>",
        "->",
        ":",
        ",",
        "f(",
        "x.",
        "[1, ",
        "fn ",
        "let ",
        "if x",
        "match x {",
        "x =>",
        "\"a{",
        "List<",
    ];
    let program = if rng.below(2) == 0 {
        rng.pick(LAID_OUT)
    } else {
        rng.pick(PROGRAMS)
    };
    let mut pieces = split(program);
    for _ in 0..rng.up_to(2) {
        if pieces.is_empty() {
            break;
        }
        let at = rng.below(pieces.len() as u64) as usize;
        let line_end = (at..pieces.len())
            .find(|&i| pieces[i].contains('\n'))
            .unwrap_or(pieces.len());
        match rng.below(4) {
            0 => {
                pieces.drain(at..line_end);
            }
            1 => {
                let closers: Vec<usize> = (0..pieces.len())
                    .filter(|&i| matches!(pieces[i], ")" | "]" | "}" | ">"))
                    .collect();
                if !closers.is_empty() {
                    pieces.remove(*rng.pick(&closers));
                }
            }
            2 => {
                let at = if rng.below(2) == 0 { line_end } else { at };
                pieces.insert(at, rng.pick(ADDED));
            }
            _ => {
                let cut = rng.below(pieces.len() as u64) as usize;
                if cut < line_end {
                    pieces.drain(cut..line_end);
                }
            }
        }
    }
    pieces.concat()
}

/// Programs one after another, each line indented at random: whatever
/// the indentation, a program parses the same.
fn layout(rng: &mut Rng) -> String {
    let mut text = String::new();
    for _ in 0..rng.up_to(3) {
        let program = if rng.below(2) == 0 {
            rng.pick(LAID_OUT)
        } else {
            rng.pick(PROGRAMS)
        };
        text.push_str(program);
        text.push('\n');
    }
    text.lines()
        .map(|line| {
            let indent = match rng.below(4) {
                0 => String::new(),
                1 => "\t".repeat(rng.below(3) as usize),
                _ => " ".repeat(rng.below(13) as usize),
            };
            format!("{indent}{}\n", line.trim_start())
        })
        .collect()
}

/// The text of each of `program`'s tokens.
fn split(program: &str) -> Vec<&str> {
    let mut offset = 0;
    lex(program)
        .into_iter()
        .map(|token| {
            let piece = &program[offset..offset + token.len as usize];
            offset += token.len as usize;
            piece
        })
        .collect()
}

/// A small, fast generator of pseudo-random numbers: SplitMix64.
struct Rng(u64);

impl Rng {
    /// The generator for input `index` of the generator `name`, from
    /// `seed`, so that each input can be made again on its own.
    fn new(seed: u64, name: &str, index: u64) -> Self {
        let mut rng = Self(seed);
        for byte in name.bytes() {
            rng.0 ^= u64::from(byte);
            rng.next();
        }
        rng.0 ^= index;
        rng.next();
        rng
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number below `n`, which is not zero.
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    /// A number from 1 to `n`, more often small than large.
    fn up_to(&mut self, n: u64) -> u64 {
        let limit = 1 + self.below(n);
        1 + self.below(limit)
    }

    /// One of `items`, which is not empty.
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }
}
