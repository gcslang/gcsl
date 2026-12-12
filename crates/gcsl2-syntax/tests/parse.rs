//! Parsing whole inputs: the tree built and the diagnostics reported.

use gcsl2_diagnostics::{Color, SourceMap, render};
use gcsl2_syntax::{MAX_NESTING, PARSE_STACK, parse};

/// The tree and rendered diagnostics for `text`, checking on the way that
/// the tree holds the input exactly.
fn describe(text: &str) -> String {
    let mut sources = SourceMap::new();
    let file = sources.add("input", text);
    let parse = parse(file, text);
    let tree = parse.syntax();
    let place = |import: gcsl2_syntax::ast::Import| import.syntax().text_range();
    assert!(
        parse.imports().map(place).eq(tree
            .descendants()
            .filter_map(gcsl2_syntax::ast::Import::cast)
            .map(place)),
        "the import iterator must include nested and recovered imports in source order"
    );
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
    chain_of_operators_that_group_to_the_left: "a + b - c * d * e + f",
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
    unknown_character: "1 + ~",
    assignment_instead_of_comparison: "1 = 1",
    name: "x + 1",
    malformed_separators: "1__0 + _1 + 1_",
    leading_zero: "007",
    bad_suffix: "1foo",
    missing_negated_operand: "-",

    // Statements.
    statements_on_lines: "let x = 1\ny = x + 2\ny",
    semicolons_separate_statements: "a = 1; b = 2;",
    commas_do_not_separate_statements: "{ a = 1, b = 2 }",
    missing_separator: "x = 1 y = 2",
    mutable_bindings: "let mut x = 1\nx := 2\nx += 3\nmut y = 4",
    type_annotation: "let x: Int = 1",
    let_without_name: "let = 1",
    binding_without_value: "x =",
    unspaced_equals: "x=1",
    name_running_into_equals: "x+= 1",
    unspaced_assignment: "x:=1",

    // Blocks, fields and spreads.
    block: "{ a = 1; let b = 2 }",
    nested_blocks: "{ { 1 } }",
    spread: "{ ...base; version = 2 }",
    field_access: "a.b.c ** 2",
    field_access_on_a_new_line: "x = a\n  .b",
    chain_with_a_dot_starting_each_line: "packages\n    .filter(p => p.enabled)\n    ?.map(p => p.name)",
    dot_ending_a_line: "obj.\nfoo()",
    dot_ending_a_line_before_spaces_and_a_comment: "obj.  \n    foo\nobj. # c\n    `q`",
    question_dot_ending_a_line: "obj?.\nfoo",
    dot_ending_a_line_before_a_computed_name: "obj.\n$key",
    dot_ending_a_line_before_a_binding: "obj.\nfoo = 1",
    dot_ending_a_line_continued_by_a_backslash: "obj. \\\nfoo",
    dot_alone_on_a_line: "obj\n.\nfoo",
    dot_ending_a_line_in_arguments: "f(\n    obj.\n    other,\n)",
    dot_ending_a_line_in_a_list: "[obj.\nfoo, 2]",
    dot_ending_a_line_in_parentheses: "(obj.\nfoo)",
    dot_ending_a_line_in_an_index: "xs[obj.\nfoo]",
    dot_ending_a_line_in_an_interpolation: "\"{obj.\nfoo}\"",
    dot_ending_a_line_in_a_block: "x = {\n    obj.\n    foo\n}",
    path_ending_a_line: "Toolchain::\nC",
    path_ending_a_line_in_a_type: "fn f(x: Toolchain::\nC) { 1 }",
    path_ending_a_line_in_a_type_declaration: "type Toolchain::\nC = Int",
    path_continued_on_the_next_line: "Toolchain\n    ::C",
    path_at_the_end_of_the_input: "Toolchain:: ",
    missing_field_name: "a.1",
    unclosed_block: "{ a = 1",
    stray_close_brace: "}",

    // Line breaks.
    line_ending_with_an_operator_continues: "x = 1 +\n  2",
    line_starting_with_an_operator_continues: "x = 1\n  * 2",
    line_starting_with_minus_starts_a_statement: "x = 1\n- 2",
    line_starting_with_plus_is_reported: "x = 1\n+ 2",
    line_breaks_inside_parentheses_are_ignored: "x = (1\n+ 2)",
    line_breaks_inside_a_block_in_parentheses_count: "x = ({\n  a = 1\n  b = 2\n})",
    equals_on_the_next_line: "x\n  = 1",
    backslash_continues_a_line: "x = 1 \\ # why\n+ 2",
    backslash_before_more_on_its_line: "x = 1 \\ 2",
    backslash_at_the_end_of_the_input: "x = 1 \\",

    // Names.
    names_in_backticks: "`rust-1.83` = 1\n`let`",
    unclosed_backtick: "`abc = 1",
    empty_backticks: "`` = 1",
    computed_name: "x = $y",

    // Strings.
    string: r#""hello""#,
    string_with_interpolation: r#""a{x + 1}b""#,
    raw_string: r#"r"a\q{b}""#,
    tagged_string: r#"sh"{x}""#,
    multi_line_string: "\"\"\"\n  a\n  \"\"\"",
    string_inside_an_interpolation: r#""{"in"}""#,
    unknown_escape: r#""a\qb""#,
    malformed_unicode_escape: r#""\u{110000}""#,
    lone_closing_brace: r#""a}b""#,
    unclosed_string: r#"x = "abc"#,
    unclosed_interpolation: r#""a{x""#,
    empty_interpolation: r#""{}""#,
    closing_quotes_outnumber_opening: r#""""a"""""#,
    string_needs_a_space_after_an_operator: r#"x = "a" +"b""#,

    // Control flow.
    none: "none",
    if_else_chain: "if a { 1 } else if b { 2 } else { 3 }",
    if_without_else: "if a { x := 1 }",
    if_without_a_condition: "if { 1 }",
    if_without_a_body: "if a 1",
    else_on_the_next_line: "if a {\n  1\n}\nelse {\n  2\n}",
    a_brace_after_the_condition_starts_the_body: "if a == {} { 1 }",
    braces_in_parentheses_in_a_condition: "if (a == {}) { 1 }",
    is_a_type: "x is Int",
    is_a_union_of_literals: r#"x is "debug" | -1 | none"#,
    is_an_object_type: "x is { a: Int }",
    generic_and_optional_types: "let x: List<Int | String>? = none",
    tuple_type: "let p: [Int, \"a\"] = p",
    callable_types: "let f: (Int, Int): Int = g; let h: () -> Int = g",
    callable_result_is_a_union: "let f: (Int): Int | None = g",
    type_in_parentheses: "let f: ((Int): Int)? = none",
    object_type_on_lines: "let s: {\n  width: Int\n  height: Int\n} = s",
    object_type_with_commas: "let s: { a: Int, b: Int } = s",
    object_type_after_a_condition: "if x is { a: Int } { 1 }",
    unclosed_type_arguments: "let x: List<Int = 1",
    fn_definition: "fn area(width: Int, height: Int = 2): Int { width * height }",
    fn_with_effects: "fn f() -> { 1 }\nfn g() -> Int { 1 }\nfn h() -> { a: Int } { { a = 1 } }",
    fn_parameters: "fn f(escaping g: (Int): Int, ...rest: Int, [a, b] = [1, 2]) { a }",
    calls: "f(1, name = 2, ...xs)(3)",
    call_on_the_next_line_is_a_new_statement: "f\n(1)",
    trailing_block: "retry(3) { fetch() }",
    trailing_block_with_parameters: "each(xs) { x => x * 2 }\nfold(xs) { (a, b) => a + b }",
    no_trailing_block_after_a_condition: "if f(x) { 1 }",
    trailing_block_on_the_next_line: "f(x)\n{ 1 }",
    lambdas: "let f = x => x * 2\nlet g = (a, b) => { a + b }\nlet h = () => 1",
    lambda_with_an_assignment_body: "each(xs, x => total += x)",
    lambda_whose_parentheses_close_with_a_bracket: "(]=>",
    lambda_whose_default_takes_its_arrow: "(a = {) ) => x",
    trailing_block_whose_default_takes_its_arrow: "f() { (a = {) ) => x }",
    escaping_in_a_callable_type: "let f: (escaping (Int): Int, Int): Int = g",
    parenthesized_expression_is_not_a_lambda: "(a, b)",
    return_with_and_without_a_value: "fn f() { return\n}\nfn g() { return 1 }",
    this: "this.width",
    is_after_a_comparison: "a < b is Bool",

    // Lists and ranges.
    list: "[1, x, ...rest,]",
    list_across_lines: "[\n  1,\n  2,\n]",
    list_missing_a_comma: "[1 2]",
    list_with_a_semicolon: "[1; 2]",
    unclosed_list: "[1, 2",
    index: "xs[0][-1]",
    slices: "xs[1..3]; xs[2..]; xs[..2]; xs[..=2]; xs[..]",
    index_on_the_next_line_is_a_list: "x = xs\n[0]",
    range: "0..n + 1",
    inclusive_range_without_an_end: "xs[1..=]",
    open_range_outside_an_index: "x = 1..",
    range_of_a_range: "1..2..3",
    in_and_not_in: "a in xs and b not in ys",
    in_after_a_comparison: "a == b in xs",

    // `match`.
    match_arms: "match x {\n  Int | None => 1\n  \"a\" => { 2 }; else => 3\n}",
    match_arms_separated_by_commas: "match x { Int => 1, else => 2 }",
    match_arm_without_an_arrow: "match x { Int 1 }",
    match_arm_without_a_type: "match x { => 1 }",
    match_arm_that_assigns: "match x { Int => n += 1 }",
    match_without_braces: "match x",

    // Loops.
    for_loop: "for x in xs { x }",
    for_with_two_names_and_a_filter: "for i, x in xs if i > 0 { break; continue }",
    for_without_in: "for x xs { x }",
    for_over_a_brace: "for x in { a = 1 } { x }",
    while_loop: "while n > 0 { n -= 1 }",
    break_with_a_value: "for x in xs { break 1 }",

    // Patterns.
    object_pattern: "let { name; version } = pkg",
    object_pattern_across_lines: "let {\n  name\n  version\n} = pkg",
    object_pattern_with_commas: "let { name, version } = pkg",
    object_pattern_renaming_a_field: "let { name: n } = pkg",
    list_pattern: "let [first, [a, b], ...rest] = xs",
    rest_before_the_end: "let [...rest, last] = xs",
    two_rests: "let [...a, ...b] = xs",
    patterns_in_for: "for [a, b] in pairs { a }; for i, { name } in pkgs { name }",

    // Named types.
    type_alias: "type Size = { width: Int; height: Int }",
    type_with_parameters: "type Pair<A, B: Int> = { first: A; second: B }",
    private_type: "let type Size = Int",
    type_as_an_ordinary_name: "type = \"git\"\nx = type + 1\ny = type[0]",
    distinct_type: "type Version = distinct String",
    enum_and_member: "type Toolchain = enum { [String]: Int }\ntype Toolchain::C = { root: Int }",
    implicit_enum_without_a_bound: "type Problem = enum implicit\nx = 1",
    sealed_type: "type Version = sealed distinct String",
    enum_bound_by_a_trait: "type Shape = enum trait { fn area(): Float }\nx = 1",
    generic_definition: "fn ensure<T: { jobs: Int }, U>(pkg: T): T { pkg }",
    type_arguments: "f<Int>(x)\nList<Int | String>",
    comparison_without_spaces_is_not_type_arguments: "a<b",
    typed_values: "Version{ \"1.3\" }\nToolchain::C{ root = 1 }\nPair<Int, Int>{ first = 1; second = 2 }",
    types_as_values: "f(type { width: Int })\ng(type [Int, Int])\nh(Int | String)",
    typeof_in_an_expression_and_a_type: "let copy: typeof config = config\ntypeof config.jobs == typeof x",
    ascription: "(x: Int)\n(f: (Int): Int)",
    catch_all_and_spread_in_object_types: "let t: { best: Int; [String]: Int; ...T } = x",
    keyed_and_computed_fields: "[80] = \"http\"\n$name = 1\nx = ports[80]\ny = obj.$key",
    list_pattern_without_let_is_not_a_key: "[a, b] = pair",
    computed_definition_name: "fn $name() { 1 }",
    member_in_a_match: "match t { Toolchain::C => 1; else => 2 }",
    trait_with_a_default_method: "type Ordered = trait {\n    fn compare(other: This): Int\n    fn max(other: This): This { this }\n}",
    imports: "import libs/helpers\nimport libs/helpers as h\nimport join, split as cut from libs/helpers\nimport * from \"github.com/gcslib/ppk\"\nexport \"../tools/gen\"",
    import_of_a_dotted_directory: "import pkgs/net.busybox.busybox",
    import_of_a_kind_and_of_members: "import build@libpeios, Toolchain::* from \"github.com/peios/sdk\"",
    import_in_a_block: "x = { import libs/helpers; helpers.join }",
    import_as_an_ordinary_name: "import = 1\nx = import(2)\nexport.x",
    import_without_a_path: "import\nx = 1",
    import_without_from: "import join split",
    import_of_no_names_yet_from_a_path: "import from libs/helpers\nexport from \"./util.gcsl\"",
    import_of_the_name_from: "import from from lib\nimport from as f, x from lib\nimport from, x from lib",
    import_from_and_nothing_after: "import from\nimport from  # a comment\nx = 1",
    import_of_from_and_a_path_on_the_next_line: "import from\nlib",
    dotted_declarations: "dev.peios.installerd = \"hello\"\nlet dev.peios.kernel: String = \"there\"\nfn dev.peios.build() { 1 }\ntype dev.peios.Version = String",
    dotted_type: "x: util.Version = y\nf: (util.Toolchain::C) -> Int = g",
    value_of_a_type_read_through_fields: "a = util.Version{ \"1\" }\nb = util.Toolchain::C\nc = obj.field\nif x.y { 1 }",
    private_definition: "let fn helper() { 1 }",
    impl_of_a_trait: "impl ToString for Version {\n    fn toString(): String { \"v\" }\n}",
    impl_with_type_parameters_and_a_static_fn: "impl<T> List<T> {\n    static fn empty(): List<T> { [] }\n    fn first(): T { this[0] }\n}",
    impl_for_an_object_type: "impl Describe for { [Any]: Any } { fn describe(): String { \"x\" } }",
    impl_as_an_ordinary_name: "impl = 1\nx = impl{ 1 }\ny = impl[0]",
    default_impl: "default impl<T> Iterable<T> for Iterator<T> {\n    fn iterate(): Iterator<T> { this }\n}",
    default_as_an_ordinary_name: "default = 1\nx = default + 1\nf(default)\ndefault impl = 2",
    default_on_the_line_above_an_impl: "default\nimpl Debug for Version { fn debugString(): String { \"v\" } }",
    generic_trait: "type Index<Key, Value> = trait { fn at(key: Key): Value }",
    impl_without_a_body: "impl Version",
    statement_in_an_impl: "impl Version {\n    x = 1\n    fn a() { 1 }\n}",
    static_fn_outside_an_impl: "static fn parse() { 1 }",

    // `extern` declarations, and the result's type after `->` in a trait.
    extern_fns: "extern fn compile(source: String): String\nextern fn boot(image: String) -> Vm throws Error::BootFailed\nlet extern fn handle(n: Int): Handle",
    extern_fn_that_gives_an_empty_object: "extern fn write(text: String) -> {}\nx = 1",
    extern_fn_with_a_body: "extern fn f(): Int { 1 }\nx = 1",
    extern_fn_before_a_block_on_the_next_line: "extern fn f(): Int\n{ x = 1 }",
    extern_fn_in_an_impl: "impl Writer for Handle {\n    extern fn write(text: String) -> {} throws Error::Io\n    fn twice(text: String) -> {} { this.write(text) }\n}",
    extern_types: "extern type Vm\nlet extern type Handle\nx = 1",
    extern_type_with_a_meaning: "extern type Vm = Int\nx = 1",
    extern_as_an_ordinary_name: "extern = 1\ny = extern(x)\nz = extern.type",
    extern_alone_on_its_line: "extern\nfn f() { 1 }\nextern\ntype T = Int",
    extern_before_a_declaration_ends_an_unclosed_call: "let x = f(1,\nextern fn g(): Int\nlet y = 2",
    trait_member_that_gives_an_empty_object: "type Writer = trait {\n    fn write(text: String) -> {}\n    fn log(x: Any) -> {} { this.write(\"x\") }\n    fn read() -> { a: Int }\n}",

    // Failure.
    throw_in_a_default: "let port = config.port ?? throw \"no port set\"",
    throw_with_a_cause: "throw \"building {name}\" from err",
    try_with_a_fallback_that_extends: "try a + b catch c + d",
    try_without_a_catch: "result = try parse(text)",
    catch_on_the_next_line: "port = try parse(text)\n    catch 80",
    catch_with_arms: "config = try load(path) catch err {\n    Error::NotFound => defaults\n    else => throw err\n}",
    catch_with_a_block: "value = try expensive() catch { fallback() }",
    catch_name_then_brace_on_the_next_line: "x = try a catch b\n{ c }",
    try_in_a_condition: "if try a catch b { 1 }",
    assert_with_a_message: "assert vm.cpus == 4, \"the VM has the wrong number of CPUs\"",
    assert_in_a_call: "f(assert x, y)",
    throws_on_a_definition: "fn load(path: String): Config throws Error::NotFound | Error::Parse { 1 }",
    throws_without_a_result: "fn check() throws Error::Bad { 1 }",
    throws_in_a_callable_type: "let f: (String): Int throws Error::Parse = parse",
    from_and_throws_are_names_elsewhere: "from = 1\nthrows = from",
    throw_without_a_value: "throw",

    // Unfinished code, with more after it: each loses at most itself.
    unclosed_call_before_a_closing_brace: "fn first() {\n    let x = compute(1,\n}\n\nfn second() { 2 }",
    unclosed_call_before_a_declaration: "let x = compute(1,\nfn second() { 2 }\nlet y = 3",
    unclosed_call_before_a_dedented_line: "fn first() {\n    let x = f(1, 2\n    y = 3\n}",
    unclosed_call_over_lines: "let x = f(\n    a,\n    b\nlet y = 2",
    unclosed_list_before_a_declaration: "let xs = [1, 2,\nfn second() { 2 }\nlet y = 3",
    unclosed_list_before_a_closing_brace: "fn first() {\n    let xs = [1, 2\n}\nfn second() { 2 }",
    unclosed_object_before_a_declaration: "let o = {\n    a = 1\nfn second() { 2 }\nlet y = 3",
    unclosed_index_before_a_declaration: "let x = xs[\nlet y = 2",
    unclosed_parentheses_before_a_statement: "fn first() {\n    let x = (1 + 2\n    let y = 2\n}",
    unclosed_parameters_before_a_declaration: "fn first(a: Int, b\nfn second() { 2 }\nlet y = 3",
    unclosed_parameters_alone: "fn first(\nfn second() { 2 }",
    unclosed_type_arguments_before_a_declaration: "let x: List<Int\nfn second() { 2 }\nlet y = 3",
    unclosed_type_in_parentheses_before_a_declaration: "let x: (Int, String\nfn second() { 2 }",
    unclosed_object_type_before_a_declaration: "let x: { a: Int\nfn second() { 2 }",
    unclosed_type_declaration_before_a_declaration: "type T = {\nfn second() { 2 }",
    unclosed_string_before_a_declaration: "let s = \"abc\nfn second() { 2 }",
    unclosed_string_before_strings: "let s = \"abc + f(\"y\")\nlet t = \"u\"",
    unclosed_interpolation_before_a_declaration: "let s = \"abc {x + 1\nfn second() { 2 }",
    unclosed_match_arm_before_a_declaration: "fn first() {\n    match x {\n        1 =>\n}\nfn second() { 2 }",
    match_without_arms_before_a_closing_brace: "fn first() {\n    let y = match x\n}\nfn second() { 2 }",
    if_without_a_body_before_a_declaration: "if x\nfn second() { 2 }",
    lambda_without_a_body_before_a_declaration: "let f = (a, b) =>\nfn second() { 2 }",
    operator_without_an_operand_before_a_declaration: "let y = 1 +\nfn second() { 2 }",
    field_without_a_name_before_a_declaration: "let y = obj.\nfn second() { 2 }",
    field_without_a_name_before_a_statement: "fn first() {\n    obj.\n    let z = 3\n}",
    field_without_a_name_before_an_import: "let y = obj.\nimport a from libs/b",
    binding_without_a_value_before_a_declaration: "let y =\nfn second() { 2 }",
    result_without_a_type_before_a_declaration: "fn first() ->\nfn second() { 2 }",
    wrong_closer_inside_a_block: "fn first() {\n    let x = compute(1, 2]\n    let y = 2\n}\nfn second() { 2 }",
    wrong_closers_in_nested_calls: "fn first() {\n    f(a, g(b, ]\n}\nfn second() { 2 }",
    closer_of_an_enclosing_bracket_in_an_interpolation: "f(\"a{x)\")",
    return_on_a_dedented_line: "fn f() {\n    let x = g(1, 2\n    return 3\n}",
}

