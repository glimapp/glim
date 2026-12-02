---
name: glim
description: Use the Glim macOS CLI to open a local file or folder in Glim, preview Markdown in the default browser, export Markdown to HTML or PDF, or inspect local archives, SQLite schemas, CSV/TSV tables and binary files.
---

## Find the CLI

Use `glim --help` to check commands supported by the installed build. Glim's **Settings → App integrations → Terminal and agent tools → Set up** installs the CLI and links this skill for detected agents. If PATH has not refreshed, use `"$HOME/.local/bin/glim"` or the bundled launcher at `"/Applications/Glim.app/Contents/Resources/glim"` when Glim is installed there.

## Open, preview or export

- `glim -- PATH` opens an existing local file or folder in the app. The separator also handles filenames that match CLI commands.
- `glim preview INPUT.md` renders Markdown and opens the default browser.
- `glim html INPUT.md OUTPUT.html` or `glim pdf INPUT.md OUTPUT.pdf` writes to a new filename in an existing directory. Use the path printed on stdout and report any unavailable embedded assets shown on stderr.

Quote paths containing spaces. Use the open and preview commands when the task calls for displaying a window.

## Inspect files from the terminal

- `glim archive FILE` lists archive entries as JSON. `glim extract FILE DIRECTORY` makes a new extraction folder under the existing directory and prints its path.
- `glim tables DB` and `glim columns DB TABLE` list SQLite table and column names as JSON.
- `glim rows FILE [ROW [COL]]` returns a CSV/TSV page as JSON. Offsets are zero-based. Use `next_row` to continue with the same column offset until it is null.
- `glim hex FILE` prints a bounded hex and ASCII preview. `glim formats` prints the supported format catalog as JSON.
