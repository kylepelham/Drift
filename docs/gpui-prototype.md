# GPUI prototype

`crates/drift-gpui` draws Drift's window with GPUI (through GPUI Kit 0.12) instead of a webview, with the engine
linked in process. It exists to judge a port: it copies the look of the sidebar, chat header, transcript and
composer, and nothing else.

## What it does

- Lists workspaces and their conversations from the engine's store, newest first, with "Load more".
- Opens a conversation: its newest 400 messages in a virtual list (GPUI Kit's `MessageScroller`), markdown through
  the kit's `TextView` with syntect highlighting, tool calls as one-line rows (running ones pulse).
- Follows the engine's event hub directly (no HTTP or WebSocket): new messages, parts and streamed text, session
  status and titles.
- Sends from the composer (Enter; Shift+Enter for a new line), starts a conversation in the chosen workspace, and
  stops a running turn.
- Draws its own frame: the header holds minimize, maximize and close, and the header and sidebar top drag the window.

Everything else (settings, pickers, permissions, questions, docks, attachments, tool bodies, subagent views) is not
there; its buttons are drawn but do nothing.

## Running it

It has its own Cargo workspace and toolchain (Rust 1.100, which GPUI Kit needs), so the app's build never sees it:

```sh
cd crates/drift-gpui
cargo build --release
```

The Windows build compiles GPUI's shaders with `fxc.exe`; when it is not on `PATH`, set `GPUI_FXC_PATH` to the
Windows SDK's (`C:/Program Files (x86)/Windows Kits/10/bin/<version>/x64/fxc.exe`).

`drift-gpui [--data-dir DIR] [--session ID] [--prompt TEXT]` opens `%LOCALAPPDATA%\drift-gpui` by default, never the
app's data: two engines on one `drift.db` would both think they own it. It reads the user's own
`~/.config/drift` and stored credentials like the app does, so a turn there runs on real providers.

`--snapshot FILE.png [--wait SECONDS]` (in a build with `--features snapshot`) draws the window offscreen through the
kit's test support after the wait and quits, which is how its look is checked without capturing the screen.

## Measured

On a slimmed copy of a real `drift.db` (8 newest conversations per workspace), opening the largest conversation
(20,287 messages, its newest 400 loaded):

| | GPUI prototype (release) | Drift 2.6 (Tauri + WebView2) |
| --- | --- | --- |
| Executable | 55 MB | 68 MB |
| Processes | 1 | 1 + 6 WebView2 |
| Working set | 127 MB | 242 MB + 1,029 MB WebView2 |
| Private memory | 128 MB | 312 MB + 1,768 MB WebView2 |

Drift's figures are the running app after hours of use with many conversations opened, so they are an upper bound,
not a like-for-like load.

## What a port would still need

- Every view not listed above, from 147 Solid components; the transcript's tool bodies, diffs and docks are most of
  the work.
- Syntax themes and grammars: Shiki's TextMate grammars, including the ones plugins add, become syntect's.
- PDF and HTML previews, the jellyfish, and microphone capture, which the browser gives for free today.
- The remote and Android clients, which run the web UI: a GPUI desktop means keeping two UIs or dropping them.
- Tests: the bun UI tests drive a DOM; GPUI views test through `#[gpui_kit::test]` instead.
