# Architecture

Drift is three layers with strict one-way flow:

```
crates/drift-engine (Rust, linked into the shell; HTTP + one WebSocket on loopback)
        ^                |
   actions (HTTP)   events (WebSocket, seq/cursor/resync)
        |                v
src/engine  -> engine store (solid-js store, single source of engine truth)
        |
src/ui      -> components read the store, call actions. Never fetch.
src/state   -> app-level state: theme, selection, prefs, workspaces (Drift store-backed)
src-tauri   -> shell: opens and serves the engine, owns Drift's own tables (docs/store.md)
```

## Layers

- `src/engine/native/target.ts` resolves where the engine lives: the shell's
  `native_engine_status` (URL and token) in the window, the gateway's `/engine` on a remote
  device, `VITE_NATIVE_ENGINE_URL` and `VITE_NATIVE_ENGINE_TOKEN` in the browser dev loop.
- `src/engine/native/client.ts` is the typed HTTP client; its types are generated from the
  engine's OpenAPI document (`bun run gen:engine`).
- `src/engine/native/events.ts` keeps the event socket: it reconnects with its cursor,
  hydrates again on `resync`, and hands frames to the reducer.
- `src/engine/sessions.ts` adds a workspace directory to native sessions without renaming
  their fields. Hidden workers nest under `parentId`; spawned siblings keep a navigation link.
- Permissions and todos retain their generated native fields. `src/engine/questions.ts`
  supplies question-card defaults while keeping native request IDs and ownership fields.
  Request directories are UI-owned routing data, not synthetic permission metadata.
- `src/engine/provider-auth.ts` owns Settings' sign-in method type; these choices are
  supplied by the actions layer rather than the engine's provider catalog schema.
- Catalog models use the generated native schema, including ordered reasoning variants
  and optional context limits. The persisted catalog restores SDK-era caches at the storage
  boundary; live provider responses are stored without capability placeholders.
- `src/engine/parts.ts` aliases the generated native part union and supplies text and
  file-tool selectors. Stored records retain native IDs, tags, timestamps and metadata.
  `src/ui/tool-presentation.ts` derives row status and timing without changing those records.
- Messages are stored as native records. `src/engine/messages.ts` derives visible failure
  and interruption text from their status and ending; it never replaces their usage,
  timestamps, agent or provider model reference with SDK fields.
- `src/engine/store.ts` holds the state shape plus pure helpers (`visibleSessions`,
  `resolveModel`, `sessionBusy`). No IO.
- `src/engine/events.ts` is the reducer: one function per event type, applied with
  `produce` for fine-grained solid updates. It consumes the generated native event union
  directly, including `part.delta`, `session.retry`, `permission.asked` and `plugin.notice`.
  There is no SDK record conversion or event-name translation.
- `src/engine/deltas.ts` holds `part.delta` events for 100 ms and folds each part's contiguous run
  into one before the reducer sees it; any other event flushes them first, so order holds. A token
  rewrote the part and reran every transcript memo, which made long sessions stutter while streaming.
- `src/engine/actions.ts` and its `actions-*.ts` groups are the only place engine calls
  happen. `actions.ts` keeps transcripts, session listing and sending, and merges the
  groups for sessions, asks, providers and configuration, which share one `ActionContext`.
- `src/engine/index.tsx` glues it together: provider, hydration, event pump.

## Rules that keep this sane

- UI components never call the engine; they read the store and call actions.
- Engine layer never imports UI.
- Anything persistent and Drift-specific (workspace names, icons, archive state,
  attachments) belongs to the shell's tables in `drift.db`, not the engine's.
- Transcripts are only loaded for sessions the user opened (`loaded` map); events for
  unloaded sessions only touch cheap state (status, sessions list).

## Workspaces

Workspaces are directories with a stored name and icon (docs/store.md). The engine keeps its
own workspace row for each, and `WorkspaceIndex` maps a folder to the engine's workspace id,
which every session call carries. One event stream covers every workspace, so busy dots,
thinking indicators, and pending asks stay accurate for all of them at once. Switching
workspaces (`EngineProvider.setDirectory`) loads that workspace's conversation list once per
connection; session-keyed state persists.

With no workspace at all (a first run), the empty chat says Drift works inside a folder and
offers Add workspace, and the composer reads "Add a workspace to start chatting" and opens the
folder picker when clicked, instead of a field that took no input.

