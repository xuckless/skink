# Opening, tabs and quitting

Everything opens as a tab: files, help, command output, git views, settings and terminals.

## Start Skink

| Command | Opens |
|---|---|
| `skink FILE[:LINE[:COL]]` | a file, at a position |
| `skink A B …` | each file in its own tab; a second folder joins the file tree |
| `COMMAND \| skink -` | what COMMAND printed, in a new tab (the `-` may be left out) |
| `skink DIR` | a folder: file tree and an empty buffer |
| `skink` | inside a project: your last session; elsewhere a scratch buffer |

## The start screen

With no file open, Skink shows common actions, recent projects and recent files. Click one, or use Up / Down and Enter. Start typing and it goes away. A new empty tab shows it too.

## The hint bar

The bottom row shows the most useful keys for where you are: the editor, a selection, the file tree, a git view, the debugger, a preview or a terminal. It hides in small windows. Turn it off with `"hints": false`.

Some terminals cannot send every key. Skink hides those keys from hints, menus and the palette, and `:keys` says what arrives instead.

## Tabs

| Key | Does |
|---|---|
| Ctrl-O | open a file or folder by path |
| Alt-P | quick open (`:recent`) |
| Ctrl-T | new empty tab |
| Alt-1 … Alt-9 | tab 1 to 9 |
| Ctrl-PageUp / Ctrl-PageDown | previous / next tab (also Alt-, and Alt-.) |
| Ctrl-Q | close the tab; the last file tab quits |
| Ctrl-Shift-T | reopen the file closed last (`:reopenclosedtab`; the key needs the kitty keyboard protocol) |

Click a tab to select it, its × or a middle-click to close it. Right-click a tab to close the others or those to its right, pin it, split, copy its path, or show it in the file tree. Closing several tabs leaves pinned ones, unsaved files and running programs open. Pinned tabs sit on the left and close only with Ctrl-Q.

In the status line, click the file's path for the files beside it, or a definition (`impl Foo › fn bar`) for the definitions beside that one.

## Sessions

`skink` with no arguments inside a project (a folder with .git, Cargo.toml, package.json, go.mod, pyproject.toml or build.zig, or below one) reopens the files, cursors, splits, file tree and shells it had when you quit there. Opening a file or folder starts fresh and leaves the saved session alone. Turn it off with `"restoresession": false`. A session file that cannot be read is kept aside as `.json.bad` with a warning, not overwritten. Closing the terminal window (SIGHUP) or SIGTERM saves the session too.

## Views

Help, command output and git views are read-only tabs; opening the same view again reuses its tab. `:run CMD` runs a command in the project root in the background and shows its output in a tab when it finishes.

Notes from background work (search done, session restored) show briefly in the top-right corner.

See also: [Terminals](terminal) · [File tree](tree) · [Files on disk](files)