#[test]
fn parallel_is_contextual_and_recovers_at_the_next_declaration() {
    use gcsl2_syntax::ast::Expr;
    let parsed = parse_text(
        "let parallel = true
let previous = parallel
{ ordinary = 3 }
let constructed = parallel{ x = 1 }
if parallel { parallel { x = 1; run() } }",
    );
    assert!(
        parsed.diagnostics().is_empty(),
        "{:?}",
        parsed.diagnostics()
    );
    let branches = parsed
        .syntax()
        .descendants()
        .filter_map(|node| match Expr::cast(node)? {
            Expr::Parallel(branch) => Some(branch),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].keyword().unwrap().text(), "parallel");
    assert_eq!(branches[0].block().unwrap().statements().count(), 2);

    let parsed = parse_text("parallel { broken = }\nlet after = 3");
    assert_eq!(parsed.diagnostics().len(), 1);
    assert_eq!(parsed.syntax().children().count(), 2);
}

#[test]
fn abort_parses_and_recovers_at_the_closing_brace() {
    let text = "fn stop() { abort }\nfn choose() { if test { abort \"why\" } else { 1 } }";
    let parsed = parse(SourceMap::new().add("input", text), text);
    assert_eq!(parsed.syntax().text().to_string(), text);
    assert_eq!(parsed.diagnostics().len(), 1);
    let aborts: Vec<_> = parsed
        .syntax()
        .descendants()
        .filter(|node| node.kind() == gcsl2_syntax::SyntaxKind::AbortExpr)
        .map(|node| node.text().to_string())
        .collect();
    assert_eq!(aborts, ["abort ", "abort \"why\""]);
}