The second step is a model. Once the engine is online with its catalog and no provider is
connected (`needsProvider`), the empty chat explains the three ways in (a subscription sign-in, an
API key, a local runner) and offers Connect a model; the composer reads "Connect a model to start
chatting", its model picker becomes a Connect a model button, and both open Settings > Providers,
so a first prompt can no longer make an empty thread that fails with "no model selected". Until
something is connected, that page opens with a short explanation and a "Good places to start"
group (Anthropic, OpenAI, Google, Ollama) above the rest.

Workspace menus and editing live in `workspace-dialogs.tsx`; date headings and avatar
initials live in `workspace-presentation.ts`. The list keeps its worker status logic,
including queued background workers' outlined dots and absence of a running timer.

The sidebar keeps workspace row geometry fixed while revealing actions, so hover never
moves the thread list. Its 192-480px width is pointer and keyboard resizable and stored
as a UI preference. Settings > General > Display can turn on day dividers (off by default):
each workspace's threads, newest first, get a heading at each local day they were last active
in, reading Today, Yesterday, a weekday within the past week, or a date (`dayDividers`); the
headings roll over at midnight without a restart.

## Worktrees

A thread can work on its own branch while the workspace folder stays as it is. Drift makes git
worktrees with the `git` CLI (no git library) and never merges them back; committing, merging and
pull requests stay the user's call.

- A worktree lives at `<data>/worktrees/<workspace id>/<name>` on branch `drift/<name>`, made from
  the commit the session is on. It is never inside the repository, so it never shows in the
  repository's status, searches or watchers. Uncommitted changes are not copied, and the result says
  how many were left behind. A workspace that is a subfolder of its repository works in the same
  subfolder of the worktree.
- A session row's `worktree` (the name; empty for the workspace folder) says where it works. A turn
  reads it when it is planned and again before each step, so the tools' workspace (path resolution,
  permission checks, the shell's folder, checks, formatters, the system prompt's working directory)
  is the worktree. Config, instruction files and MCP servers stay the workspace folder's. A worktree
  that is gone sends the session back to the workspace folder.
