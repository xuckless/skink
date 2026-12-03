# Previews

Alt-V (or `:preview`) on a Markdown file opens a live, rendered preview in a tab. It follows your edits and opens scrolled to where you were. Alt-V again goes back to the source.

- Headings, emphasis, lists, task lists, quotes, GitHub alerts (`> [!NOTE]`, TIP, IMPORTANT, WARNING, CAUTION), tables, footnotes, rules and syntax-coloured code.
- Tab / Shift-Tab move between links; Enter opens one (web links in the browser, relative ones as files).
- Local PNG, JPEG, WebP and SVG images are drawn in place. Images from the web are never downloaded: they show as their alt text.
- In Kitty 0.40 or newer, the two largest headings are drawn larger.

Opening a PNG, JPEG or WebP file (also from the file tree) shows the picture. An SVG opens as text; Alt-V shows the picture. `+` / `-` zoom in on the middle, `0` resets.

Pictures use what your terminal has: Kitty graphics (Kitty, Ghostty), iTerm2 images (iTerm2, WezTerm) or Sixel (foot, Konsole, Windows Terminal). Anywhere else, and inside tmux, they are drawn with coloured blocks. `"images"` chooses one of `"kitty"`, `"iterm"`, `"sixel"`, `"blocks"` or `"off"` instead of `"auto"`.

This help is drawn the same way.