#[test]
fn an_extern_provider_recovers_before_the_next_declaration() {
    use gcsl2_syntax::SyntaxKind as K;
    let text = "extern \"builtin\"\nlet x = 7\nextern \"host\" type Handle\nextern \"builtin\" fn stringLength(s: String): Int";
    let parsed = parse(SourceMap::new().add("input", text), text);
    assert_eq!(parsed.syntax().text().to_string(), text);
    assert_eq!(parsed.diagnostics().len(), 1);
    let kinds: Vec<_> = parsed.syntax().children().map(|node| node.kind()).collect();
    assert_eq!(kinds, [K::Error, K::Binding, K::TypeDecl, K::FnDef]);
}

#[test]
fn a_dot_ending_a_line_is_a_field_access_without_a_name() {
    // An editor completing after `obj.`, typed above existing code, finds
    // a field access with its name missing, and the next line a statement
    // of its own.
    use gcsl2_syntax::ast::{Expr, Stmt};
    let parse = parse_text("obj.\nfoo()");
    let statements: Vec<Stmt> = parse.root().statements().collect();
    let [Stmt::Expr(first), Stmt::Expr(second)] = statements.as_slice() else {
        panic!("two statements: {statements:?}");
    };
    let Some(Expr::Field(field)) = first.expr() else {
        panic!("a field access: {first:?}");
    };
    assert!(matches!(field.object(), Some(Expr::Name(_))));
    assert_eq!(field.field(), None);
    assert_eq!(field.computed(), None);
    assert!(matches!(second.expr(), Some(Expr::Call(_))));
}

