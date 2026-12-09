# Embedding Skink (`skink --embed`)

`skink --embed [path ...]` runs the whole editor without a terminal, for a
program that draws it: a native GUI, a web page, a test harness. It is the
same editor as in a terminal (tabs, splits, the file tree, language servers,
terminal tabs, AI) drawn as a grid of cells that the host paints with its own
fonts.

- **Transport:** the host writes requests to Skink's stdin and reads messages
  from its stdout, one JSON object per line (UTF-8, `\n`-terminated).
  Stderr is free-form diagnostics.
- **Processes:** Skink runs as its own process, so a crash cannot take the
  host down and any language can host it.
- **Reference client:** [`docs/embed/web.py`](embed/web.py) shows Skink in a
  browser tab. It needs only Python's standard library:
  `python3 docs/embed/web.py [path ...]`.

The protocol version is in `ready` (`protocol: 1`). New fields can be added
without a bump; hosts ignore fields they do not know.

## Start-up

1. Spawn `skink --embed`, with the working folder set to the project. Paths
   on the command line open as in a terminal; with no path inside a project,
   the project's last session is restored.
2. Skink sends `{"method":"ready","params":{"version":"1.2.5","protocol":1}}`.
3. The host sends `resize`. Nothing is drawn before the first `resize`.

## Skink → host

| Message | Params | Meaning |
|---|---|---|
| `ready` | `version`, `protocol` | Sent once, first. |
| `redraw` | `styles?`, `clear?`, `lines`, `cursor` | What changed on screen since the last `redraw`. |
| `title` | `text` | A window title, such as `main.rs — skink`. |
| `error` | `message` | A request without an `id` could not be handled. |
| `exit` | `code` | Skink is quitting: `0` done, `1` cancelled (`:cq`). Stdout closes after it. |

Requests that carry an `id` are answered with `{"id":…,"result":{…}}` or
`{"id":…,"error":{"message":"…"}}`.

### `redraw`

```json
{"method":"redraw","params":{
  "styles":[{"id":1,"fg":"#c0caf5","bg":"#1a1b26"},{"id":2,"fg":"#7aa2f7","bg":"#1a1b26","bold":true}],
  "clear":true,
  "lines":[{"y":0,"x":0,"runs":[["  File  ",1],["Edit",2]]}],
  "cursor":{"x":3,"y":2,"shape":"bar","visible":true}
}}
```

- **`styles`** are new style definitions. A style is numbered once and
  referred to by its `id` from then on; ids are never reused or redefined.
  - **Colours:** `fg`, `bg` and `ul` (underline colour) are `"#rrggbb"`, a
    number (a 256-colour palette index; 0–15 are the ANSI colours), or
    `null` for the host's default.
  - **Flags:** `bold`, `dim`, `italic`, `reverse`, `strike` and `hidden`
    appear only when true.
  - **Underline:** `underline` is `"line"` or `"curly"`. Curly marks
    diagnostics; draw it in `ul` when that is set.
- **`clear: true`** means the screen was cleared, for example after a
  resize. Fill it with the default background before applying `lines`.
- **`lines`** are runs of cells on row `y`, starting at column `x`. Each run
  is `[text, style id]`.
  - **Width:** a character takes one cell, or two for wide characters (CJK,
    most emoji), as Unicode's East Asian Width says (wcwidth).
  - **Untouched cells:** cells not mentioned keep what they had.
- **`cursor`** is where the text cursor is and how it looks:
  `shape` is `block`, `bar` or `underline`, and `visible` says whether to
  draw it at all.

## Host → Skink

| Method | Params | Meaning |
|---|---|---|
| `resize` | `width`, `height` (cells); `cell_width`, `cell_height` (pixels, optional) | The grid's size. Send it first and on every change. |
| `key` | `key` (a key name) **or** `text` | A key press, or typed text (one key press per character; `\n` is Enter). |
| `mouse` | `kind`, `x`, `y`, `button?`, `mods?` | `kind`: `down`, `up`, `drag` (these need `button`: `left`, `right`, `middle`), `move`, `scroll_up`, `scroll_down`, `scroll_left`, `scroll_right`. `mods`: a list of `ctrl`, `alt`, `shift`. |
| `paste` | `text` | Pasted text, as a terminal's bracketed paste delivers it. |
| `focus` | `gained` | The window gained (`true`) or lost focus; Skink checks files on disk when it comes back. |
| `appearance` | `dark` | The host's light or dark mode, for `"colorscheme": "auto"`. |
| `command` | `line` | Run a command line as typed after Ctrl-E (`w`, `open src/main.rs:10`, an action name such as `Save`). Result: `{"message": "Saved main.rs"}` (or `null`). |
| `open` | `path`, `line?`, `col?` | Open a file as a tab (1-based line and column). |
| `quit` | — | Quit as `:qa` does (asks about unsaved files first). |
| `call` | `tool`, `args` | Run a code tool (outline, show, find, def, refs, hover, diagnostics, rename, replace, search, rewrite, format, open, selection; `skink code --help` describes them and their arguments). Needs an `id`. Result: `{"text": "...", "data": {...}}`; edits answer with the problems they added or fixed. |

Key names are Skink's (the same as in `bindings.json`): `Ctrl-S`,
`Alt-Shift-Up`, `F5`, `Enter`, `Esc`, `Tab`, `Shift-Tab`, `Backspace`,
`PageDown`, `Ctrl-Space`, a single character such as `a` or `é`. Send
modified keys by name (`Ctrl-Shift-P`) and plain typing as `text`.

## Notes for hosts

- **Mouse coordinates** are cells, the same grid as `redraw`. Send `move`
  only while a menu is open, or always when it is cheap; Skink uses moves
  for menu hover.
- **The clipboard** goes through the operating system clipboard (Skink
  writes it directly), so copy and paste work between Skink and the host.
- **Pictures** in previews are drawn as coloured half-block cells. Hyperlinks
  are not sent (yet).
- **Stdout is reserved.** On Unix Skink keeps stdout for the protocol and
  points its own fd 1 at /dev/null, so libraries and child processes cannot
  write into the stream. Terminal tabs inside Skink run in their own
  pseudo-terminals as usual.
- **Exit:** when the host closes stdin, Skink quits as if its terminal had
  closed: unsaved edits are kept and come back on the next start.
