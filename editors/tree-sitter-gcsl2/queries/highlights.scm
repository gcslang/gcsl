; Capture contextual names before the general literal and punctuation rules.
(function_header name: (_) @function)
"fn" @keyword

(binding_header ["let" "mut"] @keyword)
(binding_header name: (_) @variable)
(type_header name: (_) @type)
(impl_header type: (_) @type)
[(default_keyword) (extern_keyword) (static_keyword)] @keyword
(kind_header name: (_) @function)
(property_header name: (_) @property)
[(defkind_keyword) (property_keyword) (repeated_keyword)] @keyword
[(type_keyword) (impl_keyword) (trait_keyword)] @keyword
(import_keyword) @keyword
(import_header "*" @operator)
(type_annotation ":" @punctuation.delimiter type: (_) @type)
(member_access ["." "?." "::"] @punctuation.delimiter name: (_) @property)

(comment) @comment
(keyword) @keyword
[(boolean) (none)] @constant.builtin
[(integer) (float)] @number
(operator) @operator
(punctuation) @punctuation.delimiter
["(" ")" "[" "]" "{" "}"] @punctuation.bracket
(attribute "#[" @attribute)

[(string_tag) (raw_string_tag)] @function
[(string_open) (raw_string_open) (string_content) (string_close)] @string
(escape_sequence) @string.escape
[(interpolation_open) (interpolation_close)] @punctuation.special
