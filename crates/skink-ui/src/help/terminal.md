# Terminals

Terminal tabs are real terminal emulators (colours, mouse, full-screen programs), so any CLI runs unchanged, AI ones included: `:term claude`.

| Key | Does |
|---|---|
| F12 | switch between the file and your terminal tab |
| Shift-F12 | another terminal tab |
| F11 | close the terminal tab |
| Alt-T | a shell docked along the bottom |
| Shift-F11 | the terminal's history in a tab (`:scrollback`) |
| Shift-F2 / Shift-F3 | previous / next shell prompt |
| Shift-F4 | select the last command's output (`:scrollback last`) |
| Ctrl-click | open a `file:line[:col]` |

In a terminal tab every key goes to the program, except Alt-1…9 and the keys bound to tab actions (ToggleTerminal, NewTerminal, CloseTerminal, ToggleTree, ToggleSidebar, PreviousTab, NextTab), which bindings.json can change. A finished terminal shows how it ended: Enter or r starts it again in the same tab (`claude`, `codex`, `opencode`, `cursor-agent` and `aider` resume their last conversation; Shift-R starts fresh), any other key closes it. `:restart-term [fresh]` does the same for the most recent finished terminal. Tabs show the title the program sets.

In the history tab Ctrl-F searches, Shift+arrows select, Ctrl-C copies and Enter on a `file:line` opens it.

Right-click inside a terminal (unless the program in it uses the mouse) to paste, search its history, jump between prompts, select the last output, or start a finished program again.

## Programs that report what they do

Programs in a terminal tab can say what they are doing (the program status protocol, OSC 7501): the tab shows `…` while one works, `waiting` when it needs you (an agent asking permission), `✓` when it finished and `failed` when it failed, until you type in it.

They can also say how to bring them back (the program resume protocol, OSC 7577): each tab gives its program a token of its own (`OSC7577_TOKEN`), and a report signed with it is kept with the session. Next time the project opens, that program starts again in its folder instead of a plain shell. Reports with a wrong signature, an old time or from a process outside the tab are ignored. Off with `"resumeprograms": false`.

## Inside Rex

In Superlogical's Rex, Skink reports what it is doing: working while AI answers or packages install, waiting while an agent asks permission, done when an answer is ready. A program waiting in one of Skink's terminal tabs shows up in Rex too. Skink also tells Rex how to bring it back after a restart, as far as Rex's resume settings allow: in a project, with its session (tabs, splits, shells and the programs that reported); otherwise with the files it had open. Quitting Skink yourself tells Rex not to bring it back. Language servers, agents and debuggers never get Rex's token.

## Shell integration

Skink adds prompt marks (OSC 133) to the bash, zsh, fish and PowerShell it starts. Your own rc files (oh-my-zsh, starship, …) load first and unchanged, and are never edited. The marks power prompt jumps, output selection and exact output for Alt-Shift-E. Off with `"terminal.shellintegration": false`; without marks Alt-Shift-E guesses the last command from the screen.

## Project environment

Terminals, tasks and language servers get the project's environment:

- a Python virtualenv in `.venv` or `venv` (its `bin` first on PATH, `VIRTUAL_ENV` set), at once;
- direnv's `.envrc`, when direnv is installed;
- mise's `mise.toml`, `.mise.toml` or `.tool-versions`, when mise is installed.

`.envrc` and mise files run code, so Skink asks first (asked again when they change), then loads them in the background with a 5 s limit. Skink never runs `direnv allow` or `mise trust` for you: if the tool refuses, a toast says so. Saving one of these files reloads the environment and restarts the language servers. The status line names what the project has (`venv`, `direnv`, `mise`, joined with `+`): `…` while loading, `?` when not loaded (waiting for your answer, or you said no), `!` when it failed. `:env` shows what is active and the variables (also in the menu of the status line's right side); `:env reload` looks again. Off with `"projectenv": false`.

## Inside EveryAI

Skink finds the host through SKINK_HOST_URL and SKINK_HOST_TOKEN and hands language servers and agents to it; the status line says "EveryAI". The prompt box and agent panel then use EveryAI's models.

See also: [Tasks](tasks) · [Skink as your $EDITOR](editor)

## What Skink asks of your terminal

Where your terminal can do it, Skink also draws:

- wavy coloured underlines under errors, warnings and hints
- real links: Markdown links, web addresses, and `file:line` in terminal tabs. Open them the way your terminal opens links. Most need Shift as well, because Skink uses the mouse.
- a bar cursor where you type and a block elsewhere
- progress in the tab or taskbar while a language server indexes, a package installs or AI works (Ghostty, Rex, WezTerm, Windows Terminal)
