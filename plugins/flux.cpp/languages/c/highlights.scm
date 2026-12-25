; C highlighting query for Flux, based on tree-sitter-c v0.24.2 (MIT, licenses/tree-sitter-c.txt)
; and expanded for Flux's highlight scopes. Precedence: last-pattern wins (generic rules first,
; specific rules after).

; Identifiers and fields

(identifier) @variable
(field_identifier) @property
(statement_identifier) @label

; Identifier conventions: ALL_CAPS constants (two or more characters)

((identifier) @constant
  (#match? @constant "^[A-Z][A-Z0-9_]+$"))

; Types

(type_identifier) @type
(primitive_type) @type.builtin
(sized_type_specifier
  [
    "short"
    "long"
    "signed"
    "unsigned"
  ] @type.builtin)

; Enums

(enumerator
  name: (identifier) @constant)

; Parameters

(parameter_declaration
  declarator: (identifier) @variable.parameter)
(parameter_declaration
  declarator: (pointer_declarator
    declarator: (identifier) @variable.parameter))
(parameter_declaration
  declarator: (pointer_declarator
    declarator: (pointer_declarator
      declarator: (identifier) @variable.parameter)))
(parameter_declaration
  declarator: (array_declarator
    declarator: (identifier) @variable.parameter))
(parameter_declaration
  declarator: (parenthesized_declarator
    (pointer_declarator
      declarator: (identifier) @variable.parameter)))

; Functions: declarations and calls

(function_declarator
  declarator: (identifier) @function)
(function_declarator
  declarator: (parenthesized_declarator
    (pointer_declarator
      declarator: (identifier) @function)))

(call_expression
  function: (identifier) @function)
(call_expression
  function: (field_expression
    field: (field_identifier) @function.method))

; Preprocessor

[
  "#define"
  "#elif"
  "#elifdef"
  "#elifndef"
  "#else"
  "#endif"
  "#if"
  "#ifdef"
  "#ifndef"
  "#include"
  (preproc_directive)
] @keyword

(preproc_defined
  "defined" @keyword
  (identifier) @constant)

(preproc_def
  name: (identifier) @constant)

(preproc_function_def
  name: (identifier) @function.macro)

(preproc_params
  (identifier) @variable.parameter)

; Attributes

(attribute_declaration) @attribute
(attribute_specifier) @attribute
(attribute
  prefix: (identifier) @attribute)
(attribute
  name: (identifier) @attribute)

; Keywords

[
  "alignas"
  "alignof"
  "asm"
  "auto"
  "break"
  "case"
  "const"
  "constexpr"
  "continue"
  "default"
  "do"
  "else"
  "enum"
  "extern"
  "for"
  "goto"
  "if"
  "inline"
  "noreturn"
  "offsetof"
  "register"
  "restrict"
  "return"
  "sizeof"
  "static"
  "struct"
  "switch"
  "thread_local"
  "typedef"
  "union"
  "volatile"
  "while"
  "_Alignas"
  "_Alignof"
  "_Atomic"
  "_Generic"
  "_Noreturn"
  "__asm"
  "__asm__"
  "__extension__"
  "__inline"
  "__inline__"
  "__restrict__"
  "__thread"
  "__volatile__"
] @keyword

; Literals

(string_literal) @string
(char_literal) @string
(system_lib_string) @string.special
(escape_sequence) @string.escape

(number_literal) @number
(true) @boolean
(false) @boolean
(null) @constant.builtin

; Operators

[
  "!"
  "!="
  "%"
  "%="
  "&"
  "&&"
  "&="
  "*"
  "*="
  "+"
  "++"
  "+="
  "-"
  "--"
  "-="
  "->"
  "/"
  "/="
  "<"
  "<<"
  "<<="
  "<="
  "="
  "=="
  ">"
  ">="
  ">>"
  ">>="
  "?"
  "^"
  "^="
  "|"
  "|="
  "||"
  "~"
  "..."
] @operator

; Punctuation

[
  "("
  ")"
  "["
  "]"
  "{"
  "}"
] @punctuation.bracket

[
  ","
  "."
  ":"
  ";"
] @punctuation.delimiter

; Comments

(comment) @comment
((comment) @comment.documentation
  (#match? @comment.documentation "^(/\\*\\*[^*]|///[^/])"))
