#!/usr/bin/env python3
"""Skink in a browser tab: a reference host for `skink --embed`.

    python3 docs/embed/web.py [path ...]      then open http://127.0.0.1:8765

Standard library only. Skink's messages reach the page as Server-Sent Events;
keys and mouse events come back as POSTs. Listens on loopback only; one page
at a time. Set SKINK to use another binary (default: skink on PATH).
"""

import json
import os
import queue
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(os.environ.get("PORT", "8765"))
SKINK = os.environ.get("SKINK", "skink")

PAGE = r"""<!doctype html>
<meta charset="utf-8"><title>skink</title>
<style>html,body{margin:0;height:100%;background:#1a1b26;overflow:hidden}
canvas{display:block;outline:none}</style>
<canvas id="c" tabindex="0"></canvas>
<script>
const FONT = '15px ui-monospace, "JetBrains Mono", Menlo, Consolas, monospace';
const c = document.getElementById('c'), g = c.getContext('2d');
const dpr = window.devicePixelRatio || 1;
g.font = FONT;
const cw = Math.ceil(g.measureText('M').width), ch = 19;
let cols = 0, rows = 0, cells = [], styles = {}, cursor = null;
const ansi = ['#15161e','#f7768e','#9ece6a','#e0af68','#7aa2f7','#bb9af7','#7dcfff','#a9b1d6',
              '#414868','#f7768e','#9ece6a','#e0af68','#7aa2f7','#bb9af7','#7dcfff','#c0caf5'];
const col = (v, d) => v === null || v === undefined ? d : typeof v === 'number' ? (ansi[v] || d) : v;
const send = (method, params) =>
  fetch('/in', {method: 'POST', body: JSON.stringify({method, params})});

function fit() {
  cols = Math.max(10, Math.floor(innerWidth / cw));
  rows = Math.max(5, Math.floor(innerHeight / ch));
  c.width = cols * cw * dpr; c.height = rows * ch * dpr;
  c.style.width = cols * cw + 'px'; c.style.height = rows * ch + 'px';
  g.setTransform(dpr, 0, 0, dpr, 0, 0); g.font = FONT; g.textBaseline = 'top';
  cells = Array.from({length: rows}, () => Array(cols).fill([' ', 0]));
  send('resize', {width: cols, height: rows, cell_width: cw, cell_height: ch});
}

function paint() {
  for (let y = 0; y < rows; y++) for (let x = 0; x < cols; x++) {
    const [t, s] = cells[y][x], st = styles[s] || {};
    let fg = col(st.fg, '#c0caf5'), bg = col(st.bg, '#1a1b26');
    if (st.reverse) [fg, bg] = [bg, fg];
    g.fillStyle = bg; g.fillRect(x * cw, y * ch, cw, ch);
    if (t === '' || t === ' ') continue;
    g.font = (st.italic ? 'italic ' : '') + (st.bold ? 'bold ' : '') + FONT;
    g.globalAlpha = st.dim ? 0.6 : 1;
    g.fillStyle = fg; g.fillText(t, x * cw, y * ch + 2);
    g.globalAlpha = 1;
    if (st.underline) {
      g.strokeStyle = col(st.ul, fg); g.beginPath();
      g.moveTo(x * cw, y * ch + ch - 2); g.lineTo(x * cw + cw, y * ch + ch - 2); g.stroke();
    }
  }
  if (cursor && cursor.visible) {
    g.fillStyle = '#c0caf5';
    const w = cursor.shape === 'bar' ? 2 : cw, h = cursor.shape === 'underline' ? 2 : ch;
    g.fillRect(cursor.x * cw, cursor.y * ch + ch - h, w, h);
  }
}

const events = new EventSource('/out');
events.onmessage = (e) => {
  const m = JSON.parse(e.data);
  if (m.method === 'redraw') {
    const p = m.params;
    for (const s of p.styles || []) styles[s.id] = s;
    if (p.clear) cells = Array.from({length: rows}, () => Array(cols).fill([' ', 0]));
    for (const l of p.lines) {
      let x = l.x;
      for (const [text, s] of l.runs) for (const t of text) {
        if (l.y < rows && x < cols) cells[l.y][x] = [t, s];
        // Wide characters (CJK, emoji) take two cells.
        x += /[ᄀ-ᅟ⺀-꓏가-힣豈-﫿︰-﹏＀-｠￠-￦]|[\u{1f300}-\u{1faff}]/u.test(t) ? 2 : 1;
      }
    }
    cursor = p.cursor; paint();
  } else if (m.method === 'title') document.title = m.params.text;
  else if (m.method === 'exit') { events.close(); document.title = 'skink (exited)'; }
};

const NAMES = {ArrowUp:'Up', ArrowDown:'Down', ArrowLeft:'Left', ArrowRight:'Right', Escape:'Esc',
               ' ':'Space', Enter:'Enter', Tab:'Tab', Backspace:'Backspace', Delete:'Delete',
               Home:'Home', End:'End', PageUp:'PageUp', PageDown:'PageDown', Insert:'Insert'};
c.addEventListener('keydown', (e) => {
  if (['Shift', 'Control', 'Alt', 'Meta'].includes(e.key)) return;
  e.preventDefault();
  const named = NAMES[e.key] || (/^F\d+$/.test(e.key) ? e.key : null);
  const chord = e.ctrlKey || e.altKey || e.metaKey;
  if (!named && !chord) return send('key', {text: e.key});
  let k = named || (e.key.length === 1 ? e.key.toUpperCase() : e.key);
  if (named === 'Tab' && e.shiftKey) k = 'BackTab';
  const mods = (e.ctrlKey || e.metaKey ? 'Ctrl-' : '') + (e.altKey ? 'Alt-' : '') +
               (e.shiftKey && (named || chord) && named !== 'Tab' ? 'Shift-' : '');
  send('key', {key: mods + k});
});
c.addEventListener('paste', (e) => { e.preventDefault(); send('paste', {text: e.clipboardData.getData('text')}); });
const at = (e) => ({x: Math.floor(e.offsetX / cw), y: Math.floor(e.offsetY / ch),
  mods: [e.ctrlKey && 'ctrl', e.altKey && 'alt', e.shiftKey && 'shift'].filter(Boolean)});
const BUTTON = ['left', 'middle', 'right'];
c.addEventListener('mousedown', (e) => { c.focus(); send('mouse', {kind: 'down', button: BUTTON[e.button], ...at(e)}); });
c.addEventListener('mouseup', (e) => send('mouse', {kind: 'up', button: BUTTON[e.button], ...at(e)}));
c.addEventListener('mousemove', (e) => send('mouse', e.buttons & 1 ? {kind: 'drag', button: 'left', ...at(e)} : {kind: 'move', ...at(e)}));
c.addEventListener('wheel', (e) => { e.preventDefault(); send('mouse', {kind: e.deltaY < 0 ? 'scroll_up' : 'scroll_down', ...at(e)}); });
c.addEventListener('contextmenu', (e) => e.preventDefault());
window.addEventListener('focus', () => send('focus', {gained: true}));
window.addEventListener('blur', () => send('focus', {gained: false}));
matchMedia('(prefers-color-scheme: dark)').addEventListener('change', (q) => send('appearance', {dark: q.matches}));
window.addEventListener('resize', fit);
fit(); c.focus();
</script>
"""


