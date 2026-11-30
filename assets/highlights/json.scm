(pair key: (string (string_content) @property))
(string (string_content) @string)
(escape_sequence) @string.escape
(number) @number
[(true) (false)] @boolean
(null) @constant
(comment) @comment
["{" "}" "[" "]"] @punctuation.bracket
[":" ","] @punctuation.delimiter
(string "\"" @punctuation.delimiter)
