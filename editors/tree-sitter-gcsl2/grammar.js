// The editor grammar groups tokens for highlighting and remains useful on
// incomplete input. The language parser defines statements and expressions.

module.exports = grammar({
  name: "gcsl2",

  extras: ($) => [/[\t\v\f \u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]/, $.comment],
  word: ($) => $.identifier,

  externals: ($) => [
    $.string_tag,
    $.raw_string_tag,
    $.string_open,
    $.raw_string_open,
    $.string_content,
    $.escape_sequence,
    $.interpolation_open,
    $.string_close,
    $.type_keyword,
    $.impl_keyword,
    $.trait_keyword,
    $.import_keyword,
    $.default_keyword,
    $.extern_keyword,
    $.static_keyword,
    $.defkind_keyword,
    $.property_keyword,
    $.repeated_keyword,
    $._recovering,
  ],

  rules: {
    source_file: ($) => repeat($._part),

    _part: ($) =>
      choice(
        $.function_header,
        $.binding_header,
        $.type_header,
        $.impl_header,
        $.extern_keyword,
        $.static_keyword,
        $.kind_header,
        $.property_header,
        $.trait_body,
        $.import_header,
        $.type_annotation,
        $.member_access,
        $.block,
        $.parenthesized,
        $.bracketed,
        $.attribute,
        $.string,
        $.raw_string,
        $.boolean,
        $.none,
        $.integer,
        $.float,
        $.keyword,
        $.operator,
        $.punctuation,
        $._name,
        $._line_break,
      ),

    function_header: ($) => prec.right(seq("fn", optional(field("name", $._name)))),
    binding_header: ($) =>
      prec.right(choice(
        seq("let", optional("mut"), optional(field("name", $._name))),
        seq("mut", optional(field("name", $._name))),
      )),
    type_header: ($) => seq($.type_keyword, field("name", $._name)),
    impl_header: ($) =>
      prec.right(seq(optional($.default_keyword), $.impl_keyword, optional(field("type", $._name)))),
    kind_header: ($) => seq($.defkind_keyword, field("name", $._name)),
    property_header: ($) => seq($.property_keyword, optional($.repeated_keyword), field("name", $._name)),
    trait_body: ($) => seq($.trait_keyword, $.block),
    import_header: ($) =>
      seq($.import_keyword, choice($._name, $.string, $.raw_string, "*")),
    type_annotation: ($) => prec(1, seq(":", field("type", $._name))),
    member_access: ($) => prec(1, seq(choice(".", "?.", "::"), field("name", $._name))),

    block: ($) => seq("{", repeat($._part), "}"),
    parenthesized: ($) => seq("(", repeat($._part), ")"),
    bracketed: ($) => seq("[", repeat($._part), "]"),
    attribute: ($) => seq("#[", repeat($._part), "]"),
    interpolation: ($) => seq($.interpolation_open, repeat($._part), alias("}", $.interpolation_close)),

    string: ($) =>
      seq(optional($.string_tag), $.string_open, repeat(choice($.string_content, $.escape_sequence, $.interpolation)), $.string_close),
    raw_string: ($) => seq($.raw_string_tag, $.raw_string_open, repeat($.string_content), $.string_close),

    _name: ($) => choice($.identifier, $.quoted_identifier),
    identifier: (_) => /[A-Za-z_][A-Za-z0-9_+\-]*/,
    quoted_identifier: (_) => /`[^`\r\n]*`?/,
    comment: (_) => /#([^\[\r\n][^\r\n]*)?/,
    _line_break: (_) => /\r\n|[\r\n]/,

    integer: (_) => /[0-9][A-Za-z0-9_]*/,
    float: (_) => /[0-9][0-9_]*(\.[0-9][0-9_]*([eE][+-]?[0-9][0-9_]*)?|[eE][+-]?[0-9][0-9_]*)[A-Za-z0-9_]*/,
    boolean: (_) => choice("true", "false"),
    none: (_) => "none",

    keyword: (_) => choice(
      "and", "or", "not", "if", "else", "for", "in", "while", "match", "break",
      "continue", "is", "return", "this", "typeof", "try", "catch", "throw", "abort", "assert",
    ),
    operator: (_) => choice(
      "+", "-", "*", "**", "/", "//", "%", "=", "==", "!=", "<", "<=", ">", ">=",
      ":=", "+=", "-=", "*=", "**=", "/=", "//=", "%=", "..", "..=", "...", "|", "=>",
      "->", "?", "??",
    ),
    punctuation: (_) => choice(":", ";", ",", ".", "?.", "::", "@", "$", "\\"),
  },
});
