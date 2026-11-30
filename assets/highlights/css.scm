(class_selector (class_name) @type)
(id_selector (id_name) @constant)
((property_name) @variable.special
 (#match? @variable.special "^--"))
((plain_value) @variable.special
 (#match? @variable.special "^--"))
["{" "}" "(" ")" "[" "]"] @punctuation.bracket
";" @punctuation.delimiter
