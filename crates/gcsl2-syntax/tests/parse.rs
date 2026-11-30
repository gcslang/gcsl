//! Parsing whole inputs: the tree built and the diagnostics reported.

use gcsl2_diagnostics::{Color, SourceMap, render};
use gcsl2_syntax::{MAX_NESTING, parse};

/// The tree and rendered diagnostics for `text`, checking on the way that
/// the tree holds the input exactly.
fn describe(text: &str) -> String {
    let mut sources = SourceMap::new();
    let file = sources.add("input", text);
    let parse = parse(file, text);
    let tree = parse.syntax();
    assert_eq!(
        tree.text().to_string(),
        text,
        "the tree must hold the input exactly"
    );

    let mut out = format!("{tree:#?}");
    let diagnostics = render(parse.diagnostics(), &sources, Color::Never);
    if !diagnostics.is_empty() {
        out.push('\n');
        out.push_str(&diagnostics);
    }
    out
}

macro_rules! cases {
    ($($name:ident: $text:expr,)*) => {
        $(
            #[test]
            fn $name() {
                insta::assert_snapshot!(describe($text));
            }
        )*
    };
}

cases! {
    integer: "42",
    float: "1.5e3",
    booleans: "true == false",
    comments_are_kept_as_trivia: "# leading\n1 + # between\n2 # trailing",
    property_where_an_expression_belongs: "#[x] 1",
    whitespace_is_kept: "  1 +\n 2  ",
    precedence: "1 + 2 * 3 - 4 / 5",
    left_grouping: "1 - 2 - 3",
    power_groups_right: "2 ** 3 ** 2",
    power_binds_tighter_than_negation: "-2 ** 2",
    negative_exponent: "2 ** -1",
    parentheses: "(1 + 2) * 3",
    comparison: "1 + 1 < 3",
    comparison_chain: "0 <= 5 < 10",
    chain_pointing_both_ways: "1 < 2 > 0",
    chain_of_equalities: "1 == 1 == 1",
    logical_precedence: "not true or false and true",
    not_binds_looser_than_comparison: "not 1 == 2",
    missing_operand_after_not: "not",
    empty_input: "",
    missing_right_operand: "1 +",
    unclosed_parenthesis: "(1 + 2",
    junk_before_close: "(1 + 2 3)",
    missing_operator: "1 2",
    unspaced_operator: "1+2",
    operator_spaced_on_one_side: "2 **10 // 3",
    hyphenated_name: "total-count",
    stray_close: ")",
    doubled_operator: "1 +* 2",
    unknown_character: "1 + $",
    assignment_instead_of_comparison: "1 = 1",
    name: "x + 1",
    malformed_separators: "1__0 + _1 + 1_",
    leading_zero: "007",
    bad_suffix: "1foo",
    missing_negated_operand: "-",
}

#[test]
fn deep_parentheses_are_refused_without_overflowing() {
    let depth = 100_000;
    let text = format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
    let parse = parse_text(&text);
    assert_eq!(nesting_errors(&parse), 1);
}

#[test]
fn deep_negation_is_refused_without_overflowing() {
    let text = format!("{}1", "-".repeat(100_000));
    assert_eq!(nesting_errors(&parse_text(&text)), 1);
}

#[test]
fn long_operator_chains_are_refused_without_overflowing() {
    let text = vec!["1"; 100_000].join(" + ");
    assert_eq!(nesting_errors(&parse_text(&text)), 1);
}

#[test]
fn long_right_grouping_chains_are_refused_without_overflowing() {
    let text = vec!["2"; 100_000].join(" ** ");
    assert_eq!(nesting_errors(&parse_text(&text)), 1);
}

#[test]
fn nesting_up_to_the_limit_is_accepted() {
    // The root and the literal take a level each.
    let depth = MAX_NESTING as usize - 2;
    let text = format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
    assert!(parse_text(&text).diagnostics().is_empty());
}

fn parse_text(text: &str) -> gcsl2_syntax::Parse {
    let mut sources = SourceMap::new();
    let file = sources.add("input", text);
    let parse = parse(file, text);
    assert_eq!(parse.syntax().text().to_string(), text);
    parse
}

fn nesting_errors(parse: &gcsl2_syntax::Parse) -> usize {
    assert!(
        !parse.diagnostics().is_empty(),
        "deep input must be refused"
    );
    assert!(
        parse
            .diagnostics()
            .iter()
            .all(|d| d.message == "this expression is nested too deeply"),
        "{:?}",
        parse.diagnostics()
    );
    parse.diagnostics().len()
}
