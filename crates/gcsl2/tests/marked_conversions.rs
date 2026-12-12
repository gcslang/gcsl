//! An explicit nominal alternative takes precedence over converting a
//! value's underlying payload for another member of the union.

use gcsl2::diagnostics::{Color, render};
use gcsl2::{SourceMap, run};

fn check(source: &str, expected: &str) {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", source);
    assert!(
        outcome.diagnostics.is_empty(),
        "{source}\n{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
    assert_eq!(outcome.value.unwrap().to_string(), expected, "{source}");
}

#[test]
fn nominal_choices_survive_ascription_generic_results_and_erased_inputs() {
    check(
        r#"type V = distinct Int
type Choice = V | Float
fn pass(x: Choice): Any { x }
fn via<T: Choice>(x: T): Choice { x }
fn viaAny(x: Any): Any { if x is V { pass(x) } else { false } }
let alias: Choice = V{ 3 }
let plain: Int = V{ 5 }
[alias, pass(V{ 1 }), via(V{ 2 }), viaAny(V{ 4 }), pass(42), plain]"#,
        "[V{ 3 }, V{ 1 }, V{ 2 }, V{ 4 }, 42.0, 5]",
    );
    check(
        r#"type V = distinct Int
fn make(x: Bool) { if x { V{ 1 } } else { 2.0 } }
fn pass(x: typeof make(true)): Any { x }
[pass(make(true)), pass(make(false))]"#,
        "[V{ 1 }, 2.0]",
    );
}

#[test]
fn only_the_alternatives_the_union_keeps_retain_their_marks() {
    check(
        r#"type V = distinct Int
type W = distinct Int
fn pass(x: V | W): V | Float { x }
fn back(x: V | W): V | Int { x }
[pass(V{ 1 }), pass(W{ 2 }), back(V{ 1 }), back(W{ 2 })]"#,
        "[V{ 1 }, 2.0, V{ 1 }, 2]",
    );
    check(
        r#"type V = distinct { x: Int; extra: Int }
type Either = V | { x: Float }
fn pass(x: Either): Any { x }
fn plain(x: { x: Float }): Any { x }
let sample = V{ x = 1; extra = 2 }
[pass(sample), plain(sample), pass({ x = 2 })]"#,
        "[V{ x = 1; extra = 2 }, { x = 1.0 }, { x = 2.0 }]",
    );
}

#[test]
fn a_competing_float_does_not_overflow_a_marked_integer() {
    check(
        r#"type V = distinct Int
fn pass(x: V | Float): Bool { x is V }
pass(V{ 10 ** 400 })"#,
        "true",
    );
}

#[test]
fn enum_families_and_members_win_over_structural_projections() {
    check(
        r#"type Choice = enum { [String]: Int }
type Choice::K = { x: Int }
fn pass(x: Choice | { x: Float }): Any { x }
fn passK(x: Choice::K | { x: Float }): Any { x }
[pass(Choice::K{ x = 1 }), passK(Choice::K{ x = 2 }), pass({ x = 3 })]"#,
        "[Choice::K{ x = 1 }, Choice::K{ x = 2 }, { x = 3.0 }]",
    );
}

#[test]
fn a_marked_list_never_needs_its_length_for_a_competing_tuple() {
    check(
        r#"type V = distinct List<Int>
fn pass(x: V | [Float, Float]): Any { x }
fn bad(): Int { abort "tail" }
let tail = [1, bad()].filter(x => x > 0)
[pass(V{ tail }) is V, pass(V{ [1, 2] }), pass([1, 2])]"#,
        "[true, V{ [1, 2] }, [1.0, 2.0]]",
    );
}

#[test]
fn comparable_dispatches_to_the_named_implementation_even_through_lists() {
    check(
        r#"type Version = distinct String
impl Comparable for Version {
    fn compare(other: Version): Int { (this: String).len() - (other: String).len() }
}
let xs = [Version{ "a long version" }, Version{ "tiny" }]
[xs.sort(), xs.min(), xs.max(), xs[0] < xs[1]]"#,
        r#"[[Version{ "tiny" }, Version{ "a long version" }], Version{ "tiny" }, Version{ "a long version" }, false]"#,
    );
    check(
        r#"type Rank = distinct { n: Int }
impl Comparable for Rank { fn compare(other: This): Int { other.n - this.n } }
let xs = [{ n = 1; id = "a" }, { n = 3; id = "b" }, { n = 3; id = "c" }]
xs.sort(x => Rank{ n = x.n }).map(x => x.id)"#,
        r#"["b", "c", "a"]"#,
    );
}

#[test]
fn the_selected_comparison_can_throw() {
    check(
        r#"type Rank = distinct { n: Int }
impl Comparable for Rank {
    fn compare(_other: This): Int { throw "comparison" }
}
let xs = [Rank{ n = 2 }, Rank{ n = 1 }]
try xs.sort()[0] catch err { else => err.message() }"#,
        r#""comparison""#,
    );
}
