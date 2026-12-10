# Code intelligence

Language servers start on first use, when installed: rust-analyzer, typescript-language-server, basedpyright or pyright, gopls, `dart language-server`, clangd (C and C++) and zls. Inside EveryAI they come from EveryAI.

| Key | Does |
|---|---|
| Ctrl-Space | completion (also opens after two letters or `.` `::` `->`) |
| Alt-K | type and docs of the symbol |
| Alt-G / Alt-Shift-G | go to definition / type definition |
| Alt-J | peek the definition in a popup |
| Alt-R | references, in a results tab |
| Alt-Enter | code actions: quick fixes, refactorings |
| Alt-Shift-R | rename the symbol everywhere (`:rn NEW`) |
| Alt-Shift-F | format the selection or file |
| Ctrl-R / Alt-W | symbols in this file / in the project |
| Shift-F8 | problems in the open files |
| F6 / Shift-F6 | next / previous problem |
| F1 | command palette (F1 again on an entry: its help) |

In the completion list Up/Down choose, Enter or Tab insert, Esc closes; docs show beside it. Snippets select their first placeholder, Tab moves to the next. `"autocomplete": false` stops it opening by itself.

Signature help opens after `(` and `,`. Breadcrumbs show in the status line. `"inlayhints": true` shows type hints, `"formatonsave": true` formats on save. A lightbulb in the sign column means code actions are available. `:impl` lists implementations.

## Quick open

Alt-P (or `:recent`) lists tabs, recent and project files. A first character switches the list: `>` commands, `@` symbols in the file, `#` symbols in the project. A `/` matches path segments in order: `s/c/grade` finds `src/color/grade.rs`.

## Refactoring

Ctrl-Alt-Shift-T (or `:refactorthis`, for terminals that cannot send that key) lists the refactorings for the code at the cursor in one menu: rename, extract, what the language server offers (`:refactorings`), safe delete, move, structural search, AI.

Edits to several files open the refactor preview: files and hunks with checkboxes and a side-by-side diff. Up/Down move, Space toggles, `a` all, `n` none, Enter applies (one undo step per file), Esc cancels.

| Command | Does |
|---|---|
| `:safedelete` | delete the function or type at the cursor once nothing outside uses it (`:safedelete!` previews it unchecked) |
| `:mv PATH` | move or rename the file; servers update imports |
| `:extract var\|fn [NAME]` | extract the selection (var also works without a server for Rust, TS/JS and Python) |

## Your own servers

In settings.json:

```json
"lsp.dart": "fvm dart language-server --protocol=lsp",
"lsp.elixir": {"command": "elixir-ls", "extensions": ["ex", "exs"],
               "rootmarkers": ["mix.exs"], "initoptions": {}, "env": {}},
"lsp.python": false
```

Names: rust, typescript (also javascript, ts, js), python, go, dart, cpp (also c), zig, or a new one. Changes apply at the next start.

## Several servers for one language

A list runs them side by side, the first as the primary. `"default"` stands for Skink's own server:

```json
"lsp.python": ["default", "ruff server"],
"lsp.typescript": [{"command": "typescript-language-server --stdio"},
                   {"command": "vscode-eslint-language-server --stdio"}]
```

Every server gets the open files. Problems, completions and code actions come from all of them; hover, go to, rename, format and the rest go to the first that offers it (the primary first). A list of plain words (`["gopls", "-remote=auto"]`) is still one command with its arguments.

`:lsp` shows the servers a file gets (primary and others), where they came from, their memory and progress; `:lsp restart`, `:lsp log`. A crashed server restarts once by itself; one with no open files for 10 minutes stops and starts again when needed.

## Colours and marks

Rest the cursor on a name and every other use of it on screen is marked; places that change it are a little stronger and underlined. Without a language server, the same word is marked instead. Off with `"occurrences": false`.

With a language server, names are coloured by what they are: macros are bold, traits and type parameters are italic, mutable variables are underlined, deprecated names are struck through and unused code fades. Off with `"semantictokens": false`.

Colours written as `#7aa2f7`, `rgb(...)` or `hsl(...)` have a small square of that colour before them in style sheets, theme files, JSON, TOML, YAML and other config files (and wherever the language server reports colours). The square is not in the file. Off with `"colorswatches": false`.