#[test]
fn spacing_fixes_only_offer_assignments_where_they_parse() {
    for (text, expected) in [
        ("x+=1", &["x += 1", "x+ = 1"][..]),
        ("if-= 2", &["`if` -= 2", "if- = 2"]),
        ("let x+=1", &["let x+ = 1"]),
        ("mut x-=1", &["mut x- = 1"]),
        ("let mut x+=1", &["let mut x+ = 1"]),
        ("dev.field+=1", &["dev.field+ = 1"]),
    ] {
        let parse = parse_text(text);
        let [diagnostic] = parse.diagnostics() else {
            panic!("{text:?}: {:?}", parse.diagnostics());
        };
        assert_eq!(diagnostic.suggestions.len(), expected.len(), "{text}");
        for (suggestion, expected) in diagnostic.suggestions.iter().zip(expected) {
            let [edit] = suggestion.edits.as_slice() else {
                panic!("{text:?}: {suggestion:?}");
            };
            let mut result = text.to_owned();
            result.replace_range(
                std::ops::Range::<usize>::from(edit.span.range),
                &edit.replacement,
            );
            assert_eq!(result, *expected);
            assert!(parse_text(&result).diagnostics().is_empty(), "{result}");
        }
    }
}

#[test]
fn the_fix_for_a_dot_ending_a_line_moves_it_down() {
    use gcsl2_diagnostics::Applicability;
    for (text, fixed) in [
        ("obj.\nfoo()", "obj\n.foo()"),
        ("obj?.  \n    `q`", "obj\n    ?.`q`"),
        ("obj. # c\n\n$key", "obj # c\n\n.$key"),
        ("f(\n    obj.\n    other,\n)", "f(\n    obj\n    .other,\n)"),
        ("Toolchain::\nC", "Toolchain\n::C"),
        ("type Toolchain::\nC = Int", "type Toolchain\n::C = Int"),
    ] {
        let parse = parse_text(text);
        let [diagnostic] = parse.diagnostics() else {
            panic!("one diagnostic for {text:?}: {:?}", parse.diagnostics());
        };
        let [suggestion] = diagnostic.suggestions.as_slice() else {
            panic!("one fix for {text:?}: {diagnostic:?}");
        };
        assert_eq!(suggestion.applicability, Applicability::Possible);
        let mut result = text.to_owned();
        let mut edits = suggestion.edits.clone();
        edits.sort_by_key(|edit| std::cmp::Reverse(edit.span.range.start()));
        for edit in edits {
            result.replace_range(
                std::ops::Range::<usize>::from(edit.span.range),
                &edit.replacement,
            );
        }
        assert_eq!(result, fixed);
        let parse = parse_text(&result);
        assert!(
            parse.diagnostics().is_empty(),
            "{result:?}: {:?}",
            parse.diagnostics()
        );
    }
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
fn long_operator_chains_are_one_node() {
    // Operators that group to the left and bind equally make one node,
    // however many there are, so the chain does not nest.
    for operator in [" + ", " - ", " * ", " and ", " or ", " | "] {
        let text = vec!["x"; 100_000].join(operator);
        let parse = parse_text(&text);
        assert!(parse.diagnostics().is_empty(), "{operator}");
        let root = parse.syntax();
        let chain = root
            .descendants()
            .filter(|node| node.kind() == gcsl2_syntax::SyntaxKind::BinaryExpr)
            .count();
        assert_eq!(chain, 1, "{operator}");
    }
}

#[test]
fn long_right_grouping_chains_do_not_nest() {
    // `**` and `??` group to the right, and a chain of either is one node,
    // as a chain of `+` is.
    for op in [" ** ", " ?? "] {
        let text = vec!["2"; 100_000].join(op);
        assert!(parse_text(&text).diagnostics().is_empty(), "{op}");
    }
}

#[test]
fn deep_blocks_are_refused_without_overflowing() {
    let depth = 100_000;
    let text = format!("{}1{}", "{".repeat(depth), "}".repeat(depth));
    assert_eq!(nesting_errors(&parse_text(&text)), 1);
}

#[test]
fn long_field_chains_are_refused_without_overflowing() {
    let text = format!("a{}", ".b".repeat(100_000));
    assert_eq!(nesting_errors(&parse_text(&text)), 1);
}

#[test]
fn deep_interpolations_are_refused_without_overflowing() {
    let text = "\"{".repeat(100_000);
    assert_eq!(nesting_errors(&parse_text(&text)), 1);
}

#[test]
fn many_statements_do_not_nest() {
    let text = "x = 1\n".repeat(100_000);
    assert!(parse_text(&text).diagnostics().is_empty());
}

#[test]
fn nesting_up_to_the_limit_is_accepted() {
    // The root and the literal take a level each.
    let depth = MAX_NESTING as usize - 2;
    let text = format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
    assert!(parse_text(&text).diagnostics().is_empty());
}

#[test]
fn deepest_nesting_of_every_kind_keeps_to_the_parsers_stack() {
    // Each kind of nesting, to the parser's limit and past it, on a thread
    // with `PARSE_STACK`, and a little for the test's own frames.
    type Form = (&'static str, fn(usize) -> String);
    let forms: [Form; 37] = [
        ("calls never closed", |n| "f(".repeat(n)),
        ("lists never closed", |n| "[".repeat(n)),
        ("blocks never closed", |n| "{".repeat(n)),
        ("calls never closed, ended by a declaration", |n| {
            format!("{}\nfn g() {{ 1 }}", "f(".repeat(n))
        }),
        ("blocks", |n| format!("{}1{}", "{".repeat(n), "}".repeat(n))),
        ("parentheses", |n| {
            format!("{}1{}", "(".repeat(n), ")".repeat(n))
        }),
        ("lambdas", |n| {
            format!("{}1{}", "(x => ".repeat(n), ")".repeat(n))
        }),
        ("ifs", |n| {
            format!("{}1{}", "if true { ".repeat(n), " } else { 2 }".repeat(n))
        }),
        ("else ifs", |n| {
            format!(
                "x = if true {{ 1 }} {}else {{ 2 }}",
                "else if true { 1 } ".repeat(n)
            )
        }),
        ("conditions", |n| {
            format!("{}true{}", "if (".repeat(n), ") { 1 }".repeat(n))
        }),
        ("lists", |n| format!("{}1{}", "[".repeat(n), "]".repeat(n))),
        ("calls", |n| format!("{}1{}", "f(".repeat(n), ")".repeat(n))),
        ("indexes", |n| {
            format!("{}0{}", "x[".repeat(n), "]".repeat(n))
        }),
        ("lambdas given to calls", |n| {
            format!("{}1{}", "f(x => ".repeat(n), ")".repeat(n))
        }),
        ("trailing blocks", |n| {
            format!("{}1{}", "f() { ".repeat(n), " }".repeat(n))
        }),
        ("matches", |n| {
            format!("{}1{}", "match 1 { else => ".repeat(n), " }".repeat(n))
        }),
        ("objects", |n| {
            format!("{}1{}", "{ a = ".repeat(n), " }".repeat(n))
        }),
        ("fields with computed keys", |n| {
            format!("{}1{}", "{ [".repeat(n), "] = 1 }".repeat(n))
        }),
        ("loops", |n| {
            format!("{}1{}", "for i in [1] { ".repeat(n), " }".repeat(n))
        }),
        ("while loops", |n| {
            format!("{}1{}", "while true { ".repeat(n), " }".repeat(n))
        }),
        ("functions", |n| {
            format!("{}1{}", "fn f() { ".repeat(n), " }".repeat(n))
        }),
        ("nots", |n| format!("{}true", "not ".repeat(n))),
        ("typeof", |n| format!("{}1", "typeof ".repeat(n))),
        ("typed values", |n| {
            format!("{}1{}", "A{ ".repeat(n), " }".repeat(n))
        }),
        ("interpolations", |n| {
            format!("{}1{}", "\"{".repeat(n), "}\"".repeat(n))
        }),
        ("ascriptions", |n| {
            format!("{}1{}", "(".repeat(n), ": Int)".repeat(n))
        }),
        ("list types", |n| {
            format!("let x: {}Int{} = 1", "List<".repeat(n), ">".repeat(n))
        }),
        ("object types", |n| {
            format!("let x: {}Int{} = 1", "{ a: ".repeat(n), " }".repeat(n))
        }),
        ("types in parentheses", |n| {
            format!("let x: {}Int{} = 1", "(".repeat(n), ")".repeat(n))
        }),
        ("callable types", |n| {
            format!("let x: {}Int{} = 1", "(".repeat(n), "): Int".repeat(n))
        }),
        ("types given to calls", |n| {
            format!("f<{}Int{}>(1)", "List<".repeat(n), ">".repeat(n))
        }),
        ("tests of types", |n| {
            format!("x is {}Int{}", "List<".repeat(n), ">".repeat(n))
        }),
        ("type declarations", |n| {
            format!("type A = {}Int{}", "{ a: ".repeat(n), " }".repeat(n))
        }),
        ("list patterns", |n| {
            format!("let {}a{} = 1", "[".repeat(n), "]".repeat(n))
        }),
        ("patterns in loops", |n| {
            format!("for {}a{} in [] {{ 1 }}", "[".repeat(n), "]".repeat(n))
        }),
        ("ranges of ranges", |n| vec!["x"; n + 1].join("..")),
        ("optional types", |n| {
            format!("let x: Int{} = 1", " ?".repeat(n))
        }),
    ];
    std::thread::Builder::new()
        .stack_size(PARSE_STACK + 64 * 1024)
        .spawn(move || {
            for (name, form) in forms {
                for depth in [MAX_NESTING as usize, 2 * MAX_NESTING as usize] {
                    let parse = parse_text(&form(depth));
                    if depth > MAX_NESTING as usize {
                        assert!(parse.nested_too_deeply(), "{name} {depth} deep");
                    }
                }
            }
        })
        .expect("the thread starts")
        .join()
        .expect("every form parses");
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

// Kinds and properties: `defkind`, definitions written with their kind,
// `kind@name`, property declarations, and properties put on declarations.
cases! {
    defkind: "defkind test<R>(name: String, body: () -> R) -> R { body() }",
    defkind_private_and_keyed: "let defkind Toolchain<T: Toolchain>(name: String, member: Type<T>, body: Thunk<Def<T>>) { body() }",
    defkind_without_a_body: "defkind test(name: String, body: () -> Int)",
    defkind_is_a_name_elsewhere: "defkind = 1\ndefkind + 1",
    definition_of_a_kind: "test boots() { vm.boot() }",
    definition_of_a_kind_typed_and_ordered: "test boots(n: Int) -> Int throws Error::Parse { n }",
    definition_of_a_kind_unordered: "build app(): Object { compile() }",
    definition_of_a_kind_private: "let test boots() { 1 }",
    definition_of_a_kind_dotted: "package dev.peios.installerd() { 1 }",
    definition_of_a_kind_computed: "test $name() { 1 }",
    definition_of_an_enum_keyed_kind: "Toolchain::C gcc() { 1 }",
    definition_of_a_kind_without_a_body: "test boots()\nx = 1",
    two_names_without_a_bracket_are_not_a_definition: "test boots",
    two_names_on_two_lines_are_not_a_definition: "test\nboots()",
    kinded_name: "test@boots()",
    kinded_name_of_an_enum_member: "toolchains = [Toolchain::C@gcc, Toolchain::Rust@stable]",
    kinded_name_dotted: "package@dev.peios.installerd",
    kinded_field: "lib.test@boots(1)",
    kinded_name_without_a_name: "test@ + 1",
    kinded_name_spaced_is_not_one: "test @boots",
    kinded_name_of_the_plain_kind: "fn@boots()\nf = fn@boots",
    import_of_a_definition_of_a_keyed_kind: "import Toolchain, Toolchain::C@gcc from lib",
    kind_in_backticks_cannot_hold_an_at: "`test@boots` = 1",
    property_declaration: "property timeout(seconds: Int)",
    property_declaration_repeated: "property repeated tag(name: String)",
    property_named_repeated: "property repeated(times: Int)",
    property_declaration_private: "let property slow()",
    property_declaration_with_a_result_and_a_body: "property timeout(seconds: Int): Int { 1 }",
    property_without_parentheses: "property timeout\nx = 1",
    property_is_a_name_elsewhere: "property = 1\nx.property",
    properties_on_a_definition_of_a_kind: "#[timeout(30)] #[tag(\"vm\")] #[tag(\"slow\")]\ntest boots() { 1 }",
    properties_on_their_own_lines: "#[timeout(30)]\n#[slow]\nfn f() { 1 }",
    property_through_a_field: "#[jig.timeout(seconds = 30)] x = 1",
    properties_on_each_declaration: "#[a] let x = 1\n#[a] type T = Int\n#[a] impl T { #[b] fn f() { 1 }; #[c] static y = 2 }\n#[a] extern fn g(): Int\n#[a] defkind k(name: String, body: () -> Int) { body() }\n#[a] property p()",
    properties_on_trait_members: "type T = trait { #[a] fn f(): Int }",
    properties_on_a_member_written_with_its_kind: "impl T { #[a] test check() { 1 } }",
    properties_on_a_statement: "#[x] y := 1",
    properties_on_nothing: "{ #[x] }",
    property_without_a_name: "#[(1)] x = 1",
    property_without_a_closing_bracket: "#[timeout(30) x = 1",
}