- The model gets `worktree_create` (name), `worktree_list`, `worktree_remove` (name, `force`) and
  `session_move` (a worktree's directory or name, or the workspace folder), offered only when the
  workspace is inside a git repository.
- `session_move` saves the move at once, but the turn reads it only between steps: calls made in the
  same step still run where the session was, and the next request carries the new working directory
  as an instruction update.
- Permissions use the kind `worktree`: `create <name>` and `remove <name>` are allowed by default,
  `remove --force <name>` asks. Without `force`, removal refuses while the worktree has uncommitted
  changes (untracked files count) and says so. It also refuses while a running conversation works
  there; the caller must move out first. Conversations left in a removed worktree move to the
  workspace folder. The branch goes only through `git branch -d`, so only when it is merged into the
  workspace's current commit; an unmerged branch is always kept.
- drift.json `worktree.setup` lists shell commands for a new worktree (copy `.env`, install
  dependencies). Each is a `bash` ask on the create call, judged before anything runs: a `bash` rule
  can allow it, and auto-accept answers it as it would a shell line. They run in order in the new
  worktree with `DRIFT_WORKSPACE` and `DRIFT_WORKTREE` set, under the shell time limit (never moved
  to the background), and stop at the first failure. The nearest file that sets the list wins, so a
  project's replaces the user's.
- Undo works inside a worktree: its writes are recorded under the owner `<workspace id>/<name>`, a
  shadow repository of its own, and removing the worktree forgets that history.
- A new thread starts in a worktree from the composer's branch button. The prompt carries
  `worktree: true`, and the turn runs `worktree_create` (named from the prompt's first words and
  four random hex characters) and `session_move` as its first calls, before the model answers, so
  setup commands ask like the model's own calls. A prompt into a running turn cannot ask for one
  (409). The chat header names the branch.
- Workers share their parent's worktree: a new session row with a parent copies the parent's. A
  thread spawned from a conversation in a worktree gets its own new worktree, branched from the
  parent's worktree.
- The archive purge removes a deleted conversation's worktree when no other conversation works
  there, nothing is uncommitted and its branch is merged. Anything else stays, listed by
  `worktree_list`. Moving a conversation to another workspace sends it back to that workspace's
  folder.
- Not built yet: asking at purge time about an unmerged worktree, a worktree switch for a thread
  that already started, a way to remove worktrees from the UI, and the review panel's diff of a
  worktree (it shows the workspace folder's).

## Tool rendering

Double-clicking a path anywhere in the window (prose, inline code, code blocks, shell output)
selects all of it and copies it written for this platform: backslashes on Windows, where Git
Bash's `/c/Users` becomes `C:\Users`, slashes elsewhere; a `:line` suffix is left off
(`src/ui/path-copy.ts`). One document listener reads the text under the pointer when the
double-click happens, so nothing is rendered differently. A path is a drive or root prefix, a
file name with an extension, or two or more separators with a letter somewhere, so `and/or`,
dates and web addresses still select a word. Inputs, buttons and links keep their own
double-click.

`src/ui/tool-labels.ts` owns tool titles, subtitles, patch-file selection and permission
wait detection. Tool rows and message grouping share it rather than coupling these
descriptions to the transcript renderer.

`src/ui/message-groups.ts` groups adjacent exploration calls and reconciles their keyed
slots. A split or merge keeps the surviving mounted slot and advances its revision;
streamed record replacement does not remount the tool body or plugin renderer.

`src/ui/parts.tsx` dispatches a part to its renderer: text, reasoning, plugin rows,
compaction, files and tools. The tool row and its open state live in `tool-view.tsx`,
its expanded body in `tool-body.tsx`, streamed shell output in `shell-output.tsx`, and
diff and patch panels in `diff-panel.tsx`. `tool-delegation.ts` derives a delegated
call's child session and status (queued, running, completed, error) and whether a
click navigates or expands. Attachments and `@` mentions render from `file-part.tsx`.

A shell call's command sits in its own block above the output, so scrolling a long output
never hides what ran; each block has its own copy button, and the output's copies the
output alone. A tool with no view of its own (every MCP tool, and built-ins such as fetch
or skill) opens to an Input list and an Output section (`src/ui/tool-io.ts`). Input shows
each argument under a readable name (`work_item_id` reads "Work item ID"), leaves empty
ones out and keeps nested ones as indented JSON. Output renders as Markdown when it is
written as Markdown, as indented JSON when it parses, and as monospaced text otherwise,
followed by any images the call returned (`metadata.images`).

Single-file edit and write tools keep their filename and stats in the clickable summary
row. A multi-file `apply_patch` uses the engine's per-file metadata to render a header,
status, additions/deletions, and numbered syntax-highlighted diff for every changed
file. Each patch file builds and highlights its diff only once it comes within 600px of the
view, holding roughly its height until then, so expanding a large patch costs only the files
on screen. Write output renders every line immediately, then lazily highlights 160-line
chunks near its own scroll viewport; large files stay complete and cheap to open.
Assistant Markdown code blocks keep their original source beside the rendered DOM and
add a top-right icon copy control, so Shiki token markup never changes copied text.

Every visible tool renderer shares one context-action registry. Built-in edit, write,
and patch providers offer file and first-change opens; Drift plugins register through
the same API for custom or wildcard tool behavior. Positioned file opens cross one
Tauri command boundary, use a cached direct GUI executable without shell probing, and
fall back to the system association if no supported editor is installed. `open_file`
accepts only an existing file on a local disk by absolute path, never a share. A file the
system would run (a program, script, installer, shortcut or disk image, a `PATHEXT`
extension, or one with an execute bit) never reaches the system association: it opens
in the editor, or failing that is revealed in its folder.

Chat Markdown resolves local links from their raw `href` against the owning session's
directory, never the selected workspace or the webview URL. Windows paths, file URIs,
and relative paths open an enabled file preview when a native or companion backend is
available. Disabled or unrecognized types use `open_file_in_editor`; `#L42` and `#L42C7`
carry line and column positions. The preview's explicit Open in editor action uses the
same command. It reports an error rather than falling back to a system association,
so a document link cannot launch a script that way. Explicit HTTP(S) links remain browser
links. Only copy buttons created by Drift consume copy clicks; authored `data-*`
attributes cannot bypass link handling.

Abbreviated transcript citations such as `AmazingCode.cs:345:21` also accept colon
line/column positions. At click time, `src/ui/citation-files.ts` collects known file
paths from completed read/write/edit/patch tools and file attachments in the owning
task, then older loaded history in that session. Collection stops at the cited part;
delegated results use the child session with a completion-time cutoff. Unique path
suffixes resolve within the session workspace, including a drive-root workspace such
as `C:/`. Multiple matches produce an error listing the candidates. Absolute paths
and explicit parent navigation keep their normal meaning; unknown paths retain the
workspace-relative fallback. Resolution does not search the filesystem.

Inline code paths copy whole (`src/ui/markdown-paths.ts`). A double click on inline code
without spaces selects the whole span rather than the word under the pointer. Copying a
selection that is exactly one inline code span that names a path puts its full path on the
clipboard: resolved as a citation is, so a drive-root workspace finds the file the chat
touched, then joined to the chat's folder, in that folder's separators, with any `:line`
kept. A bare name (`drift.exe`) counts as a path only when the chat touched a file by that
name, so identifiers such as `session.account` copy as written, and so does a path that
matches more than one touched file. Prose takes no focus, so the copy is heard on the
document and mapped back to its transcript through the `.md` root.

Local chat images use the same owning directory and bounded preview reader. Sanitization
removes their raw `src` and responsive `srcset` before insertion, leaving only internally
generated image markers. External HTTP(S) and data images retain transcript behavior.
`src/ui/markdown-images.ts` shares local loading with document previews, caching at most
12 unique paths within a conservative 20 MiB byte budget. Streaming replacements reuse
cached results; workspace or preference changes dispose the cache and revoke its blob URLs.
Unlinked images open the lightbox by click, Enter, or Space; images wrapped in a link follow
the link. Local lightbox images own a separate blob URL so transcript cleanup cannot
invalidate an open viewer. Closing or replacing the lightbox revokes that URL.

A link whose target is an image file (with image previews enabled) opens the lightbox, not the
file preview dialog. Because the user explicitly clicked it, its read boundary is the image's own
folder rather than the session workspace, so screenshots a tool saved to the temp directory
open. This does not widen any server-side grant: the reader's root is already request-supplied,
and on a paired device it must still lie in a workspace or worktree.
Automatic reads (embedded images and nested document links) keep the original workspace root.

Spawned-thread tool rows finish when the spawn call succeeds, independently of the
sibling's later activity or errors. Only subagent task rows display live child tool
counts; spawn rows retain their receipt and navigation link without ongoing progress.
Clicking a subagent or spawn row opens its session, running or finished; only a row that
never got a session (a call refused before it started) expands to show its output.

General settings persist file preview mode as All, None, or Custom, with All the default.
Custom keeps a toggle for each type; switching modes preserves those choices. Filename
classification in `src/file-preview-types.ts` allows Markdown and text/code up to 2 MiB
each, PDF and audio up to 20 MiB each, images up to 10 MiB, CSV/TSV up to 5 MiB, and video
up to 40 MiB. Text formats require valid UTF-8 without NUL bytes. Tables show at most
200 rows and 50 columns with a truncation notice. Image and media decoding depend on
webview support. Previews never write files; failures stay in the dialog rather than
automatically launching another application. Read failures offer Retry, and Open in
editor remains available even when previewing fails.
The portal-mounted preview panel explicitly enables text selection, overriding the
app shell's non-selectable default so code, Markdown, table cells, and HTML source
can be highlighted and copied with the browser's normal selection and copy commands.

`read_file_preview` returns bounded base64 bytes through Tauri or the authenticated
companion RPC, not an engine file endpoint or a public file URL. Remote reads use the
same host/origin checks and credential-revocation handling as other companion commands.
The reader canonicalizes the supplied original workspace and target, requires a regular
file inside that root, then checks the opened handle's final path before reading to
reject symlink and path-swap escapes. Windows and Linux support this handle check; other
platforms fail closed. Metadata checks and a limit-plus-one read reject oversized files,
including growth past the limit, with a backend ceiling of 40 MiB. The frontend also
validates response size.
On the desktop the workspace root comes from the request, not a separate server-side
workspace grant. A paired device's root must lie inside a workspace Drift knows or one of
its worktrees, or the read is refused.

Markdown documents use a separate sanitized rendering policy. Relative links and images
resolve beside the document while all preview reads retain the original workspace root.
Only enabled local images load, through the bounded reader, with at most 12 unique paths and
a conservative 20 MiB byte budget. Remote images and authored active content are blocked.
Code files render as text; standalone SVG files render only in an image element, never as
an embedded document. Media uses revocable blob URLs. Rendering does not fetch external
document resources or execute document scripts; explicit Markdown browser links remain user actions.

`.htm` and `.html` files default to a rendered page with Preview / HTML source tabs in
`src/ui/html-preview.tsx`. They retain the existing text preview preference and 2 MiB UTF-8
limit. A separate DOMPurify instance preserves document styles and inline SVG but removes
active elements, navigation, and resource attributes. A CSP placed before user styles
blocks network resources, forms, and scripts while allowing inline CSS and embedded data
images/fonts and host-created image blob URLs. Local `img src` values become trusted reader
markers, not browser URLs. The shared Markdown image loader resolves them beside the HTML
file while retaining the original workspace root for native and authenticated companion
reads. Image preferences, the 12-path/20 MiB budget, and per-image limits still apply.
Switching tabs, replacing the document, or closing it disposes the loader and its blob URLs;
late reads cannot update a discarded preview. HTML images retain their authored styling
without Markdown lightbox controls. The iframe sandbox allows only same-origin access so
trusted host code can load images and forward Escape to the modal; it never allows scripts,
forms, popups, or top navigation. Remote resources, linked stylesheets, CSS file URLs,
`srcset`, and JavaScript-driven content are not loaded. The source tab displays the original
text, not the sanitized document. Other code links are unchanged.

Attachment lightboxes and image file previews share `src/ui/image-viewer.tsx`. Lightboxes
place the filename, zoom controls, and close button in one header row, hiding secondary
metadata on narrow screens. Ordinary wheel input zooms around the image pixel under the
cursor; dragging pans, and two touch
pointers pan and zoom around their moving midpoint. Fractional layout measurements keep
these coordinates accurate under CSS zoom. Images use transforms rather than oversized
scroll containers, with a numerical ceiling of 1024x actual pixels and enough overlap
retained to grab an image after panning. Reset zoom fits the image without upscaling;
1:1 shows actual size. Double-click toggles between fitted and enlarged views. Keyboard
controls are +/-, arrow keys, 0/Home to fit, and 1 for actual size. Resizing preserves
either the fitted view or the zoomed image center; changing the source resets the view.

PDF previews lazy-load PDF.js and its bundled worker, rendering one canvas page at a time
with page navigation, `#page=N`, and 25-400% zoom. Canvas output is capped at 8 million
pixels and 8192 pixels per side. There is no text selection/search layer, interactive
forms or links, document scripting, or password entry. XFA, WASM, and worker fetches are
disabled; no external CMap, font, or WASM URLs are supplied. PDFs needing those resources
may render incompletely, and password-protected files report an error.

Desktop zoom uses the webview's native zoom API rather than CSS `zoom`, keeping pointer
events, fixed overlays, viewport units, and anchored popovers in one coordinate system.
Browser development retains CSS zoom and converts detached context-menu coordinates
through the active scale.

Modal backdrops dismiss only when a pointer press begins on the backdrop. A text
selection or drag that starts inside a dialog remains open when released outside.

Settings persist the selected interface locale, appearance overrides, per-event system
notification and sound choices, custom sound data, and global permission auto-accept.
Built-in sounds are Vite-managed URLs from OpenCode's MIT sound catalog, kept in `src/assets/audio`;
audio bytes load only when played and require no asset-copy build step. Custom audio is
stored locally as a capped data URL. Drift owns its English and 17 localized catalogs;
only the selected non-English catalog loads as a cached Vite chunk. Every locale carries
every key in `en.ts`; the only exceptions are the invariants listed in
`scripts/i18n/invariants.ts` (product names, `URL`, `GPU`), which fall back to English.
English is written by hand in `en.ts` and nowhere else; `bun run i18n` fills in the rest:
it translates the keys each locale lacks, every locale at once (Gemini 3.8 Flash by default,
`DRIFT_I18N_MODEL` for another `provider/model`), sends them through `drift-engined
--complete` on the user's saved credentials or the provider's environment key, keeps an
answer only with the same `{{placeholders}}`, and writes each file in `en.ts`'s order, so a
run adds lines and never changes a translation already there. When an English string's meaning
changes, `bun run i18n --update <key...>` translates those keys again in every locale.
`--complete` sits behind the engine's
`dev-tools` feature, which only `drift-engined` enables. UI text,
notices and errors the frontend writes itself all go through `t()`; error text the engine
sends is shown as it arrives. Custom CSS persistence and application are debounced.

The About section shows the app version, the live engine version, whether this copy can
update itself, a link to driftagent.dev, and credit to OpenCode. Settings and the MCP manager
are lazy chunks: `src/state/settings.ts` holds the open state and `openSettings`, and the dialog's
code loads the first time it opens. Update capability loads once when the dialog first mounts,
and its row always occupies space. The jellyfish uses the
same model and shaders as driftagent.dev and imports them with three.js only on mount, as
a lazy chunk outside the startup bundle. A static logo occupies the frame until the first
WebGL frame has rendered off-DOM. Reduced motion keeps that logo. Leaving About removes
the canvas before cancelling the frame loop, disposing resources, and losing the context,
so WebView2 cannot composite a cleared canvas over the next settings section.

Transcript scrolling unsticks on the first upward movement, including inside the
bottom follow zone. Off the bottom, the transcript keeps what the reader is looking at in place:
it takes the element on the reading line (just under the header) and its position before rows
for a new scroll position mount, and after any row resizes it moves the view by however far that
element drifted, carrying a running wheel animation along. That covers a row mounting above
at its real height instead of its estimate, a tall row that straddles the top edge, and code
or Markdown finishing its rendering above the reader. Without an anchor, a row is compensated
when it sat wholly above the viewport at its old height (2.4.2: judging by its new height let a
row that grew from a 96px estimate to 2000px past the top jerk the view by the difference). Range
selection clamps stale browser scroll offsets to the current measured transcript height,
preventing blank space when a tall row collapses.

Which messages show and how each reply's tools group are remembered per message (`entryResults`),
keyed by its revision and the settings they read, so a streamed token works out only the reply it
lands in. Neighbouring replies still merge their groups on every pass, from copies, so a remembered
reply's own groups never grow. The transcript skips its sort when it is already in order, and a row
with a measured height is never estimated.

A running turn only grows the transcript. The thinking indicator sits tight under the row above
when the step it belongs to draws nothing of its own (`rowContent`): hidden reasoning, or calls that
all joined the group above. A finished step's footer waits for the turn to end. Both used to show
for the moment between one step finishing and the next starting, pushing the view and pulling it back.

`src/ui/chat.tsx` owns the transcript scroller: stickiness, gestures, paging and search
jumps. Row height estimates, the virtual range and stick thresholds are in
`timeline-virtual.ts`; which messages become rows, retry and thinking state are in
`timeline-state.ts`; one row with its retry banner is `timeline-row.tsx`. Paging older
history behind a revert is `revert-backfill.ts`. The composer dock is the scroller's last child,
`position: sticky` at its bottom, so a wheel, touchpad or swipe over the composer scrolls the
conversation as the browser scrolls anything, momentum included; the transcript passes under it.
The scroller's bottom scroll padding is the dock's height, so search hits and focused rows stay
clear of it, except while focus is in the dock: the caret sat inside that padding, and the browser
scrolled the transcript on every keystroke to bring it out.
`chat-wheel.ts` only keeps a wheel over an inline menu marked `data-wheel-lock` (the composer's
pickers) from scrolling the conversation behind it.

Find in session (`transcript-find.tsx`, counting in `state/transcript-search.ts`) searches what the
timeline draws, unit by unit: a user message whole, or each part of an assistant row, including a
later step's calls drawn in an earlier row's group. Counting runs on the data, so rows that are not
mounted are found; once a unit is drawn in full (`data-find-unit`, with `data-find-open="false"` on
anything folded), the count it shows replaces the data's until its text changes, since markdown,
clipped output and headers differ from the stored text. The unit the cursor is on opens, with its
group, compaction summary or answered question, and folds again when the cursor moves on.
Highlights are CSS highlight ranges, one per occurrence even across markdown spans, repainted on any
change under the scroller. A jump centres the occurrence in each box that scrolls it, then the
transcript, and re-takes the scroll anchor so resize compensation does not undo it. A new query
starts at the first occurrence in view; a sidebar content result opens the bar on its message.

`src/ui/composer.tsx` owns the draft, keys, history browsing, pickers and send. Around it:
`composer-attention.tsx` stacks permission, question and ask cards from every thread;
`composer-attachments.ts` stages uploads and rejects ones the selected model cannot read;
`composer-drop.ts` takes files dropped anywhere in the window; `composer-models.ts` lists
connected providers' models for the picker; the attachment chip, `@` mention menu and
dictation status each have their own small component file.

General settings can opt live assistant text into a smooth burst reveal. Markdown preserves unchanged
top-level blocks, and engine updates queue behind an active reveal instead of replacing its animated
DOM. The latest appended rendered text is split into bounded inline segments and receives staggered
CSS opacity animation at the chosen typing speed. Small updates reveal per character, while large
updates group characters into at most 240 segments. Delayed segments stay out of layout until their
fade begins, so invisible backlog cannot expand the message. JavaScript never mutates text or reparses
Markdown from an animation frame, and an update queued behind a reveal is not parsed until the reveal
ends and it redraws. Initial, mounted buffered, and historical renders stay instant. A
live reveal drains normally after provider completion; reduced motion, loss of live status, or Stop
completes it immediately. Transcript scrolling never changes reveal progress.

Busy turns derive an optional topic beside `Thinking` from the first heading in streamed
reasoning text. The provider/model supplies that text; Drift recognizes the same HTML,
Markdown heading, Setext, and standalone-bold forms as OpenCode and otherwise keeps the
plain indicator. Reasoning deltas accumulate in the engine store before presentation.

Tool errors use the same clickable disclosure as successful tool rows. A preference
controls whether a newly failed tool starts expanded or collapsed; it never locks the
row in that state.

Settings > Appearance > Thinking indicator styles the row a working turn shows. Style is Orbs
(the default), Floating motes, Dots, Pulse, or one an interface plugin registered (see
`extensibility.md`). Color is Grey, the theme's accent, or Spectrum (the accent's hue turning
slowly through every hue at the accent's lightness, so a grey accent like Silver gets colour too),
and Speed is Slow, Normal or Fast. Show text puts text after any style, off by
default so only the orbs show; its field sets the text, Thinking when left empty. Shimmer the text
sweeps light across it. With the text off, the word stays for screen readers. The reasoning
heading shows beside every style, and with reduced motion the figures stand still. The choice is
one UI preference, `drift.thinking.indicator`; prefs saved when Shimmer and Still were styles start
from the new default.

Settings > General > Transcript shapes tool rows. A command row shows the model's
`description` (the command itself when there is none). "Command output" chooses how its output
shows: Always collapsed (the default: only the row, open one by clicking it), Open while running
(live output opens once a command has run for five seconds, so quick ones never flash open, and
folds again when it finishes), or Always open. The setting was a switch before; on reads as Open
while running and off as Always open. "Group consecutive tool
calls" is one multi-select list of kinds (commands, edits, fetches, MCP tools, other; all but edits
on by default), labelled None, All or the kinds chosen: two or more consecutive calls of chosen kinds, across the steps of one turn,
fold into one row such as `Ran 2 commands, edited 1 file`, which names the call in
progress while one runs. Its time is the wall time at least one of its calls ran, ticking
while any still runs: calls side by side count once, calls one after another add up, and the
gaps between them do not count. A row starts as the user left it: a call they opened that a new
call folds into a group opens the group, and a group keeps their toggle as it grows, regroups or
scrolls back into view; changing the setting regroups everything closed. Any
tool row leaves out a duration under a second. A
disabled kind ends the run; reads, searches and listings group as `Read 4 files, searched
2 patterns · <latest target>`, and a lone read, search or listing is its own row, since a group
of one only added a second disclosure to open; delegation and questions never group. The row stays
collapsed while it runs, counts background commands still
alive, and says Failed when any call failed. An opened group indents its calls with their
own disclosure and no rule line. The edited files card ends a finished turn, never a step
that only paused for its tools: up to three files with their language icon and summed
counts (a subagent's files marked with its description), See all for the rest, and Undo,
which on a second click reverts to the turn's prompt like the prompt's own undo. A file or
See all opens the review panel on that turn.

The review panel shares the slot right of the chat with the debug panel (opening one
closes the other), is resizable by its left edge, and fills the screen with Back on a
phone. Its source menu offers the turn it was opened from and, inside a git repository, All
changes (the working tree against where the current branch left the main line: `main`,
`master` or `develop`), uncommitted changes (untracked files included), Compare against
(any other branch, searched) and Commits (one recent commit, searched); its button reads
`base → current` for a branch. The header's diff button opens it on uncommitted changes.
"This turn" folds every recorded call of the turn and its subagents into one change per
file, from before its first change to after its last, so it includes what commands saw
change while they ran. Files are unified diffs whose headers stay pinned while their lines
scroll, with three lines of context, expandable "N unmodified lines" bars and Collapse all /
Expand all; a file's lines are built only once it scrolls near the view, since the engine
sends both versions merged line by line (read from git in one `cat-file --batch`). Each
file's header has an open button, on the desktop host for files that still exist, which
opens the file in its default app from the `location` the engine sends with it (a turn's
files can live in a worktree, so the UI never joins paths itself). The diff text is
selectable for copying; line numbers, change symbols and the + button stay out of a copy.
While it is open on the desktop, the window controls move to its header.

The + beside a diff line opens a note on it (Enter saves, Shift+Enter breaks the line,
Escape gives up). Notes belong to the composer draft of the conversation beside the panel:
each shows under its line with Edit and Delete and as a Comment chip in the composer, and
removing it in either place removes it from both. Sending turns them into one
`review-comments.md` text attachment naming each file, line number and side with the line
itself, so the sent message shows a chip rather than the notes; a draft of only notes can
be sent.

A code review (`/review`, see [code-review.md](code-review.md)) leaves a findings card in the
transcript; Walk through in diff opens the panel on All changes with each finding as a note
under its line and a "Finding N of M" stepper above the files. The card reads its findings from its own
part and keeps its rows while the session streams: outcomes come from later reports, so it watches
the whole transcript, but an unchanged result never remounts the rows (that reset their hover).

On the desktop Drift draws its own frame. The sidebar runs to the top of the window with
the logo and its search, archive and add buttons; the chat header is the title bar, with
the thread title, search, context meter and window controls. Empty header space drags the
window and double-click maximizes it; double-clicking the title renames the thread. The
companion and the phone keep the sidebar's Workspaces heading and no window controls.

The logo is one shape in the theme's accent. The installed icons are drawn in the default accent
(`#f3a25f`); while Drift runs, `app-icon.ts` paints the logo in the current accent and sets it as
the window's icon (`set_window_icon`), so the taskbar follows the theme too.

An adjacent compaction-only user boundary and its assistant summary become one
collapsible transcript row. Session-level engine errors defensively end busy activity
and render after the virtualized transcript unless the assistant message already owns
the same visible error state.

Compaction keeps up to two recent turns verbatim within a quarter of what the
conversation's model may use before compacting, held between 2,000 and 15,000 tokens, so a
small local model does not compact again on the next step. Its structured update prompt carries
forward unresolved objectives, constraints, decisions, and parallel work while Drift's
overflow recovery continues from that summary without duplicating the failed request.

User prompts carry a hover-only footer with their agent, friendly model name, time,
copy, and revert action. Revert state comes from the engine session record; the chat
filters messages at that marker while `/undo` and `/redo` move it one user prompt at a
time; a compaction's boundary counts as one, so `/undo` takes back a compaction. Reverted
prompt text is returned to the composer for editing.

Human-typed prompts render with conservative Markdown: backslashes stay literal, and the
markers people paste by accident stay visible rather than becoming structure. A leading
`>` does not open a blockquote, a leading `#` does not become a heading, a line of only
`-` or `=` does not become a thematic break or Setext heading, and `*`, `_`, and `~~` do
not italicize, bold, or strike text. Deliberate constructs still render: fenced code,
inline code, pipe tables, `-` lists, and links, with URLs left unescaped so autolinks
keep working. Raw HTML and XML are escaped so pasted configuration stays literal instead
of becoming transcript DOM. Human messages above 2,000 characters or 40 lines bypass
Markdown and render as exact full-height preformatted text. Their initial virtual height
comes from the known line count and code font size, while other rows estimate wrapped text,
fenced code, and tool summaries from their content. A terminal dump is therefore never
represented as a 96px row before measurement. The transcript remains the only vertical
scroller and disables native browser anchoring because its virtualizer owns resize
compensation. While it sticks to the bottom, the virtual range is computed from the bottom, so a
transcript arriving on open renders its last rows only, never its first ones and then its last
(opening a 50,000-part thread went from 462ms of blocking to 13ms). Sidebar and task rows find a
worker's task through an index built once per task list, which replaced a scan of every task per
worker. Assistant output is unaffected, and machine-written user-role text keeps full
Markdown: an agent's brief to its subagent carries `message.fromAgent` (migration 60, set only on
the first prompt of a worker an agent launched, never a `/subagent` the user typed), and prompts
carrying the engine's nudges count too. Compaction summaries are assistant messages and were never
affected.

## Window placement

The window opens where it was left: same screen, position, size and maximized state, kept in
the `window_placement` app setting (`src-tauri/src/placement.rs`). It is saved half a second
after the window settles and again when it closes; a maximized window keeps the bounds it
restores to, and a minimized one is never recorded. At launch the saved spot is used only if
at least 120 pixels of the window's top edge land on a screen's work area, since that edge is
what it is dragged by. Otherwise, as when its screen was unplugged, the window centres on the
main screen. A window larger than its screen shrinks to fit and moves onto it, and no window
starts smaller than its minimum size at that screen's scale.

## Updates

The updater only runs from an installed copy, detected by an `uninstall.exe` beside the
executable. A locally built release binary lives in the cargo target directory, where an
installer can never replace it, so offering an update there produced an endless prompt
against a separately installed copy: the badge advertised the released version while the
running executable and About kept reporting the older local build. Debug builds stay
excluded as before, and About names the running kind so the two are never confused.

Installing an update exits the app once the installer is downloaded; the engine runs in the
app's process, so nothing else holds the executable. An install that fails, most often a
declined elevation prompt, leaves the app running.

## Known constraints

- Sessions are grouped by their engine workspace, so a conversation never lands in another
  workspace's list.
