; C++ highlighting query for Flux: C base first, then C++ extensions.
; Based on tree-sitter-c v0.24.2 and tree-sitter-cpp v0.23.4 (MIT, licenses/), expanded for Flux's
; highlight scopes. Precedence: last-pattern wins (generic rules first, specific rules after).

; --- C base ---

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

; Keywords (C)

[
  "alignas"
  "alignof"
  "asm"
  "break"
  "case"
  "const"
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

; Literals (C)

(string_literal) @string
(char_literal) @string
(system_lib_string) @string.special
(escape_sequence) @string.escape

(number_literal) @number
(true) @boolean
(false) @boolean
(null) @constant.builtin

; Operators (C)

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

; Punctuation (C)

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

; --- C++ extensions ---

; Namespaces and concepts

(namespace_identifier) @type
(using_declaration
  "namespace"
  (identifier) @type)
(using_declaration
  "namespace"
  (qualified_identifier
    name: (identifier) @type))
(using_declaration
  "namespace"
  (qualified_identifier
    name: (qualified_identifier
      name: (identifier) @type)))
(concept_definition
  name: (identifier) @type)

; Scoped enum values and static uppercase members (e.g. `Color::Indigo`)

((qualified_identifier
  scope: (namespace_identifier) @_scope
  name: (identifier) @constant)
  (#match? @_scope "^[A-Z]")
  (#match? @constant "^[A-Z]"))

; Parameters (references, defaults, packs)

(parameter_declaration
  declarator: (reference_declarator
    (identifier) @variable.parameter))
(optional_parameter_declaration
  declarator: (identifier) @variable.parameter)
(optional_parameter_declaration
  declarator: (pointer_declarator
    declarator: (identifier) @variable.parameter))
(optional_parameter_declaration
  declarator: (reference_declarator
    (identifier) @variable.parameter))
(variadic_parameter_declaration
  declarator: (variadic_declarator
    (identifier) @variable.parameter))
(variadic_parameter_declaration
  declarator: (reference_declarator
    (variadic_declarator
      (identifier) @variable.parameter)))

; Functions, methods, constructors, destructors, templates, operators

(call_expression
  function: (qualified_identifier
    name: (identifier) @function))
(call_expression
  function: (qualified_identifier
    name: (qualified_identifier
      name: (identifier) @function)))
(call_expression
  function: (field_expression
    field: (destructor_name
      (identifier) @function.method)))

(template_function
  name: (identifier) @function)
(template_method
  name: (field_identifier) @function.method)

(function_declarator
  declarator: (field_identifier) @function.method)
(function_declarator
  declarator: (qualified_identifier
    name: (identifier) @function))
(function_declarator
  declarator: (qualified_identifier
    name: (qualified_identifier
      name: (identifier) @function)))
(function_declarator
  declarator: (qualified_identifier
    name: (field_identifier) @function.method))
(function_declarator
  declarator: (destructor_name
    (identifier) @function.method))
(function_declarator
  declarator: (qualified_identifier
    name: (destructor_name
      (identifier) @function.method)))
(function_declarator
  declarator: (template_function
    name: (identifier) @function))
(function_declarator
  declarator: (operator_name) @function)
(function_declarator
  declarator: (qualified_identifier
    name: (operator_name) @function))

; Built-in values and `auto`

(auto) @keyword
(this) @variable.builtin
(null "nullptr" @constant.builtin)

; Keywords (C++)

[
  "and"
  "and_eq"
  "bitand"
  "bitor"
  "catch"
  "class"
  "co_await"
  "co_return"
  "co_yield"
  "compl"
  "concept"
  "consteval"
  "constexpr"
  "constinit"
  "decltype"
  "delete"
  "explicit"
  "final"
  "friend"
  "mutable"
  "namespace"
  "new"
  "noexcept"
  "not"
  "not_eq"
  "operator"
  "or"
  "or_eq"
  "override"
  "private"
  "protected"
  "public"
  "requires"
  "static_assert"
  "template"
  "throw"
  "try"
  "typename"
  "using"
  "virtual"
  "xor"
  "xor_eq"
] @keyword

; Strings and user-defined literal suffixes

(raw_string_literal) @string
(raw_string_delimiter) @string.special
(literal_suffix) @constant

; Operators and punctuation (C++)

[
  ".*"
  "->*"
  "<=>"
] @operator

"::" @punctuation.delimiter

(template_argument_list
  "<" @punctuation.bracket
  ">" @punctuation.bracket)
(template_parameter_list
  "<" @punctuation.bracket
  ">" @punctuation.bracket)
