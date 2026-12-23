; Highlighting for GraphQL queries: neither the grammar crate nor gpui-kit
; ships any. For one piece of text the first matching pattern wins, so the
; specific names come before the general ones.

(comment) @comment

(string_value) @string

[
  (int_value)
  (float_value)
] @number

(boolean_value) @boolean

(null_value) @constant

(enum_value (name) @constant)

(variable) @variable.special

(operation_type) @keyword

[
  "fragment"
  "on"
] @keyword

(operation_definition (name) @function)

(fragment_name (name) @function)

(named_type (name) @type)

(directive "@" @attribute (name) @attribute)

(argument (name) @attribute)

(object_field (name) @attribute)

(alias (name) @label)

(field (name) @property)

[
  "{"
  "}"
  "("
  ")"
  "["
  "]"
] @punctuation.bracket

[
  ":"
  "="
  "!"
  "..."
] @punctuation.delimiter
