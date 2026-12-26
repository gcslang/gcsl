//! Named types, generics, enums, types as values and object keys: running
//! programs that use them, to a value or diagnostics.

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

/// The rendered diagnostics for `text`, which must fail.
fn failure(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    match outcome.value {
        Some(value) => panic!("`{text}` should fail, but gave {value}"),
        None => render(&outcome.diagnostics, &sources, Color::Never),
    }
}

/// Checks each program's value.
fn values(cases: &[(&str, &str)]) {
    for (text, expected) in cases {
        assert_eq!(value(text), *expected, "`{text}`");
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

/// A type declared in a loop's body is one type, however many times the
/// body is checked, so a value of it kept from one iteration to the next
/// has one type.
#[test]
fn a_type_declared_in_a_loop_body_is_one_type() {
    values(&[
        (
            "let mut last = none\nfor i in 0..3 {\n    type P = enum\n    type P::A = { a: Int }\n    let p: P = P::A{ a = i }\n    last := p\n}\nmatch last { None => 0; Any => 1 }",
            "1",
        ),
        (
            "fn keep<T>(x: T): T { x }\nlet mut kept = 0\nfor i in 0..3 {\n    type Box = distinct { n: Int }\n    let b = Box{ { n = i } }\n    kept := keep(b)\n}\nmatch kept { Int => 0; Any => 1 }",
            "1",
        ),
    ]);
}

#[test]
fn callback_aliases_pass_the_state_their_bodies_change() {
    values(&[
        (
            "type Id<T> = T\ntype Fn<T> = (T): T\ntype F = Id<Id<Fn<Int>>>\nfn twice(f: F): Int { f(f(0)) }\nlet mut n = 0\nlet v = twice(x => { n += 1; x + n })\n[v,n]",
            "[3, 2]",
        ),
        (
            "type Op<T> = (): T\nfn twice<T>(cb: Op<T>) { [cb(), cb()] }\nlet mut n = 0\nlet xs = twice() { n += 1; n }\n[xs,n]",
            "[[1, 2], 2]",
        ),
        (
            "type F = (): Int\nfn run(f: F): Int { f() }\nfn forward(f: (): Int): Int { run(f) }\nlet mut n = 4\nlet v = forward(() => { n += 1; n }); [v,n]",
            "[5, 5]",
        ),
        (
            "type R = (Int): Int\nfn accept(f: R) { f(9) }\naccept() { x => x + 1 }",
            "10",
        ),
        (
            "type Op<T> = (): T\nfn twice<T>(cb: Op<T>) { [cb(), cb()] }\nlet mut n = 0\nlet xs = twice(() => { n += 1; n })\n[xs,n]",
            "[[1, 2], 2]",
        ),
        (
            "type Fn = (): Int\nfn run(f: Fn): Int { f() }\nlet call: (Fn): Int = run\nlet mut n = 0; let v = call(() => { n += 1; n }); [v,n]",
            "[1, 1]",
        ),
        (
            "type Apply = ((): Int): Int\nlet f: Apply = cb => cb()\nf(() => 9)",
            "9",
        ),
        (
            "type F = (): Int\nfn run(f: F = () => 2): Int { f() }\nrun()",
            "2",
        ),
    ]);
}

#[test]
fn callback_aliases_keep_storage_and_generic_substitution_rules() {
    values(&[
        (
            "type Callback = (): Int\nfn expose(escaping f: Callback): Callback { f }\nexpose(() => 9)()",
            "9",
        ),
        (
            "type Op = (escaping F): F\ntype F = (): Int\nfn store(escaping cb: F): F { cb }\nlet keep: Op = store\nkeep(() => 1)()",
            "1",
        ),
        (
            "type Visit<T> = (Visit<T>): T\nfn run(escaping f: Visit<Int>): Int { f(f) }\nrun(_x => 1)",
            "1",
        ),
        (
            "type Id<T> = T\ntype Callback = (): Int\nfn keep<T>(f: Id<T>): T { f }\nkeep<Callback>(() => 42)()",
            "42",
        ),
    ]);
    for source in [
        "type Callback = (): Int\nfn expose(f: Callback): Callback { f }\nexpose(() => 9)()",
        "type Fn = (): Int\nfn store(escaping cb: Fn) { cb }\nfn wrap(cb: Fn) { store(cb) }\n1",
    ] {
        assert!(failure(source).contains("can only be called"), "{source}");
    }
    // A forward reference doesn't exempt a non-callable from validation.
    assert!(
        failure("type Op = (escaping F): F\ntype F = Int\n1").contains("only a callable parameter")
    );
}

#[test]
fn a_callable_cannot_gain_or_lose_a_state_input_through_assignment() {
    for source in [
        "fn take(x: Any): Any { x }; let a: ((): Int): Any = take; a(() => 1)",
        "fn take(x: (): Int): Int { x() }; type F = (): Int; type G = (): Int; let f: (F | G): Int = take; f(() => 1)",
        "fn take(x: (): Int): Int { x() }; fn v<T: (): Int>(a: T) { let f: (T): Int = take; f(a) }; v(() => 2)",
        "type F = (): Int\nfn run(f: F = () => 2): Int { f() }\nlet k: (): Int = run; k()",
    ] {
        let message = failure(source);
        assert!(message.contains("is declared as"), "{message}");
    }
    // An arity test doesn't pass an argument or state.
    assert_eq!(
        value(
            "type Fn = (): Int\nfn run(f: Fn): Int { f() }\nlet f: Any = run\n[f is (Never): Any, f is Callable]"
        ),
        "[true, true]"
    );
}

#[test]
fn aliases_name_types() {
    values(&[
        // An alias is the type it names: an object given it loses the
        // fields it lacks.
        (
            "type Size = { width: Int; height: Int }\nlet s: Size = { width = 3; height = 4; depth = 5 }\ns",
            "{ width = 3; height = 4 }",
        ),
        // It can be used before its declaration.
        ("let x: Later = 2\ntype Later = Int\nx", "2"),
        ("let type Small = 1 | 2\nlet x: Small = 2\nx", "2"),
        // An alias of a union is a union.
        (
            "type Mode = \"debug\" | \"release\"\nlet m: Mode | None = \"release\"\nmatch m { \"debug\" => 1; \"release\" => 2; None => 3 }",
            "2",
        ),
        // Aliases of aliases.
        (
            "type A = B\ntype B = List<Int>\nlet xs: A = [1, 2]\nxs[1]",
            "2",
        ),
        // A type declared in a block is seen in it.
        ("let n = { type N = Int\nlet x: N = 4\nx }\nn", "4"),
    ]);
}

#[test]
fn types_take_types() {
    values(&[
        (
            "type Pair<A, B> = { first: A; second: B }\nlet p: Pair<Int, String> = { first = 1; second = \"a\"; third = 3 }\np",
            "{ first = 1; second = \"a\" }",
        ),
        // Two fields of one result can name the same declaration and
        // still need different conversions.
        (
            "type Box<T> = { amount: T }\nfn wrap(n: Int): { whole: Box<Int>; fraction: Box<Float> } { { whole = { amount = n }; fraction = { amount = n } } }\nwrap(3)",
            "{ whole = { amount = 3 }; fraction = { amount = 3.0 } }",
        ),
        // A bound can use another parameter.
        (
            "type Both<T, U: T> = { a: T; b: U }\nlet x: Both<Int, 1> = { a = 5; b = 1 }\nx.a + x.b",
            "6",
        ),
        (
            "type Opt<T> = T | None\nlet x: Opt<Int> = none\nx ?? 7",
            "7",
        ),
    ]);
}

/// A small program with many paths to the same leaf.
fn shared_record(start: &str) -> String {
    use std::fmt::Write;

    let mut text = String::from(start);
    for i in 0..12 {
        writeln!(text, "let v{} = {{ a = v{i}; b = v{i} }}", i + 1).unwrap();
    }
    text
}

#[test]
fn a_generic_method_can_infer_from_a_shared_receiver() {
    use std::fmt::Write;

    let mut text = shared_record("let v0 = 7\n");
    writeln!(
        text,
        "let result = [v12].map(x => x{})\n[result, typeof result]",
        ".a.b".repeat(6)
    )
    .unwrap();
    assert_eq!(value(&text), "[[7], List<7>]");
}

#[test]
fn an_alias_preserves_a_named_type_inside_a_shared_record() {
    use std::fmt::Write;

    for start in [
        "type Key = distinct Int\nfn make() {\nlet v0 = Key{ 7 }\n",
        "type Key = { next: Key? }\nfn make() {\nlet v0: Key = { next = none }\n",
    ] {
        let mut text = shared_record(start);
        writeln!(
            text,
            "v12 }}\ntype Graph = typeof make()\nfn leaf(v: Graph): Key {{ v{} }}\nleaf(make()) is Key",
            ".b.a".repeat(6)
        )
        .unwrap();
        assert_eq!(value(&text), "true");
    }
}

#[test]
fn a_declaration_operand_can_revisit_a_shared_type_before_validation() {
    let mut text = shared_record("type Key = distinct Int\nfn make() {\nlet v0 = Key{ 7 }\n");
    text.push_str(
        "v12 }\ntype Graph = typeof make()\ntype Seen = typeof Graph\nSeen == typeof Graph",
    );
    assert_eq!(value(&text), "true");
}

#[test]
fn inference_through_recursive_aliases_stops_at_a_repeated_pair() {
    let read = "type Node<T> = { value: T; next: Node<T>? }
fn read<T>(n: Node<T>): T { n.value }
";
    values(&[
        (
            &format!(
                "{read}let n: Node<Int> = {{ value = 1; next = none }}\n[read(n), typeof read(n)]"
            ),
            "[1, Int]",
        ),
        (
            &format!(
                r#"{read}let n = {{ value = 1; next = {{ value = "x"; next = none }} }}
typeof read(n)"#
            ),
            r#"1 | "x""#,
        ),
        (
            "type Tree<T> = { value: T; children: List<Tree<T>> }
fn root<T>(t: Tree<T>): T { t.value }
let tree: Tree<String> = { value = \"root\"; children = [] }
[root(tree), typeof root(tree)]",
            r#"["root", String]"#,
        ),
        (
            "type A<T> = { b: B<T>?; item: T }
type B<T> = { a: A<T>? }
fn first<T>(a: A<T>): T { a.item }
let a: A<Bool> = { b = none; item = true }
[first(a), typeof first(a)]",
            "[true, Bool]",
        ),
    ]);
}

#[test]
fn types_can_refer_to_themselves() {
    values(&[(
        "type Tree = { value: Int; children: List<Tree> }
fn total(t: Tree): Int {
    let mut sum = t.value
    for c in t.children { sum += total(c) }
    sum
}
let tree: Tree = { value = 1; children = [{ value = 2; children = [] }, { value = 3; extra = true; children = [{ value = 4; children = [] }] }] }
[total(tree), tree]",
        "[10, { value = 1; children = [{ value = 2; children = [] }, { value = 3; children = [{ value = 4; children = [] }] }] }]",
    )]);
    // A test follows the value as deep as it goes.
    values(&[(
        "type Node = { next: Node? }\nlet good: Any = { next = { next = none } }\nlet bad: Any = { next = { next = 1 } }\n[good is Node, bad is Node, 1 is Node]",
        "[true, false, false]",
    )]);
    // Through each other, and through a field that can be `none`.
    values(&[(
        "type Node = { name: String; next: Link }
type Link = Node | None
fn names(n: Node): List<String> { let next = n.next\nif next != none { [n.name, ...names(next)] } else { [n.name] } }
names({ name = \"a\"; next = { name = \"b\"; next = none } })",
        "[\"a\", \"b\"]",
    )]);
}

const ZLIB: &str = "let zlib = { name = \"zlib\"; jobs = 4; flags = [\"-O2\"] }\n";

#[test]
fn generics_return_what_they_were_given() {
    let cases: Vec<(String, &str)> = [
        // Bounded by a type with fewer fields, the result keeps them all,
        // and its type says so: `flags` can be read.
        (
            "fn ensureJobs<T: { jobs: Int }>(pkg: T): T { pkg }\nlet p = ensureJobs(zlib)\n[p, p.flags]",
            "[{ name = \"zlib\"; jobs = 4; flags = [\"-O2\"] }, [\"-O2\"]]",
        ),
        // The same record passed twice, then given a narrower type that
        // converts its integer and drops the other fields.
        (
            "fn keep<T>(x: T): T { x }\nlet build = { pkg = zlib; cost = 3.5 }\nlet small: { pkg: { jobs: Float } } = keep(build)\n[keep(build).pkg.flags, small, small.pkg.jobs / 8]",
            "[[\"-O2\"], { pkg = { jobs = 4.0 } }, 0.5]",
        ),
        // A spread of a type parameter adds to what it was given.
        (
            "fn markBuilt<T>(pkg: T): { ...T; built: Bool } { { ...pkg; built = true } }\nlet p = markBuilt(zlib)\n[p, p.name, p.built]",
            "[{ name = \"zlib\"; jobs = 4; flags = [\"-O2\"]; built = true }, \"zlib\", true]",
        ),
        // And replaces one of its fields, which the bound says is there.
        (
            "fn bump<T: { jobs: Int }>(pkg: T): { ...T; jobs: Int } { { ...pkg; jobs = pkg.jobs + 1 } }\nbump(zlib)",
            "{ name = \"zlib\"; jobs = 5; flags = [\"-O2\"] }",
        ),
        // Through a list, another generic, and a binding of the result's
        // type.
        (
            "fn firsts<T>(xs: List<T>): List<T> { [xs[0]] }\nfn id<T>(x: T): T { x }\nlet ps: List<{ name: String; jobs: 4; flags: List<String> }> = firsts([id(zlib)])\nps",
            "[{ name = \"zlib\"; jobs = 4; flags = [\"-O2\"] }]",
        ),
        // Without generics, the bound's type strips the others.
        (
            "fn ensureJobs(pkg: { jobs: Int }): { jobs: Int } { pkg }\nensureJobs(zlib)",
            "{ jobs = 4 }",
        ),
    ]
    .into_iter()
    .map(|(text, expected)| (format!("{ZLIB}{text}"), expected))
    .collect();
    for (text, expected) in &cases {
        assert_eq!(value(text), *expected, "`{text}`");
    }
}

#[test]
fn type_arguments_are_inferred_or_written() {
    values(&[
        (
            "fn id<T>(x: T): T { x }\n[id(1), id<Int>(2), id(\"a\")]",
            "[1, 2, \"a\"]",
        ),
        // Written, the type is the one written: the object loses the
        // fields it lacks.
        (
            "fn id<T>(x: T): T { x }\nlet o = { a = 1; b = 2 }\nid<{ a: Int }>(o)",
            "{ a = 1 }",
        ),
        // Several places join their types.
        (
            "fn pair<T>(a: T, b: T): List<T> { [a, b] }\npair(1, \"a\")",
            "[1, \"a\"]",
        ),
        // A lambda's result gives a type parameter its type, once the
        // others are known.
        (
            "fn apply<T, U>(x: T, f: (T): U): U { f(x) }\napply(2, x => \"n{x}\")",
            "\"n2\"",
        ),
        // In a trailing block that changes the caller's bindings.
        (
            "fn each<T>(xs: List<T>, f: (T): {}) { for x in xs { f(x) } }\nlet mut total = 0\neach([1, 2, 3]) { x => total += x }\ntotal",
            "6",
        ),
        // An integer is taken as a float where the bound wants one.
        ("fn half<T: Float>(x: T): Float { x / 2 }\nhalf(3)", "1.5"),
        // A bound can name another parameter.
        (
            "fn keep<T, U: T>(_a: T, b: U): T { b }\nkeep<Int, 1>(5, 1)",
            "1",
        ),
        // A generic definition can call itself.
        (
            "fn count<T>(xs: List<T>, n: Int): Int { if n == 0 { 0 } else { 1 + count(xs, n - 1) } }\ncount([\"a\"], 3)",
            "3",
        ),
    ]);
}

#[test]
fn unguarded_parameter_bounds_stop_before_the_function_body() {
    for text in [
        "fn bad<T: T>(x: T): Int { x }\n1",
        "fn bad<T: U, U: T>(x: T) { x + 1 }\n1",
        "fn bad<T: U, U: V, V: T?>(x: T) { x.missing }\n1",
        "fn bad<T: T | Int>(x: T): Int { x }\n1",
        "type Id<A> = A\nfn bad<T: Id<Id<T>>>(x: T): Int { x }\n1",
        "type First<A, B> = A\nfn bad<T: First<T, Int> | First<Int, T>>(x: T): Int { x }\n1",
        "type Node<T> = T | { next: Node<T> }\nfn bad<T: Node<T>>(x: T): Int { x }\n1",
        "type Node<T> = T | { next: Node<T> }\ntype Probe = typeof bad(1)\nfn bad<T: Node<T>>(x: T): Int { x }\n1",
        "type Bad<T: T> = { value: T }\n1",
        "type Bad<T: Id<T>> = { value: T }\ntype Id<A> = A\n1",
    ] {
        let message = failure(text);
        assert!(
            message.contains("refers back to itself"),
            "{text}: {message}"
        );
    }
}

#[test]
fn narrowing_recursive_bounds_keeps_checking_sibling_fields() {
    values(&[
        (
            "type A = { next: A?; tag: Int }\ntype B = { next: B?; tag: String }\nfn pick(x: A) { if x is B { 1 } else { x.tag } }\npick({ next = none; tag = 2 })",
            "2",
        ),
        (
            "type A = { next: A?; tag: Int | String }\ntype B = { next: B?; tag: Int | Bool }\nfn pick(x: A) { match x { B => x.tag + 1; else => 0 } }\n[pick({ next = none; tag = 4 }), pick({ next = none; tag = \"s\" })]",
            "[5, 0]",
        ),
        (
            "type A = { next: A?; tag: Int }\ntype B = { next: B; tag: Int }\nfn pick(x: A) { if x is B { 1 } else { x.tag } }\npick({ next = none; tag = 7 })",
            "7",
        ),
    ]);
    // Flow analysis also runs on an invalid condition in the editor.
    let invalid = "fn f<T: { next: T }, U: { next: U }>(x: T) { if x is U { 1 } else { 0 } }\n1";
    assert!(failure(invalid).contains("is a type parameter"));
}

#[test]
fn comparing_recursive_parameter_bounds_still_checks_the_other_fields() {
    let equal = "fn same<T: { next: T }, U: { next: U }>(x: T, y: U) { x == y }\n1";
    assert_eq!(value(equal), "1");
    let different =
        "fn same<T: { next: T; tag: String }, U: { next: U; tag: Int }>(x: T, y: U) { x == y }\n1";
    let message = failure(different);
    assert!(message.contains("cannot compare `T` with `U`"), "{message}");
}

#[test]
fn self_bounds_through_a_blanket_impl_keep_the_parameter_and_stop_unfolding() {
    let source = "type Source<Item> = trait { fn identity(): Item }
                  impl<X> Source<X> for X { fn identity(): X { this } }";
    for declaration in [
        "fn f<T: Source<T>>(x: T): T { x.identity() }",
        "fn f<T: Source<T>>(x: Source<T>): T { x }",
        "fn f<T: Source<T>>(x: T) { x == 1 }",
        "fn f<T: Source<T>>(x: T) { match x { Int => 1; else => 2 } }",
        "fn f<T: Source<T>>(x: T) { [x].first() }",
        "fn f<T: Source<T>>(x: T) { if x is Int { x + 1 } else { 0 } }",
        "fn f<T: Source<U>, U: Source<V>, V: Int>(x: T): Int { x }",
        "fn f<T: Source<U>, U: Source<T>>(x: T) { x == 1 }",
        "type Id<A> = A\nfn f<T: Source<Id<T>>>(x: T) { x == 1 }",
        "type Bound<T> = Source<T>\nfn f<T: Bound<T>>(x: T) { x == 1 }",
        "fn f<T: Source<T | Int>>(x: T) { x == 1 }",
    ] {
        assert_eq!(value(&format!("{source}\n{declaration}\n1")), "1");
    }
    for declaration in [
        "fn f<T: Source<T>>(x: T) { x + 1 }",
        "fn f<T: Source<T>>(x: T) { x.value }",
        "fn f<T: Source<T>>(x: T): Int { x }",
    ] {
        assert!(failure(&format!("{source}\n{declaration}\n1")).contains("error:"));
    }
    for receiver in ["Id<X>", "X | String"] {
        let source = format!(
            "type Id<A> = A\ntype Source<Item> = trait {{ fn identity(): Item }}
             impl<X> Source<X> for {receiver} {{ fn identity(): X {{ abort \"unused\" }} }}
             fn inspect<T: Source<T>>(x: T) {{ x == 1 }}\n1"
        );
        assert_eq!(value(&source), "1");
    }
    let bounded = source.replace("impl<X>", "impl<X: Int>");
    assert_eq!(
        value(&format!(
            "{bounded}\nfn f<T: Source<T>>(x: T): Int {{ x + 1 }}\n1"
        )),
        "1"
    );
    let indirect = "type Id<T> = trait { fn id(): T }
                    impl<X> Id<X> for X { fn id(): X { this } }
                    type Source<T> = trait { fn identity(): T }
                    impl<X> Source<X> for Id<X> { fn identity(): X { this.id() } }
                    fn read<T: Source<T>>(x: T) { x == 1 }
                    1";
    assert_eq!(value(indirect), "1");
    assert_eq!(
        value(&format!(
            "{source}\nfn f<T>(x: Source<T>): T {{ x }}\nf<Int>(1)"
        )),
        "1"
    );
}

#[test]
fn indirect_blanket_bounds_see_the_applied_receiver() {
    for receiver in [
        "Alias<Id<X>>",
        "Alias<String> | Alias<Id<X>>",
        "Box<Id<X>>",
        "Many<Id<X>>",
        "Choice<Int, Id<X>>",
    ] {
        let source = format!(
            "type Alias<T> = T
type Box<T> = distinct T
type Many<T> = T | {{ next: Many<T> }}
type Choice<A, B> = A | B
type Id<T> = trait {{ fn id(): T }}
impl<X> Id<X> for X {{ fn id(): X {{ this }} }}
type Source<T> = trait {{ fn identity(): T }}
impl<X> Source<X> for {receiver} {{ fn identity(): X {{ abort \"unused\" }} }}
fn read<T: Source<T>>(x: T) {{ x == 1 }}
1"
        );
        assert_eq!(value(&source), "1");
    }
    let source = "type Alias<T> = T
type Id<T> = trait { fn id(): T }
impl<X> Id<X> for X { fn id(): X { this } }
type Source<T> = trait { fn identity(): T }
impl<X> Source<X> for Alias<Id<X>> { fn identity(): X { this.id() } }
fn read<T: Source<U>, U: Int>(x: T): Int { x }
1";
    assert_eq!(value(source), "1");
    let guarded = source
        .replace("Id<X>>", "Id<List<X>>>")
        .replace("this.id()", "abort \"unused\"")
        .replace(
            "T: Source<U>, U: Int>(x: T): Int { x }",
            "T: Source<T>>(x: T) { x == 1 }",
        );
    let error = failure(&guarded);
    assert!(error.contains("cannot compare `T` with `Int`"), "{error}");
}

#[test]
fn checking_a_generic_argument_follows_guarded_bounds_once() {
    for shape in ["List<$>", "{ next: $? }", "Type<$>", "{ [1]: $ }"] {
        let (bound, other) = (shape.replace('$', "T"), shape.replace('$', "U"));
        let text = format!("type A<T: {bound}> = {{ value: T }}\ntype B<U: {other}> = A<U>\n1");
        assert_eq!(value(&text), "1", "{text}");
    }
    let invalid = "type A<T: List<T>> = { value: T }\ntype B<U: { next: U }> = A<U>\n1";
    let message = failure(invalid);
    assert!(message.contains("List<U>"), "{message}");

    // Seeing the recursive parameter first must not hide a later
    // trait whose implementations have yet to be declared.
    let types = "type Score = trait { fn score(): Int }
                 type A<T: { next: T?; item: Score }> = { value: T }
                 type B<U: { next: U?; item: Int }> = A<U>";
    assert_eq!(
        value(&format!(
            "{types}\nimpl Score for Int {{ fn score(): Int {{ this }} }}\n1"
        )),
        "1"
    );
    assert!(failure(&format!("{types}\n1")).contains("Score"));
}

#[test]
fn structures_can_guard_a_recursive_parameter_bound() {
    values(&[
        ("fn first<T: List<T>>(items: T) { items[0] }\n1", "1"),
        ("fn next<T: { next: T? }>(item: T) { item.next }\n1", "1"),
        (
            "type Node<T> = { next: Node<T>?; value: T }\nfn read<T: Node<T>>(item: T) { item.value }\n1",
            "1",
        ),
    ]);
}

#[test]
fn comparing_generic_aliases_keeps_the_arguments_on_both_sides() {
    let types = "type Box<T> = { value: T }
type Pair<T, U> = { a: Box<T>; b: Box<U> }
";
    for (function, reason) in [
        (
            "fn convert(x: Pair<Int, Int>): Pair<Float, String> { x }",
            "the result is declared as",
        ),
        (
            "fn same(x: Pair<Int, Int>, y: Pair<Float, String>) { x == y }",
            "cannot compare",
        ),
        (
            "fn same(x: Pair<Int, String>, y: Pair<Float, Float>) { x == y }",
            "cannot compare",
        ),
    ] {
        let message = failure(&format!("{types}{function}\n1"));
        assert!(message.contains(reason), "{message}");
    }
    assert_eq!(
        value(&format!(
            "{types}fn same(x: Pair<Int, Int>, y: Pair<Float, Float>) {{ x == y }}\n1"
        )),
        "1"
    );
}

#[test]
fn types_fit_without_variance_annotations() {
    values(&[
        (
            "fn size(xs: List<Int | Bool>): Int { let mut n = 0\nfor _x in xs { n += 1 }\nn }\nlet xs: List<Int> = [1, 2]\nsize(xs)",
            "2",
        ),
        (
            "type Box<T> = { v: T }\nfn get(b: Box<Int | Bool>) { b.v }\nlet b: Box<Int> = { v = 3 }\nget(b)",
            "3",
        ),
    ]);
}

const SHAPES: &str = "type Version = distinct String\ntype Rectangle = distinct { width: Int; height: Int }\ntype Port = distinct Int\n";

#[test]
fn distinct_types_are_their_own() {
    let cases: Vec<(&str, &str)> = vec![
        // The debug form shows the type, as the value is made.
        (
            "[Version{ \"1.3\" }, Rectangle{ width = 3; height = 4 }]",
            "[Version{ \"1.3\" }, Rectangle{ width = 3; height = 4 }]",
        ),
        // An alias's value is the plain value.
        (
            "type Size = { width: Int }\nSize{ width = 1 }",
            "{ width = 1 }",
        ),
        // A distinct value fits where its payload's type does, and is its
        // payload to operations.
        (
            "fn twice(s: String) { s + s }\ntwice(Version{ \"1\" })",
            "\"11\"",
        ),
        (
            "let p = Port{ 8080 }\n[p + 1, p > Port{ 80 }, \"port {p}\"]",
            "[8081, true, \"port 8080\"]",
        ),
        (
            "let r = Rectangle{ width = 3; height = 4 }\nr.width * r.height",
            "12",
        ),
        (
            "let v = Version{ \"1.3\" }\n[v < Version{ \"2.0\" }, v == Version{ \"1.3\" }, v != Version{ \"1.4\" }]",
            "[true, true, true]",
        ),
        // `is` tells them apart from plain values.
        (
            "fn describe(x: Version | String) { if x is Version { \"version {x}\" } else { \"string {x}\" } }\n[describe(Version{ \"1\" }), describe(\"1\")]",
            "[\"version 1\", \"string 1\"]",
        ),
        (
            "let x: Any = Version{ \"1\" }\n[x is String, x is Version, x is \"1\"]",
            "[true, true, false]",
        ),
        (
            "let xs: List<Version | String> = [Version{ \"a\" }, \"b\"]\nfor x in xs { match x { Version => 1; String => 2 } }",
            "[1, 2]",
        ),
        // A value given a type it fits loses its mark with the fields it
        // loses, and a spread gives the plain fields.
        (
            "let o: { width: Int } = Rectangle{ width = 3; height = 4 }\no",
            "{ width = 3 }",
        ),
        (
            "let r = Rectangle{ width = 3; height = 4 }\n{ ...r; depth = 1 }",
            "{ width = 3; height = 4; depth = 1 }",
        ),
        // A distinct type of a distinct type carries both marks.
        (
            "type Stable = distinct Version\nlet s = Stable{ Version{ \"2\" } }\n[s, s is Version, s is Stable]",
            "[Stable{ Version{ \"2\" } }, true, true]",
        ),
        // A generic returns the value with its mark.
        ("fn id<T>(x: T): T { x }\nid(Port{ 1 })", "Port{ 1 }"),
        // A value given its payload's type becomes a plain value of it, as
        // an object given a type with fewer fields loses the others. A
        // trait or a type parameter keeps it as it is.
        (
            "fn plain(s: String): Bool { s is Version }\nplain(Version{ \"1\" })",
            "false",
        ),
        ("let s: String = Version{ \"1\" }\ns", "\"1\""),
        ("fn text(): String { Version{ \"1\" } }\ntext()", "\"1\""),
        (
            "type Shown = trait { fn shown(): String }\nimpl Shown for Version { fn shown(): String { \"a version\" } }\nfn show(x: Shown): String { x.shown() }\nshow(Version{ \"1\" })",
            "\"a version\"",
        ),
        ("let ports: List<Int> = [Port{ 1 }, 2]\nports", "[1, 2]"),
        (
            "type Names = distinct List<String>\nfor name in (Names{ [\"a\", \"b\"] }) { name + \"!\" }",
            "[\"a!\", \"b!\"]",
        ),
    ];
    for (text, expected) in cases {
        let text = format!("{SHAPES}{text}");
        assert_eq!(value(&text), expected, "`{text}`");
    }
}

#[test]
fn keys_can_be_any_value_that_can_be_compared() {
    values(&[
        // A key that is not a name is written in brackets, and `1` and
        // `"1"` are different keys.
        (
            "let ports = { [80] = \"http\"; [\"80\"] = \"text\"; [true] = \"yes\"; [none] = 0 }\n[ports[80], ports[\"80\"], ports[true], ports[none]]",
            "[\"http\", \"text\", \"yes\", 0]",
        ),
        (
            "{ [80] = \"http\"; `two words` = 1; [[1, 2]] = \"pair\" }",
            "{ [80] = \"http\"; `two words` = 1; [[1, 2]] = \"pair\" }",
        ),
        // `$` computes a name from a string, where a field is declared and
        // where it is read.
        (
            "let name = \"jobs\"\nlet o = { $name = 4 }\n[o, o.$name, o[name]]",
            "[{ jobs = 4 }, 4, 4]",
        ),
        // A key known only while the program runs gives an optional value.
        (
            "let o = { a = 1; b = \"x\" }\nlet k: String = \"b\"\n[o[k], o.$k]",
            "[\"x\", \"x\"]",
        ),
        (
            "let o = { a = 1 }\nlet k: String = \"z\"\ntry o[k] catch 7",
            "7",
        ),
        // A float that is an integer is that integer's key.
        (
            "let o = { [1] = \"one\" }\nlet k: Float = 1.0\no[k]",
            "\"one\"",
        ),
        // `in` and a loop with two names take any key.
        (
            "let o = { [1] = \"a\"; b = 2 }\n[1 in o, \"1\" in o, \"b\" in o]",
            "[true, false, true]",
        ),
        (
            "for key, value in ({ [1] = \"a\"; b = 2 }) { [key, value] }",
            "[[1, \"a\"], [\"b\", 2]]",
        ),
    ]);
}

#[test]
fn computed_names_are_shown_as_names_are() {
    // The runtime shows a name it computes without the lexer, so it keeps
    // its own list of keywords, which must be the lexer's.
    for name in [
        "zlib",
        "zlib-ng",
        "c++",
        "_x",
        "3d",
        "a b",
        "rust-1.83",
        "true",
        "false",
        "and",
        "or",
        "not",
        "let",
        "mut",
        "if",
        "else",
        "for",
        "in",
        "while",
        "match",
        "break",
        "continue",
        "is",
        "none",
        "fn",
        "return",
        "this",
        "typeof",
        "type",
        "enum",
    ] {
        assert_eq!(
            &*gcsl2_runtime::written_name(name),
            gcsl2_syntax::name::display(name),
            "`{name}`"
        );
    }
}

#[test]
fn catch_alls_give_types_to_other_fields() {
    values(&[
        // A type for other fields keeps them when a value is given it, and
        // reading one with a dot gives an optional value. Reading one that
        // is not there through a key throws.
        (
            "let s: { best: Int; [String]: Int } = { best = 1; other = 2 }\n[s, s.best, s.other, try s[\"missing\"] catch none]",
            "[{ best = 1; other = 2 }, 1, 2, none]",
        ),
        // Keys of a union of literals are exactly those keys.
        (
            "let flags: { [\"debug\" | \"release\"]: List<String> } = { debug = [\"-g\"]; release = [\"-O2\"] }\nflags.release",
            "[\"-O2\"]",
        ),
        // A map grown in a loop.
        (
            "let mut squares: { [Int]: Int } = {}\nfor i in 1..4 { squares := { ...squares; [i] = i * i } }\n[squares, squares[3], try squares[9] catch none]",
            "[{ [1] = 1; [2] = 4; [3] = 9 }, 9, none]",
        ),
        // A read through a computed key finds only the fields the type
        // knows: a value narrowed from `Any` can have others.
        (
            "let x: Any = { a = 1; secret = \"s\" }\nlet k: String = \"secret\"\nif (x is { a: Int }) { [try x[k] catch none, x[\"a\"]] } else { [] }",
            "[none, 1]",
        ),
        // A type for other fields describes what an object's keys can be.
        (
            "fn count(o: { [Any]: Any }): Int { let mut n = 0\nfor _k, _v in o { n += 1 }\nn }\ncount({ a = 1; [2] = 2 })",
            "2",
        ),
    ]);
}

#[test]
fn objects_compare_by_their_keys_and_values() {
    values(&[
        (
            "[{} == {}, { a = 1; b = 2 } == { b = 2; a = 1 }, { a = 1 } == { a = 2 }, { a = 1 } == { b = 1 }]",
            "[true, true, false, false]",
        ),
        ("[{ a = 1 }] == [{ a = 1 }]", "true"),
        ("{ [1] = \"a\" } == { [1.0] = \"a\" }", "true"),
        (
            "let o = { a = { b = [1] } }\no == { a = { b = [1] } }",
            "true",
        ),
    ]);
}

const TOOLCHAINS: &str = "type Toolchain = enum { [String]: Int | Bool }\ntype Toolchain::C = { root: Int; cc: Bool }\ntype Toolchain::Rust = { root: Int }\n";

#[test]
fn enums_are_open_families_of_distinct_types() {
    let cases: Vec<(&str, &str)> = vec![
        // A member is made like a distinct type's value, and is its payload.
        (
            "Toolchain::C{ root = 1; cc = true }",
            "Toolchain::C{ root = 1; cc = true }",
        ),
        (
            "let c = Toolchain::C{ root = 1; cc = true }\nc.root + 1",
            "2",
        ),
        // The enum's name means any member.
        (
            "fn describe(t: Toolchain): String { match t { Toolchain::C => \"c at {t.root}\"; Toolchain::Rust => \"rust\"; else => \"other\" } }\n[describe(Toolchain::C{ root = 1; cc = true }), describe(Toolchain::Rust{ root = 2 })]",
            "[\"c at 1\", \"rust\"]",
        ),
        (
            "let all: List<Toolchain> = [Toolchain::C{ root = 1; cc = true }, Toolchain::Rust{ root = 2 }]\nfor t in all { [t is Toolchain, t is Toolchain::C] }",
            "[[true, true], [true, false]]",
        ),
        // A value whose type is a union of members needs no `else`.
        (
            "let t: Toolchain::C | Toolchain::Rust = Toolchain::Rust{ root = 2 }\nmatch t { Toolchain::C => 1; Toolchain::Rust => 2 }",
            "2",
        ),
        // Any code that can see the enum can add a member.
        (
            "let local = { type Toolchain::Zig = { root: Int }\nToolchain::Zig{ root = 3 } }\nlocal",
            "Toolchain::Zig{ root = 3 }",
        ),
        // Equal payloads of different members are not equal values.
        (
            "Toolchain::Rust{ root = 1 } == Toolchain::Rust{ root = 1 }",
            "true",
        ),
        (
            "let a: Toolchain = Toolchain::Rust{ root = 1 }\nlet b: Toolchain = Toolchain::C{ root = 1; cc = true }\na == b",
            "false",
        ),
    ];
    for (text, expected) in cases {
        let text = format!("{TOOLCHAINS}{text}");
        assert_eq!(value(&text), expected, "`{text}`");
    }
    // An enum without a bound takes any member.
    values(&[(
        "type Any2 = enum\ntype Any2::N = Int\nAny2::N{ 3 }",
        "Any2::N{ 3 }",
    )]);
}

const PROBLEMS: &str = "type Problem = enum implicit { reason: String }
fn check(port: Int?, name: String) {
    if port == none { Problem::NoPort{ reason = \"unset\" } }
    else if name == \"\" { Problem::NoName{ reason = \"empty\" } }
    else if port == 0 { Problem::NoPort{ reason = \"zero\" } }
    else { none }
}
";

#[test]
fn implicit_enums_create_members_by_making_them() {
    let cases: Vec<(&str, &str)> = vec![
        (
            "check(none, \"a\")",
            "Problem::NoPort{ reason = \"unset\" }",
        ),
        // A member is named in a `match` on a value whose type holds it,
        // and its fields keep their literal types, joined where two of one
        // name meet.
        (
            "fn explain(p: Int?, n: String): String {
    let result = check(p, n)
    match result {
        Problem::NoPort => \"no port: {result.reason}\"
        Problem::NoName => \"no name\"
        None => \"fine\"
    }
}
[explain(none, \"a\"), explain(0, \"a\"), explain(1, \"\"), explain(1, \"x\")]",
            "[\"no port: unset\", \"no port: zero\", \"no name\", \"fine\"]",
        ),
        // And after `is`.
        (
            "let r = check(0, \"a\")\n[r is Problem::NoPort, r is Problem::NoName, r is Problem]",
            "[true, false, true]",
        ),
        (
            "let r = check(0, \"a\")\nif r is Problem::NoPort { match r.reason { \"unset\" => 1; \"zero\" => 2 } } else { 0 }",
            "2",
        ),
        // Two of one name are equal when their fields are.
        (
            "Problem::A{ reason = \"x\" } == Problem::A{ reason = \"x\" }",
            "true",
        ),
        (
            "let a = Problem::A{ reason = \"x\" }\nlet b = Problem::A{ reason = \"y\" }\na == b",
            "false",
        ),
    ];
    for (text, expected) in cases {
        let text = format!("{PROBLEMS}{text}");
        assert_eq!(value(&text), expected, "`{text}`");
    }
    // A declared member takes precedence.
    values(&[(
        "type Problem = enum implicit\ntype Problem::Code = { code: Int }\nlet p = Problem::Code{ code = 3 }\nlet c: Problem::Code = p\nc.code",
        "3",
    )]);
}

/// Each top-level definition is checked alone, its code in a fragment of
/// its own with its own tables of types and conversions, which a program
/// that runs it renumbers into its own: a type is still one type wherever
/// it is made.
#[test]
fn types_as_values_are_one_type_across_definitions() {
    values(&[
        // Made in two definitions and in the program.
        (
            "type Version = distinct String\nfn the(): Type { Version }\nfn also(): Type { Version }\nlet t = the()\nlet a = also()\n[t == a, t == Version, Version{ \"1\" } is t, \"1\" is a]",
            "[true, true, true, false]",
        ),
        // Made in one definition and tested in another.
        (
            "type Toolchain = enum\ntype Toolchain::C = { root: Int }\ntype Toolchain::Rust = { root: Int }\nfn kind(): Type<Toolchain> { Toolchain::C }\nfn is_kind(x: Any): Bool { let k = kind()\nx is k }\n[is_kind(Toolchain::C{ root = 1 }), is_kind(Toolchain::Rust{ root = 1 }), kind() == Toolchain::C, kind() == Toolchain::Rust]",
            "[true, false, true, false]",
        ),
        // A type that refers to itself, made in a definition and tested in
        // another.
        (
            "type Node = { next: Node? }\nfn node(): Type { Node }\nfn holds(x: Any): Bool { let t = node()\nx is t }\n[holds({ next = { next = none } }), holds({ next = 1 })]",
            "[true, false]",
        ),
        // Declared in a definition's body, made by each call.
        (
            "fn make(): Type { type Local = distinct Int\nLocal }\nfn same(): Bool { make() == make() }\n[same(), make() == Int]",
            "[true, false]",
        ),
        // The conversion of a type that refers to itself, made in two
        // definitions: each integer where a float is expected becomes one.
        (
            "type Tree = { value: Float; children: List<Tree> }\nfn leaf(): Tree { { value = 2; children = [] } }\nfn tree(): Tree { { value = 1; children = [leaf(), { value = 3; children = [] }] } }\nlet t = tree()\n[t.value, t.children[0].value, t.children[1].value]",
            "[1.0, 2.0, 3.0]",
        ),
    ]);
}

#[test]
fn typeof_operands_are_checked_without_running_their_steps() {
    let fail = "fn fail() -> Int { throw \"oops\" }\n";
    values(&[
        (&format!("{fail}let x: typeof fail() = 1\nx"), "1"),
        (&format!("{fail}type T = typeof fail()\nT == Int"), "true"),
        (
            &format!("{fail}fn read() {{ let x: typeof fail() = 1; x }}\nread()"),
            "1",
        ),
        (
            &format!("{fail}fn read() {{ typeof fail() }}\nread()"),
            "Int",
        ),
        (
            &format!("{fail}fn read(): Int throws Never {{ let x: typeof fail() = 1; x }}\nread()"),
            "1",
        ),
    ]);
}

#[test]
fn typeof_in_a_declaration_does_not_keep_a_body_from_another_fragment() {
    values(&[
        ("fn f(): Int { 1 }\ntype T = typeof f()\nT == Int", "true"),
        (
            "fn f(): Int { 1 }\ntype T = typeof f\nlet g: T = f\ng()",
            "1",
        ),
        (
            "fn f() { g() }\nfn g() { 2 }\ntype T = typeof f()\nlet x: T = g()\nx",
            "2",
        ),
    ]);
}

#[test]
fn typeof_declaration_results_keep_their_types_after_checking() {
    values(&[
        (
            "type Read = typeof Later\ntype Later = Int\n[Later == Int, Read == typeof Int]",
            "[true, true]",
        ),
        (
            "fn f() { type Read = typeof Later; type Later = Int; [Later == Int, Read == typeof Int] }\nf()",
            "[true, true]",
        ),
        (
            "fn f() { type Read = typeof Later; type Later = { next: Later? }; [Later == Any, Read == typeof Later] }\nf()",
            "[false, true]",
        ),
        (
            "fn pair() { { left = 1; right = \"x\" } }\ntype P = typeof pair()\nlet p: P = pair()\n[P == type { left: 1; right: \"x\" }, p.left]",
            "[true, 1]",
        ),
        (
            "fn make(n: Int) { (x: Int) => x + n }\ntype Adder = typeof make(1)\nlet plus: Adder = make(2)\nplus(3)",
            "5",
        ),
        (
            "type Node = { next: Node? }\nfn end(): Node { { next = none } }\ntype N = typeof end()\nlet x: N = end()\n[N == Node, x.next]",
            "[true, none]",
        ),
        (
            "type Node<T> = { value: T; next: Node<T>? }\nfn end(): Node<Int> { { value = 1; next = none } }\ntype N = typeof end()\nlet x: N = end()\n[N == Node<Int>, x.value]",
            "[true, 1]",
        ),
        (
            "fn keep<T>(x: T): T { x }\ntype X = typeof keep(3)\nlet x: X = keep(3)\n[X == type 3, x]",
            "[true, 3]",
        ),
        (
            "fn make() { type Key = distinct Int; Key{ 1 } }\ntype K = typeof make()\nlet x: K = make()\n[x is K, K == Int]",
            "[true, false]",
        ),
        (
            "type Read = typeof ((n: Int) => n)\nlet read: Read = (n: Int) => n\nread(7)",
            "7",
        ),
        (
            "number = 7\ntype N = typeof number\nlet n: N = number\ncheck = N == type 7\ncopy = n",
            "{ number = 7; N = N; check = true; copy = 7 }",
        ),
    ]);
}

#[test]
fn typeof_does_not_change_bindings_outside_its_operand() {
    assert_eq!(
        value("let mut n = 1\nlet old = n\nlet t = typeof { n := 2; n }\n[old, n, t]"),
        "[1, 1, 2]"
    );
}

#[test]
fn typeof_does_not_propagate_the_operands_throws() {
    values(&[(
        "import \"inspect\"\ntype Error::Oops = {}\nfn fail() -> Int { throw Error::Oops{} }\nfn value() { typeof fail() }\nfn annotated(): Int { let n: typeof fail() = 1; n }\n[inspect.throws(value), inspect.throws(annotated), value(), annotated()]",
        "[Never, Never, Int, 1]",
    )]);
}

#[test]
fn typeof_of_an_extern_keeps_the_real_operations_and_their_types() {
    use gcsl2::{
        Answer, Bindings, Int, Load, MemoryHost, OperationCall, Options, Program, Sequential, Stop,
        Value, View, Want,
    };
    use std::sync::Arc;

    let mut bindings = Bindings::nothing();
    for (name, n) in [("app:read", 40), ("app:other", 2)] {
        bindings.operation(name, move |_: &OperationCall<'_>| {
            Answer::Value(Value::Int(Int::from(n)))
        });
    }
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("app"),
            jobs: &Sequential,
            bindings,
        },
        "input.gcsls",
        "type Number = Int
extern fn read() -> Number
extern fn other() -> Int
type N = typeof read()
let x: N = other()
x + read()",
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.unwrap();
    let Stop::Finished(Ok(result)) = program.request(Want::Complete(program.root())).run() else {
        panic!("both operations must be linked and answered");
    };
    assert!(matches!(result.view(), Some(View::Int(n)) if n.to_i64() == Some(42)));
}

#[test]
fn typeof_of_a_lambda_checked_at_each_call_cannot_escape_as_an_alias_value() {
    for text in [
        "type T = typeof (x => x)\nlet t: Type = T\n42 is t",
        "type T = typeof (x => x)\ntype U = T\nU == Any",
        "type T = typeof (x => x)\ntype U = List<T>\nU == Any",
        "type T = typeof ({ id = x => x })\nT == Any",
        "fn f() { type Read = typeof Later; type Later = typeof (x => x); Later == Any }\nf()",
        "fn f() { type B = A; type Read = typeof B; type A = typeof (x => x); B == Any }\nf()",
        "let id = n => n\nfn f() { type T = typeof id; T == Any }\nf()",
    ] {
        let shown = failure(text);
        assert!(shown.contains("cannot be a value"), "{text}: {shown}");
    }
    // No type value is needed for a local annotation.
    assert_eq!(
        value("let id = n => n\nlet copy: typeof id = id\ncopy(2)"),
        "2"
    );
}

#[test]
fn typeof_checks_an_invalid_operand_and_leaves_type_diagnostics_intact() {
    for (source, message) in [
        ("type T = typeof missing\nT", "missing"),
        // This declaration trial reads a private binding that is not
        // available yet. Its unused-name suppression must stay local.
        (
            "let x = 7\nfn f() { x }\ntype T = typeof f()\nT",
            "`x` is not defined",
        ),
        (
            "type A = A\nfn bad(): A { 1 }\ntype T = typeof bad()\nT",
            "defined as itself",
        ),
        (
            "type A<T> = { next: A<List<T>>? }\nfn bad(): A<Int> { { next = none } }\ntype T = typeof bad()\nT",
            "must use the same arguments",
        ),
    ] {
        let shown = failure(source);
        assert!(shown.contains(message), "{source}: {shown}");
    }
}

#[test]
fn typeof_of_an_imported_value_keeps_the_alias_resolved() {
    use gcsl2::{MemoryHost, Options, run_file};
    use std::sync::Arc;
    let files = MemoryHost::new()
        .with_file("/proj/mod.gcsl", "")
        .with_file("/proj/data/a.gcsl", "number = 7")
        .with_file(
            "/proj/main.gcsl",
            "import data\ntype N = typeof data.number\nlet n: N = data.number\n[N == type 7, n]",
        );
    let mut sources = SourceMap::new();
    let result = run_file(
        &mut sources,
        Arc::new(files),
        &Options::new(),
        "/proj/main.gcsl".as_ref(),
    )
    .unwrap();
    assert!(
        result.diagnostics.is_empty(),
        "{}",
        render(&result.diagnostics, &sources, Color::Never)
    );
    assert_eq!(result.value.unwrap().to_string(), "[true, 7]");
}

#[test]
fn types_are_values() {
    values(&[
        // A type's debug form is the type as written.
        (
            "type Version = distinct String\ntype Toolchain = enum\ntype Toolchain::C = { root: Int }\nlet s: { width: Int } = { width = 1 }\n[Int, List<Int>, Version, Toolchain::C, Int | String, type { width: Int }, type [Int, Int], typeof s, Type, Type<Int>]",
            "[Int, List<Int>, Version, Toolchain::C, Int | String, { width: Int }, [Int, Int], { width: Int }, Type, Type<Int>]",
        ),
        // `==` compares types by their values: an alias equals what it
        // names, and a distinct type does not.
        (
            "type Size = { width: Int }\ntype Version = distinct String\n[Size == type { width: Int }, Version == String, Int | String == String | Int, Int == type 1 | Int, type 1 | 2 == Int]",
            "[true, false, true, true, false]",
        ),
        // A type held in a variable can be tested against.
        (
            "type Version = distinct String\nfn holds(x: Any, t: Type): Bool { x is t }\n[holds(1, Int), holds(\"a\", Int), holds(Version{ \"1\" }, Version), holds(\"1\", Version), holds([1, 2], List<Int>), holds([1, \"x\"], List<Int>)]",
            "[true, false, true, false, true, false]",
        ),
        // And narrows to the types it can be.
        (
            "fn twice(x: Any, t: Type<Int>): Int { if x is t { x * 2 } else { 0 } }\n[twice(4, Int), twice(\"a\", Int), twice(4, type 4)]",
            "[8, 0, 8]",
        ),
        // A value of `Type<X>` is any type that fits inside `X`.
        (
            "type Toolchain = enum\ntype Toolchain::C = { root: Int }\ntype Toolchain::Rust = { root: Int }\nfn name(kind: Type<Toolchain>): String { if kind == Toolchain::C { \"c\" } else { \"other\" } }\n[name(Toolchain::C), name(Toolchain::Rust)]",
            "[\"c\", \"other\"]",
        ),
        // A type parameter can take a type from a type given as a value.
        (
            "type Toolchain = enum\ntype Toolchain::C = { root: Int }\nfn pick<T: Toolchain>(_kind: Type<T>, items: List<Toolchain>): List<Toolchain> { items }\npick(Toolchain::C, [Toolchain::C{ root = 1 }])",
            "[Toolchain::C{ root = 1 }]",
        ),
        // `typeof` in a type.
        (
            "let config = { jobs = 4 }\nlet copy: typeof config = { jobs = 4; extra = 1 }\ncopy",
            "{ jobs = 4 }",
        ),
        // A binding of one type known before the program runs names it,
        // which uses the binding's value.
        ("let T = Int\nlet x: T = 3\nx", "3"),
        (
            "let mut t = Int\nlet x: Any = 1\nlet first = x is t\nt := String\n[first, x is t]",
            "[true, false]",
        ),
    ]);
}

#[test]
fn typeof_preserves_sharing_in_inferred_runtime_records() {
    use gcsl2::{RtType, Value};
    use std::fmt::Write;
    use std::sync::Arc;

    let mut text = String::from("let item0 = { key = 1 }\n");
    for i in 0..12 {
        writeln!(
            text,
            "let item{} = {{ left = item{i}; right = item{i} }}",
            i + 1
        )
        .unwrap();
    }
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "shared", &format!("{text}typeof item12"));
    assert!(outcome.diagnostics.is_empty());
    let Some(Value::Type(ty)) = outcome.value else {
        panic!("expected a type")
    };
    let RtType::Object(object) = ty.as_ref() else {
        panic!("expected a record")
    };
    let [(_, _, RtType::Object(left)), (_, _, RtType::Object(right))] = object.fields.as_slice()
    else {
        panic!("expected two record fields")
    };
    assert!(Arc::ptr_eq(left, right));
    text.push_str("[typeof item12 == typeof item12, typeof item12 == typeof item11]");
    assert_eq!(value(&text), "[true, false]");
}

#[test]
fn types_that_refer_to_themselves_are_compared_as_values() {
    values(&[
        (
            "type Node = { next: Node? }\nlet n = Node\nn == Node",
            "true",
        ),
        // An alias equals what it names, and a distinct type does not.
        (
            "type Node = { next: Node? }\ntype Other = { next: Other? }\ntype Wider = { next: Wider?; extra: Int }\n[Node == type { next: Node? }, Node == Other, Node == Wider, Wider is Type<Node>, Node is Type<Wider>]",
            "[true, true, false, true, false]",
        ),
        (
            "type Node = distinct { next: Node? }\n[Node == Node, Node == type { next: Node? }]",
            "[true, false]",
        ),
        (
            "type A = { b: B? }\ntype B = { a: A? }\n[A == A, A == type { b: B? }, A == B]",
            "[true, true, false]",
        ),
        (
            "type Tree<T> = { value: T; children: List<Tree<T>> }\n[Tree<Int> == Tree<Int>, Tree<Int> == Tree<String>]",
            "[true, false]",
        ),
        // Inside other values, and as the type of a value.
        (
            "type Node = { next: Node? }\nlet n: Node = { next = none }\n[[Node] == [Node], { a = Node } == { a = Node }, typeof n == Node]",
            "[true, true, true]",
        ),
        // A comparison that failed is not taken to hold afterwards.
        (
            "type A = { x: Int }\ntype B = { x: String }\nlet t: Type = type { p: A; q: String }\n[t is Type<{ p: B; q: Int } | { p: B }>, t is Type<{ p: B; q: Int } | { p: A }>]",
            "[false, true]",
        ),
    ]);
}

#[test]
fn dynamic_guards_cannot_decide_nested_callables_by_parameter_type() {
    for text in [
        r#"type Row = { callback: (Int): Int }
fn bad(_n: String): String { "oops" }
fn check(x: Any, t: Type<Row>) { if x is t { x.callback(1) + 1 } else { 0 } }
check({callback = bad}, Row)"#,
        r#"type Items = List<(Int): Int>
fn bad(_n: String): String { "oops" }
fn check(x: Any, t: Type<Items>) { if x is t { x[0](1) + 1 } else { 0 } }
check([bad], Items)"#,
        r#"type Row = { cb: (Int): Int; ty: Type }
fn bad(_n: String): String { "oops" }
let x: Any = {cb = bad; ty = String}
if x is Row { x.cb(1) + 1 } else { 0 }"#,
        r#"type Row = { cb: (Int): Int; child: Row? }
fn bad(_n: String): String { "oops" }
let x: Any = {cb = bad; child = none}
if x is Row { x.cb(1) + 1 } else { 0 }"#,
        r#"type F = (Int): Int
type Mark = distinct (String): String
fn bad(_n: String): String { "oops" }
fn check(x: Mark, t: Type<F>) { x is t }
check(Mark{bad}, F)"#,
        r#"type Row = { cb: (Int): Int }
fn bad(_n: String): String { "oops" }
let x: Any = {cb = bad}
let t: Type<Row> = Row
if x is t { x.cb(1) + 1 } else { 0 }"#,
        r#"type Box<T> = distinct { value: T }
type Call = Box<(Int): Int>
fn bad(_n: String): String { "oops" }
fn cast(x:Any,t:Type<Call>){ if x is t { x.value(1) + 1 } else { 0 } }
cast(Box<(String): String>{ value = bad }, Call)"#,
        r#"type Row = { [String]: (Int): Int }
fn bad(_n: String): String { "oops" }
fn apply(x:Any,t:Type<Row>){ if x is t { x["cb"](1) + 1 } else { 0 } }
apply({cb = bad},Row)"#,
    ] {
        let message = failure(text);
        assert!(
            message.contains("cannot always be decided while the program runs"),
            "{text}\n{message}"
        );
    }
}

#[test]
fn open_type_tests_need_more_than_the_shape_of_a_callback() {
    values(&[
        (
            r#"type F = (Int): Int
fn bad(_n: String): String { "oops" }
fn good(n: Int): Int { n + 1 }
fn id<T>(n: T): T { n }
fn check<T>(x: Any, t: Type<T>) { x is t }
[check(bad, F), check(good, F), check(id<String>, F), check(good, type (String): Int), check(good, type (Int): String), check(id<Int>, type (Never): Any), check(F, Type<F>)]"#,
            "[false, true, false, false, false, true, true]",
        ),
        (
            r#"type F = (Int): Int
type Box<T> = distinct { value: T }
fn bad(_n: String): String { "oops" }
fn check<T>(x: Any, t: Type<T>) { x is t }
[check([bad], List<F>), check({cb = bad}, type {cb: F}), check([bad, 3], type [F, Int]), check(Box<(String): String>{ value = bad }, Box<F>), check({cb = bad}, type { [String]: F })]"#,
            "[false, false, false, false, false]",
        ),
        (
            r#"type F = (Int): Int
fn good(_n: Int): Int { abort "not called" }
fn check(x: Any, t: Type) { x is t }
[check(good, F), check(good, type (String): Int), check({cb = good; unused = abort "unused"}, type {cb: F})]"#,
            "[true, false, true]",
        ),
        // A concrete bound can prove a signature the body erases.
        (
            r#"type F = (Int): Int
fn id<T>(n: T): T { n }
fn check(x: List<F>, t: Type<List<F>>) { x is t }
check([id<Int>], List<F>)"#,
            "true",
        ),
        (
            r#"fn cast<T>(x: Any, t: Type<T>): T { if x is t { x } else { abort "no" } }
fn good(n: Int): Int { n + 1 }
let f = cast(good, type (Int): Int)
[f(1), cast(2, Int), cast([3], List<Int>)]"#,
            "[2, 2, [3]]",
        ),
    ]);
    let message = failure(
        r#"fn cast<T>(x: Any, t: Type<T>): T { if x is t { x } else { abort "wrong callback" } }
fn bad(_n: String): String { "oops" }
let f = cast(bad, type (Int): Int)
f(1) + 1"#,
    );
    assert!(message.contains("wrong callback"), "{message}");
}

#[test]
fn dynamic_guards_can_still_test_callable_shapes_and_type_values() {
    values(&[
        (
            r#"type F = (Int): Int
fn one(n: Int): Int { n }
fn check(x: List<F>, t: Type<List<F>>) { x is t }
check([one], List<F>)"#,
            "true",
        ),
        (
            r#"type Expected = { cb: (Int): Int }
fn two(a: Int, b: Int): Int { a + b }
fn check(x: { cb: (Int, Int): Int }, t: Type<Expected>) { x is t }
check({cb = two}, Expected)"#,
            "false",
        ),
        (
            r#"type Row = { cb: (Never): Any }
fn bad(_n: String): String { "ok" }
fn check(x: Any, t: Type<Row>) { x is t }
check({ cb = bad }, Row)"#,
            "true",
        ),
        (
            r#"type Fn = (Int): Int
fn check(x: Any, t: Type<Type<Fn>>) { x is t }
[check(Fn, Type<Fn>), check(type (String): Int, Type<Fn>)]"#,
            "[true, false]",
        ),
        (
            "type Row = { next: Row?; list: List<Int> }\nlet x: Any = {next = none; list = [1]}\nx is Row",
            "true",
        ),
    ]);
}

#[test]
fn static_guards_check_ambiguous_item_types_inside_records_and_tuples() {
    for source in [
        r#"type Row = { items: List<String> }
let row: Any = { items = [1] }
if row is Row { row.items[0] + "!" } else { "no" }"#,
        "type Row = { [1]: List<String> }\nlet x: Any = { [1] = [1] }\nmatch x { Row => true; else => false }",
        "type Pair = [Int, List<String>]\nlet x: Any = [1, [1]]\nx is Pair",
        "type Box = distinct { items: List<Int> }\ntype Row = { items: List<String> }\nBox{ items = [1] } is Row",
        "type Box = distinct List<Int>\nBox{ [1] } is List<String>",
        "let xs: [Int] = [1]\nif xs is List<String> { xs[0] + \"!\" } else { \"no\" }",
    ] {
        let message = failure(source);
        assert!(
            message.contains("cannot be told apart from other lists"),
            "{source}\n{message}"
        );
    }
    let message = failure(
        r#"type Row = { callback: (Int): Int }
fn bad(_n: String): String { "oops" }
let x: Any = { callback = bad }
if x is Row { x.callback(1) + 1 } else { 2 }"#,
    );
    assert!(
        message.contains("cannot be decided while the program runs"),
        "{message}"
    );
}

#[test]
fn shallow_guards_keep_decidable_alternatives_and_laziness() {
    values(&[
        (
            r#"type Target = { tag: "ok"; xs: List<Int> }
type Other = { tag: "other"; xs: List<String> }
fn check(x: Target | Other) { x is Target }
[check({ tag = "ok"; xs = [1] }), check({ tag = "other"; xs = ["x"] })]"#,
            "[true, false]",
        ),
        (
            "type A = [Int, List<String>]\ntype B = [Int, List<Int>, Int]\nfn check(x: A | B) { x is A }\ncheck([1, [2], 3])",
            "false",
        ),
        (
            "type A = { [1]: 0; xs: List<String> }\ntype B = { [1]: 1; xs: List<Int> }\nfn check(x: A | B) { x is A }\ncheck({ [1] = 1; xs = [2] })",
            "false",
        ),
        (
            "type A = { xs: List<Any> }\nlet x: Any = { xs = [abort \"late\"] }\nx is A",
            "true",
        ),
        (
            "type A = { xs: List<Int> }\nlet x: A = { xs = [abort \"late\"] }\nx is A",
            "true",
        ),
        (
            "type Mark = distinct { xs: List<Int> }\nlet x: Any = Mark{ xs = abort \"late\" }\nx is Mark",
            "true",
        ),
        (
            "type A = { xs: List<Int> }\nfn check(x: Any, t: Type) { x is t }\ncheck({ xs = [\"x\"] }, A)",
            "false",
        ),
    ]);
}

#[test]
fn type_tests_inspect_the_listed_keys_even_without_named_fields() {
    values(&[
        ("{} is { [1]: Int }", "false"),
        ("{ [1] = \"wrong\" } is { [1]: Int }", "false"),
        ("{ [1] = 7 } is { [1]: Int }", "true"),
        ("{ [true] = 3 } is { [true]: Int }", "true"),
        (
            "fn pick(x: Any) { match x { { [1]: String } => 1; else => 2 } }\n[pick({ [1] = 7 }), pick({ [1] = \"ok\" })]",
            "[2, 1]",
        ),
        (
            "{ [1] = false; [2] = abort \"unused\" } is { [1]: Int; [2]: Int }",
            "false",
        ),
        (
            "type Node = { [1]: Node? }\n[{} is Node, { [1] = { [1] = none } } is Node]",
            "[false, true]",
        ),
        (
            "type Node = { x: Int; [1]: Node? }\n[{} is Node, { x = 1; [1] = none } is Node]",
            "[false, true]",
        ),
    ]);
}

#[test]
fn narrowing_listed_keys_keeps_unmatched_values() {
    values(&[
        (
            "type K = { [1]: Int | String }\ntype S = { [1]: String }\nfn f(x: K) { if x is S { x[1] } else { x[1] + 1 } }\n[f({ [1] = 3 }), f({ [1] = \"hi\" })]",
            "[4, \"hi\"]",
        ),
        (
            "type K = { [1]: Int | String }\ntype S = { [1]: String }\nfn f(x: K) { match x { S => 1; else => x[1] + 1 } }\nf({ [1] = 3 })",
            "4",
        ),
        (
            "type K = { [true]: Int | String; name: String }\nfn read(x: K) { match x { { [true]: Int } => x[true] + 1; { [true]: String } => x.name + x[true] } }\nread({ [true] = \"ok\"; name = \"is \" })",
            "\"is ok\"",
        ),
        (
            "type K = { [1]: Int | String; tag: Int | String }\nfn read(x: K) { match x { { [1]: Int; tag: Int } => 0; else => x.tag } }\nread({ [1] = \"ok\"; tag = 3 })",
            "3",
        ),
    ]);
    for text in [
        "type K = { [1]: Int | String }\ntype S = { [1]: String }\nfn f(x: K) { match x { S => 1 } }\nf({ [1] = 3 })",
        "fn read(x: { n: Int }) { match x { { [1]: Int } => 1 } }\nread({ n = 1 })",
    ] {
        let error = failure(text);
        assert!(error.contains("does not handle every value"), "{error}");
    }
}

#[test]
fn implicit_member_conflicts_keep_both_origins_after_repeated_aliases() {
    let text = "type Problem = enum implicit
type One = typeof (Problem::A{ x = 1 })
type Two = typeof (Problem::A{ y = 2 })
fn f(x: One | One | Two) { x }
1";
    let message = failure(text);
    assert!(message.contains("different fields"), "{message}");
    assert!(message.contains("Problem::A{ x = 1 }"), "{message}");
    assert!(message.contains("Problem::A{ y = 2 }"), "{message}");
    assert_eq!(value(&text.replace("y = 2", "x = 2")), "1");
}

#[test]
fn operators_consider_each_application_of_a_union_alias() {
    assert_eq!(
        value(
            "type Number<T> = T | 0\nfn plus(x: Number<Int> | Number<Float>) { x + 1 }\n[plus(2), plus(1.5)]"
        ),
        "[3.0, 2.5]"
    );
    let message =
        failure("type Choice<T> = T | 0\nfn plus(x: Choice<Int> | Choice<String>) { x + 1 }\n1");
    assert!(message.contains("Int | String"), "{message}");
}

#[test]
fn repeated_alias_receivers_keep_later_methods_and_fields() {
    values(&[
        (
            "type Id<T> = T\ntype Values = Id<Int> | Id<Int> | Id<String>\ntype Describe = trait { fn describe(): String }\ndefault impl Describe for Any { fn describe(): String { \"other\" } }\nimpl Describe for Int { fn describe(): String { \"int\" } }\nfn tell(x: Values) { x.describe() }\n[tell(1), tell(\"x\")]",
            "[\"int\", \"other\"]",
        ),
        (
            "type Id<T> = T\ntype Row = { n: Int }\ntype Values = Id<Row> | Id<Row> | Id<None>\nfn read(x: Values) { x?.n ?? 8 }\n[read({ n = 1 }), read(none)]",
            "[1, 8]",
        ),
        (
            "type Id<T> = T\ntype Mark = distinct Int\nimpl Negate<Mark> for Mark { fn negate(): Mark { Mark{ -(this: Int) } } }\nfn neg(x: Id<Int> | Id<Int> | Id<Mark>) { -x }\n[neg(3), neg(Mark{ 2 })]",
            "[-3, Mark{ -2 }]",
        ),
        (
            "type Id<T> = T\nfn eq(x: Id<Int> | Id<Int> | Id<String>) { x == \"hi\" }\n[eq(1), eq(\"hi\")]",
            "[false, true]",
        ),
    ]);
    let message = failure(
        "type Id<T> = T\ntype Row = { n: Int }\nfn read(x: Id<Row> | Id<Row> | Id<String>) { x.n }\n1",
    );
    assert!(message.contains("not of a `String`"), "{message}");
    let message = failure(
        "type Id<T> = T\ntype Values = Id<Int> | Id<Int> | Id<String>\ntype Describe = trait { fn describe(): String }\nimpl Describe for Int { fn describe(): String { \"int\" } }\nfn tell(x: Values) { x.describe() }\n1",
    );
    assert!(
        message.contains("not every value this can be has a method `describe`"),
        "{message}"
    );
}

#[test]
fn simple_alias_rows_keep_both_arms_of_a_discriminant_test() {
    let source = r#"type Row<Tag, Value> = { kind: Tag; value: Value }
type Input = Row<"a", Int> | Row<"a", Int> | Row<"b", String>
fn positive(x: Input) { if x.kind == "a" { x.value + 1 } else { x.value + "!" } }
fn negative(x: Input) { if x.kind != "a" { x.value + "!" } else { x.value + 1 } }
fn pattern(x: Input) { match x { { kind: "a" } => x.value + 1; else => x.value + "!" } }
let a = { kind = "a"; value = 1 }
let b = { kind = "b"; value = "hi" }
[positive(a), positive(b), negative(a), negative(b), pattern(a), pattern(b)]"#;
    assert_eq!(value(source), r#"[2, "hi!", 2, "hi!", 2, "hi!"]"#);
}

#[test]
fn scalar_alias_unions_keep_integer_choices_and_strip_marks_as_usual() {
    values(&[
        (
            "type Base<T> = T | String\ntype Mixed = Base<Int> | Base<Float>\nfn takes(x: Mixed) { [x is Int, x is Float] }\n[takes(1), takes(1.5)]",
            "[[true, false], [false, true]]",
        ),
        (
            "type Base<T> = T | String\ntype Mixed = Base<Float> | Base<Float>\nfn takes(x: Mixed) { [x is Int, x is Float] }\ntakes(1)",
            "[false, true]",
        ),
        (
            "type Base<T> = T | String\ntype Mixed = Base<Int> | Base<Float>\ntype Count = distinct Int\nfn takes(x: Mixed) { [x is Count, x is Int] }\ntakes(Count{ 1 })",
            "[false, true]",
        ),
        (
            "type Base<T> = T | String\ntype Mixed = Base<List<Float>> | Base<List<Float>>\nfn takes(x: Mixed) { if x is String { false } else { x[0] is Float } }\ntakes([1])",
            "true",
        ),
    ]);
}

#[test]
fn repeated_union_aliases_keep_inference_order_in_both_directions() {
    values(&[
        (
            r#"type A<T> = List<T>
type B = List<String>
type Both = A<Int> | B | A<Int>
fn pick<T>(_items: Iterable<T>): T { abort "unused" }
fn result(x: Both) { typeof pick(x) }
result([1])"#,
            "Int | String",
        ),
        (
            r#"type A<T> = T
type Both = A<Int> | A<String> | A<Int> | None
fn pick<T>(_item: T | None): T { abort "unused" }
fn result(x: Both) { typeof pick(x) }
result(none)"#,
            "Int | String",
        ),
    ]);
}

#[test]
fn dynamic_bounds_use_all_alias_arguments_and_reject_non_types() {
    let choices = "type Choices<T> = Type<T> | Type<T>
type Both = Choices<Int> | Choices<String>";
    let source = format!(
        r#"{choices}
fn check(x: Any, kind: Both): Bool {{ x is kind }}
fn either(kind: Both): Type<Int | String | Bool> {{ kind | Bool }}
[check(1, Int), check("hi", Int), check("hi", String), either(String) == (String | Bool)]"#
    );
    assert_eq!(value(&source), "[true, false, true, true]");
    for (body, expected) in [
        ("1 is kind", "`kind` is not a type"),
        ("kind | Bool", "`|` joins types into a union"),
    ] {
        let message = failure(&format!(
            "{choices} | Bool\nfn check(kind: Both) {{ {body} }}\ntrue"
        ));
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn dynamic_union_tests_keep_argument_identity_and_test_order() {
    let test = |first: &str, last: &str, expression: &str| {
        let earlier = format!("Id<{first}> | ").repeat(24);
        format!(
            "type Id<T> = T
type A = distinct Int
type B = distinct Int
type Cases = {earlier}Id<{last}> | {{ later: Int }}
type Pair = {{ first: Cases; second: Cases }}
fn accepts(x: Any, t: Type) {{ x is t }}
{expression}"
        )
    };
    values(&[
        (
            &test(
                "{ n: Int }",
                "{ n: String }",
                r#"accepts({ first = { n = "ok"; later = abort "unused" }; second = { n = 3; later = abort "unused" } }, Pair)"#,
            ),
            "true",
        ),
        (
            &test(
                "{ [1]: Int }",
                "{ [1]: Bool }",
                "accepts({ [1] = false }, Cases)",
            ),
            "true",
        ),
        (
            &test(
                "List<Int>",
                "List<String>",
                r#"[accepts(["ok"], Cases), accepts([false], Cases)]"#,
            ),
            "[true, false]",
        ),
        (
            &test("A", "B", "[accepts(B{ 1 }, Cases), accepts(1, Cases)]"),
            "[true, false]",
        ),
        (&test("true", "false", "accepts(false, Cases)"), "true"),
    ]);
    let message = failure(&test(
        "{ n: Int }",
        "{ n: String }",
        r#"accepts({ n = false; later = abort "used" }, Cases)"#,
    ));
    assert!(message.contains("error: used"), "{message}");

    let mut source = String::from("type A0<T> = { n: T }\ntype B0<T> = { n: String }\n");
    for i in 1..=24 {
        let j = i - 1;
        source.push_str(&format!(
            "type A{i}<T> = A{j}<T> | B{j}<T>\ntype B{i}<T> = B{j}<T> | A{j}<T>\n"
        ));
    }
    source.push_str("fn accepts(x: Any, t: Type) { x is t }\n[accepts({ n = false }, A24<Int>), accepts({ n = false }, A24<Bool>)]");
    assert_eq!(value(&source), "[false, true]");
}

#[test]
fn repeated_alias_tests_keep_the_first_success_and_check_later_arguments() {
    values(&[
        (
            "type Cases<T> = { value: T } | { other: T }\nlet x = { value = 1; other = abort \"unused\" }\nx is Cases<Int> | Cases<String> | Cases<Int>",
            "true",
        ),
        (
            "type Box<T> = { value: T }\nfn pick(x: Any) { match x { Box<Int> | Box<Int> | Box<String> => x.value; else => none } }\n[pick({ value = 2 }), pick({ value = \"ok\" }), pick({ value = false })]",
            "[2, \"ok\", none]",
        ),
        (
            "type A = distinct Int\ntype B = distinct Int\ntype Id<T> = T\n[B{1} is Id<A> | Id<A>, B{1} is Id<A> | Id<A> | Id<B>]",
            "[false, true]",
        ),
    ]);
}

#[test]
fn type_tests_distinguish_arguments_of_a_repeated_alias() {
    values(&[
        (
            "type Id<T> = T\nfn accepts(x: Any) { x is Id<Int> | Id<Type<Int>> }\n[accepts(1), accepts(Int), accepts(String), accepts(\"oops\")]",
            "[true, true, false, false]",
        ),
        (
            "type Id<T> = T\n{ v = String } is { v: Id<Int> | Id<Type<Int>> }",
            "false",
        ),
    ]);
    for text in [
        "fn f<T>(x: Any) { x is Type<T> }\n1",
        "fn f<T>(x: Any) { x is { v: Type<List<T>> } }\n1",
        "fn f<T>(x: Any) { x is { [1]: T } }\n1",
        "type Id<T> = T\nfn f<T>(x: Any) { x is Id<Int> | Id<T> }\n1",
        "type Id<T> = T\nfn f<T>(x: Any) { match x { Id<Int> | Id<T> => 1; else => 2 } }\n1",
    ] {
        let message = failure(text);
        assert!(message.contains("is a type parameter"), "{text}: {message}");
    }
    // A recursive test cannot fall back to building a static test for
    // every field when its runtime type is unavailable.
    let text =
        "type Node<T> = { next: Node<T>?; items: List<T> }\nfn f<T>(x: Any) { x is Node<T> }\n1";
    assert!(failure(text).contains("cannot be a value"));
}

#[test]
fn never_contributes_no_alternative_to_a_runtime_test() {
    values(&[
        ("1 is Int | Never", "true"),
        ("1 is Never | Never", "false"),
        ("type N = Never | Int\n\"s\" is N", "false"),
        ("type F<T> = T | Int\n2 is F<Never>", "true"),
        ("fn f(x: Any) { x is Never | Int }\nf(1)", "true"),
    ]);
}

#[test]
fn testing_an_invalid_alias_preserves_its_declaration_error() {
    for (text, expected) in [
        ("type Bad = Missing\n1 is Bad", "there is no type"),
        (
            "type Bad = Missing\n{ v = 1 } is { v: Bad }",
            "there is no type",
        ),
        ("type Bad = Bad\n1 is Bad", "defined as itself"),
    ] {
        assert!(failure(text).contains(expected), "{text}");
    }
}

#[test]
fn nested_alias_arguments_do_not_make_a_declaration_recursive() {
    values(&[
        (
            "type Id<T> = T\ntype Nested = Id<Id<Int>>\nlet x: Nested = 1\nx",
            "1",
        ),
        (
            "type Nested<T> = Id<Id<T>>\ntype Id<T> = T\nlet x: Nested<Int> = 2\nx",
            "2",
        ),
        (
            "type Nested = Id<Other<Int>>\ntype Other<T> = Id<T>\ntype Id<T> = T\nlet x: Nested = 3\nx",
            "3",
        ),
        (
            "type Maybe<T> = T | None\ntype Nested = Maybe<Maybe<Int>>\nlet x: Nested = none\nx",
            "none",
        ),
        (
            "type Wrapper<T> = distinct T\ntype Nested = Wrapper<Wrapper<Int>>\nlet x: Nested = Wrapper<Wrapper<Int>>{ Wrapper<Int>{ 4 } }\nx is Nested",
            "true",
        ),
    ]);
    for text in [
        "type Id<T> = T\ntype Bad = Id<Id<Bad>>\n1",
        "type Bad = Id<Other<Bad>>\ntype Id<T> = T\ntype Other<T> = Id<T>\n1",
        "type Id<T> = T\ntype Bad<T> = Id<Id<Bad<T>>>\n1",
        "type A<T> = B<T>\ntype B<T> = A<T>\n1",
    ] {
        let message = failure(text);
        assert!(message.contains("defined as itself"), "{text}: {message}");
    }
    let message = failure("type Id<T> = T\ntype Grow<T> = Id<Id<Grow<List<T>>>>\n1");
    assert!(message.contains("must use the same arguments"), "{message}");
    let mut nested = String::from("Int");
    for _ in 0..24 {
        nested = format!("Twice<{nested}>");
    }
    assert_eq!(
        value(&format!("type Twice<T> = T | T\ntype Many = {nested}\n1")),
        "1"
    );
}

#[test]
fn validation_shares_repeated_aliases_but_follows_cycles_in_arguments() {
    let mut source = String::from("type A0<T> = T\ntype B0<T> = String\n");
    for i in 1..=16 {
        let j = i - 1;
        source.push_str(&format!(
            "type A{i}<T> = A{j}<T> | B{j}<T>\ntype B{i}<T> = B{j}<T> | A{j}<T>\n"
        ));
    }
    source.push_str("type Container<T: A16<{ next: T }>> = { item: T }\n1");
    assert_eq!(value(&source), "1");
    assert_eq!(
        value("type Id<T> = T\ntype Good = Id<Int> | Id<{ next: Good }>\n1"),
        "1"
    );
    for text in [
        "type Id<T> = T\ntype Bad = Id<Int> | Id<Bad>\n1",
        "type A<T> = T | { next: A<T> }\ntype B<U> = A<U> | A<U>\ntype Bad = B<Int> | B<Bad>\n1",
        "type A = B | C\ntype B = Int\ntype C = B | A\n1",
    ] {
        let message = failure(text);
        assert!(message.contains("defined as itself"), "{text}: {message}");
    }
}

#[test]
fn values_of_types_that_refer_to_themselves_are_checked() {
    // Comparing them, using them as keys, and reading a field, whether the
    // type refers to itself through a field, a list's items, a tuple's
    // items, or a type for other fields.
    values(&[
        (
            "type R = { x: R?; n: Int }\nlet r: R = { x = { x = none; n = 2 }; n = 1 }\n[r == r, r.x == r, r in [r]]",
            "[true, false, true]",
        ),
        (
            "type R = { x: R?; n: Int }\nlet r: R = { x = none; n = 1 }\n{ [r] = 1 }",
            "{ [{ x = none; n = 1 }] = 1 }",
        ),
        (
            "type J = Int | String | List<J> | { [String]: J }\nlet j: J = [1, \"a\", [2]]\nj == j",
            "true",
        ),
        (
            "type R = [Int, R?]\nlet r: R = [1, [2, none]]\nr == r",
            "true",
        ),
        (
            "type R = { [String]: R }\nlet r: R = { a = { b = {} } }\n[r == r, r[\"a\"] == { b = {} }]",
            "[true, true]",
        ),
        (
            "type R = { [String]: R }\nlet r: R = { a = {} }\n{ [r] = 1 }",
            "{ [{ a = {} }] = 1 }",
        ),
    ]);
    // A value of such a type where it does not fit is reported.
    for (text, message) in [
        (
            "type R = { x: R?; n: Int }\nlet r: R = { x = none; n = 1 }\nlet n: Int = r\nn",
            "error: `n` is declared as `Int`, but its value is a `R`",
        ),
        (
            "type R = { x: R? }\ntype D = distinct { x: D? }\nlet r: R = { x = none }\nlet d: D = r\nd",
            "error: `d` is declared as `D`, but its value is a `R`",
        ),
        (
            "type R = { x: R?; n: Int }\nlet r: R = { x = none; n = 1 }\nr()",
            "error: only a function can be called",
        ),
        (
            "type R = { [String]: R }\nlet r: R = {}\nlet n: Int = r\nn",
            "error: `n` is declared as `Int`, but its value is a `R`",
        ),
        // A comparison that failed is not taken to hold afterwards.
        (
            "type R = { x: R? }\ntype S = { x: String }\nlet r: R = { x = none }\nlet o = { p = r; q = \"s\" }\nlet w: { p: S; q: Int } | { p: S } = o\nw.p.x",
            "error: `w` is declared as `{ p: S; q: Int } | { p: S }`, but its value is an object",
        ),
    ] {
        let rendered = failure(text);
        assert!(rendered.starts_with(message), "`{text}`:\n{rendered}");
    }
}

#[test]
fn types_are_fields_and_functions_are_attached_to_them() {
    values(&[
        // A type declared in an object block is a field of it, unless it
        // is declared with `let`.
        (
            "type Size = Int\nlet type Hidden = Int\nwidth: Size = 3",
            "{ Size = Size; width = 3 }",
        ),
        // Calling a type calls the function of its name beside it.
        (
            "type Version = distinct String\nfn Version(text: String): Version { Version{ if text == \"\" { \"0\" } else { text } } }\nlet v = Version(\"\")\n[v, Version(\"1.3\"), Version{ \"raw\" }]",
            "[Version{ \"0\" }, Version{ \"1.3\" }, Version{ \"raw\" }]",
        ),
        // The constructor example in Learn, under "One name, one meaning".
        (
            r#"let type Version = distinct String
fn Version(text: String): Version {
    Version{ if text == "" { "0" } else { text } }
}
[Version(""), Version("1.3"), Version{ "raw" }]"#,
            r#"[Version{ "0" }, Version{ "1.3" }, Version{ "raw" }]"#,
        ),
    ]);
}

#[test]
fn deep_values_are_tested_against_types_without_overflowing() {
    // A test of a type that refers to itself follows the value as deep as
    // it goes, on explicit stacks, and converting it does not grow with
    // its depth.
    let text = "type Node = { next: Node? }\nlet mut node: Node? = none\nfor _i in 0..100000 { node := { next = node } }\nlet a: Any = node\na is Node";
    assert_eq!(value(text), "true");
}

failures! {
    calling_a_type_without_a_function: "Int(3)",
    type_parameter_as_a_value: "fn f<T>(x: T) { typeof x }\nf(1)",
    generic_type_as_a_value_without_its_types: "type Pair<A, B> = { a: A; b: B }\nlet p = Pair\np",
    list_as_a_value_without_its_items: "let l = List\nl",
    union_of_values_that_are_not_types: "\"a\" | 1",
    test_that_cannot_tell_callables_apart: "fn check(x: Any, t: Type<(Int): Int>) { x is t }\ncheck(1, type (Int): Int)",
    value_of_a_type_given_a_type_it_does_not_fit: "fn f(t: Type<Int>) { t }\nf(String)",
}

/// A generic type that refers to itself must do so with the same
/// arguments, so that unfolding it ends: its own parameters as they are,
/// or types that hold none of them, as `Int` or another's.
#[test]
fn a_generic_type_refers_to_itself_with_the_same_arguments() {
    values(&[
        (
            "type Tree<X> = { value: X; children: List<Tree<X>> }\nlet t: Tree<Int> = { value = 1; children = [{ value = 2; children = [] }] }\nt.children[0].value",
            "2",
        ),
        (
            "type Pair<A, B> = { first: A; swapped: Pair<B, A>? }\nlet p: Pair<Int, String> = { first = 1; swapped = { first = \"a\"; swapped = none } }\np.swapped?.first",
            "\"a\"",
        ),
        (
            "type Node = { box: Box<Int> }\ntype Box<X> = { value: X; inner: Node? }\nlet n: Node = { box = { value = 3; inner = none } }\nn.box.value",
            "3",
        ),
        (
            "type A<X> = { b: B<X>? }\ntype B<Y> = { a: A<Y>?; y: Y }\nlet a: A<Int> = { b = { a = none; y = 4 } }\na.b?.y",
            "4",
        ),
    ]);
}

failures! {
    generic_type_referring_to_itself_with_other_arguments: "type T<X> = { next: T<List<X>>? }\nlet t: T<Int> = { next = none }\nt",
    generic_types_referring_to_each_other_with_other_arguments: "type A<X> = { b: B<List<X>> }\ntype B<X> = { a: A<X>? }\nlet a: A<Int>? = none\na",
}

failures! {
    implicit_members_of_one_name_with_different_fields: "type Problem = enum implicit\nfn f(c: Bool) { if c { Problem::A{ x = 1 } } else { Problem::A{ y = 2 } } }\nf(true)",
    implicit_member_named_outside_a_match: "type Problem = enum implicit\nlet p: Problem::NoPort = Problem::NoPort{ reason = \"x\" }\np",
    declared_member_made_from_the_wrong_fields: "type Problem = enum implicit\ntype Problem::Declared = { code: Int }\nProblem::Declared{ code = \"x\" }",
    implicit_member_outside_the_bound: "type Problem = enum implicit { reason: String }\nProblem::Bad{ code = 1 }",
    implicit_member_the_value_cannot_be: "type Problem = enum implicit\nlet p = Problem::A{ x = 1 }\np is Problem::B",
}

failures! {
    match_over_an_open_enum_without_else: "type Toolchain = enum { root: Int }\ntype Toolchain::C = { root: Int; cc: Bool }\nfn f(t: Toolchain) { match t { Toolchain::C => 1 } }\nf(Toolchain::C{ root = 1; cc = true })",
    member_outside_the_bound: "type Toolchain = enum { root: Int }\ntype Toolchain::C = { cc: Bool }\n1",
    unknown_member: "type Toolchain = enum\nToolchain::D{ 1 }",
    enum_made_itself: "type Toolchain = enum\nToolchain{ 1 }",
    member_of_a_type_that_is_not_an_enum: "type Size = Int\ntype Size::C = Int\n1",
    member_declared_twice: "type E = enum\ntype E::A = Int\ntype E::A = String\n1",
    member_seen_outside_its_block: "type T = enum\nlet x = { type T::Local = Int\nT::Local{ 1 } }\nlet y: T::Local = x\ny",
    plain_object_given_a_member: "type T = enum\ntype T::A = { a: Int }\nlet x: T::A = { a = 1 }\nx",
}

failures! {
    key_declared_twice: "{ [80] = \"a\"; [80] = \"b\" }",
    computed_keys_that_are_equal: "let k = [1, 2]\n{ [k] = \"pair\"; [[1, 2.0]] = \"same\" }",
    callable_as_a_key: "let f = (x: Int) => x\n{ [f] = 1 }",
    computed_name_from_a_number: "let n = 3\n{ $n = 1 }",
    reading_a_field_that_is_not_there: "let o = { a = 1 }\no[\"b\"]",
    testing_against_a_type_for_other_fields: "let o: { [String]: Int } = { a = 1 }\no is { [String]: Int }",
    comparing_objects_whose_fields_cannot_be_equal: "{ a = 1 } == { a = \"x\" }",
}

failures! {
    plain_value_given_a_distinct_type: "type Version = distinct String\nlet v: Version = \"1.3\"\nv",
    distinct_value_made_from_the_wrong_payload: "type Version = distinct String\nVersion{ 3 }",
    distinct_value_compared_with_a_plain_one: "type Version = distinct String\nVersion{ \"1\" } == \"1\"",
    likely_typo_in_a_typed_value: "type Rectangle = distinct { width: Int; height: Int }\nRectangle{ widht = 3; height = 4 }",
    distinct_type_of_itself: "type D = distinct D\n1",
}

#[test]
fn ascriptions_give_types_expressions_fit() {
    values(&[
        // The type written is the expression's: a literal's widens.
        ("let mut x = (1: Int)\nx := x + 1\nx", "2"),
        ("let o = { a = 1; b = 2 }\n(o: { a: Int })", "{ a = 1 }"),
        ("(3: Float)", "3.0"),
        ("(x => x * 2: (Int): Int)(4)", "8"),
        (
            "type Mode = \"debug\" | \"release\"\nlet m = (\"debug\": Mode)\nmatch m { \"debug\" => 1; \"release\" => 2 }",
            "1",
        ),
    ]);
}

failures! {
    ascription_that_does_not_fit: "(\"a\": Int)",
    ascription_is_not_a_cast: "type Version = distinct String\n(\"1\": Version)",
    likely_typo_in_an_ascribed_object: "({ widht = 1 }: { width: Int })",
}

/// A type with an optional field, which a misspelt name would leave out.
const PLAN: &str = "type Plan = { from: String; days?: Int }\n";

#[test]
fn misspelt_fields_written_where_a_type_is_given_are_reported() {
    for (name, program) in [
        (
            "typed_binding",
            "let plan: Plan = { from = \"a\"; day = 3 }\nplan",
        ),
        (
            "list_item",
            "let plans: List<Plan> = [{ from = \"a\" }, { from = \"b\"; day = 3 }]\nplans",
        ),
        (
            "function_result",
            "fn make(): Plan { { from = \"a\"; day = 3 } }\nmake()",
        ),
        (
            "function_body",
            "fn make(): Plan { from = \"a\"; day = 3 }\nmake()",
        ),
        (
            "returned_object",
            "fn make(early: Bool): Plan {\n    if early { return { from = \"a\"; day = 3 } }\n    { from = \"b\" }\n}\nmake(true)",
        ),
        (
            "nested_object",
            "type Job = { name: String; plan: Plan }\nlet job: Job = { name = \"x\"; plan = { from = \"a\"; day = 3 } }\njob",
        ),
        ("typed_field", "{ plan: Plan = { from = \"a\"; day = 3 } }"),
        (
            "value_that_may_be_none",
            "let plan: Plan? = ({ from = \"a\"; day = 3 })\nplan",
        ),
        (
            "union_of_objects",
            "let plan: Plan | { to: String } = { from = \"a\"; day = 3 }\nplan",
        ),
        // Inside what a call, an ascription or a typed value is given.
        (
            "argument_item",
            "fn take(plans: List<Plan>) { plans }\ntake([{ from = \"a\"; day = 3 }])",
        ),
        (
            "argument_that_may_be_none",
            "fn take(plan: Plan?) { plan }\ntake({ from = \"a\"; day = 3 })",
        ),
        ("ascribed_list", "([{ from = \"a\"; day = 3 }]: List<Plan>)"),
        (
            "typed_value_field",
            "type Job = distinct { name: String; plan: Plan }\nJob{ name = \"x\"; plan = { from = \"a\"; day = 3 } }",
        ),
    ] {
        insta::assert_snapshot!(
            format!("misspelt_field_in_a_{name}"),
            failure(&format!("{PLAN}{program}"))
        );
    }
}

/// An object given a type with fewer fields loses the others. Only a name
/// close to a field the object leaves out is taken for a mistake.
#[test]
fn fields_lost_to_a_written_type_are_not_all_misspelt() {
    values(&[
        (
            "let size: { width: Int; height: Int } = { width = 3; height = 4; depth = 5 }\nsize",
            "{ width = 3; height = 4 }",
        ),
        (
            "let points: List<{ x: Float }> = [{ x = 1; label = \"a\" }, { x = 2.5 }]\npoints",
            "[{ x = 1.0 }, { x = 2.5 }]",
        ),
        (
            "fn origin(): { x: Float; y: Float } { { x = 0; y = 0; label = \"origin\" } }\norigin()",
            "{ x = 0.0; y = 0.0 }",
        ),
        (
            "fn take(points: List<{ x: Float }>) { points }\ntake([{ x = 1; label = \"a\" }])",
            "[{ x = 1.0 }]",
        ),
        // A name of one or two characters is close to too many others.
        (
            "let host: { name: String; ip?: String } = { name = \"a\"; id = \"b\" }\nhost",
            "{ name = \"a\" }",
        ),
        (
            "let seat: { row: Int; top?: Bool } = { row = 1; to = 2 }\nseat",
            "{ row = 1 }",
        ),
    ]);
    for (program, expected) in [
        // The field it is close to is written too.
        (
            "let plan: Plan = { from = \"a\"; days = 2; day = 3 }\nplan",
            "{ from = \"a\"; days = 2 }",
        ),
        // The object is not written where the type is given.
        (
            "let wide = { from = \"a\"; day = 3 }\nlet plan: Plan = wide\nplan",
            "{ from = \"a\" }",
        ),
        (
            "let wide = { from = \"a\"; day = 3 }\nlet plan: Plan = { ...wide }\nplan",
            "{ from = \"a\" }",
        ),
        (
            "let wide = { from = \"a\"; day = 3 }\nlet plans: List<Plan> = [wide]\nplans",
            "[{ from = \"a\" }]",
        ),
        (
            "let wide = { from = \"a\"; day = 3 }\nfn make(): Plan { wide }\nmake()",
            "{ from = \"a\" }",
        ),
        // A type for other fields takes it.
        (
            "let plan: { ...Plan; [String]: Int } = { from = \"a\"; day = 3 }\nplan.day",
            "3",
        ),
        // Nothing is lost.
        (
            "let plan: Plan = { from = \"a\"; days = 3 }\nplan",
            "{ from = \"a\"; days = 3 }",
        ),
        (
            "fn make(): Plan { { from = \"a\"; days = 3 } }\nmake()",
            "{ from = \"a\"; days = 3 }",
        ),
    ] {
        assert_eq!(value(&format!("{PLAN}{program}")), expected, "`{program}`");
    }
}

failures! {
    generic_bound_not_met: "fn ensureJobs<T: { jobs: Int }>(pkg: T): T { pkg }\nensureJobs({ name = \"x\" })",
    generic_definition_as_a_value: "fn id<T>(x: T): T { x }\nlet g = id\ng(1)",
    mistake_in_a_generic_body_reported_once: "fn f<T>(x: T) { x + 1 }\n[f(1), f(\"a\")]",
    type_parameter_tested: "fn f<T>(x: T) { if x is T { 1 } else { 2 } }\nf(1)",
    spread_type_parameter_given_a_number: "fn markBuilt<T>(pkg: T): { ...T; built: Bool } { { ...pkg; built = true } }\nmarkBuilt(1)",
    too_many_type_arguments: "fn id<T>(x: T): T { x }\nid<Int, Int>(1)",
    type_arguments_for_a_plain_function: "fn g(x: Int) { x }\ng<Int>(1)",
    result_keeps_the_types_it_was_given: "fn ensureJobs<T: { jobs: Int }>(pkg: T): T { pkg }\nlet a = ensureJobs({ name = \"zlib\"; jobs = 4 })\nlet n: Int = a.name\nn",
    object_with_a_field_added_is_not_the_parameter: "fn f<T: { a: Int }>(x: T): T { { ...x; extra = 1 } }\nf({ a = 1 })",
    spread_of_a_type_parameter_of_any_type: "fn f<T>(x: T): T { { ...x } }\nf({ a = 1 })",
    field_above_a_spread_of_a_type_parameter: "fn wrap<T: { b: Int }>(x: T) { { a = 1; ...x } }\nwrap({ b = 2 })",
    replacing_a_field_of_a_type_parameter_with_another_type: "fn f<T: { jobs: Int }>(x: T) { { ...x; jobs = \"many\" } }\nf({ jobs = 1 })",
}

failures! {
    alias_of_itself: "type A = A | Int\nlet _x: A = 1",
    aliases_of_each_other: "type A = B\ntype B = A\n1",
    type_argument_outside_its_bound: "type Box<T: Int> = { v: T }\nlet _b: Box<String> = { v = \"a\" }",
    alias_shown_by_its_name: "type Size = { width: Int }\nfn f(s: Size) { s }\nf(1)",
    generic_type_without_its_types: "type Pair<A, B> = { a: A; b: B }\nlet _p: Pair = 1",
    type_declared_twice: "type T = Int\ntype T = String\n1",
    value_used_as_a_type: "let n = 3\nlet _x: n = 1",
    type_parameter_outside_its_declaration: "type Box<T> = { v: T }\nlet _x: T = 1",
}