class Skink:
    """The editor process and the one page that shows it."""

    def __init__(self, args):
        self.proc = subprocess.Popen([SKINK, "--embed", *args], stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, text=True, bufsize=1)
        self.out = queue.Queue()
        # Until a page asks for a resize, nothing is drawn: keep `ready` only.
        threading.Thread(target=self.pump, daemon=True).start()

    def pump(self):
        for line in self.proc.stdout:
            self.out.put(line.strip())
        self.out.put(None)

    def send(self, body):
        self.proc.stdin.write(body.strip() + "\n")
        self.proc.stdin.flush()


class Handler(BaseHTTPRequestHandler):
    skink = None

    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path == "/out":
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-cache")
            self.end_headers()
            while True:
                line = self.skink.out.get()
                if line is None:
                    os._exit(0)
                self.wfile.write(f"data: {line}\n\n".encode())
                self.wfile.flush()
        body = PAGE.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        n = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(n).decode()
        json.loads(body)  # only JSON reaches the editor
        self.skink.send(body)
        self.send_response(204)
        self.end_headers()


def main():
    Handler.skink = Skink(sys.argv[1:])
    server = ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
    print(f"skink: http://127.0.0.1:{PORT}", file=sys.stderr)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        Handler.skink.proc.stdin.close()


if __name__ == "__main__":
    main()
