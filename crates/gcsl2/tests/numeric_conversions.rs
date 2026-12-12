//! Integer-to-float conversion at typed boundaries.

use gcsl2::diagnostics::{Color, render};
use gcsl2::{SourceMap, run};

fn value(source: &str, expected: &str) {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", source);
    assert!(
        outcome.diagnostics.is_empty(),
        "{source}\n{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
    assert_eq!(outcome.value.unwrap().to_string(), expected, "{source}");
}

fn rejects(source: &str, expected: &str) {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", source);
    let message = render(&outcome.diagnostics, &sources, Color::Never);
    assert!(
        outcome.value.is_none() && message.contains(expected),
        "{source}\n{message}"
    );
}

#[test]
fn a_type_test_cannot_convert_the_value_it_recognizes() {
    rejects(
        "let t: Type<Float> = Int\nlet x: Any = 3\nif x is t { x / 1.0 } else { 0.0 }",
        "Type<Float>",
    );
    rejects(
        "fn check(t: Type<List<Float>>) { t }\ncheck(List<Int>)",
        "Type<List<Float>>",
    );
    rejects(
        "type Row = { x: Float }\nlet t: Type<Row> = type { x: Int }\nt",
        "Type<Row>",
    );
    value(
        "let a: Type<Int | Float> = Int\nlet b: Type<Int> = type 3\nlet x: Float = 3\n[a, b, x]",
        "[Int, 3, 3.0]",
    );
}

#[test]
fn a_contextual_lambda_converts_only_the_results_that_need_it() {
    value("fn test(f: (): Float) { f() / 2.0 }\ntest(() => 2)", "1.0");
    value(
        "fn use(f: (Int): Float) { f(0) }\nuse(n => { if n == 0 { return 2 }; 0.5 })",
        "2.0",
    );
    value(
        "fn test(f: (): Float) { f() }\nlet mut n = 0\nlet a = test(() => { n += 1; n })\n[a, n]",
        "[1.0, 1]",
    );
    value(
        "fn named(): Int { 2 }\nlet f: (): Float = () => named()\nf()",
        "2.0",
    );
    value(
        "let make: (): { n: Float } = () => { n = 1; bad = 1 / 0 }\nmake().n",
        "1.0",
    );
    value(
        "fn f(x: Float) { x + 0.25 }\nlet g: (Int): Float = f\ng(2)",
        "2.25",
    );
    value("fn test(f: (): Int | Float) { f() }\ntest(() => 3)", "3");
}

#[test]
fn a_callable_value_keeps_its_own_results_when_passed_around() {
    rejects(
        "fn give(): Int { 2 }\nlet f: (): Float = give\nf() / 2.0",
        "(): Float",
    );
    rejects(
        "fn call<T>(f: (): T): T { f() }\nfn give(): Int { 2 }\ncall<Float>(give) / 2.0",
        "(): Float",
    );
    rejects(
        "fn give(): { x: Int } { { x = 2 } }\nlet f: (): { x: Float } = give\nf().x / 2.0",
        "x: Float",
    );
    value(
        "fn give(): Float { 2 }\nlet f: (): Float = give\nf() / 2.0",
        "1.0",
    );
}

#[test]
fn spreads_and_trailing_blocks_convert_as_ordinary_generic_arguments() {
    value(
        "fn same<T>(x: T): T { x }\nsame<Float>(...[3]) / 2.0",
        "1.5",
    );
    value(
        "fn same<T>(x: T): T { x }\nsame<Float>() { 3 } / 2.0",
        "1.5",
    );
    value(
        "fn same<T>(...x: T): T { x[0] }\nsame<Float>(...[3]) / 2.0",
        "1.5",
    );
    value(
        "fn get<T>(v: T): T { v }\nget<{ x: Float }>(... [{ x = 1; bad = 1 / 0 }])",
        "{ x = 1.0 }",
    );
    value(
        "fn first<T>(...xs: T): T { xs[0] }\nfirst<Float>(...[1, 1 / 0])",
        "1.0",
    );
    value(
        "fn same<T>(x: T): T { x }\nsame<{ x: Float }>() { x = 3; extra = 1 / 0 }",
        "{ x = 3.0 }",
    );
    value(
        "fn first<T>(...xs: T): T { xs[0] }\nlet items: List<Int> = [3, 1 // 0]\nfirst<Float>(...items)",
        "3.0",
    );
    value(
        "fn get<T>(v: T): T { v }\ntype V = distinct Int\nget<Int>(...[V{ 3 }])",
        "3",
    );
    value(
        "fn first<T>(...xs: T): T { xs[0] }\nfirst<Float>(...[3, 1 // 0]) / 2.0",
        "1.5",
    );
    value(
        "fn both<T>(a: T, b: T) { [a, b] }\nboth<Float>(...[1, 2])",
        "[1.0, 2.0]",
    );
}

#[test]
fn promoting_to_a_bound_keeps_tuple_positions_and_unrelated_fields() {
    value(
        "fn read<T: List<Float>>(x: T): Float { x[0] / 2.0 }\nread([3])",
        "1.5",
    );
    value(
        "fn list<T: List<Float>>(x: T) { x }\nlist([1, 2])",
        "[1.0, 2.0]",
    );
    value(
        "fn id<T: List<Float>>(x: T): T { x }\nlet l: List<Int> = [1, 2]\nid(l)",
        "[1.0, 2.0]",
    );
    value(
        "fn id<T: List<{ n: Float }>>(x: T): T { x }\nid([{ n = 1; more = 5 }])",
        "[{ n = 1.0; more = 5 }]",
    );
    value(
        "type Row = { n: Float }\nfn id<T: Row>(x: T): T { x }\nid({ n = 3; extra = 2 })",
        "{ n = 3.0; extra = 2 }",
    );
    value(
        "type Row = { n: Int; extra: Int }\nfn id<T: { n: Float }>(x: T): T { x }\nlet row: Row = { n = 3; extra = 2 }\nid(row)",
        "{ n = 3.0; extra = 2 }",
    );
    value(
        "fn id<T: Float | None>(x: T): T { x }\nlet a: Int | None = 3\nid(a)",
        "3.0",
    );
    value(
        "type T = distinct Int\nfn id<U: Float>(x: U): U { x }\nid(T{ 3 })",
        "3.0",
    );
    value(
        "fn id<T: [Float, Int]>(x: T): T { x }\nid([1,2])",
        "[1.0, 2]",
    );
    value(
        "fn get<T: { [String]: Float }>(x: T): T { x }\nget({ extra = 3 })",
        "{ extra = 3.0 }",
    );
    value(
        "fn get<T: { [1]: Float }>(x: T): T { x }\nget({ [1] = 3; more = 5 })",
        "{ more = 5; [1] = 3.0 }",
    );
    value(
        "fn foo<T: List<Float>>(x: T): T { x }\nlet r = foo([1,2])\nlet p: [Float, Float] = r\np",
        "[1.0, 2.0]",
    );
    value(
        "fn foo<T: List<{ n: Float }>>(x: T): T { x }\nlet r = foo([{ n = 1; extra = 2; broken = 1 / 0 }])\n[r[0].n, r[0].extra]",
        "[1.0, 2]",
    );
    value(
        "fn first<T: List<Float>>(x: T): T { x }\nfirst<List<Int>>([1, 2])",
        "[1.0, 2.0]",
    );
    value(
        "fn copy<T: List<Float | Int>>(x: T): T { x }\ncopy([1, 2.5])",
        "[1, 2.5]",
    );
}

#[test]
fn promotion_through_recursive_aliases_preserves_finite_extra_fields() {
    value(
        "type Row<T> = { n: T; next: Row<T>? }\nfn copy<T: Row<Float>>(x: T): T { x }\nlet row: Row<Int> = { n = 1; next = { n = 2; next = none } }\ncopy(row)",
        "{ n = 1.0; next = { n = 2.0; next = none } }",
    );
    value(
        "type Row = { n: Float; next: Row? }\nfn copy<T: Row>(x: T): T { x }\ncopy({ n = 1; next = { n = 2; next = none; extra = 5 } })",
        "{ n = 1.0; next = { n = 2.0; next = none; extra = 5 } }",
    );
    value(
        "fn pass<T: { f: Float; i: Int }>(x: T): T { x }\nlet result = pass({ f = 1; i = 2; kind = \"red\" })\nlet check: \"red\" = result.kind\n[check, result.f]",
        "[\"red\", 1.0]",
    );
    value(
        "type R = { n: Float }\nfn pass<T: R>(x: T): T { x }\nlet v = { n = 1; k = \"a\" }\nlet x = pass(v)\n[x.n, x.k]",
        "[1.0, \"a\"]",
    );
}

#[test]
fn a_replacement_preserves_the_inherited_and_written_types() {
    rejects(
        "let a = { x = 2.0 }\nlet v = { ...a; x: Int = 3 }\nv.x + 1",
        "replaces",
    );
    rejects(
        "let a = { x = [2.0] }\nlet v = { ...a; x: [Int] = [3] }\nv.x[0] + 1",
        "replaces",
    );
    rejects(
        "let a = { x = 2.0; fn twice() { x + x } }\nlet v = { ...a; [\"x\"]: Int = 3 }\nv.twice()",
        "replaces",
    );
    value(
        "let a = { x = 2.0; fn twice() { x + x } }\nlet v = { ...a; [\"x\"] = 3 }\n[v.x, v.twice()]",
        "[3.0, 6.0]",
    );
    value(
        "let a = { x = 2.0; fn twice() { x + x } }\nlet v = { ...a; x: Float = 3 }\n[v.x, v.twice()]",
        "[3.0, 6.0]",
    );
    value(
        "let a = { v = [2.5] }\nlet b = { ...a; v = [3] }\nb.v[0] + 0.5",
        "3.5",
    );
    value(
        "let a = { v = { [1] = 2.5 } }\nlet b = { ...a; v = { [1] = 3; other = 4 } }\n[b.v[1], b.v.other]",
        "[3.0, 4]",
    );
}

#[test]
fn a_specialized_callback_converts_arguments_before_its_body_runs() {
    value(
        "fn id<T>(x: T): T { x }\nlet f: (Int): Float = id<Float>\nf(3) + 1.0",
        "4.0",
    );
    value(
        "fn id<T>(x: T): T { x }\nfn read(f: (Int): Float) { f(3) + 1.0 }\nread(id<Float>)",
        "4.0",
    );
    value(
        "fn id<T: Float>(x: T): T { x }\nlet f: (Int): Float = id<Float>\nf(3) + 1.0",
        "4.0",
    );
    value(
        "fn first<T>(a: T, _b: Int = 1): T { a }\nlet f: (Int): Float = first<Float>\nf(3) + 1.0",
        "4.0",
    );
    value(
        "fn id<T>(x: T): T { x }\n[1,2].map(id<Float>)",
        "[1.0, 2.0]",
    );
}

#[test]
fn a_specialized_callback_converts_only_the_parts_it_reads() {
    value(
        "fn id<T>(x: T): T { x }\nlet f: (List<Int>): List<Float> = id<List<Float>>\nf([3])[0] + 1.0",
        "4.0",
    );
    value(
        "fn id<T>(x: T): T { x }\nlet f: ({ n: Int }): { n: Float } = id<{ n: Float }>\nf({ n = 3 }).n + 1.0",
        "4.0",
    );
    value(
        "fn ignore<T>(_x: T): Float { 0.0 }\nlet f: (Int): Float = ignore<Float>\nf(10 ** 400)",
        "0.0",
    );
}

#[test]
fn a_callback_keeps_the_input_type_of_its_actual_instance() {
    value(
        "fn shown<T>(x: T): Any { x }\nlet a: (Int): Any = shown<Float>\nlet b: (Int): Any = shown<Int>\n[a == b, a(3), b(3)]",
        "[true, 3.0, 3]",
    );
    value(
        "fn shown<T>(x: T): Any { x }\nfn make<T>(): (T): Any { shown<T> }\nlet a: (Float): Any = make<Any>()\nlet b: (Int): Any = a\nlet c: (Int): Any = make<Float>()\n[b(3), c(3)]",
        "[3, 3.0]",
    );
    value(
        "fn shown<T>(x: T): Any { x }\nfn make<T>(): (T): Any { shown<Any> }\nlet b: (Int): Any = make<Float>()\nb(3)",
        "3",
    );
    value(
        "fn shown<T>(x: T): Any { x }\nlet f: (Int): Any = shown<Float | Int>\nf(3)",
        "3",
    );
}

#[test]
fn returning_a_callback_from_a_generic_function_preserves_its_instance() {
    value(
        "fn id<T>(x: T): T { x }\nfn make<T>(): { f: (T): T } { { f = id<T> } }\nlet g: { f: (Int): Float } = make<Float>()\ng.f(3) + 1.0",
        "4.0",
    );
    value(
        "fn id<T>(x: T): T { x }\nfn make<T>(_unused: T): (T): T { id<T> }\nlet f: (Int): Float = make(0.5)\nf(3) + 1.0",
        "4.0",
    );
}

#[test]
fn callback_branches_keep_the_conversion_of_the_selected_function() {
    let source = "fn id<T>(x: T): T { x }
                  fn addOne(x: Int): Float { x + 1 }
                  let f: (Int): Float = if true { id<Float> } else { addOne }
                  f(3) + 1.0";
    value(source, "4.0");
    value(&source.replace("if true", "if false"), "5.0");
    rejects(
        "fn id<T>(x: T): T { x }\nlet f: (Int): Float = id<Float>\nf(10 ** 400)",
        "too large to convert to a float",
    );
}
