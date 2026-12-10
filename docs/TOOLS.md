# Code tools for agents and scripts

`skink code` and `skink mcp` give agents (and shell scripts) the parts of an
editor they usually do without: definitions instead of whole files, real
references instead of grep, renames a language server checks, structural
search and rewrite, and an answer after every edit that says which errors it
added or fixed.

```
skink code map src                         # every file's definitions, one line each
skink code outline src/lib.rs              # what is in a file, with line ranges
skink code show 'src/lib.rs#Parser::next' 'src/lib.rs#Token'  # definitions, numbered
skink code find Parser                     # where things are defined (no server needed)
skink code refs 'src/lib.rs#Parser::next'  # every use, grouped by file, with the enclosing definition
skink code callers 'src/lib.rs#Parser::next'   # who calls it (calls: what it calls)
skink code impls 'src/lib.rs#Visitor'      # implementations of a trait, interface or method
skink code rename 'src/lib.rs#next' advance
skink code replace 'src/lib.rs#next' < new_next.rs
skink code insert 'src/lib.rs#Parser' --into < method.rs
skink code edit src/lib.rs --old 'n += 1' --new 'n += 2'
skink code signature 'src/lib.rs#parse' 'input, opts: Opts := Opts::default()'
skink code move 'src/lib.rs#Token' src/token.rs
skink code search 'unwrap_or(Vec::new())' src --lang rust
skink code rewrite 'unwrap_or(Vec::new())' 'unwrap_or_default()' src
skink code diagnostics src/lib.rs
```

`skink code --help` lists every tool. `--json` prints the data behind each
answer. Edits take `--dry-run` and then print the diff without writing. New source
for `replace` and `edit` can come on stdin instead of a quoted argument, and
any text option can be read from a file: `--old-file PATH`, `--new-file PATH`,
`--text-file PATH` (`-` reads stdin), so multi-line code needs no shell quoting.

## Targets

| Form | Means |
|---|---|
| `PATH#Name` | the definition `Name` in that file |
| `PATH#Type::method` | a definition inside another one |
| `PATH:LINE#name` | the word `name` on that line |
| `PATH:LINE:COL` | that position |
| `PATH:LINE` | the first word on that line |
| `#Name` | the definition named `Name` anywhere in the project |

Lines and columns are 1-based, columns count characters.

## What they replace

| Instead of | Use | Why |
|---|---|---|
| `cat file`, reading 400 lines to find one function | `outline`, then `show` | a fraction of the tokens |
| `grep -rn name` | `find` (definitions), `refs` (uses) | no hits in comments, strings or other symbols with the same name |
| `sed -i s/old/new/g` for a rename | `rename` | the language server decides what is the same symbol, across files |
| editing a function by line numbers | `replace PATH#Name` | the definition is found again by name, so earlier edits do not shift it |
| a str_replace edit, then a build to see if it broke | `edit PATH --old … --new …` | one step: the text must be there exactly once (or `--all`), and the answer lists the problems it added or fixed |
| regex rewrites of code | `search` / `rewrite` | patterns match syntax (`$X` one node, `$$$X` any number), not text |
| a compiler run after each edit | the answer to the edit | rename, replace, rewrite and format wait for the servers and report new and fixed problems |
| reading every file to learn a codebase | `map` | names and nesting of every definition, about 3% of the source's size |
| grepping for a function's name to find its callers | `callers`, `calls` | call hierarchy from the server; only calls, each under the function it is in |
| editing each call by hand after reordering or adding a parameter | `signature` | the definition and every call change together; what it cannot change is listed |
| cutting a definition, pasting it elsewhere, then fixing imports | `move` | the server's import fixes are applied, and uses that no longer resolve are listed |

## Refactorings

`signature TARGET SPEC` changes a function's parameters and every call.
`SPEC` lists the new parameters by name, in their new order: a name that was
there keeps its argument at each call, a name left out drops it, and
`SOURCE := VALUE` adds a parameter with `VALUE` passed at every call. A
receiver (`self`, `&mut self`) stays first. Calls it cannot rewrite safely
(spread arguments, an argument missing before one that is given, a function
passed as a value) are listed to change by hand.

`move TARGET DEST` moves a definition to the end of another file, or a whole
file to a new path (the server updates imports where it can, as for a rename
in a file tree). After moving a definition, the servers' import quick fixes
are applied in the files that used it, and the answer lists what is still
broken: errors, and files where fewer uses resolve to it than before (it may
need to be made public).

Both take `--dry-run`.

## Inside Skink

In a Skink terminal tab (`SKINK_IPC` is set), `skink code` and `skink mcp`
ask the running editor:

- the editor's language servers are already warm, so `refs` and `rename`
  answer at once;
- files open in Skink are read from their buffers, unsaved edits included;
- a file with unsaved edits in Skink is never written (the tool says so);
- files a tool writes reload in their tabs;
- `open TARGET` shows a place to the user, `selection` returns what the user
  is looking at (file, cursor, selected text).

Elsewhere every call in a project goes to the project's code server, which
holds the language servers (the ones Skink would use, with your settings and
packages). The first call starts it in the background; the first call that
needs a language server waits until it has indexed the project, later calls
from any agent find it warm. Twenty subagents on one Rust project share one
rust-analyzer.

- Files are open in the language servers only while a call uses them, with
  the text on disk then: edits made by other tools, agents or `git` are seen
  by the next call, as an editor's servers would see them.
- It stops after 20 minutes without calls; `skink code --stop` stops it now.
- One server per project root (the nearest `.git`) and Skink version; it is
  found through a file in `$XDG_RUNTIME_DIR/skink` (else Skink's state
  folder, `run/`), with its log beside it.
- `SKINK_CODE_SERVER=off` runs each call in its own process, with its own
  language servers.

## MCP

`skink mcp` is an MCP server on stdio with the same tools and arguments
(`tools/list` gives their schemas). For Claude Code:

```
claude mcp add skink -- skink mcp
```

Other agents take the same command in their MCP settings. Started from a
Skink terminal, the server uses that editor; elsewhere, the folder it was
started in.

## From an embedding host

`skink --embed` accepts the same tools as a `call` request
(`{"id":7,"method":"call","params":{"tool":"refs","args":{"target":"src/a.rs#f"}}}`),
answered with `{"text": ..., "data": ...}`. See EMBEDDING.md.
