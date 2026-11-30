((script_element
  (start_tag (attribute
    (attribute_name) @_name
    [(attribute_value) (quoted_attribute_value (attribute_value))] @_lang))
  (raw_text) @injection.content)
 (#eq? @_name "lang")
 (#match? @_lang "^(ts|typescript)$")
 (#set! injection.language "typescript"))

((script_element
  (start_tag (attribute
    (attribute_name) @_name
    [(attribute_value) (quoted_attribute_value (attribute_value))] @_lang))
  (raw_text) @injection.content)
 (#eq? @_name "lang")
 (#match? @_lang "^(tsx|jsx)$")
 (#set! injection.language "tsx"))

((script_element
  (start_tag) @_tag
  (raw_text) @injection.content)
 (#not-match? @_tag "[[:space:]]lang[[:space:]]*=")
 (#set! injection.language "javascript"))

((script_element
  (start_tag (attribute
    (attribute_name) @_name
    [(attribute_value) (quoted_attribute_value (attribute_value))] @_lang))
  (raw_text) @injection.content)
 (#eq? @_name "lang")
 (#match? @_lang "^(js|javascript)$")
 (#set! injection.language "javascript"))

((style_element (raw_text) @injection.content)
 (#set! injection.language "css"))


((attribute
  (attribute_name) @_directive
  (quoted_attribute_value (attribute_value) @injection.content))
 (#match? @_directive "^(:|@|v-bind:|v-on:|v-if$|v-else-if$|v-show$|v-model($|[.:]))")
 (#set! injection.language "typescript"))
